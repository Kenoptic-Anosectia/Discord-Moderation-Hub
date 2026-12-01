# VERIFICATION-POLICY - verification decision core (pure)

Card VP1. Module `src/verification/{mod,policy}.rs`. Pure and Discord-free: no
serenity type, no I/O, no clock read, no randomness.
`decide(&VerificationSettings, &AttemptFacts) -> Decision`. Settings come from
an injected lookup. Ids and timestamps are inputs only. `Debug` and `Display`
print codes or counts.

Rules a test enforces:

- `off` returns Pass, reason `mode_off`, tier 0, no review item and no alert,
  including a bot, a cap breach, or a banned-account link.
- `shadow` returns the same `Decision` as `live`. This module does not apply it.
- A bot is `Deny(bot_account)`. That denial wins over an attempt cap.
- A count strictly above the user or network cap is `Deny(attempt_cap)`,
  checked before cooldown and before the tier action.
- Elapsed seconds strictly less than the cooldown is `Deny(cooldown)`. Equal
  elapsed is allowed. A last attempt after `at` is inside the window.
- Tier 3: clamped banned-account signals at or above the alert minimum.
  `PassPending`, review item, alert `linked_to_banned`. Not a denial by itself.
- Tier 2: clamped signals in `1..alert minimum`, or vpn/datacenter `Yes` plus a
  young account. `PassPending` for the configured hours, review item, no alert.
- Tier 1: vpn or datacenter is `Yes` or `Unknown`, and the attempt is not
  already tier 2 or 3. Pass, hard challenge, configured cooldown.
- Tier 0 otherwise: Pass, normal challenge, cooldown 0 seconds.
- A missing age, a future age, or a negative age difference counts as young.
- Wallet proof downgrades tier 2 to tier 1 only for `Yes` plus young and zero
  banned-account signals. It does not downgrade a banned-account link.
- An `Unknown` vpn or datacenter lookup does not produce a denial.
- Adding a risk fact does not lower the tier (20,000 pairs, seed `0x56503101`).
- `Action` is only `Pass`, `PassPending`, or `Deny`. No ban, kick, or timeout.
- Whole-day age uses 86400 seconds. Exactly 90 days is established; 89 is the
  middle band. Exactly 30 days is not young; 29 is.
- Signal counts above 3 are clamped to 3. `linked_other_accounts` adds
  `linked_other` and does not change the tier.

Config keys are read by the wiring card, not by this module. A missing or blank
value uses the default. A bad value fails the whole parse, names the key, and
does not echo the value. An unrecognised mode is `off`, not an error.

- `VERIFY_MODE`: default `off`. Tokens `off`, `shadow`, `live`. Else `off`.
- `VERIFY_ESTABLISHED_ACCOUNT_DAYS`: default `90`, range `7..=3650`.
- `VERIFY_YOUNG_ACCOUNT_DAYS`: default `30`, range `1..=365`. Must be strictly
  less than established, or the parse fails `inconsistent` on this key.
- `VERIFY_PENDING_TIMEOUT_HOURS`: default `24`, range `1..=168`.
- `VERIFY_MAX_ATTEMPTS_PER_USER_HOUR`: default `5`, range `1..=60`.
- `VERIFY_MAX_ATTEMPTS_PER_NETWORK_HOUR`: default `20`, range `1..=500`.
- `VERIFY_COOLDOWN_SECS`: default `120`, range `0..=3600`.
- `VERIFY_ALERT_MIN_LINKED_SIGNALS`: default `2`, range `1..=3`.

A non-digit, a sign, or a Unicode digit is `malformed`. A digit string that
does not fit in `u64` is `overflow`. An integer outside the range is
`out_of_range`. The first bad key in the order above wins.

Tested: 36 unit tests in `src/verification/policy.rs`, including the 270-cell
vpn x datacenter x age x signals x wallet table with literal expected
decisions. RED: commit `2985756e83d7aca7ae28bb9def8f8f0c3b92af4b` ran those 36
tests, 35 failed, 1 passed (`action_and_tier_variants_are_exhaustive`). The
stub refused every parse.

NOT done: no command, no feature switched on, no storage, no role grant, no
alert send, no web page. `main.rs` only gains `mod verification;`.
`#![allow(dead_code)]` in `src/verification/mod.rs` is temporary.

Limits: this core does not filter by guild. It compares the supplied attempt
counts and does not add one for the current attempt. The tier is still set when
the action is `Deny`, so a cap denial does not hide a banned-account lead.
`Unknown` vpn plus a young account is tier 1, not tier 0, so a younger account
cannot lower the tier. Wallet downgrade treats datacenter `Yes` like vpn `Yes`
for that same reason.
