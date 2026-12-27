//! Query (GameSpy4 UDP) listener: handshake and full-stat responses for server browsers.
//!
//! Requests start with `FE FD 09` (handshake) or `FE FD 00` (stat, carrying the session
//! id and a 4-byte challenge token). The challenge token is derived statelessly from the
//! peer address so no per-client state is needed.

use std::net::SocketAddr;
use std::sync::Arc;

use mcs_protocol::VERSION_NAME;

use crate::game::Server;

/// Snapshot of the server data exposed through Query.
#[derive(Debug, Clone, Default)]
pub struct QueryInfo {
    pub motd: String,
    pub map: String,
    pub game_type: String,
    pub game_id: String,
    pub version: String,
    pub plugins: String,
    pub num_players: usize,
    pub max_players: usize,
    pub host_port: u16,
    pub host_ip: String,
    pub players: Vec<String>,
}

/// Deterministic nonzero challenge token for a peer address.
pub fn challenge_token(peer: SocketAddr) -> u32 {
    let mut hash: u32 = 2_166_136_261;
    for byte in peer.ip().to_string().bytes().chain(peer.port().to_be_bytes()) {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(16_777_619);
    }
    if hash == 0 {
        1
    } else {
        hash
    }
}

fn push_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(s.as_bytes());
    out.push(0);
}

fn header(out: &mut Vec<u8>, kind: u8, session: &[u8]) -> bool {
    if session.len() != 4 {
        return false;
    }
    out.push(kind);
    out.extend_from_slice(session);
    out.extend_from_slice(b"splitnum\0\x80\0");
    true
}

fn key_values(out: &mut Vec<u8>, info: &QueryInfo) {
    push_str(out, "hostname");
    push_str(out, &info.motd);
    push_str(out, "gametype");
    push_str(out, &info.game_type);
    push_str(out, "game_id");
    push_str(out, &info.game_id);
    push_str(out, "version");
    push_str(out, &info.version);
    push_str(out, "plugins");
    push_str(out, &info.plugins);
    push_str(out, "map");
    push_str(out, &info.map);
    push_str(out, "numplayers");
    push_str(out, &info.num_players.to_string());
    push_str(out, "maxplayers");
    push_str(out, &info.max_players.to_string());
    push_str(out, "hostport");
    push_str(out, &info.host_port.to_string());
    push_str(out, "hostip");
    push_str(out, &info.host_ip);
}

/// Builds the handshake response (`0x09 <session> ...`).
pub fn handshake_response(session: &[u8], info: &QueryInfo) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    if !header(&mut out, 0x09, session) {
        return None;
    }
    key_values(&mut out, info);
    out.push(0);
    Some(out)
}

/// Builds the challenge response (`0x09 <session> <token>\0`).
pub fn challenge_response(session: &[u8], token: u32) -> Option<Vec<u8>> {
    if session.len() != 4 {
        return None;
    }
    let mut out = Vec::with_capacity(16);
    out.push(0x09);
    out.extend_from_slice(session);
    push_str(&mut out, &token.to_string());
    Some(out)
}

/// Builds the full stat response (`0x00 <session> ...` including the player list).
pub fn full_stat_response(session: &[u8], info: &QueryInfo) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    if !header(&mut out, 0x00, session) {
        return None;
    }
    key_values(&mut out, info);
    out.push(0);
    for name in &info.players {
        push_str(&mut out, name);
    }
    out.push(0);
    Some(out)
}

/// Handles one UDP datagram and returns the response bytes, if any.
pub fn handle_query_packet(packet: &[u8], peer: SocketAddr, info: &QueryInfo) -> Option<Vec<u8>> {
    if packet.len() < 7 || packet[0] != 0xFE || packet[1] != 0xFD {
        return None;
    }
    let session = &packet[3..7];
    match packet[2] {
        0x09 => {
            if packet.len() < 7 {
                return None;
            }
            handshake_response(session, info)
        }
        0x00 => {
            if packet.len() < 11 {
                return None;
            }
            let token = u32::from_be_bytes([packet[7], packet[8], packet[9], packet[10]]);
            let expected = challenge_token(peer);
            if token != expected {
                challenge_response(session, expected)
            } else {
                full_stat_response(session, info)
            }
        }
        _ => None,
    }
}

/// Runs the Query UDP listener until the socket errors.
pub async fn run_query(server: Arc<Server>) -> std::io::Result<()> {
    let port = server.config.query_port;
    let addr = format!("0.0.0.0:{port}");
    let socket = tokio::net::UdpSocket::bind(&addr).await?;
    let bind_ip = server.config.bind_addr().ip();
    let host_ip = if bind_ip.is_unspecified() {
        "127.0.0.1".to_string()
    } else {
        bind_ip.to_string()
    };
    let host_port = server.config.bind_addr().port();
    tracing::info!(address = %addr, "query listener started");
    let mut buf = [0u8; 2048];
    loop {
        let (len, peer) = match socket.recv_from(&mut buf).await {
            Ok(value) => value,
            Err(e) => {
                tracing::debug!(error = %e, "query receive failed");
                continue;
            }
        };
        let info = {
            let game = server.game.lock().unwrap_or_else(|e| e.into_inner());
            QueryInfo {
                motd: server.config.motd.clone(),
                map: "world".to_string(),
                game_type: "SMP".to_string(),
                game_id: "MINECRAFT".to_string(),
                version: VERSION_NAME.to_string(),
                plugins: String::new(),
                num_players: game.players.len(),
                max_players: server.config.max_players,
                host_port,
                host_ip: host_ip.clone(),
                players: game.players.values().map(|p| p.name.clone()).collect(),
            }
        };
        if let Some(response) = handle_query_packet(&buf[..len], peer, &info) {
            let _ = socket.send_to(&response, peer).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> QueryInfo {
        QueryInfo {
            motd: "A test server".into(),
            map: "world".into(),
            game_type: "SMP".into(),
            game_id: "MINECRAFT".into(),
            version: "26.1.2".into(),
            plugins: String::new(),
            num_players: 1,
            max_players: 20,
            host_port: 25565,
            host_ip: "127.0.0.1".into(),
            players: vec!["Alex".into()],
        }
    }

    #[test]
    fn handshake_and_stat_round_trip() {
        let peer: SocketAddr = "127.0.0.1:12345".parse().unwrap();
        let handshake = vec![0xFE, 0xFD, 0x09, 0x01, 0x02, 0x03, 0x04];
        let resp = handle_query_packet(&handshake, peer, &info()).unwrap();
        assert_eq!(resp[0], 0x09);
        assert_eq!(&resp[1..5], &[0x01, 0x02, 0x03, 0x04]);
        let text = String::from_utf8_lossy(&resp);
        assert!(text.contains("hostname\0A test server\0"));
        assert!(text.contains("numplayers\01\0"));
        assert!(text.contains("maxplayers\020\0"));

        // Stat without a valid token gets a challenge token first.
        let mut stat = vec![0xFE, 0xFD, 0x00, 0x01, 0x02, 0x03, 0x04, 0, 0, 0, 0];
        let challenge = handle_query_packet(&stat, peer, &info()).unwrap();
        assert_eq!(challenge[0], 0x09);
        let token_str = String::from_utf8_lossy(&challenge[5..]);
        let token: u32 = token_str.trim_end_matches('\0').parse().unwrap();
        assert_eq!(token, challenge_token(peer));

        // Repeating the request with the token returns the full stat including players.
        stat[7..11].copy_from_slice(&token.to_be_bytes());
        let full = handle_query_packet(&stat, peer, &info()).unwrap();
        assert_eq!(full[0], 0x00);
        let text = String::from_utf8_lossy(&full);
        assert!(text.ends_with("\0Alex\0\0"));
    }
}
