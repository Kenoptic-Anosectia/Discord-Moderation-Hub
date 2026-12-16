# JOB-RUNNER - async runner for the durable job queue (KJ2)

`src/jobs/runner.rs` runs the jobs of `queue.rs` (K02). The sync queue is bridged with `tokio_rusqlite::Connection::call` (SQL runs on the connection's own thread, never on the executor); handlers run as tokio tasks in a `JoinSet`. API: `Registry::register(kind, RestartPolicy, async fn(ClaimedJob) -> Result<(), HandlerError>)`, `Runner::new(db, Arc<impl Clock>, Registry, RunnerConfig)`, `Runner::start() -> Started` (runs `reconcile_after_restart` once, before any claim; `Started::report()` is for the caller to log), `Started::run() -> RunSummary`, `WakeHandle::wake()`, `ShutdownHandle::trigger()`, `Clock {now, sleep, sleep_until}` with `SystemClock`.

## Rules enforced
1. One source of truth: the registry's per-kind `RestartPolicy` is the table `reconcile` uses. A kind not registered is abandoned and reported at restart, and failed with `no_handler` at claim (terminal at once, no retry; a later deploy that adds the handler will not revive it).
2. At most `concurrency` handlers in flight (`1..=16`, `MAX_CONCURRENCY`; `Runner::new` refuses others). Claims ask for only the free slots; the claim loop does not sleep while a claim keeps changing rows.
3. `HandlerError::new(code)` retries with the queue's backoff; `terminal(code)` skips retries;
   `retry_after(code, seconds)` can extend backoff. The cap is `RunnerConfig::retry` unless
   `Registry::register_with_retry` overrides it for that kind, including on restart. An optional
   `observe_final` callback sees final acknowledgements after the row is written, not each attempt.
4. Handler timeout: `handler_timeout` uses the injected clock and drops a yielding handler future.
   Panics and cancellations are isolated to the handler task. Legacy `AtMostOnce` jobs fail
   immediately and legacy `RunAgain` jobs retry on interruption, with the existing stable codes.
   A `RunAgain` kind opting into `track_uncertainty` retries interruptions as unconfirmed effects,
   and unresolved effects end `abandoned` rather than `failed`. See JOB-RETRY.md for Flash tests.
5. Nothing due: sleep until the next pending `due_at`, but at most `max_poll`, or until
   `WakeHandle::wake()`. The wake is `Notify::notify_one` (a permit is kept if the runner is not
   waiting; not separately tested). Time is injected; `sleep_until` takes an absolute deadline.
   A due job that cannot be claimed (another claimer won it) is looked at again one second later,
   never in a tight loop (test: a trigger makes every claim lose, frozen clock, one sleep).
   Database errors on claim or acknowledgement: retried after a 1 s sleep. A result that cannot
   be written is kept and retried; on shutdown it is listed in `left_running`. `Runner::dispatch`
   stores `ClaimedJob::attempts` on `InFlight`/`Ack` (`src/jobs/runner.rs`),
   and `Runner::write_ack` passes it to `queue::complete_run` and `queue::fail_after`
   (`run_attempts`). A stale ack after takeover returns `QueueError::NotRunning` and increments
   `RunSummary::refused_acks` without affecting the newer claim.
6. Shutdown: stops claiming, waits `shutdown_grace` for in-flight handlers, writes final results,
   then aborts the rest. Their rows stay `running` (`RunSummary::left_running`); the next `start`
   applies the kind's restart policy and remaining claim budget. A final observer is awaited inline
   for up to `handler_timeout` per yielding callback, in addition to acknowledgement I/O.
7. Errors, `RunSummary` and `last_error_code` carry stable codes and job ids only. `HandlerError` holds a `&'static str`, so a handler cannot put runtime text into it; a code that is not `[a-z0-9_]{1,48}` is stored as `invalid_error_code`.

## KJ2 tests (39 in `runner.rs`, files under `target/kj2-tests/`; KJ3 in JOB-RETRY.md;
includes 3 stale-claim ack tests after takeover)
Due order with ties and the `due_at == now+1` boundary, backoff 30/60 s then `failed`, unknown kind (one, and seven rows on a frozen clock), malformed payload/kind rows, panic (text not in the summary), at-most-once panic, concurrency 1/2/5 reaches and never exceeds N (12 jobs, multi-thread runtime), empty queue (fake clock: no wake-ups until time moves), exact sleep-until-due, wake vs no wake, no spin when the claim always loses, handler timeout (RunAgain retried with backoff, AtMostOnce terminal, the `ok` job runs after the hung one times out, a handler that finishes in time is untouched), shutdown with a stuck handler then restart (file DB), shutdown inside the grace period, a failed acknowledgement retried (SQL trigger), a refused acknowledgement counted, DB closed -> `db_closed`, registry kinds == queue kinds, config bounds with both-side boundary tests for `shutdown_grace` and `handler_timeout` (the literal documented values too), and a liveness test (12 seeded LCG runs x 40 steps: schedule, ok/flaky/fail/panic/hang handlers, restarts; ends with every job terminal, every abandonment reported, the at-most-once hang and panic kinds ran exactly once; a hung job may be `running` only until its timeout).
RED, round 1: `538df5e` (stubs + 26 tests): 24 failed, 2 passed. RED, round 2: `13882b8` (config/error stubs + new tests): 6 failed (grace and timeout validation, runner refusal, two timeout tests, refused_acks) plus the tightened liveness test; the no-spin and bulk-unknown-kind tests are regression tests that pass on the original code and fail on their mutants. After round-1 GREEN, test-side races were fixed with no assertion weakened.
Mutations, each made tests fail. Round 1: claim limit `free+1`; at-most-once panic retried; idle sleep shortened to now+1; poll cap removed; reconcile table all `RunAgain`; failed acknowledgement dropped; grace ignored. Round 2: timeout never fires; at-most-once timeout retried; timeout code swapped; timeout doubled; grace maximum +1 s; grace floor 0; timeout validation off; timeout maximum +1 s; refused ack not counted; idle no-spin guard removed (`due.max(now+1)`); claim loop `continue` removed.

## Parameters for the wiring card (the runner reads no config keys)
`RunnerConfig::DEFAULT`: `concurrency` 4 (`1..=16`), `max_poll` 30 s (`1 s..=1 h`), `shutdown_grace` 10 s (`1 s..=300 s`, `MIN_SHUTDOWN_GRACE`/`MAX_SHUTDOWN_GRACE`), `handler_timeout` 60 s (`1 s..=1 h`, `MIN_HANDLER_TIMEOUT`/`MAX_HANDLER_TIMEOUT`), `retry` = `RetryPolicy::DEFAULT` (30 s base, 600 s cap, 5 attempts). Invalid values make `Runner::new` return a stable error (`invalid_concurrency`, `invalid_poll`, `invalid_shutdown_grace`, `invalid_handler_timeout`, `invalid_retry_policy`): W1 should log it and leave the feature off. W1 must call `wake()` after each `schedule`, call `shutdown_handle().trigger()` on exit, and surface `report().abandoned()` to staff. A handler must be able to finish inside `handler_timeout` (keep each kind's work short) or it will be cut and retried or failed.

## NOT done / limits
Not called from `main.rs`, no command, no config key, nothing switched on. No lease. Abort (the handler timeout, and the abort at the grace limit) drops a handler only at its next `.await`: a handler that blocks without awaiting (CPU loop, blocking call) can neither time out nor be stopped; it holds its slot and its worker thread and keeps running after shutdown. Handlers must not block; use async I/O or `spawn_blocking`. The default panic hook still prints a handler's panic message to stderr. The next-due lookup is one read-only `SELECT MIN(due_at)` issued by the runner because `queue.rs` has no such call. Tested with one connection per runner; two live runners on one file are not supported (reconcile has no lease). `max_poll` bounds only how late an unannounced job is noticed.
