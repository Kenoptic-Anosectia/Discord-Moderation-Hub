# Levels XP retention (LV-RET)

A member who leaves or is kicked keeps their existing XP for one year by default. If they
return during that window, clear the departure marker and leave XP and level data untouched.
Only marked departures are eligible for the sweep. A ban asks to delete XP and the departure
marker immediately, even in `off`; it is not capture. `shadow` describes the live action
without authorizing writes. Ordinary leave and rejoin actions do nothing in `off`.

## Policy and storage

- `XP_RETENTION_MODE` defaults to `off`; unknown values select `off`. Mode spelling is
  case-insensitive and trimmed, as in the shared settings helper.
- `XP_RETENTION_DAYS` defaults to `365`; accepts whole decimal days from `30` through `1095`.
  On a parse error no settings are returned: keep retention off and report only the key.
  These keys are not registered in `KNOWN_KEYS` yet.
- The repository delegates the time rule to `policy::due`: at exactly `days × 86,400`
  seconds it keeps the record; one second later it is due. A future timestamp is counted
  as a clock anomaly, never due. Unix seconds and the configured days come from the caller.
- Migration v1 for `levels_retention` adds the `xp_left` side table and its sweep index.
  It stores canonical guild and user IDs as text, Unix seconds, and a departure identity.
  `xp_left_sequence` stores only a monotonic counter, not member data. No names, messages,
  or XP values are copied; the existing `xp_members` schema does not change.
- A sweep reads the oldest slice (up to 500 rows per guild; ties by stored user text). Its
  anomaly and corrupt-row reports describe that slice, not the entire guild. Corrupt rows
  are reported by key and not swept. Persistent corrupt rows can consume the slice.
- The purge accepts at most 500 observations. It deletes the marker and XP in one
  transaction only when guild, user, time, and departure identity still match the observed
  row. A rejoin and new leave in the same second still changes the identity. Changed,
  missing, and invalid markers cannot be used to purge XP. Missing `xp_members` refuses
  deletion with `missing_levels`; storage failures roll back the batch.

## Not wired

The migration is not run at startup. Later cards own the leave/ban/rejoin hooks, purge
job, config key registration, and cutover text. Wiring must order membership writes,
recheck membership when state is uncertain, and never sweep present members or execute a
shadow decision. Use observations only against the originating database and discard them
across restores or configuration changes. No live database or Discord behavior was tested.
