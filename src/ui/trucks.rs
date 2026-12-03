use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, SecondsFormat, Utc};

use crate::app::{Toast, ToastKind};
use crate::models::{ActiveTruck, TruckDispatchSummary, TruckScreenAlert};
use crate::state::{AppCore, GateConfig};
use crate::theme;
use crate::ui::widgets;

use std::path::PathBuf;

use crate::backend::screens::{force_sync_screen_with, get_screens};
use crate::backend::trucks::{
    get_active_trucks, lock_queue, long_wait_minutes, long_waiting, save_active_trucks,
    save_dispatched_truck, save_truck_details, transporters, truck_details, TruckDetails,
};
use crate::db::DbPool;
use crate::lan::server::{SyncEventBus, TruckAlertBus};
use crate::state::{load_gate_store, DEFAULT_GATE_CAPACITY, MAX_GATE_CAPACITY};

pub const DEFAULT_GATE_LOADING_MINS: u32 = 30;
const REPORT_TAB: &str = "report";
const ACTIVITY_TAB: &str = "activity";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TruckField {
    Waiting,
    Loading,
    Out,
}

/// (status key, label) — mirrors `lib/truck-alerts.ts`.
pub(crate) fn truck_status(truck: &ActiveTruck) -> (&'static str, &'static str) {
    if truck.is_out {
        ("out", "Loading Out.")
    } else if truck.is_loading || truck.is_in {
        ("loading", "Loading in.")
    } else if truck.is_waiting {
        ("waiting", "Waiting")
    } else {
        ("registered", "Registered")
    }
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn parse_iso(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .map(|dt| dt.with_timezone(&Utc))
        .ok()
}

/// Status field transition with cascade — ported from the previous zustand
/// `updateTruckChecks`; timestamps follow the same rules (waiting⇄loading share
/// both timestamps; unchecking cascades later flags off).
fn apply_status_field(truck: &mut ActiveTruck, field: TruckField, value: bool, timestamp: &str) {
    match field {
        TruckField::Waiting => truck.is_waiting = value,
        // `is_loading` and `is_in` are one concept (both timestamps set together).
        TruckField::Loading => {
            truck.is_loading = value;
            truck.is_in = value;
        }
        TruckField::Out => truck.is_out = value,
    }

    if value {
        match field {
            TruckField::Waiting => truck.waiting_at = Some(timestamp.to_string()),
            TruckField::Loading => {
                truck.loading_at = Some(timestamp.to_string());
                truck.in_at = Some(timestamp.to_string());
            }
            TruckField::Out => {
                truck.out_at = Some(timestamp.to_string());
                if let Some(start) = truck.loading_at.as_deref().and_then(parse_iso) {
                    if let Ok(end) = DateTime::parse_from_rfc3339(timestamp) {
                        let secs = end.signed_duration_since(start).num_seconds().max(0);
                        truck.loading_duration = Some(secs);
                    }
                }
            }
        }
    } else {
        match field {
            TruckField::Waiting => {
                truck.waiting_at = None;
                truck.is_loading = false;
                truck.loading_at = None;
                truck.is_in = false;
                truck.in_at = None;
                truck.is_out = false;
                truck.out_at = None;
                truck.loading_duration = None;
            }
            TruckField::Loading => {
                truck.is_loading = false;
                truck.loading_at = None;
                truck.is_in = false;
                truck.in_at = None;
                truck.is_out = false;
                truck.out_at = None;
                truck.loading_duration = None;
            }
            TruckField::Out => {
                truck.out_at = None;
                truck.loading_duration = None;
            }
        }
    }
}

/// Index of a truck among the not-out trucks of its gate (by `order_index`),
/// or -1 when unknown.
fn gate_queue_index(trucks: &[ActiveTruck], truck_id: &str) -> i32 {
    let Some(truck) = trucks.iter().find(|t| t.id == truck_id) else {
        return -1;
    };
    let gate = truck.gate_no.clone().unwrap_or_default().to_lowercase();
    if gate.is_empty() {
        return -1;
    }
    trucks
        .iter()
        .filter(|t| !t.is_out && t.gate_no.clone().unwrap_or_default().to_lowercase() == gate)
        .position(|t| t.id == truck_id)
        .map(|index| index as i32)
        .unwrap_or(-1)
}

fn gate_loading_mins(gates: &[GateConfig], gate_no: &Option<String>) -> u32 {
    let key = gate_no.clone().unwrap_or_default().to_lowercase();
    if key.is_empty() {
        return DEFAULT_GATE_LOADING_MINS;
    }
    let configured = gates
        .iter()
        .find(|gate| gate.number.trim().to_lowercase() == key)
        .map(|gate| gate.loading_duration_mins)
        .filter(|mins| *mins > 0)
        .unwrap_or(DEFAULT_GATE_LOADING_MINS);
    if configured < 1 {
        1
    } else {
        configured
    }
}

/// Expected wait until this truck enters a bay (port of `truck-queue.ts`).
fn estimated_wait_mins(trucks: &[ActiveTruck], truck_id: &str, gates: &[GateConfig]) -> u32 {
    let truck = match trucks.iter().find(|t| t.id == truck_id) {
        Some(truck) => truck,
        None => return 0,
    };
    let index = gate_queue_index(trucks, truck_id);
    if index < 0 {
        return 0;
    }
    let cycles_ahead = index as usize / gate_capacity(gates, &truck.gate_no);
    cycles_ahead as u32 * gate_loading_mins(gates, &truck.gate_no)
}

fn format_queue_duration(mins: u32) -> String {
    if mins == 0 {
        return "Now".to_string();
    }
    let rounded = mins;
    if rounded < 60 {
        return format!("{rounded} min");
    }
    let hours = rounded / 60;
    let remaining = rounded % 60;
    if remaining > 0 {
        format!("{hours}h {remaining}m")
    } else {
        format!("{hours}h")
    }
}

/// "hh:mm" elapsed between a stored timestamp and now, or "—".
fn format_since(value: Option<&str>) -> String {
    let Some(value) = value else {
        return "—".to_string();
    };
    let Some(start) = parse_iso(value) else {
        return "—".to_string();
    };
    let minutes = (Utc::now().signed_duration_since(start))
        .num_minutes()
        .max(0);
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

fn format_duration_secs(secs: Option<i64>) -> String {
    let Some(secs) = secs else {
        return "—".to_string();
    };
    if secs < 0 {
        return "—".to_string();
    }
    let minutes = secs / 60;
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

fn normalize_import_key(value: &str) -> String {
    value
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect::<String>()
        .trim_matches('_')
        .to_string()
}

const REG_KEYS: [&str; 9] = [
    "registration_number",
    "registration",
    "reg_no",
    "reg_number",
    "vehicle_no",
    "vehicle_number",
    "truck_no",
    "truck_number",
    "number",
];
const GATE_KEYS: [&str; 4] = ["gate_no", "gate", "gate_number", "gateno"];
const PHONE_KEYS: [&str; 4] = ["driver_phone", "driver_mobile", "phone", "mobile"];
const TRANSPORTER_KEYS: [&str; 3] = ["transporter", "transporter_name", "transport"];
const PURPOSE_KEYS: [&str; 1] = ["purpose"];

#[derive(Debug, Clone)]
struct ImportRow {
    reg: String,
    gate: String,
    details: TruckDetails,
}

/// `None` for a line without a truck number.
fn import_row(row: &serde_json::Map<String, serde_json::Value>) -> Option<ImportRow> {
    let reg = lookup_field(row, &REG_KEYS);
    (!reg.is_empty()).then(|| ImportRow {
        reg,
        gate: lookup_field(row, &GATE_KEYS),
        details: TruckDetails {
            driver_phone: lookup_field(row, &PHONE_KEYS),
            transporter: lookup_field(row, &TRANSPORTER_KEYS),
            purpose: lookup_field(row, &PURPOSE_KEYS),
        },
    })
}

fn lookup_field(row: &serde_json::Map<String, serde_json::Value>, keys: &[&str]) -> String {
    for key in keys {
        let normalized = normalize_import_key(key);
        for (row_key, value) in row {
            if normalize_import_key(row_key) == normalized {
                let text = match value {
                    serde_json::Value::String(text) => text.trim().to_string(),
                    serde_json::Value::Number(n) => n.to_string(),
                    serde_json::Value::Bool(b) => b.to_string(),
                    _ => String::new(),
                };
                if !text.is_empty() {
                    return text;
                }
            }
        }
    }
    String::new()
}

/// Pending UI events collected during the draw pass, applied after it.
// ── Queue actions shared with the phone page ───────────────────────────────

pub(crate) struct QueueContext<'a> {
    pub pool: &'a DbPool,
    pub events: &'a SyncEventBus,
    pub alerts: &'a TruckAlertBus,
    pub config_dir: &'a PathBuf,
    /// Written into the activity record.
    pub actor: &'a str,
}

/// How many trucks may move at once at this gate (2 unless configured).
fn gate_capacity(gates: &[GateConfig], gate_no: &Option<String>) -> usize {
    let key = gate_no.clone().unwrap_or_default().to_lowercase();
    gates
        .iter()
        .find(|gate| gate.number.trim().to_lowercase() == key)
        .map(|gate| gate.capacity)
        .unwrap_or(DEFAULT_GATE_CAPACITY)
        .clamp(1, MAX_GATE_CAPACITY) as usize
}

/// Gate capacity rule: only the trucks at the front of a gate may move on.
fn near_front(trucks: &[ActiveTruck], truck: &ActiveTruck, gates: &[GateConfig]) -> bool {
    gate_queue_index(trucks, &truck.id) < gate_capacity(gates, &truck.gate_no) as i32
}

pub(crate) fn can_load(trucks: &[ActiveTruck], truck: &ActiveTruck, gates: &[GateConfig]) -> bool {
    !truck.is_out && truck.is_waiting && near_front(trucks, truck, gates)
}

pub(crate) fn can_dispatch(
    trucks: &[ActiveTruck],
    truck: &ActiveTruck,
    gates: &[GateConfig],
) -> bool {
    !truck.is_out && truck.is_loading && near_front(trucks, truck, gates)
}

/// Ticks or unticks one status on the stored queue. `Ok(None)` means there was
/// nothing to do: the truck is gone, already out or already in that state.
pub(crate) fn change_status(
    ctx: &QueueContext,
    id: &str,
    field: TruckField,
    value: bool,
) -> Result<Option<ActiveTruck>, String> {
    let _lock = lock_queue();
    let mut trucks = get_active_trucks(ctx.pool)?;
    let Some(index) = trucks.iter().position(|t| t.id == id && !t.is_out) else {
        return Ok(None);
    };
    let before = trucks[index].clone();
    let mut after = before.clone();
    apply_status_field(&mut after, field, value, &now_iso());
    if after.is_waiting == before.is_waiting
        && after.is_loading == before.is_loading
        && after.is_in == before.is_in
        && after.is_out == before.is_out
    {
        return Ok(None);
    }
    let gates = load_gate_store(ctx.config_dir).gates;
    let allowed = match field {
        _ if !value => true,
        TruckField::Waiting => true,
        TruckField::Loading => can_load(&trucks, &before, &gates),
        TruckField::Out => can_dispatch(&trucks, &before, &gates),
    };
    if !allowed {
        return Err("This truck cannot be moved yet".to_string());
    }

    trucks[index] = after.clone();
    if value && field == TruckField::Out {
        save_dispatched_truck(ctx.pool, &after)
            .map_err(|error| format!("Dispatch record failed: {error}"))?;
    }
    save_active_trucks(ctx.pool, trucks.clone(), ctx.actor)?;

    if truck_status(&before).0 != truck_status(&after).0 {
        publish_status_alert(ctx, &trucks, &after);
        // Ask every paired player to resync immediately.
        if let Ok(screens) = get_screens(ctx.pool) {
            for screen in screens.iter().filter(|s| s.pairing_status == "paired") {
                let _ = force_sync_screen_with(ctx.pool, ctx.events, &screen.id);
            }
        }
    }
    Ok(Some(after))
}

/// Adds a waiting truck at the end of the queue.
pub(crate) fn add_truck(
    ctx: &QueueContext,
    number: &str,
    gate: &str,
    details: &TruckDetails,
    refuse_duplicate: bool,
) -> Result<ActiveTruck, String> {
    let details = details.cleaned()?;
    let plain = |text: &str| {
        text.chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_uppercase()
    };
    let _lock = lock_queue();
    let mut trucks = get_active_trucks(ctx.pool)?;
    if refuse_duplicate
        && trucks
            .iter()
            .any(|t| !t.is_out && plain(&t.registration_number) == plain(number))
    {
        return Err("This truck is already in the queue".to_string());
    }
    let now = now_iso();
    let truck = ActiveTruck {
        id: uuid::Uuid::new_v4().to_string(),
        registration_number: number.trim().to_string(),
        gate_no: Some(gate.trim().to_lowercase()),
        is_waiting: true,
        is_loading: false,
        is_in: false,
        is_out: false,
        waiting_at: Some(now.clone()),
        loading_at: None,
        in_at: None,
        out_at: None,
        created_at: now,
        loading_duration: None,
    };
    trucks.push(truck.clone());
    save_active_trucks(ctx.pool, trucks, ctx.actor)?;
    save_truck_details(ctx.pool, &truck.id, &details, None)?;
    Ok(truck)
}

/// Tells gate screens and announcers where this truck now stands.
fn publish_status_alert(ctx: &QueueContext, trucks: &[ActiveTruck], preview: &ActiveTruck) {
    let gates = load_gate_store(ctx.config_dir).gates;
    let gate_val = preview.gate_no.clone().unwrap_or_default().to_lowercase();
    let gate_trucks: Vec<&ActiveTruck> = trucks
        .iter()
        .filter(|t| t.gate_no.clone().unwrap_or_default().to_lowercase() == gate_val)
        .collect();
    let active = gate_trucks
        .iter()
        .find(|t| (t.is_loading || t.is_in) && !t.is_out)
        .copied();
    let next = gate_trucks
        .iter()
        .find(|t| t.is_waiting && !t.is_loading && !t.is_in && !t.is_out)
        .copied();
    let alert = TruckScreenAlert {
        id: uuid::Uuid::new_v4().to_string(),
        truck_id: preview.id.clone(),
        truck_number: preview.registration_number.clone(),
        gate: preview.gate_no.clone(),
        status: truck_status(preview).0.to_string(),
        status_label: truck_status(preview).1.to_string(),
        changed_at: now_iso(),
        duration_secs: 30,
        active_truck_number: active.map(|t| t.registration_number.clone()),
        active_truck_status: active.map(|t| truck_status(t).1.to_string()),
        next_truck_number: next.map(|t| t.registration_number.clone()),
        next_truck_status: next.map(|t| truck_status(t).1.to_string()),
        queue_trucks: Some(
            trucks
                .iter()
                .map(|t| serde_json::to_value(t).unwrap_or_default())
                .collect::<Vec<_>>(),
        ),
        queue_gates: Some(
            gates
                .iter()
                .map(|gate| {
                    serde_json::json!({
                        "number": gate.number,
                        "loadingDurationMins": gate.loading_duration_mins,
                    })
                })
                .collect::<Vec<_>>(),
        ),
    };
    // An error only means nothing is listening.
    let _ = ctx.alerts.0.send(alert);
}

#[derive(Debug)]
enum PendingAction {
    Change(String, TruckField, bool),
    Move(String, bool),
    Delete(String),
    OpenDetails(String),
    OpenEdit(String),
}

struct RowData {
    truck: ActiveTruck,
    status_label: &'static str,
    can_move_up: bool,
    can_move_down: bool,
    can_loading: bool,
    can_out: bool,
    wait_label: String,
}

pub struct TrucksPage {
    /// E-mail of the signed-in user, written into the activity record.
    pub actor: String,
    report: super::truck_report::TruckReportView,
    trucks: Vec<ActiveTruck>,
    summary: Option<TruckDispatchSummary>,
    gates: Vec<GateConfig>,
    search: String,
    gate_tab: String,
    show_add: bool,
    editing: Option<String>,
    f_reg_no: String,
    f_gate_no: String,
    f_details: TruckDetails,
    transporters: HashMap<String, String>,
    long_wait_mins: u32,
    import_preview: Option<Vec<ImportRow>>,
    details: Option<String>,
    last_refresh: Instant,
    loaded_once: bool,
}

impl Default for TrucksPage {
    fn default() -> Self {
        Self {
            actor: String::new(),
            report: Default::default(),
            trucks: Vec::new(),
            summary: None,
            gates: Vec::new(),
            search: String::new(),
            gate_tab: "all".to_string(),
            show_add: false,
            editing: None,
            f_reg_no: String::new(),
            f_gate_no: String::new(),
            f_details: Default::default(),
            transporters: Default::default(),
            long_wait_mins: 0,
            import_preview: None,
            details: None,
            last_refresh: Instant::now() - Duration::from_secs(3600),
            loaded_once: false,
        }
    }
}

impl TrucksPage {
    pub fn show(&mut self, ui: &mut egui::Ui, core: &Arc<AppCore>, toasts: &mut Vec<Toast>) {
        if widgets::should_refresh(self.last_refresh, Duration::from_secs(5)) || !self.loaded_once {
            self.last_refresh = Instant::now();
            self.loaded_once = true;
            self.refresh(core);
        }

        let mut actions: Vec<PendingAction> = Vec::new();

        theme::heading(ui, "Truck token");
        theme::muted(
            ui,
            "Queue trucks per gate; tokens broadcast to gate token screens in real time.",
        );
        ui.add_space(10.0);

        // ── Stats ───────────────────────────────────────────────────────────
        let total_active = self.trucks.iter().filter(|t| !t.is_out).count();
        let waiting_count = self
            .trucks
            .iter()
            .filter(|t| t.is_waiting && !t.is_out)
            .count();
        let loading_count = self
            .trucks
            .iter()
            .filter(|t| t.is_loading && !t.is_out)
            .count();
        let dispatched_today = self.summary.as_ref().map(|s| s.today).unwrap_or(0);
        let this_month = self.summary.as_ref().map(|s| s.this_month).unwrap_or(0);

        widgets::stat_grid(
            ui,
            &[
                (
                    "Total active",
                    total_active.to_string(),
                    theme::tokens(ui).green,
                ),
                (
                    "Waiting",
                    waiting_count.to_string(),
                    theme::tokens(ui).amber,
                ),
                (
                    "Loading",
                    loading_count.to_string(),
                    theme::tokens(ui).primary,
                ),
                (
                    "Dispatched today",
                    dispatched_today.to_string(),
                    theme::tokens(ui).green,
                ),
                (
                    "This month",
                    this_month.to_string(),
                    theme::tokens(ui).primary,
                ),
            ],
            5,
        );
        let late = long_waiting(&self.trucks, self.long_wait_mins, Utc::now());
        if !late.is_empty() {
            let mut names: Vec<String> = late
                .iter()
                .take(5)
                .map(|(t, mins)| format!("{} ({mins} min)", t.registration_number))
                .collect();
            if late.len() > 5 {
                names.push(format!("and {} more", late.len() - 5));
            }
            ui.add_space(8.0);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(format!(
                        "Waiting over {} min: {}",
                        self.long_wait_mins,
                        names.join(", ")
                    ))
                    .size(13.0)
                    .strong()
                    .color(theme::tokens(ui).amber),
                )
                .wrap(),
            );
        }
        let late_ids: HashSet<String> = late.iter().map(|(t, _)| t.id.clone()).collect();
        ui.add_space(16.0);

        // ── Gate tabs ───────────────────────────────────────────────────────
        ui.horizontal_wrapped(|ui| {
            let mut draw_tab = |ui: &mut egui::Ui, key: &str, label: &str| {
                let is_selected = self.gate_tab == key;
                if ui
                    .add(egui::Button::selectable(
                        is_selected,
                        egui::RichText::new(label).size(13.5),
                    ))
                    .clicked()
                {
                    self.gate_tab = key.to_string();
                }
            };
            draw_tab(ui, "all", "All Trucks");
            for gate in &self.gates {
                draw_tab(
                    ui,
                    &gate.number,
                    &format!("Gate {}", gate.number.to_uppercase()),
                );
            }
            draw_tab(ui, "dispatched", "Dispatched / Out");
            draw_tab(ui, REPORT_TAB, "Report");
            draw_tab(ui, ACTIVITY_TAB, "Activity");
        });
        ui.add_space(4.0);

        if self.gate_tab == REPORT_TAB {
            self.report.show_report(ui, core, toasts);
            return;
        }
        if self.gate_tab == ACTIVITY_TAB {
            self.report.show_activity(ui, core);
            return;
        }

        // ── Action bar ──────────────────────────────────────────────────────
        ui.horizontal_wrapped(|ui| {
            ui.add_sized(
                [220.0, 34.0],
                egui::TextEdit::singleline(&mut self.search).hint_text(" Search trucks…"),
            );
            theme::muted(ui, &format!("{} shown", self.filtered().len()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::primary_button(ui, "Add truck").clicked() {
                    self.f_reg_no.clear();
                    self.f_details = Default::default();
                    self.f_gate_no = self
                        .gates
                        .first()
                        .map(|gate| gate.number.clone())
                        .unwrap_or_default();
                    self.show_add = true;
                }
                if ui.button("Import CSV or Excel").clicked() {
                    self.start_import(toasts);
                }
            });
        });
        ui.add_space(6.0);

        // ── Truck table ─────────────────────────────────────────────────────
        let rows = self.build_rows();
        if rows.is_empty() {
            widgets::empty_state(
                ui,
                "No trucks yet. Add a truck manually or import a CSV/Excel list.",
            );
        } else {
            widgets::group(ui, |ui| {
            egui::ScrollArea::horizontal()
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.add_space(6.0);
                    egui::Grid::new("trucks-grid")
                        .num_columns(10)
                        .striped(true)
                        .spacing([18.0, 4.0])
                        .min_row_height(36.0)
                        .show(ui, |ui| {
                            for column_label in [
                                "#",
                                "Truck number",
                                "Status",
                                "Queue",
                                "Gate",
                                "Est. wait",
                                "Waiting",
                                "Loading in",
                                "Loading out",
                                "Actions",
                            ] {
                                ui.label(
                                    egui::RichText::new(column_label)
                                        .size(11.0)
                                        .color(theme::tokens(ui).muted),
                                );
                            }
                            ui.end_row();

                            for (row_index, row) in rows.iter().enumerate() {
                                let truck = &row.truck;
                                ui.label(
                                    egui::RichText::new((row_index + 1).to_string())
                                        .size(12.0)
                                        .color(theme::tokens(ui).muted),
                                );

                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(truck.registration_number.clone())
                                                .size(13.0)
                                                .color(theme::tokens(ui).text),
                                        )
                                        .extend(),
                                    );
                                    let sub = if truck.is_out {
                                        egui::RichText::new(format!(
                                            "Dispatched (loaded for {})",
                                            format_duration_secs(truck.loading_duration)
                                        ))
                                        .size(10.5)
                                        .color(theme::tokens(ui).green)
                                    } else if truck.is_loading {
                                        egui::RichText::new(format!(
                                            "Loading for {}",
                                            format_since(truck.loading_at.as_deref())
                                        ))
                                        .size(10.5)
                                        .color(theme::tokens(ui).primary)
                                    } else {
                                        egui::RichText::new(format!(
                                            "Waiting {}",
                                            format_since(truck.waiting_at.as_deref())
                                        ))
                                        .size(10.5)
                                        .color(if late_ids.contains(&truck.id) {
                                            theme::tokens(ui).amber
                                        } else {
                                            theme::tokens(ui).muted
                                        })
                                    };
                                    ui.add(egui::Label::new(sub).extend());
                                });

                                let (status_key, _status_label) = truck_status(truck);
                                let color = match status_key {
                                    "out" => theme::tokens(ui).green,
                                    "loading" => theme::tokens(ui).primary,
                                    "waiting" => theme::tokens(ui).amber,
                                    _ => theme::tokens(ui).muted,
                                };
                                theme::status_dot(ui, color, row.status_label);

                                if row.status_label == "Waiting" {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 0.0;
                                        if ui
                                            .add_enabled_ui(row.can_move_up, |ui| {
                                                super::icons::button(
                                                    ui,
                                                    super::icons::Icon::ArrowUp,
                                                    "Move up in queue",
                                                )
                                            })
                                            .inner
                                            .clicked()
                                        {
                                            actions
                                                .push(PendingAction::Move(truck.id.clone(), true));
                                        }
                                        if ui
                                            .add_enabled_ui(row.can_move_down, |ui| {
                                                super::icons::button(
                                                    ui,
                                                    super::icons::Icon::ArrowDown,
                                                    "Move down in queue",
                                                )
                                            })
                                            .inner
                                            .clicked()
                                        {
                                            actions
                                                .push(PendingAction::Move(truck.id.clone(), false));
                                        }
                                    });
                                } else {
                                    ui.label(
                                        egui::RichText::new("—")
                                            .size(12.0)
                                            .color(theme::tokens(ui).muted),
                                    );
                                }

                                ui.label(
                                    egui::RichText::new(
                                        truck
                                            .gate_no
                                            .clone()
                                            .map(|gate| gate.to_uppercase())
                                            .unwrap_or_else(|| "—".to_string()),
                                    )
                                    .size(12.5)
                                    .color(theme::tokens(ui).text),
                                );
                                ui.label(
                                    egui::RichText::new(&row.wait_label)
                                        .size(12.0)
                                        .color(theme::tokens(ui).muted),
                                );

                                let mut waiting = truck.is_waiting;
                                if widgets::status_checkbox(
                                    ui,
                                    !truck.is_out,
                                    &mut waiting,
                                    &format!("Waiting: {}", truck.registration_number),
                                )
                                .changed()
                                    && waiting != truck.is_waiting
                                {
                                    actions.push(PendingAction::Change(
                                        truck.id.clone(),
                                        TruckField::Waiting,
                                        waiting,
                                    ));
                                }
                                let mut loading = truck.is_loading;
                                if widgets::status_checkbox(
                                    ui,
                                    row.can_loading,
                                    &mut loading,
                                    &format!("Loading in: {}", truck.registration_number),
                                )
                                .changed()
                                    && loading != truck.is_loading
                                {
                                    actions.push(PendingAction::Change(
                                        truck.id.clone(),
                                        TruckField::Loading,
                                        loading,
                                    ));
                                }
                                let mut out = truck.is_out;
                                if widgets::status_checkbox(
                                    ui,
                                    row.can_out,
                                    &mut out,
                                    &format!("Loading out: {}", truck.registration_number),
                                )
                                .changed()
                                    && out != truck.is_out
                                {
                                    actions.push(PendingAction::Change(
                                        truck.id.clone(),
                                        TruckField::Out,
                                        out,
                                    ));
                                }

                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    if super::icons::button(
                                        ui,
                                        super::icons::Icon::Eye,
                                        "View details",
                                    )
                                    .clicked()
                                    {
                                        actions.push(PendingAction::OpenDetails(truck.id.clone()));
                                    }
                                    if !truck.is_out {
                                        if super::icons::button(
                                            ui,
                                            super::icons::Icon::Edit,
                                            "Edit",
                                        )
                                        .clicked()
                                        {
                                            actions.push(PendingAction::OpenEdit(truck.id.clone()));
                                        }
                                        if super::icons::button(
                                            ui,
                                            super::icons::Icon::Delete,
                                            "Delete",
                                        )
                                        .clicked()
                                        {
                                            actions.push(PendingAction::Delete(truck.id.clone()));
                                        }
                                    }
                                });
                                ui.end_row();
                            }
                        });
                    ui.add_space(6.0);
                });
            });
        }

        // ── Windows & applied actions ───────────────────────────────────────
        for action in actions {
            match action {
                PendingAction::Change(id, field, value) => {
                    self.handle_change(core, toasts, &id, field, value)
                }
                PendingAction::Move(id, up) => self.handle_move(core, toasts, &id, up),
                PendingAction::Delete(id) => self.handle_delete(core, toasts, &id),
                PendingAction::OpenDetails(id) => self.details = Some(id),
                PendingAction::OpenEdit(id) => {
                    if let Some(truck) = self.trucks.iter().find(|t| t.id == id) {
                        self.f_reg_no = truck.registration_number.clone();
                        self.f_gate_no = truck.gate_no.clone().unwrap_or_default();
                    }
                    self.f_details = truck_details(&core.pool, &id).unwrap_or_else(|error| {
                        tracing::error!("Failed to read truck details: {error}");
                        Default::default()
                    });
                    self.editing = Some(id);
                }
            }
        }

        if self.show_add {
            self.draw_add_window(ui, core, toasts);
        }
        if self.editing.is_some() {
            self.draw_edit_window(ui, core, toasts);
        }
        if self.details.is_some() {
            self.draw_details_window(ui, core, toasts);
        }
        if self.import_preview.is_some() {
            self.draw_import_window(ui, core, toasts);
        }
    }

    fn filtered(&self) -> Vec<&ActiveTruck> {
        let search = self.search.trim().to_lowercase();
        self.trucks
            .iter()
            .filter(|truck| {
                if !search.is_empty()
                    && !truck.registration_number.to_lowercase().contains(&search)
                    && !truck
                        .gate_no
                        .clone()
                        .unwrap_or_default()
                        .to_lowercase()
                        .contains(&search)
                    && !self
                        .transporters
                        .get(&truck.id)
                        .is_some_and(|name| name.to_lowercase().contains(&search))
                {
                    return false;
                }
                if self.gate_tab == "all" {
                    return true;
                }
                if self.gate_tab == "dispatched" {
                    return truck.is_out;
                }
                !truck.is_out
                    && truck.gate_no.clone().unwrap_or_default().to_lowercase() == self.gate_tab
            })
            .collect()
    }

    fn build_rows(&self) -> Vec<RowData> {
        self.filtered()
            .into_iter()
            .map(|truck| {
                let list_index = self
                    .trucks
                    .iter()
                    .position(|t| t.id == truck.id)
                    .unwrap_or(0);
                let can_move_up = self.trucks[..list_index].iter().any(|t| t.is_waiting);
                let can_move_down = self.trucks[list_index + 1..].iter().any(|t| t.is_waiting);
                let (_, label) = truck_status(truck);
                RowData {
                    truck: truck.clone(),
                    status_label: label,
                    can_move_up,
                    can_move_down,
                    can_loading: can_load(&self.trucks, truck, &self.gates),
                    can_out: can_dispatch(&self.trucks, truck, &self.gates),
                    wait_label: format_queue_duration(if !truck.is_out {
                        estimated_wait_mins(&self.trucks, &truck.id, &self.gates)
                    } else {
                        0
                    }),
                }
            })
            .collect()
    }

    // ── Mutations ───────────────────────────────────────────────────────────

    fn store_details(
        &mut self,
        core: &Arc<AppCore>,
        toasts: &mut Vec<Toast>,
        id: &str,
        edited_by: Option<&str>,
    ) {
        if let Err(error) = save_truck_details(&core.pool, id, &self.f_details, edited_by) {
            toasts.push(Toast::new(
                ToastKind::Error,
                format!("Entry details not saved: {error}"),
            ));
        }
        self.transporters = transporters(&core.pool).unwrap_or_default();
    }

    fn persist(&mut self, core: &Arc<AppCore>) {
        let snapshot = self.trucks.clone();
        if let Err(error) = save_active_trucks(&core.pool, snapshot, &self.actor) {
            tracing::error!("Failed to save active trucks: {error}");
        }
        self.reload_after(core);
    }

    /// Re-reads the queue before changing it, because a phone may have changed it
    /// since the last refresh. Call while holding `lock_queue`.
    fn reload_queue(&mut self, core: &Arc<AppCore>, toasts: &mut Vec<Toast>) -> bool {
        match get_active_trucks(&core.pool) {
            Ok(trucks) => {
                self.trucks = trucks;
                true
            }
            Err(error) => {
                toasts.push(Toast::new(
                    ToastKind::Error,
                    format!("Could not read the queue: {error}"),
                ));
                false
            }
        }
    }

    fn queue_context<'a>(&'a self, core: &'a AppCore) -> QueueContext<'a> {
        QueueContext {
            pool: &core.pool,
            events: &core.events,
            alerts: &core.truck_alerts,
            config_dir: &core.config_dir,
            actor: &self.actor,
        }
    }

    fn reload_after(&mut self, core: &Arc<AppCore>) {
        if let Ok(summary) = crate::backend::trucks::get_truck_dispatch_summary(core) {
            self.summary = Some(summary);
        }
    }

    fn handle_change(
        &mut self,
        core: &Arc<AppCore>,
        toasts: &mut Vec<Toast>,
        id: &str,
        field: TruckField,
        value: bool,
    ) {
        match change_status(&self.queue_context(core), id, field, value) {
            Ok(Some(truck)) if value && field == TruckField::Out => {
                toasts.push(Toast::new(
                    ToastKind::Success,
                    format!(
                        "Truck \"{}\" dispatched and saved to database",
                        truck.registration_number
                    ),
                ));
            }
            Ok(_) => {}
            Err(error) => toasts.push(Toast::new(ToastKind::Error, error)),
        }
        self.refresh(core);
    }

    fn call_again(&mut self, core: &Arc<AppCore>, toasts: &mut Vec<Toast>, id: &str) {
        if !self.reload_queue(core, toasts) {
            return;
        }
        let Some(truck) = self.trucks.iter().find(|t| t.id == id && !t.is_out) else {
            return;
        };
        publish_status_alert(&self.queue_context(core), &self.trucks, truck);
        toasts.push(Toast::new(ToastKind::Info, "Truck called again"));
    }

    fn print_pass(&self, core: &Arc<AppCore>, toasts: &mut Vec<Toast>, id: &str) {
        use crate::backend::gate_pass;
        let Some(truck) = self.trucks.iter().find(|t| t.id == id) else {
            return;
        };
        let printed = truck_details(&core.pool, id)
            .and_then(|details| gate_pass::write_gate_pass(&core.config_dir, truck, &details))
            .and_then(|path| gate_pass::open_with_system(&path));
        toasts.push(match printed {
            Ok(()) => Toast::new(ToastKind::Info, "Gate pass opened for printing"),
            Err(error) => Toast::new(ToastKind::Error, format!("Gate pass failed: {error}")),
        });
    }

    fn handle_move(&mut self, core: &Arc<AppCore>, toasts: &mut Vec<Toast>, id: &str, up: bool) {
        let _lock = lock_queue();
        if !self.reload_queue(core, toasts) {
            return;
        }
        let Some(index) = self.trucks.iter().position(|t| t.id == id) else {
            return;
        };
        let mut range: Box<dyn std::iter::Iterator<Item = usize>> = if up {
            Box::new((0..index).rev())
        } else {
            Box::new(index + 1..self.trucks.len())
        };
        let target = range.find(|i| self.trucks[*i].is_waiting);
        if let Some(target) = target {
            self.trucks.swap(index, target);
            self.persist(core);
            toasts.push(Toast::new(ToastKind::Info, "Queue order updated"));
        }
    }

    fn handle_delete(&mut self, core: &Arc<AppCore>, toasts: &mut Vec<Toast>, id: &str) {
        let _lock = lock_queue();
        if !self.reload_queue(core, toasts) {
            return;
        }
        if let Some(index) = self.trucks.iter().position(|t| t.id == id && !t.is_out) {
            let removed = self.trucks.remove(index);
            self.persist(core);
            toasts.push(Toast::new(
                ToastKind::Info,
                format!("Truck \"{}\" removed", removed.registration_number),
            ));
        }
    }

    // ── Windows ─────────────────────────────────────────────────────────────

    fn truck_form(
        ui: &mut egui::Ui,
        page_gates: &[GateConfig],
        reg: &mut String,
        gate: &mut String,
    ) {
        widgets::labeled_text(ui, "Truck number", reg, "MH-01-AB-1234");
        if page_gates.is_empty() {
            widgets::labeled_text(ui, "Gate", gate, "e.g., d1");
        } else {
            let selected = page_gates
                .iter()
                .find(|g| g.number == gate.to_lowercase())
                .map(|g| g.number.clone())
                .unwrap_or_default();
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new("Gate")
                        .size(13.0)
                        .color(theme::tokens(ui).muted),
                );
                egui::ComboBox::from_id_salt("truck-gate-select")
                    .width(180.0)
                    .selected_text(if selected.is_empty() {
                        "Select gate"
                    } else {
                        &selected
                    })
                    .show_ui(ui, |ui| {
                        for gate_config in page_gates {
                            let mut choice = gate.to_lowercase();
                            if ui
                                .selectable_value(
                                    &mut choice,
                                    gate_config.number.to_lowercase(),
                                    gate_config.number.to_uppercase(),
                                )
                                .changed()
                            {
                                *gate = choice;
                            }
                        }
                    });
            });
        }
    }

    /// Optional gate entry details, shared by the add and edit dialogs.
    fn details_form(ui: &mut egui::Ui, details: &mut TruckDetails) {
        widgets::labeled_text(ui, "Driver phone (optional)", &mut details.driver_phone, "98765 43210");
        widgets::labeled_text(ui, "Transporter (optional)", &mut details.transporter, "Company name");
        widgets::labeled_text(ui, "Purpose (optional)", &mut details.purpose, "Loading, unloading...");
    }

    fn draw_add_window(&mut self, ui: &mut egui::Ui, core: &Arc<AppCore>, toasts: &mut Vec<Toast>) {
        let mut open = true;
        super::layout::dialog(ui, "Add truck", 500.0)
            .id(egui::Id::unique("add-truck-window"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                ui.set_width(ui.available_width().min(400.0));
                ui.label(egui::RichText::new("Add new truck").size(15.0).strong());
                ui.add_space(4.0);
                let gates = self.gates.clone();
                let mut reg = self.f_reg_no.clone();
                let mut gate = self.f_gate_no.clone();
                Self::truck_form(ui, &gates, &mut reg, &mut gate);
                self.f_reg_no = reg;
                self.f_gate_no = gate;
                Self::details_form(ui, &mut self.f_details);
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    let add = ui.button("Add Truck").clicked();
                    let add_and_print = ui.button("Add and print pass").clicked();
                    if add || add_and_print {
                        if self.f_reg_no.trim().is_empty() || self.f_gate_no.trim().is_empty() {
                            toasts.push(Toast::new(
                                ToastKind::Error,
                                "Fill the truck number and gate",
                            ));
                        } else {
                            let added = add_truck(
                                &self.queue_context(core),
                                &self.f_reg_no,
                                &self.f_gate_no,
                                &self.f_details,
                                false,
                            );
                            match added {
                                Ok(truck) => {
                                    self.refresh(core);
                                    if add_and_print {
                                        self.print_pass(core, toasts, &truck.id);
                                    }
                                    toasts.push(Toast::new(
                                        ToastKind::Success,
                                        format!("Truck \"{}\" added", self.f_reg_no.trim()),
                                    ));
                                    self.show_add = false;
                                }
                                Err(error) => toasts.push(Toast::new(ToastKind::Error, error)),
                            }
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        self.show_add = false;
                    }
                });
            });
        if !open {
            self.show_add = false;
        }
    }

    fn draw_edit_window(
        &mut self,
        ui: &mut egui::Ui,
        core: &Arc<AppCore>,
        toasts: &mut Vec<Toast>,
    ) {
        let mut open = true;
        super::layout::dialog(ui, "Edit truck", 500.0)
            .id(egui::Id::unique("edit-truck-window"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                ui.set_width(ui.available_width().min(400.0));
                ui.label(egui::RichText::new("Edit truck").size(15.0).strong());
                ui.add_space(4.0);
                let gates = self.gates.clone();
                let mut reg = self.f_reg_no.clone();
                let mut gate = self.f_gate_no.clone();
                Self::truck_form(ui, &gates, &mut reg, &mut gate);
                self.f_reg_no = reg;
                self.f_gate_no = gate;
                Self::details_form(ui, &mut self.f_details);
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Save Changes").clicked() {
                        if let Some(id) = self.editing.clone() {
                            if self.f_reg_no.trim().is_empty() || self.f_gate_no.trim().is_empty() {
                                toasts.push(Toast::new(
                                    ToastKind::Error,
                                    "Fill the truck number and gate",
                                ));
                            } else if let Err(error) = self.f_details.cleaned() {
                                toasts.push(Toast::new(ToastKind::Error, error));
                            } else {
                                let _lock = lock_queue();
                                if !self.reload_queue(core, toasts) {
                                    return;
                                }
                                if let Some(truck) =
                                    self.trucks.iter_mut().find(|t| t.id == id && !t.is_out)
                                {
                                    truck.registration_number = self.f_reg_no.trim().to_string();
                                    truck.gate_no = Some(self.f_gate_no.trim().to_lowercase());
                                }
                                self.persist(core);
                                let actor = self.actor.clone();
                                self.store_details(core, toasts, &id, Some(&actor));
                                toasts.push(Toast::new(ToastKind::Success, "Truck updated"));
                                self.editing = None;
                            }
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        self.editing = None;
                    }
                });
            });
        if !open {
            self.editing = None;
        }
    }

    fn draw_details_window(&mut self, ui: &mut egui::Ui, core: &Arc<AppCore>, toasts: &mut Vec<Toast>) {
        let mut open = true;
        super::layout::dialog(ui, "Truck details", 500.0)
            .id(egui::Id::unique("truck-details-window"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                let Some(truck) = self
                    .details
                    .clone()
                    .and_then(|id| self.trucks.iter().find(|t| t.id == id).cloned())
                else {
                    return;
                };
                ui.set_width(ui.available_width().min(460.0));
                ui.label(
                    egui::RichText::new("Truck details & status log")
                        .size(15.0)
                        .strong(),
                );
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(&truck.registration_number)
                        .size(18.0)
                        .strong()
                        .color(theme::tokens(ui).primary),
                );
                theme::muted(
                    ui,
                    &format!(
                        "Gate: {}",
                        truck
                            .gate_no
                            .clone()
                            .unwrap_or_else(|| "none".to_string())
                            .to_uppercase()
                    ),
                );
                let details = truck_details(&core.pool, &truck.id).unwrap_or_default();
                for (label, value) in [
                    ("Driver phone", &details.driver_phone),
                    ("Transporter", &details.transporter),
                    ("Purpose", &details.purpose),
                ] {
                    if !value.is_empty() {
                        theme::muted(ui, &format!("{label}: {value}"));
                    }
                }
                ui.add_space(8.0);
                let steps: [(&str, bool, Option<String>); 3] = [
                    ("1 · Waiting", truck.is_waiting, truck.waiting_at.clone()),
                    (
                        "2 · Loading in",
                        truck.is_loading || truck.is_in,
                        truck.loading_at.clone(),
                    ),
                    (
                        "3 · Loading out / dispatched",
                        truck.is_out,
                        truck.out_at.clone(),
                    ),
                ];
                for (title, reached, at) in steps {
                    ui.horizontal_wrapped(|ui| {
                        let color = if reached {
                            theme::tokens(ui).primary
                        } else {
                            theme::tokens(ui).stroke
                        };
                        ui.label(egui::RichText::new(if reached { "●" } else { "○" }).color(color));
                        ui.vertical(|ui| {
                            ui.label(
                                egui::RichText::new(title)
                                    .size(13.0)
                                    .strong()
                                    .color(theme::tokens(ui).text),
                            );
                            let time = at
                                .as_deref()
                                .and_then(parse_iso)
                                .map(|dt| {
                                    dt.with_timezone(&chrono::Local)
                                        .format("%d %b %H:%M:%S")
                                        .to_string()
                                })
                                .unwrap_or_else(|| "No timestamp recorded".to_string());
                            theme::muted(ui, &time);
                        });
                    });
                    ui.separator();
                }
                if truck.loading_at.is_some() {
                    theme::muted(
                        ui,
                        &format!(
                            "Total loading time: {}",
                            if truck.is_out {
                                format_duration_secs(truck.loading_duration)
                            } else {
                                format_since(truck.loading_at.as_deref())
                            }
                        ),
                    );
                }
                theme::muted(ui, &format!("Token created: {}", truck.created_at));
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if !truck.is_out && ui.button("Print gate pass").clicked() {
                        self.print_pass(core, toasts, &truck.id);
                    }
                    if !truck.is_out
                        && truck.is_loading
                        && ui.button("Call again").clicked()
                    {
                        self.call_again(core, toasts, &truck.id);
                    }
                });
                if ui.button("Copy status").clicked() {
                    ui.ctx().copy_text(format!(
                        "{} | {} | gate {}",
                        truck.registration_number,
                        truck_status(&truck).1,
                        truck.gate_no.clone().unwrap_or_default()
                    ));
                    toasts.push(Toast::new(ToastKind::Info, "Truck summary copied"));
                }
            });
        if !open {
            self.details = None;
        }
    }

    fn draw_import_window(
        &mut self,
        ui: &mut egui::Ui,
        core: &Arc<AppCore>,
        toasts: &mut Vec<Toast>,
    ) {
        let mut open = true;
        super::layout::dialog(ui, "Import trucks", 500.0)
            .id(egui::Id::unique("truck-import-window"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                let Some(preview) = self.import_preview.clone() else {
                    return;
                };
                ui.set_width(ui.available_width().min(480.0));
                ui.label(
                    egui::RichText::new(format!("Import {} trucks", preview.len()))
                        .size(15.0)
                        .strong(),
                );
                theme::muted(
                    ui,
                    "Review the records then confirm. Every truck starts as Waiting.",
                );
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .max_height(240.0)
                    .show(ui, |ui| {
                        egui::Grid::new("truck-import-grid")
                            .num_columns(3)
                            .striped(true)
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new("#")
                                        .strong()
                                        .size(11.5)
                                        .color(theme::tokens(ui).muted),
                                );
                                ui.label(
                                    egui::RichText::new("Truck number")
                                        .strong()
                                        .size(11.5)
                                        .color(theme::tokens(ui).muted),
                                );
                                ui.label(
                                    egui::RichText::new("Gate")
                                        .strong()
                                        .size(11.5)
                                        .color(theme::tokens(ui).muted),
                                );
                                ui.end_row();
                                for (index, row) in preview.iter().take(150).enumerate() {
                                    ui.label(
                                        egui::RichText::new((index + 1).to_string())
                                            .size(11.5)
                                            .color(theme::tokens(ui).muted),
                                    );
                                    ui.label(
                                        egui::RichText::new(row.reg.clone())
                                            .size(12.0)
                                            .color(theme::tokens(ui).text),
                                    );
                                    ui.label(
                                        egui::RichText::new(row.gate.clone())
                                            .size(12.0)
                                            .color(theme::tokens(ui).text),
                                    );
                                    ui.end_row();
                                }
                            });
                    });
                theme::muted(
                    ui,
                    "Columns: truck_number, gate (like d1, d2). Optional: driver_phone, transporter, purpose.",
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .button(
                            egui::RichText::new("Confirm Import").color(theme::tokens(ui).green),
                        )
                        .clicked()
                    {
                        let waiting_at = now_iso();
                        let _lock = lock_queue();
                        if !self.reload_queue(core, toasts) {
                            return;
                        }
                        let mut entry_details = Vec::new();
                        let mut bad_phones = 0;
                        let mut count = 0;
                        for ImportRow { reg, gate, mut details } in preview {
                            if reg.trim().is_empty() {
                                continue;
                            }
                            // A bad phone number must not cost the whole truck.
                            if details.cleaned().is_err() {
                                details.driver_phone.clear();
                                bad_phones += 1;
                            }
                            let id = uuid::Uuid::new_v4().to_string();
                            entry_details.push((id.clone(), details));
                            count += 1;
                            self.trucks.push(ActiveTruck {
                                id,
                                registration_number: reg.trim().to_string(),
                                gate_no: Some(gate.trim().to_lowercase()),
                                is_waiting: true,
                                is_loading: false,
                                is_in: false,
                                is_out: false,
                                waiting_at: Some(waiting_at.clone()),
                                loading_at: None,
                                in_at: None,
                                out_at: None,
                                created_at: waiting_at.clone(),
                                loading_duration: None,
                            });
                        }
                        self.persist(core);
                        for (id, details) in entry_details {
                            if let Err(error) = save_truck_details(&core.pool, &id, &details, None) {
                                tracing::error!("Imported details not saved: {error}");
                            }
                        }
                        self.transporters = transporters(&core.pool).unwrap_or_default();
                        if bad_phones > 0 {
                            toasts.push(Toast::new(
                                ToastKind::Error,
                                format!("{bad_phones} phone numbers were not valid and were skipped"),
                            ));
                        }
                        toasts.push(Toast::new(
                            ToastKind::Success,
                            format!("{count} trucks imported"),
                        ));
                        self.import_preview = None;
                    }
                    if ui.button("Cancel").clicked() {
                        self.import_preview = None;
                    }
                });
            });
        if !open {
            self.import_preview = None;
        }
    }

    // ── Import pipeline ─────────────────────────────────────────────────────

    fn start_import(&mut self, toasts: &mut Vec<Toast>) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter(
                "Truck lists",
                &["csv", "tsv", "txt", "xlsx", "xls", "xlsm", "xlsb"],
            )
            .pick_file()
        else {
            return;
        };
        let filename = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        let extension = filename
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();

        let rows = if matches!(extension.as_str(), "csv" | "tsv" | "txt") {
            match std::fs::read_to_string(&path) {
                Ok(text) => {
                    parse_delimited_trucks(&text, if extension == "tsv" { b'\t' } else { b',' })
                }
                Err(error) => {
                    toasts.push(Toast::new(
                        ToastKind::Error,
                        format!("Could not read file: {error}"),
                    ));
                    return;
                }
            }
        } else if matches!(extension.as_str(), "xlsx" | "xls" | "xlsm" | "xlsb") {
            match std::fs::read(&path) {
                Ok(bytes) => {
                    match crate::backend::production::import_production_file(filename, bytes) {
                        Ok(result) => {
                            let mut rows = Vec::new();
                            for row in result.tables.iter().flat_map(|t| t.rows.iter()) {
                                rows.extend(import_row(row));
                            }
                            rows
                        }
                        Err(error) => {
                            toasts.push(Toast::new(
                                ToastKind::Error,
                                format!("Import failed: {error}"),
                            ));
                            return;
                        }
                    }
                }
                Err(error) => {
                    toasts.push(Toast::new(
                        ToastKind::Error,
                        format!("Could not read file: {error}"),
                    ));
                    return;
                }
            }
        } else {
            toasts.push(Toast::new(
                ToastKind::Error,
                "Unsupported file type. Upload CSV, TSV, XLS, or XLSX.",
            ));
            return;
        };

        if rows.is_empty() {
            toasts.push(Toast::new(
                ToastKind::Error,
                "No valid truck records. Need truck_number and gate columns.",
            ));
            return;
        }
        self.import_preview = Some(rows);
    }

    fn refresh(&mut self, core: &Arc<AppCore>) {
        if let Ok(trucks) = crate::backend::trucks::get_active_trucks(&core.pool) {
            self.trucks = trucks;
        }
        if let Ok(summary) = crate::backend::trucks::get_truck_dispatch_summary(core) {
            self.summary = Some(summary);
        }
        self.gates = crate::state::load_gate_store(&core.config_dir).gates;
        self.transporters = transporters(&core.pool).unwrap_or_default();
        self.long_wait_mins = long_wait_minutes(&core.pool);
        self.reload_after(core);
    }
}

/// Header/source mapping for delimited truck lists.
fn parse_delimited_trucks(text: &str, delimiter: u8) -> Vec<ImportRow> {
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .from_reader(text.as_bytes());
    let headers: Vec<String> = reader
        .headers()
        .map(|headers| headers.iter().map(normalize_import_key).collect())
        .unwrap_or_default();
    let mut rows = Vec::new();
    for record in reader.records().flatten() {
        let mut row = serde_json::Map::new();
        for (index, value) in record.iter().enumerate() {
            if let Some(header) = headers.get(index) {
                row.insert(header.clone(), serde_json::Value::String(value.to_string()));
            }
        }
        rows.extend(import_row(&row));
    }
    rows
}

#[cfg(test)]
mod capacity_tests {
    use super::*;

    fn queued(id: &str) -> ActiveTruck {
        ActiveTruck {
            id: id.into(),
            registration_number: id.into(),
            gate_no: Some("d1".into()),
            is_waiting: true,
            is_loading: false,
            is_in: false,
            is_out: false,
            waiting_at: None,
            loading_at: None,
            in_at: None,
            out_at: None,
            created_at: String::new(),
            loading_duration: None,
        }
    }

    #[test]
    fn import_reads_the_optional_entry_columns() {
        let rows = parse_delimited_trucks(
            "Truck Number,Gate,Driver Phone,Transporter,Purpose\nGJ1,d1,9876543210,Shree,Loading\n,d2,,,\nGJ2,d2\n",
            b',',
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].details.driver_phone, "9876543210");
        assert_eq!(rows[0].details.transporter, "Shree");
        assert_eq!(rows[0].details.purpose, "Loading");
        assert_eq!((rows[1].reg.as_str(), rows[1].gate.as_str()), ("GJ2", "d2"));
        assert_eq!(rows[1].details, TruckDetails::default());
    }

    #[test]
    fn each_gate_moves_as_many_trucks_as_it_is_set_to() {
        let trucks: Vec<ActiveTruck> = ["a", "b", "c", "d"].map(queued).to_vec();
        let movable = |gates: &[GateConfig]| {
            trucks.iter().filter(|t| can_load(&trucks, t, gates)).count()
        };
        let gate = |capacity| {
            vec![GateConfig {
                number: "d1".into(),
                capacity,
                ..Default::default()
            }]
        };
        // Unconfigured gates keep the old limit of two.
        assert_eq!(movable(&[]), 2);
        assert_eq!(movable(&gate(1)), 1);
        assert_eq!(movable(&gate(3)), 3);
        assert_eq!(movable(&gate(0)), 1);
        assert_eq!(estimated_wait_mins(&trucks, "d", &gate(2)), 30);
        assert_eq!(estimated_wait_mins(&trucks, "d", &gate(1)), 90);
        // A gates.json written by an older version has no capacity.
        let old: GateConfig = serde_json::from_str(
            r#"{"id":"1","number":"d1","purpose":"playlist","production_dashboard_id":null,"playlist_id":null,"loading_duration_mins":30}"#,
        )
        .unwrap();
        assert_eq!(old.capacity, 2);
    }
}
