//! The user's font size and colours, applied on top of egui's themes.

use eframe::egui::{self, Color32, Theme};
use serde::{Deserialize, Serialize};

pub const DEFAULT_FONT_SIZE: f32 = 13.0;
pub const FONT_SIZES: std::ops::RangeInclusive<f32> = 10.0..=22.0;
/// The size egui's own text styles are built around.
const EGUI_BODY_SIZE: f32 = 12.5;
/// Below this contrast, text would be too hard to read to undo the choice.
const MIN_CONTRAST: f32 = 2.0;

pub type Rgb = [u8; 3];

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum GameTheme {
    Remake,
    Original,
    StellarBlade,
    Aurora,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Motion {
    Off,
    Reduced,
    Full,
}

/// `None` keeps what the theme (light or dark, following Windows) uses.
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub font_size: f32,
    pub text: Option<Rgb>,
    pub background: Option<Rgb>,
    pub highlight: Option<Rgb>,
    /// The flat dark-teal design: side bar, cards and a teal accent.
    pub modern: bool,
    #[serde(rename = "re4", skip_serializing_if = "Option::is_none")]
    pub game_theme: Option<GameTheme>,
    pub motion: Motion,
}

impl Default for Appearance {
    fn default() -> Self {
        Self { font_size: DEFAULT_FONT_SIZE, text: None, background: None, highlight: None, modern: true, game_theme: None, motion: Motion::Full }
    }
}

fn color([r, g, b]: Rgb) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// Relative luminance, as used for the WCAG contrast ratio.
fn luminance(c: Color32) -> f32 {
    let linear = egui::Rgba::from(c);
    0.2126 * linear.r() + 0.7152 * linear.g() + 0.0722 * linear.b()
}

fn contrast(a: Color32, b: Color32) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Black or white, whichever reads better on `background`.
fn readable_on(background: Color32) -> Color32 {
    if contrast(background, Color32::WHITE) >= contrast(background, Color32::BLACK) {
        Color32::WHITE
    } else {
        Color32::BLACK
    }
}

fn mix(a: Color32, b: Color32, amount: f32) -> Color32 {
    let channel = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * amount).round() as u8;
    Color32::from_rgb(channel(a.r(), b.r()), channel(a.g(), b.g()), channel(a.b(), b.b()))
}

/// Buttons and boxes get an outline and a fill that set them apart from the
/// background, and react when the mouse is over them.
fn pop_out(visuals: &mut egui::Visuals) {
    let background = visuals.panel_fill;
    let fg = if visuals.dark_mode { Color32::WHITE } else { Color32::BLACK };
    let widgets = &mut visuals.widgets;
    let rounding = egui::CornerRadius::same(5);
    for (widget, fill, line) in [(&mut widgets.inactive, 0.14, 0.4), (&mut widgets.hovered, 0.26, 0.75), (&mut widgets.active, 0.34, 0.9)] {
        widget.weak_bg_fill = mix(background, fg, fill);
        widget.bg_fill = mix(background, fg, fill);
        widget.bg_stroke = egui::Stroke::new(1.0_f32, mix(background, fg, line));
        widget.corner_radius = rounding;
    }
    widgets.hovered.expansion = 1.0;
    // Text boxes are sunk below the surface, with the same outline.
    visuals.extreme_bg_color = mix(background, if visuals.dark_mode { Color32::BLACK } else { Color32::WHITE }, 0.6);
}

pub const TEAL: Color32 = Color32::from_rgb(43, 196, 196);
const NAVY: Color32 = Color32::from_rgb(18, 21, 28);

/// The modern design's colors. Flat fills only, so it costs nothing to draw.
fn modern_visuals() -> egui::Visuals {
    let mut v = egui::Visuals::dark();
    let card = Color32::from_rgb(26, 30, 39);
    v.panel_fill = NAVY;
    v.window_fill = card;
    v.faint_bg_color = card;
    v.extreme_bg_color = Color32::from_rgb(15, 18, 24);
    v.window_stroke = egui::Stroke::new(1.0_f32, Color32::from_rgb(37, 42, 53));
    v.window_corner_radius = egui::CornerRadius::same(10);
    v.menu_corner_radius = egui::CornerRadius::same(8);
    v.selection.bg_fill = Color32::from_rgb(23, 50, 58);
    v.selection.stroke = egui::Stroke::new(1.0_f32, TEAL);
    v.hyperlink_color = TEAL;
    let w = &mut v.widgets;
    w.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, Color32::from_rgb(37, 42, 53));
    w.noninteractive.fg_stroke.color = Color32::from_rgb(174, 182, 196);
    w.inactive.fg_stroke.color = Color32::from_rgb(214, 220, 230);
    w.hovered.fg_stroke.color = Color32::WHITE;
    w.active.fg_stroke.color = Color32::WHITE;
    v
}

/// Rounder corners, and a teal outline under the mouse.
fn round_and_tint(visuals: &mut egui::Visuals, teal_hover: bool) {
    let widgets = &mut visuals.widgets;
    for widget in [&mut widgets.inactive, &mut widgets.hovered, &mut widgets.active, &mut widgets.open] {
        widget.corner_radius = egui::CornerRadius::same(7);
    }
    if teal_hover {
        widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, TEAL);
        widgets.active.bg_stroke = egui::Stroke::new(1.0_f32, TEAL);
        widgets.hovered.bg_fill = Color32::from_rgb(36, 56, 64);
        widgets.hovered.weak_bg_fill = Color32::from_rgb(36, 56, 64);
        widgets.active.bg_fill = Color32::from_rgb(30, 80, 86);
        widgets.active.weak_bg_fill = Color32::from_rgb(30, 80, 86);
    }
}

impl Appearance {
    fn style(&self, theme: Theme) -> egui::Style {
        let mut style = theme.default_style();

        let size = if self.font_size.is_finite() { self.font_size.clamp(*FONT_SIZES.start(), *FONT_SIZES.end()) } else { DEFAULT_FONT_SIZE };
        let scale = size / EGUI_BODY_SIZE;
        for font in style.text_styles.values_mut() {
            font.size *= scale;
        }
        // Buttons and boxes grow with their text.
        style.spacing.interact_size.y *= scale.max(1.0);
        style.spacing.icon_width *= scale.max(1.0);

        if self.modern && self.background.is_none() {
            style.visuals = modern_visuals();
        }

        if let Some(background) = self.background.map(color) {
            let fg = readable_on(background);
            let mut visuals = if fg == Color32::WHITE { egui::Visuals::dark() } else { egui::Visuals::light() };
            let shade = |amount| mix(background, fg, amount);
            visuals.panel_fill = background;
            visuals.window_fill = background;
            visuals.faint_bg_color = shade(0.05);
            visuals.extreme_bg_color = mix(background, if fg == Color32::WHITE { Color32::BLACK } else { Color32::WHITE }, 0.35);
            let widgets = &mut visuals.widgets;
            for (widget, amount) in [(&mut widgets.noninteractive, 0.0), (&mut widgets.inactive, 0.13), (&mut widgets.hovered, 0.2), (&mut widgets.active, 0.27), (&mut widgets.open, 0.1)] {
                widget.bg_fill = shade(amount);
                widget.weak_bg_fill = shade(amount);
            }
            widgets.noninteractive.bg_stroke.color = shade(0.2);
            style.visuals = visuals;
        }

        pop_out(&mut style.visuals);
        if self.modern {
            round_and_tint(&mut style.visuals, self.background.is_none());
        }

        if let Some(game) = self.game_theme {
            let stellar = game == GameTheme::StellarBlade;
            let aurora = game == GameTheme::Aurora;
            if aurora {
                style.spacing.scroll.floating = true;
                style.spacing.scroll.floating_width = 3.0;
                style.spacing.scroll.bar_width = 10.0;
                style.spacing.scroll.floating_allocated_width = 4.0;
                style.spacing.scroll.foreground_color = true;
                style.spacing.scroll.dormant_handle_opacity = 0.38;
                style.spacing.scroll.active_handle_opacity = 0.82;
                style.spacing.scroll.interact_handle_opacity = 1.0;
                style.spacing.slider_rail_height = 5.0;
                style.animation_time = match self.motion {
                    Motion::Off => 0.0,
                    Motion::Reduced => 0.09,
                    Motion::Full => 0.26,
                };
            }
            for font in style.text_styles.values_mut() {
                if font.family == egui::FontFamily::Proportional {
                    font.family = egui::FontFamily::Name(if stellar || aurora { "stellar" } else { "re4" }.into());
                    if stellar || aurora {
                        font.size *= 1.16;
                    }
                }
            }
            style.spacing.button_padding = egui::vec2(10.0, 4.0);
            style.spacing.item_spacing = egui::vec2(9.0, 6.0);
            let v = &mut style.visuals;
            let (base, trim, accent, selected) = match game {
                GameTheme::Aurora => ([12, 14, 31], [66, 68, 101], [115, 244, 210], [49, 51, 95]),
                GameTheme::StellarBlade => ([10, 13, 16], [59, 64, 69], [114, 186, 255], [40, 73, 100]),
                GameTheme::Remake => ([7, 15, 24], [75, 83, 90], [222, 221, 211], [64, 69, 74]),
                GameTheme::Original => ([27, 27, 26], [106, 103, 94], [190, 186, 149], [78, 79, 58]),
            };
            let edge = egui::Stroke::new(1.0, color(trim));
            let glow = egui::Stroke::new(1.0, color(accent));
            if self.background.is_none() {
                *v = egui::Visuals::dark();
                v.panel_fill = color(base).gamma_multiply(0.48);
                v.window_fill = color(base);
                v.faint_bg_color = color(base).gamma_multiply(0.55);
                v.extreme_bg_color = mix(color(base), Color32::BLACK, 0.5);
                v.window_stroke = edge;
                v.widgets.noninteractive.bg_stroke = edge;
                v.widgets.noninteractive.fg_stroke.color = color(if game == GameTheme::Original { [203, 201, 189] } else { [190, 195, 198] });
                let w = &mut v.widgets;
                for widget in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
                    widget.fg_stroke.color = color(if game == GameTheme::Original { [224, 221, 206] } else { [234, 234, 229] });
                    widget.corner_radius = egui::CornerRadius::same(if aurora { 7 } else { 2 });
                    widget.bg_stroke = glow;
                    widget.bg_fill = color(selected);
                    widget.weak_bg_fill = color(selected);
                }
                if aurora {
                    w.noninteractive.fg_stroke.color = color([207, 213, 235]);
                    v.panel_fill = color(base).gamma_multiply(0.57);
                    v.window_fill = Color32::from_rgba_unmultiplied(22, 25, 48, 235);
                    v.slider_trailing_fill = true;
                    v.faint_bg_color = Color32::from_rgba_unmultiplied(31, 33, 63, 168);
                    v.menu_corner_radius = egui::CornerRadius::same(10);
                    v.window_stroke = egui::Stroke::new(1.0, color([123, 105, 204]));
                    w.open.bg_stroke = glow;
                    w.hovered.weak_bg_fill = color([54, 52, 101]);
                }
                if stellar {
                    w.noninteractive.fg_stroke.color = color([213, 217, 220]);
                    v.panel_fill = color(base).gamma_multiply(0.26);
                }
                w.inactive.bg_stroke = edge;
                w.inactive.bg_fill = mix(color(base), color(trim), 0.2);
                w.inactive.weak_bg_fill = w.inactive.bg_fill;
            }
            v.selection.bg_fill = color(selected);
            v.selection.stroke = glow;
            v.hyperlink_color = color(accent);
        }

        if let Some(highlight) = self.highlight.map(color) {
            style.visuals.selection.bg_fill = highlight;
            style.visuals.selection.stroke.color = readable_on(highlight);
            style.visuals.hyperlink_color = highlight;
        }

        if let Some(text) = self.text.map(color) {
            if contrast(text, style.visuals.panel_fill) >= MIN_CONTRAST {
                style.visuals.override_text_color = Some(text);
                // Bold labels take their color from here instead.
                style.visuals.widgets.active.fg_stroke.color = text;
            }
        }
        style
    }

    pub fn apply(&self, ctx: &egui::Context) {
        for theme in [Theme::Dark, Theme::Light] {
            ctx.set_style_of(theme, self.style(theme));
        }
    }

    /// Whether the chosen text colour is being ignored on this background.
    pub fn text_is_unreadable(&self, visuals: &egui::Visuals) -> bool {
        self.text.is_some_and(|t| contrast(color(t), visuals.panel_fill) < MIN_CONTRAST)
    }

    /// The 3D view's background: a little darker than the app's, if one is set.
    pub fn view_background(&self) -> [f32; 3] {
        match self.background {
            Some(rgb) => rgb.map(|c| f32::from(c) / 255.0 * 0.85),
            None if self.game_theme == Some(GameTheme::Aurora) => [0.045, 0.054, 0.119],
            None if self.game_theme == Some(GameTheme::StellarBlade) => [0.04, 0.05, 0.06],
            None if self.game_theme == Some(GameTheme::Remake) => [0.028, 0.064, 0.101],
            None if self.game_theme == Some(GameTheme::Original) => [0.093, 0.093, 0.09],
            None if self.modern => [0.059, 0.071, 0.094],
            None => [0.105, 0.115, 0.13],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aurora_motion_round_trip() {
        for motion in [Motion::Off, Motion::Reduced, Motion::Full] {
            let look = Appearance { modern: false, game_theme: Some(GameTheme::Aurora), motion, ..Default::default() };
            let saved = serde_json::to_string(&look).unwrap();
            let loaded: Appearance = serde_json::from_str(&saved).unwrap();
            assert!(look == loaded);
            assert_eq!(loaded.style(Theme::Dark).animation_time == 0.0, motion == Motion::Off);
        }
    }

    #[test]
    fn theme_settings_round_trip() {
        for modern in [true, false] {
            let old: Appearance = serde_json::from_value(serde_json::json!({"modern": modern})).unwrap();
            assert!(old.modern == modern && old.game_theme.is_none());
        }
        let saved: Appearance = serde_json::from_str(r#"{"modern":false,"re4":"Original"}"#).unwrap();
        assert!(saved.game_theme == Some(GameTheme::Original));
        for game in [GameTheme::Remake, GameTheme::Original, GameTheme::StellarBlade, GameTheme::Aurora] {
            let look = Appearance { modern: false, game_theme: Some(game), ..Default::default() };
            let saved = serde_json::to_string(&look).unwrap();
            assert!(serde_json::from_str::<Appearance>(&saved).unwrap() == look);
            assert!(look.style(Theme::Light).visuals.dark_mode);
        }
    }

    #[test]
    fn unreadable_text_colors_are_ignored() {
        let same = Appearance { text: Some([40, 40, 40]), background: Some([30, 30, 30]), ..Default::default() };
        assert_eq!(same.style(Theme::Dark).visuals.override_text_color, None);
        let fine = Appearance { text: Some([230, 230, 120]), ..same };
        assert!(fine.style(Theme::Dark).visuals.override_text_color.is_some());
    }

    #[test]
    fn font_size_scales_every_text_style() {
        let big = Appearance { font_size: 20.0, ..Default::default() }.style(Theme::Dark);
        let normal = Appearance::default().style(Theme::Dark);
        for (name, font) in &big.text_styles {
            assert!(font.size > normal.text_styles[name].size);
        }
        // A hand-edited settings file cannot make the app unusable.
        let huge = Appearance { font_size: 900.0, ..Default::default() }.style(Theme::Dark);
        assert!(huge.text_styles[&egui::TextStyle::Body].size <= *FONT_SIZES.end());
    }
}
