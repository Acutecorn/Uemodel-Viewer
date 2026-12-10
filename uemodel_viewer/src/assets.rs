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

/// Materials whose JSON `Name` matches one of `names`, keyed by lowercase name.
pub fn find_materials(model: &Path, names: &[&str]) -> HashMap<String, Material> {
    let mut out = HashMap::new();
    let model_dir = model.parent().unwrap_or(Path::new(""));
    for dir in discover_material_dirs(model) {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        let textures_on_disk = index_textures(&dir, model_dir);
        for path in entries.flatten().map(|e| e.path()) {
            if !path.extension().is_some_and(|x| x.eq_ignore_ascii_case("json")) {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&path) else { continue };
            let Ok(v) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) else { continue };
            let Some(root) = root_object(&v) else { continue };
            let Some(name) = root.get("Name").and_then(Value::as_str) else { continue };
            let key = name.to_lowercase();
            if out.contains_key(&key) || !names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
                continue;
            }
            let textures = root
                .pointer("/Properties/TextureParameterValues")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|t| texture_ref(t, &textures_on_disk))
                .collect();
            out.insert(key, Material { json: path, textures });
        }
    }
    out
}

fn texture_ref(entry: &Value, on_disk: &HashMap<String, PathBuf>) -> Option<TextureRef> {
    let parameter = entry.pointer("/ParameterInfo/Name").and_then(Value::as_str).unwrap_or("Texture");
    let value = entry.get("ParameterValue").filter(|v| !v.is_null())?;
    let object_name = value.get("ObjectName").and_then(Value::as_str).unwrap_or("");
    let object_path = value.get("ObjectPath").and_then(Value::as_str).unwrap_or("");

    // "/Game/Dir/T_Name.0" and "Texture2D'T_Name'" both mean T_Name.
    let from_path = object_path.rsplit('/').next().unwrap_or("").split('.').next().unwrap_or("");
    let from_name = object_name.split('\'').nth(1).unwrap_or(object_name);
    let path = [from_path, from_name].iter().find_map(|c| on_disk.get(&c.to_lowercase()).cloned());
    let name = if from_path.is_empty() { from_name } else { from_path };
    Some(TextureRef { parameter: parameter.to_owned(), name: name.to_owned(), path })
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
        if ["normal", "mask", "rough", "metal", "specular", "orm"].iter().any(|w| parameter.contains(w)) {
            0
        } else if ["diffuse", "basecolor", "base color", "base_color", "albedo"].iter().any(|w| parameter.contains(w)) {
            3
        } else if name.ends_with("_d") || name.ends_with("_bc") || name.ends_with("_basecolor") {
            2
        } else if parameter.contains("color") {
            1
        } else {
            0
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

        let found = find_materials(&model_dir.join("a.uemodel"), &["mi_body"]);
        let (color, normal) = guess_maps(&found["mi_body"].textures);
        assert_eq!(color.unwrap().file_name().unwrap(), "T_Body_D.png");
        assert_eq!(normal.unwrap().file_name().unwrap(), "T_Body_N.png");
        fs::remove_dir_all(root).unwrap();
    }
}
