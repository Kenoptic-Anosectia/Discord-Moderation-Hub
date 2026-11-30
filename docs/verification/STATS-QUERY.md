# STATS-QUERY - read-only aggregations over activity_daily (ST1b)

Card ST1b. `src/stats/query.rs` reads `activity_daily` after the real activity
migration (`activity::repository::Repository::migrate`). SELECT only. No Discord
types, no clock, no command, and nothing here is called from `main.rs`. The
table has no message-content column, and no type in this module has one.

## Rules a test enforces
- `parse_day` / `day_text`: strict `YYYY-MM-DD`, years 1970..=9999, real dates
  including leaps. Inverse on that range. Same day number as `chart::day_of`
  at midnight and at the last second of that day (table plus 10,000 seeded days).
- Inclusive range. `from > to` is `range_invalid`. Inclusive length above 366
  (`to - from > 365`, or a subtraction that overflows) is `range_too_large`.
- Guild 0 and user 0 are `invalid_id`. A second guild's rows do not appear.
- One row per day that has a stored row, channels summed with saturating `u64`
  add. A stored 0/0 row counts as a day. Days with no row are omitted.
- Rankings: messages desc, then voice_secs desc, then id ascending as a number.
  Channel limit clamps to 1..=10. Member limit clamps to 1..=25.
- A negative count, a non-integer count, or a stored day that fails `parse_day`
  is `corrupt_row` (the query errors; it does not return the other rows).
  `Debug` and `Display` are the code only.
- A missing table is `query_failed`. The SQLite message is not in the error.
- The tested calls leave `total_changes`, the row count, and the file bytes
  unchanged.

## Tests and RED evidence
24 unit tests. In-memory SQLite via the real activity migration, and one file
under `target/st1b-tests/`. RED commit `f4c808a`: 20 failed, 4 passed. The 4
passed because the stubs return empty and do not write (empty result, unchanged
fingerprint, unchanged file bytes, two empty calls equal). The failures were
empty results against the fixture, `None` instead of a day number, and `Ok`
where an error was required. The whole query suite, including 50,000 rows,
finished in 0.31s here; the test asserts the query portion is under 10s.
Mutations, each caught: guild predicate replaced with `?1 = ?1`
(`two_guilds_stay_isolated_in_every_function`); `day <=` changed to `day <`
(`range_edges_are_inclusive_and_the_outside_day_is_not`); id tie-break reversed
(`limit_clamps_and_tie_breaks_are_numeric`); `MAX_SPAN` 365 changed to 366
(`every_function_rejects_an_inverted_or_oversized_range`); an UPDATE added in
`member_daily` (`every_call_leaves_the_database_unchanged`, via `total_changes`
20 to 77). That no-op UPDATE did not move `PRAGMA data_version`.

## Config keys (the wiring card reads these; this module does not)
- `STATS_MODE`: `off` | `shadow` | `live`. Default `off`. Not read here. The
  wiring card must treat an unknown or absent value as off.
- `STATS_SERVER_CHANNEL_ID`: planned, not read here. Unset means no stats
  channel. A malformed id must refuse the key rather than drop the entry.

## NOT done
- No `/stats`, no slash registration, no `.env.example` edit, no `main.rs`
  call, no mode switch. ST2 builds the command on this layer.
- Does not migrate and does not write. Does not zero-fill a missing day
  (`chart::bucket_daily` does that).
- Quote-injection is not tested. Ids are `u64` and bound as parameters; the
  two-guild test is what shows isolation.
- A query window that cannot overlap a `YYYY-MM-DD` row returns empty after
  the range check. `i64::MIN` and `i64::MAX` are tested not to panic. A stored
  day outside 1970..=9999 is `corrupt_row` only if the text window selects it.
