//! Paintings: wall-mounted painting entities with placement, breaking drops, entity
//! tracking snapshots and removal when their supporting block is broken.

use mcs_data as data;
use mcs_protocol::packet::encode;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::play::sb::ItemStack;
use mcs_protocol::BlockPos;
use mcs_world::{ChunkPos, DimensionKind};
use uuid::Uuid;

use crate::game::{alloc_entity_id, Game, GameMode};

#[derive(Debug, Clone)]
pub struct Painting {
    pub id: i32,
    pub uuid: Uuid,
    pub dim: DimensionKind,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// Facing direction id: 0 down, 1 up, 2 north, 3 south, 4 west, 5 east.
    pub facing: i32,
    /// Block the painting is attached to.
    pub block_pos: BlockPos,
    /// Painting variant registry id (`minecraft:painting_variant`).
    pub variant: i32,
}

/// Immutable view of a painting used by entity tracking.
#[derive(Debug, Clone)]
pub struct PaintingSnapshot {
    pub id: i32,
    pub uuid: Uuid,
    pub dim: DimensionKind,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub facing: i32,
    pub variant: i32,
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

impl Game {
    /// Places a 1x1 painting on the horizontal wall face `direction` of `location`.
    pub fn place_painting(&mut self, dim: DimensionKind, location: BlockPos, direction: i32) -> bool {
        if !(2..=5).contains(&direction) {
            return false;
        }
        let (ox, oy, oz) = face_offset(direction);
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
        if self.paintings.values().any(|p| {
            p.dim == dim
                && BlockPos::new(
                    p.x.floor() as i32,
                    p.y.floor() as i32,
                    p.z.floor() as i32,
                ) == target
        }) {
            return false;
        }
        let id = alloc_entity_id();
        let x = f64::from(target.x) + 0.5 - f64::from(ox) * 0.46875;
        let y = f64::from(target.y) + 0.5;
        let z = f64::from(target.z) + 0.5 - f64::from(oz) * 0.46875;
        let variant = data::registry_id("painting_variant", "kebab").unwrap_or(0);
        let painting = Painting {
            id,
            uuid: Uuid::from_u128((u128::from(id as u32) << 64) | 0x4d43_5352_5041_4e54),
            dim,
            x,
            y,
            z,
            facing: direction,
            block_pos: location,
            variant,
        };
        self.paintings.insert(id, painting);
        self.play_world_sound("entity.painting.place", 4, x, y, z, 1.0, 1.0);
        true
    }

    pub fn painting_snapshots(&self) -> Vec<PaintingSnapshot> {
        self.paintings
            .values()
            .map(|p| PaintingSnapshot {
                id: p.id,
                uuid: p.uuid,
                dim: p.dim,
                x: p.x,
                y: p.y,
                z: p.z,
                facing: p.facing,
                variant: p.variant,
            })
            .collect()
    }

    /// Breaks a painting, dropping the painting item and removing it for viewers.
    pub fn break_painting(&mut self, id: i32) {
        let Some(painting) = self.paintings.remove(&id) else {
            return;
        };
        if let Some(item_id) = data::item_id("painting") {
            self.spawn_item_entity(
                painting.dim,
                painting.x,
                painting.y,
                painting.z,
                ItemStack::new(item_id, 1),
                0.0,
                0.2,
                0.0,
                10,
            );
        }
        self.play_world_sound(
            "entity.painting.break",
            4,
            painting.x,
            painting.y,
            painting.z,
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

    /// Removes and drops every painting attached to a block that was just broken.
    pub fn break_paintings_on_block(&mut self, dim: DimensionKind, block_pos: BlockPos) {
        let ids: Vec<i32> = self
            .paintings
            .values()
            .filter(|p| p.dim == dim && p.block_pos == block_pos)
            .map(|p| p.id)
            .collect();
        for id in ids {
            self.break_painting(id);
        }
    }
}

/// Whether an item id is a painting item.
pub fn is_painting_item(item_id: i32) -> bool {
    data::item_name(item_id) == Some("painting")
}

/// Consumes the held painting item unless the player is in creative mode.
pub fn consume_painting_item(game: &mut Game, uuid: &Uuid, game_mode: i32) {
    if game_mode != GameMode::Creative.as_i32() {
        crate::ticking::consume_held_item(game, uuid);
    }
}
