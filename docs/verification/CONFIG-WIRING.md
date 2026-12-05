# Startup config wiring (CF3)

- Startup loads only `./.env` in the working directory, not any parent `.env`.
  An already-exported variable wins over `.env`. Missing or unreadable `.env` gets a
  path-free status line; startup continues to validate its settings.
- `CONFIG_PATH` selects the config file from the environment. Without it, startup
  looks for `config.toml` in the working directory. A missing file keeps env-only
  behavior. An existing unreadable, oversized, or invalid file stops startup before
  Discord setup. The refusal includes a stable code and, when available, a key name.
  Files are checked against the 256 KiB limit before reading, and the read is bounded.
- A config-file value wins, including an explicit empty string. The environment is
  the fallback when a key is absent. Keep `DISCORD_TOKEN` in the environment or local
  `.env`; a secret in TOML is refused. Keep bootstrap `CONFIG_PATH` out of TOML.
- `Config unknown keys` diagnoses possible typos. `Config env keys to move` lists
  recognized non-secret keys still set in the environment, even if no file is loaded.
  Move only the settings you use to the git-ignored file. These reports print names,
  not values or paths. See `CONFIG-LOADER.md` for the TOML format and parser codes.

## Key inventory

`src/app_config/keys.rs` is the sorted inventory. It was assembled by tracing literal
lookups and key constants in `src/config.rs`, `src/features.rs`, feature `config.rs`
files, and `KEY_*` / `*_KEY` definitions under `src/`, then cross-checking assignments
in `.env.example` (including commented assignments). It includes parser-defined
settings for features not yet wired into `plan_features`. Registering a key makes
it known to the loader's diagnostics; it does not make any feature read it or enable
anything. Excluded: secrets, `CONFIG_PATH`, and non-setting constants. For example,
`BUMP_GUILD_ID` is a diagnostic label (bump uses `GUILD_ID`), and the job queue's
`invalid_key` is a fallback dedupe value.

## Offline verification

Startup tests exercise the real filesystem and process lookup in isolated child
processes with synthetic fixtures, then test core and feature precedence, field-wise
env-only equivalence, non-Unicode fallbacks, fail-closed behavior, and redaction.
The production feature lookup preserves the base behavior: non-Unicode `BUMP_` and
`LOG_OUTBOX_` values become the NUL refusal sentinel, not lossy UTF-8. Non-Unicode
core settings and ticket retention remain invalid unless overridden in the file.
The legacy parent-search helper is compiled only for its unchanged tests.

## Public examples (CF4)

Copy `config.example.toml` to the git-ignored `config.toml`. Uncomment only the
settings you need, replace each placeholder ID, and restart. The untouched example
parses as empty, so it neither enables features nor overrides environment values.
Keep only the bot token in `.env`; `.env.example` shows its placeholder.

`cargo test app_config::example_tests` checks parity with the current key inventory,
parses every sample through the loader, and checks both examples for private values.
It also discovers public `KEY_*: &str` literals under `src/` independently of the
inventory and example, then checks that the loader recognizes each setting and that
it has a commented example assignment. The example allows no URLs. Its unwired
section documents settings that have no effect in production, including policy-only
names not read by a startup parser.
