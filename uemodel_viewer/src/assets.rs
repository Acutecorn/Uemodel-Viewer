//! Finds the material files (FModel `.json`, or UE Viewer `.props.txt` and
//! `.mat`) and textures that belong to a model.

use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

pub const IMAGE_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "tga", "bmp", "webp"];
/// In order of preference: `.mat` only lists UE Viewer's guesses.
const MATERIAL_EXTENSIONS: [&str; 3] = ["json", "props.txt", "mat"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum R2Mask {
    /// Red controls a base-color modification blend.
    Body,
    /// NPC and weapon masters: red unused, alpha emission.
    RgbEmission,
    /// Conservative game-scoped fallback: only verified common PBR channels.
    Surface,
}

#[derive(Clone)]
pub struct TextureRef {
    pub pixels: Option<std::sync::Arc<image::RgbaImage>>,
    /// R2Client material family, or the game-scoped surface fallback.
    pub character_mask: Option<R2Mask>,
    pub parameter: String,
    pub name: String,
    pub game_path: String,
    pub path: Option<PathBuf>,
}

#[derive(Clone)]
pub struct Material {
    pub json: PathBuf,
    pub textures: Vec<TextureRef>,
}

fn root_object(v: &Value) -> Option<&Value> {
    match v.as_array() {
        Some(a) => a.first(),
        None => Some(v),
    }
}

fn discover_material_dirs(model: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Some(model_dir) = model.parent() else { return out };
    for dir in model_dir.ancestors() {
        let relative = model_dir.strip_prefix(dir).unwrap_or(Path::new(""));
        for folder in ["Material", "Materials", "Mat"] {
            let base = dir.join(folder);
            if base.is_dir() {
                let candidate = base.join(relative);
                let has_candidate = candidate.is_dir();
                if has_candidate {
                    out.push(candidate);
                }
                // Also `X/Materials` for a model in `X/Meshes`.
                if relative.as_os_str().is_empty() || (!has_candidate && Some(dir) == model_dir.parent()) {
                    out.push(base);
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn subdirectories(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()
}

/// Image files by lowercase file stem, from the `Texture(s)` folders next to
/// the material JSON, one level above it, and next to the model.
fn index_textures(material_dir: &Path, model_dir: &Path) -> HashMap<String, PathBuf> {
    let mut index = HashMap::new();
    let bases = [Some(material_dir), material_dir.parent(), material_dir.parent().and_then(Path::parent), Some(model_dir)];
    for base in bases.into_iter().flatten() {
        for folder in ["Texture", "Textures"] {
            index_folder(&base.join(folder), &mut index);
        }
    }
    index
}

fn index_folder(dir: &Path, index: &mut HashMap<String, PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for path in entries.flatten().map(|e| e.path()) {
        let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("").to_lowercase();
        if !IMAGE_EXTENSIONS.contains(&ext.as_str()) {
            continue;
        }
        if let Some(stem) = path.file_stem().and_then(|x| x.to_str()) {
            index.entry(stem.to_lowercase()).or_insert_with(|| path.clone());
        }
    }
}

/// Where an Unreal path such as `/Game/A/B/Name.Name` was exported to, if
/// that folder tree (or the tail of it) exists above the model. The longest
/// matching tail wins, so same-named files in other folders are not mixed up.
fn find_by_game_path(model_dir: &Path, game_path: &str, extensions: &[&str]) -> Option<PathBuf> {
    let mut parts: Vec<&str> = game_path.split('/').filter(|p| !p.is_empty() && *p != "..").collect();
    let name = parts.pop()?.split('.').next()?;
    (0..parts.len()).find_map(|skip| {
        let tail: PathBuf = parts[skip..].iter().collect();
        model_dir.ancestors().find_map(|root| {
            let dir = root.join(&tail);
            extensions.iter().map(|ext| dir.join(format!("{name}.{ext}"))).find(|p| p.is_file())
        })
    })
}

/// A material file's root object. UE Viewer's text files are converted to the
/// layout of an FModel property dump.
fn read_root(path: &Path) -> Option<Value> {
    let raw = fs::read_to_string(path).ok()?;
    let raw = raw.trim_start_matches('\u{feff}');
    let file = path.file_name()?.to_str()?;
    if let Some(name) = file.strip_suffix(".props.txt") {
        Some(read_props(name, raw))
    } else if let Some(name) = file.strip_suffix(".mat") {
        // `Diffuse=T_Name`, one texture per line.
        let lines = raw.lines().filter_map(|l| l.trim().split_once('='));
        let textures = lines.map(|(parameter, texture)| texture_value(parameter, texture)).collect();
        Some(dump(name, textures, None))
    } else {
        let v: Value = serde_json::from_str(raw).ok()?;
        root_object(&v).cloned()
    }
}

fn read_props(name: &str, raw: &str) -> Value {
    let (mut textures, mut parameter, mut parent) = (Vec::new(), "Texture", None);
    // The path in `Texture2D'/Game/Dir/T_Name.T_Name'`.
    let quoted = |v: &str| v.split('\'').nth(1).map(str::to_owned);
    for line in raw.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("ParameterInfo = { Name=") {
            parameter = rest.trim_end_matches('}').trim();
        } else if let Some(value) = line.strip_prefix("ParameterValue = Texture2D") {
            textures.extend(quoted(value).map(|path| texture_value(parameter, &path)));
        } else if let Some(value) = line.strip_prefix("Parent = ") {
            parent = quoted(value);
        }
    }
    dump(name, textures, parent)
}

fn texture_value(parameter: &str, path: &str) -> Value {
    json!({"ParameterInfo": {"Name": parameter}, "ParameterValue": {"ObjectPath": path}})
}

fn dump(name: &str, textures: Vec<Value>, parent: Option<String>) -> Value {
    let parent = parent.map(|path| json!({"ObjectPath": path}));
    json!({"Name": name, "Properties": {"TextureParameterValues": textures, "Parent": parent}})
}

/// A material JSON, if it belongs to one of the `wanted` materials. FModel
/// property dumps carry a `Name`; the simpler `Textures`/`Parameters` layout
/// does not, so there the file name is the material name.
fn read_json(path: &Path, wanted: &[(&str, &str)]) -> Option<(String, Value)> {
    let root = &read_root(path)?;
    let name = match root.get("Name").and_then(Value::as_str) {
        Some(name) => name,
        None if root.get("Textures").is_some_and(Value::is_object) => path.file_stem()?.to_str()?,
        None => return None,
    };
    // In "/Game/Dir/Package.Material" the two names can differ.
    let package = |p: &str| p.rsplit('/').next().and_then(|f| f.split('.').next()).map(str::to_lowercase);
    let lower = name.to_lowercase();
    wanted
        .iter()
        .find(|(n, _)| n.to_lowercase() == lower)
        .or_else(|| wanted.iter().find(|(_, p)| package(p).as_ref() == Some(&lower)))
        .map(|(n, _)| (n.to_lowercase(), root.clone()))
}

/// The textures a material JSON lists, as (parameter, object name, object path).
fn texture_entries(root: &Value) -> Vec<(&str, &str, &str)> {
    let mut entries = Vec::new();
    if let Some(map) = root.get("Textures").and_then(Value::as_object) {
        entries.extend(map.iter().filter_map(|(parameter, value)| {
            // Either a path string, or an object like TextureParameterValues uses.
            let (object_name, object_path) = match value.as_str() {
                Some(path) => ("", path),
                None => (value.get("ObjectName").and_then(Value::as_str).unwrap_or(""), value.get("ObjectPath")?.as_str()?),
            };
            Some((parameter.as_str(), object_name, object_path))
        }));
    }
    let list = root.pointer("/Properties/TextureParameterValues").and_then(Value::as_array);
    for t in list.into_iter().flatten() {
        let Some(value) = t.get("ParameterValue").filter(|v| !v.is_null()) else { continue };
        let text = |key| value.get(key).and_then(Value::as_str).unwrap_or("");
        let parameter = t.pointer("/ParameterInfo/Name").and_then(Value::as_str).unwrap_or("Texture");
        entries.push((parameter, text("ObjectName"), text("ObjectPath")));
    }
    entries
}

fn parent_path(root: &Value) -> Option<&str> {
    let parent = root.pointer("/Properties/Parent").or_else(|| root.get("Parent"))?;
    parent.as_str().or_else(|| parent.get("ObjectPath").and_then(Value::as_str))
}

/// The file of the material this one is an instance of, if it was exported.
fn parent_json(child: &Path, root: &Value, model_dir: &Path) -> Option<(PathBuf, Value)> {
    let game_path = parent_path(root)?;
    let path = find_by_game_path(model_dir, game_path, &MATERIAL_EXTENSIONS).or_else(|| {
        let name = game_path.rsplit('/').next()?.split('.').next()?;
        MATERIAL_EXTENSIONS.iter().map(|ext| child.with_file_name(format!("{name}.{ext}"))).find(|p| p.is_file())
    })?;
    let root = read_root(&path)?;
    Some((path, root))
}

fn r2client_path(path: &str) -> bool {
    let path = path.replace('\\', "/").to_ascii_lowercase();
    let mut parts = path.split('/').filter(|p| !p.is_empty());
    while let Some(part) = parts.next() {
        if part == "r2client" && parts.clone().next() == Some("content") {
            return true;
        }
    }
    false
}

/// Classify shader families rather than individual material/texture names.
/// The shared G/B mapping was verified for opaque, masked, NPC, weapon and
/// representative skin masters. Only opt into red/alpha semantics where known.
fn r2_master_layout(parent: &str, game_is_r2: bool) -> Option<R2Mask> {
    if !game_is_r2 && !r2client_path(parent) {
        return None;
    }
    let path = parent.replace('\\', "/").to_ascii_lowercase();
    if !path.contains("/materials/character/") {
        return None;
    }
    let leaf = path.rsplit('/').next()?.split('.').next()?;
    // These variants were checked against the game's compiled master shaders.
    if leaf == "m_character_body_opaque" || leaf.starts_with("m_character_body_opaque_")
        || leaf == "m_character_body_masked" || leaf.starts_with("m_character_body_masked_")
    {
        Some(R2Mask::Body)
    } else if leaf.starts_with("m_character_npc_") || leaf.starts_with("m_character_weapon_") {
        Some(R2Mask::RgbEmission)
    } else if leaf.starts_with("m_character_skin") || leaf.starts_with("m_character_body_") || leaf == "m_character_body" {
        Some(R2Mask::Surface)
    } else {
        None
    }
}

fn material(json: PathBuf, root: &Value, model_dir: &Path) -> Material {
    let mut textures: Vec<TextureRef> = Vec::new();
    let mut current = Some((json.clone(), root.clone()));
    let mut character_master = None;
    let mut game_is_r2 = r2client_path(&json.to_string_lossy()) || r2client_path(&model_dir.to_string_lossy());
    // A material instance only lists what it changes; the rest comes from its
    // parents. The depth limit guards against a loop.
    for _ in 0..8 {
        let Some((path, root)) = current else { break };
        game_is_r2 |= root.get("Package").and_then(Value::as_str).is_some_and(r2client_path);
        game_is_r2 |= r2client_path(&path.to_string_lossy());
        let entries = texture_entries(&root);
        game_is_r2 |= entries.iter().any(|(_, _, object_path)| r2client_path(object_path));
        if let Some(parent) = parent_path(&root) {
            game_is_r2 |= r2client_path(parent);
            if character_master.is_none() {
                character_master = r2_master_layout(parent, game_is_r2);
            }
        }
        let material_dir = path.parent().unwrap_or(model_dir);
        let mut on_disk = index_textures(material_dir, model_dir);
        // UE Viewer exports textures beside the materials, not in `Texture(s)`.
        if path.extension().is_some_and(|x| !x.eq_ignore_ascii_case("json")) {
            index_folder(material_dir, &mut on_disk);
        }
        for (parameter, object_name, object_path) in entries {
            if !textures.iter().any(|t| t.parameter.eq_ignore_ascii_case(parameter)) {
                textures.push(texture_ref(parameter, object_name, object_path, model_dir, &on_disk));
            }
        }
        current = parent_json(&path, &root, model_dir);
    }
    // The referenced parent path is sufficient even when its file was not exported.
    // Older/simple FModel dumps may omit the parent, but still identify the game.
    if game_is_r2 {
        let layout = character_master.unwrap_or(R2Mask::Surface);
        for t in &mut textures {
            t.character_mask = Some(layout);
        }
    }
    Material { json, textures }
}

/// Materials for the `wanted` (name, Unreal path) pairs, keyed by lowercase name.
pub fn find_materials(model: &Path, wanted: &[(&str, &str)]) -> HashMap<String, Material> {
    let mut out = HashMap::new();
    let model_dir = model.parent().unwrap_or(Path::new(""));
    // The exact location recorded in the mesh comes first.
    for &(_, game_path) in wanted {
        let Some(path) = find_by_game_path(model_dir, game_path, &MATERIAL_EXTENSIONS) else { continue };
        if let Some((key, root)) = read_json(&path, wanted) {
            out.entry(key).or_insert_with(|| material(path, &root, model_dir));
        }
    }
    // Then the Material(s) folders around the model.
    // Material files may sit directly in them or one folder down, one per material.
    // A variant folder named in the model (`Lobby` for `SK_x_Lobby`) wins.
    let mut dirs = discover_material_dirs(model);
    let subdirs: Vec<PathBuf> = dirs.iter().flat_map(|d| subdirectories(d)).collect();
    let model_words = words(model.file_stem().and_then(|s| s.to_str()).unwrap_or(""));
    let is_variant = |d: &PathBuf| d.file_name().and_then(|n| n.to_str()).is_some_and(|n| model_words.contains(&n.to_lowercase()));
    let (mut ordered, others): (Vec<_>, Vec<_>) = subdirs.into_iter().partition(is_variant);
    ordered.append(&mut dirs);
    ordered.extend(others);
    let dirs = ordered;
    // Every folder is searched for one kind of file before the next kind.
    for extension in MATERIAL_EXTENSIONS {
        let suffix = format!(".{extension}");
        for dir in &dirs {
            let Ok(entries) = fs::read_dir(dir) else { continue };
            for path in entries.flatten().map(|e| e.path()) {
                if !path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.to_lowercase().ends_with(&suffix)) {
                    continue;
                }
                if let Some((key, root)) = read_json(&path, wanted) {
                    out.entry(key).or_insert_with(|| material(path, &root, model_dir));
                }
            }
        }
    }
    out
}

fn texture_ref(parameter: &str, object_name: &str, object_path: &str, model_dir: &Path, on_disk: &HashMap<String, PathBuf>) -> TextureRef {
    // "/Game/Dir/T_Name.0", "/Game/Dir/T_Name.T_Name" and "Texture2D'T_Name'" all mean T_Name.
    let from_path = object_path.rsplit('/').next().unwrap_or("").split('.').next().unwrap_or("");
    let from_name = object_name.split('\'').nth(1).unwrap_or(object_name);
    let path = find_by_game_path(model_dir, object_path, &IMAGE_EXTENSIONS)
        .or_else(|| [from_path, from_name].iter().find_map(|c| on_disk.get(&c.to_lowercase()).cloned()));
    let name = if from_path.is_empty() { from_name } else { from_path };
    TextureRef { pixels: None, character_mask: None, parameter: parameter.to_owned(), name: name.to_owned(), game_path: object_path.to_owned(), path }
}

/// Shared particle and gem textures, never a part's own colour or normal map.
fn is_vfx(t: &TextureRef) -> bool {
    t.game_path.to_lowercase().contains("/vfx/")
}

fn words(name: &str) -> Vec<String> {
    name.split('_').map(str::to_lowercase).collect()
}

/// Tiling surface detail and noise are never a part's main map.
fn is_detail(parameter: &str, name: &str) -> bool {
    ["detail", "noise"].iter().any(|w| parameter.contains(w) || name.contains(w))
}

const PACKED_SUFFIXES: [&str; 5] = ["_orm", "_mro", "_mra", "_rma", "_p"];

/// How likely a texture is to be the colour map. 0 means it is not one.
fn color_score(parameter: &str, name: &str) -> u32 {
    // The texture's suffix is more reliable than the parameter: some
    // materials plug an ID map into a parameter called "Diffuse".
    let ends = |list: &[&str]| list.iter().any(|s| name.ends_with(s));
    if is_detail(parameter, name)
        || ends(&["_id", "_n", "_nm", "_nrm", "_m", "_mask", "_normal"])
        || ends(&PACKED_SUFFIXES)
        || ["normal", "mask", "rough", "metal", "specular", "orm"].iter().any(|w| parameter.contains(w))
    {
        0
    } else if ["basecolor", "base color", "base_color", "albedo"].iter().any(|w| parameter.contains(w)) {
        4
    } else if ["bc", "bca", "alb"].contains(&parameter) || ends(&["_c", "_d", "_bc", "_cm", "_dif", "_diffuse", "_basecolor", "_albedo", "_alb"]) {
        3
    } else if parameter.contains("diffuse") || ["d", "co"].contains(&parameter) {
        2
    } else {
        u32::from(parameter == "c" || parameter.contains("color"))
    }
}

fn normal_score(parameter: &str, name: &str) -> u32 {
    if is_detail(parameter, name) {
        return 0;
    }
    let by_parameter = ["n", "nm"].contains(&parameter) || ["normal", "nrm"].iter().any(|w| parameter.contains(w));
    if ["_n", "_nm", "_nrm", "_normal"].iter().any(|s| name.ends_with(s)) {
        // The plain "Normal" slot wins over extra ones such as "MuscleNormal".
        2 + u32::from(by_parameter) + u32::from(parameter == "normal")
    } else {
        u32::from(by_parameter && !PACKED_SUFFIXES.iter().any(|s| name.ends_with(s)))
    }
}

/// How likely a texture is to pack occlusion, roughness or metallic.
fn packed_score(parameter: &str, name: &str) -> u32 {
    if is_detail(parameter, name) {
        0
    } else if PACKED_SUFFIXES.iter().any(|s| name.ends_with(s)) {
        3
    } else if parameter.contains("norm") || color_score(parameter, name) > 1 {
        // "normal" contains "orm".
        0
    } else if ["orm", "mro", "mra", "rma", "pack"].iter().any(|w| parameter.contains(w)) || ["arm", "mixarm", "p"].contains(&parameter) || parameter.starts_with("p (") {
        2
    } else {
        u32::from(parameter == "pm_specularmasks")
    }
}

/// Which channel (0 = R to 3 = A) of the packed map holds each value.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Channels {
    pub occlusion: Option<u8>,
    pub roughness: Option<u8>,
    pub metallic: Option<u8>,
    /// Subsurface scattering strength, for skin.
    pub scatter: Option<u8>,
    pub base_color_mask: Option<u8>,
    pub emission: Option<u8>,
    pub emission_tint: Option<[f32; 3]>,
}

/// The usual layout for a texture with this name. Where the layout is not
/// known, only roughness is read, from green.
pub fn channels_for(parameter: &str, name: &str) -> Channels {
    let (parameter, name) = (parameter.to_lowercase(), name.to_lowercase());
    let is = |kind: &str| name.ends_with(&format!("_{kind}")) || (!name.ends_with("_p") && parameter.split([' ', '_']).any(|w| w == kind));
    let layout = |occlusion, roughness, metallic| Channels { occlusion, roughness, metallic, ..Channels::default() };
    if parameter == "mixarm" {
        // Skin's "MixARM" is mid grey in blue, so that channel is not metallic.
        // It is bright on ears, nose and lips, like a scattering mask.
        Channels { scatter: Some(2), ..layout(Some(0), Some(1), None) }
    } else if is("orm") || parameter == "arm" {
        layout(Some(0), Some(1), Some(2))
    } else if is("mro") || is("mra") {
        layout(Some(2), Some(1), Some(0))
    } else if is("rma") {
        layout(Some(2), Some(0), Some(1))
    } else {
        layout(None, Some(1), None)
    }
}

/// The best scoring texture. Materials also list shared effect textures, so
/// between equals the one named like this material wins, then the first.
fn best<'a>(material: &str, textures: &'a [TextureRef], score: fn(&str, &str) -> u32) -> Option<(&'a TextureRef, &'a PathBuf)> {
    let material_words = words(material);
    textures
        .iter()
        .filter(|t| !is_vfx(t))
        .filter_map(|t| {
            let path = t.path.as_ref()?;
            let name = t.name.to_lowercase();
            let score = score(&t.parameter.to_lowercase(), &name);
            let shared = words(&name).iter().filter(|w| !["t", "mi"].contains(&w.as_str()) && material_words.contains(w)).count();
            (score > 0).then_some(((score, shared), (t, path)))
        })
        .rev()
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, found)| found)
}

/// Best guess for the colour and normal maps. The user can override both.
pub fn guess_maps(material: &str, textures: &[TextureRef]) -> (Option<PathBuf>, Option<PathBuf>) {
    let path = |score| best(material, textures, score).map(|(_, p)| p.clone());
    (path(color_score), path(normal_score))
}

/// Prefer the explicit Mask parameter. Old FModel dumps may also list the
/// asset by its filename: permit that only for R2Client and an exact _m suffix.
fn character_mask_layout(t: &TextureRef) -> Option<R2Mask> {
    let name = t.name.to_ascii_lowercase();
    let parameter = t.parameter.to_ascii_lowercase();
    let layout = t.character_mask.or_else(|| {
        r2client_path(&t.game_path).then_some(R2Mask::Surface)
    })?;
    if parameter == "mask" && (name.ends_with("_m") || layout != R2Mask::Surface) {
        return Some(layout);
    }
    if name.ends_with("_m") && (parameter == name || parameter == "texture") {
        return Some(layout);
    }
    None
}

pub fn channels_for_texture(t: &TextureRef) -> Channels {
    if let Some(layout) = character_mask_layout(t) {
        Channels {
            roughness: Some(1),
            metallic: Some(2),
            base_color_mask: (layout == R2Mask::Body).then_some(0),
            emission: (layout != R2Mask::Surface).then_some(3),
            ..Channels::default()
        }
    } else {
        channels_for(&t.parameter, &t.name)
    }
}

/// The emission multiplier is a material parameter, not a property of the mask.
/// Only use a value actually present in the exported material.
fn emission_tint(root: &Value) -> Option<[f32; 3]> {
    fn values<'a>(root: &'a Value, key: &str) -> Option<&'a Vec<Value>> {
        root.get("Properties")?.get(key)?.as_array()
    }
    let named = |v: &Value, name: &str| v.pointer("/ParameterInfo/Name").and_then(Value::as_str).is_some_and(|n| n.eq_ignore_ascii_case(name));
    let tint = values(root, "VectorParameterValues")?.iter().find(|v| named(v, "EmissiveTint"))?.get("ParameterValue")?;
    let intensity = values(root, "ScalarParameterValues").and_then(|v| v.iter().find(|v| named(v, "EmissiveIntensity")))
        .and_then(|v| v.get("ParameterValue")).and_then(Value::as_f64).unwrap_or(1.0);
    let component = |key| Some((tint.get(key)?.as_f64()? * intensity).max(0.0) as f32);
    Some([component("R")?, component("G")?, component("B")?])
}

impl Material {
    pub fn channels_for_path(&self, path: &Path) -> Option<Channels> {
        let mut matching = self.textures.iter().filter(|t| t.path.as_deref() == Some(path));
        let t = matching.clone().filter(|t| character_mask_layout(t).is_some())
            .max_by_key(|t| t.parameter.eq_ignore_ascii_case("Mask"))
            .or_else(|| matching.next())?;
        let mut channels = channels_for_texture(t);
        if channels.emission.is_some() {
            channels.emission_tint = read_root(&self.json).as_ref().and_then(emission_tint);
        }
        Some(channels)
    }
}

/// Best guess for the packed map and its channel layout.
pub fn guess_packed(material: &str, textures: &[TextureRef]) -> (Option<PathBuf>, Channels) {
    // Exact game-specific mask wins over inherited or auxiliary packed textures.
    if let Some(t) = textures.iter()
        .filter(|t| !is_vfx(t) && character_mask_layout(t).is_some() && t.path.is_some())
        .max_by_key(|t| t.parameter.eq_ignore_ascii_case("Mask"))
    {
        return (t.path.clone(), channels_for_texture(t));
    }
    match best(material, textures, packed_score) {
        Some((t, path)) => (Some(path.clone()), channels_for(&t.parameter, &t.name)),
        None => (None, Channels::default()),
    }
}

/// Glow shells and eye overlays only make sense with the game's shaders. Drawn
/// as solid surfaces they cover the model, so they start hidden.
pub fn is_effect_layer(name: &str, material: Option<&Material>) -> bool {
    let words = words(name);
    let has = |w: &str| words.iter().any(|x| x == w);
    let shell = has("rim") || has("outline") || words.iter().any(|w| w.contains("rimlight"));
    let eye = has("eye") || has("eyes");
    let Some(material) = material else { return shell };
    let colors: Vec<&TextureRef> = material
        .textures
        .iter()
        .filter(|t| color_score(&t.parameter.to_lowercase(), &t.name.to_lowercase()) > 0)
        .collect();
    // A black base colour with an opacity mask is a shadow overlay.
    let black_overlay = !colors.is_empty()
        && colors.iter().all(|t| t.name.to_lowercase().ends_with("_black"))
        && material.textures.iter().any(|t| t.parameter.to_lowercase().contains("opacity"));
    (colors.is_empty() && (shell || eye)) || black_overlay
}

/// Whether a missing file would have been a packed map.
pub fn is_packed(t: &TextureRef) -> bool {
    !is_vfx(t) && (character_mask_layout(t).is_some() || packed_score(&t.parameter.to_lowercase(), &t.name.to_lowercase()) > 0)
}

/// Whether a missing file would have been a colour or normal map.
pub fn is_color_or_normal(t: &TextureRef) -> (bool, bool) {
    let (parameter, name) = (t.parameter.to_lowercase(), t.name.to_lowercase());
    let usable = !is_vfx(t);
    (usable && color_score(&parameter, &name) > 0, usable && normal_score(&parameter, &name) > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ue_viewer_materials() {
        let root = std::env::temp_dir().join(format!("uemodel_props_{}", std::process::id()));
        let dir = root.join("Game/Body/Mat");
        fs::create_dir_all(&dir).unwrap();
        for t in ["T_Body_D", "T_Body_N", "T_Body_M", "T_body_muscle_N"] {
            fs::write(dir.join(format!("{t}.tga")), b"x").unwrap();
        }
        let entry = |p: &str, t: &str| format!("    ParameterInfo = {{ Name={p} }}\n    ParameterValue = Texture2D'/Game/Body/Mat/{t}.{t}'\n");
        let props = [("MuscleNormal", "T_body_muscle_N"), ("BaseColor", "T_Body_D"), ("MixARM", "T_Body_M"), ("Normal", "T_Body_N")];
        fs::write(dir.join("M_Body.props.txt"), props.map(|(p, t)| entry(p, t)).concat()).unwrap();
        // The `.props.txt` wins; a material without one falls back to its `.mat`.
        fs::write(dir.join("M_Body.mat"), "Normal=T_body_muscle_N\n").unwrap();
        fs::write(dir.join("M_Other.mat"), "Diffuse=T_Body_D\n").unwrap();

        let found = find_materials(&root.join("Game/Body/SK_Body.pskx"), &[("M_Body", ""), ("M_Other", "")]);
        let body = &found["m_body"].textures;
        let (color, normal) = guess_maps("M_Body", body);
        let (packed, channels) = guess_packed("M_Body", body);
        assert_eq!(color, Some(dir.join("T_Body_D.tga")));
        assert_eq!(normal, Some(dir.join("T_Body_N.tga")));
        assert_eq!(packed, Some(dir.join("T_Body_M.tga")));
        assert_eq!(channels, Channels { occlusion: Some(0), roughness: Some(1), metallic: None, scatter: Some(2), ..Channels::default() });
        assert_eq!(guess_maps("M_Other", &found["m_other"].textures).0, Some(dir.join("T_Body_D.tga")));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn finds_material_and_textures_for_a_model() {
        let root = std::env::temp_dir().join(format!("uemodel_assets_{}", std::process::id()));
        let model_dir = root.join("F/056");
        let material_dir = root.join("F/Material/056");
        fs::create_dir_all(&model_dir).unwrap();
        fs::create_dir_all(material_dir.join("Texture")).unwrap();
        fs::write(material_dir.join("Texture/T_Body_D.png"), b"x").unwrap();
        fs::write(material_dir.join("Texture/T_Body_N.png"), b"x").unwrap();
        let entry = |p: &str, t: &str| {
            format!(r#"{{"ParameterInfo":{{"Name":"{p}"}},"ParameterValue":{{"ObjectName":"Texture2D'{t}'","ObjectPath":"/Game/X/{t}.0"}}}}"#)
        };
        let json = format!(
            r#"[{{"Name":"MI_Body","Properties":{{"TextureParameterValues":[{},{}]}}}}]"#,
            entry("Normal", "T_Body_N"),
            entry("Diffuse", "T_Body_D")
        );
        fs::write(material_dir.join("MI_Body.json"), json).unwrap();

        let found = find_materials(&model_dir.join("a.uemodel"), &[("mi_body", "")]);
        let (color, normal) = guess_maps("MI_Body", &found["mi_body"].textures);
        assert_eq!(color.unwrap().file_name().unwrap(), "T_Body_D.png");
        assert_eq!(normal.unwrap().file_name().unwrap(), "T_Body_N.png");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reads_textures_layout_with_files_in_another_character_folder() {
        let root = std::env::temp_dir().join(format!("uemodel_layout_{}", std::process::id()));
        let model_dir = root.join("Characters/PC/MESH/016/011");
        let material_dir = root.join("Characters/PC/MESH/016/Material/011");
        let texture_dir = root.join("Characters/PC/MESH/004/Material/011/Texture");
        for dir in [&model_dir, &material_dir, &texture_dir] {
            fs::create_dir_all(dir).unwrap();
        }
        for suffix in ["C", "ID", "N", "P"] {
            fs::write(texture_dir.join(format!("T_{suffix}.png")), b"x").unwrap();
        }
        let tex = |s: &str| format!("/Game/Characters/PC/MESH/004/Material/011/Texture/T_{s}.T_{s}");
        let json = format!(
            r#"{{"Textures":{{"PM_Diffuse":"{}","Albedo Texture":"{}","PM_Normals":"{}","Pack Tex1":"{}"}},"Parameters":{{}}}}"#,
            tex("ID"), tex("C"), tex("N"), tex("P")
        );
        fs::write(material_dir.join("MI_PartA.json"), json).unwrap();

        // Found both by scanning and by the path recorded in the mesh.
        for game_path in ["", "/Game/Characters/PC/MESH/016/Material/011/MI_PartA.MI_PartA"] {
            let found = find_materials(&model_dir.join("a.uemodel"), &[("MI_PartA", game_path)]);
            let (color, normal) = guess_maps("MI_PartA", &found["mi_parta"].textures);
            assert_eq!(color.unwrap().file_name().unwrap(), "T_C.png");
            assert_eq!(normal.unwrap().file_name().unwrap(), "T_N.png");
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// `UEMODEL_JSON=path cargo test -- --nocapture` prints how a real JSON is read.
    #[test]
    fn reads_json_if_provided() {
        let Ok(path) = std::env::var("UEMODEL_JSON") else { return };
        let path = PathBuf::from(path);
        let stem = path.file_stem().unwrap().to_str().unwrap().to_owned();
        let stem = stem.split_once('-').map_or(stem.as_str(), |s| s.1);
        let v: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let found = material(path.clone(), &v, Path::new("/nonexistent"));
        println!("{stem}");
        let mut textures = found.textures;
        for t in &mut textures {
            println!("  {} -> {}", t.parameter, t.name);
            t.path = Some(PathBuf::from(&t.name));
        }
        println!("guess: {:?}", guess_maps(stem, &textures));
    }

    #[test]
    fn reads_object_entries_from_a_subfolder() {
        let root = std::env::temp_dir().join(format!("uemodel_objects_{}", std::process::id()));
        let model_dir = root.join("F/027");
        let json_dir = root.join("F/Material/027/MI_Package");
        let texture_dir = root.join("F/Material/027/Texture");
        for dir in [&model_dir, &json_dir, &texture_dir] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(texture_dir.join("T_A_C.png"), b"x").unwrap();
        let json = r#"{"Textures":{"C":{"ObjectName":"Texture2D'T_A_C'","ObjectPath":"/Game/F/Material/027/Texture/T_A_C.0"}}}"#;
        let game_path = "/Game/F/Material/027/MI_Package.MI_Object";

        // The file may carry either name.
        for file in ["MI_Object.json", "MI_Package.json"] {
            fs::write(json_dir.join(file), json).unwrap();
            let found = find_materials(&model_dir.join("a.uemodel"), &[("MI_Object", game_path)]);
            let (color, _) = guess_maps("MI_Object", &found["mi_object"].textures);
            assert_eq!(color.unwrap().file_name().unwrap(), "T_A_C.png");
            fs::remove_file(json_dir.join(file)).unwrap();
        }
        fs::remove_dir_all(root).unwrap();
    }

    fn texture(parameter: &str, name: &str) -> TextureRef {
        TextureRef { pixels: None, character_mask: None, parameter: parameter.into(), name: name.into(), game_path: String::new(), path: Some(name.into()) }
    }

    #[test]
    fn prefers_the_texture_named_like_the_material() {
        let textures = [
            texture("BaseNormal", "T_Diamond_98_001_N"),
            texture("DiaColorTex", "T_Aurora_36_001_D"),
            texture("NormalMap", "T_1053001_Equip_04_N"),
            texture("DiffuseTex", "T_1053001_Equip_04_D"),
        ];
        let (color, normal) = guess_maps("MI_1053001_Equip_05", &textures);
        assert_eq!(color.unwrap(), PathBuf::from("T_1053001_Equip_04_D"));
        assert_eq!(normal.unwrap(), PathBuf::from("T_1053001_Equip_04_N"));
    }

    #[test]
    fn never_picks_vfx_textures() {
        let mut gem = texture("BaseNormal", "T_Diamond_N");
        gem.game_path = "/Game/X/VFX/Textures/T_Diamond_N.0".into();
        assert_eq!(guess_maps("MI_Eyes", &[gem]), (None, None));
    }

    #[test]
    fn hides_only_effect_layers() {
        let material = |textures| Material { json: PathBuf::new(), textures };
        let reflection = material(vec![texture("FakeReflection", "T_Common_EpicQuad")]);
        let iris = material(vec![texture("IrisBaseColor", "T_Eyes_D")]);
        let shadow = material(vec![texture("BaseColor", "T_Common_Black"), texture("OpacityMask", "T_Shadow")]);
        assert!(is_effect_layer("MI_1_Rim_HeroList", Some(&material(vec![]))));
        assert!(is_effect_layer("MI_1_Eyes_02", Some(&reflection)));
        assert!(is_effect_layer("MI_1_Eyes_03", Some(&shadow)));
        assert!(!is_effect_layer("MI_1_Eyes_01", Some(&iris)));
        assert!(!is_effect_layer("MI_1_Trim", Some(&material(vec![]))));
        assert!(!is_effect_layer("MI_1_Eyes_01", None));
    }

    #[test]
    fn recognises_short_names_and_skips_detail_maps() {
        for (parameter, name) in [("BC", "T_A_B"), ("ALB", "T_A"), ("D", "T_A_Dif")] {
            assert!(guess_maps("MI_A", &[texture(parameter, name)]).0.is_some(), "{parameter} {name}");
        }
        for (parameter, name) in [("N", "T_A_NRM"), ("NM", "T_A_x"), ("Bump", "T_A_NM")] {
            assert!(guess_maps("MI_A", &[texture(parameter, name)]).1.is_some(), "{parameter} {name}");
        }
        assert_eq!(guess_maps("MI_A", &[texture("DetailNormal", "T_Skin_Detail_N")]), (None, None));
        assert_eq!(guess_packed("MI_A", &[texture("Normal", "T_A_N")]).0, None);
    }

    #[test]
    fn finds_packed_maps_and_their_channels() {
        let orm = Channels { occlusion: Some(0), roughness: Some(1), metallic: Some(2), ..Channels::default() };
        let rough_only = Channels { occlusion: None, roughness: Some(1), metallic: None, ..Channels::default() };
        let found = guess_packed("MI_A", &[texture("BaseColor", "T_A_D"), texture("ORM", "T_A_ORM")]);
        assert_eq!(found, (Some("T_A_ORM".into()), orm));
        // FModel files a `_P` map under several names.
        let textures = [texture("PM_Normals", "T_A_N"), texture("P (NoneVT)", "T_Body_P"), texture("T_Body_P", "T_Body_P")];
        assert_eq!(guess_packed("MI_A", &textures), (Some("T_Body_P".into()), rough_only));
    }

    #[test]
    fn r2client_character_masks_are_game_scoped_not_character_scoped() {
        let body = Channels { roughness: Some(1), metallic: Some(2), base_color_mask: Some(0), emission: Some(3), ..Channels::default() };
        let npc = Channels { roughness: Some(1), metallic: Some(2), emission: Some(3), ..Channels::default() };
        let surface = Channels { roughness: Some(1), metallic: Some(2), ..Channels::default() };
        for (family, expected) in [
            ("m_character_body_opaque", body),
            ("m_character_body_opaque_lod3", body),
            ("m_character_body_masked", body),
            ("m_character_npc_opaque", npc),
            ("m_character_npc_masked", npc),
            ("m_character_weapon_opaque", npc),
            ("m_character_skin_opaque_lod3", surface),
        ] {
            let parent = format!("R2Client/Content/materials/character/{family}.0");
            let mut mask = texture("Mask", "t_any_character_m");
            mask.character_mask = r2_master_layout(&parent, false);
            let maps = [texture("MaskTexture1", "t_white"), texture("EmiFlowMask", "t_other_mask"), mask.clone()];
            assert_eq!(guess_packed("mi_any_character", &maps), (mask.path.clone(), expected));
            mask.path = None;
            assert!(is_packed(&mask));
        }

        let mut mask = texture("Mask", "t_other_m");
        assert!(!is_packed(&mask)); // no game identity
        mask.game_path = "R2Client/Content/characters/other/t_other_m.0".into();
        assert_eq!(channels_for_texture(&mask), surface); // old dump, no parent
        mask.parameter = mask.name.clone();
        assert_eq!(channels_for_texture(&mask), surface); // filename-only dump
        mask.parameter = "MaskTexture1".into();
        assert!(!is_packed(&mask));
        mask.parameter = "EmiFlowMask".into();
        assert!(!is_packed(&mask));
        assert_eq!(r2_master_layout("/Game/materials/character/m_character_npc_opaque.0", false), None);
        assert_eq!(r2_master_layout("/Game/materials/character/m_character_npc_opaque.0", true), Some(R2Mask::RgbEmission));
    }

    #[test]
    fn known_master_identifies_another_character_mask() {
        let root = std::env::temp_dir().join(format!("uemodel_r2mask_{}", std::process::id()));
        let dir = root.join("Materials");
        fs::create_dir_all(dir.join("Textures")).unwrap();
        fs::write(dir.join("Textures/t_other_m.png"), b"x").unwrap();
        let value = json!({"Name": "MI_Other", "Properties": {
            "Parent": {"ObjectPath": "R2Client/Content/materials/character/m_character_body_opaque.0"},
            "TextureParameterValues": [{"ParameterInfo": {"Name": "Mask"}, "ParameterValue": {"ObjectPath": "/Game/Character/t_other_m.0"}}]
        }});
        fs::write(dir.join("MI_Other.json"), value.to_string()).unwrap();
        let found = find_materials(&root.join("a.uemodel"), &[("MI_Other", "")]);
        let (map, channels) = guess_packed("MI_Other", &found["mi_other"].textures);
        assert_eq!(map, Some(dir.join("Textures/t_other_m.png")));
        assert_eq!(channels.base_color_mask, Some(0));
        assert_eq!(channels.emission, Some(3));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn r2client_npc_and_old_texture_exports_resolve_without_character_names() {
        let root = std::env::temp_dir().join(format!("uemodel_r2npc_{}", std::process::id()));
        let dir = root.join("R2Client/Content/characters/npc/example");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("t_example_m.png"), b"x").unwrap();
        let mask = "R2Client/Content/characters/npc/example/t_example_m.0";
        let npc = json!({"Name": "MI_Example", "Properties": {
            "Parent": {"ObjectPath": "R2Client/Content/materials/character/m_character_npc_opaque.0"},
            "TextureParameterValues": [{"ParameterInfo": {"Name": "Mask"}, "ParameterValue": {"ObjectPath": mask}}]
        }});
        let old = json!({"Textures": {"t_example_m": mask}});
        fs::write(dir.join("MI_Example.json"), npc.to_string()).unwrap();
        fs::write(dir.join("MI_Old.json"), old.to_string()).unwrap();
        let wanted = [("MI_Example", "R2Client/Content/characters/npc/example/MI_Example.0"),
                      ("MI_Old", "R2Client/Content/characters/npc/example/MI_Old.0")];
        let found = find_materials(&dir.join("a.uemodel"), &wanted);
        let (map, channels) = guess_packed("MI_Example", &found["mi_example"].textures);
        assert_eq!(map, Some(dir.join("t_example_m.png")));
        assert_eq!(channels, Channels { roughness: Some(1), metallic: Some(2), emission: Some(3), ..Channels::default() });
        let (map, channels) = guess_packed("MI_Old", &found["mi_old"].textures);
        assert_eq!(map, Some(dir.join("t_example_m.png")));
        assert_eq!(channels, Channels { roughness: Some(1), metallic: Some(2), ..Channels::default() });
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn character_emission_uses_rgb_and_scalar_not_vector_alpha() {
        let root = json!({"Properties": {
            "VectorParameterValues": [{"ParameterInfo": {"Name": "EmissiveTint"}, "ParameterValue": {"R": 0.25, "G": 0.5, "B": 0.0, "A": 5.0}}],
            "ScalarParameterValues": [{"ParameterInfo": {"Name": "EmissiveIntensity"}, "ParameterValue": 2.0}]
        }});
        assert_eq!(emission_tint(&root), Some([0.5, 1.0, 0.0]));
        assert_eq!(emission_tint(&json!({})), None);
    }

    #[test]
    fn inherits_textures_from_the_parent_material() {
        let root = std::env::temp_dir().join(format!("uemodel_parent_{}", std::process::id()));
        let dir = root.join("F/Materials");
        fs::create_dir_all(&dir).unwrap();
        let entry = |p: &str, t: &str| format!(r#"{{"ParameterInfo":{{"Name":"{p}"}},"ParameterValue":{{"ObjectName":"Texture2D'{t}'","ObjectPath":"/Game/X/{t}.0"}}}}"#);
        let child = format!(
            r#"[{{"Name":"MI_Child","Properties":{{"Parent":{{"ObjectPath":"/Game/Elsewhere/MI_Base.0"}},"TextureParameterValues":[{}]}}}}]"#,
            entry("BaseColor", "T_Child_D")
        );
        let parent = format!(
            r#"[{{"Name":"MI_Base","Properties":{{"TextureParameterValues":[{},{}]}}}}]"#,
            entry("BaseColor", "T_Base_D"),
            entry("ORM", "T_Base_ORM")
        );
        fs::write(dir.join("MI_Child.json"), child).unwrap();
        fs::write(dir.join("MI_Base.json"), parent).unwrap();
        let found = find_materials(&root.join("F/a.uemodel"), &[("MI_Child", "")]);
        let names: Vec<&str> = found["mi_child"].textures.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["T_Child_D", "T_Base_ORM"]);
        fs::remove_dir_all(root).unwrap();
    }
}
