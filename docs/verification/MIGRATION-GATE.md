# Migration gate: inventory and read-only probe

The owner approved the design for **all stores**. The inventory and its source drift check are
landed, and `storage::probe` now reports a store's state without writing. Nothing calls the
probe: startup, store opens and `storage::migrate` are unchanged, and no gate, approval setting
or migration runner is active.

## Inventory

Family identifies the store, not a database path. Core versions come from contiguous migration
arrays. The ticket file uses `ticket_schema`; the reaction-role file is unversioned, not v0.
The destructive flag marks a key with a destructive step, not every transition for that key.

| Family | Feature key | Latest | Destructive step | Source (`src/`) |
| --- | --- | ---: | --- | --- |
| Core | `activity` | 1 | No | `activity/repository.rs` |
| Core | `bump` | 2 | No | `bump/repository.rs` |
| Core | `embeds` | 1 | No | `embeds/posts.rs` |
| Core | `jobs` | 1 | No | `jobs/queue.rs` |
| Core | `levels` | 1 | No | `levels/repository.rs` |
| Core | `levels_retention` | 1 | No | `levels/retention.rs` |
| Core | `log_outbox` | 1 | No | `log_outbox/store.rs` |
| Core | `moderation` | 1 | No | `moderation/repository.rs` |
| Core | `role_memory` | 1 | No | `role_memory/repository.rs` |
| Core | `role_menus` | 2 | No | `role_menus/repository.rs` |
| Core | `safeword` | 1 | No | `safeword/repository.rs` |
| Core | `starboard` | 1 | No | `starboard/repository.rs` |
| Core | `ticket_retention` | 1 | No | `ticket_retention/repository.rs` |
| Core | `voice_rooms` | 2 | No | `voice_rooms/repository.rs` |
| Ticket | `ticket_schema` | 2 | Yes, v1 to v2 | `tickets/repository_close.rs` |
| Reaction role | `reaction_roles` | Unversioned | No | `main.rs`, `role_menus/reactions.rs` |

`ticket_retention` uses the core migration API on a caller-owned connection and is unwired;
its inventory row is not a placement decision for a live store. Ticket v1 to v2 rebuilds
`tickets`; a fresh v2 schema is not that destructive rebuild.

Find ordinary core callers with `rg -n -U '\bstorage\s*::\s*migrate\s*\(' src`. The test scans
Rust source tokens so comments and strings cannot hide or imitate calls or arrays. Keep calls
qualified: the guard rejects direct function imports and storage aliases. In `storage.rs`, use
`crate::storage::migrate` rather than bare, `self::`, or `super::` references outside the existing
synthetic unit tests. Use literal keys or local key constants and explicit migration arrays.
The guard does not resolve arbitrary Rust or expand macros.
The inventory is now compiled into the binary because the probe reads it. Update both the
inventory and this table when adding a key or step.

## Read-only probe

`storage::probe(family, path)` returns one `ProbeReport` per inventory row of that family:
`family`, `feature`, `status`, `from`, `to` and `destructive`. It has no startup caller and is for
disposable copies; the report holds no path, SQL or stored value.

| Status | Meaning |
| --- | --- |
| `Absent` | The file does not exist. Nothing is created. |
| `Current` | Stored version equals the latest, or the unversioned layout matches exactly. |
| `Pending` | Steps or first-time creation are needed before the feature may run. |
| `Refused(code)` | Identity or state is uncertain; no version is invented. |

`from` is the stored version. `Some(0)` means a core feature with no row in a usable file; `None`
means nothing is recorded (absent file, fresh ticket file, unversioned layout, unusable value).
`to` is the latest known version, `None` for the unversioned reaction-role layout. `destructive`
is true only for a pending transition that rebuilds existing data (ticket v1 to v2), never for
first creation, a current store or a refusal.

| Refusal code | Cause |
| --- | --- |
| `unreadable` | Path is a directory or cannot be read. |
| `corrupt_store` | Not a SQLite file, truncated header or SQLite reports damage. |
| `unversioned_schema` | Tables exist but no marker (`schema_versions` or `ticket_schema`) names them. |
| `unknown_layout` | Marker or table shape differs from the code (columns, types, key, extra ticket column). |
| `corrupt_stored_version` | Version is not a whole number in range, or is duplicated. |
| `stored_version_newer` | Stored version is above the latest the code knows. |
| `ambiguous_wal` | Leftover log or journal that cannot be read without recovery (which writes). |
| `busy` | A competing writer's lock blocked the read. |
| `changed_during_probe` | An unlocked read saw the file or a sidecar change. |

A whole-file refusal is repeated on every row of the family. Core rows are judged one by one: a
corrupt or newer value refuses only its feature. Rows in `schema_versions` for features outside the
inventory are ignored. A ticket v1 table must have exactly the eight columns the rebuild copies,
and v2 exactly its eleven; otherwise the layout is unknown, because an extra column would be lost.

How it stays read-only:

- A missing file reports `Absent`; the file is opened without the create flag and with read-only
  access, so nothing is created.
- The probe never runs DDL, never takes a write lock and never creates `schema_versions`. Reads
  run in one read transaction; a competing `BEGIN IMMEDIATE` writer does not block it and its
  uncommitted work is not seen.
- A WAL file with no log data and no `-shm` is read as an immutable view (SQLite's own read-only
  handle would create `-wal` and `-shm`). The file and sidecar sizes and times are compared after
  the read, and any change refuses with `changed_during_probe`.
- A non-empty `-wal` with no `-shm`, a journal beside a WAL header, or a log beside a rollback or
  empty file refuses with `ambiguous_wal`. Otherwise SQLite's own reader decides, and an error from
  it refuses.

Honest limits: the probe cannot tell that a core feature's tables exist without a version row, and
it does not run an integrity check. When a `-shm` exists, whether live or left by a crash, SQLite's
own reader runs and may update that index; no test covers a crash leftover pair. Tests prove byte,
mtime and directory equality only on quiescent synthetic fixtures. A real store must be probed as a
restored copy, never in place.

## Planned approval grammar (roadmap section 4)

The roadmap illustrates a non-secret list of exact `feature@target` tokens (`voice_rooms@1`),
with an additional explicit destructive acknowledgement (`tickets@2!destructive` style).
These are design examples, not usable settings. The parser card must define unambiguous syntax
for the exact `(family, feature, from, to)` observed by the probe and a separate destructive
acknowledgement. A target-only token cannot by itself encode that scope. No wildcard approvals,
implicit initial creation, or inference of a destructive approval from an ordinary one. An
approval applies to one pending transition on startup and is inert once the store is current.

## Follow-up cards

1. **Probe (landed, unwired):** see above. A later startup card calls it before writable open.
2. **Parser:** define and test exact scope, transition, destructive acknowledgement and backup
   attestation; absent, malformed or mismatched approval authorizes nothing. Log no raw tokens,
   paths, values or row data. Register a config key only on the later config card.
3. **Startup:** gate every required step, including queue initialization, before writes. Recheck
   the expected version under the migration lock before DDL. Current stores do not run the
   no-op migration transaction. Pending unapproved stores keep the affected feature off with
   `migration_not_approved`; pending or unknown ticket schema disables only tickets. Move lazy
   migration behind the gate. Cover already-wired jobs, embeds, bump, log_outbox and safeword,
   plus both legacy file families; the first wiring slice does not establish blanket coverage.
4. **Backup and rollback:** require a verified backup before execution and rehearse destructive
   steps on a restored copy. The owner owns any real-file work; automatic backups need separate
   design and approval. For procedure see [Offline backup tool](OFFLINE-BACKUP-TOOL.md).
   Rollback is restoring the verified backup and the prior pinned binary, not a down-migration.
