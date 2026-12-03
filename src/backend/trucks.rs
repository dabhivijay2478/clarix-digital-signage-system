use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, SecondsFormat, TimeZone, Utc};
use rusqlite::{params, OptionalExtension};
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::{models::{ActiveTruck, TruckDispatchSummary}, state::AppCore};

static QUEUE_LOCK: Mutex<()> = Mutex::new(());

/// Hold while reading the queue, changing it and saving it, so that the desktop
/// and a phone cannot overwrite each other's change.
pub fn lock_queue() -> MutexGuard<'static, ()> {
    QUEUE_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn save_dispatched_truck(pool: &crate::db::DbPool, truck: &ActiveTruck) -> Result<(), String> {
    let conn = pool.get().map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT OR REPLACE INTO dispatched_trucks (
            id, registration_number, gate_no,
            waiting_at, loading_at, in_at, out_at, created_at, loading_duration
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            truck.id,
            truck.registration_number,
            truck.gate_no,
            truck.waiting_at,
            truck.loading_at,
            truck.in_at,
            truck.out_at,
            truck.created_at,
            truck.loading_duration
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn get_active_trucks(pool: &crate::db::DbPool) -> Result<Vec<ActiveTruck>, String> {
    let conn = pool.get().map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare(
            "SELECT id, registration_number, gate_no,
                    waiting_at, loading_at, in_at, out_at, created_at, loading_duration
             FROM active_trucks
             ORDER BY order_index ASC, created_at ASC"
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            let waiting_at: Option<String> = row.get(3)?;
            let loading_at: Option<String> = row.get(4)?;
            let in_at: Option<String> = row.get(5)?;
            let out_at: Option<String> = row.get(6)?;
            Ok(ActiveTruck {
                id: row.get(0)?,
                registration_number: row.get(1)?,
                gate_no: row.get(2)?,
                is_waiting: waiting_at.is_some(),
                is_loading: loading_at.is_some(),
                is_in: in_at.is_some(),
                is_out: out_at.is_some(),
                waiting_at,
                loading_at,
                in_at,
                out_at,
                created_at: row.get(7)?,
                loading_duration: row.get(8)?,
            })
        })
        .map_err(|e| e.to_string())?;

    let mut trucks = Vec::new();
    for truck in rows {
        trucks.push(truck.map_err(|e| e.to_string())?);
    }
    Ok(trucks)
}

/// Replaces the queue and records what changed and who changed it.
pub fn save_active_trucks(
    pool: &crate::db::DbPool,
    trucks: Vec<ActiveTruck>,
    actor: &str,
) -> Result<(), String> {
    let mut conn = pool.get().map_err(|e| e.to_string())?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let before = queue_entries(&tx)?;
    let after: Vec<QueueEntry> = trucks.iter().map(QueueEntry::from).collect();
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    for (entry, action) in queue_changes(&before, &after) {
        tx.execute(
            "INSERT INTO truck_events (truck_id, registration_number, gate_no, action, actor, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![entry.id, entry.registration_number, entry.gate_no, action, actor, now],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.execute("DELETE FROM active_trucks", [])
        .map_err(|e| e.to_string())?;
    // Details of a truck that left without being dispatched are not kept.
    for gone in before.iter().filter(|o| !after.iter().any(|n| n.id == o.id)) {
        tx.execute(
            "DELETE FROM truck_details WHERE truck_id = ?1
             AND truck_id NOT IN (SELECT id FROM dispatched_trucks)",
            params![gone.id],
        )
        .map_err(|e| e.to_string())?;
    }

    {
        let mut stmt = tx
            .prepare(
                "INSERT INTO active_trucks (
                    id, registration_number, gate_no,
                    waiting_at, loading_at, in_at, out_at, created_at, order_index, loading_duration
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )
            .map_err(|e| e.to_string())?;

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
            ])
            .map_err(|e| e.to_string())?;
        }
    }

    tx.commit().map_err(|e| e.to_string())?;
    Ok(())
}

/// The parts of a queued truck that the activity record compares.
struct QueueEntry {
    id: String,
    registration_number: String,
    gate_no: Option<String>,
    status: &'static str,
}

fn status_name(waiting: bool, loading: bool, out: bool) -> &'static str {
    if out {
        "Loading out"
    } else if loading {
        "Loading in"
    } else if waiting {
        "Waiting"
    } else {
        "Registered"
    }
}

impl From<&ActiveTruck> for QueueEntry {
    fn from(truck: &ActiveTruck) -> Self {
        Self {
            id: truck.id.clone(),
            registration_number: truck.registration_number.clone(),
            gate_no: truck.gate_no.clone(),
            status: status_name(
                truck.waiting_at.is_some(),
                truck.loading_at.is_some(),
                truck.out_at.is_some(),
            ),
        }
    }
}

fn queue_entries(conn: &rusqlite::Connection) -> Result<Vec<QueueEntry>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT id, registration_number, gate_no,
                    waiting_at IS NOT NULL, loading_at IS NOT NULL, out_at IS NOT NULL
             FROM active_trucks ORDER BY order_index ASC, created_at ASC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(QueueEntry {
                id: row.get(0)?,
                registration_number: row.get(1)?,
                gate_no: row.get(2)?,
                status: status_name(row.get(3)?, row.get(4)?, row.get(5)?),
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

fn gate_label(gate: &Option<String>) -> String {
    gate.as_deref().unwrap_or("none").to_uppercase()
}

/// One entry per thing that differs between two versions of the queue.
fn queue_changes<'a>(
    before: &'a [QueueEntry],
    after: &'a [QueueEntry],
) -> Vec<(&'a QueueEntry, String)> {
    let mut changes = Vec::new();
    for new in after {
        let Some(old) = before.iter().find(|old| old.id == new.id) else {
            changes.push((new, "Added".to_string()));
            continue;
        };
        if old.registration_number != new.registration_number {
            changes.push((new, format!("Number changed from {}", old.registration_number)));
        }
        if old.gate_no != new.gate_no {
            let from = gate_label(&old.gate_no);
            changes.push((new, format!("Gate {from} to {}", gate_label(&new.gate_no))));
        }
        if old.status != new.status {
            changes.push((new, format!("{} to {}", old.status, new.status)));
        }
    }
    for old in before {
        if !after.iter().any(|new| new.id == old.id) {
            changes.push((old, "Removed".to_string()));
        }
    }
    // Order, compared only among trucks present in both versions.
    let kept_before = before.iter().filter(|o| after.iter().any(|n| n.id == o.id));
    let kept_after = after.iter().filter(|n| before.iter().any(|o| o.id == n.id));
    for (old, new) in kept_before.zip(kept_after) {
        if old.id != new.id {
            changes.push((new, "Queue position changed".to_string()));
        }
    }
    changes
}

#[derive(Debug, Clone)]
pub struct TruckEvent {
    pub registration_number: String,
    pub gate_no: Option<String>,
    pub action: String,
    pub actor: String,
    pub at: String,
}

/// Newest first.
pub fn recent_truck_events(
    pool: &crate::db::DbPool,
    limit: usize,
) -> Result<Vec<TruckEvent>, String> {
    let conn = pool.get().map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare(
            "SELECT registration_number, gate_no, action, actor, at
             FROM truck_events ORDER BY id DESC LIMIT ?1",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([limit as i64], |row| {
            Ok(TruckEvent {
                registration_number: row.get(0)?,
                gate_no: row.get(1)?,
                action: row.get(2)?,
                actor: row.get(3)?,
                at: row.get(4)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

// ── Gate entry details ─────────────────────────────────────────────────────

#[derive(Debug, Default, Clone, PartialEq)]
pub struct TruckDetails {
    pub driver_phone: String,
    pub transporter: String,
    pub purpose: String,
}

impl TruckDetails {
    /// Trimmed copy. Every field is optional; a phone number, when given, must
    /// look like one.
    pub fn cleaned(&self) -> Result<Self, String> {
        let phone = self.driver_phone.trim();
        let digits = phone.chars().filter(char::is_ascii_digit).count();
        let allowed = phone
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | ' ' | '-'));
        if !phone.is_empty() && !(allowed && (7..=15).contains(&digits)) {
            return Err("Driver phone should have 7 to 15 digits".to_string());
        }
        Ok(Self {
            driver_phone: phone.to_string(),
            transporter: self.transporter.trim().to_string(),
            purpose: self.purpose.trim().to_string(),
        })
    }
}

pub fn truck_details(
    pool: &crate::db::DbPool,
    truck_id: &str,
) -> Result<TruckDetails, String> {
    let conn = pool.get().map_err(|e| e.to_string())?;
    conn.query_row(
        "SELECT driver_phone, transporter, purpose FROM truck_details WHERE truck_id = ?1",
        params![truck_id],
        |row| {
            Ok(TruckDetails {
                driver_phone: row.get(0)?,
                transporter: row.get(1)?,
                purpose: row.get(2)?,
            })
        },
    )
    .optional()
    .map(Option::unwrap_or_default)
    .map_err(|e| e.to_string())
}

/// Transporter name per truck id, for searching the queue.
pub fn transporters(pool: &crate::db::DbPool) -> Result<HashMap<String, String>, String> {
    let conn = pool.get().map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare(
            "SELECT truck_id, transporter FROM truck_details
             WHERE truck_id IN (SELECT id FROM active_trucks)",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

/// Stores the details of a queued truck. Pass `edited_by` when an existing
/// truck is being changed, so the change is recorded.
pub fn save_truck_details(
    pool: &crate::db::DbPool,
    truck_id: &str,
    details: &TruckDetails,
    edited_by: Option<&str>,
) -> Result<(), String> {
    let details = details.cleaned()?;
    if truck_details(pool, truck_id)? == details {
        return Ok(());
    }
    let conn = pool.get().map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT OR REPLACE INTO truck_details (truck_id, driver_phone, transporter, purpose)
         VALUES (?1, ?2, ?3, ?4)",
        params![truck_id, details.driver_phone, details.transporter, details.purpose],
    )
    .map_err(|e| e.to_string())?;
    if let Some(actor) = edited_by {
        conn.execute(
            "INSERT INTO truck_events (truck_id, registration_number, gate_no, action, actor, at)
             SELECT id, registration_number, gate_no, 'Entry details changed', ?2, ?3
             FROM active_trucks WHERE id = ?1",
            params![
                truck_id,
                actor,
                Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
            ],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

const PHONE_KEEP_KEY: &str = "phone_keep_days";

/// How long after dispatch a driver's phone number is kept. 0 keeps it.
pub fn phone_keep_days(pool: &crate::db::DbPool) -> u32 {
    crate::db::setting(pool, PHONE_KEEP_KEY)
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

pub fn set_phone_keep_days(pool: &crate::db::DbPool, days: u32) -> Result<(), String> {
    crate::db::set_setting(pool, PHONE_KEEP_KEY, &days.to_string())
}

/// Blanks the phone numbers of trucks dispatched longer ago than the setting.
pub fn delete_old_phone_numbers(
    pool: &crate::db::DbPool,
    now: DateTime<Utc>,
) -> Result<usize, String> {
    let days = phone_keep_days(pool);
    if days == 0 {
        return Ok(0);
    }
    let cutoff = (now - Duration::days(i64::from(days))).to_rfc3339_opts(SecondsFormat::Millis, true);
    let conn = pool.get().map_err(|e| e.to_string())?;
    conn.execute(
        "UPDATE truck_details SET driver_phone = ''
         WHERE driver_phone != ''
           AND truck_id IN (SELECT id FROM dispatched_trucks WHERE out_at < ?1)",
        params![cutoff],
    )
    .map_err(|e| e.to_string())
}

// ── Long-wait alert ────────────────────────────────────────────────────────

const LONG_WAIT_KEY: &str = "long_wait_minutes";
pub const DEFAULT_LONG_WAIT_MINS: u32 = 60;

/// 0 means the alert is off.
pub fn long_wait_minutes(pool: &crate::db::DbPool) -> u32 {
    crate::db::setting(pool, LONG_WAIT_KEY)
        .and_then(|value| value.parse().ok())
        .unwrap_or(DEFAULT_LONG_WAIT_MINS)
}

pub fn set_long_wait_minutes(pool: &crate::db::DbPool, minutes: u32) -> Result<(), String> {
    crate::db::set_setting(pool, LONG_WAIT_KEY, &minutes.to_string())
}

/// Trucks still waiting after `minutes`, with how long each has waited.
pub fn long_waiting(
    trucks: &[ActiveTruck],
    minutes: u32,
    now: DateTime<Utc>,
) -> Vec<(&ActiveTruck, i64)> {
    if minutes == 0 {
        return Vec::new();
    }
    trucks
        .iter()
        .filter(|t| t.is_waiting && !t.is_loading && !t.is_in && !t.is_out)
        .filter_map(|t| {
            let since = parse_time(t.waiting_at.clone().or_else(|| Some(t.created_at.clone())))?;
            let waited = now.signed_duration_since(since).num_minutes();
            (waited >= i64::from(minutes)).then_some((t, waited))
        })
        .collect()
}

/// Start of a calendar day on this PC's clock.
pub fn local_midnight_utc(day: NaiveDate) -> DateTime<Utc> {
    let midnight = day.and_time(chrono::NaiveTime::MIN);
    Local
        .from_local_datetime(&midnight)
        .earliest()
        .map(|time| time.with_timezone(&Utc))
        .unwrap_or_else(|| Utc.from_utc_datetime(&midnight))
}

pub fn get_truck_dispatch_summary(core: &AppCore) -> Result<TruckDispatchSummary, String> {
    query_truck_dispatch_summary(&core.pool)
}

pub fn query_truck_dispatch_summary(pool: &crate::db::DbPool) -> Result<TruckDispatchSummary, String> {
    let conn = pool.get().map_err(|e| e.to_string())?;
    let now = Utc::now();
    let today = Local::now().date_naive();
    let today_start = local_midnight_utc(today).to_rfc3339_opts(SecondsFormat::Millis, true);
    let last_24h_start = (now - Duration::hours(24)).to_rfc3339();
    let month_start = local_midnight_utc(today.with_day(1).unwrap_or(today))
        .to_rfc3339_opts(SecondsFormat::Millis, true);

    let today: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM dispatched_trucks WHERE out_at IS NOT NULL AND out_at >= ?1",
            params![today_start],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    let last_24h: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM dispatched_trucks WHERE out_at IS NOT NULL AND out_at >= ?1",
            params![last_24h_start],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    let this_month: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM dispatched_trucks WHERE out_at IS NOT NULL AND out_at >= ?1",
            params![month_start],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;

    let mut stmt = conn
        .prepare("SELECT loading_at, out_at FROM dispatched_trucks WHERE loading_at IS NOT NULL AND out_at IS NOT NULL")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
        .map_err(|e| e.to_string())?;
    let mut total_secs = 0i64;
    let mut count = 0i64;
    for row in rows {
        let (loading_at, out_at) = row.map_err(|e| e.to_string())?;
        let Ok(start) = chrono::DateTime::parse_from_rfc3339(&loading_at) else {
            continue;
        };
        let Ok(end) = chrono::DateTime::parse_from_rfc3339(&out_at) else {
            continue;
        };
        let secs = end.signed_duration_since(start).num_seconds();
        if secs >= 0 {
            total_secs += secs;
            count += 1;
        }
    }

    Ok(TruckDispatchSummary {
        today: today as u32,
        last_24h: last_24h as u32,
        this_month: this_month as u32,
        avg_loading_secs: if count > 0 { Some((total_secs / count) as u32) } else { None },
    })
}

// ── Turnaround report ──────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct ReportRow {
    pub registration_number: String,
    pub gate_no: Option<String>,
    pub transporter: String,
    pub purpose: String,
    pub queued_at: Option<DateTime<Utc>>,
    pub loading_at: Option<DateTime<Utc>>,
    pub out_at: DateTime<Utc>,
}

fn secs_between(start: Option<DateTime<Utc>>, end: Option<DateTime<Utc>>) -> Option<i64> {
    let secs = end?.signed_duration_since(start?).num_seconds();
    (secs >= 0).then_some(secs)
}

impl ReportRow {
    pub fn wait_secs(&self) -> Option<i64> {
        secs_between(self.queued_at, self.loading_at)
    }
    pub fn loading_secs(&self) -> Option<i64> {
        secs_between(self.loading_at, Some(self.out_at))
    }
    pub fn total_secs(&self) -> Option<i64> {
        secs_between(self.queued_at, Some(self.out_at))
    }
}

#[derive(Debug, Clone, Default)]
pub struct ReportSummary {
    pub trucks: usize,
    pub avg_wait_secs: Option<i64>,
    pub avg_loading_secs: Option<i64>,
    pub avg_total_secs: Option<i64>,
    pub longest_total_secs: Option<i64>,
}

fn average(values: impl Iterator<Item = i64>) -> Option<i64> {
    let (sum, count) = values.fold((0, 0), |(sum, count), v| (sum + v, count + 1));
    (count > 0).then(|| sum / count)
}

pub fn summarize<'a>(rows: impl Iterator<Item = &'a ReportRow> + Clone) -> ReportSummary {
    ReportSummary {
        trucks: rows.clone().count(),
        avg_wait_secs: average(rows.clone().filter_map(ReportRow::wait_secs)),
        avg_loading_secs: average(rows.clone().filter_map(ReportRow::loading_secs)),
        avg_total_secs: average(rows.clone().filter_map(ReportRow::total_secs)),
        longest_total_secs: rows.filter_map(ReportRow::total_secs).max(),
    }
}

fn parse_time(value: Option<String>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(&value?)
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

/// Trucks dispatched in `[from, to)`, newest first.
pub fn truck_report(
    pool: &crate::db::DbPool,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Vec<ReportRow>, String> {
    let conn = pool.get().map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare(
            "SELECT registration_number, gate_no, created_at, loading_at, out_at,
                    COALESCE(transporter, ''), COALESCE(purpose, '')
             FROM dispatched_trucks LEFT JOIN truck_details ON truck_id = id
             WHERE out_at IS NOT NULL",
        )
        .map_err(|e| e.to_string())?;
    let stored = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut rows = Vec::new();
    for entry in stored {
        let (registration_number, gate_no, queued, loading, out, transporter, purpose) =
            entry.map_err(|e| e.to_string())?;
        let Some(out_at) = parse_time(out) else {
            continue;
        };
        if out_at >= from && out_at < to {
            rows.push(ReportRow {
                registration_number,
                gate_no,
                transporter,
                purpose,
                queued_at: parse_time(queued),
                loading_at: parse_time(loading),
                out_at,
            });
        }
    }
    rows.sort_by(|a, b| b.out_at.cmp(&a.out_at));
    Ok(rows)
}

/// A spreadsheet treats a cell starting with these characters as a formula.
fn csv_text(value: &str) -> String {
    if value.starts_with(['=', '+', '-', '@']) {
        format!("'{value}")
    } else {
        value.to_string()
    }
}

/// Times are on this PC's clock; durations are in minutes.
pub fn report_csv(rows: &[ReportRow]) -> Result<String, String> {
    let time = |t: Option<DateTime<Utc>>| {
        t.map(|t| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_default()
    };
    let minutes = |secs: Option<i64>| {
        secs.map(|s| format!("{:.1}", s as f64 / 60.0))
            .unwrap_or_default()
    };
    let mut writer = csv::Writer::from_writer(Vec::new());
    writer
        .write_record([
            "Truck number",
            "Gate",
            "Transporter",
            "Purpose",
            "Queued",
            "Loading in",
            "Loading out",
            "Waiting (min)",
            "Loading (min)",
            "Total (min)",
        ])
        .map_err(|e| e.to_string())?;
    for row in rows {
        writer
            .write_record([
                csv_text(&row.registration_number),
                csv_text(&row.gate_no.clone().unwrap_or_default().to_uppercase()),
                csv_text(&row.transporter),
                csv_text(&row.purpose),
                time(row.queued_at),
                time(row.loading_at),
                time(Some(row.out_at)),
                minutes(row.wait_secs()),
                minutes(row.loading_secs()),
                minutes(row.total_secs()),
            ])
            .map_err(|e| e.to_string())?;
    }
    let bytes = writer.into_inner().map_err(|e| e.to_string())?;
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db() -> (std::path::PathBuf, crate::db::DbPool) {
        let root = std::env::temp_dir().join(format!("clarix-trucks-{}", uuid::Uuid::new_v4()));
        let pool = crate::db::init_db(root.to_str().unwrap()).unwrap();
        (root, pool)
    }

    fn truck(id: &str, number: &str) -> ActiveTruck {
        ActiveTruck {
            id: id.into(),
            registration_number: number.into(),
            gate_no: Some("d1".into()),
            is_waiting: true,
            is_loading: false,
            is_in: false,
            is_out: false,
            waiting_at: Some("2026-12-03T04:00:00.000Z".into()),
            loading_at: None,
            in_at: None,
            out_at: None,
            created_at: "2026-12-03T04:00:00.000Z".into(),
            loading_duration: None,
        }
    }

    #[test]
    fn queue_changes_are_recorded_with_who_made_them() {
        let (root, pool) = temp_db();
        let mut a = truck("a", "A1");
        let b = truck("b", "B1");
        save_active_trucks(&pool, vec![a.clone(), b.clone()], "guard@x").unwrap();
        // Saving the same queue again records nothing.
        save_active_trucks(&pool, vec![a.clone(), b.clone()], "guard@x").unwrap();
        save_active_trucks(&pool, vec![b.clone(), a.clone()], "dock@x").unwrap();
        a.loading_at = Some("2026-12-03T04:10:00.000Z".into());
        a.gate_no = Some("d2".into());
        save_active_trucks(&pool, vec![a], "dock@x").unwrap();

        let mut events: Vec<String> = recent_truck_events(&pool, 50)
            .unwrap()
            .into_iter()
            .map(|e| format!("{} {} {}", e.actor, e.registration_number, e.action))
            .collect();
        events.reverse();
        assert_eq!(
            events,
            [
                "guard@x A1 Added",
                "guard@x B1 Added",
                "dock@x B1 Queue position changed",
                "dock@x A1 Queue position changed",
                "dock@x A1 Gate D1 to D2",
                "dock@x A1 Waiting to Loading in",
                "dock@x B1 Removed",
            ]
        );
        drop(pool);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn report_covers_the_range_and_averages_the_times() {
        let (root, pool) = temp_db();
        let conn = pool.get().unwrap();
        for (id, number, queued, loading, out) in [
            ("1", "ONE", "04:00", "04:10", "04:40"),
            ("2", "=TWO", "05:00", "05:30", "05:40"),
        ] {
            conn.execute(
                "INSERT INTO dispatched_trucks(id,registration_number,gate_no,created_at,loading_at,out_at)
                 VALUES(?1,?2,'d1',?3,?4,?5)",
                params![
                    id,
                    number,
                    format!("2026-12-03T{queued}:00.000Z"),
                    format!("2026-12-03T{loading}:00.000Z"),
                    format!("2026-12-03T{out}:00.000Z")
                ],
            )
            .unwrap();
        }
        let at = |text: &str| parse_time(Some(text.to_string())).unwrap();
        let rows = truck_report(&pool, at("2026-12-03T00:00:00Z"), at("2026-12-04T00:00:00Z")).unwrap();
        let summary = summarize(rows.iter());
        assert_eq!(summary.trucks, 2);
        assert_eq!(summary.avg_wait_secs, Some(20 * 60));
        assert_eq!(summary.avg_loading_secs, Some(20 * 60));
        assert_eq!(summary.avg_total_secs, Some(40 * 60));
        assert_eq!(summary.longest_total_secs, Some(40 * 60));
        let csv = report_csv(&rows).unwrap();
        assert!(csv.lines().nth(1).unwrap().starts_with("'=TWO,D1,"));
        assert!(csv.lines().nth(2).unwrap().ends_with("10.0,30.0,40.0"));
        // The end of the range is excluded.
        let none = truck_report(&pool, at("2026-12-03T00:00:00Z"), at("2026-12-03T04:40:00Z")).unwrap();
        assert!(none.is_empty());
        drop(conn);
        drop(pool);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn entry_details_follow_the_truck_and_are_dropped_if_it_is_removed() {
        let (root, pool) = temp_db();
        let (a, b) = (truck("a", "A1"), truck("b", "B1"));
        save_active_trucks(&pool, vec![a.clone(), b.clone()], "guard@x").unwrap();
        let details = TruckDetails {
            driver_phone: " +91 98765 43210 ".into(),
            transporter: "Shree Roadlines".into(),
            purpose: "Loading".into(),
        };
        save_truck_details(&pool, "a", &details, None).unwrap();
        save_truck_details(&pool, "b", &details, None).unwrap();
        assert_eq!(truck_details(&pool, "a").unwrap().driver_phone, "+91 98765 43210");
        assert_eq!(recent_truck_events(&pool, 9).unwrap().len(), 2);

        let mut changed = details.clone();
        changed.purpose = "Unloading".into();
        save_truck_details(&pool, "a", &changed, Some("dock@x")).unwrap();
        assert_eq!(recent_truck_events(&pool, 9).unwrap()[0].action, "Entry details changed");

        changed.driver_phone = "call me".into();
        assert!(save_truck_details(&pool, "a", &changed, None).is_err());

        // `a` is dispatched, `b` is simply removed.
        let mut out = a.clone();
        out.out_at = Some("2026-12-03T05:00:00.000Z".into());
        pool.get()
            .unwrap()
            .execute(
                "INSERT INTO dispatched_trucks(id,registration_number,created_at,out_at)
                 VALUES('a','A1',?1,?2)",
                params![out.created_at, out.out_at],
            )
            .unwrap();
        save_active_trucks(&pool, vec![], "guard@x").unwrap();
        assert_eq!(truck_details(&pool, "a").unwrap().transporter, "Shree Roadlines");
        assert_eq!(truck_details(&pool, "b").unwrap(), TruckDetails::default());
        let at = |text: &str| parse_time(Some(text.to_string())).unwrap();
        let rows = truck_report(&pool, at("2026-12-03T00:00:00Z"), at("2026-12-04T00:00:00Z")).unwrap();
        assert_eq!(rows[0].transporter, "Shree Roadlines");
        drop(pool);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn old_phone_numbers_are_deleted_only_when_asked() {
        let (root, pool) = temp_db();
        let details = TruckDetails {
            driver_phone: "9876543210".into(),
            transporter: "Shree".into(),
            ..Default::default()
        };
        for (id, out) in [("old", "2026-10-01T00:00:00.000Z"), ("new", "2026-12-02T00:00:00.000Z")] {
            save_truck_details(&pool, id, &details, None).unwrap();
            pool.get()
                .unwrap()
                .execute(
                    "INSERT INTO dispatched_trucks(id,registration_number,created_at,out_at)
                     VALUES(?1,?1,?2,?2)",
                    params![id, out],
                )
                .unwrap();
        }
        save_truck_details(&pool, "queued", &details, None).unwrap();
        let now = parse_time(Some("2026-12-03T00:00:00Z".into())).unwrap();

        assert_eq!(delete_old_phone_numbers(&pool, now).unwrap(), 0, "off by default");
        set_phone_keep_days(&pool, 30).unwrap();
        assert_eq!(delete_old_phone_numbers(&pool, now).unwrap(), 1);
        assert_eq!(truck_details(&pool, "old").unwrap().driver_phone, "");
        assert_eq!(truck_details(&pool, "old").unwrap().transporter, "Shree");
        assert_eq!(truck_details(&pool, "new").unwrap().driver_phone, "9876543210");
        assert_eq!(truck_details(&pool, "queued").unwrap().driver_phone, "9876543210");
        drop(pool);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn only_trucks_still_waiting_past_the_limit_are_flagged() {
        let waiting = truck("a", "A1");
        let mut loading = truck("b", "B1");
        loading.is_loading = true;
        let trucks = vec![waiting, loading];
        let at = |text: &str| parse_time(Some(text.to_string())).unwrap();
        assert!(long_waiting(&trucks, 60, at("2026-12-03T04:59:00Z")).is_empty());
        let late = long_waiting(&trucks, 60, at("2026-12-03T05:15:00Z"));
        assert_eq!(late.len(), 1);
        assert_eq!((late[0].0.id.as_str(), late[0].1), ("a", 75));
        assert!(long_waiting(&trucks, 0, at("2026-12-03T09:00:00Z")).is_empty());

        let (root, pool) = temp_db();
        assert_eq!(long_wait_minutes(&pool), DEFAULT_LONG_WAIT_MINS);
        set_long_wait_minutes(&pool, 45).unwrap();
        assert_eq!(long_wait_minutes(&pool), 45);
        drop(pool);
        let _ = std::fs::remove_dir_all(root);
    }
}
