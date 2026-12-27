//! Furnaces: smelting recipes, fuel values, burn/cook ticking, block entity persistence and
//! window synchronisation.

use mcs_data as data;
use mcs_nbt::Tag;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::play::sb::ItemStack;
use mcs_protocol::BlockPos;
use mcs_world::{ChunkPos, DimensionKind};
use uuid::Uuid;

use crate::block_entities::{nbt_i32, slots_from_nbt, slots_to_list};
use crate::game::{Game, Player};

/// One furnace's live state: input, fuel and output slots plus burn/cook timers.
#[derive(Debug, Clone)]
pub struct FurnaceState {
    pub slots: [ItemStack; 3],
    pub burn_time: i32,
    pub burn_total: i32,
    pub cook_time: i32,
    pub cook_total: i32,
    pub xp: f32,
}

impl Default for FurnaceState {
    fn default() -> Self {
        FurnaceState {
            slots: std::array::from_fn(|_| ItemStack::EMPTY),
            burn_time: 0,
            burn_total: 0,
            cook_time: 0,
            cook_total: 200,
            xp: 0.0,
        }
    }
}

/// Smelting result for an input item id, if it can be smelted.
pub fn smelt_result(item_id: i32) -> Option<i32> {
    let name = data::item_name(item_id)?;
    let output = match name {
        "raw_iron" | "iron_ore" | "deepslate_iron_ore" => "iron_ingot",
        "raw_gold" | "gold_ore" | "deepslate_gold_ore" => "gold_ingot",
        "raw_copper" | "copper_ore" | "deepslate_copper_ore" => "copper_ingot",
        "ancient_debris" => "netherite_scrap",
        "sand" | "red_sand" => "glass",
        "cobblestone" => "stone",
        "stone" => "smooth_stone",
        "cobbled_deepslate" => "deepslate",
        "deepslate" => "polished_deepslate",
        "clay_ball" => "brick",
        "clay" => "terracotta",
        "netherrack" => "nether_brick",
        "porkchop" => "cooked_porkchop",
        "beef" => "cooked_beef",
        "chicken" => "cooked_chicken",
        "mutton" => "cooked_mutton",
        "rabbit" => "cooked_rabbit",
        "cod" => "cooked_cod",
        "salmon" => "cooked_salmon",
        "potato" => "baked_potato",
        "kelp" => "dried_kelp",
        "cactus" => "green_dye",
        "sea_pickle" => "lime_dye",
        "chorus_fruit" => "popped_chorus_fruit",
        "wet_sponge" => "sponge",
        "iron_sword" | "iron_pickaxe" | "iron_axe" | "iron_shovel" | "iron_hoe"
        | "iron_helmet" | "iron_chestplate" | "iron_leggings" | "iron_boots" => "iron_nugget",
        "golden_sword" | "golden_pickaxe" | "golden_axe" | "golden_shovel" | "golden_hoe"
        | "golden_helmet" | "golden_chestplate" | "golden_leggings" | "golden_boots" => {
            "gold_nugget"
        }
        _ => {
            if name.ends_with("_log") || name.ends_with("_wood") || name.ends_with("_stem")
                || name.ends_with("_hyphae")
            {
                "charcoal"
            } else {
                return None;
            }
        }
    };
    data::item_id(output)
}

/// Furnace-like block kind: plain furnace, blast furnace or smoker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmeltKind {
    Furnace,
    BlastFurnace,
    Smoker,
}

impl SmeltKind {
    pub fn for_block(block_name: &str) -> SmeltKind {
        match block_name {
            "blast_furnace" => SmeltKind::BlastFurnace,
            "smoker" => SmeltKind::Smoker,
            _ => SmeltKind::Furnace,
        }
    }

    /// Cook time in ticks (blast furnace and smoker are twice as fast).
    pub fn cook_ticks(self) -> i32 {
        match self {
            SmeltKind::Furnace => 200,
            SmeltKind::BlastFurnace | SmeltKind::Smoker => 100,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            SmeltKind::Furnace => "Furnace",
            SmeltKind::BlastFurnace => "Blast Furnace",
            SmeltKind::Smoker => "Smoker",
        }
    }

    pub fn menu_name(self) -> &'static str {
        match self {
            SmeltKind::Furnace => "furnace",
            SmeltKind::BlastFurnace => "blast_furnace",
            SmeltKind::Smoker => "smoker",
        }
    }
}

fn is_smoker_food(name: &str) -> bool {
    matches!(
        name,
        "porkchop" | "beef" | "chicken" | "mutton" | "rabbit" | "cod" | "salmon" | "potato"
            | "kelp"
    )
}

fn is_blast_input(name: &str) -> bool {
    matches!(
        name,
        "raw_iron"
            | "iron_ore"
            | "deepslate_iron_ore"
            | "raw_gold"
            | "gold_ore"
            | "deepslate_gold_ore"
            | "raw_copper"
            | "copper_ore"
            | "deepslate_copper_ore"
            | "ancient_debris"
            | "iron_sword"
            | "iron_pickaxe"
            | "iron_axe"
            | "iron_shovel"
            | "iron_hoe"
            | "iron_helmet"
            | "iron_chestplate"
            | "iron_leggings"
            | "iron_boots"
            | "golden_sword"
            | "golden_pickaxe"
            | "golden_axe"
            | "golden_shovel"
            | "golden_hoe"
            | "golden_helmet"
            | "golden_chestplate"
            | "golden_leggings"
            | "golden_boots"
    )
}

/// Smelting result for a specific furnace kind (blast furnace only ores/metals, smoker only
/// food; plain furnace accepts every recipe).
pub fn smelt_result_for(kind: SmeltKind, item_id: i32) -> Option<i32> {
    let name = data::item_name(item_id)?;
    let allowed = match kind {
        SmeltKind::Furnace => true,
        SmeltKind::BlastFurnace => is_blast_input(name),
        SmeltKind::Smoker => is_smoker_food(name),
    };
    if !allowed {
        return None;
    }
    smelt_result(item_id)
}

/// Smelting experience granted when the output is taken.
pub fn smelt_xp(item_id: i32) -> f32 {
    let name = data::item_name(item_id).unwrap_or("");
    match name {
        "iron_ingot" | "copper_ingot" => 0.7,
        "gold_ingot" => 1.0,
        "netherite_scrap" | "diamond" | "emerald" => 2.0,
        "glass" | "stone" | "smooth_stone" | "deepslate" | "brick" | "terracotta"
        | "nether_brick" | "green_dye" | "lime_dye" | "sponge" | "dried_kelp" => 0.1,
        "cooked_porkchop" | "cooked_beef" | "cooked_chicken" | "cooked_mutton"
        | "cooked_rabbit" | "cooked_cod" | "cooked_salmon" | "baked_potato" | "charcoal" => 0.35,
        _ => 0.2,
    }
}

/// Burn time in ticks for a fuel item (0 = not a fuel).
pub fn fuel_ticks(item_id: i32) -> i32 {
    let Some(name) = data::item_name(item_id) else {
        return 0;
    };
    match name {
        "coal" | "charcoal" => 1600,
        "coal_block" => 16000,
        "lava_bucket" => 20000,
        "blaze_rod" => 2400,
        "dried_kelp_block" => 4001,
        "boat" | "chest_boat" => 1200,
        _ => {
            if name.ends_with("_boat") || name.ends_with("_chest_boat") {
                1200
            } else if name.ends_with("_planks")
                || name.ends_with("_log")
                || name.ends_with("_wood")
                || name.ends_with("_stem")
                || name.ends_with("_hyphae")
                || name.ends_with("_fence")
                || name.ends_with("_fence_gate")
                || name == "crafting_table"
                || name == "chest"
                || name == "trapped_chest"
                || name == "barrel"
                || name == "bookshelf"
                || name == "note_block"
                || name == "jukebox"
                || name == "lectern"
                || name == "composter"
                || name == "beehive"
                || name == "bee_nest"
                || name == "target"
                || name == "daylight_detector"
                || name == "smithing_table"
                || name == "fletching_table"
                || name == "cartography_table"
                || name == "loom"
                || name == "crossbow"
                || name == "bow"
                || name == "fishing_rod"
                || name == "ladder"
            {
                300
            } else if name.ends_with("_door") || name.ends_with("_trapdoor") || name.ends_with("_sign")
                || name.ends_with("_hanging_sign")
            {
                200
            } else if name.ends_with("_slab") || name == "bowl" {
                150
            } else if name.ends_with("_sapling") || name == "stick" || name == "dead_bush"
                || name == "bamboo" || name == "scaffolding"
            {
                100
            } else if name.ends_with("_sword") || name.ends_with("_pickaxe") || name.ends_with("_axe")
                || name.ends_with("_shovel") || name.ends_with("_hoe")
            {
                200
            } else if name.ends_with("_wool") || name.ends_with("_carpet") {
                100
            } else {
                0
            }
        }
    }
}

/// Builds the furnace block entity NBT for a position.
pub fn furnace_nbt(pos: BlockPos, state: &FurnaceState) -> Tag {
    Tag::compound(vec![
        ("id".to_string(), Tag::String("minecraft:furnace".to_string())),
        ("x".to_string(), Tag::Int(pos.x)),
        ("y".to_string(), Tag::Int(pos.y)),
        ("z".to_string(), Tag::Int(pos.z)),
        ("Items".to_string(), slots_to_list(&state.slots)),
        ("BurnTime".to_string(), Tag::Short(state.burn_time.clamp(0, i16::MAX as i32) as i16)),
        ("BurnTimeTotal".to_string(), Tag::Short(state.burn_total.clamp(0, i16::MAX as i32) as i16)),
        ("CookTime".to_string(), Tag::Short(state.cook_time.clamp(0, i16::MAX as i32) as i16)),
        ("CookTimeTotal".to_string(), Tag::Int(state.cook_total.max(1))),
        ("Experience".to_string(), Tag::Float(state.xp)),
    ])
}

/// Parses furnace state from block entity NBT.
pub fn furnace_from_nbt(nbt: &Tag) -> FurnaceState {
    let slots = slots_from_nbt(nbt, 3);
    let mut state = FurnaceState::default();
    for (i, item) in slots.into_iter().enumerate() {
        state.slots[i] = item;
    }
    state.burn_time = nbt.get("BurnTime").and_then(nbt_i32).unwrap_or(0).max(0);
    state.burn_total = nbt.get("BurnTimeTotal").and_then(nbt_i32).unwrap_or(state.burn_time).max(state.burn_time);
    state.cook_time = nbt.get("CookTime").and_then(nbt_i32).unwrap_or(0).max(0);
    state.cook_total = nbt.get("CookTimeTotal").and_then(nbt_i32).unwrap_or(200).max(1);
    state.xp = nbt.get("Experience").and_then(Tag::as_f32).unwrap_or(0.0).max(0.0);
    state
}

fn can_accept_output(slot: &ItemStack, output_id: i32) -> bool {
    if slot.is_empty() {
        return true;
    }
    slot.item_id == output_id && slot.count < data::max_stack_size(output_id)
}

/// Sends the four furnace progress properties to a player.
pub fn send_furnace_progress(player: &Player, window_id: i32, state: &FurnaceState) {
    for (property, value) in [
        (0, state.cook_time),
        (1, state.cook_total),
        (2, state.burn_time),
        (3, state.burn_total),
    ] {
        player.send_cb(&cb::ContainerSetData {
            window_id,
            property,
            value,
        });
    }
}

impl Game {
    /// Loads a furnace state from the runtime cache or block entity and ensures it is cached.
    pub fn ensure_furnace(&mut self, dim: DimensionKind, pos: BlockPos) -> FurnaceState {
        if let Some(state) = self.furnaces.get(&(dim, pos)) {
            return state.clone();
        }
        self.world
            .ensure_chunk(dim, ChunkPos::from_block(pos.x, pos.z));
        let state = self
            .world
            .block_entity(dim, pos.x, pos.y, pos.z)
            .map(|be| furnace_from_nbt(&be.nbt))
            .unwrap_or_default();
        self.furnaces.insert((dim, pos), state.clone());
        let nbt = furnace_nbt(pos, &state);
        self.world.set_block_entity(dim, "furnace", nbt);
        state
    }

    /// Writes a furnace's state to its chunk block entity and runtime cache.
    pub fn store_furnace(&mut self, dim: DimensionKind, pos: BlockPos, state: &FurnaceState) {
        self.furnaces.insert((dim, pos), state.clone());
        let nbt = furnace_nbt(pos, state);
        self.world.set_block_entity(dim, "furnace", nbt);
    }

    /// Opens the furnace window for a player.
    pub fn open_furnace(&mut self, uuid: &Uuid, dim: DimensionKind, pos: BlockPos) {
        let state = self.ensure_furnace(dim, pos);
        let block_name = data::block_name(self.world.get_block(dim, pos.x, pos.y, pos.z));
        let kind = SmeltKind::for_block(block_name);
        let pending = {
            let Some(player) = self.players.get_mut(uuid) else {
                return;
            };
            let pending = if let Some(old) = player.open_window.take() {
                player.send_cb(&cb::CloseContainer {
                    window_id: old.window_id,
                });
                crate::containers::close_window_into(
                    &mut self.chests,
                    &mut player.inventory,
                    &mut player.cursor,
                    Some(old),
                )
            } else {
                None
            };
            player.next_window_id = player.next_window_id.wrapping_add(1).max(1);
            let window_id = player.next_window_id;
            player.open_window = Some(crate::containers::OpenWindow {
                window_id,
                kind: crate::containers::WindowKind::Furnace,
                state_id: 0,
                slots: state.slots.to_vec(),
                pos: Some(pos),
                dim: Some(dim),
                vehicle: None,
                rename: String::new(),
            });
            player.send_cb(&cb::OpenScreen {
                window_id,
                inventory_type: data::menu_id(kind.menu_name()).unwrap_or(14),
                title: crate::text::plain_text_nbt(kind.title()),
            });
            send_furnace_progress(player, window_id, &state);
            pending
        };
        if let Some((d, p, slots)) = pending {
            self.store_chest_slots(d, p, &slots);
        }
        self.send_window_content(uuid);
    }

    /// Copies a furnace window's container slots back into the furnace state after a click.
    pub fn apply_furnace_click(
        &mut self,
        player: &mut Player,
        dim: DimensionKind,
        pos: BlockPos,
        window_id: i32,
    ) {
        let Some(window) = player.open_window.as_ref() else {
            return;
        };
        if window.window_id != window_id || window.slots.len() < 3 {
            return;
        }
        let slots = window.slots.clone();
        let mut state = self.ensure_furnace(dim, pos);
        let old_output = state.slots[2].clone();
        state.slots[0] = slots[0].clone();
        state.slots[1] = slots[1].clone();
        state.slots[2] = slots[2].clone();
        // Taking smelted output grants the stored furnace experience.
        if !old_output.is_empty()
            && (state.slots[2].is_empty()
                || state.slots[2].item_id != old_output.item_id
                || state.slots[2].count < old_output.count)
        {
            let taken = if old_output.is_empty() || state.slots[2].is_empty() {
                old_output.count
            } else {
                old_output.count - state.slots[2].count
            };
            if taken > 0 && old_output.count > 0 {
                let share = (taken as f32 / old_output.count as f32).clamp(0.0, 1.0);
                let award = (state.xp * share).floor() as i32;
                if award > 0 {
                    state.xp = (state.xp - award as f32).max(0.0);
                    crate::effects::add_player_experience(player, award);
                }
            }
        }
        self.store_furnace(dim, pos, &state);
        if let Some(window) = player.open_window.as_mut() {
            window.slots = state.slots.to_vec();
        }
    }

    /// Updates every active furnace: fuel consumption, smelting, lit block state and windows.
    pub fn tick_furnaces(&mut self) {
        // Discover persisted furnaces in loaded chunks (e.g. after restart).
        if self.tick % 20 == 0 {
            let furnace_type = data::block_entity_type_id("furnace").unwrap_or(0);
            let mut discovered: Vec<(DimensionKind, BlockPos, FurnaceState)> = Vec::new();
            for dim_kind in DimensionKind::ALL {
                for chunk in self.world.dim(dim_kind).chunks.values() {
                    for be in &chunk.block_entities {
                        if be.type_id != furnace_type {
                            continue;
                        }
                        let key = (dim_kind, BlockPos::new(be.x, be.y, be.z));
                        if !self.furnaces.contains_key(&key) {
                            discovered.push((dim_kind, key.1, furnace_from_nbt(&be.nbt)));
                        }
                    }
                }
            }
            for (dim, pos, state) in discovered {
                self.furnaces.insert((dim, pos), state);
            }
        }
        let keys: Vec<(DimensionKind, BlockPos)> = self.furnaces.keys().copied().collect();
        let mut window_updates: Vec<(Uuid, DimensionKind, BlockPos, bool)> = Vec::new();
        for (dim, pos) in keys {
            if self
                .world
                .loaded_chunk(dim, ChunkPos::from_block(pos.x, pos.z))
                .is_none()
            {
                continue;
            }
            let block_state = self.world.get_block(dim, pos.x, pos.y, pos.z);
            let block_name = data::block_name(block_state);
            if !matches!(block_name, "furnace" | "blast_furnace" | "smoker") {
                self.furnaces.remove(&(dim, pos));
                continue;
            }
            let Some(mut state) = self.furnaces.get(&(dim, pos)).cloned() else {
                continue;
            };
            let kind = SmeltKind::for_block(block_name);
            let expected_cook = kind.cook_ticks();
            if state.cook_total != expected_cook {
                state.cook_total = expected_cook;
                if state.cook_time > expected_cook {
                    state.cook_time = expected_cook - 1;
                }
            }
            let was_lit = state.burn_time > 0;
            let was_active = state.cook_time > 0 || state.burn_time > 0;
            let mut slots_changed = false;
            let input = state.slots[0].clone();
            let output_id = if input.is_empty() {
                None
            } else {
                smelt_result_for(kind, input.item_id)
            };
            let smelting_possible = output_id
                .is_some_and(|out| can_accept_output(&state.slots[2], out));
            // Refuel when idle and there is something to smelt.
            if state.burn_time <= 0 && smelting_possible {
                let fuel_id = state.slots[1].item_id;
                let ticks = if state.slots[1].is_empty() {
                    0
                } else {
                    fuel_ticks(fuel_id)
                };
                if ticks > 0 {
                    state.burn_time = ticks;
                    state.burn_total = ticks;
                    let fuel_name = data::item_name(fuel_id).unwrap_or("");
                    if fuel_name == "lava_bucket" {
                        if let Some(bucket) = data::item_id("bucket") {
                            state.slots[1] = ItemStack::new(bucket, 1);
                        } else {
                            state.slots[1] = ItemStack::EMPTY;
                        }
                    } else {
                        state.slots[1].count -= 1;
                        if state.slots[1].count <= 0 {
                            state.slots[1] = ItemStack::EMPTY;
                        }
                    }
                    slots_changed = true;
                }
            }
            if state.burn_time > 0 && smelting_possible {
                state.cook_time += 1;
                if state.cook_time >= state.cook_total {
                    state.cook_time = 0;
                    state.slots[0].count -= 1;
                    if state.slots[0].count <= 0 {
                        state.slots[0] = ItemStack::EMPTY;
                    }
                    let out_id = output_id.expect("smelting possible implies output");
                    if state.slots[2].is_empty() {
                        state.slots[2] = ItemStack::new(out_id, 1);
                    } else {
                        state.slots[2].count += 1;
                    }
                    state.xp += smelt_xp(out_id);
                    slots_changed = true;
                }
            } else {
                state.cook_time = 0;
            }
            if state.burn_time > 0 {
                state.burn_time -= 1;
                if state.burn_time == 0 {
                    state.burn_total = 0;
                }
            }
            let now_lit = state.burn_time > 0;
            if state.burn_time == 0 {
                state.burn_total = 0;
            }
            if was_lit != now_lit {
                if let Some(new_state) =
                    data::with_state_property(block_state, "lit", if now_lit { "true" } else { "false" })
                {
                    self.set_block_and_broadcast(dim, pos, new_state, None);
                }
            }
            // Persist slot changes, lit transitions and periodic progress snapshots.
            if slots_changed || was_lit != now_lit || (was_active && self.tick % 20 == 0) {
                self.store_furnace(dim, pos, &state);
            } else {
                self.furnaces.insert((dim, pos), state.clone());
            }
            for player in self.players.values() {
                let matches = player
                    .open_window
                    .as_ref()
                    .is_some_and(|w| {
                        w.kind == crate::containers::WindowKind::Furnace
                            && w.dim == Some(dim)
                            && w.pos == Some(pos)
                    });
                if matches {
                    window_updates.push((player.uuid, dim, pos, slots_changed));
                }
            }
        }
        for (uuid, dim, pos, slots_changed) in window_updates {
            let state = self.furnaces.get(&(dim, pos)).cloned().unwrap_or_default();
            let window_id = {
                let Some(player) = self.players.get_mut(&uuid) else {
                    continue;
                };
                let Some(w) = player.open_window.as_mut() else {
                    continue;
                };
                if w.kind != crate::containers::WindowKind::Furnace
                    || w.dim != Some(dim)
                    || w.pos != Some(pos)
                {
                    continue;
                }
                if slots_changed {
                    w.slots = state.slots.to_vec();
                }
                w.window_id
            };
            if let Some(player) = self.players.get(&uuid) {
                send_furnace_progress(player, window_id, &state);
            }
            if slots_changed {
                self.send_window_content(&uuid);
            }
        }
    }

    /// Drops all items held by a broken furnace back to the player.
    pub fn drop_furnace_contents(&mut self, dim: DimensionKind, pos: BlockPos, uuid: &Uuid) {
        let state = self
            .furnaces
            .remove(&(dim, pos))
            .or_else(|| {
                self.world
                    .block_entity(dim, pos.x, pos.y, pos.z)
                    .map(|be| furnace_from_nbt(&be.nbt))
            })
            .unwrap_or_default();
        for stack in state.slots {
            if !stack.is_empty() {
                let (changed, leftover) = {
                    let Some(player) = self.players.get_mut(uuid) else {
                        break;
                    };
                    crate::containers::insert_item_into_inventory(&mut player.inventory, stack)
                };
                let _ = changed;
                let _ = leftover;
            }
        }
        self.send_window_content(uuid);
    }
}
