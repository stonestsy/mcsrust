//! Vanilla-like Nether terrain generation.
//!
//! Layout (heights 0..=127; the vanilla 256-high Nether with a 128 logical height):
//! * bedrock floor at y=0..=4 and a sealed bedrock roof at y=123..=127, with air above
//!   the roof;
//! * a lava sea filling every open cell at or below y=31 (sea level 32);
//! * a rolling netherrack floor (roughly y=20..70) built from low-frequency 2D noise, a
//!   smooth 3D undulation, mid-frequency rocky roughness, and tall vertically stretched
//!   spires/mounds that merge with the ceiling in places;
//! * a matching hanging ceiling (roughly y=75..121) with bulges, roughness and deep
//!   tapered stalactite formations;
//! * winding tunnels (two crossing 3D noise slabs) and large cheese caverns carved
//!   through the rock;
//! * biome-shaped terrain: basalt deltas rise into rugged mounds, soul sand valleys sink
//!   into low flat basins with a higher open ceiling, forests settle into lowlands;
//! * the five vanilla nether biomes painted into the chunk biome palettes, with biome
//!   surface blocks, dense huge crimson/warped fungi with wart-block canopies, shroomlights,
//!   hanging weeping vines, twisting vines, tall basalt pillars/columns, bone fossils,
//!   glowstone clusters, soul fire, nether fire, ores (quartz, nether gold, ancient
//!   debris), gravel and magma blocks.

use mcs_data as data;

use crate::chunk::{Chunk, ChunkPos, DimensionInfo};
use crate::noise::Perlin;

/// Highest open cell of the lava sea (sea level 32).
const LAVA_LEVEL: i32 = 31;
/// Bedrock roof row; everything above is empty air up to the build limit.
const ROOF_Y: i32 = 127;
/// Half-thickness of the winding tunnels (in noise units).
const TUNNEL_WIDTH: f64 = 0.046;
/// Threshold of the low-frequency 3D cavern noise (larger = fewer caverns).
const CAVERN_THRESHOLD: f64 = 0.46;
/// Highest y that can hold a floor surface above the lava sea.
const FLOOR_TOP_MAX: i32 = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NetherBiome {
    NetherWastes,
    SoulSandValley,
    CrimsonForest,
    WarpedForest,
    BasaltDeltas,
}

impl NetherBiome {
    fn registry_id(self) -> u8 {
        let name = match self {
            NetherBiome::NetherWastes => "nether_wastes",
            NetherBiome::SoulSandValley => "soul_sand_valley",
            NetherBiome::CrimsonForest => "crimson_forest",
            NetherBiome::WarpedForest => "warped_forest",
            NetherBiome::BasaltDeltas => "basalt_deltas",
        };
        data::biome_id(name).unwrap_or(34) as u8
    }

    fn is_forest(self) -> bool {
        matches!(self, NetherBiome::CrimsonForest | NetherBiome::WarpedForest)
    }
}

#[inline]
fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn hash3(x: i32, y: i32, z: i32, seed: i64) -> u64 {
    let mut state = (x as i64 as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ (y as i64 as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9)
        ^ (z as i64 as u64).wrapping_mul(0x94d0_49bb_1331_11eb)
        ^ (seed as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f);
    state ^= state >> 30;
    state = state.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    state ^= state >> 27;
    state = state.wrapping_mul(0x94d0_49bb_1331_11eb);
    state ^= state >> 31;
    state
}

fn hash2(x: i32, z: i32, salt: i64) -> u64 {
    hash3(x, 0, z, salt)
}

/// Deterministic nether terrain generator tied to the world seed.
pub struct NetherGenerator {
    seed: i64,
    floor_low: Perlin,
    floor_mid: Perlin,
    ceil_low: Perlin,
    ceil_mid: Perlin,
    /// 3D undulation shared by the floor and ceiling boundaries.
    shape: Perlin,
    /// Mid-frequency rocky roughness for both boundaries.
    rough: Perlin,
    /// 3D ceiling bulges.
    hang: Perlin,
    /// Vertically stretched hanging stalactite formations.
    drip: Perlin,
    /// Vertically stretched floor spires and mounds.
    spire: Perlin,
    /// Zero-crossing tunnel fields.
    tunnel: Perlin,
    /// Low-frequency cheese caverns.
    cavern: Perlin,
    biome_a: Perlin,
    biome_b: Perlin,
    patch: Perlin,
}

impl NetherGenerator {
    pub fn new(seed: i64) -> Self {
        NetherGenerator {
            seed,
            floor_low: Perlin::new(seed.wrapping_add(0x1011)),
            floor_mid: Perlin::new(seed.wrapping_add(0x1012)),
            ceil_low: Perlin::new(seed.wrapping_add(0x1013)),
            ceil_mid: Perlin::new(seed.wrapping_add(0x1014)),
            shape: Perlin::new(seed.wrapping_add(0x1015)),
            rough: Perlin::new(seed.wrapping_add(0x101a)),
            hang: Perlin::new(seed.wrapping_add(0x1016)),
            drip: Perlin::new(seed.wrapping_add(0x101b)),
            spire: Perlin::new(seed.wrapping_add(0x101c)),
            tunnel: Perlin::new(seed.wrapping_add(0x1018)),
            cavern: Perlin::new(seed.wrapping_add(0x1019)),
            biome_a: Perlin::new(seed.wrapping_add(0x6666)),
            biome_b: Perlin::new(seed.wrapping_add(0x7777)),
            patch: Perlin::new(seed.wrapping_add(0x8888)),
        }
    }

    /// Raw biome noise values `(a, b)` at a column (both roughly `-1..=1`).
    fn biome_noise(&self, wx: i32, wz: i32) -> (f64, f64) {
        let x = f64::from(wx);
        let z = f64::from(wz);
        let a = self.biome_a.fbm2(x / 150.0, z / 150.0, 2, 2.0, 0.5);
        let b = self.biome_b.fbm2(x / 115.0 + 31.0, z / 115.0 - 17.0, 2, 2.0, 0.5);
        (a, b)
    }

    fn biome_at(&self, wx: i32, wz: i32) -> NetherBiome {
        let (a, b) = self.biome_noise(wx, wz);
        if a > 0.10 {
            if b > 0.0 {
                NetherBiome::WarpedForest
            } else {
                NetherBiome::CrimsonForest
            }
        } else if a < -0.10 {
            if b > 0.0 {
                NetherBiome::SoulSandValley
            } else {
                NetherBiome::BasaltDeltas
            }
        } else {
            NetherBiome::NetherWastes
        }
    }

    /// Smooth biome weights `(forest, soul sand valley, basalt deltas)` used to shape the
    /// terrain height without hard cliffs at biome borders.
    fn biome_weights(&self, wx: i32, wz: i32) -> (f64, f64, f64) {
        let (a, b) = self.biome_noise(wx, wz);
        let forest = smoothstep(0.06, 0.24, a);
        let lower = smoothstep(0.06, 0.24, -a);
        let upper_b = smoothstep(-0.05, 0.05, b);
        (forest, lower * upper_b, lower * (1.0 - upper_b))
    }

    /// Smooth floor reference height (before the 3D undulation and carving).
    fn floor_h(&self, wx: i32, wz: i32) -> f64 {
        let x = f64::from(wx);
        let z = f64::from(wz);
        let low = self.floor_low.fbm2(x / 145.0, z / 145.0, 2, 2.0, 0.5);
        let mid = self.floor_mid.fbm2(x / 44.0 + 37.0, z / 44.0 - 21.0, 2, 2.0, 0.5);
        let (forest, soul, basalt) = self.biome_weights(wx, wz);
        // Basalt deltas rise, soul sand valleys sink gently, forests settle into lowlands.
        let bias = 5.0 * basalt - 1.5 * soul - 2.0 * forest;
        let rugged = 1.0 + 0.55 * basalt - 0.35 * soul;
        (38.5 + low * 27.0 + mid * 7.0 * rugged + bias).clamp(20.0, 70.0)
    }

    /// Smooth ceiling reference height (before the 3D lobes and carving).
    fn ceil_h(&self, wx: i32, wz: i32) -> f64 {
        let x = f64::from(wx);
        let z = f64::from(wz);
        let low = self.ceil_low.fbm2(x / 115.0 + 11.0, z / 115.0 + 53.0, 2, 2.0, 0.5);
        let mid = self.ceil_mid.fbm2(x / 40.0 - 29.0, z / 40.0 + 17.0, 2, 2.0, 0.5);
        let (forest, soul, basalt) = self.biome_weights(wx, wz);
        // Soul sand valleys stay open with a high ceiling; forests hang a bit lower.
        let bias = 7.0 * soul - 4.0 * forest - 2.0 * basalt;
        (100.0 + low * 24.0 + mid * 7.0 + bias).clamp(74.0, 121.0)
    }

    /// Whether `y` is part of the rolling floor in a column with reference height `floor_h`.
    fn floor_solid(&self, wx: i32, wz: i32, y: i32, floor_h: f64) -> bool {
        let fx = f64::from(wx);
        let fy = f64::from(y);
        let fz = f64::from(wz);
        let undulation = self.shape.noise3(fx / 58.0, fy / 40.0, fz / 58.0);
        // Mid-frequency roughness breaks the surface into rocky lumps and small overhangs.
        let rough = self.rough.noise3(fx / 17.0, fy / 12.0, fz / 17.0);
        let mut top = floor_h + undulation * 11.0 + rough * 4.5;
        // Vertically stretched noise raises tapered netherrack spires and mounds.
        let bump = self.spire.noise3(fx / 31.0 + 71.0, fy / 110.0 - 5.0, fz / 31.0 - 23.0);
        let rise = ((bump - 0.02) / 0.46).clamp(0.0, 1.0);
        top += rise * rise.sqrt() * 32.0;
        fy <= top
    }

    /// Whether `y` is part of the hanging ceiling in a column with reference height `ceil_h`.
    fn ceil_solid(&self, wx: i32, wz: i32, y: i32, ceil_h: f64) -> bool {
        let fx = f64::from(wx);
        let fy = f64::from(y);
        let fz = f64::from(wz);
        let bulge = self.hang.noise3(fx / 56.0 + 13.0, fy / 48.0 - 7.0, fz / 56.0 + 29.0);
        let rough = self.rough.noise3(fx / 17.0 + 9.0, fy / 12.0 - 4.0, fz / 17.0 + 27.0);
        // Vertically stretched noise forms smooth, tapered stalactite formations.
        let drip = self.drip.noise3(fx / 29.0 - 41.0, fy / 115.0 + 3.0, fz / 29.0 + 17.0);
        let lobe = (drip / 0.46).clamp(0.0, 1.0);
        let bottom = ceil_h + bulge * 10.0 + rough * 4.0 - lobe * lobe.sqrt() * 38.0;
        fy >= bottom.max(40.0)
    }

    /// Carved air: winding tunnels and large smooth cheese caverns.
    fn carved(&self, wx: i32, wz: i32, y: i32) -> bool {
        if !(5..=122).contains(&y) {
            return false;
        }
        let fx = f64::from(wx);
        let fy = f64::from(y);
        let fz = f64::from(wz);
        if self.cavern.noise3(fx / 84.0, fy / 46.0, fz / 84.0) > CAVERN_THRESHOLD {
            return true;
        }
        let t1 = self.tunnel.noise3(fx / 72.0, fy / 42.0, fz / 72.0);
        if t1.abs() >= TUNNEL_WIDTH {
            return false;
        }
        let t2 = self.tunnel.noise3(fx / 72.0 + 137.0, fy / 42.0 + 59.0, fz / 72.0 - 83.0);
        t2.abs() < TUNNEL_WIDTH
    }

    /// Base terrain density at a world position.
    fn solid_at(&self, wx: i32, wz: i32, y: i32, floor_h: f64, ceil_h: f64) -> bool {
        if y < 0 || y > ROOF_Y {
            return false;
        }
        let fy = f64::from(y);
        // The floor can only reach `floor_h + ~48` and the ceiling down to `ceil_h - ~55`,
        // so most cells skip one of the two noise evaluations entirely.
        let raw = (fy <= floor_h + 52.0 && self.floor_solid(wx, wz, y, floor_h))
            || (fy >= ceil_h - 58.0 && self.ceil_solid(wx, wz, y, ceil_h));
        if !raw {
            return false;
        }
        !self.carved(wx, wz, y)
    }

    /// Highest exposed floor block above the lava sea in a column (see [`Self::solid_at`]).
    fn top_solid(&self, wx: i32, wz: i32) -> Option<i32> {
        let floor_h = self.floor_h(wx, wz);
        let ceil_h = self.ceil_h(wx, wz);
        let top = ((floor_h + 50.0) as i32).clamp(33, FLOOR_TOP_MAX);
        for y in (33..=top).rev() {
            if self.solid_at(wx, wz, y, floor_h, ceil_h)
                && !self.solid_at(wx, wz, y + 1, floor_h, ceil_h)
                && !self.ceil_solid(wx, wz, y, ceil_h)
            {
                return Some(y);
            }
        }
        None
    }

    /// Lowest exposed ceiling block in a column.
    fn ceiling_bottom(&self, wx: i32, wz: i32) -> Option<i32> {
        let floor_h = self.floor_h(wx, wz);
        let ceil_h = self.ceil_h(wx, wz);
        let low = ((ceil_h - 66.0) as i32).clamp(38, 122);
        for y in low..=122 {
            if self.solid_at(wx, wz, y, floor_h, ceil_h)
                && !self.solid_at(wx, wz, y - 1, floor_h, ceil_h)
                && self.solid_at(wx, wz, y + 1, floor_h, ceil_h)
                && !self.floor_solid(wx, wz, y, floor_h)
            {
                return Some(y);
            }
        }
        None
    }

    /// Highest exposed floor surface (above the lava sea) of a column, if any. Used by
    /// nether structure placement to sit fortresses and bastions on the local terrain.
    pub fn surface_height(&self, wx: i32, wz: i32) -> Option<i32> {
        self.top_solid(wx, wz)
    }

    pub fn generate(&self, info: &DimensionInfo, pos: ChunkPos) -> Chunk {
        let mut chunk = Chunk::new(pos, info);
        let (ox, oz) = pos.block_origin();

        let bedrock = data::default_state("bedrock").unwrap_or(1);
        let netherrack = data::default_state("netherrack").unwrap_or(6997);
        let lava = data::with_state_property(data::default_state("lava").unwrap_or(102), "level", "0")
            .unwrap_or(102);
        let soul_sand = data::default_state("soul_sand").unwrap_or(6998);
        let soul_soil = data::default_state("soul_soil").unwrap_or(6999);
        let basalt = data::default_state("basalt").unwrap_or(7001);
        let smooth_basalt = data::default_state("smooth_basalt").unwrap_or(7002);
        let blackstone = data::default_state("blackstone").unwrap_or(21831);
        let gravel = data::default_state("gravel").unwrap_or(124);
        let magma = data::default_state("magma_block").unwrap_or(14845);
        let bone_block = data::default_state("bone_block").unwrap_or(7003);
        let crimson_nylium = data::default_state("crimson_nylium").unwrap_or(20974);
        let warped_nylium = data::default_state("warped_nylium").unwrap_or(20957);
        let crimson_roots = data::default_state("crimson_roots").unwrap_or(21031);
        let warped_roots = data::default_state("warped_roots").unwrap_or(20960);
        let crimson_fungus = data::default_state("crimson_fungus").unwrap_or(20975);
        let warped_fungus = data::default_state("warped_fungus").unwrap_or(20958);
        let nether_sprouts = data::default_state("nether_sprouts").unwrap_or(20961);
        let soul_fire = data::default_state("soul_fire").unwrap_or(3887);
        let fire = data::default_state("fire").unwrap_or(3406);
        let quartz_ore = data::default_state("nether_quartz_ore").unwrap_or(11312);
        let gold_ore = data::default_state("nether_gold_ore").unwrap_or(135);
        let debris = data::default_state("ancient_debris").unwrap_or(21819);

        // 1. Terrain columns: base density, bedrock floor/roof, lava sea, biome surface
        //    blocks, ores and one-block plants.
        for lx in 0..16 {
            for lz in 0..16 {
                let wx = ox + lx;
                let wz = oz + lz;
                let floor_h = self.floor_h(wx, wz);
                let ceil_h = self.ceil_h(wx, wz);
                let biome = self.biome_at(wx, wz);
                let mut col = [0u16; 128];
                for y in 0..=ROOF_Y {
                    if self.solid_at(wx, wz, y, floor_h, ceil_h) {
                        col[y as usize] = netherrack;
                    }
                }
                // Jagged bedrock floor (y=0 always bedrock) and sealed bedrock roof.
                for y in 0..=4 {
                    let h = hash3(wx, y, wz, self.seed ^ 0x0bed);
                    if y == 0 || h % 100 < (85 - (y - 1) * 20) as u64 {
                        col[y as usize] = bedrock;
                    }
                }
                for y in 123..=ROOF_Y {
                    let h = hash3(wx, y, wz, self.seed ^ 0x0b0f);
                    let chance = 85 - (126 - y).max(0) * 20;
                    if y == ROOF_Y || h % 100 < chance.max(0) as u64 {
                        col[y as usize] = bedrock;
                    } else if col[y as usize] == 0 {
                        col[y as usize] = netherrack;
                    }
                }
                // Lava sea: every open cell at or below y=31 is a lava source.
                for y in 0..=LAVA_LEVEL {
                    if col[y as usize] == 0 {
                        col[y as usize] = lava;
                    }
                }

                // Biome surface decoration on the exposed floor above the lava sea.
                let scan_top = ((floor_h + 50.0) as i32).clamp(33, FLOOR_TOP_MAX);
                let mut surface = None;
                for y in (33..=scan_top).rev() {
                    if col[y as usize] == netherrack
                        && col[(y + 1) as usize] == 0
                        && !self.ceil_solid(wx, wz, y, ceil_h)
                    {
                        surface = Some(y);
                        break;
                    }
                }
                if let Some(sy) = surface {
                    let top = sy as usize;
                    let h = hash3(wx, sy, wz, self.seed ^ 0x0face);
                    match biome {
                        NetherBiome::CrimsonForest => {
                            if h % 100 < 85 {
                                col[top] = crimson_nylium;
                            }
                        }
                        NetherBiome::WarpedForest => {
                            if h % 100 < 85 {
                                col[top] = warped_nylium;
                            }
                        }
                        NetherBiome::SoulSandValley => {
                            col[top] = if h % 100 < 58 { soul_sand } else { soul_soil };
                            // Deep soul sand / soul soil pockets under the surface.
                            let depth = 1 + (h >> 8) % 3;
                            for d in 1..=depth {
                                let y = sy - d as i32;
                                if y < 33 || col[y as usize] != netherrack {
                                    break;
                                }
                                let dh = hash3(wx, y, wz, self.seed ^ 0x5011);
                                if dh % 100 < 78 - d * 18 {
                                    col[y as usize] = if dh % 100 < 55 { soul_sand } else { soul_soil };
                                }
                            }
                        }
                        NetherBiome::BasaltDeltas => {
                            let depth = 3 + (h % 3) as usize;
                            for d in 0..depth {
                                let y = sy - d as i32;
                                if y < 33 || col[y as usize] != netherrack {
                                    continue;
                                }
                                let dh = hash3(wx, y, wz, self.seed ^ 0xba5a) % 100;
                                col[y as usize] = if dh < 14 {
                                    smooth_basalt
                                } else if dh < 38 {
                                    blackstone
                                } else {
                                    basalt
                                };
                            }
                            if (sy <= 37 && h % 100 < 16) || (sy > 37 && h % 100 < 4) {
                                col[top] = magma;
                            }
                        }
                        NetherBiome::NetherWastes => {
                            let patch = self.patch.fbm2(
                                f64::from(wx) / 18.0,
                                f64::from(wz) / 18.0,
                                2,
                                2.0,
                                0.5,
                            );
                            if patch > 0.34 {
                                col[top] = gravel;
                                if sy >= 34 && col[top - 1] == netherrack && h % 100 < 45 {
                                    col[top - 1] = gravel;
                                }
                            } else if patch < -0.34 {
                                col[top] = if h % 100 < 60 { soul_sand } else { soul_soil };
                            } else if sy <= 36 && h % 100 < 14 {
                                col[top] = magma;
                            }
                        }
                    }
                    let top_block = col[top];
                    let above = (sy + 1) as usize;
                    if above < 127 && col[above] == 0 {
                        let hp = hash3(wx, sy + 1, wz, self.seed ^ 0x71a4);
                        match biome {
                            NetherBiome::CrimsonForest
                                if matches!(top_block, t if t == crimson_nylium || t == netherrack) =>
                            {
                                let r = hp % 100;
                                if r < 13 {
                                    col[above] = crimson_roots;
                                } else if r < 22 {
                                    col[above] = crimson_fungus;
                                }
                            }
                            NetherBiome::WarpedForest
                                if matches!(top_block, t if t == warped_nylium || t == netherrack) =>
                            {
                                let r = hp % 100;
                                if r < 13 {
                                    col[above] = warped_roots;
                                } else if r < 22 {
                                    col[above] = warped_fungus;
                                }
                            }
                            NetherBiome::SoulSandValley
                                if matches!(top_block, t if t == soul_sand || t == soul_soil) =>
                            {
                                let r = hp % 100;
                                if r < 26 {
                                    col[above] = soul_fire;
                                } else if r < 38 {
                                    col[above] = nether_sprouts;
                                }
                            }
                            NetherBiome::NetherWastes if top_block == netherrack => {
                                if hp % 100 < 8 {
                                    col[above] = fire;
                                }
                            }
                            _ => {}
                        }
                    }
                }

                // Ores inside netherrack.
                let hq = hash3(wx, 1, wz, self.seed ^ 0x0be1);
                if hq % 100 < 18 {
                    let y = 5 + ((hq >> 8) % 105) as usize;
                    if col[y] == netherrack {
                        col[y] = quartz_ore;
                    }
                }
                if hq % 100 >= 18 && hq % 100 < 26 {
                    let y = 5 + ((hq >> 16) % 100) as usize;
                    if col[y] == netherrack {
                        col[y] = gold_ore;
                    }
                }
                if hq % 1000 < 7 {
                    // Ancient debris: mostly around y=8..23, occasionally anywhere up to 119.
                    let y = if hq % 4 != 0 {
                        8 + ((hq >> 24) % 16) as usize
                    } else {
                        8 + ((hq >> 24) % 112) as usize
                    };
                    if col[y] == netherrack {
                        col[y] = debris;
                    }
                }

                for y in 0..=ROOF_Y {
                    if col[y as usize] != 0 {
                        chunk.set_block(info, wx, y, wz, col[y as usize]);
                    }
                }
            }
        }

        // 2. Biome palette per 4x4x4 cell.
        for (sec_index, sec) in chunk.sections.iter_mut().enumerate() {
            let _base_y = info.min_y + (sec_index as i32) * 16;
            for ly4 in 0..4usize {
                for lz4 in 0..4usize {
                    for lx4 in 0..4usize {
                        let wx = ox + (lx4 * 4 + 2) as i32;
                        let wz = oz + (lz4 * 4 + 2) as i32;
                        let cell = (ly4 << 4) | (lz4 << 2) | lx4;
                        sec.biomes[cell] = self.biome_at(wx, wz).registry_id();
                    }
                }
            }
        }

        // 3. Cross-chunk anchored decorations (glowstone clusters, shroomlight clusters,
        //    huge fungi with vines, twisting/weeping vines, basalt columns, bone fossils).
        //    Anchors are evaluated in an extended area so features that straddle a chunk
        //    border appear in both chunks, each writing only cells that belong to its chunk.
        let crimson_stem = data::default_state("crimson_stem").unwrap_or(20963);
        let warped_stem = data::default_state("warped_stem").unwrap_or(20946);
        let crimson_wart = data::default_state("nether_wart_block").unwrap_or(14846);
        let warped_wart = data::default_state("warped_wart_block").unwrap_or(20959);
        let shroomlight = data::default_state("shroomlight").unwrap_or(20976);
        let weeping_vines = data::default_state("weeping_vines").unwrap_or(20977);
        let weeping_plant = data::default_state("weeping_vines_plant").unwrap_or(21003);
        let twisting_vines = data::default_state("twisting_vines").unwrap_or(21004);
        let twisting_plant = data::default_state("twisting_vines_plant").unwrap_or(21030);
        let glowstone = data::default_state("glowstone").unwrap_or(7016);

        let mut put = |wx: i32, y: i32, wz: i32, state: u16, only_air: bool| {
            if wx < ox || wx >= ox + 16 || wz < oz || wz >= oz + 16 || y < 0 || y > ROOF_Y {
                return;
            }
            let cur = chunk.get_block(info, wx, y, wz);
            if only_air && cur != 0 {
                return;
            }
            chunk.set_block(info, wx, y, wz, state);
        };

        // Glowstone clusters hanging from the ceiling.
        {
            const GRID: i32 = 8;
            let gx0 = (ox - 6).div_euclid(GRID);
            let gx1 = (ox + 21).div_euclid(GRID);
            let gz0 = (oz - 6).div_euclid(GRID);
            let gz1 = (oz + 21).div_euclid(GRID);
            for gx in gx0..=gx1 {
                for gz in gz0..=gz1 {
                    let h = hash3(gx, 7, gz, self.seed ^ 0x6100);
                    if h % 100 >= 55 {
                        continue;
                    }
                    let ax = gx * GRID + 2 + ((h >> 8) % 4) as i32;
                    let az = gz * GRID + 2 + ((h >> 16) % 4) as i32;
                    let Some(cy) = self.ceiling_bottom(ax, az) else {
                        continue;
                    };
                    if cy < 56 {
                        continue;
                    }
                    let hang = 1 + ((h >> 24) % 4) as i32;
                    for dy in 0..hang {
                        put(ax, cy - 1 - dy, az, glowstone, true);
                    }
                    for &(dx, dz) in &[(-1, 0), (1, 0), (0, -1), (0, 1)] {
                        if (hash2(ax + dx, az + dz, h as i64 ^ 0x51) & 3) == 0 {
                            put(ax + dx, cy - 1, az + dz, glowstone, true);
                        }
                    }
                }
            }
        }

        // Shroomlight clusters hanging from ceilings in crimson and warped forests.
        {
            const GRID: i32 = 10;
            let gx0 = (ox - 6).div_euclid(GRID);
            let gx1 = (ox + 21).div_euclid(GRID);
            let gz0 = (oz - 6).div_euclid(GRID);
            let gz1 = (oz + 21).div_euclid(GRID);
            for gx in gx0..=gx1 {
                for gz in gz0..=gz1 {
                    let h = hash3(gx, 17, gz, self.seed ^ 0x5b00);
                    if h % 100 >= 26 {
                        continue;
                    }
                    let ax = gx * GRID + 2 + ((h >> 8) % 5) as i32;
                    let az = gz * GRID + 2 + ((h >> 16) % 5) as i32;
                    if !self.biome_at(ax, az).is_forest() {
                        continue;
                    }
                    let Some(cy) = self.ceiling_bottom(ax, az) else {
                        continue;
                    };
                    if cy < 60 {
                        continue;
                    }
                    put(ax, cy - 1, az, shroomlight, true);
                    if (h >> 24) & 1 == 0 {
                        put(ax, cy - 2, az, shroomlight, true);
                    }
                    for &(dx, dz) in &[(-1, 0), (1, 0), (0, -1), (0, 1)] {
                        if (hash2(ax + dx, az + dz, h as i64 ^ 0x53) & 1) == 0 {
                            put(ax + dx, cy - 1, az + dz, shroomlight, true);
                        }
                    }
                }
            }
        }

        // Huge crimson / warped fungi with wart-block canopies, shroomlights and vines.
        {
            const GRID: i32 = 5;
            let gx0 = (ox - 5).div_euclid(GRID);
            let gx1 = (ox + 20).div_euclid(GRID);
            let gz0 = (oz - 5).div_euclid(GRID);
            let gz1 = (oz + 20).div_euclid(GRID);
            for gx in gx0..=gx1 {
                for gz in gz0..=gz1 {
                    let h = hash3(gx, 9, gz, self.seed ^ 0xf00d);
                    if h % 100 >= 78 {
                        continue;
                    }
                    let ax = gx * GRID + 1 + ((h >> 8) % 3) as i32;
                    let az = gz * GRID + 1 + ((h >> 16) % 3) as i32;
                    let biome = self.biome_at(ax, az);
                    if !biome.is_forest() {
                        continue;
                    }
                    let Some(sy) = self.top_solid(ax, az) else {
                        continue;
                    };
                    if sy < 33 || sy > 104 {
                        continue;
                    }
                    let crimson = biome == NetherBiome::CrimsonForest;
                    let stem = if crimson { crimson_stem } else { warped_stem };
                    let wart = if crimson { crimson_wart } else { warped_wart };
                    let nylium = if crimson { crimson_nylium } else { warped_nylium };
                    let trunk = if crimson {
                        4 + ((h >> 24) % 5) as i32
                    } else {
                        5 + ((h >> 24) % 6) as i32
                    };
                    let top_y = sy + trunk;
                    if top_y + 3 > 118 {
                        continue;
                    }
                    let put_base = |put: &mut dyn FnMut(i32, i32, i32, u16, bool), wx: i32, y: i32, wz: i32, state: u16, only_air: bool| {
                        put(wx, y, wz, state, only_air)
                    };
                    // Nylium under the trunk and the stem itself.
                    put_base(&mut put, ax, sy, az, nylium, false);
                    for y in (sy + 1)..=top_y {
                        put_base(&mut put, ax, y, az, stem, true);
                    }
                    // Wart-block canopy: wide cap, narrower middle and top knob.
                    for dz in -2i32..=2 {
                        for dx in -2i32..=2 {
                            let d2 = dx * dx + dz * dz;
                            if d2 <= 5 {
                                put_base(&mut put, ax + dx, top_y, az + dz, wart, true);
                            }
                            if d2 <= 2 {
                                put_base(&mut put, ax + dx, top_y + 1, az + dz, wart, true);
                            }
                        }
                    }
                    for &(dx, dz) in &[(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)] {
                        put_base(&mut put, ax + dx, top_y + 2, az + dz, wart, true);
                    }
                    // Shroomlights embedded in the cap rim.
                    let dir_x = if (h >> 30) & 1 == 0 { 2 } else { -2 };
                    let dir_z = if (h >> 31) & 1 == 0 { 0 } else { 1 };
                    put_base(&mut put, ax + dir_x, top_y, az + dir_z, shroomlight, true);
                    put_base(&mut put, ax, top_y + 1, az + dir_z * 2, shroomlight, true);
                    if crimson {
                        // Weeping vines hang from the canopy rim.
                        for &(dx, dz) in &[(-2, 0), (2, 0), (0, -2), (0, 2), (-1, -1), (1, 1)] {
                            let vh = hash2(ax + dx, az + dz, self.seed ^ 0x77e0);
                            if vh % 100 >= 58 {
                                continue;
                            }
                            let len = 1 + ((vh >> 8) % 4) as i32;
                            let start = top_y - 1;
                            for i in 0..len {
                                let y = start - i;
                                if y <= sy + 1 {
                                    break;
                                }
                                let state = if i + 1 == len { weeping_vines } else { weeping_plant };
                                put_base(&mut put, ax + dx, y, az + dz, state, true);
                            }
                        }
                    } else {
                        // Twisting vines climb from the ground around warped fungi.
                        for &(dx, dz) in &[(3, 0), (-3, 1), (1, -3)] {
                            let vx = ax + dx;
                            let vz = az + dz;
                            let vh = hash2(vx, vz, self.seed ^ 0x7715);
                            if vh % 100 >= 55 {
                                continue;
                            }
                            let Some(vy) = self.top_solid(vx, vz) else {
                                continue;
                            };
                            if vy < 33 || vy > 104 {
                                continue;
                            }
                            let len = 2 + ((vh >> 8) % 4) as i32;
                            let base_put = &mut put;
                            base_put(vx, vy, vz, nylium, false);
                            for i in 1..=len {
                                let state = if i == len { twisting_vines } else { twisting_plant };
                                base_put(vx, vy + i, vz, state, true);
                            }
                        }
                    }
                }
            }
        }

        // Standalone twisting vines climbing from warped forest floors.
        {
            const GRID: i32 = 5;
            let gx0 = (ox - 3).div_euclid(GRID);
            let gx1 = (ox + 19).div_euclid(GRID);
            let gz0 = (oz - 3).div_euclid(GRID);
            let gz1 = (oz + 19).div_euclid(GRID);
            for gx in gx0..=gx1 {
                for gz in gz0..=gz1 {
                    let h = hash3(gx, 21, gz, self.seed ^ 0x7716);
                    if h % 100 >= 44 {
                        continue;
                    }
                    let ax = gx * GRID + 1 + ((h >> 8) % 3) as i32;
                    let az = gz * GRID + 1 + ((h >> 16) % 3) as i32;
                    if self.biome_at(ax, az) != NetherBiome::WarpedForest {
                        continue;
                    }
                    let Some(sy) = self.top_solid(ax, az) else {
                        continue;
                    };
                    if sy < 33 || sy > 100 {
                        continue;
                    }
                    let len = 2 + ((h >> 24) % 4) as i32;
                    put(ax, sy + 1, az, twisting_plant, true);
                    for i in 2..=len {
                        let state = if i == len { twisting_vines } else { twisting_plant };
                        put(ax, sy + i, az, state, true);
                    }
                }
            }
        }

        // Weeping vines hanging from ceilings in crimson forests.
        {
            const GRID: i32 = 6;
            let gx0 = (ox - 4).div_euclid(GRID);
            let gx1 = (ox + 20).div_euclid(GRID);
            let gz0 = (oz - 4).div_euclid(GRID);
            let gz1 = (oz + 20).div_euclid(GRID);
            for gx in gx0..=gx1 {
                for gz in gz0..=gz1 {
                    let h = hash3(gx, 23, gz, self.seed ^ 0x77e1);
                    if h % 100 >= 45 {
                        continue;
                    }
                    let ax = gx * GRID + 1 + ((h >> 8) % 4) as i32;
                    let az = gz * GRID + 1 + ((h >> 16) % 4) as i32;
                    if self.biome_at(ax, az) != NetherBiome::CrimsonForest {
                        continue;
                    }
                    let Some(cy) = self.ceiling_bottom(ax, az) else {
                        continue;
                    };
                    if cy < 58 {
                        continue;
                    }
                    let len = 2 + ((h >> 24) % 5) as i32;
                    for i in 0..len {
                        let state = if i + 1 == len { weeping_vines } else { weeping_plant };
                        put(ax, cy - 1 - i, az, state, true);
                    }
                }
            }
        }

        // Basalt pillars in soul sand valleys and chunky basalt columns in basalt deltas.
        {
            const GRID: i32 = 7;
            let gx0 = (ox - 4).div_euclid(GRID);
            let gx1 = (ox + 20).div_euclid(GRID);
            let gz0 = (oz - 4).div_euclid(GRID);
            let gz1 = (oz + 20).div_euclid(GRID);
            for gx in gx0..=gx1 {
                for gz in gz0..=gz1 {
                    let h = hash3(gx, 11, gz, self.seed ^ 0xba5e);
                    if h % 100 >= 62 {
                        continue;
                    }
                    let ax = gx * GRID + 1 + ((h >> 8) % 5) as i32;
                    let az = gz * GRID + 1 + ((h >> 16) % 5) as i32;
                    let (size, height) = match self.biome_at(ax, az) {
                        NetherBiome::BasaltDeltas => {
                            (1 + ((h >> 26) % 2) as i32, 4 + ((h >> 24) % 8) as i32)
                        }
                        NetherBiome::SoulSandValley => (1, 3 + ((h >> 24) % 6) as i32),
                        _ => continue,
                    };
                    for dz in 0..size {
                        for dx in 0..size {
                            let cx = ax + dx;
                            let cz = az + dz;
                            let Some(sy) = self.top_solid(cx, cz) else {
                                continue;
                            };
                            if sy < 33 || sy > 96 {
                                continue;
                            }
                            let ch = hash3(cx, 11, cz, self.seed ^ 0xba5f);
                            put(cx, sy, cz, blackstone, false);
                            for i in 1..=height {
                                let state = if i == height {
                                    if ch % 4 == 0 {
                                        smooth_basalt
                                    } else if ch % 3 == 0 {
                                        blackstone
                                    } else {
                                        basalt
                                    }
                                } else {
                                    basalt
                                };
                                put(cx, sy + i, cz, state, true);
                            }
                        }
                    }
                }
            }
        }

        // Bone fossils (spines with ribs) on soul sand valley floors.
        {
            const GRID: i32 = 13;
            let gx0 = (ox - 8).div_euclid(GRID);
            let gx1 = (ox + 24).div_euclid(GRID);
            let gz0 = (oz - 8).div_euclid(GRID);
            let gz1 = (oz + 24).div_euclid(GRID);
            for gx in gx0..=gx1 {
                for gz in gz0..=gz1 {
                    let h = hash3(gx, 27, gz, self.seed ^ 0xb0e5);
                    if h % 100 >= 22 {
                        continue;
                    }
                    let ax = gx * GRID + 2 + ((h >> 8) % 8) as i32;
                    let az = gz * GRID + 2 + ((h >> 16) % 8) as i32;
                    if self.biome_at(ax, az) != NetherBiome::SoulSandValley {
                        continue;
                    }
                    let Some(by) = self.top_solid(ax, az) else {
                        continue;
                    };
                    if by < 33 || by > 86 {
                        continue;
                    }
                    // Spine along +x with rib pairs at two positions.
                    for i in 0..6 {
                        if let Some(sy) = self.top_solid(ax + i, az) {
                            if (33..=90).contains(&sy) {
                                put(ax + i, sy + 1, az, bone_block, true);
                                if i == 1 || i == 4 {
                                    for dz in [-1i32, 1] {
                                        if let Some(ry) = self.top_solid(ax + i, az + dz) {
                                            if (33..=90).contains(&ry) {
                                                for k in 1..=3 {
                                                    put(ax + i, ry + k, az + dz, bone_block, true);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        chunk.dirty = false;
        chunk
    }
}
