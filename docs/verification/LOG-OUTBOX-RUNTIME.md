# Audit-log outbox runtime (AL1b)
The I/O around the AL1a policy: a SQLite table of pending audit-log messages, a runtime that sends
them and retries the failures, and a thin serenity adapter. Nothing here is wired: no command, no
feature, no call from `main.rs`.

## The store (`src/log_outbox/store.rs`) and the runtime (`src/log_outbox/runtime.rs`)
Table `log_outbox` in the shared core database, created by the versioned migration of feature
`log_outbox` (version 1): `id`, `guild`, `channel`, `payload`, `created_at`, `attempts`, `next_at`
and `state`. The only state is `pending`: a sent or terminal row is DELETED at once, so there is no
history. Every query is guild-scoped: a row of one guild cannot be read, changed or deleted through
another guild's id. `insert` re-checks `may_enqueue`, `log_channel_usable` and `over_row_cap` and
truncates the payload with `truncate_text` (marker ` [truncated]`); a payload with a control
character, a line separator or an invisible format character is refused as a class
(`hostile_payload`). A row that cannot be read back exactly is `corrupt_row`, never a panic. Scans
skip and count such rows without deleting them. `claim` is the compare-and-swap before the send:
it moves a due row's `next_at` to a lease end strictly after `now` and returns the attempt count and
lease end. Send acknowledgements require that both still match. The runtime's traits are `LogSender`
(one payload, one channel, `Result<(), SendFailure>`), `StaffAlerter` (a stable code, with a count
for a corrupt-row scan), `Clock` (unix seconds) and
`JobScheduler` (arm a wake-up for a row at a time). The job kind is `log_send`; it is NOT
`AtMostOnce`, so a restart may run it again. The retry is driven by the row's own `next_at`, not by
the queue's attempt counter. `JOB_KINDS` publishes that kind with its restart policy (`RunAgain`),
the way `flash::JOB_KINDS` and `voice_rooms::JOB_KINDS` do: a kind missing from the queue's table is
abandoned after a restart as `restart_unregistered_kind`, which would strand a pending row with no
live job. `enqueue` stores the row and arms a wake-up; nothing is stored for a DM, a ticket channel,
an excluded channel, an unset channel id or another guild. `handle_wakeup` re-reads the row: a row
that is gone, of another guild or not due yet is a no-op. A wake cannot send the row while another
worker holds an unexpired lease. The current holder deletes on success, updates `next_at` and arms a
wake on retryable failure, or deletes and alerts staff on terminal failure. An expired row is deleted
with the alert `log_expired`. A stale acknowledgement after takeover cannot delete, retry or alert.
`reconcile` purges healthy expired rows and re-arms the healthy rows still owed; a repeated reconcile
re-arms the same rows for the same times, so it creates no extra work. Each reconcile that finds
corrupt rows reports only `corrupt_row` and the total count, in one staff alert (or a local diagnostic
if there is no staff channel). The fence does **not** guarantee exactly-once delivery: a crash after
sending but before acknowledgement, or a send that outlives its lease, can still produce duplicates.

## The serenity adapter (`src/log_outbox/discord.rs`)
`failure_for_status` turns an HTTP status into the policy's failure: 429 is rate limited, 403 is
forbidden, 404 is not found, anything else is transient. A 429 without a retry-after falls back to
the policy's backoff: serenity's typed error carries no `retry-after` header, and serenity's own
rate limiter already waited for the 429. The stored payload is a JSON object with `embed` (title,
description, url, color, footer, author, fields) and an optional `content` note; a field of the
wrong type is refused as a class. The allowed mentions are ALWAYS empty, so no user, role or
`everyone` can be pinged. Attachments are never stored or sent: a payload with a `files` key keeps
its embed and loses the files (`log_attachments_dropped`). No id, name or message text leaves this
module: the errors are stable codes, the alerts carry the code only, and the `Debug` output of a row
and of a payload redacts the payload text. The config keys are parsed by AL1a
(`src/log_outbox/config.rs`); this card does not read them: `LOG_OUTBOX_MODE` defaults to Off,
`LOG_OUTBOX_MAX_ROWS` to 500 (10-10,000), `LOG_OUTBOX_MAX_AGE_DAYS` to 7 (1-30); a refused number
keeps the feature off.

## Verification and limits
RED commit `eab6ee9`: the three modules carried their behaviour tests with the implementation bodies
unwritten. The run gave 84 passed / 81 failed: every failure was an unimplemented behaviour (the
store, delivery and payload rules), not a broken harness. The module's 90 new tests cover the schema
and its migration, the row rules (guild scope, the row cap, the payload class, truncation, the
expiry, the corrupt-row codes), the delivery rules (delete on success, one alert per chain, the
retry-after wait, the backoff cap, the claim that stops a duplicate, the crash between the send and
the delete), the reconcile, the privacy sentinel and the payload parser. A seeded sweep over eight
seeds drives a MIX of outcomes (success, 429 with and without a retry-after, transient, 403) and
ends with every row deleted, terminal with exactly one alert, or pending with a wake-up armed; the
alert count is checked against the terminal count, so the sweep fails if a retry alerts or a
terminal failure alerts twice. Two workers on two connections to ONE database file send a row
exactly once: the claim's due-time bump, not the claim's return value, stops the second worker. The
real queue re-runs a `log_send` job found running after a restart instead of abandoning it.
Mutations of the real code that a behaviour test catches: the delete on success, the terminal
one-alert rule, the row cap, the guild filter, the expiry check, the alert on a terminal failure,
the claim, and the kind's registration in the job table. Known limits: the row cap counts the rows
of ONE guild, not the whole table; the lease is 600 seconds, so a worker that dies mid-send holds
its row that long; one alert is raised per chain, so two chains with the same code alert twice;
verified offline only: no live Discord, no bot start, no wiring and no `main.rs` hook.
