//! Signs: persistent front/back text stored in block entity NBT, `update_sign` handling and
//! block entity data broadcasting.

use mcs_data as data;
use mcs_nbt::Tag;
use mcs_protocol::packet::encode;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::play::sb::UpdateSign;
use mcs_protocol::BlockPos;
use mcs_world::{ChunkPos, DimensionKind};
use uuid::Uuid;

use crate::game::Game;

/// Text and styling on both sides of a sign (four lines each).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignState {
    pub front: [String; 4],
    pub back: [String; 4],
    /// Waxed signs cannot be edited.
    pub waxed: bool,
    /// Text color name (e.g. `"black"`, `"red"`), changed by applying dye.
    pub front_color: String,
    pub back_color: String,
    /// Glowing text flag, enabled by applying a glow ink sac.
    pub front_glowing: bool,
    pub back_glowing: bool,
}

impl Default for SignState {
    fn default() -> Self {
        SignState {
            front: std::array::from_fn(|_| String::new()),
            back: std::array::from_fn(|_| String::new()),
            waxed: false,
            front_color: "black".to_string(),
            back_color: "black".to_string(),
            front_glowing: false,
            back_glowing: false,
        }
    }
}

fn escape_json(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn unescape_json(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                if let Ok(code) = u32::from_str_radix(&hex, 16) {
                    if let Some(ch) = char::from_u32(code) {
                        out.push(ch);
                    }
                }
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// Encodes one sign line as a JSON text component for vanilla sign block entity NBT.
fn message_component(line: &str) -> Tag {
    Tag::String(format!("{{\"text\":\"{}\"}}", escape_json(line)))
}

/// Extracts plain text from a stored component (JSON string, legacy string or NBT compound).
fn component_text(tag: &Tag) -> String {
    match tag {
        Tag::String(s) => {
            let trimmed = s.trim();
            if trimmed.starts_with('{') {
                if let Some(pos) = trimmed.find("\"text\"") {
                    let rest = &trimmed[pos + 6..];
                    if let Some(colon) = rest.find(':') {
                        let value = rest[colon + 1..].trim_start();
                        if let Some(after) = value.strip_prefix('"') {
                            let mut escaped = false;
                            let mut end = 0usize;
                            for (i, c) in after.char_indices() {
                                if escaped {
                                    escaped = false;
                                } else if c == '\\' {
                                    escaped = true;
                                } else if c == '"' {
                                    break;
                                }
                                end = i + c.len_utf8();
                            }
                            return unescape_json(&after[..end]);
                        }
                    }
                }
                s.clone()
            } else {
                s.clone()
            }
        }
        Tag::Compound(_) => tag.get("text").and_then(Tag::as_str).unwrap_or("").to_string(),
        _ => String::new(),
    }
}

fn side_nbt(lines: &[String; 4], color: &str, glowing: bool) -> Tag {
    Tag::compound(vec![
        (
            "messages".to_string(),
            Tag::List(lines.iter().map(|l| message_component(l)).collect()),
        ),
        ("color".to_string(), Tag::String(color.to_string())),
        (
            "has_glowing_text".to_string(),
            Tag::Byte(if glowing { 1 } else { 0 }),
        ),
    ])
}

/// Builds vanilla-compatible sign/hanging-sign block entity NBT.
pub fn sign_nbt(pos: BlockPos, state: &SignState, hanging: bool) -> Tag {
    let id = if hanging {
        "minecraft:hanging_sign"
    } else {
        "minecraft:sign"
    };
    Tag::compound(vec![
        ("id".to_string(), Tag::String(id.to_string())),
        ("x".to_string(), Tag::Int(pos.x)),
        ("y".to_string(), Tag::Int(pos.y)),
        ("z".to_string(), Tag::Int(pos.z)),
        (
            "is_waxed".to_string(),
            Tag::Byte(if state.waxed { 1 } else { 0 }),
        ),
        (
            "front_text".to_string(),
            side_nbt(&state.front, &state.front_color, state.front_glowing),
        ),
        (
            "back_text".to_string(),
            side_nbt(&state.back, &state.back_color, state.back_glowing),
        ),
    ])
}

/// Parses sign text from block entity NBT.
pub fn sign_from_nbt(nbt: &Tag) -> SignState {
    let mut state = SignState::default();
    state.waxed = crate::block_entities::nbt_i32(nbt.get("is_waxed").unwrap_or(&Tag::Byte(0)))
        .is_some_and(|v| v != 0);
    for (key, dest, color, glowing) in [
        ("front_text", &mut state.front, &mut state.front_color, &mut state.front_glowing),
        ("back_text", &mut state.back, &mut state.back_color, &mut state.back_glowing),
    ] {
        if let Some(side) = nbt.get(key) {
            if let Some(messages) = side.get("messages").and_then(Tag::as_list) {
                for (i, msg) in messages.iter().take(4).enumerate() {
                    dest[i] = component_text(msg);
                }
            }
            if let Some(c) = side.get("color").and_then(Tag::as_str) {
                *color = c.to_string();
            }
            *glowing = crate::block_entities::nbt_i32(
                side.get("has_glowing_text").unwrap_or(&Tag::Byte(0)),
            )
            .is_some_and(|v| v != 0);
        }
    }
    state
}

/// Handles using an item on a sign: honeycomb waxes it, dye recolors its text and a glow
/// ink sac makes the text glow. Returns `true` when the interaction was consumed (which
/// also prevents the sign editor from opening, including for already waxed signs).
pub fn interact_sign(
    game: &mut Game,
    uuid: &Uuid,
    dim: DimensionKind,
    pos: BlockPos,
    held: &mcs_protocol::packet::play::sb::ItemStack,
    game_mode: i32,
) -> bool {
    if held.is_empty() {
        // Waxed signs cannot be edited, so an empty-hand click must not open the editor.
        return game.ensure_sign(dim, pos).waxed;
    }
    let Some(item_name) = data::item_name(held.item_id) else {
        return false;
    };
    let mut state = game.ensure_sign(dim, pos);
    let sound;
    if item_name == "honeycomb" {
        if state.waxed {
            return true;
        }
        state.waxed = true;
        sound = "item.honeycomb.wax_on";
    } else if item_name == "glow_ink_sac" {
        if state.front_glowing && state.back_glowing {
            return true;
        }
        state.front_glowing = true;
        state.back_glowing = true;
        sound = "item.glow_ink_sac.use";
    } else if let Some(color) = item_name.strip_suffix("_dye") {
        state.front_color = color.to_string();
        state.back_color = color.to_string();
        sound = "item.dye.use";
    } else {
        // Waxed signs cannot be edited, so consuming the click avoids opening the editor.
        return state.waxed;
    }
    game.store_sign(dim, pos, &state);
    if game_mode != crate::game::GameMode::Creative.as_i32() {
        crate::ticking::consume_held_item(game, uuid);
    }
    game.play_world_sound(
        sound,
        4,
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
        1.0,
        1.0,
    );
    true
}

impl Game {
    fn sign_type_name(&mut self, dim: DimensionKind, pos: BlockPos) -> &'static str {
        let state = self.world.get_block(dim, pos.x, pos.y, pos.z);
        if data::block_name(state).contains("hanging_sign") {
            "hanging_sign"
        } else {
            "sign"
        }
    }

    /// Ensures a sign block entity exists at `pos`, returning its stored text.
    pub fn ensure_sign(&mut self, dim: DimensionKind, pos: BlockPos) -> SignState {
        self.world
            .ensure_chunk(dim, ChunkPos::from_block(pos.x, pos.z));
        let existing = self
            .world
            .block_entity(dim, pos.x, pos.y, pos.z)
            .map(|be| sign_from_nbt(&be.nbt));
        if let Some(state) = existing {
            return state;
        }
        let state = SignState::default();
        let type_name = self.sign_type_name(dim, pos);
        let nbt = sign_nbt(pos, &state, type_name == "hanging_sign");
        self.world.set_block_entity(dim, type_name, nbt);
        state
    }

    /// Persists sign text and broadcasts the block entity NBT to nearby players.
    pub fn store_sign(&mut self, dim: DimensionKind, pos: BlockPos, state: &SignState) {
        let type_name = self.sign_type_name(dim, pos);
        let nbt = sign_nbt(pos, state, type_name == "hanging_sign");
        self.world
            .set_block_entity(dim, type_name, nbt.clone());
        if let Ok(bytes) = nbt.to_anon_bytes() {
            let packet = encode(&cb::BlockEntityData {
                location: pos,
                action: 1,
                nbt: Some(bytes),
            });
            let cx = f64::from(pos.x) + 0.5;
            let cy = f64::from(pos.y) + 0.5;
            let cz = f64::from(pos.z) + 0.5;
            for player in self.players.values() {
                if player.dim != dim {
                    continue;
                }
                let dx = player.x - cx;
                let dy = player.y - cy;
                let dz = player.z - cz;
                if dx * dx + dy * dy + dz * dz <= 64.0 * 64.0 {
                    let _ = player.send(packet.clone());
                }
            }
        }
    }

    /// Sends the open-sign-editor packet for a sign at `pos`.
    pub fn open_sign_editor(&self, uuid: &Uuid, pos: BlockPos, is_front: bool) {
        if let Some(player) = self.players.get(uuid) {
            player.send_cb(&cb::OpenSignEditor {
                location: pos,
                is_front,
            });
        }
    }

    /// Handles `update_sign`: validates reach and sign block, stores text and syncs it.
    pub fn handle_update_sign(&mut self, uuid: &Uuid, packet: &UpdateSign) {
        let Some((dim, px, py, pz, dead)) = self
            .players
            .get(uuid)
            .map(|p| (p.dim, p.x, p.y, p.z, p.dead))
        else {
            return;
        };
        if dead {
            return;
        }
        let pos = packet.location;
        let dx = f64::from(pos.x) + 0.5 - px;
        let dy = f64::from(pos.y) + 0.5 - (py + 1.62);
        let dz = f64::from(pos.z) + 0.5 - pz;
        if dx * dx + dy * dy + dz * dz > 8.0 * 8.0 {
            return;
        }
        let block = data::block_name(self.world.get_block(dim, pos.x, pos.y, pos.z));
        if !block.ends_with("_sign") {
            return;
        }
        let mut state = self.ensure_sign(dim, pos);
        if state.waxed {
            return;
        }
        let lines: [String; 4] = std::array::from_fn(|i| packet.lines[i].chars().take(384).collect());
        if packet.is_front {
            state.front = lines;
        } else {
            state.back = lines;
        }
        self.store_sign(dim, pos, &state);
    }
}
