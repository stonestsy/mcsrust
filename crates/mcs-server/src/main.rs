//! `mcsrust` server entry point.

use std::path::PathBuf;
use std::sync::Arc;

use mcs_server::config::Config;
use mcs_server::Server;
use tracing_subscriber::EnvFilter;

fn print_help() {
    println!(
        "mcsrust {} - Minecraft Java Edition {} (protocol {}) server\n\n\
         USAGE:\n    mcsrust [OPTIONS]\n\n\
         OPTIONS:\n    \
         --config <PATH>    Configuration file (default: server.toml if present)\n    \
         --bind <ADDR>      Override the listen address, e.g. 0.0.0.0:25565\n    \
         --world <DIR>      Override the world directory\n    \
         --online-mode      Require Mojang authentication (overrides the config)\n    \
         --offline-mode     Disable authentication (overrides the config)\n    \
         -h, --help         Print this help\n    \
         -V, --version      Print the version",
        env!("CARGO_PKG_VERSION"),
        mcs_protocol::VERSION_NAME,
        mcs_protocol::PROTOCOL_VERSION,
    );
}

struct Args {
    config: Option<PathBuf>,
    bind: Option<String>,
    world: Option<String>,
    online_mode: Option<bool>,
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut args = Args {
        config: None,
        bind: None,
        world: None,
        online_mode: None,
    };
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_help();
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("mcsrust {} (Minecraft {}, protocol {})", env!("CARGO_PKG_VERSION"), mcs_protocol::VERSION_NAME, mcs_protocol::PROTOCOL_VERSION);
                return Ok(None);
            }
            "--config" => {
                let value = iter.next().ok_or("--config requires a path")?;
                args.config = Some(PathBuf::from(value));
            }
            "--bind" => {
                let value = iter.next().ok_or("--bind requires an address")?;
                args.bind = Some(value);
            }
            "--world" => {
                let value = iter.next().ok_or("--world requires a directory")?;
                args.world = Some(value);
            }
            "--online-mode" => args.online_mode = Some(true),
            "--offline-mode" => args.online_mode = Some(false),
            other => return Err(format!("unknown argument: {other} (try --help)")),
        }
    }
    Ok(Some(args))
}

fn init_logging() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .try_init();
}

fn main() {
    init_logging();

    let args = match parse_args() {
        Ok(Some(args)) => args,
        Ok(None) => return,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
    };

    let config_path = args.config.clone().unwrap_or_else(|| PathBuf::from("server.toml"));
    let mut config = match &args.config {
        Some(path) => match Config::load(path) {
            Ok(config) => config,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        },
        None => match Config::load_or_default(&config_path) {
            Ok(config) => config,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        },
    };
    if let Some(bind) = args.bind {
        config.bind = bind;
    }
    if let Some(world) = args.world {
        config.world = world;
    }
    if let Some(online) = args.online_mode {
        config.online_mode = online;
    }
    if let Err(e) = config.validate() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        minecraft = mcs_protocol::VERSION_NAME,
        protocol = mcs_protocol::PROTOCOL_VERSION,
        "starting mcsrust"
    );
    tracing::info!(
        bind = %config.bind,
        world = %config.world,
        online_mode = config.online_mode,
        max_players = config.max_players,
        view_distance = config.view_distance,
        "configuration loaded"
    );

    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("error: failed to start the async runtime: {e}");
            std::process::exit(1);
        }
    };

    let result = runtime.block_on(async {
        let server = Server::new(config).map_err(|e| e.to_string())?;
        mcs_server::spawn_console(server.clone());
        mcs_server::run(server).await
    });
    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
    let _ = Arc::new(());
}
