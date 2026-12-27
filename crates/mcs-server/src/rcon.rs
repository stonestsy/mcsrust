//! Source RCON remote console protocol over TCP (optional, disabled by default).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::commands::{self, CommandSource};
use crate::game::Server;

const TYPE_RESPONSE: i32 = 0;
const TYPE_COMMAND: i32 = 2;
const TYPE_AUTH_RESPONSE: i32 = 2;
const TYPE_AUTH: i32 = 3;
const MAX_PACKET: i32 = 65_536;

/// Encodes one RCON packet: length prefix, request id, type, body and two NUL bytes.
pub fn encode_packet(id: i32, kind: i32, body: &str) -> Vec<u8> {
    let body = body.as_bytes();
    let mut out = Vec::with_capacity(14 + body.len());
    let len = (10 + body.len()) as i32;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(body);
    out.push(0);
    out.push(0);
    out
}

/// Decodes the packet body (after the length prefix) into `(id, type, payload)`.
pub fn decode_packet_body(buf: &[u8]) -> Option<(i32, i32, String)> {
    if buf.len() < 10 {
        return None;
    }
    let id = i32::from_le_bytes(buf[0..4].try_into().ok()?);
    let kind = i32::from_le_bytes(buf[4..8].try_into().ok()?);
    let body = &buf[8..buf.len().saturating_sub(2)];
    Some((id, kind, String::from_utf8_lossy(body).to_string()))
}

async fn read_packet(stream: &mut TcpStream) -> Option<(i32, i32, String)> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf).await.ok()?;
    let len = i32::from_le_bytes(len_buf);
    if !(10..=MAX_PACKET).contains(&len) {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    stream.read_exact(&mut buf).await.ok()?;
    decode_packet_body(&buf)
}

/// Executes a console command for RCON and returns its textual response.
pub fn execute_command(server: &Arc<Server>, command: &str) -> String {
    let command = command.trim();
    if command.is_empty() {
        return String::new();
    }
    let mut game = server.game.lock().unwrap_or_else(|e| e.into_inner());
    let outcome = commands::execute(&mut game, server, CommandSource::Console, command);
    outcome.message.unwrap_or_default()
}

/// Handles one authenticated RCON connection.
pub async fn handle_client(server: Arc<Server>, mut stream: TcpStream, peer: SocketAddr) {
    let mut authed = false;
    loop {
        let Some((id, kind, body)) = read_packet(&mut stream).await else {
            break;
        };
        match kind {
            TYPE_AUTH => {
                let expected = &server.config.rcon_password;
                if !expected.is_empty() && body == *expected {
                    authed = true;
                    let resp = encode_packet(id, TYPE_AUTH_RESPONSE, "");
                    if stream.write_all(&resp).await.is_err() {
                        break;
                    }
                } else {
                    let resp = encode_packet(-1, TYPE_AUTH_RESPONSE, "");
                    let _ = stream.write_all(&resp).await;
                    tracing::warn!(%peer, "RCON authentication failed");
                    break;
                }
            }
            TYPE_COMMAND => {
                if !authed {
                    let resp = encode_packet(-1, TYPE_RESPONSE, "");
                    let _ = stream.write_all(&resp).await;
                    break;
                }
                let response = execute_command(&server, &body);
                if stream.write_all(&encode_packet(id, TYPE_RESPONSE, &response)).await.is_err() {
                    break;
                }
            }
            _ => {
                let _ = stream.write_all(&encode_packet(id, TYPE_RESPONSE, "")).await;
            }
        }
    }
}

/// Runs the RCON listener until server shutdown.
pub async fn run_rcon(server: Arc<Server>) {
    let addr = format!("0.0.0.0:{}", server.config.rcon_port);
    let listener = match TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!(error = %e, %addr, "failed to bind RCON listener");
            return;
        }
    };
    tracing::info!(%addr, "RCON listening");
    let mut shutdown_rx = server.shutdown_tx.subscribe();
    loop {
        tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, peer)) => {
                        let server = server.clone();
                        tokio::spawn(async move {
                            handle_client(server, stream, peer).await;
                        });
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "RCON accept failed");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::game::Server;

    fn test_server(tag: &str) -> (Arc<Server>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("mcsrust-rcon-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut config = Config::default();
        config.world = dir.join("world").to_string_lossy().to_string();
        config.save_interval = 0;
        config.level_type = "flat".to_string();
        let server = Server::new(config).unwrap();
        (server, dir)
    }

    #[test]
    fn rcon_packet_encoding_roundtrip() {
        let bytes = encode_packet(42, TYPE_AUTH, "secret");
        let len = i32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        assert_eq!(len, bytes.len() - 4);
        let (id, kind, body) = decode_packet_body(&bytes[4..]).unwrap();
        assert_eq!((id, kind, body.as_str()), (42, TYPE_AUTH, "secret"));
    }

    #[test]
    fn rcon_executes_console_commands() {
        let (server, dir) = test_server("exec");
        let response = execute_command(&server, "list");
        assert!(
            response.contains("players online"),
            "unexpected RCON response: {response}"
        );
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn rcon_tcp_auth_and_command() {
        let (server, dir) = test_server("tcp");
        // Reuse the default server but bind an ephemeral listener and handle one client.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_clone = server.clone();
        let accept = tokio::spawn(async move {
            let (stream, peer) = listener.accept().await.unwrap();
            handle_client(server_clone, stream, peer).await;
        });
        let mut client = TcpStream::connect(addr).await.unwrap();
        // Wrong password is rejected with id -1.
        client
            .write_all(&encode_packet(1, TYPE_AUTH, "wrong"))
            .await
            .unwrap();
        let mut len_buf = [0u8; 4];
        client.read_exact(&mut len_buf).await.unwrap();
        let mut body = vec![0u8; i32::from_le_bytes(len_buf) as usize];
        client.read_exact(&mut body).await.unwrap();
        let (id, kind, _) = decode_packet_body(&body).unwrap();
        assert_eq!(id, -1);
        assert_eq!(kind, TYPE_AUTH_RESPONSE);
        drop(client);
        accept.await.unwrap();
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
