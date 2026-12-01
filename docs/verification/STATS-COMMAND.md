# STATS-COMMAND - /stats me, user, and server as plain functions (ST2)

Card ST2. `src/stats/command.rs` and `src/stats/config.rs` turn the ST1b
queries into ephemeral text. No serenity type, no clock of its own, no slash
registration, and nothing here is called from `main.rs`.

## Rules a test enforces

- Off returns `feature_off` and does not query. Shadow prefixes `[shadow] `
  on the live text, including a foreign-guild refusal, and still only reads.
- Another guild, a missing home guild, or home guild 0 is `foreign_guild`
  and does not query. Off wins over a foreign guild. A zero guild, caller,
  or target is `invalid_id` and does not query.
- `stats_user` of someone else is `others_not_visible` unless the caller is
  staff or `STATS_OTHERS_VISIBLE_TO=everyone`. `Err` from the staff port is
  not staff. Self-lookup matches `me`. Channel visibility uses the caller.
- A denied channel is omitted. The visible top 5 is taken after that filter.
  The query is asked for 10 channels, which is the query's own cap.
- A requested span clamps to 1..=90, including 0, 91, and `u32::MAX`.
  An omitted span uses the config default (30 unless that key set another).
- No stored row is the line `no activity recorded`. A stored 0/0 row is a
  graph, not that line.
- An unknown user is `unknown member`. An unknown channel is
  `unknown channel`. A sentinel id's decimal, hex, and mention forms are
  absent from the reply, from `Debug` of the requests and the answer, and
  from `StatsError`.
- Each `StatsError` becomes `stats_unavailable (<code>)`. That sentence has
  no sqlite text. A missing table takes the same sentence.
- Reply text is at most 1,800 scalar values, cut on a char boundary. `@` and
  `<` in a name gain U+200B. A non-ASCII or control character becomes `?`.
- The voice sparkline is the daily total of seconds divided by 60. Counts
  go through `format_count`.
- A second guild's rows do not appear in me, user, or server. Row count,
  `total_changes`, and the file bytes are unchanged after the commands.
- Zero-fill is checked across 2024-02-29 and 2024-12-31. One thousand seeded
  fixtures match a naive recomputation, including a denied channel.

## Tests and RED evidence

36 tests in `stats::command` and `stats::config`. RED `fe05c39`:
`timeout 300 cargo test --locked --offline stats::` exited 101, 35 failed,
86 passed. The passes are the existing chart and query tests plus
`hand_glyphs_match_the_chart_function` (the fixture glyphs against
`chart::sparkline`). Failures were `STUB` against the fixture text,
`Live` / `Everyone` / `7` against the config defaults, and ephemeral false.

## Config keys (the wiring card reads these; this module does not read env)

- `STATS_MODE`: `off` | `shadow` | `live`. Default `off`. Absent or
  unrecognised is off. A present typo names the key and is not stored.
- `STATS_OTHERS_VISIBLE_TO`: `staff` (default) | `everyone`. Anything else
  is staff and names the key. That refusal does not switch the mode off.
- `STATS_DEFAULT_DAYS`: default 30, accepted range 1..=90. A bad present
  value is 30 and names the key. That refusal does not switch the mode off.
A refused value is not kept. `Debug` of the settings shows the key name.

## NOT done

- No `/stats` registration, no `plan_features` entry, no `.env.example`
  edit, no `main.rs` call, no mode switch. Wiring is a later card.
- The named channel list is the query's top 10 after the view filter, then
  5. A channel past that 10 is not in the list. Headline totals still count
  a channel the caller cannot see; only the named list drops it.
- Does not write. Does not read `STATS_SERVER_CHANNEL_ID`. Home guild is an
  argument, not a `STATS_*` key.
