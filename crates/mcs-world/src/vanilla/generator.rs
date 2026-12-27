//! Vanilla overworld generator orchestration (seed setup, biome filling, noise fill, surface, carvers).

use super::biome::{biome_zoom_seed, BiomeSource, ClimateSampler, SpawnTarget};
use super::carver::Carvers;
use super::density::{DensityGraph, NoiseData};
use super::gen_chunk::GenChunk;
use super::mth;
use super::noise_chunk::NoiseChunk;
use super::random::{PosFactory, Rng};
use super::surface::{parse_surface_rule, RuleSource, SurfaceSystem};
use crate::chunk::{Chunk, ChunkPos, DimensionInfo, Section, BIOME_VOLUME, SECTION_VOLUME};

fn block_id(name: &str) -> u16 {
    mcs_data::default_state(name).unwrap_or_else(|| panic!("missing block {name}"))
}

pub struct VanillaOverworld {
    graph: DensityGraph,
    noises: NoiseData,
    biome_source: BiomeSource,
    surface_system: SurfaceSystem,
    rule: RuleSource,
    carvers: Carvers,
    world_seed: i64,
    zoom_seed: i64,
    aquifer_random: PosFactory,
    ore_random: PosFactory,
    spawn_targets: Vec<SpawnTarget>,
}

impl VanillaOverworld {
    pub fn new(world_seed: i64) -> Self {
        let graph = DensityGraph::parse();
        let mut source_rng = if graph.settings.legacy_random_source {
            Rng::legacy(world_seed)
        } else {
            Rng::xoroshiro(world_seed)
        };
        let random = source_rng.fork_positional();
        let aquifer_random = random.from_hash_of("minecraft:aquifer").fork_positional();
        let ore_random = random.from_hash_of("minecraft:ore").fork_positional();
        let noises = graph.build_noise_data(&random);
        let biome_source = BiomeSource::load();
        let (rule, rule_noise_names) = parse_surface_rule(&graph.surface_rule_json, &biome_source.table);
        let surface_system = SurfaceSystem::new(
            &random,
            graph.settings.sea_level,
            block_id("stone"),
            &rule_noise_names,
        );
        let carvers = Carvers::load();
        let spawn_targets = SpawnTarget::parse_list(&graph.spawn_target_json);
        VanillaOverworld {
            graph,
            noises,
            biome_source,
            surface_system,
            rule,
            carvers,
            world_seed,
            zoom_seed: biome_zoom_seed(world_seed),
            aquifer_random,
            ore_random,
            spawn_targets,
        }
    }

    /// Vanilla `Climate.findSpawnPosition` result (block x/z of the world spawn).
    pub fn find_spawn_xz(&self) -> (i32, i32) {
        let sampler = self.sampler();
        super::biome::find_spawn_xz(&sampler, &self.spawn_targets)
    }

    fn sampler(&self) -> ClimateSampler<'_> {
        ClimateSampler {
            graph: &self.graph,
            noises: &self.noises,
            source: &self.biome_source,
        }
    }

    /// Whether snow accumulates at this column (vanilla biome temperature check).
    pub fn snow_capable(&self, x: i32, z: i32) -> bool {
        let sampler = self.sampler();
        let biome = sampler.noise_biome(x >> 2, 64 >> 2, z >> 2);
        self.biome_source
            .table
            .cold_enough_to_snow(biome, x, 64, z, self.graph.settings.sea_level)
    }

    pub fn generate_chunk(&self, info: &DimensionInfo, pos: ChunkPos) -> Chunk {
        let sampler = self.sampler();
        let mut gen_chunk = GenChunk::new(pos, info.min_y, info.height);
        let mut noise_chunk = NoiseChunk::new(
            &self.graph,
            &self.noises,
            pos,
            self.aquifer_random,
            self.ore_random,
        );

        // 1. Biomes (fillBiomesFromNoise) using the climate sampler.
        let quart_min_x = pos.x * 4;
        let quart_min_z = pos.z * 4;
        let mut section_biomes: Vec<[u8; BIOME_VOLUME]> = vec![[0u8; BIOME_VOLUME]; info.sections];
        for (section_index, section_biome) in section_biomes.iter_mut().enumerate() {
            let section_y = info.min_section() + section_index as i32;
            let quart_min_y = section_y * 4;
            let mut biomes = [0u8; BIOME_VOLUME];
            for x in 0..4i32 {
                for y in 0..4i32 {
                    for z in 0..4i32 {
                        let biome = sampler.noise_biome(quart_min_x + x, quart_min_y + y, quart_min_z + z);
                        biomes[((y as usize) << 4) | ((z as usize) << 2) | (x as usize)] =
                            self.biome_source.table.biomes[biome].network_id;
                    }
                }
            }
            *section_biome = biomes;
        }

        // 2. Noise fill.
        self.fill_from_noise(&mut gen_chunk, &mut noise_chunk);

        // 3. Surface rules.
        self.surface_system.build_surface(
            &self.rule,
            &mut gen_chunk,
            &mut noise_chunk,
            &sampler,
            self.zoom_seed,
            &self.biome_source.table,
        );

        // 4. Carvers.
        self.carvers.apply_carvers(
            self.world_seed,
            &mut gen_chunk,
            &mut noise_chunk,
            &sampler,
            &self.rule,
            &self.surface_system,
            self.zoom_seed,
            &self.biome_source.table,
        );

        // Convert the temporary buffer into the server's chunk representation.
        let blocks = gen_chunk.blocks();
        let mut sections = Vec::with_capacity(info.sections);
        for (si, biomes) in section_biomes.into_iter().enumerate() {
            let start = si * SECTION_VOLUME;
            let mut dense = Box::new([0u16; SECTION_VOLUME]);
            dense.copy_from_slice(&blocks[start..start + SECTION_VOLUME]);
            sections.push(Section::from_blocks(dense, biomes));
        }
        Chunk {
            pos,
            sections,
            block_entities: Vec::new(),
            dirty: false,
        }
    }

    fn fill_from_noise(&self, chunk: &mut GenChunk, noise: &mut NoiseChunk) {
        let settings = &self.graph.settings;
        let cell_height = noise.cell_height();
        let cell_min_y = mth::floor_div(settings.min_y, cell_height);
        let cell_count_y = mth::floor_div(settings.height, cell_height);
        let cell_width = noise.cell_width();
        let cell_count_x = 16 / cell_width;
        let cell_count_z = 16 / cell_width;
        let chunk_start_x = chunk.pos.x << 4;
        let chunk_start_z = chunk.pos.z << 4;
        let default_block = block_id("stone");
        noise.initialize_for_first_cell_x();
        for cell_x_index in 0..cell_count_x {
            noise.advance_cell_x(cell_x_index);
            for cell_z_index in 0..cell_count_z {
                for cell_y_index in (0..cell_count_y).rev() {
                    noise.select_cell_yz(cell_y_index, cell_z_index);
                    for y_in_cell in (0..cell_height).rev() {
                        let pos_y = (cell_min_y + cell_y_index) * cell_height + y_in_cell;
                        let factor_y = y_in_cell as f64 / cell_height as f64;
                        noise.update_for_y(pos_y, factor_y);
                        for x_in_cell in 0..cell_width {
                            let pos_x = chunk_start_x + cell_x_index * cell_width + x_in_cell;
                            let factor_x = x_in_cell as f64 / cell_width as f64;
                            noise.update_for_x(pos_x, factor_x);
                            for z_in_cell in 0..cell_width {
                                let pos_z = chunk_start_z + cell_z_index * cell_width + z_in_cell;
                                let factor_z = z_in_cell as f64 / cell_width as f64;
                                noise.update_for_z(pos_z, factor_z);
                                let state = noise.get_interpolated_state().unwrap_or(default_block);
                                if state != 0 {
                                    let lx = pos_x & 15;
                                    let lz = pos_z & 15;
                                    chunk.set_block(lx, pos_y, lz, state);
                                    chunk.update_world_surface(lx, lz, pos_y, state);
                                }
                            }
                        }
                    }
                }
            }
            noise.swap_slices();
        }
        noise.stop_interpolation();
    }
}


