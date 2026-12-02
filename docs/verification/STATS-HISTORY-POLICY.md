# STATS-HISTORY-POLICY - aggregate member history (ST3)

Card ST3. `src/stats_history/policy.rs` is a pure core: no serenity type, no
clock read, no I/O, no randomness. Time is an injected Unix second. Settings
come from a lookup closure and the helpers in `src/settings.rs`. Aggregate
counts only. No member id, name, or message text is stored. Ships off.
`main.rs` only adds `mod stats_history;`.

## Rules a test enforces
- `STATSHIST_MODE` off|shadow|live, default off. A present unknown mode is
  off and names the key. Blank is unset, not invalid.
- `STATSHIST_RETENTION_DAYS` default 365, range 30..=1095.
- `STATSHIST_EMOJI_CAP` default 500, range 50..=2000. One pool, both kinds.
- `STATSHIST_DEFAULT_RANGE_DAYS` default 30, range 1..=365.
- A refused value names the key only and falls back to the default. Leading
  zeros are accepted because `parse_duration_secs` accepts them.
- Day is `at.div_euclid(86_400)`. 86_399 is day 0; 86_400 is day 1; -1 and
  -86_400 are day -1; -86_401 is day -2.
- Retention keeps exactly N days ending at the newest stored day. The next
  older day is pruned. The anchor never moves backwards.
- A day past `now + 1` is clamped to that day. `now` is a parameter.
- `series` length is the range clamped to 1..=retention, oldest first.
  A missing day is zeros with `members_end: None`.
- `summary`: net is joins minus leaves. `avg_joins_x100` truncates (no
  float) and saturates at u32::MAX. Ties take the smaller day. Empty has
  no best day.
- The cap evicts the lowest count, then the oldest first_seen, then the
  smallest id, then emoji before sticker. The id being recorded stays.
- `top` is count desc, id asc, at most min(n, 25), one kind.
- off records nothing. shadow records and the mark is sticky.
- Debug prints counts and codes only. A sentinel emoji id does not appear.

## Tests and RED evidence
14 tests. RED commit `2425eea`: 0 passed, 14 failed. Stubs returned empty
defaults, so every assertion that expected a recorded count, a parsed mode,
or a non-empty series failed. The whole policy suite, including the 20_000
stream sweep (seed `0x57A7_0311_5EED`), finished in 0.23s here.

## Mutations, each killed
settings_table: defaults 365/500/30, bounds 30/1095, 50/2000, 1/365 (both
the accepted edge and one past), key string, unknown mode not named.
day_boundary: 86_400 to 86_399. retention_boundary: `>=` to `>` and the
window `sub(1)` to `sub(0)`. future_day: slack 1 to 0 and to 2.
gap_filling: series clamp 1 to 0, and a zero-filled `Some(0)`.
shadow_and_off: both off guards removed, both sticky marks cleared.
cap_eviction: count/age swapped, id before age, protect filter removed.
top_order: sort reversed, MAX_TOP 25 to 24 and to 26.
summary_arithmetic: tie picks the newest day, average rounds up.

## Judgment calls
- `record_join`, `record_leave`, and `record_member_total` take `now` and
  settings. The sketch omitted both. off, shadow, retention, and the
  now+1 clamp are per call. `record_use` already took settings.
- The retention anchor is the newest stored day, not a backwards `now`.
- Shadow is sticky. A later live record does not clear it.
- Summary joins and leaves are u64. Ids are not trimmed. `first_seen` stays
  at the first `at`.

## NOT done
- No charts, no runtime, no storage, no command. A later card wires this.
- Join and leave `saturating_add` is not executed up to u32::MAX.
- `series` `saturating_sub` is not reachable: any `now.div_euclid(86_400)`
  minus 1094 still fits in i64.
