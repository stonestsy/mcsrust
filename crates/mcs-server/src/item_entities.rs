//! Dropped item entities: physics, merging, player pickup, despawning and movement sync.

use mcs_data as data;
use mcs_protocol::packet::encode;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::play::sb::ItemStack;
use mcs_protocol::{BlockPos, RawPacket};
use mcs_world::{ChunkPos, DimensionKind};
use uuid::Uuid;

use crate::game::{alloc_entity_id, Game, GameMode};

const ITEM_GRAVITY: f64 = 0.04;
const ITEM_DRAG: f64 = 0.98;
const ITEM_DESPAWN_TICKS: u32 = 20 * 300;

#[derive(Debug, Clone)]
pub struct DroppedItem {
    pub id: i32,
    pub uuid: Uuid,
    pub dim: DimensionKind,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    pub stack: ItemStack,
    pub age: u32,
    pub pickup_delay: u32,
    pub on_ground: bool,
    last_sent_x: f64,
    last_sent_y: f64,
    last_sent_z: f64,
}

/// Immutable per-tick view of a dropped item used by entity tracking.
#[derive(Debug, Clone)]
pub struct ItemSnapshot {
    pub id: i32,
    pub uuid: Uuid,
    pub dim: DimensionKind,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub stack: ItemStack,
}

impl Game {
    /// Spawns a dropped item entity and returns its entity id.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_item_entity(
        &mut self,
        dim: DimensionKind,
        x: f64,
        y: f64,
        z: f64,
        stack: ItemStack,
        vx: f64,
        vy: f64,
        vz: f64,
        pickup_delay: u32,
    ) -> Option<i32> {
        if stack.is_empty() {
            return None;
        }
        let id = alloc_entity_id();
        let item = DroppedItem {
            id,
            uuid: Uuid::from_u128((u128::from(id as u32) << 64) | 0x4d43_5352_4954_454d),
            dim,
            x,
            y,
            z,
            vx,
            vy,
            vz,
            stack,
            age: 0,
            pickup_delay,
            on_ground: false,
            last_sent_x: x,
            last_sent_y: y,
            last_sent_z: z,
        };
        self.dropped_items.insert(id, item);
        Some(id)
    }

    /// Spawns a block's drop as an item entity at the block center.
    pub fn spawn_block_drop(&mut self, dim: DimensionKind, pos: BlockPos, item_id: i32, count: i32) -> Option<i32> {
        let x = f64::from(pos.x) + 0.5;
        let y = f64::from(pos.y) + 0.25;
        let z = f64::from(pos.z) + 0.5;
        // Keep mined drops close to the broken block so nearby players pick them up.
        let vx = (rand::random::<f64>() - 0.5) * 0.05;
        let vz = (rand::random::<f64>() - 0.5) * 0.05;
        self.spawn_item_entity(
            dim,
            x,
            y,
            z,
            ItemStack::new(item_id, count),
            vx,
            0.2,
            vz,
            10,
        )
    }

    /// Spawns a dropped item by name near a position (mob drops, etc.).
    pub fn spawn_named_drop(
        &mut self,
        dim: DimensionKind,
        x: f64,
        y: f64,
        z: f64,
        name: &str,
        count: i32,
        pickup_delay: u32,
    ) -> Option<i32> {
        if count <= 0 {
            return None;
        }
        let item_id = data::item_id(name)?;
        let vx = (rand::random::<f64>() - 0.5) * 0.3;
        let vz = (rand::random::<f64>() - 0.5) * 0.3;
        self.spawn_item_entity(
            dim,
            x,
            y,
            z,
            ItemStack::new(item_id, count),
            vx,
            0.25,
            vz,
            pickup_delay,
        )
    }

    pub fn item_snapshots(&self) -> Vec<ItemSnapshot> {
        self.dropped_items
            .values()
            .map(|i| ItemSnapshot {
                id: i.id,
                uuid: i.uuid,
                dim: i.dim,
                x: i.x,
                y: i.y,
                z: i.z,
                stack: i.stack.clone(),
            })
            .collect()
    }

    /// Removes any tracked entity by id (mob, item or projectile) and notifies viewers.
    pub fn despawn_entity(&mut self, id: i32) {
        self.dropped_items.remove(&id);
        self.projectiles.remove(&id);
        self.mobs.remove(&id);
        let remove = encode(&cb::RemoveEntities {
            entity_ids: vec![id],
        });
        for player in self.players.values_mut() {
            if player.known_entities.remove(&id) {
                let _ = player.send(remove.clone());
            }
        }
    }

    /// Drops a player's inventory and cursor into the world (used on death).
    pub fn drop_player_inventory(&mut self, uuid: &Uuid) -> usize {
        let Some(player) = self.players.get(uuid) else {
            return 0;
        };
        let dim = player.dim;
        let (x, y, z) = (player.x, player.y + 0.5, player.z);
        let mut stacks: Vec<ItemStack> = Vec::new();
        {
            let player = self.players.get_mut(uuid).expect("player checked");
            let mut changed: Vec<usize> = Vec::new();
            for slot in 0..crate::game::INVENTORY_SLOTS {
                if !player.inventory[slot].is_empty() {
                    stacks.push(player.inventory[slot].clone());
                    player.inventory[slot] = ItemStack::EMPTY;
                    changed.push(slot);
                }
            }
            if !player.cursor.is_empty() {
                stacks.push(player.cursor.clone());
                player.cursor = ItemStack::EMPTY;
                player.send_cb(&cb::SetCursorItem {
                    item: ItemStack::EMPTY,
                });
            }
            for slot in changed {
                player.send_cb(&cb::SetPlayerInventory {
                    slot: slot as i32,
                    item: ItemStack::EMPTY,
                });
            }
        }
        let mut dropped = 0;
        for stack in stacks {
            let vx = (rand::random::<f64>() - 0.5) * 0.6;
            let vz = (rand::random::<f64>() - 0.5) * 0.6;
            if self
                .spawn_item_entity(dim, x, y, z, stack, vx, 0.3, vz, 40)
                .is_some()
            {
                dropped += 1;
            }
        }
        dropped
    }

    pub(crate) fn pickup_into_player(&mut self, uuid: &Uuid, stack: ItemStack) -> (ItemStack, i32, i32) {
        let Some(mut player) = self.players.remove(uuid) else {
            return (stack, 0, 0);
        };
        let entity_id = player.entity_id;
        let before = stack.count;
        let (changed, leftover) =
            crate::containers::insert_item_into_inventory(&mut player.inventory, stack);
        let moved = before - leftover.count;
        let window_open = player.open_window.is_some();
        if moved > 0 && !window_open {
            for &slot in &changed {
                player.send_cb(&cb::SetPlayerInventory {
                    slot: slot as i32,
                    item: player.inventory[slot].clone(),
                });
            }
        }
        self.players.insert(*uuid, player);
        if moved > 0 && window_open {
            self.send_window_content(uuid);
        }
        (leftover, moved, entity_id)
    }

    fn liquid_kind_at(&mut self, dim: DimensionKind, x: i32, y: i32, z: i32) -> u8 {
        let state = self.world.get_block(dim, x, y, z);
        match data::block_name(state) {
            "lava" => 2,
            "water" | "bubble_column" => 1,
            _ => 0,
        }
    }

    /// Advances all dropped item entities: physics, merging, pickup and despawn.
    pub fn tick_item_entities(&mut self) {
        let ids: Vec<i32> = self.dropped_items.keys().copied().collect();
        let mut removed: Vec<i32> = Vec::new();
        let mut updates: Vec<(i32, RawPacket)> = Vec::new();

        for id in ids {
            if removed.contains(&id) {
                continue;
            }
            let Some(mut item) = self.dropped_items.get(&id).cloned() else {
                continue;
            };
            item.age = item.age.saturating_add(1);
            let min_y = self.world.info(item.dim).min_y;
            if item.age >= ITEM_DESPAWN_TICKS || item.y < f64::from(min_y) - 32.0 {
                removed.push(id);
                continue;
            }
            if item.pickup_delay > 0 {
                item.pickup_delay -= 1;
            }
            let chunk = ChunkPos::from_block(item.x.floor() as i32, item.z.floor() as i32);
            if self.world.loaded_chunk(item.dim, chunk).is_none() {
                self.dropped_items.insert(id, item);
                continue;
            }
            // Lava destroys items; water makes them float slowly upward.
            let bx = item.x.floor() as i32;
            let bz = item.z.floor() as i32;
            let by = item.y.floor() as i32;
            let liquid = self.liquid_kind_at(item.dim, bx, by, bz);
            if liquid == 2 {
                removed.push(id);
                continue;
            }
            let in_water = liquid == 1;
            if in_water {
                item.vy = (item.vy * 0.9 + 0.02).min(0.15);
                item.vx *= 0.8;
                item.vz *= 0.8;
                item.on_ground = false;
            } else {
                item.vy = (item.vy - ITEM_GRAVITY).max(-1.5);
                item.vx *= ITEM_DRAG;
                item.vz *= ITEM_DRAG;
                if item.on_ground {
                    let below_y = (item.y - 0.001).floor() as i32;
                    let below = self.world.get_block(item.dim, bx, below_y, bz);
                    if !data::is_solid(below) {
                        item.on_ground = false;
                    }
                }
            }
            // Horizontal motion with a one-block step-up when grounded.
            let nx = item.x + item.vx;
            let nz = item.z + item.vz;
            let feet_y = item.y.floor() as i32;
            let nb_x = nx.floor() as i32;
            let nb_z = nz.floor() as i32;
            let feet = self.world.get_block(item.dim, nb_x, feet_y, nb_z);
            if data::is_solid(feet) {
                let above = self.world.get_block(item.dim, nb_x, feet_y + 1, nb_z);
                if item.on_ground && !data::is_solid(above) {
                    item.y = f64::from(feet_y + 1);
                    item.x = nx;
                    item.z = nz;
                } else {
                    item.vx = 0.0;
                    item.vz = 0.0;
                }
            } else {
                item.x = nx;
                item.z = nz;
            }
            // Vertical motion.
            if !item.on_ground {
                let ny = item.y + item.vy;
                if item.vy <= 0.0 {
                    let ground_y = ny.floor() as i32;
                    let fx = item.x.floor() as i32;
                    let fz = item.z.floor() as i32;
                    let below = self.world.get_block(item.dim, fx, ground_y, fz);
                    if data::is_solid(below) {
                        item.y = f64::from(ground_y + 1);
                        item.vy = 0.0;
                        item.on_ground = true;
                    } else {
                        item.y = ny;
                    }
                } else {
                    let head_y = (ny + 0.25).floor() as i32;
                    let fx = item.x.floor() as i32;
                    let fz = item.z.floor() as i32;
                    let above = self.world.get_block(item.dim, fx, head_y, fz);
                    if data::is_solid(above) {
                        item.vy = 0.0;
                    } else {
                        item.y = ny;
                    }
                }
            }
            if item.on_ground {
                let friction = if in_water { 0.8 } else { 0.6 };
                item.vx *= friction;
                item.vz *= friction;
                if item.vx.abs() < 0.001 {
                    item.vx = 0.0;
                }
                if item.vz.abs() < 0.001 {
                    item.vz = 0.0;
                }
            }

            // Merge nearby identical stacks.
            if item.pickup_delay == 0 && item.age % 2 == 0 {
                let others: Vec<(i32, f64, f64, f64, ItemStack)> = self
                    .dropped_items
                    .iter()
                    .filter(|(oid, other)| {
                        **oid != id
                            && !removed.contains(oid)
                            && other.dim == item.dim
                            && other.stack.same_kind(&item.stack)
                    })
                    .map(|(oid, other)| {
                        (
                            *oid,
                            other.x,
                            other.y,
                            other.z,
                            other.stack.clone(),
                        )
                    })
                    .collect();
                let max = data::max_stack_size(item.stack.item_id).max(1);
                for (oid, ox, oy, oz, ostack) in others {
                    if item.stack.count >= max || removed.contains(&oid) {
                        continue;
                    }
                    if self.dropped_items.contains_key(&oid) {
                        let (dx, dy, dz) = (ox - item.x, oy - item.y, oz - item.z);
                        if dx * dx + dy * dy + dz * dz <= 1.0 {
                            let take = (max - item.stack.count).min(ostack.count);
                            if take > 0 {
                                item.stack.count += take;
                                if take >= ostack.count {
                                    removed.push(oid);
                                } else if let Some(other) = self.dropped_items.get_mut(&oid) {
                                    other.stack.count -= take;
                                }
                            }
                        }
                    }
                }
            }

            // Player pickup.
            if item.pickup_delay == 0 {
                let mut best: Option<(f64, Uuid)> = None;
                for p in self.players.values() {
                    if p.dim != item.dim || p.dead || p.game_mode == GameMode::Spectator.as_i32() {
                        continue;
                    }
                    let dx = p.x - item.x;
                    let dy = (p.y + 0.9) - item.y;
                    let dz = p.z - item.z;
                    let d2 = dx * dx + dy * dy + dz * dz;
                    if d2 <= 2.25 && best.map_or(true, |(bd, _)| d2 < bd) {
                        best = Some((d2, p.uuid));
                    }
                }
                if let Some((_, uuid)) = best {
                    let (leftover, moved, collector_eid) = self.pickup_into_player(&uuid, item.stack.clone());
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
                        if leftover.is_empty() {
                            removed.push(id);
                            continue;
                        }
                        item.stack = leftover;
                    }
                }
            }

            // Movement broadcast when the item moved noticeably.
            let dx = item.x - item.last_sent_x;
            let dy = item.y - item.last_sent_y;
            let dz = item.z - item.last_sent_z;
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
                        on_ground: item.on_ground,
                    })
                } else {
                    encode(&cb::EntityTeleport {
                        entity_id: id,
                        x: item.x,
                        y: item.y,
                        z: item.z,
                        dx: 0.0,
                        dy: 0.0,
                        dz: 0.0,
                        yaw: 0.0,
                        pitch: 0.0,
                        flags: 0,
                        on_ground: item.on_ground,
                    })
                };
                updates.push((id, packet));
                item.last_sent_x = item.x;
                item.last_sent_y = item.y;
                item.last_sent_z = item.z;
            }
            self.dropped_items.insert(id, item);
        }

        for (id, packet) in updates {
            for player in self.players.values() {
                if player.known_entities.contains(&id) {
                    let _ = player.send(packet.clone());
                }
            }
        }
        for id in removed {
            self.dropped_items.remove(&id);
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
