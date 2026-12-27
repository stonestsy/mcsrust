//! Vehicles: minecarts (plain, chest, hopper) and boats (plain, chest) with item spawning,
//! mounting/dismounting, player-driven movement, powered rail boosts, hopper minecart item
//! suction/transfer, storage windows and break drops.

use mcs_data as data;
use mcs_protocol::packet::encode;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::play::sb::{ItemStack, SteerBoat, UseEntity, VehicleMove};
use mcs_protocol::BlockPos;
use mcs_world::{ChunkPos, DimensionKind};
use uuid::Uuid;

use crate::containers::{OpenWindow, WindowKind};
use crate::game::{alloc_entity_id, Game, GameMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VehicleKind {
    Minecart,
    ChestMinecart,
    HopperMinecart,
    Boat,
    ChestBoat,
}

impl VehicleKind {
    /// Recognizes the item used to place a vehicle.
    pub fn from_item(item_id: i32) -> Option<Self> {
        let name = data::item_name(item_id)?;
        match name {
            "minecart" => Some(VehicleKind::Minecart),
            "chest_minecart" => Some(VehicleKind::ChestMinecart),
            "hopper_minecart" => Some(VehicleKind::HopperMinecart),
            _ if name.ends_with("_chest_boat") || name.ends_with("_chest_raft") => {
                Some(VehicleKind::ChestBoat)
            }
            _ if name.ends_with("_boat") || name.ends_with("_raft") => Some(VehicleKind::Boat),
            _ => None,
        }
    }

    pub fn is_boat(self) -> bool {
        matches!(self, VehicleKind::Boat | VehicleKind::ChestBoat)
    }

    /// Number of storage slots (0 = cannot carry items).
    pub fn storage_slots(self) -> usize {
        match self {
            VehicleKind::ChestMinecart | VehicleKind::ChestBoat => 27,
            VehicleKind::HopperMinecart => 5,
            _ => 0,
        }
    }
}

/// Whether an item id places a vehicle entity when used.
pub fn is_vehicle_item(item_id: i32) -> bool {
    VehicleKind::from_item(item_id).is_some()
}

/// A live vehicle entity.
#[derive(Debug, Clone)]
pub struct Vehicle {
    pub id: i32,
    pub uuid: Uuid,
    pub kind: VehicleKind,
    /// Item used to place the vehicle (wood variant for boats, break drop).
    pub item_id: i32,
    pub dim: DimensionKind,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
    pub vx: f64,
    pub vz: f64,
    pub on_ground: bool,
    /// Riding player, if any.
    pub passenger: Option<Uuid>,
    pub slots: Vec<ItemStack>,
    /// Ticks until the next hopper minecart transfer attempt.
    pub cooldown: u32,
    last_x: f64,
    last_y: f64,
    last_z: f64,
    last_yaw: f32,
}

/// Immutable per-tick view of a vehicle for entity tracking.
#[derive(Debug, Clone)]
pub struct VehicleSnapshot {
    pub id: i32,
    pub uuid: Uuid,
    pub entity_type: i32,
    pub dim: DimensionKind,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
    pub passenger_entity: Option<i32>,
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

fn is_rail_state(state: u16) -> bool {
    matches!(
        data::block_name(state),
        "rail" | "powered_rail" | "detector_rail" | "activator_rail"
    )
}

impl Game {
    fn spawn_vehicle(
        &mut self,
        kind: VehicleKind,
        item_id: i32,
        dim: DimensionKind,
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
    ) -> i32 {
        let id = alloc_entity_id();
        let vehicle = Vehicle {
            id,
            uuid: Uuid::from_u128((u128::from(id as u32) << 64) | 0x4d43_5352_5648_434c),
            kind,
            item_id,
            dim,
            x,
            y,
            z,
            yaw,
            pitch: 0.0,
            vx: 0.0,
            vz: 0.0,
            on_ground: false,
            passenger: None,
            slots: vec![ItemStack::EMPTY; kind.storage_slots()],
            cooldown: 0,
            last_x: x,
            last_y: y,
            last_z: z,
            last_yaw: yaw,
        };
        self.vehicles.insert(id, vehicle);
        id
    }

    /// Handles using a vehicle item on a block: spawns the vehicle and consumes the item.
    /// Returns `true` when the held item is a vehicle item (whether or not placement worked).
    pub fn handle_vehicle_item_on(&mut self, uuid: &Uuid, dim: DimensionKind, location: BlockPos, direction: i32) -> bool {
        let Some((held_id, game_mode, dead)) = self
            .players
            .get(uuid)
            .map(|p| (p.held_item().item_id, p.game_mode, p.dead))
        else {
            return false;
        };
        let Some(kind) = VehicleKind::from_item(held_id) else {
            return false;
        };
        if dead {
            return true;
        }
        let clicked = self.world.get_block(dim, location.x, location.y, location.z);
        let (ox, oy, oz) = face_offset(direction);
        let target = if data::is_liquid(clicked) || is_rail_state(clicked) {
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
        if kind.is_boat() {
            if !data::is_liquid(block) {
                return true;
            }
        } else if !(data::is_air(block) || is_rail_state(block) || data::is_replaceable(block) && !data::is_liquid(block)) {
            return true;
        }
        let (x, y, z) = if kind.is_boat() {
            (
                f64::from(target.x) + 0.5,
                f64::from(target.y) + 0.5,
                f64::from(target.z) + 0.5,
            )
        } else {
            (
                f64::from(target.x) + 0.5,
                f64::from(target.y) + 0.12,
                f64::from(target.z) + 0.5,
            )
        };
        let yaw = self.players.get(uuid).map_or(0.0, |p| p.yaw);
        self.spawn_vehicle(kind, held_id, dim, x, y, z, yaw);
        if game_mode != GameMode::Creative.as_i32() {
            crate::ticking::consume_held_item(self, uuid);
        }
        true
    }

    /// Handles right-clicking air with a vehicle item (places at the player's feet).
    /// Returns `true` when the held item is a vehicle item.
    pub fn handle_vehicle_item_use(&mut self, uuid: &Uuid) -> bool {
        let Some((held_id, game_mode, dim, x, y, z, yaw, dead)) = self.players.get(uuid).map(|p| {
            (
                p.held_item().item_id,
                p.game_mode,
                p.dim,
                p.x,
                p.y,
                p.z,
                p.yaw,
                p.dead,
            )
        }) else {
            return false;
        };
        let Some(kind) = VehicleKind::from_item(held_id) else {
            return false;
        };
        if dead {
            return true;
        }
        let bp = BlockPos::new(x.floor() as i32, y.floor() as i32, z.floor() as i32);
        self.world
            .ensure_chunk(dim, ChunkPos::from_block(bp.x, bp.z));
        let (min_y, max_y) = {
            let info = self.world.info(dim);
            (info.min_y, info.max_y())
        };
        if bp.y < min_y || bp.y > max_y {
            return true;
        }
        let block = self.world.get_block(dim, bp.x, bp.y, bp.z);
        let (sx, sy, sz) = if kind.is_boat() {
            if !data::is_liquid(block) {
                return true;
            }
            (x, f64::from(bp.y) + 0.5, z)
        } else {
            (x, y, z)
        };
        self.spawn_vehicle(kind, held_id, dim, sx, sy, sz, yaw);
        if game_mode != GameMode::Creative.as_i32() {
            crate::ticking::consume_held_item(self, uuid);
        }
        true
    }

    pub fn vehicle_snapshots(&self) -> Vec<VehicleSnapshot> {
        self.vehicles
            .values()
            .map(|v| VehicleSnapshot {
                id: v.id,
                uuid: v.uuid,
                entity_type: vehicle_entity_type(v.kind, v.item_id),
                dim: v.dim,
                x: v.x,
                y: v.y,
                z: v.z,
                yaw: v.yaw,
                pitch: v.pitch,
                passenger_entity: v
                    .passenger
                    .and_then(|u| self.players.get(&u).map(|p| p.entity_id)),
            })
            .collect()
    }

    fn send_to_vehicle_viewers(&self, id: i32, packet: &mcs_protocol::RawPacket) {
        for player in self.players.values() {
            if player.known_entities.contains(&id) {
                let _ = player.send(packet.clone());
            }
        }
    }

    fn broadcast_vehicle_passengers(&mut self, id: i32) {
        let Some(v) = self.vehicles.get(&id) else {
            return;
        };
        let passengers: Vec<i32> = v
            .passenger
            .iter()
            .filter_map(|uid| self.players.get(uid).map(|p| p.entity_id))
            .collect();
        let packet = encode(&cb::SetPassengers {
            entity_id: id,
            passengers,
        });
        self.send_to_vehicle_viewers(id, &packet);
    }

    fn send_vehicle_teleport(&self, id: i32) {
        let Some(v) = self.vehicles.get(&id) else {
            return;
        };
        let packet = encode(&cb::EntityTeleport {
            entity_id: id,
            x: v.x,
            y: v.y,
            z: v.z,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            yaw: v.yaw,
            pitch: v.pitch,
            flags: 0,
            on_ground: v.on_ground,
        });
        self.send_to_vehicle_viewers(id, &packet);
    }

    /// Handles right-clicking a vehicle: opens its storage or mounts it.
    pub fn vehicle_use_entity(&mut self, uuid: &Uuid, packet: &UseEntity) {
        if packet.hand != 0 {
            return;
        }
        let Some((px, py, pz, dim, dead)) = self
            .players
            .get(uuid)
            .map(|p| (p.x, p.y, p.z, p.dim, p.dead))
        else {
            return;
        };
        if dead {
            return;
        }
        let Some(vehicle) = self.vehicles.get(&packet.target).cloned() else {
            return;
        };
        if vehicle.dim != dim {
            return;
        }
        let dx = vehicle.x - px;
        let dy = vehicle.y - (py + 1.0);
        let dz = vehicle.z - pz;
        if dx * dx + dy * dy + dz * dz > 5.0 * 5.0 {
            return;
        }
        // Storage vehicles open their inventory unless the player is sneaking (which mounts).
        if vehicle.kind.storage_slots() > 0 && !packet.sneaking {
            self.open_vehicle_storage(uuid, vehicle.id);
            return;
        }
        if vehicle.passenger.is_none() {
            self.mount_vehicle(uuid, vehicle.id);
        }
    }

    pub fn mount_vehicle(&mut self, uuid: &Uuid, vehicle_id: i32) {
        let Some((dim, pitch)) = self.players.get(uuid).map(|p| (p.dim, p.pitch)) else {
            return;
        };
        let Some(vehicle) = self.vehicles.get_mut(&vehicle_id) else {
            return;
        };
        if vehicle.dim != dim || vehicle.passenger.is_some() {
            return;
        }
        vehicle.passenger = Some(*uuid);
        let (vx, vy, vz, vyaw) = (vehicle.x, vehicle.y, vehicle.z, vehicle.yaw);
        if let Some(player) = self.players.get_mut(uuid) {
            player.x = vx;
            player.y = vy;
            player.z = vz;
            player.yaw = vyaw;
            player.pitch = pitch;
        }
        self.broadcast_vehicle_passengers(vehicle_id);
    }

    /// Dismounts a player from whatever vehicle they are riding.
    pub fn dismount_vehicle(&mut self, uuid: &Uuid) -> bool {
        let Some(id) = self
            .vehicles
            .values()
            .find(|v| v.passenger.as_ref() == Some(uuid))
            .map(|v| v.id)
        else {
            return false;
        };
        let (x, y, z) = if let Some(vehicle) = self.vehicles.get_mut(&id) {
            vehicle.passenger = None;
            (vehicle.x, vehicle.y + 0.6, vehicle.z)
        } else {
            return false;
        };
        if let Some(player) = self.players.get_mut(uuid) {
            player.x = x;
            player.y = y;
            player.z = z;
            player.on_ground = false;
        }
        self.broadcast_vehicle_passengers(id);
        true
    }

    /// Handles the client's `vehicle_move` while riding a vehicle.
    pub fn handle_vehicle_move(&mut self, uuid: &Uuid, packet: &VehicleMove) {
        if !packet.x.is_finite()
            || !packet.y.is_finite()
            || !packet.z.is_finite()
            || !packet.yaw.is_finite()
        {
            return;
        }
        let Some(id) = self
            .vehicles
            .values()
            .find(|v| v.passenger.as_ref() == Some(uuid))
            .map(|v| v.id)
        else {
            return;
        };
        let Some(vehicle) = self.vehicles.get_mut(&id) else {
            return;
        };
        let dx = packet.x - vehicle.x;
        let dy = packet.y - vehicle.y;
        let dz = packet.z - vehicle.z;
        // Reject teleport-sized jumps (more than 4 blocks per packet).
        if dx * dx + dy * dy + dz * dz > 16.0 {
            return;
        }
        vehicle.x = packet.x;
        vehicle.y = packet.y;
        vehicle.z = packet.z;
        vehicle.yaw = packet.yaw;
        vehicle.pitch = 0.0;
        vehicle.on_ground = packet.on_ground;
        vehicle.vx = dx * 0.9;
        vehicle.vz = dz * 0.9;
    }

    /// Handles `steer_boat` (paddle animation state; movement arrives via `vehicle_move`).
    pub fn handle_steer_boat(&mut self, _uuid: &Uuid, _packet: &SteerBoat) {}

    /// Opens the storage window of a chest/hopper minecart or chest boat.
    pub fn open_vehicle_storage(&mut self, uuid: &Uuid, vehicle_id: i32) {
        let Some(v) = self.vehicles.get(&vehicle_id).cloned() else {
            return;
        };
        if v.kind.storage_slots() == 0 {
            return;
        }
        let Some(mut player) = self.players.remove(uuid) else {
            return;
        };
        if player.dead || v.passenger.as_ref() == Some(uuid) {
            self.players.insert(*uuid, player);
            return;
        }
        if let Some(old) = player.open_window.take() {
            player.send_cb(&cb::CloseContainer {
                window_id: old.window_id,
            });
            if let Some((cdim, cpos, slots)) = crate::containers::close_window_into(
                &mut self.chests,
                &mut player.inventory,
                &mut player.cursor,
                Some(old),
            ) {
                self.store_chest_slots(cdim, cpos, &slots);
            }
        }
        player.next_window_id = player.next_window_id.wrapping_add(1).max(1);
        let window_id = player.next_window_id;
        let (kind, menu, title) = match v.kind {
            VehicleKind::HopperMinecart => (
                WindowKind::Hopper,
                data::menu_id("hopper").unwrap_or(16),
                "Minecart with Hopper",
            ),
            VehicleKind::ChestBoat => (
                WindowKind::Chest,
                data::menu_id("generic_9x3").unwrap_or(2),
                "Boat with Chest",
            ),
            _ => (
                WindowKind::Chest,
                data::menu_id("generic_9x3").unwrap_or(2),
                "Minecart with Chest",
            ),
        };
        player.open_window = Some(OpenWindow {
            window_id,
            kind,
            state_id: 0,
            slots: v.slots.clone(),
            pos: None,
            dim: Some(v.dim),
            vehicle: Some(vehicle_id),
            rename: String::new(),
        });
        player.send_cb(&cb::OpenScreen {
            window_id,
            inventory_type: menu,
            title: crate::text::plain_text_nbt(title),
        });
        self.players.insert(*uuid, player);
        self.send_window_content(uuid);
    }

    /// Breaks a vehicle: dismounts the rider, drops the vehicle item plus stored contents.
    pub fn break_vehicle(&mut self, id: i32) {
        let Some(v) = self.vehicles.remove(&id) else {
            return;
        };
        if let Some(uid) = v.passenger {
            if let Some(player) = self.players.get_mut(&uid) {
                player.y += 0.5;
                player.on_ground = false;
            }
            let packet = encode(&cb::SetPassengers {
                entity_id: id,
                passengers: Vec::new(),
            });
            for player in self.players.values() {
                if player.known_entities.contains(&id) {
                    let _ = player.send(packet.clone());
                }
            }
        }
        // Close storage windows viewing this vehicle.
        let viewers: Vec<(Uuid, i32)> = self
            .players
            .values()
            .filter_map(|p| {
                p.open_window
                    .as_ref()
                    .filter(|w| w.vehicle == Some(id))
                    .map(|w| (p.uuid, w.window_id))
            })
            .collect();
        for (uid, window_id) in viewers {
            self.handle_container_close(&uid, window_id);
        }
        self.spawn_item_entity(
            v.dim,
            v.x,
            v.y + 0.2,
            v.z,
            ItemStack::new(v.item_id, 1),
            0.0,
            0.2,
            0.0,
            10,
        );
        for stack in v.slots {
            if !stack.is_empty() {
                self.spawn_item_entity(v.dim, v.x, v.y + 0.2, v.z, stack, 0.0, 0.2, 0.0, 10);
            }
        }
        self.play_world_sound("entity.item.break", 4, v.x, v.y, v.z, 0.8, 1.0);
        let remove = encode(&cb::RemoveEntities {
            entity_ids: vec![id],
        });
        for player in self.players.values_mut() {
            if player.known_entities.remove(&id) {
                let _ = player.send(remove.clone());
            }
        }
    }

    /// Ticks every vehicle: passenger sync, hopper minecart transfers, boat buoyancy,
    /// powered rail boosts and movement broadcasts.
    pub fn tick_vehicles(&mut self) {
        let ids: Vec<i32> = self.vehicles.keys().copied().collect();
        for id in ids {
            let Some(v) = self.vehicles.get(&id).cloned() else {
                continue;
            };
            // Drop invalid passengers (disconnected or dead).
            if let Some(uid) = v.passenger {
                let valid = self
                    .players
                    .get(&uid)
                    .is_some_and(|p| !p.dead && p.dim == v.dim);
                if !valid {
                    if let Some(vehicle) = self.vehicles.get_mut(&id) {
                        vehicle.passenger = None;
                    }
                    self.broadcast_vehicle_passengers(id);
                }
            }
            // Hopper minecart: suck items above and push into the container below.
            if v.kind == VehicleKind::HopperMinecart {
                let ready = match self.vehicles.get_mut(&id) {
                    Some(vehicle) => {
                        if vehicle.cooldown > 0 {
                            vehicle.cooldown -= 1;
                            false
                        } else {
                            vehicle.cooldown = 8;
                            true
                        }
                    }
                    None => false,
                };
                if ready {
                    self.tick_hopper_minecart(id);
                }
            }
            // Powered rails push ridden minecarts along their axis.
            let passenger = self
                .vehicles
                .get(&id)
                .and_then(|vehicle| vehicle.passenger);
            if let Some(uid) = passenger {
                if !v.kind.is_boat() {
                    let rail_y = (v.y - 0.05).floor() as i32;
                    let bp = BlockPos::new(v.x.floor() as i32, rail_y, v.z.floor() as i32);
                    let state = self.world.get_block(v.dim, bp.x, bp.y, bp.z);
                    if data::block_name(state) == "powered_rail" {
                        let shape = data::state_property(state, "shape").unwrap_or("north_south");
                        let east_west = shape.starts_with("east_west");
                        let yaw_rad = f64::from(v.yaw).to_radians();
                        let (fx, fz) = (-yaw_rad.sin(), yaw_rad.cos());
                        let sign = if east_west {
                            if fx >= 0.0 { 1.0 } else { -1.0 }
                        } else if fz >= 0.0 {
                            1.0
                        } else {
                            -1.0
                        };
                        let (nx, nz) = if east_west {
                            (v.x + sign * 0.06, v.z)
                        } else {
                            (v.x, v.z + sign * 0.06)
                        };
                        let new_yaw = if east_west {
                            if sign > 0.0 { -90.0 } else { 90.0 }
                        } else if sign > 0.0 {
                            0.0
                        } else {
                            180.0
                        };
                        if let Some(vehicle) = self.vehicles.get_mut(&id) {
                            vehicle.x = nx;
                            vehicle.z = nz;
                            vehicle.y = f64::from(bp.y) + 0.12;
                            vehicle.yaw = new_yaw;
                            vehicle.vx = sign * 0.06 * if east_west { 1.0 } else { 0.0 };
                            vehicle.vz = sign * 0.06 * if east_west { 0.0 } else { 1.0 };
                        }
                        if let Some(player) = self.players.get_mut(&uid) {
                            player.x = nx;
                            player.z = nz;
                            player.y = f64::from(bp.y) + 0.12;
                            player.yaw = new_yaw;
                        }
                        player_send_vehicle_move(self, &uid, nx, f64::from(bp.y) + 0.12, nz, new_yaw);
                    }
                } else {
                    // Boats stay level with the water surface they float in.
                    let bp = BlockPos::new(
                        v.x.floor() as i32,
                        v.y.floor() as i32,
                        v.z.floor() as i32,
                    );
                    let state = self.world.get_block(v.dim, bp.x, bp.y, bp.z);
                    if data::is_liquid(state) {
                        let target_y = f64::from(bp.y) + 0.45;
                        if let Some(vehicle) = self.vehicles.get_mut(&id) {
                            vehicle.y += (target_y - vehicle.y) * 0.25;
                        }
                    }
                }
            } else if v.kind.is_boat() {
                let bp = BlockPos::new(v.x.floor() as i32, v.y.floor() as i32, v.z.floor() as i32);
                let state = self.world.get_block(v.dim, bp.x, bp.y, bp.z);
                if data::is_liquid(state) {
                    let target_y = f64::from(bp.y) + 0.45;
                    if let Some(vehicle) = self.vehicles.get_mut(&id) {
                        vehicle.y += (target_y - vehicle.y) * 0.25;
                        vehicle.vx *= 0.8;
                        vehicle.vz *= 0.8;
                    }
                }
            }
            // Keep the rider's server-side position in sync for chunk streaming.
            if let Some(uid) = self.vehicles.get(&id).and_then(|vehicle| vehicle.passenger) {
                if let Some(vehicle) = self.vehicles.get(&id) {
                    let (vx, vy, vz, vyaw, vpitch) =
                        (vehicle.x, vehicle.y, vehicle.z, vehicle.yaw, vehicle.pitch);
                    if let Some(player) = self.players.get_mut(&uid) {
                        player.x = vx;
                        player.y = vy;
                        player.z = vz;
                        player.yaw = vyaw;
                        player.pitch = vpitch;
                    }
                }
            }
            // Broadcast movement to tracking players when the vehicle moved.
            let moved = self.vehicles.get(&id).is_some_and(|vehicle| {
                (vehicle.x - vehicle.last_x).abs() > 1.0e-4
                    || (vehicle.y - vehicle.last_y).abs() > 1.0e-4
                    || (vehicle.z - vehicle.last_z).abs() > 1.0e-4
                    || (vehicle.yaw - vehicle.last_yaw).abs() > 0.01
            });
            if moved {
                if let Some(vehicle) = self.vehicles.get_mut(&id) {
                    vehicle.last_x = vehicle.x;
                    vehicle.last_y = vehicle.y;
                    vehicle.last_z = vehicle.z;
                    vehicle.last_yaw = vehicle.yaw;
                }
                self.send_vehicle_teleport(id);
            }
        }
    }

    fn tick_hopper_minecart(&mut self, id: i32) {
        let Some(v) = self.vehicles.get(&id).cloned() else {
            return;
        };
        let mut changed = false;
        // Suck the nearest dropped item entity within the pickup box above the cart.
        let mut nearest: Option<(i32, f64)> = None;
        for item in self.dropped_items.values() {
            if item.dim != v.dim {
                continue;
            }
            let dx = item.x - v.x;
            let dz = item.z - v.z;
            let dy = item.y - v.y;
            if dx * dx + dz * dz <= 1.0 && (-0.6..=1.8).contains(&dy) {
                let dist = dx * dx + dz * dz;
                if nearest.is_none_or(|(_, best)| dist < best) {
                    nearest = Some((item.id, dist));
                }
            }
        }
        let mut collected: Option<i32> = None;
        if let Some((item_id, _)) = nearest {
            let mut remaining = 0;
            if let Some(vehicle) = self.vehicles.get_mut(&id) {
                if let Some(item) = self.dropped_items.get_mut(&item_id) {
                    let max = crate::containers::max_stack_for(&item.stack);
                    for slot in vehicle.slots.iter_mut() {
                        if slot.is_empty() || !slot.same_kind(&item.stack) || slot.count >= max {
                            continue;
                        }
                        let moved = (max - slot.count).min(item.stack.count);
                        slot.count += moved;
                        item.stack.count -= moved;
                        changed = true;
                        if item.stack.count <= 0 {
                            break;
                        }
                    }
                    if item.stack.count > 0 {
                        for slot in vehicle.slots.iter_mut() {
                            if !slot.is_empty() {
                                continue;
                            }
                            let moved = max.min(item.stack.count);
                            let mut placed = item.stack.clone();
                            placed.count = moved;
                            *slot = placed;
                            item.stack.count -= moved;
                            changed = true;
                            if item.stack.count <= 0 {
                                break;
                            }
                        }
                    }
                    remaining = item.stack.count;
                }
            }
            if remaining <= 0 && self.dropped_items.contains_key(&item_id) {
                self.dropped_items.remove(&item_id);
                collected = Some(item_id);
            }
        }
        if let Some(item_id) = collected {
            let remove = encode(&cb::RemoveEntities {
                entity_ids: vec![item_id],
            });
            for player in self.players.values_mut() {
                if player.known_entities.remove(&item_id) {
                    let _ = player.send(remove.clone());
                }
            }
        }
        // Push one item into the container block below the cart.
        let below = BlockPos::new(
            v.x.floor() as i32,
            (v.y - 0.05).floor() as i32 - 1,
            v.z.floor() as i32,
        );
        let mut slots = self.vehicles.get(&id).map(|vehicle| vehicle.slots.clone()).unwrap_or_default();
        for i in 0..slots.len() {
            if slots[i].is_empty() {
                continue;
            }
            let mut one = slots[i].clone();
            one.count = 1;
            if crate::hopper::push_into_block(self, v.dim, below, &mut one) {
                slots[i].count -= 1;
                if slots[i].count <= 0 {
                    slots[i] = ItemStack::EMPTY;
                }
                if let Some(vehicle) = self.vehicles.get_mut(&id) {
                    vehicle.slots = slots.clone();
                }
                changed = true;
                break;
            }
        }
        if changed {
            let viewers: Vec<Uuid> = self
                .players
                .values()
                .filter_map(|p| {
                    p.open_window
                        .as_ref()
                        .filter(|w| w.vehicle == Some(id))
                        .map(|_| p.uuid)
                })
                .collect();
            let slots = self
                .vehicles
                .get(&id)
                .map(|vehicle| vehicle.slots.clone())
                .unwrap_or_default();
            for uid in viewers {
                if let Some(player) = self.players.get_mut(&uid) {
                    if let Some(window) = player.open_window.as_mut() {
                        window.slots = slots.clone();
                    }
                }
                self.send_window_content(&uid);
            }
        }
    }
}

/// Player inventory can be accessed by callers via `Player`; this helper sends a
/// server-side vehicle transform correction to the riding player.
fn player_send_vehicle_move(game: &Game, uuid: &Uuid, x: f64, y: f64, z: f64, yaw: f32) {
    if let Some(player) = game.players.get(uuid) {
        player.send_cb(&cb::VehicleMove {
            x,
            y,
            z,
            yaw,
            pitch: player.pitch,
        });
    }
}

/// Network entity type id for a vehicle.
pub fn vehicle_entity_type(kind: VehicleKind, item_id: i32) -> i32 {
    let name = match kind {
        VehicleKind::Minecart => "minecart",
        VehicleKind::ChestMinecart => "chest_minecart",
        VehicleKind::HopperMinecart => "hopper_minecart",
        VehicleKind::Boat | VehicleKind::ChestBoat => {
            data::item_name(item_id).unwrap_or("oak_boat")
        }
    };
    data::entity_type_id(name)
        .or_else(|| data::entity_type_id("oak_boat"))
        .unwrap_or(85)
}
