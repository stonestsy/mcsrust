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
    if !stack.lore.is_empty() {
        let lines = stack
            .lore
            .iter()
            .map(|line| Tag::String(line.clone()))
            .collect();
        fields.push(("lore".to_string(), Tag::List(lines)));
    }
    if let Some(color) = stack.dyed_color {
        fields.push(("dyed_color".to_string(), Tag::Int(color)));
    }
    if stack.unbreakable {
        fields.push(("unbreakable".to_string(), Tag::Byte(1)));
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
    if let Some(Tag::List(lines)) = tag.get("lore") {
        for line in lines {
            if let Some(text) = line.as_str() {
                stack.lore.push(text.to_string());
            }
        }
    }
    stack.dyed_color = int_tag(tag.get("dyed_color")).map(|c| c & 0x00ff_ffff);
    stack.unbreakable = int_tag(tag.get("unbreakable")).is_some_and(|v| v != 0);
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

    #[test]
    fn dispensers_and_droppers_trigger_from_redstone_and_containers() {
        let (server, dir, uuid) = test_server("dispenser");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let arrow = data::item_id("arrow").unwrap();
        let stick = data::item_id("stick").unwrap();
        let stone = data::item_id("stone").unwrap();
        let dispenser_pos = BlockPos::new(4, -60, 4);
        let dispenser_state = data::state_by_property_pairs(
            "dispenser",
            &[("facing", "east"), ("triggered", "false")],
        )
        .unwrap();
        game.set_block_and_broadcast(ow, dispenser_pos, dispenser_state, None);
        let mut state = crate::dispenser::DispenserState::default();
        state.slots[0] = ItemStack::new(arrow, 2);
        state.slots[1] = ItemStack::new(stick, 1);
        game.store_dispenser(ow, dispenser_pos, &state);
        assert!(game.world.block_entity(ow, dispenser_pos.x, dispenser_pos.y, dispenser_pos.z).is_some());

        // 9-slot window: shift-click from player inventory moves items into the container.
        game.players.get_mut(&uuid).unwrap().inventory[9] =
            ItemStack::new(data::item_id("redstone").unwrap(), 3);
        game.open_dispenser(&uuid, ow, dispenser_pos);
        let (wid, sid) = {
            let w = game
                .players
                .get(&uuid)
                .unwrap()
                .open_window
                .as_ref()
                .unwrap();
            assert_eq!(w.kind, crate::containers::WindowKind::Dispenser);
            assert_eq!(w.slots.len(), 9);
            (w.window_id, w.state_id)
        };
        // Window slot 9 is player inventory index 9.
        game.handle_window_click(&uuid, &click(wid, sid, 9, 1));
        assert_eq!(
            data::item_name(
                game.dispensers
                    .get(&(ow, dispenser_pos))
                    .unwrap()
                    .slots
                    .iter()
                    .find(|s| !s.is_empty() && s.item_id != arrow && s.item_id != stick)
                    .map(|s| s.item_id)
                    .unwrap_or(0)
            ),
            Some("redstone"),
            "shift-clicked item should be stored in the dispenser"
        );

        // Powering the dispenser triggers it on the rising edge: an arrow is fired east.
        let power_pos = dispenser_pos.offset(-1, 0, 0);
        let red_block = data::default_state("redstone_block").unwrap();
        game.set_block_and_broadcast(ow, power_pos, red_block, None);
        assert_eq!(
            data::state_property(
                game.world.get_block(ow, dispenser_pos.x, dispenser_pos.y, dispenser_pos.z),
                "triggered"
            ),
            Some("true")
        );
        assert_eq!(game.projectiles.len(), 1, "dispenser should shoot an arrow");
        assert_eq!(
            game.dispensers.get(&(ow, dispenser_pos)).unwrap().slots[0].count,
            1
        );
        game.projectiles.clear();
        game.set_block_and_broadcast(ow, power_pos, 0, None);
        game.set_block_and_broadcast(ow, power_pos, red_block, None);
        assert_eq!(game.projectiles.len(), 1, "second arrow should fire");
        game.projectiles.clear();
        game.set_block_and_broadcast(ow, power_pos, 0, None);
        game.set_block_and_broadcast(ow, power_pos, red_block, None);
        assert!(
            game.dropped_items
                .values()
                .any(|i| i.stack.item_id == stick && i.stack.count == 1),
            "dispenser should eject non-projectile items as dropped entities"
        );
        game.set_block_and_broadcast(ow, power_pos, 0, None);

        // Dropper pushes one item into the container it faces.
        let dropper_pos = BlockPos::new(9, -60, 4);
        let dropper_state = data::state_by_property_pairs(
            "dropper",
            &[("facing", "east"), ("triggered", "false")],
        )
        .unwrap();
        game.set_block_and_broadcast(ow, dropper_pos, dropper_state, None);
        let chest_pos = dropper_pos.offset(1, 0, 0);
        game.set_block_and_broadcast(ow, chest_pos, data::default_state("chest").unwrap(), None);
        let mut dropper = crate::dispenser::DispenserState::default();
        dropper.slots[0] = ItemStack::new(stone, 5);
        game.store_dispenser(ow, dropper_pos, &dropper);
        let dropper_power = dropper_pos.offset(-1, 0, 0);
        game.set_block_and_broadcast(ow, dropper_power, red_block, None);
        let chest = game.load_chest_slots(ow, chest_pos);
        assert_eq!(chest[0].item_id, stone);
        assert_eq!(chest[0].count, 1, "dropper should push one item into the chest");
        assert_eq!(
            game.dispensers.get(&(ow, dropper_pos)).unwrap().slots[0].count,
            4
        );
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blast_furnace_and_smoker_filter_recipes_and_cook_faster() {
        let (server, dir, uuid) = test_server("furnace_kinds");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        let _ = uuid;
        let raw_iron = data::item_id("raw_iron").unwrap();
        let iron_ingot = data::item_id("iron_ingot").unwrap();
        let beef = data::item_id("beef").unwrap();
        let cooked_beef = data::item_id("cooked_beef").unwrap();
        let coal = data::item_id("coal").unwrap();

        // Blast furnace: raw iron -> iron ingot in 100 ticks.
        let blast = BlockPos::new(5, -60, 5);
        game.set_block_and_broadcast(ow, blast, data::default_state("blast_furnace").unwrap(), None);
        let mut state = game.ensure_furnace(ow, blast);
        state.slots[0] = ItemStack::new(raw_iron, 1);
        state.slots[1] = ItemStack::new(coal, 1);
        game.store_furnace(ow, blast, &state);
        for _ in 0..100 {
            game.tick += 1;
            game.tick_furnaces();
        }
        let st = game.furnaces.get(&(ow, blast)).cloned().unwrap();
        assert_eq!(st.slots[2].item_id, iron_ingot);
        assert_eq!(st.slots[2].count, 1);
        assert_eq!(st.cook_total, 100);

        // Blast furnace refuses food.
        let mut state = st.clone();
        state.slots[0] = ItemStack::new(beef, 1);
        state.slots[1] = ItemStack::new(coal, 1);
        state.slots[2] = ItemStack::EMPTY;
        state.burn_time = 0;
        state.cook_time = 0;
        game.store_furnace(ow, blast, &state);
        for _ in 0..150 {
            game.tick += 1;
            game.tick_furnaces();
        }
        let st = game.furnaces.get(&(ow, blast)).cloned().unwrap();
        assert!(st.slots[2].is_empty(), "blast furnace should not cook food");

        // Smoker cooks beef in 100 ticks.
        let smoker = BlockPos::new(7, -60, 5);
        game.set_block_and_broadcast(ow, smoker, data::default_state("smoker").unwrap(), None);
        let mut state = game.ensure_furnace(ow, smoker);
        state.slots[0] = ItemStack::new(beef, 1);
        state.slots[1] = ItemStack::new(coal, 1);
        game.store_furnace(ow, smoker, &state);
        for _ in 0..100 {
            game.tick += 1;
            game.tick_furnaces();
        }
        let st = game.furnaces.get(&(ow, smoker)).cloned().unwrap();
        assert_eq!(st.slots[2].item_id, cooked_beef);
        assert_eq!(st.slots[2].count, 1);
        assert_eq!(st.cook_total, 100);

        // Smoker refuses ore.
        let mut state = st.clone();
        state.slots[0] = ItemStack::new(raw_iron, 1);
        state.slots[1] = ItemStack::new(coal, 1);
        state.slots[2] = ItemStack::EMPTY;
        state.burn_time = 0;
        state.cook_time = 0;
        game.store_furnace(ow, smoker, &state);
        for _ in 0..150 {
            game.tick += 1;
            game.tick_furnaces();
        }
        let st = game.furnaces.get(&(ow, smoker)).cloned().unwrap();
        assert!(st.slots[2].is_empty(), "smoker should not smelt ore");
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hopper_sucks_dropped_items_above() {
        let (server, dir, uuid) = test_server("hopper-suck");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 100.5;
            p.y = -60.0;
            p.z = 100.5;
        }
        let pos = BlockPos::new(12, -60, 12);
        game.set_block_and_broadcast(ow, pos, data::default_state("hopper").unwrap(), None);
        game.ensure_hopper(ow, pos);
        let stone = data::item_id("stone").unwrap();
        game.spawn_item_entity(
            ow,
            12.5,
            -58.5,
            12.5,
            ItemStack::new(stone, 3),
            0.0,
            0.0,
            0.0,
            100,
        );
        game.tick += 1;
        game.tick_hoppers();
        let state = game.ensure_hopper(ow, pos);
        assert_eq!(state.slots[0].item_id, stone);
        assert_eq!(state.slots[0].count, 1, "hopper should suck one item from above");
        assert!(game.dropped_items.values().any(|i| i.stack.count == 2));
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn signs_persist_text_and_frames_hold_items() {
        let (server, dir, uuid) = test_server("signs-frames");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        game.world
            .ensure_chunk(ow, mcs_world::ChunkPos::from_block(0, 0));
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
        }
        // Sign: place block, receive update_sign, verify NBT round trip.
        let sign_pos = BlockPos::new(2, -60, 0);
        game.set_block_and_broadcast(ow, sign_pos, data::default_state("oak_sign").unwrap(), None);
        game.ensure_sign(ow, sign_pos);
        game.handle_update_sign(
            &uuid,
            &mcs_protocol::packet::play::sb::UpdateSign {
                location: sign_pos,
                is_front: true,
                lines: [
                    "Hello \"world\"".into(),
                    "line2".into(),
                    String::new(),
                    "end\\".into(),
                ],
            },
        );
        let stored = game.ensure_sign(ow, sign_pos);
        assert_eq!(stored.front[0], "Hello \"world\"");
        assert_eq!(stored.front[1], "line2");
        assert_eq!(stored.front[3], "end\\");
        assert!(game.world.block_entity(ow, sign_pos.x, sign_pos.y, sign_pos.z).is_some());
        game.handle_update_sign(
            &uuid,
            &mcs_protocol::packet::play::sb::UpdateSign {
                location: sign_pos,
                is_front: false,
                lines: ["Back".into(), String::new(), String::new(), String::new()],
            },
        );
        assert_eq!(game.ensure_sign(ow, sign_pos).back[0], "Back");

        // Item frame: place on top of a block, insert item, rotate, break drops.
        let clicked = BlockPos::new(3, -61, 0);
        assert!(game.place_item_frame(ow, clicked, 1, false));
        let frame_id = game.item_frames.keys().copied().next().unwrap();
        let frame = game.item_frames.get(&frame_id).cloned().unwrap();
        assert_eq!(frame.block_pos, clicked);
        assert_eq!(frame.facing, 1);
        let stick = data::item_id("stick").unwrap();
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.held_slot = 0;
            p.inventory[36] = ItemStack::new(stick, 2);
        }
        let use_entity = mcs_protocol::packet::play::sb::UseEntity {
            target: frame_id,
            hand: 0,
            sneaking: false,
        };
        game.handle_use_entity(&uuid, &use_entity);
        let frame = game.item_frames.get(&frame_id).cloned().unwrap();
        assert_eq!(frame.item.item_id, stick);
        assert_eq!(frame.item.count, 1);
        assert_eq!(game.players.get(&uuid).unwrap().inventory[36].count, 1);
        // Empty hand rotates the held item.
        game.players.get_mut(&uuid).unwrap().inventory[36] = ItemStack::EMPTY;
        game.handle_use_entity(&uuid, &use_entity);
        assert_eq!(game.item_frames.get(&frame_id).unwrap().rotation, 1);
        // Breaking the support block drops and removes the frame.
        game.break_item_frames_on_block(ow, clicked);
        assert!(game.item_frames.is_empty());
        assert!(game.dropped_items.values().any(|i| i.stack.item_id == stick));
        assert!(game
            .dropped_items
            .values()
            .any(|i| data::item_name(i.stack.item_id) == Some("item_frame")));
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_mobs_spawn_and_knockback_applies() {
        let (server, dir, uuid) = test_server("new-mobs");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        game.world
            .ensure_chunk(ow, mcs_world::ChunkPos::from_block(0, 0));
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
        }
        for kind in [
            crate::mobs::MobKind::Spider,
            crate::mobs::MobKind::Enderman,
            crate::mobs::MobKind::Slime,
            crate::mobs::MobKind::IronGolem,
        ] {
            let id = game.spawn_mob(kind, ow, 8.5, -60.0, 8.5);
            let mob = game.mobs.get(&id).unwrap();
            assert!(mob.kind.entity_type() > 0);
            assert_eq!(mob.health, kind.max_health());
        }
        let cow = game.spawn_mob(crate::mobs::MobKind::Cow, ow, 8.5, -60.0, 0.5);
        let x_before = game.mobs.get(&cow).unwrap().x;
        game.knockback_mob(cow, 1.0, 0.0, 0.5);
        assert_eq!(game.mobs.get(&cow).unwrap().vx, 0.5);
        game.tick += 1;
        game.tick_mobs();
        let mob = game.mobs.get(&cow).unwrap();
        assert!(mob.x > x_before + 0.3, "knockback should move the mob, x={}", mob.x);
        assert!(
            mob.vx < 0.5 && mob.vx > 0.0,
            "knockback velocity should decay, vx={}",
            mob.vx
        );
        for _ in 0..60 {
            game.tick += 1;
            game.tick_mobs();
        }
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vehicles_place_mount_storage_and_break() {
        let (server, dir, uuid) = test_server("vehicles");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        game.world
            .ensure_chunk(ow, mcs_world::ChunkPos::from_block(0, 0));
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
            p.held_slot = 0;
            p.inventory[36] = ItemStack::new(data::item_id("chest_minecart").unwrap(), 2);
        }
        let rail_pos = BlockPos::new(2, -60, 2);
        game.set_block_and_broadcast(ow, rail_pos, data::default_state("rail").unwrap(), None);
        let stone = data::item_id("stone").unwrap();
        assert!(game.handle_vehicle_item_on(&uuid, ow, rail_pos, 1));
        let vehicle_id = *game.vehicles.keys().next().unwrap();
        let vehicle = game.vehicles.get(&vehicle_id).cloned().unwrap();
        assert!(matches!(
            vehicle.kind,
            crate::vehicles::VehicleKind::ChestMinecart
        ));
        assert_eq!(
            game.players.get(&uuid).unwrap().inventory[36].count,
            1,
            "minecart item consumed"
        );
        // Open the storage window and shift-click stone from the inventory into the cart.
        game.players.get_mut(&uuid).unwrap().inventory[10] = ItemStack::new(stone, 5);
        let open = mcs_protocol::packet::play::sb::UseEntity {
            target: vehicle_id,
            hand: 0,
            sneaking: false,
        };
        game.handle_use_entity(&uuid, &open);
        let (window_id, state_id) = {
            let w = game.players.get(&uuid).unwrap().open_window.clone().unwrap();
            assert_eq!(w.kind, crate::containers::WindowKind::Chest);
            assert_eq!(w.vehicle, Some(vehicle_id));
            (w.window_id, w.state_id)
        };
        // inventory[10] maps to window slot 27 + (10 - 9) = 28.
        game.handle_window_click(&uuid, &click(window_id, state_id, 28, 1));
        let vehicle = game.vehicles.get(&vehicle_id).unwrap().clone();
        assert_eq!(vehicle.slots[0].item_id, stone);
        assert_eq!(vehicle.slots[0].count, 5);
        game.handle_container_close(&uuid, window_id);
        // Sneak + right click mounts; vehicle_move drives the vehicle; sneak dismounts.
        let sneak_use = mcs_protocol::packet::play::sb::UseEntity {
            target: vehicle_id,
            hand: 0,
            sneaking: true,
        };
        game.handle_use_entity(&uuid, &sneak_use);
        assert_eq!(game.vehicles.get(&vehicle_id).unwrap().passenger, Some(uuid));
        game.handle_vehicle_move(
            &uuid,
            &mcs_protocol::packet::play::sb::VehicleMove {
                x: 3.5,
                y: -59.88,
                z: 2.5,
                yaw: 10.0,
                pitch: 0.0,
                on_ground: true,
            },
        );
        game.tick += 1;
        game.tick_vehicles();
        assert!((game.vehicles.get(&vehicle_id).unwrap().x - 3.5).abs() < 1e-6);
        assert_eq!(game.players.get(&uuid).unwrap().x, 3.5);
        assert!(game.dismount_vehicle(&uuid));
        assert!(game.vehicles.get(&vehicle_id).unwrap().passenger.is_none());
        // Breaking drops the cart and its stored items.
        game.break_vehicle(vehicle_id);
        assert!(game.vehicles.is_empty());
        assert!(game
            .dropped_items
            .values()
            .any(|i| data::item_name(i.stack.item_id) == Some("chest_minecart")));
        assert!(game
            .dropped_items
            .values()
            .any(|i| i.stack.item_id == stone && i.stack.count == 5));
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hopper_minecart_sucks_items_and_pushes_to_chest() {
        let (server, dir, uuid) = test_server("hopper-minecart");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        game.world
            .ensure_chunk(ow, mcs_world::ChunkPos::from_block(8, 8));
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
            p.held_slot = 0;
            p.inventory[36] = ItemStack::new(data::item_id("hopper_minecart").unwrap(), 1);
        }
        let chest_pos = BlockPos::new(8, -61, 8);
        game.set_block_and_broadcast(ow, chest_pos, data::default_state("chest").unwrap(), None);
        // Use the hopper minecart on the chest's top face: the cart sits in the air above it.
        assert!(game.handle_vehicle_item_on(&uuid, ow, chest_pos, 1));
        let vehicle_id = *game.vehicles.keys().next().unwrap();
        let stone = data::item_id("stone").unwrap();
        game.spawn_item_entity(
            ow,
            8.5,
            -59.0,
            8.5,
            ItemStack::new(stone, 3),
            0.0,
            0.0,
            0.0,
            100,
        );
        game.tick += 1;
        game.tick_vehicles();
        let vehicle = game.vehicles.get(&vehicle_id).unwrap().clone();
        assert_eq!(vehicle.slots[0].item_id, stone);
        assert_eq!(
            vehicle.slots[0].count, 2,
            "the hopper minecart sucked the whole stack and pushed one item down"
        );
        assert!(game.dropped_items.is_empty());
        let chest = game.load_chest_slots(ow, chest_pos);
        assert_eq!(chest[0].item_id, stone);
        assert_eq!(chest[0].count, 1);
        for _ in 0..9 {
            game.tick += 1;
            game.tick_vehicles();
        }
        let vehicle = game.vehicles.get(&vehicle_id).unwrap().clone();
        assert_eq!(vehicle.slots[0].count, 1, "another item pushed into the chest");
        let chest = game.load_chest_slots(ow, chest_pos);
        assert_eq!(chest[0].count, 2);
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn merchant_trades_consume_inputs_and_award_xp() {
        let (server, dir, uuid) = test_server("merchant");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        game.world
            .ensure_chunk(ow, mcs_world::ChunkPos::from_block(0, 0));
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
        }
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.inventory[12] = ItemStack::new(data::item_id("wheat").unwrap(), 20);
            p.inventory[13] = ItemStack::new(data::item_id("emerald").unwrap(), 2);
        }
        let villager = game.spawn_mob(crate::mobs::MobKind::Villager, ow, 2.5, -60.0, 0.5);
        let use_entity = mcs_protocol::packet::play::sb::UseEntity {
            target: villager,
            hand: 0,
            sneaking: false,
        };
        game.handle_use_entity(&uuid, &use_entity);
        let (window_id, state_id) = {
            let w = game
                .players
                .get(&uuid)
                .unwrap()
                .open_window
                .clone()
                .expect("merchant window");
            assert_eq!(w.kind, crate::containers::WindowKind::Merchant);
            assert_eq!(w.slots[0].item_id, data::item_id("wheat").unwrap());
            assert_eq!(w.slots[0].count, 20);
            assert_eq!(w.slots[2].item_id, data::item_id("emerald").unwrap());
            (w.window_id, w.state_id)
        };
        game.handle_window_click(&uuid, &click(window_id, state_id, 2, 0));
        {
            let p = game.players.get(&uuid).unwrap();
            assert_eq!(p.cursor.item_id, data::item_id("emerald").unwrap());
            assert_eq!(p.cursor.count, 1);
            assert!(p.experience_total > 0);
            assert!(p.inventory[12].is_empty(), "20 wheat consumed from the inventory");
            assert_eq!(p.inventory[13].count, 2, "emeralds untouched by the wheat trade");
        }
        // Select the 1 emerald -> 6 bread trade and shift-click the result.
        game.players.get_mut(&uuid).unwrap().cursor = ItemStack::EMPTY;
        game.handle_select_trade(
            &uuid,
            &mcs_protocol::packet::play::sb::SelectTrade { slot: 1 },
        );
        let (window_id, state_id) = {
            let w = game.players.get(&uuid).unwrap().open_window.clone().unwrap();
            assert_eq!(w.slots[0].item_id, data::item_id("emerald").unwrap());
            assert_eq!(w.slots[2].item_id, data::item_id("bread").unwrap());
            (w.window_id, w.state_id)
        };
        game.handle_window_click(&uuid, &click(window_id, state_id, 2, 1));
        {
            let p = game.players.get(&uuid).unwrap();
            assert!(p
                .inventory
                .iter()
                .any(|s| data::item_name(s.item_id) == Some("bread") && s.count == 6));
            assert_eq!(p.inventory[13].count, 1, "one emerald consumed from the inventory");
            assert!(p.cursor.is_empty());
        }
        // Ghost preview slots are never returned as items when the window closes.
        game.handle_container_close(&uuid, window_id);
        {
            let p = game.players.get(&uuid).unwrap();
            assert_eq!(p.inventory[13].count, 1);
            assert_eq!(
                p.inventory
                    .iter()
                    .filter(|s| data::item_name(s.item_id) == Some("emerald"))
                    .map(|s| s.count)
                    .sum::<i32>(),
                1
            );
        }
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn workstations_stonecutter_smithing_grindstone_and_beacon() {
        let (server, dir, uuid) = test_server("workstations");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        game.world
            .ensure_chunk(ow, mcs_world::ChunkPos::from_block(0, 0));
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
            p.held_slot = 0;
        }
        let pos = BlockPos::new(3, -60, 3);
        // Stonecutter: stone -> 2 stone slabs.
        game.open_stonecutter(&uuid, ow, pos);
        game.players.get_mut(&uuid).unwrap().inventory[9] =
            ItemStack::new(data::item_id("stone").unwrap(), 2);
        let w = game.players.get(&uuid).unwrap().open_window.clone().unwrap();
        // inventory[9] maps to window slot 2 + (9 - 9) = 2.
        game.handle_window_click(&uuid, &click(w.window_id, w.state_id, 2, 1));
        let w = game.players.get(&uuid).unwrap().open_window.clone().unwrap();
        assert_eq!(data::item_name(w.slots[0].item_id), Some("stone"));
        assert_eq!(data::item_name(w.slots[1].item_id), Some("stone_slab"));
        assert_eq!(w.slots[1].count, 2);
        game.handle_window_click(&uuid, &click(w.window_id, w.state_id, 1, 0));
        {
            let p = game.players.get(&uuid).unwrap();
            assert_eq!(data::item_name(p.cursor.item_id), Some("stone_slab"));
            assert_eq!(p.cursor.count, 2);
            assert_eq!(p.open_window.as_ref().unwrap().slots[0].count, 1);
        }
        game.players.get_mut(&uuid).unwrap().cursor = ItemStack::EMPTY;
        let wid = game.players.get(&uuid).unwrap().open_window.as_ref().unwrap().window_id;
        game.handle_container_close(&uuid, wid);

        // Smithing: template + diamond sword + netherite ingot -> netherite sword.
        game.open_smithing(&uuid, ow, pos);
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.inventory[9] = ItemStack::new(
                data::item_id("netherite_upgrade_smithing_template").unwrap(),
                1,
            );
            p.inventory[10] = ItemStack::new(data::item_id("diamond_sword").unwrap(), 1);
            p.inventory[11] = ItemStack::new(data::item_id("netherite_ingot").unwrap(), 1);
        }
        // Window slots: container 4; inventory[9..12] -> 4, 5, 6.
        for slot in [4i16, 5, 6] {
            let w = game.players.get(&uuid).unwrap().open_window.clone().unwrap();
            game.handle_window_click(&uuid, &click(w.window_id, w.state_id, slot, 1));
        }
        let w = game.players.get(&uuid).unwrap().open_window.clone().unwrap();
        assert_eq!(data::item_name(w.slots[3].item_id), Some("netherite_sword"));
        game.handle_window_click(&uuid, &click(w.window_id, w.state_id, 3, 0));
        {
            let p = game.players.get(&uuid).unwrap();
            assert_eq!(data::item_name(p.cursor.item_id), Some("netherite_sword"));
            let w = p.open_window.as_ref().unwrap();
            assert!(w.slots[1].is_empty() && w.slots[2].is_empty());
            assert!(!w.slots[0].is_empty(), "the template is reusable");
        }
        game.players.get_mut(&uuid).unwrap().cursor = ItemStack::EMPTY;
        let wid = game.players.get(&uuid).unwrap().open_window.as_ref().unwrap().window_id;
        game.handle_container_close(&uuid, wid);

        // Grindstone: removes enchantments.
        game.open_grindstone(&uuid, ow, pos);
        game.players.get_mut(&uuid).unwrap().inventory[9] =
            ItemStack::new(data::item_id("diamond_sword").unwrap(), 1).with_enchantment(33, 3);
        let w = game.players.get(&uuid).unwrap().open_window.clone().unwrap();
        game.handle_window_click(&uuid, &click(w.window_id, w.state_id, 3, 1));
        let w = game.players.get(&uuid).unwrap().open_window.clone().unwrap();
        assert_eq!(w.slots[0].item_id, data::item_id("diamond_sword").unwrap());
        assert_eq!(w.slots[2].item_id, data::item_id("diamond_sword").unwrap());
        assert!(w.slots[2].enchantments.is_empty());
        game.handle_window_click(&uuid, &click(w.window_id, w.state_id, 2, 0));
        {
            let p = game.players.get(&uuid).unwrap();
            assert!(p.cursor.enchantments.is_empty());
            assert!(p.open_window.as_ref().unwrap().slots[0].is_empty());
        }
        game.players.get_mut(&uuid).unwrap().cursor = ItemStack::EMPTY;
        let wid = game.players.get(&uuid).unwrap().open_window.as_ref().unwrap().window_id;
        game.handle_container_close(&uuid, wid);

        // Beacon: build a 3×3 pyramid layer, then confirm the primary effect.
        let iron_block = data::default_state("iron_block").unwrap();
        for dx in -1..=1 {
            for dz in -1..=1 {
                game.set_block_and_broadcast(
                    ow,
                    BlockPos::new(4 + dx, -61, 4 + dz),
                    iron_block,
                    None,
                );
            }
        }
        game.set_block_and_broadcast(
            ow,
            BlockPos::new(4, -60, 4),
            data::default_state("beacon").unwrap(),
            None,
        );
        game.open_beacon(&uuid, ow, BlockPos::new(4, -60, 4));
        game.players.get_mut(&uuid).unwrap().inventory[9] =
            ItemStack::new(data::item_id("emerald").unwrap(), 2);
        let w = game.players.get(&uuid).unwrap().open_window.clone().unwrap();
        game.handle_window_click(&uuid, &click(w.window_id, w.state_id, 1, 1));
        assert_eq!(
            game.players.get(&uuid).unwrap().open_window.as_ref().unwrap().slots[0].count,
            2
        );
        game.handle_set_beacon_effect(
            &uuid,
            &mcs_protocol::packet::play::sb::SetBeaconEffect {
                primary_effect: Some(i32::from(crate::effects::SPEED)),
                secondary_effect: None,
            },
        );
        {
            let p = game.players.get(&uuid).unwrap();
            assert_eq!(crate::effects::has_effect(p, crate::effects::SPEED), Some(0));
            assert_eq!(
                p.open_window.as_ref().unwrap().slots[0].count,
                1,
                "one payment item consumed"
            );
        }
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn respawn_resets_the_client_terrain_loader() {
        let dir = std::env::temp_dir().join(format!("mcsrust-be-respawn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut config = Config::default();
        config.world = dir.join("world").to_string_lossy().to_string();
        config.save_interval = 0;
        config.level_type = "flat".to_string();
        let server = Server::new(config).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(512);
        let uuid = crate::auth::offline_uuid("Respawner");
        let mut game = server.game.lock().unwrap();
        game.add_player(
            &server,
            NewPlayer {
                uuid,
                name: "Respawner".into(),
                tx,
                cancel: CancelToken::new(),
                settings: ClientSettings::default(),
            },
        )
        .unwrap();
        while rx.try_recv().is_ok() {}
        // Pretend some entities were already tracked before dying.
        game.players.get_mut(&uuid).unwrap().known_entities.insert(4242);
        assert!(game.kill_player(&uuid));
        while rx.try_recv().is_ok() {}
        game.handle_respawn(&uuid);
        let mut saw_respawn = false;
        let mut saw_chunks_load_start = false;
        while let Ok(packet) = rx.try_recv() {
            if packet.id == mcs_protocol::packet::play::cb::RESPAWN {
                saw_respawn = true;
            }
            if packet.id == mcs_protocol::packet::play::cb::GAME_EVENT {
                let mut r = packet.reader();
                let reason = r.read_u8().unwrap();
                let _value = r.read_f32().unwrap();
                if reason == 13 {
                    saw_chunks_load_start = true;
                }
            }
        }
        assert!(saw_respawn, "respawn packet sent");
        assert!(
            saw_chunks_load_start,
            "GameEvent 13 must follow respawn so the client leaves the loading screen"
        );
        let player = game.players.get(&uuid).unwrap();
        assert!(!player.dead);
        assert!(player.sent_chunks.is_empty(), "chunks are streamed again after respawn");
        assert!(
            player.known_entities.is_empty(),
            "tracked entities must be re-sent after the client rebuilds its level"
        );
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn beacon_pyramid_levels_secondary_effects_and_refresh() {
        let (server, dir, uuid) = test_server("beacon-pyramid");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        game.world
            .ensure_chunk(ow, mcs_world::ChunkPos::from_block(0, 0));
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
            p.health = 20.0;
        }
        let pos = BlockPos::new(2, -60, 2);
        let layers = [
            ("iron_block", 1),
            ("gold_block", 2),
            ("diamond_block", 3),
            ("emerald_block", 4),
        ];
        for (name, r) in layers {
            let block = data::default_state(name).unwrap();
            for dx in -r..=r {
                for dz in -r..=r {
                    game.set_block_and_broadcast(
                        ow,
                        BlockPos::new(pos.x + dx, pos.y - r, pos.z + dz),
                        block,
                        None,
                    );
                }
            }
        }
        game.set_block_and_broadcast(ow, pos, data::default_state("beacon").unwrap(), None);
        assert_eq!(crate::workstations::beacon_level(&mut game.world, ow, pos), 4);
        // Removing a block from the second layer caps the pyramid at level 1.
        game.set_block_and_broadcast(ow, BlockPos::new(pos.x + 2, pos.y - 2, pos.z), 0, None);
        assert_eq!(crate::workstations::beacon_level(&mut game.world, ow, pos), 1);
        game.set_block_and_broadcast(
            ow,
            BlockPos::new(pos.x + 2, pos.y - 2, pos.z),
            data::default_state("gold_block").unwrap(),
            None,
        );
        assert_eq!(crate::workstations::beacon_level(&mut game.world, ow, pos), 4);

        // Open the beacon window with payment and select a primary + secondary effect.
        game.open_beacon(&uuid, ow, pos);
        game.players.get_mut(&uuid).unwrap().inventory[9] =
            ItemStack::new(data::item_id("emerald").unwrap(), 3);
        let w = game.players.get(&uuid).unwrap().open_window.clone().unwrap();
        game.handle_window_click(&uuid, &click(w.window_id, w.state_id, 1, 1));
        game.handle_set_beacon_effect(
            &uuid,
            &mcs_protocol::packet::play::sb::SetBeaconEffect {
                primary_effect: Some(i32::from(crate::effects::HASTE)),
                secondary_effect: Some(i32::from(crate::effects::SPEED)),
            },
        );
        {
            let p = game.players.get(&uuid).unwrap();
            assert_eq!(
                crate::effects::has_effect(p, crate::effects::HASTE),
                Some(1),
                "a level 4 pyramid upgrades the primary effect to level II"
            );
            assert_eq!(
                crate::effects::has_effect(p, crate::effects::SPEED),
                Some(0),
                "level 4 enables the secondary effect"
            );
            assert_eq!(
                p.open_window.as_ref().unwrap().slots[0].count,
                2,
                "one payment item consumed"
            );
        }
        assert!(game.beacons.contains_key(&(ow, pos)));

        // With the pyramid reduced to level 1 a secondary effect is rejected.
        game.set_block_and_broadcast(ow, BlockPos::new(pos.x + 2, pos.y - 2, pos.z), 0, None);
        game.handle_set_beacon_effect(
            &uuid,
            &mcs_protocol::packet::play::sb::SetBeaconEffect {
                primary_effect: Some(i32::from(crate::effects::STRENGTH)),
                secondary_effect: Some(i32::from(crate::effects::RESISTANCE)),
            },
        );
        assert_eq!(
            game.players.get(&uuid).unwrap().open_window.as_ref().unwrap().slots[0].count,
            2,
            "invalid secondary selection must not consume payment"
        );
        game.handle_set_beacon_effect(
            &uuid,
            &mcs_protocol::packet::play::sb::SetBeaconEffect {
                primary_effect: Some(i32::from(crate::effects::STRENGTH)),
                secondary_effect: None,
            },
        );
        {
            let p = game.players.get(&uuid).unwrap();
            assert_eq!(crate::effects::has_effect(p, crate::effects::STRENGTH), Some(0));
            assert_eq!(p.open_window.as_ref().unwrap().slots[0].count, 1);
        }

        // Breaking the beacon removes it from the active beacon tick list.
        game.set_block_and_broadcast(ow, pos, 0, None);
        game.tick = 20;
        game.tick_beacons();
        assert!(game.beacons.is_empty(), "a broken beacon stops granting effects");
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lectern_stores_syncs_and_drops_books() {
        let (server, dir, uuid) = test_server("lectern");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        game.world
            .ensure_chunk(ow, mcs_world::ChunkPos::from_block(0, 0));
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
            p.held_slot = 0;
        }
        let pos = BlockPos::new(3, -60, 0);
        let lectern_state = data::state_by_property_pairs(
            "lectern",
            &[("facing", "north"), ("has_book", "false"), ("powered", "false")],
        )
        .or_else(|| data::default_state("lectern"))
        .unwrap();
        game.set_block_and_broadcast(ow, pos, lectern_state, None);
        let book_id = data::item_id("book").unwrap();
        let held = ItemStack::new(book_id, 1);
        game.players.get_mut(&uuid).unwrap().inventory[36] = held.clone();
        // Using a book on the empty lectern places it and consumes the held item.
        crate::workstations::use_lectern(&mut game, &uuid, ow, pos, &held, 0);
        assert!(game.players.get(&uuid).unwrap().inventory[36].is_empty());
        assert_eq!(
            game.ensure_lectern_book(ow, pos).map(|b| b.item_id),
            Some(book_id)
        );
        assert_eq!(
            data::state_property(game.world.get_block(ow, pos.x, pos.y, pos.z), "has_book"),
            Some("true")
        );
        // Using the lectern with an empty hand opens the window with the stored book.
        crate::workstations::use_lectern(&mut game, &uuid, ow, pos, &ItemStack::EMPTY, 0);
        let w = game.players.get(&uuid).unwrap().open_window.clone().unwrap();
        assert_eq!(w.kind, crate::containers::WindowKind::Lectern);
        assert_eq!(w.slots[0].item_id, book_id);
        // Taking the book out clears the lectern; closing returns it via the cursor.
        game.handle_window_click(&uuid, &click(w.window_id, w.state_id, 0, 0));
        assert_eq!(game.ensure_lectern_book(ow, pos), None);
        assert_eq!(
            data::state_property(game.world.get_block(ow, pos.x, pos.y, pos.z), "has_book"),
            Some("false")
        );
        game.handle_container_close(&uuid, w.window_id);
        assert!(game.players.get(&uuid).unwrap().inventory.iter().any(|s| s.item_id == book_id));
        // Placing a book again and breaking the lectern drops it as an item entity.
        crate::workstations::use_lectern(&mut game, &uuid, ow, pos, &held, 0);
        assert!(game.ensure_lectern_book(ow, pos).is_some());
        game.drop_lectern_contents(ow, pos);
        assert!(game.ensure_lectern_book(ow, pos).is_none());
        assert!(game
            .dropped_items
            .values()
            .any(|i| i.stack.item_id == book_id));
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn merchant_unlocks_trades_with_level_and_restocks() {
        let (server, dir, uuid) = test_server("merchant-levels");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        game.world
            .ensure_chunk(ow, mcs_world::ChunkPos::from_block(0, 0));
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
        }
        let villager = game.spawn_mob(crate::mobs::MobKind::Villager, ow, 2.5, -60.0, 0.5);
        game.handle_use_entity(
            &uuid,
            &mcs_protocol::packet::play::sb::UseEntity {
                target: villager,
                hand: 0,
                sneaking: false,
            },
        );
        let window_id = game
            .players
            .get(&uuid)
            .unwrap()
            .open_window
            .as_ref()
            .unwrap()
            .window_id;
        {
            let session = game.merchant_sessions.get(&uuid).unwrap();
            assert_eq!(session.level(), 1);
            assert_eq!(crate::merchant::trade_list_packet(window_id, session).trades.len(), 2);
        }
        // Earning 10 experience raises the villager to level 2 and unlocks two more offers.
        {
            let session = game.merchant_sessions.get_mut(&uuid).unwrap();
            session.uses[0] = 5; // 5 × 2 xp
        }
        {
            let session = game.merchant_sessions.get(&uuid).unwrap();
            assert_eq!(session.level(), 2);
            assert_eq!(crate::merchant::trade_list_packet(window_id, session).trades.len(), 4);
        }
        game.handle_select_trade(
            &uuid,
            &mcs_protocol::packet::play::sb::SelectTrade { slot: 2 },
        );
        {
            let w = game.players.get(&uuid).unwrap().open_window.clone().unwrap();
            assert_eq!(w.slots[0].item_id, data::item_id("potato").unwrap());
            assert_eq!(w.slots[0].count, 16);
            assert_eq!(w.slots[2].item_id, data::item_id("emerald").unwrap());
        }
        // The next half-day period restocks all trades.
        game.world.day_time += 12_000;
        game.open_merchant(&uuid);
        let session = game.merchant_sessions.get(&uuid).unwrap();
        assert!(session.uses.iter().all(|&u| u == 0), "trades restock on a new half-day");
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn paintings_sign_wax_dye_and_new_item_components() {
        let (server, dir, uuid) = test_server("paintings-signs");
        let mut game = server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        game.world
            .ensure_chunk(ow, mcs_world::ChunkPos::from_block(0, 0));
        {
            let p = game.players.get_mut(&uuid).unwrap();
            p.x = 0.5;
            p.y = -60.0;
            p.z = 0.5;
            p.held_slot = 0;
            p.inventory[36] = ItemStack::EMPTY;
        }
        // Painting mounted on the east face of a wall block.
        let wall = BlockPos::new(2, -60, 0);
        game.set_block_and_broadcast(ow, wall, data::default_state("stone").unwrap(), None);
        assert!(game.place_painting(ow, wall, 5));
        let painting_id = game.paintings.keys().copied().next().unwrap();
        let painting = game.paintings.get(&painting_id).unwrap().clone();
        assert_eq!(painting.facing, 5);
        assert_eq!(game.painting_snapshots().len(), 1);
        game.break_paintings_on_block(ow, wall);
        assert!(game.paintings.is_empty());
        assert!(game
            .dropped_items
            .values()
            .any(|i| data::item_name(i.stack.item_id) == Some("painting")));

        // Signs: honeycomb waxes, dye recolors, glow ink sac makes text glow.
        let sign_pos = BlockPos::new(4, -60, 0);
        game.set_block_and_broadcast(ow, sign_pos, data::default_state("oak_sign").unwrap(), None);
        game.ensure_sign(ow, sign_pos);
        let honeycomb = ItemStack::new(data::item_id("honeycomb").unwrap(), 1);
        game.players.get_mut(&uuid).unwrap().inventory[36] = honeycomb.clone();
        assert!(crate::signs::interact_sign(&mut game, &uuid, ow, sign_pos, &honeycomb, 0));
        assert!(game.ensure_sign(ow, sign_pos).waxed);
        assert!(game.players.get(&uuid).unwrap().inventory[36].is_empty());
        game.handle_update_sign(
            &uuid,
            &mcs_protocol::packet::play::sb::UpdateSign {
                location: sign_pos,
                is_front: true,
                lines: ["blocked".into(), String::new(), String::new(), String::new()],
            },
        );
        assert_eq!(game.ensure_sign(ow, sign_pos).front[0], "", "waxed signs reject edits");
        let red = ItemStack::new(data::item_id("red_dye").unwrap(), 1);
        game.players.get_mut(&uuid).unwrap().inventory[36] = red.clone();
        assert!(crate::signs::interact_sign(&mut game, &uuid, ow, sign_pos, &red, 0));
        let state = game.ensure_sign(ow, sign_pos);
        assert_eq!(state.front_color, "red");
        let glow = ItemStack::new(data::item_id("glow_ink_sac").unwrap(), 1);
        assert!(crate::signs::interact_sign(&mut game, &uuid, ow, sign_pos, &glow, 0));
        let state = game.ensure_sign(ow, sign_pos);
        assert!(state.front_glowing && state.waxed && state.front_color == "red");

        // Additional item data components survive NBT round trips.
        let fancy = ItemStack::new(data::item_id("leather_chestplate").unwrap(), 1)
            .with_lore(vec!["line one".into(), "line two".into()])
            .with_dyed_color(0x123456)
            .with_unbreakable(true);
        let nbt = crate::block_entities::item_to_nbt(&fancy, Some(0)).unwrap();
        let (_, parsed) = crate::block_entities::item_from_nbt(&nbt).unwrap();
        assert_eq!(
            parsed.lore,
            vec!["line one".to_string(), "line two".to_string()]
        );
        assert_eq!(parsed.dyed_color, Some(0x123456));
        assert!(parsed.unbreakable);
        drop(game);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
