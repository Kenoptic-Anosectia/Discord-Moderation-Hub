# WIRING-C2 (W3b) - /embed registered (managed embed posts), shadow and live, default OFF

`features::plan_features` reads `EMBED_MODE`, `EMBED_TEMPLATE_DIR`, `EMBED_PUBLISHERS` through
`embeds::config::parse` (pure). `start_gated` builds an `embeds::discord::EmbedRuntime` and its
`EmbedHook`; `Features::start` opens the core database and calls the new `Feature::core_db_ready`
(default: nothing), where the hook runs `TokioStore::migrate` once. `main.rs` lists `/embed
post|sync|list` (poise shell in `embeds/discord.rs`). All default OFF; never run against Discord.

## Rules enforced (each has a test)
1. All-off parity: no `*_MODE` key (or mode off or a typo, even with bad keys) = empty plan, no
   line, no `/embed`, no runtime, no `core.sqlite`, no runner, no preflight call; the command list
   is today's. Embeds on add only: `/embed` (subcommands post, sync, list), the feature `embeds`
   and the `managed_posts` table (core's `schema_versions` comes with the file). No job kind, no
   event handling, no preflight request (`startup_preflight` is not extended).
2. A refused feature is dropped with a KEY or stable code, never a value: `home_guild_missing`
   (`GUILD_ID` unset or unusable), `EMBED_TEMPLATE_DIR|EMBED_PUBLISHERS: invalid_setting`, `Core
   database unavailable (code)`, `database setup failed (sqlite_error)`. A dropped feature is not
   active (`wire`: inactive, `wired.embeds` is None) and a call answers `disabled` before anything
   is read or sent. `/embed` stays listed (it is decided from the plan, like `/safeword`).
3. Home guild: `GUILD_ID` is `home_guild`. Another guild, or none, is `denied` (`other_guild`,
   `no_home_guild`): no template read, no Discord call, no record, no alert (real runtime, and the
   registry path with a real SQLite file). `Invoker.guild_owner` is the owner of the CALLING guild;
   unknown = 0 = denied. Staff = holds `STAFF_ROLE_ID` AND `EMBED_PUBLISHERS=staff`.
4. Shadow: post, sync and list send, edit, delete, write and alert nothing, even where Discord
   would fail (through `plan_features`, the registry and a real SQLite file). The table is still
   created at start (`migrate`): shadow needs it to read.
5. Failures: a failed Discord call is a code in the reply and one alert per code per call; the
   W3a `FloodControlledAlerter` then lets one alert per code per 300 s through (fake clock, seeded
   600-step sequence). Text is `embeds alert: <code>`; no `STAFF_ALERT_CHANNEL_ID` = no post.
6. Same key at once = `busy` (one shared `KeyLocks`); the first call still finishes.
7. Templates: `GuardedTemplates` runs `validate_key` before the reader joins `<dir>/<key>.json`.
   Hostile keys (`..`, absolute, UNC, drive letters, device names, case, dots, control chars) never
   reach the reader (recording fake) and read nothing on a real directory with a secret next to it.
8. Discord adapter: `command::SerenityDiscord` over a loopback server (`HttpBuilder::proxy`, no
   network): send and edit carry `allowed_mentions` with empty parse, users, roles; 404 on the
   probe = `Missing`, 403 = `Forbidden`, 500 = `Failed`.
9. No id, path, template text or value in a start-up line, reply or alert (sentinel tests).
   `list` shows keys only: EM2's `list_reply` also prints channel and message ids, so the shell
   renders its own (the doc EMBED-COMMAND.md says "codes and key names only"; the code differed).

## Tests and RED evidence
43 new unit tests (discord 23, features 16, main 4); 2,183 unit + 52 integration
pass. RED `0d6ab2e`: 33 of 43 failed against inert stubs; the 10 that passed pin parity, the
existing adapter, the existing directory reader and the closed store. GREEN `bb34a0e`.
Mutations, all caught (`cargo test`): list gate inverted, always, never (6, 4, 2 fail); calling
guild served (3); runtime always live (2); template guard off (1); alert text (1); wire ignores
`is_active` (3); mode unchecked (20); `core_db_ready` skipped (4); any role is staff (1); caller
is owner (1); no `migrate` (17); embeds built without a plan (1); channel id in list (2); home guild
`or(0)` (2). Existing assertions kept; only the `Wiring` literal, two `Services` literals and the
`app_wiring` calls gained the new field or argument.

## Config keys (staged in `.env.example`, commented, default OFF)
`EMBED_MODE` (off | shadow | live; a typo = off), `EMBED_TEMPLATE_DIR` (needed with the mode on;
else the key is named), `EMBED_PUBLISHERS` (owner default | staff). Needs `GUILD_ID`.

## Limits and NOT done
- The target channel is a command argument: start-up cannot check it. A missing permission is
  `discord_forbidden`; a missing channel is `discord_failed` (404 is not told apart on send).
- The poise `run` (guild owner from cache else HTTP, member roles) and `/embed` registration with
  Discord never ran; the shell does not check that a chosen channel belongs to the home guild.
- `/embed sync` without a key syncs every key of the guild; `recreate` (default no) was added.
- The W3a alerter text prefix is pinned by a test, not by a shared constant. Alerts are per
  process. `DirTemplateSource` follows a symlink inside the directory.
- EM2 limits stand: sync-all has no per-call timeout; `KeyLocks` is per process.
- `allow(dead_code)` stays in `embeds/mod.rs`: unused are `Reply::ephemeral`, `alert_text`,
  `SerenityAlerts`, `EmbedFeature`, `EmbedConfig::off`, `parse_or_off`, `posts::delete`,
  `EmbedTemplate::kind`. No new `#[allow]`. Hotspot: `features.rs` (6.3k lines) grows again.
