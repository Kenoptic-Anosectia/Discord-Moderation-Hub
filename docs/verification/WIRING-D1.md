# WIRING-D1 — default-off audit-log outbox

`features::plan_features` reads AL1a config; startup checks the destination before building the
handle. Live registers only AL1b's `log_send` (RunAgain). The existing starter reconciles job
kinds, then calls the outbox's startup reconcile (purge expired and re-arm pending), then
starts claims. The row owns the retry time; a terminal job key does not block its successor.
Live uses the shared core database file. Shadow does not create an outbox table, invoke the
retry sender, or start an outbox worker.

`app_wiring` installs the handle in `Data` only if the built feature started; there is no
process-global handle to reinstall. A Tokio task-local carries the handle and the event guild
through the existing metadata calls.
Message helpers pass an explicit origin, including across the existing cached-delete spawn.
The original send and its result are unchanged. Only failure can start a fallback task.
An accepted live failure writes one outbox row and one wake-up job; the caller doesn't wait
for the lookups or writes. No retry loop runs in the hook. Shadow performs the privacy and
payload decision; W3a flood control plus a one-hour gate emits `log_outbox_would_enqueue`
when staff alerts are configured. It does not simulate the live row-cap check.

| Group | Audit sends | Why |
|---|---|---|
| Strict origin (5) | Cached/uncached delete, bulk delete, edit with/without files | Message scope |
| Best effort (8) | Channel 3, invite 2, AutoMod rule 3 | Can expose private channels |
| Destination (13) | Voice 2, roles 3, members/removals 5, bans 2, emoji 1 | No message bodies |

All three groups are downstream of the legacy DM/ticket guards; the message group also
passes the legacy exclusion gate. The outbox independently checks the originating guild and
destination for eligible groups. Strict origin resolves the channel and parent in the home
guild and checks the configured exclusion scope and durable ticket IDs, including a thread's
parent. Missing/contradictory facts or a read error refuse persistence, even with tickets off.
The channel topic and invite/AutoMod exemptions are reasons to keep those sites best effort.
A leftover ticket channel can still be LOGGED by the legacy sender with tickets off; this
card does not change it. The legacy sender also retains its existing cross-guild behavior.

Config read here and staged in the public `.env.example`: `LOG_OUTBOX_MODE` (off by default;
off/shadow/live), `LOG_OUTBOX_MAX_ROWS` (500, 10–10,000 per guild) and
`LOG_OUTBOX_MAX_AGE_DAYS` (7, 1–30). Invalid requested settings name the key only. Enabled
modes need nonzero `GUILD_ID`, `LOG_CHANNEL_ID` with view/send, and a readable `TICKET_DB_PATH`
even if the ticket feature is off. No ticket DB is created/migrated by the outbox. A linked
log channel disables it with `log_channel_is_ticket`; an unknown lookup gives
`permissions_unknown`. Live also needs an available core DB and job runner.

RED `4068e16`: the four Debug sentinel tests exposed guild/channel IDs (exit 101).
RED `8984e3d`: missing-home and key-only diagnostics tests failed (exit 101).
RED `21a8886`: the fallback emitted no codes for one oversize payload and two capped writes.
`runtime.rs`/`store.rs` changed only for the four Debug redactions. `log_outbox/mod.rs` keeps
its existing dead-code allowance for standalone AL1 APIs (e.g. `FixedClock`, `Store::due`
and `Store::connection`). No new lint allowance. Tests use a fake first send and clock,
SQLite linkage, and the registered queue. They drive the production send helpers, event scope
and install decision. The `main()` handoff into `app_wiring` is inspected, not run. Tests do
not execute individual gateway arms, HTTP, the `Context` deferral adapter, or `defer_failure`.
Channel fact tests cover foreign guilds; the real queue test refuses a stale destination on restart.
Round 2 killed R2/R5/R6/M1/M3/M4/R7/R9 in isolated production mutations.
Round 3 RED `f0da440`: non-emoji scope covers ban, member, role and voice events. M4b (no
guild) changed the foreign refusal code; M4c (wrong guild) stored a foreign event (both exit 101).

AL1b retry sends omit files, retain supported embed fields and suppress mentions. Oversize
serialized JSON (over 16 KiB) is refused with `log_payload_invalid` rather than cut into
invalid JSON. A failed send at the per-guild cap stores no row (`row_cap_reached`). Each
fallback refusal reports a stable code to stderr (best effort), with no IDs or message text.
There is no staff alert or flood guard for these refusal lines. Delivery is at-least-once
once persisted. A crash before the fallback writes can lose the event; a crash after send
but before delete can duplicate it. A row whose wake-up write fails is recovered at the
next successful startup reconcile. A mid-send crash can delay delivery by the AL1b lease.
Preflight is a startup snapshot; channel/permission changes after startup are not re-checked
by the worker. Legacy logging, command registration and tickets are unchanged. Offline
verification only: no Discord calls, bot start, real database migration, enablement or push.
