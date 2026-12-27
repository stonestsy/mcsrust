//! Light data for `level_chunk_with_light`.
//!
//! Sky light is flood-filled over a padded region (the chunk plus 15 blocks on every side,
//! reading neighbouring chunks when available). Direct sunlight (level 15) falls straight
//! down through fully transparent blocks without attenuation; once it hits an opaque block
//! or a partial block it scatters sideways/downwards losing 1 level per step plus the
//! target block's opacity. Opaque blocks block light entirely; leaves and liquids have
//! opacity 1, so canopies and water shade gradually instead of turning pitch black.
//!
//! Block light is a real flood fill (BFS) with attenuation 1 per step plus block opacity.
//! Light sources are block states with a non-zero emission (torches, glowstone, lava, lit
//! redstone torches, ...). When neighbouring chunk columns are available the fill runs
//! over the same 15-block padded region so light crosses chunk borders correctly; otherwise
//! only the chunk itself is considered. The result is sent through the same masks and
//! nibble arrays as vanilla, with every light section explicitly covered so the client
//! never has to guess.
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

/// Width of the light fill region: the chunk plus 15 blocks of padding on every side.
const PAD: i32 = 15;
const FILL_W: usize = 46;

/// Computes the light payload for a chunk using only the chunk's own blocks.
pub fn compute(chunk: &Chunk, info: &DimensionInfo) -> LightData {
    compute_with_neighbors(chunk, info, None)
}

/// Computes the light payload for a chunk, optionally reading neighbouring chunks so sky
/// and block light cross chunk borders (emitters and open sky up to 15 blocks outside the
/// chunk contribute).
pub fn compute_with_neighbors(
    chunk: &Chunk,
    info: &DimensionInfo,
    chunks: Option<&HashMap<ChunkPos, Chunk>>,
) -> LightData {
    let mut out = compute_sky(chunk, info, chunks);
    compute_block_light(chunk, info, chunks, &mut out);
    out
}

/// Block state at a padded region coordinate (`px`, `pz` in `0..FILL_W`, `y_rel` relative to
/// `min_y`), or `None` when the owning neighbour chunk is not available.
fn state_in_region(
    chunk: &Chunk,
    chunks: Option<&HashMap<ChunkPos, Chunk>>,
    info: &DimensionInfo,
    x0: i32,
    z0: i32,
    px: i32,
    pz: i32,
    y_rel: i32,
) -> Option<u16> {
    let wx = x0 + px;
    let wz = z0 + pz;
    let wy = info.min_y + y_rel;
    if (PAD..PAD + 16).contains(&px) && (PAD..PAD + 16).contains(&pz) {
        Some(chunk.get_block(info, wx, wy, wz))
    } else {
        let neighbor = chunks?.get(&ChunkPos::from_block(wx, wz))?;
        Some(neighbor.get_block(info, wx, wy, wz))
    }
}

/// Fills one column of the sky-light grid from the top down and returns the highest cell
/// that is not directly lit (`top`): every cell with `y > top` carries light. Cells below
/// `top` stay 0 and may still receive scattered light from the BFS.
fn fill_sky_column(
    col_chunk: &Chunk,
    info: &DimensionInfo,
    wx: i32,
    wz: i32,
    grid_col: &mut [u8],
) -> i32 {
    let lx = (wx & 15) as usize;
    let lz = (wz & 15) as usize;
    let mut level = 15u8;
    for sec_index in (0..info.sections).rev() {
        let sec = &col_chunk.sections[sec_index];
        let base_y = info.min_y + (sec_index as i32) * 16;
        let base_rel = (base_y - info.min_y) as usize;
        if sec.non_air == 0 {
            // Uniform air section: direct sunlight (15) passes through unchanged, while
            // already-scattered light keeps decaying by one per block.
            for ly in (0..16usize).rev() {
                let next = if level == 15 {
                    15
                } else {
                    level.saturating_sub(1)
                };
                if next == 0 {
                    return base_y + ly as i32;
                }
                grid_col[base_rel + ly] = next;
                level = next;
            }
            continue;
        }
        for ly in (0..16usize).rev() {
            let y = base_y + ly as i32;
            let state = sec.get(lx, ly, lz);
            let op = data::light_opacity(state);
            if op >= 15 {
                return y;
            }
            let next = if level == 15 && op == 0 {
                15
            } else {
                level.saturating_sub(op.max(1))
            };
            if next == 0 {
                return y;
            }
            grid_col[base_rel + ly] = next;
            level = next;
        }
    }
    info.min_y - 1
}

/// Raises a sky-light cell and queues it when it can still spread.
#[allow(clippy::too_many_arguments)]
fn offer_sky(
    grid: &mut [u8],
    queue: &mut VecDeque<u32>,
    px: usize,
    pz: usize,
    y_rel: usize,
    level: u8,
    height: usize,
) {
    if level == 0 {
        return;
    }
    let idx = (pz * FILL_W + px) * height + y_rel;
    if level > grid[idx] {
        grid[idx] = level;
        if level > 1 {
            queue.push_back(((y_rel as u32) << 12) | ((pz as u32) << 6) | px as u32);
        }
    }
}

fn compute_sky(
    chunk: &Chunk,
    info: &DimensionInfo,
    chunks: Option<&HashMap<ChunkPos, Chunk>>,
) -> LightData {
    let mut out = LightData::default();
    if !info.has_skylight {
        out.empty_sky_light_mask = empty_mask(info);
        return out;
    }
    let height = info.height as usize;
    let max_y = info.max_y();
    let (cx0, cz0) = chunk.pos.block_origin();
    let x0 = cx0 - PAD;
    let z0 = cz0 - PAD;
    // Column-major padded sky-light grid: `(pz * FILL_W + px) * height + y_rel`.
    let mut grid = vec![0u8; FILL_W * FILL_W * height];
    let sky_index = |px: usize, pz: usize, y_rel: usize| (pz * FILL_W + px) * height + y_rel;
    // Highest non-lit cell per column; unknown columns use `max_y` as a sentinel.
    let unknown_top = max_y;
    let mut tops = vec![unknown_top; FILL_W * FILL_W];

    // 1. Direct sunlight: scan every padded column from the top down.
    for pz in 0..FILL_W {
        for px in 0..FILL_W {
            let wx = x0 + px as i32;
            let wz = z0 + pz as i32;
            let in_center = (PAD as usize..PAD as usize + 16).contains(&px)
                && (PAD as usize..PAD as usize + 16).contains(&pz);
            let col_chunk = if in_center {
                Some(chunk)
            } else {
                chunks.and_then(|map| map.get(&ChunkPos::from_block(wx, wz)))
            };
            let Some(col_chunk) = col_chunk else {
                continue;
            };
            let start = sky_index(px, pz, 0);
            let col = &mut grid[start..start + height];
            tops[pz * FILL_W + px] = fill_sky_column(col_chunk, info, wx, wz, col);
        }
    }

    // 2. Seed the BFS wherever a lit column borders a transparent cell in a column whose
    //    own top is higher (i.e. under overhangs, roofs, canopies or inside cave mouths).
    let crosses = chunks.is_some();
    let (min_p, max_p) = if crosses {
        (0usize, FILL_W)
    } else {
        (PAD as usize, PAD as usize + 16)
    };
    let mut queue: VecDeque<u32> = VecDeque::new();
    for pz in min_p..max_p {
        for px in min_p..max_p {
            let top_a = tops[pz * FILL_W + px];
            if top_a >= unknown_top {
                continue;
            }
            for &(dx, dz) in &[(1usize, 0usize), (0, 1)] {
                let ax = px + dx;
                let az = pz + dz;
                if ax >= max_p || az >= max_p {
                    continue;
                }
                let top_b = tops[az * FILL_W + ax];
                if top_b >= unknown_top || top_a == top_b {
                    continue;
                }
                // The column with the lower top is lit deeper; it feeds the other column
                // between the two tops.
                let ((src_x, src_z), (dst_x, dst_z), low_top, high_top) = if top_a < top_b {
                    ((px, pz), (ax, az), top_a, top_b)
                } else {
                    ((ax, az), (px, pz), top_b, top_a)
                };
                for y in (low_top + 1)..=high_top {
                    if y < info.min_y || y >= max_y {
                        continue;
                    }
                    let y_rel = (y - info.min_y) as usize;
                    let source = grid[sky_index(src_x, src_z, y_rel)];
                    if source <= 1 {
                        continue;
                    }
                    let Some(state) = state_in_region(
                        chunk,
                        chunks,
                        info,
                        x0,
                        z0,
                        dst_x as i32,
                        dst_z as i32,
                        y_rel as i32,
                    ) else {
                        continue;
                    };
                    let op = data::light_opacity(state);
                    if op >= 15 {
                        continue;
                    }
                    let level = source.saturating_sub(op.max(1));
                    offer_sky(
                        &mut grid,
                        &mut queue,
                        dst_x,
                        dst_z,
                        y_rel,
                        level,
                        height,
                    );
                }
            }
        }
    }

    // 3. Flood fill scattered sky light: loses 1 level per step plus the target block's
    //    opacity; straight-down sunlight stays 15.
    let min_i = min_p as i32;
    let max_i = max_p as i32;
    let dirs: [(i32, i32, i32); 6] = [
        (1, 0, 0),
        (-1, 0, 0),
        (0, 1, 0),
        (0, -1, 0),
        (0, 0, -1),
        (0, 0, 1),
    ];
    while let Some(packed) = queue.pop_front() {
        let px = (packed & 63) as i32;
        let pz = ((packed >> 6) & 63) as i32;
        let y_rel = (packed >> 12) as i32;
        let level = grid[sky_index(px as usize, pz as usize, y_rel as usize)];
        if level <= 1 {
            continue;
        }
        for &(dx, dz, dy) in &dirs {
            let npx = px + dx;
            let npz = pz + dz;
            let ny_rel = y_rel + dy;
            if npx < min_i || npx >= max_i || npz < min_i || npz >= max_i {
                continue;
            }
            if ny_rel < 0 || ny_rel >= height as i32 {
                continue;
            }
            let Some(state) = state_in_region(chunk, chunks, info, x0, z0, npx, npz, ny_rel)
            else {
                continue;
            };
            let op = data::light_opacity(state);
            if op >= 15 {
                continue;
            }
            let next = if dy == -1 && level == 15 && op == 0 {
                15
            } else {
                level.saturating_sub(op.max(1))
            };
            offer_sky(
                &mut grid,
                &mut queue,
                npx as usize,
                npz as usize,
                ny_rel as usize,
                next,
                height,
            );
        }
    }

    // 4. Extract the centre chunk into nibble layers and masks.
    let mut sky_mask = vec![0i64; light_section_count(info).div_ceil(64)];
    let mut empty_sky = vec![0i64; sky_mask.len()];
    // Bit 0 (the section below the world) never receives sky light.
    mask_with_bit(&mut empty_sky, 0);
    for (sec_index, _sec) in chunk.sections.iter().enumerate() {
        let base_y = info.min_y + (sec_index as i32) * 16;
        let base_rel = (base_y - info.min_y) as usize;
        let mut layer = vec![0u8; 2048];
        let mut any = false;
        for ly in 0..16usize {
            let y_rel = base_rel + ly;
            for lz in 0..16usize {
                for lx in 0..16usize {
                    let level = grid[sky_index(PAD as usize + lx, PAD as usize + lz, y_rel)];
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
        let mut visit = |npx: i32, npz: i32, ny_rel: i32| {
            if npx < min_p || npx >= max_p || npz < min_p || npz >= max_p {
                return;
            }
            if ny_rel < 0 || ny_rel >= info.height {
                return;
            }
            let Some(state) = state_in_region(chunk, chunks, info, x0, z0, npx, npz, ny_rel)
            else {
                return;
            };
            let op = data::light_opacity(state);
            if op >= 15 {
                return;
            }
            let next_level = level.saturating_sub(op.max(1));
            if next_level == 0 {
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

/// Reads a light level (0..=15) from an ordered non-empty mask/layer list at a position.
fn masked_light_at(
    info: &DimensionInfo,
    masks: &[i64],
    layers: &[Vec<u8>],
    x: i32,
    y: i32,
    z: i32,
) -> u8 {
    let Some(section) = info.section_index(y) else {
        return 0;
    };
    // Mask bit `i` refers to chunk section `i - 1` (bit 0 is the section below the world).
    let bit = section + 1;
    if masks
        .get(bit / 64)
        .map_or(true, |word| *word & (1i64 << (bit % 64)) == 0)
    {
        return 0;
    }
    // Layers are stored in ascending section order for every non-empty section.
    let mut index = 0usize;
    for b in 0..bit {
        if masks.get(b / 64).is_some_and(|word| *word & (1i64 << (b % 64)) != 0) {
            index += 1;
        }
    }
    let Some(layer) = layers.get(index) else {
        return 0;
    };
    let ly = ((y - info.min_y - section as i32 * 16) & 15) as usize;
    let cell = (ly << 8) | (((z & 15) as usize) << 4) | ((x & 15) as usize);
    let byte = layer[cell >> 1];
    if cell & 1 == 0 {
        byte & 0x0f
    } else {
        byte >> 4
    }
}

/// Sky light level (0..=15) at a world position, read from a chunk's light payload.
pub fn sky_light_at(light: &LightData, info: &DimensionInfo, x: i32, y: i32, z: i32) -> u8 {
    if !info.has_skylight {
        return 0;
    }
    masked_light_at(info, &light.sky_light_mask, &light.sky_light, x, y, z)
}

/// Block light level (0..=15) at a world position, read from a chunk's light payload.
pub fn block_light_at(light: &LightData, info: &DimensionInfo, x: i32, y: i32, z: i32) -> u8 {
    if light.block_light_mask.is_empty() {
        return 0;
    }
    masked_light_at(info, &light.block_light_mask, &light.block_light, x, y, z)
}

/// Wall-clock sanity constant: 16³ cells are stored as 2048 nibble bytes; 4³ biomes are 64 bytes.
pub const _SECTION_CHECK: (usize, usize) = (SECTION_VOLUME / 2, BIOME_VOLUME);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::{Chunk, DimensionInfo};

    fn superflat_chunk_at(info: &DimensionInfo, pos: ChunkPos) -> Chunk {
        let mut chunk = Chunk::new(pos, info);
        let bedrock = data::default_state("bedrock").unwrap();
        let dirt = data::default_state("dirt").unwrap();
        let grass = data::default_state("grass_block").unwrap();
        let (ox, oz) = pos.block_origin();
        for x in 0..16 {
            for z in 0..16 {
                chunk.set_block(info, ox + x, -64, oz + z, bedrock);
                chunk.set_block(info, ox + x, -63, oz + z, dirt);
                chunk.set_block(info, ox + x, -62, oz + z, dirt);
                chunk.set_block(info, ox + x, -61, oz + z, grass);
            }
        }
        chunk
    }

    fn superflat_chunk(info: &DimensionInfo) -> Chunk {
        superflat_chunk_at(info, ChunkPos::new(0, 0))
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

    fn layer_y(y: i32) -> usize {
        (y + 64) as usize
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

    #[test]
    fn sky_light_spreads_under_overhangs() {
        let info = DimensionInfo::overworld();
        let stone = data::default_state("stone").unwrap();
        let mut chunk = superflat_chunk(&info);
        // A 5×5 roof at y=-58 (two blocks above the ground at y=-61): the shadow below it
        // must brighten toward the edges instead of being pitch black.
        for x in 6..=10 {
            for z in 6..=10 {
                chunk.set_block(&info, x, -58, z, stone);
            }
        }
        let light = compute(&chunk, &info);
        let layer = &light.sky_light[0];
        assert_eq!(nibble(layer, 0, layer_y(-60), 0), 15, "open ground stays fully sky-lit");
        assert_eq!(
            nibble(layer, 6, layer_y(-60), 8),
            14,
            "cell under the roof edge is lit from the adjacent open column"
        );
        let center = nibble(layer, 8, layer_y(-60), 8);
        assert!(
            (10..=13).contains(&center),
            "roof shadow should dim gradually, got {center}"
        );
        assert_eq!(nibble(layer, 8, layer_y(-57), 8), 15, "above the roof is open sky");
        assert_eq!(nibble(layer, 8, layer_y(-62), 8), 0, "underground stays dark");
    }

    #[test]
    fn leaves_and_water_attenuate_sky_light() {
        let info = DimensionInfo::overworld();
        let leaves = data::default_state("oak_leaves").unwrap();
        let water = data::default_state("water").unwrap();
        // A leaf canopy lets (shaded) light through and never turns the ground pitch black.
        let mut chunk = superflat_chunk(&info);
        for x in 6..=10 {
            for z in 6..=10 {
                chunk.set_block(&info, x, -55, z, leaves);
            }
        }
        let light = compute(&chunk, &info);
        let layer = &light.sky_light[0];
        assert_eq!(nibble(layer, 8, layer_y(-55), 8), 14, "first leaf layer drops one level");
        let under_canopy = nibble(layer, 8, layer_y(-60), 8);
        assert!(
            (8..15).contains(&under_canopy),
            "under leaves should be shaded but lit, got {under_canopy}"
        );
        // Water: sky light decays by one level per water block.
        let mut chunk = superflat_chunk(&info);
        chunk.set_block(&info, 8, -60, 8, water);
        chunk.set_block(&info, 8, -59, 8, water);
        let light = compute(&chunk, &info);
        let layer = &light.sky_light[0];
        assert_eq!(nibble(layer, 8, layer_y(-59), 8), 14, "water surface gets 14");
        assert_eq!(nibble(layer, 8, layer_y(-60), 8), 13, "second water block gets 13");
        assert_eq!(nibble(layer, 9, layer_y(-60), 8), 15, "air beside water stays 15");
    }

    #[test]
    fn sky_light_crosses_chunk_border() {
        let info = DimensionInfo::overworld();
        let stone = data::default_state("stone").unwrap();
        // A roof covering the whole centre chunk: sunlight reaches its border columns only
        // from the open west neighbour, through the neighbour-aware flood fill.
        let mut chunks: HashMap<ChunkPos, Chunk> = HashMap::new();
        let west = superflat_chunk_at(&info, ChunkPos::new(-1, 0));
        chunks.insert(ChunkPos::new(-1, 0), west);
        let mut east = superflat_chunk(&info);
        for x in 0..16 {
            for z in 0..16 {
                east.set_block(&info, x, -58, z, stone);
            }
        }
        let light = compute_with_neighbors(&east, &info, Some(&chunks));
        let layer = &light.sky_light[0];
        assert_eq!(nibble(layer, 0, layer_y(-60), 8), 14, "border column lit from the west neighbour");
        assert_eq!(nibble(layer, 1, layer_y(-60), 8), 13);
        assert_eq!(nibble(layer, 8, layer_y(-60), 8), 6, "light decays across the roofed chunk");
        // Without neighbours the roofed chunk gets no scattered light at all.
        let isolated = compute(&east, &info);
        assert_eq!(nibble(&isolated.sky_light[0], 0, layer_y(-60), 8), 0);
        assert_eq!(nibble(&isolated.sky_light[0], 8, layer_y(-60), 8), 0);
    }

    #[test]
    fn light_opacity_values() {
        assert_eq!(data::light_opacity(0), 0);
        assert_eq!(data::light_opacity(data::default_state("stone").unwrap()), 15);
        assert_eq!(data::light_opacity(data::default_state("water").unwrap()), 1);
        assert_eq!(data::light_opacity(data::default_state("oak_leaves").unwrap()), 1);
        assert_eq!(data::light_opacity(data::default_state("glass").unwrap()), 0);
        // Non-solid decorations such as saplings and redstone wire let light pass.
        assert_eq!(data::light_opacity(data::default_state("oak_sapling").unwrap()), 0);
        assert_eq!(data::light_opacity(data::default_state("redstone_wire").unwrap_or(0)), 0);
    }
}
