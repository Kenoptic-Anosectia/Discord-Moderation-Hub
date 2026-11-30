# RAID-POLICY - raid and spam detectors, observe-only (pure)
Card AM1. Module `src/raid/{mod,policy}.rs` - pure, Discord-free decision core.
`RaidSettings::parse(lookup)` builds the validated configuration; `Detector::on_join
(JoinEvent)`, `on_message(MessageEvent)` and `prune(now)` decide whether a join or a
message looks like a raid or like spam and return `Vec<Finding>`. No serenity type,
no I/O, no clock read, no randomness: every timestamp and every id is passed in.
Nothing here acts on anybody: the module decides and returns a verdict value, there
is no enforcement code in this slice, and the later AM2 card would alert staff.
It enforces these rules:
- The mode is fail-closed. `observe` and `shadow` turn the detectors on; both mean
  the same thing (decide and report, never act). `off`, an unset key and every other
  value - including `live` - leave them off, and an off detector finds nothing and
  stores nothing. `observe` is this card's token, `shadow` the plan's.
- A threshold key must be plain ASCII decimal digits inside its bounds. A malformed
  or out-of-range value fails the WHOLE parse and names its key; no value is ever
  clamped, repaired or echoed. Bots, a zero guild id, a zero user id and a zero
  channel id are ignored, on the join path and on the message path.
- Join burst: `RAID_JOIN_BURST_COUNT` joins inside the window `RAID_JOIN_BURST_SECS`
  make ONE finding, then the detector stays silent until the window empties below
  the threshold. The window is the closed interval `[latest - width, latest]`,
  anchored on the latest join seen for that guild: an out-of-order join never moves
  it backwards, and a join outside it is neither remembered nor counted. Each
  guild has its own state.
- New account: an account younger than `RAID_NEW_ACCOUNT_DAYS` whole days makes a
  finding. The age is a floor, so 6 days and 23 hours is 6 days. An account created
  in the future has no age and is never a finding; 0 days disables the rule.
- Mass mention: one message mentioning at least `RAID_MASS_MENTION_COUNT` distinct
  users plus distinct roles makes one finding, counted per message. Repeat spam:
  `RAID_REPEAT_COUNT` messages with the SAME content hash by the SAME user inside
  the window `RAID_REPEAT_WINDOW_SECS` make one finding, across channels. A
  different user or a different hash never completes a run, and the detector stays
  silent until that user's window resets. The state is keyed by guild AND user.
- Memory is bounded: at most 4,096 tracked users, 1,024 recent joins per guild and
  256 observations per user; when a cap is reached the OLDEST entry is dropped
  first. The caps are per quantity: the user cap bounds the tracked users, the join
  cap the joins of one guild, the observation cap one user's. All time is injected
  and every subtraction saturates or is checked, so a timestamp at either edge of
  `i64` cannot panic or overflow.
- Message CONTENT is not an input: `MessageEvent` has no content field, only a
  caller-computed 64-bit hash, so content can neither be read nor stored. A finding
  is a stable enum code with a count (`join_burst`, `new_account_join`,
  `mass_mention`, `repeat_spam`) and carries no id, hash, name or text in `Debug`
  or `Display`.
- Config keys (READ by the wiring card, not by this module, which reads no env var
  and no file; these rules are a REQUIREMENT for that card). Each is parsed through
  a lookup closure: `RAID_MODE` default `off`, the tokens above;
  `RAID_JOIN_BURST_COUNT` default `8`, `2..=200`; `RAID_JOIN_BURST_SECS` default
  `30`, `5..=3600`; `RAID_NEW_ACCOUNT_DAYS` default `7`, `0..=365` (`0` disables);
  `RAID_MASS_MENTION_COUNT` default `6`, `2..=100`; `RAID_REPEAT_COUNT` default
  `5`, `2..=50`; `RAID_REPEAT_WINDOW_SECS` default `20`, `5..=600`. The wiring
  card stages them in `.env.example`.
Tested: 72 unit tests in `src/raid/policy.rs`. RED evidence: commit `6222040` ran
the suite against a stubbed decision path - `test result: FAILED. 18 passed; 31
failed` - then implemented in `62895d3`; commit `ff18362` closed the first sweep's
gaps. Covered: the settings table, the off detector, every rule at its threshold
and one under it, the window edges, the re-arm rules, the two-guild isolation, the
bot and zero-id filters, the privacy sentinel, the memory caps, the `i64` extremes
and the seeded sweeps against a naive reference model.
Mutation evidence: 28 deliberate mutations of this file, each caught by a named
test: the four threshold comparisons, both window edges, the one-finding rule on
both rules, the guild and user scoping, the bot and zero-id filters, the off mode,
the three memory caps, the two out-of-order guards, the two settings refusals, the
mode parser and the account age. Each mutant and the test that catches it are
listed at the end of the test module.
NOT done: no runtime, no Discord registration, no commands, no event wiring, no
alert delivery, no `.env` / `config.rs` / `features.rs` change, no persistence, no
home guild scope, no enforcement path of any kind. `mod raid;` in `src/main.rs` is
the only change outside this module, and this module is NOT called from `main.rs`:
nothing here runs. The module-level `#![allow(dead_code)]` in `src/raid/mod.rs` is
temporary; the wiring card removes it.
