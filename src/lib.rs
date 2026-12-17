#![forbid(unsafe_code)]
//! Clean-room offline and force-loaded chunk manager for Sunrise servers.

pub mod commands;
pub mod config;
pub mod manager;
pub mod model;

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use sunrise_plugin_sdk::actor::MessageSink;
use sunrise_plugin_sdk::command::CommandContext;
use sunrise_plugin_sdk::events::world::WorldLoadEvent;
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::manager::{Plugin, PluginContext};
use sunrise_plugin_sdk::prelude::*;

pub use commands::{COMMAND_NAME, HELP_TEXT, command_spec, format_entry, format_list, format_top};
pub use config::{
    CONFIG_FILE, ChunkLoadersConfig, STATE_FILE, STATE_VERSION, load_config, load_state,
    save_config, save_state,
};
pub use manager::{
    ChunkLoadersService, LoaderError, MAX_WORLD_LEN, ReloadReport, TicketFailure, TopReport,
};
pub use model::ChunkLoaderEntry;

pub const PLUGIN_NAME: &str = "sunrise-chunkloaders";
pub const USE_PERMISSION: &str = "sunrise.chunkloaders.use";
pub const ADMIN_PERMISSION: &str = "sunrise.chunkloaders.admin";

#[must_use]
pub fn plugin_meta() -> PluginMeta {
    PluginMeta::new(PLUGIN_NAME, env!("CARGO_PKG_VERSION")).with_api_version(ApiVersion::new(8, 0))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

fn resolve_player_name(server: &dyn ServerContext, id: PlayerId) -> Option<String> {
    server
        .online_players()
        .into_iter()
        .find(|player| player.id == id)
        .map(|player| player.name.to_owned())
        .or_else(|| {
            server
                .offline_player(id)
                .and_then(|player| player.name())
                .map(str::to_owned)
        })
}

fn log_failures(server: &mut dyn ServerContext, failures: &[TicketFailure]) {
    for failure in failures {
        server.logger().warn(PLUGIN_NAME, &failure.message);
    }
}

/// Sunrise SDK plugin entry point.
pub struct SunriseChunkloadersPlugin {
    meta: PluginMeta,
    service: Arc<ChunkLoadersService>,
}

impl SunriseChunkloadersPlugin {
    #[must_use]
    pub fn new() -> Self {
        Self {
            meta: plugin_meta(),
            service: Arc::new(ChunkLoadersService::new()),
        }
    }

    #[must_use]
    pub fn with_service(service: Arc<ChunkLoadersService>) -> Self {
        Self {
            meta: plugin_meta(),
            service,
        }
    }

    #[must_use]
    pub fn service(&self) -> Arc<ChunkLoadersService> {
        Arc::clone(&self.service)
    }
}

impl Default for SunriseChunkloadersPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for SunriseChunkloadersPlugin {
    fn meta(&self) -> &PluginMeta {
        &self.meta
    }

    fn on_enable(&mut self, ctx: &mut PluginContext<'_>) -> SdkResult<()> {
        {
            let config = ctx.config();
            self.service.load_from(&config)?;
            self.service.save_config(&config)?;
        }
        self.service
            .adopt_chunk_ticket_owner(ctx.chunk_ticket_owner());
        ctx.register_service(Arc::clone(&self.service))?;
        let failures = self.service.sync_chunk_tickets(ctx.server());
        log_failures(ctx.server(), &failures);
        let service = Arc::clone(&self.service);
        ctx.subscribe::<WorldLoadEvent>(EventPriority::Normal, move |event, server| {
            let failures = service.sync_world_chunk_tickets(server, event.world.as_str());
            log_failures(server, &failures);
        });
        let service = Arc::clone(&self.service);
        ctx.subscribe::<PlayerJoinEvent>(EventPriority::Normal, move |event, server| {
            let name = resolve_player_name(server, event.player);
            service.note_player_join(event.player, name.as_deref());
            let failures = service.sync_chunk_tickets(server);
            log_failures(server, &failures);
        });
        let service = Arc::clone(&self.service);
        ctx.subscribe::<PlayerQuitEvent>(EventPriority::Normal, move |event, server| {
            let name = resolve_player_name(server, event.player)
                .or_else(|| service.player_name(event.player));
            service.note_player_quit(event.player, name.as_deref());
            let failures = service.sync_chunk_tickets(server);
            log_failures(server, &failures);
        });
        let service = Arc::clone(&self.service);
        ctx.register_command(
            commands::command_spec(),
            Box::new(
                move |ctx: &CommandContext<'_>,
                      server: &mut dyn ServerContext,
                      sink: &mut dyn MessageSink| {
                    commands::handle_command(
                        &service,
                        ctx.actor.name(),
                        ctx.args,
                        server,
                        sink,
                        now_ms(),
                    )
                },
            ),
        )?;
        ctx.logger().info(PLUGIN_NAME, "enabled");
        Ok(())
    }

    fn on_disable(&mut self, ctx: &mut PluginContext<'_>) -> SdkResult<()> {
        let persist_result = {
            let config = ctx.config();
            self.service.persist(&config)
        };
        let warnings = self.service.release_chunk_tickets(ctx.server());
        for warning in &warnings {
            ctx.logger().warn(PLUGIN_NAME, warning);
        }
        ctx.logger().info(PLUGIN_NAME, "disabled");
        persist_result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_meta_negotiates_api_version() {
        let meta = plugin_meta();
        assert_eq!(meta.name, PLUGIN_NAME);
        assert_eq!(meta.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(meta.api_version, Some(ApiVersion::new(8, 0)));
        assert!(ApiVersion::new(8, 0).is_compatible_with(CURRENT_API_VERSION));
    }

    #[test]
    fn enable_registers_service_and_disable_cleans_up() {
        let mut host = LiveServerHost::new();
        let mut manager = PluginManager::new();
        assert!(
            manager
                .register(Box::new(SunriseChunkloadersPlugin::new()))
                .is_ok()
        );
        assert!(manager.enable_plugin(PLUGIN_NAME, &mut host).is_ok());
        assert_eq!(manager.state(PLUGIN_NAME), Some(&PluginState::Enabled));
        assert!(host.services().contains::<ChunkLoadersService>());
        assert!(manager.disable_plugin(PLUGIN_NAME, &mut host).is_ok());
        assert_eq!(manager.state(PLUGIN_NAME), Some(&PluginState::Disabled));
    }
}
