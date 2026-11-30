# RAID-POLICY - raid and spam detectors, observe-only (pure)
Card AM1. Module `src/raid/{mod,policy}.rs` - pure, Discord-free decision core.
`RaidSettings::parse(lookup)` builds the configuration; `Detector::on_join(JoinEvent)`,
`on_message(MessageEvent)` and `prune(now)` decide whether a join or a message looks like a raid or
like spam and return `Vec<Finding>`. No serenity type, no I/O, no clock read, no randomness: every
timestamp and every id is passed in. Nothing here acts on anybody: the module only decides and
returns a verdict value, there is no enforcement code in this slice, and AM2 would alert staff.
RULES
- The mode is fail-closed. `shadow` turns the detectors on; `off`, an unset key and every other
  value - `live`, `observe` and typos included - leave them off, and an off detector finds nothing
  and stores nothing. `shadow` is the token of the consolidation plan (PLAN.md:141, PLAN.md:83,
  slices.json AM2); the card text says `observe`, and the card says THE DOCS WIN.
- A threshold key must be plain ASCII decimal digits inside its bounds. A malformed or
  out-of-range value fails the WHOLE parse and names its key; no value is ever clamped, repaired or
  echoed. Bots, a zero guild id, a zero user id and a zero channel id are ignored, on the join path
  and on the message path.
- Join burst: `RAID_JOIN_BURST_COUNT` joins inside the window `RAID_JOIN_BURST_SECS` make ONE
  finding, then the detector stays silent until the window empties below the threshold. The window
  is the closed interval `[latest - width, latest]`, anchored on the latest join of that guild: an
  out-of-order join never moves it backwards, and a join outside it is neither remembered nor
  counted. Each guild has its own state.
- New account: an account younger than `RAID_NEW_ACCOUNT_DAYS` whole days makes a finding. The age
  is a floor, so 6 days and 23 hours is 6 days, and the conversion saturates, so an account older
  than the `u32` range of days is old, not young. An account created in the future has no age and is
  never a finding; 0 days disables the rule.
- Mass mention: a message mentioning `RAID_MASS_MENTION_COUNT` users plus roles makes one finding.
- Repeat spam: `RAID_REPEAT_COUNT` messages with the SAME content hash by the SAME user inside the
  window `RAID_REPEAT_WINDOW_SECS` make one finding, across channels. A different user or a
  different hash never completes a run. The one-finding rule belongs to the RUN of one hash: the run
  stays reported until it drops below the threshold again, so a filler hash in between does not
  re-arm it and a second hash has its own run. The state is keyed by guild AND user.
- `prune(now)` drops the state older than the window AND the state stamped after `now`, and resets
  the anchors to the newest trusted timestamp: one bad future timestamp cannot stretch a window
  forward and silence that detector. It also drops the guild states and the users that hold nothing.
- Memory is bounded: at most 256 tracked guilds, 4,096 tracked users, 1,024 recent joins per guild
  and 256 observations per user; when a cap is reached the OLDEST entry is dropped first. The caps
  are per quantity, NOT one cap on the total. A flood of fresh users can evict a spammer's state,
  and then its run fires again. All time is injected and every conversion saturates, so a timestamp
  at either edge of `i64` cannot panic.
- Message CONTENT is not an input: `MessageEvent` has no content field, only a caller-computed
  64-bit hash, so content can neither be read nor stored. A finding is a stable enum code with a
  count (`join_burst`, `new_account_join`, `mass_mention`, `repeat_spam`) and carries no id, hash,
  name or text in `Debug` or `Display`. The `Debug` of the detector and of the two events is
  redacted: it prints no id, no hash and no timestamp.
CONFIG KEYS (READ by the wiring card, not by this module)
This module reads no env var and no file. The wiring card stages these in `.env.example`; every key
is parsed through a lookup closure, and a bad value fails the whole parse and names its key.
`RAID_MODE` default `off`, `off` or `shadow`, any other value is off. `RAID_JOIN_BURST_COUNT`
default `8`, 2..=200. `RAID_JOIN_BURST_SECS` default `30`, 5..=3600. `RAID_NEW_ACCOUNT_DAYS` default
`7`, 0..=365 (`0` disables). `RAID_MASS_MENTION_COUNT` default `6`, 2..=100. `RAID_REPEAT_COUNT`
default `5`, 2..=50. `RAID_REPEAT_WINDOW_SECS` default `20`, 5..=600.
TESTED
92 unit tests in `src/raid/policy.rs`. RED evidence: `6222040` ran the suite against a stubbed
decision path - `test result: FAILED. 18 passed; 31 failed` - then implemented in `62895d3`;
`ff18362` closed the first sweep's gaps; `227c73c` added the second round's regression tests and
failed with `test result: FAILED. 74 passed; 15 failed`; `09ba4ac` implemented the fixes. Covered:
the settings table, the off detector, every rule at its threshold and one under it, the window
edges, the re-arm rules of both windows, the two-guild isolation, the bot and zero-id filters, the
privacy sentinels, the four memory caps, the `i64` extremes, and four seeded sweeps (join model,
spam model, several users, two guilds) against naive models. Mutation evidence: 60 deliberate
mutations of this file, each caught by a named test - 28 in the first round and 32 in the second.
Each mutant and the test that catches it are listed at the end of the test module.
NOT DONE
No runtime, no Discord registration, no commands, no event wiring, no alert delivery, no `.env` /
`config.rs` / `features.rs` change, no persistence, no home guild scope, no enforcement path of any
kind. `mod raid;` in `src/main.rs` is the only change outside this module, and this module is NOT
called from `main.rs`: nothing here runs. The module-level `#![allow(dead_code)]` in
`src/raid/mod.rs` is temporary; the wiring card removes it. For the wiring card: a join carries a
channel id and a zero channel id is ignored, so a join must be given a NON-ZERO channel id.
Discord's member-add event has no channel, so the runtime must pass one or every join is dropped.
