use super::*;
use crate::embeds::command::DirTemplateSource;
use crate::embeds::discord::fakes::{CountAlerts, FakeDiscord};
use crate::embeds::discord::{Backends, Call, Caller, EmbedRuntime};
use crate::preflight_wiring::fakes::{FakeFacts, FakeRoles};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

// Clearly synthetic ids.
const GUILD: u64 = 780_001;
const OTHER_GUILD: u64 = 780_002;
const STAFF_ROLE: u64 = 780_010;
const ALERT_CHANNEL: u64 = 780_301;
const OWNER: u64 = 780_401;
const BOT: u64 = 780_402;
const TARGET: u64 = 780_501;
const SENTINEL: &str = "SENTINEL-VALUE-NEVER-PRINTED";

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("w3b-tests")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn config() -> Config {
    Config {
        discord_token: "synthetic-token".to_string(),
        log_channel_id: 780_900,
        age_role_1: 1,
        age_role_2: 2,
        reaction_role_db_path: "reaction-test.sqlite".to_string(),
        staff_role_id: Some(STAFF_ROLE),
        tickets: None,
        ticket_archive_retention: crate::tickets::retention::RetentionPolicy::Disabled,
        ticket_privacy_lockdown: false,
        core_db_path: Some("core-test.sqlite".to_string()),
        guild_id: Some(GUILD),
        staff_alert_channel_id: Some(ALERT_CHANNEL),
        log_excluded_channel_ids: vec![],
        log_excluded_category_ids: vec![],
        protected_role_ids: vec![],
        invalid_core_keys: vec![],
    }
}

fn plan_for(pairs: &[(&str, &str)], config: &Config) -> FeaturePlan {
    let owned: Vec<(String, String)> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    plan_features(
        &|key| owned.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()),
        config,
    )
}

fn embed_keys<'a>(mode: &'a str, dir: &'a str) -> Vec<(&'a str, &'a str)> {
    vec![("EMBED_MODE", mode), ("EMBED_TEMPLATE_DIR", dir)]
}

fn lines_text(plan: &FeaturePlan) -> String {
    plan.lines.join("\n")
}

// ---- ALL-OFF PARITY ----------------------------------------------------------------

#[test]
fn embeds_are_absent_and_silent_from_an_empty_environment() {
    let plan = plan_for(&[], &config());
    assert!(plan.embeds.is_none());
    assert!(!plan.embeds_command());
    assert!(plan.lines.is_empty(), "{:?}", plan.lines);
    assert!(preflight_requests(&plan).is_empty());
    // Even if the registry reported a feature of that name, nothing was planned.
    assert!(!wire(&plan, &|_| true).embeds_active);
}

#[test]
fn embed_keys_while_the_mode_is_off_or_unknown_change_nothing_and_print_nothing() {
    for mode in ["off", "OFF", "", "wat", "lvie"] {
        let pairs = [
            ("EMBED_MODE", mode),
            ("EMBED_TEMPLATE_DIR", "bad\u{1}dir"),
            ("EMBED_PUBLISHERS", SENTINEL),
        ];
        let plan = plan_for(&pairs, &config());
        assert!(plan.embeds.is_none() && !plan.embeds_command(), "{mode}");
        assert!(plan.lines.is_empty(), "{mode}: {:?}", plan.lines);
    }
}

#[tokio::test]
async fn all_off_builds_no_embed_feature_opens_no_database_and_asks_discord_nothing() {
    let plan = plan_for(&[], &config());
    let (facts, roles) = (FakeFacts::default(), FakeRoles::new(vec![], vec![]));
    let composed = start_gated::<u8, u16>(GatedStart {
        plan: &plan,
        bot_user_id: BOT,
        http: Arc::new(serenity::Http::new("synthetic-token")),
        cache: Arc::new(serenity::Cache::new()),
        facts: &facts,
        roles: &roles,
        store: StoreSpec {
            path: None,
            reserved: vec![],
        },
        protected_role_ids: vec![],
        reaction: &|_lookup| Arc::new(NoReaction),
        read_template: &|_key| None,
    })
    .await;
    assert!(composed.features.is_empty() && composed.embeds.is_none());
    assert!(composed.lines.is_empty(), "{:?}", composed.lines);
    assert_eq!((facts.calls(), roles.calls()), (0, 0));
    let dir = scratch("all-off");
    let db = dir.join("core.sqlite");
    let started = Features::<u8, u16>::start(
        StartRequest {
            features: composed.features,
            settings: &core_settings(&db, GuildFilter::Only(GUILD)),
        },
        &PanicStarter,
    )
    .await;
    assert!(!db.exists(), "no core.sqlite");
    assert!(started.lines().is_empty());
}

// ---- planning ----------------------------------------------------------------------

#[test]
fn embeds_on_are_planned_with_the_home_guild_and_one_line_without_a_value() {
    for (mode, expected) in [("live", Mode::Live), ("shadow", Mode::Shadow)] {
        let plan = plan_for(&embed_keys(mode, SENTINEL), &config());
        let embeds = plan.embeds.clone().expect(mode);
        assert_eq!(embeds.config.mode, expected);
        assert_eq!(embeds.config.template_dir, Some(PathBuf::from(SENTINEL)));
        assert_eq!(embeds.home_guild, GUILD);
        assert_eq!(embeds.staff_role_id, Some(STAFF_ROLE));
        assert_eq!(embeds.staff_alert_channel, Some(ALERT_CHANNEL));
        assert!(plan.embeds_command());
        assert_eq!(plan.lines.len(), 1, "{:?}", plan.lines);
        let text = lines_text(&plan);
        assert!(
            text.contains("Feature embeds on") && text.contains(mode),
            "{text}"
        );
        assert!(!text.contains(SENTINEL), "{text}");
        for id in [GUILD, STAFF_ROLE, ALERT_CHANNEL] {
            assert!(!text.contains(&id.to_string()), "{text}");
        }
        // Embeds touch no other feature and add no preflight request.
        assert!(plan.flash.is_none() && plan.safeword.is_none() && plan.welcome.is_none());
        assert!(plan.log_excluded_channels().is_empty() && !plan.safeword_command());
        assert!(preflight_requests(&plan).is_empty());
    }
}

#[test]
fn staff_publishers_without_a_staff_role_still_plans_and_says_so() {
    let mut config = config();
    config.staff_role_id = None;
    let mut pairs = embed_keys("live", SENTINEL);
    pairs.push(("EMBED_PUBLISHERS", "staff"));
    let plan = plan_for(&pairs, &config);
    assert!(plan.embeds.is_some());
    assert!(
        lines_text(&plan).contains("staff_role_unset"),
        "{}",
        lines_text(&plan)
    );
}

#[test]
fn each_refusal_drops_embeds_with_a_key_or_a_stable_code_and_never_a_value() {
    let no_guild = {
        let mut c = config();
        c.guild_id = None;
        c
    };
    let bad_guild = {
        let mut c = config();
        c.guild_id = None;
        c.invalid_core_keys = vec![GUILD_ID_KEY];
        c
    };
    let long_dir = "d".repeat(2000);
    type Case<'a> = (&'a str, Vec<(&'a str, &'a str)>, Config, &'a str);
    let cases: Vec<Case<'_>> = vec![
        (
            "no home guild",
            embed_keys("live", SENTINEL),
            no_guild,
            "home_guild_missing",
        ),
        (
            "unusable GUILD_ID",
            embed_keys("shadow", SENTINEL),
            bad_guild,
            "home_guild_missing",
        ),
        (
            "no directory",
            vec![("EMBED_MODE", "live")],
            config(),
            "EMBED_TEMPLATE_DIR: invalid_setting",
        ),
        (
            "directory with a control character",
            embed_keys("live", "tem\u{7}plates"),
            config(),
            "EMBED_TEMPLATE_DIR: invalid_setting",
        ),
        (
            "directory too long",
            embed_keys("live", &long_dir),
            config(),
            "EMBED_TEMPLATE_DIR: invalid_setting",
        ),
        (
            "unknown publishers",
            vec![
                ("EMBED_MODE", "live"),
                ("EMBED_TEMPLATE_DIR", "templates"),
                ("EMBED_PUBLISHERS", SENTINEL),
            ],
            config(),
            "EMBED_PUBLISHERS: invalid_setting",
        ),
    ];
    for (name, pairs, config, code) in cases {
        let plan = plan_for(&pairs, &config);
        assert!(plan.embeds.is_none(), "{name}");
        assert!(!plan.embeds_command(), "{name}");
        let text = lines_text(&plan);
        assert!(text.contains("Feature embeds stays off"), "{name}: {text}");
        assert!(text.contains(code), "{name}: {text}");
        assert!(
            !text.contains(SENTINEL) && !text.contains(&long_dir),
            "{name}: {text}"
        );
        assert!(!text.contains("tem\u{7}plates"), "{name}: {text}");
        assert_eq!(plan.lines.len(), 1, "{name}: {text}");
    }
    // Two bad keys are both named.
    let plan = plan_for(
        &[
            ("EMBED_MODE", "live"),
            ("EMBED_TEMPLATE_DIR", "bad\u{1}"),
            ("EMBED_PUBLISHERS", "nobody"),
        ],
        &config(),
    );
    let text = lines_text(&plan);
    assert!(
        text.contains("EMBED_TEMPLATE_DIR") && text.contains("EMBED_PUBLISHERS"),
        "{text}"
    );
}

// ---- wiring decisions ---------------------------------------------------------------

#[test]
fn the_embed_command_is_wired_only_when_planned_and_running() {
    let planned = plan_for(&embed_keys("live", "templates"), &config());
    let running = |name: &str| name == "embeds";
    assert!(wire(&planned, &running).embeds_active);
    assert!(
        !wire(&planned, &|_| false).embeds_active,
        "planned but dropped"
    );
    assert!(
        !wire(&planned, &|name| name != "embeds").embeds_active,
        "another feature's name does not count"
    );
    let off = plan_for(&[], &config());
    assert!(
        !wire(&off, &running).embeds_active,
        "running but never planned"
    );
    // The other decisions are not touched.
    let wiring = wire(&planned, &running);
    assert!(!wiring.reaction_roles_owned && !wiring.safeword_active);
    assert!(wiring.flash_log_excluded.is_empty());
}

// ---- building ----------------------------------------------------------------------

fn runtime_for(
    plan: &FeaturePlan,
    dir: &Path,
) -> (Arc<EmbedRuntime>, Arc<FakeDiscord>, Arc<CountAlerts>) {
    let discord = FakeDiscord::new();
    let alerts = Arc::new(CountAlerts::default());
    let runtime = EmbedRuntime::from_plan(
        plan.embeds.as_ref().expect("embeds are planned"),
        Backends {
            discord: discord.clone(),
            templates: Arc::new(DirTemplateSource::new(dir.to_path_buf())),
            alerts: alerts.clone(),
        },
    );
    (Arc::new(runtime), discord, alerts)
}

struct NoReaction;

struct NoRoles;

#[::serenity::async_trait]
impl crate::roles::runtime::RoleSource for NoRoles {
    async fn roles(
        &self,
        _g: u64,
    ) -> Result<Vec<crate::roles::runtime::RoleEntry>, crate::roles::runtime::SourceError> {
        Ok(vec![])
    }
    async fn member_roles(
        &self,
        _g: u64,
        _m: u64,
    ) -> Result<Vec<u64>, crate::roles::runtime::SourceError> {
        Ok(vec![])
    }
}

struct NoWrite;

impl crate::roles::grant::RoleWriter for NoWrite {
    fn add_role(&mut self, _m: u64, _r: u64) -> Result<(), crate::roles::grant::WriteError> {
        Ok(())
    }
}

impl crate::role_menus::reactions::RoleRemover for NoWrite {
    fn remove_role(&mut self, _m: u64, _r: u64) -> Result<(), crate::roles::grant::WriteError> {
        Ok(())
    }
}

impl crate::roles::grant::Sleeper for NoWrite {
    fn sleep_ms(&mut self, _ms: u64) {}
}

#[::serenity::async_trait]
impl ReactionServices for NoReaction {
    async fn bound_roles(
        &self,
        _message: u64,
        _key: &str,
    ) -> Result<Vec<u64>, crate::role_menus::reactions::StorageCode> {
        Ok(vec![])
    }
    fn role_source(&self) -> &dyn crate::roles::runtime::RoleSource {
        &NoRoles
    }
    async fn user_is_bot(&self, _g: u64, _u: u64) -> Option<bool> {
        Some(false)
    }
    fn safeword_state(&self, _g: u64, _u: u64) -> crate::roles::eligibility::SafewordState {
        crate::roles::eligibility::SafewordState::Inactive
    }
    fn role_writer(&self, _g: u64) -> Box<dyn crate::roles::grant::RoleWriter + Send> {
        Box::new(NoWrite)
    }
    fn role_remover(&self, _g: u64) -> Box<dyn crate::role_menus::reactions::RoleRemover + Send> {
        Box::new(NoWrite)
    }
    fn sleeper(&self) -> Box<dyn crate::roles::grant::Sleeper + Send> {
        Box::new(NoWrite)
    }
    fn report(&self, _line: &str) {}
}

fn services_with(embeds: Option<Arc<EmbedRuntime>>) -> Services {
    Services {
        http: Arc::new(serenity::Http::new("synthetic-token")),
        cache: Arc::new(serenity::Cache::new()),
        bot_user_id: BOT,
        reaction: Arc::new(NoReaction),
        safeword: None,
        embeds,
    }
}

#[test]
fn build_features_adds_the_embed_feature_only_for_a_plan_that_has_embeds() {
    let planned = plan_for(&embed_keys("live", "templates"), &config());
    let (runtime, ..) = runtime_for(&planned, Path::new("templates"));
    let built = build_features::<u8, u16>(&planned, &services_with(Some(runtime.clone())));
    let names: Vec<_> = built.iter().map(|f| f.name()).collect();
    assert_eq!(names, vec!["embeds"]);
    assert!(built[0].enabled() && built[0].needs_core_db());
    let mut registry = Registry::new();
    built[0].register_jobs(&mut registry).unwrap();
    assert!(registry.is_empty(), "embeds register no job kind");
    // No plan, no feature, even if a runtime were handed in.
    let off = plan_for(&[], &config());
    assert!(build_features::<u8, u16>(&off, &services_with(Some(runtime))).is_empty());
    // A plan with no runtime builds nothing either.
    assert!(build_features::<u8, u16>(&planned, &services_with(None)).is_empty());
}

#[test]
fn a_dropped_plan_has_no_runtime_and_a_planned_one_has_exactly_one() {
    let http = || Arc::new(serenity::Http::new("synthetic-token"));
    assert!(embed_runtime(&plan_for(&[], &config()), http()).is_none());
    let mut no_guild = config();
    no_guild.guild_id = None;
    assert!(embed_runtime(&plan_for(&embed_keys("live", "t"), &no_guild), http()).is_none());
    assert!(embed_runtime(&plan_for(&embed_keys("live", "t"), &config()), http()).is_some());
}

#[tokio::test]
async fn the_production_composition_builds_embeds_alone_with_no_preflight() {
    let plan = plan_for(&embed_keys("live", "templates"), &config());
    let (facts, roles) = (FakeFacts::default(), FakeRoles::new(vec![], vec![]));
    let composed = start_gated::<u8, u16>(GatedStart {
        plan: &plan,
        bot_user_id: BOT,
        http: Arc::new(serenity::Http::new("synthetic-token")),
        cache: Arc::new(serenity::Cache::new()),
        facts: &facts,
        roles: &roles,
        store: StoreSpec {
            path: None,
            reserved: vec![],
        },
        protected_role_ids: vec![],
        reaction: &|_lookup| Arc::new(NoReaction),
        read_template: &|_key| None,
    })
    .await;
    let names: Vec<_> = composed.features.iter().map(|f| f.name()).collect();
    assert_eq!(names, vec!["embeds"]);
    assert!(composed.embeds.is_some() && composed.safeword.is_none());
    assert!(composed.lines.is_empty(), "{:?}", composed.lines);
    assert_eq!(
        (facts.calls(), roles.calls()),
        (0, 0),
        "the target channel is a command argument: nothing to ask at start-up"
    );
}

// ---- the real feature path: database, runtime, command ------------------------------

struct PanicStarter;

impl JobStarter for PanicStarter {
    fn start(
        &self,
        _db: tokio_rusqlite::Connection,
        _registry: Registry,
    ) -> BoxFuture<'_, Result<StartedJobs, RunnerError>> {
        panic!("embeds register no job kind: no runner may start");
    }
}

fn core_settings(path: &Path, guild: GuildFilter) -> Settings {
    Settings {
        guild,
        core_db_path: Some(path.to_string_lossy().into_owned()),
        reserved_db_paths: vec![],
        staff_alert_channel: None,
        protected_role_count: 0,
        log_excluded_channels: 0,
        log_excluded_categories: 0,
        migration: MigrationSnapshot::absent(),
    }
}

fn owner(guild: u64) -> Caller {
    Caller {
        user: OWNER,
        guild,
        guild_owner: OWNER,
        role_ids: vec![],
    }
}

fn post(key: &str) -> Call {
    Call::Post {
        key: key.to_string(),
        channel: TARGET,
        recreate: false,
    }
}

struct Started {
    features: Features<u8, u16>,
    runtime: Arc<EmbedRuntime>,
    discord: Arc<FakeDiscord>,
    alerts: Arc<CountAlerts>,
    db: PathBuf,
}

/// Plan from the environment, build, and start through the real registry.
async fn start_embeds(name: &str, mode: &str) -> Started {
    let root = scratch(name);
    let templates = root.join("templates");
    std::fs::create_dir_all(&templates).unwrap();
    std::fs::write(templates.join("rules.json"), r#"{"title":"rules"}"#).unwrap();
    let dir = templates.to_string_lossy().into_owned();
    let plan = plan_for(&embed_keys(mode, &dir), &config());
    let (runtime, discord, alerts) = runtime_for(&plan, &templates);
    let features = build_features::<u8, u16>(&plan, &services_with(Some(runtime.clone())));
    let db = root.join("core.sqlite");
    let started = Features::<u8, u16>::start(
        StartRequest {
            features,
            settings: &core_settings(&db, GuildFilter::Only(GUILD)),
        },
        &PanicStarter,
    )
    .await;
    Started {
        features: started,
        runtime,
        discord,
        alerts,
        db,
    }
}

fn user_tables(db: &Path) -> Vec<String> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .unwrap();
    let rows = stmt.query_map([], |row| row.get::<_, String>(0)).unwrap();
    rows.map(|row| row.unwrap()).collect()
}

fn rows(db: &Path) -> i64 {
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.query_row("SELECT COUNT(*) FROM managed_posts", [], |row| row.get(0))
        .unwrap()
}

#[tokio::test]
async fn live_embeds_open_the_core_database_create_only_their_table_and_post() {
    let s = start_embeds("live-path", "live").await;
    assert!(s.features.is_active("embeds"));
    assert!(s.features.lines().is_empty(), "{:?}", s.features.lines());
    assert_eq!(
        user_tables(&s.db),
        vec!["managed_posts", "schema_versions"],
        "its table and the core schema table only: no jobs table, no runner"
    );
    let reply = s.runtime.dispatch(&owner(GUILD), &post("rules"), 1).await;
    assert!(reply.text().contains("posted"), "{}", reply.text());
    assert_eq!((s.discord.with(|d| d.sends), rows(&s.db)), (1, 1));
    let reply = s.runtime.dispatch(&owner(GUILD), &post("rules"), 2).await;
    assert!(reply.text().contains("unchanged"), "{}", reply.text());
    assert_eq!(s.discord.writes(), 1);
    assert!(s.alerts.codes().is_empty());
}

#[tokio::test]
async fn shadow_embeds_through_the_real_path_send_edit_delete_write_and_alert_nothing() {
    let s = start_embeds("shadow-path", "shadow").await;
    assert!(s.features.is_active("embeds"));
    s.discord
        .with(|d| d.fail_send = Some(crate::embeds::command::DiscordError::Failed));
    for call in [
        post("rules"),
        Call::Sync {
            key: None,
            recreate: false,
        },
        Call::List,
    ] {
        let reply = s.runtime.dispatch(&owner(GUILD), &call, 1).await;
        assert!(!reply.text().is_empty());
    }
    let reply = s.runtime.dispatch(&owner(GUILD), &post("rules"), 1).await;
    assert!(reply.text().contains("would_post"), "{}", reply.text());
    assert_eq!(s.discord.writes(), 0, "no send, edit or delete");
    assert_eq!(rows(&s.db), 0, "no record written");
    assert!(s.alerts.codes().is_empty(), "no alert");
}

#[tokio::test]
async fn a_call_from_another_guild_through_the_real_path_touches_nothing() {
    let s = start_embeds("two-guilds", "live").await;
    let foreign = owner(OTHER_GUILD);
    for call in [
        post("rules"),
        Call::Sync {
            key: None,
            recreate: false,
        },
        Call::List,
    ] {
        let reply = s.runtime.dispatch(&foreign, &call, 1).await;
        assert!(reply.text().contains("other_guild"), "{}", reply.text());
    }
    assert_eq!(s.discord.calls(), 0);
    assert_eq!(rows(&s.db), 0);
    assert!(s.alerts.codes().is_empty());
    let home = s.runtime.dispatch(&owner(GUILD), &post("rules"), 1).await;
    assert!(home.text().contains("posted"));
}

#[tokio::test]
async fn an_unusable_core_database_drops_embeds_and_the_command_answers_disabled() {
    let root = scratch("bad-db");
    let plan = plan_for(&embed_keys("live", "templates"), &config());
    let (runtime, discord, _) = runtime_for(&plan, &root);
    let features = build_features::<u8, u16>(&plan, &services_with(Some(runtime.clone())));
    let mut settings = core_settings(&root.join("core.sqlite"), GuildFilter::Only(GUILD));
    settings.core_db_path = Some("file:nope".to_string());
    let started = Features::<u8, u16>::start(
        StartRequest {
            features,
            settings: &settings,
        },
        &PanicStarter,
    )
    .await;
    assert!(!started.is_active("embeds"));
    assert!(started
        .lines()
        .join("\n")
        .contains("Core database unavailable"));
    assert!(!wire(&plan, &|name| started.is_active(name)).embeds_active);
    let reply = runtime.dispatch(&owner(GUILD), &post("rules"), 1).await;
    assert!(reply.text().contains("disabled"), "{}", reply.text());
    assert_eq!(discord.calls(), 0);
}

// ---- the core-database hook of the registry ----------------------------------------

struct Probe {
    name: &'static str,
    db: bool,
    outcome: Result<(), &'static str>,
    calls: Arc<AtomicUsize>,
}

impl Feature<u8, u16> for Probe {
    fn name(&self) -> &'static str {
        self.name
    }
    fn enabled(&self) -> bool {
        true
    }
    fn needs_core_db(&self) -> bool {
        self.db
    }
    fn core_db_ready<'a>(
        &'a self,
        _db: &'a tokio_rusqlite::Connection,
    ) -> BoxFuture<'a, Result<(), &'static str>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let outcome = self.outcome;
        Box::pin(async move { outcome })
    }
}

#[tokio::test]
async fn the_registry_calls_core_db_ready_once_per_database_feature_and_drops_a_refusal() {
    let counts: Vec<Arc<AtomicUsize>> = (0..4).map(|_| Arc::new(AtomicUsize::new(0))).collect();
    let probe = |name, db, outcome, n: usize| -> Box<dyn Feature<u8, u16>> {
        Box::new(Probe {
            name,
            db,
            outcome,
            calls: counts[n].clone(),
        })
    };
    let features = vec![
        probe("good", true, Ok(()), 0),
        probe("refused", true, Err("table_unusable"), 1),
        probe("no-db", false, Err("never_asked"), 2),
        probe("also-good", true, Ok(()), 3),
    ];
    let dir = scratch("core-db-ready");
    let started = Features::<u8, u16>::start(
        StartRequest {
            features,
            settings: &core_settings(&dir.join("core.sqlite"), GuildFilter::Any),
        },
        &PanicStarter,
    )
    .await;
    let calls: Vec<usize> = counts.iter().map(|c| c.load(Ordering::SeqCst)).collect();
    assert_eq!(calls, vec![1, 1, 0, 1]);
    assert!(started.is_active("good") && started.is_active("also-good"));
    assert!(
        !started.is_active("refused"),
        "the refused feature is dropped"
    );
    assert!(
        started.is_active("no-db"),
        "a feature without the database is left alone"
    );
    let lines = started.lines().join("\n");
    assert!(
        lines.contains("refused") && lines.contains("table_unusable"),
        "{lines}"
    );
    assert!(!lines.contains("good"), "{lines}");
}

#[tokio::test]
async fn the_hook_is_not_called_when_no_feature_needs_the_database() {
    let calls = Arc::new(AtomicUsize::new(0));
    let features: Vec<Box<dyn Feature<u8, u16>>> = vec![Box::new(Probe {
        name: "plain",
        db: false,
        outcome: Err("never_asked"),
        calls: calls.clone(),
    })];
    let dir = scratch("core-db-ready-none");
    let db = dir.join("core.sqlite");
    let started = Features::<u8, u16>::start(
        StartRequest {
            features,
            settings: &core_settings(&db, GuildFilter::Any),
        },
        &PanicStarter,
    )
    .await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(!db.exists() && started.is_active("plain"));
}
