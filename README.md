# sunrise-chunkloaders

Clean-room offline and force-loaded chunk management for heavy modded
[Sunrise](https://playsunrise.net/docs/modding) servers such as GregTech and ATM packs.

The crate is written from scratch against Sunrise Plugin SDK 8.1.2. This clean-room
implementation contains zero upstream Java code and nothing is copied, translated, linked, or
vendored from an existing Java plugin.

## Features

- Persistent `ChunkLoaderEntry` records (`world`, `chunk_x`, `chunk_z`, `owner`, `label`,
  `offline_allowed`, `frozen`, `created_at_ms`).
- Global and per-player caps; `0` means unrestricted (useful for Capycraft-style servers).
- Hands active loaders to `ChunkWorldHost::add_chunk_ticket` and releases them with
  `ChunkWorldHost::remove_chunk_ticket` on freeze, remove, and disable. Failed ticket
  acquisitions roll back `/cl add` and surface the host error.
- Re-syncs persisted loaders when a world loads (`WorldLoadEvent`).
- Enforces each entry's `offline_allowed` flag on `PlayerQuitEvent` / `PlayerJoinEvent`;
  entries with `offline_allowed: false` release their ticket while the owner is offline.
- State and config persist through `ConfigStore` (`plugins/sunrise-chunkloaders/loaders.json` and
  `config.json`), never through raw `std::fs`.
- Registers `Arc<ChunkLoadersService>` in the SDK `ServiceRegistry`.
- `#![forbid(unsafe_code)]` and PolyForm Shield 1.0.0.

## Commands

Aliases: `/chunkloader`, `/cl`, `/chunkloaders`.

| Command | Permission | Description |
| --- | --- | --- |
| `/cl add <world> <cx> <cz> [label]` | `sunrise.chunkloaders.use` | Add and force-load a chunk |
| `/cl remove <world> <cx> <cz>` | `sunrise.chunkloaders.admin` | Remove a loader and release its ticket |
| `/cl list [player]` | `sunrise.chunkloaders.use` | List loaders, optionally filtered by owner |
| `/cl freeze <world> <cx> <cz>` | `sunrise.chunkloaders.admin` | Release ticket without deleting the record |
| `/cl unfreeze <world> <cx> <cz>` | `sunrise.chunkloaders.admin` | Re-acquire ticket after cap re-check |
| `/cl top` | `sunrise.chunkloaders.use` | Top players and worlds by active force-loaded chunks |
| `/cl reload` | `sunrise.chunkloaders.admin` | Reload config and loader state from `ConfigStore` |

## Configuration

`plugins/sunrise-chunkloaders/config.json`:

```json
{
  "global_cap": 256,
  "default_player_cap": 16,
  "per_player_caps": {},
  "offline_allowed": true
}
```

Caps count active (non-frozen) loaders; `0` disables a cap. Defaults are safe non-zero values
(`256` global, `16` per player); set `0` for unrestricted servers such as Capycraft.
`per_player_caps` keys are matched case-insensitively and override `default_player_cap`.
`offline_allowed` is stored on new entries and controls whether the loader stays loaded while
its owner is offline.

## Build and verify

```bash
cargo fmt --check
cargo test --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
sunrise-plugin check .
sunrise-plugin sim . --scenario sim.toml
sunrise-plugin bench . --ticks 5 --events-per-tick 4
sunrise-plugin pack . /tmp/sunrise-chunkloaders.smod --release --locked
sunrise-plugin verify /tmp/sunrise-chunkloaders.smod
```
