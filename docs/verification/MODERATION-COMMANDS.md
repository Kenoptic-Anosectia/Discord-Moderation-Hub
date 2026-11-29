# MODERATION-COMMANDS (MO2)

`src/moderation/command.rs`, `src/moderation/discord.rs`, `src/moderation/config.rs`: the `/mod
warn|note|timeout|kick|ban|unban|case|history` logic over plain traits. Pure core: no serenity
types, no I/O, no clock reads and no randomness in the decision logic. The caller passes every
fact in. Registering the commands is the wiring card's job.

## What the module enforces
- **Order (binding).** The feature must be on; the call must come from the home guild; the facts
are resolved; `policy::check` decides; in shadow mode nothing happens; the Discord action runs;
only after it SUCCEEDED is the case written. A refusal writes nothing and calls no action. A
Discord failure writes nothing. An action that happened but a case that could not be written
answers `case_not_recorded` and raises ONE staff alert with that code.
- **Staff and scope.** Only staff or the guild owner may act (`actor_not_staff`). The bot account
is never an actor and never a target. The policy owns the hierarchy: never yourself, the guild
owner, the bot, or a member of an equal or higher rank. Every read and write is scoped to the home
guild: another guild gets `wrong_guild`, an unset or zero home guild gets `no_home_guild`, and
neither has a side effect.
- **Privacy.** Replies and alerts carry stable codes only. The reason text is stored in the case
and never echoed into a reply, an alert or a `Debug`: the request structs print it as
`reason_chars`, the character count, like MO1's `NewCase`. `case` and `history` show the case id,
the action code and the timestamp: no reason, no actor, no target. No DM is sent by this card.
- **Duration and reason.** A duration is `10m`, `2h`, `3d` or `1s` only: ASCII digits and exactly
one unit letter. A sign, a space, a decimal point, an exponent, a Unicode digit or a trailing
suffix is `invalid_duration`; the 28-day bound is the policy's (`timeout_too_long`). With
`MOD_REASON_REQUIRED` on, a reason whose characters are all whitespace or the blank braille
pattern (U+2800) is `reason_required` (the policy's own visibility rule); a hostile character is
refused by the policy first, with `reason_invalid`.
- **Audit log.** Every Discord call carries a fixed reason (`mod timeout`, `mod kick`, `mod ban`,
`mod unban`), never the reason text. A ban deletes no message (0 days). The case id does not exist
when the action runs, so the reason is the fixed string.

## Config keys (read by the wiring card W5, not by this module)
- `MODERATION_MODE` (default `off`): unset or `off` = off; an unknown value names the key and the
feature stays off.
- `MOD_STAFF_ROLE_IDS` (default empty): empty = only the guild owner is staff; a bad id list names
the key and the feature stays off.
- `MOD_REASON_REQUIRED` (default `true`): unset = true; a value that is not `true` or `false`
names the key and the feature stays off. Every key is checked on its own, so a refused key is
named even when the mode is off.

## Tests (77 unit tests: 61 in `command.rs`, 14 in `config.rs`, 2 in `discord.rs`)
Real SQLite through the MO1 repository, a fake Discord, a fixed clock and a fake alerter. The fake
facts are keyed by (guild, member id) and answer `None` for an unknown id, so a command that asks
for the wrong member gets no facts. RED commit `5ae9935` (stubbed behaviour): 49 of the 50
command-core tests failed. GREEN on the final commit: 2466 unit + 52 integration = 2518 passed, 0
failed; the base SHA measures 2389 + 52 = 2441, so every pre-existing test still passes. Covered:
one case per happy path; every refusal writes nothing and calls nothing; a Discord failure writes
nothing; an action that happened with a failed write is `case_not_recorded` plus exactly one
alert; the duration table (valid, `0`, `-5m`, `29d`, `1e3m`, `10`, Unicode digits, overflow);
two-guild isolation; shadow; an unban of a member who is not a member; an unban of somebody who is
not banned (`discord_not_found`, no row, no alert); the staff gate through every subcommand; the
Discord call names the guild, the target and the timeout end (`until`); the facts are looked up
for the actor and the target the request names; a reason a reader cannot see; the sentinel that no
reason text, id or name appears in an answer, an alert or a `Debug`. The per-test and per-mutation
lists live in the module doc comment of `command.rs`; nineteen mutations were tried and each
failed at least one test.

## NOT done
No slash command is registered, no feature is switched on, nothing is called from `main.rs`,
`features.rs` or `.env.example` (the wiring card owns those). The adapter in `discord.rs` is never
exercised against Discord: only its status classification is tested offline. The bot is never
started and no migration was run on a real database. No DM is sent. The existing logger arms are
untouched, so the audit-log entry Discord writes is the only trace outside the case record.
**Known limit — the adapter is cache-only.** The member facts come from the serenity cache with no
HTTP fallback. A member who is not in the cache has no facts: the actor is refused with
`actor_not_staff` and the target with `target_not_found`. This fails closed, but a member the bot
has not cached (a large guild) cannot be acted on, and the reply names the wrong reason.
`roles::runtime::CachedRoleSource` has an HTTP fallback; this adapter does not.
