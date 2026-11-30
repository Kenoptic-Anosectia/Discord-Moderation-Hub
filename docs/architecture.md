# Architecture map of SKYNET // NETWORK_CORE

This page maps the Rust code in `src/` at commit `2eb82f3`, for a reader who knows some Rust and
wants to learn how the bot is put together. Each section gives the plain-English story first,
then a Mermaid diagram. A reference like `src/features.rs:801` points at the proving code; lines
drift, so search for the name if one is off.

Two conventions explain most of the shape of the codebase:

- **Pure core, thin runtime.** The decision logic of a feature (what *should* happen) lives in
  a module with no Discord types, no clock and no I/O. The runtime (what *does* happen) is a
  thin layer that reaches Discord and SQLite through injected traits, so the decisions can be
  tested offline.
- **Off by default, fail closed.** A feature only runs when its `*_MODE` key says so, and
  whenever a lookup, permission check or setting is missing or ambiguous, the bot refuses the
  action rather than guessing.

## 1. Module map

`src/main.rs:1-26` declares 26 top-level modules. They fall into three kinds:

- **Pure logic** (no I/O, no clock): `settings`, `privacy_scope`, `deletion_attribution`,
  `archive_safety`, `preflight`, `text_helpers` (names one serenity data type, nothing more),
  `stats::chart`, and the `policy` / `config` / `render` files of the feature folders.
- **SQLite**: `storage` (opener, migrations), `jobs::queue`, the `repository` and `store` files.
- **Discord adapters and runtimes**: `main` (the Poise/Serenity glue), `features` (the registry),
  `preflight_wiring`, the `runtime` / `command` / `discord` files, `jobs::runner`.

**`#![allow(dead_code)]` is no longer the "not wired" marker.** `jobs`, `flash`, `roles`,
`safeword`, `settings` and `welcome` are live and still carry it. The reliable test is whether
anything outside the folder calls into it, plus the "Unwired building block" note in its header.

| Module | Kind | Wired into `main.rs`? |
| --- | --- | --- |
| `main`, `features` (tests in `src/features/*.rs`), `config`, `settings` | entry, registry | yes |
| `tickets` | policy + SQLite + runtime | yes (opening stays gated) |
| `safeword` | pure state + SQLite + Discord runtime | yes, when its mode is on |
| `flash` | pure policy + runtime | yes, when its mode is on |
| `welcome` | pure render + runtime + serenity adapter | yes, when its mode is on (W3a) |
| `embeds` | pure template + SQLite + serenity adapter | yes, `/embed` (W3b) |
| `preflight`, `preflight_wiring` | pure report + Discord facts | yes (startup preflight) |
| `role_menus::reactions` | SQLite + Discord | yes, when `REACTION_ROLES_MODE` is live |
| `roles`, `jobs`, `storage` | role service, queue + runner, opener | yes (via `features`) |
| `privacy_scope`, `text_helpers`, `deletion_attribution`, `archive_safety` | pure | yes |
| `log_outbox` | policy, SQLite store, runtime, serenity sender | **no** |
| `levels` | policy, SQLite, runtime, command functions, adapters | **no** |
| `moderation` | case policy, SQLite, command functions, adapter | **no** |
| `stats` | chart text helpers only; no query layer on this base | **no** |
| `activity`, `bump`, `voice_rooms`, `role_admin`, `role_menus` menus | policy + runtime | **no** |

```mermaid
flowchart TB
  subgraph WIRED["Wired into main.rs / features.rs"]
    main["main.rs<br/>Poise commands, event handler"]
    cfg["config.rs + settings.rs<br/>env parsing, Mode, id lists"]
    feat["features.rs<br/>plan / gate / build / wire / dispatch"]
    pre["preflight (pure)<br/>preflight_wiring (Discord facts)"]
    pure["Pure helpers<br/>privacy_scope, text_helpers,<br/>deletion_attribution, archive_safety"]
    tick["tickets/<br/>policy, privacy, runtime, SQLite"]
    feats["flash, safeword, welcome, embeds,<br/>role_menus::reactions"]
    roles["roles/<br/>eligibility, grant, runtime"]
    jobs["jobs/<br/>queue (SQLite), runner (async)"]
    store["storage.rs<br/>opener + migrations"]
  end
  subgraph UNWIRED["Built and tested, no caller yet"]
    lo["log_outbox<br/>policy, store, runtime, sender"]
    lv["levels<br/>policy, repository, runtime, commands"]
    mo["moderation<br/>policy, repository, commands, adapter"]
    rest["stats (chart helpers), activity, bump,<br/>voice_rooms, role_admin, role_menus menus"]
  end
  main -->|"Config::from_env"| cfg
  main -->|"plan_features, start_gated, wire"| feat
  main -->|"ticket repository, reconcile"| tick
  main -->|"attribution, text helpers"| pure
  main -->|"SerenityFacts"| pre
  feat -->|"plan, build, dispatch"| feats
  feat -->|"startup_preflight, gate_plan"| pre
  feat -->|"open, migrate, start runner"| jobs
  feats -->|"grant roles"| roles
  feats -->|"schedule and run jobs"| jobs
  jobs -->|"jobs table"| store
  lo -->|"job kind + restart policy"| jobs
  lv -->|"reward roles"| roles
  mo -->|"mod_cases table"| store
  lo -.->|"log_outbox table"| store
  main -.->|"mod declaration only"| UNWIRED
  classDef unwired stroke-dasharray: 5 5,stroke:#888888,color:#555555
  class lo,lv,mo,rest unwired
```

## 2. Startup flow

Startup is a **pure planning** phase followed by a **live** phase, so that when every optional
feature is off (the shipped default) nothing extra starts.

1. `main` (`src/main.rs:4099`) loads `.env` if there is one and parses `Config::from_env()`
   (`src/config.rs:156`). `Config`'s `Debug` replaces the bot token with `<redacted>`
   (`src/config.rs:102`).
2. `features::plan_features` (`src/features.rs:801`) reads the environment **once** and builds
   a `FeaturePlan` for flash, safeword, reaction roles, welcome and embeds. It is pure. With
   every `*_MODE` unset the plan is empty. A feature that is requested but cannot run stays off
   with one line naming the key and a stable code (`stays_off`, `src/features.rs:645`). The
   keys are staged, commented out, in `.env.example` (none for the unwired modules).
3. `framework_commands` (`src/main.rs:2567`) builds the slash-command list: the baseline
   (`/age-verified`, `/reactionrole`, plus the ticket commands when tickets are enabled), then
   `/safeword` and `/embed` only when the plan has them.
4. Poise's `setup` callback (`src/main.rs:4137`) registers that list globally (`:4148`), opens
   `reaction_roles.sqlite` (always, as before), opens the ticket database when tickets are
   configured and reconciles interrupted tickets (`:4152-4157`).
5. `features::start_gated` (`src/features.rs:1291`) runs the **startup preflight**
   (`startup_preflight`, `src/preflight_wiring.rs:199`): for each planned flash, safeword or
   welcome it checks the bot's real permissions and role positions. `gate_plan`
   (`src/features.rs:1055`) removes every feature that is not `ready` and prints stable reason
   codes. With nothing planned, nothing is asked and nothing is printed. Only the surviving
   plan is built: `build_features` (`:1220`: flash, safeword, reaction roles, embeds), then
   `build_welcome` (`:1122`).
6. `Features::start` (`src/features.rs:1493`) keeps the enabled features and opens
   `core.sqlite` **only** when one of them `needs_core_db` (`plan`, `:197`). It collects the
   job kinds (`register_jobs`), opens the file, calls `core_db_ready`, and starts the job
   runner **only** when a job kind was registered (`:1532`). A feature that fails a step is
   dropped with a stable code. **All-off parity** lives here: no database file, no runner
   task, no job table.
7. `app_wiring` (`src/main.rs:2547`) calls `features::wire` (`src/features.rs:1370`), which
   turns "planned" into "really started": does the new reaction-role path own the reaction
   events (the legacy arms stand down), are `/safeword` and `/embed` live, which channels must
   the logger skip. `build_data` builds `Data`; after `client.start()` returns,
   `features.stop()` (`src/features.rs:1613`) stops the runner (`src/main.rs:4264`).

```mermaid
flowchart TB
  main["main (main.rs:4099)<br/>load_env + Config::from_env"]
  plan["plan_features (features.rs:801)<br/>pure: reads the env once"]
  cmds["framework_commands (main.rs:2567)<br/>baseline + /safeword + /embed if planned"]
  setup["Poise setup (main.rs:4137)<br/>register_globally, open rr and ticket dbs"]
  gated["start_gated (features.rs:1291)<br/>startup_preflight, gate_plan, build"]
  idle["Empty plan: nothing asked,<br/>nothing built, no line printed"]
  start["Features::start (features.rs:1493)"]
  need["any kept feature needs_core_db?<br/>(plan, features.rs:197)"]
  alloff["All-off parity:<br/>no core.sqlite, no runner, no job table"]
  open["register_jobs, open core.sqlite,<br/>core_db_ready (features.rs:1493-1535)"]
  reg["any job kind registered?<br/>(features.rs:1532)"]
  nojobs["database open, no runner<br/>(for example safeword or embeds only)"]
  runner["TokioJobStarter::start (features.rs:1639)<br/>Runner::start reconciles, then runs"]
  wiring["app_wiring (main.rs:2547)<br/>features::wire (features.rs:1370)"]
  stop["features.stop (features.rs:1613)"]
  main --> plan --> cmds --> setup --> gated
  gated -->|"plan empty"| idle
  gated -->|"features survive"| start
  idle --> start
  start --> need
  need -->|"no"| alloff
  need -->|"yes"| open --> reg
  reg -->|"no"| nojobs
  reg -->|"yes"| runner
  alloff --> wiring
  nojobs --> wiring
  runner --> wiring
  wiring --> stop
```

## 3. Event flow

One gateway event travels through two lanes in `route_event` (`src/main.rs:2675`): the
**feature lane** first, then the **logger lane**. A feature is never skipped because the
logger's privacy guard said no, and a refused feature-lane event still reaches the logger lane.

1. `Features::dispatch` (`src/features.rs:1588`) returns at once when no feature is active.
   Otherwise it applies the **home-guild filter**: `guild_filter` turns `GUILD_ID` into
   `GuildFilter::Only`, `Any` or `Closed` (`:94`) and `guild_allows` (`:109`) decides per event.
   With one guild configured only an event that provably belongs to it passes; a `GUILD_ID`
   that was set but unreadable closes the filter instead of widening it to every guild.
2. Each surviving feature's `handle` is awaited in registration order. Dispatch never touches
   the message cache. A feature may check the guild again (welcome: `welcome/discord.rs:315`).
3. The logger lane runs the ticket privacy guard, `tickets::privacy::guarded`
   (`src/tickets/privacy.rs:295`), which calls `decide` (`:186`). It is fail-closed: a channel
   ever linked to a ticket, a ticket category, or a lookup that could not be resolved means
   *skip*.
4. Inside that guard, the log-exclusion gate (`features::message_gate`, `src/features.rs:437`)
   drops the four message events from excluded channels and categories and from the flash
   channels. An exclusion list that could not be read blocks every guild message.
5. Only when both gates allow does the sink run: `log_event` (`src/main.rs:2707`) calls
   `guarded_log` (`:1661`), which uses `guild_scope` (`:1633`) so a DM or group DM can never
   reach the staff log channel. Then `log_event_body` (`:2723`) builds the embed and writes it.
   The legacy reaction-role arms inside it stand down when the new feature owns the events
   (`legacy_reaction_roles_active`, `:2606`, used at `:2755`).

```mermaid
flowchart TB
  ev["Serenity FullEvent<br/>event_handler (main.rs:2633)"]
  route["route_event (main.rs:2675)"]
  disp["Features::dispatch (features.rs:1588)"]
  filt["guild_allows (features.rs:109)<br/>home-guild filter"]
  feats["each active feature's handle,<br/>in registration order"]
  nofeat["No feature sees the event"]
  priv["tickets::privacy::guarded<br/>(tickets/privacy.rs:295)"]
  gate["features::message_gate (features.rs:437)<br/>excluded channels, categories, flash"]
  scope["log_event, guarded_log (main.rs:1661)<br/>guild_scope: a DM never reaches the log"]
  body["log_event_body (main.rs:2723)<br/>cache, embeds, log write"]
  drop["Skip the event in the logger"]
  ev --> route
  route -->|"1. feature lane"| disp
  disp --> filt
  filt -->|"allowed"| feats
  filt -->|"refused"| nofeat
  route -->|"2. logger lane"| priv
  priv -->|"Allow"| gate
  priv -->|"Skip"| drop
  gate -->|"Allow"| scope
  gate -->|"Skip"| drop
  scope -->|"guild event"| body
  scope -->|"no guild id"| drop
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
  kind its own policy, also used when it is reconciled after a restart. Flash uses 3 attempts
  (`src/flash/runtime.rs:48`).
- **Terminal errors**: a handler fails with a `&'static str` code (`HandlerError`,
  `runner.rs:132`), so no runtime text can ride along. `HandlerError::terminal` skips the
  retries (`TERMINAL`, one attempt, `:496`). A code that is not a plain token is stored as
  `invalid_error_code` (`queue.rs:40`). A kind with no handler fails terminally with
  `no_handler` (`runner.rs:717`).
- **Interruptions**: a handler that times out or panics is a *terminal* failure for an
  `AtMostOnce` kind, `outcome_unknown` for a kind that opted into `track_uncertainty`, and a
  retryable failure otherwise (`runner.rs:564`). While the runner is up, only an uncertain job
  that runs out of attempts becomes `abandoned` (`queue.rs:580`).
- **Final-ack observer**: `Registry::observe_final` (`runner.rs:246`) installs a best-effort
  callback fired **after** the final acknowledgement is committed, with `FinalOutcome::Done`,
  `Failed` or `Abandoned` (`:178`, `flush_acks` `:663`). It is for reporting, not for deciding
  to retry, and it is not replayed after a restart.
- **Restart reconciliation**: `Runner::start` (`runner.rs:459`) resolves rows a dead process
  left in `running`, once, before anything is claimed (the per-kind-retry variant of
  `reconcile_after_restart`, `queue.rs:663`). A `RunAgain` kind goes back to `pending`; one
  whose attempts are used up becomes `failed`; an `AtMostOnce` kind, or a kind that is not
  registered, becomes `abandoned` and is counted in the start-up line.
- **The rule**: the SQLite row is the truth and a queued job is a **disposable wake-up**. The
  handler re-reads the state it depends on and does nothing if it already advanced
  (`src/log_outbox/runtime.rs:18`, `src/bump/runtime.rs:11`; both modules are unwired).

```mermaid
stateDiagram-v2
  [*] --> pending: schedule (dedupe_key is UNIQUE)
  pending --> running: claim_due CAS, attempts + 1
  pending --> failed: malformed kind or payload at claim
  running --> done: handler Ok, complete()
  running --> pending: retryable error, attempts < max_attempts
  running --> failed: terminal error, no_handler, or attempts used up
  running --> abandoned: track_uncertainty, outcome unknown, attempts used up
  running --> pending: reconcile_after_restart, RunAgain kind
  running --> failed: reconcile_after_restart, RunAgain, attempts used up
  running --> abandoned: reconcile_after_restart, AtMostOnce or unregistered kind
  done --> [*]: observe_final(Done)
  failed --> [*]: observe_final(Failed)
  abandoned --> [*]: observe_final(Abandoned), or counted at start-up
```

## 5. A feature end to end: `flash`

The flash feature expires media posts in the configured flash channels after a delay. Every
layer is visible in it. (`welcome` has the same shape; see the end of this section.)

1. **Config**: `flash::config::load` (`src/flash/config.rs:103`) parses the `FLASH_*` keys
   through the shared helpers in `settings`. A refused value switches the feature off and names
   the key only (`:174`). `plan_flash` (`src/features.rs:649`) puts the result in the plan.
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
   terminal failure into one staff alert carrying a stable code and nothing else
   (`alert_text`, `:127`).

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
// Real code, src/safeword/command.rs:291
pub trait Env {
    /// The configuration.
    fn config(&self) -> &CommandConfig;
    /// The unix second the call happens in.
    fn now(&self) -> i64;
    /// The SW3 collaborators for the home guild.
    fn ops(&mut self) -> &mut Ops;
    /// The pending `clear` confirmations.
    fn confirms(&mut self) -> &mut ConfirmBook;
}
```

```mermaid
flowchart TB
  cfg["flash::config::load (flash/config.rs:103)<br/>plan_flash (features.rs:649)"]
  ev["FullEvent::Message -> Feature::handle<br/>(flash/runtime.rs:698)"]
  pol["flash::policy::decide (pure)<br/>(flash/policy.rs:391)"]
  thr["FlashPorts::thread_parent<br/>(flash/runtime.rs:438)"]
  sh["Mode::Shadow:<br/>count only, no Discord call, no job"]
  exp["Inner::expire, Mode::Live (flash/runtime.rs:469)<br/>schedule delete job, then post notice"]
  jobs["jobs runner claims the due job<br/>(jobs/runner.rs:717)"]
  ports["FlashPorts::delete_message<br/>prod: SerenityFlashPorts, test: fake"]
  obs["observe_final -> alert_after_ack<br/>(flash/runtime.rs:653, 580)"]
  alert["StaffAlerter::alert<br/>one stable code, no text"]
  cfg --> pol
  ev --> pol
  pol -->|"channel unknown, maybe a thread"| thr
  thr --> pol
  pol -->|"Expire in shadow"| sh
  pol -->|"Expire in live"| exp
  exp --> jobs
  jobs --> ports
  ports -->|"terminal Failed or Abandoned"| obs
  obs --> alert
```

**The second example, `welcome` (W3a).** `plan_welcome` (`src/features.rs:887`) checks the keys
and the safeword's restricted roles; the preflight and `gate_plan` check the bot's permissions
and every join role; `build_welcome` reads and validates the template and builds
`WelcomeRuntime` over a `WelcomePorts` bundle (`src/welcome/discord.rs:219`), filled with
serenity values by `serenity_ports` (`:242`) and adapted to the registry by `WelcomeJobs`
(`:266`). `decide_join` (`src/welcome/runtime.rs:155`) is the pure decision; `handle_join`
(`:510`) grants roles first and posts second, and neither failure blocks the other; a shadow
run does neither (`shadow_join`, `:666`). Its alerter, `FloodControlledAlerter` (`:85`), lets one
alert per code through per 300 s (`ALERT_REPEAT_SECS`, `src/role_menus/reactions.rs:1077`).
Tests plug in fake ports and a fake clock (`src/features/welcome_wiring_tests.rs`). Its two job
kinds are `AtMostOnce` and nothing schedules them yet: a join is handled inline.

## 6. Data stores

Three SQLite files exist today, each with one owner. `storage::open` (`src/storage.rs:144`)
normalises the path and **refuses** any path that resolves to a reserved file, so the core
database can never alias the ticket or reaction-role file (`StorageError::ReservedPath`,
`src/storage.rs:21`; the reserved list is built in `Settings::from_config`, `features.rs:259`).

- **`tickets.sqlite`** (`TICKET_DB_PATH`): owned by `tickets::repository` and
  `tickets::repository_close`. Opened only when the ticket settings are valid
  (`src/main.rs:4152`). Holds `tickets` (`src/tickets/repository_close.rs:108`) and six more
  tables, listed in the diagram (`:115-120`).
- **`reaction_roles.sqlite`** (`REACTION_ROLE_DB_PATH`): owned by `main`
  (`init_reaction_role_db`, `src/main.rs:2114`, run on every start at `:4150`) and
  `role_menus::reactions`, which uses the same table (`src/role_menus/reactions.rs:27`).
- **`core.sqlite`** (`CORE_DB_PATH`, default `core.sqlite`, `src/config.rs:324`): owned by
  `storage` and the features that migrate into it. Opened **only** when an enabled feature
  needs it (`src/features.rs:1493`). Tables that exist when their feature is on:
  - `schema_versions`, the migration ledger (`src/storage.rs:237`).
  - `jobs`, the durable queue (`src/jobs/queue.rs:49`), created only when some job kind is
    registered (flash `live`, welcome).
  - `safeword_state`, one snapshot per member (`src/safeword/repository.rs:24`).
  - `managed_posts`, the published embeds (`src/embeds/posts.rs:52`), created by
    `core_db_ready` when `/embed` is on (`src/embeds/discord.rs:244`).

  Unwired modules declare their tables too, but **no production code creates them yet**:
  `log_outbox` (`src/log_outbox/store.rs:31`), `xp_members` (`src/levels/repository.rs:32`),
  `mod_cases` (`src/moderation/repository.rs:23`), and the older `role_menus`, `activity`,
  `bump` and `voice_rooms` repositories. `welcome` adds no core table, and reaction roles do
  not use `core.sqlite` (`needs_core_db` is false, `src/role_menus/reactions.rs:1031`).

```mermaid
flowchart LR
  subgraph TDB["tickets.sqlite - when tickets are enabled"]
    t1["tickets, ticket_panels, ticket_interactions"]
    t2["ticket_history, ticket_archives,<br/>ticket_audit, ticket_dm"]
  end
  subgraph RDB["reaction_roles.sqlite - always opened"]
    r1["reaction_roles"]
  end
  subgraph CDB["core.sqlite - only when a feature needs it"]
    c1["schema_versions"]
    c2["jobs"]
    c3["safeword_state"]
    c4["managed_posts"]
    c5["unwired tables: log_outbox, xp_members,<br/>mod_cases, role_menus, activity, bump"]
  end
  tm["tickets::repository*"] --> t1
  tm --> t2
  rm["main.rs + role_menus::reactions"] --> r1
  sm["features.rs -> storage::open<br/>(refuses reserved paths)"] --> c1
  qm["jobs::queue"] --> c2
  swm["safeword::repository"] --> c3
  em["embeds::posts"] --> c4
  um["unwired repositories"] -.-> c5
  classDef unwired stroke-dasharray: 5 5,stroke:#888888,color:#555555
  class c5,um unwired
```

## 7. Safety rules you can rely on

- **Shipped OFF by default.** An unset, blank or unrecognised `*_MODE` parses to `Mode::Off`
  (`src/settings.rs:48`), and the plan is empty when every mode is unset (`features.rs:801`).
- **Fail closed.** An unreadable `GUILD_ID` closes the feature filter instead of widening it
  (`src/features.rs:94`); an unresolvable channel is skipped by the ticket privacy guard
  (`src/tickets/privacy.rs:186`); a planned feature with no preflight verdict does not start
  (`not_ready`, `src/features.rs:1032`).
- **Stable codes, never values, in logs and alerts.** Errors are fixed `snake_case` codes
  (`StorageError::code`, `src/storage.rs:34`; `QueueError::code`, `src/jobs/queue.rs:82`;
  `alert_text`, `src/flash/runtime.rs:127`), and start-up lines carry counts and states only
  (`ReportCounts::line`, `src/features.rs:229`).
- **Home-guild scope.** The feature lane is limited by `guild_allows` (`src/features.rs:109`);
  welcome checks again (`welcome/discord.rs:315`); `/embed` serves `GUILD_ID` only (`:595`).
- **Staff-only commands.** `/age-verified` requires the configured staff role
  (`src/main.rs:2288`), the safeword write subcommands are staff-gated (`gate_staff_write`,
  `src/safeword/command.rs:422`), and the ticket closer checks staff or guild owner
  (`src/tickets/closer.rs:85`).
- **No secrets.** The bot token is the only credential in `Config`, and its `Debug` prints
  `<redacted>` in its place (`src/config.rs:102`).

## 8. Glossary

- **Shadow mode**: a feature mode that runs the real policy on live events and only counts
  what it would have done (`src/settings.rs:40`, `src/flash/runtime.rs:458`).
- **Wiring lane**: the thin layer (`features.rs`, the `setup` block in `main.rs`) that connects
  the tested feature modules to the environment, `core.sqlite`, the job runner and the events.
- **Ports trait**: a trait hiding one side effect so a test can fake it (`flash/runtime.rs:133`).
- **Stable code**: a fixed `snake_case` identifier logged in place of a raw value (`queue.rs:82`).
- **Fail closed**: a missing, ambiguous or failed lookup, permission check or setting makes the
  bot refuse the action instead of guessing (`src/tickets/privacy.rs:186`).
- **Row is the truth**: the domain state lives in a SQLite row while a queued job is a
  disposable wake-up; the handler re-reads the row and does nothing if it already advanced
  (`src/log_outbox/runtime.rs:18`).
- **AtMostOnce**: the restart policy for an effect that must never be repeated: an interrupted
  job becomes `abandoned` and is reported instead of being run again (`src/jobs/queue.rs:159`).
