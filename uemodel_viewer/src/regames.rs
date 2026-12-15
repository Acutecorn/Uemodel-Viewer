//! RE Engine meshes for the Files tab.
//!
//! Every RE Engine game gives its meshes a different number: `ch05_1000_Body.mesh.2101050001`
//! is Village, `.mesh.221108797` is RE4. The extractions of different games are not kept in one
//! folder, so the user lists the folders to look in, and the game of each mesh is read from that
//! number.
//!
//! Games have a lot of meshes that are not characters (stages, props, weapons, items). The
//! character rules follow how the community file lists (residentevilmodding.boards.net,
//! "Ultimate file list" threads) describe each game's folders:
//! - RE2, RE3 and DMC5 name characters `pl####` (player and story) and `em####` (enemies, NPCs);
//!   weapons are `wp####` and set pieces `sm##_###`.
//! - RE4 remake, Village and RE9 keep characters under `character/ch/` (`ch/cha0/cha000` for Leon in
//!   RE4, `ch/ch01/0000` for Ethan in Village, `ch/ch02/0250` in RE9).
//! - RE:Verse uses `Character/Player/` and `Character/BOW/`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// What is remembered about RE Engine meshes between runs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReSettings {
    /// Off at first, so the list is not flooded the first time the app starts.
    pub show_in_files: bool,
    /// Where the extracted RE Engine files are, one folder per game or one for all.
    pub folders: Vec<PathBuf>,
}

/// The games whose mesh numbers are known from real files and the community lists.
const KNOWN: [(&str, u32); 8] = [
    ("MHRise", 2_109_148_288),
    ("RE7", 32),
    ("RE2", 1_808_312_334),
    ("RE3", 1_902_042_334),
    ("DMC5", 1_808_282_334),
    ("RE8", 2_101_050_001),
    ("RE4", 221_108_797),
    ("RE9", 250_925_211),
];

pub fn known_game(number: u32) -> Option<&'static str> {
    KNOWN.iter().find(|(_, n)| *n == number).map(|(name, _)| *name)
}

/// The game a mesh number belongs to, as shown in the game menu.
pub fn game_label(number: u32) -> String {
    known_game(number).map_or_else(|| "Unknown".to_owned(), str::to_owned)
}

/// `body.mesh.2101050001` -> (`body`, 2101050001). `None` for anything else.
pub fn parse_mesh_name(file_name: &str) -> Option<(&str, u32)> {
    let lower = file_name.to_ascii_lowercase();
    let at = lower.rfind(".mesh.").filter(|&at| at > 0)?;
    let number = &lower[at + ".mesh.".len()..];
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((&file_name[..at], number.parse().ok()?))
}

/// The name shown in the list: `body.mesh.RE8` instead of `body.mesh.2101050001`.
/// A number that belongs to no known game stays as it is.
pub fn display_name(stem: &str, number: u32) -> String {
    match known_game(number) {
        Some(game) => format!("{stem}.mesh.{game}"),
        None => format!("{stem}.mesh.{number}"),
    }
}

/// Whether a mesh is a character (and not a prop, weapon, stage or item).
pub fn is_character(path: &Path, stem: &str) -> bool {
    let path = path.to_string_lossy().replace('\\', "/").to_lowercase();
    ["/character/ch/", "/character/player/", "/character/bow/", "/player/mod/f/", "/player/mod/m/"].iter().any(|folder| path.contains(folder))
        || character_stem(&stem.to_lowercase())
}

/// `pl2000`, `em0000_00`, `ch05_1000`, `cha000_00`: a prefix and then a number.
fn character_stem(stem: &str) -> bool {
    let b = stem.as_bytes();
    if b.len() < 3 {
        return false;
    }
    match &b[..2] {
        b"pl" | b"em" => b[2].is_ascii_digit(),
        b"ch" => b[2].is_ascii_digit() || (b[2].is_ascii_alphabetic() && b.get(3).is_some_and(u8::is_ascii_digit)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_mesh_names() {
        assert_eq!(parse_mesh_name("ch05_1000_Body.mesh.2101050001"), Some(("ch05_1000_Body", 2_101_050_001)));
        assert_eq!(parse_mesh_name("PL2000.MESH.1902042334"), Some(("PL2000", 1_902_042_334)));
        assert_eq!(parse_mesh_name("a.mesh"), None);
        assert_eq!(parse_mesh_name("a.mesh.x64"), None);
        assert_eq!(parse_mesh_name("a.mdf2.10"), None);
        assert_eq!(parse_mesh_name(".mesh.221108797"), None);
        assert_eq!(parse_mesh_name("a.mesh.99999999999"), None);
    }

    #[test]
    fn characters_follow_the_community_lists() {
        let yes = [
            "natives/stm/player/mod/f/pl377/f_leg377.mesh.2109148288",
            "natives/STM/_Chainsaw/Character/ch/cha0/cha000/00/cha000_00.mesh.221108797",
            "natives/stm/character/ch/ch01/0000/0001/ch01_0000_0001.mesh.2101050001",
            "natives/x64/sectionroot/character/player/pl1000/pl1004/pl1004.mesh.1808312334",
            "natives/STM/escape/character/enemy/em0000/body00/em0000.mesh.1902042334",
            "C:\\x\\Character\\Player\\Claire\\model_00.mesh.1",
            "somewhere/else/pl2000.mesh.1902042334",
            "somewhere/else/ch0252_10_00_face.mesh.250925211",
        ];
        let no = [
            "natives/STM/_Chainsaw/Character/wp/wp58/wp5826/wp5826.mesh.221108797",
            "natives/STM/_Chainsaw/environment/sm/sm7x/sm74/sm74_506.mesh.221108797",
            "natives/x64/sectionroot/character/accessory/ac0010.mesh.1808312334",
            "somewhere/wp0000.mesh.1902042334",
            "somewhere/sm46_001_es.mesh.1902042334",
        ];
        for path in yes.iter().chain(&no) {
            let file = path.rsplit(['/', '\\']).next().unwrap();
            let stem = parse_mesh_name(file).unwrap().0;
            assert_eq!(is_character(Path::new(path), stem), yes.contains(path), "{path}");
        }
    }

    #[test]
    fn games_are_read_from_the_number() {
        assert_eq!(game_label(2_101_050_001), "RE8");
        assert_eq!(game_label(2_109_148_288), "MHRise");
        assert_eq!(game_label(5), "Unknown");
        assert_eq!(display_name("body", 2_101_050_001), "body.mesh.RE8");
        assert_eq!(display_name("body", 5), "body.mesh.5");
    }

    #[test]
    fn off_by_default_and_old_settings_are_ignored() {
        let settings: ReSettings = serde_json::from_str(r#"{"games": [{"name": "X", "mesh": 1}]}"#).unwrap();
        assert!(!settings.show_in_files);
        assert!(settings.folders.is_empty());
    }
}
