//! Projectile entities and ranged item use: bows, crossbows, thrown items (snowballs, eggs,
//! ender pearls, splash/lingering potions) and skeleton arrows.

use mcs_data as data;
use mcs_protocol::packet::encode;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::play::sb::ItemStack;
use mcs_protocol::RawPacket;
use mcs_world::{ChunkPos, DimensionKind};
use uuid::Uuid;

use crate::game::{alloc_entity_id, DamageKind, Game, GameMode, INVENTORY_SLOTS};

const PROJECTILE_DESPAWN_TICKS: u32 = 1200;
const CROSSBOW_LOAD_TICKS: u64 = 25;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectileKind {
    Arrow,
    SpectralArrow,
    Snowball,
    Egg,
    EnderPearl,
    SplashPotion,
    LingeringPotion,
}

impl ProjectileKind {
    pub fn entity_name(self) -> &'static str {
        match self {
            ProjectileKind::Arrow => "arrow",
            ProjectileKind::SpectralArrow => "spectral_arrow",
            ProjectileKind::Snowball => "snowball",
            ProjectileKind::Egg => "egg",
            ProjectileKind::EnderPearl => "ender_pearl",
            ProjectileKind::SplashPotion => "splash_potion",
            ProjectileKind::LingeringPotion => "lingering_potion",
        }
    }

    pub fn is_arrow(self) -> bool {
        matches!(self, ProjectileKind::Arrow | ProjectileKind::SpectralArrow)
    }

    fn gravity(self) -> f64 {
        if self.is_arrow() {
            0.05
        } else {
            0.03
        }
    }

    fn drag(self) -> f64 {
        if self.is_arrow() {
            0.99
        } else {
            0.99
        }
    }
}

#[derive(Debug, Clone)]
pub struct Projectile {
    pub id: i32,
    pub uuid: Uuid,
    pub dim: DimensionKind,
    pub kind: ProjectileKind,
    pub owner: Option<Uuid>,
    pub owner_name: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    pub age: u32,
    pub stuck: bool,
    pub on_ground: bool,
    pub crit: bool,
    pub damage: f32,
    pub potion_effects: Vec<(i32, i32, i32)>,
    pub pickup_delay: u32,
    last_sent_x: f64,
    last_sent_y: f64,
    last_sent_z: f64,
}

/// Immutable view of a projectile used by entity tracking.
#[derive(Debug, Clone)]
pub struct ProjectileSnapshot {
    pub id: i32,
    pub uuid: Uuid,
    pub dim: DimensionKind,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub kind: ProjectileKind,
    pub crit: bool,
}

/// Parameters for spawning a projectile.
#[derive(Debug, Clone)]
pub struct ProjectileSpec {
    pub dim: DimensionKind,
    pub kind: ProjectileKind,
    pub owner: Option<Uuid>,
    pub owner_name: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    pub damage: f32,
    pub crit: bool,
    pub potion_effects: Vec<(i32, i32, i32)>,
    pub pickup_delay: u32,
}

enum HitTarget {
    Player(Uuid),
    Mob(i32),
}

/// Unit look vector from entity yaw/pitch (degrees, Minecraft convention).
pub fn look_vector(yaw: f32, pitch: f32) -> (f64, f64, f64) {
    let yaw_rad = f64::from(yaw).to_radians();
    let pitch_rad = f64::from(pitch).to_radians();
    let cos_pitch = pitch_rad.cos();
    (
        -yaw_rad.sin() * cos_pitch,
        -pitch_rad.sin(),
        yaw_rad.cos() * cos_pitch,
    )
}

impl Game {
    pub fn spawn_projectile(&mut self, spec: ProjectileSpec) -> i32 {
        let id = alloc_entity_id();
        let proj = Projectile {
            id,
            uuid: Uuid::from_u128((u128::from(id as u32) << 64) | 0x4d43_5352_5052_4f4a),
            dim: spec.dim,
            kind: spec.kind,
            owner: spec.owner,
            owner_name: spec.owner_name,
            x: spec.x,
            y: spec.y,
            z: spec.z,
            vx: spec.vx,
            vy: spec.vy,
            vz: spec.vz,
            age: 0,
            stuck: false,
            on_ground: false,
            crit: spec.crit,
            damage: spec.damage,
            potion_effects: spec.potion_effects,
            pickup_delay: spec.pickup_delay,
            last_sent_x: spec.x,
            last_sent_y: spec.y,
            last_sent_z: spec.z,
        };
        self.projectiles.insert(id, proj);
        id
    }

    pub fn projectile_snapshots(&self) -> Vec<ProjectileSnapshot> {
        self.projectiles
            .values()
            .map(|p| ProjectileSnapshot {
                id: p.id,
                uuid: p.uuid,
                dim: p.dim,
                x: p.x,
                y: p.y,
                z: p.z,
                kind: p.kind,
                crit: p.crit,
            })
            .collect()
    }

    /// Broadcasts a vanilla sound effect by registry name.
    pub(crate) fn play_world_sound(
        &self,
        name: &str,
        category: i32,
        x: f64,
        y: f64,
        z: f64,
        volume: f32,
        pitch: f32,
    ) {
        if let Some(sound) = data::sound_id(name) {
            self.broadcast_sound_at(sound, category, x, y, z, volume, pitch);
        }
    }

    /// Spawns an arrow shot by a mob (e.g. skeletons) toward a target position.
    pub fn spawn_mob_arrow(
        &mut self,
        dim: DimensionKind,
        from: (f64, f64, f64),
        target: (f64, f64, f64),
        speed: f64,
        damage: f32,
        shooter_name: &str,
    ) -> i32 {
        let (dx, dy, dz) = (target.0 - from.0, target.1 - from.1, target.2 - from.2);
        let dist = (dx * dx + dy * dy + dz * dz).sqrt().max(0.001);
        // Compensate for arrow drop over the flight time (simple ballistic lead).
        let flight = dist / speed.max(0.1);
        let aimed_y = dy + 0.5 * 0.05 * flight * flight;
        let len = (dx * dx + aimed_y * aimed_y + dz * dz).sqrt().max(0.001);
        let jitter = |v: f64| v + (rand::random::<f64>() - 0.5) * 0.04;
        let (nx, ny, nz) = (jitter(dx / len), jitter(aimed_y / len), jitter(dz / len));
        // Spawn just outside the shooter's body so the arrow cannot hit its own mob.
        let (ox, oy, oz) = (from.0 + nx * 0.9, from.1 + ny * 0.9, from.2 + nz * 0.9);
        self.spawn_projectile(ProjectileSpec {
            dim,
            kind: ProjectileKind::Arrow,
            owner: None,
            owner_name: shooter_name.to_string(),
            x: ox,
            y: oy,
            z: oz,
            vx: nx * speed,
            vy: ny * speed,
            vz: nz * speed,
            damage,
            crit: false,
            potion_effects: Vec::new(),
            pickup_delay: 10,
        })
    }

    /// Handles right-click item use for ranged weapons and throwables. Returns `true` when
    /// the item was handled (so drinking potions etc. should not run).
    pub(crate) fn handle_ranged_item_use(&mut self, uuid: &Uuid) -> bool {
        let Some((
            stack,
            dead,
            game_mode,
            yaw,
            pitch,
            x,
            y,
            z,
            dim,
            name,
            loaded,
        )) = self.players.get(uuid).map(|p| {
            let stack = p.held_item();
            let name = data::item_name(stack.item_id).unwrap_or("").to_string();
            (
                stack,
                p.dead,
                p.game_mode,
                p.yaw,
                p.pitch,
                p.x,
                p.y,
                p.z,
                p.dim,
                name,
                p.crossbow_loaded,
            )
        })
        else {
            return false;
        };
        if dead {
            return false;
        }
        let now = self.tick;
        match name.as_str() {
            "bow" => {
                if let Some(p) = self.players.get_mut(uuid) {
                    if p.bow_draw_start.is_none() {
                        p.bow_draw_start = Some(now);
                    }
                }
                true
            }
            "crossbow" => {
                if stack.is_empty() {
                    return false;
                }
                if loaded {
                    let owner_name = self
                        .players
                        .get(uuid)
                        .map(|p| p.name.clone())
                        .unwrap_or_default();
                    fire_crossbow(self, uuid, game_mode, dim, x, y, z, yaw, pitch, &owner_name);
                } else if let Some(p) = self.players.get_mut(uuid) {
                    if p.crossbow_load_start.is_none() {
                        p.crossbow_load_start = Some(now);
                        self.play_world_sound(
                            "item.crossbow.loading_start",
                            7,
                            x,
                            y + 1.2,
                            z,
                            0.5,
                            1.0,
                        );
                    }
                }
                true
            }
            "snowball" | "egg" | "ender_pearl" | "splash_potion" | "lingering_potion" => {
                let owner_name = self
                    .players
                    .get(uuid)
                    .map(|p| p.name.clone())
                    .unwrap_or_default();
                throw_held_item(
                    self,
                    uuid,
                    &name,
                    &stack,
                    game_mode,
                    dim,
                    x,
                    y,
                    z,
                    yaw,
                    pitch,
                    &owner_name,
                );
                true
            }
            _ => false,
        }
    }

    fn player_near(&self, dim: DimensionKind, x: f64, y: f64, z: f64, radius: f64) -> Option<Uuid> {
        let mut best: Option<(f64, Uuid)> = None;
        for p in self.players.values() {
            if p.dim != dim || p.dead || p.game_mode == GameMode::Spectator.as_i32() {
                continue;
            }
            let dx = p.x - x;
            let dy = (p.y + 0.9) - y;
            let dz = p.z - z;
            let d2 = dx * dx + dy * dy + dz * dz;
            if d2 <= radius * radius && best.map_or(true, |(bd, _)| d2 < bd) {
                best = Some((d2, p.uuid));
            }
        }
        best.map(|(_, uuid)| uuid)
    }

    fn projectile_hit_target(&self, proj: &Projectile, px: f64, py: f64, pz: f64) -> Option<HitTarget> {
        for p in self.players.values() {
            if p.dim != proj.dim
                || p.dead
                || Some(p.uuid) == proj.owner
                || p.game_mode == GameMode::Spectator.as_i32()
            {
                continue;
            }
            let dx = p.x - px;
            let dy = (p.y + 0.9) - py;
            let dz = p.z - pz;
            if dx * dx + dy * dy + dz * dz <= 0.36 {
                return Some(HitTarget::Player(p.uuid));
            }
        }
        for m in self.mobs.values() {
            if m.dim != proj.dim {
                continue;
            }
            let dx = m.x - px;
            let dy = (m.y + 0.9) - py;
            let dz = m.z - pz;
            if dx * dx + dy * dy + dz * dz <= 0.49 {
                return Some(HitTarget::Mob(m.id));
            }
        }
        None
    }

    fn apply_projectile_impact(&mut self, proj: &Projectile, target: Option<HitTarget>, pos: (f64, f64, f64)) {
        match proj.kind {
            ProjectileKind::Arrow | ProjectileKind::SpectralArrow => match target {
                Some(HitTarget::Player(uuid)) => {
                    self.damage_player(
                        &uuid,
                        proj.damage,
                        DamageKind::Projectile(proj.owner_name.clone()),
                    );
                    self.knockback_player(&uuid, proj.vx, proj.vz, 0.45);
                    // Vanilla plays the player-hit ping quietly and at a lower pitch.
                    self.play_world_sound("entity.arrow.hit_player", 7, pos.0, pos.1, pos.2, 0.18, 0.45);
                }
                Some(HitTarget::Mob(mob_id)) => {
                    self.knockback_mob(mob_id, proj.vx, proj.vz, 0.45);
                    self.damage_mob(mob_id, proj.damage, &proj.owner_name);
                    self.play_world_sound("entity.arrow.hit", 6, pos.0, pos.1, pos.2, 1.0, 1.0);
                }
                None => {}
            },
            ProjectileKind::Snowball | ProjectileKind::Egg => {
                if proj.kind == ProjectileKind::Egg && rand::random::<u8>() % 8 == 0 {
                    self.spawn_mob(
                        crate::mobs::MobKind::Chicken,
                        proj.dim,
                        pos.0,
                        pos.1,
                        pos.2,
                    );
                }
                match target {
                    Some(HitTarget::Player(uuid)) => {
                        self.knockback_player(&uuid, proj.vx, proj.vz, 0.25);
                    }
                    Some(HitTarget::Mob(mob_id)) => {
                        self.knockback_mob(mob_id, proj.vx, proj.vz, 0.25);
                    }
                    None => {}
                }
                self.play_world_sound("entity.generic.splash", 6, pos.0, pos.1, pos.2, 0.5, 1.2);
            }
            ProjectileKind::EnderPearl => {
                if let Some(owner) = proj.owner {
                    if self.players.contains_key(&owner) {
                        self.teleport_player(&owner, pos.0, pos.1, pos.2);
                        self.damage_player(&owner, 5.0, DamageKind::Fall);
                        self.play_world_sound("entity.player.teleport", 7, pos.0, pos.1, pos.2, 1.0, 1.0);
                    }
                }
            }
            ProjectileKind::SplashPotion | ProjectileKind::LingeringPotion => {
                let lingering = proj.kind == ProjectileKind::LingeringPotion;
                let radius = if lingering { 3.0 } else { 4.0 };
                let factor = if lingering { 0.25 } else { 0.75 };
                let victims: Vec<Uuid> = self
                    .players
                    .values()
                    .filter(|p| p.dim == proj.dim && !p.dead)
                    .filter(|p| {
                        let dx = p.x - pos.0;
                        let dy = (p.y + 0.9) - pos.1;
                        let dz = p.z - pos.2;
                        dx * dx + dy * dy + dz * dz <= radius * radius
                    })
                    .map(|p| p.uuid)
                    .collect();
                for victim in victims {
                    crate::potions::apply_potion_effects(self, &victim, &proj.potion_effects, factor);
                }
                self.play_world_sound(
                    "entity.splash_potion.break",
                    6,
                    pos.0,
                    pos.1,
                    pos.2,
                    1.0,
                    1.0,
                );
            }
        }
    }

    /// Advances all projectiles, crossbow loading and arrow pickup.
    pub fn tick_projectiles(&mut self) {
        let now = self.tick;
        let mut load_sounds: Vec<(f64, f64, f64)> = Vec::new();
        for p in self.players.values_mut() {
            if let Some(start) = p.crossbow_load_start {
                if data::item_name(p.held_item().item_id) != Some("crossbow") {
                    p.crossbow_load_start = None;
                    continue;
                }
                if now.saturating_sub(start) >= CROSSBOW_LOAD_TICKS {
                    p.crossbow_load_start = None;
                    p.crossbow_loaded = true;
                    load_sounds.push((p.x, p.y + 1.2, p.z));
                }
            }
        }
        for (x, y, z) in load_sounds {
            self.play_world_sound("item.crossbow.loading_end", 7, x, y, z, 0.5, 1.0);
        }

        let ids: Vec<i32> = self.projectiles.keys().copied().collect();
        let mut removed: Vec<i32> = Vec::new();
        let mut updates: Vec<(i32, RawPacket)> = Vec::new();

        for id in ids {
            if removed.contains(&id) {
                continue;
            }
            let Some(mut proj) = self.projectiles.get(&id).cloned() else {
                continue;
            };
            proj.age = proj.age.saturating_add(1);
            if proj.age > PROJECTILE_DESPAWN_TICKS {
                removed.push(id);
                continue;
            }
            if proj.pickup_delay > 0 {
                proj.pickup_delay -= 1;
            }
            if proj.stuck {
                if proj.kind.is_arrow() && proj.pickup_delay == 0 {
                    if let Some(uuid) = self.player_near(proj.dim, proj.x, proj.y, proj.z, 1.6) {
                        let item_name = if proj.kind == ProjectileKind::SpectralArrow {
                            "spectral_arrow"
                        } else {
                            "arrow"
                        };
                        if let Some(item_id) = data::item_id(item_name) {
                            let (leftover, moved, collector_eid) =
                                self.pickup_into_player(&uuid, ItemStack::new(item_id, 1));
                            if moved > 0 {
                                let collect = encode(&cb::CollectItem {
                                    collected_entity_id: id,
                                    collector_entity_id: collector_eid,
                                    pickup_item_count: moved,
                                });
                                for p in self.players.values_mut() {
                                    if p.known_entities.remove(&id) {
                                        let _ = p.send(collect.clone());
                                    }
                                }
                                removed.push(id);
                                if leftover.is_empty() {
                                    continue;
                                }
                            }
                        }
                    }
                }
                self.projectiles.insert(id, proj);
                continue;
            }

            let chunk = ChunkPos::from_block(proj.x.floor() as i32, proj.z.floor() as i32);
            if self.world.loaded_chunk(proj.dim, chunk).is_none() {
                removed.push(id);
                continue;
            }
            // Water drag and gravity.
            let feet = self.world.get_block(
                proj.dim,
                proj.x.floor() as i32,
                proj.y.floor() as i32,
                proj.z.floor() as i32,
            );
            let feet_name = data::block_name(feet);
            if feet_name == "water" || feet_name == "bubble_column" {
                proj.vx *= 0.6;
                proj.vy *= 0.6;
                proj.vz *= 0.6;
            }
            proj.vy -= proj.kind.gravity();
            let drag = proj.kind.drag();
            proj.vx *= drag;
            proj.vy *= drag;
            proj.vz *= drag;

            let speed = (proj.vx * proj.vx + proj.vy * proj.vy + proj.vz * proj.vz).sqrt();
            if speed < 1e-4 {
                if proj.kind.is_arrow() {
                    proj.stuck = true;
                    proj.on_ground = true;
                    self.play_world_sound(
                        "entity.arrow.hit",
                        6,
                        proj.x,
                        proj.y,
                        proj.z,
                        1.0,
                        1.0,
                    );
                    self.projectiles.insert(id, proj);
                } else {
                    self.apply_projectile_impact(&proj, None, (proj.x, proj.y, proj.z));
                    removed.push(id);
                }
                continue;
            }

            let steps = ((speed / 0.25).ceil() as i32).max(1);
            let step_x = proj.vx / f64::from(steps);
            let step_y = proj.vy / f64::from(steps);
            let step_z = proj.vz / f64::from(steps);
            let min_y = f64::from(self.world.info(proj.dim).min_y) - 32.0;
            let mut hit_entity: Option<(HitTarget, f64, f64, f64)> = None;
            let mut hit_block = false;
            let mut out_of_world = false;
            for _ in 0..steps {
                let nx = proj.x + step_x;
                let ny = proj.y + step_y;
                let nz = proj.z + step_z;
                if ny < min_y {
                    out_of_world = true;
                    break;
                }
                if let Some(target) = self.projectile_hit_target(&proj, nx, ny, nz) {
                    hit_entity = Some((target, nx, ny, nz));
                    break;
                }
                let bx = nx.floor() as i32;
                let by = ny.floor() as i32;
                let bz = nz.floor() as i32;
                let state = self.world.get_block(proj.dim, bx, by, bz);
                if data::is_solid(state) {
                    hit_block = true;
                    break;
                }
                proj.x = nx;
                proj.y = ny;
                proj.z = nz;
            }
            if out_of_world {
                removed.push(id);
                continue;
            }
            if let Some((target, hx, hy, hz)) = hit_entity {
                proj.x = hx;
                proj.y = hy;
                proj.z = hz;
                self.apply_projectile_impact(&proj, Some(target), (hx, hy, hz));
                removed.push(id);
                continue;
            }
            if hit_block {
                if proj.kind.is_arrow() {
                    proj.stuck = true;
                    proj.on_ground = true;
                    proj.vx = 0.0;
                    proj.vy = 0.0;
                    proj.vz = 0.0;
                    self.play_world_sound(
                        "entity.arrow.hit",
                        6,
                        proj.x,
                        proj.y,
                        proj.z,
                        1.0,
                        1.0,
                    );
                    self.projectiles.insert(id, proj);
                } else {
                    self.apply_projectile_impact(&proj, None, (proj.x, proj.y, proj.z));
                    removed.push(id);
                }
                continue;
            }

            // Broadcast movement when the projectile moved noticeably.
            let dx = proj.x - proj.last_sent_x;
            let dy = proj.y - proj.last_sent_y;
            let dz = proj.z - proj.last_sent_z;
            if dx.abs() > 1e-4 || dy.abs() > 1e-4 || dz.abs() > 1e-4 {
                let packet = if (dx * 4096.0).abs() < 32767.0
                    && (dy * 4096.0).abs() < 32767.0
                    && (dz * 4096.0).abs() < 32767.0
                {
                    encode(&cb::MoveEntity {
                        entity_id: id,
                        dx: (dx * 4096.0).round() as i16,
                        dy: (dy * 4096.0).round() as i16,
                        dz: (dz * 4096.0).round() as i16,
                        on_ground: proj.on_ground,
                    })
                } else {
                    encode(&cb::EntityTeleport {
                        entity_id: id,
                        x: proj.x,
                        y: proj.y,
                        z: proj.z,
                        dx: 0.0,
                        dy: 0.0,
                        dz: 0.0,
                        yaw: 0.0,
                        pitch: 0.0,
                        flags: 0,
                        on_ground: proj.on_ground,
                    })
                };
                updates.push((id, packet));
                proj.last_sent_x = proj.x;
                proj.last_sent_y = proj.y;
                proj.last_sent_z = proj.z;
            }
            self.projectiles.insert(id, proj);
        }

        for (id, packet) in updates {
            for player in self.players.values() {
                if player.known_entities.contains(&id) {
                    let _ = player.send(packet.clone());
                }
            }
        }
        for id in removed {
            self.projectiles.remove(&id);
            let remove = encode(&cb::RemoveEntities {
                entity_ids: vec![id],
            });
            for player in self.players.values_mut() {
                if player.known_entities.remove(&id) {
                    let _ = player.send(remove.clone());
                }
            }
        }
    }
}

/// Consumes one arrow (or spectral arrow) from a player's inventory.
fn consume_arrow(game: &mut Game, uuid: &Uuid) -> bool {
    let Some(player) = game.players.get_mut(uuid) else {
        return false;
    };
    let mut changed: Option<(usize, ItemStack)> = None;
    for slot in 0..INVENTORY_SLOTS {
        if player.inventory[slot].is_empty() {
            continue;
        }
        if !matches!(
            data::item_name(player.inventory[slot].item_id),
            Some("arrow") | Some("spectral_arrow")
        ) {
            continue;
        }
        player.inventory[slot].count -= 1;
        if player.inventory[slot].count <= 0 {
            player.inventory[slot] = ItemStack::EMPTY;
        }
        changed = Some((slot, player.inventory[slot].clone()));
        break;
    }
    if let Some((slot, item)) = changed {
        player.send_cb(&cb::SetPlayerInventory {
            slot: slot as i32,
            item,
        });
        true
    } else {
        false
    }
}

/// Releases a drawn bow (or cancels an unfinished crossbow load).
pub fn release_use_item(game: &mut Game, uuid: &Uuid) {
    let Some((
        stack,
        dead,
        game_mode,
        yaw,
        pitch,
        x,
        y,
        z,
        dim,
        name,
        start,
    )) = game.players.get(uuid).map(|p| {
        let stack = p.held_item();
        let name = data::item_name(stack.item_id).unwrap_or("").to_string();
        (
            stack,
            p.dead,
            p.game_mode,
            p.yaw,
            p.pitch,
            p.x,
            p.y,
            p.z,
            p.dim,
            name,
            p.bow_draw_start,
        )
    })
    else {
        return;
    };
    if let Some(p) = game.players.get_mut(uuid) {
        p.bow_draw_start = None;
        p.crossbow_load_start = None;
    }
    if dead || name != "bow" {
        return;
    }
    let Some(start) = start else {
        return;
    };
    let charge = game.tick.saturating_sub(start);
    if charge < 3 {
        return;
    }
    let force = (charge as f64 / 20.0).clamp(0.0, 1.0);
    let creative = game_mode == GameMode::Creative.as_i32();
    let infinity = stack.enchantments.iter().any(|(id, _)| *id == 16);
    if !creative && !infinity && !consume_arrow(game, uuid) {
        return;
    }
    let (dir_x, dir_y, dir_z) = look_vector(yaw, pitch);
    let speed = 3.0 * force;
    let mut damage = (speed as f32 * 2.0).max(1.0);
    let crit = force >= 0.999;
    if crit {
        damage += 1.5;
    }
    if let Some((_, level)) = stack.enchantments.iter().find(|(id, _)| *id == 26) {
        damage += 0.5 * (*level as f32 + 1.0);
    }
    let owner_name = game
        .players
        .get(uuid)
        .map(|p| p.name.clone())
        .unwrap_or_default();
    game.spawn_projectile(ProjectileSpec {
        dim,
        kind: ProjectileKind::Arrow,
        owner: Some(*uuid),
        owner_name,
        x: x + dir_x * 0.4,
        y: y + 1.5 + dir_y * 0.4 - 0.05,
        z: z + dir_z * 0.4,
        vx: dir_x * speed,
        vy: dir_y * speed,
        vz: dir_z * speed,
        damage,
        crit,
        potion_effects: Vec::new(),
        pickup_delay: 10,
    });
    game.play_world_sound(
        "entity.arrow.shoot",
        7,
        x,
        y + 1.5,
        z,
        1.0,
        1.0 / (force as f32 * 0.4 + 1.2),
    );
    game.damage_held_tool(uuid, 1);
}

fn fire_crossbow(
    game: &mut Game,
    uuid: &Uuid,
    game_mode: i32,
    dim: DimensionKind,
    x: f64,
    y: f64,
    z: f64,
    yaw: f32,
    pitch: f32,
    owner_name: &str,
) {
    let creative = game_mode == GameMode::Creative.as_i32();
    if !creative && !consume_arrow(game, uuid) {
        return;
    }
    let (dx, dy, dz) = look_vector(yaw, pitch);
    let speed = 3.15;
    game.spawn_projectile(ProjectileSpec {
        dim,
        kind: ProjectileKind::Arrow,
        owner: Some(*uuid),
        owner_name: owner_name.to_string(),
        x: x + dx * 0.4,
        y: y + 1.5 + dy * 0.4 - 0.05,
        z: z + dz * 0.4,
        vx: dx * speed,
        vy: dy * speed,
        vz: dz * speed,
        damage: 8.0,
        crit: false,
        potion_effects: Vec::new(),
        pickup_delay: 10,
    });
    if let Some(p) = game.players.get_mut(uuid) {
        p.crossbow_loaded = false;
    }
    game.play_world_sound("item.crossbow.shoot", 7, x, y + 1.5, z, 1.0, 1.0);
    game.damage_held_tool(uuid, 1);
}

#[allow(clippy::too_many_arguments)]
fn throw_held_item(
    game: &mut Game,
    uuid: &Uuid,
    name: &str,
    stack: &ItemStack,
    game_mode: i32,
    dim: DimensionKind,
    x: f64,
    y: f64,
    z: f64,
    yaw: f32,
    pitch: f32,
    owner_name: &str,
) {
    let kind = match name {
        "snowball" => ProjectileKind::Snowball,
        "egg" => ProjectileKind::Egg,
        "ender_pearl" => ProjectileKind::EnderPearl,
        "splash_potion" => ProjectileKind::SplashPotion,
        "lingering_potion" => ProjectileKind::LingeringPotion,
        _ => return,
    };
    let sound_name = match kind {
        ProjectileKind::Snowball => "entity.snowball.throw",
        ProjectileKind::Egg => "entity.egg.throw",
        ProjectileKind::EnderPearl => "entity.ender_pearl.throw",
        ProjectileKind::SplashPotion => "entity.splash_potion.throw",
        ProjectileKind::LingeringPotion => "entity.lingering_potion.throw",
        _ => return,
    };
    let potion_effects = if matches!(
        kind,
        ProjectileKind::SplashPotion | ProjectileKind::LingeringPotion
    ) {
        stack.potion_effects.clone()
    } else {
        Vec::new()
    };
    let (dx, dy, dz) = look_vector(yaw, pitch);
    let speed = 1.5;
    game.spawn_projectile(ProjectileSpec {
        dim,
        kind,
        owner: Some(*uuid),
        owner_name: owner_name.to_string(),
        x: x + dx * 0.3,
        y: y + 1.5 + dy * 0.3 - 0.1,
        z: z + dz * 0.3,
        vx: dx * speed,
        vy: dy * speed,
        vz: dz * speed,
        damage: 0.0,
        crit: false,
        potion_effects,
        pickup_delay: 10,
    });
    game.play_world_sound(sound_name, 7, x, y + 1.5, z, 0.5, 1.0);
    if game_mode != GameMode::Creative.as_i32() {
        crate::ticking::consume_held_item(game, uuid);
    }
}
