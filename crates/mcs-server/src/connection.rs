//! Per-connection state machine: handshake → status / login → configuration → play.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use mcs_data as data;
use mcs_protocol::packet::play::{cb, sb};
use mcs_protocol::packet::{ClientSettings, KnownPack, configuration, handshaking, login, status};
use mcs_protocol::{PacketReader, PacketWriter, RawPacket, VERSION_NAME, PROTOCOL_VERSION};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::mpsc;
use tracing::{debug, info, trace, warn};
use uuid::Uuid;

use crate::auth::{offline_uuid, random_bytes, server_hash, valid_username};
use crate::game::{CancelToken, NewPlayer, OUTBOUND_QUEUE, Server};
use crate::text;

const LOGIN_TIMEOUT: Duration = Duration::from_secs(30);
const STATUS_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, thiserror::Error)]
enum ConnError {
    #[error(transparent)]
    Protocol(#[from] mcs_protocol::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("write error: {0}")]
    Write(#[from] std::io::Error),
}

struct Profile {
    uuid: Uuid,
    name: String,
    properties: Vec<(String, String, Option<String>)>,
}

enum Flow {
    Done,
    Play {
        rx: mpsc::Receiver<RawPacket>,
        cancel: Arc<CancelToken>,
        uuid: Uuid,
    },
}

async fn read_timeout(
    reader: &mut PacketReader<OwnedReadHalf>,
    duration: Duration,
) -> Result<Option<RawPacket>, ConnError> {
    match tokio::time::timeout(duration, reader.read_packet()).await {
        Ok(result) => Ok(result?),
        Err(_) => Ok(None),
    }
}

async fn send<W: tokio::io::AsyncWrite + Unpin>(writer: &mut PacketWriter<W>, packet: &RawPacket) -> Result<(), ConnError> {
    writer.send(packet).await?;
    Ok(())
}

/// Handles one accepted TCP connection until it closes.
pub async fn handle_connection(server: Arc<Server>, stream: TcpStream, peer: SocketAddr) {
    let _ = stream.set_nodelay(true);
    let (read_half, write_half) = stream.into_split();
    let mut reader = PacketReader::new(read_half);
    let mut writer = PacketWriter::new(write_half);

    let flow = match handshake_and_login(&server, &mut reader, &mut writer, peer).await {
        Ok(flow) => flow,
        Err(e) => {
            debug!(%peer, error = %e, "connection ended before play");
            return;
        }
    };
    let Flow::Play { rx, cancel, uuid } = flow else {
        let _ = writer.shutdown().await;
        return;
    };

    let writer_task = tokio::spawn(writer_task(writer, rx));
    play_loop(&server, &mut reader, &cancel, uuid, peer).await;

    // Cleanup: remove from the game (saves data, notifies others), which also drops the
    // outbound sender so the writer task finishes.
    {
        let mut game = server.game.lock().unwrap_or_else(|e| e.into_inner());
        if game.players.contains_key(&uuid) {
            game.remove_player(&uuid);
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), writer_task).await;
}

/// Drains the outbound queue and writes packets until the channel closes.
async fn writer_task(mut writer: PacketWriter<OwnedWriteHalf>, mut rx: mpsc::Receiver<RawPacket>) {
    while let Some(packet) = rx.recv().await {
        if writer.queue(&packet).is_err() {
            break;
        }
        while let Ok(packet) = rx.try_recv() {
            if writer.queue(&packet).is_err() {
                break;
            }
        }
        if writer.flush().await.is_err() {
            break;
        }
    }
    let _ = writer.shutdown().await;
}

async fn handshake_and_login(
    server: &Arc<Server>,
    reader: &mut PacketReader<OwnedReadHalf>,
    writer: &mut PacketWriter<OwnedWriteHalf>,
    peer: SocketAddr,
) -> Result<Flow, ConnError> {
    let Some(first) = read_timeout(reader, Duration::from_secs(30)).await? else {
        return Ok(Flow::Done);
    };
    if first.id != handshaking::SET_PROTOCOL {
        debug!(%peer, id = first.id, "first packet is not a handshake");
        return Ok(Flow::Done);
    }
    let Ok(handshake) = first.decode::<handshaking::SetProtocol>() else {
        return Ok(Flow::Done);
    };
    debug!(
        %peer,
        protocol = handshake.protocol_version,
        host = %handshake.server_host,
        port = handshake.server_port,
        next_state = handshake.next_state,
        "handshake"
    );
    match handshake.next_state {
        1 => {
            status_flow(server, reader, writer).await?;
            Ok(Flow::Done)
        }
        2 => {
            login_flow(
                server,
                reader,
                writer,
                peer,
                handshake.protocol_version,
                &handshake.server_host,
            )
            .await
        }
        _ => Ok(Flow::Done),
    }
}

async fn status_flow(
    server: &Arc<Server>,
    reader: &mut PacketReader<OwnedReadHalf>,
    writer: &mut PacketWriter<OwnedWriteHalf>,
) -> Result<(), ConnError> {
    loop {
        let Some(packet) = read_timeout(reader, STATUS_TIMEOUT).await? else {
            return Ok(());
        };
        match packet.id {
            status::sb::PING_START => {
                let response = {
                    let game = server.game.lock().unwrap_or_else(|e| e.into_inner());
                    serde_json::to_string(&server.status_json(&game))?
                };
                send(writer, &mcs_protocol::packet::encode(&status::cb::ServerInfo { response })).await?;
            }
            status::sb::PING => {
                if let Ok(ping) = packet.decode::<status::sb::Ping>() {
                    send(writer, &mcs_protocol::packet::encode(&status::cb::Pong { time: ping.time })).await?;
                }
                return Ok(());
            }
            other => {
                trace!(id = other, "unhandled status packet");
            }
        }
    }
}

async fn send_login_disconnect(writer: &mut PacketWriter<OwnedWriteHalf>, message: &str) -> Result<(), ConnError> {
    let reason = serde_json::json!({ "text": message }).to_string();
    let packet = mcs_protocol::packet::encode(&login::cb::Disconnect { reason });
    let _ = writer.send(&packet).await;
    let _ = writer.flush().await;
    Ok(())
}

/// Parses BungeeCord legacy forwarding data embedded in the handshake host field:
/// `host\0ip\0uuid\0properties-json`.
fn parse_bungee_forwarding(host: &str) -> Option<Profile> {
    let parts: Vec<&str> = host.split('\0').collect();
    if parts.len() < 4 {
        return None;
    }
    let uuid = Uuid::parse_str(parts[2].trim()).ok()?;
    let props_json: serde_json::Value = serde_json::from_str(parts[3]).ok()?;
    let mut properties = Vec::new();
    if let Some(arr) = props_json.as_array() {
        for p in arr {
            let name = p.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let value = p.get("value").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let signature = p
                .get("signature")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            if !name.is_empty() {
                properties.push((name, value, signature));
            }
        }
    }
    Some(Profile {
        uuid,
        name: String::new(),
        properties,
    })
}

/// Performs Velocity modern forwarding: sends a `velocity:player_info` login plugin
/// request and validates the signed response returned by the proxy.
async fn velocity_login(
    server: &Arc<Server>,
    reader: &mut PacketReader<OwnedReadHalf>,
    writer: &mut PacketWriter<OwnedWriteHalf>,
) -> Result<Option<Profile>, ConnError> {
    send(
        writer,
        &mcs_protocol::packet::encode(&login::cb::LoginPluginRequest {
            message_id: 1,
            channel: "velocity:player_info".to_string(),
            data: vec![1],
        }),
    )
    .await?;
    let Some(packet) = read_timeout(reader, LOGIN_TIMEOUT).await? else {
        return Ok(None);
    };
    if packet.id != login::sb::LOGIN_PLUGIN_RESPONSE {
        return Ok(None);
    }
    let Ok(response) = packet.decode::<login::sb::LoginPluginResponse>() else {
        return Ok(None);
    };
    if response.message_id != 1 || !response.successful {
        return Ok(None);
    }
    let Some(payload) = response.data else {
        return Ok(None);
    };
    let Some(verified) =
        crate::velocity::verify_forwarding(&server.config.velocity_secret, &payload)
    else {
        debug!("invalid Velocity forwarding signature");
        return Ok(None);
    };
    Ok(Some(Profile {
        uuid: verified.uuid,
        name: verified.name,
        properties: verified.properties,
    }))
}

async fn login_flow(
    server: &Arc<Server>,
    reader: &mut PacketReader<OwnedReadHalf>,
    writer: &mut PacketWriter<OwnedWriteHalf>,
    peer: SocketAddr,
    protocol_version: i32,
    handshake_host: &str,
) -> Result<Flow, ConnError> {
    if protocol_version != PROTOCOL_VERSION {
        let _ = send_login_disconnect(writer, &format!("Incompatible client! Please use {VERSION_NAME}")).await;
        return Ok(Flow::Done);
    }
    let Some(packet) = read_timeout(reader, LOGIN_TIMEOUT).await? else {
        return Ok(Flow::Done);
    };
    if packet.id != login::sb::LOGIN_START {
        return Ok(Flow::Done);
    }
    let Ok(start) = packet.decode::<login::sb::LoginStart>() else {
        return Ok(Flow::Done);
    };
    let username = start.username;
    if !valid_username(&username) {
        let _ = send_login_disconnect(writer, "Invalid username").await;
        return Ok(Flow::Done);
    }

    let profile = if server.config.velocity_enabled {
        let Some(profile) = velocity_login(server, reader, writer).await? else {
            let _ = send_login_disconnect(writer, "Unable to verify player details").await;
            return Ok(Flow::Done);
        };
        profile
    } else if server.config.bungeecord {
        let Some(mut forwarded) = parse_bungee_forwarding(handshake_host) else {
            let _ = send_login_disconnect(writer, "Invalid BungeeCord forwarding data").await;
            return Ok(Flow::Done);
        };
        forwarded.name = username.clone();
        forwarded
    } else if server.config.online_mode {
        let Some(keys) = server.keys.as_ref() else {
            warn!("online mode enabled but no RSA keys were generated");
            return Ok(Flow::Done);
        };
        let verify_token = random_bytes::<4>();
        send(
            writer,
            &mcs_protocol::packet::encode(&login::cb::EncryptionBegin {
                server_id: String::new(),
                public_key: keys.public_key_der().to_vec(),
                verify_token: verify_token.to_vec(),
                should_authenticate: true,
            }),
        )
        .await?;
        let Some(packet) = read_timeout(reader, LOGIN_TIMEOUT).await? else {
            return Ok(Flow::Done);
        };
        if packet.id != login::sb::ENCRYPTION_BEGIN {
            return Ok(Flow::Done);
        }
        let Ok(response) = packet.decode::<login::sb::EncryptionBegin>() else {
            return Ok(Flow::Done);
        };
        let Some(shared_secret) = keys.decrypt(&response.shared_secret) else {
            let _ = send_login_disconnect(writer, "Failed to verify username!").await;
            return Ok(Flow::Done);
        };
        let Some(decrypted_token) = keys.decrypt(&response.verify_token) else {
            let _ = send_login_disconnect(writer, "Failed to verify username!").await;
            return Ok(Flow::Done);
        };
        if decrypted_token != verify_token || shared_secret.len() != 16 {
            let _ = send_login_disconnect(writer, "Failed to verify username!").await;
            return Ok(Flow::Done);
        }
        let mut secret = [0u8; 16];
        secret.copy_from_slice(&shared_secret);
        reader.enable_encryption(&secret);
        writer.enable_encryption(&secret);
        let hash = server_hash("", &secret, keys.public_key_der());
        match server.session.has_joined(&username, &hash).await {
            Ok(joined) => Profile {
                uuid: joined.uuid,
                name: joined.name,
                properties: joined.properties,
            },
            Err(e) => {
                warn!(user = %username, error = %e, "online-mode authentication failed");
                let _ = send_login_disconnect(writer, "Failed to verify username!").await;
                return Ok(Flow::Done);
            }
        }
    } else {
        Profile {
            uuid: offline_uuid(&username),
            name: username.clone(),
            properties: Vec::new(),
        }
    };

    // Ban and whitelist checks (the lock is released before any await).
    let access_denied: Option<String> = {
        let game = server.game.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(reason) = game.ban_reason(&profile.name) {
            Some(format!("You are banned from this server.\nReason: {reason}"))
        } else if game.whitelist_enabled && !game.is_whitelisted(&profile.name) {
            Some("You are not white-listed on this server!".to_string())
        } else {
            None
        }
    };
    if let Some(message) = access_denied {
        let _ = send_login_disconnect(writer, &message).await;
        return Ok(Flow::Done);
    }

    // Capacity and duplicate login checks.
    let full = {
        let mut game = server.game.lock().unwrap_or_else(|e| e.into_inner());
        if game.players.contains_key(&profile.uuid) {
            game.kick_player(&profile.uuid, "You logged in from another location");
        }
        game.players.len() >= server.config.max_players
    };
    if full {
        let _ = send_login_disconnect(writer, "The server is full!").await;
        return Ok(Flow::Done);
    }

    // Compression.
    let threshold = server.config.compression_threshold;
    if threshold >= 0 {
        send(writer, &mcs_protocol::packet::encode(&login::cb::Compress { threshold })).await?;
        writer.set_compression(threshold);
        reader.set_compression(threshold);
    }

    let properties: Vec<login::cb::Property> = profile
        .properties
        .iter()
        .map(|(name, value, signature)| login::cb::Property {
            name: name.clone(),
            value: value.clone(),
            signature: signature.clone(),
        })
        .collect();
    send(
        writer,
        &mcs_protocol::packet::encode(&login::cb::Success {
            uuid: profile.uuid,
            username: profile.name.clone(),
            properties,
        }),
    )
    .await?;

    let Some(packet) = read_timeout(reader, LOGIN_TIMEOUT).await? else {
        return Ok(Flow::Done);
    };
    if packet.id != login::sb::LOGIN_ACKNOWLEDGED {
        return Ok(Flow::Done);
    }

    let Some(settings) = configure(server, reader, writer, &profile).await? else {
        return Ok(Flow::Done);
    };

    let (tx, rx) = mpsc::channel::<RawPacket>(OUTBOUND_QUEUE);
    let cancel = CancelToken::new();
    let new_player = NewPlayer {
        uuid: profile.uuid,
        name: profile.name.clone(),
        tx,
        cancel: cancel.clone(),
        settings,
    };
    let add_result = {
        let mut game = server.game.lock().unwrap_or_else(|e| e.into_inner());
        game.add_player(server, new_player)
    };
    if let Err(reason) = add_result {
        let message = if reason == "full" {
            "The server is full!"
        } else {
            "Failed to join the server"
        };
        let kick = mcs_protocol::packet::encode(&cb::KickDisconnect {
            reason: text::colored_text_nbt(message, "red"),
        });
        let _ = writer.send(&kick).await;
        let _ = writer.flush().await;
        let _ = writer.shutdown().await;
        return Ok(Flow::Done);
    }
    info!(player = %profile.name, uuid = %profile.uuid, %peer, "entered play state");
    Ok(Flow::Play {
        rx,
        cancel,
        uuid: profile.uuid,
    })
}

/// Runs the configuration phase and returns the client's settings when it completes.
async fn configure(
    server: &Arc<Server>,
    reader: &mut PacketReader<OwnedReadHalf>,
    writer: &mut PacketWriter<OwnedWriteHalf>,
    _profile: &Profile,
) -> Result<Option<ClientSettings>, ConnError> {
    // Brand, feature flags, known packs.
    send(
        writer,
        &mcs_protocol::packet::encode(&configuration::cb::CustomPayload {
            channel: "minecraft:brand".to_string(),
            data: server.brand_payload.clone(),
        }),
    )
    .await?;
    send(
        writer,
        &mcs_protocol::packet::encode(&configuration::cb::FeatureFlags {
            features: vec!["minecraft:vanilla".to_string()],
        }),
    )
    .await?;
    send(
        writer,
        &mcs_protocol::packet::encode(&configuration::cb::SelectKnownPacks {
            packs: vec![KnownPack::new("minecraft", "core", data::CORE_PACK_VERSION)],
        }),
    )
    .await?;

    let mut settings = ClientSettings::default();
    let deadline = tokio::time::Instant::now() + LOGIN_TIMEOUT;

    // Wait for the client's known packs answer.
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        let Some(packet) = read_timeout(reader, remaining).await? else {
            return Ok(None);
        };
        match packet.id {
            configuration::sb::SETTINGS => {
                if let Ok(p) = packet.decode::<configuration::sb::Settings>() {
                    settings = p.settings;
                }
            }
            configuration::sb::KEEP_ALIVE => {
                if let Ok(p) = packet.decode::<configuration::sb::KeepAlive>() {
                    let _ = writer
                        .send(&mcs_protocol::packet::encode(&configuration::cb::KeepAlive { id: p.id }))
                        .await;
                }
            }
            configuration::sb::SELECT_KNOWN_PACKS => {
                let Ok(p) = packet.decode::<configuration::sb::SelectKnownPacks>() else {
                    return Ok(None);
                };
                let has_core = p.packs.iter().any(|pack| {
                    pack.namespace == "minecraft" && pack.id == "core" && pack.version == data::CORE_PACK_VERSION
                });
                if !has_core {
                    let reason = text::colored_text_nbt(
                        &format!("This server requires the vanilla {VERSION_NAME} client."),
                        "red",
                    );
                    let _ = writer
                        .send(&mcs_protocol::packet::encode(&configuration::cb::Disconnect { reason }))
                        .await;
                    return Ok(None);
                }
                break;
            }
            configuration::sb::CUSTOM_PAYLOAD | configuration::sb::PONG | configuration::sb::RESOURCE_PACK => {}
            configuration::sb::FINISH_CONFIGURATION => return Ok(None),
            other => trace!(id = other, "unhandled configuration packet"),
        }
    }

    // Registry data: every synchronized registry with keys only, because the client
    // confirmed the vanilla core pack.
    for registry in data::synced_registries() {
        let id = format!("minecraft:{}", registry.name);
        let keys: Vec<String> = registry.keys.iter().map(|k| format!("minecraft:{k}")).collect();
        let key_refs: Vec<&str> = keys.iter().map(String::as_str).collect();
        let packet = mcs_protocol::packet::encode(&configuration::cb::RegistryData {
            id: &id,
            keys: &key_refs,
        });
        writer.queue(&packet)?;
    }
    writer.flush().await?;

    // Tags and end of configuration.
    send(
        writer,
        &RawPacket::new(configuration::cb::TAGS, Bytes::from_static(data::TAGS_BLOB)),
    )
    .await?;
    send(writer, &mcs_protocol::packet::encode(&configuration::cb::FinishConfiguration)).await?;

    let deadline = tokio::time::Instant::now() + LOGIN_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        let Some(packet) = read_timeout(reader, remaining).await? else {
            return Ok(None);
        };
        match packet.id {
            configuration::sb::FINISH_CONFIGURATION => break,
            configuration::sb::SETTINGS => {
                if let Ok(p) = packet.decode::<configuration::sb::Settings>() {
                    settings = p.settings;
                }
            }
            configuration::sb::KEEP_ALIVE => {
                if let Ok(p) = packet.decode::<configuration::sb::KeepAlive>() {
                    let _ = writer
                        .send(&mcs_protocol::packet::encode(&configuration::cb::KeepAlive { id: p.id }))
                        .await;
                }
            }
            configuration::sb::CUSTOM_PAYLOAD | configuration::sb::PONG | configuration::sb::RESOURCE_PACK => {}
            other => trace!(id = other, "unhandled configuration packet"),
        }
    }
    Ok(Some(settings))
}

async fn play_loop(
    server: &Arc<Server>,
    reader: &mut PacketReader<OwnedReadHalf>,
    cancel: &Arc<CancelToken>,
    uuid: Uuid,
    peer: SocketAddr,
) {
    loop {
        let packet = tokio::select! {
            _ = cancel.cancelled() => break,
            result = reader.read_packet() => match result {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(e) => {
                    debug!(%peer, error = %e, "play read error");
                    break;
                }
            },
        };
        dispatch_packet(server, &uuid, &packet);
    }
}

fn dispatch_packet(server: &Arc<Server>, uuid: &Uuid, packet: &RawPacket) {
    let mut game = server.game.lock().unwrap_or_else(|e| e.into_inner());
    match packet.id {
        sb::TELEPORT_CONFIRM => {
            if let Ok(p) = packet.decode::<sb::TeleportConfirm>() {
                game.handle_teleport_confirm(uuid, p.teleport_id);
            }
        }
        sb::CHAT_MESSAGE => {
            if let Ok(p) = packet.decode::<sb::ChatMessage>() {
                game.handle_chat(uuid, &p.message, p.timestamp, p.salt, p.signature);
            }
        }
        sb::CHAT_COMMAND => {
            if let Ok(p) = packet.decode::<sb::ChatCommand>() {
                game.handle_command(server, uuid, &p.command);
            }
        }
        sb::CHAT_COMMAND_SIGNED => {
            if let Ok(p) = packet.decode::<sb::ChatCommandSigned>() {
                game.handle_command(server, uuid, &p.command);
            }
        }
        sb::CHAT_ACK | sb::CHAT_SESSION_UPDATE => {}
        sb::CHUNK_BATCH_RECEIVED => {
            if let Ok(p) = packet.decode::<sb::ChunkBatchReceived>() {
                game.handle_chunk_batch(uuid, p.chunks_per_tick);
            }
        }
        sb::CLIENT_COMMAND => {
            if let Ok(p) = packet.decode::<sb::ClientCommand>() {
                if p.action_id == 0 {
                    game.handle_respawn(uuid);
                }
            }
        }
        sb::CLIENT_INFORMATION => {
            if let Ok(p) = packet.decode::<sb::ClientInformation>() {
                game.handle_settings(uuid, server, p.settings);
            }
        }
        sb::ATTACK => {
            if let Ok(p) = packet.decode::<sb::Attack>() {
                game.handle_attack(uuid, p.entity_id);
            }
        }
        sb::COMMAND_SUGGESTION | sb::CONFIGURATION_ACKNOWLEDGED => {}
        sb::CONTAINER_CLOSE => {
            if let Ok(p) = packet.decode::<sb::ContainerClose>() {
                game.handle_container_close(uuid, p.window_id);
            }
        }
        sb::INTERACT => {
            if let Ok(p) = packet.decode::<sb::UseEntity>() {
                game.handle_use_entity(uuid, &p);
            }
        }
        sb::WINDOW_CLICK => {
            if let Ok(p) = packet.decode::<sb::WindowClick>() {
                game.handle_click(uuid, &p);
            }
        }
        sb::CUSTOM_PAYLOAD => {
            if let Ok(p) = packet.decode::<sb::CustomPayload>() {
                game.handle_custom_payload(uuid, &p.channel, &p.data);
            }
        }
        sb::KEEP_ALIVE => {
            if let Ok(p) = packet.decode::<sb::KeepAlive>() {
                game.handle_keepalive(uuid, p.id);
            }
        }
        sb::MOVE_PLAYER_POS => {
            if let Ok(p) = packet.decode::<sb::MovePlayerPos>() {
                game.handle_movement(uuid, Some(p.x), Some(p.y), Some(p.z), None, None, p.flags.on_ground());
            }
        }
        sb::MOVE_PLAYER_POS_ROT => {
            if let Ok(p) = packet.decode::<sb::MovePlayerPosRot>() {
                game.handle_movement(
                    uuid,
                    Some(p.x),
                    Some(p.y),
                    Some(p.z),
                    Some(p.yaw),
                    Some(p.pitch),
                    p.flags.on_ground(),
                );
            }
        }
        sb::MOVE_PLAYER_ROT => {
            if let Ok(p) = packet.decode::<sb::MovePlayerRot>() {
                game.handle_movement(uuid, None, None, None, Some(p.yaw), Some(p.pitch), p.flags.on_ground());
            }
        }
        sb::MOVE_PLAYER_STATUS_ONLY => {
            if let Ok(p) = packet.decode::<sb::MovePlayerStatusOnly>() {
                game.handle_movement(uuid, None, None, None, None, None, p.flags.on_ground());
            }
        }
        sb::PING_REQUEST => {
            if let Ok(p) = packet.decode::<sb::PingRequest>() {
                if let Some(player) = game.players.get(uuid) {
                    player.send_cb(&cb::PingResponse { id: p.id });
                }
            }
        }
        sb::PLAYER_COMMAND => {
            if let Ok(p) = packet.decode::<sb::PlayerCommand>() {
                // action 0 = start sneaking, which dismounts a ridden vehicle.
                if p.action_id == 0 {
                    game.dismount_vehicle(uuid);
                }
            }
        }
        sb::PLAYER_ABILITIES | sb::PONG => {}
        sb::SELECT_TRADE => {
            if let Ok(p) = packet.decode::<sb::SelectTrade>() {
                game.handle_select_trade(uuid, &p);
            }
        }
        sb::SET_BEACON_EFFECT => {
            if let Ok(p) = packet.decode::<sb::SetBeaconEffect>() {
                game.handle_set_beacon_effect(uuid, &p);
            }
        }
        sb::VEHICLE_MOVE => {
            if let Ok(p) = packet.decode::<sb::VehicleMove>() {
                game.handle_vehicle_move(uuid, &p);
            }
        }
        sb::STEER_BOAT => {
            if let Ok(p) = packet.decode::<sb::SteerBoat>() {
                game.handle_steer_boat(uuid, &p);
            }
        }
        sb::USE_ITEM => {
            if let Ok(p) = packet.decode::<sb::UseItem>() {
                game.handle_use_item(uuid, &p);
            }
        }
        sb::NAME_ITEM => {
            if let Ok(p) = packet.decode::<sb::NameItem>() {
                game.handle_rename_item(uuid, &p.name);
            }
        }
        sb::ENCHANT_ITEM => {
            if let Ok(p) = packet.decode::<sb::EnchantItem>() {
                game.handle_enchant_item(uuid, &p);
            }
        }
        sb::UPDATE_SIGN => {
            if let Ok(p) = packet.decode::<sb::UpdateSign>() {
                game.handle_update_sign(uuid, &p);
            }
        }
        sb::PLAYER_ACTION => {
            if let Ok(p) = packet.decode::<sb::PlayerAction>() {
                game.handle_player_action(uuid, &p);
            }
        }
        sb::PLAYER_LOADED => {
            if let Some(player) = game.players.get_mut(uuid) {
                player.loaded = true;
            }
        }
        sb::SET_CARRIED_ITEM => {
            if let Ok(p) = packet.decode::<sb::SetCarriedItem>() {
                game.handle_held_slot(uuid, p.slot);
            }
        }
        sb::SET_CREATIVE_MODE_SLOT => {
            if let Ok(p) = packet.decode::<sb::SetCreativeModeSlot>() {
                game.handle_creative_slot(uuid, p.slot, p.item);
            }
        }
        sb::SWING => {
            if let Ok(p) = packet.decode::<sb::Swing>() {
                let animation = if p.hand == 0 { cb::EntityAnimation::SWING_MAIN_HAND } else { 3 };
                game.handle_swing(uuid, animation);
            }
        }
        sb::USE_ITEM_ON => {
            if let Ok(p) = packet.decode::<sb::UseItemOn>() {
                game.handle_use_item_on(uuid, &p);
            }
        }
        other => trace!(id = other, "unhandled play packet"),
    }
}
