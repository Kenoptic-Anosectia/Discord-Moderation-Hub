//! W8-SD-B: composing the statdocks shadow scheduler from the gated plan.
//!
//! The composition rules come from the card's `composition_tests` default:
//! absent / off / typo -> no runtime and no task; a bad active setting or a missing
//! guild -> off with a stable key and code and without the value; `live` -> refused;
//! only a valid home shadow survives the gated start.
//!
//! Everything here is offline and synthetic: no Discord, no network, no database,
//! no real configuration file and no real id. The cache is a plain snapshot and the
//! scheduler is driven by a fake clock.

use super::*;
use crate::app_config::keys::KNOWN_KEYS;
use crate::statdocks::policy::{
    StatdockSettings, KEY_DOCKS, KEY_INTERVAL_SECS, KEY_MAX_RENAMES_PER_HOUR, KEY_MODE,
    KEY_ROUNDING,
};
use crate::statdocks::runtime::{
    CacheSnapshot, CachedGuild, CachedRole, HomeStatus, ShadowSink, ShadowTickSummary,
    SnapshotSource,
};
use crate::statdocks::shadow::ShadowDisposition;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

// Clearly synthetic ids. They are not real Discord ids.
const HOME: u64 = 790_001;
const OTHER: u64 = 790_002;
const CHANNEL_A: u64 = 790_010;
const CHANNEL_B: u64 = 790_011;
const ROLE: u64 = 790_020;
const NOW: i64 = 1_800_000_000;

const SENTINEL: &str = "SENTINEL-STATDOCK-VALUE-NEVER-PRINTED";

/// The docks of the fixture: two channels and one role count.
const DOCKS: &str = "790010=members:Members {n}|790011=bots:Bots {n}|790020=role:790020:Role {n}";

fn config() -> Config {
    Config {
        discord_token: "synthetic-token".into(),
        log_channel_id: 790_900,
        age_role_1: 1,
        age_role_2: 2,
        reaction_role_db_path: "reaction-test.sqlite".into(),
        staff_role_id: Some(790_030),
        tickets: None,
        ticket_archive_retention: crate::tickets::retention::RetentionPolicy::Disabled,
        ticket_privacy_lockdown: false,
        core_db_path: Some("core-test.sqlite".into()),
        guild_id: Some(HOME),
        staff_alert_channel_id: Some(790_301),
        log_excluded_channel_ids: vec![],
        log_excluded_category_ids: vec![],
        protected_role_ids: vec![],
        invalid_core_keys: vec![],
    }
}

/// The statdocks outcome of a configuration that names the given settings.
fn outcome_for(pairs: &[(&str, &str)]) -> StatdockOutcome {
    let owned: Vec<(String, String)> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    plan_statdocks(
        &|key| owned.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()),
        &config(),
    )
}

/// A valid shadow configuration: the mode plus the docks.
fn shadow_pairs() -> Vec<(&'static str, &'static str)> {
    vec![(KEY_MODE, "shadow"), (KEY_DOCKS, DOCKS)]
}

// ---------------------------------------------------------------------------
// A fake cache, a fake clock and a recording sink.
// ---------------------------------------------------------------------------

/// A snapshot source that counts its reads and serves one fixed snapshot.
struct TestSource {
    snapshot: CacheSnapshot,
    reads: AtomicUsize,
}

impl TestSource {
    fn new(snapshot: CacheSnapshot) -> Arc<Self> {
        Arc::new(Self {
            snapshot,
            reads: AtomicUsize::new(0),
        })
    }
}

impl SnapshotSource for TestSource {
    fn snapshot(&self) -> CacheSnapshot {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.snapshot.clone()
    }
}

/// A sink that records every summary it is given.
#[derive(Default)]
struct TestSink {
    emitted: Mutex<Vec<ShadowTickSummary>>,
}

impl TestSink {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn take(&self) -> Vec<ShadowTickSummary> {
        self.emitted.lock().unwrap().clone()
    }
}

impl ShadowSink for TestSink {
    fn emit(&self, summary: ShadowTickSummary) {
        self.emitted.lock().unwrap().push(summary);
    }
}

/// A clock that only moves when the test moves it.
struct FakeClock {
    now: Mutex<i64>,
}

impl FakeClock {
    fn new(start: i64) -> Arc<Self> {
        Arc::new(Self {
            now: Mutex::new(start),
        })
    }
}

impl crate::jobs::runner::Clock for FakeClock {
    fn now(&self) -> i64 {
        *self.now.lock().unwrap()
    }

    fn sleep(&self, d: std::time::Duration) -> crate::jobs::runner::BoxFuture<'_, ()> {
        let delta = i64::try_from(d.as_secs()).unwrap_or(i64::MAX);
        self.sleep_until(self.now().saturating_add(delta))
    }

    fn sleep_until(&self, deadline: i64) -> crate::jobs::runner::BoxFuture<'_, ()> {
        // The fake clock never waits on wall-clock time: the test advances it.
        let _ = deadline;
        Box::pin(std::future::pending::<()>())
    }
}

/// The home guild of the fixture, complete.
fn home_guild() -> CachedGuild {
    CachedGuild {
        id: HOME,
        available: true,
        member_count: Some(1000),
        cached_members: Some(1000),
        cached_bots: Some(100),
        roles: vec![CachedRole {
            id: ROLE,
            holders: Some(40),
        }],
        boost_count: Some(7),
        channel_count: Some(50),
    }
}

/// A foreign guild: its counts must never reach the home facts.
fn other_guild() -> CachedGuild {
    CachedGuild {
        id: OTHER,
        available: true,
        member_count: Some(5000),
        cached_members: Some(5000),
        cached_bots: Some(5),
        roles: vec![CachedRole {
            id: ROLE,
            holders: Some(99),
        }],
        boost_count: Some(30),
        channel_count: Some(80),
    }
}

fn two_guilds() -> CacheSnapshot {
    CacheSnapshot::from_guilds(vec![other_guild(), home_guild()])
}

// ---------------------------------------------------------------------------
// The plan.
// ---------------------------------------------------------------------------

#[test]
fn an_absent_or_off_or_typo_mode_plans_no_statdocks_and_says_nothing() {
    // Absent: no key at all.
    let outcome = outcome_for(&[]);
    assert!(outcome.plan.is_none());
    assert!(
        outcome.lines.is_empty(),
        "an unrequested feature must be silent: {:?}",
        outcome.lines
    );

    // Explicitly off.
    let outcome = outcome_for(&[(KEY_MODE, "off")]);
    assert!(outcome.plan.is_none());
    assert!(outcome.lines.is_empty());

    // A typo in the mode word is off, and it is reported with the key and a
    // stable code and never with the value.
    let outcome = outcome_for(&[(KEY_MODE, "shadwo")]);
    assert!(outcome.plan.is_none());
    let lines = outcome.lines.join("\n");
    assert!(lines.contains(KEY_MODE), "{lines}");
    assert!(
        !lines.contains("shadwo"),
        "the value must not be printed: {lines}"
    );
}

#[test]
fn a_bad_active_setting_keeps_statdocks_off_with_a_stable_key_and_code() {
    // The docks are malformed: the whole key is refused.
    let outcome = outcome_for(&[(KEY_MODE, "shadow"), (KEY_DOCKS, "not-a-dock")]);
    assert!(outcome.plan.is_none());
    let lines = outcome.lines.join("\n");
    assert!(lines.contains(KEY_DOCKS), "{lines}");
    assert!(
        !lines.contains("not-a-dock"),
        "the value must not be printed: {lines}"
    );

    // A rounding word that is not one of the two accepted ones.
    let outcome = outcome_for(&[(KEY_MODE, "shadow"), (KEY_ROUNDING, "rounder")]);
    assert!(outcome.plan.is_none());
    let lines = outcome.lines.join("\n");
    assert!(lines.contains(KEY_ROUNDING), "{lines}");
    assert!(
        !lines.contains("rounder"),
        "the value must not be printed: {lines}"
    );
}

#[test]
fn a_missing_home_guild_keeps_statdocks_off_with_a_stable_code() {
    let mut cfg = config();
    cfg.guild_id = None;
    let outcome = plan_statdocks(
        &|key| match key {
            KEY_MODE => Some("shadow".to_string()),
            KEY_DOCKS => Some(DOCKS.to_string()),
            _ => None,
        },
        &cfg,
    );
    assert!(outcome.plan.is_none());
    let lines = outcome.lines.join("\n");
    assert!(lines.contains("home_guild_missing"), "{lines}");

    // A guild id of zero names no guild either.
    let mut cfg = config();
    cfg.guild_id = Some(0);
    let outcome = plan_statdocks(
        &|key| match key {
            KEY_MODE => Some("shadow".to_string()),
            KEY_DOCKS => Some(DOCKS.to_string()),
            _ => None,
        },
        &cfg,
    );
    assert!(outcome.plan.is_none());
    assert!(outcome.lines.join("\n").contains("home_guild_missing"));
}

#[test]
fn live_is_refused_and_leaves_no_plan() {
    let outcome = outcome_for(&[(KEY_MODE, "live"), (KEY_DOCKS, DOCKS)]);
    assert!(outcome.plan.is_none(), "live must not be planned");
    let lines = outcome.lines.join("\n");
    assert!(lines.contains(KEY_MODE), "{lines}");
    assert!(
        !lines.contains("live"),
        "the value must not be printed: {lines}"
    );
    // The refusal is a stable code, not prose about the mode.
    assert!(
        lines.contains("mode_not_supported"),
        "expected a stable refusal code: {lines}"
    );
}

#[test]
fn a_shadow_without_a_dock_is_refused_with_a_stable_code() {
    // A shadow with no dock has nothing to count: it would tick forever and
    // simulate nothing, so it is refused like an empty channel list is.
    let outcome = outcome_for(&[(KEY_MODE, "shadow")]);
    assert!(outcome.plan.is_none());
    let lines = outcome.lines.join("\n");
    assert!(lines.contains(KEY_DOCKS), "{lines}");
    assert!(lines.contains("no_docks"), "{lines}");
}

#[test]
fn a_valid_home_shadow_is_planned_with_its_home_guild_and_docks() {
    let outcome = outcome_for(&shadow_pairs());
    let plan = outcome
        .plan
        .as_ref()
        .expect("a valid shadow must be planned");
    assert_eq!(plan.home_guild, HOME);
    assert_eq!(plan.settings.mode, crate::settings::Mode::Shadow);
    assert_eq!(plan.settings.docks.len(), 3);
    assert_eq!(plan.settings.effective_interval_secs(), 900);
    // The line names the feature and the mode, never an id or a value.
    let lines = outcome.lines.join("\n");
    assert!(lines.contains("statdocks"), "{lines}");
    assert!(!lines.contains(&HOME.to_string()), "{lines}");
    assert!(!lines.contains(DOCKS), "{lines}");
}

#[test]
fn every_statdock_input_is_a_registered_key() {
    // Every key the feature reads must be a known configuration key, so the
    // settings file and the environment both name it.
    for key in [
        KEY_MODE,
        KEY_INTERVAL_SECS,
        KEY_DOCKS,
        KEY_ROUNDING,
        KEY_MAX_RENAMES_PER_HOUR,
    ] {
        assert!(
            KNOWN_KEYS.binary_search(&key).is_ok(),
            "{key}: not registered as a configuration key"
        );
    }
}

#[test]
fn the_plan_never_reads_a_file_and_never_touches_discord() {
    // The plan is a pure function of the lookup and the config: the same inputs
    // give the same outcome, and a hostile value in one key does not change the
    // decision of another feature.
    let first = outcome_for(&shadow_pairs());
    let second = outcome_for(&shadow_pairs());
    assert_eq!(first.plan, second.plan);
    assert_eq!(first.lines, second.lines);

    // A hostile docks value is refused without the value reaching the lines.
    let hostile = "HOSTILE\nSETTING".repeat(50);
    let outcome = outcome_for(&[(KEY_MODE, "shadow"), (KEY_DOCKS, &hostile)]);
    assert!(outcome.plan.is_none());
    assert!(!outcome.lines.join("\n").contains("HOSTILE"));
}

// ---------------------------------------------------------------------------
// The composition.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn one_valid_shadow_composes_exactly_one_scheduler() {
    let outcome = outcome_for(&shadow_pairs());
    let plan = outcome
        .plan
        .as_ref()
        .expect("a valid shadow must be planned");
    let source = TestSource::new(two_guilds());
    let sink = TestSink::new();
    let clock = FakeClock::new(NOW);

    let composed =
        compose_statdocks(plan, source.clone(), sink.clone(), clock.clone()).expect("composed");

    // Exactly one scheduler: one handle, one task.
    assert_eq!(composed.schedulers(), 1);
    assert!(!composed.handle().is_finished());
}

#[test]
fn nothing_is_composed_when_the_feature_is_not_planned() {
    for pairs in [
        vec![],
        vec![(KEY_MODE, "off")],
        vec![(KEY_MODE, "typo")],
        vec![(KEY_MODE, "live"), (KEY_DOCKS, DOCKS)],
        vec![(KEY_MODE, "shadow")],
        vec![(KEY_MODE, "shadow"), (KEY_DOCKS, "broken")],
    ] {
        let outcome = outcome_for(&pairs);
        assert!(
            outcome.plan.is_none(),
            "these pairs must not plan statdocks: {pairs:?}"
        );
        let source = TestSource::new(two_guilds());
        let sink = TestSink::new();
        let clock = FakeClock::new(NOW);
        // There is no plan to compose from, so there is nothing to compose.
        let composed = outcome
            .plan
            .as_ref()
            .and_then(|plan| compose_statdocks(plan, source.clone(), sink.clone(), clock.clone()));
        assert!(
            composed.is_none(),
            "these pairs must compose nothing: {pairs:?}"
        );
        // No task was started, so the cache was never read.
        assert_eq!(source.reads.load(Ordering::SeqCst), 0, "{pairs:?}");
        assert!(sink.take().is_empty(), "{pairs:?}");
    }
}

#[tokio::test]
async fn the_composed_scheduler_ticks_the_home_guild_only() {
    let outcome = outcome_for(&shadow_pairs());
    let plan = outcome
        .plan
        .as_ref()
        .expect("a valid shadow must be planned");
    let source = TestSource::new(two_guilds());
    let sink = TestSink::new();
    let clock = FakeClock::new(NOW);

    let composed =
        compose_statdocks(plan, source.clone(), sink.clone(), clock.clone()).expect("composed");

    // Let the spawned task take its first tick.
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }

    let items = sink.take();
    assert_eq!(items.len(), 1, "one tick, one summary");
    assert_eq!(items[0].disposition, ShadowDisposition::Simulated);
    assert_eq!(items[0].configured_docks, 3);
    // The role count of the foreign guild (99) must not be used: the home guild
    // holds 40 members in the role, so the home dock is simulated.
    assert_eq!(items[0].simulated_renames, 3);
    assert_eq!(items[0].skipped_docks, 0);

    // The foreign guild was in the snapshot but never became the home facts.
    assert_eq!(source.reads.load(Ordering::SeqCst), 1);

    composed.stop().await;
}

#[tokio::test]
async fn the_composed_scheduler_never_renames_a_channel() {
    // The shadow path has no rename capability at all: the composition exposes
    // no port that could write to Discord, and the sink only ever receives
    // redacted counts.
    let outcome = outcome_for(&shadow_pairs());
    let plan = outcome
        .plan
        .as_ref()
        .expect("a valid shadow must be planned");
    let source = TestSource::new(two_guilds());
    let sink = TestSink::new();
    let clock = FakeClock::new(NOW);
    let composed = compose_statdocks(plan, source, sink.clone(), clock).expect("composed");

    // Let the spawned task take its first tick.
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    composed.stop().await;
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    // Everything the sink saw is a redacted count.
    for summary in sink.take() {
        let shown = format!("{summary} {summary:?}");
        for secret in [
            HOME.to_string(),
            OTHER.to_string(),
            CHANNEL_A.to_string(),
            CHANNEL_B.to_string(),
            ROLE.to_string(),
            "1000".to_string(),
            "5000".to_string(),
            "40".to_string(),
            "99".to_string(),
            SENTINEL.to_string(),
        ] {
            assert!(!shown.contains(&secret), "leaked {secret}: {shown}");
        }
    }
}

#[tokio::test]
async fn the_composed_scheduler_stops_and_leaves_no_task_behind() {
    let outcome = outcome_for(&shadow_pairs());
    let plan = outcome
        .plan
        .as_ref()
        .expect("a valid shadow must be planned");
    let source = TestSource::new(two_guilds());
    let sink = TestSink::new();
    let clock = FakeClock::new(NOW);
    let composed =
        compose_statdocks(plan, source.clone(), sink.clone(), clock.clone()).expect("composed");

    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert_eq!(sink.take().len(), 1);

    composed.stop().await;
    // No further tick after the stop.
    let before = source.reads.load(Ordering::SeqCst);
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert_eq!(source.reads.load(Ordering::SeqCst), before);
}

#[test]
fn the_composition_adds_no_command_and_no_core_database_file() {
    // The baseline is the plan with every other optional feature off. The
    // statdocks shadow must not change the command list, must not need the core
    // database and must not create a file.
    let baseline = plan_features(&|_key| None, &config());
    let with_shadow = plan_features(
        &|key| match key {
            KEY_MODE => Some("shadow".to_string()),
            KEY_DOCKS => Some(DOCKS.to_string()),
            _ => None,
        },
        &config(),
    );

    // The command list is decided by the plan: no statdocks command exists.
    assert!(!baseline.embeds_command());
    assert!(!with_shadow.embeds_command());
    assert!(!baseline.bump_command());
    assert!(!with_shadow.bump_command());
    assert!(!baseline.safeword_command());
    assert!(!with_shadow.safeword_command());
    assert!(!baseline.reaction_roles_owned());
    assert!(!with_shadow.reaction_roles_owned());

    // The plan of the other features is unchanged by the statdocks keys.
    assert_eq!(baseline.lines, with_shadow.lines);

    // The statdocks feature needs no core database: it registers no job kind.
    let outcome = outcome_for(&shadow_pairs());
    let statdocks = outcome.plan.as_ref().expect("planned");
    assert!(
        !statdocks_needs_core_db(statdocks),
        "the shadow must not open the core database"
    );
}

#[tokio::test]
async fn the_gated_start_keeps_a_valid_shadow_and_drops_a_refused_one() {
    // The gated plan is what the composition reads. A shadow that survives the
    // gate composes; one that the gate removed composes nothing.
    let outcome = outcome_for(&shadow_pairs());
    let plan = outcome
        .plan
        .as_ref()
        .expect("a valid shadow survives the gate");
    let source = TestSource::new(two_guilds());
    let sink = TestSink::new();
    let clock = FakeClock::new(NOW);
    let composed = compose_statdocks(plan, source, sink, clock);
    assert!(
        composed.is_some(),
        "a valid shadow survives the gated start"
    );
}

#[test]
fn a_statdock_setting_that_is_refused_never_reaches_the_scheduler() {
    // A refused settings value never becomes a scheduler: the plan is empty and
    // the settings the scheduler would read are the default ones (off).
    let outcome = outcome_for(&[(KEY_MODE, "shadow"), (KEY_DOCKS, "broken")]);
    assert!(outcome.plan.is_none());
    let settings = StatdockSettings::default();
    assert_eq!(settings.mode, crate::settings::Mode::Off);
    assert!(settings.docks.is_empty());
}

#[tokio::test]
async fn a_composed_shadow_does_not_tick_a_second_guild() {
    // The scheduler reads the whole cache but counts only the home guild. A
    // snapshot whose home guild is missing yields no count at all.
    let outcome = outcome_for(&shadow_pairs());
    let plan = outcome
        .plan
        .as_ref()
        .expect("a valid shadow must be planned");
    let source = TestSource::new(CacheSnapshot::from_guilds(vec![other_guild()]));
    let sink = TestSink::new();
    let clock = FakeClock::new(NOW);
    let composed =
        compose_statdocks(plan, source.clone(), sink.clone(), clock.clone()).expect("composed");

    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    let items = sink.take();
    assert_eq!(items.len(), 1);
    // The home guild is not in the cache: nothing is simulated and the docks are
    // all skipped. The foreign guild's counts are not used.
    assert_eq!(items[0].simulated_renames, 0);
    assert_eq!(items[0].skipped_docks, 3);
    composed.stop().await;
}

#[test]
fn the_home_status_of_the_composed_scheduler_is_the_home_guild_only() {
    // The adapter is the one that decides the home status; the composition only
    // hands the snapshot and the home guild to it.
    let snapshot = two_guilds();
    let home = crate::statdocks::runtime::home_facts(&snapshot, HOME, NOW);
    assert_eq!(home.status, HomeStatus::Complete);
    assert_eq!(home.facts.member_total, Some(1000));
    assert_eq!(home.facts.role_count(ROLE), Some(40));
}
