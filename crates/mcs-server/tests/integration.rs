//! End-to-end integration tests: a real server task, real TCP sockets and a test client
//! built on `mcs-protocol` that walks status → login → configuration → play.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use mcs_data as data;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::{self, configuration, handshaking, login, status};
use mcs_protocol::{PacketReader, PacketWriter, RawPacket, Reader, Writer};
use mcs_server::config::Config;
use mcs_server::Server;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use uuid::Uuid;

const TEST_MOTD: &str = "integration test server";

struct TestServer {
    server: Arc<Server>,
    addr: std::net::SocketAddr,
    dir: PathBuf,
}

impl TestServer {
    async fn start(tag: &str, tweak: impl FnOnce(&mut Config)) -> TestServer {
        let dir = std::env::temp_dir().join(format!("mcsrust-it-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = probe.local_addr().unwrap();
        drop(probe);

        let mut config = Config::default();
        config.bind = addr.to_string();
        config.world = dir.join("world").to_string_lossy().to_string();
        config.motd = TEST_MOTD.to_string();
        config.view_distance = 3;
        config.simulation_distance = 3;
        config.save_interval = 0;
        config.online_mode = false;
        config.compression_threshold = 256;
        // Gameplay tests rely on the deterministic superflat layout; the noise generator is
        // covered by its own test below.
        config.level_type = "flat".to_string();
        tweak(&mut config);
        config.validate().expect("valid test config");
        let server = Server::new(config).expect("server starts");

        let runner = server.clone();
        tokio::spawn(async move {
            let _ = mcs_server::run(runner).await;
        });
        let mut ready = false;
        for _ in 0..200 {
            if TcpStream::connect(addr).await.is_ok() {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(ready, "server did not start listening");
        TestServer { server, addr, dir }
    }

    async fn shutdown(self) -> Arc<Server> {
        let _ = self.server.shutdown_tx.send(true);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let _ = std::fs::remove_dir_all(&self.dir);
        self.server
    }
}

fn raw(id: i32, f: impl FnOnce(&mut Writer)) -> RawPacket {
    let mut w = Writer::new();
    f(&mut w);
    RawPacket::new(id, w.into_bytes())
}

struct Client {
    reader: PacketReader<OwnedReadHalf>,
    writer: PacketWriter<OwnedWriteHalf>,
}

impl Client {
    async fn connect(addr: std::net::SocketAddr) -> Client {
        let stream = TcpStream::connect(addr).await.expect("connect");
        let _ = stream.set_nodelay(true);
        let (r, w) = stream.into_split();
        Client {
            reader: PacketReader::new(r),
            writer: PacketWriter::new(w),
        }
    }

    async fn send(&mut self, packet: RawPacket) {
        self.writer.send(&packet).await.expect("send packet");
    }

    async fn recv(&mut self) -> RawPacket {
        match tokio::time::timeout(Duration::from_secs(5), self.reader.read_packet()).await {
            Ok(Ok(Some(packet))) => packet,
            Ok(Ok(None)) => panic!("server closed the connection"),
            Ok(Err(e)) => panic!("read error: {e}"),
            Err(_) => panic!("timed out waiting for a packet"),
        }
    }

    /// Reads packets until one with `id` arrives, returning it (others are returned for
    /// inspection by the caller through `on_other`).
    async fn recv_until(&mut self, id: i32, mut on_other: impl FnMut(&RawPacket)) -> RawPacket {
        loop {
            let packet = self.recv().await;
            if packet.id == id {
                return packet;
            }
            on_other(&packet);
        }
    }
}

struct Session {
    uuid: Uuid,
    name: String,
    entity_id: i32,
    registries: Vec<(String, usize)>,
    found_tags: bool,
    found_brand: bool,
    found_flags: bool,
}

impl Session {
    /// Performs handshake → login → configuration and stops when the server enters play.
    async fn join_offline(client: &mut Client, name: &str) -> Session {
        client
            .send(raw(handshaking::SET_PROTOCOL, |w| {
                w.write_varint(775);
                w.write_string("localhost");
                w.write_u16(25565);
                w.write_varint(2);
            }))
            .await;
        client
            .send(raw(login::sb::LOGIN_START, |w| {
                w.write_string(name);
                w.write_uuid(&Uuid::from_u128(1));
            }))
            .await;

        let (uuid, real_name) = loop {
            let packet = client.recv().await;
            match packet.id {
                login::cb::COMPRESS => {
                    let threshold = packet.reader().read_varint().unwrap();
                    assert!(threshold >= 0);
                    client.reader.set_compression(threshold);
                    client.writer.set_compression(threshold);
                }
                login::cb::SUCCESS => {
                    let mut r = packet.reader();
                    let uuid = r.read_uuid().unwrap();
                    let real_name = r.read_string().unwrap();
                    let property_count = r.read_varint().unwrap();
                    assert_eq!(property_count, 0, "offline login has no profile properties");
                    assert!(r.is_empty());
                    break (uuid, real_name);
                }
                login::cb::DISCONNECT => {
                    let reason = packet.reader().read_string().unwrap();
                    panic!("login disconnected: {reason}");
                }
                other => panic!("unexpected login packet 0x{other:02x}"),
            }
        };
        client.send(raw(login::sb::LOGIN_ACKNOWLEDGED, |_| {})).await;

        let mut registries = Vec::new();
        let mut found_tags = false;
        let mut found_brand = false;
        let mut found_flags = false;
        loop {
            let packet = client.recv().await;
            match packet.id {
                configuration::cb::CUSTOM_PAYLOAD => {
                    let mut r = packet.reader();
                    let channel = r.read_string().unwrap();
                    if channel == "minecraft:brand" {
                        found_brand = true;
                        let len = r.read_varint().unwrap();
                        let brand = std::str::from_utf8(r.take_rest()).unwrap_or("");
                        assert_eq!(brand.len(), len as usize);
                    }
                }
                configuration::cb::FEATURE_FLAGS => {
                    let mut r = packet.reader();
                    let count = r.read_varint().unwrap();
                    let mut flags = Vec::new();
                    for _ in 0..count {
                        flags.push(r.read_string().unwrap());
                    }
                    assert!(flags.iter().any(|f| f == "minecraft:vanilla"));
                    found_flags = true;
                }
                configuration::cb::SELECT_KNOWN_PACKS => {
                    let mut r = packet.reader();
                    let count = r.read_varint().unwrap();
                    assert_eq!(count, 1);
                    let ns = r.read_string().unwrap();
                    let id = r.read_string().unwrap();
                    let version = r.read_string().unwrap();
                    assert_eq!((ns.as_str(), id.as_str(), version.as_str()), ("minecraft", "core", data::CORE_PACK_VERSION));
                    client
                        .send(raw(configuration::sb::SELECT_KNOWN_PACKS, |w| {
                            w.write_varint(1);
                            w.write_string("minecraft");
                            w.write_string("core");
                            w.write_string(data::CORE_PACK_VERSION);
                        }))
                        .await;
                }
                configuration::cb::REGISTRY_DATA => {
                    let mut r = packet.reader();
                    let id = r.read_string().unwrap();
                    let count = r.read_varint().unwrap();
                    for _ in 0..count {
                        let _key = r.read_string().unwrap();
                        assert!(!r.read_bool().unwrap(), "registry entries must be key-only");
                    }
                    assert!(r.is_empty(), "trailing bytes in registry data {id}");
                    registries.push((id, count as usize));
                }
                configuration::cb::TAGS => {
                    assert_eq!(packet.body.as_ref(), data::TAGS_BLOB);
                    found_tags = true;
                }
                configuration::cb::FINISH_CONFIGURATION => {
                    client.send(raw(configuration::sb::FINISH_CONFIGURATION, |_| {})).await;
                    break;
                }
                configuration::cb::KEEP_ALIVE => {
                    let id = packet.reader().read_i64().unwrap();
                    client
                        .send(raw(configuration::sb::KEEP_ALIVE, |w| w.write_i64(id)))
                        .await;
                }
                configuration::cb::PING => {
                    let id = packet.reader().read_i32().unwrap();
                    client.send(raw(configuration::sb::PONG, |w| w.write_i32(id))).await;
                }
                configuration::cb::DISCONNECT => panic!("configuration disconnected"),
                other => panic!("unexpected configuration packet 0x{other:02x}"),
            }
        }

        // In play: wait for Join Game and capture the entity id.
        let join = client.recv_until(cb::LOGIN, |other| {
            if other.id == cb::KEEP_ALIVE {
                let id = other.reader().read_i64().unwrap();
                // Keep-alive replies are optional at this stage; nothing to do synchronously.
                let _ = id;
            }
        }).await;
        let entity_id;
        {
            let mut r = join.reader();
            entity_id = r.read_i32().unwrap();
            let hardcore = r.read_bool().unwrap();
            assert!(!hardcore);
            let n = r.read_varint().unwrap();
            let mut names = Vec::new();
            for _ in 0..n {
                names.push(r.read_string().unwrap());
            }
            assert!(names.contains(&"minecraft:overworld".to_string()));
            let _max = r.read_varint().unwrap();
            let view = r.read_varint().unwrap();
            let sim = r.read_varint().unwrap();
            assert!(view >= 1 && sim >= 1);
            let _reduced = r.read_bool().unwrap();
            let _respawn = r.read_bool().unwrap();
            let _limited = r.read_bool().unwrap();
            let dim_type = r.read_varint().unwrap();
            assert_eq!(dim_type, 0);
            let dim_name = r.read_string().unwrap();
            assert_eq!(dim_name, "minecraft:overworld");
            let _seed = r.read_i64().unwrap();
            let _gm = r.read_i8().unwrap();
            let _prev = r.read_i8().unwrap();
            let _debug = r.read_bool().unwrap();
            let _flat = r.read_bool().unwrap();
            assert!(!r.read_bool().unwrap(), "no death location on join");
            let _portal = r.read_varint().unwrap();
            let sea = r.read_varint().unwrap();
            assert_eq!(sea, 63);
            let _secure = r.read_bool().unwrap();
            assert!(r.is_empty(), "trailing bytes in Join Game");
        }

        Session {
            uuid,
            name: real_name,
            entity_id,
            registries,
            found_tags,
            found_brand,
            found_flags,
        }
    }
}

#[tokio::test]
async fn status_ping_reports_protocol_775() {
    let ts = TestServer::start("status", |_| {}).await;
    let mut c = Client::connect(ts.addr).await;
    c.send(raw(handshaking::SET_PROTOCOL, |w| {
        w.write_varint(775);
        w.write_string("localhost");
        w.write_u16(25565);
        w.write_varint(1);
    }))
    .await;
    c.send(raw(status::sb::PING_START, |_| {})).await;
    let packet = c.recv().await;
    assert_eq!(packet.id, status::cb::SERVER_INFO);
    let json_text = packet.reader().read_string().unwrap();
    let json: serde_json::Value = serde_json::from_str(&json_text).unwrap();
    assert_eq!(json["version"]["name"], "26.1.2");
    assert_eq!(json["version"]["protocol"], 775);
    assert_eq!(json["players"]["online"], 0);
    assert_eq!(json["players"]["max"], 20);
    assert_eq!(json["description"]["text"], TEST_MOTD);
    assert_eq!(json["enforcesSecureChat"], false);

    c.send(raw(status::sb::PING, |w| w.write_i64(0x1122_3344_5566_7788))).await;
    let pong = c.recv().await;
    assert_eq!(pong.id, status::cb::PONG);
    assert_eq!(pong.reader().read_i64().unwrap(), 0x1122_3344_5566_7788);
    ts.shutdown().await;
}

#[tokio::test]
async fn full_offline_session_streams_chunks_and_chat() {
    let ts = TestServer::start("session", |config| {
        config.ops = vec!["Alice".to_string()];
    })
    .await;
    let mut c = Client::connect(ts.addr).await;
    let session = Session::join_offline(&mut c, "Alice").await;
    assert_eq!(session.name, "Alice");
    assert_eq!(session.uuid, mcs_server::auth::offline_uuid("Alice"));
    assert!(session.entity_id > 0);
    assert!(session.found_brand);
    assert!(session.found_flags);
    assert!(session.found_tags);
    assert_eq!(session.registries.len(), data::synced_registries().len());
    assert_eq!(session.registries[0].0, "minecraft:worldgen/biome");
    assert_eq!(session.registries[0].1, data::registry("worldgen/biome").unwrap().keys.len());

    // Play loop: answer keep-alives, teleports and chunk batches, verify chunks and chat.
    let mut teleport_answered = false;
    let mut chunks = 0usize;
    let mut chat_echo: Option<String> = None;
    let mut list_reply: Option<String> = None;
    let mut say_reply: Option<String> = None;
    let mut sent_chat = false;
    let mut sent_list = false;
    let mut sent_say = false;

    for _ in 0..600 {
        let packet = c.recv().await;
        match packet.id {
            cb::KEEP_ALIVE => {
                let id = packet.reader().read_i64().unwrap();
                c.send(raw(mcs_protocol::packet::play::sb::KEEP_ALIVE, |w| w.write_i64(id))).await;
            }
            cb::PLAYER_POSITION => {
                let mut r = packet.reader();
                let teleport_id = r.read_varint().unwrap();
                let x = r.read_f64().unwrap();
                let y = r.read_f64().unwrap();
                let z = r.read_f64().unwrap();
                let dx = r.read_f64().unwrap();
                let dy = r.read_f64().unwrap();
                let dz = r.read_f64().unwrap();
                let yaw = r.read_f32().unwrap();
                let pitch = r.read_f32().unwrap();
                let flags = r.read_i32().unwrap();
                assert_eq!(flags, 0);
                assert_eq!((dx, dy, dz), (0.0, 0.0, 0.0));
                assert!(r.is_empty());
                assert_eq!((x, y, z), (0.5, -60.0, 0.5));
                c.send(raw(mcs_protocol::packet::play::sb::TELEPORT_CONFIRM, |w| w.write_varint(teleport_id))).await;
                c.send(raw(mcs_protocol::packet::play::sb::MOVE_PLAYER_POS_ROT, |w| {
                    w.write_f64(x);
                    w.write_f64(y);
                    w.write_f64(z);
                    w.write_f32(yaw);
                    w.write_f32(pitch);
                    w.write_u8(1);
                }))
                .await;
                c.send(raw(mcs_protocol::packet::play::sb::PLAYER_LOADED, |_| {})).await;
                teleport_answered = true;
            }
            cb::CHUNK_BATCH_FINISHED => {
                let _batch = packet.reader().read_varint().unwrap();
                c.send(raw(mcs_protocol::packet::play::sb::CHUNK_BATCH_RECEIVED, |w| w.write_f32(32.0))).await;
                if chunks >= 9 && !sent_chat {
                    sent_chat = true;
                    let now_ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_millis() as i64;
                    c.send(raw(mcs_protocol::packet::play::sb::CHAT_MESSAGE, |w| {
                        w.write_string("hello from the integration test");
                        w.write_i64(now_ms);
                        w.write_i64(0);
                        w.write_bool(false);
                        w.write_varint(0);
                        w.write_fixed(&[0, 0, 0]);
                        w.write_u8(0);
                    }))
                    .await;
                }
                if chunks >= 12 && !sent_list {
                    sent_list = true;
                    c.send(raw(mcs_protocol::packet::play::sb::CHAT_COMMAND, |w| {
                        w.write_string("list");
                    }))
                    .await;
                }
                if chunks >= 15 && !sent_say {
                    sent_say = true;
                    c.send(raw(mcs_protocol::packet::play::sb::CHAT_COMMAND, |w| {
                        w.write_string("say say-hello");
                    }))
                    .await;
                }
            }
            cb::MAP_CHUNK => {
                let mut r = packet.reader();
                let _x = r.read_i32().unwrap();
                let _z = r.read_i32().unwrap();
                let hm_count = r.read_varint().unwrap();
                assert_eq!(hm_count, 3);
                for expected_type in [1, 4, 5] {
                    assert_eq!(r.read_varint().unwrap(), expected_type);
                    let count = r.read_varint().unwrap();
                    assert_eq!(count, 37);
                    for _ in 0..count {
                        r.read_i64().unwrap();
                    }
                }
                let chunk_data = r.read_byte_array(1 << 20).unwrap();
                // 24 sections in the overworld; the first holds the superflat layers.
                let mut sr = Reader::new(chunk_data);
                for section in 0..24 {
                    let non_air = sr.read_i16().unwrap();
                    let fluid = sr.read_i16().unwrap();
                    let bits = sr.read_u8().unwrap();
                    let mut palette = Vec::new();
                    if bits == 0 {
                        palette.push(sr.read_varint().unwrap());
                    } else if bits <= 8 {
                        let n = sr.read_varint().unwrap();
                        for _ in 0..n {
                            palette.push(sr.read_varint().unwrap());
                        }
                        let per_long = 64 / usize::from(bits);
                        for _ in 0..4096usize.div_ceil(per_long) {
                            sr.read_i64().unwrap();
                        }
                    } else {
                        let per_long = 64 / usize::from(bits);
                        for _ in 0..4096usize.div_ceil(per_long) {
                            sr.read_i64().unwrap();
                        }
                    }
                    let biome_bits = sr.read_u8().unwrap();
                    if biome_bits == 0 {
                        assert_eq!(sr.read_varint().unwrap(), i32::from(data::biome_id("plains").unwrap() as u8));
                    } else {
                        let n = sr.read_varint().unwrap();
                        for _ in 0..n {
                            sr.read_varint().unwrap();
                        }
                        let per_long = 64 / usize::from(biome_bits);
                        for _ in 0..64usize.div_ceil(per_long) {
                            sr.read_i64().unwrap();
                        }
                    }
                    if section == 0 {
                        assert_eq!(non_air, 1024);
                        assert_eq!(fluid, 0);
                        assert_eq!(bits, 4);
                        assert!(palette.contains(&i32::from(data::default_state("bedrock").unwrap())));
                        assert!(palette.contains(&i32::from(data::default_state("grass_block").unwrap())));
                    } else {
                        assert_eq!(non_air, 0);
                        assert_eq!(bits, 0);
                        assert_eq!(palette, vec![0]);
                    }
                }
                assert!(sr.is_empty(), "trailing bytes in chunk data");
                let block_entities = r.read_varint().unwrap();
                assert_eq!(block_entities, 0);
                for _ in 0..4 {
                    let count = r.read_varint().unwrap();
                    for _ in 0..count {
                        r.read_i64().unwrap();
                    }
                }
                let sky_arrays = r.read_varint().unwrap();
                for _ in 0..sky_arrays {
                    let len = r.read_byte_array(4096).unwrap().len();
                    assert_eq!(len, 2048);
                }
                let block_arrays = r.read_varint().unwrap();
                assert_eq!(block_arrays, 0);
                assert!(r.is_empty(), "trailing bytes in chunk packet");
                chunks += 1;
            }
            cb::PLAYER_CHAT => {
                let mut r = packet.reader();
                let _global = r.read_varint().unwrap();
                let sender = r.read_uuid().unwrap();
                let _index = r.read_varint().unwrap();
                assert!(!r.read_bool().unwrap(), "offline chat has no signature");
                let message = r.read_string().unwrap();
                let _timestamp = r.read_i64().unwrap();
                let _salt = r.read_i64().unwrap();
                let prev = r.read_varint().unwrap();
                assert_eq!(prev, 0);
                assert!(!r.read_bool().unwrap(), "no unsigned content");
                assert_eq!(r.read_varint().unwrap(), 0);
                let holder = r.read_varint().unwrap();
                assert_eq!(holder, 1, "chat type holder id 0 -> wire value 1");
                let (_, consumed) = mcs_nbt::Tag::parse_anon_prefix(r.peek_rest()).unwrap();
                let _ = consumed;
                assert_eq!(sender, session.uuid);
                chat_echo = Some(message);
            }
            cb::SYSTEM_CHAT => {
                let r = packet.reader();
                let tag = mcs_nbt::Tag::parse_anon_prefix(r.peek_rest()).ok();
                let plain = tag.map(|(tag, _)| mcs_nbt::component_to_plain(&tag)).unwrap_or_default();
                if plain.contains("players online") {
                    list_reply = Some(plain);
                }
            }
            cb::PROFILELESS_CHAT => {
                let r = packet.reader();
                let (tag, _) = mcs_nbt::Tag::parse_anon_prefix(r.peek_rest()).unwrap();
                let plain = mcs_nbt::component_to_plain(&tag);
                say_reply = Some(plain);
            }
            cb::KICK_DISCONNECT => panic!("kicked during the session"),
            _ => {}
        }
        if teleport_answered && chunks >= 16 && chat_echo.is_some() && list_reply.is_some() && say_reply.is_some() {
            break;
        }
    }

    assert!(teleport_answered, "never received a player position");
    assert!(chunks >= 16, "expected chunk streaming, got {chunks} chunks");
    assert_eq!(chat_echo.as_deref(), Some("hello from the integration test"));
    let list = list_reply.expect("no /list reply");
    assert!(list.contains("There are 1 of a max of 20 players online: Alice"), "unexpected /list reply: {list}");
    assert_eq!(say_reply.as_deref(), Some("say-hello"));
    drop(c);
    ts.shutdown().await;
}

#[tokio::test]
async fn online_mode_login_uses_rsa_encryption_and_has_joined() {
    // Mock Mojang session server.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    let requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let requests_thread = requests.clone();
    let profile_uuid = Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
    let uuid_hex = profile_uuid.simple().to_string();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = Vec::new();
            let mut tmp = [0u8; 2048];
            loop {
                match sock.read(&mut tmp).await {
                    Ok(0) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&tmp[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let request = String::from_utf8_lossy(&buf).to_string();
            requests_thread
                .lock()
                .unwrap()
                .push(request.lines().next().unwrap_or("").to_string());
            let body = format!(
                r#"{{"id":"{uuid_hex}","name":"OnlineUser","properties":[{{"name":"textures","value":"dGVzdA==","signature":"c2ln"}}]}}"#
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(response.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });

    let mock_url = format!("http://{mock_addr}");
    let ts = TestServer::start("online", |config| {
        config.online_mode = true;
        config.session_server = mock_url;
    })
    .await;
    let mut c = Client::connect(ts.addr).await;
    c.send(raw(handshaking::SET_PROTOCOL, |w| {
        w.write_varint(775);
        w.write_string("localhost");
        w.write_u16(25565);
        w.write_varint(2);
    }))
    .await;
    c.send(raw(login::sb::LOGIN_START, |w| {
        w.write_string("OnlineUser");
        w.write_uuid(&Uuid::from_u128(7));
    }))
    .await;

    // Encryption Request
    let packet = c.recv().await;
    assert_eq!(packet.id, login::cb::ENCRYPTION_BEGIN);
    let mut r = packet.reader();
    let server_id = r.read_string().unwrap();
    assert!(server_id.is_empty());
    let public_key = r.read_byte_array(4096).unwrap().to_vec();
    let verify_token = r.read_byte_array(64).unwrap().to_vec();
    assert_eq!(verify_token.len(), 4);
    let should_authenticate = r.read_bool().unwrap();
    assert!(should_authenticate);

    // Client side of the handshake: RSA(PKCS#1 v1.5) over a fresh shared secret.
    use rsa::pkcs8::DecodePublicKey;
    let public = rsa::RsaPublicKey::from_public_key_der(&public_key).expect("valid SPKI public key");
    let secret = [0x5au8; 16];
    let mut rng = rand::thread_rng();
    let encrypted_secret = public.encrypt(&mut rng, rsa::Pkcs1v15Encrypt, &secret).unwrap();
    let encrypted_token = public.encrypt(&mut rng, rsa::Pkcs1v15Encrypt, &verify_token).unwrap();
    c.send(raw(login::sb::ENCRYPTION_BEGIN, |w| {
        w.write_byte_array(&encrypted_secret);
        w.write_byte_array(&encrypted_token);
    }))
    .await;
    c.reader.enable_encryption(&secret);
    c.writer.enable_encryption(&secret);

    // Login Success now arrives over the encrypted stream.
    let (uuid, name, property_count) = loop {
        let packet = c.recv().await;
        match packet.id {
            login::cb::COMPRESS => {
                let threshold = packet.reader().read_varint().unwrap();
                c.reader.set_compression(threshold);
                c.writer.set_compression(threshold);
            }
            login::cb::SUCCESS => {
                let mut r = packet.reader();
                let uuid = r.read_uuid().unwrap();
                let name = r.read_string().unwrap();
                let count = r.read_varint().unwrap();
                for _ in 0..count {
                    let _name = r.read_string().unwrap();
                    let _value = r.read_string().unwrap();
                    let _sig = r.read_option(|r| r.read_string()).unwrap();
                }
                break (uuid, name, count);
            }
            login::cb::DISCONNECT => panic!("online login rejected"),
            other => panic!("unexpected login packet 0x{other:02x}"),
        }
    };
    assert_eq!(uuid, profile_uuid);
    assert_eq!(name, "OnlineUser");
    assert_eq!(property_count, 1);

    // Verify the session server saw a valid hasJoined request with the right hash.
    c.send(raw(login::sb::LOGIN_ACKNOWLEDGED, |_| {})).await;
    // Complete configuration so the session is fully established.
    loop {
        let packet = c.recv().await;
        match packet.id {
            configuration::cb::SELECT_KNOWN_PACKS => {
                c.send(raw(configuration::sb::SELECT_KNOWN_PACKS, |w| {
                    w.write_varint(1);
                    w.write_string("minecraft");
                    w.write_string("core");
                    w.write_string(data::CORE_PACK_VERSION);
                }))
                .await;
            }
            configuration::cb::FINISH_CONFIGURATION => {
                c.send(raw(configuration::sb::FINISH_CONFIGURATION, |_| {})).await;
                break;
            }
            configuration::cb::KEEP_ALIVE => {
                let id = packet.reader().read_i64().unwrap();
                c.send(raw(configuration::sb::KEEP_ALIVE, |w| w.write_i64(id))).await;
            }
            configuration::cb::DISCONNECT => panic!("configuration disconnect"),
            _ => {}
        }
    }

    let expected_hash = mcs_server::auth::server_hash("", &secret, &public_key);
    let seen = requests.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "expected exactly one hasJoined call, got {seen:?}");
    assert!(seen[0].starts_with("GET /session/minecraft/hasJoined?"), "request: {}", seen[0]);
    assert!(seen[0].contains(&format!("username=OnlineUser")), "request: {}", seen[0]);
    assert!(seen[0].contains(&format!("serverId={expected_hash}")), "request: {}", seen[0]);
    drop(c);
    ts.shutdown().await;
}

#[tokio::test]
async fn wrong_protocol_version_is_disconnected_in_login() {
    let ts = TestServer::start("protocol", |_| {}).await;
    let mut c = Client::connect(ts.addr).await;
    c.send(raw(handshaking::SET_PROTOCOL, |w| {
        w.write_varint(774);
        w.write_string("localhost");
        w.write_u16(25565);
        w.write_varint(2);
    }))
    .await;
    c.send(raw(login::sb::LOGIN_START, |w| {
        w.write_string("OldClient");
        w.write_uuid(&Uuid::from_u128(1));
    }))
    .await;
    let packet = c.recv().await;
    assert_eq!(packet.id, login::cb::DISCONNECT);
    let reason = packet.reader().read_string().unwrap();
    assert!(reason.contains("26.1.2"), "reason: {reason}");
    let _ = packet::encode::<configuration::cb::FinishConfiguration>;
    ts.shutdown().await;
}

// --- Gameplay integration tests: mining, crafting, containers, dimensions, access lists, combat ---

use mcs_protocol::packet::play::sb;
use mcs_protocol::BlockPos;
use mcs_world::DimensionKind;

async fn wait_until(c: &mut Client, mut pred: impl FnMut(&RawPacket) -> bool) -> RawPacket {
    for _ in 0..4000 {
        let packet = c.recv().await;
        if packet.id == cb::KEEP_ALIVE {
            let id = packet.reader().read_i64().unwrap();
            c.send(raw(sb::KEEP_ALIVE, |w| w.write_i64(id))).await;
            continue;
        }
        if pred(&packet) {
            return packet;
        }
    }
    panic!("expected packet was never received");
}

fn window_click_packet(window_id: i32, state_id: i32, slot: i16, button: i8, mode: i32) -> RawPacket {
    raw(sb::WINDOW_CLICK, |w| {
        w.write_varint(window_id);
        w.write_varint(state_id);
        w.write_i16(slot);
        w.write_i8(button);
        w.write_varint(mode);
        w.write_varint(0); // changed slots
        w.write_bool(false); // cursor item
    })
}

fn player_action_packet(status: i32, pos: BlockPos) -> RawPacket {
    raw(sb::PLAYER_ACTION, |w| {
        w.write_varint(status);
        w.write_pos(pos);
        w.write_i8(1);
        w.write_varint(0);
    })
}

fn use_item_on_packet(pos: BlockPos, direction: i32, sequence: i32) -> RawPacket {
    raw(sb::USE_ITEM_ON, |w| {
        w.write_varint(0);
        w.write_pos(pos);
        w.write_varint(direction);
        w.write_f32(0.5);
        w.write_f32(0.5);
        w.write_f32(0.5);
        w.write_bool(false);
        w.write_bool(false);
        w.write_varint(sequence);
    })
}

/// Parses `container_set_content` into `(window_id, state_id, items)`.
fn content_of(packet: &RawPacket) -> Option<(i32, i32, Vec<sb::ItemStack>)> {
    if packet.id != cb::CONTAINER_SET_CONTENT {
        return None;
    }
    let mut r = packet.reader();
    let window_id = r.read_varint().ok()?;
    let state_id = r.read_varint().ok()?;
    let count = r.read_varint().ok()?;
    let mut items = Vec::new();
    for _ in 0..count {
        items.push(sb::ItemStack::read(&mut r).ok()?);
    }
    let _carried = sb::ItemStack::read(&mut r).ok()?;
    Some((window_id, state_id, items))
}

async fn login_expect_disconnect(addr: std::net::SocketAddr, name: &str) -> String {
    let mut c = Client::connect(addr).await;
    c.send(raw(handshaking::SET_PROTOCOL, |w| {
        w.write_varint(775);
        w.write_string("localhost");
        w.write_u16(25565);
        w.write_varint(2);
    }))
    .await;
    c.send(raw(login::sb::LOGIN_START, |w| {
        w.write_string(name);
        w.write_uuid(&Uuid::from_u128(1));
    }))
    .await;
    loop {
        let packet = c.recv().await;
        match packet.id {
            login::cb::DISCONNECT => return packet.reader().read_string().unwrap(),
            login::cb::COMPRESS => {
                let threshold = packet.reader().read_varint().unwrap();
                c.reader.set_compression(threshold);
                c.writer.set_compression(threshold);
            }
            login::cb::SUCCESS => panic!("{name} was unexpectedly allowed to log in"),
            other => panic!("unexpected login packet 0x{other:02x}"),
        }
    }
}

#[tokio::test]
async fn survival_mining_respects_hardness_and_drops() {
    let ts = TestServer::start("mining", |config| {
        config.difficulty = 0;
    })
    .await;
    let mut c = Client::connect(ts.addr).await;
    let session = Session::join_offline(&mut c, "Miner").await;
    let uuid = session.uuid;

    let stone = data::default_state("stone").unwrap();
    let pickaxe = data::item_id("diamond_pickaxe").unwrap();
    let cobble = data::item_id("cobblestone").unwrap();
    let pos = BlockPos::new(2, -60, 0);
    let quick_pos = BlockPos::new(3, -60, 1);
    {
        let mut game = ts.server.game.lock().unwrap();
        game.set_block_and_broadcast(DimensionKind::Overworld, pos, stone, None);
        game.set_block_and_broadcast(DimensionKind::Overworld, quick_pos, stone, None);
        let player = game.players.get_mut(&uuid).unwrap();
        player.inventory[36] = sb::ItemStack::new(pickaxe, 1);
        player.held_slot = 0;
        // Stand next to the block so the dropped item entity gets picked up.
        player.x = 3.5;
        player.y = -60.0;
        player.z = 0.5;
        player.on_ground = true;
    }

    // Start digging, wait for the hardness/tool time (1.5 * 1.5 / 8 ≈ 0.28 s), then finish.
    c.send(player_action_packet(0, pos)).await;
    tokio::time::sleep(Duration::from_millis(450)).await;
    c.send(player_action_packet(2, pos)).await;
    wait_until(&mut c, |p| {
        if p.id != cb::BLOCK_UPDATE {
            return false;
        }
        let mut r = p.reader();
        let loc = r.read_pos().unwrap();
        let state = r.read_varint().unwrap();
        loc == pos && state == 0
    })
    .await;

    {
        let mut game = ts.server.game.lock().unwrap();
        assert_eq!(game.world.get_block(DimensionKind::Overworld, pos.x, pos.y, pos.z), 0);
    }
    // The block drop spawns as an item entity and is picked up a moment later.
    let mut dropped = 0;
    for _ in 0..60 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let game = ts.server.game.lock().unwrap();
        let player = game.players.get(&uuid).unwrap();
        dropped = player
            .inventory
            .iter()
            .filter(|item| item.item_id == cobble)
            .map(|item| item.count)
            .sum();
        if dropped > 0 {
            break;
        }
    }
    assert_eq!(dropped, 1, "stone should drop exactly one cobblestone");

    // Finishing immediately (before the required time) must not break the block.
    c.send(player_action_packet(0, quick_pos)).await;
    c.send(player_action_packet(2, quick_pos)).await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    {
        let game = ts.server.game.lock().unwrap();
        assert_eq!(
            game.world.loaded_chunk(DimensionKind::Overworld, pos_to_chunk(quick_pos))
                .map(|chunk| chunk.get_block(game.world.info(DimensionKind::Overworld), quick_pos.x, quick_pos.y, quick_pos.z)),
            Some(stone),
            "instant finish must be rejected in survival"
        );
    }
    c.send(player_action_packet(1, quick_pos)).await;
    drop(c);
    ts.shutdown().await;
}

fn pos_to_chunk(pos: BlockPos) -> mcs_world::ChunkPos {
    mcs_world::ChunkPos::from_block(pos.x, pos.z)
}

#[tokio::test]
async fn mining_requires_a_proper_tool_for_drops() {
    let ts = TestServer::start("tool", |config| {
        config.difficulty = 0;
    })
    .await;
    let mut c = Client::connect(ts.addr).await;
    let session = Session::join_offline(&mut c, "BareHands").await;
    let uuid = session.uuid;
    let stone = data::default_state("stone").unwrap();
    let cobble = data::item_id("cobblestone").unwrap();
    let pos = BlockPos::new(1, -60, 0);
    {
        let mut game = ts.server.game.lock().unwrap();
        game.set_block_and_broadcast(DimensionKind::Overworld, pos, stone, None);
        // Empty the inventory so only mined drops appear.
        let player = game.players.get_mut(&uuid).unwrap();
        player.inventory = [sb::ItemStack::EMPTY; 46];
    }
    c.send(player_action_packet(0, pos)).await;
    // Bare hand: 1.5 * 5 / 1 = 7.5 s. Wait a little longer than that.
    tokio::time::sleep(Duration::from_millis(7750)).await;
    c.send(player_action_packet(2, pos)).await;
    wait_until(&mut c, |p| {
        if p.id != cb::BLOCK_UPDATE {
            return false;
        }
        let mut r = p.reader();
        let loc = r.read_pos().unwrap();
        let state = r.read_varint().unwrap();
        loc == pos && state == 0
    })
    .await;
    let game = ts.server.game.lock().unwrap();
    let player = game.players.get(&uuid).unwrap();
    let dropped: i32 = player
        .inventory
        .iter()
        .filter(|item| item.item_id == cobble)
        .map(|item| item.count)
        .sum();
    assert_eq!(dropped, 0, "mining stone by hand must not drop cobblestone");
    drop(game);
    drop(c);
    ts.shutdown().await;
}

#[tokio::test]
async fn crafting_grid_and_chest_window_clicks() {
    let ts = TestServer::start("containers", |config| {
        config.difficulty = 0;
    })
    .await;
    let mut c = Client::connect(ts.addr).await;
    let session = Session::join_offline(&mut c, "Crafter").await;
    let uuid = session.uuid;
    let planks = data::item_id("oak_planks").unwrap();
    let table = data::item_id("crafting_table").unwrap();
    let dirt = data::item_id("dirt").unwrap();

    // --- 2x2 player crafting: four planks -> crafting table ---
    {
        let mut game = ts.server.game.lock().unwrap();
        let player = game.players.get_mut(&uuid).unwrap();
        player.inventory = [sb::ItemStack::EMPTY; 46];
        player.cursor = sb::ItemStack::new(planks, 4);
    }
    // Right-click one plank into each of the four grid slots (1..=4).
    for slot in 1..=4i16 {
        c.send(window_click_packet(0, 0, slot, 1, 0)).await;
    }
    // Pick up the crafted result from slot 0.
    c.send(window_click_packet(0, 0, 0, 0, 0)).await;
    // Place it into hotbar slot 0 (window slot 36).
    c.send(window_click_packet(0, 0, 36, 0, 0)).await;
    wait_until(&mut c, |p| {
        content_of(p).is_some_and(|(window_id, _, items)| {
            window_id == 0
                && items.get(36).is_some_and(|item| item.item_id == table && item.count == 1)
        })
    })
    .await;
    {
        let game = ts.server.game.lock().unwrap();
        let player = game.players.get(&uuid).unwrap();
        assert!(player.inventory[0].is_empty(), "result slot must be empty again");
        assert!(player.inventory[1..5].iter().all(|item| item.is_empty()), "grid must be consumed");
        assert_eq!(player.inventory[36], sb::ItemStack::new(table, 1));
    }

    // --- Chest: open, shift-click dirt in, close, reopen and verify persistence ---
    let chest_pos = BlockPos::new(1, -60, 1);
    {
        let mut game = ts.server.game.lock().unwrap();
        let chest_state = data::default_state("chest").unwrap();
        game.set_block_and_broadcast(DimensionKind::Overworld, chest_pos, chest_state, None);
        let player = game.players.get_mut(&uuid).unwrap();
        player.inventory[36] = sb::ItemStack::new(dirt, 2);
    }
    c.send(use_item_on_packet(chest_pos, 1, 1)).await;
    let window_id = {
        let open = wait_until(&mut c, |p| p.id == cb::OPEN_SCREEN).await;
        let mut r = open.reader();
        let window_id = r.read_varint().unwrap();
        let inventory_type = r.read_varint().unwrap();
        assert_eq!(inventory_type, 2, "chest opens a generic_9x3 menu");
        window_id
    };
    assert!(window_id >= 1);
    wait_until(&mut c, |p| {
        content_of(p).is_some_and(|(id, _, items)| id == window_id && items.len() == 63)
    })
    .await;
    // Shift-click the hotbar slot holding dirt (window slot 27 + 27 = 54) into the chest.
    c.send(window_click_packet(window_id, 0, 54, 0, 1)).await;
    wait_until(&mut c, |p| {
        content_of(p).is_some_and(|(id, _, items)| {
            id == window_id && items.first() == Some(&sb::ItemStack::new(dirt, 2))
        })
    })
    .await;
    c.send(raw(sb::CONTAINER_CLOSE, |w| w.write_varint(window_id))).await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    {
        let game = ts.server.game.lock().unwrap();
        let stored = game.chests.get(&(DimensionKind::Overworld, chest_pos)).expect("chest stored");
        assert_eq!(stored[0], sb::ItemStack::new(dirt, 2));
        let player = game.players.get(&uuid).unwrap();
        assert!(player.inventory[36].is_empty(), "dirt moved out of the hotbar");
    }
    // Reopen: the chest still holds the dirt.
    c.send(use_item_on_packet(chest_pos, 1, 2)).await;
    let reopened = {
        let open = wait_until(&mut c, |p| p.id == cb::OPEN_SCREEN).await;
        open.reader().read_varint().unwrap()
    };
    assert_ne!(reopened, window_id, "window ids increment per opened container");
    wait_until(&mut c, |p| {
        content_of(p).is_some_and(|(id, _, items)| {
            id == reopened && items.first() == Some(&sb::ItemStack::new(dirt, 2))
        })
    })
    .await;
    c.send(raw(sb::CONTAINER_CLOSE, |w| w.write_varint(reopened))).await;
    drop(c);
    ts.shutdown().await;
}

#[tokio::test]
async fn dimension_command_switches_dimension_and_persists() {
    let ts = TestServer::start("dimension", |config| {
        config.ops = vec!["Walker".to_string()];
    })
    .await;
    let mut c = Client::connect(ts.addr).await;
    let session = Session::join_offline(&mut c, "Walker").await;

    c.send(raw(sb::CHAT_COMMAND, |w| w.write_string("dimension the_nether"))).await;
    let respawn = wait_until(&mut c, |p| p.id == cb::RESPAWN).await;
    {
        let mut r = respawn.reader();
        let dim_type = r.read_varint().unwrap();
        let dim_name = r.read_string().unwrap();
        assert_eq!(dim_type, data::dimension_type_id("the_nether").unwrap());
        assert_eq!(dim_name, "minecraft:the_nether");
    }
    {
        let mut game = ts.server.game.lock().unwrap();
        assert_eq!(game.players.get(&session.uuid).unwrap().dim, DimensionKind::Nether);
        // The nether generator provides a solid floor at y=32 (netherrack, or soul sand
        // patches that may carry wild nether wart).
        let floor = data::block_name(game.world.get_block(DimensionKind::Nether, 0, 32, 0));
        assert!(matches!(floor, "netherrack" | "soul_sand"), "unexpected nether floor: {floor}");
    }

    c.send(raw(sb::CHAT_COMMAND, |w| w.write_string("dimension the_end"))).await;
    let respawn = wait_until(&mut c, |p| p.id == cb::RESPAWN).await;
    {
        let mut r = respawn.reader();
        let dim_type = r.read_varint().unwrap();
        let dim_name = r.read_string().unwrap();
        assert_eq!(dim_type, data::dimension_type_id("the_end").unwrap());
        assert_eq!(dim_name, "minecraft:the_end");
    }
    {
        let mut game = ts.server.game.lock().unwrap();
        let player = game.players.get(&session.uuid).unwrap();
        assert_eq!(player.dim, DimensionKind::End);
        assert_eq!((player.x, player.y, player.z), (0.5, 64.0, 0.5));
        assert_eq!(
            game.world.get_block(DimensionKind::End, 0, 63, 0),
            data::default_state("end_stone").unwrap()
        );
    }
    drop(c);
    ts.shutdown().await;
}

#[tokio::test]
async fn whitelist_ban_and_pardon_commands() {
    let ts = TestServer::start("access", |config| {
        config.ops = vec!["Mod".to_string()];
        config.difficulty = 0;
    })
    .await;
    let mut moderator = Client::connect(ts.addr).await;
    let _mod_session = Session::join_offline(&mut moderator, "Mod").await;

    // Turn the whitelist on: a new player is rejected with the vanilla message.
    moderator
        .send(raw(sb::CHAT_COMMAND, |w| w.write_string("whitelist on")))
        .await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let reason = login_expect_disconnect(ts.addr, "Stranger").await;
    assert!(reason.contains("not white-listed"), "unexpected reason: {reason}");

    // Whitelisting the name lets the player join.
    moderator
        .send(raw(sb::CHAT_COMMAND, |w| w.write_string("whitelist add Stranger")))
        .await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let mut stranger = Client::connect(ts.addr).await;
    let stranger_session = Session::join_offline(&mut stranger, "Stranger").await;
    assert_eq!(stranger_session.name, "Stranger");

    // Banning kicks the online player and blocks future logins with the reason.
    moderator
        .send(raw(sb::CHAT_COMMAND, |w| w.write_string("ban Stranger griefing")))
        .await;
    let kick = wait_until(&mut stranger, |p| p.id == cb::KICK_DISCONNECT).await;
    let kick_nbt = mcs_nbt::Tag::parse_anon_prefix(kick.reader().peek_rest()).unwrap().0;
    let kick_text = mcs_nbt::component_to_plain(&kick_nbt);
    assert!(kick_text.contains("banned") && kick_text.contains("griefing"), "kick text: {kick_text}");
    let reason = login_expect_disconnect(ts.addr, "Stranger").await;
    assert!(reason.contains("banned") && reason.contains("griefing"), "ban reason: {reason}");

    // Pardoning clears the ban.
    moderator
        .send(raw(sb::CHAT_COMMAND, |w| w.write_string("pardon Stranger")))
        .await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let mut again = Client::connect(ts.addr).await;
    let rejoined = Session::join_offline(&mut again, "Stranger").await;
    assert_eq!(rejoined.name, "Stranger");
    drop(again);
    drop(stranger);
    drop(moderator);
    ts.shutdown().await;
}

#[tokio::test]
async fn combat_damages_mobs_and_player_death_respawns() {
    let ts = TestServer::start("combat", |config| {
        config.difficulty = 0; // no hostile spawns during the test
    })
    .await;
    let mut c = Client::connect(ts.addr).await;
    let session = Session::join_offline(&mut c, "Fighter").await;
    let uuid = session.uuid;

    let pig_id = {
        let mut game = ts.server.game.lock().unwrap();
        let player = game.players.get_mut(&uuid).unwrap();
        player.x = 0.5;
        player.y = -60.0;
        player.z = 0.5;
        game.spawn_mob(mcs_server::mobs::MobKind::Pig, DimensionKind::Overworld, 2.5, -60.0, 0.5)
    };
    c.send(raw(sb::ATTACK, |w| w.write_varint(pig_id))).await;
    let mut damaged = false;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(25)).await;
        let game = ts.server.game.lock().unwrap();
        if game.mobs.get(&pig_id).is_some_and(|mob| mob.health < 10.0) {
            damaged = true;
            break;
        }
    }
    assert!(damaged, "attacking a pig with bare hands should reduce its health");

    // Kill the player through fall damage (bypasses the need for hostile mobs).
    {
        let mut game = ts.server.game.lock().unwrap();
        let player = game.players.get_mut(&uuid).unwrap();
        player.health = 20.0;
        player.last_damage = None;
        assert!(game.damage_player(&uuid, 25.0, mcs_server::game::DamageKind::Fall));
        assert!(game.players.get(&uuid).unwrap().dead);
    }
    let kill = wait_until(&mut c, |p| p.id == cb::PLAYER_COMBAT_KILL).await;
    {
        let mut r = kill.reader();
        let player_id = r.read_varint().unwrap();
        assert_eq!(player_id, session.entity_id);
        let nbt = mcs_nbt::Tag::parse_anon_prefix(r.peek_rest()).unwrap().0;
        let text = mcs_nbt::component_to_plain(&nbt);
        assert!(text.contains("hit the ground too hard"), "death message: {text}");
    }
    // Perform respawn.
    c.send(raw(sb::CLIENT_COMMAND, |w| w.write_varint(0))).await;
    wait_until(&mut c, |p| p.id == cb::RESPAWN).await;
    // Clients keep showing the "Loading terrain" screen until GameEvent 13 arrives after
    // Respawn and the chunk at the player's new position is streamed again.
    wait_until(&mut c, |p| {
        if p.id != cb::GAME_EVENT {
            return false;
        }
        let mut r = p.reader();
        let reason = r.read_u8().unwrap();
        let value = r.read_f32().unwrap();
        reason == 13 && value == 0.0
    })
    .await;
    let mut saw_center_chunk = false;
    wait_until(&mut c, |p| {
        if p.id == cb::MAP_CHUNK {
            let mut r = p.reader();
            if r.read_i32().ok() == Some(0) && r.read_i32().ok() == Some(0) {
                saw_center_chunk = true;
            }
        }
        p.id == cb::CHUNK_BATCH_FINISHED
    })
    .await;
    assert!(
        saw_center_chunk,
        "the chunk at the respawn point must be sent again after respawning"
    );
    c.send(raw(sb::CHUNK_BATCH_RECEIVED, |w| w.write_f32(32.0))).await;
    let mut alive = false;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(25)).await;
        let game = ts.server.game.lock().unwrap();
        if let Some(player) = game.players.get(&uuid) {
            if !player.dead && player.health == 20.0 {
                alive = true;
                assert_eq!(player.dim, DimensionKind::Overworld);
                assert_eq!((player.x, player.y, player.z), (0.5, -60.0, 0.5));
                break;
            }
        }
    }
    assert!(alive, "player should respawn at full health and at the spawn point");
    drop(c);
    ts.shutdown().await;
}

#[tokio::test]
async fn placing_a_torch_sends_block_update_and_light_update() {
    let ts = TestServer::start("light", |config| {
        config.difficulty = 0;
    })
    .await;
    let mut c = Client::connect(ts.addr).await;
    let session = Session::join_offline(&mut c, "Lighter").await;
    let uuid = session.uuid;

    // Acknowledge one chunk batch so the server considers the centre chunk tracked.
    // (Chunks are sent in the first ticks after the join bundle.)
    wait_until(&mut c, |p| p.id == cb::CHUNK_BATCH_FINISHED).await;
    c.send(raw(sb::CHUNK_BATCH_RECEIVED, |w| w.write_f32(32.0))).await;

    let torch = data::default_state("torch").unwrap();
    let torch_item = data::item_id("torch").unwrap();
    {
        let mut game = ts.server.game.lock().unwrap();
        let player = game.players.get_mut(&uuid).unwrap();
        player.inventory[36] = sb::ItemStack::new(torch_item, 8);
        player.held_slot = 0;
    }
    // Click the top face of the grass block at (1, -61, 0): the torch lands at (1, -60, 0).
    let clicked = BlockPos::new(1, -61, 0);
    c.send(use_item_on_packet(clicked, 1, 7)).await;
    wait_until(&mut c, |p| {
        if p.id != cb::BLOCK_UPDATE {
            return false;
        }
        let mut r = p.reader();
        let loc = r.read_pos().unwrap();
        let state = r.read_varint().unwrap();
        loc == BlockPos::new(1, -60, 0) && state == i32::from(torch)
    })
    .await;
    let light = wait_until(&mut c, |p| p.id == cb::UPDATE_LIGHT).await;
    {
        let mut r = light.reader();
        let cx = r.read_varint().unwrap();
        let cz = r.read_varint().unwrap();
        assert!((-1..=1).contains(&cx) && (-1..=1).contains(&cz), "light update for a neighbouring chunk, got ({cx}, {cz})");
    }
    let game = ts.server.game.lock().unwrap();
    assert_eq!(game.world.loaded_chunk(DimensionKind::Overworld, mcs_world::ChunkPos::new(0, 0))
        .map(|chunk| chunk.get_block(game.world.info(DimensionKind::Overworld), 1, -60, 0)), Some(torch));
    drop(game);
    drop(c);
    ts.shutdown().await;
}

#[tokio::test]
async fn planting_seeds_and_bone_meal_growth_over_protocol() {
    let ts = TestServer::start("farming", |config| {
        config.difficulty = 0;
    })
    .await;
    let mut c = Client::connect(ts.addr).await;
    let session = Session::join_offline(&mut c, "Farmer").await;
    let uuid = session.uuid;
    // Wait until the server streams the spawn chunk so block updates are broadcast here.
    wait_until(&mut c, |p| p.id == cb::CHUNK_BATCH_FINISHED).await;
    c.send(raw(sb::CHUNK_BATCH_RECEIVED, |w| w.write_f32(32.0))).await;
    let wheat = data::default_state("wheat").unwrap();
    let farmland = data::default_state("farmland").unwrap();
    let seeds = data::item_id("wheat_seeds").unwrap();
    let bone_meal = data::item_id("bone_meal").unwrap();
    {
        let mut game = ts.server.game.lock().unwrap();
        let player = game.players.get_mut(&uuid).unwrap();
        player.inventory[36] = sb::ItemStack::new(seeds, 4);
        player.held_slot = 0;
    }
    // Click the top of the grass block at (1, -61, 0): the seed lands at (1, -60, 0) and the
    // grass below is tilled into farmland.
    let clicked = BlockPos::new(1, -61, 0);
    let crop_pos = BlockPos::new(1, -60, 0);
    c.send(use_item_on_packet(clicked, 1, 11)).await;
    wait_until(&mut c, |p| {
        if p.id != cb::BLOCK_UPDATE {
            return false;
        }
        let mut r = p.reader();
        r.read_pos().unwrap() == crop_pos && r.read_varint().unwrap() == i32::from(wheat)
    })
    .await;
    {
        let mut game = ts.server.game.lock().unwrap();
        assert_eq!(
            game.world.get_block(DimensionKind::Overworld, 1, -61, 0),
            farmland,
            "soil under a planted seed becomes farmland"
        );
        assert_eq!(game.world.get_block(DimensionKind::Overworld, 1, -60, 0), wheat);
        assert_eq!(game.players.get(&uuid).unwrap().inventory[36].count, 3);
    }
    // Bone meal advances the crop's age and consumes one bone meal.
    {
        let mut game = ts.server.game.lock().unwrap();
        let player = game.players.get_mut(&uuid).unwrap();
        player.inventory[36] = sb::ItemStack::new(bone_meal, 2);
    }
    c.send(use_item_on_packet(crop_pos, 1, 12)).await;
    wait_until(&mut c, |p| {
        if p.id != cb::BLOCK_UPDATE {
            return false;
        }
        let mut r = p.reader();
        if r.read_pos().unwrap() != crop_pos {
            return false;
        }
        let state = r.read_varint().unwrap() as u16;
        data::block_name(state) == "wheat"
            && data::state_property(state, "age").and_then(|v| v.parse::<u8>().ok()).unwrap_or(0) > 0
    })
    .await;
    {
        let game = ts.server.game.lock().unwrap();
        assert_eq!(game.players.get(&uuid).unwrap().inventory[36].count, 1, "bone meal consumed");
    }
    drop(c);
    ts.shutdown().await;
}

#[tokio::test]
async fn weather_command_broadcasts_events_and_persists_state() {
    let ts = TestServer::start("weather", |config| {
        config.ops = vec!["Mod".to_string()];
        config.difficulty = 0;
        // Pick a seed whose storm cell at the spawn point is a thunder cell.
        if let Some(seed) = (1..5000i64)
            .find(|s| mcs_server::ticking::thunder_cell_active(*s, 0, 0.5, 0.5))
        {
            config.seed = Some(seed);
        }
    })
    .await;
    let mut c = Client::connect(ts.addr).await;
    let _session = Session::join_offline(&mut c, "Mod").await;
    c.send(raw(sb::CHAT_COMMAND, |w| w.write_string("weather rain 30"))).await;
    wait_until(&mut c, |p| {
        if p.id != cb::GAME_EVENT {
            return false;
        }
        let mut r = p.reader();
        let reason = r.read_u8().unwrap();
        let value = r.read_f32().unwrap();
        reason == 7 && (value - 1.0).abs() < 1e-6
    })
    .await;
    {
        let game = ts.server.game.lock().unwrap();
        assert!(game.world.raining);
        assert!(!game.world.thundering);
        assert_eq!(game.world.weather_ticks, 600, "30 seconds at 20 TPS");
    }
    c.send(raw(sb::CHAT_COMMAND, |w| w.write_string("weather thunder 5"))).await;
    wait_until(&mut c, |p| {
        if p.id != cb::GAME_EVENT {
            return false;
        }
        let mut r = p.reader();
        let reason = r.read_u8().unwrap();
        let value = r.read_f32().unwrap();
        reason == 8 && (value - 1.0).abs() < 1e-6
    })
    .await;
    {
        let game = ts.server.game.lock().unwrap();
        assert!(game.world.raining && game.world.thundering);
        assert_eq!(game.world.weather_ticks, 100);
    }
    c.send(raw(sb::CHAT_COMMAND, |w| w.write_string("weather clear"))).await;
    wait_until(&mut c, |p| {
        if p.id != cb::GAME_EVENT {
            return false;
        }
        let mut r = p.reader();
        let reason = r.read_u8().unwrap();
        let value = r.read_f32().unwrap();
        reason == 7 && value.abs() < 1e-6
    })
    .await;
    {
        let game = ts.server.game.lock().unwrap();
        assert!(!game.world.raining && !game.world.thundering);
    }
    // Weather state is written to mcsrust.meta immediately.
    let meta = std::fs::read_to_string(ts.dir.join("world").join("mcsrust.meta")).unwrap();
    assert!(meta.contains("raining=0"), "meta weather not persisted: {meta}");
    assert!(meta.contains("thundering=0"));
    drop(c);
    ts.shutdown().await;
}

#[tokio::test]
async fn noise_world_generation_streams_seeded_terrain() {
    let ts = TestServer::start("noise", |config| {
        config.level_type = "noise".to_string();
        config.seed = Some(12345);
        config.difficulty = 0;
        config.view_distance = 2;
        config.simulation_distance = 2;
    })
    .await;
    let mut c = Client::connect(ts.addr).await;
    let session = Session::join_offline(&mut c, "Explorer").await;

    // The world reports the configured seed and generator, and spawns on dry land.
    {
        let game = ts.server.game.lock().unwrap();
        assert_eq!(game.world.seed(), 12345);
        assert_eq!(game.world.generator, mcs_world::GeneratorKind::Noise);
        let player = game.players.get(&session.uuid).unwrap();
        assert!(
            player.y >= 64.0,
            "expected a dry spawn at or above sea level, got y={}",
            player.y
        );
    }
    c.send(raw(sb::CHAT_COMMAND, |w| w.write_string("seed"))).await;
    wait_until(&mut c, |p| {
        if p.id != cb::SYSTEM_CHAT {
            return false;
        }
        mcs_nbt::Tag::parse_anon_prefix(p.reader().peek_rest())
            .ok()
            .map(|(tag, _)| mcs_nbt::component_to_plain(&tag))
            .is_some_and(|text| text.contains("Seed: [12345]"))
    })
    .await;

    // Chunks stream and decode; wait for a batch to finish after several chunks arrived.
    let mut chunks = 0usize;
    let mut last_x = 0i32;
    let mut last_z = 0i32;
    wait_until(&mut c, |p| match p.id {
        cb::MAP_CHUNK => {
            let mut r = p.reader();
            last_x = r.read_i32().unwrap();
            last_z = r.read_i32().unwrap();
            chunks += 1;
            false
        }
        cb::CHUNK_BATCH_FINISHED => chunks >= 4,
        _ => false,
    })
    .await;
    assert!(chunks >= 4, "expected streamed noise chunks, got {chunks}");
    let _ = (last_x, last_z);

    // Server-side terrain checks: bedrock floor, solid ground under the spawn point and
    // genuinely varying noise heights across the nearby area.
    {
        let mut game = ts.server.game.lock().unwrap();
        let ow = DimensionKind::Overworld;
        assert_eq!(
            game.world.get_block(ow, 0, -64, 0),
            data::default_state("bedrock").unwrap()
        );
        let (sx, sy, sz) = game.world.spawn_position();
        let (bx, by, bz) = (sx.floor() as i32, sy.floor() as i32, sz.floor() as i32);
        assert!(data::is_solid(game.world.get_block(ow, bx, by - 1, bz)));
        assert!(data::is_air(game.world.get_block(ow, bx, by, bz)));
        let mut heights = std::collections::HashSet::new();
        for x in -8..24 {
            for z in -8..24 {
                for y in (0..120).rev() {
                    let state = game.world.get_block(ow, x, y, z);
                    if !data::is_air(state) && !data::is_liquid(state) {
                        heights.insert(y);
                        break;
                    }
                }
            }
        }
        assert!(
            heights.len() >= 2,
            "expected varying noise terrain heights, got {heights:?}"
        );
    }
    drop(c);
    ts.shutdown().await;
}
