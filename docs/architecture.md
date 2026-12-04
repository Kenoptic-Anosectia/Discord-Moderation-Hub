# Architecture map of SKYNET // NETWORK_CORE

This page maps the Rust code in `src/` at commit `be17e19d975327b53b39e9038b8c508f394ccab3`,
for a reader who knows some Rust and wants to learn how the bot is put together. Most sections
give the plain-English story first, then a Mermaid diagram. References point to the code at that
base; if lines drift, search for the named function or type.

Two conventions explain most of the shape of the codebase:

- **Pure core, thin runtime.** Decision logic (what *should* happen) lives in modules with no
  Discord types, clock or I/O. The runtime (what *does* happen) reaches Discord and SQLite
  through injected traits, so the decisions can be tested offline.
- **Off by default, fail closed.** Wired optional features need valid configuration and any
  required startup checks to pass. Baseline handlers don't need a mode; ticket commands have
  their own configuration gate and new ticket opening has a separate hard gate.

## 1. Module map

`src/main.rs:1-40` declares 40 top-level modules. A `mod` declaration, tests, a documented
setting, or `#![allow(dead_code)]` does not tell you whether a feature runs. Follow production
calls from startup, command registration and gateway dispatch. The map groups related modules;
solid arrows show runtime connections (some conditional), and labelled dashed arrows mark
missing runtime connections, not planned rollout work.

| Module | Kind | Wired into `main.rs`? |
| --- | --- | --- |
| `main`, `features`, `config`, `settings`, `app_config` | entry, registry, config parsing and startup I/O | yes (`src/main.rs:4339-4344`) |
| `tickets` | policy + SQLite + runtime | yes, for existing tickets and archives; opening stays gated |
| `safeword`, `flash` | pure policy + runtime (+ SQLite for safeword) | yes, when its mode is on |
| `welcome` | pure render + runtime + serenity adapter | yes, when its mode is on (W3a) |
| `embeds` | pure template + SQLite + serenity adapter | yes, `/embed` (W3b) |
| `preflight`, `preflight_wiring` | pure report + Discord facts | yes (startup preflight) |
| `role_menus::reactions` | SQLite + Discord | yes, when `REACTION_ROLES_MODE` is live |
| `roles`, `jobs`, `storage` | role service, queue + runner, opener | yes (via `features`) |
| `log_outbox`, `bump` | policy, SQLite, runtime, Serenity adapters | yes, conditional (`src/features.rs:1449-1471`, `src/features.rs:1516-1523`) |
| `stats`, `activity`, `levels`, `moderation`, `starboard`, `voice_rooms`, `role_admin`, `role_menus` menus | mixed | no startup, command or event wiring for these features; `stats` has chart, query and command code |
| `challenge_token`, `stats_history`, `ticket_retention` | policy only | no; declared at `src/main.rs:5`, `src/main.rs:32` and `src/main.rs:36`, respectively |
| `data_requests`, `join_gate`, `lockdown`, `log_routing`, `raid`, `role_memory`, `statdocks`, `suggestions`, `verification` | policy only | no production entry point |

The three standalone policies are not alternate implementations selected by a runtime flag:

- [`challenge_token`](../src/challenge_token/policy.rs#L472) signs and checks one-time challenges;
  neither the verification policy nor a Discord handler calls this module.
- [`stats_history`](../src/stats_history/policy.rs#L435) computes membership history and usage
  aggregates; neither the gateway nor the `stats` query and command code calls it.
- [`ticket_retention`](../src/ticket_retention/policy.rs#L577) computes retention verdicts; it
  does not drive `/ticket-archives retention`. That action uses the older dry-run planner in
  [`tickets::retention`](../src/tickets/archive_manage.rs#L293) and deletes nothing.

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
  main -.->|"unwired: no startup, command or event entry"| rest
  classDef unwired stroke-dasharray: 5 5,stroke:#888888,color:#555555
  class challenge,history,retention,rest unwired
```

## 2. Startup flow

Startup loads settings, plans optional features without Discord calls, then builds the live
runtime. With all optional features off, the baseline still starts but no optional feature does.

1. `main` (`src/main.rs:4337`) calls `app_config::startup::load` (`src/app_config/startup.rs:115`).
   It loads only `./.env`, then reads `config.toml` or the file selected by `CONFIG_PATH`.
   Missing TOML permits environment fallback; an unreadable or invalid file refuses startup
   before Discord setup. `Layered::get` (`src/app_config/loader.rs:309`) prefers a present file
   value, including an empty string. `Config::from_lookup` (`src/config.rs:171`) reads the bot
   token separately from the environment; `Config`'s `Debug` redacts it (`src/config.rs:112`).
   See the [public settings example](../config.example.toml) and
   [startup configuration notes](verification/CONFIG-WIRING.md).
2. `features::plan_features` (`src/features.rs:832`) builds a `FeaturePlan` at startup using
   that same layered lookup. It covers flash, safeword, reaction roles, welcome, embeds, bump
   and the audit-log outbox. With every `*_MODE` unset the optional plan is empty.
3. `framework_commands` (`src/main.rs:2728`) adds `/safeword`, `/embed` and `/bump` when planned.
   `configured_commands` (`src/main.rs:4301`) supplies `/age-verified`, `/reactionrole`, and the
   four ticket commands only when the ticket settings are valid. A planned optional command
   can still refuse if its feature does not start.
4. Poise's `setup` registers the list globally and opens the reaction-role database. With valid
   ticket settings it also opens the ticket database and reconciles interrupted tickets
   (`src/main.rs:4380-4393`).
5. `features::start_gated` (`src/features.rs:1436`) runs Discord preflight
   (`src/preflight_wiring.rs:211`). `gate_plan` (`src/features.rs:1192`) checks readiness for
   flash, safeword, welcome and bump. The outbox builder makes its own checks. Only features
   that pass their checks are handed to the registry.
6. `Features::start` (`src/features.rs:1675`) opens `core.sqlite` only when a retained feature
   needs it. It registers job kinds, opens the database, prepares feature tables and starts the
   runner only if registered kinds remain. Failures drop the affected features. With all
   optional features off, this creates no core database, job table or runner task.
7. `app_wiring` (`src/main.rs:2706`) uses `features::wire` (`src/features.rs:1551`) and the
   registry's active set to install handles and decide who owns reaction events and which flash
   channels the logger skips. After `client.start()` returns, `features.stop()` stops any runner
   (`src/main.rs:4500-4504`).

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

One gateway event travels through two lanes in `route_event` (`src/main.rs:2840`): the
**feature lane** first, then the **logger lane**. A feature is never skipped because the
logger's privacy guard said no, and a refused feature-lane event still reaches the logger lane.

1. `Features::dispatch` (`src/features.rs:1781`) returns at once when no feature is active.
   Otherwise it applies the **home-guild filter**: `guild_filter` turns `GUILD_ID` into
   `GuildFilter::Only`, `Any` or `Closed` (`src/features.rs:96`). With one guild configured,
   `guild_allows` passes events that provably belong to it and events that are not guild-bound
   at all (`src/features.rs:111`). An unreadable `GUILD_ID` closes the filter instead of
   widening it to every guild.
2. Each surviving feature's `handle` is awaited in registration order. Dispatch never touches
   the message cache. A feature may check the guild again (welcome: `welcome/discord.rs:315`).
3. The logger lane runs the ticket privacy guard, `tickets::privacy::guarded`
   (`src/tickets/privacy.rs:295`), which calls `decide` (`:186`). It acts **only when
   `TICKETS_ENABLED=true`** (`src/config.rs:203`, passed in at `src/main.rs:2792`); otherwise `decide`
   allows everything (`:193`). When on, missing settings or repository cause channel-bearing
   events to be skipped. In ticket scope, a known ticket channel, a ticket category or a lookup
   that cannot be resolved also means *skip*. An `InteractionCreate` bypasses the privacy skip
   (`:309`), because ticket buttons are handled inside the sink.
4. Inside that guard, the log-exclusion gate (`features::message_gate`, `src/features.rs:439`)
   drops the four message events from excluded channels and categories and from the flash
   channels. An exclusion list that could not be read blocks every guild message.
5. `log_event` (`src/main.rs:2872`) calls `with_audit_scope`, which runs the body behind
   `guarded_log` (`src/main.rs:1727`) so DMs cannot reach the guild logger. The active outbox
   is available to audit sends inside that scope (`src/main.rs:2884-2912`); it does not bypass
   the privacy gates. The legacy reaction-role arms stand down when the new feature owns the
   events (`src/main.rs:2771`).
6. With ticket settings and storage, the logger body routes panel buttons to
   `tickets::runtime::component` (`src/main.rs:2926-2937`). The handler passes the hard gate
   (`OPENING_APPROVED = false`, `src/tickets/runtime.rs:28`) to the controller. This does not
   disable the separate `/ticket-close`, `/ticket-recover` or `/ticket-archives` handlers
   (`src/main.rs:4265-4299`).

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
  scope["with_audit_scope and guarded_log<br/>exclude DM logging paths"]
  body["log_event_body<br/>event-specific handling"]
  send["Audit sends<br/>outbox fallback when active and eligible"]
  button["Ticket component handler<br/>opening refused by the hard gate"]
  drop["Skip the event in the logger"]
  ev --> route
  route -->|"1. feature lane"| disp
  disp -->|"active features"| filt
  disp -->|"none active"| nofeat
  filt -->|"allowed"| feats
  filt -->|"refused"| nofeat
  route -->|"2. logger lane"| priv
  priv -->|"Allow, or interaction on Skip"| gate
  priv -->|"Skip, not an interaction"| drop
  gate -->|"Allow"| scope
  gate -->|"Skip"| drop
  scope -->|"allowed, including components"| body
  scope -->|"logging path without guild ID"| drop
  body -->|"eligible log write"| send
  body -->|"component with ticket settings and storage"| button
```

## 4. Job queue and runner

Durable timers live in the `jobs` table of `core.sqlite`. The queue (`src/jobs/queue.rs`) is
synchronous and Discord-free: every function takes the connection and the current time from the
caller, so no clock is read inside it and every result is reproducible.

- **States** (`JobState`, `src/jobs/queue.rs:118`): `pending`, `running`, `done`, `failed`,
  `abandoned`, enforced by a `CHECK` (`:55`). The last three are terminal (`:149`).
  `dedupe_key` is `UNIQUE` and `schedule` is `INSERT ... ON CONFLICT DO NOTHING` (`:405`).
- **Claiming** is a compare-and-swap: one `UPDATE ... WHERE state = 'pending' AND due_at <= now`
  moves the row to `running` and bumps `attempts` (`try_claim`, `:425`). Exactly one claimer
  wins. A row with a malformed kind or payload is failed on its own (`claim_due`, `:438`).
- **Retries**: `fail` (`:522`) puts the row back to `pending` at `now + backoff` while claims
  used are below `max_attempts`, and makes it `failed` when not. Backoff is
  `min(cap, base * 2^(attempts-1))` (`:212`); the default is base 30 s, cap 600 s, 5 attempts
  (`:196`).
- **Per-kind retry policy**: `Registry::register_with_retry` (`src/jobs/runner.rs:227`) gives a
  kind its own policy, also used on restart. Flash uses 3 attempts (`flash/runtime.rs:48`).
- **Terminal errors**: a handler fails with a `&'static str` code (`HandlerError`,
  `runner.rs:132`), so no runtime text can ride along. `HandlerError::terminal` skips the
  retries (`TERMINAL`, one attempt, `:496`). A code that is not a plain token is stored as
  `invalid_error_code` (`queue.rs:40`); a kind with no handler fails with `no_handler` (`runner.rs:724`).
- **Interruptions**: a handler that times out or panics is a *terminal* failure for an
  `AtMostOnce` kind (`failed`, not `abandoned`, while the runner is up), `outcome_unknown` for
  a kind that opted into `track_uncertainty`, and a retryable failure otherwise
  (`runner.rs:563`). While the runner is up, only such an uncertain job out of attempts
  becomes `abandoned` (`queue.rs:580`). Flash is one (`flash/runtime.rs:656-660`).
- **Final-ack observer**: `Registry::observe_final` (`runner.rs:246`) installs a best-effort
  callback fired **after** the final acknowledgement is committed, with `FinalOutcome::Done`,
  `Failed` or `Abandoned` (`:178`, `flush_acks` `:663`). It is for reporting only and is not
  replayed after a restart.
- **Restart reconciliation**: `Runner::start` (`runner.rs:459`) resolves rows a dead process
  left in `running`, once, before anything is claimed (the per-kind variant of
  `reconcile_after_restart`, `queue.rs:663`). A `RunAgain` kind goes back to `pending` (code
  `job_outcome_unknown` if it tracks uncertainty, else `restart_rerun`). With attempts used up
  it becomes `failed`, or `abandoned` if it tracks uncertainty (`queue.rs:716-722`; flash's
  delete jobs track uncertainty). An `AtMostOnce` kind, or a kind that is not registered,
  becomes `abandoned`. Abandoned rows are counted in the start-up line.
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
   the key only (`:174`). `plan_flash` (`src/features.rs:680`) puts the result in the plan.
2. **Pure policy**: `flash::policy::decide` (`src/flash/policy.rs:391`) takes plain
   `MessageFacts` and returns `Decision::Expire(ExpirePlan)` or `Decision::Ignore(IgnoreReason)`.
   It reads no clock and holds no serenity type. The notice is built from the role id, author
   id and channel id only, so the flashed content can never be quoted (`render_notice`, `:436`).
3. **Runtime over traits**: `Inner::process` (`src/flash/runtime.rs:419`) runs the policy and
   reacts to the mode: `off` does nothing, `shadow` only counts (`:458`), `live` schedules the
   deletes and posts the notice (`Inner::expire`, `:469`). The source delete is scheduled
   **before** the notice is posted, so a crash between the two cannot leave the media undeleted
   (`:14`). Only `live` needs `core.sqlite` (`needs_core_db`, `:682`).
4. **Serenity adapter**: `SerenityFlashPorts` (`:755`) implements `FlashPorts` (`:765`) and
   `StaffAlerter` (`:844`) over serenity's HTTP client and cache. A delete that returns 404
   counts as done (`delete_verdict`, `:223`).
5. **Alert**: the final-ack observer registered by `register_job_kinds` (`:653`) turns a
   terminal failure, or a `Done` that followed an unavailable or rate-limited attempt, into
   one staff alert carrying a stable code and nothing else (`alert_after_ack`, `:580`;
   `alert_text`, `:127`).

**Why the `Env` / ports-trait pattern exists.** The runtime never calls Discord or the clock
directly; it goes through a trait, so a test can substitute a fake and drive every branch
offline, including failures Discord rarely produces. Two shapes of the same idea:
- A **ports trait** per side effect, injected as `Arc<dyn Trait>` into a deps struct
  (`FlashPorts` `:133`, `StaffAlerter` `:147`, `FlashDeps` `:364`; the clock is
  `jobs::runner::Clock`, `src/jobs/runner.rs:55`).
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
  ev["FullEvent::Message -> Feature::handle<br/>(flash/runtime.rs:698)"]
  pol["flash::policy::decide (pure)<br/>(flash/policy.rs:391)"]
  thr["FlashPorts::thread_parent<br/>(flash/runtime.rs:438)"]
  sh["Mode::Shadow:<br/>count only, no notice or delete job"]
  ignore["Ignore or refuse:<br/>no notice or delete job"]
  exp["Inner::expire, Mode::Live (flash/runtime.rs:469)<br/>schedule delete job, then post notice"]
  jobs["jobs runner claims the due job<br/>(runner.rs:589, queue::claim_due)"]
  ports["FlashPorts::delete_message<br/>prod: SerenityFlashPorts, test: fake"]
  obs["observe_final -> alert_after_ack<br/>(flash/runtime.rs:653, 580)"]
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

**The second example, `welcome` (W3a).** `plan_welcome` (`src/features.rs:1017`) checks the keys;
the preflight and `gate_plan` check the bot's permissions and every join role; `build_welcome`
builds `WelcomeRuntime` over a `WelcomePorts` bundle (`src/welcome/discord.rs:219`), filled
with serenity values by `serenity_ports` (`:242`). `decide_join` (`src/welcome/runtime.rs:155`)
is the pure decision; `handle_join` (`:510`) grants roles first and posts second, and neither
failure blocks the other; a shadow run does neither (`shadow_join`, `:666`). Its alerter,
`FloodControlledAlerter` (`:85`), lets one alert per code through per 300 s
(`ALERT_REPEAT_SECS`, `src/role_menus/reactions.rs:1077`). Tests plug in fake ports and a fake
clock (`src/features/welcome_wiring_tests.rs`). Its two job kinds are `AtMostOnce` and nothing
schedules them yet: a join is handled inline.

## 6. Data stores

The runtime uses three logical SQLite databases. `storage::open` (`src/storage.rs:144`)
**refuses** any path that resolves to a reserved file, so the core database can never alias
the ticket or reaction-role file (`StorageError::ReservedPath`, `src/storage.rs:21`; the list
is built in `Settings::from_config`, `src/features.rs:261`, and extended for the outbox at
`src/main.rs:4396-4399`).

- **Ticket database** (`TICKET_DB_PATH`, no default): owned by `tickets::repository` and
  `tickets::repository_close`. Opened only when the ticket settings are valid
  (`src/main.rs:4383-4386`). Holds `tickets` (`src/tickets/repository_close.rs:108`), six more
  tables (`:115-120`) and `ticket_schema` (`:136`), all listed in the diagram.
- **`reaction_roles.sqlite`** (`REACTION_ROLE_DB_PATH`): owned by `main`
  (`init_reaction_role_db`, `src/main.rs:2273`, called by setup at `src/main.rs:4382`) and
  `role_menus::reactions`, which uses the same table (`src/role_menus/reactions.rs:27`).
- **Core database** (`CORE_DB_PATH`, default `core.sqlite`, `src/config.rs:349`): owned by
  `storage` and the features that migrate into it. Opened **only** when an enabled feature
  needs it (`src/features.rs:1675`). Tables created by the wired runtime:
  - `schema_versions`, the migration ledger (`src/storage.rs:237`).
  - `jobs`, the durable queue (`src/jobs/queue.rs:49`), created only when some job kind is
    registered at database open (flash, bump and outbox in `live`, or welcome;
    `src/features.rs:1583-1595`).
  - `safeword_state`, one snapshot per member (`src/safeword/repository.rs:24`).
  - `managed_posts`, the published embeds (`src/embeds/posts.rs:52`), created by
    `core_db_ready` when `/embed` is on (`src/embeds/discord.rs:376`).
  - `bump_state` and `log_outbox` when the respective feature is in `live`
    (`src/bump/discord.rs:418-426`, `src/log_outbox/wiring.rs:591-610`).

  Unwired modules declare migrations too, but bot startup does not run them: the `levels`,
  `moderation`, role-menu, `activity`, `voice_rooms` and `starboard` tables below. `welcome` adds no
  core table, and reaction roles do not use `core.sqlite` (`needs_core_db` is false,
  `src/role_menus/reactions.rs:1031`).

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
  classDef unwired stroke-dasharray: 5 5,stroke:#888888,color:#555555
  class c7,c8,um unwired
```

## 7. Safety rules you can rely on

- **Optional features ship off.** Unset modes leave the optional plan empty
  (`src/features.rs:832`). The shared mode parser treats an unrecognised value as `Off`
  (`src/settings.rs:48`), not `Live`.
- **Fail closed.** An unreadable `GUILD_ID` closes the feature filter instead of widening it
  (`src/features.rs:96`); when tickets are enabled, an unresolvable channel is skipped by
  the ticket privacy guard (`src/tickets/privacy.rs:186`); a planned feature with no
  preflight verdict does not start (`not_ready`, `src/features.rs:1169`).
- **Stable codes, never values, in logs and alerts.** Errors are fixed `snake_case` codes
  (`StorageError::code`, `src/storage.rs:34`; `QueueError::code`, `src/jobs/queue.rs:82`;
  `alert_text`, `src/flash/runtime.rs:127`), and start-up lines carry counts and states only
  (`ReportCounts::line`, `src/features.rs:231`).
- **Home-guild scope.** The feature lane is limited by `guild_allows` (`src/features.rs:111`);
  welcome checks again (`welcome/discord.rs:315`); `/embed` carries the home guild into every call
  (`embeds/discord.rs:211`, `:272`).
- **Staff-only commands.** `/age-verified` requires the configured staff role
  (`src/main.rs:2482`), the safeword write subcommands are staff-gated (`gate_staff_write`,
  `src/safeword/command.rs:422`), and the ticket closer checks staff or guild owner
  (`src/tickets/closer.rs:85`).
- **No secrets.** The bot token is the only credential in `Config`, and its `Debug` prints
  `<redacted>` in its place (`src/config.rs:112`).

## 8. Glossary

- **Shadow mode**: a feature mode that runs the real policy on live events and only counts
  what it would have done (`src/settings.rs:40`, `src/flash/runtime.rs:458`).
- **Wiring lane**: the thin layer (`features.rs`, the `setup` block in `main.rs`) that connects
  the tested feature modules to the environment, `core.sqlite`, the job runner and the events.
- **Ports trait**: a trait hiding one side effect so a test can fake it (`flash/runtime.rs:133`).
- **Stable code**: a fixed `snake_case` identifier logged in place of a raw value (`queue.rs:82`).
- **Fail closed**: a missing, ambiguous or failed lookup, permission check or setting makes the
  bot refuse the action instead of guessing (for example `src/features.rs:96`).
- **Row is the truth**: the domain state lives in a SQLite row while a queued job is a
  disposable wake-up; the handler re-reads the row and does nothing if it already advanced
  (`src/log_outbox/runtime.rs:6-10`).
- **AtMostOnce**: the restart policy for an effect that must never be repeated: an interrupted
  job is failed while the runner is up (`runner.rs:563`) or `abandoned` by the restart
  reconcile, and is never run again (`src/jobs/queue.rs:159`).
