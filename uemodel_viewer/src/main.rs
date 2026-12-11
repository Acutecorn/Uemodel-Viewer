// No console window next to the app in Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod appearance;
mod assets;
mod associate;
mod bridge;
mod console;
mod finder;
mod psk;
mod settings;
mod settings_tab;
mod uemodel;
mod viewport;

use assets::{Channels, Material};
use eframe::{egui, egui_glow};
use finder::{Finder, Request};
use settings_tab::SettingsTab;
use std::{
    path::{Path, PathBuf},
    sync::{mpsc::Receiver, Arc, Mutex},
};
use viewport::{Camera, DrawSection, Options, Renderer, Shading};

/// Per-material choices, shared by every LOD that uses the material.
struct Slot {
    name: String,
    material: Option<Material>,
    visible: bool,
    alpha_cutout: bool,
    color_map: Option<PathBuf>,
    normal_map: Option<PathBuf>,
    packed_map: Option<PathBuf>,
    channels: Channels,
}

struct Asset {
    path: PathBuf,
    model: Arc<uemodel::Model>,
    slots: Vec<Slot>,
}

impl Asset {
    fn load(path: &Path) -> anyhow::Result<Self> {
        let bytes = std::fs::read(path)?;
        let is_psk = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("psk") || e.eq_ignore_ascii_case("pskx"));
        let model = if is_psk {
            psk::parse(&bytes, &path.file_stem().unwrap_or_default().to_string_lossy())?
        } else {
            uemodel::parse(&bytes)?
        };
        let mut names: Vec<(&str, &str)> = Vec::new();
        for section in model.lods.iter().flat_map(|l| &l.sections) {
            if !names.iter().any(|n| n.0 == section.material) {
                names.push((&section.material, &section.material_path));
            }
        }
        let mut found = assets::find_materials(path, &names);
        let slots: Vec<Slot> = names
            .iter()
            .map(|&(name, _)| {
                let material = found.remove(&name.to_lowercase());
                let (color_map, normal_map) = material.as_ref().map(|m| assets::guess_maps(name, &m.textures)).unwrap_or_default();
                let (packed_map, channels) = material.as_ref().map(|m| assets::guess_packed(name, &m.textures)).unwrap_or_default();
                let visible = !assets::is_effect_layer(name, material.as_ref());
                Slot { name: name.to_owned(), material, visible, alpha_cutout: false, color_map, normal_map, packed_map, channels }
            })
            .collect();
        report_materials(path, &slots);
        Ok(Self { path: path.to_owned(), model: Arc::new(model), slots })
    }

    fn material_maps(&self) -> Vec<bridge::MaterialMaps> {
        self.slots
            .iter()
            .map(|s| bridge::MaterialMaps {
                name: s.name.clone(),
                color: s.color_map.clone(),
                normal: s.normal_map.clone(),
                packed: s.packed_map.clone(),
                channels: s.channels,
                alpha_cutout: s.alpha_cutout,
                hidden: !s.visible,
            })
            .collect()
    }

    fn slot_index(&self, material: &str) -> usize {
        self.slots.iter().position(|s| s.name == material).unwrap_or(0)
    }
}

/// Explain in the console why a part might show up without textures.
fn report_materials(path: &Path, slots: &[Slot]) {
    console::info(format!("Loaded {}", path.display()));
    let mut unused = std::collections::BTreeSet::new();
    for slot in slots {
        let name = &slot.name;
        if !slot.visible {
            console::info(format!("{name}: effect layer, hidden. Tick it in the material list to show it."));
            continue;
        }
        let Some(material) = &slot.material else {
            console::warn(format!("{name}: no material JSON found"));
            continue;
        };
        // Only a missing map that leaves the part without one is worth a warning.
        for t in material.textures.iter().filter(|t| t.path.is_none()) {
            let (color, normal) = assets::is_color_or_normal(t);
            let packed = assets::is_packed(t) && slot.packed_map.is_none();
            if packed || (color && slot.color_map.is_none()) || (normal && slot.normal_map.is_none()) {
                console::warn(format!("{name}: texture file missing for {} ({})", t.parameter, t.game_path));
            } else {
                unused.insert(t.game_path.as_str());
            }
        }
        if slot.color_map.is_none() {
            console::warn(format!("{name}: no color texture picked from {}", material.json.display()));
        }
    }
    if !unused.is_empty() {
        console::info(format!(
            "{} effect or extra textures were not found; the preview does not need them (see Texture parameters).",
            unused.len()
        ));
    }
}

/// Distinct colours for untextured sections.
fn palette(i: usize) -> [f32; 3] {
    const COLORS: [[f32; 3]; 6] = [
        [0.72, 0.72, 0.74],
        [0.50, 0.66, 0.82],
        [0.84, 0.62, 0.45],
        [0.56, 0.76, 0.56],
        [0.76, 0.58, 0.78],
        [0.84, 0.78, 0.48],
    ];
    COLORS[i % COLORS.len()]
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Files,
    Viewer,
    Settings,
}

struct App {
    tab: Tab,
    finder: Finder,
    settings: SettingsTab,
    renderer: Arc<Mutex<Renderer>>,
    asset: Option<Asset>,
    lod: usize,
    selected: usize,
    camera: Camera,
    options: Options,
    console_open: bool,
    mesh_dirty: bool,
    textures_dirty: bool,
    fit_requested: bool,
    /// `Some` while Blender is importing.
    blender: Option<Receiver<Result<String, String>>>,
    blender_status: Option<Result<String, String>>,
}

impl App {
    fn open(&mut self, path: &Path) {
        // Also on failure, so the error is next to what was asked for.
        self.tab = Tab::Viewer;
        match Asset::load(path) {
            Ok(asset) => {
                self.asset = Some(asset);
                self.lod = 0;
                self.selected = 0;
                self.mesh_dirty = true;
                self.textures_dirty = true;
                self.fit_requested = true;
            }
            // Keep showing the previous model.
            Err(e) => console::error(format!("Could not open {}: {e:#}", path.display())),
        }
    }

    fn send_to_blender(&mut self, ctx: &egui::Context, asset: &Asset) {
        self.blender = Some(bridge::send(ctx.clone(), &asset.path, &asset.material_maps()));
        self.blender_status = Some(Ok("Sending to Blender…".to_owned()));
    }

    /// Send a file from the list, with the textures the viewer would pick.
    fn send_file_to_blender(&mut self, ctx: &egui::Context, path: &Path) {
        if self.blender.is_some() {
            return;
        }
        // The open model keeps any textures chosen by hand.
        if let Some(asset) = self.asset.take_if(|a| a.path == path) {
            self.send_to_blender(ctx, &asset);
            self.asset = Some(asset);
            return;
        }
        match Asset::load(path) {
            Ok(asset) => self.send_to_blender(ctx, &asset),
            Err(e) => {
                let message = format!("Could not read {}: {e:#}", path.display());
                console::error(message.clone());
                self.blender_status = Some(Err(message));
            }
        }
    }

    fn open_dialog(&mut self) {
        if let Some(p) = rfd::FileDialog::new().add_filter("Models", &["uemodel", "pskx", "psk"]).pick_file() {
            self.open(&p);
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Open model").clicked() {
                self.open_dialog();
            }
            let ready = self.asset.is_some() && self.blender.is_none();
            if ui.add_enabled(ready, egui::Button::new("Send to Blender")).clicked() {
                if let Some(asset) = self.asset.take() {
                    self.send_to_blender(ui.ctx(), &asset);
                    self.asset = Some(asset);
                }
            }
            ui.separator();
            egui::ComboBox::from_id_salt("shading")
                .selected_text(self.options.shading.label())
                .show_ui(ui, |ui| {
                    for shading in Shading::ALL {
                        ui.selectable_value(&mut self.options.shading, shading, shading.label());
                    }
                });
            let o = &mut self.options;
            ui.checkbox(&mut o.wireframe, "Wireframe");
            ui.checkbox(&mut o.normal_maps, "Normal maps");
            ui.checkbox(&mut o.packed_maps, "ORM maps");
            ui.checkbox(&mut o.cull_backfaces, "Cull backfaces");
            ui.checkbox(&mut o.grid, "Grid");
            ui.checkbox(&mut o.skeleton, "Skeleton");
            if ui.button("Reset view (F)").clicked() {
                self.fit_requested = true;
            }
        });
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        let Some(asset) = &mut self.asset else {
            ui.label("Open a .uemodel or .pskx file, or drop one on this window.");
            return;
        };
        let model = asset.model.clone();
        ui.heading(&model.name);
        ui.small(asset.path.display().to_string());
        ui.separator();

        if model.lods.len() > 1 {
            egui::ComboBox::from_label("Level of detail")
                .selected_text(&model.lods[self.lod].name)
                .show_ui(ui, |ui| {
                    for (i, lod) in model.lods.iter().enumerate() {
                        if ui.selectable_value(&mut self.lod, i, &lod.name).changed() {
                            self.mesh_dirty = true;
                        }
                    }
                });
        }
        let lod = &model.lods[self.lod];
        ui.label(format!("{} vertices, {} triangles", lod.positions.len(), lod.indices.len() / 3));
        ui.label(format!("{} bones, {} UV channels, {}", model.bones.len(), lod.uvs.len(), model.format));
        ui.separator();

        ui.heading("Materials");
        for section in &lod.sections {
            let i = asset.slot_index(&section.material);
            ui.horizontal(|ui| {
                let slot = &mut asset.slots[i];
                ui.checkbox(&mut slot.visible, "").on_hover_text("Show or hide");
                let [r, g, b] = palette(i).map(|c| (c * 255.0) as u8);
                ui.colored_label(egui::Color32::from_rgb(r, g, b), "■");
                if ui.selectable_label(self.selected == i, &slot.name).clicked() {
                    self.selected = i;
                }
            });
        }

        let Some(slot) = asset.slots.get_mut(self.selected) else { return };
        ui.separator();
        ui.strong(&slot.name);
        match &slot.material {
            Some(m) => ui.small(m.json.display().to_string()),
            None => ui.small("No matching material JSON found. You can still pick textures by hand."),
        };
        texture_picker(ui, "Color", &mut slot.color_map, slot.material.as_ref());
        texture_picker(ui, "Normal", &mut slot.normal_map, slot.material.as_ref());
        let before = slot.packed_map.clone();
        texture_picker(ui, "ORM / P", &mut slot.packed_map, slot.material.as_ref());
        if slot.packed_map != before {
            // Start from the usual layout for the newly picked name.
            let name = slot.packed_map.as_deref().and_then(Path::file_stem).unwrap_or_default().to_string_lossy();
            slot.channels = assets::channels_for("", &name);
        }
        if slot.packed_map.is_some() {
            ui.horizontal(|ui| {
                channel_picker(ui, "Occlusion", &mut slot.channels.occlusion);
                channel_picker(ui, "Roughness", &mut slot.channels.roughness);
                channel_picker(ui, "Metallic", &mut slot.channels.metallic);
            });
        }
        ui.checkbox(&mut slot.alpha_cutout, "Alpha cutout").on_hover_text("Hide pixels where the color texture is transparent");

        if let Some(material) = &slot.material {
            egui::CollapsingHeader::new(format!("Texture parameters ({})", material.textures.len())).show(ui, |ui| {
                for t in &material.textures {
                    let status = if t.path.is_some() { "" } else { " (file missing)" };
                    let response = ui.label(format!("{}: {}{status}", t.parameter, t.name));
                    match &t.path {
                        Some(p) => response.on_hover_text(p.display().to_string()),
                        None => response.on_hover_text(format!("Expected at {}", t.game_path)),
                    };
                }
            });
        }
    }

    fn view(&mut self, ui: &mut egui::Ui) {
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
        let Some(asset) = &self.asset else {
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "Drop a .uemodel or .pskx here", egui::FontId::proportional(20.0), ui.visuals().weak_text_color());
            return;
        };
        let lod = &asset.model.lods[self.lod];
        let aspect = rect.width() / rect.height().max(1.0);

        if self.fit_requested || response.double_clicked() || ui.input(|i| i.key_pressed(egui::Key::F)) {
            self.camera = Camera::fit(lod, aspect);
            self.fit_requested = false;
        }
        let delta = response.drag_delta();
        let shift = ui.input(|i| i.modifiers.shift);
        if response.dragged_by(egui::PointerButton::Primary) && !shift {
            self.camera.orbit(delta.x, delta.y);
        } else if response.dragged() {
            self.camera.pan(delta.x, delta.y, rect.height());
        }
        if response.hovered() {
            let (scroll, pinch) = ui.input(|i| (i.raw_scroll_delta.y, i.zoom_delta()));
            self.camera.zoom(scroll + pinch.ln() * 700.0);
        }

        let sections: Vec<DrawSection> = lod
            .sections
            .iter()
            .filter_map(|section| {
                let i = asset.slot_index(&section.material);
                let slot = &asset.slots[i];
                slot.visible.then(|| DrawSection {
                    first_index: section.first_index,
                    index_count: section.index_count,
                    tint: palette(i),
                    color_map: slot.color_map.clone(),
                    normal_map: slot.normal_map.clone(),
                    packed_map: slot.packed_map.clone(),
                    channels: slot.channels,
                    alpha_cutout: slot.alpha_cutout,
                })
            })
            .collect();

        // GL calls have to happen inside the paint callback.
        let renderer = self.renderer.clone();
        let model = asset.model.clone();
        let lod_index = self.lod;
        let upload_mesh = std::mem::take(&mut self.mesh_dirty);
        let drop_textures = std::mem::take(&mut self.textures_dirty);
        let appearance = self.settings.settings.appearance;
        let options = Options { background: appearance.view_background(), ..self.options };
        // The 3D view stays dark unless the app color is changed.
        let overlay = if appearance.background.is_some() { ui.visuals().text_color() } else { egui::Color32::from_gray(140) };
        let camera = self.camera;
        let callback = egui_glow::CallbackFn::new(move |_, painter| {
            let gl = painter.gl();
            let Ok(mut renderer) = renderer.lock() else { return };
            if drop_textures {
                renderer.clear_textures(gl);
            }
            if upload_mesh {
                renderer.set_mesh(gl, &model, lod_index);
            }
            renderer.paint(gl, &camera, aspect, options, &sections);
        });
        ui.painter().add(egui::PaintCallback { rect, callback: Arc::new(callback) });

        ui.painter().text(
            rect.left_bottom() + egui::vec2(8.0, -8.0),
            egui::Align2::LEFT_BOTTOM,
            "Drag: rotate   Right drag / Shift drag: pan   Wheel: zoom   Double click: reset",
            egui::TextStyle::Small.resolve(ui.style()),
            overlay,
        );
    }
}

fn channel_picker(ui: &mut egui::Ui, label: &str, current: &mut Option<u8>) {
    const NAMES: [&str; 4] = ["R", "G", "B", "A"];
    ui.label(label);
    egui::ComboBox::from_id_salt(label)
        .width(30.0)
        .selected_text(current.map_or("-", |c| NAMES[usize::from(c)]))
        .show_ui(ui, |ui| {
            ui.selectable_value(current, None, "-");
            for (i, name) in (0u8..).zip(NAMES) {
                ui.selectable_value(current, Some(i), name);
            }
        });
}

fn texture_picker(ui: &mut egui::Ui, label: &str, current: &mut Option<PathBuf>, material: Option<&Material>) {
    let file_name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    ui.horizontal(|ui| {
        ui.label(label);
        egui::ComboBox::from_id_salt(label)
            .width(190.0)
            .selected_text(current.as_deref().map(file_name).unwrap_or_else(|| "None".into()))
            .show_ui(ui, |ui| {
                ui.selectable_value(current, None, "None");
                for t in material.into_iter().flat_map(|m| &m.textures) {
                    if let Some(p) = &t.path {
                        ui.selectable_value(current, Some(p.clone()), format!("{} ({})", file_name(p), t.parameter));
                    }
                }
            });
        if ui.button("…").on_hover_text("Choose an image file").clicked() {
            if let Some(p) = rfd::FileDialog::new().add_filter("Image", &assets::IMAGE_EXTENSIONS).pick_file() {
                *current = Some(p);
            }
        }
    });
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if let Some(path) = ctx.input(|i| i.raw.dropped_files.iter().find_map(|f| f.path.clone())) {
            self.open(&path);
        }
        self.finder.poll(ctx);
        if let Some(result) = self.blender.as_ref().and_then(|r| r.try_recv().ok()) {
            self.blender = None;
            match &result {
                Ok(message) => console::info(message.clone()),
                Err(message) => console::error(message.clone()),
            }
            self.blender_status = Some(result);
        }
        egui::TopBottomPanel::top("tabs").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Files, "Files");
                ui.selectable_value(&mut self.tab, Tab::Viewer, "Viewer");
                ui.selectable_value(&mut self.tab, Tab::Settings, "Settings");
                ui.separator();
                ui.toggle_value(&mut self.console_open, "Console");
            });
        });

        // Errors open the console by themselves.
        if console::unseen_errors() > 0 {
            self.console_open = true;
        }

        if let Some(status) = self.blender_status.clone() {
            egui::TopBottomPanel::bottom("blender").show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if self.blender.is_some() {
                        ui.spinner();
                    } else if ui.small_button("✖").clicked() {
                        self.blender_status = None;
                    }
                    match &status {
                        Ok(message) => ui.label(message),
                        Err(message) => ui.colored_label(ui.visuals().error_fg_color, message),
                    };
                });
            });
        }

        if self.console_open {
            egui::TopBottomPanel::bottom("console").resizable(true).default_height(160.0).show(ctx, console::show);
        }

        match self.tab {
            Tab::Files => {
                match self.finder.show(ctx) {
                    Some(Request::Open(path)) => {
                        self.open(&path);
                        ctx.request_repaint();
                    }
                    Some(Request::SendToBlender(path)) => self.send_file_to_blender(ctx, &path),
                    None => {}
                }
            }
            Tab::Settings => {
                egui::CentralPanel::default().show(ctx, |ui| {
                    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                        if let Some(folder) = self.settings.show(ui) {
                            self.finder.use_folder(folder);
                        }
                    });
                });
            }
            Tab::Viewer => {
                egui::TopBottomPanel::top("viewer_toolbar").show(ctx, |ui| self.toolbar(ui));
                egui::SidePanel::left("side")
                    .resizable(true)
                    .default_width(300.0)
                    .show(ctx, |ui| egui::ScrollArea::vertical().show(ui, |ui| self.side_panel(ui)));
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| self.view(ui));
            }
        }
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        if let (Some(gl), Ok(mut renderer)) = (gl, self.renderer.lock()) {
            renderer.destroy(gl);
        }
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1200.0, 800.0])
            // Window title bar and taskbar. The .exe icon is set in build.rs.
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).expect("bundled icon is a valid PNG")),
        depth_buffer: 24,
        ..Default::default()
    };
    eframe::run_native(
        "UEModel Previewer",
        options,
        Box::new(|cc| {
            let gl = cc.gl.as_ref().ok_or("OpenGL is not available")?;
            let mut app = App {
                tab: Tab::Files,
                finder: Finder::default(),
                settings: SettingsTab::load(),
                renderer: Arc::new(Mutex::new(Renderer::new(gl)?)),
                asset: None,
                lod: 0,
                selected: 0,
                camera: Camera::default(),
                options: Options::default(),
                console_open: false,
                mesh_dirty: false,
                textures_dirty: false,
                fit_requested: false,
                blender: None,
                blender_status: None,
            };
            app.settings.settings.appearance.apply(&cc.egui_ctx);
            if let Some(folder) = app.settings.settings.default_folder.clone() {
                app.finder.use_folder(folder);
            }
            // A folder argument is scanned; a file (also "Open with") is shown.
            if let Some(path) = std::env::args_os().nth(1).map(PathBuf::from) {
                if path.is_dir() {
                    app.finder.scan(path);
                } else {
                    app.open(&path);
                }
            }
            Ok(Box::new(app))
        }),
    )
}
