//! End-to-end lifecycle and command tests against the SDK live host.

use sunrise_chunkloaders::{
    ChunkLoadersService, PLUGIN_NAME, SunriseChunkloadersPlugin, plugin_meta,
};
use sunrise_plugin_sdk::actor::{CommandActor, VecMessageSink};
use sunrise_plugin_sdk::identity::{PlayerId, PlayerRef, WorldId};
use sunrise_plugin_sdk::live_host::LiveServerHost;
use sunrise_plugin_sdk::manager::{PluginManager, PluginState};
use sunrise_plugin_sdk::permission::{DenyAll, MapPermissionProvider, Tristate};
use sunrise_plugin_sdk::plugin::CommandResult;
use sunrise_plugin_sdk::prelude::*;
use sunrise_plugin_sdk::world::MockWorld;

fn dispatch(
    host: &mut LiveServerHost,
    actor: &CommandActor,
    line: &str,
) -> (SdkResult<CommandResult>, Vec<String>) {
    let dispatcher = std::mem::take(host.commands_mut());
    let mut sink = VecMessageSink::new();
    let result = dispatcher.dispatch(actor, host, line, &mut sink);
    *host.commands_mut() = dispatcher;
    (result, sink.messages().to_vec())
}

fn player_actor(byte: u8, name: &str) -> CommandActor {
    let id = PlayerId::from_bytes([byte; 16]);
    CommandActor::player(PlayerRef::new(id, name), None)
}

fn setup() -> (LiveServerHost, PluginManager) {
    let mut host = LiveServerHost::new();
    let overworld = WorldId::new("overworld");
    if let Ok(world_id) = overworld {
        host.server_mut().add_world(MockWorld::new(world_id));
    }
    let mut manager = PluginManager::new();
    assert!(
        manager
            .register(Box::new(SunriseChunkloadersPlugin::new()))
            .is_ok()
    );
    assert!(manager.enable_plugin(PLUGIN_NAME, &mut host).is_ok());
    (host, manager)
}

#[test]
fn meta_and_lifecycle_register_service_and_release_tickets() {
    assert_eq!(plugin_meta().name, PLUGIN_NAME);
    let (mut host, mut manager) = setup();
    assert_eq!(manager.state(PLUGIN_NAME), Some(&PluginState::Enabled));
    let service = host.services().require::<ChunkLoadersService>();
    assert!(service.is_ok());
    let admin = player_actor(1, "Admin");
    let (result, messages) = dispatch(&mut host, &admin, "/cl add overworld 1 2 Farm");
    assert!(matches!(result, Ok(CommandResult::Ok(_))));
    assert!(
        messages
            .iter()
            .any(|line| line.contains("Added chunk loader"))
    );
    let Ok(service) = host.services().require::<ChunkLoadersService>() else {
        panic!("service missing");
    };
    assert_eq!(service.entries().len(), 1);
    assert_eq!(service.held_ticket_count(), 1);
    assert!(manager.disable_plugin(PLUGIN_NAME, &mut host).is_ok());
    assert_eq!(service.held_ticket_count(), 0);
}

#[test]
fn freeze_unfreeze_top_reload_and_remove_flow() {
    let (mut host, _manager) = setup();
    let admin = player_actor(1, "Admin");
    let (_, msg) = dispatch(&mut host, &admin, "/chunkloaders add overworld 3 -4 Base");
    assert!(msg.iter().any(|line| line.contains("(3, -4)")));
    let (_, msg) = dispatch(&mut host, &admin, "/cl list");
    assert!(msg.iter().any(|line| line.contains("Chunk loaders (1):")));
    let (_, msg) = dispatch(&mut host, &admin, "/cl freeze overworld 3 -4");
    assert!(msg.iter().any(|line| line.contains("Froze chunk loader")));
    let Ok(service) = host.services().require::<ChunkLoadersService>() else {
        panic!("service missing");
    };
    assert_eq!(service.held_ticket_count(), 0);
    assert!(service.entries().first().is_some_and(|entry| entry.frozen));
    let (_, msg) = dispatch(&mut host, &admin, "/cl top");
    assert!(
        msg.iter()
            .any(|line| line.contains("No active chunk loaders."))
    );
    let (_, msg) = dispatch(&mut host, &admin, "/cl unfreeze overworld 3 -4");
    assert!(msg.iter().any(|line| line.contains("Unfroze chunk loader")));
    assert_eq!(service.held_ticket_count(), 1);
    let (_, msg) = dispatch(&mut host, &admin, "/cl reload");
    assert!(
        msg.iter()
            .any(|line| line.contains("Reloaded 1 chunk loader(s)"))
    );
    let (_, msg) = dispatch(&mut host, &admin, "/cl remove overworld 3 -4");
    assert!(msg.iter().any(|line| line.contains("Removed chunk loader")));
    assert_eq!(service.held_ticket_count(), 0);
    assert!(service.entries().is_empty());
}

#[test]
fn permission_nodes_gate_use_and_admin_actions() {
    let (mut host, _manager) = setup();
    host.server_mut().set_permission_provider(Box::new(DenyAll));
    let newbie = player_actor(2, "Newbie");
    let (result, messages) = dispatch(&mut host, &newbie, "/cl add overworld 0 0");
    assert!(result.is_err());
    assert!(
        messages
            .iter()
            .any(|line| line.contains("requires 'sunrise.chunkloaders.use'"))
    );

    let helper_id = PlayerId::from_bytes([3; 16]);
    let mut perms = MapPermissionProvider::new();
    perms.set(helper_id, "sunrise.chunkloaders.use", Tristate::True);
    host.server_mut().set_permission_provider(Box::new(perms));
    let helper = CommandActor::player(PlayerRef::new(helper_id, "Helper"), None);
    let (result, messages) = dispatch(&mut host, &helper, "/cl add overworld 5 5 Base");
    assert!(matches!(result, Ok(CommandResult::Ok(_))));
    assert!(messages.iter().any(|line| line.contains("owned by Helper")));
    let (result, messages) = dispatch(&mut host, &helper, "/cl freeze overworld 5 5");
    assert!(result.is_err());
    assert!(
        messages
            .iter()
            .any(|line| line.contains("requires 'sunrise.chunkloaders.admin'"))
    );
}

#[test]
fn reload_reads_updated_caps_and_persists_to_host_config() {
    let (mut host, _manager) = setup();
    let raw_config = "{\"global_cap\":1,\"default_player_cap\":0,\"per_player_caps\":{},\"offline_allowed\":true}";
    assert!(
        host.server()
            .config()
            .save_raw("sunrise-chunkloaders/config.json", raw_config)
            .is_ok()
    );
    let admin = player_actor(1, "Admin");
    let (_, msg) = dispatch(&mut host, &admin, "/cl reload");
    assert!(msg.iter().any(|line| line.contains("global_cap=1")));
    let (result, _) = dispatch(&mut host, &admin, "/cl add overworld 0 0");
    assert!(matches!(result, Ok(CommandResult::Ok(_))));
    let (result, msg) = dispatch(&mut host, &admin, "/cl add overworld 1 0");
    assert!(matches!(result, Ok(CommandResult::Error(_))));
    assert!(msg.iter().any(|line| line.contains("cap reached")));
    let raw_state = host
        .server()
        .config()
        .load_raw("sunrise-chunkloaders/loaders.json");
    assert!(
        raw_state
            .ok()
            .flatten()
            .is_some_and(|raw| raw.contains("overworld"))
    );
}
