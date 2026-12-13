//! The "Settings" tab.

use crate::{
    appearance::{self, Appearance, Rgb},
    associate, console,
    settings::{self, Settings},
};
use eframe::egui;
use std::path::PathBuf;

#[derive(Default)]
pub struct SettingsTab {
    pub settings: Settings,
    /// Read when the tab is first shown, and again after a change.
    status: Option<associate::Status>,
    message: Option<Result<String, String>>,
    /// A change still to be written, once the mouse button is let go.
    unsaved: bool,
}

impl SettingsTab {
    pub fn load() -> Self {
        Self { settings: Settings::load(), ..Default::default() }
    }

    fn set_folder(&mut self, folder: Option<PathBuf>) {
        self.settings.default_folder = folder;
        self.save();
    }

    pub fn save(&mut self) {
        self.message = Some(match self.settings.save() {
            Ok(()) => Ok("Saved.".to_owned()),
            Err(e) => Err(format!("Could not save the settings: {e:#}")),
        });
        if let Some(Err(e)) = &self.message {
            console::error(e.clone());
        }
    }

    /// Draw the tab. Returns the default folder when the user picks a new one.
    pub fn show(&mut self, ui: &mut egui::Ui) -> Option<PathBuf> {
        let mut chosen = None;

        ui.heading("Default folder");
        ui.label("The Files tab lists this folder when the app starts. Use the folder FModel exports to.");
        let current = self.settings.default_folder.as_ref().map(|p| p.display().to_string());
        ui.strong(current.unwrap_or_else(|| "Not set".to_owned()));
        ui.horizontal(|ui| {
            if ui.button("Choose folder…").clicked() {
                chosen = rfd::FileDialog::new().pick_folder();
            }
            if ui.button("Use FModel's folder").on_hover_text("Read the export folder from FModel's settings").clicked() {
                chosen = settings::fmodel_export_folder();
                if chosen.is_none() {
                    self.message = Some(Err("FModel's export folder was not found. Choose it by hand.".to_owned()));
                }
            }
            if ui.add_enabled(self.settings.default_folder.is_some(), egui::Button::new("Clear")).clicked() {
                self.set_folder(None);
            }
        });
        if let Some(folder) = &chosen {
            self.set_folder(Some(folder.clone()));
        }

        ui.add_space(16.0);
        ui.heading("Appearance");
        self.appearance(ui);

        ui.add_space(16.0);
        ui.heading("Bone names for mirroring");
        self.bone_naming(ui);

        ui.add_space(16.0);
        ui.heading("Open model files with this app");
        self.associations(ui);

        if let Some(message) = &self.message {
            ui.add_space(12.0);
            match message {
                Ok(text) => ui.label(text),
                Err(text) => ui.colored_label(ui.visuals().error_fg_color, text),
            };
        }
        chosen
    }

    fn appearance(&mut self, ui: &mut egui::Ui) {
        let before = self.settings.appearance;
        let look = &mut self.settings.appearance;
        let visuals = ui.visuals().clone();
        egui::Grid::new("appearance").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
            ui.label("Modern design");
            ui.checkbox(&mut look.modern, "Side bar, cards and a teal accent").on_hover_text("Turn off for the plain classic look");
            ui.end_row();
            ui.label("Font size");
            ui.horizontal(|ui| {
                if ui.button(" − ").clicked() {
                    look.font_size -= 1.0;
                }
                ui.label(format!("{:.0}", look.font_size));
                if ui.button(" + ").clicked() {
                    look.font_size += 1.0;
                }
                look.font_size = look.font_size.clamp(*appearance::FONT_SIZES.start(), *appearance::FONT_SIZES.end());
            });
            ui.end_row();
            color_row(ui, "Font color", &mut look.text, visuals.text_color());
            color_row(ui, "App color", &mut look.background, visuals.panel_fill);
            color_row(ui, "Highlight color", &mut look.highlight, visuals.selection.bg_fill);
        });
        if look.text_is_unreadable(&visuals) {
            ui.label("The font color is too close to the app color, so it is not being used.");
        }
        if ui.button("Reset appearance").clicked() {
            *look = Appearance { modern: look.modern, ..Appearance::default() };
        }

        if *look != before {
            look.apply(ui.ctx());
            self.unsaved = true;
        }
        if self.unsaved && !ui.input(|i| i.pointer.any_down()) {
            self.unsaved = false;
            self.save();
        }
    }

    fn bone_naming(&mut self, ui: &mut egui::Ui) {
        ui.label("Bones that start with one of these are renamed the way Blender wants for mirroring: Bip001-L-Hand becomes Hand.L, and Bip001-R-Hand becomes Hand.R.");
        let before = self.settings.bones.clone();
        let naming = &mut self.settings.bones;
        ui.checkbox(&mut naming.enabled, "Rename bones (also switched in the Viewer toolbar)");
        ui.add_enabled(naming.enabled, egui::Checkbox::new(&mut naming.align_axes, "Also match left/right bone axes (Blender)"))
            .on_hover_text("Rotates the right bones to mirror the left ones, so that X mirror posing also mirrors the Y and Z rotations.");
        egui::Grid::new("bone_naming").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
            ui.label("Left prefix");
            ui.add(egui::TextEdit::singleline(&mut naming.left_prefix).margin(egui::vec2(6.0, 4.0)));
            ui.end_row();
            ui.label("Right prefix");
            ui.add(egui::TextEdit::singleline(&mut naming.right_prefix).margin(egui::vec2(6.0, 4.0)));
            ui.end_row();
        });
        if ui.button("Reset prefixes").clicked() {
            let enabled = naming.enabled;
            *naming = crate::bonenames::BoneNaming { enabled, ..Default::default() };
        }
        if self.settings.bones != before {
            self.unsaved = true;
        }
        if self.unsaved && !ui.input(|i| i.pointer.any_down()) && ui.memory(|m| m.focused().is_none()) {
            self.unsaved = false;
            self.save();
        }
    }

    fn associations(&mut self, ui: &mut egui::Ui) {
        if !cfg!(windows) {
            ui.label("Only available on Windows.");
            return;
        }
        ui.label(format!("Double-clicking a {} file opens it here.", associate::EXTENSIONS.join(", ")));
        let status = self.status.get_or_insert_with(associate::status);
        let list = |extensions: &[&str]| if extensions.is_empty() { "none".to_owned() } else { extensions.join(", ") };
        ui.label(format!("Opening with this app now: {}", list(&status.ours)));
        if !status.need_confirmation.is_empty() {
            ui.label(format!(
                "Windows keeps your earlier choice for {}. Change it in Windows Settings, or right-click a file > Open with > Choose another app.",
                list(&status.need_confirmation)
            ));
        }
        if status.moved {
            ui.label("The app was moved or another copy is registered. Press the button again to use this one.");
        }

        let mut changed = false;
        ui.horizontal(|ui| {
            if ui.button("Set as default").clicked() {
                self.message = Some(match associate::register() {
                    Ok(()) if associate::status().need_confirmation.is_empty() => Ok("Done.".to_owned()),
                    Ok(()) => associate::open_windows_settings()
                        .map(|()| "Almost done: confirm the file types in the Windows Settings window.".to_owned())
                        .map_err(|e| format!("Could not open Windows Settings: {e}")),
                    Err(e) => Err(format!("Could not register the file types: {e}")),
                });
                changed = true;
            }
            if ui.button("Remove").on_hover_text("Undo what \"Set as default\" added").clicked() {
                associate::unregister();
                self.message = Some(Ok("Removed.".to_owned()));
                changed = true;
            }
            if ui.button("Windows default apps…").clicked() {
                if let Err(e) = associate::open_windows_settings() {
                    self.message = Some(Err(format!("Could not open Windows Settings: {e}")));
                }
            }
            // The user may have changed it in Windows in the meantime.
            changed |= ui.button("Refresh").clicked();
        });
        if changed {
            self.status = None;
            if let Some(Err(e)) = &self.message {
                console::error(e.clone());
            }
        }
    }
}

/// A color picker with a way back to the theme's own color.
fn color_row(ui: &mut egui::Ui, label: &str, choice: &mut Option<Rgb>, current: egui::Color32) {
    ui.label(label);
    ui.horizontal(|ui| {
        let mut rgb = choice.unwrap_or([current.r(), current.g(), current.b()]);
        if ui.color_edit_button_srgb(&mut rgb).changed() {
            *choice = Some(rgb);
        }
        if ui.add_enabled(choice.is_some(), egui::Button::new("Default")).clicked() {
            *choice = None;
        }
    });
    ui.end_row();
}
