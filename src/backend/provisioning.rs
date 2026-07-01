use super::{ConnectedInfo, WpaCtrlBackend};
use crate::status::{ErrorReason, ProvisioningApStatus, WifiState};
use crate::structs::ConnectionRequest;
use anyhow::{anyhow, Result};

impl WpaCtrlBackend {
    pub async fn start_provisioning_ap(&self) -> Result<()> {
        // 当前设备已验证 wlan0_ap + wlan0 并发可用。
        // 启动配网 AP 时仍保留回退路径：虚拟 AP 不可用时改用 wlan0 承载 Soft AP。
        let ap_ssid = self.provisioning_ap_ssid().await?;
        tracing::info!(
            "starting provisioning AP: interface={} ssid={} bind_addr={} gateway={}",
            self.config.interface.name,
            ap_ssid,
            self.config.ap.bind_addr,
            self.config.ap.gateway_cidr
        );
        self.stop_discovery().await;
        self.set_provisioning_state(WifiState::ProvisioningApStarting, None, None)
            .await?;
        if let Err(err) = self.start_ap().await {
            let message = err.to_string();
            self.status
                .set_error(ErrorReason::ApStartFailed, message.clone(), None)
                .await?;
            return Err(anyhow!(message));
        }
        self.set_provisioning_state(
            WifiState::ProvisioningApRunning,
            Some(ap_ssid),
            Some(self.config.ap.bind_addr.clone()),
        )
        .await?;
        self.status
            .set_provisioning_ap_status(ProvisioningApStatus {
                retained: self.provisioning_ap_retained().await,
                remaining_seconds: None,
                interface: self.current_ap_interface().await,
                concurrent: self.provisioning_ap_retained().await,
            })
            .await?;
        Ok(())
    }

    pub async fn stop_provisioning_ap(&self) -> Result<()> {
        let result = self.stop_ap().await;
        self.status
            .set_provisioning_ap_status(ProvisioningApStatus {
                retained: false,
                remaining_seconds: None,
                interface: None,
                concurrent: false,
            })
            .await?;
        result
    }

    async fn set_provisioning_state(
        &self,
        state: WifiState,
        ssid: Option<String>,
        address: Option<String>,
    ) -> Result<()> {
        // 如果刚经历连接失败，恢复 AP 时保留 last_error，方便 Web UI 展示失败原因。
        // 普通进入 AP 时没有 last_error，保留行为不会引入额外状态。
        if self.status.snapshot().await.last_error.is_some() {
            self.status
                .set_state_retaining_error(state, ssid, address)
                .await
        } else {
            self.status.set_state(state, ssid, address).await
        }
    }

    pub async fn connect_from_provisioning(
        &self,
        request: &ConnectionRequest,
    ) -> Result<ConnectedInfo> {
        self.status
            .set_state(
                WifiState::ProvisioningConnecting,
                Some(request.ssid.clone()),
                None,
            )
            .await?;

        if self.provisioning_ap_retained().await {
            tracing::info!(
                "connecting STA while retaining provisioning AP: ap_interface={:?} target_ssid={}",
                self.current_ap_interface().await,
                request.ssid
            );
            match self.connect_station(request).await {
                Ok(info) => {
                    tracing::info!(
                        "STA connection succeeded with provisioning AP retained: ssid={} ip={:?}",
                        info.ssid,
                        info.ip
                    );
                    return Ok(info);
                }
                Err(err) => {
                    tracing::warn!(
                        "concurrent AP+STA connection failed; falling back to stop-AP flow: ssid={} error={}",
                        request.ssid,
                        err
                    );
                    let _ = self.stop_ap().await;
                    self.status
                        .set_provisioning_ap_status(ProvisioningApStatus {
                            retained: false,
                            remaining_seconds: None,
                            interface: None,
                            concurrent: false,
                        })
                        .await?;
                }
            }
        }

        // 单接口或并发失败时，回退到旧路径：先关闭 Soft AP，再连接 STA。
        tracing::info!(
            "switching from provisioning AP to STA connection: target_ssid={}",
            request.ssid
        );
        let _ = self.stop_ap().await;
        self.status
            .set_provisioning_ap_status(ProvisioningApStatus {
                retained: false,
                remaining_seconds: None,
                interface: None,
                concurrent: false,
            })
            .await?;
        if let Err(err) = self.apply_bcmdhd_mode_switch_reset_quirk("ap_to_sta").await {
            // AP->STA 复位属于平台兼容性补丁，失败时继续交给 wpa_supplicant 尝试连接。
            // 这样不会因为一个补丁命令失败而直接丢掉 Web 配网流程的 AP 回退能力。
            tracing::warn!("failed to apply AP->STA platform quirk: {}", err);
        }
        self.restart_station_daemon().await?;
        match self.connect_station(request).await {
            Ok(info) => {
                tracing::info!(
                    "STA connection succeeded from provisioning: ssid={} ip={:?}",
                    info.ssid,
                    info.ip
                );
                Ok(info)
            }
            Err(err) => {
                let message = err.to_string();
                tracing::warn!(
                    "STA connection failed from provisioning: ssid={} error={}; refreshing scan cache before restoring AP",
                    request.ssid,
                    message
                );
                self.refresh_scan_cache_before_ap_restore(&request.ssid)
                    .await;
                self.status
                    .set_error(
                        classify_connection_error(&message),
                        message,
                        Some(request.ssid.clone()),
                    )
                    .await?;
                self.start_provisioning_ap().await?;
                Err(err)
            }
        }
    }
}

fn classify_connection_error(message: &str) -> ErrorReason {
    if message.contains("dhcp_failed")
        || message.contains("dhcp_timeout")
        || message.contains("dhcp_no_address")
        || message.contains("multiple_ipv4_addresses_after_dhcp")
    {
        ErrorReason::DhcpFailed
    } else if message.contains("association_timeout") {
        ErrorReason::AssociationTimeout
    } else if message.contains("wrong_password") {
        ErrorReason::WrongPassword
    } else if message.contains("network_not_found") {
        ErrorReason::NetworkNotFound
    } else {
        ErrorReason::InternalError
    }
}
