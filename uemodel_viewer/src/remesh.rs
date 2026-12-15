//! Reader for RE Engine `.mesh` files:
//! Resident Evil 2/3 remakes and Devil May Cry 5 (`.mesh.1808312334`,
//! `.mesh.1808282334`, `.mesh.1902042334`), the Resident Evil 4 remake
//! (`.mesh.221108797`) and Resident Evil 9 (`.mesh.250925211`).
//!
//! The layout follows the Noesis plugin by alphaZomega
//! (https://github.com/alphazolam/fmt_RE_MESH-Noesis-Plugin), and for the
//! later games its fork by AzurieWolf
//! (https://github.com/AzurieWolf/fmt_RE_MESH-Noesis-Plugin-AzurieWolf).
//! Only the first LOD group is read. Materials are named but have no textures,
//! because those live in separate MDF files. Skin weights are kept for Blender.
//! The engine is right handed with Y up and uses meters; the result is in
//! Unreal space (Z up, left handed, centimeters).

use crate::uemodel::{finish_lod, Bone, Lod, Model, Section};
use anyhow::{anyhow, bail, ensure, Result};
use glam::Mat4;

const MAGIC: &[u8; 4] = b"MESH";
/// The version numbers inside the files, one per layout.
const VERSION_RE2: u32 = 386_270_720; // Also RE3 and DMC5.
const VERSION_RE4: u32 = 220_822_879;
const VERSION_RE9: u32 = 250_904_410;
const SCALE: f32 = 100.0;

pub fn is_mesh(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC)
}

struct Cur<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Cur<'a> {
    fn at(d: &'a [u8], p: u64) -> Result<Self> {
        ensure!((p as usize) <= d.len(), "offset outside the file");
        Ok(Self { d, p: p as usize })
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.p.checked_add(n).filter(|&e| e <= self.d.len()).ok_or_else(|| anyhow!("the mesh file is truncated or corrupt"))?;
        let s = &self.d[self.p..end];
        self.p = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into()?))
    }
    fn i16(&mut self) -> Result<i16> {
        Ok(i16::from_le_bytes(self.take(2)?.try_into()?))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into()?))
    }
    fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn skip(&mut self, n: usize) -> Result<()> {
        self.take(n).map(|_| ())
    }
    fn cstring(&mut self) -> Result<String> {
        let rest = &self.d[self.p.min(self.d.len())..];
        let n = rest.iter().position(|&b| b == 0).ok_or_else(|| anyhow!("unterminated name"))?;
        self.p += n + 1;
        Ok(String::from_utf8_lossy(&rest[..n]).into_owned())
    }
}

fn half(h: u16) -> f32 {
    let (s, e, m) = ((h >> 15) & 1, (h >> 10) & 0x1f, (h & 0x3ff) as f32);
    let v = match e {
        0 => m * 2f32.powi(-24),
        31 => f32::NAN,
        _ => (1.0 + m / 1024.0) * 2f32.powi(e as i32 - 15),
    };
    if s == 1 { -v } else { v }
}

#[derive(Clone, Copy, PartialEq)]
enum Format {
    Re2,
    Re4,
    Re9,
}

/// Where the header keeps the offsets of the tables.
struct Header {
    node_count: usize,
    lods: u64,
    bones: u64,
    nodes: u64,
    names: u64,
    buffers: u64,
}

impl Header {
    fn read(d: &[u8], format: Format) -> Result<Self> {
        let u64_at = |p: u64| Cur::at(d, p)?.u64();
        // Byte positions of: LODs, bones, node table, names, buffers.
        let (count_at, at) = match format {
            Format::Re2 => (18, [24, 48, 96, 120, 80]),
            Format::Re4 => (20, [32, 104, 112, 144, 72]),
            Format::Re9 => (20, [48, 120, 128, 152, 88]),
        };
        let mut c = Cur::at(d, count_at)?;
        // RE9 uses the upper half of this field for something else.
        let node_count = if format == Format::Re9 { c.u16()? as usize } else { c.u32()? as usize };
        Ok(Self { node_count, lods: u64_at(at[0])?, bones: u64_at(at[1])?, nodes: u64_at(at[2])?, names: u64_at(at[3])?, buffers: u64_at(at[4])? })
    }
}

struct Element {
    kind: u16,
    stride: usize,
    offset: usize,
}

/// One drawn piece: a material, a run of indices and the vertices they use.
struct Piece {
    material: usize,
    index_count: usize,
    first_index: usize,
    first_vertex: usize,
    vertex_count: usize,
}

pub fn parse(d: &[u8], name: &str) -> Result<Model> {
    ensure!(is_mesh(d) && d.len() > 128, "not an RE Engine mesh");
    let mut c = Cur::at(d, 4)?;
    let format = match c.u32()? {
        VERSION_RE2 => Format::Re2,
        VERSION_RE4 => Format::Re4,
        VERSION_RE9 => Format::Re9,
        version => bail!("this RE Engine mesh version ({version}) is not supported yet; only RE2, RE3, DMC5, RE4 and RE9 meshes are"),
    };
    let Header { node_count, lods: lod_offset, bones: bones_offset, nodes: nodes_offset, names: names_offset, buffers: buffers_offset } = Header::read(d, format)?;
    ensure!(lod_offset != 0, "the mesh has no LODs");
    ensure!(node_count < 1 << 16, "mesh header looks corrupt");

    // Vertex and index buffers.
    let mut c = Cur::at(d, buffers_offset)?;
    let element_offset = c.u64()?;
    let vertex_start = c.u64()? as usize;
    let (face_start, vertex_size) = if format == Format::Re2 {
        let face_start = c.u64()? as usize;
        let vertex_size = c.u32()? as usize;
        let _face_size = c.u32()?;
        (face_start, vertex_size)
    } else {
        // Later files store one size for both buffers, then where the
        // indices begin inside it.
        c.u64()?;
        let total_size = c.u32()? as usize;
        let vertex_size = c.u32()? as usize;
        ensure!(vertex_size <= total_size, "mesh buffers look corrupt");
        (vertex_start.saturating_add(vertex_size), vertex_size)
    };
    let _count_a = c.u16()?;
    let element_count = c.u16()? as usize;
    ensure!(vertex_start.checked_add(vertex_size).is_some_and(|e| e <= d.len()), "vertex buffer is outside the file");
    let vertices = &d[vertex_start..vertex_start + vertex_size];
    let mut c = Cur::at(d, element_offset)?;
    let mut elements = Vec::new();
    for _ in 0..element_count {
        elements.push(Element { kind: c.u16()?, stride: c.u16()? as usize, offset: c.u32()? as usize });
    }
    let element = |kind: u16| elements.iter().find(|e| e.kind == kind);
    let position = element(0).ok_or_else(|| anyhow!("the mesh has no positions"))?;
    ensure!(position.stride >= 12, "unexpected position format");

    // Node names: materials first, then bones.
    let mut c = Cur::at(d, names_offset)?;
    let name_offsets: Vec<u64> = (0..node_count).map(|_| c.u64()).collect::<Result<_>>()?;
    let names: Vec<String> = name_offsets.iter().map(|&o| Cur::at(d, o).and_then(|mut c| c.cstring())).collect::<Result<_>>()?;
    let mut c = Cur::at(d, nodes_offset)?;
    let remap: Vec<usize> = (0..node_count).map(|_| c.u16().map(|v| v as usize)).collect::<Result<_>>()?;

    // LOD header.
    let mut c = Cur::at(d, lod_offset)?;
    let counts = c.take(16)?;
    let (lod_groups, material_count, index_is_u32) = (counts[0] as usize, counts[1] as usize, counts[6] == 1);
    ensure!(lod_groups >= 1, "the mesh has no LODs");
    let mut c = Cur::at(d, lod_offset + 64)?;
    let mut first_group = c.u64()?;
    if format == Format::Re2 {
        // One more step: the field points at the list of groups.
        first_group = Cur::at(d, first_group)?.u64()?;
    }

    let mut c = Cur::at(d, first_group)?;
    let mesh_count = c.u8()? as usize;
    c.skip(3)?;
    c.f32()?;
    let mut c = Cur::at(d, c.u64()?)?;
    let mesh_offsets: Vec<u64> = (0..mesh_count).map(|_| c.u64()).collect::<Result<_>>()?;

    // RE9 can keep vertices in a second file under `streaming/`.
    let streams = if format == Format::Re9 {
        match Cur::at(d, 160)?.u64()? {
            0 => 0,
            at => Cur::at(d, at)?.u32()?,
        }
    } else {
        0
    };

    let mut pieces: Vec<Piece> = Vec::new();
    for &offset in &mesh_offsets {
        let mut c = Cur::at(d, offset)?;
        let _group = c.u8()?;
        let submeshes = c.u8()? as usize;
        c.u16()?;
        c.u32()?;
        let total_vertices = c.u32()? as usize;
        let _faces = c.u32()?;
        let mut raw = Vec::new();
        for _ in 0..submeshes {
            let material = c.u16()? as usize;
            let buffer = c.u16()?;
            if format == Format::Re9 {
                ensure!(buffer == 0 || streams == 0, "this mesh keeps its geometry in a separate streaming file, which is not supported yet");
                c.skip(4)?;
            }
            let index_count = c.u32()? as usize;
            let first_index = c.u32()? as usize;
            let first_vertex = c.u32()? as usize;
            c.skip(match format {
                Format::Re2 => 0,
                Format::Re4 => 8,
                Format::Re9 => 12,
            })?;
            raw.push((material, index_count, first_index, first_vertex));
        }
        let mesh_first_vertex = raw.first().map_or(0, |r| r.3);
        for (k, &(material, index_count, first_index, first_vertex)) in raw.iter().enumerate() {
            let vertex_count = match raw.get(k + 1) {
                Some(next) => next.3.saturating_sub(first_vertex),
                None => (mesh_first_vertex + total_vertices).saturating_sub(first_vertex),
            };
            pieces.push(Piece { material, index_count, first_index, first_vertex, vertex_count });
        }
    }
    ensure!(!pieces.is_empty(), "the mesh has no sections");

    let index_size = if index_is_u32 { 4 } else { 2 };
    let normals_el = element(1);
    let uv_el = element(2);
    let color_el = element(5);

    // Skin weights name bones through a per-mesh table of bone numbers.
    let weights_el = element(4);
    let mut bone_map: Vec<u16> = Vec::new();
    if bones_offset != 0 && weights_el.is_some() {
        let mut c = Cur::at(d, bones_offset)?;
        let _count = c.u32()?;
        let map_count = c.u32()? as usize;
        if map_count < 1 << 12 {
            let mut c = Cur::at(d, bones_offset + 48)?;
            for _ in 0..map_count {
                bone_map.push(c.u16()?);
            }
        }
    }

    let mut lod = Lod { name: "LOD 0".into(), ..Default::default() };
    let mut uvs: Vec<[f32; 2]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut colors: Vec<[u8; 4]> = Vec::new();
    let mut have_normals = normals_el.is_some();
    let mut have_colors = color_el.is_some();
    // Vertices are shared between pieces, so they are copied once by buffer index.
    let mut used = vec![u32::MAX; vertex_size / position.stride.max(1)];
    let mut by_material: Vec<(usize, Vec<u32>)> = Vec::new();
    for piece in &pieces {
        let mut indices: Vec<u32> = Vec::with_capacity(piece.index_count);
        let at = face_start + piece.first_index * index_size;
        let raw = d.get(at..at + piece.index_count * index_size).ok_or_else(|| anyhow!("index buffer is outside the file"))?;
        for chunk in raw.chunks_exact(index_size) {
            let local = if index_is_u32 { u32::from_le_bytes(chunk.try_into()?) as usize } else { u16::from_le_bytes([chunk[0], chunk[1]]) as usize };
            ensure!(local < piece.vertex_count.max(1) || piece.vertex_count == 0, "index outside its vertex range");
            let v = piece.first_vertex + local;
            ensure!(v < used.len(), "vertex index out of range");
            if used[v] == u32::MAX {
                let p = &vertices[v * position.stride + position.offset..][..12];
                let f = |o: usize| f32::from_le_bytes(p[o..o + 4].try_into().unwrap()) * SCALE;
                // Y up, right handed -> Z up, left handed.
                lod.positions.push([f(0), f(8), f(4)]);
                match normals_el.and_then(|e| vertices.get(v * e.stride + e.offset..)?.get(..4)) {
                    Some(n) => {
                        let s = |i: usize| n[i] as i8 as f32 / 127.0;
                        normals.push([s(0), s(2), s(1)]);
                    }
                    None => {
                        have_normals = false;
                        normals.push([0.0, 0.0, 1.0]);
                    }
                }
                match uv_el.and_then(|e| vertices.get(v * e.stride + e.offset..)?.get(..4)) {
                    Some(t) => uvs.push([half(u16::from_le_bytes([t[0], t[1]])), half(u16::from_le_bytes([t[2], t[3]]))]),
                    None => uvs.push([0.0; 2]),
                }
                match color_el.and_then(|e| vertices.get(v * e.stride + e.offset..)?.get(..4)) {
                    Some(c4) => colors.push([c4[0], c4[1], c4[2], c4[3]]),
                    None => {
                        have_colors = false;
                        colors.push([255; 4]);
                    }
                }
                let mut list: Vec<(u16, f32)> = Vec::new();
                if let Some(w) = weights_el.and_then(|e| vertices.get(v * e.stride + e.offset..)?.get(..16)) {
                    for k in 0..8 {
                        let weight = w[8 + k] as f32 / 255.0;
                        if weight > 0.0 {
                            if let Some(&bone) = bone_map.get(w[k] as usize) {
                                // A bone can fill several slots (RE9 does this);
                                // Blender would keep only one of them.
                                match list.iter_mut().find(|l| l.0 == bone) {
                                    Some(l) => l.1 += weight,
                                    None => list.push((bone, weight)),
                                }
                            }
                        }
                    }
                }
                lod.skin.push(list);
                used[v] = (lod.positions.len() - 1) as u32;
            }
            indices.push(used[v]);
        }
        // The engine winds its triangles clockwise (Direct3D), so after the
        // reflection to Unreal space they already face the way the viewer expects.
        match by_material.iter_mut().find(|m| m.0 == piece.material) {
            Some(m) => m.1.extend(indices),
            None => by_material.push((piece.material, indices)),
        }
    }
    for (material, indices) in by_material {
        let slot = remap.get(material).and_then(|&n| names.get(n)).cloned().unwrap_or_else(|| format!("Material {material}"));
        lod.sections.push(Section { material: slot, material_path: String::new(), first_index: lod.indices.len(), index_count: indices.len() });
        lod.indices.extend(indices);
    }
    if have_normals {
        lod.normals = normals;
    }
    lod.uvs.push(uvs);
    if have_colors {
        lod.colors.push(("Color".into(), colors));
    }
    finish_lod(&mut lod)?;

    // Skeleton.
    let mut bones = Vec::new();
    let mut order: Vec<usize> = Vec::new();
    if bones_offset != 0 {
        let mut c = Cur::at(d, bones_offset)?;
        let count = c.u32()? as usize;
        let _map = c.u32()?;
        ensure!(count < 1 << 14, "bone table looks corrupt");
        c.skip(8)?;
        let hierarchy = c.u64()?;
        let local = c.u64()?;
        let mut h = Cur::at(d, hierarchy)?;
        let mut l = Cur::at(d, local)?;
        let reflect = Mat4::from_cols_array(&[1., 0., 0., 0., 0., 0., 1., 0., 0., 1., 0., 0., 0., 0., 0., 1.]);
        // (bone number, parent number, local transform, name). Parents refer to bone numbers.
        let mut raw = Vec::new();
        for i in 0..count {
            let number = h.i16()?;
            let parent = h.i16()?;
            h.skip(12)?;
            let mut m = [0f32; 16];
            for v in &mut m {
                *v = l.f32()?;
            }
            // Rows are the images of the axes, so the array is the transposed matrix.
            let mut local = Mat4::from_cols_array(&m);
            local.w_axis.x *= SCALE;
            local.w_axis.y *= SCALE;
            local.w_axis.z *= SCALE;
            let name = names.get(material_count + i).cloned().unwrap_or_else(|| format!("Bone {i}"));
            raw.push((number, parent, reflect * local * reflect, name));
        }
        // Put parents before their children.
        let mut placed = vec![false; count];
        while order.len() < count {
            let before = order.len();
            for i in 0..count {
                if placed[i] {
                    continue;
                }
                let parent = raw.iter().position(|r| r.0 == raw[i].1 && r.0 != raw[i].0);
                if parent.map_or(true, |p| placed[p]) {
                    placed[i] = true;
                    order.push(i);
                }
            }
            if order.len() == before {
                bail!("the skeleton has a loop in its hierarchy");
            }
        }
        for &i in &order {
            let (number, parent, matrix, name) = &raw[i];
            let parent_raw = raw.iter().position(|r| r.0 == *parent && r.0 != *number);
            let parent_new = parent_raw.and_then(|p| order.iter().position(|&o| o == p)).map_or(-1, |p| p as i32);
            let (s, r, t) = matrix.to_scale_rotation_translation();
            bones.push(Bone { name: name.clone(), parent: parent_new, position: t.to_array(), rotation: r.to_array(), scale: s.to_array() });
        }
    }
    // The skeleton was reordered with parents first; weights name the old numbers.
    if !bone_map.is_empty() {
        let mut new_index = vec![0u16; order.len()];
        for (new, &old) in order.iter().enumerate() {
            new_index[old] = new as u16;
        }
        for list in &mut lod.skin {
            for (bone, _) in list.iter_mut() {
                *bone = new_index.get(*bone as usize).copied().unwrap_or(0);
            }
        }
    } else {
        lod.skin.clear();
    }
    Ok(Model { name: name.to_owned(), format: "RE Engine mesh".into(), lods: vec![lod], bones })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(d: &mut [u8], at: usize, bytes: &[u8]) {
        d[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// Two submeshes of one triangle each, skinned to one bone through two
    /// weight slots, in the layout of the given version.
    fn tiny(version: u32) -> Vec<u8> {
        let mut d = vec![0u8; 0x800];
        put(&mut d, 0, MAGIC);
        put(&mut d, 4, &version.to_le_bytes());
        let (count_at, at) = match version {
            VERSION_RE2 => (18, [24, 48, 96, 120, 80]),
            VERSION_RE4 => (20, [32, 104, 112, 144, 72]),
            _ => (20, [48, 120, 128, 152, 88]),
        };
        let (lods, bones, nodes, names, buffers) = (0x100, 0x200, 0x300, 0x320, 0x400);
        put(&mut d, count_at, &3u16.to_le_bytes()); // two materials, one bone
        for (field, value) in at.into_iter().zip([lods, bones, nodes, names, buffers]) {
            put(&mut d, field, &(value as u64).to_le_bytes());
        }
        // LOD header: one group, two materials, 16 bit indices.
        put(&mut d, lods, &[1, 2]);
        let group = 0x150;
        if version == VERSION_RE2 {
            put(&mut d, lods + 64, &0x148u64.to_le_bytes());
            put(&mut d, 0x148, &(group as u64).to_le_bytes());
        } else {
            put(&mut d, lods + 64, &(group as u64).to_le_bytes());
        }
        put(&mut d, group, &[1]);
        put(&mut d, group + 8, &0x160u64.to_le_bytes());
        put(&mut d, 0x160, &0x170u64.to_le_bytes());
        put(&mut d, 0x170, &[0, 2]);
        put(&mut d, 0x178, &6u32.to_le_bytes());
        let (record, fields) = match version {
            VERSION_RE2 => (16, 4),
            VERSION_RE4 => (24, 4),
            _ => (32, 8),
        };
        for k in 0..2 {
            let r = 0x180 + k * record;
            put(&mut d, r, &(k as u16).to_le_bytes());
            put(&mut d, r + fields, &3u32.to_le_bytes());
            put(&mut d, r + fields + 4, &(k as u32 * 3).to_le_bytes());
            put(&mut d, r + fields + 8, &(k as u32 * 3).to_le_bytes());
        }
        // One bone, mapped, with identity matrices.
        put(&mut d, bones, &1u32.to_le_bytes());
        put(&mut d, bones + 4, &1u32.to_le_bytes());
        put(&mut d, bones + 16, &0x240u64.to_le_bytes());
        put(&mut d, bones + 24, &0x260u64.to_le_bytes());
        put(&mut d, 0x242, &(-1i16).to_le_bytes());
        for i in 0..4 {
            put(&mut d, 0x260 + i * 20, &1f32.to_le_bytes());
        }
        for (i, name) in ["first", "second", "root"].iter().enumerate() {
            let text = 0x340 + i * 16;
            put(&mut d, names + i * 8, &(text as u64).to_le_bytes());
            put(&mut d, text, name.as_bytes());
        }
        put(&mut d, nodes, &[0, 0, 1, 0, 2, 0]);
        // Positions then weights for six vertices, then six indices.
        let (elements, start, size) = (0x440usize, 0x480usize, 6 * 12 + 6 * 16);
        put(&mut d, buffers, &(elements as u64).to_le_bytes());
        put(&mut d, buffers + 8, &(start as u64).to_le_bytes());
        if version == VERSION_RE2 {
            put(&mut d, buffers + 16, &((start + size) as u64).to_le_bytes());
            put(&mut d, buffers + 24, &(size as u32).to_le_bytes());
        } else {
            put(&mut d, buffers + 24, &(size as u32 + 12).to_le_bytes());
            put(&mut d, buffers + 28, &(size as u32).to_le_bytes());
        }
        put(&mut d, buffers + 34, &2u16.to_le_bytes());
        put(&mut d, elements, &[0, 0, 12, 0, 0, 0, 0, 0]);
        put(&mut d, elements + 8, &[4, 0, 16, 0, 72, 0, 0, 0]);
        for v in 0..6 {
            put(&mut d, start + v * 12, &(v as f32).to_le_bytes());
            put(&mut d, start + 72 + v * 16 + 8, &[200, 55]);
        }
        for i in 0..6 {
            put(&mut d, start + size + i * 2, &(i as u16 % 3).to_le_bytes());
        }
        d
    }

    #[test]
    fn reads_every_layout() {
        for version in [VERSION_RE2, VERSION_RE4, VERSION_RE9] {
            let m = parse(&tiny(version), "tiny").unwrap();
            let l = &m.lods[0];
            assert_eq!(l.indices, [0, 1, 2, 3, 4, 5], "{version}");
            let x: Vec<f32> = l.positions.iter().map(|p| p[0]).collect();
            assert_eq!(x, [0.0, 100.0, 200.0, 300.0, 400.0, 500.0], "{version}");
            let names: Vec<&str> = l.sections.iter().map(|s| s.material.as_str()).collect();
            assert_eq!(names, ["first", "second"], "{version}");
            assert_eq!(m.bones[0].name, "root", "{version}");
            assert!(l.skin.iter().all(|s| *s == [(0, 1.0)]), "{version}: {:?}", l.skin);
        }
    }

    #[test]
    fn rejects_bad_files() {
        assert!(parse(b"MESH", "x").is_err());
        assert!(parse(&[0u8; 300], "x").is_err());
        let mut v = b"MESH".to_vec();
        v.extend(1u32.to_le_bytes());
        v.resize(300, 0);
        assert!(parse(&v, "x").is_err());
    }

    #[test]
    fn reads_sample_if_provided() {
        let Ok(path) = std::env::var("REMESH_SAMPLE") else { return };
        let m = parse(&std::fs::read(path).unwrap(), "s").unwrap();
        let l = &m.lods[0];
        println!("{} verts, {} indices, {} bones", l.positions.len(), l.indices.len(), m.bones.len());
        let weighted = l.skin.iter().filter(|s| !s.is_empty()).count();
        let bad = l.skin.iter().flatten().filter(|(b, _)| *b as usize >= m.bones.len()).count();
        println!("skin: {weighted}/{} weighted, {bad} bad", l.skin.len());
        assert_eq!(bad, 0);
        assert!(crate::psk::parse(&crate::psk::write(&m).unwrap(), "x").is_ok());
        for s in &l.sections {
            println!("{} {}", s.material, s.index_count);
        }
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for p in &l.positions {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        println!("bounds {lo:?} {hi:?}");
    }

    /// Triangle winding and vertex normals have to agree, or the viewer
    /// treats outward faces as backfaces and flips their lighting.
    #[test]
    fn winding_matches_normals_if_provided() {
        let Ok(path) = std::env::var("REMESH_SAMPLE") else { return };
        let m = parse(&std::fs::read(path).unwrap(), "x").unwrap();
        let l = &m.lods[0];
        let (mut agree, mut all) = (0usize, 0usize);
        for t in l.indices.chunks_exact(3) {
            let (a, b, c) = (l.positions[t[0] as usize], l.positions[t[1] as usize], l.positions[t[2] as usize]);
            let (u, v) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
            let f = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
            let n = l.normals[t[0] as usize];
            all += 1;
            // Unreal space is left handed: the facing direction is the negated cross product.
            if -(f[0] * n[0] + f[1] * n[1] + f[2] * n[2]) > 0.0 {
                agree += 1;
            }
        }
        assert!(agree * 100 > all * 95, "only {agree} of {all} triangles agree with their normals");
    }
}
