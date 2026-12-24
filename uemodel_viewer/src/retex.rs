//! Materials and textures of RE Engine meshes.
//!
//! A `.mesh` only names its materials. The `.mdf2` file next to it lists, for
//! each material, the `.tex` files it uses, and this module reads that list,
//! finds the textures on disk and decodes them to RGBA. Without an MDF,
//! try matching local filenames. Layouts follow the Noesis plugin by alphaZomega.

use crate::assets::{Material, TextureRef};
use anyhow::{anyhow, bail, ensure, Result};
use std::{
    borrow::Cow,
    collections::HashMap,
    rc::Rc,
    path::{Path, PathBuf},
};

fn u16_at(d: &[u8], p: usize) -> Result<usize> {
    d.get(p..p + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).ok_or_else(|| anyhow!("file ends early"))
}
fn u32_at(d: &[u8], p: usize) -> Result<usize> {
    d.get(p..p + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize).ok_or_else(|| anyhow!("file ends early"))
}
fn u64_at(d: &[u8], p: usize) -> Result<usize> {
    let b = d.get(p..p + 8).ok_or_else(|| anyhow!("file ends early"))?;
    Ok(u64::from_le_bytes(b.try_into().unwrap()).min(usize::MAX as u64 / 2) as usize)
}

/// A zero terminated UTF-16 string.
fn wide(d: &[u8], mut p: usize) -> Result<String> {
    let mut out = String::new();
    loop {
        let c = u16_at(d, p)?;
        if c == 0 {
            return Ok(out);
        }
        out.push(char::from_u32(c as u32).unwrap_or('?'));
        p += 2;
        ensure!(out.len() < 1024, "string is too long");
    }
}

pub struct MdfMaterial {
    /// Original RE7 variants share two square tiles in a horizontal atlas.
    atlas_back: Option<bool>,
    pub name: String,
    /// (texture type such as `BaseMetalMap`, path such as `escape/x_albm.tex`)
    pub textures: Vec<(String, String)>,
}

/// The `.mdf2.N` number picks the layout: 10 and 11 are Resident Evil 2 and
/// Devil May Cry 5, 13 is Resident Evil 3, 19 to 30 are the later games up
/// to Resident Evil Village, 31 to 50 Resident Evil 4 and 51 and newer
/// (Resident Evil 9) add more fields before the texture table offset.
pub fn parse_mdf(d: &[u8], version: u32) -> Result<Vec<MdfMaterial>> {
    ensure!(d.starts_with(b"MDF\0"), "not an MDF file");
    let (record, tex_stride, tex_at) = match version {
        6 => (72, 0x18, 48), // Original RE7
        0..=11 => (64, 0x18, 40),
        12..=18 => (64, 0x20, 40),
        19..=30 => (80, 0x20, 48),
        31..=50 => (100, 0x20, 60),
        _ => (108, 0x20, 68),
    };
    let count = u16_at(d, 6)?;
    let mut out = Vec::new();
    for i in 0..count {
        let r = 16 + i * record;
        let name = wide(d, u64_at(d, r)?)?;
        let tex_count = u32_at(d, r + if version == 6 { 28 } else { 20 })?;
        let tex_header = u64_at(d, r + tex_at)?;
        ensure!(tex_count < 512, "implausible texture count");
        let mut textures = Vec::new();
        for j in 0..tex_count {
            let t = tex_header + j * tex_stride;
            textures.push((wide(d, u64_at(d, t)?)?, wide(d, u64_at(d, t + 16)?)?.replace('@', "")));
        }
        let mut atlas_back = None;
        if version == 6 && textures.iter().any(|(_, path)| path.to_ascii_lowercase().contains("_atlas_")) {
            let props = u64_at(d, r + 40)?;
            let values = u64_at(d, r + 56)?;
            let mut back = false;
            for j in 0..u32_at(d, r + 24)?.min(512) {
                let prop = props + 24 * j;
                if wide(d, u64_at(d, prop)?)? == "use_back_uv" {
                    back = f32::from_bits(u32_at(d, values + u32_at(d, prop + 20)?)? as u32) >= 0.5;
                    break;
                }
            }
            atlas_back = Some(back);
        }
        out.push(MdfMaterial { name, textures, atlas_back });
    }
    Ok(out)
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Tex {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

/// Decode the top mip of a `.tex` file.
pub fn read_tex(d: &[u8]) -> Result<Tex> {
    ensure!(d.starts_with(b"TEX\0"), "not a TEX file");
    let version = u32_at(d, 4)?;
    let (mut width, height) = (u16_at(d, 8)?, u16_at(d, 10)?);
    let version = match version {
        190_820_018 => 10,
        143_221_013 => 36,
        v => v,
    };
    let (images, mips, extra) = if version > 27 {
        (d.get(14).copied().unwrap_or(0) as usize, d.get(15).copied().unwrap_or(0) as usize / 16, 8)
    } else {
        (d.get(15).copied().unwrap_or(0) as usize, d.get(14).copied().unwrap_or(0) as usize, 0)
    };
    ensure!(images > 0 && mips > 0, "the texture has no images");
    let format = u32_at(d, 16)?;
    let table = 0x20 + extra;
    let (mut offset, pitch, mut size) = (u64_at(d, table)?, u32_at(d, table + 8)?, u32_at(d, table + 12)?);
    // MH Wilds, Resident Evil 9, MHS3 and Pragmata keep every mip as a page of
    // its own compressed stream, and list its size and position right after
    // the plain mip table.
    let gdeflate = matches!(version, 241_106_027 | 250_813_143 | 251_111_100);
    if gdeflate {
        let base = table + images * mips * 16;
        let packed = d.get(base..base + images * mips * 8).ok_or_else(|| anyhow!("the texture is truncated"))?;
        size = u32::from_le_bytes(packed[..4].try_into()?) as usize;
        offset = base + images * mips * 8 + u32::from_le_bytes(packed[4..8].try_into()?) as usize;
    }
    let mut raw = d.get(offset..offset.checked_add(size).ok_or_else(|| anyhow!("bad offset"))?).ok_or_else(|| anyhow!("the pixel data is not in the file (streamed texture?)"))?;
    // Those games compress each image with GDeflate, which libdeflate reads.
    let unpacked;
    if gdeflate && raw.starts_with(&[4, 0xfb]) {
        unpacked = decompress_gdeflate(raw)?;
        raw = unpacked.as_slice();
    }
    let data = raw;
    let (name, block) = match format {
        71 | 72 => ("PF_DXT1", (4, 4, 8)),
        73..=75 => ("PF_BC2", (4, 4, 16)),
        77 | 78 => ("PF_DXT5", (4, 4, 16)),
        80 | 81 => ("PF_BC4", (4, 4, 8)),
        83 | 84 => ("PF_BC5", (4, 4, 16)),
        94..=96 => ("PF_BC6H", (4, 4, 16)),
        98 | 99 => ("PF_BC7", (4, 4, 16)),
        27..=29 => ("PF_R8G8B8A8", (1, 1, 4)),
        87 | 90 | 91 => ("PF_B8G8R8A8", (1, 1, 4)),
        88 | 92 | 93 => ("PF_B8G8R8X8", (1, 1, 4)),
        49 | 50 => ("PF_R8G8", (1, 1, 2)),
        24 => ("PF_R10G10B10A2", (1, 1, 4)),
        10 => ("PF_R16G16B16A16_FLOAT", (1, 1, 8)),
        41 => ("PF_R32_FLOAT", (1, 1, 4)),
        56 => ("PF_R16", (1, 1, 2)),
        61 | 62 => ("PF_G8", (1, 1, 1)),
        other => bail!("texture format {other} is not supported"),
    };
    // The header width wins: the newest games pad their row pitch, and older
    // files can leave the width empty, in which case the pitch knows it.
    let line = width.div_ceil(block.0) * block.2;
    if width == 0 {
        width = (pitch / block.2 * block.0).max(1);
    }
    let row = width.div_ceil(block.0) * block.2;
    let rows = height.div_ceil(block.1);
    let expected = row * rows;
    // Drop the padding of the rows and of the image as a whole.
    let tight;
    let pixels = if pitch == line && data.len() == expected {
        data
    } else {
        ensure!(pitch >= row || pitch == 0, "unexpected row pitch {pitch}");
        let step = if pitch == 0 { row } else { pitch };
        tight = data.chunks(step.max(1)).take(rows).flat_map(|r| r.iter().copied().take(row)).collect::<Vec<_>>();
        &tight
    };
    let rgba = crate::texdec::to_rgba(name, width, height, pixels)?;
    Ok(Tex { width, height, rgba })
}

/// The newest games keep each image as a GDeflate tile stream: a header, a
/// table of tile offsets and then each 64 KiB tile compressed on its own.
fn decompress_gdeflate(d: &[u8]) -> Result<Vec<u8>> {
    use gdeflate::sys;
    ensure!(d.starts_with(&[4, 0xfb]), "not a GDeflate stream");
    let tile = 64 * 1024;
    let tiles = u16_at(d, 2)?;
    let flags = u32_at(d, 4)? as u32;
    let last = ((flags >> 2) & 0x3ffff) as usize;
    let base = 8 + tiles * 4;
    ensure!(tiles > 0 && last <= tile && base <= d.len(), "the compressed texture is truncated");
    let total = tiles * tile - if last == 0 { 0 } else { tile - last };
    ensure!(total <= 1 << 28, "unreasonable texture size {total}");
    let mut pages = Vec::with_capacity(tiles);
    for i in 0..tiles {
        let (from, size) = if i + 1 < tiles {
            let from = if i == 0 { 0 } else { u32_at(d, 8 + i * 4)? };
            let next = u32_at(d, 8 + (i + 1) * 4)?;
            ensure!(next >= from, "the compressed texture is truncated");
            (from, next - from)
        } else {
            (if tiles == 1 { 0 } else { u32_at(d, 8 + i * 4)? }, u32_at(d, 8)?)
        };
        ensure!(base + from + size <= d.len(), "the compressed texture is truncated");
        pages.push((base + from, size));
    }
    let decoder = unsafe { sys::libdeflate_alloc_gdeflate_decompressor() };
    ensure!(!decoder.is_null(), "could not start the GDeflate decompressor");
    let mut out = vec![0u8; total];
    let mut result = sys::libdeflate_result_LIBDEFLATE_SUCCESS;
    for (i, (at, size)) in pages.into_iter().enumerate() {
        let mut page = sys::libdeflate_gdeflate_in_page { data: d[at..].as_ptr().cast(), nbytes: size };
        let room = if i + 1 == tiles && last != 0 { last } else { tile };
        result = unsafe { sys::libdeflate_gdeflate_decompress(decoder, &mut page, 1, out[i * tile..].as_mut_ptr().cast(), room, std::ptr::null_mut()) };
        if result != sys::libdeflate_result_LIBDEFLATE_SUCCESS {
            break;
        }
    }
    unsafe { sys::libdeflate_free_gdeflate_decompressor(decoder) };
    ensure!(result == sys::libdeflate_result_LIBDEFLATE_SUCCESS, "the compressed texture is damaged");
    Ok(out)
}

/// Find `<rel>.tex.<number>` for a path from an MDF, case-insensitively.
fn find_texture(mesh: &Path, rel: &str) -> Option<PathBuf> {
    let rel = rel.trim_end_matches(".tex").trim_end_matches(".TEX").replace('\\', "/");
    let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
    let leaf = parts.last()?.to_lowercase();
    let is_match = |name: &str| {
        let n = name.to_lowercase();
        n.strip_prefix(&format!("{leaf}.tex.")).is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit() || c == '.' || c.is_ascii_alphabetic()))
    };
    let child = |dir: &Path, want: &str, file: bool| -> Option<PathBuf> {
        let direct = dir.join(want);
        if !file && direct.is_dir() {
            return Some(direct);
        }
        std::fs::read_dir(dir).ok()?.flatten().find_map(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            let ok = if file { is_match(&n) } else { n == want.to_lowercase() && e.path().is_dir() };
            ok.then(|| e.path())
        })
    };
    let walk = |start: &Path| -> Option<PathBuf> {
        let mut dir = start.to_path_buf();
        for p in &parts[..parts.len() - 1] {
            dir = child(&dir, p, false)?;
        }
        child(&dir, parts[parts.len() - 1], true)
    };
    let dir = mesh.parent()?;
    // The tree starts at a "natives/stm" folder somewhere above the mesh.
    for base in dir.ancestors().take(12) {
        for sub in ["", "stm", "natives/stm", "x64", "natives/x64", "streaming", "stm/streaming"] {
            let mut root = base.to_path_buf();
            let mut ok = true;
            for s in sub.split('/').filter(|s| !s.is_empty()) {
                match child(&root, s, false) {
                    Some(r) => root = r,
                    None => ok = false,
                }
            }
            if ok {
                if let Some(f) = walk(&root) {
                    return Some(f);
                }
            }
        }
    }
    // Loose files next to the mesh, or in folders below it.
    for base in [Some(dir), dir.parent()].into_iter().flatten() {
        if let Some(f) = walkdir::WalkDir::new(base).max_depth(4).into_iter().flatten().find(|e| e.file_type().is_file() && is_match(&e.file_name().to_string_lossy())) {
            return Some(f.into_path());
        }
    }
    None
}

/// The `.mdf2` that belongs to a mesh: same name, then with `_mat` or `_00`,
/// then the most similar one in the folder.
pub fn find_mdf(mesh: &Path) -> Option<(PathBuf, u32)> {
    let dir = mesh.parent()?;
    let file = mesh.file_name()?.to_string_lossy().to_lowercase();
    let stem = file.split(".mesh").next().unwrap_or(&file).to_owned();
    let mut mdfs: Vec<(String, PathBuf, u32)> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            let (base, ver) = name.split_once(".mdf2.")?;
            Some((base.to_owned(), e.path(), ver.parse().ok()?))
        })
        .collect();
    for wanted in [stem.clone(), format!("{stem}_mat"), format!("{stem}_00")] {
        if let Some(i) = mdfs.iter().position(|m| m.0 == wanted) {
            let m = mdfs.swap_remove(i);
            return Some((m.1, m.2));
        }
    }
    let score = |b: &str| b.chars().zip(stem.chars()).filter(|(a, c)| a == c).count();
    mdfs.into_iter().max_by_key(|m| score(&m.0)).map(|m| (m.1, m.2))
}

fn is_placeholder(path: &str) -> bool {
    let p = path.to_lowercase();
    p.contains("/null") || p.starts_with("null") || p.contains("systems/rendering/") || p.ends_with(".rtex")
}

fn decode(mesh: &Path, rel: &str, log: &dyn Fn(String)) -> Option<Tex> {
    let Some(file) = find_texture(mesh, rel) else {
        log(format!("Texture not found: {rel} (looked for {}.tex.* in a natives/stm folder above the mesh and next to it)", rel.trim_end_matches(".tex")));
        return None;
    };
    match crate::cache::decode(&crate::cache::TEXTURES, || crate::cache::stamp(&file), || read_tex(&std::fs::read(&file)?)) {
        Ok(t) => Some(t),
        Err(e) => {
            log(format!("Could not read texture {}: {e:#}", file.display()));
            None
        }
    }
}

// Select the same tile for color and normal data before making the packed map.
// Keep the cached source intact because other slots may use the opposite tile.
fn material_pixels(t: &Rc<Tex>, path: &str, atlas_back: Option<bool>) -> Rc<Tex> {
    if let Some(back) = atlas_back {
        if t.width == 2 * t.height && path.contains("_atlas_") {
            let bytes = t.height * 4;
            let start = if back { bytes } else { 0 };
            let mut rgba = Vec::with_capacity(bytes * t.height);
            for row in t.rgba.chunks_exact(2 * bytes) {
                rgba.extend_from_slice(&row[start..start + bytes]);
            }
            return Rc::new(Tex { width: t.height, height: t.height, rgba });
        }
    }
    Rc::clone(t)
}

/// Nearest-neighbour resample of an RGBA image.
fn resize(t: &Tex, w: usize, h: usize) -> Cow<'_, [u8]> {
    if t.width == w && t.height == h {
        return Cow::Borrowed(&t.rgba);
    }
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let s = ((y * t.height / h) * t.width + x * t.width / w) * 4;
            out[(y * w + x) * 4..][..4].copy_from_slice(&t.rgba[s..s + 4]);
        }
    }
    Cow::Owned(out)
}

// RE Mesh Editor's bent normal layout (blender_nodes_re_mdf.py,
// getBentNormalNodeGroup). Store DirectX Y for the viewer and Blender bridge.
fn nrrc_normal(pixel: &[u8]) -> [u8; 4] {
    let expand = |v: u8| {
        let v = v as f32 / 127.5 - 1.0;
        v * v.abs()
    };
    let (g, a) = (expand(pixel[1]), expand(pixel[3]));
    let x = (g - a) * std::f32::consts::FRAC_1_SQRT_2;
    let y = -(g + a) * std::f32::consts::FRAC_1_SQRT_2;
    let z = (1.0 - x * x - y * y).max(0.0).sqrt();
    let encode = |v: f32| ((v + 1.0) * 127.5).round() as u8;
    [encode(x), encode(y), encode(z), 255]
}

/// Decode material maps for the viewer and Blender. NRRC stores roughness
/// and cavity alongside a bent normal, unlike the older NRMR layout.
pub fn materials(mesh: &Path, wanted: &[(&str, &str)], cache: &Path, log: &dyn Fn(String)) -> HashMap<String, Material> {
    let mut out = HashMap::new();
    let (mdf_path, mdf) = if let Some((path, version)) = find_mdf(mesh) {
        match std::fs::read(&path).map_err(anyhow::Error::from).and_then(|b| parse_mdf(&b, version)) {
            Ok(m) => {
                log(format!("Materials from {}", path.display()));
                (path, m)
            }
            Err(e) => {
                log(format!("Could not read {}: {e:#}", path.display()));
                return out;
            }
        }
    } else {
        // Some variants ship only <mesh>_<slot>_<map>.tex.N beside the mesh.
        let Some(dir) = mesh.parent() else { return out };
        let stem = mesh.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        let stem = stem.split(".mesh").next().unwrap_or_default();
        let files: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten()
            .filter_map(|e| e.file_name().to_string_lossy().to_lowercase().split_once(".tex.").map(|(base, _)| base.to_owned()))
            .collect();
        let mut inferred = Vec::new();
        for &(name, _) in wanted {
            let lower = name.to_lowercase();
            let slot = lower.strip_prefix("m_").unwrap_or(&lower);
            let mut base = format!("{stem}_{slot}");
            if slot == "glove" && !files.contains(&format!("{base}_albm")) {
                base = format!("{stem}_hand");
            }
            let mut textures = Vec::new();
            for (suffix, kind) in [("albm", "BaseMetalMap"), ("nrmr", "NormalRoughnessMap"), ("atos", "AlphaTranslucentOcclusionSSSMap")] {
                let file = format!("{base}_{suffix}");
                if files.contains(&file) {
                    textures.push((kind.to_owned(), format!("{file}.tex")));
                }
            }
            if !textures.is_empty() {
                inferred.push(MdfMaterial { name: name.to_owned(), textures, atlas_back: None });
            }
        }
        log(format!("No .mdf2 file. Matched {} materials by texture filename.", inferred.len()));
        (dir.to_owned(), inferred)
    };
    let mut cached: HashMap<String, Option<Rc<Tex>>> = HashMap::new();
    let mut shared = HashMap::<_, Material>::new();
    let mut missing_cloth = Vec::new();
    for (index, &(name, _)) in wanted.iter().enumerate() {
        // By name; when the counts agree, by position.
        let m = mdf.iter().find(|m| m.name.eq_ignore_ascii_case(name)).or_else(|| (mdf.len() == wanted.len()).then(|| &mdf[index]));
        let Some(m) = m else { continue };
        // Texture types are the same shape in every game; when a material
        // names them differently, the file name still ends with the map's
        // usual tag, like the plugin looks for.
        let pick = |pred: &dyn Fn(&str, &str) -> bool| m.textures.iter().find(|(t, p)| pred(t, p) && !is_placeholder(p)).map(|(_, p)| p.clone());
        let named = |p: &str, tag: &str| p.rsplit('/').next().unwrap_or(p).to_lowercase().contains(tag);
        let albedo = pick(&|t, _| t.starts_with("Base") && t.ends_with("Map") && !t.contains("Alpha") && !t.contains("Shift"))
            .or_else(|| pick(&|t, _| t.starts_with("Base") && t.ends_with("Map")))
            .or_else(|| pick(&|_, p| named(p, "_alb")));
        let normal = pick(&|t, _| t == "NormalRoughnessMap" || t.starts_with("NormalRoughness")).or_else(|| pick(&|_, p| named(p, "_nr")));
        let atos = pick(&|t, _| t.starts_with("AlphaTranslucent")).or_else(|| pick(&|_, p| named(p, "_atos")));
        if albedo.is_none() && normal.is_none() {
            continue;
        }
        let nrrc = normal.as_ref().is_some_and(|path| named(path, "_nrrc")
            || m.textures.iter().any(|(kind, p)| kind == "NormalRoughnessCavityMap" && p == path));
        let dielectric = albedo.as_ref().is_some_and(|path| named(path, "_albd")
            || m.textures.iter().any(|(kind, p)| kind == "BaseDielectricMap" && p == path));
        // SF6 clothing slots often reference the same 4K maps. Convert each set once.
        let key = (albedo.clone(), normal.clone(), atos.clone(), m.atlas_back, nrrc, dielectric);
        if nrrc && dielectric && name.to_ascii_lowercase().starts_with("esf_cloth") {
            missing_cloth.push(name.to_lowercase());
        }
        if let Some(material) = shared.get(&key) {
            out.insert(name.to_lowercase(), material.clone());
            continue;
        }
        let mut get = |rel: &Option<String>| -> Option<Rc<Tex>> {
            let rel = rel.as_ref()?;
            let key = rel.to_lowercase();
            if !cached.contains_key(&key) {
                cached.insert(key.clone(), decode(mesh, rel, log).map(Rc::new));
            }
            cached.get(&key)?.as_ref().map(|t| material_pixels(t, &key, m.atlas_back))
        };
        let leaf = |rel: &Option<String>| rel.as_ref().map(|r| r.rsplit('/').next().unwrap_or(r).trim_end_matches(".tex").to_owned());
        let mut refs = Vec::new();
        let safe = |s: &str| s.replace(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'), "_");
        let path_of = |tag: &str, base: &str| cache.join(format!("{}_{}.png", safe(base), tag));
        let albm = get(&albedo);
        let nrmr = get(&normal);
        let ao = if nrrc { None } else { get(&atos) };
        if let (Some(t), Some(l)) = (&albm, leaf(&albedo)) {
            let mut p = path_of("color", &l);
            let mut opaque = t.rgba.clone();
            for c in opaque.chunks_exact_mut(4) {
                c[3] = 255;
            }
            let pixels = crate::cache::register(&mut p, t.width, t.height, opaque);
            refs.push(TextureRef { pixels: Some(pixels), character_mask: None, parameter: "BaseColor".into(), name: l, game_path: albedo.clone().unwrap_or_default(), path: Some(p) });
        }
        if let (Some(t), Some(l)) = (&nrmr, leaf(&normal)) {
            let px = &t.rgba;
            let mut p = path_of("normal", &l);
            // Only two bytes determine the normal. Compute each possible pair once.
            static NRRC: std::sync::LazyLock<Vec<[u8; 4]>> = std::sync::LazyLock::new(|| {
                (0..=u16::MAX).map(|v| nrrc_normal(&[0, (v >> 8) as u8, 0, v as u8])).collect()
            });
            static NRMR: std::sync::LazyLock<Vec<[u8; 4]>> = std::sync::LazyLock::new(|| {
                (0..=u16::MAX).map(|v| {
                    let [r, g] = v.to_be_bytes();
                    let (x, y) = (r as f32 / 127.5 - 1.0, g as f32 / 127.5 - 1.0);
                    let z = (1.0 - x * x - y * y).max(0.0).sqrt();
                    [r, g, ((z * 0.5 + 0.5) * 255.0).round() as u8, 255]
                }).collect()
            });
            let (table, x, y) = if nrrc { (&*NRRC, 1, 3) } else { (&*NRMR, 0, 1) };
            let mut n = Vec::with_capacity(px.len());
            for c in px.chunks_exact(4) {
                n.extend_from_slice(&table[c[x] as usize * 256 + c[y] as usize]);
            }
            let pixels = crate::cache::register(&mut p, t.width, t.height, n);
            refs.push(TextureRef { pixels: Some(pixels), character_mask: None, parameter: "Normal".into(), name: l.clone(), game_path: normal.clone().unwrap_or_default(), path: Some(p) });
            // Packed: R occlusion, G roughness, B metal.
            let (ow, oh) = (t.width, t.height);
            let occ = ao.as_ref().map(|t| resize(t, ow, oh));
            let met = albm.as_ref().map(|t| resize(t, ow, oh));
            let mut orm = Vec::with_capacity(px.len());
            for (i, pixel) in px.chunks_exact(4).enumerate() {
                // Use cavity for local occlusion. SF6 ATOS can be an empty mask.
                let (occlusion, roughness) = if nrrc {
                    (pixel[2], pixel[0])
                } else {
                    (occ.as_ref().map_or(255, |o| o[i * 4 + 2]), pixel[3])
                };
                let metallic = met.as_ref().map_or(0, |m| {
                    let alpha = m[i * 4 + 3];
                    if dielectric { 255 - alpha } else { alpha }
                });
                orm.extend_from_slice(&[occlusion, roughness, metallic, 255]);
            }
            let mut p = path_of("orm", &l);
            let pixels = crate::cache::register(&mut p, ow, oh, orm);
            refs.push(TextureRef { pixels: Some(pixels), character_mask: None, parameter: "ORM".into(), name: format!("{l}_orm"), game_path: String::new(), path: Some(p) });
        }
        let material = Material { json: mdf_path.clone(), textures: refs };
        shared.insert(key, material.clone());
        out.insert(name.to_lowercase(), material);
    }
    // SF6 mods can reference an absent costume variant for a few slots.
    // Only reuse a complete, unique set already loaded for this cloth group.
    for name in missing_cloth {
        if !out[&name].textures.is_empty() {
            continue;
        }
        let Some((group, _)) = name.rsplit_once('_') else { continue };
        let mut candidates = out.iter().filter(|(other, mat)| {
            other.rsplit_once('_').is_some_and(|(prefix, _)| prefix == group)
                && mat.textures.len() == 3 && mat.textures[1].name.to_ascii_lowercase().ends_with("_nrrc")
        });
        let Some((_, first)) = candidates.next() else { continue };
        if candidates.all(|(_, mat)| mat.textures.iter().zip(&first.textures).all(|(a, b)| a.path == b.path)) {
            log(format!("{name}: missing costume textures, using {} from the same cloth group", first.textures[1].name));
            out.insert(name, first.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide_bytes(s: &str) -> Vec<u8> {
        s.encode_utf16().chain([0]).flat_map(|c| c.to_le_bytes()).collect()
    }

    /// A one material MDF (version 13) with a single texture.
    fn mdf() -> Vec<u8> {
        let mut d = vec![0u8; 16 + 64 + 32];
        d[..4].copy_from_slice(b"MDF\0");
        d[6] = 1;
        let mut strings = Vec::new();
        let base = d.len();
        let put = |s: &str, strings: &mut Vec<u8>| {
            let at = base + strings.len();
            strings.extend(wide_bytes(s));
            at as u64
        };
        let name = put("Body_Mat", &mut strings);
        let kind = put("BaseMetalMap", &mut strings);
        let path = put("a/b/body_albm.tex", &mut strings);
        d[16..24].copy_from_slice(&name.to_le_bytes());
        d[36..40].copy_from_slice(&1u32.to_le_bytes());
        d[16 + 40..16 + 48].copy_from_slice(&((16 + 64) as u64).to_le_bytes());
        d[80..88].copy_from_slice(&kind.to_le_bytes());
        d[96..104].copy_from_slice(&path.to_le_bytes());
        d.extend(strings);
        d
    }

    #[test]
    fn reads_material_files() {
        let m = parse_mdf(&mdf(), 13).unwrap();
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].name, "Body_Mat");
        assert_eq!(m[0].textures, vec![("BaseMetalMap".to_string(), "a/b/body_albm.tex".to_string())]);
        assert!(parse_mdf(b"nope", 13).is_err());
    }

    #[test]
    fn nrrc_normals_are_independent_of_roughness_and_cavity() {
        let flat = nrrc_normal(&[0, 128, 255, 128]);
        assert_eq!(flat, nrrc_normal(&[255, 128, 0, 128]));
        assert_eq!(flat[2], 255);
        let slope = nrrc_normal(&[0, 255, 0, 128]);
        assert_eq!(slope, [218, 37, 128, 255]);
    }

    #[test]
    fn re7_atlas_tiles_keep_their_rows_and_leave_other_maps_alone() {
        let t = Rc::new(Tex { width: 4, height: 2, rgba: (0..32).collect() });
        let path = "face_atlas_albm.tex";
        assert_eq!(material_pixels(&t, path, Some(false)).rgba, (0..8).chain(16..24).collect::<Vec<_>>());
        assert_eq!(material_pixels(&t, path, Some(true)).rgba, (8..16).chain(24..32).collect::<Vec<_>>());
        assert_eq!(material_pixels(&t, path, None).rgba, t.rgba);
        assert_eq!(material_pixels(&t, "body_atos.tex", Some(true)).rgba, t.rgba);
    }

    #[test]
    fn reads_re7_material_files() {
        // The 72-byte material and 24-byte texture record end at the
        // same address as the 64 + 32 byte pair in the RE3 fixture.
        let mut d = mdf();
        d.copy_within(36..104, 44);
        d[36..44].fill(0);
        d[64..72].copy_from_slice(&88u64.to_le_bytes());
        let m = parse_mdf(&d, 6).unwrap();
        assert_eq!(m[0].textures, parse_mdf(&mdf(), 13).unwrap()[0].textures);
    }

    /// A 4x4 BC1 TEX in the Resident Evil 3 layout, solid red.
    fn tex() -> Vec<u8> {
        let mut d = vec![0u8; 0x30];
        d[..4].copy_from_slice(b"TEX\0");
        d[4..8].copy_from_slice(&190_820_018u32.to_le_bytes());
        d[8..10].copy_from_slice(&4u16.to_le_bytes());
        d[10..12].copy_from_slice(&4u16.to_le_bytes());
        d[14] = 1; // mips
        d[15] = 1; // images
        d[16..20].copy_from_slice(&71u32.to_le_bytes());
        d[0x20..0x28].copy_from_slice(&0x30u64.to_le_bytes());
        d[0x28..0x2c].copy_from_slice(&8u32.to_le_bytes());
        d[0x2c..0x30].copy_from_slice(&8u32.to_le_bytes());
        d.extend([0x00, 0xF8, 0x00, 0xF8, 0, 0, 0, 0]);
        d
    }

    #[test]
    fn reads_tex_files() {
        let t = read_tex(&tex()).unwrap();
        assert_eq!((t.width, t.height), (4, 4));
        assert_eq!(&t.rgba[..4], &[255, 0, 0, 255]);
        assert!(read_tex(&tex()[..0x31]).is_err());
    }

    /// Packs `raw` the way the newest games do: a GDeflate tile stream.
    fn gdeflated(raw: &[u8]) -> Vec<u8> {
        let tile = 64 * 1024;
        let mut c = gdeflate::Compressor::new(gdeflate::CompressionLevel::Level1).unwrap();
        let packed = c.compress(raw, tile).unwrap();
        let count = packed.tiles.len();
        let mut blob = vec![0u8; 8 + count * 4];
        blob[..2].copy_from_slice(&[4, 0xfb]);
        blob[2..4].copy_from_slice(&(count as u16).to_le_bytes());
        blob[4..8].copy_from_slice(&(1u32 | ((raw.len() % tile) as u32) << 2).to_le_bytes());
        let mut end = 0u32;
        for i in 1..count {
            end += packed.tiles[i - 1].compressed_size;
            blob[8 + i * 4..12 + i * 4].copy_from_slice(&end.to_le_bytes());
        }
        blob[8..12].copy_from_slice(&packed.tiles[count - 1].compressed_size.to_le_bytes());
        blob.extend_from_slice(&packed.bytes);
        blob
    }

    #[test]
    fn unpacking_gdeflate_restores_the_image() {
        let raw: Vec<u8> = (0..150_000u32).map(|i| (i * 7 % 251) as u8).collect();
        assert_eq!(decompress_gdeflate(&gdeflated(&raw)).unwrap(), raw);
        let mut broken = gdeflated(&raw[..]);
        broken.truncate(broken.len() - 8);
        assert!(decompress_gdeflate(&broken).is_err());
    }

    #[test]
    fn reads_gdeflate_tex_files() {
        let (w, h) = (8u16, 8u16);
        let pixels = [0u8; 64];
        let block = gdeflated(&pixels);
        let mut d = vec![0u8; 0x38];
        d[..4].copy_from_slice(b"TEX\0");
        d[4..8].copy_from_slice(&250_813_143u32.to_le_bytes());
        d[8..10].copy_from_slice(&w.to_le_bytes());
        d[10..12].copy_from_slice(&h.to_le_bytes());
        d[14] = 1; // one image
        d[15] = 16; // one mip of 16 bytes of header
        d[16..20].copy_from_slice(&98u32.to_le_bytes()); // BC7
        d[0x28..0x30].copy_from_slice(&0u64.to_le_bytes());
        d[0x30..0x34].copy_from_slice(&32u32.to_le_bytes()); // pitch
        d[0x34..0x38].copy_from_slice(&64u32.to_le_bytes()); // size
        d.extend_from_slice(&(block.len() as u32).to_le_bytes());
        d.extend_from_slice(&0u32.to_le_bytes());
        d.extend_from_slice(&block);
        let t = read_tex(&d).unwrap();
        assert_eq!((t.width, t.height), (8, 8));
        assert_eq!(t.rgba.len(), 64 * 4);
    }

    #[test]
    fn finds_textures_and_materials_on_disk() {
        let root = std::env::temp_dir().join(format!("retex_test_{}", std::process::id()));
        let tree = root.join("natives/stm/Escape/Character/Player/mesh");
        std::fs::create_dir_all(&tree).unwrap();
        // Mixed case on purpose.
        std::fs::create_dir_all(root.join("natives/stm/a/B")).unwrap();
        std::fs::write(root.join("natives/stm/a/B/Body_ALBM.tex.190820018"), tex()).unwrap();
        std::fs::write(tree.join("pl.mesh.1902042334"), b"x").unwrap();
        std::fs::write(tree.join("pl.mdf2.13"), mdf()).unwrap();
        let mesh = tree.join("pl.mesh.1902042334");
        assert_eq!(find_mdf(&mesh).unwrap().1, 13);
        assert!(find_texture(&mesh, "A/b/body_albm.tex").is_some());
        assert!(find_texture(&mesh, "a/b/missing.tex").is_none());
        let cache = root.join("cache");
        let m = materials(&mesh, &[("Body_Mat", "")], &cache, &|s| println!("{s}"));
        let refs = &m["body_mat"].textures;
        assert_eq!(refs.len(), 1);
        assert!(!cache.exists());
        assert!(crate::cache::image(refs[0].path.as_ref().unwrap()).is_some());
        assert!(refs[0].pixels.is_some());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn matches_local_maps_without_an_mdf() {
        let dir = std::env::temp_dir().join(format!("retex_loose_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for file in ["pl01_body_ALBM.tex.11", "pl01_hand_albm.tex.11", "pl02_leg_albm.tex.11"] {
            std::fs::write(dir.join(file), tex()).unwrap();
        }
        let wanted = [("m_body", ""), ("m_glove", ""), ("m_leg", "")];
        let found = materials(&dir.join("pl01.mesh.1808282334"), &wanted, &dir.join("cache"), &|_| {});
        assert!(found["m_body"].textures[0].pixels.is_some());
        assert_eq!(found["m_glove"].textures[0].name, "pl01_hand_albm");
        assert!(!found.contains_key("m_leg"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reads_sample_mdf_if_provided() {
        let Ok(path) = std::env::var("MDF_SAMPLE") else { return };
        // The version is the number after the last dot, like the app reads it.
        let version = path.rsplit('.').next().unwrap_or("13").parse().unwrap_or(13);
        let m = parse_mdf(&std::fs::read(path).unwrap(), version).unwrap();
        for x in &m {
            println!("{} {:?}", x.name, x.textures.iter().filter(|t| !is_placeholder(&t.1)).collect::<Vec<_>>());
        }
        assert!(!m.is_empty());
    }

    #[test]
    fn dumps_textures_if_provided() {
        let Ok(list) = std::env::var("TEX_DUMP") else { return };
        for f in list.split(':') {
            let t = read_tex(&std::fs::read(f).unwrap()).unwrap();
            image::save_buffer(Path::new(&format!("/tmp/texdump_{}.png", Path::new(f).file_name().unwrap().to_string_lossy())), &t.rgba, t.width as u32, t.height as u32, image::ColorType::Rgba8).unwrap();
        }
    }
}
