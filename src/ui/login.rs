use std::sync::Arc;

use egui::{Align2, FontId, RichText};

use crate::state::AppCore;
use crate::theme;

pub struct LoginPage {
    email: String,
    password: String,
    invite_code: String,
    invite_name: String,
    invite_password: String,
    mode: LoginMode,
    admin_name: String,
    /// Checked once: a fresh install starts on the create-admin form.
    checked_first_run: bool,
    error: Option<String>,
}

#[derive(PartialEq)]
enum LoginMode {
    SignIn,
    AcceptInvite,
    CreateAdmin,
}

impl Default for LoginPage {
    fn default() -> Self {
        Self {
            email: String::new(),
            password: String::new(),
            invite_code: String::new(),
            invite_name: String::new(),
            invite_password: String::new(),
            mode: LoginMode::SignIn,
            admin_name: String::new(),
            checked_first_run: false,
            error: None,
        }
    }
}

impl LoginPage {
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        core: &Arc<AppCore>,
        appearance: &mut theme::AppearancePreference,
    ) -> Option<crate::models::AuthSession> {
        let mut session = None;

        if !self.checked_first_run {
            self.checked_first_run = true;
            let first_run = core
                .pool
                .get()
                .ok()
                .and_then(|conn| crate::backend::auth::needs_first_admin(&conn).ok());
            if first_run == Some(true) {
                self.mode = LoginMode::CreateAdmin;
            }
        }

        ui.painter()
            .rect_filled(ui.clip_rect(), 0.0, theme::tokens(ui).bg);
        let outer = ui.available_rect_before_wrap();

        // One centred sign-in panel, placed slightly above the optical middle.
        let size = egui::vec2(
            360.0_f32.min(outer.width() - 32.0),
            460.0_f32.min(outer.height() - 48.0),
        );
        let mut card_rect = Align2::CENTER_CENTER.align_size_within_rect(size, outer);
        card_rect = card_rect.translate(egui::vec2(0.0, -(outer.height() * 0.04).min(32.0)));
        let mut card_child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(card_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        egui::ScrollArea::vertical()
            .id_salt("login-form")
            .show(&mut card_child, |ui| {
                draw_sign_in_card(ui, core, self, &mut session)
            });

        // Appearance sits quietly in the bottom-left corner.
        let corner = egui::Rect::from_min_size(
            outer.left_bottom() + egui::vec2(16.0, -40.0),
            egui::vec2(320.0, 32.0),
        );
        let mut corner_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(corner)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        theme::appearance_control(&mut corner_ui, appearance);

        draw_footer(ui);

        session // value returned
    }

    fn error_banner(ui: &mut egui::Ui, message: &str) {
        ui.add_space(6.0);
        egui::Frame::new()
            .fill(theme::with_alpha(theme::tokens(ui).red, 0.14))
            .stroke(egui::Stroke::new(
                1.0,
                theme::with_alpha(theme::tokens(ui).red, 0.55),
            ))
            .inner_margin(egui::Margin::symmetric(10, 7))
            .corner_radius(7.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(message.to_string())
                        .color(theme::tokens(ui).red)
                        .size(12.5),
                );
            });
    }

    fn field_label(ui: &mut egui::Ui, text: &str) {
        ui.label(
            RichText::new(text)
                .size(12.0)
                .color(theme::tokens(ui).muted),
        );
        ui.add_space(1.0);
    }

    fn auth_button(ui: &mut egui::Ui, label: &str) -> bool {
        ui.add_space(2.0);
        let response = ui.add_sized(
            [ui.available_width(), 30.0],
            egui::Button::new(
                RichText::new(label.to_string())
                    .size(13.0)
                    .color(theme::tokens(ui).on_primary),
            )
            .fill(theme::tokens(ui).primary_fill)
            .corner_radius(6.0),
        );
        response.clicked()
    }
}

fn draw_sign_in_card(
    ui: &mut egui::Ui,
    core: &Arc<AppCore>,
    page: &mut LoginPage,
    session: &mut Option<crate::models::AuthSession>,
) {
    egui::Frame::new()
        .fill(theme::tokens(ui).card)
        .stroke(egui::Stroke::new(1.0, theme::tokens(ui).hairline))
        .shadow(egui::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: theme::tokens(ui).shadow,
        })
        .inner_margin(egui::Margin::same(24))
        .corner_radius(12.0)
        .show(ui, |ui| {
            // Frame content inherits the top_down layout from the card container,
            // and is exactly 356px wide (408 card − 2×26 margin).
            match page.mode {
                LoginMode::SignIn => page.sign_in(ui, core, session),
                LoginMode::AcceptInvite => page.accept_invite(ui, core, session),
                LoginMode::CreateAdmin => page.create_admin(ui, core, session),
            }
        });
}

fn draw_footer(ui: &mut egui::Ui) {
    let bottom_left = ui.clip_rect().right_bottom() - egui::vec2(0.0, 16.0);
    ui.painter().text(
        bottom_left,
        Align2::RIGHT_BOTTOM,
        format!("Clarix v{}", env!("CARGO_PKG_VERSION")),
        FontId::proportional(11.0),
        theme::with_alpha(theme::tokens(ui).muted, 0.8),
    );
}

impl LoginPage {
    fn sign_in(
        &mut self,
        ui: &mut egui::Ui,
        core: &Arc<AppCore>,
        session: &mut Option<crate::models::AuthSession>,
    ) {
        ui.label(
            RichText::new("Clarix")
                .size(22.0)
                .strong()
                .color(theme::tokens(ui).text),
        );
        ui.add_space(2.0);
        ui.label(
            RichText::new("Sign in to the MG Enterprise signage controller")
                .size(12.0)
                .color(theme::tokens(ui).muted),
        );
        ui.add_space(16.0);

        Self::field_label(ui, "Email");
        let email_edit = egui::TextEdit::singleline(&mut self.email)
            .hint_text("you@company.com")
            .desired_width(ui.available_width());
        let email_response = ui.add_sized([ui.available_width(), 28.0], email_edit);
        if ui.memory(|m| m.focused().is_none()) {
            email_response.request_focus();
        }
        ui.add_space(10.0);

        Self::field_label(ui, "Password");
        let password_edit = egui::TextEdit::singleline(&mut self.password)
            .hint_text("Password")
            .password(true)
            .desired_width(ui.available_width());
        let password_response = ui.add_sized([ui.available_width(), 30.0], password_edit);
        let enter_pressed =
            password_response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(14.0);

        let sign_in_clicked = Self::auth_button(ui, "Sign in");
        if sign_in_clicked || enter_pressed {
            self.error = None;
            match crate::backend::auth::login_user(core, self.email.clone(), self.password.clone())
            {
                Ok(value) => {
                    session.replace(value);
                }
                Err(error) => {
                    self.error = Some(error);
                }
            }
        }

        if let Some(error) = &self.error {
            Self::error_banner(ui, error);
        }

        ui.add_space(12.0);
        ui.vertical_centered(|ui| {
            if ui
                .add(
                    egui::Button::new(
                        RichText::new("Accept an invite")
                            .color(theme::tokens(ui).primary)
                            .size(12.0),
                    )
                    .frame(false),
                )
                .clicked()
            {
                self.mode = LoginMode::AcceptInvite;
                self.error = None;
            }
        });
    }

    fn create_admin(
        &mut self,
        ui: &mut egui::Ui,
        core: &Arc<AppCore>,
        session: &mut Option<crate::models::AuthSession>,
    ) {
        ui.label(
            RichText::new("Create admin account")
                .size(22.0)
                .strong()
                .color(theme::tokens(ui).text),
        );
        ui.add_space(2.0);
        ui.label(
            RichText::new("First start: this account manages the controller")
                .size(12.0)
                .color(theme::tokens(ui).muted),
        );
        ui.add_space(16.0);

        Self::field_label(ui, "Your name");
        let name_response = ui.add_sized(
            [ui.available_width(), 30.0],
            egui::TextEdit::singleline(&mut self.admin_name).hint_text("Full name"),
        );
        if ui.memory(|m| m.focused().is_none()) {
            name_response.request_focus();
        }
        ui.add_space(10.0);

        Self::field_label(ui, "Email");
        ui.add_sized(
            [ui.available_width(), 30.0],
            egui::TextEdit::singleline(&mut self.email).hint_text("you@company.com"),
        );
        ui.add_space(10.0);

        Self::field_label(ui, "Password");
        let password_response = ui.add_sized(
            [ui.available_width(), 30.0],
            egui::TextEdit::singleline(&mut self.password)
                .hint_text("At least 8 characters")
                .password(true),
        );
        let enter_pressed =
            password_response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(14.0);

        let create_clicked = Self::auth_button(ui, "Create account");
        if create_clicked || enter_pressed {
            self.error = None;
            match crate::backend::auth::create_first_admin(
                core,
                self.admin_name.clone(),
                self.email.clone(),
                self.password.clone(),
            ) {
                Ok(value) => {
                    self.mode = LoginMode::SignIn;
                    self.password.clear();
                    session.replace(value);
                }
                Err(error) => {
                    self.error = Some(error);
                }
            }
        }

        if let Some(error) = &self.error {
            Self::error_banner(ui, error);
        }
    }

    fn accept_invite(
        &mut self,
        ui: &mut egui::Ui,
        core: &Arc<AppCore>,
        session: &mut Option<crate::models::AuthSession>,
    ) {
        ui.label(
            RichText::new("Join the team")
                .size(22.0)
                .strong()
                .color(theme::tokens(ui).text),
        );
        ui.add_space(2.0);
        ui.label(
            RichText::new("Enter your invite code and create a password")
                .size(12.0)
                .color(theme::tokens(ui).muted),
        );
        ui.add_space(16.0);

        Self::field_label(ui, "Invite code");
        let code_edit = egui::TextEdit::singleline(&mut self.invite_code)
            .hint_text("e.g. ABC-1234")
            .desired_width(ui.available_width());
        let code_response = ui.add_sized([ui.available_width(), 30.0], code_edit);
        if ui.memory(|m| m.focused().is_none()) {
            code_response.request_focus();
        }
        ui.add_space(10.0);

        Self::field_label(ui, "Your name");
        ui.add_sized(
            [ui.available_width(), 30.0],
            egui::TextEdit::singleline(&mut self.invite_name).hint_text("Full name"),
        );
        ui.add_space(10.0);

        Self::field_label(ui, "Password");
        let password_edit = egui::TextEdit::singleline(&mut self.invite_password)
            .hint_text("Create a password")
            .password(true)
            .desired_width(ui.available_width());
        let password_response = ui.add_sized([ui.available_width(), 30.0], password_edit);
        let enter_pressed =
            password_response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(14.0);

        let join_clicked = Self::auth_button(ui, "Join team");
        if join_clicked || enter_pressed {
            self.error = None;
            match crate::backend::auth::accept_team_invite(
                core,
                self.invite_code.clone(),
                self.invite_name.clone(),
                self.invite_password.clone(),
            ) {
                Ok(value) => {
                    session.replace(value);
                }
                Err(error) => {
                    self.error = Some(error);
                }
            }
        }

        if let Some(error) = &self.error {
            Self::error_banner(ui, error);
        }

        ui.add_space(12.0);
        ui.vertical_centered(|ui| {
            if ui
                .add(
                    egui::Button::new(
                        RichText::new("Back to sign in")
                            .color(theme::tokens(ui).primary)
                            .size(12.0),
                    )
                    .frame(false),
                )
                .clicked()
            {
                self.mode = LoginMode::SignIn;
                self.error = None;
            }
        });
    }
}
