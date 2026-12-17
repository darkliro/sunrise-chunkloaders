//! Configuration and persistence codecs for `sunrise-chunkloaders`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sunrise_plugin_sdk::config::ConfigStore;
use sunrise_plugin_sdk::error::{SdkError, SdkResult};

use crate::model::ChunkLoaderEntry;

pub const CONFIG_FILE: &str = "config.json";
pub const STATE_FILE: &str = "loaders.json";
pub const STATE_VERSION: u32 = 1;

/// Operator-tunable caps. A zero cap means unrestricted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChunkLoadersConfig {
    pub global_cap: usize,
    pub default_player_cap: usize,
    pub per_player_caps: BTreeMap<String, usize>,
    pub offline_allowed: bool,
}

impl Default for ChunkLoadersConfig {
    fn default() -> Self {
        Self {
            global_cap: 256,
            default_player_cap: 16,
            per_player_caps: BTreeMap::new(),
            offline_allowed: true,
        }
    }
}

impl ChunkLoadersConfig {
    #[must_use]
    pub fn player_cap(&self, owner: &str) -> usize {
        self.per_player_caps
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(owner))
            .map_or(self.default_player_cap, |(_, cap)| *cap)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoaderState {
    #[serde(default = "default_state_version")]
    pub version: u32,
    #[serde(default)]
    pub loaders: Vec<ChunkLoaderEntry>,
}

impl Default for LoaderState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            loaders: Vec::new(),
        }
    }
}

fn default_state_version() -> u32 {
    STATE_VERSION
}

fn decode_error(path: &str, error: impl std::fmt::Display) -> SdkError {
    SdkError::ConfigError(format!("failed to parse {path}: {error}"))
}

fn encode_error(path: &str, error: impl std::fmt::Display) -> SdkError {
    SdkError::ConfigError(format!("failed to encode {path}: {error}"))
}

pub fn load_config(store: &dyn ConfigStore) -> SdkResult<ChunkLoadersConfig> {
    let Some(raw) = store.load_raw(CONFIG_FILE)? else {
        return Ok(ChunkLoadersConfig::default());
    };
    if raw.trim().is_empty() {
        return Ok(ChunkLoadersConfig::default());
    }
    serde_json::from_str(&raw).map_err(|error| decode_error(CONFIG_FILE, error))
}

pub fn save_config(store: &dyn ConfigStore, config: &ChunkLoadersConfig) -> SdkResult<()> {
    let raw =
        serde_json::to_string_pretty(config).map_err(|error| encode_error(CONFIG_FILE, error))?;
    store.save_raw(CONFIG_FILE, &raw)
}

pub fn load_state(store: &dyn ConfigStore) -> SdkResult<LoaderState> {
    let Some(raw) = store.load_raw(STATE_FILE)? else {
        return Ok(LoaderState::default());
    };
    if raw.trim().is_empty() {
        return Ok(LoaderState::default());
    }
    let state: LoaderState =
        serde_json::from_str(&raw).map_err(|error| decode_error(STATE_FILE, error))?;
    if state.version != STATE_VERSION {
        return Err(SdkError::ConfigError(format!(
            "unsupported chunk loader state version {} (expected {STATE_VERSION})",
            state.version
        )));
    }
    Ok(state)
}

pub fn save_state(store: &dyn ConfigStore, state: &LoaderState) -> SdkResult<()> {
    let raw =
        serde_json::to_string_pretty(state).map_err(|error| encode_error(STATE_FILE, error))?;
    store.save_raw(STATE_FILE, &raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults_use_safe_non_zero_caps() {
        let config = ChunkLoadersConfig::default();
        assert_eq!(config.global_cap, 256);
        assert_eq!(config.default_player_cap, 16);
        assert!(config.offline_allowed);
        assert!(config.per_player_caps.is_empty());
    }

    #[test]
    fn per_player_cap_lookup_is_case_insensitive() {
        let mut config = ChunkLoadersConfig {
            default_player_cap: 3,
            ..ChunkLoadersConfig::default()
        };
        assert_eq!(config.player_cap("Steve"), 3);
        config.per_player_caps.insert("Steve".to_owned(), 7);
        assert_eq!(config.player_cap("STEVE"), 7);
    }

    #[test]
    fn config_and_state_round_trip_through_store() {
        let store = sunrise_plugin_sdk::config::MemoryConfigStore::new();
        let config = ChunkLoadersConfig {
            global_cap: 9,
            per_player_caps: BTreeMap::from([("Admin".to_owned(), 0)]),
            ..ChunkLoadersConfig::default()
        };
        assert!(save_config(&store, &config).is_ok());
        let Ok(loaded) = load_config(&store) else {
            panic!("config should load");
        };
        assert_eq!(loaded, config);
        let state = LoaderState {
            version: STATE_VERSION,
            loaders: vec![ChunkLoaderEntry {
                world: "overworld".to_owned(),
                chunk_x: 0,
                chunk_z: 0,
                owner: "Admin".to_owned(),
                label: "spawn".to_owned(),
                offline_allowed: true,
                frozen: false,
                created_at_ms: 1,
            }],
        };
        assert!(save_state(&store, &state).is_ok());
        let Ok(loaded_state) = load_state(&store) else {
            panic!("state should load");
        };
        assert_eq!(loaded_state, state);
    }

    #[test]
    fn unsupported_state_version_is_rejected() {
        let store = sunrise_plugin_sdk::config::MemoryConfigStore::new();
        assert!(
            store
                .save_raw(STATE_FILE, "{\"version\":99,\"loaders\":[]}")
                .is_ok()
        );
        assert!(load_state(&store).is_err());
    }
}
