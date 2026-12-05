# DSR-INV: offline, counts-only inventory

Status: unwired; ships OFF. The adapter itself stores nothing and has no config keys.
Existing `DSR_MODE` and `DSR_EXPORT_MAX_ROWS_PER_STORE` are parsed by the DSR policy,
not read here. This card does not register anything in `KNOWN_KEYS`.

## What is counted

One entry per code below. Counts are physical rows, not messages, XP, or durations.
The schema source is the migration DDL at base `2b33e4695`, not a live database scan.

| Code | `main` table | Scope besides guild |
| --- | --- | --- |
| `activity_daily` | `activity_daily` | `user` (also the per-member stats source) |
| `voice_sessions` | `voice_sessions` | `user` (activity/stats session state) |
| `levels` | `xp_members` | `user` |
| `xp_retention` | `xp_left` | `user` |
| `role_memory` | `role_memory` | `user` |
| `moderation_cases` | `mod_cases` | `target`, not staff actor |
| `tickets` | `tickets` | `opener`, not close actor; all statuses |
| `ticket_archives` | — | `not_stored` (archive metadata/files are not member rows) |
| `safeword` | `safeword_state` | `user` |
| `starboard` | — | `not_stored` (`starboard_rows` is keyed by message) |
| `voice_rooms` | `voice_rooms` | `owner` |
| `voice_room_deputies` | `voice_room_deputies` | `user`; guild via the owning room |
| `verification` | — | `not_stored` (no matching member table) |
| `audit_log_queue` | — | `not_stored` (`log_outbox` has no member column) |

Other SQLite tables are `not_stored` for this inventory (no subject-row entry):
`reaction_roles`, `role_menus`, `role_menu_options`, `managed_posts`, `bump_state`,
`jobs`, `schema_versions`, `xp_left_sequence`, `ticket_schema`, `ticket_panels`,
`ticket_interactions`, `ticket_history`, `ticket_audit`, `ticket_dm`, and SQLite
bookkeeping. This does not assert their metadata, payloads or files contain no personal data.

## Boundaries

- Reads only the provided connection's `main`; no file open, attach, write, migration,
  runtime call, clock, or Discord types. Temp/attached names never substitute for `main`.
- Both IDs are exact bound decimal TEXT, including above `i64::MAX`. Only static
  `SELECT COUNT` statements run; they never return row contents or raw SQLite errors.
- `count` includes zero and exactly 100,000. At 100,001 or more, return `too_large`
  without the count. The matching-row limit is not a bound on nonmatching rows scanned.
- A missing counted table is `store_absent`; an invalid object (e.g. a namesake view)
  or failed read is `unreadable`. If the deputy table exists but its parent cannot be
  read, report `unreadable`; rows with no owning room cannot be attributed to a guild.
- `Debug` exposes the stable codes and counts only. Counts are still subject information:
  do not put this inventory into general-purpose logs or public replies.

## Later wiring

Authorize the request before reading. Supply a trusted schema and a read-only snapshot.
Ticket rows live in the ticket DB: run against each intended connection separately and
use only the entries assigned to that DB. Do not interpret absence on the wrong DB as zero.
Map physical sources to policy stores (activity and voice each split into two here;
XP retention accompanies levels) without treating unknown statuses as successful counts.
Fetch legal holds and evidence separately. Neither the adapter nor its status codes
authorize export/erasure. Later cards own mode gating, explicit failure handling, and any
execution. Do not silently default missing facts, archive contents, or actor metadata to zero.
