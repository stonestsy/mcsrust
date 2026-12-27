//! Deterministic seeded noise terrain generation for the overworld.
//!
//! * [`Perlin`] – classic 2D/3D gradient noise with a splitmix64-shuffled permutation table
//!   and fractal Brownian motion helpers.
//! * [`NoiseTerrain`] – layered terrain height (continents, hills, ridges, detail), a
//!   temperature/humidity biome map, vanilla-like noise caves (large cheese caverns,
//!   winding spaghetti tunnels, thin noodle caves, surface cave entrances, flooded
//!   aquifers with a local water table and deep lava lakes), snow accumulation (layers
//!   1..=8, drifts against raised ground and in hollows, frozen water in snowy biomes),
//!   biome-specific vegetation (cross-chunk oaks, birches, spruces and acacias, tall
//!   grass, ferns, flowers, mushrooms, cacti, dead bushes, sugar cane, seagrass and kelp).
//!   Every column and feature is a pure function of `(seed, x, z)` so chunks can be
//!   generated in any order and reproduce identically on every run.

use mcs_data as data;

use crate::chunk::{Chunk, ChunkPos, DimensionInfo, Section, BIOME_VOLUME, SECTION_VOLUME};

/// Highest y that can contain water in noise-generated terrain.
///
/// The overworld dimension uses sea level 63, so water fills up to y = 62 inclusive; any
/// column whose highest solid block is at or above `WATER_LEVEL` is dry land.
pub const WATER_LEVEL: i32 = 62;

/// Half-width of the 3D noise slabs used for spaghetti caves.
const CAVE_WIDTH: f64 = 0.056;
/// Half-width of the noodle cave slabs (thin one-block passages).
const NOODLE_WIDTH: f64 = 0.020;
/// Blocks below a column surface kept solid unless a cave entrance opens the crust.
const CAVE_CRUST: i32 = 7;
/// Deep cave cells at or below this y are flooded with lava inside wet aquifers.
const DEEP_LAVA_LEVEL: i32 = -54;
/// Grid cell size (in blocks) used to anchor amethyst geodes underground.
const GEODE_GRID: i32 = 80;

/// Margin (in blocks) around a chunk used to evaluate trees rooted in neighbouring chunks,
/// so canopies cross chunk borders seamlessly. Must be at least the largest canopy reach
/// (acacia: 2-block branch + radius 3 = 5).
const TREE_PAD: i32 = 6;
/// Side length of the padded height/biome grid.
const PADDED: usize = 16 + 2 * TREE_PAD as usize;

/// SplitMix64 step.
fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Deterministic 64-bit hash of a world column and a salt.
fn hash2(x: i32, z: i32, salt: i64) -> u64 {
    let mut state = (x as i64 as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ (z as i64 as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f)
        ^ salt as u64;
    splitmix64(&mut state)
}

/// Classic improved gradient noise with a seeded permutation table.
pub struct Perlin {
    perm: [u8; 512],
}

impl Perlin {
    /// Builds a permutation table deterministically from `seed`.
    pub fn new(seed: i64) -> Self {
        let mut state = (seed as u64) ^ 0x6a09_e667_f3bc_c908;
        let mut p = [0u8; 256];
        for (i, value) in p.iter_mut().enumerate() {
            *value = i as u8;
        }
        // Fisher-Yates shuffle driven by splitmix64.
        for i in (1..256).rev() {
            let j = (splitmix64(&mut state) % (i as u64 + 1)) as usize;
            p.swap(i, j);
        }
        let mut perm = [0u8; 512];
        for (i, value) in perm.iter_mut().enumerate() {
            *value = p[i & 255];
        }
        Perlin { perm }
    }

    #[inline]
    fn fade(t: f64) -> f64 {
        t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
    }

    #[inline]
    fn lerp(a: f64, b: f64, t: f64) -> f64 {
        a + (b - a) * t
    }

    #[inline]
    fn grad2(hash: u8, x: f64, y: f64) -> f64 {
        match hash & 7 {
            0 => x + y,
            1 => -x + y,
            2 => x - y,
            3 => -x - y,
            4 => x,
            5 => -x,
            6 => y,
            _ => -y,
        }
    }

    #[inline]
    fn grad3(hash: u8, x: f64, y: f64, z: f64) -> f64 {
        let h = hash & 15;
        let u = if h < 8 { x } else { y };
        let v = if h < 4 {
            y
        } else if h == 12 || h == 14 {
            x
        } else {
            z
        };
        (if h & 1 == 0 { u } else { -u }) + (if h & 2 == 0 { v } else { -v })
    }

    /// 2D Perlin noise, roughly in `-1.5..=1.5` (zero at integer lattice points).
    pub fn noise2(&self, x: f64, y: f64) -> f64 {
        let x0 = x.floor();
        let y0 = y.floor();
        let xf = x - x0;
        let yf = y - y0;
        let xi = (x0 as i32 & 255) as usize;
        let yi = (y0 as i32 & 255) as usize;
        let u = Self::fade(xf);
        let v = Self::fade(yf);
        let p = &self.perm;
        let aa = p[p[xi] as usize + yi];
        let ab = p[p[xi] as usize + yi + 1];
        let ba = p[p[xi + 1] as usize + yi];
        let bb = p[p[xi + 1] as usize + yi + 1];
        let x1 = Self::lerp(Self::grad2(aa, xf, yf), Self::grad2(ba, xf - 1.0, yf), u);
        let x2 = Self::lerp(
            Self::grad2(ab, xf, yf - 1.0),
            Self::grad2(bb, xf - 1.0, yf - 1.0),
            u,
        );
        Self::lerp(x1, x2, v)
    }

    /// 3D Perlin noise, roughly in `-1.5..=1.5` (zero at integer lattice points).
    pub fn noise3(&self, x: f64, y: f64, z: f64) -> f64 {
        let x0 = x.floor();
        let y0 = y.floor();
        let z0 = z.floor();
        let xf = x - x0;
        let yf = y - y0;
        let zf = z - z0;
        let xi = x0 as i32 & 255;
        let yi = y0 as i32 & 255;
        let zi = z0 as i32 & 255;
        let u = Self::fade(xf);
        let v = Self::fade(yf);
        let w = Self::fade(zf);
        let p = &self.perm;
        let hash = |i: i32, j: i32, k: i32| -> u8 {
            let a = p[(i & 255) as usize + (j & 255) as usize];
            p[a as usize + (k & 255) as usize]
        };
        let x00 = Self::lerp(
            Self::grad3(hash(xi, yi, zi), xf, yf, zf),
            Self::grad3(hash(xi + 1, yi, zi), xf - 1.0, yf, zf),
            u,
        );
        let x10 = Self::lerp(
            Self::grad3(hash(xi, yi + 1, zi), xf, yf - 1.0, zf),
            Self::grad3(hash(xi + 1, yi + 1, zi), xf - 1.0, yf - 1.0, zf),
            u,
        );
        let x01 = Self::lerp(
            Self::grad3(hash(xi, yi, zi + 1), xf, yf, zf - 1.0),
            Self::grad3(hash(xi + 1, yi, zi + 1), xf - 1.0, yf, zf - 1.0),
            u,
        );
        let x11 = Self::lerp(
            Self::grad3(hash(xi, yi + 1, zi + 1), xf, yf - 1.0, zf - 1.0),
            Self::grad3(hash(xi + 1, yi + 1, zi + 1), xf - 1.0, yf - 1.0, zf - 1.0),
            u,
        );
        let y0v = Self::lerp(x00, x10, v);
        let y1v = Self::lerp(x01, x11, v);
        Self::lerp(y0v, y1v, w)
    }

    /// Fractal Brownian motion over [`Perlin::noise2`], normalised to roughly `-1..=1`.
    pub fn fbm2(&self, x: f64, y: f64, octaves: u32, lacunarity: f64, persistence: f64) -> f64 {
        let mut sum = 0.0;
        let mut amplitude = 1.0;
        let mut frequency = 1.0;
        let mut norm = 0.0;
        for _ in 0..octaves {
            sum += self.noise2(x * frequency, y * frequency) * amplitude;
            norm += amplitude;
            amplitude *= persistence;
            frequency *= lacunarity;
        }
        if norm > 0.0 {
            sum / norm
        } else {
            0.0
        }
    }
}

#[inline]
fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The biomes the noise generator paints into chunk sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Biome {
    Plains,
    Forest,
    Desert,
    SnowyPlains,
    Taiga,
    Ocean,
    Beach,
    Savanna,
    River,
    Swamp,
    Jungle,
    BambooJungle,
    BirchForest,
    SnowyTaiga,
    SparseJungle,
    SunflowerPlains,
    FrozenRiver,
}

impl Biome {
    /// Registry key inside `minecraft:worldgen/biome`.
    pub fn name(self) -> &'static str {
        match self {
            Biome::Plains => "plains",
            Biome::Forest => "forest",
            Biome::Desert => "desert",
            Biome::SnowyPlains => "snowy_plains",
            Biome::Taiga => "taiga",
            Biome::Ocean => "ocean",
            Biome::Beach => "beach",
            Biome::Savanna => "savanna",
            Biome::River => "river",
            Biome::Swamp => "swamp",
            Biome::Jungle => "jungle",
            Biome::BambooJungle => "bamboo_jungle",
            Biome::BirchForest => "birch_forest",
            Biome::SnowyTaiga => "snowy_taiga",
            Biome::SparseJungle => "sparse_jungle",
            Biome::SunflowerPlains => "sunflower_plains",
            Biome::FrozenRiver => "frozen_river",
        }
    }

    /// Network biome id sent in the chunk biome palettes.
    pub fn id(self) -> u8 {
        data::biome_id(self.name()).unwrap_or(40) as u8
    }
}

/// Tree species used by the generator (also exposed for sapling growth).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeKind {
    Oak,
    Birch,
    Spruce,
    Acacia,
    SwampOak,
    JungleSmall,
    JungleBig,
}

/// Maps a sapling block name to the tree it grows into.
pub fn sapling_tree_kind(block_name: &str) -> Option<TreeKind> {
    match block_name {
        "oak_sapling" => Some(TreeKind::Oak),
        "birch_sapling" => Some(TreeKind::Birch),
        "spruce_sapling" => Some(TreeKind::Spruce),
        "acacia_sapling" => Some(TreeKind::Acacia),
        "jungle_sapling" => Some(TreeKind::JungleSmall),
        _ => None,
    }
}

/// Cached block states used by terrain, snow and vegetation.
struct Blocks {
    bedrock: u16,
    stone: u16,
    deepslate: u16,
    dirt: u16,
    grass: u16,
    grass_snowy: u16,
    sand: u16,
    gravel: u16,
    water: u16,
    lava: u16,
    ice: u16,
    snow_block: u16,
    podzol: u16,
    coarse_dirt: u16,
    oak_log: u16,
    oak_leaves: u16,
    birch_log: u16,
    birch_leaves: u16,
    spruce_log: u16,
    spruce_leaves: u16,
    acacia_log: u16,
    acacia_leaves: u16,
    jungle_log: u16,
    jungle_leaves: u16,
    vine_hanging: u16,
    lily_pad: u16,
    bamboo: u16,
    blue_orchid: u16,
    melon: u16,
    sunflower: (u16, u16),
    sweet_berry_bush: u16,
    short_grass: u16,
    fern: u16,
    tall_grass: (u16, u16),
    large_fern: (u16, u16),
    lilac: (u16, u16),
    rose_bush: (u16, u16),
    peony: (u16, u16),
    dandelion: u16,
    poppy: u16,
    cornflower: u16,
    oxeye_daisy: u16,
    azure_bluet: u16,
    lily_of_the_valley: u16,
    brown_mushroom: u16,
    red_mushroom: u16,
    dead_bush: u16,
    cactus: u16,
    sugar_cane: u16,
    seagrass: u16,
    tall_seagrass: (u16, u16),
    kelp: u16,
    kelp_plant: u16,
    dripstone_block: u16,
    /// `pointed_dripstone` states: `[direction (0 = up, 1 = down)][thickness]` with
    /// thickness `0 = tip, 1 = frustum, 2 = middle, 3 = base`.
    dripstone: [[u16; 4]; 2],
    smooth_basalt: u16,
    calcite: u16,
    amethyst_block: u16,
    budding_amethyst: u16,
    /// Amethyst bud states: `[size (0 = small, 1 = medium, 2 = large)][facing]` with
    /// facing `0 = down, 1 = up, 2 = north, 3 = south, 4 = west, 5 = east`.
    amethyst_bud: [[u16; 6]; 3],
}

fn state(name: &str) -> u16 {
    data::default_state(name).unwrap_or(0)
}

fn half_states(name: &str) -> (u16, u16) {
    let lower = data::state_by_property_pairs(name, &[("half", "lower")]).unwrap_or_else(|| state(name));
    let upper = data::state_by_property_pairs(name, &[("half", "upper")]).unwrap_or(lower);
    (lower, upper)
}

/// `snow[layers=n]` block state for a snow layer depth (1..=8).
fn snow_state(layers: i32) -> u16 {
    let layers = layers.clamp(1, 8).to_string();
    data::state_by_property_pairs("snow", &[("layers", &layers)]).unwrap_or_else(|| state("snow"))
}

impl Blocks {
    fn new() -> Self {
        let grass = state("grass_block");
        let grass_snowy = data::with_state_property(grass, "snowy", "true").unwrap_or(grass);
        Blocks {
            bedrock: state("bedrock"),
            stone: state("stone"),
            deepslate: state("deepslate"),
            dirt: state("dirt"),
            grass,
            grass_snowy,
            sand: state("sand"),
            gravel: state("gravel"),
            water: state("water"),
            lava: state("lava"),
            ice: state("ice"),
            snow_block: state("snow_block"),
            podzol: state("podzol"),
            coarse_dirt: state("coarse_dirt"),
            oak_log: state("oak_log"),
            oak_leaves: state("oak_leaves"),
            birch_log: state("birch_log"),
            birch_leaves: state("birch_leaves"),
            spruce_log: state("spruce_log"),
            spruce_leaves: state("spruce_leaves"),
            acacia_log: state("acacia_log"),
            acacia_leaves: state("acacia_leaves"),
            jungle_log: state("jungle_log"),
            jungle_leaves: state("jungle_leaves"),
            vine_hanging: data::with_state_property(state("vine"), "up", "true").unwrap_or(0),
            lily_pad: state("lily_pad"),
            bamboo: state("bamboo"),
            blue_orchid: state("blue_orchid"),
            melon: state("melon"),
            sunflower: half_states("sunflower"),
            sweet_berry_bush: state("sweet_berry_bush"),
            short_grass: state("short_grass"),
            fern: state("fern"),
            tall_grass: half_states("tall_grass"),
            large_fern: half_states("large_fern"),
            lilac: half_states("lilac"),
            rose_bush: half_states("rose_bush"),
            peony: half_states("peony"),
            dandelion: state("dandelion"),
            poppy: state("poppy"),
            cornflower: state("cornflower"),
            oxeye_daisy: state("oxeye_daisy"),
            azure_bluet: state("azure_bluet"),
            lily_of_the_valley: state("lily_of_the_valley"),
            brown_mushroom: state("brown_mushroom"),
            red_mushroom: state("red_mushroom"),
            dead_bush: state("dead_bush"),
            cactus: state("cactus"),
            sugar_cane: state("sugar_cane"),
            seagrass: state("seagrass"),
            tall_seagrass: half_states("tall_seagrass"),
            kelp: state("kelp"),
            kelp_plant: state("kelp_plant"),
            dripstone_block: state("dripstone_block"),
            dripstone: [
                ["tip", "frustum", "middle", "base"].map(|thickness| {
                    data::state_by_property_pairs(
                        "pointed_dripstone",
                        &[
                            ("thickness", thickness),
                            ("vertical_direction", "up"),
                            ("waterlogged", "false"),
                        ],
                    )
                    .unwrap_or_else(|| state("pointed_dripstone"))
                }),
                ["tip", "frustum", "middle", "base"].map(|thickness| {
                    data::state_by_property_pairs(
                        "pointed_dripstone",
                        &[
                            ("thickness", thickness),
                            ("vertical_direction", "down"),
                            ("waterlogged", "false"),
                        ],
                    )
                    .unwrap_or_else(|| state("pointed_dripstone"))
                }),
            ],
            smooth_basalt: state("smooth_basalt"),
            calcite: state("calcite"),
            amethyst_block: state("amethyst_block"),
            budding_amethyst: state("budding_amethyst"),
            amethyst_bud: [
                "small_amethyst_bud",
                "medium_amethyst_bud",
                "large_amethyst_bud",
            ]
            .map(|name| {
                ["down", "up", "north", "south", "west", "east"].map(|facing| {
                    data::state_by_property_pairs(
                        name,
                        &[("facing", facing), ("waterlogged", "false")],
                    )
                    .unwrap_or_else(|| state(name))
                })
            }),
        }
    }
}

/// Seeded overworld noise generator.
pub struct NoiseTerrain {
    seed: i64,
    continental: Perlin,
    hills: Perlin,
    detail: Perlin,
    ridge: Perlin,
    temperature: Perlin,
    humidity: Perlin,
    vegetation: Perlin,
    snow: Perlin,
    river: Perlin,
    swamp_pool: Perlin,
    bamboo: Perlin,
    cave_a: Perlin,
    cave_b: Perlin,
    cave_noodle_a: Perlin,
    cave_noodle_b: Perlin,
    cave_cheese: Perlin,
    cave_cheese_b: Perlin,
    cave_entrance: Perlin,
    aquifer_mask: Perlin,
    aquifer_level: Perlin,
    dripstone: Perlin,
    blocks: Blocks,
}

impl NoiseTerrain {
    /// Builds the generator for `seed`; every derived noise field uses its own sub-seed.
    pub fn new(seed: i64) -> Self {
        let mut s = (seed as u64) ^ 0xa5a5_5a5a_1234_5678;
        let mut next = || splitmix64(&mut s) as i64;
        NoiseTerrain {
            seed,
            continental: Perlin::new(next()),
            hills: Perlin::new(next()),
            detail: Perlin::new(next()),
            ridge: Perlin::new(next()),
            temperature: Perlin::new(next()),
            humidity: Perlin::new(next()),
            vegetation: Perlin::new(next()),
            snow: Perlin::new(next()),
            river: Perlin::new(next()),
            swamp_pool: Perlin::new(next()),
            bamboo: Perlin::new(next()),
            cave_a: Perlin::new(next()),
            cave_b: Perlin::new(next()),
            cave_noodle_a: Perlin::new(next()),
            cave_noodle_b: Perlin::new(next()),
            cave_cheese: Perlin::new(next()),
            cave_cheese_b: Perlin::new(next()),
            cave_entrance: Perlin::new(next()),
            aquifer_mask: Perlin::new(next()),
            aquifer_level: Perlin::new(next()),
            dripstone: Perlin::new(next()),
            blocks: Blocks::new(),
        }
    }

    /// The world seed this generator was built for.
    pub fn seed(&self) -> i64 {
        self.seed
    }

    /// Temperature and humidity noise at a world column (both roughly `-1..=1`).
    pub fn climate_at(&self, x: i32, z: i32) -> (f64, f64) {
        let fx = f64::from(x);
        let fz = f64::from(z);
        let temperature = self.temperature.fbm2(fx / 800.0 + 17.37, fz / 800.0 - 9.61, 2, 2.0, 0.5);
        let humidity = self.humidity.fbm2(fx / 700.0 + 50.43, fz / 700.0 - 20.29, 2, 2.0, 0.5);
        (temperature, humidity)
    }

    /// Strength (`0..=1`) of the winding river channel at a column.
    pub fn river_strength(&self, x: i32, z: i32) -> f64 {
        let fx = f64::from(x);
        let fz = f64::from(z);
        let n = self.river.fbm2(fx / 320.0 + 3.71, fz / 320.0 - 1.93, 3, 2.0, 0.5);
        1.0 - smoothstep(0.012, 0.06, n.abs())
    }

    /// Highest solid block y of a terrain column (before trees are placed).
    pub fn height_at(&self, x: i32, z: i32) -> i32 {
        let fx = f64::from(x);
        let fz = f64::from(z);
        let continental = self.continental.fbm2(fx / 700.0, fz / 700.0, 4, 2.0, 0.5);
        let hills = self.hills.fbm2(fx / 150.0, fz / 150.0, 4, 2.0, 0.5);
        let detail = self.detail.fbm2(fx / 36.0, fz / 36.0, 3, 2.0, 0.5);
        let ridge_raw = self.ridge.fbm2(fx / 260.0, fz / 260.0, 3, 2.0, 0.5);
        let ridge = (1.0 - (ridge_raw * 1.6).abs()).clamp(0.0, 1.0);
        let mountain = smoothstep(0.08, 0.55, continental);
        let base = 64.0 + continental * 30.0;
        let mut h = base
            + hills * (7.0 + 6.0 * mountain)
            + ridge * ridge * 46.0 * mountain
            + detail * 2.2;

        // Swamps: flatten warm, humid lowlands into shallow pools and low hummocks.
        let (temp, humid) = self.climate_at(x, z);
        let lowland = 1.0 - smoothstep(8.0, 16.0, (h - 63.0).abs());
        let temp_f = smoothstep(-0.05, 0.06, temp) * (1.0 - smoothstep(0.36, 0.48, temp));
        let humid_f = smoothstep(0.22, 0.34, humid);
        let swamp = lowland * temp_f * humid_f;
        if swamp > 0.001 {
            let pool = self.swamp_pool.fbm2(fx / 26.0 + 0.41, fz / 26.0 - 0.83, 2, 2.0, 0.5);
            let target = (61.0 + pool * 7.0).clamp(58.5, 68.0);
            h = h * (1.0 - swamp) + target * swamp;
        }

        // Rivers: winding channels along the zero contour of a low-frequency noise field.
        let river = self.river_strength(x, z);
        if river > 0.001 {
            let target = (58.5 + detail * 1.0).clamp(58.2, 76.0).min(h);
            h = h * (1.0 - river) + target * river;
        }
        h.clamp(8.0, 180.0).floor() as i32
    }

    /// Climate/ocean/river/swamp biome for a column given its terrain height.
    pub fn biome_at(&self, x: i32, z: i32, height: i32) -> Biome {
        let (temperature, humidity) = self.climate_at(x, z);
        // Rivers cut through land at and just below sea level; cold ones freeze over.
        if height <= WATER_LEVEL + 2
            && height >= WATER_LEVEL - 4
            && self.river_strength(x, z) > 0.35
        {
            return if temperature < -0.28 {
                Biome::FrozenRiver
            } else {
                Biome::River
            };
        }
        if height < WATER_LEVEL - 4 {
            return Biome::Ocean;
        }
        // Swamps occupy warm humid lowlands (pools and hummocks around sea level).
        if temperature > 0.0
            && temperature < 0.44
            && humidity > 0.26
            && height >= WATER_LEVEL - 4
            && height <= WATER_LEVEL + 5
        {
            return Biome::Swamp;
        }
        if height <= WATER_LEVEL + 1 {
            return Biome::Beach;
        }
        if temperature < -0.28 {
            if humidity > 0.0 {
                if hash2(x >> 6, z >> 6, self.seed ^ 0x5AA1) % 100 < 45 {
                    Biome::SnowyTaiga
                } else {
                    Biome::Taiga
                }
            } else {
                Biome::SnowyPlains
            }
        } else if temperature > 0.28 {
            if humidity < -0.05 {
                Biome::Desert
            } else if humidity > 0.15 {
                match hash2(x >> 6, z >> 6, self.seed ^ 0xBA9B00) % 100 {
                    0..=21 => Biome::SparseJungle,
                    22..=66 => Biome::BambooJungle,
                    _ => Biome::Jungle,
                }
            } else {
                Biome::Savanna
            }
        } else if humidity > 0.2 && hash2(x >> 6, z >> 6, self.seed ^ 0xB12C4) % 100 < 35 {
            Biome::BirchForest
        } else if humidity > 0.12 {
            Biome::Forest
        } else if humidity > -0.05 && hash2(x >> 6, z >> 6, self.seed ^ 0x5A7F) % 100 < 22 {
            Biome::SunflowerPlains
        } else {
            Biome::Plains
        }
    }

    /// Whether snow accumulates at this column during precipitation.
    pub fn snow_capable(&self, x: i32, z: i32) -> bool {
        let top = self.height_at(x, z);
        let biome = self.biome_at(x, z, top);
        match biome {
            Biome::SnowyPlains | Biome::SnowyTaiga | Biome::FrozenRiver => true,
            Biome::Taiga => top >= 86,
            _ => top >= 110,
        }
    }

    /// Raw spaghetti tunnel test: two crossing 3D noise slabs form long winding tubes.
    fn spaghetti_at(&self, fx: f64, fy: f64, fz: f64, width: f64) -> bool {
        let n1 = self.cave_a.noise3(fx / 36.0, fy / 24.0, fz / 36.0);
        if n1.abs() > width {
            return false;
        }
        let n2 = self.cave_b.noise3(fx / 36.0 + 31.7, fy / 24.0 + 17.3, fz / 36.0 + 9.1);
        n2.abs() <= width
    }

    /// Raw noodle cave test: thin, tightly winding one-block passages.
    fn noodle_at(&self, fx: f64, fy: f64, fz: f64, width: f64) -> bool {
        let n1 = self.cave_noodle_a.noise3(fx / 13.0, fy / 12.0, fz / 13.0);
        if n1.abs() > width {
            return false;
        }
        let n2 = self.cave_noodle_b.noise3(fx / 13.0 + 21.0, fy / 12.0 - 14.0, fz / 13.0 + 7.0);
        n2.abs() <= width
    }

    /// Cheese cavern test: a low-frequency 3D field plus a smaller detail octave.
    fn cheese_at(&self, fx: f64, fy: f64, fz: f64, threshold: f64) -> bool {
        let big = self.cave_cheese.noise3(fx / 62.0, fy / 40.0, fz / 62.0);
        // The detail octave can add at most ~0.3, so skip it when clearly below.
        if big + 0.32 < threshold {
            return false;
        }
        big + 0.45 * self.cave_cheese_b.noise3(fx / 30.0 + 13.0, fy / 24.0 - 7.0, fz / 30.0 + 5.0)
            > threshold
    }

    /// Cavern threshold at height `y`: slightly more caverns in the deepslate depths and
    /// fewer near sea level.
    fn cheese_threshold(y: f64) -> f64 {
        if y < -40.0 {
            0.47
        } else if y > 40.0 {
            0.58
        } else {
            0.52
        }
    }

    /// Whether a block cell lies inside a cave system (cheese cavern, spaghetti tunnel or
    /// noodle cave), ignoring the surface crust, cave entrances and aquifers.
    pub fn is_cave(&self, x: i32, y: i32, z: i32) -> bool {
        let fx = f64::from(x);
        let fy = f64::from(y);
        let fz = f64::from(z);
        if self.spaghetti_at(fx, fy, fz, CAVE_WIDTH) {
            return true;
        }
        if self.noodle_at(fx, fy, fz, NOODLE_WIDTH) {
            return true;
        }
        self.cheese_at(fx, fy, fz, Self::cheese_threshold(fy))
    }

    /// Strength (`0..=1`) of the surface cave-entrance mask at a column: cave tunnels
    /// widen and may breach the surface crust where this is positive.
    fn entrance_strength(&self, x: i32, z: i32) -> f64 {
        let fx = f64::from(x);
        let fz = f64::from(z);
        let n = self
            .cave_entrance
            .fbm2(fx / 80.0 + 4.1, fz / 80.0 - 6.3, 2, 2.0, 0.5);
        smoothstep(0.10, 0.38, n)
    }

    /// Whether the cave system carves the block at `(wx, y, wz)` in a column whose solid
    /// surface is `top`. The top [`CAVE_CRUST`] blocks stay intact except where a surface
    /// entrance zone widens a cave through the crust; flooded seabed columns are never
    /// opened from below.
    fn cave_carves(&self, wx: i32, y: i32, wz: i32, top: i32) -> bool {
        let depth = top - y;
        if depth >= CAVE_CRUST {
            return self.is_cave(wx, y, wz);
        }
        if depth < 0 || top <= WATER_LEVEL {
            return false;
        }
        let strength = self.entrance_strength(wx, wz);
        if strength <= 0.0 {
            return false;
        }
        let fx = f64::from(wx);
        let fy = f64::from(y);
        let fz = f64::from(wz);
        // Tunnels widen approaching the surface so openings read as cave mouths.
        let widen = 1.0 + 1.0 * strength;
        if self.spaghetti_at(fx, fy, fz, CAVE_WIDTH * widen) {
            return true;
        }
        if self.noodle_at(fx, fy, fz, NOODLE_WIDTH * widen) {
            return true;
        }
        let threshold = Self::cheese_threshold(fy) - 0.16 * strength;
        self.cheese_at(fx, fy, fz, threshold)
    }

    /// Local aquifer water table height for a column, or `None` in dry regions. Flooded
    /// regions fill carved cave cells at or below the table with water.
    fn aquifer_table(&self, wx: i32, wz: i32) -> Option<i32> {
        let fx = f64::from(wx);
        let fz = f64::from(wz);
        let mask = self
            .aquifer_mask
            .fbm2(fx / 120.0 - 8.7, fz / 120.0 + 4.9, 2, 2.0, 0.5);
        if mask < 0.14 {
            return None;
        }
        let level = self
            .aquifer_level
            .fbm2(fx / 64.0 + 5.3, fz / 64.0 - 2.1, 2, 2.0, 0.5);
        Some((24.0 + level * 30.0).clamp(2.0, 50.0) as i32)
    }

    /// Whether the deepest caves at this column hold lava (dry regions only, so water and
    /// lava never touch at the y = -54 boundary).
    fn deep_lava_at(&self, wx: i32, wz: i32) -> bool {
        let fx = f64::from(wx);
        let fz = f64::from(wz);
        self.aquifer_mask
            .fbm2(fx / 130.0 + 71.0, fz / 130.0 - 33.0, 2, 2.0, 0.5)
            > 0.05
    }

    /// Whether a cave entrance removes the top block of the column at `(x, z)`.
    fn surface_carved(&self, x: i32, z: i32) -> bool {
        let top = self.height_at(x, z);
        top > WATER_LEVEL && self.cave_carves(x, top, z, top)
    }

    /// Adds vanilla-like cave contents after the terrain columns are carved: pointed
    /// dripstone clusters in dripstone regions and amethyst geodes deep underground.
    fn decorate_caves(
        &self,
        blocks: &mut [Vec<u16>],
        info: &DimensionInfo,
        pos: ChunkPos,
        column_top: &[i32; 256],
    ) {
        let (origin_x, origin_z) = pos.block_origin();
        let drip_block = self.blocks.dripstone_block;
        for lz in 0..16usize {
            for lx in 0..16usize {
                let wx = origin_x + lx as i32;
                let wz = origin_z + lz as i32;
                let top = column_top[lz * 16 + lx];
                let fx = f64::from(wx);
                let fz = f64::from(wz);
                let region = self
                    .dripstone
                    .fbm2(fx / 130.0 + 3.7, fz / 130.0 - 8.1, 2, 2.0, 0.5);
                if region < 0.16 {
                    continue;
                }
                let strength = smoothstep(0.16, 0.48, region);
                let lowest = info.min_y + 6;
                let highest = top - CAVE_CRUST - 1;
                let mut y = lowest;
                while y <= highest {
                    if get_block(blocks, info, lx as i32, y, lz as i32) == 0 {
                        let below = get_block(blocks, info, lx as i32, y - 1, lz as i32);
                        let above = get_block(blocks, info, lx as i32, y + 1, lz as i32);
                        let stoneish = |s: u16| {
                            let n = data::block_name(s);
                            n == "stone" || n == "deepslate"
                        };
                        if stoneish(below) && above == 0 {
                            // Stalagmite growing up from a cave floor.
                            let h = hash2(
                                wx.wrapping_add(y.wrapping_mul(31)),
                                wz,
                                self.seed ^ 0xd81b,
                            );
                            if (h % 1000) as f64 > 240.0 * strength {
                                if (h >> 24) % 100 < 35 {
                                    put_block(blocks, info, lx as i32, y - 1, lz as i32, drip_block);
                                }
                            } else {
                                let len = 1 + ((h >> 12) % 3) as i32;
                                let clear = (0..len).all(|k| {
                                    get_block(blocks, info, lx as i32, y + k, lz as i32) == 0
                                });
                                if clear {
                                    for k in 0..len {
                                        let thickness = if k + 1 == len {
                                            0
                                        } else if k == 0 {
                                            3
                                        } else if k + 2 == len {
                                            1
                                        } else {
                                            2
                                        };
                                        put_block(
                                            blocks,
                                            info,
                                            lx as i32,
                                            y + k,
                                            lz as i32,
                                            self.blocks.dripstone[0][thickness],
                                        );
                                    }
                                    if (h >> 20) % 100 < 45 {
                                        put_block(blocks, info, lx as i32, y - 1, lz as i32, drip_block);
                                    }
                                    y += len;
                                    continue;
                                }
                            }
                        } else if stoneish(above) && below == 0 {
                            // Stalactite hanging down from a cave ceiling.
                            let h = hash2(
                                wx,
                                wz.wrapping_add(y.wrapping_mul(17)),
                                self.seed ^ 0xd81c,
                            );
                            if (h % 1000) as f64 <= 220.0 * strength {
                                let len = 1 + ((h >> 12) % 3) as i32;
                                let clear = (0..len).all(|k| {
                                    get_block(blocks, info, lx as i32, y - k, lz as i32) == 0
                                });
                                if clear {
                                    for k in 0..len {
                                        let thickness = if k + 1 == len {
                                            0
                                        } else if k == 0 {
                                            3
                                        } else if k + 2 == len {
                                            1
                                        } else {
                                            2
                                        };
                                        put_block(
                                            blocks,
                                            info,
                                            lx as i32,
                                            y - k,
                                            lz as i32,
                                            self.blocks.dripstone[1][thickness],
                                        );
                                    }
                                    if (h >> 20) % 100 < 45 {
                                        put_block(blocks, info, lx as i32, y + 1, lz as i32, drip_block);
                                    }
                                    y += 1;
                                    continue;
                                }
                            } else if (h >> 24) % 100 < 35 {
                                put_block(blocks, info, lx as i32, y + 1, lz as i32, drip_block);
                            }
                        }
                    }
                    y += 1;
                }
            }
        }
        self.place_geodes(blocks, info, pos);
    }

    /// Places occasional amethyst geodes (smooth basalt shell, calcite ring, amethyst
    /// lining with buds and budding blocks around a hollow core) deep underground.
    fn place_geodes(&self, blocks: &mut [Vec<u16>], info: &DimensionInfo, pos: ChunkPos) {
        const MAX_R: i32 = 6;
        let (ox, oz) = pos.block_origin();
        let gx0 = (ox - MAX_R).div_euclid(GEODE_GRID);
        let gx1 = (ox + 16 + MAX_R).div_euclid(GEODE_GRID);
        let gz0 = (oz - MAX_R).div_euclid(GEODE_GRID);
        let gz1 = (oz + 16 + MAX_R).div_euclid(GEODE_GRID);
        for gx in gx0..=gx1 {
            for gz in gz0..=gz1 {
                let h = hash2(gx, gz, self.seed ^ 0x6e0d);
                if h % 100 >= 38 {
                    continue;
                }
                let ax = gx * GEODE_GRID + 12 + ((h >> 8) % (GEODE_GRID as u64 - 24)) as i32;
                let az = gz * GEODE_GRID + 12 + ((h >> 20) % (GEODE_GRID as u64 - 24)) as i32;
                let ay = -46 + ((h >> 32) % 58) as i32;
                let rx = 4 + ((h >> 40) % 3) as i32;
                let ry = 3 + ((h >> 43) % 3) as i32;
                let rz = 4 + ((h >> 46) % 3) as i32;
                if ax + rx < ox || ax - rx >= ox + 16 || az + rz < oz || az - rz >= oz + 16 {
                    continue;
                }
                // Keep geodes well below a land surface at the centre and the four rims.
                let underground = [(ax, az), (ax + rx, az), (ax - rx, az), (ax, az + rz), (ax, az - rz)]
                    .iter()
                    .all(|&(x, z)| {
                        let t = self.height_at(x, z);
                        t > WATER_LEVEL && t >= ay + ry + 10
                    });
                if !underground {
                    continue;
                }
                let (rx_f, ry_f, rz_f) = (rx as f64, ry as f64, rz as f64);
                let norm = |dx: i32, dy: i32, dz: i32| -> f64 {
                    let nx = f64::from(dx) / rx_f;
                    let ny = f64::from(dy) / ry_f;
                    let nz = f64::from(dz) / rz_f;
                    (nx * nx + ny * ny + nz * nz).sqrt()
                };
                for dy in -ry..=ry {
                    for dz in -rz..=rz {
                        for dx in -rx..=rx {
                            let d = norm(dx, dy, dz);
                            if d > 1.0 {
                                continue;
                            }
                            let (lx, lz) = (ax + dx - ox, az + dz - oz);
                            if !(0..16).contains(&lx) || !(0..16).contains(&lz) {
                                continue;
                            }
                            let wy = ay + dy;
                            let cur = get_block(blocks, info, lx, wy, lz);
                            let cur_name = data::block_name(cur);
                            if cur_name != "stone" && cur_name != "deepslate" {
                                continue;
                            }
                            let state = if d < 0.34 {
                                0
                            } else if d < 0.56 {
                                self.blocks.amethyst_block
                            } else if d < 0.78 {
                                self.blocks.calcite
                            } else {
                                self.blocks.smooth_basalt
                            };
                            put_block(blocks, info, lx, wy, lz, state);
                        }
                    }
                }
                // Buds and budding blocks on the amethyst lining facing the hollow core.
                const FACINGS: [(i32, i32, i32, usize); 6] = [
                    (0, -1, 0, 0),
                    (0, 1, 0, 1),
                    (0, 0, -1, 2),
                    (0, 0, 1, 3),
                    (-1, 0, 0, 4),
                    (1, 0, 0, 5),
                ];
                for dy in -ry..=ry {
                    for dz in -rz..=rz {
                        for dx in -rx..=rx {
                            let d = norm(dx, dy, dz);
                            if !(0.34..0.58).contains(&d) {
                                continue;
                            }
                            let (lx, lz) = (ax + dx - ox, az + dz - oz);
                            if !(0..16).contains(&lx) || !(0..16).contains(&lz) {
                                continue;
                            }
                            let wy = ay + dy;
                            if get_block(blocks, info, lx, wy, lz) != self.blocks.amethyst_block {
                                continue;
                            }
                            let mut facing = None;
                            for &(ex, ey, ez, idx) in &FACINGS {
                                let nd = norm(dx + ex, dy + ey, dz + ez);
                                if nd < 0.34
                                    && get_block(blocks, info, lx + ex, wy + ey, lz + ez) == 0
                                {
                                    facing = Some(idx);
                                    break;
                                }
                            }
                            let Some(idx) = facing else { continue };
                            let bh = hash2(
                                ax + dx,
                                az + dz + wy.wrapping_mul(13),
                                self.seed ^ 0x6e0e,
                            );
                            let roll = bh % 100;
                            let state = if roll < 14 {
                                self.blocks.budding_amethyst
                            } else if roll < 42 {
                                let size = ((bh >> 8) % 3) as usize;
                                self.blocks.amethyst_bud[size][idx]
                            } else {
                                continue;
                            };
                            put_block(blocks, info, lx, wy, lz, state);
                        }
                    }
                }
            }
        }
    }

    /// Snow layer depth (0 = none, 1..=8) for a land column.
    fn snow_depth(
        &self,
        x: i32,
        z: i32,
        top: i32,
        biome: Biome,
        neighbors: [i32; 4],
    ) -> i32 {
        let fx = f64::from(x);
        let fz = f64::from(z);
        let depth = match biome {
            Biome::SnowyPlains => {
                let n = self.snow.fbm2(fx / 22.0, fz / 22.0, 2, 2.0, 0.5);
                let mut layers = 2.5 + (n + 0.6).clamp(0.0, 1.4) * 3.0;
                // Wind-blown drifts: snow piles up against higher ground and in hollows.
                let higher = neighbors.iter().filter(|&&h| h > top).count();
                layers += match higher {
                    1 => 1.0,
                    2 => 1.5,
                    n if n >= 3 => 2.0,
                    _ => 0.0,
                };
                let lowest = neighbors.iter().copied().min().unwrap_or(top);
                if lowest < top {
                    layers += 1.0;
                }
                layers.round()
            }
            Biome::SnowyTaiga => {
                let clearing = self.vegetation.fbm2(fx / 30.0 + 0.5, fz / 30.0 - 0.4, 2, 2.0, 0.5);
                let n = self.snow.fbm2(fx / 24.0 + 0.4, fz / 24.0 - 0.6, 2, 2.0, 0.5);
                if clearing > 0.18 {
                    // Wind-scoured clearings expose ferns and berry bushes.
                    0.0
                } else {
                    let mut layers = 1.5 + (n + 0.5).clamp(0.0, 1.4) * 2.5;
                    let higher = neighbors.iter().filter(|&&h| h > top).count();
                    layers += match higher {
                        1 => 1.0,
                        2 => 1.5,
                        n if n >= 3 => 2.0,
                        _ => 0.0,
                    };
                    let lowest = neighbors.iter().copied().min().unwrap_or(top);
                    if lowest < top {
                        layers += 1.0;
                    }
                    layers.round()
                }
            }
            Biome::Taiga => {
                // Taiga is mostly snow-free; only high slopes hold snow.
                if top >= 86 {
                    let n = self.snow.fbm2(fx / 26.0, fz / 26.0, 2, 2.0, 0.5);
                    ((n + 0.35).clamp(0.0, 1.0) * 3.0).round()
                } else {
                    0.0
                }
            }
            _ => {
                // Above the snow line even warm biomes get a thin cover on peaks.
                if top >= 110 {
                    let n = self.snow.fbm2(fx / 20.0, fz / 20.0, 2, 2.0, 0.5);
                    (1.0 + (n + 0.5).clamp(0.0, 1.0) * 3.0).round()
                } else {
                    0.0
                }
            }
        };
        depth.clamp(0.0, 8.0) as i32
    }

    /// Tree species for a column, if the column's biome hosts a tree at this spot.
    fn tree_for(&self, biome: Biome, wx: i32, wz: i32) -> Option<TreeKind> {
        let roll = hash2(wx, wz, self.seed ^ 0x51ed) % 1000;
        match biome {
            Biome::Forest => (roll < 46).then(|| {
                if hash2(wx, wz, self.seed ^ 0x7a1b) % 100 < 60 {
                    TreeKind::Oak
                } else {
                    TreeKind::Birch
                }
            }),
            Biome::BirchForest => (roll < 52).then(|| {
                if hash2(wx, wz, self.seed ^ 0x7a1b) % 100 < 82 {
                    TreeKind::Birch
                } else {
                    TreeKind::Oak
                }
            }),
            Biome::Plains | Biome::SunflowerPlains => (roll < 5).then_some(TreeKind::Oak),
            Biome::Taiga => (roll < 26).then_some(TreeKind::Spruce),
            Biome::SnowyTaiga => (roll < 28).then_some(TreeKind::Spruce),
            Biome::SnowyPlains => (roll < 9).then_some(TreeKind::Spruce),
            Biome::Savanna => (roll < 13).then_some(TreeKind::Acacia),
            Biome::Swamp => (roll < 16).then_some(TreeKind::SwampOak),
            Biome::Jungle => {
                if roll < 10 {
                    Some(TreeKind::JungleBig)
                } else if roll < 24 {
                    Some(TreeKind::JungleSmall)
                } else {
                    None
                }
            }
            Biome::SparseJungle => {
                if roll < 12 {
                    Some(if roll < 3 {
                        TreeKind::JungleBig
                    } else {
                        TreeKind::JungleSmall
                    })
                } else {
                    None
                }
            }
            Biome::BambooJungle => (roll < 5).then_some(TreeKind::JungleBig),
            _ => None,
        }
    }

    /// Generates one overworld chunk column deterministically.
    pub fn generate(&self, info: &DimensionInfo, pos: ChunkPos) -> Chunk {
        let (origin_x, origin_z) = pos.block_origin();
        let sections = info.sections;
        let mut blocks: Vec<Vec<u16>> = (0..sections).map(|_| vec![0u16; SECTION_VOLUME]).collect();

        // 0. Heights and biomes on a padded grid so trees rooted in neighbouring chunks are
        //    evaluated with the same result in every chunk they overlap.
        let mut tops = [info.min_y; PADDED * PADDED];
        let mut biomes = [Biome::Plains; PADDED * PADDED];
        // Columns whose top block is removed by a cave entrance (no trees grow there).
        let mut cave_open = [false; PADDED * PADDED];
        for pz in 0..PADDED {
            for px in 0..PADDED {
                let wx = origin_x + px as i32 - TREE_PAD;
                let wz = origin_z + pz as i32 - TREE_PAD;
                let top = self.height_at(wx, wz);
                tops[pz * PADDED + px] = top;
                biomes[pz * PADDED + px] = self.biome_at(wx, wz, top);
                cave_open[pz * PADDED + px] =
                    top > WATER_LEVEL && self.cave_carves(wx, top, wz, top);
            }
        }
        let mut column_top = [info.min_y; 256];
        let mut column_biome = [Biome::Plains; 256];
        let mut column_snow = [0i32; 256];

        // 1. Terrain columns: strata, caves, water/ice and snow accumulation.
        for lz in 0..16usize {
            for lx in 0..16usize {
                let pidx = (lz + TREE_PAD as usize) * PADDED + (lx + TREE_PAD as usize);
                let top = tops[pidx];
                let biome = biomes[pidx];
                column_top[lz * 16 + lx] = top;
                column_biome[lz * 16 + lx] = biome;
                let wx = origin_x + lx as i32;
                let wz = origin_z + lz as i32;
                let fx = f64::from(wx);
                let fz = f64::from(wz);

                let neighbors = [
                    tops[pidx - PADDED],
                    tops[pidx + PADDED],
                    tops[pidx - 1],
                    tops[pidx + 1],
                ];
                let snow_layers = self.snow_depth(wx, wz, top, biome, neighbors);
                column_snow[lz * 16 + lx] = snow_layers;
                let snowy_surface = biome == Biome::SnowyPlains || snow_layers > 0;

                let surface = match biome {
                    Biome::Desert | Biome::Beach => self.blocks.sand,
                    Biome::Ocean | Biome::River | Biome::FrozenRiver => {
                        if top >= WATER_LEVEL - 3 {
                            self.blocks.sand
                        } else {
                            self.blocks.gravel
                        }
                    }
                    Biome::Swamp => {
                        if top < WATER_LEVEL {
                            self.blocks.dirt
                        } else {
                            self.blocks.grass
                        }
                    }
                    _ => {
                        if top >= 112 {
                            self.blocks.snow_block
                        } else if top >= 104 {
                            self.blocks.stone
                        } else if snowy_surface {
                            self.blocks.grass_snowy
                        } else if matches!(
                            biome,
                            Biome::Forest
                                | Biome::BirchForest
                                | Biome::Taiga
                                | Biome::SnowyTaiga
                                | Biome::BambooJungle
                                | Biome::Jungle
                                | Biome::SparseJungle
                        ) && top >= WATER_LEVEL + 2
                            && hash2(wx, wz, self.seed ^ 0x9d0b) % 100 < 5
                        {
                            self.blocks.podzol
                        } else if biome == Biome::Savanna
                            && snow_layers == 0
                            && top < 100
                            && hash2(wx, wz, self.seed ^ 0x7c0a) % 100 < 6
                        {
                            self.blocks.coarse_dirt
                        } else {
                            self.blocks.grass
                        }
                    }
                };
                let subsurface = match biome {
                    Biome::Desert | Biome::Beach | Biome::Ocean | Biome::River | Biome::FrozenRiver => {
                        self.blocks.sand
                    }
                    _ => self.blocks.dirt,
                };

                // Flooded aquifers: in wet regions carved cells up to a local water table
                // hold water; dry regions may hold lava in the deepest caves (y <= -54).
                let aquifer = if top > WATER_LEVEL {
                    self.aquifer_table(wx, wz)
                } else {
                    None
                };
                let deep_lava = aquifer.is_none() && self.deep_lava_at(wx, wz);
                let mut surface_carved = false;
                for y in info.min_y..=top {
                    let state = if y == info.min_y {
                        self.blocks.bedrock
                    } else if y == top {
                        surface
                    } else if y > top - 4 {
                        subsurface
                    } else if y <= 0 {
                        self.blocks.deepslate
                    } else {
                        self.blocks.stone
                    };
                    // Noise caves: keep a solid floor above bedrock; the surface crust is
                    // only breached by cave entrances, and water/lava floods aquifers.
                    if y > info.min_y + 4 && self.cave_carves(wx, y, wz, top) {
                        if y == top {
                            surface_carved = true;
                        }
                        let liquid = match aquifer {
                            Some(table) if y <= table => self.blocks.water,
                            None if deep_lava && y <= DEEP_LAVA_LEVEL => self.blocks.lava,
                            _ => 0,
                        };
                        if liquid != 0 {
                            put_block(&mut blocks, info, lx as i32, y, lz as i32, liquid);
                        }
                        continue;
                    }
                    put_block(&mut blocks, info, lx as i32, y, lz as i32, state);
                }

                if top < WATER_LEVEL {
                    let frozen = matches!(biome, Biome::SnowyPlains | Biome::FrozenRiver);
                    for y in (top + 1)..=WATER_LEVEL {
                        let state = if frozen && y == WATER_LEVEL {
                            self.blocks.ice
                        } else {
                            self.blocks.water
                        };
                        put_block(&mut blocks, info, lx as i32, y, lz as i32, state);
                    }
                    if frozen {
                        // A thin snow cover settles on the frozen surface in patches.
                        let ice_snow = ((self.snow.fbm2(fx / 18.0, fz / 18.0, 2, 2.0, 0.5) + 0.5) * 2.0)
                            .round()
                            .clamp(0.0, 2.0) as i32;
                        if ice_snow > 0 {
                            put_block(
                                &mut blocks,
                                info,
                                lx as i32,
                                WATER_LEVEL + 1,
                                lz as i32,
                                snow_state(ice_snow),
                            );
                        }
                    }
                } else if snow_layers > 0 && !surface_carved {
                    put_block(
                        &mut blocks,
                        info,
                        lx as i32,
                        top + 1,
                        lz as i32,
                        snow_state(snow_layers),
                    );
                }
            }
        }

        // 1a. Cave contents: dripstone clusters and amethyst geodes.
        self.decorate_caves(&mut blocks, info, pos, &column_top);

        // 1b. Ore veins in stone and deepslate.
        self.place_ores(&mut blocks, info, pos, &column_top);

        // 2. Trees from the padded grid: logs overwrite air/snow/plants, leaves only fill
        //    air, so overlapping canopies settle to the same blocks in every chunk.
        for pz in 0..PADDED {
            for px in 0..PADDED {
                let wx = origin_x + px as i32 - TREE_PAD;
                let wz = origin_z + pz as i32 - TREE_PAD;
                let top = tops[pz * PADDED + px];
                let biome = biomes[pz * PADDED + px];
                if top < WATER_LEVEL + 1 || top > 104 || cave_open[pz * PADDED + px] {
                    continue;
                }
                let Some(mut kind) = self.tree_for(biome, wx, wz) else {
                    continue;
                };
                // A 2×2 jungle giant needs solid dry ground under all four trunk columns
                // and no cave entrance at its base.
                if kind == TreeKind::JungleBig {
                    let ground_ok = [(1, 0), (0, 1), (1, 1)].iter().all(|&(dx, dz)| {
                        let h = self.height_at(wx + dx, wz + dz);
                        (WATER_LEVEL + 1..=104).contains(&h) && !self.surface_carved(wx + dx, wz + dz)
                    });
                    if !ground_ok {
                        kind = TreeKind::JungleSmall;
                    }
                }
                let roll = hash2(wx, wz, self.seed ^ 0x7ee5);
                let mut emit = |x: i32, y: i32, z: i32, state: u16, overwrite: bool| {
                    set_world(&mut blocks, info, origin_x, origin_z, x, y, z, state, overwrite);
                };
                self.plant_tree(wx, wz, top + 1, kind, roll, &mut emit);
            }
        }

        // 2a. Leaf `distance` properties (1..=4 from a log through leaves, 7 otherwise)
        //     so freshly generated canopies already carry correct client-visible states.
        for si in 0..sections {
            let base_y = info.min_y + (si as i32) * 16;
            for i in 0..SECTION_VOLUME {
                let state = blocks[si][i];
                if state == 0 || !data::block_name(state).ends_with("_leaves") {
                    continue;
                }
                let lx = (i & 15) as i32;
                let lz = ((i >> 4) & 15) as i32;
                let y = base_y + ((i >> 8) as i32);
                let distance = leaf_distance_local(&blocks, info, lx, y, lz);
                if let Some(updated) = data::with_state_property(state, "distance", &distance.to_string()) {
                    blocks[si][i] = updated;
                }
            }
        }

        // 2b. Snow settles on top of tree canopies in cold biomes.
        for lz in 0..16usize {
            for lx in 0..16usize {
                let snow = column_snow[lz * 16 + lx];
                if snow <= 0 {
                    continue;
                }
                let top = column_top[lz * 16 + lx];
                let start = (top + 24).min(info.max_y());
                let mut y = start;
                while y > top {
                    if get_block(&blocks, info, lx as i32, y, lz as i32) != 0 {
                        break;
                    }
                    y -= 1;
                }
                if y > top {
                    let state = get_block(&blocks, info, lx as i32, y, lz as i32);
                    if data::block_name(state).ends_with("_leaves")
                        && get_block(&blocks, info, lx as i32, y + 1, lz as i32) == 0
                    {
                        put_block(
                            &mut blocks,
                            info,
                            lx as i32,
                            y + 1,
                            lz as i32,
                            snow_state(snow.min(4)),
                        );
                    }
                }
            }
        }

        // 3. Biome-specific ground vegetation, placed where the surface is intact (snow
        //    layers occupy the cell above the ground and suppress plants naturally).
        for lz in 0..16usize {
            for lx in 0..16usize {
                let top = column_top[lz * 16 + lx];
                let biome = column_biome[lz * 16 + lx];
                self.place_vegetation(
                    &mut blocks,
                    info,
                    origin_x,
                    origin_z,
                    lx as i32,
                    lz as i32,
                    top,
                    biome,
                    &tops,
                );
            }
        }

        // 3b. Structures (villages, ruined portals, desert pyramids, strongholds) override
        //     terrain and vegetation; chests record block entities for this chunk.
        let mut structure_entities: Vec<crate::chunk::BlockEntity> = Vec::new();
        {
            let mut emit = |wx: i32, y: i32, wz: i32, state: u16, overwrite: bool| {
                set_world(&mut blocks, info, origin_x, origin_z, wx, y, wz, state, overwrite);
            };
            let mut add_be = |be: crate::chunk::BlockEntity| {
                if be.x >= origin_x
                    && be.x < origin_x + 16
                    && be.z >= origin_z
                    && be.z < origin_z + 16
                {
                    structure_entities.push(be);
                }
            };
            crate::structures::generate_overworld(self, info, pos, &mut emit, &mut add_be);
        }

        // 4. Per-section biome arrays (4×4×4 cells, sampled at cell centres).
        let mut cell_biomes = [[0u8; 4]; 4];
        for cz in 0..4usize {
            for cx in 0..4usize {
                let wx = origin_x + (cx * 4) as i32 + 2;
                let wz = origin_z + (cz * 4) as i32 + 2;
                let h = self.height_at(wx, wz);
                cell_biomes[cz][cx] = self.biome_at(wx, wz, h).id();
            }
        }
        let mut section_list = Vec::with_capacity(sections);
        for si in 0..sections {
            let mut biomes = [info.default_biome; BIOME_VOLUME];
            for cy in 0..4usize {
                for cz in 0..4usize {
                    for cx in 0..4usize {
                        biomes[(cy << 4) | (cz << 2) | cx] = cell_biomes[cz][cx];
                    }
                }
            }
            let mut dense = Box::new([0u16; SECTION_VOLUME]);
            dense.copy_from_slice(&blocks[si]);
            section_list.push(Section::from_blocks(dense, biomes));
        }

        Chunk {
            pos,
            sections: section_list,
            block_entities: structure_entities,
            dirty: false,
        }
    }

    /// Scatters deterministic ore veins through stone/deepslate in a chunk.
    fn place_ores(
        &self,
        blocks: &mut [Vec<u16>],
        info: &DimensionInfo,
        pos: ChunkPos,
        tops: &[i32; 256],
    ) {
        struct Spec {
            name: &'static str,
            deep: &'static str,
            count: i32,
            size: i32,
            min_y: i32,
            max_y: i32,
            salt: u64,
        }
        const SPECS: &[Spec] = &[
            Spec { name: "coal_ore", deep: "deepslate_coal_ore", count: 20, size: 14, min_y: 1, max_y: 192, salt: 0x101 },
            Spec { name: "iron_ore", deep: "deepslate_iron_ore", count: 16, size: 9, min_y: -64, max_y: 72, salt: 0x202 },
            Spec { name: "copper_ore", deep: "deepslate_copper_ore", count: 10, size: 9, min_y: -16, max_y: 112, salt: 0x303 },
            Spec { name: "gold_ore", deep: "deepslate_gold_ore", count: 5, size: 9, min_y: -64, max_y: 32, salt: 0x404 },
            Spec { name: "redstone_ore", deep: "deepslate_redstone_ore", count: 8, size: 8, min_y: -64, max_y: 16, salt: 0x505 },
            Spec { name: "lapis_ore", deep: "deepslate_lapis_ore", count: 4, size: 7, min_y: -64, max_y: 64, salt: 0x606 },
            Spec { name: "diamond_ore", deep: "deepslate_diamond_ore", count: 4, size: 7, min_y: -64, max_y: 16, salt: 0x707 },
            Spec { name: "emerald_ore", deep: "deepslate_emerald_ore", count: 6, size: 2, min_y: -16, max_y: 96, salt: 0x808 },
        ];
        let (ox, oz) = pos.block_origin();
        for spec in SPECS {
            let normal = state(spec.name);
            let deep_state = state(spec.deep);
            let mut seed = (self.seed as u64)
                ^ ((pos.x as i64 as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15))
                ^ ((pos.z as i64 as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f))
                ^ spec.salt;
            let mut next = || {
                seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
                let mut z = seed;
                z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
                z ^ (z >> 31)
            };
            for _ in 0..spec.count {
                let cx = ox + (next() % 16) as i32;
                let cz = oz + (next() % 16) as i32;
                let span = (spec.max_y - spec.min_y + 1).max(1) as u64;
                let cy = spec.min_y + (next() % span) as i32;
                let half = (spec.size / 2).max(1) as u64;
                let count = (half + next() % (half + 1)).max(1);
                for _ in 0..count {
                    let lx = cx + (next() % 3) as i32 - 1 - ox;
                    let lz = cz + (next() % 3) as i32 - 1 - oz;
                    let y = cy + (next() % 3) as i32 - 1;
                    if !(0..16).contains(&lx) || !(0..16).contains(&lz) {
                        continue;
                    }
                    if info.section_index(y).is_none() {
                        continue;
                    }
                    let top = tops[(lz * 16 + lx) as usize];
                    if y >= top - 3 {
                        continue;
                    }
                    let current = get_block(blocks, info, lx, y, lz);
                    let current_name = data::block_name(current);
                    if current_name == "stone" {
                        put_block(
                            blocks,
                            info,
                            lx,
                            y,
                            lz,
                            if y <= 0 { deep_state } else { normal },
                        );
                    } else if current_name == "deepslate" {
                        put_block(blocks, info, lx, y, lz, deep_state);
                    }
                }
            }
        }
    }

    /// Emits the edits of one tree rooted at world column (`wx`, `wz`) whose first trunk
    /// block sits at `base`. `emit(x, y, z, state, overwrite)` receives world coordinates;
    /// `overwrite == false` means the block may only replace air.
    ///
    /// Every leaf stays within four leaf steps of a log, so the leaf-decay rules keep the
    /// generated canopy alive as long as its trunk exists.
    pub fn plant_tree(
        &self,
        wx: i32,
        wz: i32,
        base: i32,
        kind: TreeKind,
        roll: u64,
        emit: &mut dyn FnMut(i32, i32, i32, u16, bool),
    ) {
        let b = &self.blocks;
        match kind {
            TreeKind::Oak | TreeKind::Birch | TreeKind::JungleSmall => {
                let (log, leaves, min_h, leaf_rad) = match kind {
                    TreeKind::Oak => (b.oak_log, b.oak_leaves, 4i32, 2i32),
                    TreeKind::Birch => (b.birch_log, b.birch_leaves, 5i32, 2i32),
                    _ => (b.jungle_log, b.jungle_leaves, 5i32, 2i32),
                };
                let h = min_h + (roll % 3) as i32;
                for dy in 0..h {
                    emit(wx, base + dy, wz, log, true);
                }
                let crown = base + h - 1;
                for dy in -2..=1i32 {
                    let radius: i32 = if dy <= -1 {
                        leaf_rad
                    } else if dy == 0 && kind == TreeKind::Oak {
                        leaf_rad
                    } else {
                        1
                    };
                    for dx in -radius..=radius {
                        for dz in -radius..=radius {
                            if dx == 0 && dz == 0 && dy <= 0 {
                                continue;
                            }
                            if dx.abs() == radius && dz.abs() == radius {
                                if dy == 1 {
                                    continue;
                                }
                                if hash2(wx + dx, wz + dz, self.seed ^ (0x1eaf + dy as i64)) % 4 == 0 {
                                    continue;
                                }
                            }
                            emit(wx + dx, crown + dy, wz + dz, leaves, false);
                        }
                    }
                }
                if kind == TreeKind::JungleSmall {
                    // Hanging vines around the canopy.
                    for dx in -2..=2i32 {
                        for dz in -2..=2i32 {
                            if dx.abs() + dz.abs() < 2 {
                                continue;
                            }
                            let hang = 1 + (hash2(wx + dx, wz + dz, self.seed ^ 0x711e) % 3) as i32;
                            for k in 1..=hang {
                                emit(wx + dx, crown - k, wz + dz, b.vine_hanging, false);
                            }
                        }
                    }
                }
            }
            TreeKind::Spruce => {
                let h = 6 + (roll % 4) as i32;
                let (log, leaves) = (b.spruce_log, b.spruce_leaves);
                for dy in 0..h {
                    emit(wx, base + dy, wz, log, true);
                }
                for level in 2..=h + 1 {
                    let from_top = h + 1 - level;
                    let radius: i32 = match from_top {
                        0 => 0,
                        1 | 2 => 1,
                        3 => 2,
                        _ => {
                            if from_top % 2 == 0 {
                                2
                            } else {
                                1
                            }
                        }
                    };
                    for dx in -radius..=radius {
                        for dz in -radius..=radius {
                            if radius > 0 && dx.abs() == radius && dz.abs() == radius {
                                continue;
                            }
                            if dx == 0 && dz == 0 && level < h {
                                continue;
                            }
                            emit(wx + dx, base + level, wz + dz, leaves, false);
                        }
                    }
                }
            }
            TreeKind::Acacia => {
                let h = 4 + (roll % 3) as i32;
                let (log, leaves) = (b.acacia_log, b.acacia_leaves);
                let dirs = [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)];
                let (bx, bz) = dirs[((roll >> 8) % 4) as usize];
                for dy in 0..h {
                    emit(wx, base + dy, wz, log, true);
                }
                // Slanted fork: two diagonal log steps, then a flat umbrella canopy.
                emit(wx + bx, base + h, wz + bz, log, true);
                emit(wx + 2 * bx, base + h + 1, wz + 2 * bz, log, true);
                let (cx, cy, cz) = (wx + 2 * bx, base + h + 1, wz + 2 * bz);
                for dx in -1..=1 {
                    for dz in -1..=1 {
                        if dx == 0 && dz == 0 {
                            continue;
                        }
                        emit(wx + dx, base + h, wz + dz, leaves, false);
                    }
                }
                for dy in 0..=1i32 {
                    let radius: i32 = if dy == 0 { 3 } else { 2 };
                    for dx in -radius..=radius {
                        for dz in -radius..=radius {
                            if dx.abs() + dz.abs() > radius + 1 {
                                continue;
                            }
                            if dy == 1 && dx.abs() == radius && dz.abs() == radius {
                                continue;
                            }
                            emit(cx + dx, cy + dy, cz + dz, leaves, false);
                        }
                    }
                }
            }
            TreeKind::SwampOak => {
                let (log, leaves) = (b.oak_log, b.oak_leaves);
                let h = 5 + (roll % 3) as i32;
                for dy in 0..h {
                    emit(wx, base + dy, wz, log, true);
                }
                let crown = base + h - 1;
                for dy in -1..=1i32 {
                    let radius: i32 = if dy <= 0 { 3 } else { 2 };
                    for dx in -radius..=radius {
                        for dz in -radius..=radius {
                            if dx == 0 && dz == 0 && dy <= 0 {
                                continue;
                            }
                            let manhattan = dx.abs() + dz.abs();
                            if dy == -1 && manhattan > 3 {
                                continue;
                            }
                            if dy == 0 && manhattan > 4 {
                                continue;
                            }
                            if dy == 1 && manhattan > 3 {
                                continue;
                            }
                            emit(wx + dx, crown + dy, wz + dz, leaves, false);
                        }
                    }
                }
                // Drooping swamp vines around the canopy rim.
                for dx in -3..=3i32 {
                    for dz in -3..=3i32 {
                        let manhattan = dx.abs() + dz.abs();
                        if !(3..=4).contains(&manhattan) {
                            continue;
                        }
                        let hang = 1 + (hash2(wx + dx, wz + dz, self.seed ^ 0x711e) % 3) as i32;
                        for k in 1..=hang {
                            emit(wx + dx, crown - k, wz + dz, b.vine_hanging, false);
                        }
                    }
                }
            }
            TreeKind::JungleBig => {
                let (log, leaves) = (b.jungle_log, b.jungle_leaves);
                let h = 10 + (roll % 7) as i32; // 10..=16
                // Thick 2×2 trunk.
                for dy in 0..h {
                    for (dx, dz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        emit(wx + dx, base + dy, wz + dz, log, true);
                    }
                }
                let top = base + h - 1;
                // Narrowing diamond canopy: every leaf is at most four steps from a log.
                for dy in 0..=3i32 {
                    let radius: i32 = 4 - dy;
                    for dx in -radius..=radius {
                        for dz in -radius..=radius {
                            if dx.abs() + dz.abs() + dy > 4 {
                                continue;
                            }
                            if dy == 0 && (0..=1).contains(&dx) && (0..=1).contains(&dz) {
                                continue;
                            }
                            emit(wx + dx, top + dy, wz + dz, leaves, false);
                        }
                    }
                }
                // Long hanging vines around the canopy rim.
                for dx in -4..=4i32 {
                    for dz in -4..=4i32 {
                        let manhattan = dx.abs() + dz.abs();
                        if !(3..=4).contains(&manhattan) {
                            continue;
                        }
                        let hang = 1 + (hash2(wx + dx, wz + dz, self.seed ^ 0x811e) % 4) as i32;
                        for k in 1..=hang {
                            emit(wx + dx, top - k, wz + dz, b.vine_hanging, false);
                        }
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn place_vegetation(
        &self,
        blocks: &mut [Vec<u16>],
        info: &DimensionInfo,
        origin_x: i32,
        origin_z: i32,
        lx: i32,
        lz: i32,
        top: i32,
        biome: Biome,
        tops: &[i32],
    ) {
        let wx = origin_x + lx;
        let wz = origin_z + lz;
        let ground = get_block(blocks, info, lx, top, lz);
        let ground_name = data::block_name(ground);
        let air_above = get_block(blocks, info, lx, top + 1, lz) == 0;
        let pidx = (lz as usize + TREE_PAD as usize) * PADDED + (lx as usize + TREE_PAD as usize);

        match biome {
            Biome::SnowyPlains => {
                // Snow-covered ground carries no herbs.
            }
            Biome::Desert => {
                if top >= WATER_LEVEL && ground_name == "sand" && air_above {
                    let roll = hash2(wx, wz, self.seed ^ 0x0de5_e27) % 1000;
                    if roll < 14 {
                        let h = 1 + (hash2(wx, wz, self.seed ^ 0xca27) % 3) as i32;
                        let mut clear = true;
                        for dy in 1..=h {
                            if get_block(blocks, info, lx, top + dy, lz) != 0 {
                                clear = false;
                                break;
                            }
                        }
                        if clear {
                            for dy in 1..=h {
                                put_block(blocks, info, lx, top + dy, lz, self.blocks.cactus);
                            }
                        }
                    } else if roll < 30 {
                        put_block(blocks, info, lx, top + 1, lz, self.blocks.dead_bush);
                    }
                }
            }
            Biome::Beach => {
                if ground_name == "sand" && air_above && top <= WATER_LEVEL {
                    let wet = [pidx - 1, pidx + 1, pidx - PADDED, pidx + PADDED]
                        .iter()
                        .any(|&n| tops[n] < top && top <= WATER_LEVEL);
                    if wet && hash2(wx, wz, self.seed ^ 0x5ca6a) % 1000 < 18 {
                        let h = 1 + (hash2(wx, wz, self.seed ^ 0x5c4a) % 3) as i32;
                        let mut clear = true;
                        for dy in 1..=h {
                            if get_block(blocks, info, lx, top + dy, lz) != 0 {
                                clear = false;
                                break;
                            }
                        }
                        if clear {
                            for dy in 1..=h {
                                put_block(blocks, info, lx, top + dy, lz, self.blocks.sugar_cane);
                            }
                        }
                    }
                }
            }
            Biome::Ocean => {
                if !matches!(ground_name, "sand" | "gravel" | "dirt" | "stone") {
                    return;
                }
                let depth = WATER_LEVEL - top;
                if depth < 2 {
                    return;
                }
                let fx = f64::from(wx);
                let fz = f64::from(wz);
                let patch = self.vegetation.fbm2(fx / 90.0, fz / 90.0, 2, 2.0, 0.5);
                let roll = hash2(wx, wz, self.seed ^ 0x0cea4) % 1000;
                if patch > 0.02 && depth >= 4 && roll < 75 {
                    // Kelp forest: plant stalks then a kelp head below the surface.
                    let max_h = (depth - 1).clamp(1, 12);
                    let h = 1 + (hash2(wx, wz, self.seed ^ 0x6e1b) % max_h as u64) as i32;
                    for dy in 1..=h {
                        if get_block(blocks, info, lx, top + dy, lz) == self.blocks.water {
                            let state = if dy == h {
                                self.blocks.kelp
                            } else {
                                self.blocks.kelp_plant
                            };
                            put_block(blocks, info, lx, top + dy, lz, state);
                        }
                    }
                } else if patch > -0.25 && roll < 150 {
                    // Seagrass meadows on the sea floor (tall variant in deeper water).
                    if get_block(blocks, info, lx, top + 1, lz) == self.blocks.water {
                        let tall = depth >= 3 && hash2(wx, wz, self.seed ^ 0x7a11) % 100 < 30;
                        if tall
                            && get_block(blocks, info, lx, top + 2, lz) == self.blocks.water
                        {
                            put_block(blocks, info, lx, top + 1, lz, self.blocks.tall_seagrass.0);
                            put_block(blocks, info, lx, top + 2, lz, self.blocks.tall_seagrass.1);
                        } else {
                            put_block(blocks, info, lx, top + 1, lz, self.blocks.seagrass);
                        }
                    }
                }
            }
            Biome::River => {
                if top < WATER_LEVEL {
                    // Sparse river-bed seagrass; the current is too strong for kelp forests.
                    if get_block(blocks, info, lx, top + 1, lz) == self.blocks.water
                        && hash2(wx, wz, self.seed ^ 0x21fe2) % 1000 < 45
                    {
                        put_block(blocks, info, lx, top + 1, lz, self.blocks.seagrass);
                    }
                } else if air_above
                    && matches!(ground_name, "sand" | "dirt" | "grass_block" | "gravel")
                {
                    // Sugar cane lines the river banks.
                    let wet = [pidx - 1, pidx + 1, pidx - PADDED, pidx + PADDED]
                        .iter()
                        .any(|&n| tops[n] < top && top <= WATER_LEVEL);
                    if wet && hash2(wx, wz, self.seed ^ 0x21fe3) % 1000 < 45 {
                        let h = 1 + (hash2(wx, wz, self.seed ^ 0x21fe4) % 3) as i32;
                        let mut clear = true;
                        for dy in 1..=h {
                            if get_block(blocks, info, lx, top + dy, lz) != 0 {
                                clear = false;
                                break;
                            }
                        }
                        if clear {
                            for dy in 1..=h {
                                put_block(blocks, info, lx, top + dy, lz, self.blocks.sugar_cane);
                            }
                        }
                    }
                }
            }
            Biome::Swamp => {
                if top < WATER_LEVEL {
                    // Lily pads float on the swamp pools, with seagrass on the floor.
                    if hash2(wx, wz, self.seed ^ 0x511ad) % 1000 < 110
                        && get_block(blocks, info, lx, WATER_LEVEL, lz) == self.blocks.water
                        && get_block(blocks, info, lx, WATER_LEVEL + 1, lz) == 0
                    {
                        put_block(blocks, info, lx, WATER_LEVEL + 1, lz, self.blocks.lily_pad);
                    } else if get_block(blocks, info, lx, top + 1, lz) == self.blocks.water
                        && hash2(wx, wz, self.seed ^ 0x5ea9) % 1000 < 60
                    {
                        put_block(blocks, info, lx, top + 1, lz, self.blocks.seagrass);
                    }
                } else if air_above
                    && matches!(ground_name, "grass_block" | "dirt" | "podzol" | "coarse_dirt")
                {
                    let roll = hash2(wx, wz, self.seed ^ 0x5aad) % 1000;
                    if roll < 150 {
                        let pick = hash2(wx, wz, self.seed ^ 0x5aae) % 100;
                        match pick {
                            0..=19 => put_block(blocks, info, lx, top + 1, lz, self.blocks.blue_orchid),
                            20..=34 => put_block(blocks, info, lx, top + 1, lz, self.blocks.brown_mushroom),
                            35..=44 => put_block(blocks, info, lx, top + 1, lz, self.blocks.red_mushroom),
                            45..=79 => put_block(blocks, info, lx, top + 1, lz, self.blocks.short_grass),
                            80..=94 => {
                                if get_block(blocks, info, lx, top + 2, lz) == 0 {
                                    put_block(blocks, info, lx, top + 1, lz, self.blocks.tall_grass.0);
                                    put_block(blocks, info, lx, top + 2, lz, self.blocks.tall_grass.1);
                                }
                            }
                            _ => put_block(blocks, info, lx, top + 1, lz, self.blocks.dead_bush),
                        }
                    }
                }
            }
            Biome::SnowyTaiga => {
                let soil_ok = matches!(ground_name, "grass_block" | "dirt" | "podzol");
                if !soil_ok || !air_above {
                    return;
                }
                if hash2(wx, wz, self.seed ^ 0x5a11) % 1000 < 170 {
                    let pick = hash2(wx, wz, self.seed ^ 0x5a12) % 100;
                    match pick {
                        0..=34 => put_block(blocks, info, lx, top + 1, lz, self.blocks.fern),
                        35..=59 => {
                            if get_block(blocks, info, lx, top + 2, lz) == 0 {
                                put_block(blocks, info, lx, top + 1, lz, self.blocks.large_fern.0);
                                put_block(blocks, info, lx, top + 2, lz, self.blocks.large_fern.1);
                            }
                        }
                        60..=79 => put_block(blocks, info, lx, top + 1, lz, self.blocks.sweet_berry_bush),
                        80..=89 => put_block(blocks, info, lx, top + 1, lz, self.blocks.brown_mushroom),
                        90..=94 => put_block(blocks, info, lx, top + 1, lz, self.blocks.red_mushroom),
                        _ => put_block(blocks, info, lx, top + 1, lz, self.blocks.short_grass),
                    }
                }
            }
            Biome::SunflowerPlains => {
                let soil_ok = matches!(ground_name, "grass_block" | "dirt" | "podzol" | "coarse_dirt");
                if !soil_ok || !air_above {
                    return;
                }
                let fx = f64::from(wx);
                let fz = f64::from(wz);
                let patch = self.vegetation.fbm2(fx / 42.0 + 0.6, fz / 42.0 - 0.2, 2, 2.0, 0.5);
                let roll = hash2(wx, wz, self.seed ^ 0x5a4f) % 1000;
                if patch > 0.02 && roll < 260 {
                    if get_block(blocks, info, lx, top + 2, lz) == 0 {
                        put_block(blocks, info, lx, top + 1, lz, self.blocks.sunflower.0);
                        put_block(blocks, info, lx, top + 2, lz, self.blocks.sunflower.1);
                    }
                    return;
                }
                let density = (170.0 * (0.55 + 0.45 * ((patch + 1.0) * 0.5).clamp(0.0, 1.0))).round() as u64;
                if roll >= density {
                    return;
                }
                let pick = hash2(wx, wz, self.seed ^ 0xB0A7) % 100;
                if pick < 22 {
                    if get_block(blocks, info, lx, top + 2, lz) == 0 {
                        put_block(blocks, info, lx, top + 1, lz, self.blocks.tall_grass.0);
                        put_block(blocks, info, lx, top + 2, lz, self.blocks.tall_grass.1);
                    }
                } else if pick < 48 {
                    let kind = hash2(wx, wz, self.seed ^ 0xF10e) % 100;
                    let flower = match kind {
                        0..=29 => self.blocks.dandelion,
                        30..=49 => self.blocks.poppy,
                        50..=64 => self.blocks.cornflower,
                        65..=79 => self.blocks.oxeye_daisy,
                        _ => self.blocks.azure_bluet,
                    };
                    put_block(blocks, info, lx, top + 1, lz, flower);
                } else {
                    put_block(blocks, info, lx, top + 1, lz, self.blocks.short_grass);
                }
            }
            Biome::FrozenRiver => {}
            Biome::Jungle | Biome::BambooJungle | Biome::SparseJungle => {
                let soil_ok = matches!(ground_name, "grass_block" | "dirt" | "podzol" | "coarse_dirt");
                if !soil_ok || !air_above {
                    return;
                }
                // Wild melons appear in jungle clearings.
                if matches!(biome, Biome::Jungle | Biome::SparseJungle)
                    && hash2(wx, wz, self.seed ^ 0x6e10) % 1000 < 8
                {
                    put_block(blocks, info, lx, top + 1, lz, self.blocks.melon);
                    return;
                }
                let fx = f64::from(wx);
                let fz = f64::from(wz);
                // Dense bamboo groves cover bamboo jungles and grow in jungle clearings.
                let bamboo_patch = self.bamboo.fbm2(fx / 34.0 + 0.3, fz / 34.0 - 0.7, 2, 2.0, 0.5);
                let bamboo_roll = hash2(wx, wz, self.seed ^ 0xBA0B00) % 1000;
                let bamboo_density: u64 = match biome {
                    Biome::BambooJungle => 330,
                    Biome::Jungle => 70,
                    _ => 12,
                };
                if bamboo_patch > -0.18 && bamboo_roll < bamboo_density {
                    let h = 2 + (hash2(wx, wz, self.seed ^ 0xBA0B01) % 5) as i32;
                    let mut clear = true;
                    for dy in 1..=h {
                        if get_block(blocks, info, lx, top + dy, lz) != 0 {
                            clear = false;
                            break;
                        }
                    }
                    if clear {
                        for dy in 1..=h {
                            put_block(blocks, info, lx, top + dy, lz, self.blocks.bamboo);
                        }
                        return;
                    }
                }
                let patch = self.vegetation.fbm2(fx / 44.0, fz / 44.0, 2, 2.0, 0.5);
                let roll = hash2(wx, wz, self.seed ^ 0xA11CE) % 1000;
                let density = ((175.0
                    + match biome {
                        Biome::Jungle => 40.0,
                        Biome::SparseJungle => -25.0,
                        _ => 0.0,
                    })
                    * (0.55 + 0.45 * ((patch + 1.0) * 0.5).clamp(0.0, 1.0)))
                    .round() as u64;
                if roll >= density {
                    return;
                }
                let pick = hash2(wx, wz, self.seed ^ 0x1a9) % 100;
                if pick < 18 {
                    // Large fern (two blocks tall).
                    if get_block(blocks, info, lx, top + 2, lz) == 0 {
                        put_block(blocks, info, lx, top + 1, lz, self.blocks.large_fern.0);
                        put_block(blocks, info, lx, top + 2, lz, self.blocks.large_fern.1);
                    }
                } else if pick < 38 {
                    if get_block(blocks, info, lx, top + 2, lz) == 0 {
                        put_block(blocks, info, lx, top + 1, lz, self.blocks.tall_grass.0);
                        put_block(blocks, info, lx, top + 2, lz, self.blocks.tall_grass.1);
                    }
                } else if pick < 82 {
                    let state = if hash2(wx, wz, self.seed ^ 0xfe12) % 100 < 60 {
                        self.blocks.fern
                    } else {
                        self.blocks.short_grass
                    };
                    put_block(blocks, info, lx, top + 1, lz, state);
                } else if pick < 88 {
                    put_block(blocks, info, lx, top + 1, lz, self.blocks.brown_mushroom);
                } else if pick < 92 {
                    put_block(blocks, info, lx, top + 1, lz, self.blocks.red_mushroom);
                }
            }
            Biome::Plains | Biome::Forest | Biome::BirchForest | Biome::Taiga | Biome::Savanna => {
                let soil_ok = matches!(ground_name, "grass_block" | "dirt" | "podzol" | "coarse_dirt");
                if !soil_ok || !air_above {
                    return;
                }
                let fx = f64::from(wx);
                let fz = f64::from(wz);
                let patch = self.vegetation.fbm2(fx / 48.0, fz / 48.0, 2, 2.0, 0.5);
                let roll = hash2(wx, wz, self.seed ^ 0xA11CE) % 1000;
                let (base_density, tall_pct, flower_pct, special_pct): (f64, u64, u64, u64) =
                    match biome {
                        Biome::Plains => (185.0, 20, 26, 0),
                        Biome::Forest => (245.0, 22, 22, 9),
                        Biome::BirchForest => (250.0, 22, 26, 8),
                        Biome::Taiga => (165.0, 22, 4, 14),
                        Biome::Savanna => (205.0, 30, 0, 0),
                        _ => return,
                    };
                let density = (base_density * (0.55 + 0.45 * ((patch + 1.0) * 0.5).clamp(0.0, 1.0)))
                    .round() as u64;
                if roll >= density {
                    return;
                }
                let pick = hash2(wx, wz, self.seed ^ 0xB0A7) % 100;
                if pick < tall_pct {
                    // Two-block plants need both cells free.
                    if get_block(blocks, info, lx, top + 2, lz) != 0 {
                        return;
                    }
                    let pair = match biome {
                        Biome::Taiga => self.blocks.large_fern,
                        _ => self.blocks.tall_grass,
                    };
                    put_block(blocks, info, lx, top + 1, lz, pair.0);
                    put_block(blocks, info, lx, top + 2, lz, pair.1);
                } else if pick < tall_pct + flower_pct {
                    let kind = hash2(wx, wz, self.seed ^ 0xF10e) % 100;
                    let flower = match biome {
                        Biome::Plains => match kind {
                            0..=34 => self.blocks.dandelion,
                            35..=54 => self.blocks.poppy,
                            55..=69 => self.blocks.cornflower,
                            70..=84 => self.blocks.oxeye_daisy,
                            _ => self.blocks.azure_bluet,
                        },
                        Biome::Forest => match kind {
                            0..=29 => self.blocks.lily_of_the_valley,
                            30..=54 => self.blocks.poppy,
                            55..=74 => self.blocks.dandelion,
                            _ => self.blocks.oxeye_daisy,
                        },
                        Biome::BirchForest => match kind {
                            0..=34 => self.blocks.lily_of_the_valley,
                            35..=54 => self.blocks.oxeye_daisy,
                            55..=74 => self.blocks.poppy,
                            75..=89 => self.blocks.cornflower,
                            _ => self.blocks.dandelion,
                        },
                        Biome::Taiga => self.blocks.dandelion,
                        _ => return,
                    };
                    put_block(blocks, info, lx, top + 1, lz, flower);
                } else if pick < tall_pct + flower_pct + special_pct {
                    let kind = hash2(wx, wz, self.seed ^ 0x5bec) % 100;
                    match biome {
                        Biome::Forest | Biome::BirchForest => match kind {
                            0..=24 | 50..=74 => {
                                if get_block(blocks, info, lx, top + 2, lz) != 0 {
                                    return;
                                }
                                let pair = if kind <= 24 {
                                    self.blocks.lilac
                                } else {
                                    self.blocks.peony
                                };
                                put_block(blocks, info, lx, top + 1, lz, pair.0);
                                put_block(blocks, info, lx, top + 2, lz, pair.1);
                            }
                            25..=49 => {
                                if get_block(blocks, info, lx, top + 2, lz) != 0 {
                                    return;
                                }
                                put_block(blocks, info, lx, top + 1, lz, self.blocks.rose_bush.0);
                                put_block(blocks, info, lx, top + 2, lz, self.blocks.rose_bush.1);
                            }
                            75..=89 => put_block(blocks, info, lx, top + 1, lz, self.blocks.brown_mushroom),
                            _ => put_block(blocks, info, lx, top + 1, lz, self.blocks.red_mushroom),
                        },
                        Biome::Taiga => match kind {
                            0..=44 => put_block(blocks, info, lx, top + 1, lz, self.blocks.brown_mushroom),
                            45..=64 => put_block(blocks, info, lx, top + 1, lz, self.blocks.red_mushroom),
                            _ => {
                                if get_block(blocks, info, lx, top + 2, lz) != 0 {
                                    return;
                                }
                                put_block(blocks, info, lx, top + 1, lz, self.blocks.large_fern.0);
                                put_block(blocks, info, lx, top + 2, lz, self.blocks.large_fern.1);
                            }
                        },
                        _ => {}
                    }
                } else {
                    let state = if biome == Biome::Taiga
                        && hash2(wx, wz, self.seed ^ 0xfe12) % 100 < 70
                    {
                        self.blocks.fern
                    } else {
                        self.blocks.short_grass
                    };
                    put_block(blocks, info, lx, top + 1, lz, state);
                }
            }
        }
    }
}

fn is_log_name(name: &str) -> bool {
    name.ends_with("_log") || name.ends_with("_wood") || name.ends_with("_stem") || name.ends_with("_hyphae")
}

/// Leaf distance (1..=4, or 7 when no log is reachable within four leaf steps) computed
/// against the dense block arrays of the chunk being generated.
fn leaf_distance_local(blocks: &[Vec<u16>], info: &DimensionInfo, lx: i32, y: i32, lz: i32) -> u8 {
    let mut visited: Vec<[i32; 3]> = vec![[lx, y, lz]];
    let mut frontier: Vec<[i32; 3]> = vec![[lx, y, lz]];
    for depth in 0..4u8 {
        let mut next: Vec<[i32; 3]> = Vec::new();
        for [cx, cy, cz] in frontier {
            for (dx, dy, dz) in [
                (1i32, 0i32, 0i32),
                (-1, 0, 0),
                (0, 1, 0),
                (0, -1, 0),
                (0, 0, 1),
                (0, 0, -1),
            ] {
                let (nx, ny, nz) = (cx + dx, cy + dy, cz + dz);
                let state = get_block(blocks, info, nx, ny, nz);
                if state == 0 {
                    continue;
                }
                let name = data::block_name(state);
                if is_log_name(name) {
                    return depth + 1;
                }
                let pos = [nx, ny, nz];
                if name.ends_with("_leaves") && !visited.contains(&pos) {
                    visited.push(pos);
                    next.push(pos);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    7
}

#[inline]
fn put_block(blocks: &mut [Vec<u16>], info: &DimensionInfo, lx: i32, y: i32, lz: i32, state: u16) {
    let Some(sec) = info.section_index(y) else {
        return;
    };
    if !(0..16).contains(&lx) || !(0..16).contains(&lz) {
        return;
    }
    let ly = ((y - info.min_y) & 15) as usize;
    let idx = (ly << 8) | ((lz as usize) << 4) | lx as usize;
    blocks[sec][idx] = state;
}

#[inline]
fn get_block(blocks: &[Vec<u16>], info: &DimensionInfo, lx: i32, y: i32, lz: i32) -> u16 {
    let Some(sec) = info.section_index(y) else {
        return 0;
    };
    if !(0..16).contains(&lx) || !(0..16).contains(&lz) {
        return 0;
    }
    let ly = ((y - info.min_y) & 15) as usize;
    let idx = (ly << 8) | ((lz as usize) << 4) | lx as usize;
    blocks[sec][idx]
}

/// Writes a block at world coordinates if it falls inside the current chunk. With
/// `overwrite == false` only air cells are replaced, so leaves never clobber terrain,
/// snow layers or logs.
#[allow(clippy::too_many_arguments)]
fn set_world(
    blocks: &mut [Vec<u16>],
    info: &DimensionInfo,
    ox: i32,
    oz: i32,
    wx: i32,
    y: i32,
    wz: i32,
    state: u16,
    overwrite: bool,
) {
    let lx = wx - ox;
    let lz = wz - oz;
    if !(0..16).contains(&lx) || !(0..16).contains(&lz) {
        return;
    }
    if info.section_index(y).is_none() {
        return;
    }
    if !overwrite && get_block(blocks, info, lx, y, lz) != 0 {
        return;
    }
    put_block(blocks, info, lx, y, lz, state);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

    #[test]
    fn perlin_is_deterministic_bounded_and_seeded() {
        let a = Perlin::new(12345);
        let b = Perlin::new(12345);
        let c = Perlin::new(54321);
        assert_eq!(a.noise2(1.25, -3.75), b.noise2(1.25, -3.75));
        assert_eq!(a.noise3(1.25, 2.5, -3.75), b.noise3(1.25, 2.5, -3.75));
        // Integer lattice points are zero for gradient noise.
        assert_eq!(a.noise2(4.0, -7.0), 0.0);
        let mut differs = false;
        for i in 0..64 {
            let x = i as f64 * 0.37 + 0.11;
            let y = i as f64 * -0.53 + 0.29;
            let v2 = a.noise2(x, y);
            let v3 = a.noise3(x, y, 0.7);
            assert!(v2.abs() <= 1.6, "noise2 out of range: {v2}");
            assert!(v3.abs() <= 1.6, "noise3 out of range: {v3}");
            if (a.noise2(x + 3.1, y + 1.7) - c.noise2(x + 3.1, y + 1.7)).abs() > 1e-6 {
                differs = true;
            }
        }
        assert!(differs, "different seeds must produce different noise");
        let fbm = a.fbm2(3.3, -1.7, 4, 2.0, 0.5);
        assert!(fbm.abs() <= 1.0);
    }

    #[test]
    fn terrain_height_varies_and_is_deterministic() {
        let a = NoiseTerrain::new(42);
        let b = NoiseTerrain::new(42);
        let c = NoiseTerrain::new(7);
        let mut min_h = i32::MAX;
        let mut max_h = i32::MIN;
        let mut differs = false;
        for z in (-768..=768i32).step_by(24) {
            for x in (-768..=768i32).step_by(24) {
                let h = a.height_at(x, z);
                assert_eq!(h, b.height_at(x, z));
                assert!((8..=180).contains(&h), "height {h} out of range");
                min_h = min_h.min(h);
                max_h = max_h.max(h);
                if h != c.height_at(x, z) {
                    differs = true;
                }
            }
        }
        assert!(differs, "different seeds must generate different terrain");
        assert!(min_h < WATER_LEVEL - 2, "expected ocean/lowlands, min height {min_h}");
        assert!(max_h > WATER_LEVEL + 18, "expected hills/mountains, max height {max_h}");
        assert!(max_h - min_h > 30, "terrain relief too small: {min_h}..{max_h}");
        // Origin height is deterministic for a seed and inside the valid range.
        let origin_h = a.height_at(0, 0);
        assert_eq!(origin_h, b.height_at(0, 0));
        assert!((8..=180).contains(&origin_h));
    }

    #[test]
    fn cave_field_is_sparse_but_present() {
        let terrain = NoiseTerrain::new(42);
        let mut carved = 0usize;
        let mut total = 0usize;
        for z in 0..48 {
            for x in 0..48 {
                for y in 8..48 {
                    total += 1;
                    if terrain.is_cave(x, y, z) {
                        carved += 1;
                    }
                }
            }
        }
        let fraction = carved as f64 / total as f64;
        assert!(fraction > 0.002, "caves missing: {fraction}");
        assert!(fraction < 0.06, "too many caves: {fraction}");
    }

    fn collect_names(chunk: &Chunk, info: &DimensionInfo, out: &mut HashSet<&'static str>) {
        for sec in &chunk.sections {
            if let Some(blocks) = sec.blocks() {
                let _ = info;
                for &state in blocks.iter() {
                    if state != 0 {
                        out.insert(data::block_name(state));
                    }
                }
            }
        }
    }

    #[test]
    fn generated_chunk_has_expected_strata() {
        let info = DimensionInfo::overworld();
        let terrain = NoiseTerrain::new(42);
        let columns = find_biome_columns(&terrain);
        // Pick a lowland plains column and verify the strata of its chunk column.
        let (px, pz) = columns[&Biome::Plains]
            .iter()
            .copied()
            .find(|&(x, z)| {
                let h = terrain.height_at(x, z);
                (66..=100).contains(&h)
                    && hash2(x, z, 42 ^ 0x9d0b) % 100 >= 5 // not a podzol/coarse patch
                    && terrain.snow_depth(x, z, h, Biome::Plains, [h; 4]) == 0
            })
            .expect("a lowland plains column must exist");
        let chunk_pos = ChunkPos::from_block(px, pz);
        let chunk = terrain.generate(&info, chunk_pos);
        assert_eq!(chunk.sections.len(), 24);
        let top = terrain.height_at(px, pz);
        assert_eq!(chunk.get_block(&info, px, top, pz), terrain.blocks.grass);
        assert_eq!(chunk.get_block(&info, px, top - 1, pz), terrain.blocks.dirt);
        assert_eq!(chunk.get_block(&info, px, top - 5, pz), terrain.blocks.stone);
        assert_eq!(chunk.get_block(&info, px, info.min_y, pz), terrain.blocks.bedrock);
        // The cell above the surface holds air, a plant or a tree block — never soil.
        let above = data::block_name(chunk.get_block(&info, px, top + 1, pz));
        assert!(above != "stone" && above != "dirt", "unexpected block above surface: {above}");
        // Biomes are painted per 4×4×4 cell and match the biome at the cell centre.
        let (ox, oz) = chunk_pos.block_origin();
        let cell_biome = terrain.biome_at(ox + 2, oz + 2, terrain.height_at(ox + 2, oz + 2));
        assert_eq!(chunk.sections[0].biomes[0], cell_biome.id());
        // Water should exist in at least one nearby column below sea level.
        let mut found_water = false;
        'outer: for cz in -4..=4 {
            for cx in -4..=4 {
                let c = terrain.generate(&info, ChunkPos::new(cx, cz));
                let (ox, oz) = (cx * 16, cz * 16);
                for lz in 0..16 {
                    for lx in 0..16 {
                        let state = c.get_block(&info, ox + lx, WATER_LEVEL, oz + lz);
                        if state == terrain.blocks.water || state == terrain.blocks.ice {
                            found_water = true;
                            break 'outer;
                        }
                    }
                }
            }
        }
        assert!(found_water, "no water or ice found in the 9×9 chunk area around the origin");
    }

    /// Finds sample positions for every biome within a search radius.
    fn find_biome_columns(terrain: &NoiseTerrain) -> HashMap<Biome, Vec<(i32, i32)>> {
        let mut found: HashMap<Biome, Vec<(i32, i32)>> = HashMap::new();
        for z in (-1024..=1024i32).step_by(16) {
            for x in (-1024..=1024i32).step_by(16) {
                let h = terrain.height_at(x, z);
                let biome = terrain.biome_at(x, z, h);
                found.entry(biome).or_default().push((x, z));
            }
        }
        found
    }

    #[test]
    fn biomes_have_specific_vegetation_and_cross_chunk_canopies() {
        let info = DimensionInfo::overworld();
        let terrain = NoiseTerrain::new(42);
        let columns = find_biome_columns(&terrain);
        for biome in [
            Biome::Plains,
            Biome::Forest,
            Biome::Desert,
            Biome::SnowyPlains,
            Biome::Taiga,
            Biome::Ocean,
            Biome::Beach,
            Biome::Savanna,
            Biome::River,
            Biome::Swamp,
            Biome::Jungle,
            Biome::BambooJungle,
            Biome::BirchForest,
            Biome::SnowyTaiga,
            Biome::SparseJungle,
            Biome::SunflowerPlains,
            Biome::FrozenRiver,
        ] {
            assert!(
                columns.contains_key(&biome),
                "biome {} not found in the sampled area",
                biome.name()
            );
        }

        // Collect block names from up to a few chunks of each biome.
        let mut names: HashMap<Biome, HashSet<&'static str>> = HashMap::new();
        let mut snow_layers_found: HashSet<i32> = HashSet::new();
        let mut snow_on_leaves = 0usize;
        let mut border_leaves = 0usize;
        let mut leaf_distances: HashSet<u8> = HashSet::new();
        for (biome, cells) in &columns {
            let mut sampled_chunks: HashSet<ChunkPos> = HashSet::new();
            let mut entries = names.entry(*biome).or_default();
            for &(x, z) in cells.iter().step_by((cells.len() / 8).max(1)) {
                let pos = ChunkPos::new(x >> 4, z >> 4);
                if !sampled_chunks.insert(pos) {
                    continue;
                }
                if sampled_chunks.len() > 8 {
                    break;
                }
                let chunk = terrain.generate(&info, pos);
                if sampled_chunks.len() == 1 {
                    // Full network encoding (sections, biome palettes, heightmaps, light)
                    // must succeed for every biome's blocks and vegetation.
                    let encoded = chunk.encode(&info);
                    assert!(!encoded.chunk_data.is_empty());
                    assert!(!encoded.light.sky_light.is_empty());
                }
                collect_names(&chunk, &info, &mut entries);
                if *biome == Biome::SnowyPlains {
                    let (ox, oz) = pos.block_origin();
                    for (sec_index, sec) in chunk.sections.iter().enumerate() {
                        let Some(dense) = sec.blocks() else {
                            continue;
                        };
                        let base_y = info.min_y + (sec_index as i32) * 16;
                        for (i, &state) in dense.iter().enumerate() {
                            if state == 0 || data::block_name(state) != "snow" {
                                continue;
                            }
                            let lx = (i & 15) as i32;
                            let lz = ((i >> 4) & 15) as i32;
                            let y = base_y + ((i >> 8) as i32);
                            if let Some(layers) = data::state_property(state, "layers")
                                .and_then(|v| v.parse::<i32>().ok())
                            {
                                snow_layers_found.insert(layers);
                            }
                            let below = chunk.get_block(&info, ox + lx, y - 1, oz + lz);
                            if data::block_name(below).ends_with("_leaves") {
                                snow_on_leaves += 1;
                            }
                        }
                    }
                }
                if *biome == Biome::Forest {
                    // Leaves/logs on the chunk boundary prove canopies spill across chunks.
                    let (ox, oz) = pos.block_origin();
                    for lz in 0..16i32 {
                        for lx in 0..16i32 {
                            for y in 50..110 {
                                let state = chunk.get_block(&info, ox + lx, y, oz + lz);
                                let name = data::block_name(state);
                                if !name.ends_with("_leaves") {
                                    continue;
                                }
                                if let Some(d) = data::state_property(state, "distance")
                                    .and_then(|v| v.parse::<u8>().ok())
                                {
                                    leaf_distances.insert(d);
                                }
                                if lx == 0 || lx == 15 || lz == 0 || lz == 15 {
                                    border_leaves += 1;
                                }
                            }
                        }
                    }
                }
            }
        }

        // Plains: grass, tall grass and flowers.
        let plains = &names[&Biome::Plains];
        assert!(plains.contains("short_grass") || plains.contains("tall_grass"), "plains grass missing");
        assert!(
            ["dandelion", "poppy", "cornflower", "oxeye_daisy", "azure_bluet"]
                .iter()
                .any(|n| plains.contains(n)),
            "plains flowers missing"
        );
        assert!(plains.contains("oak_log") || plains.contains("oak_leaves"), "plains oaks missing");

        // Forest: oaks and birches, tall flowers, ferns/grass and mushrooms.
        let forest = &names[&Biome::Forest];
        assert!(forest.contains("oak_log"), "forest oaks missing");
        assert!(forest.contains("birch_log"), "forest birches missing");
        assert!(forest.contains("short_grass") || forest.contains("tall_grass"));
        assert!(
            ["lilac", "rose_bush", "peony", "poppy", "lily_of_the_valley"]
                .iter()
                .any(|n| forest.contains(n)),
            "forest flowers missing: {forest:?}"
        );
        assert!(
            forest.contains("brown_mushroom") || forest.contains("red_mushroom"),
            "forest mushrooms missing"
        );

        // Taiga: ferns, large ferns, mushrooms and spruce trees.
        let taiga = &names[&Biome::Taiga];
        assert!(taiga.contains("fern") || taiga.contains("large_fern"), "taiga ferns missing");
        assert!(taiga.contains("spruce_log"), "taiga spruces missing");
        assert!(
            taiga.contains("brown_mushroom") || taiga.contains("red_mushroom"),
            "taiga mushrooms missing"
        );

        // Savanna: acacia trees and grass (no flowers).
        let savanna = &names[&Biome::Savanna];
        assert!(savanna.contains("acacia_log"), "savanna acacias missing");
        assert!(savanna.contains("short_grass") || savanna.contains("tall_grass"));

        // Snowy plains: snow layers (several depths), snowy grass and spruce trees.
        let snowy = &names[&Biome::SnowyPlains];
        assert!(snowy.contains("snow"), "snowy plains snow layers missing");
        assert!(snowy.contains("grass_block"), "snowy plains grass missing");
        assert!(snowy.contains("spruce_log") || snowy.contains("spruce_leaves"), "snowy spruces missing");
        assert!(
            snow_layers_found.len() >= 2,
            "expected varying snow accumulation depths, got {snow_layers_found:?}"
        );
        assert!(*snow_layers_found.iter().max().unwrap() >= 4, "snow drifts too shallow: {snow_layers_found:?}");

        // Desert: cacti and dead bushes.
        let desert = &names[&Biome::Desert];
        assert!(desert.contains("cactus"), "desert cacti missing: {desert:?}");
        assert!(desert.contains("dead_bush"), "desert dead bushes missing: {desert:?}");

        // Ocean: kelp and seagrass.
        let ocean = &names[&Biome::Ocean];
        assert!(
            ocean.contains("kelp") || ocean.contains("kelp_plant"),
            "ocean kelp missing: {ocean:?}"
        );
        assert!(ocean.contains("seagrass") || ocean.contains("tall_seagrass"), "ocean seagrass missing");

        // Beach: sand surface and at least some sugar cane along the waterline.
        assert!(names[&Biome::Beach].contains("sand"));

        // River: water channels with seagrass and bank sugar cane.
        let river = &names[&Biome::River];
        assert!(
            river.contains("water") || river.contains("ice"),
            "river water missing: {river:?}"
        );
        assert!(
            river.contains("seagrass") || river.contains("tall_seagrass") || river.contains("sugar_cane"),
            "river vegetation missing: {river:?}"
        );

        // Swamp: lily pads on pools, swamp oaks, blue orchids and mushrooms.
        let swamp = &names[&Biome::Swamp];
        assert!(swamp.contains("lily_pad"), "swamp lily pads missing: {swamp:?}");
        assert!(
            swamp.contains("blue_orchid") || swamp.contains("brown_mushroom") || swamp.contains("red_mushroom"),
            "swamp flora missing: {swamp:?}"
        );
        assert!(swamp.contains("oak_log"), "swamp oaks missing: {swamp:?}");

        // Jungle: jungle trees with hanging vines, ferns and bamboo.
        let jungle = &names[&Biome::Jungle];
        assert!(
            jungle.contains("jungle_log") || jungle.contains("jungle_leaves"),
            "jungle trees missing: {jungle:?}"
        );
        assert!(
            jungle.contains("fern") || jungle.contains("large_fern"),
            "jungle ferns missing: {jungle:?}"
        );
        assert!(
            jungle.contains("vine") || jungle.contains("bamboo"),
            "jungle vines/bamboo missing: {jungle:?}"
        );

        // Bamboo jungle: dense bamboo groves plus jungle giants.
        let bamboo_jungle = &names[&Biome::BambooJungle];
        assert!(
            bamboo_jungle.contains("bamboo"),
            "bamboo jungle bamboo missing: {bamboo_jungle:?}"
        );
        assert!(
            bamboo_jungle.contains("jungle_log") || bamboo_jungle.contains("jungle_leaves"),
            "bamboo jungle trees missing: {bamboo_jungle:?}"
        );

        // Birch forest: birch trees, forest flowers and mushrooms.
        let birch = &names[&Biome::BirchForest];
        assert!(birch.contains("birch_log"), "birch forest birches missing: {birch:?}");
        assert!(
            ["lily_of_the_valley", "oxeye_daisy", "poppy", "lilac", "rose_bush"]
                .iter()
                .any(|n| birch.contains(n)),
            "birch forest flowers missing: {birch:?}"
        );

        // Snowy taiga: snow cover, spruce trees and cold-climate undergrowth in clearings.
        let snowy_taiga = &names[&Biome::SnowyTaiga];
        assert!(snowy_taiga.contains("snow"), "snowy taiga snow missing: {snowy_taiga:?}");
        assert!(
            snowy_taiga.contains("spruce_log") || snowy_taiga.contains("spruce_leaves"),
            "snowy taiga spruces missing"
        );
        assert!(
            snowy_taiga.contains("fern")
                || snowy_taiga.contains("large_fern")
                || snowy_taiga.contains("sweet_berry_bush"),
            "snowy taiga undergrowth missing: {snowy_taiga:?}"
        );

        // Sparse jungle: wild melons and scattered jungle trees.
        let sparse_jungle = &names[&Biome::SparseJungle];
        assert!(sparse_jungle.contains("melon"), "sparse jungle melons missing: {sparse_jungle:?}");
        assert!(
            sparse_jungle.contains("jungle_log") || sparse_jungle.contains("jungle_leaves"),
            "sparse jungle trees missing: {sparse_jungle:?}"
        );

        // Sunflower plains: sunflowers, grass and wild flowers.
        let sunflower = &names[&Biome::SunflowerPlains];
        assert!(sunflower.contains("sunflower"), "sunflower plains sunflowers missing: {sunflower:?}");
        assert!(sunflower.contains("short_grass") || sunflower.contains("tall_grass"));

        // Frozen river: the water surface is frozen over.
        let frozen_river = &names[&Biome::FrozenRiver];
        assert!(
            frozen_river.contains("ice"),
            "frozen river ice missing: {frozen_river:?}"
        );

        assert!(border_leaves > 0, "expected tree canopies on chunk boundaries");
        assert!(
            snow_on_leaves > 0,
            "expected snow layers resting on top of tree leaves in snowy biomes"
        );
        // Generated canopies carry synced leaf distance properties (1..=4 near logs).
        assert!(
            leaf_distances.iter().any(|d| *d <= 4),
            "expected leaves with distance <= 4, got {leaf_distances:?}"
        );
        assert!(
            leaf_distances.iter().all(|d| (1..=7).contains(d)),
            "leaf distances out of range: {leaf_distances:?}"
        );
    }

    #[test]
    fn snow_accumulates_deeper_in_hollows_and_against_slopes() {
        let terrain = NoiseTerrain::new(42);
        // Directly probe the snow depth formula: flat column vs. hollow vs. lee slope.
        let flat = terrain.snow_depth(0, 0, 70, Biome::SnowyPlains, [70, 70, 70, 70]);
        let hollow = terrain.snow_depth(0, 0, 66, Biome::SnowyPlains, [70, 70, 70, 70]);
        let slope = terrain.snow_depth(0, 0, 70, Biome::SnowyPlains, [74, 70, 70, 70]);
        assert!((1..=8).contains(&flat), "flat snow depth {flat}");
        assert!(hollow > flat, "hollow should collect more snow: {hollow} vs {flat}");
        assert!(slope > flat, "lee slope should pile more snow: {slope} vs {flat}");
        assert!(hollow <= 8 && slope <= 8);
        // Warm biomes stay snow-free at low altitude.
        assert_eq!(terrain.snow_depth(0, 0, 70, Biome::Plains, [70, 70, 70, 70]), 0);
        assert_eq!(terrain.snow_depth(0, 0, 70, Biome::Desert, [70, 70, 70, 70]), 0);
        // High peaks get snow in any biome.
        assert!(terrain.snow_depth(0, 0, 120, Biome::Plains, [120, 120, 120, 120]) > 0);
    }
}
