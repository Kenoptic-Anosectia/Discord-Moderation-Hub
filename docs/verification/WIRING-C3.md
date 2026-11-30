# WIRING-C3 — bump reminders, default off

`features.rs` plans bump through BU2's parser and builds its hook only after preflight. The
hook routes home-guild, configured-channel messages from the configured listing bot through
BU1/BU2. It does not change the legacy message logger. The SQLite row owns the live cycle;
the queue job is a wake-up, not permission to post. The shared runner registers only
`bump_reminder` for live bump, using BU2's `AtMostOnce` declaration.

- Preflight requires view, send, and the existing OP1 read-history check, plus a role below the
  bot's top role and either a mentionable role or effective mention-everyone permission. Unknown
  channel or role facts refuse startup. The reminder permits only the configured role mention.
- One async mutex serializes observe, reset, rearm, and worker dispatch for the configured guild.
  BU2 commits the row before queue writes and marks the attempt before a Discord send. Startup
  reconciles the queue, then rearms bump, then starts claims. A terminal dedupe hit advances the
  stored wake generation; a pending or running hit is left alone.
- A refused queue write alerts by stable code using W3a flood control and retries rearm against
  the current row. Backoff starts at one second and caps the delay at five minutes. The retry
  task is for SQLite scheduling, not Discord sends. A failed or uncertain send is not retried.
- The pre-Ready command list follows the plan. If startup later refuses bump, `/bump status` and
  `/bump reset` answer `bump_unavailable`. Both are ephemeral and home-guild-only. Reset requires
  the configured staff role; missing staff role denies reset. BU2 reply text is unchanged. The
  last confirmation message ID in status is the one permitted ID in a command reply.
- Shadow runs BU2 against a disposable in-memory store. It does not open the shared core file,
  start a bump worker, persist cycles, schedule, send reminders, or alert. It does not show prior
  live state. This gives BU2's no-write contract priority over starting the live infrastructure.

Config (all commented in the public `.env.example`):
- `BUMP_MODE`: off by default; accepts `off`, `shadow`, `live`. A typo refuses and names the key.
- `BUMP_CHANNEL_ID`, `BUMP_ROLE_ID`, `BUMP_BOT_ID`: no defaults, required when on.
- `BUMP_INTERVAL_SECS`: 7200 by default; accepts 600–86400 seconds.
- `BUMP_SUCCESS_MARKER`: defaults to `Bump done`; invalid marker refuses bump.
- `GUILD_ID`: required and nonzero. Invalid settings give stable codes, never raw values.
  `STAFF_ROLE_ID` enables staff resets; `STAFF_ALERT_CHANNEL_ID` selects the alert destination.

RED `dfc3124`: `cargo test --locked --offline features::w3c_tests` exited 101 (3 failed, 1 passed).
The three failures were missing home-guild refusal, key-only refusal, and the bump preflight
request. Offline tests exercise real feature routing, SQLite queue and registry, interrupted
claims, rearm ordering, attempts after send failure, restart, retry with a fake clock, shadow,
preflight, ephemeral replies, mention payload, and the plan-vs-running command gate.

Limits: no Discord calls, bot startup, command registration, live permission verification, or
production migration. A crash after the mark may lose the reminder. The bump module retains
its existing `allow(dead_code)` for standalone BU1/BU2 helpers, including the policy cooldown
helpers, fixed test clock, direct job claiming, and shadow summaries. No new lint allowance.
