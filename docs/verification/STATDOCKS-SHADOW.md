# STATDOCKS-SHADOW - shadow simulation adapter (Discord-free)

Card SD2-SH, `src/statdocks/shadow.rs` (+ one `pub mod shadow;` line in
`src/statdocks/mod.rs`): the dry-run adapter on top of the SD1 policy. It simulates the renames
the feature WOULD make and never renames a channel.

## RULES

- The MODE decides whether the adapter runs at all: `off` and `live` leave it out, only `shadow`
  runs it. A tick in `off` or `live` hands the shadow memory back unchanged and returns a report
  whose disposition is `off` or `live` and whose EVERY count is zero. The report says which path
  owns the renames.
- The adapter DELEGATES: it calls `policy::plan(state, facts, settings)` and then
  `policy::record_applied` for EVERY planned update. It makes no decision of its own, so the
  interval, the hourly budget, the backoff, the ordering and the missing-count rule stay the
  policy's.
- A planned update is recorded only when it is marked as a shadow update. An update that is NOT
  marked is refused and counted in `renames_not_shadow` (zero in every reachable path today: the
  policy marks an update as shadow exactly when the mode is shadow, and the adapter runs only
  then). The counter exists so a future change of the policy cannot make the adapter record a
  live update.
- Recording the simulated rename is what makes the simulation work: without it every tick would
  re-emit the same name, the interval would never start and the hourly budget would never be
  spent. The shadow memory therefore holds its own simulated renames.
- The tick returns ONLY the next shadow state and redacted counts. The counts are:
  `docks_configured`, `docks_not_simulated`, `renames_simulated`, `renames_not_shadow`,
  `renames_in_window`, `budget_remaining`. No channel id, no channel name, no member count and no
  template is reachable from the report or from the memory.
- The SHADOW MEMORY IS NOT THE LIVE MEMORY. `ShadowState` holds the policy's state privately and
  never hands it out: there is no accessor that returns a `policy::State`, so the live path -
  which takes a `policy::State` - cannot be fed a simulated one. A live run keeps its own state.
- The adapter is PURE: the memory it is given is not changed, the time comes in with the facts,
  and the clock is not read here.
- There is NO DISCORD CALL, no HTTP client and no endpoint in the module: the public surface is
  three plain-data types (`ShadowState`, `ShadowReport`, `ShadowOutcome`) and one function
  (`simulate`).

## CONFIGURATION

This module reads NO environment variable and no file. The mode comes in with the settings the
policy already parsed (`STATDOCK_MODE`, plus the interval, the dock list, the rounding and the
hourly budget - see `docs/verification/STATDOCKS-POLICY.md`). The wiring card reads those keys;
this module only receives the parsed value.

## KNOWN LIMIT

- `ShadowState::record_failed` is the only way to put a failure into the shadow memory. A shadow
  tick never fails - there is no Discord call that could fail - so without it the backoff the
  policy applies after a failure would be unreachable before the feature goes live. It delegates
  to `policy::record_failed` and is meant for exercising that path, not for production use.
- The report counts HOW MANY renames were simulated, not WHICH channels were renamed. The names
  stay in the shadow memory and are never printed: there is no accessor for them.
- The Discord channel-rename rate limit is not verified against Discord's documentation; the
  interval floor and the hourly budget come from SD1 and are settings.

## TESTED

21 unit tests in `shadow.rs`. RED `80d9b55` (13 of 20 failed) -> GREEN `e544686`, plus two test
strengthenings found by the mutation run (`0d33654`, and the window edge). Covered: `off` and
`live` do not trigger the adapter and hand the whole memory back (the memory is seeded, so a
thrown-away memory would fail the test); a shadow tick simulates the rename and records it; a
repeated tick simulates nothing the second time; a missing count skips its dock and is never
written as zero; a changed count simulates a new rename once the interval elapsed and nothing
before it; a simulated failure holds the dock back for the backoff; a clock that goes backwards
simulates nothing; the hourly budget is shared by all docks and the remaining budget never goes
below zero; the shadow memory is never the live memory (the live path still plans the rename and
the live state does not carry the simulated one); a live tick is never simulated; the tick is a
pure function of its inputs; no id, name or count reaches a report or a debug output; the compact
rounding is simulated like the exact one; the `i64` extremes never panic; an empty configuration
simulates nothing; the memory stays bounded.

MUTATIONS: 30 targets over the module, 26 runs. 19 killed, 4 equivalent, 2 not applied (the
replacement line was identical to the original) and 1 a compile error (two `#[default]` variants),
which is not evidence. The equivalent mutants and WHY:
- the shadow flag is ignored: unreachable, the policy marks an update as shadow exactly when the
  mode is shadow and the adapter runs only then;
- the memory is cloned vs. moved in the `off`/`live` path: identical code, the memory is not
  mutated there;
- the plan state is discarded: `policy::plan` never changes the state it is given
  (`policy.rs:850`, and SD1 tests it in `the_plan_never_changes_the_state_it_was_given`);
- the saturated subtraction becomes a plain one: `policy::plan` pushes at most one update per
  dock (`policy.rs:891`), so the count can never exceed the number of docks and the subtraction
  can never underflow.

Two mutants survived the first round and were fixed by strengthening the TESTS, not the
implementation: the `off`/`live` path returning a fresh memory instead of the whole memory (the
test used an empty memory, which looks the same as a thrown-away one), and the window counting
one second off (the window edge was not pinned).

## NOT DONE

No runtime, no Discord registration, no commands, no persistence, no `.env` / `config.rs` /
`features.rs` / `main.rs` change. The `pub mod shadow;` line in `src/statdocks/mod.rs` is the only
change outside this module and nothing calls it: the adapter is a building block for the wiring
card, which also removes the `#![allow(dead_code)]` in `src/statdocks/mod.rs`. The live path of the
feature does not exist yet, so the adapter has no caller and the simulated renames reach no
channel. The module was exercised with synthetic facts only; no Discord, no network and no
production data were touched.
