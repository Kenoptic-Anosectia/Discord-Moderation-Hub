//! W8-VR-B: composing the voice-room SHADOW runtime into the startup plan.
//!
//! The composition rules are the card's `composition_tests` default, applied to `VC_MODE`:
//! absent / off / typo -> nothing built and nothing said (a typo names the key and a stable
//! code); a bad active setting, an unset home guild, hub or category -> off with a stable key
//! and code and without the value; `live` -> refused; only a valid home shadow is planned.
//!
//! On top of that the voice-room feature asks the startup preflight: a request is made for
//! `Feature::VoiceRooms`, and an absent verdict or a verdict that is not `ready` drops ONLY the
//! voice-room feature, never another one.
//!
//! The shadow is driven through the real registry (`Features::start` and `Features::dispatch`)
//! with recording room ports: a hub join of a home-guild human raises the shadow tally; a join
//! in another guild, by a bot, by a user the update does not describe, or by this bot itself
//! does not. In every case the ports see no call at all (no create, move, rename, delete,
//! category read, occupancy read or alert), no database file is opened, no job runner is
//! started and no job kind is registered.
//!
//! What these tests do NOT cover: a real serenity gateway event. The events are built from the
//! same JSON the gateway delivers, and the dispatch is the production `Features::dispatch`,
//! but no Discord connection is made. The production ports (`SerenityRoomPorts`) have never met
//! Discord and the shadow never calls them.
//!
//! Everything here is offline and synthetic: no Discord, no network, no real configuration
//! file, no real id and no existing database.

use super::*;
use crate::app_config::keys::KNOWN_KEYS;
use crate::preflight_wiring::fakes::{FakeFacts, FakeRoles};
use crate::voice_rooms::config as vc;
use crate::voice_rooms::policy::RoomOverwrite;
use crate::voice_rooms::runtime::{
    AlertCode, CreateRoomRequest, Occupancy, PortError, RoomPorts, StaffAlerter,
};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

// Clearly synthetic ids. They are not real Discord ids.
const HOME: u64 = 792_001;
const FOREIGN: u64 = 792_002;
const HUB: u64 = 792_010;
const LOBBY: u64 = 792_011;
const CATEGORY: u64 = 792_020;
const USER: u64 = 792_030;
const OTHER_USER: u64 = 792_031;
const OWN_BOT: u64 = 792_032;
const BOT_USER: u64 = 792_033;
const ALERT_CHANNEL: u64 = 792_301;
const FLASH_CHANNEL: u64 = 792_501;
const FLASH_ROLE: u64 = 792_502;
const BUMP_CHANNEL: u64 = 792_503;
const BUMP_ROLE: u64 = 792_504;
const BUMP_BOT: u64 = 792_505;

const NOW: i64 = 1_800_000_000;
const SENTINEL: &str = "SENTINEL-VOICE-ROOMS-VALUE-NEVER-PRINTED";

/// Every id of the fixture: none may reach a start-up line, a tally or a `Debug` form.
const ALL_IDS: [u64; 15] = [
    HOME,
    FOREIGN,
    HUB,
    LOBBY,
    CATEGORY,
    USER,
    OTHER_USER,
    OWN_BOT,
    BOT_USER,
    ALERT_CHANNEL,
    FLASH_CHANNEL,
    FLASH_ROLE,
    BUMP_CHANNEL,
    BUMP_ROLE,
    BUMP_BOT,
];

fn config_for(guild: Option<u64>, invalid: Vec<&'static str>) -> Config {
    Config {
        discord_token: "synthetic-token".into(),
        log_channel_id: 792_900,
        age_role_1: 1,
        age_role_2: 2,
        reaction_role_db_path: "reaction-test.sqlite".into(),
        staff_role_id: Some(792_040),
        tickets: None,
        ticket_archive_retention: crate::tickets::retention::RetentionPolicy::Disabled,
        ticket_privacy_lockdown: false,
        core_db_path: Some("core-test.sqlite".into()),
        guild_id: guild,
        staff_alert_channel_id: Some(ALERT_CHANNEL),
        log_excluded_channel_ids: vec![],
        log_excluded_category_ids: vec![],
        protected_role_ids: vec![],
        invalid_core_keys: invalid,
    }
}

fn config() -> Config {
    config_for(Some(HOME), vec![])
}

fn lookup_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let owned: Vec<(String, String)> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    move |key| {
        owned
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    }
}

fn outcome_with(pairs: &[(&str, &str)], config: &Config) -> VoiceRoomsOutcome {
    plan_voice_rooms(&lookup_of(pairs), config)
}

fn outcome_for(pairs: &[(&str, &str)]) -> VoiceRoomsOutcome {
    outcome_with(pairs, &config())
}

/// A valid shadow configuration: the mode, one hub and the category.
fn shadow_pairs() -> Vec<(&'static str, &'static str)> {
    vec![
        (vc::KEY_MODE, "shadow"),
        (vc::KEY_HUB_CHANNEL_IDS, "792010"),
        (vc::KEY_CATEGORY_ID, "792020"),
    ]
}

fn plan_for(pairs: &[(&str, &str)]) -> FeaturePlan {
    plan_features(&lookup_of(pairs), &config())
}

fn valid_plan() -> VoiceRoomsPlan {
    outcome_for(&shadow_pairs())
        .plan
        .expect("a valid shadow is planned")
}

fn text(lines: &[String]) -> String {
    lines.join("\n")
}

fn assert_no_ids(shown: &str) {
    for id in ALL_IDS {
        assert!(!shown.contains(&id.to_string()), "leaked {id}: {shown}");
    }
    assert!(!shown.contains(SENTINEL), "leaked the value: {shown}");
}

// ---------------------------------------------------------------------------
// The plan.
// ---------------------------------------------------------------------------

// 1. The mode key absent, blank or `off`: the feature is absent and says nothing at all, even
//    when the other keys are unusable.
#[test]
fn an_absent_or_off_mode_plans_nothing_and_says_nothing() {
    for pairs in [
        vec![],
        vec![(vc::KEY_MODE, "")],
        vec![(vc::KEY_MODE, "   ")],
        vec![(vc::KEY_MODE, "off")],
        vec![(vc::KEY_MODE, "OFF")],
        vec![(vc::KEY_MODE, " off ")],
        vec![(vc::KEY_MODE, "off"), (vc::KEY_HUB_CHANNEL_IDS, SENTINEL)],
        vec![
            (vc::KEY_HUB_CHANNEL_IDS, "792010"),
            (vc::KEY_CATEGORY_ID, "792020"),
        ],
    ] {
        let outcome = outcome_for(&pairs);
        assert!(outcome.plan.is_none(), "{pairs:?} must leave no plan");
        assert!(outcome.lines.is_empty(), "{pairs:?}: {:?}", outcome.lines);
        let planned = plan_for(&pairs);
        assert!(planned.voice_rooms.is_none(), "{pairs:?}");
        assert!(
            !planned.lines.iter().any(|l| l.contains("voice_rooms")),
            "{pairs:?}: {:?}",
            planned.lines
        );
    }
}

// 2. A word that is not a mode: off, one line that names the key and a stable code, never the
//    word.
#[test]
fn a_mode_typo_names_the_key_and_a_stable_code_and_never_the_word() {
    for word in ["shadwo", "on", "true", "1", SENTINEL] {
        let mut pairs = shadow_pairs();
        pairs[0] = (vc::KEY_MODE, word);
        let outcome = outcome_for(&pairs);
        assert!(outcome.plan.is_none(), "{word}");
        assert_eq!(
            outcome.lines,
            vec!["Feature voice_rooms stays off: VC_MODE: invalid_setting.".to_string()],
            "{word}"
        );
        assert_no_ids(&text(&outcome.lines));
    }
}

// 3. `live` stays refused, exactly as today: no plan, one stable code, no value. The refusal
//    holds through the whole plan too.
#[test]
fn live_is_refused_with_a_stable_code_and_plans_nothing() {
    for word in ["live", "LIVE", " live "] {
        let mut pairs = shadow_pairs();
        pairs[0] = (vc::KEY_MODE, word);
        let outcome = outcome_for(&pairs);
        assert!(outcome.plan.is_none(), "{word}");
        assert_eq!(
            outcome.lines,
            vec![
                "Feature voice_rooms stays off: setting refused (VC_MODE: mode_not_supported)."
                    .to_string()
            ],
            "{word}"
        );
        let planned = plan_for(&pairs);
        assert!(planned.voice_rooms.is_none(), "{word}");
        assert!(preflight_requests(&planned).is_empty(), "{word}");
    }
}

// 4. No usable home guild: off with the stable `home_guild_missing` code.
#[test]
fn an_unset_or_unusable_home_guild_keeps_the_feature_off_with_a_stable_code() {
    for config in [
        config_for(None, vec![]),
        config_for(Some(0), vec![]),
        config_for(Some(HOME), vec![crate::config::GUILD_ID_KEY]),
    ] {
        let outcome = outcome_with(&shadow_pairs(), &config);
        assert!(outcome.plan.is_none());
        assert_eq!(
            outcome.lines,
            vec![
                "Feature voice_rooms stays off: home guild missing (home_guild_missing)."
                    .to_string()
            ]
        );
        let planned = plan_features(&lookup_of(&shadow_pairs()), &config);
        assert!(planned.voice_rooms.is_none());
        assert!(preflight_requests(&planned).is_empty());
    }
}

// 5. A refused setting: off, one line naming the key and a stable code, never the value.
#[test]
fn a_bad_key_value_keeps_the_feature_off_with_the_key_and_a_code_but_not_the_value() {
    for (key, value, code) in [
        (vc::KEY_HUB_CHANNEL_IDS, SENTINEL, "invalid_setting"),
        (vc::KEY_CATEGORY_ID, SENTINEL, "invalid_setting"),
        (vc::KEY_CATEGORY_ID, "792020,792021", "invalid_setting"),
        (vc::KEY_CREATE_COOLDOWN_SECS, SENTINEL, "invalid_setting"),
        (vc::KEY_CREATE_COOLDOWN_SECS, "86401", "out_of_range"),
        (vc::KEY_MAX_ROOMS, "0", "out_of_range"),
        (vc::KEY_MAX_ROOMS, "501", "out_of_range"),
        (vc::KEY_EMPTY_GRACE_SECS, SENTINEL, "invalid_setting"),
        (vc::KEY_EMPTY_GRACE_SECS, "3601", "out_of_range"),
    ] {
        let mut pairs = shadow_pairs();
        pairs.push((key, value));
        let outcome = outcome_for(&pairs);
        assert!(outcome.plan.is_none(), "{key}={value}");
        assert_eq!(
            outcome.lines,
            vec![format!(
                "Feature voice_rooms stays off: setting refused ({key}: {code})."
            )],
            "{key}={value}"
        );
        assert_no_ids(&text(&outcome.lines));
        let planned = plan_for(&pairs);
        assert!(planned.voice_rooms.is_none(), "{key}={value}");
    }
}

// 6. A shadow that has nowhere to count (no category, no hub) is refused with a stable code
//    instead of being planned and doing nothing.
#[test]
fn a_shadow_without_a_category_or_a_hub_is_refused_with_a_stable_code() {
    let no_category = [
        (vc::KEY_MODE, "shadow"),
        (vc::KEY_HUB_CHANNEL_IDS, "792010"),
    ];
    let no_hub = [(vc::KEY_MODE, "shadow"), (vc::KEY_CATEGORY_ID, "792020")];
    for (pairs, code) in [
        (&no_category[..], "category_unset"),
        (&no_hub[..], "no_hub_channel"),
        (&[(vc::KEY_MODE, "shadow")][..], "category_unset"),
    ] {
        let outcome = outcome_for(pairs);
        assert!(outcome.plan.is_none(), "{code}");
        assert_eq!(
            outcome.lines,
            vec![format!(
                "Feature voice_rooms stays off: not ready ({code})."
            )],
            "{code}"
        );
    }
}

// 7. A valid home shadow is planned, with one plan line that carries the mode word only.
#[test]
fn a_valid_home_shadow_is_planned_with_one_line() {
    let outcome = outcome_for(&shadow_pairs());
    let plan = outcome.plan.as_ref().expect("planned");
    assert_eq!(plan.home_guild, HOME);
    assert_eq!(plan.settings.mode(), Mode::Shadow);
    assert_eq!(plan.settings.hubs(), [HUB]);
    assert_eq!(plan.settings.category_id(), Some(CATEGORY));
    assert_eq!(
        outcome.lines,
        vec!["Feature voice_rooms planned: mode=shadow.".to_string()]
    );
    assert_no_ids(&text(&outcome.lines));
    // The full plan carries the same plan and the same line.
    let planned = plan_for(&shadow_pairs());
    assert_eq!(planned.voice_rooms.as_ref(), Some(plan));
    assert_eq!(
        planned.lines,
        vec!["Feature voice_rooms planned: mode=shadow.".to_string()]
    );
}

// 8. Every key the runtime reads is a registered key (the single `VC_*` family).
#[test]
fn every_key_the_runtime_reads_is_registered() {
    for key in [
        vc::KEY_MODE,
        vc::KEY_HUB_CHANNEL_IDS,
        vc::KEY_CATEGORY_ID,
        vc::KEY_CREATE_COOLDOWN_SECS,
        vc::KEY_MAX_ROOMS,
        vc::KEY_EMPTY_GRACE_SECS,
    ] {
        assert!(KNOWN_KEYS.contains(&key), "the key {key} is not registered");
        assert!(key.starts_with("VC_"), "{key} is not in the VC_ family");
    }
}

// 9. With the keys unset the whole plan is exactly what it was: the shadow adds no command, no
//    line and no other feature.
#[test]
fn the_shadow_adds_no_command_and_no_other_feature_to_the_plan() {
    let baseline = plan_features(&|_key| None, &config());
    let with_shadow = plan_for(&shadow_pairs());
    assert!(baseline.voice_rooms.is_none());
    assert!(baseline.lines.is_empty(), "{:?}", baseline.lines);
    for plan in [&baseline, &with_shadow] {
        assert!(!plan.embeds_command());
        assert!(!plan.bump_command());
        assert!(!plan.safeword_command());
        assert!(!plan.reaction_roles_owned());
        assert!(plan.flash.is_none());
        assert!(plan.welcome.is_none());
        assert!(plan.log_outbox.is_none());
    }
    assert_eq!(
        with_shadow.lines,
        vec!["Feature voice_rooms planned: mode=shadow.".to_string()]
    );
    assert!(!voice_rooms_needs_core_db(&valid_plan()));
}

// ---------------------------------------------------------------------------
// The preflight request and the gate.
// ---------------------------------------------------------------------------

// 10. A planned shadow requests the VoiceRooms preflight with its category and nothing else; no
//     plan, no request.
#[test]
fn a_planned_shadow_requests_the_voice_rooms_preflight_with_its_category() {
    let planned = plan_for(&shadow_pairs());
    let requests = preflight_requests(&planned);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].feature, preflight::Feature::VoiceRooms);
    assert_eq!(requests[0].mode, Mode::Shadow);
    assert_eq!(requests[0].category, Some(CATEGORY));
    assert!(requests[0].channels.is_empty());
    assert!(requests[0].roles.is_empty());
    // Nothing planned, nothing requested.
    assert!(preflight_requests(&plan_for(&[])).is_empty());
    let off = [(vc::KEY_MODE, "off")];
    assert!(preflight_requests(&plan_for(&off)).is_empty());
}

fn other_keys() -> Vec<(&'static str, &'static str)> {
    let mut pairs = shadow_pairs();
    pairs.extend([
        ("FLASH_MODE", "live"),
        ("FLASH_CHANNEL_IDS", "792501"),
        ("FLASH_PING_ROLE_ID", "792502"),
        ("BUMP_MODE", "shadow"),
        ("BUMP_CHANNEL_ID", "792503"),
        ("BUMP_ROLE_ID", "792504"),
        ("BUMP_BOT_ID", "792505"),
    ]);
    pairs
}

const VOICE_BITS: u64 = preflight::MANAGE_CHANNELS | preflight::MOVE_MEMBERS | preflight::CONNECT;

/// A stable refusal code and the change to the ready facts that causes it.
type Breaker = (&'static str, fn(&mut preflight::PreflightInput));
const FLASH_BITS: u64 = preflight::MANAGE_MESSAGES;
const BUMP_BITS: u64 = preflight::VIEW_CHANNEL | preflight::READ_MESSAGE_HISTORY;

/// The facts that make every requested feature ready, for the plan's own requests.
fn ready_input(plan: &FeaturePlan) -> preflight::PreflightInput {
    preflight::PreflightInput {
        features: preflight_requests(plan),
        guild_permissions: preflight::MANAGE_ROLES,
        channel_permissions: vec![
            preflight::PermissionLookup::known(FLASH_CHANNEL, FLASH_BITS),
            preflight::PermissionLookup::known(BUMP_CHANNEL, BUMP_BITS),
        ],
        category_permissions: vec![preflight::PermissionLookup::known(CATEGORY, VOICE_BITS)],
        role_facts: vec![],
        bot_top_position: None,
    }
}

fn kept(plan: &FeaturePlan) -> (bool, bool, bool) {
    (
        plan.voice_rooms.is_some(),
        plan.flash.is_some(),
        plan.bump.is_some(),
    )
}

// 11. The gate: a ready verdict keeps the shadow; an absent verdict or any verdict that is not
//     ready drops ONLY the voice-room feature, and flash and bump keep running.
#[test]
fn an_absent_or_non_ready_verdict_drops_only_the_voice_room_feature() {
    let planned = plan_for(&other_keys());
    assert_eq!(
        kept(&planned),
        (true, true, true),
        "the fixture plans all three"
    );

    // Ready: nothing is dropped.
    let gated = gate_plan(&planned, &ready_input(&planned));
    assert_eq!(kept(&gated.plan), (true, true, true), "{:?}", gated.lines);

    // Absent verdict: the preflight was never asked about the voice rooms.
    let mut absent = ready_input(&planned);
    absent
        .features
        .retain(|r| r.feature != preflight::Feature::VoiceRooms);
    let gated = gate_plan(&planned, &absent);
    assert_eq!(kept(&gated.plan), (false, true, true), "{:?}", gated.lines);
    assert!(
        text(&gated.lines)
            .contains("Feature voice_rooms stays off: preflight disabled (preflight_no_verdict)."),
        "{:?}",
        gated.lines
    );

    // Not ready, each way.
    let cases: [Breaker; 6] = [
        ("missing_manage_channels", |i| {
            i.category_permissions = vec![preflight::PermissionLookup::known(
                CATEGORY,
                VOICE_BITS & !preflight::MANAGE_CHANNELS,
            )]
        }),
        ("missing_move_members", |i| {
            i.category_permissions = vec![preflight::PermissionLookup::known(
                CATEGORY,
                VOICE_BITS & !preflight::MOVE_MEMBERS,
            )]
        }),
        ("missing_connect", |i| {
            i.category_permissions = vec![preflight::PermissionLookup::known(
                CATEGORY,
                VOICE_BITS & !preflight::CONNECT,
            )]
        }),
        ("permissions_unknown", |i| {
            i.category_permissions = vec![preflight::PermissionLookup::unknown(CATEGORY)]
        }),
        ("permissions_unknown", |i| i.category_permissions = vec![]),
        ("missing_manage_roles", |i| i.guild_permissions = 0),
    ];
    for (code, break_it) in cases {
        let mut input = ready_input(&planned);
        break_it(&mut input);
        let gated = gate_plan(&planned, &input);
        assert_eq!(kept(&gated.plan), (false, true, true), "{code}");
        let shown = text(&gated.lines);
        assert!(
            shown.contains(&format!(
                "Feature voice_rooms stays off: preflight disabled ({code})"
            )),
            "{code}: {shown}"
        );
        assert_no_ids(&shown);
    }
}

// 12. The reverse: a flash or bump that is not ready is dropped and the voice-room shadow keeps
//     running.
#[test]
fn another_feature_that_is_not_ready_never_drops_the_voice_room_feature() {
    let planned = plan_for(&other_keys());
    let mut input = ready_input(&planned);
    input.channel_permissions = vec![
        preflight::PermissionLookup::known(FLASH_CHANNEL, 0),
        preflight::PermissionLookup::known(BUMP_CHANNEL, 0),
    ];
    let gated = gate_plan(&planned, &input);
    assert_eq!(kept(&gated.plan), (true, false, false), "{:?}", gated.lines);
}

/// A role source whose answers are empty: nothing requests a role.
fn no_roles() -> FakeRoles {
    FakeRoles::new(vec![], vec![])
}

fn voice_facts(category: Option<u64>, guild: u64) -> FakeFacts {
    FakeFacts {
        guild: Some(guild),
        categories: [(CATEGORY, category)].into_iter().collect(),
        ..FakeFacts::default()
    }
}

// 13. Through the real startup preflight: the category is looked up once, the verdict decides.
#[tokio::test]
async fn the_startup_preflight_decides_through_the_fact_source() {
    let planned = plan_for(&shadow_pairs());
    let roles = no_roles();
    // Ready.
    let facts = voice_facts(Some(VOICE_BITS), preflight::MANAGE_ROLES);
    let gated = startup_preflight(&planned, OWN_BOT, &facts, &roles).await;
    assert!(gated.plan.voice_rooms.is_some(), "{:?}", gated.lines);
    assert_eq!(facts.category_lookups(), vec![CATEGORY]);
    assert_eq!(roles.calls(), 0, "no role is requested");
    // A right missing, a lookup that failed, a guild right missing.
    for (category, guild, code) in [
        (
            Some(VOICE_BITS & !preflight::MOVE_MEMBERS),
            preflight::MANAGE_ROLES,
            "missing_move_members",
        ),
        (None, preflight::MANAGE_ROLES, "permissions_unknown"),
        (Some(VOICE_BITS), 0, "missing_manage_roles"),
    ] {
        let facts = voice_facts(category, guild);
        let gated = startup_preflight(&planned, OWN_BOT, &facts, &roles).await;
        assert!(gated.plan.voice_rooms.is_none(), "{code}");
        let shown = text(&gated.lines);
        assert!(shown.contains(code), "{code}: {shown}");
        assert!(shown.contains("Feature voice_rooms stays off"), "{shown}");
        assert_no_ids(&shown);
    }
    // Nothing planned: nothing is asked of Discord.
    let none = plan_for(&[]);
    let facts = voice_facts(Some(VOICE_BITS), preflight::MANAGE_ROLES);
    let gated = startup_preflight(&none, OWN_BOT, &facts, &roles).await;
    assert!(gated.plan.voice_rooms.is_none());
    assert!(gated.lines.is_empty());
    assert_eq!(facts.calls(), 0);
}

// ---------------------------------------------------------------------------
// The composition.
// ---------------------------------------------------------------------------

/// Counts every call the room ports and the staff alerter receive.
#[derive(Default)]
struct Recorder {
    calls: Mutex<Vec<&'static str>>,
}

impl Recorder {
    fn note(&self, what: &'static str) {
        self.calls.lock().unwrap().push(what);
    }

    fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().clone()
    }
}

#[::serenity::async_trait]
impl RoomPorts for Recorder {
    async fn category_overwrites(
        &self,
        _guild_id: u64,
        _category_id: u64,
    ) -> Result<Vec<RoomOverwrite>, PortError> {
        self.note("category_overwrites");
        Err(PortError::Unavailable)
    }

    async fn create_room(&self, _req: &CreateRoomRequest) -> Result<u64, PortError> {
        self.note("create_room");
        Err(PortError::Unavailable)
    }

    async fn move_member(
        &self,
        _guild_id: u64,
        _user_id: u64,
        _channel_id: u64,
    ) -> Result<(), PortError> {
        self.note("move_member");
        Err(PortError::Unavailable)
    }

    async fn delete_room(&self, _guild_id: u64, _channel_id: u64) -> Result<(), PortError> {
        self.note("delete_room");
        Err(PortError::Unavailable)
    }

    async fn occupancy(&self, _guild_id: u64, _channel_id: u64) -> Occupancy {
        self.note("occupancy");
        Occupancy::Unknown
    }
}

#[::serenity::async_trait]
impl StaffAlerter for Recorder {
    async fn alert(&self, _code: AlertCode) {
        self.note("alert");
    }
}

/// A clock that stands still.
struct FixedClock;

impl crate::jobs::runner::Clock for FixedClock {
    fn now(&self) -> i64 {
        NOW
    }

    fn sleep(&self, _d: std::time::Duration) -> BoxFuture<'_, ()> {
        Box::pin(std::future::pending::<()>())
    }

    fn sleep_until(&self, _deadline: i64) -> BoxFuture<'_, ()> {
        Box::pin(std::future::pending::<()>())
    }
}

fn parts(recorder: &Arc<Recorder>, bot: Option<u64>) -> VoiceRoomsParts {
    VoiceRoomsParts {
        ports: recorder.clone(),
        alerts: recorder.clone(),
        clock: Arc::new(FixedClock),
        bot_user_id: bot,
    }
}

fn plan_in_mode(mode: &str) -> VoiceRoomsPlan {
    let mut plan = valid_plan();
    let settings = vc::load(
        lookup_of(&[
            (vc::KEY_MODE, mode),
            (vc::KEY_HUB_CHANNEL_IDS, "792010"),
            (vc::KEY_CATEGORY_ID, "792020"),
        ]),
        Some(HOME),
    );
    assert!(settings.error.is_none());
    plan.settings = settings.settings;
    plan
}

// 14. Only a valid shadow composes. Off and live compose nothing, and so does a plan whose
//     settings are not ready or whose guild is not the home guild of the settings.
#[test]
fn only_a_shadow_composes_the_runtime() {
    let recorder = Arc::new(Recorder::default());
    let composed = compose_voice_rooms(&valid_plan(), parts(&recorder, Some(OWN_BOT)));
    assert!(composed.is_some(), "a valid shadow composes");

    for mode in ["off", "live"] {
        let plan = plan_in_mode(mode);
        assert!(
            compose_voice_rooms(&plan, parts(&recorder, Some(OWN_BOT))).is_none(),
            "{mode} must compose nothing"
        );
    }
    // A shadow that is not ready (no hub) composes nothing.
    let mut not_ready = valid_plan();
    not_ready.settings = vc::load(
        lookup_of(&[(vc::KEY_MODE, "shadow"), (vc::KEY_CATEGORY_ID, "792020")]),
        Some(HOME),
    )
    .settings;
    assert!(compose_voice_rooms(&not_ready, parts(&recorder, None)).is_none());
    // A plan for another guild than the settings' own composes nothing.
    let mut other = valid_plan();
    other.home_guild = FOREIGN;
    assert!(compose_voice_rooms(&other, parts(&recorder, None)).is_none());
    assert_eq!(recorder.calls(), Vec::<&str>::new());
}

/// A scratch path that nothing may create.
fn never_created(name: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "w8-vr-b-{}-{}-{name}.sqlite",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    assert!(!path.exists(), "the scratch path must be fresh");
    path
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

/// Counts runner starts: the shadow must never start one.
#[derive(Default)]
struct CountingStarter(AtomicUsize);

impl JobStarter for CountingStarter {
    fn start(
        &self,
        _db: tokio_rusqlite::Connection,
        _registry: Registry,
    ) -> BoxFuture<'_, Result<StartedJobs, RunnerError>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(RunnerError::DbClosed) })
    }
}

struct Harness {
    features: Features<(), ()>,
    recorder: Arc<Recorder>,
    composed: VoiceRoomsComposition,
    starter: CountingStarter,
    db_path: PathBuf,
}

impl Harness {
    async fn new(filter: GuildFilter, bot: Option<u64>) -> Harness {
        let recorder = Arc::new(Recorder::default());
        let composed = compose_voice_rooms(&valid_plan(), parts(&recorder, bot))
            .expect("a valid shadow composes");
        let db_path = never_created("harness");
        let starter = CountingStarter::default();
        let features = Features::<(), ()>::start(
            StartRequest {
                features: vec![Box::new(composed.hook())],
                settings: &core_settings(&db_path, filter),
            },
            &starter,
        )
        .await;
        Harness {
            features,
            recorder,
            composed,
            starter,
            db_path,
        }
    }

    async fn send(&self, event: &serenity::FullEvent) -> usize {
        self.features.dispatch(&(), event, &()).await
    }

    fn tally(&self) -> Vec<(&'static str, u64)> {
        self.composed.feature().shadow_summary()
    }

    /// The shadow side effects the card forbids: no port call, no database, no runner.
    fn assert_untouched(&self) {
        assert_eq!(
            self.recorder.calls(),
            Vec::<&str>::new(),
            "a port was called"
        );
        assert!(!self.db_path.exists(), "a database file was opened");
        assert!(self.features.core_db.is_none());
        assert!(self.features.jobs.lock().unwrap().is_none());
        assert_eq!(self.starter.0.load(Ordering::SeqCst), 0, "a runner started");
        assert!(
            self.features.lines().is_empty(),
            "{:?}",
            self.features.lines()
        );
    }
}

/// One voice-state update, built from the JSON the gateway delivers. `bot` is the member's bot
/// flag; `None` leaves the member out, as an update that does not describe the user does.
fn voice(
    guild: Option<u64>,
    user: u64,
    old: Option<u64>,
    new: Option<u64>,
    bot: Option<bool>,
) -> serenity::FullEvent {
    let state = |channel: Option<u64>| -> serenity::VoiceState {
        let mut value = serde_json::json!({
            "user_id": user.to_string(),
            "channel_id": channel.map(|c| c.to_string()),
            "session_id": "synthetic", "deaf": false, "mute": false,
            "self_deaf": false, "self_mute": false, "self_video": false, "suppress": false,
            "member": bot.map(|bot| serde_json::json!({
                "user": {"id": user.to_string(), "username": "synthetic", "bot": bot},
                "roles": [], "deaf": false, "mute": false, "flags": 0,
                "joined_at": "2020-01-01T00:00:00Z",
                "guild_id": guild.unwrap_or(1).to_string()
            })),
        });
        if let Some(guild) = guild {
            value["guild_id"] = serde_json::json!(guild.to_string());
        }
        serde_json::from_value(value).unwrap()
    };
    serenity::FullEvent::VoiceStateUpdate {
        old: old.map(|c| state(Some(c))),
        new: state(new),
    }
}

fn human_hub_join(guild: u64, user: u64) -> serenity::FullEvent {
    voice(Some(guild), user, None, Some(HUB), Some(false))
}

// 15. A home-guild human join of the hub channel raises the shadow tally, through the real
//     dispatch, and nothing else happens.
#[tokio::test]
async fn a_home_human_hub_join_raises_the_shadow_tally() {
    let h = Harness::new(GuildFilter::Only(HOME), Some(OWN_BOT)).await;
    assert!(h.features.is_active("voice_rooms"));
    assert_eq!(h.tally(), Vec::<(&str, u64)>::new());

    assert_eq!(h.send(&human_hub_join(HOME, USER)).await, 1);
    assert_eq!(h.tally(), vec![("would_create", 1)]);
    assert_eq!(h.send(&human_hub_join(HOME, OTHER_USER)).await, 1);
    assert_eq!(h.tally(), vec![("would_create", 2)]);
    // A member who moves into the hub from another channel counts as a join as well.
    let moved = voice(Some(HOME), USER, Some(LOBBY), Some(HUB), Some(false));
    assert_eq!(h.send(&moved).await, 1);
    assert_eq!(h.tally(), vec![("would_create", 3)]);
    h.assert_untouched();
}

// 16. The joins that must not count: another guild, a bot, a user the update does not describe,
//     this bot itself, a join of a channel that is not a hub, a leave, a mute, a DM update.
//     Each is run with the registry's own guild filter (which stops a foreign guild before the
//     feature sees it) AND with no filter, so the feature's own rules are the ones proven.
#[tokio::test]
async fn foreign_guild_bot_unknown_member_and_other_events_do_not_count() {
    let silent: Vec<(&str, serenity::FullEvent)> = vec![
        ("foreign guild", human_hub_join(FOREIGN, USER)),
        (
            "bot",
            voice(Some(HOME), BOT_USER, None, Some(HUB), Some(true)),
        ),
        (
            "unknown member",
            voice(Some(HOME), USER, None, Some(HUB), None),
        ),
        (
            "this bot",
            voice(Some(HOME), OWN_BOT, None, Some(HUB), Some(false)),
        ),
        (
            "not a hub",
            voice(Some(HOME), USER, None, Some(LOBBY), Some(false)),
        ),
        (
            "leave",
            voice(Some(HOME), USER, Some(HUB), None, Some(false)),
        ),
        (
            "mute in the hub",
            voice(Some(HOME), USER, Some(HUB), Some(HUB), Some(false)),
        ),
        ("no guild", voice(None, USER, None, Some(HUB), Some(false))),
        (
            "foreign bot",
            voice(Some(FOREIGN), BOT_USER, None, Some(HUB), Some(true)),
        ),
    ];
    for filter in [GuildFilter::Only(HOME), GuildFilter::Any] {
        let h = Harness::new(filter, Some(OWN_BOT)).await;
        for (what, event) in &silent {
            h.send(event).await;
            assert_eq!(
                h.tally(),
                Vec::<(&str, u64)>::new(),
                "{what} must not count ({filter:?})"
            );
        }
        // The control: the same harness does count a home human hub join.
        h.send(&human_hub_join(HOME, USER)).await;
        assert_eq!(h.tally(), vec![("would_create", 1)], "{filter:?}");
        h.assert_untouched();
    }
}

// 17. The registry's own guild filter and the feature's rules are two layers: a foreign guild is
//     stopped by the filter when there is one, and by the feature when there is none.
#[tokio::test]
async fn the_guild_filter_and_the_feature_are_two_separate_layers() {
    let filtered = Harness::new(GuildFilter::Only(HOME), Some(OWN_BOT)).await;
    assert_eq!(filtered.send(&human_hub_join(FOREIGN, USER)).await, 0);
    let open = Harness::new(GuildFilter::Any, Some(OWN_BOT)).await;
    assert_eq!(open.send(&human_hub_join(FOREIGN, USER)).await, 1);
    assert_eq!(open.tally(), Vec::<(&str, u64)>::new());
}

// 18. A long run of joins: the tally counts every one and the ports, the database and the
//     runner stay untouched.
#[tokio::test]
async fn many_joins_never_touch_the_ports_the_database_or_the_runner() {
    let h = Harness::new(GuildFilter::Only(HOME), Some(OWN_BOT)).await;
    for n in 0..60u64 {
        h.send(&human_hub_join(HOME, 793_000 + n)).await;
        // A join of the same member again, and a leave, are part of the same run.
        h.send(&voice(
            Some(HOME),
            793_000 + n,
            Some(HUB),
            None,
            Some(false),
        ))
        .await;
    }
    assert_eq!(h.tally(), vec![("would_create", 60)]);
    h.assert_untouched();
}

// 19. Events the feature does not act on (a gateway-level event, the end of the cache fill) do
//     nothing: no reconcile, no port call, no database.
#[tokio::test]
async fn other_events_and_the_cache_fill_do_nothing() {
    let h = Harness::new(GuildFilter::Only(HOME), Some(OWN_BOT)).await;
    h.send(&serenity::FullEvent::ShardsReady { total_shards: 1 })
        .await;
    h.send(&serenity::FullEvent::CacheReady { guilds: vec![] })
        .await;
    assert_eq!(h.tally(), Vec::<(&str, u64)>::new());
    h.assert_untouched();
}

// 20. No cleanup job and no job runner: the hook needs no core database, registers no job kind
//     and the shadow runtime's cleanup kind is not in a registry built from the hook.
#[test]
fn the_hook_needs_no_database_and_registers_no_job_kind() {
    let recorder = Arc::new(Recorder::default());
    let composed =
        compose_voice_rooms(&valid_plan(), parts(&recorder, Some(OWN_BOT))).expect("composed");
    let hook = composed.hook();
    assert!(!Feature::<(), ()>::needs_core_db(&hook));
    assert!(Feature::<(), ()>::enabled(&hook));
    assert_eq!(Feature::<(), ()>::name(&hook), "voice_rooms");
    let mut registry = Registry::new();
    Feature::<(), ()>::register_jobs(&hook, &mut registry).expect("nothing to register");
    assert!(registry.is_empty(), "{registry:?}");
    assert!(!format!("{registry:?}").contains(crate::voice_rooms::runtime::KIND_CLEANUP));
}

// 20b. A database handed to the hook is never used: the shadow has no store, so an in-memory
//      database offered with the event stays without a single table.
#[tokio::test]
async fn a_database_offered_to_the_hook_is_never_used() {
    let recorder = Arc::new(Recorder::default());
    let composed =
        compose_voice_rooms(&valid_plan(), parts(&recorder, Some(OWN_BOT))).expect("composed");
    let hook = composed.hook();
    let db = tokio_rusqlite::Connection::open_in_memory().await.unwrap();
    let event = human_hub_join(HOME, USER);
    Feature::<(), ()>::handle(&hook, &(), &event, &(), Some(HOME), Some(&db)).await;
    assert_eq!(
        composed.feature().shadow_summary(),
        vec![("would_create", 1)]
    );
    let tables: i64 = db
        .call(|conn| conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0)))
        .await
        .unwrap();
    assert_eq!(tables, 0, "the shadow created a table");
    assert_eq!(recorder.calls(), Vec::<&str>::new());
}

// 21. The tally, the plan lines and every `Debug` form carry counts and fixed codes only.
#[tokio::test]
async fn the_tally_and_the_debug_forms_carry_counts_and_codes_only() {
    let h = Harness::new(GuildFilter::Only(HOME), Some(OWN_BOT)).await;
    h.send(&human_hub_join(HOME, USER)).await;
    let tally = h.tally();
    assert_eq!(tally, vec![("would_create", 1)]);
    let mut shown = format!("{tally:?} {:?}", h.composed);
    shown.push_str(&text(&plan_for(&shadow_pairs()).lines));
    assert_no_ids(&shown);
}

// ---------------------------------------------------------------------------
// The gated start.
// ---------------------------------------------------------------------------

struct NoReaction {
    roles: FakeRoles,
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
    fn role_source(&self) -> &dyn RoleSource {
        &self.roles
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

async fn gated_start(
    plan: &FeaturePlan,
    facts: &FakeFacts,
    roles: &FakeRoles,
) -> GatedFeatures<(), ()> {
    start_gated::<(), ()>(GatedStart {
        plan,
        bot_user_id: OWN_BOT,
        http: Arc::new(serenity::Http::new("synthetic-token")),
        cache: Arc::new(serenity::Cache::new()),
        facts,
        roles,
        store: StoreSpec {
            path: None,
            reserved: vec![],
        },
        protected_role_ids: vec![],
        reaction: &|_| {
            Arc::new(NoReaction {
                roles: FakeRoles::new(vec![], vec![]),
            })
        },
        read_template: &|_| None,
    })
    .await
}

fn names(gated: &GatedFeatures<(), ()>) -> Vec<&'static str> {
    gated.features.iter().map(|f| f.name()).collect()
}

// 22. The startup plan builds the shadow only from the gated plan: ready -> one registered
//     feature; a verdict that is not ready -> none, with the line; the mode off, a typo or
//     `live` -> none and Discord is not asked.
#[tokio::test]
async fn the_gated_start_builds_the_shadow_only_from_the_gated_plan() {
    let roles = no_roles();

    // Ready.
    let planned = plan_for(&shadow_pairs());
    let facts = voice_facts(Some(VOICE_BITS), preflight::MANAGE_ROLES);
    let gated = gated_start(&planned, &facts, &roles).await;
    assert_eq!(names(&gated), vec!["voice_rooms"]);
    assert!(gated.features[0].enabled());
    assert!(!gated.features[0].needs_core_db());
    assert!(gated.voice_rooms.is_some());
    assert!(
        text(&gated.lines).contains("voice_rooms: ready"),
        "{:?}",
        gated.lines
    );

    // Not ready: the runtime is not built and the line says why.
    let facts = voice_facts(
        Some(VOICE_BITS & !preflight::CONNECT),
        preflight::MANAGE_ROLES,
    );
    let gated = gated_start(&planned, &facts, &roles).await;
    assert!(names(&gated).is_empty());
    assert!(gated.voice_rooms.is_none());
    let shown = text(&gated.lines);
    assert!(
        shown.contains("Feature voice_rooms stays off: preflight disabled (missing_connect)"),
        "{shown}"
    );
    assert_no_ids(&shown);

    // Never planned: nothing is built, said or asked.
    for pairs in [
        vec![],
        vec![(vc::KEY_MODE, "off")],
        vec![(vc::KEY_MODE, "shadwo")],
        vec![
            (vc::KEY_MODE, "live"),
            (vc::KEY_HUB_CHANNEL_IDS, "792010"),
            (vc::KEY_CATEGORY_ID, "792020"),
        ],
        vec![(vc::KEY_MODE, "shadow")],
    ] {
        let planned = plan_for(&pairs);
        let facts = voice_facts(Some(VOICE_BITS), preflight::MANAGE_ROLES);
        let gated = gated_start(&planned, &facts, &roles).await;
        assert!(names(&gated).is_empty(), "{pairs:?}");
        assert!(gated.voice_rooms.is_none(), "{pairs:?}");
        assert_eq!(facts.calls(), 0, "{pairs:?}: Discord must not be asked");
        assert!(
            !text(&gated.lines).contains("Preflight"),
            "{pairs:?}: {:?}",
            gated.lines
        );
    }
}

// 23. A refused voice-room feature never takes another feature with it, through the real gated
//     start: flash and bump are still built when the voice rooms are refused.
#[tokio::test]
async fn a_refused_voice_room_feature_leaves_the_other_features_started() {
    let roles = no_roles();
    let planned = plan_for(&other_keys());
    let facts = FakeFacts {
        guild: Some(preflight::MANAGE_ROLES),
        channels: [
            (FLASH_CHANNEL, Some(FLASH_BITS)),
            (BUMP_CHANNEL, Some(BUMP_BITS | preflight::SEND_MESSAGES)),
        ]
        .into_iter()
        .collect(),
        categories: [(CATEGORY, Some(0))].into_iter().collect(),
        ..FakeFacts::default()
    };
    let gated = gated_start(&planned, &facts, &roles).await;
    assert!(
        !names(&gated).contains(&"voice_rooms"),
        "the refused voice rooms must not start: {:?}",
        names(&gated)
    );
    assert!(
        names(&gated).contains(&"flash"),
        "flash must keep running: {:?} {:?}",
        names(&gated),
        gated.lines
    );
}

// 24. The whole startup path with the real registry: plan -> preflight -> start_gated ->
//     Features::start -> dispatch. The hook that start_gated registered counts a home human hub
//     join, and the registry opens no database and starts no runner.
#[tokio::test]
async fn the_started_registry_counts_a_home_hub_join_and_opens_nothing() {
    let roles = no_roles();
    let planned = plan_for(&shadow_pairs());
    let facts = voice_facts(Some(VOICE_BITS), preflight::MANAGE_ROLES);
    let gated = gated_start(&planned, &facts, &roles).await;
    let runtime = gated
        .voice_rooms
        .clone()
        .expect("the gated start hands out the shadow runtime");
    let db_path = never_created("startup");
    let starter = CountingStarter::default();
    let features = Features::<(), ()>::start(
        StartRequest {
            features: gated.features,
            settings: &core_settings(&db_path, GuildFilter::Only(HOME)),
        },
        &starter,
    )
    .await;
    assert!(features.is_active("voice_rooms"));
    assert!(features.lines().is_empty(), "{:?}", features.lines());

    for event in [
        human_hub_join(HOME, USER),
        human_hub_join(FOREIGN, USER),
        voice(Some(HOME), BOT_USER, None, Some(HUB), Some(true)),
        voice(Some(HOME), USER, None, Some(HUB), None),
        voice(Some(HOME), OWN_BOT, None, Some(HUB), Some(false)),
    ] {
        features.dispatch(&(), &event, &()).await;
    }
    assert_eq!(runtime.shadow_summary(), vec![("would_create", 1)]);
    assert!(!db_path.exists(), "a database file was opened");
    assert!(features.core_db.is_none());
    assert!(features.jobs.lock().unwrap().is_none());
    assert_eq!(starter.0.load(Ordering::SeqCst), 0);
}

// 25. Off: nothing is registered, so the registry returns before it looks at any event.
#[tokio::test]
async fn with_the_mode_off_no_feature_is_registered_and_no_event_is_looked_at() {
    let roles = no_roles();
    let planned = plan_for(&[(vc::KEY_MODE, "off")]);
    let facts = voice_facts(Some(VOICE_BITS), preflight::MANAGE_ROLES);
    let gated = gated_start(&planned, &facts, &roles).await;
    assert!(gated.features.is_empty());
    let db_path = never_created("off");
    let starter = CountingStarter::default();
    let features = Features::<(), ()>::start(
        StartRequest {
            features: gated.features,
            settings: &core_settings(&db_path, GuildFilter::Only(HOME)),
        },
        &starter,
    )
    .await;
    assert!(!features.is_active("voice_rooms"));
    assert_eq!(
        features
            .dispatch(&(), &human_hub_join(HOME, USER), &())
            .await,
        0
    );
    assert!(!db_path.exists());
    assert_eq!(starter.0.load(Ordering::SeqCst), 0);
}
