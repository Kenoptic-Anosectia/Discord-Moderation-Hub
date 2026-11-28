# Audit-log outbox runtime (AL1b)

The I/O around the AL1a policy: a SQLite table of pending audit-log messages, a runtime that
sends them and retries the failures, and a thin serenity adapter. Nothing here is wired: no
command, no feature, no call from `main.rs`.

## The store (`src/log_outbox/store.rs`) and the runtime (`src/log_outbox/runtime.rs`)

Table `log_outbox` in the shared core database, created by the versioned migration of feature
`log_outbox` (version 1): `id`, `guild`, `channel`, `payload`, `created_at`, `attempts`, `next_at`
and `state`. The only state is `pending`: a sent or terminal row is DELETED at once, so there is
no history. Every query is guild-scoped: a row of one guild cannot be read, changed or deleted
through another guild's id. `insert` re-checks `may_enqueue`, `log_channel_usable` and
`over_row_cap` and truncates the payload with `truncate_text` (marker ` [truncated]`); a payload
with a control character, a line separator or an invisible format character is refused as a class
(`hostile_payload`). A row that cannot be read back exactly is `corrupt_row`, never a panic.
`claim` is the compare-and-swap that marks the row BEFORE the send: it moves the row's due time to
the end of the lease, and only when the row is due.

The runtime's traits are `LogSender` (one payload, one channel, `Result<(), SendFailure>`),
`StaffAlerter` (a stable code only), `Clock` (unix seconds) and `JobScheduler` (arm a wake-up for
a row at a time). The job kind is `log_send`; it is NOT `AtMostOnce`, so a restart may run it
again. The retry is driven by the row's own `next_at`, not by the queue's attempt counter.
`enqueue` stores the row and arms a wake-up; nothing is stored for a DM, a ticket channel, an
excluded channel, an unset channel id or another guild. `handle_wakeup` re-reads the row: a row
that is gone, of another guild or not due yet is a no-op, and the row is claimed before the send, so
a stale, duplicate or abandoned wake-up never sends twice. On success the row is deleted at once;
on a retryable failure its `next_at` moves and a new wake-up is armed; on a terminal failure the
row is deleted and staff are told once with the code only. An expired row is deleted with the alert
`log_expired`. `reconcile` purges the expired rows and re-arms a wake-up for every row still owed;
a repeated reconcile re-arms the same rows for the same times, so it creates no extra work.
**Delivery is at-least-once:** the send happens BEFORE the delete, so a crash between the two loses
nothing (the row is still there and the next reconcile sends it again) but can log one line twice. A
record is never lost.

## The serenity adapter (`src/log_outbox/discord.rs`)

`failure_for_status` turns an HTTP status into the policy's failure: 429 is rate limited, 403 is
forbidden, 404 is not found, anything else is transient. A 429 without a retry-after falls back to
the policy's backoff: serenity's typed error carries no `retry-after` header, and serenity's own
rate limiter already waited for the 429. The stored payload is a JSON object with `embed` (title,
description, url, color, footer, author, fields) and an optional `content` note; a field of the
wrong type is refused as a class. The allowed mentions are ALWAYS empty, so no user, role or
`everyone` can be pinged. Attachments are never stored or sent: a payload with a `files` key keeps
its embed and loses the files (`log_attachments_dropped`).

No id, name or message text leaves this module: the errors are stable codes, the alerts carry the
code only, and the `Debug` output of a row and of a payload redacts the payload text. A sentinel
test checks that a message text never appears in an error, an alert or a `Debug` output. The config
keys are parsed by AL1a (`src/log_outbox/config.rs`); this card does not read them and does not add
any. `LOG_OUTBOX_MODE` defaults to Off; `LOG_OUTBOX_MAX_ROWS` defaults to 500 (accepted 10-10,000);
`LOG_OUTBOX_MAX_AGE_DAYS` defaults to 7 (accepted 1-30). A refused number keeps the feature off.

## Verification and limits

RED commit `eab6ee9`: the three modules carried their behaviour tests with the implementation bodies
unwritten. The run gave 84 passed / 81 failed: every failure was an unimplemented behaviour (the
store, delivery and payload rules), not a broken harness.

The module's 83 new tests cover the schema and its migration, the row rules (guild scope, the row
cap, the payload class, truncation, the expiry, the corrupt-row codes), the delivery rules (delete
on success, one alert per chain, the retry-after wait, the backoff cap, the crash between the send
and the delete), the reconcile (pending kept, expired dropped, a repeated reconcile is a no-op),
the privacy sentinel and the payload parser. A seeded sweep over eight seeds ends with every row
deleted, terminal with an alert, or pending with a wake-up armed. Five mutations of the real code
each made a behaviour test fail: removing the delete on success, the terminal one-alert rule, the
row cap, the guild filter or the expiry check. Known limits: the row cap counts the rows of ONE
guild, not the whole table; the lease is 600 seconds, so a worker that dies mid-send holds its row
that long; one alert is raised per chain, so two chains with the same code alert twice; verified
offline only: no live Discord, no bot start, no wiring and no `main.rs` hook.
