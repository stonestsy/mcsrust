//! Chunk storage and protocol 775 chunk encoding.

use std::collections::HashMap;

use mcs_data as data;
use mcs_nbt::Tag;

use crate::light::{self, LightData};

pub const CHUNK_SIZE: usize = 16;
pub const SECTION_VOLUME: usize = 4096;
pub const BIOME_VOLUME: usize = 64;
pub const HEIGHTMAP_LONGS: usize = 37;
pub const HEIGHTMAP_BITS: u32 = 9;
pub const HEIGHTMAP_PER_LONG: usize = 64 / HEIGHTMAP_BITS as usize;

/// Column coordinates of a chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ChunkPos {
    pub x: i32,
    pub z: i32,
}

impl ChunkPos {
    pub const fn new(x: i32, z: i32) -> Self {
        ChunkPos { x, z }
    }

    /// Chunk containing a block column.
    pub fn from_block(x: i32, z: i32) -> Self {
        ChunkPos {
            x: x >> 4,
            z: z >> 4,
        }
    }

    /// Region file coordinates (`r.x.z.mca`).
    pub fn region(self) -> (i32, i32) {
        (self.x >> 5, self.z >> 5)
    }

    /// Index inside the region file (0..1024).
    pub fn region_index(self) -> usize {
        let lx = (self.x & 31) as usize;
        let lz = (self.z & 31) as usize;
        lx + lz * 32
    }

    pub fn block_origin(self) -> (i32, i32) {
        (self.x << 4, self.z << 4)
    }
}

/// Static description of the dimension a world stores.
#[derive(Debug, Clone, PartialEq)]
pub struct DimensionInfo {
    /// Dimension name, e.g. `minecraft:overworld`.
    pub name: String,
    /// Raw id inside the `minecraft:dimension_type` registry.
    pub dimension_type_id: i32,
    /// Minimum build height (inclusive).
    pub min_y: i32,
    /// Build height in blocks (multiple of 16).
    pub height: i32,
    /// Number of chunk sections (`height / 16`).
    pub sections: usize,
    pub has_skylight: bool,
    pub sea_level: i32,
    /// Raw biome id used for freshly generated sections.
    pub default_biome: u8,
}

impl DimensionInfo {
    /// The overworld as configured by vanilla 26.1.2.
    pub fn overworld() -> Self {
        DimensionInfo {
            name: "minecraft:overworld".to_string(),
            dimension_type_id: data::dimension_type_id("overworld").unwrap_or(0),
            min_y: -64,
            height: 384,
            sections: 24,
            has_skylight: true,
            sea_level: 63,
            default_biome: data::biome_id("plains").unwrap_or(40) as u8,
        }
    }

    /// The nether as configured by vanilla 26.1.2 (no sky light, height 256).
    pub fn nether() -> Self {
        DimensionInfo {
            name: "minecraft:the_nether".to_string(),
            dimension_type_id: data::dimension_type_id("the_nether").unwrap_or(3),
            min_y: 0,
            height: 256,
            sections: 16,
            has_skylight: false,
            sea_level: 32,
            default_biome: data::biome_id("nether_wastes").unwrap_or(8) as u8,
        }
    }

    /// The end as configured by vanilla 26.1.2 (sky light, height 256).
    pub fn end() -> Self {
        DimensionInfo {
            name: "minecraft:the_end".to_string(),
            dimension_type_id: data::dimension_type_id("the_end").unwrap_or(2),
            min_y: 0,
            height: 256,
            sections: 16,
            has_skylight: true,
            sea_level: 0,
            default_biome: data::biome_id("the_end").unwrap_or(40) as u8,
        }
    }

    /// Lowest section y index (`min_y >> 4`, e.g. -4 for the overworld).
    pub fn min_section(&self) -> i32 {
        self.min_y >> 4
    }

    /// Section index (0-based from the bottom) holding world height `y`.
    pub fn section_index(&self, y: i32) -> Option<usize> {
        let relative = y - self.min_y;
        if relative < 0 || relative >= self.height {
            return None;
        }
        Some((relative >> 4) as usize)
    }

    /// Section index for an absolute section y (as stored in Anvil `Y`).
    pub fn section_index_of_section_y(&self, section_y: i32) -> Option<usize> {
        let idx = section_y - self.min_section();
        if idx < 0 || idx as usize >= self.sections {
            None
        } else {
            Some(idx as usize)
        }
    }

    pub fn max_y(&self) -> i32 {
        self.min_y + self.height - 1
    }
}

/// One 16³ section. Air-only sections keep `blocks == None`.
#[derive(Debug, Clone)]
pub struct Section {
    blocks: Option<Box<[u16; SECTION_VOLUME]>>,
    pub non_air: u16,
    pub fluid_count: u16,
    /// Number of block states in this section that emit light (used to skip empty
    /// sections during the block-light flood fill).
    pub light_emitters: u16,
    /// Raw biome ids for the 4×4×4 cells (`y << 4 | z << 2 | x`).
    pub biomes: [u8; BIOME_VOLUME],
}

impl Section {
    pub fn empty(biome: u8) -> Self {
        Section {
            blocks: None,
            non_air: 0,
            fluid_count: 0,
            light_emitters: 0,
            biomes: [biome; BIOME_VOLUME],
        }
    }

    /// Builds a section from a dense block array (used by the Anvil loader).
    pub fn from_blocks(blocks: Box<[u16; SECTION_VOLUME]>, biomes: [u8; BIOME_VOLUME]) -> Self {
        let mut non_air = 0u16;
        let mut fluid_count = 0u16;
        let mut light_emitters = 0u16;
        for &state in blocks.iter() {
            if !data::is_air(state) {
                non_air += 1;
                if data::is_liquid(state) {
                    fluid_count += 1;
                }
                if data::block_light_emission(state) > 0 {
                    light_emitters += 1;
                }
            }
        }
        Section {
            blocks: if non_air == 0 { None } else { Some(blocks) },
            non_air,
            fluid_count,
            light_emitters,
            biomes,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.non_air == 0
    }

    pub fn blocks(&self) -> Option<&[u16; SECTION_VOLUME]> {
        self.blocks.as_deref()
    }

    #[inline]
    fn index(x: usize, y: usize, z: usize) -> usize {
        (y << 8) | (z << 4) | x
    }

    /// Block state at local coordinates (0..16).
    #[inline]
    pub fn get(&self, x: usize, y: usize, z: usize) -> u16 {
        match &self.blocks {
            Some(blocks) => blocks[Self::index(x, y, z)],
            None => 0,
        }
    }

    /// Sets a block state at local coordinates; returns whether anything changed.
    pub fn set(&mut self, x: usize, y: usize, z: usize, state: u16) -> bool {
        let old = self.get(x, y, z);
        if old == state {
            return false;
        }
        let idx = Self::index(x, y, z);
        // Remove the old block's contribution (if any) and add the new block's
        // contribution, including non-air -> non-air state replacements.
        if !data::is_air(old) {
            self.non_air -= 1;
            if data::is_liquid(old) {
                self.fluid_count -= 1;
            }
            if data::block_light_emission(old) > 0 {
                self.light_emitters -= 1;
            }
        }
        if !data::is_air(state) {
            self.non_air += 1;
            if data::is_liquid(state) {
                self.fluid_count += 1;
            }
            if data::block_light_emission(state) > 0 {
                self.light_emitters += 1;
            }
        }

        if data::is_air(state) {
            if let Some(blocks) = self.blocks.as_mut() {
                blocks[idx] = 0;
            }
            if self.non_air == 0 {
                self.blocks = None;
                self.fluid_count = 0;
                self.light_emitters = 0;
            }
        } else {
            let blocks = self
                .blocks
                .get_or_insert_with(|| Box::new([0u16; SECTION_VOLUME]));
            blocks[idx] = state;
        }
        true
    }
}

/// A block entity stored with a chunk.
#[derive(Debug, Clone)]
pub struct BlockEntity {
    /// Absolute block coordinates.
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// Block entity type registry id.
    pub type_id: i32,
    /// Classic NBT compound (as stored in Anvil, including `id`, `x`, `y`, `z`).
    pub nbt: Tag,
}

/// A loaded chunk column.
#[derive(Debug, Clone)]
pub struct Chunk {
    pub pos: ChunkPos,
    pub sections: Vec<Section>,
    pub block_entities: Vec<BlockEntity>,
    pub dirty: bool,
}

/// A block entity in network form, ready to be placed in `MapChunk`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedBlockEntity {
    pub local_x: u8,
    pub local_z: u8,
    pub y: i16,
    pub type_id: i32,
    pub nbt: Option<Vec<u8>>,
}

/// Everything a `level_chunk_with_light` packet needs for one chunk.
#[derive(Debug, Clone, PartialEq)]
pub struct EncodedChunk {
    pub chunk_data: Vec<u8>,
    pub heightmaps: Vec<(i32, Vec<i64>)>,
    pub block_entities: Vec<EncodedBlockEntity>,
    pub light: LightData,
}

impl Chunk {
    pub fn new(pos: ChunkPos, info: &DimensionInfo) -> Self {
        Chunk {
            pos,
            sections: (0..info.sections)
                .map(|_| Section::empty(info.default_biome))
                .collect(),
            block_entities: Vec::new(),
            dirty: false,
        }
    }

    /// Block state at world coordinates; air if out of build height.
    pub fn get_block(&self, info: &DimensionInfo, x: i32, y: i32, z: i32) -> u16 {
        let Some(sec_index) = info.section_index(y) else {
            return 0;
        };
        let lx = (x & 15) as usize;
        let lz = (z & 15) as usize;
        let ly = ((y - info.min_y) & 15) as usize;
        self.sections[sec_index].get(lx, ly, lz)
    }

    /// Sets a block at world coordinates; returns whether it changed. Marks the chunk dirty.
    pub fn set_block(&mut self, info: &DimensionInfo, x: i32, y: i32, z: i32, state: u16) -> bool {
        let Some(sec_index) = info.section_index(y) else {
            return false;
        };
        let lx = (x & 15) as usize;
        let lz = (z & 15) as usize;
        let ly = ((y - info.min_y) & 15) as usize;
        let changed = self.sections[sec_index].set(lx, ly, lz, state);
        if changed {
            self.dirty = true;
        }
        changed
    }

    /// Highest non-air block y in a column, or `min_y - 1` for an empty column.
    fn column_top(&self, info: &DimensionInfo, x: usize, z: usize) -> i32 {
        for sec_index in (0..info.sections).rev() {
            let sec = &self.sections[sec_index];
            let Some(blocks) = sec.blocks() else { continue };
            let base_y = info.min_y + (sec_index as i32) * 16;
            for y_local in (0..16).rev() {
                let state = blocks[(y_local << 8) | (z << 4) | x];
                if !data::is_air(state) {
                    return base_y + y_local as i32;
                }
            }
        }
        info.min_y - 1
    }

    /// Highest non-air block y in a local column (`lx`, `lz` in 0..16), or `min_y - 1`.
    pub fn top_non_air(&self, info: &DimensionInfo, lx: usize, lz: usize) -> i32 {
        self.column_top(info, lx, lz)
    }

    /// Packs a 256-column heightmap with 9 bits per entry (7 entries per long, 37 longs).
    fn heightmap_longs(&self, info: &DimensionInfo) -> Vec<i64> {
        let mut longs = vec![0i64; HEIGHTMAP_LONGS];
        for z in 0..16usize {
            for x in 0..16usize {
                let top = self.column_top(info, x, z);
                let value = (top - info.min_y + 1).clamp(0, 384) as u64;
                let index = z * 16 + x;
                let long_index = index / HEIGHTMAP_PER_LONG;
                let slot = index % HEIGHTMAP_PER_LONG;
                longs[long_index] |= (value << (slot * HEIGHTMAP_BITS as usize)) as i64;
            }
        }
        longs
    }

    /// Encodes the 26.1 chunk section stream (blocks and biomes paletted containers).
    fn encode_sections(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.sections.len() * 512);
        for sec in &self.sections {
            out.extend_from_slice(&(sec.non_air as i16).to_be_bytes());
            out.extend_from_slice(&(sec.fluid_count as i16).to_be_bytes());
            encode_block_container(&mut out, sec);
            encode_biome_container(&mut out, &sec.biomes);
        }
        out
    }

    /// Produces the full network payload pieces for this chunk.
    pub fn encode(&self, info: &DimensionInfo) -> EncodedChunk {
        self.encode_with_neighbors(info, None)
    }

    /// Like [`Chunk::encode`], but block light is flood-filled with the neighbouring chunks
    /// when `chunks` (the whole loaded dimension) is provided.
    pub fn encode_with_neighbors(
        &self,
        info: &DimensionInfo,
        chunks: Option<&HashMap<ChunkPos, Chunk>>,
    ) -> EncodedChunk {
        let chunk_data = self.encode_sections();
        let longs = self.heightmap_longs(info);
        // Heightmap types: 1 = WORLD_SURFACE, 4 = MOTION_BLOCKING, 5 = MOTION_BLOCKING_NO_LEAVES.
        let heightmaps = vec![(1, longs.clone()), (4, longs.clone()), (5, longs)];
        let block_entities = self
            .block_entities
            .iter()
            .map(|be| EncodedBlockEntity {
                local_x: (be.x & 15) as u8,
                local_z: (be.z & 15) as u8,
                y: be.y as i16,
                type_id: be.type_id,
                nbt: be.nbt.to_anon_bytes().ok(),
            })
            .collect();
        let light = light::compute_with_neighbors(self, info, chunks);
        EncodedChunk {
            chunk_data,
            heightmaps,
            block_entities,
            light,
        }
    }
}

fn ceil_log2(n: usize) -> u32 {
    if n <= 1 {
        0
    } else {
        (usize::BITS - (n - 1).leading_zeros()).max(1)
    }
}

fn write_long_be(out: &mut Vec<u8>, value: i64) {
    out.extend_from_slice(&value.to_be_bytes());
}

/// Encodes the block-state paletted container of one section (26.1 wire format).
fn encode_block_container(out: &mut Vec<u8>, sec: &Section) {
    let Some(blocks) = sec.blocks() else {
        // Single-valued palette: all air.
        out.push(0);
        write_varint(out, 0);
        return;
    };

    // Build the palette in first-seen order.
    let mut palette: Vec<u16> = Vec::new();
    let mut lookup: HashMap<u16, u32> = HashMap::new();
    let mut indices = Vec::with_capacity(SECTION_VOLUME);
    for &state in blocks.iter() {
        let index = match lookup.get(&state) {
            Some(&index) => index,
            None => {
                let index = palette.len() as u32;
                palette.push(state);
                lookup.insert(state, index);
                index
            }
        };
        indices.push(index);
    }

    if palette.len() == 1 {
        out.push(0);
        write_varint(out, i32::from(palette[0]));
        return;
    }

    if palette.len() <= 256 {
        let bits = ceil_log2(palette.len()).max(4) as u8;
        out.push(bits);
        write_varint(out, palette.len() as i32);
        for &state in &palette {
            write_varint(out, i32::from(state));
        }
        let per_long = 64 / usize::from(bits);
        let long_count = SECTION_VOLUME.div_ceil(per_long);
        let mut longs = vec![0u64; long_count];
        for (i, &pal_index) in indices.iter().enumerate() {
            let long_index = i / per_long;
            let slot = i % per_long;
            longs[long_index] |= u64::from(pal_index) << (slot * usize::from(bits));
        }
        for long in longs {
            write_long_be(out, long as i64);
        }
    } else {
        // Direct palette: global block state ids with enough bits for the whole registry.
        let bits = ceil_log2(usize::from(data::block_state_count())) as u8;
        out.push(bits);
        let per_long = 64 / usize::from(bits);
        let long_count = SECTION_VOLUME.div_ceil(per_long);
        let mut longs = vec![0u64; long_count];
        for (i, &state) in blocks.iter().enumerate() {
            let long_index = i / per_long;
            let slot = i % per_long;
            longs[long_index] |= u64::from(state) << (slot * usize::from(bits));
        }
        for long in longs {
            write_long_be(out, long as i64);
        }
    }
}

/// Encodes the biome paletted container of one section (64 entries, 26.1 wire format).
fn encode_biome_container(out: &mut Vec<u8>, biomes: &[u8; BIOME_VOLUME]) {
    let mut palette: Vec<u8> = Vec::new();
    let mut indices = [0u8; BIOME_VOLUME];
    for (i, &biome) in biomes.iter().enumerate() {
        let index = match palette.iter().position(|&b| b == biome) {
            Some(pos) => pos,
            None => {
                palette.push(biome);
                palette.len() - 1
            }
        };
        indices[i] = index as u8;
    }

    if palette.len() == 1 {
        out.push(0);
        write_varint(out, i32::from(palette[0]));
        return;
    }

    if palette.len() <= 8 {
        let bits = ceil_log2(palette.len()).max(1) as u8;
        out.push(bits);
        write_varint(out, palette.len() as i32);
        for &biome in &palette {
            write_varint(out, i32::from(biome));
        }
        let per_long = 64 / usize::from(bits);
        let long_count = BIOME_VOLUME.div_ceil(per_long);
        let mut longs = vec![0u64; long_count];
        for (i, &index) in indices.iter().enumerate() {
            let long_index = i / per_long;
            let slot = i % per_long;
            longs[long_index] |= u64::from(index) << (slot * usize::from(bits));
        }
        for long in longs {
            write_long_be(out, long as i64);
        }
    } else {
        let registry_size = data::registry("worldgen/biome").map_or(65, |r| r.keys.len());
        let bits = ceil_log2(registry_size) as u8;
        out.push(bits);
        let per_long = 64 / usize::from(bits);
        let long_count = BIOME_VOLUME.div_ceil(per_long);
        let mut longs = vec![0u64; long_count];
        for (i, &biome) in biomes.iter().enumerate() {
            let long_index = i / per_long;
            let slot = i % per_long;
            longs[long_index] |= u64::from(biome) << (slot * usize::from(bits));
        }
        for long in longs {
            write_long_be(out, long as i64);
        }
    }
}

fn write_varint(out: &mut Vec<u8>, value: i32) {
    let mut v = value as u32;
    loop {
        if v & !0x7f == 0 {
            out.push(v as u8);
            break;
        }
        out.push((v & 0x7f) as u8 | 0x80);
        v >>= 7;
    }
}

/// Parses a canonical property string (`k=v,k=v` or `-`) into pairs.
pub fn props_to_pairs(props: &str) -> Vec<(&str, &str)> {
    if props == "-" || props.is_empty() {
        return Vec::new();
    }
    props
        .split(',')
        .filter_map(|kv| kv.split_once('='))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::light;
    use mcs_protocol::codec::Reader as ProtoReader;

    fn superflat() -> (DimensionInfo, Chunk) {
        let info = DimensionInfo::overworld();
        let mut chunk = Chunk::new(ChunkPos::new(0, 0), &info);
        let bedrock = data::default_state("bedrock").unwrap();
        let dirt = data::default_state("dirt").unwrap();
        let grass = data::default_state("grass_block").unwrap();
        for x in 0..16 {
            for z in 0..16 {
                chunk.set_block(&info, x, -64, z, bedrock);
                chunk.set_block(&info, x, -63, z, dirt);
                chunk.set_block(&info, x, -62, z, dirt);
                chunk.set_block(&info, x, -61, z, grass);
            }
        }
        chunk.dirty = false;
        (info, chunk)
    }

    #[test]
    fn block_get_set_and_counters() {
        let info = DimensionInfo::overworld();
        let mut chunk = Chunk::new(ChunkPos::new(0, 0), &info);
        assert_eq!(chunk.get_block(&info, 3, -64, 4), 0);
        let stone = data::default_state("stone").unwrap();
        let water = data::default_state("water").unwrap();
        assert!(chunk.set_block(&info, 3, -64, 4, stone));
        assert!(!chunk.set_block(&info, 3, -64, 4, stone));
        assert!(chunk.set_block(&info, 3, -64, 5, water));
        let sec = &chunk.sections[0];
        assert_eq!(sec.non_air, 2);
        assert_eq!(sec.fluid_count, 1);
        assert_eq!(chunk.get_block(&info, 3, -64, 4), stone);
        assert!(chunk.set_block(&info, 3, -64, 4, 0));
        assert_eq!(chunk.sections[0].non_air, 1);
        assert!(chunk.dirty);
        // Out of build height is a no-op.
        assert!(!chunk.set_block(&info, 0, 400, 0, stone));
        assert_eq!(chunk.get_block(&info, 0, -1000, 0), 0);
    }

    #[test]
    fn superflat_matches_capture_invariants() {
        let (info, chunk) = superflat();
        let encoded = chunk.encode(&info);
        assert_eq!(encoded.heightmaps.len(), 3);
        assert_eq!(encoded.heightmaps[0].0, 1);
        assert_eq!(encoded.heightmaps[0].1.len(), HEIGHTMAP_LONGS);
        // Every column height value is 4 (surface y=-61, min_y=-64).
        assert_eq!(encoded.heightmaps[0].1[0], 0x0100_8040_2010_0804);
        assert_eq!(*encoded.heightmaps[0].1.last().unwrap(), 0x2010_0804);

        // Decode the section stream the way a client would.
        let mut r = ProtoReader::new(&encoded.chunk_data);
        for section_index in 0..24 {
            let non_air = r.read_i16().unwrap();
            let fluid = r.read_i16().unwrap();
            let bits = r.read_u8().unwrap();
            let mut palette = Vec::new();
            let mut longs_data: Vec<i64> = Vec::new();
            if bits == 0 {
                palette.push(r.read_varint().unwrap());
            } else if bits <= 8 {
                let n = r.read_varint().unwrap() as usize;
                for _ in 0..n {
                    palette.push(r.read_varint().unwrap());
                }
                let per_long = 64 / bits as usize;
                let count = SECTION_VOLUME.div_ceil(per_long);
                for _ in 0..count {
                    longs_data.push(r.read_i64().unwrap());
                }
            } else {
                let per_long = 64 / bits as usize;
                let count = SECTION_VOLUME.div_ceil(per_long);
                for _ in 0..count {
                    longs_data.push(r.read_i64().unwrap());
                }
            }
            let biome_bits = r.read_u8().unwrap();
            if biome_bits == 0 {
                assert_eq!(r.read_varint().unwrap(), i32::from(info.default_biome));
            } else {
                let n = r.read_varint().unwrap() as usize;
                for _ in 0..n {
                    let _ = r.read_varint().unwrap();
                }
                let per_long = 64 / biome_bits as usize;
                let count = BIOME_VOLUME.div_ceil(per_long);
                for _ in 0..count {
                    let _ = r.read_i64().unwrap();
                }
            }
            if section_index == 0 {
                assert_eq!(non_air, 1024);
                assert_eq!(fluid, 0);
                assert_eq!(bits, 4);
                assert_eq!(palette.len(), 4);
                assert!(palette.contains(&i32::from(data::default_state("bedrock").unwrap())));
                assert!(palette.contains(&i32::from(data::default_state("grass_block").unwrap())));
                assert_eq!(longs_data.len(), 256);
                // Entry 3 of the first long is the bottom layer (y=0, z=0, x=3): bedrock.
                let first = longs_data[0] as u64;
                let value = (first >> (3 * 4)) & 0xf;
                assert_eq!(palette[value as usize] as u16, data::default_state("bedrock").unwrap());
            } else {
                assert_eq!(non_air, 0);
                assert_eq!(fluid, 0);
                assert_eq!(bits, 0);
                assert_eq!(palette, vec![0]);
            }
        }
        assert!(r.is_empty());
        let _ = light::light_section_count(&info);
    }

    #[test]
    fn direct_palette_for_many_states() {
        let info = DimensionInfo::overworld();
        let mut chunk = Chunk::new(ChunkPos::new(0, 0), &info);
        // More than 256 distinct states in one section forces the direct container.
        for i in 0..300usize {
            chunk.sections[0].set(i & 15, (i >> 8) & 15, (i >> 4) & 15, (i + 1) as u16);
        }
        let encoded = chunk.encode(&info);
        let mut r = ProtoReader::new(&encoded.chunk_data);
        assert_eq!(r.read_i16().unwrap(), 300);
        let _fluid_count = r.read_i16().unwrap();
        let bits = r.read_u8().unwrap();
        assert_eq!(bits, 15);
        let per_long = 64 / 15;
        let count = SECTION_VOLUME.div_ceil(per_long);
        let mut longs = Vec::new();
        for _ in 0..count {
            longs.push(r.read_i64().unwrap() as u64);
        }
        // Entry 0 is state 1.
        assert_eq!(longs[0] & 0x7fff, 1);
        // Entry 1 is state 2.
        assert_eq!((longs[0] >> 15) & 0x7fff, 2);
    }

    #[test]
    fn section_counts_stay_consistent_on_state_replacement() {
        let info = DimensionInfo::overworld();
        let mut chunk = Chunk::new(ChunkPos::new(0, 0), &info);
        let idx = info.section_index(-60).unwrap();
        let stone = data::default_state("stone").unwrap();
        let water = data::state_by_property_pairs("water", &[("level", "8")]).unwrap();
        assert!(chunk.set_block(&info, 8, -60, 4, stone));
        assert_eq!(chunk.sections[idx].non_air, 1);
        assert_eq!(chunk.sections[idx].fluid_count, 0);
        // Non-air -> non-air replacement must keep the counts balanced.
        assert!(chunk.set_block(&info, 8, -60, 4, water));
        assert_eq!(chunk.sections[idx].non_air, 1);
        assert_eq!(chunk.sections[idx].fluid_count, 1);
        let torch = data::default_state("torch").unwrap();
        assert!(chunk.set_block(&info, 8, -60, 4, torch));
        assert_eq!(chunk.sections[idx].non_air, 1);
        assert_eq!(chunk.sections[idx].fluid_count, 0);
        assert!(chunk.set_block(&info, 8, -60, 4, 0));
        assert_eq!(chunk.sections[idx].non_air, 0);
        assert_eq!(chunk.sections[idx].fluid_count, 0);
        assert!(chunk.sections[idx].is_empty());
    }
}
