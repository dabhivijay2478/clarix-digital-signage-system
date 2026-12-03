//! Shared small UI helpers: labeled fields, section headers, confirm dialogs,
//! media controls used across pages.

pub use crate::theme;

/// Section heading: quiet semibold text with space above, like a settings group title.
pub fn section_header(ui: &mut egui::Ui, text: &str) {
    ui.add_space(10.0);
    ui.label(
        egui::RichText::new(text)
            .size(14.0)
            .strong()
            .color(theme::tokens(ui).text),
    );
    ui.add_space(2.0);
}

/// Inset grouped list container (rounded surface, hairline border).
pub fn group(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let t = theme::tokens(ui);
    egui::Frame::new()
        .fill(t.card)
        .stroke(egui::Stroke::new(1.0, t.hairline))
        .corner_radius(theme::PlatformStyle::current().radius + 2)
        .inner_margin(egui::Margin::symmetric(14, 2))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            add(ui);
        });
}

fn row_separator(ui: &mut egui::Ui) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(r, 0.0, theme::tokens(ui).hairline);
}

/// Label on the left, value on the right; a hairline follows unless `last`.
pub fn row_value(ui: &mut egui::Ui, label: &str, value: &str, last: bool) {
    let t = theme::tokens(ui);
    ui.horizontal(|ui| {
        ui.set_min_height(34.0);
        ui.label(egui::RichText::new(label).color(t.muted));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add(egui::Label::new(egui::RichText::new(value)).truncate());
        });
    });
    if !last {
        row_separator(ui);
    }
}

/// Clickable row with a trailing chevron.
pub fn row_link(ui: &mut egui::Ui, label: &str, detail: &str, last: bool) -> egui::Response {
    let t = theme::tokens(ui);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 38.0), egui::Sense::click());
    if response.hovered() {
        ui.painter()
            .rect_filled(rect.expand2(egui::vec2(6.0, 0.0)), 6.0, theme::with_alpha(t.muted, 0.10));
    }
    ui.painter().text(
        egui::pos2(rect.left(), rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(13.0),
        t.text,
    );
    let c = egui::pos2(rect.right() - 6.0, rect.center().y);
    let chevron = egui::Stroke::new(1.5, theme::with_alpha(t.muted, 0.8));
    ui.painter().line_segment([c + egui::vec2(-3.0, -5.0), c + egui::vec2(2.0, 0.0)], chevron);
    ui.painter().line_segment([c + egui::vec2(2.0, 0.0), c + egui::vec2(-3.0, 5.0)], chevron);
    if !detail.is_empty() {
        ui.painter().text(
            egui::pos2(rect.right() - 20.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            detail,
            egui::FontId::proportional(12.0),
            t.muted,
        );
    }
    if !last {
        row_separator(ui);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Stacked field labels keep forms readable in narrow dialogs.
pub fn labeled_text(
    ui: &mut egui::Ui,
    label: &str,
    text: &mut String,
    hint: &str,
) -> egui::Response {
    ui.vertical(|ui| {
        ui.label(
            egui::RichText::new(label)
                .size(12.0)
                .color(theme::tokens(ui).muted),
        );
        ui.add_sized(
            [ui.available_width().min(440.0), 34.0],
            egui::TextEdit::singleline(text).hint_text(hint),
        )
    })
    .inner
}

pub fn labeled_password(ui: &mut egui::Ui, label: &str, text: &mut String) -> egui::Response {
    ui.vertical(|ui| {
        ui.label(
            egui::RichText::new(label)
                .size(12.0)
                .color(theme::tokens(ui).muted),
        );
        ui.add_sized(
            [ui.available_width().min(440.0), 34.0],
            egui::TextEdit::singleline(text).password(true),
        )
    })
    .inner
}

/// Friendly empty placeholder: icon badge, a title and an optional hint.
/// Text of the form "Title. Hint sentence." is split into both parts.
pub fn empty_state(ui: &mut egui::Ui, text: &str) {
    use super::icons::{self, Icon};
    let (title, hint) = match text.split_once(". ") {
        Some((a, b)) => (a.trim_end_matches('.'), b),
        None => (text.trim_end_matches('.'), ""),
    };
    let t = theme::tokens(ui);
    let avail_h = ui.available_height();
    let block = 120.0;
    if avail_h > block + 40.0 {
        ui.add_space(((avail_h - block) * 0.33).min(100.0));
    } else {
        ui.add_space(20.0);
    }
    ui.vertical_centered(|ui| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(44.0, 44.0), egui::Sense::hover());
        icons::paint(ui.painter(), r, Icon::Content, theme::with_alpha(t.muted, 0.55));
        ui.add_space(8.0);
        ui.label(egui::RichText::new(title).size(15.0).strong().color(t.text));
        if !hint.is_empty() {
            ui.add(egui::Label::new(egui::RichText::new(hint).size(12.0).color(t.muted)).wrap());
        }
    });
    ui.add_space(12.0);
}

/// Clip and wrap painter text to a real allocated rectangle.
pub fn paint_text(
    painter: &egui::Painter,
    rect: egui::Rect,
    text: &str,
    size: f32,
    color: egui::Color32,
) {
    let galley = painter.layout(
        text.to_string(),
        egui::FontId::proportional(size),
        color,
        rect.width().max(1.0),
    );
    painter
        .with_clip_rect(rect.intersect(painter.clip_rect()))
        .galley(rect.min, galley, color);
}

/// One figure: muted label over a large value. Painted inside a bounded rect.
fn stat_cell(ui: &mut egui::Ui, rect: egui::Rect, label: &str, value: &str, accent: egui::Color32) {
    let t = theme::tokens(ui);
    let p = ui.painter_at(rect);
    let inner = rect.shrink2(egui::vec2(16.0, 12.0));
    paint_text(&p, inner, label, 12.0, t.muted);
    let value_rect = egui::Rect::from_min_max(inner.min + egui::vec2(0.0, 22.0), inner.max);
    let color = if accent == t.muted { t.text } else { t.text };
    paint_text(&p, value_rect, value, 24.0, color);
    ui.allocate_rect(rect, egui::Sense::hover())
        .on_hover_text(format!("{label}: {value}"));
}

/// Summary figures in one grouped strip separated by hairlines.
pub fn stat_grid(ui: &mut egui::Ui, items: &[(&str, String, egui::Color32)], max_columns: usize) {
    let t = theme::tokens(ui);
    let width = ui.available_width();
    let columns = if width >= 900.0 {
        max_columns
    } else if width >= 560.0 {
        3.min(max_columns)
    } else {
        2.min(max_columns)
    }
    .max(1);
    let rows = items.len().div_ceil(columns);
    let cell_h = 68.0;
    let (outer, _) = ui.allocate_exact_size(egui::vec2(width, cell_h * rows as f32), egui::Sense::hover());
    let radius = theme::PlatformStyle::current().radius + 2;
    ui.painter().rect_filled(outer, radius, t.card);
    ui.painter().rect_stroke(
        outer,
        radius,
        egui::Stroke::new(1.0, t.hairline),
        egui::StrokeKind::Inside,
    );
    let cell_w = width / columns as f32;
    for (i, (label, value, accent)) in items.iter().enumerate() {
        let (row, col) = (i / columns, i % columns);
        let rect = egui::Rect::from_min_size(
            outer.min + egui::vec2(cell_w * col as f32, cell_h * row as f32),
            egui::vec2(cell_w, cell_h),
        );
        if col > 0 {
            ui.painter().line_segment(
                [rect.left_top() + egui::vec2(0.0, 12.0), rect.left_bottom() - egui::vec2(0.0, 12.0)],
                egui::Stroke::new(1.0, t.hairline),
            );
        }
        if row > 0 && col == 0 {
            ui.painter().line_segment(
                [rect.left_top(), outer.right_top() + egui::vec2(0.0, cell_h * row as f32)],
                egui::Stroke::new(1.0, t.hairline),
            );
        }
        stat_cell(ui, rect, label, value, *accent);
    }
}

/// Period pattern: runs every frame while visible; callers keep their own
/// `last_refresh: Instant` field and compare against this helper.
pub fn should_refresh(last: std::time::Instant, period: std::time::Duration) -> bool {
    last.elapsed() >= period
}

pub fn page_header(ui: &mut egui::Ui, title: &str, subtitle: &str) {
    theme::heading(ui, title);
    theme::muted(ui, subtitle);
    ui.add_space(16.0);
}

pub fn status_checkbox(
    ui: &mut egui::Ui,
    enabled: bool,
    value: &mut bool,
    label: &str,
) -> egui::Response {
    let response = ui.add_enabled(enabled, egui::Checkbox::new(value, ""));
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::CheckBox,
            enabled && ui.is_enabled(),
            *value,
            label,
        )
    });
    response.on_hover_text(label)
}

/// Keep long paths and identifiers on one line while exposing their full value.
pub fn detail_line(ui: &mut egui::Ui, label: &str, value: &str) -> egui::Response {
    ui.add(
        egui::Label::new(
            egui::RichText::new(format!("{label}: {value}"))
                .size(12.0)
                .color(theme::tokens(ui).muted),
        )
        .truncate(),
    )
    .on_hover_text(value)
}
