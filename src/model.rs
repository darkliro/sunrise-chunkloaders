//! Chunk loader record model.

use serde::{Deserialize, Serialize};

/// One persisted force-loaded chunk owned by a player or the console.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkLoaderEntry {
    pub world: String,
    pub chunk_x: i32,
    pub chunk_z: i32,
    pub owner: String,
    pub label: String,
    pub offline_allowed: bool,
    pub frozen: bool,
    pub created_at_ms: u64,
}

impl ChunkLoaderEntry {
    /// Active loaders hold a host chunk ticket; frozen loaders keep their record only.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        !self.frozen
    }
}
