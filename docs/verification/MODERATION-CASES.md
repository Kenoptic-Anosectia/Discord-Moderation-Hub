# MODERATION-CASES (MO1)

`src/moderation/`: the moderation case record and the rules about who may act on whom.
Pure policy plus SQLite storage. It only DECIDES and RECORDS; it takes no action.

## What is decided (`policy::check`)
First failing rule wins, in this order. Refusals are stable codes with no names, ids or text.
- `invalid_id`: any id (actor, target, bot, guild owner) is 0.
- `actor_not_staff`: actor is the bot account, or is neither staff nor the guild owner.
  Owner privilege needs `is_owner` AND `id == guild_owner_id`; one alone grants nothing.
- `target_is_self`, `target_is_bot_account`: apply to every action, Unban included.
- `target_is_guild_owner`: all actions except Unban (target id OR `is_owner` protects).
- Timeout, Kick, Ban only: `target_outranks_actor` (target position >= actor's, unless the actor
  is the guild owner) then `target_outranks_bot` (target position >= bot's). Warn, Note, Unban
  skip both.
- Duration: Timeout needs 1..=2_419_200 s (`duration_required` for none or 0,
  `timeout_too_long` above). Any other action with a duration: `duration_not_allowed`.
- Reason: control characters other than newline, U+2028/2029 and the whole invisible class
  (format Cf and default-ignorable characters: soft hyphen, U+061C, zero-width and joiner
  characters, text-direction marks, fillers, variation selectors, tag characters) are
  `reason_invalid`, so hidden text cannot ride in a reason. This also refuses emoji written
  with U+200D or U+FE0F (known limit). More than 512 chars after trimming is `reason_too_long`
  (the limit is on the TRIMMED text; callers should store/send the trimmed text). Kick and Ban
  need a visible character (not whitespace, not U+2800): otherwise `reason_invalid`.

## What is stored (`repository`)
Table `mod_cases` (columns as in the plan) plus index `(guild, target)`, feature `moderation`,
migration v1 through `storage::open`/`storage::migrate` (idempotent, one transaction).
- `open_case` re-validates ids (non-zero), action and status. Duration: a Timeout needs
  1..=2_419_200 s and every other action takes none, else `invalid_duration` and nothing is
  written; so an open timeout always has an `expires_at`. `expires_at` = `created_at` +
  duration, saturating. The reason is stored as given with NO size or content check here
  (the policy owns that): a caller that skips `check` can store any size.
- `get`, `list_for_target` (newest id first, at most 100 rows), `close_case` (`open` ->
  `closed` once; the second call is `false`), `expire_due` (open timeouts with
  `expires_at <= now` become `expired`). Every query is scoped by guild.
- A row that cannot be read back exactly is `corrupt_row`, `unknown_action` or
  `unknown_status`; `get`, `list` and `close_case` report it, none skips or defaults it.
- Errors are stable codes; `Debug` of `NewCase`/`Case` shows the reason length, not the text.

## Tests (103 unit tests, in the two source files; scratch files under `target/mo1-tests/`)
Policy: every refusal code, every allowed action, duration/reason/id boundaries, invisible
characters (list plus whole blocks), owner, bot, equal ranks, check order, seeded sweep.
Repository: schema, re-run and reopen, monotonic ids across deletes, two-guild isolation,
close once, expiry boundary, corrupt rows, duration rules, failed write via trigger (no half
row, no burnt id), error text leak sentinel, 500 seeded sequences against a plain model.
RED round 1: `0768ff9` (stubs) 74 of 92 failed. GREEN `e45054c`. Round 2 (review changes):
RED `84ee765` 9 failed of 103 (94 passed), GREEN `a7c0fbb` 103 passed. Round 2 rewrote the
tests that had stored durations on Warn/Ban and a Timeout without one, and removed U+200D
from the "ordinary text" sample (joiners are now refused).
Mutations tried (each failed at least one test): hierarchy `>=` to `>` (2), bot hierarchy
`>=` to `>` (2), 28-day bound `>` to `>=` (1) and `+1` (1), unscoped `get` (3), `list` (3),
`expire_due` (2), close's read (1), expiry `<=` to `<` (4), list cap removed (1); round 2:
visible-char rule (1), tag range (4), U+061C (3), U+2800 (1), U+FE0F (3), timeout 0 s allowed
(2), timeout bound +1 (1), non-timeout duration allowed (2), `expire_due` action guard (1)
and typeof guard (1). Survivor: dropping the guild test from `close_case`'s UPDATE alone; its
guarded read in the same transaction still stops it, so that mutant is equivalent.

## Config keys
None yet. The wiring card reads whatever the commands need.

## NOT done
No slash command, no Discord call (timeout, kick, ban, unban), no feature switched on, nothing
registered, not called from `main.rs` (only `mod moderation;`). `close_case` takes `now` but
the schema has no closed-at column, so it is not stored. The policy trusts the caller's facts
(staff flag, role positions, ids). No migration was run on a real database.
