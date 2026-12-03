# Cutover Checklist — per-feature, per-bot

> Wiring on `main` at `e8090c82cb57cdbf8eac58f8cceeefca07f3d77c`, not live approval.
> Key names are literal; supply your own IDs, paths and templates privately.
> Config file: WIRED. `config.toml` (path from the `CONFIG_PATH` environment variable, default
> `config.toml`) wins over the environment for non-secret keys. `DISCORD_TOKEN`, secret-named
> keys and `CONFIG_PATH` stay environment-only. An unreadable, oversized or invalid file
> refuses to start; a missing file keeps environment-only behaviour. `.env` is read only from
> the working directory. Startup prints `.env: loaded|none|unreadable`, then
> `Config file: loaded (N keys)|none`, then `Config unknown keys:` and
> `Config env keys to move:`, each a list of names only, or `none`
> (`src/app_config/startup.rs`: `load`). No example file exists yet.

**Three labels only.** **WIRED (default off)**: a feature starts with valid opt-in settings.
Preflight and the job runner inherit opt-in from their consumers; the existing logger is the
baseline exception: it runs with the bot and has no off switch. **BUILT, NOT WIRED**: code and
tests exist but startup, commands and the event router do not call it. **NOT BUILT**: no
implementation on this base.

**Single-writer rule.** Disable the OLD bot's feature first, then enable SKYNET's writer.
Real shadow modes do not write to Discord; when none exists, use a separate staging app and
private guild or skip the switch. Config changes require a restart. Keep the old settings and
verified offline DB backups; record the date, startup lines and test outcomes without private data.
Set `GUILD_ID` to the home guild. `CORE_DB_PATH` is shared storage and must not alias the
tickets or reaction-role DB. `STAFF_ALERT_CHANNEL_ID` is optional.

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
   `REACTION_ROLES_MODE=live`, restart, configure SKYNET bindings for the migrated messages.
4. **Verify:** `Feature reaction_roles on: mode=live`; test add/remove on a staging member;
   a protected grant is refused. `safeword_unavailable` leaves the legacy handlers in charge.
5. **Rollback:** `REACTION_ROLES_MODE=off`, restart. Bindings stay in the table and legacy
   handlers resume; remove overlapping SKYNET bindings before restoring Carl. Roles are not undone.
6. **Evidence:** `src/features.rs`: `plan_reaction_roles`, `wire`.

### Role admin
- Single-target `/role` — **BUILT, NOT WIRED** (`src/role_admin/command.rs`: `role_add`).
- Bulk role ops — **BUILT, NOT WIRED** (`src/role_admin/bulk.rs`: `preview`, `confirm`; RA2).
  Neither is in `src/main.rs`: `framework_commands`; wiring is planned. `/age-verified` is not
  a role admin replacement; keep the old workflows.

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

## Other bots — BUILT, NOT WIRED (wiring is planned; keep the old bot)
- Pronoun Picker, role menus: `src/role_menus/interactions.rs`: `handle_press`; no component
  route in `src/main.rs`: `log_event_body`. Save the old menus and role lists.
- Chai, voice rooms: `src/voice_rooms/command.rs`: `VcCommandHandler::handle`; no `/vc` in
  `framework_commands`. Record the old hub, category and room settings.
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
- Log routing (destinations, presets, ignore lists): `src/log_routing/policy.rs`; no caller.
- Statdocks (voice-channel-name counters): `src/statdocks/policy.rs`; no caller.
- Data requests (export, erasure, opt-out, deadline): `src/data_requests/policy.rs`; no caller.

## Wick — keep until last
- Moderation cases and commands — **BUILT, NOT WIRED** (`src/moderation/command.rs`: `warn`,
  `case`; no `/mod` in `framework_commands`). Save the old moderation settings and logs.
- Raid and spam detectors — **BUILT, NOT WIRED**, pure core (`src/raid/policy.rs`:
  `RaidSettings::parse`, `on_join`, `on_message`); no hook in `src/main.rs`: `event_handler`.
  It never acts; alerting is planned. AutoMod event logging is not raid detection.
- Join gate — **BUILT, NOT WIRED** (`src/join_gate/policy.rs`: `decide`; JG1). No caller.
- Role memory — **BUILT, NOT WIRED** (`src/role_memory/policy.rs`: `RoleMemorySettings::capture`;
  RJ1). No caller; nothing saves or restores a member's roles today. Wick removal needs X02.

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

## Logger and audit-log retry queue
- Logger — **WIRED (default off)** only in that the bot is stopped until owner startup; there
  is no logger mode. Evidence: `src/main.rs`: `event_handler`, `route_event`, `log_event`;
  `src/config.rs`: `Config::from_lookup` requires `LOG_CHANNEL_ID`. No shadow: use an isolated
  log channel. Set `LOG_EXCLUDED_CHANNEL_IDS` and `LOG_EXCLUDED_CATEGORY_IDS`; stop an old
  logger first. `GUILD_ID` is not a logger filter. Verify `Feature layer: guild filter=`, a test
  edit and delete (`Deleted By`), and no DM or ticket content. Rollback: stop SKYNET first.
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
5. Remove its keys by hand from `config.toml` and the environment. Startup prints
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
