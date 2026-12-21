# Architecture map of DISCORD // MODERATION_HUB

This page maps the Rust code in `src/` at commit `e290a1a434793cb3823d3afec30e6ca8a118d619`
(the inspected base), for a reader who knows some Rust and wants to learn how the bot is put
together. Most sections give the plain-English story first, then a Mermaid diagram. References
point to the code at that base; if lines drift, search for the named function or type.

Two bases are named in this document, and they mean different things:

- **`e290a1a434793cb3823d3afec30e6ca8a118d619`** is the **inspected base**: the integrated
  state after waves 12-16. Every statement below was read out of the tracked tree at that commit.
- **`9cdaf86b406788e91eaa8123bdef046702d5295c`** is the **historical base** (the Wave 6 clean
  landing). It is quoted where the prose describes what that landing added, and it stays in the
  text as history.

Between the two bases the wiring did change. The wiring that exists is the wiring this page
describes: the voice-room shadow hook, the log-routing shadow observer, and the migration
settings that startup now reads and carries without acting on them. What waves 12-16 added on
top is **unwired** code — no production caller, no startup line, no registered command, no job
kind. Section 1 lists it under "What waves 12-16 added". Nothing here claims that any of it is
enabled, activated, staged or proven live.

Two conventions explain most of the shape of the codebase:

- **Pure core, thin runtime.** Decision logic (what *should* happen) lives in modules with no
  Discord types, clock or I/O. The runtime (what *does* happen) reaches Discord and SQLite
  through injected traits, so the decisions can be tested offline.
- **Off by default, fail closed.** Wired optional features need valid configuration and any
  required startup checks to pass. Baseline handlers don't need a mode; ticket commands have
  their own configuration gate and new ticket opening has a separate hard gate.

## 1. Module map

`src/main.rs:1-45` declares 45 top-level modules. A `mod` declaration, tests, a documented
setting, or `#![allow(dead_code)]` does not tell you whether a feature runs. Follow production
calls from startup, command registration and gateway dispatch. The map groups related modules;
solid arrows show runtime connections (some conditional), and labelled dashed arrows mark
missing runtime connections, not planned rollout work.

Three kinds of module appear in the table below, and the difference matters:

- **Pure core** — decision logic with no serenity type, no clock read and no I/O. It runs
  offline in tests, but only if something calls it.
- **Repository** — a pure core plus a SQLite side that stores what the core decided. Still
  unwired: the bot never runs the migration at startup.
- **Runtime** — a module with a production entry point. Only these rows are "wired".

| Module | Kind | Wired into `src/main.rs`? |
| --- | --- | --- |
| `main`, `features`, `config`, `settings`, `app_config` | entry, registry, config parsing and startup I/O | yes (`src/main.rs:4906-4913`) |
| `tickets` | policy + SQLite + runtime | yes, for existing tickets and archives; opening stays gated |
| `safeword`, `flash` | pure policy + runtime (+ SQLite for safeword) | yes, when its mode is on |
| `welcome` | pure render + runtime + serenity adapter | yes, when its mode is on (W3a) |
| `embeds` | pure template + SQLite + serenity adapter | yes, `/embed` (W3b) |
| `preflight`, `preflight_wiring` | pure report + Discord facts | yes (startup preflight) |
| `role_menus::reactions` | SQLite + Discord | yes, when `REACTION_ROLES_MODE` is live |
| `roles`, `jobs`, `storage` | role service, queue + runner, opener | yes (via `features`) |
| `log_outbox`, `bump` | policy, SQLite, runtime, Serenity adapters | yes, conditional (`src/features.rs:2720-2727`, `src/features.rs:2717-2719`) |
| `voice_rooms` | runtime hook, SQLite repository, Serenity ports | **shadow only**, when `VC_MODE=shadow` (W8-VR-B): counts hub joins; no rooms, no database, no `/vc`; live and the commands are unwired |
| `stats`, `activity`, `levels`, `moderation`, `starboard`, `role_admin`, `role_menus` menus | mixed | no startup, command or event wiring for these features; `stats` has chart, query and command code; `starboard` has a pure observation outcome (`src/starboard/policy.rs:871`) |
| `challenge_token`, `stats_history`, `ticket_retention` | policy only | no; declared at `src/main.rs:6`, `src/main.rs:37` and `src/main.rs:41`, respectively |
| `alt_signal`, `mod_tools`, `permissions` | pure policy only (Wave 6) | no; declared at `src/main.rs:2`, `src/main.rs:19` and `src/main.rs:21`, respectively |
| `role_memory` | pure policy + SQLite repository + restore preview (Wave 6) | no; declared at `src/main.rs:27`. The repository declares the `role_memory` table but the bot never migrates it |
| `data_requests`, `join_gate`, `lockdown`, `log_routing`, `raid`, `statdocks`, `suggestions`, `verification` | policy only (plus the unwired adapters listed below) | no production entry point; `data_requests` also has a counts-only inventory (`src/data_requests/inventory.rs:1`) |
| `shadow_report` | pure report core (waves 12-16) | no; declared at `src/main.rs:32` and marked "wired only by the dedicated-entry card" (`src/shadow_report.rs:2`) |
| `statroles` | pure policy (waves 12-16) | no; declared at `src/main.rs:35` |
| `storage::probe`, `storage::approvals` | read-only probe, pure approval parser (waves 12-16) | no startup caller (`src/storage.rs:868`, `src/storage.rs:13`); approvals are parsed and carried, never acted on |

Every row from `stats` down is a **pure** or **repository** module with no startup,
command or event wiring. `grep` over `src/` finds no `crate::alt_signal`, `crate::mod_tools`,
`crate::permissions`, `crate::role_memory`, `crate::levels::retention`, `crate::shadow_report`,
`crate::statroles` or `crate::data_requests` reference outside the
module's own files, so the absence is a fact about the tree rather than a reading of the
`#![allow(dead_code)]` markers. Two apparent counter-examples are internal, not wiring:
`src/stats/command.rs:574` and `src/stats/query.rs:470` use `crate::activity::repository` from
inside the unwired `stats` module, and `src/mod_tools/policy.rs:16` uses
`crate::moderation::policy` from inside another unwired module.

The three standalone policies are not alternate implementations selected by a runtime flag:

- `challenge_token` (`src/challenge_token/policy.rs:490`) signs and checks one-time challenges;
  neither the verification policy nor a Discord handler calls this module.
- `stats_history` (`src/stats_history/policy.rs:435`) computes membership history and usage
  aggregates; neither the gateway nor the `stats` query and command code calls it.
- `ticket_retention` (`src/ticket_retention/policy.rs:577`) computes retention verdicts; it
  does not drive `/ticket-archives retention`. That action uses the older dry-run planner in
  `tickets::retention` (`src/tickets/archive_manage.rs:293`) and deletes nothing.

The Wave 6 pure policies follow the same pattern and are documented in their own files:

- [`alt_signal`](../src/alt_signal/policy.rs) hashes keyed signals
  (`hash_signals`, `src/alt_signal/policy.rs:508`), expires retention (`expiry`,
  `src/alt_signal/policy.rs:859`) and audits investigator access (`volume_alert_checked`,
  `src/alt_signal/policy.rs:1277`). It is Discord-free and unwired
  (`docs/verification/ALT-SIGNAL-POLICY.md`).
- [`permissions`](../src/permissions/policy.rs) decides, from plain facts, whether an actor
  may run a command (`authorize`, `src/permissions/policy.rs:740`) and whether an actor is
  exempt from an automatic system (`is_exempt`, `src/permissions/policy.rs:858`)
  (`docs/verification/PERMISSION-MODEL.md`). Its own module docs warn that the model has no
  guild id, so it cannot tell the `@everyone` role from an ordinary role — a caller that
  passes the guild id as a role id grants the command to every member.
- [`mod_tools`](../src/mod_tools/policy.rs) decides a purge plan (`plan_purge`,
  `src/mod_tools/policy.rs:279`), an infractions page (`page_cases`,
  `src/mod_tools/policy.rs:447`), a reason edit (`edit_reason`,
  `src/mod_tools/policy.rs:609`), an export shape (`shape_export`,
  `src/mod_tools/policy.rs:695`) and a moderator activity summary (`moderator_summary`,
  `src/mod_tools/policy.rs:788`) (`docs/verification/MOD-TOOLS-POLICY.md`). It imports the
  `moderation` policy for `Action` and `MAX_REASON_CHARS`, so the two unwired modules are
  coupled to each other but to nothing at runtime.
- [`role_memory`](../src/role_memory/repository.rs) stores one row per `(guild, user)`
  (`save`, `src/role_memory/repository.rs:271`) and reads back exactly what the policy
  decided (`load`, `src/role_memory/repository.rs:312`). It is a repository, not a runtime:
  its `migrate` (`src/role_memory/repository.rs:176`) is never called at startup, so the
  `role_memory` migration is declared but never run
  (`docs/verification/ROLE-MEMORY-REPOSITORY.md`).
- [`levels::retention`](../src/levels/retention.rs) decides what happens to a departed
  member's XP (`decide`, `src/levels/retention.rs:113`) and keeps the exact retention
  boundary (`due`, `src/levels/retention.rs:18`). It is unwired too, so the bot creates
  neither the `xp_left` nor the `xp_left_sequence` table
  (`docs/verification/LEVELS-RETENTION.md`).

### The four built-but-unwired adapters

The four adapters below landed after the historical base
`9cdaf86b406788e91eaa8123bdef046702d5295c` and are all still here at the inspected base. Each
one sits on top of an existing pure policy, so each one can answer "what would happen?" without
touching Discord, the clock or the database. **All four are built and NOT wired.** None of them
has a production caller, none of them is reachable from startup, from the slash-command list or
from the event router, and none of them is enabled, activated, staged or proven live. They are
building blocks for a later wiring card, and each one's own module carries a
`#![allow(dead_code)]` marker with the note "wired by a later card".

| Adapter | Source | Status | What it answers | Its own doc |
| --- | --- | --- | --- | --- |
| `statdocks/shadow` | `src/statdocks/shadow.rs` | BUILT, NOT WIRED | which channel names **would** change, as counts only | `docs/verification/STATDOCKS-SHADOW.md` |
| `data_requests/preview` | `src/data_requests/preview.rs` | BUILT, NOT WIRED | how many rows an export or a retention sweep **would** cover | `docs/verification/DSR-PREVIEW.md` |
| `role_memory/preview` | `src/role_memory/preview.rs` | BUILT, NOT WIRED | whether a saved role record **would** be restorable, as counts only | `docs/verification/ROLE-MEMORY-PREVIEW.md` |
| `mod_tools/scoped_summary` | `src/mod_tools/scoped_summary.rs` | BUILT, NOT WIRED | the moderation activity summary for **one** guild | `docs/verification/MOD-TOOLS-POLICY.md` |

What each one does, in plain English. Each bullet ends with what is **not** there:

- **`statdocks/shadow`** — the statdocks policy decides which voice-channel names should change.
  The shadow adapter simulates that decision in its own memory and returns redacted counts
  (`simulate`, `src/statdocks/shadow.rs:186`). It has no Discord client, no HTTP port and no
  endpoint. The report carries only counts — `docks_configured`, `docks_not_simulated`,
  `renames_simulated`, `renames_not_shadow`, `renames_in_window`, `budget_remaining` — and no
  channel id, channel name, member count or template can be read out of it. The simulated
  memory is deliberately **not** the live memory: `ShadowState` (`src/statdocks/shadow.rs:83`)
  keeps the policy's state private, so a simulated run can never be handed to the live path.
  **Not wired:** nothing calls it, so no simulated rename reaches any channel.
- **`data_requests/preview`** — the data-request policy decides whether an export, an erasure
  or an opt-out may proceed. The preview adapter turns that decision into counts
  (`preview`, `src/data_requests/preview.rs:75`). `off` returns no counts at all; `shadow` and
  `live` produce the same projection and neither of them can apply it. The adapter takes
  synthetic relationship facts and store counts, never identifiers or timestamps.
  **Not wired:** no command and no handler calls it, so no export, erasure or opt-out is
  affected by it.
- **`role_memory/preview`** — the role-memory policy decides whether a member's saved roles may
  be restored. The preview adapter is the boundary in front of it
  (`preview_restore`, `src/role_memory/preview.rs:69`). It checks that the home guild matches
  the saved record and the current facts, that the facts name that member, and that the role
  facts are complete and consistent; a missing or contradictory fact blocks the whole preview
  instead of being filled in with a default. It returns a hypothetical eligible count and counts
  by skip-reason code, or a single block reason — no grant list, no identifiers, no settings
  values, no timestamps. **Not wired:** nothing calls it, so no member's roles are saved or
  restored by it.
- **`mod_tools/scoped_summary`** — the moderation tools policy summarises what moderators did in
  a window. The scoped adapter narrows that to one guild
  (`scoped_moderator_summary`, `src/mod_tools/scoped_summary.rs:9`). A missing or zero guild is
  refused before the window or the `top` limit are even looked at; for a valid guild the
  existing `moderator_summary` rules apply unchanged. **Not wired:** it is the one adapter of
  the four with **no caller at all** outside its own `pub mod` line, so no summary is produced
  anywhere.

**How the "not wired" claim was checked.** For each adapter, the tracked tree at the inspected
base was searched for a caller. The only references outside the four modules are the `mod`
declarations in `src/main.rs` (`src/main.rs:8` for `data_requests`, `src/main.rs:19` for
`mod_tools`, `src/main.rs:27` for `role_memory`, `src/main.rs:34` for `statdocks`) and the
`pub mod` lines inside the modules themselves (`src/statdocks/mod.rs:18`,
`src/data_requests/mod.rs:5`, `src/role_memory/mod.rs:5`, `src/mod_tools/mod.rs:11`). Every
`crate::` reference is an import **inside the module's own files**
(`src/statdocks/shadow.rs:34` and `src/role_memory/preview.rs:151`), and the two
`role_memory` strings in `src/data_requests/policy.rs:58` and `src/data_requests/policy.rs:868`
are a store **name**, not a code reference. `src/features.rs` can compose the statdocks shadow
(`compose_statdocks`, `src/features.rs:1706`), but no caller in `src/main.rs` starts it and the
other three have no caller outside their own module. That is why the label is **built, not
wired** and not something weaker.

**What this section does not claim.** No adapter is enabled. No adapter has been run against
Discord, against a production database or against a staging guild. No adapter has a startup
line, a registered command or a registered job kind. The evidence for each adapter is the
offline test suite and its own verification document; there is no live evidence, and no claim
here should be read as one.

```mermaid
flowchart TB
  subgraph WIRED["Wired into main.rs / features.rs"]
    main["main.rs<br/>Poise commands, event handler"]
    app["app_config/<br/>startup I/O and layered lookup"]
    cfg["config.rs + settings.rs<br/>core settings, Mode, ID lists"]
    feat["features.rs<br/>plan / gate / build / wire / dispatch"]
    pre["preflight (pure)<br/>preflight_wiring (Discord facts)"]
    pure["Pure helpers<br/>privacy_scope, text_helpers,<br/>deletion_attribution, archive_safety"]
    tick["tickets/<br/>policy, privacy, runtime, SQLite"]
    feats["flash, safeword, welcome, embeds,<br/>bump, log_outbox, role_menus::reactions"]
    roles["roles/<br/>eligibility, grant, runtime"]
    jobs["jobs/<br/>queue (SQLite), runner (async)"]
    store["storage.rs<br/>opener + migrations"]
  end
  subgraph UNWIRED["No production entry point"]
    challenge["challenge_token::policy"]
    history["stats_history::policy"]
    retention["ticket_retention::policy"]
    wave6["Wave 6 pure cores:<br/>alt_signal, permissions, mod_tools,<br/>role_memory (policy + repository),<br/>levels::retention"]
    adapters["Four adapters, built not wired:<br/>statdocks::shadow,<br/>data_requests::preview,<br/>role_memory::preview,<br/>mod_tools::scoped_summary"]
    w16["Waves 12-16, built not wired:<br/>storage::probe + approvals,<br/>shadow_report core, statroles,<br/>statdocks snapshot, starboard observation"]
    rest["Other unwired features and policies<br/>see table"]
  end
  main -->|"startup::load"| app
  main -->|"Config::from_lookup with layered settings"| cfg
  main -->|"plan_features, start_gated, wire"| feat
  main -->|"ticket repository, reconcile"| tick
  main -->|"attribution, text helpers"| pure
  tick -->|"archive input validation"| pure
  feat -->|"logger exclusion policy"| pure
  main -->|"SerenityFacts"| pre
  feat -->|"plan, build, dispatch"| feats
  feat -->|"startup_preflight, gate_plan"| pre
  feat -->|"open and migrate core database"| store
  feat -->|"register kinds and start runner"| jobs
  feats -->|"grant roles"| roles
  feats -->|"schedule and run jobs"| jobs
  main -.->|"unwired: no token handler"| challenge
  main -.->|"unwired: no history collection or command"| history
  tick -.->|"unwired: archive commands do not call this policy"| retention
  main -.->|"unwired: Wave 6 pure cores, no caller"| wave6
  main -.->|"unwired: no production caller"| adapters
  main -.->|"unwired: no startup caller"| w16
  main -.->|"unwired: no startup, command or event entry"| rest
  classDef unwired stroke-dasharray: 5 5,stroke:#888888,color:#555555
  class challenge,history,retention,wave6,adapters,w16,rest unwired
```

### The four adapters at a glance

Each adapter is a thin, pure shell around an existing policy. The dashed arrows are the
**missing** connections — the reason the label is "not wired". The diagram uses neutral example
names only; no real id, channel name or template appears in it.

```mermaid
flowchart TB
  main["main.rs<br/>startup, commands, event router"]
  subgraph UNWIRED["Built, NOT wired - no production caller"]
    sdpol["statdocks::policy<br/>decides a rename"]
    sd["statdocks::shadow<br/>simulate - counts only"]
    sdsnap["statdocks::runtime<br/>cache snapshot + tick"]
    drpol["data_requests::policy<br/>decides export or erasure"]
    dr["data_requests::preview<br/>preview - counts only"]
    drinv["data_requests::inventory<br/>counts only"]
    rmpol["role_memory::policy<br/>decides a restore"]
    rm["role_memory::preview<br/>preview_restore - counts only"]
    mtp["mod_tools::policy<br/>moderator_summary"]
    mt["mod_tools::scoped_summary<br/>one guild only"]
    star["starboard::policy<br/>observe_star_change - pure"]
    rep["shadow_report<br/>redacted counts per feature"]
  end
  sd -->|"delegates to"| sdpol
  sdsnap -->|"calls"| sd
  dr -->|"delegates to"| drpol
  rm -->|"delegates to"| rmpol
  mt -->|"delegates to"| mtp
  main -.->|"unwired: nothing calls the adapter"| sd
  main -.->|"unwired: nothing starts the scheduler"| sdsnap
  main -.->|"unwired: nothing calls the adapter"| dr
  main -.->|"unwired: no caller"| drinv
  main -.->|"unwired: nothing calls the adapter"| rm
  main -.->|"unwired: nothing calls the adapter"| mt
  main -.->|"unwired: no caller, unattached"| star
  main -.->|"unwired: no dedicated entry yet"| rep
  classDef unwired stroke-dasharray: 5 5,stroke:#888888,color:#555555
  class sd,sdsnap,dr,drinv,rm,mt,star,rep unwired
```

### What waves 12-16 added

Seven additions landed after the four adapters. None of them has a production caller; the
migration settings are read at startup and carried, and nothing acts on them.

- **Migration probe and inventory** (`src/storage.rs`) — BUILT, NOT WIRED; `probe`
  (`src/storage.rs:1415`) has no startup caller.
- **Approval parser and settings** (`src/storage/approvals.rs`) — PARSED AND CARRIED; startup
  reads both keys and nothing acts on them.
- **Shadow report core** (`src/shadow_report.rs`) — BUILT, NOT WIRED; the module says the
  dedicated entry wires it (`src/shadow_report.rs:2`).
- **Shadow settings keys** (`src/app_config/keys.rs`) — REGISTERED, INERT: `SHADOW_ALL` and
  `SHADOW_REPORT_INTERVAL_SECS` (`src/app_config/keys.rs:118`).
- **Statdocks snapshot conversion** (`src/statdocks/runtime.rs`) — BUILT, NOT WIRED; the
  scheduler is composed only in tests.
- **Starboard observation outcome** (`src/starboard/policy.rs`) — PURE, UNATTACHED:
  `observe_star_change` (`src/starboard/policy.rs:871`).
- **Data-request policy, inventory and preview** (`src/data_requests/mod.rs`) — BUILT, NOT
  WIRED; the module carries `#![allow(dead_code)]` (`src/data_requests/mod.rs:1`).

In plain English:

- **The probe** reads one store's stored version and reports `Absent`, `Current`, `Pending` or
  `Refused(code)` without writing (`ProbeStatus`, `src/storage.rs:870`). The inventory it reads
  is compiled into the binary (`MIGRATION_INVENTORY`, `src/storage.rs:107`).
- **The approval parser** turns `MIGRATION_APPROVALS` into owned tokens and refuses the whole
  list with one code when any token is bad (`parse_approvals`,
  `src/storage/approvals.rs:80`). Startup reads both migration keys (`src/main.rs:4916`) and
  carries the parsed result in `Settings` (`src/main.rs:4975`), where the field comment says
  "Startup does not read this" (`src/features.rs:332`). **No startup gate exists at this
  base**: no probe runs, no approval is checked and no store open is refused.
- **The shadow report core** counts decisions per feature and writes redacted lines (`record`,
  `src/shadow_report.rs:158`; `flush`, `src/shadow_report.rs:254`). Its own page is
  [SHADOW-REPORT](verification/SHADOW-REPORT.md).
- **The shadow keys** are in the known-key list and in the example file, commented out; the
  key list says nothing reads them yet (`src/app_config/keys.rs:418`).
- **The statdocks snapshot** turns the gateway cache into plain facts for one home guild
  (`CacheSnapshot`, `src/statdocks/runtime.rs:103`; `home_facts`,
  `src/statdocks/runtime.rs:182`; `SerenitySnapshotSource`, `src/statdocks/runtime.rs:310`).
- **The starboard observation** returns one of eight outcomes for one star change and never an
  id or content (`Observation`, `src/starboard/policy.rs:800`).
- **The data-request modules** — policy, counts-only inventory and preview — are all unwired
  (`src/data_requests/mod.rs:1`).

Where the future gate would sit: between the probe and any writable open — before
`Features::start` opens `core.sqlite` (`src/features.rs:2897`) and before `setup` opens the
ticket and reaction-role files (`src/main.rs:4959-4972`). That gate is a later card; nothing
in this repository implements it.

```mermaid
flowchart TB
  keys["MIGRATION_APPROVALS,<br/>MIGRATION_BACKUP_VERIFIED"]
  carry["features::MigrationSnapshot<br/>parsed at startup, carried in Settings<br/>INERT"]
  appr["storage::approvals<br/>parse_approvals, decide, suggest_token"]
  probe["storage::probe<br/>read-only version report<br/>never writes"]
  gate["FUTURE startup gate<br/>DOES NOT EXIST AT THIS BASE"]
  open["Wired today:<br/>core.sqlite, ticket and reaction-role files<br/>no gate"]
  keys -->|"main.rs reads"| carry
  carry -->|"parses with"| appr
  probe -.->|"would report to"| gate
  appr -.->|"would authorise"| gate
  gate -.->|"would sit before"| open
  classDef unwired stroke-dasharray: 5 5,stroke:#888888,color:#555555
  class probe,appr,gate unwired
```

## 2. Startup flow

Startup loads settings, plans optional features without Discord calls, then builds the live
runtime. With all optional features off, the baseline still starts but no optional feature does.

1. `main` (`src/main.rs:4906`) calls `app_config::startup::load` (`src/app_config/startup.rs:115`).
   It loads only the `.env` file in the working directory, then reads the settings file named
   by the `CONFIG_PATH` environment variable (a config.toml file in the working directory by
   default, `src/app_config/startup.rs:122`).
   Missing TOML permits environment fallback; an unreadable or invalid file refuses startup
   before Discord setup. `Layered::get` (`src/app_config/loader.rs:309`) prefers a present file
   value, including an empty string. `Config::from_lookup` (`src/config.rs:171`) reads the bot
   token separately from the environment; `Config`'s `Debug` redacts it (`src/config.rs:112`).
   See the [public settings example](../config.example.toml) and
   [startup configuration notes](verification/CONFIG-WIRING.md).
2. `features::plan_features` (`src/features.rs:951`) builds a `FeaturePlan` at startup using
   that same layered lookup. It covers flash, safeword, reaction roles, welcome, embeds, bump
   and the audit-log outbox. With every `*_MODE` unset the optional plan is empty. The Wave 6
   pure cores are not in the plan: `plan_features` calls no `alt_signal`, `permissions`,
   `mod_tools`, `role_memory` or `levels::retention` function, so their mode keys never
   reach a feature decision. `ROLE_MEMORY_MODE` appears in `src/app_config/keys.rs:107`, but
   that list only records which key names the parsers recognise; it wires nothing. Startup also
   reads `MIGRATION_APPROVALS` and `MIGRATION_BACKUP_VERIFIED` (`src/main.rs:4916`) and hands
   them to `features::Settings::from_config_with_migration` (`src/main.rs:4975`); the parsed
   tokens are carried and never consulted, so no store open is gated.
3. `framework_commands` (`src/main.rs:3274`) adds `/safeword`, `/embed` and `/bump` when planned.
   `configured_commands` (`src/main.rs:4870`) supplies `/age-verified`, `/reactionrole`, and the
   four ticket commands only when the ticket settings are valid. A planned optional command
   can still refuse if its feature does not start.
4. Poise's `setup` registers the list globally and opens the reaction-role database. With valid
   ticket settings it also opens the ticket database and reconciles interrupted tickets
   (`src/main.rs:4959-4972`).
5. `features::start_gated` (`src/features.rs:2636`) runs Discord preflight
   (`src/preflight_wiring.rs:301`). `gate_plan` (`src/features.rs:1429`) checks readiness for
   flash, safeword, welcome and bump. The outbox builder makes its own checks. Only features
   that pass their checks are handed to the registry.
6. `Features::start` (`src/features.rs:2897`) opens `core.sqlite` only when a retained feature
   needs it. It registers job kinds, opens the database, prepares feature tables and starts the
   runner only if registered kinds remain. Failures drop the affected features. With all
   optional features off, this creates no core database, job table or runner task.
7. `app_wiring` (`src/main.rs:3251`) uses `features::wire` (`src/features.rs:2773`) and the
   registry's active set to install handles and decide who owns reaction events and which flash
   channels the logger skips. After `client.start()` returns, `features.stop()` stops any runner
   (`src/main.rs:5085-5089`, the call itself at `src/main.rs:5087`).

```mermaid
flowchart TB
  main["main loads app_config::startup<br/>local dotenv + TOML"]
  config["Config::from_lookup<br/>layered settings + environment token"]
  refuse["Stop before Discord setup"]
  plan["plan_features<br/>uses the layered lookup"]
  cmds["framework_commands<br/>baseline, configured tickets, planned feature commands"]
  setup["Poise setup<br/>register globally, open reaction-role and eligible ticket databases"]
  gated["start_gated<br/>preflight and build eligible features"]
  start["Features::start"]
  need["Any retained feature needs core.sqlite?"]
  alloff["All-off parity:<br/>no core.sqlite, no runner, no job table"]
  open["Register job kinds, open core.sqlite,<br/>prepare feature tables"]
  reg["Any job kind still registered?"]
  nojobs["database open, no runner<br/>(for example safeword or embeds only)"]
  runner["TokioJobStarter<br/>reconcile before claiming jobs"]
  dropped["Drop affected features"]
  wiring["app_wiring<br/>install only started handles"]
  stop["features.stop after the client returns"]
  main --> config --> plan --> cmds --> setup --> gated --> start
  main -->|"config file refused"| refuse
  config -->|"required setting refused"| refuse
  start --> need
  need -->|"no"| alloff
  need -->|"yes"| open --> reg
  open -->|"database refused"| dropped
  reg -->|"no"| nojobs
  reg -->|"yes"| runner
  alloff --> wiring
  nojobs --> wiring
  runner -->|"started"| wiring
  runner -->|"failed to start"| dropped
  dropped --> wiring
  wiring --> stop
```

## 3. Event flow

One gateway event travels through two lanes in `route_event` (`src/main.rs:3386`): the
**feature lane** first, then the **logger lane**. A feature is never skipped because the
logger's privacy guard said no, and a refused feature-lane event still reaches the logger lane.

1. `Features::dispatch` (`src/features.rs:3003`) returns at once when no feature is active.
   Otherwise it applies the **home-guild filter**: `guild_filter` turns `GUILD_ID` into
   `GuildFilter::Only`, `Any` or `Closed` (`src/features.rs:97`). With one guild configured,
   `guild_allows` passes events that provably belong to it and events that are not guild-bound
   at all (`src/features.rs:112`). An unreadable `GUILD_ID` closes the filter instead of
   widening it to every guild.
2. Each surviving feature's `handle` is awaited in registration order. Dispatch never touches
   the message cache. A feature may check the guild again (welcome: `src/welcome/discord.rs:315`).
3. The logger lane runs the ticket privacy guard, `tickets::privacy::guarded`
   (`src/tickets/privacy.rs:295`), which calls `decide` (`src/tickets/privacy.rs:186`). It acts
   **only when `TICKETS_ENABLED=true`** (`src/config.rs:203`, passed in at `src/main.rs:3400`);
   otherwise `decide` allows everything (`src/tickets/privacy.rs:193`). When on, missing settings
   or repository cause channel-bearing events to be skipped. In ticket scope, a known ticket
   channel, a ticket category or a lookup that cannot be resolved also means *skip*. An
   `InteractionCreate` bypasses the privacy skip (`src/tickets/privacy.rs:309`), because ticket
   buttons are handled inside the sink.
4. Inside that guard, the log-exclusion gate (`features::message_gate`, `src/features.rs:529`)
   drops the four message events from excluded channels and categories and from the flash
   channels. An exclusion list that could not be read blocks every guild message.
5. `log_event` (`src/main.rs:3418`) calls `with_audit_scope` (`src/main.rs:3453`), which runs
   the body behind `guarded_log` (`src/main.rs:2272`) so DMs cannot reach the guild logger.
   The active outbox is available to audit sends inside that scope
   (`src/main.rs:3453-3470`); it does not bypass the privacy gates. The legacy reaction-role
   arms stand down when the new feature owns the events (`src/main.rs:3317`).
6. With ticket settings and storage, the logger body routes panel buttons to
   `tickets::runtime::component` (`src/main.rs:3498-3504`). The handler passes the hard gate
   (`OPENING_APPROVED = false`, `src/tickets/runtime.rs:28`) to the controller. This does not
   disable the separate `/ticket-close`, `/ticket-recover` or `/ticket-archives` handlers
   (`src/main.rs:4835-4868`).
7. **Shadow only, not live:** inside the guarded logger sink — after the ticket guard, the
   exclusion gate and the guild guard — the logger routing observer counts what the router
   *would* do (`src/main.rs:3447`, `src/features.rs`: `compose_log_routing`). It owns **no
   sender**: no writer, no HTTP client and no database handle, so it never posts to Discord
   and never writes to SQLite, and the legacy logging path and its message order are
   unchanged. `LOGROUTE_MODE=live` is refused with the code `mode_not_supported`; only
   `LOGROUTE_MODE=shadow` composes an observer.
8. **Shadow only, not live:** the feature lane also hands voice-state updates to the voice-room
   shadow hook (`src/features.rs:2524`, registered by `start_gated`, `src/features.rs:2734`).
   With `VC_MODE=shadow` it counts that a human joined a hub channel in the home guild and
   creates, moves, renames and deletes **nothing**: it needs no core database, registers no job
   kind and adds no `/vc` command. The preflight is asked first (`src/features.rs:1388`), and a
   verdict that is not `ready` drops only this feature (`src/features.rs:1495`).
   `VC_MODE=live` is refused with the code `mode_not_supported`.

```mermaid
flowchart TB
  ev["Serenity FullEvent<br/>event_handler"]
  route["route_event"]
  disp["Features::dispatch"]
  filt["guild_allows<br/>home-guild filter"]
  feats["each active feature's handle,<br/>in registration order"]
  nofeat["No feature sees the event"]
  priv["tickets::privacy::guarded<br/>lockdown when TICKETS_ENABLED is true"]
  gate["features::message_gate<br/>excluded channels, categories, flash"]
  scope["log_event_guarded<br/>with_audit_scope and guarded_log<br/>exclude DM logging paths"]
  body["log_event_body<br/>event-specific handling"]
  obs["Logger routing observer<br/>SHADOW ONLY, no sender<br/>counts what the router would do"]
  vcs["Voice-room shadow hook<br/>SHADOW ONLY, counts hub joins<br/>no room, no database"]
  send["Audit sends<br/>outbox fallback when active and eligible"]
  button["Ticket component handler<br/>opening refused by the hard gate"]
  drop["Skip the event in the logger"]
  ev --> route
  route -->|"1. feature lane"| disp
  disp -->|"active features"| filt
  disp -->|"none active"| nofeat
  filt -->|"allowed"| feats
  feats -->|"VC_MODE=shadow"| vcs
  filt -->|"refused"| nofeat
  route -->|"2. logger lane"| priv
  priv -->|"Allow, or interaction on Skip"| gate
  priv -->|"Skip, not an interaction"| drop
  gate -->|"Allow"| scope
  gate -->|"Skip"| drop
  scope -->|"allowed, including components"| body
  scope -->|"logging path without guild ID"| drop
  scope -->|"allowed"| obs
  body -->|"eligible log write"| send
  body -->|"component with ticket settings and storage"| button
```

## 4. Job queue and runner

Durable timers live in the `jobs` table of `core.sqlite`. The queue (`src/jobs/queue.rs`) is
synchronous and Discord-free: every function takes the connection and the current time from the
caller, so no clock is read inside it and every result is reproducible.

- **States** (`JobState`, `src/jobs/queue.rs:118`): `pending`, `running`, `done`, `failed`,
  `abandoned`, enforced by a `CHECK` (`src/jobs/queue.rs:55`). The last three are terminal
  (`src/jobs/queue.rs:149`).
  `dedupe_key` is `UNIQUE` and `schedule` is `INSERT ... ON CONFLICT DO NOTHING`
  (`src/jobs/queue.rs:405`).
- **Claiming** is a compare-and-swap: one `UPDATE ... WHERE state = 'pending' AND due_at <= now`
  moves the row to `running` and bumps `attempts` (`try_claim`, `src/jobs/queue.rs:425`). Exactly
  one claimer wins. A row with a malformed kind or payload is failed on its own (`claim_due`,
  `src/jobs/queue.rs:438`).
- **Retries**: `fail` (`src/jobs/queue.rs:551`) puts the row back to `pending` at
  `now + backoff` while claims used are below `max_attempts`, and makes it `failed` when not.
  Backoff is `min(cap, base * 2^(attempts-1))` (`src/jobs/queue.rs:212`); the default is base
  30 s, cap 600 s, 5 attempts (`src/jobs/queue.rs:196`).
- **Per-kind retry policy**: `Registry::register_with_retry` (`src/jobs/runner.rs:227`) gives a
  kind its own policy, also used on restart. Flash uses 3 attempts
  (`src/flash/runtime.rs:48`).
- **Terminal errors**: a handler fails with a `&'static str` code (`HandlerError`,
  `src/jobs/runner.rs:132`), so no runtime text can ride along. `HandlerError::terminal` skips
  the retries (`TERMINAL`, one attempt, `src/jobs/runner.rs:496`). A code that is not a plain
  token is stored as `invalid_error_code` (`src/jobs/queue.rs:40`); a kind with no handler fails
  with `no_handler` (`src/jobs/runner.rs:746`).
- **Interruptions**: a handler that times out or panics is a *terminal* failure for an
  `AtMostOnce` kind (`failed`, not `abandoned`, while the runner is up), `outcome_unknown` for
  a kind that opted into `track_uncertainty`, and a retryable failure otherwise
  (`src/jobs/runner.rs:578-587`). While the runner is up, only such an uncertain job out of
  attempts becomes `abandoned` (`src/jobs/queue.rs:646-655`). Flash is one
  (`src/flash/runtime.rs:656-660`).
- **Final-ack observer**: `Registry::observe_final` (`src/jobs/runner.rs:246`) installs a
  best-effort callback fired **after** the final acknowledgement is committed, with
  `FinalOutcome::Done`, `Failed` or `Abandoned` (`src/jobs/runner.rs:178`, `flush_acks`
  `src/jobs/runner.rs:683`). It is for reporting only and is not replayed after a restart.
- **Restart reconciliation**: `Runner::start` (`src/jobs/runner.rs:459`) resolves rows a dead
  process left in `running`, once, before anything is claimed (the per-kind variant of
  `reconcile_after_restart`, `src/jobs/queue.rs:738`). A `RunAgain` kind goes back to `pending`
  (code `job_outcome_unknown` if it tracks uncertainty, else `restart_rerun`). With attempts
  used up it becomes `failed`, or `abandoned` if it tracks uncertainty
  (`src/jobs/queue.rs:791-798`; flash's delete jobs track uncertainty). An `AtMostOnce` kind,
  or a kind that is not registered, becomes `abandoned`. Abandoned rows are counted in the
  start-up line.
- **The rule**: the SQLite row is the truth and a queued job is a **disposable wake-up**. The
  handler re-reads the state it depends on and does nothing if it already advanced
  (`src/log_outbox/runtime.rs:6-10`, `src/bump/runtime.rs:9-12`).

```mermaid
stateDiagram-v2
  [*] --> pending: schedule (dedupe_key is UNIQUE)
  pending --> running: claim_due CAS, attempts + 1
  pending --> failed: malformed kind or payload at claim
  running --> done: handler Ok, complete()
  running --> pending: retryable error with attempts remaining
  running --> failed: terminal error, no_handler, or attempts used up
  running --> abandoned: track_uncertainty, outcome unknown, attempts used up
  running --> pending: restart, RunAgain with attempts remaining
  running --> failed: restart, RunAgain out of attempts without uncertainty tracking
  running --> abandoned: restart, RunAgain out of attempts with uncertainty tracking, AtMostOnce, or unregistered
  done --> [*]: observe_final(Done)
  failed --> [*]: observe_final(Failed)
  abandoned --> [*]: observe_final(Abandoned), or counted at start-up
```

## 5. A feature end to end: `flash`

The flash feature expires media posts in the configured flash channels after a delay. Every
layer is visible in it. (`welcome` has the same shape; see the end of this section.)

1. **Config**: `flash::config::load` (`src/flash/config.rs:103`) parses the `FLASH_*` keys
   through the shared helpers in `settings`. A refused value switches the feature off and names
   the key only (`refused`, `src/flash/config.rs:175`). `plan_flash` (`src/features.rs:799`) puts
   the result in the plan.
2. **Pure policy**: `flash::policy::decide` (`src/flash/policy.rs:391`) takes plain
   `MessageFacts` and returns `Decision::Expire(ExpirePlan)` or `Decision::Ignore(IgnoreReason)`.
   It reads no clock and holds no serenity type. The notice is built from the role id, author
   id and channel id only, so the flashed content can never be quoted (`render_notice`,
   `src/flash/policy.rs:441`).
3. **Runtime over traits**: `Inner::process` (`src/flash/runtime.rs:419`) runs the policy and
   reacts to the mode: `off` does nothing, `shadow` only counts (`src/flash/runtime.rs:458`),
   `live` schedules the deletes and posts the notice (`Inner::expire`,
   `src/flash/runtime.rs:469`). The source delete is scheduled **before** the notice is posted,
   so a crash between the two cannot leave the media undeleted (`src/flash/runtime.rs:14`).
   Only `live` needs `core.sqlite` (`needs_core_db`, `src/flash/runtime.rs:682`).
4. **Serenity adapter**: `SerenityFlashPorts` (`src/flash/runtime.rs:755`) implements
   `FlashPorts` (`src/flash/runtime.rs:765`) and `StaffAlerter` (`src/flash/runtime.rs:844`)
   over serenity's HTTP client and cache. A delete that returns 404 counts as done
   (`delete_verdict`, `src/flash/runtime.rs:223`).
5. **Alert**: the final-ack observer registered by `register_job_kinds`
   (`src/flash/runtime.rs:653`) turns a terminal failure, or a `Done` that followed an
   unavailable or rate-limited attempt, into one staff alert carrying a stable code and
   nothing else (`alert_after_ack`, `src/flash/runtime.rs:580`;
   `alert_text`, `src/flash/runtime.rs:127`).

**Why the `Env` / ports-trait pattern exists.** The runtime never calls Discord or the clock
directly; it goes through a trait, so a test can substitute a fake and drive every branch
offline, including failures Discord rarely produces. Two shapes of the same idea:
- A **ports trait** per side effect, injected as `Arc<dyn Trait>` into a deps struct
  (`FlashPorts` `src/flash/runtime.rs:133`, `StaffAlerter` `src/flash/runtime.rs:147`,
  `FlashDeps` `src/flash/runtime.rs:364`; the clock is `jobs::runner::Clock`,
  `src/jobs/runner.rs:55`).
- An **`Env` trait** gathering the collaborators of one command (`safeword::command::Env`,
  `src/safeword/command.rs:291`), implemented in production by `RuntimeEnv`
  (`src/safeword/discord.rs:436`) and by fakes in the tests.
```rust
// Real code, src/safeword/command.rs:291 (doc comments left out)
pub trait Env {
    fn config(&self) -> &CommandConfig;
    fn now(&self) -> i64;
    fn ops(&mut self) -> &mut Ops;
    fn confirms(&mut self) -> &mut ConfirmBook;
}
```

```mermaid
flowchart TB
  cfg["flash::config::load<br/>plan_flash reads layered settings"]
  ev["FullEvent::Message -> Feature::handle<br/>(src/flash/runtime.rs:698)"]
  pol["flash::policy::decide (pure)<br/>(src/flash/policy.rs:391)"]
  thr["FlashPorts::thread_parent<br/>(src/flash/runtime.rs:438)"]
  sh["Mode::Shadow:<br/>count only, no notice or delete job"]
  ignore["Ignore or refuse:<br/>no notice or delete job"]
  exp["Inner::expire, Mode::Live (src/flash/runtime.rs:469)<br/>schedule delete job, then post notice"]
  jobs["jobs runner claims the due job<br/>(src/jobs/runner.rs:589, queue::claim_due)"]
  ports["FlashPorts::delete_message<br/>prod: SerenityFlashPorts, test: fake"]
  obs["observe_final -> alert_after_ack<br/>(src/flash/runtime.rs:653, 580)"]
  alert["StaffAlerter::alert<br/>one stable code, no text"]
  cfg --> pol
  ev --> pol
  pol -->|"channel unknown, maybe a thread"| thr
  thr -->|"parent found"| pol
  thr -->|"not a thread or lookup unavailable"| ignore
  pol -->|"other ignore decision"| ignore
  pol -->|"Expire in shadow"| sh
  pol -->|"Expire in live"| exp
  exp --> jobs
  jobs --> ports
  ports -->|"final ack: Failed, Abandoned, or Done after an error"| obs
  obs --> alert
```

**The second example, `welcome` (W3a).** `plan_welcome` (`src/features.rs:1245`) checks the keys;
the preflight and `gate_plan` check the bot's permissions and every join role; `build_welcome`
builds `WelcomeRuntime` over a `WelcomePorts` bundle (`src/welcome/discord.rs:219`), filled
with serenity values by `serenity_ports` (`src/welcome/discord.rs:242`). `decide_join`
(`src/welcome/runtime.rs:155`) is the pure decision; `handle_join`
(`src/welcome/runtime.rs:510`) grants roles first and posts second, and neither failure blocks
the other; a shadow run does neither (`shadow_join`, `src/welcome/runtime.rs:666`). Its alerter,
`FloodControlledAlerter` (`src/welcome/discord.rs:85`), lets one alert per code through per
300 s (`ALERT_REPEAT_SECS`, `src/role_menus/reactions.rs:1077`, used by
`AlertThrottle::allow`, `src/role_menus/reactions.rs:1091`). Tests plug in fake ports and a
fake clock (`src/features/welcome_wiring_tests.rs`). Its two job kinds are `AtMostOnce` and
nothing schedules them yet: a join is handled inline.

## 6. Data stores

The runtime uses three logical SQLite databases. `storage::open` (`src/storage.rs:680`)
**refuses** any path that resolves to a reserved file, so the core database can never alias
the ticket or reaction-role file (`StorageError::ReservedPath`, `src/storage.rs:21`; the list
is built in `Settings::from_config`, `src/features.rs:339`, and extended for the outbox at
`src/main.rs:4980-4982`).

- **Ticket database** (`TICKET_DB_PATH`, no default): owned by `tickets::repository` and
  `tickets::repository_close`. Opened only when the ticket settings are valid
  (`src/main.rs:4962-4972`). Holds `tickets` (`src/tickets/repository_close.rs:126`), six more
  tables (`src/tickets/repository_close.rs:133-138`) and `ticket_schema`
  (`src/tickets/repository_close.rs:154`), all listed in the diagram.
- **`reaction_roles.sqlite`** (`REACTION_ROLE_DB_PATH`): owned by `main`
  (`init_reaction_role_db`, `src/main.rs:2818`, called by setup at `src/main.rs:4961`) and
  `role_menus::reactions`, which uses the same table (`src/role_menus/reactions.rs:27`).
- **Core database** (`CORE_DB_PATH`, default `core.sqlite`, `src/config.rs:349`): owned by
  `storage` and the features that migrate into it. Opened **only** when an enabled feature
  needs it (`src/features.rs:2897`). Tables created by the wired runtime:
  - `schema_versions`, the migration ledger (`src/storage.rs:773`).
  - `jobs`, the durable queue (`src/jobs/queue.rs:49`), created only when some job kind is
    registered at database open (flash, bump and outbox in `live`, or welcome;
    `src/features.rs:2916-2920`).
  - `safeword_state`, one snapshot per member (`src/safeword/repository.rs:24`).
  - `managed_posts`, the published embeds (`src/embeds/posts.rs:52`), created by
    `core_db_ready` when `/embed` is on (`src/embeds/discord.rs:376`).
  - `bump_state` and `log_outbox` when the respective feature is in `live`
    (`src/bump/discord.rs:880`, `src/log_outbox/wiring.rs:497`).

  Unwired modules declare migrations too, but bot startup does not run them: the `levels`,
  `moderation`, role-menu, `activity`, `voice_rooms` and `starboard` tables below. `welcome` adds no
  core table, and reaction roles do not use `core.sqlite` (`needs_core_db` is false,
  `src/role_menus/reactions.rs:1031`).

  The Wave 6 modules add more unwired tables. `role_memory` declares one `role_memory` table
  with a `role_memory_sweep` index (`src/role_memory/repository.rs:19`) under the feature
  name `role_memory` (`src/role_memory/repository.rs:13`), and `levels::retention` declares
  `xp_left` plus `xp_left_sequence` (`src/levels/retention.rs:141`) under the feature name
  `levels_retention` (`src/levels/retention.rs:136`). Neither migration is run at startup, so
  neither table exists in a live database. The `alt_signal`, `permissions` and `mod_tools`
  policies declare no table at all: they are pure.

```mermaid
flowchart LR
  subgraph TDB["Ticket database - when ticket settings are valid"]
    t1["tickets, ticket_panels, ticket_interactions"]
    t2["ticket_history, ticket_archives,<br/>ticket_audit, ticket_dm, ticket_schema"]
  end
  subgraph RDB["reaction_roles.sqlite - always opened"]
    r1["reaction_roles"]
  end
  subgraph CDB["core.sqlite - only when a feature needs it"]
    c1["schema_versions"]
    c2["jobs"]
    c3["safeword_state"]
    c4["managed_posts"]
    c5["bump_state"]
    c6["log_outbox"]
  end
  subgraph FUT["Migrations not run by the bot"]
    c7["xp_members, mod_cases, role_menus, role_menu_options"]
    c8["activity_daily, voice_sessions, voice_rooms, voice_room_deputies, starboard_rows"]
    c9["role_memory<br/>(Wave 6 repository)"]
    c10["xp_left, xp_left_sequence<br/>(Wave 6 levels retention)"]
  end
  tm["tickets::repository*"] --> t1
  tm --> t2
  rm["main.rs + role_menus::reactions"] --> r1
  sm["features.rs -> storage::open<br/>(refuses reserved paths)"] --> c1
  qm["jobs::queue"] --> c2
  swm["safeword::repository"] --> c3
  em["embeds::posts"] --> c4
  bm["bump::repository"] -->|"live"| c5
  om["log_outbox::store"] -->|"live"| c6
  um["unwired repositories"] -.->|"unwired migration"| c7
  um -.->|"unwired migration"| c8
  w6m["role_memory::repository<br/>(unwired)"] -.->|"unwired migration"| c9
  w6l["levels::retention<br/>(unwired)"] -.->|"unwired migration"| c10
  classDef unwired stroke-dasharray: 5 5,stroke:#888888,color:#555555
  class c7,c8,c9,c10,um,w6m,w6l unwired
```

## 7. Safety rules you can rely on

- **Optional features ship off.** Unset modes leave the optional plan empty
  (`src/features.rs:951`). The shared mode parser treats an unrecognised value as `Off`
  (`src/settings.rs:48`), not `Live`.
- **Fail closed.** An unreadable `GUILD_ID` closes the feature filter instead of widening it
  (`src/features.rs:97`); when tickets are enabled, an unresolvable channel is skipped by
  the ticket privacy guard (`src/tickets/privacy.rs:186`); a planned feature with no
  preflight verdict does not start (`not_ready`, `src/features.rs:1406`).
- **Stable codes, never values, in logs and alerts.** Errors are fixed `snake_case` codes
  (`StorageError::code`, `src/storage.rs:37`; `QueueError::code`, `src/jobs/queue.rs:82`;
  `alert_text`, `src/flash/runtime.rs:127`), and start-up lines carry counts and states only
  (`ReportCounts::line`, `src/features.rs:232`).
- **Home-guild scope.** The feature lane is limited by `guild_allows` (`src/features.rs:112`);
  welcome checks again (`src/welcome/discord.rs:315`); `/embed` carries the home guild into
  every call (`src/embeds/discord.rs:211`, `src/embeds/discord.rs:272`).
- **Staff-only commands.** `/age-verified` requires the configured staff role
  (`src/main.rs:3027`), the safeword write subcommands are staff-gated (`gate_staff_write`,
  `src/safeword/command.rs:422`), and the ticket closer checks staff or guild owner
  (`src/tickets/closer.rs:85`).
- **No secrets.** The bot token is the only credential in `Config`, and its `Debug` prints
  `<redacted>` in its place (`src/config.rs:112`).
- **Unwired means unwired.** A module with a `mod` declaration, a policy, a repository and a
  `#![allow(dead_code)]` marker is still not running. The Wave 6 modules
  (`alt_signal`, `permissions`, `mod_tools`, `role_memory`, `levels::retention`) each satisfy
  the pure-or-repository shape in section 1 and none of them has a caller, so none of them can
  affect a message, a command or a table today.
- **A built adapter is still unwired.** The four adapters of section 1 — `statdocks::shadow`,
  `data_requests::preview`, `role_memory::preview` and `mod_tools::scoped_summary` — compute
  answers, but an answer nobody asks for changes nothing. Their absence from the plan, from the
  command list and from the job registry is what makes them "built, not wired", and that is the
  state they are in at the inspected base
  `e290a1a434793cb3823d3afec30e6ca8a118d619`.
- **A parsed approval is not a gate.** `MIGRATION_APPROVALS` is parsed at startup and carried
  in `Settings` (`src/features.rs:334`), and the field comment says startup does not read it
  (`src/features.rs:332`). No probe runs at startup, no approval is checked and no store open
  is refused on this base.
- **The shadow report core is unwired.** `src/shadow_report.rs` counts decisions and writes
  redacted lines, but no entry point calls it (`src/shadow_report.rs:2`), and
  `SHADOW_ALL` / `SHADOW_REPORT_INTERVAL_SECS` are registered keys that nothing reads
  (`src/app_config/keys.rs:418`).

## 8. Glossary

- **Shadow mode**: a feature mode that runs the real policy on live events and only counts
  what it would have done (`src/settings.rs:40`, `src/flash/runtime.rs:458`).
- **Wiring lane**: the thin layer (`src/features.rs`, the `setup` block in `src/main.rs`) that
  connects the tested feature modules to the environment, `core.sqlite`, the job runner and the
  events.
- **Ports trait**: a trait hiding one side effect so a test can fake it
  (`src/flash/runtime.rs:133`).
- **Stable code**: a fixed `snake_case` identifier logged in place of a raw value
  (`src/jobs/queue.rs:82`).
- **Fail closed**: a missing, ambiguous or failed lookup, permission check or setting makes the
  bot refuse the action instead of guessing (for example `src/features.rs:97`).
- **Row is the truth**: the domain state lives in a SQLite row while a queued job is a
  disposable wake-up; the handler re-reads the row and does nothing if it already advanced
  (`src/log_outbox/runtime.rs:6-10`).
- **AtMostOnce**: the restart policy for an effect that must never be repeated: an interrupted
  job is failed while the runner is up (`src/jobs/runner.rs:578-587`) or `abandoned` by the restart
  reconcile, and is never run again (`src/jobs/queue.rs:159`).
