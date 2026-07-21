mod access_info;
mod backend;
mod config;
mod device_profile;
mod discovery;
mod embed;
mod networks;
mod status;
mod structs;
mod traits;
mod upload_token;
mod web_server;

use anyhow::{Context, Result};
use backend::{ConnectedInfo, WpaCtrlBackend};
use config::{AppConfig, CliCommand, CliOptions};
use networks::{KnownNetworks, NetworkStore};
use status::{ErrorReason, StatusPublisher};
use std::sync::Arc;
use tokio::sync::Mutex;
use web_server::{ProvisioningController, ProvisioningExit, WebServer};

#[tokio::main]
async fn main() -> Result<()> {
    let options = CliOptions::parse()?;
    match options.command {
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
    }

    init_logging();
    tracing::info!("starting wlan0-bootstrap");

    let config = Arc::new(AppConfig::load(&options)?);
    let status = StatusPublisher::new(config.status_path(), config.event_socket_path()).await?;
    status.start_event_server().await?;
    initialize_discovery_status(&config, &status).await;

    let upload_token_path = config.paths.data_dir.join("upload-token");
    let upload_token = match upload_token::load_or_create(&upload_token_path) {
        Ok(t) => t,
        Err(e) => {
            // 上传 token 是配网成功页生成可点击 URL 的必需输入；
            // 文件系统不可写说明 data 分区故障，需立即退出让 init 介入。
            tracing::error!("failed to load upload token: {e}");
            std::process::exit(1);
        }
    };

    let store = NetworkStore::new(config.networks_path());
    // 已知网络是本程序自己的持久化数据。
    // 当前阶段按用户要求保存可直接传给 wpa_supplicant 的密码字符串，
    // 不额外调用派生工具，也不在程序内实现 PSK 派生。
    let known_networks = Arc::new(Mutex::new(
        store
            .load()
            .await
            .context("failed to load known networks")?,
    ));

    let backend = Arc::new(WpaCtrlBackend::new(
        config.clone(),
        status.clone(),
        upload_token,
    ));
    if let Err(err) = backend.prepare().await {
        backend.shutdown().await;
        return Err(err);
    }

    let mut web_server = match WebServer::start(
        backend.clone(),
        status.clone(),
        known_networks.clone(),
        store.clone(),
    )
    .await
    {
        Ok(server) => server,
        Err(err) => {
            backend.shutdown().await;
            return Err(err);
        }
    };
    let provisioning = web_server.controller();

    let result = tokio::select! {
        result = run_loop(backend.clone(), status, known_networks, store, provisioning) => result,
        signal = wait_for_shutdown_signal() => signal,
        web_result = web_server.wait_for_exit() => {
            web_result.context("web server stopped unexpectedly")
        },
    };
    if let Err(err) = web_server.stop().await {
        tracing::warn!("failed to stop web server: {}", err);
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
    print!("{}", text);
    Ok(())
}

async fn initialize_discovery_status(config: &Arc<AppConfig>, status: &Arc<StatusPublisher>) {
    if !config.discovery.mdns_enabled || !config.discovery.http_service_enabled {
        let _ = status.set_mdns_disabled().await;
        return;
    }

    match discovery::resolve_discovery_hostname(config).await {
        Ok(hostname) => {
            let _ = status.set_discovery_hostname(hostname).await;
        }
        Err(err) => {
            tracing::warn!("failed to resolve discovery hostname: {}", err);
            let _ = status.set_mdns_failed(None, err.to_string()).await;
        }
    }
}

async fn run_loop(
    backend: Arc<WpaCtrlBackend>,
    status: Arc<StatusPublisher>,
    known_networks: Arc<Mutex<KnownNetworks>>,
    store: NetworkStore,
    provisioning: ProvisioningController,
) -> Result<()> {
    loop {
        // 主循环先走 STA 扫描和已知网络自动连接。
        // 只有没有可用已知网络时才进入 Soft AP 配网；配网阶段优先使用 wlan0_ap 保留 AP。
        let scanned = backend.scan().await.unwrap_or_else(|err| {
            tracing::warn!("scan failed: {}", err);
            Vec::new()
        });

        if let Some(info) = try_known_networks(&backend, &known_networks, &scanned, &store).await? {
            handle_connected(&backend, &status, info).await;
            continue;
        }

        status
            .set_error(
                ErrorReason::NoKnownNetwork,
                "no known Wi-Fi network is currently reachable",
                None,
            )
            .await?;

        backend.start_provisioning_ap().await?;
        let provisioning_exit = provisioning
            .begin_session(backend.config().timeouts.provisioning_idle_seconds)
            .await
            .wait()
            .await;

        match provisioning_exit {
            ProvisioningExit::Connected(info) => {
                handle_connected(&backend, &status, info).await;
            }
            ProvisioningExit::IdleTimeout => {
                tracing::info!("provisioning idle timeout reached; restarting scan cycle");
                let _ = backend.stop_provisioning_ap().await;
            }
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

async fn handle_connected(
    backend: &Arc<WpaCtrlBackend>,
    _status: &Arc<StatusPublisher>,
    info: ConnectedInfo,
) {
    let _ = backend.publish_connected_discovery(&info).await;
    backend.monitor_until_disconnected(&info.ssid).await;
    backend.stop_discovery().await;
}

async fn try_known_networks(
    backend: &Arc<WpaCtrlBackend>,
    known_networks: &Arc<Mutex<KnownNetworks>>,
    scanned: &[structs::Network],
    store: &NetworkStore,
) -> Result<Option<ConnectedInfo>> {
    let candidates = {
        let guard = known_networks.lock().await;
        guard
            .candidates_for_scan(scanned)
            .into_iter()
            .cloned()
            .collect::<Vec<_>>()
    };

    for known in candidates {
        match backend.connect_known(&known).await {
            Ok(info) => {
                // 已知网络连接成功后只更新最近成功时间和 disabled 状态。
                // known.psk 字段名沿用蓝图，但当前保存的是明文密码或历史 raw PSK。
                let mut guard = known_networks.lock().await;
                guard.upsert_success(&structs::ConnectionRequest {
                    ssid: known.ssid.clone(),
                    password: known.psk.clone(),
                });
                store.save(&guard).await?;
                drop(guard);
                return Ok(Some(info));
            }
            Err(err) => {
                tracing::warn!("failed to connect known network {}: {}", known.ssid, err);
            }
        }
    }

    Ok(None)
}
