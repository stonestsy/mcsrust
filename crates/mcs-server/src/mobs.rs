//! Server-side mobs: natural spawning, gravity, simple chase/wander AI, melee attacks,
//! damage handling and movement broadcasts.
//!
//! Natural spawning follows the vanilla rules: separate monster (70) and creature (10)
//! caps per player in each dimension, attempts in a 24..128 block ring around every
//! player at a random height, two free cells above a solid floor, darkness checks for
//! overworld monsters (night, caves or thunderstorms), grass plus daylight for animals,
//! biome-filtered nether and end species, and vanilla-like group sizes. The AI is
//! deliberately small but complete: hostile mobs chase the nearest survival/adventure
//! player within 16 blocks, passive mobs wander around, everything falls with gravity and
//! despawns when no player is within 128 blocks (monsters also randomly beyond 32).

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use mcs_data as data;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::encode;
use mcs_protocol::{BlockPos, RawPacket};
use mcs_world::{ChunkPos, DimensionKind, World};
use uuid::Uuid;

use crate::fluids::{fluid_kind_at, FluidKind};
use crate::game::{alloc_entity_id, DamageKind, Game, GameMode};

/// The mob types this server simulates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MobKind {
    Zombie,
    Skeleton,
    Creeper,
    Spider,
    Enderman,
    Slime,
    IronGolem,
    Cow,
    Pig,
    Sheep,
    Chicken,
    Villager,
    Witch,
    /// Nether species.
    ZombifiedPiglin,
    Piglin,
    Hoglin,
    MagmaCube,
    Strider,
}

impl MobKind {
    pub fn name(self) -> &'static str {
        match self {
            MobKind::Zombie => "zombie",
            MobKind::Skeleton => "skeleton",
            MobKind::Creeper => "creeper",
            MobKind::Spider => "spider",
            MobKind::Enderman => "enderman",
            MobKind::Slime => "slime",
            MobKind::IronGolem => "iron_golem",
            MobKind::Cow => "cow",
            MobKind::Pig => "pig",
            MobKind::Sheep => "sheep",
            MobKind::Chicken => "chicken",
            MobKind::Villager => "villager",
            MobKind::Witch => "witch",
            MobKind::ZombifiedPiglin => "zombified_piglin",
            MobKind::Piglin => "piglin",
            MobKind::Hoglin => "hoglin",
            MobKind::MagmaCube => "magma_cube",
            MobKind::Strider => "strider",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            MobKind::Zombie => "Zombie",
            MobKind::Skeleton => "Skeleton",
            MobKind::Creeper => "Creeper",
            MobKind::Spider => "Spider",
            MobKind::Enderman => "Enderman",
            MobKind::Slime => "Slime",
            MobKind::IronGolem => "Iron Golem",
            MobKind::Cow => "Cow",
            MobKind::Pig => "Pig",
            MobKind::Sheep => "Sheep",
            MobKind::Chicken => "Chicken",
            MobKind::Villager => "Villager",
            MobKind::Witch => "Witch",
            MobKind::ZombifiedPiglin => "Zombified Piglin",
            MobKind::Piglin => "Piglin",
            MobKind::Hoglin => "Hoglin",
            MobKind::MagmaCube => "Magma Cube",
            MobKind::Strider => "Strider",
        }
    }

    pub fn entity_type(self) -> i32 {
        data::entity_type_id(self.name()).unwrap_or(0)
    }

    /// Item held in the main hand, synchronized to clients via `entity_equipment`.
    pub fn main_hand_item(self) -> Option<&'static str> {
        match self {
            MobKind::Skeleton => Some("bow"),
            MobKind::Piglin => Some("golden_sword"),
            _ => None,
        }
    }

    pub fn max_health(self) -> f32 {
        match self {
            MobKind::Zombie
            | MobKind::Skeleton
            | MobKind::Creeper
            | MobKind::Villager
            | MobKind::Spider
            | MobKind::Slime
            | MobKind::ZombifiedPiglin
            | MobKind::Strider => 20.0,
            MobKind::Witch => 26.0,
            MobKind::Enderman => 40.0,
            MobKind::IronGolem => 100.0,
            MobKind::Cow | MobKind::Pig | MobKind::Sheep => 10.0,
            MobKind::Chicken => 4.0,
            MobKind::Piglin | MobKind::MagmaCube => 16.0,
            MobKind::Hoglin => 40.0,
        }
    }

    pub fn hostile(self) -> bool {
        matches!(
            self,
            MobKind::Zombie
                | MobKind::Skeleton
                | MobKind::Creeper
                | MobKind::Spider
                | MobKind::Enderman
                | MobKind::Slime
                | MobKind::Witch
                | MobKind::Piglin
                | MobKind::Hoglin
                | MobKind::MagmaCube
        )
    }

    /// Blocks moved per tick.
    pub fn speed(self) -> f64 {
        match self {
            MobKind::Zombie | MobKind::Skeleton => 0.12,
            MobKind::Creeper => 0.11,
            MobKind::Witch => 0.10,
            MobKind::Spider => 0.14,
            MobKind::Enderman => 0.16,
            MobKind::Slime | MobKind::MagmaCube => 0.08,
            MobKind::IronGolem => 0.10,
            MobKind::Villager => 0.08,
            MobKind::Cow | MobKind::Pig | MobKind::Sheep | MobKind::Chicken => 0.06,
            MobKind::ZombifiedPiglin => 0.11,
            MobKind::Piglin => 0.13,
            MobKind::Hoglin => 0.15,
            MobKind::Strider => 0.06,
        }
    }

    /// Vanilla-like collision box `(width, height)` in blocks.
    pub fn hitbox(self) -> (f64, f64) {
        match self {
            MobKind::Zombie
            | MobKind::Villager
            | MobKind::Witch
            | MobKind::ZombifiedPiglin
            | MobKind::Piglin => (0.6, 1.95),
            MobKind::Skeleton => (0.6, 1.99),
            MobKind::Creeper => (0.6, 1.7),
            MobKind::Spider => (1.4, 0.9),
            MobKind::Enderman => (0.6, 2.9),
            MobKind::Slime | MobKind::MagmaCube => (1.0, 1.0),
            MobKind::IronGolem => (1.4, 2.7),
            MobKind::Cow => (0.9, 1.4),
            MobKind::Pig => (0.9, 0.9),
            MobKind::Sheep => (0.9, 1.3),
            MobKind::Chicken => (0.4, 0.7),
            MobKind::Hoglin => (1.4, 1.4),
            MobKind::Strider => (0.9, 1.7),
        }
    }

    /// Vertical block cells a mob needs free to walk through a corridor.
    fn path_height(self) -> i32 {
        let (_, height) = self.hitbox();
        if height > 2.0 {
            3
        } else if height > 1.0 {
            2
        } else {
            1
        }
    }

    /// Base melee/ranged damage on normal difficulty.
    pub fn damage(self) -> f32 {
        match self {
            MobKind::Zombie => 3.0,
            MobKind::Skeleton => 2.0,
            MobKind::Witch => 4.0,
            MobKind::Spider => 2.0,
            MobKind::Enderman => 7.0,
            MobKind::Slime | MobKind::MagmaCube => 2.0,
            MobKind::ZombifiedPiglin => 4.0,
            MobKind::Piglin => 4.0,
            MobKind::Hoglin => 5.0,
            _ => 0.0,
        }
    }

    fn hurt_sound(self) -> Option<i32> {
        let name = match self {
            MobKind::Zombie => "entity.zombie.hurt",
            MobKind::Skeleton => "entity.skeleton.hurt",
            MobKind::Creeper => "entity.creeper.hurt",
            MobKind::Spider => "entity.spider.hurt",
            MobKind::Enderman => "entity.enderman.hurt",
            MobKind::Slime => "entity.slime.hurt",
            MobKind::IronGolem => "entity.iron_golem.hurt",
            MobKind::Cow => "entity.cow.hurt",
            MobKind::Pig => "entity.pig.hurt",
            MobKind::Sheep => "entity.sheep.hurt",
            MobKind::Chicken => "entity.chicken.hurt",
            MobKind::Villager => "entity.villager.hurt",
            MobKind::Witch => "entity.witch.hurt",
            MobKind::ZombifiedPiglin => "entity.zombified_piglin.hurt",
            MobKind::Piglin => "entity.piglin.hurt",
            MobKind::Hoglin => "entity.hoglin.hurt",
            MobKind::MagmaCube => "entity.magma_cube.hurt",
            MobKind::Strider => "entity.strider.hurt",
        };
        data::sound_id(name)
    }

    fn death_sound(self) -> Option<i32> {
        let name = match self {
            MobKind::Zombie => "entity.zombie.death",
            MobKind::Skeleton => "entity.skeleton.death",
            MobKind::Creeper => "entity.creeper.death",
            MobKind::Spider => "entity.spider.death",
            MobKind::Enderman => "entity.enderman.death",
            MobKind::Slime => "entity.slime.death",
            MobKind::IronGolem => "entity.iron_golem.death",
            MobKind::Cow => "entity.cow.death",
            MobKind::Pig => "entity.pig.death",
            MobKind::Sheep => "entity.sheep.death",
            MobKind::Chicken => "entity.chicken.death",
            MobKind::Villager => "entity.villager.death",
            MobKind::Witch => "entity.witch.death",
            MobKind::ZombifiedPiglin => "entity.zombified_piglin.death",
            MobKind::Piglin => "entity.piglin.death",
            MobKind::Hoglin => "entity.hoglin.death",
            MobKind::MagmaCube => "entity.magma_cube.death",
            MobKind::Strider => "entity.strider.death",
        };
        data::sound_id(name)
    }
}

/// Whether a mob belongs to the vanilla monster category for spawning caps, peaceful
/// despawn and random despawn (neutral zombified piglins count as monsters).
fn counts_as_monster(kind: MobKind) -> bool {
    kind.hostile() || kind == MobKind::ZombifiedPiglin
}

/// Loot table `(item name, min count, max count)` dropped when a mob dies.
fn mob_drops(kind: MobKind) -> &'static [(&'static str, i32, i32)] {
    match kind {
        MobKind::Zombie => &[("rotten_flesh", 0, 2)],
        MobKind::Skeleton => &[("bone", 0, 2), ("arrow", 0, 2)],
        MobKind::Creeper => &[("gunpowder", 0, 2)],
        MobKind::Witch => &[("glowstone_dust", 0, 2)],
        MobKind::Spider => &[("string", 0, 2), ("spider_eye", 0, 2)],
        MobKind::Enderman => &[("ender_pearl", 0, 1)],
        MobKind::Slime => &[("slime_ball", 0, 2)],
        MobKind::IronGolem => &[("iron_ingot", 3, 5), ("poppy", 0, 2)],
        MobKind::Cow => &[("leather", 0, 2), ("beef", 1, 3)],
        MobKind::Pig => &[("porkchop", 1, 3)],
        MobKind::Sheep => &[("mutton", 1, 2), ("white_wool", 1, 1)],
        MobKind::Chicken => &[("feather", 0, 2), ("chicken", 1, 1)],
        MobKind::Villager => &[],
        MobKind::ZombifiedPiglin => &[("rotten_flesh", 0, 2), ("gold_nugget", 0, 2)],
        MobKind::Piglin => &[],
        MobKind::Hoglin => &[("porkchop", 1, 3), ("leather", 0, 2)],
        MobKind::MagmaCube => &[("magma_cream", 0, 2)],
        MobKind::Strider => &[("string", 0, 2)],
    }
}

/// Vanilla-style slime chunk: a deterministic 10% of overworld chunks.
fn is_slime_chunk(seed: i64, cx: i32, cz: i32) -> bool {
    let mut h = (cx as i64 as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ (cz as i64 as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f)
        ^ (seed as u64).wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    h = h.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    h ^= h >> 33;
    h % 10 == 0
}

/// Biome key at a block position from the loaded chunk's section biome palette.
fn biome_key_at(world: &World, dim: DimensionKind, x: i32, y: i32, z: i32) -> Option<&'static str> {
    let chunk = world.loaded_chunk(dim, ChunkPos::from_block(x, z))?;
    let info = world.info(dim);
    let section = chunk.sections.get(info.section_index(y)?)?;
    let lx = (x & 15) as usize;
    let lz = (z & 15) as usize;
    let ly = (y & 15) as usize;
    let cell = ((ly >> 2) << 4) | ((lz >> 2) << 2) | (lx >> 2);
    data::biome_name(i32::from(section.biomes[cell]))
}

/// Slimes only spawn in slime chunks below y=40 (overworld) or in swamps at y=50..=70.
pub fn slime_can_spawn(
    world: &World,
    seed: i64,
    dim: DimensionKind,
    x: i32,
    y: i32,
    z: i32,
) -> bool {
    if dim != DimensionKind::Overworld || !(0..=70).contains(&y) {
        return false;
    }
    if y < 40 && is_slime_chunk(seed, x.div_euclid(16), z.div_euclid(16)) {
        return true;
    }
    (50..=70).contains(&y)
        && biome_key_at(world, dim, x, y, z)
            .is_some_and(|name| name == "swamp" || name == "mangrove_swamp")
}

/// Vanilla mob category caps: monsters and creatures per player in a dimension.
const MONSTER_CAP_PER_PLAYER: usize = 70;
const CREATURE_CAP_PER_PLAYER: usize = 10;
/// Hard safety cap on the number of live mobs.
const MAX_TOTAL_MOBS: usize = 240;
/// Horizontal spawn ring around every player (vanilla checks 24..128 blocks; capped a
/// little lower so newly spawned mobs stay inside the entity tracking range and do not
/// despawn on the next tick).
const SPAWN_MIN_DISTANCE: f64 = 24.0;
const SPAWN_MAX_DISTANCE: f64 = 112.0;
/// Maximum 3D distance from the spawning player for a new mob.
const SPAWN_MAX_3D: f64 = 122.0;
/// Vanilla despawn distances: instantly beyond 128 blocks, randomly beyond 32 blocks.
const DESPAWN_HARD_DISTANCE: f64 = 128.0;
const DESPAWN_SOFT_DISTANCE: f64 = 32.0;

/// Whether a mob kind belongs to the vanilla creature (animal) category.
fn is_creature(kind: MobKind) -> bool {
    matches!(
        kind,
        MobKind::Cow | MobKind::Pig | MobKind::Sheep | MobKind::Chicken
    )
}

/// Block state at a position in an already-loaded chunk (`None` when not loaded).
fn loaded_block(world: &World, dim: DimensionKind, x: i32, y: i32, z: i32) -> Option<u16> {
    let chunk = world.loaded_chunk(dim, ChunkPos::from_block(x, z))?;
    Some(chunk.get_block(world.info(dim), x, y, z))
}

/// Finds a safe standing height near `around_y` in a loaded chunk: a solid, non-liquid
/// block with two free cells above.
fn loaded_standing_y(
    world: &World,
    dim: DimensionKind,
    bx: i32,
    bz: i32,
    around_y: i32,
) -> Option<i32> {
    if world.loaded_chunk(dim, ChunkPos::from_block(bx, bz)).is_none() {
        return None;
    }
    for y in ((around_y - 6)..=(around_y + 4)).rev() {
        let Some(below) = loaded_block(world, dim, bx, y - 1, bz) else {
            return None;
        };
        let Some(cur) = loaded_block(world, dim, bx, y, bz) else {
            return None;
        };
        let Some(above) = loaded_block(world, dim, bx, y + 1, bz) else {
            return None;
        };
        let free = |s: u16| !data::is_solid(s) && !data::is_liquid(s);
        if data::is_solid(below) && !data::is_liquid(below) && free(cur) && free(above) {
            return Some(y);
        }
    }
    None
}

/// Weighted random pick from `(item, weight)` entries.
fn pick_weighted<T: Copy>(entries: &[(T, u32)]) -> Option<T> {
    let total: u32 = entries.iter().map(|entry| entry.1).sum();
    if total == 0 {
        return None;
    }
    let mut roll = rand::random::<u32>() % total;
    for &(item, weight) in entries {
        if roll < weight {
            return Some(item);
        }
        roll -= weight;
    }
    entries.last().map(|entry| entry.0)
}

/// Vanilla-like sky darkening (0..=11) for the current time of day and weather.
fn sky_darken(world: &World) -> i32 {
    let t = world.day_time.rem_euclid(24000) as f64 / 24000.0 - 0.25;
    let rain_factor = if world.raining { 1.0 - 5.0 / 16.0 } else { 1.0 };
    let thunder_factor = if world.thundering { 1.0 - 5.0 / 16.0 } else { 1.0 };
    let sun = 0.5 + 2.0 * (t * std::f64::consts::TAU).cos().clamp(-0.25, 0.25);
    ((1.0 - sun * rain_factor * thunder_factor) * 11.0) as i32
}

/// Effective raw overworld brightness (0..=15): the larger of block light and the sky
/// light left after the time-of-day darkening.
fn overworld_brightness(world: &mut World, x: i32, y: i32, z: i32) -> u8 {
    let (sky, block) = world.light_at(DimensionKind::Overworld, x, y, z);
    let sky_eff = (i32::from(sky) - sky_darken(world)).max(0) as u8;
    sky_eff.max(block)
}

/// Vanilla `Monster.isDarkEnoughToSpawn`: random sky-light gate plus a low raw brightness
/// (monsters spawn at night, in caves and during thunderstorms, never in bright daylight).
/// The Nether and the End have no sky light, so only block light counts there.
fn is_dark_enough(world: &mut World, dim: DimensionKind, x: i32, y: i32, z: i32) -> bool {
    let (sky, block) = world.light_at(dim, x, y, z);
    if dim != DimensionKind::Overworld {
        return i32::from(block) <= i32::from(rand::random::<u8>() % 8);
    }
    if i32::from(sky) > i32::from(rand::random::<u8>() % 32) {
        return false;
    }
    let darken = if world.thundering { 10 } else { sky_darken(world) };
    let sky_eff = (i32::from(sky) - darken).max(0);
    let brightness = sky_eff.max(i32::from(block));
    brightness <= i32::from(rand::random::<u8>() % 8)
}

/// Basic free-space check shared by natural spawns: a solid, non-magma block below and
/// two free (non-solid, non-liquid) cells above, all inside already-loaded chunks.
fn natural_spawn_floor_ok(world: &World, dim: DimensionKind, bx: i32, by: i32, bz: i32) -> Option<u16> {
    let info = world.info(dim);
    if by < info.min_y + 1 || by + 1 > info.max_y() {
        return None;
    }
    let below = loaded_block(world, dim, bx, by - 1, bz)?;
    if !data::is_solid(below) || data::is_liquid(below) || data::block_name(below) == "magma_block" {
        return None;
    }
    for dy in 0..2 {
        let state = loaded_block(world, dim, bx, by + dy, bz)?;
        if data::is_solid(state) || data::is_liquid(state) {
            return None;
        }
    }
    Some(below)
}

/// Extra head-room check for tall mobs (endermen need a third free cell).
fn spawn_headroom_ok(
    world: &World,
    dim: DimensionKind,
    kind: MobKind,
    bx: i32,
    by: i32,
    bz: i32,
) -> bool {
    let (_, height) = kind.hitbox();
    if height <= 2.0 {
        return true;
    }
    loaded_block(world, dim, bx, by + 2, bz)
        .is_some_and(|state| !data::is_solid(state) && !data::is_liquid(state))
}

/// Rolls a natural monster for the given dimension and position, returning its kind and
/// vanilla-like group size when every rule (biome, light, floor block) passes.
fn natural_monster_at(
    world: &mut World,
    dim: DimensionKind,
    bx: i32,
    by: i32,
    bz: i32,
) -> Option<(MobKind, i32, i32)> {
    let biome = biome_key_at(world, dim, bx, by, bz);
    match dim {
        DimensionKind::Overworld => {
            let swamp = matches!(biome, Some("swamp" | "mangrove_swamp"));
            let mut entries = vec![
                (MobKind::Zombie, 95u32),
                (MobKind::Skeleton, 100),
                (MobKind::Creeper, 100),
                (MobKind::Spider, 100),
                (MobKind::Slime, 100),
                (MobKind::Enderman, 10),
            ];
            if swamp {
                entries.push((MobKind::Witch, 5));
            }
            let kind = pick_weighted(&entries)?;
            if kind == MobKind::Slime {
                if !slime_can_spawn(world, world.seed(), dim, bx, by, bz) {
                    return None;
                }
                let slime_chunk = by < 40;
                // Slime chunks spawn at any light; swamp slimes need darkness.
                if !slime_chunk && !is_dark_enough(world, dim, bx, by, bz) {
                    return None;
                }
                return Some(if slime_chunk {
                    (MobKind::Slime, 4, 4)
                } else {
                    (MobKind::Slime, 1, 1)
                });
            }
            if !is_dark_enough(world, dim, bx, by, bz) {
                return None;
            }
            Some(match kind {
                MobKind::Witch => (kind, 1, 1),
                MobKind::Enderman => (kind, 1, 4),
                _ => (kind, 4, 4),
            })
        }
        DimensionKind::Nether => {
            // Vanilla-like nether tables: each biome has its own species mix.
            let entries: &[(MobKind, u32)] = match biome {
                // Warped forests are crowded with groups of endermen.
                Some("warped_forest") => &[(MobKind::Enderman, 100)],
                // Soul sand valleys spawn skeleton groups with occasional endermen.
                Some("soul_sand_valley") => &[(MobKind::Skeleton, 85), (MobKind::Enderman, 15)],
                // Crimson forests: hoglins and piglins with some zombified piglins.
                Some("crimson_forest") => &[
                    (MobKind::Hoglin, 50),
                    (MobKind::Piglin, 35),
                    (MobKind::ZombifiedPiglin, 15),
                ],
                // Basalt deltas: magma cubes with a few piglins.
                Some("basalt_deltas") => &[(MobKind::MagmaCube, 80), (MobKind::Piglin, 20)],
                // Nether wastes: zombified piglins dominate, plus piglins and rare endermen.
                Some("nether_wastes") => &[
                    (MobKind::ZombifiedPiglin, 80),
                    (MobKind::Piglin, 15),
                    (MobKind::Enderman, 5),
                ],
                _ => return None,
            };
            let kind = pick_weighted(entries)?;
            if !is_dark_enough(world, dim, bx, by, bz) {
                return None;
            }
            let group = match kind {
                MobKind::MagmaCube => (1, 4),
                _ => (4, 4),
            };
            Some((kind, group.0, group.1))
        }
        DimensionKind::End => {
            if loaded_block(world, dim, bx, by - 1, bz).map(data::block_name) != Some("end_stone") {
                return None;
            }
            if !is_dark_enough(world, dim, bx, by, bz) {
                return None;
            }
            Some((MobKind::Enderman, 4, 4))
        }
    }
}

/// Rolls a natural overworld animal: grass block below with raw brightness above 8.
fn natural_creature_at(world: &mut World, bx: i32, by: i32, bz: i32) -> Option<(MobKind, i32, i32)> {
    if loaded_block(world, DimensionKind::Overworld, bx, by - 1, bz).map(data::block_name)
        != Some("grass_block")
    {
        return None;
    }
    if overworld_brightness(world, bx, by, bz) <= 8 {
        return None;
    }
    // Vanilla farm-animal weights: sheep 12, pig 10, chicken 10, cow 8.
    let entries = [
        (MobKind::Sheep, 12u32),
        (MobKind::Pig, 10),
        (MobKind::Chicken, 10),
        (MobKind::Cow, 8),
    ];
    let kind = pick_weighted(&entries)?;
    Some((kind, 4, 4))
}

/// Validation for the extra members of a group spawned next to the first mob.
fn group_member_ok(
    world: &World,
    seed: i64,
    dim: DimensionKind,
    kind: MobKind,
    bx: i32,
    by: i32,
    bz: i32,
) -> bool {
    let Some(below) = natural_spawn_floor_ok(world, dim, bx, by, bz) else {
        return false;
    };
    if !spawn_headroom_ok(world, dim, kind, bx, by, bz) {
        return false;
    }
    match kind {
        MobKind::Slime => slime_can_spawn(world, seed, dim, bx, by, bz),
        MobKind::Cow | MobKind::Pig | MobKind::Sheep | MobKind::Chicken => {
            data::block_name(below) == "grass_block"
        }
        _ => true,
    }
}

/// Picks a random spawn cell in the 24..128 block ring around a player: a uniform
/// position in the annulus, a random height in the dimension's spawn range and a loaded
/// chunk.
fn random_spawn_cell(
    world: &World,
    dim: DimensionKind,
    px: f64,
    pz: f64,
) -> Option<(i32, i32, i32)> {
    let info = world.info(dim);
    let angle = f64::from(rand::random::<f32>()) * std::f64::consts::TAU;
    let min2 = SPAWN_MIN_DISTANCE * SPAWN_MIN_DISTANCE;
    let max2 = SPAWN_MAX_DISTANCE * SPAWN_MAX_DISTANCE;
    let dist = (min2 + f64::from(rand::random::<f32>()) * (max2 - min2)).sqrt();
    let x = px + angle.cos() * dist;
    let z = pz + angle.sin() * dist;
    let (bx, bz) = (x.floor() as i32, z.floor() as i32);
    if world.loaded_chunk(dim, ChunkPos::from_block(bx, bz)).is_none() {
        return None;
    }
    let by = match dim {
        // The End has no caves: stand on the first solid block of the column (central
        // island or end city island).
        DimensionKind::End => {
            let mut found = None;
            for y in (56..=80).rev() {
                let Some(state) = loaded_block(world, dim, bx, y, bz) else {
                    return None;
                };
                if data::is_solid(state) {
                    found = Some(y + 1);
                    break;
                }
            }
            found?
        }
        // The nether terrain lives in y=0..=128: above the lava sea, below the bedrock roof.
        DimensionKind::Nether => 33 + (rand::random::<u32>() % (122 - 33 + 1)) as i32,
        // Random height over the whole overworld build range (surface and caves alike).
        DimensionKind::Overworld => {
            let low = info.min_y + 1;
            let high = info.max_y() - 1;
            low + (rand::random::<u32>() % (high - low + 1) as u32) as i32
        }
    };
    Some((bx, by, bz))
}

/// A live mob entity.
#[derive(Debug, Clone)]
pub struct Mob {
    pub id: i32,
    pub uuid: Uuid,
    pub kind: MobKind,
    pub dim: DimensionKind,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// Body yaw in degrees (sent in move/teleport packets).
    pub yaw: f32,
    /// Head yaw in degrees (sent with `rotate_head`, trails the body yaw).
    pub head_yaw: f32,
    pub pitch: f32,
    pub vy: f64,
    /// Horizontal knockback velocity (blocks per tick).
    pub vx: f64,
    pub vz: f64,
    pub on_ground: bool,
    pub health: f32,
    /// Timer for periodic behaviours (slime hops, enderman teleports).
    special_timer: u32,
    /// Charged creepers (struck by lightning) explode with double power and radius.
    pub charged: bool,
    /// Creeper fuse countdown in ticks (0 = not fusing).
    pub fuse: u32,
    attack_cooldown: u32,
    jump_cooldown: u32,
    /// Steering velocity (blocks per tick) smoothed from AI movement intent.
    move_vx: f64,
    move_vz: f64,
    /// Current navigation path (standable waypoint cells) and progress.
    path: Vec<PathNode>,
    path_index: usize,
    path_goal: Option<(f64, f64, f64)>,
    repath_cooldown: u32,
    /// True while a target is being chased (path is dropped when the target is lost).
    chasing: bool,
    /// Last seen target: player uuid, feet position, and remaining memory ticks. Mobs keep
    /// moving toward the last seen position for a short time when line of sight is broken.
    target_uuid: Option<Uuid>,
    last_target: Option<(f64, f64, f64)>,
    target_memory: u32,
    idle_ticks: u32,
    look_timer: u32,
    /// Ticks without horizontal progress while trying to move; triggers a path reset so
    /// mobs never freeze against a ledge or wall.
    stuck_ticks: u32,
    /// Remaining panic ticks after being hurt (passive mobs run away from the attacker).
    flee_ticks: u32,
    /// Remaining ticks a neutral zombified piglin stays hostile after being provoked.
    provoked_ticks: u32,
    /// Fixed-point (1/4096 block) position and angle bytes last sent to clients;
    /// deltas are accumulated exactly like the client does so positions never drift.
    tracked_x: i64,
    tracked_y: i64,
    tracked_z: i64,
    tracked_yaw: i8,
    tracked_head_yaw: i8,
}

/// Immutable per-tick view of a mob used by entity tracking.
#[derive(Debug, Clone)]
pub struct MobSnapshot {
    pub id: i32,
    pub uuid: Uuid,
    pub kind: MobKind,
    pub dim: DimensionKind,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub head_yaw: f32,
    pub pitch: f32,
    pub health: f32,
}

/// Finds a safe standing height near `around_y` in a loaded chunk (for enderman teleports).
fn find_surface_y(
    world: &mut World,
    dim: DimensionKind,
    bx: i32,
    bz: i32,
    around_y: i32,
) -> Option<f64> {
    if world
        .loaded_chunk(dim, ChunkPos::from_block(bx, bz))
        .is_none()
    {
        return None;
    }
    let info = world.info(dim).clone();
    let top = (around_y + 6).min(info.max_y());
    let bottom = (around_y - 8).max(info.min_y);
    for y in (bottom..=top).rev() {
        let state = world.get_block(dim, bx, y, bz);
        if data::is_solid(state) {
            let a = world.get_block(dim, bx, y + 1, bz);
            let b = world.get_block(dim, bx, y + 2, bz);
            if !data::is_solid(a) && !data::is_solid(b) {
                return Some(f64::from(y + 1));
            }
            return None;
        }
    }
    None
}

fn face_offset(direction: i32) -> (i32, i32, i32) {
    match direction {
        0 => (0, -1, 0),
        1 => (0, 1, 0),
        2 => (0, 0, -1),
        3 => (0, 0, 1),
        4 => (-1, 0, 0),
        _ => (1, 0, 0),
    }
}

/// Maps a spawn egg item id to one of the simulated mob kinds.
pub fn mob_kind_from_spawn_egg(item_id: i32) -> Option<MobKind> {
    let name = data::item_name(item_id)?;
    let kind_name = name.strip_suffix("_spawn_egg")?;
    match kind_name {
        "zombie" => Some(MobKind::Zombie),
        "skeleton" => Some(MobKind::Skeleton),
        "creeper" => Some(MobKind::Creeper),
        "spider" => Some(MobKind::Spider),
        "enderman" => Some(MobKind::Enderman),
        "slime" => Some(MobKind::Slime),
        "iron_golem" => Some(MobKind::IronGolem),
        "cow" => Some(MobKind::Cow),
        "pig" => Some(MobKind::Pig),
        "sheep" => Some(MobKind::Sheep),
        "chicken" => Some(MobKind::Chicken),
        "villager" => Some(MobKind::Villager),
        "witch" => Some(MobKind::Witch),
        "zombified_piglin" => Some(MobKind::ZombifiedPiglin),
        "piglin" => Some(MobKind::Piglin),
        "hoglin" => Some(MobKind::Hoglin),
        "magma_cube" => Some(MobKind::MagmaCube),
        "strider" => Some(MobKind::Strider),
        _ => None,
    }
}

/// Fixed-point scale used by relative entity move packets (1/4096 block).
const POS_SCALE: f64 = 4096.0;

/// Ticks a mob keeps chasing the last seen target position after line of sight is lost.
const TARGET_MEMORY_TICKS: u32 = 100;

/// Converts degrees into the signed byte angle used by entity rotation packets.
pub fn angle_byte(degrees: f32) -> i8 {
    ((degrees * 256.0 / 360.0).round() as i32 & 0xff) as u8 as i8
}

/// Wraps degrees into `[-180, 180)`.
fn wrap_degrees(angle: f32) -> f32 {
    (angle + 180.0).rem_euclid(360.0) - 180.0
}

/// Rotates `current` toward `target` by at most `max_step` degrees along the shortest arc.
fn approach_angle(current: f32, target: f32, max_step: f32) -> f32 {
    let diff = wrap_degrees(target - current);
    if diff.abs() <= max_step {
        wrap_degrees(current + diff)
    } else {
        wrap_degrees(current + max_step.copysign(diff))
    }
}

/// Block state at a position without generating chunks outside the loaded area.
fn block_at(world: &mut World, dim: DimensionKind, x: i32, y: i32, z: i32) -> u16 {
    if world
        .loaded_chunk(dim, ChunkPos::from_block(x, z))
        .is_none()
    {
        return 0;
    }
    world.get_block(dim, x, y, z)
}

fn solid_at(world: &mut World, dim: DimensionKind, x: i32, y: i32, z: i32) -> bool {
    data::is_solid(block_at(world, dim, x, y, z))
}

/// True when a mob hitbox centred at `(x, z)` with feet at `y` overlaps a solid block.
fn collides_at(
    world: &mut World,
    dim: DimensionKind,
    x: f64,
    y: f64,
    z: f64,
    half_width: f64,
    height: f64,
) -> bool {
    const EPS: f64 = 1e-4;
    let min_x = (x - half_width + EPS).floor() as i32;
    let max_x = (x + half_width - EPS).floor() as i32;
    let min_z = (z - half_width + EPS).floor() as i32;
    let max_z = (z + half_width - EPS).floor() as i32;
    let min_y = (y + EPS).floor() as i32;
    let max_y = (y + height - EPS).floor() as i32;
    for by in min_y..=max_y {
        for bz in min_z..=max_z {
            for bx in min_x..=max_x {
                if solid_at(world, dim, bx, by, bz) {
                    return true;
                }
            }
        }
    }
    false
}

/// True when a mob hitbox at `(x, y, z)` would overlap a player standing at `(px, py, pz)`.
fn hits_player(
    px: f64,
    py: f64,
    pz: f64,
    x: f64,
    y: f64,
    z: f64,
    reach: f64,
    height: f64,
) -> bool {
    let dx = x - px;
    let dz = z - pz;
    dx * dx + dz * dz < reach * reach && y < py + 1.8 && y + height > py
}

/// Nudges a mob out of a block it overlaps (for example after falling into a one-block dip
/// beside a wall) to the nearest free spot so it never stays frozen inside terrain.
fn unstick(
    world: &mut World,
    mob: &mut Mob,
    players: &[(Uuid, DimensionKind, f64, f64, f64, bool)],
) {
    let (width, height) = mob.kind.hitbox();
    let half_width = width * 0.5;
    let reach = half_width + 0.3;
    let dim = mob.dim;
    let blocked_at = |world: &mut World, x: f64, y: f64, z: f64| {
        collides_at(world, dim, x, y, z, half_width, height)
            || players.iter().any(|&(_, pdim, px, py, pz, _)| {
                pdim == dim && hits_player(px, py, pz, x, y, z, reach, height)
            })
    };
    if !blocked_at(world, mob.x, mob.y, mob.z) {
        return;
    }
    // 1. Try to climb out straight up (up to three blocks).
    for dy in 1..=3 {
        let ny = mob.y + f64::from(dy);
        if !blocked_at(world, mob.x, ny, mob.z) {
            mob.y = ny;
            mob.vy = 0.0;
            mob.on_ground = false;
            return;
        }
    }
    // 2. Scan nearby column centres on this level (and one above) for a free spot.
    let base_x = mob.x.floor() + 0.5;
    let base_z = mob.z.floor() + 0.5;
    for radius in 1..=3i32 {
        for dz in -radius..=radius {
            for dx in -radius..=radius {
                if dx.abs() != radius && dz.abs() != radius {
                    continue;
                }
                for dy in [0.0, 1.0] {
                    let nx = base_x + f64::from(dx);
                    let nz = base_z + f64::from(dz);
                    let ny = mob.y + dy;
                    if !blocked_at(world, nx, ny, nz) {
                        mob.x = nx;
                        mob.z = nz;
                        mob.y = ny;
                        mob.vy = 0.0;
                        mob.on_ground = false;
                        return;
                    }
                }
            }
        }
    }
}

/// Moves the mob horizontally with per-axis collision so it slides along walls and cannot
/// walk through players. One-block ledges are stepped up automatically (so mobs can climb
/// village paths, slabs of terrain and the lip of shallow dips). Returns `(blocked_x,
/// blocked_z)`.
fn move_horizontal(
    world: &mut World,
    mob: &mut Mob,
    dx: f64,
    dz: f64,
    players: &[(Uuid, DimensionKind, f64, f64, f64, bool)],
) -> (bool, bool) {
    unstick(world, mob, players);
    let (width, height) = mob.kind.hitbox();
    let half_width = width * 0.5;
    let reach = half_width + 0.3;
    let dim = mob.dim;
    let mut blocked_x = false;
    let mut blocked_z = false;
    if dx != 0.0 {
        let steps = (dx.abs() / 0.25).ceil().max(1.0) as i32;
        let step = dx / f64::from(steps);
        for _ in 0..steps {
            let nx = mob.x + step;
            let blocked = collides_at(world, dim, nx, mob.y, mob.z, half_width, height)
                || players.iter().any(|&(_, pdim, px, py, pz, _)| {
                    pdim == dim && hits_player(px, py, pz, nx, mob.y, mob.z, reach, height)
                });
            if blocked {
                let ny = mob.y + 1.0;
                let can_step = mob.on_ground
                    && !blocked_z
                    && !collides_at(world, dim, nx, ny, mob.z, half_width, height)
                    && !collides_at(world, dim, mob.x, ny, mob.z, half_width, height)
                    && !players.iter().any(|&(_, pdim, px, py, pz, _)| {
                        pdim == dim && hits_player(px, py, pz, nx, ny, mob.z, reach, height)
                    });
                if can_step {
                    mob.y = ny;
                    mob.on_ground = false;
                    mob.x = nx;
                } else {
                    blocked_x = true;
                    break;
                }
            } else {
                mob.x = nx;
            }
        }
    }
    if dz != 0.0 {
        let steps = (dz.abs() / 0.25).ceil().max(1.0) as i32;
        let step = dz / f64::from(steps);
        for _ in 0..steps {
            let nz = mob.z + step;
            let blocked = collides_at(world, dim, mob.x, mob.y, nz, half_width, height)
                || players.iter().any(|&(_, pdim, px, py, pz, _)| {
                    pdim == dim && hits_player(px, py, pz, mob.x, mob.y, nz, reach, height)
                });
            if blocked {
                let ny = mob.y + 1.0;
                let can_step = mob.on_ground
                    && !blocked_x
                    && !collides_at(world, dim, mob.x, ny, nz, half_width, height)
                    && !collides_at(world, dim, mob.x, ny, mob.z, half_width, height)
                    && !players.iter().any(|&(_, pdim, px, py, pz, _)| {
                        pdim == dim && hits_player(px, py, pz, mob.x, ny, nz, reach, height)
                    });
                if can_step {
                    mob.y = ny;
                    mob.on_ground = false;
                    mob.z = nz;
                } else {
                    blocked_z = true;
                    break;
                }
            } else {
                mob.z = nz;
            }
        }
    }
    (blocked_x, blocked_z)
}

/// Starts a vanilla-style jump (initial 0.42 step, then gravity takes over).
fn start_jump(world: &mut World, mob: &mut Mob) -> bool {
    let (width, height) = mob.kind.hitbox();
    let half_width = width * 0.5;
    if collides_at(world, mob.dim, mob.x, mob.y + 0.42, mob.z, half_width, height) {
        return false;
    }
    mob.on_ground = false;
    mob.y += 0.42;
    mob.vy = 0.42;
    mob.jump_cooldown = 10;
    true
}

/// A standable block cell (feet position) used by pathfinding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct PathNode {
    x: i32,
    y: i32,
    z: i32,
}

/// Cached block-state view used during path searches (avoids repeated chunk lookups).
struct BlockGrid<'a> {
    world: &'a mut World,
    dim: DimensionKind,
    cache: HashMap<(i32, i32, i32), u16>,
}

impl<'a> BlockGrid<'a> {
    fn new(world: &'a mut World, dim: DimensionKind) -> Self {
        BlockGrid {
            world,
            dim,
            cache: HashMap::new(),
        }
    }

    fn state(&mut self, x: i32, y: i32, z: i32) -> u16 {
        if let Some(&state) = self.cache.get(&(x, y, z)) {
            return state;
        }
        let state = block_at(self.world, self.dim, x, y, z);
        self.cache.insert((x, y, z), state);
        state
    }

    fn solid(&mut self, x: i32, y: i32, z: i32) -> bool {
        data::is_solid(self.state(x, y, z))
    }

    fn passable(&mut self, x: i32, y: i32, z: i32) -> bool {
        let state = self.state(x, y, z);
        !data::is_solid(state) && !data::is_liquid(state)
    }

    /// Whether a mob using `height_blocks` vertical cells can stand with feet at `y`.
    fn standable(&mut self, x: i32, y: i32, z: i32, height_blocks: i32) -> bool {
        if !self.solid(x, y - 1, z) {
            return false;
        }
        for i in 0..height_blocks {
            if !self.passable(x, y + i, z) {
                return false;
            }
        }
        true
    }

    /// Finds a standable cell in a column near `y` (tolerating jumping/falling offsets).
    fn locate(&mut self, x: i32, y: i32, z: i32, height_blocks: i32) -> Option<PathNode> {
        for dy in [0, -1, 1, -2, 2] {
            if self.standable(x, y + dy, z, height_blocks) {
                return Some(PathNode {
                    x,
                    y: y + dy,
                    z,
                });
            }
        }
        None
    }
}

/// A* path search over standable block cells. Returns the waypoints after the start cell.
/// `max_drop` limits how many blocks a mob may drop down; `max_range` bounds the search
/// horizontally around the start.
fn find_path(
    world: &mut World,
    dim: DimensionKind,
    from: (f64, f64, f64),
    to: (f64, f64, f64),
    height_blocks: i32,
    max_drop: i32,
    max_range: i32,
) -> Option<Vec<PathNode>> {
    const MAX_EXPANSIONS: usize = 800;
    let mut grid = BlockGrid::new(world, dim);
    let sx = from.0.floor() as i32;
    let sy = from.1.floor() as i32;
    let sz = from.2.floor() as i32;
    let start = grid.locate(sx, sy, sz, height_blocks)?;
    let gx = to.0.floor() as i32;
    let gy = to.1.floor() as i32;
    let gz = to.2.floor() as i32;
    // Goal cell: the target column if standable, otherwise the closest standable cell nearby.
    let mut goal: Option<PathNode> = None;
    'rings: for r in 0..=2i32 {
        for dx in -r..=r {
            for dz in -r..=r {
                if dx.abs() != r && dz.abs() != r {
                    continue;
                }
                if let Some(node) = grid.locate(gx + dx, gy, gz + dz, height_blocks) {
                    goal = Some(node);
                    break 'rings;
                }
            }
        }
    }
    let goal = goal?;
    if start == goal {
        return Some(Vec::new());
    }
    let heuristic = |node: &PathNode| -> f64 {
        let dx = f64::from(node.x - goal.x).abs();
        let dz = f64::from(node.z - goal.z).abs();
        let dy = f64::from(node.y - goal.y).abs();
        (dx.max(dz) + 0.414_213_56 * dx.min(dz)) + dy * 0.9
    };
    let key = |node: &PathNode| (node.x, node.y, node.z);
    let mut open: BinaryHeap<Reverse<(u64, PathNode)>> = BinaryHeap::new();
    let mut g_score: HashMap<(i32, i32, i32), f64> = HashMap::new();
    let mut came_from: HashMap<(i32, i32, i32), PathNode> = HashMap::new();
    let mut closed: HashSet<(i32, i32, i32)> = HashSet::new();
    g_score.insert(key(&start), 0.0);
    open.push(Reverse(((heuristic(&start) * 1000.0) as u64, start)));
    let mut expansions = 0usize;
    let mut found = false;
    let dirs: [(i32, i32); 8] = [
        (1, 0),
        (-1, 0),
        (0, 1),
        (0, -1),
        (1, 1),
        (1, -1),
        (-1, 1),
        (-1, -1),
    ];
    while let Some(Reverse((_, current))) = open.pop() {
        let ckey = key(&current);
        if !closed.insert(ckey) {
            continue;
        }
        if current == goal {
            found = true;
            break;
        }
        expansions += 1;
        if expansions > MAX_EXPANSIONS {
            break;
        }
        let cg = g_score[&ckey];
        for &(dx, dz) in &dirs {
            let nx = current.x + dx;
            let nz = current.z + dz;
            if (nx - start.x).abs() > max_range || (nz - start.z).abs() > max_range {
                continue;
            }
            let diagonal = dx != 0 && dz != 0;
            if diagonal {
                // Do not cut corners through blocks.
                let side_a = grid.passable(current.x + dx, current.y, current.z)
                    && grid.passable(current.x + dx, current.y + 1, current.z);
                let side_b = grid.passable(current.x, current.y, current.z + dz)
                    && grid.passable(current.x, current.y + 1, current.z + dz);
                if !side_a || !side_b {
                    continue;
                }
            }
            let mut candidates: Vec<(PathNode, f64)> = Vec::with_capacity(3);
            // Walk straight ahead on the same level.
            if grid.standable(nx, current.y, nz, height_blocks) {
                candidates.push((
                    PathNode {
                        x: nx,
                        y: current.y,
                        z: nz,
                    },
                    if diagonal { 1.414_213_56 } else { 1.0 },
                ));
            }
            // Hop up one block (needs head room above the current cell).
            if grid.standable(nx, current.y + 1, nz, height_blocks)
                && grid.passable(current.x, current.y + height_blocks, current.z)
                && grid.passable(current.x, current.y + 1, current.z)
            {
                candidates.push((
                    PathNode {
                        x: nx,
                        y: current.y + 1,
                        z: nz,
                    },
                    1.8,
                ));
            }
            // Walk off a ledge and drop onto a lower standable cell.
            for drop in 1..=max_drop {
                let ny = current.y - drop;
                let mut column_open = true;
                for yy in (ny..=current.y + 1).rev() {
                    if !grid.passable(nx, yy, nz) {
                        column_open = false;
                        break;
                    }
                }
                if !column_open {
                    break;
                }
                if grid.standable(nx, ny, nz, height_blocks) {
                    candidates.push((
                        PathNode {
                            x: nx,
                            y: ny,
                            z: nz,
                        },
                        1.0 + 0.3 * f64::from(drop),
                    ));
                    break;
                }
            }
            for (neighbor, step_cost) in candidates {
                let nkey = key(&neighbor);
                if closed.contains(&nkey) {
                    continue;
                }
                let tentative = cg + step_cost;
                let better = match g_score.get(&nkey) {
                    Some(&old) => tentative + 1e-9 < old,
                    None => true,
                };
                if better {
                    g_score.insert(nkey, tentative);
                    came_from.insert(nkey, current);
                    let f = tentative + heuristic(&neighbor) * 1.05;
                    open.push(Reverse(((f * 1000.0) as u64, neighbor)));
                }
            }
        }
    }
    if !found {
        return None;
    }
    let mut path = vec![goal];
    let mut cursor = goal;
    while let Some(&parent) = came_from.get(&key(&cursor)) {
        if parent == start {
            break;
        }
        path.push(parent);
        cursor = parent;
    }
    path.reverse();
    Some(path)
}

/// Desired movement for one tick, produced by AI and smoothed into velocity.
#[derive(Debug, Clone, Copy, Default)]
struct Steer {
    vx: f64,
    vz: f64,
    jump: bool,
    /// False while a mob keeps its own momentum (slime hops).
    active: bool,
}

/// Player eye position from a mob-relative target offset `(dx, dy, dz)`.
fn player_eye(mob: &Mob, dx: f64, dy: f64, dz: f64) -> (f64, f64, f64) {
    (mob.x + dx, mob.y + dy + 1.62, mob.z + dz)
}

/// Drops any active chase path and target memory (called when the target is lost).
fn stop_chasing(mob: &mut Mob) {
    mob.target_memory = 0;
    mob.target_uuid = None;
    mob.last_target = None;
    if mob.chasing {
        mob.chasing = false;
        mob.path.clear();
        mob.path_index = 0;
        mob.path_goal = None;
        mob.repath_cooldown = 0;
    }
}

/// Advances along the mob's current path; returns the current waypoint if any.
fn current_waypoint(mob: &mut Mob) -> Option<PathNode> {
    while mob.path_index < mob.path.len() {
        let node = mob.path[mob.path_index];
        let wx = f64::from(node.x) + 0.5;
        let wz = f64::from(node.z) + 0.5;
        let dx = wx - mob.x;
        let dz = wz - mob.z;
        let horiz = (dx * dx + dz * dz).sqrt();
        if horiz < 0.4 && (mob.y - f64::from(node.y)).abs() < 0.6 {
            mob.path_index += 1;
            continue;
        }
        return Some(node);
    }
    None
}

/// Steers the mob along its existing path, returning `false` when the path is finished or
/// no longer reachable (so the caller repaths instead of freezing in place).
fn steer_along_path(mob: &mut Mob, speed: f64, steer: &mut Steer) -> bool {
    let Some(node) = current_waypoint(mob) else {
        return false;
    };
    let wx = f64::from(node.x) + 0.5;
    let wz = f64::from(node.z) + 0.5;
    let dx = wx - mob.x;
    let dz = wz - mob.z;
    let horiz = (dx * dx + dz * dz).sqrt();
    let dy = f64::from(node.y) - mob.y;
    if horiz > 0.05 {
        steer.vx = dx / horiz * speed;
        steer.vz = dz / horiz * speed;
        if dy > 0.4 && horiz < 0.85 {
            steer.jump = true;
        }
        return true;
    }
    // Directly above/below the waypoint: hop up at a one-block step, slide down to a
    // lower waypoint, and otherwise give up so the mob picks a reachable route.
    if dy > 0.4 && dy <= 1.5 {
        steer.jump = true;
        return true;
    }
    if dy < -0.4 && dy >= -1.5 {
        mob.path_index += 1;
        return steer_along_path(mob, speed, steer);
    }
    false
}

/// Chases `goal` with A* pathfinding; falls back to direct steering when no path exists.
fn chase_tick(
    world: &mut World,
    mob: &mut Mob,
    goal: (f64, f64, f64),
    speed: f64,
    max_drop: i32,
    steer: &mut Steer,
) {
    let goal_moved = match mob.path_goal {
        Some((gx, gy, gz)) => {
            let a = gx - goal.0;
            let b = gy - goal.1;
            let c = gz - goal.2;
            a * a + b * b + c * c > 1.5 * 1.5
        }
        None => true,
    };
    if goal_moved || mob.repath_cooldown == 0 {
        let path = find_path(
            world,
            mob.dim,
            (mob.x, mob.y, mob.z),
            goal,
            mob.kind.path_height(),
            max_drop,
            20,
        );
        match path {
            Some(nodes) => {
                mob.path = nodes;
                mob.path_index = 0;
                mob.path_goal = Some(goal);
                mob.repath_cooldown = 16 + rand::random::<u32>() % 8;
            }
            None => {
                mob.path.clear();
                mob.path_index = 0;
                mob.path_goal = None;
                mob.repath_cooldown = 8 + rand::random::<u32>() % 8;
            }
        }
    }
    if !steer_along_path(mob, speed, steer) {
        // Direct steering fallback (also covers already standing in the goal cell).
        let dx = goal.0 - mob.x;
        let dz = goal.2 - mob.z;
        let horiz = (dx * dx + dz * dz).sqrt();
        if horiz > 0.05 {
            steer.vx = dx / horiz * speed;
            steer.vz = dz / horiz * speed;
        }
    }
}

/// Wandering: follow the current wander path or idle, look around, then pick a new
/// reachable destination (never walking off ledges taller than one block).
fn wander_tick(
    world: &mut World,
    mob: &mut Mob,
    speed_scale: f64,
    steer: &mut Steer,
    look_at: &mut Option<(f64, f64, f64)>,
) {
    if mob.path_index < mob.path.len() {
        let speed = mob.kind.speed() * speed_scale;
        if steer_along_path(mob, speed, steer) {
            return;
        }
        mob.path.clear();
        mob.path_index = 0;
        mob.path_goal = None;
        mob.idle_ticks = if mob.kind.hostile() {
            30 + rand::random::<u32>() % 50
        } else {
            20 + rand::random::<u32>() % 50
        };
        return;
    }
    if mob.idle_ticks > 0 {
        mob.idle_ticks -= 1;
    }
    // Idle: glance around every couple of seconds.
    if mob.look_timer > 0 {
        mob.look_timer -= 1;
    } else {
        let yaw = wrap_degrees(mob.yaw + rand::random::<f32>() * 130.0 - 65.0);
        let pitch = f64::from(rand::random::<f32>() * 30.0 - 15.0).to_radians();
        let rad = f64::from(yaw).to_radians();
        let (sin, cos) = rad.sin_cos();
        let eye_h = mob.kind.hitbox().1 * 0.85;
        *look_at = Some((
            mob.x - sin * pitch.cos() * 6.0,
            mob.y + eye_h + pitch.sin() * 6.0,
            mob.z + cos * pitch.cos() * 6.0,
        ));
        mob.look_timer = 30 + rand::random::<u32>() % 50;
    }
    if mob.idle_ticks > 0 {
        return;
    }
    // Pick a random reachable destination nearby (drops deeper than one block are
    // disallowed so mobs do not wander off cliffs).
    let height_blocks = mob.kind.path_height();
    for _ in 0..4 {
        let angle = f64::from(rand::random::<f32>() * std::f32::consts::TAU);
        let dist = 4.0 + f64::from(rand::random::<f32>()) * 5.0;
        let goal = (
            mob.x + angle.cos() * dist,
            mob.y,
            mob.z + angle.sin() * dist,
        );
        if let Some(path) = find_path(
            world,
            mob.dim,
            (mob.x, mob.y, mob.z),
            goal,
            height_blocks,
            1,
            12,
        ) {
            if !path.is_empty() {
                mob.path = path;
                mob.path_index = 0;
                mob.path_goal = None;
                return;
            }
        }
    }
    mob.idle_ticks = 15 + rand::random::<u32>() % 25;
}

/// Panic movement: runs away from `from` `(x, z)` along a short path at `speed`, picking a
/// new escape path whenever the current one runs out.
fn flee_tick(
    world: &mut World,
    mob: &mut Mob,
    speed: f64,
    from: (f64, f64),
    steer: &mut Steer,
) {
    if mob.path_index >= mob.path.len() {
        let dx = mob.x - from.0;
        let dz = mob.z - from.1;
        let len = (dx * dx + dz * dz).sqrt().max(0.01);
        let goal = (mob.x + dx / len * 8.0, mob.y, mob.z + dz / len * 8.0);
        match find_path(
            world,
            mob.dim,
            (mob.x, mob.y, mob.z),
            goal,
            mob.kind.path_height(),
            2,
            12,
        ) {
            Some(nodes) if !nodes.is_empty() => {
                mob.path = nodes;
                mob.path_index = 0;
                mob.path_goal = None;
            }
            _ => {
                mob.path.clear();
                mob.path_index = 0;
                mob.path_goal = None;
            }
        }
    }
    if !steer_along_path(mob, speed, steer) {
        let dx = mob.x - from.0;
        let dz = mob.z - from.1;
        let len = (dx * dx + dz * dz).sqrt();
        if len > 0.01 {
            steer.vx = dx / len * speed;
            steer.vz = dz / len * speed;
        }
    }
}

/// Simple block line-of-sight test: samples the segment between two points and rejects
/// solid intervening blocks (so mobs cannot see or hit targets through walls).
fn has_line_of_sight(
    world: &mut World,
    dim: DimensionKind,
    from: (f64, f64, f64),
    to: (f64, f64, f64),
) -> bool {
    let dx = to.0 - from.0;
    let dy = to.1 - from.1;
    let dz = to.2 - from.2;
    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
    if dist < 0.5 {
        return true;
    }
    let steps = (dist / 0.25).ceil() as i32;
    for i in 1..steps {
        let t = f64::from(i) / f64::from(steps);
        let x = from.0 + dx * t;
        let y = from.1 + dy * t;
        let z = from.2 + dz * t;
        let block = block_at(world, dim, x.floor() as i32, y.floor() as i32, z.floor() as i32);
        if data::is_solid(block) {
            return false;
        }
    }
    true
}

impl Game {
    /// Uses a spawn egg on a block: spawns the mob in the clicked block (when replaceable)
    /// or the adjacent air cell. Returns `true` when the held item is a supported egg.
    pub fn handle_spawn_egg_on(
        &mut self,
        uuid: &Uuid,
        dim: DimensionKind,
        location: mcs_protocol::BlockPos,
        direction: i32,
    ) -> bool {
        let Some((held_id, game_mode, dead)) = self
            .players
            .get(uuid)
            .map(|p| (p.held_item().item_id, p.game_mode, p.dead))
        else {
            return false;
        };
        let Some(kind) = mob_kind_from_spawn_egg(held_id) else {
            return false;
        };
        if dead {
            return true;
        }
        let clicked = self.world.get_block(dim, location.x, location.y, location.z);
        let (ox, oy, oz) = face_offset(direction);
        let target = if data::is_replaceable(clicked) && !data::is_liquid(clicked) {
            location
        } else {
            location.offset(ox, oy, oz)
        };
        let (min_y, max_y) = {
            let info = self.world.info(dim);
            (info.min_y, info.max_y())
        };
        if !target.is_packable() || target.y < min_y || target.y > max_y {
            return true;
        }
        self.world
            .ensure_chunk(dim, ChunkPos::from_block(target.x, target.z));
        let block = self.world.get_block(dim, target.x, target.y, target.z);
        if data::is_solid(block) || data::is_liquid(block) {
            return true;
        }
        self.spawn_mob(
            kind,
            dim,
            f64::from(target.x) + 0.5,
            f64::from(target.y),
            f64::from(target.z) + 0.5,
        );
        if game_mode != GameMode::Creative.as_i32() {
            crate::ticking::consume_held_item(self, uuid);
        }
        true
    }

    /// Uses a spawn egg while not targeting a block: spawns the mob where the player looks.
    pub fn handle_spawn_egg_use(&mut self, uuid: &Uuid) -> bool {
        let Some((held_id, game_mode, dim, x, y, z, yaw, pitch, dead)) =
            self.players.get(uuid).map(|p| {
                (
                    p.held_item().item_id,
                    p.game_mode,
                    p.dim,
                    p.x,
                    p.y,
                    p.z,
                    p.yaw,
                    p.pitch,
                    p.dead,
                )
            })
        else {
            return false;
        };
        let Some(kind) = mob_kind_from_spawn_egg(held_id) else {
            return false;
        };
        if dead {
            return true;
        }
        let (dx, dy, dz) = crate::projectiles::look_vector(yaw, pitch);
        let mut spawn_pos = (x, y + 1.2, z);
        let mut t = 0.5f64;
        while t <= 4.0 {
            let px = x + dx * t;
            let py = y + 1.62 + dy * t;
            let pz = z + dz * t;
            let bx = px.floor() as i32;
            let by = py.floor() as i32;
            let bz = pz.floor() as i32;
            let block = self.world.get_block(dim, bx, by, bz);
            if data::is_solid(block) {
                spawn_pos = (f64::from(bx) + 0.5, f64::from(by + 1), f64::from(bz) + 0.5);
                break;
            }
            if !data::is_liquid(block) {
                spawn_pos = (px, py, pz);
            }
            t += 0.25;
        }
        let bx = spawn_pos.0.floor() as i32;
        let by = spawn_pos.1.floor() as i32;
        let bz = spawn_pos.2.floor() as i32;
        let (min_y, max_y) = {
            let info = self.world.info(dim);
            (info.min_y, info.max_y())
        };
        if by < min_y || by > max_y {
            return true;
        }
        self.world
            .ensure_chunk(dim, ChunkPos::from_block(bx, bz));
        if data::is_solid(self.world.get_block(dim, bx, by, bz)) {
            return true;
        }
        self.spawn_mob(
            kind,
            dim,
            f64::from(bx) + 0.5,
            f64::from(by),
            f64::from(bz) + 0.5,
        );
        if game_mode != GameMode::Creative.as_i32() {
            crate::ticking::consume_held_item(self, uuid);
        }
        true
    }

    /// Spawns a mob and returns its entity id. Visibility is handled by entity tracking.
    pub fn spawn_mob(&mut self, kind: MobKind, dim: DimensionKind, x: f64, y: f64, z: f64) -> i32 {
        let id = alloc_entity_id();
        let yaw = wrap_degrees(rand::random::<f32>() * 360.0);
        let mob = Mob {
            id,
            uuid: Uuid::from_u128((u128::from(id as u32) << 64) | 0x4d43_5352_4d4f_4200),
            kind,
            dim,
            x,
            y,
            z,
            yaw,
            head_yaw: yaw,
            pitch: 0.0,
            vy: 0.0,
            vx: 0.0,
            vz: 0.0,
            on_ground: true,
            health: kind.max_health(),
            special_timer: 0,
            charged: false,
            fuse: 0,
            attack_cooldown: 0,
            jump_cooldown: 0,
            move_vx: 0.0,
            move_vz: 0.0,
            path: Vec::new(),
            path_index: 0,
            path_goal: None,
            repath_cooldown: 0,
            chasing: false,
            target_uuid: None,
            last_target: None,
            target_memory: 0,
            idle_ticks: rand::random::<u32>() % 15,
            look_timer: 20 + rand::random::<u32>() % 40,
            stuck_ticks: 0,
            flee_ticks: 0,
            provoked_ticks: 0,
            tracked_x: (x * POS_SCALE).floor() as i64,
            tracked_y: (y * POS_SCALE).floor() as i64,
            tracked_z: (z * POS_SCALE).floor() as i64,
            tracked_yaw: angle_byte(yaw),
            tracked_head_yaw: angle_byte(yaw),
        };
        self.mobs.insert(id, mob);
        id
    }

    /// Natural mob spawning, run periodically (once per second).
    ///
    /// Follows the vanilla rules: separate monster (70) and creature (10) caps per player
    /// in each dimension, attempts in a 24..128 block ring around every player at a random
    /// height, two free cells above a suitable solid floor, darkness checks (night, caves
    /// or thunderstorms for overworld monsters), grass plus daylight for animals,
    /// biome-filtered nether and end species, and vanilla-like group sizes.
    pub fn try_spawn_mobs(&mut self) {
        if self.players.is_empty() || self.mobs.len() >= MAX_TOTAL_MOBS {
            return;
        }
        let difficulty = self.difficulty;
        let players: Vec<(DimensionKind, f64, f64, f64)> = self
            .players
            .values()
            .filter(|p| !p.dead)
            .map(|p| (p.dim, p.x, p.y, p.z))
            .collect();
        if players.is_empty() {
            return;
        }
        let mut monsters: HashMap<DimensionKind, usize> = HashMap::new();
        let mut creatures: HashMap<DimensionKind, usize> = HashMap::new();
        for mob in self.mobs.values() {
            if counts_as_monster(mob.kind) {
                *monsters.entry(mob.dim).or_insert(0) += 1;
            } else if is_creature(mob.kind) {
                *creatures.entry(mob.dim).or_insert(0) += 1;
            }
        }
        let seed = self.world.seed();
        let (spawn_x, spawn_y, spawn_z) = self.world.spawn_position();
        for &(dim, px, py, pz) in &players {
            if self.mobs.len() >= MAX_TOTAL_MOBS {
                break;
            }
            let players_in_dim = players.iter().filter(|p| p.0 == dim).count();
            let monster_cap = MONSTER_CAP_PER_PLAYER * players_in_dim;
            let creature_cap = CREATURE_CAP_PER_PLAYER * players_in_dim;
            // Hostile mobs: overworld monsters, nether species and end endermen.
            if difficulty > 0 {
                let attempts = match dim {
                    DimensionKind::Overworld => 320,
                    DimensionKind::Nether => 160,
                    DimensionKind::End => 64,
                };
                for _ in 0..attempts {
                    let current = monsters.get(&dim).copied().unwrap_or(0);
                    if current >= monster_cap || self.mobs.len() >= MAX_TOTAL_MOBS {
                        break;
                    }
                    let Some((bx, by, bz)) = random_spawn_cell(&self.world, dim, px, pz) else {
                        continue;
                    };
                    {
                        let dx = f64::from(bx) + 0.5 - px;
                        let dy = f64::from(by) - py;
                        let dz = f64::from(bz) + 0.5 - pz;
                        if dx * dx + dy * dy + dz * dz > SPAWN_MAX_3D * SPAWN_MAX_3D {
                            continue;
                        }
                    }
                    if dim == DimensionKind::Overworld {
                        // Keep the world spawn area free of natural monsters.
                        let dx = f64::from(bx) + 0.5 - spawn_x;
                        let dy = f64::from(by) - spawn_y;
                        let dz = f64::from(bz) + 0.5 - spawn_z;
                        if dx * dx + dy * dy + dz * dz < SPAWN_MIN_DISTANCE * SPAWN_MIN_DISTANCE {
                            continue;
                        }
                    }
                    if natural_spawn_floor_ok(&self.world, dim, bx, by, bz).is_none() {
                        continue;
                    }
                    let Some((kind, min, max)) =
                        natural_monster_at(&mut self.world, dim, bx, by, bz)
                    else {
                        continue;
                    };
                    if !spawn_headroom_ok(&self.world, dim, kind, bx, by, bz) {
                        continue;
                    }
                    let room = monster_cap
                        .saturating_sub(current)
                        .min(MAX_TOTAL_MOBS - self.mobs.len());
                    let spawned =
                        self.spawn_mob_group(kind, dim, bx, by, bz, min, max, room, seed);
                    *monsters.entry(dim).or_insert(0) += spawned;
                }
            }
            // Overworld animals: grass, daylight and the creature cap.
            if dim == DimensionKind::Overworld {
                for _ in 0..160 {
                    let current = creatures.get(&dim).copied().unwrap_or(0);
                    if current >= creature_cap || self.mobs.len() >= MAX_TOTAL_MOBS {
                        break;
                    }
                    let Some((bx, by, bz)) = random_spawn_cell(&self.world, dim, px, pz) else {
                        continue;
                    };
                    {
                        let d3x = f64::from(bx) + 0.5 - px;
                        let d3y = f64::from(by) - py;
                        let d3z = f64::from(bz) + 0.5 - pz;
                        if d3x * d3x + d3y * d3y + d3z * d3z > SPAWN_MAX_3D * SPAWN_MAX_3D {
                            continue;
                        }
                    }
                    let dx = f64::from(bx) + 0.5 - spawn_x;
                    let dy = f64::from(by) - spawn_y;
                    let dz = f64::from(bz) + 0.5 - spawn_z;
                    if dx * dx + dy * dy + dz * dz < SPAWN_MIN_DISTANCE * SPAWN_MIN_DISTANCE {
                        continue;
                    }
                    if natural_spawn_floor_ok(&self.world, dim, bx, by, bz).is_none() {
                        continue;
                    }
                    let Some((kind, min, max)) = natural_creature_at(&mut self.world, bx, by, bz)
                    else {
                        continue;
                    };
                    let room = creature_cap
                        .saturating_sub(current)
                        .min(MAX_TOTAL_MOBS - self.mobs.len());
                    let spawned =
                        self.spawn_mob_group(kind, dim, bx, by, bz, min, max, room, seed);
                    *creatures.entry(dim).or_insert(0) += spawned;
                }
                // Villages near the player get their inhabitants (villagers, an iron golem
                // and farm animals) whenever they are missing.
                self.populate_villages(px, pz);
            }
            // Nether striders walk the lava seas and lava pools.
            if dim == DimensionKind::Nether {
                let mut striders = self
                    .mobs
                    .values()
                    .filter(|m| m.dim == dim && m.kind == MobKind::Strider)
                    .count();
                let strider_cap = 6 * players_in_dim;
                let mut tries = 0;
                let free = |world: &World, x: i32, y: i32, z: i32| {
                    loaded_block(world, dim, x, y, z)
                        .is_some_and(|s| !data::is_solid(s) && !data::is_liquid(s))
                };
                while striders < strider_cap && self.mobs.len() < MAX_TOTAL_MOBS && tries < 64 {
                    tries += 1;
                    let angle = f64::from(rand::random::<f32>()) * std::f64::consts::TAU;
                    let min2 = SPAWN_MIN_DISTANCE * SPAWN_MIN_DISTANCE;
                    let max2 = SPAWN_MAX_DISTANCE * SPAWN_MAX_DISTANCE;
                    let dist = (min2 + f64::from(rand::random::<f32>()) * (max2 - min2)).sqrt();
                    let bx = (px + angle.cos() * dist).floor() as i32;
                    let bz = (pz + angle.sin() * dist).floor() as i32;
                    if self.world.loaded_chunk(dim, ChunkPos::from_block(bx, bz)).is_none() {
                        continue;
                    }
                    // Scan the column from the top: solid ground above the lava sea ends
                    // the search, an open lava cell becomes the walkable surface.
                    let mut surface = None;
                    for y in (31..=100).rev() {
                        let Some(state) = loaded_block(&self.world, dim, bx, y, bz) else {
                            break;
                        };
                        if data::block_name(state) == "lava" {
                            surface = Some(y + 1);
                            break;
                        }
                        if data::is_solid(state) {
                            break;
                        }
                    }
                    let Some(sy) = surface else {
                        continue;
                    };
                    if !free(&self.world, bx, sy, bz) || !free(&self.world, bx, sy + 1, bz) {
                        continue;
                    }
                    let mut spots = vec![(bx, bz)];
                    let group = 1 + (rand::random::<u32>() % 2) as i32;
                    for _ in 1..group {
                        let ox = rand::random::<i32>().rem_euclid(7) - 3;
                        let oz = rand::random::<i32>().rem_euclid(7) - 3;
                        let (nx, nz) = (bx + ox, bz + oz);
                        let lava_below = loaded_block(&self.world, dim, nx, sy - 1, nz)
                            .is_some_and(|s| data::block_name(s) == "lava");
                        if lava_below
                            && free(&self.world, nx, sy, nz)
                            && free(&self.world, nx, sy + 1, nz)
                            && !spots.contains(&(nx, nz))
                        {
                            spots.push((nx, nz));
                        }
                    }
                    for (sx, sz) in spots {
                        if self.mobs.len() >= MAX_TOTAL_MOBS || striders >= strider_cap {
                            break;
                        }
                        self.spawn_mob(
                            MobKind::Strider,
                            dim,
                            f64::from(sx) + 0.5,
                            f64::from(sy),
                            f64::from(sz) + 0.5,
                        );
                        striders += 1;
                    }
                }
            }
        }
    }

    /// Populates overworld villages near `(px, pz)` with villagers, an iron golem and farm
    /// animals when no villagers are present (freshly generated or after they despawned).
    fn populate_villages(&mut self, px: f64, pz: f64) {
        let seed = self.world.seed();
        let sites = mcs_world::structures::village_sites_near(
            seed,
            px.floor() as i32,
            pz.floor() as i32,
            100,
        );
        let dim = DimensionKind::Overworld;
        for (vx, vz, gy) in sites {
            if self.world.loaded_chunk(dim, ChunkPos::from_block(vx, vz)).is_none() {
                continue;
            }
            let populated = self.mobs.values().any(|m| {
                m.dim == dim
                    && m.kind == MobKind::Villager
                    && (m.x - f64::from(vx)).abs() <= 48.0
                    && (m.z - f64::from(vz)).abs() <= 48.0
            });
            if populated || self.mobs.len() + 16 >= MAX_TOTAL_MOBS {
                continue;
            }
            // Villagers around the plaza and along the paths (offsets stay clear of roofs,
            // the well and the lamp posts).
            for &(dx, dz) in &[
                (3, 0),
                (-3, 1),
                (3, -2),
                (1, 3),
                (-1, -3),
                (2, 3),
                (-6, -7),
                (4, -7),
            ] {
                let (x, z) = (vx + dx, vz + dz);
                if let Some(y) = loaded_standing_y(&self.world, dim, x, z, gy) {
                    self.spawn_mob(
                        MobKind::Villager,
                        dim,
                        f64::from(x) + 0.5,
                        f64::from(y),
                        f64::from(z) + 0.5,
                    );
                }
            }
            if let Some(y) = loaded_standing_y(&self.world, dim, vx + 3, vz + 1, gy) {
                self.spawn_mob(
                    MobKind::IronGolem,
                    dim,
                    f64::from(vx + 3) + 0.5,
                    f64::from(y),
                    f64::from(vz + 1) + 0.5,
                );
            }
            // Farm animals beside the village farm (farm sits at +19, 0 from the centre).
            let animals = [
                (MobKind::Cow, 17, -6),
                (MobKind::Cow, 21, -6),
                (MobKind::Sheep, 18, 6),
                (MobKind::Sheep, 22, 5),
                (MobKind::Chicken, 16, 5),
                (MobKind::Chicken, 23, -4),
            ];
            for (kind, dx, dz) in animals {
                let (x, z) = (vx + dx, vz + dz);
                if let Some(y) = loaded_standing_y(&self.world, dim, x, z, gy) {
                    self.spawn_mob(
                        kind,
                        dim,
                        f64::from(x) + 0.5,
                        f64::from(y),
                        f64::from(z) + 0.5,
                    );
                }
            }
        }
    }

    /// Spawns a vanilla-like group of `min..=max` mobs around a validated feet cell and
    /// returns how many were spawned (clamped by `room`).
    fn spawn_mob_group(
        &mut self,
        kind: MobKind,
        dim: DimensionKind,
        bx: i32,
        by: i32,
        bz: i32,
        min: i32,
        max: i32,
        room: usize,
        seed: i64,
    ) -> usize {
        if room == 0 {
            return 0;
        }
        let span = (max - min + 1).max(1) as u32;
        let count = ((min + (rand::random::<u32>() % span) as i32) as usize).min(room);
        let mut spawned = 0usize;
        for i in 0..count {
            let (cx, cy, cz) = if i == 0 {
                (bx, by, bz)
            } else {
                let dx = (rand::random::<u32>() % 7) as i32 - 3;
                let dz = (rand::random::<u32>() % 7) as i32 - 3;
                let (cx, cz) = (bx + dx, bz + dz);
                // Let the group member settle a couple of blocks up or down on rough ground.
                let mut spot = None;
                for dy in [0i32, -1, 1, -2, 2] {
                    if group_member_ok(&self.world, seed, dim, kind, cx, by + dy, cz) {
                        spot = Some((cx, by + dy, cz));
                        break;
                    }
                }
                match spot {
                    Some(v) => v,
                    None => continue,
                }
            };
            self.spawn_mob(
                kind,
                dim,
                f64::from(cx) + 0.5,
                f64::from(cy),
                f64::from(cz) + 0.5,
            );
            spawned += 1;
        }
        spawned
    }

    /// Immutable views of every live mob (for entity tracking).
    pub fn mob_snapshots(&self) -> Vec<MobSnapshot> {
        self.mobs
            .values()
            .map(|m| MobSnapshot {
                id: m.id,
                uuid: m.uuid,
                kind: m.kind,
                dim: m.dim,
                x: m.x,
                y: m.y,
                z: m.z,
                yaw: m.yaw,
                head_yaw: m.head_yaw,
                pitch: m.pitch,
                health: m.health,
            })
            .collect()
    }

    /// Applies horizontal knockback to a mob away from `(dx, dz)`.
    pub fn knockback_mob(&mut self, mob_id: i32, dx: f64, dz: f64, strength: f64) {
        let len = (dx * dx + dz * dz).sqrt();
        if len < 1e-6 {
            return;
        }
        if let Some(mob) = self.mobs.get_mut(&mob_id) {
            mob.vx = dx / len * strength;
            mob.vz = dz / len * strength;
            mob.on_ground = false;
            mob.vy = mob.vy.max(0.12);
        }
    }

    /// Sends an entity velocity packet knocking a player away from `(dx, dz)`.
    pub fn knockback_player(&mut self, uuid: &Uuid, dx: f64, dz: f64, strength: f64) {
        let len = (dx * dx + dz * dz).sqrt();
        if len < 1e-6 {
            return;
        }
        let Some((entity_id, dim)) = self.players.get(uuid).map(|p| (p.entity_id, p.dim)) else {
            return;
        };
        let packet = encode(&cb::EntityVelocity {
            entity_id,
            velocity: (
                dx / len * strength,
                0.12 * strength.min(1.0),
                dz / len * strength,
            ),
        });
        if let Some(player) = self.players.get(uuid) {
            let _ = player.send(packet.clone());
        }
        for other in self.players.values() {
            if other.uuid != *uuid
                && other.dim == dim
                && other.known_entities.contains(&entity_id)
            {
                let _ = other.send(packet.clone());
            }
        }
    }

    /// Removes a mob without drops and notifies every tracking player.
    pub fn remove_mob(&mut self, mob_id: i32) {
        if self.mobs.remove(&mob_id).is_none() {
            return;
        }
        let remove = encode(&cb::RemoveEntities {
            entity_ids: vec![mob_id],
        });
        for player in self.players.values_mut() {
            if player.known_entities.remove(&mob_id) {
                let _ = player.send(remove.clone());
            }
        }
    }

    /// Applies damage to a mob; handles death, health metadata, hurt animation and sounds.
    pub fn damage_mob(&mut self, mob_id: i32, amount: f32, _attacker_name: &str) -> bool {
        if amount <= 0.0 {
            return false;
        }
        let Some(mob) = self.mobs.get_mut(&mob_id) else {
            return false;
        };
        mob.health = (mob.health - amount).max(0.0);
        if mob.health > 0.0 {
            if mob.kind == MobKind::ZombifiedPiglin {
                // Neutral until hit: turns hostile for a while once attacked.
                mob.provoked_ticks = 600;
            } else if !mob.kind.hostile() {
                // Hurt passive mobs panic and run away for a few seconds.
                mob.flee_ticks = 90;
            }
        }
        let health = mob.health;
        let dead = health <= 0.0;
        let kind = mob.kind;
        let mob_dim = mob.dim;
        let (x, y, z) = (mob.x, mob.y, mob.z);
        let category = if kind.hostile() { 5 } else { 6 };
        let mut xp_award = 0i32;
        if dead {
            self.mobs.remove(&mob_id);
            let remove = encode(&cb::RemoveEntities {
                entity_ids: vec![mob_id],
            });
            for player in self.players.values_mut() {
                if player.known_entities.remove(&mob_id) {
                    let _ = player.send(remove.clone());
                }
            }
            if let Some(sound) = kind.death_sound() {
                self.broadcast_sound_at(sound, category, x, y, z, 1.0, 1.0);
            }
            for &(drop_name, min, max) in mob_drops(kind) {
                let count = if max > min {
                    min + (rand::random::<u32>() % (max - min + 1) as u32) as i32
                } else {
                    min
                };
                if count > 0 {
                    self.spawn_named_drop(mob_dim, x, y, z, drop_name, count, 10);
                }
            }
            xp_award = match kind {
                MobKind::Zombie
                | MobKind::Skeleton
                | MobKind::Creeper
                | MobKind::Spider
                | MobKind::Slime
                | MobKind::Witch => 5,
                MobKind::Enderman => 5,
                MobKind::IronGolem => 0,
                MobKind::Cow | MobKind::Pig | MobKind::Sheep => 2,
                MobKind::Chicken => 1,
                MobKind::Villager | MobKind::Strider => 0,
                MobKind::ZombifiedPiglin
                | MobKind::Piglin
                | MobKind::Hoglin
                | MobKind::MagmaCube => 5,
            };
        } else {
            let meta = encode(&cb::EntityMetadata::health(mob_id, health));
            let hurt = encode(&cb::HurtAnimation {
                entity_id: mob_id,
                yaw: 0.0,
            });
            for player in self.players.values() {
                if player.known_entities.contains(&mob_id) {
                    let _ = player.send(meta.clone());
                    let _ = player.send(hurt.clone());
                }
            }
            if let Some(sound) = kind.hurt_sound() {
                self.broadcast_sound_at(sound, category, x, y, z, 1.0, 1.0);
            }
        }
        if xp_award > 0 {
            let nearby = self
                .players
                .values()
                .filter(|p| p.dim == mob_dim && !p.dead)
                .filter_map(|p| {
                    let dx = p.x - x;
                    let dz = p.z - z;
                    let d2 = dx * dx + dz * dz;
                    (d2 <= 16.0 * 16.0).then_some((d2, p.uuid))
                })
                .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
                .map(|(_, uuid)| uuid);
            if let Some(uuid) = nearby {
                self.add_experience(&uuid, xp_award);
            }
        }
        true
    }

    /// Advances every mob by one tick (gravity, AI, attacks and movement packets).
    pub fn tick_mobs(&mut self) {
        let difficulty = self.difficulty;
        // `targetable` is false for dead, creative and spectator players: they still keep
        // nearby mobs simulated (no instant despawn on death or in creative), but hostile
        // mobs ignore them as attack targets.
        let players: Vec<(Uuid, DimensionKind, f64, f64, f64, bool)> = self
            .players
            .values()
            .map(|p| {
                let targetable = !p.dead
                    && matches!(
                        crate::game::GameMode::from_i32(p.game_mode),
                        crate::game::GameMode::Survival | crate::game::GameMode::Adventure
                    );
                (p.uuid, p.dim, p.x, p.y, p.z, targetable)
            })
            .collect();
        let mob_positions: Vec<(i32, DimensionKind, f64, f64, f64)> = self
            .mobs
            .values()
            .map(|m| (m.id, m.dim, m.x, m.y, m.z))
            .collect();
        let hostile_mobs: Vec<(i32, DimensionKind, f64, f64, f64)> = self
            .mobs
            .values()
            .filter(|m| m.kind.hostile())
            .map(|m| (m.id, m.dim, m.x, m.y, m.z))
            .collect();
        let mut mob_damage_requests: Vec<(i32, f32)> = Vec::new();
        let mut damage_requests: Vec<(Uuid, f32, String)> = Vec::new();
        let mut updates: Vec<(i32, RawPacket)> = Vec::new();
        let mut despawn: Vec<i32> = Vec::new();
        let mut explosions: Vec<(i32, DimensionKind, f64, f64, f64, bool)> = Vec::new();
        let mut sound_events: Vec<(DimensionKind, &'static str, f64, f64, f64)> = Vec::new();
        let mut shoot_requests: Vec<(
            DimensionKind,
            (f64, f64, f64),
            (f64, f64, f64),
            f64,
            f32,
            String,
        )> = Vec::new();

        {
            let Game { mobs, world, .. } = self;
            for mob in mobs.values_mut() {
                let start_x = mob.x;
                let start_z = mob.z;
                let cx = mob.x.floor() as i32;
                let cz = mob.z.floor() as i32;
                let mut nearest: Option<(Uuid, f64, f64, f64, f64)> = None;
                let mut nearest_any = f64::MAX;
                let mut nearest_any_pos: Option<(f64, f64, f64)> = None;
                let eye = (mob.x, mob.y + 1.5, mob.z);
                for &(pu, pdim, px, py, pz, targetable) in &players {
                    if pdim != mob.dim {
                        continue;
                    }
                    let dx = px - mob.x;
                    let dy = py - mob.y;
                    let dz = pz - mob.z;
                    let d2 = dx * dx + dy * dy + dz * dz;
                    if d2 < nearest_any {
                        nearest_any = d2;
                        nearest_any_pos = Some((px, py, pz));
                    }
                    if targetable && d2 <= 24.0 * 24.0 {
                        let better = nearest.map_or(true, |(_, _, _, _, d)| d2 < d * d);
                        if better
                            && has_line_of_sight(world, mob.dim, eye, (px, py + 1.5, pz))
                        {
                            nearest = Some((pu, dx, dy, dz, d2.sqrt()));
                        }
                    }
                }
                // Vanilla despawn: peaceful removes monsters, anything beyond 128 blocks
                // from every player is removed at once, and monsters in the 32..128 block
                // band also despawn with a small chance per tick.
                if difficulty == 0 && counts_as_monster(mob.kind) {
                    despawn.push(mob.id);
                    continue;
                }
                if nearest_any > DESPAWN_HARD_DISTANCE * DESPAWN_HARD_DISTANCE {
                    despawn.push(mob.id);
                    continue;
                }
                if counts_as_monster(mob.kind)
                    && nearest_any > DESPAWN_SOFT_DISTANCE * DESPAWN_SOFT_DISTANCE
                    && rand::random::<u32>() % 800 == 0
                {
                    despawn.push(mob.id);
                    continue;
                }
                // Target selection with short-term memory: hostiles keep moving toward the
                // last seen target position for a few seconds when line of sight breaks
                // (e.g. while pathfinding around a wall), but only attack visible targets.
                let target_visible = nearest.is_some();
                let mut target = nearest;
                let hostile_now = mob.kind.hostile()
                    || (mob.kind == MobKind::ZombifiedPiglin && mob.provoked_ticks > 0);
                if !hostile_now {
                    target = None;
                } else if let Some((pu, dx, dy, dz, _)) = nearest {
                    mob.target_uuid = Some(pu);
                    mob.last_target = Some((mob.x + dx, mob.y + dy, mob.z + dz));
                    mob.target_memory = TARGET_MEMORY_TICKS;
                } else if mob.target_memory > 0 {
                    let still_valid = mob.target_uuid.is_some_and(|pu| {
                        players.iter().any(|&(other, pdim, _, _, _, targetable)| {
                            other == pu && pdim == mob.dim && targetable
                        })
                    });
                    if still_valid {
                        if let Some((tx, ty, tz)) = mob.last_target {
                            let dx = tx - mob.x;
                            let dy = ty - mob.y;
                            let dz = tz - mob.z;
                            let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                            if dist <= 24.0 {
                                mob.target_memory -= 1;
                                let pu = mob.target_uuid.unwrap_or_default();
                                target = Some((pu, dx, dy, dz, dist));
                                if dist < 1.0 {
                                    // Reached the last seen spot: give up soon.
                                    mob.target_memory = mob.target_memory.min(10);
                                }
                            } else {
                                mob.target_memory = 0;
                            }
                        }
                    } else {
                        mob.target_memory = 0;
                        mob.target_uuid = None;
                    }
                }
                // Nearby players (any game mode) catch a mob's attention: idle mobs turn to
                // look at them and passive mobs pause when a player stands right beside.
                let mut look_player: Option<(f64, f64, f64)> = None;
                let mut look_player_dist = f64::MAX;
                for &(_pu, pdim, px, py, pz, _) in &players {
                    if pdim != mob.dim {
                        continue;
                    }
                    let dx = px - mob.x;
                    let dy = py - mob.y;
                    let dz = pz - mob.z;
                    let d = (dx * dx + dy * dy + dz * dz).sqrt();
                    if d < 7.5
                        && d < look_player_dist
                        && has_line_of_sight(world, mob.dim, eye, (px, py + 1.6, pz))
                    {
                        look_player = Some((px, py + 1.6, pz));
                        look_player_dist = d;
                    }
                }
                // Only mobs close to a player are simulated; make sure their chunk exists.
                world.ensure_chunk(mob.dim, ChunkPos::from_block(cx, cz));
                if mob.attack_cooldown > 0 {
                    mob.attack_cooldown -= 1;
                }
                if mob.provoked_ticks > 0 {
                    mob.provoked_ticks -= 1;
                }
                if mob.jump_cooldown > 0 {
                    mob.jump_cooldown -= 1;
                }
                if mob.repath_cooldown > 0 {
                    mob.repath_cooldown -= 1;
                }
                // Fluid-aware physics: swimming/buoyancy in water and lava, bubble columns,
                // otherwise normal gravity and ground collision.
                let feet_y = mob.y.floor() as i32;
                let head_y = (mob.y + 1.2).floor() as i32;
                let feet_kind = fluid_kind_at(world, mob.dim, cx, feet_y, cz);
                let head_kind = fluid_kind_at(world, mob.dim, cx, head_y, cz);
                let bubble = match (feet_kind, head_kind) {
                    (Some(FluidKind::BubbleUp), _) | (_, Some(FluidKind::BubbleUp)) => {
                        Some(FluidKind::BubbleUp)
                    }
                    (Some(FluidKind::BubbleDown), _) | (_, Some(FluidKind::BubbleDown)) => {
                        Some(FluidKind::BubbleDown)
                    }
                    _ => None,
                };
                let liquid = feet_kind
                    .filter(|k| matches!(k, FluidKind::Water | FluidKind::Lava))
                    .or_else(|| {
                        head_kind.filter(|k| matches!(k, FluidKind::Water | FluidKind::Lava))
                    });
                if let Some(kind) = bubble {
                    mob.on_ground = false;
                    match kind {
                        FluidKind::BubbleUp => mob.vy = (mob.vy + 0.16).clamp(-0.25, 0.55),
                        _ => mob.vy = (mob.vy - 0.16).clamp(-0.6, 0.25),
                    }
                } else if let Some(kind) = liquid {
                    mob.on_ground = false;
                    match kind {
                        FluidKind::Water => {
                            let submerged = feet_kind == Some(FluidKind::Water)
                                && head_kind == Some(FluidKind::Water);
                            if submerged {
                                // Buoyancy floats submerged mobs toward the surface.
                                mob.vy = (mob.vy * 0.72 + 0.045).clamp(-0.28, 0.32);
                            } else {
                                // Floating at the surface: damp vertical motion.
                                mob.vy = (mob.vy * 0.55 - 0.005).clamp(-0.12, 0.08);
                            }
                        }
                        FluidKind::Lava => {
                            if mob.kind == MobKind::Strider {
                                // Striders ride the lava surface instead of sinking.
                                mob.y = f64::from(feet_y + 1);
                                mob.vy = 0.0;
                                mob.on_ground = true;
                            } else {
                                mob.vy = (mob.vy * 0.6 - 0.03).clamp(-0.18, 0.12);
                            }
                        }
                        _ => {}
                    }
                } else {
                    if mob.on_ground {
                        let below = (mob.y - 0.001).floor() as i32;
                        let lava_floor = mob.kind == MobKind::Strider
                            && fluid_kind_at(world, mob.dim, cx, below, cz)
                                == Some(FluidKind::Lava);
                        if !solid_at(world, mob.dim, cx, below, cz) && !lava_floor {
                            mob.on_ground = false;
                        }
                    }
                    if !mob.on_ground {
                        // Vanilla gravity with air drag (terminal velocity ≈ -3.9).
                        mob.vy = ((mob.vy - 0.08) * 0.98).max(-3.5);
                    }
                }
                if !mob.on_ground {
                    let new_y = mob.y + mob.vy;
                    if mob.vy < 0.0 {
                        // Sweep every block layer crossed this tick: fast falls (up to
                        // -3.5 blocks/tick) must land on the highest solid block instead of
                        // clipping into the ground.
                        let from_y = mob.y.floor() as i32;
                        let to_y = new_y.floor() as i32;
                        let mut landed_on = None;
                        for y in (to_y..=from_y).rev() {
                            if solid_at(world, mob.dim, cx, y, cz) {
                                landed_on = Some(y);
                                break;
                            }
                        }
                        if let Some(hit_y) = landed_on {
                            mob.y = f64::from(hit_y + 1);
                            mob.vy = 0.0;
                            if bubble.is_none() && liquid.is_none() {
                                mob.on_ground = true;
                            }
                        } else {
                            mob.y = new_y;
                        }
                    } else if mob.vy > 0.0 {
                        let check_y = (new_y + 1.2).floor() as i32;
                        if solid_at(world, mob.dim, cx, check_y, cz) {
                            mob.vy = 0.0;
                        } else {
                            mob.y = new_y;
                        }
                    }
                }
                // Special periodic behaviours: endermen teleport.
                if mob.special_timer > 0 {
                    mob.special_timer -= 1;
                } else if mob.kind == MobKind::Enderman {
                    if rand::random::<u8>() % 4 == 0 {
                        let ox = rand::random::<i32>().rem_euclid(17) - 8;
                        let oz = rand::random::<i32>().rem_euclid(17) - 8;
                        if ox != 0 || oz != 0 {
                            let tx = cx + ox;
                            let tz = cz + oz;
                            if let Some(ty) =
                                find_surface_y(world, mob.dim, tx, tz, mob.y.floor() as i32)
                            {
                                mob.x = f64::from(tx) + 0.5;
                                mob.y = ty;
                                mob.z = f64::from(tz) + 0.5;
                                mob.on_ground = true;
                                mob.vy = 0.0;
                                mob.vx = 0.0;
                                mob.vz = 0.0;
                                mob.move_vx = 0.0;
                                mob.move_vz = 0.0;
                                mob.path.clear();
                                mob.path_index = 0;
                                mob.path_goal = None;
                                mob.repath_cooldown = 0;
                                sound_events.push((
                                    mob.dim,
                                    "entity.enderman.teleport",
                                    mob.x,
                                    mob.y + 1.0,
                                    mob.z,
                                ));
                            }
                        }
                    }
                    mob.special_timer = 30 + rand::random::<u32>() % 40;
                }
                // AI produces a movement intent (`steer`), a look target and attacks;
                // physics, gentle turning and packets are applied below.
                let mut steer = Steer {
                    active: true,
                    ..Steer::default()
                };
                let mut look_at: Option<(f64, f64, f64)> = None;
                if mob.flee_ticks > 0 && !mob.kind.hostile() {
                    // Hurt passive mobs panic and sprint away from the nearest player.
                    mob.flee_ticks -= 1;
                    stop_chasing(mob);
                    if let Some((fx, _fy, fz)) = nearest_any_pos {
                        flee_tick(world, mob, mob.kind.speed() * 1.7, (fx, fz), &mut steer);
                    }
                    if look_player.is_some() {
                        look_at = look_player;
                    }
                } else if matches!(mob.kind, MobKind::Slime | MobKind::MagmaCube) {
                    // Slimes and magma cubes hop toward their target (or a random
                    // direction) and keep their momentum while airborne.
                    let (mut dir_x, mut dir_z) = {
                        let a = f64::from(rand::random::<f32>() * std::f32::consts::TAU);
                        (a.cos(), a.sin())
                    };
                    if let Some((pu, dx, dy, dz, dist)) = target {
                        if target_visible {
                            look_at = Some(player_eye(mob, dx, dy, dz));
                        }
                        if dist > 0.001 {
                            dir_x = dx / dist;
                            dir_z = dz / dist;
                        }
                        if target_visible
                            && mob.on_ground
                            && dist <= 1.9
                            && dy.abs() <= 2.0
                            && mob.attack_cooldown == 0
                            && difficulty > 0
                        {
                            mob.attack_cooldown = 20;
                            let base = mob.kind.damage();
                            let scaled = match difficulty {
                                1 => (base - 1.0).max(1.0),
                                2 => base,
                                _ => base + 1.0,
                            };
                            damage_requests.push((
                                pu,
                                scaled,
                                mob.kind.display_name().to_string(),
                            ));
                        }
                    }
                    if mob.on_ground {
                        mob.move_vx = 0.0;
                        mob.move_vz = 0.0;
                        if mob.special_timer == 0 {
                            let (width, height) = mob.kind.hitbox();
                            let can_hop = !collides_at(
                                world,
                                mob.dim,
                                mob.x,
                                mob.y + 0.42,
                                mob.z,
                                width * 0.5,
                                height,
                            );
                            if can_hop {
                                let hop = if target.is_some() { 0.11 } else { 0.06 };
                                mob.move_vx = dir_x * hop;
                                mob.move_vz = dir_z * hop;
                                mob.y += 0.42;
                                mob.vy = 0.42;
                                mob.on_ground = false;
                                if look_at.is_none() {
                                    look_at = Some((
                                        mob.x + dir_x * 4.0,
                                        mob.y + 0.8,
                                        mob.z + dir_z * 4.0,
                                    ));
                                }
                            }
                            mob.special_timer = 16 + rand::random::<u32>() % 14;
                        }
                    } else {
                        steer.active = false;
                        mob.move_vx *= 0.995;
                        mob.move_vz *= 0.995;
                        if look_at.is_none() && (mob.move_vx.abs() + mob.move_vz.abs()) > 0.01 {
                            look_at = Some((
                                mob.x + mob.move_vx * 20.0,
                                mob.y + 0.8,
                                mob.z + mob.move_vz * 20.0,
                            ));
                        }
                    }
                } else if mob.kind == MobKind::Creeper {
                    if let Some((_pu, dx, dy, dz, dist)) = target {
                        mob.chasing = true;
                        if target_visible {
                            look_at = Some(player_eye(mob, dx, dy, dz));
                        }
                        if mob.fuse == 0 {
                            if target_visible && dist <= 3.0 && dy.abs() <= 3.0 && difficulty > 0 {
                                mob.fuse = 30;
                                sound_events.push((
                                    mob.dim,
                                    "entity.creeper.primed",
                                    mob.x,
                                    mob.y + 1.0,
                                    mob.z,
                                ));
                            } else if dist > 1.5 {
                                let goal = (mob.x + dx, mob.y + dy, mob.z + dz);
                                chase_tick(world, mob, goal, mob.kind.speed(), 3, &mut steer);
                            }
                        } else if dist > 7.0 || !target_visible {
                            mob.fuse = 0;
                        } else {
                            mob.fuse -= 1;
                            if mob.fuse == 0 {
                                explosions.push((mob.id, mob.dim, mob.x, mob.y, mob.z, mob.charged));
                            }
                        }
                    } else {
                        mob.fuse = 0;
                        stop_chasing(mob);
                        wander_tick(world, mob, 0.7, &mut steer, &mut look_at);
                    }
                } else if mob.kind == MobKind::Witch {
                    if let Some((pu, dx, dy, dz, dist)) = target {
                        mob.chasing = true;
                        if target_visible {
                            look_at = Some(player_eye(mob, dx, dy, dz));
                        }
                        if dist > 9.0 {
                            let goal = (mob.x + dx, mob.y + dy, mob.z + dz);
                            chase_tick(world, mob, goal, mob.kind.speed(), 3, &mut steer);
                        }
                        if target_visible
                            && dist <= 10.0
                            && dy.abs() <= 4.0
                            && mob.attack_cooldown == 0
                            && difficulty > 0
                        {
                            mob.attack_cooldown = 40;
                            let base = mob.kind.damage();
                            let scaled = match difficulty {
                                1 => (base - 1.0).max(1.0),
                                2 => base,
                                _ => base + 1.0,
                            };
                            damage_requests.push((pu, scaled, "Witch".to_string()));
                            sound_events.push((
                                mob.dim,
                                "entity.witch.throw",
                                mob.x,
                                mob.y + 1.2,
                                mob.z,
                            ));
                        }
                    } else {
                        stop_chasing(mob);
                        wander_tick(world, mob, 0.7, &mut steer, &mut look_at);
                    }
                } else if mob.kind == MobKind::IronGolem {
                    // Iron golems guard their village: chase and strike nearby monsters.
                    let threat = hostile_mobs
                        .iter()
                        .filter(|&&(id, dim, x, y, z)| {
                            id != mob.id
                                && dim == mob.dim
                                && (y - mob.y).abs() <= 6.0
                                && (x - mob.x).powi(2) + (z - mob.z).powi(2) <= 12.0 * 12.0
                        })
                        .min_by(|a, b| {
                            let da = (a.2 - mob.x).powi(2) + (a.4 - mob.z).powi(2);
                            let db = (b.2 - mob.x).powi(2) + (b.4 - mob.z).powi(2);
                            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                        })
                        .copied();
                    if let Some((tid, _tdim, tx, ty, tz)) = threat {
                        let dx = tx - mob.x;
                        let dz = tz - mob.z;
                        let dist = (dx * dx + dz * dz).sqrt();
                        look_at = Some((tx, ty + 1.0, tz));
                        if dist > 1.8 {
                            chase_tick(
                                world,
                                mob,
                                (tx, ty, tz),
                                mob.kind.speed() * 1.2,
                                2,
                                &mut steer,
                            );
                        }
                        if dist <= 2.4 && mob.attack_cooldown == 0 {
                            mob.attack_cooldown = 20;
                            mob_damage_requests.push((tid, 8.0));
                            sound_events.push((
                                mob.dim,
                                "entity.iron_golem.attack",
                                mob.x,
                                mob.y + 1.2,
                                mob.z,
                            ));
                        }
                    } else {
                        stop_chasing(mob);
                        wander_tick(world, mob, 0.8, &mut steer, &mut look_at);
                    }
                } else if mob.kind == MobKind::Skeleton {
                    if let Some((_pu, dx, dy, dz, dist)) = target {
                        mob.chasing = true;
                        if target_visible {
                            look_at = Some(player_eye(mob, dx, dy, dz));
                        }
                        // Skeletons are ranged-only: they never melee, they back away and
                        // keep shooting arrows as long as they can see the target.
                        if target_visible
                            && dist >= 3.0
                            && dist <= 16.0
                            && dy.abs() <= 6.0
                            && mob.attack_cooldown == 0
                            && difficulty > 0
                        {
                            mob.attack_cooldown = 40;
                            let damage = match difficulty {
                                1 => 2.0,
                                2 => 3.0,
                                _ => 4.0,
                            };
                            let from = (mob.x, mob.y + 1.2, mob.z);
                            let target = (mob.x + dx, mob.y + dy + 0.9, mob.z + dz);
                            shoot_requests.push((
                                mob.dim,
                                from,
                                target,
                                1.6,
                                damage,
                                "Skeleton".to_string(),
                            ));
                            sound_events.push((
                                mob.dim,
                                "entity.skeleton.shoot",
                                mob.x,
                                mob.y + 1.5,
                                mob.z,
                            ));
                        }
                        let step = mob.kind.speed() * 0.8;
                        if dist > 9.0 {
                            let goal = (mob.x + dx, mob.y + dy, mob.z + dz);
                            chase_tick(world, mob, goal, step, 3, &mut steer);
                        } else if dist < 4.0 && dist > 0.001 {
                            steer.vx = -dx / dist * step;
                            steer.vz = -dz / dist * step;
                        }
                    } else {
                        stop_chasing(mob);
                        wander_tick(world, mob, 0.7, &mut steer, &mut look_at);
                    }
                } else if mob.kind.hostile() || mob.provoked_ticks > 0 {
                    if let Some((pu, dx, dy, dz, dist)) = target {
                        mob.chasing = true;
                        if target_visible {
                            look_at = Some(player_eye(mob, dx, dy, dz));
                        }
                        if dist > 1.2 {
                            let goal = (mob.x + dx, mob.y + dy, mob.z + dz);
                            chase_tick(world, mob, goal, mob.kind.speed(), 3, &mut steer);
                        }
                        if target_visible
                            && dist <= 1.9
                            && dy.abs() <= 2.0
                            && mob.attack_cooldown == 0
                            && difficulty > 0
                        {
                            mob.attack_cooldown = 20;
                            let base = mob.kind.damage();
                            let scaled = match difficulty {
                                1 => (base - 1.0).max(1.0),
                                2 => base,
                                _ => base + 1.0,
                            };
                            damage_requests.push((pu, scaled, mob.kind.display_name().to_string()));
                        }
                    } else {
                        stop_chasing(mob);
                        wander_tick(world, mob, 0.7, &mut steer, &mut look_at);
                    }
                } else {
                    stop_chasing(mob);
                    wander_tick(world, mob, 1.0, &mut steer, &mut look_at);
                }
                // Idle mobs keep facing a nearby player (works in every game mode, so
                // entities feel aware even when a creative/spectator player is watching).
                if target.is_none() && look_player.is_some() {
                    look_at = look_player;
                }
                // Smooth steering toward the desired velocity.
                if steer.active {
                    let accel = if liquid.is_some() {
                        0.15
                    } else if mob.on_ground {
                        0.35
                    } else {
                        0.08
                    };
                    mob.move_vx += (steer.vx - mob.move_vx) * accel;
                    mob.move_vz += (steer.vz - mob.move_vz) * accel;
                    if steer.vx == 0.0
                        && steer.vz == 0.0
                        && mob.on_ground
                        && mob.move_vx.abs() < 0.002
                        && mob.move_vz.abs() < 0.002
                    {
                        mob.move_vx = 0.0;
                        mob.move_vz = 0.0;
                    }
                }
                // Jump when the path climbs a block.
                if steer.jump && mob.on_ground && mob.jump_cooldown == 0 {
                    let _ = start_jump(world, mob);
                }
                let (blocked_x, blocked_z) = move_horizontal(
                    world,
                    mob,
                    mob.move_vx + mob.vx,
                    mob.move_vz + mob.vz,
                    &players,
                );
                if blocked_x {
                    mob.vx = 0.0;
                }
                if blocked_z {
                    mob.vz = 0.0;
                }
                if (blocked_x || blocked_z) && steer.active {
                    let want_speed = (steer.vx * steer.vx + steer.vz * steer.vz).sqrt();
                    if want_speed > 0.005 && mob.on_ground && mob.jump_cooldown == 0 {
                        // Hop up a one-block obstacle (vanilla mobs jump up single steps).
                        let ox = steer.vx / want_speed * 0.45;
                        let oz = steer.vz / want_speed * 0.45;
                        let (width, height) = mob.kind.hitbox();
                        let half_width = width * 0.5;
                        let raised_clear = !collides_at(
                            world,
                            mob.dim,
                            mob.x,
                            mob.y + 1.01,
                            mob.z,
                            half_width,
                            height,
                        );
                        let ahead_clear = !collides_at(
                            world,
                            mob.dim,
                            mob.x + ox,
                            mob.y + 1.01,
                            mob.z + oz,
                            half_width,
                            height,
                        );
                        if raised_clear && ahead_clear {
                            let _ = start_jump(world, mob);
                        }
                    }
                }
                // Knockback velocity (decays quickly).
                if mob.vx.abs() > 0.001 || mob.vz.abs() > 0.001 {
                    mob.vx *= 0.8;
                    mob.vz *= 0.8;
                    if mob.vx.abs() < 0.004 {
                        mob.vx = 0.0;
                    }
                    if mob.vz.abs() < 0.004 {
                        mob.vz = 0.0;
                    }
                }
                // Smooth head/body turning: the head leads toward the look target (or the
                // direction of travel) and the body follows movement, or turns when the
                // head is clamped past its ±75° limit.
                if let Some((lx, _ly, lz)) = look_at {
                    let ddx = lx - mob.x;
                    let ddz = lz - mob.z;
                    if ddx.abs() + ddz.abs() > 1e-4 {
                        let yaw = (-ddx).atan2(ddz).to_degrees() as f32;
                        mob.head_yaw = approach_angle(mob.head_yaw, yaw, 25.0);
                    }
                }
                let move_speed = (mob.move_vx * mob.move_vx + mob.move_vz * mob.move_vz).sqrt();
                if move_speed > 0.02 {
                    let move_yaw = (-mob.move_vx).atan2(mob.move_vz).to_degrees() as f32;
                    if look_at.is_none() {
                        mob.head_yaw = approach_angle(mob.head_yaw, move_yaw, 25.0);
                    }
                    mob.yaw = approach_angle(mob.yaw, move_yaw, 18.0);
                } else if wrap_degrees(mob.head_yaw - mob.yaw).abs() > 75.0 {
                    mob.yaw = approach_angle(mob.yaw, mob.head_yaw, 10.0);
                }
                // Soft separation: push overlapping mobs apart so a group chasing the
                // same player does not collapse onto one spot.
                let mut push_x = 0.0f64;
                let mut push_z = 0.0f64;
                const MIN_MOB_DISTANCE: f64 = 0.9;
                for &(other_id, other_dim, ox, oy, oz) in &mob_positions {
                    if other_id == mob.id || other_dim != mob.dim {
                        continue;
                    }
                    if (mob.y - oy).abs() > 1.5 {
                        continue;
                    }
                    let ddx = mob.x - ox;
                    let ddz = mob.z - oz;
                    let d2 = ddx * ddx + ddz * ddz;
                    if d2 >= MIN_MOB_DISTANCE * MIN_MOB_DISTANCE {
                        continue;
                    }
                    if d2 > 1.0e-6 {
                        let d = d2.sqrt();
                        let push = (MIN_MOB_DISTANCE - d) * 0.5;
                        push_x += ddx / d * push;
                        push_z += ddz / d * push;
                    } else {
                        let angle = f64::from(mob.id) * 2.399_963_229_728_653;
                        push_x += angle.cos() * 0.12;
                        push_z += angle.sin() * 0.12;
                    }
                }
                if push_x.abs() > 1.0e-4 || push_z.abs() > 1.0e-4 {
                    move_horizontal(
                        world,
                        mob,
                        push_x.clamp(-0.2, 0.2),
                        push_z.clamp(-0.2, 0.2),
                        &players,
                    );
                }
                // Stuck recovery: a mob that keeps trying to move but makes no horizontal
                // progress (wedged against a ledge, fence or wall) drops its path, hops once
                // and picks a fresh route instead of freezing in place.
                let wants_move =
                    steer.active && (steer.vx.abs() + steer.vz.abs() > 0.01 || steer.jump);
                let progressed = (mob.x - start_x).abs() + (mob.z - start_z).abs() > 0.01;
                if wants_move && !progressed && mob.on_ground {
                    mob.stuck_ticks += 1;
                    if mob.stuck_ticks > 25 {
                        mob.stuck_ticks = 0;
                        mob.path.clear();
                        mob.path_index = 0;
                        mob.path_goal = None;
                        mob.repath_cooldown = 0;
                        mob.idle_ticks = 0;
                        let _ = start_jump(world, mob);
                    }
                } else {
                    mob.stuck_ticks = 0;
                }
                // Broadcast movement using fixed-point deltas tracked exactly as the
                // client accumulates them (no drift); head yaw goes out as rotate_head.
                let lx = (mob.x * POS_SCALE).floor() as i64;
                let ly = (mob.y * POS_SCALE).floor() as i64;
                let lz = (mob.z * POS_SCALE).floor() as i64;
                let ddx = lx - mob.tracked_x;
                let ddy = ly - mob.tracked_y;
                let ddz = lz - mob.tracked_z;
                let yaw_byte = angle_byte(mob.yaw);
                let yaw_changed = yaw_byte != mob.tracked_yaw;
                let moved = ddx != 0 || ddy != 0 || ddz != 0;
                if moved || yaw_changed {
                    let packet = if ddx.abs() < 32767 && ddy.abs() < 32767 && ddz.abs() < 32767 {
                        if yaw_changed {
                            encode(&cb::MoveEntityLook {
                                entity_id: mob.id,
                                dx: ddx as i16,
                                dy: ddy as i16,
                                dz: ddz as i16,
                                yaw: yaw_byte,
                                pitch: 0,
                                on_ground: mob.on_ground,
                            })
                        } else {
                            encode(&cb::MoveEntity {
                                entity_id: mob.id,
                                dx: ddx as i16,
                                dy: ddy as i16,
                                dz: ddz as i16,
                                on_ground: mob.on_ground,
                            })
                        }
                    } else {
                        encode(&cb::EntityTeleport {
                            entity_id: mob.id,
                            x: mob.x,
                            y: mob.y,
                            z: mob.z,
                            dx: 0.0,
                            dy: 0.0,
                            dz: 0.0,
                            yaw: mob.yaw,
                            pitch: 0.0,
                            flags: 0,
                            on_ground: mob.on_ground,
                        })
                    };
                    updates.push((mob.id, packet));
                    mob.tracked_x = lx;
                    mob.tracked_y = ly;
                    mob.tracked_z = lz;
                    mob.tracked_yaw = yaw_byte;
                }
                let head_byte = angle_byte(mob.head_yaw);
                if head_byte != mob.tracked_head_yaw {
                    updates.push((
                        mob.id,
                        encode(&cb::RotateHead {
                            entity_id: mob.id,
                            head_yaw: head_byte,
                        }),
                    ));
                    mob.tracked_head_yaw = head_byte;
                }
            }
        }

        for id in despawn {
            self.remove_mob(id);
        }
        for (id, amount) in mob_damage_requests {
            self.damage_mob(id, amount, "Iron Golem");
        }
        for (mob_id, dim, x, y, z, charged) in explosions {
            self.remove_mob(mob_id);
            explode_at(self, dim, x, y + 0.5, z, charged);
        }
        for (_dim, name, x, y, z) in sound_events {
            if let Some(sound) = data::sound_id(name) {
                self.broadcast_sound_at(sound, 5, x, y, z, 1.0, 1.0);
            }
        }
        for (dim, from, target, speed, damage, shooter) in shoot_requests {
            self.spawn_mob_arrow(dim, from, target, speed, damage, &shooter);
        }
        for (player, amount, name) in damage_requests {
            self.damage_player(&player, amount, DamageKind::Mob(name));
        }
        for (entity_id, packet) in updates {
            for player in self.players.values() {
                if player.known_entities.contains(&entity_id) {
                    let _ = player.send(packet.clone());
                }
            }
        }
    }
}

/// Creeper explosion: area damage with linear falloff plus destruction of nearby soft
/// blocks. Charged creepers double the entity radius and use a wider blast crater.
fn explode_at(game: &mut Game, dim: DimensionKind, x: f64, y: f64, z: f64, charged: bool) {
    let radius = if charged { 6.0 } else { 3.0 };
    let max_damage = if charged { 20.0 } else { 10.0 };
    let victims: Vec<(Uuid, f32)> = game
        .players
        .values()
        .filter(|p| p.dim == dim && !p.dead)
        .filter_map(|p| {
            let dx = p.x - x;
            let dy = (p.y + 0.9) - y;
            let dz = p.z - z;
            let d = (dx * dx + dy * dy + dz * dz).sqrt();
            (d <= radius)
                .then(|| (p.uuid, (max_damage * (1.0 - d / radius).max(0.25)) as f32))
        })
        .collect();
    for (uuid, dmg) in victims {
        game.damage_player(&uuid, dmg, DamageKind::Explosion("Creeper".to_string()));
        if let Some((dx, dz)) = game.players.get(&uuid).map(|p| (p.x - x, p.z - z)) {
            game.knockback_player(&uuid, dx, dz, 0.8);
        }
    }
    let mob_targets: Vec<(i32, f32)> = game
        .mobs
        .values()
        .filter(|m| m.dim == dim)
        .filter_map(|m| {
            let dx = m.x - x;
            let dy = (m.y + 0.9) - y;
            let dz = m.z - z;
            let d = (dx * dx + dy * dy + dz * dz).sqrt();
            (d <= radius)
                .then(|| (m.id, (max_damage * (1.0 - d / radius).max(0.25)) as f32))
        })
        .collect();
    for (id, dmg) in mob_targets {
        game.damage_mob(id, dmg, "Creeper");
    }
    // Destroy soft blocks inside the blast crater.
    let block_radius: i32 = if charged { 4 } else { 2 };
    let info = game.world.info(dim).clone();
    let (bx, by, bz) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
    let mut changed = Vec::new();
    for dy in -block_radius..=block_radius {
        for dz in -block_radius..=block_radius {
            for dx in -block_radius..=block_radius {
                if dx * dx + dy * dy + dz * dz > block_radius * block_radius {
                    continue;
                }
                let p = BlockPos::new(bx + dx, by + dy, bz + dz);
                if info.section_index(p.y).is_none() {
                    continue;
                }
                if game.world.loaded_chunk(dim, ChunkPos::from_block(p.x, p.z)).is_none() {
                    continue;
                }
                let state = game.world.get_block(dim, p.x, p.y, p.z);
                if state == 0 || data::is_liquid(state) {
                    continue;
                }
                let name = data::block_name(state);
                if matches!(
                    name,
                    "bedrock"
                        | "barrier"
                        | "obsidian"
                        | "crying_obsidian"
                        | "end_stone"
                        | "reinforced_deepslate"
                        | "structure_void"
                ) {
                    continue;
                }
                if game.apply_block_change(dim, p, 0) {
                    changed.push(p);
                }
            }
        }
    }
    if !changed.is_empty() {
        game.send_light_updates(dim, &changed);
    }
    if let Some(sound) = data::sound_id("entity.generic.explode") {
        game.broadcast_sound_at(sound, 6, x, y, z, 1.0, 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::game::{GameMode, Server};

    fn test_game(tag: &str) -> (std::sync::Arc<Server>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("mcsrust-mobs-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut config = Config::default();
        config.world = dir.join("world").to_string_lossy().to_string();
        config.save_interval = 0;
        config.level_type = "flat".to_string();
        let server = Server::new(config).unwrap();
        (server, dir)
    }

    #[test]
    fn mob_falls_and_lands_on_surface() {
        let (server, dir) = test_game("gravity");
        let (tx, _rx) = tokio::sync::mpsc::channel(64);
        let uuid = crate::auth::offline_uuid("Observer");
        let mut game = server.game.lock().unwrap();
        game.add_player(
            &server,
            crate::game::NewPlayer {
                uuid,
                name: "Observer".into(),
                tx,
                cancel: crate::game::CancelToken::new(),
                settings: mcs_protocol::packet::ClientSettings::default(),
            },
        )
        .unwrap();
        let player = game.players.get_mut(&uuid).unwrap();
        player.x = 0.5;
        player.y = -60.0;
        player.z = 0.5;
        // Overworld surface is y=-60 in the superflat generator; spawn the mob 3 blocks up.
        let id = game.spawn_mob(MobKind::Cow, DimensionKind::Overworld, 8.5, -57.0, 8.5);
        game.mobs.get_mut(&id).unwrap().on_ground = false;
        for _ in 0..40 {
            game.tick_mobs();
        }
        let mob = game.mobs.get(&id).unwrap();
        assert_eq!(mob.y, -60.0);
        assert!(mob.on_ground);
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn zombie_chases_and_hits_player() {
        let (server, dir) = test_game("chase");
        // Inject a fake player structure by joining through Game::add_player.
        let (tx, _rx) = tokio::sync::mpsc::channel(64);
        let uuid = crate::auth::offline_uuid("Tester");
        {
            let mut game = server.game.lock().unwrap();
            game.add_player(
                &server,
                crate::game::NewPlayer {
                    uuid,
                    name: "Tester".into(),
                    tx,
                    cancel: crate::game::CancelToken::new(),
                    settings: mcs_protocol::packet::ClientSettings::default(),
                },
            )
            .unwrap();
            let player = game.players.get_mut(&uuid).unwrap();
            player.game_mode = GameMode::Survival.as_i32();
            player.x = 0.5;
            player.y = -60.0;
            player.z = 0.5;
            player.health = 20.0;
            let id = game.spawn_mob(MobKind::Zombie, DimensionKind::Overworld, 2.5, -60.0, 0.5);
            for _ in 0..200 {
                game.tick_mobs();
                if game.players.get(&uuid).map_or(true, |p| p.health < 20.0) {
                    break;
                }
                let _ = id;
            }
            let health = game.players.get(&uuid).unwrap().health;
            assert!(health < 20.0, "zombie should have hit the player, health={health}");
            assert_eq!(game.players.get(&uuid).unwrap().dead, false);
        }
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lightning_charges_creeper_converts_villager_and_charged_creeper_explodes() {
        let (server, dir) = test_game("lightning_mobs");
        let (tx, _rx) = tokio::sync::mpsc::channel(256);
        let uuid = crate::auth::offline_uuid("Storm");
        let mut game = server.game.lock().unwrap();
        game.add_player(
            &server,
            crate::game::NewPlayer {
                uuid,
                name: "Storm".into(),
                tx,
                cancel: crate::game::CancelToken::new(),
                settings: mcs_protocol::packet::ClientSettings::default(),
            },
        )
        .unwrap();
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.game_mode = GameMode::Survival.as_i32();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
            p.health = 20.0;
        }
        game.world.ensure_chunk(DimensionKind::Overworld, ChunkPos::new(0, 0));
        let creeper = game.spawn_mob(MobKind::Creeper, DimensionKind::Overworld, 2.5, -60.0, 0.5);
        let villager = game.spawn_mob(MobKind::Villager, DimensionKind::Overworld, 3.2, -60.0, 0.5);
        // Strike between them: both are inside the 3.5-block lightning radius.
        crate::ticking::strike_lightning_at(&mut game, DimensionKind::Overworld, 2.8, -60.0, 0.5);
        assert!(
            game.mobs.get(&creeper).is_some_and(|c| c.charged),
            "creeper should become charged"
        );
        assert!(!game.mobs.contains_key(&villager), "villager should be converted");
        let witch = game
            .mobs
            .values()
            .find(|m| m.kind == MobKind::Witch)
            .expect("a witch should replace the villager");
        assert!((witch.x - 3.2).abs() < 1e-6 && (witch.z - 0.5).abs() < 1e-6);

        // Charged creeper explodes after its fuse: bigger damage and block crater.
        game.mobs.get_mut(&creeper).unwrap().fuse = 1;
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.health = 20.0;
            p.last_damage = None;
        }
        game.tick_mobs();
        assert!(!game.mobs.contains_key(&creeper), "creeper should explode and vanish");
        let health = game.players.get(&uuid).unwrap().health;
        assert!(health < 12.0, "charged explosion should hurt the nearby player, health={health}");
        assert_eq!(
            game.world.get_block(DimensionKind::Overworld, 2, -61, 0),
            0,
            "charged explosion should blast away soft ground blocks"
        );
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skeletons_hold_bows_and_ignore_creative_players() {
        let (server, dir) = test_game("skeleton");
        let (tx, mut rx) = tokio::sync::mpsc::channel(512);
        let uuid = crate::auth::offline_uuid("Creative");
        {
            let mut game = server.game.lock().unwrap();
            game.add_player(
                &server,
                crate::game::NewPlayer {
                    uuid,
                    name: "Creative".into(),
                    tx,
                    cancel: crate::game::CancelToken::new(),
                    settings: mcs_protocol::packet::ClientSettings::default(),
                },
            )
            .unwrap();
            let p = game.players.get_mut(&uuid).unwrap();
            p.game_mode = GameMode::Creative.as_i32();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
            game.world.ensure_chunk(DimensionKind::Overworld, ChunkPos::new(0, 0));
        }
        while rx.try_recv().is_ok() {}
        // A skeleton spawned near the creative player gets a bow in its main hand when tracked.
        let skeleton = {
            let mut game = server.game.lock().unwrap();
            game.spawn_mob(MobKind::Skeleton, DimensionKind::Overworld, 4.5, -60.0, 0.5)
        };
        server.tick();
        let mut saw_equipment = false;
        while let Ok(packet) = rx.try_recv() {
            if packet.id == mcs_protocol::packet::play::cb::ENTITY_EQUIPMENT {
                let mut r = packet.reader();
                assert_eq!(r.read_varint().unwrap(), skeleton);
                assert_eq!(r.read_u8().unwrap(), 0, "main hand slot");
                assert_eq!(r.read_varint().unwrap(), 1, "one bow");
                assert_eq!(
                    r.read_varint().unwrap(),
                    data::item_id("bow").unwrap(),
                    "skeleton holds a bow"
                );
                saw_equipment = true;
            }
        }
        assert!(saw_equipment, "tracking a skeleton must send entity_equipment");
        assert_eq!(MobKind::Skeleton.main_hand_item(), Some("bow"));
        // Creative players are not targets: no arrows, no damage, the skeleton keeps wandering.
        {
            let mut game = server.game.lock().unwrap();
            for _ in 0..80 {
                game.tick_mobs();
            }
            assert!(game.projectiles.is_empty(), "skeleton must not shoot at creative players");
            assert_eq!(game.players.get(&uuid).unwrap().health, 20.0);
        }
        // In survival the same skeleton shoots (put it back in bow range first: it has
        // been wandering while the creative player was ignored).
        {
            let mut game = server.game.lock().unwrap();
            game.players.get_mut(&uuid).unwrap().game_mode = GameMode::Survival.as_i32();
            if let Some(mob) = game.mobs.get_mut(&skeleton) {
                mob.x = 10.5;
                mob.y = -60.0;
                mob.z = 0.5;
                mob.path.clear();
                mob.path_index = 0;
                mob.path_goal = None;
            }
            for _ in 0..10 {
                game.tick_mobs();
                if !game.projectiles.is_empty() {
                    break;
                }
            }
            assert!(
                !game.projectiles.is_empty(),
                "skeleton should shoot at a survival player"
            );
        }
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn slime_spawn_requires_slime_chunk_or_swamp() {
        // Deterministic 10% slime chunks: find one matching and one non-matching chunk.
        let slime_chunk = (0..100)
            .map(|cx| (cx, 0))
            .find(|(cx, cz)| is_slime_chunk(424_242, *cx, *cz))
            .expect("some chunk must be a slime chunk");
        let plain_chunk = (0..100)
            .map(|cx| (cx, 0))
            .find(|(cx, cz)| !is_slime_chunk(424_242, *cx, *cz))
            .expect("some chunk must not be a slime chunk");
        let (server, dir) = test_game("slime_spawn");
        let game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let seed = 424_242;
        let sx = slime_chunk.0 * 16 + 3;
        let px = plain_chunk.0 * 16 + 3;
        assert!(slime_can_spawn(&game.world, seed, ow, sx, 10, 3), "slime chunk below y=40");
        assert!(!slime_can_spawn(&game.world, seed, ow, px, 10, 3), "non-slime chunk");
        assert!(!slime_can_spawn(&game.world, seed, ow, sx, 45, 3), "too high outside swamps");
        assert!(!slime_can_spawn(&game.world, seed, ow, sx, 65, 3), "plains surface");
        assert!(!slime_can_spawn(&game.world, seed, DimensionKind::Nether, sx, 10, 3));
        drop(game);
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn chasing_mobs_push_apart_instead_of_overlapping() {
        let (server, dir) = test_game("separate");
        let (tx, _rx) = tokio::sync::mpsc::channel(256);
        let uuid = crate::auth::offline_uuid("Crowd");
        let mut game = server.game.lock().unwrap();
        game.add_player(
            &server,
            crate::game::NewPlayer {
                uuid,
                name: "Crowd".into(),
                tx,
                cancel: crate::game::CancelToken::new(),
                settings: mcs_protocol::packet::ClientSettings::default(),
            },
        )
        .unwrap();
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.game_mode = GameMode::Survival.as_i32();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
            p.health = 20.0;
        }
        game.world.ensure_chunk(DimensionKind::Overworld, ChunkPos::new(0, 0));
        let a = game.spawn_mob(MobKind::Zombie, DimensionKind::Overworld, 2.0, -60.0, 0.5);
        let b = game.spawn_mob(MobKind::Zombie, DimensionKind::Overworld, 2.1, -60.0, 0.5);
        for _ in 0..10 {
            game.tick_mobs();
        }
        let (ax, az) = (game.mobs[&a].x, game.mobs[&a].z);
        let (bx, bz) = (game.mobs[&b].x, game.mobs[&b].z);
        let distance = ((ax - bx).powi(2) + (az - bz).powi(2)).sqrt();
        assert!(
            distance > 0.6,
            "mobs chasing the player must not stack on each other, distance={distance}"
        );
        drop(game);
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mobs_need_line_of_sight_and_skeletons_never_melee() {
        let (server, dir) = test_game("los");
        let (tx, _rx) = tokio::sync::mpsc::channel(256);
        let uuid = crate::auth::offline_uuid("Hidden");
        let mut game = server.game.lock().unwrap();
        game.add_player(
            &server,
            crate::game::NewPlayer {
                uuid,
                name: "Hidden".into(),
                tx,
                cancel: crate::game::CancelToken::new(),
                settings: mcs_protocol::packet::ClientSettings::default(),
            },
        )
        .unwrap();
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.game_mode = GameMode::Survival.as_i32();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
            p.health = 20.0;
        }
        let ow = DimensionKind::Overworld;
        game.world.ensure_chunk(ow, ChunkPos::new(0, 0));
        // A two-block-high wall at x=1 between the player and mobs 1.1 blocks away.
        let stone = data::default_state("stone").unwrap();
        for y in [-60, -59] {
            for z in [-1, 0, 1] {
                game.set_block_and_broadcast(ow, mcs_protocol::BlockPos::new(1, y, z), stone, None);
            }
        }
        assert!(
            !has_line_of_sight(&mut game.world, ow, (1.6, -58.5, 0.5), (0.5, -58.5, 0.5)),
            "a solid wall must block sight"
        );
        assert!(has_line_of_sight(&mut game.world, ow, (1.6, -58.5, 2.5), (1.6, -58.5, 5.5)));
        // Melee, creeper fuse and witch hex all require sight: no damage through the wall.
        let zombie = game.spawn_mob(MobKind::Zombie, ow, 1.6, -60.0, 0.5);
        game.spawn_mob(MobKind::Creeper, ow, 1.6, -60.0, 0.5);
        game.spawn_mob(MobKind::Witch, ow, 1.6, -60.0, 0.5);
        game.tick_mobs();
        assert_eq!(
            game.players.get(&uuid).unwrap().health,
            20.0,
            "mobs must not attack through walls"
        );
        assert!(game.mobs.contains_key(&zombie));
        game.mobs.clear();
        // Remove the wall and place a skeleton right next to the player: it backs away
        // instead of performing a melee hit (skeletons are ranged-only).
        for y in [-60, -59] {
            for z in [-1, 0, 1] {
                game.set_block_and_broadcast(ow, mcs_protocol::BlockPos::new(1, y, z), 0, None);
            }
        }
        let skeleton = game.spawn_mob(MobKind::Skeleton, ow, 1.6, -60.0, 0.5);
        for _ in 0..5 {
            game.tick_mobs();
        }
        assert_eq!(
            game.players.get(&uuid).unwrap().health,
            20.0,
            "a skeleton at melee range must retreat, not hit"
        );
        assert!(
            game.mobs[&skeleton].x > 1.8,
            "the skeleton should back away from the player"
        );
        drop(game);
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dead_players_do_not_despawn_nearby_mobs() {
        let (server, dir) = test_game("dead_despawn");
        let (tx, _rx) = tokio::sync::mpsc::channel(256);
        let uuid = crate::auth::offline_uuid("Ghost");
        let mut game = server.game.lock().unwrap();
        game.add_player(
            &server,
            crate::game::NewPlayer {
                uuid,
                name: "Ghost".into(),
                tx,
                cancel: crate::game::CancelToken::new(),
                settings: mcs_protocol::packet::ClientSettings::default(),
            },
        )
        .unwrap();
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.game_mode = GameMode::Survival.as_i32();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
        }
        let cow = game.spawn_mob(MobKind::Cow, DimensionKind::Overworld, 8.5, -60.0, 0.5);
        game.tick_mobs();
        assert!(game.mobs.contains_key(&cow));
        assert!(game.kill_player(&uuid));
        game.tick_mobs();
        assert!(
            game.mobs.contains_key(&cow),
            "mobs must stay simulated while the player is on the death screen"
        );
        game.handle_respawn(&uuid);
        game.tick_mobs();
        assert!(game.mobs.contains_key(&cow));
        drop(game);
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn damaging_a_mob_reduces_health_and_kills_it() {
        let (server, dir) = test_game("damage");
        let mut game = server.game.lock().unwrap();
        let id = game.spawn_mob(MobKind::Pig, DimensionKind::Overworld, 0.5, -60.0, 0.5);
        assert!(game.damage_mob(id, 4.0, "Tester"));
        assert_eq!(game.mobs.get(&id).unwrap().health, 6.0);
        assert!(game.damage_mob(id, 10.0, "Tester"));
        assert!(!game.mobs.contains_key(&id));
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fast_falling_mobs_do_not_clip_into_the_ground() {
        let (server, dir) = test_game("fast_fall");
        let (tx, _rx) = tokio::sync::mpsc::channel(64);
        let uuid = crate::auth::offline_uuid("Watcher");
        let mut game = server.game.lock().unwrap();
        game.add_player(
            &server,
            crate::game::NewPlayer {
                uuid,
                name: "Watcher".into(),
                tx,
                cancel: crate::game::CancelToken::new(),
                settings: mcs_protocol::packet::ClientSettings::default(),
            },
        )
        .unwrap();
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
        }
        // Dropping from y=-49 reaches the terminal fall speed (-2/tick) and would overshoot
        // the surface at y=-60 by more than a block in a single tick.
        let id = game.spawn_mob(MobKind::Cow, DimensionKind::Overworld, 8.5, -49.0, 8.5);
        game.mobs.get_mut(&id).unwrap().on_ground = false;
        for _ in 0..60 {
            game.tick_mobs();
        }
        let mob = game.mobs.get(&id).unwrap();
        assert_eq!(mob.y, -60.0, "mob must land on top of the surface, not inside it");
        assert!(mob.on_ground);
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn spawn_eggs_spawn_mobs_and_consume_the_item() {
        use mcs_protocol::packet::play::sb::{ItemStack, UseItemOn};
        let (server, dir) = test_game("spawn_egg");
        let (tx, _rx) = tokio::sync::mpsc::channel(256);
        let uuid = crate::auth::offline_uuid("Breeder");
        let mut game = server.game.lock().unwrap();
        game.add_player(
            &server,
            crate::game::NewPlayer {
                uuid,
                name: "Breeder".into(),
                tx,
                cancel: crate::game::CancelToken::new(),
                settings: mcs_protocol::packet::ClientSettings::default(),
            },
        )
        .unwrap();
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.game_mode = GameMode::Survival.as_i32();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
            p.held_slot = 0;
            p.inventory[36] = ItemStack::new(data::item_id("zombie_spawn_egg").unwrap(), 2);
        }
        game.world
            .ensure_chunk(DimensionKind::Overworld, mcs_world::ChunkPos::from_block(0, 0));
        let place = |x, z| UseItemOn {
            hand: 0,
            location: mcs_protocol::BlockPos::new(x, -61, z),
            direction: 1,
            cursor_x: 0.5,
            cursor_y: 1.0,
            cursor_z: 0.5,
            inside_block: false,
            world_border_hit: false,
            sequence: 0,
        };
        game.handle_use_item_on(&uuid, &place(2, 2));
        let spawned: Vec<&Mob> = game.mobs.values().filter(|m| m.kind == MobKind::Zombie).collect();
        assert_eq!(spawned.len(), 1, "zombie spawn egg must spawn a zombie");
        assert_eq!(spawned[0].x, 2.5);
        assert_eq!(spawned[0].y, -60.0);
        assert_eq!(spawned[0].z, 2.5);
        assert_eq!(
            game.players.get(&uuid).unwrap().inventory[36].count,
            1,
            "survival spawn egg use consumes one item"
        );
        // Creative mode keeps the egg.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.game_mode = GameMode::Creative.as_i32();
            p.inventory[36] = ItemStack::new(data::item_id("cow_spawn_egg").unwrap(), 1);
        }
        game.handle_use_item_on(&uuid, &place(4, 2));
        assert!(game.mobs.values().any(|m| m.kind == MobKind::Cow));
        assert_eq!(game.players.get(&uuid).unwrap().inventory[36].count, 1);
        // Unsupported spawn eggs are left untouched.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.game_mode = GameMode::Survival.as_i32();
            p.inventory[36] = ItemStack::new(data::item_id("axolotl_spawn_egg").unwrap(), 1);
        }
        let before = game.mobs.len();
        game.handle_use_item_on(&uuid, &place(6, 2));
        assert_eq!(game.mobs.len(), before);
        assert_eq!(game.players.get(&uuid).unwrap().inventory[36].count, 1);
        // Using the egg while not targeting a block spawns the mob where the player aims.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.yaw = 0.0;
            p.pitch = 0.0;
            p.inventory[36] = ItemStack::new(data::item_id("pig_spawn_egg").unwrap(), 1);
        }
        assert!(game.handle_spawn_egg_use(&uuid));
        let pig = game.mobs.values().find(|m| m.kind == MobKind::Pig).cloned().unwrap();
        assert!(pig.z > 2.0, "air use spawns ahead of the player");
        for _ in 0..40 {
            game.tick_mobs();
        }
        let pig = game.mobs.values().find(|m| m.kind == MobKind::Pig).unwrap();
        assert_eq!(pig.y, -60.0, "mob spawned in mid-air lands on the ground");
        assert!(game.players.get(&uuid).unwrap().inventory[36].is_empty());
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn add_survival_runner(server: &crate::game::Server, game: &mut Game, uuid: Uuid) {
        let (tx, _rx) = tokio::sync::mpsc::channel(256);
        game.add_player(
            server,
            crate::game::NewPlayer {
                uuid,
                name: "Runner".into(),
                tx,
                cancel: crate::game::CancelToken::new(),
                settings: mcs_protocol::packet::ClientSettings::default(),
            },
        )
        .unwrap();
        let p = game.players.get_mut(&uuid).unwrap();
        p.game_mode = GameMode::Survival.as_i32();
        p.x = 0.5;
        p.y = -60.0;
        p.z = 0.5;
        p.health = 20.0;
    }

    #[test]
    fn zombies_pathfind_around_walls_and_jump_up_ledges() {
        let ow = DimensionKind::Overworld;
        let stone = data::default_state("stone").unwrap();
        // Part 1: a two-high wall between zombie and player: the zombie detours around it.
        let (server, dir) = test_game("path_wall");
        let uuid = crate::auth::offline_uuid("Runner");
        {
            let mut game = server.game.lock().unwrap();
            add_survival_runner(&server, &mut game, uuid);
            for cx in [-1, 0] {
                for cz in [-1, 0] {
                    game.world.ensure_chunk(ow, ChunkPos::new(cx, cz));
                }
            }
            for y in [-60, -59] {
                for z in -3..=3 {
                    game.set_block_and_broadcast(ow, mcs_protocol::BlockPos::new(2, y, z), stone, None);
                }
            }
            // A one-block peephole with a lintel: the mob can see the player but cannot
            // walk or jump through, so it has to path around the wall.
            game.set_block_and_broadcast(ow, mcs_protocol::BlockPos::new(2, -59, 0), 0, None);
            game.set_block_and_broadcast(ow, mcs_protocol::BlockPos::new(2, -58, 0), stone, None);
            let zombie = game.spawn_mob(MobKind::Zombie, ow, 3.5, -60.0, 0.5);
            let mut max_deviation = 0.0f64;
            let mut reached = false;
            for _ in 0..300 {
                game.tick_mobs();
                if let Some(mob) = game.mobs.get(&zombie) {
                    max_deviation = max_deviation.max((mob.z - 0.5).abs());
                }
                if game.players.get(&uuid).unwrap().health < 20.0 {
                    reached = true;
                    break;
                }
            }
            assert!(reached, "zombie must path around the wall and reach the player");
            assert!(
                max_deviation > 2.5,
                "zombie should detour around the wall, max deviation={max_deviation}"
            );
        }
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);

        // Part 2: a one-block-high ridge: the zombie jumps up onto it and keeps going.
        let (server, dir) = test_game("path_ridge");
        let uuid = crate::auth::offline_uuid("Runner");
        {
            let mut game = server.game.lock().unwrap();
            add_survival_runner(&server, &mut game, uuid);
            game.world.ensure_chunk(ow, ChunkPos::new(0, 0));
            for z in -2..=2 {
                game.set_block_and_broadcast(ow, mcs_protocol::BlockPos::new(2, -60, z), stone, None);
            }
            let zombie = game.spawn_mob(MobKind::Zombie, ow, 3.5, -60.0, 0.5);
            let mut max_y = -60.0f64;
            let mut reached = false;
            for _ in 0..250 {
                game.tick_mobs();
                if let Some(mob) = game.mobs.get(&zombie) {
                    max_y = max_y.max(mob.y);
                }
                if game.players.get(&uuid).unwrap().health < 20.0 {
                    reached = true;
                    break;
                }
            }
            assert!(
                max_y >= -59.0 - 1e-6,
                "zombie must jump onto the ridge, max_y={max_y}"
            );
            assert!(reached, "zombie must reach the player past the ridge");
        }
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mobs_turn_gradually_and_head_leads_body() {
        let (server, dir) = test_game("turn");
        let (tx, _rx) = tokio::sync::mpsc::channel(256);
        let uuid = crate::auth::offline_uuid("Watcher");
        let mut game = server.game.lock().unwrap();
        game.add_player(
            &server,
            crate::game::NewPlayer {
                uuid,
                name: "Watcher".into(),
                tx,
                cancel: crate::game::CancelToken::new(),
                settings: mcs_protocol::packet::ClientSettings::default(),
            },
        )
        .unwrap();
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.game_mode = GameMode::Survival.as_i32();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
            p.health = 20.0;
        }
        game.world.ensure_chunk(DimensionKind::Overworld, ChunkPos::new(0, 0));
        let zombie = game.spawn_mob(MobKind::Zombie, DimensionKind::Overworld, 4.5, -60.0, 0.5);
        {
            let mob = game.mobs.get_mut(&zombie).unwrap();
            mob.yaw = 0.0;
            mob.head_yaw = 0.0;
        }
        // The player is due west, so the target yaw is 90 degrees.
        game.tick_mobs();
        let mob = game.mobs.get(&zombie).unwrap().clone();
        assert!(
            mob.head_yaw > 10.0 && mob.head_yaw < 45.0,
            "head yaw must turn gradually toward the target, head_yaw={}",
            mob.head_yaw
        );
        assert!(
            mob.yaw > 0.0 && mob.yaw < 40.0,
            "body yaw must not snap to the target in one tick, yaw={}",
            mob.yaw
        );
        assert!(
            mob.head_yaw > mob.yaw,
            "head leads the body, head_yaw={} yaw={}",
            mob.head_yaw,
            mob.yaw
        );
        for _ in 0..30 {
            game.tick_mobs();
        }
        let mob = game.mobs.get(&zombie).unwrap();
        assert!(
            (mob.yaw - 90.0).abs() < 2.0,
            "body yaw should converge toward the target, yaw={}",
            mob.yaw
        );
        drop(game);
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pathfinding_steps_up_drops_only_when_allowed_and_avoids_ledges() {
        let (server, dir) = test_game("path_rules");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        for cx in -1..=1 {
            for cz in -1..=1 {
                game.world.ensure_chunk(ow, ChunkPos::new(cx, cz));
            }
        }
        let stone = data::default_state("stone").unwrap();
        // A one-block ridge at x=2: the path climbs over it (y=-59) when drops are off.
        for z in -1..=1 {
            game.set_block_and_broadcast(ow, mcs_protocol::BlockPos::new(2, -60, z), stone, None);
        }
        let path = find_path(&mut game.world, ow, (3.5, -60.0, 0.5), (0.5, -60.0, 0.5), 2, 1, 12)
            .expect("must find a path over the ridge");
        assert!(
            path.iter().any(|node| node.y == -59),
            "path should include a stepped-up node on top of the ridge"
        );
        // A one-block-deep, 5-wide trench spanning the whole search area: without drops
        // there is no route; with drops allowed the path descends into the trench.
        for x in 1..=5 {
            for z in -16..=16 {
                game.set_block_and_broadcast(ow, mcs_protocol::BlockPos::new(x, -61, z), 0, None);
            }
        }
        let no_drop = find_path(&mut game.world, ow, (0.5, -60.0, 0.5), (6.5, -60.0, 0.5), 2, 0, 12);
        assert!(
            no_drop.is_none(),
            "a mob that refuses to drop must not path across a trench"
        );
        let with_drop =
            find_path(&mut game.world, ow, (0.5, -60.0, 0.5), (6.5, -60.0, 0.5), 2, 3, 12)
                .expect("drops allowed: path crosses the trench");
        assert!(
            with_drop.iter().any(|node| node.y == -61),
            "path should drop to the trench floor"
        );
        assert!(
            with_drop
                .last()
                .is_some_and(|node| node.x == 6 && node.y == -60),
            "path ends on the far side at ground level"
        );
        drop(game);
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

}
