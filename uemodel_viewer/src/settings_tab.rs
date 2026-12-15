//! The "Settings" tab.

use crate::{
    appearance::{self, Appearance, Rgb},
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
    /// `Some` while the "install the Blender add-on" window is open.
    blender: Option<BlenderDialog>,
    /// The "add a game" form, open while `Some`: the name and the mesh number being typed.
    new_game: Option<(String, String)>,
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
    pub fn show(&mut self, ui: &mut egui::Ui) -> Option<PathBuf> {
        let mut chosen = None;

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
                if ui.add_enabled(self.settings.default_folder.is_some(), egui::Button::new("Clear")).clicked() {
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
        note(ui, "Bones that start with one of these are renamed the way Blender wants for mirroring: Bip001-L-Hand becomes Hand.L, and Bip001-R-Hand becomes Hand.R.");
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

    fn re_games(&mut self, ui: &mut egui::Ui) {
        note(ui, "RE Engine meshes (.mesh.NUMBER) can be listed in the Files tab. Each game uses its own number, so list the games you extract. Only characters are shown by default; stages, props and weapons are hidden.");
        if ui
            .checkbox(&mut self.settings.re_engine.show_in_files, "Show RE Engine meshes in the Files tab")
            .on_hover_text("Off at first so the list is not flooded. Turning it on adds an RE Engine menu to the Files tab.")
            .changed()
        {
            self.save();
        }

        let mut remove = None;
        egui::Grid::new("re_games").num_columns(3).spacing([16.0, 6.0]).show(ui, |ui| {
            for (i, game) in self.settings.re_engine.games.iter().enumerate() {
                ui.strong(&game.name);
                note(ui, &format!(".mesh.{}", game.mesh));
                if ui.small_button("Remove").on_hover_text("Stop looking for this game").clicked() {
                    remove = Some(i);
                }
                ui.end_row();
            }
        });
        if let Some(i) = remove {
            self.settings.re_engine.games.remove(i);
            self.save();
        }
        if self.settings.re_engine.games.is_empty() {
            note(ui, "No games. Add one, or reset to the default list.");
        }

        let mut add = None;
        let mut close = false;
        ui.horizontal(|ui| {
            if ui.button("+ Add game").clicked() && self.new_game.is_none() {
                self.new_game = Some((String::new(), String::new()));
            }
            if ui.button("Reset to default games").clicked() {
                self.settings.re_engine.games = crate::regames::default_games();
                self.save();
            }
        });
        if let Some((name, number)) = &mut self.new_game {
            egui::Grid::new("new_re_game").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
                ui.label("Name");
                ui.add(egui::TextEdit::singleline(name).hint_text("RE4").margin(egui::vec2(6.0, 4.0)));
                ui.end_row();
                ui.label("Mesh number");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(number).hint_text("221108797").margin(egui::vec2(6.0, 4.0)));
                    if ui.button("From a .mesh file…").on_hover_text("Reads the number from the file's name, such as body.mesh.221108797").clicked() {
                        let file = rfd::FileDialog::new().set_title("Pick a .mesh file of the game").pick_file();
                        let picked = file.as_ref().and_then(|f| f.file_name()).and_then(|n| crate::regames::parse_number(&n.to_string_lossy()));
                        match picked {
                            Some(n) => *number = n.to_string(),
                            None if file.is_some() => self.message = Some(Err("That file's name does not end in .mesh.NUMBER.".to_owned())),
                            None => {}
                        }
                    }
                });
                ui.end_row();
            });
            ui.horizontal(|ui| {
                if ui.button("Add").clicked() {
                    add = Some((name.clone(), number.clone()));
                }
                close = ui.button("Cancel").clicked();
            });
        }
        if let Some((name, number)) = add {
            match crate::regames::check_new(&self.settings.re_engine.games, &name, &number) {
                Ok(game) => {
                    self.settings.re_engine.games.push(game);
                    self.save();
                    close = true;
                }
                Err(e) => self.message = Some(Err(e)),
            }
        }
        if close {
            self.new_game = None;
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
            ui.label(egui::RichText::new(title).size(20.0).strong().color(visuals.strong_text_color()));
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(4.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            add(ui);
        });
    ui.add_space(12.0);
}

/// An explanation under a title: smaller and dimmer than the options, so the two do not blend.
fn note(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).size(ui.text_style_height(&egui::TextStyle::Body) * 0.88).color(ui.visuals().weak_text_color()));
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
