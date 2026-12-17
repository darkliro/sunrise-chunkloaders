//! Clean-room chunk loader manager and host ticket binding.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};

use sunrise_plugin_sdk::chunk_world::{ChunkTicketId, ChunkTicketOwner};
use sunrise_plugin_sdk::config::ConfigStore;
use sunrise_plugin_sdk::error::SdkResult;
use sunrise_plugin_sdk::identity::{PlayerId, WorldId};
use sunrise_plugin_sdk::server::ServerContext;
use sunrise_plugin_sdk::spatial::ChunkPos;

use crate::config::{self, ChunkLoadersConfig, LoaderState, STATE_VERSION};
use crate::model::ChunkLoaderEntry;

/// Maximum accepted world identifier length.
pub const MAX_WORLD_LEN: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoaderError {
    InvalidWorld(String),
    Duplicate {
        world: String,
        chunk_x: i32,
        chunk_z: i32,
    },
    NotFound {
        world: String,
        chunk_x: i32,
        chunk_z: i32,
    },
    CapExceeded {
        scope: String,
        limit: usize,
    },
}

impl fmt::Display for LoaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidWorld(reason) => write!(f, "invalid world '{reason}'"),
            Self::Duplicate {
                world,
                chunk_x,
                chunk_z,
            } => {
                write!(
                    f,
                    "chunk loader already exists for {world} ({chunk_x}, {chunk_z})"
                )
            }
            Self::NotFound {
                world,
                chunk_x,
                chunk_z,
            } => {
                write!(f, "no chunk loader for {world} ({chunk_x}, {chunk_z})")
            }
            Self::CapExceeded { scope, limit } => {
                write!(f, "chunk loader cap reached for {scope} (limit {limit})")
            }
        }
    }
}

impl std::error::Error for LoaderError {}

/// Result of one `/cl reload`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReloadReport {
    pub config: ChunkLoadersConfig,
    pub loaders: usize,
}

/// One host ticket reconcile failure for a specific loader position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TicketFailure {
    pub world: String,
    pub chunk_x: i32,
    pub chunk_z: i32,
    pub message: String,
}

/// Active chunk counts grouped for `/cl top`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TopReport {
    pub players: Vec<(String, usize)>,
    pub worlds: Vec<(String, usize)>,
}

impl TopReport {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.players.is_empty() && self.worlds.is_empty()
    }
}

struct ServiceState {
    config: ChunkLoadersConfig,
    loaders: Vec<ChunkLoaderEntry>,
    offline_owners: BTreeSet<String>,
    player_names: HashMap<PlayerId, String>,
}

#[derive(Default)]
struct HostBinding {
    owner: Option<ChunkTicketOwner>,
    tickets: BTreeMap<(String, i32, i32), ChunkTicketId>,
}

/// Thread-safe chunk loader service, also exported through the SDK `ServiceRegistry`.
pub struct ChunkLoadersService {
    state: Mutex<ServiceState>,
    host: Mutex<HostBinding>,
}

impl Default for ChunkLoadersService {
    fn default() -> Self {
        Self::new()
    }
}

impl ChunkLoadersService {
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Mutex::new(ServiceState {
                config: ChunkLoadersConfig::default(),
                loaders: Vec::new(),
                offline_owners: BTreeSet::new(),
                player_names: HashMap::new(),
            }),
            host: Mutex::new(HostBinding::default()),
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, ServiceState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_host(&self) -> MutexGuard<'_, HostBinding> {
        self.host.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Loads `config.json` and `loaders.json` from `store`, replacing memory state.
    pub fn load_from(&self, store: &dyn ConfigStore) -> SdkResult<()> {
        let config = config::load_config(store)?;
        let state = config::load_state(store)?;
        let mut inner = self.lock_state();
        inner.config = config;
        inner.loaders = state.loaders;
        Ok(())
    }

    /// Reloads config and persisted loaders from `store`.
    pub fn reload(&self, store: &dyn ConfigStore) -> SdkResult<ReloadReport> {
        self.load_from(store)?;
        let inner = self.lock_state();
        Ok(ReloadReport {
            config: inner.config.clone(),
            loaders: inner.loaders.len(),
        })
    }

    /// Persists only the current configuration.
    pub fn save_config(&self, store: &dyn ConfigStore) -> SdkResult<()> {
        let config = self.lock_state().config.clone();
        config::save_config(store, &config)
    }

    /// Persists loaders and config together.
    pub fn persist(&self, store: &dyn ConfigStore) -> SdkResult<()> {
        let (state, config) = {
            let inner = self.lock_state();
            (
                LoaderState {
                    version: STATE_VERSION,
                    loaders: inner.loaders.clone(),
                },
                inner.config.clone(),
            )
        };
        config::save_config(store, &config)?;
        config::save_state(store, &state)
    }

    #[must_use]
    pub fn config(&self) -> ChunkLoadersConfig {
        self.lock_state().config.clone()
    }

    #[must_use]
    pub fn entries(&self) -> Vec<ChunkLoaderEntry> {
        self.lock_state().loaders.clone()
    }

    /// Registers `owner` for this plugin generation and drops stale ticket-bookkeeping.
    pub fn adopt_chunk_ticket_owner(&self, owner: ChunkTicketOwner) {
        let mut host = self.lock_host();
        host.owner = Some(owner);
        host.tickets.clear();
    }

    /// Number of host chunk tickets currently held by the plugin.
    #[must_use]
    pub fn held_ticket_count(&self) -> usize {
        self.lock_host().tickets.len()
    }

    /// Marks a player as online and remembers their id-to-name mapping for quit events.
    pub fn note_player_join(&self, player: PlayerId, name: Option<&str>) {
        let Some(name) = name.map(str::trim).filter(|value| !value.is_empty()) else {
            return;
        };
        let mut state = self.lock_state();
        state.player_names.insert(player, name.to_owned());
        state.offline_owners.remove(&name.to_ascii_lowercase());
    }

    /// Marks a player as offline; resolves the name from the join cache when absent.
    pub fn note_player_quit(&self, player: PlayerId, name: Option<&str>) {
        let mut state = self.lock_state();
        let resolved = name
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .or_else(|| state.player_names.get(&player).cloned());
        if let Some(name) = resolved {
            state.offline_owners.insert(name.to_ascii_lowercase());
            state.player_names.insert(player, name);
        }
    }

    /// Last known name for a player id, if this service observed a join or quit.
    #[must_use]
    pub fn player_name(&self, player: PlayerId) -> Option<String> {
        self.lock_state().player_names.get(&player).cloned()
    }

    /// Adds a loader after validating world, duplicate and cap constraints.
    pub fn add(
        &self,
        owner: &str,
        world: &str,
        chunk_x: i32,
        chunk_z: i32,
        label: Option<&str>,
        now_ms: u64,
    ) -> Result<ChunkLoaderEntry, LoaderError> {
        let world = normalize_world(world)?;
        let mut state = self.lock_state();
        if state.loaders.iter().any(|entry| {
            entry.world.eq_ignore_ascii_case(&world)
                && entry.chunk_x == chunk_x
                && entry.chunk_z == chunk_z
        }) {
            return Err(LoaderError::Duplicate {
                world,
                chunk_x,
                chunk_z,
            });
        }
        check_caps(&state, owner)?;
        let label = label
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("unnamed")
            .to_owned();
        let entry = ChunkLoaderEntry {
            world,
            chunk_x,
            chunk_z,
            owner: owner.to_owned(),
            label,
            offline_allowed: state.config.offline_allowed,
            frozen: false,
            created_at_ms: now_ms,
        };
        state.loaders.push(entry.clone());
        Ok(entry)
    }

    /// Removes a loader record.
    pub fn remove(
        &self,
        world: &str,
        chunk_x: i32,
        chunk_z: i32,
    ) -> Result<ChunkLoaderEntry, LoaderError> {
        let world = normalize_world(world)?;
        let mut state = self.lock_state();
        let index = find_index(&state.loaders, &world, chunk_x, chunk_z).ok_or_else(|| {
            LoaderError::NotFound {
                world: world.clone(),
                chunk_x,
                chunk_z,
            }
        })?;
        Ok(state.loaders.remove(index))
    }

    /// Marks a loader frozen so the host ticket is released without deleting the record.
    pub fn freeze(
        &self,
        world: &str,
        chunk_x: i32,
        chunk_z: i32,
    ) -> Result<ChunkLoaderEntry, LoaderError> {
        let world = normalize_world(world)?;
        let mut state = self.lock_state();
        let index = find_index(&state.loaders, &world, chunk_x, chunk_z).ok_or_else(|| {
            LoaderError::NotFound {
                world: world.clone(),
                chunk_x,
                chunk_z,
            }
        })?;
        state.loaders[index].frozen = true;
        Ok(state.loaders[index].clone())
    }

    /// Marks a frozen loader active again after re-checking caps.
    pub fn unfreeze(
        &self,
        world: &str,
        chunk_x: i32,
        chunk_z: i32,
    ) -> Result<ChunkLoaderEntry, LoaderError> {
        let world = normalize_world(world)?;
        let mut state = self.lock_state();
        let index = find_index(&state.loaders, &world, chunk_x, chunk_z).ok_or_else(|| {
            LoaderError::NotFound {
                world: world.clone(),
                chunk_x,
                chunk_z,
            }
        })?;
        if !state.loaders[index].frozen {
            return Ok(state.loaders[index].clone());
        }
        let owner = state.loaders[index].owner.clone();
        check_caps(&state, &owner)?;
        state.loaders[index].frozen = false;
        Ok(state.loaders[index].clone())
    }

    /// Lists loaders, optionally filtered by owner name (case-insensitive).
    #[must_use]
    pub fn list(&self, player: Option<&str>) -> Vec<ChunkLoaderEntry> {
        let state = self.lock_state();
        let mut entries: Vec<ChunkLoaderEntry> = state
            .loaders
            .iter()
            .filter(|entry| player.is_none_or(|name| entry.owner.eq_ignore_ascii_case(name.trim())))
            .cloned()
            .collect();
        entries.sort_by(|left, right| {
            left.world
                .cmp(&right.world)
                .then_with(|| left.chunk_x.cmp(&right.chunk_x))
                .then_with(|| left.chunk_z.cmp(&right.chunk_z))
                .then_with(|| left.owner.cmp(&right.owner))
        });
        entries
    }

    /// Active (non-frozen) chunk counts grouped by owner and world.
    #[must_use]
    pub fn top(&self) -> TopReport {
        let state = self.lock_state();
        let mut players: BTreeMap<String, usize> = BTreeMap::new();
        let mut worlds: BTreeMap<String, usize> = BTreeMap::new();
        for entry in state
            .loaders
            .iter()
            .filter(|entry| is_desired_active(entry, &state.offline_owners))
        {
            *players.entry(entry.owner.clone()).or_default() += 1;
            *worlds.entry(entry.world.clone()).or_default() += 1;
        }
        TopReport {
            players: sorted_counts(players),
            worlds: sorted_counts(worlds),
        }
    }

    /// Reconciles host chunk tickets with the desired active loader set.
    pub fn sync_chunk_tickets(&self, server: &mut dyn ServerContext) -> Vec<TicketFailure> {
        self.sync_chunk_tickets_filtered(server, None)
    }

    /// Reconciles host chunk tickets only for loaders in one world.
    pub fn sync_world_chunk_tickets(
        &self,
        server: &mut dyn ServerContext,
        world: &str,
    ) -> Vec<TicketFailure> {
        let normalised = world.trim().to_ascii_lowercase();
        self.sync_chunk_tickets_filtered(server, Some(&normalised))
    }

    fn sync_chunk_tickets_filtered(
        &self,
        server: &mut dyn ServerContext,
        world_filter: Option<&str>,
    ) -> Vec<TicketFailure> {
        let desired: BTreeSet<(String, i32, i32)> = {
            let state = self.lock_state();
            state
                .loaders
                .iter()
                .filter(|entry| is_desired_active(entry, &state.offline_owners))
                .filter(|entry| {
                    world_filter.is_none_or(|world| entry.world.eq_ignore_ascii_case(world))
                })
                .map(|entry| (entry.world.clone(), entry.chunk_x, entry.chunk_z))
                .collect()
        };
        let (owner, existing) = {
            let binding = self.lock_host();
            let Some(owner) = binding.owner.clone() else {
                return Vec::new();
            };
            (owner, binding.tickets.clone())
        };
        let Some(host) = server.chunk_world_host() else {
            return Vec::new();
        };
        let mut failures = Vec::new();
        let stale: Vec<((String, i32, i32), ChunkTicketId)> = existing
            .iter()
            .filter(|(key, _)| world_filter.is_none_or(|world| key.0.eq_ignore_ascii_case(world)))
            .filter(|(key, _)| !desired.contains(*key))
            .map(|(key, ticket)| (key.clone(), *ticket))
            .collect();
        for (key, ticket) in stale {
            match host.remove_chunk_ticket(&owner, ticket) {
                Ok(()) => {
                    let mut binding = self.lock_host();
                    if binding.tickets.get(&key) == Some(&ticket) {
                        binding.tickets.remove(&key);
                    }
                }
                Err(error) => failures.push(TicketFailure {
                    world: key.0.clone(),
                    chunk_x: key.1,
                    chunk_z: key.2,
                    message: format!(
                        "failed to release chunk ticket for {} ({}, {}): {error}",
                        key.0, key.1, key.2
                    ),
                }),
            }
        }
        let missing: Vec<(String, i32, i32)> = desired
            .iter()
            .filter(|key| !existing.contains_key(*key))
            .cloned()
            .collect();
        for key in missing {
            let Ok(world_id) = WorldId::new(key.0.as_str()) else {
                failures.push(TicketFailure {
                    world: key.0.clone(),
                    chunk_x: key.1,
                    chunk_z: key.2,
                    message: format!(
                        "failed to acquire chunk ticket for invalid world '{}'",
                        key.0
                    ),
                });
                continue;
            };
            match host.add_chunk_ticket(&owner, &world_id, ChunkPos::new(key.1, key.2)) {
                Ok(ticket) => {
                    self.lock_host().tickets.insert(key, ticket);
                }
                Err(error) => failures.push(TicketFailure {
                    world: key.0.clone(),
                    chunk_x: key.1,
                    chunk_z: key.2,
                    message: format!(
                        "failed to acquire chunk ticket for {} ({}, {}): {error}",
                        key.0, key.1, key.2
                    ),
                }),
            }
        }
        failures
    }

    /// Releases every host chunk ticket owned by this plugin generation.
    pub fn release_chunk_tickets(&self, server: &mut dyn ServerContext) -> Vec<String> {
        let (owner, tickets) = {
            let mut binding = self.lock_host();
            let owner = binding.owner.take();
            let tickets = std::mem::take(&mut binding.tickets);
            (owner, tickets)
        };
        let mut warnings = Vec::new();
        let Some(owner) = owner else {
            return warnings;
        };
        let Some(host) = server.chunk_world_host() else {
            return warnings;
        };
        for ((world, chunk_x, chunk_z), ticket) in tickets {
            if let Err(error) = host.remove_chunk_ticket(&owner, ticket) {
                warnings.push(format!(
                    "failed to release chunk ticket for {world} ({chunk_x}, {chunk_z}): {error}"
                ));
            }
        }
        warnings
    }
}

fn normalize_world(world: &str) -> Result<String, LoaderError> {
    let trimmed = world.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_WORLD_LEN
        || trimmed.chars().any(char::is_whitespace)
    {
        return Err(LoaderError::InvalidWorld(world.to_owned()));
    }
    Ok(trimmed.to_ascii_lowercase())
}

fn find_index(
    loaders: &[ChunkLoaderEntry],
    world: &str,
    chunk_x: i32,
    chunk_z: i32,
) -> Option<usize> {
    loaders.iter().position(|entry| {
        entry.world.eq_ignore_ascii_case(world)
            && entry.chunk_x == chunk_x
            && entry.chunk_z == chunk_z
    })
}

fn is_desired_active(entry: &ChunkLoaderEntry, offline_owners: &BTreeSet<String>) -> bool {
    entry.is_active()
        && (entry.offline_allowed || !offline_owners.contains(&entry.owner.to_ascii_lowercase()))
}

fn check_caps(state: &ServiceState, owner: &str) -> Result<(), LoaderError> {
    let active_global = state
        .loaders
        .iter()
        .filter(|entry| is_desired_active(entry, &state.offline_owners))
        .count();
    if state.config.global_cap > 0 && active_global >= state.config.global_cap {
        return Err(LoaderError::CapExceeded {
            scope: "global".to_owned(),
            limit: state.config.global_cap,
        });
    }
    let player_cap = state.config.player_cap(owner);
    let active_player = state
        .loaders
        .iter()
        .filter(|entry| {
            is_desired_active(entry, &state.offline_owners)
                && entry.owner.eq_ignore_ascii_case(owner)
        })
        .count();
    if player_cap > 0 && active_player >= player_cap {
        return Err(LoaderError::CapExceeded {
            scope: format!("player '{owner}'"),
            limit: player_cap,
        });
    }
    Ok(())
}

fn sorted_counts(counts: BTreeMap<String, usize>) -> Vec<(String, usize)> {
    let mut rows: Vec<(String, usize)> = counts.into_iter().collect();
    rows.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_plugin_sdk::config::MemoryConfigStore;

    fn config_store(global_cap: usize, default_player_cap: usize) -> MemoryConfigStore {
        let store = MemoryConfigStore::new();
        let cfg = ChunkLoadersConfig {
            global_cap,
            default_player_cap,
            per_player_caps: BTreeMap::new(),
            offline_allowed: true,
        };
        assert!(config::save_config(&store, &cfg).is_ok());
        store
    }

    #[test]
    fn add_normalizes_world_and_rejects_duplicates_and_bad_worlds() {
        let service = ChunkLoadersService::new();
        let Ok(entry) = service.add("Steve", " Overworld ", 1, -2, Some("  base  "), 10) else {
            panic!("add should succeed");
        };
        assert_eq!(entry.world, "overworld");
        assert_eq!(entry.label, "base");
        assert!(entry.offline_allowed);
        assert!(!entry.frozen);
        assert_eq!(entry.created_at_ms, 10);
        assert!(matches!(
            service.add("Alex", "OVERWORLD", 1, -2, None, 20),
            Err(LoaderError::Duplicate { .. })
        ));
        assert!(matches!(
            service.add("Alex", "bad world", 1, -2, None, 20),
            Err(LoaderError::InvalidWorld(_))
        ));
        assert!(matches!(
            service.add("Alex", "", 1, -2, None, 20),
            Err(LoaderError::InvalidWorld(_))
        ));
    }

    #[test]
    fn zero_caps_are_unrestricted() {
        let store = config_store(0, 0);
        let service = ChunkLoadersService::new();
        assert!(service.load_from(&store).is_ok());
        for x in 0..20 {
            assert!(service.add("Steve", "overworld", x, 0, None, 1).is_ok());
        }
        assert_eq!(service.entries().len(), 20);
    }

    #[test]
    fn global_and_player_caps_apply_and_freeze_frees_slots() {
        let store = config_store(2, 1);
        let service = ChunkLoadersService::new();
        assert!(service.load_from(&store).is_ok());
        assert!(service.add("Steve", "overworld", 0, 0, None, 1).is_ok());
        assert!(matches!(
            service.add("Steve", "overworld", 1, 0, None, 1),
            Err(LoaderError::CapExceeded { .. })
        ));
        assert!(service.add("Alex", "overworld", 1, 0, None, 1).is_ok());
        assert!(matches!(
            service.add("Alex", "overworld", 2, 0, None, 1),
            Err(LoaderError::CapExceeded { scope, .. }) if scope == "global"
        ));
        assert!(service.freeze("overworld", 1, 0).is_ok());
        assert!(service.add("Alex", "overworld", 2, 0, None, 1).is_ok());
        assert!(matches!(
            service.unfreeze("overworld", 1, 0),
            Err(LoaderError::CapExceeded { .. })
        ));
        assert!(service.freeze("overworld", 2, 0).is_ok());
        assert!(service.unfreeze("overworld", 1, 0).is_ok());
    }

    #[test]
    fn list_filters_case_insensitively_and_top_ranks_active_only() {
        let service = ChunkLoadersService::new();
        assert!(service.add("Steve", "overworld", 2, 0, None, 1).is_ok());
        assert!(service.add("Steve", "nether", 1, 0, None, 1).is_ok());
        assert!(service.add("Alex", "overworld", 0, 0, None, 1).is_ok());
        assert!(service.add("Alex", "overworld", 5, 0, None, 1).is_ok());
        assert!(service.freeze("nether", 1, 0).is_ok());
        let steve = service.list(Some("steve"));
        assert_eq!(steve.len(), 2);
        assert_eq!(steve[0].world, "nether");
        let top = service.top();
        assert_eq!(
            top.players,
            vec![("Alex".to_owned(), 2), ("Steve".to_owned(), 1)]
        );
        assert_eq!(top.worlds, vec![("overworld".to_owned(), 3)]);
    }

    #[test]
    fn persist_and_reload_round_trips_entries_and_config() {
        let store = MemoryConfigStore::new();
        let service = ChunkLoadersService::new();
        assert!(
            service
                .add("Steve", "overworld", 4, 8, Some("farm"), 99)
                .is_ok()
        );
        assert!(service.persist(&store).is_ok());
        let restored = ChunkLoadersService::new();
        assert!(restored.load_from(&store).is_ok());
        assert_eq!(restored.entries(), service.entries());
        let report = restored.reload(&store);
        assert!(matches!(report, Ok(ReloadReport { loaders: 1, .. })));
    }

    #[test]
    fn remove_missing_returns_not_found_and_remove_existing_succeeds() {
        let service = ChunkLoadersService::new();
        assert!(matches!(
            service.remove("overworld", 0, 0),
            Err(LoaderError::NotFound { .. })
        ));
        assert!(service.add("Steve", "overworld", 0, 0, None, 1).is_ok());
        assert!(service.remove("overworld", 0, 0).is_ok());
        assert!(service.entries().is_empty());
    }
}
