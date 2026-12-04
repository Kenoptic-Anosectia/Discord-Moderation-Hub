# Retention rollback drill (RJ2 + LV-RET)

A synthetic drill over the two retention stores that are already landed: the role-memory
repository (RJ2, `src/role_memory/repository.rs`) and the levels XP-retention side table
(LV-RET, `src/levels/retention.rs`). It answers one question: **if the retention sweep
mis-fires, does the store still refuse to delete the wrong row?**

Everything here is offline and synthetic. No service was started, no production or
real database was opened, no `.env` was read, and no runtime behaviour was added or
changed. The drill only runs tests that already exist in the landed tree.

## What was run, and what was observed

Base commit: `9cdaf86b406788e91eaa8123bdef046702d5295c` (branch
`wt/skynet-rj-lv-drill`). Both features are landed at that commit: `src/role_memory/repository.rs`
and `src/levels/retention.rs` are byte-identical to the approved RJ2 and LV-RET branches
(`git diff HEAD wt/skynet-rj2-role-memory-repo -- src/role_memory/repository.rs` and the
matching LV-RET diff are both empty).

Targeted runs, in-memory SQLite, offline and locked:

| Command | Result |
| --- | --- |
| `cargo test --locked --offline --bin discord-moderation-hub role_memory::repository` | 25 passed, 0 failed |
| `cargo test --locked --offline --bin discord-moderation-hub levels::retention` | 23 passed, 0 failed |
| `cargo test --locked --offline --all-targets` | 3758 passed, 0 failed (3706 + 7 + 30 + 7 + 5 + 3) |
| `cargo fmt --all -- --check` | clean |
| `cargo clippy --locked --offline --all-targets -- -D warnings` | clean |
| `cargo check --locked --offline --all-targets` | clean |

The crate is a binary (`src/main.rs`), so the unit tests are addressed with
`--bin discord-moderation-hub`. There is no `--lib` target; `cargo test --lib` fails with
`no library targets found in package`.

### RED before GREEN

To show the named tests are actually load-bearing (and not passing vacuously), four
mutations were applied to a throwaway copy of the tree under the scratch directory, never
to the worktree. Each mutation removes exactly one compare-and-delete guard, and each was
run **in isolation** on its own clean copy of the tree.

| Mutation | Guard removed | Result |
| --- | --- | --- |
| M1 | RJ2 `purge` digest comparison (`src/role_memory/repository.rs:404`) | **7 RJ2 tests went RED**: `stale_key_is_skipped_not_an_error_and_good_key_still_deleted`, `same_second_resave_with_other_content_is_spared`, `a_key_that_does_not_match_the_row_is_skipped`, `guild_isolation`, `compare_and_delete_spares_a_resaved_row`, `mixed_batch_deletes_only_rows_still_as_observed`, `seeded_sweep_matches_a_model` |
| M2 | RJ2 `purge` guild predicate on the DELETE (`src/role_memory/repository.rs:384`) | **no test went RED — 25/25 still passed** (see the note below) |
| M3 | LV-RET `purge` `departure_id` comparison (`src/levels/retention.rs:407`) | **3 LV-RET tests went RED**: `stale_observation_cannot_remove_a_repeated_departure_at_the_same_second`, `changed_or_invalid_marker_is_never_erased_by_an_old_observation`, `seeded_sweep_matches_twenty_thousand_model_operations` |
| M4 | LV-RET `purge` guild predicate on the DELETE (`src/levels/retention.rs:406`) | **1 LV-RET test went RED**: `compare_delete_cannot_match_the_same_observation_under_another_key` |

### M2 is a real finding, not a broken drill

RJ2's `purge` deletes with `WHERE guild = ?1 AND user = ?2 AND roles = ?3 AND kind = ?4
AND saved_at = ?5`, but it also **re-reads the row inside the same transaction** with
`SELECT ... WHERE guild = ?1 AND user = ?2` and compares the rebuilt `PurgeKey` before it
deletes (`src/role_memory/repository.rs:389-406`). Removing only the guild predicate from
the DELETE therefore changes nothing observable: the in-transaction read is still scoped to
the guild, and the digest comparison still rejects the row. **No test detects M2 in
isolation**, so that DELETE predicate is defence in depth rather than a load-bearing guard.

LV-RET has no such second read. Its `purge` is a single `DELETE` with the whole comparison
in the predicate, so removing the guild predicate there **is** observable, and
`compare_delete_cannot_match_the_same_observation_under_another_key` catches it.

This is worth recording precisely: **RJ2's cross-guild safety rests on its in-transaction
re-read, not on the DELETE's `guild` predicate.** A future change that removed the re-read
*and* loosened the predicate would remove the guard, and today no test would notice. The
card author is not proposing that change — the drill only records what is and is not
currently pinned.

The mutations were made in copies outside the repository; the worktree was clean
(`git status --short` empty) before and after, and only
`docs/qa/RETENTION-ROLLBACK-DRILL.md` is committed.

## The five drill areas, by named test

### 1. Stale selection (an observation that no longer matches the row)

- **RJ2** — `role_memory::repository::tests::stale_key_is_skipped_not_an_error_and_good_key_still_deleted`
  (`src/role_memory/repository.rs:699`) and
  `role_memory::repository::tests::a_key_that_does_not_match_the_row_is_skipped`
  (`src/role_memory/repository.rs:887`). Observed: a key whose `saved_at` or content digest no longer matches the live row is
  **skipped, not an error**, and the other keys in the same batch are still deleted
  (`Ok(1)`, not `Err`).
- **LV-RET** — `levels::retention::tests::stale_observation_cannot_remove_a_repeated_departure_at_the_same_second`
  (`src/levels/retention.rs:599`). Observed: an old `Observed` against a repeated departure yields
  `PurgeResult { purged: 0, skipped: 1 }`; XP is preserved.

### 2. Same-second rejoin / re-save

- **RJ2** — `role_memory::repository::tests::same_second_resave_with_other_content_is_spared`
  (`src/role_memory/repository.rs:856`) and
  `role_memory::repository::tests::identical_resave_in_the_same_second_is_indistinguishable`
  (`src/role_memory/repository.rs:874`). Observed: a re-save in the same second with **different** roles or kind is spared
  (`Ok(0)`), but a re-save with **byte-identical** content is **not** spared — the old observation
  still matches and the row is deleted (`Ok(1)`). This is a documented limit, not a bug: identical
  content at the same second carries no new information.
- **LV-RET** — `levels::retention::tests::stale_observation_cannot_remove_a_repeated_departure_at_the_same_second`
  (`src/levels/retention.rs:599`) and
  `levels::retention::tests::rejoin_clears_only_departure_and_preserves_xp`
  (`src/levels/retention.rs:579`).
  Observed: a rejoin clears the marker and preserves XP; a leave/re-leave in the **same Unix second**
  still gets a fresh `departure_id`, so the old observation is skipped. This is the key asymmetry
  with RJ2 (see below).

### 3. Corruption

- **RJ2** — `role_memory::repository::tests::corrupt_rows_are_reported_per_row`
  (`src/role_memory/repository.rs:740`, 15 damage
  shapes) and `role_memory::repository::tests::due_reports_corrupt_rows_and_keeps_going`
  (`src/role_memory/repository.rs:775`). Observed: a corrupt row is
  reported by user id and **never deleted**; `due` keeps going and returns the readable rows
  alongside the corrupt report. A row whose user key itself is unreadable is counted in
  `unkeyed_corrupt` rather than listed.
- **LV-RET** — `levels::retention::tests::corrupt_rows_are_listed_by_key_and_anomalies_are_separate`
  (`src/levels/retention.rs:881`) and
  `levels::retention::tests::changed_or_invalid_marker_is_never_erased_by_an_old_observation`
  (`src/levels/retention.rs:631`). Observed: corrupt markers are listed by raw key bytes with a TEXT/BLOB flag,
  clock anomalies are counted separately, and a damaged marker is never erased by an old observation.

### 4. Rollback

- **RJ2** — `role_memory::repository::tests::purge_is_atomic_when_a_delete_fails`
  (`src/role_memory/repository.rs:719`) and
  `role_memory::repository::tests::storage_failure_rolls_back_a_mixed_batch_and_retry_still_spares_damage`
  (`src/role_memory/repository.rs:931`). Observed: a
  failing DELETE aborts the whole transaction (`RepoError::Storage(StorageError::Sqlite)`, code
  `sqlite_error`); `count` is unchanged; after dropping the trigger the retry deletes only the
  rows still matching, and the damaged row is still spared.
- **LV-RET** — `levels::retention::tests::failures_roll_back_the_whole_purge_and_ban`
  (`src/levels/retention.rs:831`).
  Observed: an aborted XP delete rolls back the whole batch and the ban; the underlying SQLite
  message (`PRIVATE_FAILURE_SENTINEL`) does **not** reach the error value.
- **LV-RET marker allocation** —
  `levels::retention::tests::mark_rolls_back_the_identity_allocation_when_the_departure_write_fails`
  (`src/levels/retention.rs:1046`). Observed: a failed departure write leaves the sequence counter
  at its old value; an identity is never recycled.

### 5. Cross-guild isolation

- **RJ2** — `role_memory::repository::tests::guild_isolation`
  (`src/role_memory/repository.rs:509`). Observed: the same user id in
  two guilds stays two rows; a key observed in guild 1 deletes **0** rows in guild 2; `forget`
  and `count` are per guild. Note from M2 above: this protection is delivered by the
  in-transaction re-read, not by the DELETE's own `guild` predicate.
- **LV-RET** — `levels::retention::tests::purge_uses_exact_boundary_and_isolates_guild_and_user`
  (`src/levels/retention.rs:715`) and
  `levels::retention::tests::adjacent_unsigned_guilds_remain_distinct_for_the_same_user`
  (`src/levels/retention.rs:753`). Observed: the same user id in another guild keeps its XP and its marker; two guild ids
  that differ by one (`u64::MAX - 1` and `u64::MAX`) do **not** collide, because guild ids are
  stored as TEXT.

## The two stores are NOT the same guarantee

This is the part most likely to be misread, so it is stated plainly: **RJ2 and LV-RET solve the
same shape of problem with different mechanisms, and one of them is strictly stronger.**

| | RJ2 (`role_memory`) | LV-RET (`levels_retention`) |
| --- | --- | --- |
| What the row holds | the roles a member had, plus `kind` and `saved_at` | only a *departure marker*; the XP itself lives in the separate `xp_members` table |
| Identity of a departure | the content digest of `roles` + `kind` at that `saved_at` | a monotonic `departure_id` from `xp_left_sequence` |
| How a stale observation is caught | the current row is re-read and **re-digested**; a difference means skip | the `DELETE` predicate carries `guild`, `user`, `left_at`, `departure_id` and two `typeof(...) = 'integer'` guards |
| Same-second re-departure | **NOT distinguishable** if roles and kind are byte-identical — the old observation still matches and the row is deleted | **Always distinguishable** — every `mark_left` allocates a fresh `departure_id`, even in the same Unix second |
| Id type | TEXT decimal, `parse_id` rejects leading zeros, zero and non-ASCII digits | TEXT decimal, `canonical_user` requires `user.to_string() == text` |
| Corrupt user key | listed as a `u64` in `DueBatch.corrupt`, or counted in `unkeyed_corrupt` if the key is unreadable | kept as **raw bytes** plus a `user_is_text` flag, so TEXT and BLOB stay distinct |
| What a purge deletes | the `role_memory` row only | the `xp_left` marker **and** the `xp_members` XP row, in one transaction |
| Missing dependency | none — the store is self-contained | `xp_members` must exist, else `RepoError::MissingLevels` (`missing_levels`) |
| Batch cap | `MAX_BATCH = 500` (`u32`), `InvalidInput` when exceeded | `MAX_BATCH = 500` (`usize`), a distinct `RepoError::BatchTooLarge` (`batch_too_large`) |
| Expiry rule | delegated to `policy::sweep_expired`; the repository does no expiry arithmetic | delegated to `policy::due` (`src/levels/retention.rs:18`) |
| Corrupt-row handling in a sweep | the row is reported and skipped; a page of corrupt rows blocks later valid rows | the same: reported by key, not swept; a persistent corrupt row consumes the slice |

### The concrete divergence that matters operationally

- On **LV-RET**, a member who leaves and rejoins and leaves again in the same second is safe: the
  second leave has a new `departure_id`, the stale observation is skipped, and XP survives. This is
  pinned by `stale_observation_cannot_remove_a_repeated_departure_at_the_same_second`.
- On **RJ2**, that same sequence is safe **only if the member's roles or departure kind changed**.
  A re-save with identical roles and kind in the same second is indistinguishable from the observed
  row and **is purged**. This is pinned by `identical_resave_in_the_same_second_is_indistinguishable`
  and documented in `docs/verification/ROLE-MEMORY-REPOSITORY.md`.

Do not assume the stronger LV-RET guarantee transfers to RJ2. If RJ2 ever needs to survive a
same-second re-save with unchanged roles, it needs a per-departure identity like LV-RET's
`departure_id` — that is a future design decision, not something this drill changes.

### Two more differences worth knowing

- **RJ2's digest is not cryptographic.** It is FNV-1a 64 over `"<roles>|<kind>"`. It only has to
  tell a changed row from the observed one. A 64-bit collision is theoretically possible.
- **LV-RET's purge touches two tables.** It is all-or-nothing across `xp_left` and `xp_members`,
  and it refuses to delete XP if `xp_members` is absent (`missing_levels`). RJ2's purge touches one
  table and has no such precondition.

## Untested cases (not covered by this drill)

These are **not** verified here. They are gaps, not findings.

- **Concurrency.** Both stores rely on SQLite transaction locking for safety against another
  connection, but **no multi-connection or concurrent-writer test ran**. Every test here is
  single-connection, in-memory.
- **A real on-disk database.** Everything used `Connection::open_in_memory()`. WAL behaviour,
  file locking, crash-mid-transaction, and `VACUUM`/file-copy semantics were not exercised.
- **A restore or a backup.** LV-RET's docs explicitly say an `Observed` key is valid only on the
  originating database and must be discarded across a restore. No restore was simulated.
- **The RJ2 `purge` DELETE's own `guild` predicate.** M2 shows no test detects its removal
  (the in-transaction re-read covers for it). A test that pins the predicate itself, or that
  pins the re-read, does not exist. See the M2 note above.
- **Multi-process and multi-connection purge races.** Not simulated.
- **Scale.** The largest fixtures are 20,000 seeded operations and a 501-row batch. Behaviour at
  millions of rows, or with a guild holding more than 500 expired rows per sweep, is untested.
- **A live Discord event.** No leave, kick, rejoin or ban event was produced. The policy layer
  (`decide`, `policy::due`) is exercised by unit tests only.
- **Wiring.** Neither store is wired: no startup migration, no purge job, no command. `migrate` is
  never called at startup for either feature.
- **The unbounded corrupt-row backlog.** A page full of old corrupt rows blocks later valid rows in
  both stores. The documented recovery step is not implemented and was not tested.
- **`XP_RETENTION_MODE` / `XP_RETENTION_DAYS` are not registered in `KNOWN_KEYS`**
  (`src/app_config/keys.rs:3`), so they cannot be set through the normal settings path. The
  tests inject a lookup closure directly. (`ROLE_MEMORY_TTL_DAYS` *is* registered, so RJ2's TTL
  is settable in the normal way.)

## How to rerun this drill with in-memory SQLite

All commands are offline and locked. Set a fresh, isolated target directory so the drill never
shares build artefacts with another job:

```bash
# From the repository root. Windows path shown; a POSIX path works the same way.
export CARGO_TARGET_DIR="C:/Users/anose/AppData/Local/hermes/profiles/coder-5/cache/scratch/rj-lv-drill-target"

# 1. The two retention stores, individually.
cargo test --locked --offline --bin discord-moderation-hub role_memory::repository
cargo test --locked --offline --bin discord-moderation-hub levels::retention

# 2. The whole suite, to confirm the drill did not disturb anything.
cargo test --locked --offline --all-targets

# 3. Style and lint gates.
cargo fmt --all -- --check
cargo check --locked --offline --all-targets
cargo clippy --locked --offline --all-targets -- -D warnings
```

Notes for a rerun:

- `--offline` requires the crate cache to already be populated; `--locked` refuses to change
  the lockfile. Neither the lockfile nor the manifest is modified by this drill.
- This is a binary crate, so `--bin discord-moderation-hub` selects the unit tests. There is no
  `--lib` target.
- To run a single drill case by name, add the test path after the filter, for example:
  `cargo test --locked --offline --bin discord-moderation-hub role_memory::repository::tests::guild_isolation`.
- Every test opens its own `Connection::open_in_memory()`, so **no database file is created and
  nothing is left on disk**. A rerun needs no cleanup step and cannot touch a real database.
- To reproduce the RED half, copy the tracked tree to a scratch directory
  (`git archive HEAD | tar -x -C <scratch>`), remove one of the four compare-and-delete guards
  listed in the RED table above, and re-run the two filtered commands. **Use a separate clean
  copy per mutation**: running two mutations at once hides which guard each failing test
  actually covers, and it is what made the M2 result look wrong on the first pass. The scratch
  copy needs the full tracked tree, including the root `config.example.toml` and `.env.example`
  files and the `docs/examples/` directory, because the build `include_str!`s them.

## Limits of this drill

- It is **documentation of an observation**, not new runtime behaviour. No source file outside
  `docs/qa/RETENTION-ROLLBACK-DRILL.md` was changed.
- The drill reports only what the named existing tests actually assert. Where a guarantee is
  asserted in prose but not pinned by a test, it is listed above as untested rather than claimed.
- The RED half used a scratch copy of the tree. The mutations were never present in the committed
  worktree, and the worktree was verified clean before and after.
- No service was started, no network call was made, no `.env` was read, no production or real
  database was opened, and nothing was pushed.
