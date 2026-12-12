//! Reader for ActorX `.psk` / `.pskx` meshes, as exported by FModel and UModel.
//!
//! ActorX is right handed with Z up. Everything is converted to Unreal's
//! coordinates (Y mirrored) so the viewer treats it like a `.uemodel`.

use crate::uemodel::{finish_lod, Bone, Lod, Model, Section};
use anyhow::{ensure, Context, Result};
use glam::Quat;
use std::collections::HashMap;

struct Chunk<'a> {
    size: usize,
    count: usize,
    data: &'a [u8],
}

impl<'a> Chunk<'a> {
    /// The records, after checking each is at least `needed` bytes long.
    fn records(&self, needed: usize) -> Result<impl Iterator<Item = &'a [u8]>> {
        ensure!(self.count == 0 || self.size >= needed, "record size {} is too small", self.size);
        Ok(self.data.chunks_exact(self.size.max(1)).take(self.count))
    }
}

fn u16_at(r: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([r[at], r[at + 1]])
}
fn u32_at(r: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(r[at..at + 4].try_into().unwrap())
}
fn f32_at(r: &[u8], at: usize) -> f32 {
    f32::from_le_bytes(r[at..at + 4].try_into().unwrap())
}
fn vec3_at(r: &[u8], at: usize) -> [f32; 3] {
    [f32_at(r, at), f32_at(r, at + 4), f32_at(r, at + 8)]
}
/// A fixed-width, zero-terminated name.
fn name_at(r: &[u8]) -> String {
    let end = r[..64].iter().position(|&b| b == 0).unwrap_or(64);
    String::from_utf8_lossy(&r[..end]).trim().to_owned()
}
/// Mirror Y.
fn mirror(v: [f32; 3]) -> [f32; 3] {
    [v[0], -v[1], v[2]]
}

fn read_chunks(mut data: &[u8]) -> Result<HashMap<String, Chunk<'_>>> {
    let mut chunks = HashMap::new();
    while data.len() >= 32 {
        let end = data[..20].iter().position(|&b| b == 0).unwrap_or(20);
        let id = String::from_utf8_lossy(&data[..end]).into_owned();
        let size = u32_at(data, 24) as usize;
        let count = u32_at(data, 28) as usize;
        let length = size.checked_mul(count).context("chunk size overflow")?;
        data = &data[32..];
        ensure!(length <= data.len(), "file is truncated or corrupt (chunk {id})");
        let (body, rest) = data.split_at(length);
        chunks.insert(id, Chunk { size, count, data: body });
        data = rest;
    }
    Ok(chunks)
}

pub fn parse(bytes: &[u8], name: &str) -> Result<Model> {
    ensure!(bytes.starts_with(b"ACTRHEAD"), "not a PSK/PSKX file");
    let chunks = read_chunks(bytes)?;
    let required = |id: &str| chunks.get(id).with_context(|| format!("the file has no {id} chunk"));

    let points = required("PNTS0000")?.records(12)?.map(|r| mirror(vec3_at(r, 0))).collect::<Vec<_>>();

    // Wedges: a point index plus UV. Small meshes use only 16 bits of the index.
    let small = points.len() <= 65536;
    let wedges = required("VTXW0000")?
        .records(12)?
        .map(|r| {
            let point = if small { u32::from(u16_at(r, 0)) } else { u32_at(r, 0) };
            (point as usize, [f32_at(r, 4), f32_at(r, 8)])
        })
        .collect::<Vec<_>>();
    ensure!(wedges.iter().all(|w| w.0 < points.len()), "wedge point index out of range");

    // (material, wedge indices), reordered so faces point outwards after mirroring.
    let mut faces: Vec<(u8, [u32; 3])> = Vec::new();
    if let Some(c) = chunks.get("FACE3200") {
        faces.extend(c.records(13)?.map(|r| (r[12], [u32_at(r, 8), u32_at(r, 4), u32_at(r, 0)])));
    }
    if let Some(c) = chunks.get("FACE0000") {
        faces.extend(c.records(7)?.map(|r| (r[6], [4, 2, 0].map(|at| u32::from(u16_at(r, at))))));
    }
    ensure!(!faces.is_empty(), "the file contains no faces");

    let mut lod = Lod { name: "LOD0".into(), ..Default::default() };
    lod.positions = wedges.iter().map(|w| points[w.0]).collect();
    lod.uvs.push(wedges.iter().map(|w| w.1).collect());
    for i in 0.. {
        let Some(c) = chunks.get(&format!("EXTRAUVS{i}")) else { break };
        lod.uvs.push(c.records(8)?.map(|r| [f32_at(r, 0), f32_at(r, 4)]).collect());
    }
    if let Some(c) = chunks.get("VERTEXCOLOR") {
        lod.colors.push(("VERTEXCOLOR".into(), c.records(4)?.map(|r| [r[0], r[1], r[2], r[3]]).collect()));
    }

    // Normals are stored per wedge or per point. If absent, smooth over points
    // so that UV seams do not show.
    let normals = match chunks.get("VTXNORMS") {
        Some(c) => c.records(12)?.map(|r| mirror(vec3_at(r, 0))).collect(),
        None => point_normals(&points, &wedges, &faces),
    };
    if normals.len() == wedges.len() {
        lod.normals = normals;
    } else if normals.len() == points.len() {
        lod.normals = wedges.iter().map(|w| normals[w.0]).collect();
    }

    // Group faces so each material is one index range.
    faces.sort_by_key(|f| f.0);
    let materials = match chunks.get("MATT0000") {
        Some(c) => c.records(64)?.map(name_at).collect(),
        None => Vec::new(),
    };
    for (material, corners) in &faces {
        let name = materials.get(*material as usize).cloned().unwrap_or_else(|| format!("Material {material}"));
        match lod.sections.last_mut() {
            Some(section) if section.material == name => section.index_count += 3,
            _ => lod.sections.push(Section {
                material: name,
                material_path: String::new(),
                first_index: lod.indices.len(),
                index_count: 3,
            }),
        }
        lod.indices.extend(corners);
    }
    finish_lod(&mut lod).context("invalid mesh data")?;

    let bones = match chunks.get("REFSKELT") {
        Some(c) => c.records(104)?.enumerate().map(|(i, r)| read_bone(i, r)).collect(),
        None => Vec::new(),
    };

    Ok(Model { name: name.to_owned(), format: "ActorX PSK".into(), lods: vec![lod], bones })
}

fn read_bone(index: usize, r: &[u8]) -> Bone {
    // name[64], flags, child count, parent, quaternion, position
    let mut q = Quat::from_xyzw(f32_at(r, 76), f32_at(r, 80), f32_at(r, 84), f32_at(r, 88));
    // ActorX stores every rotation but the root's inverted.
    if index > 0 {
        q = q.conjugate();
    }
    let name = &r[..64];
    let name = &name[..name.iter().position(|&b| b == 0).unwrap_or(64)];
    Bone {
        name: String::from_utf8_lossy(name).trim_end().to_owned(),
        // The root names itself as parent.
        parent: if index == 0 { -1 } else { u32_at(r, 72) as i32 },
        position: mirror(vec3_at(r, 92)),
        rotation: [-q.x, q.y, -q.z, q.w], // mirrored in Y
        scale: [1.0; 3],
    }
}

fn point_normals(points: &[[f32; 3]], wedges: &[(usize, [f32; 2])], faces: &[(u8, [u32; 3])]) -> Vec<[f32; 3]> {
    let mut sums = vec![glam::Vec3::ZERO; points.len()];
    for (_, corners) in faces {
        let Some(ids) = corners.iter().map(|&w| wedges.get(w as usize).map(|w| w.0)).collect::<Option<Vec<_>>>() else {
            continue; // reported by the index check later
        };
        let [a, b, c] = [0, 1, 2].map(|i| glam::Vec3::from(points[ids[i]]));
        let n = (c - a).cross(b - a);
        for id in ids {
            sums[id] += n;
        }
    }
    sums.into_iter().map(|n| n.normalize_or_zero().to_array()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(out: &mut Vec<u8>, id: &str, size: u32, records: &[Vec<u8>]) {
        let mut header = id.as_bytes().to_vec();
        header.resize(20, 0);
        out.extend(header);
        out.extend(0u32.to_le_bytes());
        out.extend(size.to_le_bytes());
        out.extend((records.len() as u32).to_le_bytes());
        for r in records {
            let mut r = r.clone();
            r.resize(size as usize, 0);
            out.extend(r);
        }
    }

    fn floats(v: &[f32]) -> Vec<u8> {
        v.iter().flat_map(|f| f.to_le_bytes()).collect()
    }

    fn triangle() -> Vec<u8> {
        let mut file = Vec::new();
        chunk(&mut file, "ACTRHEAD", 0, &[]);
        chunk(&mut file, "PNTS0000", 12, &[floats(&[0., 0., 0.]), floats(&[1., 0., 0.]), floats(&[0., 2., 0.])]);
        let wedge = |p: u32| p.to_le_bytes().to_vec();
        chunk(&mut file, "VTXW0000", 16, &[wedge(0), wedge(1), wedge(2)]);
        let face = [0u16, 1, 2].iter().flat_map(|w| w.to_le_bytes()).collect();
        chunk(&mut file, "FACE0000", 12, &[face]);
        chunk(&mut file, "MATT0000", 88, &[b"MI_Test".to_vec()]);
        file
    }

    #[test]
    fn reads_a_triangle() {
        let model = parse(&triangle(), "t").unwrap();
        let lod = &model.lods[0];
        assert_eq!(lod.positions[2], [0.0, -2.0, 0.0]);
        assert_eq!(lod.indices, [2, 1, 0]);
        assert_eq!(lod.sections[0].material, "MI_Test");
    }

    #[test]
    fn rejects_truncated_files_without_panicking() {
        let good = triangle();
        for len in 0..good.len() {
            // A cut on a chunk boundary can still parse; it must not panic.
            let _ = parse(&good[..len], "t");
        }
        assert!(parse(&good[..100], "t").is_err());
    }

    #[test]
    fn reads_sample_if_provided() {
        let Ok(path) = std::env::var("PSK_SAMPLE") else { return };
        let model = parse(&std::fs::read(path).unwrap(), "sample").unwrap();
        let lod = &model.lods[0];
        println!("verts={} tris={} uvs={} bones={}", lod.positions.len(), lod.indices.len() / 3, lod.uvs.len(), model.bones.len());
        for s in &lod.sections {
            println!("  {} {}", s.material, s.index_count / 3);
        }
    }
}
