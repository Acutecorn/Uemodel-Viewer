// No console window next to the app in Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod appearance;
mod assets;
mod associate;
mod blender_addon;
mod bonenames;
mod cache;
mod classic;
mod bridge;
mod console;
mod finder;
mod library;
mod pak;
mod psk;
mod regames;
mod settings;
mod settings_tab;
mod session;
mod skeleton;
mod theme;
mod obj;
mod remesh;
mod retex;
mod fbx;
mod texdec;
mod titlebar;
mod ucas;
mod uemodel;
mod viewport;

use assets::{Channels, Material};
use bonenames::BoneNaming;
use eframe::{egui, egui_glow};
use finder::{Finder, Request};
use session::Session;
use settings_tab::SettingsTab;
use std::{
    path::{Path, PathBuf},
    sync::{mpsc::Receiver, Arc, Mutex},
};
use viewport::{Camera, DrawSection, Options, Renderer, Shading};

/// Per-material choices, shared by every LOD that uses the material.
#[derive(Clone)]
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

/// One model file and the choices made for it.
#[derive(Clone)]
struct Part {
    path: PathBuf,
    model: Arc<uemodel::Model>,
    slots: Vec<Slot>,
    visible: bool,
    lod: usize,
    /// The material shown in the side panel.
    selected: usize,
}

impl Part {
    fn load(path: &Path) -> anyhow::Result<Self> {
        anyhow::ensure!(!is_container(path), "this container can hold several models; open it to pick one");
        cache::prune();
        let (model, is_mesh) = cache::decode(&cache::MODELS, || cache::stamp(path), || {
            let bytes = std::fs::read(path)?;
            let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            let model = match ext.as_str() {
                _ if remesh::is_mesh(&bytes) => remesh::parse(&bytes, stem.split('.').next().unwrap_or(&stem))?,
                "psk" | "pskx" => psk::parse(&bytes, &stem)?,
                "obj" => obj::parse(&bytes, &stem)?,
                "fbx" => fbx::parse(&bytes, &stem)?,
                "uasset" => ucas::parse_uasset(&bytes, &stem)?,
                _ => uemodel::parse(&bytes)?,
            };
            Ok((model, remesh::is_mesh(&bytes)))
        })?;
        if is_mesh {
            let cache = cache::root().join(format!("re_{:x}", cache::hash(path)));
            let materials = |names: &[(&str, &str)]| retex::materials(path, names, &cache, &|m| console::warn(m));
            let mut part = Self::from_model_with(path, model, Some(&materials))?;
            // Some stylized meshes use an inverted black shell for outlines.
            // With two-sided rendering it covers the textured surface underneath.
            let lod = &part.model.lods[0];
            // RE7 can repeat the same surface for multiple shader variants.
            // Prefer the blend material and keep alternatives available in Materials.
            for blend in &lod.sections {
                let Some(prefix) = blend.material.strip_suffix("_Blend") else { continue };
                let indices = &lod.indices[blend.first_index..blend.first_index + blend.index_count];
                let slot = &part.slots[part.slot_index(&blend.material)];
                let Some(material) = &slot.material else { continue };
                if !slot.visible || slot.color_map.is_none() || material.json.extension().is_none_or(|v| v != "6")
                    || !material.textures.iter().any(|t| t.name.to_ascii_lowercase().contains("_atlas_")) {
                    continue;
                }
                for alt in &lod.sections {
                    if alt.material == blend.material || alt.index_count != blend.index_count
                        || alt.material.rsplit_once('_').map(|(p, _)| p) != Some(prefix) {
                        continue;
                    }
                    let other = &lod.indices[alt.first_index..alt.first_index + alt.index_count];
                    if indices.iter().zip(other).all(|(&a, &b)| {
                        lod.positions[a as usize] == lod.positions[b as usize] && lod.uvs[0][a as usize] == lod.uvs[0][b as usize]
                    }) {
                        let i = part.slot_index(&alt.material);
                        part.slots[i].visible = false;
                    }
                }
            }
            for slot in &mut part.slots {
                let Some(color) = slot.color_map.as_deref().and_then(cache::image) else { continue };
                if !color.pixels().all(|p| p.0[..3] == [0, 0, 0]) {
                    continue;
                }
                if remesh::inverted_shell(lod, &slot.name) {
                    slot.visible = false;
                    console::info(format!("{}: hidden black outline layer. Enable it in Materials to show it.", slot.name));
                }
            }
            return Ok(part);
        }
        Self::from_model(path, model)
    }

    /// A part for a model that was read from somewhere other than a plain file.
    fn from_model(path: &Path, model: uemodel::Model) -> anyhow::Result<Self> {
        Self::from_model_with(path, model, None)
    }

    /// Like `from_model`, with the materials already known (those of a
    /// container) instead of searched for next to the file.
    fn from_model_with(path: &Path, model: uemodel::Model, known: Option<&dyn Fn(&[(&str, &str)]) -> std::collections::HashMap<String, Material>>) -> anyhow::Result<Self> {
        let mut names: Vec<(&str, &str)> = Vec::new();
        for section in model.lods.iter().flat_map(|l| &l.sections) {
            if !names.iter().any(|n| n.0 == section.material) {
                names.push((&section.material, &section.material_path));
            }
        }
        let mut found = match known {
            Some(f) => f(&names),
            None => assets::find_materials(path, &names),
        };
        let slots: Vec<Slot> = names
            .iter()
            .map(|&(name, _)| {
                let material = found.remove(&name.to_lowercase());
                let (color_map, normal_map) = material.as_ref().map(|m| assets::guess_maps(name, &m.textures)).unwrap_or_default();
                let (packed_map, mut channels) = material.as_ref().map(|m| assets::guess_packed(name, &m.textures)).unwrap_or_default();
                if let Some(resolved) = material.as_ref().zip(packed_map.as_deref()).and_then(|(m, p)| m.channels_for_path(p)).filter(|c| c.emission.is_some()) {
                    channels = resolved;
                }
                let visible = !assets::is_effect_layer(name, material.as_ref());
                Slot { name: name.to_owned(), material, visible, alpha_cutout: false, color_map, normal_map, packed_map, channels }
            })
            .collect();
        report_materials(path, &slots);
        Ok(Self { path: path.to_owned(), model: Arc::new(model), slots, visible: true, lod: 0, selected: 0 })
    }

    /// Whether Blender can import the file itself.
    fn native_for_blender(&self) -> bool {
        self.path.is_file() && self.path.extension().is_some_and(|e| ["uemodel", "psk", "pskx", "obj", "fbx"].iter().any(|x| e.eq_ignore_ascii_case(x)))
    }

    /// The file Blender gets. RE Engine meshes and container models have no
    /// Blender importer, so they are converted to a `.pskx` first.
    fn file_for_blender(&self) -> anyhow::Result<PathBuf> {
        for slot in &self.slots {
            for path in [&slot.color_map, &slot.normal_map, &slot.packed_map].into_iter().flatten() {
                if let Some(pixels) = slot.material.iter().flat_map(|m| &m.textures)
                    .find(|t| t.path.as_ref() == Some(path)).and_then(|t| t.pixels.as_ref())
                {
                    if !path.is_file() {
                        std::fs::create_dir_all(path.parent().unwrap())?;
                        pixels.save(path)?;
                    }
                }
            }
        }
        if self.native_for_blender() {
            return Ok(self.path.clone());
        }
        let bytes = psk::write(&self.model)?;
        let dir = cache::root().join("blender");
        std::fs::create_dir_all(&dir)?;
        let hash = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            self.path.hash(&mut h);
            h.finish()
        };
        let safe: String = self.model.name.chars().map(|c| if c.is_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
        let file = dir.join(format!("{safe}_{:08x}.pskx", hash as u32));
        std::fs::write(&file, bytes)?;
        Ok(file)
    }

    fn name(&self) -> String {
        self.path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
    }

    fn for_blender(&self, model: PathBuf) -> bridge::Part {
        let materials = self
            .slots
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
            .collect();
        bridge::Part { model, materials }
    }

    fn slot_index(&self, material: &str) -> usize {
        self.slots.iter().position(|s| s.name == material).unwrap_or(0)
    }
}

/// Invalidate model and texture entries when either container file changes.
fn container_cache(container: &ucas::Container) -> PathBuf {
    let id = cache::hash((cache::stamp(&container.path), cache::stamp(&container.path.with_extension("utoc"))));
    cache::root().join(format!("container_{id:x}"))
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
            console::warn(format!("{name}: no material file found"));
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

/// The parts shown in one 3D view, with their camera and GPU data.
struct Stage {
    parts: Vec<Part>,
    camera: Camera,
    renderer: Arc<Mutex<Renderer>>,
    mesh_dirty: bool,
    textures_dirty: bool,
    fit_requested: bool,
}

impl Stage {
    fn new(gl: &eframe::glow::Context) -> Result<Self, String> {
        Ok(Self {
            parts: Vec::new(),
            camera: Camera::default(),
            renderer: Arc::new(Mutex::new(Renderer::new(gl)?)),
            mesh_dirty: false,
            textures_dirty: false,
            fit_requested: false,
        })
    }

    /// The geometry changed; look at all of it again.
    fn refresh(&mut self) {
        self.mesh_dirty = true;
        self.fit_requested = true;
    }

    fn replace(&mut self, parts: Vec<Part>) {
        self.parts = parts;
        self.textures_dirty = true;
        self.refresh();
    }

    fn part(&self, path: &Path) -> Option<&Part> {
        self.parts.iter().find(|p| p.path == path)
    }

    /// Whether the visible parts can share a skeleton.
    fn skeleton(&self, parts: &[&Part]) -> Result<skeleton::Merged, String> {
        let names: Vec<String> = parts.iter().map(|p| p.name()).collect();
        let list: Vec<(&str, &[uemodel::Bone])> = names.iter().map(String::as_str).zip(parts.iter().map(|p| p.model.bones.as_slice())).collect();
        skeleton::merge(&list)
    }

    fn draw(&mut self, ui: &mut egui::Ui, rect: egui::Rect, response: &egui::Response, options: Options, names: Option<&BoneNaming>) {
        let shown: Vec<&Part> = self.parts.iter().filter(|p| p.visible).collect();
        let aspect = rect.width() / rect.height().max(1.0);
        let f_key = ui.memory(|m| m.focused().is_none()) && ui.input(|i| i.key_pressed(egui::Key::F) && i.modifiers.is_none());
        if (self.fit_requested || response.double_clicked() || f_key) && !shown.is_empty() {
            self.camera = Camera::fit(shown.iter().flat_map(|p| &p.model.lods[p.lod].positions), aspect);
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

        // The parts' indices follow each other, and so do their colors.
        let mut sections = Vec::new();
        let (mut first_index, mut first_slot) = (0, 0);
        for part in &self.parts {
            if part.visible {
                let lod = &part.model.lods[part.lod];
                sections.extend(lod.sections.iter().filter_map(|section| {
                    let i = part.slot_index(&section.material);
                    let slot = &part.slots[i];
                    slot.visible.then(|| DrawSection {
                        first_index: first_index + section.first_index,
                        index_count: section.index_count,
                        tint: palette(first_slot + i),
                        color_map: slot.color_map.clone(),
                        normal_map: slot.normal_map.clone(),
                        packed_map: slot.packed_map.clone(),
                        channels: slot.channels,
                        alpha_cutout: slot.alpha_cutout,
                    })
                }));
                first_index += lod.indices.len();
            }
            first_slot += part.slots.len();
        }

        // GL calls have to happen inside the paint callback.
        let renderer = self.renderer.clone();
        let upload_mesh = std::mem::take(&mut self.mesh_dirty);
        let meshes: Vec<(Arc<uemodel::Model>, usize)> =
            if upload_mesh { shown.iter().map(|p| (p.model.clone(), p.lod)).collect() } else { Vec::new() };
        let drop_textures = std::mem::take(&mut self.textures_dirty);
        let camera = self.camera;
        let callback = egui_glow::CallbackFn::new(move |_, painter| {
            let gl = painter.gl();
            let Ok(mut renderer) = renderer.lock() else { return };
            if drop_textures {
                renderer.clear_textures(gl);
            }
            if upload_mesh {
                let meshes: Vec<(&uemodel::Model, usize)> = meshes.iter().map(|(m, lod)| (m.as_ref(), *lod)).collect();
                renderer.set_mesh(gl, &meshes);
            }
            renderer.paint(gl, &camera, aspect, options, &sections);
        });
        ui.painter().add(egui::PaintCallback { rect, callback: Arc::new(callback) });
        if let Some(naming) = names {
            self.bone_labels(ui, rect, aspect, naming);
        }
    }

    /// Bone names drawn over the 3D view. A bone two parts share is named once.
    fn bone_labels(&self, ui: &egui::Ui, rect: egui::Rect, aspect: f32, naming: &BoneNaming) {
        let matrix = self.camera.view_projection(aspect);
        let painter = ui.painter().with_clip_rect(rect);
        let font = egui::TextStyle::Small.resolve(ui.style());
        let color = ui.visuals().text_color();
        let backing = ui.visuals().extreme_bg_color.gamma_multiply(0.8);
        let mut done = std::collections::HashSet::new();
        let mut placed: Vec<egui::Rect> = Vec::new();
        for part in self.parts.iter().filter(|p| p.visible) {
            let points = viewport::bone_points(&part.model);
            for (bone, point) in part.model.bones.iter().zip(points) {
                if !done.insert(bone.name.as_str()) {
                    continue;
                }
                let clip = matrix * point.extend(1.0);
                if clip.w <= 0.0 {
                    continue;
                }
                let ndc = clip.truncate() / clip.w;
                if ndc.x.abs() > 1.0 || ndc.y.abs() > 1.0 {
                    continue;
                }
                let at = egui::pos2(rect.left() + (ndc.x * 0.5 + 0.5) * rect.width(), rect.top() + (0.5 - ndc.y * 0.5) * rect.height());
                let text = naming.shown(&bone.name);
                let galley = painter.layout_no_wrap(text.into_owned(), font.clone(), color);
                let label = egui::Rect::from_min_size(at + egui::vec2(4.0, -galley.size().y * 0.5), galley.size());
                // Labels that would land on another are left out; zoom in for them.
                if placed.iter().any(|r: &egui::Rect| r.intersects(label.expand(2.0))) {
                    continue;
                }
                placed.push(label);
                painter.circle_filled(at, 2.0, color);
                painter.rect_filled(label.expand(1.0), 2.0, backing);
                painter.galley(label.min, galley, color);
            }
        }
    }
}

/// Load each file once, taking `reuse` where it has one so hand-picked
/// textures stay. Files that fail are reported and left out.
fn load_parts(paths: &[PathBuf], reuse: impl Fn(&Path) -> Option<Part>) -> (Vec<Part>, Vec<String>) {
    let mut parts: Vec<Part> = Vec::new();
    let mut errors = Vec::new();
    for path in paths {
        if parts.iter().any(|p| &p.path == path) {
            continue;
        }
        match reuse(path).map_or_else(|| Part::load(path), Ok) {
            // Hiding a part elsewhere does not carry over.
            Ok(part) => parts.push(Part { visible: true, ..part }),
            Err(e) => {
                let message = format!("Could not open {}: {e:#}", path.display());
                console::error(message.clone());
                errors.push(message);
            }
        }
    }
    (parts, errors)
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

impl Tab {
    fn key(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::Viewer => "viewer",
            Self::Settings => "settings",
        }
    }

    /// The tab that was open last time. The Viewer is empty after a start, so
    /// it is not brought back.
    fn from_key(key: &str) -> Self {
        match key {
            "settings" => Self::Settings,
            _ => Self::Files,
        }
    }
}

struct App {
    /// What was last written to the session file.
    session: Session,
    window: Option<[f32; 2]>,
    tab: Tab,
    finder: Finder,
    settings: SettingsTab,
    backdrop: Option<(appearance::GameTheme, egui::TextureHandle)>,
    /// What the Viewer tab shows.
    scene: Stage,
    /// The model beside the file list.
    beside: Stage,
    /// The part shown in the side panel.
    current: usize,
    merge_skeletons: bool,
    show_bone_names: bool,
    options: Options,
    console_open: bool,
    /// `Some` while Blender is importing.
    blender: Option<Receiver<Result<String, String>>>,
    blender_status: Option<Result<String, String>>,
    /// Why the selected file has no preview.
    preview_error: Option<String>,
    /// Containers that were dropped, kept in memory to pick other models later.
    containers: Vec<Arc<ucas::Container>>,
    /// The container whose models are being offered.
    picker: Option<Arc<ucas::Container>>,
}

fn is_container(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ucas") || e.eq_ignore_ascii_case("utoc"))
}

impl App {
    /// Show these files in the viewer, in place of what is there.
    fn open(&mut self, paths: &[PathBuf]) {
        // Also on failure, so the error is next to what was asked for.
        self.tab = Tab::Viewer;
        let (containers, paths): (Vec<PathBuf>, Vec<PathBuf>) = paths.iter().cloned().partition(|p| is_container(p));
        for c in &containers {
            self.open_container(c, false);
        }
        if paths.is_empty() {
            return;
        }
        let paths = &paths[..];
        let same = paths.len() == self.scene.parts.len() && paths.iter().all(|p| self.scene.part(p).is_some());
        if same {
            self.scene.fit_requested = true;
            return;
        }
        let (parts, _) = load_parts(paths, |p| self.scene.part(p).or_else(|| self.beside.part(p)).cloned());
        // Keep showing the previous model if nothing could be read.
        if !parts.is_empty() {
            self.scene.replace(parts);
            self.current = 0;
        }
    }

    /// Read a container, or take it from memory when it was opened before.
    fn open_container(&mut self, path: &Path, add: bool) {
        let cas = path.with_extension("ucas");
        let container = match self.containers.iter().find(|c| c.path == cas) {
            Some(c) => c.clone(),
            None => match ucas::Container::open(path) {
                Ok(c) => {
                    let c = Arc::new(c);
                    console::info(format!("Read {}: {} model(s)", c.title(), c.models.len()));
                    for s in &c.skipped {
                        console::warn(format!("{s} is not supported yet"));
                    }
                    self.containers.push(c.clone());
                    c
                }
                Err(e) => {
                    let message = format!("Could not open {}: {e:#}", path.display());
                    console::error(message.clone());
                    self.preview_error = Some(message);
                    return;
                }
            },
        };
        match container.models.len() {
            0 => console::error(format!("{} has no skeletal meshes this viewer can read.", container.title())),
            1 => self.load_container_model(&container, 0, add),
            _ => self.picker = Some(container),
        }
    }

    fn load_container_model(&mut self, container: &ucas::Container, index: usize, add: bool) {
        cache::prune();
        let entry = &container.models[index];
        let path = PathBuf::from(format!("{}#{}", container.path.display(), entry.name));
        if self.scene.part(&path).is_some() {
            console::info(format!("{} is already in the viewer.", entry.name));
            return;
        }
        let cache = container_cache(container);
        let materials = |names: &[(&str, &str)]| container.materials(names, &cache, &|m| console::warn(m));
        let part = cache::decode(&cache::MODELS, || cache::hash((&cache, index)), || container.load(entry))
            .and_then(|model| Part::from_model_with(&path, model, Some(&materials)));
        match part {
            Ok(part) if add => {
                self.current = self.scene.parts.len();
                self.scene.parts.push(part);
                self.scene.refresh();
            }
            Ok(part) => {
                self.scene.replace(vec![part]);
                self.current = 0;
            }
            Err(e) => console::error(format!("Could not open {}: {e:#}", entry.name)),
        }
    }

    /// The window that asks which model of a container to show.
    fn picker_window(&mut self, ctx: &egui::Context) {
        let Some(container) = self.picker.clone() else { return };
        let mut open = true;
        let mut choice: Option<(usize, bool)> = None;
        egui::Window::new(format!("Models in {}", container.title())).open(&mut open).collapsible(false).resizable(true).show(ctx, |ui| {
            ui.label("Pick the model to show. The file stays loaded, so you can come back for the others.");
            ui.separator();
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for (i, m) in container.models.iter().enumerate() {
                    ui.horizontal(|ui| {
                        if ui.button("Open").on_hover_text("Replace what is shown").clicked() {
                            choice = Some((i, false));
                        }
                        if ui.button("Add").on_hover_text("Show next to what is already in the viewer").clicked() {
                            choice = Some((i, true));
                        }
                        ui.label(&m.name);
                    });
                }
            });
        });
        if let Some((i, add)) = choice {
            self.load_container_model(&container, i, add);
            self.tab = Tab::Viewer;
        }
        if !open {
            self.picker = None;
        }
    }

    /// Put these files next to the ones already in the viewer.
    fn add(&mut self, paths: &[PathBuf]) {
        let (containers, paths): (Vec<PathBuf>, Vec<PathBuf>) = paths.iter().cloned().partition(|p| is_container(p));
        for c in &containers {
            self.open_container(c, true);
        }
        let paths = &paths[..];
        let new: Vec<PathBuf> = paths.iter().filter(|p| self.scene.part(p).is_none()).cloned().collect();
        if new.len() < paths.len() {
            console::info("Parts already in the viewer were not added again.".to_owned());
        }
        let (parts, _) = load_parts(&new, |p| self.beside.part(p).cloned());
        if !parts.is_empty() {
            self.current = self.scene.parts.len();
            self.scene.parts.extend(parts);
            self.scene.refresh();
        }
    }

    /// Show a file beside the list, without touching the viewer.
    fn preview(&mut self, path: &Path) {
        self.preview_error = None;
        if self.beside.part(path).is_some() {
            return;
        }
        let (parts, errors) = load_parts(&[path.to_owned()], |p| self.scene.part(p).cloned());
        self.preview_error = errors.into_iter().next();
        self.beside.replace(parts);
    }

    fn send_to_blender(&mut self, ctx: &egui::Context, parts: &[&Part]) {
        if self.blender.is_some() {
            return;
        }
        let merge = self.merge_skeletons && parts.len() > 1;
        let mut merge_now = merge;
        if merge {
            if let Err(why) = self.scene.skeleton(parts) {
                console::warn(format!("Sent without merging skeletons: {why}"));
                merge_now = false;
            }
        }
        let mut request: Vec<bridge::Part> = Vec::new();
        for p in parts {
            match p.file_for_blender() {
                Ok(file) => {
                    if !p.native_for_blender() {
                        console::info(format!("{} is sent to Blender as a converted .pskx file.", p.name()));
                    }
                    request.push(p.for_blender(file));
                }
                Err(why) => console::warn(format!("{} was not sent: {why}", p.name())),
            }
        }
        if request.is_empty() {
            self.blender_status = Some(Err("Nothing could be sent to Blender; see the console.".to_owned()));
            return;
        }
        let naming = &self.settings.settings.bones;
        self.blender = Some(bridge::send(ctx.clone(), &request, merge_now, naming.enabled.then_some(naming)));
        self.blender_status = Some(Ok("Sending to Blender…".to_owned()));
    }

    /// Send what is ticked in the viewer.
    fn send_scene(&mut self, ctx: &egui::Context) {
        let parts = std::mem::take(&mut self.scene.parts);
        let shown: Vec<&Part> = parts.iter().filter(|p| p.visible).collect();
        self.send_to_blender(ctx, &shown);
        self.scene.parts = parts;
    }

    /// Send files from the list, with the textures the viewer would pick.
    fn send_files_to_blender(&mut self, ctx: &egui::Context, paths: &[PathBuf]) {
        if self.blender.is_some() {
            return;
        }
        // Parts in the viewer keep any textures chosen by hand.
        let (parts, errors) = load_parts(paths, |p| self.scene.part(p).cloned());
        if let Some(error) = errors.into_iter().next() {
            // All or nothing: a model with a part missing is easy to overlook.
            self.blender_status = Some(Err(error));
            return;
        }
        self.send_to_blender(ctx, &parts.iter().collect::<Vec<_>>());
    }

    fn choose_files() -> Option<Vec<PathBuf>> {
        rfd::FileDialog::new()
            .add_filter("Models", &["uemodel", "pskx", "psk", "obj", "fbx", "ucas", "uasset"])
            .add_filter("RE Engine mesh", &[
    "1902042334",
    "32",
    "1808312334",
    "1808282334",
    "2109148288",
    "221108797",
    "250925211"
])
            .pick_files()
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        theme::align_toolbar(ui);
        ui.horizontal_wrapped(|ui| {
            if ui.button("Open model").on_hover_text("Replace what is shown. Several files can be picked.").clicked() {
                if let Some(paths) = Self::choose_files() {
                    self.open(&paths);
                }
            }
            if ui.button("Add parts").on_hover_text("Show more files together with these").clicked() {
                if let Some(paths) = Self::choose_files() {
                    self.add(&paths);
                }
            }
            if !self.containers.is_empty() {
                ui.menu_button("Containers", |ui| {
                    let mut picked = None;
                    for c in &self.containers {
                        if ui.button(format!("{} ({} models)", c.title(), c.models.len())).clicked() {
                            picked = Some(c.clone());
                            ui.close_menu();
                        }
                    }
                    if picked.is_some() {
                        self.picker = picked;
                    }
                });
            }
            let shown = self.scene.parts.iter().filter(|p| p.visible).count();
            let label = if shown > 1 { format!("Send {shown} parts to Blender") } else { "Send to Blender".to_owned() };
            if ui.add_enabled(shown > 0 && self.blender.is_none(), egui::Button::new(label)).clicked() {
                self.send_scene(ui.ctx());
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
            ui.checkbox(&mut o.packed_maps, "Packed maps");
            ui.checkbox(&mut o.cull_backfaces, "Cull backfaces");
            ui.checkbox(&mut o.grid, "Grid");
            ui.checkbox(&mut o.skeleton, "Skeleton");
            ui.checkbox(&mut self.show_bone_names, "Bone names");
            let on = self.settings.settings.bones.enabled;
            let mut rename = on;
            let hover = "Rename Bip001-L-… / Bip001-R-… bones to …​.L / …​.R, in the names shown here and in Blender. The prefixes are in Settings.";
            ui.checkbox(&mut rename, "Rename for mirroring (.L/.R)").on_hover_text(hover);
            if rename {
                let mut align = self.settings.settings.bones.align_axes;
                let hover = "In Blender, rotate the right side's bones to mirror the left's, so X mirror posing also mirrors the Y and Z rotations. The mesh does not move, but the bones' axes change.";
                if ui.checkbox(&mut align, "Match left/right axes").on_hover_text(hover).changed() {
                    self.settings.settings.bones.align_axes = align;
                    self.settings.save();
                }
            }
            if rename != on {
                self.settings.settings.bones.enabled = rename;
                self.settings.save();
            }
            if ui.button("Reset view (F)").clicked() {
                self.scene.fit_requested = true;
            }
        });
    }

    /// The list of parts, shown once there is more than one.
    fn part_list(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading(format!("Parts ({})", self.scene.parts.len()));
            if ui.button("Show all").clicked() {
                self.scene.parts.iter_mut().for_each(|p| p.visible = true);
                self.scene.refresh();
            }
        });
        let mut remove = None;
        let mut changed = false;
        for (i, part) in self.scene.parts.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                changed |= ui.checkbox(&mut part.visible, "").on_hover_text("Show or hide. Hidden parts are not sent.").changed();
                if ui.button("✖").on_hover_text("Remove from the viewer").clicked() {
                    remove = Some(i);
                }
                let label = ui.selectable_label(self.current == i, part.name());
                if label.on_hover_text(part.path.display().to_string()).clicked() {
                    self.current = i;
                }
            });
        }
        if let Some(i) = remove {
            self.scene.parts.remove(i);
            if i < self.current {
                self.current -= 1;
            }
            self.current = self.current.min(self.scene.parts.len().saturating_sub(1));
            self.scene.textures_dirty = true;
            changed = true;
            // A single part has no tick box to bring it back with.
            if let [only] = self.scene.parts.as_mut_slice() {
                only.visible = true;
            }
        }
        if changed {
            self.scene.mesh_dirty = true;
        }

        let shown: Vec<&Part> = self.scene.parts.iter().filter(|p| p.visible).collect();
        if shown.len() > 1 {
            ui.add_space(4.0);
            match self.scene.skeleton(&shown) {
                Ok(merged) => {
                    ui.checkbox(&mut self.merge_skeletons, "Merge skeletons")
                        .on_hover_text("In Blender, give all the parts one armature");
                    ui.small(format!("Skeletons match: {} bones together, {} shared.", merged.bones, merged.shared));
                    if merged.moved > 0 {
                        ui.small(format!(
                            "{} shared bone(s) sit differently between parts; the first part's position is used.",
                            merged.moved
                        ));
                    }
                }
                Err(why) => {
                    ui.add_enabled(false, egui::Checkbox::new(&mut false, "Merge skeletons"));
                    ui.small(why);
                }
            }
        }
        ui.separator();
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        if self.scene.parts.len() > 1 {
            self.part_list(ui);
        }
        let first_slot: usize = self.scene.parts.iter().take(self.current).map(|p| p.slots.len()).sum();
        let Some(asset) = self.scene.parts.get_mut(self.current) else {
            ui.label("Open a .uemodel, .pskx, .obj, .fbx, .ucas or .uasset file, or drop one on this window.");
            return;
        };
        let mut lod_changed = false;
        let model = asset.model.clone();
        ui.heading(&model.name);
        ui.small(asset.path.display().to_string());
        ui.separator();

        if model.lods.len() > 1 {
            egui::ComboBox::from_label("Level of detail")
                .selected_text(&model.lods[asset.lod].name)
                .show_ui(ui, |ui| {
                    for (i, lod) in model.lods.iter().enumerate() {
                        lod_changed |= ui.selectable_value(&mut asset.lod, i, &lod.name).changed();
                    }
                });
        }
        let lod = &model.lods[asset.lod];
        ui.label(format!("{} vertices, {} triangles", lod.positions.len(), lod.indices.len() / 3));
        ui.label(format!("{} bones, {} UV channels, {}", model.bones.len(), lod.uvs.len(), model.format));
        ui.separator();

        ui.heading("Materials");
        for section in &lod.sections {
            let i = asset.slot_index(&section.material);
            ui.horizontal(|ui| {
                let slot = &mut asset.slots[i];
                ui.checkbox(&mut slot.visible, "").on_hover_text("Show or hide");
                let [r, g, b] = palette(first_slot + i).map(|c| (c * 255.0) as u8);
                ui.colored_label(egui::Color32::from_rgb(r, g, b), "■");
                if ui.selectable_label(asset.selected == i, &slot.name).clicked() {
                    asset.selected = i;
                }
            });
        }

        self.scene.mesh_dirty |= lod_changed;
        if self.settings.settings.bones.enabled {
            let count = self.settings.settings.bones.count(asset.model.bones.iter().map(|b| b.name.as_str()));
            ui.small(format!("{count} bone(s) will be renamed for mirroring."));
        }
        let Some(slot) = asset.slots.get_mut(asset.selected) else { return };
        ui.separator();
        ui.strong(&slot.name);
        match &slot.material {
            Some(m) => ui.small(m.json.display().to_string()),
            None => ui.small("No matching material file found. You can still pick textures by hand."),
        };
        texture_picker(ui, "Color", &mut slot.color_map, slot.material.as_ref());
        texture_picker(ui, "Normal", &mut slot.normal_map, slot.material.as_ref());
        let before = slot.packed_map.clone();
        texture_picker(ui, "Packed map", &mut slot.packed_map, slot.material.as_ref());
        if slot.packed_map != before {
            // Start from the usual layout for the newly picked name.
            let name = slot.packed_map.as_deref().and_then(Path::file_stem).unwrap_or_default().to_string_lossy();
            slot.channels = slot.material.as_ref().zip(slot.packed_map.as_deref())
                .and_then(|(m, p)| m.channels_for_path(p))
                .unwrap_or_else(|| assets::channels_for("", &name));
        }
        if slot.packed_map.is_some() {
            ui.horizontal_wrapped(|ui| {
                ui.horizontal(|ui| channel_picker(ui, "Occlusion", &mut slot.channels.occlusion));
                ui.horizontal(|ui| channel_picker(ui, "Roughness", &mut slot.channels.roughness));
                ui.horizontal(|ui| channel_picker(ui, "Metallic", &mut slot.channels.metallic));
                ui.horizontal(|ui| channel_picker(ui, "Scattering", &mut slot.channels.scatter));
                if slot.channels.base_color_mask.is_some() || slot.channels.emission.is_some() {
                    ui.horizontal(|ui| channel_picker(ui, "Base bypass", &mut slot.channels.base_color_mask));
                    ui.horizontal(|ui| channel_picker(ui, "Emission", &mut slot.channels.emission));
                }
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

    fn preview_pane(&mut self, ui: &mut egui::Ui) {
        match &self.preview_error {
            // Not the previous model, which could pass for the selected one.
            Some(error) => {
                ui.add_space(8.0);
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            None => {
                let mut size = ui.available_size();
                let caption = self.settings.settings.appearance.game_theme.is_some() && !self.beside.parts.is_empty() && size.y > 240.0;
                if caption {
                    size.y -= 92.0;
                }
                let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
                if self.beside.parts.is_empty() {
                    hint(ui, rect, "Select a model to preview it");
                } else {
                    let mut options = self.view_options();
                    let look = self.settings.settings.appearance;
                    if look.game_theme.is_some() && look.background.is_none() {
                        options.preserve_backdrop = true;
                        if look.game_theme == Some(appearance::GameTheme::Original) {
                            options.grid = false;
                        }
                    }
                    self.beside.draw(ui, rect, &response, options, None);
                    if self.settings.settings.appearance.game_theme == Some(appearance::GameTheme::Original) {
                        let part = &self.beside.parts[0];
                        theme::lod_gauge(ui, rect, part.lod, part.model.lods.len());
                    }
                    if caption {
                        let part = &self.beside.parts[0];
                        ui.vertical_centered(|ui| {
                            ui.separator();
                            ui.add(egui::Label::new(egui::RichText::new(part.model.name.to_uppercase()).size(21.0)).truncate());
                            if let Some(lod) = part.model.lods.get(part.lod) {
                                ui.label(format!("{} vertices   ·   {} triangles", lod.positions.len(), lod.indices.len() / 3));
                            }
                        });
                    }
                }
            }
        }
    }

    fn current_session(&self) -> Session {
        let (format, hidden_folders) = self.finder.remembered();
        Session { format: format.to_owned(), hidden_folders, tab: self.tab.key().to_owned(), window: self.window }
    }

    /// Writes the choices when one changes. The window size is only noted here
    /// (it changes all the time while dragging) and saved when the app closes.
    fn remember_choices(&mut self, ctx: &egui::Context) {
        let size = ctx.input(|i| i.viewport().inner_rect.map(|r| r.size()));
        if let Some(size) = size.filter(|s| !ctx.input(|i| i.viewport().minimized.unwrap_or(false)) && s.x > 100.0 && s.y > 100.0) {
            self.window = Some([size.x, size.y]);
        }
        let now = Session { window: self.session.window, ..self.current_session() };
        if now != self.session {
            self.session = Session { window: self.window, ..now };
            self.session.save();
        }
    }

    fn view_options(&self) -> Options {
        Options { background: self.settings.settings.appearance.view_background(), ..self.options }
    }

    /// The 3D view of the Viewer tab.
    fn view(&mut self, ui: &mut egui::Ui) {
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
        if self.scene.parts.is_empty() {
            hint(ui, rect, "Drop a .uemodel, .pskx, .obj, .fbx, .ucas or .uasset here");
            return;
        }
        let options = self.view_options();
        let naming = self.settings.settings.bones.clone();
        self.scene.draw(ui, rect, &response, options, self.show_bone_names.then_some(&naming));
        if self.scene.parts.iter().all(|p| !p.visible) {
            hint(ui, rect, "All parts are hidden");
        }

        if self.settings.settings.appearance.game_theme == Some(appearance::GameTheme::Original) {
            if let Some(part) = self.scene.parts.get(self.current) {
                theme::lod_gauge(ui, rect, part.lod, part.model.lods.len());
            }
        }

        // The 3D view stays dark unless the app color is changed.
        let appearance = self.settings.settings.appearance;
        let overlay = if appearance.background.is_some() { ui.visuals().text_color() } else { egui::Color32::from_gray(140) };
        ui.painter().text(
            rect.left_bottom() + egui::vec2(8.0, -8.0),
            egui::Align2::LEFT_BOTTOM,
            "Drag: rotate   Right drag / Shift drag: pan   Wheel: zoom   Double click: reset",
            egui::TextStyle::Small.resolve(ui.style()),
            overlay,
        );
    }
}

fn hint(ui: &egui::Ui, rect: egui::Rect, text: &str) {
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(20.0), ui.visuals().weak_text_color());
}

fn material_panel(ctx: &egui::Context, frame: egui::Frame, contents: impl FnOnce(&mut egui::Ui)) {
    egui::SidePanel::left("side").resizable(true).default_width(300.0).frame(frame).show(ctx, |ui| {
        theme::tag(ui, "Model");
        // Overflow must not force the panel wider than its resize handle.
        egui::ScrollArea::both().min_scrolled_width(0.0).auto_shrink(false).show(ui, contents);
    });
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
    let compact = ui.available_width() < 220.0;
    if compact {
        ui.label(label);
    }
    ui.horizontal(|ui| {
        if !compact {
            ui.label(label);
        }
        let browse = ui.spacing().interact_size.y + ui.spacing().item_spacing.x;
        let width = (ui.available_width() - browse).max(40.0);
        ui.allocate_ui(egui::vec2(width, ui.spacing().interact_size.y), |ui| {
            egui::ComboBox::from_id_salt(label)
                .width(width)
                .truncate()
                .selected_text(current.as_deref().map(file_name).unwrap_or_else(|| "None".into()))
                .show_ui(ui, |ui| {
                    ui.selectable_value(current, None, "None");
                    for t in material.into_iter().flat_map(|m| &m.textures) {
                        if let Some(p) = &t.path {
                            ui.selectable_value(current, Some(p.clone()), format!("{} ({})", file_name(p), t.parameter));
                        }
                    }
                }).response.on_hover_text(current.as_deref().map(file_name).unwrap_or_else(|| "None".into()));
        });
        if ui.button("…").on_hover_text("Choose an image file").clicked() {
            if let Some(p) = rfd::FileDialog::new().add_filter("Image", &assets::IMAGE_EXTENSIONS).pick_file() {
                *current = Some(p);
            }
        }
    });
}

/// Do not let transient minimized viewport sizes overwrite egui's remembered
/// panel and table widths. The native window has a 720 x 420 minimum.
fn layout_ready(minimized: bool, size: egui::Vec2) -> bool {
    !minimized && size.x.is_finite() && size.y.is_finite()
        && size.x >= 720.0 && size.y >= 420.0
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let ready = ctx.input(|i| {
            layout_ready(i.viewport().minimized.unwrap_or(false), i.screen_rect().size())
        });
        if !ready {
            // Windows can report a tiny surface during minimize/restore.
            // Wait for a valid frame before touching any layout or camera state.
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() {
            self.open(&dropped);
        }
        self.finder.configure_re(&self.settings.settings.re_engine);
        self.finder.poll(ctx);
        self.picker_window(ctx);
        if let Some(result) = self.blender.as_ref().and_then(|r| r.try_recv().ok()) {
            self.blender = None;
            match &result {
                Ok(message) => console::info(message.clone()),
                Err(message) => console::error(message.clone()),
            }
            self.blender_status = Some(result);
        }
        let appearance = self.settings.settings.appearance;
        let modern = appearance.modern && appearance.game_theme.is_none();
        theme::set(ctx, modern);
        let parts = self.scene.parts.len();
        if modern {
            egui::SidePanel::left("nav")
                .resizable(false)
                .exact_width(72.0)
                .frame(egui::Frame::new().fill(ctx.style().visuals.extreme_bg_color).inner_margin(egui::Margin::symmetric(2, 10)))
                .show(ctx, |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    for (tab, icon, label) in [
                        (Tab::Files, theme::Icon::Folder, "Files"),
                        (Tab::Viewer, theme::Icon::Cube, "3D Viewer"),
                        (Tab::Settings, theme::Icon::Gear, "Settings"),
                    ] {
                        let badge = (tab == Tab::Viewer).then_some(parts);
                        if theme::nav_item(ui, icon, label, self.tab == tab, badge).clicked() {
                            self.tab = tab;
                        }
                    }
                    ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                        if theme::nav_item(ui, theme::Icon::Terminal, "Console", self.console_open, None).clicked() {
                            self.console_open = !self.console_open;
                        }
                    });
                });
            egui::TopBottomPanel::top("title").frame(egui::Frame::new().fill(ctx.style().visuals.panel_fill)).show(ctx, |ui| {
                let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 38.0), egui::Sense::hover());
                titlebar::drag_area(ui, bar);
                let title = match self.tab {
                    Tab::Files => "Files",
                    Tab::Viewer => "3D Viewer",
                    Tab::Settings => "Settings",
                };
                let ink = ui.visuals().widgets.hovered.fg_stroke.color;
                let title = ui.painter().text(bar.left_center() + egui::vec2(14.0, 0.0), egui::Align2::LEFT_CENTER, title, egui::FontId::proportional(20.0), ink);
                let free = (title.right() + 24.0, bar.right() - titlebar::BUTTONS_WIDTH - 12.0);
                let color = ui.visuals().widgets.noninteractive.fg_stroke.color;
                titlebar::name(ui, bar, ctx.screen_rect().center().x, true, free, egui::FontId::proportional(13.0), color);
                titlebar::buttons(ui, bar, None);
            });
        } else if appearance.game_theme == Some(appearance::GameTheme::Original) {
            egui::TopBottomPanel::top("original_tabs").frame(egui::Frame::NONE).show(ctx, |ui| {
                let viewer = if parts > 1 { format!("3D Viewer ({parts})") } else { "3D Viewer".to_owned() };
                let tabs = [(Some(Tab::Files), "Files"), (Some(Tab::Viewer), viewer.as_str()),
                            (Some(Tab::Settings), "Settings"), (None, "Console")];
                let width = ui.available_width();
                let size = (width / 34.0).clamp(14.0, 32.0);
                let font = egui::FontId::new(size, egui::FontFamily::Name("original".into()));
                let (bar, _) = ui.allocate_exact_size(egui::vec2(width, size + 28.0), egui::Sense::hover());
                titlebar::drag_area(ui, bar);
                let p = ui.painter();
                // Rolled steel rail with a narrow highlight along each lip.
                for (start, end, shade) in [(0.0, 0.06, 23), (0.06, 0.09, 108), (0.09, 0.18, 39),
                                             (0.18, 0.84, 55), (0.84, 0.92, 37), (0.92, 0.95, 86), (0.95, 1.0, 18)] {
                    let mut band = bar;
                    band.min.y = bar.top() + bar.height() * start;
                    band.max.y = bar.top() + bar.height() * end;
                    p.rect_filled(band, 0.0, egui::Color32::from_rgb(shade, shade, shade - 4));
                }
                // The tabs stay centered, clear of the window buttons, and leave
                // the name some room until the window gets narrow.
                let room = (width - 2.0 * titlebar::BUTTONS_WIDTH).min((width - 380.0).max(460.0));
                let span = room.min(size * 35.0);
                for (i, (tab, label)) in tabs.into_iter().enumerate() {
                    let center = bar.center() + egui::vec2((i as f32 - 1.5) * span / 4.0, 0.0);
                    let hit = egui::Rect::from_center_size(center, egui::vec2(span / 4.0, bar.height()));
                    let response = ui.interact(hit, ui.id().with(i), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                    if response.clicked() {
                        if let Some(tab) = tab {
                            self.tab = tab;
                        } else {
                            self.console_open = !self.console_open;
                        }
                    }
                    let active = tab.map_or(self.console_open, |tab| self.tab == tab);
                    let hot = response.hovered() || response.has_focus();
                    let ink = if active || hot { egui::Color32::from_rgb(239, 233, 205) } else { egui::Color32::from_rgb(184, 182, 169) };
                    let mut face = font.clone();
                    face.size = size.min((hit.width() - size * 1.3) / (0.61 * label.len() as f32)).max(10.0);
                    let text = p.layout_no_wrap(label.to_owned(), face, ink);
                    let origin = center - text.size() * 0.5 + egui::vec2(size * 0.55, 0.0);
                    let stud = egui::pos2(origin.x - size * 0.65, center.y);
                    let radius = size * 0.4;
                    p.circle_filled(stud, radius, egui::Color32::BLACK);
                    p.circle_filled(stud, radius * 0.91, egui::Color32::from_rgb(133, 122, 105));
                    p.circle_filled(stud, radius * 0.77, egui::Color32::from_rgb(30, 24, 19));
                    let light = if active { egui::Color32::from_rgb(166, 163, 106) } else { egui::Color32::from_rgb(79, 65, 52) };
                    p.circle_filled(stud - egui::vec2(1.0, 1.0), radius * 0.61, light);
                    p.circle_filled(stud - egui::vec2(0.25, 0.3) * radius, radius * 0.21, ink);
                    for offset in [egui::vec2(-1.0, -1.0), egui::vec2(1.0, 2.0)] {
                        p.galley_with_override_text_color(origin + offset, text.clone(), egui::Color32::BLACK);
                    }
                    p.galley(origin, text, ink);
                }
                let free = (bar.left() + 12.0, bar.center().x - span * 0.5);
                let face = egui::FontId::new(15.0, egui::FontFamily::Name("original".into()));
                titlebar::name(ui, bar, free.0, false, free, face, egui::Color32::from_rgb(184, 182, 169));
                titlebar::buttons(ui, bar, Some(appearance::GameTheme::Original));
            });
        } else {
            let mut frame = egui::Frame::side_top_panel(&ctx.style());
            frame.inner_margin = egui::Margin::ZERO;
            egui::TopBottomPanel::top("tabs").frame(frame).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let stellar = appearance.game_theme == Some(appearance::GameTheme::StellarBlade);
                    if stellar || appearance.game_theme == Some(appearance::GameTheme::Remake) {
                        let viewer = if parts > 1 { format!("3D Viewer ({parts})") } else { "3D Viewer".to_owned() };
                        let tabs = [(Some(Tab::Files), "Files"), (Some(Tab::Viewer), viewer.as_str()),
                                    (Some(Tab::Settings), "Settings"), (None, "Console")];
                        let width = ui.available_width();
                        let span = (width - 2.0 * titlebar::BUTTONS_WIDTH).min(620.0);
                        let (bar, _) = ui.allocate_exact_size(egui::vec2(width, 48.0), egui::Sense::hover());
                        titlebar::drag_area(ui, bar);
                        let p = ui.painter();
                        if !stellar {
                            p.line_segment([bar.left_top(), bar.right_top()], egui::Stroke::new(1.0, egui::Color32::from_gray(113)));
                        }
                        for (i, (tab, label)) in tabs.into_iter().enumerate() {
                            let center = bar.center() + egui::vec2((i as f32 - 1.5) * span / 4.0, 0.0);
                            let rect = egui::Rect::from_center_size(center, egui::vec2(span / 4.0, bar.height()));
                            let response = ui.interact(rect, ui.id().with(i), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                            if response.clicked() {
                                if let Some(tab) = tab {
                                    self.tab = tab;
                                } else {
                                    self.console_open = !self.console_open;
                                }
                            }
                            let active = tab.map_or(self.console_open, |tab| self.tab == tab);
                            if active && stellar {
                                let line = rect.shrink2(egui::vec2(rect.width() * 0.12, 1.5));
                                p.line_segment([line.left_bottom(), line.right_bottom()], egui::Stroke::new(3.0, egui::Color32::WHITE));
                            } else if active {
                                p.add(theme::remake_highlight(rect, true));
                            }
                            let bright = active || response.hovered() || response.has_focus();
                            let ink = if bright { egui::Color32::from_rgb(249, 248, 241) } else { egui::Color32::from_gray(174) };
                            let size = (rect.width() / (label.len() as f32 * 0.62)).clamp(12.0, 21.0);
                            let font = if stellar {
                                egui::FontId::new(size * 1.12, egui::FontFamily::Name("stellar".into()))
                            } else {
                                egui::FontId::new(size, egui::FontFamily::Name("re4".into()))
                            };
                            p.text(center, egui::Align2::CENTER_CENTER, label, font, ink);
                        }
                        let free = (bar.left() + 14.0, bar.center().x - span * 0.5);
                        let family = if stellar { "stellar" } else { "re4" };
                        let face = egui::FontId::new(16.0, egui::FontFamily::Name(family.into()));
                        titlebar::name(ui, bar, free.0, false, free, face, egui::Color32::from_gray(174));
                        titlebar::buttons(ui, bar, appearance.game_theme);
                        return;
                    }
                    let height = ui.spacing().interact_size.y + 8.0;
                    let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::hover());
                    titlebar::drag_area(ui, bar);
                    let inner = egui::UiBuilder::new().max_rect(bar.shrink2(egui::vec2(8.0, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center));
                    let mut row = ui.new_child(inner);
                    row.selectable_value(&mut self.tab, Tab::Files, "Files");
                    let viewer = if parts > 1 { format!("3D Viewer ({parts})") } else { "3D Viewer".to_owned() };
                    row.selectable_value(&mut self.tab, Tab::Viewer, viewer);
                    row.selectable_value(&mut self.tab, Tab::Settings, "Settings");
                    row.separator();
                    let tabs_end = row.toggle_value(&mut self.console_open, "Console").rect.right();
                    let free = (tabs_end + 16.0, bar.right() - titlebar::BUTTONS_WIDTH - 12.0);
                    let color = ui.visuals().widgets.noninteractive.fg_stroke.color;
                    titlebar::name(ui, bar, bar.center().x, true, free, egui::TextStyle::Body.resolve(ui.style()), color);
                    titlebar::buttons(ui, bar, None);
                });
            });
        }

        if let Some(game) = appearance.game_theme.filter(|_| appearance.background.is_none()) {
            theme::backdrop(ctx, game, &mut self.backdrop);
        } else {
            self.backdrop = None;
        }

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
                // Taken out so that the list can draw the preview, which needs `self`.
                let mut finder = std::mem::take(&mut self.finder);
                let request = finder.show(ctx, appearance, |ui| self.preview_pane(ui));
                self.finder = finder;
                match request {
                    Some(Request::Open(paths)) => {
                        self.open(&paths);
                        ctx.request_repaint();
                    }
                    Some(Request::Add(paths)) => {
                        self.add(&paths);
                        ctx.request_repaint();
                    }
                    Some(Request::Preview(path)) => {
                        self.preview(&path);
                        ctx.request_repaint();
                    }
                    Some(Request::SendToBlender(paths)) => self.send_files_to_blender(ctx, &paths),
                    None => {}
                }
            }
            Tab::Settings => {
                let frame = theme::frame(ctx, egui::Frame::central_panel(&ctx.style()));
                egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
                    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                        if let Some(folder) = self.settings.show(ui, self.blender.is_some()) {
                            self.finder.use_folder(folder);
                        }
                    });
                });
            }
            Tab::Viewer => {
                let card = |ctx: &egui::Context| theme::frame(ctx, egui::Frame::side_top_panel(&ctx.style()));
                egui::TopBottomPanel::top("viewer_toolbar").frame(card(ctx)).show(ctx, |ui| self.toolbar(ui));
                material_panel(ctx, card(ctx), |ui| self.side_panel(ui));
                let frame = if modern { egui::Frame::new().fill(ctx.style().visuals.panel_fill).inner_margin(egui::Margin::same(4)) } else { egui::Frame::NONE };
                egui::CentralPanel::default().frame(frame).show(ctx, |ui| self.view(ui));
            }
        }

        self.remember_choices(ctx);
        titlebar::resize_edges(ctx);
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.session = self.current_session();
        self.session.save();
        if !self.settings.settings.persistent_cache {
            if let Some(pending) = self.blender.take() {
                let _ = pending.recv();
            }
            if let Err(e) = cache::clear() {
                console::warn(format!("Could not remove temporary cache: {e}"));
            }
        }
        let Some(gl) = gl else { return };
        for stage in [&self.scene, &self.beside] {
            if let Ok(mut renderer) = stage.renderer.lock() {
                renderer.destroy(gl);
            }
        }
    }
}

fn main() -> eframe::Result<()> {
    let session = Session::load();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(session.window_size())
            // The app draws its own title bar to match the theme; see titlebar.rs.
            .with_decorations(false)
            .with_min_inner_size([720.0, 420.0])
            // Taskbar. The .exe icon is set in build.rs.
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
                tab: Tab::from_key(&session.tab),
                window: session.window,
                session: session.clone(),
                finder: Finder::load(),
                settings: SettingsTab::load(),
                backdrop: None,
                scene: Stage::new(gl)?,
                beside: Stage::new(gl)?,
                current: 0,
                merge_skeletons: false,
                show_bone_names: false,
                options: Options::default(),
                console_open: false,
                blender: None,
                blender_status: None,
                preview_error: None,
                containers: Vec::new(),
                picker: None,
            };
            cache::configure(&app.settings.settings);
            app.finder.remember(&session.format, &session.hidden_folders);
            theme::install_fonts(&cc.egui_ctx);
            app.settings.settings.appearance.apply(&cc.egui_ctx);
            if let Some(folder) = app.settings.settings.default_folder.clone() {
                app.finder.use_folder(folder);
            }
            // A folder argument is scanned; files (also "Open with") are shown.
            let (folders, files): (Vec<PathBuf>, Vec<PathBuf>) = std::env::args_os().skip(1).map(PathBuf::from).partition(|p| p.is_dir());
            if let Some(folder) = folders.into_iter().next() {
                app.finder.scan(folder);
            }
            if !files.is_empty() {
                app.open(&files);
            }
            Ok(Box::new(app))
        }),
    )
}

#[cfg(test)]
#[test]
fn preview_outline_sample_if_provided() {
    let Ok(path) = std::env::var("RE_OUTLINE_SAMPLE") else { return };
    let part = Part::load(Path::new(&path)).unwrap();
    for name in ["m_body", "m_leg", "m_hand", "m_glove"] {
        let slot = part.slots.iter().find(|s| s.name == name).unwrap();
        assert_eq!(slot.visible, matches!(name, "m_body" | "m_leg"), "{name}");
        for map in [&slot.color_map, &slot.normal_map, &slot.packed_map] {
            let pixels = map.as_deref().and_then(cache::image).unwrap();
            assert!(pixels.width() > 0);
        }
        println!("{name} visible={} color={:?}", slot.visible, slot.color_map);
    }
}

#[cfg(test)]
#[test]
fn preview_re7_sample_if_provided() {
    let Ok(path) = std::env::var("RE7_PREVIEW_SAMPLE") else { return };
    let part = Part::load(Path::new(&path)).unwrap();
    let lod = &part.model.lods[0];
    let section = lod.sections.iter().filter(|s| part.slots[part.slot_index(&s.material)].visible)
        .max_by_key(|s| s.index_count).unwrap();
    if part.model.name == "em2050" {
        assert_eq!(section.material, "em2050_Skin_Blend");
        for variant in ["em2050_Skin_Evil", "em2050_Skin_Mia"] {
            assert!(!part.slots[part.slot_index(variant)].visible);
        }
        assert_ne!(part.slots[part.slot_index("em2050_Skin_Evil")].color_map,
            part.slots[part.slot_index("em2050_Skin_Mia")].color_map);
    }
    let slot = &part.slots[part.slot_index(&section.material)];
    assert!(slot.visible);
    for map in [&slot.color_map, &slot.normal_map, &slot.packed_map] {
        let image = map.as_deref().and_then(cache::image).unwrap();
        println!("{} {:?} {:?}", section.material, map, image.dimensions());
        assert!(image.width() > 0);
        if slot.name == "em2000_Body" || slot.name == "em2050_Skin_Blend" {
            assert_eq!(image.dimensions(), (2048, 2048));
        }
    }
}

#[cfg(test)]
#[test]
fn preview_sf6_sample_if_provided() {
    let Ok(path) = std::env::var("SF6_PREVIEW_SAMPLE") else { return };
    let part = Part::load(Path::new(&path)).unwrap();
    assert!(!part.slots.is_empty());
    for slot in &part.slots {
        let orm = slot.packed_map.as_deref().and_then(cache::image).expect(&slot.name);
        let normal = slot.normal_map.as_deref().and_then(cache::image).expect(&slot.name);
        assert_eq!(normal.dimensions(), orm.dimensions());
        let samples = orm.pixels().step_by(101);
        let mut total = [0u64; 3];
        let mut count = 0;
        for pixel in samples {
            for c in 0..3 { total[c] += pixel[c] as u64; }
            count += 1;
        }
        let mean = total.map(|v| v / count);
        println!("ORM {} {mean:?}", slot.name);
        if slot.name == "esf_Body00" {
            assert!(mean[0] > 240 && mean[2] < 10);
        }
    }
}

#[cfg(test)]
#[test]
fn material_panel_tracks_the_divider_after_release() {
    for modern in [false, true] {
        let ctx = egui::Context::default();
        theme::set(&ctx, modern);
        let mut texture = Some(PathBuf::from("very_long_material_name_".repeat(12) + ".png"));
        let mut frame = |x: f32, press: Option<bool>| {
            let pos = egui::pos2(x, 250.0);
            let mut events = vec![egui::Event::PointerMoved(pos)];
            if let Some(pressed) = press {
                events.push(egui::Event::PointerButton {
                    pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
                });
            }
            let mut width = 0.0;
            let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                let card = theme::frame(ctx, egui::Frame::side_top_panel(&ctx.style()));
                material_panel(ctx, card, |ui| {
                    texture_picker(ui, "Packed map", &mut texture, None);
                    ui.set_min_width(350.0); // Simulate a wide expanded control.
                });
                width = ctx.available_rect().left();
            });
            width
        };
        let mut edge = frame(0.0, None);
        for target in [160.0, 410.0, 120.0] {
            frame(edge, None);
            frame(edge, Some(true));
            let dragged = frame(target, None);
            frame(target, Some(false));
            edge = frame(target, None);
            assert!((dragged - target).abs() < 1.0 && (edge - target).abs() < 1.0,
                "target {target}, dragged {dragged}, released {edge}");
        }
    }
}

#[cfg(test)]
#[test]
fn minimized_and_transient_viewports_do_not_run_layout() {
    let normal = egui::vec2(1600.0, 900.0);
    assert!(layout_ready(false, normal));
    assert!(!layout_ready(true, normal));
    for size in [egui::Vec2::ZERO, egui::vec2(160.0, 900.0),
        egui::vec2(1600.0, 40.0), egui::vec2(f32::NAN, 900.0)] {
        assert!(!layout_ready(false, size));
    }
    assert!(layout_ready(false, normal));
    assert!(layout_ready(false, egui::vec2(720.0, 420.0)));
}
