//! The "Settings" tab.

use crate::{
    appearance::{self, Appearance, GameTheme, Rgb},
    associate,
    blender_addon::{self, BlenderInstall, State},
    console,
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
    cache_size: Option<(std::time::Instant, u64)>,
    /// `Some` while the "install the Blender add-on" window is open.
    blender: Option<BlenderDialog>,
}

struct BlenderDialog {
    installs: Vec<BlenderInstall>,
    selected: Option<usize>,
    /// The outcome of the last install, shown in the window.
    result: Option<Result<String, String>>,
}

impl BlenderDialog {
    fn open() -> Self {
        let installs = blender_addon::detect_default();
        // Start on the newest version this add-on supports.
        let selected = installs.iter().position(BlenderInstall::supported);
        Self { installs, selected, result: None }
    }

    /// Re-read the folders, keeping the chosen version selected.
    fn refresh(&mut self) {
        let keep = self.selected.and_then(|i| self.installs.get(i)).map(|i| i.name.clone());
        self.installs = blender_addon::detect_default();
        self.selected = keep
            .and_then(|name| self.installs.iter().position(|i| i.name == name))
            .or_else(|| self.installs.iter().position(BlenderInstall::supported));
    }
}

fn state_text(install: &BlenderInstall) -> String {
    let installed = match &install.bridge {
        blender_addon::Bridge::Installed(Some(v)) => format!("version {v}"),
        _ => "unknown version".to_owned(),
    };
    match install.state() {
        State::NotInstalled => "Not installed".to_owned(),
        State::UpToDate => format!("Installed, {installed} (up to date)"),
        State::Outdated => format!("Installed, {installed} (update available)"),
        State::Newer => format!("Installed, {installed} (newer than this app's {})", blender_addon::bundled_version()),
    }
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
    pub fn show(&mut self, ui: &mut egui::Ui, importing: bool) -> Option<PathBuf> {
        let mut chosen = None;

        section(ui, "Cache", |ui| {
            let root = crate::cache::root();
            let mut enabled = self.settings.persistent_cache;
            let mut changed = false;
            if crate::aurora::switch(ui, &mut enabled, "Enable persistent disk cache").changed() {
                if !enabled || rfd::MessageDialog::new()
                    .set_level(rfd::MessageLevel::Warning)
                    .set_title("Enable persistent disk cache?")
                    .set_description(format!("Files will be kept between sessions in {}.\n\nChoose Disk for models or textures to reuse decoded data on later loads. Blender export files will also be kept. The folder can grow over time. Use Clear cache to free space.", root.display()))
                    .set_buttons(rfd::MessageButtons::OkCancel)
                    .show() == rfd::MessageDialogResult::Ok
                {
                    self.settings.persistent_cache = enabled;
                    changed = true;
                }
            }
            if self.settings.persistent_cache {
                for (label, disk) in [("Model decoding", &mut self.settings.disk_models), ("Texture decoding", &mut self.settings.disk_textures)] {
                    crate::aurora::combo(ui, egui::ComboBox::from_label(label)).selected_text(if *disk { "Disk" } else { "RAM" }).show_ui(ui, |ui| {
                        changed |= ui.selectable_value(disk, false, "RAM").changed();
                        changed |= ui.selectable_value(disk, true, "Disk").changed();
                    });
                }
                note(ui, "Disk saves decoded data for reuse. Changes apply to new loads.");
                ui.label(root.display().to_string());
                if self.cache_size.is_none_or(|(at, _)| at.elapsed().as_secs() >= 2) {
                    let bytes = walkdir::WalkDir::new(&root).follow_root_links(false).into_iter().flatten()
                        .filter(|e| e.file_type().is_file()).filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum();
                    self.cache_size = Some((std::time::Instant::now(), bytes));
                }
                ui.horizontal(|ui| {
                    ui.label(format!("Cache size  {:.2} MiB", self.cache_size.unwrap().1 as f64 / 1048576.0));
                    if crate::aurora::button(ui, !importing, "Clear cache").on_disabled_hover_text("Waiting for Blender").clicked() {
                        self.message = Some(crate::cache::clear().map(|_| "Cache cleared.".to_owned()).map_err(|e| e.to_string()));
                        self.cache_size = None;
                    }
                });
            } else {
                note(ui, "Models and textures use RAM. Temporary Blender files and any existing cache are deleted on exit.");
            }
            if changed {
                crate::cache::configure(&self.settings);
                self.save();
            }
        });

        section(ui, "Default folder", |ui| {
            note(ui, "The Files tab lists this folder when the app starts. Use the folder FModel exports to.");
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
                if crate::aurora::button(ui, self.settings.default_folder.is_some(), "Clear").clicked() {
                    self.set_folder(None);
                }
            });
        });
        if let Some(folder) = &chosen {
            self.set_folder(Some(folder.clone()));
        }

        section(ui, "Appearance", |ui| self.appearance(ui));
        section(ui, "Bone names for mirroring", |ui| self.bone_naming(ui));
        section(ui, "RE Engine games", |ui| self.re_games(ui));
        section(ui, "Blender add-on", |ui| self.blender_addon(ui));
        section(ui, "Open model files with this app", |ui| self.associations(ui));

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
            ui.label("Theme");
            let themes = [
                ("Modern", true, None),
                ("Classic", false, None),
                ("RE4 Remake", false, Some(GameTheme::Remake)),
                ("RE4 Original", false, Some(GameTheme::Original)),
                ("Stellar Blade", false, Some(GameTheme::StellarBlade)),
                ("Aurora 2.0", false, Some(GameTheme::Aurora)),
            ];
            let mut choice = (look.modern && look.game_theme.is_none(), look.game_theme);
            let current = themes.iter().find(|(_, modern, game)| (*modern, *game) == choice).unwrap();
            crate::aurora::combo(ui, egui::ComboBox::from_id_salt("theme")).selected_text(current.0).show_ui(ui, |ui| {
                if look.game_theme == Some(GameTheme::Aurora) {
                    crate::theme::aurora_menu(ui);
                }
                for (label, modern, game) in themes {
                    ui.selectable_value(&mut choice, (modern, game), label);
                }
            });
            (look.modern, look.game_theme) = choice;
            ui.end_row();
            if look.game_theme == Some(GameTheme::Aurora) {
                ui.label("Animation quality");
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut look.motion, appearance::Motion::Off, "Off");
                    ui.selectable_value(&mut look.motion, appearance::Motion::Reduced, "Reduced");
                    ui.selectable_value(&mut look.motion, appearance::Motion::Full, "Full");
                });
                ui.end_row();
            }
            ui.label("Font size");
            if look.game_theme == Some(GameTheme::Aurora) {
                ui.add(egui::Slider::new(&mut look.font_size, appearance::FONT_SIZES).step_by(1.0).suffix(" pt"));
            } else {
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
            }
            ui.end_row();
            color_row(ui, "Font color", &mut look.text, visuals.text_color());
            color_row(ui, "App color", &mut look.background, visuals.panel_fill);
            color_row(ui, "Highlight color", &mut look.highlight, visuals.selection.bg_fill);
        });
        if look.text_is_unreadable(&visuals) {
            ui.label("The font color is too close to the app color, so it is not being used.");
        }
        if crate::aurora::button(ui, true, "Reset appearance").clicked() {
            *look = Appearance { modern: look.modern, game_theme: look.game_theme, ..Appearance::default() };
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
        note(ui, "Bones that start with one of these are renamed the way Blender wants for mirroring: Bip001-L-Hand becomes Hand.L, and Bip001-R-Hand becomes Hand.R.");
        let before = self.settings.bones.clone();
        let naming = &mut self.settings.bones;
        crate::aurora::switch(ui, &mut naming.enabled, "Rename bones (also switched in the 3D Viewer toolbar)");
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

    fn re_games(&mut self, ui: &mut egui::Ui) {
        note(ui, "When enabled, the Files tab scans the folder you choose for .mesh.NUMBER files. Add extra folders here to include them in every mesh scan. Turn off Characters only to see all meshes.");
        if crate::aurora::switch(ui, &mut self.settings.re_engine.show_in_files, "Show RE Engine meshes in the Files tab")
            .on_hover_text("Off at first so the list is not flooded. Turning it on adds an RE Engine menu to the Files tab.")
            .changed()
        {
            self.save();
        }

        let mut remove = None;
        for (i, folder) in self.settings.re_engine.folders.iter().enumerate() {
            ui.horizontal(|ui| {
                if ui.small_button("Remove").on_hover_text("Stop looking in this folder").clicked() {
                    remove = Some(i);
                }
                ui.strong(folder.display().to_string());
            });
        }
        if let Some(i) = remove {
            self.settings.re_engine.folders.remove(i);
            self.save();
        }
        if self.settings.re_engine.folders.is_empty() {
            ui.label("No folders yet.");
        }
        if ui.button("+ Add folder…").on_hover_text("Pick the folder an RE Engine game was extracted to (the one that holds natives)").clicked() {
            if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                if self.settings.re_engine.folders.contains(&folder) {
                    self.message = Some(Err("That folder is already in the list.".to_owned()));
                } else {
                    self.settings.re_engine.folders.push(folder);
                    self.save();
                }
            }
        }
    }

    fn blender_addon(&mut self, ui: &mut egui::Ui) {
        note(ui, &format!(
            "Send to Blender needs the UEModel Viewer Bridge add-on (version {} is built into this app).",
            blender_addon::bundled_version()
        ));
        if ui.button("Install bridge add-on…").clicked() {
            self.blender = Some(BlenderDialog::open());
        }
        self.blender_window(ui.ctx());
    }

    fn blender_window(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.blender else { return };
        let mut open = true;
        let mut install_now = None;
        egui::Window::new("Install the Blender bridge add-on").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
            if dialog.installs.is_empty() {
                ui.label("No Blender settings folder was found. Start Blender once so it creates it, then press Refresh.");
                if let Some(root) = blender_addon::config_root() {
                    ui.label(format!("Looked in {}", root.display()));
                }
            } else {
                ui.label("Choose the Blender version to install it in:");
                for (i, install) in dialog.installs.iter().enumerate() {
                    let text = format!("Blender {}: {}", install.name, state_text(install));
                    let label = if install.supported() { text } else { format!("{text} (needs Blender 4.2 or newer)") };
                    ui.add_enabled_ui(install.supported(), |ui| {
                        ui.radio_value(&mut dialog.selected, Some(i), label);
                    });
                }
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let chosen = dialog.selected.and_then(|i| dialog.installs.get(i));
                let label = match chosen.map(BlenderInstall::state) {
                    Some(State::NotInstalled) | None => "Install",
                    Some(State::UpToDate) => "Reinstall",
                    Some(_) => "Update",
                };
                if ui.add_enabled(chosen.is_some(), egui::Button::new(label)).clicked() {
                    install_now = chosen.cloned();
                }
                if ui.button("Refresh").clicked() {
                    dialog.refresh();
                }
            });
            match &dialog.result {
                Some(Ok(text)) => {
                    ui.label(text);
                }
                Some(Err(text)) => {
                    ui.colored_label(ui.visuals().error_fg_color, text);
                }
                None => {}
            }
        });
        if let Some(install) = install_now {
            dialog.result = Some(match blender_addon::install(&install.addons_dir) {
                Ok(path) => Ok(format!(
                    "Installed in {}. Restart Blender, then tick \"UEModel Viewer Bridge\" in Edit > Preferences > Add-ons.",
                    path.display()
                )),
                Err(e) => Err(format!("Could not install into {}: {e}", install.addons_dir.display())),
            });
            if let Some(Err(e)) = &dialog.result {
                console::error(e.clone());
            }
            dialog.refresh();
        }
        if !open {
            self.blender = None;
        }
    }

    fn associations(&mut self, ui: &mut egui::Ui) {
        if !cfg!(windows) {
            note(ui, "Only available on Windows.");
            return;
        }
        note(ui, &format!("Double-clicking a {} file opens it here.", associate::EXTENSIONS.join(", ")));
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

/// One settings group: a card with a large title, a rule, then the options.
fn section(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    let visuals = ui.visuals().clone();
    egui::Frame::new()
        .fill(visuals.faint_bg_color)
        .stroke(visuals.widgets.noninteractive.bg_stroke)
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            crate::aurora::entrance(ui, (ui.min_rect().top().max(0.0) * 0.00016).min(0.14) as f64);
            ui.label(egui::RichText::new(title).size(20.0).strong().color(visuals.strong_text_color()));
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(4.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            add(ui);
        });
    ui.add_space(12.0);
}

/// An explanation under a title. It keeps the normal text color, which stays readable, and is set
/// apart from the options by a colored bar on its left and a slightly smaller size.
fn note(ui: &mut egui::Ui, text: &str) {
    let size = ui.text_style_height(&egui::TextStyle::Body) * 0.92;
    let response = egui::Frame::new().inner_margin(egui::Margin { left: 10, right: 0, top: 2, bottom: 2 }).show(ui, |ui| {
        ui.label(egui::RichText::new(text).size(size));
    });
    let rect = response.response.rect;
    ui.painter().line_segment([rect.left_top(), rect.left_bottom()], egui::Stroke::new(2.0, crate::appearance::TEAL));
}

/// A color picker with a way back to the theme's own color.
fn color_row(ui: &mut egui::Ui, label: &str, choice: &mut Option<Rgb>, current: egui::Color32) {
    ui.label(label);
    ui.horizontal(|ui| {
        let mut rgb = choice.unwrap_or([current.r(), current.g(), current.b()]);
        if ui.color_edit_button_srgb(&mut rgb).changed() {
            *choice = Some(rgb);
        }
        if crate::aurora::button(ui, choice.is_some(), "Default").clicked() {
            *choice = None;
        }
    });
    ui.end_row();
}
