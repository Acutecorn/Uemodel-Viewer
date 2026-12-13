//! Renaming bones so that Blender can mirror movements: `Bip001-L-Hand`
//! becomes `Hand.L`, and `Bip001-R-Hand` becomes `Hand.R`.

use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BoneNaming {
    pub enabled: bool,
    pub left_prefix: String,
    pub right_prefix: String,
    /// Also make the left and right bones mirror images, so that the Y and Z
    /// rotations mirror too. Needs `enabled`.
    pub align_axes: bool,
}

impl Default for BoneNaming {
    fn default() -> Self {
        Self { enabled: false, left_prefix: "Bip001-L-".to_owned(), right_prefix: "Bip001-R-".to_owned(), align_axes: false }
    }
}

impl BoneNaming {
    /// The new name of a bone, or `None` if it keeps its own.
    pub fn rename(&self, name: &str) -> Option<String> {
        let side = |prefix: &str, suffix: &str| {
            // An empty prefix would rename every bone.
            let rest = name.strip_prefix(prefix).filter(|_| !prefix.is_empty())?;
            (!rest.is_empty()).then(|| format!("{rest}{suffix}"))
        };
        side(&self.left_prefix, ".L").or_else(|| side(&self.right_prefix, ".R"))
    }

    /// What the bone is called once renaming is on.
    pub fn shown<'a>(&self, name: &'a str) -> std::borrow::Cow<'a, str> {
        match self.enabled.then(|| self.rename(name)).flatten() {
            Some(new) => new.into(),
            None => name.into(),
        }
    }

    pub fn count<'a>(&self, names: impl Iterator<Item = &'a str>) -> usize {
        names.filter(|n| self.rename(n).is_some()).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_blender_script() {
        let naming = BoneNaming::default();
        assert_eq!(naming.rename("Bip001-L-Hand").as_deref(), Some("Hand.L"));
        assert_eq!(naming.rename("Bip001-R-UpperArm").as_deref(), Some("UpperArm.R"));
        assert_eq!(naming.rename("Bip001-Spine"), None);
        assert_eq!(naming.rename("Bip001-L-"), None);
        assert_eq!(naming.rename("Hand-Bip001-L-"), None);
        let empty = BoneNaming { left_prefix: String::new(), ..Default::default() };
        assert_eq!(empty.rename("Anything"), None);
        assert_eq!(naming.shown("Bip001-L-Hand"), "Bip001-L-Hand");
    }
}
