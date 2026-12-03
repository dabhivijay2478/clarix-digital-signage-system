use std::sync::Arc;
use std::time::Instant;

use eframe::Storage;
use egui::Ui;

use crate::models::{AdminRole, AuthSession, AuthUser, DeviceIdentity};
use crate::state::AppCore;
use crate::theme;
use crate::ui;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Dashboard,
    Screens,
    Content,
    Playlists,
    Schedule,
    Trucks,
    Marquee,
    Production,
    Analytics,
    Database,
    Settings,
    Team,
    Player,
}

impl Page {
    pub fn title(self) -> &'static str {
        match self {
            Page::Dashboard => "Dashboard",
            Page::Screens => "Screens",
            Page::Content => "Content",
            Page::Playlists => "Playlists",
            Page::Schedule => "Schedule",
            Page::Trucks => "Trucks",
            Page::Marquee => "Marquee",
            Page::Production => "Production",
            Page::Analytics => "Analytics",
            Page::Database => "Database",
            Page::Settings => "Settings",
            Page::Team => "Team",
            Page::Player => "Player",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Success,
    Error,
    Info,
}

pub struct Toast {
    pub kind: ToastKind,
    pub text: String,
    pub created: Instant,
}

impl Toast {
    pub fn new(kind: ToastKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            created: Instant::now(),
        }
    }
}

pub struct ClarixApp {
    pub core: Arc<AppCore>,
    pub session: Option<AuthSession>,
    pub page: Page,
    pub toasts: Vec<Toast>,
    pub identity_cache: Option<DeviceIdentity>,
    last_identity_fetch: Instant,
    appearance: theme::AppearancePreference,
    navigation_open: bool,
    sidebar_hidden: bool,
    back_stack: Vec<Page>,
    forward_stack: Vec<Page>,
    nav_filter: String,
    nav_counts: NavCounts,
    last_counts_fetch: Instant,
    /// Trucks already announced as waiting too long.
    announced_waits: std::collections::HashSet<String>,

    pub login: ui::login::LoginPage,
    pub dashboard: ui::dashboard::DashboardPage,
    pub screens: ui::screens::ScreensPage,
    pub content: ui::content::ContentPage,
    pub playlists: ui::playlists::PlaylistsPage,
    pub schedule: ui::schedule::SchedulePage,
    pub trucks: ui::trucks::TrucksPage,
    pub marquee: ui::marquee::MarqueePage,
    pub analytics: ui::analytics::AnalyticsPage,
    pub database: ui::database_view::DatabasePage,
    pub settings: ui::settings::SettingsPage,
    pub team: ui::team::TeamPage,
    pub production: ui::production::ProductionPage,
    pub player: ui::player::PlayerPage,
}

impl ClarixApp {
    pub fn new(cc: &eframe::CreationContext<'_>, core: Arc<AppCore>) -> Self {
        let mut saved_token = String::new();
        let mut saved_page = String::new();
        let storage = cc.storage.as_ref();
        if let Some(storage) = storage {
            saved_token = storage
                .get_string("clarix_session_token")
                .unwrap_or_default();
            saved_page = storage.get_string("clarix_page").unwrap_or_default();
        }

        let mut session = None;
        if !saved_token.is_empty() {
            if let Ok(Some(user)) = crate::backend::auth::get_current_user(&core, &saved_token) {
                session = Some(AuthSession {
                    token: saved_token,
                    expires_at: user.created_at + chrono::Duration::days(365),
                    user,
                });
            }
        }

        let appearance = theme::AppearancePreference::load(cc.storage);
        appearance.apply(&cc.egui_ctx);
        let page = page_from_name(&saved_page).unwrap_or(Page::Dashboard);

        Self {
            core,
            session,
            page,
            toasts: Vec::new(),
            identity_cache: None,
            appearance,
            navigation_open: false,
            sidebar_hidden: cc
                .storage
                .and_then(|s| s.get_string("clarix_sidebar_hidden"))
                .as_deref()
                == Some("true"),
            back_stack: Vec::new(),
            forward_stack: Vec::new(),
            nav_filter: String::new(),
            nav_counts: NavCounts::default(),
            last_counts_fetch: Instant::now() - std::time::Duration::from_secs(60),
            announced_waits: Default::default(),
            last_identity_fetch: Instant::now() - std::time::Duration::from_secs(60),
            login: ui::login::LoginPage::default(),
            dashboard: ui::dashboard::DashboardPage::default(),
            screens: ui::screens::ScreensPage::default(),
            content: ui::content::ContentPage::default(),
            playlists: ui::playlists::PlaylistsPage::default(),
            schedule: ui::schedule::SchedulePage::default(),
            trucks: ui::trucks::TrucksPage::default(),
            marquee: ui::marquee::MarqueePage::default(),
            analytics: ui::analytics::AnalyticsPage::default(),
            database: ui::database_view::DatabasePage::default(),
            settings: ui::settings::SettingsPage::default(),
            team: ui::team::TeamPage::default(),
            production: ui::production::ProductionPage::default(),
            player: ui::player::PlayerPage::default(),
        }
    }

    /// One notice, on whichever page is open, when a truck passes the limit.
    fn announce_long_waits(&mut self) {
        use crate::backend::trucks;
        let is_controller = self
            .identity_cache
            .as_ref()
            .is_some_and(|i| i.role == crate::models::DeviceRole::Controller);
        if !is_controller {
            return;
        }
        let minutes = trucks::long_wait_minutes(&self.core.pool);
        let Ok(queue) = trucks::get_active_trucks(&self.core.pool) else {
            return;
        };
        let late = trucks::long_waiting(&queue, minutes, chrono::Utc::now());
        let new: Vec<&str> = late
            .iter()
            .filter(|(t, _)| !self.announced_waits.contains(&t.id))
            .map(|(t, _)| t.registration_number.as_str())
            .collect();
        let message = match new.as_slice() {
            [] => None,
            [one] => Some(format!("Truck {one} has waited over {minutes} min")),
            many => Some(format!("{} trucks have waited over {minutes} min", many.len())),
        };
        self.announced_waits = late.iter().map(|(t, _)| t.id.clone()).collect();
        if let Some(message) = message {
            self.toasts.push(Toast::new(ToastKind::Info, message));
        }
    }

    pub fn user(&self) -> Option<&AuthUser> {
        self.session.as_ref().map(|session| &session.user)
    }

    pub fn is_super_admin(&self) -> bool {
        matches!(
            self.user().map(|u| u.role.clone()),
            Some(AdminRole::SuperAdmin | AdminRole::SiteSuperAdmin)
        )
    }
}

fn page_from_name(name: &str) -> Option<Page> {
    [
        ("Dashboard", Page::Dashboard),
        ("Screens", Page::Screens),
        ("Content", Page::Content),
        ("Playlists", Page::Playlists),
        ("Schedule", Page::Schedule),
        ("Trucks", Page::Trucks),
        ("Marquee", Page::Marquee),
        ("Production", Page::Production),
        ("Analytics", Page::Analytics),
        ("Database", Page::Database),
        ("Settings", Page::Settings),
        ("Team", Page::Team),
        ("Player", Page::Player),
    ]
    .into_iter()
    .find(|(label, _)| *label == name)
    .map(|(_, page)| page)
}

impl eframe::App for ClarixApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let signed_in = self.session.is_some();

        if !signed_in {
            // Login takes the whole window.
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(theme::tokens(ui).bg))
                .show(ui, |ui| {
                    if let Some(session) = self.login.show(ui, &self.core, &mut self.appearance) {
                        self.session = Some(session);
                        self.page = Page::Dashboard;
                    }
                });
        } else if self.page == Page::Player {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(theme::tokens(ui).bg))
                .show(ui, |ui| {
                    self.player.show(ui, &self.core);
                    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                        if self.player.exit_to_admin() {
                            self.page = Page::Dashboard;
                        }
                    }
                });
        } else {
            // Admin shell: side/top panels + content panel are added directly to
            // the root ui. A full-size CentralPanel must NOT come first — it would
            // consume all remaining space and starve the panels (blank window).
            self.draw_admin_layout(ui);
        }

        draw_toasts(ui, &mut self.toasts);
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.toasts
            .retain(|toast| toast.created.elapsed() < std::time::Duration::from_secs(4));

        if self.last_identity_fetch.elapsed() >= std::time::Duration::from_secs(5) {
            self.last_identity_fetch = Instant::now();
            if let Ok(identity) = crate::backend::network::get_device_identity(&self.core) {
                self.identity_cache = Some(identity);
            }
        }

        if self.session.is_some()
            && self.last_counts_fetch.elapsed() >= std::time::Duration::from_secs(5)
        {
            self.last_counts_fetch = Instant::now();
            self.nav_counts = load_nav_counts(&self.core);
            self.announce_long_waits();
        }

        if self.page == Page::Player {
            self.player.logic(&self.core, ctx);
        }

        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }

    fn save(&mut self, storage: &mut dyn Storage) {
        self.appearance.save(storage);
        if let Some(session) = &self.session {
            storage.set_string("clarix_session_token", session.token.clone());
        }
        storage.set_string("clarix_page", self.page.title().to_string());
        storage.set_string(
            "clarix_sidebar_hidden",
            if self.sidebar_hidden { "true" } else { "false" }.to_string(),
        );
    }
}

impl ClarixApp {
    fn sign_out(&mut self) {
        if let Some(session) = self.session.take() {
            let core = self.core.clone();
            std::thread::spawn(move || {
                let _ = crate::backend::auth::logout_user(&core, session.token);
            });
        }
        self.session = None;
        self.page = Page::Dashboard;
    }

    /// Switch pages, recording history for back/forward.
    pub fn navigate(&mut self, page: Page) {
        self.navigation_open = false;
        if page == self.page {
            return;
        }
        self.back_stack.push(self.page);
        if self.back_stack.len() > 50 {
            self.back_stack.remove(0);
        }
        self.forward_stack.clear();
        self.page = page;
    }

    fn go_back(&mut self) {
        if let Some(page) = self.back_stack.pop() {
            self.forward_stack.push(self.page);
            self.page = page;
        }
    }

    fn go_forward(&mut self) {
        if let Some(page) = self.forward_stack.pop() {
            self.back_stack.push(self.page);
            self.page = page;
        }
    }

    fn handle_shortcuts(&mut self, ui: &mut Ui) {
        use egui::{Key, Modifiers};
        const JUMP: [(Key, Page); 9] = [
            (Key::Num1, Page::Dashboard),
            (Key::Num2, Page::Screens),
            (Key::Num3, Page::Content),
            (Key::Num4, Page::Playlists),
            (Key::Num5, Page::Schedule),
            (Key::Num6, Page::Trucks),
            (Key::Num7, Page::Marquee),
            (Key::Num8, Page::Production),
            (Key::Num9, Page::Analytics),
        ];
        let (back, forward, toggle, jump) = ui.input_mut(|i| {
            let back = i.consume_key(Modifiers::COMMAND, Key::OpenBracket);
            let forward = i.consume_key(Modifiers::COMMAND, Key::CloseBracket);
            let toggle = i.consume_key(Modifiers::COMMAND, Key::Backslash);
            let jump = JUMP
                .iter()
                .find(|(key, _)| i.consume_key(Modifiers::COMMAND, *key))
                .map(|(_, page)| *page);
            (back, forward, toggle, jump)
        });
        if back {
            self.go_back();
        }
        if forward {
            self.go_forward();
        }
        if toggle {
            self.sidebar_hidden = !self.sidebar_hidden;
        }
        if let Some(page) = jump {
            self.navigate(page);
        }
    }

    fn draw_admin_layout(&mut self, ui: &mut Ui) {
        use ui::layout::{navigation, Navigation};
        self.handle_shortcuts(ui);
        let mode = navigation(ui.ctx().content_rect().width());
        let t = theme::tokens(ui);

        // Floating sidebar: a rounded panel inset from the window edges.
        let docked = mode != Navigation::Drawer && !self.sidebar_hidden;
        if mode != Navigation::Drawer {
            self.navigation_open = false;
        }
        if docked || self.navigation_open {
            let rail = mode == Navigation::Rail && !self.navigation_open;
            egui::Panel::left(if docked { "sidebar" } else { "navigation-drawer" })
                .exact_size(if rail { 68.0 } else { 240.0 })
                .resizable(false)
                .show_separator_line(false)
                .frame(
                    egui::Frame::new()
                        .fill(t.bg)
                        .inner_margin(egui::Margin { left: 8, right: 0, top: 8, bottom: 8 }),
                )
                .show(ui, |ui| {
                    egui::Frame::new()
                        .fill(t.panel)
                        .stroke(egui::Stroke::new(1.0, t.hairline))
                        .corner_radius(14.0)
                        .inner_margin(egui::Margin::same(if rail { 8 } else { 10 }))
                        .show(ui, |ui| {
                            ui.set_min_size(ui.available_size());
                            draw_sidebar(ui, self, rail);
                        });
                });
        }

        // Unified toolbar: sidebar toggle, history, live status.
        egui::Panel::top("topbar")
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(t.bg)
                    .inner_margin(egui::Margin { left: 12, right: 16, top: 10, bottom: 6 }),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    if mode == Navigation::Drawer {
                        if ui::icons::button(ui, ui::icons::Icon::Sidebar, "Show navigation").clicked() {
                            self.navigation_open = !self.navigation_open;
                        }
                    } else {
                        let tip = if self.sidebar_hidden { "Show sidebar" } else { "Hide sidebar" };
                        if ui::icons::button(ui, ui::icons::Icon::Sidebar, &format!("{tip} ({}\\)", cmd_label()))
                            .clicked()
                        {
                            self.sidebar_hidden = !self.sidebar_hidden;
                        }
                    }
                    ui.add_space(6.0);
                    let can_back = !self.back_stack.is_empty();
                    let can_forward = !self.forward_stack.is_empty();
                    if ui
                        .add_enabled_ui(can_back, |ui| {
                            ui::icons::button(ui, ui::icons::Icon::ChevronLeft, &format!("Back ({}[)", cmd_label()))
                        })
                        .inner
                        .clicked()
                    {
                        self.go_back();
                    }
                    if ui
                        .add_enabled_ui(can_forward, |ui| {
                            ui::icons::button(ui, ui::icons::Icon::ChevronRight, &format!("Forward ({}])", cmd_label()))
                        })
                        .inner
                        .clicked()
                    {
                        self.go_forward();
                    }
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(self.page.title())
                            .size(13.0)
                            .color(t.muted),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let port = self.core.server_port.lock().map(|p| *p).unwrap_or(0);
                        let role = self
                            .identity_cache
                            .as_ref()
                            .map(|d| d.role.as_str())
                            .unwrap_or("Controller");
                        let (text, color) = if port > 0 {
                            (format!("{role} · port {port}"), t.green)
                        } else {
                            (format!("{role} · server offline"), t.muted)
                        };
                        ui.label(egui::RichText::new(text).size(12.0).color(t.muted));
                        let (dot, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                        ui.painter().circle_filled(dot.center(), 3.5, color);
                    });
                });
            });

        let mut nav_target = None;
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(t.bg)
                    .inner_margin(egui::Margin { left: 24, right: 24, top: 8, bottom: 16 }),
            )
            .show(ui, |ui| {
                let core = self.core.clone();
                egui::ScrollArea::vertical()
                    .id_salt(("page", self.page.title()))
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        // Cap line length on very wide windows and centre the column.
                        const MAX_CONTENT_WIDTH: f32 = 1360.0;
                        let spacing = ui.spacing().item_spacing.x;
                        let full = ui.available_width();
                        let column = (full - spacing).min(MAX_CONTENT_WIDTH);
                        let gutter = ((full - column - spacing) / 2.0).max(0.0);
                        ui.horizontal_top(|ui| {
                            ui.add_space(gutter);
                            ui.vertical(|ui| {
                                ui.set_width(column);
                                let toasts = &mut self.toasts;
                                match self.page {
                                    Page::Dashboard => self.dashboard.show(ui, &core, toasts),
                                    Page::Screens => self.screens.show(ui, &core, toasts),
                                    Page::Content => self.content.show(ui, &core, toasts),
                                    Page::Playlists => self.playlists.show(ui, &core, toasts),
                                    Page::Schedule => self.schedule.show(ui, &core, toasts),
                                    Page::Trucks => {
                                        self.trucks.actor = self
                                            .session
                                            .as_ref()
                                            .map(|s| s.user.email.clone())
                                            .unwrap_or_default();
                                        self.trucks.show(ui, &core, toasts);
                                    }
                                    Page::Marquee => self.marquee.show(ui, &core, toasts),
                                    Page::Production => self.production.show(ui, &core, toasts),
                                    Page::Analytics => self.analytics.show(ui, &core, toasts),
                                    Page::Database => self.database.show(ui, &core, toasts),
                                    Page::Settings => {
                                        self.settings.show(ui, &core, toasts, &mut self.appearance);
                                    }
                                    Page::Team => {
                                        let session = self.session.clone();
                                        self.team.show(ui, &core, toasts, session.as_ref());
                                    }
                                    Page::Player => self.player.show(ui, &core),
                                }
                                nav_target = self.dashboard.navigate_to.take();
                            });
                        });
                    });
            });
        if let Some(page) = nav_target {
            self.navigate(page);
        }
        if self.navigation_open && ui.ctx().input(|i| i.key_pressed(egui::Key::Escape)) {
            self.navigation_open = false;
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct NavCounts {
    screens: i64,
    screens_online: i64,
    content: i64,
    playlists: i64,
    trucks: i64,
}

/// Cheap COUNT(*) queries for the sidebar badges.
fn load_nav_counts(core: &AppCore) -> NavCounts {
    let Ok(conn) = core.pool.get() else {
        return NavCounts::default();
    };
    let count = |sql: &str| conn.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap_or(0);
    let cutoff = (chrono::Utc::now() - chrono::Duration::seconds(60)).to_rfc3339();
    NavCounts {
        screens: count("SELECT COUNT(*) FROM screens"),
        screens_online: conn
            .query_row(
                "SELECT COUNT(*) FROM screens WHERE last_seen >= ?1",
                [cutoff],
                |row| row.get::<_, i64>(0),
            )
            .unwrap_or(0),
        content: count("SELECT COUNT(*) FROM content_items"),
        playlists: count("SELECT COUNT(*) FROM playlists"),
        trucks: count("SELECT COUNT(*) FROM active_trucks WHERE out_at IS NULL"),
    }
}

/// Platform name of the command modifier, for tooltips.
fn cmd_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Cmd+"
    } else {
        "Ctrl+"
    }
}

fn initials_of(name: &str) -> String {
    name.split_whitespace()
        .filter_map(|word| word.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase()
}

fn page_icon(page: Page) -> ui::icons::Icon {
    use ui::icons::Icon;
    match page {
        Page::Dashboard => Icon::Dashboard,
        Page::Screens => Icon::Screen,
        Page::Content => Icon::Content,
        Page::Playlists | Page::Player => Icon::Play,
        Page::Schedule => Icon::Calendar,
        Page::Trucks => Icon::Truck,
        Page::Marquee => Icon::Message,
        Page::Production | Page::Analytics => Icon::Chart,
        Page::Database => Icon::Database,
        Page::Settings => Icon::Settings,
        Page::Team => Icon::Team,
    }
}

fn nav_count(app: &ClarixApp, page: Page) -> Option<String> {
    let c = app.nav_counts;
    let value = match page {
        Page::Screens if c.screens > 0 => format!("{}/{}", c.screens_online, c.screens),
        Page::Content if c.content > 0 => c.content.to_string(),
        Page::Playlists if c.playlists > 0 => c.playlists.to_string(),
        Page::Trucks if c.trucks > 0 => c.trucks.to_string(),
        _ => return None,
    };
    Some(value)
}

fn draw_sidebar(ui: &mut Ui, app: &mut ClarixApp, rail: bool) {
    let t = theme::tokens(ui);
    let radius = theme::PlatformStyle::current().radius.saturating_sub(2);

    // App identity: a small solid mark plus the name, like a Mac app's sidebar header.
    ui.horizontal(|ui| {
        let (mark, _) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::hover());
        let mark = if rail {
            egui::Rect::from_center_size(
                egui::pos2(ui.max_rect().center().x, mark.center().y),
                mark.size(),
            )
        } else {
            mark
        };
        ui.painter().rect_filled(mark, 7.0, t.primary_fill);
        ui::icons::paint(ui.painter(), mark.shrink(6.0), ui::icons::Icon::Screen, egui::Color32::WHITE);
        if !rail {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(egui::RichText::new("Clarix").size(14.0).strong());
                ui.label(egui::RichText::new("MG Enterprise").size(11.0).color(t.muted));
            });
        }
    });
    ui.add_space(10.0);

    // Filter field.
    if !rail {
        let (field, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), egui::Sense::hover());
        ui.painter()
            .rect_filled(field, 7.0, theme::with_alpha(t.text, 0.06));
        ui::icons::paint(
            ui.painter(),
            egui::Rect::from_center_size(field.left_center() + egui::vec2(14.0, 0.0), egui::vec2(13.0, 13.0)),
            ui::icons::Icon::Search,
            t.muted,
        );
        let mut field_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(field.with_min_x(field.left() + 26.0).shrink2(egui::vec2(4.0, 0.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let edit = field_ui.add(
            egui::TextEdit::singleline(&mut app.nav_filter)
                .hint_text("Search")
                .frame(egui::Frame::NONE)
                .align(egui::Align2::LEFT_CENTER)
                .min_size(egui::vec2(0.0, 28.0))
                .desired_width(f32::INFINITY),
        );
        if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            app.nav_filter.clear();
        }
        ui.add_space(4.0);
    }

    let filter = app.nav_filter.trim().to_lowercase();
    let mut target = None;
    let footer_height = 52.0;
    egui::ScrollArea::vertical()
        .id_salt("navigation-scroll")
        .max_height((ui.available_height() - footer_height).max(120.0))
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            let mut first_match = None;
            for (section, pages) in [
                (
                    "Workspace",
                    &[Page::Dashboard, Page::Screens, Page::Content, Page::Playlists, Page::Schedule][..],
                ),
                ("Operations", &[Page::Trucks, Page::Marquee, Page::Production][..]),
                ("Insights", &[Page::Analytics, Page::Database][..]),
                ("System", &[Page::Settings, Page::Player, Page::Team][..]),
            ] {
                let visible: Vec<Page> = pages
                    .iter()
                    .copied()
                    .filter(|page| *page != Page::Team || app.is_super_admin())
                    .filter(|page| filter.is_empty() || page.title().to_lowercase().contains(&filter))
                    .collect();
                if visible.is_empty() {
                    continue;
                }
                if !rail {
                    ui.add_space(10.0);
                    ui.label(egui::RichText::new(section).size(11.0).strong().color(theme::with_alpha(t.muted, 0.85)));
                    ui.add_space(3.0);
                } else {
                    ui.add_space(8.0);
                }
                for page in visible {
                    first_match.get_or_insert(page);
                    let selected = app.page == page;
                    let response = ui.add_sized(
                        [ui.available_width(), 28.0],
                        egui::Button::new("").frame(false),
                    );
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, page.title())
                    });
                    if selected {
                        ui.painter().rect_filled(response.rect, radius, t.primary_fill);
                    } else if response.hovered() {
                        ui.painter()
                            .rect_filled(response.rect, radius, theme::with_alpha(t.text, 0.07));
                    }
                    let ink = if selected { t.on_primary } else { t.text };
                    let icon_ink = if selected { t.on_primary } else { t.primary };
                    let center = if rail {
                        response.rect.center()
                    } else {
                        egui::pos2(response.rect.left() + 16.0, response.rect.center().y)
                    };
                    ui::icons::paint(
                        ui.painter(),
                        egui::Rect::from_center_size(center, egui::vec2(15.0, 15.0)),
                        page_icon(page),
                        icon_ink,
                    );
                    if !rail {
                        ui.painter().text(
                            egui::pos2(response.rect.left() + 32.0, response.rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            page.title(),
                            egui::FontId::proportional(13.0),
                            ink,
                        );
                        if let Some(count) = nav_count(app, page) {
                            ui.painter().text(
                                egui::pos2(response.rect.right() - 8.0, response.rect.center().y),
                                egui::Align2::RIGHT_CENTER,
                                count,
                                egui::FontId::proportional(11.5),
                                if selected { theme::with_alpha(t.on_primary, 0.8) } else { t.muted },
                            );
                        }
                    }
                    if response.on_hover_text(page.title()).clicked() {
                        target = Some(page);
                    }
                }
            }
            if !filter.is_empty() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                target = target.or(first_match);
            }
        });
    if let Some(page) = target {
        if !app.nav_filter.is_empty() {
            app.nav_filter.clear();
        }
        app.navigate(page);
    }

    // Footer: the signed-in account, which opens the account menu.
    let account = app.user().map(|u| (u.name.clone(), u.role.as_str().to_string()));
    let Some((name, role)) = account else { return };
    ui.add_space(4.0);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 40.0), egui::Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(rect, radius, theme::with_alpha(t.text, 0.07));
    }
    let avatar = egui::Rect::from_center_size(
        if rail { rect.center() } else { rect.left_center() + egui::vec2(16.0, 0.0) },
        egui::vec2(26.0, 26.0),
    );
    ui.painter().circle_filled(avatar.center(), 13.0, theme::with_alpha(t.muted, 0.35));
    ui.painter().text(
        avatar.center(),
        egui::Align2::CENTER_CENTER,
        initials_of(&name),
        egui::FontId::proportional(11.0),
        t.text,
    );
    if !rail {
        let text_x = avatar.right() + 8.0;
        let clip = rect.with_min_x(text_x).shrink2(egui::vec2(0.0, 2.0));
        let painter = ui.painter().with_clip_rect(clip.intersect(ui.clip_rect()));
        painter.text(
            egui::pos2(text_x, rect.center().y - 7.0),
            egui::Align2::LEFT_CENTER,
            &name,
            egui::FontId::proportional(12.5),
            t.text,
        );
        painter.text(
            egui::pos2(text_x, rect.center().y + 8.0),
            egui::Align2::LEFT_CENTER,
            &role,
            egui::FontId::proportional(11.0),
            t.muted,
        );
    }
    let response = response.on_hover_text("Account");
    let mut sign_out = false;
    egui::Popup::menu(&response).show(|ui| {
        ui.set_min_width(200.0);
        ui.label(egui::RichText::new(&name).strong());
        theme::muted(ui, &role);
        ui.separator();
        theme::appearance_control(ui, &mut app.appearance);
        ui.separator();
        if ui.button("Sign out").clicked() {
            sign_out = true;
            ui.close();
        }
    });
    if sign_out {
        app.sign_out();
    }
}

fn draw_toasts(ui: &mut Ui, toasts: &mut Vec<Toast>) {
    if toasts.is_empty() {
        return;
    }
    egui::Area::new(egui::Id::unique("notices"))
        .anchor(egui::Align2::RIGHT_TOP, [-16.0, 56.0])
        .order(egui::Order::Tooltip)
        .show(ui.ctx(), |ui| {
            ui.set_width(320.0_f32.min(ui.ctx().content_rect().width() - 32.0));
            for toast in toasts.iter().rev().take(3) {
                let t = theme::tokens(ui);
                let (label, color) = match toast.kind {
                    ToastKind::Success => ("Done", t.green),
                    ToastKind::Error => ("Something went wrong", t.red),
                    ToastKind::Info => ("Clarix", t.primary),
                };
                egui::Frame::new()
                    .fill(t.card)
                    .stroke(egui::Stroke::new(1.0, t.hairline))
                    .shadow(egui::Shadow {
                        offset: [0, 6],
                        blur: 20,
                        spread: 0,
                        color: t.shadow,
                    })
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .corner_radius(12.0)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let (dot, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                            ui.painter().circle_filled(dot.center(), 3.5, color);
                            ui.label(egui::RichText::new(label).size(12.5).strong());
                        });
                        ui.add(egui::Label::new(egui::RichText::new(&toast.text).size(12.5).color(t.muted)).wrap());
                    });
                ui.add_space(6.0);
            }
        });
}

#[cfg(any(test, debug_assertions))]
#[path = "ui_review.rs"]
mod ui_review;

#[cfg(debug_assertions)]
pub(crate) fn run_ui_review() {
    ui_review::run();
}
