//! Server-side mobs: spawning, gravity, simple chase/wander AI, melee attacks, damage
//! handling and movement broadcasts.
//!
//! The AI is deliberately small but complete: hostile mobs (zombie, skeleton) chase the
//! nearest player within 16 blocks and hit them in melee, passive mobs (cow, pig, sheep,
//! chicken) wander around, everything falls with gravity and despawns when no player is
//! within 64 blocks.

use mcs_data as data;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::encode;
use mcs_protocol::{BlockPos, RawPacket};
use mcs_world::{ChunkPos, DimensionKind, World};
use uuid::Uuid;

use crate::fluids::{fluid_kind_at, FluidKind};
use crate::game::{alloc_entity_id, DamageKind, Game};

/// The mob types this server simulates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MobKind {
    Zombie,
    Skeleton,
    Creeper,
    Cow,
    Pig,
    Sheep,
    Chicken,
    Villager,
    Witch,
}

impl MobKind {
    pub fn name(self) -> &'static str {
        match self {
            MobKind::Zombie => "zombie",
            MobKind::Skeleton => "skeleton",
            MobKind::Creeper => "creeper",
            MobKind::Cow => "cow",
            MobKind::Pig => "pig",
            MobKind::Sheep => "sheep",
            MobKind::Chicken => "chicken",
            MobKind::Villager => "villager",
            MobKind::Witch => "witch",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            MobKind::Zombie => "Zombie",
            MobKind::Skeleton => "Skeleton",
            MobKind::Creeper => "Creeper",
            MobKind::Cow => "Cow",
            MobKind::Pig => "Pig",
            MobKind::Sheep => "Sheep",
            MobKind::Chicken => "Chicken",
            MobKind::Villager => "Villager",
            MobKind::Witch => "Witch",
        }
    }

    pub fn entity_type(self) -> i32 {
        data::entity_type_id(self.name()).unwrap_or(0)
    }

    pub fn max_health(self) -> f32 {
        match self {
            MobKind::Zombie | MobKind::Skeleton | MobKind::Creeper | MobKind::Villager => 20.0,
            MobKind::Witch => 26.0,
            MobKind::Cow | MobKind::Pig | MobKind::Sheep => 10.0,
            MobKind::Chicken => 4.0,
        }
    }

    pub fn hostile(self) -> bool {
        matches!(
            self,
            MobKind::Zombie | MobKind::Skeleton | MobKind::Creeper | MobKind::Witch
        )
    }

    /// Blocks moved per tick.
    pub fn speed(self) -> f64 {
        match self {
            MobKind::Zombie | MobKind::Skeleton => 0.12,
            MobKind::Creeper => 0.11,
            MobKind::Witch => 0.10,
            _ => 0.05,
        }
    }

    /// Base melee/ranged damage on normal difficulty.
    pub fn damage(self) -> f32 {
        match self {
            MobKind::Zombie => 3.0,
            MobKind::Skeleton => 2.0,
            MobKind::Witch => 4.0,
            _ => 0.0,
        }
    }

    fn hurt_sound(self) -> Option<i32> {
        let name = match self {
            MobKind::Zombie => "entity.zombie.hurt",
            MobKind::Skeleton => "entity.skeleton.hurt",
            MobKind::Creeper => "entity.creeper.hurt",
            MobKind::Cow => "entity.cow.hurt",
            MobKind::Pig => "entity.pig.hurt",
            MobKind::Sheep => "entity.sheep.hurt",
            MobKind::Chicken => "entity.chicken.hurt",
            MobKind::Villager => "entity.villager.hurt",
            MobKind::Witch => "entity.witch.hurt",
        };
        data::sound_id(name)
    }

    fn death_sound(self) -> Option<i32> {
        let name = match self {
            MobKind::Zombie => "entity.zombie.death",
            MobKind::Skeleton => "entity.skeleton.death",
            MobKind::Creeper => "entity.creeper.death",
            MobKind::Cow => "entity.cow.death",
            MobKind::Pig => "entity.pig.death",
            MobKind::Sheep => "entity.sheep.death",
            MobKind::Chicken => "entity.chicken.death",
            MobKind::Villager => "entity.villager.death",
            MobKind::Witch => "entity.witch.death",
        };
        data::sound_id(name)
    }
}

/// Loot table `(item name, min count, max count)` dropped when a mob dies.
fn mob_drops(kind: MobKind) -> &'static [(&'static str, i32, i32)] {
    match kind {
        MobKind::Zombie => &[("rotten_flesh", 0, 2)],
        MobKind::Skeleton => &[("bone", 0, 2), ("arrow", 0, 2)],
        MobKind::Creeper => &[("gunpowder", 0, 2)],
        MobKind::Witch => &[("glowstone_dust", 0, 2)],
        MobKind::Cow => &[("leather", 0, 2), ("beef", 1, 3)],
        MobKind::Pig => &[("porkchop", 1, 3)],
        MobKind::Sheep => &[("mutton", 1, 2), ("white_wool", 1, 1)],
        MobKind::Chicken => &[("feather", 0, 2), ("chicken", 1, 1)],
        MobKind::Villager => &[],
    }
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
    pub yaw: f32,
    pub pitch: f32,
    pub vy: f64,
    pub on_ground: bool,
    pub health: f32,
    /// Charged creepers (struck by lightning) explode with double power and radius.
    pub charged: bool,
    /// Creeper fuse countdown in ticks (0 = not fusing).
    pub fuse: u32,
    wander_yaw: f32,
    wander_ticks: u32,
    attack_cooldown: u32,
    last_sent_x: f64,
    last_sent_y: f64,
    last_sent_z: f64,
    last_sent_yaw: f32,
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
    pub pitch: f32,
    pub health: f32,
}

fn is_solid_block(world: &mut World, dim: DimensionKind, x: i32, y: i32, z: i32) -> bool {
    let state = world.get_block(dim, x, y, z);
    data::is_solid(state)
}

/// Tries to move a mob horizontally, stepping up one block when blocked.
fn try_move(world: &mut World, mob: &mut Mob, nx: f64, nz: f64) -> bool {
    let bx = nx.floor() as i32;
    let bz = nz.floor() as i32;
    let by = mob.y.floor() as i32;
    let feet = world.get_block(mob.dim, bx, by, bz);
    let head = world.get_block(mob.dim, bx, by + 1, bz);
    if !data::is_solid(feet) && !data::is_solid(head) {
        mob.x = nx;
        mob.z = nz;
        return true;
    }
    if mob.on_ground && data::is_solid(feet) {
        let above1 = world.get_block(mob.dim, bx, by + 1, bz);
        let above2 = world.get_block(mob.dim, bx, by + 2, bz);
        if !data::is_solid(above1) && !data::is_solid(above2) {
            mob.y = f64::from(by + 1);
            mob.x = nx;
            mob.z = nz;
            return true;
        }
    }
    false
}

fn wander(world: &mut World, mob: &mut Mob) {
    if mob.wander_ticks == 0 {
        if rand::random::<f32>() < 0.02 {
            mob.wander_yaw = rand::random::<f32>() * 360.0;
            mob.wander_ticks = 20 + rand::random::<u32>() % 40;
        }
        return;
    }
    mob.wander_ticks -= 1;
    mob.yaw = mob.wander_yaw;
    let rad = f64::from(mob.yaw).to_radians();
    let (sin, cos) = rad.sin_cos();
    let step = mob.kind.speed() * 0.6;
    let nx = mob.x - sin * step;
    let nz = mob.z + cos * step;
    if !try_move(world, mob, nx, nz) {
        mob.wander_ticks = 0;
    }
}

impl Game {
    /// Spawns a mob and returns its entity id. Visibility is handled by entity tracking.
    pub fn spawn_mob(&mut self, kind: MobKind, dim: DimensionKind, x: f64, y: f64, z: f64) -> i32 {
        let id = alloc_entity_id();
        let yaw = rand::random::<f32>() * 360.0;
        let mob = Mob {
            id,
            uuid: Uuid::from_u128((u128::from(id as u32) << 64) | 0x4d43_5352_4d4f_4200),
            kind,
            dim,
            x,
            y,
            z,
            yaw,
            pitch: 0.0,
            vy: 0.0,
            on_ground: true,
            health: kind.max_health(),
            charged: false,
            fuse: 0,
            wander_yaw: yaw,
            wander_ticks: 0,
            attack_cooldown: 0,
            last_sent_x: x,
            last_sent_y: y,
            last_sent_z: z,
            last_sent_yaw: yaw,
        };
        self.mobs.insert(id, mob);
        id
    }

    /// Spawns mobs near players when the per-dimension cap allows it (called periodically).
    pub fn try_spawn_mobs(&mut self) {
        const MAX_PER_DIM: usize = 12;
        const MAX_TOTAL: usize = 32;
        if self.mobs.len() >= MAX_TOTAL {
            return;
        }
        let difficulty = self.difficulty;
        let players: Vec<(DimensionKind, f64, f64, f64)> = self
            .players
            .values()
            .filter(|p| !p.dead)
            .map(|p| (p.dim, p.x, p.y, p.z))
            .collect();
        for (dim, px, py, pz) in players {
            if self.mobs.len() >= MAX_TOTAL {
                break;
            }
            let in_dim = self.mobs.values().filter(|m| m.dim == dim).count();
            if in_dim >= MAX_PER_DIM || rand::random::<f32>() > 0.5 {
                continue;
            }
            let kind = if difficulty > 0 && rand::random::<f32>() < 0.45 {
                match rand::random::<u8>() % 3 {
                    0 => MobKind::Zombie,
                    1 => MobKind::Skeleton,
                    _ => MobKind::Creeper,
                }
            } else {
                match rand::random::<u8>() % 4 {
                    0 => MobKind::Cow,
                    1 => MobKind::Pig,
                    2 => MobKind::Sheep,
                    _ => MobKind::Chicken,
                }
            };
            let angle = f64::from(rand::random::<f32>() * std::f32::consts::TAU);
            let dist = 8.0 + f64::from(rand::random::<f32>()) * 12.0;
            let x = px + angle.cos() * dist;
            let z = pz + angle.sin() * dist;
            let cp = ChunkPos::from_block(x.floor() as i32, z.floor() as i32);
            if self.world.loaded_chunk(dim, cp).is_none() {
                continue;
            }
            let info = self.world.info(dim).clone();
            let bx = x.floor() as i32;
            let bz = z.floor() as i32;
            let start_y = (py.floor() as i32 + 8).min(info.max_y());
            let mut surface = None;
            for y in (info.min_y..=start_y).rev() {
                let block = self.world.get_block(dim, bx, y, bz);
                if data::is_solid(block) {
                    let above1 = self.world.get_block(dim, bx, y + 1, bz);
                    let above2 = self.world.get_block(dim, bx, y + 2, bz);
                    if !data::is_solid(above1) && !data::is_solid(above2) {
                        surface = Some(f64::from(y + 1));
                    }
                    break;
                }
            }
            if let Some(sy) = surface {
                self.spawn_mob(kind, dim, x, sy, z);
            }
        }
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
                pitch: m.pitch,
                health: m.health,
            })
            .collect()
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
                MobKind::Zombie | MobKind::Skeleton | MobKind::Creeper | MobKind::Witch => 5,
                MobKind::Cow | MobKind::Pig | MobKind::Sheep => 2,
                MobKind::Chicken => 1,
                MobKind::Villager => 0,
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
        let players: Vec<(Uuid, DimensionKind, f64, f64, f64)> = self
            .players
            .values()
            .filter(|p| !p.dead)
            .map(|p| (p.uuid, p.dim, p.x, p.y, p.z))
            .collect();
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
                let cx = mob.x.floor() as i32;
                let cz = mob.z.floor() as i32;
                let mut nearest: Option<(Uuid, f64, f64, f64, f64)> = None;
                let mut nearest_any = f64::MAX;
                for &(pu, pdim, px, py, pz) in &players {
                    if pdim != mob.dim {
                        continue;
                    }
                    let dx = px - mob.x;
                    let dy = py - mob.y;
                    let dz = pz - mob.z;
                    let d2 = dx * dx + dy * dy + dz * dz;
                    if d2 < nearest_any {
                        nearest_any = d2;
                    }
                    if d2 <= 16.0 * 16.0 {
                        let better = nearest.map_or(true, |(_, _, _, _, d)| d2 < d * d);
                        if better {
                            nearest = Some((pu, dx, dy, dz, d2.sqrt()));
                        }
                    }
                }
                if nearest_any > 64.0 * 64.0 {
                    despawn.push(mob.id);
                    continue;
                }
                // Only mobs close to a player are simulated; make sure their chunk exists.
                world.ensure_chunk(mob.dim, ChunkPos::from_block(cx, cz));
                if mob.attack_cooldown > 0 {
                    mob.attack_cooldown -= 1;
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
                            mob.vy = (mob.vy * 0.6 - 0.03).clamp(-0.18, 0.12);
                        }
                        _ => {}
                    }
                } else {
                    if mob.on_ground {
                        let below = (mob.y - 0.001).floor() as i32;
                        if !is_solid_block(world, mob.dim, cx, below, cz) {
                            mob.on_ground = false;
                        }
                    }
                    if !mob.on_ground {
                        mob.vy = (mob.vy - 0.08).max(-2.0);
                    }
                }
                if !mob.on_ground {
                    let new_y = mob.y + mob.vy;
                    if mob.vy < 0.0 {
                        let check_y = (new_y - 0.001).floor() as i32;
                        if is_solid_block(world, mob.dim, cx, check_y, cz) {
                            mob.y = f64::from(check_y + 1);
                            mob.vy = 0.0;
                            if bubble.is_none() && liquid.is_none() {
                                mob.on_ground = true;
                            }
                        } else {
                            mob.y = new_y;
                        }
                    } else if mob.vy > 0.0 {
                        let check_y = (new_y + 1.2).floor() as i32;
                        if is_solid_block(world, mob.dim, cx, check_y, cz) {
                            mob.vy = 0.0;
                        } else {
                            mob.y = new_y;
                        }
                    }
                }
                // AI: creepers fuse and explode, witches throw potions from range,
                // other hostiles chase and hit in melee, passives wander.
                if mob.kind == MobKind::Creeper {
                    if let Some((_pu, dx, dy, dz, dist)) = nearest {
                        if dist > 0.001 {
                            mob.yaw = (-dx).atan2(dz).to_degrees() as f32;
                        }
                        if mob.fuse == 0 {
                            if dist <= 3.0 && dy.abs() <= 3.0 && difficulty > 0 {
                                mob.fuse = 30;
                                sound_events.push((
                                    mob.dim,
                                    "entity.creeper.primed",
                                    mob.x,
                                    mob.y + 1.0,
                                    mob.z,
                                ));
                            } else if dist > 1.5 {
                                let step = mob.kind.speed();
                                let nx = mob.x + dx / dist * step;
                                let nz = mob.z + dz / dist * step;
                                let _ = try_move(world, mob, nx, nz);
                            }
                        } else if dist > 7.0 {
                            mob.fuse = 0;
                        } else {
                            mob.fuse -= 1;
                            if mob.fuse == 0 {
                                explosions.push((mob.id, mob.dim, mob.x, mob.y, mob.z, mob.charged));
                            }
                        }
                    } else {
                        mob.fuse = 0;
                        wander(world, mob);
                    }
                } else if mob.kind == MobKind::Witch {
                    if let Some((pu, dx, dy, dz, dist)) = nearest {
                        if dist > 0.001 {
                            mob.yaw = (-dx).atan2(dz).to_degrees() as f32;
                        }
                        if dist > 9.0 {
                            let step = mob.kind.speed();
                            let nx = mob.x + dx / dist * step;
                            let nz = mob.z + dz / dist * step;
                            let _ = try_move(world, mob, nx, nz);
                        }
                        if dist <= 10.0 && dy.abs() <= 4.0 && mob.attack_cooldown == 0 && difficulty > 0 {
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
                        wander(world, mob);
                    }
                } else if mob.kind == MobKind::Skeleton {
                    if let Some((pu, dx, dy, dz, dist)) = nearest {
                        if dist > 0.001 {
                            mob.yaw = (-dx).atan2(dz).to_degrees() as f32;
                        }
                        if dist <= 1.9 && dy.abs() <= 2.0 && mob.attack_cooldown == 0 && difficulty > 0 {
                            mob.attack_cooldown = 20;
                            let base = mob.kind.damage();
                            let scaled = match difficulty {
                                1 => (base - 1.0).max(1.0),
                                2 => base,
                                _ => base + 1.0,
                            };
                            damage_requests.push((pu, scaled, "Skeleton".to_string()));
                        } else if dist >= 3.0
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
                            let nx = mob.x + dx / dist * step;
                            let nz = mob.z + dz / dist * step;
                            let _ = try_move(world, mob, nx, nz);
                        } else if dist < 4.0 && dist > 0.001 {
                            let nx = mob.x - dx / dist * step;
                            let nz = mob.z - dz / dist * step;
                            let _ = try_move(world, mob, nx, nz);
                        }
                    } else {
                        wander(world, mob);
                    }
                } else if mob.kind.hostile() {
                    if let Some((pu, dx, dy, dz, dist)) = nearest {
                        if dist > 0.001 {
                            mob.yaw = (-dx).atan2(dz).to_degrees() as f32;
                        }
                        if dist > 1.2 {
                            let step = mob.kind.speed();
                            let nx = mob.x + dx / dist * step;
                            let nz = mob.z + dz / dist * step;
                            let _ = try_move(world, mob, nx, nz);
                        }
                        if dist <= 1.9 && dy.abs() <= 2.0 && mob.attack_cooldown == 0 && difficulty > 0 {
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
                        wander(world, mob);
                    }
                } else {
                    wander(world, mob);
                }
                // Broadcast movement when something changed since the last packet.
                let dx = mob.x - mob.last_sent_x;
                let dy = mob.y - mob.last_sent_y;
                let dz = mob.z - mob.last_sent_z;
                let yaw_changed = (mob.yaw - mob.last_sent_yaw).abs() > 0.5;
                if dx.abs() > 1e-4 || dy.abs() > 1e-4 || dz.abs() > 1e-4 || yaw_changed {
                    let yaw8 = (mob.yaw * 256.0 / 360.0).floor() as i8;
                    let packet = if (dx * 4096.0).abs() < 32767.0
                        && (dy * 4096.0).abs() < 32767.0
                        && (dz * 4096.0).abs() < 32767.0
                    {
                        encode(&cb::MoveEntityLook {
                            entity_id: mob.id,
                            dx: (dx * 4096.0).round() as i16,
                            dy: (dy * 4096.0).round() as i16,
                            dz: (dz * 4096.0).round() as i16,
                            yaw: yaw8,
                            pitch: 0,
                            on_ground: mob.on_ground,
                        })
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
                            pitch: mob.pitch,
                            flags: 0,
                            on_ground: mob.on_ground,
                        })
                    };
                    updates.push((mob.id, packet));
                    mob.last_sent_x = mob.x;
                    mob.last_sent_y = mob.y;
                    mob.last_sent_z = mob.z;
                    mob.last_sent_yaw = mob.yaw;
                }
            }
        }

        for id in despawn {
            self.remove_mob(id);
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
}
