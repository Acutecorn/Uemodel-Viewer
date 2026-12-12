//! Whether the parts of a model can share one skeleton.

use crate::uemodel::Bone;
use std::collections::HashMap;

pub struct Merged {
    /// Bones in the combined skeleton.
    pub bones: usize,
    /// How many of them more than one part has.
    pub shared: usize,
    /// Shared bones that are not in the same place in every part.
    pub moved: usize,
}

struct Seen<'a> {
    parent: Option<&'a str>,
    bone: &'a Bone,
    parts: usize,
    moved: bool,
}

fn same_place(a: &Bone, b: &Bone) -> bool {
    let near = a.position.iter().zip(&b.position).all(|(a, b)| (a - b).abs() < 0.1);
    // q and -q are the same rotation.
    let dot: f32 = a.rotation.iter().zip(&b.rotation).map(|(a, b)| a * b).sum();
    near && dot.abs() > 0.999
}

/// Bones are matched by name, as Blender matches vertex groups. Parts may have
/// bones of their own, but a shared bone must hang from the same parent.
pub fn merge(parts: &[(&str, &[Bone])]) -> Result<Merged, String> {
    let mut seen: HashMap<&str, Seen> = HashMap::new();
    for (index, &(part, bones)) in parts.iter().enumerate() {
        if bones.is_empty() {
            return Err(format!("{part} has no skeleton."));
        }
        let mut common = 0;
        for bone in bones {
            let parent = usize::try_from(bone.parent).ok().and_then(|p| bones.get(p)).map(|p| p.name.as_str());
            match seen.get_mut(bone.name.as_str()) {
                Some(known) => {
                    if known.parent != parent {
                        let name = |p: Option<&str>| p.unwrap_or("nothing").to_owned();
                        return Err(format!(
                            "{part}: bone \"{}\" hangs from {}, but from {} in an earlier part.",
                            bone.name,
                            name(parent),
                            name(known.parent)
                        ));
                    }
                    known.parts += 1;
                    known.moved |= !same_place(known.bone, bone);
                    common += 1;
                }
                None => {
                    seen.insert(&bone.name, Seen { parent, bone, parts: 1, moved: false });
                }
            }
        }
        // A lone "Root" in common does not make two skeletons alike.
        if index > 0 && common < bones.len().min(2) {
            return Err(format!("{part} shares almost no bones with the parts before it."));
        }
    }
    Ok(Merged {
        bones: seen.len(),
        shared: seen.values().filter(|s| s.parts > 1).count(),
        moved: seen.values().filter(|s| s.moved).count(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bones(list: &[(&str, i32)]) -> Vec<Bone> {
        list.iter()
            .map(|&(name, parent)| Bone { name: name.into(), parent, position: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] })
            .collect()
    }

    #[test]
    fn parts_may_add_bones_but_not_move_shared_ones_to_another_parent() {
        let body = bones(&[("root", -1), ("spine", 0), ("arm", 1)]);
        let mut hair = bones(&[("root", -1), ("spine", 0), ("braid", 1)]);
        let merged = merge(&[("body", &body), ("hair", &hair)]).unwrap();
        assert_eq!((merged.bones, merged.shared, merged.moved), (4, 2, 0));

        hair[1].position = [0.0, 0.0, 5.0];
        assert_eq!(merge(&[("body", &body), ("hair", &hair)]).unwrap().moved, 1);

        let other = bones(&[("root", -1), ("arm", 0)]);
        assert!(merge(&[("body", &body), ("other", &other)]).is_err());
        let unrelated = bones(&[("root", -1), ("wheel", 0)]);
        assert!(merge(&[("body", &body), ("car", &unrelated)]).is_err());
        assert!(merge(&[("body", &body), ("rock", &[])]).is_err());
    }
}
