//! Aurora's interactive controls. Geometry stays fixed while decoration moves.
use eframe::egui::{self, Color32, Id, Pos2, Rect, Response, Shape, Stroke, Ui, Vec2};

const MINT: Color32 = Color32::from_rgb(115, 244, 210);
const IRIS: Color32 = Color32::from_rgb(165, 140, 255);

pub fn begin(ctx: &egui::Context, active: bool, tab: &str) {
    let now = ctx.input(|i| i.time);
    ctx.data_mut(|data| {
        let id = Id::new("aurora_page");
        let key = Id::new(tab);
        if !active {
            data.remove::<(Id, f64)>(id);
        } else if data.get_temp::<(Id, f64)>(id).map(|v| v.0) != Some(key) {
            data.insert_temp(id, (key, now));
        }
    });
}

pub fn enabled(ui: &Ui) -> bool {
    ui.ctx().data(|d| d.get_temp::<(Id, f64)>(Id::new("aurora_page")).is_some())
}

pub fn entrance(ui: &mut Ui, delay: f64) {
    if ui.style().animation_time <= 0.1 { return; }
    let Some((_, start)) = ui.ctx().data(|d| d.get_temp::<(Id, f64)>(Id::new("aurora_page"))) else { return };
    let t = ((ui.input(|i| i.time) - start - delay) / 0.2).clamp(0.0, 1.0) as f32;
    if t < 1.0 {
        ui.multiply_opacity(1.0 - 0.55 * (1.0 - t).powi(2));
        ui.ctx().request_repaint();
    }
}

fn spring(t: f32) -> f32 {
    if t >= 1.0 { return 1.0; }
    1.0 - (-6.0 * t).exp() * ((6.5 * t).cos() + (6.0 / 6.5) * (6.5 * t).sin())
}

pub fn travel(ctx: &egui::Context, name: &str, target: f32, limit: f32) -> f32 {
    let id = Id::new(name);
    let now = ctx.input(|i| i.time);
    let full = ctx.style().animation_time > 0.1;
    let (value, moving) = ctx.data_mut(|data| {
        let (from, to, start) = data.get_temp::<(f32, f32, f64)>(id).unwrap_or((target, target, now));
        let progress = ((now - start) / 0.36).clamp(0.0, 1.0) as f32;
        let current = from + (to - from) * spring(progress);
        if !full || (target - current).abs() > limit {
            data.insert_temp(id, (target, target, now));
            (target, false)
        } else if to != target {
            data.insert_temp(id, (current, target, now));
            (current, true)
        } else {
            (current, from != to && progress < 1.0)
        }
    });
    if moving { ctx.request_repaint(); }
    value
}

fn transition(ui: &Ui, id: Id, on: bool) -> f32 {
    let speed = ui.style().animation_time;
    if speed > 0.0 { ui.ctx().animate_bool_with_time(id, on, speed * 0.66) }
    else if on { 1.0 } else { 0.0 }
}

pub fn combo(ui: &Ui, menu: egui::ComboBox) -> egui::ComboBox {
    if !enabled(ui) { return menu; }
    let id = ui.next_auto_id().with("chevron");
    menu.icon(move |ui, rect, _, open, _| {
        let t = transition(ui, id, open);
        let c = rect.center();
        let d = Vec2::angled(t * std::f32::consts::PI) * (rect.width() * 0.31);
        let n = Vec2::new(-d.y, d.x) * 0.34;
        ui.painter().add(Shape::line(vec![c - d - n, c + n, c + d - n],
            Stroke::new(1.8_f32, if open { MINT } else { IRIS })));
    })
}

pub fn switch(ui: &mut Ui, value: &mut bool, label: &str) -> Response {
    if !enabled(ui) { return ui.checkbox(value, label); }
    let h = ui.spacing().interact_size.y;
    let track = Vec2::new(h * 1.45, h * 0.76);
    let font = egui::TextStyle::Button.resolve(ui.style());
    let text = ui.painter().layout_no_wrap(label.to_owned(), font, ui.visuals().text_color());
    let width = track.x + if label.is_empty() { 0.0 } else { 7.0 + text.size().x };
    let (rect, mut response) = ui.allocate_exact_size(Vec2::new(width, h), egui::Sense::click());
    if response.clicked() {
        *value = !*value;
        response.mark_changed();
    }
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *value, label));
    let t = transition(ui, response.id.with("toggle"), *value);
    let r = Rect::from_center_size(rect.left_center() + Vec2::new(track.x * 0.5, 0.0), track);
    let p = ui.painter();
    let border = if response.has_focus() || response.hovered() { IRIS } else if *value { MINT } else { Color32::from_rgb(99, 100, 138) };
    p.rect_filled(r, 12.0, Color32::from_rgb(24, 25, 52));
    p.rect_filled(r, 12.0, MINT.gamma_multiply(0.25 * t));
    p.rect_stroke(r, 12.0, Stroke::new(1.0_f32, border), egui::StrokeKind::Inside);
    let radius = track.y * 0.5;
    let center = r.left_center() + Vec2::new(radius + t * (track.x - track.y), 0.0);
    p.circle_filled(center, radius - 2.5, if *value { MINT } else { Color32::from_gray(181) });
    if !label.is_empty() {
        p.galley(rect.right_center() - Vec2::new(text.size().x, text.size().y * 0.5), text, ui.visuals().text_color());
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn button(ui: &mut Ui, available: bool, text: &str) -> Response {
    let response = ui.add_enabled(available, egui::Button::new(text));
    if !enabled(ui) || !available { return response; }
    let rect = response.rect;
    let p = ui.painter().with_clip_rect(rect.shrink(1.0));
    if let Some(pos) = response.hover_pos() {
        let x = if ui.style().animation_time > 0.1 { pos.x } else { rect.center().x };
        let center = egui::pos2(x, rect.bottom());
        for radius in [52.0, 36.0, 22.0, 12.0] {
            p.circle_filled(center, radius, MINT.gamma_multiply(0.055));
        }
        p.hline(x - 19.0..=x + 19.0, rect.bottom() - 2.0, Stroke::new(1.5_f32, MINT));
    }
    if response.is_pointer_button_down_on() {
        p.rect_filled(rect, 7.0, IRIS.gamma_multiply(0.28));
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn glass(ui: &Ui) {
    if !enabled(ui) { return; }
    let r = ui.max_rect().intersect(ui.clip_rect());
    if !r.is_positive() || !r.is_finite() { return; }
    let p = ui.painter().with_clip_rect(r);
    let mut mesh = egui::Mesh::default();
    for (x, tint) in [(r.left(), IRIS), (r.right(), MINT)] {
        mesh.colored_vertex(Pos2::new(x, r.top()), tint.gamma_multiply(0.65));
        mesh.colored_vertex(Pos2::new(x, r.top() + 1.0), tint.gamma_multiply(0.09));
        mesh.colored_vertex(Pos2::new(x, r.bottom()), tint.gamma_multiply(0.015));
    }
    for i in 0..2 {
        mesh.add_triangle(i, i + 1, i + 3);
        mesh.add_triangle(i + 3, i + 1, i + 4);
    }
    p.add(Shape::mesh(mesh));
    for i in 0..(r.area() / 220.0).min(480.0) as u32 {
        let x = ((i * 991 + 71) % 1021) as f32 / 1021.0;
        let y = ((i * i * 13 + i * 17) % 997) as f32 / 997.0;
        p.circle_filled(r.min + Vec2::new(x * r.width(), y * r.height()), 0.55, Color32::from_white_alpha(14));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_settles_with_small_overshoot() {
        assert_eq!(spring(0.0), 0.0);
        assert_eq!(spring(1.0), 1.0);
        let peak = (0..=100).map(|i| spring(i as f32 / 100.0)).fold(0.0_f32, f32::max);
        assert!(peak > 1.0 && peak < 1.07);
    }
}

#[cfg(test)]
#[test]
fn controls_render_at_each_motion_level() {
    use crate::appearance::{Appearance, GameTheme, Motion};
    let ctx = egui::Context::default();
    crate::theme::install_fonts(&ctx);
    for motion in [Motion::Off, Motion::Reduced, Motion::Full] {
        Appearance { modern: false, game_theme: Some(GameTheme::Aurora), motion, ..Default::default() }.apply(&ctx);
        for i in 0..3 {
            let result = ctx.run(egui::RawInput::default(), |ctx| {
                begin(ctx, true, "files");
                egui::CentralPanel::default().show(ctx, |ui| {
                    glass(ui);
                    entrance(ui, 0.0);
                    let mut checked = i != 0;
                    let toggle = switch(ui, &mut checked, "Preview");
                    assert!(toggle.rect.is_positive() && !toggle.changed());
                    assert_eq!(checked, i != 0);
                    combo(ui, egui::ComboBox::from_id_salt("test")).selected_text("Name").show_ui(ui, |_| {});
                    let slot = travel(ctx, "test_slot", i as f32, 7.0);
                    if motion != Motion::Full { assert_eq!(slot, i as f32); }
                    assert!(slot.is_finite());
                });
            });
            assert!(!result.shapes.is_empty());
        }
    }
}
