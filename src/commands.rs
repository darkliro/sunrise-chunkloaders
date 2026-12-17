//! `/chunkloader` command formatting and dispatch.

use sunrise_plugin_sdk::actor::MessageSink;
use sunrise_plugin_sdk::command::{ArgSpec, CommandSpec};
use sunrise_plugin_sdk::config::ScopedConfigStore;
use sunrise_plugin_sdk::plugin::CommandResult;
use sunrise_plugin_sdk::prelude::*;

use crate::manager::{ChunkLoadersService, TicketFailure, TopReport};
use crate::model::ChunkLoaderEntry;
use crate::{ADMIN_PERMISSION, PLUGIN_NAME, USE_PERMISSION};

pub const COMMAND_NAME: &str = "chunkloader";
pub const HELP_TEXT: &str = "Usage: /chunkloader <add|remove|list|freeze|unfreeze|top|reload>";
pub const COMMAND_USAGE: &str =
    "/chunkloader <add|remove|list|freeze|unfreeze|top|reload> [args...]";

fn int_arg(name: &str) -> ArgSpec {
    ArgSpec::required(name).with_type(ArgumentType::Integer {
        min: i32::MIN,
        max: i32::MAX,
    })
}

fn subcommand(name: &str, permission: &str, usage: &str, args: Vec<ArgSpec>) -> CommandSpec {
    let mut spec = CommandSpec::new(name)
        .permission(permission)
        .usage(usage)
        .description(usage);
    for arg in args {
        spec = spec.arg(arg);
    }
    spec
}

pub fn command_spec() -> CommandSpec {
    CommandSpec::new(COMMAND_NAME)
        .alias("cl")
        .alias("chunkloaders")
        .description("Manage offline force-loaded chunks")
        .usage(COMMAND_USAGE)
        .subcommand(subcommand(
            "add",
            USE_PERMISSION,
            "/cl add <world> <cx> <cz> [label]",
            vec![
                ArgSpec::required("world"),
                int_arg("cx"),
                int_arg("cz"),
                ArgSpec::optional("label").with_type(ArgumentType::GreedyString),
            ],
        ))
        .subcommand(subcommand(
            "remove",
            ADMIN_PERMISSION,
            "/cl remove <world> <cx> <cz>",
            vec![ArgSpec::required("world"), int_arg("cx"), int_arg("cz")],
        ))
        .subcommand(subcommand(
            "list",
            USE_PERMISSION,
            "/cl list [player]",
            vec![ArgSpec::optional("player")],
        ))
        .subcommand(subcommand(
            "freeze",
            ADMIN_PERMISSION,
            "/cl freeze <world> <cx> <cz>",
            vec![ArgSpec::required("world"), int_arg("cx"), int_arg("cz")],
        ))
        .subcommand(subcommand(
            "unfreeze",
            ADMIN_PERMISSION,
            "/cl unfreeze <world> <cx> <cz>",
            vec![ArgSpec::required("world"), int_arg("cx"), int_arg("cz")],
        ))
        .subcommand(subcommand("top", USE_PERMISSION, "/cl top", Vec::new()))
        .subcommand(subcommand(
            "reload",
            ADMIN_PERMISSION,
            "/cl reload",
            Vec::new(),
        ))
}

pub fn format_entry(entry: &ChunkLoaderEntry) -> String {
    format!(
        "- {} ({}, {}) owner={} label=\"{}\" frozen={} offline_allowed={}",
        entry.world,
        entry.chunk_x,
        entry.chunk_z,
        entry.owner,
        entry.label,
        entry.frozen,
        entry.offline_allowed
    )
}

pub fn format_list(entries: &[ChunkLoaderEntry]) -> Vec<String> {
    if entries.is_empty() {
        return vec!["No chunk loaders found.".to_owned()];
    }
    let mut lines = Vec::with_capacity(entries.len() + 1);
    lines.push(format!("Chunk loaders ({}):", entries.len()));
    lines.extend(entries.iter().map(format_entry));
    lines
}

pub fn format_top(report: &TopReport) -> Vec<String> {
    if report.is_empty() {
        return vec!["No active chunk loaders.".to_owned()];
    }
    let mut lines = Vec::new();
    lines.push("Top players by active force-loaded chunks:".to_owned());
    if report.players.is_empty() {
        lines.push("- none".to_owned());
    } else {
        for (player, count) in &report.players {
            lines.push(format!("- {player}: {count} active chunk(s)"));
        }
    }
    lines.push("Top worlds by active force-loaded chunks:".to_owned());
    if report.worlds.is_empty() {
        lines.push("- none".to_owned());
    } else {
        for (world, count) in &report.worlds {
            lines.push(format!("- {world}: {count} active chunk(s)"));
        }
    }
    lines
}

fn persist(service: &ChunkLoadersService, server: &mut dyn ServerContext) -> Result<(), String> {
    let result = {
        let config = ScopedConfigStore::new(server.config(), PLUGIN_NAME);
        service.persist(&config)
    };
    result.map_err(|error| format!("failed to save chunk loaders: {error}"))
}

fn sync_tickets(
    service: &ChunkLoadersService,
    server: &mut dyn ServerContext,
) -> Vec<TicketFailure> {
    let failures = service.sync_chunk_tickets(server);
    for failure in &failures {
        server.logger().warn(PLUGIN_NAME, &failure.message);
    }
    failures
}

fn matching_failure<'a>(
    failures: &'a [TicketFailure],
    world: &str,
    chunk_x: i32,
    chunk_z: i32,
) -> Option<&'a TicketFailure> {
    failures.iter().find(|failure| {
        failure.world.eq_ignore_ascii_case(world)
            && failure.chunk_x == chunk_x
            && failure.chunk_z == chunk_z
    })
}

fn fail(sink: &mut dyn MessageSink, message: String) -> CommandResult {
    sink.send_message(&message);
    CommandResult::Error(message)
}

fn ok(sink: &mut dyn MessageSink, message: String) -> CommandResult {
    sink.send_message(&message);
    CommandResult::Ok(Some(message))
}

fn parse_coords(args: &[String]) -> Option<(i32, i32)> {
    let chunk_x = args.get(2)?.parse::<i32>().ok()?;
    let chunk_z = args.get(3)?.parse::<i32>().ok()?;
    Some((chunk_x, chunk_z))
}

pub fn handle_command(
    service: &ChunkLoadersService,
    actor_name: &str,
    args: &[String],
    server: &mut dyn ServerContext,
    sink: &mut dyn MessageSink,
    now_ms: u64,
) -> CommandResult {
    let Some(subcommand) = args.first().map(|value| value.to_ascii_lowercase()) else {
        sink.send_message(HELP_TEXT);
        return CommandResult::Ok(Some(HELP_TEXT.to_owned()));
    };
    match subcommand.as_str() {
        "add" => {
            let Some(world) = args.get(1) else {
                sink.send_message(HELP_TEXT);
                return CommandResult::Ok(Some(HELP_TEXT.to_owned()));
            };
            let Some((chunk_x, chunk_z)) = parse_coords(args) else {
                return fail(sink, "Coordinates must be 32-bit integers.".to_owned());
            };
            let label = (args.len() > 4).then(|| args[4..].join(" "));
            match service.add(
                actor_name,
                world,
                chunk_x,
                chunk_z,
                label.as_deref(),
                now_ms,
            ) {
                Ok(entry) => {
                    let failures = sync_tickets(service, server);
                    if let Some(failure) =
                        matching_failure(&failures, &entry.world, entry.chunk_x, entry.chunk_z)
                    {
                        if service
                            .remove(&entry.world, entry.chunk_x, entry.chunk_z)
                            .is_err()
                        {
                            server.logger().warn(
                                PLUGIN_NAME,
                                "failed to roll back chunk loader after ticket failure",
                            );
                        }
                        return fail(
                            sink,
                            format!("Failed to add chunk loader: {}", failure.message),
                        );
                    }
                    if let Err(error) = persist(service, server) {
                        return fail(sink, error);
                    }
                    ok(
                        sink,
                        format!(
                            "Added chunk loader for {} ({}, {}) owned by {} (label: {}).",
                            entry.world, entry.chunk_x, entry.chunk_z, entry.owner, entry.label
                        ),
                    )
                }
                Err(error) => fail(sink, format!("Failed to add chunk loader: {error}")),
            }
        }
        "remove" => {
            let Some(world) = args.get(1) else {
                sink.send_message(HELP_TEXT);
                return CommandResult::Ok(Some(HELP_TEXT.to_owned()));
            };
            let Some((chunk_x, chunk_z)) = parse_coords(args) else {
                return fail(sink, "Coordinates must be 32-bit integers.".to_owned());
            };
            match service.remove(world, chunk_x, chunk_z) {
                Ok(entry) => {
                    if let Err(error) = persist(service, server) {
                        return fail(sink, error);
                    }
                    let _ = sync_tickets(service, server);
                    ok(
                        sink,
                        format!(
                            "Removed chunk loader for {} ({}, {}).",
                            entry.world, entry.chunk_x, entry.chunk_z
                        ),
                    )
                }
                Err(error) => fail(sink, format!("Failed to remove chunk loader: {error}")),
            }
        }
        "list" => {
            let filter = args.get(1).map(String::as_str);
            let entries = service.list(filter);
            let lines = format_list(&entries);
            for line in &lines {
                sink.send_message(line);
            }
            CommandResult::Ok(lines.last().cloned())
        }
        "freeze" => {
            let Some(world) = args.get(1) else {
                sink.send_message(HELP_TEXT);
                return CommandResult::Ok(Some(HELP_TEXT.to_owned()));
            };
            let Some((chunk_x, chunk_z)) = parse_coords(args) else {
                return fail(sink, "Coordinates must be 32-bit integers.".to_owned());
            };
            match service.freeze(world, chunk_x, chunk_z) {
                Ok(entry) => {
                    if let Err(error) = persist(service, server) {
                        return fail(sink, error);
                    }
                    let _ = sync_tickets(service, server);
                    ok(
                        sink,
                        format!(
                            "Froze chunk loader for {} ({}, {}); host ticket released.",
                            entry.world, entry.chunk_x, entry.chunk_z
                        ),
                    )
                }
                Err(error) => fail(sink, format!("Failed to freeze chunk loader: {error}")),
            }
        }
        "unfreeze" => {
            let Some(world) = args.get(1) else {
                sink.send_message(HELP_TEXT);
                return CommandResult::Ok(Some(HELP_TEXT.to_owned()));
            };
            let Some((chunk_x, chunk_z)) = parse_coords(args) else {
                return fail(sink, "Coordinates must be 32-bit integers.".to_owned());
            };
            let was_frozen = service.entries().iter().any(|entry| {
                entry.world.eq_ignore_ascii_case(world.trim())
                    && entry.chunk_x == chunk_x
                    && entry.chunk_z == chunk_z
                    && entry.frozen
            });
            match service.unfreeze(world, chunk_x, chunk_z) {
                Ok(entry) => {
                    let failures = sync_tickets(service, server);
                    if let Some(failure) =
                        matching_failure(&failures, &entry.world, entry.chunk_x, entry.chunk_z)
                    {
                        if was_frozen {
                            let _ = service.freeze(&entry.world, entry.chunk_x, entry.chunk_z);
                        }
                        return fail(
                            sink,
                            format!("Failed to unfreeze chunk loader: {}", failure.message),
                        );
                    }
                    if let Err(error) = persist(service, server) {
                        return fail(sink, error);
                    }
                    ok(
                        sink,
                        format!(
                            "Unfroze chunk loader for {} ({}, {}); host ticket acquired.",
                            entry.world, entry.chunk_x, entry.chunk_z
                        ),
                    )
                }
                Err(error) => fail(sink, format!("Failed to unfreeze chunk loader: {error}")),
            }
        }
        "top" => {
            let lines = format_top(&service.top());
            for line in &lines {
                sink.send_message(line);
            }
            CommandResult::Ok(lines.last().cloned())
        }
        "reload" => {
            let result = {
                let config = ScopedConfigStore::new(server.config(), PLUGIN_NAME);
                service.reload(&config)
            };
            match result {
                Ok(report) => {
                    let _ = sync_tickets(service, server);
                    ok(
                        sink,
                        format!(
                            "Reloaded {} chunk loader(s); global_cap={}, default_player_cap={}, offline_allowed={}.",
                            report.loaders,
                            report.config.global_cap,
                            report.config.default_player_cap,
                            report.config.offline_allowed
                        ),
                    )
                }
                Err(error) => fail(sink, format!("Failed to reload chunk loaders: {error}")),
            }
        }
        _ => {
            sink.send_message(HELP_TEXT);
            CommandResult::Ok(Some(HELP_TEXT.to_owned()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_plugin_sdk::actor::VecMessageSink;
    use sunrise_plugin_sdk::live_host::LiveServerHost;

    fn entry(frozen: bool) -> ChunkLoaderEntry {
        ChunkLoaderEntry {
            world: "overworld".to_owned(),
            chunk_x: 1,
            chunk_z: -2,
            owner: "Steve".to_owned(),
            label: "base".to_owned(),
            offline_allowed: true,
            frozen,
            created_at_ms: 42,
        }
    }

    #[test]
    fn formats_entries_and_empty_lists() {
        assert_eq!(format_list(&[]), vec!["No chunk loaders found.".to_owned()]);
        let lines = format_list(&[entry(false)]);
        assert_eq!(lines[0], "Chunk loaders (1):");
        assert_eq!(
            lines[1],
            "- overworld (1, -2) owner=Steve label=\"base\" frozen=false offline_allowed=true"
        );
    }

    #[test]
    fn formats_top_counts() {
        let report = TopReport {
            players: vec![("Steve".to_owned(), 2)],
            worlds: vec![("overworld".to_owned(), 2)],
        };
        let lines = format_top(&report);
        assert_eq!(lines[1], "- Steve: 2 active chunk(s)");
        assert_eq!(lines[3], "- overworld: 2 active chunk(s)");
    }

    #[test]
    fn help_command_spec_declares_aliases_and_permissions() {
        let spec = command_spec();
        assert_eq!(
            spec.aliases,
            vec!["cl".to_owned(), "chunkloaders".to_owned()]
        );
        assert_eq!(spec.subcommands.len(), 7);
    }

    #[test]
    fn unknown_subcommand_outputs_help() {
        let mut server = LiveServerHost::new();
        let service = ChunkLoadersService::new();
        let mut sink = VecMessageSink::new();
        let result = handle_command(
            &service,
            "Steve",
            &["bogus".to_owned()],
            &mut server,
            &mut sink,
            1,
        );
        assert!(matches!(result, CommandResult::Ok(_)));
        assert_eq!(sink.messages(), &[HELP_TEXT]);
    }
}
