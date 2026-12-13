//! Pieces of the modern design: cards, title tags, the side bar's icons.
//! Everything is flat shapes, so the design costs nothing to draw.

use crate::appearance::TEAL;
use eframe::egui::{self, Color32, Pos2, Rect, Shape, Stroke, Ui, Vec2};

fn flag() -> egui::Id {
    egui::Id::new("modern_design")
}

/// Set once a frame from the settings.
pub fn set(ctx: &egui::Context, modern: bool) {
    ctx.data_mut(|d| d.insert_temp(flag(), modern));
}

pub fn is_modern(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp(flag())).unwrap_or(false)
}

/// A rounded card with a gap around it, or `classic` when the design is off.
pub fn frame(ctx: &egui::Context, classic: egui::Frame) -> egui::Frame {
    if !is_modern(ctx) {
        return classic;
    }
    let visuals = &ctx.style().visuals;
    egui::Frame::new()
        .fill(visuals.faint_bg_color)
        .stroke(visuals.widgets.noninteractive.bg_stroke)
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::same(10))
        .outer_margin(egui::Margin::same(4))
}

/// The little cut-corner label at the top of a card. Nothing when the design is off.
pub fn tag(ui: &mut Ui, text: &str) {
    if !is_modern(ui.ctx()) {
        return;
    }
    let font = egui::TextStyle::Small.resolve(ui.style());
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, TEAL);
    let size = galley.size() + Vec2::new(20.0, 8.0);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let cut = 8.0;
    let points = vec![
        rect.left_top(),
        rect.right_top(),
        Pos2::new(rect.right(), rect.bottom() - cut),
        Pos2::new(rect.right() - cut, rect.bottom()),
        rect.left_bottom(),
    ];
    ui.painter().add(Shape::convex_polygon(points, Color32::from_rgb(34, 49, 58), Stroke::NONE));
    ui.painter().galley(rect.left_top() + Vec2::new(10.0, 4.0), galley, TEAL);
    ui.add_space(4.0);
}

/// A button in the accent color, for the one thing a panel is mostly about.
pub fn primary(ui: &mut Ui, enabled: bool, text: &str) -> egui::Response {
    let button = egui::Button::new(egui::RichText::new(text).strong());
    if !is_modern(ui.ctx()) {
        return ui.add_enabled(enabled, egui::Button::new(text));
    }
    ui.add_enabled(enabled, button.fill(TEAL.gamma_multiply(0.9)).stroke(Stroke::NONE).corner_radius(7.0))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[derive(Clone, Copy)]
pub enum Icon {
    Folder,
    Cube,
    Gear,
    Terminal,
}

/// One entry of the side bar: an icon with a small label under it. The active
/// entry gets a teal bar and tint.
pub fn nav_item(ui: &mut Ui, icon: Icon, label: &str, active: bool, badge: Option<usize>) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 60.0), egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(label);
    let hot = response.hovered();
    let painter = ui.painter();
    if active || hot {
        let fill = if active { Color32::from_rgb(23, 50, 58) } else { Color32::from_rgb(28, 34, 44) };
        painter.rect_filled(rect.shrink2(Vec2::new(6.0, 2.0)), 8.0, fill);
    }
    if active {
        painter.rect_filled(Rect::from_min_size(rect.left_top() + Vec2::new(0.0, 12.0), Vec2::new(3.0, rect.height() - 24.0)), 2.0, TEAL);
    }
    let color = if active { TEAL } else if hot { Color32::WHITE } else { Color32::from_gray(150) };
    let center = Pos2::new(rect.center().x, rect.top() + 21.0);
    draw_icon(painter, icon, center, color);
    painter.text(
        Pos2::new(rect.center().x, rect.bottom() - 9.0),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(10.5),
        color,
    );
    if let Some(n) = badge.filter(|n| *n > 1) {
        let at = center + Vec2::new(13.0, -11.0);
        painter.circle_filled(at, 8.0, TEAL);
        painter.text(at, egui::Align2::CENTER_CENTER, n.to_string(), egui::FontId::proportional(10.0), Color32::from_rgb(10, 20, 24));
    }
    response
}

fn draw_icon(painter: &egui::Painter, icon: Icon, c: Pos2, color: Color32) {
    let stroke = Stroke::new(1.8_f32, color);
    let at = |x: f32, y: f32| c + Vec2::new(x, y);
    match icon {
        Icon::Folder => {
            painter.add(Shape::closed_line(vec![at(-10.0, -7.0), at(-3.0, -7.0), at(0.0, -4.0), at(10.0, -4.0), at(10.0, 8.0), at(-10.0, 8.0)], stroke));
        }
        Icon::Cube => {
            let top = [at(0.0, -10.0), at(9.0, -5.0), at(0.0, 0.0), at(-9.0, -5.0)];
            painter.add(Shape::closed_line(top.to_vec(), stroke));
            painter.add(Shape::line(vec![at(-9.0, -5.0), at(-9.0, 5.0), at(0.0, 10.0), at(9.0, 5.0), at(9.0, -5.0)], stroke));
            painter.line_segment([at(0.0, 0.0), at(0.0, 10.0)], stroke);
        }
        Icon::Gear => {
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::FRAC_PI_4;
                let d = Vec2::angled(a);
                painter.line_segment([c + d * 7.0, c + d * 10.5], Stroke::new(3.0_f32, color));
            }
            painter.circle_stroke(c, 6.5, stroke);
            painter.circle_stroke(c, 2.5, stroke);
        }
        Icon::Terminal => {
            painter.rect_stroke(Rect::from_center_size(c, Vec2::new(22.0, 18.0)), 3.0, stroke, egui::StrokeKind::Middle);
            painter.add(Shape::line(vec![at(-6.0, -3.0), at(-2.0, 0.0), at(-6.0, 3.0)], stroke));
            painter.line_segment([at(1.0, 4.0), at(6.0, 4.0)], stroke);
        }
    }
}
