# STATROLES-POLICY - activity roles from a time window (pure)
Card SR1, `src/statroles/{mod,policy}.rs`: pure core (no serenity, I/O, clock, randomness).
`StatroleSettings::from_lookup(lookup)` reads the config; `plan(settings, facts, now)` returns
the grants and removals. Nothing is stored: no table, no file, no cache. The runtime is later.
## RULES
- Mode is fail-closed: `off` (default) plans nothing (`blocked = Off`), `shadow` returns the
  live plan with `shadow = true` (the runtime MUST NOT apply it; `Plan::applies()` is false),
  `live` returns it for real. Any other value or an unset key reads as `off`.
- A rule `ROLE=KIND:THRESHOLD:DAYS` makes a member hold the role exactly while it is met: grant
  when met and not held, remove when held and not met; no change means no skip entry.
- `messages` / `voice_minutes` are met at count >= threshold: 100 meets 100, 99 does not.
  `inactive` is met when `now - last_active_at >= DAYS * 86400`: exactly DAYS days is met,
  one second less is not. Counts come per window length (`WindowActivity.window_days`).
- Unknown is never inactive: a missing or unreadable count, conflicting duplicate window facts
  or `last_active_at = None` skip with `activity_unknown` (a holder keeps the role).
  `last_active_at > now` skips with `clock`. `last_run_at > now` blocks the whole run
  (`blocked = Clock`, nothing planned); equal is fine. Off wins over Clock.
- Member skips, first match wins: id 0 `invalid_member`, repeated id `duplicate_member`, bot
  `bot` (a bot is never touched), unknown role set `roles_unknown`.
- Role guards, first match wins, for grants AND removals (only when a change is wanted):
  missing/deleted/conflicting facts `not_exists`, `everyone`, `managed`, `at_or_above_bot`,
  `privileged`, `protected`, then `safeword_restricted` (role flag AND active safeword).
  Privileged or protected roles are never granted or removed; no exception list exists.
- Budget: changes are ordered by member id then role id; at most `STATROLE_MAX_CHANGES_PER_RUN`
  are returned, the rest are only counted in `deferred`. Skips do not use the budget.
- Total: no panic for any input (time uses i128, counts u64); no id, count, timestamp or text
  is in any `Debug`/`Display`; an error names the KEY and a code (`invalid`, `out_of_range`,
  `malformed`, `too_many`, `duplicate`), never the value.
## CONFIGURATION (not registered in KNOWN_KEYS: the wiring card does that)
`STATROLE_MODE` (off|shadow|live, default off), `STATROLE_MAX_CHANGES_PER_RUN` (default 20,
plain digits 1..=100) and `STATROLE_RULES` (default empty):
    ENTRY     = ROLE_ID '=' KIND ':' THRESHOLD ':' WINDOW_DAYS      entries joined by '|'
    KIND      = messages | voice_minutes | inactive
    ROLE_ID   = plain ASCII digits, no leading zero, not zero
    THRESHOLD = 1..=1000000 (messages, voice_minutes) or exactly 0 (inactive)
    WINDOW_DAYS = 1..=365
Spaces around fields are ignored. At most 10 entries (11 is `too_many`, checked first). One
malformed entry refuses the WHOLE key; a second entry for one role is `duplicate`. A blank key
takes its default. Exactly-at-limit values are accepted, one past is refused.
## TESTED
46 unit tests in `policy.rs`: RED `b377f2c` (39 of 45 failed against a stub) -> GREEN. Tables
with literal values, both sides of every boundary, a 10000-case seeded sweep against a naive
oracle, a 10000-case extreme-value sweep, 10k-char values and a redaction sentinel test.
MUTATIONS: 151 disposable mutants (every constant, comparison, guard and precedence swap) in
a copy outside the worktree: 144 killed, 7 equivalent survivors (see the card report).
## NOT DONE (what later cards must do)
Only `mod statroles;` was added to `main.rs`; nothing calls this module and
`#![allow(dead_code)]` in `mod.rs` is temporary. The wiring card must register the three keys
in KNOWN_KEYS and `config.example.toml`, count activity per distinct window length, supply
`last_active_at` (join time for a member who never spoke, else they are never inactive), pass
complete K03 privileged/protected facts and a trustworthy `last_run_at`, keep staff and safeword
roles protected, apply nothing in shadow, and handle `deferred` on the next run.
