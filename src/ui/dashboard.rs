use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::app::{Page, Toast};
use crate::state::AppCore;
use crate::theme;
use crate::ui::widgets;

pub struct DashboardPage {
    /// Set by quick actions; the app shell switches to this page next frame.
    pub navigate_to: Option<Page>,
    last_refresh: Instant,
    screens_total: usize,
    screens_online: usize,
    content_count: usize,
    playlist_count: usize,
    slot_count: usize,
    dispatch_today: u32,
    storage_used: u64,
    storage_total: u64,
    identity_role: String,
    device_name: String,
    controller_url: String,
    loaded_once: bool,
}

impl Default for DashboardPage {
    fn default() -> Self {
        Self {
            navigate_to: None,
            last_refresh: Instant::now() - Duration::from_secs(3600),
            screens_total: 0,
            screens_online: 0,
            content_count: 0,
            playlist_count: 0,
            slot_count: 0,
            dispatch_today: 0,
            storage_used: 0,
            storage_total: 0,
            identity_role: "Controller".to_string(),
            device_name: String::new(),
            controller_url: "via mDNS discovery".to_string(),
            loaded_once: false,
        }
    }
}

impl DashboardPage {
    pub fn show(&mut self, ui: &mut egui::Ui, core: &Arc<AppCore>, toasts: &mut Vec<Toast>) {
        if widgets::should_refresh(self.last_refresh, Duration::from_secs(3)) || !self.loaded_once {
            self.last_refresh = Instant::now();
            self.loaded_once = true;
            self.refresh(core, toasts);
        }

        theme::heading(ui, "Overview");
        let port = core.server_port.lock().map(|p| *p).unwrap_or(0);
        ui.add_space(12.0);

        let cards: Vec<(&'static str, String, egui::Color32)> = vec![
            (
                "Screens online",
                format!("{}/{}", self.screens_online, self.screens_total),
                theme::tokens(ui).green,
            ),
            (
                "Content items",
                self.content_count.to_string(),
                theme::tokens(ui).primary,
            ),
            (
                "Playlists",
                self.playlist_count.to_string(),
                theme::tokens(ui).primary,
            ),
            (
                "Active schedule slots",
                self.slot_count.to_string(),
                theme::tokens(ui).amber,
            ),
            (
                "Trucks dispatched today",
                self.dispatch_today.to_string(),
                theme::tokens(ui).green,
            ),
            (
                "Storage used",
                format!(
                    "{} / {}",
                    theme::format_bytes(self.storage_used),
                    theme::format_bytes(self.storage_total)
                ),
                theme::tokens(ui).muted,
            ),
        ];

        widgets::stat_grid(ui, &cards, 6);
        ui.add_space(8.0);

        let wide = ui.available_width() >= 900.0;
        let gap = ui.spacing().item_spacing.x;
        let half = ((ui.available_width() - gap) / 2.0).floor();
        let columns = if wide { 2 } else { 1 };
        let width = if wide { half } else { ui.available_width() };
        let _ = columns;
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(width, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(width);
                    draw_device(ui, self, port);
                },
            );
            if wide {
                ui.allocate_ui_with_layout(
                    egui::vec2(width, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(width);
                        self.draw_next_steps(ui);
                    },
                );
            }
        });
        if !wide {
            self.draw_next_steps(ui);
        }
    }

    fn draw_next_steps(&mut self, ui: &mut egui::Ui) {
        widgets::section_header(ui, "Set up");
        let steps = [
            ("Add a screen", "Register a display", Page::Screens),
            ("Add content", "Images, video, web pages", Page::Content),
            ("Build a playlist", "Order and schedule items", Page::Playlists),
            ("Pair a player", "From Settings", Page::Settings),
        ];
        widgets::group(ui, |ui| {
            for (index, (label, detail, page)) in steps.iter().enumerate() {
                if widgets::row_link(ui, label, detail, index + 1 == steps.len()).clicked() {
                    self.navigate_to = Some(*page);
                }
            }
        });
    }

    fn refresh(&mut self, core: &Arc<AppCore>, toasts: &mut Vec<Toast>) {
        let pool = &core.pool;
        if let Ok(screens) = crate::backend::screens::get_screens(pool) {
            self.screens_total = screens.len();
            self.screens_online = screens.iter().filter(|s| s.is_online).count();
        }
        if let Ok(items) = crate::backend::content::get_content_items(pool) {
            self.content_count = items.len();
        }
        if let Ok(playlists) = crate::backend::playlists::get_playlists(pool) {
            self.playlist_count = playlists.len();
        }
        if let Ok(slots) = crate::backend::schedule::get_schedule(pool) {
            self.slot_count = slots.iter().filter(|s| s.is_active).count();
        }
        if let Ok(summary) = crate::backend::trucks::get_truck_dispatch_summary(core) {
            self.dispatch_today = summary.today;
        }
        if let Ok(storage) = crate::backend::content::get_content_storage(core) {
            self.storage_used = storage.used_bytes;
            self.storage_total = storage.total_bytes;
        }
        if let Ok(identity) = crate::backend::network::get_device_identity(core) {
            self.identity_role = identity.role.as_str().to_string();
            self.device_name = identity.display_name.clone();
            self.controller_url = identity
                .controller_url
                .clone()
                .unwrap_or_else(|| "via mDNS discovery".to_string());
        }
        let _ = toasts;
    }
}

fn draw_device(ui: &mut egui::Ui, page: &DashboardPage, port: u16) {
    widgets::section_header(ui, "This device");
    widgets::group(ui, |ui| {
        let status = if port > 0 { "Running" } else { "Not running" };
        widgets::row_value(ui, "Device", &page.device_name, false);
        widgets::row_value(ui, "Role", &page.identity_role, false);
        widgets::row_value(ui, "LAN server", &format!("{status} · port {port}"), false);
        widgets::row_value(ui, "Controller", &page.controller_url, true);
    });
}
