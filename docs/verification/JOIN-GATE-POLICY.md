# Join gate policy (JG1)

Status: pure policy only. Nothing calls it. No command, no event handler, no feature switched
on, nothing registered with Discord, not used from `main.rs` beyond the line `mod join_gate;`.
Code: `src/join_gate/policy.rs` (behind one temporary module-level `allow(dead_code)`).

## What it is

`decide(&JoinGateSettings, &JoinFacts) -> Decision` answers: for this new member or added bot,
which join filters match and what is the most severe configured action? It has no serenity
type, no clock read, no I/O and no randomness; time and ids come in as plain values.

## Rules the code enforces

- Mode `off` gives `Allow` with no matches. `shadow` gives the decision `live` would give, with
  `shadow: true` (the runtime applies nothing). An unrecognised mode value reads as `off`.
- Filters: NO_AVATAR, YOUNG_ACCOUNT, AD_NAME, USERNAME_LIST, BOT_ADDED, UNVERIFIED_BOT. Each is
  `off|log|pending|timeout|kick` (default `off`). There is no ban action in the types.
- The most severe configured action among matching filters wins (kick > timeout > pending >
  log). Every matched filter is listed once, in the fixed order above.
- Humans: only the first four filters apply. Bots: only BOT_ADDED and UNVERIFIED_BOT apply.
- BOT_ADDED fires when the adder is not in the allow-list; an unknown adder is not allowed.
- An unknown avatar or verified status never triggers a filter.
- YOUNG: account age below `MIN_ACCOUNT_DAYS` days is young; exactly N days is allowed. A
  missing or future creation time counts as young (that filter only). Uses i128 maths.
- Names are normalised before any match: lowercase, full-width ASCII folded, zero-width and
  combining characters dropped, `0 1 3 4 5 @ $` mapped to `o l e a s s`, a few Cyrillic
  look-alikes mapped, whitespace and `._-` stripped.
- AD_NAME matches `discord.gg/`, `discord.com/invite`, `discordapp.com/invite`, `dsc.gg/` on
  the normalised text, and `.gg/` followed by two alphanumerics (checked with the dot kept).
  It also treats `i` and `l` as equal so `d1sc0rd` (which folds to `dlscord`) is caught.
- USERNAME_LIST operators: `=exact`, `$endswith`, `^startswith`, plain = contains; both the
  name and the pattern are normalised; username and display name are both checked.
- No member exemption exists in this core. The runtime applies the permission model (PM1) later.
- Errors and `Debug` carry codes and counts only: `JoinFacts` and the settings never print an
  id, a name or a pattern. A bad setting returns an error naming the KEY and a kind.

## Config keys (read by the wiring card, not by this module)

All unset or blank values take the default. A bad value fails the settings load (fail closed).

- `JOINGATE_MODE` off|shadow|live, default off (anything else reads as off).
- `JOINGATE_NO_AVATAR`, `_YOUNG_ACCOUNT`, `_AD_NAME`, `_BOT_ADDED`, `_UNVERIFIED_BOT`: action,
  default off. The USERNAME_LIST action key is `JOINGATE_USERNAME_LIST_ACTION` (see below).
- `JOINGATE_MIN_ACCOUNT_DAYS` default 7, range 1..=365.
- `JOINGATE_USERNAME_LIST` comma list of patterns, max 50, each 1..=64 chars, default empty.
- `JOINGATE_BOT_ADD_ALLOW_USER_IDS` comma list of non-zero ids, max 20, one bad entry fails
  the key, default empty.
- `JOINGATE_TIMEOUT_SECS` default 3600, range 60..=2_419_200.

The card names `JOINGATE_USERNAME_LIST` twice (the filter action and the pattern list). The
pattern list kept that name; the action became `JOINGATE_USERNAME_LIST_ACTION`.

## Tests and RED evidence

24 unit tests in the module, all on the real code: settings table, every filter x action with
literal results, severity merge, normalisation table, operators, bots vs humans, unknown
lookups, age boundary and extremes, shadow equals live, off inert, exhaustive `Action` match,
Debug sentinel, 10k-char names, seeded 5,000-name fuzz (no panic, normalisation idempotent).
RED commit (stubs only): 21 of 24 failed; the 3 that passed were defaults, the bot/human
split with a stub that allows everything, and the empty-list case. Mutations tried are in the
review request.

## Not done

No wiring, config reading, command, role or Discord action; no persistence; no raid or
spam detection (other cards). Looking up avatar, verified status and the adder is the
caller's job. Look-alike folding is a short table, not full Unicode confusables.
