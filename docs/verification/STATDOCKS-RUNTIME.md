# STATDOCKS-RUNTIME - cache-only facts adapter and one pure shadow tick (uncalled)

Card W8-SD-A, `src/statdocks/runtime.rs` (+ one `pub mod runtime;` line in
`src/statdocks/mod.rs`). Data half of a later runtime: no caller, no wiring, no port.

## WHAT IT DOES

- `home_facts(snapshot, home, now) -> HomeFacts` turns a plain `CacheSnapshot` (what a cache
  holds about its guilds) into the `policy::Facts` of ONE home guild: members, humans, bots,
  role counts, boosts, channels, plus the injected `now`.
- `tick(state, snapshot, home, now, settings) -> TickOutcome` reads the home facts and threads
  the `ShadowState` through `shadow::simulate`. It decides nothing itself: the interval, the
  hourly budget, the backoff and the skip-unknown rule stay the policy's.

## RULES

- CACHE ONLY. The input is a plain value. No serenity type, no HTTP, no clock, no file, no
  environment read. The module adds no `KEY_*` constant and reads no setting.
- UNKNOWN IS `None`, NEVER ZERO. A count the cache does not hold is `None`; a known zero is
  `Some(0)`. The default `CachedGuild` is unavailable and empty, so half-built input claims
  nothing.
- HOME ONLY. A foreign guild in the snapshot never reaches the facts. Home id `0`, no entry,
  an entry marked unavailable, or two entries for the home id all yield facts with every
  count `None` (`HomeStatus` `missing` / `unavailable` / `ambiguous`).
- COMPLETE MEMBER CACHE. `member_total` is the reported count. Humans, bots and every role
  count are known only when the cache holds exactly as many members as reported
  (`cached_members == member_count`); one short or one over drops them to `None`.
- BOTS CANNOT EXCEED MEMBERS. `humans = member_count - cached_bots` is checked; more bots than
  members is a stale cache and gives `None` for both, never a wrapped number.
- ROLES. A role listed twice is `None`, even when both entries agree. The policy caps the map
  at 64 roles; the roles are taken in id order, so the survivors do not depend on input order.
- OFF / LIVE. `tick` does not read the cache unless the mode is `shadow`. The memory is
  handed back whole (not advanced), the report carries no counts, and `home` is `not_read`.
- PURE. The memory passed in is never changed; the same inputs give the same outcome.
- PRIVACY. `Debug`/`Display` of every type print stable codes, flags and item counts only: no
  id, no count value, no name, no template. The output of a tick is the policy's redacted
  `ShadowReport` plus the `HomeStatus` code (`complete`, `partial`, `unavailable`, `missing`,
  `ambiguous`, `not_read`).

## TESTED

26 unit tests in `runtime.rs`, all against the REAL `policy` and `shadow` code with synthetic
data only. RED `1f96e49` (26 of 26 failed, stubs panic) -> GREEN is the next commit.
Fixtures: a two-guild cache (home and foreign, both orders), a partial cache (one member short,
one over, member count unknown, bot count unknown), an unavailable guild, a missing and a
doubly listed home, 65 roles in both orders, `u64::MAX` counts and `i64` extreme times. The
tick tests compare the whole memory with `simulate` over hand-built facts, so a wrong value
changes the stored name and fails; they also pin skip-unknown, the hourly budget window edge
(3599 s held, 3600 s served), and that off/live return a seeded memory unchanged. A sentinel
test checks that no id, role id, count or template reaches any `Debug`/`Display` output.

MUTATIONS: 35 single-line mutants of `runtime.rs` (guards, comparison boundaries, field swaps,
unknown-to-zero, leak-in-Debug, injected-time dropped, wrong status), each run against the
`statdocks::runtime` tests in a copy outside the worktree: 35 killed, 0 survived, 0 compile
errors, 0 not applied.

## KNOWN LIMITS

- The snapshot is a plain model of a cache; nothing builds it from a real cache yet, so the
  mapping from a real cache to `CachedGuild` is untested here.
- A countdown dock needs no count, so it still simulates when the home guild is unreadable.
- The Discord rename rate limit is not verified here (see `STATDOCKS-POLICY.md`).

## NOT DONE

No runtime, scheduler, task, Discord call, command, persistence, key registration or
`config.example.toml` / `keys.rs` change. Nothing calls this module.
