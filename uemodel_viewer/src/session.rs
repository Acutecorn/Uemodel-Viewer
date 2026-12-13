//! What the app remembers about how it was left: the format and folder
//! filters, the window size and the tab that was open.

use serde::{Deserialize, Serialize};
use std::fs;

const FILE: &str = "session.json";
/// A window smaller than this, or off the scale, is not restored.
const MIN_SIZE: [f32; 2] = [640.0, 420.0];
const MAX_SIZE: [f32; 2] = [8000.0, 5000.0];
pub const DEFAULT_SIZE: [f32; 2] = [1200.0, 800.0];

#[derive(Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub format: String,
    pub hidden_folders: Vec<String>,
    pub tab: String,
    pub window: Option<[f32; 2]>,
}

impl Session {
    pub fn load() -> Self {
        let Some(path) = crate::settings::data_dir().map(|d| d.join(FILE)) else { return Self::default() };
        let text = fs::read_to_string(path).unwrap_or_default();
        serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(dir) = crate::settings::data_dir() else { return };
        if fs::create_dir_all(&dir).is_err() {
            return;
        }
        if let Ok(text) = serde_json::to_string_pretty(self) {
            // Not worth bothering anyone over: the choices are just not kept.
            let _ = fs::write(dir.join(FILE), text);
        }
    }

    /// The saved window size, or the default if it is missing or odd.
    pub fn window_size(&self) -> [f32; 2] {
        match self.window {
            Some([w, h]) if w.is_finite() && h.is_finite() => [w.clamp(MIN_SIZE[0], MAX_SIZE[0]), h.clamp(MIN_SIZE[1], MAX_SIZE[1])],
            _ => DEFAULT_SIZE,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_window_sizes_are_brought_back() {
        let odd = |window| Session { window, ..Default::default() }.window_size();
        assert_eq!(odd(None), DEFAULT_SIZE);
        assert_eq!(odd(Some([f32::NAN, 5.0])), DEFAULT_SIZE);
        assert_eq!(odd(Some([10.0, 10.0])), MIN_SIZE);
        assert_eq!(odd(Some([1e9, 900.0])), [MAX_SIZE[0], 900.0]);
        assert_eq!(odd(Some([1000.0, 700.0])), [1000.0, 700.0]);
    }

    #[test]
    fn missing_fields_use_defaults() {
        let session: Session = serde_json::from_str(r#"{"tab":"viewer"}"#).unwrap();
        assert_eq!(session.tab, "viewer");
        assert!(session.hidden_folders.is_empty());
    }
}
