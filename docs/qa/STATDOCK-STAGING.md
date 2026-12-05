# STATDOCK-STAGING - synthetic staging scenario table for the landed SD1 policy

Base: `9cdaf86b406788e91eaa8123bdef046702d5295c` (branch `wt/skynet-sd-guide`).
Subject: the **already-landed** SD1 pure policy, `src/statdocks/policy.rs`
(landed as `aef7859` "Integrate SD1 (approved ede2363)"), documented in
`docs/verification/STATDOCKS-POLICY.md`.

This file is a **staging fixture table**: it states, for a fixed synthetic scenario, exactly how
many renames the SD1 planner is expected to produce, at which timestamps, and which docks are
expected to be skipped. Every number below was produced by running the **real production
`plan` / `record_applied` / `record_failed` functions** of `src/statdocks/policy.rs` against
offline synthetic facts, not by reading the code and counting by hand.

## SCOPE - what this document is and is not

**In scope.** The SD1 decision core only: `src/statdocks/{mod,policy}.rs` at the base above.
It is a pure module: no serenity types, no I/O, no clock read, no randomness
(`src/statdocks/mod.rs:1-9`, `src/statdocks/policy.rs:1-19`). The caller passes `now` in the
facts and every id in with the facts and the settings.

**Out of scope, deliberately.**

- **SD2 (the shadow simulation adapter) is NOT part of this document.** SD2 exists only on the
  unapproved side branch `wt/skynet-w7-sd2-sh`, where it adds a shadow module beside
  `src/statdocks/policy.rs` and a shadow verification document beside
  `docs/verification/STATDOCKS-POLICY.md`. **Neither file exists at this base**, so neither is
  cited here: SD2 is not an ancestor of the base, it is not on `main`, and it has **no
  approval**. Nothing in this document presumes its approval, describes its API or depends on
  it. If SD2 is later approved and landed, this table still holds: the SD1 planner is the thing
  that decides the counts, and SD2 only delegates to it.
- **No runtime, no Discord call, no command registration, no persistence, no `.env`,
  no `src/config.rs` / `src/features.rs` change.** `src/main.rs:33` holds `mod statdocks;` and
  **nothing calls it**. There is no production caller of this module at the base
  (`src/statdocks/mod.rs:8-10`; `docs/verification/STATDOCKS-POLICY.md:62-70`).
- **No live rename.** See "SIMULATION vs LIVE" below.

## SIMULATION vs LIVE - the distinction this table depends on

This is the single most important line in the document, because the two paths look identical in
the planner's output and behave completely differently in production.

| | **SIMULATION (this table)** | **LIVE rename (not built, not run here)** |
| --- | --- | --- |
| What is produced | `Vec<Update>` returned by `plan()` (`src/statdocks/policy.rs:849`) | A Discord API `PATCH` on the voice channel |
| Does the channel name change? | **No.** No network call exists in the module. | Yes. |
| What must be recorded afterwards | `record_applied(state, channel, &new_name, at)` - the **simulated** rename (`src/statdocks/policy.rs:905`) | `record_applied` for a real rename |
| `Update::shadow` flag | `true` in `shadow` mode; the runtime **must not apply** it (`src/statdocks/policy.rs:819-826`) | `false` in `live` mode |
| Effect on the interval / hourly budget | **Yes - it consumes both.** This is what makes the simulation meaningful (`docs/verification/STATDOCKS-POLICY.md:66-70`). | Yes. |

**Consequence for the staging run.** Every count in this table is a count of *planned* renames.
A planned rename is a **decision**, not an action. Two different things can therefore both be
true at the same time, and the staging operator must not confuse them:

- "**6 renames were planned** in the hour" does **not** mean "6 channel names changed".
- "**0 renames were planned**" is always safe to read literally: it means the planner declined to
  act, so nothing happened, and no budget was spent.

The budget is spent by `record_applied`, not by `plan`. `plan` is pure and returns the input state
unchanged (`src/statdocks/policy.rs:850`, verified by
`the_plan_never_changes_the_state_it_was_given`, `src/statdocks/policy.rs:1644`). So in this
table, the **"budget spent"** column counts state that was explicitly folded in by
`record_applied`, which is exactly what a staging runtime must do - and what a shadow runtime
must do for the *simulated* rename, or the interval never starts and the budget is never spent
(`docs/verification/STATDOCKS-POLICY.md:66-70`).

## THE SYNTHETIC SCENARIO (fixed inputs)

All inputs below are **offline synthetic**. No real `.env`, no production DB, no network.

- **Epoch base `T0 = 1_800_000_000`** (the same constant the SD1 tests use,
  `src/statdocks/policy.rs:1032`). Every timestamp in this document is `T0 + <delta>`.
- **Docks** (synthetic channel ids, never real ids):
  - `111=members:A {n}` - guild member total, bots included
  - `222=members:B {n}` - same kind, different channel
  - `333=members:C {n}` - same kind, third channel
  - `444=role:444:R {n}` - members holding role 444
  - `666=boosts:Bo {n}` - guild boost count
  - `777=channels:C {n}` - guild channel count
- **Settings** unless a row says otherwise: `STATDOCK_MODE=live`,
  `STATDOCK_INTERVAL_SECS=900` (the default, `src/statdocks/policy.rs:53`),
  `STATDOCK_ROUNDING=exact`, `STATDOCK_MAX_RENAMES_PER_HOUR=2` where a budget is under test.
- **Facts** (synthetic): `member_total=1000`, `human_total=900`, `bot_total=100`,
  `role_counts={444: Some(40)}`, `boost_count=7`, `channel_count=50`.
- **Unavailable counts** are `None`, never `0`
  (`src/statdocks/policy.rs:639-659`, `docs/verification/STATDOCKS-POLICY.md:19`).

## SCENARIO TABLE - expected planned rename counts

### S1 - Interval boundary (one dock, interval 900 s)

One dock `111`, renamed once at `T0` to `M 1000`. The member count then changes to `1001`, so the
rendered name differs and the only remaining gate is the interval.

| Timestamp | Expected planned renames | Channel | Expected name | Why |
| --- | ---: | --- | --- | --- |
| `T0+0` | **0** | - | - | Interval not elapsed (`T0 - T0 = 0 < 900`). |
| `T0+1` | **0** | - | - | `1 < 900`. |
| `T0+899` | **0** | - | - | `899 < 900` - **one second early is refused**. |
| `T0+900` | **1** | 111 | `M 1001` | **Exactly at the interval is allowed.** |
| `T0+901` | **1** | 111 | `M 1001` | Interval elapsed; name still differs. |
| `T0+1800` | **1** | 111 | `M 1001` | Interval elapsed; name still differs. |

**Code:** the interval gate is `facts.now.saturating_sub(at) < interval` -> skip
(`src/statdocks/policy.rs:872-877`); the interval is
`settings.effective_interval_secs()` (`src/statdocks/policy.rs:403-405`).
**Test:** `exactly_at_the_interval_is_allowed_and_one_second_earlier_is_refused`,
`src/statdocks/policy.rs:1436`.

### S2 - Interval floor (600 s)

One dock `111`, renamed at `T0`, count changes to `1001`. The interval is configured at exactly
the floor.

| Timestamp | Expected planned renames | Channel | Expected name | Why |
| --- | ---: | --- | --- | --- |
| `T0+599` | **0** | - | - | `599 < 600`. |
| `T0+600` | **1** | 111 | `M 1001` | Exactly at the floor. |

**Code:** `MIN_INTERVAL_SECS = 600` (`src/statdocks/policy.rs:59`); the floor wins even for a
hand-built settings value (`src/statdocks/policy.rs:403-405`).
**Test:** `the_floor_wins_even_when_the_settings_were_built_by_hand`,
`src/statdocks/policy.rs:1450`.

### S3 - Hourly budget boundary (budget 2, three docks)

Docks `111`, `222`, `333`. At `T0` the count is `2`, so all three want the name `... 2`. The
first plan serves two of them and **the runtime records both as applied** (`record_applied`).
The count has become `3` by `T0+3600`, so every dock's rendered name differs from the name it
last wore and only the interval and the budget decide. **The runtime records every rename it
applies, including the two of `T0+3600`** - the row at `T0+3601` below depends on that.

| Timestamp | Expected planned renames | Channels (in order) | Expected names | Budget spent in window | Why |
| --- | ---: | --- | --- | ---: | --- |
| `T0+0` | **2** | 111, 222 | `A 2`, `B 2` | 2 | Budget 2, two docks want a rename. |
| `T0+60` | **0** | - | - | 2 | Budget exhausted; the third dock waits. |
| `T0+899` | **0** | - | - | 2 | Budget exhausted. |
| `T0+900` | **0** | - | - | 2 | The interval elapsed for 111 and 222, **but the budget of the hour is still spent**. The third dock waits for the budget too. |
| `T0+3599` | **0** | - | - | 2 | **One second before the window ends the budget is still spent.** |
| `T0+3600` | **2** | 333, 111 | `C 3`, `A 3` | 2 | The window ended; the third dock is served - **it was not dropped**. |
| `T0+3601` | **0** | - | - | 2 | The two renames of `T0+3600` are **1 s old and therefore still inside the window** (`3601 - 3600 = 1 < 3600`), so the budget of the hour is spent again and nothing is planned. |

**Why `T0+3601` is 0 and not 2.** The window filter is `now - rename_at < RENAME_WINDOW_SECS`
(`src/statdocks/policy.rs:83`, `src/statdocks/policy.rs:761-766`). A rename made at `T0+3600`
leaves the window only at `T0+7200`, so at `T0+3601` the two renames of `T0+3600` still count
against the budget of 2 and the room is 0. The value `2` would only appear for a runtime that
renames **without** calling `record_applied`; that runtime is forbidden by this document
(the preamble above and the limitation list), so `0` is the value to expect. This is the same
shape as S10, where the tick after a pair of renames is `0` (`T0+3900`).

**Code:** the window is `now - rename_at < RENAME_WINDOW_SECS` where `RENAME_WINDOW_SECS = 3600`
(`src/statdocks/policy.rs:83`, `src/statdocks/policy.rs:761-766`); the room is
`max_renames_per_hour - renames_in_window(now)` and the plan takes `room` updates
(`src/statdocks/policy.rs:887-897`).
**Test:** `the_hourly_budget_holds_the_rest_back_and_never_drops_them`,
`src/statdocks/policy.rs:1489`; and `the_budget_window_ends_exactly_one_hour_after_the_rename`,
`src/statdocks/policy.rs:1598`.

### S4 - Hourly budget boundary, single dock (budget 1)

One dock `111`, renamed at `T0` to `A 1`; the count then changes to `2`.

| Timestamp | Expected planned renames | Channel | Expected name | Why |
| --- | ---: | --- | --- | --- |
| `T0+0` | **0** | - | - | The rename of the hour still counts. |
| `T0+3599` | **0** | - | - | **One second before the window ends the rename still counts.** |
| `T0+3600` | **1** | 111 | `A 2` | The window ends exactly 3600 s after the rename it counts. |

**Code:** `src/statdocks/policy.rs:761-766`. **Test:**
`the_budget_window_ends_exactly_one_hour_after_the_rename`, `src/statdocks/policy.rs:1598`.

### S5 - Repeated observations (the name does not change)

One dock `111`, renamed at `T0` to `M 1000`. The count **stays** `1000` and the clock advances.

| Timestamp | Expected planned renames | Why |
| --- | ---: | --- |
| `T0+0` | **0** | The rendered name equals the name last recorded as applied. |
| `T0+1` | **0** | Name unchanged. |
| `T0+900` | **0** | The interval elapsed, but the name is identical - **an unchanged name is never renamed again**. |
| `T0+1800` | **0** | Name unchanged. |
| `T0+3600` | **0** | Name unchanged. |
| `T0+7200` | **0** | Name unchanged. |

**Code:** the "unchanged" gate is `last == name` -> skip (`src/statdocks/policy.rs:864-871`).
**Test:** `an_unchanged_name_is_never_renamed_again`, `src/statdocks/policy.rs:1465`.

### S6 - Unavailable counts (`None`)

Docks `111` (members), `222` (humans), `333` (role 444), `444` (boosts).

| Facts state | Expected planned renames | Channels | Expected names | Why |
| --- | ---: | --- | --- | --- |
| **Every count unavailable** | **0** | - | - | Every dock is skipped. |
| **Only `member_total` unavailable** | **3** | 222, 333, 444 | `H 900`, `R 40`, `Bo 7` | Dock 111 is **skipped**; the other three are served. All three were never renamed, so they sort by channel id (S9). |
| `member_total = Some(0)` (a **real** zero) | **4** | 111, 222, 333, 444 | `M 0`, `H 900`, `R 40`, `Bo 7` | A real zero is rendered as `M 0`. **This is not the same as an unavailable count.** |
| All facts default (empty `Facts`) | **0** | - | - | No fact means no dock. |

**Code:** every count is `Option<u64>` and a missing one is skipped, never written as zero
(`src/statdocks/policy.rs:639-659`, `src/statdocks/policy.rs:938-949`); a role the runtime could not read is `None` and reads as missing (`src/statdocks/policy.rs:581-629`).
**Tests:** `a_missing_fact_skips_its_dock_and_is_never_written_as_zero`,
`src/statdocks/policy.rs:1409`; `empty_facts_plan_nothing`, `src/statdocks/policy.rs:1424`.

> **Staging operator note.** `M 0` and a skipped dock look alike in a log that prints only a
> count. The staging harness must record **both** the planned count and the skipped-dock count
> per tick, or an outage (every count unreadable) is indistinguishable from a quiet guild.

### S7 - Failure backoff and the failure budget rule

One dock `111`; `record_failed(state, 111, T0)` marks a failed rename.

| Timestamp | Expected planned renames | Channel | Expected name | Why |
| --- | ---: | --- | --- | --- |
| `T0+0` | **0** | - | - | Backoff holds. |
| `T0+1799` | **0** | - | - | `1799 < 1800` (twice the 900 s interval). |
| `T0+1800` | **1** | 111 | `M 5` | Exactly at twice the interval. |

And, with budget 1 and docks `111` (failed) and `222`:

| Facts state | Expected planned renames | Channels | Why |
| --- | ---: | --- | --- |
| `111` failed at `T0`, count `2`, at `T0+1799` | **1** | 222 | **A failed rename costs no budget.** The budget of 1 is still free for dock 222. |

**Code:** the backoff is `min(interval * 2, MAX_BACKOFF_SECS=86400)`
(`src/statdocks/policy.rs:85-87`, `src/statdocks/policy.rs:931-935`), the gate is
`now - failed_at < backoff` -> skip (`src/statdocks/policy.rs:878-883`); `record_failed` pushes
**no** rename record (`src/statdocks/policy.rs:922-928`), and only `record_applied` pushes one
(`src/statdocks/policy.rs:911`).
**Tests:** `a_failed_rename_backs_off_for_twice_the_interval`, `src/statdocks/policy.rs:1536`;
`a_failed_rename_costs_no_budget`, `src/statdocks/policy.rs:1550`;
`the_backoff_after_a_failure_is_capped_at_a_day`, `src/statdocks/policy.rs:1582`.

### S8 - Mode: off / shadow / live

One dock `111`, count `1000`.

| `STATDOCK_MODE` | Expected planned renames | `Update::shadow` | Expected name | Meaning |
| --- | ---: | --- | --- | --- |
| `off` (also: unset, blank, or any unknown token) | **0** | - | - | Nothing is planned at all. |
| `shadow` | **1** | `true` | `M 1000` | **Simulated. The runtime must NOT apply this to Discord.** |
| `live` | **1** | `false` | `M 1000` | A real rename would be planned. |

**Code:** `plan` returns early with no updates when the mode is off
(`src/statdocks/policy.rs:851-853`); the shadow flag is set from the mode
(`src/statdocks/policy.rs:889-896`); an unknown mode reads as `off`
(`src/statdocks/policy.rs:349-354`, `docs/verification/STATDOCKS-POLICY.md:6-7`).
**Test:** `off_plans_nothing_and_shadow_marks_every_update`, `src/statdocks/policy.rs:1628`.

### S9 - Ordering of the docks that get a turn

Docks `111`, `222`, `333`. `111` was renamed at `T0-7200`, `222` at `T0-3600`, `333` never.

| Expected planned renames | Channels (in order) | Expected names | Why |
| ---: | --- | --- | --- |
| **3** | 333, 111, 222 | `C 2`, `A 2`, `B 2` | Never renamed first, then the **oldest** rename, ties by channel id. |

**Code:** the sort key is `(last_at.unwrap_or(i64::MIN), channel_id)` ascending
(`src/statdocks/policy.rs:884-886`).
**Test:** `the_docks_are_served_in_the_documented_order`, `src/statdocks/policy.rs:1474`.

### S10 - Full multi-tick timeline (budget 2, interval 900, three docks)

Docks `111`, `222`, `333`. A tick runs every 300 s from `T0` to `T0+7200`. The count changes by
one on every tick, so the rendered name differs at every tick and only the interval and the
budget decide.

| Timestamp | Expected planned renames | Channels (in order) | Expected names | Budget spent in window |
| --- | ---: | --- | --- | ---: |
| `T0+0` | **2** | 111, 222 | `A 1000`, `B 1000` | 2 |
| `T0+300` | **0** | - | - | 2 |
| `T0+600` | **0** | - | - | 2 |
| `T0+900` | **0** | - | - | 2 |
| `T0+1200` | **0** | - | - | 2 |
| `T0+1500` | **0** | - | - | 2 |
| `T0+1800` | **0** | - | - | 2 |
| `T0+2100` | **0** | - | - | 2 |
| `T0+2400` | **0** | - | - | 2 |
| `T0+2700` | **0** | - | - | 2 |
| `T0+3000` | **0** | - | - | 2 |
| `T0+3300` | **0** | - | - | 2 |
| `T0+3600` | **2** | 333, 111 | `C 1012`, `A 1012` | 2 |
| `T0+3900` | **0** | - | - | 2 |
| `T0+4200` | **0** | - | - | 2 |
| `T0+4500` | **0** | - | - | 2 |
| `T0+4800` | **0** | - | - | 2 |
| `T0+5100` | **0** | - | - | 2 |
| `T0+5400` | **0** | - | - | 2 |
| `T0+5700` | **0** | - | - | 2 |
| `T0+6000` | **0** | - | - | 2 |
| `T0+6300` | **0** | - | - | 2 |
| `T0+6600` | **0** | - | - | 2 |
| `T0+6900` | **0** | - | - | 2 |
| `T0+7200` | **2** | 222, 111 | `B 1024`, `A 1024` | 2 |

**Total over the whole timeline: 6 planned renames in 2 hours.**

**Why the order changes at `T0+7200` (the one non-obvious row).** The order follows
`(last_at, channel_id)`, and `last_at` moves as renames are applied:

| Dock | `last_at` before `T0+7200` | `last_at` before `T0+3600` |
| --- | --- | --- |
| 111 | `T0+0` | `T0-7200` (renamed long ago) |
| 222 | `T0+0` | `T0-3600` |
| 333 | `T0+3600` | never renamed -> `i64::MIN` |

At `T0+3600`, dock 333 has never been renamed, so it sorts **first**; then 111, then 222.
At `T0+7200`, dock 333 was renamed at `T0+3600`, so dock 222 (`last_at = T0`) is now the
**oldest** and goes first; 111 and 333 then tie at `T0+3600` and the channel id breaks the tie
(111 before 333), so the budget of 2 serves 222 and then 111. This is the documented
"oldest first, ties by channel id" rule (`src/statdocks/policy.rs:884-886`) working over a
multi-tick run, not a special case.

**Note the interaction with the interval.** Dock 222 was renamed at `T0` and is renamed again at
`T0+7200`, not at `T0+900`: the *budget* was the binding constraint at `T0+900`, and the rename
then happened as soon as the budget allowed it (3600 s after the last rename it counts). The
interval is a **floor**, not a schedule.

### S11 - Count rendering (exact and compact)

| Rounding | Count | Expected rendered text | Note |
| --- | ---: | --- | --- |
| exact | 0 | `0` | Plain digits. |
| exact | 10 000 | `10000` | Exact is never shortened. |
| exact | 1 000 000 | `1000000` | Plain digits. |
| compact | 0 | `0` | Below the threshold the plain digits are kept. |
| compact | 9 999 | `9999` | Last value before the short form. |
| compact | 10 000 | `10.0k` | Short form starts here. |
| compact | 12 345 | `12.3k` | The fraction is **truncated**, never rounded. |
| compact | 999 999 | `999.9k` | Last value before millions. |
| compact | 1 000 000 | `1.0m` | Millions start here. |
| compact | 1 234 567 | `1.2m` | Truncated. |

**Code:** `COMPACT_THRESHOLD = 10_000`, `COMPACT_MILLION = 1_000_000`
(`src/statdocks/policy.rs:90-91`); the fraction is truncated
(`src/statdocks/policy.rs:963-975`).
**Tests:** `the_compact_form_starts_above_9999_and_switches_to_millions`,
`src/statdocks/policy.rs:1314`; `the_exact_form_is_the_plain_digits`,
`src/statdocks/policy.rs:1338`.

### S12 - Every dock kind renders its own count

Docks `111` (members), `222` (humans), `333` (bots), `444` (role 444), `666` (boosts),
`777` (channels), with the synthetic facts of S1.

| Expected planned renames | Expected names (in order) |
| ---: | --- |
| **6** | `M 1000`, `H 900`, `B 100`, `R 40`, `Bo 7`, `C 50` |

**Code:** `src/statdocks/policy.rs:938-949`. **Test:** `every_kind_renders_its_own_count`,
`src/statdocks/policy.rs:1299`.

### S13 - Countdown rendering

One dock `111=countdown:<target>:{n}` with `target = T0 + 100000`.

| Timestamp | Expected rendered text | Note |
| --- | --- | --- |
| `T0+59` | `1d 3h 45m` | 99 941 s left. |
| `T0+60` | `1d 3h 45m` | 99 940 s left -> the minute count has not turned over yet. |
| `T0+3599` | `1d 2h 46m` | |
| `T0+3600` | `1d 2h 46m` | |
| `T0+100000` | `0` | **Exactly at the target.** |
| `T0+100001` | `ended` | **After the target.** |

**Code:** `countdown_text` (`src/statdocks/policy.rs:979-991`); the day count is clamped at 9999
(`src/statdocks/policy.rs:102`, `src/statdocks/policy.rs:987`).
**Tests:** `a_countdown_renders_days_hours_and_minutes_then_zero_then_ended`,
`src/statdocks/policy.rs:1349`; `a_countdown_is_clamped_and_never_overflows`,
`src/statdocks/policy.rs:1374`.

## EXPECTATION-TO-CODE TRACE (summary)

| Scenario | Behaviour | Code (`src/statdocks/policy.rs`) | Existing test (all run, all passing) |
| --- | --- | --- | --- |
| S1 | Interval: exactly at it allowed, one second earlier refused | `src/statdocks/policy.rs:872-877`, `src/statdocks/policy.rs:403-405` | `exactly_at_the_interval_is_allowed_and_one_second_earlier_is_refused` (`src/statdocks/policy.rs:1436`) |
| S2 | Interval floor 600 s wins even for hand-built settings | `src/statdocks/policy.rs:59`, `src/statdocks/policy.rs:403-405` | `the_floor_wins_even_when_the_settings_were_built_by_hand` (`src/statdocks/policy.rs:1450`) |
| S3 | Hourly budget holds the rest back, never drops them | `src/statdocks/policy.rs:761-766`, `src/statdocks/policy.rs:887-897` | `the_hourly_budget_holds_the_rest_back_and_never_drops_them` (`src/statdocks/policy.rs:1489`) |
| S4 | Budget window ends exactly 3600 s after the rename | `src/statdocks/policy.rs:761-766` | `the_budget_window_ends_exactly_one_hour_after_the_rename` (`src/statdocks/policy.rs:1598`) |
| S5 | Repeated observations: an unchanged name is never renamed | `src/statdocks/policy.rs:864-871` | `an_unchanged_name_is_never_renamed_again` (`src/statdocks/policy.rs:1465`) |
| S6 | Unavailable counts are skipped, never written as 0 | `src/statdocks/policy.rs:639-659`, `src/statdocks/policy.rs:938-949` | `a_missing_fact_skips_its_dock_and_is_never_written_as_zero` (`src/statdocks/policy.rs:1409`), `empty_facts_plan_nothing` (`src/statdocks/policy.rs:1424`) |
| S7 | Failure backoff 2x interval; a failure costs no budget | `src/statdocks/policy.rs:878-883`, `src/statdocks/policy.rs:922-935` | `a_failed_rename_backs_off_for_twice_the_interval` (`src/statdocks/policy.rs:1536`), `a_failed_rename_costs_no_budget` (`src/statdocks/policy.rs:1550`) |
| S8 | off / shadow / live | `src/statdocks/policy.rs:349-354`, `src/statdocks/policy.rs:851-853`, `src/statdocks/policy.rs:889-896` | `off_plans_nothing_and_shadow_marks_every_update` (`src/statdocks/policy.rs:1628`) |
| S9 | Order: never-renamed first, then oldest, ties by channel id | `src/statdocks/policy.rs:884-886` | `the_docks_are_served_in_the_documented_order` (`src/statdocks/policy.rs:1474`) |
| S10 | Multi-tick timeline | `src/statdocks/policy.rs:849-899` | `the_hourly_budget_holds_the_rest_back_and_never_drops_them` (`src/statdocks/policy.rs:1489`), `the_seeded_sweep_holds_every_invariant` (`src/statdocks/policy.rs:1760`) |
| S11 | exact / compact rendering, truncated fraction | `src/statdocks/policy.rs:90-91`, `src/statdocks/policy.rs:963-975` | `the_compact_form_starts_above_9999_and_switches_to_millions` (`src/statdocks/policy.rs:1314`), `the_exact_form_is_the_plain_digits` (`src/statdocks/policy.rs:1338`) |
| S12 | Every dock kind renders its own count | `src/statdocks/policy.rs:938-949` | `every_kind_renders_its_own_count` (`src/statdocks/policy.rs:1299`) |
| S13 | Countdown: days/hours/minutes, `0`, `ended` | `src/statdocks/policy.rs:979-991` | `a_countdown_renders_days_hours_and_minutes_then_zero_then_ended` (`src/statdocks/policy.rs:1349`), `a_countdown_is_clamped_and_never_overflows` (`src/statdocks/policy.rs:1374`) |

Every line reference above is `src/statdocks/policy.rs` **at the base
`9cdaf86b406788e91eaa8123bdef046702d5295c`**. `docs/verification/STATDOCKS-POLICY.md` holds the
same rules in prose.

## VERIFICATION - commands actually run

Windows 11, rustc/cargo **1.99.1**. Fresh isolated target directory
(`CARGO_TARGET_DIR` outside the repository), `CARGO_BUILD_JOBS=2`, offline and locked
throughout. No network, no `.env`, no production DB, no bot startup, no command registration.

| Command | Exit | Observed result |
| --- | ---: | --- |
| `cargo fmt --all -- --check` | 0 | No formatting diffs. |
| `cargo check --locked --offline` | 0 | Compilation check passed; no lockfile change (`git status --porcelain Cargo.lock Cargo.toml` empty). |
| `cargo test --locked --offline --bin discord-moderation-hub statdocks::policy::tests` | 0 | **39 passed**, 0 failed, 0 ignored (3667 filtered out). The full SD1 unit suite. |
| `cargo test --locked --offline --bin discord-moderation-hub statdocks::policy::tests -- --exact <the 16 tests named in the trace table>` | 0 | **16 passed**, 0 failed. Every test this document names. |
| `cargo test --locked --offline --bin discord-moderation-hub statdocks::policy::tests -- --exact <the 2 tests named outside the trace table>` | 0 | **2 passed**, 0 failed: `the_plan_never_changes_the_state_it_was_given`, `no_id_count_or_name_reaches_a_debug_or_display_output`. |
| `cargo clippy --locked --offline --all-targets -- -D deprecated -D clippy::result_large_err -D clippy::type_complexity` | 0 | Finished clean. |
| `cargo clippy --locked --offline --all-targets -- -D warnings` | 0 | Finished clean. |
| `python tools/check_architecture_refs.py --doc docs/qa/STATDOCK-STAGING.md` | 0 | **Zero findings.** Every file reference and every line range in this document resolves against the repository at the base. |

### The RED -> GREEN record (reproduced, not quoted)

The SD1 policy doc claims a RED of "27 of 31 fail" at `3e1955b`
(`docs/verification/STATDOCKS-POLICY.md:51-52`). That claim was **reproduced by execution**, not
taken on trust: commit `3e1955bc78f4a1dce057ad55abe06fad8a5a5968` was checked out into a
throwaway detached worktree in the scratch directory and the SD1 suite was run there.

- **RED** (`3e1955b`): `cargo test --locked --offline --bin discord-moderation-hub statdocks::policy::tests`
  -> **4 passed; 27 failed** (3139 filtered out). This matches the documented "27 of 31 fail".
- **GREEN** (base `9cdaf86`): the same command -> **39 passed; 0 failed**.

The throwaway worktree was removed afterwards; the repository working tree was verified clean
(`git status --porcelain` empty) and the two Cargo manifest files at the repository root
(Cargo.toml and Cargo.lock) were never modified.

### How the scenario numbers were produced

The counts in S1-S13 were **executed, not estimated**. A temporary probe module was appended to
`src/statdocks/policy.rs`, drove the **real production** `plan` / `record_applied` /
`record_failed` functions over the synthetic scenario above, and printed the planned counts,
channels, names and window occupancy at each timestamp. The probe was then **removed** and the
file restored byte-for-byte; `git status --porcelain` and `git diff --stat` were both empty
afterwards, and the final tree contains **only this document** as a change.

The probe output is the evidence for every "Expected planned renames" cell in this document.
Where this document and the probe could have disagreed, the probe won.

**One cell was corrected after a review, and the correction was re-executed, not reasoned
about.** The row `S3 / T0+3601` first read `2` planned renames. Re-running the probe over the
same three docks showed that this value is only reachable for a runtime that renames **without**
calling `record_applied`; a runtime that records its renames - the only runtime this document
describes - plans `0` there, because the two renames of `T0+3600` are 1 s old and therefore
still inside the window (`3601 - 3600 = 1 < 3600`). The cell now reads `0`, the S3 preamble
states that the `T0+3600` renames are recorded, and the row agrees with S10, where the tick
after a pair of renames is also `0`. The probe confirmed the `0` for every timing of the count
change, so the value does not depend on when the count moves.

## LIMITATIONS - what this table does NOT establish

1. **No live rename is proven.** Every count is a count of *planned* updates from a pure
   function. No Discord channel was renamed, no API was called, and no module in this repository
   calls `plan()` at all (`src/main.rs:33` declares the module; nothing uses it).
2. **The rate limit behind the floor and the budget is UNVERIFIED.** The 600 s floor and the
   hourly budget come from an unverified "about 2 renames per 10 minutes per channel" figure
   quoted in the card, not from Discord's documentation
   (`docs/verification/STATDOCKS-POLICY.md:45-50`). Both are **settings**: a wrong figure is a
   configuration change, not a code change. The budget counts the renames the **state** recorded.
3. **The budget and the interval only hold if the runtime records its renames.** A staging
   runtime that renames without calling `record_applied` loses the spacing and the budget
   (`docs/verification/STATDOCKS-POLICY.md:62-70`). A shadow runtime that does not record the
   *simulated* rename re-emits the same names forever, never starts the interval and never
   spends the budget.
4. **No Discord readback, no restart, no persistence.** There is no on-disk state at the base; a
   restart loses the window and the interval. The scenario table does not cover that.
5. **Bounded memory is proven only by the unit suite**, not by this table: at most 64 tracked
   channels, 512 rename records and 64 role counts
   (`src/statdocks/policy.rs:107-110`, `src/statdocks/policy.rs:80`); the seeded sweep of 20 000 fact streams and clocks
   is `the_seeded_sweep_holds_every_invariant` (`src/statdocks/policy.rs:1760`).
6. **SD2 is not covered and not presumed.** The shadow adapter exists only on the unapproved
   branch `wt/skynet-w7-sd2-sh`. This table describes the SD1 planner only.
7. **The synthetic ids are not real ids.** `111`, `222`, `333`, `444`, `666`, `777` and role `444`
   are fixtures. A staging run against a real guild must use that guild's ids; the policy
   grammar refuses a padded id (`007`) and a duplicate channel
   (`src/statdocks/policy.rs:485-495`, `src/statdocks/policy.rs:468-470`).
8. **Privacy is enforced by the unit suite, not by this table.** No channel id, role id, count,
   template or name reaches any `Debug`/`Display` output
   (`src/statdocks/policy.rs:12-17`; `no_id_count_or_name_reaches_a_debug_or_display_output`,
   `src/statdocks/policy.rs:1704`). A staging harness that prints raw ids and names would
   break that property, so the harness must log counts and codes only.

## ATTRIBUTION

- **Drew** (`<44905512+Kenoptic-Anosectia@users.noreply.github.com>`) - author and committer of
  this document and of the temporary probe used to produce the numbers.
- The **SD1 policy** itself was written and reviewed under card SD1
  (`3e1955b` RED -> `fba1c32` GREEN -> `ede2363` R2 -> landed as `aef7859`). This document does
  not re-review that code; it traces to it and runs its tests.
