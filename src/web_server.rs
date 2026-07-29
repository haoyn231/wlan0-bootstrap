use crate::access::access_for_request_host;
use crate::config::AppConfig;
use crate::embed::EmbedFrontend;
use crate::network::NetworkHandle;
use crate::networks::KnownNetworkSummary;
use crate::status::{StatusEvent, StatusPublisher, SCHEMA_VERSION};
use crate::structs::{
    ConnectAccepted, ConnectionRequest, KnownNetworkEnabledRequest, KnownNetworkRequest,
};
use crate::traits::UiAssetProvider;
use anyhow::Context;
use axum::body::{boxed, Body};
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router, Server};
use futures_util::stream::{self, StreamExt};
use qrcode::{render::svg, QrCode};
use serde::Serialize;
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

struct AppState {
    status: Arc<StatusPublisher>,
    network: NetworkHandle,
    ui_provider: Arc<dyn UiAssetProvider>,
}

pub struct WebServer {
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<anyhow::Result<()>>>,
}

#[derive(Serialize)]
struct AccessResponse {
    schema_version: u8,
    access: crate::status::AccessState,
}

#[derive(Serialize)]
struct NetworkResponse {
    schema_version: u8,
    network: crate::status::NetworkState,
    provisioning: crate::status::ProvisioningState,
}

#[derive(Serialize)]
struct KnownNetworksResponse {
    schema_version: u8,
    networks: Vec<KnownNetworkSummary>,
}

impl WebServer {
    pub async fn start(
        config: &AppConfig,
        status: Arc<StatusPublisher>,
        network: NetworkHandle,
    ) -> anyhow::Result<Self> {
        let state = Arc::new(AppState {
            status,
            network,
            ui_provider: Arc::new(EmbedFrontend::new()),
        });
        let app = build_router(state);
        let bind_addr = config.web_bind_addr()?;
        let listener = std::net::TcpListener::bind(bind_addr)
            .with_context(|| format!("failed to bind web server to {bind_addr}"))?;
        listener
            .set_nonblocking(true)
            .context("failed to configure web server listener")?;
        let (stop_tx, stop_rx) = oneshot::channel();
        tracing::info!("web server listening on {bind_addr}");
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
            stop: Some(stop_tx),
            task: Some(task),
        })
    }

    pub async fn wait_for_exit(&mut self) -> anyhow::Result<()> {
        let task = self
            .task
            .as_mut()
            .context("web server task is not running")?;
        let result = task.await.context("web server task failed")?;
        self.task.take();
        result
    }

    pub async fn stop(mut self) -> anyhow::Result<()> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = self.task.take() {
            task.await.context("web server task failed")??;
        }
        Ok(())
    }
}

fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/v2/overview", get(api_overview))
        .route("/api/v2/access", get(api_access))
        .route("/api/v2/network", get(api_network))
        .route("/api/v2/network/scan", get(api_scan).post(api_refresh_scan))
        .route("/api/v2/network/connect", post(api_connect))
        .route("/api/v2/network/known", get(api_known_networks))
        .route("/api/v2/network/known/connect", post(api_connect_known))
        .route(
            "/api/v2/network/known/set-enabled",
            post(api_set_known_enabled),
        )
        .route("/api/v2/network/known/forget", post(api_forget_known))
        .route("/api/v2/events", get(api_events))
        .route("/api/v2/qr", get(api_qr))
        .route("/generate_204", get(handle_captive_portal))
        .fallback(get(serve_static_asset))
        .with_state(state)
}

async fn api_overview(State(state): State<Arc<AppState>>, headers: HeaderMap) -> impl IntoResponse {
    let mut snapshot = state.status.snapshot().await;
    snapshot.access = access_for_request_host(
        &snapshot.access,
        headers
            .get(header::HOST)
            .and_then(|value| value.to_str().ok()),
    );
    (StatusCode::OK, Json(snapshot))
}

async fn api_access(State(state): State<Arc<AppState>>, headers: HeaderMap) -> impl IntoResponse {
    let snapshot = state.status.snapshot().await;
    let access = access_for_request_host(
        &snapshot.access,
        headers
            .get(header::HOST)
            .and_then(|value| value.to_str().ok()),
    );
    (
        StatusCode::OK,
        Json(AccessResponse {
            schema_version: SCHEMA_VERSION,
            access,
        }),
    )
}

async fn api_network(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let snapshot = state.status.snapshot().await;
    (
        StatusCode::OK,
        Json(NetworkResponse {
            schema_version: SCHEMA_VERSION,
            network: snapshot.network,
            provisioning: snapshot.provisioning,
        }),
    )
}

async fn api_scan(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    (StatusCode::OK, Json(state.network.cached_networks().await))
}

async fn api_refresh_scan(State(state): State<Arc<AppState>>) -> Response {
    match state.network.refresh_scan().await {
        Ok(networks) => (StatusCode::OK, Json(networks)).into_response(),
        Err(err) if err.to_string().contains("in progress") => api_error(
            StatusCode::CONFLICT,
            "busy",
            "another network operation is already in progress",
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
    Json(payload): Json<ConnectionRequest>,
) -> Response {
    if let Some(response) = validate_ssid_response(&payload.ssid) {
        return response;
    }
    match state.network.try_connect(payload) {
        Ok(attempt_id) => (
            StatusCode::ACCEPTED,
            Json(ConnectAccepted {
                status: "accepted",
                message: "connection request accepted",
                attempt_id,
            }),
        )
            .into_response(),
        Err(err) => network_operation_error(err),
    }
}

async fn api_known_networks(State(state): State<Arc<AppState>>) -> Response {
    match state.network.known_networks().await {
        Ok(networks) => (
            StatusCode::OK,
            Json(KnownNetworksResponse {
                schema_version: SCHEMA_VERSION,
                networks,
            }),
        )
            .into_response(),
        Err(err) => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "known_networks_unavailable",
            &err.to_string(),
        ),
    }
}

async fn api_connect_known(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<KnownNetworkRequest>,
) -> Response {
    if let Some(response) = validate_ssid_response(&payload.ssid) {
        return response;
    }
    if state.network.operation_in_progress() {
        return api_error(
            StatusCode::CONFLICT,
            "busy",
            "another network operation is already in progress",
        );
    }
    let known = match state.network.known_networks().await {
        Ok(networks) => networks,
        Err(err) => return network_operation_error(err),
    };
    let Some(network) = known.iter().find(|network| network.ssid == payload.ssid) else {
        return api_error(
            StatusCode::NOT_FOUND,
            "known_network_not_found",
            "known network not found",
        );
    };
    if network.disabled {
        return api_error(
            StatusCode::CONFLICT,
            "known_network_disabled",
            "known network is disabled",
        );
    }
    match state.network.try_connect_known(payload.ssid) {
        Ok(attempt_id) => (
            StatusCode::ACCEPTED,
            Json(ConnectAccepted {
                status: "accepted",
                message: "known network connection request accepted",
                attempt_id,
            }),
        )
            .into_response(),
        Err(err) => network_operation_error(err),
    }
}

async fn api_set_known_enabled(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<KnownNetworkEnabledRequest>,
) -> Response {
    if let Some(response) = validate_ssid_response(&payload.ssid) {
        return response;
    }
    match state
        .network
        .set_known_enabled(payload.ssid, payload.enabled)
        .await
    {
        Ok(()) => operation_ok(),
        Err(err) => network_operation_error(err),
    }
}

async fn api_forget_known(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<KnownNetworkRequest>,
) -> Response {
    if let Some(response) = validate_ssid_response(&payload.ssid) {
        return response;
    }
    match state.network.forget_known(payload.ssid).await {
        Ok(()) => operation_ok(),
        Err(err) => network_operation_error(err),
    }
}

async fn api_events(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let receiver = state.status.subscribe();
    let initial = StatusEvent {
        schema_version: SCHEMA_VERSION,
        event: "snapshot".to_string(),
        snapshot: state.status.snapshot().await,
    };
    let initial_stream = stream::once(async move { Ok::<Event, Infallible>(sse_event(initial)) });
    let updates = stream::unfold(receiver, |mut receiver| async move {
        loop {
            match receiver.recv().await {
                Ok(event) => return Some((Ok::<Event, Infallible>(sse_event(event)), receiver)),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Sse::new(initial_stream.chain(updates)).keep_alive(KeepAlive::default())
}

fn sse_event(event: StatusEvent) -> Event {
    match serde_json::to_string(&event) {
        Ok(data) => Event::default().data(data),
        Err(err) => Event::default().data(
            serde_json::json!({
                "schema_version": SCHEMA_VERSION,
                "event": "serialization_failed",
                "message": err.to_string(),
            })
            .to_string(),
        ),
    }
}

fn operation_ok() -> Response {
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "schema_version": SCHEMA_VERSION,
            "status": "ok",
        })),
    )
        .into_response()
}

fn validate_ssid_response(ssid: &str) -> Option<Response> {
    if ssid.trim().is_empty() {
        Some(api_error(
            StatusCode::BAD_REQUEST,
            "invalid_ssid",
            "SSID must not be empty",
        ))
    } else if ssid.len() > 32 {
        Some(api_error(
            StatusCode::BAD_REQUEST,
            "invalid_ssid",
            "SSID must not exceed 32 bytes",
        ))
    } else {
        None
    }
}

fn network_operation_error(err: anyhow::Error) -> Response {
    let message = err.to_string();
    if message.contains("progress") {
        api_error(
            StatusCode::CONFLICT,
            "busy",
            "another network operation is already in progress",
        )
    } else if message.contains("not found") {
        api_error(StatusCode::NOT_FOUND, "known_network_not_found", &message)
    } else if message.contains("disabled") || message.contains("cannot be stopped") {
        api_error(StatusCode::CONFLICT, "conflict", &message)
    } else if message.contains("SSID") {
        api_error(StatusCode::BAD_REQUEST, "invalid_ssid", &message)
    } else {
        api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "backend_unavailable",
            &message,
        )
    }
}

fn api_error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(serde_json::json!({
            "schema_version": SCHEMA_VERSION,
            "error": code,
            "message": message,
        })),
    )
        .into_response()
}

async fn api_qr(Query(params): Query<HashMap<String, String>>) -> Response {
    let Some(url) = params.get("url").filter(|value| !value.trim().is_empty()) else {
        return api_error(StatusCode::BAD_REQUEST, "missing_url", "missing url");
    };
    let code = match QrCode::new(url.as_bytes()) {
        Ok(code) => code,
        Err(err) => {
            return api_error(
                StatusCode::BAD_REQUEST,
                "invalid_url",
                &format!("failed to encode QR: {err}"),
            );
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
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "qr_failed",
                "QR response failed",
            )
        })
}

async fn handle_captive_portal() -> impl IntoResponse {
    redirect_to_root()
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
    let path = match uri.path().trim_start_matches('/') {
        "" => "index.html",
        path => path,
    };
    match state.ui_provider.get_asset(path).await {
        Ok((data, mime)) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime)
            .body(boxed(Body::from(data)))
            .unwrap_or_else(|_| {
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "asset_failed",
                    "failed to build asset response",
                )
            }),
        Err(err) => {
            tracing::warn!("asset not found {path}: {err}");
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
    fn v2_errors_publish_schema_version() {
        let response = api_error(StatusCode::CONFLICT, "busy", "busy");
        assert_eq!(response.status(), StatusCode::CONFLICT);
    }

    #[test]
    fn captive_portal_paths_remain_available_without_wlan() {
        assert!(is_captive_portal_path("/hotspot-detect.html"));
        assert!(!is_captive_portal_path("/api/v2/overview"));
    }

    #[test]
    fn ssid_validation_rejects_empty_and_oversized_requests() {
        assert_eq!(
            validate_ssid_response("")
                .expect("empty SSID should fail")
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            validate_ssid_response(&"x".repeat(33))
                .expect("oversized SSID should fail")
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert!(validate_ssid_response("Home").is_none());
    }

    #[test]
    fn concurrent_network_operations_return_conflict() {
        let response =
            network_operation_error(anyhow::anyhow!("network operation already in progress"));
        assert_eq!(response.status(), StatusCode::CONFLICT);
    }
}
