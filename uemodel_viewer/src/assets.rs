//! Finds the material JSON files and textures that belong to a model.

use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

pub const IMAGE_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "tga", "bmp", "webp"];

pub struct TextureRef {
    pub parameter: String,
    pub name: String,
    pub game_path: String,
    pub path: Option<PathBuf>,
}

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
        for folder in ["Material", "Materials"] {
            let base = dir.join(folder);
            if base.is_dir() {
                let candidate = base.join(relative);
                if candidate.is_dir() {
                    out.push(candidate);
                }
                if relative.as_os_str().is_empty() {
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
    let bases = [Some(material_dir), material_dir.parent(), Some(model_dir)];
    for base in bases.into_iter().flatten() {
        for folder in ["Texture", "Textures"] {
            let Ok(entries) = fs::read_dir(base.join(folder)) else { continue };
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
    }
    index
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

/// A material JSON, if it belongs to one of the `wanted` materials. FModel
/// property dumps carry a `Name`; the simpler `Textures`/`Parameters` layout
/// does not, so there the file name is the material name.
fn read_json(path: &Path, wanted: &[(&str, &str)]) -> Option<(String, Value)> {
    let raw = fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()?;
    let root = root_object(&v)?;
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

fn material(json: PathBuf, root: &Value, model_dir: &Path) -> Material {
    let on_disk = index_textures(json.parent().unwrap_or(model_dir), model_dir);
    let mut entries: Vec<(&str, &str, &str)> = Vec::new(); // parameter, object name, object path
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
    let textures = entries
        .into_iter()
        .map(|(parameter, object_name, object_path)| texture_ref(parameter, object_name, object_path, model_dir, &on_disk))
        .collect();
    Material { json, textures }
}

/// Materials for the `wanted` (name, Unreal path) pairs, keyed by lowercase name.
pub fn find_materials(model: &Path, wanted: &[(&str, &str)]) -> HashMap<String, Material> {
    let mut out = HashMap::new();
    let model_dir = model.parent().unwrap_or(Path::new(""));
    // The exact location recorded in the mesh comes first.
    for &(_, game_path) in wanted {
        let Some(path) = find_by_game_path(model_dir, game_path, &["json"]) else { continue };
        if let Some((key, root)) = read_json(&path, wanted) {
            out.entry(key).or_insert_with(|| material(path, &root, model_dir));
        }
    }
    // Then the Material(s) folders around the model.
    // JSON files may sit directly in them or one folder down, one per material.
    let mut dirs = discover_material_dirs(model);
    let subdirs: Vec<PathBuf> = dirs.iter().flat_map(|d| subdirectories(d)).collect();
    dirs.extend(subdirs);
    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for path in entries.flatten().map(|e| e.path()) {
            if !path.extension().is_some_and(|x| x.eq_ignore_ascii_case("json")) {
                continue;
            }
            if let Some((key, root)) = read_json(&path, wanted) {
                out.entry(key).or_insert_with(|| material(path, &root, model_dir));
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
    TextureRef { parameter: parameter.to_owned(), name: name.to_owned(), game_path: object_path.to_owned(), path }
}

/// Best guess for the colour and normal maps. The user can override both.
pub fn guess_maps(textures: &[TextureRef]) -> (Option<PathBuf>, Option<PathBuf>) {
    let best = |score: fn(&str, &str) -> u32| {
        textures
            .iter()
            .filter_map(|t| {
                let path = t.path.as_ref()?;
                let score = score(&t.parameter.to_lowercase(), &t.name.to_lowercase());
                (score > 0).then_some((score, path))
            })
            // First entry wins on a tie.
            .rev()
            .max_by_key(|(score, _)| *score)
            .map(|(_, path)| path.clone())
    };
    let color = best(|parameter, name| {
        // The texture's suffix is more reliable than the parameter: some
        // materials plug an ID map into a parameter called "Diffuse".
        let not_color = ["_id", "_n", "_p", "_m", "_orm", "_mask", "_normal"].iter().any(|s| name.ends_with(s));
        if not_color || ["normal", "mask", "rough", "metal", "specular", "orm"].iter().any(|w| parameter.contains(w)) {
            0
        } else if ["basecolor", "base color", "base_color", "albedo"].iter().any(|w| parameter.contains(w)) {
            4
        } else if ["_c", "_d", "_bc", "_basecolor"].iter().any(|s| name.ends_with(s)) {
            3
        } else if parameter.contains("diffuse") {
            2
        } else {
            u32::from(parameter.contains("color"))
        }
    });
    let normal = best(|parameter, name| {
        if name.ends_with("_n") || name.ends_with("_normal") {
            2 + u32::from(parameter.contains("normal"))
        } else {
            u32::from(parameter.contains("normal"))
        }
    });
    (color, normal)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let (color, normal) = guess_maps(&found["mi_body"].textures);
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
            let (color, normal) = guess_maps(&found["mi_parta"].textures);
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
        println!("guess: {:?}", guess_maps(&textures));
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
            let (color, _) = guess_maps(&found["mi_object"].textures);
            assert_eq!(color.unwrap().file_name().unwrap(), "T_A_C.png");
            fs::remove_file(json_dir.join(file)).unwrap();
        }
        fs::remove_dir_all(root).unwrap();
    }
}
