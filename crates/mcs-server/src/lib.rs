//! `mcsrust` – a Rust server for Minecraft Java Edition 26.1.2 (protocol 775).
//!
//! The crate is split into small modules:
//! * [`config`] – `server.toml` configuration,
//! * [`auth`] – offline UUIDs, RSA key exchange and the Mojang session check,
//! * [`game`] – shared game state, players, tick processing and persistence,
//! * [`commands`] – in-game commands and the Brigadier command tree,
//! * [`connection`] – the per-connection protocol state machine,
//! * [`text`] – legacy `§` formatting to JSON and NBT text components.

pub mod anvil;
pub mod auth;
pub mod beds;
pub mod block_entities;
pub mod brewing;
pub mod commands;
pub mod config;
pub mod connection;
pub mod containers;
pub mod dispenser;
pub mod effects;
pub mod enchanting;
pub mod fluids;
pub mod furnace;
pub mod game;
pub mod hopper;
pub mod item_entities;
pub mod item_frames;
pub mod merchant;
pub mod mobs;
pub mod paintings;
pub mod portals;
pub mod potions;
pub mod projectiles;
pub mod query;
pub mod recipes;
pub mod rcon;
pub mod redstone;
pub mod signs;
pub mod survival;
pub mod text;
pub mod ticking;
pub mod vehicles;
pub mod velocity;
pub mod workstations;

pub use config::Config;
pub use game::Server;

/// Starts the stdin console thread. Commands are executed as the console source
/// (permission level 4). Returns immediately.
pub fn spawn_console(server: std::sync::Arc<Server>) {
    std::thread::Builder::new()
        .name("mcsrust-console".to_string())
        .spawn(move || {
            use std::io::BufRead;
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                let Ok(line) = line else { break };
                let line = line.trim().to_string();
                if line.is_empty() {
                    continue;
                }
                let mut game = server.game.lock().unwrap_or_else(|e| e.into_inner());
                let _ = commands::execute(
                    &mut game,
                    &server,
                    commands::CommandSource::Console,
                    &line,
                );
            }
        })
        .ok();
}

/// Runs the server until it is stopped (Ctrl+C, console `stop` or `/stop`).
pub async fn run(server: std::sync::Arc<Server>) -> Result<(), String> {
    use std::time::Duration;

    let addr = server.config.bind_addr();
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("failed to bind {addr}: {e}"))?;
    let local = listener.local_addr().map_err(|e| e.to_string())?;
    tracing::info!(address = %local, "listening");

    if server.config.rcon_enabled {
        let rcon_server = server.clone();
        tokio::spawn(async move {
            rcon::run_rcon(rcon_server).await;
        });
    }

    if server.config.query_enabled {
        let query_server = server.clone();
        tokio::spawn(async move {
            if let Err(e) = query::run_query(query_server).await {
                tracing::warn!(error = %e, "query listener failed");
            }
        });
    }

    let mut shutdown_rx = server.shutdown_tx.subscribe();

    // Tick loop.
    let tick_rate = u32::from(server.config.tick_rate.max(1) as u16);
    let tick_period = Duration::from_nanos(1_000_000_000 / u64::from(tick_rate));
    {
        let server = server.clone();
        let mut tick_shutdown = server.shutdown_tx.subscribe();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(tick_period);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    changed = tick_shutdown.changed() => {
                        if changed.is_err() || *tick_shutdown.borrow() {
                            break;
                        }
                    }
                    _ = interval.tick() => server.tick(),
                }
            }
        });
    }

    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);

    loop {
        tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = &mut ctrl_c => {
                tracing::info!("Ctrl+C received, shutting down");
                let _ = server.shutdown_tx.send(true);
                break;
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, peer)) => {
                        let server = server.clone();
                        tokio::spawn(async move {
                            connection::handle_connection(server, stream, peer).await;
                        });
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "accept failed");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            }
        }
    }

    // Graceful shutdown: kick players, save their data, save the world.
    tracing::info!("stopping server");
    {
        let mut game = server.game.lock().unwrap_or_else(|e| e.into_inner());
        let uuids: Vec<uuid::Uuid> = game.players.keys().copied().collect();
        for uuid in uuids {
            game.kick_player(&uuid, "Server shutting down");
        }
        let saved = game.save_world();
        match saved {
            Ok(n) => tracing::info!(chunks = n, "world saved"),
            Err(e) => tracing::error!(error = %e, "failed to save the world"),
        }
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    tracing::info!("server stopped");
    Ok(())
}
