//! Dispensers and droppers: 9-slot container block entities triggered by redstone, with
//! projectile/fluid/TNT dispensing, dropper container transfer, window handling and NBT
//! persistence.

use mcs_data as data;
use mcs_nbt::Tag;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::play::sb::ItemStack;
use mcs_protocol::BlockPos;
use mcs_world::{ChunkPos, DimensionKind};
use uuid::Uuid;

use crate::block_entities::{slots_from_nbt, slots_to_list};
use crate::game::{Game, Player};
use crate::projectiles::{ProjectileKind, ProjectileSpec};

pub const DISPENSER_SLOTS: usize = 9;

/// Live state of a dispenser or dropper.
#[derive(Debug, Clone)]
pub struct DispenserState {
    pub slots: [ItemStack; DISPENSER_SLOTS],
}

impl Default for DispenserState {
    fn default() -> Self {
        DispenserState {
            slots: std::array::from_fn(|_| ItemStack::EMPTY),
        }
    }
}

pub fn dispenser_nbt(pos: BlockPos, state: &DispenserState, type_name: &str) -> Tag {
    Tag::compound(vec![
        (
            "id".to_string(),
            Tag::String(format!("minecraft:{type_name}")),
        ),
        ("x".to_string(), Tag::Int(pos.x)),
        ("y".to_string(), Tag::Int(pos.y)),
        ("z".to_string(), Tag::Int(pos.z)),
        ("Items".to_string(), slots_to_list(&state.slots)),
    ])
}

pub fn dispenser_from_nbt(nbt: &Tag) -> DispenserState {
    let mut state = DispenserState::default();
    for (i, item) in slots_from_nbt(nbt, DISPENSER_SLOTS).into_iter().enumerate() {
        state.slots[i] = item;
    }
    state
}

fn facing_offset(facing: &str) -> (i32, i32, i32) {
    match facing {
        "down" => (0, -1, 0),
        "north" => (0, 0, -1),
        "south" => (0, 0, 1),
        "west" => (-1, 0, 0),
        "east" => (1, 0, 0),
        "up" => (0, 1, 0),
        _ => (0, -1, 0),
    }
}

impl Game {
    fn dispenser_block_name(&mut self, dim: DimensionKind, pos: BlockPos) -> &'static str {
        let state = self.world.get_block(dim, pos.x, pos.y, pos.z);
        if data::block_name(state) == "dropper" {
            "dropper"
        } else {
            "dispenser"
        }
    }

    /// Loads a dispenser/dropper state from cache or block entity and ensures it is cached.
    pub fn ensure_dispenser(&mut self, dim: DimensionKind, pos: BlockPos) -> DispenserState {
        if let Some(state) = self.dispensers.get(&(dim, pos)) {
            return state.clone();
        }
        self.world
            .ensure_chunk(dim, ChunkPos::from_block(pos.x, pos.z));
        let state = self
            .world
            .block_entity(dim, pos.x, pos.y, pos.z)
            .map(|be| dispenser_from_nbt(&be.nbt))
            .unwrap_or_default();
        self.dispensers.insert((dim, pos), state.clone());
        let type_name = self.dispenser_block_name(dim, pos);
        let nbt = dispenser_nbt(pos, &state, type_name);
        self.world.set_block_entity(dim, type_name, nbt);
        state
    }

    /// Writes a dispenser/dropper state to the chunk block entity and runtime cache.
    pub fn store_dispenser(&mut self, dim: DimensionKind, pos: BlockPos, state: &DispenserState) {
        self.dispensers.insert((dim, pos), state.clone());
        let type_name = self.dispenser_block_name(dim, pos);
        let nbt = dispenser_nbt(pos, state, type_name);
        self.world.set_block_entity(dim, type_name, nbt);
    }

    /// Opens the 9-slot dispenser/dropper window for a player.
    pub fn open_dispenser(&mut self, uuid: &Uuid, dim: DimensionKind, pos: BlockPos) {
        let state = self.ensure_dispenser(dim, pos);
        let is_dropper = self.dispenser_block_name(dim, pos) == "dropper";
        let Some(mut player) = self.players.remove(uuid) else {
            return;
        };
        if player.dead {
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
        player.open_window = Some(crate::containers::OpenWindow {
            window_id,
            kind: crate::containers::WindowKind::Dispenser,
            state_id: 0,
            slots: state.slots.to_vec(),
            pos: Some(pos),
            dim: Some(dim),
            vehicle: None,
            rename: String::new(),
        });
        let title = if is_dropper { "Dropper" } else { "Dispenser" };
        player.send_cb(&cb::OpenScreen {
            window_id,
            inventory_type: data::menu_id("generic_9x3").unwrap_or(2),
            title: crate::text::plain_text_nbt(title),
        });
        self.players.insert(*uuid, player);
        self.send_window_content(uuid);
    }

    /// Copies a dispenser window's 9 container slots back into the block entity.
    pub fn apply_dispenser_click(
        &mut self,
        player: &mut Player,
        dim: DimensionKind,
        pos: BlockPos,
        window_id: i32,
    ) {
        let Some(window) = player.open_window.as_ref() else {
            return;
        };
        if window.window_id != window_id || window.slots.len() < DISPENSER_SLOTS {
            return;
        }
        let mut state = DispenserState::default();
        for i in 0..DISPENSER_SLOTS {
            state.slots[i] = window.slots[i].clone();
        }
        self.store_dispenser(dim, pos, &state);
    }

    /// Drops all items held by a broken dispenser/dropper back to the player.
    pub fn drop_dispenser_contents(&mut self, dim: DimensionKind, pos: BlockPos, uuid: &Uuid) {
        let state = self
            .dispensers
            .remove(&(dim, pos))
            .or_else(|| {
                self.world
                    .block_entity(dim, pos.x, pos.y, pos.z)
                    .map(|be| dispenser_from_nbt(&be.nbt))
            })
            .unwrap_or_default();
        if let Some(player) = self.players.get_mut(uuid) {
            for stack in state.slots {
                if !stack.is_empty() {
                    let _ = crate::containers::insert_item_into_inventory(&mut player.inventory, stack);
                }
            }
        }
        self.send_window_content(uuid);
    }

    /// Triggers a dispenser or dropper (on the rising edge of redstone power).
    pub fn trigger_dispenser(&mut self, dim: DimensionKind, pos: BlockPos, dropper: bool) {
        let block_state = self.world.get_block(dim, pos.x, pos.y, pos.z);
        let facing = data::state_property(block_state, "facing").unwrap_or("down");
        let (fx, fy, fz) = facing_offset(facing);
        let front = pos.offset(fx, fy, fz);
        let center = (
            f64::from(pos.x) + 0.5 + f64::from(fx) * 0.7,
            f64::from(pos.y) + 0.5 + f64::from(fy) * 0.7,
            f64::from(pos.z) + 0.5 + f64::from(fz) * 0.7,
        );
        let mut state = self.ensure_dispenser(dim, pos);
        let Some(slot_idx) = state.slots.iter().position(|s| !s.is_empty()) else {
            self.play_world_sound(
                "block.dispenser.fail",
                4,
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
                1.0,
                1.0,
            );
            return;
        };
        let one = {
            let mut item = state.slots[slot_idx].clone();
            item.count = 1;
            item
        };
        let item_name = data::item_name(one.item_id).unwrap_or("").to_string();
        let mut success = false;
        let mut replacement: Option<ItemStack> = None;

        if dropper {
            let mut to_push = one.clone();
            if crate::hopper::push_into_block(self, dim, front, &mut to_push) {
                success = true;
            } else {
                self.spawn_item_entity(
                    dim,
                    center.0,
                    center.1,
                    center.2,
                    to_push,
                    f64::from(fx) * 0.3,
                    0.2,
                    f64::from(fz) * 0.3,
                    10,
                );
                success = true;
            }
        } else {
            match item_name.as_str() {
                "arrow" | "spectral_arrow" => {
                    let kind = if item_name == "spectral_arrow" {
                        ProjectileKind::SpectralArrow
                    } else {
                        ProjectileKind::Arrow
                    };
                    self.spawn_projectile(ProjectileSpec {
                        dim,
                        kind,
                        owner: None,
                        owner_name: "Dispenser".to_string(),
                        x: center.0,
                        y: center.1,
                        z: center.2,
                        vx: f64::from(fx) * 2.0,
                        vy: f64::from(fy) * 2.0,
                        vz: f64::from(fz) * 2.0,
                        damage: 4.0,
                        crit: false,
                        potion_effects: Vec::new(),
                        pickup_delay: 10,
                    });
                    success = true;
                }
                "snowball" | "egg" | "ender_pearl" | "splash_potion" | "lingering_potion" => {
                    let kind = match item_name.as_str() {
                        "snowball" => ProjectileKind::Snowball,
                        "egg" => ProjectileKind::Egg,
                        "ender_pearl" => ProjectileKind::EnderPearl,
                        "splash_potion" => ProjectileKind::SplashPotion,
                        _ => ProjectileKind::LingeringPotion,
                    };
                    let potion_effects = if matches!(
                        kind,
                        ProjectileKind::SplashPotion | ProjectileKind::LingeringPotion
                    ) {
                        one.potion_effects.clone()
                    } else {
                        Vec::new()
                    };
                    self.spawn_projectile(ProjectileSpec {
                        dim,
                        kind,
                        owner: None,
                        owner_name: "Dispenser".to_string(),
                        x: center.0,
                        y: center.1,
                        z: center.2,
                        vx: f64::from(fx) * 1.4,
                        vy: f64::from(fy) * 1.4,
                        vz: f64::from(fz) * 1.4,
                        damage: 0.0,
                        crit: false,
                        potion_effects,
                        pickup_delay: 10,
                    });
                    success = true;
                }
                "tnt" => {
                    let existing = self.world.get_block(dim, front.x, front.y, front.z);
                    if data::is_air(existing) {
                        if let Some(tnt_state) = data::default_state("tnt") {
                            if self.set_block_and_broadcast(dim, front, tnt_state, None)
                                && crate::redstone::prime_tnt_silent(self, dim, front, 80)
                            {
                                success = true;
                            }
                        }
                    }
                }
                "water_bucket" | "lava_bucket" => {
                    let existing = self.world.get_block(dim, front.x, front.y, front.z);
                    if data::is_air(existing) {
                        let fluid = if item_name == "water_bucket" {
                            "water"
                        } else {
                            "lava"
                        };
                        if let Some(fluid_state) = data::default_state(fluid) {
                            if self.set_block_and_broadcast(dim, front, fluid_state, None) {
                                success = true;
                                replacement = data::item_id("bucket").map(|id| ItemStack::new(id, 1));
                            }
                        }
                    }
                }
                _ => {
                    self.spawn_item_entity(
                        dim,
                        center.0,
                        center.1,
                        center.2,
                        one.clone(),
                        f64::from(fx) * 0.3,
                        0.2,
                        f64::from(fz) * 0.3,
                        10,
                    );
                    success = true;
                }
            }
        }

        if !success {
            self.play_world_sound(
                "block.dispenser.fail",
                4,
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
                1.0,
                1.0,
            );
            return;
        }
        if let Some(item) = replacement {
            state.slots[slot_idx] = item;
        } else {
            state.slots[slot_idx].count -= 1;
            if state.slots[slot_idx].count <= 0 {
                state.slots[slot_idx] = ItemStack::EMPTY;
            }
        }
        self.store_dispenser(dim, pos, &state);
        self.play_world_sound(
            "block.dispenser.dispense",
            4,
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
            1.0,
            1.0,
        );
        // Keep any open dispenser window in sync with the triggered state.
        let uuids: Vec<Uuid> = self
            .players
            .values()
            .filter(|p| {
                p.open_window.as_ref().is_some_and(|w| {
                    w.kind == crate::containers::WindowKind::Dispenser
                        && w.dim == Some(dim)
                        && w.pos == Some(pos)
                })
            })
            .map(|p| p.uuid)
            .collect();
        for uuid in uuids {
            if let Some(p) = self.players.get_mut(&uuid) {
                if let Some(w) = p.open_window.as_mut() {
                    w.slots = state.slots.to_vec();
                }
            }
            self.send_window_content(&uuid);
        }
    }
}
