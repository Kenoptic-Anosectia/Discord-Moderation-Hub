# Log routing policy (LG2)

Status: pure policy only. Nothing calls it yet. No serenity types, no I/O, no clock read, no
randomness, no commands, and no runtime wiring. Ships OFF; removable by deleting `src/log_routing/`
and the single `mod log_routing;` line in `src/main.rs`.

## Files

- `src/log_routing/mod.rs` — module entry (`pub mod policy;` + single dead_code allow).
- `src/log_routing/policy.rs` — `LogEvent`, `Preset`, `RouteSettings`, `Tri`, `Context`,
  `DropReason`, `Decision`, `decide`, and unit/property tests.
- `src/main.rs` — adds `mod log_routing;`.

## Settings (`RouteSettings::from_lookup`)

All keys are read via `Fn(&str) -> Option<String>`. Invalid values refuse the key and name only
the key and error kind (`invalid`, `duplicate`, `too_many`); values and IDs are never echoed.

- `LOGROUTE_MODE`: `off` | `shadow` | `live` (default `off`; unknown value reads as `off`).
- `LOGROUTE_DEFAULT_CHANNEL_ID`: optional non-zero `u64` channel ID.
- `LOGROUTE_PRESET`: `all` | `moderation` | `minimal` | `off` (default `all`).
  - `all`: all 20 events.
  - `moderation`: `member_ban`, `member_unban`, `member_timeout`, `mod_action`,
    `message_bulk_delete`, `member_join`, `member_leave`.
  - `minimal`: `member_ban`, `member_unban`, `mod_action`.
  - `off`: no events (unless explicitly routed).
- `LOGROUTE_ROUTES`: comma-separated `EVENT=CHANNEL_ID` (max 30 entries; unknown event, duplicate
  event, empty entry, or bad/zero ID refuses the whole key).
- `LOGROUTE_DISABLED_EVENTS`: comma-separated event codes (max 20 entries).
- `LOGROUTE_IGNORE_CHANNEL_IDS`, `LOGROUTE_IGNORE_ROLE_IDS`, `LOGROUTE_IGNORE_USER_IDS`:
  comma-separated non-zero `u64` lists via `crate::settings::parse_id_list` (max 100 entries each).
- `LOGROUTE_IGNORE_BOTS`: `true` | `false` (default `false`).

## Decision order (`decide`)

Evaluated strictly top-to-bottom; first match wins:

1. Mode `off` -> `Drop(mode_off)`.
2. `guild_is_home != Tri::Yes` (foreign or unknown) -> `Drop(foreign_guild)` (fail closed).
3. `private_source != Tri::No` (private or unknown) -> `Drop(private_source)` (fail closed).
4. Event in `LOGROUTE_DISABLED_EVENTS` -> `Drop(event_disabled)` (wins over preset and routes).
5. Event not in preset AND no explicit route -> `Drop(not_in_preset)` (explicit route enables an
   event even outside the preset).
6. Ignore checks in order:
   - `source_channel` in `LOGROUTE_IGNORE_CHANNEL_IDS` -> `Drop(ignored_channel)`.
   - `category` in `LOGROUTE_IGNORE_CHANNEL_IDS` -> `Drop(ignored_category)`.
   - any `actor_roles` in `LOGROUTE_IGNORE_ROLE_IDS` -> `Drop(ignored_role)`.
   - `actor` in `LOGROUTE_IGNORE_USER_IDS` -> `Drop(ignored_user)`.
   - `ignore_bots && actor_is_bot == Tri::Yes` -> `Drop(ignored_bot)`.
7. Destination = explicit route for `event`, else `default_channel_id`, else `Drop(no_destination)`.
8. Loop and ignore guard: if destination is in `LOGROUTE_IGNORE_CHANNEL_IDS`, OR (`event` is
   `message_delete`/`message_edit`/`message_bulk_delete` AND `source_channel == Some(destination)`),
   -> `Drop(destination_ignored)`.
9. Otherwise `Send { channel, shadow: mode == Mode::Shadow }`.

## Guarantees and verification

- Deterministic, total, bounded: tested with empty inputs, 10k-char strings, and `u64` extremes.
- Privacy: custom `Debug` on `RouteSettings`, `Context`, `Decision`, and `Display`/`Debug` on
  `SettingsError` print counts and codes only (verified by sentinel tests).
- Verification: exhaustive `LogEvent` (20) and `DropReason` (12) code tables, 20x4 preset matrix,
  grammar/refusal table, exact limit boundaries (30/31 routes, 20/21 disabled, 100/101 ignore IDs),
  precedence/ignore/loop tests, and a 20,000-case seeded invariant sweep.
