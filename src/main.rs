use anyhow::{Context, Result};
use std::sync::Arc;
use wlan0_bootstrap::access::{AccessContext, AccessRegistry};
use wlan0_bootstrap::backend::{CommandSystem, WifiBackend};
use wlan0_bootstrap::networks::{KnownNetworks, NetworkStore};
use wlan0_bootstrap::status::{AdapterStatus, StatusPublisher};
use wlan0_bootstrap::web_server::WebServer;
use wlan0_bootstrap::{
    selected_adapter, start_network_actor, AppConfig, CliOptions, WpaCtrlBackend,
};

#[tokio::main]
async fn main() -> Result<()> {
    init_logging();
    let options = CliOptions::parse()?;
    let config = Arc::new(AppConfig::load(&options)?);
    let adapter = selected_adapter();
    tracing::info!(
        "starting wlan0-bootstrap with adapter {}",
        adapter.metadata().id
    );

    let status = StatusPublisher::new(
        config.status_path(),
        AdapterStatus::new(adapter.metadata(), adapter.capabilities()),
    )
    .await?;
    let store = NetworkStore::new(config.networks_path());
    let known_networks = match store.load().await {
        Ok(networks) => networks,
        Err(err) => {
            tracing::warn!("failed to load known networks; starting empty: {err}");
            KnownNetworks::default()
        }
    };
    let system = Arc::new(CommandSystem);
    let backend: Arc<dyn WifiBackend> =
        Arc::new(WpaCtrlBackend::new(config.clone(), adapter.clone(), system));
    let network = start_network_actor(
        config.clone(),
        adapter,
        backend.clone(),
        status.clone(),
        known_networks,
        store,
    );
    let access = Arc::new(AccessRegistry::core(AccessContext {
        config: config.clone(),
        status: status.clone(),
        backend,
    }));

    // Web 绑定通配地址并先于 Wi-Fi 初始化；接口缺失、AP 停止或 STA 断开都不会结束服务。
    let mut web = WebServer::start(&config, status, network.clone(), access).await?;
    network.initialize().await?;

    let result = tokio::select! {
        signal = shutdown_signal() => signal,
        web_result = web.wait_for_exit() => web_result.context("web server stopped unexpectedly"),
    };
    network.shutdown().await;
    if let Err(err) = web.stop().await {
        tracing::warn!("failed to stop web server: {err}");
    }
    result
}

fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

async fn shutdown_signal() -> Result<()> {
    use tokio::signal::unix::{signal, SignalKind};
    let mut term = signal(SignalKind::terminate()).context("failed to install SIGTERM handler")?;
    let mut interrupt =
        signal(SignalKind::interrupt()).context("failed to install SIGINT handler")?;
    tokio::select! {
        _ = term.recv() => tracing::info!("received SIGTERM"),
        _ = interrupt.recv() => tracing::info!("received SIGINT"),
    }
    Ok(())
}
