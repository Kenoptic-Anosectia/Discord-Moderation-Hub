# Bulk role ops: preview, confirm, cancel, throttle, resume (RA2)

## What it is
Plain functions in `src/role_admin/bulk.rs` behind ports. A staff caller previews one
role add or remove for humans, bots, or all home-guild members, then confirms with a
single-use token. The job writes one member at a time, saves a cursor after each
write, and can be cancelled or resumed. Nothing here talks to Discord.

## Rules the code enforces (each has a test)
1. Off refuses before any port call. Shadow previews and confirms with `would_add` or
   `would_remove` and the executor is not called, including on resume. Live writes.
2. Unset or zero home guild, unset or zero staff role, another guild, a DM, a zero
   id, unusable protected or safeword config, and a delay outside 250..=10000 refuse
   before reads. A call for another guild does not read, write, or alert.
3. The caller must hold the staff role. Role checks match RA1 (managed, everyone,
   privileged, protected, deleted, caller above the role, bot above the role) and
   refuse at preview and again before a write. A member the caller does not strictly
   outrank is skipped (`not_above_target`), not a refusal of the whole preview.
4. Preview writes nothing, records one audit entry, and returns counts plus a token.
   Skip codes: `out_of_scope`, `not_above_target`, `safeword_restricted` on add
   (unreadable safeword counts as active), `already_held`, `not_held`.
5. The token is bound to caller, guild, role, action, and scope. Age 120 is still
   valid; age 121 is `token_expired`. Wrong caller, reused, and unknown are
   `token_invalid`. A wrong caller does not consume the token.
6. One running job per guild (`bulk_busy`). A second guild is not blocked by it.
7. The delay between writes is the injected `ROLE_BULK_DELAY_MS` (recorded, not
   slept here). A 429 is retried at most 3 times; the wait is the hint or linear
   backoff, clamped to 30s. A non-429 is not retried. The first 403 aborts the job
   with one `forbidden` alert. Ten consecutive write failures abort with one
   `bulk_aborted` alert. A skip does not reset that streak.
8. The cursor is saved after the write. Resume does not call the executor again for
   a member already past that cursor. If the desired state is already true, the
   member is `already_done` and is not written again.
9. Cancel stops after the in-flight write, keeps the counts, and resume does not
   continue that job.
10. Replies are ephemeral, ASCII, without `@` or `<`, at most 1000 characters, and
    carry counts rather than member ids. Alert and error Debug text is a stable code.

## Tests (24 in `bulk.rs`)
RED: commit `0bb02e2`, stub entry points, 24 failed and 0 passed. Then the runner.
Covered: gate matrix, model counts, every skip, six privileged bits, hierarchy
edges, token matrix, busy guild, throttle, 429 clamp and the 3-retry limit,
forbidden abort, the 10-streak and a success reset, job-time protected and
hierarchy refusal, fresh catalog re-check, persist-after-write, 500 seeded
kill/resume runs, cancel, shadow, two guilds, 20,000 members paged at 100, an
oversize page truncated, a stuck cursor stopping, sentinel Debug, and a seeded
liveness run (every member accounted). Mutations, each made a test fail: token
not consumed (reused confirm stayed `completed`); expiry `>` changed to `>=`
(age 120 became `token_expired`); shadow forced to write (`would_change` was 0);
delay sleep removed (slept was empty); job used the page role list instead of
the catalog (it wrote); cursor saved before the write (exec was not before save).

## Config keys (read by the wiring card, not here)
- `ROLE_ADMIN_MODE` via `RoleAdminEnv`: `off` (default), `shadow`, `live`. Off refuses.
- `ROLE_BULK_DELAY_MS`: default 1000, valid 250..=10000. Unset or blank is 1000.
  Unparseable or out of range is `delay_invalid` and no job starts.
- `GUILD_ID`, `STAFF_ROLE_ID`, `PROTECTED_ROLE_IDS`, `SAFEWORD_RESTRICTED_ROLE_IDS`
  via `RoleAdminEnv`, with the same fail-closed flags as RA1.

## NOT done
No poise command, no registration, nothing called from `main.rs`, feature stays off.
No KJ2 row; resume is `BulkProgressStore`, which wiring must implement. No `in`
scope. A 403 aborts the whole job, because that class does not say role versus
member. A restart does not replay the delay after the last saved write. A lister
that repeats members under new cursors is not detected; a cursor that does not
advance stops the job with `facts_unavailable`. The remaining count stops after
100,000 pages. The preview audit `member_id` is 0. The Discord reason string
contains the caller id; replies, alerts, and error Debug do not.
