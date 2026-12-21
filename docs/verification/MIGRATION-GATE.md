# Migration gate: inventory and read-only probe

The owner approved the design for **all stores**. The inventory and its source drift check are
landed, and `storage::probe` reports a store's state without writing. **Nothing calls the
probe**: startup, store opens and `storage::migrate` are unchanged. Startup does read
`MIGRATION_APPROVALS` and `MIGRATION_BACKUP_VERIFIED` and parses them into owned tokens that
`Settings` carries, but nothing reads that result, so no store open is gated. **The gate is not
active, and no startup gate exists at this base.**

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
| `unversioned_schema` | Tables exist without a `schema_versions` or `ticket_schema` marker. |
| `unknown_layout` | Marker or table shape differs (columns, types or key). |
| `corrupt_stored_version` | Version is not a whole number in range, or is duplicated. |
| `stored_version_newer` | Stored version is above the latest the code knows. |
| `ambiguous_wal` | A rollback journal beside a WAL-mode header, a layout the probe does not know. |
| `wal_present` | A `-wal` or `-shm` file exists beside the store, of any size or kind. The store is not opened. |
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
- If a `-wal` or `-shm` exists, the probe returns `wal_present` for every row **before** it reads
  anything: it does not open the database, not even to look at the header. A current store gets the
  same refusal as one that needs a migration, and so does a missing main file with a stray sidecar.
- A WAL-mode file with no sidecars is read as an immutable view (SQLite's own read-only handle
  would create `-wal` and `-shm`). Sizes and times are compared after the read, and any change
  refuses with `changed_during_probe`; a sidecar that appears mid-read is caught the same way.
- A journal beside a WAL header refuses with `ambiguous_wal`. Otherwise SQLite's own reader
  decides, and an error from it refuses.

Why sidecars are refused rather than read: any SQLite read of a live WAL database writes the
shared-memory file (`-shm`), even through a read-only handle (earlier synthetic trials also tried `readonly_shm`, with the same result), and a copied
leftover pair changes its modification time. The no-write promise and reading a live WAL
therefore cannot both hold. **Contract change (Directorate ruling, 2026-12-18):** an earlier
test expected `Current` while another connection held a WAL writer; that test was replaced
by one expecting `wal_present` with zero changed bytes, times or directory entries in all
three files. A rollback-journal store with a competing writer is still read and reports
`Current`. There is no separate WAL reader. Before a later executor can run, nothing may hold
the store open and the sidecars must be gone, which a clean close of the last connection does.

Slice P is **synthetic only**. Quiescent current jobs/voice fixtures in rollback and WAL
mode preserve file bytes, modification times and directory entries, and so do live and leftover
WAL/SHM pairs, which are refused without being opened. The scoped orphan check refuses
`jobs`, `voice_rooms` or `voice_room_deputies` tables with no matching feature marker, even if a
companion has a version. It does not validate every feature's tables or run an integrity check.

`probe_with_identity` returns an opaque comparison token for a successfully read, existing file
without sidecars. The token compares file length, modification time and SHA-256 of the first 4096
bytes. This bounded read covers the SQLite header and detects header changes even if size and time
match. It is not a full-file digest, proof of file-object identity, or a substitute for rechecking
versions and layout under writer exclusion. An absent file, file-level refusal or any sidecar
produces no token.

What P proves, on synthetic files only: no case in the tests changes main-file or sidecar bytes,
modification times or the directory listing (one exception of method: while a transaction holds
its lock, Windows will not let a test read `-shm` bytes, so that step compares sizes and times,
and the same pair is byte-compared after the commit). The probe's connections report themselves
read-only, and a missing file is never created.

What P does not prove: it is not an exclusive lock, so a process could start a writer right after
the probe; the token only detects a change if it is compared again. It does not run an integrity
check, does not validate every feature's tables, and is not tested against a real database or on
another operating system. `storage/approvals.rs` has a test list of refusal codes that does not yet
include `wal_present`; adding it is outside this slice. No startup integration, executor,
real-file run or operational safety claim is made.

## Approval grammar (implemented, unwired)

The parser, the decision function and the token suggestion are implemented. Only
`parse_approvals` and `backup_verified` have a caller outside the module
(`src/features.rs:268`, `src/features.rs:285`); `decide`, `PendingStep` and `suggest_token`
have none, and the module itself is marked "No startup caller yet" (`src/storage.rs:13`).

`MIGRATION_APPROVALS` is a comma-separated ASCII list of `FEATURE@FROM>TO[!destructive]` tokens.
Ignore ASCII whitespace around each token. A blank list is valid; empty comma entries are not.
Use at most 32 tokens and 1024 bytes, including separators and whitespace. Each feature can
appear only once: start with `a`–`z`, then up to 31 characters from `[a-z0-9_]`.
Versions are unsigned decimal `0`–`9999`, with no leading zeros and `TO` strictly above `FROM`.
Match the feature (which implies the family), observed version (`0` if absent), and inventory
latest exactly. Partial jumps and refused or unversioned reports cannot be approved.

An invalid list authorizes nothing (`migration_approvals_invalid`); no raw input is logged.
An exact transition is approved only with the correct suffix and backup attestation:

| Decision code | Cause |
| --- | --- |
| `migration_not_approved` | No exact transition token. |
| `migration_destructive_unmarked` | Inventory says destructive, but `!destructive` is absent. |
| `migration_destructive_mismatch` | `!destructive` is present on a non-destructive transition. |
| `migration_backup_missing` | Backup required (FROM ≥ 1 or destructive), but not attested. |

Once wired, an ordinary restart needs no approval or migration write; stale tokens are inert.
For first creation, paste the suggested FROM=0 token; non-destructive creation needs no backup.
For an update, verify a backup, set `MIGRATION_BACKUP_VERIFIED` to `true`, paste the suggested
token, and restart. Only the exact word `true` counts; a suggestion does not grant approval.

## Follow-up cards

1. **Probe (landed, unwired):** see above. A later startup card calls it before writable open.
2. **Startup:** gate every required step, including queue initialization, before writes. Recheck
   the expected version under the migration lock before DDL. Current stores do not run the
   no-op migration transaction. Pending unapproved stores keep the affected feature off with
   `migration_not_approved`; pending or unknown ticket schema disables only tickets. Move lazy
   migration behind the gate. Cover already-wired jobs, embeds, bump, log_outbox and safeword,
   plus both legacy file families; the first wiring slice does not establish blanket coverage.
3. **Backup and rollback:** require a verified backup before execution and rehearse destructive
   steps on a restored copy. The owner owns any real-file work; automatic backups need separate
   design and approval. For procedure see [Offline backup tool](OFFLINE-BACKUP-TOOL.md).
   Rollback is restoring the verified backup and the prior pinned binary, not a down-migration.
