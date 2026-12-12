//! Favorites and tags, kept per file in `library.json` next to the settings.

use crate::console;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Mark {
    pub favorite: bool,
    pub tags: Vec<String>,
}

#[derive(Default)]
pub struct Library {
    file: Option<PathBuf>,
    marks: BTreeMap<String, Mark>,
}

/// How a file is named in the library. Both kinds of slash mean the same.
pub fn key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Tags as typed: separated by commas, without repeats.
pub fn parse_tags(text: &str) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for tag in text.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        if !tags.iter().any(|t| t.to_lowercase() == tag.to_lowercase()) {
            tags.push(tag.to_owned());
        }
    }
    tags
}

fn read(file: &Path) -> Result<BTreeMap<String, Mark>, String> {
    match fs::read_to_string(file) {
        Ok(text) => serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e.to_string()),
    }
}

impl Library {
    pub fn load(file: Option<PathBuf>) -> Self {
        let mut library = Self { file, marks: BTreeMap::new() };
        library.reload();
        library
    }

    fn reload(&mut self) -> bool {
        let Some(file) = &self.file else { return true };
        match read(file) {
            Ok(marks) => {
                self.marks = marks;
                true
            }
            Err(e) => {
                console::error(format!("Could not read {}: {e}. Favorites and tags are not being saved.", file.display()));
                false
            }
        }
    }

    pub fn get(&self, key: &str) -> Option<&Mark> {
        self.marks.get(key)
    }

    pub fn all_tags(&self) -> BTreeSet<String> {
        self.marks.values().flat_map(|m| m.tags.iter().cloned()).collect()
    }

    /// Change one file's mark and save. The file is read again first, so that
    /// another open copy of the app does not lose its changes.
    pub fn update(&mut self, key: &str, change: impl FnOnce(&mut Mark)) {
        // A file that cannot be read is left alone rather than overwritten.
        let readable = self.reload();
        let mark = self.marks.entry(key.to_owned()).or_default();
        change(mark);
        if !mark.favorite && mark.tags.is_empty() {
            self.marks.remove(key);
        }
        if readable {
            if let Err(e) = self.save() {
                console::error(format!("Could not save favorites and tags: {e:#}"));
            }
        }
    }

    fn save(&self) -> anyhow::Result<()> {
        let Some(file) = &self.file else { return Ok(()) };
        if let Some(dir) = file.parent() {
            fs::create_dir_all(dir)?;
        }
        // Written aside first, so a crash cannot leave half a file.
        let partial = file.with_extension("json.new");
        fs::write(&partial, serde_json::to_string_pretty(&self.marks)?)?;
        fs::rename(partial, file)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_survive_a_restart_and_empty_ones_are_dropped() {
        let dir = std::env::temp_dir().join(format!("uemodel_library_{}", std::process::id()));
        let file = dir.join("library.json");
        let mut first = Library::load(Some(file.clone()));
        let mut second = Library::load(Some(file.clone()));
        first.update("a", |m| m.favorite = true);
        second.update("b", |m| m.tags = parse_tags(" boss, Boss,, npc "));
        let loaded = Library::load(Some(file.clone()));
        assert!(loaded.get("a").unwrap().favorite);
        assert_eq!(loaded.get("b").unwrap().tags, ["boss", "npc"]);
        first.update("a", |m| m.favorite = false);
        assert!(Library::load(Some(file.clone())).get("a").is_none());

        fs::write(&file, "not json").unwrap();
        first.update("c", |m| m.favorite = true);
        assert_eq!(fs::read_to_string(&file).unwrap(), "not json");
        fs::remove_dir_all(dir).unwrap();
    }
}
