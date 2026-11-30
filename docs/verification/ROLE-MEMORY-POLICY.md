# Role memory policy (RJ1)

`src/role_memory/policy.rs` makes decisions from caller-supplied facts. It does not read a
clock, load settings from the environment, talk to Discord, or store anything.

## Capture and retention

- Remember voluntary leaves and kicks, not bots. A valid ban says `Forget` even in off mode:
  deletion is not capture. Prefer the cached leave set; use last-known roles only if it is absent.
- Drop zero and @everyone role ids, sort, deduplicate, and refuse an empty set or more than 250
  distinct roles. Reject zero guild or user ids. Unknown, empty or oversize sets keep any matching
  guild/user record unchanged; they do not extend its retention.
- Restore accepts the exact TTL edge; one second later is expired. Sweep uses the same boundary
  and returns purge keys in input order. Future timestamps block restore and count as clock
  anomalies during sweep, without being purged by that sweep. Sweep is independent of mode.

## Restore

- Block in this order: off, clock regression or expiry, required verification pending, bot, banned.
  Verification means a CAPTCHA pass on the current membership, not doing age verification again.
- For each saved role in ascending id order, first match wins: missing/deleted (also conflicting
  facts), @everyone, managed, at/above bot, already held, privileged, protected without an explicit
  exception, restricted during active safeword, then exclusive-group conflict.
- Use caller-supplied K03 privileged/protected facts. Neither exception list can override privileged
  permissions or active safeword restrictions. The lowest eligible id wins an open group. A held
  role can occupy a group even when absent from the saved record.
- Off cannot save or plan grants. Shadow returns the live plan; runtime must not apply it in shadow.
  Diagnostic types expose only stable codes or summaries, not ids or raw setting values.

## Config keys for the wiring card

- `ROLE_MEMORY_MODE`: default `off`. Only exact `off`, `shadow`, `live`; unknown values select off.
- `ROLE_MEMORY_TTL_DAYS`: default `365`. Parser accepts decimal `1..=730`; invalid values fail.
  R8 authorizes at most one year in production. Do not wire values above 365 without owner approval;
  RJ1's pure calculation uses the parsed value, not a production enforcement cap.
- `ROLE_MEMORY_ALLOW_ROLE_IDS`: empty by default; comma list, at most 50 entries (e.g. an age role).
- `ROLE_MEMORY_ALWAYS_RESTORE_ROLE_IDS`: empty by default; same rules, up to 20 (e.g. a mute role).
  Trim surrounding spaces on entries; accept only positive ASCII decimal ids; duplicates count
  toward the input limit. Any invalid entry rejects the whole key, not just that entry.
- `ROLE_MEMORY_REQUIRE_VERIFICATION`: default `false`; only literal `true` / `false`, else invalid.
  Turn on when the verification page exists. On a parse error disable the feature and report only
  the key; do not silently use a fallback that makes a restore less restrictive.

## Tests and RED

Tests cover settings, capture branches, literal skip precedence, protection exceptions, held and
exclusive roles, verification/modes, bot and ban blocks, exact TTL and sweep extremes, and redacted
formatting. A seeded 10,000-case test checks restore invariants; a separate test uses 10,000 facts.
RED: all 17 tests failed against the initial stubs (Cargo test exit 101). This included settings,
record normalization, every capture/restore test, the sweep and the diagnostic sentinel test.

## Not done

Only `mod role_memory;` was added to `main.rs`; no production caller or feature registration. No
repository, purge scheduling, runtime grant, command, staff notification, or verification service.
Runtime must scope reads and writes to the home guild, supply complete and current K03, safeword,
held-group and membership facts, and handle unknown member state without calling the planner.
The wiring must keep staff and safeword roles protected and out of both exception lists.
