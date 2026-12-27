//! The mutable world: the three vanilla dimensions, chunk loading, deterministic
//! generators (superflat overworld, nether wastes, end island), block access, cached chunk
//! encoding and persistence.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mcs_data as data;
use mcs_nbt::Tag;
use tracing::{debug, warn};

use crate::anvil::{AnvilError, RegionCompression, RegionStorage, chunk_from_nbt, chunk_to_nbt};
use crate::chunk::{BlockEntity, Chunk, ChunkPos, DimensionInfo, EncodedChunk};
use crate::nether::NetherGenerator;
use crate::noise::{NoiseTerrain, TreeKind};
use crate::vanilla::VanillaOverworld;

#[derive(Debug, thiserror::Error)]
pub enum WorldError {
    #[error(transparent)]
    Anvil(#[from] AnvilError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// State persisted next to the region files in `mcsrust.meta`.
#[derive(Debug, Clone, Default)]
struct WorldMeta {
    game_time: i64,
    day_time: i64,
    spawn: Option<(i32, i32, i32)>,
    seed: Option<i64>,
    generator: Option<String>,
    raining: Option<bool>,
    thundering: Option<bool>,
    weather_ticks: Option<i32>,
}

const META_FILE: &str = "mcsrust.meta";

/// Terrain generator used for newly generated overworld chunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GeneratorKind {
    /// Deterministic superflat layers (bedrock, dirt, dirt, grass).
    #[default]
    Flat,
    /// Seeded Perlin-noise terrain with biomes, oceans, beaches, caves and oak trees.
    Noise,
}

impl GeneratorKind {
    /// Parses a generator name (`noise`, `default`, `flat`, `superflat`).
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "flat" | "superflat" => Some(GeneratorKind::Flat),
            "noise" | "default" | "normal" | "overworld" => Some(GeneratorKind::Noise),
            _ => None,
        }
    }

    /// Canonical name written to `mcsrust.meta`.
    pub fn as_str(self) -> &'static str {
        match self {
            GeneratorKind::Flat => "flat",
            GeneratorKind::Noise => "noise",
        }
    }
}

/// Options used when opening a world.
#[derive(Debug, Clone, Copy, Default)]
pub struct WorldOptions {
    /// Generator used when the world has no persisted generator yet.
    pub generator: GeneratorKind,
    /// Seed used when the world has no persisted seed yet; random when `None`.
    pub seed: Option<i64>,
    /// Compression used when writing chunks to region files (`zlib`, `lz4`, `none`).
    pub region_compression: RegionCompression,
}

/// Folds the current time and process id into a random seed.
fn random_seed() -> i64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x1234_5678_9abc_def0);
    let mut state = nanos ^ ((std::process::id() as u64) << 32) ^ 0xd1b5_4a32_d192_ed03;
    state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    (z ^ (z >> 31)) as i64
}

/// Identifies one of the three vanilla dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DimensionKind {
    Overworld,
    Nether,
    End,
}

impl DimensionKind {
    pub const ALL: [DimensionKind; 3] = [DimensionKind::Overworld, DimensionKind::Nether, DimensionKind::End];

    /// Static dimension description as configured by vanilla 26.1.2.
    pub fn info(self) -> DimensionInfo {
        match self {
            DimensionKind::Overworld => DimensionInfo::overworld(),
            DimensionKind::Nether => DimensionInfo::nether(),
            DimensionKind::End => DimensionInfo::end(),
        }
    }

    /// Directory name under `dimensions/minecraft/`.
    pub fn key(self) -> &'static str {
        match self {
            DimensionKind::Overworld => "overworld",
            DimensionKind::Nether => "the_nether",
            DimensionKind::End => "the_end",
        }
    }

    /// Parses a dimension name or alias (`overworld`, `nether`, `the_nether`, `end`, ...).
    pub fn parse(name: &str) -> Option<Self> {
        let name = name.trim().trim_start_matches("minecraft:");
        match name.to_ascii_lowercase().as_str() {
            "overworld" => Some(DimensionKind::Overworld),
            "nether" | "the_nether" => Some(DimensionKind::Nether),
            "end" | "the_end" => Some(DimensionKind::End),
            _ => None,
        }
    }

    /// Default arrival position for dimension travel (overworld uses the world spawn).
    pub fn arrival_position(self) -> (f64, f64, f64) {
        match self {
            DimensionKind::Overworld => (0.5, -60.0, 0.5),
            DimensionKind::Nether => (0.5, 33.0, 0.5),
            DimensionKind::End => (0.5, 64.0, 0.5),
        }
    }
}

/// One loaded dimension: its metadata, chunk cache, region storage and encoded-chunk cache.
pub struct Dimension {
    pub kind: DimensionKind,
    pub info: DimensionInfo,
    pub chunks: HashMap<ChunkPos, Chunk>,
    storage: RegionStorage,
    /// True when no region file existed when the dimension was opened.
    pub is_flat: bool,
    encoded_cache: HashMap<ChunkPos, Arc<EncodedChunk>>,
    pub max_loaded_chunks: usize,
}

/// A multi-dimension world with Anvil-backed stores and deterministic fallback generators.
pub struct World {
    pub dir: PathBuf,
    pub dimensions: HashMap<DimensionKind, Dimension>,
    pub game_time: i64,
    pub day_time: i64,
    pub spawn_x: i32,
    pub spawn_y: i32,
    pub spawn_z: i32,
    /// Unload chunks the server no longer needs once this many are loaded per dimension.
    pub max_loaded_chunks: usize,
    /// Seed used by the noise generator and reported to clients.
    world_seed: i64,
    /// Terrain generator for newly generated overworld chunks.
    pub generator: GeneratorKind,
    /// Precomputed noise fields for the overworld.
    noise: NoiseTerrain,
    /// Vanilla-faithful overworld noise generator (terrain, caves, surface, biomes).
    vanilla: VanillaOverworld,
    /// Vanilla-like terrain generator for the Nether.
    nether: NetherGenerator,
    /// Global weather: precipitation active, thunder active and ticks until the next change.
    pub raining: bool,
    pub thundering: bool,
    pub weather_ticks: i32,
    /// Fire blocks discovered while loading/generating chunks (drained by the server so
    /// their simulated burning resumes).
    pub pending_fire_blocks: Vec<(DimensionKind, i32, i32, i32)>,
}

impl World {
    /// Opens (or creates) a world directory with all three dimensions using the default
    /// options (superflat overworld + persisted seed/generator when present).
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, WorldError> {
        Self::open_with(dir, WorldOptions::default())
    }

    /// Opens (or creates) a world directory with explicit generator/seed options.
    ///
    /// The vanilla 26.1 layout `dimensions/minecraft/<dim>/region` is used; the overworld
    /// also accepts a legacy `region/` directory directly under the world folder. The seed
    /// and generator are persisted in `mcsrust.meta`; once written they take precedence
    /// over `options` on later opens.
    pub fn open_with(dir: impl Into<PathBuf>, options: WorldOptions) -> Result<Self, WorldError> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        let meta = read_meta(&dir);
        let generator = meta
            .generator
            .as_deref()
            .and_then(GeneratorKind::parse)
            .unwrap_or(options.generator);
        let world_seed = meta.seed.or(options.seed).unwrap_or_else(random_seed);

        let mut dimensions = HashMap::new();
        for kind in DimensionKind::ALL {
            let region_dir = if kind == DimensionKind::Overworld {
                let modern = dir.join("dimensions").join("minecraft").join(kind.key()).join("region");
                let legacy = dir.join("region");
                if modern.exists() || !legacy.exists() {
                    modern
                } else {
                    legacy
                }
            } else {
                dir.join("dimensions").join("minecraft").join(kind.key()).join("region")
            };
            let storage = RegionStorage::new_with(region_dir, options.region_compression)?;
            // Fresh superflat worlds report the flat flag to clients; noise worlds never do.
            let is_flat = generator == GeneratorKind::Flat && !storage.has_regions();
            dimensions.insert(
                kind,
                Dimension {
                    kind,
                    info: kind.info(),
                    chunks: HashMap::new(),
                    storage,
                    is_flat,
                    encoded_cache: HashMap::new(),
                    max_loaded_chunks: 2048,
                },
            );
        }
        let (spawn_x, spawn_y, spawn_z) = meta.spawn.unwrap_or((0, -60, 0));
        let mut world = World {
            dir,
            dimensions,
            game_time: meta.game_time,
            day_time: meta.day_time,
            spawn_x,
            spawn_y,
            spawn_z,
            max_loaded_chunks: 2048,
            world_seed,
            generator,
            noise: NoiseTerrain::new(world_seed),
            vanilla: VanillaOverworld::new(world_seed),
            nether: NetherGenerator::new(world_seed),
            raining: meta.raining.unwrap_or(false),
            thundering: meta.thundering.unwrap_or(false),
            weather_ticks: meta.weather_ticks.unwrap_or(12_000),
            pending_fire_blocks: Vec::new(),
        };
        let mut meta_dirty = meta.seed.is_none() || meta.generator.is_none() || meta.spawn.is_none();
        if generator == GeneratorKind::Noise {
            // Noise worlds must spawn on the surface: recompute stale spawn points that
            // end up inside solid rock, water or below the terrain (for example a spawn
            // inherited from a world that was originally superflat).
            let valid = meta
                .spawn
                .is_some_and(|(x, y, z)| world.is_valid_noise_spawn(x, y, z));
            if !valid {
                let (x, y, z) = world.find_noise_spawn();
                world.spawn_x = x;
                world.spawn_y = y;
                world.spawn_z = z;
                meta_dirty = true;
            }
        }
        // Persist the seed/generator/spawn immediately so a fresh world keeps its identity.
        if meta_dirty {
            let _ = world.save_meta();
        }
        Ok(world)
    }

    /// Whether `(x, y, z)` is a safe above-ground spawn on the noise terrain: solid,
    /// non-liquid ground below, with air at the feet and head positions.
    fn is_valid_noise_spawn(&mut self, x: i32, y: i32, z: i32) -> bool {
        let ow = DimensionKind::Overworld;
        let info = self.info(ow).clone();
        if y < 63 || y > info.max_y() - 2 {
            return false;
        }
        let cp = ChunkPos::from_block(x, z);
        self.ensure_chunk(ow, cp);
        let Some(chunk) = self.loaded_chunk(ow, cp) else {
            return false;
        };
        let lx = x.rem_euclid(16);
        let lz = z.rem_euclid(16);
        let below = chunk.get_block(&info, lx, y - 1, lz);
        let feet = chunk.get_block(&info, lx, y, lz);
        let head = chunk.get_block(&info, lx, y + 1, lz);
        data::is_solid(below)
            && !data::is_liquid(below)
            && !data::is_solid(feet)
            && !data::is_liquid(feet)
            && !data::is_solid(head)
            && !data::is_liquid(head)
    }

    /// Finds a safe dry spawn point near the origin on the noise terrain, expanding to the
    /// surrounding chunks when the origin lies in a river, swamp pool or ocean.
    fn find_noise_spawn(&mut self) -> (i32, i32, i32) {
        let ow = DimensionKind::Overworld;
        let info = self.info(ow).clone();
        // Start where vanilla's Climate.findSpawnPosition points (land-biased climate target).
        let (spawn_x, spawn_z) = self.vanilla.find_spawn_xz();
        let center_chunk = ChunkPos::from_block(spawn_x, spawn_z);
        let mut best_any: Option<(i32, i32, i32, i32)> = None;
        for ring in 0..=4i32 {
            let mut best_land: Option<(i32, i32, i32, i64)> = None;
            for cz in -ring..=ring {
                for cx in -ring..=ring {
                    if ring > 0 && cx.abs() != ring && cz.abs() != ring {
                        continue;
                    }
                    let cp = ChunkPos::new(center_chunk.x + cx, center_chunk.z + cz);
                    self.ensure_chunk(ow, cp);
                    let mut local_land: Option<(i32, i32, i32, i64)> = None;
                    let mut local_any: Option<(i32, i32, i32, i32)> = None;
                    if let Some(chunk) = self.loaded_chunk(ow, cp) {
                        let (ox, oz) = (cp.x * 16, cp.z * 16);
                        for lz in 0..16i32 {
                            for lx in 0..16i32 {
                                // Skip non-solid cover (snow, plants, water) to find the ground.
                                let mut y = info.max_y();
                                while y >= info.min_y && !data::is_solid(chunk.get_block(&info, lx, y, lz)) {
                                    y -= 1;
                                }
                                if y < info.min_y {
                                    continue;
                                }
                                let state = chunk.get_block(&info, lx, y, lz);
                                let name = data::block_name(state);
                                if name.ends_with("_log") || name.ends_with("_leaves") {
                                    continue;
                                }
                                let above1 = chunk.get_block(&info, lx, y + 1, lz);
                                let above2 = chunk.get_block(&info, lx, y + 2, lz);
                                let snow_on_top = data::block_name(above1) == "snow";
                                let air_above = (data::is_air(above1) && data::is_air(above2))
                                    || (snow_on_top && data::is_air(above2));
                                if !air_above {
                                    continue;
                                }
                                let spawn_y = if snow_on_top { y + 2 } else { y + 1 };
                                let wx = ox + lx;
                                let wz = oz + lz;
                                if local_any.map_or(true, |(_, _, _, ty)| y > ty) {
                                    local_any = Some((wx, spawn_y, wz, y));
                                }
                                let dry = y >= 63
                                    && matches!(
                                        name,
                                        "grass_block"
                                            | "sand"
                                            | "dirt"
                                            | "stone"
                                            | "snow_block"
                                            | "gravel"
                                            | "podzol"
                                            | "coarse_dirt"
                                    );
                                if dry {
                                    let dx = i64::from(wx - spawn_x);
                                    let dz = i64::from(wz - spawn_z);
                                    let d = dx * dx + dz * dz;
                                    if local_land.map_or(true, |(_, _, _, bd)| d < bd) {
                                        local_land = Some((wx, spawn_y, wz, d));
                                    }
                                }
                            }
                        }
                    }
                    if let Some(candidate) = local_land {
                        if best_land.map_or(true, |(_, _, _, bd)| candidate.3 < bd) {
                            best_land = Some(candidate);
                        }
                    }
                    if let Some((x, y, z, h)) = local_any {
                        if best_any.map_or(true, |(_, _, _, bh)| h > bh) {
                            best_any = Some((x, y, z, h));
                        }
                    }
                }
            }
            if let Some((x, y, z, _)) = best_land {
                return (x, y, z);
            }
        }
        if let Some((x, y, z, _)) = best_any {
            return (x, y, z);
        }
        (0, 65, 0)
    }

    /// Immutable access to a dimension.
    pub fn dim(&self, kind: DimensionKind) -> &Dimension {
        self.dimensions.get(&kind).expect("all dimensions are opened")
    }

    /// Mutable access to a dimension.
    pub fn dim_mut(&mut self, kind: DimensionKind) -> &mut Dimension {
        self.dimensions.get_mut(&kind).expect("all dimensions are opened")
    }

    /// Static metadata of a dimension.
    pub fn info(&self, kind: DimensionKind) -> &DimensionInfo {
        &self.dim(kind).info
    }

    /// Whether the dimension was freshly generated (no region file on open).
    pub fn is_flat(&self, kind: DimensionKind) -> bool {
        self.dim(kind).is_flat
    }

    /// Whether precipitation falls as accumulating snow at this column.
    pub fn snow_capable(&self, kind: DimensionKind, x: i32, z: i32) -> bool {
        kind == DimensionKind::Overworld
            && match self.generator {
                GeneratorKind::Noise => self.vanilla.snow_capable(x, z),
                GeneratorKind::Flat => self.noise.snow_capable(x, z),
            }
    }

    /// Grows a tree at world column (`wx`, `wz`) whose first trunk block sits at `base_y`.
    /// Only chunks that are already loaded are written to, and the changed block positions
    /// are returned so the server can broadcast them.
    pub fn grow_tree_at(
        &mut self,
        kind: DimensionKind,
        wx: i32,
        wz: i32,
        base_y: i32,
        tree: TreeKind,
        roll: u64,
    ) -> Vec<(i32, i32, i32)> {
        let mut edits: Vec<(i32, i32, i32, u16, bool)> = Vec::new();
        self.noise.plant_tree(wx, wz, base_y, tree, roll, &mut |x, y, z, state, overwrite| {
            edits.push((x, y, z, state, overwrite));
        });
        let info = self.info(kind).clone();
        let mut changed = Vec::new();
        for (x, y, z, state, overwrite) in edits {
            if info.section_index(y).is_none() {
                continue;
            }
            let chunk_pos = ChunkPos::from_block(x, z);
            if self.loaded_chunk(kind, chunk_pos).is_none() {
                continue;
            }
            if !overwrite && self.get_block(kind, x, y, z) != 0 {
                continue;
            }
            if self.set_block(kind, x, y, z, state) {
                changed.push((x, y, z));
            }
        }
        changed
    }

    /// The world seed reported to clients.
    pub fn seed(&self) -> i64 {
        self.world_seed
    }

    /// Loads a chunk if necessary and encodes it for `level_chunk_with_light`.
    ///
    /// The eight horizontal neighbours are loaded as well so the block-light flood fill can
    /// cross chunk borders, and the encoded result is cached until a block in the 3×3
    /// neighbourhood changes.
    pub fn encode_chunk(&mut self, kind: DimensionKind, pos: ChunkPos) -> EncodedChunk {
        for dz in -1..=1 {
            for dx in -1..=1 {
                self.ensure_chunk(kind, ChunkPos::new(pos.x + dx, pos.z + dz));
            }
        }
        let dim = self.dim_mut(kind);
        if let Some(cached) = dim.encoded_cache.get(&pos) {
            return (**cached).clone();
        }
        let encoded = {
            let Some(chunk) = dim.chunks.get(&pos) else {
                return Chunk::new(pos, &dim.info).encode(&dim.info);
            };
            chunk.encode_with_neighbors(&dim.info, Some(&dim.chunks))
        };
        dim.encoded_cache.insert(pos, Arc::new(encoded.clone()));
        encoded
    }

    /// Generates the deterministic terrain for a fresh chunk.
    pub fn generate_chunk(&self, kind: DimensionKind, pos: ChunkPos) -> Chunk {
        match kind {
            DimensionKind::Overworld => match self.generator {
                GeneratorKind::Flat => self.generate_superflat(pos),
                GeneratorKind::Noise => self
                    .vanilla
                    .generate_chunk(self.info(DimensionKind::Overworld), pos),
            },
            DimensionKind::Nether => self.generate_nether(pos),
            DimensionKind::End => self.generate_end(pos),
        }
    }

    /// The default superflat overworld chunk: bedrock, two dirt layers and a grass layer on
    /// top, starting at the minimum build height.
    pub fn generate_superflat(&self, pos: ChunkPos) -> Chunk {
        let info = self.info(DimensionKind::Overworld);
        let mut chunk = Chunk::new(pos, info);
        let bedrock = data::default_state("bedrock").unwrap_or(1);
        let dirt = data::default_state("dirt").unwrap_or(2);
        let grass = data::default_state("grass_block").unwrap_or(3);
        let base = info.min_y;
        for x in 0..16 {
            for z in 0..16 {
                chunk.set_block(info, x, base, z, bedrock);
                chunk.set_block(info, x, base + 1, z, dirt);
                chunk.set_block(info, x, base + 2, z, dirt);
                chunk.set_block(info, x, base + 3, z, grass);
            }
        }
        chunk.dirty = false;
        chunk
    }

    /// Nether chunk: vanilla-like noise terrain (lava sea at y=31, netherrack landmasses and
    /// ceiling, five nether biomes, huge fungi, glowstone clusters, ores and fire) with
    /// nether fortresses and bastion remnants on top.
    fn generate_nether(&self, pos: ChunkPos) -> Chunk {
        let info = self.info(DimensionKind::Nether);
        let mut chunk = self.nether.generate(info, pos);
        // Nether fortresses (bridges, towers, chests and nether wart patches).
        crate::structures::generate_nether_fortress(info, pos, self.world_seed, &mut chunk);
        // Bastion remnants (blackstone keeps and gold treasure).
        crate::structures::generate_nether_bastion(info, pos, self.world_seed, &mut chunk);
        chunk.dirty = false;
        chunk
    }

    /// End chunk: a small end-stone island around the origin, empty elsewhere.
    fn generate_end(&self, pos: ChunkPos) -> Chunk {
        let info = self.info(DimensionKind::End);
        let mut chunk = Chunk::new(pos, info);
        let end_stone = data::default_state("end_stone").unwrap_or(1);
        let center = pos.x == 0 && pos.z == 0;
        let near = pos.x.abs() <= 1 && pos.z.abs() <= 1;
        if near {
            let top = if center { 63 } else { 61 };
            for x in 0..16 {
                for z in 0..16 {
                    let mut wx = pos.x * 16 + x;
                    let mut wz = pos.z * 16 + z;
                    if !center {
                        // Round the rim slightly so it reads as an island.
                        wx = wx.clamp(-20, 19);
                        wz = wz.clamp(-20, 19);
                        if (wx.abs() >= 18 || wz.abs() >= 18) && (wx + wz).abs() > 44 {
                            continue;
                        }
                    }
                    for y in 60..=top {
                        chunk.set_block(info, x, y, z, end_stone);
                    }
                }
            }
        }
        // End cities on floating islands throughout the outer void.
        crate::structures::generate_end_structures(info, pos, self.world_seed, &mut chunk);
        chunk.dirty = false;
        chunk
    }

    /// Loads a chunk from the region storage or generates it when absent.
    pub fn load_chunk(&mut self, kind: DimensionKind, pos: ChunkPos) -> Result<&Chunk, WorldError> {
        if self.dim(kind).chunks.contains_key(&pos) {
            return Ok(self.dim(kind).chunks.get(&pos).expect("chunk present"));
        }
        let info = self.dim(kind).info.clone();
        let fallback = || self.generate_chunk(kind, pos);
        let mut chunk = match self.dim(kind).storage.read_chunk(pos) {
            Ok(Some(tag)) => match chunk_from_nbt(&tag, pos, &info) {
                Ok(chunk) => {
                    debug!(dim = kind.key(), x = pos.x, z = pos.z, "loaded chunk from region storage");
                    chunk
                }
                Err(e) => {
                    warn!(x = pos.x, z = pos.z, error = %e, "failed to decode stored chunk; generating terrain");
                    fallback()
                }
            },
            Ok(None) => fallback(),
            Err(e) => {
                warn!(x = pos.x, z = pos.z, error = %e, "failed to read stored chunk; generating terrain");
                fallback()
            }
        };
        chunk.dirty = false;
        // Discover persisted fire blocks so the server resumes simulating them.
        let mut fires: Vec<(DimensionKind, i32, i32, i32)> = Vec::new();
        for (sec_index, sec) in chunk.sections.iter().enumerate() {
            let Some(blocks) = sec.blocks() else {
                continue;
            };
            let base_y = info.min_y + (sec_index as i32) * 16;
            for (i, &state) in blocks.iter().enumerate() {
                if state != 0 && data::block_name(state) == "fire" {
                    let lx = (i & 15) as i32;
                    let lz = ((i >> 4) & 15) as i32;
                    let y = base_y + ((i >> 8) as i32);
                    fires.push((kind, pos.x * 16 + lx, y, pos.z * 16 + lz));
                }
            }
        }
        if !fires.is_empty() {
            self.pending_fire_blocks.extend(fires);
        }
        let dim = self.dim_mut(kind);
        dim.chunks.insert(pos, chunk);
        // A newly loaded neighbour changes the block-light result of surrounding chunks.
        invalidate_cache(dim, pos);
        Ok(self.dim(kind).chunks.get(&pos).expect("chunk was just inserted"))
    }

    /// Makes sure a chunk is present, logging and generating on failure.
    pub fn ensure_chunk(&mut self, kind: DimensionKind, pos: ChunkPos) {
        if self.dim(kind).chunks.contains_key(&pos) {
            return;
        }
        if let Err(e) = self.load_chunk(kind, pos) {
            warn!(x = pos.x, z = pos.z, error = %e, "chunk load failed; inserting generated chunk");
            let generated = self.generate_chunk(kind, pos);
            let dim = self.dim_mut(kind);
            dim.chunks.entry(pos).or_insert(generated);
            invalidate_cache(dim, pos);
        }
    }

    /// Loads a chunk and returns a reference to it.
    pub fn chunk(&mut self, kind: DimensionKind, pos: ChunkPos) -> &Chunk {
        self.ensure_chunk(kind, pos);
        self.dim(kind).chunks.get(&pos).expect("chunk ensured")
    }

    /// Returns an already loaded chunk.
    pub fn loaded_chunk(&self, kind: DimensionKind, pos: ChunkPos) -> Option<&Chunk> {
        self.dim(kind).chunks.get(&pos)
    }

    /// Block state at world coordinates, loading the chunk if necessary.
    pub fn get_block(&mut self, kind: DimensionKind, x: i32, y: i32, z: i32) -> u16 {
        let pos = ChunkPos::from_block(x, z);
        self.ensure_chunk(kind, pos);
        let dim = self.dim(kind);
        dim.chunks
            .get(&pos)
            .map_or(0, |chunk| chunk.get_block(&dim.info, x, y, z))
    }

    /// Sky and block light levels (0..=15) at a world position whose chunk is already
    /// loaded, using the cached encoded chunk payload (or computing it from the loaded
    /// neighbours). Returns `(0, 0)` for unloaded chunks and out-of-range heights.
    pub fn light_at(&mut self, kind: DimensionKind, x: i32, y: i32, z: i32) -> (u8, u8) {
        let info = self.info(kind).clone();
        if y < info.min_y || y > info.max_y() {
            return (0, 0);
        }
        let pos = ChunkPos::from_block(x, z);
        let dim = self.dim_mut(kind);
        if !dim.chunks.contains_key(&pos) {
            return (0, 0);
        }
        if !dim.encoded_cache.contains_key(&pos) {
            let encoded = match dim.chunks.get(&pos) {
                Some(chunk) => chunk.encode_with_neighbors(&dim.info, Some(&dim.chunks)),
                None => return (0, 0),
            };
            dim.encoded_cache.insert(pos, Arc::new(encoded));
        }
        let Some(encoded) = dim.encoded_cache.get(&pos) else {
            return (0, 0);
        };
        (
            crate::light::sky_light_at(&encoded.light, &info, x, y, z),
            crate::light::block_light_at(&encoded.light, &info, x, y, z),
        )
    }

    /// Sets a block at world coordinates, returning whether the state changed. A block
    /// entity at the position is removed when the block kind changes.
    pub fn set_block(&mut self, kind: DimensionKind, x: i32, y: i32, z: i32, state: u16) -> bool {
        let pos = ChunkPos::from_block(x, z);
        self.ensure_chunk(kind, pos);
        let dim = self.dim_mut(kind);
        let Some(chunk) = dim.chunks.get_mut(&pos) else {
            return false;
        };
        let old_state = chunk.get_block(&dim.info, x, y, z);
        let changed = chunk.set_block(&dim.info, x, y, z, state);
        if changed {
            if data::block_name(old_state) != data::block_name(state) {
                chunk
                    .block_entities
                    .retain(|be| !(be.x == x && be.y == y && be.z == z));
            }
            invalidate_cache(dim, pos);
        }
        changed
    }

    /// Returns the block entity stored at a position in an already loaded chunk.
    pub fn block_entity(&self, kind: DimensionKind, x: i32, y: i32, z: i32) -> Option<&BlockEntity> {
        let pos = ChunkPos::from_block(x, z);
        let chunk = self.dim(kind).chunks.get(&pos)?;
        chunk
            .block_entities
            .iter()
            .find(|be| be.x == x && be.y == y && be.z == z)
    }

    /// Inserts or replaces a block entity at a position, marking the chunk dirty.
    pub fn set_block_entity(
        &mut self,
        kind: DimensionKind,
        type_name: &str,
        nbt: Tag,
    ) -> bool {
        let Some(type_id) = data::block_entity_type_id(type_name) else {
            return false;
        };
        let (Some(x), Some(y), Some(z)) = (
            nbt.get("x").and_then(Tag::as_i32),
            nbt.get("y").and_then(Tag::as_i32),
            nbt.get("z").and_then(Tag::as_i32),
        ) else {
            return false;
        };
        let pos = ChunkPos::from_block(x, z);
        self.ensure_chunk(kind, pos);
        let dim = self.dim_mut(kind);
        let Some(chunk) = dim.chunks.get_mut(&pos) else {
            return false;
        };
        if let Some(existing) = chunk
            .block_entities
            .iter_mut()
            .find(|be| be.x == x && be.y == y && be.z == z)
        {
            existing.type_id = type_id;
            existing.nbt = nbt;
        } else {
            chunk.block_entities.push(BlockEntity {
                x,
                y,
                z,
                type_id,
                nbt,
            });
        }
        chunk.dirty = true;
        invalidate_cache(dim, pos);
        true
    }

    /// Removes the block entity at a position, if any.
    pub fn remove_block_entity(&mut self, kind: DimensionKind, x: i32, y: i32, z: i32) -> bool {
        let pos = ChunkPos::from_block(x, z);
        let dim = self.dim_mut(kind);
        let Some(chunk) = dim.chunks.get_mut(&pos) else {
            return false;
        };
        let before = chunk.block_entities.len();
        chunk
            .block_entities
            .retain(|be| !(be.x == x && be.y == y && be.z == z));
        if chunk.block_entities.len() != before {
            chunk.dirty = true;
            invalidate_cache(dim, pos);
            true
        } else {
            false
        }
    }

    /// The overworld spawn point as a player position (feet at the spawn block).
    pub fn spawn_position(&self) -> (f64, f64, f64) {
        (f64::from(self.spawn_x) + 0.5, f64::from(self.spawn_y), f64::from(self.spawn_z) + 0.5)
    }

    /// The arrival position for a dimension (overworld uses the world spawn; the nether
    /// picks a safe standing spot above the lava sea near the origin).
    pub fn arrival_position(&mut self, kind: DimensionKind) -> (f64, f64, f64) {
        match kind {
            DimensionKind::Overworld => self.spawn_position(),
            DimensionKind::Nether => {
                let cp = ChunkPos::new(0, 0);
                self.ensure_chunk(kind, cp);
                let dim = self.dim(kind);
                let info = dim.info.clone();
                if let Some(chunk) = dim.chunks.get(&cp) {
                    for r in 0..=12i32 {
                        for dz in -r..=r {
                            for dx in -r..=r {
                                if r > 0 && dx.abs() != r && dz.abs() != r {
                                    continue;
                                }
                                for y in (33..=100).rev() {
                                    let state = chunk.get_block(&info, dx, y, dz);
                                    if !data::is_solid(state) {
                                        continue;
                                    }
                                    let name = data::block_name(state);
                                    if name == "lava" || name == "bedrock" {
                                        continue;
                                    }
                                    let a = chunk.get_block(&info, dx, y + 1, dz);
                                    let b = chunk.get_block(&info, dx, y + 2, dz);
                                    let below = chunk.get_block(&info, dx, y - 1, dz);
                                    if data::is_air(a)
                                        && data::is_air(b)
                                        && data::is_solid(below)
                                        && data::block_name(below) != "lava"
                                    {
                                        return (
                                            f64::from(dx) + 0.5,
                                            f64::from(y + 1),
                                            f64::from(dz) + 0.5,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                (0.5, 34.0, 0.5)
            }
            DimensionKind::End => kind.arrival_position(),
        }
    }

    /// Saves every dirty chunk of every dimension to its region file and clears dirty flags.
    pub fn save_dirty(&mut self) -> Result<usize, WorldError> {
        let mut saved = 0;
        for kind in DimensionKind::ALL {
            let positions: Vec<ChunkPos> = self
                .dim(kind)
                .chunks
                .iter()
                .filter(|(_, chunk)| chunk.dirty)
                .map(|(pos, _)| *pos)
                .collect();
            for pos in positions {
                let (info, nbt) = {
                    let dim = self.dim(kind);
                    let Some(chunk) = dim.chunks.get(&pos) else {
                        continue;
                    };
                    (dim.info.clone(), chunk_to_nbt(chunk, &dim.info))
                };
                let _ = info;
                self.dim(kind).storage.write_chunk(pos, &nbt)?;
                if let Some(chunk) = self.dim_mut(kind).chunks.get_mut(&pos) {
                    chunk.dirty = false;
                }
                saved += 1;
            }
        }
        Ok(saved)
    }

    /// Persists world metadata (time, spawn).
    pub fn save_meta(&self) -> Result<(), WorldError> {
        let mut text = String::new();
        text.push_str(&format!("game_time={}\n", self.game_time));
        text.push_str(&format!("day_time={}\n", self.day_time));
        text.push_str(&format!("spawn={},{},{}\n", self.spawn_x, self.spawn_y, self.spawn_z));
        text.push_str(&format!("seed={}\n", self.world_seed));
        text.push_str(&format!("generator={}\n", self.generator.as_str()));
        text.push_str(&format!("raining={}\n", u8::from(self.raining)));
        text.push_str(&format!("thundering={}\n", u8::from(self.thundering)));
        text.push_str(&format!("weather_ticks={}\n", self.weather_ticks));
        fs::write(self.dir.join(META_FILE), text)?;
        Ok(())
    }

    /// Saves dirty chunks and metadata.
    pub fn save_all(&mut self) -> Result<usize, WorldError> {
        let saved = self.save_dirty()?;
        self.save_meta()?;
        Ok(saved)
    }

    /// Unloads chunks that are dirty-free and not in `keep`, to bound memory use.
    pub fn trim_chunks(&mut self, keep: &HashSet<ChunkPos>) {
        for kind in DimensionKind::ALL {
            let dim = self.dim_mut(kind);
            if dim.chunks.len() <= dim.max_loaded_chunks {
                continue;
            }
            let excess = dim.chunks.len() - dim.max_loaded_chunks;
            let removable: Vec<ChunkPos> = dim
                .chunks
                .iter()
                .filter(|(pos, chunk)| !chunk.dirty && !keep.contains(pos))
                .map(|(pos, _)| *pos)
                .take(excess)
                .collect();
            for pos in removable {
                dim.chunks.remove(&pos);
                dim.encoded_cache.remove(&pos);
            }
        }
    }
}

/// Drops cached network payloads for `pos` and its eight neighbours.
fn invalidate_cache(dim: &mut Dimension, pos: ChunkPos) {
    for dz in -1..=1 {
        for dx in -1..=1 {
            dim.encoded_cache.remove(&ChunkPos::new(pos.x + dx, pos.z + dz));
        }
    }
}

fn read_meta(dir: &Path) -> WorldMeta {
    let mut meta = WorldMeta::default();
    let Ok(text) = fs::read_to_string(dir.join(META_FILE)) else {
        return meta;
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "game_time" => meta.game_time = value.trim().parse().unwrap_or(0),
            "day_time" => meta.day_time = value.trim().parse().unwrap_or(0),
            "spawn" => {
                let parts: Vec<i32> = value.split(',').filter_map(|p| p.trim().parse().ok()).collect();
                if parts.len() == 3 {
                    meta.spawn = Some((parts[0], parts[1], parts[2]));
                }
            }
            "seed" => meta.seed = value.trim().parse().ok(),
            "generator" => meta.generator = Some(value.trim().to_string()),
            "raining" => meta.raining = Some(value.trim() == "1" || value.trim().eq_ignore_ascii_case("true")),
            "thundering" => meta.thundering = Some(value.trim() == "1" || value.trim().eq_ignore_ascii_case("true")),
            "weather_ticks" => meta.weather_ticks = value.trim().parse().ok(),
            _ => {}
        }
    }
    meta
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_world(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mcsrust-world-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn superflat_world_blocks_and_persistence() {
        let dir = temp_world("persist");
        {
            let mut world = World::open(&dir).unwrap();
            let ow = DimensionKind::Overworld;
            assert!(world.is_flat(ow));
            assert_eq!(world.get_block(ow, 0, -64, 0), data::default_state("bedrock").unwrap());
            assert_eq!(world.get_block(ow, 0, -61, 0), data::default_state("grass_block").unwrap());
            assert_eq!(world.get_block(ow, 0, -60, 0), 0);
            let stone = data::default_state("stone").unwrap();
            assert!(world.set_block(ow, 1, -60, 2, stone));
            assert_eq!(world.get_block(ow, 1, -60, 2), stone);
            world.game_time = 1234;
            world.day_time = 1000;
            assert_eq!(world.save_all().unwrap(), 1);
            assert!(!world.dim(ow).chunks.values().next().unwrap().dirty);
        }
        {
            let mut world = World::open(&dir).unwrap();
            let ow = DimensionKind::Overworld;
            // Region file now exists, so this is not a fresh superflat world.
            assert!(!world.is_flat(ow));
            assert_eq!(world.game_time, 1234);
            assert_eq!(world.day_time, 1000);
            assert_eq!(world.get_block(ow, 1, -60, 2), data::default_state("stone").unwrap());
            // Naturally generated chunk loaded back from Anvil.
            assert_eq!(world.get_block(ow, 5, -61, 5), data::default_state("grass_block").unwrap());
            // A chunk that was never saved is generated from the fallback generator.
            assert_eq!(world.get_block(ow, 5000, -64, 5000), data::default_state("bedrock").unwrap());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn nether_and_end_generators() {
        let dir = temp_world("dims");
        // Fixed seed so no nether bastion/fortress overlaps the inspected origin chunks.
        let mut world = World::open_with(
            &dir,
            WorldOptions {
                generator: GeneratorKind::Flat,
                seed: Some(424_242),
                region_compression: RegionCompression::Zlib,
            },
        )
        .unwrap();
        let nether = DimensionKind::Nether;
        let end = DimensionKind::End;
        // Nether layout: bedrock floor at y=0, a lava sea at y<=31, rugged netherrack
        // landmasses and ceiling, a sealed bedrock roof at y=123..=127 and air above it.
        let info = world.info(nether).clone();
        let bedrock = data::default_state("bedrock").unwrap();
        assert_eq!(world.get_block(nether, 0, 0, 0), bedrock);
        assert_eq!(world.get_block(nether, 3, 127, 3), bedrock);
        assert!(data::is_air(world.get_block(nether, 3, 128, 3)));
        assert!(data::is_air(world.get_block(nether, 3, 200, 3)));
        assert!(!info.has_skylight);
        // Generate a 7x7 chunk region around the origin and collect block statistics.
        let mut counts: std::collections::HashMap<&'static str, usize> =
            std::collections::HashMap::new();
        let mut biomes: std::collections::HashSet<u8> = std::collections::HashSet::new();
        let mut total_cells = 0usize;
        let mut non_air_cells = 0usize;
        let mut lava_blocks = 0usize;
        for cz in -3..=3 {
            for cx in -3..=3 {
                let cp = ChunkPos::new(cx, cz);
                world.ensure_chunk(nether, cp);
                let chunk = world.loaded_chunk(nether, cp).unwrap();
                for sec in &chunk.sections {
                    biomes.extend(sec.biomes.iter().copied());
                    total_cells += 4096;
                    non_air_cells += usize::from(sec.non_air);
                    if let Some(blocks) = sec.blocks() {
                        for &state in blocks.iter() {
                            if state == 0 {
                                continue;
                            }
                            let name = data::block_name(state);
                            if name == "lava" {
                                lava_blocks += 1;
                            } else if !data::is_air(state) {
                                *counts.entry(name).or_insert(0) += 1;
                            }
                        }
                    }
                }
                let (ox, oz) = chunk.pos.block_origin();
                for x in 0..16 {
                    for z in 0..16 {
                        // Roof is sealed and there is no open air at or below sea level.
                        assert_eq!(chunk.get_block(&info, ox + x, 127, oz + z), bedrock);
                        for y in 0..=31 {
                            let state = chunk.get_block(&info, ox + x, y, oz + z);
                            let name = data::block_name(state);
                            assert!(
                                name == "lava" || data::is_solid(state),
                                "open cell below sea level at y={y}: {name}"
                            );
                        }
                    }
                }
            }
        }
        let netherrack = counts.get("netherrack").copied().unwrap_or(0);
        let air_count = total_cells - non_air_cells;
        let signs = counts.get("bedrock").copied().unwrap_or(0);
        assert!(netherrack > 20_000, "netherrack terrain missing, got {netherrack}");
        assert!(lava_blocks > 2_000, "lava sea missing, got {lava_blocks} lava blocks");
        assert!(air_count > 10_000, "open nether caverns missing, got {air_count} air blocks");
        assert!(signs > 2_000, "bedrock floor/roof missing, got {signs}");
        // The nether is not a flat slab: terrain height varies a lot between columns.
        let mut heights = Vec::new();
        for x in 0..64 {
            for z in 0..64 {
                for y in (33..=75).rev() {
                    let s = world.get_block(nether, x, y, z);
                    let above = world.get_block(nether, x, y + 1, z);
                    let n = data::block_name(s);
                    if n != "air" && n != "lava" && data::is_air(above) {
                        heights.push(y);
                        break;
                    }
                }
            }
        }
        let min_h = *heights.iter().min().unwrap();
        let max_h = *heights.iter().max().unwrap();
        assert!(max_h - min_h >= 20, "nether relief too flat: {min_h}..={max_h}");
        // Vanilla nether materials show up across the region.
        for expected in ["soul_sand", "glowstone", "nether_quartz_ore", "nether_gold_ore"] {
            assert!(
                counts.get(expected).copied().unwrap_or(0) > 0,
                "nether {expected} missing"
            );
        }
        let distinct_biomes: std::collections::HashSet<u8> = biomes
            .into_iter()
            .filter(|&id| data::biome_name(i32::from(id)).is_some())
            .collect();
        assert!(
            distinct_biomes.len() >= 2,
            "nether biomes should vary, got {distinct_biomes:?}"
        );
        // End island: end stone platform around the origin, void elsewhere.
        assert_eq!(world.get_block(end, 0, 63, 0), data::default_state("end_stone").unwrap());
        assert!(data::is_air(world.get_block(end, 0, 70, 0)));
        assert!(data::is_air(world.get_block(end, 500, 60, 500)));
        let (ax, ay, az) = world.arrival_position(nether);
        let (bx, by, bz) = (ax.floor() as i32, ay.floor() as i32, az.floor() as i32);
        assert!(by > 32, "nether arrival must be above the lava sea, got y={by}");
        assert!(data::is_air(world.get_block(nether, bx, by, bz)));
        assert!(data::is_air(world.get_block(nether, bx, by + 1, bz)));
        assert!(data::is_solid(world.get_block(nether, bx, by - 1, bz)));
        // Blocks are stored per dimension.
        let stone = data::default_state("stone").unwrap();
        assert!(world.set_block(nether, 0, 40, 0, stone));
        assert!(data::is_air(world.get_block(DimensionKind::Overworld, 0, -60, 0)));
        assert_eq!(world.get_block(nether, 0, 40, 0), stone);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn noise_world_is_deterministic_and_persists_seed() {
        let dir = temp_world("noise");
        let ow = DimensionKind::Overworld;
        let options = WorldOptions {
            generator: GeneratorKind::Noise,
            seed: Some(424_242),
            region_compression: RegionCompression::Zlib,
        };
        let mut world = World::open_with(&dir, options).unwrap();
        assert_eq!(world.seed(), 424_242);
        assert_eq!(world.generator, GeneratorKind::Noise);
        assert!(!world.is_flat(ow));
        assert_eq!(world.get_block(ow, 0, -64, 0), data::default_state("bedrock").unwrap());

        // The spawn point is dry land: solid ground below the feet, air at feet and head.
        let (sx, sy, sz) = world.spawn_position();
        let (bx, by, bz) = (sx.floor() as i32, sy.floor() as i32, sz.floor() as i32);
        assert!(data::is_solid(world.get_block(ow, bx, by - 1, bz)));
        assert!(data::is_air(world.get_block(ow, bx, by, bz)));
        assert!(data::is_air(world.get_block(ow, bx, by + 1, bz)));

        // Chunk encoding and lighting work on noise terrain.
        let encoded = world.encode_chunk(ow, ChunkPos::new(0, 0));
        assert!(!encoded.chunk_data.is_empty());
        assert!(!encoded.light.sky_light.is_empty());
        let mut surface_variety: Vec<u16> = Vec::new();
        for x in 0..16 {
            for z in 0..16 {
                for y in (-64..64).rev() {
                    let state = world.get_block(ow, x, y, z);
                    if !data::is_air(state) {
                        if !surface_variety.contains(&state) {
                            surface_variety.push(state);
                        }
                        break;
                    }
                }
            }
        }
        assert!(!surface_variety.is_empty());

        // Same seed -> identical blocks; a different seed -> different terrain.
        let dir2 = temp_world("noise-same");
        let mut same = World::open_with(&dir2, options).unwrap();
        for (x, y, z) in [(0, -64, 0), (3, 40, 7), (12, 64, 2), (-1, 10, 5)] {
            assert_eq!(world.get_block(ow, x, y, z), same.get_block(ow, x, y, z));
        }
        let dir3 = temp_world("noise-other");
        let mut other = World::open_with(
            &dir3,
            WorldOptions {
                generator: GeneratorKind::Noise,
                seed: Some(424_243),
                region_compression: RegionCompression::Zlib,
            },
        )
        .unwrap();
        let mut differs = false;
        'outer: for x in 0..16 {
            for z in 0..16 {
                for y in -20..70 {
                    if world.get_block(ow, x, y, z) != other.get_block(ow, x, y, z) {
                        differs = true;
                        break 'outer;
                    }
                }
            }
        }
        assert!(differs, "different seeds must generate different terrain");

        // Reopening keeps the persisted seed/generator regardless of the supplied options.
        drop(world);
        let reopened = World::open_with(
            &dir,
            WorldOptions {
                generator: GeneratorKind::Flat,
                seed: Some(1),
                region_compression: RegionCompression::Zlib,
            },
        )
        .unwrap();
        assert_eq!(reopened.seed(), 424_242);
        assert_eq!(reopened.generator, GeneratorKind::Noise);
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&dir2);
        let _ = fs::remove_dir_all(&dir3);
    }

    #[test]
    fn stale_noise_spawn_is_recomputed_onto_the_surface() {
        let dir = temp_world("stale-spawn");
        fs::create_dir_all(&dir).unwrap();
        // Simulate a noise world whose metadata still holds a superflat spawn at y=-60.
        fs::write(
            dir.join(META_FILE),
            "seed=424242\ngenerator=noise\nspawn=0,-60,0\n",
        )
        .unwrap();
        let options = WorldOptions {
            generator: GeneratorKind::Noise,
            seed: Some(1),
            region_compression: RegionCompression::Zlib,
        };
        let mut world = World::open_with(&dir, options).unwrap();
        assert_eq!(world.seed(), 424_242);
        assert_ne!((world.spawn_x, world.spawn_y, world.spawn_z), (0, -60, 0));
        let (sx, sy, sz) = world.spawn_position();
        let (bx, by, bz) = (sx.floor() as i32, sy.floor() as i32, sz.floor() as i32);
        assert!(by >= 63, "spawn must be on the surface, y={by}");
        assert!(data::is_solid(world.get_block(DimensionKind::Overworld, bx, by - 1, bz)));
        assert!(!data::is_liquid(world.get_block(DimensionKind::Overworld, bx, by - 1, bz)));
        assert!(!data::is_solid(world.get_block(DimensionKind::Overworld, bx, by, bz)));
        assert!(!data::is_solid(world.get_block(DimensionKind::Overworld, bx, by + 1, bz)));
        // The corrected spawn is persisted so it stays stable across restarts.
        let saved = fs::read_to_string(dir.join(META_FILE)).unwrap();
        assert!(saved.contains(&format!("spawn={},{},{}", bx, by, bz)), "{saved}");
        drop(world);
        let reopened = World::open_with(&dir, options).unwrap();
        assert_eq!((reopened.spawn_x, reopened.spawn_y, reopened.spawn_z), (bx, by, bz));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn encoded_chunk_cache_is_invalidated() {
        let dir = temp_world("cache");
        let mut world = World::open(&dir).unwrap();
        let ow = DimensionKind::Overworld;
        let pos = ChunkPos::new(0, 0);
        let first = world.encode_chunk(ow, pos);
        assert!(first.light.block_light_mask.is_empty());
        let torch = data::default_state("torch").unwrap();
        assert!(world.set_block(ow, 8, -60, 8, torch));
        let second = world.encode_chunk(ow, pos);
        assert_eq!(second.light.block_light_mask, vec![(1i64 << 1) | (1i64 << 2)]);
        // The change is also visible in the neighbouring chunk's encoded light.
        let east = world.encode_chunk(ow, ChunkPos::new(1, 0));
        assert!(!east.light.block_light_mask.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
