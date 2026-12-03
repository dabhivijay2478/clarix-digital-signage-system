//! Turnaround report and activity record, shown as tabs on the Trucks page.

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, NaiveDate, Utc};

use crate::app::{Toast, ToastKind};
use crate::backend::trucks::{self, local_midnight_utc, ReportRow, TruckEvent};
use crate::state::AppCore;
use crate::theme;
use crate::ui::widgets;

const REFRESH_EVERY: Duration = Duration::from_secs(5);

#[derive(Default, Clone, Copy, PartialEq)]
enum Range {
    #[default]
    Today,
    Yesterday,
    Week,
    Month,
}

impl Range {
    const ALL: [Range; 4] = [Range::Today, Range::Yesterday, Range::Week, Range::Month];

    fn label(self) -> &'static str {
        match self {
            Range::Today => "Today",
            Range::Yesterday => "Yesterday",
            Range::Week => "Last 7 days",
            Range::Month => "Last 30 days",
        }
    }

    /// First day and the day after the last one, as calendar days.
    fn days(self, today: NaiveDate) -> (NaiveDate, NaiveDate) {
        let back = |n| today - chrono::Duration::days(n);
        let tomorrow = back(-1);
        match self {
            Range::Today => (today, tomorrow),
            Range::Yesterday => (back(1), today),
            Range::Week => (back(6), tomorrow),
            Range::Month => (back(29), tomorrow),
        }
    }
}

#[derive(Default)]
pub struct TruckReportView {
    range: Range,
    rows: Vec<ReportRow>,
    events: Vec<TruckEvent>,
    error: Option<String>,
    report_loaded: Option<(Range, Instant)>,
    events_loaded: Option<Instant>,
}

fn duration(secs: Option<i64>) -> String {
    let Some(secs) = secs else {
        return "-".to_string();
    };
    let minutes = (secs + 30) / 60;
    if minutes < 60 {
        format!("{minutes} min")
    } else {
        format!("{} h {:02} min", minutes / 60, minutes % 60)
    }
}

fn clock(time: DateTime<Utc>) -> String {
    time.with_timezone(&Local).format("%d %b %H:%M").to_string()
}

fn header(ui: &mut egui::Ui, labels: &[&str]) {
    for label in labels {
        ui.label(
            egui::RichText::new(*label)
                .size(11.0)
                .color(theme::tokens(ui).muted),
        );
    }
    ui.end_row();
}

fn table(ui: &mut egui::Ui, id: &str, labels: &[&str], rows: impl FnOnce(&mut egui::Ui)) {
    widgets::group(ui, |ui| {
        egui::ScrollArea::horizontal()
            .id_salt(id)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                egui::Grid::new(id)
                    .num_columns(labels.len())
                    .striped(true)
                    .spacing([18.0, 6.0])
                    .min_row_height(28.0)
                    .show(ui, |ui| {
                        header(ui, labels);
                        rows(ui);
                    });
            });
    });
}

fn cell(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.add(egui::Label::new(egui::RichText::new(text).size(12.5)).extend());
}

impl TruckReportView {
    fn load_report(&mut self, core: &Arc<AppCore>) {
        let fresh = self
            .report_loaded
            .is_some_and(|(range, at)| range == self.range && at.elapsed() < REFRESH_EVERY);
        if fresh {
            return;
        }
        self.report_loaded = Some((self.range, Instant::now()));
        let (first, end) = self.range.days(Local::now().date_naive());
        match trucks::truck_report(&core.pool, local_midnight_utc(first), local_midnight_utc(end)) {
            Ok(rows) => {
                self.rows = rows;
                self.error = None;
            }
            Err(error) => {
                self.rows.clear();
                self.error = Some(error);
            }
        }
    }

    pub fn show_report(
        &mut self,
        ui: &mut egui::Ui,
        core: &Arc<AppCore>,
        toasts: &mut Vec<Toast>,
    ) {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            for range in Range::ALL {
                if ui
                    .add(egui::Button::selectable(self.range == range, range.label()))
                    .clicked()
                {
                    self.range = range;
                }
            }
            if ui
                .add_enabled(!self.rows.is_empty(), egui::Button::new("Export CSV"))
                .clicked()
            {
                self.export(toasts);
            }
        });
        self.load_report(core);
        ui.add_space(8.0);

        if let Some(error) = &self.error {
            theme::muted(ui, &format!("Report could not be read: {error}"));
            return;
        }
        if self.rows.is_empty() {
            widgets::empty_state(
                ui,
                "No trucks dispatched in this period. Trucks appear here once marked Loading out.",
            );
            return;
        }

        let summary = trucks::summarize(self.rows.iter());
        let t = theme::tokens(ui);
        widgets::stat_grid(
            ui,
            &[
                ("Trucks dispatched", summary.trucks.to_string(), t.green),
                ("Average waiting", duration(summary.avg_wait_secs), t.amber),
                ("Average loading", duration(summary.avg_loading_secs), t.primary),
                ("Average total", duration(summary.avg_total_secs), t.primary),
                ("Longest total", duration(summary.longest_total_secs), t.amber),
            ],
            5,
        );
        theme::muted(
            ui,
            "Waiting is from joining the queue to Loading in. Total is from joining the queue to Loading out.",
        );

        widgets::section_header(ui, "By gate");
        let mut gates: Vec<Option<String>> = self.rows.iter().map(|r| r.gate_no.clone()).collect();
        gates.sort();
        gates.dedup();
        table(
            ui,
            "report-gates",
            &["Gate", "Trucks", "Waiting", "Loading", "Total"],
            |ui| {
                for gate in &gates {
                    let part = trucks::summarize(self.rows.iter().filter(|r| &r.gate_no == gate));
                    cell(ui, gate.as_deref().unwrap_or("-").to_uppercase());
                    cell(ui, part.trucks.to_string());
                    cell(ui, duration(part.avg_wait_secs));
                    cell(ui, duration(part.avg_loading_secs));
                    cell(ui, duration(part.avg_total_secs));
                    ui.end_row();
                }
            },
        );

        let mut transporters: Vec<&str> = self
            .rows
            .iter()
            .map(|r| r.transporter.as_str())
            .filter(|name| !name.is_empty())
            .collect();
        transporters.sort_unstable();
        transporters.dedup();
        if !transporters.is_empty() {
            widgets::section_header(ui, "By transporter");
            table(
                ui,
                "report-transporters",
                &["Transporter", "Trucks", "Waiting", "Loading", "Total"],
                |ui| {
                    for name in &transporters {
                        let part = trucks::summarize(
                            self.rows.iter().filter(|r| r.transporter == *name),
                        );
                        cell(ui, *name);
                        cell(ui, part.trucks.to_string());
                        cell(ui, duration(part.avg_wait_secs));
                        cell(ui, duration(part.avg_loading_secs));
                        cell(ui, duration(part.avg_total_secs));
                        ui.end_row();
                    }
                },
            );
        }

        widgets::section_header(ui, "Trucks");
        table(
            ui,
            "report-trucks",
            &[
                "Truck number",
                "Gate",
                "Transporter",
                "Loading out",
                "Waiting",
                "Loading",
                "Total",
            ],
            |ui| {
                // The screen shows the newest; the CSV has every row.
                for row in self.rows.iter().take(200) {
                    cell(ui, &row.registration_number);
                    cell(ui, row.gate_no.as_deref().unwrap_or("-").to_uppercase());
                    cell(ui, if row.transporter.is_empty() { "-" } else { &row.transporter });
                    cell(ui, clock(row.out_at));
                    cell(ui, duration(row.wait_secs()));
                    cell(ui, duration(row.loading_secs()));
                    cell(ui, duration(row.total_secs()));
                    ui.end_row();
                }
            },
        );
        if self.rows.len() > 200 {
            theme::muted(ui, "Showing the latest 200. Export CSV for all of them.");
        }
    }

    fn export(&self, toasts: &mut Vec<Toast>) {
        let name = format!(
            "truck-report-{}-{}.csv",
            self.range.label().to_lowercase().replace(' ', "-"),
            Local::now().format("%Y-%m-%d")
        );
        let Some(path) = rfd::FileDialog::new()
            .add_filter("CSV file", &["csv"])
            .set_file_name(name)
            .save_file()
        else {
            return;
        };
        let saved = trucks::report_csv(&self.rows).and_then(|text| {
            crate::backend::database::save_text_file(path.to_string_lossy().to_string(), text)
        });
        toasts.push(match saved {
            Ok(()) => Toast::new(ToastKind::Success, "Report saved"),
            Err(error) => Toast::new(ToastKind::Error, format!("Export failed: {error}")),
        });
    }

    pub fn show_activity(&mut self, ui: &mut egui::Ui, core: &Arc<AppCore>) {
        if self
            .events_loaded
            .is_none_or(|at| at.elapsed() >= REFRESH_EVERY)
        {
            self.events_loaded = Some(Instant::now());
            match trucks::recent_truck_events(&core.pool, 200) {
                Ok(events) => self.events = events,
                Err(error) => tracing::error!("Failed to read truck activity: {error}"),
            }
        }
        ui.add_space(4.0);
        if self.events.is_empty() {
            widgets::empty_state(ui, "No activity yet. Changes to the queue are listed here.");
            return;
        }
        theme::muted(ui, "Latest 200 changes. The full record is in the Database page.");
        table(
            ui,
            "truck-activity",
            &["Time", "Truck number", "Gate", "Change", "By"],
            |ui| {
                for event in &self.events {
                    let time = DateTime::parse_from_rfc3339(&event.at)
                        .map(|t| clock(t.with_timezone(&Utc)))
                        .unwrap_or_else(|_| event.at.clone());
                    cell(ui, time);
                    cell(ui, &event.registration_number);
                    cell(ui, event.gate_no.as_deref().unwrap_or("-").to_uppercase());
                    cell(ui, &event.action);
                    cell(ui, &event.actor);
                    ui.end_row();
                }
            },
        );
    }
}
