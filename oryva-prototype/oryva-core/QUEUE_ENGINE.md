# Queue Engine API

The shared API is `oryva_core::playback_queue::PlaybackQueue`. The UI, audio,
network, catalog normalization and storage adapters remain outside it.
`oryva_core::queue_policy` exposes the five lower-level decisions shared with
the production WASM module.

| API | Contract |
|---|---|
| `play_track`, `play_shuffled`, `play_next`, `select` | Set a queue and/or a playing occurrence. `PlayOptions` distinguishes an omitted source from an explicit `null`. Supply normalized track titles; `play_track` applies the selected cover fallback. Shuffle takes an injected draw in `0..upper_bound`. |
| `add_to_queue`, `reorder`, `remove` | Insert a manual entry, move one position or remove one position. Positions are zero based; IDs may repeat. `remove` is a Rust extension: play the successor after removing the current occurrence, or stop at the tail. It never wraps or refills. |
| `set_shuffle`, `set_repeat`, `cycle_repeat` | Preserve master order for restoration; explicit repeat can be set directly, while cycling in radio skips `All`. |
| `skip_next`, `skip_previous`, `acknowledge_advance` | Update the queue and/or emit a `PlaybackAction`. `Restart` seeks to zero without selecting a track. The caller handles native playback acknowledgements and playback effects. |
| `start_radio`, `finish_radio`, `refill_due`, `refill_request`, `finish_refill`, `prune_recommendations`, `upcoming` | Passed-in results and policy determine recommendations. The caller schedules/deduplicates network work and owns the wave ID. For `RefillRadio`, keep the current track while waiting, then retry next with refill disabled if exhausted. `LOOKAHEAD_LIMIT` is 15. |
| `clear`, `reset` | `clear` keeps the current track and removes its queue source; `reset` clears selection too. Both retain repeat and shuffle preferences. |
| `entries`, `current`, `cursor`, `snapshot`, `restore` | The cursor is signed (`-1` means no selected position). The current track is stored separately, as in Zustand. `snapshot` borrows metadata and serializes the existing camelCase queue fields; `restore` reads those fields without recreating unpersisted shuffle backups. |

`PlaybackAction::Play` uses `current()`; `Stop` clears transport when applied,
but does not by itself clear the list. No command reads the clock, decodes a
cover or drives an audio device.

Compatibility covers commands on normalized client records and the tested
TypeScript scenarios. Platform-specific effects and raw provider normalization
have separate contracts. A malformed persisted cursor is retained for reading;
position-based mutations use checked lookup where applicable.
