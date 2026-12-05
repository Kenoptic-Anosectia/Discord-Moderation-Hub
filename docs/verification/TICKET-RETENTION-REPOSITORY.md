# Ticket retention facts repository (TR2)

Unwired and off by default. Nothing is stored at startup. `migrate` explicitly applies
v1 of `ticket_retention` via `storage::migrate` on a caller-owned SQLite connection.
No runtime wiring, migration at startup, archive mutation, or deletion is included.

## Stored only after explicit migration and writes

- `ticket_retention_facts`: `(guild, ticket)` key, category code, close Unix second,
  legal-hold flag and the Unix second the current hold was set (NULL when released).
- `ticket_retention_history`: `(guild, ticket)`, previous category code (NULL on record),
  new category code, and Unix second. Hold/release keep the same category in the entry.
  The latest entry's SQLite revision distinguishes changes even in the same second.
- IDs are canonical, nonzero decimal TEXT, including those above `i64::MAX`. No member IDs,
  names, messages, reasons, actor IDs or archive references are stored. The ticket and
  archive tables are neither consulted nor modified.

## Repository boundaries

- `record` inserts once with no hold; an identical close/category retry does not change
  anything. A conflicting retry never replaces facts. If same-key history survives but the
  facts row is missing, `record` returns `corrupt_row` without recreating unheld facts or
  changing history. Reclassification cannot demote a ban-linked ticket. Setting an existing
  hold or releasing an unheld ticket is a no-op.
- `reclassify` and `set_hold` compare the supplied observation with the current row in one
  immediate transaction. The change and history append commit together. Earlier write times
  than the latest change are refused; the same second is accepted. Observations are valid
  only on their originating database, not across copies/restores.
- `due` is read-only. Off or zero limit reads nothing. It inspects the oldest requested rows
  in one guild, ordered by close time then key length and key. Requests for 499/500 read up
  to 499/500 rows; 501 or more read up to 500. Corrupt rows count against that limit and are
  returned by raw ticket key (with TEXT/BLOB distinction). The result is a bounded slice,
  not a complete sweep; held, corrupt or not-due rows can crowd out later rows.
- Caller lookup supplies authoritative `MemberHistory` by `(guild, ticket)`; `None` means
  unknown, not that the member is unbanned. Missing facts and future writes fail closed;
  a valid hold still wins. Due candidates sort by expiry then numeric ticket ID; shadow
  carries the same candidates marked as shadow. Summaries are counted, not acted on.
- TR1 alone decides the clocks. A hold wins over an active ban; an active ban is never due
  and tiers only one second past its tier deadline. Without an active ban, future clock
  inputs and missing/contradictory history block; the expiry second is kept (or tiered),
  one second later is due. Other kept tickets tier at the tier deadline. Clocks saturate;
  a day is 86,400 seconds and a year is 365 days. See `TICKET-RETENTION-POLICY.md` for formulas.

## Settings and follow-up

- `TICKET_RET_MODE`: off (default), shadow, live; unknown reads as off in this repository.
- `TICKET_RET_AGE_DAYS`: 1..=365 (30); `TICKET_RET_GENERAL_DAYS`: 30..=3650 (365).
- `TICKET_RET_MODERATION_YEARS`: 1..=10 (3); `TICKET_RET_MODERATION_CAP_YEARS`: 1..=15
  (5), at least the moderation clock; `TICKET_RET_BAN_TAIL_YEARS`: 1..=15 (5).
- `TICKET_RET_SENSITIVE_DAYS`: 7..=730 (90); `TICKET_RET_TIER_DAYS`: 30..=3650 (730),
  or 0 to disable tiering. Unset/blank clocks use defaults; bad clocks name the key only.
- Wiring must register the keys in `KNOWN_KEYS`, gate migration, authorize writes, and
  provide authoritative member facts and the effective category (including escalations).
  A later job needs pagination and corrupt-row recovery, a live-mode check, and a fresh
  validation of facts, member history and archive identity coordinated with deletion.
  A candidate is not authorization. TR2 has no purge API or delete batch to enforce.
