# Log routing shadow counter (LG-COUNT)

Status: pure counter only. Nothing calls it yet. No serenity types, no I/O, no clock read, no
randomness, no writer, no sender, and no runtime wiring. Removable by deleting
`src/log_routing/shadow.rs` and the single `pub mod shadow;` line in `src/log_routing/mod.rs`.
Files: `src/log_routing/shadow.rs` — `Outcome`, `Counts`, `Aggregate`, `ShadowCounter`,
`hour_bucket`, and the unit tests. `src/log_routing/mod.rs` — adds `pub mod shadow;` beside the
existing `pub mod events;`.

`ShadowCounter::observe(Decision)` counts what the pure policy (`policy::decide`) decided;
`ShadowCounter::aggregate(now)` hands out one aggregate per hour.

- The counter runs in `shadow` mode only. In `off` and `live` it observes nothing and emits
  nothing, so it can never stand in for the live path.
- `Decision::Send` is counted as `would_send`; `Decision::Drop(reason)` is counted under that
  reason's stable code. The channel id of a send is never kept.
- The clock is injected: the hour comes in with the call as `now` (unix seconds). The hour
  bucket is `now / 3600`, rounded toward negative infinity.
- One aggregate per hour: the first call opens the window and reports nothing; the first call in
  the next hour returns the aggregate of the hour that ended and resets the counts; further
  calls in the same hour return nothing.
- No send interface: there is no way to send a message from this module.

## The exact output keys

An aggregate holds `hour`, `would_send` and one `drop:<reason>` per drop reason that was
counted. A reason that was never counted has no key at all. `keys()` returns them in the
canonical order (hour, would_send, then the drop reasons in the order of `DropReason::ALL`);
`value(key)` returns the value under one key; `Display` writes the line as `key=value` pairs in
that same order. The three key names are `OUTPUT_HOUR`, `OUTPUT_WOULD_SEND` and `OUTPUT_DROP`;
the `OUTPUT_` prefix is deliberate, because `KEY_` is reserved for environment settings.

The twelve drop reasons keep the policy's stable codes: `mode_off`, `foreign_guild`,
`private_source`, `event_disabled`, `not_in_preset`, `ignored_channel`, `ignored_category`,
`ignored_role`, `ignored_user`, `ignored_bot`, `no_destination`, `destination_ignored`.

## Verification

- Counts are taken from `policy::decide`: a sent event counts as `would_send`, a foreign guild
  and a private source count under their own reasons. A mapped fixture (`events::map` ->
  `policy::decide`) drives the same path.
- `off` and `live` are driven through `observe` and `aggregate`: no count and no aggregate, at
  any hour.
- The hourly emission is asserted: one aggregate at the hour boundary, none before it, none
  again in the same hour, and the counts of an emitted hour are reset.
- Every drop reason is counted under its own key, and the exact key set is asserted for both a
  mixed hour and an empty hour. The emitted line is asserted key by key.
- A sentinel test asserts that `Debug`, `Display` and the emitted line contain no channel id,
  actor id, role id, name or message text, and that two sends to different channels are
  counted identically, so no destination survives.
- Determinism, totality and the width of the hour bucket are checked.
