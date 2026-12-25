//! Block entity persistence helpers: item stack NBT encoding and chest block entity
//! read/write-through to chunks.

use mcs_data as data;
use mcs_nbt::Tag;
use mcs_protocol::packet::play::sb::ItemStack;
use mcs_protocol::BlockPos;
use mcs_world::DimensionKind;

use crate::game::Game;

/// Reads an integer from any NBT numeric tag type.
pub fn nbt_i32(tag: &Tag) -> Option<i32> {
    match tag {
        Tag::Byte(v) => Some(i32::from(*v)),
        Tag::Short(v) => Some(i32::from(*v)),
        Tag::Int(v) => Some(*v),
        Tag::Long(v) => Some(*v as i32),
        _ => None,
    }
}

fn int_tag(tag: Option<&Tag>) -> Option<i32> {
    tag.and_then(nbt_i32)
}

/// Serializes an item stack into a block-entity `Items` entry.
pub fn item_to_nbt(stack: &ItemStack, slot: Option<u8>) -> Option<Tag> {
    if stack.is_empty() {
        return None;
    }
    let name = data::item_name(stack.item_id)?;
    let mut fields: Vec<(String, Tag)> = vec![
        ("id".to_string(), Tag::String(format!("minecraft:{name}"))),
        ("count".to_string(), Tag::Int(stack.count)),
    ];
    if let Some(slot) = slot {
        fields.push(("Slot".to_string(), Tag::Byte(slot as i8)));
    }
    if stack.damage != 0 {
        fields.push(("damage".to_string(), Tag::Int(stack.damage)));
    }
    if let Some(custom_name) = &stack.custom_name {
        fields.push(("custom_name".to_string(), Tag::String(custom_name.clone())));
    }
    if !stack.enchantments.is_empty() {
        let entries = stack
            .enchantments
            .iter()
            .map(|&(id, level)| {
                Tag::compound(vec![
                    ("id".to_string(), Tag::Int(id)),
                    ("level".to_string(), Tag::Int(level)),
                ])
            })
            .collect();
        fields.push(("enchantments".to_string(), Tag::List(entries)));
    }
    if stack.repair_cost != 0 {
        fields.push(("repair_cost".to_string(), Tag::Int(stack.repair_cost)));
    }
    if !stack.potion_effects.is_empty() {
        let effects = stack
            .potion_effects
            .iter()
            .map(|&(effect, amplifier, duration)| {
                Tag::compound(vec![
                    ("effect".to_string(), Tag::Int(effect)),
                    ("amplifier".to_string(), Tag::Int(amplifier)),
                    ("duration".to_string(), Tag::Int(duration)),
                ])
            })
            .collect();
        fields.push(("potion_effects".to_string(), Tag::List(effects)));
    }
    if let Some(color) = stack.potion_color {
        fields.push(("potion_color".to_string(), Tag::Int(color)));
    }
    if stack.potion_kind != 0 {
        fields.push(("potion_kind".to_string(), Tag::Int(i32::from(stack.potion_kind))));
    }
    Some(Tag::Compound(fields))
}

/// Parses a block-entity `Items` entry (tolerating `byte`/`short` counts from vanilla data).
pub fn item_from_nbt(tag: &Tag) -> Option<(Option<u8>, ItemStack)> {
    let name = tag.get("id").and_then(Tag::as_str)?;
    let item_id = data::item_id(name)?;
    let count = int_tag(tag.get("count"))?;
    if count <= 0 {
        return None;
    }
    let mut stack = ItemStack::new(item_id, count);
    let slot = int_tag(tag.get("Slot")).map(|v| v.clamp(0, 255) as u8);
    stack.damage = int_tag(tag.get("damage")).unwrap_or(0);
    stack.custom_name = tag
        .get("custom_name")
        .and_then(Tag::as_str)
        .map(str::to_string);
    stack.repair_cost = int_tag(tag.get("repair_cost")).unwrap_or(0);
    if let Some(Tag::List(entries)) = tag.get("enchantments") {
        for entry in entries {
            if let (Some(id), Some(level)) = (
                int_tag(entry.get("id")),
                int_tag(entry.get("level")),
            ) {
                stack.enchantments.push((id, level));
            }
        }
        stack.enchantments.sort_by_key(|(id, _)| *id);
    }
    if let Some(Tag::List(entries)) = tag.get("potion_effects") {
        for entry in entries {
            if let (Some(effect), Some(amplifier), Some(duration)) = (
                int_tag(entry.get("effect")),
                int_tag(entry.get("amplifier")),
                int_tag(entry.get("duration")),
            ) {
                stack.potion_effects.push((effect, amplifier, duration));
            }
        }
    }
    stack.potion_color = int_tag(tag.get("potion_color"));
    stack.potion_kind = int_tag(tag.get("potion_kind")).unwrap_or(0).clamp(0, u16::MAX as i32) as u16;
    Some((slot, stack))
}

/// Encodes a fixed-size slot array as a list of item compounds.
pub fn slots_to_list(slots: &[ItemStack]) -> Tag {
    let items: Vec<Tag> = slots
        .iter()
        .enumerate()
        .filter_map(|(slot, stack)| item_to_nbt(stack, Some(slot as u8)))
        .collect();
    Tag::List(items)
}

/// Decodes a block entity's `Items` list into a fixed-size slot array.
pub fn slots_from_nbt(nbt: &Tag, count: usize) -> Vec<ItemStack> {
    let mut slots = vec![ItemStack::EMPTY; count];
    let Some(items) = nbt.get("Items").and_then(Tag::as_list) else {
        return slots;
    };
    for entry in items {
        if let Some((slot, stack)) = item_from_nbt(entry) {
            let index = slot.unwrap_or(0) as usize;
            if index < count {
                slots[index] = stack;
            }
        }
    }
    slots
}

/// Builds the chest block entity NBT compound for a position.
pub fn chest_nbt(type_name: &str, pos: BlockPos, slots: &[ItemStack]) -> Tag {
    Tag::compound(vec![
        ("id".to_string(), Tag::String(format!("minecraft:{type_name}"))),
        ("x".to_string(), Tag::Int(pos.x)),
        ("y".to_string(), Tag::Int(pos.y)),
        ("z".to_string(), Tag::Int(pos.z)),
        ("Items".to_string(), slots_to_list(slots)),
    ])
}

impl Game {
    /// Loads chest slots from the runtime cache or from the chunk's block entity.
    pub fn load_chest_slots(&mut self, dim: DimensionKind, pos: BlockPos) -> [ItemStack; 27] {
        if let Some(cached) = self.chests.get(&(dim, pos)) {
            return cached.clone();
        }
        self.world
            .ensure_chunk(dim, mcs_world::ChunkPos::from_block(pos.x, pos.z));
        let mut slots: [ItemStack; 27] = std::array::from_fn(|_| ItemStack::EMPTY);
        if let Some(be) = self.world.block_entity(dim, pos.x, pos.y, pos.z) {
            let parsed = slots_from_nbt(&be.nbt, 27);
            for (i, item) in parsed.into_iter().enumerate() {
                slots[i] = item;
            }
        }
        self.chests.insert((dim, pos), slots.clone());
        slots
    }

    /// Writes chest contents both into the runtime cache and the persisted block entity.
    pub fn store_chest_slots(&mut self, dim: DimensionKind, pos: BlockPos, slots: &[ItemStack; 27]) {
        self.chests.insert((dim, pos), slots.clone());
        let block = data::block_name(self.world.get_block(dim, pos.x, pos.y, pos.z));
        let type_name = if block == "trapped_chest" {
            "trapped_chest"
        } else if block == "barrel" {
            "barrel"
        } else {
            "chest"
        };
        let nbt = chest_nbt(type_name, pos, slots);
        self.world.set_block_entity(dim, type_name, nbt);
    }

    /// Persists the cached contents of one chest to its chunk block entity.
    pub fn persist_cached_chest(&mut self, dim: DimensionKind, pos: BlockPos) {
        if let Some(slots) = self.chests.get(&(dim, pos)).cloned() {
            self.store_chest_slots(dim, pos, &slots);
        }
    }

    /// Flushes every cached chest into its chunk block entity (called before saving).
    pub fn flush_chest_cache(&mut self) {
        let entries: Vec<(DimensionKind, BlockPos, [ItemStack; 27])> = self
            .chests
            .iter()
            .map(|((dim, pos), slots)| (*dim, *pos, slots.clone()))
            .collect();
        for (dim, pos, slots) in entries {
            self.store_chest_slots(dim, pos, &slots);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::game::{CancelToken, GameMode, NewPlayer, Server};
    use mcs_protocol::packet::play::sb::WindowClick;
    use mcs_protocol::packet::ClientSettings;
    use std::sync::Arc;
    use uuid::Uuid;

    fn test_server_at(_tag: &str, dir: &std::path::Path) -> (Arc<Server>, Uuid) {
        let mut config = Config::default();
        config.world = dir.join("world").to_string_lossy().to_string();
        config.save_interval = 0;
        config.level_type = "flat".to_string();
        config.difficulty = 0;
        let server = Server::new(config).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::channel(256);
        let uuid = crate::auth::offline_uuid("Tester");
        let mut game = server.game.lock().unwrap();
        game.add_player(
            &server,
            NewPlayer {
                uuid,
                name: "Tester".into(),
                tx,
                cancel: CancelToken::new(),
                settings: ClientSettings::default(),
            },
        )
        .unwrap();
        game.players.get_mut(&uuid).unwrap().game_mode = GameMode::Survival.as_i32();
        drop(game);
        (server, uuid)
    }

    fn test_server(tag: &str) -> (Arc<Server>, std::path::PathBuf, Uuid) {
        let dir = std::env::temp_dir().join(format!("mcsrust-be-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (server, uuid) = test_server_at(tag, &dir);
        (server, dir, uuid)
    }

    fn click(window_id: i32, state_id: i32, slot: i16, mode: i32) -> WindowClick {
        WindowClick {
            window_id,
            state_id,
            slot,
            mouse_button: 0,
            mode,
            changed_slots: Vec::new(),
        }
    }

    #[test]
    fn chest_contents_persist_across_reopen() {
        let dir = std::env::temp_dir().join(format!("mcsrust-be-chest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (server, uuid) = test_server_at("chest", &dir);
        let pos = BlockPos::new(5, -60, 5);
        {
            let mut game = server.game.lock().unwrap();
            let ow = DimensionKind::Overworld;
            game.set_block_and_broadcast(ow, pos, data::default_state("chest").unwrap(), None);
            let mut slots: [ItemStack; 27] = std::array::from_fn(|_| ItemStack::EMPTY);
            slots[0] = ItemStack::new(data::item_id("stone").unwrap(), 32);
            slots[1] = ItemStack::new(data::item_id("diamond_sword").unwrap(), 1)
                .with_damage(17)
                .with_custom_name("Test Blade")
                .with_enchantment(33, 3);
            slots[2] = crate::potions::potion_item(
                "potion",
                crate::potions::potion_def("swiftness").unwrap(),
            )
            .unwrap();
            game.store_chest_slots(ow, pos, &slots);
            assert!(game.world.block_entity(ow, pos.x, pos.y, pos.z).is_some());
            // Barrels share the same 27-slot persistence path.
            let barrel_pos = BlockPos::new(6, -60, 5);
            game.set_block_and_broadcast(ow, barrel_pos, data::default_state("barrel").unwrap(), None);
            let mut barrel_slots: [ItemStack; 27] = std::array::from_fn(|_| ItemStack::EMPTY);
            barrel_slots[0] = ItemStack::new(data::item_id("bread").unwrap(), 7);
            game.store_chest_slots(ow, barrel_pos, &barrel_slots);
            game.save_world().unwrap();
            let _ = uuid;
        }
        drop(server);
        // Reopen the saved world and load the chest through the normal path.
        let (server, uuid) = test_server_at("chest2", &dir);
        {
            let mut game = server.game.lock().unwrap();
            let loaded = game.load_chest_slots(DimensionKind::Overworld, pos);
            assert_eq!(loaded[0].item_id, data::item_id("stone").unwrap());
            assert_eq!(loaded[0].count, 32);
            assert_eq!(loaded[1].damage, 17);
            assert_eq!(loaded[1].custom_name.as_deref(), Some("Test Blade"));
            assert!(loaded[1].enchantments.contains(&(33, 3)));
            assert_eq!(
                loaded[2].potion_kind,
                crate::potions::potion_index(crate::potions::potion_def("swiftness").unwrap())
            );
            let barrel = game.load_chest_slots(DimensionKind::Overworld, BlockPos::new(6, -60, 5));
            assert_eq!(data::item_name(barrel[0].item_id), Some("bread"));
            assert_eq!(barrel[0].count, 7);
            let _ = uuid;
        }
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn furnace_smelts_awards_xp_and_persists() {
        let (server, dir, uuid) = test_server("furnace");
        let ow = DimensionKind::Overworld;
        let pos = BlockPos::new(7, -60, 7);
        let mut game = server.game.lock().unwrap();
        game.set_block_and_broadcast(ow, pos, data::default_state("furnace").unwrap(), None);
        let mut state = game.ensure_furnace(ow, pos);
        state.slots[0] = ItemStack::new(data::item_id("raw_iron").unwrap(), 2);
        state.slots[1] = ItemStack::new(data::item_id("coal").unwrap(), 1);
        game.store_furnace(ow, pos, &state);
        for _ in 0..430 {
            game.tick += 1;
            game.tick_furnaces();
        }
        let state = game.furnaces.get(&(ow, pos)).cloned().unwrap();
        assert_eq!(state.slots[2].item_id, data::item_id("iron_ingot").unwrap());
        assert_eq!(state.slots[2].count, 2);
        assert!(state.slots[0].is_empty(), "input consumed");
        assert!(state.slots[1].is_empty(), "coal consumed");
        assert!(state.xp > 1.0);
        let block = game.world.get_block(ow, pos.x, pos.y, pos.z);
        assert_eq!(data::state_property(block, "lit"), Some("true"));

        // Opening and taking the output grants the stored experience.
        game.open_furnace(&uuid, ow, pos);
        let (window_id, state_id, output_count) = {
            let player = game.players.get(&uuid).unwrap();
            let w = player.open_window.as_ref().unwrap();
            (w.window_id, w.state_id, w.slots[2].count)
        };
        assert_eq!(output_count, 2);
        let before_xp = game.players.get(&uuid).unwrap().experience_total;
        game.handle_click(&uuid, &click(window_id, state_id, 2, 0));
        let after = game.players.get(&uuid).unwrap();
        assert_eq!(after.cursor.item_id, data::item_id("iron_ingot").unwrap());
        assert_eq!(after.cursor.count, 2);
        assert!(after.experience_total > before_xp, "taking output should grant xp");
        game.save_world().unwrap();
        let saved = game.world.block_entity(ow, pos.x, pos.y, pos.z).is_some();
        assert!(saved);
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn anvil_renames_repairs_and_charges_levels() {
        let (server, dir, uuid) = test_server("anvil");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let pos = BlockPos::new(9, -60, 9);
        game.set_block_and_broadcast(ow, pos, data::default_state("anvil").unwrap(), None);
        game.set_experience_total(&uuid, crate::effects::total_experience_for_level(12));
        assert_eq!(game.players.get(&uuid).unwrap().experience_level, 12);
        game.open_anvil(&uuid, ow, pos);
        {
            let player = game.players.get_mut(&uuid).unwrap();
            let w = player.open_window.as_mut().unwrap();
            w.slots[0] = ItemStack::new(data::item_id("diamond_pickaxe").unwrap(), 1).with_damage(600);
            w.slots[1] = ItemStack::new(data::item_id("diamond").unwrap(), 1);
        }
        game.handle_rename_item(&uuid, "Excalibur");
        let (window_id, state_id, preview) = {
            let player = game.players.get(&uuid).unwrap();
            let w = player.open_window.as_ref().unwrap();
            (w.window_id, w.state_id, w.slots[2].clone())
        };
        assert_eq!(preview.custom_name.as_deref(), Some("Excalibur"));
        assert!(preview.damage < 600, "diamond material should repair the pickaxe");
        game.handle_click(&uuid, &click(window_id, state_id, 2, 0));
        let player = game.players.get(&uuid).unwrap();
        assert_eq!(player.cursor.custom_name.as_deref(), Some("Excalibur"));
        assert!(player.cursor.damage < 600);
        assert!(player.experience_level < 12, "anvil work consumes levels");
        {
            let w = player.open_window.as_ref().unwrap();
            assert!(w.slots[0].is_empty());
            assert!(w.slots[1].is_empty());
            assert!(w.slots[2].is_empty());
        }
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn enchanting_table_consumes_lapis_and_levels_and_applies_offers() {
        let (server, dir, uuid) = test_server("enchant");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let table_pos = BlockPos::new(5, -60, 5);
        game.set_block_and_broadcast(
            ow,
            table_pos,
            data::default_state("enchanting_table").unwrap(),
            None,
        );
        let bookshelf = data::default_state("bookshelf").unwrap();
        let mut placed = 0;
        'ring: for dx in -2i32..=2 {
            for dz in -2i32..=2 {
                for dy in 0..2 {
                    if dx == 0 && dz == 0 {
                        continue;
                    }
                    let p = BlockPos::new(table_pos.x + dx, table_pos.y + dy, table_pos.z + dz);
                    game.set_block_and_broadcast(ow, p, bookshelf, None);
                    placed += 1;
                    if placed >= 15 {
                        break 'ring;
                    }
                }
            }
        }
        assert_eq!(crate::enchanting::bookshelf_count(&mut game, ow, table_pos), 15);
        game.set_experience_total(&uuid, crate::effects::total_experience_for_level(30));
        game.open_enchanting_table(&uuid, ow, table_pos);
        // Put a sword and three lapis into the table slots and refresh the offers.
        let mut player = game.players.remove(&uuid).unwrap();
        {
            let w = player.open_window.as_mut().unwrap();
            w.slots[0] = ItemStack::new(data::item_id("diamond_sword").unwrap(), 1);
            w.slots[1] = ItemStack::new(data::item_id("lapis_lazuli").unwrap(), 3);
        }
        crate::enchanting::refresh_offers_with_player(&mut game, &mut player);
        let window_id = player.open_window.as_ref().unwrap().window_id;
        game.players.insert(uuid, player);
        let offers = game.enchant_offers.get(&uuid).cloned().expect("offers computed");
        assert!(offers[2].cost > 0 && offers[2].lapis_cost == 3);
        assert!(!offers[2].enchantments.is_empty());
        let expected_cost = offers[2].cost;
        game.handle_enchant_item(
            &uuid,
            &mcs_protocol::packet::play::sb::EnchantItem {
                window_id,
                enchantment: 2,
            },
        );
        let p = game.players.get(&uuid).unwrap();
        let w = p.open_window.as_ref().unwrap();
        assert!(!w.slots[0].enchantments.is_empty(), "selected offer should enchant the sword");
        assert!(w.slots[1].is_empty(), "three lapis consumed by the third offer");
        assert_eq!(p.experience_level, 30 - expected_cost);
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn effects_potions_and_brewing() {
        let (server, dir, uuid) = test_server("potions");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        game.world
            .ensure_chunk(ow, mcs_world::ChunkPos::from_block(0, 0));
        // Regeneration heals; poison floors at 1 health and never kills.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.health = 10.0;
            p.last_damage = None;
        }
        crate::effects::apply_effect(&mut game, &uuid, crate::effects::REGENERATION, 0, 60, false);
        for _ in 0..60 {
            crate::effects::tick_effects(&mut game);
        }
        assert!(game.players.get(&uuid).unwrap().health > 10.0);
        assert!(game.players.get(&uuid).unwrap().effects.is_empty());
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.health = 5.0;
            p.last_damage = None;
        }
        crate::effects::apply_effect(&mut game, &uuid, crate::effects::POISON, 0, 100, false);
        for _ in 0..100 {
            crate::effects::tick_effects(&mut game);
        }
        let p = game.players.get(&uuid).unwrap();
        assert!(p.health >= 1.0 && !p.dead, "poison must not kill, health={}", p.health);

        // Drinking a swiftness potion applies speed and leaves a glass bottle.
        let swift = crate::potions::potion_item(
            "potion",
            crate::potions::potion_def("swiftness").unwrap(),
        )
        .unwrap();
        game.players.get_mut(&uuid).unwrap().inventory[36] = swift;
        game.players.get_mut(&uuid).unwrap().held_slot = 0;
        assert!(crate::potions::use_held_potion(&mut game, &uuid));
        let p = game.players.get(&uuid).unwrap();
        assert!(crate::effects::has_effect(p, crate::effects::SPEED).is_some());
        assert_eq!(
            data::item_name(p.held_item().item_id),
            Some("glass_bottle")
        );

        // Thrown splash healing potion is consumed and applies healing when it impacts.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.health = 8.0;
            p.last_damage = None;
            p.held_slot = 0;
            p.pitch = 60.0;
            p.inventory[36] = crate::potions::potion_item(
                "splash_potion",
                crate::potions::potion_def("healing").unwrap(),
            )
            .unwrap();
        }
        assert!(game.handle_ranged_item_use(&uuid));
        assert!(game.players.get(&uuid).unwrap().held_item().is_empty());
        for _ in 0..40 {
            game.tick += 1;
            game.tick_projectiles();
        }
        assert!(
            game.players.get(&uuid).unwrap().health > 8.0,
            "thrown splash potion should heal the thrower on impact"
        );

        // Brewing stand: water + nether wart -> awkward, then awkward + sugar -> swiftness.
        let bpos = BlockPos::new(4, -60, 4);
        game.set_block_and_broadcast(
            ow,
            bpos,
            data::default_state("brewing_stand").unwrap(),
            None,
        );
        let mut bstate = game.ensure_brewing(ow, bpos);
        let water = crate::potions::potion_item(
            "potion",
            crate::potions::potion_def("water").unwrap(),
        )
        .unwrap();
        bstate.slots[0] = ItemStack::new(data::item_id("nether_wart").unwrap(), 1);
        bstate.slots[1] = water;
        bstate.slots[4] = ItemStack::new(data::item_id("blaze_powder").unwrap(), 1);
        game.store_brewing(ow, bpos, &bstate);
        for _ in 0..400 {
            game.tick += 1;
            game.tick_brewing();
        }
        let awkward = game.brewing.get(&(ow, bpos)).cloned().unwrap();
        assert_eq!(
            crate::potions::potion_by_index(awkward.slots[1].potion_kind).map(|d| d.name),
            Some("awkward")
        );
        assert!(awkward.slots[0].is_empty());
        assert_eq!(awkward.fuel, 19);
        let mut next = awkward.clone();
        next.slots[0] = ItemStack::new(data::item_id("sugar").unwrap(), 1);
        game.store_brewing(ow, bpos, &next);
        for _ in 0..400 {
            game.tick += 1;
            game.tick_brewing();
        }
        let finished = game.brewing.get(&(ow, bpos)).cloned().unwrap();
        assert_eq!(
            crate::potions::potion_by_index(finished.slots[1].potion_kind).map(|d| d.name),
            Some("swiftness")
        );
        assert_eq!(finished.fuel, 18);
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hopper_transfers_items_redstone_disables_and_persists() {
        let (server, dir, uuid) = test_server("hopper");
        let ow = DimensionKind::Overworld;
        let hopper_pos = BlockPos::new(10, -60, 10);
        let above = hopper_pos.offset(0, 1, 0);
        let below = hopper_pos.offset(0, -1, 0);
        let mut game = server.game.lock().unwrap();
        game.set_block_and_broadcast(ow, above, data::default_state("chest").unwrap(), None);
        game.set_block_and_broadcast(
            ow,
            hopper_pos,
            data::default_state("hopper").unwrap(),
            None,
        );
        game.set_block_and_broadcast(ow, below, data::default_state("chest").unwrap(), None);
        let mut top_slots: [ItemStack; 27] = std::array::from_fn(|_| ItemStack::EMPTY);
        top_slots[0] = ItemStack::new(data::item_id("stone").unwrap(), 10);
        game.store_chest_slots(ow, above, &top_slots);
        game.ensure_hopper(ow, hopper_pos);
        for _ in 0..20 {
            game.tick += 1;
            game.tick_hoppers();
        }
        let top = game.load_chest_slots(ow, above);
        let bottom = game.load_chest_slots(ow, below);
        let hops = game.ensure_hopper(ow, hopper_pos);
        // One item pulled from the chest above and pushed into the chest below; one in transit.
        assert_eq!(top[0].count, 8, "top chest should have lost two stone");
        assert_eq!(bottom[0].item_id, data::item_id("stone").unwrap());
        assert_eq!(bottom[0].count, 1, "bottom chest should have received one stone");
        assert_eq!(hops.slots[0].count, 1, "hopper should hold one stone in transit");

        // Redstone power disables the hopper until it is removed.
        let lever_pos = hopper_pos.offset(1, 0, 0);
        let lever = data::default_state("lever").unwrap();
        game.set_block_and_broadcast(ow, lever_pos, lever, None);
        let powered = data::with_state_property(lever, "powered", "true").unwrap();
        game.set_block_and_broadcast(ow, lever_pos, powered, None);
        assert_eq!(
            data::state_property(
                game.world
                    .get_block(ow, hopper_pos.x, hopper_pos.y, hopper_pos.z),
                "enabled"
            ),
            Some("false"),
            "powered hopper must be disabled"
        );
        for _ in 0..20 {
            game.tick += 1;
            game.tick_hoppers();
        }
        assert_eq!(game.load_chest_slots(ow, above)[0].count, 8);
        assert_eq!(game.load_chest_slots(ow, below)[0].count, 1);
        assert_eq!(game.ensure_hopper(ow, hopper_pos).slots[0].count, 1);
        game.set_block_and_broadcast(ow, lever_pos, 0, None);
        assert_eq!(
            data::state_property(
                game.world
                    .get_block(ow, hopper_pos.x, hopper_pos.y, hopper_pos.z),
                "enabled"
            ),
            Some("true"),
            "removing power re-enables the hopper"
        );

        // A comparator reading the hopper outputs its fullness signal.
        let comp_pos = hopper_pos.offset(-1, 0, 0);
        let wire_pos = hopper_pos.offset(-2, 0, 0);
        let comparator = data::state_by_property_pairs(
            "comparator",
            &[("facing", "west"), ("mode", "compare"), ("powered", "false")],
        )
        .unwrap();
        game.set_block_and_broadcast(ow, comp_pos, comparator, None);
        game.set_block_and_broadcast(ow, wire_pos, data::default_state("redstone_wire").unwrap(), None);
        crate::redstone::on_block_changed(&mut game, ow, hopper_pos);
        let wire_state = game.world.get_block(ow, wire_pos.x, wire_pos.y, wire_pos.z);
        let power: u8 = data::state_property(wire_state, "power")
            .and_then(|p| p.parse().ok())
            .unwrap_or(0);
        assert!((1..=15).contains(&power), "comparator should read hopper fullness, got {power}");

        // Opening the hopper window, shift-clicking an item into it, and persisting it.
        let wpos = BlockPos::new(20, -60, 10);
        game.set_block_and_broadcast(ow, wpos, data::default_state("hopper").unwrap(), None);
        game.players.get_mut(&uuid).unwrap().inventory[9] =
            ItemStack::new(data::item_id("iron_ingot").unwrap(), 5);
        game.open_hopper(&uuid, ow, wpos);
        let (wid, sid) = {
            let w = game
                .players
                .get(&uuid)
                .unwrap()
                .open_window
                .as_ref()
                .expect("hopper window open");
            assert_eq!(w.kind, crate::containers::WindowKind::Hopper);
            assert_eq!(w.slots.len(), 5);
            (w.window_id, w.state_id)
        };
        // Window slot 5 is the first player main-inventory slot (inventory index 9).
        game.handle_window_click(&uuid, &click(wid, sid, 5, 1));
        let stored = game.hoppers.get(&(ow, wpos)).cloned().expect("hopper state stored");
        assert_eq!(data::item_name(stored.slots[0].item_id), Some("iron_ingot"));
        assert_eq!(stored.slots[0].count, 5);
        assert!(game.players.get(&uuid).unwrap().inventory[9].is_empty());
        let _ = uuid;
        game.save_world().unwrap();
        drop(game);
        drop(server);

        let (server2, uuid2) = test_server_at("hopper2", &dir);
        {
            let mut game = server2.game.lock().unwrap();
            let loaded = game.ensure_hopper(ow, wpos);
            assert_eq!(data::item_name(loaded.slots[0].item_id), Some("iron_ingot"));
            assert_eq!(loaded.slots[0].count, 5, "hopper contents survive save and reload");
            game.drop_hopper_contents(ow, wpos, &uuid2);
            assert!(!game.hoppers.contains_key(&(ow, wpos)));
            let p = game.players.get(&uuid2).unwrap();
            assert!(p
                .inventory
                .iter()
                .any(|s| data::item_name(s.item_id) == Some("iron_ingot") && s.count == 5));
        }
        drop(server2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dropped_items_fall_merge_pickup_drop_and_death_drops() {
        let (server, dir, uuid) = test_server("items");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        game.world
            .ensure_chunk(ow, mcs_world::ChunkPos::from_block(0, 0));
        // Move the player away so spawned items are not picked up immediately.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 100.5;
            p.y = -60.0;
            p.z = 100.5;
        }
        let stone = data::item_id("stone").unwrap();
        game.spawn_item_entity(ow, 0.5, -59.0, 0.5, ItemStack::new(stone, 20), 0.0, 0.0, 0.0, 0);
        game.spawn_item_entity(ow, 0.6, -59.0, 0.5, ItemStack::new(stone, 10), 0.0, 0.0, 0.0, 0);
        for _ in 0..40 {
            game.tick += 1;
            game.tick_item_entities();
        }
        assert_eq!(game.dropped_items.len(), 1, "identical nearby stacks should merge");
        let merged = game.dropped_items.values().next().unwrap();
        assert_eq!(merged.stack.count, 30);
        assert_eq!(merged.y, -60.0);
        assert!(merged.on_ground);

        // Moving to the item picks it up into the inventory.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
        }
        game.tick += 1;
        game.tick_item_entities();
        assert!(game.dropped_items.is_empty(), "item should be picked up");
        let p = game.players.get(&uuid).unwrap();
        assert!(p.inventory.iter().any(|s| s.item_id == stone && s.count == 30));

        // Pressing Q drops one item from the held stack.
        let dirt = data::item_id("dirt").unwrap();
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.held_slot = 0;
            p.inventory[36] = ItemStack::new(dirt, 5);
        }
        game.handle_player_action(
            &uuid,
            &mcs_protocol::packet::play::sb::PlayerAction {
                status: 4,
                location: BlockPos::new(0, 0, 0),
                face: 0,
                sequence: 0,
            },
        );
        assert_eq!(game.players.get(&uuid).unwrap().inventory[36].count, 4);
        assert_eq!(game.dropped_items.len(), 1);
        assert!(game
            .dropped_items
            .values()
            .all(|i| i.stack.item_id == dirt && i.stack.count == 1));

        // Death drops the remaining inventory as item entities.
        let iron = data::item_id("iron_ingot").unwrap();
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.inventory[10] = ItemStack::new(iron, 3);
            p.last_damage = None;
            p.health = 20.0;
        }
        assert!(game.damage_player(&uuid, 100.0, crate::game::DamageKind::Generic));
        let p = game.players.get(&uuid).unwrap();
        assert!(p.dead);
        assert!(p
            .inventory
            .iter()
            .all(|s| s.is_empty()), "death clears the inventory");
        assert!(game
            .dropped_items
            .values()
            .any(|i| i.stack.item_id == iron && i.stack.count == 3));
        assert!(game
            .dropped_items
            .values()
            .any(|i| i.stack.item_id == dirt && i.stack.count == 4));
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bows_crossbows_throwables_and_skeleton_arrows() {
        let (server, dir, uuid) = test_server("ranged");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        game.world
            .ensure_chunk(ow, mcs_world::ChunkPos::from_block(0, 0));
        let use_item = mcs_protocol::packet::play::sb::UseItem {
            hand: 0,
            sequence: 0,
            rotation: (0.0, 0.0),
        };
        let release = mcs_protocol::packet::play::sb::PlayerAction {
            status: 5,
            location: BlockPos::new(0, 0, 0),
            face: 0,
            sequence: 0,
        };
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
            p.yaw = -90.0;
            p.pitch = 0.0;
            p.held_slot = 0;
            p.inventory[36] = ItemStack::new(data::item_id("bow").unwrap(), 1);
            p.inventory[10] = ItemStack::new(data::item_id("arrow").unwrap(), 5);
        }
        let cow = game.spawn_mob(crate::mobs::MobKind::Cow, ow, 10.5, -60.0, 0.5);
        game.handle_use_item(&uuid, &use_item);
        assert!(game.players.get(&uuid).unwrap().bow_draw_start.is_some());
        game.tick += 20;
        game.handle_player_action(&uuid, &release);
        assert_eq!(game.projectiles.len(), 1, "released bow should spawn an arrow");
        assert_eq!(
            game.players.get(&uuid).unwrap().inventory[10].count,
            4,
            "bow consumes one arrow"
        );
        assert_eq!(
            game.players.get(&uuid).unwrap().inventory[36].damage,
            1,
            "bow takes durability damage"
        );
        for _ in 0..20 {
            game.tick += 1;
            game.tick_projectiles();
        }
        assert!(
            game.mobs.get(&cow).map_or(true, |m| m.health < 10.0),
            "arrow should hit the cow"
        );
        assert!(game.projectiles.is_empty(), "arrow is removed after hitting the cow");

        // Crossbow loads over 25 ticks and fires a loaded arrow.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.inventory[36] = ItemStack::new(data::item_id("crossbow").unwrap(), 1);
        }
        assert!(game.handle_ranged_item_use(&uuid));
        assert!(game.players.get(&uuid).unwrap().crossbow_load_start.is_some());
        for _ in 0..25 {
            game.tick += 1;
            game.tick_projectiles();
        }
        assert!(game.players.get(&uuid).unwrap().crossbow_loaded);
        assert!(game.handle_ranged_item_use(&uuid));
        assert!(!game.players.get(&uuid).unwrap().crossbow_loaded);
        assert_eq!(game.projectiles.len(), 1);
        assert_eq!(game.players.get(&uuid).unwrap().inventory[10].count, 3);
        game.projectiles.clear();

        // A thrown snowball is consumed and spawns a snowball projectile.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.inventory[36] = ItemStack::new(data::item_id("snowball").unwrap(), 2);
        }
        assert!(game.handle_ranged_item_use(&uuid));
        assert_eq!(game.players.get(&uuid).unwrap().inventory[36].count, 1);
        assert_eq!(game.projectiles.len(), 1);
        assert_eq!(
            game.projectiles.values().next().unwrap().kind,
            crate::projectiles::ProjectileKind::Snowball
        );
        game.projectiles.clear();

        // Ender pearl teleports the thrower to its impact position and deals fall damage.
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
            p.yaw = -90.0;
            p.pitch = 0.0;
            p.health = 20.0;
            p.last_damage = None;
            p.inventory[36] = ItemStack::new(data::item_id("ender_pearl").unwrap(), 1);
        }
        assert!(game.handle_ranged_item_use(&uuid));
        assert!(game.players.get(&uuid).unwrap().held_item().is_empty());
        for _ in 0..100 {
            game.tick += 1;
            game.tick_projectiles();
        }
        let p = game.players.get(&uuid).unwrap();
        assert!(p.x > 2.0, "ender pearl should teleport the player forward, x={}", p.x);
        assert!(
            p.health <= 15.01,
            "ender pearl deals fall damage, health={}",
            p.health
        );

        // Skeletons shoot arrows at nearby players.
        game.projectiles.clear();
        game.dropped_items.clear();
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
            p.health = 20.0;
            p.last_damage = None;
        }
        game.spawn_mob(crate::mobs::MobKind::Skeleton, ow, 10.5, -60.0, 0.5);
        game.difficulty = 2;
        game.tick_mobs();
        assert_eq!(game.projectiles.len(), 1, "skeleton should shoot an arrow at the player");
        for _ in 0..30 {
            game.tick += 1;
            game.tick_projectiles();
        }
        let p = game.players.get(&uuid).unwrap();
        assert!(
            p.health < 20.0,
            "skeleton arrow should damage the player, health={}",
            p.health
        );
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
