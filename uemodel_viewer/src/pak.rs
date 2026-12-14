//! Reader for unencrypted Unreal Engine `.pak` archives.
//!
//! Supports pak versions 1 to 11: the legacy index used up to version 9 and
//! the path-hash + directory index used by versions 10 and 11. Stored files
//! and files compressed with zlib, gzip, Zstd or Oodle (through `oozextract`)
//! can be read. LZ4 compressed files, frozen indexes, encrypted indexes and
//! encrypted files are reported as unsupported.
//!
//! The archive itself stays on disk; only the index and the requested files
//! are read, so opening a multi-gigabyte pak does not load it into memory.
//!
//! Unlike an IoStore container, a pak package is split into separate
//! `.uasset`, `.uexp` and `.ubulk` members, so a caller that wants to parse
//! a cooked asset has to join those members itself.

use anyhow::{anyhow, bail, ensure, Context, Result};
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::Mutex,
};

const MAGIC: u32 = 0x5A6F12E1;
const HASH_SIZE: usize = 20;
const METHOD_NAME_LEN: usize = 32;
/// The footer is at most 222 bytes; leave room for a few magic-looking bytes.
const MAX_FOOTER: u64 = 1024;
/// `FPakEntry::Flags` bit for an encrypted file.
const FLAG_ENCRYPTED: u8 = 1;
/// `FPakEntry::Flags` bit for a delete record (pak version 6 and newer).
const FLAG_DELETED: u8 = 2;
/// A pak entry header (`FPakEntry`) without its name or compression blocks.
const ENTRY_HEADER_SIZE: u64 = 53;

#[derive(Clone, Copy, Debug)]
struct Block {
    start: u64,
    end: u64,
}

/// The parts of a pak entry that the reader needs, before it gets a name.
#[derive(Clone)]
struct RawEntry {
    offset: u64,
    compressed: u64,
    uncompressed: u64,
    /// Index into `Container::methods`.
    method: usize,
    blocks: Vec<Block>,
    /// Size of the entry header that is repeated in front of the file data.
    header: u64,
    /// Uncompressed size of one compression block; 0 when unknown.
    block_size: u64,
    encrypted: bool,
}

/// A file found in a pak archive.
#[derive(Clone, Debug)]
pub struct FileEntry {
    /// Virtual path, including the pak mount point.
    pub name: String,
    /// Uncompressed size in bytes.
    pub size: u64,
    offset: u64,
    compressed: u64,
    uncompressed: u64,
    method: usize,
    blocks: Vec<Block>,
    header: u64,
    block_size: u64,
    encrypted: bool,
}

impl FileEntry {
    fn new(name: String, raw: RawEntry) -> Self {
        let RawEntry { offset, compressed, uncompressed, method, blocks, header, block_size, encrypted } = raw;
        Self { name, size: uncompressed, offset, compressed, uncompressed, method, blocks, header, block_size, encrypted }
    }

    pub fn is_compressed(&self) -> bool {
        self.method != 0
    }

    pub fn is_encrypted(&self) -> bool {
        self.encrypted
    }

    pub fn compressed_size(&self) -> u64 {
        self.compressed
    }

    pub fn uncompressed_size(&self) -> u64 {
        self.uncompressed
    }
}

struct Footer {
    version: u32,
    index_offset: u64,
    index_size: u64,
    /// Offset of the footer magic. The index has to end before it.
    magic_pos: u64,
    encrypted: bool,
    frozen: bool,
    /// Index 0 is always "none"; the rest come from the footer.
    methods: Vec<String>,
    /// Number of compression names stored in the footer (not counting "none").
    method_count: usize,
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
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into()?))
    }
    fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into()?))
    }
    /// Unreal serializes a bool as a 32-bit value in the pak index.
    fn boolean(&mut self) -> Result<bool> {
        Ok(self.u32()? != 0)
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

/// A file in a pak archive. The index is parsed on open; file contents are
/// read on demand, so opening a large pak is cheap.
pub struct Container {
    pub path: PathBuf,
    /// The mount point stored in the index, such as `../../../Game/`.
    pub mount: String,
    pub version: u32,
    pub files: Vec<FileEntry>,
    file: Mutex<File>,
    methods: Vec<String>,
    /// Lowercase path to index into `files`.
    by_name: HashMap<String, usize>,
}

fn legacy_methods() -> Vec<String> {
    ["none", "zlib", "gzip", "oodle", "lz4", "zstd"].iter().map(|s| (*s).to_owned()).collect()
}

/// Map the old `ECompressionFlags` value of a version 7 or older entry to an
/// index in `legacy_methods`.
fn legacy_method(flags: u32) -> Result<usize> {
    if flags == 0 {
        Ok(0)
    } else if flags & 1 != 0 {
        Ok(1) // COMPRESS_ZLIB
    } else if flags & 2 != 0 {
        Ok(2) // COMPRESS_GZIP
    } else if flags & 4 != 0 {
        Ok(3) // COMPRESS_Custom, usually Oodle or LZ4
    } else {
        bail!("this pak uses compression flags {flags:#x}, which are not supported")
    }
}

fn read_at(file: &mut File, offset: u64, len: usize) -> Result<Vec<u8>> {
    let mut buf = vec![0u8; len];
    file.seek(SeekFrom::Start(offset)).context("could not seek in the pak")?;
    file.read_exact(&mut buf).context("the pak is shorter than its index says")?;
    Ok(buf)
}

/// A few games (Black Myth: Wukong, for one) write one extra byte in front of
/// the copy of the entry header that precedes each file, which makes the data
/// start one byte later than the index says. Find it by comparing the header
/// copy at the entry position with the values stored in the index.
fn entry_pad(file: &mut File, files: &[FileEntry], version: u32) -> u64 {
    if version < 10 {
        return 0;
    }
    let mut score = [0u32; 2];
    for f in files.iter().filter(|f| !f.encrypted && f.size > 0).take(16) {
        for (i, pad) in [0u64, 1u64].into_iter().enumerate() {
            let Some(at) = f.offset.checked_add(pad) else { continue };
            let Ok(b) = read_at(file, at, 32) else { continue };
            let compressed = i64::from_le_bytes(b[8..16].try_into().expect("8 bytes"));
            let uncompressed = i64::from_le_bytes(b[16..24].try_into().expect("8 bytes"));
            let method = u32::from_le_bytes(b[24..28].try_into().expect("4 bytes")) as usize;
            let expected = if f.method == 0 { f.uncompressed } else { f.compressed };
            if method == f.method && uncompressed == f.uncompressed as i64 && compressed == expected as i64 {
                score[i] += 1;
            }
        }
    }
    if score[1] > score[0] { 1 } else { 0 }
}

fn footer_bytes<'a>(tail: &'a [u8], at: usize, offset: usize, len: usize) -> Result<&'a [u8]> {
    let start = at.checked_add(offset).ok_or_else(|| anyhow!("the pak footer is truncated"))?;
    let end = start.checked_add(len).ok_or_else(|| anyhow!("the pak footer is truncated"))?;
    tail.get(start..end).ok_or_else(|| anyhow!("the pak footer is truncated"))
}

/// Find and parse the footer. The footer sits at the end of the file, but a
/// few magic-looking bytes can occur in the index, so every candidate is
/// validated and the last usable one wins.
fn read_footer(file: &mut File, len: u64) -> Result<Footer> {
    ensure!(len >= 44, "not an Unreal pak file (too small)");
    let tail_len = len.min(MAX_FOOTER) as usize;
    let tail_start = len - tail_len as u64;
    let tail = read_at(file, tail_start, tail_len)?;
    let magic = MAGIC.to_le_bytes();
    let mut first_error = None;
    for i in (0..=tail_len - 4).rev() {
        if tail[i..i + 4] != magic {
            continue;
        }
        match parse_footer(&tail, i, tail_start + i as u64, len) {
            Ok(footer) => return Ok(footer),
            Err(e) => {
                if first_error.is_none() {
                    first_error = Some(e);
                }
            }
        }
    }
    Err(first_error.unwrap_or_else(|| anyhow!("not an Unreal pak file (no footer found)")))
}

fn parse_footer(tail: &[u8], at: usize, magic_pos: u64, len: u64) -> Result<Footer> {
    let version = u32::from_le_bytes(footer_bytes(tail, at, 4, 4)?.try_into()?);
    ensure!((1..=11).contains(&version), "pak version {version} is not supported");
    // Most paks put the index position right after the version, but some
    // tools write an extra 16-bit field there, so try the known sizes.
    let extras: &[usize] = if version >= 8 { &[0, 2, 4, 6, 8] } else { &[0] };
    let mut last_error = None;
    for &extra in extras {
        match parse_footer_fields(tail, at, magic_pos, len, version, extra) {
            Ok(footer) => return Ok(footer),
            Err(e) => last_error = Some(e),
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow!("not an Unreal pak file (bad footer)")))
}

fn parse_footer_fields(tail: &[u8], at: usize, magic_pos: u64, len: u64, version: u32, extra: usize) -> Result<Footer> {
    let index_offset = i64::from_le_bytes(footer_bytes(tail, at, 8 + extra, 8)?.try_into()?);
    let index_size = i64::from_le_bytes(footer_bytes(tail, at, 16 + extra, 8)?.try_into()?);
    ensure!(index_offset >= 0 && index_size > 0, "the pak footer has a bad index position");
    let (index_offset, index_size) = (index_offset as u64, index_size as u64);
    let index_end = index_offset.checked_add(index_size).ok_or_else(|| anyhow!("the pak footer has a bad index size"))?;
    ensure!(index_end <= len && index_end <= magic_pos, "the pak index lies outside the file");

    // Everything after the 20-byte index hash is the compression method table
    // (version 8 and newer) and, for version 9 only, the frozen-index flag.
    // The key GUID and encrypted-index flag sit in front of the magic, so they
    // do not change this length.
    let rest = len.checked_sub(magic_pos).and_then(|r| r.checked_sub(44)).ok_or_else(|| anyhow!("the pak footer is truncated"))?;
    ensure!(rest >= extra as u64, "the pak footer is truncated");
    let (methods, method_count, frozen) = if version >= 8 {
        let rest = rest - extra as u64;
        // Version 9 writes the frozen flag, but some tools leave it out.
        let frozen_len = if version == 9 && rest % METHOD_NAME_LEN as u64 == 1 { 1 } else { 0 };
        let names_bytes = rest - frozen_len;
        ensure!(names_bytes > 0 && names_bytes % METHOD_NAME_LEN as u64 == 0, "unexpected pak footer layout");
        let count = (names_bytes / METHOD_NAME_LEN as u64) as usize;
        ensure!(count <= 8, "unexpected number of compression methods");
        let mut methods = vec!["none".to_owned()];
        for i in 0..count {
            let raw = footer_bytes(tail, at, 44 + extra + i * METHOD_NAME_LEN, METHOD_NAME_LEN)?;
            let end = raw.iter().position(|&b| b == 0).unwrap_or(METHOD_NAME_LEN);
            let name = String::from_utf8_lossy(&raw[..end]).trim().to_owned();
            // A false magic inside the index would be followed by binary garbage.
            ensure!(name.bytes().all(|b| b.is_ascii_graphic() || b == b' '), "the pak footer is corrupt");
            methods.push(name);
        }
        ensure!(methods.iter().skip(1).any(|m| !m.is_empty()), "the pak footer names no compression methods");
        let frozen = if frozen_len == 1 { footer_bytes(tail, at, 44 + extra + count * METHOD_NAME_LEN, 1)?[0] != 0 } else { false };
        (methods, count, frozen)
    } else {
        ensure!(rest == 0, "unexpected pak footer layout");
        (legacy_methods(), 0, false)
    };

    // Versions 4 and newer put the encryption GUID and the encrypted-index
    // flag in front of the magic; the flag is the byte right before it.
    let encrypted = version >= 4 && at > 0 && tail[at - 1] == 1;
    Ok(Footer { version, index_offset, index_size, magic_pos, encrypted, frozen, methods, method_count })
}

/// Read a full `FPakEntry` as serialized in a legacy or a non-encoded index.
fn read_full_entry(c: &mut Cur, footer: &Footer) -> Result<RawEntry> {
    let start = c.p;
    let offset = c.i64()?;
    let compressed = c.i64()?;
    let uncompressed = c.i64()?;
    ensure!(offset >= 0 && compressed >= 0 && uncompressed >= 0, "negative size in the pak index");
    let method = c.u32()? as usize;
    ensure!(method < footer.methods.len(), "compression method {method} is not listed in the pak footer");
    c.take(HASH_SIZE)?;
    let mut blocks = Vec::new();
    if method != 0 {
        let n = c.count(16)?;
        blocks.reserve(n);
        for _ in 0..n {
            let start = c.i64()?;
            let end = c.i64()?;
            ensure!(start >= 0 && end >= start, "corrupt compression block");
            blocks.push(Block { start: start as u64, end: end as u64 });
        }
    }
    let flags = c.u8()?;
    let encrypted = flags & FLAG_ENCRYPTED != 0;
    let block_size = c.u32()? as u64;
    let header = (c.p - start) as u64;
    let offset = offset as u64;
    // Relative chunk offsets were introduced in version 5.
    if footer.version >= 5 {
        for b in &mut blocks {
            b.start = b.start.checked_add(offset).ok_or_else(|| anyhow!("bad compression block"))?;
            b.end = b.end.checked_add(offset).ok_or_else(|| anyhow!("bad compression block"))?;
        }
    }
    Ok(RawEntry { offset, compressed: compressed as u64, uncompressed: uncompressed as u64, method, blocks, header, block_size, encrypted })
}

/// Read a 32- or 64-bit size field from a compact pak entry.
fn read_entry_size(c: &mut Cur<'_>, safe: bool) -> Result<u64> {
    let v = if safe { c.u32()? as i64 } else { c.i64()? };
    ensure!(v >= 0, "negative size in the pak index");
    Ok(v as u64)
}

/// Read an entry from the compact table used by the version 10 and 11 index.
fn read_encoded_entry(encoded: &[u8], at: usize, methods_len: usize) -> Result<RawEntry> {
    let mut c = Cur::new(encoded, at);
    let bits = c.u32()?;
    let block_size = if bits & 0x3f == 0x3f { c.u32()? as u64 } else { ((bits & 0x3f) as u64) << 11 };
    let method = ((bits >> 23) & 0x3f) as usize;
    ensure!(method < methods_len, "compression method {method} is not listed in the pak footer");
    let offset = read_entry_size(&mut c, bits & (1 << 31) != 0)?;
    let uncompressed = read_entry_size(&mut c, bits & (1 << 30) != 0)?;
    let compressed = if method != 0 { read_entry_size(&mut c, bits & (1 << 29) != 0)? } else { uncompressed };
    let encrypted = bits & (1 << 22) != 0;
    let count = ((bits >> 6) & 0xffff) as usize;
    ensure!(method != 0 || count == 0, "stored pak entry has compression blocks");
    // A single-block entry does not store a block size; the whole file is the block.
    let block_size = if count == 1 { uncompressed } else { block_size };
    let header = ENTRY_HEADER_SIZE + if method != 0 { 4 + 16 * count as u64 } else { 0 };
    let mut blocks = Vec::new();
    if count == 1 && !encrypted {
        let start = offset.checked_add(header).ok_or_else(|| anyhow!("bad file offset"))?;
        let end = start.checked_add(compressed).ok_or_else(|| anyhow!("bad file size"))?;
        blocks.push(Block { start, end });
    } else if count > 0 {
        let mut start = offset.checked_add(header).ok_or_else(|| anyhow!("bad file offset"))?;
        for _ in 0..count {
            let len = c.u32()? as u64;
            let end = start.checked_add(len).ok_or_else(|| anyhow!("bad compression block"))?;
            blocks.push(Block { start, end });
            let step = if encrypted { (len + 15) & !15 } else { len };
            start = start.checked_add(step).ok_or_else(|| anyhow!("bad compression block"))?;
        }
    }
    Ok(RawEntry { offset, compressed, uncompressed, method, blocks, header, block_size, encrypted })
}

/// Join a pak mount point, directory and file name. Unreal stores the mount
/// point with a trailing slash and the directory with a leading slash, but
/// the directory part is also relative when the mount point does not end in a
/// slash.
fn join_path(mount: &str, dir: &str, file: &str) -> String {
    let dir = if mount.ends_with('/') && dir.starts_with('/') { &dir[1..] } else { dir };
    format!("{mount}{dir}{file}")
}

fn parse_legacy_index(index: &[u8], footer: &Footer) -> Result<(String, Vec<FileEntry>)> {
    let mut c = Cur::new(index, 0);
    let mount = c.fstring()?;
    let count = c.count(8)?;
    // Version 8 had two layouts: the original one used a byte for the method,
    // UE4.23 added a fifth compression name and widened it to 32 bits.
    let method_width = if footer.version == 8 && footer.method_count < 5 { 1 } else { 4 };
    let mut files = Vec::with_capacity(count);
    for _ in 0..count {
        let name = c.fstring()?;
        let start = c.p;
        let offset = c.i64()?;
        let compressed = c.i64()?;
        let uncompressed = c.i64()?;
        ensure!(offset >= 0 && compressed >= 0 && uncompressed >= 0, "negative size in the pak index");
        let method = if footer.version >= 8 {
            if method_width == 1 { c.u8()? as usize } else { c.u32()? as usize }
        } else {
            legacy_method(c.u32()?)?
        };
        ensure!(method < footer.methods.len(), "compression method {method} is not listed in the pak footer");
        if footer.version < 2 {
            c.take(8)?; // timestamp
        }
        c.take(HASH_SIZE)?;
        let mut blocks = Vec::new();
        let mut encrypted = false;
        let mut deleted = false;
        let mut block_size = 0;
        if footer.version >= 3 {
            if method != 0 {
                let n = c.count(16)?;
                blocks.reserve(n);
                for _ in 0..n {
                    let start = c.i64()?;
                    let end = c.i64()?;
                    ensure!(start >= 0 && end >= start, "corrupt compression block");
                    blocks.push(Block { start: start as u64, end: end as u64 });
                }
            }
            let flags = c.u8()?;
            encrypted = flags & FLAG_ENCRYPTED != 0;
            deleted = flags & FLAG_DELETED != 0;
            block_size = c.u32()? as u64;
        } else {
            // Versions 1 and 2 predate compressed entries, so the entry stops
            // after its hash: no compression blocks, flags or block size.
            ensure!(method == 0, "pak versions before 3 do not support compression");
        }
        let header = (c.p - start) as u64;
        let offset = offset as u64;
        // Relative chunk offsets were introduced in version 5.
        if footer.version >= 5 {
            for b in &mut blocks {
                b.start = b.start.checked_add(offset).ok_or_else(|| anyhow!("bad compression block"))?;
                b.end = b.end.checked_add(offset).ok_or_else(|| anyhow!("bad compression block"))?;
            }
        }
        if !deleted {
            files.push(FileEntry::new(join_path(&mount, "", &name), RawEntry { offset, compressed: compressed as u64, uncompressed: uncompressed as u64, method, blocks, header, block_size, encrypted }));
        }
    }
    Ok((mount, files))
}

fn parse_directory_index(dir: &[u8], mount: &str, encoded: &[u8], non_encoded: &[RawEntry], methods_len: usize) -> Result<Vec<FileEntry>> {
    let mut c = Cur::new(dir, 0);
    let dir_count = c.count(8)?;
    let mut files = Vec::new();
    for _ in 0..dir_count {
        let dir_name = c.fstring()?;
        let file_count = c.count(8)?;
        for _ in 0..file_count {
            let name = c.fstring()?;
            let location = c.i32()?;
            if location == i32::MIN {
                continue; // deleted file
            }
            let raw = if location >= 0 {
                read_encoded_entry(encoded, location as usize, methods_len)?
            } else {
                let index = (-(location as i64) - 1) as usize;
                non_encoded.get(index).cloned().ok_or_else(|| anyhow!("the pak directory index points at a missing entry"))?
            };
            files.push(FileEntry::new(join_path(mount, &dir_name, &name), raw));
        }
    }
    Ok(files)
}

fn parse_updated_index(file: &mut File, index: &[u8], footer: &Footer) -> Result<(String, Vec<FileEntry>)> {
    let mut c = Cur::new(index, 0);
    let mount = c.fstring()?;
    let count = c.count(8)?;
    let _path_hash_seed = c.u64()?;
    let _has_path_hash = c.boolean()?;
    let _path_hash_offset = c.i64()?;
    let _path_hash_size = c.i64()?;
    c.take(HASH_SIZE)?;
    let has_dir = c.boolean()?;
    let dir_offset = c.i64()?;
    let dir_size = c.i64()?;
    c.take(HASH_SIZE)?;
    ensure!(has_dir, "the pak has no directory index");
    ensure!(dir_offset >= 0 && dir_size >= 0, "the pak directory index has a bad position");
    let (dir_offset, dir_size) = (dir_offset as u64, dir_size as u64);
    let dir_end = dir_offset.checked_add(dir_size).ok_or_else(|| anyhow!("the pak directory index has a bad size"))?;
    ensure!(dir_end <= footer.magic_pos, "the pak directory index lies outside the file");

    let encoded_size = c.count(1)?;
    let encoded = c.take(encoded_size)?;
    let non_count = c.count(8)?;
    let mut non_encoded = Vec::with_capacity(non_count);
    for _ in 0..non_count {
        non_encoded.push(read_full_entry(&mut c, footer)?);
    }

    let dir = read_at(file, dir_offset, usize::try_from(dir_size).context("the pak directory index is too large")?)?;
    let files = parse_directory_index(&dir, &mount, encoded, &non_encoded, footer.methods.len())?;
    ensure!(files.len() <= count, "the pak directory index has more files than its header says");
    Ok((mount, files))
}

impl Container {
    /// Open a `.pak` file. Only the index is read here; file contents are read
    /// by [`read`](Self::read) or [`read_file`](Self::read_file).
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path).with_context(|| format!("could not read {}", path.display()))?;
        let len = file.metadata().with_context(|| format!("could not read {}", path.display()))?.len();
        let footer = read_footer(&mut file, len)?;
        ensure!(!footer.encrypted, "this pak has an encrypted index; only unencrypted paks can be read");
        ensure!(!footer.frozen, "this pak uses a frozen index, which is not supported");
        let index = read_at(&mut file, footer.index_offset, usize::try_from(footer.index_size).context("the pak index is too large")?)?;
        let (mount, mut files) = if footer.version >= 10 {
            parse_updated_index(&mut file, &index, &footer)?
        } else {
            parse_legacy_index(&index, &footer)?
        };
        // The entry header copied in front of the data can be one byte longer
        // than the index says; shift the data offsets to match.
        let pad = entry_pad(&mut file, &files, footer.version);
        if pad > 0 {
            for f in &mut files {
                f.header += pad;
                if footer.version >= 5 {
                    for b in &mut f.blocks {
                        b.start += pad;
                        b.end += pad;
                    }
                }
            }
        }
        files.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        let by_name: HashMap<String, usize> = files.iter().enumerate().map(|(i, f)| (f.name.to_lowercase(), i)).collect();
        Ok(Self { path: path.to_owned(), mount, version: footer.version, files, file: Mutex::new(file), methods: footer.methods, by_name })
    }

    fn read_bytes(&self, offset: u64, len: usize) -> Result<Vec<u8>> {
        let mut file = self.file.lock().map_err(|_| anyhow!("the pak file is busy"))?;
        read_at(&mut file, offset, len)
    }

    /// Read and, when needed, decompress one file from the archive.
    pub fn read(&self, entry: &FileEntry) -> Result<Vec<u8>> {
        ensure!(!entry.encrypted, "{} is encrypted; encrypted pak files are not supported", entry.name);
        let size = usize::try_from(entry.uncompressed).context("the file is too large to load")?;
        if size == 0 {
            return Ok(Vec::new());
        }
        if entry.method == 0 {
            let start = entry.offset.checked_add(entry.header).ok_or_else(|| anyhow!("{} has a bad offset", entry.name))?;
            return self.read_bytes(start, size);
        }
        ensure!(!entry.blocks.is_empty(), "{} has no compression blocks", entry.name);
        let method = self.methods.get(entry.method).map(|s| s.as_str()).unwrap_or("");
        ensure!(!method.is_empty(), "{} uses a compression method the pak does not name", entry.name);
        let mut out = Vec::with_capacity(size);
        for block in &entry.blocks {
            ensure!(block.end >= block.start, "{} has a corrupt compression block", entry.name);
            let raw = self.read_bytes(block.start, usize::try_from(block.end - block.start).context("a compression block is too large")?)?;
            // Blocks decompress to `block_size` bytes, except the last one,
            // which holds whatever is left. Oodle needs the exact size.
            let left = size.saturating_sub(out.len());
            let block_out = if entry.block_size == 0 { left } else { left.min(usize::try_from(entry.block_size).unwrap_or(usize::MAX)) };
            ensure!(block_out > 0, "{} has a corrupt compression block", entry.name);
            if method.eq_ignore_ascii_case("zlib") {
                let mut v = Vec::new();
                flate2::read::ZlibDecoder::new(&raw[..])
                    .take(block_out as u64 + 1)
                    .read_to_end(&mut v)
                    .with_context(|| format!("the zlib data of {} is corrupt", entry.name))?;
                out.extend_from_slice(&v);
            } else if method.eq_ignore_ascii_case("gzip") {
                let mut v = Vec::new();
                flate2::read::GzDecoder::new(&raw[..])
                    .take(block_out as u64 + 1)
                    .read_to_end(&mut v)
                    .with_context(|| format!("the gzip data of {} is corrupt", entry.name))?;
                out.extend_from_slice(&v);
            } else if method.eq_ignore_ascii_case("zstd") {
                let mut v = Vec::new();
                ruzstd::StreamingDecoder::new(&raw[..])
                    .map_err(|e| anyhow!("the zstd data of {} is corrupt: {e}", entry.name))?
                    .take(block_out as u64 + 1)
                    .read_to_end(&mut v)
                    .with_context(|| format!("the zstd data of {} is corrupt", entry.name))?;
                out.extend_from_slice(&v);
            } else if method.eq_ignore_ascii_case("oodle") {
                let mut v = vec![0u8; block_out];
                let n = oozextract::Extractor::new()
                    .read_from_slice(&raw[..], &mut v)
                    .map_err(|e| anyhow!("the Oodle data of {} is corrupt: {e:?}", entry.name))?;
                ensure!(n == v.len(), "the Oodle data of {} is shorter than expected", entry.name);
                out.extend_from_slice(&v);
            } else if method.eq_ignore_ascii_case("none") {
                out.extend_from_slice(&raw);
            } else {
                bail!("{} uses {method} compression, which is not supported", entry.name);
            }
        }
        ensure!(out.len() == size, "{} decompressed to {} bytes instead of {}", entry.name, out.len(), size);
        Ok(out)
    }

    /// Read a file by its virtual path. The lookup is case-insensitive and
    /// accepts backslashes.
    pub fn read_file(&self, name: &str) -> Result<Vec<u8>> {
        let key = name.replace('\\', "/").to_ascii_lowercase();
        let &index = self.by_name.get(&key).ok_or_else(|| anyhow!("{name} is not in the pak"))?;
        self.read(&self.files[index])
    }

    /// Find a file by its virtual path, case-insensitively.
    pub fn find(&self, name: &str) -> Option<&FileEntry> {
        let key = name.replace('\\', "/").to_ascii_lowercase();
        self.by_name.get(&key).map(|&i| &self.files[i])
    }

    /// The name shown for the archive.
    pub fn title(&self) -> String {
        self.path.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_paths() {
        assert_eq!(join_path("../../../Game/", "/Content/", "a.uasset"), "../../../Game/Content/a.uasset");
        assert_eq!(join_path("../../../Game/", "Content/", "a.uasset"), "../../../Game/Content/a.uasset");
        assert_eq!(join_path("/", "", "a.uasset"), "/a.uasset");
    }

    #[test]
    fn legacy_compression_flags() {
        assert_eq!(legacy_method(0).unwrap(), 0);
        assert_eq!(legacy_method(1).unwrap(), 1);
        assert_eq!(legacy_method(2).unwrap(), 2);
        assert_eq!(legacy_method(4).unwrap(), 3);
        assert!(legacy_method(0x80).is_err());
    }

    #[test]
    fn reads_sample_if_provided() {
        let Ok(path) = std::env::var("PAK_SAMPLE") else { return };
        let c = Container::open(Path::new(&path)).unwrap();
        // Read one stored file so the footer, index and data offset are all used.
        if let Some(entry) = c.files.iter().find(|f| !f.is_compressed() && f.size > 0) {
            assert_eq!(c.read(entry).unwrap().len() as u64, entry.size);
        }
    }

    #[test]
    fn dumps_files_if_provided() {
        let Ok(path) = std::env::var("PAK_DUMP") else { return };
        let c = Container::open(Path::new(&path)).unwrap();
        let dir = std::env::temp_dir().join("pakdump");
        std::fs::create_dir_all(&dir).unwrap();
        for f in &c.files {
            print!("{} {} {} {:?}", f.name, f.size, f.compressed_size(), c.methods.get(f.method));
            match c.read(f) {
                Ok(b) => {
                    println!(" -> {} bytes", b.len());
                    if f.name.ends_with(".uasset") || f.name.ends_with(".uexp") {
                        let n = f.name.trim_start_matches("../../../").replace('/', "__");
                        std::fs::write(dir.join(n), b).unwrap();
                    }
                }
                Err(e) => println!(" FAIL {e:#}"),
            }
        }
    }
}
