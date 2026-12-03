//! Player side of the live truck data: the queue, the gate settings and the
//! call alerts. Kept apart from the revision sync, which moves content and is
//! too heavy to run on every truck movement.

use std::{
    path::PathBuf,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

use futures_util::StreamExt;

use crate::{
    db::{self, DbPool},
    models::{ActiveTruck, DeviceRole, TruckScreenAlert},
    state::{save_gate_store, GateStoreData},
};

use super::server::{save_active_truck_snapshot, TruckAlertBus};

const POLL_EVERY: Duration = Duration::from_secs(2);
const RECONNECT_AFTER: Duration = Duration::from_secs(3);
/// The controller sends a keep-alive every 15 s; silence beyond this means the
/// connection is dead.
const STREAM_SILENCE_LIMIT: Duration = Duration::from_secs(45);

/// A board that has not heard from the controller for this long says so.
const STALE_AFTER: Duration = Duration::from_secs(15);

static STARTED: LazyLock<Instant> = LazyLock::new(Instant::now);
static LAST_CONTACT: Mutex<Option<Instant>> = Mutex::new(None);

fn note_contact() {
    *LAST_CONTACT.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Instant::now());
}

/// True when this device is a paired player showing data it can no longer
/// confirm.
pub fn data_is_stale(pool: &DbPool) -> bool {
    let last = *LAST_CONTACT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    // Right after start, allow time for the first contact.
    stale(last.unwrap_or(*STARTED), Instant::now()) && paired_controller(pool).is_some()
}

fn stale(last_contact: Instant, now: Instant) -> bool {
    now.saturating_duration_since(last_contact) > STALE_AFTER
}

/// What `GET /v1/trucks/state` returns.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct TruckState {
    pub trucks: Vec<ActiveTruck>,
    pub gates: GateStoreData,
}

/// Controller address and token, only while this device is a paired player.
fn paired_controller(pool: &DbPool) -> Option<(String, String)> {
    let identity = db::get_device_identity(pool).ok()?;
    if identity.role != DeviceRole::Player {
        return None;
    }
    let url = identity.controller_url?.trim_end_matches('/').to_string();
    Some((url, identity.auth_token?))
}

/// Mirrors the controller's queue and gate settings into local storage. When
/// the controller is unreachable the last copy stays on screen.
pub async fn run_state_loop(pool: DbPool, config_dir: PathBuf) {
    LazyLock::force(&STARTED);
    let Ok(client) = reqwest::Client::builder().timeout(Duration::from_secs(10)).build() else {
        return;
    };
    let mut applied = String::new();
    loop {
        if let Some((base, token)) = paired_controller(&pool) {
            if let Err(error) = pull_state(&client, &base, &token, &pool, &config_dir, &mut applied).await {
                tracing::debug!("Truck state waiting: {error}");
            }
        }
        tokio::time::sleep(POLL_EVERY).await;
    }
}

async fn pull_state(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    pool: &DbPool,
    config_dir: &PathBuf,
    applied: &mut String,
) -> anyhow::Result<()> {
    let body = client
        .get(format!("{base}/v1/trucks/state"))
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    if body == *applied {
        note_contact();
        return Ok(());
    }
    let state: TruckState = serde_json::from_str(&body)?;
    save_gate_store(config_dir, &state.gates).map_err(anyhow::Error::msg)?;
    save_active_truck_snapshot(pool, state.trucks)?;
    *applied = body;
    note_contact();
    Ok(())
}

/// Relays the controller's truck call alerts to this device's player screen.
pub async fn run_alert_loop(pool: DbPool, alerts: TruckAlertBus) {
    let Ok(client) = reqwest::Client::builder().connect_timeout(Duration::from_secs(10)).build() else {
        return;
    };
    loop {
        if let Some((base, token)) = paired_controller(&pool) {
            if let Err(error) = relay_alerts(&client, &base, &token, &alerts).await {
                tracing::debug!("Truck alert stream waiting: {error}");
            }
        }
        tokio::time::sleep(RECONNECT_AFTER).await;
    }
}

async fn relay_alerts(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    alerts: &TruckAlertBus,
) -> anyhow::Result<()> {
    let response = client
        .get(format!("{base}/v1/truck-alerts"))
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?;
    let mut stream = response.bytes_stream();
    let mut buffer = Vec::new();
    while let Some(chunk) = tokio::time::timeout(STREAM_SILENCE_LIMIT, stream.next()).await? {
        buffer.extend_from_slice(&chunk?);
        for alert in take_alerts(&mut buffer) {
            // An error only means no player screen is open right now.
            let _ = alerts.0.send(alert);
        }
    }
    Ok(())
}

/// Removes every complete line from `buffer` and returns the alerts in them.
/// A trailing partial line stays for the next chunk.
fn take_alerts(buffer: &mut Vec<u8>) -> Vec<TruckScreenAlert> {
    let Some(end) = buffer.iter().rposition(|byte| *byte == b'\n') else {
        return Vec::new();
    };
    let complete: Vec<u8> = buffer.drain(..=end).collect();
    complete
        .split(|byte| *byte == b'\n')
        .filter_map(|line| line.strip_prefix(b"data:"))
        .filter_map(|data| serde_json::from_slice(data).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{stale, take_alerts, STALE_AFTER};
    use std::time::{Duration, Instant};

    #[test]
    fn data_counts_as_stale_only_after_a_silence() {
        let heard = Instant::now();
        assert!(!stale(heard, heard + STALE_AFTER));
        assert!(stale(heard, heard + STALE_AFTER + Duration::from_secs(1)));
    }

    #[test]
    fn alerts_survive_being_split_across_network_chunks() {
        let message = "event: truck-alert\ndata: {\"id\":\"a\",\"truck_id\":\"t\",\"truck_number\":\"GJ 05 \u{0a97}\",\
            \"gate\":null,\"status\":\"loading\",\"status_label\":\"Loading\",\"changed_at\":\"now\",\"duration_secs\":30,\
            \"active_truck_number\":null,\"active_truck_status\":null,\"next_truck_number\":null,\
            \"next_truck_status\":null,\"queue_trucks\":null,\"queue_gates\":null}\n\n: keep-alive\n\n";
        let bytes = message.as_bytes();
        for split in 0..bytes.len() {
            let mut buffer = bytes[..split].to_vec();
            let mut found = take_alerts(&mut buffer);
            buffer.extend_from_slice(&bytes[split..]);
            found.extend(take_alerts(&mut buffer));
            assert_eq!(found.len(), 1, "split at {split}");
            assert_eq!(found[0].truck_number, "GJ 05 \u{0a97}");
        }
    }
}
