//! W8-LG-B: composing the logger routing observer in shadow mode.
//!
//! The composition rules come from the card's `composition_tests` default:
//! absent / off / typo -> no observer and no task; a bad active setting or a
//! missing guild -> off with a stable key and code and without the value;
//! `live` -> refused; only a valid home shadow is composed.
//!
//! What these tests do NOT cover: the gated start itself. The observer is
//! composed from the plan in `main`, not from a `FeaturePlan`, so
//! `start_gated` never clears it. That is deliberate: the observer reads the
//! cache only and needs no Discord permission, so the gate has nothing to
//! clear. The routing-seam tests in `src/main.rs` drive the production seam.
//!
//! The observer has NO sender: it counts decisions and holds no writer, no
//! HTTP client, no serenity type and no database handle, so it can never post
//! to Discord and can never write to SQLite.
//!
//! Everything here is offline and synthetic: no Discord, no network, no
//! database, no real configuration file and no real id.

use super::*;
use crate::app_config::keys::KNOWN_KEYS;
use crate::log_routing::events::{EventFacts, EventKind, EventProof, MapOutcome};
use crate::log_routing::policy::{
    Context, DropReason, LogEvent, RouteSettings, Tri, KEY_DEFAULT_CHANNEL_ID, KEY_DISABLED_EVENTS,
    KEY_IGNORE_BOTS, KEY_IGNORE_CHANNEL_IDS, KEY_IGNORE_ROLE_IDS, KEY_IGNORE_USER_IDS, KEY_MODE,
    KEY_PRESET, KEY_ROUTES,
};
use crate::log_routing::shadow::ShadowCounter;
use crate::settings::Mode;

// Clearly synthetic ids. They are not real Discord ids.
const HOME: u64 = 791_001;
const CHANNEL: u64 = 791_010;
const CATEGORY: u64 = 791_020;
const ACTOR: u64 = 791_030;
const ROLE: u64 = 791_040;
const DESTINATION: u64 = 791_900;

const NOW: i64 = 1_800_000_000;

const SENTINEL: &str = "SENTINEL-LOG-ROUTING-VALUE-NEVER-PRINTED";

fn config() -> Config {
    Config {
        discord_token: "synthetic-token".into(),
        log_channel_id: 791_900,
        age_role_1: 1,
        age_role_2: 2,
        reaction_role_db_path: "reaction-test.sqlite".into(),
        staff_role_id: Some(791_031),
        tickets: None,
        ticket_archive_retention: crate::tickets::retention::RetentionPolicy::Disabled,
        ticket_privacy_lockdown: false,
        core_db_path: Some("core-test.sqlite".into()),
        guild_id: Some(HOME),
        staff_alert_channel_id: Some(791_301),
        log_excluded_channel_ids: vec![],
        log_excluded_category_ids: vec![],
        protected_role_ids: vec![],
        invalid_core_keys: vec![],
    }
}

/// The log-routing outcome of a configuration that names the given settings.
fn outcome_for(pairs: &[(&str, &str)]) -> LogRoutingOutcome {
    let owned: Vec<(String, String)> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    plan_log_routing(
        &|key| owned.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()),
        &config(),
    )
}

/// A valid shadow configuration: the mode plus a default destination.
fn shadow_pairs() -> Vec<(&'static str, &'static str)> {
    vec![(KEY_MODE, "shadow"), (KEY_DEFAULT_CHANNEL_ID, "791900")]
}

/// A mapped member-ban fixture with the given ids.
fn ban_facts(
    guild_is_home: Tri,
    source_channel: Option<u64>,
    category: Option<u64>,
    actor: Option<u64>,
    actor_roles: Vec<u64>,
    actor_is_bot: Tri,
    private_source: Tri,
) -> EventFacts {
    EventFacts {
        kind: EventKind::MemberBanned,
        guild_is_home,
        source_channel,
        category,
        actor,
        actor_roles,
        actor_is_bot,
        private_source,
        message_count: None,
        proof: EventProof::MemberBan,
    }
}

/// The allowed fixture: a home-guild moderation action with a known channel,
/// category, actor and role.
fn allowed_facts() -> EventFacts {
    ban_facts(
        Tri::Yes,
        Some(CHANNEL),
        Some(CATEGORY),
        Some(ACTOR),
        vec![ROLE],
        Tri::No,
        Tri::No,
    )
}

// ---------------------------------------------------------------------------
// The planning rules.
// ---------------------------------------------------------------------------

// 1. The mode key absent, blank or `off`: the feature is absent and says
//    nothing at all.
#[test]
fn absent_and_off_leave_the_observer_absent_and_silent() {
    for pairs in [
        vec![],
        vec![(KEY_MODE, "")],
        vec![(KEY_MODE, "   ")],
        vec![(KEY_MODE, "off")],
        vec![(KEY_MODE, "OFF")],
        vec![(KEY_MODE, " off ")],
    ] {
        let outcome = outcome_for(&pairs);
        assert!(outcome.plan.is_none(), "{pairs:?} must leave no plan");
        assert!(
            outcome.lines.is_empty(),
            "{pairs:?} must stay silent, got {:?}",
            outcome.lines
        );
    }
}

// 1b. A word that is not a mode leaves no plan either, and says why.
#[test]
fn a_typo_leaves_no_plan() {
    for word in ["shadw", "SHADOWISH", "shadowed", "on"] {
        let outcome = outcome_for(&[(KEY_MODE, word)]);
        assert!(outcome.plan.is_none(), "{word} must leave no plan");
        assert_eq!(outcome.lines.len(), 1, "{word} must say exactly one thing");
    }
}

// 2. A typo is reported with the key and a stable code, never the value.
#[test]
fn a_typo_names_the_key_and_a_stable_code_and_never_the_value() {
    let outcome = outcome_for(&[(KEY_MODE, "shadw")]);
    assert_eq!(
        outcome.lines,
        vec!["Feature log_routing stays off: LOGROUTE_MODE: invalid_setting.".to_string()]
    );
    let shown = outcome.lines.join(" ");
    assert!(!shown.contains("shadw"), "the value leaked: {shown}");
    assert!(
        shown.contains("LOGROUTE_MODE"),
        "the key is missing: {shown}"
    );
    assert!(
        shown.contains("invalid_setting"),
        "the code is missing: {shown}"
    );
}

// 3. `live` is refused with a stable code, never with the value.
#[test]
fn live_is_refused_with_a_stable_code() {
    let outcome = outcome_for(&[(KEY_MODE, "live")]);
    assert!(outcome.plan.is_none());
    assert_eq!(
        outcome.lines,
        vec![
            "Feature log_routing stays off: setting refused (LOGROUTE_MODE: mode_not_supported)."
                .to_string()
        ]
    );
    assert!(!outcome.lines.join(" ").contains("live"));
}

// 4. A bad active setting: the key and the stable code of the policy, never
//    the value.
#[test]
fn a_bad_active_setting_is_off_with_a_stable_key_and_code() {
    let outcome = outcome_for(&[(KEY_MODE, "shadow"), (KEY_PRESET, "nope")]);
    assert!(outcome.plan.is_none());
    assert_eq!(outcome.lines.len(), 1);
    let shown = outcome.lines.join(" ");
    assert!(
        shown.contains("LOGROUTE_PRESET"),
        "the key is missing: {shown}"
    );
    assert!(shown.contains("invalid"), "the code is missing: {shown}");
    assert!(!shown.contains("nope"), "the value leaked: {shown}");
}

// 5. A missing home guild: off with a stable code.
#[test]
fn a_missing_home_guild_is_off_with_a_stable_code() {
    let mut cfg = config();
    cfg.guild_id = None;
    let outcome = plan_log_routing(
        &|key| match key {
            KEY_MODE => Some("shadow".to_string()),
            KEY_DEFAULT_CHANNEL_ID => Some("791900".to_string()),
            _ => None,
        },
        &cfg,
    );
    assert!(outcome.plan.is_none());
    assert_eq!(
        outcome.lines,
        vec!["Feature log_routing stays off: home guild missing (home_guild_missing).".to_string()]
    );
}

// 6. A valid home shadow is planned, and the plan names the home guild.
#[test]
fn a_valid_home_shadow_is_planned() {
    let outcome = outcome_for(&shadow_pairs());
    let plan = outcome.plan.as_ref().expect("a valid shadow is planned");
    assert_eq!(plan.home_guild, HOME);
    assert_eq!(plan.settings.mode(), Mode::Shadow);
    assert_eq!(plan.settings.default_channel_id(), Some(DESTINATION));
    assert_eq!(
        outcome.lines,
        vec!["Feature log_routing planned: mode=shadow.".to_string()]
    );
}

// 7. Every key the observer reads is registered.
#[test]
fn every_key_the_observer_reads_is_registered() {
    for key in [
        KEY_MODE,
        KEY_DEFAULT_CHANNEL_ID,
        KEY_PRESET,
        KEY_ROUTES,
        KEY_DISABLED_EVENTS,
        KEY_IGNORE_CHANNEL_IDS,
        KEY_IGNORE_ROLE_IDS,
        KEY_IGNORE_USER_IDS,
        KEY_IGNORE_BOTS,
    ] {
        assert!(KNOWN_KEYS.contains(&key), "the key {key} is not registered");
    }
}

// ---------------------------------------------------------------------------
// The composition.
// ---------------------------------------------------------------------------

// 8. Only a shadow composes an observer; nothing else does.
#[test]
fn only_a_shadow_composes_an_observer() {
    let outcome = outcome_for(&shadow_pairs());
    let plan = outcome.plan.as_ref().expect("planned");
    let composed = compose_log_routing(plan);
    assert!(composed.is_some(), "a valid shadow composes");

    // A plan whose mode is not shadow composes nothing.
    let mut off_plan = plan.clone();
    off_plan.settings = RouteSettings::from_lookup(|key| match key {
        KEY_MODE => Some("off".to_string()),
        KEY_DEFAULT_CHANNEL_ID => Some("791900".to_string()),
        _ => None,
    })
    .expect("valid settings");
    assert!(compose_log_routing(&off_plan).is_none());

    let mut live_plan = plan.clone();
    live_plan.settings = RouteSettings::from_lookup(|key| match key {
        KEY_MODE => Some("live".to_string()),
        KEY_DEFAULT_CHANNEL_ID => Some("791900".to_string()),
        _ => None,
    })
    .expect("valid settings");
    assert!(compose_log_routing(&live_plan).is_none());
}

/// The settings of a mode, with a usable default destination.
fn settings_for(mode: &str) -> RouteSettings {
    RouteSettings::from_lookup(|key| match key {
        KEY_MODE => Some(mode.to_string()),
        KEY_DEFAULT_CHANNEL_ID => Some("791900".to_string()),
        _ => None,
    })
    .expect("valid settings")
}

// 9. The composed observer observes nothing and emits nothing outside shadow.
#[test]
fn the_observer_is_inert_outside_shadow_mode() {
    for mode in ["off", "live"] {
        let observer = LogRoutingObserver::new(settings_for(mode), HOME);
        assert!(!observer.is_active(), "{mode} must not be active");
        observer.observe(&allowed_facts());
        assert_eq!(observer.counts().total(), 0, "{mode} counted something");
        assert!(observer.aggregate(NOW).is_none(), "{mode} emitted");
    }
}

// 10. The allowed fixture is observed once, as a would-send.
#[test]
fn the_allowed_fixture_is_observed_once() {
    let outcome = outcome_for(&shadow_pairs());
    let plan = outcome.plan.as_ref().expect("planned");
    let composed = compose_log_routing(plan).expect("composed");
    let observer = composed.observer();
    assert!(observer.is_active());

    observer.observe(&allowed_facts());
    assert_eq!(observer.counts().would_send(), 1);
    assert_eq!(observer.counts().total(), 1);

    // A second observation of the same event is a second observation: the
    // observer counts, it does not deduplicate.
    observer.observe(&allowed_facts());
    assert_eq!(observer.counts().would_send(), 2);
}

// 11. A DM, a foreign guild and an excluded channel are denied, each under
//     its own stable drop reason.
#[test]
fn a_dm_a_foreign_guild_and_an_excluded_channel_are_denied() {
    let outcome = outcome_for(&shadow_pairs());
    let plan = outcome.plan.as_ref().expect("planned");
    let composed = compose_log_routing(plan).expect("composed");
    let observer = composed.observer();

    // A DM: the source is private even when the guild is the home one.
    observer.observe(&ban_facts(
        Tri::Yes,
        None,
        None,
        Some(ACTOR),
        vec![],
        Tri::No,
        Tri::Yes,
    ));
    // A foreign guild.
    observer.observe(&ban_facts(
        Tri::No,
        Some(CHANNEL),
        Some(CATEGORY),
        Some(ACTOR),
        vec![],
        Tri::No,
        Tri::No,
    ));
    // An excluded channel.
    let mut excluded_pairs = shadow_pairs();
    excluded_pairs.push((KEY_IGNORE_CHANNEL_IDS, "791010"));
    let excluded_outcome = outcome_for(&excluded_pairs);
    let excluded_plan = excluded_outcome.plan.as_ref().expect("planned");
    let excluded = compose_log_routing(excluded_plan).expect("composed");
    excluded.observer().observe(&allowed_facts());

    assert_eq!(observer.counts().dropped(DropReason::PrivateSource), 1);
    assert_eq!(observer.counts().dropped(DropReason::ForeignGuild), 1);
    assert_eq!(
        excluded
            .observer()
            .counts()
            .dropped(DropReason::IgnoredChannel),
        1
    );
    assert_eq!(excluded.observer().counts().would_send(), 0);
    // The DM and the foreign guild were not sent.
    assert_eq!(observer.counts().would_send(), 0);
    assert_eq!(observer.counts().total(), 2);
}

// 12. The observer owns NO sender: it has no writer, no HTTP client, no
//     serenity type and no database handle, and it leaks no id, name or
//     content.
#[test]
fn the_observer_has_no_sender_and_leaks_nothing() {
    let outcome = outcome_for(&shadow_pairs());
    let plan = outcome.plan.as_ref().expect("planned");
    let composed = compose_log_routing(plan).expect("composed");
    let observer = composed.observer();
    observer.observe(&allowed_facts());

    let rendered = format!("{observer:?} {observer}");
    for secret in [
        HOME.to_string(),
        CHANNEL.to_string(),
        CATEGORY.to_string(),
        ACTOR.to_string(),
        ROLE.to_string(),
        DESTINATION.to_string(),
        SENTINEL.to_string(),
    ] {
        assert!(!rendered.contains(&secret), "leaked {secret}: {rendered}");
    }
}

// 13. The aggregate comes out of the counter, one per hour, and carries only
//     counts and stable codes.
#[test]
fn the_aggregate_is_emitted_once_per_hour() {
    let outcome = outcome_for(&shadow_pairs());
    let plan = outcome.plan.as_ref().expect("planned");
    let composed = compose_log_routing(plan).expect("composed");
    let observer = composed.observer();
    observer.observe(&allowed_facts());

    // The first call opens the window.
    assert!(observer.aggregate(NOW).is_none());
    // The same hour reports nothing.
    assert!(observer.aggregate(NOW + 60).is_none());
    // The next hour reports the hour that ended.
    let aggregate = observer
        .aggregate(NOW + 3600)
        .expect("the aggregate of the hour that ended");
    assert_eq!(aggregate.counts.would_send(), 1);
    assert_eq!(
        aggregate.keys(),
        vec!["hour".to_string(), "would_send".to_string()]
    );
    let shown = format!("{aggregate}");
    assert!(!shown.contains(&CHANNEL.to_string()), "leaked: {shown}");
    assert!(!shown.contains(&ACTOR.to_string()), "leaked: {shown}");
}

// ---------------------------------------------------------------------------
// The baseline comparison.
// ---------------------------------------------------------------------------

// 14. Compared to the baseline (every other optional feature off), the shadow
//     changes no command, adds no job kind and needs no core database file.
#[test]
fn the_shadow_adds_no_command_and_no_core_database_file() {
    let baseline = plan_features(&|_key| None, &config());
    let with_shadow = plan_features(
        &|key| match key {
            KEY_MODE => Some("shadow".to_string()),
            KEY_DEFAULT_CHANNEL_ID => Some("791900".to_string()),
            _ => None,
        },
        &config(),
    );

    assert!(!baseline.embeds_command());
    assert!(!with_shadow.embeds_command());
    assert!(!baseline.bump_command());
    assert!(!with_shadow.bump_command());
    assert!(!baseline.safeword_command());
    assert!(!with_shadow.safeword_command());
    assert!(!baseline.reaction_roles_owned());
    assert!(!with_shadow.reaction_roles_owned());

    // The plan of the other features is unchanged by the log-routing keys: the
    // only line the shadow adds is its own plan line.
    let other_lines = |lines: &[String]| -> Vec<String> {
        lines
            .iter()
            .filter(|line| !line.starts_with("Feature log_routing"))
            .cloned()
            .collect()
    };
    assert_eq!(
        other_lines(&baseline.lines),
        other_lines(&with_shadow.lines)
    );
    assert!(
        baseline.lines.is_empty(),
        "the baseline must say nothing at all: {:?}",
        baseline.lines
    );
    assert_eq!(
        with_shadow.lines,
        vec!["Feature log_routing planned: mode=shadow.".to_string()]
    );

    // The observer needs no core database: it registers no job kind.
    let outcome = outcome_for(&shadow_pairs());
    let routing = outcome.plan.as_ref().expect("planned");
    assert!(
        !log_routing_needs_core_db(routing),
        "the shadow must not open the core database"
    );
}

// 15. A refused setting never reaches the observer: the plan is empty and the
//     settings the observer would read are the default ones (off).
#[test]
fn a_refused_setting_never_reaches_the_observer() {
    let outcome = outcome_for(&[(KEY_MODE, "shadow"), (KEY_PRESET, "broken")]);
    assert!(outcome.plan.is_none());
    let settings = RouteSettings::default();
    assert_eq!(settings.mode(), Mode::Off);
}

// 16. The observer counts what the policy decided: the count of a decision
//     comes from `policy::decide`, not from the observer's own judgement.
#[test]
fn the_observer_counts_the_policy_decision() {
    let outcome = outcome_for(&shadow_pairs());
    let plan = outcome.plan.as_ref().expect("planned");
    let composed = compose_log_routing(plan).expect("composed");
    let observer = composed.observer();

    let facts = allowed_facts();
    let mapped = crate::log_routing::events::map(&facts);
    let MapOutcome::Mapped { event, context } = mapped else {
        panic!("the fixture must map");
    };
    let decision = crate::log_routing::policy::decide(&plan.settings, event, &context);
    assert!(matches!(
        decision,
        crate::log_routing::policy::Decision::Send { .. }
    ));

    observer.observe(&facts);
    assert_eq!(observer.counts().would_send(), 1);
    assert_eq!(observer.counts().total(), 1);
}

// 17. The counter behind the observer is the landed one: the observer adds no
//     counting of its own.
#[test]
fn the_observer_wraps_the_landed_shadow_counter() {
    let mut counter = ShadowCounter::new(Mode::Shadow);
    counter.observe(crate::log_routing::policy::Decision::Drop(
        DropReason::ForeignGuild,
    ));
    assert_eq!(counter.counts().dropped(DropReason::ForeignGuild), 1);

    // The observer's own counter behaves the same way.
    let observer = LogRoutingObserver::new(settings_for("shadow"), HOME);
    observer.observe(&ban_facts(
        Tri::No,
        Some(CHANNEL),
        Some(CATEGORY),
        Some(ACTOR),
        vec![],
        Tri::No,
        Tri::No,
    ));
    assert_eq!(observer.counts().dropped(DropReason::ForeignGuild), 1);
}

// 18. The context the policy needs is the mapped one: the observer does not
//     build a context of its own.
#[test]
fn the_mapped_context_carries_the_facts() {
    let facts = allowed_facts();
    let mapped = crate::log_routing::events::map(&facts);
    let MapOutcome::Mapped { event, context } = mapped else {
        panic!("the fixture must map");
    };
    assert_eq!(event, LogEvent::MemberBan);
    let Context {
        guild_is_home,
        source_channel,
        category,
        actor,
        actor_roles,
        actor_is_bot,
        private_source,
    } = context;
    assert_eq!(guild_is_home, Tri::Yes);
    assert_eq!(source_channel, Some(CHANNEL));
    assert_eq!(category, Some(CATEGORY));
    assert_eq!(actor, Some(ACTOR));
    assert_eq!(actor_roles, &[ROLE]);
    assert_eq!(actor_is_bot, Tri::No);
    assert_eq!(private_source, Tri::No);
}

// 19. A bulk delete carries the count of the messages it removed. The mapper
//     refuses a bulk delete whose count contradicts its proof, so a reader
//     that reports one would make every bulk delete unprovable.
#[test]
fn a_bulk_delete_reports_the_count_of_the_messages_it_removed() {
    let event = serenity::FullEvent::MessageDeleteBulk {
        channel_id: serenity::ChannelId::new(CHANNEL),
        multiple_deleted_messages_ids: vec![
            serenity::MessageId::new(791_051),
            serenity::MessageId::new(791_052),
            serenity::MessageId::new(791_053),
        ],
        guild_id: Some(serenity::GuildId::new(HOME)),
    };
    let facts = read_log_routing_facts(&event, &serenity::Cache::new());
    assert_eq!(
        facts.message_count,
        Some(3),
        "the reader must report the real count of a bulk delete"
    );

    // The count is what makes the kind provable: with the real count the
    // mapper proves a bulk delete instead of refusing it.
    let built = log_routing_facts(&event, &facts, HOME);
    let mapped = crate::log_routing::events::map(&built);
    let MapOutcome::Mapped { event, .. } = mapped else {
        panic!("a bulk delete with its real count must map");
    };
    assert_eq!(event, LogEvent::MessageBulkDelete);
}
