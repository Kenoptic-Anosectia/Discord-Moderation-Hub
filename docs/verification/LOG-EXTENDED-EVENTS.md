# Extended log events policy (LG3)

Status: pure policy only. Nothing calls it yet. No serenity types, no I/O, no clock read, no
randomness, no storage. Ships OFF. Remove by deleting `src/log_routing/extended.rs`, this file
and the `pub mod extended;` line in `src/log_routing/mod.rs`. No neighbour changes.

## What is stored

Nothing. `classify` is a pure function; time is an injected `i64` of unix seconds. Facts and
plans hold ids, flags and counts only: no field can carry a name, text, URL or token.

## Config keys (not registered in KNOWN_KEYS; a wiring card does that)

- `LOGEXT_MODE`: `off` | `shadow` | `live`, default `off`; an unknown value reads as `off`.
- `LOGEXT_ENABLED_KINDS`: comma list of kind codes, default empty (nothing enabled). An
  unknown, duplicate or empty entry refuses the key; the error names the key, never the value.

Kind codes (11): `thread_create`, `thread_update`, `thread_delete`, `stage_start`, `stage_end`,
`sticker_change`, `scheduled_event_create`, `scheduled_event_update`,
`scheduled_event_delete`, `soundboard_change`, `webhook_update`.

## Delegation (nothing re-implemented)

Each kind is routed as an existing LG2 event, so `LOGROUTE_*` presets, per-event routes,
disabled events, ignore lists and default channel apply unchanged: thread/scheduled create ->
`channel_create`; thread/scheduled delete -> `channel_delete`; thread update, stage start/end,
scheduled update, webhook update -> `channel_update`; sticker, soundboard -> `emoji_change`.
Privacy exclusions come from `privacy_scope::may_log`. A thread's parent channel is checked
against the ignore list by asking the router again with the parent as the source.

## Order (first match wins)

1 `ext_off` 2 `kind_not_enabled` 3 `malformed_facts` 4 `stale_event` 5 `no_change`
6 `unknown_lookup` 7 `privacy_excluded` 8 `route_<reason>` (LG2 drop reason) -> else a plan.

## Exact boundaries

- Changed count: 100 accepted, 101 `malformed_facts`. Update-like kinds (`thread_update`,
  `scheduled_event_update`, `sticker_change`, `soundboard_change`) need at least 1.
- Event age: 3600 s accepted, 3601 `stale_event`. Future: 60 s accepted, 61 malformed.
- Time subtraction overflow (i64 extremes) is `malformed_facts`.
- Kinds needing a channel (thread, stage, webhook) without one are malformed; sticker,
  soundboard and scheduled events may have none. A channel with no guild or id is malformed.
- Any unresolved parent, category or move lookup is `unknown_lookup`, even if nothing is
  excluded. Private, ticket or unknown-private sources never log (`route_private_source`).
- Mode: a plan is `apply = true` only when `LOGEXT_MODE` AND `LOGROUTE_MODE` are both `live`.
- Webhook plans are `counts_only` (no name); the rest are `names_allowed` for public subjects.

## What later cards must do

- Register both keys in `src/app_config/keys.rs` and `config.example.toml` (drift guard).
- Build facts from events; pass unresolved lookups as `ParentResolution::Unknown`, never
  `None`; set `private_source` for private threads and ticket channels, `Unknown` if unsure.
- Render a plan without reading any URL or token, and show names only under `names_allowed`.
- Send through the log outbox; on `apply = false` only record the decision.
- Remove `#![allow(dead_code)]` in `src/log_routing/mod.rs` once wired.
