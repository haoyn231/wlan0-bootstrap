use crate::backend::{ConnectedInfo, WpaCtrlBackend};
use crate::config::AppConfig;
use crate::networks::{KnownNetwork, KnownNetworkSummary, KnownNetworks, NetworkStore};
use crate::persistence::atomic_write_private;
use crate::status::{
    unix_timestamp, ApObservedState, ApRole, ConnectionAttempt, ConnectionAttemptSource,
    ConnectionAttemptState, ErrorReason, NetworkDesiredState, ProvisioningState, StaLeaseStatus,
    StationState, StatusError, StatusPublisher,
};
use crate::structs::{ConnectionRequest, Network};
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::fs;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{interval, Duration, MissedTickBehavior};

const RETRY_DELAYS_SECONDS: [u64; 6] = [15, 30, 60, 120, 240, 300];

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum NetworkRequest {
    Status,
    SetBusinessAp {
        enabled: bool,
        persist: bool,
    },
    SetSta {
        enabled: bool,
        persist: bool,
    },
    StartProvisioning,
    StopProvisioning,
    Scan,
    Connect {
        ssid: String,
        password: String,
        #[serde(default)]
        attempt_id: Option<String>,
    },
    KnownNetworks,
    ConnectKnown {
        ssid: String,
        #[serde(default)]
        attempt_id: Option<String>,
    },
    SetKnownEnabled {
        ssid: String,
        enabled: bool,
    },
    ForgetKnown {
        ssid: String,
    },
    LeaseAcquire {
        purpose: String,
        ttl_seconds: u64,
    },
    LeaseRenew {
        lease_id: String,
        ttl_seconds: u64,
    },
    LeaseRelease {
        lease_id: String,
    },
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
    Known {
        networks: Vec<KnownNetworkSummary>,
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
    next_attempt: Arc<AtomicU64>,
    backend: Arc<WpaCtrlBackend>,
}

impl NetworkHandle {
    pub async fn request(&self, request: NetworkRequest) -> Result<NetworkResponse> {
        self.send_request(request, false).await
    }

    pub fn try_connect(&self, request: ConnectionRequest) -> Result<String> {
        let attempt_id = self.new_attempt_id("manual");
        self.try_submit(NetworkRequest::Connect {
            ssid: request.ssid,
            password: request.password,
            attempt_id: Some(attempt_id.clone()),
        })?;
        Ok(attempt_id)
    }

    pub fn try_connect_known(&self, ssid: String) -> Result<String> {
        let attempt_id = self.new_attempt_id("known");
        self.try_submit(NetworkRequest::ConnectKnown {
            ssid,
            attempt_id: Some(attempt_id.clone()),
        })?;
        Ok(attempt_id)
    }

    pub async fn known_networks(&self) -> Result<Vec<KnownNetworkSummary>> {
        match self
            .send_request(NetworkRequest::KnownNetworks, false)
            .await?
        {
            NetworkResponse::Known { networks } => Ok(networks),
            _ => Err(anyhow!("unexpected network actor response")),
        }
    }

    pub async fn set_known_enabled(&self, ssid: String, enabled: bool) -> Result<()> {
        self.send_exclusive(NetworkRequest::SetKnownEnabled { ssid, enabled })
            .await
    }

    pub async fn forget_known(&self, ssid: String) -> Result<()> {
        self.send_exclusive(NetworkRequest::ForgetKnown { ssid })
            .await
    }

    pub async fn refresh_scan(&self) -> Result<Vec<Network>> {
        self.acquire_operation()?;
        let result = self.send_request(NetworkRequest::Scan, true).await;
        match result? {
            NetworkResponse::Scan { networks } => Ok(networks),
            _ => Err(anyhow!("unexpected network actor response")),
        }
    }

    pub async fn cached_networks(&self) -> Vec<Network> {
        self.backend.cached_networks().await
    }

    pub fn operation_in_progress(&self) -> bool {
        self.operation_busy.load(Ordering::Acquire)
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

    async fn send_exclusive(&self, request: NetworkRequest) -> Result<()> {
        self.acquire_operation()?;
        match self.send_request(request, true).await? {
            NetworkResponse::Accepted => Ok(()),
            _ => Err(anyhow!("unexpected network actor response")),
        }
    }

    async fn send_request(
        &self,
        request: NetworkRequest,
        release_busy: bool,
    ) -> Result<NetworkResponse> {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self
            .tx
            .send(ActorCommand::Request {
                request,
                reply: reply_tx,
                release_busy,
            })
            .await
            .is_err()
        {
            if release_busy {
                self.operation_busy.store(false, Ordering::Release);
            }
            return Err(anyhow!("network actor stopped"));
        }
        reply_rx
            .await
            .context("network actor dropped response")?
            .map_err(anyhow::Error::msg)
    }

    fn try_submit(&self, request: NetworkRequest) -> Result<()> {
        if !self.backend_ready.load(Ordering::Acquire) {
            return Err(anyhow!("Wi-Fi backend is unavailable"));
        }
        self.acquire_operation()?;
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

    fn acquire_operation(&self) -> Result<()> {
        if self
            .operation_busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(anyhow!("network operation already in progress"));
        }
        Ok(())
    }

    fn new_attempt_id(&self, prefix: &str) -> String {
        let sequence = self.next_attempt.fetch_add(1, Ordering::Relaxed);
        format!(
            "{}-{}-{}-{}",
            prefix,
            std::process::id(),
            unix_timestamp(),
            sequence
        )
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
                let mut desired = persisted.desired;
                // v2 旧文件中的 AP 开关只作兼容输入；常驻设备 AP 永远规范为开启。
                if !desired.business_ap_enabled {
                    desired.business_ap_enabled = true;
                    self.save(&desired).await?;
                }
                Ok(desired)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let desired = NetworkDesiredState {
                    business_ap_enabled: true,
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

struct AttemptContext {
    attempt_id: String,
    ssid: String,
    source: ConnectionAttemptSource,
    created_at: u64,
}

impl AttemptContext {
    fn new(attempt_id: String, ssid: String, source: ConnectionAttemptSource) -> Self {
        Self {
            attempt_id,
            ssid,
            source,
            created_at: unix_timestamp(),
        }
    }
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
    leases: BTreeMap<String, StaLease>,
    next_lease: u64,
    next_auto_attempt: u64,
    retry_failures: usize,
    next_retry_at: Option<u64>,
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
    mut desired: NetworkDesiredState,
) -> NetworkHandle {
    desired.business_ap_enabled = true;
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
        leases: BTreeMap::new(),
        next_lease: 1,
        next_auto_attempt: 1,
        retry_failures: 0,
        next_retry_at: None,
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
        next_attempt: Arc::new(AtomicU64::new(1)),
        backend,
    }
}

impl NetworkActor {
    async fn run(mut self) {
        let mut lease_tick = interval(Duration::from_secs(1));
        lease_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut retry_tick = interval(Duration::from_secs(1));
        retry_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut network_tick = interval(Duration::from_secs(10));
        network_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut backend_retry_tick = interval(Duration::from_secs(
            self.config.network_policy.observer_interval_seconds.max(1),
        ));
        backend_retry_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = lease_tick.tick() => self.expire_leases().await,
                _ = retry_tick.tick() => self.retry_if_due().await,
                _ = network_tick.tick() => self.observe_network().await,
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
                // Web、状态、访问观察和控制 socket 就绪后才开始触碰无线后端。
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
                // 常驻 AP 只允许在 daemon 退出路径中停止。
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
        // preflight 独立执行，接口晚加载或 owner 冲突不会阻塞 actor 的状态查询。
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
        match request {
            NetworkRequest::Status => Ok(NetworkResponse::Status {
                snapshot: Box::new(self.status.snapshot().await),
            }),
            NetworkRequest::SetBusinessAp { enabled, persist } => {
                self.set_device_ap(enabled, persist).await?;
                Ok(NetworkResponse::Accepted)
            }
            NetworkRequest::SetSta { enabled, persist } => {
                self.set_sta(enabled, persist).await?;
                Ok(NetworkResponse::Accepted)
            }
            NetworkRequest::StartProvisioning => {
                self.set_device_ap(true, false).await?;
                Ok(NetworkResponse::Accepted)
            }
            NetworkRequest::StopProvisioning => Err(anyhow!(
                "permanent device AP cannot be stopped while daemon is running"
            )),
            NetworkRequest::Scan => {
                self.require_backend()?;
                Ok(NetworkResponse::Scan {
                    networks: self.scan().await?,
                })
            }
            NetworkRequest::Connect {
                ssid,
                password,
                attempt_id,
            } => {
                self.require_backend()?;
                validate_ssid(&ssid)?;
                let attempt_id = attempt_id.unwrap_or_else(|| self.new_auto_attempt_id());
                self.connect_manual(ConnectionRequest { ssid, password }, attempt_id)
                    .await?;
                Ok(NetworkResponse::Accepted)
            }
            NetworkRequest::KnownNetworks => Ok(NetworkResponse::Known {
                networks: self.known_networks.summaries(),
            }),
            NetworkRequest::ConnectKnown { ssid, attempt_id } => {
                self.require_backend()?;
                validate_ssid(&ssid)?;
                let attempt_id = attempt_id.unwrap_or_else(|| self.new_auto_attempt_id());
                self.connect_known(&ssid, attempt_id).await?;
                Ok(NetworkResponse::Accepted)
            }
            NetworkRequest::SetKnownEnabled { ssid, enabled } => {
                validate_ssid(&ssid)?;
                self.set_known_enabled(&ssid, enabled).await?;
                Ok(NetworkResponse::Accepted)
            }
            NetworkRequest::ForgetKnown { ssid } => {
                validate_ssid(&ssid)?;
                self.forget_known(&ssid).await?;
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
        // 启动顺序是产品约束：后端准备完成后先固定设备 AP，再触碰 STA。
        self.start_device_ap_observed().await?;
        self.status
            .set_provisioning(ProvisioningState {
                active: false,
                generation: 0,
                operation_in_progress: false,
                mode: None,
                last_error: None,
            })
            .await?;
        if self.effective_sta() {
            let _ = self
                .connect_known_networks(ConnectionAttemptSource::Startup)
                .await;
        } else {
            self.status.clear_station(true).await?;
            self.status.clear_connection_attempt().await?;
        }
        Ok(())
    }

    async fn set_device_ap(&mut self, enabled: bool, persist: bool) -> Result<()> {
        if !enabled {
            return Err(anyhow!(
                "permanent device AP cannot be stopped while daemon is running"
            ));
        }
        self.desired.business_ap_enabled = true;
        if persist {
            self.persist_desired().await?;
        }
        self.status
            .set_network_desired(self.desired.clone())
            .await?;
        if self.backend_ready {
            self.start_device_ap_observed().await?;
        }
        Ok(())
    }

    async fn set_sta(&mut self, enabled: bool, persist: bool) -> Result<()> {
        let was_effective = self.effective_sta();
        if persist {
            self.desired.sta_enabled = enabled;
            self.runtime_sta_override = None;
            self.persist_desired().await?;
            self.status
                .set_network_desired(self.desired.clone())
                .await?;
        } else {
            self.runtime_sta_override = Some(enabled);
        }
        let is_effective = self.effective_sta();
        self.reset_retry();
        if !self.backend_ready {
            return Ok(());
        }
        if !was_effective && is_effective {
            let _ = self
                .connect_known_networks(ConnectionAttemptSource::KnownNetwork)
                .await;
        } else if was_effective && !is_effective {
            self.backend.stop_station().await?;
            self.status.clear_connection_attempt().await?;
        }
        Ok(())
    }

    async fn scan(&self) -> Result<Vec<Network>> {
        self.require_sta_concurrency().await?;
        self.backend.scan().await
    }

    async fn connect_manual(
        &mut self,
        request: ConnectionRequest,
        attempt_id: String,
    ) -> Result<()> {
        self.reset_retry();
        let attempt = AttemptContext::new(
            attempt_id,
            request.ssid.clone(),
            ConnectionAttemptSource::Manual,
        );
        self.publish_attempt(&attempt, ConnectionAttemptState::Queued, None, None)
            .await?;
        self.publish_attempt(&attempt, ConnectionAttemptState::Connecting, None, None)
            .await?;

        let result = self.connect_request(&request).await;
        match result {
            Ok(info) => {
                tracing::info!("manual STA connection succeeded: ssid={}", info.ssid);
                self.publish_attempt(&attempt, ConnectionAttemptState::Connected, None, None)
                    .await?;
                let previous = self.known_networks.clone();
                self.known_networks.upsert_success(&request);
                if let Err(err) = self.persist_known_networks().await {
                    self.known_networks = previous;
                    return Err(err);
                }
                self.desired.sta_enabled = true;
                self.runtime_sta_override = None;
                self.persist_desired().await?;
                self.status
                    .set_network_desired(self.desired.clone())
                    .await?;
                self.reset_retry();
                Ok(())
            }
            Err(err) => {
                let status_error = classify_connection_error(&err.to_string());
                let next_retry_at = self.schedule_retry_if_known();
                self.publish_attempt(
                    &attempt,
                    ConnectionAttemptState::Failed,
                    Some(status_error),
                    next_retry_at,
                )
                .await?;
                Err(err)
            }
        }
    }

    async fn connect_known(&mut self, ssid: &str, attempt_id: String) -> Result<()> {
        self.reset_retry();
        let known = self
            .known_networks
            .get(ssid)
            .cloned()
            .ok_or_else(|| anyhow!("known network not found: {ssid}"))?;
        if known.disabled {
            return Err(anyhow!("known network is disabled: {ssid}"));
        }
        let attempt = AttemptContext::new(
            attempt_id,
            ssid.to_string(),
            ConnectionAttemptSource::KnownNetwork,
        );
        self.publish_attempt(&attempt, ConnectionAttemptState::Queued, None, None)
            .await?;
        self.publish_attempt(&attempt, ConnectionAttemptState::Connecting, None, None)
            .await?;
        match self.connect_known_network(&known).await {
            Ok(info) => {
                tracing::info!("known STA connection succeeded: ssid={}", info.ssid);
                self.publish_attempt(&attempt, ConnectionAttemptState::Connected, None, None)
                    .await?;
                self.record_known_success(&known).await;
                self.desired.sta_enabled = true;
                self.runtime_sta_override = None;
                self.persist_desired().await?;
                self.status
                    .set_network_desired(self.desired.clone())
                    .await?;
                self.reset_retry();
                Ok(())
            }
            Err(err) => {
                let next_retry_at = self.schedule_retry_if_known();
                self.publish_attempt(
                    &attempt,
                    ConnectionAttemptState::Failed,
                    Some(classify_connection_error(&err.to_string())),
                    next_retry_at,
                )
                .await?;
                Err(err)
            }
        }
    }

    async fn connect_known_networks(
        &mut self,
        source: ConnectionAttemptSource,
    ) -> Result<Option<ConnectedInfo>> {
        if !self.known_networks.has_enabled() {
            self.reset_retry();
            self.status.clear_station(false).await?;
            self.status.clear_connection_attempt().await?;
            return Ok(None);
        }

        if let Err(err) = self.require_sta_concurrency().await {
            let known = self
                .known_networks
                .preferred_enabled()
                .cloned()
                .context("enabled network disappeared")?;
            self.publish_automatic_failure(
                &known.ssid,
                source,
                classify_connection_error(&err.to_string()),
            )
            .await?;
            return Err(err);
        }

        let scanned = match self.backend.scan().await {
            Ok(networks) => networks,
            Err(err) => {
                let known = self
                    .known_networks
                    .preferred_enabled()
                    .cloned()
                    .context("enabled network disappeared")?;
                self.publish_automatic_failure(
                    &known.ssid,
                    source,
                    StatusError {
                        reason: ErrorReason::ScanFailed,
                        message: err.to_string(),
                    },
                )
                .await?;
                return Err(err);
            }
        };
        let candidates = self
            .known_networks
            .candidates_for_scan(&scanned)
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        if candidates.is_empty() {
            let known = self
                .known_networks
                .preferred_enabled()
                .cloned()
                .context("enabled network disappeared")?;
            let error = StatusError {
                reason: ErrorReason::NetworkNotFound,
                message: "no enabled known Wi-Fi network is currently reachable".to_string(),
            };
            self.publish_automatic_failure(&known.ssid, source, error)
                .await?;
            return Err(anyhow!(
                "no enabled known Wi-Fi network is currently reachable"
            ));
        }

        let mut last_failure = None;
        for known in candidates {
            let attempt =
                AttemptContext::new(self.new_auto_attempt_id(), known.ssid.clone(), source);
            self.publish_attempt(&attempt, ConnectionAttemptState::Queued, None, None)
                .await?;
            self.publish_attempt(&attempt, ConnectionAttemptState::Connecting, None, None)
                .await?;
            match self.connect_known_network(&known).await {
                Ok(info) => {
                    self.record_known_success(&known).await;
                    self.reset_retry();
                    self.publish_attempt(&attempt, ConnectionAttemptState::Connected, None, None)
                        .await?;
                    return Ok(Some(info));
                }
                Err(err) => {
                    let status_error = classify_connection_error(&err.to_string());
                    self.publish_attempt(
                        &attempt,
                        ConnectionAttemptState::Failed,
                        Some(status_error.clone()),
                        None,
                    )
                    .await?;
                    last_failure = Some((attempt, status_error, err));
                }
            }
        }

        let (attempt, status_error, error) =
            last_failure.context("known network candidate list was empty")?;
        let next_retry_at = self.schedule_retry_if_known();
        self.publish_attempt(
            &attempt,
            ConnectionAttemptState::Failed,
            Some(status_error),
            next_retry_at,
        )
        .await?;
        Err(error)
    }

    async fn connect_request(&self, request: &ConnectionRequest) -> Result<ConnectedInfo> {
        self.require_sta_concurrency().await?;
        self.backend.connect_with_device_ap(request).await
    }

    async fn connect_known_network(&self, known: &KnownNetwork) -> Result<ConnectedInfo> {
        self.require_sta_concurrency().await?;
        self.backend.connect_known(known).await
    }

    async fn set_known_enabled(&mut self, ssid: &str, enabled: bool) -> Result<()> {
        let observed = self.status.snapshot().await.network.observed;
        let station = observed.station;
        let current_ssid = (station.state == StationState::Connected)
            .then_some(station.ssid)
            .flatten();
        let attempted_ssid = observed
            .connection_attempt
            .filter(|attempt| attempt.state != ConnectionAttemptState::Connected)
            .map(|attempt| attempt.ssid);
        let previous = self.known_networks.clone();
        if !self.known_networks.set_enabled(ssid, enabled) {
            return Err(anyhow!("known network not found: {ssid}"));
        }
        if let Err(err) = self.persist_known_networks().await {
            self.known_networks = previous;
            return Err(err);
        }
        self.reset_retry();
        if !enabled && current_ssid.as_deref() == Some(ssid) && self.backend_ready {
            self.backend.stop_station().await?;
            self.status.clear_station(false).await?;
            self.status.clear_connection_attempt().await?;
        } else if attempted_ssid.as_deref() == Some(ssid) {
            self.status.clear_station(false).await?;
            self.status.clear_connection_attempt().await?;
        }
        if self.backend_ready
            && self.effective_sta()
            && self.status.snapshot().await.network.observed.station.state
                != StationState::Connected
        {
            self.retry_known_now();
        }
        Ok(())
    }

    async fn forget_known(&mut self, ssid: &str) -> Result<()> {
        let observed = self.status.snapshot().await.network.observed;
        let station = observed.station;
        let current_ssid = (station.state == StationState::Connected)
            .then_some(station.ssid)
            .flatten();
        let attempted_ssid = observed
            .connection_attempt
            .filter(|attempt| attempt.state != ConnectionAttemptState::Connected)
            .map(|attempt| attempt.ssid);
        let previous = self.known_networks.clone();
        if self.known_networks.forget(ssid).is_none() {
            return Err(anyhow!("known network not found: {ssid}"));
        }
        if let Err(err) = self.persist_known_networks().await {
            self.known_networks = previous;
            return Err(err);
        }
        self.reset_retry();
        if current_ssid.as_deref() == Some(ssid) && self.backend_ready {
            self.backend.stop_station().await?;
            self.status.clear_station(false).await?;
            self.status.clear_connection_attempt().await?;
        } else if attempted_ssid.as_deref() == Some(ssid) {
            self.status.clear_station(false).await?;
            self.status.clear_connection_attempt().await?;
        }
        if self.backend_ready
            && self.effective_sta()
            && self.status.snapshot().await.network.observed.station.state
                != StationState::Connected
        {
            self.retry_known_now();
        }
        Ok(())
    }

    async fn start_device_ap_observed(&self) -> Result<()> {
        let current = self.status.snapshot().await.network.observed.ap;
        if current.running && self.backend.ap_is_running().await {
            return Ok(());
        }
        if current.running {
            self.status
                .set_ap_observed(ApObservedState::default())
                .await?;
        }
        if let Err(err) = self.backend.start_device_ap().await {
            self.status
                .set_error(ErrorReason::ApStartFailed, err.to_string(), None)
                .await?;
            return Err(err);
        }
        let interface = self.backend.current_ap_interface().await;
        let concurrent = interface.as_deref() == Some(self.config.interface.ap_name.as_str());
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
        if !concurrent {
            self.status.clear_station(false).await?;
        }
        self.status
            .clear_global_error_if(ErrorReason::ApStartFailed)
            .await
    }

    async fn record_known_success(&mut self, known: &KnownNetwork) {
        self.known_networks.upsert_success(&ConnectionRequest {
            ssid: known.ssid.clone(),
            password: known.psk.clone(),
        });
        if let Err(err) = self.persist_known_networks().await {
            tracing::warn!("failed to persist known network success metadata: {err}");
        }
    }

    async fn persist_known_networks(&self) -> Result<()> {
        match self.network_store.save(&self.known_networks).await {
            Ok(()) => Ok(()),
            Err(err) => {
                self.publish_storage_error(&err).await;
                Err(err)
            }
        }
    }

    async fn persist_desired(&self) -> Result<()> {
        match self.desired_store.save(&self.desired).await {
            Ok(()) => Ok(()),
            Err(err) => {
                self.publish_storage_error(&err).await;
                Err(err)
            }
        }
    }

    async fn publish_storage_error(&self, error: &anyhow::Error) {
        let _ = self
            .status
            .set_error(ErrorReason::StorageFailed, error.to_string(), None)
            .await;
    }

    async fn publish_automatic_failure(
        &mut self,
        ssid: &str,
        source: ConnectionAttemptSource,
        error: StatusError,
    ) -> Result<()> {
        let attempt = AttemptContext::new(self.new_auto_attempt_id(), ssid.to_string(), source);
        let next_retry_at = self.schedule_retry_if_known();
        self.publish_attempt(
            &attempt,
            ConnectionAttemptState::Failed,
            Some(error),
            next_retry_at,
        )
        .await
    }

    async fn publish_attempt(
        &self,
        attempt: &AttemptContext,
        state: ConnectionAttemptState,
        error: Option<StatusError>,
        next_retry_at: Option<u64>,
    ) -> Result<()> {
        self.status
            .set_connection_attempt(Some(ConnectionAttempt {
                attempt_id: attempt.attempt_id.clone(),
                ssid: attempt.ssid.clone(),
                source: attempt.source,
                state,
                error,
                created_at: attempt.created_at,
                updated_at: unix_timestamp(),
                next_retry_at,
            }))
            .await
    }

    fn schedule_retry_if_known(&mut self) -> Option<u64> {
        if !self.effective_sta() || !self.known_networks.has_enabled() {
            self.next_retry_at = None;
            return None;
        }
        let delay = retry_delay_seconds(self.retry_failures);
        self.retry_failures = self.retry_failures.saturating_add(1);
        let next_retry_at = unix_timestamp().saturating_add(delay);
        self.next_retry_at = Some(next_retry_at);
        Some(next_retry_at)
    }

    fn reset_retry(&mut self) {
        self.retry_failures = 0;
        self.next_retry_at = None;
    }

    fn retry_known_now(&mut self) {
        self.retry_failures = 0;
        self.next_retry_at = self
            .known_networks
            .has_enabled()
            .then_some(unix_timestamp());
    }

    async fn retry_if_due(&mut self) {
        let Some(next_retry_at) = self.next_retry_at else {
            return;
        };
        if unix_timestamp() < next_retry_at || !self.backend_ready || !self.effective_sta() {
            return;
        }
        self.next_retry_at = None;
        if let Err(err) = self
            .connect_known_networks(ConnectionAttemptSource::Retry)
            .await
        {
            tracing::warn!("scheduled STA retry failed: {err}");
        }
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
            self.reset_retry();
            let _ = self
                .connect_known_networks(ConnectionAttemptSource::KnownNetwork)
                .await;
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
            self.reset_retry();
            self.backend.stop_station().await?;
            self.status.clear_connection_attempt().await?;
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
            self.reset_retry();
            if let Err(err) = self.backend.stop_station().await {
                tracing::warn!("failed to restore persistent STA state after lease expiry: {err}");
            }
            let _ = self.status.clear_connection_attempt().await;
        }
    }

    async fn observe_network(&mut self) {
        if !self.backend_ready {
            return;
        }
        let ap = self.status.snapshot().await.network.observed.ap;
        if !ap.running || !self.backend.ap_is_running().await {
            if ap.running {
                let _ = self
                    .status
                    .set_error(
                        ErrorReason::ApStartFailed,
                        "device AP service exited unexpectedly",
                        None,
                    )
                    .await;
                let _ = self
                    .status
                    .set_ap_observed(ApObservedState::default())
                    .await;
            }
            if let Err(err) = self.start_device_ap_observed().await {
                tracing::warn!("failed to restore permanent device AP: {err}");
            } else {
                let observed = self.status.snapshot().await.network.observed;
                if self.effective_sta()
                    && (!observed.ap.concurrent
                        || observed.station.state != StationState::Connected)
                {
                    let _ = self
                        .connect_known_networks(ConnectionAttemptSource::Reconnect)
                        .await;
                }
            }
            return;
        }
        self.observe_station().await;
    }

    async fn observe_station(&mut self) {
        if !self.backend_ready || !self.effective_sta() || !self.sta_concurrency_available().await {
            return;
        }
        let snapshot = self.status.snapshot().await;
        if snapshot.network.observed.station.state != StationState::Connected {
            return;
        }
        match self.backend.station_is_connected().await {
            Ok(true) => {}
            Ok(false) | Err(_) => {
                self.reset_retry();
                let _ = self.status.clear_station(false).await;
                if let Err(err) = self
                    .connect_known_networks(ConnectionAttemptSource::Reconnect)
                    .await
                {
                    tracing::warn!("STA reconnect failed while device AP stayed active: {err}");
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

    async fn sta_concurrency_available(&self) -> bool {
        self.status.snapshot().await.network.observed.ap.concurrent
    }

    async fn require_sta_concurrency(&self) -> Result<()> {
        if self.backend.provisioning_ap_retained().await {
            Ok(())
        } else {
            Err(anyhow!(
                "ap_sta_concurrency_unavailable; permanent device AP remains active"
            ))
        }
    }

    fn require_backend(&self) -> Result<()> {
        if self.backend_ready {
            Ok(())
        } else {
            Err(anyhow!("Wi-Fi backend is unavailable"))
        }
    }

    fn new_auto_attempt_id(&mut self) -> String {
        let attempt_id = format!(
            "auto-{}-{}-{}",
            std::process::id(),
            unix_timestamp(),
            self.next_auto_attempt
        );
        self.next_auto_attempt = self.next_auto_attempt.wrapping_add(1);
        attempt_id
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

fn retry_delay_seconds(failure_count: usize) -> u64 {
    RETRY_DELAYS_SECONDS[failure_count.min(RETRY_DELAYS_SECONDS.len() - 1)]
}

fn cidr_address(cidr: &str) -> &str {
    cidr.split_once('/').map_or(cidr, |(address, _)| address)
}

fn validate_ssid(ssid: &str) -> Result<()> {
    if ssid.trim().is_empty() {
        Err(anyhow!("SSID must not be empty"))
    } else if ssid.len() > 32 {
        Err(anyhow!("SSID must not exceed 32 bytes"))
    } else {
        Ok(())
    }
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

fn classify_connection_error(message: &str) -> StatusError {
    let reason = if message.contains("ap_sta_concurrency_unavailable") {
        ErrorReason::Conflict
    } else if message.contains("dhcp_failed")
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
    };
    StatusError {
        reason,
        message: message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_backoff_caps_at_five_minutes() {
        assert_eq!(retry_delay_seconds(0), 15);
        assert_eq!(retry_delay_seconds(1), 30);
        assert_eq!(retry_delay_seconds(2), 60);
        assert_eq!(retry_delay_seconds(3), 120);
        assert_eq!(retry_delay_seconds(4), 240);
        assert_eq!(retry_delay_seconds(5), 300);
        assert_eq!(retry_delay_seconds(50), 300);
    }

    #[test]
    fn cidr_address_removes_prefix() {
        assert_eq!(cidr_address("192.168.4.1/24"), "192.168.4.1");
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

    #[test]
    fn ssid_validation_rejects_empty_and_oversized_values() {
        assert!(validate_ssid(" ").is_err());
        assert!(validate_ssid(&"x".repeat(33)).is_err());
        assert!(validate_ssid("Home").is_ok());
    }

    #[tokio::test]
    async fn desired_state_normalizes_legacy_ap_switch_to_enabled() {
        let base = std::env::temp_dir().join(format!(
            "wlan0-bootstrap-desired-state-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("test directory should exist");
        let path = base.join("desired-state.json");
        std::fs::write(
            &path,
            br#"{"schema_version":2,"desired":{"business_ap_enabled":false,"sta_enabled":true}}"#,
        )
        .expect("legacy desired state should be written");
        let store = DesiredStateStore::new(path);
        let config =
            AppConfig::load_from_str(include_str!("../configs.toml")).expect("config should parse");

        let desired = store
            .load_or_default(&config)
            .await
            .expect("desired state should load");

        assert!(desired.business_ap_enabled);
        std::fs::remove_dir_all(base).ok();
    }
}
