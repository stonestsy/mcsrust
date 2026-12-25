//! Gameplay data: block hardness, drops, light emission, tool rules and state properties.
//!
//! Vanilla derives these values from block tags and loot tables. This server embeds compact
//! curated tables that cover the blocks players normally interact with; unknown blocks fall
//! back to sensible defaults (hardness 1.0, no light, no special drops).

use crate::{block_name, block_state, default_state, item_id, state_by_name_props};

/// Light emitted by a block state (0..=15).
pub(crate) fn emission_for_state(name: &str, props: &str) -> u8 {
    match name {
        "torch" | "wall_torch" => 14,
        "soul_torch" | "wall_soul_torch" => 10,
        "redstone_torch" | "redstone_wall_torch" => {
            if props.contains("lit=true") {
                7
            } else {
                0
            }
        }
        "glowstone"
        | "jack_o_lantern"
        | "lantern"
        | "soul_lantern"
        | "sea_lantern"
        | "shroomlight"
        | "beacon"
        | "conduit"
        | "campfire"
        | "soul_campfire"
        | "lava"
        | "fire"
        | "soul_fire"
        | "ochre_froglight"
        | "verdant_froglight"
        | "pearlescent_froglight" => 15,
        "end_rod" => 14,
        "crying_obsidian" => 10,
        "glow_lichen" => 7,
        "magma_block" => 3,
        _ => 0,
    }
}

/// Whether a block has collision (mobs and item physics use this).
pub(crate) fn solid_for_state(name: &str) -> bool {
    if matches!(
        name,
        "air" | "cave_air" | "void_air" | "water" | "lava" | "bubble_column" | "light"
    ) {
        return false;
    }
    if matches!(
        name,
        "short_grass"
            | "tall_grass"
            | "fern"
            | "large_fern"
            | "dead_bush"
            | "seagrass"
            | "tall_seagrass"
            | "fire"
            | "soul_fire"
            | "snow"
            | "vine"
            | "glow_lichen"
            | "structure_void"
            | "barrier"
            | "cobweb"
            | "torch"
            | "redstone_wire"
            | "tripwire"
            | "lever"
            | "wheat"
            | "carrots"
            | "potatoes"
            | "beetroots"
            | "sugar_cane"
            | "lily_pad"
            | "sweet_berry_bush"
            | "bamboo"
            | "moss_carpet"
            | "pink_petals"
            | "leaf_litter"
            | "bush"
            | "dandelion"
            | "poppy"
            | "blue_orchid"
            | "allium"
            | "azure_bluet"
            | "red_tulip"
            | "orange_tulip"
            | "white_tulip"
            | "pink_tulip"
            | "oxeye_daisy"
            | "cornflower"
            | "lily_of_the_valley"
            | "sunflower"
            | "lilac"
            | "rose_bush"
            | "peony"
            | "brown_mushroom"
            | "red_mushroom"
            | "kelp"
            | "kelp_plant"
    ) {
        return false;
    }
    if name.ends_with("_sapling")
        || name.ends_with("_sign")
        || name.ends_with("_button")
        || name.ends_with("_pressure_plate")
        || name.ends_with("_torch")
        || name.ends_with("_rail")
        || name.ends_with("_banner")
        || name.ends_with("_carpet")
        || name.ends_with("_coral")
        || name.ends_with("_coral_fan")
        || name.ends_with("_tulip")
    {
        return false;
    }
    true
}

/// Hardness by block name (seconds). Negative values are unbreakable.
pub fn block_hardness_name(name: &str) -> f32 {
    match name {
        "bedrock" | "barrier" | "structure_void" | "command_block" | "chain_command_block"
        | "repeating_command_block" | "end_portal_frame" | "end_portal" | "end_gateway"
        | "nether_portal" | "reinforced_deepslate" => return -1.0,
        "air" | "cave_air" | "void_air" | "water" | "lava" | "fire" | "soul_fire" => return -1.0,
        "stone" | "deepslate" | "granite" | "diorite" | "andesite" | "tuff" | "calcite" => 1.5,
        "cobblestone" | "mossy_cobblestone" | "cobbled_deepslate" => 2.0,
        "coal_ore" | "iron_ore" | "copper_ore" | "gold_ore" | "diamond_ore" | "emerald_ore"
        | "lapis_ore" | "redstone_ore" => 3.0,
        "deepslate_coal_ore" | "deepslate_iron_ore" | "deepslate_copper_ore"
        | "deepslate_gold_ore" | "deepslate_diamond_ore" | "deepslate_emerald_ore"
        | "deepslate_lapis_ore" | "deepslate_redstone_ore" => 4.5,
        "crafting_table" | "chest" | "trapped_chest" | "barrel" | "furnace" | "bookshelf" => 2.5,
        "dirt" | "coarse_dirt" | "rooted_dirt" | "sand" | "red_sand" | "gravel" | "clay"
        | "soul_sand" | "soul_soil" | "mud" | "ice" | "packed_ice" | "blue_ice" => 0.5,
        "grass_block" | "mycelium" | "podzol" | "dirt_path" | "farmland" => 0.6,
        "glass" | "glass_pane" | "glowstone" | "redstone_lamp" | "sea_lantern" => 0.3,
        "redstone_block" | "iron_block" | "gold_block" | "diamond_block" | "emerald_block"
        | "lapis_block" | "copper_block" | "coal_block" => 5.0,
        "netherrack" => 0.4,
        "end_stone" => 3.0,
        "obsidian" | "crying_obsidian" | "ancient_debris" | "respawn_anchor" | "netherite_block" => 50.0,
        "snow" => 0.1,
        "torch" | "wall_torch" | "soul_torch" | "wall_soul_torch" | "redstone_wire"
        | "redstone_torch" | "redstone_wall_torch" | "lever" | "tripwire" | "wheat" | "carrots"
        | "potatoes" | "beetroots" | "short_grass" | "tall_grass" | "fern" | "large_fern"
        | "dead_bush" | "seagrass" | "tall_seagrass" | "sugar_cane" | "lily_pad" => 0.0,
        _ => {
            if name.ends_with("_log") || name.ends_with("_wood") || name.ends_with("_planks")
                || name.ends_with("_fence") || name.ends_with("_gate") || name.ends_with("_door")
                || name.ends_with("_trapdoor") || name.ends_with("_slab") || name.ends_with("_stairs")
            {
                2.0
            } else if name.ends_with("_leaves") || name.ends_with("_sapling") {
                0.2
            } else if name.ends_with("_ore") {
                3.0
            } else if name.ends_with("_terracotta") || name.ends_with("_concrete") {
                1.8
            } else if name.ends_with("_wool") || name.ends_with("_carpet") {
                0.8
            } else {
                1.0
            }
        }
    }
}

/// Hardness of a block state (seconds, negative when unbreakable).
pub fn block_hardness(state: u16) -> f32 {
    block_hardness_name(block_name(state))
}

const FOODS_TEXT: &str = include_str!("../assets/foods_775.txt");

/// `(food points, saturation)` for an edible item.
pub fn food_stats(item_id: i32) -> Option<(i32, f32)> {
    static FOODS: std::sync::OnceLock<std::collections::HashMap<i32, (i32, f32)>> =
        std::sync::OnceLock::new();
    let map = FOODS.get_or_init(|| {
        let mut map = std::collections::HashMap::new();
        for line in FOODS_TEXT.lines() {
            let mut parts = line.split('|');
            let (Some(id), Some(_name), Some(hunger), Some(sat)) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let (Ok(id), Ok(hunger), Ok(sat)) = (
                id.parse::<i32>(),
                hunger.parse::<i32>(),
                sat.parse::<f32>(),
            ) else {
                continue;
            };
            map.insert(id, (hunger, sat));
        }
        map
    });
    map.get(&item_id).copied()
}

/// Armor points (half-shirt icons) granted by an armor item.
pub fn armor_points(item_id: i32) -> f32 {
    let Some(name) = crate::item_name(item_id) else {
        return 0.0;
    };
    if name == "turtle_helmet" {
        return 2.0;
    }
    let material = if name.starts_with("netherite_") {
        "netherite"
    } else if name.starts_with("diamond_") {
        "diamond"
    } else if name.starts_with("chainmail_") {
        "chainmail"
    } else if name.starts_with("iron_") {
        "iron"
    } else if name.starts_with("golden_") {
        "golden"
    } else if name.starts_with("leather_") {
        "leather"
    } else {
        return 0.0;
    };
    let slot = if name.ends_with("_helmet") {
        Some(0)
    } else if name.ends_with("_chestplate") {
        Some(1)
    } else if name.ends_with("_leggings") {
        Some(2)
    } else if name.ends_with("_boots") {
        Some(3)
    } else {
        None
    };
    let Some(slot) = slot else {
        return 0.0;
    };
    let points = match material {
        "leather" => [1.0, 3.0, 2.0, 1.0],
        "golden" => [2.0, 5.0, 3.0, 1.0],
        "chainmail" => [2.0, 5.0, 4.0, 1.0],
        "iron" => [2.0, 6.0, 5.0, 2.0],
        "diamond" | "netherite" => [3.0, 8.0, 6.0, 3.0],
        _ => [0.0; 4],
    };
    points[slot]
}

/// Armor toughness granted by an armor item.
pub fn armor_toughness(item_id: i32) -> f32 {
    let Some(name) = crate::item_name(item_id) else {
        return 0.0;
    };
    if name.starts_with("diamond_") || name.starts_with("netherite_") {
        if armor_points(item_id) > 0.0 {
            return if name.starts_with("netherite_") { 3.0 } else { 2.0 };
        }
    }
    0.0
}

/// Whether the item is an armor piece that can be worn in armor slots.
pub fn is_armor(item_id: i32) -> bool {
    armor_points(item_id) > 0.0
}

/// Which armor slot (0 helmet, 1 chestplate, 2 leggings, 3 boots) an item belongs in.
pub fn armor_slot(item_id: i32) -> Option<usize> {
    let name = crate::item_name(item_id)?;
    if armor_points(item_id) <= 0.0 {
        return None;
    }
    if name.ends_with("_helmet") {
        Some(0)
    } else if name.ends_with("_chestplate") {
        Some(1)
    } else if name.ends_with("_leggings") {
        Some(2)
    } else if name.ends_with("_boots") {
        Some(3)
    } else {
        None
    }
}

/// Enchantment protection bonus for armor (protection, fire/blast/projectile protection).
pub fn armor_protection_points(item_id: i32, enchantments: &[(i32, i32)]) -> f32 {
    let mut bonus = 0.0;
    for &(id, level) in enchantments {
        match id {
            28 => bonus += level as f32,          // protection
            3 | 11 | 27 => bonus += (level * 2) as f32, // specialised protection
            _ => {}
        }
    }
    let _ = item_id;
    bonus.min(20.0)
}

const ITEM_PROPS_TEXT: &str = include_str!("../assets/item_props_775.txt");

struct ItemProps {
    max_durability: i32,
    repair_with: Vec<i32>,
}

fn item_props() -> &'static std::collections::HashMap<i32, ItemProps> {
    static PROPS: std::sync::OnceLock<std::collections::HashMap<i32, ItemProps>> =
        std::sync::OnceLock::new();
    PROPS.get_or_init(|| {
        let mut map = std::collections::HashMap::new();
        for line in ITEM_PROPS_TEXT.lines() {
            let mut parts = line.split('|');
            let (Some(id), Some(_name), Some(dur), Some(repair)) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let Ok(id) = id.parse::<i32>() else {
                continue;
            };
            let Ok(max_durability) = dur.parse::<i32>() else {
                continue;
            };
            let repair_with = repair
                .split(',')
                .filter(|s| !s.is_empty())
                .filter_map(|name| crate::item_id(name))
                .collect();
            map.insert(
                id,
                ItemProps {
                    max_durability,
                    repair_with,
                },
            );
        }
        map
    })
}

/// Maximum durability of a damageable item (tools, weapons, armor, shields, elytra).
pub fn max_durability(item_id: i32) -> i32 {
    item_props()
        .get(&item_id)
        .map_or(0, |p| p.max_durability)
}

/// Items that can repair `item_id` in a crafting grid or anvil.
pub fn repair_items(item_id: i32) -> &'static [i32] {
    item_props()
        .get(&item_id)
        .map_or(&[], |p| p.repair_with.as_slice())
}

/// Maximum stack size of an item (most items stack to 64; tools, armor, buckets, potions,
/// beds, boats, minecarts and similar single-use items stack to 1).
pub fn max_stack_size(item_id: i32) -> i32 {
    let Some(name) = crate::item_name(item_id) else {
        return 64;
    };
    if name.ends_with("_sword")
        || name.ends_with("_pickaxe")
        || name.ends_with("_axe")
        || name.ends_with("_shovel")
        || name.ends_with("_hoe")
        || name.ends_with("_helmet")
        || name.ends_with("_chestplate")
        || name.ends_with("_leggings")
        || name.ends_with("_boots")
        || name.ends_with("_bed")
        || name.ends_with("_boat")
        || name.ends_with("_chest_boat")
        || name.ends_with("_door")
        || name.ends_with("_sign")
        || name.ends_with("_hanging_sign")
        || name.ends_with("_minecart")
        || name.starts_with("minecart")
        || name == "potion"
        || name == "splash_potion"
        || name == "lingering_potion"
        || name == "milk_bucket"
        || name == "shield"
        || name == "bow"
        || name == "crossbow"
        || name == "trident"
        || name == "elytra"
        || name == "totem_of_undying"
        || name == "saddle"
        || name == "bundle"
        || name == "written_book"
        || name == "writable_book"
        || name == "cake"
        || name == "mushroom_stew"
        || name == "rabbit_stew"
        || name == "beetroot_soup"
        || name == "suspicious_stew"
        || name.ends_with("_bucket")
    {
        return 1;
    }
    if name == "snowball"
        || name == "egg"
        || name == "ender_pearl"
        || name == "ender_eye"
        || name == "experience_bottle"
        || name == "honey_bottle"
    {
        return 16;
    }
    64
}

/// One possible drop of breaking a block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockDrop {
    pub item_id: i32,
    pub min: i32,
    pub max: i32,
    /// Probability in `0.0..=1.0`.
    pub chance: f32,
}

/// The item dropped by a single-block item form of itself (e.g. `crafting_table`), if any.
fn self_item(name: &str) -> Option<i32> {
    item_id(name).filter(|id| *id > 0)
}

/// Drops of breaking `state` with an appropriate tool (empty for unbreakable blocks).
pub fn block_drops(state: u16) -> Vec<BlockDrop> {
    let name = block_name(state);
    if block_hardness_name(name) < 0.0 {
        return Vec::new();
    }
    let one = |name: &str, min: i32, max: i32| -> Vec<BlockDrop> {
        match item_id(name) {
            Some(id) if id > 0 => vec![BlockDrop {
                item_id: id,
                min,
                max,
                chance: 1.0,
            }],
            _ => Vec::new(),
        }
    };
    match name {
        "stone" | "deepslate" | "granite" | "diorite" | "andesite" | "tuff" | "calcite" => {
            one("cobblestone", 1, 1)
        }
        "grass_block" | "mycelium" | "podzol" => one("dirt", 1, 1),
        "coal_ore" | "deepslate_coal_ore" => one("coal", 1, 1),
        "diamond_ore" | "deepslate_diamond_ore" => one("diamond", 1, 1),
        "emerald_ore" | "deepslate_emerald_ore" => one("emerald", 1, 1),
        "iron_ore" | "deepslate_iron_ore" => one("raw_iron", 1, 1),
        "copper_ore" | "deepslate_copper_ore" => one("raw_copper", 2, 3),
        "gold_ore" | "deepslate_gold_ore" => one("raw_gold", 1, 1),
        "redstone_ore" | "deepslate_redstone_ore" => one("redstone", 4, 5),
        "lapis_ore" | "deepslate_lapis_ore" => one("lapis_lazuli", 4, 9),
        "glass" | "glass_pane" | "ice" | "packed_ice" | "blue_ice" | "frosted_ice" => Vec::new(),
        "oak_leaves" => vec![
            BlockDrop {
                item_id: item_id("oak_sapling").unwrap_or(49),
                min: 1,
                max: 1,
                chance: 0.05,
            },
            BlockDrop {
                item_id: item_id("apple").unwrap_or(894),
                min: 1,
                max: 1,
                chance: 0.02,
            },
        ],
        "wall_torch" | "soul_wall_torch" | "redstone_wall_torch" => {
            let base = match name {
                "soul_wall_torch" => "soul_torch",
                "redstone_wall_torch" => "redstone_torch",
                _ => "torch",
            };
            one(base, 1, 1)
        }
        "redstone_wire" => one("redstone", 1, 1),
        "wheat" => one("wheat", 1, 1),
        _ => {
            if name.ends_with("_leaves") {
                return Vec::new();
            }
            match self_item(name) {
                Some(id) => vec![BlockDrop {
                    item_id: id,
                    min: 1,
                    max: 1,
                    chance: 1.0,
                }],
                None => Vec::new(),
            }
        }
    }
}

/// A mining tool described by kind, harvest tier (1 wood .. 5 netherite) and speed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tool {
    pub kind: &'static str,
    pub tier: u8,
    pub speed: f32,
}

/// Parses tool properties from an item name such as `diamond_pickaxe`.
pub fn item_tool(item_id: i32) -> Option<Tool> {
    let name = crate::item_name(item_id)?;
    let (kind, rest) = if let Some(k) = name.strip_suffix("_pickaxe") {
        ("pickaxe", k)
    } else if let Some(k) = name.strip_suffix("_axe") {
        ("axe", k)
    } else if let Some(k) = name.strip_suffix("_shovel") {
        ("shovel", k)
    } else if let Some(k) = name.strip_suffix("_sword") {
        ("sword", k)
    } else if let Some(k) = name.strip_suffix("_hoe") {
        ("hoe", k)
    } else {
        return None;
    };
    let (tier, speed) = match rest {
        "wooden" => (1, 2.0),
        "golden" => (1, 12.0),
        "stone" => (2, 4.0),
        "iron" => (3, 6.0),
        "diamond" => (4, 8.0),
        "netherite" => (5, 9.0),
        _ => return None,
    };
    Some(Tool { kind, tier, speed })
}

/// The tool kind that speeds up breaking a block and is required for its drops.
pub fn tool_kind_for_block(name: &str) -> Option<&'static str> {
    if matches!(
        name,
        "stone" | "cobblestone" | "mossy_cobblestone" | "deepslate" | "cobbled_deepslate"
            | "granite" | "diorite" | "andesite" | "tuff" | "calcite" | "obsidian"
            | "crying_obsidian" | "netherrack" | "end_stone" | "furnace" | "redstone_block"
            | "iron_block" | "gold_block" | "diamond_block" | "emerald_block" | "lapis_block"
            | "copper_block" | "coal_block" | "netherite_block" | "ancient_debris"
            | "respawn_anchor" | "glass" | "glass_pane" | "glowstone" | "sea_lantern"
    ) || name.ends_with("_ore")
        || name.ends_with("_terracotta")
    {
        return Some("pickaxe");
    }
    if name == "crafting_table"
        || name == "chest"
        || name == "trapped_chest"
        || name == "barrel"
        || name == "bookshelf"
        || name.ends_with("_log")
        || name.ends_with("_wood")
        || name.ends_with("_planks")
        || name.ends_with("_fence")
        || name.ends_with("_gate")
        || name.ends_with("_door")
        || name.ends_with("_trapdoor")
    {
        return Some("axe");
    }
    if matches!(
        name,
        "dirt" | "coarse_dirt" | "rooted_dirt" | "grass_block" | "mycelium" | "podzol"
            | "dirt_path" | "farmland" | "sand" | "red_sand" | "gravel" | "clay" | "soul_sand"
            | "soul_soil" | "mud" | "snow"
    ) {
        return Some("shovel");
    }
    if name.ends_with("_leaves") || name == "wheat" || name.ends_with("_wool") {
        return Some("sword");
    }
    None
}

/// Minimum tool tier required to receive drops from a block (0 = any tool / bare hand).
pub fn harvest_tier(name: &str) -> u8 {
    match name {
        "coal_ore" | "deepslate_coal_ore" | "netherrack" | "stone" | "cobblestone"
        | "mossy_cobblestone" | "deepslate" | "cobbled_deepslate" | "granite" | "diorite"
        | "andesite" | "tuff" | "calcite" | "furnace" | "redstone_block" => 1,
        "iron_ore" | "deepslate_iron_ore" | "copper_ore" | "deepslate_copper_ore"
        | "lapis_ore" | "deepslate_lapis_ore" | "iron_block" | "copper_block" | "lapis_block" => 2,
        "gold_ore" | "deepslate_gold_ore" | "diamond_ore" | "deepslate_diamond_ore"
        | "redstone_ore" | "deepslate_redstone_ore" | "emerald_ore" | "deepslate_emerald_ore"
        | "gold_block" | "diamond_block" | "emerald_block" => 3,
        "obsidian" | "crying_obsidian" | "ancient_debris" | "respawn_anchor"
        | "netherite_block" => 4,
        _ => 0,
    }
}

/// Whether `held_item` is the right tool and tier to receive drops from `block_name`.
pub fn can_harvest(held_item: i32, block_name: &str) -> bool {
    let need = harvest_tier(block_name);
    if need == 0 {
        return true;
    }
    let Some(required_kind) = tool_kind_for_block(block_name) else {
        return true;
    };
    match item_tool(held_item) {
        Some(tool) => tool.kind == required_kind && tool.tier >= need,
        None => false,
    }
}

/// Seconds a survival player needs to break `state` while holding `held_item`.
///
/// Returns `None` for unbreakable blocks and `Some(0.0)` for instant-break blocks.
pub fn block_break_seconds(state: u16, held_item: i32) -> Option<f32> {
    let name = block_name(state);
    let hardness = block_hardness_name(name);
    if hardness < 0.0 {
        return None;
    }
    if hardness == 0.0 {
        return Some(0.0);
    }
    let correct = tool_kind_for_block(name).is_some_and(|kind| {
        item_tool(held_item).is_some_and(|tool| tool.kind == kind)
    });
    let speed = if correct {
        item_tool(held_item).map_or(1.0, |t| t.speed)
    } else {
        1.0
    };
    let harvest = can_harvest(held_item, name);
    let factor = if harvest { 1.5 } else { 5.0 };
    Some(hardness * factor / speed.max(0.1))
}

/// Melee attack damage of an item (before cooldown scaling).
pub fn item_attack_damage(item_id: i32) -> f32 {
    match item_tool(item_id) {
        Some(tool) => match (tool.kind, tool.tier) {
            ("sword", 1) => 4.0,
            ("sword", 2) => 5.0,
            ("sword", 3) => 6.0,
            ("sword", 4) => 7.0,
            ("sword", _) => 8.0,
            ("axe", 1) => 7.0,
            ("axe", 2) | ("axe", 3) | ("axe", 4) => 9.0,
            ("axe", _) => 10.0,
            ("pickaxe", 1) => 2.0,
            ("pickaxe", 2) => 3.0,
            ("pickaxe", 3) => 4.0,
            ("pickaxe", 4) => 5.0,
            ("pickaxe", _) => 6.0,
            ("shovel", 1) => 2.5,
            ("shovel", 2) => 3.5,
            ("shovel", 3) => 4.5,
            ("shovel", 4) => 5.5,
            ("shovel", _) => 6.5,
            ("hoe", 1) => 1.0,
            ("hoe", 2) => 1.0,
            ("hoe", 3) => 2.0,
            ("hoe", 4) => 3.0,
            ("hoe", _) => 4.0,
            _ => 1.0,
        },
        None => 1.0,
    }
}

/// Menu type registry ids (`minecraft:menu` is a client-side built-in registry).
pub fn menu_id(name: &str) -> Option<i32> {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    Some(match name {
        "generic_9x1" => 0,
        "generic_9x2" => 1,
        "generic_9x3" => 2,
        "generic_9x4" => 3,
        "generic_9x5" => 4,
        "generic_9x6" => 5,
        "generic_3x3" => 6,
        "crafter_3x3" => 7,
        "anvil" => 8,
        "beacon" => 9,
        "blast_furnace" => 10,
        "brewing_stand" => 11,
        "crafting" => 12,
        "enchantment" => 13,
        "furnace" => 14,
        "grinding" => 15,
        "hopper" => 16,
        "lectern" => 17,
        "loom" => 18,
        "merchant" => 19,
        "shulker_box" => 20,
        "smithing" => 21,
        "smoker" => 22,
        "cartography_table" => 23,
        "stonecutter" => 24,
        "grindstone" => 25,
        _ => return None,
    })
}

/// Parses a canonical block-state property string into key/value pairs.
pub fn props_to_pairs(props: &str) -> Vec<(&str, &str)> {
    if props == "-" || props.is_empty() {
        return Vec::new();
    }
    props
        .split(',')
        .filter_map(|kv| kv.split_once('='))
        .collect()
}

/// Reads one property of a block state.
pub fn state_property(state: u16, key: &str) -> Option<&'static str> {
    let props = block_state(state)?.props;
    props_to_pairs(props)
        .into_iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v)
}

/// Returns a state of the same block with one property replaced (or added).
pub fn with_state_property(state: u16, key: &str, value: &str) -> Option<u16> {
    let block = block_state(state)?;
    let mut pairs = props_to_pairs(block.props);
    if let Some(pair) = pairs.iter_mut().find(|(k, _)| *k == key) {
        pair.1 = value;
    } else {
        pairs.push((key, value));
    }
    pairs.sort_unstable_by(|a, b| a.0.cmp(b.0));
    let props = pairs
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(",");
    state_by_name_props(block.name, &props)
}

/// Default state of `redstone_lamp` with the requested lit flag.
pub fn redstone_lamp_state(lit: bool) -> Option<u16> {
    with_state_property(default_state("redstone_lamp")?, "lit", if lit { "true" } else { "false" })
}

/// Convenience wrapper returning whether a state is a redstone wire.
pub fn is_redstone_wire(state: u16) -> bool {
    block_name(state) == "redstone_wire"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardness_and_drops() {
        let stone = default_state("stone").unwrap();
        assert_eq!(block_hardness(stone), 1.5);
        assert_eq!(block_hardness(default_state("bedrock").unwrap()), -1.0);
        let drops = block_drops(stone);
        assert_eq!(drops.len(), 1);
        assert_eq!(drops[0].item_id, item_id("cobblestone").unwrap());

        let grass = default_state("grass_block").unwrap();
        assert_eq!(block_drops(grass)[0].item_id, item_id("dirt").unwrap());
        let coal_ore = default_state("coal_ore").unwrap();
        assert_eq!(block_drops(coal_ore)[0].item_id, item_id("coal").unwrap());
        assert!(block_drops(default_state("glass").unwrap()).is_empty());
        assert!(block_drops(default_state("bedrock").unwrap()).is_empty());
        let table = default_state("crafting_table").unwrap();
        assert_eq!(block_drops(table)[0].item_id, item_id("crafting_table").unwrap());
    }

    #[test]
    fn tool_rules_and_break_time() {
        let stone = default_state("stone").unwrap();
        let pick = item_id("diamond_pickaxe").unwrap();
        let hand = 0;
        assert!(can_harvest(pick, "stone"));
        assert!(!can_harvest(hand, "stone"));
        assert!(!can_harvest(item_id("wooden_pickaxe").unwrap(), "diamond_ore"));
        assert!(can_harvest(item_id("iron_pickaxe").unwrap(), "diamond_ore"));
        let with_pick = block_break_seconds(stone, pick).unwrap();
        let bare = block_break_seconds(stone, hand).unwrap();
        assert!(with_pick < bare, "tool must be faster: {with_pick} vs {bare}");
        assert!((with_pick - 1.5 * 1.5 / 8.0).abs() < 1e-4);
        assert_eq!(block_break_seconds(default_state("torch").unwrap(), hand), Some(0.0));
        assert_eq!(block_break_seconds(default_state("bedrock").unwrap(), pick), None);
        assert!(item_attack_damage(item_id("diamond_sword").unwrap()) > item_attack_damage(item_id("iron_sword").unwrap()));
        assert_eq!(item_attack_damage(item_id("stick").unwrap()), 1.0);
    }

    #[test]
    fn light_emission_and_solid() {
        let torch = default_state("torch").unwrap();
        assert_eq!(crate::block_light_emission(torch), 14);
        assert_eq!(crate::block_light_emission(default_state("glowstone").unwrap()), 15);
        assert_eq!(crate::block_light_emission(default_state("stone").unwrap()), 0);
        let lamp_default = default_state("redstone_lamp").unwrap();
        assert_eq!(state_property(lamp_default, "lit"), Some("false"));
        let lit = redstone_lamp_state(true).unwrap();
        assert_eq!(state_property(lit, "lit"), Some("true"));
        assert!(!crate::is_solid(torch));
        assert!(crate::is_solid(default_state("stone").unwrap()));
        assert!(!crate::is_solid(default_state("water").unwrap()));
        assert!(crate::is_solid(default_state("glass").unwrap()));
    }

    #[test]
    fn state_property_round_trip() {
        let wire = default_state("redstone_wire").unwrap();
        assert_eq!(state_property(wire, "power"), Some("0"));
        let powered = with_state_property(wire, "power", "13").unwrap();
        assert_eq!(state_property(powered, "power"), Some("13"));
        assert!(is_redstone_wire(powered));
        let torch = default_state("redstone_torch").unwrap();
        let off = with_state_property(torch, "lit", "false").unwrap();
        assert_eq!(crate::block_light_emission(off), 0);
        assert_eq!(crate::block_light_emission(torch), 7);
        assert_eq!(menu_id("crafting"), Some(12));
        assert_eq!(menu_id("generic_9x3"), Some(2));
    }
}
