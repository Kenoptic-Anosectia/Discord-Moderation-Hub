# STATS-HISTORY-POLICY - aggregate member history (ST3)

Card ST3, round 3. `src/stats_history/policy.rs` is a pure core: no serenity type, no clock read,
no I/O, no randomness. Time is an injected Unix second. Settings come from a lookup closure and the
helpers in `src/settings.rs`. Aggregate counts only. No member id, name, or message text is stored.
Ships off. `main.rs` only adds `mod stats_history;`.

## Rules a test enforces
- `STATSHIST_MODE` off|shadow|live, default off. Unknown mode is off and names
  the key. Blank is unset. Retention default 365, range 30..=1095. Emoji cap
  default 500, range 50..=2000, one pool. Default range 30, bounds 1..=365.
- A refused value names the key only. Leading zeros are accepted.
- Day is `at.div_euclid(86_400)`. 86_399 is day 0; -1 is day -1.
- Accepted calls keep N days ending at the newest stored day. The next older
  day is pruned. That anchor does not move backwards on a normal clock.
- A `now` step of exactly 4096 days is accepted. 4097 is `clock_future_jump` or
  `clock_backward_jump` and is not applied. A forward jump is never adopted,
  so a repeated spike cannot poison the anchor. A forward spike resets the backward counter.
- One or two backward observations beyond 4096 do not delete history. The
  third, if those clocks agree within 4096 days, adopts and drops days newer
  than `now + 1`. A day past `now + 1` is clamped.
- `series` length is the range clamped to 1..=retention, oldest first. A
  missing day is zeros with `members_end: None`. `summary` net is joins minus
  leaves. `avg_joins_x100` truncates and saturates. Ties take the smaller day.
- Opaque ids are 1..=32 bytes of ASCII alphanumeric or `_`, stored verbatim.
  Empty is `id_empty`. 33 bytes, or a 1 MB id, is `id_too_long`. Any other
  byte is `id_charset`. `off` returns the previous state and reports no fault.
- The cap evicts lowest count, then oldest first_seen, then smallest id, then
  emoji before sticker. The recorded id stays. `top` is count desc, id asc,
  at most min(n, 25), one kind. off records nothing. shadow is sticky. Debug
  prints counts and codes only. A sentinel id does not appear.

## Clock after a backward adopt
After a backward clock is adopted the anchor is the adopted (low) day, so the caller's real `now`
reads as `clock_future_jump` until it is within 4096 days of that anchor. Recovery needs the caller
to advance `now` in steps of at most 4096 days (or restart the state). Three agreeing `i64::MIN`
observations adopt an extreme clock that is terminal (no real clock ever recovers). Reproduced by
the reviewer: real clock day 5001 -> fault `clock_future_jump`, newest day stays 50, recovery only
via step to day 4000 then day 5001. Injected `now` is the only time source. Jumps above 4096 days
(~11.2 years) are faults, above max retention (1095), so a longer-than-retention downtime still
ages out. A longer outage is not adopted forward: that is the spike poison. One backward glitch
cannot delete newer days. The two ignored calls before adoption are not replayed, so a first-event
spike cannot wedge.

## Tests and RED evidence
RED `a0e7611`: `clock_recoverable_policy` failed because the spike deleted day 0 (None vs Some(1)).
`oracle_window_sweep` failed because joins fell from 31 to 1. `opaque_id_bounds`,
`extremes_do_not_panic`, and `cap_eviction_tie_breaks` failed because empty, 10k, and spaced ids
were stored. 12 other policy tests passed, including `seeded_sweep`. `oracle_window_sweep` folds a
plain Vec (not `series` or `get`) for the window and the cap eviction. Seed `0x57A7_0C10_5EED`.
Clocks are the test's own. Streams cross retention 30 and cap 50, and a backward step is checked
against that oracle.

## Mutations, each killed (exit 101)
forward `>` to `>=`, future jump ignored, adopt-on-first, never-adopt, and drop-newer removed:
`clock_recoverable_policy`. Charset off, length `>` to `>=`, and empty off: `opaque_id_bounds`.
Retention `>=` to `>`: `retention_boundary`. Eviction disabled: `oracle_window_sweep`.

## Judgment calls
- Jump bound is 4096 days, not the retention. Forward jumps never adopt.
  Backward adoption needs 3 agreeing observations. A within-bound backward
  clock still keeps newer points. A forward spike clears the backward count.
- Underscore is allowed so `SENTINEL_EMOJI_zz9` stays a valid id. Spaces are
  refused, not trimmed. Ids are not case-folded. Faults sit on the state and
  clear on the next successful record. Debug prints the code only.

## NOT done
- No charts, no runtime, no storage, no command. A later card wires this. An outage longer than
  4096 days does not age history until a `now` within 4096 days of the last accepted `now` arrives.
