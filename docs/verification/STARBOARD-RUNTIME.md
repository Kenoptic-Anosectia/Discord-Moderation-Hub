# STARBOARD-RUNTIME — SB2 (unwired)

The runtime sits between the pure starboard policy, a SQLite repository, and injected ports
for sources, Discord, time and staff alerts. The Serenity board port sends the rendered embed
with empty allowed mentions. It updates the count in the existing embed, not the source copy.

- Off skips all handler I/O. Shadow evaluates policy, changes no rows, never calls the board
  port and raises at most one `starboard_would_post` per runtime per hour. Both active modes
  require a nonzero home guild and board channel. Nothing here routes gateway events.
- Live recounts distinct non-bot Unicode-star reactors. Channel/privacy facts must come from
  wiring; unknown or private facts cannot admit a copy. An unstar may change the number,
  never remove the copy. Source edits are not routed. Staff-removed rows suppress later stars.
- SQLite migration `starboard` v1 uses the shared core opener. Each guild has a 5,000-row
  cap. Only IDs, counts, state and timestamps are stored: no source text, author, attachments,
  or URLs. `count` is current; `shown_count` and `edit_at` preserve owed edits and the
  30-second throttle across restarts. `gap_at` persists the one-alert marker for an attempt.
- Confirmed source deletion removes the board copy, then the row. Unreadable sources are
  skipped, not treated as deleted. Cleanup uses the tracked source channel even if it has
  become excluded. The rotating sweep checks at most 25 rows total per invocation: Posted
  rows created in the last 7 days and Pending attempts at least 10 minutes old.
- `Runtime::lock_source` (`src/starboard/runtime.rs`) takes a process-wide per-`(guild, id)`
  mutex (`SourceLocks::acquire`) before reading reactions and drops it before board I/O.
- `Runtime::post` claims a Pending row before I/O. If `Repository::finish_post` loses its
  claim, `Runtime::discard_untracked_board` deletes the extra copy (errors propagate). If
  `Repository::finish_edit` loses its claim, `Repository::clear_shown_count`
  (`src/starboard/repository.rs`) clears `shown_count` on `posted` rows for a later sweep.
- Reconcile is best effort over the last 100 board posts. If the page cannot cover the
  attempt, `starboard_reconcile_gap` is alerted once for that attempt and it stays Pending
  unless a later lookup finds the copy. Wiring must verify current board history permissions.
  A post removed before its ID is recorded cannot be distinguished from a post never sent.
- A definitive post rejection deletes the Pending row and alerts `starboard_post_failed`.
  Ambiguous post errors leave the claim for reconciliation; the caller gets stable codes.
  For a surfaced 429 the runtime waits at most 60 seconds through the clock. Serenity consumes
  retry hints internally and does not expose them on its final 429, so the fallback is 60 s.

## Wiring keys (not read by SB2)

| Key | Default | Safe failure |
| --- | --- | --- |
| `STARBOARD_MODE` | `off` | Any value other than `off`, `shadow`, `live` maps to off. |
| `STARBOARD_CHANNEL_ID` | unset | Required and nonzero in active modes; malformed is an error. |
| `STARBOARD_THRESHOLD` | `3` | Malformed or outside `2..=50` is an error. |
| `STARBOARD_EXCLUDED_CHANNEL_IDS` | empty | At most 200 channel/category IDs; bad entry fails. |
| `GUILD_ID` | unset | Missing, zero, or malformed must keep the runtime inert. |
| `CORE_DB_PATH` | `core.sqlite` | An opener or migration failure must not enable Live. |
| `STAFF_ALERT_CHANNEL_ID` | unset | Invalid/unset must never route to an arbitrary channel. |

Wiring supplies staff alert delivery, privacy facts (including ticket/log exclusions), a source
port, and the current bot/channel identity. Malformed policy settings must not enable Live.

## Verification and limits

RED: `d519622e12a582fb1484c463d05f7f66591bbaaf`, exit 101. All 10 new behavior tests failed:
cap/CAS, corrupt row, lifecycle, persist-before-send, failures, recheck, adoption/deletion,
retry edge, seeded recovery and Shadow/guild isolation. All 61 SB1 policy tests passed.
Green tests also cover a two-connection race, 2,000 seeded sequences, interrupted edit recovery,
gap alerts across restart, and offline Serenity embed/page behavior. Nine isolated mutations
were caught by the lifecycle, persist-before-send, SQLite CAS, retry-edge and recovery tests.

Tests use SQLite with synthetic data, fake ports and injected time. The bounded sweep cannot
find old missed deletions outside its seven-day Posted window. A delete during an ambiguous
in-flight post may need a later event or sweep. `SourceLocks` is process-wide only: a second
process has its own map and can still write a stale count. This does not provide exactly-once
delivery if Discord history is incomplete.
No command, feature registration, event wiring, live Discord call, production migration, or
bot startup. Nothing calls this runtime from `main.rs`.
