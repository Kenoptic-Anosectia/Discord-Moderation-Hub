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
  echoed. Bots, a zero guild id, a zero user id and a zero channel id are ignored, on both paths.
- The window of a rule is the closed interval `[at - width, at]`, anchored on the event being
  decided, NOT on the newest event seen. A future-stamped event lies outside the window of every
  earlier event: it cannot complete a rule nor erase the state before it. State is per guild/user.
- Join burst: `RAID_JOIN_BURST_COUNT` joins inside `RAID_JOIN_BURST_SECS` make ONE finding, then
  silence until the window holds fewer joins than the threshold again.
- New account: younger than `RAID_NEW_ACCOUNT_DAYS` whole days (floor; the conversion saturates, so
  a very old account is old). A future creation date has no age and is never a finding; 0 disables.
- Mass mention: a message mentioning `RAID_MASS_MENTION_COUNT` users plus roles makes one finding.
- Repeat spam: `RAID_REPEAT_COUNT` messages with the SAME hash by the SAME user inside
  `RAID_REPEAT_WINDOW_SECS`, across channels, make one finding. The one-finding rule belongs to the
  RUN of one hash. ONE re-arm rule covers joins and messages: a report is lifted only by an event
  whose own window count (itself included) is below the threshold AND whose stamp is not earlier
  than the newest event of the reported burst or run. A late stamp never re-arms; a filler hash
  does not re-arm; a steady spammer or joiner is reported ONCE, however the caller prunes.
- `prune(now)` only EVICTS: events older than the window or stamped after `now`, then empty
  guild and user states. It never lifts a report, so the findings are a pure function of the
  event stamps and do not depend on when or how often `prune` runs. Contract: no later event is
  stamped before `now`. The event path never ages state out, so AM2 MUST call `prune(now)`
  regularly; without it state grows until a cap drops the oldest entry. Pass the STAMP of the event
  just handled, after it, never the wall clock: `now` 1 s ahead of the stamps missed a burst, and
  a clock behind the stamps drops fresh events as future ones. The reported list is capped too.
- KNOWN LIMIT: a future-stamped event does not harm the state kept before it, but its own window
  is empty, so it re-arms that guild's burst or that user's run for that hash: EACH future stamp
  can add one finding (10 of them inside one burst gave 11), even with a prune before every event.
  `prune(now)` drops that stamp and clamps the report anchor to `now`.
- Memory: at most 256 guilds, 4,096 users, 1,024 joins per guild and 256 messages per user; the
  OLDEST entry is dropped first. The caps are per quantity, NOT one cap on the total. A flood of
  fresh users can evict a spammer's state, and then its run fires again. All time is injected and
  every conversion saturates, so a timestamp at either edge of `i64` cannot panic.
- Message CONTENT is not an input: `MessageEvent` has no content field, only a caller-computed
  64-bit hash. A finding is a stable enum code with a count (`join_burst`, `new_account_join`,
  `mass_mention`, `repeat_spam`) and carries no id, hash, name or text in `Debug` or `Display`.
  The `Debug` of the detector and of the two events prints no id, no hash and no timestamp.
CONFIG KEYS (READ by the wiring card, not by this module)
This module reads no env var and no file. The wiring card stages these in `.env.example`; every key
is parsed through a lookup closure, and a bad value fails the whole parse and names its key.
`RAID_MODE` default `off`, `off` or `shadow`, any other value is off. `RAID_JOIN_BURST_COUNT`
default `8`, 2..=200. `RAID_JOIN_BURST_SECS` default `30`, 5..=3600. `RAID_NEW_ACCOUNT_DAYS` default
`7`, 0..=365 (`0` disables). `RAID_MASS_MENTION_COUNT` default `6`, 2..=100. `RAID_REPEAT_COUNT`
default `5`, 2..=50. `RAID_REPEAT_WINDOW_SECS` default `20`, 5..=600.
TESTED
Unit tests in `src/raid/policy.rs`. RED: `6222040` 31 failed, `227c73c` 15, `680327e` 6, `17139e8`
(round 4), `28e5e8f` (round 5, 1); each fixed by the next GREEN commit. Covered: settings table,
off detector, each rule at and one under its threshold, window edges, two-guild isolation, bot and
zero-id filters, privacy sentinels, the four caps and the reported list (one user, 100,000
messages), `i64` extremes, steady spam and joins with `prune` before each event, late and future
stamps. Schedule independence: one stream under six prune schedules (none, before, after, 1 s,
10 s, random) must give findings identical to a no-prune reference, plus an exhaustive
tiny-parameter check (threshold 2-3, window 2-4 s, all spacings). The reference shares the window
rule with the code, so it catches slips, not a wrong rule. Mutations: end of the test module.
NOT DONE
No runtime, no Discord registration, no commands, no event wiring, no alert delivery, no `.env` /
`config.rs` / `features.rs` change, no persistence, no home guild scope, no enforcement path. The
`mod raid;` line in `src/main.rs` is the only change outside this module; nothing here is called
from `main.rs`. The `#![allow(dead_code)]` in `src/raid/mod.rs` is temporary. For wiring: a
join's channel id must be NON-ZERO or the join is dropped (member-add has no channel).