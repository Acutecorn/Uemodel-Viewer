//! Installs the "UEModel Viewer Bridge" add-on into a Blender version.
//!
//! The add-on script is built into the app, so it always matches this build.
//! Blender keeps add-ons per version, in `<config>/<version>/scripts/addons`.
//! Blender has to be restarted (or the add-on switched off and on) after an
//! install, and the add-on ticked in Edit > Preferences > Add-ons.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// The add-on that ships with this build.
pub const BUNDLED: &str = include_str!("../../blender/uemodel_viewer_bridge.py");
const FILE_NAME: &str = "uemodel_viewer_bridge.py";
/// The add-on's `bl_info` asks for Blender 4.2.
const OLDEST_SUPPORTED: (u32, u32) = (4, 2);

/// One Blender version found on this computer.
#[derive(Clone, Debug, PartialEq)]
pub struct BlenderInstall {
    /// For example "4.5".
    pub name: String,
    pub version: (u32, u32),
    pub addons_dir: PathBuf,
    pub bridge: Bridge,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Bridge {
    NotInstalled,
    /// Installed; the version is `None` when the file has no readable `bl_info`.
    Installed(Option<String>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    NotInstalled,
    UpToDate,
    /// The installed copy is older (or unreadable), so installing updates it.
    Outdated,
    /// The installed copy is newer than the one in this app.
    Newer,
}

impl BlenderInstall {
    pub fn supported(&self) -> bool {
        self.version >= OLDEST_SUPPORTED
    }

    pub fn state(&self) -> State {
        match &self.bridge {
            Bridge::NotInstalled => State::NotInstalled,
            Bridge::Installed(None) => State::Outdated,
            Bridge::Installed(Some(installed)) => {
                match (parse_numbers(installed), parse_numbers(&bundled_version())) {
                    (Some(a), Some(b)) if a == b => State::UpToDate,
                    (Some(a), Some(b)) if a > b => State::Newer,
                    _ => State::Outdated,
                }
            }
        }
    }
}

/// The version in the add-on built into this app, such as "1.7.0".
pub fn bundled_version() -> String {
    parse_bridge_version(BUNDLED).unwrap_or_else(|| "unknown".to_owned())
}

/// Reads `"version": (1, 7, 0)` out of the `bl_info` dictionary.
pub fn parse_bridge_version(source: &str) -> Option<String> {
    let info = &source[source.find("bl_info")?..];
    let rest = &info[info.find("\"version\"")? + "\"version\"".len()..];
    let open = rest.find('(')?;
    let close = open + rest[open..].find(')')?;
    let numbers: Vec<&str> = rest[open + 1..close].split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
    if numbers.is_empty() || !numbers.iter().all(|n| n.parse::<u32>().is_ok()) {
        return None;
    }
    Some(numbers.join("."))
}

fn parse_numbers(version: &str) -> Option<Vec<u32>> {
    version.split('.').map(|n| n.parse().ok()).collect()
}

/// Where Blender keeps its per-version folders.
pub fn config_root() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(windows) {
        var("APPDATA").map(|p| p.join("Blender Foundation").join("Blender"))
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|p| p.join("Library").join("Application Support").join("Blender"))
    } else {
        var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|p| p.join(".config"))).map(|p| p.join("blender"))
    }
}

/// "4.5" -> (4, 5). Anything that is not `major.minor` is not a Blender version folder.
fn parse_folder(name: &str) -> Option<(u32, u32)> {
    let (major, minor) = name.split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// Every Blender version folder under `root`, newest first.
pub fn detect(root: &Path) -> Vec<BlenderInstall> {
    let Ok(entries) = fs::read_dir(root) else { return Vec::new() };
    let mut found: Vec<BlenderInstall> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let version = parse_folder(&name)?;
            let addons_dir = e.path().join("scripts").join("addons");
            let bridge = match fs::read_to_string(addons_dir.join(FILE_NAME)) {
                Ok(text) => Bridge::Installed(parse_bridge_version(&text)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Bridge::NotInstalled,
                Err(_) => Bridge::Installed(None),
            };
            Some(BlenderInstall { name, version, addons_dir, bridge })
        })
        .collect();
    found.sort_by(|a, b| b.version.cmp(&a.version));
    found
}

pub fn detect_default() -> Vec<BlenderInstall> {
    config_root().map(|root| detect(&root)).unwrap_or_default()
}

/// Writes the add-on into `addons_dir`, replacing an older copy. Returns the file written.
pub fn install(addons_dir: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(addons_dir)?;
    let target = addons_dir.join(FILE_NAME);
    fs::write(&target, BUNDLED)?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("uemodel_blender_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reads_the_bundled_version() {
        let version = bundled_version();
        assert!(parse_numbers(&version).is_some(), "got {version}");
    }

    #[test]
    fn parses_bl_info_versions() {
        assert_eq!(parse_bridge_version("bl_info = {\n \"version\": (1, 7, 0),\n}"), Some("1.7.0".into()));
        assert_eq!(parse_bridge_version("bl_info = {\"version\": (2, 0)}"), Some("2.0".into()));
        assert_eq!(parse_bridge_version("no info here"), None);
        assert_eq!(parse_bridge_version("bl_info = {\"version\": (a, b)}"), None);
    }

    #[test]
    fn only_version_folders_are_listed_newest_first() {
        let root = scratch("detect");
        for dir in ["4.2", "5.3", "4.5", "cache", "4.x"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        fs::write(root.join("3.6"), "a file, not a folder").unwrap();
        let names: Vec<_> = detect(&root).into_iter().map(|i| i.name).collect();
        assert_eq!(names, ["5.3", "4.5", "4.2"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn install_then_detect() {
        let root = scratch("install");
        fs::create_dir_all(root.join("4.5")).unwrap();
        let before = &detect(&root)[0];
        assert_eq!(before.state(), State::NotInstalled);

        install(&before.addons_dir).unwrap();
        let after = &detect(&root)[0];
        assert_eq!(after.bridge, Bridge::Installed(Some(bundled_version())));
        assert_eq!(after.state(), State::UpToDate);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn older_and_newer_copies_are_told_apart() {
        let root = scratch("compare");
        let addons = root.join("4.5").join("scripts").join("addons");
        fs::create_dir_all(&addons).unwrap();
        fs::write(addons.join(FILE_NAME), "bl_info = {\"version\": (0, 1, 0)}").unwrap();
        assert_eq!(detect(&root)[0].state(), State::Outdated);
        fs::write(addons.join(FILE_NAME), "bl_info = {\"version\": (99, 0, 0)}").unwrap();
        assert_eq!(detect(&root)[0].state(), State::Newer);
        fs::write(addons.join(FILE_NAME), "garbage").unwrap();
        assert_eq!(detect(&root)[0].bridge, Bridge::Installed(None));
        assert_eq!(detect(&root)[0].state(), State::Outdated);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn old_blenders_are_flagged() {
        let root = scratch("old");
        fs::create_dir_all(root.join("3.6")).unwrap();
        fs::create_dir_all(root.join("4.2")).unwrap();
        let found = detect(&root);
        assert!(found[0].supported() && !found[1].supported());
        fs::remove_dir_all(&root).unwrap();
    }
}
