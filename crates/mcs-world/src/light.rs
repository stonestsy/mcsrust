//! Light data for `level_chunk_with_light`.
//!
//! Sky light uses a fast column approximation that is exact for open terrain (including the
//! default superflat world): a cell is sky-lit (15) when no opaque block exists above it in
//! the same column, and dark otherwise.
//!
//! Block light is a real flood fill (BFS) with attenuation 1 per step. Light sources are
//! block states with a non-zero emission (torches, glowstone, lava, lit redstone torches,
//! ...). When neighbouring chunk columns are available the fill runs over a 15-block padded
//! region so light crosses chunk borders correctly; otherwise only the chunk itself is
//! considered. The result is sent through the same masks and nibble arrays as vanilla, with
//! every light section explicitly covered so the client never has to guess.
//!
//! Light sections are indexed with an extra section below the world and one above the
//! build height, so bit `i` of a mask refers to chunk section `i - 1` (bit 0 is section -1,
//! bit 1 is section 0, ... bit `sections + 1` is the section above the build height).

use std::collections::{HashMap, VecDeque};

use mcs_data as data;

use crate::chunk::{BIOME_VOLUME, Chunk, ChunkPos, DimensionInfo, SECTION_VOLUME};

/// Fully computed light payload of one chunk.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LightData {
    pub sky_light_mask: Vec<i64>,
    pub block_light_mask: Vec<i64>,
    pub empty_sky_light_mask: Vec<i64>,
    pub empty_block_light_mask: Vec<i64>,
    pub sky_light: Vec<Vec<u8>>,
    pub block_light: Vec<Vec<u8>>,
}

/// Number of light sections for a dimension (`sections + 1 below/above`).
pub fn light_section_count(info: &DimensionInfo) -> usize {
    info.sections + 2
}

fn empty_mask(info: &DimensionInfo) -> Vec<i64> {
    let bits = light_section_count(info);
    let mut words = vec![0i64; bits.div_ceil(64)];
    for bit in 0..bits {
        words[bit / 64] |= 1i64 << (bit % 64);
    }
    words
}

fn mask_with_bit(words: &mut [i64], bit: usize) {
    if let Some(word) = words.get_mut(bit / 64) {
        *word |= 1i64 << (bit % 64);
    }
}

fn mask_clear_bit(words: &mut [i64], bit: usize) {
    if let Some(word) = words.get_mut(bit / 64) {
        *word &= !(1i64 << (bit % 64));
    }
}

/// Computes the light payload for a chunk using only the chunk's own blocks.
pub fn compute(chunk: &Chunk, info: &DimensionInfo) -> LightData {
    compute_with_neighbors(chunk, info, None)
}

/// Width of the block-light fill region: the chunk plus 15 blocks of padding on every side.
const PAD: i32 = 15;
const FILL_W: usize = 46;

/// Computes the light payload for a chunk, optionally reading neighbouring chunks for the
/// block-light flood fill (so emitters up to 15 blocks outside the chunk contribute).
pub fn compute_with_neighbors(
    chunk: &Chunk,
    info: &DimensionInfo,
    chunks: Option<&HashMap<ChunkPos, Chunk>>,
) -> LightData {
    let mut out = compute_sky(chunk, info);
    compute_block_light(chunk, info, chunks, &mut out);
    out
}

fn compute_sky(chunk: &Chunk, info: &DimensionInfo) -> LightData {
    let mut out = LightData::default();
    if !info.has_skylight {
        out.empty_sky_light_mask = empty_mask(info);
        return out;
    }

    // Highest opaque block per column (world y), `min_y - 1` when the column is open sky.
    let mut top_opaque = vec![info.min_y - 1; 256];
    for sec_index in (0..info.sections).rev() {
        let sec = &chunk.sections[sec_index];
        let Some(blocks) = sec.blocks() else { continue };
        let base_y = info.min_y + (sec_index as i32) * 16;
        for (i, &state) in blocks.iter().enumerate() {
            let x = i & 15;
            let z = (i >> 4) & 15;
            let y_local = i >> 8;
            let col = z * 16 + x;
            let y = base_y + y_local as i32;
            if y > top_opaque[col] && !data::is_transparent(state) {
                top_opaque[col] = y;
            }
        }
    }

    let mut sky_mask = vec![0i64; light_section_count(info).div_ceil(64)];
    let mut empty_sky = vec![0i64; sky_mask.len()];
    // Bit 0 (the section below the world) never receives sky light.
    mask_with_bit(&mut empty_sky, 0);

    for (sec_index, _sec) in chunk.sections.iter().enumerate() {
        let base_y = info.min_y + (sec_index as i32) * 16;
        let mut layer = vec![0u8; 2048];
        let mut any = false;
        for y_local in 0..16usize {
            let y = base_y + y_local as i32;
            for z in 0..16usize {
                for x in 0..16usize {
                    let col = z * 16 + x;
                    let lit = y > top_opaque[col];
                    if !lit {
                        continue;
                    }
                    any = true;
                    let cell = (y_local << 8) | (z << 4) | x;
                    let byte = layer[cell >> 1];
                    layer[cell >> 1] = if cell & 1 == 0 {
                        byte | 0x0f
                    } else {
                        byte | 0xf0
                    };
                }
            }
        }
        let bit = sec_index + 1;
        if any {
            mask_with_bit(&mut sky_mask, bit);
            out.sky_light.push(layer);
        } else {
            mask_with_bit(&mut empty_sky, bit);
        }
    }

    // The section above the build height is open sky.
    let top_bit = info.sections + 1;
    mask_with_bit(&mut sky_mask, top_bit);
    out.sky_light.push(vec![0xff; 2048]);

    out.sky_light_mask = sky_mask;
    out.empty_sky_light_mask = empty_sky;
    out
}

#[inline]
fn fill_index(y_rel: usize, pz: usize, px: usize) -> usize {
    (y_rel * FILL_W + pz) * FILL_W + px
}

fn compute_block_light(
    chunk: &Chunk,
    info: &DimensionInfo,
    chunks: Option<&HashMap<ChunkPos, Chunk>>,
    out: &mut LightData,
) {
    // 1. Collect all light emitters in the chunk and its eight neighbours (only sections
    //    with a non-zero emitter counter are scanned).
    let mut emitters: Vec<(i32, i32, i32, u8)> = Vec::new();
    let mut collect = |c: &Chunk| {
        let (ox, oz) = c.pos.block_origin();
        for (sec_index, sec) in c.sections.iter().enumerate() {
            if sec.light_emitters == 0 {
                continue;
            }
            let Some(blocks) = sec.blocks() else { continue };
            let base_y = info.min_y + (sec_index as i32) * 16;
            for (i, &state) in blocks.iter().enumerate() {
                let emission = data::block_light_emission(state);
                if emission == 0 {
                    continue;
                }
                let lx = (i & 15) as i32;
                let lz = ((i >> 4) & 15) as i32;
                let ly = (i >> 8) as i32;
                emitters.push((ox + lx, base_y + ly, oz + lz, emission));
            }
        }
    };
    collect(chunk);
    if let Some(map) = chunks {
        for dz in -1..=1 {
            for dx in -1..=1 {
                if dx == 0 && dz == 0 {
                    continue;
                }
                let pos = ChunkPos::new(chunk.pos.x + dx, chunk.pos.z + dz);
                if let Some(neighbor) = map.get(&pos) {
                    collect(neighbor);
                }
            }
        }
    }
    if emitters.is_empty() {
        // Fast path: no block light anywhere in range.
        out.block_light_mask = Vec::new();
        out.empty_block_light_mask = empty_mask(info);
        out.block_light = Vec::new();
        return;
    }

    // 2. Flood fill over the padded region.
    let height = info.height as usize;
    let (cx0, cz0) = chunk.pos.block_origin();
    let x0 = cx0 - PAD;
    let z0 = cz0 - PAD;
    let crosses = chunks.is_some();
    let mut grid = vec![0u8; FILL_W * FILL_W * height];
    let mut queue: VecDeque<u32> = VecDeque::new();
    for (wx, wy, wz, emission) in emitters {
        let y_rel = wy - info.min_y;
        if y_rel < 0 || y_rel >= info.height {
            continue;
        }
        let px = wx - x0;
        let pz = wz - z0;
        if px < 0 || px >= FILL_W as i32 || pz < 0 || pz >= FILL_W as i32 {
            continue;
        }
        let idx = fill_index(y_rel as usize, pz as usize, px as usize);
        if emission > grid[idx] {
            grid[idx] = emission;
            queue.push_back(((y_rel as u32) << 12) | ((pz as u32) << 6) | px as u32);
        }
    }

    // Bounds for the fill: the full padded region with neighbours, otherwise the chunk only.
    let (min_p, max_p) = if crosses { (0i32, FILL_W as i32) } else { (PAD, PAD + 16) };

    while let Some(packed) = queue.pop_front() {
        let px = (packed & 63) as i32;
        let pz = ((packed >> 6) & 63) as i32;
        let y_rel = (packed >> 12) as i32;
        let level = grid[fill_index(y_rel as usize, pz as usize, px as usize)];
        if level <= 1 {
            continue;
        }
        let next_level = level - 1;
        let mut visit = |npx: i32, npz: i32, ny_rel: i32| {
            if npx < min_p || npx >= max_p || npz < min_p || npz >= max_p {
                return;
            }
            if ny_rel < 0 || ny_rel >= info.height {
                return;
            }
            let wx = x0 + npx;
            let wz = z0 + npz;
            let ny = info.min_y + ny_rel;
            let state = if npx >= PAD && npx < PAD + 16 && npz >= PAD && npz < PAD + 16 {
                Some(chunk.get_block(info, wx, ny, wz))
            } else {
                chunks
                    .and_then(|m| m.get(&ChunkPos::from_block(wx, wz)))
                    .map(|c| c.get_block(info, wx, ny, wz))
            };
            let Some(state) = state else { return };
            if !data::is_transparent(state) {
                return;
            }
            let nidx = fill_index(ny_rel as usize, npz as usize, npx as usize);
            if next_level > grid[nidx] {
                grid[nidx] = next_level;
                if next_level > 1 {
                    queue.push_back(((ny_rel as u32) << 12) | ((npz as u32) << 6) | npx as u32);
                }
            }
        };
        if px + 1 < FILL_W as i32 {
            visit(px + 1, pz, y_rel);
        }
        if px > 0 {
            visit(px - 1, pz, y_rel);
        }
        if pz + 1 < FILL_W as i32 {
            visit(px, pz + 1, y_rel);
        }
        if pz > 0 {
            visit(px, pz - 1, y_rel);
        }
        visit(px, pz, y_rel + 1);
        visit(px, pz, y_rel - 1);
    }

    // 3. Extract the centre chunk into nibble layers and masks.
    let mut block_mask = vec![0i64; light_section_count(info).div_ceil(64)];
    let mut empty_block = empty_mask(info);
    let mut layers: Vec<Vec<u8>> = Vec::new();
    let mut any_lit = false;
    for sec_index in 0..info.sections {
        let base_rel = (info.min_y + (sec_index as i32) * 16 - info.min_y) as usize;
        let mut layer = vec![0u8; 2048];
        let mut any = false;
        for ly in 0..16usize {
            let y_rel = base_rel + ly;
            for lz in 0..16usize {
                for lx in 0..16usize {
                    let level = grid[fill_index(y_rel, PAD as usize + lz, PAD as usize + lx)];
                    if level == 0 {
                        continue;
                    }
                    any = true;
                    let cell = (ly << 8) | (lz << 4) | lx;
                    let byte = layer[cell >> 1];
                    layer[cell >> 1] = if cell & 1 == 0 {
                        byte | level
                    } else {
                        byte | (level << 4)
                    };
                }
            }
        }
        let bit = sec_index + 1;
        if any {
            any_lit = true;
            mask_with_bit(&mut block_mask, bit);
            mask_clear_bit(&mut empty_block, bit);
            layers.push(layer);
        }
    }
    if !any_lit {
        out.block_light_mask = Vec::new();
        out.empty_block_light_mask = empty_mask(info);
        out.block_light = Vec::new();
        return;
    }
    out.block_light_mask = block_mask;
    out.empty_block_light_mask = empty_block;
    out.block_light = layers;
}

/// Computes a nibble light layer for one section, used by tests and diagnostics.
pub fn count_lit_cells(layer: &[u8]) -> usize {
    layer
        .iter()
        .map(|b| (b & 0x0f != 0) as usize + (b & 0xf0 != 0) as usize)
        .sum()
}

/// Wall-clock sanity constant: 16³ cells are stored as 2048 nibble bytes; 4³ biomes are 64 bytes.
pub const _SECTION_CHECK: (usize, usize) = (SECTION_VOLUME / 2, BIOME_VOLUME);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::{Chunk, DimensionInfo};

    fn superflat_chunk(info: &DimensionInfo) -> Chunk {
        let mut chunk = Chunk::new(ChunkPos::new(0, 0), info);
        let bedrock = data::default_state("bedrock").unwrap();
        let dirt = data::default_state("dirt").unwrap();
        let grass = data::default_state("grass_block").unwrap();
        for x in 0..16 {
            for z in 0..16 {
                chunk.set_block(info, x, -64, z, bedrock);
                chunk.set_block(info, x, -63, z, dirt);
                chunk.set_block(info, x, -62, z, dirt);
                chunk.set_block(info, x, -61, z, grass);
            }
        }
        chunk
    }

    #[test]
    fn superflat_sky_light_matches_vanilla_shape() {
        let info = DimensionInfo::overworld();
        let chunk = superflat_chunk(&info);
        let light = compute(&chunk, &info);

        // Sky mask: bits 1..=24 (sections 0..23) and bit 25 (above the build height).
        let expected_mask: i64 = ((1i64 << 25) - 1) << 1;
        assert_eq!(light.sky_light_mask, vec![expected_mask]);
        // Empty sky: only bit 0 (section below the world).
        assert_eq!(light.empty_sky_light_mask, vec![1]);
        // 24 sections + the top section.
        assert_eq!(light.sky_light.len(), 25);
        // Section 0: bottom four layers dark, the rest fully lit — exactly like the vanilla
        // capture of a superflat 26.1.2 server.
        let sec0 = &light.sky_light[0];
        assert_eq!(sec0.len(), 2048);
        assert!(sec0[..512].iter().all(|&b| b == 0));
        assert!(sec0[512..].iter().all(|&b| b == 0xff));
        assert!(light.sky_light[1..].iter().all(|l| l.len() == 2048 && l.iter().all(|&b| b == 0xff)));
        // Block light is explicitly empty everywhere.
        assert_eq!(light.block_light_mask, Vec::<i64>::new());
        assert_eq!(light.block_light.len(), 0);
        let all_bits: i64 = (1i64 << 26) - 1;
        assert_eq!(light.empty_block_light_mask, vec![all_bits]);
    }

    #[test]
    fn no_skylight_dimension() {
        let mut info = DimensionInfo::overworld();
        info.has_skylight = false;
        let chunk = Chunk::new(ChunkPos::new(0, 0), &info);
        let light = compute(&chunk, &info);
        assert!(light.sky_light_mask.is_empty());
        assert!(light.sky_light.is_empty());
        let all_bits: i64 = (1i64 << 26) - 1;
        assert_eq!(light.empty_sky_light_mask, vec![all_bits]);
    }

    fn nibble(layer: &[u8], lx: usize, ly: usize, lz: usize) -> u8 {
        let cell = (ly << 8) | (lz << 4) | lx;
        let byte = layer[cell >> 1];
        if cell & 1 == 0 {
            byte & 0x0f
        } else {
            byte >> 4
        }
    }

    #[test]
    fn torch_lights_up_its_section() {
        let info = DimensionInfo::overworld();
        let mut chunk = superflat_chunk(&info);
        let torch = data::default_state("torch").unwrap();
        // Torch at local (8, -60, 8) in section 0 (index 0 covers y -64..-49).
        chunk.set_block(&info, 8, -60, 8, torch);
        assert_eq!(chunk.sections[0].light_emitters, 1);
        let light = compute(&chunk, &info);
        // Light level 14 at y=-60 reaches y=-46 (section 1), so bits 1 and 2 are lit;
        // every other section is explicitly empty.
        let lit_mask = (1i64 << 1) | (1i64 << 2);
        assert_eq!(light.block_light_mask, vec![lit_mask]);
        assert_eq!(light.block_light.len(), 2);
        let layer = &light.block_light[0];
        let ly = (-60 - (-64)) as usize;
        assert_eq!(nibble(layer, 8, ly, 8), 14);
        assert_eq!(nibble(layer, 9, ly, 8), 13);
        assert_eq!(nibble(layer, 10, ly, 8), 12);
        assert_eq!(nibble(layer, 8, ly + 1, 8), 13);
        // Far corner is beyond the 14-block radius.
        assert_eq!(nibble(layer, 0, 0, 0), 0);
        let all_bits: i64 = (1i64 << 26) - 1;
        assert_eq!(light.empty_block_light_mask, vec![all_bits & !lit_mask]);
        // Section 1 (array index 1) carries the rest of the plume (y=-48 is 12 blocks away).
        assert_eq!(nibble(&light.block_light[1], 8, 0, 8), 2);
        assert_eq!(nibble(&light.block_light[1], 8, 1, 8), 1);
        assert_eq!(light.sky_light_mask, vec![((1i64 << 25) - 1) << 1]);
    }

    #[test]
    fn block_light_crosses_chunk_border() {
        let info = DimensionInfo::overworld();
        let mut chunks: HashMap<ChunkPos, Chunk> = HashMap::new();
        let mut west = Chunk::new(ChunkPos::new(-1, 0), &info);
        let torch = data::default_state("torch").unwrap();
        // Torch at world x=-1 (local 15 of chunk -1), y=-60, z=0.
        west.set_block(&info, -1, -60, 0, torch);
        chunks.insert(ChunkPos::new(-1, 0), west);
        let east = Chunk::new(ChunkPos::new(0, 0), &info);
        let light = compute_with_neighbors(&east, &info, Some(&chunks));
        assert_eq!(light.block_light_mask, vec![(1i64 << 1) | (1i64 << 2)]);
        let layer = &light.block_light[0];
        let ly = (-60 - (-64)) as usize;
        // World x=0 receives 13 (one step from the torch at x=-1).
        assert_eq!(nibble(layer, 0, ly, 0), 13);
        assert_eq!(nibble(layer, 1, ly, 0), 12);
        // Without neighbours the east chunk sees no light at all.
        let isolated = compute(&east, &info);
        assert!(isolated.block_light_mask.is_empty());
    }
}
