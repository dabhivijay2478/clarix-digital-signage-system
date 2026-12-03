use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::app::{Toast, ToastKind};
use crate::models::{ConnectionDiagnostic, DeviceRole, PairingRequest, Screen};
use crate::state::AppCore;
use crate::theme;
use crate::ui::widgets;

pub struct SettingsPage {
    screens: Vec<Screen>,
    controller_url: String,
    pairing_requests: Vec<PairingRequest>,
    pairing_screen_choice: HashMap<String, String>,
    pending_pairing_code: Option<String>,
    diagnostics: Option<ConnectionDiagnostic>,
    storage: Option<crate::backend::content::ContentStorageInfo>,
    discovered: Vec<crate::lan::PeerScreen>,
    last_refresh: Instant,
    loaded_once: bool,
}

impl Default for SettingsPage {
    fn default() -> Self {
        Self {
            screens: Vec::new(),
            controller_url: String::new(),
            pairing_requests: Vec::new(),
            pairing_screen_choice: HashMap::new(),
            pending_pairing_code: None,
            diagnostics: None,
            storage: None,
            discovered: Vec::new(),
            last_refresh: Instant::now() - Duration::from_secs(3600),
            loaded_once: false,
        }
    }
}

/// Strip an optional `/player` suffix — users paste the player web URL from
/// previous app versions.
fn clean_controller_url(value: &str) -> String {
    let mut url = value.trim().to_string();
    loop {
        let lower = url.to_lowercase();
        if lower.ends_with("/player") {
            url.truncate(url.len() - 7);
        } else if lower.ends_with("/player/") {
            url.truncate(url.len() - 8);
        } else {
            break;
        }
        while url.ends_with('/') {
            url.pop();
        }
    }
    url
}

impl SettingsPage {
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        core: &Arc<AppCore>,
        toasts: &mut Vec<Toast>,
        appearance: &mut theme::AppearancePreference,
    ) {
        if widgets::should_refresh(self.last_refresh, Duration::from_secs(5)) || !self.loaded_once {
            self.last_refresh = Instant::now();
            self.loaded_once = true;
            self.refresh(core);
        }

        theme::heading(ui, "Settings");
        theme::muted(
            ui,
            "Appearance, device mode, player pairing, storage, and network diagnostics.",
        );
        ui.add_space(10.0);

        widgets::section_header(ui, "Appearance");
        theme::card(ui, |ui| {
            theme::appearance_control(ui, appearance);
            theme::muted(ui,"System follows your desktop preference. Live signage keeps its high-contrast dark appearance.");
        });
        ui.add_space(8.0);
        let role = crate::backend::network::get_device_identity(core)
            .map(|identity| identity.role)
            .unwrap_or(DeviceRole::Controller);

        // ── Device mode ─────────────────────────────────────────────────────
        widgets::section_header(ui, "Device operation mode");
        // Leave room for egui rounding adjacent allocations at fractional DPI.
        let (columns, width) = super::layout::grid(
            (ui.available_width() - 2.0).max(1.0),
            330.0,
            2,
            ui.spacing().item_spacing.x,
        );
        ui.horizontal_wrapped(|ui| {
            for mode in [DeviceRole::Controller,DeviceRole::Player] {
                let (rect,_) = ui.allocate_exact_size(egui::vec2(width,248.0),egui::Sense::hover());
                let t=theme::tokens(ui);
                ui.painter_at(rect).rect_filled(rect,theme::PlatformStyle::current().radius+2,t.card);
                ui.painter_at(rect).rect_stroke(rect,theme::PlatformStyle::current().radius+2,egui::Stroke::new(1.0,t.stroke),egui::StrokeKind::Inside);
                let mut child=ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink(16.0)).layout(egui::Layout::top_down(egui::Align::Min)));
                let ui=&mut child;
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new(mode.as_str()).size(18.0).strong());
                    if mode==role {theme::badge(ui,"Active",t.green);}
                });
                if mode==DeviceRole::Controller {
                    theme::muted(ui,"Hosts the database, media library, scheduling, and LAN pairing service.");
                    ui.add_space(20.0);
                    if role!=mode && ui.button("Use as Controller").clicked() {
                        match crate::backend::network::set_device_mode(core,"Controller".into(),None) {
                            Ok(_)=>toasts.push(Toast::new(ToastKind::Success,"Device is now a controller. The LAN server and discovery restart automatically.")),
                            Err(e)=>toasts.push(Toast::new(ToastKind::Error,format!("Mode change failed: {e}"))),
                        }
                        self.last_refresh=Instant::now()-Duration::from_secs(3600);
                    }
                } else {
                    theme::muted(ui,"Connects to a controller and plays synced playlists offline.");
                    widgets::labeled_text(ui,"Controller URL",&mut self.controller_url,"http://controller-ip:7420");
                    if theme::primary_button(ui,if role==mode {"Save player connection"} else {"Use as Player"}).clicked() {
                        let url=clean_controller_url(&self.controller_url);
                        match crate::backend::network::set_device_mode(core,"Player".into(),Some(url)) {
                            Ok(_)=>toasts.push(Toast::new(ToastKind::Success,"Device mode saved as Player.")),
                            Err(e)=>toasts.push(Toast::new(ToastKind::Error,format!("Mode change failed: {e}"))),
                        }
                        self.last_refresh=Instant::now()-Duration::from_secs(3600);
                    }
                }
            }
        });
        let _ = columns;
        ui.add_space(16.0);

        // ── Pairing (device role dependent) ─────────────────────────────────
        if role == DeviceRole::Player {
            widgets::section_header(ui, "Device pairing");
            theme::card(ui, |ui| {
                ui.label(egui::RichText::new("Send a pairing request to the controller, then approve it there to assign this player to a screen.").size(13.0).color(theme::tokens(ui).text));
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Request pairing").clicked() {
                        match core.block_on(crate::backend::network::request_player_pairing(core)) {
                            Ok(request) => {
                                self.pending_pairing_code = Some(request.code.clone());
                                toasts.push(Toast::new(
                                    ToastKind::Success,
                                    format!(
                                        "Pairing request {} sent to the controller.",
                                        request.code
                                    ),
                                ));
                                self.last_refresh = Instant::now() - Duration::from_secs(3600);
                            }
                            Err(error) => toasts.push(Toast::new(
                                ToastKind::Error,
                                format!("Pairing failed: {error}"),
                            )),
                        }
                    }
                    if let Some(code) = &self.pending_pairing_code {
                        theme::badge(
                            ui,
                            &format!("Pairing code: {code}"),
                            theme::tokens(ui).primary,
                        );
                    }
                });
                let discovered = self.discovered.clone();
                if !discovered.is_empty() {
                    ui.add_space(4.0);
                    theme::muted(ui, "Discovered controllers on this network:");
                    ui.horizontal_wrapped(|ui| {
                        for peer in discovered {
                            let url = format!("http://{}:{}", peer.ip, peer.port);
                            if ui
                                .button(format!(" {} · {}:{}", peer.name, peer.ip, peer.port))
                                .clicked()
                            {
                                self.controller_url = url.clone();
                                toasts.push(Toast::new(
                                    ToastKind::Info,
                                    format!(
                                        "Selected {}. Click \"Use as Player\" to save.",
                                        peer.name
                                    ),
                                ));
                            }
                        }
                    });
                }
            });
            ui.add_space(8.0);
        } else {
            let pending: Vec<&PairingRequest> = self
                .pairing_requests
                .iter()
                .filter(|r| r.status == "pending")
                .collect();
            widgets::section_header(ui, &format!("Pending player pairings ({})", pending.len()));
            for request in pending {
                theme::card(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                egui::RichText::new(&request.device_name)
                                    .size(14.0)
                                    .strong()
                                    .color(theme::tokens(ui).text),
                            );
                            theme::muted(
                                ui,
                                &format!(
                                    "{} · {} · {}",
                                    request.code, request.player_kind, request.device_id
                                ),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let current = self
                                .pairing_screen_choice
                                .get(&request.id)
                                .cloned()
                                .unwrap_or_default();
                            let selected_name = self
                                .screens
                                .iter()
                                .find(|s| s.id == current)
                                .map(|s| s.name.clone())
                                .unwrap_or_else(|| "Assign to screen…".to_string());
                            egui::ComboBox::from_id_salt(format!("pairing-{}", request.id))
                                .width(190.0)
                                .selected_text(&selected_name)
                                .show_ui(ui, |ui| {
                                    for screen in &self.screens {
                                        let mut choice = self
                                            .pairing_screen_choice
                                            .get(&request.id)
                                            .cloned()
                                            .unwrap_or_default();
                                        if ui
                                            .selectable_value(
                                                &mut choice,
                                                screen.id.clone(),
                                                &screen.name,
                                            )
                                            .changed()
                                        {
                                            self.pairing_screen_choice
                                                .insert(request.id.clone(), choice);
                                        }
                                    }
                                });
                            if ui.button("Approve").clicked() {
                                match self.pairing_screen_choice.get(&request.id) {
                                    Some(screen_id) => {
                                        match crate::backend::network::approve_pairing_request(
                                            core,
                                            request.id.clone(),
                                            screen_id.clone(),
                                        ) {
                                            Ok(()) => {
                                                toasts.push(Toast::new(
                                                    ToastKind::Success,
                                                    format!(
                                                        "{} is now paired.",
                                                        request.device_name
                                                    ),
                                                ));
                                                self.last_refresh =
                                                    Instant::now() - Duration::from_secs(3600);
                                            }
                                            Err(error) => toasts.push(Toast::new(
                                                ToastKind::Error,
                                                format!("Approval failed: {error}"),
                                            )),
                                        }
                                    }
                                    None => toasts.push(Toast::new(
                                        ToastKind::Error,
                                        "Choose the screen this player should control.",
                                    )),
                                }
                            }
                        });
                    });
                });
                ui.add_space(4.0);
            }
            ui.add_space(6.0);
        }

        // ── Content library ─────────────────────────────────────────────────
        widgets::section_header(ui, "Content library");
        theme::card(ui, |ui| {
            let path = self
                .storage
                .as_ref()
                .map(|s| s.path.clone())
                .unwrap_or_default();
            widgets::detail_line(ui, "Library", &path);
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if let Some(storage) = &self.storage {
                    theme::muted(
                        ui,
                        &format!(
                            "Used {} · free {} · total {}",
                            theme::format_bytes(storage.used_bytes),
                            theme::format_bytes(storage.free_bytes),
                            theme::format_bytes(storage.total_bytes)
                        ),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Browse…").clicked() {
                        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                            let dir = dir.to_string_lossy().to_string();
                            match crate::backend::content::set_content_directory(core, dir) {
                                Ok(storage) => {
                                    self.storage = Some(storage);
                                    toasts.push(Toast::new(
                                        ToastKind::Success,
                                        "Content library directory updated",
                                    ));
                                }
                                Err(error) => toasts.push(Toast::new(
                                    ToastKind::Error,
                                    format!("Failed to set directory: {error}"),
                                )),
                            }
                        }
                    }
                });
            });
            if let Some(storage) = &self.storage {
                let fraction = if storage.total_bytes > 0 {
                    (storage.used_bytes as f32 / storage.total_bytes as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                ui.add_space(4.0);
                let t = theme::tokens(ui);
                let (track, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width().max(120.0), 6.0),
                    egui::Sense::hover(),
                );
                ui.painter().rect_filled(track, 3.0, theme::with_alpha(t.muted, 0.18));
                let mut used = track;
                used.set_width(track.width() * fraction);
                if fraction > 0.0 {
                    ui.painter().rect_filled(used, 3.0, t.primary_fill);
                }
            }
        });
        ui.add_space(8.0);

        // ── Network diagnostics ─────────────────────────────────────────────
        widgets::section_header(ui, "Network diagnostics");
        theme::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Run checks").clicked() {
                    match core.block_on(crate::backend::network::get_network_diagnostics(core)) {
                        Ok(diag) => self.diagnostics = Some(diag),
                        Err(error) => toasts.push(Toast::new(
                            ToastKind::Error,
                            format!("Diagnostics failed: {error}"),
                        )),
                    }
                }
                if let Some(diag) = &self.diagnostics {
                    theme::muted(
                        ui,
                        &format!(
                            "Role {} · local IP {:?} · port {:?}",
                            diag.role.as_str(),
                            diag.local_ip,
                            diag.service_port
                        ),
                    );
                    if let Some(sync) = &diag.last_successful_sync {
                        theme::muted(ui, &format!("Last successful sync: {sync}"));
                    }
                }
            });
            ui.add_space(4.0);
            if let Some(diag) = &self.diagnostics {
                for check in &diag.checks {
                    let color = match check.status.as_str() {
                        "pass" => theme::tokens(ui).green,
                        "warning" => theme::tokens(ui).amber,
                        _ => theme::tokens(ui).red,
                    };
                    ui.horizontal_wrapped(|ui| {
                        theme::status_dot(ui, color, &format!("{} — {}", check.name, check.status));
                    });
                    theme::muted(ui, &check.detail);
                }
                for hint in &diag.hints {
                    ui.label(
                        egui::RichText::new(format!(" {hint}"))
                            .size(12.5)
                            .color(theme::tokens(ui).amber),
                    );
                }
                theme::muted(
                    ui,
                    &format!(
                        "Discovery: {} · Pairing: {}",
                        diag.discovery_status, diag.pairing_status
                    ),
                );
            } else {
                theme::muted(
                    ui,
                    "Run checks to see discovery, TCP and controller-health results.",
                );
            }
        });
        ui.add_space(8.0);

        // ── Truck alerts ────────────────────────────────────────────────────
        widgets::section_header(ui, "Truck alerts");
        theme::card(ui, |ui| {
            let mut minutes = crate::backend::trucks::long_wait_minutes(&core.pool);
            let changed = ui
                .horizontal(|ui| {
                    ui.label("Warn when a truck has waited");
                    ui.add(
                        egui::DragValue::new(&mut minutes)
                            .range(0..=1440)
                            .suffix(" min"),
                    )
                    .changed()
                })
                .inner;
            theme::muted(
                ui,
                "Shown on this PC: a notice and a line on the Trucks page. 0 turns it off.",
            );
            if changed {
                if let Err(error) =
                    crate::backend::trucks::set_long_wait_minutes(&core.pool, minutes)
                {
                    toasts.push(Toast::new(
                        ToastKind::Error,
                        format!("Alert limit not saved: {error}"),
                    ));
                }
            }
        });
        ui.add_space(8.0);

        // ── Driver phone numbers ────────────────────────────────────────────
        widgets::section_header(ui, "Driver phone numbers");
        theme::card(ui, |ui| {
            let mut days = crate::backend::trucks::phone_keep_days(&core.pool);
            let changed = ui
                .horizontal(|ui| {
                    ui.label("Delete after dispatch + days");
                    ui.add(egui::DragValue::new(&mut days).range(0..=3650))
                        .changed()
                })
                .inner;
            theme::muted(
                ui,
                "0 keeps them. Deletion runs about once an hour and cannot be undone here. Older backup copies still contain the numbers.",
            );
            if changed {
                if let Err(error) = crate::backend::trucks::set_phone_keep_days(&core.pool, days) {
                    toasts.push(Toast::new(
                        ToastKind::Error,
                        format!("Setting not saved: {error}"),
                    ));
                }
            }
        });
        ui.add_space(8.0);

        // ── Phone access ────────────────────────────────────────────────────
        if role == DeviceRole::Controller {
            widgets::section_header(ui, "Phone access");
            theme::card(ui, |ui| {
                let mut on = crate::lan::phone::enabled(&core.pool);
                if ui
                    .checkbox(&mut on, "Allow phones to open the gate page")
                    .changed()
                {
                    if let Err(error) = crate::lan::phone::set_enabled(&core.pool, on) {
                        toasts.push(Toast::new(
                            ToastKind::Error,
                            format!("Phone access not saved: {error}"),
                        ));
                    }
                }
                if on {
                    let port = core.server_port.lock().map(|port| *port).unwrap_or(0);
                    let address = match local_ip_address::local_ip() {
                        Ok(ip) if port != 0 => format!("http://{ip}:{port}/phone"),
                        _ => "not available yet (is the network connected?)".to_string(),
                    };
                    widgets::detail_line(ui, "Open on the phone", &address);
                }
                theme::muted(
                    ui,
                    "People sign in with their app account and can add trucks and mark Loading in and Loading out. The connection is not encrypted: use it only on the plant's own Wi-Fi, never over the internet or a guest network.",
                );
            });
            ui.add_space(8.0);
        }

        // ── Voice announcements ─────────────────────────────────────────────
        widgets::section_header(ui, "Voice announcements");
        theme::card(ui, |ui| {
            let mut on = crate::voice::enabled(&core.pool);
            if ui
                .checkbox(&mut on, "Announce truck calls on this PC")
                .changed()
            {
                let saved = crate::voice::set_enabled(&core.pool, on)
                    .and_then(|()| crate::voice::create_folders(&core.config_dir));
                if let Err(error) = saved {
                    toasts.push(Toast::new(
                        ToastKind::Error,
                        format!("Voice setting not saved: {error}"),
                    ));
                }
            }
            theme::muted(
                ui,
                "A truck is announced when it is marked Loading in. Turn this on only on the PC connected to the speaker.",
            );
            let dir = crate::voice::voice_dir(&core.config_dir);
            widgets::detail_line(ui, "Recordings folder", &dir.display().to_string());
            for (code, label) in crate::voice::LANGUAGES {
                let missing = crate::voice::missing_clips(&dir.join(code)).len();
                let state = match missing {
                    0 => "recordings complete".to_string(),
                    n => format!("{n} of 38 recordings missing"),
                };
                theme::muted(ui, &format!("{label} ({code}): {state}"));
            }
            theme::muted(
                ui,
                "Without recordings the computer's own voice speaks in English. The file names are listed in the README.",
            );
            ui.add_space(4.0);
            if ui.button("Test announcement").clicked() {
                let dir = core.config_dir.clone();
                std::thread::spawn(move || {
                    if let Err(error) = crate::voice::announce(&dir, "GJ 05 AB 1234", Some("d1")) {
                        tracing::warn!("Test announcement failed: {error}");
                    }
                });
                toasts.push(Toast::new(
                    ToastKind::Info,
                    "Playing test announcement. If you hear nothing, check the speaker volume.",
                ));
            }
        });
        ui.add_space(8.0);

        // ── Support ─────────────────────────────────────────────────────────
        widgets::section_header(ui, "Support");
        theme::card(ui, |ui| {
            theme::muted(
                ui,
                "Saves the app log and a summary of this PC's setup in one ZIP to send for help. It does not include the database, passwords or driver details. It does include screen names and network addresses.",
            );
            ui.add_space(4.0);
            if ui.button("Export support file").clicked() {
                let name = format!(
                    "clarix-support-{}.zip",
                    chrono::Local::now().format("%Y-%m-%d")
                );
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("ZIP archive", &["zip"])
                    .set_file_name(name)
                    .save_file()
                {
                    toasts.push(
                        match crate::support::export_support_file(&core.pool, &core.config_dir, &path)
                        {
                            Ok(()) => Toast::new(ToastKind::Success, "Support file saved"),
                            Err(error) => Toast::new(
                                ToastKind::Error,
                                format!("Export failed: {error}"),
                            ),
                        },
                    );
                }
            }
        });
        ui.add_space(8.0);

        // ── Backups ─────────────────────────────────────────────────────────
        widgets::section_header(ui, "Database backups");
        theme::card(ui, |ui| {
            let dir = crate::backend::backup::backup_dir(&core.config_dir);
            let last = crate::backend::backup::latest_backup(&dir)
                .map(|time| {
                    chrono::DateTime::<chrono::Local>::from(time)
                        .format("%d %b %Y, %H:%M")
                        .to_string()
                })
                .unwrap_or_else(|| "None yet".to_string());
            widgets::detail_line(ui, "Last backup", &last);
            widgets::detail_line(ui, "Folder", &dir.display().to_string());
            theme::muted(
                ui,
                "A copy is saved every day and the last 14 are kept. Images and videos are not included. Copy the folder to another drive from time to time; the restore steps are in the README.",
            );
            ui.add_space(4.0);
            if ui.button("Back up now").clicked() {
                match crate::backend::backup::backup_now(&core.pool, &core.config_dir, &dir) {
                    Ok(()) => toasts.push(Toast::new(ToastKind::Success, "Database backed up")),
                    Err(error) => toasts.push(Toast::new(
                        ToastKind::Error,
                        format!("Backup failed: {error}"),
                    )),
                }
            }
        });
        ui.add_space(8.0);

        // ── About ───────────────────────────────────────────────────────────
        widgets::section_header(ui, "About");
        theme::card(ui, |ui| {
            let identity = crate::backend::network::get_device_identity(core);
            ui.label(
                egui::RichText::new("Clarix")
                    .size(14.0)
                    .strong()
                    .color(theme::tokens(ui).text),
            );
            theme::muted(ui, &format!("Version {}", env!("CARGO_PKG_VERSION")));
            theme::muted(
                ui,
                &format!(
                    "Device ID: {}",
                    identity
                        .as_ref()
                        .map(|i| i.device_id.clone())
                        .unwrap_or_default()
                ),
            );
            widgets::detail_line(ui, "Data directory", &core.config_dir.display().to_string());
            theme::muted(
                ui,
                "Manage signage, content, and operations across your local network.",
            );
        });
    }

    fn refresh(&mut self, core: &Arc<AppCore>) {
        if let Ok(screens) = crate::backend::screens::get_screens(&core.pool) {
            self.screens = screens;
        }
        if let Ok(storage) = crate::backend::content::get_content_storage(core) {
            self.storage = Some(storage);
        }
        if let Ok(identity) = crate::backend::network::get_device_identity(core) {
            if self.controller_url.is_empty() {
                self.controller_url = identity.controller_url.clone().unwrap_or_default();
            }
            if identity.role == DeviceRole::Controller {
                if let Ok(requests) = crate::backend::network::get_pairing_requests(core) {
                    self.pairing_requests = requests;
                }
            }
            self.discovered = crate::backend::lan::get_network_peers(core)
                .into_iter()
                .filter(|peer| peer.is_controller)
                .collect();
        }
    }
}
