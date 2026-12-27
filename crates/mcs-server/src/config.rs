//! Server configuration (`server.toml`) with defaults and validation.

use std::net::SocketAddr;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Address to listen on.
    pub bind: String,
    /// Message of the day shown in the server list and the in-game server data.
    pub motd: String,
    /// Maximum number of players allowed online.
    pub max_players: usize,
    /// Verify logins against the Mojang session server (online mode).
    pub online_mode: bool,
    /// Compression threshold in bytes; negative disables compression.
    pub compression_threshold: i32,
    /// Chunk view distance sent to clients (1..=32).
    pub view_distance: i32,
    /// Simulation distance sent to clients (1..=32).
    pub simulation_distance: i32,
    /// World directory (contains `dimensions/minecraft/overworld/region` etc.).
    pub world: String,
    /// Difficulty: 0 peaceful, 1 easy, 2 normal, 3 hard.
    pub difficulty: u8,
    /// Default game mode for new players: 0 survival, 1 creative, 2 adventure, 3 spectator.
    pub game_mode: u8,
    /// Names that are treated as operators (permission level 2).
    pub ops: Vec<String>,
    /// Require connecting players to be on the whitelist.
    pub white_list: bool,
    /// Initial whitelist entries (lower-case names); runtime changes are stored in the
    /// world directory as `whitelist.txt`.
    pub whitelist: Vec<String>,
    /// Initial banned player names; runtime changes are stored in the world directory as
    /// `banned.txt`.
    pub bans: Vec<String>,
    /// Overworld terrain generator for newly generated chunks: "noise" (seeded noise
    /// terrain, the default) or "flat" (superflat). Persisted in `mcsrust.meta` after the
    /// first open of a world.
    pub level_type: String,
    /// Fixed world seed. When unset, a fresh world picks a random seed and persists it in
    /// `mcsrust.meta`; existing worlds always reuse their persisted seed.
    pub seed: Option<i64>,
    /// Region file compression for newly written chunks: "zlib" (default), "lz4" or "none".
    /// Reading auto-detects gzip, zlib, uncompressed and LZ4 records.
    pub region_compression: String,
    /// Players spawning inside this radius of the spawn are protected (not enforced yet).
    pub spawn_protection: i32,
    /// Brand string shown in the client's debug screen (F3).
    pub brand: String,
    /// Tab list header / footer (legacy `§` formatting supported).
    pub tab_header: String,
    pub tab_footer: String,
    /// Server tick rate in ticks per second (20 is vanilla).
    pub tick_rate: u32,
    /// Interval between automatic world saves, in seconds (0 disables).
    pub save_interval: i32,
    /// Optional path to a 64x64 PNG shown as the server icon.
    pub server_icon: String,
    /// Maximum number of players an entity can see (internal distance cap in blocks).
    pub entity_view_distance: f64,
    /// Session server used for online-mode `hasJoined` checks.
    pub session_server: String,
    /// Enable the Source RCON remote console listener.
    pub rcon_enabled: bool,
    /// RCON listen port (bound on 0.0.0.0).
    pub rcon_port: u16,
    /// RCON password; required when `rcon_enabled` is true.
    pub rcon_password: String,
    /// Accept BungeeCord legacy IP forwarding (handshake host carries uuid + properties).
    pub bungeecord: bool,
    /// Enable Velocity modern forwarding (HMAC-SHA256 signed `velocity:player_info`).
    pub velocity_enabled: bool,
    /// Shared forwarding secret configured in `velocity.toml`.
    pub velocity_secret: String,
    /// Enable the GameSpy4 UDP query listener.
    pub query_enabled: bool,
    /// Query listen UDP port (bound on 0.0.0.0).
    pub query_port: u16,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            bind: "0.0.0.0:25565".to_string(),
            motd: "A mcsrust server running Minecraft 26.1.2".to_string(),
            max_players: 20,
            online_mode: false,
            compression_threshold: 256,
            view_distance: 8,
            simulation_distance: 8,
            world: "world".to_string(),
            difficulty: 2,
            game_mode: 0,
            ops: Vec::new(),
            white_list: false,
            whitelist: Vec::new(),
            bans: Vec::new(),
            level_type: "noise".to_string(),
            seed: None,
            region_compression: "zlib".to_string(),
            spawn_protection: 0,
            brand: "mcsrust".to_string(),
            tab_header: String::new(),
            tab_footer: String::new(),
            tick_rate: 20,
            save_interval: 300,
            server_icon: String::new(),
            entity_view_distance: 64.0,
            session_server: "https://sessionserver.mojang.com".to_string(),
            rcon_enabled: false,
            rcon_port: 25575,
            rcon_password: String::new(),
            bungeecord: false,
            velocity_enabled: false,
            velocity_secret: String::new(),
            query_enabled: false,
            query_port: 25565,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("failed to read config file {path}: {source}")]
    Read {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse config file {path}: {source}")]
    Parse {
        path: String,
        #[source]
        source: toml::de::Error,
    },
    #[error("invalid configuration: {0}")]
    Invalid(String),
}

impl Config {
    /// Loads a TOML configuration file.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let path_display = path.display().to_string();
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path_display.clone(),
            source,
        })?;
        let config: Config = toml::from_str(&text).map_err(|source| ConfigError::Parse {
            path: path_display,
            source,
        })?;
        config.validate()?;
        Ok(config)
    }

    /// Loads `path` if it exists, otherwise returns the defaults.
    pub fn load_or_default(path: &Path) -> Result<Self, ConfigError> {
        if path.exists() {
            Self::load(path)
        } else {
            Ok(Config::default())
        }
    }

    /// Validates ranges and normalizes values.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let bind: SocketAddr = self
            .bind
            .parse()
            .map_err(|e| ConfigError::Invalid(format!("bind address {:?}: {e}", self.bind)))?;
        let _ = bind;
        if self.max_players == 0 {
            return Err(ConfigError::Invalid("max_players must be at least 1".into()));
        }
        if !(1..=32).contains(&self.view_distance) {
            return Err(ConfigError::Invalid("view_distance must be in 1..=32".into()));
        }
        if !(1..=32).contains(&self.simulation_distance) {
            return Err(ConfigError::Invalid("simulation_distance must be in 1..=32".into()));
        }
        if self.difficulty > 3 {
            return Err(ConfigError::Invalid("difficulty must be 0..=3".into()));
        }
        if self.game_mode > 3 {
            return Err(ConfigError::Invalid("game_mode must be 0..=3".into()));
        }
        if self.tick_rate == 0 || self.tick_rate > 100 {
            return Err(ConfigError::Invalid("tick_rate must be in 1..=100".into()));
        }
        if self.world.is_empty() {
            return Err(ConfigError::Invalid("world path must not be empty".into()));
        }
        if self.compression_threshold < -1 || self.compression_threshold > (1 << 21) {
            return Err(ConfigError::Invalid("compression_threshold out of range".into()));
        }
        if mcs_world::GeneratorKind::parse(&self.level_type).is_none() {
            return Err(ConfigError::Invalid(
                "level_type must be \"noise\" or \"flat\"".into(),
            ));
        }
        if mcs_world::RegionCompression::parse(&self.region_compression).is_none() {
            return Err(ConfigError::Invalid(
                "region_compression must be \"zlib\", \"lz4\" or \"none\"".into(),
            ));
        }
        if self.rcon_enabled {
            if self.rcon_password.is_empty() {
                return Err(ConfigError::Invalid(
                    "rcon_password must not be empty when rcon_enabled is true".into(),
                ));
            }
            if self.rcon_port == 0 {
                return Err(ConfigError::Invalid("rcon_port must be non-zero".into()));
            }
        }
        if self.velocity_enabled {
            if self.velocity_secret.is_empty() {
                return Err(ConfigError::Invalid(
                    "velocity_secret must not be empty when velocity_enabled is true".into(),
                ));
            }
            if self.online_mode {
                return Err(ConfigError::Invalid(
                    "velocity_enabled requires online_mode = false".into(),
                ));
            }
            if self.bungeecord {
                return Err(ConfigError::Invalid(
                    "velocity_enabled and bungeecord are mutually exclusive".into(),
                ));
            }
        }
        if self.query_enabled && self.query_port == 0 {
            return Err(ConfigError::Invalid(
                "query_port must be non-zero when query_enabled is true".into(),
            ));
        }
        Ok(())
    }

    pub fn bind_addr(&self) -> SocketAddr {
        self.bind.parse().expect("validated bind address")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        Config::default().validate().unwrap();
    }

    #[test]
    fn parses_partial_toml() {
        let config: Config = toml::from_str("motd = \"hi\"\nmax_players = 5\nview_distance = 4\n").unwrap();
        assert_eq!(config.motd, "hi");
        assert_eq!(config.max_players, 5);
        assert_eq!(config.bind, "0.0.0.0:25565");
        assert_eq!(config.game_mode, 0);
        assert_eq!(config.level_type, "noise");
        assert_eq!(config.seed, None);
        config.validate().unwrap();
    }

    #[test]
    fn parses_level_type_and_seed() {
        let config: Config = toml::from_str("level_type = \"flat\"\nseed = -987654321\n").unwrap();
        assert_eq!(config.level_type, "flat");
        assert_eq!(config.seed, Some(-987_654_321));
        config.validate().unwrap();
        let bad: Config = toml::from_str("level_type = \"amplified\"\n").unwrap();
        assert!(bad.validate().is_err());
    }

    #[test]
    fn rejects_unknown_keys_and_bad_ranges() {
        assert!(toml::from_str::<Config>("nonsense = 1\n").is_err());
        let config: Config = toml::from_str("view_distance = 99\n").unwrap();
        assert!(config.validate().is_err());
    }
}
