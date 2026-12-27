//! Play-state packets sent by the server (clientbound).

use uuid::Uuid;

use super::Clientbound;
use crate::codec::{BlockPos, Writer};
use crate::packet::play_c2s::ItemStack;

pub const ADD_ENTITY: i32 = 0x01;
pub const ANIMATE: i32 = 0x02;
pub const ACKNOWLEDGE_PLAYER_DIGGING: i32 = 0x04;
pub const BLOCK_DESTRUCTION: i32 = 0x05;
pub const BLOCK_ENTITY_DATA: i32 = 0x06;
pub const BLOCK_EVENT: i32 = 0x07;
pub const BLOCK_UPDATE: i32 = 0x08;
pub const CHANGE_DIFFICULTY: i32 = 0x0a;
pub const CHUNK_BATCH_FINISHED: i32 = 0x0b;
pub const CHUNK_BATCH_START: i32 = 0x0c;
pub const CLOSE_CONTAINER: i32 = 0x11;
pub const CONTAINER_SET_CONTENT: i32 = 0x12;
pub const CRAFT_PROGRESS_BAR: i32 = 0x13;
pub const CONTAINER_SET_SLOT: i32 = 0x14;
pub const DECLARE_COMMANDS: i32 = 0x10;
pub const DECLARE_RECIPES: i32 = 0x85;
pub const ENTITY_EVENT: i32 = 0x22;
pub const ENTITY_EFFECT: i32 = 0x84;
pub const ENTITY_EQUIPMENT: i32 = 0x66;
pub const ENTITY_METADATA: i32 = 0x63;
pub const ENTITY_TELEPORT: i32 = 0x7d;
pub const ENTITY_UPDATE_ATTRIBUTES: i32 = 0x83;
pub const ENTITY_VELOCITY: i32 = 0x65;
pub const EXPERIENCE: i32 = 0x67;
pub const FORGET_LEVEL_CHUNK: i32 = 0x25;
pub const GAME_EVENT: i32 = 0x26;
pub const HELD_ITEM_SLOT: i32 = 0x69;
pub const HURT_ANIMATION: i32 = 0x2a;
pub const INITIALIZE_WORLD_BORDER: i32 = 0x2b;
pub const KEEP_ALIVE: i32 = 0x2c;
pub const OPEN_SCREEN: i32 = 0x3b;
pub const OPEN_SIGN_EDITOR: i32 = 0x3c;
pub const SET_PASSENGERS: i32 = 0x6b;
pub const TRADE_LIST: i32 = 0x34;
pub const VEHICLE_MOVE: i32 = 0x39;
pub const PLAYER_COMBAT_KILL: i32 = 0x44;
pub const RECIPE_BOOK_SETTINGS: i32 = 0x4c;
pub const LOGIN: i32 = 0x31;
pub const MAP_CHUNK: i32 = 0x2d;
pub const PING: i32 = 0x3d;
pub const PONG_RESPONSE: i32 = 0x3e;
pub const PLAYER_ABILITIES: i32 = 0x40;
pub const PLAYER_CHAT: i32 = 0x41;
pub const PLAYER_INFO_REMOVE: i32 = 0x45;
pub const PLAYER_INFO_UPDATE: i32 = 0x46;
pub const PLAYER_POSITION: i32 = 0x48;
pub const PLAYERLIST_HEADER: i32 = 0x7a;
pub const PROFILELESS_CHAT: i32 = 0x21;
pub const REMOVE_ENTITIES: i32 = 0x4d;
pub const COLLECT_ITEM: i32 = 0x7c;
pub const RESPAWN: i32 = 0x52;
pub const ROTATE_HEAD: i32 = 0x53;
pub const SERVER_DATA: i32 = 0x56;
pub const SET_ACTION_BAR_TEXT: i32 = 0x57;
pub const SET_CHUNK_CACHE_CENTER: i32 = 0x5e;
pub const SET_CHUNK_CACHE_RADIUS: i32 = 0x5f;
pub const SET_CURSOR_ITEM: i32 = 0x60;
pub const SET_DEFAULT_SPAWN_POSITION: i32 = 0x61;
pub const SET_EXPERIENCE: i32 = EXPERIENCE;
pub const SET_HELD_SLOT: i32 = HELD_ITEM_SLOT;
pub const SET_PLAYER_INVENTORY: i32 = 0x6c;
pub const SET_SIMULATION_DISTANCE: i32 = 0x6f;
pub const SET_TIME: i32 = 0x71;
pub const SOUND_EFFECT: i32 = 0x75;
pub const START_CONFIGURATION: i32 = 0x76;
pub const SYSTEM_CHAT: i32 = 0x79;
pub const TAGS: i32 = 0x86;
pub const TICKING_STATE: i32 = 0x7f;
pub const TICKING_STEP: i32 = 0x80;
pub const UPDATE_HEALTH: i32 = 0x68;
pub const UPDATE_LIGHT: i32 = 0x30;
pub const UPDATE_TIME: i32 = SET_TIME;
pub const UPDATE_VIEW_DISTANCE: i32 = SET_CHUNK_CACHE_RADIUS;
pub const UPDATE_VIEW_POSITION: i32 = SET_CHUNK_CACHE_CENTER;
pub const MOVE_ENTITY_POS: i32 = 0x35;
pub const MOVE_ENTITY_POS_ROT: i32 = 0x36;
pub const MOVE_ENTITY_ROT: i32 = 0x38;
pub const REMOVE_MOB_EFFECT: i32 = 0x4e;
pub const KICK_DISCONNECT: i32 = 0x20;
pub const UPDATE_ATTRIBUTES: i32 = ENTITY_UPDATE_ATTRIBUTES;
pub const WORLD_EVENT: i32 = 0x2e;

/// The overworld-like dimension description embedded in Join Game and Respawn.
#[derive(Debug, Clone, PartialEq)]
pub struct WorldState {
    /// Index into the `minecraft:dimension_type` registry sent in configuration.
    pub dimension_type: i32,
    pub dimension_name: String,
    pub hashed_seed: i64,
    pub game_mode: u8,
    pub previous_game_mode: i8,
    pub is_debug: bool,
    pub is_flat: bool,
    pub death_location: Option<(String, BlockPos)>,
    pub portal_cooldown: i32,
    pub sea_level: i32,
}

impl WorldState {
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.dimension_type);
        w.write_string(&self.dimension_name);
        w.write_i64(self.hashed_seed);
        w.write_i8(self.game_mode as i8);
        w.write_i8(self.previous_game_mode);
        w.write_bool(self.is_debug);
        w.write_bool(self.is_flat);
        match &self.death_location {
            Some((dim, pos)) => {
                w.write_bool(true);
                w.write_string(dim);
                w.write_pos(*pos);
            }
            None => w.write_bool(false),
        }
        w.write_varint(self.portal_cooldown);
        w.write_varint(self.sea_level);
    }
}

/// Join Game (`login`, 0x31).
#[derive(Debug, Clone, PartialEq)]
pub struct JoinGame {
    pub entity_id: i32,
    pub hardcore: bool,
    pub world_names: Vec<String>,
    pub max_players: i32,
    pub view_distance: i32,
    pub simulation_distance: i32,
    pub reduced_debug_info: bool,
    pub enable_respawn_screen: bool,
    pub do_limited_crafting: bool,
    pub world: WorldState,
    pub enforces_secure_chat: bool,
}

impl Clientbound for JoinGame {
    const ID: i32 = LOGIN;
    fn write(&self, w: &mut Writer) {
        w.write_i32(self.entity_id);
        w.write_bool(self.hardcore);
        w.write_varint(self.world_names.len() as i32);
        for name in &self.world_names {
            w.write_string(name);
        }
        w.write_varint(self.max_players);
        w.write_varint(self.view_distance);
        w.write_varint(self.simulation_distance);
        w.write_bool(self.reduced_debug_info);
        w.write_bool(self.enable_respawn_screen);
        w.write_bool(self.do_limited_crafting);
        self.world.write(w);
        w.write_bool(self.enforces_secure_chat);
    }
}

/// Respawn (`respawn`, 0x52).
#[derive(Debug, Clone, PartialEq)]
pub struct Respawn {
    pub world: WorldState,
    pub copy_metadata: u8,
}

impl Clientbound for Respawn {
    const ID: i32 = RESPAWN;
    fn write(&self, w: &mut Writer) {
        self.world.write(w);
        w.write_u8(self.copy_metadata);
    }
}

/// Synchronize Player Position (`player_position`, 0x48).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerPosition {
    pub teleport_id: i32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub dx: f64,
    pub dy: f64,
    pub dz: f64,
    pub yaw: f32,
    pub pitch: f32,
    /// Relative-flags bitfield; 0 means every field is absolute.
    pub flags: u32,
}

impl Clientbound for PlayerPosition {
    const ID: i32 = PLAYER_POSITION;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.teleport_id);
        w.write_f64(self.x);
        w.write_f64(self.y);
        w.write_f64(self.z);
        w.write_f64(self.dx);
        w.write_f64(self.dy);
        w.write_f64(self.dz);
        w.write_f32(self.yaw);
        w.write_f32(self.pitch);
        w.write_i32(self.flags as i32);
    }
}

/// Set Default Spawn Position (`set_default_spawn_position`, 0x61).
#[derive(Debug, Clone, PartialEq)]
pub struct SetDefaultSpawnPosition {
    pub dimension: String,
    pub location: BlockPos,
    pub yaw: f32,
    pub pitch: f32,
}

impl Clientbound for SetDefaultSpawnPosition {
    const ID: i32 = SET_DEFAULT_SPAWN_POSITION;
    fn write(&self, w: &mut Writer) {
        w.write_string(&self.dimension);
        w.write_pos(self.location);
        w.write_f32(self.yaw);
        w.write_f32(self.pitch);
    }
}

/// Change Difficulty (`change_difficulty`, 0x0a).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Difficulty {
    pub difficulty: i32,
    pub locked: bool,
}

impl Clientbound for Difficulty {
    const ID: i32 = CHANGE_DIFFICULTY;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.difficulty);
        w.write_bool(self.locked);
    }
}

/// Player Abilities (`player_abilities`, 0x40).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerAbilities {
    pub flags: i8,
    pub flying_speed: f32,
    pub walking_speed: f32,
}

impl Clientbound for PlayerAbilities {
    const ID: i32 = PLAYER_ABILITIES;
    fn write(&self, w: &mut Writer) {
        w.write_i8(self.flags);
        w.write_f32(self.flying_speed);
        w.write_f32(self.walking_speed);
    }
}

/// Set Held Item (`set_held_slot`, 0x69).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetHeldSlot {
    pub slot: i32,
}

impl Clientbound for SetHeldSlot {
    const ID: i32 = HELD_ITEM_SLOT;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.slot);
    }
}

/// Entity Event (`entity_event`, 0x22).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityEvent {
    pub entity_id: i32,
    pub status: i8,
}

impl Clientbound for EntityEvent {
    const ID: i32 = ENTITY_EVENT;
    fn write(&self, w: &mut Writer) {
        w.write_i32(self.entity_id);
        w.write_i8(self.status);
    }
}

/// Game Event (`game_event`, 0x26).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GameEvent {
    pub reason: u8,
    pub value: f32,
}

impl GameEvent {
    pub const START_RAINING: u8 = 1;
    pub const STOP_RAINING: u8 = 2;
    pub const CHANGE_GAME_MODE: u8 = 3;
    pub const RAIN_LEVEL_CHANGE: u8 = 7;
    pub const THUNDER_LEVEL_CHANGE: u8 = 8;
    pub const LEVEL_CHUNKS_LOAD_START: u8 = 13;
}

impl Clientbound for GameEvent {
    const ID: i32 = GAME_EVENT;
    fn write(&self, w: &mut Writer) {
        w.write_u8(self.reason);
        w.write_f32(self.value);
    }
}

/// Set Ticking State (`set_ticking_state`, 0x7f).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SetTickingState {
    pub tick_rate: f32,
    pub frozen: bool,
}

impl Clientbound for SetTickingState {
    const ID: i32 = TICKING_STATE;
    fn write(&self, w: &mut Writer) {
        w.write_f32(self.tick_rate);
        w.write_bool(self.frozen);
    }
}

/// Step Tick (`step_tick`, 0x80).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepTick {
    pub steps: i32,
}

impl Clientbound for StepTick {
    const ID: i32 = TICKING_STEP;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.steps);
    }
}

/// Server Data (`server_data`, 0x56).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerData {
    /// Anonymous-NBT text component with the MOTD.
    pub motd: Vec<u8>,
    pub icon: Option<Vec<u8>>,
}

impl Clientbound for ServerData {
    const ID: i32 = SERVER_DATA;
    fn write(&self, w: &mut Writer) {
        w.write_fixed(&self.motd);
        w.write_option(self.icon.as_ref(), |w, bytes| w.write_byte_array(bytes));
    }
}

/// Initialize World Border (`initialize_border`, 0x2b).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InitializeWorldBorder {
    pub x: f64,
    pub z: f64,
    pub old_diameter: f64,
    pub new_diameter: f64,
    pub speed: i32,
    pub portal_teleport_boundary: i32,
    pub warning_blocks: i32,
    pub warning_time: i32,
}

impl Clientbound for InitializeWorldBorder {
    const ID: i32 = INITIALIZE_WORLD_BORDER;
    fn write(&self, w: &mut Writer) {
        w.write_f64(self.x);
        w.write_f64(self.z);
        w.write_f64(self.old_diameter);
        w.write_f64(self.new_diameter);
        w.write_varint(self.speed);
        w.write_varint(self.portal_teleport_boundary);
        w.write_varint(self.warning_blocks);
        w.write_varint(self.warning_time);
    }
}

/// One entry of the world clock updates carried by `set_time`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClockUpdate {
    pub id: i32,
    pub total_ticks: i64,
    pub partial_tick: f32,
    pub rate: f32,
}

/// Update Time (`set_time`, 0x71).
#[derive(Debug, Clone, PartialEq)]
pub struct UpdateTime {
    pub game_time: i64,
    pub clock_updates: Vec<ClockUpdate>,
}

impl Clientbound for UpdateTime {
    const ID: i32 = SET_TIME;
    fn write(&self, w: &mut Writer) {
        w.write_i64(self.game_time);
        w.write_varint(self.clock_updates.len() as i32);
        for c in &self.clock_updates {
            w.write_varint(c.id);
            w.write_varlong(c.total_ticks);
            w.write_f32(c.partial_tick);
            w.write_f32(c.rate);
        }
    }
}

/// Set Chunk Cache Center (`update_view_position`, 0x5e).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetCenterChunk {
    pub chunk_x: i32,
    pub chunk_z: i32,
}

impl Clientbound for SetCenterChunk {
    const ID: i32 = SET_CHUNK_CACHE_CENTER;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.chunk_x);
        w.write_varint(self.chunk_z);
    }
}

/// Set Chunk Cache Radius (`update_view_distance`, 0x5f).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetViewDistance {
    pub view_distance: i32,
}

impl Clientbound for SetViewDistance {
    const ID: i32 = SET_CHUNK_CACHE_RADIUS;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.view_distance);
    }
}

/// Forget Level Chunk (`unload_chunk`, 0x25). Note the wire order: z, then x.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForgetLevelChunk {
    pub chunk_x: i32,
    pub chunk_z: i32,
}

impl Clientbound for ForgetLevelChunk {
    const ID: i32 = FORGET_LEVEL_CHUNK;
    fn write(&self, w: &mut Writer) {
        w.write_i32(self.chunk_z);
        w.write_i32(self.chunk_x);
    }
}

/// A block entity attached to a chunk section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockEntityInfo {
    pub local_x: u8,
    pub local_z: u8,
    pub y: i16,
    pub block_entity_type: i32,
    /// Anonymous NBT compound.
    pub nbt: Option<Vec<u8>>,
}

impl BlockEntityInfo {
    fn write(&self, w: &mut Writer) {
        w.write_u8((self.local_x & 0x0f) << 4 | (self.local_z & 0x0f));
        w.write_i16(self.y);
        w.write_varint(self.block_entity_type);
        // `anonOptionalNbt`: a single TAG_End byte for absent NBT, otherwise the raw
        // root tag bytes directly (no boolean presence prefix).
        match &self.nbt {
            Some(bytes) => w.write_fixed(bytes),
            None => w.write_u8(0),
        }
    }
}

fn write_long_array(w: &mut Writer, longs: &[i64]) {
    w.write_varint(longs.len() as i32);
    for v in longs {
        w.write_i64(*v);
    }
}

fn write_light_arrays(w: &mut Writer, arrays: &[Vec<u8>]) {
    w.write_varint(arrays.len() as i32);
    for arr in arrays {
        w.write_byte_array(arr);
    }
}

/// Chunk Data and Update Light (`level_chunk_with_light`, 0x2d).
#[derive(Debug, Clone, PartialEq)]
pub struct MapChunk {
    pub x: i32,
    pub z: i32,
    /// Heightmap entries: `(heightmap type, 9-bit-per-column packed longs)`.
    pub heightmaps: Vec<(i32, Vec<i64>)>,
    /// 26.1 chunk section stream (blocks + biomes paletted containers).
    pub chunk_data: Vec<u8>,
    pub block_entities: Vec<BlockEntityInfo>,
    pub sky_light_mask: Vec<i64>,
    pub block_light_mask: Vec<i64>,
    pub empty_sky_light_mask: Vec<i64>,
    pub empty_block_light_mask: Vec<i64>,
    pub sky_light: Vec<Vec<u8>>,
    pub block_light: Vec<Vec<u8>>,
}

impl Clientbound for MapChunk {
    const ID: i32 = MAP_CHUNK;
    fn write(&self, w: &mut Writer) {
        w.write_i32(self.x);
        w.write_i32(self.z);
        w.write_varint(self.heightmaps.len() as i32);
        for (kind, data) in &self.heightmaps {
            w.write_varint(*kind);
            write_long_array(w, data);
        }
        w.write_byte_array(&self.chunk_data);
        w.write_varint(self.block_entities.len() as i32);
        for be in &self.block_entities {
            be.write(w);
        }
        write_long_array(w, &self.sky_light_mask);
        write_long_array(w, &self.block_light_mask);
        write_long_array(w, &self.empty_sky_light_mask);
        write_long_array(w, &self.empty_block_light_mask);
        write_light_arrays(w, &self.sky_light);
        write_light_arrays(w, &self.block_light);
    }
}

/// Update Light (`light_update`, 0x30).
#[derive(Debug, Clone, PartialEq)]
pub struct UpdateLight {
    pub chunk_x: i32,
    pub chunk_z: i32,
    pub sky_light_mask: Vec<i64>,
    pub block_light_mask: Vec<i64>,
    pub empty_sky_light_mask: Vec<i64>,
    pub empty_block_light_mask: Vec<i64>,
    pub sky_light: Vec<Vec<u8>>,
    pub block_light: Vec<Vec<u8>>,
}

impl Clientbound for UpdateLight {
    const ID: i32 = UPDATE_LIGHT;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.chunk_x);
        w.write_varint(self.chunk_z);
        write_long_array(w, &self.sky_light_mask);
        write_long_array(w, &self.block_light_mask);
        write_long_array(w, &self.empty_sky_light_mask);
        write_long_array(w, &self.empty_block_light_mask);
        write_light_arrays(w, &self.sky_light);
        write_light_arrays(w, &self.block_light);
    }
}

/// Chunk Batch Start (`chunk_batch_start`, 0x0c).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkBatchStart;

impl Clientbound for ChunkBatchStart {
    const ID: i32 = CHUNK_BATCH_START;
    fn write(&self, _w: &mut Writer) {}
}

/// Chunk Batch Finished (`chunk_batch_finished`, 0x0b).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkBatchFinished {
    pub batch_size: i32,
}

impl Clientbound for ChunkBatchFinished {
    const ID: i32 = CHUNK_BATCH_FINISHED;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.batch_size);
    }
}

/// Acknowledge Player Digging (`block_changed_ack`, 0x04).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcknowledgePlayerDigging {
    pub sequence_id: i32,
}

impl Clientbound for AcknowledgePlayerDigging {
    const ID: i32 = ACKNOWLEDGE_PLAYER_DIGGING;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.sequence_id);
    }
}

/// Block Update (`block_update`, 0x08).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockUpdate {
    pub location: BlockPos,
    pub state: i32,
}

impl Clientbound for BlockUpdate {
    const ID: i32 = BLOCK_UPDATE;
    fn write(&self, w: &mut Writer) {
        w.write_pos(self.location);
        w.write_varint(self.state);
    }
}

/// Block Destruction (`block_destruction`, 0x05).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockDestruction {
    pub entity_id: i32,
    pub location: BlockPos,
    pub stage: i8,
}

impl Clientbound for BlockDestruction {
    const ID: i32 = BLOCK_DESTRUCTION;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.entity_id);
        w.write_pos(self.location);
        w.write_i8(self.stage);
    }
}

/// Block Entity Data (`block_entity_data`, 0x06).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockEntityData {
    pub location: BlockPos,
    pub action: i32,
    pub nbt: Option<Vec<u8>>,
}

impl Clientbound for BlockEntityData {
    const ID: i32 = BLOCK_ENTITY_DATA;
    fn write(&self, w: &mut Writer) {
        w.write_pos(self.location);
        w.write_varint(self.action);
        // `anonOptionalNbt`: TAG_End byte for absent NBT, raw root tag bytes otherwise.
        match &self.nbt {
            Some(bytes) => w.write_fixed(bytes),
            None => w.write_u8(0),
        }
    }
}

/// Level Event (`level_event`, 0x2e).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LevelEvent {
    pub event: i32,
    pub location: BlockPos,
    pub data: i32,
    pub global: bool,
}

impl Clientbound for LevelEvent {
    const ID: i32 = WORLD_EVENT;
    fn write(&self, w: &mut Writer) {
        w.write_i32(self.event);
        w.write_pos(self.location);
        w.write_i32(self.data);
        w.write_bool(self.global);
    }
}

/// Play Sound (`sound`, 0x75).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SoundEffect {
    pub sound_id: i32,
    pub category: i32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub volume: f32,
    pub pitch: f32,
    pub seed: i64,
}

impl Clientbound for SoundEffect {
    const ID: i32 = SOUND_EFFECT;
    fn write(&self, w: &mut Writer) {
        // Holder reference: registry id + 1.
        w.write_varint(self.sound_id + 1);
        w.write_varint(self.category);
        w.write_i32((self.x * 8.0).round() as i32);
        w.write_i32((self.y * 8.0).round() as i32);
        w.write_i32((self.z * 8.0).round() as i32);
        w.write_f32(self.volume);
        w.write_f32(self.pitch);
        w.write_i64(self.seed);
    }
}

/// Entity Animation (`animate`, 0x02).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityAnimation {
    pub entity_id: i32,
    pub animation: u8,
}

impl EntityAnimation {
    pub const SWING_MAIN_HAND: u8 = 0;
}

impl Clientbound for EntityAnimation {
    const ID: i32 = ANIMATE;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.entity_id);
        w.write_u8(self.animation);
    }
}

/// Spawn Entity (`add_entity`, 0x01). Velocity is sent as the zero vector.
#[derive(Debug, Clone, PartialEq)]
pub struct AddEntity {
    pub entity_id: i32,
    pub uuid: Uuid,
    pub entity_type: i32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub pitch: i8,
    pub yaw: i8,
    pub head_pitch: i8,
    pub data: i32,
}

impl Clientbound for AddEntity {
    const ID: i32 = ADD_ENTITY;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.entity_id);
        w.write_uuid(&self.uuid);
        w.write_varint(self.entity_type);
        w.write_f64(self.x);
        w.write_f64(self.y);
        w.write_f64(self.z);
        w.write_u8(0); // zero LpVec3 velocity
        w.write_i8(self.pitch);
        w.write_i8(self.yaw);
        w.write_i8(self.head_pitch);
        w.write_varint(self.data);
    }
}

/// Teleport Entity (`teleport_entity`, 0x7d).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntityTeleport {
    pub entity_id: i32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub dx: f64,
    pub dy: f64,
    pub dz: f64,
    pub yaw: f32,
    pub pitch: f32,
    pub flags: u32,
    pub on_ground: bool,
}

impl Clientbound for EntityTeleport {
    const ID: i32 = ENTITY_TELEPORT;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.entity_id);
        w.write_f64(self.x);
        w.write_f64(self.y);
        w.write_f64(self.z);
        w.write_f64(self.dx);
        w.write_f64(self.dy);
        w.write_f64(self.dz);
        w.write_f32(self.yaw);
        w.write_f32(self.pitch);
        w.write_i32(self.flags as i32);
        w.write_bool(self.on_ground);
    }
}

/// Move Entity (`move_entity_pos`, 0x35). Deltas are 1/4096 blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoveEntity {
    pub entity_id: i32,
    pub dx: i16,
    pub dy: i16,
    pub dz: i16,
    pub on_ground: bool,
}

impl Clientbound for MoveEntity {
    const ID: i32 = MOVE_ENTITY_POS;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.entity_id);
        w.write_i16(self.dx);
        w.write_i16(self.dy);
        w.write_i16(self.dz);
        w.write_bool(self.on_ground);
    }
}

/// Move Entity (`move_entity_pos_rot`, 0x36).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoveEntityLook {
    pub entity_id: i32,
    pub dx: i16,
    pub dy: i16,
    pub dz: i16,
    pub yaw: i8,
    pub pitch: i8,
    pub on_ground: bool,
}

impl Clientbound for MoveEntityLook {
    const ID: i32 = MOVE_ENTITY_POS_ROT;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.entity_id);
        w.write_i16(self.dx);
        w.write_i16(self.dy);
        w.write_i16(self.dz);
        w.write_i8(self.yaw);
        w.write_i8(self.pitch);
        w.write_bool(self.on_ground);
    }
}

/// Rotate Entity (`move_entity_rot`, 0x38).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityLook {
    pub entity_id: i32,
    pub yaw: i8,
    pub pitch: i8,
    pub on_ground: bool,
}

impl Clientbound for EntityLook {
    const ID: i32 = MOVE_ENTITY_ROT;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.entity_id);
        w.write_i8(self.yaw);
        w.write_i8(self.pitch);
        w.write_bool(self.on_ground);
    }
}

/// Rotate Head (`rotate_head`, 0x53).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RotateHead {
    pub entity_id: i32,
    pub head_yaw: i8,
}

impl Clientbound for RotateHead {
    const ID: i32 = ROTATE_HEAD;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.entity_id);
        w.write_i8(self.head_yaw);
    }
}

/// Remove Entities (`remove_entities`, 0x4d).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveEntities {
    pub entity_ids: Vec<i32>,
}

impl Clientbound for RemoveEntities {
    const ID: i32 = REMOVE_ENTITIES;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.entity_ids.len() as i32);
        for id in &self.entity_ids {
            w.write_varint(*id);
        }
    }
}

/// Take Item Entity (`collect`, 0x7c): an item entity was picked up by an entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CollectItem {
    pub collected_entity_id: i32,
    pub collector_entity_id: i32,
    pub pickup_item_count: i32,
}

impl Clientbound for CollectItem {
    const ID: i32 = COLLECT_ITEM;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.collected_entity_id);
        w.write_varint(self.collector_entity_id);
        w.write_varint(self.pickup_item_count);
    }
}

/// Set Entity Data (`entity_metadata`, 0x63). `entries` is the pre-encoded metadata
/// sequence terminated by `0xff`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityMetadata {
    pub entity_id: i32,
    pub entries: Vec<u8>,
}

impl EntityMetadata {
    /// Metadata builder: index 9, type float (3) = health.
    pub fn health(entity_id: i32, health: f32) -> Self {
        let mut entries = Vec::with_capacity(10);
        entries.push(9);
        entries.push(3);
        entries.extend_from_slice(&health.to_be_bytes());
        entries.push(0xff);
        EntityMetadata { entity_id, entries }
    }

    /// Metadata builder: skin parts at index 16 (byte).
    pub fn skin_parts(entity_id: i32, parts: u8) -> Self {
        let mut entries = Vec::with_capacity(10);
        entries.push(16);
        entries.push(0);
        entries.push(parts);
        entries.push(0xff);
        EntityMetadata { entity_id, entries }
    }

    /// Metadata builder: index 8, item stack (type 7) for dropped item entities.
    pub fn item_stack(entity_id: i32, stack: &ItemStack) -> Self {
        let mut entries = Vec::new();
        entries.push(8);
        entries.push(7);
        let mut w = Writer::new();
        stack.write(&mut w);
        entries.extend_from_slice(&w.into_bytes());
        entries.push(0xff);
        EntityMetadata { entity_id, entries }
    }

    /// Metadata builder: index 8, arrow flags byte (`0x01` = critical particle).
    pub fn arrow_flags(entity_id: i32, flags: u8) -> Self {
        EntityMetadata {
            entity_id,
            entries: vec![8, 0, flags, 0xff],
        }
    }

    /// Metadata builder for paintings: index 8 painting variant (type 34, registry id).
    pub fn painting(entity_id: i32, variant: i32) -> Self {
        let mut entries = Vec::new();
        entries.push(8);
        entries.push(34);
        let mut w = Writer::new();
        w.write_varint(variant);
        entries.extend_from_slice(&w.into_bytes());
        entries.push(0xff);
        EntityMetadata { entity_id, entries }
    }

    /// Metadata builder for item frames: index 8 item stack (type 7), index 9 rotation (int).
    pub fn item_frame(entity_id: i32, stack: &ItemStack, rotation: i32) -> Self {
        let mut entries = Vec::new();
        entries.push(8);
        entries.push(7);
        let mut w = Writer::new();
        stack.write(&mut w);
        entries.extend_from_slice(&w.into_bytes());
        entries.push(9);
        entries.push(1);
        let mut r = Writer::new();
        r.write_varint(rotation);
        entries.extend_from_slice(&r.into_bytes());
        entries.push(0xff);
        EntityMetadata { entity_id, entries }
    }
}

/// Writes a quantised LP vector (`lpVec3`) in blocks per tick.
fn write_lp_vec3(w: &mut Writer, v: [f64; 3]) {
    const MAX_Q: f64 = 32766.0;
    let clean = |x: f64| {
        if x.is_nan() {
            0.0
        } else {
            x.clamp(-1.0e9, 1.0e9)
        }
    };
    let x = clean(v[0]);
    let y = clean(v[1]);
    let z = clean(v[2]);
    let len = x.abs().max(y.abs()).max(z.abs());
    if len < 3.051_944_088_384_301e-5 {
        w.write_u8(0);
        return;
    }
    let scale = len.ceil() as u64;
    let partial = scale & 3 != scale;
    let markers = if partial { scale & 3 | 4 } else { scale };
    let pack = |c: f64| ((c / scale as f64 * 0.5 + 0.5) * MAX_Q).round() as u64;
    let packed = markers | pack(x) << 3 | pack(y) << 18 | pack(z) << 33;
    let lowest = packed as u8;
    w.write_u8(lowest);
    w.write_u8((packed >> 8) as u8);
    w.write_u32((packed >> 16) as u32);
    if lowest & 4 != 0 {
        w.write_varint((scale >> 2) as i32);
    }
}

/// Set Entity Velocity (`entity_velocity`, 0x65). Velocity is in blocks per tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntityVelocity {
    pub entity_id: i32,
    pub velocity: (f64, f64, f64),
}

impl Clientbound for EntityVelocity {
    const ID: i32 = ENTITY_VELOCITY;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.entity_id);
        write_lp_vec3(w, [self.velocity.0, self.velocity.1, self.velocity.2]);
    }
}

/// Set Equipment (`entity_equipment`, 0x66): items held or worn by an entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityEquipment {
    pub entity_id: i32,
    /// `(equipment slot id, item)`: 0 = main hand, 1 = off hand, 2 = feet, 3 = legs,
    /// 4 = chest, 5 = head.
    pub equipments: Vec<(i8, ItemStack)>,
}

impl Clientbound for EntityEquipment {
    const ID: i32 = ENTITY_EQUIPMENT;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.entity_id);
        // topBitSetTerminatedArray: every slot byte except the last has bit 0x80 set.
        for (index, (slot, item)) in self.equipments.iter().enumerate() {
            let last = index + 1 == self.equipments.len();
            let byte = if last {
                *slot as u8
            } else {
                *slot as u8 | 0x80
            };
            w.write_u8(byte);
            item.write(w);
        }
    }
}

/// Open Sign Editor (`open_sign_entity`, 0x3c): asks the client to open the sign editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenSignEditor {
    pub location: BlockPos,
    pub is_front: bool,
}

impl Clientbound for OpenSignEditor {
    const ID: i32 = OPEN_SIGN_EDITOR;
    fn write(&self, w: &mut Writer) {
        w.write_pos(self.location);
        w.write_bool(self.is_front);
    }
}

impl Clientbound for EntityMetadata {
    const ID: i32 = ENTITY_METADATA;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.entity_id);
        w.write_fixed(&self.entries);
    }
}

/// Update Attributes (`update_attributes`, 0x83).
#[derive(Debug, Clone, PartialEq)]
pub struct UpdateAttributes {
    pub entity_id: i32,
    /// `(attribute registry id, value)` pairs without modifiers.
    pub properties: Vec<(i32, f64)>,
}

impl Clientbound for UpdateAttributes {
    const ID: i32 = ENTITY_UPDATE_ATTRIBUTES;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.entity_id);
        w.write_varint(self.properties.len() as i32);
        for (key, value) in &self.properties {
            w.write_varint(*key);
            w.write_f64(*value);
            w.write_varint(0); // modifiers
        }
    }
}

/// Set Health (`set_health`, 0x68).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UpdateHealth {
    pub health: f32,
    pub food: i32,
    pub food_saturation: f32,
}

impl Clientbound for UpdateHealth {
    const ID: i32 = UPDATE_HEALTH;
    fn write(&self, w: &mut Writer) {
        w.write_f32(self.health);
        w.write_varint(self.food);
        w.write_f32(self.food_saturation);
    }
}

/// Set Experience (`set_experience`, 0x67).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SetExperience {
    pub bar: f32,
    pub level: i32,
    pub total: i32,
}

impl Clientbound for SetExperience {
    const ID: i32 = EXPERIENCE;
    fn write(&self, w: &mut Writer) {
        w.write_f32(self.bar);
        w.write_varint(self.level);
        w.write_varint(self.total);
    }
}

/// Open Screen content (`container_set_content`, 0x12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerSetContent {
    pub window_id: i32,
    pub state_id: i32,
    pub items: Vec<ItemStack>,
    pub carried: ItemStack,
}

impl Clientbound for ContainerSetContent {
    const ID: i32 = CONTAINER_SET_CONTENT;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.window_id);
        w.write_varint(self.state_id);
        w.write_varint(self.items.len() as i32);
        for item in &self.items {
            item.write(w);
        }
        self.carried.write(w);
    }
}

/// Set Container Slot (`container_set_slot`, 0x14).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerSetSlot {
    pub window_id: i32,
    pub state_id: i32,
    pub slot: i16,
    pub item: ItemStack,
}

/// Set Container Property (`craft_progress_bar`, 0x13): furnace progress or anvil cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContainerSetData {
    pub window_id: i32,
    pub property: i32,
    pub value: i32,
}

impl Clientbound for ContainerSetData {
    const ID: i32 = CRAFT_PROGRESS_BAR;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.window_id);
        w.write_i16(self.property as i16);
        w.write_i16(self.value as i16);
    }
}

/// Update Mob Effect (`entity_effect`, 0x84).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdateMobEffect {
    pub entity_id: i32,
    pub effect_id: i32,
    pub amplifier: i32,
    pub duration: i32,
    pub flags: u8,
}

impl Clientbound for UpdateMobEffect {
    const ID: i32 = ENTITY_EFFECT;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.entity_id);
        w.write_varint(self.effect_id);
        w.write_varint(self.amplifier);
        w.write_varint(self.duration);
        w.write_u8(self.flags);
    }
}

/// Remove Mob Effect (`remove_entity_effect`, 0x4e).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoveMobEffect {
    pub entity_id: i32,
    pub effect_id: i32,
}

impl Clientbound for RemoveMobEffect {
    const ID: i32 = REMOVE_MOB_EFFECT;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.entity_id);
        w.write_varint(self.effect_id);
    }
}

impl Clientbound for ContainerSetSlot {
    const ID: i32 = CONTAINER_SET_SLOT;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.window_id);
        w.write_varint(self.state_id);
        w.write_i16(self.slot);
        self.item.write(w);
    }
}

/// Close Container (`container_close`, 0x11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloseContainer {
    pub window_id: i32,
}

impl Clientbound for CloseContainer {
    const ID: i32 = CLOSE_CONTAINER;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.window_id);
    }
}

/// Open Screen (`open_screen`, 0x3b).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenScreen {
    pub window_id: i32,
    /// Menu type id (`crafter`/`generic_9x3`/...).
    pub inventory_type: i32,
    /// Anonymous-NBT text component title.
    pub title: Vec<u8>,
}

impl Clientbound for OpenScreen {
    const ID: i32 = OPEN_SCREEN;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.window_id);
        w.write_varint(self.inventory_type);
        w.write_fixed(&self.title);
    }
}

/// Set Cursor Item (`set_cursor_item`, 0x60).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetCursorItem {
    pub item: ItemStack,
}

impl Clientbound for SetCursorItem {
    const ID: i32 = SET_CURSOR_ITEM;
    fn write(&self, w: &mut Writer) {
        self.item.write(w);
    }
}

/// Player Combat Kill / death screen (`player_combat_kill`, 0x44).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerCombatKill {
    pub player_id: i32,
    /// Anonymous-NBT text component shown on the death screen.
    pub message: Vec<u8>,
}

impl Clientbound for PlayerCombatKill {
    const ID: i32 = PLAYER_COMBAT_KILL;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.player_id);
        w.write_fixed(&self.message);
    }
}

/// Set Player Inventory (`set_player_inventory`, 0x6c).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetPlayerInventory {
    pub slot: i32,
    pub item: ItemStack,
}

impl Clientbound for SetPlayerInventory {
    const ID: i32 = SET_PLAYER_INVENTORY;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.slot);
        self.item.write(w);
    }
}

/// Player Info Remove (`player_info_remove`, 0x45).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerInfoRemove {
    pub players: Vec<Uuid>,
}

impl Clientbound for PlayerInfoRemove {
    const ID: i32 = PLAYER_INFO_REMOVE;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.players.len() as i32);
        for uuid in &self.players {
            w.write_uuid(uuid);
        }
    }
}

pub const INFO_ADD_PLAYER: u8 = 0x01;
pub const INFO_INITIALIZE_CHAT: u8 = 0x02;
pub const INFO_UPDATE_GAME_MODE: u8 = 0x04;
pub const INFO_UPDATE_LISTED: u8 = 0x08;
pub const INFO_UPDATE_LATENCY: u8 = 0x10;
pub const INFO_UPDATE_DISPLAY_NAME: u8 = 0x20;
pub const INFO_UPDATE_LIST_ORDER: u8 = 0x40;
pub const INFO_UPDATE_HAT: u8 = 0x80;

/// One entry of `player_info_update`. Fields are written when their action bit is set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerInfoEntry {
    pub uuid: Uuid,
    pub name: String,
    pub properties: Vec<(String, String, Option<String>)>,
    pub game_mode: i32,
    pub listed: bool,
    pub latency: i32,
    pub display_name: Option<Vec<u8>>,
    pub list_order: i32,
    pub show_hat: bool,
}

/// Player Info Update (`player_info_update`, 0x46).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerInfoUpdate {
    pub action: u8,
    pub entries: Vec<PlayerInfoEntry>,
}

impl PlayerInfoUpdate {
    /// Adds full entries for the given players (all action bits set).
    pub fn add_all(entries: Vec<PlayerInfoEntry>) -> Self {
        PlayerInfoUpdate {
            action: 0xff,
            entries,
        }
    }

    /// Updates only the game mode of the listed players.
    pub fn update_game_mode(uuid: Uuid, game_mode: i32) -> Self {
        PlayerInfoUpdate {
            action: INFO_UPDATE_GAME_MODE,
            entries: vec![PlayerInfoEntry {
                uuid,
                name: String::new(),
                properties: Vec::new(),
                game_mode,
                listed: false,
                latency: 0,
                display_name: None,
                list_order: 0,
                show_hat: false,
            }],
        }
    }
}

impl Clientbound for PlayerInfoUpdate {
    const ID: i32 = PLAYER_INFO_UPDATE;
    fn write(&self, w: &mut Writer) {
        w.write_u8(self.action);
        w.write_varint(self.entries.len() as i32);
        for e in &self.entries {
            w.write_uuid(&e.uuid);
            if self.action & INFO_ADD_PLAYER != 0 {
                w.write_string(&e.name);
                w.write_varint(e.properties.len() as i32);
                for (name, value, signature) in &e.properties {
                    w.write_string(name);
                    w.write_string(value);
                    w.write_option(signature.as_ref(), |w, s| w.write_string(s));
                }
            }
            if self.action & INFO_INITIALIZE_CHAT != 0 {
                w.write_bool(false);
            }
            if self.action & INFO_UPDATE_GAME_MODE != 0 {
                w.write_varint(e.game_mode);
            }
            if self.action & INFO_UPDATE_LISTED != 0 {
                w.write_varint(i32::from(e.listed));
            }
            if self.action & INFO_UPDATE_LATENCY != 0 {
                w.write_varint(e.latency);
            }
            if self.action & INFO_UPDATE_DISPLAY_NAME != 0 {
                w.write_option(e.display_name.as_ref(), |w, nbt| w.write_fixed(nbt));
            }
            if self.action & INFO_UPDATE_LIST_ORDER != 0 {
                w.write_varint(e.list_order);
            }
            if self.action & INFO_UPDATE_HAT != 0 {
                w.write_bool(e.show_hat);
            }
        }
    }
}

/// A previous message entry in `player_chat`: id and optional inline signature (present
/// when `id == 0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviousMessage {
    pub id: i32,
    pub signature: [u8; 256],
}

/// Player Chat Message (`player_chat`, 0x41).
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerChat {
    pub global_index: i32,
    pub sender: Uuid,
    pub index: i32,
    pub signature: Option<[u8; 256]>,
    pub plain_message: String,
    pub timestamp: i64,
    pub salt: i64,
    pub previous_messages: Vec<PreviousMessage>,
    pub unsigned_chat_content: Option<Vec<u8>>,
    pub filter_type: i32,
    /// Chat type registry id; encoded on the wire as `id + 1`.
    pub chat_type: i32,
    /// Anonymous-NBT text component shown as the sender name.
    pub network_name: Vec<u8>,
    pub network_target_name: Option<Vec<u8>>,
}

impl Clientbound for PlayerChat {
    const ID: i32 = PLAYER_CHAT;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.global_index);
        w.write_uuid(&self.sender);
        w.write_varint(self.index);
        w.write_option(self.signature.as_ref(), |w, sig| w.write_fixed(sig));
        w.write_string(&self.plain_message);
        w.write_i64(self.timestamp);
        w.write_i64(self.salt);
        w.write_varint(self.previous_messages.len() as i32);
        for prev in &self.previous_messages {
            if prev.id == 0 {
                w.write_varint(0);
                w.write_fixed(&prev.signature);
            } else {
                w.write_varint(prev.id);
            }
        }
        w.write_option(self.unsigned_chat_content.as_ref(), |w, nbt| w.write_fixed(nbt));
        w.write_varint(self.filter_type);
        w.write_varint(self.chat_type + 1);
        w.write_fixed(&self.network_name);
        w.write_option(self.network_target_name.as_ref(), |w, nbt| w.write_fixed(nbt));
    }
}

/// System Chat Message (`system_chat`, 0x79).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemChat {
    /// Anonymous-NBT text component.
    pub content: Vec<u8>,
    pub action_bar: bool,
}

impl Clientbound for SystemChat {
    const ID: i32 = SYSTEM_CHAT;
    fn write(&self, w: &mut Writer) {
        w.write_fixed(&self.content);
        w.write_bool(self.action_bar);
    }
}

/// Disguised Chat Message (`disguised_chat`, 0x21).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisguisedChat {
    pub message: Vec<u8>,
    /// Chat type registry id; encoded as `id + 1`.
    pub chat_type: i32,
    pub name: Vec<u8>,
    pub target: Option<Vec<u8>>,
}

impl Clientbound for DisguisedChat {
    const ID: i32 = PROFILELESS_CHAT;
    fn write(&self, w: &mut Writer) {
        w.write_fixed(&self.message);
        w.write_varint(self.chat_type + 1);
        w.write_fixed(&self.name);
        w.write_option(self.target.as_ref(), |w, t| w.write_fixed(t));
    }
}

/// Set Action Bar Text (`set_action_bar_text`, 0x57).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionBar {
    pub text: Vec<u8>,
}

impl Clientbound for ActionBar {
    const ID: i32 = SET_ACTION_BAR_TEXT;
    fn write(&self, w: &mut Writer) {
        w.write_fixed(&self.text);
    }
}

/// Tab List header/footer (`tab_list`, 0x7a).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabList {
    pub header: Vec<u8>,
    pub footer: Vec<u8>,
}

impl Clientbound for TabList {
    const ID: i32 = PLAYERLIST_HEADER;
    fn write(&self, w: &mut Writer) {
        w.write_fixed(&self.header);
        w.write_fixed(&self.footer);
    }
}

/// Clientbound Ping (`ping`, 0x3d).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ping {
    pub id: i32,
}

impl Clientbound for Ping {
    const ID: i32 = PING;
    fn write(&self, w: &mut Writer) {
        w.write_i32(self.id);
    }
}

/// Keep Alive (`keep_alive`, 0x2c).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeepAlive {
    pub id: i64,
}

impl Clientbound for KeepAlive {
    const ID: i32 = KEEP_ALIVE;
    fn write(&self, w: &mut Writer) {
        w.write_i64(self.id);
    }
}

/// Ping Response (`ping_response`, 0x3e).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PingResponse {
    pub id: i64,
}

impl Clientbound for PingResponse {
    const ID: i32 = PONG_RESPONSE;
    fn write(&self, w: &mut Writer) {
        w.write_i64(self.id);
    }
}

/// Disconnect (`kick_disconnect`, 0x20).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KickDisconnect {
    /// Anonymous-NBT text component.
    pub reason: Vec<u8>,
}

impl Clientbound for KickDisconnect {
    const ID: i32 = KICK_DISCONNECT;
    fn write(&self, w: &mut Writer) {
        w.write_fixed(&self.reason);
    }
}

/// Start Configuration (`start_configuration`, 0x76).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartConfiguration;

impl Clientbound for StartConfiguration {
    const ID: i32 = START_CONFIGURATION;
    fn write(&self, _w: &mut Writer) {}
}

/// Set Simulation Distance (`set_simulation_distance`, 0x6f).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetSimulationDistance {
    pub distance: i32,
}

impl Clientbound for SetSimulationDistance {
    const ID: i32 = SET_SIMULATION_DISTANCE;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.distance);
    }
}

/// Hurt Animation (`hurt_animation`, 0x2a).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HurtAnimation {
    pub entity_id: i32,
    pub yaw: f32,
}

impl Clientbound for HurtAnimation {
    const ID: i32 = HURT_ANIMATION;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.entity_id);
        w.write_f32(self.yaw);
    }
}

/// Set Passengers (`set_passengers`, 0x6b): the entity ids riding the given entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetPassengers {
    pub entity_id: i32,
    pub passengers: Vec<i32>,
}

impl Clientbound for SetPassengers {
    const ID: i32 = SET_PASSENGERS;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.entity_id);
        w.write_varint(self.passengers.len() as i32);
        for passenger in &self.passengers {
            w.write_varint(*passenger);
        }
    }
}

/// Move Vehicle (`vehicle_move`, 0x39): server correction of a ridden vehicle's transform.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VehicleMove {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
}

impl Clientbound for VehicleMove {
    const ID: i32 = VEHICLE_MOVE;
    fn write(&self, w: &mut Writer) {
        w.write_f64(self.x);
        w.write_f64(self.y);
        w.write_f64(self.z);
        w.write_f32(self.yaw);
        w.write_f32(self.pitch);
    }
}

/// One item requirement of a villager trade (no component predicates).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TradeOfferInput {
    pub item_id: i32,
    pub count: i32,
}

impl TradeOfferInput {
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.item_id);
        w.write_varint(self.count);
        w.write_varint(0); // ExactComponentMatcher: no component predicates
    }
}

/// A single merchant offer in a [`TradeList`].
#[derive(Debug, Clone, PartialEq)]
pub struct TradeOffer {
    pub input1: TradeOfferInput,
    pub output: ItemStack,
    pub input2: Option<TradeOfferInput>,
    pub disabled: bool,
    pub uses: i32,
    pub max_uses: i32,
    pub xp: i32,
    pub special_price: i32,
    pub price_multiplier: f32,
    pub demand: i32,
}

/// Trade List (`trade_list`, 0x34): the offers shown in a merchant window.
#[derive(Debug, Clone, PartialEq)]
pub struct TradeList {
    pub window_id: i32,
    pub trades: Vec<TradeOffer>,
    pub villager_level: i32,
    pub experience: i32,
    pub is_regular_villager: bool,
    pub can_restock: bool,
}

impl Clientbound for TradeList {
    const ID: i32 = TRADE_LIST;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.window_id);
        w.write_varint(self.trades.len() as i32);
        for trade in &self.trades {
            trade.input1.write(w);
            trade.output.write(w);
            match &trade.input2 {
                Some(input2) => {
                    w.write_bool(true);
                    input2.write(w);
                }
                None => w.write_bool(false),
            }
            w.write_bool(trade.disabled);
            w.write_i32(trade.uses);
            w.write_i32(trade.max_uses);
            w.write_i32(trade.xp);
            w.write_i32(trade.special_price);
            w.write_f32(trade.price_multiplier);
            w.write_i32(trade.demand);
        }
        w.write_varint(self.villager_level);
        w.write_varint(self.experience);
        w.write_bool(self.is_regular_villager);
        w.write_bool(self.can_restock);
    }
}

/// Raw pre-encoded body packet (declare recipes, tags, advancements).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawBody<const ID: i32> {
    pub body: Vec<u8>,
}

impl<const ID: i32> Clientbound for RawBody<ID> {
    const ID: i32 = ID;
    fn write(&self, w: &mut Writer) {
        w.write_fixed(&self.body);
    }
}

/// Brigadier command tree node kinds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandNodeKind {
    Root,
    Literal(String),
    /// `(name, parser id, optional parser properties, suggestion type)`.
    Argument {
        name: String,
        parser: i32,
        /// Pre-encoded parser property bytes (already including the brigadier:string
        /// behaviour varint for parser 5).
        properties: Vec<u8>,
        suggestion: Option<String>,
    },
}

/// One Brigadier node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandNode {
    pub kind: CommandNodeKind,
    pub children: Vec<i32>,
    pub redirect: Option<i32>,
    /// Whether the node itself executes a command (`has_command` flag, bit 0x04).
    pub executable: bool,
}

impl CommandNode {
    pub fn root(children: Vec<i32>) -> Self {
        CommandNode {
            kind: CommandNodeKind::Root,
            children,
            redirect: None,
            executable: false,
        }
    }

    pub fn literal(name: &str, children: Vec<i32>, executable: bool) -> Self {
        CommandNode {
            kind: CommandNodeKind::Literal(name.to_string()),
            children,
            redirect: None,
            executable,
        }
    }

    pub fn argument(name: &str, parser: i32, properties: Vec<u8>, children: Vec<i32>, executable: bool) -> Self {
        CommandNode {
            kind: CommandNodeKind::Argument {
                name: name.to_string(),
                parser,
                properties,
                suggestion: None,
            },
            children,
            redirect: None,
            executable,
        }
    }
}

/// Declare Commands (`commands`, 0x10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclareCommands {
    pub nodes: Vec<CommandNode>,
    pub root_index: i32,
}

impl Clientbound for DeclareCommands {
    const ID: i32 = DECLARE_COMMANDS;
    fn write(&self, w: &mut Writer) {
        w.write_varint(self.nodes.len() as i32);
        for node in &self.nodes {
            let type_bits: u8 = match node.kind {
                CommandNodeKind::Root => 0,
                CommandNodeKind::Literal(_) => 1,
                CommandNodeKind::Argument { .. } => 2,
            };
            let mut flags = type_bits;
            if node.executable {
                flags |= 0x04;
            }
            if node.redirect.is_some() {
                flags |= 0x08;
            }
            if let CommandNodeKind::Argument { suggestion: Some(_), .. } = &node.kind {
                flags |= 0x10;
            }
            w.write_u8(flags);
            w.write_varint(node.children.len() as i32);
            for child in &node.children {
                w.write_varint(*child);
            }
            if let Some(redirect) = node.redirect {
                w.write_varint(redirect);
            }
            match &node.kind {
                CommandNodeKind::Root => {}
                CommandNodeKind::Literal(name) => w.write_string(name),
                CommandNodeKind::Argument {
                    name,
                    parser,
                    properties,
                    suggestion,
                } => {
                    w.write_string(name);
                    w.write_varint(*parser);
                    w.write_fixed(properties);
                    if let Some(suggestion) = suggestion {
                        w.write_string(suggestion);
                    }
                }
            }
        }
        w.write_varint(self.root_index);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::Reader;
    use crate::packet::encode;

    #[test]
    fn join_game_layout() {
        let packet = JoinGame {
            entity_id: 68,
            hardcore: false,
            world_names: vec!["minecraft:overworld".into()],
            max_players: 20,
            view_distance: 8,
            simulation_distance: 8,
            reduced_debug_info: false,
            enable_respawn_screen: true,
            do_limited_crafting: false,
            world: WorldState {
                dimension_type: 0,
                dimension_name: "minecraft:overworld".into(),
                hashed_seed: 42,
                game_mode: 0,
                previous_game_mode: -1,
                is_debug: false,
                is_flat: true,
                death_location: None,
                portal_cooldown: 0,
                sea_level: -63,
            },
            enforces_secure_chat: false,
        };
        let raw = encode(&packet);
        assert_eq!(raw.id, LOGIN);
        let mut r = Reader::new(&raw.body);
        assert_eq!(r.read_i32().unwrap(), 68);
        assert!(!r.read_bool().unwrap());
        assert_eq!(r.read_varint().unwrap(), 1);
        assert_eq!(r.read_string().unwrap(), "minecraft:overworld");
        assert_eq!(r.read_varint().unwrap(), 20);
        assert_eq!(r.read_varint().unwrap(), 8);
        assert_eq!(r.read_varint().unwrap(), 8);
        assert!(!r.read_bool().unwrap());
        assert!(r.read_bool().unwrap());
        assert!(!r.read_bool().unwrap());
        assert_eq!(r.read_varint().unwrap(), 0);
        assert_eq!(r.read_string().unwrap(), "minecraft:overworld");
        assert_eq!(r.read_i64().unwrap(), 42);
        assert_eq!(r.read_i8().unwrap(), 0);
        assert_eq!(r.read_i8().unwrap(), -1);
        assert!(!r.read_bool().unwrap());
        assert!(r.read_bool().unwrap());
        assert!(!r.read_bool().unwrap());
        assert_eq!(r.read_varint().unwrap(), 0);
        assert_eq!(r.read_varint().unwrap(), -63);
        assert!(!r.read_bool().unwrap());
        assert!(r.is_empty());
    }

    #[test]
    fn player_info_layout_matches_capture() {
        // Compare with the vanilla capture: action 0xff, one entry.
        let entry = PlayerInfoEntry {
            uuid: Uuid::from_u128(0x14786997_a7b3_3cc5_9306_03e780e172da),
            name: "ghast_probe".into(),
            properties: Vec::new(),
            game_mode: 0,
            listed: true,
            latency: 0,
            display_name: None,
            list_order: 0,
            show_hat: true,
        };
        let raw = encode(&PlayerInfoUpdate::add_all(vec![entry]));
        let expected = hex_bytes("ff0114786997a7b33cc5930603e780e172da0b67686173745f70726f62650000000100000001");
        assert_eq!(raw.body.as_ref(), expected.as_slice());
    }

    #[test]
    fn map_chunk_has_expected_prefix() {
        let packet = MapChunk {
            x: -1,
            z: 5,
            heightmaps: vec![(1, vec![7i64; 37])],
            chunk_data: vec![1, 2, 3],
            block_entities: Vec::new(),
            sky_light_mask: vec![6],
            block_light_mask: Vec::new(),
            empty_sky_light_mask: vec![1],
            empty_block_light_mask: vec![7],
            sky_light: vec![vec![0xff; 4]],
            block_light: Vec::new(),
        };
        let raw = encode(&packet);
        assert_eq!(raw.id, MAP_CHUNK);
        let mut r = Reader::new(&raw.body);
        assert_eq!(r.read_i32().unwrap(), -1);
        assert_eq!(r.read_i32().unwrap(), 5);
        assert_eq!(r.read_varint().unwrap(), 1);
        assert_eq!(r.read_varint().unwrap(), 1);
        assert_eq!(r.read_varint().unwrap(), 37);
        for _ in 0..37 {
            assert_eq!(r.read_i64().unwrap(), 7);
        }
        assert_eq!(r.read_byte_array(64).unwrap(), &[1, 2, 3]);
        assert_eq!(r.read_varint().unwrap(), 0); // block entities
        assert_eq!(r.read_varint().unwrap(), 1);
        assert_eq!(r.read_i64().unwrap(), 6);
        assert_eq!(r.read_varint().unwrap(), 0);
        assert_eq!(r.read_varint().unwrap(), 1);
        assert_eq!(r.read_i64().unwrap(), 1);
        assert_eq!(r.read_varint().unwrap(), 1);
        assert_eq!(r.read_i64().unwrap(), 7);
        assert_eq!(r.read_varint().unwrap(), 1);
        assert_eq!(r.read_byte_array(64).unwrap(), &[0xff; 4]);
        assert_eq!(r.read_varint().unwrap(), 0);
        assert!(r.is_empty());
    }

    fn hex_bytes(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn entity_equipment_uses_top_bit_terminated_entries() {
        let bow = ItemStack::new(42, 1);
        let packet = EntityEquipment {
            entity_id: 7,
            equipments: vec![(0, bow.clone()), (5, ItemStack::EMPTY)],
        };
        let encoded = encode(&packet);
        let mut r = Reader::new(&encoded.body);
        assert_eq!(r.read_varint().unwrap(), 7);
        assert_eq!(r.read_u8().unwrap(), 0x80, "first slot keeps going");
        assert_eq!(r.read_varint().unwrap(), 1);
        assert_eq!(r.read_varint().unwrap(), 42);
        assert_eq!(r.read_varint().unwrap(), 0);
        assert_eq!(r.read_varint().unwrap(), 0);
        assert_eq!(r.read_u8().unwrap(), 5, "last slot has the top bit clear");
        assert_eq!(r.read_varint().unwrap(), 0);
        assert!(r.is_empty());

        let single = EntityEquipment {
            entity_id: 8,
            equipments: vec![(0, bow)],
        };
        let encoded = encode(&single);
        let mut r = Reader::new(&encoded.body);
        assert_eq!(r.read_varint().unwrap(), 8);
        assert_eq!(r.read_u8().unwrap(), 0, "a single entry is already terminated");
    }

    #[test]
    fn block_entity_nbt_uses_anonymous_optional_encoding() {
        // TAG_Compound, empty name, TAG_End payload.
        let nbt = vec![0x0a, 0x00, 0x00];
        let with_nbt = BlockEntityInfo {
            local_x: 1,
            local_z: 2,
            y: 64,
            block_entity_type: 3,
            nbt: Some(nbt.clone()),
        };
        let mut w = Writer::new();
        with_nbt.write(&mut w);
        let bytes = w.into_bytes();
        assert_eq!(&bytes[..4], &[0x12, 0x00, 0x40, 0x03]);
        assert_eq!(&bytes[4..], &nbt[..], "root tag bytes follow with no bool prefix");

        let without_nbt = BlockEntityInfo {
            local_x: 0,
            local_z: 0,
            y: 0,
            block_entity_type: 0,
            nbt: None,
        };
        let mut w = Writer::new();
        without_nbt.write(&mut w);
        assert_eq!(&w.into_bytes()[..], &[0, 0, 0, 0, 0], "absent NBT is a single TAG_End");

        let data = BlockEntityData {
            location: BlockPos::new(1, 2, 3),
            action: 1,
            nbt: Some(nbt.clone()),
        };
        let encoded = encode(&data);
        let mut r = Reader::new(&encoded.body);
        let _ = r.read_pos().unwrap();
        assert_eq!(r.read_varint().unwrap(), 1);
        assert_eq!(r.take_rest(), &nbt[..]);
    }
}
