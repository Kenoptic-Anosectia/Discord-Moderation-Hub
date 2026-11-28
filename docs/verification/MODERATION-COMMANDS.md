# MODERATION-COMMANDS (MO2)

`src/moderation/command.rs`, `src/moderation/discord.rs`, `src/moderation/config.rs`: the
`/mod warn|note|timeout|kick|ban|unban|case|history` logic over plain traits. Pure core:
no serenity types, no I/O, no clock reads and no randomness in the decision logic. The
caller passes every fact in. Registering the commands is the wiring card's job.

## What the module enforces
- **Order (binding).** The feature must be on; the call must come from the home guild;
  the facts are resolved; `policy::check` decides; in shadow mode nothing happens; the
  Discord action runs; only after it SUCCEEDED is the case written. A refusal writes
  nothing and calls no action. A Discord failure writes nothing. An action that
  happened but a case that could not be written answers `case_not_recorded` and raises
  ONE staff alert with that code.
- **Staff.** Only staff or the guild owner may act (`actor_not_staff`). The bot account
  is never an actor and never a target. The policy owns the hierarchy: never yourself,
  the guild owner, the bot, or a member of an equal or higher rank.
- **Home guild.** Every read and write is scoped to the home guild. Another guild gets
  `wrong_guild`; an unset or zero home guild gets `no_home_guild`. Neither has a side
  effect.
- **Privacy.** Replies and alerts carry stable codes only. The reason text is stored in
  the case and never echoed into a reply, an alert or a `Debug`. `case` and `history`
  show the case id, the action code and the timestamp: no reason, no actor, no target.
  No DM is sent by this card.
- **Duration.** `10m`, `2h`, `3d` and `1s` only: ASCII digits and exactly one unit
  letter. A sign, a space, a decimal point, an exponent, a Unicode digit or a trailing
  suffix is `invalid_duration`. The 28-day bound is the policy's (`timeout_too_long`).
- **Audit log.** Every Discord call carries a fixed reason (`mod timeout`, `mod kick`,
  `mod ban`, `mod unban`), never the reason text. A ban deletes no message (0 days).
  The case id does not exist when the action runs, so the reason is the fixed string.

## Config keys (read by the wiring card W5, not by this module)
- `MODERATION_MODE` (default `off`): unset or `off` = off; an unknown value names the
  key and the feature stays off.
- `MOD_STAFF_ROLE_IDS` (default empty): empty = only the guild owner is staff; a bad id
  list names the key and the feature stays off.
- `MOD_REASON_REQUIRED` (default `true`): unset = true; a value that is not `true` or
  `false` names the key and the feature stays off.

## Tests (66 unit tests: 50 in `command.rs`, 13 in `config.rs`, 3 in `discord.rs`)
Real SQLite through the MO1 repository, a fake Discord, a fixed clock and a fake
alerter. RED commit `5ae9935` (stubbed behaviour): 49 of the 50 command-core tests
failed. GREEN: 2455 unit + 52 integration = 2507 passed, 0 failed; the base SHA
measures 2389 + 52 = 2441, so every pre-existing test still passes.
Covered: one case per happy path; every refusal writes nothing and calls nothing;
a Discord failure writes nothing; an action that happened with a failed write is
`case_not_recorded` plus exactly one alert; the duration table (valid, `0`, `-5m`,
`29d`, `1e3m`, `10`, Unicode digits, overflow); two-guild isolation; shadow; an unban
of a member who is not a member; the staff gate through every subcommand; the sentinel
that no reason text, id or name appears in an answer, an alert or a `Debug`.
Mutations tried, each failed at least one test: home-guild gate removed (2), policy
check moved after the action (9), case written before the action (1), the read-only
staff gate always passing (2), the acting path treating every actor as staff (3),
shadow mode doing the real thing (1), the duration parser accepting a trailing suffix
(1), the `case_not_recorded` alert raised twice (2).

## NOT done
No slash command is registered, no feature is switched on, nothing is called from
`main.rs`, `features.rs` or `.env.example` (the wiring card owns those). The adapter
in `discord.rs` is never exercised against Discord: only its status classification is
tested offline. The bot is never started and no migration was run on a real database.
No DM is sent. The existing logger arms are untouched, so the audit-log entry Discord
writes is the only trace outside the case record.
