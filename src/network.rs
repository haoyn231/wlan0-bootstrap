use crate::adapter::{ProvisioningPlan, WifiAdapter, WifiMode};
use crate::backend::WifiBackend;
use crate::config::AppConfig;
use crate::networks::{KnownNetworks, NetworkStore};
use crate::status::{StatusPublisher, WifiState};
use crate::structs::{ConnectionRequest, Network};
use crate::{Error, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Duration, MissedTickBehavior};

enum Command {
    Initialize,
    BackendPrepared(Box<Result<crate::backend::BackendPreparation>>),
    Scan(oneshot::Sender<Result<Vec<Network>>>),
    Connect(ConnectionRequest),
    ProvisioningExpired(u64),
    StopRetainedAp(u64),
    Observe,
    Shutdown(oneshot::Sender<()>),
}

#[derive(Clone)]
pub struct NetworkHandle {
    tx: mpsc::Sender<Command>,
    connect_busy: Arc<AtomicBool>,
    status: Arc<StatusPublisher>,
}

impl NetworkHandle {
    pub async fn initialize(&self) -> Result<()> {
        self.tx
            .send(Command::Initialize)
            .await
            .map_err(|_| Error::Network("network actor stopped".to_string()))
    }

    pub async fn scan(&self) -> Result<Vec<Network>> {
        let (reply, receiver) = oneshot::channel();
        self.tx
            .send(Command::Scan(reply))
            .await
            .map_err(|_| Error::Network("network actor stopped".to_string()))?;
        receiver
            .await
            .map_err(|_| Error::Network("network actor dropped scan response".to_string()))?
    }

    pub fn connect(&self, request: ConnectionRequest) -> Result<()> {
        if self
            .connect_busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(Error::Network("connection_in_progress".to_string()));
        }
        if self.tx.try_send(Command::Connect(request)).is_err() {
            self.connect_busy.store(false, Ordering::Release);
            return Err(Error::Network(
                "network command queue unavailable".to_string(),
            ));
        }
        Ok(())
    }

    pub async fn cached_networks(&self) -> Vec<Network> {
        self.status.snapshot().await.networks
    }

    pub async fn shutdown(&self) {
        let (reply, receiver) = oneshot::channel();
        if self.tx.send(Command::Shutdown(reply)).await.is_ok() {
            let _ = receiver.await;
        }
    }
}

pub fn start_network_actor(
    config: Arc<AppConfig>,
    adapter: Arc<dyn WifiAdapter>,
    backend: Arc<dyn WifiBackend>,
    status: Arc<StatusPublisher>,
    known_networks: KnownNetworks,
    store: NetworkStore,
) -> NetworkHandle {
    let (tx, rx) = mpsc::channel(32);
    let connect_busy = Arc::new(AtomicBool::new(false));
    let actor = NetworkActor {
        config,
        adapter,
        backend,
        status: status.clone(),
        known_networks,
        store,
        tx: tx.clone(),
        rx,
        connect_busy: connect_busy.clone(),
        initialization_requested: false,
        initializing: false,
        ready: false,
        provisioning_generation: 0,
    };
    tokio::spawn(actor.run());
    NetworkHandle {
        tx,
        connect_busy,
        status,
    }
}

struct NetworkActor {
    config: Arc<AppConfig>,
    adapter: Arc<dyn WifiAdapter>,
    backend: Arc<dyn WifiBackend>,
    status: Arc<StatusPublisher>,
    known_networks: KnownNetworks,
    store: NetworkStore,
    tx: mpsc::Sender<Command>,
    rx: mpsc::Receiver<Command>,
    connect_busy: Arc<AtomicBool>,
    initialization_requested: bool,
    initializing: bool,
    ready: bool,
    provisioning_generation: u64,
}

impl NetworkActor {
    async fn run(mut self) {
        let mut retry = tokio::time::interval(Duration::from_secs(
            self.config.timeouts.interface_retry_seconds,
        ));
        retry.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut observe = tokio::time::interval(Duration::from_secs(10));
        observe.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = retry.tick() => self.start_initialization(),
                _ = observe.tick() => { let _ = self.tx.try_send(Command::Observe); },
                command = self.rx.recv() => {
                    let Some(command) = command else { break; };
                    if self.handle(command).await { break; }
                }
            }
        }
    }

    async fn handle(&mut self, command: Command) -> bool {
        match command {
            Command::Initialize => {
                self.initialization_requested = true;
                self.start_initialization();
            }
            Command::BackendPrepared(result) => self.finish_initialization(*result).await,
            Command::Scan(reply) => {
                let _ = reply.send(self.refresh_scan().await);
            }
            Command::Connect(request) => {
                if let Err(err) = self.connect(request).await {
                    tracing::warn!("provisioning connection failed: {err}");
                }
                self.connect_busy.store(false, Ordering::Release);
            }
            Command::ProvisioningExpired(generation) => {
                if generation == self.provisioning_generation
                    && self.status.snapshot().await.provisioning.active
                {
                    let _ = self.backend.stop_provisioning().await;
                    let _ = self.status.finish_provisioning(false).await;
                    self.bootstrap().await;
                }
            }
            Command::StopRetainedAp(generation) => {
                if generation == self.provisioning_generation {
                    let _ = self.backend.stop_provisioning().await;
                    let _ = self.status.finish_provisioning(false).await;
                    let snapshot = self.status.snapshot().await;
                    let _ = self
                        .status
                        .set_state(
                            WifiState::Connected,
                            WifiMode::Station,
                            snapshot.ssid,
                            snapshot.address,
                        )
                        .await;
                }
            }
            Command::Observe => self.observe_station().await,
            Command::Shutdown(reply) => {
                let _ = self
                    .status
                    .set_state(WifiState::ShuttingDown, WifiMode::Down, None, None)
                    .await;
                self.backend.shutdown().await;
                let _ = reply.send(());
                return true;
            }
        }
        false
    }

    fn start_initialization(&mut self) {
        if !self.initialization_requested || self.ready || self.initializing {
            return;
        }
        self.initializing = true;
        let backend = self.backend.clone();
        let sender = self.tx.clone();
        // 网卡可能晚于 daemon 出现；初始化任务与重试 tick 通过 initializing 标志保证不重叠。
        tokio::spawn(async move {
            let result = backend.prepare().await;
            let _ = sender
                .send(Command::BackendPrepared(Box::new(result)))
                .await;
        });
    }

    async fn finish_initialization(&mut self, result: Result<crate::backend::BackendPreparation>) {
        self.initializing = false;
        match result {
            Ok(prepared) => {
                self.ready = true;
                let _ = self
                    .status
                    .set_prepared(prepared.profile, prepared.adapter_match)
                    .await;
                self.bootstrap().await;
            }
            Err(err) => {
                let code = if err.to_string().contains("interface") {
                    "interface_missing"
                } else {
                    "backend_unavailable"
                };
                let _ = self.status.set_error(code, err.to_string()).await;
            }
        }
    }

    async fn bootstrap(&mut self) {
        if !self.ready {
            return;
        }
        let _ = self
            .status
            .set_state(WifiState::Scanning, WifiMode::Station, None, None)
            .await;
        let scanned = match self.backend.scan().await {
            Ok(networks) => {
                let _ = self.status.set_networks(networks.clone()).await;
                networks
            }
            Err(err) => {
                tracing::warn!("startup scan failed: {err}");
                Vec::new()
            }
        };
        let candidates = if scanned.is_empty() {
            // bcmdhd 冷启动扫描偶尔在超时窗口内仍为空；此时让 wpa_supplicant
            // 验证已保存网络，避免一次瞬时空扫描直接把设备送回配网 AP。
            self.known_networks.enabled()
        } else {
            self.known_networks.candidates_for_scan(&scanned)
        }
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();
        for known in candidates {
            let request = ConnectionRequest {
                ssid: known.ssid,
                password: known.psk,
            };
            let _ = self
                .status
                .set_state(
                    WifiState::Connecting,
                    WifiMode::Station,
                    Some(request.ssid.clone()),
                    None,
                )
                .await;
            if let Ok(info) = self.backend.connect(&request, WifiMode::Station).await {
                self.known_networks.upsert_success(&request);
                if let Err(err) = self.store.save(&self.known_networks).await {
                    tracing::warn!("failed to persist known network: {err}");
                }
                let _ = self
                    .status
                    .set_state(
                        WifiState::Connected,
                        WifiMode::Station,
                        Some(info.ssid),
                        Some(info.address),
                    )
                    .await;
                return;
            }
        }
        if let Err(err) = self.start_provisioning(None).await {
            let _ = self
                .status
                .set_error("ap_start_failed", err.to_string())
                .await;
        }
    }

    async fn start_provisioning(&mut self, forced_degradation: Option<String>) -> Result<()> {
        self.provisioning_generation = self.provisioning_generation.wrapping_add(1);
        let generation = self.provisioning_generation;
        let preferred = self.adapter.provisioning_plan(&self.config.wifi);
        let (plan, running, degraded, reason) = if let Some(reason) = forced_degradation {
            let plan = ProvisioningPlan::TdmPrimaryInterface;
            let running = self.backend.start_provisioning(&plan).await?;
            (plan, running, true, Some(reason))
        } else {
            match self.backend.start_provisioning(&preferred).await {
                Ok(running) => (preferred, running, false, None),
                Err(err)
                    if matches!(
                        preferred,
                        ProvisioningPlan::ConcurrentVirtualInterface { .. }
                    ) =>
                {
                    let reason = format!("concurrent provisioning failed: {err}");
                    tracing::warn!("{reason}; falling back to TDM for this session");
                    let plan = ProvisioningPlan::TdmPrimaryInterface;
                    let running = self.backend.start_provisioning(&plan).await?;
                    (plan, running, true, Some(reason))
                }
                Err(err) => return Err(err),
            }
        };
        let scan_allowed = running.concurrent && self.adapter.capabilities().scan_during_ap;
        self.status
            .start_provisioning(plan, running.interface, scan_allowed, degraded, reason)
            .await
            .map_err(|err| Error::Storage(err.to_string()))?;
        let sender = self.tx.clone();
        let idle = Duration::from_secs(self.config.timeouts.provisioning_idle_seconds);
        tokio::spawn(async move {
            tokio::time::sleep(idle).await;
            let _ = sender.send(Command::ProvisioningExpired(generation)).await;
        });
        Ok(())
    }

    async fn refresh_scan(&mut self) -> Result<Vec<Network>> {
        let snapshot = self.status.snapshot().await;
        if !snapshot.provisioning.active {
            return Err(Error::Network("provisioning_inactive".to_string()));
        }
        if !snapshot.provisioning.scan_allowed {
            return Err(Error::Network("scan_unavailable_in_tdm".to_string()));
        }
        let networks = self.backend.scan().await?;
        self.status
            .set_networks(networks.clone())
            .await
            .map_err(|err| Error::Storage(err.to_string()))?;
        Ok(networks)
    }

    async fn connect(&mut self, request: ConnectionRequest) -> Result<()> {
        let snapshot = self.status.snapshot().await;
        if !snapshot.provisioning.active {
            return Err(Error::Network("provisioning_inactive".to_string()));
        }
        self.status
            .set_provisioning_operation(true)
            .await
            .map_err(|err| Error::Storage(err.to_string()))?;
        let initial_mode = snapshot.adapter.effective_mode;
        let result = self.backend.connect(&request, initial_mode).await;
        let (connection, degraded_reason) = match result {
            Ok(info) => (Ok(info), None),
            Err(err) if initial_mode == WifiMode::ConcurrentApSta => {
                let reason = format!("concurrent STA connection failed: {err}");
                tracing::warn!("{reason}; retrying with TDM for this session");
                let _ = self.backend.stop_provisioning().await;
                let _ = self.status.set_session_degradation(reason.clone()).await;
                (
                    self.backend
                        .connect(&request, WifiMode::ProvisioningAp)
                        .await,
                    Some(reason),
                )
            }
            Err(err) => (Err(err), None),
        };

        match connection {
            Ok(info) => {
                self.known_networks.upsert_success(&request);
                self.store
                    .save(&self.known_networks)
                    .await
                    .map_err(|err| Error::Storage(err.to_string()))?;
                let retain = initial_mode == WifiMode::ConcurrentApSta
                    && degraded_reason.is_none()
                    && self.adapter.capabilities().retain_ap_after_connected
                    && self.config.timeouts.retain_ap_after_connected_seconds > 0;
                if !retain {
                    let _ = self.backend.stop_provisioning().await;
                }
                self.status
                    .finish_provisioning(retain)
                    .await
                    .map_err(|err| Error::Storage(err.to_string()))?;
                self.status
                    .set_state(
                        WifiState::Connected,
                        if retain {
                            WifiMode::ConcurrentApSta
                        } else {
                            WifiMode::Station
                        },
                        Some(info.ssid),
                        Some(info.address),
                    )
                    .await
                    .map_err(|err| Error::Storage(err.to_string()))?;
                if retain {
                    let generation = self.provisioning_generation;
                    let sender = self.tx.clone();
                    let delay =
                        Duration::from_secs(self.config.timeouts.retain_ap_after_connected_seconds);
                    tokio::spawn(async move {
                        tokio::time::sleep(delay).await;
                        let _ = sender.send(Command::StopRetainedAp(generation)).await;
                    });
                }
                Ok(())
            }
            Err(err) => {
                let message = err.to_string();
                let degradation =
                    degraded_reason.or_else(|| snapshot.adapter.degradation_reason.clone());
                if let Err(restore_err) = self.start_provisioning(degradation).await {
                    let _ = self.status.set_error("connect_failed", &message).await;
                    return Err(Error::Network(format!(
                        "{message}; failed to restore provisioning AP: {restore_err}"
                    )));
                }
                // AP 恢复成功后仍保留错误，避免 Web 只看到“返回配网”却丢失失败原因。
                let _ = self.status.set_error("connect_failed", &message).await;
                Err(err)
            }
        }
    }

    async fn observe_station(&mut self) {
        let snapshot = self.status.snapshot().await;
        if !self.ready || snapshot.state != WifiState::Connected {
            return;
        }
        match self.backend.station_connected().await {
            Ok(true) => {}
            Ok(false) | Err(_) => {
                let _ = self
                    .status
                    .set_state(
                        WifiState::Disconnected,
                        WifiMode::Station,
                        snapshot.ssid,
                        None,
                    )
                    .await;
                self.bootstrap().await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{BackendPreparation, ConnectedInfo, RunningAp};
    use crate::status::AdapterStatus;
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    struct FakeBackend {
        plans: Mutex<Vec<ProvisioningPlan>>,
        starts: AtomicUsize,
        connects: AtomicUsize,
        fail_first_concurrent: bool,
        fail_first_concurrent_connect: bool,
    }

    impl FakeBackend {
        fn new(fail_first_concurrent: bool, fail_first_concurrent_connect: bool) -> Self {
            Self {
                plans: Mutex::new(Vec::new()),
                starts: AtomicUsize::new(0),
                connects: AtomicUsize::new(0),
                fail_first_concurrent,
                fail_first_concurrent_connect,
            }
        }
    }

    #[async_trait]
    impl WifiBackend for FakeBackend {
        async fn prepare(&self) -> Result<BackendPreparation> {
            Ok(BackendPreparation {
                profile: Default::default(),
                adapter_match: crate::adapter::AdapterMatch::Unknown,
            })
        }

        async fn scan(&self) -> Result<Vec<Network>> {
            Ok(vec![Network {
                ssid: "test".to_string(),
                signal: 80,
                security: "WPA".to_string(),
            }])
        }

        async fn start_provisioning(&self, plan: &ProvisioningPlan) -> Result<RunningAp> {
            self.plans.lock().expect("plans").push(plan.clone());
            let start = self.starts.fetch_add(1, Ordering::Relaxed);
            if self.fail_first_concurrent
                && start == 0
                && matches!(plan, ProvisioningPlan::ConcurrentVirtualInterface { .. })
            {
                return Err(Error::Network("virtual interface failed".to_string()));
            }
            Ok(RunningAp {
                interface: match plan {
                    ProvisioningPlan::TdmPrimaryInterface => "wlan0",
                    ProvisioningPlan::ConcurrentVirtualInterface { .. } => "wlan0_ap",
                }
                .to_string(),
                concurrent: matches!(plan, ProvisioningPlan::ConcurrentVirtualInterface { .. }),
            })
        }

        async fn stop_provisioning(&self) -> Result<()> {
            Ok(())
        }

        async fn connect(
            &self,
            request: &ConnectionRequest,
            from: WifiMode,
        ) -> Result<ConnectedInfo> {
            let attempt = self.connects.fetch_add(1, Ordering::Relaxed);
            if self.fail_first_concurrent_connect
                && attempt == 0
                && from == WifiMode::ConcurrentApSta
            {
                return Err(Error::Network("concurrent association failed".to_string()));
            }
            Ok(ConnectedInfo {
                ssid: request.ssid.clone(),
                address: "192.0.2.10".to_string(),
            })
        }

        async fn station_connected(&self) -> Result<bool> {
            Ok(true)
        }

        async fn interface_addresses(
            &self,
            _interfaces: &[String],
        ) -> Result<Vec<(String, String)>> {
            Ok(Vec::new())
        }

        async fn shutdown(&self) {}
    }

    async fn actor(
        backend: Arc<FakeBackend>,
    ) -> (NetworkActor, Arc<StatusPublisher>, Arc<dyn WifiAdapter>) {
        let config = Arc::new(
            AppConfig::load_from_str(include_str!("../configs.toml"))
                .expect("test config should parse"),
        );
        let adapter = crate::selected_adapter();
        let path = std::env::temp_dir().join(format!(
            "wlan0-bootstrap-network-status-{}-{}.json",
            std::process::id(),
            backend.starts.load(Ordering::Relaxed)
        ));
        let status = StatusPublisher::new(
            path,
            AdapterStatus::new(adapter.metadata(), adapter.capabilities()),
        )
        .await
        .expect("status");
        let (tx, rx) = mpsc::channel(8);
        (
            NetworkActor {
                config,
                adapter: adapter.clone(),
                backend,
                status: status.clone(),
                known_networks: KnownNetworks::default(),
                store: NetworkStore::new(std::env::temp_dir().join(format!(
                    "wlan0-bootstrap-networks-{}.toml",
                    std::process::id()
                ))),
                tx,
                rx,
                connect_busy: Arc::new(AtomicBool::new(false)),
                initialization_requested: true,
                initializing: false,
                ready: true,
                provisioning_generation: 0,
            },
            status,
            adapter,
        )
    }

    #[cfg(feature = "wifi-rtl8723bs")]
    #[tokio::test]
    async fn rtl_provisioning_is_tdm_and_rejects_live_scan() {
        let backend = Arc::new(FakeBackend::new(false, false));
        let (mut actor, status, _) = actor(backend.clone()).await;
        actor.start_provisioning(None).await.expect("provisioning");
        assert_eq!(
            backend.plans.lock().expect("plans").as_slice(),
            &[ProvisioningPlan::TdmPrimaryInterface]
        );
        assert_eq!(
            actor
                .refresh_scan()
                .await
                .expect_err("scan must fail")
                .to_string(),
            "network operation failed: scan_unavailable_in_tdm"
        );
        assert!(!status.snapshot().await.provisioning.scan_allowed);
    }

    #[cfg(feature = "wifi-ap6256")]
    #[tokio::test]
    async fn ap6256_degradation_is_session_local() {
        let backend = Arc::new(FakeBackend::new(true, false));
        let (mut actor, status, _) = actor(backend.clone()).await;
        actor
            .start_provisioning(None)
            .await
            .expect("fallback session");
        let first = status.snapshot().await;
        assert!(first.adapter.session_degraded);
        assert!(matches!(
            first.adapter.session_plan,
            Some(ProvisioningPlan::TdmPrimaryInterface)
        ));

        actor.backend.stop_provisioning().await.expect("stop");
        actor
            .status
            .finish_provisioning(false)
            .await
            .expect("finish");
        actor.start_provisioning(None).await.expect("next session");
        {
            let plans = backend.plans.lock().expect("plans");
            assert!(matches!(
                plans.as_slice(),
                [
                    ProvisioningPlan::ConcurrentVirtualInterface { .. },
                    ProvisioningPlan::TdmPrimaryInterface,
                    ProvisioningPlan::ConcurrentVirtualInterface { .. }
                ]
            ));
        }
        assert!(!status.snapshot().await.adapter.session_degraded);
    }

    #[cfg(feature = "wifi-ap6256")]
    #[tokio::test]
    async fn ap6256_concurrent_session_allows_live_scan() {
        let backend = Arc::new(FakeBackend::new(false, false));
        let (mut actor, status, _) = actor(backend).await;
        actor
            .start_provisioning(None)
            .await
            .expect("concurrent session");
        assert!(status.snapshot().await.provisioning.scan_allowed);
        assert_eq!(
            actor.refresh_scan().await.expect("live scan")[0].ssid,
            "test"
        );
    }

    #[cfg(feature = "wifi-ap6256")]
    #[tokio::test]
    async fn ap6256_connection_fallback_is_visible_in_status() {
        let backend = Arc::new(FakeBackend::new(false, true));
        let (mut actor, status, _) = actor(backend).await;
        actor
            .start_provisioning(None)
            .await
            .expect("concurrent session");
        actor
            .connect(ConnectionRequest {
                ssid: "test".to_string(),
                password: "password".to_string(),
            })
            .await
            .expect("TDM retry should connect");
        let snapshot = status.snapshot().await;
        assert_eq!(snapshot.state, WifiState::Connected);
        assert!(snapshot.adapter.session_degraded);
        assert!(snapshot
            .adapter
            .degradation_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("concurrent STA connection failed")));
    }
}
