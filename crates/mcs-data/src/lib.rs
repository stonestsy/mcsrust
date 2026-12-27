//! Static game data for Minecraft Java Edition 26.1.2 (protocol 775).
//!
//! The tables are generated from the vanilla 26.1.2 server's own reports (`--reports`) and
//! a capture of a real vanilla 26.1.2 server's configuration phase, and embedded into the
//! binary:
//!
//! * `block_states_775.txt` – every block state id to block name / properties / default flag
//!   (from `blocks.json`),
//! * `items_775.txt`, `entity_types_775.txt`, `sounds_775.txt`, `attributes_775.txt` – the
//!   vanilla registry ids (from `registries.json`),
//! * `registries_775.txt` – the 28 synchronized registries in the exact order and key order
//!   the vanilla server sends them (from the reference capture),
//! * `tags_775.bin`, `recipes_775.bin` – the vanilla tag and recipe payloads captured from
//!   the reference server; they reference the same registry ids used by the tables above.
//!
//! Lookup tables are built once on first use, so startup cost is a few milliseconds and no
//! extra files are needed at runtime.

use std::collections::HashMap;
use std::sync::OnceLock;

pub mod gameplay;
pub use gameplay::*;

const BLOCK_STATES_TEXT: &str = include_str!("../assets/block_states_775.txt");
const ITEMS_TEXT: &str = include_str!("../assets/items_775.txt");
const ENTITY_TYPES_TEXT: &str = include_str!("../assets/entity_types_775.txt");
const SOUNDS_TEXT: &str = include_str!("../assets/sounds_775.txt");
const ATTRIBUTES_TEXT: &str = include_str!("../assets/attributes_775.txt");
const BLOCK_ENTITY_TYPES_TEXT: &str = include_str!("../assets/block_entity_types_775.txt");
const REGISTRIES_TEXT: &str = include_str!("../assets/registries_775.txt");

/// Vanilla tags packet body (configuration `update_tags`, protocol 775).
pub const TAGS_BLOB: &[u8] = include_bytes!("../assets/tags_775.bin");
/// Vanilla `declare_recipes` packet body (play, protocol 775).
pub const RECIPES_BLOB: &[u8] = include_bytes!("../assets/recipes_775.bin");
/// Version string of the vanilla core data pack known packs exchange.
pub const CORE_PACK_VERSION: &str = "26.1.2";

/// A single block state.
#[derive(Debug, Clone, Copy)]
pub struct BlockState {
    pub id: u16,
    /// Block name without the `minecraft:` namespace.
    pub name: &'static str,
    /// Sorted `key=value,key=value` properties, or `-` when the state has none.
    pub props: &'static str,
    pub is_default: bool,
}

/// A synchronized registry and its keys in wire order (the key index is the raw id).
#[derive(Debug, Clone, Copy)]
pub struct SyncedRegistry {
    pub name: &'static str,
    pub keys: &'static [&'static str],
}

#[derive(Debug)]
struct Tables {
    states: Vec<BlockState>,
    state_lookup: HashMap<(&'static str, &'static str), u16>,
    defaults: HashMap<&'static str, u16>,
    /// Light emission per block state id.
    emission: Vec<u8>,
    /// Collision solidity per block state id.
    solid: Vec<bool>,
    items: Vec<&'static str>,
    item_lookup: HashMap<&'static str, i32>,
    entity_types: Vec<&'static str>,
    entity_type_lookup: HashMap<&'static str, i32>,
    sounds: Vec<&'static str>,
    sound_lookup: HashMap<&'static str, i32>,
    attribute_lookup: HashMap<&'static str, i32>,
    block_entity_type_lookup: HashMap<&'static str, i32>,
    registries: Vec<SyncedRegistry>,
}

fn strip_ns(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

fn parse_numbered(lines: &'static str) -> Vec<&'static str> {
    let mut rows: Vec<(i32, &'static str)> = Vec::new();
    for line in lines.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let mut parts = line.splitn(2, '\t');
        let id: i32 = parts.next().unwrap_or("").parse().unwrap_or(-1);
        let name = parts.next().unwrap_or("");
        if id >= 0 {
            rows.push((id, name));
        }
    }
    rows.sort_unstable_by_key(|(id, _)| *id);
    let mut out = vec![""; rows.len()];
    for (id, name) in rows {
        if let Some(slot) = out.get_mut(id as usize) {
            *slot = name;
        }
    }
    out
}

fn parse_block_states() -> (Vec<BlockState>, HashMap<(&'static str, &'static str), u16>, HashMap<&'static str, u16>) {
    let mut states: Vec<BlockState> = Vec::with_capacity(30000);
    let mut lookup = HashMap::with_capacity(32000);
    let mut defaults = HashMap::with_capacity(1400);
    let mut rows: Vec<(u16, &'static str, &'static str, bool)> = Vec::with_capacity(30000);
    for line in BLOCK_STATES_TEXT.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let mut parts = line.split('\t');
        let id: u16 = parts.next().unwrap_or("").parse().unwrap_or(u16::MAX);
        let name = parts.next().unwrap_or("air");
        let props = parts.next().unwrap_or("-");
        let default = parts.next().unwrap_or("0") == "1";
        if id == u16::MAX {
            continue;
        }
        rows.push((id, name, props, default));
    }
    rows.sort_unstable_by_key(|r| r.0);
    let count = rows.last().map_or(0, |r| usize::from(r.0) + 1);
    states.resize(
        count,
        BlockState {
            id: 0,
            name: "air",
            props: "-",
            is_default: true,
        },
    );
    for (id, name, props, is_default) in rows {
        let state = BlockState {
            id,
            name,
            props,
            is_default,
        };
        states[usize::from(id)] = state;
        lookup.insert((name, props), id);
        if is_default {
            defaults.insert(name, id);
        }
    }
    (states, lookup, defaults)
}

fn parse_registries() -> Vec<SyncedRegistry> {
    let mut out: Vec<SyncedRegistry> = Vec::new();
    let mut current_name: Option<&'static str> = None;
    let mut current_keys: Vec<&'static str> = Vec::new();
    for line in REGISTRIES_TEXT.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("R ") {
            if let Some(name) = current_name.take() {
                out.push(SyncedRegistry {
                    name,
                    keys: Box::leak(std::mem::take(&mut current_keys).into_boxed_slice()),
                });
            }
            let mut parts = rest.split_whitespace();
            current_name = Some(parts.next().unwrap_or(""));
        } else {
            current_keys.push(line);
        }
    }
    if let Some(name) = current_name {
        out.push(SyncedRegistry {
            name,
            keys: Box::leak(current_keys.into_boxed_slice()),
        });
    }
    out
}

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let (states, state_lookup, defaults) = parse_block_states();
        let items = parse_numbered(ITEMS_TEXT);
        let item_lookup = items
            .iter()
            .enumerate()
            .map(|(id, name)| (*name, id as i32))
            .collect();
        let entity_types = parse_numbered(ENTITY_TYPES_TEXT);
        let entity_type_lookup = entity_types
            .iter()
            .enumerate()
            .map(|(id, name)| (*name, id as i32))
            .collect();
        let sounds = parse_numbered(SOUNDS_TEXT);
        let sound_lookup = sounds
            .iter()
            .enumerate()
            .map(|(id, name)| (*name, id as i32))
            .collect();
        let attributes = parse_numbered(ATTRIBUTES_TEXT);
        let attribute_lookup = attributes
            .iter()
            .enumerate()
            .map(|(id, name)| (*name, id as i32))
            .collect();
        let block_entity_types = parse_numbered(BLOCK_ENTITY_TYPES_TEXT);
        let block_entity_type_lookup = block_entity_types
            .iter()
            .enumerate()
            .map(|(id, name)| (*name, id as i32))
            .collect();
        let registries = parse_registries();
        let emission: Vec<u8> = states
            .iter()
            .map(|s| gameplay::emission_for_state(s.name, s.props))
            .collect();
        let solid: Vec<bool> = states
            .iter()
            .map(|s| gameplay::solid_for_state(s.name))
            .collect();
        Tables {
            states,
            state_lookup,
            defaults,
            emission,
            solid,
            items,
            item_lookup,
            entity_types,
            entity_type_lookup,
            sounds,
            sound_lookup,
            attribute_lookup,
            block_entity_type_lookup,
            registries,
        }
    })
}

/// Number of block states in the registry (id range is `0..count`).
pub fn block_state_count() -> u16 {
    tables().states.len() as u16
}

/// Looks up a block state by raw id.
pub fn block_state(id: u16) -> Option<&'static BlockState> {
    tables().states.get(usize::from(id))
}

/// Block name (without namespace) of a state; out-of-range ids report `air`.
pub fn block_name(id: u16) -> &'static str {
    block_state(id).map_or("air", |s| s.name)
}

/// The default state id of a block by name (namespace optional).
pub fn default_state(name: &str) -> Option<u16> {
    tables().defaults.get(strip_ns(name)).copied()
}

/// Looks up a state by block name and canonical property string (`k=v,k=v`, `-` or "").
pub fn state_by_name_props(name: &str, props: &str) -> Option<u16> {
    let props = if props.is_empty() { "-" } else { props };
    tables()
        .state_lookup
        .get(&(strip_ns(name), props))
        .copied()
}

/// Looks up a state by name and properties given as key/value pairs; keys are sorted into
/// canonical order.
pub fn state_by_property_pairs(name: &str, pairs: &[(&str, &str)]) -> Option<u16> {
    if pairs.is_empty() {
        return state_by_name_props(name, "-");
    }
    let mut sorted: Vec<(&str, &str)> = pairs.to_vec();
    sorted.sort_unstable_by(|a, b| a.0.cmp(b.0));
    let props = sorted
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(",");
    state_by_name_props(name, &props)
}

fn name_in(id: u16, names: &[&str]) -> bool {
    names.contains(&block_name(id))
}

/// Air-like blocks (no collision, invisible).
pub fn is_air(id: u16) -> bool {
    name_in(id, &["air", "cave_air", "void_air"])
}

/// Whether a block lets sky light through (used to approximate lighting).
pub fn is_transparent(id: u16) -> bool {
    name_in(
        id,
        &[
            "air",
            "cave_air",
            "void_air",
            "water",
            "lava",
            "short_grass",
            "tall_grass",
            "fern",
            "large_fern",
            "dead_bush",
            "seagrass",
            "tall_seagrass",
            "fire",
            "soul_fire",
            "snow",
            "vine",
            "glow_lichen",
            "light",
            "structure_void",
            "barrier",
            "glass",
            "glass_pane",
            "ice",
            "frosted_ice",
            "cobweb",
            "torch",
            "wall_torch",
            "soul_torch",
            "wall_soul_torch",
            "redstone_torch",
            "wall_redstone_torch",
            "wheat",
            "carrots",
            "potatoes",
            "beetroots",
            "sugar_cane",
            "lily_pad",
            "dandelion",
            "poppy",
            "blue_orchid",
            "allium",
            "azure_bluet",
            "red_tulip",
            "orange_tulip",
            "white_tulip",
            "pink_tulip",
            "oxeye_daisy",
            "cornflower",
            "lily_of_the_valley",
            "sunflower",
            "lilac",
            "rose_bush",
            "peony",
            "moss_carpet",
            "pink_petals",
            "leaf_litter",
            "bush",
            "brown_mushroom",
            "red_mushroom",
            "kelp",
            "kelp_plant",
            "sweet_berry_bush",
            "bamboo",
        ],
    )
}

/// Light opacity of a block state: `0` for fully transparent blocks (direct sky light
/// passes straight down), `15` for opaque blocks (block all light), and small values for
/// partially transparent blocks (leaves and liquids absorb 1 level per block). Non-solid
/// decorations such as saplings, rails, redstone wire, ladders and buttons do not block
/// light.
pub fn light_opacity(id: u16) -> u8 {
    let name = block_name(id);
    if name.ends_with("_leaves") || name == "water" || name == "lava" {
        return 1;
    }
    if is_transparent(id) || !is_solid(id) {
        0
    } else {
        15
    }
}

/// Blocks that can be replaced when placing another block into them.
pub fn is_replaceable(id: u16) -> bool {
    name_in(
        id,
        &[
            "air",
            "cave_air",
            "void_air",
            "water",
            "lava",
            "short_grass",
            "tall_grass",
            "fern",
            "large_fern",
            "dead_bush",
            "seagrass",
            "tall_seagrass",
            "fire",
            "soul_fire",
            "snow",
            "vine",
            "light",
            "structure_void",
            "moss_carpet",
            "pink_petals",
            "leaf_litter",
            "bush",
            "brown_mushroom",
            "red_mushroom",
            "kelp",
            "kelp_plant",
            "sweet_berry_bush",
            "bamboo",
        ],
    )
}

/// Whether a block is a liquid.
pub fn is_liquid(id: u16) -> bool {
    name_in(id, &["water", "lava"])
}

/// Whether a block has collision (used for mob and item physics).
pub fn is_solid(id: u16) -> bool {
    tables().solid.get(usize::from(id)).copied().unwrap_or(false)
}

/// Light level (0..=15) emitted by a block state.
pub fn block_light_emission(id: u16) -> u8 {
    tables().emission.get(usize::from(id)).copied().unwrap_or(0)
}

/// Item registry name, if the id exists.
pub fn item_name(id: i32) -> Option<&'static str> {
    if id < 0 {
        return None;
    }
    tables().items.get(id as usize).copied()
}

/// Item registry id by name (namespace optional).
pub fn item_id(name: &str) -> Option<i32> {
    tables().item_lookup.get(strip_ns(name)).copied()
}

/// Whether an item id exists.
pub fn is_valid_item(id: i32) -> bool {
    item_name(id).is_some()
}

/// The block state placed by an item, if the item corresponds to a block.
///
/// Item names match block names for block items; a few blocks have a different item id
/// (for example wall signs), which are simply not placeable through this shortcut.
pub fn block_state_for_item(item: i32) -> Option<u16> {
    let name = item_name(item)?;
    default_state(name)
}

/// Entity type registry name.
pub fn entity_type_name(id: i32) -> Option<&'static str> {
    if id < 0 {
        return None;
    }
    tables().entity_types.get(id as usize).copied()
}

/// Entity type registry id by name (namespace optional).
pub fn entity_type_id(name: &str) -> Option<i32> {
    tables().entity_type_lookup.get(strip_ns(name)).copied()
}

/// Sound event registry name.
pub fn sound_name(id: i32) -> Option<&'static str> {
    if id < 0 {
        return None;
    }
    tables().sounds.get(id as usize).copied()
}

/// Sound event registry id by name (namespace optional).
pub fn sound_id(name: &str) -> Option<i32> {
    tables().sound_lookup.get(strip_ns(name)).copied()
}

/// Attribute registry id by name (namespace optional).
pub fn attribute_id(name: &str) -> Option<i32> {
    tables().attribute_lookup.get(strip_ns(name)).copied()
}

/// Block entity type registry id by name (namespace optional), e.g. `chest`.
pub fn block_entity_type_id(name: &str) -> Option<i32> {
    tables().block_entity_type_lookup.get(strip_ns(name)).copied()
}

/// The synchronized registries in the order they are sent during configuration.
pub fn synced_registries() -> &'static [SyncedRegistry] {
    &tables().registries
}

/// Looks up a synchronized registry by name; leading `minecraft:` is optional.
pub fn registry(name: &str) -> Option<&'static SyncedRegistry> {
    tables().registries.iter().find(|r| r.name == strip_ns(name))
}

/// Raw id of a key inside a synchronized registry.
pub fn registry_id(registry_name: &str, key: &str) -> Option<i32> {
    let reg = registry(registry_name)?;
    let key = strip_ns(key);
    reg.keys.iter().position(|k| *k == key).map(|i| i as i32)
}

/// Key name of a raw id inside a synchronized registry.
pub fn registry_key(registry_name: &str, id: i32) -> Option<&'static str> {
    if id < 0 {
        return None;
    }
    registry(registry_name)?.keys.get(id as usize).copied()
}

/// Network biome id by name (namespace optional).
pub fn biome_id(name: &str) -> Option<i32> {
    registry_id("worldgen/biome", name)
}

/// Network biome name by id.
pub fn biome_name(id: i32) -> Option<&'static str> {
    registry_key("worldgen/biome", id)
}

/// Chat type id (`chat`, `say_command`, ...).
pub fn chat_type_id(name: &str) -> Option<i32> {
    registry_id("chat_type", name)
}

/// Dimension type id (`overworld`, `the_end`, `the_nether`, ...).
pub fn dimension_type_id(name: &str) -> Option<i32> {
    registry_id("dimension_type", name)
}

/// World clock id (`overworld`, `the_end`).
pub fn world_clock_id(name: &str) -> Option<i32> {
    registry_id("world_clock", name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_state_tables_are_consistent() {
        assert_eq!(block_state_count(), 29873);
        assert_eq!(block_name(0), "air");
        assert!(is_air(0));
        let grass = default_state("grass_block").unwrap();
        let state = block_state(grass).unwrap();
        assert_eq!(state.name, "grass_block");
        assert!(state.is_default);
        assert_eq!(state_by_name_props("grass_block", "snowy=false"), Some(grass));
        assert_eq!(
            state_by_property_pairs("grass_block", &[("snowy", "false")]),
            Some(grass)
        );
        assert!(default_state("minecraft:bedrock").is_some());
        assert!(default_state("dirt").is_some());
        assert!(!is_air(default_state("stone").unwrap()));
        assert!(is_transparent(0));
        assert!(is_replaceable(0));
        assert!(is_liquid(default_state("water").unwrap()));
    }

    #[test]
    fn registries_and_ids() {
        let regs = synced_registries();
        assert_eq!(regs.len(), 28);
        assert_eq!(regs[0].name, "worldgen/biome");
        assert_eq!(registry_id("worldgen/biome", "badlands"), Some(0));
        assert_eq!(biome_id("minecraft:plains"), biome_id("plains"));
        assert_eq!(biome_name(0), Some("badlands"));
        assert_eq!(dimension_type_id("overworld"), Some(0));
        assert_eq!(dimension_type_id("the_nether"), Some(3));
        assert_eq!(chat_type_id("chat"), Some(0));
        assert_eq!(chat_type_id("say_command"), Some(4));
        assert_eq!(world_clock_id("overworld"), Some(0));
        assert_eq!(world_clock_id("the_end"), Some(1));
    }

    #[test]
    fn item_entity_sound_attributes() {
        assert_eq!(item_name(0), Some("air"));
        assert_eq!(item_id("stone"), Some(1));
        assert!(is_valid_item(1));
        assert!(!is_valid_item(-1));
        assert_eq!(block_state_for_item(item_id("stone").unwrap()), default_state("stone"));
        assert_eq!(block_state_for_item(item_id("air").unwrap()), default_state("air"));
        assert_eq!(entity_type_id("player"), Some(155));
        assert_eq!(entity_type_name(155), Some("player"));
        assert!(sound_id("block.stone.break").is_some());
        assert_eq!(attribute_id("movement_speed"), Some(22));
        assert_eq!(attribute_id("entity_interaction_range"), Some(10));
        assert_eq!(attribute_id("block_interaction_range"), Some(6));
        assert!(!TAGS_BLOB.is_empty());
        assert!(!RECIPES_BLOB.is_empty());
    }
}
