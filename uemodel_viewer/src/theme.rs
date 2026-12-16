//! Pieces of the modern design: cards, title tags, the side bar's icons.
//! The game themes use the top navigation layout.

use crate::appearance::{GameTheme, TEAL};
use eframe::egui::{self, Color32, Pos2, Rect, Shape, Stroke, Ui, Vec2};

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut family = fonts.families[&egui::FontFamily::Proportional].clone();
    let mut stellar = family.clone();
    fonts.font_data.insert("stellar".into(), egui::FontData::from_static(include_bytes!("fonts/Rajdhani-SemiBold.ttf")).into());
    stellar.insert(0, "stellar".into());
    fonts.families.insert(egui::FontFamily::Name("stellar".into()), stellar);
    if let Some(dir) = std::env::var_os("WINDIR") {
        let path = std::path::PathBuf::from(dir).join("Fonts");
        if let Ok(data) = std::fs::read(path.join("georgia.ttf")).or_else(|_| std::fs::read(path.join("times.ttf"))) {
            fonts.font_data.insert("re4".into(), egui::FontData::from_owned(data).into());
            family.insert(0, "re4".into());
        }
    }
    let mut original = family.clone();
    if let Some(dir) = std::env::var_os("WINDIR") {
        let path = std::path::PathBuf::from(dir).join("Fonts");
        if let Ok(data) = std::fs::read(path.join("courbi.ttf")).or_else(|_| std::fs::read(path.join("georgiaz.ttf"))) {
            fonts.font_data.insert("original".into(), egui::FontData::from_owned(data).into());
            original.insert(0, "original".into());
        }
    }
    fonts.families.insert(egui::FontFamily::Name("original".into()), original);
    fonts.families.insert(egui::FontFamily::Name("re4".into()), family);
    ctx.set_fonts(fonts);
}

pub fn backdrop(ctx: &egui::Context, game: GameTheme, cached: &mut Option<(GameTheme, egui::TextureHandle)>) {
    if cached.as_ref().map(|(key, _)| *key) != Some(game) {
        let decode = |bytes: &[u8]| image::load_from_memory(bytes).expect("embedded backdrop").into_rgba8();
        let image = match game {
            GameTheme::Remake => decode(include_bytes!("forest.jpg")),
            GameTheme::Original => decode(include_bytes!("case.jpg")),
            GameTheme::Aurora => image::RgbaImage::from_fn(1200, 720, |x, y| {
                let u = x as f32 / 1200.0;
                let v = y as f32 / 720.0;
                let curve = 0.55 + 0.24 * (u * 5.7 + 0.6).sin() - 0.14 * u;
                let d = v - curve;
                let violet = 1.0 / (1.0 + 110.0 * d * d);
                let offset = d + 0.11 * (u * 8.0).cos() + 0.07;
                let mint = 1.0 / (1.0 + 300.0 * offset * offset);
                let grain = ((x * 73 + y * 17 + x * y * 31) % 103) as f32 / 103.0;
                let stars = if (x * 311 + y * 193 + x * y * 7) % 2539 == 0 { 85.0 } else { 0.0 };
                let base = 7.0 + grain * 3.0 + stars;
                image::Rgba([(base + 33.0 * violet) as u8, (base + 4.0 + 44.0 * mint) as u8,
                             (base + 18.0 + 57.0 * violet + 32.0 * mint) as u8, 255])
            }),
            GameTheme::StellarBlade => image::RgbaImage::from_fn(1600, 900, |x, y| {
                let u = x as f32 / 1600.0;
                let v = y as f32 / 900.0;
                let sheen = (u * u * (1.0 - v) * 19.0) as u8;
                let mut dot = 0;
                if x % 5 < 2 && y % 5 < 2 {
                    let field = (u * 15.0 + v * 6.0).cos() + (v * 21.0 - u * 7.0).sin();
                    dot = ((field + 0.8).max(0.0) * 8.0) as u8;
                }
                image::Rgba([8 + sheen + dot / 3, 10 + sheen + dot, 12 + sheen + dot, 255])
            }),
        };
        let size = [image.width() as usize, image.height() as usize];
        let mut pixels = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
        if game == GameTheme::Original {
            // Keep a little of the case's patina under the neutral steel palette.
            for pixel in &mut pixels.pixels {
                let gray = (u16::from(pixel.r()) + u16::from(pixel.g()) * 2 + u16::from(pixel.b())) / 4;
                let tint = |c: u8| ((gray * 3 + u16::from(c)) / 4) as u8;
                *pixel = Color32::from_rgb(tint(pixel.r()), tint(pixel.g()), tint(pixel.b()));
            }
        }
        *cached = Some((game, ctx.load_texture("backdrop", pixels, egui::TextureOptions::LINEAR)));
    }
    let (_, texture) = cached.as_ref().unwrap();
    let mut rect = ctx.available_rect();
    if game == GameTheme::Remake {
        let size = texture.size_vec2();
        let scale = (rect.width() / size.x).max(rect.height() / size.y);
        rect = Rect::from_center_size(rect.center(), size * scale);
    }
    ctx.layer_painter(egui::LayerId::background()).with_clip_rect(ctx.available_rect())
        .image(texture.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
}

const MINT: Color32 = Color32::from_rgb(115, 244, 210);
const IRIS: Color32 = Color32::from_rgb(165, 140, 255);

/// Fade in popup contents without moving their click targets.
pub fn aurora_menu(ui: &mut Ui) {
    let duration = ui.style().animation_time;
    if duration == 0.0 {
        return;
    }
    let id = ui.id().with("aurora_open");
    let pass = ui.ctx().cumulative_pass_nr();
    let now = ui.input(|i| i.time);
    let start = ui.ctx().data_mut(|data| {
        let start = data.get_temp::<(u64, f64)>(id)
            .filter(|(last, _)| pass.saturating_sub(*last) <= 1)
            .map_or(now, |(_, start)| start);
        data.insert_temp(id, (pass, start));
        start
    });
    let t = ((now - start) as f32 / (duration * 0.75)).clamp(0.0, 1.0);
    if t < 1.0 {
        let ease = 1.0 - (1.0 - t).powi(3);
        if duration > 0.1 {
            let mut clip = ui.clip_rect();
            clip.min.y = clip.min.y.max(ui.min_rect().top() + 10.0 * (1.0 - ease));
            ui.set_clip_rect(clip);
        }
        ui.multiply_opacity(0.3 + 0.7 * ease);
        ui.ctx().request_repaint();
    }
}

pub fn aurora_rail(ui: &Ui, bar: Rect, span: f32, active: usize) {
    let p = ui.painter();
    let duration = ui.style().animation_time;
    let slot = if duration > 0.1 {
        ui.ctx().animate_value_with_time(ui.id().with("aurora_tab"), active as f32, duration)
    } else {
        active as f32
    };
    let center = bar.center() + Vec2::new((slot - 1.5) * span / 4.0, 0.0);
    let pill = Rect::from_center_size(center, Vec2::new(span / 4.0 - 6.0, 38.0));
    let distance = (active as f32 - slot).clamp(-1.0, 1.0);
    if distance.abs() > 0.01 {
        for i in 1..=5 {
            let offset = Vec2::new(-distance * i as f32 * span * 0.012, 0.0);
            p.rect_filled(pill.translate(offset), 12.0, IRIS.gamma_multiply(0.10));
        }
    }
    p.rect_filled(pill, 12.0, Color32::from_rgb(49, 47, 88));
    let mut gradient = egui::Mesh::default();
    let band = pill.shrink(3.0);
    for (x, color) in [(band.left() + 4.0, IRIS), (band.right() - 4.0, MINT)] {
        gradient.colored_vertex(Pos2::new(x, band.top() + 3.0), color.gamma_multiply(0.06));
        gradient.colored_vertex(Pos2::new(x, band.bottom() - 3.0), color.gamma_multiply(0.25));
    }
    gradient.add_triangle(0, 1, 2);
    gradient.add_triangle(2, 1, 3);
    p.add(Shape::mesh(gradient));
    p.rect_stroke(pill, 12.0, Stroke::new(1.0, IRIS), egui::StrokeKind::Inside);
    let star = pill.center_bottom();
    for (r, alpha) in [(9.0, 18), (5.0, 55), (2.5, 255)] {
        p.circle_filled(star, r, Color32::from_rgba_unmultiplied(115, 244, 210, alpha));
    }
}

/// Keep the text stationary while the selection sweeps across the row.
pub fn aurora_row(response: &egui::Response, rect: Rect, selected: bool, key: &str) -> Shape {
    let id = egui::Id::new(("aurora_file", key));
    let duration = response.ctx.style().animation_time;
    let (hover, t) = if duration > 0.0 {
        (response.ctx.animate_bool_with_time(id.with("hover"), response.hovered(), duration * 0.5),
         response.ctx.animate_bool_with_time(id, selected, duration))
    } else {
        (if response.hovered() { 1.0 } else { 0.0 }, if selected { 1.0 } else { 0.0 })
    };
    let mut layers = vec![Shape::rect_filled(rect, 7.0, Color32::from_rgba_unmultiplied(47, 53, 90, (62.0 + hover * 90.0) as u8))];
    if hover > 0.0 {
        layers.push(Shape::rect_stroke(rect, 7.0, Stroke::new(1.0, MINT.gamma_multiply(0.55 * hover)), egui::StrokeKind::Inside));
    }
    if t > 0.0 {
        layers.push(Shape::rect_filled(rect, 7.0, Color32::from_rgba_unmultiplied(75, 57, 143, (158.0 * t) as u8)));
        let mut band = rect;
        let sweep = selected && duration > 0.1 && t < 1.0;
        if sweep {
            band.max.x = band.min.x + band.width() * t;
        }
        layers.push(Shape::rect_filled(band, 7.0, Color32::from_rgba_unmultiplied(42, 135, 150, (70.0 * t) as u8)));
        if sweep {
            let x = band.right();
            let mut shine = egui::Mesh::default();
            for offset in [-58.0, 0.0, 24.0] {
                let color = if offset == 0.0 { MINT.gamma_multiply(0.36) } else { Color32::TRANSPARENT };
                let edge = (x + offset).clamp(rect.left(), rect.right());
                shine.colored_vertex(Pos2::new((edge + 9.0).min(rect.right()), rect.top()), color);
                shine.colored_vertex(Pos2::new(edge, rect.bottom()), color);
            }
            for i in [0, 2] {
                shine.add_triangle(i, i + 1, i + 2);
                shine.add_triangle(i + 2, i + 1, i + 3);
            }
            layers.push(Shape::mesh(shine));
        }
    }
    if selected {
        for (width, strength) in [(5.0, 0.10), (2.5, 0.22), (1.0, 0.90)] {
            layers.push(Shape::rect_stroke(rect, 7.0, Stroke::new(width, IRIS.gamma_multiply(strength)), egui::StrokeKind::Inside));
        }
        layers.push(Shape::rect_filled(Rect::from_center_size(rect.left_center(), Vec2::new(4.0, rect.height() * 0.62)), 2.0, MINT));
    }
    Shape::Vec(layers)
}

pub fn stellar_row(rect: Rect, selected: bool, hovered: bool, highlight: Option<[u8; 3]>) -> Shape {
    let mut layers = Vec::with_capacity(5);
    if selected {
        for (spread, alpha) in [(5.0, 24), (3.0, 50), (1.5, 125)] {
            layers.push(Shape::rect_filled(rect.expand(spread), 6.0, Color32::from_rgba_unmultiplied(47, 144, 255, alpha)));
        }
    }
    let fill = if selected {
        let [r, g, b] = highlight.unwrap_or([247, 251, 255]);
        Color32::from_rgb(r, g, b)
    } else if hovered {
        Color32::from_rgb(47, 51, 55)
    } else {
        Color32::from_rgb(32, 32, 33)
    };
    let edge = if selected { Color32::from_rgb(150, 208, 255) } else { Color32::from_gray(57) };
    layers.push(Shape::rect_filled(rect, 5.0, fill));
    layers.push(Shape::rect_stroke(rect, 5.0, Stroke::new(1.0, edge), egui::StrokeKind::Inside));
    Shape::Vec(layers)
}

/// Silver edges fade across a darker center. Tabs also catch light at the sides.
pub fn remake_highlight(rect: Rect, tab: bool) -> Shape {
    let mut mesh = egui::Mesh::default();
    let columns = if tab { 16_u32 } else { 48_u32 };
    for (row, (y, light)) in [(0.0, 0.94), (0.04, 0.62), (0.17, 0.36), (0.38, 0.09),
                              (0.55, 0.04), (0.76, 0.21), (0.96, 0.54), (1.0, 0.83)].into_iter().enumerate() {
        for col in 0..=columns {
            let x = col as f32 / columns as f32;
            let edge = x.min(1.0 - x);
            let grain = ((col * 37 + row as u32 * 13) % 23) as f32 / 100.0;
            let value = if tab {
                light * 0.35 + (1.0 - edge * 9.0).max(0.0) * 0.43
            } else {
                light * (0.85 + grain)
            };
            let tint = |base: f32| (base + 186.0 * value) as u8;
            let alpha = if tab { 218 } else { (232.0 * (edge * 17.0).min(1.0)) as u8 };
            let color = Color32::from_rgba_unmultiplied(tint(21.0), tint(23.0), tint(25.0), alpha);
            mesh.colored_vertex(rect.min + Vec2::new(x * rect.width(), y * rect.height()), color);
            if row > 0 && col > 0 {
                let i = row as u32 * (columns + 1) + col;
                let above = i - columns - 1;
                mesh.add_triangle(above - 1, above, i);
                mesh.add_triangle(above - 1, i, i - 1);
            }
        }
    }
    Shape::mesh(mesh)
}

pub fn lod_gauge(ui: &Ui, rect: Rect, lod: usize, count: usize) {
    if rect.width() < 160.0 || rect.height() < 140.0 {
        return;
    }
    let p = ui.painter();
    let center = rect.right_bottom() - Vec2::new(48.0, 60.0);
    let brass = Color32::from_rgb(139, 132, 111);
    p.circle(center, 38.0, Color32::from_black_alpha(215), Stroke::new(2.0, brass));
    p.circle_stroke(center, 25.0, Stroke::new(1.0, brass));
    for i in 0..24 {
        let dir = Vec2::angled((i as f32 - 6.0) * std::f32::consts::TAU / 24.0);
        let lit = i * count.max(1) < 24 * count.saturating_sub(lod);
        let color = if lit { Color32::from_rgb(78, 151, 102) } else { Color32::from_gray(57) };
        p.line_segment([center + dir * 27.0, center + dir * 35.0], Stroke::new(6.0, color));
    }
    p.text(center, egui::Align2::CENTER_CENTER, format!("LOD {lod}"), egui::FontId::proportional(13.0), Color32::from_rgb(156, 213, 203));
}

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

/// ComboBox starts a nested horizontal layout at interact_size.y. Reserve
/// the full padded height before laying out any controls, including wrapped rows.
pub fn align_toolbar(ui: &mut Ui) {
    let content = ui.text_style_height(&egui::TextStyle::Button).max(ui.spacing().icon_width);
    let spacing = ui.spacing_mut();
    let height = spacing.interact_size.y.max(content + 2.0 * spacing.button_padding.y);
    spacing.interact_size.y = height;
    spacing.button_padding.y = (height - content) * 0.5;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appearance::Appearance;

    #[test]
    fn toolbar_dropdowns_stay_level() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        for (modern, game_theme) in [
            (true, None), (false, None), (false, Some(GameTheme::Remake)),
            (false, Some(GameTheme::Original)), (false, Some(GameTheme::StellarBlade)), (false, Some(GameTheme::Aurora)),
        ] {
            for font_size in [10.0, 13.0, 18.0, 22.0] {
                Appearance { modern, game_theme, font_size, ..Default::default() }.apply(&ctx);
                let _ = ctx.run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        align_toolbar(ui);
                        ui.horizontal_wrapped(|ui| {
                            let button = ui.button("Open model").rect;
                            ui.separator();
                            for label in ["Textured", "All games", "Name"] {
                                let menu = egui::ComboBox::from_id_salt(label).selected_text(label)
                                    .show_ui(ui, |_| {}).response.rect;
                                assert!((menu.center().y - button.center().y).abs() <= 1.0,
                                    "{label} at {font_size} pt: {button:?} vs {menu:?}");
                            }
                        });
                    });
                });
            }
        }
    }
}
