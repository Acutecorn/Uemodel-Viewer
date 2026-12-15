//! The few choices that are remembered between runs.

use crate::appearance::Appearance;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
};

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub persistent_cache: bool,
    pub disk_models: bool,
    pub disk_textures: bool,
    /// Folder the Files tab lists when the app starts.
    pub default_folder: Option<PathBuf>,
    pub appearance: Appearance,
    pub bones: crate::bonenames::BoneNaming,
    pub re_engine: crate::regames::ReSettings,
}

/// `%APPDATA%` on Windows, `~/.config` elsewhere.
fn config_dir() -> Option<PathBuf> {
    env::var_os("APPDATA")
        .or_else(|| env::var_os("XDG_CONFIG_HOME"))
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| Path::new(&home).join(".config")))
}

/// Where this app keeps its own files.
pub fn data_dir() -> Option<PathBuf> {
    Some(config_dir()?.join("UEModelPreviewer"))
}

fn settings_file() -> Option<PathBuf> {
    Some(data_dir()?.join("settings.json"))
}

fn read_json<T: for<'a> Deserialize<'a>>(path: &Path) -> Option<T> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

impl Settings {
    /// A missing or unreadable file gives the defaults.
    pub fn load() -> Self {
        settings_file().and_then(|p| read_json(&p)).unwrap_or_default()
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let path = settings_file().ok_or_else(|| anyhow::anyhow!("no folder to keep settings in"))?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }
}

/// Where FModel is set to export models, read from its own settings.
pub fn fmodel_export_folder() -> Option<PathBuf> {
    let settings: Value = read_json(&config_dir()?.join("FModel").join("AppSettings.json"))?;
    export_folder(&settings).into_iter().find(|p| p.is_dir())
}

/// The model folder, then the general output folder as a fallback.
fn export_folder(settings: &Value) -> Vec<PathBuf> {
    let text = |key| settings.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(PathBuf::from);
    let output = text("OutputDirectory").map(|p| p.join("Exports"));
    text("ModelDirectory").into_iter().chain(output).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_fmodel_folders() {
        let settings = serde_json::json!({"ModelDirectory": "D:/Models", "OutputDirectory": "D:/Output"});
        assert_eq!(export_folder(&settings), [PathBuf::from("D:/Models"), Path::new("D:/Output").join("Exports")]);
        assert!(export_folder(&serde_json::json!({"ModelDirectory": ""})).is_empty());
    }
}
