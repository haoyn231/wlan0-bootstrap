use crate::device_profile::DeviceProfile;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::fs;
use tokio::io::AsyncWriteExt;
use tokio::net::UnixListener;
use tokio::sync::{broadcast, RwLock};

pub const SCHEMA_VERSION: u8 = 2;

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
pub enum WifiState {
    Booting,
    Preflight,
    Idle,
    Scanning,
    ConnectingKnown,
    Connected,
    Reconnecting,
    ProvisioningApStarting,
    ProvisioningApRunning,
    ProvisioningConnecting,
    Failed,
    ShuttingDown,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorReason {
    CommandMissing,
    PermissionDenied,
    InterfaceMissing,
    InterfaceBusy,
    ScanFailed,
    NoKnownNetwork,
    NetworkNotFound,
    WrongPassword,
    AssociationTimeout,
    DhcpFailed,
    ApStartFailed,
    StorageFailed,
    BackendUnavailable,
    Conflict,
    LeaseNotFound,
    InternalError,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionAttemptSource {
    Startup,
    Retry,
    Reconnect,
    Manual,
    KnownNetwork,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionAttemptState {
    Queued,
    Connecting,
    Connected,
    Failed,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct ConnectionAttempt {
    pub attempt_id: String,
    pub ssid: String,
    pub source: ConnectionAttemptSource,
    pub state: ConnectionAttemptState,
    pub error: Option<StatusError>,
    pub created_at: u64,
    pub updated_at: u64,
    pub next_retry_at: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct StatusError {
    pub reason: ErrorReason,
    pub message: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct NetworkDesiredState {
    pub business_ap_enabled: bool,
    pub sta_enabled: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct BackendObservedState {
    pub available: bool,
    pub initializing: bool,
    pub error: Option<StatusError>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StationState {
    Disabled,
    Disconnected,
    Scanning,
    Connecting,
    Connected,
    Error,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct StationObservedState {
    pub state: StationState,
    pub interface: String,
    pub ssid: Option<String>,
    pub address: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ApRole {
    Business,
    Provisioning,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct ApObservedState {
    pub running: bool,
    pub role: Option<ApRole>,
    pub interface: Option<String>,
    pub ssid: Option<String>,
    pub address: Option<String>,
    pub concurrent: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct StaLeaseStatus {
    pub lease_id: String,
    pub purpose: String,
    pub expires_at: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct NetworkObservedState {
    pub phase: WifiState,
    pub backend: BackendObservedState,
    pub station: StationObservedState,
    pub ap: ApObservedState,
    pub connection_attempt: Option<ConnectionAttempt>,
    pub sta_leases: Vec<StaLeaseStatus>,
    pub last_error: Option<StatusError>,
    pub device: Option<DeviceProfile>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct NetworkState {
    pub desired: NetworkDesiredState,
    pub observed: NetworkObservedState,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProvisioningMode {
    Concurrent,
    TimeDivision,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct ProvisioningState {
    pub active: bool,
    pub generation: u64,
    pub operation_in_progress: bool,
    pub mode: Option<ProvisioningMode>,
    pub last_error: Option<StatusError>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum AccessLinkKind {
    BusinessAp,
    ProvisioningAp,
    Station,
    Ethernet,
    Usb,
    Mdns,
    Adb,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CandidateHealth {
    Healthy,
    Unhealthy,
    ClientDependent,
    Unknown,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct AccessCandidate {
    pub kind: AccessLinkKind,
    pub interface: Option<String>,
    pub address: Option<String>,
    pub url: String,
    pub health: CandidateHealth,
    pub verified: bool,
    pub latency_ms: Option<u64>,
    pub last_success_at: Option<u64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ServiceHealth {
    Healthy,
    Degraded,
    Unhealthy,
    Unknown,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct AccessService {
    pub id: String,
    pub name: String,
    pub primary: bool,
    pub preferred_url: Option<String>,
    pub health: ServiceHealth,
    pub candidates: Vec<AccessCandidate>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MdnsState {
    Disabled,
    Stopped,
    Publishing,
    Published,
    Failed,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct AccessState {
    pub updated_at: u64,
    pub hostname: Option<String>,
    pub mdns: MdnsState,
    pub last_error: Option<String>,
    pub services: Vec<AccessService>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct StatusSnapshot {
    pub schema_version: u8,
    pub network: NetworkState,
    pub provisioning: ProvisioningState,
    pub access: AccessState,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct StatusEvent {
    pub schema_version: u8,
    pub event: String,
    pub snapshot: StatusSnapshot,
}

#[derive(Debug)]
pub struct StatusPublisher {
    snapshot: RwLock<StatusSnapshot>,
    status_path: PathBuf,
    event_socket_path: PathBuf,
    events: broadcast::Sender<StatusEvent>,
}

impl StatusPublisher {
    pub async fn new(
        status_path: PathBuf,
        event_socket_path: PathBuf,
        desired: NetworkDesiredState,
        station_interface: String,
    ) -> Result<Arc<Self>> {
        if let Some(parent) = status_path.parent() {
            fs::create_dir_all(parent)
                .await
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        if let Some(parent) = event_socket_path.parent() {
            fs::create_dir_all(parent)
                .await
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }

        let (events, _) = broadcast::channel(64);
        let publisher = Arc::new(Self {
            snapshot: RwLock::new(StatusSnapshot {
                schema_version: SCHEMA_VERSION,
                network: NetworkState {
                    desired,
                    observed: NetworkObservedState {
                        phase: WifiState::Booting,
                        backend: BackendObservedState {
                            available: false,
                            initializing: true,
                            error: None,
                        },
                        station: StationObservedState {
                            state: StationState::Disconnected,
                            interface: station_interface,
                            ssid: None,
                            address: None,
                        },
                        ap: ApObservedState::default(),
                        connection_attempt: None,
                        sta_leases: Vec::new(),
                        last_error: None,
                        device: None,
                    },
                },
                provisioning: ProvisioningState {
                    active: false,
                    generation: 0,
                    operation_in_progress: false,
                    mode: None,
                    last_error: None,
                },
                access: AccessState {
                    updated_at: unix_timestamp(),
                    hostname: None,
                    mdns: MdnsState::Stopped,
                    last_error: None,
                    services: Vec::new(),
                },
            }),
            status_path,
            event_socket_path,
            events,
        });
        publisher.publish("initialized").await?;
        Ok(publisher)
    }

    pub async fn start_event_server(self: &Arc<Self>) -> Result<()> {
        remove_socket_if_present(&self.event_socket_path).await?;
        let listener = UnixListener::bind(&self.event_socket_path)
            .with_context(|| format!("failed to bind {}", self.event_socket_path.display()))?;
        let events = self.events.clone();

        tokio::spawn(async move {
            loop {
                let (mut stream, _) = match listener.accept().await {
                    Ok(value) => value,
                    Err(err) => {
                        tracing::warn!("event socket accept failed: {err}");
                        continue;
                    }
                };
                let mut receiver = events.subscribe();
                tokio::spawn(async move {
                    while let Ok(event) = receiver.recv().await {
                        let line = match serde_json::to_vec(&event) {
                            Ok(line) => line,
                            Err(err) => {
                                tracing::warn!("failed to serialize status event: {err}");
                                continue;
                            }
                        };
                        if stream.write_all(&line).await.is_err()
                            || stream.write_all(b"\n").await.is_err()
                        {
                            break;
                        }
                    }
                });
            }
        });
        Ok(())
    }

    pub async fn snapshot(&self) -> StatusSnapshot {
        self.snapshot.read().await.clone()
    }

    pub async fn set_network_desired(&self, desired: NetworkDesiredState) -> Result<()> {
        self.snapshot.write().await.network.desired = desired;
        self.publish("network_desired_changed").await
    }

    pub async fn set_backend_available(&self) -> Result<()> {
        {
            let mut snapshot = self.snapshot.write().await;
            snapshot.network.observed.backend = BackendObservedState {
                available: true,
                initializing: false,
                error: None,
            };
            if snapshot
                .network
                .observed
                .last_error
                .as_ref()
                .is_some_and(|error| {
                    matches!(
                        error.reason,
                        ErrorReason::CommandMissing
                            | ErrorReason::PermissionDenied
                            | ErrorReason::InterfaceMissing
                            | ErrorReason::InterfaceBusy
                            | ErrorReason::BackendUnavailable
                    )
                })
            {
                snapshot.network.observed.last_error = None;
            }
        }
        self.publish("network_backend_ready").await
    }

    pub async fn set_backend_initializing(&self) -> Result<()> {
        {
            let mut snapshot = self.snapshot.write().await;
            snapshot.network.observed.backend = BackendObservedState {
                available: false,
                initializing: true,
                error: None,
            };
        }
        self.publish("network_backend_initializing").await
    }

    pub async fn set_backend_error(&self, reason: ErrorReason, message: String) -> Result<()> {
        let error = StatusError { reason, message };
        {
            let mut snapshot = self.snapshot.write().await;
            snapshot.network.observed.backend = BackendObservedState {
                available: false,
                initializing: false,
                error: Some(error.clone()),
            };
            snapshot.network.observed.last_error = Some(error);
        }
        self.publish("network_backend_failed").await
    }

    pub async fn set_device_profile(&self, device: DeviceProfile) -> Result<()> {
        self.snapshot.write().await.network.observed.device = Some(device);
        self.publish("device_profile_changed").await
    }

    pub async fn set_sta_leases(&self, leases: Vec<StaLeaseStatus>) -> Result<()> {
        self.snapshot.write().await.network.observed.sta_leases = leases;
        self.publish("sta_leases_changed").await
    }

    pub async fn set_ap_observed(&self, ap: ApObservedState) -> Result<()> {
        self.snapshot.write().await.network.observed.ap = ap;
        self.publish("ap_observed_changed").await
    }

    pub async fn set_connection_attempt(&self, attempt: Option<ConnectionAttempt>) -> Result<()> {
        {
            let mut snapshot = self.snapshot.write().await;
            if let Some(attempt) = &attempt {
                snapshot.network.observed.phase = match attempt.state {
                    ConnectionAttemptState::Queued => WifiState::Idle,
                    ConnectionAttemptState::Connecting => WifiState::ConnectingKnown,
                    ConnectionAttemptState::Connected => WifiState::Connected,
                    ConnectionAttemptState::Failed => WifiState::Failed,
                };
                snapshot.network.observed.station.state = match attempt.state {
                    ConnectionAttemptState::Queued => StationState::Disconnected,
                    ConnectionAttemptState::Connecting => StationState::Connecting,
                    ConnectionAttemptState::Connected => StationState::Connected,
                    ConnectionAttemptState::Failed => StationState::Error,
                };
                snapshot.network.observed.station.ssid = Some(attempt.ssid.clone());
                if attempt.state != ConnectionAttemptState::Connected {
                    snapshot.network.observed.station.address = None;
                }
            }
            snapshot.network.observed.connection_attempt = attempt;
        }
        self.publish("connection_attempt_changed").await
    }

    pub async fn set_provisioning(&self, provisioning: ProvisioningState) -> Result<()> {
        self.snapshot.write().await.provisioning = provisioning;
        self.publish("provisioning_changed").await
    }

    pub async fn set_access(&self, mut access: AccessState) -> Result<()> {
        access.updated_at = unix_timestamp();
        self.snapshot.write().await.access = access;
        self.publish("access_changed").await
    }

    pub async fn set_state(
        &self,
        state: WifiState,
        ssid: Option<String>,
        address: Option<String>,
    ) -> Result<()> {
        self.set_state_inner(state, ssid, address).await
    }

    async fn set_state_inner(
        &self,
        state: WifiState,
        ssid: Option<String>,
        address: Option<String>,
    ) -> Result<()> {
        {
            let mut snapshot = self.snapshot.write().await;
            snapshot.network.observed.phase = state;
            match state {
                WifiState::Scanning => {
                    snapshot.network.observed.station.state = StationState::Scanning;
                    snapshot.network.observed.station.ssid = None;
                    snapshot.network.observed.station.address = None;
                }
                WifiState::ConnectingKnown | WifiState::ProvisioningConnecting => {
                    snapshot.network.observed.station.state = StationState::Connecting;
                    snapshot.network.observed.station.ssid = ssid;
                    snapshot.network.observed.station.address = None;
                }
                WifiState::Connected => {
                    snapshot.network.observed.station.state = StationState::Connected;
                    snapshot.network.observed.station.ssid = ssid;
                    snapshot.network.observed.station.address = address;
                }
                WifiState::Reconnecting => {
                    snapshot.network.observed.station.state = StationState::Disconnected;
                    snapshot.network.observed.station.ssid = ssid;
                    snapshot.network.observed.station.address = None;
                }
                WifiState::Failed => {
                    snapshot.network.observed.station.state = StationState::Error;
                    snapshot.network.observed.station.ssid = ssid;
                    snapshot.network.observed.station.address = None;
                }
                WifiState::Booting
                | WifiState::Preflight
                | WifiState::Idle
                | WifiState::ShuttingDown => {
                    snapshot.network.observed.station.state = StationState::Disconnected;
                    snapshot.network.observed.station.ssid = None;
                    snapshot.network.observed.station.address = None;
                }
                WifiState::ProvisioningApStarting | WifiState::ProvisioningApRunning => {
                    // AP 与 STA 是独立观测维度。兼容的 AP phase 不能覆盖仍然有效的
                    // station 关联；当前运行时不再执行单接口时分切换。
                }
            }
        }
        self.publish("network_observed_changed").await
    }

    pub async fn set_error(
        &self,
        reason: ErrorReason,
        message: impl Into<String>,
        _ssid: Option<String>,
    ) -> Result<()> {
        let error = StatusError {
            reason,
            message: message.into(),
        };
        {
            let mut snapshot = self.snapshot.write().await;
            snapshot.network.observed.phase = WifiState::Failed;
            snapshot.network.observed.last_error = Some(error);
        }
        self.publish("network_error").await
    }

    pub async fn clear_station(&self, disabled: bool) -> Result<()> {
        {
            let mut snapshot = self.snapshot.write().await;
            snapshot.network.observed.station.state = if disabled {
                StationState::Disabled
            } else {
                StationState::Disconnected
            };
            snapshot.network.observed.station.ssid = None;
            snapshot.network.observed.station.address = None;
            snapshot.network.observed.phase = WifiState::Idle;
        }
        self.publish("station_changed").await
    }

    pub async fn clear_connection_attempt(&self) -> Result<()> {
        self.snapshot
            .write()
            .await
            .network
            .observed
            .connection_attempt = None;
        self.publish("connection_attempt_changed").await
    }

    pub async fn clear_global_error_if(&self, reason: ErrorReason) -> Result<()> {
        let mut changed = false;
        {
            let mut snapshot = self.snapshot.write().await;
            if snapshot
                .network
                .observed
                .last_error
                .as_ref()
                .is_some_and(|error| error.reason == reason)
            {
                snapshot.network.observed.last_error = None;
                changed = true;
            }
        }
        if changed {
            self.publish("network_error_cleared").await?;
        }
        Ok(())
    }

    pub fn subscribe(&self) -> broadcast::Receiver<StatusEvent> {
        self.events.subscribe()
    }

    pub async fn set_discovery_hostname(&self, hostname: String) -> Result<()> {
        {
            let mut snapshot = self.snapshot.write().await;
            snapshot.access.hostname = Some(hostname);
            snapshot.access.mdns = MdnsState::Stopped;
            snapshot.access.last_error = None;
        }
        self.publish("mdns_changed").await
    }

    pub async fn set_mdns_publishing(
        &self,
        hostname: String,
        _address: String,
        _port: u16,
    ) -> Result<()> {
        {
            let mut snapshot = self.snapshot.write().await;
            snapshot.access.hostname = Some(hostname);
            snapshot.access.mdns = MdnsState::Publishing;
            snapshot.access.last_error = None;
        }
        self.publish("mdns_changed").await
    }

    async fn publish(&self, event: &str) -> Result<()> {
        // v2 仍保持“先快照、后事件”的顺序，订阅者丢事件时可以从 status.json 恢复。
        let snapshot = self.snapshot.read().await.clone();
        let bytes = serde_json::to_vec_pretty(&snapshot).context("failed to serialize status")?;
        atomic_write(&self.status_path, &bytes).await?;
        let _ = self.events.send(StatusEvent {
            schema_version: SCHEMA_VERSION,
            event: event.to_string(),
            snapshot,
        });
        Ok(())
    }
}

async fn remove_socket_if_present(path: &Path) -> Result<()> {
    match fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| format!("failed to remove {}", path.display())),
    }
}

async fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let temp_path = path.with_extension("tmp");
    fs::write(&temp_path, bytes)
        .await
        .with_context(|| format!("failed to write {}", temp_path.display()))?;
    fs::rename(&temp_path, path)
        .await
        .with_context(|| format!("failed to replace {}", path.display()))?;
    Ok(())
}

pub fn unix_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_dimensions_do_not_clear_access_services() {
        let mut snapshot = StatusSnapshot {
            schema_version: SCHEMA_VERSION,
            network: NetworkState {
                desired: NetworkDesiredState {
                    business_ap_enabled: false,
                    sta_enabled: true,
                },
                observed: NetworkObservedState {
                    phase: WifiState::Failed,
                    backend: BackendObservedState {
                        available: false,
                        initializing: false,
                        error: None,
                    },
                    station: StationObservedState {
                        state: StationState::Error,
                        interface: "wlan0".to_string(),
                        ssid: None,
                        address: None,
                    },
                    ap: ApObservedState::default(),
                    connection_attempt: None,
                    sta_leases: Vec::new(),
                    last_error: None,
                    device: None,
                },
            },
            provisioning: ProvisioningState {
                active: false,
                generation: 0,
                operation_in_progress: false,
                mode: None,
                last_error: None,
            },
            access: AccessState {
                updated_at: 0,
                hostname: None,
                mdns: MdnsState::Stopped,
                last_error: None,
                services: Vec::new(),
            },
        };
        snapshot.network.observed.phase = WifiState::Scanning;
        assert_eq!(snapshot.schema_version, 2);
        assert!(snapshot.access.services.is_empty());
    }

    #[tokio::test]
    async fn network_error_keeps_existing_access_candidates() {
        let base =
            std::env::temp_dir().join(format!("wlan0-bootstrap-status-v2-{}", std::process::id()));
        let publisher = StatusPublisher::new(
            base.join("status.json"),
            base.join("events.sock"),
            NetworkDesiredState {
                business_ap_enabled: false,
                sta_enabled: true,
            },
            "wlan0".to_string(),
        )
        .await
        .expect("publisher should start");
        publisher
            .set_access(AccessState {
                updated_at: 0,
                hostname: None,
                mdns: MdnsState::Stopped,
                last_error: None,
                services: vec![AccessService {
                    id: "camera".to_string(),
                    name: "Camera".to_string(),
                    primary: true,
                    preferred_url: Some("http://192.168.100.1:1080/".to_string()),
                    health: ServiceHealth::Healthy,
                    candidates: Vec::new(),
                }],
            })
            .await
            .expect("access should publish");
        publisher
            .set_error(ErrorReason::InterfaceMissing, "no wlan0", None)
            .await
            .expect("error should publish");

        assert_eq!(publisher.snapshot().await.access.services.len(), 1);
        std::fs::remove_dir_all(base).ok();
    }

    #[tokio::test]
    async fn provisioning_ap_state_does_not_pollute_station_observation() {
        let base =
            std::env::temp_dir().join(format!("wlan0-bootstrap-status-ap-{}", std::process::id()));
        let publisher = StatusPublisher::new(
            base.join("status.json"),
            base.join("events.sock"),
            NetworkDesiredState {
                business_ap_enabled: false,
                sta_enabled: true,
            },
            "wlan0".to_string(),
        )
        .await
        .expect("publisher should start");
        publisher
            .set_state(
                WifiState::Connected,
                Some("home-wifi".to_string()),
                Some("192.168.1.20".to_string()),
            )
            .await
            .expect("STA state should publish");
        publisher
            .set_state(
                WifiState::ProvisioningApRunning,
                Some("setup-ap".to_string()),
                Some("192.168.4.1:80".to_string()),
            )
            .await
            .expect("AP state should publish");

        let station = publisher.snapshot().await.network.observed.station;
        assert_eq!(station.state, StationState::Connected);
        assert_eq!(station.ssid.as_deref(), Some("home-wifi"));
        assert_eq!(station.address.as_deref(), Some("192.168.1.20"));
        std::fs::remove_dir_all(base).ok();
    }

    #[tokio::test]
    async fn newer_connection_attempt_replaces_historical_failure_without_stopping_ap() {
        let base = std::env::temp_dir().join(format!(
            "wlan0-bootstrap-status-attempt-{}",
            std::process::id()
        ));
        let publisher = StatusPublisher::new(
            base.join("status.json"),
            base.join("events.sock"),
            NetworkDesiredState {
                business_ap_enabled: true,
                sta_enabled: true,
            },
            "wlan0".to_string(),
        )
        .await
        .expect("publisher should start");
        publisher
            .set_ap_observed(ApObservedState {
                running: true,
                role: Some(ApRole::Provisioning),
                interface: Some("wlan0_ap".to_string()),
                ssid: Some("wlan0-bootstrap".to_string()),
                address: Some("192.168.4.1".to_string()),
                concurrent: true,
            })
            .await
            .expect("AP state should publish");
        publisher
            .set_connection_attempt(Some(ConnectionAttempt {
                attempt_id: "old".to_string(),
                ssid: "Old".to_string(),
                source: ConnectionAttemptSource::Manual,
                state: ConnectionAttemptState::Failed,
                error: Some(StatusError {
                    reason: ErrorReason::WrongPassword,
                    message: "wrong password".to_string(),
                }),
                created_at: 1,
                updated_at: 2,
                next_retry_at: None,
            }))
            .await
            .expect("old attempt should publish");
        publisher
            .set_connection_attempt(Some(ConnectionAttempt {
                attempt_id: "new".to_string(),
                ssid: "New".to_string(),
                source: ConnectionAttemptSource::Manual,
                state: ConnectionAttemptState::Queued,
                error: None,
                created_at: 3,
                updated_at: 3,
                next_retry_at: None,
            }))
            .await
            .expect("new attempt should publish");

        let snapshot = publisher.snapshot().await;
        let attempt = snapshot
            .network
            .observed
            .connection_attempt
            .expect("attempt should exist");
        assert_eq!(attempt.attempt_id, "new");
        assert!(attempt.error.is_none());
        assert!(snapshot.network.observed.ap.running);
        std::fs::remove_dir_all(base).ok();
    }

    #[tokio::test]
    async fn subscribers_receive_complete_status_events() {
        let base = std::env::temp_dir().join(format!(
            "wlan0-bootstrap-status-events-{}",
            std::process::id()
        ));
        let publisher = StatusPublisher::new(
            base.join("status.json"),
            base.join("events.sock"),
            NetworkDesiredState {
                business_ap_enabled: true,
                sta_enabled: true,
            },
            "wlan0".to_string(),
        )
        .await
        .expect("publisher should start");
        let mut receiver = publisher.subscribe();
        publisher
            .clear_station(false)
            .await
            .expect("station state should publish");

        let event = tokio::time::timeout(std::time::Duration::from_secs(1), receiver.recv())
            .await
            .expect("event receive should not time out")
            .expect("event channel should remain open");

        assert_eq!(event.schema_version, SCHEMA_VERSION);
        assert_eq!(event.event, "station_changed");
        assert_eq!(
            event.snapshot.network.observed.station.state,
            StationState::Disconnected
        );
        std::fs::remove_dir_all(base).ok();
    }
}
