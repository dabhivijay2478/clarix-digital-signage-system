//! The gate page for a guard's or supervisor's phone, served by the controller.
//! Off until turned on in Settings. People sign in with their app account.
//! Traffic is not encrypted, so it belongs on the plant's own network only.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use chrono::{DateTime, Utc};

use crate::{
    backend::trucks::{get_active_trucks, long_wait_minutes, transporters, TruckDetails},
    db::{self, DbPool},
    ui::trucks::{add_truck, can_dispatch, can_load, change_status, QueueContext, TruckField},
};

use super::server::{bearer_token, internal_error, AppState};

const SETTING_KEY: &str = "phone_access";
const SESSION_HOURS: i64 = 12;
const MAX_FAILURES: u32 = 5;
const LOCKOUT: Duration = Duration::from_secs(60);

type Reply<T> = Result<T, (StatusCode, String)>;

pub fn enabled(pool: &DbPool) -> bool {
    db::setting(pool, SETTING_KEY).is_some_and(|value| value == "on")
}

pub fn set_enabled(pool: &DbPool, on: bool) -> Result<(), String> {
    db::set_setting(pool, SETTING_KEY, if on { "on" } else { "off" })
}

/// Merged outside the CORS layer: only this page itself may call these from a
/// browser.
pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/phone", get(page))
        .route("/phone/api/login", post(login))
        .route("/phone/api/logout", post(logout))
        .route("/phone/api/queue", get(queue))
        .route("/phone/api/trucks", post(add))
        .route("/phone/api/trucks/{id}/{action}", post(act))
}

async fn page() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::X_FRAME_OPTIONS, "DENY"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; frame-ancestors 'none'",
            ),
        ],
        Html(include_str!("phone.html")),
    )
}

/// Database and password work runs off the async threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Reply<T> + Send + 'static,
) -> Reply<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(internal_error)?
}

fn require_enabled(pool: &DbPool) -> Reply<()> {
    if enabled(pool) {
        Ok(())
    } else {
        Err((
            StatusCode::FORBIDDEN,
            "Phone access is turned off on the main PC.".to_string(),
        ))
    }
}

/// E-mail of the signed-in person.
fn signed_in(pool: &DbPool, headers: &HeaderMap) -> Reply<String> {
    require_enabled(pool)?;
    let unauthorized = || (StatusCode::UNAUTHORIZED, "Please sign in.".to_string());
    let token = bearer_token(headers).ok_or_else(unauthorized)?;
    let conn = pool.get().map_err(internal_error)?;
    conn.query_row(
        "SELECT users.email FROM sessions JOIN users ON users.id = sessions.user_id
         WHERE sessions.token = ?1 AND sessions.expires_at > ?2",
        rusqlite::params![token, Utc::now().to_rfc3339()],
        |row| row.get(0),
    )
    .map_err(|_| unauthorized())
}

/// Recent wrong passwords per e-mail, to slow down guessing.
static FAILURES: LazyLock<Mutex<HashMap<String, (u32, Instant)>>> = LazyLock::new(Default::default);

fn failures() -> std::sync::MutexGuard<'static, HashMap<String, (u32, Instant)>> {
    FAILURES.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(serde::Deserialize)]
struct Credentials {
    email: String,
    password: String,
}

async fn login(
    State(state): State<AppState>,
    Json(input): Json<Credentials>,
) -> Reply<Json<serde_json::Value>> {
    blocking(move || {
        require_enabled(&state.pool)?;
        let who = input.email.trim().to_lowercase();
        {
            let mut recent = failures();
            recent.retain(|_, (_, at)| at.elapsed() < LOCKOUT);
            if recent.get(&who).is_some_and(|(count, _)| *count >= MAX_FAILURES) {
                return Err((
                    StatusCode::TOO_MANY_REQUESTS,
                    "Too many wrong passwords. Wait a minute.".to_string(),
                ));
            }
        }
        match crate::backend::auth::login(
            &state.pool,
            &who,
            &input.password,
            chrono::Duration::hours(SESSION_HOURS),
        ) {
            Ok(session) => {
                failures().remove(&who);
                Ok(Json(serde_json::json!({ "token": session.token })))
            }
            Err(error) => {
                let mut recent = failures();
                // Bounded even if someone invents e-mail addresses.
                if recent.len() < 1000 {
                    let entry = recent.entry(who).or_insert((0, Instant::now()));
                    *entry = (entry.0 + 1, Instant::now());
                }
                Err((StatusCode::UNAUTHORIZED, error))
            }
        }
    })
    .await
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Reply<StatusCode> {
    blocking(move || {
        if let Some(token) = bearer_token(&headers) {
            let conn = state.pool.get().map_err(internal_error)?;
            conn.execute("DELETE FROM sessions WHERE token = ?1", [token])
                .map_err(internal_error)?;
        }
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[derive(serde::Serialize)]
struct QueueTruck {
    id: String,
    number: String,
    gate: Option<String>,
    status: &'static str,
    minutes: i64,
    late: bool,
    transporter: String,
    can_loading: bool,
    can_out: bool,
}

#[derive(serde::Serialize)]
struct Queue {
    trucks: Vec<QueueTruck>,
    gates: Vec<String>,
}

fn minutes_since(time: &str) -> i64 {
    DateTime::parse_from_rfc3339(time)
        .map(|t| Utc::now().signed_duration_since(t).num_minutes().max(0))
        .unwrap_or(0)
}

/// Driver phone numbers are not sent back to phones.
async fn queue(State(state): State<AppState>, headers: HeaderMap) -> Reply<Json<Queue>> {
    blocking(move || {
        signed_in(&state.pool, &headers)?;
        let all = get_active_trucks(&state.pool).map_err(internal_error)?;
        let names = transporters(&state.pool).map_err(internal_error)?;
        let limit = i64::from(long_wait_minutes(&state.pool));
        let configured = crate::state::load_gate_store(&state.config_dir).gates;
        let trucks = all
            .iter()
            .filter(|t| !t.is_out)
            .map(|t| {
                let since = if t.is_loading {
                    t.loading_at.as_deref()
                } else {
                    t.waiting_at.as_deref()
                };
                let minutes = minutes_since(since.unwrap_or(&t.created_at));
                QueueTruck {
                    id: t.id.clone(),
                    number: t.registration_number.clone(),
                    gate: t.gate_no.clone(),
                    status: if t.is_loading { "Loading" } else { "Waiting" },
                    minutes,
                    late: !t.is_loading && limit > 0 && minutes >= limit,
                    transporter: names.get(&t.id).cloned().unwrap_or_default(),
                    can_loading: !t.is_loading && can_load(&all, t, &configured),
                    can_out: can_dispatch(&all, t, &configured),
                }
            })
            .collect();
        let gates = configured
            .into_iter()
            .map(|gate| gate.number)
            .collect();
        Ok(Json(Queue { trucks, gates }))
    })
    .await
}

fn queue_context<'a>(state: &'a AppState, actor: &'a str) -> QueueContext<'a> {
    QueueContext {
        pool: &state.pool,
        events: &state.events,
        alerts: &state.truck_alerts,
        config_dir: &state.config_dir,
        actor,
    }
}

#[derive(serde::Deserialize)]
struct NewTruck {
    number: String,
    gate: String,
    #[serde(default)]
    driver_phone: String,
    #[serde(default)]
    transporter: String,
    #[serde(default)]
    purpose: String,
}

fn check_new_truck(state: &AppState, input: &NewTruck) -> Result<(), &'static str> {
    let number = input.number.trim();
    let plain = number
        .chars()
        .all(|c| c.is_alphanumeric() || c == ' ' || c == '-');
    if number.is_empty() || number.chars().count() > 20 || !plain {
        return Err("Enter a truck number of up to 20 letters and digits");
    }
    if input.transporter.chars().count() > 80 || input.purpose.chars().count() > 80 {
        return Err("Transporter and purpose can have up to 80 characters");
    }
    let gate = input.gate.trim().to_lowercase();
    let gates = crate::state::load_gate_store(&state.config_dir).gates;
    let known = if gates.is_empty() {
        crate::state::is_valid_gate_number(&gate)
    } else {
        gates.iter().any(|g| g.number == gate)
    };
    if !known {
        return Err("Choose a gate");
    }
    Ok(())
}

async fn add(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<NewTruck>,
) -> Reply<StatusCode> {
    blocking(move || {
        let actor = format!("{} (phone)", signed_in(&state.pool, &headers)?);
        check_new_truck(&state, &input)
            .map_err(|error| (StatusCode::BAD_REQUEST, error.to_string()))?;
        let details = TruckDetails {
            driver_phone: input.driver_phone,
            transporter: input.transporter,
            purpose: input.purpose,
        };
        add_truck(
            &queue_context(&state, &actor),
            &input.number,
            &input.gate,
            &details,
            true,
        )
        .map_err(|error| (StatusCode::CONFLICT, error))?;
        Ok(StatusCode::CREATED)
    })
    .await
}

/// `loading` or `out`. Phones cannot undo, delete or reorder.
async fn act(
    State(state): State<AppState>,
    Path((id, action)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, String)> {
    blocking(move || {
        let actor = format!("{} (phone)", signed_in(&state.pool, &headers)?);
        let field = match action.as_str() {
            "loading" => TruckField::Loading,
            "out" => TruckField::Out,
            _ => return Err((StatusCode::NOT_FOUND, "Unknown action".to_string())),
        };
        match change_status(&queue_context(&state, &actor), &id, field, true) {
            Ok(Some(_)) => Ok(StatusCode::NO_CONTENT.into_response()),
            Ok(None) => Err((
                StatusCode::CONFLICT,
                "Already updated. Check the queue.".to_string(),
            )),
            Err(error) => Err((StatusCode::CONFLICT, error)),
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lan::server::{build_router, SyncEventBus, TruckAlertBus};
    use tokio::sync::broadcast;

    #[tokio::test]
    async fn a_signed_in_phone_can_run_a_truck_through_the_gate() {
        let dir = std::env::temp_dir().join(format!("clarix-phone-{}", uuid::Uuid::new_v4()));
        let pool = db::init_db(&dir.to_string_lossy()).unwrap();
        // Unique, because failed sign-ins are counted per process.
        let email = format!("{}@example.test", uuid::Uuid::new_v4().simple());
        pool.get()
            .unwrap()
            .execute(
                "INSERT INTO users(id,name,email,password_hash,role,is_developer,created_at,updated_at)
                 VALUES('u','Guard',?1,?2,'User',0,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
                rusqlite::params![email, crate::backend::auth::hash_password("right-password")],
            )
            .unwrap();
        let alerts = TruckAlertBus(broadcast::channel(8).0);
        let mut heard = alerts.0.subscribe();
        let state = AppState {
            identity: db::get_device_identity(&pool).unwrap(),
            config_dir: dir.clone(),
            media_dir: dir.join("media"),
            pool: pool.clone(),
            events: SyncEventBus(broadcast::channel(4).0),
            truck_alerts: alerts,
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/phone", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, build_router(state)).await });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let sign_in = |password: &str| {
            let request = client.post(format!("{base}/api/login")).json(
                &serde_json::json!({ "email": email, "password": password }),
            );
            async move { request.send().await.unwrap() }
        };
        let code = |request: reqwest::RequestBuilder| async move {
            request.send().await.unwrap().status().as_u16()
        };

        // Off by default.
        assert_eq!(sign_in("right-password").await.status().as_u16(), 403);
        set_enabled(&pool, true).unwrap();
        assert_eq!(code(client.get(base.clone())).await, 200);
        assert_eq!(code(client.get(format!("{base}/api/queue"))).await, 401);
        let reply: serde_json::Value = sign_in("right-password").await.json().await.unwrap();
        let token = reply["token"].as_str().unwrap().to_string();

        let add = |number: &str, gate: &str| {
            code(client
                .post(format!("{base}/api/trucks"))
                .bearer_auth(&token)
                .json(&serde_json::json!({
                    "number": number, "gate": gate, "driver_phone": "9876543210"
                })))
        };
        assert_eq!(add("GJ05 AB 1", "d1").await, 201);
        assert_eq!(add("gj05-ab-1", "d1").await, 409, "same truck twice");
        assert_eq!(add("<b>", "d1").await, 400);
        assert_eq!(add("GJ05AB2", "nowhere").await, 400);

        let queue = || async {
            client
                .get(format!("{base}/api/queue"))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap()
        };
        let body = queue().await;
        assert!(!body.contains("9876543210"));
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        let id = parsed["trucks"][0]["id"].as_str().unwrap().to_string();
        assert_eq!(parsed["trucks"][0]["can_loading"], true);

        let act = |action: &str| {
            code(client
                .post(format!("{base}/api/trucks/{id}/{action}"))
                .bearer_auth(&token))
        };
        assert_eq!(act("out").await, 409, "cannot leave before loading");
        assert_eq!(act("loading").await, 204);
        assert_eq!(heard.try_recv().unwrap().status, "loading");
        assert_eq!(act("loading").await, 409);
        assert_eq!(act("delete").await, 404);
        assert_eq!(act("out").await, 204);
        let summary = crate::backend::trucks::query_truck_dispatch_summary(&pool).unwrap();
        assert_eq!(summary.today, 1);
        let events = crate::backend::trucks::recent_truck_events(&pool, 9).unwrap();
        assert_eq!(events[0].actor, format!("{email} (phone)"));

        // Pages from other sites get no permission to call these.
        let response = client
            .get(format!("{base}/api/queue"))
            .header("Origin", "http://elsewhere.test")
            .send()
            .await
            .unwrap();
        assert!(response.headers().get("access-control-allow-origin").is_none());

        assert_eq!(code(client.post(format!("{base}/api/logout")).bearer_auth(&token)).await, 204);
        assert_eq!(code(client.get(format!("{base}/api/queue")).bearer_auth(&token)).await, 401);
        for _ in 0..MAX_FAILURES {
            assert_eq!(sign_in("wrong").await.status().as_u16(), 401);
        }
        assert_eq!(sign_in("right-password").await.status().as_u16(), 429);

        server.abort();
        drop(pool);
        let _ = std::fs::remove_dir_all(dir);
    }
}
