use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::header::{
    AUTHORIZATION, CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_TYPE,
    X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use veil_core::{
    DeckInputEvent, InputInjector, IslandCommand, IslandEvent, MediaKeyKind, ShelfItem,
};
use serde::{Deserialize, Serialize};
use tokio::fs::File;
use tokio::sync::{mpsc, watch};
use tokio_util::io::ReaderStream;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::trace::TraceLayer;
use tracing::{debug, trace, warn};

use crate::html::DECK_INDEX_HTML;
use crate::security::{build_content_disposition, constant_time_eq, is_allowed_lan_ip};

const MAX_HTTP_BODY_BYTES: usize = 64 * 1024;
const HEADER_X_DECK_TOKEN: HeaderName = HeaderName::from_static("x-deck-token");

#[derive(Clone)]
pub(crate) struct AppState {
    pub token: Arc<String>,
    pub injector: Arc<dyn InputInjector>,
    pub event_tx: mpsc::Sender<IslandEvent>,
    pub command_tx: mpsc::Sender<IslandCommand>,
    pub shelf_rx: watch::Receiver<Vec<ShelfItem>>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct TokenQuery {
    token: Option<String>,
}

#[derive(Debug, Serialize)]
struct PublicShelfItem {
    id: u64,
    file_name: String,
    size_bytes: u64,
    is_dir: bool,
}

pub(crate) fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index_handler))
        .route("/ws", get(ws_handler))
        .route("/api/shelf", get(shelf_list_handler))
        .route("/api/shelf/{id}/download", get(shelf_download_handler))
        .with_state(state)
        .layer(RequestBodyLimitLayer::new(MAX_HTTP_BODY_BYTES))
        .layer(TraceLayer::new_for_http())
}

fn check_access(
    peer: SocketAddr,
    headers: &HeaderMap,
    query: &TokenQuery,
    expected_token: &str,
) -> Result<(), StatusCode> {
    if !is_allowed_lan_ip(peer.ip()) {
        warn!(peer_ip = %peer.ip(), "rejected non-RFC1918 remote IP");
        return Err(StatusCode::FORBIDDEN);
    }

    let provided = extract_token(headers, query).ok_or(StatusCode::UNAUTHORIZED)?;
    if !constant_time_eq(expected_token.as_bytes(), provided.as_bytes()) {
        warn!(peer_ip = %peer.ip(), "rejected invalid Deck session token");
        return Err(StatusCode::UNAUTHORIZED);
    }

    Ok(())
}

fn extract_token<'a>(headers: &'a HeaderMap, query: &'a TokenQuery) -> Option<&'a str> {
    if let Some(token) = query.token.as_deref() {
        if !token.is_empty() {
            return Some(token);
        }
    }

    if let Some(header_token) = headers
        .get(&HEADER_X_DECK_TOKEN)
        .and_then(|val| val.to_str().ok())
    {
        if !header_token.is_empty() {
            return Some(header_token);
        }
    }

    if let Some(auth_val) = headers
        .get(AUTHORIZATION)
        .and_then(|val| val.to_str().ok())
    {
        if let Some(bearer) = auth_val.strip_prefix("Bearer ") {
            if !bearer.is_empty() {
                return Some(bearer);
            }
        }
    }

    None
}

async fn index_handler(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<TokenQuery>,
) -> Result<Response, StatusCode> {
    check_access(peer, &headers, &query, state.token.as_str())?;
    let mut resp = Html(DECK_INDEX_HTML).into_response();
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

async fn ws_handler(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<TokenQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, StatusCode> {
    check_access(peer, &headers, &query, state.token.as_str())?;
    let peer_label = peer.ip().to_string();
    Ok(ws.on_upgrade(move |socket| handle_ws_socket(socket, peer_label, state)))
}

async fn handle_ws_socket(mut socket: WebSocket, peer_label: String, state: AppState) {
    debug!(peer = %peer_label, "PC Deck WebSocket client connected");
    let _ = state
        .event_tx
        .send(IslandEvent::DeckClientConnected(peer_label.clone()))
        .await;

    while let Some(msg_res) = socket.recv().await {
        let msg = match msg_res {
            Ok(msg) => msg,
            Err(err) => {
                trace!(peer = %peer_label, error = %err, "PC Deck WebSocket receive closed");
                break;
            }
        };

        let payload = match msg {
            Message::Text(text) => text.as_bytes().to_vec(),
            Message::Binary(bytes) => bytes.to_vec(),
            Message::Close(_) => break,
            Message::Ping(_) | Message::Pong(_) => continue,
        };

        let event: DeckInputEvent = match serde_json::from_slice(&payload) {
            Ok(ev) => ev,
            Err(err) => {
                trace!(peer = %peer_label, error = %err, "ignoring malformed DeckInputEvent JSON");
                continue;
            }
        };

        dispatch_deck_input(&state, event);
    }

    let _ = state
        .event_tx
        .send(IslandEvent::DeckClientDisconnected(peer_label.clone()))
        .await;
    debug!(peer = %peer_label, "PC Deck WebSocket client disconnected");
}

fn dispatch_deck_input(state: &AppState, event: DeckInputEvent) {
    match event {
        DeckInputEvent::MediaKey(MediaKeyKind::PlayPause) => {
            if let Err(err) = state.command_tx.try_send(IslandCommand::MediaPlayPause) {
                warn!(error = %err, "failed to forward MediaPlayPause command");
            }
        }
        DeckInputEvent::MediaKey(MediaKeyKind::Next) => {
            if let Err(err) = state.command_tx.try_send(IslandCommand::MediaNext) {
                warn!(error = %err, "failed to forward MediaNext command");
            }
        }
        DeckInputEvent::MediaKey(MediaKeyKind::Previous) => {
            if let Err(err) = state.command_tx.try_send(IslandCommand::MediaPrevious) {
                warn!(error = %err, "failed to forward MediaPrevious command");
            }
        }
        other => {
            if let Err(err) = state.injector.inject(other) {
                warn!(?other, error = %err, "InputInjector failed to inject Deck event");
            }
        }
    }
}

async fn shelf_list_handler(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<TokenQuery>,
) -> Result<Json<Vec<PublicShelfItem>>, StatusCode> {
    check_access(peer, &headers, &query, state.token.as_str())?;
    let snapshot: Vec<PublicShelfItem> = state
        .shelf_rx
        .borrow()
        .iter()
        .map(|item| PublicShelfItem {
            id: item.id,
            file_name: item.file_name.clone(),
            size_bytes: item.size_bytes,
            is_dir: item.is_dir,
        })
        .collect();
    Ok(Json(snapshot))
}

async fn shelf_download_handler(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    State(state): State<AppState>,
    Path(id): Path<u64>,
    headers: HeaderMap,
    Query(query): Query<TokenQuery>,
) -> Result<Response, StatusCode> {
    check_access(peer, &headers, &query, state.token.as_str())?;

    let maybe_item = state
        .shelf_rx
        .borrow()
        .iter()
        .find(|item| item.id == id)
        .cloned();
    let Some(item) = maybe_item else {
        return Err(StatusCode::NOT_FOUND);
    };

    if item.is_dir {
        return Err(StatusCode::BAD_REQUEST);
    }

    let file = File::open(&item.path).await.map_err(|err| {
        warn!(path = %item.path.display(), error = %err, "failed to open shelf file for streaming");
        StatusCode::NOT_FOUND
    })?;

    let content_length = file.metadata().await.ok().map(|meta| meta.len());
    let stream = ReaderStream::new(file);
    let body = Body::from_stream(stream);

    let disposition_str = build_content_disposition(&item.file_name);
    let disposition_val =
        HeaderValue::from_str(&disposition_str).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let mut response = Response::new(body);
    let resp_headers = response.headers_mut();
    resp_headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    resp_headers.insert(CONTENT_DISPOSITION, disposition_val);
    resp_headers.insert(
        X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp_headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));

    if let Some(len) = content_length {
        if let Ok(len_val) = HeaderValue::from_str(&len.to_string()) {
            resp_headers.insert(CONTENT_LENGTH, len_val);
        }
    }

    Ok(response)
}
