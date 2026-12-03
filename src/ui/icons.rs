//! Small, font-independent line icons for every desktop platform.
use egui::{Color32, Painter, Rect, Stroke};

#[derive(Clone, Copy)]
pub enum Icon {
    Dashboard,
    Screen,
    Content,
    Play,
    Calendar,
    Truck,
    Message,
    Chart,
    Database,
    Settings,
    Team,
    Eye,
    Edit,
    Delete,
    Sidebar,
    ChevronLeft,
    ChevronRight,
    Search,
    ArrowUp,
    ArrowDown,
}

pub fn paint(p: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let r = rect.shrink(2.0);
    let pos = |x: f32, y: f32| egui::pos2(r.left() + x * r.width(), r.top() + y * r.height());
    let stroke = Stroke::new(1.4, color);
    let line = |a, b| {
        p.line_segment([a, b], stroke);
    };
    let box_at = |a, b| {
        p.rect_stroke(
            Rect::from_min_max(a, b),
            2.0,
            stroke,
            egui::StrokeKind::Inside,
        );
    };
    match icon {
        Icon::Dashboard => {
            for (x, y) in [(0.0, 0.0), (0.6, 0.0), (0.0, 0.6), (0.6, 0.6)] {
                box_at(pos(x, y), pos(x + 0.4, y + 0.4));
            }
        }
        Icon::Screen => {
            box_at(pos(0.0, 0.05), pos(1.0, 0.75));
            line(pos(0.5, 0.75), pos(0.5, 1.0));
            line(pos(0.25, 1.0), pos(0.75, 1.0));
        }
        Icon::Content => {
            box_at(pos(0.0, 0.2), pos(1.0, 1.0));
            line(pos(0.0, 0.2), pos(0.0, 0.0));
            line(pos(0.0, 0.0), pos(0.4, 0.0));
            line(pos(0.4, 0.0), pos(0.55, 0.2));
        }
        Icon::Play => {
            line(pos(0.2, 0.0), pos(0.9, 0.5));
            line(pos(0.9, 0.5), pos(0.2, 1.0));
            line(pos(0.2, 1.0), pos(0.2, 0.0));
        }
        Icon::Calendar => {
            box_at(pos(0.0, 0.15), pos(1.0, 1.0));
            line(pos(0.0, 0.4), pos(1.0, 0.4));
            for x in [0.25, 0.75] {
                line(pos(x, 0.0), pos(x, 0.25));
            }
        }
        Icon::Truck => {
            box_at(pos(0.0, 0.1), pos(0.65, 0.75));
            box_at(pos(0.65, 0.35), pos(1.0, 0.75));
            for x in [0.2, 0.8] {
                p.circle_stroke(pos(x, 0.85), r.width() * 0.12, stroke);
            }
        }
        Icon::Message => {
            box_at(pos(0.0, 0.0), pos(1.0, 0.75));
            line(pos(0.2, 0.75), pos(0.2, 1.0));
            line(pos(0.2, 1.0), pos(0.45, 0.75));
        }
        Icon::Chart => {
            line(pos(0.0, 0.0), pos(0.0, 1.0));
            line(pos(0.0, 1.0), pos(1.0, 1.0));
            for (x, h) in [(0.25, 0.6), (0.55, 0.3), (0.85, 0.0)] {
                line(pos(x, 0.9), pos(x, h));
            }
        }
        Icon::Database => {
            box_at(pos(0.05, 0.0), pos(0.95, 1.0));
            for y in [0.33, 0.66] {
                line(pos(0.05, y), pos(0.95, y));
            }
        }
        Icon::Settings => {
            for (y, x) in [(0.15, 0.3), (0.5, 0.7), (0.85, 0.4)] {
                line(pos(0.0, y), pos(1.0, y));
                p.circle_filled(pos(x, y), 2.5, color);
            }
        }
        Icon::Team => {
            p.circle_stroke(pos(0.35, 0.25), r.width() * 0.2, stroke);
            p.circle_stroke(pos(0.8, 0.35), r.width() * 0.14, stroke);
            box_at(pos(0.05, 0.6), pos(0.65, 1.0));
            line(pos(0.8, 0.65), pos(1.0, 1.0));
        }
        Icon::Eye => {
            let mut upper = Vec::new();
            let mut lower = Vec::new();
            for i in 0..=16 {
                let t = i as f32 / 16.0;
                let bulge = (t * std::f32::consts::PI).sin() * 0.36;
                upper.push(pos(t, 0.5 - bulge));
                lower.push(pos(t, 0.5 + bulge));
            }
            p.add(egui::Shape::line(upper, stroke));
            p.add(egui::Shape::line(lower, stroke));
            p.circle_stroke(r.center(), r.width() * 0.16, stroke);
        }
        Icon::Edit => {
            // Pencil: two parallel edges, a cap, and a pointed tip.
            line(pos(0.62, 0.08), pos(0.12, 0.58));
            line(pos(0.92, 0.38), pos(0.42, 0.88));
            line(pos(0.62, 0.08), pos(0.92, 0.38));
            line(pos(0.12, 0.58), pos(0.05, 0.95));
            line(pos(0.42, 0.88), pos(0.05, 0.95));
            line(pos(0.52, 0.18), pos(0.82, 0.48));
        }
        Icon::Delete => {
            box_at(pos(0.2, 0.25), pos(0.8, 1.0));
            line(pos(0.05, 0.15), pos(0.95, 0.15));
            line(pos(0.35, 0.0), pos(0.65, 0.0));
            for x in [0.42, 0.58] {
                line(pos(x, 0.42), pos(x, 0.82));
            }
        }
        Icon::Sidebar => {
            box_at(pos(0.0, 0.1), pos(1.0, 0.9));
            line(pos(0.36, 0.1), pos(0.36, 0.9));
        }
        Icon::ChevronLeft => {
            line(pos(0.65, 0.1), pos(0.3, 0.5));
            line(pos(0.3, 0.5), pos(0.65, 0.9));
        }
        Icon::ChevronRight => {
            line(pos(0.35, 0.1), pos(0.7, 0.5));
            line(pos(0.7, 0.5), pos(0.35, 0.9));
        }
        Icon::Search => {
            p.circle_stroke(pos(0.42, 0.42), r.width() * 0.32, stroke);
            line(pos(0.66, 0.66), pos(0.95, 0.95));
        }
        Icon::ArrowUp => {
            line(pos(0.5, 0.1), pos(0.5, 0.9));
            line(pos(0.2, 0.4), pos(0.5, 0.1));
            line(pos(0.5, 0.1), pos(0.8, 0.4));
        }
        Icon::ArrowDown => {
            line(pos(0.5, 0.1), pos(0.5, 0.9));
            line(pos(0.2, 0.6), pos(0.5, 0.9));
            line(pos(0.5, 0.9), pos(0.8, 0.6));
        }
    }
}

/// Toolbar-style icon button: no frame at rest, a soft rounded fill on hover.
pub fn button(ui: &mut egui::Ui, icon: Icon, label: &str) -> egui::Response {
    let enabled = ui.is_enabled();
    // A real Button supplies keyboard activation, focus, and accessibility metadata.
    let response = ui.add(
        egui::Button::new("")
            .frame(false)
            .min_size(egui::vec2(28.0, 28.0)),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let t = crate::theme::tokens(ui);
    if enabled && (response.hovered() || response.has_focus()) {
        ui.painter().rect_filled(
            response.rect,
            6.0,
            crate::theme::with_alpha(t.text, if response.is_pointer_button_down_on() { 0.14 } else { 0.08 }),
        );
    }
    let color = if enabled {
        t.text
    } else {
        crate::theme::with_alpha(t.muted, 0.5)
    };
    paint(
        ui.painter(),
        Rect::from_center_size(response.rect.center(), egui::vec2(16.0, 16.0)),
        icon,
        color,
    );
    response.on_hover_text(label)
}
