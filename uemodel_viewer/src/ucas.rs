//! Reader for unencrypted IoStore containers (`.utoc` + `.ucas`) that carry
//! cooked Unreal Engine 4.26 style skeletal meshes, as found in packaged mods.
//!
//! The whole `.ucas` is kept in memory so other models of the same container
//! can be opened later without reading the file again.
//!
//! The layout follows the open source CUE4Parse project (Apache-2.0).
//! Only what the viewer needs is read: vertices, faces, UVs, normals, vertex
//! colors, materials (by slot name) and the skeleton of LOD 0.
//! Not supported: compressed with Oodle, encrypted containers, meshes whose
//! data is streamed from a separate bulk chunk, static meshes.

use crate::uemodel::{finish_lod, Bone, Lod, Model, Section};
use anyhow::{anyhow, bail, ensure, Context, Result};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 16] = b"-==--==--==--==-";
const FLAG_ENCRYPTED: u8 = 2;
const CHUNK_EXPORT_BUNDLE: u8 = 2;

struct Block {
    offset: u64,
    compressed: u32,
    uncompressed: u32,
    method: u8,
}

struct Toc {
    block_size: u64,
    /// (offset, length) in the uncompressed stream, one per chunk.
    chunks: Vec<(u64, u64)>,
    chunk_types: Vec<u8>,
    blocks: Vec<Block>,
    methods: Vec<String>,
    /// (virtual path, chunk index)
    files: Vec<(String, usize)>,
}

/// A model found in a container.
#[derive(Clone, Debug)]
pub struct ModelEntry {
    /// Path inside the container without extension, such as `Models/lilytest1`.
    pub name: String,
    chunk: usize,
}

pub struct Container {
    pub path: PathBuf,
    data: Vec<u8>,
    toc: Toc,
    pub models: Vec<ModelEntry>,
    /// Packages that look like meshes but could not be offered.
    pub skipped: Vec<String>,
}

struct Cur<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Cur<'a> {
    fn new(d: &'a [u8], p: usize) -> Self {
        Self { d, p }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.p.checked_add(n).filter(|&e| e <= self.d.len()).ok_or_else(|| anyhow!("data is truncated or corrupt"))?;
        let s = &self.d[self.p..end];
        self.p = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn i16(&mut self) -> Result<i16> {
        Ok(i16::from_le_bytes(self.take(2)?.try_into()?))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into()?))
    }
    /// A count that must fit in what is left of the data.
    fn count(&mut self, item: usize) -> Result<usize> {
        let n = self.i32()?;
        ensure!(n >= 0 && (n as usize).saturating_mul(item.max(1)) <= self.d.len() - self.p, "bad array size");
        Ok(n as usize)
    }
    fn fstring(&mut self) -> Result<String> {
        let n = self.i32()?;
        if n >= 0 {
            let b = self.take(n as usize)?;
            Ok(String::from_utf8_lossy(b.strip_suffix(&[0]).unwrap_or(b)).into_owned())
        } else {
            let b = self.take((-(n as i64)) as usize * 2)?;
            let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            Ok(String::from_utf16_lossy(&u).trim_end_matches('\0').to_owned())
        }
    }
}

fn be40(b: &[u8]) -> u64 {
    b.iter().fold(0, |a, &x| (a << 8) | x as u64)
}

fn le(b: &[u8]) -> u64 {
    b.iter().rev().fold(0, |a, &x| (a << 8) | x as u64)
}

fn parse_toc(t: &[u8]) -> Result<Toc> {
    ensure!(t.len() >= 144 && &t[..16] == MAGIC, "not an IoStore table of contents (.utoc)");
    let version = t[16];
    ensure!((2..=3).contains(&version), "IoStore container version {version} is not supported");
    let mut c = Cur::new(t, 20);
    let header = c.u32()? as usize;
    let entries = c.u32()? as usize;
    let blocks = c.u32()? as usize;
    let block_entry = c.u32()? as usize;
    let method_count = c.u32()? as usize;
    let method_len = c.u32()? as usize;
    let block_size = c.u32()? as u64;
    let dir_size = c.u32()? as usize;
    let partitions = c.u32()?;
    let flags = t[80];
    ensure!(flags & FLAG_ENCRYPTED == 0, "this container is encrypted; only unencrypted containers can be read");
    ensure!(partitions <= 1, "containers split into several .ucas files are not supported");
    ensure!(block_entry == 12 && block_size > 0, "unexpected container layout");
    ensure!(entries < 1 << 24 && blocks < 1 << 26, "container header looks corrupt");

    let mut c = Cur::new(t, header);
    let ids = c.take(entries * 12)?;
    let chunk_types: Vec<u8> = ids.chunks_exact(12).map(|i| i[11]).collect();
    let ol = c.take(entries * 10)?;
    let chunks: Vec<(u64, u64)> = ol.chunks_exact(10).map(|b| (be40(&b[..5]), be40(&b[5..]))).collect();
    let raw = c.take(blocks * 12)?;
    let blocks: Vec<Block> = raw
        .chunks_exact(12)
        .map(|b| Block { offset: le(&b[..5]), compressed: le(&b[5..8]) as u32, uncompressed: le(&b[8..11]) as u32, method: b[11] })
        .collect();
    let mut methods = Vec::new();
    for _ in 0..method_count {
        let n = c.take(method_len)?;
        let end = n.iter().position(|&b| b == 0).unwrap_or(n.len());
        methods.push(String::from_utf8_lossy(&n[..end]).into_owned());
    }
    if flags & 4 != 0 {
        // Signed containers carry hashes before the directory index.
        let n = c.u32()? as usize;
        c.take(n * 2 + n * 20)?;
        c.take(blocks.len() * 20)?;
    }
    let mut files = Vec::new();
    if flags & 8 != 0 && dir_size > 0 {
        let mut d = Cur::new(c.take(dir_size)?, 0);
        let _mount = d.fstring()?;
        let n = d.count(16)?;
        let dirs: Vec<[u32; 4]> = (0..n).map(|_| Ok([d.u32()?, d.u32()?, d.u32()?, d.u32()?])).collect::<Result<_>>()?;
        let n = d.count(12)?;
        let file_entries: Vec<[u32; 3]> = (0..n).map(|_| Ok([d.u32()?, d.u32()?, d.u32()?])).collect::<Result<_>>()?;
        let n = d.count(4)?;
        let strings: Vec<String> = (0..n).map(|_| d.fstring()).collect::<Result<_>>()?;
        const NONE: u32 = u32::MAX;
        let name = |i: u32| strings.get(i as usize).cloned().unwrap_or_default();
        // Walk the tree with an explicit stack; a loop in a corrupt file ends at the guard.
        let mut stack = vec![(0u32, String::new())];
        let mut guard = 0usize;
        while let Some((dir, prefix)) = stack.pop() {
            guard += 1;
            ensure!(guard <= dirs.len() + 1, "directory index is corrupt");
            let Some(e) = dirs.get(dir as usize) else { continue };
            let mut file = e[3];
            let mut inner = 0;
            while file != NONE && inner <= file_entries.len() {
                let Some(f) = file_entries.get(file as usize) else { break };
                files.push((format!("{prefix}{}", name(f[0])), f[2] as usize));
                file = f[1];
                inner += 1;
            }
            let mut child = e[1];
            let mut inner = 0;
            while child != NONE && inner <= dirs.len() {
                let Some(ce) = dirs.get(child as usize) else { break };
                stack.push((child, format!("{prefix}{}/", name(ce[0]))));
                child = ce[2];
                inner += 1;
            }
        }
    }
    Ok(Toc { block_size, chunks, chunk_types, blocks, methods, files })
}

impl Toc {
    /// Read `len` bytes of chunk `index` starting at `start`.
    fn read(&self, data: &[u8], index: usize, start: u64, len: u64) -> Result<Vec<u8>> {
        let &(offset, total) = self.chunks.get(index).ok_or_else(|| anyhow!("no such chunk"))?;
        ensure!(start + len <= total, "read past the end of the chunk");
        let (from, to) = (offset + start, offset + start + len);
        let mut out = Vec::with_capacity(len as usize);
        if len == 0 {
            return Ok(out);
        }
        for b in (from / self.block_size)..=((to - 1) / self.block_size) {
            let block = self.blocks.get(b as usize).ok_or_else(|| anyhow!("block table is corrupt"))?;
            let at = block.offset as usize;
            let raw = data.get(at..at + block.compressed as usize).ok_or_else(|| anyhow!("the .ucas is shorter than its table of contents says"))?;
            let plain: std::borrow::Cow<[u8]> = if block.method == 0 {
                raw.into()
            } else {
                let name = self.methods.get(block.method as usize - 1).map(|s| s.as_str()).unwrap_or("?");
                if name.eq_ignore_ascii_case("zlib") {
                    let mut v = Vec::with_capacity(block.uncompressed as usize);
                    std::io::Read::read_to_end(&mut flate2::read::ZlibDecoder::new(raw), &mut v).context("zlib block is corrupt")?;
                    v.into()
                } else {
                    bail!("this container uses {name} compression, which is not supported");
                }
            };
            let block_start = b * self.block_size;
            let s = from.saturating_sub(block_start) as usize;
            let e = ((to - block_start) as usize).min(plain.len());
            out.extend_from_slice(plain.get(s..e).ok_or_else(|| anyhow!("block is shorter than expected"))?);
        }
        Ok(out)
    }
}

/// The parts of a zen package header the mesh reader needs.
struct Header {
    names: Vec<String>,
    export_data: usize,
    exports: Vec<(u64, u64)>,
}

fn read_header(d: &[u8]) -> Result<Header> {
    let mut c = Cur::new(d, 24);
    let names_off = c.u32()? as usize;
    let _names_size = c.u32()?;
    let _hash_off = c.u32()?;
    let hash_size = c.u32()? as usize;
    let _import = c.u32()?;
    let export_map = c.u32()? as usize;
    let bundles = c.u32()? as usize;
    let graph = c.u32()? as usize;
    let graph_size = c.u32()? as usize;
    let count = (hash_size / 8).saturating_sub(1);
    let mut n = Cur::new(d, names_off);
    let mut names = Vec::with_capacity(count);
    for _ in 0..count {
        let (b0, b1) = (n.u8()?, n.u8()?);
        let len = (((b0 & 0x7f) as usize) << 8) | b1 as usize;
        if b0 & 0x80 != 0 {
            if n.p % 2 == 1 {
                n.p += 1;
            }
            let raw = n.take(len * 2)?;
            let u: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            names.push(String::from_utf16_lossy(&u));
        } else {
            names.push(String::from_utf8_lossy(n.take(len)?).into_owned());
        }
    }
    ensure!(bundles >= export_map && (bundles - export_map) % 72 == 0, "unexpected export table");
    let mut e = Cur::new(d, export_map);
    let mut exports = Vec::new();
    for _ in 0..(bundles - export_map) / 72 {
        let b = e.take(72)?;
        exports.push((le(&b[0..8]), le(&b[8..16])));
    }
    Ok(Header { names, export_data: graph + graph_size, exports })
}

/// Read the name of the export; numbers add a suffix as Unreal does.
fn fname(c: &mut Cur, names: &[String]) -> Result<String> {
    let (i, n) = (c.u32()?, c.u32()?);
    let base = names.get((i & 0x3fff_ffff) as usize).ok_or_else(|| anyhow!("name index out of range"))?;
    Ok(if n == 0 { base.clone() } else { format!("{base}_{}", n - 1) })
}

fn half(h: u16) -> f32 {
    let (s, e, m) = ((h >> 15) & 1, (h >> 10) & 0x1f, (h & 0x3ff) as f32);
    let v = match e {
        0 => m * 2f32.powi(-24),
        31 => if m == 0.0 { f32::INFINITY } else { f32::NAN },
        _ => (1.0 + m / 1024.0) * 2f32.powi(e as i32 - 15),
    };
    if s == 1 { -v } else { v }
}

/// Skip a tagged property list.
fn skip_properties(c: &mut Cur, names: &[String]) -> Result<()> {
    loop {
        let name = fname(c, names)?;
        if name == "None" {
            return Ok(());
        }
        let kind = fname(c, names)?;
        let size = c.i32()?;
        c.i32()?;
        match kind.as_str() {
            "StructProperty" => {
                fname(c, names)?;
                c.take(16)?;
            }
            "BoolProperty" => {
                c.u8()?;
            }
            "ByteProperty" | "EnumProperty" | "ArrayProperty" => {
                fname(c, names)?;
            }
            "SetProperty" | "MapProperty" => {
                fname(c, names)?;
                fname(c, names)?;
            }
            _ => {}
        }
        if c.u8()? != 0 {
            c.take(16)?;
        }
        ensure!(size >= 0, "bad property size");
        c.take(size as usize)?;
    }
}

/// A bulk array: element size, count, then the elements.
fn bulk<'a>(c: &mut Cur<'a>) -> Result<(usize, usize, &'a [u8])> {
    let size = c.i32()?;
    let count = c.i32()?;
    ensure!(size >= 0 && count >= 0, "bad bulk array");
    let (size, count) = (size as usize, count as usize);
    Ok((size, count, c.take(size.checked_mul(count).ok_or_else(|| anyhow!("bad bulk array"))?)?))
}

fn parse_skeletal(d: &[u8], name: &str) -> Result<Model> {
    let h = read_header(d)?;
    let (_, size) = *h.exports.first().ok_or_else(|| anyhow!("package has no exports"))?;
    let end = (h.export_data as u64 + size).min(d.len() as u64) as usize;
    let mut c = Cur::new(&d[..end], h.export_data);
    skip_properties(&mut c, &h.names)?;
    c.i32()?; // has object guid
    let strip = [c.u8()?, c.u8()?];
    ensure!(strip[0] & 1 != 0, "the mesh was not cooked; only cooked meshes can be read");
    c.take(28)?; // bounds

    let count = c.count(8)?;
    let mut slots = Vec::new();
    for _ in 0..count {
        c.i32()?; // material interface
        slots.push(fname(&mut c, &h.names)?);
        if c.i32()? != 0 {
            fname(&mut c, &h.names)?;
        }
        c.take(8 + 16)?; // UV channel info: two flags, four densities
    }

    let count = c.count(12)?;
    let mut raw_bones = Vec::new();
    for _ in 0..count {
        let n = fname(&mut c, &h.names)?;
        raw_bones.push((n, c.i32()?));
    }
    let count = c.count(40)?;
    ensure!(count == raw_bones.len(), "skeleton has mismatched bone data");
    let mut bones = Vec::new();
    for (name, parent) in raw_bones {
        let q = [c.f32()?, c.f32()?, c.f32()?, c.f32()?];
        let p = [c.f32()?, c.f32()?, c.f32()?];
        let s = [c.f32()?, c.f32()?, c.f32()?];
        bones.push(Bone { name, parent, position: p, rotation: q, scale: s });
    }
    let count = c.count(12)?;
    c.take(count * 12)?; // name to index map

    ensure!(c.i32()? != 0, "the mesh has no render data");
    let lods = c.i32()?;
    ensure!(lods >= 1, "the mesh has no LODs");
    c.take(2)?; // strip flags
    let cooked_out = c.i32()?;
    let inlined = c.i32()?;
    ensure!(cooked_out == 0, "LOD 0 was removed when the mod was packaged");
    ensure!(inlined != 0, "this mesh keeps its vertices in a separate bulk file, which is not supported yet");
    let required = c.count(2)?;
    c.take(required * 2)?;

    let section_count = c.count(8)?;
    struct Sec {
        material: usize,
        first: usize,
        triangles: usize,
        base: usize,
        vertices: usize,
    }
    let mut sections = Vec::new();
    for _ in 0..section_count {
        let flags = [c.u8()?, c.u8()?];
        let material = c.i16()?.max(0) as usize;
        let first = c.u32()? as usize;
        let triangles = c.u32()? as usize;
        c.i32()?; // recompute tangents
        c.u8()?; // recompute tangents channel
        c.i32()?; // cast shadow
        let base = c.u32()? as usize;
        let cloth = c.count(4)?;
        for _ in 0..cloth {
            let n = c.count(1)?;
            c.take(n)?;
        }
        let bone_map = c.count(2)?;
        c.take(bone_map * 2)?;
        let vertices = c.u32()? as usize;
        c.i32()?; // max bone influences
        c.i16()?; // cloth object index
        c.take(20)?; // cloth section data
        if flags[1] & 1 == 0 {
            let n = c.count(4)?;
            c.take(n * 4)?;
            let n = c.count(8)?;
            c.take(n * 8)?;
        }
        c.i32()?; // disabled
        sections.push(Sec { material, first, triangles, base, vertices });
    }
    let active = c.count(2)?;
    c.take(active * 2)?;
    c.u32()?; // size of the buffers

    c.take(2)?; // strip flags
    let index_bytes = c.u8()? as usize;
    ensure!(index_bytes == 2 || index_bytes == 4, "unexpected index size {index_bytes}");
    let (_, count, raw) = bulk(&mut c)?;
    let indices: Vec<u32> = if index_bytes == 2 {
        raw.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]]) as u32).collect()
    } else {
        raw.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect()
    };
    ensure!(indices.len() == count, "index buffer is corrupt");

    c.take(8)?; // stride and vertex count
    let (size, count, raw) = bulk(&mut c)?;
    ensure!(size == 12, "unexpected position format");
    let vertex_count = count;
    let positions: Vec<[f32; 3]> = raw
        .chunks_exact(12)
        .map(|b| [0, 4, 8].map(|o| f32::from_le_bytes(b[o..o + 4].try_into().unwrap())))
        .collect();

    c.take(2)?; // strip flags
    let uv_sets = c.count(0)?;
    let n = c.count(0)?;
    ensure!(n == vertex_count, "vertex buffers disagree on the vertex count");
    let full_uv = c.i32()? != 0;
    let high_tangent = c.i32()? != 0;
    let (tsize, tcount, tangents) = bulk(&mut c)?;
    ensure!(tcount == vertex_count && tsize == if high_tangent { 16 } else { 8 }, "unexpected tangent format");
    let (usize_, ucount, uvs_raw) = bulk(&mut c)?;
    let uv_stride = if full_uv { 8 } else { 4 };
    ensure!(uv_sets == 0 || (ucount == vertex_count && usize_ == uv_sets * uv_stride), "unexpected UV format");

    let normals: Vec<[f32; 3]> = tangents
        .chunks_exact(tsize)
        .map(|t| {
            if high_tangent {
                let v = |o: usize| (u16::from_le_bytes([t[o], t[o + 1]]) as f32 - 32767.5) / 32767.5;
                [v(8), v(10), v(12)]
            } else {
                let v = |o: usize| t[o] as f32 / 127.5 - 1.0;
                [v(4), v(5), v(6)]
            }
        })
        .collect();
    let mut uvs: Vec<Vec<[f32; 2]>> = Vec::new();
    for set in 0..uv_sets {
        let mut v = Vec::with_capacity(vertex_count);
        for i in 0..vertex_count {
            let o = i * usize_ + set * uv_stride;
            let b = &uvs_raw[o..o + uv_stride];
            v.push(if full_uv {
                [f32::from_le_bytes(b[..4].try_into()?), f32::from_le_bytes(b[4..8].try_into()?)]
            } else {
                [half(u16::from_le_bytes([b[0], b[1]])), half(u16::from_le_bytes([b[2], b[3]]))]
            });
        }
        uvs.push(v);
    }

    // Skin weights are not used by the viewer; step over them to reach the colors.
    c.take(2)?;
    c.take(4 + 4 + 4 + 4 + 4)?; // variable bones, max influences, bones, vertices, 16-bit index
    bulk(&mut c)?;
    c.take(2)?;
    c.i32()?;
    bulk(&mut c)?;

    c.take(2)?;
    c.i32()?;
    let color_count = c.i32()?;
    let mut colors = Vec::new();
    if color_count > 0 {
        let (_, n, raw) = bulk(&mut c)?;
        if n == vertex_count {
            colors.push(("Color".to_owned(), raw.chunks_exact(4).map(|b| [b[2], b[1], b[0], b[3]]).collect()));
        }
    }

    let mut lod = Lod { name: "LOD 0".into(), positions, normals, uvs, indices, colors, sections: Vec::new() };
    for s in &sections {
        ensure!(s.first + s.triangles * 3 <= lod.indices.len(), "section is outside the index buffer");
        ensure!(s.base + s.vertices <= vertex_count, "section is outside the vertex buffer");
        lod.sections.push(Section {
            material: slots.get(s.material).cloned().unwrap_or_else(|| format!("Material {}", s.material)),
            material_path: String::new(),
            first_index: s.first,
            index_count: s.triangles * 3,
        });
    }
    finish_lod(&mut lod)?;
    Ok(Model { name: name.to_owned(), format: "Unreal container".into(), lods: vec![lod], bones })
}

impl Container {
    /// Accepts the `.ucas` or the `.utoc` file.
    pub fn open(path: &Path) -> Result<Self> {
        let toc_path = path.with_extension("utoc");
        let cas_path = path.with_extension("ucas");
        let toc_bytes = std::fs::read(&toc_path).with_context(|| format!("the table of contents {} is needed next to the .ucas", toc_path.display()))?;
        let toc = parse_toc(&toc_bytes)?;
        let data = std::fs::read(&cas_path).with_context(|| format!("could not read {}", cas_path.display()))?;
        let mut container = Self { path: cas_path, data, toc, models: Vec::new(), skipped: Vec::new() };
        container.find_models();
        Ok(container)
    }

    fn find_models(&mut self) {
        let mut found = Vec::new();
        let mut skipped = Vec::new();
        for (file, chunk) in &self.toc.files {
            let Some(stem) = file.strip_suffix(".uasset").or_else(|| file.strip_suffix(".umap")) else { continue };
            if self.toc.chunk_types.get(*chunk) != Some(&CHUNK_EXPORT_BUNDLE) {
                continue;
            }
            // Only the header is needed to tell what kind of asset this is.
            let Some(&(_, length)) = self.toc.chunks.get(*chunk) else { continue };
            let Ok(head) = self.toc.read(&self.data, *chunk, 0, length.min(1 << 20)) else { continue };
            let Ok(header) = read_header(&head) else { continue };
            let has = |n: &str| header.names.iter().any(|x| x == n);
            if has("SkeletalMesh") && has("Default__SkeletalMesh") {
                found.push(ModelEntry { name: stem.to_owned(), chunk: *chunk });
            } else if has("StaticMesh") && has("Default__StaticMesh") {
                skipped.push(format!("{stem} (static mesh)"));
            }
        }
        found.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        self.models = found;
        self.skipped = skipped;
    }

    pub fn load(&self, entry: &ModelEntry) -> Result<Model> {
        let &(_, length) = self.toc.chunks.get(entry.chunk).ok_or_else(|| anyhow!("no such model"))?;
        let bytes = self.toc.read(&self.data, entry.chunk, 0, length)?;
        let name = entry.name.rsplit('/').next().unwrap_or(&entry.name);
        parse_skeletal(&bytes, name).with_context(|| format!("could not read {}", entry.name))
    }

    /// The name shown for the container.
    pub fn title(&self) -> String {
        self.path.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_garbage() {
        assert!(parse_toc(b"nope").is_err());
        assert!(parse_toc(&[0u8; 200]).is_err());
    }

    #[test]
    fn half_floats() {
        assert_eq!(half(0x3c00), 1.0);
        assert_eq!(half(0xc000), -2.0);
        assert_eq!(half(0), 0.0);
    }

    #[test]
    fn reads_sample_if_provided() {
        let Ok(path) = std::env::var("UCAS_SAMPLE") else { return };
        let c = Container::open(Path::new(&path)).unwrap();
        assert!(!c.models.is_empty());
        let m = c.load(&c.models[0]).unwrap();
        let lod = &m.lods[0];
        assert_eq!(lod.positions.len(), lod.normals.len());
        assert!(!m.bones.is_empty());
        println!("{}: {} verts, {} indices, {} sections, {} bones", m.name, lod.positions.len(), lod.indices.len(), lod.sections.len(), m.bones.len());
    }
}
