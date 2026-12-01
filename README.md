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
| Support tickets with verified, restorable archives | Available, off by default |
| Reaction roles (`/reactionrole` command and reaction bindings) | Live |
| Welcome messages and join roles, managed rules embeds | Available, off by default |
| Flash-media expiry timer, bump reminders, member-triggered role snapshot and restore ("safeword") | Available, off by default |
| Audit-log retry queue (re-sends log entries that failed to post) | Available, off by default |
| Role commands and menus, temporary voice rooms, XP and levels, activity statistics | Built and tested, not yet connected |
| Moderation case records and commands, starboard | Built and tested, not yet connected |
| Raid detection, join screening, role memory (decision logic only) | Built and tested, not yet connected |

"Off by default" means a feature does nothing until it is enabled in configuration. Most optional
features have three modes: `off`, `shadow` (observe and report without acting) and `live`.
Support tickets are switched on with a single `TICKETS_ENABLED` setting. Reaction roles are always
on: `REACTION_ROLES_MODE` only chooses which implementation handles them, `off` (the default) keeps
the original handlers and `live` replaces them with the newer one; `shadow` is refused.

## How it is built

- **Decisions are separate from Discord.** The logic that decides what should happen is kept in
  plain functions with no network or clock access, and the code that talks to Discord and the
  database sits behind small interfaces. This keeps the decisions testable offline.
- **Fail closed.** A missing, malformed or ambiguous setting turns a feature off or refuses the
  action instead of guessing.
- **Durable by design.** State is stored in SQLite with versioned migrations, and background work
  runs through a persistent job queue with bounded retries.
- **Tested.** More than 3,100 automated tests (unit and integration). Continuous integration on
  GitHub runs formatting checks, a locked-dependency build and the test suite on Linux with a pinned
  Rust version (1.99.1). Strict Clippy lints are also run locally before changes are merged.
- **Documented.** `docs/architecture.md` explains the code layout with diagrams, and
  `docs/verification/` has a design and test note for most features.

## Tech stack

Rust, Poise, Serenity, Tokio, SQLite (`rusqlite` and `tokio-rusqlite`), `reqwest`, `ring`, serde.

## Setup

Requirements: Rust 1.99.1 (the version pinned in the CI workflow) and a Discord bot application.

```bash
git clone https://github.com/Kenoptic-Anosectia/Discord-Moderation-Hub
cd Discord-Moderation-Hub
cp .env.example .env     # then set DISCORD_TOKEN
cargo run --release
```

`.env.example` documents every setting. Server-specific values such as role, channel and category
IDs are read from environment settings, not hardcoded in the source, and the placeholders in that
file are not usable values. Optional features stay off until you set their mode. Never commit your
`.env`; it holds the bot token.

To run the checks:

```bash
cargo fmt --all -- --check
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
```

## Before you reuse it

Expect to review the permissions on every command, adjust the logging, ticket and role behavior to
your server, and test everything in a staging server before production use.

## Project status

Actively developed. Features are added in small, tested steps and switched on one at a time.

## License

MIT. See [LICENSE](LICENSE).
