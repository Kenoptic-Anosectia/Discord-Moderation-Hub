# Discord // Moderation Hub

[![Rust](https://github.com/Kenoptic-Anosectia/Discord-Moderation-Hub/actions/workflows/rust.yml/badge.svg)](https://github.com/Kenoptic-Anosectia/Discord-Moderation-Hub/actions/workflows/rust.yml)

Discord // Moderation Hub is a custom Discord bot for one private community, written in Rust with
[Poise](https://github.com/serenity-rs/poise) and [Serenity](https://github.com/serenity-rs/serenity).
It brings moderation logging, role workflows, support tickets and several community features into a
single service that I run myself.

## Not a drop-in public bot

This code was written for **my server**: its roles, channels, moderation flow and workflows. It will
not work correctly in another server without changes, and it is best read as a **reference
implementation** or starting point, not a ready-made package.

A separate, general-purpose public edition is **planned**. It is only an idea at this stage, not a
commitment, and it has no schedule or promised features. If it happens it will live in its own
repository, and nothing in this one should be read as a promise about it.

## What it does

Feature status is described honestly, because much of the work is built and tested but not yet switched on.

| Area | Status |
| --- | --- |
| Event logging: message edits and deletions, voice, invites, roles, joins, leaves, bans, AutoMod | Live |
| Staff-authorized age-role command ([details](docs/age-role-command.md)) | Live |
| Close and archive existing support tickets; inspect and restore verified archives | Available, off by default; new tickets cannot be opened |
| Reaction roles (`/reactionrole` command and reaction bindings) | Live |
| Welcome messages and join roles, managed rules embeds | Available, off by default |
| Flash-media expiry timer, bump reminders, member-triggered role snapshot and restore ("safeword") | Available, off by default |
| Audit-log retry queue (re-sends log entries that failed to post) | Available, off by default |
| Role commands and menus, XP and levels, activity statistics | Built and tested, not yet connected |
| Temporary voice rooms | Shadow observation only: counts hub joins, creates no rooms |
| Moderation case records and commands, starboard | Built and tested, not yet connected |
| Raid detection, join screening, role memory (decision logic and storage) | Built and tested, not yet connected |
| Shadow report counters, stat roles, data-request inventory | Built and tested, not yet connected |

Most wired optional features have three modes: `off`, `shadow` (observe and report without acting)
and `live`. Changing a setting for an unwired feature cannot enable it.

`TICKETS_ENABLED = "true"` turns on ticket privacy protection. With valid ticket settings and a
working ticket database, authorized staff can close existing tickets with `/ticket-close` and use
`/ticket-archives` to manage verified archives, including a retention dry run and restore to local
staging. New ticket opening is disabled by a code-level gate, even if an owner posts a panel and a
member presses its button. See [ticket creation](docs/verification/TICKET-CREATION.md) and
[archive commands](docs/verification/ARCHIVE-COMMAND.md).

Reaction roles are always on: `REACTION_ROLES_MODE` only chooses which implementation handles
them. `off` (the default) keeps the original handlers and `live` can replace them with the newer
one; `shadow` is refused.

## How it is built

- **Decisions are separate from Discord.** The logic that decides what should happen is kept in
  plain functions with no network or clock access, and the code that talks to Discord and the
  database sits behind small interfaces. This keeps the decisions testable offline.
- **Fail closed.** A missing, malformed or ambiguous setting turns a feature off or refuses the
  action instead of guessing.
- **Durable by design.** State is stored in SQLite with versioned migrations, and background work
  runs through a persistent job queue with bounded retries.
- **Tested.** More than 4,400 automated tests (unit and integration). Reproduce the count with
  `cargo test --locked --offline` and add up the `test result: ok. N passed` lines. Continuous
  integration on GitHub runs formatting checks, strict Clippy, a locked-dependency build, the
  test suite and the Python ops tests on Linux with a pinned Rust version (1.99.1).
- **Documented.** The [architecture guide](docs/architecture.md) explains the code layout with
  diagrams, and `docs/verification/` has a design and test note for most features.

## Tech stack

Rust, Poise, Serenity, Tokio, SQLite (`rusqlite` and `tokio-rusqlite`), `reqwest`, `ring`, serde.

## Setup

Requirements: Rust 1.99.1 (the version pinned in the CI workflow) and a Discord bot application.

```bash
git clone https://github.com/Kenoptic-Anosectia/Discord-Moderation-Hub
cd Discord-Moderation-Hub
cp config.example.toml config.toml
cp .env.example .env
```

Both local files are gitignored; never commit either one.

- In `config.toml`, use the comments in [config.example.toml](config.example.toml) to choose
  non-secret settings. Uncomment `LOG_CHANNEL_ID`, `AGE_ROLE_1`, and `AGE_ROLE_2` and replace their
  placeholders with values for your server. Leave optional settings commented out unless you need
  them; some document code that is not connected to the bot yet.
- In `.env`, set only `DISCORD_TOKEN`, replacing the placeholder from [.env.example](.env.example).
  An already-exported token takes precedence over `.env`; the token does not belong in TOML.

For non-secret settings, `config.toml` wins over the environment for keys it contains, even when a
value is empty. Absent keys fall back to the environment. Export `CONFIG_PATH` to select a different
TOML file. See the [startup configuration notes](docs/verification/CONFIG-WIRING.md) for details.
Once configured, start the bot from that directory with `cargo run --release`.

To run the checks:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked --offline
python3 -B -m unittest discover -s tests/ops
```

## Before you reuse it

Expect to review the permissions on every command, adjust the logging, ticket and role behavior to
your server, and test everything in a staging server before production use.

## Project status

Actively developed. Features are added in small, tested steps and switched on one at a time.
The migration approval settings and the shadow report core are built and tested but not
connected: no startup gate exists and no shadow report is produced. See
[migration gate](docs/verification/MIGRATION-GATE.md) and
[shadow report](docs/verification/SHADOW-REPORT.md).

## License

MIT. See [LICENSE](LICENSE).
