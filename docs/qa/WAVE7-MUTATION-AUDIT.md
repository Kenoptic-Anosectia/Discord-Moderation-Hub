# Wave 7 preview adapters - mutation audit (MUT-W7)

Base `2b33e46` (clean tree), audit commit `7ec1742`. **No production code was
changed**: only the `#[cfg(test)]` modules of the four files and this document.

## Method

One textual edit per mutant, applied in a **disposable copy of the worktree
outside it** (`<profile>/cache/scratch/mutw7/wd-<tag>`) with its own
`CARGO_TARGET_DIR`. The module tests of the mutated file then run under
`timeout 300 cargo test --locked --offline --bin discord-moderation-hub
<module>::`. **KILLED** = the module tests fail, **SURVIVED** = they all pass.
A mutant that does not compile is not scored. **before** = the pristine base
commit `2b33e46`, **after** = `7ec1742`. One copy and one target dir per
adapter file: cargo keys its test binary by package metadata, not by source
path, so two source trees sharing a target dir silently run the same binary.
That bug produced false "SURVIVED" verdicts early on and was caught by
checking that the executed test count matched the source.

## Counts

| adapter | file | before k/s | after k/s | mutants | new tests |
|---|---|---|---|---|---|
| RJ3-SH | `src/role_memory/preview.rs` | 28 / 2 | 29 / 1 | 30 | 2 |
| SD2-SH | `src/statdocks/shadow.rs` | 26 / 4 | 28 / 3 | 31 | 3 |
| MO3-PAGE | `src/mod_tools/scoped_summary.rs` | 16 / 0 | 16 / 0 | 16 | 2 |
| DSR-PREVIEW | `src/data_requests/preview.rs` | 25 / 4 | 26 / 3 | 29 | 2 |

Totals 95/10 before, 99/7 after, 106 mutants. Test count delta **+9**
(RJ3-SH 7->9, SD2-SH 21->24, MO3-PAGE 5->7, DSR-PREVIEW 6->8).

The tables below list the mutants **not** killed before the audit; every other
mutant was killed before and after. The catalogue covers comparisons and
boundaries, the guild and mode guards, the shadow/live marker, the policy
delegation, the caps and counters, the debug output and the error paths of the
four adapters. The policy modules behind them were not mutated.

## RJ3-SH `src/role_memory/preview.rs` - 30 mutants

28 killed before and after (`rj-m01`..`rj-m08`, `rj-m10`..`rj-m17`,
`rj-m19`..`rj-m30`): the guild, member and mode guards, the role facts, the
policy block, the eligible and skipped counts, the TTL edge and the codes.
| mutant | before | after | killed by |
|---|---|---|---|
| `rj-m18-block-code-wrong` | SURVIVED | **KILLED** | `every_block_code_is_pinned` |
| `rj-m09-role-facts-none-allowed` | SURVIVED | SURVIVED | equivalent |

New tests: `every_block_code_is_pinned`, `the_answered_block_carries_its_own_code`.
`rj-m09` is **equivalent**: `SavedRecord::new` refuses a record without a role
(`CaptureReason::NoRoles`), so `record.roles()` is never empty. The mutant
substitutes `&[]` for the missing role facts, `role_facts_complete` then fails
the "every saved role has facts" check, and both versions return
`RoleFactsIncomplete`. No test can separate them.

## SD2-SH `src/statdocks/shadow.rs` - 31 mutants

26 killed before and after (`sd-m01`, `sd-m03`..`sd-m12`, `sd-m14`..`sd-m17`,
`sd-m19`..`sd-m24`, `sd-m26`..`sd-m30`): the shadow marker, the mode
mapping, the guard, the policy delegation, the caps and the counters, the
window, the state and the codes.
| mutant | before | after | killed by |
|---|---|---|---|
| `sd-m02-shadow-marker-ignored` | SURVIVED | SURVIVED | equivalent |
| `sd-m18-debug-extra-field` | SURVIVED | **KILLED** | debug output pinned |
| `sd-m18b-debug-omits-a-count` | SURVIVED | **KILLED** | debug output pinned |
| `sd-m13-not-shadowed-counted-as-simulated` | SURVIVED | SURVIVED | equivalent |
| `sd-m25-not-shadowed-count-dropped` | SURVIVED | SURVIVED | equivalent |

New tests: `every_field_of_the_shadow_report_is_pinned`,
`an_update_that_is_not_marked_as_shadow_is_never_recorded`,
`the_debug_output_of_the_memory_and_the_report_is_pinned`.
`sd-m02`, `sd-m13` and `sd-m25` are **equivalent**: the branch
`!update.shadow` is unreachable. `policy::plan` sets `shadow = settings.mode
== Mode::Shadow` (`src/statdocks/policy.rs:889`) and the adapter calls `plan`
only when the disposition is `Simulated`, i.e. only in the shadow mode
(`src/statdocks/shadow.rs:196` and `:208`). Every update the adapter sees has
`shadow == true`, so `renames_not_shadow` is provably always 0.

## MO3-PAGE `src/mod_tools/scoped_summary.rs` - 16 mutants

All 16 killed before and after (`mo-m01`..`mo-m13`, `mo-m15`, `mo-m16`): the
guild filter, guild 0, a missing guild, the refusal and its code, the policy
delegation, the scope, the top, from and to, and the entries.

New tests: `a_missing_or_zero_guild_is_refused_even_with_matching_cases`,
`the_selected_guild_alone_decides_the_counts`. They add what the old tests
left out - cases of guild 0 next to a missing guild, and the guild check
before the range and top check - and raise no survivor, so the score is
unchanged.

## DSR-PREVIEW `src/data_requests/preview.rs` - 29 mutants

25 killed before and after (`ds-m01`..`ds-m10`, `ds-m12`..`ds-m19`,
`ds-m21`..`ds-m24`, `ds-m26`..`ds-m28`): the off mode, the refusals, the
verify event, the actor and store facts, the store flags, the counts, the
retain reasons and the observed rows.
| mutant | before | after | killed by |
|---|---|---|---|
| `ds-m11-ban-lifted-tail-ignored` | SURVIVED | **KILLED** | tail keeps evidence |
| `ds-m20-export-plan-subject-ignored` | SURVIVED | SURVIVED | equivalent |
| `ds-m29-erasure-plan-subject-ignored` | SURVIVED | SURVIVED | equivalent |
| `ds-m25-ban-lifted-tail-counts-as-ban-active` | SURVIVED | SURVIVED | equivalent |

New tests: `a_ban_lifted_inside_the_tail_keeps_its_evidence`,
`every_store_flag_reaches_the_policy_unchanged`.
`ds-m20` and `ds-m29` are **equivalent**: the subject is only stored in the
plan (`ExportPlan.subject`, `ErasurePlan.subject`) and the adapter counts the
entries and the steps, never the subject, so its output does not depend on it.
`ds-m25` is **equivalent**: the policy keeps a store as `ban_evidence` when
`ban_active || ban_lifted_within_tail` (`src/data_requests/policy.rs:696`), so
folding the tail flag into `ban_active` reaches the same retention reason.

## RED evidence and limits

Each new test fails on the mutant it was written for: `rj-m06`, `rj-m07`,
`rj-m18`, `rj-m27`, `sd-m11`, `sd-m12`, `ds-m08`, `ds-m10`, `ds-m11`, `ds-m22`,
`ds-m23`, `mo-m01`, `mo-m02`, `mo-m08`, `mo-m11`, `mo-m15`. The seven survivors
that are left are equivalent mutants, argued from the source of the policy
module and not from the adapter; the line that proves each one is cited above.
No real defect was found. The module tests ran under a 300 s timeout.
