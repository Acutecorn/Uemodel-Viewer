//! Reader for Wavefront `.obj` files.
//!
//! OBJ is right handed with Y up. The viewer works in Unreal space (Z up,
//! left handed), so positions become (x, z, y) and the winding is reversed.

use crate::uemodel::{finish_lod, Lod, Model, Section};
use anyhow::{bail, Result};
use std::collections::HashMap;

/// Resolve a 1-based (or negative, relative) OBJ index.
fn resolve(token: &str, count: usize) -> Option<usize> {
    if token.is_empty() {
        return None;
    }
    let n: i64 = token.parse().ok()?;
    let i = if n < 0 { count as i64 + n } else { n - 1 };
    (0..count as i64).contains(&i).then_some(i as usize)
}

pub fn parse(bytes: &[u8], name: &str) -> Result<Model> {
    let text = String::from_utf8_lossy(bytes);
    let (mut pos, mut nor, mut tex): (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[f32; 2]>) = Default::default();
    let mut lod = Lod { name: "LOD 0".into(), ..Default::default() };
    let mut cache: HashMap<(usize, Option<usize>, Option<usize>), u32> = HashMap::new();
    let mut have_normals = true;
    let mut have_uvs = true;
    let mut uvs: Vec<[f32; 2]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    // Triangles grouped by material, in file order.
    let mut groups: Vec<(String, Vec<u32>)> = vec![("(no material)".into(), Vec::new())];
    let mut current = 0usize;

    for line in text.lines() {
        let line = line.trim();
        let mut it = line.split_whitespace();
        let Some(tag) = it.next() else { continue };
        let rest: Vec<&str> = it.collect();
        let floats = |n: usize| -> Option<Vec<f32>> {
            let v: Vec<f32> = rest.iter().take(n).filter_map(|s| s.parse().ok()).collect();
            (v.len() == n).then_some(v)
        };
        match tag {
            "v" => match floats(3) {
                Some(v) => pos.push([v[0], v[1], v[2]]),
                None => bail!("bad vertex line: {line}"),
            },
            "vn" => nor.push(floats(3).map_or([0.0, 1.0, 0.0], |v| [v[0], v[1], v[2]])),
            "vt" => tex.push(floats(2).map_or([0.0; 2], |v| [v[0], v[1]])),
            "usemtl" => {
                let material = rest.join(" ");
                current = match groups.iter().position(|g| g.0 == material) {
                    Some(i) => i,
                    None => {
                        groups.push((material, Vec::new()));
                        groups.len() - 1
                    }
                };
            }
            "f" => {
                let mut corners = Vec::new();
                for token in &rest {
                    let mut parts = token.split('/');
                    let v = parts.next().and_then(|t| resolve(t, pos.len()));
                    let t = parts.next().and_then(|t| resolve(t, tex.len()));
                    let n = parts.next().and_then(|t| resolve(t, nor.len()));
                    let Some(v) = v else { bail!("face refers to a missing vertex: {line}") };
                    let index = *cache.entry((v, t, n)).or_insert_with(|| {
                        let p = pos[v];
                        lod.positions.push([p[0], p[2], p[1]]);
                        match t {
                            Some(t) => uvs.push(tex[t]),
                            None => {
                                have_uvs = false;
                                uvs.push([0.0; 2]);
                            }
                        }
                        match n {
                            Some(n) => normals.push([nor[n][0], nor[n][2], nor[n][1]]),
                            None => {
                                have_normals = false;
                                normals.push([0.0, 0.0, 1.0]);
                            }
                        }
                        (lod.positions.len() - 1) as u32
                    });
                    corners.push(index);
                }
                // Fan triangulation; the reflection above flips the winding.
                for k in 1..corners.len().saturating_sub(1) {
                    groups[current].1.extend([corners[0], corners[k + 1], corners[k]]);
                }
            }
            _ => {}
        }
    }

    for (material, indices) in groups {
        if indices.is_empty() {
            continue;
        }
        lod.sections.push(Section { material, material_path: String::new(), first_index: lod.indices.len(), index_count: indices.len() });
        lod.indices.extend(indices);
    }
    if lod.indices.is_empty() {
        bail!("the OBJ file has no faces");
    }
    if have_normals {
        lod.normals = normals;
    }
    if have_uvs {
        lod.uvs.push(uvs);
    }
    finish_lod(&mut lod)?;
    Ok(Model { name: name.to_owned(), format: "OBJ".into(), lods: vec![lod], bones: Vec::new() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quad_with_materials() {
        let src = "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nusemtl Skin\nf 1/1 2/2 3/3 4/4\n";
        let m = parse(src.as_bytes(), "q").unwrap();
        let lod = &m.lods[0];
        assert_eq!(lod.positions.len(), 4);
        assert_eq!(lod.indices.len(), 6);
        assert_eq!(lod.sections[0].material, "Skin");
        assert_eq!(lod.uvs[0].len(), 4);
        assert_eq!(lod.normals.len(), 4);
    }

    #[test]
    fn negative_indices_and_no_faces() {
        let src = "v 0 0 0\nv 1 0 0\nv 0 1 0\nf -3 -2 -1\n";
        assert_eq!(parse(src.as_bytes(), "t").unwrap().lods[0].indices.len(), 3);
        assert!(parse(b"v 0 0 0\n", "t").is_err());
    }
}
