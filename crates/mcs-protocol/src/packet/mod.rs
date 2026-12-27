//! Packet definitions for protocol 775 (26.1 – 26.1.2).
//!
//! Serverbound packets implement [`Serverbound`] (decode) and clientbound packets implement
//! [`Clientbound`] (encode). Packet ids are the vanilla ids reported by the 26.1.2 server's
//! data generator (`packets.json`) and match the ids documented for protocol 775.

use crate::codec::{CodecError, Reader, Result, Writer};
use crate::frame::RawPacket;

pub mod play_c2s;
pub mod play_s2c;

/// A packet sent by the client and decoded by the server.
pub trait Serverbound: Sized {
    const ID: i32;
    fn read(r: &mut Reader<'_>) -> Result<Self>;
}

/// A packet sent by the server and encoded for the client.
pub trait Clientbound {
    const ID: i32;
    fn write(&self, w: &mut Writer);
}

/// Encodes a clientbound packet into a [`RawPacket`] ready to be queued on a writer.
pub fn encode<P: Clientbound>(packet: &P) -> RawPacket {
    let mut w = Writer::new();
    packet.write(&mut w);
    RawPacket::new(P::ID, w.into_bytes())
}

/// A `(namespace, id, version)` pack entry used by the known-packs exchange.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownPack {
    pub namespace: String,
    pub id: String,
    pub version: String,
}

impl KnownPack {
    pub fn new(namespace: &str, id: &str, version: &str) -> Self {
        KnownPack {
            namespace: namespace.to_string(),
            id: id.to_string(),
            version: version.to_string(),
        }
    }

    pub fn write(&self, w: &mut Writer) {
        w.write_string(&self.namespace);
        w.write_string(&self.id);
        w.write_string(&self.version);
    }

    pub fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(KnownPack {
            namespace: r.read_string()?,
            id: r.read_string()?,
            version: r.read_string()?,
        })
    }
}

/// Client information, sent in configuration (`client_information`) and play (`settings`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientSettings {
    pub locale: String,
    pub view_distance: i8,
    pub chat_flags: i32,
    pub chat_colors: bool,
    pub skin_parts: u8,
    pub main_hand: i32,
    pub enable_text_filtering: bool,
    pub enable_server_listing: bool,
    pub particle_status: i32,
}

impl Default for ClientSettings {
    fn default() -> Self {
        ClientSettings {
            locale: "en_us".to_string(),
            view_distance: 8,
            chat_flags: 0,
            chat_colors: true,
            skin_parts: 0x7f,
            main_hand: 1,
            enable_text_filtering: false,
            enable_server_listing: true,
            particle_status: 0,
        }
    }
}

impl ClientSettings {
    pub fn read(r: &mut Reader<'_>) -> Result<Self> {
        let locale = r.read_string()?;
        if locale.len() > 16 {
            return Err(CodecError::InvalidPacket("locale too long"));
        }
        Ok(ClientSettings {
            locale,
            view_distance: r.read_i8()?,
            chat_flags: r.read_varint()?,
            chat_colors: r.read_bool()?,
            skin_parts: r.read_u8()?,
            main_hand: r.read_varint()?,
            enable_text_filtering: r.read_bool()?,
            enable_server_listing: r.read_bool()?,
            particle_status: r.read_varint()?,
        })
    }
}

/// Handshaking state (serverbound id 0x00).
pub mod handshaking {
    use super::*;

    pub const SET_PROTOCOL: i32 = 0x00;

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct SetProtocol {
        pub protocol_version: i32,
        pub server_host: String,
        pub server_port: u16,
        pub next_state: i32,
    }

    impl Serverbound for SetProtocol {
        const ID: i32 = SET_PROTOCOL;
        fn read(r: &mut Reader<'_>) -> Result<Self> {
            Ok(SetProtocol {
                protocol_version: r.read_varint()?,
                server_host: r.read_string()?,
                server_port: r.read_u16()?,
                next_state: r.read_varint()?,
            })
        }
    }
}

/// Status state.
pub mod status {
    use super::*;

    pub mod sb {
        use super::*;
        pub const PING_START: i32 = 0x00;
        pub const PING: i32 = 0x01;

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct PingStart;

        impl Serverbound for PingStart {
            const ID: i32 = PING_START;
            fn read(_r: &mut Reader<'_>) -> Result<Self> {
                Ok(PingStart)
            }
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct Ping {
            pub time: i64,
        }

        impl Serverbound for Ping {
            const ID: i32 = PING;
            fn read(r: &mut Reader<'_>) -> Result<Self> {
                Ok(Ping {
                    time: r.read_i64()?,
                })
            }
        }
    }

    pub mod cb {
        use super::*;
        pub const SERVER_INFO: i32 = 0x00;
        pub const PONG: i32 = 0x01;

        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct ServerInfo {
            pub response: String,
        }

        impl Clientbound for ServerInfo {
            const ID: i32 = SERVER_INFO;
            fn write(&self, w: &mut Writer) {
                w.write_string(&self.response);
            }
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct Pong {
            pub time: i64,
        }

        impl Clientbound for Pong {
            const ID: i32 = PONG;
            fn write(&self, w: &mut Writer) {
                w.write_i64(self.time);
            }
        }
    }
}

/// Login state.
pub mod login {
    use super::*;

    pub mod sb {
        use super::*;
        use uuid::Uuid;

        pub const LOGIN_START: i32 = 0x00;
        pub const ENCRYPTION_BEGIN: i32 = 0x01;
        pub const LOGIN_PLUGIN_RESPONSE: i32 = 0x02;
        pub const LOGIN_ACKNOWLEDGED: i32 = 0x03;

        /// `login_plugin_response` (0x02): a proxy's answer to a login plugin request.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct LoginPluginResponse {
            pub message_id: i32,
            /// Whether the client understood the request; when false there is no payload.
            pub successful: bool,
            pub data: Option<Vec<u8>>,
        }

        impl Serverbound for LoginPluginResponse {
            const ID: i32 = LOGIN_PLUGIN_RESPONSE;
            fn read(r: &mut Reader<'_>) -> Result<Self> {
                let message_id = r.read_varint()?;
                let successful = r.read_bool()?;
                let data = if successful {
                    Some(r.take_rest().to_vec())
                } else {
                    None
                };
                Ok(LoginPluginResponse {
                    message_id,
                    successful,
                    data,
                })
            }
        }

        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct LoginStart {
            pub username: String,
            pub player_uuid: Uuid,
        }

        impl Serverbound for LoginStart {
            const ID: i32 = LOGIN_START;
            fn read(r: &mut Reader<'_>) -> Result<Self> {
                Ok(LoginStart {
                    username: r.read_string()?,
                    player_uuid: r.read_uuid()?,
                })
            }
        }

        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct EncryptionBegin {
            pub shared_secret: Vec<u8>,
            pub verify_token: Vec<u8>,
        }

        impl Serverbound for EncryptionBegin {
            const ID: i32 = ENCRYPTION_BEGIN;
            fn read(r: &mut Reader<'_>) -> Result<Self> {
                let shared_secret = r.read_byte_array(1024)?.to_vec();
                let verify_token = r.read_byte_array(1024)?.to_vec();
                Ok(EncryptionBegin {
                    shared_secret,
                    verify_token,
                })
            }
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct LoginAcknowledged;

        impl Serverbound for LoginAcknowledged {
            const ID: i32 = LOGIN_ACKNOWLEDGED;
            fn read(_r: &mut Reader<'_>) -> Result<Self> {
                Ok(LoginAcknowledged)
            }
        }
    }

    pub mod cb {
        use super::*;
        use uuid::Uuid;

        pub const DISCONNECT: i32 = 0x00;
        pub const ENCRYPTION_BEGIN: i32 = 0x01;
        pub const SUCCESS: i32 = 0x02;
        pub const COMPRESS: i32 = 0x03;
        pub const LOGIN_PLUGIN_REQUEST: i32 = 0x04;

        /// `login_plugin_request` (0x04): asks a proxy for login forwarding data.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct LoginPluginRequest {
            pub message_id: i32,
            pub channel: String,
            pub data: Vec<u8>,
        }

        impl Clientbound for LoginPluginRequest {
            const ID: i32 = LOGIN_PLUGIN_REQUEST;
            fn write(&self, w: &mut Writer) {
                w.write_varint(self.message_id);
                w.write_string(&self.channel);
                w.write_fixed(&self.data);
            }
        }

        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct Disconnect {
            /// JSON text component.
            pub reason: String,
        }

        impl Clientbound for Disconnect {
            const ID: i32 = DISCONNECT;
            fn write(&self, w: &mut Writer) {
                w.write_string(&self.reason);
            }
        }

        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct EncryptionBegin {
            pub server_id: String,
            pub public_key: Vec<u8>,
            pub verify_token: Vec<u8>,
            pub should_authenticate: bool,
        }

        impl Clientbound for EncryptionBegin {
            const ID: i32 = ENCRYPTION_BEGIN;
            fn write(&self, w: &mut Writer) {
                w.write_string(&self.server_id);
                w.write_byte_array(&self.public_key);
                w.write_byte_array(&self.verify_token);
                w.write_bool(self.should_authenticate);
            }
        }

        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct Property {
            pub name: String,
            pub value: String,
            pub signature: Option<String>,
        }

        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct Success {
            pub uuid: Uuid,
            pub username: String,
            pub properties: Vec<Property>,
        }

        impl Clientbound for Success {
            const ID: i32 = SUCCESS;
            fn write(&self, w: &mut Writer) {
                w.write_uuid(&self.uuid);
                w.write_string(&self.username);
                w.write_varint(self.properties.len() as i32);
                for p in &self.properties {
                    w.write_string(&p.name);
                    w.write_string(&p.value);
                    w.write_option(p.signature.as_ref(), |w, s| w.write_string(s));
                }
            }
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct Compress {
            pub threshold: i32,
        }

        impl Clientbound for Compress {
            const ID: i32 = COMPRESS;
            fn write(&self, w: &mut Writer) {
                w.write_varint(self.threshold);
            }
        }
    }
}

/// Configuration state.
pub mod configuration {
    use super::*;

    pub mod sb {
        use super::*;

        pub const SETTINGS: i32 = 0x00;
        pub const CUSTOM_PAYLOAD: i32 = 0x02;
        pub const FINISH_CONFIGURATION: i32 = 0x03;
        pub const KEEP_ALIVE: i32 = 0x04;
        pub const PONG: i32 = 0x05;
        pub const RESOURCE_PACK: i32 = 0x06;
        pub const SELECT_KNOWN_PACKS: i32 = 0x07;

        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct Settings {
            pub settings: ClientSettings,
        }

        impl Serverbound for Settings {
            const ID: i32 = SETTINGS;
            fn read(r: &mut Reader<'_>) -> Result<Self> {
                Ok(Settings {
                    settings: ClientSettings::read(r)?,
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
        pub struct FinishConfiguration;

        impl Serverbound for FinishConfiguration {
            const ID: i32 = FINISH_CONFIGURATION;
            fn read(_r: &mut Reader<'_>) -> Result<Self> {
                Ok(FinishConfiguration)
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

        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct SelectKnownPacks {
            pub packs: Vec<KnownPack>,
        }

        impl Serverbound for SelectKnownPacks {
            const ID: i32 = SELECT_KNOWN_PACKS;
            fn read(r: &mut Reader<'_>) -> Result<Self> {
                let n = r.read_varint()?;
                if !(0..=64).contains(&n) {
                    return Err(CodecError::InvalidPacket("pack count"));
                }
                let mut packs = Vec::with_capacity(n as usize);
                for _ in 0..n {
                    packs.push(KnownPack::read(r)?);
                }
                Ok(SelectKnownPacks {
                    packs,
                })
            }
        }
    }

    pub mod cb {
        use super::*;

        pub const CUSTOM_PAYLOAD: i32 = 0x01;
        pub const DISCONNECT: i32 = 0x02;
        pub const FINISH_CONFIGURATION: i32 = 0x03;
        pub const KEEP_ALIVE: i32 = 0x04;
        pub const PING: i32 = 0x05;
        pub const RESET_CHAT: i32 = 0x06;
        pub const REGISTRY_DATA: i32 = 0x07;
        pub const FEATURE_FLAGS: i32 = 0x0c;
        pub const TAGS: i32 = 0x0d;
        pub const SELECT_KNOWN_PACKS: i32 = 0x0e;

        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct CustomPayload {
            pub channel: String,
            pub data: Vec<u8>,
        }

        impl Clientbound for CustomPayload {
            const ID: i32 = CUSTOM_PAYLOAD;
            fn write(&self, w: &mut Writer) {
                w.write_string(&self.channel);
                w.write_fixed(&self.data);
            }
        }

        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct Disconnect {
            /// Anonymous-NBT encoded text component.
            pub reason: Vec<u8>,
        }

        impl Clientbound for Disconnect {
            const ID: i32 = DISCONNECT;
            fn write(&self, w: &mut Writer) {
                w.write_fixed(&self.reason);
            }
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct FinishConfiguration;

        impl Clientbound for FinishConfiguration {
            const ID: i32 = FINISH_CONFIGURATION;
            fn write(&self, _w: &mut Writer) {}
        }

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

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct ResetChat;

        impl Clientbound for ResetChat {
            const ID: i32 = RESET_CHAT;
            fn write(&self, _w: &mut Writer) {}
        }

        /// Registry data where every entry comes from the client's known pack, so only the
        /// keys are sent (the vanilla 1.20.5+ behaviour when the core pack matches).
        pub struct RegistryData<'a> {
            pub id: &'a str,
            pub keys: &'a [&'a str],
        }

        impl Clientbound for RegistryData<'_> {
            const ID: i32 = REGISTRY_DATA;
            fn write(&self, w: &mut Writer) {
                w.write_string(self.id);
                w.write_varint(self.keys.len() as i32);
                for key in self.keys {
                    w.write_string(key);
                    w.write_bool(false);
                }
            }
        }

        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct FeatureFlags {
            pub features: Vec<String>,
        }

        impl Clientbound for FeatureFlags {
            const ID: i32 = FEATURE_FLAGS;
            fn write(&self, w: &mut Writer) {
                w.write_varint(self.features.len() as i32);
                for f in &self.features {
                    w.write_string(f);
                }
            }
        }

        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct SelectKnownPacks {
            pub packs: Vec<KnownPack>,
        }

        impl Clientbound for SelectKnownPacks {
            const ID: i32 = SELECT_KNOWN_PACKS;
            fn write(&self, w: &mut Writer) {
                w.write_varint(self.packs.len() as i32);
                for p in &self.packs {
                    p.write(w);
                }
            }
        }
    }
}

/// Play state packets.
pub mod play {
    pub use super::play_c2s as sb;
    pub use super::play_s2c as cb;
}
