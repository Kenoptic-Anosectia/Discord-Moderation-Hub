# Shadow report — the counting core (built, not wired)

The shadow report answers one question: **what would the new bot have done?** It counts
decisions per feature and writes redacted lines. It is a pure core: no Discord, no database and
no clock of its own, because the caller supplies a clock and a sink
(`ShadowReport::new`, `src/shadow_report.rs:105`).

**Status: BUILT, NOT WIRED.** The module carries
`#![allow(dead_code)] // Wired only by the dedicated-entry card.` (`src/shadow_report.rs:2`),
and `grep` over `src/` finds no `shadow_report::` reference outside the module. Nothing starts
it, nothing ticks it and nothing prints a report today. The settings `SHADOW_ALL` and
`SHADOW_REPORT_INTERVAL_SECS` are registered keys that nothing reads
(`src/app_config/keys.rs:418`). The core accepts an interval of 60 to 3600 seconds and refuses
anything else with `shadow_interval_invalid` (`src/shadow_report.rs:110`).

## What it records

- **One row per feature per window.** The feature list is a fixed enum of 44 stable codes
  (`Feature`, `src/shadow_report.rs:19`). A flush writes one row for every one of them, even
  for a feature that is off, refused, unsupported or idle (`flush`, `src/shadow_report.rs:254`).
- **Two windows.** An interval window closes when the cadence elapses; a UTC-day window closes
  at midnight. Both close on an orderly stop (`stop`, `src/shadow_report.rs:191`).
- **One outcome and one reason per decision.** `record` adds exactly one to `seen`, one outcome
  and one reason, in both windows, so the outcome sum and the reason sum both equal `seen`
  (`src/shadow_report.rs:169`).
- **Only for an observing feature.** A decision for a feature whose state is not `observing` is
  dropped without counting (`src/shadow_report.rs:161`).
- **Coverage.** Each window carries `complete`, `partial` or `gap` (`Coverage`,
  `src/shadow_report.rs:45`). A skipped day, a clock rollback, a wall and monotonic divergence
  over one second, or a deadline missed by more than one cadence marks a gap, and no catch-up
  row is invented (`advance`, `src/shadow_report.rs:205`).

## The lines it writes

- **`shadow_interval utc=<start> end=<end>`** — one row per feature when the cadence elapsed.
- **`shadow_daily date=<YYYY-MM-DD>`** — one row per feature at UTC midnight or on stop; the
  row also carries `utc=` and `end=`.
- **`shadow_state feature=<code> state=<state> cause=<code>`** — on a state change, a failure
  or a recovery (`status`, `src/shadow_report.rs:242`).
- **`shadow_health code=report_sink_failed`** — written to the error stream when the sink
  failed; the reporter then stops (`SINK_FAILURE_HEALTH_LINE`, `src/shadow_report.rs:7`).

Every row of the first two kinds carries `feature`, `state`, an optional `cause`, `seen`,
`would`, `skip`, `refuse`, `error`, `reasons` and `coverage`
(`src/shadow_report.rs:279`, `src/shadow_report.rs:285`).

## Status vocabulary

Per feature a row carries one state (`FeatureState`, `src/shadow_report.rs:48`):

| State | Meaning |
| --- | --- |
| `observing` | the feature is observed; its decisions are counted |
| `off` | the feature is not observed; zero decisions |
| `unsupported` | there is no reviewed way to observe it; zero decisions |
| `refused` | observation was refused; the row adds `cause=` |

The refusal causes are `config_invalid`, `preflight_failed` and `privacy_scope_missing`
(`RefuseCause`, `src/shadow_report.rs:44`). An idle feature is `observing` with `seen=0`.

## Outcome and reason vocabulary

Outcomes are `would`, `skip`, `refuse` and `error` (`src/shadow_report.rs:36`). Reasons are a
fixed list of twelve codes: `budget_capped`, `cache_incomplete`, `excluded`, `facts_unknown`,
`observer_failed`, `policy_skip`, `unchanged`, `would_act`, `would_create`, `would_grant`,
`would_post` and `would_rename` (`src/shadow_report.rs:38`). They are printed in that fixed
order with their counts (`src/shadow_report.rs:266`).

## Redaction rules

- A line carries only fixed codes, counts, window bounds and the coverage flag. The row is
  built from enum codes and numbers, so no id, name, path, message, template, command argument
  or raw error can reach it (`src/shadow_report.rs:285`).
- The reason list is an allowlist: only the twelve codes above, never caller text
  (`src/shadow_report.rs:266`).
- A sink failure never prints the error it received. The reporter stops and writes the fixed
  health line instead (`emit`, `src/shadow_report.rs:248`).
- The tests assert that sentinel strings never appear in either stream
  (`src/shadow_report.rs:310`, `src/shadow_report.rs:452`).

## The two outputs in the owner decisions

The owner decisions of 2026-12-19 define two outputs for a shadow run:

1. **A redacted summary** — counts and codes only — that the Directorate reads.
2. **An optional local detail log** with per-event detail, for the owner to read.

The core on this base produces **only the first**. Its rows are the redacted summary, written
through the injected sink; the standard sink writes to standard output or standard error
(`stdout_sink`, `src/shadow_report.rs:74`). **Nothing on this base writes the second output**:
`src/shadow_report.rs` has no per-event log, no file and no detail record. That second output,
and the entry point that would run any of this, belong to a later card.

## Not done

- No dedicated entry, no gateway handler, no scheduler and no caller.
- No reader for `SHADOW_ALL` or `SHADOW_REPORT_INTERVAL_SECS`.
- No second output, no file, no Discord channel and no database row.
- The evidence for this core is its own offline tests (`src/shadow_report.rs:303`).
