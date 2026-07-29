use super::{ConnectedInfo, WpaCtrlBackend};
use crate::status::WifiState;
use crate::structs::ConnectionRequest;
use anyhow::{anyhow, Result};

impl WpaCtrlBackend {
    pub async fn connect_with_device_ap(
        &self,
        request: &ConnectionRequest,
    ) -> Result<ConnectedInfo> {
        self.status
            .set_state(WifiState::ConnectingKnown, Some(request.ssid.clone()), None)
            .await?;

        if !self.provisioning_ap_retained().await {
            return Err(anyhow!(
                "ap_sta_concurrency_unavailable; permanent device AP remains active"
            ));
        }
        tracing::info!(
            "connecting STA while retaining permanent device AP: ap_interface={:?} target_ssid={}",
            self.current_ap_interface().await,
            request.ssid
        );
        self.ensure_station_daemon_running().await?;
        self.connect_station(request).await
    }
}
