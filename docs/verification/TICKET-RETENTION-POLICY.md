# TICKET RETENTION POLICY (TR1)

Pure policy module: `src/ticket_retention/` decides **what is due**; it deletes nothing. No
serenity type, no I/O, no clock read, no environment read, no randomness: the caller passes
`now` and the facts in. Deterministic and total. Files: `mod.rs` (`pub mod policy;` + one
module-level `#![allow(dead_code)]`, wired by a later card), `policy.rs`, `src/main.rs`.

## Rules enforced (order of the checks)

1. `legal_hold` -> `Held`, always.
2. `ban_active` (member level) -> `Keep{ban_active}` for **every** ticket of that member.
3. Any timestamp (close, sanction, event, ban lift) later than `now` -> `Blocked(clock)`.
4. History the effective clock needs but does not have -> `Blocked(history_missing)`.
5. The effective category's clock decides `Due` (iff `now > expires_at`) or `Keep`.
6. A ticket kept under its own clock, `tier_days` past its close -> `ReduceToSummary`;
   held, ban-active and blocked tickets never tier.

Clocks (a year is a fixed 365 days, all arithmetic saturating):

- AgeVerification `age_days`, General `general_days`, Sensitive `sensitive_days` after close.
- Moderation: `moderation_years` after the member's **last sanction**, capped at
  `moderation_cap_years` after the member's last event, never earlier than
  `closed_at + general_days`.
- BanLinked: while the ban is active -> kept; after the lift -> `ban_tail_years` after
  `ban_lifted_at`.
- A ticket that became a ban case follows the ban clock, one that became a moderation
  case the moderation clock; the ban clock wins. Exactly at the expiry second a ticket
  is still kept, one second later it is due.

## Config keys (read by the wiring card, not by this module)

- `TICKET_RET_MODE` `off`|`shadow`|`live`, default `off`; `TICKET_RET_AGE_DAYS` 1..=365,
  default 30; `TICKET_RET_GENERAL_DAYS` 30..=3650, default 365.
- `TICKET_RET_MODERATION_YEARS` 1..=10, default 3; `TICKET_RET_MODERATION_CAP_YEARS`
  1..=15 and `>=` moderation years, default 5; `TICKET_RET_BAN_TAIL_YEARS` 1..=15,
  default 5; `TICKET_RET_SENSITIVE_DAYS` 7..=730, default 90; `TICKET_RET_TIER_DAYS`
  30..=3650, default 730, `0` = tiering off.

A refused setting names the **key only** and never echoes the value: `malformed` for a
non-numeric value or an unknown mode word, `out_of_range` for a number outside its range,
`inconsistent` for a moderation cap below the moderation clock. Unset or blank takes the
default.

## What is tested (39 unit tests in the module)

- Settings table: defaults, blanks, modes, refused mode words, inclusive bounds per key,
  malformed and too-large numbers, `0` tiering, `inconsistent` cap, no value echoed.
- Decision table with literal dates per category and edge: the exact expiry second is
  still kept and one second later is due; reclassification; a later sanction extends an
  earlier ticket; the cap shortens the moderation clock; the general floor; ban lifted;
  ban active; legal hold; tiering on and off; future timestamps; missing history.
- Due list: sorted by expiry then id, bounded to 1,000 rows, per-category counts (of the
  rows carried; `total_due()` counts every due ticket, including dropped rows), empty
  in `off`, the same rows marked `shadow` in `shadow`, held/banned tickets never listed.
- Debug/Display sentinels (no ticket id, no member id printed) and a seeded sweep of
  10,000 pseudo-random inputs (small LCG, no dependency) keeping every hard guarantee:
  a held or actively banned ticket is never due, a due ticket has already expired, and
  moving `now` later never un-dues a ticket.
- RED evidence: the tests were committed first (`a22a979`) and failed against stub
  behaviour - 8 passed, 31 failed - before the policy was implemented.

## NOT done (no claim is made here)

- Not wired: no command, no feature, nothing switched on, no `.env` entry, not called
  from `main.rs` except the one `mod` line, so nothing is deleted anywhere.
- `decide()` does not consult the mode; `due_list()` applies it (`off` -> empty list,
  `shadow` -> the live rows marked as shadow). The caller must gate on the mode.
- The yearly owner review of permanent bans is a runtime fact, not computed here. After
  a ban is lifted the tail covers ban-linked tickets only; other tickets of that member
  follow their own category clock. The runtime supplies the category and the ban flags.
