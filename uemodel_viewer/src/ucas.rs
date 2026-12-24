//! Reader for unencrypted IoStore containers (`.utoc` + `.ucas`) that carry
//! cooked Unreal Engine 4.26 style skeletal meshes, as found in packaged mods.
//!
//! The whole `.ucas` is kept in memory so other models of the same container
//! can be opened later without reading the file again.
//!
//! The layout follows the open source CUE4Parse project (Apache-2.0).
//! Only what the viewer needs is read: vertices, faces, UVs, normals, vertex
//! colors, materials (by slot name) and the skeleton of LOD 0.
//! Not supported: encrypted containers, meshes whose
//! data is streamed from a separate bulk chunk, static meshes.

use crate::uemodel::{finish_lod, Bone, Lod, Model, Section};
use anyhow::{anyhow, bail, ensure, Context, Result};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

const MAGIC: &[u8; 16] = b"-==--==--==--==-";
const FLAG_ENCRYPTED: u8 = 2;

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
    /// The table of contents version: 2 and 3 are Unreal 4.26/4.27, 4 and up Unreal 5.
    version: u8,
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
    /// Texture packages by the global import index other packages use for them.
    textures: HashMap<u64, usize>,
    /// The same for material instances.
    materials_by_import: HashMap<u64, usize>,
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
        ensure!(n >= 0 && (n as usize).saturating_mul(item.max(1)) <= self.d.len() - self.p, "bad array size {n} at {} (item {item}, left {})", self.p, self.d.len() - self.p);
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
    ensure!((2..=8).contains(&version), "IoStore container version {version} is not supported");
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
    if version >= 4 {
        // Perfect hash seeds and the chunks without a perfect hash are only used for lookups by id.
        let seeds = u32::from_le_bytes(t[84..88].try_into()?) as usize;
        let overflow = if version >= 5 { u32::from_le_bytes(t[96..100].try_into()?) as usize } else { 0 };
        c.take(seeds.saturating_mul(4))?;
        c.take(overflow.saturating_mul(4))?;
    }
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
    Ok(Toc { block_size, chunks, chunk_types, blocks, methods, files, version })
}

impl Toc {
    fn ue5(&self) -> bool {
        self.version >= 4
    }
    /// The chunk type of package data (Unreal 5 renumbered the types).
    fn package_chunk(&self) -> u8 {
        if self.ue5() { 1 } else { 2 }
    }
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
                } else if name.eq_ignore_ascii_case("oodle") {
                    let mut v = vec![0u8; block.uncompressed as usize];
                    let n = oozextract::Extractor::new().read_from_slice(raw, &mut v).map_err(|e| anyhow!("Oodle block is corrupt: {e:?}"))?;
                    ensure!(n == v.len(), "Oodle block is shorter than expected");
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
    /// (serial offset, size, name) of each export.
    exports: Vec<(u64, u64, String)>,
    /// The package import map: one object index per imported object.
    imports: Vec<u64>,
    /// The global import index of the first export, which is how other
    /// packages refer to it.
    first_global: u64,
    /// Unreal 5 packages (zen version 2 and newer) are laid out differently.
    ue5: bool,
    /// Added to a serial offset to get the position of the export in the chunk.
    delta: i64,
    /// The class of each export as an object index (Unreal 5 only).
    classes: Vec<u64>,
    /// Unreal 5 bulk data table: (offset, size, flags).
    bulk: Vec<(u64, u64, u32)>,
}

impl Header {
    /// Position in the chunk of the export whose serial offset is `offset`.
    fn start(&self, offset: u64) -> u64 {
        (offset as i64 + self.delta).max(0) as u64
    }
}

/// The hash algorithm id in every Unreal 5 name batch.
const NAME_HASH_VERSION: u64 = 0xC164_0000;

/// Class hashes of the Unreal 5 script classes the viewer cares about.
const CLASS_SKELETAL_MESH: u64 = 0x42d9_3e6a_cfce_1861;
const CLASS_STATIC_MESH: u64 = 0x407c_de1a_593e_47cf;
const CLASS_MATERIAL_INSTANCE: u64 = 0x7f72_53ab_5570_e48f;
const CLASS_TEXTURE_2D: u64 = 0x5b93_bca7_96d1_fa6f;

/// Zen stores payloads in Serialize command order. Cooked offsets describe
/// the original package and can point into a different export after cooking.
fn bundle_offsets(entries: &[u8], exports: &[(u64, u64, String)], cooked: u64) -> Option<Vec<u64>> {
    if entries.len() != exports.len().checked_mul(16)? {
        return None;
    }
    let mut offsets = vec![None; exports.len()];
    let mut next = cooked;
    for command in entries.chunks_exact(8) {
        let index = le(&command[..4]) as usize;
        let slot = offsets.get_mut(index)?;
        match le(&command[4..]) {
            0 => continue, // Create has no payload
            1 if slot.is_none() => {
                *slot = Some(next);
                next = next.checked_add(exports[index].1)?;
            }
            _ => return None,
        }
    }
    offsets.into_iter().collect()
}

/// Unreal 5 zen package header. Later versions add table offsets between
/// the export map and the names, so the names start further in.
fn read_header5(d: &[u8]) -> Result<Header> {
    let mut c = Cur::new(d, 0);
    let versioned = c.u32()? != 0;
    let header_size = c.u32()? as u64;
    c.take(8)?; // package name
    c.u32()?; // package flags
    let cooked = c.u32()? as u64;
    let hashes = c.i32()? as usize;
    let import_map = c.i32()? as usize;
    let export_map = c.i32()? as usize;
    let bundle = c.i32()? as usize;
    let graph = c.i32()?;
    ensure!(hashes <= import_map && import_map <= export_map && export_map <= bundle && bundle <= d.len(), "this Unreal 5 package version is not supported");
    if versioned {
        c.take(16)?;
        let n = c.count(20)?;
        c.take(n * 20)?;
    }
    // The name batch: count, string bytes, hash version, hashes, lengths, strings.
    // Newer versions have two or four more offsets first; the hash version finds it.
    let skip = [0, 8, 16].into_iter().find(|&s| d.get(c.p + s + 8..c.p + s + 16).is_some_and(|v| le(v) == NAME_HASH_VERSION)).unwrap_or(0);
    c.take(skip)?;
    let newer = skip != 0;
    let count = c.i32()?;
    ensure!((0..1 << 22).contains(&count), "bad name table");
    let count = count as usize;
    let mut names = Vec::with_capacity(count);
    if count > 0 {
        c.u32()?;
        c.take(8 + count * 8)?;
        let heads: Vec<u16> = c.take(count * 2)?.chunks_exact(2).map(|b| u16::from_be_bytes([b[0], b[1]])).collect();
        for h in heads {
            let len = (h & 0x7fff) as usize;
            if h & 0x8000 != 0 {
                let u: Vec<u16> = c.take(len * 2)?.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
                names.push(String::from_utf16_lossy(&u));
            } else {
                names.push(String::from_utf8_lossy(c.take(len)?).into_owned());
            }
        }
    }
    ensure!(c.p <= hashes, "name table overlaps the header");
    let mut bulk = Vec::new();
    if hashes >= c.p + 8 {
        let size = le(c.take(8)?) as usize;
        if size % 32 == 0 && c.p + size <= hashes {
            for b in c.take(size)?.chunks_exact(32) {
                bulk.push((le(&b[0..8]), le(&b[16..24]), le(&b[24..28]) as u32));
            }
        }
    }
    ensure!((bundle - export_map) % 72 == 0 && (export_map - import_map) % 8 == 0 && (import_map - hashes) % 8 == 0, "unexpected package tables");
    let public_hashes: Vec<u64> = d[hashes..import_map].chunks_exact(8).map(le).collect();
    // A package import names its target by the index of the hash in the
    // imported public export hashes; swap it for the hash itself, which is
    // what the exports of the other package are known by.
    let imports = d[import_map..export_map]
        .chunks_exact(8)
        .map(le)
        .map(|v| if v >> 62 == 2 { public_hashes.get((v & 0xffff_ffff) as usize).copied().unwrap_or(v) } else { v })
        .collect();
    let mut exports = Vec::new();
    let mut classes = Vec::new();
    let mut first_global = u64::MAX;
    for (i, b) in d[export_map..bundle].chunks_exact(72).enumerate() {
        let n = names.get((le(&b[16..20]) & 0x3fff_ffff) as usize).cloned().unwrap_or_default();
        exports.push((le(&b[0..8]), le(&b[8..16]), n));
        classes.push(le(&b[32..40]));
        if i == 0 {
            first_global = le(&b[56..64]);
        }
    }
    // Keep the cooked-offset fallback for layouts without this command table.
    // Newer packages store each export at its offset from the header's end,
    // whatever order the commands load them in.
    if !newer && classes.contains(&CLASS_SKELETAL_MESH) && graph >= 0 && graph as u64 <= header_size {
        if let Some(offsets) = d.get(bundle..graph as usize).and_then(|b| bundle_offsets(b, &exports, cooked)) {
            for (export, offset) in exports.iter_mut().zip(offsets) {
                export.0 = offset;
            }
        }
    }
    Ok(Header { names, export_data: header_size as usize, exports, imports, first_global, ue5: true, delta: header_size as i64 - if newer { 0 } else { cooked as i64 }, classes, bulk })
}

fn read_header(d: &[u8], ue5: bool) -> Result<Header> {
    if ue5 { read_header5(d) } else { read_header4(d) }
}

fn read_header4(d: &[u8]) -> Result<Header> {
    let mut c = Cur::new(d, 24);
    let names_off = c.u32()? as usize;
    let _names_size = c.u32()?;
    let _hash_off = c.u32()?;
    let hash_size = c.u32()? as usize;
    let import_map = c.u32()? as usize;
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
    let mut first_global = u64::MAX;
    for i in 0..(bundles - export_map) / 72 {
        let b = e.take(72)?;
        let n = names.get((le(&b[16..20]) & 0x3fff_ffff) as usize).cloned().unwrap_or_default();
        exports.push((le(&b[0..8]), le(&b[8..16]), n));
        if i == 0 {
            first_global = le(&b[56..64]);
        }
    }
    ensure!(import_map <= export_map && (export_map - import_map) % 8 == 0 && export_map <= d.len(), "unexpected import table");
    let imports = d[import_map..export_map].chunks_exact(8).map(le).collect();
    let first = exports.first().map(|e| e.0).unwrap_or(0);
    Ok(Header { names, export_data: graph + graph_size, exports, imports, first_global, ue5: false, delta: (graph + graph_size) as i64 - first as i64, classes: Vec::new(), bulk: Vec::new() })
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

/// One component of an `FPackedNormal` (low precision tangent basis).
///
/// Unreal stores the sign in the high bit and flips it back when reading
/// (`FPackedNormal` XORs the whole value with `0x80808080`), so the raw byte
/// must not be scaled directly: 0x00 is 0, 0x7f is +1 and 0x80 is -1.
fn packed_normal_byte(b: u8) -> f32 {
    (b ^ 0x80) as f32 / 127.5 - 1.0
}

/// One component of an `FPackedRGBA16N` (high precision tangent basis).
/// UE 4.20 and newer use the same sign flip as `FPackedNormal` (`0x8000`).
fn packed_normal_short(v: u16) -> f32 {
    (v ^ 0x8000) as f32 / 32767.5 - 1.0
}

/// Skip a tagged property list, returning `bHasVertexColors` (false when the
/// property is not there).
fn skip_properties(c: &mut Cur, names: &[String]) -> Result<bool> {
    let mut has_vertex_colors = false;
    loop {
        let name = fname(c, names)?;
        if name == "None" {
            return Ok(has_vertex_colors);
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
                let value = c.u8()? != 0;
                if name.eq_ignore_ascii_case("bHasVertexColors") {
                    has_vertex_colors = value;
                }
            }
            "ByteProperty" | "EnumProperty" | "ArrayProperty" | "SetProperty" => {
                fname(c, names)?;
            }
            "MapProperty" => {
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

/// `resolve` turns the global import index of a material into the path of
/// its package inside the container (empty when it is not in there).
/// Find the start of the native data of an Unreal 5 skeletal mesh: the
/// object guid flag, strip flags, bounds and then the material list.
/// Returns whether vertex colors are expected (unknown, so left to the
/// caller to detect) and how many extra bytes end each material slot.
fn find_native_start(c: &mut Cur, h: &Header) -> Result<(bool, usize)> {
    let from = c.p;
    let limit = (from + 1024).min(c.d.len());
    // Mods may retain tagged properties, including large LODInfo arrays.
    // Probe on a separate cursor so unversioned packages keep the old scan.
    let mut tagged = Cur::new(c.d, from);
    let candidate = skip_properties(&mut tagged, &h.names).ok().map(|colors| (tagged.p, colors));
    for (p, colors) in candidate.into_iter().chain((from..limit).map(|p| (p, false))) {
        // Newer versions end each slot with an overlay material index (4 bytes).
        // The right size is the one that leaves a consistent skeleton behind it.
        let fits = |extra: usize| (|| -> Result<bool> {
            let mut t = Cur::new(c.d, p);
            let guid = t.i32()?;
            if guid != 0 {
                return Ok(false);
            }
            let (a, b) = (t.u8()?, t.u8()?);
            if a & 1 == 0 || b > 15 {
                return Ok(false);
            }
            for _ in 0..7 {
                let v = f64::from_le_bytes(t.take(8)?.try_into()?);
                if !v.is_finite() || v.abs() > 1e7 {
                    return Ok(false);
                }
            }
            let n = t.i32()?;
            if !(1..=256).contains(&n) {
                return Ok(false);
            }
            for _ in 0..n {
                let interface = t.i32()?;
                if interface > 0 || (-(interface as i64) - 1) as usize >= h.imports.len().max(1) && interface != 0 {
                    return Ok(false);
                }
                let (i, num) = (t.u32()?, t.u32()?);
                if i as usize >= h.names.len() || num > 64 {
                    return Ok(false);
                }
                if t.i32()? != 0 {
                    t.take(8)?;
                }
                t.take(24 + extra)?;
            }
            let bones = t.count(12)?;
            t.take(bones * 12)?;
            Ok(t.i32()? as usize == bones)
        })()
        .unwrap_or(false);
        if let Some(extra) = [0, 4].into_iter().find(|&e| fits(e)) {
            c.p = p;
            return Ok((colors, extra));
        }
    }
    bail!("could not find the mesh data in this Unreal 5 package")
}

/// Find the LOD list of a static mesh: object guid flag, strip flags, cooked
/// flag, body setup, nav collision, lighting guid and sockets come before it.
/// The whole chain up to the first position buffer has to fit.
fn find_static_lods(c: &Cur) -> Option<usize> {
    let fits = |p: usize| -> Result<usize> {
        let mut t = Cur::new(c.d, p);
        ensure!(t.i32()? == 0, "guid");
        let strip = [t.u8()?, t.u8()?];
        ensure!(strip[0] & 1 != 0 && strip[1] == 0 && t.i32()? == 1, "flags");
        t.take(8 + 16)?;
        let sockets = t.count(4)?;
        t.take(sockets * 4)?;
        let at = t.p;
        ensure!((1..=8).contains(&t.i32()?), "LOD count");
        t.take(2)?;
        let sections = t.count(40)?;
        ensure!((1..=64).contains(&sections), "section count");
        t.take(sections * 40)?;
        t.take(56 + 4)?; // bounds, max deviation
        ensure!(t.i32()? == 0 && t.i32()? == 1, "LOD 0 is not stored inline");
        t.take(4 + 2)?;
        ensure!(t.i32()? == 12, "position stride");
        Ok(at)
    };
    (c.p..(c.p + 1024).min(c.d.len())).find_map(|p| fits(p).ok())
}

/// The material slot names, which are the last thing in a static mesh export.
fn static_slots(d: &[u8], names: &[String]) -> Vec<String> {
    // Interface, name, UV channel info and overlay material.
    const SLOT: usize = 4 + 8 + 24 + 4;
    let read = |count: usize| -> Option<Vec<String>> {
        let mut c = Cur::new(d, d.len().checked_sub(4 + count * SLOT)?);
        if c.i32().ok()? != count as i32 {
            return None;
        }
        (0..count)
            .map(|_| {
                let interface = c.i32().ok()?;
                let name = fname(&mut c, names).ok()?;
                let initialized = c.i32().ok()?;
                c.take(SLOT - 16).ok()?;
                (interface <= 0 && initialized == 1).then_some(name)
            })
            .collect()
    };
    (1..=64).find_map(read).unwrap_or_default()
}

/// LOD 0 of a cooked static mesh, as stored by Unreal newer than 5.2.
fn parse_static(d: &[u8], h: &Header, index: usize) -> Result<Model> {
    let (offset, size, name) = &h.exports[index];
    let start = h.start(*offset);
    ensure!(start <= d.len() as u64, "the mesh export lies outside the package");
    let end = start.saturating_add(*size).min(d.len() as u64) as usize;
    let mut c = Cur::new(&d[..end], start as usize);
    c.p = find_static_lods(&c).ok_or_else(|| anyhow!("this static mesh layout is not supported"))?;
    c.take(4 + 2)?; // LOD count, strip flags

    let section_count = c.count(40)?;
    let mut sections = Vec::new();
    for _ in 0..section_count {
        let material = c.i32()?.max(0) as usize;
        let first = c.u32()? as usize;
        let triangles = c.u32()? as usize;
        c.take(7 * 4)?; // vertex range and five flags
        sections.push((material, first, triangles));
    }
    // Bounds, max deviation, cooked out, inlined, one more int, strip flags.
    c.take(56 + 4 + 4 + 4 + 4 + 2)?;

    c.take(8)?; // stride and vertex count
    let (size, vertex_count, raw) = bulk(&mut c)?;
    ensure!(size == 12, "unexpected position format");
    let positions: Vec<[f32; 3]> = raw
        .chunks_exact(12)
        .map(|b| [0, 4, 8].map(|o| f32::from_le_bytes(b[o..o + 4].try_into().unwrap())))
        .collect();
    let (normals, uvs) = tangents_and_uvs(&mut c, vertex_count)?;

    let mut colors = Vec::new();
    c.take(2)?; // strip flags
    c.i32()?; // stride
    if c.i32()? > 0 {
        let (size, n, raw) = bulk(&mut c)?;
        if size == 4 && n == vertex_count {
            colors.push(("Color".to_owned(), raw.chunks_exact(4).map(|b| [b[2], b[1], b[0], b[3]]).collect()));
        }
    }

    let wide = c.i32()? != 0;
    let (_, _, raw) = bulk(&mut c)?;
    let indices: Vec<u32> = if wide {
        raw.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect()
    } else {
        raw.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]]) as u32).collect()
    };

    let slots = static_slots(&d[..end], &h.names);
    let mut lod = Lod { name: "LOD 0".into(), positions, normals, uvs, indices, colors, ..Default::default() };
    for (material, first_index, triangles) in sections {
        ensure!(first_index + triangles * 3 <= lod.indices.len(), "section is outside the index buffer");
        lod.sections.push(Section {
            material: slots.get(material).cloned().unwrap_or_else(|| format!("Material {material}")),
            material_path: String::new(),
            first_index,
            index_count: triangles * 3,
        });
    }
    finish_lod(&mut lod)?;
    Ok(Model { name: name.clone(), format: "Unreal static mesh".into(), lods: vec![lod], bones: Vec::new() })
}

/// A cooked Unreal 5 `.uasset` saved on its own, as extracted from a
/// container. Without the container, material paths stay unknown.
pub fn parse_uasset(d: &[u8], name: &str) -> Result<Model> {
    ensure!(!d.starts_with(&[0xC1, 0x83, 0x2A, 0x9E]), "editor and classic .uasset/.uexp packages are not supported, only cooked IoStore ones");
    let h = read_header(d, true)?;
    if !h.classes.contains(&CLASS_SKELETAL_MESH) {
        if let Some(index) = h.classes.iter().position(|&c| c == CLASS_STATIC_MESH) {
            return parse_static(d, &h, index);
        }
    }
    parse_skeletal(d, true, name, &|_| String::new())
}

/// The static mesh vertex buffer (tangents and UVs), which skeletal and
/// static meshes store the same way. Returns the normals and the UV sets.
fn tangents_and_uvs(c: &mut Cur, vertex_count: usize) -> Result<(Vec<[f32; 3]>, Vec<Vec<[f32; 2]>>)> {
    c.take(2)?; // strip flags
    let uv_sets = c.count(0)?;
    let n = c.count(0)?;
    ensure!(n == vertex_count, "vertex buffers disagree on the vertex count");
    let full_uv = c.i32()? != 0;
    let high_tangent = c.i32()? != 0;
    let (tsize, tcount, tangents) = bulk(c)?;
    ensure!(tcount == vertex_count && tsize == if high_tangent { 16 } else { 8 }, "unexpected tangent format");
    let (usize_, ucount, uvs_raw) = bulk(c)?;
    let uv_stride = if full_uv { 8 } else { 4 };
    // One bulk element is a single UV: UV0, UV1, ... for each vertex in turn,
    // so the element size is one UV and the element count is sets x vertices.
    ensure!(uv_sets == 0 || (usize_ == uv_stride && ucount == uv_sets * vertex_count), "unexpected UV format");

    let normals: Vec<[f32; 3]> = tangents
        .chunks_exact(tsize)
        .map(|t| {
            if high_tangent {
                let v = |o: usize| packed_normal_short(u16::from_le_bytes([t[o], t[o + 1]]));
                [v(8), v(10), v(12)]
            } else {
                [packed_normal_byte(t[4]), packed_normal_byte(t[5]), packed_normal_byte(t[6])]
            }
        })
        .collect();
    let mut uvs: Vec<Vec<[f32; 2]>> = Vec::new();
    for set in 0..uv_sets {
        let mut v = Vec::with_capacity(vertex_count);
        for i in 0..vertex_count {
            let o = (i * uv_sets + set) * uv_stride;
            let b = &uvs_raw[o..o + uv_stride];
            v.push(if full_uv {
                [f32::from_le_bytes(b[..4].try_into()?), f32::from_le_bytes(b[4..8].try_into()?)]
            } else {
                [half(u16::from_le_bytes([b[0], b[1]])), half(u16::from_le_bytes([b[2], b[3]]))]
            });
        }
        uvs.push(v);
    }
    Ok((normals, uvs))
}

/// Whether a loose `.uasset` holds a mesh that `parse_uasset` reads. Only the
/// header is read, so a folder of large assets can be scanned quickly.
pub fn is_mesh_uasset(path: &Path) -> bool {
    use std::io::Read;
    let read = || -> Result<bool> {
        let mut file = std::fs::File::open(path)?;
        let mut head = vec![0u8; 8];
        file.read_exact(&mut head)?;
        // The header size; a classic package has other data here.
        let size = le(&head[4..8]) as usize;
        ensure!((8..=1 << 22).contains(&size), "not a cooked package");
        head.resize(size, 0);
        file.read_exact(&mut head[8..])?;
        let h = read_header(&head, true)?;
        Ok(h.classes.iter().any(|&c| c == CLASS_SKELETAL_MESH || c == CLASS_STATIC_MESH))
    };
    read().unwrap_or(false)
}

fn parse_skeletal(d: &[u8], ue5: bool, name: &str, resolve: &dyn Fn(u64) -> String) -> Result<Model> {
    let h = read_header(d, ue5)?;
    let is_mesh = |i: usize| h.classes.get(i) == Some(&CLASS_SKELETAL_MESH);
    let named = |i: usize| h.exports[i].2.eq_ignore_ascii_case(name);
    let indices = 0..h.exports.len();
    let index = indices.clone().find(|&i| is_mesh(i) && named(i))
        .or_else(|| indices.clone().find(|&i| is_mesh(i)))
        .or_else(|| indices.clone().find(|&i| named(i)))
        .or_else(|| indices.max_by_key(|&i| h.exports[i].1))
        .ok_or_else(|| anyhow!("package has no exports"))?;
    let (offset, size, _) = &h.exports[index];
    let start = h.start(*offset);
    ensure!(start <= d.len() as u64, "the mesh export lies outside the package");
    let end = start.saturating_add(*size).min(d.len() as u64) as usize;
    let mut c = Cur::new(&d[..end], start as usize);
    let (has_vertex_colors, slot_extra) = if h.ue5 { find_native_start(&mut c, &h)? } else { (skip_properties(&mut c, &h.names)?, 0) };
    if c.i32()? != 0 {
        c.take(16)?; // object guid
    }
    let strip = [c.u8()?, c.u8()?];
    ensure!(strip[0] & 1 != 0, "the mesh was not cooked; only cooked meshes can be read");
    c.take(if h.ue5 { 56 } else { 28 })?; // bounds (doubles in Unreal 5)

    let count = c.count(8)?;
    let mut slots = Vec::new();
    for _ in 0..count {
        let interface = c.i32()?;
        let path = if interface < 0 { h.imports.get((-(interface as i64) - 1) as usize).map(|&i| resolve(i)).unwrap_or_default() } else { String::new() };
        slots.push((fname(&mut c, &h.names)?, path));
        if c.i32()? != 0 {
            fname(&mut c, &h.names)?;
        }
        c.take(8 + 16 + slot_extra)?; // UV channel info: two flags, four densities; overlay material
    }

    let count = c.count(12)?;
    let mut raw_bones = Vec::new();
    for _ in 0..count {
        let n = fname(&mut c, &h.names)?;
        raw_bones.push((n, c.i32()?));
    }
    let count = c.count(if h.ue5 { 80 } else { 40 })?;
    ensure!(count == raw_bones.len(), "skeleton has mismatched bone data");
    let mut bones = Vec::new();
    for (name, parent) in raw_bones {
        let mut v = [0f32; 10];
        for x in v.iter_mut() {
            *x = if h.ue5 { f64::from_le_bytes(c.take(8)?.try_into()?) as f32 } else { c.f32()? };
        }
        let (q, p, s) = ([v[0], v[1], v[2], v[3]], [v[4], v[5], v[6]], [v[7], v[8], v[9]]);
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
        bone_map: Vec<u16>,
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
        if h.ue5 {
            c.i32()?; // visible in ray tracing
        }
        let base = c.u32()? as usize;
        let cloth = c.count(4)?;
        for _ in 0..cloth {
            // UE5 FMeshToMeshVertData: three float4s, four u16s, weight and padding.
            let stride = if h.ue5 { 64 } else { 1 };
            let n = c.count(stride)?;
            c.take(n * stride)?;
        }
        let bone_map_len = c.count(2)?;
        let bone_map: Vec<u16> = c.take(bone_map_len * 2)?.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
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
        sections.push(Sec { material, first, triangles, base, vertices, bone_map });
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

    let (normals, uvs) = tangents_and_uvs(&mut c, vertex_count)?;

    // Skin weights: the viewer does not draw with them, but Blender gets them.
    c.take(2)?;
    let variable = c.i32()? != 0;
    let max_influences = c.u32()? as usize;
    c.take(8)?; // bones, vertices
    let wide_index = c.i32()? != 0;
    let wide_weight = h.ue5 && c.i32()? != 0;
    let (_, _, weight_data) = bulk(&mut c)?;
    let (ib, wb) = (if wide_index { 2 } else { 1 }, if wide_weight { 2 } else { 1 });
    let stride = max_influences * (ib + wb);
    // With a variable number of influences per vertex, this table says where
    // each vertex starts in the weight data (upper bits) and how many it has.
    c.take(2)?;
    c.i32()?;
    let (lookup_size, lookup_count, lookup) = bulk(&mut c)?;
    let has_lookup = lookup_size == 4 && lookup_count == vertex_count;
    for section in &sections {
        ensure!(section.base <= vertex_count && section.vertices <= vertex_count - section.base,
            "section is outside the vertex buffer");
    }
    let mut skin: Vec<Vec<(u16, f32)>> = Vec::new();
    let readable = if variable { has_lookup } else { max_influences <= 16 && weight_data.len() == stride * vertex_count };
    if max_influences > 0 && readable {
        for s in &sections {
            for v in s.base..s.base + s.vertices {
                let (at, influences) = if variable {
                    let entry = le(&lookup[v * 4..v * 4 + 4]) as usize;
                    (entry >> 8, entry & 0xff)
                } else {
                    (v * stride, max_influences)
                };
                let r = weight_data.get(at..at + influences * (ib + wb)).ok_or_else(|| anyhow!("skin weights are truncated"))?;
                let mut list = Vec::new();
                for k in 0..influences {
                    let bone = if wide_index { u16::from_le_bytes([r[k * 2], r[k * 2 + 1]]) } else { r[k] as u16 };
                    let o = influences * ib + k * wb;
                    let weight = if wide_weight { u16::from_le_bytes([r[o], r[o + 1]]) as f32 / 65535.0 } else { r[o] as f32 / 255.0 };
                    if weight > 0.0 {
                        if let Some(&b) = s.bone_map.get(bone as usize) {
                            list.push((b, weight));
                        }
                    }
                }
                if skin.len() <= v {
                    skin.resize(v + 1, Vec::new());
                }
                skin[v] = list;
            }
        }
        skin.resize(vertex_count, Vec::new());
    }

    // Cooked meshes only carry a vertex color buffer when the mesh was saved
    // with vertex colors; without the flag the adjacency index buffer follows
    // the skin weights, so reading colors here would desync the stream.
    let mut colors = Vec::new();
    // Unreal 5 does not say whether a color buffer follows, so look for one
    // that fits: its element size is 4 and it has one color per vertex.
    let has_vertex_colors = has_vertex_colors || (h.ue5 && {
        let mut t = Cur::new(c.d, c.p);
        (|| -> Result<bool> {
            t.take(2)?;
            let stride = t.i32()?;
            let n = t.i32()?;
            let (size, count, _) = bulk(&mut t)?;
            Ok(stride == 4 && n as usize == vertex_count && size == 4 && count == vertex_count)
        })()
        .unwrap_or(false)
    });
    if has_vertex_colors {
        c.take(2)?;
        c.i32()?;
        let color_count = c.i32()?;
        if color_count > 0 {
            let (_, n, raw) = bulk(&mut c)?;
            if n == vertex_count {
                colors.push(("Color".to_owned(), raw.chunks_exact(4).map(|b| [b[2], b[1], b[0], b[3]]).collect()));
            }
        }
    }

    let mut lod = Lod { name: "LOD 0".into(), positions, normals, uvs, indices, colors, sections: Vec::new(), skin };
    for s in &sections {
        ensure!(s.first + s.triangles * 3 <= lod.indices.len(), "section is outside the index buffer");
        lod.sections.push(Section {
            material: slots.get(s.material).map(|s| s.0.clone()).unwrap_or_else(|| format!("Material {}", s.material)),
            material_path: slots.get(s.material).map(|s| s.1.clone()).unwrap_or_default(),
            first_index: s.first,
            index_count: s.triangles * 3,
        });
    }
    finish_lod(&mut lod)?;
    Ok(Model { name: name.to_owned(), format: "Unreal container".into(), lods: vec![lod], bones })
}


/// One tagged property header.
struct Tag {
    name: String,
    kind: String,
    size: usize,
}

/// Read a property header; `None` at the end of the list.
fn read_tag(c: &mut Cur, names: &[String]) -> Result<Option<Tag>> {
    let name = fname(c, names)?;
    if name == "None" {
        return Ok(None);
    }
    let kind = fname(c, names)?;
    let size = c.i32()?;
    c.i32()?;
    ensure!(size >= 0, "bad property size");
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
    Ok(Some(Tag { name, kind, size: size as usize }))
}

/// Some cooked UE5 mods retain FPropertyTag headers, including a single
/// struct header shared by all elements of TextureParameterValues.
fn tagged_texture_parameters5(data: &[u8], names: &[String], imports: &[u64]) -> Result<Vec<(String, u64)>> {
    let mut material = Cur::new(data, 0);
    while let Some(tag) = read_tag(&mut material, names)? {
        let bytes = material.take(tag.size)?;
        if tag.name != "TextureParameterValues" || tag.kind != "ArrayProperty" {
            continue;
        }
        let mut array = Cur::new(bytes, 0);
        let count = array.count(8)?; // at least a terminating None per element
        let mut out = Vec::new();
        if count == 0 {
            return Ok(out);
        }
        let inner = read_tag(&mut array, names)?.ok_or_else(|| anyhow!("missing texture array header"))?;
        ensure!(inner.kind == "StructProperty", "unexpected texture array type");
        for _ in 0..count {
            let mut parameter = None;
            let mut object = 0;
            while let Some(field) = read_tag(&mut array, names)? {
                let mut value = Cur::new(array.take(field.size)?, 0);
                match (field.name.as_str(), field.kind.as_str()) {
                    ("ParameterInfo", "StructProperty") => {
                        while let Some(info) = read_tag(&mut value, names)? {
                            let bytes = value.take(info.size)?;
                            if info.name == "Name" && info.kind == "NameProperty" {
                                parameter = Some(fname(&mut Cur::new(bytes, 0), names)?);
                            }
                        }
                    }
                    ("ParameterValue", "ObjectProperty") => object = value.i32()?,
                    _ => {}
                }
            }
            if object < 0 {
                let index = (-(object as i64) - 1) as usize;
                if let (Some(name), Some(&hash)) = (parameter, imports.get(index)) {
                    out.push((name, hash));
                }
            }
        }
        return Ok(out);
    }
    bail!("no tagged texture parameter array")
}

/// Unversioned UE5 properties lack names, which would need the
/// game's class layouts to read. Texture parameters are recognisable by
/// their fixed layout, so they are found by scanning for it: parameter name
/// (8 bytes), association (1), index (4), the texture as an object index
/// (4) and the expression guid (16).
fn scan_texture_parameters(d: &[u8], h: &Header) -> Vec<(String, u64)> {
    let mut out: Vec<(String, u64)> = Vec::new();
    let from = h.start(h.exports.first().map_or(0, |e| e.0)) as usize;
    let end = h.exports.first().map_or(d.len(), |e| (from + e.1 as usize).min(d.len()));
    let mut p = from;
    while p + 8 + 1 + 4 + 4 + 16 <= end {
        let r = &d[p..];
        let (name, number) = (le(&r[0..4]) as usize, le(&r[4..8]));
        let index = i32::from_le_bytes(r[9..13].try_into().unwrap());
        let object = i32::from_le_bytes(r[13..17].try_into().unwrap());
        if name < h.names.len() && number == 0 && r[8] <= 2 && (-1..256).contains(&index) && object < 0 {
            if let Some(&import) = h.imports.get((-(object as i64) - 1) as usize) {
                let parameter = h.names[name].clone();
                if !out.iter().any(|(n, i)| *n == parameter && *i == import) {
                    out.push((parameter, import));
                }
                p += 17 + 16;
                continue;
            }
        }
        p += 1;
    }
    out
}

/// The textures a material instance sets: (parameter name, global import
/// index of the texture).
fn parse_material_textures(d: &[u8], ue5: bool) -> Result<Vec<(String, u64)>> {
    let h = read_header(d, ue5)?;
    if ue5 {
        if let Some(&(offset, size, _)) = h.exports.first() {
            let start = h.start(offset) as usize;
            let end = start.saturating_add(size as usize).min(d.len());
            if let Some(data) = d.get(start..end) {
                if let Ok(values) = tagged_texture_parameters5(data, &h.names, &h.imports) {
                    return Ok(values);
                }
            }
        }
        return Ok(scan_texture_parameters(d, &h));
    }
    let mut c = Cur::new(d, h.start(h.exports.first().map_or(0, |e| e.0)) as usize);
    let mut out = Vec::new();
    while let Some(tag) = read_tag(&mut c, &h.names)? {
        let value = c.take(tag.size)?;
        if tag.name != "TextureParameterValues" || tag.kind != "ArrayProperty" {
            continue;
        }
        let mut a = Cur::new(value, 0);
        let count = a.count(1)?;
        if count == 0 {
            continue;
        }
        // The array carries one header for all its structs.
        fname(&mut a, &h.names)?;
        fname(&mut a, &h.names)?;
        a.take(8)?;
        fname(&mut a, &h.names)?;
        a.take(16)?;
        if a.u8()? != 0 {
            a.take(16)?;
        }
        for _ in 0..count {
            let (mut parameter, mut object) = (String::new(), 0);
            while let Some(t) = read_tag(&mut a, &h.names)? {
                let v = a.take(t.size)?;
                match (t.name.as_str(), t.kind.as_str()) {
                    ("ParameterInfo", "StructProperty") => {
                        let mut s = Cur::new(v, 0);
                        while let Some(inner) = read_tag(&mut s, &h.names)? {
                            let iv = s.take(inner.size)?;
                            if inner.name == "Name" && inner.kind == "NameProperty" {
                                parameter = fname(&mut Cur::new(iv, 0), &h.names)?;
                            }
                        }
                    }
                    ("ParameterValue", "ObjectProperty") => object = Cur::new(v, 0).i32()?,
                    _ => {}
                }
            }
            // Negative object indices point into the import map.
            if object < 0 {
                if let Some(&import) = h.imports.get((-(object as i64) - 1) as usize) {
                    out.push((parameter, import));
                }
            }
        }
    }
    Ok(out)
}

/// Where a cooked texture keeps its top mip.
enum Mip {
    Inline(Vec<u8>),
    /// (offset, length) in the package's bulk data.
    Bulk(u64, u64),
}

struct TextureHeader {
    format: String,
    width: usize,
    height: usize,
    mip: Mip,
}

/// Unreal 5 texture: the platform data is found by the pixel format string
/// it contains. Each mip holds an index into the bulk data table of the
/// package, which says whether its pixels follow in the package or sit in
/// the `.ubulk` file.
fn parse_texture5(d: &[u8], h: &Header) -> Result<TextureHeader> {
    let start = h.start(h.exports.first().map_or(0, |e| e.0)) as usize;
    let end = d.len();
    for p in start + 12..end.saturating_sub(8) {
        let len = i32::from_le_bytes(d[p..p + 4].try_into()?);
        if !(4..=32).contains(&len) || d.get(p + 4..p + 7) != Some(b"PF_") || d.get(p + 3 + len as usize) != Some(&0) {
            continue;
        }
        let format = String::from_utf8_lossy(&d[p + 4..p + 3 + len as usize]).into_owned();
        let packed = le(&d[p - 4..p]) as u32;
        let (w, ht) = (le(&d[p - 12..p - 8]) as i32, le(&d[p - 8..p - 4]) as i32);
        if !(1..=16384).contains(&w) || !(1..=16384).contains(&ht) {
            continue;
        }
        let mut c = Cur::new(d, p + 4 + len as usize);
        if packed & 0x4000_0000 != 0 {
            c.take(8)?;
        }
        c.i32()?; // first mip to serialize
        let mips = c.i32()?;
        ensure!(mips > 0, "the texture has no mips");
        let index = c.u32()? as usize;
        // The first mip is the full size one. Its pixels, when inline, follow its index.
        let (width, height) = (w, ht);
        let &(offset, size, flags) = h.bulk.get(index).ok_or_else(|| anyhow!("texture mip is missing from the bulk data table"))?;
        let mip = if flags & 0x100 != 0 {
            Mip::Bulk(offset, size)
        } else {
            let at = h.export_data as u64 + offset;
            ensure!(at + size <= end as u64, "texture data lies outside the package");
            Mip::Inline(d[at as usize..(at + size) as usize].to_vec())
        };
        return Ok(TextureHeader { format, width: width as usize, height: height as usize, mip });
    }
    bail!("could not find the pixel data of this Unreal 5 texture")
}

fn parse_texture(d: &[u8], ue5: bool) -> Result<TextureHeader> {
    let h = read_header(d, ue5)?;
    if ue5 {
        return parse_texture5(d, &h);
    }
    let mut c = Cur::new(d, h.start(h.exports.first().map_or(0, |e| e.0)) as usize);
    while read_tag(&mut c, &h.names)?.map(|t| c.take(t.size)).transpose()?.is_some() {}
    if c.i32()? != 0 {
        c.take(16)?;
    }
    c.take(4)?; // strip flags of UTexture and UTexture2D
    ensure!(c.i32()? != 0, "the texture is not cooked");
    let format = fname(&mut c, &h.names)?;
    c.take(8)?; // offset of the data after the platform data
    let (width, height, packed) = (c.i32()?, c.i32()?, c.u32()?);
    c.fstring()?;
    if packed & 0x4000_0000 != 0 {
        c.take(8)?;
    }
    c.i32()?;
    ensure!(c.i32()? > 0, "the texture has no mips");
    // Only the first (largest) mip is read.
    ensure!(c.i32()? != 0, "the texture mips are not cooked");
    let flags = c.u32()?;
    let (count, size) = if flags & 0x2000 != 0 {
        let v = c.take(16)?;
        (le(&v[..8]), le(&v[8..]))
    } else {
        let v = c.take(8)?;
        (le(&v[..4]), le(&v[4..]))
    };
    let offset = le(c.take(8)?);
    ensure!(flags & 0x2 == 0, "the texture is compressed with zlib in the bulk data");
    let _ = size;
    let mip = if flags & 0x100 != 0 {
        Mip::Bulk(offset, count)
    } else {
        Mip::Inline(c.take(count as usize)?.to_vec())
    };
    let (w, hgt) = (c.i32()?, c.i32()?);
    ensure!(w > 0 && hgt > 0 && w as i64 * hgt as i64 <= 1 << 28, "bad texture size");
    let _ = (width, height);
    Ok(TextureHeader { format, width: w as usize, height: hgt as usize, mip })
}

impl Container {
    /// Accepts the `.ucas` or the `.utoc` file.
    pub fn open(path: &Path) -> Result<Self> {
        let toc_path = path.with_extension("utoc");
        let cas_path = path.with_extension("ucas");
        let toc_bytes = std::fs::read(&toc_path).with_context(|| format!("the table of contents {} is needed next to the .ucas", toc_path.display()))?;
        let toc = parse_toc(&toc_bytes)?;
        let data = std::fs::read(&cas_path).with_context(|| format!("could not read {}", cas_path.display()))?;
        let mut container = Self { path: cas_path, data, toc, models: Vec::new(), skipped: Vec::new(), textures: HashMap::new(), materials_by_import: HashMap::new() };
        container.find_models();
        Ok(container)
    }

    fn find_models(&mut self) {
        let mut found = Vec::new();
        let mut skipped = Vec::new();
        let mut textures = HashMap::new();
        let mut material_instances = HashMap::new();
        let ue5 = self.toc.ue5();
        for (file, chunk) in &self.toc.files {
            let Some(stem) = file.strip_suffix(".uasset").or_else(|| file.strip_suffix(".umap")) else { continue };
            if self.toc.chunk_types.get(*chunk) != Some(&self.toc.package_chunk()) {
                continue;
            }
            // Only the header is needed to tell what kind of asset this is.
            let Some(&(_, length)) = self.toc.chunks.get(*chunk) else { continue };
            let Ok(head) = self.toc.read(&self.data, *chunk, 0, length.min(1 << 20)) else { continue };
            let Ok(header) = read_header(&head, ue5) else { continue };
            let has = |n: &str| header.names.iter().any(|x| x == n);
            let class = |c: u64| header.classes.contains(&c);
            if ue5 {
                if class(CLASS_SKELETAL_MESH) {
                    found.push(ModelEntry { name: stem.to_owned(), chunk: *chunk });
                } else if class(CLASS_MATERIAL_INSTANCE) {
                    material_instances.insert(header.first_global, *chunk);
                } else if class(CLASS_TEXTURE_2D) {
                    textures.insert(header.first_global, *chunk);
                }
            } else if has("SkeletalMesh") && has("Default__SkeletalMesh") {
                found.push(ModelEntry { name: stem.to_owned(), chunk: *chunk });
            } else if has("StaticMesh") && has("Default__StaticMesh") {
                skipped.push(format!("{stem} (static mesh)"));
            } else if has("MaterialInstanceConstant") && has("Default__MaterialInstanceConstant") {
                material_instances.insert(header.first_global, *chunk);
            } else if has("Texture2D") && has("Default__Texture2D") {
                textures.insert(header.first_global, *chunk);
            }
        }
        self.textures = textures;
        self.materials_by_import = material_instances;
        found.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        self.models = found;
        self.skipped = skipped;
    }

    pub fn load(&self, entry: &ModelEntry) -> Result<Model> {
        let &(_, length) = self.toc.chunks.get(entry.chunk).ok_or_else(|| anyhow!("no such model"))?;
        let bytes = self.toc.read(&self.data, entry.chunk, 0, length)?;
        let name = entry.name.rsplit('/').next().unwrap_or(&entry.name);
        parse_skeletal(&bytes, self.toc.ue5(), name, &|import| self.materials_by_import.get(&import).and_then(|&chunk| self.file_of(chunk)).map(|f| f.trim_end_matches(".uasset").to_owned()).unwrap_or_default()).with_context(|| format!("could not read {}", entry.name))
    }


    fn file_of(&self, chunk: usize) -> Option<&str> {
        self.toc.files.iter().find(|(_, c)| *c == chunk).map(|(f, _)| f.as_str())
    }

    fn chunk_bytes(&self, chunk: usize) -> Result<Vec<u8>> {
        let &(_, length) = self.toc.chunks.get(chunk).ok_or_else(|| anyhow!("no such chunk"))?;
        self.toc.read(&self.data, chunk, 0, length)
    }

    /// The top mip of a texture package as RGBA8: (width, height, pixels).
    fn decode_texture(&self, chunk: usize) -> Result<(usize, usize, Vec<u8>)> {
        let package = self.chunk_bytes(chunk)?;
        let t = parse_texture(&package, self.toc.ue5())?;
        let data = match t.mip {
            Mip::Inline(bytes) => bytes,
            Mip::Bulk(offset, length) => {
                let file = self.file_of(chunk).ok_or_else(|| anyhow!("texture has no file name"))?;
                let bulk_file = format!("{}.ubulk", file.rsplit_once('.').map_or(file, |f| f.0));
                let bulk_chunk = self.toc.files.iter().find(|(f, _)| *f == bulk_file).map(|(_, c)| *c).ok_or_else(|| anyhow!("{bulk_file} is missing from the container"))?;
                let (_, total) = *self.toc.chunks.get(bulk_chunk).ok_or_else(|| anyhow!("bad bulk chunk"))?;
                ensure!(offset.checked_add(length).is_some_and(|e| e <= total), "texture data lies outside its bulk file");
                self.toc.read(&self.data, bulk_chunk, offset, length)?
            }
        };
        let pixels = crate::texdec::to_rgba(&t.format, t.width, t.height, &data)?;
        Ok((t.width, t.height, pixels))
    }

    /// The materials of the container that belong to the given mesh slots
    /// (name, material path), with their textures decoded to RGBA in memory. Textures that are not in the container (the game's own) are
    /// left out. Failures are reported through `log`.
    pub fn materials(&self, wanted: &[(&str, &str)], cache: &Path, log: &dyn Fn(String)) -> HashMap<String, crate::assets::Material> {
        let mut out = HashMap::new();
        let stem_of = |path: &str| path.rsplit('/').next().and_then(|f| f.split('.').next()).unwrap_or("").to_lowercase();
        for &(name, path) in wanted {
            let candidates = [name.to_lowercase(), stem_of(path)];
            let found = self.toc.files.iter().find(|(file, chunk)| {
                self.toc.chunk_types.get(*chunk) == Some(&self.toc.package_chunk())
                    && file.ends_with(".uasset")
                    && file.rsplit('/').next().and_then(|f| f.strip_suffix(".uasset")).is_some_and(|s| candidates.iter().any(|c| c == &s.to_lowercase()))
                    && !self.models.iter().any(|m| self.toc.files.iter().any(|(f, c)| *c == m.chunk && f == file))
            });
            let Some((file, chunk)) = found else { continue };
            let textures = match self.chunk_bytes(*chunk).and_then(|b| parse_material_textures(&b, self.toc.ue5())) {
                Ok(t) => t,
                Err(e) => {
                    log(format!("Could not read material {file}: {e:#}"));
                    continue;
                }
            };
            let mut refs = Vec::new();
            for (parameter, import) in textures {
                let Some(&tex_chunk) = self.textures.get(&import) else { continue };
                let Some(tex_file) = self.file_of(tex_chunk) else { continue };
                let tex_name = tex_file.trim_end_matches(".uasset");
                let filename = tex_name.rsplit('/').next().unwrap_or(tex_name).replace(|c: char| !c.is_alphanumeric() && c != '-', "_");
                let mut png = cache.join(format!("{filename}.png"));
                let decoded = crate::cache::decode(&crate::cache::TEXTURES,
                    || crate::cache::hash((cache, tex_chunk)), || self.decode_texture(tex_chunk));
                let (w, h, px) = match decoded {
                    Ok(data) => data,
                    Err(e) => {
                        log(format!("Could not read texture {tex_file}: {e:#}"));
                        continue;
                    }
                };
                let pixels = crate::cache::register(&mut png, w, h, px);
                let leaf = tex_name.rsplit('/').next().unwrap_or(tex_name);
                // Several packs name the texture file after its channels only.
                let leaf = if leaf.len() <= 3 { tex_name.replace('/', "_") } else { leaf.to_owned() };
                refs.push(crate::assets::TextureRef { pixels: Some(pixels), character_mask: None, parameter, name: leaf, game_path: format!("/{tex_name}"), path: Some(png) });
            }
            let json = PathBuf::from(format!("{}#{}", self.path.display(), file));
            out.insert(name.to_lowercase(), crate::assets::Material { json, textures: refs });
        }
        out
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
    fn ue5_tagged_texture_import() {
        let names = ["None", "TextureParameterValues", "ArrayProperty", "StructProperty",
            "TextureParameterValue", "ParameterInfo", "MaterialParameterInfo", "Name",
            "NameProperty", "BaseColor", "ParameterValue", "ObjectProperty"].map(String::from);
        fn tag(name: u32, kind: u32, subtype: u32, value: &[u8]) -> Vec<u8> {
            let mut b: Vec<u8> = [name, 0, kind, 0, value.len() as u32, 0]
                .into_iter().flat_map(u32::to_le_bytes).collect();
            if subtype != 0 {
                b.extend((subtype as u64).to_le_bytes());
                if kind == 3 {
                    b.extend([0; 16]);
                }
            }
            b.push(0);
            b.extend_from_slice(value);
            b
        }
        let mut info = tag(7, 8, 0, &9u64.to_le_bytes());
        info.extend([0; 8]);
        let mut item = tag(5, 3, 6, &info);
        item.extend(tag(10, 11, 0, &(-2i32).to_le_bytes()));
        item.extend([0; 8]);
        let mut array = 1u32.to_le_bytes().to_vec();
        array.extend(tag(1, 3, 4, &item));
        let data = tag(1, 2, 3, &array);
        let parse = |bytes: &[u8]| tagged_texture_parameters5(bytes, &names, &[11, 22]);
        assert_eq!(parse(&data).unwrap(), vec![("BaseColor".to_owned(), 22)]);
        assert!(parse(&data[..data.len() - 1]).is_err());
    }

    #[test]
    fn reordered_bundle_and_invalid_commands() {
        let exports = vec![(100, 12, String::new()), (112, 34, String::new())];
        let mut data: Vec<u8> = [1u32, 0, 0, 0, 1, 1, 0, 1].into_iter().flat_map(u32::to_le_bytes).collect();
        assert_eq!(bundle_offsets(&data, &exports, 100), Some(vec![134, 100]));
        assert!(bundle_offsets(&data[..24], &exports, 100).is_none());
        data[24] = 1;
        assert!(bundle_offsets(&data, &exports, 100).is_none());
        data[24] = 2;
        assert!(bundle_offsets(&data, &exports, 100).is_none());
    }

    #[test]
    #[ignore = "set NIKKE_UCAS to NikkeAde_BunnyGirl_P.ucas with its matching .utoc"]
    fn nikke_ade_all_meshes() {
        let path = std::env::var_os("NIKKE_UCAS").unwrap();
        let container = Container::open(Path::new(&path)).unwrap();
        assert_eq!(container.models.len(), 12);
        let mut selected = false;
        for entry in &container.models {
            let model = container.load(entry).unwrap();
            let lod = &model.lods[0];
            assert!(!lod.positions.is_empty() && !lod.indices.is_empty());
            assert!(lod.indices.iter().all(|&i| (i as usize) < lod.positions.len()));
            if entry.name.ends_with("/Nikke_Ade/1") {
                let cache = std::env::temp_dir().join(format!("nikke-ue5-{}", std::process::id()));
                let slots: Vec<_> = lod.sections.iter()
                    .map(|s| (s.material.as_str(), s.material_path.as_str())).collect();
                let materials = container.materials(&slots, &cache, &|msg| panic!("{msg}"));
                for (slot, texture) in [
                    ("mi_nikkeade_ear", "NikkeAde_Ear_Base_color"),
                    ("nikkeade_outfit_inst", "NikkeAde_Outfit_Base_color"),
                    ("crystal_inst", "crystal_D"),
                ] {
                    assert!(materials[slot].textures.iter().any(|t| {
                        t.name == texture && t.pixels.is_some()
                    }), "missing {texture} for {slot}");
                }
                selected = true;
                assert_eq!((lod.positions.len(), lod.indices.len(), lod.sections.len()), (2845, 13314, 4));
            }
        }
        assert!(selected);
    }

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
    fn packed_normals_have_the_sign_bit_flipped() {
        // Unreal stores the sign in the high bit and XORs it back on read.
        assert!((packed_normal_byte(0x00)).abs() < 0.01);
        assert!((packed_normal_byte(0x7f) - 1.0).abs() < 0.01);
        assert!((packed_normal_byte(0x80) + 1.0).abs() < 0.01);
        assert!((packed_normal_short(0x0000)).abs() < 0.01);
        assert!((packed_normal_short(0x7fff) - 1.0).abs() < 0.01);
        assert!((packed_normal_short(0x8000) + 1.0).abs() < 0.01);
    }

    #[test]
    fn reads_sample_if_provided() {
        let Ok(path) = std::env::var("UCAS_SAMPLE") else { return };
        let c = Container::open(Path::new(&path)).unwrap();
        assert!(!c.models.is_empty());
        let m = c.load(&c.models[0]).unwrap();
        let lod = &m.lods[0];
        assert_eq!(lod.positions.len(), lod.normals.len());
        // Wrongly unpacked normals are not unit length and ruin the shading.
        for n in &lod.normals {
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            assert!((len - 1.0).abs() < 0.05, "normal {n:?} has length {len}");
        }
        assert!(!m.bones.is_empty());
        // The faces must wind the way the viewer expects for Unreal data.
        let (mut agree, mut total) = (0usize, 0usize);
        for t in lod.indices.chunks_exact(3) {
            let p = |i: u32| lod.positions[i as usize];
            let (a, b, cc) = (p(t[0]), p(t[1]), p(t[2]));
            let (u, v) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [cc[0] - a[0], cc[1] - a[1], cc[2] - a[2]]);
            let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
            let vn = lod.normals[t[0] as usize];
            total += 1;
            if -(n[0] * vn[0] + n[1] * vn[1] + n[2] * vn[2]) > 0.0 {
                agree += 1;
            }
        }
        println!("winding: {agree}/{total}");
        if m.format == "Unreal container" && !lod.skin.is_empty() {
            assert_eq!(lod.skin.len(), lod.positions.len());
            let weighted = lod.skin.iter().filter(|l| !l.is_empty()).count();
            let bad = lod.skin.iter().flatten().filter(|(b, _)| *b as usize >= m.bones.len()).count();
            let sums: f32 = lod.skin.iter().map(|l| l.iter().map(|x| x.1).sum::<f32>()).sum::<f32>() / weighted.max(1) as f32;
            println!("skin: {weighted}/{} vertices weighted, {bad} bad bones, mean weight sum {sums}", lod.skin.len());
            assert_eq!(bad, 0);
            let back = crate::psk::parse(&crate::psk::write(&m).unwrap(), "x").unwrap();
            assert_eq!(back.lods[0].positions.len(), lod.positions.len());
            assert_eq!(back.bones.len(), m.bones.len());
        }
        assert!(agree * 100 >= total * 95);
        for s in &lod.sections {
            println!("section {} -> {} ({} indices)", s.material, s.material_path, s.index_count);
        }
        println!("{}: {} verts, {} indices, {} sections, {} bones", m.name, lod.positions.len(), lod.indices.len(), lod.sections.len(), m.bones.len());
    }

    #[test]
    fn reads_textures_if_provided() {
        let Ok(path) = std::env::var("UCAS_TEXTURES") else { return };
        let c = Container::open(Path::new(&path)).unwrap();
        let cache = std::env::temp_dir().join("uemodel_viewer_test_textures");
        let mut slots = Vec::new();
        for m in &c.models {
            let model = match c.load(m) { Ok(m) => m, Err(e) => { println!("LOADERR {e:?}"); continue } };
            for s in model.lods[0].sections.iter() {
                slots.push((s.material.clone(), s.material_path.clone()));
            }
        }
        slots.sort();
        slots.dedup();
        let wanted: Vec<(&str, &str)> = slots.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        println!("slots: {wanted:?}");
        let found = c.materials(&wanted, &cache, &|m| println!("LOG {m}"));
        for (k, m) in &found {
            for t in &m.textures {
                println!("{k}: {} = {} -> {:?}", t.parameter, t.name, t.path);
            }
        }
        assert!(!found.is_empty());
    }
}
