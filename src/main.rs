mod access;
mod access_info;
mod backend;
mod config;
mod control;
mod device_profile;
mod discovery;
mod embed;
mod network;
mod networks;
mod persistence;
mod status;
mod structs;
mod traits;
mod upload_token;
mod web_server;

use anyhow::{Context, Result};
use backend::WpaCtrlBackend;
use config::{AppConfig, CliCommand, CliOptions};
use network::{start_network_actor, DesiredStateStore};
use networks::{KnownNetworks, NetworkStore};
use status::{ErrorReason, NetworkDesiredState, StatusPublisher, WifiState};
use std::sync::Arc;
use web_server::WebServer;

#[tokio::main]
async fn main() -> Result<()> {
    let options = CliOptions::parse()?;
    match &options.command {
        CliCommand::Help => {
            CliOptions::print_help();
            return Ok(());
        }
        CliCommand::Version => {
            println!("wlan0-bootstrap {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        CliCommand::AccessInfo => {
            let config = AppConfig::load(&options)?;
            print_access_info(&config)?;
            return Ok(());
        }
        CliCommand::Run => {}
        command => {
            let config = AppConfig::load(&options)?;
            control::run_cli(&config, command.clone()).await?;
            return Ok(());
        }
    }

    init_logging();
    tracing::info!("starting wlan0-bootstrap v2");
    let config = Arc::new(AppConfig::load(&options)?);

    let desired_store = DesiredStateStore::new(config.desired_state_path());
    let (desired, desired_error) = match desired_store.load_or_default(&config).await {
        Ok(desired) => (desired, None),
        Err(err) => {
            tracing::warn!("failed to load desired network state, using config defaults: {err}");
            (
                NetworkDesiredState {
                    business_ap_enabled: true,
                    sta_enabled: config.network_policy.sta_enabled,
                },
                Some(err.to_string()),
            )
        }
    };
    let status = StatusPublisher::new(
        config.status_path(),
        config.event_socket_path(),
        desired.clone(),
        config.interface.name.clone(),
    )
    .await?;
    if let Some(error) = desired_error {
        let _ = status
            .set_error(ErrorReason::StorageFailed, error, None)
            .await;
    }
    status.start_event_server().await?;

    if let Ok(hostname) = discovery::resolve_discovery_hostname(&config).await {
        let _ = status.set_discovery_hostname(hostname).await;
    }

    let network_store = NetworkStore::new(config.networks_path());
    let known_networks = match network_store.load().await {
        Ok(networks) => networks,
        Err(err) => {
            tracing::warn!("failed to load known networks, starting with an empty list: {err}");
            let _ = status
                .set_error(ErrorReason::StorageFailed, err.to_string(), None)
                .await;
            KnownNetworks::default()
        }
    };
    let upload_token = load_upload_token(&config).await;
    let backend = Arc::new(WpaCtrlBackend::new(config.clone(), status.clone()));
    let network = start_network_actor(
        config.clone(),
        status.clone(),
        backend.clone(),
        known_networks,
        network_store,
        desired_store,
        desired,
    );

    // 服务入口先于 Wi-Fi backend 初始化：即使 wlan0 或系统工具缺失，Web 与本地控制面仍常驻。
    let mut web_server = WebServer::start(&config, status.clone(), network.clone()).await?;
    let access_observer =
        access::start_access_observer(config.clone(), status.clone(), upload_token);
    let mut control_task = control::start_control_server(
        config.control_socket_path(),
        config.control.group.clone(),
        network.clone(),
    )
    .await?;
    network.initialize_backend().await?;

    let result = tokio::select! {
        signal = wait_for_shutdown_signal() => signal,
        web_result = web_server.wait_for_exit() => {
            web_result.context("web server stopped unexpectedly")
        },
        control_result = &mut control_task => {
            control_result.context("control server task failed")?
                .context("control server stopped unexpectedly")
        },
    };

    let _ = status.set_state(WifiState::ShuttingDown, None, None).await;
    access_observer.abort();
    control_task.abort();
    network.shutdown().await;
    if let Err(err) = web_server.stop().await {
        tracing::warn!("failed to stop web server: {err}");
    }
    backend.shutdown().await;
    result
}

fn init_logging() {
    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(env_filter).init();
}

fn print_access_info(config: &AppConfig) -> Result<()> {
    let text = access_info::read_access_text(&config.access_text_path())?;
    print!("{text}");
    Ok(())
}

async fn load_upload_token(config: &AppConfig) -> String {
    let path = config.paths.data_dir.join("upload-token");
    match tokio::task::spawn_blocking(move || upload_token::load_or_create(&path)).await {
        Ok(Ok(token)) => token,
        Ok(Err(err)) => {
            tracing::warn!(
                "failed to load upload token; tokenized URLs will use an empty value: {err}"
            );
            String::new()
        }
        Err(err) => {
            tracing::warn!("upload token task failed: {err}");
            String::new()
        }
    }
}

async fn wait_for_shutdown_signal() -> Result<()> {
    use tokio::signal::unix::{signal, SignalKind};

    let mut sigterm =
        signal(SignalKind::terminate()).context("failed to install SIGTERM handler")?;
    let mut sigint = signal(SignalKind::interrupt()).context("failed to install SIGINT handler")?;
    tokio::select! {
        _ = sigterm.recv() => tracing::info!("received SIGTERM, shutting down"),
        _ = sigint.recv() => tracing::info!("received SIGINT, shutting down"),
    }
    Ok(())
}
