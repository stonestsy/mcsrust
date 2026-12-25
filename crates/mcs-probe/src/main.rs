//! Independent 26.1.2 client used to verify the mcsrust server end to end.
//!
//! It is built on `ghast-protocol` (a separate, generated protocol implementation) so every
//! packet the server sends is decoded and strictly validated by code that shares nothing
//! with the server.
//!
//! ```text
//! mcs-probe <addr> [name] [seconds] [--chat TEXT] [--command CMD] [--move] [--block-test]
//!           [--expect TEXT]...
//! ```
//!
//! Exit code 0 means: status ping answered, offline login + configuration succeeded, at
//! least one chunk decoded, all received packets decoded strictly and every `--expect`
//! substring was seen in a chat message.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use ghast_protocol::types::chunk::Sections;
use ghast_protocol::types::Uuid;
use ghast_protocol::v26_1::{configuration, handshaking, login, play, status};
use ghast_protocol::{FrameDecoder, FrameEncoder, Packet, PacketSet, RawPacket, chat};

const PROTOCOL: i32 = 775;

#[derive(Debug)]
struct Options {
    addr: String,
    name: String,
    seconds: u64,
    chat: Option<String>,
    command: Option<String>,
    move_test: bool,
    block_test: bool,
    expect: Vec<String>,
}

fn parse_options() -> Result<Options, String> {
    let mut positional: Vec<String> = Vec::new();
    let mut opts = Options {
        addr: "127.0.0.1:25565".to_string(),
        name: "probe".to_string(),
        seconds: 3,
        chat: None,
        command: None,
        move_test: false,
        block_test: false,
        expect: Vec::new(),
    };
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--chat" => opts.chat = Some(iter.next().ok_or("--chat needs a value")?),
            "--command" => opts.command = Some(iter.next().ok_or("--command needs a value")?),
            "--move" => opts.move_test = true,
            "--block-test" => opts.block_test = true,
            "--expect" => opts.expect.push(iter.next().ok_or("--expect needs a value")?),
            _ if arg.starts_with("--") => return Err(format!("unknown option {arg}")),
            _ => positional.push(arg),
        }
    }
    if let Some(addr) = positional.first() {
        opts.addr = addr.clone();
    }
    if let Some(name) = positional.get(1) {
        opts.name = name.clone();
    }
    if let Some(seconds) = positional.get(2) {
        opts.seconds = seconds.parse().map_err(|_| "seconds must be a number")?;
    }
    Ok(opts)
}

struct Conn {
    tcp: TcpStream,
    dec: FrameDecoder,
    enc: FrameEncoder,
    state: u8,
}

impl Conn {
    fn connect(addr: &str) -> std::io::Result<Self> {
        let tcp = TcpStream::connect(addr)?;
        tcp.set_nodelay(true)?;
        tcp.set_read_timeout(Some(Duration::from_millis(20)))?;
        Ok(Conn {
            tcp,
            dec: FrameDecoder::new(),
            enc: FrameEncoder::new(),
            state: 0,
        })
    }

    fn send<P: Packet>(&mut self, p: &P) {
        let raw = RawPacket::from_packet(p).expect("encode packet");
        self.enc.write_raw(&raw).expect("frame packet");
        let out = self.enc.take();
        self.tcp.write_all(&out).expect("write packet");
    }

    fn recv(&mut self) -> Option<RawPacket> {
        loop {
            if let Some(p) = self.dec.next_packet().expect("frame") {
                return Some(p);
            }
            let mut buf = [0u8; 65536];
            match self.tcp.read(&mut buf) {
                Ok(0) => panic!("server closed the connection"),
                Ok(n) => self.dec.push(&buf[..n]),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return None;
                }
                Err(e) => panic!("read: {e}"),
            }
        }
    }
}

fn status_ping(addr: &str, host: &str, port: u16) -> serde_json::Value {
    let mut c = Conn::connect(addr).expect("connect for status");
    c.send(&handshaking::serverbound::SetProtocol {
        protocol_version: PROTOCOL,
        server_host: host.into(),
        server_port: port,
        next_state: 1,
    });
    c.state = 1;
    c.send(&status::serverbound::PingStart {});
    let t0 = Instant::now();
    loop {
        let Some(raw) = c.recv() else {
            assert!(t0.elapsed() < Duration::from_secs(5), "no status response");
            continue;
        };
        match status::clientbound::ClientboundStatusPacket::decode_raw(&raw).expect("decode status") {
            status::clientbound::ClientboundStatusPacket::ServerInfo(info) => {
                let json: serde_json::Value =
                    serde_json::from_str(info.response.as_str()).expect("status json");
                assert_eq!(json["version"]["protocol"], PROTOCOL, "status protocol");
                assert_eq!(json["version"]["name"], "26.1.2", "status version name");
                c.send(&status::serverbound::Ping { time: 1234 });
                let _ = json;
                // Return after pong below.
                let pong = loop {
                    if let Some(raw) = c.recv() {
                        break raw;
                    }
                };
                match status::clientbound::ClientboundStatusPacket::decode_raw(&pong).expect("decode pong") {
                    status::clientbound::ClientboundStatusPacket::Ping(p) => {
                        assert_eq!(p.time, 1234);
                        return serde_json::from_str(info.response.as_str()).unwrap();
                    }
                    other => panic!("unexpected status packet {}", other.name()),
                }
            }
            status::clientbound::ClientboundStatusPacket::Ping(_) => panic!("pong before info"),
        }
    }
}

fn main() {
    let opts = match parse_options() {
        Ok(opts) => opts,
        Err(e) => {
            eprintln!("argument error: {e}");
            std::process::exit(2);
        }
    };
    let (host, port_str) = opts.addr.rsplit_once(':').expect("host:port");
    let port: u16 = port_str.parse().expect("port");
    let mut failures: Vec<String> = Vec::new();

    let status = status_ping(&opts.addr, host, port);
    println!(
        "status ok: {} players {}/{}",
        status["version"]["name"].as_str().unwrap_or("?"),
        status["players"]["online"],
        status["players"]["max"]
    );

    let mut c = Conn::connect(&opts.addr).expect("connect for login");
    c.send(&handshaking::serverbound::SetProtocol {
        protocol_version: PROTOCOL,
        server_host: "localhost".into(),
        server_port: port,
        next_state: 2,
    });
    c.state = 2;
    let offline_id = opts.name.bytes().fold(0u128, |acc, b| (acc.wrapping_mul(31).wrapping_add(u128::from(b))) | 1);
    c.send(&login::serverbound::LoginStart {
        username: opts.name.as_str().into(),
        player_uuid: Uuid::from_u128(offline_id),
    });

    let mut counts = std::collections::BTreeMap::<String, usize>::new();
    let mut chat_log: Vec<String> = Vec::new();
    let mut chunks = 0usize;
    let mut chunks_valid = 0usize;
    let mut decode_failures = 0usize;
    let mut block_changes: Vec<(ghast_protocol::types::BlockPos, i32)> = Vec::new();
    let mut login_entity_id: Option<i32> = None;
    let mut player_pos: Option<(f64, f64, f64)> = None;
    let mut start = Instant::now();
    let mut play_since: Option<Instant> = None;
    let mut actions_done = ActionsDone::default();
    let mut block_test_state = BlockTestState::default();
    let mut last_seconds = opts.seconds.max(if opts.block_test { 3 } else { 2 });

    loop {
        if let Some(t) = play_since {
            if t.elapsed() > Duration::from_secs(last_seconds) {
                break;
            }
        }
        assert!(start.elapsed() < Duration::from_secs(last_seconds + 40), "did not reach play in time");
        let raw = match c.recv() {
            Some(raw) => raw,
            None => {
                if c.state == 4 {
                    if let Some(t) = play_since {
                        timed_actions(
                            &opts,
                            &mut c,
                            &mut actions_done,
                            &mut block_test_state,
                            &mut failures,
                            &block_changes,
                            t.elapsed().as_secs_f64(),
                            player_pos,
                        );
                    }
                }
                continue;
            }
        };
        match c.state {
            2 => {
                use login::clientbound::ClientboundLoginPacket as L;
                let p = L::decode_raw(&raw).expect("login decode");
                *counts.entry(p.name().to_string()).or_default() += 1;
                match p {
                    L::Compress(t) => {
                        c.dec.set_compression(t.threshold);
                        c.enc.set_compression(t.threshold);
                    }
                    L::Success(s) => {
                        println!("login success: {} {}", s.username, s.uuid);
                        c.send(&login::serverbound::LoginAcknowledged {});
                        c.state = 3;
                        c.send(&configuration::serverbound::Settings {
                            locale: "en_us".into(),
                            view_distance: 4,
                            chat_flags: 0,
                            chat_colors: true,
                            skin_parts: 0x7f,
                            main_hand: 1,
                            enable_text_filtering: false,
                            enable_server_listing: true,
                            particle_status: configuration::serverbound::SettingsParticleStatus(0),
                        });
                    }
                    L::Disconnect(d) => {
                        failures.push(format!("login disconnect: {}", d.reason));
                        break;
                    }
                    L::EncryptionBegin(_) => {
                        failures.push("server is in online mode".into());
                        break;
                    }
                    other => println!("login: {}", other.name()),
                }
            }
            3 => {
                use configuration::clientbound::ClientboundConfigurationPacket as C;
                use configuration::serverbound as sb;
                let p = match C::decode_raw(&raw) {
                    Ok(p) => p,
                    Err(e) => {
                        failures.push(format!("configuration decode of 0x{:02x}: {e}", raw.id));
                        break;
                    }
                };
                *counts.entry(p.name().to_string()).or_default() += 1;
                match p {
                    C::SelectKnownPacks(k) => {
                        let packs = k
                            .packs
                            .into_iter()
                            .map(|p| sb::SelectKnownPacksPacks {
                                namespace: p.namespace,
                                id: p.id,
                                version: p.version,
                            })
                            .collect();
                        c.send(&sb::SelectKnownPacks { packs });
                    }
                    C::KeepAlive(k) => c.send(&sb::KeepAlive { keep_alive_id: k.keep_alive_id }),
                    C::Ping(p) => c.send(&sb::Pong { id: p.id }),
                    C::FinishConfiguration(_) => {
                        c.send(&sb::FinishConfiguration {});
                        c.state = 4;
                        start = Instant::now();
                        play_since = Some(Instant::now());
                        println!("configuration done");
                    }
                    C::Disconnect(d) => {
                        failures.push(format!("configuration disconnect: {}", chat::nbt_to_plain_text(&d.reason)));
                        break;
                    }
                    _ => {}
                }
            }
            _ => {
                use play::clientbound::ClientboundPlayPacket as P;
                use play::serverbound as sb;
                let p = match P::decode_raw(&raw) {
                    Ok(p) => p,
                    Err(e) => {
                        decode_failures += 1;
                        eprintln!("play decode failure of 0x{:02x} ({:?}): {e}", raw.id, P::name_of(raw.id));
                        if decode_failures > 5 {
                            break;
                        }
                        continue;
                    }
                };
                *counts.entry(p.name().to_string()).or_default() += 1;
                match p {
                    P::KeepAlive(k) => c.send(&sb::KeepAlive { keep_alive_id: k.keep_alive_id }),
                    P::Ping(p) => c.send(&sb::Pong { id: p.id }),
                    P::Position(pos) => {
                        c.send(&sb::TeleportConfirm { teleport_id: pos.teleport_id });
                        c.send(&sb::PositionLook {
                            x: pos.x,
                            y: pos.y,
                            z: pos.z,
                            yaw: pos.yaw,
                            pitch: pos.pitch,
                            flags: play::serverbound::MovementFlags(1),
                        });
                        c.send(&sb::PlayerLoaded {});
                        player_pos = Some((pos.x, pos.y, pos.z));
                    }
                    P::ChunkBatchFinished(_) => c.send(&sb::ChunkBatchReceived { chunks_per_tick: 20.0 }),
                    P::MapChunk(chunk) => {
                        chunks += 1;
                        let mut section_count = 0usize;
                        let mut ok = true;
                        for section in Sections::new(&chunk.chunk_data) {
                            match section {
                                Ok(section) => {
                                    let _ = section.block_count + section.fluid_count;
                                    let _ = section.blocks.get(0);
                                    let _ = section.biomes.get(0);
                                    section_count += 1;
                                }
                                Err(e) => {
                                    ok = false;
                                    failures.push(format!("chunk section decode error at ({},{}): {e}", chunk.x, chunk.z));
                                    break;
                                }
                            }
                        }
                        if ok && section_count == 24 {
                            chunks_valid += 1;
                        } else if ok {
                            failures.push(format!("chunk ({},{}) has {section_count} sections", chunk.x, chunk.z));
                        }
                    }
                    P::BlockChange(change) => {
                        block_changes.push((change.location, change.r#type));
                    }
                    P::SystemChat(m) => {
                        let text = chat::nbt_to_plain_text(&m.content);
                        println!("chat(system): {text}");
                        chat_log.push(text);
                    }
                    P::ProfilelessChat(m) => {
                        let text = format!("{}: {}", chat::nbt_to_plain_text(&m.name), chat::nbt_to_plain_text(&m.message));
                        println!("chat(disguised): {text}");
                        chat_log.push(text);
                    }
                    P::PlayerChat(m) => {
                        let text = format!("<{}> {}", chat::nbt_to_plain_text(&m.network_name), m.plain_message);
                        println!("chat(player): {text}");
                        chat_log.push(text);
                    }
                    P::Login(l) => {
                        login_entity_id = Some(l.entity_id);
                        println!(
                            "join: entity {} dim {} view {} sim {} gm {:?} flat {}",
                            l.entity_id,
                            l.world_state.name,
                            l.view_distance,
                            l.simulation_distance,
                            l.world_state.gamemode,
                            l.world_state.is_flat
                        );
                    }
                    P::StartConfiguration(_) => {
                        c.send(&sb::ConfigurationAcknowledged {});
                        c.state = 3;
                    }
                    P::KickDisconnect(d) => {
                        let text = chat::nbt_to_plain_text(&d.reason);
                        failures.push(format!("kicked: {text}"));
                        break;
                    }
                    _ => {}
                }

                if c.state == 4 {
                    if let Some(t) = play_since {
                        timed_actions(
                            &opts,
                            &mut c,
                            &mut actions_done,
                            &mut block_test_state,
                            &mut failures,
                            &block_changes,
                            t.elapsed().as_secs_f64(),
                            player_pos,
                        );
                    }
                }
            }
        }
    }

    if let Some(t) = play_since {
        let _ = t;
        last_seconds = 0;
    }
    // Give the block test its verification time even if playback ended earlier.
    let _ = last_seconds;

    if let Some(c) = player_pos {
        let _ = c;
    }
    if chunks == 0 {
        failures.push("no chunks received".into());
    }
    if chunks_valid == 0 && chunks > 0 {
        failures.push("no valid chunk sections".into());
    }
    if decode_failures > 0 {
        failures.push(format!("{decode_failures} packet decode failures"));
    }
    for expected in &opts.expect {
        if !chat_log.iter().any(|m| m.contains(expected.as_str())) {
            failures.push(format!("expected chat text not seen: {expected:?}"));
        }
    }
    println!(
        "probe summary: chunks={chunks} valid={chunks_valid} blocks_changed={} packets={}",
        block_changes.len(),
        counts.values().sum::<usize>()
    );
    println!("packet histogram: {counts:?}");
    if block_test_state.reported_failures > 0 {
        failures.push(format!("block test failed ({} failures)", block_test_state.reported_failures));
    }
    let _ = login_entity_id;
    let _ = start;
    if failures.is_empty() {
        println!("PROBE OK");
    } else {
        for f in &failures {
            eprintln!("PROBE FAIL: {f}");
        }
        std::process::exit(1);
    }
}

/// Runs the client actions scheduled relative to the time spent in play.
#[allow(clippy::too_many_arguments)]
fn timed_actions(
    opts: &Options,
    c: &mut Conn,
    actions_done: &mut ActionsDone,
    block_test_state: &mut BlockTestState,
    failures: &mut Vec<String>,
    block_changes: &[(ghast_protocol::types::BlockPos, i32)],
    elapsed: f64,
    player_pos: Option<(f64, f64, f64)>,
) {
    use play::serverbound as sb;

    if !actions_done.chat && opts.chat.is_some() && elapsed > 0.6 {
        actions_done.chat = true;
        let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;
        c.send(&sb::ChatMessage {
            message: opts.chat.as_deref().unwrap().into(),
            timestamp: now_ms,
            salt: 0,
            signature: None,
            offset: 0,
            acknowledged: Bytes::from_static(&[0, 0, 0]),
            checksum: 0,
        });
        println!("sent chat: {}", opts.chat.as_deref().unwrap());
    }
    if !actions_done.command && opts.command.is_some() && elapsed > 0.8 {
        actions_done.command = true;
        let cmd = opts.command.as_deref().unwrap().trim_start_matches('/');
        c.send(&sb::ChatCommand { command: cmd.into() });
        println!("sent command: /{cmd}");
    }
    if opts.move_test && player_pos.is_some() && elapsed > 0.8 && !actions_done.move_started {
        actions_done.move_started = true;
        let (x, y, z) = player_pos.unwrap();
        c.send(&sb::PositionLook {
            x: x + 1.5,
            y,
            z,
            yaw: 90.0,
            pitch: 0.0,
            flags: play::serverbound::MovementFlags(1),
        });
        println!("sent move to x+1.5");
    }
    if opts.move_test && player_pos.is_some() && elapsed > 1.2 && !actions_done.move_returned {
        actions_done.move_returned = true;
        let (x, y, z) = player_pos.unwrap();
        c.send(&sb::PositionLook {
            x,
            y,
            z,
            yaw: 0.0,
            pitch: 0.0,
            flags: play::serverbound::MovementFlags(1),
        });
        println!("sent move back");
    }
    if opts.block_test {
        run_block_test(c, block_test_state, elapsed, player_pos, block_changes, failures);
    }
}

#[derive(Default)]
struct ActionsDone {
    chat: bool,
    command: bool,
    move_started: bool,
    move_returned: bool,
}

#[derive(Default)]
struct BlockTestState {
    /// The block that gets placed (above the clicked block).
    placed_pos: Option<ghast_protocol::types::BlockPos>,
    given_item: bool,
    placed_sent: bool,
    broken_sent: bool,
    placed_verified: bool,
    broken_verified: bool,
    reported_failures: usize,
}

/// Creative-mode block placement then breaking, verified through `block_change` packets.
fn run_block_test(
    c: &mut Conn,
    state: &mut BlockTestState,
    elapsed: f64,
    player_pos: Option<(f64, f64, f64)>,
    block_changes: &[(ghast_protocol::types::BlockPos, i32)],
    failures: &mut Vec<String>,
) {
    use ghast_protocol::defs::p775::types::{UntrustedSlot, UntrustedSlotBodyDefault};
    use ghast_protocol::types::BlockPos;
    use play::serverbound as sb;

    let Some((px, py, pz)) = player_pos else { return };
    let clicked = BlockPos::new(px.floor() as i32 + 2, py.floor() as i32 - 1, pz.floor() as i32 + 2);
    let placed_pos = *state
        .placed_pos
        .get_or_insert_with(|| BlockPos::new(clicked.x, clicked.y + 1, clicked.z));

    if elapsed > 0.6 && !state.given_item {
        state.given_item = true;
        // Put a stack of stone (item id 1) in hotbar slot 36 and select it.
        c.send(&sb::SetCreativeSlot {
            slot: 36,
            item: UntrustedSlot {
                item_count: 64,
                body: Some(UntrustedSlotBodyDefault {
                    item_id: 1,
                    added_component_count: 0,
                    removed_component_count: 0,
                    components: Vec::new(),
                    remove_components: Vec::new(),
                }),
            },
        });
        c.send(&sb::HeldItemSlot { slot_id: 0 });
        println!("block-test: gave stone in creative slot 36");
    }
    if elapsed > 0.9 && !state.placed_sent {
        state.placed_sent = true;
        c.send(&sb::BlockPlace {
            hand: play::serverbound::BlockPlaceHand(0),
            location: clicked,
            direction: 1,
            cursor_x: 0.5,
            cursor_y: 1.0,
            cursor_z: 0.5,
            inside_block: false,
            world_border_hit: false,
            sequence: 1,
        });
        println!("block-test: placing stone at ({}, {}, {})", placed_pos.x, placed_pos.y, placed_pos.z);
    }
    if elapsed > 1.5 && state.placed_sent && !state.placed_verified {
        state.placed_verified = true;
        let ok = block_changes.iter().any(|(pos, state_id)| *pos == placed_pos && *state_id == 1);
        if ok {
            println!("block-test: verified stone placement");
        } else {
            state.reported_failures += 1;
            failures.push(format!(
                "block placement not confirmed at ({}, {}, {})",
                placed_pos.x, placed_pos.y, placed_pos.z
            ));
        }
        state.broken_sent = true;
        c.send(&sb::BlockDig {
            status: 2,
            location: placed_pos,
            face: 1,
            sequence: 2,
        });
        println!("block-test: breaking block at ({}, {}, {})", placed_pos.x, placed_pos.y, placed_pos.z);
    }
    if elapsed > 2.1 && state.broken_sent && !state.broken_verified {
        state.broken_verified = true;
        let ok = block_changes
            .iter()
            .any(|(pos, state_id)| *pos == placed_pos && *state_id == 0);
        if ok {
            println!("block-test: verified block breaking");
        } else {
            state.reported_failures += 1;
            failures.push(format!(
                "block breaking not confirmed at ({}, {}, {})",
                placed_pos.x, placed_pos.y, placed_pos.z
            ));
        }
    }
}
