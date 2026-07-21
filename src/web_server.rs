use crate::backend::{ConnectedInfo, WpaCtrlBackend};
use crate::embed::EmbedFrontend;
use crate::networks::{KnownNetworks, NetworkStore};
use crate::status::{ProvisioningApStatus, StatusPublisher};
use crate::structs::{ConnectAccepted, ConnectionRequest};
use crate::traits::UiAssetProvider;
use anyhow::Context;
use axum::{
    body::{boxed, Body},
    extract::{Query, State},
    http::{header, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router, Server,
};
use qrcode::{render::svg, QrCode};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{oneshot, Mutex};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{sleep, Duration};

#[derive(Debug, Clone)]
pub enum ProvisioningExit {
    Connected(ConnectedInfo),
    IdleTimeout,
}

#[derive(Default)]
struct ProvisioningState {
    generation: u64,
    active: bool,
    operation_in_progress: bool,
    connected: Option<oneshot::Sender<ConnectedInfo>>,
    operation_finished: Option<oneshot::Sender<()>>,
}

struct AppState {
    backend: Arc<WpaCtrlBackend>,
    status: Arc<StatusPublisher>,
    known_networks: Arc<Mutex<KnownNetworks>>,
    store: NetworkStore,
    ui_provider: Arc<dyn UiAssetProvider>,
    provisioning: Mutex<ProvisioningState>,
    operation_tasks: Mutex<JoinSet<()>>,
}

#[derive(Clone)]
pub struct ProvisioningController {
    state: Arc<AppState>,
}

pub struct ProvisioningSession {
    generation: u64,
    idle_seconds: u64,
    connected: oneshot::Receiver<ConnectedInfo>,
    state: Arc<AppState>,
}

pub struct WebServer {
    controller: ProvisioningController,
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<anyhow::Result<()>>>,
}

impl WebServer {
    pub async fn start(
        backend: Arc<WpaCtrlBackend>,
        status: Arc<StatusPublisher>,
        known_networks: Arc<Mutex<KnownNetworks>>,
        store: NetworkStore,
    ) -> anyhow::Result<Self> {
        let state = Arc::new(AppState {
            backend: backend.clone(),
            status,
            known_networks,
            store,
            ui_provider: Arc::new(EmbedFrontend::new()),
            provisioning: Mutex::new(ProvisioningState::default()),
            operation_tasks: Mutex::new(JoinSet::new()),
        });
        let app = build_router(state.clone());
        let bind_addr = backend.config().web_bind_addr()?;
        let listener = std::net::TcpListener::bind(bind_addr)
            .with_context(|| format!("failed to bind web server to {}", bind_addr))?;
        listener
            .set_nonblocking(true)
            .context("failed to configure web server listener")?;

        let (stop_tx, stop_rx) = oneshot::channel();
        tracing::info!("web server listening on {}", bind_addr);
        let task = tokio::spawn(async move {
            Server::from_tcp(listener)
                .context("failed to create web server")?
                .serve(app.into_make_service())
                .with_graceful_shutdown(async move {
                    let _ = stop_rx.await;
                })
                .await
                .context("web server failed")
        });

        Ok(Self {
            controller: ProvisioningController { state },
            stop: Some(stop_tx),
            task: Some(task),
        })
    }

    pub fn controller(&self) -> ProvisioningController {
        self.controller.clone()
    }

    pub async fn wait_for_exit(&mut self) -> anyhow::Result<()> {
        let result = {
            let task = self
                .task
                .as_mut()
                .context("web server task is not running")?;
            task.await.context("web server task failed")?
        };
        self.task.take();
        result
    }

    pub async fn stop(mut self) -> anyhow::Result<()> {
        self.controller.deactivate().await;
        {
            let mut tasks = self.controller.state.operation_tasks.lock().await;
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
        }
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = self.task.take() {
            task.await.context("web server task failed")??;
        }
        Ok(())
    }
}

impl ProvisioningController {
    pub async fn begin_session(&self, idle_seconds: u64) -> ProvisioningSession {
        let (connected_tx, connected_rx) = oneshot::channel();
        let generation = {
            let mut session = self.state.provisioning.lock().await;
            session.generation = session.generation.wrapping_add(1);
            session.active = true;
            session.operation_in_progress = false;
            session.connected = Some(connected_tx);
            session.operation_finished = None;
            session.generation
        };
        tracing::info!("provisioning session started: generation={}", generation);

        ProvisioningSession {
            generation,
            idle_seconds,
            connected: connected_rx,
            state: self.state.clone(),
        }
    }

    pub async fn deactivate(&self) {
        let mut session = self.state.provisioning.lock().await;
        session.active = false;
        session.operation_in_progress = false;
        session.connected.take();
        session.operation_finished.take();
    }
}

impl ProvisioningSession {
    pub async fn wait(mut self) -> ProvisioningExit {
        let timeout = sleep(Duration::from_secs(self.idle_seconds));
        tokio::pin!(timeout);

        tokio::select! {
            result = &mut self.connected => {
                return match result {
                    Ok(info) => ProvisioningExit::Connected(info),
                    Err(_) => ProvisioningExit::IdleTimeout,
                };
            }
            _ = &mut timeout => {}
        }

        let operation_finished = {
            let mut session = self.state.provisioning.lock().await;
            if !session.active || session.generation != self.generation {
                return ProvisioningExit::IdleTimeout;
            }
            if session.operation_in_progress {
                let (finished_tx, finished_rx) = oneshot::channel();
                session.operation_finished = Some(finished_tx);
                Some(finished_rx)
            } else {
                session.active = false;
                session.connected.take();
                None
            }
        };

        let Some(operation_finished) = operation_finished else {
            tracing::info!(
                "provisioning session idle timeout: generation={}",
                self.generation
            );
            return ProvisioningExit::IdleTimeout;
        };

        tracing::info!(
            "provisioning idle timeout deferred for active operation: generation={}",
            self.generation
        );
        tokio::select! {
            result = &mut self.connected => {
                match result {
                    Ok(info) => ProvisioningExit::Connected(info),
                    Err(_) => ProvisioningExit::IdleTimeout,
                }
            }
            _ = operation_finished => ProvisioningExit::IdleTimeout,
        }
    }
}

fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/scan", get(api_scan).post(api_refresh_scan))
        .route("/api/status", get(api_status))
        .route("/api/connect", post(api_connect))
        .route("/api/backend_kind", get(api_backend_kind))
        .route("/api/qr", get(api_qr))
        .route("/generate_204", get(handle_captive_portal))
        .fallback(get(serve_static_asset))
        .with_state(state)
}

fn provisioning_unavailable() -> Response {
    (
        StatusCode::CONFLICT,
        Json(serde_json::json!({
            "status": "unavailable",
            "message": "provisioning session is not active"
        })),
    )
        .into_response()
}

async fn api_scan(State(state): State<Arc<AppState>>) -> Response {
    let networks = state.backend.cached_networks().await;
    tracing::info!(
        "web api scan requested; returning {} cached networks",
        networks.len()
    );
    (StatusCode::OK, Json(networks)).into_response()
}

async fn api_refresh_scan(State(state): State<Arc<AppState>>) -> Response {
    let generation = {
        let mut session = state.provisioning.lock().await;
        if !session.active {
            return provisioning_unavailable();
        }
        if session.operation_in_progress {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "status": "busy",
                    "message": "another provisioning operation is already in progress"
                })),
            )
                .into_response();
        }
        session.operation_in_progress = true;
        session.generation
    };

    let result = state.backend.refresh_scan_cache_from_provisioning().await;
    let operation_finished = {
        let mut session = state.provisioning.lock().await;
        if session.active && session.generation == generation {
            session.operation_in_progress = false;
            session.operation_finished.take()
        } else {
            None
        }
    };
    if let Some(operation_finished) = operation_finished {
        let _ = operation_finished.send(());
    }

    match result {
        Ok(networks) => {
            tracing::info!(
                "web api refresh scan completed; returning {} networks",
                networks.len()
            );
            (StatusCode::OK, Json(networks)).into_response()
        }
        Err(err) => {
            tracing::warn!("web api refresh scan failed: {}", err);
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({
                    "status": "error",
                    "message": err.to_string()
                })),
            )
                .into_response()
        }
    }
}

async fn api_status(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    (StatusCode::OK, Json(state.status.snapshot().await))
}

async fn api_backend_kind() -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(serde_json::json!({ "kind": "ap_sta_concurrent_with_tdm_fallback" })),
    )
}

async fn api_qr(Query(params): Query<HashMap<String, String>>) -> impl IntoResponse {
    let Some(url) = params.get("url").filter(|value| !value.trim().is_empty()) else {
        return (StatusCode::BAD_REQUEST, "missing url").into_response();
    };

    let code = match QrCode::new(url.as_bytes()) {
        Ok(code) => code,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("failed to encode QR: {}", err),
            )
                .into_response();
        }
    };
    let image = code
        .render::<svg::Color>()
        .min_dimensions(192, 192)
        .dark_color(svg::Color("#0f1720"))
        .light_color(svg::Color("#ffffff"))
        .build();

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/svg+xml; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(boxed(Body::from(image)))
        .unwrap_or_else(|_| {
            (StatusCode::INTERNAL_SERVER_ERROR, "QR response failed").into_response()
        })
}

async fn api_connect(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<ConnectionRequest>,
) -> Response {
    tracing::info!("web api connect requested: ssid={}", payload.ssid);
    let generation = {
        let mut session = state.provisioning.lock().await;
        if !session.active {
            return provisioning_unavailable();
        }
        if session.operation_in_progress {
            tracing::warn!(
                "web api connect rejected because another attempt is running: ssid={}",
                payload.ssid
            );
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "status": "busy",
                    "message": "connection attempt already in progress"
                })),
            )
                .into_response();
        }
        session.operation_in_progress = true;
        session.generation
    };

    let state_for_task = state.clone();
    state.operation_tasks.lock().await.spawn(async move {
        tracing::info!(
            "provisioning connect task started: generation={} ssid={}",
            generation,
            payload.ssid
        );
        let result = state_for_task
            .backend
            .connect_from_provisioning(&payload)
            .await;

        match result {
            Ok(info) => {
                let current = {
                    let session = state_for_task.provisioning.lock().await;
                    session.active && session.generation == generation
                };
                if !current {
                    tracing::warn!(
                        "ignoring stale provisioning success: generation={} ssid={}",
                        generation,
                        payload.ssid
                    );
                    return;
                }

                tracing::info!(
                    "provisioning connect task succeeded: generation={} ssid={}",
                    generation,
                    payload.ssid
                );
                {
                    let mut guard = state_for_task.known_networks.lock().await;
                    guard.upsert_success(&payload);
                    if let Err(err) = state_for_task.store.save(&guard).await {
                        tracing::error!("failed to save known networks: {}", err);
                    }
                }
                retain_provisioning_ap_then_finish_session(
                    state_for_task.clone(),
                    generation,
                    info,
                )
                .await;
            }
            Err(err) => {
                tracing::warn!(
                    "provisioning connect task failed: generation={} ssid={} error={}",
                    generation,
                    payload.ssid,
                    err
                );
                let operation_finished = {
                    let mut session = state_for_task.provisioning.lock().await;
                    if session.active && session.generation == generation {
                        session.operation_in_progress = false;
                        session.operation_finished.take()
                    } else {
                        None
                    }
                };
                if let Some(operation_finished) = operation_finished {
                    let _ = operation_finished.send(());
                }
            }
        }
    });

    (
        StatusCode::OK,
        Json(ConnectAccepted {
            status: "accepted",
            message: "connection request accepted",
        }),
    )
        .into_response()
}

async fn handle_captive_portal() -> impl IntoResponse {
    redirect_to_root()
}

async fn retain_provisioning_ap_then_finish_session(
    state: Arc<AppState>,
    generation: u64,
    info: ConnectedInfo,
) {
    let retained = state.backend.provisioning_ap_retained().await;
    let seconds = state
        .backend
        .config()
        .provisioning
        .retain_ap_after_connected_seconds;
    let interface = state.backend.current_ap_interface().await;

    if retained && seconds > 0 {
        for remaining in (1..=seconds).rev() {
            let _ = state
                .status
                .set_provisioning_ap_status(ProvisioningApStatus {
                    retained: true,
                    remaining_seconds: Some(remaining),
                    interface: interface.clone(),
                    concurrent: true,
                })
                .await;
            sleep(Duration::from_secs(1)).await;
        }
        let _ = state.backend.stop_provisioning_ap().await;
    } else {
        let _ = state
            .status
            .set_provisioning_ap_status(ProvisioningApStatus {
                retained: false,
                remaining_seconds: None,
                interface,
                concurrent: false,
            })
            .await;
    }

    let sender = {
        let mut session = state.provisioning.lock().await;
        if !session.active || session.generation != generation {
            tracing::warn!(
                "ignoring stale provisioning completion: generation={}",
                generation
            );
            return;
        }
        session.active = false;
        session.operation_in_progress = false;
        session.operation_finished.take();
        session.connected.take()
    };
    if let Some(sender) = sender {
        let _ = sender.send(info);
    }
}

fn redirect_to_root() -> Response {
    Response::builder()
        .status(StatusCode::TEMPORARY_REDIRECT)
        .header(header::LOCATION, "/")
        .body(boxed(Body::empty()))
        .unwrap_or_else(|_| (StatusCode::TEMPORARY_REDIRECT, "").into_response())
}

async fn serve_static_asset(State(state): State<Arc<AppState>>, uri: Uri) -> impl IntoResponse {
    if is_captive_portal_path(uri.path()) {
        return redirect_to_root();
    }

    let mut path = uri.path().trim_start_matches('/').to_string();
    if path.is_empty() {
        path = "index.html".to_string();
    }

    match state.ui_provider.get_asset(&path).await {
        Ok((data, mime)) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime)
            .body(boxed(Body::from(data)))
            .unwrap_or_else(|_| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to build response",
                )
                    .into_response()
            }),
        Err(err) => {
            tracing::warn!("asset not found {}: {}", path, err);
            (StatusCode::NOT_FOUND, "Not Found").into_response()
        }
    }
}

fn is_captive_portal_path(path: &str) -> bool {
    matches!(
        path,
        "/generate_204"
            | "/gen_204"
            | "/hotspot-detect.html"
            | "/library/test/success.html"
            | "/connecttest.txt"
            | "/ncsi.txt"
            | "/redirect"
            | "/success.txt"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inactive_response_is_conflict() {
        assert_eq!(provisioning_unavailable().status(), StatusCode::CONFLICT);
    }

    #[test]
    fn connected_exit_carries_connection_info() {
        let exit = ProvisioningExit::Connected(ConnectedInfo {
            ssid: "test".to_string(),
            ip: Some("192.168.1.2".to_string()),
        });
        match exit {
            ProvisioningExit::Connected(info) => assert_eq!(info.ssid, "test"),
            ProvisioningExit::IdleTimeout => panic!("unexpected idle timeout"),
        }
    }
}
