# WIRING-C2 (W3b) - /embed registered (managed embed posts), shadow and live, default OFF

`features::plan_features` reads `EMBED_MODE`, `EMBED_TEMPLATE_DIR`, `EMBED_PUBLISHERS` through
`embeds::config::parse` (pure). `start_gated` builds an `embeds::discord::EmbedRuntime` and its
`EmbedHook`; `Features::start` opens the core database and calls the new `Feature::core_db_ready`
(default: nothing), where the hook runs `TokioStore::migrate` once. `main.rs` lists `/embed
post|sync|list` (poise shell in `embeds/discord.rs`). All default OFF; never run against Discord.

## Rules enforced (each has a test)
1. All-off parity: no `*_MODE` key (or mode off, or a typo even with bad keys) = empty plan, no
   line, no `/embed`, no runtime, no `core.sqlite`, no runner, no preflight call; the command list
   is today's. Embeds on add only `/embed` (post, sync, list), the feature `embeds` and the
   `managed_posts` table (core's `schema_versions` comes with the file). No job kind, no events.
2. A refused feature is dropped with a KEY or stable code, never a value: `home_guild_missing`,
   `EMBED_TEMPLATE_DIR|EMBED_PUBLISHERS: invalid_setting`, `Core database unavailable (code)`,
   `database setup failed (sqlite_error)`. A dropped feature is inactive (`wired.embeds` None): a
   call answers `disabled` before anything is read or sent. `/embed` stays listed (like `/safeword`).
3. Home guild: `GUILD_ID` is `home_guild`. Another guild, or none, is `denied` (`other_guild`,
   `no_home_guild`): no template read, no Discord call, no record, no alert (real runtime, and the
   registry path with a real SQLite file). `Invoker.guild_owner` is the owner of the CALLING guild;
   unknown = 0 = denied. Staff = holds `STAFF_ROLE_ID` AND `EMBED_PUBLISHERS=staff`.
4. Shadow: post, sync and list send, edit, delete, write and alert nothing, even where Discord
   would fail (via `plan_features`, the registry, real SQLite). The table is still created.
5. Failures: a failed Discord call is a code in the reply and one alert per code per call; the
   W3a `FloodControlledAlerter` then lets one alert per code per 300 s through (fake clock, seeded
   600-step sequence). Text is `embeds alert: <code>`; no `STAFF_ALERT_CHANNEL_ID` = no post.
6. Same key at once = `busy` (one shared `KeyLocks`); the first call still finishes.
7. Templates: `GuardedTemplates` runs `validate_key` before the reader joins `<dir>/<key>.json`.
   Hostile keys (`..`, absolute, UNC, drive letters, device names, case, dots, control chars) never
   reach the reader (recording fake) and read nothing on a real directory with a secret next to it.
8. Discord adapter: `command::SerenityDiscord` over a loopback server (no network): send and edit
   carry empty `allowed_mentions`; probe 404 = `Missing`, 403 = `Forbidden`, 500 = `Failed`.
9. No id, path, template text or value in a start-up line, reply or alert (sentinel tests).
   `list` shows keys only: EM2's `list_reply` prints ids too, so the shell renders its own.

## Tests and RED evidence
43 new unit tests in round 1 (discord 23, features 16, main 4), 3 in round 2; 2,186 unit + 52
integration pass. RED `0d6ab2e`: 33 of 43 failed against inert stubs (the rest pin parity and
existing code); GREEN `bb34a0e`. Round 2 RED `82d03b2`: the shell-reply test failed against a stub
`answer_reply` (the 2 production-alert tests passed at once; mutation proves them); GREEN `ccc33b5`:
`run` uses `answer_reply` (ephemeral); `embed_runtime` posts `embeds alert: <code>` (loopback).
Mutations, all caught: list gate inverted, always, never (6, 4, 2 fail); calling guild served (3);
runtime always live (2); template guard off (1); alert text (1); wire ignores `is_active` (3); mode
unchecked (20); `core_db_ready` skipped (4); any role is staff (1); caller is owner (1); no
`migrate` (17); embeds built without a plan (1); channel id in list (2); home guild `or(0)` (2);
alert channel `None` in `embed_runtime` (1); `ephemeral(false)` (1). Existing assertions kept;
only the `Wiring` and two `Services` literals and `app_wiring` calls gained a field.

## Config keys (staged in `.env.example`, commented, default OFF)
`EMBED_MODE` (off | shadow | live; a typo = off), `EMBED_TEMPLATE_DIR` (needed with the mode on;
else the key is named), `EMBED_PUBLISHERS` (owner default | staff). Needs `GUILD_ID`.

## Limits and NOT done
- STUCK KEY, channel: the post is recorded with its channel. If that channel or message is deleted
  or unreachable no `/embed` call can post the key again: `sync` = `missing_message`, `sync` or
  `post` with `recreate` = `discord_failed`, `post` elsewhere = `key_reused_in_another_channel`.
  No delete or move verb is wired (`posts::delete` unused); only a database edit or a renamed
  template frees the key. Not fixed here.
- STUCK KEY, guild: after `GUILD_ID` changes, `post` of an old key = `key_reused_in_another_guild`
  while `list` shows 0 posts and `sync` 0 keys: the old row is invisible. Not fixed here.
- The target channel is a command argument: start-up cannot check it. A missing permission is
  `discord_forbidden`; a missing channel is `discord_failed` (404 is not told apart on send).
- The poise `run` (guild owner from cache else HTTP, member roles) and `/embed` registration with
  Discord never ran; the shell does not check that a chosen channel belongs to the home guild.
- `/embed sync` without a key syncs every key of the guild; `recreate` (default no) was added.
- The W3a alert text prefix is pinned by a test, not a shared constant. Alerts are per process.
  `DirTemplateSource` follows a symlink inside the directory. Sync-all has no per-call timeout.
- `allow(dead_code)` stays in `embeds/mod.rs`: unused are `Reply::ephemeral`, `alert_text`,
  `SerenityAlerts`, `EmbedFeature`, `EmbedConfig::off`, `parse_or_off`, `posts::delete`,
  `EmbedTemplate::kind`. No new `#[allow]`. Hotspot: `features.rs` (6.3k lines) grows again.
