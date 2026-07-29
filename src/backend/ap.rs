use super::WpaCtrlBackend;
use crate::status::ApRole;
use anyhow::{anyhow, Context, Result};
use std::path::Path;
use std::time::Duration;
use tokio::fs;
use tokio::process::{Child, Command};

#[derive(Debug, Clone)]
struct ApSettings {
    role: ApRole,
    ssid: String,
    password: String,
    gateway_cidr: String,
    dhcp_range: String,
    hw_mode: String,
    channel: u8,
    wpa: u8,
    wpa_key_mgmt: String,
    wpa_pairwise: String,
    rsn_pairwise: String,
}

impl WpaCtrlBackend {
    async fn start_ap(&self, settings: &ApSettings) -> Result<()> {
        let preferred_iface = self.provisioning_ap_interface();
        if preferred_iface != self.config.interface.name {
            match self.start_ap_on_interface(settings, &preferred_iface).await {
                Ok(()) => {
                    if let Err(err) = self.ensure_station_daemon_running().await {
                        // AP 已经成功运行，STA daemon 恢复失败只能降级 STA，不能反向拆除 AP。
                        tracing::warn!(
                            "permanent device AP is running but STA daemon is unavailable: {}",
                            err
                        );
                    }
                    return Ok(());
                }
                Err(err) => {
                    tracing::warn!(
                        "failed to start permanent device AP on {}; keeping AP availability by falling back to {}: {}",
                        preferred_iface,
                        self.config.interface.name,
                        err
                    );
                    let _ = self.stop_ap().await;
                }
            }
        }

        // 虚拟 AP 不可用时，产品要求仍以 AP 可用性为最高优先级。
        // 因此停止 wlan0 上的 STA 进程后固定承载 AP；后续 actor 会把 STA 标记为并发不支持，
        // 不会再通过关闭 AP 的时分方式尝试联网。
        self.suspend_station_daemon().await?;
        self.start_ap_on_interface(settings, &self.config.interface.name)
            .await
    }

    async fn start_ap_on_interface(&self, settings: &ApSettings, iface: &str) -> Result<()> {
        // AP/DHCP 仍然调用系统 hostapd 和 dnsmasq。
        // 这里不做内置 AP 或 DHCP server，实现边界保持清晰。
        tracing::info!("preparing AP services on {}", iface);
        let _ = self.stop_ap().await;
        self.ensure_ap_interface(iface).await?;
        self.flush_interface_ipv4_for(iface).await?;
        if iface == self.config.interface.name {
            self.apply_bcmdhd_mode_switch_reset_quirk("to_ap").await?;
        }
        let output = Command::new(&self.config.commands.ip)
            .arg("addr")
            .arg("add")
            .arg(&settings.gateway_cidr)
            .arg("dev")
            .arg(iface)
            .output()
            .await
            .context("failed to assign AP address")?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !stderr.contains("File exists") {
                return Err(anyhow!("failed to assign AP address: {}", stderr));
            }
        }
        tracing::info!("assigned AP address {} to {}", settings.gateway_cidr, iface);

        // 这里的 wpa_passphrase 是 hostapd 配置项，表示设备 AP 的接入密码；
        // 它不是 wpa_passphrase 命令，也不参与 STA 已知网络密码的持久化。
        let hostapd_conf = format!(
            "interface={}\nssid={}\nwpa={}\nwpa_passphrase={}\nhw_mode={}\nchannel={}\nwpa_key_mgmt={}\nwpa_pairwise={}\nrsn_pairwise={}\n",
            iface,
            settings.ssid,
            settings.wpa,
            settings.password,
            settings.hw_mode,
            settings.channel,
            settings.wpa_key_mgmt,
            settings.wpa_pairwise,
            settings.rsn_pairwise
        );
        fs::write(&self.config.paths.hostapd_config, hostapd_conf.as_bytes())
            .await
            .with_context(|| {
                format!(
                    "failed to write {}",
                    self.config.paths.hostapd_config.display()
                )
            })?;

        let hostapd = Command::new(&self.config.commands.hostapd)
            .arg(&self.config.paths.hostapd_config)
            .spawn()
            .context("failed to start hostapd")?;
        *self.hostapd.lock().await = Some(hostapd);
        tokio::time::sleep(Duration::from_secs(1)).await;
        self.ensure_child_running(&self.hostapd, "hostapd").await?;
        tracing::info!(
            "hostapd started: interface={} ssid={} channel={}",
            iface,
            settings.ssid,
            settings.channel
        );

        let ap_ip = settings
            .gateway_cidr
            .split_once('/')
            .map(|(ip, _)| ip)
            .unwrap_or(settings.gateway_cidr.as_str());
        let dnsmasq = Command::new(&self.config.commands.dnsmasq)
            // 目标设备可能已经在 usb0 等调试网口上运行 DHCP 服务。
            // dnsmasq 必须限制在本程序管理的 Wi-Fi 接口和 AP 网关地址上，
            // 避免绑定 0.0.0.0:67 时和系统已有 DHCP 服务冲突。
            .arg(format!("--interface={}", iface))
            .arg("--bind-interfaces")
            .arg(format!("--listen-address={}", ap_ip))
            .arg(format!(
                "--dhcp-range={}",
                format_dnsmasq_dhcp_range(iface, &settings.dhcp_range)
            ))
            .arg("--local=/setup/")
            .arg(format!("--address=/headcam.setup/{}", ap_ip))
            .arg(format!("--address=/#/{}", ap_ip))
            .arg("--no-resolv")
            .arg("--no-hosts")
            .arg("--no-daemon")
            .spawn()
            .context("failed to start dnsmasq")?;
        *self.dnsmasq.lock().await = Some(dnsmasq);
        tokio::time::sleep(Duration::from_millis(300)).await;
        self.ensure_child_running(&self.dnsmasq, "dnsmasq").await?;
        tracing::info!(
            "dnsmasq started: interface={} listen_address={} dhcp_range={}",
            iface,
            ap_ip,
            format_dnsmasq_dhcp_range(iface, &settings.dhcp_range)
        );

        *self.current_ap_interface.lock().await = Some(iface.to_string());
        *self.current_ap_gateway_cidr.lock().await = Some(settings.gateway_cidr.clone());
        *self.current_ap_role.lock().await = Some(settings.role);
        Ok(())
    }

    pub async fn start_device_ap(&self) -> Result<()> {
        let ap = &self.config.ap;
        let settings = ApSettings {
            role: ApRole::Provisioning,
            ssid: self.provisioning_ap_ssid().await?,
            password: ap.password.clone(),
            gateway_cidr: ap.gateway_cidr.clone(),
            dhcp_range: ap.dhcp_range.clone(),
            hw_mode: ap.hw_mode.clone(),
            channel: ap.channel,
            wpa: ap.wpa,
            wpa_key_mgmt: ap.wpa_key_mgmt.clone(),
            wpa_pairwise: ap.wpa_pairwise.clone(),
            rsn_pairwise: ap.rsn_pairwise.clone(),
        };
        self.start_ap(&settings).await
    }

    pub(super) fn provisioning_ap_interface(&self) -> String {
        self.config.interface.ap_name.clone()
    }

    pub async fn provisioning_ap_ssid(&self) -> Result<String> {
        // 设备 AP 名称和 mDNS hostname 复用配置里的 device_id 后缀。
        // 量产首次启动时该字段可为空，现场写入编号并重启后再追加到名称上。
        Ok(crate::discovery::format_ap_ssid(
            &self.config.ap.ssid_prefix,
            &self.config.discovery.device_id,
        ))
    }

    pub async fn provisioning_ap_retained(&self) -> bool {
        let guard = self.current_ap_interface.lock().await;
        guard.as_deref() == Some(self.config.interface.ap_name.as_str())
    }

    pub async fn current_ap_interface(&self) -> Option<String> {
        self.current_ap_interface.lock().await.clone()
    }

    pub async fn stop_active_ap(&self) -> Result<()> {
        self.stop_ap().await
    }

    pub async fn ap_is_running(&self) -> bool {
        child_is_running(&self.hostapd).await && child_is_running(&self.dnsmasq).await
    }

    async fn ensure_ap_interface(&self, iface: &str) -> Result<()> {
        if interface_exists(iface).await {
            return Ok(());
        }

        if iface == self.config.interface.name {
            return Err(anyhow!("interface {} not found", iface));
        }

        tracing::info!(
            "creating permanent device AP interface: phy_interface={} ap_interface={}",
            self.config.interface.name,
            iface
        );
        let output = Command::new(&self.config.commands.iw)
            .arg("dev")
            .arg(&self.config.interface.name)
            .arg("interface")
            .arg("add")
            .arg(iface)
            .arg("type")
            .arg("__ap")
            .output()
            .await
            .with_context(|| {
                format!(
                    "failed to create AP interface {}; command {} unavailable",
                    iface, self.config.commands.iw
                )
            })?;

        if !output.status.success() {
            return Err(anyhow!(
                "failed to create AP interface {}: {}",
                iface,
                String::from_utf8_lossy(&output.stderr)
            ));
        }

        *self.created_ap_interface.lock().await = Some(iface.to_string());
        self.set_interface_up_for(iface).await?;
        Ok(())
    }

    pub(super) async fn apply_bcmdhd_mode_switch_reset_quirk(&self, context: &str) -> Result<()> {
        if !self.config.platform.auto_driver_quirks {
            return Ok(());
        }

        let profile = self.device_profile.read().await.clone();
        let Some(profile) = profile else {
            return Ok(());
        };

        if !profile.has_quirk("rockchip_bcmdhd_ap_mode_reset") {
            return Ok(());
        }

        // RK + Broadcom bcmdhd 在 AP/STA 模式切换中会保留部分固件状态。
        // 进入 AP 前不复位，hostapd 第二次启动可能报 beacon/security 参数错误；
        // 从 AP 切回 STA 前不复位，wpa_supplicant 可能在 ASSOCIATING 后被 AP 拒绝。
        // 这里仅对自动识别出的 bcmdhd 设备做接口 down/up 复位，不影响其他平台。
        tracing::info!(
            "applying platform quirk rockchip_bcmdhd_ap_mode_reset on {}: context={}",
            self.config.interface.name,
            context
        );
        self.set_interface_down().await?;
        tokio::time::sleep(Duration::from_millis(
            self.config.platform.ap_mode_reset_delay_ms,
        ))
        .await;
        self.set_interface_up().await?;
        tokio::time::sleep(Duration::from_millis(
            self.config.platform.ap_mode_reset_delay_ms,
        ))
        .await;
        Ok(())
    }

    pub(super) async fn flush_interface_ipv4(&self) -> Result<()> {
        // wlan0 固定承载设备 AP 前清理 STA 阶段遗留的 IPv4 地址。
        // 如果使用 wlan0_ap 并发路径，只会清理 AP 虚拟接口自己的地址。
        self.flush_interface_ipv4_for(&self.config.interface.name)
            .await
    }

    pub(super) async fn flush_interface_ipv4_for(&self, iface: &str) -> Result<()> {
        let output = Command::new(&self.config.commands.ip)
            .arg("-4")
            .arg("addr")
            .arg("flush")
            .arg("dev")
            .arg(iface)
            .output()
            .await
            .context("failed to flush interface IPv4 addresses")?;

        if output.status.success() {
            return Ok(());
        }

        Err(anyhow!(
            "failed to flush interface IPv4 addresses: {}",
            String::from_utf8_lossy(&output.stderr)
        ))
    }

    pub(super) async fn set_interface_up(&self) -> Result<()> {
        self.set_interface_up_for(&self.config.interface.name).await
    }

    async fn set_interface_up_for(&self, iface: &str) -> Result<()> {
        let output = Command::new(&self.config.commands.ip)
            .arg("link")
            .arg("set")
            .arg(iface)
            .arg("up")
            .output()
            .await
            .context("failed to run ip link set up")?;

        if output.status.success() {
            return Ok(());
        }

        Err(anyhow!(
            "failed to set interface up: {}",
            String::from_utf8_lossy(&output.stderr)
        ))
    }

    async fn set_interface_down(&self) -> Result<()> {
        let output = Command::new(&self.config.commands.ip)
            .arg("link")
            .arg("set")
            .arg(&self.config.interface.name)
            .arg("down")
            .output()
            .await
            .context("failed to run ip link set down")?;

        if output.status.success() {
            return Ok(());
        }

        Err(anyhow!(
            "failed to set interface down: {}",
            String::from_utf8_lossy(&output.stderr)
        ))
    }

    async fn ensure_child_running(
        &self,
        child_slot: &tokio::sync::Mutex<Option<Child>>,
        name: &str,
    ) -> Result<()> {
        let mut guard = child_slot.lock().await;
        let Some(child) = guard.as_mut() else {
            return Err(anyhow!("{} process was not started", name));
        };

        match child.try_wait() {
            Ok(Some(status)) => {
                drop(guard);
                let _ = self.stop_ap().await;
                Err(anyhow!(
                    "{} exited immediately with status {}",
                    name,
                    status
                ))
            }
            Ok(None) => Ok(()),
            Err(err) => {
                drop(guard);
                let _ = self.stop_ap().await;
                Err(anyhow!("failed to check {} process status: {}", name, err))
            }
        }
    }

    pub(super) async fn stop_ap(&self) -> Result<()> {
        let iface = self
            .current_ap_interface
            .lock()
            .await
            .clone()
            .unwrap_or_else(|| self.provisioning_ap_interface());
        let gateway_cidr = self
            .current_ap_gateway_cidr
            .lock()
            .await
            .clone()
            .unwrap_or_else(|| self.config.ap.gateway_cidr.clone());
        if let Some(mut child) = self.dnsmasq.lock().await.take() {
            tracing::info!("stopping dnsmasq for permanent device AP");
            let _ = child.kill().await;
        }
        if let Some(mut child) = self.hostapd.lock().await.take() {
            tracing::info!("stopping hostapd for permanent device AP");
            let _ = child.kill().await;
        }

        let output = Command::new(&self.config.commands.ip)
            .arg("addr")
            .arg("del")
            .arg(&gateway_cidr)
            .arg("dev")
            .arg(&iface)
            .output()
            .await
            .context("failed to remove AP address")?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !stderr.contains("Cannot assign requested address")
                && !stderr.contains("Cannot find device")
            {
                return Err(anyhow!("failed to remove AP address: {}", stderr));
            }
        } else {
            tracing::info!("removed AP address {} from {}", gateway_cidr, iface);
        }

        match fs::remove_file(&self.config.paths.hostapd_config).await {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => tracing::warn!(
                "failed to remove {}: {}",
                self.config.paths.hostapd_config.display(),
                err
            ),
        }

        self.delete_created_ap_interface(&iface).await?;
        *self.current_ap_interface.lock().await = None;
        *self.current_ap_gateway_cidr.lock().await = None;
        *self.current_ap_role.lock().await = None;
        Ok(())
    }

    async fn delete_created_ap_interface(&self, iface: &str) -> Result<()> {
        let created = self.created_ap_interface.lock().await.clone();
        if created.as_deref() != Some(iface) {
            return Ok(());
        }

        tracing::info!("deleting permanent device AP interface {}", iface);
        let output = Command::new(&self.config.commands.iw)
            .arg("dev")
            .arg(iface)
            .arg("del")
            .output()
            .await
            .with_context(|| format!("failed to delete AP interface {}", iface))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !stderr.contains("No such device") && !stderr.contains("No such file") {
                return Err(anyhow!(
                    "failed to delete AP interface {}: {}",
                    iface,
                    stderr
                ));
            }
        }

        *self.created_ap_interface.lock().await = None;
        Ok(())
    }
}

async fn interface_exists(iface: &str) -> bool {
    fs::metadata(Path::new("/sys/class/net").join(iface))
        .await
        .is_ok()
}

async fn child_is_running(child_slot: &tokio::sync::Mutex<Option<Child>>) -> bool {
    let mut guard = child_slot.lock().await;
    let Some(child) = guard.as_mut() else {
        return false;
    };
    matches!(child.try_wait(), Ok(None))
}

fn format_dnsmasq_dhcp_range(iface: &str, range: &str) -> String {
    if range.starts_with("interface:") {
        range.to_string()
    } else {
        format!("interface:{},{}", iface, range)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_dnsmasq_dhcp_range_binds_range_to_interface() {
        assert_eq!(
            format_dnsmasq_dhcp_range("wlan0", "192.168.4.100,192.168.4.200,12h"),
            "interface:wlan0,192.168.4.100,192.168.4.200,12h"
        );
        assert_eq!(
            format_dnsmasq_dhcp_range("wlan0", "interface:wlan1,10.0.0.10,10.0.0.20,1h"),
            "interface:wlan1,10.0.0.10,10.0.0.20,1h"
        );
    }
}
