//! Reader for binary `.fbx` files (FBX 7.x).
//!
//! Reads meshes (positions, normals, first UV set, materials by name) and the
//! bone hierarchy. Skin weights, animation and ASCII files are not read.
//! FBX is right handed (usually Y up); the result is converted to Unreal space.

use crate::uemodel::{finish_lod, Bone, Lod, Model, Section};
use anyhow::{anyhow, bail, ensure, Result};
use glam::{DMat4, DQuat, DVec3, EulerRot};
use std::collections::HashMap;
use std::io::Read;

const MAGIC: &[u8] = b"Kaydara FBX Binary  \0";

enum Prop {
    Int(i64),
    Float(f64),
    Str(String),
    Ints(Vec<i64>),
    Floats(Vec<f64>),
    Other,
}

struct Node {
    name: String,
    props: Vec<Prop>,
    children: Vec<Node>,
}

impl Node {
    fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }
    fn int(&self, i: usize) -> Option<i64> {
        match self.props.get(i)? {
            Prop::Int(v) => Some(*v),
            Prop::Float(v) => Some(*v as i64),
            _ => None,
        }
    }
    fn str(&self, i: usize) -> Option<&str> {
        match self.props.get(i)? {
            Prop::Str(s) => Some(s),
            _ => None,
        }
    }
    fn float(&self, i: usize) -> Option<f64> {
        match self.props.get(i)? {
            Prop::Float(v) => Some(*v),
            Prop::Int(v) => Some(*v as f64),
            _ => None,
        }
    }
    fn floats(&self) -> &[f64] {
        match self.props.first() {
            Some(Prop::Floats(v)) => v,
            _ => &[],
        }
    }
    fn ints(&self) -> &[i64] {
        match self.props.first() {
            Some(Prop::Ints(v)) => v,
            _ => &[],
        }
    }
    /// Value of a `Properties70` entry, as numbers.
    fn property(&self, name: &str) -> Option<Vec<f64>> {
        let p70 = self.child("Properties70")?;
        let p = p70.children.iter().find(|p| p.str(0) == Some(name))?;
        Some((4..p.props.len()).filter_map(|i| p.float(i)).collect())
    }
}

struct Cur<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Cur<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.p.checked_add(n).filter(|&e| e <= self.d.len()).ok_or_else(|| anyhow!("the FBX file is truncated or corrupt"))?;
        let s = &self.d[self.p..end];
        self.p = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into()?))
    }
}

fn read_array(c: &mut Cur, width: usize) -> Result<Vec<u8>> {
    let count = c.u32()? as usize;
    let encoding = c.u32()?;
    let length = c.u32()? as usize;
    let raw = c.take(length)?;
    let size = count.checked_mul(width).filter(|&s| s <= 1 << 30).ok_or_else(|| anyhow!("array is too large"))?;
    if encoding == 0 {
        ensure!(raw.len() == size, "array size mismatch");
        Ok(raw.to_vec())
    } else {
        let mut out = Vec::with_capacity(size);
        flate2::read::ZlibDecoder::new(raw).take(size as u64 + 1).read_to_end(&mut out)?;
        ensure!(out.len() == size, "array size mismatch");
        Ok(out)
    }
}

fn read_prop(c: &mut Cur) -> Result<Prop> {
    let kind = c.u8()?;
    Ok(match kind {
        b'Y' => Prop::Int(i16::from_le_bytes(c.take(2)?.try_into()?) as i64),
        b'C' => Prop::Int(c.u8()? as i64),
        b'I' => Prop::Int(i32::from_le_bytes(c.take(4)?.try_into()?) as i64),
        b'L' => Prop::Int(c.u64()? as i64),
        b'F' => Prop::Float(f32::from_le_bytes(c.take(4)?.try_into()?) as f64),
        b'D' => Prop::Float(f64::from_le_bytes(c.take(8)?.try_into()?)),
        b'f' => Prop::Floats(read_array(c, 4)?.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap()) as f64).collect()),
        b'd' => Prop::Floats(read_array(c, 8)?.chunks_exact(8).map(|b| f64::from_le_bytes(b.try_into().unwrap())).collect()),
        b'i' => Prop::Ints(read_array(c, 4)?.chunks_exact(4).map(|b| i32::from_le_bytes(b.try_into().unwrap()) as i64).collect()),
        b'l' => Prop::Ints(read_array(c, 8)?.chunks_exact(8).map(|b| i64::from_le_bytes(b.try_into().unwrap())).collect()),
        b'b' => {
            read_array(c, 1)?;
            Prop::Other
        }
        b'S' => {
            let n = c.u32()? as usize;
            // Names are stored as "Name\0\x01Class"; keep the readable part.
            let raw = c.take(n)?;
            Prop::Str(String::from_utf8_lossy(raw).into_owned())
        }
        b'R' => {
            let n = c.u32()? as usize;
            c.take(n)?;
            Prop::Other
        }
        other => bail!("unknown FBX property type {other}"),
    })
}

fn read_node(c: &mut Cur, wide: bool, depth: usize) -> Result<Option<Node>> {
    ensure!(depth < 64, "the FBX file is nested too deeply");
    let (end, count, _list_len, name_len) = if wide {
        (c.u64()? as usize, c.u64()? as usize, c.u64()?, c.u8()? as usize)
    } else {
        (c.u32()? as usize, c.u32()? as usize, c.u32()? as u64, c.u8()? as usize)
    };
    if end == 0 {
        return Ok(None);
    }
    ensure!(end <= c.d.len() && end >= c.p, "the FBX file is corrupt");
    let name = String::from_utf8_lossy(c.take(name_len)?).into_owned();
    let mut props = Vec::new();
    for _ in 0..count {
        props.push(read_prop(c)?);
    }
    let mut children = Vec::new();
    while c.p < end {
        match read_node(c, wide, depth + 1)? {
            Some(n) => children.push(n),
            None => break,
        }
    }
    c.p = end;
    Ok(Some(Node { name, props, children }))
}

fn clean(name: &str) -> String {
    name.split('\0').next().unwrap_or(name).to_owned()
}

fn local_matrix(node: &Node) -> DMat4 {
    let v3 = |name: &str, default: f64| -> DVec3 {
        node.property(name).filter(|v| v.len() >= 3).map_or(DVec3::splat(default), |v| DVec3::new(v[0], v[1], v[2]))
    };
    let euler = |v: DVec3| DQuat::from_euler(EulerRot::ZYX, v.z.to_radians(), v.y.to_radians(), v.x.to_radians());
    let t = v3("Lcl Translation", 0.0);
    let r = euler(v3("Lcl Rotation", 0.0));
    let pre = euler(v3("PreRotation", 0.0));
    let s = v3("Lcl Scaling", 1.0);
    DMat4::from_scale_rotation_translation(s, pre * r, t)
}

pub fn parse(bytes: &[u8], name: &str) -> Result<Model> {
    ensure!(bytes.starts_with(MAGIC), "only binary FBX files are supported (this one is ASCII or not an FBX file)");
    let mut c = Cur { d: bytes, p: MAGIC.len() + 2 };
    let version = c.u32()?;
    let wide = version >= 7500;
    let mut roots = Vec::new();
    while c.p + 13 <= bytes.len() {
        match read_node(&mut c, wide, 0) {
            Ok(Some(n)) => roots.push(n),
            _ => break,
        }
    }
    let top = |n: &str| roots.iter().find(|r| r.name == n);
    let objects = top("Objects").ok_or_else(|| anyhow!("the FBX file has no objects"))?;

    // Axis and unit settings.
    let settings = top("GlobalSettings");
    let setting = |key: &str| settings.and_then(|s| s.property(key)).and_then(|v| v.first().copied());
    let up = setting("UpAxis").unwrap_or(1.0) as i32;
    let unit = setting("UnitScaleFactor").filter(|v| *v > 0.0).unwrap_or(1.0);
    // FBX space to Unreal space: a reflection, which also flips the winding.
    let reflect = if up == 2 {
        DMat4::from_cols_array(&[1., 0., 0., 0., 0., -1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.])
    } else {
        DMat4::from_cols_array(&[1., 0., 0., 0., 0., 0., 1., 0., 0., 1., 0., 0., 0., 0., 0., 1.])
    };

    // Models (transform nodes), geometry and materials by id.
    let mut models: HashMap<i64, &Node> = HashMap::new();
    let mut geometry: HashMap<i64, &Node> = HashMap::new();
    let mut materials: HashMap<i64, String> = HashMap::new();
    for n in &objects.children {
        let Some(id) = n.int(0) else { continue };
        match n.name.as_str() {
            "Model" => {
                models.insert(id, n);
            }
            "Geometry" if n.str(2) == Some("Mesh") => {
                geometry.insert(id, n);
            }
            "Material" => {
                materials.insert(id, clean(n.str(1).unwrap_or("Material")));
            }
            _ => {}
        }
    }
    let mut parent: HashMap<i64, i64> = HashMap::new();
    let mut mesh_geometry: Vec<(i64, i64)> = Vec::new(); // (model, geometry)
    let mut model_materials: HashMap<i64, Vec<i64>> = HashMap::new();
    if let Some(connections) = top("Connections") {
        for n in connections.children.iter().filter(|n| n.name == "C" && n.str(0) == Some("OO")) {
            let (Some(child), Some(to)) = (n.int(1), n.int(2)) else { continue };
            if models.contains_key(&child) && (models.contains_key(&to) || to == 0) {
                parent.insert(child, to);
            } else if geometry.contains_key(&child) && models.contains_key(&to) {
                mesh_geometry.push((to, child));
            } else if materials.contains_key(&child) && models.contains_key(&to) {
                model_materials.entry(to).or_default().push(child);
            }
        }
    }
    ensure!(!mesh_geometry.is_empty(), "the FBX file has no meshes");

    let is_bone = |id: i64| models.get(&id).is_some_and(|m| matches!(m.str(2), Some("LimbNode") | Some("Limb") | Some("Root")));
    let local = |id: i64| models.get(&id).map_or(DMat4::IDENTITY, |m| local_matrix(m));
    let global = |mut id: i64| {
        let mut m = DMat4::IDENTITY;
        for _ in 0..256 {
            m = local(id) * m;
            match parent.get(&id) {
                Some(&p) if p != 0 => id = p,
                _ => break,
            }
        }
        m
    };

    let mut lod = Lod { name: "LOD 0".into(), ..Default::default() };
    let mut uvs: Vec<[f32; 2]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let (mut all_normals, mut all_uvs) = (true, true);
    let mut groups: Vec<(String, Vec<u32>)> = Vec::new();

    for (model, geo_id) in mesh_geometry {
        let geo = geometry[&geo_id];
        let xf = reflect * global(model);
        let normal_xf = xf.inverse().transpose();
        let verts = geo.child("Vertices").map(|n| n.floats()).unwrap_or(&[]);
        let poly = geo.child("PolygonVertexIndex").map(|n| n.ints()).unwrap_or(&[]);
        if verts.len() < 3 || poly.is_empty() {
            continue;
        }
        let points: Vec<DVec3> = verts.chunks_exact(3).map(|v| xf.transform_point3(DVec3::new(v[0], v[1], v[2])) * unit).collect();

        // A layer element is a list of values plus how they map to the mesh.
        struct Layer<'a> {
            values: &'a [f64],
            index: Option<&'a [i64]>,
            by_corner: bool,
            by_vertex: bool,
            by_polygon: bool,
            all_same: bool,
        }
        let layer = |element: &str, values: &str, index: &str| -> Option<Layer> {
            let e = geo.child(element)?;
            let mapping = e.child("MappingInformationType").and_then(|n| n.str(0)).unwrap_or("");
            let reference = e.child("ReferenceInformationType").and_then(|n| n.str(0)).unwrap_or("");
            Some(Layer {
                values: e.child(values)?.floats(),
                index: (reference == "IndexToDirect" || reference == "Index").then(|| e.child(index).map(|n| n.ints())).flatten(),
                by_corner: mapping == "ByPolygonVertex",
                by_vertex: mapping == "ByVertice" || mapping == "ByVertex",
                by_polygon: mapping == "ByPolygon",
                all_same: mapping == "AllSame",
            })
        };
        let normal_layer = layer("LayerElementNormal", "Normals", "NormalsIndex");
        let uv_layer = layer("LayerElementUV", "UV", "UVIndex");
        let material_ids: Vec<i64> = geo
            .child("LayerElementMaterial")
            .and_then(|e| e.child("Materials"))
            .map(|n| n.ints().to_vec())
            .unwrap_or_default();
        let material_all_same = geo
            .child("LayerElementMaterial")
            .and_then(|e| e.child("MappingInformationType"))
            .and_then(|n| n.str(0))
            == Some("AllSame");
        let model_mats: Vec<String> =
            model_materials.get(&model).into_iter().flatten().map(|id| materials[id].clone()).collect();
        let material_name = |slot: i64| -> String {
            model_mats.get(slot.max(0) as usize).cloned().unwrap_or_else(|| if model_mats.is_empty() { "(no material)".into() } else { "Material".into() })
        };

        // Pick the value of a layer for a corner, vertex or polygon.
        let pick = |l: &Layer, corner: usize, vertex: usize, polygon: usize, width: usize| -> Option<Vec<f64>> {
            let slot = if l.by_corner {
                corner
            } else if l.by_vertex {
                vertex
            } else if l.by_polygon {
                polygon
            } else if l.all_same {
                0
            } else {
                return None;
            };
            let at = match l.index {
                Some(ix) => *ix.get(slot)? as usize,
                None => slot,
            };
            l.values.get(at * width..at * width + width).map(|v| v.to_vec())
        };

        let mut cache: HashMap<(usize, i64, i64), u32> = HashMap::new();
        let mut polygon = 0usize;
        let mut corners: Vec<u32> = Vec::new();
        let mut poly_material = 0i64;
        let mut pending: Vec<(String, [u32; 3])> = Vec::new();
        for (corner, &raw) in poly.iter().enumerate() {
            let last = raw < 0;
            let vertex = if last { !raw } else { raw } as usize;
            ensure!(vertex < points.len(), "polygon refers to a missing vertex");
            let n = normal_layer.as_ref().and_then(|l| pick(l, corner, vertex, polygon, 3));
            let t = uv_layer.as_ref().and_then(|l| pick(l, corner, vertex, polygon, 2));
            all_normals &= n.is_some();
            all_uvs &= t.is_some();
            // Corners with the same position, normal and UV share a vertex.
            let key = (
                vertex,
                n.as_ref().map_or(0, |n| ((n[0] * 1000.0) as i64) << 40 ^ ((n[1] * 1000.0) as i64) << 20 ^ (n[2] * 1000.0) as i64),
                t.as_ref().map_or(0, |t| ((t[0] * 100_000.0) as i64) << 32 ^ (t[1] * 100_000.0) as i64),
            );
            let index = *cache.entry(key).or_insert_with(|| {
                let p = points[vertex];
                lod.positions.push([p.x as f32, p.y as f32, p.z as f32]);
                let nv = n.map_or(DVec3::Z, |n| (normal_xf.transform_vector3(DVec3::new(n[0], n[1], n[2]))).normalize_or_zero());
                normals.push([nv.x as f32, nv.y as f32, nv.z as f32]);
                uvs.push(t.map_or([0.0; 2], |t| [t[0] as f32, 1.0 - t[1] as f32]));
                lod.positions.len() as u32 - 1
            });
            corners.push(index);
            if corners.len() == 1 {
                poly_material = if material_all_same { *material_ids.first().unwrap_or(&0) } else { *material_ids.get(polygon).unwrap_or(&0) };
            }
            if last {
                for k in 1..corners.len().saturating_sub(1) {
                    // The reflection flips the winding.
                    pending.push((material_name(poly_material), [corners[0], corners[k + 1], corners[k]]));
                }
                corners.clear();
                polygon += 1;
            }
        }
        for (material, tri) in pending {
            let at = match groups.iter().position(|g| g.0 == material) {
                Some(i) => i,
                None => {
                    groups.push((material, Vec::new()));
                    groups.len() - 1
                }
            };
            groups[at].1.extend(tri);
        }
    }

    for (material, indices) in groups {
        lod.sections.push(Section { material, material_path: String::new(), first_index: lod.indices.len(), index_count: indices.len() });
        lod.indices.extend(indices);
    }
    ensure!(!lod.indices.is_empty(), "the FBX file has no faces");
    if all_normals {
        lod.normals = normals;
    }
    if all_uvs {
        lod.uvs.push(uvs);
    }
    finish_lod(&mut lod)?;

    // Bones, ordered so parents come first.
    let mut bone_ids: Vec<i64> = models.keys().copied().filter(|&id| is_bone(id)).collect();
    bone_ids.sort_unstable();
    let mut ordered: Vec<i64> = Vec::new();
    while ordered.len() < bone_ids.len() {
        let before = ordered.len();
        for &id in &bone_ids {
            let ready = parent.get(&id).filter(|p| is_bone(**p)).map_or(true, |p| ordered.contains(p));
            if ready && !ordered.contains(&id) {
                ordered.push(id);
            }
        }
        if ordered.len() == before {
            break; // a loop in the hierarchy
        }
    }
    let global_of = |id: i64| reflect * global(id) * reflect;
    let mut bones = Vec::new();
    for &id in &ordered {
        let parent_bone = parent.get(&id).copied().filter(|&p| is_bone(p));
        let parent_index = parent_bone.and_then(|p| ordered.iter().position(|&o| o == p)).map_or(-1, |i| i as i32);
        let m = match parent_bone {
            Some(p) => global_of(p).inverse() * global_of(id),
            None => global_of(id),
        };
        let (s, r, t) = m.to_scale_rotation_translation();
        let node = models[&id];
        bones.push(Bone {
            name: clean(node.str(1).unwrap_or("Bone")),
            parent: parent_index,
            position: [t.x as f32 * unit as f32, t.y as f32 * unit as f32, t.z as f32 * unit as f32],
            rotation: [r.x as f32, r.y as f32, r.z as f32, r.w as f32],
            scale: [s.x as f32, s.y as f32, s.z as f32],
        });
    }
    Ok(Model { name: name.to_owned(), format: format!("FBX {version}"), lods: vec![lod], bones })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a node that starts at `start` in the file.
    fn node(start: usize, name: &str, props: Vec<Vec<u8>>, children: Vec<(&str, Vec<Vec<u8>>)>) -> Vec<u8> {
        let plist: Vec<u8> = props.concat();
        let mut out = vec![0u8; 4];
        out.extend((props.len() as u32).to_le_bytes());
        out.extend((plist.len() as u32).to_le_bytes());
        out.push(name.len() as u8);
        out.extend(name.bytes());
        out.extend(plist);
        let mut at = start + out.len();
        for (child, child_props) in children {
            let c = node(at, child, child_props, vec![]);
            at += c.len();
            out.extend(c);
        }
        let end = (start + out.len()) as u32;
        out[..4].copy_from_slice(&end.to_le_bytes());
        out
    }

    fn s(v: &str) -> Vec<u8> {
        let mut o = vec![b'S'];
        o.extend((v.len() as u32).to_le_bytes());
        o.extend(v.bytes());
        o
    }
    fn l(v: i64) -> Vec<u8> {
        let mut o = vec![b'L'];
        o.extend(v.to_le_bytes());
        o
    }
    fn darr(v: &[f64]) -> Vec<u8> {
        let mut o = vec![b'd'];
        o.extend((v.len() as u32).to_le_bytes());
        o.extend(0u32.to_le_bytes());
        o.extend((v.len() as u32 * 8).to_le_bytes());
        for x in v {
            o.extend(x.to_le_bytes());
        }
        o
    }
    fn iarr(v: &[i32]) -> Vec<u8> {
        let mut o = vec![b'i'];
        o.extend((v.len() as u32).to_le_bytes());
        o.extend(0u32.to_le_bytes());
        o.extend((v.len() as u32 * 4).to_le_bytes());
        for x in v {
            o.extend(x.to_le_bytes());
        }
        o
    }

    #[test]
    fn triangle() {
        let mut file = MAGIC.to_vec();
        file.extend([0x1a, 0]);
        file.extend(7400u32.to_le_bytes());
        // Objects with a geometry and a model, as nested nodes.
        let start = file.len();
        let objects_header = 13 + "Objects".len();
        let geo_at = start + objects_header;
        let geo = node(geo_at, "Geometry", vec![l(10), s("tri"), s("Mesh")], vec![
            ("Vertices", vec![darr(&[0., 0., 0., 1., 0., 0., 0., 1., 0.])]),
            ("PolygonVertexIndex", vec![iarr(&[0, 1, -3])]),
        ]);
        let model = node(geo_at + geo.len(), "Model", vec![l(20), s("tri"), s("Mesh")], vec![]);
        let mut objects = vec![0u8; 4];
        objects.extend(0u32.to_le_bytes());
        objects.extend(0u32.to_le_bytes());
        objects.push(7);
        objects.extend(b"Objects");
        objects.extend(&geo);
        objects.extend(&model);
        let end = (start + objects.len()) as u32;
        objects[..4].copy_from_slice(&end.to_le_bytes());
        file.extend(&objects);
        let conn_at = file.len();
        let conn_header = 13 + "Connections".len();
        let c = node(conn_at + conn_header, "C", vec![s("OO"), l(10), l(20)], vec![]);
        let mut connections = vec![0u8; 4];
        connections.extend(0u32.to_le_bytes());
        connections.extend(0u32.to_le_bytes());
        connections.push(11);
        connections.extend(b"Connections");
        connections.extend(&c);
        let end = (conn_at + connections.len()) as u32;
        connections[..4].copy_from_slice(&end.to_le_bytes());
        file.extend(&connections);
        file.extend([0u8; 13]);
        let m = parse(&file, "t").unwrap();
        assert_eq!(m.lods[0].positions.len(), 3);
        assert_eq!(m.lods[0].indices.len(), 3);
    }
}

#[cfg(test)]
mod sample {
    #[test]
    fn reads_sample_if_provided() {
        let Ok(path) = std::env::var("FBX_SAMPLE") else { return };
        let m = super::parse(&std::fs::read(path).unwrap(), "s").unwrap();
        let l = &m.lods[0];
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for p in &l.positions {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        println!("bounds {lo:?} {hi:?}");
        for b in &m.bones {
            println!("{} parent {} pos {:?} rot {:?} scale {:?}", b.name, b.parent, b.position, b.rotation, b.scale);
        }
        for s in &l.sections {
            let x: f32 = l.indices[s.first_index..s.first_index + s.index_count].iter().map(|&i| l.positions[i as usize][0]).sum::<f32>() / s.index_count as f32;
            println!("{} mean x {x}", s.material);
        }
    }
}
