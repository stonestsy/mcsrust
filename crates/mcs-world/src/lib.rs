//! World model for the mcsrust server.
//!
//! A [`Chunk`] is a column of [`Section`]s holding 16³ block state ids and 4³ biome ids.
//! Sections without blocks are allocation-free, so a superflat world is tiny in memory.
//!
//! * [`chunk`] – chunk storage and the protocol 775 (`level_chunk_with_light`) section and
//!   heightmap encoding,
//! * [`light`] – a fast, column-based sky light approximation and the light masks/arrays
//!   protocol 775 expects,
//! * [`anvil`] – reading and writing vanilla Anvil region files (the 26.1 world layout uses
//!   `world/dimensions/minecraft/overworld/region`),
//! * [`world`] – the mutable world: chunk loading, superflat generation, block access and
//!   persistence.

pub mod anvil;
pub mod chunk;
pub mod light;
pub mod nether;
pub mod noise;
pub mod structures;
mod vanilla_assets;
pub mod vanilla;
pub mod world;

pub use anvil::{AnvilError, RegionCompression, RegionStorage};
pub use vanilla::VanillaOverworld;
pub use chunk::{BlockEntity, Chunk, ChunkPos, DimensionInfo, EncodedChunk, Section};
pub use light::LightData;
pub use noise::{sapling_tree_kind, Biome, NoiseTerrain, Perlin, TreeKind, WATER_LEVEL};
pub use world::{Dimension, DimensionKind, GeneratorKind, World, WorldError, WorldOptions};
