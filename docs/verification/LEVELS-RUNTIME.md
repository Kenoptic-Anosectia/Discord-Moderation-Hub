# LEVELS-RUNTIME - XP store, message award, role rewards, /rank and /leaderboard (LV2)
Card LV2, `src/levels/{repository,runtime,command,discord,config}.rs`. Builds on LV1
(`LEVELS-POLICY.md`, used unchanged). Inert: nothing calls it. NOT in `main.rs`, no command is
registered, no migration runs on a real database, nothing is switched on.
## What it is
- `repository.rs`: table `xp_members(guild, user, xp, level, last_award_at)`, own migration
  (feature `levels`) through `storage::migrate`. `level` is the level whose reward roles were last
  SETTLED, not the level the XP reaches (that is always derived from `xp`).
- `runtime.rs`: `on_message` over traits (`MemberSource`, `RoleService`, `Clock`, `Rng`,
  `StaffAlerter`, `LevelUpPoster`), plus `remove_xp` and `ranking`. `command.rs`: `rank`,
  `leaderboard`, `xp_remove` as plain functions returning ephemeral text. `discord.rs`: serenity
  member lookups, the level-up post, and `message_event` (ids and flags only; the event type has
  no content field).
## Rules the code enforces (each has a test)
- Off is inert. Shadow stores XP only: no role call, no post, no alert, the settled level stays 0.
- Home guild only. Another guild, a DM, or an unset/zero home guild reads and writes nothing.
- Bots, user 0 and channels the privacy predicate skips (`may_log`) are ignored; a failed bot
  lookup fails closed (no XP).
- `MemberLocks` (`src/levels/runtime.rs`) provides a process-wide per-`(guild, user)` async
  lock held by `on_message` (before `is_bot`) and `remove_xp` through `reconcile`; ban/erasure
  wiring must take the same lock. On a lost award CAS where an earlier read saw a row and the
  re-read sees `None`, `on_message` stops with `NoSuchMember` (erasure wins, no re-insert).
- `upsert_award` (update), `remove_xp`, and `settle_level` (`src/levels/repository.rs`) enforce
  `whole_row_is_valid!` (`xp`, `level`, `last_award_at`), returning `Ok(false)` on damaged rows.
  If `settle_level` loses, `after_lost_settle` re-reads once and revokes stale reward roles.
- After each live award the plan runs from the SETTLED level to the reached level, so what is owed
  (shadow period, deferred, failed) is retried by the next award, derived from the row, not from an
  error. Settled only when no role is deferred or failed; a refused role alerts once and settles.
- A safeword-restricted member (the role service answers `Deferred`, see `RoleStatus::from_outcome`)
  keeps the XP, gets the roles on a later award, and a deferred grant also holds back the revoke.
- A protected reward role is never sent to the role service; it is counted and alerted.
- A role the service forgets to answer for counts as failed. Every failed write alerts by code.
- Errors, alerts and `Debug` hold stable codes and counts only (sentinel test over ids). The event
  type has no content field.
- Leaderboard order is xp DESC then user ascending numerically; page size caps at 25; a member who
  left is hidden by `ranking`, the row is kept. A scan reads at most 1000 rows.
- A corrupt row (type, negative, level above 1000, bad user key) is `corrupt_row`, never a panic.
## Tests and RED evidence
134 unit tests (`repository.rs` 25, `runtime.rs` 70, `command.rs` 19, `config.rs` 14,
`discord.rs` 6), real SQLite (memory and `target/lv2-tests/`), fakes for Discord. RED commit
(scaffold bodies): `101 failed; 69 passed` (64 are LV1; 5 new tests pass on types alone). The 500
seeded sequences of message, removal, restrict and failure toggles agree with an independent model
of xp, last award, settled level and held roles, and end converged. Eight simultaneous messages
(multi-thread, 20 rounds) award once.
Mutations, each caught: cooldown check removed (7 tests), shadow gate (2), protected skip (2), CAS
`xp`/time condition (4; it first SURVIVED at runtime level until the update-path race test was
added), deferral ignored (3), revoke hold-back (2), left members shown (3), order ASC (10), guild
check (6), failures settle (6), unanswered role ok (1).
## Config keys (read by the wiring card, not here; `levels_settings(lookup, guild_id)`)
- `LEVELS_MODE`: `off` (default) | `shadow` | `live`, any case; another word refuses the key, off.
- `LEVEL_REWARDS`: `level=roleid,...` in order; level 1..=1000, role non-zero, no role twice, a
  level twice only when stacking, at most 50; default none; any bad entry refuses the whole key.
- `LEVEL_REWARD_STACK`: `true|false|on|off`, default `true`. `LEVEL_UP_CHANNEL_ID`: optional,
  one id; unset means no post.
- LV1 keys `XP_MESSAGE_MIN`, `XP_MESSAGE_MAX`, `XP_COOLDOWN_SECS`, `LEVEL_CURVE` as in LV1.
- A refused key is named in `invalid_keys` (never its value) and the mode runs as off.
## NOT done
- No `RoleService` implementation (the wiring card composes the role executor; revoke has no
  executor yet), no system `Clock`/`Rng`, no event hook, slash shell, `.env.example` or `main.rs`.
- Staff status is a flag the caller passes. No voice XP. No timer: owed rewards wait for the
  member's next award. The level-up post is not retried. `forget` erases a row and is not called.
- `MemberLocks` is one-process only; a second process on the same DB is not excluded.
- XP above `i64::MAX` is stored as `i64::MAX`. Rank beyond the 1000-row scan shows no position.
