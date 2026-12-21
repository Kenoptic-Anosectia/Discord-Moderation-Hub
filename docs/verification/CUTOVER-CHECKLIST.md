# Cutover Checklist — per-feature, per-bot

> **Inspected base:** `e290a1a434793cb3823d3afec30e6ca8a118d619` (the integrated state after
> waves 12-16). Everything in this document was read out of the tracked tree at that commit.
> **Historical base:** `9cdaf86b406788e91eaa8123bdef046702d5295c` (the Wave 6 clean landing). It
> is quoted where the prose describes what that landing added; it stays in the text as history.
> Between the two bases the wiring **did** change: the voice-room shadow hook, the log-routing
> shadow observer and the migration settings that startup reads and carries are on `main`. The
> four adapters are still **built, not wired**, and so is everything waves 12-16 added.
>
> Wiring on `main` at `e290a1a434793cb3823d3afec30e6ca8a118d619`, not live approval. Key names
> are literal; supply your own IDs, paths and templates privately.
> Config file: WIRED. The settings file is read from the path in the `CONFIG_PATH` environment
> variable and defaults to config.toml in the working directory. It wins over the environment
> for non-secret keys.
> `DISCORD_TOKEN`, secret-named
> keys and `CONFIG_PATH` stay environment-only. An unreadable, oversized or invalid file
> refuses to start; a missing file keeps environment-only behaviour. `.env` is read only from
> the working directory. Startup prints `.env: loaded|none|unreadable`, then
> `Config file: loaded (N keys)|none`, then `Config unknown keys:` and
> `Config env keys to move:`, each a list of names only, or `none`
> (`src/app_config/startup.rs`: `load`). The settings file is never committed; the tracked
> non-secret example is `../../config.example.toml` (copy it to the settings file; every
> setting in it is commented out).

**Three labels only.** **WIRED (default off)**: a feature starts with valid opt-in settings.
Preflight and the job runner inherit opt-in from their consumers; the existing logger is the
baseline exception: it runs with the bot and has no off switch. **BUILT, NOT WIRED**: code and
tests exist but startup, commands and the event router do not call it. **NOT BUILT**: no
implementation on this base.

**Single-writer rule.** Disable the OLD bot's feature first, then enable the new bot's writer.
Real shadow modes do not write to Discord; when none exists, use a separate staging app and
private guild or skip the switch. Config changes require a restart. Keep the old settings and
verified offline DB backups; record the date, startup lines and test outcomes without private data.
Set `GUILD_ID` to the home guild. `CORE_DB_PATH` is shared storage and must not alias the
tickets or reaction-role DB. `STAFF_ALERT_CHANNEL_ID` is optional.

## Wave 6 and after — what this refresh covers

Wave 6 is the integration batch that landed on `main` as
`integration/skynet-wave6-clean-landing` == `9cdaf86b406788e91eaa8123bdef046702d5295c`.
This base adds **policy, storage and test** work only. Every Wave 6 addition is a pure or
offline building block; **none of it is wired into startup, the slash-command list or the
event router.** The Wave 6 items are therefore **BUILT, NOT WIRED**, and none is a cutover
candidate on this base.

| Wave 6 item | Source | Status on this base |
| --- | --- | --- |
| Permission model (PM1) | `src/permissions/policy.rs` | BUILT, NOT WIRED (`src/permissions/mod.rs`: `#![allow(dead_code)]`) |
| Role memory repository (RJ2) | `src/role_memory/repository.rs` | BUILT, NOT WIRED (`src/role_memory/mod.rs`: `#![allow(dead_code)]`) |
| Stats history (ST3) | `src/stats_history/policy.rs` | BUILT, NOT WIRED (`src/stats_history/mod.rs`: `#![allow(dead_code)]`) |
| Alt-signal policy (VP2) | `src/alt_signal/policy.rs` | BUILT, NOT WIRED (`src/alt_signal/mod.rs`: `#![allow(dead_code)]`) |
| Levels XP retention (LV-RET) | `src/levels/retention.rs` | BUILT, NOT WIRED (`src/levels/mod.rs`: `#![allow(dead_code)]`) |
| Moderation tools policy (MO3a) | `src/mod_tools/policy.rs` | BUILT, NOT WIRED (`src/mod_tools/mod.rs`: `#![allow(dead_code)]`) |
| Challenge token (VP3) | `src/challenge_token/policy.rs` | BUILT, NOT WIRED (`src/challenge_token/mod.rs`: `#![allow(dead_code)]`) |
| QA baseline index | `docs/qa/BASELINE-STATUS.md` | Documentation only; no runtime effect |

`src/main.rs` declares these modules (`src/main.rs`: 2 `alt_signal`, `src/main.rs`: 15 `levels`,
`src/main.rs`: 19 `mod_tools`,
`src/main.rs`: 20 `moderation`, `src/main.rs`: 21 `permissions`, `src/main.rs`: 27 `role_memory`,
`src/main.rs`: 37 `stats_history`,
`src/main.rs`: 43 `verification`), but `src/features.rs`: `plan_features`
plans only flash, safeword, reaction roles, welcome, embeds, bump and the log outbox, and
`src/main.rs`: `framework_commands` registers only `/age-verified`, `/reactionrole`, the ticket
commands (when `TICKETS_ENABLED`), `/safeword`, `/embed` and `/bump`. A declared module is not
a wired feature: the label follows the caller, not the `mod` line.

### The four built-but-unwired adapters

After Wave 6, four **adapters** were added, and all four are still on the inspected base. Each
adapter is a thin, pure shell around a
policy that already existed: it answers "what would happen?" and returns counts, without
touching Discord, the clock or a database. **All four are BUILT, NOT WIRED.** None of them is
planned by `plan_features`, none of them has a registered command, none of them has a job kind
in the runner, and **none of them may be enabled on this base.** There is no enablement and no
live evidence for any of them — the evidence is the offline test suite and each adapter's own
verification document.

| Adapter | Source | Status on this base | Own document |
| --- | --- | --- | --- |
| `statdocks/shadow` | `src/statdocks/shadow.rs` | BUILT, NOT WIRED — composed by `src/features.rs`: `compose_statdocks`, but no caller in `src/main.rs` starts it | `docs/verification/STATDOCKS-SHADOW.md` |
| `data_requests/preview` | `src/data_requests/preview.rs` | BUILT, NOT WIRED — no caller outside the module | `docs/verification/DSR-PREVIEW.md` |
| `role_memory/preview` | `src/role_memory/preview.rs` | BUILT, NOT WIRED — no caller outside the module | `docs/verification/ROLE-MEMORY-PREVIEW.md` |
| `mod_tools/scoped_summary` | `src/mod_tools/scoped_summary.rs` | BUILT, NOT WIRED — no caller at all outside its own `pub mod` line | `docs/verification/MOD-TOOLS-POLICY.md` |

**How the "not wired" label was checked.** For each adapter the tracked tree at the inspected
base was searched for a caller. The only references outside the four modules are the `mod`
declarations in `src/main.rs` (`src/main.rs`: 8 `data_requests`, `src/main.rs`: 19 `mod_tools`,
`src/main.rs`: 27 `role_memory`, `src/main.rs`: 34 `statdocks`) and the `pub mod` lines inside
the modules themselves (`src/statdocks/mod.rs`: 18, `src/data_requests/mod.rs`: 5,
`src/role_memory/mod.rs`: 5, `src/mod_tools/mod.rs`: 11). Every `crate::` reference is an
import **inside the module's own files**, and the two `role_memory` strings in
`src/data_requests/policy.rs`: 58 and `src/data_requests/policy.rs`: 868 are a store **name**,
not a code reference. `src/features.rs` can compose the statdocks shadow, but no caller in
`src/main.rs` starts it, and the other three have no caller outside their own module.

**What each adapter is, and what it is not.**

- **`statdocks/shadow`** (`simulate`, `src/statdocks/shadow.rs`: 186) simulates the channel
  renames the statdocks policy would make and returns redacted counts only. No Discord client,
  no HTTP port, no endpoint. The report carries counts such as `renames_simulated` and
  `budget_remaining`; no channel id, channel name, member count or template can be read out of
  it. Its memory is deliberately not the live memory, so a simulated run can never be handed to
  a live path. **Not wired:** nothing calls it, so no simulated rename reaches any channel.
- **`data_requests/preview`** (`preview`, `src/data_requests/preview.rs`: 75) turns the
  data-request policy's decision into counts. `off` returns no counts; `shadow` and `live`
  produce the same projection and neither can apply it. It takes synthetic relationship facts
  and store counts, never identifiers or timestamps. **Not wired:** no command and no handler
  calls it, so no export, erasure or opt-out is affected.
- **`role_memory/preview`** (`preview_restore`, `src/role_memory/preview.rs`: 69) is the
  boundary in front of the role-memory policy. It checks that the home guild matches the saved
  record and the current facts, that the facts name that member, and that the role facts are
  complete and consistent; a missing or contradictory fact blocks the whole preview rather than
  being filled in with a default. It returns a hypothetical eligible count and counts by
  skip-reason code, or a single block reason — no grant list, no identifiers, no timestamps.
  **Not wired:** nothing calls it, so no member's roles are saved or restored by it.
- **`mod_tools/scoped_summary`** (`scoped_moderator_summary`, `src/mod_tools/scoped_summary.rs`:
  9) narrows the moderation activity summary to one guild. A missing or zero guild is refused
  before the window or the `top` limit are looked at; for a valid guild the existing
  `moderator_summary` rules apply unchanged. **Not wired:** it is the one adapter of the four
  with no caller at all beyond its own `pub mod` line, so no summary is produced anywhere.

**Historical test SHAs (preserved).** The adapters landed on these commits; the RED/GREEN pairs
below are quoted exactly as their own verification documents record them.

| Adapter | Landing commit | Historical test SHAs |
| --- | --- | --- |
| `statdocks/shadow` | `e1c238e` | RED `80d9b55` → GREEN `e544686`; strengthened by `0d33654` and `fb7b3c9` |
| `role_memory/preview` | `e6409b0` | recorded in `docs/verification/ROLE-MEMORY-PREVIEW.md` |
| `mod_tools/scoped_summary` | `f32424e` | recorded in the module's own tests |
| `data_requests/preview` | `49dabbb` | RED → GREEN recorded in `docs/verification/DSR-PREVIEW.md` |
| Statdocks staging guide | `510be8c` | the hourly-window row at the edge |
| Role-memory retention drill | `0351972` | the synthetic retention rollback drill |
| Architecture alignment | `6d397bd` | the Wave 6 tree alignment |

The historical base `9cdaf86b406788e91eaa8123bdef046702d5295c` and the historical test SHAs
above stay in this document as history. They are **not** a claim that the wiring moved.

## Waves 12-16 — landed, and what it does not change

Seven additions landed on `main` after the four adapters. None of them is a cutover candidate
and none of them may be enabled on this base.

- **Migration probe and inventory** (`src/storage.rs`): `probe` reports a store's version
  without writing, and has no startup caller. See [migration gate](MIGRATION-GATE.md).
- **Approval parser and settings** (`src/storage/approvals.rs`): startup reads
  `MIGRATION_APPROVALS` and `MIGRATION_BACKUP_VERIFIED` and carries the parsed tokens in
  `Settings`. **Nothing reads that result, so no startup gate exists on this base**: every
  store still opens and migrates exactly as it did before.
- **Shadow report core** (`src/shadow_report.rs`): counts decisions and writes redacted lines;
  no caller. See [shadow report](SHADOW-REPORT.md).
- **Shadow settings keys** (`SHADOW_ALL`, `SHADOW_REPORT_INTERVAL_SECS`): registered and
  inert; setting them changes no behaviour.
- **Statdocks snapshot conversion** (`src/statdocks/runtime.rs`): the cache-to-snapshot adapter
  exists; the shadow scheduler is still composed only in tests, so no channel name changes.
- **Starboard observation outcome** (`src/starboard/policy.rs`): pure, unattached.
- **Data-request policy, inventory and preview** (`src/data_requests/mod.rs`): all unwired.

The evidence layers below are unchanged: these additions are layer 1 to layer 3 work, not
layer 4. Do not describe a passing test as a live capability.

## The four evidence layers

Before any feature below may be enabled, the owner must be able to point at evidence in
**all four** layers. A missing layer is a stop condition, not a note.

| Layer | What it proves | What it does NOT prove |
| --- | --- | --- |
| **1. Reviewed policy** | A reviewed decision document states the rules and the refusals (one document per feature under `docs/verification/`), with a stable code for every refusal. | That any code reads those rules. |
| **2. Repository** | The storage layer persists and re-reads the facts the policy decided, with its own migration and rollback story. | That the repository is opened, or opened on the right file. |
| **3. Integration tests** | Local tests drive the real production code over synthetic fixtures, injected I/O and in-memory SQLite. | That the feature starts, registers or reaches Discord. |
| **4. Real runtime wiring** | `plan_features` plans it, `framework_commands` or the router registers it, the startup report shows the expected plan and preflight lines, and the job runner owns its kinds. | That the Discord behaviour is correct in production. |

A feature with layers 1–3 but no layer 4 is **BUILT, NOT WIRED**. Do not enable it, and do not
describe a unit or integration test as "verified live".

## YAGPDB
### Flash timer — WIRED (default off)
1. **Pre-checks:** Save YAGPDB's settings. Set `FLASH_CHANNEL_IDS`, optional `FLASH_PING_ROLE_ID`,
   `FLASH_DELAY_SECS` and `FLASH_INCLUDE_THREADS`. Live also needs `CORE_DB_PATH` and the runner.
2. **Shadow:** `FLASH_MODE=shadow`; try a synthetic attachment: expect no notice or deletion.
   Flash channels join the message-log exclusions even in shadow.
3. **Handover:** Disable YAGPDB flash, then set `FLASH_MODE=live` and restart.
4. **Verify:** `Feature flash on: mode=live`, `Preflight flash: ready`, the runner line. A human
   attachment gets a notice; both expire after the delay and the logger mirrors neither. Watch
   alerts for `flash_source_schedule_failed` or `flash_delete_forbidden`.
5. **Rollback:** Drain pending deletes or remove leftover test media first. `FLASH_MODE=off`,
   restart, restore YAGPDB. Job rows remain; a runner without flash can abandon them.
6. **Evidence:** `src/features.rs`: `plan_flash`; `src/flash/runtime.rs`: `FlashFeature`.

### Safeword — WIRED (default off)
1. **Pre-checks:** Record the old reaction and role set. Set `SAFEWORD_CHANNEL_ID`,
   `SAFEWORD_MESSAGE_ID`, `SAFEWORD_EMOJI_ID`, `SAFEWORD_ROLE_ID`, `SAFEWORD_RESTRICTED_ROLE_IDS`.
   Check `SAFEWORD_DM`, `SAFEWORD_DEFER_GRANTS`, `PROTECTED_ROLE_IDS`; optional `STAFF_ROLE_ID`
   (strike/clear) and `STAFF_ALERT_CHANNEL_ID`.
2. **Shadow:** `SAFEWORD_MODE=shadow`; exercise add/remove with a test member: no role swap or
   DM. Use the startup verdict; the shadow summary is not printed.
3. **Handover:** Wait until no member is on safeword. Disable YAGPDB safeword, then set
   `SAFEWORD_MODE=live` and restart. YAGPDB snapshots are not imported.
4. **Verify:** `Feature safeword on: mode=live`, `Preflight safeword: ready`; check swap, restore
   and DMs. `/safeword status` shows `active` then `idle`. `staff_role_unset` denies strike/clear.
   Startup reaction reconciliation is not wired.
5. **Rollback:** Resolve active swaps; `SAFEWORD_MODE=off`, restart, restore YAGPDB.
   `safeword_state` stays on disk; toggling off does not restore roles.
6. **Evidence:** `src/features.rs`: `plan_safeword`, `wire`; `src/main.rs`: `framework_commands`.

### Rules embeds (`/embed` managed posts) — WIRED (default off)
1. **Pre-checks:** Save both YAGPDB rules posts. Set `EMBED_TEMPLATE_DIR` with `<key>.json`
   templates. `EMBED_PUBLISHERS` is owner or staff (staff needs `STAFF_ROLE_ID`). The target
   channel is a command argument, not preflighted: pick one in the home guild.
2. **Shadow:** `EMBED_MODE=shadow`; `/embed post` on an unused key replies privately with
   `[shadow]` and `would_post`: no channel write, managed row or alert.
3. **Handover:** Disable the YAGPDB rules commands, set `EMBED_MODE=live`, restart and post.
4. **Verify:** `Feature embeds on: mode=live`; `posted`, then sync the same key: it edits in
   place or reports `unchanged`. `/embed list` lists keys. `discord_forbidden`: check permissions.
5. **Rollback:** `EMBED_MODE=off`, restart, restore the old commands. Posts and `managed_posts`
   rows remain; no wired move/delete command exists. Check for duplicates.
6. **Evidence:** `src/features.rs`: `plan_embeds`, `wire`; `src/main.rs`: `framework_commands`.

### Welcome message and join roles — WIRED (default off)
1. **Pre-checks:** Save the old welcome and join roles. Set `WELCOME_CHANNEL_ID`,
   `WELCOME_TEMPLATE_PATH` (a name: `welcome_templates/<name>.json`), optional
   `WELCOME_CHANNEL_LINKS` and `WELCOME_ROLE_LINKS` (`name=id` pairs). Leave `JOIN_ROLE_IDS`
   empty for message only; check roles against `PROTECTED_ROLE_IDS` and safeword roles.
2. **Shadow:** `WELCOME_MODE=shadow`; try a human join: no post or grant.
3. **Handover:** Disable the old welcome first, and the old join-role writer if transferring
   join roles. Set `WELCOME_MODE=live`.
4. **Verify:** `Feature welcome on: mode=live`, `Preflight welcome: ready`, the runner line. A
   human join gets one welcome and only the configured roles; a bot join neither. Check
   `template_unreadable` and `welcome alert:`.
5. **Rollback:** `WELCOME_MODE=off`, restart, restore only the old functions moved. Posts and
   roles are not undone. Joins run inline, not as jobs.
6. **Evidence:** `src/features.rs`: `plan_welcome`, `start_gated` → `build_welcome`.

## Carl-bot
### Reaction roles — LIVE by default (legacy path); new path WIRED (default off)
- Reaction roles are LIVE with no setting: legacy handlers act unless the new path owns the
  events (`src/main.rs`: `legacy_reaction_roles_active`, `log_event_body`). `REACTION_ROLES_MODE`
  only switches to the new implementation: `off` (default) or `live`. `shadow` is NOT supported
  (`shadow_unsupported`; `src/role_menus/reactions.rs`: `load_enabled`).
- `/reactionrole` is always registered, in every mode (`src/main.rs`: `configured_commands`).
1. **Pre-checks:** Screenshot bindings. The new path serves only `GUILD_ID`. Do not bind private
   ticket messages or messages the old bot manages. `/reactionrole` uses `REACTION_ROLE_DB_PATH`;
   check `PROTECTED_ROLE_IDS` and, with safeword on, `SAFEWORD_RESTRICTED_ROLE_IDS`.
2. **Shadow:** None; use an isolated staging binding. Off is NOT a dry run: legacy handlers
   still write for existing bindings.
3. **Handover:** Disable Carl's reaction roles (not its other modules), set
   `REACTION_ROLES_MODE=live`, restart, configure the new bot's bindings for the migrated messages.
4. **Verify:** `Feature reaction_roles on: mode=live`; test add/remove on a staging member;
   a protected grant is refused. `safeword_unavailable` leaves the legacy handlers in charge.
5. **Rollback:** `REACTION_ROLES_MODE=off`, restart. Bindings stay in the table and legacy
   handlers resume; remove overlapping bindings from the new bot before restoring Carl. Roles are not undone.
6. **Evidence:** `src/features.rs`: `plan_reaction_roles`, `wire`.

### Role admin
- Single-target `/role` — **BUILT, NOT WIRED** (`src/role_admin/command.rs`: `role_add`).
- Bulk role ops — **BUILT, NOT WIRED** (`src/role_admin/bulk.rs`: `preview`, `confirm`; RA2).
  Neither is in `src/main.rs`: `framework_commands`; wiring is planned. `/age-verified` is not
  a role admin replacement; keep the old workflows.
- `ROLE_ADMIN_MODE` is a known key (`src/app_config/keys.rs`: `KNOWN_KEYS`) and appears in
  `../../config.example.toml`, but nothing reads it to start a feature: a mode key with no planner
  behind it changes no behaviour.

## Bump Buddy — bump reminders: WIRED (default off)
1. **Pre-checks:** Set `BUMP_CHANNEL_ID`, `BUMP_ROLE_ID`, `BUMP_BOT_ID` (one ID each), optional
   `BUMP_INTERVAL_SECS` (600–86400, default 7200) and `BUMP_SUCCESS_MARKER`; `STAFF_ROLE_ID`
   allows `/bump reset`. Live needs `CORE_DB_PATH`. It does not replace Disboard itself.
2. **Shadow:** `BUMP_MODE=shadow` uses an in-memory store: no persistence, jobs or reminders.
3. **Handover:** Disable Bump Buddy's reminder, set `BUMP_MODE=live`, restart.
4. **Verify:** `Feature bump planned: mode=live` and no `Preflight bump: disabled (…)` line
   (`bump_role_position`, `bump_role_not_mentionable`, a missing permission). `/bump status`
   answers `bump_unavailable` if startup later refused it.
5. **Rollback:** `BUMP_MODE=off`, restart, restore Bump Buddy. Core rows stay.
6. **Evidence:** `src/features.rs`: `plan_bump`, `wire`; `src/bump/discord.rs`: `build`.

## Statdocks voice-channel counters — SHADOW ONLY (composed, not started by the bot)

The statdocks feature shows a member, human, bot, role, boost or channel count in the name of
a voice channel. This card builds **the shadow only**: the composition reads the cache, plans
the renames in memory and reports redacted counts. **Nothing is renamed, no channel name is
touched, and no Discord call is made.** The live path is a separate card with its own port and
its own owner gate; `STATDOCK_MODE=live` is refused here with the code `mode_not_supported`.

**Status: BUILT, NOT WIRED.** `src/features.rs` plans and composes the shadow
(`plan_statdocks`, `compose_statdocks`), but no caller in `src/main.rs` starts it, so the bot
does not run a shadow yet. The next startup card wires the composition; the settings and the
rollback below do not change when it does.

1. **Pre-checks:** Set `GUILD_ID` to the home guild (one guild; the counts are read there only)
   and `STATDOCK_DOCKS` to the dock list, for example
   `1234567890=members:Members {n}|1234567891=role:55555:Role {n}`. Optional
   `STATDOCK_INTERVAL_SECS` (600–86400, default 900), `STATDOCK_ROUNDING` (`exact` or
   `compact`, default `exact`) and `STATDOCK_MAX_RENAMES_PER_HOUR` (1–12, default 6).
2. **Shadow:** `STATDOCK_MODE=shadow`. Expect the line
   `Feature statdocks planned: mode=shadow; docks=2.` and no channel name change. The shadow
   ticks at most once per interval (never faster than every 600 s) and simulates at most the
   configured number of renames per hour.
3. **Handover:** none. The shadow has no Discord side effect, so there is no old writer to
   disable and no handover.
4. **Verify:** the planned line above. A refused setting gives one line naming the key and a
   stable code and never the value: `STATDOCK_MODE: invalid_setting` (a mode word that is not
   off/shadow), `STATDOCK_MODE: mode_not_supported` (live), `STATDOCK_DOCKS: malformed` or
   `STATDOCK_DOCKS: duplicate`, `STATDOCK_ROUNDING: invalid`,
   `STATDOCK_MAX_RENAMES_PER_HOUR: out_of_range`, `STATDOCK_INTERVAL_SECS: out_of_range`, or
   `home_guild_missing` when `GUILD_ID` is unset or unusable. A shadow with no dock is refused
   with `STATDOCK_DOCKS: no_docks`.
5. **Rollback:** `STATDOCK_MODE=off`, restart. The shadow holds its memory in the task only:
   there is no persisted state, no database row and no file, so nothing is left behind.
6. **Evidence:** `src/features.rs`: `plan_statdocks`, `compose_statdocks`;
   `src/statdocks/runtime.rs`: `ShadowScheduler`; `src/statdocks/policy.rs`: the rules.
   The composition tests are `src/features/w8_statdocks_tests.rs`.

## Log routing shadow observer — SHADOW ONLY (counting, no sender)

The log routing feature decides where each log event would go. This card builds **the shadow
only**: the observer counts what the router *would* do, under a stable code per drop reason.
**Nothing is posted, no message is routed, no channel is written to and no database row is
written.** The observer owns no sender at all — no writer, no HTTP client and no database
handle — so it cannot reach Discord or SQLite. The legacy logging path and its message order
are unchanged with the feature off and in shadow.

`LOGROUTE_MODE=live` is refused here with the code `mode_not_supported`; the live path is a
separate card with its own port and its own owner gate.

1. **Pre-checks:** Set `GUILD_ID` to the home guild (one guild; the observer watches that guild
   only) and `LOGROUTE_DEFAULT_CHANNEL_ID` to the channel the router would send to. Optional
   `LOGROUTE_PRESET` (`all`, `moderation`, `minimal` or `off`), `LOGROUTE_ROUTES`,
   `LOGROUTE_DISABLED_EVENTS`, `LOGROUTE_IGNORE_CHANNEL_IDS`, `LOGROUTE_IGNORE_ROLE_IDS`,
   `LOGROUTE_IGNORE_USER_IDS` and `LOGROUTE_IGNORE_BOTS`.
2. **Shadow:** `LOGROUTE_MODE=shadow`. Expect the line
   `Feature log_routing planned: mode=shadow.` and **no** change in what the logger posts.
3. **Handover:** none. The observer has no Discord side effect, so there is no old writer to
   disable and no handover.
4. **Verify:** the planned line above. A refused setting gives one line naming the key and a
   stable code and never the value: `LOGROUTE_MODE: invalid_setting` (a mode word that is not
   off/shadow), `LOGROUTE_MODE: mode_not_supported` (live), a `LOGROUTE_*` key with the
   policy's `invalid` / `duplicate` / `too_many` code, or `home_guild_missing` when
   `GUILD_ID` is unset or unusable.
5. **Rollback:** `LOGROUTE_MODE=off`, restart. The observer holds its counts in memory only:
   there is no persisted state, no database row and no file, so nothing is left behind.
6. **Evidence:** `src/features.rs`: `plan_log_routing`, `compose_log_routing`,
   `LogRoutingObserver`; `src/log_routing/policy.rs`: the rules;
   `src/log_routing/shadow.rs`: the counter. The composition tests are
   `src/features/w8_log_routing_tests.rs`; the routing-seam tests are in `src/main.rs`.
7. **Not executed by any test:** the observer call itself is inside the production seam
   `log_event_guarded` (`src/main.rs:3447`), and the offline tests drive that seam, so the
   call and its position behind the guards ARE executed. What no test executes is the
   hand-off in `log_event` (`src/main.rs:3418-3426`), which passes `data` and `&ctx.cache`
   to the seam: it needs a live `serenity::Context`, and serenity's `Context::new` is
   `pub(crate)` and needs a `ShardRunner`, so it cannot be built offline. The seam reads
   the observer out of `data` itself, so the choice of observer is inside the executed
   code, not in the hand-off.

## Voice rooms shadow — SHADOW ONLY (counting hub joins, no rooms)

The voice-room feature replaces the old Chai bot. This card composes **the base shadow
only**: with `VC_MODE=shadow` the existing runtime counts, per event, that a human in the home
guild joined a configured hub channel and a room *would* have been created. **Nothing is
created, moved, renamed or deleted, no category is read, no staff alert is sent, no database is
opened, no `vc_cleanup` job exists, no job runner is started and no `/vc` command is
registered.** The bot's startup registers nothing new with Discord. Chai stays running.

Three steps are different things and only the first one is in the bot:

| Step | What it does | State |
|---|---|---|
| **Base shadow** (this card, `VC_MODE=shadow`) | counts hub joins as `would_create`; one in-memory tally; no Discord call at all | composed and started when the setting is on |
| **VC2** (the later in-room controls: `src/voice_rooms/states.rs` setup and states, `src/voice_rooms/sorting.rs` sorting, the buttons and the name modal, the `/vc` command in `src/voice_rooms/command.rs`) | lets an owner lock, limit, permit, rename and sort a room; writes to Discord | BUILT, NOT WIRED; a separate card; **turning the shadow on does not enable any of it** |
| **Live** (`VC_MODE=live`) | creates, moves and deletes real channels, keeps the `voice_rooms` table in the core database, schedules `vc_cleanup`, reconciles at `CacheReady` | **refused** here with the code `mode_not_supported`; separate cards (database move, live composition) and owner gates; the old bot's own gates must be met first |

1. **Pre-checks:** Set `GUILD_ID` to the home guild (one guild; joins elsewhere never count),
   `VC_HUB_CHANNEL_IDS` to the hub channel id or ids and `VC_CATEGORY_ID` to the one category
   rooms would go under. Optional `VC_CREATE_COOLDOWN_SECS` (0–86400), `VC_MAX_ROOMS` (1–500) and
   `VC_EMPTY_GRACE_SECS` (0–3600): they are read and checked but the shadow does not use them.
2. **Shadow:** `VC_MODE=shadow`. Expect the line `Feature voice_rooms planned: mode=shadow.`
   and the preflight line `Preflight voice_rooms: ready`. The tally is
   `shadow_summary` on the runtime (`would_create=<n>`); no line prints it yet, so there is
   nothing to read at startup beyond the two lines above.
3. **Preflight:** the voice-room feature is asked like every other feature, even in shadow:
   the bot needs `MANAGE_ROLES` in the guild and `MANAGE_CHANNELS`, `MOVE_MEMBERS` and `CONNECT`
   in the category. A missing right or a lookup that failed drops **only** the voice-room
   feature with `Feature voice_rooms stays off: preflight disabled (<codes>)`; every other
   feature starts as before. The shadow itself uses none of these rights, so a refusal is a
   finding about the later live step: do not widen the bot's rights to make the shadow start.
4. **Handover:** none. The shadow has no Discord side effect, so there is no old writer to
   disable and no handover. Chai keeps making the rooms.
5. **Verify:** the two lines above. A refusal gives one line naming the key and a stable code
   and never the value: `VC_MODE: invalid_setting` (a mode word that is not off/shadow),
   `VC_MODE: mode_not_supported` (live), a `VC_*` key with `invalid_setting` or `out_of_range`,
   `not ready (category_unset)` or `not ready (no_hub_channel)`, or `home_guild_missing` when
   `GUILD_ID` is unset or unusable. None of them stops the bot from starting.
6. **Rollback:** `VC_MODE=off`, restart. The tally lives in memory only: there is no persisted
   state, no database row, no file and no channel, so nothing is left behind.
7. **Evidence:** `src/features.rs`: `plan_voice_rooms` (line 2372), the request in
   `preflight_requests` (line 1388), the drop in `gate_plan` (line 1495), `compose_voice_rooms`
   (line 2567), `VoiceRoomsHook` (line 2524) and the registration in `start_gated` (line 2734);
   `src/voice_rooms/runtime.rs`: `process` (the shadow branch), `classify` (the guild, bot and
   unknown-member rules). The tests are `src/features/w8_voice_rooms_tests.rs`: they drive
   the real `Features::dispatch` with recording room ports and assert no port call, no
   database file and no runner.
8. **Not changed and not executed:** `src/main.rs` is unchanged: voice-state updates already
   reach `Features::dispatch` (`src/main.rs:3394`) first, and `start_gated` registers the hook
   from the gated plan. No test executes a real gateway event or `SerenityRoomPorts` against
   Discord; the shadow never calls those ports.

## Other bots — BUILT, NOT WIRED (wiring is planned; keep the old bot)
- Pronoun Picker, role menus: `src/role_menus/interactions.rs`: `handle_press`; no component
  route in `src/main.rs`: `log_event_body`. Save the old menus and role lists.
- Chai, voice rooms: `src/voice_rooms/command.rs`: `VcCommandHandler::handle`; no `/vc` in
  `framework_commands`. Record the old hub, category and room settings. Only the base
  **shadow** is started (`VC_MODE=shadow`, see "Voice rooms shadow" above): it counts hub
  joins and creates nothing, so keep Chai.
- Lurkr, levels: `src/levels/command.rs`: `rank`, `leaderboard`; absent from `framework_commands`.
  Record XP and rewards; no history is imported.
- Statbot, `/stats`: `src/stats/command.rs`: `stats_me`, `stats_user`, `stats_server` over
  `src/stats/query.rs` (ST2); not in `framework_commands`.
- Activity accounting: `src/activity/runtime.rs`: `ActivityFeature`; no consumer in
  `src/features.rs`: `plan_features`, so `/stats` has no live data source.
- Starboard: `src/starboard/runtime.rs`: `Runtime::on_star_change`, `src/starboard/discord.rs`:
  `SerenityBoard` (SB2); not in `plan_features`, no reaction arm calls it.

## Pure cores — BUILT, NOT WIRED (no caller; ship off; keep the old bot)
- Verification decision core: `src/verification/policy.rs`; no caller.
- Ticket retention policy: `src/ticket_retention/policy.rs`; no caller. The manual retention
  path in `src/tickets/retention.rs` is separate.
- Suggestions (submit, vote, decide, expiry): `src/suggestions/policy.rs`; no caller.
- Lockdown (locks, expiry, exact restore; applies nothing): `src/lockdown/policy.rs`; no caller.
- Voice room states and setup decisions: `src/voice_rooms/states.rs`; no caller.
- Log routing (destinations, presets, ignore lists): `src/log_routing/policy.rs`; the shadow
  observer is composed by `src/features.rs`: `plan_log_routing` / `compose_log_routing` and is
  started by `src/main.rs` in **SHADOW** mode only — it counts decisions, owns no sender and
  posts nothing. See "Log routing shadow observer" below.
- Statdocks (voice-channel-name counters): `src/statdocks/policy.rs`. The shadow adapter
  `src/statdocks/shadow.rs`, the cache adapter `src/statdocks/runtime.rs` and the composition
  `src/features.rs`: `plan_statdocks` / `compose_statdocks` are built too. The composition
  plans a `shadow` mode and builds exactly one shadow scheduler from the cache, and it writes
  nothing to Discord — but no caller in `src/main.rs` starts it yet, so it is still
  **BUILT, NOT WIRED**. See "Statdocks voice-channel counters" below.
- Data requests (export, erasure, opt-out, deadline): `src/data_requests/policy.rs`; no caller.
  The preview adapter `src/data_requests/preview.rs` is built too: BUILT, NOT WIRED, like the
  policy.
- Permission model (PM1): `src/permissions/policy.rs`; no caller.
- Alt-signal policy (VP2): `src/alt_signal/policy.rs`; no caller.
- Stats history (ST3): `src/stats_history/policy.rs`; no caller.
- Challenge token (VP3): `src/challenge_token/policy.rs`; no caller.
- Moderation tools policy (MO3a): `src/mod_tools/policy.rs`; no caller. The guild-scoped
  adapter `src/mod_tools/scoped_summary.rs` is built too: BUILT, NOT WIRED, like the policy.

A policy with no caller and an adapter with no caller are the same label: **BUILT, NOT WIRED**.
The four adapters are listed together under "Wave 6 and after — what this refresh covers".

## Wick — keep until last
- Moderation cases and commands — **BUILT, NOT WIRED** (`src/moderation/command.rs`: `warn`,
  `case`; no `/mod` in `framework_commands`). Save the old moderation settings and logs.
- Raid and spam detectors — **BUILT, NOT WIRED**, pure core (`src/raid/policy.rs`:
  `RaidSettings::parse`, `on_join`, `on_message`); no hook in `src/main.rs`: `event_handler`.
  It never acts; alerting is planned. AutoMod event logging is not raid detection.
- Join gate — **BUILT, NOT WIRED** (`src/join_gate/policy.rs`: `decide`; JG1). No caller.
- Role memory — **BUILT, NOT WIRED** (`src/role_memory/policy.rs`: `RoleMemorySettings::capture`;
  RJ1). No caller; nothing saves or restores a member's roles today. Wick removal needs X02.

## Wave 6 cutover blockers — role memory, XP cleanup, moderation, verification

These four are the blockers this refresh must make explicit. Each one already has a reviewed
policy document and, for two of them, a repository; none has layer 4 (real runtime wiring).
**None of them may be enabled on this base.** The evidence below is what a later wiring card
must produce before the owner can approve a staged switch.

### Role memory (capture and restore a member's roles) — BUILT, NOT WIRED
- **Layers 1–3 present.** Policy: `src/role_memory/policy.rs` (`capture`, `restore_plan`,
  `sweep_expired`, `RoleMemorySettings::capture`) with the reviewed rules in
  `docs/verification/ROLE-MEMORY-POLICY.md`. Repository: `src/role_memory/repository.rs`
  (`save`, `load`, `forget`, `count`, `due`, `purge`, `migrate`) with
  `docs/verification/ROLE-MEMORY-REPOSITORY.md`.
- **Layer 4 absent.** No production caller: `src/role_memory/mod.rs` carries
  `#![allow(dead_code, reason = "wired by a later card")]`, and nothing outside the module
  calls it. `ROLE_MEMORY_MODE` is a known key and is documented in `../../config.example.toml`, but
  `src/features.rs`: `plan_features` does not plan it, so setting it changes no behaviour.
- **Repository gate.** `docs/verification/ROLE-MEMORY-REPOSITORY.md` states that nothing calls
  `migrate` yet and that this is an owner gate: the wiring card must decide when the
  `role_memory` table is created, on which database file, and how a restart is reconciled.
- **Blockers to clear before enabling:** (a) a wiring card that plans the feature, registers
  its commands and connects the repository to the core database; (b) a purge job kind owned
  by the runner — no role-memory job kind is registered today, so expired records would
  never be swept; (c) the restore path needs the caller-supplied privileged/protected facts
  (`PROTECTED_ROLE_IDS`, safeword restricted roles) and the hierarchy, which only the
  permission model (PM1) and the role hierarchy code can supply; (d) `ROLE_MEMORY_REQUIRE_VERIFICATION`
  depends on a verification decision that does not exist yet — see below.
- **Evidence still owed:** a plan/preflight line for role memory; a registered job kind for the
  sweep; a synthetic end-to-end leave-and-restore run against a staging member; and the owner
  decision on migration timing.

### XP retention cleanup (departed members' XP) — BUILT, NOT WIRED
- **Layers 1–3 present.** Policy: `src/levels/retention.rs` (`decide`, `RetentionSettings`,
  `due`) and the repository in the same file (`migrate`, `mark_left`, `clear_left`,
  `forget_all`, `count_left`, `due`, `purge`), with `docs/verification/LEVELS-RETENTION.md`.
- **Layer 4 absent.** `src/levels/mod.rs` carries `#![allow(dead_code)]` and no caller outside
  the module exists. `LEVELS_MODE` is planned nowhere, so XP itself never accrues on this base;
  the retention code has nothing to retain.
- **Key-registration gap.** `docs/verification/LEVELS-RETENTION.md` states that
  `XP_RETENTION_MODE` and `XP_RETENTION_DAYS` "are not registered in `KNOWN_KEYS` yet", and
  that is still true on this base: `src/app_config/keys.rs`: `KNOWN_KEYS` contains no
  `XP_RETENTION` entry, and `../../config.example.toml` does not list them either. A key that is not
  in `KNOWN_KEYS` is reported by startup as an unknown key, so it cannot be set through
  the settings file without an "unknown keys" warning, and it is not in the published example.
- **Destructive path.** XP cleanup **deletes** XP rows. `docs/verification/LEVELS-RETENTION.md`
  records that a ban asks to delete XP and the departure marker immediately, "even in `off`",
  and that a purge only succeeds when guild, user, time and departure identity still match the
  observed row. A mis-wired purge is unrecoverable without a backup.
- **Blockers to clear before enabling:** (a) register `XP_RETENTION_MODE` and
  `XP_RETENTION_DAYS` in `KNOWN_KEYS` and publish them in `../../config.example.toml`, or state in
  writing that the feature stays off by key omission; (b) a wiring card that plans the mode and
  connects the repository to the core database, which currently owns `xp_members`; (c) a
  purge job kind in the runner — none is registered, so nothing would call `purge`;
  (d) a documented backup-and-restore rehearsal on a synthetic database before any live
  deletion; (e) the owner decision on the ban-immediate-delete rule.
- **Evidence still owed:** the registered keys and the example entry; a plan line for the mode;
  a registered sweep job kind; a synthetic leave/rejoin/purge run showing the exact boundary
  (kept at `days × 86,400` seconds, due one second later); and a rehearsed restore from a
  backup.

### Moderation (`/mod warn|note|timeout|kick|ban|unban|case|history`) — BUILT, NOT WIRED
- **Layers 1–3 present.** Cases: `src/moderation/policy.rs` (`check`), `src/moderation/repository.rs`
  (`open_case`, `get`, `list_for_target`, `close_case`, `expire_due`, `migrate`) with
  `docs/verification/MODERATION-CASES.md`. Commands: `src/moderation/command.rs` (`warn`,
  `note`, `timeout`, `kick`, `ban`, `unban`, `case`, `history`, `parse_duration`),
  `src/moderation/discord.rs` (`SerenityModeration`, `classify_status`) and
  `src/moderation/config.rs` (`moderation_settings`, `KEY_MODE`) with
  `docs/verification/MODERATION-COMMANDS.md`. Moderation tools (MO3a): `src/mod_tools/policy.rs`
  with `docs/verification/MOD-TOOLS-POLICY.md`.
- **Layer 4 absent.** There is no `/mod` command. `src/main.rs`: `configured_commands` returns
  `age_verified()` and `reactionrole()` plus the ticket commands, and `framework_commands` adds
  only the optional safeword, embed and bump commands. `src/moderation/mod.rs` carries
  `#![allow(dead_code)]` with the note that the wiring card is W5. `MODERATION_MODE`,
  `MOD_STAFF_ROLE_IDS` and `MOD_REASON_REQUIRED` are known keys and are in
  `../../config.example.toml`, but nothing reads them to start a feature.
- **Destructive path.** Kick, ban and timeout act on a member; a ban deletes no messages but
  removes the member. `docs/verification/MODERATION-COMMANDS.md` records the write ordering:
  the Discord action runs first and the case is written only after it succeeded, and an action
  that happened but whose case could not be written answers `case_not_recorded` and raises one
  staff alert. A wrongly wired moderator path is not undoable by the bot.
- **Blockers to clear before enabling:** (a) a wiring card that registers `/mod` and the
  commands it needs; (b) `MOD_STAFF_ROLE_IDS` resolved against the home guild and the real
  role hierarchy, with `actor_not_staff`, `target_outranks_actor` and `target_outranks_bot`
  enforced at the Discord layer, not only in the policy; (c) the moderation tools (purge,
  case paging, reason edit, export, activity summary) are a **separate** pure core with their
  own wiring — enabling `/mod` does not enable them; (d) the `docs/verification/MOD-TOOLS-POLICY.md` planning
  values (the 14-day bulk-delete age, the 2..=100 bulk range and the 100-message count) must be
  re-checked against Discord before any card relies on them; (e) a staff alert channel and a
  staff role that the owner names.
- **Evidence still owed:** the registered command list at startup; a synthetic `warn` and a
  synthetic `case` readback in a staging guild with a synthetic member; a proof that a
  non-staff actor is refused with no Discord call; and a staff-alert delivery check.

### Verification (CAPTCHA and tiered verification) — BUILT, NOT WIRED
- **Layers 1–3 present.** Decision core: `src/verification/policy.rs` (`decide`,
  `VerificationSettings::parse`, `AttemptFacts`, `Tier`, `Challenge`) with
  `docs/verification/VERIFICATION-POLICY.md`. Supporting pure cores: alt-signal (VP2)
  `src/alt_signal/policy.rs` with `docs/verification/ALT-SIGNAL-POLICY.md`, and the signed
  one-time challenge token (VP3) `src/challenge_token/policy.rs` with
  `docs/verification/CHALLENGE-TOKEN-POLICY.md`.
- **Layer 4 absent.** `src/verification/mod.rs` carries `#![allow(dead_code)] // wired by a later
  card` and no caller exists outside the module. There is no verification command, no attempt
  store and no attempt counter, so the policy's own count rules (the user cap, the network cap,
  the cooldown) have nothing to count.
- **Hard dependency on role memory.** `src/role_memory/policy.rs` blocks a restore when
  "required verification pending", and `ROLE_MEMORY_REQUIRE_VERIFICATION` is an existing key.
  Enabling role memory with that key on requires a verification decision that does not exist;
  enabling it with the key off leaves the restore path unguarded by the owner's intent.
- **Blockers to clear before enabling:** (a) an attempt store and its own repository and
  migration, so the caps and the cooldown can be counted rather than asserted; (b) a challenge
  delivery path — the VP3 token core needs a caller and a page; (c) the age and signal lookups
  (account age, VPN/datacenter, banned-account link) need live sources, and an `Unknown` lookup
  must stay a non-denial, as `docs/verification/VERIFICATION-POLICY.md` requires; (d) a review
  queue for the `PassPending` outcomes, and a staff alert path for the tier-3 `linked_to_banned`
  alert; (e) an owner decision on which of role memory and verification lands first, because
  `ROLE_MEMORY_REQUIRE_VERIFICATION` couples them.
- **Evidence still owed:** a plan line and a registered command; a synthetic attempt sequence
  that trips the cap and the cooldown; an age/signals lookup that returns `Unknown` and still
  passes; and a review-item readback.

### Blockers shared by all four
- No job kind for the role-memory sweep, the XP sweep or the moderation expiry exists, so a
  "scheduled" cleanup that is not registered is a manual command or nothing at all.
- **The runner's kinds are exactly the six the wired features register** — not four, and
  not an open list:
  - `flash_delete_source` and `flash_delete_notice` — flash (`src/flash/runtime.rs`:
    `KIND_DELETE_SOURCE`, `KIND_DELETE_NOTICE`).
  - `welcome_grant_roles` and `welcome_send_message` — welcome (`src/welcome/runtime.rs`:
    `JOB_KIND_GRANT_ROLES`, `JOB_KIND_SEND_MESSAGE`; registered by
    `src/welcome/discord.rs`: `register_jobs`). Welcome reaches the registry because
    `src/welcome/discord.rs`: `needs_core_db` is `true`.
  - `bump_reminder` — bump (`src/bump/runtime.rs`: `KIND_REMINDER`).
  - `log_send` — the audit-log retry queue (`src/log_outbox/runtime.rs`: `KIND`), and only
    in live mode (`src/log_outbox/wiring.rs`: `needs_core_db`).
- **Registered is not the same as scheduled.** The two welcome kinds are registered but
  nothing enqueues them: a join is handled inline, so a welcome job that does exist fails
  terminally with `welcome_job_not_scheduled` (`src/welcome/discord.rs`:
  `CODE_JOB_NOT_SCHEDULED`) and claims no effect. Treat a registered kind as "the runner can
  hold this row", not as "this cleanup runs on a schedule".
- **One kind is deliberately absent.** `vc_cleanup` (`src/voice_rooms/runtime.rs`:
  `KIND_CLEANUP`) is **not** runner-owned: only the voice-room **shadow** reaches the
  registry (`src/features.rs`: `VoiceRoomsHook`), and the hook needs no core database and
  registers no job kind, so the kind is still referenced only inside `src/voice_rooms/`. Do
  not add it to a runner-owned list, and do not expect a cleanup it would drive.
- A new wiring card that registers a job kind must extend this list in the same change; a
  kind that is missing here will look like a mis-wiring at cutover.
- Several of these policies carry an "owner gate" in their own documents (the role-memory
  `migrate` gate is explicit). A gate is not satisfied by a passing test.

## Old ticket bot — tickets and archive: WIRED (default off)
Tickets have no mode: the switch is `TICKETS_ENABLED=true`
(`src/config.rs`: `Config::from_lookup`).
1. **Pre-checks:** Check `TICKET_GUILD_ID`, `STAFF_ROLE_ID`, `TICKET_CATEGORY_ID`,
   `AGE_VERIFICATION_CATEGORY_ID`, `TICKET_DB_PATH` (separate file). Leave
   `TICKET_ARCHIVE_RETENTION_DAYS` unset unless you want an eligibility dry run; not deletion.
2. **Shadow:** None. Use staging, a separate DB and synthetic fixtures; start with
   `/ticket-archives list` and `health`. Do not run close/recover to shadow the old bot.
3. **Handover:** Close/archive only: disable the old writer for that scope, set
   `TICKETS_ENABLED=true`, restart. Keep the old opener; no ticket DB import.
4. **Verify:** `Ticket reconciliation:` with `opening permitted: false`. Close an owned staging
   ticket; its archive is retrievable and `Archive health:` reports it verified. Panel clicks say
   `Ticket opening is disabled pending privacy and archive rollout review.`
5. **Rollback:** Resolve in-flight closures, `TICKETS_ENABLED=false`, restart, restore the old
   writer. Database and archive directories stay. Turning tickets off removes their scope guard:
   keep private ticket channels out of the logger.
6. **Evidence:** `src/main.rs`: `main`, `configured_commands`; `src/tickets/runtime.rs`:
   `opening_permitted` (`OPENING_APPROVED` is false); `src/tickets/archive_manage.rs`.

### Ticket opening hold — unchanged and not owner-releasable from this checklist
Ticket opening stays hard-disabled. `src/tickets/runtime.rs`: `OPENING_APPROVED` is the constant
`false`, and `opening_permitted` returns `approved && RECONCILED_CLEAN`, so opening is refused
whatever the reconcile state. No mode key, no config file entry and no environment variable
turns it on. Enabling `TICKETS_ENABLED` opens the **close, recover and archive** scope only.
The owner alone may change the constant, in code, under the privacy and archive rollout review.

## Logger and audit-log retry queue
- Logger — **WIRED (default off)** only in that the bot is stopped until owner startup; there
  is no logger mode. Evidence: `src/main.rs`: `event_handler`, `route_event`, `log_event`;
  `src/config.rs`: `Config::from_lookup` requires `LOG_CHANNEL_ID`. No shadow: use an isolated
  log channel. Set `LOG_EXCLUDED_CHANNEL_IDS` and `LOG_EXCLUDED_CATEGORY_IDS`; stop an old
  logger first. `GUILD_ID` is not a logger filter. Verify `Feature layer: guild filter=`, a test
  edit and delete (`Deleted By`), and no DM or ticket content. Rollback: stop the new bot first.
- Audit-log retry queue — **WIRED (default off)**: `LOG_OUTBOX_MODE` off/shadow/live, with
  `LOG_OUTBOX_MAX_ROWS` (500) and `LOG_OUTBOX_MAX_AGE_DAYS` (7). Needs `GUILD_ID`, `LOG_CHANNEL_ID`
  and a readable `TICKET_DB_PATH`; live needs `CORE_DB_PATH`. Shadow creates no table or job.
  Only a failed audit send is stored; delivery is at-least-once once persisted. Verify
  `Feature log_outbox planned: mode=live` and no `Feature log_outbox stays off:` line
  (`log_channel_is_ticket`, `permissions_unknown`). Rollback: `LOG_OUTBOX_MODE=off`, restart;
  rows stay. Evidence: `src/features.rs`: `plan_log_outbox`; `src/log_outbox/wiring.rs`:
  `build`, `Hook`; `src/main.rs`: `with_audit_scope`; `docs/verification/WIRING-D1.md`.

## Suggested order and startup checks
1. Start with `/embed` in staging, then one low-stakes managed post. Next welcome message only;
   trial join roles separately. Then reaction roles, bump, flash and safeword, with uptime and
   rollback checks before the last two. Enable the retry queue after the logger is proven.
   Do not attempt role memory, XP cleanup, moderation or verification on this base: they have
   no runtime wiring, and the last two delete data or act on members.
2. Startup preflight — **WIRED (default off)** via consumer modes, no key of its own. Evidence:
   `src/features.rs`: `preflight_requests`, `start_gated`, `gate_plan`;
   `src/preflight_wiring.rs`: `startup_preflight`. It checks flash channels, safeword and
   welcome roles, the welcome channel, and bump's channel and role. No planned consumer, no
   check. A `Feature … on` line is a plan, not proof: look for `Preflight …: ready` and no
   later refusal; a registered command is not proof either. `missing_*` codes: fix the named
   permission. `permissions_unknown`, `role_facts_unavailable`, `bot_top_position_unknown`:
   facts unproved. `role_missing`/`role_above_bot`: fix the ID or hierarchy. `home_guild_missing`
   is a settings refusal; `preflight_no_verdict` stops that feature.
3. Job runner — **WIRED (default off)**: starts when live flash, welcome, bump or the retry
   queue registers a job kind and `CORE_DB_PATH` is usable (`src/features.rs`: `Features::start`).
   Watch `Job runner started; restart reconcile:` or `Job runner could not start`. Roll back
   by setting consumer modes to `off`; the runner stops and durable rows stay on disk.

## Safe synthetic staging sequence

Every step below is synthetic and offline: a separate Discord application, a separate guild, a
separate SQLite file per feature, synthetic ids and synthetic fixtures. Never point a staging
run at the live bot token, the live database or the live guild, and never run two instances of
one Discord application. A step that cannot be completed synthetically is a **stop**, not a
reason to try it live.

**Stage 0 — offline, before anything touches Discord.**
1. Build and test the exact SHA on an isolated target directory: `cargo fmt --all -- --check`,
   `cargo check --locked --offline`, `cargo test --locked --offline`, and a strict
   `cargo clippy --locked --offline --all-targets -- -D warnings`.
2. Run the offline reference checker over this document and over the architecture guide:
   `python tools/check_architecture_refs.py --root . --doc docs/verification/CUTOVER-CHECKLIST.md
   --doc docs/architecture.md`. It must exit 0. Every reported path must resolve; an
   `unresolved_context` finding must be resolved by writing the full path, not silenced.
3. Confirm by existence check only that no `.env` is present in the working directory, and that
   `CORE_DB_PATH`, `TICKET_DB_PATH` and `REACTION_ROLE_DB_PATH` point at throwaway files.

**Stage 1 — synthetic local, no network.**
4. Run the pure cores over their own fixtures: the role-memory capture/restore/sweep decisions,
   the XP retention boundary, the moderation `check` refusals and the verification tier
   decisions. This is layer 3 evidence only; record it as such.
5. Exercise the storage layer against in-memory SQLite: migrate, save, load, purge, and the
   refused cases (`CorruptRow`, `missing_levels`, a changed observation). Copy the real
   migrations into a scratch file and rehearse the restore.

**Stage 2 — staging application, synthetic guild.**
6. Start the bot with a **staging** token, a **staging** guild id, a throwaway `CORE_DB_PATH`
   and a throwaway ticket database. Confirm the startup lines first: `Feature … on` or
   `Feature … planned` for the intended features only, `Preflight …: ready` where a preflight
   exists, and no `Feature … stays off:` line.
7. Enable exactly one low-stakes feature at a time, in the suggested order, with the old bot's
   writer already disabled for that scope only. `/embed` in shadow first, then one managed post.
8. Use synthetic members only. For anything that writes, use a throwaway channel or role and
   record the startup lines, the returned codes and the wall-clock date without private data.

**Stage 3 — the four blockers, when they are wired.**
9. For each of role memory, XP cleanup, moderation and verification, wait for its wiring card
   to supply layer 4 evidence, then repeat Stage 2 for that feature alone.
10. XP cleanup and moderation are the two that destroy or act: rehearse both on a **copy** of a
    synthetic database first, prove the rollback from that copy, and only then point at a
    staging copy of the real shape. Never run a purge against the live database.

## Rollback and stop criteria

**Stop immediately, before enabling anything, if any of these is true.**
- The startup report shows `Feature <name> stays off:` for a feature you meant to enable.
- A preflight verdict is missing, or is not `ready`, for a feature that requires one.
- `Config unknown keys:` or `Config env keys to move:` lists a key you did not expect.
- `permissions_unknown`, `role_facts_unavailable` or `bot_top_position_unknown` appears: the
  facts the feature needs are unproved, and the feature must not run on a guess.
- The command you expect is absent from the registered command list, or the registered list
  differs from the plan.
- `Job runner could not start`, or a job kind you expect is not registered. The runner's kinds
  are the six listed under "Blockers shared by all four"; anything else is not runner-owned on
  this base.
- The ticket reconciliation reports `opening permitted: true` for any reason: the opening hold
  is a constant `false` and must stay that way until the owner changes it in code.

**Roll back immediately, in this order, if any of these appears after enabling.**
- Any unexpected Discord write, role change or member action that the plan did not call for.
- A refusal code that should not have fired, or a missing refusal code that should have fired.
- A preflight or startup line that changes between restarts for the same settings.
- An alert whose code is not in the feature's documented list, or any alert carrying a reason
  text, a user id or a message id where the policy promises a code only.
- A growing count of rows in the core database that no feature is supposed to be writing.

**Rollback actions, per feature.** Set the mode to `off` and restart (`TICKETS_ENABLED=false`
for tickets). Restore the old bot's writer for that scope only. Stop writing first: wait for
in-flight jobs, closures or swaps. Keep the durable rows — there are no down-migrations, so
"off" is not "undone". For XP cleanup and moderation, restore from the verified backup taken
before the run; the bot cannot undo a purge or an unban/kick itself. Ticket opening stays
refused throughout; the hold is not part of any rollback.

**Never, as a rollback step:** run a repair or purge command against the live database, edit
the database by hand, or change `OPENING_APPROVED` to make a symptom disappear.

## Retiring a feature
Owner requirement: every feature must be removable without orphan keys, tables or commands.
Mostly MANUAL today; no retire command or migration tool exists, and the key reports only
name keys; they remove nothing.
1. Set its mode to `off` (tickets: `TICKETS_ENABLED=false`) and restart.
2. Confirm the startup report has no `Feature <name> on/planned` line (`stays off` is fine).
3. Stop writing: wait for in-flight jobs, closures or swaps; restore the old bot's writer.
4. Decide on stored data: keep, export or delete per the retention schedule (ticket archives:
   `TICKET_ARCHIVE_RETENTION_DAYS`, dry run only) and the planned data-request tool
   (`src/data_requests/policy.rs` is a pure policy, not a tool). Rows stay; there are no
   down-migrations. Back up first.
5. Remove its keys by hand from the settings file and the environment. Startup prints
   `Config unknown keys:` (file keys no feature reads) and `Config env keys to move:`
   (environment keys the file should hold), names only. Nothing edits or deletes keys.
6. Command removal is NOT a startup-log line. With the plan off, `/safeword`, `/embed`, `/bump`
   and (`TICKETS_ENABLED=false`) the ticket commands leave the global list (`src/main.rs`:
   `framework_commands`, `configured_commands`). `/reactionrole` and `/age-verified` are always
   registered (dropping needs code); flash, welcome, logger have no command. Rests on bulk
   global registration; not live-tested; client command lists can lag.
7. Archive its `docs/verification/` page and update this checklist's label.

## Summary — owner gates before any live run
- First live native-tls gateway connection is unverified (Schannel on Windows). Use a separate
  test app; only one running instance per Discord application. Startup registers commands globally.
  Do not hand over time-critical flash or safeword without reliable uptime.
- Back up before enabling: DB setup/migrations run on first use of a feature that needs them.
  No down-migrations on mode rollback. Owner alone approves live startup, registration,
  production migrations and deployment. Ticket opening remains hard-disabled; archive
  retention remains dry-run only.
- Role memory, join gate, raid detection and starboard are not cutover candidates on this base.
  Keep the old feature wherever a replacement is not ready; save settings and date each switch.
- Wave 6 changed no wiring. Role memory, XP cleanup, moderation and verification gained policy,
  storage and tests, not runtime behaviour: all four remain BUILT, NOT WIRED, and each needs
  its own per-feature owner approval before any staging switch.
- The four adapters — `statdocks/shadow`, `data_requests/preview`, `role_memory/preview` and
  `mod_tools/scoped_summary` — are BUILT, NOT WIRED as well. They have no startup line, no
  registered command and no job kind, so there is nothing to enable and no enablement to undo.
  They are not cutover candidates.
- The waves 12-16 additions — the read-only probe, the approval parser and its two settings,
  the shadow report core, the two shadow keys, the statdocks snapshot conversion, the starboard
  observation outcome and the data-request modules — are BUILT, NOT WIRED or inert. **No
  startup gate exists on this base**, and no shadow report is produced.
- Per-feature owner approval: each feature below is approved, enabled and rolled back on its
  own, by the owner, for its own scope. Approval of one feature is never approval of the next,
  and a rollback of one feature is never a rollback of another.
- Evidence rule: a passing test is layer 3. A feature is enabled only when layer 4 exists and
  the owner has seen it. Nothing in this document asserts live evidence; every statement here
  is about the tracked source at the inspected base
  `e290a1a434793cb3823d3afec30e6ca8a118d619`, and the historical base
  `9cdaf86b406788e91eaa8123bdef046702d5295c` is quoted only as history.
- Slash commands are guild-only (owner decision Q4): every registered command and subcommand carries `guild_only`, enforced by a test in `src/main.rs` that walks the real registered command list (`every_registered_slash_command_and_subcommand_is_guild_only`); registration scope (global vs guild) is unchanged and still open.
