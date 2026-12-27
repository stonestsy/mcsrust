//! Vanilla-faithful overworld terrain generation ported from the decompiled 26.1.2 server.
//!
//! Pipeline per chunk (mirroring `ChunkStatus` order): biomes (multi-noise climate source),
//! noise fill (`NoiseChunk` + `NoiseRouter` + `Aquifer` + ore veins), surface rules
//! (`SurfaceSystem`), and cave/canyon carvers.

pub mod biome;
pub mod carver;
pub mod density;
pub mod gen_chunk;
pub mod generator;
pub mod mth;
pub mod noise;
pub mod noise_chunk;
pub mod random;
pub mod surface;

pub use generator::VanillaOverworld;
