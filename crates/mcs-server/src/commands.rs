//! Command dispatcher (`/help`, `/list`, `/say`, `/tp`, `/gamemode`, `/time`, ...) and the
//! Brigadier command tree sent to clients in `declare_commands`.

use mcs_data as data;
use mcs_protocol::packet::play::cb;
use mcs_protocol::packet::play::sb::ItemStack;
use mcs_protocol::packet::encode;
use mcs_protocol::BlockPos;
use mcs_world::DimensionKind;
use uuid::Uuid;

use crate::game::{Game, GameMode, Server};
use crate::text;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandSource {
    Player(Uuid),
    Console,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutcome {
    pub ok: bool,
    pub message: Option<String>,
}

impl CommandOutcome {
    pub fn ok(message: impl Into<String>) -> Self {
        CommandOutcome {
            ok: true,
            message: Some(message.into()),
        }
    }

    pub fn err(message: impl Into<String>) -> Self {
        CommandOutcome {
            ok: false,
            message: Some(message.into()),
        }
    }

    pub fn silent() -> Self {
        CommandOutcome {
            ok: true,
            message: None,
        }
    }
}

fn permission(game: &Game, source: CommandSource) -> i32 {
    match source {
        CommandSource::Console => 4,
        CommandSource::Player(uuid) => game.players.get(&uuid).map_or(0, |p| p.permission_level),
    }
}

fn source_position(game: &Game, source: CommandSource) -> (f64, f64, f64) {
    match source {
        CommandSource::Console => game.world.spawn_position(),
        CommandSource::Player(uuid) => game
            .players
            .get(&uuid)
            .map_or_else(|| game.world.spawn_position(), |p| (p.x, p.y, p.z)),
    }
}

/// Logs console feedback. Player feedback is delivered once by `Game::handle_command` from
/// the returned [`CommandOutcome`].
fn feedback(_game: &mut Game, source: CommandSource, message: &str, ok: bool) {
    if source == CommandSource::Console {
        if ok {
            tracing::info!(target: "console", "{message}");
        } else {
            tracing::warn!(target: "console", "{message}");
        }
    }
}

fn require_op(game: &mut Game, source: CommandSource, command: &str) -> Option<CommandOutcome> {
    if permission(game, source) >= 2 {
        return None;
    }
    let message = format!("You do not have permission to use /{command}.");
    feedback(game, source, &message, false);
    Some(CommandOutcome::err(message))
}

fn find_player(game: &Game, name: &str) -> Option<Uuid> {
    if let Ok(uuid) = Uuid::parse_str(name) {
        if game.players.contains_key(&uuid) {
            return Some(uuid);
        }
    }
    game.players
        .values()
        .find(|p| p.name.eq_ignore_ascii_case(name))
        .map(|p| p.uuid)
}

fn source_dim(game: &Game, source: CommandSource) -> DimensionKind {
    match source {
        CommandSource::Player(uuid) => game
            .players
            .get(&uuid)
            .map_or(DimensionKind::Overworld, |p| p.dim),
        CommandSource::Console => DimensionKind::Overworld,
    }
}

/// Parses an integer coordinate, supporting `~` and `~delta` relative to `base`.
fn parse_coord(token: &str, base: f64) -> Option<i32> {
    let token = token.trim();
    if let Some(rest) = token.strip_prefix('~') {
        let base_i = base.floor() as i32;
        if rest.is_empty() {
            return Some(base_i);
        }
        let delta: f64 = rest.parse().ok()?;
        Some(base_i + delta.floor() as i32)
    } else {
        Some(token.parse::<f64>().ok()?.floor() as i32)
    }
}

/// Parses a block argument such as `stone`, `minecraft:oak_log` or
/// `redstone_wire[power=15,east=side]`.
fn parse_block_state(token: &str) -> Option<u16> {
    let token = token.trim().trim_start_matches("minecraft:");
    if let Some(open) = token.find('[') {
        if !token.ends_with(']') {
            return None;
        }
        let name = &token[..open];
        let props = &token[open + 1..token.len() - 1];
        let mut pairs: Vec<(&str, &str)> = Vec::new();
        for kv in props.split(',') {
            let (k, v) = kv.split_once('=')?;
            pairs.push((k.trim(), v.trim()));
        }
        pairs.sort_unstable_by(|a, b| a.0.cmp(b.0));
        let canonical = pairs
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(",");
        data::state_by_name_props(name, &canonical)
    } else {
        data::default_state(token)
    }
}

fn resolve_item(token: &str) -> Option<i32> {
    let token = token.trim().trim_start_matches("minecraft:");
    if let Ok(id) = token.parse::<i32>() {
        if data::is_valid_item(id) {
            return Some(id);
        }
        return None;
    }
    data::item_id(token).filter(|id| *id > 0)
}

fn parse_mob_kind(token: &str) -> Option<crate::mobs::MobKind> {
    use crate::mobs::MobKind;
    match token.trim().trim_start_matches("minecraft:").to_ascii_lowercase().as_str() {
        "zombie" => Some(MobKind::Zombie),
        "skeleton" => Some(MobKind::Skeleton),
        "creeper" => Some(MobKind::Creeper),
        "spider" => Some(MobKind::Spider),
        "enderman" => Some(MobKind::Enderman),
        "slime" => Some(MobKind::Slime),
        "iron_golem" => Some(MobKind::IronGolem),
        "cow" => Some(MobKind::Cow),
        "pig" => Some(MobKind::Pig),
        "sheep" => Some(MobKind::Sheep),
        "chicken" => Some(MobKind::Chicken),
        "villager" => Some(MobKind::Villager),
        "witch" => Some(MobKind::Witch),
        "zombified_piglin" => Some(MobKind::ZombifiedPiglin),
        "piglin" => Some(MobKind::Piglin),
        "hoglin" => Some(MobKind::Hoglin),
        "magma_cube" => Some(MobKind::MagmaCube),
        "strider" => Some(MobKind::Strider),
        _ => None,
    }
}

fn send_system(game: &Game, uuid: &Uuid, message: &str, color: &str) {
    if let Some(player) = game.players.get(uuid) {
        player.send_cb(&cb::SystemChat {
            content: text::colored_text_nbt(message, color),
            action_bar: false,
        });
    }
}

fn broadcast_disguised(game: &Game, chat_type: &str, message: &str, sender_name: &str) {
    let packet = encode(&cb::DisguisedChat {
        message: text::plain_text_nbt(message),
        chat_type: data::chat_type_id(chat_type).unwrap_or(0),
        name: text::plain_text_nbt(sender_name),
        target: None,
    });
    game.broadcast(&packet);
    tracing::info!(target: "chat", "{}: {}", sender_name, message);
}

/// Executes a command line (without the leading slash).
pub fn execute(game: &mut Game, server: &Server, source: CommandSource, line: &str) -> CommandOutcome {
    let line = line.trim().trim_start_matches('/').trim();
    if line.is_empty() {
        return CommandOutcome::silent();
    }
    let (cmd, rest) = match line.split_once(char::is_whitespace) {
        Some((cmd, rest)) => (cmd.to_ascii_lowercase(), rest.trim()),
        None => (line.to_ascii_lowercase(), ""),
    };

    match cmd.as_str() {
        "help" => {
            let lines = [
                "§6mcsrust commands:",
                "§7/help, /list, /seed, /spawn, /say <message>, /me <action>",
                "§7/tp <args>, /dimension <overworld|the_nether|the_end> [player]",
                "§7/weather <clear|rain|thunder> [duration], /gamemode <mode> [player]",
                "§7/time set|add|query <value>",
                "§7/whitelist <add|remove|list|on|off> [name], /ban <player> [reason]",
                "§7/pardon <player>, /banlist, /kick <player> [reason], /save-all, /stop",
                "§7/give <player> <item> [count], /clear [player] [item], /kill [player]",
                "§7/setblock <x y z> <block> [mode], /fill <x1 y1 z1 x2 y2 z2> <block> [mode]",
                "§7/summon <entity> [x y z], /op|deop <player>, /difficulty <easy|normal|hard|peaceful>",
                "§7/xp add|set|query <player> <amount> [points|levels], /effect give|clear ...",
                "§7/enchant <player> <enchantment> [level], /give <player> potion:<kind>",
                "§7/msg|tell|w <player> <message>",
            ];
            match source {
                CommandSource::Console => {
                    for l in lines {
                        tracing::info!(target: "console", "{}", l.replace('§', ""));
                    }
                    CommandOutcome::silent()
                }
                CommandSource::Player(uuid) => {
                    if let Some(player) = game.players.get(&uuid) {
                        for l in lines {
                            player.system_message(l, None);
                        }
                    }
                    CommandOutcome::silent()
                }
            }
        }
        "list" => {
            let names: Vec<String> = game.players.values().map(|p| p.name.clone()).collect();
            let message = format!(
                "There are {} of a max of {} players online: {}",
                game.players.len(),
                server.config.max_players,
                names.join(", ")
            );
            feedback(game, source, &message, true);
            CommandOutcome::ok(message)
        }
        "seed" => {
            let message = format!("Seed: [{}]", game.world.seed());
            feedback(game, source, &message, true);
            CommandOutcome::ok(message)
        }
        "spawn" => {
            if let CommandSource::Player(uuid) = source {
                let (x, y, z) = game.world.spawn_position();
                game.teleport_player(&uuid, x, y, z);
                let message = format!("Teleported to spawn ({x:.1}, {y:.1}, {z:.1})");
                feedback(game, source, &message, true);
                CommandOutcome::ok(message)
            } else {
                CommandOutcome::err("The console has no position to teleport.")
            }
        }
        "say" => {
            if rest.is_empty() {
                return CommandOutcome::err("Usage: /say <message>");
            }
            broadcast_disguised(game, "say_command", rest, "Server");
            CommandOutcome::silent()
        }
        "me" => {
            if rest.is_empty() {
                return CommandOutcome::err("Usage: /me <action>");
            }
            if let CommandSource::Player(uuid) = source {
                let name = game.players.get(&uuid).map(|p| p.name.clone()).unwrap_or_default();
                broadcast_disguised(game, "emote_command", rest, &name);
            }
            CommandOutcome::silent()
        }
        "tp" | "teleport" => {
            if let Some(outcome) = require_op(game, source, "tp") {
                return outcome;
            }
            let args: Vec<&str> = rest.split_whitespace().collect();
            if args.is_empty() {
                return CommandOutcome::err("Usage: /tp [player] <x> <y> <z> | /tp <player> <target>");
            }
            // /tp <player> <target>
            if args.len() == 2 {
                let Some(target) = find_player(game, args[0]) else {
                    return CommandOutcome::err(format!("Player {} not found", args[0]));
                };
                let Some(destination) = find_player(game, args[1]) else {
                    return CommandOutcome::err(format!("Player {} not found", args[1]));
                };
                let Some((x, y, z)) = game.players.get(&destination).map(|p| (p.x, p.y, p.z)) else {
                    return CommandOutcome::err("Destination is no longer online");
                };
                game.teleport_player(&target, x, y, z);
                let message = format!("Teleported {} to {}", args[0], args[1]);
                feedback(game, source, &message, true);
                return CommandOutcome::ok(message);
            }
            // Coordinates: the last three arguments.
            if args.len() < 3 {
                return CommandOutcome::err("Usage: /tp [player] <x> <y> <z>");
            }
            let coord_start = args.len() - 3;
            let (target_name, coords) = if coord_start == 0 {
                match source {
                    CommandSource::Player(_) => (None, (args[0], args[1], args[2])),
                    CommandSource::Console => return CommandOutcome::err("Usage: /tp <player> <x> <y> <z>"),
                }
            } else if coord_start == 1 {
                (Some(args[0]), (args[1], args[2], args[3]))
            } else {
                return CommandOutcome::err("Too many arguments");
            };
            let (base_x, base_y, base_z) = source_position(game, source);
            let parse_coord = |raw: &str, base: f64| -> Option<f64> {
                if let Some(rel) = raw.strip_prefix('~') {
                    if rel.is_empty() {
                        Some(base)
                    } else {
                        rel.parse::<f64>().ok().map(|v| base + v)
                    }
                } else {
                    raw.parse::<f64>().ok()
                }
            };
            let (Some(x), Some(y), Some(z)) = (
                parse_coord(coords.0, base_x),
                parse_coord(coords.1, base_y),
                parse_coord(coords.2, base_z),
            ) else {
                return CommandOutcome::err("Invalid coordinates");
            };
            let target = match target_name {
                Some(name) => match find_player(game, name) {
                    Some(uuid) => uuid,
                    None => return CommandOutcome::err(format!("Player {name} not found")),
                },
                None => match source {
                    CommandSource::Player(uuid) => uuid,
                    CommandSource::Console => return CommandOutcome::err("Console must name a player"),
                },
            };
            let dim = game
                .players
                .get(&target)
                .map_or(DimensionKind::Overworld, |p| p.dim);
            let min_y = f64::from(game.world.info(dim).min_y);
            let max_y = f64::from(game.world.info(dim).max_y() + 1);
            let y = y.clamp(min_y, max_y);
            game.teleport_player(&target, x, y, z);
            let target_name = game
                .players
                .get(&target)
                .map_or_else(|| "player".to_string(), |p| p.name.clone());
            let message = format!("Teleported {target_name} to {x:.2}, {y:.2}, {z:.2}");
            feedback(game, source, &message, true);
            CommandOutcome::ok(message)
        }
        "gamemode" | "gm" => {
            if let Some(outcome) = require_op(game, source, "gamemode") {
                return outcome;
            }
            let args: Vec<&str> = rest.split_whitespace().collect();
            let Some(mode) = args.first().and_then(|m| GameMode::parse(m)) else {
                return CommandOutcome::err("Usage: /gamemode <survival|creative|adventure|spectator> [player]");
            };
            let target = if let Some(name) = args.get(1) {
                match find_player(game, name) {
                    Some(uuid) => uuid,
                    None => return CommandOutcome::err(format!("Player {name} not found")),
                }
            } else {
                match source {
                    CommandSource::Player(uuid) => uuid,
                    CommandSource::Console => return CommandOutcome::err("Console must name a player"),
                }
            };
            game.set_game_mode(&target, mode);
            let target_name = game
                .players
                .get(&target)
                .map_or_else(|| "player".to_string(), |p| p.name.clone());
            let message = format!("Set {target_name}'s game mode to {}", mode.name());
            feedback(game, source, &message, true);
            CommandOutcome::ok(message)
        }
        "time" => {
            let args: Vec<&str> = rest.split_whitespace().collect();
            if args.is_empty() {
                return CommandOutcome::err("Usage: /time <set|add|query> <value>");
            }
            match args[0].to_ascii_lowercase().as_str() {
                "query" => {
                    if args.get(1).map(|s| s.to_ascii_lowercase()) == Some("gametime".to_string()) {
                        let message = format!("The game time is {}", game.world.game_time);
                        feedback(game, source, &message, true);
                        return CommandOutcome::ok(message);
                    }
                    let day = game.world.day_time.rem_euclid(24000);
                    let message = format!("The time is {day}");
                    feedback(game, source, &message, true);
                    CommandOutcome::ok(message)
                }
                "set" | "add" => {
                    if let Some(outcome) = require_op(game, source, "time") {
                        return outcome;
                    }
                    let Some(raw) = args.get(1) else {
                        return CommandOutcome::err("Usage: /time <set|add> <value>");
                    };
                    let named = match raw.to_ascii_lowercase().as_str() {
                        "day" => Some(1000),
                        "noon" => Some(6000),
                        "night" => Some(13000),
                        "midnight" => Some(18000),
                        _ => None,
                    };
                    let value = match named {
                        Some(v) => v,
                        None => match raw.parse::<i64>() {
                            Ok(v) => v,
                            Err(_) => return CommandOutcome::err("Invalid time value"),
                        },
                    };
                    if args[0].eq_ignore_ascii_case("set") {
                        game.set_time(value, None);
                        let message = format!("Set the time to {value}");
                        feedback(game, source, &message, true);
                        CommandOutcome::ok(message)
                    } else {
                        let new_time = game.world.day_time.wrapping_add(value);
                        game.set_time(new_time, None);
                        let message = format!("Added {value} to the time");
                        feedback(game, source, &message, true);
                        CommandOutcome::ok(message)
                    }
                }
                _ => CommandOutcome::err("Usage: /time <set|add|query> <value>"),
            }
        }
        "kick" => {
            if let Some(outcome) = require_op(game, source, "kick") {
                return outcome;
            }
            let mut parts = rest.splitn(2, char::is_whitespace);
            let Some(name) = parts.next().filter(|s| !s.is_empty()) else {
                return CommandOutcome::err("Usage: /kick <player> [reason]");
            };
            let Some(uuid) = find_player(game, name) else {
                return CommandOutcome::err(format!("Player {name} not found"));
            };
            let reason = parts.next().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("Kicked by an operator");
            game.kick_player(&uuid, reason);
            let message = format!("Kicked {name}: {reason}");
            feedback(game, source, &message, true);
            CommandOutcome::ok(message)
        }
        "dimension" | "dim" => {
            if let Some(outcome) = require_op(game, source, "dimension") {
                return outcome;
            }
            let args: Vec<&str> = rest.split_whitespace().collect();
            let Some(first) = args.first() else {
                let message = match source {
                    CommandSource::Player(uuid) => match game.players.get(&uuid) {
                        Some(p) => format!("Current dimension: {}", p.dim.key()),
                        None => return CommandOutcome::err("Player not found"),
                    },
                    CommandSource::Console => {
                        return CommandOutcome::err("Usage: /dimension <overworld|the_nether|the_end> [player]")
                    }
                };
                feedback(game, source, &message, true);
                return CommandOutcome::ok(message);
            };
            let Some(dim) = DimensionKind::parse(first) else {
                return CommandOutcome::err("Usage: /dimension <overworld|the_nether|the_end> [player]");
            };
            let target = if let Some(name) = args.get(1) {
                match find_player(game, name) {
                    Some(uuid) => uuid,
                    None => return CommandOutcome::err(format!("Player {name} not found")),
                }
            } else {
                match source {
                    CommandSource::Player(uuid) => uuid,
                    CommandSource::Console => return CommandOutcome::err("Console must name a player"),
                }
            };
            let target_name = game
                .players
                .get(&target)
                .map_or_else(|| "player".to_string(), |p| p.name.clone());
            game.teleport_dimension(&target, dim);
            let message = format!("Teleported {target_name} to {}", dim.key());
            feedback(game, source, &message, true);
            CommandOutcome::ok(message)
        }
        "give" => {
            if let Some(outcome) = require_op(game, source, "give") {
                return outcome;
            }
            let args: Vec<&str> = rest.split_whitespace().collect();
            if args.len() < 2 {
                return CommandOutcome::err("Usage: /give <player> <item> [count]");
            }
            let Some(target) = find_player(game, args[0]) else {
                return CommandOutcome::err(format!("Player {} not found", args[0]));
            };
            // Extended syntax: /give <player> potion:<kind> (splash_potion:..., lingering_potion:...)
            if let Some((base, kind)) = args[1].split_once(':') {
                if matches!(base, "potion" | "splash_potion" | "lingering_potion") {
                    if let Some(def) = crate::potions::potion_def(kind) {
                        if let Some(stack) = crate::potions::potion_item(base, def) {
                            if let Some(player) = game.players.get_mut(&target) {
                                let _ = crate::containers::insert_item_into_inventory(
                                    &mut player.inventory,
                                    stack,
                                );
                            }
                            game.send_window_content(&target);
                            let message = format!("Gave [{base}:{kind}] to {}", args[0]);
                            feedback(game, source, &message, true);
                            return CommandOutcome::ok(message);
                        }
                    }
                    return CommandOutcome::err(format!("Unknown potion: {kind}"));
                }
            }
            let Some(item) = resolve_item(args[1]) else {
                return CommandOutcome::err(format!("Unknown item: {}", args[1]));
            };
            let count = args
                .get(2)
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(1)
                .clamp(1, 64 * 36);
            game.add_item_to_player(&target, item, count);
            let item_name = data::item_name(item).unwrap_or("unknown");
            let target_name = game
                .players
                .get(&target)
                .map_or_else(|| args[0].to_string(), |p| p.name.clone());
            let message = format!("Gave {count} [{item_name}] to {target_name}");
            feedback(game, source, &message, true);
            CommandOutcome::ok(message)
        }
        "clear" => {
            let args: Vec<&str> = rest.split_whitespace().collect();
            let target = if let Some(name) = args.first() {
                if let Some(outcome) = require_op(game, source, "clear") {
                    return outcome;
                }
                match find_player(game, name) {
                    Some(uuid) => uuid,
                    None => return CommandOutcome::err(format!("Player {name} not found")),
                }
            } else {
                match source {
                    CommandSource::Player(uuid) => uuid,
                    CommandSource::Console => return CommandOutcome::err("Usage: /clear <player> [item]"),
                }
            };
            let filter = if let Some(token) = args.get(1) {
                match resolve_item(token) {
                    Some(id) => Some(id),
                    None => return CommandOutcome::err(format!("Unknown item: {token}")),
                }
            } else {
                None
            };
            let (removed, target_name) = {
                let Some(player) = game.players.get_mut(&target) else {
                    return CommandOutcome::err("Player not found");
                };
                let mut removed = 0i32;
                for slot in 0..crate::game::INVENTORY_SLOTS {
                    let stack = &mut player.inventory[slot];
                    if stack.is_empty() {
                        continue;
                    }
                    if filter.is_none() || filter == Some(stack.item_id) {
                        removed += stack.count;
                        *stack = ItemStack::EMPTY;
                    }
                }
                if filter.is_none() {
                    removed += player.cursor.count;
                    player.cursor = ItemStack::EMPTY;
                }
                (removed, player.name.clone())
            };
            game.send_window_content(&target);
            let message = format!("Cleared the inventory of {target_name}, removing {removed} item(s)");
            feedback(game, source, &message, true);
            CommandOutcome::ok(message)
        }
        "setblock" => {
            if let Some(outcome) = require_op(game, source, "setblock") {
                return outcome;
            }
            let args: Vec<&str> = rest.split_whitespace().collect();
            if args.len() < 4 || args.len() > 5 {
                return CommandOutcome::err("Usage: /setblock <x> <y> <z> <block> [replace|keep|destroy]");
            }
            let (bx, by, bz) = source_position(game, source);
            let (Some(x), Some(y), Some(z)) = (
                parse_coord(args[0], bx),
                parse_coord(args[1], by),
                parse_coord(args[2], bz),
            ) else {
                return CommandOutcome::err("Invalid coordinates");
            };
            let Some(state) = parse_block_state(args[3]) else {
                return CommandOutcome::err(format!("Unknown block: {}", args[3]));
            };
            let mode = args.get(4).copied().unwrap_or("replace");
            let dim = source_dim(game, source);
            let (min_y, max_y) = {
                let info = game.world.info(dim);
                (info.min_y, info.max_y())
            };
            if y < min_y || y > max_y {
                return CommandOutcome::err("Block position out of world bounds");
            }
            let existing = game.world.get_block(dim, x, y, z);
            if mode == "keep" && !data::is_air(existing) {
                return CommandOutcome::err("Could not set the block: position is not empty");
            }
            let changed = game.set_block_and_broadcast(dim, BlockPos::new(x, y, z), state, None);
            let message = if changed {
                format!("Changed the block at {x}, {y}, {z}")
            } else {
                format!("Could not set the block at {x}, {y}, {z} (already that block)")
            };
            feedback(game, source, &message, changed);
            if changed {
                CommandOutcome::ok(message)
            } else {
                CommandOutcome::err(message)
            }
        }
        "fill" => {
            if let Some(outcome) = require_op(game, source, "fill") {
                return outcome;
            }
            let args: Vec<&str> = rest.split_whitespace().collect();
            if args.len() < 7 || args.len() > 8 {
                return CommandOutcome::err(
                    "Usage: /fill <x1> <y1> <z1> <x2> <y2> <z2> <block> [replace|keep|hollow|outline]",
                );
            }
            let (bx, by, bz) = source_position(game, source);
            let mut coords = [0i32; 6];
            for (i, slot) in coords.iter_mut().enumerate() {
                let base = [bx, by, bz][i % 3];
                match parse_coord(args[i], base) {
                    Some(v) => *slot = v,
                    None => return CommandOutcome::err("Invalid coordinates"),
                }
            }
            let (x1, y1, z1) = (coords[0].min(coords[3]), coords[1].min(coords[4]), coords[2].min(coords[5]));
            let (x2, y2, z2) = (coords[0].max(coords[3]), coords[1].max(coords[4]), coords[2].max(coords[5]));
            let dim = source_dim(game, source);
            let (min_y, max_y) = {
                let info = game.world.info(dim);
                (info.min_y, info.max_y())
            };
            if y1 < min_y || y2 > max_y {
                return CommandOutcome::err("Fill area out of world bounds");
            }
            let volume = i64::from(x2 - x1 + 1) * i64::from(y2 - y1 + 1) * i64::from(z2 - z1 + 1);
            if volume > 32_768 {
                return CommandOutcome::err(format!("Too many blocks in the fill ({volume} > 32768)"));
            }
            let Some(state) = parse_block_state(args[6]) else {
                return CommandOutcome::err(format!("Unknown block: {}", args[6]));
            };
            let mode = args.get(7).copied().unwrap_or("replace");
            let mut changed_positions = Vec::new();
            for y in y1..=y2 {
                for z in z1..=z2 {
                    for x in x1..=x2 {
                        let is_edge = x == x1 || x == x2 || y == y1 || y == y2 || z == z1 || z == z2;
                        let place = match mode {
                            "hollow" | "outline" => is_edge,
                            "keep" => data::is_air(game.world.get_block(dim, x, y, z)),
                            _ => true,
                        };
                        if !place {
                            continue;
                        }
                        if game.world.get_block(dim, x, y, z) == state {
                            continue;
                        }
                        let pos = BlockPos::new(x, y, z);
                        if game.apply_block_change(dim, pos, state) {
                            changed_positions.push(pos);
                        }
                    }
                }
            }
            if !changed_positions.is_empty() {
                game.send_light_updates(dim, &changed_positions);
            }
            let message = format!("Successfully filled {} block(s)", changed_positions.len());
            feedback(game, source, &message, true);
            CommandOutcome::ok(message)
        }
        "summon" => {
            if let Some(outcome) = require_op(game, source, "summon") {
                return outcome;
            }
            let args: Vec<&str> = rest.split_whitespace().collect();
            if args.is_empty() || args.len() > 4 {
                return CommandOutcome::err("Usage: /summon <entity> [x y z]");
            }
            let Some(kind) = parse_mob_kind(args[0]) else {
                return CommandOutcome::err(format!("Unknown entity: {}", args[0]));
            };
            let (bx, by, bz) = source_position(game, source);
            let (x, y, z) = if args.len() == 4 {
                let (Some(cx), Some(cy), Some(cz)) = (
                    parse_coord(args[1], bx),
                    parse_coord(args[2], by),
                    parse_coord(args[3], bz),
                ) else {
                    return CommandOutcome::err("Invalid coordinates");
                };
                (f64::from(cx) + 0.5, f64::from(cy), f64::from(cz) + 0.5)
            } else {
                (bx, by, bz)
            };
            let dim = source_dim(game, source);
            let id = game.spawn_mob(kind, dim, x, y, z);
            let message = format!("Summoned new {} (entity {id})", kind.display_name());
            feedback(game, source, &message, true);
            CommandOutcome::ok(message)
        }
        "op" | "deop" => {
            if let Some(outcome) = require_op(game, source, &cmd) {
                return outcome;
            }
            let name = rest.split_whitespace().next().unwrap_or("");
            if name.is_empty() {
                return CommandOutcome::err(format!("Usage: /{cmd} <player>"));
            }
            let lower = name.to_ascii_lowercase();
            let online = find_player(game, name);
            let display = online
                .and_then(|u| game.players.get(&u).map(|p| p.name.clone()))
                .unwrap_or_else(|| name.to_string());
            let message = if cmd == "op" {
                let inserted = game.ops.insert(lower);
                if let Some(u) = online {
                    if let Some(p) = game.players.get_mut(&u) {
                        p.permission_level = 2;
                    }
                    send_system(game, &u, "You are now a server operator", "yellow");
                }
                if inserted {
                    format!("Made {display} a server operator")
                } else {
                    format!("{display} is already a server operator")
                }
            } else {
                let removed = game.ops.remove(&lower);
                if let Some(u) = online {
                    if let Some(p) = game.players.get_mut(&u) {
                        p.permission_level = 0;
                    }
                }
                if removed {
                    format!("Made {display} no longer a server operator")
                } else {
                    format!("{display} is not a server operator")
                }
            };
            game.save_access_lists();
            feedback(game, source, &message, true);
            CommandOutcome::ok(message)
        }
        "difficulty" => {
            if let Some(outcome) = require_op(game, source, "difficulty") {
                return outcome;
            }
            let arg = rest.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
            let (value, label) = match arg.as_str() {
                "peaceful" | "0" | "p" => (0u8, "peaceful"),
                "easy" | "1" | "e" => (1, "easy"),
                "normal" | "2" | "n" => (2, "normal"),
                "hard" | "3" | "h" => (3, "hard"),
                _ => return CommandOutcome::err("Usage: /difficulty <peaceful|easy|normal|hard>"),
            };
            game.set_difficulty(value);
            let message = format!("The difficulty has been set to {label}");
            feedback(game, source, &message, true);
            CommandOutcome::ok(message)
        }
        "kill" => {
            let args: Vec<&str> = rest.split_whitespace().collect();
            let target = if let Some(name) = args.first() {
                if let Some(outcome) = require_op(game, source, "kill") {
                    return outcome;
                }
                match find_player(game, name) {
                    Some(uuid) => uuid,
                    None => return CommandOutcome::err(format!("Player {name} not found")),
                }
            } else {
                match source {
                    CommandSource::Player(uuid) => uuid,
                    CommandSource::Console => return CommandOutcome::err("Usage: /kill <player>"),
                }
            };
            let name = game.players.get(&target).map(|p| p.name.clone()).unwrap_or_default();
            if game.kill_player(&target) {
                let message = format!("Killed {name}");
                feedback(game, source, &message, true);
                CommandOutcome::ok(message)
            } else {
                CommandOutcome::err(format!("{name} is already dead"))
            }
        }
        "xp" | "experience" => {
            if let Some(outcome) = require_op(game, source, "xp") {
                return outcome;
            }
            let args: Vec<&str> = rest.split_whitespace().collect();
            if args.is_empty() {
                return CommandOutcome::err(
                    "Usage: /xp add|set|query <player> <amount> [points|levels]",
                );
            }
            let action = match args[0].to_ascii_lowercase().as_str() {
                "add" => "add",
                "set" => "set",
                "query" => "query",
                _ => "add",
            };
            let rest_args: Vec<&str> = if matches!(action, "add" | "set" | "query")
                && matches!(args[0].to_ascii_lowercase().as_str(), "add" | "set" | "query")
            {
                args[1..].to_vec()
            } else {
                args.clone()
            };
            let (target, amount, unit) = if action == "query" {
                if let Some(uuid) = rest_args.first().and_then(|name| find_player(game, name)) {
                    let unit = rest_args.get(1).map_or("points", |s| *s).to_ascii_lowercase();
                    (uuid, 0, unit)
                } else if let CommandSource::Player(uuid) = source {
                    let unit = rest_args.first().map_or("points", |s| *s).to_ascii_lowercase();
                    (uuid, 0, unit)
                } else {
                    return CommandOutcome::err("Usage: /xp query <player>");
                }
            } else if let Some(uuid) = rest_args.first().and_then(|name| find_player(game, name)) {
                let Some(amount) = rest_args.get(1).and_then(|s| s.parse::<i32>().ok()) else {
                    return CommandOutcome::err("Invalid experience amount");
                };
                let unit = rest_args.get(2).map_or("points", |s| *s).to_ascii_lowercase();
                (uuid, amount, unit)
            } else if let CommandSource::Player(uuid) = source {
                let Some(amount) = rest_args.first().and_then(|s| s.parse::<i32>().ok()) else {
                    return CommandOutcome::err(
                        "Usage: /xp add|set|query <player> <amount> [points|levels]",
                    );
                };
                let unit = rest_args.get(1).map_or("points", |s| *s).to_ascii_lowercase();
                (uuid, amount, unit)
            } else {
                return CommandOutcome::err("Usage: /xp add|set|query <player> <amount> [points|levels]");
            };
            let Some((name, level, total)) = game
                .players
                .get(&target)
                .map(|p| (p.name.clone(), p.experience_level, p.experience_total))
            else {
                return CommandOutcome::err("Player not found");
            };
            let levels_mode = matches!(unit.as_str(), "levels" | "level" | "l");
            match action {
                "query" => {
                    let message = format!("{name} has {total} experience points (level {level})");
                    feedback(game, source, &message, true);
                    CommandOutcome::ok(message)
                }
                "set" => {
                    let total = if levels_mode {
                        crate::effects::total_experience_for_level(amount.max(0))
                    } else {
                        amount.max(0)
                    };
                    game.set_experience_total(&target, total);
                    let message = format!("Set {name}'s experience to {total} points");
                    feedback(game, source, &message, true);
                    CommandOutcome::ok(message)
                }
                _ => {
                    let delta = if levels_mode {
                        let current_base = crate::effects::total_experience_for_level(level);
                        let new_base = crate::effects::total_experience_for_level((level + amount).max(0));
                        (total - current_base) + (new_base - current_base)
                    } else {
                        amount
                    };
                    if delta >= 0 {
                        game.add_experience(&target, delta);
                    } else {
                        game.set_experience_total(&target, (total + delta).max(0));
                    }
                    let message = format!("Gave {name} {amount} experience {}", if levels_mode { "levels" } else { "points" });
                    feedback(game, source, &message, true);
                    CommandOutcome::ok(message)
                }
            }
        }
        "effect" => {
            if let Some(outcome) = require_op(game, source, "effect") {
                return outcome;
            }
            let args: Vec<&str> = rest.split_whitespace().collect();
            if args.len() < 2 {
                return CommandOutcome::err("Usage: /effect give <player> <effect> [seconds] [amplifier] | /effect clear <player> [effect]");
            }
            let action = args[0].to_ascii_lowercase();
            let target = if let Some(uuid) = find_player(game, args[1]) {
                uuid
            } else if let CommandSource::Player(uuid) = source {
                // Allow omitting the player: /effect give <effect> ...
                if action == "give" && crate::effects::effect_id_by_name(args[1]).is_some() {
                    uuid
                } else {
                    return CommandOutcome::err(format!("Player {} not found", args[1]));
                }
            } else {
                return CommandOutcome::err(format!("Player {} not found", args[1]));
            };
            let effect_arg_index = if find_player(game, args[1]).is_some() { 2 } else { 1 };
            match action.as_str() {
                "clear" => {
                    if let Some(effect_name) = args.get(effect_arg_index) {
                        if let Some(id) = crate::effects::effect_id_by_name(effect_name) {
                            crate::effects::remove_effect(game, &target, id);
                        } else {
                            return CommandOutcome::err(format!("Unknown effect: {effect_name}"));
                        }
                    } else {
                        crate::effects::clear_effects(game, &target);
                    }
                    let message = "Cleared status effects".to_string();
                    feedback(game, source, &message, true);
                    CommandOutcome::ok(message)
                }
                "give" => {
                    let Some(effect_name) = args.get(effect_arg_index) else {
                        return CommandOutcome::err("Usage: /effect give <player> <effect> [seconds] [amplifier]");
                    };
                    let Some(id) = crate::effects::effect_id_by_name(effect_name) else {
                        return CommandOutcome::err(format!("Unknown effect: {effect_name}"));
                    };
                    let seconds = args
                        .get(effect_arg_index + 1)
                        .and_then(|s| s.parse::<i32>().ok())
                        .unwrap_or(30)
                        .clamp(1, 1_000_000);
                    let amplifier = args
                        .get(effect_arg_index + 2)
                        .and_then(|s| s.parse::<u8>().ok())
                        .unwrap_or(0);
                    crate::effects::apply_effect(game, &target, id, amplifier, seconds * 20, false);
                    let message = format!("Applied effect {effect_name} for {seconds}s");
                    feedback(game, source, &message, true);
                    CommandOutcome::ok(message)
                }
                _ => CommandOutcome::err("Usage: /effect give|clear ..."),
            }
        }
        "enchant" => {
            if let Some(outcome) = require_op(game, source, "enchant") {
                return outcome;
            }
            let args: Vec<&str> = rest.split_whitespace().collect();
            if args.len() < 2 {
                return CommandOutcome::err("Usage: /enchant <player> <enchantment> [level]");
            }
            let Some(target) = find_player(game, args[0]) else {
                return CommandOutcome::err(format!("Player {} not found", args[0]));
            };
            let wanted = args[1].to_ascii_lowercase().replace([' ', '-'], "_");
            let Some(enchant_id) = (0..43i32).find(|id| crate::anvil::enchantment_name(*id) == wanted) else {
                return CommandOutcome::err(format!("Unknown enchantment: {}", args[1]));
            };
            let level = args[2].parse::<i32>().unwrap_or(1);
            let max = crate::anvil::enchantment_max_level(enchant_id);
            if !(1..=max).contains(&level) {
                return CommandOutcome::err(format!("Level must be between 1 and {max}"));
            }
            let (target_name, applied) = {
                let Some(player) = game.players.get_mut(&target) else {
                    return CommandOutcome::err("Player not found");
                };
                let slot = (36 + player.held_slot).clamp(0, crate::game::INVENTORY_SLOTS as i32 - 1) as usize;
                if player.inventory[slot].is_empty() {
                    (player.name.clone(), false)
                } else {
                    player.inventory[slot] = player.inventory[slot].clone().with_enchantment(enchant_id, level);
                    let updated = player.inventory[slot].clone();
                    player.send_cb(&cb::SetPlayerInventory {
                        slot: slot as i32,
                        item: updated,
                    });
                    (player.name.clone(), true)
                }
            };
            if !applied {
                return CommandOutcome::err(format!("{target_name} is not holding an item"));
            }
            game.send_window_content(&target);
            let message = format!("Enchanted {target_name}'s held item with {} {level}", crate::anvil::enchantment_name(enchant_id));
            feedback(game, source, &message, true);
            CommandOutcome::ok(message)
        }
        "msg" | "tell" | "w" => {
            let mut parts = rest.splitn(2, char::is_whitespace);
            let Some(name) = parts.next().filter(|s| !s.is_empty()) else {
                return CommandOutcome::err("Usage: /msg <player> <message>");
            };
            let whisper = parts.next().map(str::trim).unwrap_or("");
            if whisper.is_empty() {
                return CommandOutcome::err("Usage: /msg <player> <message>");
            }
            let Some(target) = find_player(game, name) else {
                return CommandOutcome::err(format!("Player {name} not found"));
            };
            let sender_name = match source {
                CommandSource::Player(u) => game
                    .players
                    .get(&u)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| "Player".to_string()),
                CommandSource::Console => "Server".to_string(),
            };
            let target_name = game
                .players
                .get(&target)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| name.to_string());
            send_system(
                game,
                &target,
                &format!("{sender_name} whispers to you: {whisper}"),
                "gray",
            );
            let message = format!("You whisper to {target_name}: {whisper}");
            feedback(game, source, &message, true);
            CommandOutcome::ok(message)
        }
        "weather" => {
            if let Some(outcome) = require_op(game, source, "weather") {
                return outcome;
            }
            let args: Vec<&str> = rest.split_whitespace().collect();
            let Some(kind) = args.first().map(|s| s.to_ascii_lowercase()) else {
                return CommandOutcome::err("Usage: /weather <clear|rain|thunder> [duration]");
            };
            let duration_secs: i32 = args
                .get(1)
                .and_then(|s| s.parse::<i32>().ok())
                .filter(|d| *d > 0)
                .unwrap_or(600);
            let ticks = duration_secs.saturating_mul(20);
            let (raining, thunder, label) = match kind.as_str() {
                "clear" | "sun" => (false, false, "clear"),
                "rain" => (true, false, "rain"),
                "thunder" | "storm" => (true, true, "thunder"),
                _ => return CommandOutcome::err("Usage: /weather <clear|rain|thunder> [duration]"),
            };
            game.set_weather(raining, thunder, ticks);
            let message = format!("Set the weather to {label} for {duration_secs} second(s)");
            feedback(game, source, &message, true);
            CommandOutcome::ok(message)
        }
        "whitelist" => {
            if let Some(outcome) = require_op(game, source, "whitelist") {
                return outcome;
            }
            let args: Vec<&str> = rest.split_whitespace().collect();
            let result: Result<String, String> = match args.first().map(|s| s.to_ascii_lowercase()).as_deref() {
                Some("on") => {
                    game.whitelist_enabled = true;
                    game.save_access_lists();
                    Ok("Whitelist is now turned on".to_string())
                }
                Some("off") => {
                    game.whitelist_enabled = false;
                    game.save_access_lists();
                    Ok("Whitelist is now turned off".to_string())
                }
                Some("add") => match args.get(1) {
                    Some(name) => {
                        if game.whitelist.insert(name.to_ascii_lowercase()) {
                            game.save_access_lists();
                            Ok(format!("Added {name} to the whitelist"))
                        } else {
                            Ok(format!("Player {name} is already whitelisted"))
                        }
                    }
                    None => Err("Usage: /whitelist add <name>".to_string()),
                },
                Some("remove") => match args.get(1) {
                    Some(name) => {
                        if game.whitelist.remove(&name.to_ascii_lowercase()) {
                            game.save_access_lists();
                            Ok(format!("Removed {name} from the whitelist"))
                        } else {
                            Err(format!("Player {name} is not whitelisted"))
                        }
                    }
                    None => Err("Usage: /whitelist remove <name>".to_string()),
                },
                Some("list") => {
                    let mut names: Vec<&String> = game.whitelist.iter().collect();
                    names.sort();
                    if names.is_empty() {
                        Ok("There are no whitelisted players".to_string())
                    } else {
                        let joined = names.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ");
                        Ok(format!("There are {} whitelisted player(s): {joined}", names.len()))
                    }
                }
                _ => Err("Usage: /whitelist <add|remove|list|on|off> [name]".to_string()),
            };
            match result {
                Ok(message) => {
                    feedback(game, source, &message, true);
                    CommandOutcome::ok(message)
                }
                Err(message) => {
                    feedback(game, source, &message, false);
                    CommandOutcome::err(message)
                }
            }
        }
        "ban" => {
            if let Some(outcome) = require_op(game, source, "ban") {
                return outcome;
            }
            let mut parts = rest.splitn(2, char::is_whitespace);
            let Some(name) = parts.next().filter(|s| !s.is_empty()) else {
                return CommandOutcome::err("Usage: /ban <player> [reason]");
            };
            let reason = parts
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Banned by an operator");
            game.bans.insert(name.to_ascii_lowercase(), reason.to_string());
            game.save_access_lists();
            if let Some(uuid) = find_player(game, name) {
                game.kick_player(&uuid, &format!("You are banned from this server.\nReason: {reason}"));
            }
            let message = format!("Banned {name}: {reason}");
            feedback(game, source, &message, true);
            CommandOutcome::ok(message)
        }
        "pardon" | "unban" => {
            if let Some(outcome) = require_op(game, source, "pardon") {
                return outcome;
            }
            let name = rest.split_whitespace().next().unwrap_or("");
            if name.is_empty() {
                return CommandOutcome::err("Usage: /pardon <player>");
            }
            if game.bans.remove(&name.to_ascii_lowercase()).is_some() {
                game.save_access_lists();
                let message = format!("Unbanned {name}");
                feedback(game, source, &message, true);
                CommandOutcome::ok(message)
            } else {
                CommandOutcome::err(format!("Player {name} is not banned"))
            }
        }
        "banlist" | "bans" => {
            let mut names: Vec<&String> = game.bans.keys().collect();
            names.sort();
            let message = if names.is_empty() {
                "There are no banned players".to_string()
            } else {
                let joined = names.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ");
                format!("There are {} banned player(s): {joined}", names.len())
            };
            feedback(game, source, &message, true);
            CommandOutcome::ok(message)
        }
        "save-all" => {
            if let Some(outcome) = require_op(game, source, "save-all") {
                return outcome;
            }
            match game.save_world() {
                Ok(n) => {
                    let message = format!("Saved {n} chunk(s) and world metadata.");
                    feedback(game, source, &message, true);
                    CommandOutcome::ok(message)
                }
                Err(e) => CommandOutcome::err(format!("Save failed: {e}")),
            }
        }
        "stop" => {
            if let Some(outcome) = require_op(game, source, "stop") {
                return outcome;
            }
            let _ = server.shutdown_tx.send(true);
            let message = "Stopping the server".to_string();
            feedback(game, source, &message, true);
            CommandOutcome::ok(message)
        }
        other => CommandOutcome::err(format!("Unknown command: /{other}. Type \"/help\" for help.")),
    }
}

/// Builder for a small Brigadier command tree.
struct Tree {
    nodes: Vec<cb::CommandNode>,
}

const PARSER_STRING: i32 = 5;
const STRING_SINGLE_WORD: &[u8] = &[0];
const STRING_GREEDY: &[u8] = &[2];

impl Tree {
    fn new() -> Self {
        Tree {
            nodes: vec![cb::CommandNode::root(Vec::new())],
        }
    }

    fn push(&mut self, node: cb::CommandNode) -> i32 {
        self.nodes.push(node);
        (self.nodes.len() - 1) as i32
    }

    fn literal(&mut self, name: &str, executable: bool) -> i32 {
        self.push(cb::CommandNode::literal(name, Vec::new(), executable))
    }

    fn arg(&mut self, name: &str, greedy: bool, executable: bool) -> i32 {
        let props = if greedy { STRING_GREEDY } else { STRING_SINGLE_WORD };
        self.push(cb::CommandNode::argument(
            name,
            PARSER_STRING,
            props.to_vec(),
            Vec::new(),
            executable,
        ))
    }

    fn child(&mut self, parent: i32, child: i32) {
        self.nodes[parent as usize].children.push(child);
    }

    fn finish(self, root: i32) -> cb::DeclareCommands {
        cb::DeclareCommands {
            nodes: self.nodes,
            root_index: root,
        }
    }
}

/// Builds the command tree advertised to clients.
pub fn build_command_tree() -> cb::DeclareCommands {
    let mut tree = Tree::new();
    let root = 0;

    // Simple executable literals.
    for name in ["help", "list", "seed", "spawn", "save-all", "stop"] {
        let node = tree.literal(name, true);
        tree.child(root, node);
    }

    // /say <message>, /me <action>
    for (name, arg_name) in [("say", "message"), ("me", "action")] {
        let cmd = tree.literal(name, false);
        let arg = tree.arg(arg_name, true, true);
        tree.child(cmd, arg);
        tree.child(root, cmd);
    }

    // /tp <args...>
    let tp = tree.literal("tp", false);
    let tp_args = tree.arg("args", true, true);
    tree.child(tp, tp_args);
    tree.child(root, tp);

    // /gamemode <mode> [player] and /gm alias
    for alias in ["gamemode", "gm"] {
        let cmd = tree.literal(alias, false);
        let mode = tree.arg("mode", false, true);
        let player = tree.arg("player", false, true);
        tree.child(mode, player);
        tree.child(cmd, mode);
        tree.child(root, cmd);
    }

    // /time set <value> | add <value> | query [value]
    let time = tree.literal("time", false);
    for sub in ["set", "add"] {
        let literal = tree.literal(sub, false);
        let value = tree.arg("value", false, true);
        tree.child(literal, value);
        tree.child(time, literal);
    }
    let query = tree.literal("query", true);
    let query_arg = tree.arg("value", false, true);
    tree.child(query, query_arg);
    tree.child(time, query);
    tree.child(root, time);

    // /kick <player> [reason]
    let kick = tree.literal("kick", false);
    let kick_player = tree.arg("player", false, false);
    let kick_reason = tree.arg("reason", true, true);
    tree.child(kick_player, kick_reason);
    tree.child(kick, kick_player);
    tree.child(root, kick);

    // /dimension <name> [player] and /dim alias
    for alias in ["dimension", "dim"] {
        let cmd = tree.literal(alias, false);
        let dim = tree.arg("dimension", false, true);
        let player = tree.arg("player", false, true);
        tree.child(dim, player);
        tree.child(cmd, dim);
        tree.child(root, cmd);
    }

    // /weather <clear|rain|thunder> [duration]
    let weather = tree.literal("weather", false);
    let weather_kind = tree.arg("type", false, true);
    let weather_duration = tree.arg("duration", false, true);
    tree.child(weather_kind, weather_duration);
    tree.child(weather, weather_kind);
    tree.child(root, weather);

    // /whitelist <add|remove|list|on|off> [name]
    let whitelist = tree.literal("whitelist", false);
    for sub in ["on", "off", "list"] {
        let literal = tree.literal(sub, true);
        tree.child(whitelist, literal);
    }
    for (sub, arg_name) in [("add", "name"), ("remove", "name")] {
        let literal = tree.literal(sub, false);
        let name = tree.arg(arg_name, false, true);
        tree.child(literal, name);
        tree.child(whitelist, literal);
    }
    tree.child(root, whitelist);

    // /ban <player> [reason], /pardon <player>, /banlist
    let ban = tree.literal("ban", false);
    let ban_player = tree.arg("player", false, false);
    let ban_reason = tree.arg("reason", true, true);
    tree.child(ban_player, ban_reason);
    tree.child(ban, ban_player);
    tree.child(root, ban);
    for name in ["pardon", "unban"] {
        let cmd = tree.literal(name, false);
        let player = tree.arg("player", false, true);
        tree.child(cmd, player);
        tree.child(root, cmd);
    }
    for name in ["banlist", "bans"] {
        let cmd = tree.literal(name, true);
        tree.child(root, cmd);
    }

    // Utility commands taking free-form arguments.
    for name in [
        "give", "clear", "setblock", "fill", "summon", "op", "deop", "difficulty", "kill", "msg",
        "tell", "w", "xp", "experience", "effect", "enchant",
    ] {
        let cmd = tree.literal(name, false);
        let args = tree.arg("args", true, true);
        tree.child(cmd, args);
        tree.child(root, cmd);
    }

    tree.finish(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_utility_commands_work() {
        use crate::config::Config;
        use crate::game::{CancelToken, NewPlayer, Server};
        let dir = std::env::temp_dir().join(format!("mcsrust-commands-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut config = Config::default();
        config.world = dir.join("world").to_string_lossy().to_string();
        config.level_type = "flat".to_string();
        config.save_interval = 0;
        config.difficulty = 0;
        config.ops = vec!["Admin".to_string()];
        let server = Server::new(config).unwrap();
        let uuid = crate::auth::offline_uuid("Admin");
        let (tx, _rx) = tokio::sync::mpsc::channel(512);
        let mut game = server.game.lock().unwrap();
        game.add_player(
            &server,
            NewPlayer {
                uuid,
                name: "Admin".into(),
                tx,
                cancel: CancelToken::new(),
                settings: mcs_protocol::packet::ClientSettings::default(),
            },
        )
        .unwrap();

        // /give and /clear
        let outcome = execute(&mut game, &server, CommandSource::Console, "give Admin stone 10");
        assert!(outcome.ok, "{outcome:?}");
        let stone = data::item_id("stone").unwrap();
        let total: i32 = game
            .players
            .get(&uuid)
            .unwrap()
            .inventory
            .iter()
            .filter(|s| s.item_id == stone)
            .map(|s| s.count)
            .sum();
        assert_eq!(total, 10);
        assert!(execute(&mut game, &server, CommandSource::Console, "clear Admin").ok);
        assert!(game.players.get(&uuid).unwrap().inventory.iter().all(|s| s.is_empty()));

        // /setblock with relative coordinates from the player (spawn 0.5,-60,0.5).
        let outcome = execute(&mut game, &server, CommandSource::Player(uuid), "setblock ~2 ~ ~2 stone");
        assert!(outcome.ok, "{outcome:?}");
        assert_eq!(
            data::block_name(game.world.get_block(DimensionKind::Overworld, 2, -60, 2)),
            "stone"
        );

        // /fill
        let outcome = execute(
            &mut game,
            &server,
            CommandSource::Console,
            "fill 4 -60 4 5 -60 5 oak_planks",
        );
        assert!(outcome.ok, "{outcome:?}");
        assert_eq!(
            data::block_name(game.world.get_block(DimensionKind::Overworld, 5, -60, 5)),
            "oak_planks"
        );

        // /summon
        let outcome = execute(&mut game, &server, CommandSource::Console, "summon cow 6 -60 6");
        assert!(outcome.ok, "{outcome:?}");
        assert!(game
            .mobs
            .values()
            .any(|m| m.kind == crate::mobs::MobKind::Cow && (m.x - 6.5).abs() < 1e-6));

        // /difficulty broadcasts and updates state.
        assert!(execute(&mut game, &server, CommandSource::Console, "difficulty hard").ok);
        assert_eq!(game.difficulty, 3);

        // /op and /deop update the persisted ops set.
        assert!(execute(&mut game, &server, CommandSource::Console, "op Bob").ok);
        assert!(game.ops.contains("bob"));
        assert!(execute(&mut game, &server, CommandSource::Console, "deop Bob").ok);
        assert!(!game.ops.contains("bob"));
        assert!(dir.join("world").join("ops.txt").exists());

        // /kill kills even though the player would normally be protected as an operator.
        assert!(execute(&mut game, &server, CommandSource::Console, "kill Admin").ok);
        let player = game.players.get(&uuid).unwrap();
        assert!(player.dead);
        assert_eq!(player.health, 0.0);

        // /msg returns a whisper confirmation and delivers to the target.
        let outcome = execute(&mut game, &server, CommandSource::Console, "msg Admin hello there");
        assert!(outcome.ok, "{outcome:?}");
        assert!(outcome.message.unwrap_or_default().contains("You whisper to Admin: hello there"));
        drop(game);
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn command_tree_is_well_formed() {
        let tree = build_command_tree();
        assert_eq!(tree.root_index, 0);
        assert!(tree.nodes.len() > 10);
        for (i, node) in tree.nodes.iter().enumerate() {
            for &child in &node.children {
                assert!((child as usize) < tree.nodes.len(), "node {i} child {child} out of range");
                assert_ne!(child as usize, i, "self child");
            }
        }
        // Root children are the top-level commands.
        let names: Vec<String> = tree.nodes[0]
            .children
            .iter()
            .filter_map(|&c| match &tree.nodes[c as usize].kind {
                cb::CommandNodeKind::Literal(name) => Some(name.clone()),
                _ => None,
            })
            .collect();
        for expected in ["help", "list", "say", "me", "tp", "gamemode", "time", "kick", "stop"] {
            assert!(names.contains(&expected.to_string()), "missing /{expected}");
        }
    }
}
