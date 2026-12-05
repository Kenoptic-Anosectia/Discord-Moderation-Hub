# MODERATION-ESCALATION (MODESC)

`src/moderation/escalation.rs`: a pure warn-escalation ADVISOR. It recommends the highest
ladder rung a member reached and applies nothing. It ships OFF, with no production caller.
No serenity type, no clock read, no I/O, no randomness: `now` is an injected `i64` of unix
seconds, the settings come from a lookup closure (`Fn(&str) -> Option<String>`).

## What is stored

Nothing: no database read, no row written, no state held between calls.

## Config keys (NOT registered in `KNOWN_KEYS`: a wiring card registers them)

    MODESC_MODE      off | shadow | live   (default off; unknown reads as off)
    MODESC_LADDER    the ladder, see the grammar below (default: empty, no rung)

`MODESC_LADDER` grammar: one malformed entry refuses the whole key, a blank value is
an empty ladder, the same as unset. `WARN_COUNT`, `WINDOW_DAYS` and `SECS` are plain
ASCII digits without a leading zero; at most 6 rungs, the counts strictly increasing.
Whitespace around an entry is ignored; whitespace inside one refuses the whole key.

    MODESC_LADDER = ENTRY ('|' ENTRY)*
    ENTRY         = WARN_COUNT ':' WINDOW_DAYS '=' STEP   (the counts are read first)
    WARN_COUNT    = digits, no leading zero, at least 1
    WINDOW_DAYS   = digits, no leading zero, 1..=365
    STEP          = 'note' | 'timeout:' SECS | 'kick_review' | 'ban_review'
    SECS          = digits, no leading zero, 1..=2419200

## What is decided (`advise(settings, facts, now)`)

`Advice::None`, or `Advice::Recommend { step, warn_count, threshold, window_days, shadow }`
for the single highest rung reached; `AdviceReport` also carries `ignored_cases`. The
stable step codes are `note`, `timeout`, `kick_review` and `ban_review`.

- `Step` has NO variant that kicks or bans: `KickReview` and `BanReview` are staff reviews,
  and `Timeout(secs)` is a recommendation; this module applies no timeout.
- Only `Action::Warn` cases count. Timeout, Kick, Ban, Unban and Note never count.
- A case counts when it is not pardoned, not expired and inside its window (inclusive).
- A case expires when `expires_at <= now`; `now - created_at` is its age in seconds.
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
2. Map the case history from `mod_cases` to `CaseFact` (kind, created_at, expires_at, pardoned).
3. Call `advise` with the real clock and honour `shadow`: a shadowed advice is a dry run.
4. Apply a recommendation through `moderation::policy::check`: `kick_review` and
   `ban_review` open a staff review, they never kick or ban.
5. Remove the `#![allow(dead_code)]` in the module once a caller exists.

## Verification

45 unit tests in `src/moderation/escalation.rs`: every bound above, every step code,
the off/shadow/live modes, the pardon, expiry, clock and cap rules, the whitespace rule,
a no-leak sentinel, a test-time code-shape assertion that no step is an executor, and
a seeded 5,000-round sweep.
