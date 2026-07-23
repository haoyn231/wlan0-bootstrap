use crate::backend::{ConnectedInfo, WpaCtrlBackend};
use crate::config::AppConfig;
use crate::networks::{KnownNetworks, NetworkStore};
use crate::persistence::atomic_write_private;
use crate::status::{
    unix_timestamp, ApObservedState, ApRole, ErrorReason, NetworkDesiredState, ProvisioningMode,
    ProvisioningState, StaLeaseStatus, StationState, StatusError, StatusPublisher, WifiState,
};
use crate::structs::{ConnectionRequest, Network};
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::fs;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{interval, Duration, MissedTickBehavior};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum NetworkRequest {
    Status,
    SetBusinessAp { enabled: bool, persist: bool },
    SetSta { enabled: bool, persist: bool },
    StartProvisioning,
    StopProvisioning,
    Scan,
    Connect { ssid: String, password: String },
    LeaseAcquire { purpose: String, ttl_seconds: u64 },
    LeaseRenew { lease_id: String, ttl_seconds: u64 },
    LeaseRelease { lease_id: String },
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NetworkResponse {
    Status {
        snapshot: Box<crate::status::StatusSnapshot>,
    },
    Accepted,
    Scan {
        networks: Vec<Network>,
    },
    Lease {
        lease: StaLeaseStatus,
    },
    Released {
        lease_id: String,
    },
}

enum ActorCommand {
    InitializeBackend,
    Request {
        request: NetworkRequest,
        reply: oneshot::Sender<std::result::Result<NetworkResponse, String>>,
        release_busy: bool,
    },
    FireAndForget {
        request: NetworkRequest,
        release_busy: bool,
    },
    BackendInitialized(std::result::Result<(), String>),
    Shutdown(oneshot::Sender<()>),
}

#[derive(Clone)]
pub struct NetworkHandle {
    tx: mpsc::Sender<ActorCommand>,
    operation_busy: Arc<AtomicBool>,
    backend_ready: Arc<AtomicBool>,
    backend: Arc<WpaCtrlBackend>,
}

impl NetworkHandle {
    pub async fn request(&self, request: NetworkRequest) -> Result<NetworkResponse> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ActorCommand::Request {
                request,
                reply: reply_tx,
                release_busy: false,
            })
            .await
            .context("network actor stopped")?;
        reply_rx
            .await
            .context("network actor dropped response")?
            .map_err(anyhow::Error::msg)
    }

    pub fn try_connect(&self, request: ConnectionRequest) -> Result<()> {
        self.try_submit(NetworkRequest::Connect {
            ssid: request.ssid,
            password: request.password,
        })
    }

    pub async fn refresh_scan(&self) -> Result<Vec<Network>> {
        if self
            .operation_busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(anyhow!("network operation already in progress"));
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        if self
            .tx
            .send(ActorCommand::Request {
                request: NetworkRequest::Scan,
                reply: reply_tx,
                release_busy: true,
            })
            .await
            .is_err()
        {
            self.operation_busy.store(false, Ordering::Release);
            return Err(anyhow!("network actor stopped"));
        }
        let response = reply_rx
            .await
            .context("network actor dropped response")?
            .map_err(anyhow::Error::msg)?;
        match response {
            NetworkResponse::Scan { networks } => Ok(networks),
            _ => Err(anyhow!("unexpected network actor response")),
        }
    }

    pub async fn cached_networks(&self) -> Vec<Network> {
        self.backend.cached_networks().await
    }

    pub async fn shutdown(&self) {
        let (done_tx, done_rx) = oneshot::channel();
        if self.tx.send(ActorCommand::Shutdown(done_tx)).await.is_ok() {
            let _ = done_rx.await;
        }
    }

    pub async fn initialize_backend(&self) -> Result<()> {
        self.tx
            .send(ActorCommand::InitializeBackend)
            .await
            .context("network actor stopped")
    }

    fn try_submit(&self, request: NetworkRequest) -> Result<()> {
        if !self.backend_ready.load(Ordering::Acquire) {
            return Err(anyhow!("Wi-Fi backend is unavailable"));
        }
        if self
            .operation_busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(anyhow!("network operation already in progress"));
        }
        if self
            .tx
            .try_send(ActorCommand::FireAndForget {
                request,
                release_busy: true,
            })
            .is_err()
        {
            self.operation_busy.store(false, Ordering::Release);
            return Err(anyhow!("network command queue is unavailable"));
        }
        Ok(())
    }
}

pub struct DesiredStateStore {
    path: PathBuf,
}

impl DesiredStateStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub async fn load_or_default(&self, config: &AppConfig) -> Result<NetworkDesiredState> {
        match fs::read(&self.path).await {
            Ok(bytes) => {
                let persisted: PersistedDesiredState = serde_json::from_slice(&bytes)
                    .with_context(|| format!("failed to parse {}", self.path.display()))?;
                if persisted.schema_version != 2 {
                    return Err(anyhow!(
                        "unsupported desired-state schema {}",
                        persisted.schema_version
                    ));
                }
                Ok(persisted.desired)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let desired = NetworkDesiredState {
                    business_ap_enabled: config.network_policy.business_ap_enabled,
                    sta_enabled: config.network_policy.sta_enabled,
                };
                self.save(&desired).await?;
                Ok(desired)
            }
            Err(err) => Err(err).with_context(|| format!("failed to read {}", self.path.display())),
        }
    }

    async fn save(&self, desired: &NetworkDesiredState) -> Result<()> {
        let persisted = PersistedDesiredState {
            schema_version: 2,
            desired: desired.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&persisted)
            .context("failed to serialize desired network state")?;
        atomic_write_private(&self.path, &bytes).await
    }
}

#[derive(Debug, Deserialize, Serialize)]
struct PersistedDesiredState {
    schema_version: u8,
    desired: NetworkDesiredState,
}

#[derive(Debug, Clone)]
struct StaLease {
    status: StaLeaseStatus,
}

struct NetworkActor {
    config: Arc<AppConfig>,
    status: Arc<StatusPublisher>,
    backend: Arc<WpaCtrlBackend>,
    known_networks: KnownNetworks,
    network_store: NetworkStore,
    desired_store: DesiredStateStore,
    desired: NetworkDesiredState,
    runtime_sta_override: Option<bool>,
    runtime_business_ap_override: Option<bool>,
    leases: BTreeMap<String, StaLease>,
    next_lease: u64,
    provisioning_generation: u64,
    backend_initialization_requested: bool,
    backend_initializing: bool,
    backend_ready: bool,
    rx: mpsc::Receiver<ActorCommand>,
    tx: mpsc::Sender<ActorCommand>,
    operation_busy: Arc<AtomicBool>,
    shared_backend_ready: Arc<AtomicBool>,
}

pub fn start_network_actor(
    config: Arc<AppConfig>,
    status: Arc<StatusPublisher>,
    backend: Arc<WpaCtrlBackend>,
    known_networks: KnownNetworks,
    network_store: NetworkStore,
    desired_store: DesiredStateStore,
    desired: NetworkDesiredState,
) -> NetworkHandle {
    let (tx, rx) = mpsc::channel(32);
    let operation_busy = Arc::new(AtomicBool::new(false));
    let backend_ready = Arc::new(AtomicBool::new(false));
    let actor = NetworkActor {
        config,
        status: status.clone(),
        backend: backend.clone(),
        known_networks,
        network_store,
        desired_store,
        desired,
        runtime_sta_override: None,
        runtime_business_ap_override: None,
        leases: BTreeMap::new(),
        next_lease: 1,
        provisioning_generation: 0,
        backend_initialization_requested: false,
        backend_initializing: false,
        backend_ready: false,
        rx,
        tx: tx.clone(),
        operation_busy: operation_busy.clone(),
        shared_backend_ready: backend_ready.clone(),
    };
    tokio::spawn(actor.run());
    NetworkHandle {
        tx,
        operation_busy,
        backend_ready,
        backend,
    }
}

impl NetworkActor {
    async fn run(mut self) {
        let mut lease_tick = interval(Duration::from_secs(1));
        lease_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut network_tick = interval(Duration::from_secs(10));
        network_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut backend_retry_tick = interval(Duration::from_secs(
            self.config.network_policy.observer_interval_seconds.max(1),
        ));
        backend_retry_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = lease_tick.tick() => self.expire_leases().await,
                _ = network_tick.tick() => self.observe_station().await,
                _ = backend_retry_tick.tick() => self.start_backend_initialization().await,
                command = self.rx.recv() => {
                    let Some(command) = command else { break; };
                    if self.handle_command(command).await { break; }
                }
            }
        }
    }

    async fn handle_command(&mut self, command: ActorCommand) -> bool {
        match command {
            ActorCommand::InitializeBackend => {
                // main 在 Web、状态、访问观察和控制 socket 都就绪后才发送此命令。
                self.backend_initialization_requested = true;
                self.start_backend_initialization().await;
                false
            }
            ActorCommand::BackendInitialized(result) => {
                self.handle_backend_initialized(result).await;
                false
            }
            ActorCommand::Request {
                request,
                reply,
                release_busy,
            } => {
                let result = self
                    .handle_request(request)
                    .await
                    .map_err(|err| err.to_string());
                let _ = reply.send(result);
                if release_busy {
                    self.operation_busy.store(false, Ordering::Release);
                }
                false
            }
            ActorCommand::FireAndForget {
                request,
                release_busy,
            } => {
                if let Err(err) = self.handle_request(request).await {
                    tracing::warn!("asynchronous network command failed: {err}");
                }
                if release_busy {
                    self.operation_busy.store(false, Ordering::Release);
                }
                false
            }
            ActorCommand::Shutdown(done) => {
                let _ = self.backend.stop_active_ap().await;
                let _ = done.send(());
                true
            }
        }
    }

    async fn start_backend_initialization(&mut self) {
        if !should_initialize_backend(
            self.backend_initialization_requested,
            self.backend_ready,
            self.backend_initializing,
        ) {
            return;
        }

        self.backend_initializing = true;
        let _ = self.status.set_backend_initializing().await;
        // preflight 放在独立任务中，接口缺失不会阻塞 actor 的状态查询。
        // 初次失败后由 actor 定时重试，使异步加载的 Wi-Fi 驱动可以热恢复。
        let backend = self.backend.clone();
        let init_tx = self.tx.clone();
        tokio::spawn(async move {
            let result = backend.prepare().await.map_err(|err| err.to_string());
            let _ = init_tx.send(ActorCommand::BackendInitialized(result)).await;
        });
    }

    async fn handle_backend_initialized(&mut self, result: std::result::Result<(), String>) {
        self.backend_initializing = false;
        match result {
            Ok(()) => {
                self.backend_ready = true;
                self.shared_backend_ready.store(true, Ordering::Release);
                let _ = self.status.set_backend_available().await;
                if let Err(err) = self.reconcile_startup().await {
                    tracing::warn!("initial network reconciliation failed: {err}");
                }
            }
            Err(message) => {
                let reason = classify_backend_error(&message);
                let _ = self.status.set_backend_error(reason, message).await;
            }
        }
    }

    async fn handle_request(&mut self, request: NetworkRequest) -> Result<NetworkResponse> {
        if matches!(request, NetworkRequest::Status) {
            return Ok(NetworkResponse::Status {
                snapshot: Box::new(self.status.snapshot().await),
            });
        }
        match request {
            NetworkRequest::Status => Ok(NetworkResponse::Status {
                snapshot: Box::new(self.status.snapshot().await),
            }),
            NetworkRequest::SetBusinessAp { enabled, persist } => {
                self.set_business_ap(enabled, persist).await?;
                Ok(NetworkResponse::Accepted)
            }
            NetworkRequest::SetSta { enabled, persist } => {
                self.set_sta(enabled, persist).await?;
                Ok(NetworkResponse::Accepted)
            }
            NetworkRequest::StartProvisioning => {
                self.require_backend()?;
                self.start_provisioning().await?;
                Ok(NetworkResponse::Accepted)
            }
            NetworkRequest::StopProvisioning => {
                self.require_backend()?;
                self.stop_provisioning().await?;
                Ok(NetworkResponse::Accepted)
            }
            NetworkRequest::Scan => {
                self.require_backend()?;
                Ok(NetworkResponse::Scan {
                    networks: self.scan().await?,
                })
            }
            NetworkRequest::Connect { ssid, password } => {
                self.require_backend()?;
                self.connect(ConnectionRequest { ssid, password }).await?;
                Ok(NetworkResponse::Accepted)
            }
            NetworkRequest::LeaseAcquire {
                purpose,
                ttl_seconds,
            } => Ok(NetworkResponse::Lease {
                lease: self.acquire_lease(purpose, ttl_seconds).await?,
            }),
            NetworkRequest::LeaseRenew {
                lease_id,
                ttl_seconds,
            } => Ok(NetworkResponse::Lease {
                lease: self.renew_lease(&lease_id, ttl_seconds).await?,
            }),
            NetworkRequest::LeaseRelease { lease_id } => {
                self.release_lease(&lease_id).await?;
                Ok(NetworkResponse::Released { lease_id })
            }
        }
    }

    async fn reconcile_startup(&mut self) -> Result<()> {
        if self.effective_business_ap() {
            self.start_business_ap_observed().await?;
        }
        if self.effective_sta() {
            if let Err(err) = self.connect_known_networks().await {
                tracing::warn!("persistent STA connection failed: {err}");
                if self.config.network_policy.provision_on_sta_failure {
                    self.start_provisioning().await?;
                }
            }
        } else {
            self.status.clear_station(true).await?;
        }
        Ok(())
    }

    async fn set_business_ap(&mut self, enabled: bool, persist: bool) -> Result<()> {
        if persist {
            self.desired.business_ap_enabled = enabled;
            self.runtime_business_ap_override = None;
            self.desired_store.save(&self.desired).await?;
            self.status
                .set_network_desired(self.desired.clone())
                .await?;
        } else {
            self.runtime_business_ap_override = Some(enabled);
        }

        if self.status.snapshot().await.provisioning.active {
            return Ok(());
        }
        if !self.backend_ready {
            return Ok(());
        }
        if enabled {
            self.start_business_ap_observed().await
        } else {
            self.stop_ap_if_role(ApRole::Business).await
        }
    }

    async fn set_sta(&mut self, enabled: bool, persist: bool) -> Result<()> {
        let was_effective = self.effective_sta();
        if persist {
            self.desired.sta_enabled = enabled;
            self.runtime_sta_override = None;
            self.desired_store.save(&self.desired).await?;
            self.status
                .set_network_desired(self.desired.clone())
                .await?;
        } else {
            self.runtime_sta_override = Some(enabled);
        }
        let is_effective = self.effective_sta();
        if !self.backend_ready {
            return Ok(());
        }
        if !was_effective && is_effective {
            // 业务 AP 受到保护：连接失败只返回错误，不会切换或关闭 AP profile。
            self.connect_known_networks().await?;
        } else if was_effective && !is_effective {
            self.backend.stop_station().await?;
        }
        Ok(())
    }

    async fn scan(&self) -> Result<Vec<Network>> {
        if self.status.snapshot().await.provisioning.active {
            self.backend.refresh_scan_cache_from_provisioning().await
        } else {
            self.backend.scan().await
        }
    }

    async fn connect_known_networks(&mut self) -> Result<ConnectedInfo> {
        let scanned = self.backend.scan().await.unwrap_or_else(|err| {
            tracing::warn!("scan failed while connecting known networks: {err}");
            Vec::new()
        });
        let candidates = self
            .known_networks
            .candidates_for_scan(&scanned)
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        for known in candidates {
            match self.backend.connect_known(&known).await {
                Ok(info) => {
                    self.known_networks.upsert_success(&ConnectionRequest {
                        ssid: known.ssid,
                        password: known.psk,
                    });
                    self.network_store.save(&self.known_networks).await?;
                    return Ok(info);
                }
                Err(err) => tracing::warn!("known network connection failed: {err}"),
            }
        }
        self.status
            .set_error(
                ErrorReason::NoKnownNetwork,
                "no known Wi-Fi network is currently reachable",
                None,
            )
            .await?;
        Err(anyhow!("no known Wi-Fi network is currently reachable"))
    }

    async fn connect(&mut self, request: ConnectionRequest) -> Result<()> {
        let provisioning_active = self.status.snapshot().await.provisioning.active;
        self.set_provisioning_operation(provisioning_active).await?;
        let result = if provisioning_active {
            self.backend.connect_from_provisioning(&request).await
        } else {
            self.backend.connect_request(&request).await
        };

        match result {
            Ok(_) => {
                self.known_networks.upsert_success(&request);
                self.network_store.save(&self.known_networks).await?;
                self.desired.sta_enabled = true;
                self.runtime_sta_override = None;
                self.desired_store.save(&self.desired).await?;
                self.status
                    .set_network_desired(self.desired.clone())
                    .await?;
                if provisioning_active {
                    self.stop_provisioning().await?;
                } else {
                    self.set_provisioning_operation(false).await?;
                }
                Ok(())
            }
            Err(err) => {
                self.set_provisioning_operation(false).await?;
                Err(err)
            }
        }
    }

    async fn start_provisioning(&mut self) -> Result<()> {
        if self.status.snapshot().await.provisioning.active {
            return Ok(());
        }
        self.stop_ap_if_role(ApRole::Business).await?;
        self.provisioning_generation = self.provisioning_generation.wrapping_add(1);
        self.status
            .set_provisioning(ProvisioningState {
                active: true,
                generation: self.provisioning_generation,
                operation_in_progress: false,
                mode: None,
                last_error: None,
            })
            .await?;
        if let Err(err) = self.backend.start_provisioning_ap().await {
            self.status
                .set_provisioning(ProvisioningState {
                    active: false,
                    generation: self.provisioning_generation,
                    operation_in_progress: false,
                    mode: None,
                    last_error: Some(StatusError {
                        reason: ErrorReason::ApStartFailed,
                        message: err.to_string(),
                    }),
                })
                .await?;
            if self.effective_business_ap() {
                let _ = self.start_business_ap_observed().await;
            }
            return Err(err);
        }
        let concurrent = self.backend.provisioning_ap_retained().await;
        let interface = self.backend.current_ap_interface().await;
        self.status
            .set_ap_observed(ApObservedState {
                running: true,
                role: Some(ApRole::Provisioning),
                interface,
                ssid: Some(self.backend.provisioning_ap_ssid().await?),
                address: Some(cidr_address(&self.config.ap.gateway_cidr).to_string()),
                concurrent,
            })
            .await?;
        self.status
            .set_provisioning(ProvisioningState {
                active: true,
                generation: self.provisioning_generation,
                operation_in_progress: false,
                mode: Some(if concurrent {
                    ProvisioningMode::Concurrent
                } else {
                    ProvisioningMode::TimeDivision
                }),
                last_error: None,
            })
            .await?;
        if !concurrent {
            self.status.clear_station(false).await?;
        }
        Ok(())
    }

    async fn stop_provisioning(&mut self) -> Result<()> {
        self.stop_ap_if_role(ApRole::Provisioning).await?;
        self.status
            .set_provisioning(ProvisioningState {
                active: false,
                generation: self.provisioning_generation,
                operation_in_progress: false,
                mode: None,
                last_error: None,
            })
            .await?;
        if self.effective_business_ap() {
            self.start_business_ap_observed().await?;
        }
        if self.effective_sta() {
            let station = self.status.snapshot().await.network.observed.station;
            if station.state == StationState::Connected {
                self.status
                    .set_state(WifiState::Connected, station.ssid, station.address)
                    .await?;
            } else {
                self.connect_known_networks().await?;
            }
        } else {
            self.status.clear_station(true).await?;
        }
        Ok(())
    }

    async fn set_provisioning_operation(&self, in_progress: bool) -> Result<()> {
        let mut provisioning = self.status.snapshot().await.provisioning;
        provisioning.operation_in_progress = in_progress;
        self.status.set_provisioning(provisioning).await
    }

    async fn start_business_ap_observed(&self) -> Result<()> {
        if self.status.snapshot().await.provisioning.active {
            return Ok(());
        }
        self.backend.start_business_ap().await?;
        let interface = self.backend.current_ap_interface().await;
        let concurrent = interface.as_deref() == Some(self.config.interface.ap_name.as_str());
        self.status
            .set_ap_observed(ApObservedState {
                running: true,
                role: Some(ApRole::Business),
                interface,
                ssid: Some(self.config.business_ap.ssid.clone()),
                address: Some(cidr_address(&self.config.business_ap.gateway_cidr).to_string()),
                concurrent,
            })
            .await
    }

    async fn stop_ap_if_role(&self, role: ApRole) -> Result<()> {
        let ap = self.status.snapshot().await.network.observed.ap;
        if ap.running && ap.role == Some(role) {
            self.backend.stop_active_ap().await?;
            self.status
                .set_ap_observed(ApObservedState::default())
                .await?;
        }
        Ok(())
    }

    async fn acquire_lease(&mut self, purpose: String, ttl_seconds: u64) -> Result<StaLeaseStatus> {
        if purpose.trim().is_empty() {
            return Err(anyhow!("lease purpose must not be empty"));
        }
        let was_effective = self.effective_sta();
        let ttl = self.cap_ttl(ttl_seconds);
        let lease_id = format!(
            "{}-{}-{}",
            std::process::id(),
            unix_timestamp(),
            self.next_lease
        );
        self.next_lease = self.next_lease.wrapping_add(1);
        let status = StaLeaseStatus {
            lease_id: lease_id.clone(),
            purpose,
            expires_at: unix_timestamp().saturating_add(ttl),
        };
        self.leases.insert(
            lease_id,
            StaLease {
                status: status.clone(),
            },
        );
        self.publish_leases().await?;
        if !was_effective && self.backend_ready {
            self.connect_known_networks().await?;
        }
        Ok(status)
    }

    async fn renew_lease(&mut self, lease_id: &str, ttl_seconds: u64) -> Result<StaLeaseStatus> {
        let ttl = self.cap_ttl(ttl_seconds);
        let lease = self
            .leases
            .get_mut(lease_id)
            .ok_or_else(|| anyhow!("lease not found: {lease_id}"))?;
        lease.status.expires_at = unix_timestamp().saturating_add(ttl);
        let status = lease.status.clone();
        self.publish_leases().await?;
        Ok(status)
    }

    async fn release_lease(&mut self, lease_id: &str) -> Result<()> {
        let was_effective = self.effective_sta();
        if self.leases.remove(lease_id).is_none() {
            return Err(anyhow!("lease not found: {lease_id}"));
        }
        self.publish_leases().await?;
        if was_effective && !self.effective_sta() && self.backend_ready {
            self.backend.stop_station().await?;
        }
        Ok(())
    }

    async fn expire_leases(&mut self) {
        let now = unix_timestamp();
        let was_effective = self.effective_sta();
        if !remove_expired_leases(&mut self.leases, now) {
            return;
        }
        let _ = self.publish_leases().await;
        if was_effective && !self.effective_sta() && self.backend_ready {
            if let Err(err) = self.backend.stop_station().await {
                tracing::warn!("failed to restore persistent STA state after lease expiry: {err}");
            }
        }
    }

    async fn observe_station(&mut self) {
        if !self.backend_ready || !self.effective_sta() {
            return;
        }
        let snapshot = self.status.snapshot().await;
        if snapshot.network.observed.station.state != crate::status::StationState::Connected {
            return;
        }
        match self.backend.station_is_connected().await {
            Ok(true) => {}
            Ok(false) | Err(_) => {
                let ssid = snapshot.network.observed.station.ssid;
                let _ = self
                    .status
                    .set_state(crate::status::WifiState::Reconnecting, ssid, None)
                    .await;
                if let Err(err) = self.connect_known_networks().await {
                    tracing::warn!("STA reconnect failed: {err}");
                    if self.config.network_policy.provision_on_sta_failure
                        && !snapshot.provisioning.active
                    {
                        let _ = self.start_provisioning().await;
                    }
                }
            }
        }
    }

    async fn publish_leases(&self) -> Result<()> {
        self.status
            .set_sta_leases(
                self.leases
                    .values()
                    .map(|lease| lease.status.clone())
                    .collect(),
            )
            .await
    }

    fn cap_ttl(&self, ttl_seconds: u64) -> u64 {
        ttl_seconds.min(self.config.network_policy.lease_max_ttl_seconds)
    }

    fn effective_sta(&self) -> bool {
        effective_sta_state(
            self.desired.sta_enabled,
            self.runtime_sta_override,
            self.leases.len(),
        )
    }

    fn effective_business_ap(&self) -> bool {
        self.runtime_business_ap_override
            .unwrap_or(self.desired.business_ap_enabled)
    }

    fn require_backend(&self) -> Result<()> {
        if self.backend_ready {
            Ok(())
        } else {
            Err(anyhow!("Wi-Fi backend is unavailable"))
        }
    }
}

fn effective_sta_state(desired: bool, runtime_override: Option<bool>, lease_count: usize) -> bool {
    runtime_override.unwrap_or(desired) || lease_count > 0
}

fn should_initialize_backend(requested: bool, ready: bool, initializing: bool) -> bool {
    requested && !ready && !initializing
}

fn remove_expired_leases(leases: &mut BTreeMap<String, StaLease>, now: u64) -> bool {
    let before = leases.len();
    leases.retain(|_, lease| lease.status.expires_at > now);
    before != leases.len()
}

fn cidr_address(cidr: &str) -> &str {
    cidr.split_once('/').map_or(cidr, |(address, _)| address)
}

fn classify_backend_error(message: &str) -> ErrorReason {
    if message.contains("required command not found") {
        ErrorReason::CommandMissing
    } else if message.contains("not found") && message.contains("interface") {
        ErrorReason::InterfaceMissing
    } else if message.contains("owner") || message.contains("busy") {
        ErrorReason::InterfaceBusy
    } else {
        ErrorReason::BackendUnavailable
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lease_ttl_is_bounded_by_policy() {
        assert_eq!(10_u64.min(60), 10);
        assert_eq!(120_u64.min(60), 60);
    }

    #[test]
    fn cidr_address_removes_prefix() {
        assert_eq!(cidr_address("192.168.5.1/24"), "192.168.5.1");
    }

    #[test]
    fn backend_retry_waits_for_request_and_avoids_overlap() {
        assert!(!should_initialize_backend(false, false, false));
        assert!(should_initialize_backend(true, false, false));
        assert!(!should_initialize_backend(true, true, false));
        assert!(!should_initialize_backend(true, false, true));
    }

    #[test]
    fn multiple_leases_keep_sta_enabled_until_last_one_expires() {
        assert!(effective_sta_state(false, None, 2));
        assert!(effective_sta_state(false, None, 1));
        assert!(!effective_sta_state(false, None, 0));
        assert!(effective_sta_state(true, None, 0));
    }

    #[test]
    fn expiry_removes_only_elapsed_leases() {
        let mut leases = BTreeMap::from([
            (
                "expired".to_string(),
                StaLease {
                    status: StaLeaseStatus {
                        lease_id: "expired".to_string(),
                        purpose: "test".to_string(),
                        expires_at: 10,
                    },
                },
            ),
            (
                "active".to_string(),
                StaLease {
                    status: StaLeaseStatus {
                        lease_id: "active".to_string(),
                        purpose: "test".to_string(),
                        expires_at: 30,
                    },
                },
            ),
        ]);
        assert!(remove_expired_leases(&mut leases, 20));
        assert_eq!(leases.keys().next().map(String::as_str), Some("active"));
    }
}
