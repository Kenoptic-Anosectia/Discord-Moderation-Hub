# MODERATION-ESCALATION (MODESC)

`src/moderation/escalation.rs`: a pure warn-escalation ADVISOR. It recommends the highest
ladder rung a member reached and applies nothing. It ships OFF and has no production
caller. No serenity type, no clock read, no I/O, no randomness: `now` is an injected `i64`
of unix seconds, the settings come from a lookup closure (`Fn(&str) -> Option<String>`).

## What is stored

Nothing. This module reads no database, writes no row and holds no state between calls;
the case history comes from the caller as `CaseFact` values.

## Config keys (NOT registered in `KNOWN_KEYS`: a wiring card registers them)

    MODESC_MODE      off | shadow | live   (default off; unknown reads as off)
    MODESC_LADDER    the ladder, see the grammar below (default: empty, no rung)

`MODESC_LADDER` grammar (one malformed entry refuses the whole key; a blank value is
an empty ladder, the same as unset). `WARN_COUNT`, `WINDOW_DAYS` and `SECS` are plain
ASCII digits without a leading zero; at most 6 rungs, the counts strictly increasing.

    MODESC_LADDER = ENTRY ('|' ENTRY)*
    ENTRY         = WARN_COUNT ':' WINDOW_DAYS '=' STEP   (the counts are read first)
    WARN_COUNT    = digits, no leading zero, at least 1
    WINDOW_DAYS   = digits, no leading zero, 1..=365
    STEP          = 'note' | 'timeout:' SECS | 'kick_review' | 'ban_review'
    SECS          = digits, no leading zero, 1..=2419200

## What is decided (`advise(settings, facts, now)`)

`Advice::None`, or `Advice::Recommend { step, warn_count, threshold, window_days, shadow }`
for the single highest rung reached; `AdviceReport` also carries `ignored_cases`. Stable
step codes: `note`, `timeout`, `kick_review`, `ban_review`. A case expires when
`expires_at <= now`, and `now - created_at` is its age in seconds.

- `Step` has NO variant that kicks or bans: `KickReview` and `BanReview` are staff reviews.
  `Timeout(secs)` is a recommendation; this module applies no timeout.
- Only `Action::Warn` cases count. Timeout, Kick, Ban, Unban and Note never count.
- A case counts when it is not pardoned, not expired and inside its window (inclusive).
- Exactly at the threshold counts; one below does not. The highest rung reached wins.
- A case with `created_at > now` is a clock anomaly: the advice is blocked entirely.
- `off` recommends nothing. `shadow` recommends the same rung but marks `shadow: true`.
- At most 1000 cases are read; the rest are counted in `ignored_cases` and never read.
- A bad setting names the KEY only (`ConfigError::key()`), never the value.

## Bounds (exactly at the limit is accepted, one past is refused)

| Bound | Accepted | Refused |
| --- | --- | --- |
| rungs | 6 | 7 |
| window days | 1 ..= 365 | 0, 366 |
| timeout seconds | 1 ..= 2419200 | 0, 2419201 |
| warn count | 1 .. (strictly increasing) | 0, equal, decreasing |
| cases read | 1000 | 1001 (reported, not refused) |

## What later cards must do

1. Register `MODESC_MODE` and `MODESC_LADDER` in `src/app_config/keys.rs`.
2. Read the case history from `mod_cases` and map it to `CaseFact` (kind, created_at,
   expires_at, pardoned); no storage layer carries a pardon flag today.
3. Call `advise` with the real clock and honour `shadow`: a shadowed advice is a dry run.
4. Apply a recommendation through the moderation policy (`moderation::policy::check`):
   `kick_review` and `ban_review` open a staff review, they never kick or ban.
5. Remove the `#![allow(dead_code)]` in the module once a caller exists.

## Verification

44 unit tests in `src/moderation/escalation.rs`: every bound above, every step code, the
off/shadow/live modes, the pardon, expiry, clock and cap rules, a no-leak sentinel, a
compile-time guard that no step is an executor, and a seeded 5,000-round sweep.
