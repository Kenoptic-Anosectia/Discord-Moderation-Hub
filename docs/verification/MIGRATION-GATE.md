# Migration gate: inventory only

The owner approved the design for **all stores**. This card adds metadata and a source drift
check only; startup, store opens and `storage::migrate` are unchanged. No gate, approval setting,
read-only probe or migration runner is active.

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
The inventory is compiled only for tests until the probe needs it. Update both the inventory and
this table when adding a key or step.

## Planned approval grammar (roadmap section 4)

The roadmap illustrates a non-secret list of exact `feature@target` tokens (`voice_rooms@1`),
with an additional explicit destructive acknowledgement (`tickets@2!destructive` style).
These are design examples, not usable settings. The parser card must define unambiguous syntax
for the exact `(family, feature, from, to)` observed by the probe and a separate destructive
acknowledgement. A target-only token cannot by itself encode that scope. No wildcard approvals,
implicit initial creation, or inference of a destructive approval from an ordinary one. An
approval applies to one pending transition on startup and is inert once the store is current.

## Follow-up cards

1. **Probe:** before writable open, report absent/current/pending/refused without creating any
   file or taking a write lock. Read the appropriate version marker or verify the unversioned
   layout. Refuse unknown, newer, corrupt or ambiguous schemas. Use only disposable fixtures.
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
