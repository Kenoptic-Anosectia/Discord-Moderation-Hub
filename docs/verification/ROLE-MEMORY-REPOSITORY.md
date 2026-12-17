# Role memory repository (RJ2)

`src/role_memory/repository.rs` stores what RJ1 (`policy.rs`) decides. It reads no clock,
holds no Discord types, and runs no migration at startup: nothing calls `migrate` yet
(an owner gate). Wiring, the purge job runner and the commands are later cards.

## Stored (table `role_memory`, migration v1 via `storage::migrate`, feature `role_memory`)

- `guild`, `user`: TEXT decimal ids; primary key `(guild, user)`. Every query names its guild.
- `roles`: TEXT, ascending canonical decimal ids joined by `,`. One row per member keeps an
  upsert a single atomic write, and TEXT cannot lose u64 precision (ids above `i64::MAX`
  round-trip). The text is strictly ascending, so it equals the policy's sorted set.
- `kind`: `left` or `kicked`. `saved_at`: INTEGER unix seconds (the record's `left_at`).
- Index `role_memory_sweep (guild, saved_at)` serves `due` (oldest first).
- NOT stored: names, nicknames, messages, role names, reasons.

## Behaviour

- `save` upserts (delete then insert in one transaction): `Inserted` or `Replaced`. The policy
  decides whether to save. `SavedRecord` is built only by the policy: it rejects a zero guild
  or user id, an empty set and more than 250 roles, and removes zero role ids, the guild id
  (`@everyone`) and duplicates. `save` rebuilds through the policy and refuses any difference.
- `load` rebuilds through `SavedRecord::new` and demands canonical stored text. Bad id text,
  zero, negatives, leading zeros, duplicates, descending order, the guild id in the set, an
  empty or oversize set, an unknown kind or a non-integer time: `CorruptRow`.
- `forget` (ban, `/rolememory forget`): true if a row existed. `count(guild)` counts all rows.
- `due(guild, now, limit, settings)`: reads at most `min(limit, MAX_BATCH = 500)` rows, oldest
  first, and passes them to `policy::sweep_expired`; the repository has no expiry arithmetic.
  Age equal to the TTL is kept, one second more is due; a row saved after `now` is a clock
  anomaly and is never purged. `settings` was added to the card's signature (the TTL).
- `due_after(guild, now, limit, after, settings)` (`src/role_memory/repository.rs`) returns
  `DuePage { batch, next }`, using keyset `(saved_at, length(user), user)` so a sweep can
  continue past a non-actionable or corrupt page (`due` calls `due_after(..., None, settings)`).
- Corrupt rows do not poison a batch: `DueBatch.corrupt` lists their user ids and
  `unkeyed_corrupt` counts rows whose user key is unreadable. Never deleted by `due`.
- `purge(guild, keys)`: one transaction. A `PurgeKey` (built only by `PurgeKey::observing`)
  carries `user`, `saved_at` and a digest of the roles and kind that `due` saw. For every key
  the CURRENT row is read inside the transaction and deleted only if it is still readable
  AND equals that observation; the DELETE repeats the comparison. A gone, damaged or changed
  row is SKIPPED, not an error, and the rest are deleted; a storage failure rolls back the
  whole batch. More than 500 keys or a zero id: `InvalidInput`.
- `RepoError` codes: `corrupt_row`, `invalid_input`, or the storage code. No SQL, ids or role
  lists appear in `Display`/`Debug` (sentinel test); `PurgeKey` and `DueBatch` redact.

## Limits

- The digest is FNV-1a 64 of `"<roles>|<kind>"`, not cryptographic. A re-save in the same
  second with IDENTICAL roles and kind is indistinguishable from the observed row and is
  purged (the content is the same, nothing is lost). Different roles or kind, a later
  `saved_at`, or damage is spared. A 64-bit collision is possible in theory only.
- Safety against other connections rests on SQLite transaction locking: a busy or stale
  snapshot is a `Storage` error, never a wrong delete. No multi-connection test ran.
- `due` (with `after = None`) reads only the first page; callers must pass `DuePage.next` to
  `due_after` to advance past a non-actionable page. Not wired into the running bot (`main.rs`
  declares `mod role_memory;` only).
- Unreadable user keys cannot be addressed through the u64-keyed `forget`.

## History: RED to GREEN test differences (round 1, 0c12c4d to e86b2c0)

GREEN e86b2c0 also changed the test module; round 1 did not say so. History is kept as is.
(1) Fixture "21" in `corrupt_rows_are_reported_per_row` was `Integer(5)` in `roles`; TEXT
affinity stores that as text "5", a VALID row, so it was never corrupt (RED failed only
because the stub refused everything). GREEN used `Blob(b"5")`, a true non-text value.
(2) In the sentinel test the `due` call moved after the corrupt row insert; before, the
asserted `corrupt_count: 1` could not hold. Round 2 pins (1) with a characterization test and
its GREEN commit leaves the test module byte-identical to its RED commit.

## Tests

In-memory SQLite, 32 tests in `src/role_memory/repository.rs`: extreme round trip, upsert,
guild isolation, forget, caps
(0/1/499/500/501), exact TTL edge, stale and same-second purge, damage between `due` and
`purge` (7 shapes), mixed batch, rollback and retry, digest known answers, 15 corrupt shapes,
migration twice, sentinels, a seeded 20,000-operation model sweep. Round 2 RED: 6 of 25 fail.
