# Lane SQLite storage

`lane-storage` implements `lane_core::storage::SnapshotStorage`. It links the
system SQLite library (tested on Linux); SQLite is not a dependency of Core or
the current UI. Supply the database path from a platform adapter and perform
blocking calls on a worker.

Schema 1 stores one player snapshot and one liked-song snapshot per owner.
The database has a Lane application identifier and versioned, transactional
schema initialization. Newer schemas and unrelated databases are rejected.
Writes use the version returned by `load`; a stale writer receives `Conflict`
and must decide whether to reload or discard its update.

The legacy import entry points accept explicit exports of
`liner_player_session_v2` (Zustand version 0 envelope) and values from
`likedSnapshots` (legacy array or `{tracks, revision?}`). They validate the
known fields and retain the original bytes. Importing the same bytes again
is idempotent; different existing data is not overwritten. Use
`decode_legacy_player` to read the imported player state.

This schema is for user snapshots. It does not duplicate the artwork,
downloads or audio caches. Full IndexedDB migration and a native writer
for edited player preferences are separate work.
