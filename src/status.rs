use crate::adapter::{AdapterMatch, AdapterMetadata, ProvisioningPlan, WifiCapabilities, WifiMode};
use crate::device_profile::DeviceProfile;
use crate::structs::Network;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::fs;
use tokio::sync::RwLock;

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WifiState {
    Starting,
    Scanning,
    Connecting,
    Connected,
    Provisioning,
    Disconnected,
    Failed,
    ShuttingDown,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct StatusError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct AdapterStatus {
    pub id: String,
    pub module: String,
    pub expected_drivers: Vec<String>,
    pub expected_kernel_modules: Vec<String>,
    pub verified_platforms: Vec<String>,
    pub profile_match: AdapterMatch,
    pub capabilities: WifiCapabilities,
    pub effective_mode: WifiMode,
    pub session_plan: Option<ProvisioningPlan>,
    pub session_degraded: bool,
    pub degradation_reason: Option<String>,
}

impl AdapterStatus {
    pub fn new(metadata: &AdapterMetadata, capabilities: WifiCapabilities) -> Self {
        Self {
            id: metadata.id.to_string(),
            module: metadata.module.to_string(),
            expected_drivers: metadata
                .expected_drivers
                .iter()
                .map(|value| (*value).to_string())
                .collect(),
            expected_kernel_modules: metadata
                .expected_kernel_modules
                .iter()
                .map(|value| (*value).to_string())
                .collect(),
            verified_platforms: metadata
                .verified_platforms
                .iter()
                .map(|value| (*value).to_string())
                .collect(),
            profile_match: AdapterMatch::Unknown,
            capabilities,
            effective_mode: WifiMode::Down,
            session_plan: None,
            session_degraded: false,
            degradation_reason: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct ProvisioningStatus {
    pub active: bool,
    pub interface: Option<String>,
    pub scan_allowed: bool,
    pub operation_in_progress: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct StatusSnapshot {
    pub state: WifiState,
    pub ssid: Option<String>,
    pub address: Option<String>,
    pub provisioning: ProvisioningStatus,
    pub adapter: AdapterStatus,
    pub networks: Vec<Network>,
    pub device: Option<DeviceProfile>,
    pub last_error: Option<StatusError>,
}

pub struct StatusPublisher {
    snapshot: RwLock<StatusSnapshot>,
    path: PathBuf,
}

impl StatusPublisher {
    pub async fn new(path: PathBuf, adapter: AdapterStatus) -> Result<Arc<Self>> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .await
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        let publisher = Arc::new(Self {
            snapshot: RwLock::new(StatusSnapshot {
                state: WifiState::Starting,
                ssid: None,
                address: None,
                provisioning: ProvisioningStatus {
                    active: false,
                    interface: None,
                    scan_allowed: false,
                    operation_in_progress: false,
                },
                adapter,
                networks: Vec::new(),
                device: None,
                last_error: None,
            }),
            path,
        });
        publisher.persist().await?;
        Ok(publisher)
    }

    pub async fn snapshot(&self) -> StatusSnapshot {
        self.snapshot.read().await.clone()
    }

    pub async fn set_prepared(
        &self,
        profile: DeviceProfile,
        profile_match: AdapterMatch,
    ) -> Result<()> {
        self.update(|snapshot| {
            snapshot.device = Some(profile);
            snapshot.adapter.profile_match = profile_match;
            snapshot.last_error = None;
        })
        .await
    }

    pub async fn set_state(
        &self,
        state: WifiState,
        mode: WifiMode,
        ssid: Option<String>,
        address: Option<String>,
    ) -> Result<()> {
        self.update(|snapshot| {
            snapshot.state = state;
            snapshot.adapter.effective_mode = mode;
            snapshot.ssid = ssid;
            snapshot.address = address;
            snapshot.last_error = None;
        })
        .await
    }

    pub async fn set_error(&self, code: &str, message: impl Into<String>) -> Result<()> {
        let message = message.into();
        self.update(|snapshot| {
            snapshot.last_error = Some(StatusError {
                code: code.to_string(),
                message,
            });
            if !snapshot.provisioning.active {
                snapshot.state = WifiState::Failed;
            }
        })
        .await
    }

    pub async fn set_networks(&self, networks: Vec<Network>) -> Result<()> {
        self.update(|snapshot| snapshot.networks = networks).await
    }

    pub async fn start_provisioning(
        &self,
        plan: ProvisioningPlan,
        interface: String,
        scan_allowed: bool,
        degraded: bool,
        degradation_reason: Option<String>,
    ) -> Result<()> {
        self.update(|snapshot| {
            snapshot.state = WifiState::Provisioning;
            snapshot.provisioning.active = true;
            snapshot.provisioning.interface = Some(interface);
            snapshot.provisioning.scan_allowed = scan_allowed;
            snapshot.provisioning.operation_in_progress = false;
            snapshot.adapter.effective_mode =
                if matches!(plan, ProvisioningPlan::ConcurrentVirtualInterface { .. }) {
                    WifiMode::ConcurrentApSta
                } else {
                    WifiMode::ProvisioningAp
                };
            snapshot.adapter.session_plan = Some(plan);
            snapshot.adapter.session_degraded = degraded;
            snapshot.adapter.degradation_reason = degradation_reason;
            snapshot.last_error = None;
        })
        .await
    }

    pub async fn set_provisioning_operation(&self, active: bool) -> Result<()> {
        self.update(|snapshot| snapshot.provisioning.operation_in_progress = active)
            .await
    }

    pub async fn set_session_degradation(&self, reason: String) -> Result<()> {
        self.update(|snapshot| {
            snapshot.adapter.session_degraded = true;
            snapshot.adapter.degradation_reason = Some(reason);
            snapshot.adapter.session_plan = Some(ProvisioningPlan::TdmPrimaryInterface);
            snapshot.adapter.effective_mode = WifiMode::Station;
            snapshot.provisioning.scan_allowed = false;
        })
        .await
    }

    pub async fn finish_provisioning(&self, retain_ap: bool) -> Result<()> {
        self.update(|snapshot| {
            snapshot.provisioning.operation_in_progress = false;
            if !retain_ap {
                snapshot.provisioning.active = false;
                snapshot.provisioning.interface = None;
                snapshot.provisioning.scan_allowed = false;
                snapshot.adapter.session_plan = None;
            }
        })
        .await
    }

    async fn update(&self, update: impl FnOnce(&mut StatusSnapshot)) -> Result<()> {
        {
            let mut snapshot = self.snapshot.write().await;
            update(&mut snapshot);
        }
        self.persist().await
    }

    async fn persist(&self) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(&*self.snapshot.read().await)
            .context("failed to serialize status snapshot")?;
        fs::write(&self.path, bytes)
            .await
            .with_context(|| format!("failed to write {}", self.path.display()))
    }
}
