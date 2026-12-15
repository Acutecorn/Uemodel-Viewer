//! Reader boundary for classic split Unreal packages (`.uasset` + `.uexp`).
//!
//! This deliberately does not guess at cooked package summaries or unversioned
//! property layouts. Those are version- and game-specific; treating arbitrary
//! bytes as export data can silently produce corrupt geometry.

use crate::uemodel::Model;
use anyhow::{anyhow, bail, ensure, Context, Result};

const PACKAGE_TAG: u32 = 0x9e2a_83c1;

/// The fixed version prefix at the start of a classic package.
///
/// Unreal serializes the tag, legacy file version, UE3 version, UE4 version,
/// UE5 version, and licensee version as six little-endian `i32`s. A zero
/// version tuple is the common cooked/unversioned form and needs the game's
/// engine version and unversioned property schema to read its exports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VersionPrefix {
    pub legacy: i32,
    pub ue3: i32,
    pub ue4: i32,
    pub ue5: i32,
    pub licensee: i32,
}

/// Read and validate only the fixed package version prefix. This does not
/// imply that later summary fields or export data are understood.
pub fn version_prefix(uasset: &[u8]) -> Result<VersionPrefix> {
    ensure!(uasset.len() >= 24, "classic .uasset is shorter than its version prefix");
    let word = |at: usize| i32::from_le_bytes(uasset[at..at + 4].try_into().expect("checked prefix length"));
    let tag = u32::from_le_bytes(uasset[..4].try_into().expect("checked prefix length"));
    ensure!(tag == PACKAGE_TAG, "not a classic Unreal package (bad package tag {tag:#010x})");
    let v = VersionPrefix { legacy: word(4), ue3: word(8), ue4: word(12), ue5: word(16), licensee: word(20) };
    ensure!(v.legacy < 0 || v.legacy > 0, "invalid zero legacy package version");
    Ok(v)
}

#[derive(Clone, Debug)]
pub struct ExportRecord {
    pub class_index: i32,
    pub super_index: i32,
    pub template_index: i32,
    pub outer_index: i32,
    pub name_index: i32,
    pub name_number: i32,
    pub object_flags: u32,
    pub serial_size: u64,
    pub serial_offset: u64,
}

#[derive(Clone, Debug)]
pub struct PackageInfo {
    pub package_name: String,
    pub header_size: usize,
    pub names: Vec<String>,
    pub imports_count: usize,
    pub exports: Vec<ExportRecord>,
}

fn i32_at(bytes: &[u8], at: usize) -> Result<i32> {
    let value = bytes.get(at..at + 4).context("truncated package summary")?;
    Ok(i32::from_le_bytes(value.try_into()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32> {
    let value = bytes.get(at..at + 4).context("truncated package summary")?;
    Ok(u32::from_le_bytes(value.try_into()?))
}

fn read_fstring(bytes: &[u8], at: &mut usize) -> Result<String> {
    let length = i32_at(bytes, *at)?;
    *at += 4;
    ensure!(length >= 0, "negative/UTF-16 FString is not supported in this package table");
    let length = length as usize;
    ensure!(length <= 1_000_000, "unreasonable FString length {length}");
    let raw = bytes.get(*at..at.checked_add(length).context("FString offset overflow")?)
        .context("truncated FString")?;
    *at += length;
    Ok(String::from_utf8_lossy(raw.strip_suffix(&[0]).unwrap_or(raw)).into_owned())
}

/// Decode the verified classic unversioned UE5 package table layout used by
/// Black Myth: Wukong. This is intentionally separate from Zen/IoStore parsing.
pub fn read_wukong_package(uasset: &[u8], uexp_len: usize) -> Result<PackageInfo> {
    let version = version_prefix(uasset)?;
    ensure!(version.legacy <= -8 && version.ue3 == 0 && version.ue4 == 0 && version.ue5 == 0,
        "package is not the supported unversioned UE5 classic layout");
    let mut at = 24usize;
    let custom_versions = i32_at(uasset, at)?;
    at += 4;
    ensure!((0..=1024).contains(&custom_versions), "invalid custom-version count {custom_versions}");
    at = at.checked_add(custom_versions as usize * 20).context("custom-version table overflow")?;
    let header_size = usize::try_from(i32_at(uasset, at)?).context("negative package header size")?;
    at += 4;
    let package_name = read_fstring(uasset, &mut at)?;
    let _package_flags = u32_at(uasset, at)?;
    at += 4;
    let name_count = usize::try_from(i32_at(uasset, at)?).context("negative name count")?;
    at += 4;
    let name_offset = usize::try_from(i32_at(uasset, at)?).context("negative name offset")?;
    at += 4;
    // UE5's soft-object-path table precedes the classic export/import maps.
    let soft_path_count = i32_at(uasset, at)?;
    let soft_path_offset = i32_at(uasset, at + 4)?;
    ensure!(soft_path_count >= 0 && soft_path_offset >= 0, "invalid soft-object-path table");
    at += 8;
    let export_count = usize::try_from(i32_at(uasset, at)?).context("negative export count")?;
    let export_offset = usize::try_from(i32_at(uasset, at + 4)?).context("negative export offset")?;
    let import_count = usize::try_from(i32_at(uasset, at + 8)?).context("negative import count")?;
    let import_offset = usize::try_from(i32_at(uasset, at + 12)?).context("negative import offset")?;
    ensure!(header_size <= uasset.len(), "package header size exceeds .uasset length");
    ensure!(name_count <= 1_000_000 && export_count <= 100_000 && import_count <= 1_000_000,
        "unreasonable package table count");

    let mut name_at = name_offset;
    let mut names = Vec::with_capacity(name_count);
    for _ in 0..name_count {
        names.push(read_fstring(uasset, &mut name_at)?);
        name_at = name_at.checked_add(4).context("name flags offset overflow")?;
        ensure!(name_at <= uasset.len(), "truncated name flags");
    }
    ensure!(name_at <= import_offset, "name map overlaps import map");
    ensure!(import_offset <= export_offset && export_offset <= uasset.len(), "invalid import/export map offsets");
    let export_bytes = export_count.checked_mul(108).context("export map size overflow")?;
    ensure!(export_offset.checked_add(export_bytes).is_some_and(|end| end <= uasset.len()), "truncated UE5 export map");

    let mut exports = Vec::with_capacity(export_count);
    for n in 0..export_count {
        let base = export_offset + n * 108;
        let serial_size = u64::from_le_bytes(uasset[base + 28..base + 36].try_into()?);
        let serial_offset = u64::from_le_bytes(uasset[base + 36..base + 44].try_into()?);
        let record = ExportRecord {
            class_index: i32_at(uasset, base)?,
            super_index: i32_at(uasset, base + 4)?,
            template_index: i32_at(uasset, base + 8)?,
            outer_index: i32_at(uasset, base + 12)?,
            name_index: i32_at(uasset, base + 16)?,
            name_number: i32_at(uasset, base + 20)?,
            object_flags: u32_at(uasset, base + 24)?,
            serial_size,
            serial_offset,
        };
        let local_offset = serial_offset.checked_sub(header_size as u64)
            .context("export serial offset precedes package header")?;
        ensure!(local_offset.checked_add(serial_size).is_some_and(|end| end <= uexp_len as u64),
            "export serial range exceeds .uexp stream");
        ensure!((record.name_index as usize) < names.len(), "export name index is out of bounds");
        exports.push(record);
    }
    Ok(PackageInfo { package_name, header_size, names, imports_count: import_count, exports })
}

/// Parse a classic split skeletal mesh package into the viewer's model type.
/// `uasset` and `uexp` are decompressed bytes from matching pak entries.
pub fn parse(uasset: &[u8], uexp: &[u8], _name: &str) -> Result<Model> {
    ensure!(!uexp.is_empty(), "classic package has an empty .uexp export stream");
    let version = version_prefix(uasset)?;
    if version.legacy <= -8 && version.ue3 == 0 && version.ue4 == 0 && version.ue5 == 0 {
        let package = read_wukong_package(uasset, uexp.len())?;
        bail!("parsed classic UE5 package '{}' ({} exports), but skeletal-mesh property/render-data decoding is not implemented yet", package.package_name, package.exports.len());
    }
    Err(anyhow!("classic package version tuple (legacy {}, UE3 {}, UE4 {}, UE5 {}, licensee {}) is not supported", version.legacy, version.ue3, version.ue4, version.ue5, version.licensee))
}

/// Parse matching split-package files from disk.
pub fn parse_files(uasset: &std::path::Path, uexp: &std::path::Path, name: &str) -> Result<Model> {
    let asset = std::fs::read(uasset).with_context(|| format!("could not read {}", uasset.display()))?;
    let exports = std::fs::read(uexp).with_context(|| format!("could not read {}", uexp.display()))?;
    parse(&asset, &exports, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefix(legacy: i32, ue3: i32, ue4: i32, ue5: i32, licensee: i32) -> Vec<u8> {
        let mut bytes = PACKAGE_TAG.to_le_bytes().to_vec();
        for value in [legacy, ue3, ue4, ue5, licensee] {
            bytes.extend(value.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn reads_classic_version_prefix() {
        assert_eq!(version_prefix(&prefix(-8, 0, 0, 0, 0)).unwrap(), VersionPrefix {
            legacy: -8, ue3: 0, ue4: 0, ue5: 0, licensee: 0,
        });
    }

    #[test]
    fn rejects_bad_or_truncated_prefixes() {
        assert!(version_prefix(&[]).is_err());
        assert!(version_prefix(&[0; 24]).is_err());
    }

    #[test]
    fn rejects_incomplete_unversioned_package_summary() {
        let error = read_wukong_package(&prefix(-8, 0, 0, 0, 0), 6).err().unwrap().to_string();
        assert!(error.contains("truncated package summary"));
    }

    #[test]
    fn reads_wukong_package_if_provided() {
        let (Ok(asset), Ok(exports)) = (std::env::var("CLASSIC_UASSET"), std::env::var("CLASSIC_UEXP")) else { return };
        let asset = std::fs::read(asset).unwrap();
        let exports = std::fs::read(exports).unwrap();
        let package = read_wukong_package(&asset, exports.len()).unwrap();
        assert_eq!(package.header_size, asset.len());
        assert_eq!(package.exports.len(), 1);
        assert_eq!(package.exports[0].serial_size, 1_188_623);
        assert_eq!(package.exports[0].serial_offset, asset.len() as u64);
        assert_eq!(package.names[package.exports[0].name_index as usize], "SK_WuKong_body_HuPi");
    }
}
