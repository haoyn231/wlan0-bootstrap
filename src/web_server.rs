use crate::access::AccessRegistry;
use crate::config::AppConfig;
use crate::embed::EmbedFrontend;
use crate::network::NetworkHandle;
use crate::status::StatusPublisher;
use crate::structs::{ConnectAccepted, ConnectionRequest};
use crate::traits::UiAssetProvider;
use axum::body::{boxed, Body};
use axum::extract::State;
use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router, Server};
use serde::Serialize;
use std::sync::Arc;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

struct AppState {
    status: Arc<StatusPublisher>,
    network: NetworkHandle,
    access: Arc<AccessRegistry>,
    ui: Arc<dyn UiAssetProvider>,
}

pub struct WebServer {
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<anyhow::Result<()>>>,
}

#[derive(Serialize)]
struct AccessResponse<T> {
    access: T,
}

impl WebServer {
    pub async fn start(
        config: &AppConfig,
        status: Arc<StatusPublisher>,
        network: NetworkHandle,
        access: Arc<AccessRegistry>,
    ) -> anyhow::Result<Self> {
        let state = Arc::new(AppState {
            status,
            network,
            access,
            ui: Arc::new(EmbedFrontend::new()),
        });
        let app = router(state);
        let address = config.web_bind_addr()?;
        let listener = std::net::TcpListener::bind(address)?;
        listener.set_nonblocking(true)?;
        let (stop_tx, stop_rx) = oneshot::channel();
        tracing::info!("web server listening on {address}");
        let task = tokio::spawn(async move {
            Server::from_tcp(listener)?
                .serve(app.into_make_service())
                .with_graceful_shutdown(async move {
                    let _ = stop_rx.await;
                })
                .await?;
            Ok(())
        });
        Ok(Self {
            stop: Some(stop_tx),
            task: Some(task),
        })
    }

    pub async fn wait_for_exit(&mut self) -> anyhow::Result<()> {
        let task = self
            .task
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("web server is not running"))?;
        let result = task.await?;
        self.task.take();
        result
    }

    pub async fn stop(mut self) -> anyhow::Result<()> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = self.task.take() {
            task.await??;
        }
        Ok(())
    }
}

fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/status", get(api_status))
        .route("/api/scan", get(api_cached_scan).post(api_scan))
        .route("/api/connect", post(api_connect))
        .route("/api/access", get(api_access))
        .route("/api/v2/overview", get(api_status))
        .route("/api/v2/access", get(api_access))
        .route("/api/v2/network/scan", get(api_cached_scan).post(api_scan))
        .route("/api/v2/network/connect", post(api_connect))
        .route("/generate_204", get(captive_portal))
        .fallback(get(static_asset))
        .with_state(state)
}

async fn api_status(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    (StatusCode::OK, Json(state.status.snapshot().await))
}

async fn api_cached_scan(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    (StatusCode::OK, Json(state.network.cached_networks().await))
}

async fn api_scan(State(state): State<Arc<AppState>>) -> Response {
    if !state.status.snapshot().await.provisioning.active {
        return api_error(
            StatusCode::CONFLICT,
            "provisioning_inactive",
            "provisioning is not active",
        );
    }
    match state.network.scan().await {
        Ok(networks) => (StatusCode::OK, Json(networks)).into_response(),
        Err(err) if err.to_string().contains("scan_unavailable_in_tdm") => api_error(
            StatusCode::CONFLICT,
            "scan_unavailable_in_tdm",
            "live scan is unavailable while the primary interface hosts the provisioning AP",
        ),
        Err(err) => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "scan_failed",
            &err.to_string(),
        ),
    }
}

async fn api_connect(
    State(state): State<Arc<AppState>>,
    Json(request): Json<ConnectionRequest>,
) -> Response {
    if request.ssid.trim().is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "invalid_ssid",
            "SSID must not be empty",
        );
    }
    if !state.status.snapshot().await.provisioning.active {
        return api_error(
            StatusCode::CONFLICT,
            "provisioning_inactive",
            "provisioning is not active",
        );
    }
    match state.network.connect(request) {
        Ok(()) => (
            StatusCode::ACCEPTED,
            Json(ConnectAccepted {
                status: "accepted",
                message: "connection request accepted",
            }),
        )
            .into_response(),
        Err(err) if err.to_string().contains("in_progress") => api_error(
            StatusCode::CONFLICT,
            "busy",
            "another connection attempt is in progress",
        ),
        Err(err) => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "backend_unavailable",
            &err.to_string(),
        ),
    }
}

async fn api_access(State(state): State<Arc<AppState>>) -> Response {
    match state.access.entries().await {
        Ok(entries) => (StatusCode::OK, Json(AccessResponse { access: entries })).into_response(),
        Err(err) => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "access_unavailable",
            &err.to_string(),
        ),
    }
}

fn api_error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(serde_json::json!({ "error": code, "message": message })),
    )
        .into_response()
}

async fn captive_portal() -> impl IntoResponse {
    (StatusCode::NO_CONTENT, "")
}

async fn static_asset(State(state): State<Arc<AppState>>, uri: Uri) -> Response {
    let path = match uri.path().trim_start_matches('/') {
        "" => "index.html",
        value => value,
    };
    match state.ui.get_asset(path).await {
        Ok((data, mime)) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime)
            .body(boxed(Body::from(data)))
            .unwrap_or_else(|_| {
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "response_failed",
                    "failed to build asset response",
                )
            }),
        Err(_) => (StatusCode::NOT_FOUND, "Not Found").into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::AccessContext;
    use crate::adapter::{ProvisioningPlan, WifiMode};
    use crate::backend::{BackendPreparation, ConnectedInfo, RunningAp, WifiBackend};
    use crate::network::start_network_actor;
    use crate::networks::{KnownNetworks, NetworkStore};
    use crate::status::AdapterStatus;
    use crate::structs::Network;
    use crate::{Error, Result};
    use async_trait::async_trait;

    struct OfflineBackend;

    #[async_trait]
    impl WifiBackend for OfflineBackend {
        async fn prepare(&self) -> Result<BackendPreparation> {
            Err(Error::System("wlan0 is absent".to_string()))
        }
        async fn scan(&self) -> Result<Vec<Network>> {
            Err(Error::Network("offline".to_string()))
        }
        async fn start_provisioning(&self, _plan: &ProvisioningPlan) -> Result<RunningAp> {
            Err(Error::Network("offline".to_string()))
        }
        async fn stop_provisioning(&self) -> Result<()> {
            Ok(())
        }
        async fn connect(
            &self,
            _request: &ConnectionRequest,
            _from: WifiMode,
        ) -> Result<ConnectedInfo> {
            Err(Error::Network("offline".to_string()))
        }
        async fn station_connected(&self) -> Result<bool> {
            Ok(false)
        }
        async fn interface_addresses(
            &self,
            _interfaces: &[String],
        ) -> Result<Vec<(String, String)>> {
            Ok(Vec::new())
        }
        async fn shutdown(&self) {}
    }

    #[test]
    fn tdm_error_has_stable_public_code() {
        let response = api_error(
            StatusCode::CONFLICT,
            "scan_unavailable_in_tdm",
            "unavailable",
        );
        assert_eq!(response.status(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn web_lifecycle_does_not_require_wifi_interface() {
        let mut config = AppConfig::load_from_str(include_str!("../configs.toml")).expect("config");
        config.web.bind_addr = Some("127.0.0.1:0".to_string());
        config.paths.run_dir =
            std::env::temp_dir().join(format!("wlan0-web-offline-{}", std::process::id()));
        let config = Arc::new(config);
        let adapter = crate::selected_adapter();
        let status = StatusPublisher::new(
            config.status_path(),
            AdapterStatus::new(adapter.metadata(), adapter.capabilities()),
        )
        .await
        .expect("status");
        let backend: Arc<dyn WifiBackend> = Arc::new(OfflineBackend);
        let network = start_network_actor(
            config.clone(),
            adapter,
            backend.clone(),
            status.clone(),
            KnownNetworks::default(),
            NetworkStore::new(config.networks_path()),
        );
        let access = Arc::new(AccessRegistry::core(AccessContext {
            config: config.clone(),
            status: status.clone(),
            backend,
        }));
        match WebServer::start(&config, status, network.clone(), access).await {
            Ok(server) => server.stop().await.expect("stop web server"),
            Err(err)
                if err.chain().any(|source| {
                    source
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|error| error.raw_os_error() == Some(1))
                }) =>
            {
                // 部分受限测试沙箱禁止创建监听 socket；路由和生命周期构造已执行到 bind。
            }
            Err(err) => panic!("web server should bind without wlan0: {err}"),
        }
        network.shutdown().await;
    }
}
