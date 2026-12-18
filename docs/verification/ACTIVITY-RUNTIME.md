# ACTIVITY-RUNTIME (AC2)

Activity stores UTC-day message counts and voice seconds, not message content. The repository
migrates only its own tables in shared `core.sqlite`. IDs are decimal strings to preserve the
full `u64` range. The segment column admits only decimal digits, minus signs and delimiters;
its parser validates the format and the ledger validates the ordered, non-overlapping stretches.

Only the configured nonzero home guild is in scope. Webhooks, bots and disallowed channels
do not count. If a voice update lacks `member`, the Feature reports
`activity_voice_member_missing` and closes any tracked session at the update time, subject
to the usual privacy and accounting rules. It never opens a session or enters a new channel.
AC1 decides voice credit, including AFK, self-deafening, moves and UTC midnight splits.
Diagnostics have stable codes, not SQL or user data.

The runtime batches totals and writes open snapshots at a shared 30-second flush/heartbeat
cadence. One transaction applies the totals and replaces the guild's open rows, so a failed
flush can retry without double-applying totals. Clean shutdown closes sessions and flushes.
On restart, AC2 consumes the saved rows in a transaction with the recovered totals. It drops
invalid rows and closes valid ones no later than each row's `last_seen_at` or restart time.
One shared cadence keeps a closed session's totals and removal from the open set atomic.

With a healthy clock, on-time ticks and successful writes, a crash can lose up to 30 seconds
(one flush/heartbeat interval) of pending counts and segment detail for sessions that can be
checkpointed. Restart does not credit time after the persisted heartbeat. Scheduler stalls
or write failures can lengthen the loss window. A checkpoint omits and reports a session
over 1,024 segments rather than storing a partial history that could miscredit time. The
live ledger retains it, but if the process crashes while the session is omitted, restart
cannot recover that session. Shadow does not persist activity.

## Wiring contract and config

W5 supplies one runtime owner, the injected clock and the diagnostic sink. Call `tick` at
startup before dispatch and on a periodic timer even with no events; retry write errors with
backoff. Stop dispatch before calling `shutdown`; await success before closing the database.
The caller must resolve the current privacy scope for channel, parent and category, including
all log exclusions, flash and ticket channels, and deny unknown lookups. This applies at
startup reconciliation too. Live Discord privacy adapters, the timer and alert routing are
not wired here. Use one writer; independent runtimes are not supported.

- `ACTIVITY_MODE`: `off` by default; unknown mode, absent home or zero home leaves it off.
- `ACTIVITY_EXCLUDED_CHANNEL_IDS`: empty by default; a malformed entry refuses the list.
- `ACTIVITY_AFK_CHANNEL_ID`: unset by default; a non-singleton or invalid ID refuses config.
- `ACTIVITY_COUNT_SELF_DEAFENED`: `false` by default; nonblank values must be `true` or `false`.

The parser accepts an injected lookup. Refusals name only the key; leave the feature off.
No environment read, command, registration, production migration or call from `main.rs`.
Owner decision D13 (including privacy sign-off) is required before activation.

## Limits (unchanged in round 2)

- AC1 forfeits sessions requiring more than 366 records (`MAX_SESSION_RECORDS`).
- The synchronous event-handler lock can block for the duration of a SQLite commit.
- Changing the home guild leaves old guild checkpoint rows in place; AC2 does not read them.
- `Store::commit` checks that the guild's `voice_sessions` rows inside its `IMMEDIATE` transaction match the runtime's last observed `expected: &[SessionRow]` set across all five persisted columns (`user`, `channel`, `started_at`, `last_seen_at`, `segments`), including any malformed rows, returning `RepoError::Stale` (`activity_stale`) without writing on mismatch. On `Stale`, the runtime stops (`stopped = true`), drops its unflushed `pending` batch (preferring one lost delta over double counting), and does not retry. Because equal session sets (for example both empty) cannot be told apart, this fences a restart overlap rather than two concurrently live processes; the full fence is a single-writer rule for wiring (or a lease/generation schema migration under Q1).

## Offline evidence

RED `d31a94a`: `timeout 300 cargo test --locked --offline activity::` returned 101:
9 failed, 88 passed. Failures: config; snapshot round trip and validation; schema; exclusions
and shutdown; heartbeat/deafening/midnight; transaction retry; corrupt-row recovery; seeded
SQLite checkpoint/restart model. The missing-home/no-store test passed against the scaffold.
In round 3, all 1,569 unit tests and 52 integration tests passed offline.
Targeted tests failed when UTC midnight splitting, snapshot overlap rejection,
the persisted heartbeat cap, or the message privacy gate was deliberately broken. Each
mutation was reverted.

Round 2 RED `135756a`: 109 passed and 2 failed (bot and missing-member voice both opened rows).
Round 3 RED `5828915`: `timeout 900 cargo test --locked --offline activity::runtime::feature_tests`
returned 101: 5 passed and 3 failed (memberless leaves credited 3,600 s instead of 10 s).
Fixed in `5df6396`.
