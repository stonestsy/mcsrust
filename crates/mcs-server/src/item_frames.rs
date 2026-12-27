//! Item frames: mountable entities attached to a block face holding one item stack, with
//! placement, rotation, item insertion, breaking drops and entity tracking snapshots.

use mcs_data as data;
use mcs_protocol::packet::encode;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::play::sb::{ItemStack, UseEntity};
use mcs_protocol::BlockPos;
use mcs_world::{ChunkPos, DimensionKind};
use uuid::Uuid;

use crate::game::{alloc_entity_id, Game, GameMode};

#[derive(Debug, Clone)]
pub struct ItemFrame {
    pub id: i32,
    pub uuid: Uuid,
    pub dim: DimensionKind,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// Facing direction id: 0 down, 1 up, 2 north, 3 south, 4 west, 5 east.
    pub facing: i32,
    /// Block the frame is attached to.
    pub block_pos: BlockPos,
    pub item: ItemStack,
    pub rotation: i32,
    pub glow: bool,
}

/// Immutable view of an item frame used by entity tracking.
#[derive(Debug, Clone)]
pub struct ItemFrameSnapshot {
    pub id: i32,
    pub uuid: Uuid,
    pub dim: DimensionKind,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub facing: i32,
    pub item: ItemStack,
    pub rotation: i32,
    pub glow: bool,
}

impl Game {
    /// Spawns an item frame attached to `location` on the clicked face `direction`.
    pub fn place_item_frame(
        &mut self,
        dim: DimensionKind,
        location: BlockPos,
        direction: i32,
        glow: bool,
    ) -> bool {
        let (ox, oy, oz) = match direction {
            0 => (0, -1, 0),
            1 => (0, 1, 0),
            2 => (0, 0, -1),
            3 => (0, 0, 1),
            4 => (-1, 0, 0),
            _ => (1, 0, 0),
        };
        let facing = direction.clamp(0, 5);
        let target = location.offset(ox, oy, oz);
        let info = self.world.info(dim).clone();
        if target.y < info.min_y || target.y > info.max_y() {
            return false;
        }
        self.world
            .ensure_chunk(dim, ChunkPos::from_block(target.x, target.z));
        let existing = self.world.get_block(dim, target.x, target.y, target.z);
        if !data::is_air(existing) {
            return false;
        }
        if self.item_frames.values().any(|f| {
            f.dim == dim
                && BlockPos::new(
                    f.x.floor() as i32,
                    f.y.floor() as i32,
                    f.z.floor() as i32,
                ) == target
        }) {
            return false;
        }
        let id = alloc_entity_id();
        let x = f64::from(target.x) + 0.5 - f64::from(ox) * 0.46875;
        let y = f64::from(target.y) + 0.5 - f64::from(oy) * 0.46875;
        let z = f64::from(target.z) + 0.5 - f64::from(oz) * 0.46875;
        let frame = ItemFrame {
            id,
            uuid: Uuid::from_u128((u128::from(id as u32) << 64) | 0x4d43_5352_4652_414d),
            dim,
            x,
            y,
            z,
            facing,
            block_pos: location,
            item: ItemStack::EMPTY,
            rotation: 0,
            glow,
        };
        self.item_frames.insert(id, frame);
        self.play_world_sound(
            if glow {
                "entity.glow_item_frame.place"
            } else {
                "entity.item_frame.place"
            },
            4,
            x,
            y,
            z,
            1.0,
            1.0,
        );
        true
    }

    pub fn item_frame_snapshots(&self) -> Vec<ItemFrameSnapshot> {
        self.item_frames
            .values()
            .map(|f| ItemFrameSnapshot {
                id: f.id,
                uuid: f.uuid,
                dim: f.dim,
                x: f.x,
                y: f.y,
                z: f.z,
                facing: f.facing,
                item: f.item.clone(),
                rotation: f.rotation,
                glow: f.glow,
            })
            .collect()
    }

    fn send_frame_metadata(&self, id: i32) {
        let Some(frame) = self.item_frames.get(&id) else {
            return;
        };
        let packet = encode(&cb::EntityMetadata::item_frame(id, &frame.item, frame.rotation));
        for player in self.players.values() {
            if player.known_entities.contains(&id) {
                let _ = player.send(packet.clone());
            }
        }
    }

    /// Handles right-clicking an item frame: insert a held item or rotate the frame.
    pub fn handle_use_entity(&mut self, uuid: &Uuid, packet: &UseEntity) {
        if packet.hand != 0 {
            return;
        }
        let Some(frame) = self.item_frames.get(&packet.target).cloned() else {
            self.vehicle_use_entity(uuid, packet);
            crate::merchant::handle_use_entity(self, uuid, packet);
            return;
        };
        let Some((dim, px, py, pz, held, dead)) = self.players.get(uuid).map(|p| {
            (p.dim, p.x, p.y, p.z, p.held_item(), p.dead)
        }) else {
            return;
        };
        if dead || dim != frame.dim {
            return;
        }
        let dx = frame.x - px;
        let dy = frame.y - (py + 1.0);
        let dz = frame.z - pz;
        if dx * dx + dy * dy + dz * dz > 6.0 * 6.0 {
            return;
        }
        let mut changed = false;
        let mut sound = "";
        if frame.item.is_empty() && !held.is_empty() {
            let mut one = held.clone();
            one.count = 1;
            if let Some(f) = self.item_frames.get_mut(&packet.target) {
                f.item = one;
                f.rotation = 0;
            }
            crate::ticking::consume_held_item(self, uuid);
            sound = if frame.glow {
                "entity.glow_item_frame.add_item"
            } else {
                "entity.item_frame.add_item"
            };
            changed = true;
        } else if !frame.item.is_empty() {
            if let Some(f) = self.item_frames.get_mut(&packet.target) {
                f.rotation = (f.rotation + 1).rem_euclid(8);
            }
            sound = if frame.glow {
                "entity.glow_item_frame.rotate_item"
            } else {
                "entity.item_frame.rotate_item"
            };
            changed = true;
        }
        if changed {
            self.send_frame_metadata(packet.target);
            self.play_world_sound(sound, 4, frame.x, frame.y, frame.z, 1.0, 1.0);
        }
    }

    /// Breaks an item frame, dropping the frame and its held item as item entities.
    pub fn break_item_frame(&mut self, id: i32) {
        let Some(frame) = self.item_frames.remove(&id) else {
            return;
        };
        if !frame.item.is_empty() {
            self.spawn_item_entity(
                frame.dim,
                frame.x,
                frame.y,
                frame.z,
                frame.item.clone(),
                0.0,
                0.2,
                0.0,
                10,
            );
        }
        let frame_item = if frame.glow {
            "glow_item_frame"
        } else {
            "item_frame"
        };
        if let Some(item_id) = data::item_id(frame_item) {
            self.spawn_item_entity(
                frame.dim,
                frame.x,
                frame.y,
                frame.z,
                ItemStack::new(item_id, 1),
                0.0,
                0.25,
                0.0,
                10,
            );
        }
        self.play_world_sound(
            if frame.glow {
                "entity.glow_item_frame.break"
            } else {
                "entity.item_frame.break"
            },
            4,
            frame.x,
            frame.y,
            frame.z,
            1.0,
            1.0,
        );
        let remove = encode(&cb::RemoveEntities {
            entity_ids: vec![id],
        });
        for player in self.players.values_mut() {
            if player.known_entities.remove(&id) {
                let _ = player.send(remove.clone());
            }
        }
    }

    /// Drops and removes every item frame attached to a block that was just broken.
    pub fn break_item_frames_on_block(&mut self, dim: DimensionKind, block_pos: BlockPos) {
        let ids: Vec<i32> = self
            .item_frames
            .values()
            .filter(|f| f.dim == dim && f.block_pos == block_pos)
            .map(|f| f.id)
            .collect();
        for id in ids {
            self.break_item_frame(id);
        }
    }
}

/// Whether a held item id is an item frame item (`game_mode` kept for API symmetry).
pub fn is_item_frame_item(item_id: i32) -> Option<bool> {
    match data::item_name(item_id)? {
        "item_frame" => Some(false),
        "glow_item_frame" => Some(true),
        _ => None,
    }
}

/// Helper used by `handle_use_item_on`: consumes the held frame item unless creative.
pub fn consume_frame_item(game: &mut Game, uuid: &Uuid, game_mode: i32) {
    if game_mode != GameMode::Creative.as_i32() {
        crate::ticking::consume_held_item(game, uuid);
    }
}
