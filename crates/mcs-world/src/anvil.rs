//! Anvil region file access and chunk NBT conversion.
//!
//! Vanilla 26.1 stores the overworld under `world/dimensions/minecraft/overworld/region`
//! (`r.x.z.mca`), with an `r.x.z.mca` region layout: an 8 KiB header holding 1024 location
//! entries (3-byte sector offset, 1-byte sector count) and 1024 timestamps, followed by
//! sector-aligned chunk records (`u32` length, compression byte, payload).
//!
//! Chunks are stored as the modern (1.18+) structure: a root compound with `sections`
//! (each `Y`, `block_states {palette, data}`, `biomes {palette, data}`) and
//! `block_entities`. This module converts between that representation and [`Chunk`].

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::read::{GzDecoder, ZlibDecoder};
use flate2::write::ZlibEncoder;
use mcs_data as data;
use mcs_nbt::{NbtError, Tag};

use crate::chunk::{
    BIOME_VOLUME, BlockEntity, Chunk, ChunkPos, DimensionInfo, SECTION_VOLUME, Section,
    props_to_pairs,
};

/// `DataVersion` of Minecraft Java Edition 26.1.2.
pub const DATA_VERSION_26_1_2: i32 = 4790;

const SECTOR_SIZE: usize = 4096;
const HEADER_SIZE: usize = 8192;
const ENTRIES: usize = 1024;
const COMPRESSION_GZIP: u8 = 1;
const COMPRESSION_ZLIB: u8 = 2;
const COMPRESSION_NONE: u8 = 3;
const COMPRESSION_LZ4: u8 = 4;
/// lz4-java `LZ4BlockOutputStream` checksum seed.
const LZ4_SEED: u32 = -1_756_908_916i32 as u32;

/// Compression used when writing chunks to region files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RegionCompression {
    #[default]
    Zlib,
    Lz4,
    None,
}

impl RegionCompression {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "zlib" | "deflate" | "default" => Some(RegionCompression::Zlib),
            "lz4" => Some(RegionCompression::Lz4),
            "none" | "uncompressed" => Some(RegionCompression::None),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            RegionCompression::Zlib => "zlib",
            RegionCompression::Lz4 => "lz4",
            RegionCompression::None => "none",
        }
    }

    fn id(self) -> u8 {
        match self {
            RegionCompression::Zlib => COMPRESSION_ZLIB,
            RegionCompression::Lz4 => COMPRESSION_LZ4,
            RegionCompression::None => COMPRESSION_NONE,
        }
    }
}

fn xxhash32(data: &[u8], seed: u32) -> u32 {
    const P1: u32 = 2_654_435_761;
    const P2: u32 = 2_246_822_519;
    const P3: u32 = 3_266_489_917;
    const P4: u32 = 668_265_263;
    const P5: u32 = 374_761_393;
    let len = data.len();
    let mut i = 0usize;
    let mut h;
    if len >= 16 {
        let mut v1 = seed.wrapping_add(P1).wrapping_add(P2);
        let mut v2 = seed.wrapping_add(P2);
        let mut v3 = seed;
        let mut v4 = seed.wrapping_sub(P1);
        while i + 16 <= len {
            let k1 = u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
            let k2 = u32::from_le_bytes(data[i + 4..i + 8].try_into().unwrap());
            let k3 = u32::from_le_bytes(data[i + 8..i + 12].try_into().unwrap());
            let k4 = u32::from_le_bytes(data[i + 12..i + 16].try_into().unwrap());
            v1 = v1.wrapping_add(k1.wrapping_mul(P2)).rotate_left(13).wrapping_mul(P1);
            v2 = v2.wrapping_add(k2.wrapping_mul(P2)).rotate_left(13).wrapping_mul(P1);
            v3 = v3.wrapping_add(k3.wrapping_mul(P2)).rotate_left(13).wrapping_mul(P1);
            v4 = v4.wrapping_add(k4.wrapping_mul(P2)).rotate_left(13).wrapping_mul(P1);
            i += 16;
        }
        h = v1
            .rotate_left(1)
            .wrapping_add(v2.rotate_left(7))
            .wrapping_add(v3.rotate_left(12))
            .wrapping_add(v4.rotate_left(18));
    } else {
        h = seed.wrapping_add(P5);
    }
    h = h.wrapping_add(len as u32);
    while i + 4 <= len {
        let k = u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
        h = h.wrapping_add(k.wrapping_mul(P3)).rotate_left(17).wrapping_mul(P4);
        i += 4;
    }
    while i < len {
        h = h
            .wrapping_add(u32::from(data[i]).wrapping_mul(P5))
            .rotate_left(11)
            .wrapping_mul(P1);
        i += 1;
    }
    h ^= h >> 15;
    h = h.wrapping_mul(P2);
    h ^= h >> 13;
    h = h.wrapping_mul(P3);
    h ^ (h >> 16)
}

/// Decompresses one raw LZ4 block. `expected` is the uncompressed block length from the
/// surrounding LZ4 block-stream header.
fn lz4_decompress_block(input: &[u8], expected: usize) -> Result<Vec<u8>, AnvilError> {
    let limit = 64 << 20;
    if expected > limit {
        return Err(AnvilError::Corrupt("lz4 block exceeds size limit"));
    }
    let mut out = Vec::with_capacity(expected);
    let mut i = 0usize;
    while i < input.len() {
        let token = input[i];
        i += 1;
        let mut lit_len = usize::from(token >> 4);
        if lit_len == 15 {
            loop {
                if i >= input.len() {
                    return Err(AnvilError::Corrupt("truncated lz4 literal length"));
                }
                let b = input[i];
                i += 1;
                lit_len += usize::from(b);
                if b != 255 {
                    break;
                }
            }
        }
        if i + lit_len > input.len() {
            return Err(AnvilError::Corrupt("truncated lz4 literals"));
        }
        out.extend_from_slice(&input[i..i + lit_len]);
        i += lit_len;
        if out.len() > limit {
            return Err(AnvilError::Corrupt("lz4 output exceeds size limit"));
        }
        if i >= input.len() {
            break;
        }
        if i + 2 > input.len() {
            return Err(AnvilError::Corrupt("truncated lz4 match offset"));
        }
        let offset = usize::from(u16::from_le_bytes([input[i], input[i + 1]]));
        i += 2;
        if offset == 0 || offset > out.len() {
            return Err(AnvilError::Corrupt("invalid lz4 match offset"));
        }
        let mut match_len = usize::from(token & 0x0f);
        if match_len == 15 {
            loop {
                if i >= input.len() {
                    return Err(AnvilError::Corrupt("truncated lz4 match length"));
                }
                let b = input[i];
                i += 1;
                match_len += usize::from(b);
                if b != 255 {
                    break;
                }
            }
        }
        match_len += 4;
        if out.len() + match_len > limit {
            return Err(AnvilError::Corrupt("lz4 output exceeds size limit"));
        }
        let start = out.len() - offset;
        for k in 0..match_len {
            let byte = out[start + k];
            out.push(byte);
        }
    }
    if out.len() != expected {
        return Err(AnvilError::Corrupt("lz4 block length mismatch"));
    }
    Ok(out)
}

/// Greedy hash-table compressor producing a valid raw LZ4 block.
fn lz4_compress_block(input: &[u8]) -> Vec<u8> {
    const HASH_BITS: usize = 14;
    const HASH_SIZE: usize = 1 << HASH_BITS;
    let mut out = Vec::with_capacity(input.len() + input.len() / 200 + 16);
    let mut table = vec![u32::MAX; HASH_SIZE];
    let n = input.len();
    let mut i = 0usize;
    let mut anchor = 0usize;
    let emit_literals = |out: &mut Vec<u8>, token_pos: usize, anchor: usize, end: usize| {
        let lit_len = end - anchor;
        let mut token = 0u8;
        if lit_len >= 15 {
            token |= 0xf0;
            let mut l = lit_len - 15;
            while l >= 255 {
                out.push(255);
                l -= 255;
            }
            out.push(l as u8);
        } else {
            token |= (lit_len as u8) << 4;
        }
        out[token_pos] = token;
        out.extend_from_slice(&input[anchor..end]);
    };
    while i + 12 <= n {
        let v = u32::from_le_bytes([input[i], input[i + 1], input[i + 2], input[i + 3]]);
        let h = (v.wrapping_mul(2_654_435_761) >> (32 - HASH_BITS)) as usize;
        let refp = table[h];
        table[h] = i as u32;
        if refp != u32::MAX {
            let r = refp as usize;
            let dist = i - r;
            if dist > 0 && dist <= 65_535 && input[r..r + 4] == input[i..i + 4] {
                let mut len = 4usize;
                while i + len + 5 <= n && input[r + len] == input[i + len] {
                    len += 1;
                }
                let token_pos = out.len();
                out.push(0);
                emit_literals(&mut out, token_pos, anchor, i);
                out.extend_from_slice(&(dist as u16).to_le_bytes());
                let mut token = out[token_pos];
                let ml = len - 4;
                if ml >= 15 {
                    token |= 0x0f;
                    let mut m = ml - 15;
                    while m >= 255 {
                        out.push(255);
                        m -= 255;
                    }
                    out.push(m as u8);
                } else {
                    token |= ml as u8;
                }
                out[token_pos] = token;
                i += len;
                anchor = i;
                continue;
            }
        }
        i += 1;
    }
    let token_pos = out.len();
    out.push(0);
    emit_literals(&mut out, token_pos, anchor, n);
    out
}

fn lz4_block_header(out: &mut Vec<u8>, method_level: u8, compressed: u32, original: u32, checksum: u32) {
    out.extend_from_slice(b"LZ4Block");
    out.push(method_level);
    out.extend_from_slice(&compressed.to_le_bytes());
    out.extend_from_slice(&original.to_le_bytes());
    out.extend_from_slice(&checksum.to_le_bytes());
}

/// Encodes data in lz4-java's `LZ4BlockOutputStream` framing (used by vanilla region files
/// with compression type 4): repeating `"LZ4Block"` block headers.
fn compress_lz4(data: &[u8]) -> Result<Vec<u8>, AnvilError> {
    let mut out = Vec::with_capacity(data.len() / 2 + 64);
    for chunk in data.chunks(65_536) {
        // lz4-java's Checksum adapter exposes only the low 30 bits of the XXHash32 value.
        let checksum = xxhash32(chunk, LZ4_SEED) & 0x3fff_ffff;
        let compressed = lz4_compress_block(chunk);
        if compressed.len() < chunk.len() {
            lz4_block_header(&mut out, 0x26, compressed.len() as u32, chunk.len() as u32, checksum);
            out.extend_from_slice(&compressed);
        } else {
            lz4_block_header(&mut out, 0x16, chunk.len() as u32, chunk.len() as u32, checksum);
            out.extend_from_slice(chunk);
        }
    }
    // Terminating empty block header (RAW, all lengths zero).
    lz4_block_header(&mut out, 0x16, 0, 0, 0);
    Ok(out)
}

fn decompress_lz4(data: &[u8]) -> Result<Vec<u8>, AnvilError> {
    let limit = 64 << 20;
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        if pos + 21 > data.len() {
            return Err(AnvilError::Corrupt("truncated lz4 block header"));
        }
        if &data[pos..pos + 8] != b"LZ4Block" {
            return Err(AnvilError::Corrupt("invalid lz4 block magic"));
        }
        let method = data[pos + 8];
        let compressed_len =
            u32::from_le_bytes(data[pos + 9..pos + 13].try_into().unwrap()) as usize;
        let original_len =
            u32::from_le_bytes(data[pos + 13..pos + 17].try_into().unwrap()) as usize;
        let checksum = u32::from_le_bytes(data[pos + 17..pos + 21].try_into().unwrap());
        pos += 21;
        if compressed_len == 0 && original_len == 0 {
            break;
        }
        if pos + compressed_len > data.len() {
            return Err(AnvilError::Corrupt("truncated lz4 block payload"));
        }
        if out.len() + original_len > limit {
            return Err(AnvilError::Corrupt("lz4 stream exceeds size limit"));
        }
        let block = &data[pos..pos + compressed_len];
        pos += compressed_len;
        let decoded = match method & 0xf0 {
            0x20 => lz4_decompress_block(block, original_len)?,
            0x10 => {
                if block.len() != original_len {
                    return Err(AnvilError::Corrupt("raw lz4 block length mismatch"));
                }
                block.to_vec()
            }
            _ => {
                return Err(AnvilError::Compression(format!(
                    "unknown lz4 block method {method:#04x}"
                )));
            }
        };
        if (xxhash32(&decoded, LZ4_SEED) & 0x3fff_ffff) != checksum {
            return Err(AnvilError::Compression("lz4 block checksum mismatch".into()));
        }
        out.extend_from_slice(&decoded);
    }
    Ok(out)
}

#[derive(Debug, thiserror::Error)]
pub enum AnvilError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("nbt error: {0}")]
    Nbt(#[from] NbtError),
    #[error("unsupported chunk compression type {0}")]
    UnsupportedCompression(u8),
    #[error("corrupt region file: {0}")]
    Corrupt(&'static str),
    #[error("compression error: {0}")]
    Compression(String),
}

fn decompress(compression: u8, data: &[u8]) -> Result<Vec<u8>, AnvilError> {
    let limit = 64 << 20;
    match compression {
        COMPRESSION_GZIP => {
            let mut out = Vec::new();
            GzDecoder::new(data)
                .take(limit as u64)
                .read_to_end(&mut out)
                .map_err(|e| AnvilError::Compression(e.to_string()))?;
            Ok(out)
        }
        COMPRESSION_ZLIB => {
            let mut out = Vec::new();
            ZlibDecoder::new(data)
                .take(limit as u64)
                .read_to_end(&mut out)
                .map_err(|e| AnvilError::Compression(e.to_string()))?;
            Ok(out)
        }
        COMPRESSION_NONE => Ok(data.to_vec()),
        COMPRESSION_LZ4 => decompress_lz4(data),
        other => Err(AnvilError::UnsupportedCompression(other)),
    }
}

fn compress_with(mode: RegionCompression, data: &[u8]) -> Result<Vec<u8>, AnvilError> {
    match mode {
        RegionCompression::Zlib => compress_zlib(data),
        RegionCompression::Lz4 => compress_lz4(data),
        RegionCompression::None => Ok(data.to_vec()),
    }
}

fn compress_zlib(data: &[u8]) -> Result<Vec<u8>, AnvilError> {
    let mut encoder = ZlibEncoder::new(Vec::new(), flate2::Compression::new(6));
    encoder
        .write_all(data)
        .map_err(|e| AnvilError::Compression(e.to_string()))?;
    encoder
        .finish()
        .map_err(|e| AnvilError::Compression(e.to_string()))
}

fn unix_time() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0)
}

/// A directory of Anvil region files.
#[derive(Debug, Clone)]
pub struct RegionStorage {
    dir: PathBuf,
    compression: RegionCompression,
}

impl RegionStorage {
    pub fn new(dir: impl Into<PathBuf>) -> Result<Self, AnvilError> {
        Self::new_with(dir, RegionCompression::Zlib)
    }

    /// Creates region storage writing new chunks with `compression` (reading always
    /// auto-detects gzip, zlib, uncompressed and LZ4 records).
    pub fn new_with(dir: impl Into<PathBuf>, compression: RegionCompression) -> Result<Self, AnvilError> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        Ok(RegionStorage { dir, compression })
    }

    pub fn compression(&self) -> RegionCompression {
        self.compression
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn region_path(&self, pos: ChunkPos) -> PathBuf {
        let (rx, rz) = pos.region();
        self.dir.join(format!("r.{rx}.{rz}.mca"))
    }

    /// Whether any non-empty region file exists in this directory.
    pub fn has_regions(&self) -> bool {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return false;
        };
        entries.flatten().any(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with('r') && name.ends_with(".mca") && entry.metadata().map_or(false, |m| m.len() >= HEADER_SIZE as u64)
        })
    }

    /// Reads and parses the chunk at `pos`, or `None` when the chunk is not stored.
    pub fn read_chunk(&self, pos: ChunkPos) -> Result<Option<Tag>, AnvilError> {
        let path = self.region_path(pos);
        let file = match fs::read(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if file.len() < HEADER_SIZE {
            return Ok(None);
        }
        let idx = pos.region_index();
        let loc = u32::from_be_bytes(file[4 * idx..4 * idx + 4].try_into().unwrap());
        if loc == 0 {
            return Ok(None);
        }
        let offset = ((loc >> 8) as usize) * SECTOR_SIZE;
        let count = (loc & 0xff) as usize;
        if offset < HEADER_SIZE || offset + 5 > file.len() || count == 0 {
            return Err(AnvilError::Corrupt("chunk location out of bounds"));
        }
        let length = u32::from_be_bytes(file[offset..offset + 4].try_into().unwrap()) as usize;
        if length < 1 || offset + 4 + length > file.len() {
            return Err(AnvilError::Corrupt("chunk length out of bounds"));
        }
        let compression = file[offset + 4];
        let raw = decompress(compression, &file[offset + 5..offset + 4 + length])?;
        let (_, tag) = Tag::parse_named(&raw)?;
        Ok(Some(tag))
    }

    /// Writes a chunk NBT root into its region file, rebuilding the file compactly and
    /// replacing it atomically.
    pub fn write_chunk(&self, pos: ChunkPos, root: &Tag) -> Result<(), AnvilError> {
        let mut raw = Vec::new();
        root.write_named("", &mut raw)?;
        let compressed = compress_with(self.compression, &raw)?;
        if compressed.len() + 1 > 255 * SECTOR_SIZE {
            return Err(AnvilError::Corrupt("chunk record exceeds a region slot"));
        }
        let payload_len = 1 + compressed.len();
        let mut record = Vec::with_capacity(4 + payload_len);
        record.extend_from_slice(&(payload_len as u32).to_be_bytes());
        record.push(self.compression.id());
        record.extend_from_slice(&compressed);
        let sectors_needed = record.len().div_ceil(SECTOR_SIZE);

        let path = self.region_path(pos);
        let existing = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };

        let mut old_locations = [0u32; ENTRIES];
        let mut old_timestamps = [0u32; ENTRIES];
        if existing.len() >= HEADER_SIZE {
            for i in 0..ENTRIES {
                old_locations[i] = u32::from_be_bytes(existing[4 * i..4 * i + 4].try_into().unwrap());
                old_timestamps[i] =
                    u32::from_be_bytes(existing[4096 + 4 * i..4096 + 4 * i + 4].try_into().unwrap());
            }
        }

        let target_idx = pos.region_index();
        let mut out: Vec<u8> = vec![0u8; HEADER_SIZE];
        let mut locations = [0u32; ENTRIES];
        let mut timestamps = [0u32; ENTRIES];
        let mut next_sector: usize = 2;

        // The updated chunk first.
        place_record(
            &mut out,
            &mut next_sector,
            &record,
            sectors_needed,
            &mut locations,
            &mut timestamps,
            target_idx,
            unix_time(),
        )?;

        // Carry every other stored chunk over into the rebuilt file.
        for i in 0..ENTRIES {
            if i == target_idx {
                continue;
            }
            let loc = old_locations[i];
            if loc == 0 {
                continue;
            }
            let offset = ((loc >> 8) as usize) * SECTOR_SIZE;
            let count = (loc & 0xff) as usize;
            if offset < HEADER_SIZE || count == 0 || offset + count * SECTOR_SIZE > existing.len() {
                // Drop entries that point outside the file (they were unreadable anyway).
                continue;
            }
            let data = &existing[offset..offset + count * SECTOR_SIZE];
            place_record(
                &mut out,
                &mut next_sector,
                data,
                count,
                &mut locations,
                &mut timestamps,
                i,
                old_timestamps[i],
            )?;
        }

        for i in 0..ENTRIES {
            out[4 * i..4 * i + 4].copy_from_slice(&locations[i].to_be_bytes());
            out[4096 + 4 * i..4096 + 4 * i + 4].copy_from_slice(&timestamps[i].to_be_bytes());
        }

        let tmp = path.with_extension("mca.tmp");
        fs::write(&tmp, &out)?;
        if let Err(first) = fs::rename(&tmp, &path) {
            // Windows can refuse to replace an existing file; retry after removing it.
            let _ = fs::remove_file(&path);
            fs::rename(&tmp, &path).map_err(|_| AnvilError::Io(first))?;
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn place_record(
    out: &mut Vec<u8>,
    next_sector: &mut usize,
    record: &[u8],
    sectors: usize,
    locations: &mut [u32; ENTRIES],
    timestamps: &mut [u32; ENTRIES],
    idx: usize,
    timestamp: u32,
) -> Result<(), AnvilError> {
    if *next_sector + sectors > 0xff_ffff {
        return Err(AnvilError::Corrupt("region file has no free space left"));
    }
    if sectors == 0 || sectors > 255 {
        return Err(AnvilError::Corrupt("invalid sector count"));
    }
    let offset = *next_sector * SECTOR_SIZE;
    let end = offset + sectors * SECTOR_SIZE;
    if out.len() < end {
        out.resize(end, 0);
    }
    out[offset..offset + record.len()].copy_from_slice(record);
    locations[idx] = ((*next_sector as u32) << 8) | sectors as u32;
    timestamps[idx] = timestamp;
    *next_sector += sectors;
    Ok(())
}

fn anvil_bits(palette_len: usize, min_bits: u32) -> u32 {
    if palette_len <= 1 {
        return 0;
    }
    let bits = usize::BITS - (palette_len - 1).leading_zeros();
    bits.max(min_bits)
}

fn decode_paletted(data: &[i64], bits: u32, entries: usize, out: &mut [u16], palette: &[u16]) {
    if bits == 0 || data.is_empty() {
        let value = palette.first().copied().unwrap_or(0);
        out[..entries].fill(value);
        return;
    }
    let per_long = (64 / bits) as usize;
    let mask = (1u64 << bits) - 1;
    for (i, slot_out) in out.iter_mut().take(entries).enumerate() {
        let word = data.get(i / per_long).copied().unwrap_or(0) as u64;
        let idx = ((word >> ((i % per_long) * bits as usize)) & mask) as usize;
        *slot_out = palette.get(idx).copied().unwrap_or(0);
    }
}

fn palette_entry_to_state(entry: &Tag) -> u16 {
    let Some(name) = entry.get("Name").and_then(Tag::as_str) else {
        return 0;
    };
    let mut pairs: Vec<(&str, &str)> = Vec::new();
    if let Some(Tag::Compound(props)) = entry.get("Properties") {
        for (key, value) in props {
            if let Some(text) = value.as_str() {
                pairs.push((key.as_str(), text));
            }
        }
    }
    if let Some(state) = data::state_by_property_pairs(name, &pairs) {
        return state;
    }
    data::default_state(name).unwrap_or(0)
}

/// Converts an Anvil chunk compound into a [`Chunk`].
pub fn chunk_from_nbt(root: &Tag, pos: ChunkPos, info: &DimensionInfo) -> Result<Chunk, AnvilError> {
    let mut chunk = Chunk::new(pos, info);

    if let Some(Tag::List(sections)) = root.get("sections") {
        for section_tag in sections {
            let Some(y) = section_tag.get("Y").and_then(Tag::as_byte) else {
                continue;
            };
            let Some(index) = info.section_index_of_section_y(i32::from(y)) else {
                continue;
            };
            let mut biomes = [info.default_biome; BIOME_VOLUME];
            if let Some(biome_tag) = section_tag.get("biomes") {
                if let Some(palette) = biome_tag.get("palette").and_then(Tag::as_list) {
                    let pal: Vec<u16> = palette
                        .iter()
                        .map(|t| {
                            t.as_str()
                                .and_then(|s| data::biome_id(s))
                                .map_or(u16::from(info.default_biome), |id| id.clamp(0, 255) as u16)
                        })
                        .collect();
                    match biome_tag.get("data").and_then(Tag::as_long_array) {
                        Some(longs) if pal.len() > 1 => {
                            let bits = anvil_bits(pal.len(), 1);
                            let mut decoded = [0u16; BIOME_VOLUME];
                            decode_paletted(longs, bits, BIOME_VOLUME, &mut decoded, &pal);
                            for (dst, src) in biomes.iter_mut().zip(decoded) {
                                *dst = src as u8;
                            }
                        }
                        _ => {
                            if let Some(&b) = pal.first() {
                                biomes.fill(b as u8);
                            }
                        }
                    }
                }
            }

            if let Some(bs) = section_tag.get("block_states") {
                if let Some(palette) = bs.get("palette").and_then(Tag::as_list) {
                    let pal: Vec<u16> = palette.iter().map(palette_entry_to_state).collect();
                    let mut blocks = Box::new([0u16; SECTION_VOLUME]);
                    match bs.get("data").and_then(Tag::as_long_array) {
                        Some(longs) if pal.len() > 1 => {
                            let bits = anvil_bits(pal.len(), 4);
                            decode_paletted(longs, bits, SECTION_VOLUME, &mut blocks[..], &pal);
                        }
                        _ => {
                            let value = pal.first().copied().unwrap_or(0);
                            if value != 0 {
                                blocks.fill(value);
                            }
                        }
                    }
                    chunk.sections[index] = Section::from_blocks(blocks, biomes);
                }
            } else {
                // Biome-only section: keep whatever blocks the section has.
                if chunk.sections[index].is_empty() {
                    chunk.sections[index] = Section::from_blocks(Box::new([0u16; SECTION_VOLUME]), biomes);
                } else {
                    chunk.sections[index].biomes = biomes;
                }
            }
        }
    }

    if let Some(Tag::List(list)) = root.get("block_entities") {
        for be in list {
            let (Some(id), Some(x), Some(y), Some(z)) = (
                be.get("id").and_then(Tag::as_str),
                be.get("x").and_then(Tag::as_i32),
                be.get("y").and_then(Tag::as_i32),
                be.get("z").and_then(Tag::as_i32),
            ) else {
                continue;
            };
            let Some(type_id) = data::block_entity_type_id(id) else {
                continue;
            };
            chunk.block_entities.push(BlockEntity {
                x,
                y,
                z,
                type_id,
                nbt: be.clone(),
            });
        }
    }

    chunk.dirty = false;
    Ok(chunk)
}

fn state_to_palette_entry(state: u16) -> Tag {
    let name = data::block_name(state);
    let props = data::block_state(state).map_or("-", |s| s.props);
    let mut fields = vec![("Name".to_string(), Tag::String(format!("minecraft:{name}")))];
    let pairs = props_to_pairs(props);
    if !pairs.is_empty() {
        let properties = pairs
            .into_iter()
            .map(|(k, v)| (k.to_string(), Tag::String(v.to_string())))
            .collect();
        fields.push(("Properties".to_string(), Tag::Compound(properties)));
    }
    Tag::Compound(fields)
}

fn encode_nbt_blocks(sec: &Section) -> (Vec<Tag>, Option<Vec<i64>>) {
    let Some(blocks) = sec.blocks() else {
        return (vec![state_to_palette_entry(0)], None);
    };
    let mut palette: Vec<u16> = Vec::new();
    let mut indices = Vec::with_capacity(SECTION_VOLUME);
    for &state in blocks.iter() {
        let index = match palette.iter().position(|&s| s == state) {
            Some(pos) => pos,
            None => {
                palette.push(state);
                palette.len() - 1
            }
        };
        indices.push(index as u16);
    }
    let palette_tags: Vec<Tag> = palette.iter().map(|&s| state_to_palette_entry(s)).collect();
    if palette.len() <= 1 {
        return (palette_tags, None);
    }
    let bits = anvil_bits(palette.len(), 4);
    let per_long = (64 / bits) as usize;
    let long_count = SECTION_VOLUME.div_ceil(per_long);
    let mut longs = vec![0u64; long_count];
    for (i, &index) in indices.iter().enumerate() {
        let long_index = i / per_long;
        let slot = i % per_long;
        longs[long_index] |= u64::from(index) << (slot * bits as usize);
    }
    (palette_tags, Some(longs.into_iter().map(|v| v as i64).collect()))
}

fn encode_nbt_biomes(biomes: &[u8; BIOME_VOLUME]) -> (Vec<Tag>, Option<Vec<i64>>) {
    let mut palette: Vec<u8> = Vec::new();
    let mut indices = [0u16; BIOME_VOLUME];
    for (i, &biome) in biomes.iter().enumerate() {
        let index = match palette.iter().position(|&b| b == biome) {
            Some(pos) => pos,
            None => {
                palette.push(biome);
                palette.len() - 1
            }
        };
        indices[i] = index as u16;
    }
    let palette_tags: Vec<Tag> = palette
        .iter()
        .map(|&b| {
            let name = data::biome_name(i32::from(b)).unwrap_or("plains");
            Tag::String(format!("minecraft:{name}"))
        })
        .collect();
    if palette.len() <= 1 {
        return (palette_tags, None);
    }
    let bits = anvil_bits(palette.len(), 1);
    let per_long = (64 / bits) as usize;
    let long_count = BIOME_VOLUME.div_ceil(per_long);
    let mut longs = vec![0u64; long_count];
    for (i, &index) in indices.iter().enumerate() {
        let long_index = i / per_long;
        let slot = i % per_long;
        longs[long_index] |= u64::from(index) << (slot * bits as usize);
    }
    (palette_tags, Some(longs.into_iter().map(|v| v as i64).collect()))
}

/// Converts a [`Chunk`] into the Anvil chunk root compound (26.1.2 `DataVersion`).
pub fn chunk_to_nbt(chunk: &Chunk, info: &DimensionInfo) -> Tag {
    let mut sections: Vec<Tag> = Vec::new();
    for (i, sec) in chunk.sections.iter().enumerate() {
        let custom_biomes = sec.biomes.iter().any(|&b| b != info.default_biome);
        if sec.is_empty() && !custom_biomes && i != 0 {
            continue;
        }
        let (block_palette, block_data) = encode_nbt_blocks(sec);
        let mut block_states = vec![("palette".to_string(), Tag::List(block_palette))];
        if let Some(data) = block_data {
            block_states.push(("data".to_string(), Tag::LongArray(data)));
        }
        let (biome_palette, biome_data) = encode_nbt_biomes(&sec.biomes);
        let mut biome_fields = vec![("palette".to_string(), Tag::List(biome_palette))];
        if let Some(data) = biome_data {
            biome_fields.push(("data".to_string(), Tag::LongArray(data)));
        }
        let section_y = (info.min_section() + i as i32) as i8;
        sections.push(Tag::Compound(vec![
            ("Y".to_string(), Tag::Byte(section_y)),
            ("block_states".to_string(), Tag::Compound(block_states)),
            ("biomes".to_string(), Tag::Compound(biome_fields)),
        ]));
    }

    let block_entities: Vec<Tag> = chunk.block_entities.iter().map(|be| be.nbt.clone()).collect();

    Tag::Compound(vec![
        ("DataVersion".to_string(), Tag::Int(DATA_VERSION_26_1_2)),
        ("xPos".to_string(), Tag::Int(chunk.pos.x)),
        ("zPos".to_string(), Tag::Int(chunk.pos.z)),
        ("yPos".to_string(), Tag::Int(info.min_section())),
        ("Status".to_string(), Tag::String("minecraft:full".to_string())),
        ("LastUpdate".to_string(), Tag::Long(0)),
        ("InhabitedTime".to_string(), Tag::Long(0)),
        ("isLightOn".to_string(), Tag::Byte(1)),
        ("sections".to_string(), Tag::List(sections)),
        ("block_entities".to_string(), Tag::List(block_entities)),
        ("block_ticks".to_string(), Tag::List(Vec::new())),
        ("fluid_ticks".to_string(), Tag::List(Vec::new())),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::ChunkPos;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("mcsrust-test-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_chunk(info: &DimensionInfo) -> Chunk {
        let mut chunk = Chunk::new(ChunkPos::new(3, -2), info);
        let bedrock = data::default_state("bedrock").unwrap();
        let dirt = data::default_state("dirt").unwrap();
        let grass = data::default_state("grass_block").unwrap();
        for x in 0..16 {
            for z in 0..16 {
                chunk.set_block(info, 3 * 16 + x, -64, -2 * 16 + z, bedrock);
                chunk.set_block(info, 3 * 16 + x, -63, -2 * 16 + z, dirt);
                chunk.set_block(info, 3 * 16 + x, -62, -2 * 16 + z, dirt);
                chunk.set_block(info, 3 * 16 + x, -61, -2 * 16 + z, grass);
            }
        }
        // A couple of varied states to exercise the palette.
        let stone = data::default_state("stone").unwrap();
        let oak_planks = data::default_state("oak_planks").unwrap();
        chunk.set_block(info, 3 * 16 + 1, -60, -2 * 16 + 2, stone);
        chunk.set_block(info, 3 * 16 + 1, -59, -2 * 16 + 2, oak_planks);
        chunk.dirty = false;
        chunk
    }

    #[test]
    fn nbt_round_trip() {
        let info = DimensionInfo::overworld();
        let chunk = sample_chunk(&info);
        let nbt = chunk_to_nbt(&chunk, &info);
        assert_eq!(nbt.get("DataVersion").and_then(Tag::as_i32), Some(DATA_VERSION_26_1_2));
        assert_eq!(nbt.get("xPos").and_then(Tag::as_i32), Some(3));
        assert_eq!(nbt.get("zPos").and_then(Tag::as_i32), Some(-2));

        let back = chunk_from_nbt(&nbt, chunk.pos, &info).unwrap();
        for y in [-64, -63, -62, -61, -60, -59, -58, 10, 300] {
            for (x, z) in [(0, 0), (1, 2), (15, 15), (7, 9)] {
                let wx = 3 * 16 + x;
                let wz = -2 * 16 + z;
                assert_eq!(
                    back.get_block(&info, wx, y, wz),
                    chunk.get_block(&info, wx, y, wz),
                    "mismatch at {wx} {y} {wz}"
                );
            }
        }
        assert_eq!(back.sections[0].non_air, chunk.sections[0].non_air);
        assert_eq!(back.sections[0].fluid_count, 0);
    }

    /// Reads a real vanilla 26.1.2 world region file when `MCS_VANILLA_WORLD` points at its
    /// world directory (for example a world generated by the official server jar).
    /// Run with: `cargo test -p mcs-world --lib vanilla_world -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs MCS_VANILLA_WORLD pointing at a vanilla 26.1.2 world"]
    fn reads_a_vanilla_26_1_world() {
        let dir = std::env::var("MCS_VANILLA_WORLD").expect("MCS_VANILLA_WORLD");
        let region = PathBuf::from(&dir)
            .join("dimensions")
            .join("minecraft")
            .join("overworld")
            .join("region");
        let storage = RegionStorage::new(&region).unwrap();
        assert!(storage.has_regions(), "no regions in {region:?}");
        let info = DimensionInfo::overworld();
        let pos = ChunkPos::new(0, 0);
        let root = storage.read_chunk(pos).unwrap().expect("chunk (0,0)");
        assert_eq!(root.get("DataVersion").and_then(Tag::as_i32), Some(DATA_VERSION_26_1_2));
        let chunk = chunk_from_nbt(&root, pos, &info).unwrap();
        let bedrock = data::default_state("bedrock").unwrap();
        let grass = data::default_state("grass_block").unwrap();
        // The reference world is vanilla superflat: bedrock at the bottom, grass on top.
        assert_eq!(chunk.get_block(&info, 0, -64, 0), bedrock);
        assert_eq!(chunk.get_block(&info, 0, -61, 0), grass);
        assert_eq!(chunk.get_block(&info, 0, -60, 0), 0);
        assert!(chunk.sections[0].non_air >= 1024);
        // Biome palette resolved to the network biome id (plains).
        assert_eq!(chunk.sections[0].biomes[0], info.default_biome);
        // Encoding the loaded chunk yields a valid 24-section stream again.
        let encoded = chunk.encode(&info);
        assert_eq!(encoded.heightmaps[0].1.len(), 37);
        println!(
            "vanilla chunk (0,0): non_air[0]={} sections={} heightmap0=0x{:x}",
            chunk.sections[0].non_air,
            chunk.sections.len(),
            encoded.heightmaps[0].1[0] as u64
        );
    }

    #[test]
    fn region_write_read_round_trip() {
        let dir = temp_dir("region");
        let storage = RegionStorage::new(&dir).unwrap();
        assert!(!storage.has_regions());
        let info = DimensionInfo::overworld();
        let chunk = sample_chunk(&info);
        let nbt = chunk_to_nbt(&chunk, &info);
        storage.write_chunk(chunk.pos, &nbt).unwrap();
        assert!(storage.has_regions());
        let read = storage.read_chunk(chunk.pos).unwrap().unwrap();
        let back = chunk_from_nbt(&read, chunk.pos, &info).unwrap();
        assert_eq!(back.get_block(&info, 3 * 16 + 1, -60, -2 * 16 + 2), data::default_state("stone").unwrap());

        // A second chunk in the same region must not disturb the first.
        let mut chunk2 = Chunk::new(ChunkPos::new(4, -2), &info);
        let stone = data::default_state("stone").unwrap();
        chunk2.set_block(&info, 4 * 16 + 5, 100, -2 * 16 + 5, stone);
        storage.write_chunk(chunk2.pos, &chunk_to_nbt(&chunk2, &info)).unwrap();
        let read1 = storage.read_chunk(chunk.pos).unwrap().unwrap();
        assert_eq!(read1.get("xPos").and_then(Tag::as_i32), Some(3));
        let read2 = storage.read_chunk(chunk2.pos).unwrap().unwrap();
        let back2 = chunk_from_nbt(&read2, chunk2.pos, &info).unwrap();
        assert_eq!(back2.get_block(&info, 4 * 16 + 5, 100, -2 * 16 + 5), stone);
        assert!(storage.read_chunk(ChunkPos::new(0, 0)).unwrap().is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lz4_block_stream_matches_lz4_java() {
        let sample = b"hello hello hello hello hello hello hello hello!";
        assert_eq!(sample.len(), 48);
        // Checksum produced by lz4-java's LZ4BlockOutputStream (XXHash32 low 30 bits, DEFAULT_SEED).
        assert_eq!(xxhash32(sample, LZ4_SEED) & 0x3fff_ffff, 0x022b_70ca);

        // Verbatim 58-byte LZ4BlockOutputStream output captured from lz4-java 1.10.1 for
        // the sample string above.
        let mut known: Vec<u8> = Vec::new();
        known.extend_from_slice(b"LZ4Block");
        known.push(0x26);
        known.extend_from_slice(&16u32.to_le_bytes());
        known.extend_from_slice(&48u32.to_le_bytes());
        known.extend_from_slice(&0x022b_70cau32.to_le_bytes());
        known.extend_from_slice(&[
            0x6f, 0x68, 0x65, 0x6c, 0x6c, 0x6f, 0x20, 0x06, 0x00, 0x12, 0x50, 0x65, 0x6c, 0x6c,
            0x6f, 0x21,
        ]);
        known.extend_from_slice(b"LZ4Block");
        known.push(0x16);
        known.extend_from_slice(&[0u8; 12]);
        assert_eq!(known.len(), 58);
        assert_eq!(decompress_lz4(&known).unwrap(), sample);

        // Round-trip through our own LZ4 block stream writer (multi-block + compressible data).
        let mut big = Vec::with_capacity(150_000);
        for i in 0..150_000usize {
            big.push(if i % 97 < 40 { b'a' } else { (i % 251) as u8 });
        }
        let encoded = compress_lz4(&big).unwrap();
        assert!(encoded.len() < big.len(), "LZ4 should compress repetitive data");
        assert_eq!(decompress_lz4(&encoded).unwrap(), big);
        assert_eq!(decompress_lz4(&compress_lz4(sample).unwrap()).unwrap(), sample);
        // Corrupted checksum is rejected.
        let mut corrupt = encoded.clone();
        let last = corrupt.len() - 22;
        corrupt[last] ^= 0xff;
        assert!(decompress_lz4(&corrupt).is_err());
    }

    #[test]
    fn region_storage_write_and_read_lz4_chunks() {
        let dir = std::env::temp_dir().join(format!("mcsrust-anvil-lz4-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let info = DimensionInfo::overworld();
        let storage = RegionStorage::new_with(&dir, RegionCompression::Lz4).unwrap();
        assert_eq!(storage.compression(), RegionCompression::Lz4);
        let pos = ChunkPos::new(1, -1);
        let mut chunk = Chunk::new(pos, &info);
        let stone = data::default_state("stone").unwrap();
        chunk.set_block(&info, 16 + 3, 20, -16 + 4, stone);
        storage.write_chunk(pos, &chunk_to_nbt(&chunk, &info)).unwrap();

        // The record header carries compression id 4 (LZ4).
        let file = fs::read(storage.region_path(pos)).unwrap();
        let loc = u32::from_be_bytes(file[(pos.region_index()) * 4..(pos.region_index()) * 4 + 4].try_into().unwrap());
        let offset = ((loc >> 8) as usize) * SECTOR_SIZE;
        assert_eq!(file[offset + 4], COMPRESSION_LZ4);

        let read = storage.read_chunk(pos).unwrap().unwrap();
        let back = chunk_from_nbt(&read, pos, &info).unwrap();
        assert_eq!(back.get_block(&info, 16 + 3, 20, -16 + 4), stone);

        // Our codec can also decode the stored payload directly.
        let record_len = u32::from_be_bytes(file[offset..offset + 4].try_into().unwrap()) as usize;
        let payload = &file[offset + 5..offset + 4 + record_len];
        let raw = decompress_lz4(payload).unwrap();
        assert!(!raw.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
