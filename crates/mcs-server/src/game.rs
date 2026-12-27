//! Shared game state: players, world access, tick processing (keep-alive, time, chunk
//! streaming, entity tracking), chat broadcast and persistence.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use mcs_data as data;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::play::sb::{ItemStack, PlayerAction, UseItemOn, WindowClick};
use mcs_protocol::packet::{encode, ClientSettings};
use mcs_protocol::{BlockPos, Clientbound, RawPacket, Writer};
use mcs_world::{ChunkPos, DimensionKind, EncodedChunk, LightData, World};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch, Notify};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::auth::{LoginKeys, SessionClient};
use crate::commands;
use crate::config::Config;
use crate::containers::{self, OpenWindow};
use crate::mobs::Mob;
use crate::redstone;
use crate::text;
use crate::ticking;

pub const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
pub const KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(30);
pub const OUTBOUND_QUEUE: usize = 2048;
pub const BATCH_ACK_TIMEOUT: Duration = Duration::from_millis(2000);
pub const DEFAULT_CHUNKS_PER_TICK: f32 = 8.0;
pub const INVENTORY_SLOTS: usize = 46;
/// Attack cooldown required for a full-strength hit (vanilla attack speed for most items).
pub const ATTACK_COOLDOWN: Duration = Duration::from_millis(625);

static NEXT_ENTITY_ID: AtomicI32 = AtomicI32::new(1);

/// Allocates a network entity id shared by players and mobs.
pub fn alloc_entity_id() -> i32 {
    NEXT_ENTITY_ID.fetch_add(1, Ordering::Relaxed)
}

/// A cancellation flag with an async wait, safe against lost wakeups.
#[derive(Debug, Default)]
pub struct CancelToken {
    flag: AtomicBool,
    notify: Notify,
}

impl CancelToken {
    pub fn new() -> Arc<Self> {
        Arc::new(CancelToken::default())
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Resolves once [`CancelToken::cancel`] has been called.
    pub async fn cancelled(&self) {
        let notified = self.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.flag.load(Ordering::SeqCst) {
            return;
        }
        notified.await;
    }
}

/// The four vanilla game modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameMode {
    Survival = 0,
    Creative = 1,
    Adventure = 2,
    Spectator = 3,
}

impl GameMode {
    pub fn from_i32(v: i32) -> Self {
        match v {
            1 => GameMode::Creative,
            2 => GameMode::Adventure,
            3 => GameMode::Spectator,
            _ => GameMode::Survival,
        }
    }

    pub fn as_i32(self) -> i32 {
        self as i32
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "survival" | "s" | "0" => Some(GameMode::Survival),
            "creative" | "c" | "1" => Some(GameMode::Creative),
            "adventure" | "a" | "2" => Some(GameMode::Adventure),
            "spectator" | "sp" | "3" => Some(GameMode::Spectator),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            GameMode::Survival => "survival",
            GameMode::Creative => "creative",
            GameMode::Adventure => "adventure",
            GameMode::Spectator => "spectator",
        }
    }

    /// Clientbound player abilities flags: invulnerable, flying, allow flying, instabuild.
    pub fn abilities_flags(self) -> i8 {
        match self {
            GameMode::Creative => 0x0d,
            GameMode::Spectator => 0x07,
            _ => 0x00,
        }
    }
}

/// Player state persisted to `world/players/<uuid>.json`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct PlayerData {
    x: Option<f64>,
    y: Option<f64>,
    z: Option<f64>,
    yaw: Option<f32>,
    pitch: Option<f32>,
    game_mode: Option<i32>,
    held_slot: Option<i32>,
    dimension: Option<String>,
    health: Option<f32>,
    food: Option<i32>,
    #[serde(default)]
    food_saturation: Option<f32>,
    #[serde(default)]
    exhaustion: Option<f32>,
    #[serde(default)]
    inventory: Vec<(u8, i32, i32)>,
    #[serde(default)]
    respawn_dim: Option<String>,
    #[serde(default)]
    respawn_x: Option<i32>,
    #[serde(default)]
    respawn_y: Option<i32>,
    #[serde(default)]
    respawn_z: Option<i32>,
    #[serde(default)]
    experience_total: Option<i32>,
    #[serde(default)]
    experience_level: Option<i32>,
    #[serde(default)]
    experience_progress: Option<f32>,
    #[serde(default)]
    effects: Vec<crate::effects::ActiveEffect>,
}

/// Progress of a survival player mining a block.
#[derive(Debug, Clone, Copy)]
pub struct MiningState {
    pub pos: BlockPos,
    pub started: Instant,
    pub required: f32,
}

/// What caused damage to a player (used for death messages).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DamageKind {
    Fall,
    Mob(String),
    Player(String),
    Lightning,
    Explosion(String),
    Drown,
    Magic,
    Wither,
    Poison,
    Fire,
    Lava,
    Starve,
    Projectile(String),
    Generic,
}

/// A connected player in the play state.
pub struct Player {
    pub uuid: Uuid,
    pub name: String,
    pub entity_id: i32,
    pub tx: mpsc::Sender<RawPacket>,
    pub cancel: Arc<CancelToken>,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
    pub game_mode: i32,
    pub permission_level: i32,
    pub view_distance: i32,
    pub settings: ClientSettings,
    pub center: Option<ChunkPos>,
    pub sent_chunks: HashSet<ChunkPos>,
    pub batch_in_flight: bool,
    pub batch_deadline: Instant,
    pub chunks_per_tick: f32,
    pub keepalive_id: i64,
    pub keepalive_sent: Option<Instant>,
    pub last_keepalive_ok: Instant,
    pub latency_ms: i32,
    pub known_entities: HashSet<i32>,
    pub chat_index: i32,
    pub last_chat_at: Option<Instant>,
    pub inventory: [ItemStack; INVENTORY_SLOTS],
    pub held_slot: i32,
    pub teleport_id: i32,
    pub loaded: bool,
    pub connected_at: Instant,
    pub dim: DimensionKind,
    pub health: f32,
    pub food: i32,
    pub food_saturation: f32,
    pub exhaustion: f32,
    pub food_tick: u32,
    /// Absorption health buffer (yellow hearts).
    pub absorption: f32,
    /// Remaining burning ticks from lava / fire.
    pub burn_ticks: u32,
    pub dead: bool,
    pub last_damage: Option<Instant>,
    pub last_attack: Option<Instant>,
    pub fall_start_y: f64,
    pub peak_y: f64,
    pub was_on_ground: bool,
    pub cursor: ItemStack,
    pub open_window: Option<OpenWindow>,
    pub next_window_id: i32,
    pub mining: Option<MiningState>,
    /// Last local thunder level sent to this player.
    pub sent_thunder: f32,
    /// Whether the player's feet/body are currently in water (including waterlogged blocks).
    pub in_water: bool,
    pub in_lava: bool,
    /// Whether the player's eyes are submerged in water (drives drowning).
    pub head_underwater: bool,
    pub drown_ticks: u32,
    /// Consecutive ticks spent inside a nether portal.
    pub portal_ticks: u32,
    /// Remaining ticks before portals can be used again after a dimension change.
    pub portal_cooldown: u32,
    /// Bed or respawn anchor spawn point set by the player, if any.
    pub respawn_point: Option<(DimensionKind, BlockPos)>,
    /// Total experience points, current level and progress bar (0..1).
    pub experience_total: i32,
    pub experience_level: i32,
    pub experience_progress: f32,
    /// Active status effects.
    pub effects: Vec<crate::effects::ActiveEffect>,
    /// Tick when the player started drawing a bow (`None` = not drawing).
    pub bow_draw_start: Option<u64>,
    /// Tick when the player started loading a crossbow.
    pub crossbow_load_start: Option<u64>,
    /// Whether the player's held crossbow is loaded.
    pub crossbow_loaded: bool,
}

impl Player {
    /// Queues a raw packet; returns `false` when the outbound queue is full or closed.
    pub fn send(&self, packet: RawPacket) -> bool {
        self.tx.try_send(packet).is_ok()
    }

    pub fn send_cb<P: Clientbound>(&self, packet: &P) {
        let _ = self.send(encode(packet));
    }

    pub fn system_message(&self, message: &str, color: Option<&str>) {
        let content = match color {
            Some(color) => text::colored_text_nbt(message, color),
            None => text::plain_text_nbt(message),
        };
        self.send_cb(&cb::SystemChat {
            content,
            action_bar: false,
        });
    }

    pub fn kick_packet(&self, reason: &str) -> RawPacket {
        encode(&cb::KickDisconnect {
            reason: text::colored_text_nbt(reason, "red"),
        })
    }

    /// The item stack currently held in the main hand (hotbar slots are 36..=44).
    pub fn held_item(&self) -> ItemStack {
        let slot = (36 + self.held_slot).clamp(0, INVENTORY_SLOTS as i32 - 1) as usize;
        self.inventory[slot].clone()
    }

    pub fn block_position(&self) -> BlockPos {
        BlockPos::new(self.x.floor() as i32, self.y.floor() as i32, self.z.floor() as i32)
    }
}

/// One player's join data captured before the play state starts.
pub struct NewPlayer {
    pub uuid: Uuid,
    pub name: String,
    pub tx: mpsc::Sender<RawPacket>,
    pub cancel: Arc<CancelToken>,
    pub settings: ClientSettings,
}

/// The mutable game state (protected by [`Server::game`]).
pub struct Game {
    pub world: World,
    pub players: HashMap<Uuid, Player>,
    pub next_keepalive: i64,
    pub global_chat_index: i32,
    pub tick: u64,
    pub ticks_until_save: u64,
    pub save_interval_ticks: u64,
    pub player_data_dir: PathBuf,
    pub mobs: HashMap<i32, Mob>,
    pub chests: containers::ChestMap,
    /// Live furnace states keyed by dimension and block position.
    pub furnaces: HashMap<(DimensionKind, BlockPos), crate::furnace::FurnaceState>,
    /// Live brewing stand states keyed by dimension and block position.
    pub brewing: HashMap<(DimensionKind, BlockPos), crate::brewing::BrewingState>,
    /// Delayed redstone events (repeater outputs, button releases, observer pulses).
    pub redstone_schedule: VecDeque<crate::redstone::ScheduledRedstone>,
    /// Pressure plates currently held down -> last tick an entity stood on them.
    pub pressure_plates: HashMap<(DimensionKind, BlockPos), u64>,
    /// Primed TNT entities counting down to detonation.
    pub primed_tnt: Vec<crate::redstone::PrimedTnt>,
    /// Current enchanting-table offers for each player with the table open.
    pub enchant_offers: HashMap<Uuid, [crate::enchanting::EnchantOffer; 3]>,
    /// Live hopper states keyed by dimension and block position.
    pub hoppers: HashMap<(DimensionKind, BlockPos), crate::hopper::HopperState>,
    /// Live dispenser/dropper states keyed by dimension and block position.
    pub dispensers: HashMap<(DimensionKind, BlockPos), crate::dispenser::DispenserState>,
    /// Live dropped item entities keyed by entity id.
    pub dropped_items: HashMap<i32, crate::item_entities::DroppedItem>,
    /// Live projectile entities keyed by entity id.
    pub projectiles: HashMap<i32, crate::projectiles::Projectile>,
    /// Live item frame entities keyed by entity id.
    pub item_frames: HashMap<i32, crate::item_frames::ItemFrame>,
    /// Live painting entities keyed by entity id.
    pub paintings: HashMap<i32, crate::paintings::Painting>,
    /// Live vehicle entities (minecarts, boats) keyed by entity id.
    pub vehicles: HashMap<i32, crate::vehicles::Vehicle>,
    /// Active villager trading sessions keyed by player uuid.
    pub merchant_sessions: HashMap<Uuid, crate::merchant::MerchantSession>,
    /// Active beacon effect selections keyed by dimension and beacon position.
    pub beacons: HashMap<(DimensionKind, BlockPos), crate::workstations::BeaconState>,
    /// Books resting on lecterns keyed by dimension and lectern position.
    pub lecterns: HashMap<(DimensionKind, BlockPos), crate::workstations::LecternState>,
    pub difficulty: u8,
    pub whitelist: HashSet<String>,
    pub whitelist_enabled: bool,
    /// Lower-case banned player name -> reason.
    pub bans: HashMap<String, String>,
    pub access_dir: PathBuf,
    /// Pending leaf decay/support checks (cascaded over ticks).
    pub pending_leaf_checks: Vec<(DimensionKind, BlockPos)>,
    /// Cached per-column snow climate for overworld chunks (256 bools per chunk).
    pub snow_climate_cache: HashMap<ChunkPos, Vec<bool>>,
    /// Chunk radius around players that receives random block ticks and weather updates.
    pub simulation_distance: i32,
    /// Live lightning bolt entities spawned by thunder cells.
    pub lightning_bolts: Vec<ticking::LightningBolt>,
    /// Fire blocks currently simulated by the fire tick (aged, spread and extinguished).
    pub fire_blocks: HashSet<(DimensionKind, BlockPos)>,
    /// Lower-case operator names (persisted in `ops.txt` inside the world directory).
    pub ops: HashSet<String>,
    /// Pending fluid/gravity/support block updates processed each tick.
    pub block_update_queue: VecDeque<(DimensionKind, BlockPos)>,
}

#[derive(Clone)]
struct PlayerSnapshot {
    uuid: Uuid,
    entity_id: i32,
    name: String,
    x: f64,
    y: f64,
    z: f64,
    yaw: f32,
    pitch: f32,
    game_mode: i32,
    skin_parts: u8,
    latency_ms: i32,
    dim: DimensionKind,
}

impl Game {
    pub fn new(world: World, world_dir: &std::path::Path, config: &Config) -> Self {
        let player_data_dir = world_dir.join("players");
        let _ = fs::create_dir_all(&player_data_dir);
        let save_interval_ticks = if config.save_interval > 0 {
            (config.save_interval as u64).saturating_mul(u64::from(config.tick_rate))
        } else {
            0
        };

        // Access lists: config entries are defaults, persisted world files (when present)
        // take precedence and are the source of truth after the first run.
        let mut whitelist: HashSet<String> = config.whitelist.iter().map(|n| n.to_ascii_lowercase()).collect();
        let mut whitelist_enabled = config.white_list;
        if let Ok(text) = fs::read_to_string(world_dir.join("whitelist.txt")) {
            whitelist.clear();
            for line in text.lines() {
                let line = line.trim();
                if let Some(flag) = line.strip_prefix("# enabled=") {
                    whitelist_enabled = flag.trim().eq_ignore_ascii_case("true");
                } else if !line.is_empty() && !line.starts_with('#') {
                    whitelist.insert(line.to_ascii_lowercase());
                }
            }
        }
        let mut bans: HashMap<String, String> = config
            .bans
            .iter()
            .map(|n| (n.to_ascii_lowercase(), "Banned by an operator".to_string()))
            .collect();
        if let Ok(text) = fs::read_to_string(world_dir.join("banned.txt")) {
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                match line.split_once('|') {
                    Some((name, reason)) => {
                        bans.insert(name.trim().to_ascii_lowercase(), reason.trim().to_string());
                    }
                    None => {
                        bans.insert(line.to_ascii_lowercase(), "Banned by an operator".to_string());
                    }
                }
            }
        }

        let mut ops: HashSet<String> = config.ops.iter().map(|n| n.to_ascii_lowercase()).collect();
        if let Ok(text) = fs::read_to_string(world_dir.join("ops.txt")) {
            ops = text
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .map(|l| l.to_ascii_lowercase())
                .collect();
        }
        Game {
            world,
            players: HashMap::new(),
            next_keepalive: 1,
            global_chat_index: 1,
            tick: 0,
            ticks_until_save: save_interval_ticks,
            save_interval_ticks,
            player_data_dir,
            mobs: HashMap::new(),
            chests: HashMap::new(),
            furnaces: HashMap::new(),
            brewing: HashMap::new(),
            redstone_schedule: VecDeque::new(),
            pressure_plates: HashMap::new(),
            primed_tnt: Vec::new(),
            enchant_offers: HashMap::new(),
            hoppers: HashMap::new(),
            dispensers: HashMap::new(),
            dropped_items: HashMap::new(),
            projectiles: HashMap::new(),
            item_frames: HashMap::new(),
            paintings: HashMap::new(),
            vehicles: HashMap::new(),
            merchant_sessions: HashMap::new(),
            beacons: HashMap::new(),
            lecterns: HashMap::new(),
            difficulty: config.difficulty,
            whitelist,
            whitelist_enabled,
            bans,
            access_dir: world_dir.to_path_buf(),
            pending_leaf_checks: Vec::new(),
            snow_climate_cache: HashMap::new(),
            simulation_distance: config.simulation_distance.clamp(2, 12),
            lightning_bolts: Vec::new(),
            fire_blocks: HashSet::new(),
            ops,
            block_update_queue: VecDeque::new(),
        }
    }

    /// Changes the world difficulty and broadcasts it to clients.
    pub fn set_difficulty(&mut self, difficulty: u8) {
        self.difficulty = difficulty.min(3);
        self.broadcast(&encode(&cb::Difficulty {
            difficulty: i32::from(self.difficulty),
            locked: false,
        }));
    }

    /// Kills a player immediately (also works in creative/spectator mode, like `/kill`).
    pub fn kill_player(&mut self, uuid: &Uuid) -> bool {
        let Some(player) = self.players.get(uuid) else {
            return false;
        };
        if player.dead {
            return false;
        }
        let name = player.name.clone();
        let entity_id = player.entity_id;
        let (food, saturation) = (player.food, player.food_saturation);
        let drop_inventory = player.game_mode != GameMode::Creative.as_i32()
            && player.game_mode != GameMode::Spectator.as_i32();
        {
            let player = self.players.get_mut(uuid).expect("player checked");
            player.health = 0.0;
            player.dead = true;
            player.mining = None;
            player.last_damage = None;
            player.bow_draw_start = None;
            player.crossbow_load_start = None;
            player.crossbow_loaded = false;
            let yaw = player.yaw;
            if let Some(window) = player.open_window.take() {
                player.send_cb(&cb::CloseContainer {
                    window_id: window.window_id,
                });
                containers::close_window_into(
                    &mut self.chests,
                    &mut player.inventory,
                    &mut player.cursor,
                    Some(window),
                );
            }
            player.send_cb(&cb::UpdateHealth {
                health: 0.0,
                food,
                food_saturation: saturation,
            });
            player.send_cb(&cb::HurtAnimation { entity_id, yaw });
            player.send_cb(&cb::PlayerCombatKill {
                player_id: entity_id,
                message: text::colored_text_nbt(&format!("{name} was killed"), "red"),
            });
        }
        self.flush_chest_cache();
        if drop_inventory {
            self.drop_player_inventory(uuid);
        }
        self.broadcast_system_message(&format!("{name} was killed"), Some("red"));
        info!(player = %name, "was killed via /kill");
        true
    }

    /// Game event packets describing the global weather state (rain is world-wide; thunder
    /// is localized to storm cells and sent per player).
    pub fn weather_packets(&self) -> Vec<RawPacket> {
        let rain_level = if self.world.raining { 1.0f32 } else { 0.0 };
        let start_stop = if self.world.raining {
            cb::GameEvent::START_RAINING
        } else {
            cb::GameEvent::STOP_RAINING
        };
        vec![
            encode(&cb::GameEvent {
                reason: start_stop,
                value: 0.0,
            }),
            encode(&cb::GameEvent {
                reason: cb::GameEvent::RAIN_LEVEL_CHANGE,
                value: rain_level,
            }),
        ]
    }

    /// Local thunder level (0 or 1) at a position: thunder only occurs inside storm cells.
    pub fn local_thunder_level(&self, dim: DimensionKind, x: f64, z: f64) -> f32 {
        if !(self.world.raining && self.world.thundering) || dim != DimensionKind::Overworld {
            return 0.0;
        }
        if ticking::thunder_cell_active(self.world.seed(), self.world.game_time, x, z) {
            1.0
        } else {
            0.0
        }
    }

    /// Sends the authoritative local thunder level to one player.
    fn send_local_thunder(player: &mut Player, level: f32) {
        if (player.sent_thunder - level).abs() > 0.01 {
            player.sent_thunder = level;
            player.send_cb(&cb::GameEvent {
                reason: cb::GameEvent::THUNDER_LEVEL_CHANGE,
                value: level,
            });
        }
    }

    /// Sets weather state and duration, broadcasts it and persists the world metadata.
    pub fn set_weather(&mut self, raining: bool, thundering: bool, duration_ticks: i32) {
        self.world.raining = raining;
        self.world.thundering = thundering && raining;
        self.world.weather_ticks = duration_ticks.max(1);
        for packet in self.weather_packets() {
            self.broadcast(&packet);
        }
        let seed = self.world.seed();
        let game_time = self.world.game_time;
        let active = self.world.raining && self.world.thundering;
        for player in self.players.values_mut() {
            let level = if active
                && player.dim == DimensionKind::Overworld
                && ticking::thunder_cell_active(seed, game_time, player.x, player.z)
            {
                1.0
            } else {
                0.0
            };
            Self::send_local_thunder(player, level);
        }
        let _ = self.world.save_meta();
    }

    /// Advances the weather clock, toggling between clear and rain/thunder automatically.
    pub fn advance_weather(&mut self) {
        self.world.weather_ticks -= 1;
        if self.world.weather_ticks <= 0 {
            let raining = !self.world.raining;
            let thundering = raining && rand::random::<f32>() < 0.25;
            let duration = if raining {
                6_000 + (rand::random::<u32>() % 6_001) as i32
            } else {
                12_000 + (rand::random::<u32>() % 12_001) as i32
            };
            self.set_weather(raining, thundering, duration);
        }
    }

    /// Writes the whitelist and ban list to the world directory.
    pub fn save_access_lists(&self) {
        let mut whitelist_text = format!("# enabled={}\n", self.whitelist_enabled);
        let mut names: Vec<&String> = self.whitelist.iter().collect();
        names.sort();
        for name in names {
            whitelist_text.push_str(name);
            whitelist_text.push('\n');
        }
        if let Err(e) = fs::write(self.access_dir.join("whitelist.txt"), whitelist_text) {
            warn!(error = %e, "failed to save whitelist");
        }
        let mut banned_text = String::new();
        let mut entries: Vec<(&String, &String)> = self.bans.iter().collect();
        entries.sort();
        for (name, reason) in entries {
            banned_text.push_str(&format!("{name}|{reason}\n"));
        }
        if let Err(e) = fs::write(self.access_dir.join("banned.txt"), banned_text) {
            warn!(error = %e, "failed to save ban list");
        }
        let mut ops: Vec<&String> = self.ops.iter().collect();
        ops.sort();
        let mut ops_text = ops.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n");
        if !ops_text.is_empty() {
            ops_text.push('\n');
        }
        if let Err(e) = fs::write(self.access_dir.join("ops.txt"), ops_text) {
            warn!(error = %e, "failed to save ops list");
        }
    }

    pub fn is_whitelisted(&self, name: &str) -> bool {
        self.whitelist.contains(&name.to_ascii_lowercase())
    }

    pub fn ban_reason(&self, name: &str) -> Option<&str> {
        self.bans.get(&name.to_ascii_lowercase()).map(String::as_str)
    }

    pub fn player_count(&self) -> usize {
        self.players.len()
    }

    /// Sends a packet to every player.
    pub fn broadcast(&self, packet: &RawPacket) {
        for player in self.players.values() {
            let _ = player.send(packet.clone());
        }
    }

    /// Sends a packet to every player except `except`.
    pub fn broadcast_except(&self, except: Uuid, packet: &RawPacket) {
        for (uuid, player) in &self.players {
            if *uuid != except {
                let _ = player.send(packet.clone());
            }
        }
    }

    pub fn broadcast_system_message(&self, message: &str, color: Option<&str>) {
        let content = match color {
            Some(color) => text::colored_text_nbt(message, color),
            None => text::plain_text_nbt(message),
        };
        let packet = encode(&cb::SystemChat {
            content,
            action_bar: false,
        });
        self.broadcast(&packet);
    }

    fn world_state(&self, dim: DimensionKind, game_mode: i32) -> cb::WorldState {
        let info = self.world.info(dim);
        cb::WorldState {
            dimension_type: info.dimension_type_id,
            dimension_name: info.name.clone(),
            hashed_seed: self.world.seed(),
            game_mode: game_mode.clamp(0, 3) as u8,
            previous_game_mode: -1,
            is_debug: false,
            is_flat: self.world.is_flat(dim),
            death_location: None,
            portal_cooldown: 0,
            sea_level: info.sea_level,
        }
    }

    fn full_clock_updates(&self) -> Vec<cb::ClockUpdate> {
        (0..2)
            .map(|id| cb::ClockUpdate {
                id,
                total_ticks: self.world.day_time,
                partial_tick: 0.0,
                rate: 1.0,
            })
            .collect()
    }

    fn info_entry(snap: &PlayerSnapshot) -> cb::PlayerInfoEntry {
        cb::PlayerInfoEntry {
            uuid: snap.uuid,
            name: snap.name.clone(),
            properties: Vec::new(),
            game_mode: snap.game_mode,
            listed: true,
            latency: snap.latency_ms,
            display_name: None,
            list_order: 0,
            show_hat: true,
        }
    }

    fn snapshot_of(player: &Player) -> PlayerSnapshot {
        PlayerSnapshot {
            uuid: player.uuid,
            entity_id: player.entity_id,
            name: player.name.clone(),
            x: player.x,
            y: player.y,
            z: player.z,
            yaw: player.yaw,
            pitch: player.pitch,
            game_mode: player.game_mode,
            skin_parts: player.settings.skin_parts,
            latency_ms: player.latency_ms,
            dim: player.dim,
        }
    }

    fn load_player_data(&self, uuid: &Uuid) -> PlayerData {
        let path = self.player_data_dir.join(format!("{uuid}.json"));
        match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => PlayerData::default(),
        }
    }

    fn save_player_data(&self, player: &Player) {
        let inventory: Vec<(u8, i32, i32)> = player
            .inventory
            .iter()
            .enumerate()
            .filter(|(_, item)| !item.is_empty())
            .map(|(i, item)| (i as u8, item.item_id, item.count))
            .collect();
        let (respawn_dim, respawn_x, respawn_y, respawn_z) = match player.respawn_point {
            Some((dim, pos)) => (
                Some(dim.key().to_string()),
                Some(pos.x),
                Some(pos.y),
                Some(pos.z),
            ),
            None => (None, None, None, None),
        };
        let data = PlayerData {
            x: Some(player.x),
            y: Some(player.y),
            z: Some(player.z),
            yaw: Some(player.yaw),
            pitch: Some(player.pitch),
            game_mode: Some(player.game_mode),
            held_slot: Some(player.held_slot),
            dimension: Some(player.dim.key().to_string()),
            health: Some(player.health),
            food: Some(player.food),
            food_saturation: Some(player.food_saturation),
            exhaustion: Some(player.exhaustion),
            inventory,
            respawn_dim,
            respawn_x,
            respawn_y,
            respawn_z,
            experience_total: Some(player.experience_total),
            experience_level: Some(player.experience_level),
            experience_progress: Some(player.experience_progress),
            effects: player.effects.clone(),
        };
        let path = self.player_data_dir.join(format!("{}.json", player.uuid));
        if let Ok(json) = serde_json::to_string(&data) {
            if let Err(e) = fs::write(&path, json) {
                warn!(player = %player.name, error = %e, "failed to save player data");
            }
        }
    }

    /// Registers a new player and queues the complete join sequence.
    pub fn add_player(&mut self, server: &Server, new_player: NewPlayer) -> Result<(), String> {
        let config = &server.config;
        let uuid = new_player.uuid;
        if self.players.contains_key(&uuid) {
            return Err("already online".to_string());
        }
        if self.players.len() >= config.max_players {
            return Err("full".to_string());
        }

        let saved = self.load_player_data(&uuid);
        let dim = saved
            .dimension
            .as_deref()
            .and_then(DimensionKind::parse)
            .unwrap_or(DimensionKind::Overworld);
        let respawn_point = match (
            saved.respawn_dim.as_deref().and_then(DimensionKind::parse),
            saved.respawn_x,
            saved.respawn_y,
            saved.respawn_z,
        ) {
            (Some(respawn_dim), Some(x), Some(y), Some(z)) => {
                Some((respawn_dim, BlockPos::new(x, y, z)))
            }
            _ => None,
        };
        let (spawn_x, spawn_y, spawn_z) = self.world.arrival_position(dim);
        let x = saved.x.unwrap_or(spawn_x);
        let y = saved.y.unwrap_or(spawn_y);
        let z = saved.z.unwrap_or(spawn_z);
        let yaw = saved.yaw.unwrap_or(0.0);
        let pitch = saved.pitch.unwrap_or(0.0);
        let game_mode = saved.game_mode.unwrap_or(i32::from(config.game_mode)).clamp(0, 3);
        let held_slot = saved.held_slot.unwrap_or(0).clamp(0, 8);
        let health = saved.health.unwrap_or(20.0).clamp(1.0, 20.0);
        let food = saved.food.unwrap_or(20).clamp(0, 20);
        let mut inventory = [const { ItemStack::EMPTY }; INVENTORY_SLOTS];
        for (slot, item_id, count) in saved.inventory {
            if (slot as usize) < INVENTORY_SLOTS && data::is_valid_item(item_id) {
                inventory[slot as usize] = ItemStack::new(item_id, count.clamp(1, 64));
            }
        }
        let experience_total = saved.experience_total.unwrap_or(0).max(0);
        let mut effects = saved.effects;
        effects.retain(|e| e.duration > 0);
        let food_saturation = saved.food_saturation.unwrap_or(5.0).max(0.0);
        let exhaustion = saved.exhaustion.unwrap_or(0.0).clamp(0.0, 40.0);
        let permission_level = if self.ops.contains(&new_player.name.to_ascii_lowercase()) {
            2
        } else {
            0
        };
        let view_distance = config
            .view_distance
            .min(i32::from(new_player.settings.view_distance).clamp(2, 32))
            .clamp(1, 32);
        let now = Instant::now();
        let entity_id = alloc_entity_id();

        let player = Player {
            uuid,
            name: new_player.name.clone(),
            entity_id,
            tx: new_player.tx,
            cancel: new_player.cancel,
            x,
            y,
            z,
            yaw,
            pitch,
            on_ground: true,
            game_mode,
            permission_level,
            view_distance,
            settings: new_player.settings,
            center: None,
            sent_chunks: HashSet::new(),
            batch_in_flight: false,
            batch_deadline: now,
            chunks_per_tick: 0.0,
            keepalive_id: 0,
            keepalive_sent: None,
            last_keepalive_ok: now,
            latency_ms: 0,
            known_entities: HashSet::new(),
            chat_index: 0,
            last_chat_at: None,
            inventory,
            held_slot,
            teleport_id: 0,
            loaded: false,
            connected_at: now,
            dim,
            health,
            food,
            food_saturation,
            exhaustion,
            food_tick: 0,
            absorption: 0.0,
            burn_ticks: 0,
            dead: false,
            last_damage: None,
            last_attack: None,
            fall_start_y: y,
            peak_y: y,
            was_on_ground: true,
            cursor: ItemStack::EMPTY,
            open_window: None,
            next_window_id: 0,
            mining: None,
            sent_thunder: 0.0,
            in_water: false,
            in_lava: false,
            head_underwater: false,
            drown_ticks: 0,
            portal_ticks: 0,
            portal_cooldown: 0,
            respawn_point,
            experience_total,
            experience_level: saved.experience_level.unwrap_or(0),
            experience_progress: saved.experience_progress.unwrap_or(0.0),
            effects,
            bow_draw_start: None,
            crossbow_load_start: None,
            crossbow_loaded: false,
        };
        self.players.insert(uuid, player);
        if let Some(player) = self.players.get_mut(&uuid) {
            crate::effects::refresh_xp_level(player);
        }
        info!(player = %new_player.name, uuid = %uuid, entity_id, "player joined");
        self.send_join_bundle(server, uuid);
        self.send_experience(&uuid);
        crate::effects::send_all_effects(self, &uuid);

        let new_entry = self
            .players
            .get(&uuid)
            .map(|p| Self::info_entry(&Self::snapshot_of(p)))
            .expect("player inserted");
        let info_packet = encode(&cb::PlayerInfoUpdate::add_all(vec![new_entry]));
        self.broadcast_except(uuid, &info_packet);
        self.broadcast_system_message(&format!("{} joined the game", new_player.name), Some("yellow"));
        Ok(())
    }

    fn send_to(&self, uuid: &Uuid, packet: RawPacket) {
        if let Some(player) = self.players.get(uuid) {
            let _ = player.send(packet);
        }
    }

    pub(crate) fn send_cb_to<P: Clientbound>(&self, uuid: &Uuid, packet: &P) {
        self.send_to(uuid, encode(packet));
    }

    /// Queues the vanilla join packet sequence for a freshly registered player.
    fn send_join_bundle(&mut self, server: &Server, uuid: Uuid) {
        let Some((entity_id, game_mode, held_slot, view_distance, permission_level, x, y, z, yaw, pitch, skin)) =
            self.players.get(&uuid).map(|p| {
                (
                    p.entity_id,
                    p.game_mode,
                    p.held_slot,
                    p.view_distance,
                    p.permission_level,
                    p.x,
                    p.y,
                    p.z,
                    p.yaw,
                    p.pitch,
                    p.settings.skin_parts,
                )
            })
        else {
            return;
        };
        let config = &server.config;
        let dim = self.players.get(&uuid).map_or(DimensionKind::Overworld, |p| p.dim);
        let world_state = self.world_state(dim, game_mode);
        let (initial_items, initial_cursor, initial_health, initial_food) = self
            .players
            .get(&uuid)
            .map(|p| (p.inventory.to_vec(), p.cursor.clone(), p.health, p.food))
            .unwrap_or((vec![ItemStack::EMPTY; INVENTORY_SLOTS], ItemStack::EMPTY, 20.0, 20));
        self.send_cb_to(
            &uuid,
            &cb::JoinGame {
                entity_id,
                hardcore: false,
                world_names: vec![
                    "minecraft:overworld".to_string(),
                    "minecraft:the_end".to_string(),
                    "minecraft:the_nether".to_string(),
                ],
                max_players: config.max_players as i32,
                view_distance,
                simulation_distance: config.simulation_distance.min(view_distance),
                reduced_debug_info: false,
                enable_respawn_screen: true,
                do_limited_crafting: false,
                world: world_state,
                enforces_secure_chat: false,
            },
        );
        self.send_cb_to(
            &uuid,
            &cb::Difficulty {
                difficulty: i32::from(config.difficulty),
                locked: false,
            },
        );
        self.send_cb_to(
            &uuid,
            &cb::PlayerAbilities {
                flags: GameMode::from_i32(game_mode).abilities_flags(),
                flying_speed: 0.05,
                walking_speed: 0.1,
            },
        );
        self.send_cb_to(&uuid, &cb::SetHeldSlot { slot: held_slot });
        self.send_to(
            &uuid,
            RawPacket::new(cb::DECLARE_RECIPES, Bytes::from_static(data::RECIPES_BLOB)),
        );
        self.send_cb_to(
            &uuid,
            &cb::EntityEvent {
                entity_id,
                status: 24 + permission_level as i8,
            },
        );
        self.send_cb_to(&uuid, &server.commands);
        self.send_to(
            &uuid,
            RawPacket::new(cb::RECIPE_BOOK_SETTINGS, Bytes::from_static(&[0u8; 8])),
        );
        self.send_cb_to(
            &uuid,
            &cb::PlayerPosition {
                teleport_id: 1,
                x,
                y,
                z,
                dx: 0.0,
                dy: 0.0,
                dz: 0.0,
                yaw,
                pitch,
                flags: 0,
            },
        );
        if let Some(player) = self.players.get_mut(&uuid) {
            player.teleport_id = 1;
        }
        self.send_to(
            &uuid,
            encode(&cb::ServerData {
                motd: server.motd_nbt.clone(),
                icon: None,
            }),
        );
        let entries: Vec<cb::PlayerInfoEntry> = self
            .players
            .values()
            .map(|p| Self::info_entry(&Self::snapshot_of(p)))
            .collect();
        self.send_cb_to(&uuid, &cb::PlayerInfoUpdate::add_all(entries));
        self.send_cb_to(
            &uuid,
            &cb::InitializeWorldBorder {
                x: 0.0,
                z: 0.0,
                old_diameter: 59_999_968.0,
                new_diameter: 59_999_968.0,
                speed: 0,
                portal_teleport_boundary: 29_999_984,
                warning_blocks: 5,
                warning_time: 300,
            },
        );
        let clocks = self.full_clock_updates();
        self.send_cb_to(
            &uuid,
            &cb::UpdateTime {
                game_time: self.world.game_time,
                clock_updates: clocks,
            },
        );
        let spawn = BlockPos::new(self.world.spawn_x, self.world.spawn_y, self.world.spawn_z);
        self.send_cb_to(
            &uuid,
            &cb::SetDefaultSpawnPosition {
                dimension: "minecraft:overworld".to_string(),
                location: spawn,
                yaw: 0.0,
                pitch: 0.0,
            },
        );
        self.send_cb_to(
            &uuid,
            &cb::GameEvent {
                reason: cb::GameEvent::LEVEL_CHUNKS_LOAD_START,
                value: 0.0,
            },
        );
        self.send_cb_to(
            &uuid,
            &cb::SetTickingState {
                tick_rate: config.tick_rate as f32,
                frozen: false,
            },
        );
        self.send_cb_to(&uuid, &cb::StepTick { steps: 0 });
        self.send_cb_to(
            &uuid,
            &cb::ContainerSetContent {
                window_id: 0,
                state_id: 0,
                items: initial_items,
                carried: initial_cursor,
            },
        );
        self.send_cb_to(&uuid, &cb::EntityMetadata::health(entity_id, 20.0));
        self.send_cb_to(&uuid, &cb::EntityMetadata::skin_parts(entity_id, skin));
        self.send_cb_to(
            &uuid,
            &cb::UpdateAttributes {
                entity_id,
                properties: vec![
                    (data::attribute_id("movement_speed").unwrap_or(22), 0.1),
                    (data::attribute_id("entity_interaction_range").unwrap_or(10), 3.0),
                    (data::attribute_id("block_interaction_range").unwrap_or(6), 4.5),
                ],
            },
        );
        let initial_saturation = self
            .players
            .get(&uuid)
            .map_or(5.0, |p| p.food_saturation);
        self.send_cb_to(
            &uuid,
            &cb::UpdateHealth {
                health: initial_health,
                food: initial_food,
                food_saturation: initial_saturation,
            },
        );
        self.send_cb_to(
            &uuid,
            &cb::SetExperience {
                bar: 0.0,
                level: 0,
                total: 0,
            },
        );
        if let (Some(header), Some(footer)) = (&server.tab_header, &server.tab_footer) {
            self.send_cb_to(
                &uuid,
                &cb::TabList {
                    header: header.clone(),
                    footer: footer.clone(),
                },
            );
        }
        for packet in self.weather_packets() {
            self.send_to(&uuid, packet);
        }
        // Localized thunder level for the player's own storm cell.
        let thunder = self
            .players
            .get(&uuid)
            .map(|p| self.local_thunder_level(p.dim, p.x, p.z))
            .unwrap_or(0.0);
        if let Some(player) = self.players.get_mut(&uuid) {
            player.sent_thunder = thunder;
        }
        self.send_cb_to(
            &uuid,
            &cb::GameEvent {
                reason: cb::GameEvent::THUNDER_LEVEL_CHANGE,
                value: thunder,
            },
        );
    }

    /// Removes a player, notifies the others and saves their data.
    pub fn remove_player(&mut self, uuid: &Uuid) -> Option<Player> {
        let mut player = self.players.remove(uuid)?;
        self.merchant_sessions.remove(uuid);
        self.dismount_vehicle(uuid);
        // Commit any open container and return carried items to the inventory before saving.
        let window = player.open_window.take();
        containers::close_window_into(&mut self.chests, &mut player.inventory, &mut player.cursor, window);
        self.flush_chest_cache();
        self.save_player_data(&player);
        let info_remove = encode(&cb::PlayerInfoRemove {
            players: vec![*uuid],
        });
        self.broadcast(&info_remove);
        let remove_entities = encode(&cb::RemoveEntities {
            entity_ids: vec![player.entity_id],
        });
        for other in self.players.values_mut() {
            if other.known_entities.remove(&player.entity_id) {
                let _ = other.send(remove_entities.clone());
            }
        }
        self.broadcast_system_message(&format!("{} left the game", player.name), Some("yellow"));
        info!(player = %player.name, uuid = %uuid, "player left");
        Some(player)
    }

    /// Kicks a player: sends the disconnect packet, cancels their read loop and removes them.
    pub fn kick_player(&mut self, uuid: &Uuid, reason: &str) {
        if let Some(player) = self.players.get(uuid) {
            let packet = player.kick_packet(reason);
            let _ = player.send(packet);
            player.cancel.cancel();
        }
        self.remove_player(uuid);
    }

    pub fn handle_keepalive(&mut self, uuid: &Uuid, id: i64) {
        if let Some(player) = self.players.get_mut(uuid) {
            if player.keepalive_sent.is_some() && player.keepalive_id == id {
                if let Some(sent) = player.keepalive_sent.take() {
                    player.latency_ms = sent.elapsed().as_millis().min(i32::MAX as u128) as i32;
                }
                player.last_keepalive_ok = Instant::now();
            }
        }
    }

    pub fn handle_chunk_batch(&mut self, uuid: &Uuid, chunks_per_tick: f32) {
        if let Some(player) = self.players.get_mut(uuid) {
            if chunks_per_tick.is_finite() {
                player.chunks_per_tick = chunks_per_tick.clamp(1.0, 64.0);
            }
            player.batch_in_flight = false;
        }
    }

    pub fn handle_teleport_confirm(&mut self, uuid: &Uuid, teleport_id: i32) {
        if let Some(player) = self.players.get_mut(uuid) {
            if teleport_id == player.teleport_id {
                player.loaded = true;
            }
        }
    }

    /// Handles a movement packet; validates and broadcasts the change to nearby players.
    pub fn handle_movement(
        &mut self,
        uuid: &Uuid,
        x: Option<f64>,
        y: Option<f64>,
        z: Option<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        on_ground: bool,
    ) {
        let Some(dim) = self.players.get(uuid).map(|p| p.dim) else {
            return;
        };
        let min_y = f64::from(self.world.info(dim).min_y) - 64.0;
        let max_y = f64::from(self.world.info(dim).max_y()) + 64.0;
        let Some(player) = self.players.get_mut(uuid) else {
            return;
        };
        let old_x = player.x;
        let old_y = player.y;
        let old_z = player.z;
        let old_yaw = player.yaw;
        let old_pitch = player.pitch;

        let mut target_x = x.unwrap_or(player.x);
        let mut target_y = y.unwrap_or(player.y);
        let mut target_z = z.unwrap_or(player.z);
        if !(target_x.is_finite() && target_y.is_finite() && target_z.is_finite()) {
            return;
        }
        let dx = target_x - old_x;
        let dy = target_y - old_y;
        let dz = target_z - old_z;
        if dx * dx + dy * dy + dz * dz > 64.0 * 64.0 {
            // Absurd jump: resynchronise the client with the server position.
            player.teleport_id = player.teleport_id.wrapping_add(1);
            let tid = player.teleport_id;
            let entity_id = player.entity_id;
            let _ = entity_id;
            player.send_cb(&cb::PlayerPosition {
                teleport_id: tid,
                x: old_x,
                y: old_y,
                z: old_z,
                dx: 0.0,
                dy: 0.0,
                dz: 0.0,
                yaw: old_yaw,
                pitch: old_pitch,
                flags: 0,
            });
            return;
        }
        target_y = target_y.clamp(min_y, max_y);
        target_x = target_x.clamp(-29_999_984.0, 29_999_984.0);
        target_z = target_z.clamp(-29_999_984.0, 29_999_984.0);

        let moved = x.is_some() || y.is_some() || z.is_some();
        let rotated = yaw.is_some() || pitch.is_some();
        if !moved && !rotated {
            player.on_ground = on_ground;
            return;
        }

        let new_yaw = yaw.filter(|v| v.is_finite()).unwrap_or(old_yaw);
        let new_pitch = pitch.filter(|v| v.is_finite()).unwrap_or(old_pitch).clamp(-90.0, 90.0);

        // Water, lava and bubble columns (including waterlogged blocks) cushion falls.
        let fx = target_x.floor() as i32;
        let fz = target_z.floor() as i32;
        let feet_fluid = crate::fluids::fluid_kind_at(
            &mut self.world,
            dim,
            fx,
            target_y.floor() as i32,
            fz,
        )
        .is_some();
        let head_fluid = crate::fluids::fluid_kind_at(
            &mut self.world,
            dim,
            fx,
            (target_y + 1.62).floor() as i32,
            fz,
        )
        .is_some();
        let in_fluid_target = feet_fluid || head_fluid;

        // Fall damage: remember the highest point since leaving the ground and hurt the
        // player on landing for every block beyond the safe three.
        let mut fall_damage = 0.0f32;
        if !player.dead {
            if in_fluid_target {
                player.peak_y = target_y;
                player.fall_start_y = target_y;
            } else if on_ground {
                if !player.was_on_ground {
                    let fall = player.peak_y - target_y;
                    if fall > 3.0 {
                        fall_damage = ((fall - 3.0).floor()) as f32;
                    }
                }
                player.peak_y = target_y;
                player.fall_start_y = target_y;
            } else if player.was_on_ground {
                player.fall_start_y = old_y;
                player.peak_y = target_y;
            } else {
                player.peak_y = player.peak_y.max(target_y);
            }
        }
        player.was_on_ground = on_ground;

        player.x = target_x;
        player.y = target_y;
        player.z = target_z;
        player.yaw = new_yaw;
        player.pitch = new_pitch;
        player.on_ground = on_ground;
        let entity_id = player.entity_id;

        let dx = target_x - old_x;
        let dy = target_y - old_y;
        let dz = target_z - old_z;
        let fits_relative = moved
            && (dx * 4096.0).abs() < 32767.0
            && (dy * 4096.0).abs() < 32767.0
            && (dz * 4096.0).abs() < 32767.0;
        let yaw8 = (new_yaw * 256.0 / 360.0).floor() as i8;
        let pitch8 = (new_pitch * 256.0 / 360.0).floor() as i8;
        let yaw_changed = (new_yaw - old_yaw).abs() > 0.01;
        let pitch_changed = (new_pitch - old_pitch).abs() > 0.01;

        let packet = if fits_relative {
            if rotated && (yaw_changed || pitch_changed || moved) {
                encode(&cb::MoveEntityLook {
                    entity_id,
                    dx: (dx * 4096.0).round() as i16,
                    dy: (dy * 4096.0).round() as i16,
                    dz: (dz * 4096.0).round() as i16,
                    yaw: yaw8,
                    pitch: pitch8,
                    on_ground,
                })
            } else {
                encode(&cb::MoveEntity {
                    entity_id,
                    dx: (dx * 4096.0).round() as i16,
                    dy: (dy * 4096.0).round() as i16,
                    dz: (dz * 4096.0).round() as i16,
                    on_ground,
                })
            }
        } else {
            encode(&cb::EntityTeleport {
                entity_id,
                x: target_x,
                y: target_y,
                z: target_z,
                dx: 0.0,
                dy: 0.0,
                dz: 0.0,
                yaw: new_yaw,
                pitch: new_pitch,
                flags: 0,
                on_ground,
            })
        };
        let look_packet = if rotated && yaw_changed {
            Some(encode(&cb::RotateHead {
                entity_id,
                head_yaw: yaw8,
            }))
        } else {
            None
        };
        for other in self.players.values() {
            if other.uuid == *uuid || other.dim != dim || !other.known_entities.contains(&entity_id) {
                continue;
            }
            let _ = other.send(packet.clone());
            if let Some(look) = &look_packet {
                let _ = other.send(look.clone());
            }
        }
        if fall_damage > 0.0 {
            self.damage_player(uuid, fall_damage, DamageKind::Fall);
        }
        debug!(player_id = entity_id, x = target_x, y = target_y, z = target_z, "movement");
    }

    /// Handles `client_information` updates sent in play.
    pub fn handle_settings(&mut self, uuid: &Uuid, server: &Server, settings: ClientSettings) {
        let new_view = server
            .config
            .view_distance
            .min(i32::from(settings.view_distance).clamp(2, 32))
            .clamp(1, 32);
        let Some(player) = self.players.get_mut(uuid) else {
            return;
        };
        let changed = new_view != player.view_distance;
        player.settings = settings;
        if changed {
            player.view_distance = new_view;
            player.send_cb(&cb::SetViewDistance {
                view_distance: new_view,
            });
        }
        let entity_id = player.entity_id;
        let skin = player.settings.skin_parts;
        player.send_cb(&cb::EntityMetadata::skin_parts(entity_id, skin));
    }

    pub fn handle_custom_payload(&mut self, _uuid: &Uuid, _channel: &str, _data: &[u8]) {}

    /// Handles creative-mode slot updates.
    pub fn handle_creative_slot(&mut self, uuid: &Uuid, slot: i16, item: ItemStack) {
        let Some(player) = self.players.get_mut(uuid) else {
            return;
        };
        if player.game_mode != GameMode::Creative.as_i32() {
            return;
        }
        if slot < 0 || slot as usize >= INVENTORY_SLOTS {
            return;
        }
        let item = if item.count <= 0 {
            ItemStack::EMPTY
        } else if data::is_valid_item(item.item_id) {
            ItemStack::new(item.item_id, item.count.clamp(1, 64))
        } else {
            ItemStack::EMPTY
        };
        player.inventory[slot as usize] = item;
    }

    pub fn handle_held_slot(&mut self, uuid: &Uuid, slot: i16) {
        if let Some(player) = self.players.get_mut(uuid) {
            if (0..9).contains(&slot) {
                player.held_slot = i32::from(slot);
            }
        }
    }

    /// Handles a chat message and broadcasts it as a player chat packet.
    pub fn handle_chat(&mut self, uuid: &Uuid, message: &str, timestamp: i64, salt: i64, signature: Option<[u8; 256]>) {
        let Some(player) = self.players.get_mut(uuid) else {
            return;
        };
        let text = message.trim().to_string();
        if text.is_empty() {
            return;
        }
        let now = Instant::now();
        if let Some(last) = player.last_chat_at {
            if now.duration_since(last) < Duration::from_millis(150) {
                player.system_message("You are sending messages too quickly!", Some("red"));
                return;
            }
        }
        player.last_chat_at = Some(now);
        let sender_uuid = player.uuid;
        let sender_name = player.name.clone();
        let index = player.chat_index;
        player.chat_index += 1;

        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let ts = if (timestamp - now_ms).abs() < 300_000 {
            timestamp
        } else {
            now_ms
        };
        let global_index = self.global_chat_index;
        self.global_chat_index += 1;

        let packet = encode(&cb::PlayerChat {
            global_index,
            sender: sender_uuid,
            index,
            signature,
            plain_message: text.clone(),
            timestamp: ts,
            salt,
            previous_messages: Vec::new(),
            unsigned_chat_content: None,
            filter_type: 0,
            chat_type: data::chat_type_id("chat").unwrap_or(0),
            network_name: text::plain_text_nbt(&sender_name),
            network_target_name: None,
        });
        self.broadcast(&packet);
        info!(target: "chat", "<{}> {}", sender_name, text);
    }

    /// Handles a slash command from a player.
    pub fn handle_command(&mut self, server: &Server, uuid: &Uuid, command: &str) {
        if !self.players.contains_key(uuid) {
            return;
        }
        let outcome = commands::execute(self, server, commands::CommandSource::Player(*uuid), command);
        if let Some(message) = outcome.message {
            if let Some(player) = self.players.get(uuid) {
                let color = if outcome.ok { Some("green") } else { Some("red") };
                player.system_message(&message, color);
            }
        }
    }

    /// Handles a block digging action (`player_action`).
    ///
    /// Status 0 starts digging (creative breaks immediately), status 1 cancels and status 2
    /// finishes. Survival players must wait for the hardness/tool-dependent break time.
    pub fn handle_player_action(&mut self, uuid: &Uuid, action: &PlayerAction) {
        self.send_cb_to(
            uuid,
            &cb::AcknowledgePlayerDigging {
                sequence_id: action.sequence,
            },
        );
        let Some((game_mode, eye_y, px, pz, feet, dim, dead, held_id)) = self.players.get(uuid).map(|p| {
            (
                p.game_mode,
                p.y + 1.62,
                p.x,
                p.z,
                p.block_position(),
                p.dim,
                p.dead,
                p.held_item().item_id,
            )
        }) else {
            return;
        };
        if dead {
            return;
        }
        match action.status {
            3 => {
                self.drop_held_item(uuid, true);
                return;
            }
            4 => {
                self.drop_held_item(uuid, false);
                return;
            }
            5 => {
                crate::projectiles::release_use_item(self, uuid);
                return;
            }
            6 => {
                self.swap_with_offhand(uuid);
                return;
            }
            _ => {}
        }
        if game_mode == GameMode::Adventure.as_i32() || game_mode == GameMode::Spectator.as_i32() {
            return;
        }
        let pos = action.location;
        let dx = f64::from(pos.x) + 0.5 - px;
        let dy = f64::from(pos.y) + 0.5 - eye_y;
        let dz = f64::from(pos.z) + 0.5 - pz;
        if dx * dx + dy * dy + dz * dz > 8.0 * 8.0 {
            return;
        }
        match action.status {
            0 => {
                // Start digging.
                if pos == feet {
                    return;
                }
                let current = self.world.get_block(dim, pos.x, pos.y, pos.z);
                if data::is_air(current) || data::block_hardness(current) < 0.0 {
                    return;
                }
                if game_mode == GameMode::Creative.as_i32() {
                    self.break_block(uuid, dim, pos, current, true);
                    return;
                }
                let Some(required) = data::block_break_seconds(current, held_id) else {
                    return;
                };
                let speed = crate::survival::mining_speed_multiplier(self, uuid).max(0.0001);
                let required = required / speed;
                if let Some(player) = self.players.get_mut(uuid) {
                    player.mining = Some(MiningState {
                        pos,
                        started: Instant::now(),
                        required,
                    });
                }
            }
            1 => {
                // Cancel digging.
                if let Some(player) = self.players.get_mut(uuid) {
                    player.mining = None;
                }
            }
            2 => {
                // Finish digging.
                if pos == feet {
                    return;
                }
                let current = self.world.get_block(dim, pos.x, pos.y, pos.z);
                if data::is_air(current) || data::block_hardness(current) < 0.0 {
                    return;
                }
                if game_mode == GameMode::Creative.as_i32() {
                    self.break_block(uuid, dim, pos, current, true);
                    return;
                }
                let state = self.players.get_mut(uuid).and_then(|p| p.mining.take());
                let allowed = match state {
                    Some(mining) if mining.pos == pos => {
                        let elapsed = mining.started.elapsed().as_secs_f32();
                        // A small grace period covers network jitter.
                        elapsed + 0.15 >= mining.required
                    }
                    _ => {
                        // Without a recorded dig start only (nearly) instant blocks break.
                        data::block_break_seconds(current, held_id).is_some_and(|r| r <= 0.05)
                    }
                };
                if allowed {
                    self.break_block(uuid, dim, pos, current, false);
                }
            }
            _ => {}
        }
    }

    /// Drops one item or the whole held stack in front of the player (Q key).
    pub fn drop_held_item(&mut self, uuid: &Uuid, whole_stack: bool) {
        let Some((dim, x, y, z, yaw, pitch, slot, stack)) = self.players.get(uuid).map(|p| {
            let slot = (36 + p.held_slot).clamp(0, INVENTORY_SLOTS as i32 - 1) as usize;
            (
                p.dim,
                p.x,
                p.y,
                p.z,
                p.yaw,
                p.pitch,
                slot,
                p.inventory[slot].clone(),
            )
        }) else {
            return;
        };
        if stack.is_empty() {
            return;
        }
        let take = if whole_stack { stack.count } else { 1 };
        let mut dropped = stack.clone();
        dropped.count = take;
        {
            let Some(player) = self.players.get_mut(uuid) else {
                return;
            };
            if player.inventory[slot].count <= take {
                player.inventory[slot] = ItemStack::EMPTY;
            } else {
                player.inventory[slot].count -= take;
            }
            let updated = player.inventory[slot].clone();
            player.send_cb(&cb::SetPlayerInventory {
                slot: slot as i32,
                item: updated,
            });
        }
        let (dx, dy, dz) = crate::projectiles::look_vector(yaw, pitch);
        let ox = x + dx * 0.3;
        let oy = y + 1.5 + dy * 0.3 - 0.2;
        let oz = z + dz * 0.3;
        let jitter_x = (rand::random::<f64>() - 0.5) * 0.04;
        let jitter_z = (rand::random::<f64>() - 0.5) * 0.04;
        self.spawn_item_entity(
            dim,
            ox,
            oy,
            oz,
            dropped,
            dx * 0.3 + jitter_x,
            dy * 0.3 + 0.1,
            dz * 0.3 + jitter_z,
            40,
        );
        self.play_world_sound("entity.item.drop", 7, ox, oy, oz, 0.3, 1.0);
    }

    /// Swaps the held hotbar stack with the offhand slot (F key).
    pub fn swap_with_offhand(&mut self, uuid: &Uuid) {
        let window_open = {
            let Some(player) = self.players.get_mut(uuid) else {
                return;
            };
            let slot = (36 + player.held_slot).clamp(0, INVENTORY_SLOTS as i32 - 1) as usize;
            let offhand = 45usize;
            let held_item = player.inventory[slot].clone();
            player.inventory[slot] = player.inventory[offhand].clone();
            player.inventory[offhand] = held_item;
            let a = player.inventory[slot].clone();
            let b = player.inventory[offhand].clone();
            let window_open = player.open_window.is_some();
            if !window_open {
                player.send_cb(&cb::SetPlayerInventory {
                    slot: slot as i32,
                    item: a,
                });
                player.send_cb(&cb::SetPlayerInventory {
                    slot: offhand as i32,
                    item: b,
                });
            }
            window_open
        };
        if window_open {
            self.send_window_content(uuid);
        }
    }

    /// Breaks a block: drops (survival, when the held tool can harvest it), sound, particles,
    /// the block update, redstone re-evaluation and light updates.
    fn break_block(&mut self, uuid: &Uuid, dim: DimensionKind, pos: BlockPos, state: u16, creative: bool) {
        let name = data::block_name(state);
        if let Some(player) = self.players.get_mut(uuid) {
            player.mining = None;
        }
        self.break_item_frames_on_block(dim, pos);
        self.break_paintings_on_block(dim, pos);
        if name == "chest" || name == "trapped_chest" || name == "barrel" {
            let slots = self.load_chest_slots(dim, pos);
            if let Some(player) = self.players.get_mut(uuid) {
                for stack in slots {
                    if !stack.is_empty() {
                        let _ = containers::insert_item_into_inventory(&mut player.inventory, stack);
                    }
                }
            }
            self.chests.remove(&(dim, pos));
        }
        if name == "furnace" || name == "blast_furnace" || name == "smoker" {
            self.drop_furnace_contents(dim, pos, uuid);
        }
        if name == "brewing_stand" {
            self.drop_brewing_contents(dim, pos, uuid);
        }
        if name == "hopper" {
            self.drop_hopper_contents(dim, pos, uuid);
        }
        if name == "dispenser" || name == "dropper" {
            self.drop_dispenser_contents(dim, pos, uuid);
        }
        if name == "lectern" {
            self.drop_lectern_contents(dim, pos);
        }
        if !creative {
            let held_id = self.players.get(uuid).map_or(0, |p| p.held_item().item_id);
            if data::can_harvest(held_id, name) {
                for drop in data::block_drops(state) {
                    if drop.chance < 1.0 && rand::random::<f32>() > drop.chance {
                        continue;
                    }
                    let count = if drop.max > drop.min {
                        let span = (drop.max - drop.min + 1) as u32;
                        drop.min + (rand::random::<u32>() % span) as i32
                    } else {
                        drop.min
                    };
                    self.spawn_block_drop(dim, pos, drop.item_id, count);
                }
            }
        }
        if self.set_block_and_broadcast(dim, pos, 0, Some(uuid)) {
            // Vanilla block-break particles: level event 2001 with the old block state.
            self.broadcast_level_event(dim, pos, 2001, i32::from(state));
            if let Some(sound) = break_sound(name) {
                self.broadcast_sound(
                    sound,
                    4,
                    pos,
                    0.8,
                    1.0,
                );
            }
            // Coal/diamond/redstone/lapis/emerald ores award experience when mined.
            let xp = match name {
                "coal_ore" | "deepslate_coal_ore" => 1,
                "diamond_ore" | "deepslate_diamond_ore" => 4,
                "emerald_ore" | "deepslate_emerald_ore" => 5,
                "lapis_ore" | "deepslate_lapis_ore" => 3,
                "redstone_ore" | "deepslate_redstone_ore" => 3,
                "nether_quartz_ore" => 2,
                "nether_gold_ore" => 1,
                _ => 0,
            };
            if xp > 0 {
                self.add_experience(uuid, xp);
            }
            // Mining with a damageable tool wears it down by one point.
            if !creative {
                self.damage_held_tool(uuid, 1);
            }
        }
    }

    /// Wears down the held damageable item; breaks it when damage reaches max durability.
    pub fn damage_held_tool(&mut self, uuid: &Uuid, amount: i32) {
        let Some(player) = self.players.get_mut(uuid) else {
            return;
        };
        if player.game_mode == GameMode::Creative.as_i32() {
            return;
        }
        let slot = (36 + player.held_slot).clamp(0, INVENTORY_SLOTS as i32 - 1) as usize;
        let max = data::max_durability(player.inventory[slot].item_id);
        if max <= 0 || player.inventory[slot].is_empty() {
            return;
        }
        player.inventory[slot].damage = player.inventory[slot].damage.saturating_add(amount);
        if player.inventory[slot].damage >= max {
            player.inventory[slot] = ItemStack::EMPTY;
        }
        let updated = player.inventory[slot].clone();
        player.send_cb(&cb::SetPlayerInventory {
            slot: slot as i32,
            item: updated,
        });
    }

    /// Handles a block placement or interaction (`use_item_on`).
    pub fn handle_use_item_on(&mut self, uuid: &Uuid, place: &UseItemOn) {
        let Some((game_mode, held, eye_y, feet, dim, px, pz, yaw, dead)) = self.players.get(uuid).map(|p| {
            (
                p.game_mode,
                p.held_item(),
                p.y + 1.62,
                p.block_position(),
                p.dim,
                p.x,
                p.z,
                p.yaw,
                p.dead,
            )
        }) else {
            return;
        };
        if dead || game_mode == GameMode::Spectator.as_i32() {
            return;
        }
        let dx = f64::from(place.location.x) + 0.5 - px;
        let dy = f64::from(place.location.y) + 0.5 - eye_y;
        let dz = f64::from(place.location.z) + 0.5 - pz;
        if dx * dx + dy * dy + dz * dz > 8.0 * 8.0 {
            return;
        }
        // Item frames attach to the clicked face.
        if let Some(glow) = crate::item_frames::is_item_frame_item(held.item_id) {
            if self.place_item_frame(dim, place.location, place.direction, glow) {
                crate::item_frames::consume_frame_item(self, uuid, game_mode);
            }
            return;
        }
        // Paintings mount on horizontal wall faces.
        if crate::paintings::is_painting_item(held.item_id) {
            if self.place_painting(dim, place.location, place.direction) {
                crate::paintings::consume_painting_item(self, uuid, game_mode);
            }
            return;
        }
        let clicked_state = self
            .world
            .get_block(dim, place.location.x, place.location.y, place.location.z);
        match data::block_name(clicked_state) {
            "crafting_table" => {
                self.open_crafting_table(uuid);
                return;
            }
            "chest" | "trapped_chest" | "barrel" => {
                self.open_chest(uuid, dim, place.location);
                return;
            }
            "furnace" | "blast_furnace" | "smoker" => {
                self.open_furnace(uuid, dim, place.location);
                return;
            }
            "anvil" | "chipped_anvil" | "damaged_anvil" => {
                self.open_anvil(uuid, dim, place.location);
                return;
            }
            "brewing_stand" => {
                self.open_brewing_stand(uuid, dim, place.location);
                return;
            }
            "enchanting_table" => {
                self.open_enchanting_table(uuid, dim, place.location);
                return;
            }
            "hopper" => {
                self.open_hopper(uuid, dim, place.location);
                return;
            }
            "dispenser" | "dropper" => {
                self.open_dispenser(uuid, dim, place.location);
                return;
            }
            "stonecutter" => {
                self.open_stonecutter(uuid, dim, place.location);
                return;
            }
            "smithing_table" => {
                self.open_smithing(uuid, dim, place.location);
                return;
            }
            "grindstone" => {
                self.open_grindstone(uuid, dim, place.location);
                return;
            }
            "cartography_table" => {
                self.open_cartography(uuid, dim, place.location);
                return;
            }
            "loom" => {
                self.open_loom(uuid, dim, place.location);
                return;
            }
            "lectern" => {
                crate::workstations::use_lectern(
                    self,
                    uuid,
                    dim,
                    place.location,
                    &held,
                    game_mode,
                );
                return;
            }
            "beacon" => {
                self.open_beacon(uuid, dim, place.location);
                return;
            }
            name if name.ends_with("_sign") => {
                if crate::signs::interact_sign(self, uuid, dim, place.location, &held, game_mode) {
                    return;
                }
                self.open_sign_editor(uuid, place.location, true);
                return;
            }
            "lever" => {
                let powered = data::state_property(clicked_state, "powered") == Some("true");
                if let Some(new_state) = data::with_state_property(
                    clicked_state,
                    "powered",
                    if powered { "false" } else { "true" },
                ) {
                    self.set_block_and_broadcast(dim, place.location, new_state, Some(uuid));
                    if let Some(sound) = data::sound_id("block.lever.click") {
                        self.broadcast_sound(sound, 4, place.location, 0.5, 1.0);
                    }
                }
                return;
            }
            name if name.ends_with("_button") => {
                crate::redstone::press_button(self, dim, place.location, clicked_state);
                return;
            }
            name if name.ends_with("_door") || name.ends_with("_trapdoor") => {
                crate::redstone::toggle_door(
                    self,
                    dim,
                    place.location,
                    clicked_state,
                    name.ends_with("_door"),
                );
                return;
            }
            "respawn_anchor" => {
                if crate::beds::use_respawn_anchor(
                    self,
                    uuid,
                    dim,
                    place.location,
                    clicked_state,
                    held.clone(),
                    game_mode,
                ) {
                    return;
                }
            }
            name if name.ends_with("_bed") => {
                crate::beds::use_bed(self, uuid, dim, place.location);
                return;
            }
            _ => {}
        }
        // Spawn eggs spawn the matching mob on the clicked or adjacent block.
        if crate::mobs::mob_kind_from_spawn_egg(held.item_id).is_some() {
            self.handle_spawn_egg_on(uuid, dim, place.location, place.direction);
            return;
        }
        // Minecarts and boats are placed by using their item on a block.
        if crate::vehicles::is_vehicle_item(held.item_id) {
            self.handle_vehicle_item_on(uuid, dim, place.location, place.direction);
            return;
        }
        // Bone meal grows the clicked crop, sapling, grass, bamboo, kelp or grass block.
        if data::item_name(held.item_id) == Some("bone_meal") {
            ticking::use_bone_meal(self, uuid, dim, place.location, clicked_state);
            return;
        }
        // Cocoa beans attach to the side of a jungle log.
        if data::item_name(held.item_id) == Some("cocoa_beans") {
            if data::block_name(clicked_state) == "jungle_log" && (2..=5).contains(&place.direction) {
                let (ox, oy, oz) = match place.direction {
                    2 => (0, 0, -1),
                    3 => (0, 0, 1),
                    4 => (-1, 0, 0),
                    _ => (1, 0, 0),
                };
                let target = place.location.offset(ox, oy, oz);
                let existing = self.world.get_block(dim, target.x, target.y, target.z);
                if target.is_packable() && data::is_replaceable(existing) && !data::is_liquid(existing) {
                    let facing = match place.direction {
                        2 => "north",
                        3 => "south",
                        4 => "west",
                        _ => "east",
                    };
                    if let Some(state) =
                        data::state_by_property_pairs("cocoa", &[("age", "0"), ("facing", facing)])
                    {
                        if self.set_block_and_broadcast(dim, target, state, Some(uuid)) {
                            if game_mode != GameMode::Creative.as_i32() {
                                ticking::consume_held_item(self, uuid);
                            }
                            if let Some(sound) = data::sound_id("block.wood.place") {
                                self.broadcast_sound(sound, 4, target, 1.0, 1.0);
                            }
                        }
                    }
                }
            }
            return;
        }
        // Eyes of ender fill End portal frames and activate a completed frame ring.
        if data::item_name(held.item_id) == Some("ender_eye") {
            if data::block_name(clicked_state) == "end_portal_frame"
                && crate::portals::fill_end_portal_frame(self, dim, place.location, clicked_state)
                && game_mode != GameMode::Creative.as_i32()
            {
                ticking::consume_held_item(self, uuid);
            }
            return;
        }
        // Flint and steel ignites TNT or a fire block in the clicked adjacent air cell.
        if data::item_name(held.item_id) == Some("flint_and_steel") {
            if data::block_name(clicked_state) == "tnt" {
                crate::redstone::prime_tnt_at_block(self, dim, place.location, 80);
                if let Some(sound) = data::sound_id("item.flintandsteel.use") {
                    self.broadcast_sound(sound, 4, place.location, 1.0, 1.0);
                }
                return;
            }
            let (ox, oy, oz) = match place.direction {
                0 => (0, -1, 0),
                1 => (0, 1, 0),
                2 => (0, 0, -1),
                3 => (0, 0, 1),
                4 => (-1, 0, 0),
                5 => (1, 0, 0),
                _ => (0, 1, 0),
            };
            let target = if data::is_replaceable(clicked_state) && !data::is_liquid(clicked_state) {
                place.location
            } else {
                place.location.offset(ox, oy, oz)
            };
            let (min_y, max_y) = {
                let info = self.world.info(dim);
                (info.min_y, info.max_y())
            };
            let existing = self.world.get_block(dim, target.x, target.y, target.z);
            if target.is_packable()
                && (min_y..=max_y).contains(&target.y)
                && data::is_air(existing)
            {
                // Fire needs solid ground below or a solid neighbour to cling to.
                let below = self.world.get_block(dim, target.x, target.y - 1, target.z);
                let supported = data::is_solid(below)
                    || [(1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)].iter().any(|&(dx, dy, dz)| {
                        data::is_solid(self.world.get_block(dim, target.x + dx, target.y + dy, target.z + dz))
                    });
                if supported {
                    if let Some(fire) = data::default_state("fire") {
                        if self.set_block_and_broadcast(dim, target, fire, Some(uuid)) {
                            if let Some(sound) = data::sound_id("item.flintandsteel.use") {
                                self.broadcast_sound(sound, 4, target, 1.0, 1.0);
                            }
                        }
                    }
                }
            }
            return;
        }
        // Nether wart is planted on top of soul sand.
        if data::item_name(held.item_id) == Some("nether_wart") {
            if data::block_name(clicked_state) == "soul_sand" {
                let target = place.location.offset(0, 1, 0);
                let head = BlockPos::new(feet.x, feet.y + 1, feet.z);
                let (min_y, max_y) = {
                    let info = self.world.info(dim);
                    (info.min_y, info.max_y())
                };
                let existing = self.world.get_block(dim, target.x, target.y, target.z);
                if target != feet
                    && target != head
                    && target.is_packable()
                    && (min_y..=max_y).contains(&target.y)
                    && data::is_replaceable(existing)
                    && !data::is_liquid(existing)
                {
                    if let Some(state) = data::default_state("nether_wart") {
                        if self.set_block_and_broadcast(dim, target, state, Some(uuid)) {
                            if game_mode != GameMode::Creative.as_i32() {
                                ticking::consume_held_item(self, uuid);
                            }
                            if let Some(sound) = data::sound_id("block.stone.place") {
                                self.broadcast_sound(sound, 4, target, 1.0, 1.0);
                            }
                        }
                    }
                }
            }
            return;
        }
        // Seed items place their crop block; leaves placed by players are persistent.
        let (block_state, crop_soil) = if let Some(crop_name) = ticking::crop_block_for_item(held.item_id) {
            (data::default_state(crop_name).unwrap_or(0), true)
        } else {
            let Some(mut state) = data::block_state_for_item(held.item_id) else {
                return;
            };
            if data::is_air(state) {
                return;
            }
            let state_name = data::block_name(state);
            if state_name.ends_with("_leaves") {
                if let Some(persistent) = data::with_state_property(state, "persistent", "true") {
                    state = persistent;
                }
            }
            if matches!(
                state_name,
                "repeater" | "comparator" | "observer" | "piston" | "sticky_piston"
            ) {
                let facing = crate::beds::bed_facing_for_yaw(yaw);
                if let Some(oriented) = data::with_state_property(state, "facing", facing) {
                    state = oriented;
                }
            }
            // Standing signs face the player (16 rotations).
            if state_name.ends_with("_sign") && !state_name.contains("hanging") {
                let rotation = (((f64::from(yaw) + 180.0) / 22.5).floor() as i32).rem_euclid(16);
                if let Some(oriented) =
                    data::with_state_property(state, "rotation", &rotation.to_string())
                {
                    state = oriented;
                }
            }
            (state, false)
        };
        if block_state == 0 {
            return;
        }
        let (ox, oy, oz) = match place.direction {
            0 => (0, -1, 0),
            1 => (0, 1, 0),
            2 => (0, 0, -1),
            3 => (0, 0, 1),
            4 => (-1, 0, 0),
            5 => (1, 0, 0),
            _ => (0, 1, 0),
        };
        let target = if data::is_replaceable(clicked_state) && !data::is_liquid(clicked_state) {
            place.location
        } else {
            place.location.offset(ox, oy, oz)
        };
        let head = BlockPos::new(feet.x, feet.y + 1, feet.z);
        if target == feet || target == head || !target.is_packable() {
            return;
        }
        let min_y = self.world.info(dim).min_y;
        let max_y = self.world.info(dim).max_y();
        if target.y < min_y || target.y > max_y {
            return;
        }
        let existing = self.world.get_block(dim, target.x, target.y, target.z);
        if !data::is_replaceable(existing) || data::is_liquid(existing) {
            return;
        }
        if crop_soil {
            // Crops only grow on soil; bare dirt/grass is tilled into farmland on planting.
            let soil_pos = BlockPos::new(target.x, target.y - 1, target.z);
            let soil = self.world.get_block(dim, soil_pos.x, soil_pos.y, soil_pos.z);
            let soil_name = data::block_name(soil);
            match soil_name {
                "farmland" => {}
                "dirt" | "grass_block" => {
                    if let Some(farmland) = data::default_state("farmland") {
                        self.set_block_and_broadcast(dim, soil_pos, farmland, Some(uuid));
                    } else {
                        return;
                    }
                }
                _ => return,
            }
        }
        // Beds place a foot half at the target and a head half one block in the facing direction.
        let bed_name = data::block_name(block_state);
        if bed_name.ends_with("_bed") {
            let facing = crate::beds::bed_facing_for_yaw(yaw);
            let (fx, fz) = crate::beds::bed_head_offset(facing);
            let bed_head = target.offset(fx, 0, fz);
            if !bed_head.is_packable()
                || bed_head == feet
                || bed_head == head
                || bed_head.y < min_y
                || bed_head.y > max_y
            {
                return;
            }
            let head_existing = self.world.get_block(dim, bed_head.x, bed_head.y, bed_head.z);
            if !data::is_replaceable(head_existing) || data::is_liquid(head_existing) {
                return;
            }
            let Some(foot_state) = data::state_by_property_pairs(
                bed_name,
                &[("facing", facing), ("occupied", "false"), ("part", "foot")],
            ) else {
                return;
            };
            let Some(head_state) = data::state_by_property_pairs(
                bed_name,
                &[("facing", facing), ("occupied", "false"), ("part", "head")],
            ) else {
                return;
            };
            if !self.set_block_and_broadcast(dim, target, foot_state, Some(uuid)) {
                return;
            }
            if !self.set_block_and_broadcast(dim, bed_head, head_state, Some(uuid)) {
                self.set_block_and_broadcast(dim, target, 0, None);
                return;
            }
            if game_mode != GameMode::Creative.as_i32() {
                ticking::consume_held_item(self, uuid);
            }
            if let Some(sound) = data::sound_id("block.wood.place") {
                self.broadcast_sound(sound, 4, target, 1.0, 1.0);
            }
            return;
        }
        if self.set_block_and_broadcast(dim, target, block_state, Some(uuid)) {
            if game_mode != GameMode::Creative.as_i32() {
                ticking::consume_held_item(self, uuid);
            }
            let placed_name = data::block_name(block_state);
            if placed_name == "hopper" {
                self.ensure_hopper(dim, target);
            }
            if placed_name.ends_with("_sign") {
                self.ensure_sign(dim, target);
            }
            if let Some(sound) = data::sound_id("block.stone.place") {
                self.broadcast_sound(sound, 4, target, 1.0, 1.0);
            }
            // Player-placed leaves are persistent, but still get correct synced distances.
            if data::block_name(block_state).ends_with("_leaves") {
                ticking::refresh_leaf_distances(self, dim, target, 4);
            }
        }
    }

    /// Sets a block (dimension-aware), broadcasts the change to viewers and returns whether
    /// the world changed. Does not run redstone or light updates.
    pub fn apply_block_change(&mut self, dim: DimensionKind, pos: BlockPos, mut state: u16) -> bool {
        let old = self.world.get_block(dim, pos.x, pos.y, pos.z);
        // Breaking a waterlogged block releases its water as a water source.
        if state == 0 && crate::fluids::is_waterlogged_state(old) {
            if let Some(water) = data::default_state("water") {
                state = data::with_state_property(water, "level", "0").unwrap_or(water);
            }
        }
        // Water evaporates instantly in the ultra-warm nether.
        let mut nether_fizz = false;
        if dim == DimensionKind::Nether {
            if data::block_name(state) == "water" {
                state = 0;
                nether_fizz = true;
            } else if data::state_property(state, "waterlogged") == Some("true") {
                if let Some(stripped) = data::with_state_property(state, "waterlogged", "false") {
                    state = stripped;
                }
            }
        }
        if old == state {
            if nether_fizz {
                self.emit_nether_fizz(dim, pos);
            }
            return false;
        }
        if !self.world.set_block(dim, pos.x, pos.y, pos.z, state) {
            return false;
        }
        if nether_fizz {
            self.emit_nether_fizz(dim, pos);
        }
        redstone::broadcast_block_update(self, dim, pos, state);
        let old_name = data::block_name(old);
        let new_name = data::block_name(state);
        // Removing a log schedules nearby leaves for a support check / decay cascade.
        if ticking::is_log_name(old_name) && !ticking::is_log_name(new_name) {
            ticking::refresh_leaf_distances(self, dim, pos, 4);
            self.enqueue_leaves_around(dim, pos, 4);
        }
        // Removing a pumpkin/melon reverts its attached stem to a mature stem.
        ticking::handle_block_removed(self, dim, pos, old_name, new_name);
        // Keep the simulated fire set in sync with the world.
        if new_name == "fire" && old_name != "fire" {
            self.fire_blocks.insert((dim, pos));
        } else if old_name == "fire" && new_name != "fire" {
            self.fire_blocks.remove(&(dim, pos));
        }
        // A freshly placed fire block inside a valid obsidian frame lights a nether portal.
        if new_name == "fire" && old_name != "fire" {
            crate::portals::try_ignite_nether_portal(self, dim, pos);
        }
        // Portals are destroyed when their obsidian frame is broken (and vice versa).
        crate::portals::on_block_changed(self, dim, pos, old, state);
        // Paired bed halves disappear together when either half is removed.
        crate::beds::on_block_changed(self, dim, pos, old, state);
        // Fluid flow, gravity and block support react to name changes and fluid level
        // changes (age-only state changes do not affect neighbours).
        let fluid_level_changed =
            old_name == new_name && matches!(new_name, "water" | "lava") && old != state;
        let waterlogged_changed = data::state_property(old, "waterlogged")
            != data::state_property(state, "waterlogged");
        if old_name != new_name || fluid_level_changed || waterlogged_changed {
            crate::fluids::enqueue_around(self, dim, pos);
        }
        true
    }

    /// Emits the fizz particles/sound when water evaporates in the nether.
    fn emit_nether_fizz(&self, dim: DimensionKind, pos: BlockPos) {
        self.broadcast_level_event(dim, pos, 1503, 0);
        if let Some(sound) = data::sound_id("block.fire.extinguish") {
            self.broadcast_sound(sound, 4, pos, 0.5, 1.0);
        }
    }

    /// Sets a block and runs the side effects: block update broadcast, redstone
    /// re-evaluation and light updates. Returns whether the block changed.
    pub fn set_block_and_broadcast(
        &mut self,
        dim: DimensionKind,
        pos: BlockPos,
        state: u16,
        _actor: Option<&Uuid>,
    ) -> bool {
        let old = self.world.get_block(dim, pos.x, pos.y, pos.z);
        if old == state {
            return false;
        }
        if !self.apply_block_change(dim, pos, state) {
            return false;
        }
        let redstone_changed = redstone::on_block_changed(self, dim, pos);
        // Light only changes where emission or transparency changed, or when the redstone
        // engine switched a torch or lamp.
        let old_light = (data::block_light_emission(old), data::light_opacity(old));
        let new_light = (data::block_light_emission(state), data::light_opacity(state));
        let mut light_positions = Vec::new();
        if old_light != new_light {
            light_positions.push(pos);
        }
        for p in &redstone_changed {
            let s = self.world.get_block(dim, p.x, p.y, p.z);
            let name = data::block_name(s);
            if name.contains("torch") || name == "redstone_lamp" || name == "lava" {
                light_positions.push(*p);
            }
        }
        if !light_positions.is_empty() {
            self.send_light_updates(dim, &light_positions);
        }
        true
    }

    /// Recomputes and broadcasts `update_light` for every tracked chunk touched by
    /// `positions` (and their neighbours).
    pub(crate) fn send_light_updates(&mut self, dim: DimensionKind, positions: &[BlockPos]) {
        let mut chunks: Vec<ChunkPos> = Vec::new();
        for pos in positions {
            let c = ChunkPos::from_block(pos.x, pos.z);
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let cp = ChunkPos::new(c.x + dx, c.z + dz);
                    if !chunks.contains(&cp) {
                        chunks.push(cp);
                    }
                }
            }
        }
        for cp in chunks {
            let watched = self
                .players
                .values()
                .any(|p| p.dim == dim && p.sent_chunks.contains(&cp));
            if !watched {
                continue;
            }
            let encoded = self.world.encode_chunk(dim, cp);
            let light: LightData = encoded.light;
            let packet = encode(&cb::UpdateLight {
                chunk_x: cp.x,
                chunk_z: cp.z,
                sky_light_mask: light.sky_light_mask,
                block_light_mask: light.block_light_mask,
                empty_sky_light_mask: light.empty_sky_light_mask,
                empty_block_light_mask: light.empty_block_light_mask,
                sky_light: light.sky_light,
                block_light: light.block_light,
            });
            for player in self.players.values() {
                if player.dim == dim && player.sent_chunks.contains(&cp) {
                    let _ = player.send(packet.clone());
                }
            }
        }
    }

    /// Sends a level event (particles/sound) to everyone in the dimension tracking the chunk.
    pub fn broadcast_level_event(&self, dim: DimensionKind, pos: BlockPos, event: i32, data: i32) {
        let packet = encode(&cb::LevelEvent {
            event,
            location: pos,
            data,
            global: false,
        });
        let chunk = ChunkPos::from_block(pos.x, pos.z);
        for player in self.players.values() {
            if player.dim == dim && player.sent_chunks.contains(&chunk) {
                let _ = player.send(packet.clone());
            }
        }
    }

    /// Broadcasts a sound effect at a block position.
    pub fn broadcast_sound(&self, sound_id: i32, category: i32, pos: BlockPos, volume: f32, pitch: f32) {
        self.broadcast_sound_at(
            sound_id,
            category,
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
            volume,
            pitch,
        );
    }

    /// Broadcasts a sound effect at exact coordinates to players within 32 blocks.
    pub fn broadcast_sound_at(&self, sound_id: i32, category: i32, x: f64, y: f64, z: f64, volume: f32, pitch: f32) {
        let packet = encode(&cb::SoundEffect {
            sound_id,
            category,
            x,
            y,
            z,
            volume,
            pitch,
            seed: rand::random::<i64>(),
        });
        for player in self.players.values() {
            let dx = player.x - x;
            let dy = player.y - y;
            let dz = player.z - z;
            if dx * dx + dy * dy + dz * dz <= 32.0 * 32.0 {
                let _ = player.send(packet.clone());
            }
        }
    }

    /// Handles `swing` (arm animation) by broadcasting it to nearby players.
    pub fn handle_swing(&mut self, uuid: &Uuid, animation: u8) {
        let Some(player) = self.players.get(uuid) else {
            return;
        };
        let packet = encode(&cb::EntityAnimation {
            entity_id: player.entity_id,
            animation,
        });
        let entity_id = player.entity_id;
        let dim = player.dim;
        for other in self.players.values() {
            if other.uuid != *uuid && other.dim == dim && other.known_entities.contains(&entity_id) {
                let _ = other.send(packet.clone());
            }
        }
    }

    /// Applies damage to a player. Returns whether damage was dealt (creative/spectator and
    /// recently hurt players are immune). Handles death, the death screen and messages.
    pub fn damage_player(&mut self, uuid: &Uuid, amount: f32, kind: DamageKind) -> bool {
        let Some(player) = self.players.get(uuid) else {
            return false;
        };
        if player.dead || amount <= 0.0 || !amount.is_finite() {
            return false;
        }
        let mode = GameMode::from_i32(player.game_mode);
        if mode == GameMode::Creative || mode == GameMode::Spectator {
            return false;
        }
        let now = Instant::now();
        if let Some(last) = player.last_damage {
            if now.saturating_duration_since(last) < Duration::from_millis(400) {
                return false;
            }
        }
        // Fire resistance makes the player immune to fire and lava damage.
        if matches!(kind, DamageKind::Fire | DamageKind::Lava)
            && crate::effects::has_effect(player, crate::effects::FIRE_RESISTANCE).is_some()
        {
            return false;
        }
        let armor_applies = matches!(
            kind,
            DamageKind::Mob(_)
                | DamageKind::Player(_)
                | DamageKind::Explosion(_)
                | DamageKind::Projectile(_)
        );
        let (armor_points, toughness, protection) = if armor_applies {
            let mut ap = 0.0f32;
            let mut tough = 0.0f32;
            let mut prot = 0.0f32;
            for slot in 5..9 {
                let stack = &player.inventory[slot];
                if stack.is_empty() {
                    continue;
                }
                ap += data::armor_points(stack.item_id);
                tough += data::armor_toughness(stack.item_id);
                prot += data::armor_protection_points(stack.item_id, &stack.enchantments);
            }
            (ap, tough, prot)
        } else {
            (0.0, 0.0, 0.0)
        };
        // Resistance reduces most incoming damage by 20% per level.
        let resistance = if matches!(kind, DamageKind::Starve) {
            None
        } else {
            crate::effects::has_effect(player, crate::effects::RESISTANCE)
        };
        let mut amount = if let Some(amp) = resistance {
            amount * (1.0 - 0.2 * f32::from(amp + 1)).max(0.0)
        } else {
            amount
        };
        if armor_points > 0.0 {
            let reduction = (armor_points / 5.0)
                .max(armor_points - 4.0 * amount / (toughness + 8.0))
                .clamp(0.0, 20.0);
            amount *= 1.0 - reduction / 25.0;
            // Enchantment protection (4% per EPF, capped at 80% reduction).
            amount *= (1.0 - protection.min(20.0) * 0.04).max(0.2);
        }
        if amount <= 0.0 {
            return false;
        }
        let name = player.name.clone();
        let entity_id = player.entity_id;
        let yaw = player.yaw;
        let (px, py, pz) = (player.x, player.y, player.z);
        let armor_damage = if armor_applies && armor_points > 0.0 {
            (amount / 4.0).floor().max(1.0) as i32
        } else {
            0
        };
        let (health, food, saturation, dead) = {
            let player = self.players.get_mut(uuid).expect("player checked");
            let mut remaining = amount;
            if matches!(
                kind,
                DamageKind::Mob(_)
                    | DamageKind::Player(_)
                    | DamageKind::Explosion(_)
                    | DamageKind::Projectile(_)
                    | DamageKind::Fire
                    | DamageKind::Lava
                    | DamageKind::Lightning
            ) {
                let absorbed = player.absorption.min(remaining);
                player.absorption -= absorbed;
                remaining -= absorbed;
            }
            player.health = (player.health - remaining).max(0.0);
            player.last_damage = Some(now);
            player.exhaustion = (player.exhaustion + 0.1).clamp(0.0, 40.0);
            if armor_damage > 0 {
                let mut updates: Vec<(usize, ItemStack)> = Vec::new();
                for slot in 5..9 {
                    if player.inventory[slot].is_empty() {
                        continue;
                    }
                    let max = data::max_durability(player.inventory[slot].item_id);
                    if max <= 0 {
                        continue;
                    }
                    player.inventory[slot].damage =
                        player.inventory[slot].damage.saturating_add(armor_damage);
                    if player.inventory[slot].damage >= max {
                        player.inventory[slot] = ItemStack::EMPTY;
                    }
                    updates.push((slot, player.inventory[slot].clone()));
                }
                for (slot, item) in updates {
                    player.send_cb(&cb::SetPlayerInventory {
                        slot: slot as i32,
                        item,
                    });
                }
            }
            let dead = player.health <= 0.0;
            if dead {
                player.dead = true;
                player.health = 0.0;
                player.mining = None;
                player.bow_draw_start = None;
                player.crossbow_load_start = None;
                player.crossbow_loaded = false;
            }
            (player.health, player.food, player.food_saturation, dead)
        };
        self.send_cb_to(
            uuid,
            &cb::UpdateHealth {
                health,
                food,
                food_saturation: saturation,
            },
        );
        self.send_cb_to(
            uuid,
            &cb::HurtAnimation {
                entity_id,
                yaw,
            },
        );
        let hurt_sound = if dead {
            data::sound_id("entity.player.death").or_else(|| data::sound_id("entity.player.hurt"))
        } else {
            data::sound_id("entity.player.hurt").or_else(|| data::sound_id("entity.generic.hurt"))
        };
        if let Some(sound) = hurt_sound {
            self.broadcast_sound_at(sound, 7, px, py + 1.0, pz, 0.8, 1.0);
        }
        if dead {
            let message = match kind {
                DamageKind::Fall => format!("{name} hit the ground too hard"),
                DamageKind::Mob(mob) => format!("{name} was slain by {mob}"),
                DamageKind::Player(killer) => format!("{name} was slain by {killer}"),
                DamageKind::Lightning => format!("{name} was struck by lightning"),
                DamageKind::Explosion(source) => format!("{name} was blown up by {source}"),
                DamageKind::Drown => format!("{name} drowned"),
                DamageKind::Magic => format!("{name} was killed by magic"),
                DamageKind::Wither => format!("{name} withered away"),
                DamageKind::Poison => format!("{name} was poisoned"),
                DamageKind::Fire => format!("{name} burned to death"),
                DamageKind::Lava => format!("{name} tried to swim in lava"),
                DamageKind::Starve => format!("{name} starved to death"),
                DamageKind::Projectile(source) => format!("{name} was shot by {source}"),
                DamageKind::Generic => format!("{name} died"),
            };
            {
                let player = self.players.get_mut(uuid).expect("player checked");
                if let Some(window) = player.open_window.take() {
                    player.send_cb(&cb::CloseContainer {
                        window_id: window.window_id,
                    });
                    containers::close_window_into(&mut self.chests, &mut player.inventory, &mut player.cursor, Some(window));
                }
                player.send_cb(&cb::PlayerCombatKill {
                    player_id: entity_id,
                    message: text::colored_text_nbt(&message, "red"),
                });
            }
            self.drop_player_inventory(uuid);
            self.broadcast_system_message(&message, Some("red"));
            info!(player = %name, "died: {}", message);
        }
        true
    }

    /// Handles `attack` (left click on an entity): melee combat against players and mobs.
    pub fn handle_attack(&mut self, uuid: &Uuid, target_entity: i32) {
        let Some(attacker) = self.players.get(uuid) else {
            return;
        };
        if attacker.dead {
            return;
        }
        let mode = GameMode::from_i32(attacker.game_mode);
        if mode == GameMode::Spectator {
            return;
        }
        let dim = attacker.dim;
        let (ax, ay, az) = (attacker.x, attacker.y + 1.62, attacker.z);
        let held_id = attacker.held_item().item_id;
        let attacker_name = attacker.name.clone();
        let attacker_uuid = attacker.uuid;
        let now = Instant::now();
        // Attack cooldown: at least a quarter second between swings; damage scales to full
        // strength after 0.625 seconds (vanilla attack speed for swords).
        let since = attacker
            .last_attack
            .map_or(ATTACK_COOLDOWN, |t| now.saturating_duration_since(t));
        if since < Duration::from_millis(250) {
            return;
        }
        let strength = (since.as_secs_f32() / ATTACK_COOLDOWN.as_secs_f32()).clamp(0.2, 1.0);
        let mut damage = data::item_attack_damage(held_id) * strength;
        if let Some(amp) = crate::effects::has_effect(attacker, crate::effects::STRENGTH) {
            damage += 3.0 * f32::from(amp + 1);
        }
        if let Some(amp) = crate::effects::has_effect(attacker, crate::effects::WEAKNESS) {
            damage = (damage - 4.0 * f32::from(amp + 1)).max(0.0);
        }
        // Critical hits while falling deal 50% extra damage.
        let falling = !attacker.on_ground
            && attacker.y < attacker.peak_y
            && !attacker.in_water
            && !attacker.in_lava;
        if falling {
            damage *= 1.5;
        }
        if let Some(player) = self.players.get_mut(uuid) {
            player.last_attack = Some(now);
        }
        // A painting?
        if let Some(painting) = self.paintings.get(&target_entity).cloned() {
            if painting.dim == dim {
                let dx = painting.x - ax;
                let dy = painting.y - ay;
                let dz = painting.z - az;
                if dx * dx + dy * dy + dz * dz <= 4.5 * 4.5 {
                    self.break_painting(target_entity);
                }
            }
            return;
        }
        // A vehicle?
        if let Some(vehicle) = self.vehicles.get(&target_entity).cloned() {
            if vehicle.dim == dim {
                let dx = vehicle.x - ax;
                let dy = (vehicle.y + 0.5) - ay;
                let dz = vehicle.z - az;
                if dx * dx + dy * dy + dz * dz <= 4.5 * 4.5 {
                    self.break_vehicle(target_entity);
                }
            }
            return;
        }
        // An item frame?
        if let Some(frame) = self.item_frames.get(&target_entity).cloned() {
            if frame.dim == dim {
                let dx = frame.x - ax;
                let dy = frame.y - ay;
                let dz = frame.z - az;
                if dx * dx + dy * dy + dz * dz <= 4.5 * 4.5 {
                    self.break_item_frame(target_entity);
                }
            }
            return;
        }
        // Another player?
        let target_player = self
            .players
            .values()
            .find(|p| p.entity_id == target_entity && p.uuid != attacker_uuid)
            .map(|p| (p.uuid, p.dim, p.x, p.y, p.z, p.dead));
        if let Some((target_uuid, target_dim, tx, ty, tz, dead)) = target_player {
            if target_dim == dim && !dead {
                let dx = tx - ax;
                let dy = (ty + 1.0) - ay;
                let dz = tz - az;
                if dx * dx + dy * dy + dz * dz <= 4.5 * 4.5 {
                    self.damage_player(&target_uuid, damage, DamageKind::Player(attacker_name));
                    self.knockback_player(&target_uuid, dx, dz, 0.4);
                    self.damage_held_tool(uuid, 1);
                    crate::survival::add_exhaustion(self, uuid, 0.1);
                    self.play_attack_sound(falling, strength, ax, ay, az);
                }
            }
            return;
        }
        // A mob?
        let target_mob = self
            .mobs
            .get(&target_entity)
            .map(|m| (m.dim, m.x, m.y + 0.9, m.z));
        if let Some((mob_dim, mx, my, mz)) = target_mob {
            if mob_dim == dim {
                let dx = mx - ax;
                let dy = my - ay;
                let dz = mz - az;
                if dx * dx + dy * dy + dz * dz <= 4.5 * 4.5 {
                    self.knockback_mob(target_entity, dx, dz, 0.4);
                    self.damage_mob(target_entity, damage, &attacker_name);
                    self.damage_held_tool(uuid, 1);
                    crate::survival::add_exhaustion(self, uuid, 0.1);
                    self.play_attack_sound(falling, strength, ax, ay, az);
                }
            }
        }
    }

    /// Plays the vanilla melee attack sound (crit / strong / weak) at the attacker.
    fn play_attack_sound(&self, falling: bool, strength: f32, x: f64, y: f64, z: f64) {
        let name = if falling {
            "entity.player.attack.crit"
        } else if strength > 0.9 {
            "entity.player.attack.strong"
        } else {
            "entity.player.attack.weak"
        };
        if let Some(sound) = data::sound_id(name) {
            self.broadcast_sound_at(sound, 7, x, y, z, 1.0, 1.0);
        }
    }

    /// Handles `window_click` (container/crafting slot interaction).
    pub fn handle_click(&mut self, uuid: &Uuid, click: &WindowClick) {
        self.handle_window_click(uuid, click);
    }

    /// Handles `client_command` action 0 (perform respawn).
    pub fn handle_respawn(&mut self, uuid: &Uuid) {
        let Some((dead, dim)) = self.players.get(uuid).map(|p| (p.dead, p.dim)) else {
            return;
        };
        if dead && crate::beds::consume_respawn_point(self, uuid) {
            return;
        }
        let target = if dead { DimensionKind::Overworld } else { dim };
        self.change_dimension(uuid, target, dead);
    }

    /// Moves a player to `target` (optionally respawning them at full health): closes
    /// containers, resets chunk streaming and synchronises dimension, health and inventory.
    pub fn change_dimension(&mut self, uuid: &Uuid, target: DimensionKind, respawn: bool) {
        let (x, y, z) = self.world.arrival_position(target);
        self.change_dimension_to(uuid, target, x, y, z, respawn);
    }

    /// Moves a player to `target` at an explicit position (used by portal travel).
    pub fn change_dimension_to(
        &mut self,
        uuid: &Uuid,
        target: DimensionKind,
        x: f64,
        y: f64,
        z: f64,
        respawn: bool,
    ) {
        let Some((game_mode, old_dim)) = self.players.get(uuid).map(|p| (p.game_mode, p.dim)) else {
            return;
        };
        let pending_chest = {
            let Some(player) = self.players.get_mut(uuid) else {
                return;
            };
            if let Some(window) = player.open_window.take() {
                player.send_cb(&cb::CloseContainer {
                    window_id: window.window_id,
                });
                containers::close_window_into(&mut self.chests, &mut player.inventory, &mut player.cursor, Some(window))
            } else {
                None
            }
        };
        if let Some((cdim, cpos, slots)) = pending_chest {
            self.store_chest_slots(cdim, cpos, &slots);
        }
        // Entering the End for the first time creates the arrival platform and exit portal.
        if target == DimensionKind::End && old_dim != target {
            crate::portals::ensure_end_exit_portal(self);
        }
        if respawn {
            crate::effects::clear_effects(self, uuid);
        }
        let world_state = self.world_state(target, game_mode);
        let clocks = self.full_clock_updates();
        let game_time = self.world.game_time;
        let Some(player) = self.players.get_mut(uuid) else {
            return;
        };
        let old_chunks: Vec<ChunkPos> = player.sent_chunks.drain().collect();
        if old_dim != target {
            for pos in &old_chunks {
                player.send_cb(&cb::ForgetLevelChunk {
                    chunk_x: pos.x,
                    chunk_z: pos.z,
                });
            }
        }
        // The client recreates its level on both dimension changes and respawns, so all
        // tracked entities must be forgotten server-side and sent again on the next tick.
        if old_dim != target || respawn {
            let known: Vec<i32> = player.known_entities.drain().collect();
            if old_dim != target && !known.is_empty() {
                player.send_cb(&cb::RemoveEntities { entity_ids: known });
            }
        }
        player.dim = target;
        player.x = x;
        player.y = y;
        player.z = z;
        player.teleport_id = player.teleport_id.wrapping_add(1);
        let tid = player.teleport_id;
        player.center = None;
        player.batch_in_flight = false;
        player.chunks_per_tick = 0.0;
        player.mining = None;
        player.fall_start_y = y;
        player.peak_y = y;
        player.was_on_ground = true;
        player.in_water = false;
        player.in_lava = false;
        player.head_underwater = false;
        player.drown_ticks = 0;
        player.portal_ticks = 0;
        if old_dim != target {
            player.portal_cooldown = crate::portals::PORTAL_COOLDOWN;
        }
        if respawn {
            player.dead = false;
            player.health = 20.0;
            player.food = 20;
            player.food_saturation = 5.0;
            player.exhaustion = 0.0;
            player.food_tick = 0;
            player.absorption = 0.0;
            player.burn_ticks = 0;
            player.last_damage = None;
            player.bow_draw_start = None;
            player.crossbow_load_start = None;
            player.crossbow_loaded = false;
        }
        let (health, food, saturation) = (player.health, player.food, player.food_saturation);
        let entity_id = player.entity_id;
        let (yaw, pitch) = (player.yaw, player.pitch);
        player.send_cb(&cb::Respawn {
            world: world_state,
            copy_metadata: 0,
        });
        // The client keeps showing the "Loading terrain" screen after a respawn or
        // dimension change until it receives GameEvent 13 followed by the chunk the
        // player stands in.
        player.send_cb(&cb::GameEvent {
            reason: cb::GameEvent::LEVEL_CHUNKS_LOAD_START,
            value: 0.0,
        });
        player.send_cb(&cb::UpdateTime {
            game_time,
            clock_updates: clocks,
        });
        player.send_cb(&cb::UpdateHealth {
            health,
            food,
            food_saturation: saturation,
        });
        player.send_cb(&cb::PlayerPosition {
            teleport_id: tid,
            x,
            y,
            z,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            yaw,
            pitch,
            flags: 0,
        });
        let items = player.inventory.to_vec();
        let cursor = player.cursor.clone();
        player.send_cb(&cb::SetCursorItem { item: cursor.clone() });
        player.send_cb(&cb::ContainerSetContent {
            window_id: 0,
            state_id: 0,
            items,
            carried: cursor,
        });
        player.send_cb(&cb::SetExperience {
            bar: player.experience_progress,
            level: player.experience_level,
            total: player.experience_total,
        });
        if respawn || old_dim != target {
            let remove = encode(&cb::RemoveEntities {
                entity_ids: vec![entity_id],
            });
            for other in self.players.values_mut() {
                if other.uuid != *uuid && other.known_entities.remove(&entity_id) {
                    let _ = other.send(remove.clone());
                }
            }
        } else {
            let teleport = encode(&cb::EntityTeleport {
                entity_id,
                x,
                y,
                z,
                dx: 0.0,
                dy: 0.0,
                dz: 0.0,
                yaw,
                pitch,
                flags: 0,
                on_ground: true,
            });
            for other in self.players.values() {
                if other.uuid != *uuid && other.dim == target && other.known_entities.contains(&entity_id) {
                    let _ = other.send(teleport.clone());
                }
            }
        }
        crate::effects::send_all_effects(self, uuid);
    }

    /// Teleports a player to another dimension at its arrival point (used by `/dimension`).
    pub fn teleport_dimension(&mut self, uuid: &Uuid, target: DimensionKind) -> bool {
        if !self.players.contains_key(uuid) {
            return false;
        }
        self.change_dimension(uuid, target, false);
        true
    }

    /// Teleports a player within their current dimension (used by commands).
    pub fn teleport_player(&mut self, uuid: &Uuid, x: f64, y: f64, z: f64) {
        let Some(player) = self.players.get_mut(uuid) else {
            return;
        };
        player.x = x;
        player.y = y;
        player.z = z;
        player.fall_start_y = y;
        player.peak_y = y;
        player.was_on_ground = true;
        player.mining = None;
        player.teleport_id = player.teleport_id.wrapping_add(1);
        let tid = player.teleport_id;
        let (yaw, pitch) = (player.yaw, player.pitch);
        let entity_id = player.entity_id;
        let dim = player.dim;
        player.send_cb(&cb::PlayerPosition {
            teleport_id: tid,
            x,
            y,
            z,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            yaw,
            pitch,
            flags: 0,
        });
        let packet = encode(&cb::EntityTeleport {
            entity_id,
            x,
            y,
            z,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            yaw,
            pitch,
            flags: 0,
            on_ground: true,
        });
        for other in self.players.values() {
            if other.uuid != *uuid && other.dim == dim && other.known_entities.contains(&entity_id) {
                let _ = other.send(packet.clone());
            }
        }
    }

    /// Changes a player's game mode and broadcasts the change.
    pub fn set_game_mode(&mut self, uuid: &Uuid, mode: GameMode) {
        let Some(player) = self.players.get_mut(uuid) else {
            return;
        };
        player.game_mode = mode.as_i32();
        player.send_cb(&cb::PlayerAbilities {
            flags: mode.abilities_flags(),
            flying_speed: 0.05,
            walking_speed: 0.1,
        });
        player.send_cb(&cb::GameEvent {
            reason: cb::GameEvent::CHANGE_GAME_MODE,
            value: mode.as_i32() as f32,
        });
        let info = encode(&cb::PlayerInfoUpdate::update_game_mode(*uuid, mode.as_i32()));
        self.broadcast(&info);
    }

    /// Sets the world time and broadcasts it with clock updates.
    pub fn set_time(&mut self, day_time: i64, game_time: Option<i64>) {
        self.world.day_time = day_time;
        if let Some(game_time) = game_time {
            self.world.game_time = game_time;
        }
        let clocks = self.full_clock_updates();
        let packet = encode(&cb::UpdateTime {
            game_time: self.world.game_time,
            clock_updates: clocks,
        });
        self.broadcast(&packet);
    }

    /// Flushes runtime block-entity caches (chests and furnaces) into their chunks.
    pub fn flush_block_entities(&mut self) {
        self.flush_chest_cache();
        let furnaces: Vec<(DimensionKind, BlockPos, crate::furnace::FurnaceState)> = self
            .furnaces
            .iter()
            .map(|((dim, pos), state)| (*dim, *pos, state.clone()))
            .collect();
        for (dim, pos, state) in furnaces {
            self.store_furnace(dim, pos, &state);
        }
        let brewing: Vec<(DimensionKind, BlockPos, crate::brewing::BrewingState)> = self
            .brewing
            .iter()
            .map(|((dim, pos), state)| (*dim, *pos, state.clone()))
            .collect();
        for (dim, pos, state) in brewing {
            let nbt = crate::brewing::brewing_nbt(pos, &state);
            self.world.set_block_entity(dim, "brewing_stand", nbt);
        }
        let hoppers: Vec<(DimensionKind, BlockPos, crate::hopper::HopperState)> = self
            .hoppers
            .iter()
            .map(|((dim, pos), state)| (*dim, *pos, state.clone()))
            .collect();
        for (dim, pos, state) in hoppers {
            let nbt = crate::hopper::hopper_nbt(pos, &state);
            self.world.set_block_entity(dim, "hopper", nbt);
        }
        let dispensers: Vec<(DimensionKind, BlockPos, crate::dispenser::DispenserState)> = self
            .dispensers
            .iter()
            .map(|((dim, pos), state)| (*dim, *pos, state.clone()))
            .collect();
        for (dim, pos, state) in dispensers {
            self.store_dispenser(dim, pos, &state);
        }
    }

    /// Saves dirty chunks and metadata.
    pub fn save_world(&mut self) -> Result<usize, String> {
        self.flush_block_entities();
        self.world.save_all().map_err(|e| e.to_string())
    }
}

/// Picks a fitting block-break sound for a block name.
fn break_sound(block: &str) -> Option<i32> {
    let candidates: &[&str] = if block.contains("log")
        || block.contains("planks")
        || block.contains("crafting_table")
        || block.contains("chest")
    {
        &["block.wood.break", "block.stone.break"]
    } else if block.contains("dirt")
        || block.contains("grass")
        || block.contains("sand")
        || block.contains("gravel")
    {
        &["block.gravel.break", "block.grass.break", "block.stone.break"]
    } else if block.contains("glass") {
        &["block.glass.break", "block.stone.break"]
    } else {
        &["block.stone.break"]
    };
    candidates.iter().find_map(|name| data::sound_id(name))
}

fn map_chunk_packet(pos: ChunkPos, encoded: EncodedChunk) -> RawPacket {
    let light = encoded.light;
    encode(&cb::MapChunk {
        x: pos.x,
        z: pos.z,
        heightmaps: encoded.heightmaps,
        chunk_data: encoded.chunk_data,
        block_entities: encoded
            .block_entities
            .into_iter()
            .map(|be| cb::BlockEntityInfo {
                local_x: be.local_x,
                local_z: be.local_z,
                y: be.y,
                block_entity_type: be.type_id,
                nbt: be.nbt,
            })
            .collect(),
        sky_light_mask: light.sky_light_mask,
        block_light_mask: light.block_light_mask,
        empty_sky_light_mask: light.empty_sky_light_mask,
        empty_block_light_mask: light.empty_block_light_mask,
        sky_light: light.sky_light,
        block_light: light.block_light,
    })
}

/// Advances chunk streaming for one player: updates the view centre, unloads distant
/// chunks and sends the next chunk batch when the previous one was acknowledged.
fn stream_chunks(world: &mut World, player: &mut Player, now: Instant) {
    let dim = player.dim;
    let center = ChunkPos::from_block(player.x.floor() as i32, player.z.floor() as i32);
    if player.center != Some(center) {
        player.center = Some(center);
        player.send_cb(&cb::SetCenterChunk {
            chunk_x: center.x,
            chunk_z: center.z,
        });
        let limit = player.view_distance + 1;
        let mut drop = Vec::new();
        for &pos in &player.sent_chunks {
            if (pos.x - center.x).abs() > limit || (pos.z - center.z).abs() > limit {
                drop.push(pos);
            }
        }
        for pos in drop {
            player.sent_chunks.remove(&pos);
            player.send_cb(&cb::ForgetLevelChunk {
                chunk_x: pos.x,
                chunk_z: pos.z,
            });
        }
    }

    if player.batch_in_flight {
        if now < player.batch_deadline {
            return;
        }
        player.batch_in_flight = false;
    }

    let vd = player.view_distance;
    let radius_sq = (f64::from(vd) + 0.5) * (f64::from(vd) + 0.5);
    let mut missing: Vec<(i64, ChunkPos)> = Vec::new();
    for dz in -vd..=vd {
        for dx in -vd..=vd {
            let d2 = i64::from(dx * dx + dz * dz);
            if d2 as f64 > radius_sq {
                continue;
            }
            let pos = ChunkPos::new(center.x + dx, center.z + dz);
            if !player.sent_chunks.contains(&pos) {
                missing.push((d2, pos));
            }
        }
    }
    if missing.is_empty() {
        return;
    }
    missing.sort_unstable_by_key(|(d, p)| (*d, p.x, p.z));
    let budget = if player.chunks_per_tick > 0.0 {
        player.chunks_per_tick.clamp(1.0, 64.0).round() as usize
    } else {
        DEFAULT_CHUNKS_PER_TICK as usize
    };
    let take = missing.len().min(budget.max(1));
    let batch: Vec<ChunkPos> = missing.into_iter().take(take).map(|(_, p)| p).collect();

    player.send_cb(&cb::ChunkBatchStart);
    let mut sent = 0;
    for pos in &batch {
        let encoded = world.encode_chunk(dim, *pos);
        let packet = map_chunk_packet(*pos, encoded);
        if !player.send(packet) {
            break;
        }
        player.sent_chunks.insert(*pos);
        sent += 1;
    }
    if sent == 0 {
        return;
    }
    player.send_cb(&cb::ChunkBatchFinished { batch_size: sent as i32 });
    player.batch_in_flight = true;
    player.batch_deadline = now + BATCH_ACK_TIMEOUT;
}

/// Context shared by every connection and the tick task.
pub struct Server {
    pub config: Arc<Config>,
    pub game: Mutex<Game>,
    pub started: Instant,
    pub keys: Option<Arc<LoginKeys>>,
    pub session: SessionClient,
    pub shutdown_tx: watch::Sender<bool>,
    pub icon_base64: Option<String>,
    pub motd_json: serde_json::Value,
    pub motd_nbt: Vec<u8>,
    pub brand_payload: Vec<u8>,
    pub commands: cb::DeclareCommands,
    pub tab_header: Option<Vec<u8>>,
    pub tab_footer: Option<Vec<u8>>,
    pub world_dir: PathBuf,
}

impl Server {
    /// Opens the world, prepares static payloads and returns the shared server state.
    pub fn new(config: Config) -> Result<Arc<Self>, String> {
        config.validate().map_err(|e| e.to_string())?;
        let config = Arc::new(config);
        let world_dir = PathBuf::from(&config.world);
        let world_options = mcs_world::WorldOptions {
            generator: mcs_world::GeneratorKind::parse(&config.level_type)
                .unwrap_or(mcs_world::GeneratorKind::Noise),
            seed: config.seed,
            region_compression: mcs_world::RegionCompression::parse(&config.region_compression)
                .unwrap_or(mcs_world::RegionCompression::Zlib),
        };
        let world = World::open_with(&world_dir, world_options)
            .map_err(|e| format!("failed to open world {:?}: {e}", world_dir))?;
        let game = Game::new(world, &world_dir, config.as_ref());

        let keys = if config.online_mode {
            Some(Arc::new(LoginKeys::generate().map_err(|e| e.to_string())?))
        } else {
            None
        };
        let motd_json = text::legacy_to_json(&config.motd);
        let motd_nbt = text::legacy_to_nbt(&config.motd);
        let mut brand = Writer::new();
        brand.write_string(&config.brand);
        let brand_payload = brand.into_bytes().to_vec();
        let commands = commands::build_command_tree();

        let icon_base64 = if config.server_icon.is_empty() {
            None
        } else {
            match fs::read(&config.server_icon) {
                Ok(bytes) => {
                    use base64::Engine as _;
                    Some(format!(
                        "data:image/png;base64,{}",
                        base64::engine::general_purpose::STANDARD.encode(bytes)
                    ))
                }
                Err(e) => {
                    warn!(path = %config.server_icon, error = %e, "failed to read server icon");
                    None
                }
            }
        };

        let tab_header = if config.tab_header.is_empty() {
            None
        } else {
            Some(text::legacy_to_nbt(&config.tab_header))
        };
        let tab_footer = if config.tab_footer.is_empty() {
            None
        } else {
            Some(text::legacy_to_nbt(&config.tab_footer))
        };

        let session = SessionClient::new().with_base_url(config.session_server.clone());
        let (shutdown_tx, _) = watch::channel(false);
        Ok(Arc::new(Server {
            config,
            game: Mutex::new(game),
            started: Instant::now(),
            keys,
            session,
            shutdown_tx,
            icon_base64,
            motd_json,
            motd_nbt,
            brand_payload,
            commands,
            tab_header,
            tab_footer,
            world_dir,
        }))
    }

    /// Runs one game tick: time, keep-alives, chunk streaming, entity tracking, autosave.
    pub fn tick(self: &Arc<Self>) {
        let now = Instant::now();
        let mut game = self.game.lock().unwrap_or_else(|e| e.into_inner());
        game.tick += 1;
        game.world.game_time += 1;
        game.world.day_time += 1;

        // --- Weather cycle, snow accumulation/melting, random block ticks, leaf decay ---
        game.advance_weather();
        if game.tick % ticking::WEATHER_SWEEP_INTERVAL == 0 {
            ticking::weather_sweep(&mut game);
        }
        ticking::random_tick_pass(&mut game);
        game.process_pending_leaf_checks();
        ticking::tick_lightning_pass(&mut game);
        ticking::tick_fire(&mut game);
        crate::fluids::tick_block_updates(&mut game);
        crate::fluids::tick_water_entities(&mut game);
        crate::portals::tick_portals(&mut game);
        crate::effects::tick_effects(&mut game);
        crate::survival::tick_survival(&mut game);
        crate::redstone::tick_redstone(&mut game);
        game.tick_furnaces();
        game.tick_brewing();
        game.tick_hoppers();
        game.tick_beacons();
        // Localized thunder levels can change as players cross storm cells over time.
        if game.tick % 5 == 0 {
            let seed = game.world.seed();
            let game_time = game.world.game_time;
            let active = game.world.raining && game.world.thundering;
            for player in game.players.values_mut() {
                let level = if active
                    && player.dim == DimensionKind::Overworld
                    && ticking::thunder_cell_active(seed, game_time, player.x, player.z)
                {
                    1.0
                } else {
                    0.0
                };
                Game::send_local_thunder(player, level);
            }
        }

        if game.tick % 20 == 0 {
            let packet = encode(&cb::UpdateTime {
                game_time: game.world.game_time,
                clock_updates: Vec::new(),
            });
            game.broadcast(&packet);
        }

        // --- Mobs: AI tick, periodic spawning and tracking snapshots ---
        game.tick_mobs();
        game.tick_vehicles();
        game.tick_item_entities();
        game.tick_projectiles();
        if game.tick % 20 == 0 {
            game.try_spawn_mobs();
        }
        let mob_snapshots = game.mob_snapshots();
        let item_snapshots = game.item_snapshots();
        let projectile_snapshots = game.projectile_snapshots();
        let frame_snapshots = game.item_frame_snapshots();
        let painting_snapshots = game.painting_snapshots();
        let vehicle_snapshots = game.vehicle_snapshots();

        let snapshots: Vec<PlayerSnapshot> = game.players.values().map(Game::snapshot_of).collect();
        let uuids: Vec<Uuid> = game.players.keys().copied().collect();
        let range_sq = self.config.entity_view_distance * self.config.entity_view_distance;

        for uuid in uuids {
            let Some(mut player) = game.players.remove(&uuid) else {
                continue;
            };

            // --- Keep-alive ---
            if let Some(sent) = player.keepalive_sent {
                if now.duration_since(sent) > KEEPALIVE_TIMEOUT {
                    let packet = player.kick_packet("Timed out");
                    let _ = player.send(packet);
                    player.cancel.cancel();
                    game.players.insert(uuid, player);
                    game.remove_player(&uuid);
                    continue;
                }
            } else if now.duration_since(player.last_keepalive_ok) >= KEEPALIVE_INTERVAL {
                let id = game.next_keepalive;
                game.next_keepalive += 1;
                player.keepalive_id = id;
                player.keepalive_sent = Some(now);
                player.last_keepalive_ok = now;
                player.send_cb(&cb::KeepAlive { id });
            }

            // --- Chunk streaming ---
            stream_chunks(&mut game.world, &mut player, now);

            // --- Entity tracking ---
            for snap in &snapshots {
                if snap.uuid == uuid {
                    continue;
                }
                let dx = snap.x - player.x;
                let dy = snap.y - player.y;
                let dz = snap.z - player.z;
                let visible = snap.dim == player.dim && dx * dx + dy * dy + dz * dz <= range_sq;
                if visible && !player.known_entities.contains(&snap.entity_id) {
                    player.known_entities.insert(snap.entity_id);
                    player.send_cb(&cb::AddEntity {
                        entity_id: snap.entity_id,
                        uuid: snap.uuid,
                        entity_type: data::entity_type_id("player").unwrap_or(155),
                        x: snap.x,
                        y: snap.y,
                        z: snap.z,
                        pitch: (snap.pitch * 256.0 / 360.0).floor() as i8,
                        yaw: (snap.yaw * 256.0 / 360.0).floor() as i8,
                        head_pitch: (snap.yaw * 256.0 / 360.0).floor() as i8,
                        data: 0,
                    });
                    player.send_cb(&cb::EntityMetadata::health(snap.entity_id, 20.0));
                    player.send_cb(&cb::EntityMetadata::skin_parts(snap.entity_id, snap.skin_parts));
                    player.send_cb(&cb::UpdateAttributes {
                        entity_id: snap.entity_id,
                        properties: vec![
                            (data::attribute_id("max_health").unwrap_or(19), 20.0),
                            (data::attribute_id("movement_speed").unwrap_or(22), 0.1),
                        ],
                    });
                } else if !visible && player.known_entities.remove(&snap.entity_id) {
                    player.send_cb(&cb::RemoveEntities {
                        entity_ids: vec![snap.entity_id],
                    });
                }
            }

            // --- Mob tracking ---
            for mob in &mob_snapshots {
                let dx = mob.x - player.x;
                let dy = mob.y - player.y;
                let dz = mob.z - player.z;
                let visible = mob.dim == player.dim && dx * dx + dy * dy + dz * dz <= range_sq;
                if visible && !player.known_entities.contains(&mob.id) {
                    player.known_entities.insert(mob.id);
                    let yaw8 = crate::mobs::angle_byte(mob.yaw);
                    let head8 = crate::mobs::angle_byte(mob.head_yaw);
                    player.send_cb(&cb::AddEntity {
                        entity_id: mob.id,
                        uuid: mob.uuid,
                        entity_type: mob.kind.entity_type(),
                        x: mob.x,
                        y: mob.y,
                        z: mob.z,
                        pitch: 0,
                        yaw: yaw8,
                        head_pitch: head8,
                        data: 0,
                    });
                    player.send_cb(&cb::EntityMetadata::health(mob.id, mob.health));
                    player.send_cb(&cb::UpdateAttributes {
                        entity_id: mob.id,
                        properties: vec![
                            (
                                data::attribute_id("max_health").unwrap_or(19),
                                f64::from(mob.kind.max_health()),
                            ),
                            (
                                data::attribute_id("movement_speed").unwrap_or(22),
                                mob.kind.speed(),
                            ),
                        ],
                    });
                    // Held items (e.g. the skeleton's bow) are synchronized separately.
                    if let Some(item_name) = mob.kind.main_hand_item() {
                        if let Some(item_id) = data::item_id(item_name) {
                            player.send_cb(&cb::EntityEquipment {
                                entity_id: mob.id,
                                equipments: vec![(0, ItemStack::new(item_id, 1))],
                            });
                        }
                    }
                } else if !visible && player.known_entities.remove(&mob.id) {
                    player.send_cb(&cb::RemoveEntities {
                        entity_ids: vec![mob.id],
                    });
                }
            }

            // --- Dropped item tracking ---
            for item in &item_snapshots {
                let dx = item.x - player.x;
                let dy = item.y - player.y;
                let dz = item.z - player.z;
                let visible = item.dim == player.dim && dx * dx + dy * dy + dz * dz <= range_sq;
                if visible && !player.known_entities.contains(&item.id) {
                    player.known_entities.insert(item.id);
                    player.send_cb(&cb::AddEntity {
                        entity_id: item.id,
                        uuid: item.uuid,
                        entity_type: data::entity_type_id("item").unwrap_or(71),
                        x: item.x,
                        y: item.y,
                        z: item.z,
                        pitch: 0,
                        yaw: 0,
                        head_pitch: 0,
                        data: 0,
                    });
                    player.send_cb(&cb::EntityMetadata::item_stack(item.id, &item.stack));
                } else if !visible && player.known_entities.remove(&item.id) {
                    player.send_cb(&cb::RemoveEntities {
                        entity_ids: vec![item.id],
                    });
                }
            }

            // --- Projectile tracking ---
            for proj in &projectile_snapshots {
                let dx = proj.x - player.x;
                let dy = proj.y - player.y;
                let dz = proj.z - player.z;
                let visible = proj.dim == player.dim && dx * dx + dy * dy + dz * dz <= range_sq;
                if visible && !player.known_entities.contains(&proj.id) {
                    player.known_entities.insert(proj.id);
                    player.send_cb(&cb::AddEntity {
                        entity_id: proj.id,
                        uuid: proj.uuid,
                        entity_type: data::entity_type_id(proj.kind.entity_name()).unwrap_or(6),
                        x: proj.x,
                        y: proj.y,
                        z: proj.z,
                        pitch: 0,
                        yaw: 0,
                        head_pitch: 0,
                        data: 0,
                    });
                    if proj.kind.is_arrow() {
                        player.send_cb(&cb::EntityMetadata::arrow_flags(
                            proj.id,
                            if proj.crit { 1 } else { 0 },
                        ));
                    }
                } else if !visible && player.known_entities.remove(&proj.id) {
                    player.send_cb(&cb::RemoveEntities {
                        entity_ids: vec![proj.id],
                    });
                }
            }

            // --- Item frame tracking ---
            for frame in &frame_snapshots {
                let dx = frame.x - player.x;
                let dy = frame.y - player.y;
                let dz = frame.z - player.z;
                let visible = frame.dim == player.dim && dx * dx + dy * dy + dz * dz <= range_sq;
                if visible && !player.known_entities.contains(&frame.id) {
                    player.known_entities.insert(frame.id);
                    player.send_cb(&cb::AddEntity {
                        entity_id: frame.id,
                        uuid: frame.uuid,
                        entity_type: data::entity_type_id(if frame.glow {
                            "glow_item_frame"
                        } else {
                            "item_frame"
                        })
                        .unwrap_or(73),
                        x: frame.x,
                        y: frame.y,
                        z: frame.z,
                        pitch: 0,
                        yaw: 0,
                        head_pitch: 0,
                        data: frame.facing,
                    });
                    player.send_cb(&cb::EntityMetadata::item_frame(
                        frame.id,
                        &frame.item,
                        frame.rotation,
                    ));
                } else if !visible && player.known_entities.remove(&frame.id) {
                    player.send_cb(&cb::RemoveEntities {
                        entity_ids: vec![frame.id],
                    });
                }
            }

            // --- Painting tracking ---
            for painting in &painting_snapshots {
                let dx = painting.x - player.x;
                let dy = painting.y - player.y;
                let dz = painting.z - player.z;
                let visible = painting.dim == player.dim
                    && dx * dx + dy * dy + dz * dz <= range_sq;
                if visible && !player.known_entities.contains(&painting.id) {
                    player.known_entities.insert(painting.id);
                    player.send_cb(&cb::AddEntity {
                        entity_id: painting.id,
                        uuid: painting.uuid,
                        entity_type: data::entity_type_id("painting").unwrap_or(93),
                        x: painting.x,
                        y: painting.y,
                        z: painting.z,
                        pitch: 0,
                        yaw: 0,
                        head_pitch: 0,
                        data: painting.facing,
                    });
                    player.send_cb(&cb::EntityMetadata::painting(painting.id, painting.variant));
                } else if !visible && player.known_entities.remove(&painting.id) {
                    player.send_cb(&cb::RemoveEntities {
                        entity_ids: vec![painting.id],
                    });
                }
            }

            // --- Vehicle tracking ---
            for vehicle in &vehicle_snapshots {
                let dx = vehicle.x - player.x;
                let dy = vehicle.y - player.y;
                let dz = vehicle.z - player.z;
                let visible = vehicle.dim == player.dim
                    && dx * dx + dy * dy + dz * dz <= range_sq;
                if visible && !player.known_entities.contains(&vehicle.id) {
                    player.known_entities.insert(vehicle.id);
                    let yaw8 = (vehicle.yaw * 256.0 / 360.0).floor() as i8;
                    player.send_cb(&cb::AddEntity {
                        entity_id: vehicle.id,
                        uuid: vehicle.uuid,
                        entity_type: vehicle.entity_type,
                        x: vehicle.x,
                        y: vehicle.y,
                        z: vehicle.z,
                        pitch: 0,
                        yaw: yaw8,
                        head_pitch: yaw8,
                        data: 0,
                    });
                    player.send_cb(&cb::SetPassengers {
                        entity_id: vehicle.id,
                        passengers: vehicle
                            .passenger_entity
                            .into_iter()
                            .collect::<Vec<i32>>(),
                    });
                } else if !visible && player.known_entities.remove(&vehicle.id) {
                    player.send_cb(&cb::RemoveEntities {
                        entity_ids: vec![vehicle.id],
                    });
                }
            }

            game.players.insert(uuid, player);
        }

        // --- Bound the chunk cache ---
        let keep: HashSet<ChunkPos> = game
            .players
            .values()
            .flat_map(|p| p.sent_chunks.iter().copied())
            .collect();
        game.world.trim_chunks(&keep);

        // --- Autosave ---
        if game.save_interval_ticks > 0 {
            if game.ticks_until_save <= 1 {
                game.ticks_until_save = game.save_interval_ticks;
                game.flush_block_entities();
                match game.world.save_dirty() {
                    Ok(0) => {}
                    Ok(n) => debug!(chunks = n, "autosaved dirty chunks"),
                    Err(e) => warn!(error = %e, "autosave failed"),
                }
                if let Err(e) = game.world.save_meta() {
                    warn!(error = %e, "failed to save world metadata");
                }
            } else {
                game.ticks_until_save -= 1;
            }
        }
    }

    /// Status response JSON for the server list ping.
    pub fn status_json(&self, game: &Game) -> serde_json::Value {
        let online: Vec<serde_json::Value> = game
            .players
            .values()
            .take(10)
            .map(|p| {
                serde_json::json!({
                    "name": p.name,
                    "id": p.uuid.hyphenated().to_string(),
                })
            })
            .collect();
        let mut value = serde_json::json!({
            "version": {
                "name": mcs_protocol::VERSION_NAME,
                "protocol": mcs_protocol::PROTOCOL_VERSION,
            },
            "players": {
                "max": self.config.max_players,
                "online": game.players.len(),
                "sample": online,
            },
            "description": self.motd_json,
            "enforcesSecureChat": false,
            "previewsChat": false,
        });
        if let Some(icon) = &self.icon_base64 {
            value["favicon"] = serde_json::Value::String(icon.clone());
        }
        value
    }
}
