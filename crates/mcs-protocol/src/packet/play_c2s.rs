//! Play-state packets sent by the client (serverbound).

use uuid::Uuid;

use super::Serverbound;
use crate::codec::{BlockPos, CodecError, Reader, Result, Writer};

pub const ATTACK: i32 = 0x01;
pub const TELEPORT_CONFIRM: i32 = 0x00;
pub const CHAT_ACK: i32 = 0x06;
pub const CHAT_COMMAND: i32 = 0x07;
pub const CHAT_COMMAND_SIGNED: i32 = 0x08;
pub const CHAT_MESSAGE: i32 = 0x09;
pub const CHAT_SESSION_UPDATE: i32 = 0x0a;
pub const CHUNK_BATCH_RECEIVED: i32 = 0x0b;
pub const CLIENT_COMMAND: i32 = 0x0c;
pub const CLIENT_TICK_END: i32 = 0x0d;
pub const CLIENT_INFORMATION: i32 = 0x0e;
pub const COMMAND_SUGGESTION: i32 = 0x0f;
pub const CONFIGURATION_ACKNOWLEDGED: i32 = 0x10;
pub const WINDOW_CLICK: i32 = 0x12;
pub const CONTAINER_CLOSE: i32 = 0x13;
pub const CUSTOM_PAYLOAD: i32 = 0x16;
pub const INTERACT: i32 = 0x1a;
pub const KEEP_ALIVE: i32 = 0x1c;
pub const MOVE_PLAYER_POS: i32 = 0x1e;
pub const MOVE_PLAYER_POS_ROT: i32 = 0x1f;
pub const MOVE_PLAYER_ROT: i32 = 0x20;
pub const MOVE_PLAYER_STATUS_ONLY: i32 = 0x21;
pub const PING_REQUEST: i32 = 0x26;
pub const PLAYER_ABILITIES: i32 = 0x28;
pub const PLAYER_ACTION: i32 = 0x29;
pub const PLAYER_COMMAND: i32 = 0x2a;
pub const PLAYER_LOADED: i32 = 0x2c;
pub const PONG: i32 = 0x2d;
pub const SET_CARRIED_ITEM: i32 = 0x35;
pub const SET_CREATIVE_MODE_SLOT: i32 = 0x38;
pub const SWING: i32 = 0x3f;
pub const USE_ITEM_ON: i32 = 0x42;
pub const USE_ITEM: i32 = 0x43;
pub const NAME_ITEM: i32 = 0x30;
pub const ENCHANT_ITEM: i32 = 0x11;
pub const UPDATE_SIGN: i32 = 0x3d;
pub const SELECT_TRADE: i32 = 0x33;
pub const SET_BEACON_EFFECT: i32 = 0x34;
pub const VEHICLE_MOVE: i32 = 0x22;
pub const STEER_BOAT: i32 = 0x23;

/// `select_trade` (0x33): the player selected an offer in a merchant window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectTrade {
    pub slot: i32,
}

impl Serverbound for SelectTrade {
    const ID: i32 = SELECT_TRADE;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(SelectTrade {
            slot: r.read_varint()?,
        })
    }
}

/// `set_beacon_effect` (0x34): the player confirmed the beacon effect selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetBeaconEffect {
    pub primary_effect: Option<i32>,
    pub secondary_effect: Option<i32>,
}

impl Serverbound for SetBeaconEffect {
    const ID: i32 = SET_BEACON_EFFECT;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let primary_effect = r.read_option(|r| r.read_varint())?;
        let secondary_effect = r.read_option(|r| r.read_varint())?;
        Ok(SetBeaconEffect {
            primary_effect,
            secondary_effect,
        })
    }
}

/// `vehicle_move` (0x22): the riding player's position/rotation while controlling a vehicle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VehicleMove {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
}

impl Serverbound for VehicleMove {
    const ID: i32 = VEHICLE_MOVE;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(VehicleMove {
            x: r.read_f64()?,
            y: r.read_f64()?,
            z: r.read_f64()?,
            yaw: r.read_f32()?,
            pitch: r.read_f32()?,
            on_ground: r.read_bool()?,
        })
    }
}

/// `steer_boat` (0x23): the client's left/right paddle state while rowing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SteerBoat {
    pub left_paddle: bool,
    pub right_paddle: bool,
}

impl Serverbound for SteerBoat {
    const ID: i32 = STEER_BOAT;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(SteerBoat {
            left_paddle: r.read_bool()?,
            right_paddle: r.read_bool()?,
        })
    }
}

/// `update_sign` (0x3d): the player finished editing one side of a sign.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateSign {
    pub location: BlockPos,
    pub is_front: bool,
    pub lines: [String; 4],
}

impl Serverbound for UpdateSign {
    const ID: i32 = UPDATE_SIGN;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let location = r.read_pos()?;
        let is_front = r.read_bool()?;
        let lines = [
            r.read_string()?,
            r.read_string()?,
            r.read_string()?,
            r.read_string()?,
        ];
        Ok(UpdateSign {
            location,
            is_front,
            lines,
        })
    }
}

/// `enchant_item` (0x11): the player picked one of the three enchanting table offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnchantItem {
    pub window_id: i32,
    pub enchantment: i32,
}

impl Serverbound for EnchantItem {
    const ID: i32 = ENCHANT_ITEM;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let window_id = r.read_varint()?;
        let enchantment = r.read_varint()?;
        Ok(EnchantItem {
            window_id,
            enchantment,
        })
    }
}

/// An item stack with the data components this server models: durability damage, custom
/// name, enchantments, anvil repair cost and custom potion contents.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemStack {
    pub item_id: i32,
    pub count: i32,
    /// Durability damage already taken (component `damage`), 0 = undamaged.
    pub damage: i32,
    /// Anvil custom name (component `custom_name`).
    pub custom_name: Option<String>,
    /// Enchantments as `(enchantment_id, level)` (component `enchantments`).
    pub enchantments: Vec<(i32, i32)>,
    /// Anvil prior-work penalty (component `repair_cost`).
    pub repair_cost: i32,
    /// Custom potion effects `(effect_id, amplifier, duration)` (component `potion_contents`).
    pub potion_effects: Vec<(i32, i32, i32)>,
    /// Custom potion color RGB (component `potion_contents`).
    pub potion_color: Option<i32>,
    /// Server-side potion kind index (0 = not a potion); used for brewing and NBT persistence.
    pub potion_kind: u16,
    /// Lore lines shown below the item name (component `lore`).
    pub lore: Vec<String>,
    /// Leather armor dye color RGB (component `dyed_color`).
    pub dyed_color: Option<i32>,
    /// Unbreakable flag (component `unbreakable`).
    pub unbreakable: bool,
}

impl ItemStack {
    pub const EMPTY: ItemStack = ItemStack {
        item_id: 0,
        count: 0,
        damage: 0,
        custom_name: None,
        enchantments: Vec::new(),
        repair_cost: 0,
        potion_effects: Vec::new(),
        potion_color: None,
        potion_kind: 0,
        lore: Vec::new(),
        dyed_color: None,
        unbreakable: false,
    };

    pub fn new(item_id: i32, count: i32) -> Self {
        ItemStack {
            item_id,
            count,
            ..ItemStack::EMPTY
        }
    }

    pub fn is_empty(&self) -> bool {
        self.count <= 0
    }

    /// Whether two stacks are the same item with identical components (ignoring count).
    pub fn same_kind(&self, other: &ItemStack) -> bool {
        self.item_id == other.item_id
            && self.damage == other.damage
            && self.custom_name == other.custom_name
            && self.enchantments == other.enchantments
            && self.repair_cost == other.repair_cost
            && self.potion_effects == other.potion_effects
            && self.potion_color == other.potion_color
            && self.potion_kind == other.potion_kind
            && self.lore == other.lore
            && self.dyed_color == other.dyed_color
            && self.unbreakable == other.unbreakable
    }

    pub fn with_damage(mut self, damage: i32) -> Self {
        self.damage = damage;
        self
    }

    pub fn with_custom_name(mut self, name: impl Into<String>) -> Self {
        self.custom_name = Some(name.into());
        self
    }

    pub fn with_enchantment(mut self, id: i32, level: i32) -> Self {
        if let Some(entry) = self.enchantments.iter_mut().find(|(e, _)| *e == id) {
            entry.1 = level;
        } else {
            self.enchantments.push((id, level));
            self.enchantments.sort_by_key(|(e, _)| *e);
        }
        self
    }

    pub fn with_potion(mut self, effects: Vec<(i32, i32, i32)>, color: i32) -> Self {
        self.potion_effects = effects;
        self.potion_color = Some(color);
        self
    }

    pub fn with_lore(mut self, lines: Vec<String>) -> Self {
        self.lore = lines;
        self
    }

    pub fn with_dyed_color(mut self, color: i32) -> Self {
        self.dyed_color = Some(color & 0x00ff_ffff);
        self
    }

    pub fn with_unbreakable(mut self, unbreakable: bool) -> Self {
        self.unbreakable = unbreakable;
        self
    }

    pub fn has_components(&self) -> bool {
        self.damage != 0
            || self.custom_name.is_some()
            || !self.enchantments.is_empty()
            || self.repair_cost != 0
            || !self.potion_effects.is_empty()
            || self.potion_color.is_some()
            || !self.lore.is_empty()
            || self.dyed_color.is_some()
            || self.unbreakable
    }

    /// Encodes the stack for 26.1 including supported data components.
    pub fn write(&self, w: &mut Writer) {
        if self.is_empty() {
            w.write_varint(0);
            return;
        }
        w.write_varint(self.count);
        w.write_varint(self.item_id);
        let mut added = 0;
        if self.damage != 0 {
            added += 1;
        }
        if self.custom_name.is_some() {
            added += 1;
        }
        if !self.enchantments.is_empty() {
            added += 1;
        }
        if self.repair_cost != 0 {
            added += 1;
        }
        if !self.potion_effects.is_empty() || self.potion_color.is_some() {
            added += 1;
        }
        if self.unbreakable {
            added += 1;
        }
        if !self.lore.is_empty() {
            added += 1;
        }
        if self.dyed_color.is_some() {
            added += 1;
        }
        w.write_varint(added);
        w.write_varint(0); // removed components
        if self.damage != 0 {
            w.write_varint(3); // damage
            w.write_varint(self.damage);
        }
        if self.unbreakable {
            w.write_varint(4); // unbreakable (void)
        }
        if !self.lore.is_empty() {
            w.write_varint(11); // lore (list of anonymous NBT text components)
            w.write_varint(self.lore.len() as i32);
            for line in &self.lore {
                let nbt = mcs_nbt::Tag::String(line.clone())
                    .to_anon_bytes()
                    .unwrap_or_default();
                w.write_fixed(&nbt);
            }
        }
        if let Some(color) = self.dyed_color {
            w.write_varint(44); // dyed_color
            w.write_i32(color);
        }
        if let Some(name) = &self.custom_name {
            w.write_varint(6); // custom_name (anonymous NBT text component)
            let nbt = mcs_nbt::Tag::String(name.clone())
                .to_anon_bytes()
                .unwrap_or_default();
            w.write_fixed(&nbt);
        }
        if !self.enchantments.is_empty() {
            w.write_varint(13); // enchantments
            w.write_varint(self.enchantments.len() as i32);
            for &(id, level) in &self.enchantments {
                w.write_varint(id);
                w.write_varint(level);
            }
        }
        if self.repair_cost != 0 {
            w.write_varint(19); // repair_cost
            w.write_varint(self.repair_cost);
        }
        if !self.potion_effects.is_empty() || self.potion_color.is_some() {
            w.write_varint(51); // potion_contents
            w.write_bool(false); // potion id absent (custom effects only)
            match self.potion_color {
                Some(color) => {
                    w.write_bool(true);
                    w.write_i32(color);
                }
                None => w.write_bool(false),
            }
            w.write_varint(self.potion_effects.len() as i32);
            for &(effect, amplifier, duration) in &self.potion_effects {
                w.write_varint(effect);
                w.write_varint(amplifier);
                w.write_varint(duration);
                w.write_bool(false); // ambient
                w.write_bool(true); // show particles
                w.write_bool(true); // show icon
                w.write_bool(false); // hidden effect
            }
            w.write_bool(false); // custom name
        }
    }

    /// Decodes an incoming stack, rejecting stacks that carry data components.
    pub fn read(r: &mut Reader<'_>) -> Result<Self> {
        let count = r.read_varint()?;
        if count <= 0 {
            return Ok(ItemStack::EMPTY);
        }
        if count > 99 {
            return Err(CodecError::InvalidPacket("slot count"));
        }
        let item_id = r.read_varint()?;
        if item_id <= 0 {
            return Err(CodecError::InvalidPacket("item id"));
        }
        let added = r.read_varint()?;
        let removed = r.read_varint()?;
        if added != 0 || removed != 0 {
            return Err(CodecError::InvalidPacket("item stack data components are not supported"));
        }
        Ok(ItemStack::new(item_id, count))
    }
}

/// `name_item` (0x30): the anvil text field changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameItem {
    pub name: String,
}

impl Serverbound for NameItem {
    const ID: i32 = NAME_ITEM;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let name = r.read_string()?;
        if name.len() > 50 {
            return Err(CodecError::InvalidPacket("anvil name too long"));
        }
        Ok(NameItem { name })
    }
}

/// Attack (`attack`, 0x01): the player swings at an entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attack {
    pub entity_id: i32,
}

impl Serverbound for Attack {
    const ID: i32 = ATTACK;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Attack {
            entity_id: r.read_varint()?,
        })
    }
}

/// Interact (`interact`/`use_entity`, 0x1a). The target location vector is skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UseEntity {
    pub target: i32,
    pub hand: i32,
    pub sneaking: bool,
}

impl Serverbound for UseEntity {
    const ID: i32 = INTERACT;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let target = r.read_varint()?;
        let hand = r.read_varint()?;
        // LpVec3: a flag byte whose low three bits mark the present axes (i16 each).
        let flags = r.read_u8()?;
        if flags & !0x07 != 0 {
            return Err(CodecError::InvalidPacket("lpvec3 flags"));
        }
        for bit in 0..3 {
            if flags & (1 << bit) != 0 {
                let _ = r.read_i16()?;
            }
        }
        let sneaking = r.read_bool()?;
        Ok(UseEntity {
            target,
            hand,
            sneaking,
        })
    }
}

/// One predicted slot change sent with `window_click`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedSlot {
    pub location: i16,
    pub item: Option<ItemStack>,
}

/// Click Container (`window_click`, 0x12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowClick {
    pub window_id: i32,
    pub state_id: i32,
    pub slot: i16,
    pub mouse_button: i8,
    pub mode: i32,
    pub changed_slots: Vec<ChangedSlot>,
}

/// Decodes a hashed slot sent by the client; data component hashes are skipped.
fn read_hashed_slot(r: &mut Reader<'_>) -> Result<Option<ItemStack>> {
    let item_id = r.read_varint()?;
    let count = r.read_varint()?;
    let components = r.read_varint()?;
    if !(0..=64).contains(&components) {
        return Err(CodecError::InvalidPacket("hashed slot component count"));
    }
    for _ in 0..components {
        let _component_type = r.read_varint()?;
        let _hash = r.read_i32()?;
    }
    let remove = r.read_varint()?;
    if !(0..=64).contains(&remove) {
        return Err(CodecError::InvalidPacket("hashed slot remove count"));
    }
    for _ in 0..remove {
        let _component_type = r.read_varint()?;
    }
    // Hashed slots only carry component type ids and hashes; extra details are ignored.
    let _ = (components, remove);
    if count <= 0 {
        Ok(None)
    } else {
        Ok(Some(ItemStack::new(item_id, count)))
    }
}

impl Serverbound for WindowClick {
    const ID: i32 = WINDOW_CLICK;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let window_id = r.read_varint()?;
        let state_id = r.read_varint()?;
        let slot = r.read_i16()?;
        let mouse_button = r.read_i8()?;
        let mode = r.read_varint()?;
        if !(0..=6).contains(&mode) {
            return Err(CodecError::InvalidPacket("window click mode"));
        }
        let changed_count = r.read_varint()?;
        if !(0..=64).contains(&changed_count) {
            return Err(CodecError::InvalidPacket("changed slot count"));
        }
        let mut changed_slots = Vec::with_capacity(changed_count as usize);
        for _ in 0..changed_count {
            let location = r.read_i16()?;
            let item = r.read_option(read_hashed_slot)?.flatten();
            changed_slots.push(ChangedSlot { location, item });
        }
        let _cursor = r.read_option(read_hashed_slot)?;
        Ok(WindowClick {
            window_id,
            state_id,
            slot,
            mouse_button,
            mode,
            changed_slots,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TeleportConfirm {
    pub teleport_id: i32,
}

impl Serverbound for TeleportConfirm {
    const ID: i32 = TELEPORT_CONFIRM;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(TeleportConfirm {
            teleport_id: r.read_varint()?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatAck {
    pub count: i32,
}

impl Serverbound for ChatAck {
    const ID: i32 = CHAT_ACK;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(ChatAck {
            count: r.read_varint()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatCommand {
    pub command: String,
}

impl Serverbound for ChatCommand {
    const ID: i32 = CHAT_COMMAND;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let command = r.read_string()?;
        if command.len() > 8192 {
            return Err(CodecError::InvalidPacket("command too long"));
        }
        Ok(ChatCommand { command })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatCommandSigned {
    pub command: String,
    pub timestamp: i64,
    pub salt: i64,
    pub argument_signatures: Vec<(String, [u8; 256])>,
    pub message_count: i32,
    pub acknowledged: [u8; 3],
    pub checksum: u8,
}

impl Serverbound for ChatCommandSigned {
    const ID: i32 = CHAT_COMMAND_SIGNED;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let command = r.read_string()?;
        let timestamp = r.read_i64()?;
        let salt = r.read_i64()?;
        let n = r.read_varint()?;
        if !(0..=16).contains(&n) {
            return Err(CodecError::InvalidPacket("argument signature count"));
        }
        let mut argument_signatures = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let name = r.read_string()?;
            let sig: [u8; 256] = r.read_fixed(256)?.try_into().unwrap();
            argument_signatures.push((name, sig));
        }
        let message_count = r.read_varint()?;
        let acknowledged: [u8; 3] = r.read_fixed(3)?.try_into().unwrap();
        let checksum = r.read_u8()?;
        Ok(ChatCommandSigned {
            command,
            timestamp,
            salt,
            argument_signatures,
            message_count,
            acknowledged,
            checksum,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub message: String,
    pub timestamp: i64,
    pub salt: i64,
    pub signature: Option<[u8; 256]>,
    pub offset: i32,
    pub acknowledged: [u8; 3],
    pub checksum: u8,
}

impl Serverbound for ChatMessage {
    const ID: i32 = CHAT_MESSAGE;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let message = r.read_string()?;
        if message.len() > 256 {
            return Err(CodecError::InvalidPacket("chat message too long"));
        }
        let timestamp = r.read_i64()?;
        let salt = r.read_i64()?;
        let signature = r.read_option(|r| {
            let sig: [u8; 256] = r.read_fixed(256)?.try_into().unwrap();
            Ok(sig)
        })?;
        let offset = r.read_varint()?;
        let acknowledged: [u8; 3] = r.read_fixed(3)?.try_into().unwrap();
        let checksum = r.read_u8()?;
        Ok(ChatMessage {
            message,
            timestamp,
            salt,
            signature,
            offset,
            acknowledged,
            checksum,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSessionUpdate {
    pub session_uuid: Uuid,
    pub expire_time: i64,
    pub public_key: Vec<u8>,
    pub signature: Vec<u8>,
}

impl Serverbound for ChatSessionUpdate {
    const ID: i32 = CHAT_SESSION_UPDATE;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(ChatSessionUpdate {
            session_uuid: r.read_uuid()?,
            expire_time: r.read_i64()?,
            public_key: r.read_byte_array(8192)?.to_vec(),
            signature: r.read_byte_array(8192)?.to_vec(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChunkBatchReceived {
    pub chunks_per_tick: f32,
}

impl Serverbound for ChunkBatchReceived {
    const ID: i32 = CHUNK_BATCH_RECEIVED;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(ChunkBatchReceived {
            chunks_per_tick: r.read_f32()?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientCommand {
    /// 0 = perform respawn, 1 = request stats, 2 = request gamerule values.
    pub action_id: i32,
}

impl Serverbound for ClientCommand {
    const ID: i32 = CLIENT_COMMAND;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(ClientCommand {
            action_id: r.read_varint()?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientTickEnd;

impl Serverbound for ClientTickEnd {
    const ID: i32 = CLIENT_TICK_END;
    fn read(_r: &mut Reader<'_>) -> Result<Self> {
        Ok(ClientTickEnd)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientInformation {
    pub settings: super::ClientSettings,
}

impl Serverbound for ClientInformation {
    const ID: i32 = CLIENT_INFORMATION;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(ClientInformation {
            settings: super::ClientSettings::read(r)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSuggestion {
    pub transaction_id: i32,
    pub text: String,
}

impl Serverbound for CommandSuggestion {
    const ID: i32 = COMMAND_SUGGESTION;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(CommandSuggestion {
            transaction_id: r.read_varint()?,
            text: r.read_string()?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigurationAcknowledged;

impl Serverbound for ConfigurationAcknowledged {
    const ID: i32 = CONFIGURATION_ACKNOWLEDGED;
    fn read(_r: &mut Reader<'_>) -> Result<Self> {
        Ok(ConfigurationAcknowledged)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContainerClose {
    pub window_id: i32,
}

impl Serverbound for ContainerClose {
    const ID: i32 = CONTAINER_CLOSE;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(ContainerClose {
            window_id: r.read_varint()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomPayload {
    pub channel: String,
    pub data: Vec<u8>,
}

impl Serverbound for CustomPayload {
    const ID: i32 = CUSTOM_PAYLOAD;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(CustomPayload {
            channel: r.read_string()?,
            data: r.take_rest().to_vec(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeepAlive {
    pub id: i64,
}

impl Serverbound for KeepAlive {
    const ID: i32 = KEEP_ALIVE;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(KeepAlive {
            id: r.read_i64()?,
        })
    }
}

/// Movement flags byte: bit 0 = on ground, bit 1 = has horizontal collision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MovementFlags(pub u8);

impl MovementFlags {
    pub fn on_ground(self) -> bool {
        self.0 & 0x01 != 0
    }
    pub fn horizontal_collision(self) -> bool {
        self.0 & 0x02 != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovePlayerPos {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub flags: MovementFlags,
}

impl Serverbound for MovePlayerPos {
    const ID: i32 = MOVE_PLAYER_POS;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(MovePlayerPos {
            x: r.read_f64()?,
            y: r.read_f64()?,
            z: r.read_f64()?,
            flags: MovementFlags(r.read_u8()?),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovePlayerPosRot {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
    pub flags: MovementFlags,
}

impl Serverbound for MovePlayerPosRot {
    const ID: i32 = MOVE_PLAYER_POS_ROT;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(MovePlayerPosRot {
            x: r.read_f64()?,
            y: r.read_f64()?,
            z: r.read_f64()?,
            yaw: r.read_f32()?,
            pitch: r.read_f32()?,
            flags: MovementFlags(r.read_u8()?),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovePlayerRot {
    pub yaw: f32,
    pub pitch: f32,
    pub flags: MovementFlags,
}

impl Serverbound for MovePlayerRot {
    const ID: i32 = MOVE_PLAYER_ROT;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(MovePlayerRot {
            yaw: r.read_f32()?,
            pitch: r.read_f32()?,
            flags: MovementFlags(r.read_u8()?),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MovePlayerStatusOnly {
    pub flags: MovementFlags,
}

impl Serverbound for MovePlayerStatusOnly {
    const ID: i32 = MOVE_PLAYER_STATUS_ONLY;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(MovePlayerStatusOnly {
            flags: MovementFlags(r.read_u8()?),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PingRequest {
    pub id: i64,
}

impl Serverbound for PingRequest {
    const ID: i32 = PING_REQUEST;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(PingRequest {
            id: r.read_i64()?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerAbilities {
    pub flags: i8,
}

impl Serverbound for PlayerAbilities {
    const ID: i32 = PLAYER_ABILITIES;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(PlayerAbilities {
            flags: r.read_i8()?,
        })
    }
}

/// Block digging stages sent in `player_action`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerAction {
    /// 0 start digging, 1 cancel digging, 2 finish digging, 3 drop item stack,
    /// 4 drop item, 5 shoot arrow / finish eating, 6 swap item in hand.
    pub status: i32,
    pub location: BlockPos,
    pub face: i8,
    pub sequence: i32,
}

impl Serverbound for PlayerAction {
    const ID: i32 = PLAYER_ACTION;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(PlayerAction {
            status: r.read_varint()?,
            location: r.read_pos()?,
            face: r.read_i8()?,
            sequence: r.read_varint()?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerCommand {
    pub entity_id: i32,
    pub action_id: i32,
    pub jump_boost: i32,
}

impl Serverbound for PlayerCommand {
    const ID: i32 = PLAYER_COMMAND;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(PlayerCommand {
            entity_id: r.read_varint()?,
            action_id: r.read_varint()?,
            jump_boost: r.read_varint()?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerLoaded;

impl Serverbound for PlayerLoaded {
    const ID: i32 = PLAYER_LOADED;
    fn read(_r: &mut Reader<'_>) -> Result<Self> {
        Ok(PlayerLoaded)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pong {
    pub id: i32,
}

impl Serverbound for Pong {
    const ID: i32 = PONG;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Pong {
            id: r.read_i32()?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetCarriedItem {
    pub slot: i16,
}

impl Serverbound for SetCarriedItem {
    const ID: i32 = SET_CARRIED_ITEM;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(SetCarriedItem {
            slot: r.read_i16()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetCreativeModeSlot {
    pub slot: i16,
    pub item: ItemStack,
}

impl Serverbound for SetCreativeModeSlot {
    const ID: i32 = SET_CREATIVE_MODE_SLOT;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(SetCreativeModeSlot {
            slot: r.read_i16()?,
            item: ItemStack::read(r)?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Swing {
    /// 0 = main hand, 1 = off hand.
    pub hand: i32,
}

impl Serverbound for Swing {
    const ID: i32 = SWING;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Swing {
            hand: r.read_varint()?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UseItemOn {
    pub hand: i32,
    pub location: BlockPos,
    /// Face direction 0..5 (down, up, north, south, west, east).
    pub direction: i32,
    pub cursor_x: f32,
    pub cursor_y: f32,
    pub cursor_z: f32,
    pub inside_block: bool,
    pub world_border_hit: bool,
    pub sequence: i32,
}

impl Serverbound for UseItemOn {
    const ID: i32 = USE_ITEM_ON;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(UseItemOn {
            hand: r.read_varint()?,
            location: r.read_pos()?,
            direction: r.read_varint()?,
            cursor_x: r.read_f32()?,
            cursor_y: r.read_f32()?,
            cursor_z: r.read_f32()?,
            inside_block: r.read_bool()?,
            world_border_hit: r.read_bool()?,
            sequence: r.read_varint()?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UseItem {
    pub hand: i32,
    pub sequence: i32,
    pub rotation: (f32, f32),
}

impl Serverbound for UseItem {
    const ID: i32 = USE_ITEM;
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(UseItem {
            hand: r.read_varint()?,
            sequence: r.read_varint()?,
            rotation: (r.read_f32()?, r.read_f32()?),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::Writer;

    fn encode<T: Serverbound>(value: T, f: impl FnOnce(&mut Writer, &T)) -> Vec<u8> {
        let mut w = Writer::new();
        f(&mut w, &value);
        w.into_bytes().to_vec()
    }

    #[test]
    fn decodes_movement_packets() {
        let body = encode(MovePlayerPosRot {
            x: -4.5,
            y: -60.0,
            z: 0.5,
            yaw: 90.0,
            pitch: 12.5,
            flags: MovementFlags(1),
        }, |w, _| {
            w.write_f64(-4.5);
            w.write_f64(-60.0);
            w.write_f64(0.5);
            w.write_f32(90.0);
            w.write_f32(12.5);
            w.write_u8(1);
        });
        let mut r = Reader::new(&body);
        let p = MovePlayerPosRot::read(&mut r).unwrap();
        assert_eq!(p.x, -4.5);
        assert_eq!(p.y, -60.0);
        assert!(p.flags.on_ground());
        assert!(r.is_empty());
    }

    #[test]
    fn decodes_slot_and_rejects_components() {
        let mut w = Writer::new();
        w.write_varint(0);
        let empty = ItemStack::read(&mut Reader::new(&w.into_bytes())).unwrap();
        assert!(empty.is_empty());

        let mut w = Writer::new();
        w.write_varint(16);
        w.write_varint(1);
        w.write_varint(0);
        w.write_varint(0);
        let bytes = w.into_bytes();
        let stack = ItemStack::read(&mut Reader::new(&bytes)).unwrap();
        assert_eq!(stack, ItemStack::new(1, 16));

        let mut w = Writer::new();
        w.write_varint(1);
        w.write_varint(1);
        w.write_varint(1);
        w.write_varint(0);
        let bytes = w.into_bytes();
        assert!(ItemStack::read(&mut Reader::new(&bytes)).is_err());
    }

    #[test]
    fn decodes_attack_and_window_click() {
        let body = encode(Attack { entity_id: 42 }, |w, _| w.write_varint(42));
        assert_eq!(Attack::read(&mut Reader::new(&body)).unwrap().entity_id, 42);

        let mut w = Writer::new();
        w.write_varint(0);
        w.write_varint(3);
        w.write_i16(36);
        w.write_i8(0);
        w.write_varint(0);
        w.write_varint(1);
        w.write_i16(36);
        w.write_bool(false);
        w.write_bool(false);
        let bytes = w.into_bytes();
        let click = WindowClick::read(&mut Reader::new(&bytes)).unwrap();
        assert_eq!(click.window_id, 0);
        assert_eq!(click.state_id, 3);
        assert_eq!(click.slot, 36);
        assert_eq!(click.mode, 0);
        assert_eq!(click.changed_slots.len(), 1);
        assert_eq!(click.changed_slots[0].location, 36);
        assert!(click.changed_slots[0].item.is_none());
    }

    #[test]
    fn decodes_interact_skipping_location() {
        let mut w = Writer::new();
        w.write_varint(7);
        w.write_varint(0);
        w.write_u8(0);
        w.write_bool(false);
        let bytes = w.into_bytes();
        let packet = UseEntity::read(&mut Reader::new(&bytes)).unwrap();
        assert_eq!(packet.target, 7);
        assert_eq!(packet.hand, 0);
        assert!(!packet.sneaking);
    }

    #[test]
    fn decodes_chat_message() {
        let mut w = Writer::new();
        w.write_string("hello");
        w.write_i64(1);
        w.write_i64(2);
        w.write_bool(false);
        w.write_varint(0);
        w.write_fixed(&[0, 0, 0]);
        w.write_u8(0);
        let bytes = w.into_bytes();
        let msg = ChatMessage::read(&mut Reader::new(&bytes)).unwrap();
        assert_eq!(msg.message, "hello");
        assert!(msg.signature.is_none());
        assert_eq!(msg.offset, 0);
    }

    #[test]
    fn decodes_vehicle_trade_and_beacon_packets() {
        let mut w = Writer::new();
        w.write_f64(1.5);
        w.write_f64(-60.0);
        w.write_f64(2.5);
        w.write_f32(45.0);
        w.write_f32(0.0);
        w.write_bool(true);
        let bytes = w.into_bytes();
        let mv = VehicleMove::read(&mut Reader::new(&bytes)).unwrap();
        assert_eq!((mv.x, mv.y, mv.z), (1.5, -60.0, 2.5));
        assert!(mv.on_ground);

        let body = encode(SelectTrade { slot: 2 }, |w, _| w.write_varint(2));
        assert_eq!(SelectTrade::read(&mut Reader::new(&body)).unwrap().slot, 2);

        let mut w = Writer::new();
        w.write_bool(true);
        w.write_varint(4);
        w.write_bool(false);
        let bytes = w.into_bytes();
        let beacon = SetBeaconEffect::read(&mut Reader::new(&bytes)).unwrap();
        assert_eq!(beacon.primary_effect, Some(4));
        assert_eq!(beacon.secondary_effect, None);

        let mut w = Writer::new();
        w.write_bool(true);
        w.write_bool(false);
        let bytes = w.into_bytes();
        let steer = SteerBoat::read(&mut Reader::new(&bytes)).unwrap();
        assert!(steer.left_paddle && !steer.right_paddle);
    }

    #[test]
    fn encodes_extra_item_components() {
        let stack = ItemStack::new(5, 1)
            .with_lore(vec!["first".into(), "second".into()])
            .with_dyed_color(0x112233)
            .with_unbreakable(true);
        let mut w = Writer::new();
        stack.write(&mut w);
        let bytes = w.into_bytes();
        let mut r = Reader::new(&bytes);
        assert_eq!(r.read_varint().unwrap(), 1);
        assert_eq!(r.read_varint().unwrap(), 5);
        assert_eq!(r.read_varint().unwrap(), 3, "three added components");
        assert_eq!(r.read_varint().unwrap(), 0, "no removed components");
        assert_eq!(r.read_varint().unwrap(), 4, "unbreakable");
        assert_eq!(r.read_varint().unwrap(), 11, "lore");
        assert_eq!(r.read_varint().unwrap(), 2, "two lore lines");
        assert!(!r.is_empty());
    }
}
