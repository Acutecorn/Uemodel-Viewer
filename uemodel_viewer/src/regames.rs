//! RE Engine games for the Files tab.
//!
//! Every RE Engine game gives its meshes a different number: `ch05_1000_Body.mesh.2101050001`
//! is Village, `.mesh.221108797` is RE4. So the games the Files tab looks for are a list the
//! user can extend, each one a name and the number it puts after `.mesh.`.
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
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReGame {
    pub name: String,
    /// The number after `.mesh.`.
    pub mesh: u32,
}

impl ReGame {
    fn new(name: &str, mesh: u32) -> Self {
        Self { name: name.to_owned(), mesh }
    }
}

/// What is remembered about RE Engine games between runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReSettings {
    /// Off at first, so the list is not flooded the first time the app starts.
    pub show_in_files: bool,
    pub games: Vec<ReGame>,
}

impl Default for ReSettings {
    fn default() -> Self {
        Self { show_in_files: false, games: default_games() }
    }
}

/// The games whose mesh numbers are known from real files and the community lists.
pub fn default_games() -> Vec<ReGame> {
    vec![
        ReGame::new("RE2", 1_808_312_334),
        ReGame::new("RE3", 1_902_042_334),
        ReGame::new("DMC5", 1_808_282_334),
        ReGame::new("RE8", 2_101_050_001),
        ReGame::new("RE4", 221_108_797),
        ReGame::new("RE9", 250_925_211),
    ]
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

/// The number typed by the user, or taken from a file name such as `x.mesh.221108797`.
pub fn parse_number(text: &str) -> Option<u32> {
    let text = text.trim();
    match parse_mesh_name(text) {
        Some((_, number)) => Some(number),
        None => text.parse().ok(),
    }
}

/// The name shown in the list: `body.mesh.RE8` instead of `body.mesh.2101050001`.
pub fn display_name(stem: &str, game: &str) -> String {
    format!("{stem}.mesh.{game}")
}

/// Whether a mesh is a character (and not a prop, weapon, stage or item).
pub fn is_character(path: &Path, stem: &str) -> bool {
    let path = path.to_string_lossy().replace('\\', "/").to_lowercase();
    ["/character/ch/", "/character/player/", "/character/bow/"].iter().any(|folder| path.contains(folder))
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

/// Why `game` cannot be added to `games`, if it cannot.
pub fn check_new(games: &[ReGame], name: &str, number: &str) -> Result<ReGame, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Type a name for the game.".to_owned());
    }
    let mesh = parse_number(number).ok_or_else(|| "The mesh number is the digits after .mesh., for example 221108797.".to_owned())?;
    if let Some(existing) = games.iter().find(|g| g.mesh == mesh) {
        return Err(format!("{} already uses .mesh.{mesh}.", existing.name));
    }
    if games.iter().any(|g| g.name.eq_ignore_ascii_case(name)) {
        return Err(format!("There is already a game called {name}."));
    }
    Ok(ReGame { name: name.to_owned(), mesh })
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
        assert_eq!(parse_mesh_name("a.mesh.99999999999"), None);
    }

    #[test]
    fn numbers_may_be_pasted_as_a_file_name() {
        assert_eq!(parse_number(" 221108797 "), Some(221_108_797));
        assert_eq!(parse_number("cha000_00.mesh.221108797"), Some(221_108_797));
        assert_eq!(parse_number(".mesh.221108797"), None);
        assert_eq!(parse_number("abc"), None);
    }

    #[test]
    fn characters_follow_the_community_lists() {
        let yes = [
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
    fn new_games_are_checked() {
        let games = default_games();
        assert!(check_new(&games, "", "5").is_err());
        assert!(check_new(&games, "X", "nope").is_err());
        assert!(check_new(&games, "Another RE4", "221108797").unwrap_err().contains("RE4"));
        assert!(check_new(&games, "re4", "5").is_err());
        assert_eq!(check_new(&games, " SF6 ", "x.mesh.230110883").unwrap(), ReGame::new("SF6", 230_110_883));
    }

    #[test]
    fn names_show_the_game() {
        assert_eq!(display_name("body", "RE8"), "body.mesh.RE8");
    }

    #[test]
    fn off_by_default_with_games_listed() {
        let settings: ReSettings = serde_json::from_str("{}").unwrap();
        assert!(!settings.show_in_files);
        assert_eq!(settings.games, default_games());
    }
}
