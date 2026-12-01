# Config file loader (CF2)

Pure module `src/app_config/loader.rs`. It reads no file, no environment and no clock: the
caller passes the TOML text and an environment lookup. It is not wired yet (a later card).

## Goal

`.env` holds only secrets. Every non-secret setting lives in a git-ignored `config.toml`.
The loader flattens that file into the `key -> string` shape the feature parsers already
read through `Fn(&str) -> Option<String>`, so no parser changes.

## Format

- Top-level keys use the same names as today's env keys (`FLASH_MODE`, `JOIN_ROLE_IDS`).
- `[section]` tables are allowed for readability; the section name is ignored.
- A key that appears twice anywhere is refused (`duplicate_key`).
- String as is; integer in decimal; boolean `true`/`false`; an array of integers or of
  strings is joined with `,` and no spaces. Anything else is `unsupported_value`.
- Limits (fail closed, exact boundary accepted): text 256 KiB, 1,000 keys, key 64 chars
  matching `[A-Z][A-Z0-9_]*`, string 8,192 chars, array 1,000 elements.

## Precedence (owner decision 2026-12-01)

1. The config file wins.
2. The environment is only a fallback when the file lacks the key.
3. Then the caller's default.

An empty string in the file counts as present and overrides the environment. A missing
file (`ConfigFile::empty()` or `file: None`) behaves exactly like today: environment only.
`CONFIG_PATH` (bootstrap) and every secret key are read from the environment only.

## Secret guard

A key is secret if it is `DISCORD_TOKEN` or ends with `_TOKEN`, `_SECRET`, `_PASSWORD`,
`_PRIVATE_KEY`, `_API_KEY` or `_CREDENTIAL` (case sensitive). A file containing one is
refused whole (`secret_in_config`, key name only). `Layered::get` never reads a secret
from the file even if one slipped through.

## Helpers

- `unknown_keys(known)`: sorted keys in the file that the caller does not know (typos).
- `env_keys_to_move(env_keys, known)`: sorted names of non-secret known keys still set
  in the environment, so the owner can move them to `config.toml`. Names only.

## Errors

Stable codes: `parse_error` (line number only), `duplicate_key`, `unsupported_value`,
`too_large`, `bad_key`, `secret_in_config`. `Display` may name a valid-shape key; `Debug`
prints only the code and line (file: only the key count). No value or path is ever shown.

## Tests

`cargo test app_config` covers the conversion table, limits at the boundary, secret
suffixes, precedence table, sentinel leak checks and a seeded fuzz (5,000 inputs).
