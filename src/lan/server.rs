use std::{collections::HashMap, convert::Infallible, path::{Path as FsPath, PathBuf}, time::Duration};

use axum::{
    body::Body,
    extract::{Path, Query, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{Response, sse::{Event, KeepAlive, Sse}},
    routing::{get, post},
    Json, Router,
};
use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use rusqlite::params;
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;
use tokio_stream::wrappers::BroadcastStream;
use tower_http::cors::CorsLayer;

use super::truck_feed::{self, TruckState};
use crate::{
    db::{self, DbPool},
    models::{
        ActiveTruck, AppWeekday, ContentItem, ContentType, DeviceIdentity, DeviceRole, Orientation, PairingRequest,
        MarqueeSettings, Playlist, PlaylistItem, Screen, ScreenResolution, SyncAck, SyncAsset, SyncManifest,
        TransitionEffect, TruckScreenAlert,
    },
};

#[derive(Debug, serde::Serialize, serde::Deserialize, Clone)]
pub struct SyncPayload {
    pub screen: Option<Screen>,
    pub content_items: Vec<ContentItem>,
    pub playlists: Vec<Playlist>,
    pub schedule_slots: Vec<crate::models::ScheduleSlot>,
    pub marquee: MarqueeSettings,
}

#[derive(Clone)]
pub struct SyncEventBus(pub broadcast::Sender<i64>);

#[derive(Clone)]
pub struct TruckAlertBus(pub broadcast::Sender<TruckScreenAlert>);

#[derive(Clone)]
pub(super) struct AppState {
    pub(super) pool: DbPool,
    pub(super) config_dir: PathBuf,
    pub(super) media_dir: PathBuf,
    pub(super) identity: DeviceIdentity,
    pub(super) events: SyncEventBus,
    pub(super) truck_alerts: TruckAlertBus,
}

#[derive(Debug, serde::Deserialize)]
struct PairingRequestInput {
    device_id: String,
    device_name: String,
    player_kind: String,
    screen_id: Option<String>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct HeartbeatInput {
    device_id: String,
    device_name: String,
    player_kind: String,
    current_revision: i64,
}

#[derive(Debug, serde::Deserialize, Default)]
struct TokenQuery {
    token: Option<String>,
}

pub async fn start_controller_server(
    pool: DbPool,
    app_data_dir: String,
    mut identity: DeviceIdentity,
    events: SyncEventBus,
    truck_alerts: TruckAlertBus,
) -> anyhow::Result<u16> {
    let port = std::env::var("CLARIX_PORT")
        .ok()
        .or_else(|| std::env::var("SIGNALOS_PORT").ok())
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(identity.service_port);
    let listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{port}"))
        .await
        .map_err(|error| anyhow::anyhow!(
            "Controller port {port} is unavailable. Close the conflicting application or configure CLARIX_PORT: {error}"
        ))?;
    identity.service_port = port;
    if let Ok(conn) = pool.get() {
        let _ = conn.execute(
            "UPDATE device_settings SET service_port = ?1 WHERE singleton = 1",
            params![port],
        );
    }

    let config_dir = PathBuf::from(app_data_dir);
    let media_dir = config_dir.join("media");
    tokio::fs::create_dir_all(&media_dir).await?;
    let state = AppState { pool, config_dir, media_dir, identity, events, truck_alerts };

    let router = build_router(state);

    tracing::info!("Clarix controller listening on fixed port {port}");
    tokio::spawn(async move {
        if let Err(error) = axum::serve(listener, router).await {
            tracing::error!("Controller server stopped: {error}");
        }
    });
    Ok(port)
}

/// Health, version and pairing are open so that a new device can find the
/// controller and ask to join. Everything that returns site data needs the
/// token of an approved device (`Authorization: Bearer` or `?token=`).
pub(super) fn build_router(state: AppState) -> Router {
    let site_data = Router::new()
        .route("/api/screens", get(read_screens))
        .route("/api/playlists", get(read_playlists))
        .route("/api/content", get(read_content))
        .route("/api/schedule", get(read_schedule))
        .route("/api/marquee", get(read_marquee))
        .route("/api/trucks", get(read_active_trucks))
        .route("/api/trucks/dispatch-summary", get(read_truck_dispatch_summary))
        .route("/api/production/dashboards", get(read_production_dashboards))
        .route("/api/production/dashboards/{id}", get(read_production_dashboard))
        .route("/api/production/datasets/{id}", get(read_production_dataset))
        .route("/media/{filename}", get(legacy_media))
        .route("/presentation/{filename}", get(presentation_viewer))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_device_token));

    Router::new()
        .route("/v1/health", get(health))
        .route("/status", get(health))
        .route("/v1/pairing/requests", post(create_pairing_request))
        .route("/v1/pairing/requests/{id}", get(get_pairing_request))
        .route("/v1/players/heartbeat", post(player_heartbeat))
        .route("/v1/sync/manifest", get(sync_manifest))
        .route("/v1/assets/{sha256}", get(asset))
        .route("/v1/sync/ack", post(sync_ack))
        .route("/v1/events", get(stream_events))
        .route("/v1/truck-alerts", get(stream_truck_alerts))
        .route("/v1/trucks/state", get(read_truck_state))
        .route("/api/info", get(app_info))
        // The page itself holds no data; it pairs like any other player.
        .route("/player", get(player_page))
        .merge(site_data)
        .layer(CorsLayer::permissive())
        // Added after the CORS layer, so it does not apply to the phone page.
        .merge(super::phone::routes())
        .with_state(state)
}

async fn require_device_token(
    State(state): State<AppState>,
    Query(query): Query<TokenQuery>,
    request: Request,
    next: Next,
) -> Result<Response, (StatusCode, String)> {
    authenticate(&state.pool, request.headers(), query.token.as_deref())?;
    Ok(next.run(request).await)
}

// CORS is permissive so the TV receiver and browsers on the LAN can call the
// controller; access to data is controlled by the device token, not the origin.

async fn player_page() -> impl axum::response::IntoResponse {
    (
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        axum::response::Html(include_str!("player.html")),
    )
}

async fn health(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "status": "online",
        "app": "Clarix (egui native)",
        "device_id": state.identity.device_id,
        "display_name": state.identity.display_name,
        "role": state.identity.role,
        "protocol_version": state.identity.protocol_version,
        "port": state.identity.service_port,
        "revision": current_revision(&state.pool).unwrap_or(0),
    }))
}

async fn app_info(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "app": "MG Enterprise / Clarix",
        "version": env!("CARGO_PKG_VERSION"),
        "protocol_version": state.identity.protocol_version,
    }))
}

async fn create_pairing_request(
    State(state): State<AppState>,
    Json(input): Json<PairingRequestInput>,
) -> Result<(StatusCode, Json<PairingRequest>), (StatusCode, String)> {
    let now = Utc::now();
    let id = uuid::Uuid::new_v4().to_string();
    let code = uuid::Uuid::new_v4().simple().to_string()[..6].to_uppercase();
    let expires_at = now + chrono::Duration::minutes(15);
    let request = PairingRequest {
        id: id.clone(),
        code: code.clone(),
        device_id: input.device_id,
        device_name: input.device_name,
        player_kind: input.player_kind,
        screen_id: input.screen_id,
        status: "pending".to_string(),
        token: None,
        controller_id: Some(state.identity.device_id.clone()),
        created_at: now.to_rfc3339(),
        expires_at: expires_at.to_rfc3339(),
    };
    let pool = state.pool.clone();
    let value = request.clone();
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let conn = pool.get()?;
        conn.execute(
            "INSERT OR REPLACE INTO pairing_requests
             (id, code, device_id, device_name, player_kind, screen_id, status, token, controller_id, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![value.id, value.code, value.device_id, value.device_name, value.player_kind,
                    value.screen_id, value.status, value.token, value.controller_id, value.created_at, value.expires_at],
        )?;
        Ok(())
    }).await.map_err(internal_error)?.map_err(internal_error)?;
    Ok((StatusCode::CREATED, Json(request)))
}

async fn get_pairing_request(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<PairingRequest>, (StatusCode, String)> {
    let pool = state.pool.clone();
    let request = tokio::task::spawn_blocking(move || query_pairing_request(&pool, &id))
        .await.map_err(internal_error)?.map_err(internal_error)?;
    request.map(Json).ok_or((StatusCode::NOT_FOUND, "Pairing request not found".to_string()))
}

async fn player_heartbeat(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<HeartbeatInput>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let pairing = authenticate(&state.pool, &headers, None)?;
    let screen_id = pairing.screen_id.ok_or((StatusCode::CONFLICT, "Player is not assigned to a screen".to_string()))?;
    if pairing.device_id != input.device_id {
        return Err((StatusCode::UNAUTHORIZED, "Token does not belong to this device".to_string()));
    }
    let now = Utc::now().to_rfc3339();
    let pool = state.pool.clone();
    let device_id = input.device_id;
    let name = input.device_name;
    let kind = input.player_kind;
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let conn = pool.get()?;
        conn.execute(
            "INSERT INTO player_heartbeats (device_id, screen_id, device_name, player_kind, current_revision, last_seen)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(device_id) DO UPDATE SET screen_id=excluded.screen_id, device_name=excluded.device_name,
             player_kind=excluded.player_kind, current_revision=excluded.current_revision, last_seen=excluded.last_seen",
            params![device_id, screen_id, name, kind, input.current_revision, now],
        )?;
        conn.execute(
            "UPDATE screens SET device_id = ?1, pairing_status = 'paired', last_seen = ?2,
             last_sync_revision = ?3 WHERE id = ?4",
            params![pairing.device_id, now, input.current_revision, screen_id],
        )?;
        Ok(())
    }).await.map_err(internal_error)?.map_err(internal_error)?;
    Ok(Json(serde_json::json!({ "revision": current_revision(&state.pool).unwrap_or(0) })))
}

async fn sync_manifest(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<SyncManifest>, (StatusCode, String)> {
    let pairing = authenticate(&state.pool, &headers, None)?;
    let screen_id = pairing.screen_id.ok_or((StatusCode::CONFLICT, "Player is not assigned to a screen".to_string()))?;
    let pool = state.pool.clone();
    let manifest = tokio::task::spawn_blocking(move || build_manifest(&pool, &screen_id))
        .await
        .map_err(internal_error)?
        .map_err(internal_error)?;
    Ok(Json(manifest))
}

async fn asset(
    State(state): State<AppState>,
    Path(sha256): Path<String>,
    Query(query): Query<TokenQuery>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, String)> {
    authenticate(&state.pool, &headers, query.token.as_deref())?;
    let pool = state.pool.clone();
    let file_path = tokio::task::spawn_blocking(move || -> anyhow::Result<Option<String>> {
        let conn = pool.get()?;
        let mut stmt = conn.prepare("SELECT file_path FROM asset_checksums WHERE sha256 = ?1")?;
        let mut rows = stmt.query(params![sha256])?;
        Ok(rows.next()?.map(|row| row.get(0)).transpose()?)
    }).await.map_err(internal_error)?.map_err(internal_error)?;
    let path = file_path.ok_or((StatusCode::NOT_FOUND, "Asset not found".to_string()))?;
    let bytes = tokio::fs::read(&path).await.map_err(internal_error)?;
    Ok(Response::builder()
        .header("Content-Type", media_content_type(&path))
        .body(Body::from(bytes))
        .map_err(internal_error)?)
}

async fn sync_ack(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(ack): Json<SyncAck>,
) -> Result<StatusCode, (StatusCode, String)> {
    let pairing = authenticate(&state.pool, &headers, None)?;
    if let Some(screen_id) = pairing.screen_id {
        let pool = state.pool.clone();
        tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
            let conn = pool.get()?;
            conn.execute(
                "UPDATE screens SET last_sync_revision = ?1, last_seen = ?2, force_sync = 0 WHERE id = ?3",
                params![ack.revision, Utc::now().to_rfc3339(), screen_id],
            )?;
            Ok(())
        }).await.map_err(internal_error)?.map_err(internal_error)?;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn stream_events(
    State(state): State<AppState>,
    Query(query): Query<TokenQuery>,
    headers: HeaderMap,
) -> Result<Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>>, (StatusCode, String)> {
    authenticate(&state.pool, &headers, query.token.as_deref())?;
    let stream = BroadcastStream::new(state.events.0.subscribe()).filter_map(|message| async move {
        match message {
            Ok(revision) => Some(Ok(Event::default().event("revision").data(revision.to_string()))),
            Err(_) => None,
        }
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

async fn stream_truck_alerts(
    State(state): State<AppState>,
    Query(query): Query<TokenQuery>,
    headers: HeaderMap,
) -> Result<Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>>, (StatusCode, String)> {
    authenticate(&state.pool, &headers, query.token.as_deref())?;
    let stream = BroadcastStream::new(state.truck_alerts.0.subscribe()).filter_map(|message| async move {
        match message {
            Ok(alert) => {
                let payload = serde_json::to_string(&alert).unwrap_or_else(|_| "{}".to_string());
                Some(Ok(Event::default().event("truck-alert").data(payload)))
            }
            Err(_) => None,
        }
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

async fn read_screens(State(state): State<AppState>) -> Result<Json<Vec<Screen>>, (StatusCode, String)> {
    let pool = state.pool.clone();
    let screens = tokio::task::spawn_blocking(move || crate::backend::screens::get_screens(&pool))
        .await
        .map_err(internal_error)?
        .map_err(internal_error)?;
    Ok(Json(screens))
}

async fn read_playlists(State(state): State<AppState>) -> Result<Json<Vec<Playlist>>, (StatusCode, String)> {
    let pool = state.pool.clone();
    let data = tokio::task::spawn_blocking(move || crate::backend::playlists::get_playlists(&pool))
        .await
        .map_err(internal_error)?
        .map_err(internal_error)?;
    Ok(Json(data))
}

async fn read_content(State(state): State<AppState>) -> Result<Json<Vec<ContentItem>>, (StatusCode, String)> {
    let pool = state.pool.clone();
    let data = tokio::task::spawn_blocking(move || crate::backend::content::get_content_items(&pool))
        .await
        .map_err(internal_error)?
        .map_err(internal_error)?;
    Ok(Json(data))
}

async fn read_schedule(State(state): State<AppState>) -> Result<Json<Vec<crate::models::ScheduleSlot>>, (StatusCode, String)> {
    let pool = state.pool.clone();
    let data = tokio::task::spawn_blocking(move || crate::backend::schedule::get_schedule(&pool))
        .await
        .map_err(internal_error)?
        .map_err(internal_error)?;
    Ok(Json(data))
}

async fn read_marquee(State(state): State<AppState>) -> Result<Json<MarqueeSettings>, (StatusCode, String)> {
    let pool = state.pool.clone();
    let data = tokio::task::spawn_blocking(move || crate::backend::app_config::get_marquee_settings_pool(&pool))
        .await
        .map_err(internal_error)?
        .map_err(internal_error)?;
    Ok(Json(data))
}

async fn read_active_trucks(State(state): State<AppState>) -> Result<Json<Vec<ActiveTruck>>, (StatusCode, String)> {
    let pool = state.pool.clone();
    let data = tokio::task::spawn_blocking(move || crate::backend::trucks::get_active_trucks(&pool))
        .await
        .map_err(internal_error)?
        .map_err(internal_error)?;
    Ok(Json(data))
}

/// Queue and gate settings for paired players.
async fn read_truck_state(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<TruckState>, (StatusCode, String)> {
    authenticate(&state.pool, &headers, None)?;
    let data = tokio::task::spawn_blocking(move || -> Result<TruckState, String> {
        Ok(TruckState {
            trucks: crate::backend::trucks::get_active_trucks(&state.pool)?,
            gates: crate::state::load_gate_store(&state.config_dir),
        })
    })
    .await
    .map_err(internal_error)?
    .map_err(internal_error)?;
    Ok(Json(data))
}

async fn read_truck_dispatch_summary(
    State(state): State<AppState>,
) -> Result<Json<crate::models::TruckDispatchSummary>, (StatusCode, String)> {
    let pool = state.pool.clone();
    let summary = tokio::task::spawn_blocking(move || crate::backend::trucks::query_truck_dispatch_summary(&pool))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(summary))
}

async fn read_production_dashboards(
    State(state): State<AppState>,
) -> Result<Json<Vec<crate::models::ProductionDashboard>>, (StatusCode, String)> {
    let pool = state.pool.clone();
    let data = tokio::task::spawn_blocking(move || crate::backend::production::query_dashboards(&pool))
        .await
        .map_err(internal_error)?
        .map_err(internal_error)?;
    Ok(Json(data))
}

async fn read_production_dashboard(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<crate::models::ProductionDashboardBundle>, (StatusCode, String)> {
    let pool = state.pool.clone();
    let data = tokio::task::spawn_blocking(move || crate::backend::production::query_dashboard_bundle(&pool, &id))
        .await
        .map_err(internal_error)?
        .map_err(internal_error)?;
    data.map(Json)
        .ok_or((StatusCode::NOT_FOUND, "Production dashboard not found".to_string()))
}

async fn read_production_dataset(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<crate::models::ProductionDataset>, (StatusCode, String)> {
    let pool = state.pool.clone();
    let data = tokio::task::spawn_blocking(move || crate::backend::production::query_dataset(&pool, &id))
        .await
        .map_err(internal_error)?
        .map_err(internal_error)?;
    data.map(Json)
        .ok_or((StatusCode::NOT_FOUND, "Production dataset not found".to_string()))
}

async fn legacy_media(
    State(state): State<AppState>,
    Path(filename): Path<String>,
) -> Result<Response, (StatusCode, String)> {
    let safe_name = FsPath::new(&filename).file_name().and_then(|value| value.to_str())
        .ok_or((StatusCode::BAD_REQUEST, "Invalid filename".to_string()))?;
    let media_path = state.media_dir.join(safe_name);
    let bytes = tokio::fs::read(&media_path).await
        .map_err(|_| (StatusCode::NOT_FOUND, "Media not found".to_string()))?;
    Ok(Response::builder()
        .header("Content-Type", media_content_type(&media_path))
        .body(Body::from(bytes))
        .map_err(internal_error)?)
}

async fn presentation_viewer(
    State(state): State<AppState>,
    Path(filename): Path<String>,
) -> Result<Response, (StatusCode, String)> {
    let safe_name = FsPath::new(&filename).file_name().and_then(|value| value.to_str())
        .ok_or((StatusCode::BAD_REQUEST, "Invalid filename".to_string()))?;
    let source_path = state.media_dir.join(safe_name);
    let viewer_path = crate::backend::content::prepare_presentation_content(
        source_path.to_string_lossy().to_string(),
    )
    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error))?;
    let bytes = tokio::fs::read(&viewer_path).await.map_err(internal_error)?;
    Ok(Response::builder()
        .header("Content-Type", media_content_type(&viewer_path))
        .body(Body::from(bytes))
        .map_err(internal_error)?)
}

fn media_content_type(path: impl AsRef<FsPath>) -> &'static str {
    match path.as_ref().extension().and_then(|value| value.to_str()).unwrap_or_default().to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "txt" => "text/plain; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        _ => "application/octet-stream",
    }
}

pub(super) fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("authorization")?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

fn authenticate(pool: &DbPool, headers: &HeaderMap, query_token: Option<&str>) -> Result<PairingRequest, (StatusCode, String)> {
    let token = bearer_token(headers).or(query_token).ok_or((StatusCode::UNAUTHORIZED, "Missing device token".to_string()))?;
    let conn = pool.get().map_err(internal_error)?;
    let mut stmt = conn.prepare(
        "SELECT id, code, device_id, device_name, player_kind, screen_id, status, token, controller_id, created_at, expires_at
         FROM pairing_requests WHERE token = ?1 AND status = 'approved'"
    ).map_err(internal_error)?;
    stmt.query_row(params![token], pairing_from_row)
        .map_err(|_| (StatusCode::UNAUTHORIZED, "Invalid or expired device token".to_string()))
}

fn query_pairing_request(pool: &DbPool, id: &str) -> anyhow::Result<Option<PairingRequest>> {
    let conn = pool.get()?;
    let mut stmt = conn.prepare(
        "SELECT id, code, device_id, device_name, player_kind, screen_id, status, token, controller_id, created_at, expires_at
         FROM pairing_requests WHERE id = ?1"
    )?;
    let mut rows = stmt.query(params![id])?;
    Ok(rows.next()?.map(pairing_from_row).transpose()?)
}

fn pairing_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PairingRequest> {
    Ok(PairingRequest {
        id: row.get(0)?, code: row.get(1)?, device_id: row.get(2)?, device_name: row.get(3)?,
        player_kind: row.get(4)?, screen_id: row.get(5)?, status: row.get(6)?, token: row.get(7)?,
        controller_id: row.get(8)?, created_at: row.get(9)?, expires_at: row.get(10)?,
    })
}

pub fn current_revision(pool: &DbPool) -> anyhow::Result<i64> {
    let conn = pool.get()?;
    Ok(conn.query_row("SELECT current_revision FROM device_settings WHERE singleton = 1", [], |row| row.get(0))?)
}

pub fn publish_revision(pool: &DbPool, events: &SyncEventBus) -> anyhow::Result<i64> {
    let conn = pool.get()?;
    conn.execute("UPDATE device_settings SET current_revision = current_revision + 1 WHERE singleton = 1", [])?;
    let revision: i64 = conn.query_row("SELECT current_revision FROM device_settings WHERE singleton = 1", [], |row| row.get(0))?;
    let _ = events.0.send(revision);
    Ok(revision)
}

pub fn notify_current_revision(pool: &DbPool, events: &SyncEventBus) -> anyhow::Result<i64> {
    let revision = current_revision(pool)?;
    let _ = events.0.send(revision);
    Ok(revision)
}

pub fn build_manifest(pool: &DbPool, screen_id: &str) -> anyhow::Result<SyncManifest> {
    let payload = build_sync_payload(pool, Some(screen_id))?;
    let revision = current_revision(pool)?;
    let mut assets = Vec::new();
    let conn = pool.get()?;
    let force_sync: bool = conn.query_row(
        "SELECT force_sync FROM screens WHERE id = ?1",
        params![screen_id],
        |row| row.get(0),
    ).unwrap_or(false);
    for item in &payload.content_items {
        let Some(path) = item.file_path.as_deref() else { continue };
        let file_path = PathBuf::from(path);
        if !file_path.is_file() { continue; }
        let bytes = std::fs::read(&file_path)?;
        let sha256 = sha256_bytes(&bytes);
        let filename = file_path.file_name().and_then(|value| value.to_str()).unwrap_or("asset").to_string();
        assets.push(SyncAsset { content_id: item.id.clone(), sha256: sha256.clone(), filename, size: bytes.len() as u64 });
        conn.execute(
            "INSERT INTO asset_checksums (content_id, sha256, file_path, file_size, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(content_id) DO UPDATE SET sha256=excluded.sha256, file_path=excluded.file_path,
             file_size=excluded.file_size, updated_at=excluded.updated_at",
            params![item.id, sha256, path, bytes.len() as i64, Utc::now().to_rfc3339()],
        )?;
    }
    Ok(SyncManifest { revision, screen_id: screen_id.to_string(), payload, assets, force_sync })
}

pub fn build_sync_payload(pool: &DbPool, screen_id: Option<&str>) -> anyhow::Result<SyncPayload> {
    let conn = pool.get()?;
    let screen = screen_id.and_then(|id| query_screen(&conn, id).ok().flatten());
    let mut content_stmt = conn.prepare(
        "SELECT id, name, content_type, file_path, url, duration_secs, tags, metadata_json, created_at FROM content_items"
    )?;
    let content_items = content_stmt.query_map([], |row| {
        let content_type = match row.get::<_, String>(2)?.as_str() {
            "Video" => ContentType::Video,
            "Image" => ContentType::Image,
            "WebApp" => ContentType::WebApp,
            "Ad" => ContentType::Ad,
            "Slideshow" => ContentType::Slideshow,
            "Document" => ContentType::Document,
            "Spreadsheet" => ContentType::Spreadsheet,
            "Presentation" => ContentType::Presentation,
            _ => ContentType::Image,
        };
        Ok(ContentItem {
            id: row.get(0)?, name: row.get(1)?, content_type, file_path: row.get(3)?, url: row.get(4)?,
            duration_secs: row.get::<_, i64>(5)? as u32,
            tags: serde_json::from_str(&row.get::<_, String>(6)?).unwrap_or_default(),
            metadata_json: serde_json::from_str(&row.get::<_, String>(7)?).unwrap_or_else(|_| serde_json::json!({})),
            created_at: parse_date(row.get(8)?),
        })
    })?.collect::<Result<Vec<_>, _>>()?;

    let mut playlist_stmt = conn.prepare("SELECT id, name, loop_enabled, transition, created_at FROM playlists")?;
    let playlist_rows = playlist_stmt.query_map([], |row| Ok((
        row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, bool>(2)?,
        row.get::<_, String>(3)?, row.get::<_, String>(4)?
    )))?.collect::<Result<Vec<_>, _>>()?;
    let mut playlists = Vec::new();
    for (id, name, loop_enabled, transition, created_at) in playlist_rows {
        let mut item_stmt = conn.prepare(
            "SELECT content_id, order_index, override_duration, display_schedule
             FROM playlist_items WHERE playlist_id = ?1 ORDER BY order_index"
        )?;
        let items = item_stmt.query_map(params![id], |row| Ok(PlaylistItem {
            content_id: row.get(0)?, order: row.get::<_, i64>(1)? as u32,
            override_duration: row.get::<_, Option<i64>>(2)?.map(|value| value as u32),
            display_schedule: serde_json::from_str(&row.get::<_, String>(3)?).ok(),
        }))?.collect::<Result<Vec<_>, _>>()?;
        playlists.push(Playlist {
            id, name, items, loop_enabled,
            transition: match transition.as_str() { "None" => TransitionEffect::None, "Slide" => TransitionEffect::Slide, "Zoom" => TransitionEffect::Zoom, _ => TransitionEffect::Fade },
            created_at: parse_date(created_at),
        });
    }

    let mut schedule_stmt = conn.prepare(
        "SELECT id, name, screen_ids, playlist_id, start_time, duration_mins, days_of_week, priority, is_active, created_at
         FROM schedule_slots"
    )?;
    let schedule_slots = schedule_stmt.query_map([], |row| {
        let start: String = row.get(4)?;
        Ok(crate::models::ScheduleSlot {
            id: row.get(0)?, name: row.get(1)?,
            screen_ids: serde_json::from_str(&row.get::<_, String>(2)?).unwrap_or_default(),
            playlist_id: row.get(3)?,
            start_time: chrono::NaiveTime::parse_from_str(&start, "%H:%M:%S")
                .or_else(|_| chrono::NaiveTime::parse_from_str(&start, "%H:%M"))
                .unwrap_or_default(),
            duration_mins: row.get::<_, i64>(5)? as u32,
            days_of_week: serde_json::from_str::<Vec<AppWeekday>>(&row.get::<_, String>(6)?).unwrap_or_default(),
            priority: row.get::<_, i64>(7)? as u8, is_active: row.get(8)?,
            created_at: parse_date(row.get(9)?),
        })
    })?.collect::<Result<Vec<_>, _>>()?;
    let marquee =
        crate::backend::app_config::get_marquee_settings_pool(pool).map_err(anyhow::Error::msg)?;
    Ok(SyncPayload { screen, content_items, playlists, schedule_slots, marquee })
}

pub async fn run_player_sync_loop(pool: DbPool, app_data_dir: String, truck_alerts: TruckAlertBus) {
    tokio::join!(
        run_content_sync_loop(pool.clone(), app_data_dir.clone()),
        truck_feed::run_state_loop(pool.clone(), PathBuf::from(app_data_dir)),
        truck_feed::run_alert_loop(pool, truck_alerts),
    );
}

async fn run_content_sync_loop(pool: DbPool, app_data_dir: String) {
    let client = match reqwest::Client::builder().timeout(Duration::from_secs(30)).build() {
        Ok(client) => client,
        Err(error) => { tracing::error!("Failed to initialize player sync client: {error}"); return; }
    };
    let media_dir = PathBuf::from(app_data_dir).join("media");
    let _ = tokio::fs::create_dir_all(&media_dir).await;
    loop {
        let mut synced = false;
        if let Ok(identity) = db::get_device_identity(&pool) {
            if identity.role == DeviceRole::Player {
                if let Err(error) = player_sync_once(&client, &pool, &media_dir, identity).await {
                    tracing::debug!("Player sync waiting: {error}");
                } else {
                    synced = true;
                }
            }
        }
        if synced {
            if let Ok(identity) = db::get_device_identity(&pool) {
                if let Err(error) = wait_for_revision_event(&client, &identity).await {
                    tracing::debug!("Player event stream waiting: {error}");
                    tokio::time::sleep(Duration::from_secs(15)).await;
                }
                continue;
            }
        }
        tokio::time::sleep(Duration::from_secs(15)).await;
    }
}

async fn wait_for_revision_event(
    client: &reqwest::Client,
    identity: &DeviceIdentity,
) -> anyhow::Result<()> {
    let controller = identity.controller_url.as_deref()
        .ok_or_else(|| anyhow::anyhow!("Controller address is not configured"))?
        .trim_end_matches('/');
    let token = identity.auth_token.as_deref()
        .ok_or_else(|| anyhow::anyhow!("Player is not paired"))?;
    let response = client
        .get(format!("{controller}/v1/events"))
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?;
    let mut stream = response.bytes_stream();
    match tokio::time::timeout(Duration::from_secs(15), stream.next()).await {
        Ok(Some(Ok(_))) | Err(_) => Ok(()),
        Ok(Some(Err(error))) => Err(error.into()),
        Ok(None) => anyhow::bail!("Controller event stream closed"),
    }
}

async fn fetch_pairing_request(
    client: &reqwest::Client,
    base: &str,
    id: &str,
) -> anyhow::Result<PairingRequest> {
    Ok(client.get(format!("{base}/v1/pairing/requests/{id}")).send().await?.error_for_status()?.json().await?)
}

async fn player_sync_once(
    client: &reqwest::Client,
    pool: &DbPool,
    media_dir: &FsPath,
    mut identity: DeviceIdentity,
) -> anyhow::Result<()> {
    let controller = identity.controller_url.clone().ok_or_else(|| anyhow::anyhow!("Controller address is not configured"))?;
    let base = controller.trim_end_matches('/');
    // A pending request wins over a stored token: re-pairing is how a player
    // moves to a reinstalled or different controller.
    if let Some(request_id) = identity.pending_pairing_id.clone() {
        match fetch_pairing_request(client, base, &request_id).await {
            Ok(request) if request.status == "approved" => {
                let token = request.token.ok_or_else(|| anyhow::anyhow!("Approved pairing has no token"))?;
                let screen_id = request.screen_id.ok_or_else(|| anyhow::anyhow!("Approved pairing has no screen"))?;
                // Revision numbers belong to one controller, so start again from 0.
                pool.get()?.execute(
                    "UPDATE device_settings SET auth_token=?1, controller_id=?2, screen_id=?3,
                     pending_pairing_id=NULL, current_revision=0 WHERE singleton=1",
                    params![token, request.controller_id, screen_id],
                )?;
                identity = db::get_device_identity(pool)?;
            }
            // Still waiting, or the request is gone: an existing pairing keeps working.
            Ok(_) => {}
            Err(error) if identity.auth_token.is_none() => return Err(error),
            Err(error) => tracing::debug!("Pairing request unavailable: {error}"),
        }
    }
    if identity.auth_token.is_none() {
        return Ok(());
    }
    let token = identity.auth_token.clone().unwrap_or_default();
    let screen_id = identity.screen_id.clone().ok_or_else(|| anyhow::anyhow!("Player is not assigned to a screen"))?;
    let heartbeat = HeartbeatInput {
        device_id: identity.device_id.clone(), device_name: identity.display_name.clone(),
        player_kind: "packaged".to_string(), current_revision: identity.current_revision,
    };
    client.post(format!("{base}/v1/players/heartbeat")).bearer_auth(&token).json(&heartbeat).send().await?.error_for_status()?;
    let manifest: SyncManifest = client.get(format!("{base}/v1/sync/manifest")).bearer_auth(&token).send().await?.error_for_status()?.json().await?;
    if !manifest.force_sync && manifest.revision <= identity.current_revision { return Ok(()); }

    let mut payload = manifest.payload;
    let asset_by_content: HashMap<String, SyncAsset> = manifest.assets.into_iter().map(|asset| (asset.content_id.clone(), asset)).collect();
    for item in &mut payload.content_items {
        let Some(asset) = asset_by_content.get(&item.id) else { continue };
        let safe_name = FsPath::new(&asset.filename).file_name().and_then(|value| value.to_str()).unwrap_or("asset");
        let destination = media_dir.join(format!("{}-{safe_name}", asset.sha256));
        let valid_existing = std::fs::read(&destination).map(|bytes| sha256_bytes(&bytes) == asset.sha256).unwrap_or(false);
        if !valid_existing {
            let bytes = client.get(format!("{base}/v1/assets/{}", asset.sha256)).bearer_auth(&token).send().await?.error_for_status()?.bytes().await?;
            if sha256_bytes(&bytes) != asset.sha256 { anyhow::bail!("Asset checksum verification failed for {}", asset.filename); }
            let temporary = destination.with_extension("part");
            tokio::fs::write(&temporary, &bytes).await?;
            tokio::fs::rename(&temporary, &destination).await?;
        }
        item.file_path = Some(destination.to_string_lossy().to_string());
    }
    apply_sync_payload(pool, payload)?;
    let conn = pool.get()?;
    conn.execute(
        "UPDATE device_settings SET current_revision=?1, last_successful_sync=?2 WHERE singleton=1",
        params![manifest.revision, Utc::now().to_rfc3339()],
    )?;
    let ack = SyncAck { revision: manifest.revision, status: "applied".to_string(), message: Some(screen_id) };
    client.post(format!("{base}/v1/sync/ack")).bearer_auth(token).json(&ack).send().await?.error_for_status()?;
    Ok(())
}

pub fn apply_sync_payload(pool: &DbPool, payload: SyncPayload) -> anyhow::Result<()> {
    let mut conn = pool.get()?;
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM schedule_slots", [])?;
    tx.execute("DELETE FROM playlist_items", [])?;
    tx.execute("DELETE FROM playlists", [])?;
    tx.execute("DELETE FROM content_items", [])?;
    if let Some(screen) = payload.screen {
        tx.execute(
            "INSERT INTO screens (id, name, location, resolution_w, resolution_h, brightness, power_on, orientation,
             group_id, operating_hours, playlist_id, device_id, pairing_status, purpose, gate, production_dashboard_id, default_content_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 'paired', ?13, ?14, ?15, ?16, ?17)
             ON CONFLICT(id) DO UPDATE SET name=excluded.name, location=excluded.location, resolution_w=excluded.resolution_w,
             resolution_h=excluded.resolution_h, brightness=excluded.brightness, power_on=excluded.power_on,
             orientation=excluded.orientation, operating_hours=excluded.operating_hours, playlist_id=excluded.playlist_id,
             purpose=excluded.purpose, gate=excluded.gate, production_dashboard_id=excluded.production_dashboard_id,
             default_content_id=excluded.default_content_id",
            params![screen.id, screen.name, screen.location, screen.resolution.width, screen.resolution.height,
                    screen.brightness, screen.power_on, format!("{:?}", screen.orientation), screen.group_id,
                    serde_json::to_string(&screen.operating_hours)?, screen.playlist_id, screen.device_id,
                    screen.purpose, screen.gate, screen.production_dashboard_id, screen.default_content_id,
                    screen.created_at.to_rfc3339()],
        )?;
    }
    for item in payload.content_items {
        tx.execute(
            "INSERT INTO content_items (id, name, content_type, file_path, url, duration_secs, tags, metadata_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![item.id, item.name, format!("{:?}", item.content_type), item.file_path, item.url,
                    item.duration_secs, serde_json::to_string(&item.tags)?,
                    serde_json::to_string(&item.metadata_json)?, item.created_at.to_rfc3339()],
        )?;
    }
    for playlist in payload.playlists {
        tx.execute(
            "INSERT INTO playlists (id, name, loop_enabled, transition, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![playlist.id, playlist.name, playlist.loop_enabled, format!("{:?}", playlist.transition), playlist.created_at.to_rfc3339()],
        )?;
        for item in playlist.items {
            tx.execute(
                "INSERT INTO playlist_items (id, playlist_id, content_id, order_index, override_duration, display_schedule)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![uuid::Uuid::new_v4().to_string(), playlist.id, item.content_id, item.order,
                        item.override_duration, serde_json::to_string(&item.display_schedule)?],
            )?;
        }
    }
    for slot in payload.schedule_slots {
        tx.execute(
            "INSERT INTO schedule_slots (id, name, screen_ids, playlist_id, start_time, duration_mins, days_of_week, priority, is_active, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![slot.id, slot.name, serde_json::to_string(&slot.screen_ids)?, slot.playlist_id, slot.start_time.to_string(),
                    slot.duration_mins, serde_json::to_string(&slot.days_of_week)?, slot.priority, slot.is_active, slot.created_at.to_rfc3339()],
        )?;
    }
    tx.execute(
        "INSERT INTO marquee_settings (singleton, enabled, text, speed, updated_at)
         VALUES (1, ?1, ?2, ?3, ?4)
         ON CONFLICT(singleton) DO UPDATE SET enabled=excluded.enabled, text=excluded.text, speed=excluded.speed, updated_at=excluded.updated_at",
        params![
            payload.marquee.enabled,
            payload.marquee.text,
            payload.marquee.speed,
            payload.marquee.updated_at.to_rfc3339(),
        ],
    )?;
    tx.commit()?;
    Ok(())
}

fn query_screen(conn: &rusqlite::Connection, id: &str) -> anyhow::Result<Option<Screen>> {
    let mut stmt = conn.prepare(
        "SELECT id, name, location, ip_address, mac_address, resolution_w, resolution_h, brightness, power_on,
         orientation, group_id, created_at, operating_hours, playlist_id, device_id, endpoint, pairing_status,
             last_seen, last_sync_revision, force_sync, is_fullscreen, purpose, gate, production_dashboard_id, default_content_id FROM screens WHERE id = ?1"
    )?;
    let mut rows = stmt.query(params![id])?;
    let Some(row) = rows.next()? else { return Ok(None) };
    let orientation = match row.get::<_, String>(9)?.as_str() {
        "Portrait" => Orientation::Portrait, "LandscapeFlipped" => Orientation::LandscapeFlipped,
        "PortraitFlipped" => Orientation::PortraitFlipped, _ => Orientation::Landscape,
    };
    let last_seen: Option<String> = row.get(17)?;
    let online = last_seen.as_deref().and_then(|value| DateTime::parse_from_rfc3339(value).ok())
        .map(|value| Utc::now().signed_duration_since(value.with_timezone(&Utc)).num_seconds() < 45).unwrap_or(false);
    Ok(Some(Screen {
        id: row.get(0)?, name: row.get(1)?, location: row.get(2)?, ip_address: row.get(3)?, mac_address: row.get(4)?,
        resolution: ScreenResolution { width: row.get::<_, i64>(5)? as u32, height: row.get::<_, i64>(6)? as u32 },
        is_online: online, brightness: row.get::<_, i64>(7)? as u8, power_on: row.get(8)?, orientation,
        group_id: row.get(10)?, created_at: parse_date(row.get(11)?),
        operating_hours: serde_json::from_str(&row.get::<_, String>(12)?).ok(), playlist_id: row.get(13)?,
        device_id: row.get(14)?, endpoint: row.get(15)?, pairing_status: row.get(16)?,
        last_seen, last_sync_revision: row.get(18)?, force_sync: row.get(19)?, is_fullscreen: row.get(20)?,
        purpose: row.get(21)?, gate: row.get(22)?, production_dashboard_id: row.get(23)?, default_content_id: row.get(24)?,
    }))
}

pub(super) fn save_active_truck_snapshot(pool: &DbPool, trucks: Vec<ActiveTruck>) -> anyhow::Result<()> {
    let mut conn = pool.get()?;
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM active_trucks", [])?;

    {
        let mut stmt = tx.prepare(
            "INSERT INTO active_trucks (
                id, registration_number, gate_no,
                waiting_at, loading_at, in_at, out_at, created_at, order_index, loading_duration
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )?;

        for (index, truck) in trucks.into_iter().enumerate() {
            stmt.execute(params![
                truck.id,
                truck.registration_number,
                truck.gate_no,
                truck.waiting_at,
                truck.loading_at,
                truck.in_at,
                truck.out_at,
                truck.created_at,
                index as i64,
                truck.loading_duration,
            ])?;
        }
    }

    tx.commit()?;
    Ok(())
}

fn parse_date(value: String) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(&value).map(|date| date.with_timezone(&Utc)).unwrap_or_else(|_| Utc::now())
}

fn sha256_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(super) fn internal_error(error: impl std::fmt::Display) -> (StatusCode, String) {
    tracing::error!("Network API error: {error}");
    (StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn produces_stable_sha256_asset_ids() {
        assert_eq!(
            sha256_bytes(b"MG Enterprise"),
            "1228a4735276007e6c551888f07cb98135c7cb72fb52cfcefc88febc19b2c87c"
        );
    }

    #[tokio::test]
    async fn site_data_needs_an_approved_device_token() {
        let dir = std::env::temp_dir().join(format!("clarix-auth-{}", uuid::Uuid::new_v4()));
        let pool = db::init_db(&dir.to_string_lossy()).unwrap();
        pool.get().unwrap().execute(
            "INSERT INTO pairing_requests
             (id, code, device_id, device_name, player_kind, status, token, created_at, expires_at)
             VALUES ('p1', 'ABC123', 'd1', 'Gate TV', 'packaged', 'approved', 'good-token', '', '')",
            [],
        ).unwrap();
        let state = AppState {
            identity: db::get_device_identity(&pool).unwrap(),
            config_dir: dir.clone(),
            media_dir: dir.join("media"),
            pool,
            events: SyncEventBus(broadcast::channel(4).0),
            truck_alerts: TruckAlertBus(broadcast::channel(4).0),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, build_router(state)).await });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let status = |path: &str| {
            let request = client.get(format!("{base}{path}"));
            async move { request.send().await.unwrap().status().as_u16() }
        };

        for path in [
            "/api/screens", "/api/playlists", "/api/content", "/api/schedule", "/api/marquee",
            "/api/trucks", "/api/trucks/dispatch-summary", "/api/production/dashboards",
            "/api/production/dashboards/x", "/api/production/datasets/x", "/media/x.png",
            "/presentation/x.pptx", "/v1/events", "/v1/truck-alerts", "/v1/trucks/state",
        ] {
            assert_eq!(status(path).await, 401, "{path} without a token");
        }
        assert_eq!(status("/api/trucks?token=wrong").await, 401);
        assert_eq!(status("/api/trucks?token=good-token").await, 200);
        // A paired screen may read the queue but never replace it.
        let write = client.post(format!("{base}/api/trucks?token=good-token")).json(&Vec::<ActiveTruck>::new());
        assert_eq!(write.send().await.unwrap().status().as_u16(), 405);
        let bearer = client.get(format!("{base}/api/screens")).bearer_auth("good-token");
        assert_eq!(bearer.send().await.unwrap().status().as_u16(), 200);
        assert_eq!(status("/v1/health").await, 200);
        assert_eq!(status("/player").await, 200);
        assert_eq!(status("/api/proxy?url=http://example.test").await, 404);

        server.abort();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A controller server and a player loop with separate databases, as on two
    /// machines, talking over a real socket.
    #[tokio::test]
    async fn paired_player_receives_queue_gates_and_calls() {
        let root = std::env::temp_dir().join(format!("clarix-feed-{}", uuid::Uuid::new_v4()));
        let (controller_dir, player_dir) = (root.join("controller"), root.join("player"));
        let controller = db::init_db(&controller_dir.to_string_lossy()).unwrap();
        let player = db::init_db(&player_dir.to_string_lossy()).unwrap();

        controller.get().unwrap().execute_batch(
            "INSERT INTO screens (id, name, purpose, gate, created_at)
             VALUES ('s1', 'Gate TV', 'truck_gate', 'd1', '2026-01-01T00:00:00Z');
             INSERT INTO pairing_requests
             (id, code, device_id, device_name, player_kind, screen_id, status, token, created_at, expires_at)
             VALUES ('p1', 'ABC123', 'd1', 'Gate TV', 'packaged', 's1', 'approved', 'good-token', '', '');",
        ).unwrap();
        let gate = crate::state::GateConfig { number: "d1".into(), loading_duration_mins: 45, ..Default::default() };
        crate::state::save_gate_store(
            &controller_dir,
            &crate::state::GateStoreData { gates: vec![gate], ..Default::default() },
        ).unwrap();

        let controller_alerts = TruckAlertBus(broadcast::channel(4).0);
        let state = AppState {
            identity: db::get_device_identity(&controller).unwrap(),
            config_dir: controller_dir.clone(),
            media_dir: controller_dir.join("media"),
            pool: controller.clone(),
            events: SyncEventBus(broadcast::channel(4).0),
            truck_alerts: controller_alerts.clone(),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, build_router(state)).await });
        // The controller only accepts heartbeats from the device it approved.
        controller.get().unwrap().execute(
            "UPDATE pairing_requests SET device_id=?1 WHERE id='p1'",
            params![db::get_device_identity(&player).unwrap().device_id],
        ).unwrap();
        player.get().unwrap().execute(
            "UPDATE device_settings SET role='Player', controller_url=?1, auth_token='good-token', screen_id='s1'",
            params![url],
        ).unwrap();
        assert_eq!(db::get_device_identity(&player).unwrap().role, DeviceRole::Player);

        let player_alerts = TruckAlertBus(broadcast::channel(4).0);
        let mut received = player_alerts.0.subscribe();
        let sync = tokio::spawn(run_player_sync_loop(
            player.clone(), player_dir.to_string_lossy().to_string(), player_alerts,
        ));

        let truck = |id: &str, plate: &str| ActiveTruck {
            id: id.into(), registration_number: plate.into(), gate_no: Some("d1".into()),
            is_waiting: true, is_loading: false, is_in: false, is_out: false,
            waiting_at: Some("2026-01-01T00:00:00Z".into()), loading_at: None, in_at: None, out_at: None,
            created_at: "2026-01-01T00:00:00Z".into(), loading_duration: None,
        };
        let plates = |pool: &DbPool| crate::backend::trucks::get_active_trucks(pool).unwrap()
            .into_iter().map(|t| t.registration_number).collect::<Vec<_>>();
        macro_rules! eventually {
            ($condition:expr) => {
                tokio::time::timeout(Duration::from_secs(10), async {
                    while !$condition { tokio::time::sleep(Duration::from_millis(100)).await; }
                }).await.expect(stringify!($condition))
            };
        }

        // The screen itself arrives through the content sync.
        // Saving a screen in the app raises the revision; this test inserted it.
        publish_revision(&controller, &SyncEventBus(broadcast::channel(1).0)).unwrap();
        let screen_arrived = |pool: &DbPool| crate::backend::screens::get_screens(pool).unwrap()
            .iter().any(|s| s.id == "s1" && s.purpose == "truck_gate" && s.gate.as_deref() == Some("d1"));
        eventually!(screen_arrived(&player));

        // Add, reorder and clear on the controller all reach the player.
        save_active_truck_snapshot(&controller, vec![truck("t1", "GJ05AA1111"), truck("t2", "GJ05BB2222")]).unwrap();
        eventually!(plates(&player) == ["GJ05AA1111", "GJ05BB2222"]);
        save_active_truck_snapshot(&controller, vec![truck("t2", "GJ05BB2222"), truck("t1", "GJ05AA1111")]).unwrap();
        eventually!(plates(&player) == ["GJ05BB2222", "GJ05AA1111"]);
        assert_eq!(crate::state::load_gate_store(&player_dir).gates[0].loading_duration_mins, 45);
        save_active_truck_snapshot(&controller, vec![]).unwrap();
        eventually!(plates(&player).is_empty());

        // A call raised on the controller is heard by the player.
        eventually!(controller_alerts.0.receiver_count() > 0);
        let alert: TruckScreenAlert = serde_json::from_value(serde_json::json!({
            "id": "a1", "truck_id": "t1", "truck_number": "GJ05AA1111", "gate": "d1",
            "status": "loading", "status_label": "Loading", "changed_at": "now", "duration_secs": 30,
        })).unwrap();
        controller_alerts.0.send(alert).unwrap();
        let heard = tokio::time::timeout(Duration::from_secs(10), received.recv()).await.unwrap().unwrap();
        assert_eq!(heard.truck_number, "GJ05AA1111");

        // The controller going away leaves the last queue on the screen.
        save_active_truck_snapshot(&controller, vec![truck("t1", "GJ05AA1111")]).unwrap();
        eventually!(plates(&player) == ["GJ05AA1111"]);
        server.abort();
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert_eq!(plates(&player), ["GJ05AA1111"]);

        sync.abort();
        let _ = std::fs::remove_dir_all(root);
    }

    /// A player still holding the token and a high revision from a previous
    /// controller install pairs again with a fresh one.
    #[tokio::test]
    async fn pairing_again_replaces_the_old_token_and_revision() {
        let root = std::env::temp_dir().join(format!("clarix-repair-{}", uuid::Uuid::new_v4()));
        let (controller_dir, player_dir) = (root.join("controller"), root.join("player"));
        let controller = db::init_db(&controller_dir.to_string_lossy()).unwrap();
        let player = db::init_db(&player_dir.to_string_lossy()).unwrap();
        let device_id = db::get_device_identity(&player).unwrap().device_id;
        controller.get().unwrap().execute_batch(
            "INSERT INTO screens (id, name, created_at) VALUES ('new-screen', 'Gate TV', '2026-01-01T00:00:00Z');
             INSERT INTO content_items (id, name, content_type, created_at)
             VALUES ('c1', 'Notice', 'Image', '2026-01-01T00:00:00Z');",
        ).unwrap();
        controller.get().unwrap().execute(
            "INSERT INTO pairing_requests
             (id, code, device_id, device_name, player_kind, screen_id, status, created_at, expires_at)
             VALUES ('p2', 'ABC123', ?1, 'Gate TV', 'packaged', 'new-screen', 'pending', '', '')",
            params![device_id],
        ).unwrap();
        let state = AppState {
            identity: db::get_device_identity(&controller).unwrap(),
            config_dir: controller_dir.clone(),
            media_dir: controller_dir.join("media"),
            pool: controller.clone(),
            events: SyncEventBus(broadcast::channel(4).0),
            truck_alerts: TruckAlertBus(broadcast::channel(4).0),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, build_router(state)).await });
        player.get().unwrap().execute(
            "UPDATE device_settings SET role='Player', controller_url=?1, auth_token='old-token',
             screen_id='old-screen', pending_pairing_id='p2', current_revision=999",
            params![url],
        ).unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let sync = || async {
            let identity = db::get_device_identity(&player).unwrap();
            player_sync_once(&client, &player, &player_dir, identity).await
        };

        // Not approved yet: the old pairing is left alone (and this new
        // controller does not know its token).
        assert!(sync().await.is_err());
        let waiting = db::get_device_identity(&player).unwrap();
        assert_eq!(waiting.auth_token.as_deref(), Some("old-token"));
        assert_eq!(waiting.current_revision, 999);

        controller.get().unwrap().execute(
            "UPDATE pairing_requests SET status='approved', token='new-token' WHERE id='p2'",
            [],
        ).unwrap();
        sync().await.unwrap();
        let paired = db::get_device_identity(&player).unwrap();
        assert_eq!(paired.auth_token.as_deref(), Some("new-token"));
        assert_eq!(paired.screen_id.as_deref(), Some("new-screen"));
        assert_eq!(paired.pending_pairing_id, None);
        assert_eq!(paired.current_revision, current_revision(&controller).unwrap());
        let items: i64 = player.get().unwrap()
            .query_row("SELECT COUNT(*) FROM content_items WHERE id='c1'", [], |r| r.get(0)).unwrap();
        assert_eq!(items, 1);

        server.abort();
        let _ = std::fs::remove_dir_all(root);
    }
}
