# STATDOCKS-POLICY - voice-channel-name counters (pure)
Card SD1, `src/statdocks/{mod,policy}.rs`: pure core (no serenity, I/O, clock or randomness).
`StatdockSettings::from_lookup(lookup)` reads the configuration, `plan(state, facts, settings)`
returns the renames it would make, `record_applied` / `record_failed` fold the outcome back into
the state. The runtime that renames the channels is a later card; this module only plans.
## RULES
- The mode is fail-closed: `off` (default) plans nothing, `shadow` plans the same updates marked
  as shadow, `live` plans them for real. Every other value, an unset key and a typo read as `off`.
- An update is planned only when the rendered name DIFFERS from the name last recorded as
  applied, the dock's own interval has elapsed and the global hourly budget allows it. Exactly
  at the interval is allowed, one second earlier is not. The docks that want a rename are served
  in the order they have waited: a dock that was never renamed has waited longest and goes
  first, then the oldest rename, ties by channel id. A dock that waits is never dropped.
- The interval has a FLOOR of 600 s (10 min). A configured value below the floor is raised to it
  and the correction is reported as `SD_INTERVAL_RAISED_TO_FLOOR`; a value above 86400 is
  refused. The floor wins even for a hand-built settings value.
- The hourly budget is GLOBAL over all docks: at most `STATDOCK_MAX_RENAMES_PER_HOUR` (default
  6, 1..=12) renames inside one hour. A failed rename costs no budget. The window ends exactly
  3600 s after the rename it counts.
- A failed rename backs off for twice the interval, capped at 86400 s, so a failing channel
  cannot spin.
- A count the runtime could not read is `None`: that dock is SKIPPED, never written as 0.
- The name is sanitised: no control character, no zero-width character, trimmed, cut at 100
  characters, refused when empty. The template is trusted configuration but is validated at parse
  time (exactly one `{n}`, no control or zero-width character, at most 80 characters).
- `exact` writes the plain digits, `compact` writes `12.3k` from 10000 up and `1.2m` from
  1000000 up (the fraction is truncated). A countdown writes `1d 1h 1m`, `0` at the target and
  `ended` after it; the day count is clamped at 9999.
- Memory is bounded: at most 64 tracked channels (the oldest rename goes first), at most 512
  rename records and at most 64 role counts. Every time conversion saturates, so a timestamp at
  either edge of `i64` cannot panic. A clock that goes backwards never causes an update.
- No channel id, role id, count, template or name is printed by any `Debug` or `Display`, and an
  error names the configuration KEY only.
## CONFIGURATION (read by the wiring card, not by this module)
`STATDOCK_MODE` (off), `STATDOCK_INTERVAL_SECS` (900, floor 600, max 86400),
`STATDOCK_ROUNDING` (exact|compact), `STATDOCK_MAX_RENAMES_PER_HOUR` (6, 1..=12) and
`STATDOCK_DOCKS` (the dock list, at most 10 docks). The grammar of `STATDOCK_DOCKS`:
    ENTRY      = CHANNEL_ID '=' KIND ':' TEMPLATE
    KIND       = members | humans | bots | boosts | channels
               | 'role:' ROLE_ID ':' TEMPLATE | 'countdown:' UNIX_TS ':' TEMPLATE
    CHANNEL_ID = plain ASCII digits, no leading zero, not zero
    ROLE_ID    = plain ASCII digits, no leading zero, not zero
    UNIX_TS    = plain ASCII digits, no leading zero
    TEMPLATE   = the channel name text with exactly one '{n}' placeholder
Entries are separated by `|`; a template may hold a colon but no `|`. One malformed entry
refuses the WHOLE key (`malformed`), a second entry for a channel that is already named is
refused (`duplicate`), more than ten docks are refused (`too_many`).
## KNOWN LIMIT
Discord's channel-rename rate limit is NOT verified against Discord's documentation: the card
quotes about 2 renames per 10 minutes per channel, and the floor of 600 s and the hourly
budget come from that unverified figure, so both are settings: a wrong figure is a
configuration change, not a code change. VR3 treats the same limit as data (2 per 600 s) in
the same unverified way. The budget counts the renames the state recorded.
## TESTED
38 unit tests in `policy.rs`: RED `3e1955b` (27 of 31 failed) -> GREEN. Covered: the settings
and grammar tables, the render table with the compact boundaries (9999/10000 and 999999/1000000),
the countdown boundaries and the clamp, the name sanitising, the spacing (exactly at the interval
allowed, one second earlier refused), the hourly budget (window end, budget spent, nothing
dropped), the failure backoff and its cap, shadow and off, the duplicate channel, the padded
number, the template length, the bounded state and role map, the privacy sentinels, the `i64`
extremes and a seeded sweep of 20000 random fact streams and clocks.
MUTATIONS: 62 targets (every constant, comparison and guard), 73 runs: 58 killed, 3 equivalent
(the clear of the failure on success, the single-id check, the purity of the input state) and one
that went with the dead check. 11 read the constant they checked and were fixed to literals.
## NOT DONE
No runtime, no Discord registration, no commands, no persistence, no `.env` / `config.rs` /
`features.rs` change. The `mod statdocks;` line in `src/main.rs` is the only change outside this
module and nothing calls it. `#![allow(dead_code)]` in `src/statdocks/mod.rs` is temporary: the
wiring card removes it. The runtime MUST call `record_applied` for every rename it made and
`record_failed` for every failed rename, or the spacing and the budget are not enforced.
