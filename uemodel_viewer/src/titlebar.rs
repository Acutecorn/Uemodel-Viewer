//! The app draws its own title bar, so it can match each theme: dragging,
//! the window buttons, the name and the resize borders.

use crate::appearance::GameTheme;
use crate::theme;
use eframe::egui::{self, pos2, vec2, Align2, Color32, CursorIcon, FontId, Rect, ResizeDirection, Stroke, ViewportCommand};

pub const NAME: &str = "UEModel Previewer";
const BUTTON_WIDTH: f32 = 46.0;
/// The room the three window buttons take at the right end of the bar.
pub const BUTTONS_WIDTH: f32 = 3.0 * BUTTON_WIDTH;
/// How close to the window's edge the pointer has to be to resize it.
const EDGE: f32 = 5.0;
const CORNER: f32 = 12.0;

/// Makes `rect` move the window, and maximize it on a double click. Call it
/// before adding widgets on top, so that they get their own clicks.
pub fn drag_area(ui: &egui::Ui, rect: Rect) {
    let response = ui.interact(rect, ui.id().with("title_drag"), egui::Sense::click_and_drag());
    if response.double_clicked() {
        let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!maximized));
    } else if response.drag_started_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
}

/// Minimize, maximize and close at the right end of `bar`.
pub fn buttons(ui: &egui::Ui, bar: Rect, game: Option<GameTheme>) {
    let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
    let labels = ["Minimize", if maximized { "Restore" } else { "Maximize" }, "Close"];
    for (i, label) in labels.into_iter().enumerate() {
        let left = bar.right() - BUTTONS_WIDTH + i as f32 * BUTTON_WIDTH;
        let rect = Rect::from_min_size(pos2(left, bar.top()), vec2(BUTTON_WIDTH, bar.height()));
        let response = ui.interact(rect, ui.id().with(("window_button", i)), egui::Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
        let hot = response.hovered() || response.has_focus();
        let close = i == 2;
        let p = ui.painter();
        let visuals = ui.visuals();
        // What shows under the mouse follows how each theme marks its tabs.
        let ink = match game {
            Some(GameTheme::StellarBlade) => {
                if hot {
                    let color = if close { Color32::from_rgb(222, 84, 74) } else { Color32::WHITE };
                    let line = rect.shrink2(vec2(10.0, 1.5));
                    p.line_segment([line.left_bottom(), line.right_bottom()], Stroke::new(3.0_f32, color));
                    color
                } else {
                    Color32::from_gray(174)
                }
            }
            Some(GameTheme::Remake) => {
                if hot && close {
                    p.rect_filled(rect, 0.0, Color32::from_rgb(132, 38, 32));
                } else if hot {
                    p.add(theme::remake_highlight(rect, true));
                }
                if hot { Color32::from_rgb(249, 248, 241) } else { Color32::from_gray(174) }
            }
            Some(GameTheme::Original) => {
                if hot {
                    let fill = if close { Color32::from_rgb(112, 40, 30) } else { Color32::from_rgb(79, 76, 48) };
                    p.rect_filled(rect.shrink2(vec2(5.0, rect.height() * 0.22)), 2.0, fill);
                }
                if hot { Color32::from_rgb(239, 233, 205) } else { Color32::from_rgb(184, 182, 169) }
            }
            None => {
                if hot {
                    let fill = if close { Color32::from_rgb(196, 43, 28) } else { visuals.widgets.hovered.weak_bg_fill };
                    p.rect_filled(rect.shrink(2.0), visuals.widgets.hovered.corner_radius, fill);
                }
                match (hot, close) {
                    (true, true) => Color32::WHITE,
                    (true, false) => visuals.widgets.hovered.fg_stroke.color,
                    _ => visuals.widgets.noninteractive.fg_stroke.color,
                }
            }
        };
        let c = rect.center();
        let glyph = |offset: egui::Vec2, color: Color32| {
            let c = c + offset;
            let stroke = Stroke::new(if game == Some(GameTheme::Original) { 2.0_f32 } else { 1.2_f32 }, color);
            let square = |center: egui::Pos2, side: f32| {
                p.rect_stroke(Rect::from_center_size(center, egui::Vec2::splat(side)), 0.0, stroke, egui::StrokeKind::Middle);
            };
            match i {
                0 => {
                    p.line_segment([c + vec2(-5.0, 0.0), c + vec2(5.0, 0.0)], stroke);
                }
                1 if maximized => {
                    square(c + vec2(-1.0, 1.0), 8.0);
                    p.line_segment([c + vec2(-2.0, -5.0), c + vec2(5.0, -5.0)], stroke);
                    p.line_segment([c + vec2(5.0, -5.0), c + vec2(5.0, 2.0)], stroke);
                }
                1 => square(c, 10.0),
                _ => {
                    p.line_segment([c + vec2(-5.0, -5.0), c + vec2(5.0, 5.0)], stroke);
                    p.line_segment([c + vec2(-5.0, 5.0), c + vec2(5.0, -5.0)], stroke);
                }
            }
        };
        // The same drop shadow as the steel rail's lettering.
        if game == Some(GameTheme::Original) {
            glyph(vec2(1.0, 2.0), Color32::BLACK);
        }
        glyph(egui::Vec2::ZERO, ink);
        if response.clicked() {
            ui.ctx().send_viewport_cmd(match i {
                0 => ViewportCommand::Minimized(true),
                1 => ViewportCommand::Maximized(!maximized),
                _ => ViewportCommand::Close,
            });
        }
        response.on_hover_text(label);
    }
}

/// The app's name, centered at `x`, or left aligned there. It is left out
/// when it would not fit between `from` and `to`.
pub fn name(ui: &egui::Ui, bar: Rect, x: f32, centered: bool, (from, to): (f32, f32), font: FontId, color: Color32) {
    let text = ui.painter().layout_no_wrap(NAME.to_owned(), font, color);
    let width = text.size().x;
    let left = if centered { x - width * 0.5 } else { x };
    // In the middle of the free space when the true center is taken.
    let left = if centered && (left < from || left + width > to) { (from + to - width) * 0.5 } else { left };
    if left >= from && left + width <= to {
        let at = Align2::LEFT_CENTER.anchor_size(pos2(left, bar.center().y), text.size()).min;
        ui.painter().galley(at, text, color);
    }
}

/// Lets the window be resized by its edges and corners, which it loses
/// together with the system's title bar. Call once, at the end of a frame.
pub fn resize_edges(ctx: &egui::Context) {
    let (maximized, pointer, pressed) = ctx.input(|i| {
        let fixed = i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false);
        (fixed, i.pointer.hover_pos(), i.pointer.primary_pressed())
    });
    let Some(pos) = pointer.filter(|_| !maximized) else { return };
    let rect = ctx.screen_rect();
    let near = |distance: f32, limit: f32| distance <= limit;
    let (west, east) = (pos.x - rect.left(), rect.right() - pos.x);
    let (north, south) = (pos.y - rect.top(), rect.bottom() - pos.y);
    let corner = |a: f32, b: f32| near(a, CORNER) && near(b, CORNER) && (near(a, EDGE) || near(b, EDGE));
    use ResizeDirection as Dir;
    let (direction, cursor) = if corner(north, west) {
        (Dir::NorthWest, CursorIcon::ResizeNorthWest)
    } else if corner(north, east) {
        (Dir::NorthEast, CursorIcon::ResizeNorthEast)
    } else if corner(south, west) {
        (Dir::SouthWest, CursorIcon::ResizeSouthWest)
    } else if corner(south, east) {
        (Dir::SouthEast, CursorIcon::ResizeSouthEast)
    } else if near(north, EDGE) {
        (Dir::North, CursorIcon::ResizeNorth)
    } else if near(south, EDGE) {
        (Dir::South, CursorIcon::ResizeSouth)
    } else if near(west, EDGE) {
        (Dir::West, CursorIcon::ResizeWest)
    } else if near(east, EDGE) {
        (Dir::East, CursorIcon::ResizeEast)
    } else {
        return;
    };
    ctx.set_cursor_icon(cursor);
    if pressed {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(direction));
    }
}
