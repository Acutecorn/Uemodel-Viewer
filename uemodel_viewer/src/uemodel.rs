//! Reader for `.uemodel` files (UEFormat, https://github.com/h4lfheart/UEFormat).
//!
//! Supports file versions 4 and newer: the chunked layout (4..=9) and the
//! attribute-set layout (10), optionally GZIP or ZSTD compressed.
//! Coordinates are returned exactly as stored (Unreal: Z up, left handed, cm).

use anyhow::{anyhow, bail, ensure, Context, Result};
use std::io::Read;

const LOD_RESTRUCTURE: u8 = 4;
const MATERIAL_PATH: u8 = 6;
const ATTRIBUTE_RESTRUCTURE: u8 = 10;
const LATEST: u8 = 10;

#[derive(Default)]
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Model {
    pub name: String,
    /// What to show in the UI, such as "UEFormat v10".
    pub format: String,
    pub lods: Vec<Lod>,
    pub bones: Vec<Bone>,
}

#[derive(Default)]
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Lod {
    pub name: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<Vec<[f32; 2]>>,
    pub indices: Vec<u32>,
    pub colors: Vec<(String, Vec<[u8; 4]>)>,
    pub sections: Vec<Section>,
    /// Skin weights per vertex as (bone index, weight). Empty when the format
    /// was read without them; only sending to Blender uses them.
    pub skin: Vec<Vec<(u16, f32)>>,
}

/// A range of the index buffer drawn with one material.
#[derive(Clone)]
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Section {
    pub material: String,
    /// Unreal object path of the material, empty before file version 6.
    pub material_path: String,
    pub first_index: usize,
    pub index_count: usize,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Bone {
    pub name: String,
    pub parent: i32,
    /// Relative to the parent bone.
    pub position: [f32; 3],
    /// Quaternion x, y, z, w, relative to the parent bone.
    pub rotation: [f32; 4],
    /// Always 1 before file version 10, which does not store it.
    pub scale: [f32; 3],
}

struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        ensure!(n <= self.data.len(), "file is truncated or corrupt");
        let (head, tail) = self.data.split_at(n);
        self.data = tail;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into()?))
    }

    fn len(&mut self) -> Result<usize> {
        usize::try_from(self.i32()?).map_err(|_| anyhow!("negative length in file"))
    }

    fn string(&mut self) -> Result<String> {
        let n = self.len()?;
        let bytes = self.take(n)?;
        Ok(String::from_utf8_lossy(bytes).trim_end_matches('\0').to_owned())
    }

    /// `count` fixed-size records. The size is checked before anything is allocated.
    fn records<const N: usize>(&mut self, count: usize) -> Result<impl Iterator<Item = [u8; N]> + 'a> {
        let size = count.checked_mul(N).context("array size overflow")?;
        Ok(self.take(size)?.chunks_exact(N).map(|c| c.try_into().unwrap()))
    }

    fn floats<const N: usize>(&mut self, count: usize) -> Result<Vec<[f32; N]>> {
        let size = count.checked_mul(N * 4).context("array size overflow")?;
        Ok(self
            .take(size)?
            .chunks_exact(N * 4)
            .map(|c| std::array::from_fn(|i| f32::from_le_bytes(c[i * 4..i * 4 + 4].try_into().unwrap())))
            .collect())
    }
}

pub fn parse(bytes: &[u8]) -> Result<Model> {
    let mut r = Reader { data: bytes };
    ensure!(r.take(8).ok() == Some(b"UEFORMAT".as_slice()), "not a UEFORMAT file");
    let kind = r.string()?;
    ensure!(kind == "UEMODEL", "this is a {kind} file, not a UEMODEL");
    let version = r.u8()?;
    ensure!(
        (LOD_RESTRUCTURE..=LATEST).contains(&version),
        "unsupported UEFormat version {version} (supported: {LOD_RESTRUCTURE} to {LATEST})"
    );
    let name = r.string()?;
    if version >= ATTRIBUTE_RESTRUCTURE {
        r.string()?; // object path
    }

    let decompressed;
    if r.u8()? != 0 {
        let method = r.string()?;
        let size = r.len()?;
        r.i32()?; // compressed size
        decompressed = decompress(&method, r.data, size)?;
        r = Reader { data: &decompressed };
    }

    let mut model = Model { name, format: format!("UEFormat v{version}"), ..Default::default() };
    if version >= ATTRIBUTE_RESTRUCTURE {
        for_each_attribute(&mut r, |key, a| {
            match key {
                "LODS" => {
                    for _ in 0..a.len()? {
                        let mut lod = Lod { name: a.string()?, ..Default::default() };
                        for_each_attribute(a, |key, a| {
                            let count = a.len()?;
                            read_lod_array(&mut lod, key, count, a, version)
                        })?;
                        model.lods.push(lod);
                    }
                }
                "SKELETON" => for_each_attribute(a, |key, a| {
                    if key == "BONES" {
                        let count = a.len()?;
                        read_bones(&mut model.bones, count, a, version)?;
                    }
                    Ok(())
                })?,
                _ => {}
            }
            Ok(())
        })?;
    } else {
        for_each_chunk(&mut r, |key, count, c| {
            match key {
                "LODS" => {
                    for _ in 0..count {
                        let mut lod = Lod { name: c.string()?, ..Default::default() };
                        let size = c.len()?;
                        let mut body = Reader { data: c.take(size)? };
                        for_each_chunk(&mut body, |key, count, c| read_lod_array(&mut lod, key, count, c, version))?;
                        model.lods.push(lod);
                    }
                }
                "SKELETON" => for_each_chunk(c, |key, count, c| {
                    if key == "BONES" {
                        read_bones(&mut model.bones, count, c, version)?;
                    }
                    Ok(())
                })?,
                _ => {}
            }
            Ok(())
        })?;
    }

    for lod in &mut model.lods {
        finish_lod(lod).with_context(|| format!("invalid mesh data in {}", lod.name))?;
    }
    model.lods.retain(|l| !l.positions.is_empty() && !l.indices.is_empty());
    ensure!(!model.lods.is_empty(), "the file contains no mesh geometry");
    Ok(model)
}

fn decompress(method: &str, data: &[u8], size: usize) -> Result<Vec<u8>> {
    ensure!(size <= 1 << 30, "uncompressed size is implausibly large");
    let mut out = Vec::new();
    let limit = size as u64 + 1;
    match method {
        "GZIP" => {
            flate2::read::GzDecoder::new(data).take(limit).read_to_end(&mut out)?;
        }
        "ZSTD" => {
            ruzstd::StreamingDecoder::new(data)
                .map_err(|e| anyhow!("bad ZSTD data: {e}"))?
                .take(limit)
                .read_to_end(&mut out)?;
        }
        other => bail!("unknown compression type {other}"),
    }
    ensure!(out.len() == size, "decompressed size does not match the header");
    Ok(out)
}

/// Version 10: `count`, then `name, byte size, data` for each attribute.
fn for_each_attribute<'a>(r: &mut Reader<'a>, mut f: impl FnMut(&str, &mut Reader<'a>) -> Result<()>) -> Result<()> {
    for _ in 0..r.len()? {
        let name = r.string()?;
        let size = r.len()?;
        let mut body = Reader { data: r.take(size)? };
        f(&name, &mut body).with_context(|| format!("while reading {name}"))?;
    }
    Ok(())
}

/// Versions 4..=9: `name, element count, byte size, data` until the end.
fn for_each_chunk<'a>(r: &mut Reader<'a>, mut f: impl FnMut(&str, usize, &mut Reader<'a>) -> Result<()>) -> Result<()> {
    while !r.is_empty() {
        let name = r.string()?;
        let count = r.len()?;
        let size = r.len()?;
        let mut body = Reader { data: r.take(size)? };
        f(&name, count, &mut body).with_context(|| format!("while reading {name}"))?;
    }
    Ok(())
}

/// Unknown or unused arrays (tangents, weights, morph targets) are ignored.
fn read_lod_array(lod: &mut Lod, key: &str, count: usize, r: &mut Reader, version: u8) -> Result<()> {
    match key {
        "VERTICES" => lod.positions = r.floats::<3>(count)?,
        // Stored as binormal sign followed by the normal.
        "NORMALS" => lod.normals = r.floats::<4>(count)?.iter().map(|n| [n[1], n[2], n[3]]).collect(),
        "INDICES" => lod.indices = r.records::<4>(count)?.map(u32::from_le_bytes).collect(),
        "TEXCOORDS" => {
            for _ in 0..count {
                if version >= ATTRIBUTE_RESTRUCTURE {
                    r.string()?; // channel name
                }
                let n = r.len()?;
                lod.uvs.push(r.floats::<2>(n)?);
            }
        }
        "VERTEXCOLORS" => {
            for _ in 0..count {
                let name = r.string()?;
                let n = r.len()?;
                lod.colors.push((name, r.records::<4>(n)?.collect()));
            }
        }
        "MATERIALS" => {
            for _ in 0..count {
                let material = r.string()?;
                let material_path = if version >= MATERIAL_PATH { r.string()? } else { String::new() };
                let first_index = r.len()?;
                let faces = r.len()?;
                lod.sections.push(Section { material, material_path, first_index, index_count: faces.saturating_mul(3) });
            }
        }
        _ => {}
    }
    Ok(())
}

fn read_bones(bones: &mut Vec<Bone>, count: usize, r: &mut Reader, version: u8) -> Result<()> {
    for _ in 0..count {
        let name = r.string()?;
        let parent = r.i32()?;
        let position = r.floats::<3>(1)?[0];
        let rotation = r.floats::<4>(1)?[0];
        let scale = if version >= ATTRIBUTE_RESTRUCTURE { r.floats::<3>(1)?[0] } else { [1.0; 3] };
        bones.push(Bone { name, parent, position, rotation, scale });
    }
    Ok(())
}

/// Validate everything the renderer indexes with, so bad files cannot reach the GPU.
pub(crate) fn finish_lod(lod: &mut Lod) -> Result<()> {
    let vertices = lod.positions.len();
    ensure!(lod.indices.len() % 3 == 0, "index count is not a multiple of 3");
    ensure!(lod.indices.iter().all(|&i| (i as usize) < vertices), "vertex index out of range");
    ensure!(lod.positions.iter().flatten().all(|v| v.is_finite()), "non-finite vertex position");

    if lod.normals.len() != vertices {
        lod.normals = smooth_normals(&lod.positions, &lod.indices);
    }
    lod.uvs.retain(|uv| uv.len() == vertices);
    lod.colors.retain(|(_, c)| c.len() == vertices);

    let total = lod.indices.len();
    for s in &mut lod.sections {
        s.first_index = s.first_index.min(total);
        s.index_count = s.index_count.min(total - s.first_index);
    }
    if lod.sections.is_empty() {
        lod.sections.push(Section { material: "(no material)".into(), material_path: String::new(), first_index: 0, index_count: total });
    }
    Ok(())
}

fn smooth_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut sums = vec![glam::Vec3::ZERO; positions.len()];
    for t in indices.chunks_exact(3) {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| glam::Vec3::from(positions[i as usize]));
        // Unreal is left handed, so the outward normal is (c - a) x (b - a).
        let n = (c - a).cross(b - a);
        for &i in t {
            sums[i as usize] += n;
        }
    }
    sums.into_iter().map(|n| n.normalize_or_zero().to_array()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(out: &mut Vec<u8>, v: &str) {
        out.extend((v.len() as i32).to_le_bytes());
        out.extend(v.as_bytes());
    }
    fn i(out: &mut Vec<u8>, v: i32) {
        out.extend(v.to_le_bytes());
    }
    fn attribute(out: &mut Vec<u8>, name: &str, data: &[u8]) {
        s(out, name);
        i(out, data.len() as i32);
        out.extend(data);
    }

    /// One triangle in the version 10 layout.
    fn triangle(compression: Option<&str>, indices: [i32; 3]) -> Vec<u8> {
        let mut vertices = Vec::new();
        i(&mut vertices, 3);
        for v in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0] {
            vertices.extend(v.to_le_bytes());
        }
        let mut index = Vec::new();
        i(&mut index, 3);
        indices.iter().for_each(|&v| i(&mut index, v));

        let mut lod = Vec::new();
        i(&mut lod, 1); // one LOD
        s(&mut lod, "LOD0");
        i(&mut lod, 2); // two attributes
        attribute(&mut lod, "VERTICES", &vertices);
        attribute(&mut lod, "INDICES", &index);
        let mut body = Vec::new();
        i(&mut body, 1);
        attribute(&mut body, "LODS", &lod);

        let mut file = b"UEFORMAT".to_vec();
        s(&mut file, "UEMODEL");
        file.push(10);
        s(&mut file, "tri");
        s(&mut file, "/Game/tri");
        file.push(compression.is_some() as u8);
        if let Some(method) = compression {
            let mut gz = flate2::write::GzEncoder::new(Vec::new(), Default::default());
            std::io::Write::write_all(&mut gz, &body).unwrap();
            let packed = gz.finish().unwrap();
            s(&mut file, method);
            i(&mut file, body.len() as i32);
            i(&mut file, packed.len() as i32);
            file.extend(packed);
        } else {
            file.extend(body);
        }
        file
    }

    #[test]
    fn reads_version_10_plain_and_gzip() {
        for compression in [None, Some("GZIP")] {
            let model = parse(&triangle(compression, [0, 1, 2])).unwrap();
            assert_eq!(model.lods[0].positions.len(), 3);
            assert_eq!(model.lods[0].indices, [0, 1, 2]);
            assert_eq!(model.lods[0].sections[0].index_count, 3);
        }
    }

    #[test]
    fn reads_version_10_bones_with_scale() {
        let mut bones = Vec::new();
        i(&mut bones, 2);
        for (name, parent) in [("root", -1), ("child", 0)] {
            s(&mut bones, name);
            i(&mut bones, parent);
            // position, rotation, scale
            for v in [1.0f32, 2.0, 3.0, 0.0, 0.0, 0.0, 1.0, 4.0, 5.0, 6.0] {
                bones.extend(v.to_le_bytes());
            }
        }
        let mut data = Reader { data: &bones };
        let mut out = Vec::new();
        let count = data.len().unwrap();
        read_bones(&mut out, count, &mut data, 10).unwrap();
        assert!(data.is_empty());
        assert_eq!((out[1].parent, out[1].scale), (0, [4.0, 5.0, 6.0]));
    }

    #[test]
    fn rejects_bad_input_without_panicking() {
        assert!(parse(&triangle(None, [0, 1, 9])).is_err());
        let good = triangle(None, [0, 1, 2]);
        for len in 0..good.len() {
            assert!(parse(&good[..len]).is_err());
        }
    }

    /// `UEMODEL_SAMPLE=path cargo test -- --nocapture` prints a summary of a real file.
    #[test]
    fn reads_sample_if_provided() {
        let Ok(path) = std::env::var("UEMODEL_SAMPLE") else { return };
        let model = parse(&std::fs::read(path).unwrap()).unwrap();
        println!("{} {} bones={}", model.name, model.format, model.bones.len());
        for lod in &model.lods {
            println!(
                "{}: verts={} tris={} uv_channels={} color_layers={:?}",
                lod.name,
                lod.positions.len(),
                lod.indices.len() / 3,
                lod.uvs.len(),
                lod.colors.iter().map(|c| &c.0).collect::<Vec<_>>()
            );
            for s in &lod.sections {
                println!("   {} {} first={} count={}", s.material, s.material_path, s.first_index, s.index_count);
            }
        }
    }
}
