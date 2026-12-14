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

/// Write a model as `.pskx`, the inverse of `parse`, so formats Blender
/// cannot import itself can be sent to it. Uses the first LOD.
pub fn write(model: &Model) -> Result<Vec<u8>> {
    let lod = model.lods.first().context("the model has no mesh")?;
    let n = lod.positions.len();
    let mut out = Vec::new();
    fn chunk(out: &mut Vec<u8>, id: &str, size: usize, count: usize, body: &[u8]) {
        let mut header = id.as_bytes().to_vec();
        header.resize(20, 0);
        out.extend(header);
        out.extend(0u32.to_le_bytes());
        out.extend((size as u32).to_le_bytes());
        out.extend((count as u32).to_le_bytes());
        out.extend(body);
    }
    let f = |v: f32| v.to_le_bytes();
    chunk(&mut out, "ACTRHEAD", 0, 0, &[]);

    let mut body = Vec::new();
    for p in &lod.positions {
        let p = mirror(*p);
        p.iter().for_each(|&v| body.extend(f(v)));
    }
    chunk(&mut out, "PNTS0000", 12, n, &body);

    // One wedge per vertex; the material of a wedge is that of its section.
    let mut material_of = vec![0u8; n];
    for (i, s) in lod.sections.iter().enumerate() {
        for &v in &lod.indices[s.first_index..s.first_index + s.index_count] {
            material_of[v as usize] = i.min(255) as u8;
        }
    }
    let uv0 = lod.uvs.first();
    let mut body = Vec::new();
    for i in 0..n {
        body.extend((i as u32).to_le_bytes());
        let uv = uv0.map_or([0.0; 2], |u| u[i]);
        body.extend(f(uv[0]));
        body.extend(f(uv[1]));
        body.push(material_of[i]);
        body.extend([0u8; 3]);
    }
    chunk(&mut out, "VTXW0000", 16, n, &body);

    let mut body = Vec::new();
    let mut faces = 0;
    for (m, s) in lod.sections.iter().enumerate() {
        for t in lod.indices[s.first_index..s.first_index + s.index_count].chunks_exact(3) {
            // The reader reverses the corners, so reverse them back.
            if n <= 65536 {
                for &w in &[t[2], t[1], t[0]] {
                    body.extend((w as u16).to_le_bytes());
                }
                body.push(m.min(255) as u8);
                body.push(0);
                body.extend(1u32.to_le_bytes());
            } else {
                for &w in &[t[2], t[1], t[0]] {
                    body.extend(w.to_le_bytes());
                }
                body.push(m.min(255) as u8);
                body.push(0);
                body.extend(1u32.to_le_bytes());
            }
            faces += 1;
        }
    }
    if n <= 65536 {
        chunk(&mut out, "FACE0000", 12, faces, &body);
    } else {
        chunk(&mut out, "FACE3200", 18, faces, &body);
    }

    let mut body = Vec::new();
    for (i, s) in lod.sections.iter().enumerate() {
        let mut name = s.material.as_bytes().to_vec();
        name.truncate(63);
        name.resize(64, 0);
        body.extend(name);
        body.extend((i as i32).to_le_bytes());
        body.extend([0u8; 20]);
    }
    chunk(&mut out, "MATT0000", 88, lod.sections.len(), &body);

    let mut body = Vec::new();
    for (i, b) in model.bones.iter().enumerate() {
        let mut name = b.name.as_bytes().to_vec();
        name.truncate(63);
        name.resize(64, 0);
        body.extend(name);
        body.extend(0u32.to_le_bytes());
        body.extend((model.bones.iter().filter(|c| c.parent == i as i32).count() as u32).to_le_bytes());
        // Only the first bone may be a root; others attach to it.
        let parent = if i == 0 { 0 } else { b.parent.max(0) as u32 };
        body.extend(parent.to_le_bytes());
        let q = Quat::from_xyzw(-b.rotation[0], b.rotation[1], -b.rotation[2], b.rotation[3]);
        let q = if i > 0 { q.conjugate() } else { q };
        [q.x, q.y, q.z, q.w].iter().for_each(|&v| body.extend(f(v)));
        mirror(b.position).iter().for_each(|&v| body.extend(f(v)));
        body.extend([0u8; 16]);
    }
    chunk(&mut out, "REFSKELT", 120, model.bones.len(), &body);

    if !lod.normals.is_empty() {
        let mut body = Vec::new();
        for v in &lod.normals {
            mirror(*v).iter().for_each(|&x| body.extend(f(x)));
        }
        chunk(&mut out, "VTXNORMS", 12, n, &body);
    }
    for (i, uv) in lod.uvs.iter().enumerate().skip(1) {
        let mut body = Vec::new();
        for v in uv {
            body.extend(f(v[0]));
            body.extend(f(v[1]));
        }
        chunk(&mut out, &format!("EXTRAUVS{}", i - 1), 8, n, &body);
    }
    if let Some((_, colors)) = lod.colors.first() {
        let body: Vec<u8> = colors.iter().flatten().copied().collect();
        chunk(&mut out, "VERTEXCOLOR", 4, n, &body);
    }

    if lod.skin.len() == n && !model.bones.is_empty() {
        let mut body = Vec::new();
        let mut count = 0;
        for (v, list) in lod.skin.iter().enumerate() {
            for &(bone, weight) in list {
                body.extend(f(weight));
                body.extend((v as u32).to_le_bytes());
                body.extend((bone as u32).to_le_bytes());
                count += 1;
            }
        }
        chunk(&mut out, "RAWWEIGHTS", 12, count, &body);
    }
    Ok(out)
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
    fn written_files_read_back_the_same() {
        let mut model = parse(&triangle(), "t").unwrap();
        model.bones.push(Bone { name: "root".into(), parent: -1, position: [1.0, 2.0, 3.0], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] });
        let q = Quat::from_axis_angle(glam::Vec3::new(0.3, -0.5, 0.8).normalize(), 0.7);
        model.bones.push(Bone { name: "child".into(), parent: 0, position: [0.0, 4.0, 5.0], rotation: q.to_array(), scale: [1.0; 3] });
        model.lods[0].skin = vec![vec![(1, 1.0)], vec![(0, 0.5), (1, 0.5)], vec![]];
        let back = parse(&write(&model).unwrap(), "t").unwrap();
        let (a, b) = (&model.lods[0], &back.lods[0]);
        assert_eq!(a.positions, b.positions);
        assert_eq!(a.indices, b.indices);
        assert_eq!(a.sections[0].material, b.sections[0].material);
        assert_eq!(model.bones[1].parent, back.bones[1].parent);
        for (x, y) in model.bones[1].rotation.iter().zip(&back.bones[1].rotation) {
            assert!((x - y).abs() < 1e-6);
        }
        assert_eq!(model.bones[1].position, back.bones[1].position);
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
