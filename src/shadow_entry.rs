//! Pre-framework selector and dedicated gateway. Fixed codes apply to this module's output only;
//! inherited startup loader diagnostics (including unknown key names) are unchanged.
//! Never on a worker token is an operator rule (SHADOW-PLAN §5); this selector
//! neither reads tokens nor determines their provenance.
//! Bump cycles begun before process start are unknown and never reported as due.
//! Bump `seen` counts only messages in `BUMP_CHANNEL_ID`; flash `seen` counts only
//! messages in a configured `FLASH_CHANNEL_IDS` channel or in a thread whose cached
//! parent is one. Any other home-guild message is not seen by those two features.
//! A reminder due between report ticks is checked up to one interval late, then
//! reported when the next window closes. A due reminder not checked by shutdown
//! is not reported.
//! Join gate observes join-event facts only; `PERM_EXEMPT_JOIN_GATE_IDS` exemptions are not applied.

use crate::app_config::startup::{self, ConfigValidity, Loaded, StartupError};
use crate::bump::config::{self as bump_config, bump_settings};
use crate::bump::discord::message_facts as bump_message_facts;
use crate::bump::policy::{self as bump_policy, BumpConfig, State as BumpState};
use crate::features::StatdockObserver;
use crate::flash::config::{self as flash_config, FlashSettings};
use crate::flash::policy::{self as flash_policy, MessageFacts};
use crate::flash::runtime::{self as flash_runtime, Observation, ParentLookup};
use crate::join_gate::policy::{self as join_gate_policy, JoinFacts, JoinGateSettings, Tri};
use crate::privacy_scope::{observe_guard, ObserveDecision};
use crate::settings::{parse_duration_secs, parse_id_list, Mode};
use crate::shadow_report::{self, Feature, FeatureState, RefuseCause, ShadowReport};
use crate::statdocks::policy::{StatdockSettings, KEY_DOCKS, KEY_MODE};
use crate::statdocks::runtime::{CacheSnapshot, SerenitySnapshotSource, SnapshotSource};
use crate::welcome::config::{self as welcome_config, WelcomeConfig};
use crate::welcome::runtime::{self as welcome_runtime, ObservedVerdict};
use serenity::all::{
    Cache, Context, EventHandler, GatewayIntents, GuildId, Member, Message, Ready, ResumedEvent,
    UserPublicFlags,
};
use std::future::Future;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::{oneshot, Notify};

const FOREIGN_GUILD_LINE: &str = "shadow_health code=unexpected_guild";

#[derive(Clone, Copy)]
pub enum Entry {
    Ordinary,
    Dedicated,
}

impl Entry {
    pub fn from_args(args: impl IntoIterator<Item = std::ffi::OsString>) -> Self {
        if args.into_iter().skip(1).any(|arg| arg == "--shadow-pilot") {
            Self::Dedicated
        } else {
            Self::Ordinary
        }
    }
}

// Explicit settings only. Subfeatures without a separate mode inherit their parent.
fn mode_key(feature: Feature) -> Option<&'static str> {
    use Feature::*;
    Some(match feature {
        LogRouting => "LOGROUTE_MODE",
        ExtendedLogs => "LOGEXT_MODE",
        RetryOutbox => "LOG_OUTBOX_MODE",
        Flash => flash_config::KEY_MODE,
        Safeword => "SAFEWORD_MODE",
        Welcome | JoinRoles => welcome_config::KEY_MODE,
        ManagedRules => "EMBED_MODE",
        Bump => bump_config::KEY_MODE,
        ReactionRoles => "REACTION_ROLES_MODE",
        RoleAdmin => "ROLE_ADMIN_MODE",
        StatDocks => "STATDOCK_MODE",
        VoiceRooms | VoiceControls => "VC_MODE",
        Activity => "ACTIVITY_MODE",
        Levels | RankLeaderboard => "LEVELS_MODE",
        XpRetention => "XP_RETENTION_MODE",
        Stats => "STATS_MODE",
        StatsHistory => "STATSHIST_MODE",
        StatRoles => "STATROLE_MODE",
        Starboard => "STARBOARD_MODE",
        Moderation | ModTools => "MODERATION_MODE",
        WarnEscalation => "MODESC_MODE",
        Raid => "RAID_MODE",
        JoinGate => join_gate_policy::KEY_MODE,
        Lockdown => "LOCKDOWN_MODE",
        RoleMemory => "ROLE_MEMORY_MODE",
        Verification => "VERIFY_MODE",
        AltSignals => "ALTSIG_MODE",
        Suggestions => "SUGGEST_MODE",
        TicketRetention => "TICKET_RET_MODE",
        DataRights => "DSR_MODE",
        _ => return None,
    })
}

struct Facts {
    entry: Entry,
    validity: ConfigValidity,
    master: Option<Result<bool, ()>>,
    modes: [Result<Mode, RefuseCause>; Feature::COUNT],
    home: Option<GuildId>,
    interval_secs: Option<u64>,
    statdocks: Option<StatdockSettings>,
    welcome: WelcomeObserver,
    join_gate: JoinGateObserver,
    flash: FlashObserver,
    bump: BumpObserver,
}

#[derive(Clone)]
enum WelcomeObserver {
    Disabled,
    Refused,
    Observing(Arc<WelcomeConfig>),
}

impl WelcomeObserver {
    fn from_lookup(mode: Result<Mode, RefuseCause>, get: impl Fn(&str) -> Option<String>) -> Self {
        if mode != Ok(Mode::Shadow) {
            return Self::Disabled;
        }
        let config = welcome_config::parse(|key| match key {
            welcome_config::KEY_MODE => Some("shadow".into()),
            _ => get(key).map(Into::into),
        });
        // Validate settings, not the contents of the referenced template. The
        // existing shadow policy never opens, renders or sends that template.
        if config.is_enabled()
            && welcome_config::parse_id_map(|key| get(key).map(Into::into)).is_ok()
        {
            Self::Observing(Arc::new(config))
        } else {
            Self::Refused
        }
    }
}

#[derive(Clone)]
enum JoinGateObserver {
    Disabled,
    Refused { resolved_shadow: bool },
    Observing(Arc<JoinGateSettings>),
}

impl JoinGateObserver {
    fn from_lookup(mode: Result<Mode, RefuseCause>, get: impl Fn(&str) -> Option<String>) -> Self {
        match mode {
            Ok(Mode::Off | Mode::Live) => return Self::Disabled,
            Err(_) => {
                return Self::Refused {
                    resolved_shadow: false,
                }
            }
            Ok(Mode::Shadow) => (),
        }
        // The entry already resolved the mode. The policy's unset default is off,
        // which bypasses every filter even when SHADOW_ALL wants observation.
        match JoinGateSettings::from_lookup(|key| match key {
            join_gate_policy::KEY_MODE => Some("shadow".into()),
            _ => get(key),
        }) {
            Ok(settings) => Self::Observing(Arc::new(settings)),
            Err(_) => Self::Refused {
                resolved_shadow: true,
            },
        }
    }

    fn observe(&self, member: &Member, clock: impl FnOnce() -> i64, report: &ShadowReport) {
        use join_gate_policy::Observation::*;
        use shadow_report::{Outcome, Reason};
        let Self::Observing(settings) = self else {
            return;
        };
        let user = &member.user;
        let facts = JoinFacts {
            guild: member.guild_id.get(),
            user: user.id.get(),
            at: clock(),
            account_created_at: Some(user.id.created_at().unix_timestamp()),
            has_avatar: if user.avatar.is_some() {
                Tri::Yes
            } else {
                Tri::No
            },
            username: user.name.clone(),
            display_name: member.display_name().to_owned(),
            is_bot: user.bot,
            bot_verified: match user.public_flags {
                Some(flags) if flags.contains(UserPublicFlags::VERIFIED_BOT) => Tri::Yes,
                Some(_) => Tri::No,
                None => Tri::Unknown,
            },
            added_by: None, // Not in the event; never look it up.
        };
        let (outcome, reason) = match join_gate_policy::observe_join(settings, &facts) {
            WouldLog => (Outcome::Would, Reason::WouldLog),
            WouldPending => (Outcome::Would, Reason::WouldPending),
            WouldTimeout => (Outcome::Would, Reason::WouldTimeout),
            WouldKick => (Outcome::Would, Reason::WouldKick),
            SkipAllowed => (Outcome::Skip, Reason::Allowed),
            RefuseFactsUnknown => (Outcome::Refuse, Reason::FactsUnknown),
        };
        report.record(Feature::JoinGate, outcome, reason);
    }
}

#[derive(Clone)]
enum FlashObserver {
    Disabled,
    Refused,
    Observing(Arc<FlashSettings>),
}

impl FlashObserver {
    fn from_lookup(
        mode: Result<Mode, RefuseCause>,
        home: Option<GuildId>,
        get: impl Fn(&str) -> Option<String>,
    ) -> Self {
        if mode != Ok(Mode::Shadow) {
            return Self::Disabled;
        }
        let loaded = flash_config::load(
            |key| match key {
                flash_config::KEY_MODE => Some("shadow".into()),
                _ => get(key),
            },
            home.map(GuildId::get),
        );
        if loaded.settings.is_active() {
            Self::Observing(Arc::new(loaded.settings))
        } else {
            Self::Refused
        }
    }
}

#[derive(Clone)]
enum BumpObserver {
    Disabled,
    Refused,
    Observing(Arc<BumpCycle>),
}

struct BumpCycle {
    config: BumpConfig,
    // The only channel bump observes; `None` when no channel is configured.
    channel_id: Option<u64>,
    // Shared by gateway callbacks and the timer. None means the entry stopped.
    state: Mutex<Option<BumpState>>,
}

impl BumpObserver {
    fn from_lookup(
        mode: Result<Mode, RefuseCause>,
        home: Option<GuildId>,
        get: impl Fn(&str) -> Option<String>,
    ) -> Self {
        if mode != Ok(Mode::Shadow) {
            return Self::Disabled;
        }
        let settings = bump_settings(
            |key| match key {
                bump_config::KEY_MODE => Some("shadow".into()),
                _ => get(key),
            },
            home.map(GuildId::get),
        );
        if !settings.is_usable() {
            return Self::Refused;
        }
        let Ok(config) = settings.policy_config() else {
            return Self::Refused;
        };
        Self::Observing(Arc::new(BumpCycle {
            config,
            channel_id: settings.channel_id,
            state: Mutex::new(Some(BumpState::default())),
        }))
    }

    /// Observes a message only when it is in the configured bump channel: an
    /// out-of-scope message is neither recorded nor turned into facts (which copy
    /// the message text).
    fn observe_in(&self, channel: u64, apply: impl FnOnce(&BumpConfig, &mut BumpState)) {
        if matches!(self, Self::Observing(cycle) if cycle.channel_id == Some(channel)) {
            self.with_cycle(apply);
        }
    }

    fn with_cycle(&self, apply: impl FnOnce(&BumpConfig, &mut BumpState)) {
        let Self::Observing(cycle) = self else {
            return;
        };
        let Ok(mut state) = cycle.state.lock() else {
            return;
        };
        if let Some(state) = state.as_mut() {
            apply(&cycle.config, state);
        }
    }

    fn stop(&self) {
        if let Self::Observing(cycle) = self {
            *cycle.state.lock().unwrap_or_else(|err| err.into_inner()) = None;
        }
    }
}

fn read_facts(
    entry: Entry,
    validity: ConfigValidity,
    get: impl Fn(&str) -> Option<String>,
) -> Facts {
    use Mode::*;
    use RefuseCause::ConfigInvalid;
    let master = get("SHADOW_ALL").map(|s| s.parse::<bool>().map_err(|_| ()));
    let pilot = matches!(entry, Entry::Dedicated)
        && validity == ConfigValidity::Valid
        && master == Some(Ok(true));
    let mut modes = std::array::from_fn(|i| {
        if !pilot {
            return Ok(Off);
        }
        let feature = Feature::ALL[i];
        if feature == Feature::Tickets {
            return match get("TICKETS_ENABLED").as_deref() {
                Some("true") => Ok(Live),
                Some("false") => Ok(Off),
                None => Ok(Shadow),
                _ => Err(ConfigInvalid),
            };
        }
        let raw = (feature == Feature::VoiceControls)
            .then(|| get("VC_SORT_MODE"))
            .flatten()
            .or_else(|| mode_key(feature).and_then(&get));
        let raw = raw.as_deref().unwrap_or("shadow");
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(Off),
            "shadow" => Ok(Shadow),
            "live" => Ok(Live),
            _ => Err(ConfigInvalid),
        }
    });
    let home = pilot
        .then(|| {
            let ids = parse_id_list("GUILD_ID", get("GUILD_ID").as_deref()).ok()?;
            match ids.as_slice() {
                [id] => Some(GuildId::new(*id)),
                _ => None,
            }
        })
        .flatten();
    let interval_secs = pilot
        .then(|| match get("SHADOW_REPORT_INTERVAL_SECS") {
            None => Some(900),
            Some(s) => parse_duration_secs("SHADOW_REPORT_INTERVAL_SECS", Some(&s), 60, 3600).ok(),
        })
        .flatten();
    let dock_mode = &mut modes[Feature::StatDocks as usize];
    let statdocks = if *dock_mode == Ok(Shadow) && get(KEY_DOCKS).is_some() {
        // The entry already resolved explicit off/live/invalid and master inheritance.
        match StatdockSettings::from_lookup(|key| match key {
            KEY_MODE => Some("shadow".into()),
            _ => get(key),
        }) {
            Ok(settings) if !settings.docks.is_empty() => Some(settings),
            _ => {
                *dock_mode = Err(ConfigInvalid);
                None
            }
        }
    } else {
        None
    };
    let welcome = WelcomeObserver::from_lookup(modes[Feature::Welcome as usize], &get);
    let join_gate = JoinGateObserver::from_lookup(modes[Feature::JoinGate as usize], &get);
    let flash = FlashObserver::from_lookup(modes[Feature::Flash as usize], home, &get);
    let bump = BumpObserver::from_lookup(modes[Feature::Bump as usize], home, &get);
    Facts {
        entry,
        validity,
        master,
        modes,
        home,
        interval_secs,
        statdocks,
        welcome,
        join_gate,
        flash,
        bump,
    }
}

enum Selection {
    Normal,
    Idle(&'static str),
    Shadow(GuildId, u64),
}

fn select(facts: &Facts) -> Result<Selection, &'static str> {
    use Entry::*;
    if facts.validity != ConfigValidity::Valid {
        return Err("config_invalid");
    }
    match (facts.entry, facts.master) {
        (Ordinary, None | Some(Ok(false))) => Ok(Selection::Normal),
        (Ordinary, _) => Err("dedicated_entry_required"),
        (Dedicated, None) => Ok(Selection::Idle("master_absent")),
        (Dedicated, Some(Ok(false))) => Ok(Selection::Idle("master_false")),
        (Dedicated, Some(Err(()))) => Err("master_invalid"),
        (Dedicated, Some(Ok(true))) if facts.modes.contains(&Ok(Mode::Live)) => {
            Err("live_conflict")
        }
        (Dedicated, Some(Ok(true))) => Ok(Selection::Shadow(
            facts.home.ok_or("home_invalid")?,
            facts.interval_secs.ok_or("shadow_interval_invalid")?,
        )),
    }
}

fn feature_state(facts: &Facts, feature: Feature) -> FeatureState {
    match facts.modes[feature as usize] {
        Ok(Mode::Off) => FeatureState::Off,
        Ok(Mode::Shadow) if feature == Feature::StatDocks && facts.statdocks.is_some() => {
            FeatureState::Observing
        }
        Ok(Mode::Shadow) if feature == Feature::Welcome => match facts.welcome {
            WelcomeObserver::Observing(_) => FeatureState::Observing,
            WelcomeObserver::Refused => FeatureState::Refused(RefuseCause::ConfigInvalid),
            WelcomeObserver::Disabled => FeatureState::Unsupported,
        },
        Ok(Mode::Shadow) if feature == Feature::JoinGate => match facts.join_gate {
            JoinGateObserver::Observing(_) => FeatureState::Observing,
            JoinGateObserver::Refused { .. } => FeatureState::Refused(RefuseCause::ConfigInvalid),
            JoinGateObserver::Disabled => FeatureState::Unsupported,
        },
        Ok(Mode::Shadow) if feature == Feature::Flash => match facts.flash {
            FlashObserver::Observing(_) => FeatureState::Observing,
            FlashObserver::Refused => FeatureState::Refused(RefuseCause::ConfigInvalid),
            FlashObserver::Disabled => FeatureState::Unsupported,
        },
        Ok(Mode::Shadow) if feature == Feature::Bump => match facts.bump {
            BumpObserver::Observing(_) => FeatureState::Observing,
            BumpObserver::Refused => FeatureState::Refused(RefuseCause::ConfigInvalid),
            BumpObserver::Disabled => FeatureState::Unsupported,
        },
        Ok(Mode::Shadow)
            if feature == Feature::JoinRoles
                && matches!(&facts.welcome, WelcomeObserver::Observing(c) if !c.join_role_ids.is_empty()) =>
        {
            FeatureState::Observing
        }
        Ok(_) => FeatureState::Unsupported,
        Err(cause) => FeatureState::Refused(cause),
    }
}

fn gate(
    facts: &Facts,
    mut emit: impl FnMut(bool, &str) -> io::Result<()>,
) -> Result<Selection, &'static str> {
    let mut stdout = |line: &str| {
        emit(false, line).map_err(|_| {
            let _ = emit(true, shadow_report::SINK_FAILURE_HEALTH_LINE);
            "report_sink_failed"
        })
    };
    let selection = select(facts)?;
    match selection {
        Selection::Normal => return Ok(selection),
        Selection::Idle(code) => {
            stdout(&format!("shadow_start state=idle code={code}"))?;
            return Ok(selection);
        }
        Selection::Shadow(..) => stdout("shadow_start state=shadow")?,
    }
    use FeatureState::*;
    for &feature in Feature::ALL {
        let code = match feature_state(facts, feature) {
            Off => "off",
            Observing => "observing",
            Unsupported => "unsupported",
            Refused(_) => "refused code=config_invalid",
        };
        let feature = feature.code();
        stdout(&format!("shadow_status feature={feature} state={code}"))?;
    }
    Ok(selection)
}

#[derive(Clone)]
struct Lifecycle {
    home: GuildId,
    ready: Arc<AtomicBool>,
    report: Arc<ShadowReport>,
    source: Arc<OnceLock<Arc<dyn SnapshotSource>>>,
    cache_enabled: bool,
    foreign: Arc<Notify>,
    welcome: WelcomeObserver,
    join_gate: JoinGateObserver,
    flash: FlashObserver,
    bump: BumpObserver,
    event_clock: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl Lifecycle {
    fn ready_guilds(&self, guilds: impl IntoIterator<Item = GuildId>) {
        let mut home_seen = false;
        for guild in guilds {
            if observe_guard(Some(guild.get()), Some(self.home.get())) == ObserveDecision::Observe {
                home_seen = true;
            } else {
                // The entry consumes only one warning per run, with no guild payload.
                self.foreign.notify_one();
            }
        }
        if home_seen {
            self.ready();
        } else if self.ready.swap(false, Relaxed) {
            self.reconnect();
        }
    }

    fn ready(&self) {
        if self.ready.swap(true, Relaxed) {
            self.reconnect(); // Fresh READY after a re-identify.
        }
    }

    fn reconnect(&self) {
        self.report.mark_gap();
    }

    fn member_join<'a>(&self, guild: Option<u64>, member: impl FnOnce() -> &'a Member) {
        if observe_guard(guild, Some(self.home.get())) != ObserveDecision::Observe {
            return;
        }
        if !matches!(self.welcome, WelcomeObserver::Observing(_))
            && !matches!(self.join_gate, JoinGateObserver::Observing(_))
        {
            return;
        }
        let member = member();
        self.join_gate
            .observe(member, &*self.event_clock, &self.report);
        self.observe_welcome(member.user.bot);
    }

    fn observe_welcome(&self, is_bot: bool) {
        use shadow_report::{Outcome, Reason};
        let WelcomeObserver::Observing(config) = &self.welcome else {
            return;
        };
        let Some(seen) = welcome_runtime::observe_shadow_join(config, is_bot) else {
            return;
        };
        let record = |feature, decision: welcome_runtime::ObservedDecision| {
            let (outcome, reason) = match (decision.verdict, decision.reason) {
                (ObservedVerdict::Would, welcome_runtime::OBSERVED_WOULD_POST) => {
                    (Outcome::Would, Reason::WouldPost)
                }
                (ObservedVerdict::Would, welcome_runtime::OBSERVED_WOULD_GRANT) => {
                    (Outcome::Would, Reason::WouldGrant)
                }
                (ObservedVerdict::Skipped, reason)
                    if reason == welcome_runtime::SkipReason::Bot.code() =>
                {
                    (Outcome::Skip, Reason::BotAuthor)
                }
                (ObservedVerdict::Skipped, _) => (Outcome::Skip, Reason::PolicySkip),
                (ObservedVerdict::Refused, welcome_runtime::CODE_FACTS_UNAVAILABLE) => {
                    (Outcome::Refuse, Reason::FactsUnknown)
                }
                (ObservedVerdict::Refused, _) => (Outcome::Refuse, Reason::PolicySkip),
                _ => (Outcome::Error, Reason::ObserverFailed),
            };
            self.report.record(feature, outcome, reason);
        };
        record(Feature::Welcome, seen.greeting);
        for decision in seen.grants {
            record(Feature::JoinRoles, decision);
        }
    }

    fn message_create(&self, message: &Message, parent: impl FnOnce() -> ParentLookup) {
        use shadow_report::{Outcome, Reason};
        if observe_guard(message.guild_id.map(GuildId::get), Some(self.home.get()))
            != ObserveDecision::Observe
        {
            return;
        }
        let channel = message.channel_id.get();
        self.bump.observe_in(channel, |config, state| {
            let (decision, next) = bump_policy::observe(
                &bump_message_facts(message),
                config,
                state,
                (self.event_clock)(),
            );
            let (outcome, reason) = match decision {
                bump_policy::Decision::Confirmed(_) => (Outcome::Would, Reason::WouldAct),
                bump_policy::Decision::Ignored(reason) => {
                    use bump_policy::IgnoreReason::*;
                    let reason = match reason {
                        Webhook => Reason::BotAuthor,
                        NotListingBot | NotBotAccount => Reason::NotListingBot,
                        NoSuccessMarker => Reason::NoMarker,
                        AlreadySeen => Reason::AlreadySeen,
                        WrongGuild | InvalidMessageId => Reason::PolicySkip,
                    };
                    (Outcome::Skip, reason)
                }
            };
            *state = next;
            self.report.record(Feature::Bump, outcome, reason);
        });
        let FlashObserver::Observing(settings) = &self.flash else {
            return;
        };
        let facts = MessageFacts {
            guild_id: self.home.get(),
            channel_id: message.channel_id.get(),
            parent_channel_id: None,
            author_id: message.author.id.get(),
            author_is_bot: message.author.bot,
            is_webhook: message.webhook_id.is_some(),
            attachment_count: usize::from(!message.attachments.is_empty()),
            message_id: message.id.get(),
        };
        let cfg = settings.policy();
        let in_set = cfg.channel_ids().contains(&facts.channel_id);
        // A message outside the configured set is in scope only as a thread of one,
        // so the cached parent is read first: it decides the scope and the decision.
        let parent = if in_set {
            ParentLookup::Unavailable // The policy does not need a lookup.
        } else {
            parent()
        };
        let in_scope = in_set
            || match parent {
                ParentLookup::Parent(id) => cfg.channel_ids().contains(&id),
                ParentLookup::NotThread => false,
                // An unresolved parent keeps the refusal only for an attachment.
                ParentLookup::Unavailable => facts.attachment_count != 0,
            };
        if !in_scope {
            return; // Not seen and not skipped.
        }
        let (outcome, reason) = match flash_runtime::observe_message(settings, &facts, parent) {
            Observation::WouldExpire => (Outcome::Would, Reason::WouldAct),
            Observation::Skip(reason) => {
                use flash_policy::IgnoreReason::*;
                let reason = match reason {
                    BotAuthor | WebhookAuthor => Reason::BotAuthor,
                    NoAttachments => Reason::NoAttachments,
                    ChannelNotConfigured | ThreadNotIncluded => Reason::OtherChannel,
                    GuildMismatch | FeatureDisabled | InvalidAuthor | InvalidMessage => {
                        Reason::PolicySkip
                    }
                };
                (Outcome::Skip, reason)
            }
            Observation::RefuseFactsUnknown => (Outcome::Refuse, Reason::FactsUnknown),
            Observation::Off => return,
        };
        self.report.record(Feature::Flash, outcome, reason);
    }

    fn message_from_cache(&self, cache: &Cache, message: &Message) {
        self.message_create(message, || {
            flash_runtime::cached_thread_parent(cache, self.home, message.channel_id)
                .unwrap_or(ParentLookup::Unavailable)
        });
    }

    fn mark_settings_gap(&self) {
        if matches!(self.welcome, WelcomeObserver::Refused)
            || matches!(self.join_gate, JoinGateObserver::Refused { .. })
            || matches!(self.flash, FlashObserver::Refused)
            || matches!(self.bump, BumpObserver::Refused)
        {
            self.report.mark_gap();
        }
    }

    fn check_bump_reminder(&self) {
        use shadow_report::{Outcome, Reason};
        self.bump.with_cycle(|config, state| {
            if bump_policy::due(state, config, (self.event_clock)()) {
                self.report
                    .record(Feature::Bump, Outcome::Would, Reason::WouldPost);
                *state = state.reminded();
            }
        });
    }
}

#[serenity::async_trait]
impl EventHandler for Lifecycle {
    async fn ready(&self, _: Context, ready: Ready) {
        self.ready_guilds(ready.guilds.into_iter().map(|guild| guild.id));
    }

    async fn resume(&self, _: Context, _: ResumedEvent) {
        self.reconnect();
    }

    async fn guild_member_addition(&self, _: Context, member: Member) {
        self.member_join(Some(member.guild_id.get()), || &member);
    }

    async fn message(&self, ctx: Context, message: Message) {
        self.message_from_cache(&ctx.cache, &message);
    }
}

// Keep builder configuration inspectable without starting Serenity's transport.
fn gateway_builder(token: &str, lifecycle: Lifecycle) -> serenity::client::ClientBuilder {
    let mut cache = serenity::cache::Settings::default();
    // Flash reads parent metadata from cached guilds, not a REST-capable port.
    cache.cache_guilds =
        lifecycle.cache_enabled || matches!(lifecycle.flash, FlashObserver::Observing(_));
    cache.cache_channels = false;
    cache.cache_users = false;
    cache.max_messages = 0;
    let mut intents = GatewayIntents::GUILDS;
    if !matches!(lifecycle.welcome, WelcomeObserver::Disabled)
        || matches!(
            lifecycle.join_gate,
            JoinGateObserver::Observing(_)
                | JoinGateObserver::Refused {
                    resolved_shadow: true
                }
        )
    {
        intents |= GatewayIntents::GUILD_MEMBERS;
    }
    if !matches!(lifecycle.flash, FlashObserver::Disabled)
        || !matches!(lifecycle.bump, BumpObserver::Disabled)
    {
        intents |= GatewayIntents::GUILD_MESSAGES | GatewayIntents::MESSAGE_CONTENT;
    }
    // No independent channel/user/message caches, framework or REST writes.
    serenity::Client::builder(token, intents)
        .cache_settings(cache)
        .event_handler(lifecycle)
}

async fn gateway(
    lifecycle: Lifecycle,
    mut cancel: oneshot::Receiver<()>,
) -> Result<(), &'static str> {
    let token = startup::process_env("DISCORD_TOKEN")
        .filter(|token| !token.trim().is_empty())
        .ok_or("shadow_token_missing")?;
    let builder = gateway_builder(&token, lifecycle.clone());
    let mut client = tokio::select! {
        biased;
        _ = &mut cancel => return Ok(()),
        result = builder => result.map_err(|_| "shadow_gateway_failed")?,
    };
    if lifecycle.cache_enabled {
        let source = SerenitySnapshotSource::new(client.cache.clone(), lifecycle.home.get());
        lifecycle
            .source
            .set(Arc::new(source))
            .map_err(|_| "shadow_gateway_failed")?;
    }
    let outcome = tokio::select! {
        biased;
        _ = cancel => Ok(()),
        result = client.start() => result.map_err(|_| "shadow_gateway_failed"),
    };
    // Close active shards. Serenity doesn't join queued boots when no runner
    // exists; the dedicated main's Tokio runtime drops any transport tasks.
    client.shard_manager.shutdown_all().await;
    outcome
}

async fn enter<T: AsyncFnMut(), Ticks: AsyncFnMut()>(
    facts: Facts,
    clock: impl Fn() -> (u64, u64) + Clone + Send + Sync + 'static,
    mut sink: impl FnMut(bool, &str) -> io::Result<()> + Send + 'static,
    connect: impl AsyncFnOnce(Duration, Lifecycle, oneshot::Receiver<()>) -> Result<(), &'static str>,
    stop: impl Future<Output = Result<(), &'static str>>,
    make_ticks: impl FnOnce(Duration) -> T,
    make_dock_ticks: impl FnOnce(Duration) -> Ticks,
) -> Result<bool, &'static str> {
    let (home, secs) = match gate(&facts, &mut sink)? {
        Selection::Normal => return Ok(true),
        Selection::Idle(_) => return Ok(false),
        Selection::Shadow(home, secs) => (home, secs),
    };
    let failed = Arc::new(AtomicBool::new(false));
    let health = failed.clone();
    let sink = Arc::new(Mutex::new(sink));
    let output = sink.clone();
    let report = Arc::new(ShadowReport::new(
        clock.clone(),
        move |err, line| {
            if err {
                health.store(true, Relaxed);
            }
            output
                .lock()
                .map_err(|_| io::Error::other("report_sink_failed"))?(err, line)
        },
        secs,
    )?);
    for &feature in Feature::ALL {
        report.set_state(feature, feature_state(&facts, feature));
    }
    let event_clock = clock.clone();
    let lifecycle = Lifecycle {
        home,
        ready: Arc::default(),
        report: report.clone(),
        source: Arc::default(),
        cache_enabled: facts.statdocks.is_some(),
        foreign: Arc::default(),
        welcome: facts.welcome,
        join_gate: facts.join_gate,
        flash: facts.flash,
        bump: facts.bump,
        event_clock: Arc::new(move || i64::try_from(event_clock().0).unwrap_or(i64::MAX)),
    };
    lifecycle.mark_settings_gap();
    if !report.tick() {
        return Err("report_sink_failed");
    }
    lifecycle.mark_settings_gap();
    let period = Duration::from_secs(secs);
    let (cancel, cancelled) = oneshot::channel();
    let mut gateway = std::pin::pin!(connect(period, lifecycle.clone(), cancelled));
    let mut stop = std::pin::pin!(stop);
    let mut tick = make_ticks(period);
    let mut observer = facts.statdocks.map(StatdockObserver::new);
    let mut dock_tick = observer
        .as_ref()
        .map(|observer| make_dock_ticks(observer.period()));
    let mut foreign_reported = false;
    let (outcome, gateway_done) = loop {
        tokio::select! {
            biased;
            result = &mut stop => break (result, false),
            result = &mut gateway => break (result, true),
            () = lifecycle.foreign.notified(), if !foreign_reported => {
                foreign_reported = true;
                let Ok(mut emit) = sink.lock() else { break (Err("report_sink_failed"), false); };
                if emit(false, FOREIGN_GUILD_LINE).is_err() {
                    let _ = emit(true, shadow_report::SINK_FAILURE_HEALTH_LINE);
                    break (Err("report_sink_failed"), false);
                }
            }
            () = tick() => {
                if !lifecycle.ready.load(Relaxed) { report.mark_gap(); }
                if !report.tick() { break (Err("report_sink_failed"), false); }
                lifecycle.mark_settings_gap();
                lifecycle.check_bump_reminder();
                if failed.load(Relaxed) { break (Err("report_sink_failed"), false); }
            }
            () = async {
                match dock_tick.as_mut() {
                    Some(tick) => tick().await,
                    None => std::future::pending().await,
                }
            } => {
                if !report.tick() { break (Err("report_sink_failed"), false); }
                let snapshot = lifecycle.source.get()
                    .filter(|_| lifecycle.ready.load(Relaxed))
                    .map_or_else(CacheSnapshot::default, |source| source.snapshot());
                if let Some(observer) = &mut observer {
                    let now = i64::try_from(clock().0).unwrap_or(i64::MAX);
                    observer.observe(&snapshot, home.get(), now, &report);
                }
                lifecycle.mark_settings_gap();
                if failed.load(Relaxed) { break (Err("report_sink_failed"), false); }
            }
        }
    };
    lifecycle.bump.stop();
    report.stop();
    let shutdown = if gateway_done {
        Ok(())
    } else {
        let _ = cancel.send(());
        gateway.await
    };
    if failed.load(Relaxed) {
        return Err("report_sink_failed");
    }
    outcome.and(shutdown).map(|()| false)
}

type Startup = Result<Option<Loaded>, crate::Error>;

// Share the real handoff with the offline harness: only the ordinary result
// may release the config to the writer-capable setup in main.
async fn finish_entry<T, E: From<&'static str>>(
    entry: impl Future<Output = Result<bool, &'static str>>,
    ordinary: impl FnOnce() -> Result<T, E>,
) -> Result<Option<T>, E> {
    if entry.await? {
        ordinary().map(Some)
    } else {
        Ok(None)
    }
}

pub async fn before_setup(entry: Entry, loaded: Result<Loaded, StartupError>) -> Startup {
    let validity = loaded
        .as_ref()
        .map_or_else(StartupError::validity, Loaded::validity);
    let facts = read_facts(entry, validity, |key| {
        let resolved = loaded.as_ref().ok()?.checked_lookup(key).ok()?;
        // The inherited UTF-8 lookup drops non-Unicode env values. A present value
        // is malformed, not absent; retain that distinction without its contents.
        resolved.or_else(|| {
            startup::raw_env(key).map(|_| match key {
                // Blank optional settings can be valid; malformed environment
                // values must not be mistaken for intentionally blank input.
                welcome_config::KEY_JOIN_ROLE_IDS
                | welcome_config::KEY_CHANNEL_LINKS
                | welcome_config::KEY_ROLE_LINKS
                | flash_policy::KEY_CHANNEL_IDS
                | flash_policy::KEY_PING_ROLE_ID
                | flash_policy::KEY_DELAY_SECS
                | flash_policy::KEY_INCLUDE_THREADS
                | bump_policy::KEY_BOT_ID
                | bump_policy::KEY_INTERVAL_SECS
                | bump_config::KEY_CHANNEL_ID
                | bump_config::KEY_ROLE_ID => "\0".into(),
                key if key.starts_with("JOINGATE_") => "\0".into(),
                _ => String::new(),
            })
        })
    });
    let entry = enter(
        facts,
        shadow_report::system_clock,
        shadow_report::stdout_sink,
        async |_, lifecycle, cancel| gateway(lifecycle, cancel).await,
        async {
            tokio::signal::ctrl_c()
                .await
                .map_err(|_| "shadow_signal_failed")
        },
        make_timer,
        make_timer,
    );
    finish_entry(entry, || Ok(loaded?)).await
}

fn make_timer(period: Duration) -> impl AsyncFnMut() {
    use tokio::time::{interval_at, Instant, MissedTickBehavior};
    let mut timer = interval_at(Instant::now() + period, period);
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    async move || {
        timer.tick().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_config::loader::{ConfigFile, Layered};
    use ConfigValidity::*;
    use Entry::*;

    #[test]
    fn pilot_flag_matches_only_an_exact_argument_after_argv_zero() {
        for (argv, pilot) in [
            (vec!["bot", "--unused", "--shadow-pilot"], true),
            (
                vec!["--shadow-pilot", "--shadow-pilot=true", "shadow-pilot"],
                false,
            ),
            (vec!["bot"], false),
        ] {
            assert_eq!(
                matches!(
                    Entry::from_args(argv.into_iter().map(Into::into)),
                    Dedicated
                ),
                pilot
            );
        }
    }

    #[test]
    fn ordinary_invalid_config_never_runs_setup_even_with_master_absent() {
        for validity in [FileCorrupt, UnknownKeyPresent] {
            assert_eq!(
                route(Ordinary, validity, "", forbidden_setup).0,
                Err("config_invalid")
            );
        }
    }

    #[tokio::test]
    async fn shadow_ticks_and_flushes_on_two_clean_starts_without_writes() {
        use std::sync::{Arc, Mutex};
        use std::task::{Context, Poll, Waker};
        let writes = Mutex::new(Vec::new());
        let normal_setup = || {
            writes
                .lock()
                .unwrap()
                .extend(["register commands", "open store"]);
            forbidden_setup();
        };
        // Cross midnight at each stop: the old daily segment retains its
        // reconnect gap, while the newly opened segment flushes as partial.
        for start in [86_330, 172_730] {
            let time = Arc::new(Mutex::new((start, start * 1000)));
            let lines = Arc::new(Mutex::new(Vec::<String>::new()));
            let (clock, output) = (time.clone(), lines.clone());
            let (stop, stopped) = oneshot::channel();
            let (reconnect, reconnected) = oneshot::channel();
            let (beat, mut beats) = tokio::sync::mpsc::unbounded_channel();
            let (started, mut ready) = oneshot::channel();
            let (closed, mut closed_rx) = oneshot::channel();
            let facts = read_facts(Dedicated, Valid, |key| match key {
                "SHADOW_ALL" => Some("true".into()),
                "GUILD_ID" => Some("7".into()),
                "SHADOW_REPORT_INTERVAL_SECS" => Some("61".into()),
                "WELCOME_CHANNEL_ID" => Some("123".into()),
                "WELCOME_TEMPLATE_PATH" => Some("synthetic-template".into()),
                "FLASH_CHANNEL_IDS" => Some("456".into()),
                _ => None,
            });
            let mut entry = std::pin::pin!(enter(
                facts,
                move || *clock.lock().unwrap(),
                move |err, line| {
                    assert!(!err);
                    output.lock().unwrap().push(line.into());
                    Ok(())
                },
                async move |period: Duration,
                            lifecycle: Lifecycle,
                            cancel: oneshot::Receiver<()>| {
                    assert_eq!(period, Duration::from_secs(61));
                    lifecycle.ready();
                    started.send(()).unwrap();
                    reconnected.await.unwrap();
                    lifecycle.reconnect();
                    cancel.await.unwrap();
                    closed.send(()).unwrap();
                    Ok(())
                },
                async { stopped.await.map_err(|_| "fake_stop_closed") },
                |period| {
                    assert_eq!(period, Duration::from_secs(61));
                    async move || beats.recv().await.unwrap()
                },
                |_| async || std::future::pending::<()>().await,
            ));
            let mut cx = Context::from_waker(Waker::noop());
            if let Poll::Ready(result) = entry.as_mut().poll(&mut cx) {
                if result == Ok(true) {
                    normal_setup();
                }
                panic!("shadow returned before starting the gateway/ticker: {result:?}");
            }
            ready.try_recv().unwrap();
            assert!(writes.lock().unwrap().is_empty());
            reconnect.send(()).unwrap();
            assert!(entry.as_mut().poll(&mut cx).is_pending());
            assert!(writes.lock().unwrap().is_empty());
            *time.lock().unwrap() = (start + 61, (start + 61) * 1000);
            beat.send(()).unwrap();
            assert!(entry.as_mut().poll(&mut cx).is_pending());
            assert_eq!(
                lines
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|line| line.starts_with("shadow_interval ")
                        && line.contains("state=unsupported seen=0")
                        && line.ends_with("coverage=gap"))
                    .count(),
                Feature::COUNT - 4 // Bump, flash, welcome and join gate have a shadow state.
            );
            assert_join_row(
                &lines.lock().unwrap(),
                "join_gate",
                "observing seen=0 would=0 skip=0 refuse=0 error=0 reasons=none",
                "gap",
            );
            assert!(lines
                .lock()
                .unwrap()
                .iter()
                .any(|line| line.starts_with("shadow_interval ")
                    && line.contains("feature=bump state=refused cause=config_invalid seen=0 ")
                    && line.ends_with("coverage=gap")));
            assert!(lines
                .lock()
                .unwrap()
                .iter()
                .any(|line| line.starts_with("shadow_interval ")
                    && line.contains("feature=flash state=observing seen=0 ")
                    && line.ends_with("coverage=gap")));
            assert!(lines
                .lock()
                .unwrap()
                .iter()
                .any(|line| line.starts_with("shadow_interval ")
                    && line.contains("feature=welcome state=observing seen=0 ")
                    && line.ends_with("coverage=gap")));
            *time.lock().unwrap() = (start + 71, (start + 71) * 1000);
            stop.send(()).unwrap();
            assert_eq!(entry.as_mut().poll(&mut cx), Poll::Ready(Ok(false)));
            closed_rx.try_recv().unwrap();
            assert!(beat.is_closed());
            assert!(writes.lock().unwrap().is_empty());
            let lines = lines.lock().unwrap();
            for prefix in ["shadow_interval ", "shadow_daily "] {
                assert_eq!(
                    lines
                        .iter()
                        .filter(|line| line.starts_with(prefix)
                            && line.contains("coverage=partial")
                            && line.contains("seen=0"))
                        .count(),
                    Feature::COUNT
                );
            }
        }
    }

    #[tokio::test]
    async fn dock_intervals_feed_the_entry_report_without_writes() {
        use crate::statdocks::runtime::{CacheSnapshot, CachedGuild};
        use std::sync::atomic::AtomicUsize;
        use std::sync::Mutex;
        use std::task::{Context, Poll, Waker};

        #[derive(Default)]
        struct FakeCache(AtomicUsize);
        impl SnapshotSource for FakeCache {
            fn snapshot(&self) -> CacheSnapshot {
                let n = self.0.fetch_add(1, Relaxed);
                let guild = |id| CachedGuild {
                    id,
                    available: true,
                    channel_count: Some(4242424),
                    member_count: Some(19),
                    ..CachedGuild::default()
                };
                let mut guilds = vec![guild(888222)];
                if n < 2 {
                    guilds.push(guild(777111));
                }
                CacheSnapshot::from_guilds(guilds)
            }
        }

        let facts = read_facts(Dedicated, Valid, |key| match key {
            "SHADOW_ALL" => Some("true".into()),
            "GUILD_ID" => Some("777111".into()),
            "STATDOCK_INTERVAL_SECS" => Some("600".into()),
            "STATDOCK_DOCKS" => Some("999333=channels:Sentinel {n}|999444=members:M {n}".into()),
            _ => None,
        });
        let writes = Mutex::new(Vec::new());
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let time = Arc::new(Mutex::new((10_000, 0)));
        let cache = Arc::new(FakeCache::default());
        let (output, clock, source) = (lines.clone(), time.clone(), cache.clone());
        let (stop, stopped) = oneshot::channel();
        let (closed, mut closed_rx) = oneshot::channel();
        let (beat, mut beats) = tokio::sync::mpsc::unbounded_channel();
        let mut entry = std::pin::pin!(enter(
            facts,
            move || *clock.lock().unwrap(),
            move |_, line| {
                output.lock().unwrap().push(line.into());
                Ok(())
            },
            async move |_, lifecycle: Lifecycle, cancel: oneshot::Receiver<()>| {
                assert!(lifecycle.cache_enabled);
                assert!(lifecycle.source.set(source).is_ok());
                lifecycle.ready_guilds([GuildId::new(888222)]);
                assert!(!lifecycle.ready.load(Relaxed));
                lifecycle.ready_guilds([GuildId::new(777111), GuildId::new(888222)]);
                cancel.await.unwrap();
                closed.send(()).unwrap();
                Ok(())
            },
            async { stopped.await.map_err(|_| "fake_stop_closed") },
            |_| async || std::future::pending::<()>().await,
            |period| {
                assert_eq!(period, Duration::from_secs(600));
                async move || beats.recv().await.unwrap()
            },
        ));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(entry.as_mut().poll(&mut cx).is_pending());
        assert_eq!(cache.0.load(Relaxed), 0);
        for n in 1..=3 {
            *time.lock().unwrap() = (10_000 + n * 600, n * 600_000);
            beat.send(()).unwrap();
            assert!(entry.as_mut().poll(&mut cx).is_pending());
            assert_eq!(
                cache.0.load(Relaxed) as u64,
                n,
                "one cache read per dock interval"
            );
        }
        beat.send(()).unwrap();
        stop.send(()).unwrap();
        let result = entry.as_mut().poll(&mut cx);
        if result == Poll::Ready(Ok(true)) {
            writes
                .lock()
                .unwrap()
                .extend(["register commands", "open store"]);
        }
        assert!(writes.lock().unwrap().is_empty());
        assert_eq!(result, Poll::Ready(Ok(false)));
        closed_rx.try_recv().unwrap();
        assert!(beat.is_closed());
        assert_eq!(cache.0.load(Relaxed), 3);
        let lines = lines.lock().unwrap();
        assert_eq!(
            lines
                .iter()
                .filter(|line| *line == FOREIGN_GUILD_LINE)
                .count(),
            1
        );
        assert!(lines.iter().any(|line| line.starts_with("shadow_daily ")
            && line.contains(
                "feature=statdocks state=observing seen=6 would=1 skip=1 refuse=4 error=0"
            )
            && line.contains(
                "reasons=cache_incomplete:4,policy_skip:1,would_rename:1 coverage=gap "
            )));
        for sentinel in ["777111", "888222", "999333", "4242424", "Sentinel"] {
            assert!(!lines.iter().any(|line| line.contains(sentinel)));
        }
    }

    #[tokio::test]
    async fn pilot_entry_keeps_the_write_ledger_empty_across_two_runs() {
        use crate::statdocks::runtime::CachedGuild;
        use std::cell::RefCell;
        use std::sync::atomic::AtomicUsize;
        use std::task::{Context, Poll, Waker};
        use tokio::sync::mpsc;

        #[derive(Default)]
        struct FakeCache(AtomicUsize);
        impl SnapshotSource for FakeCache {
            fn snapshot(&self) -> CacheSnapshot {
                self.0.fetch_add(1, Relaxed);
                CacheSnapshot::from_guilds(vec![CachedGuild {
                    id: 777111,
                    available: true,
                    channel_count: Some(4242424),
                    ..CachedGuild::default()
                }])
            }
        }

        // The ordinary callback represents the writer boundary, not a live bot.
        let writes = RefCell::new(Vec::new());
        let ordinary_setup = || -> Result<(), &'static str> {
            writes.borrow_mut().extend([
                "register/overwrite commands",
                "reply/defer/followup",
                "mutate roles",
                "post messages",
                "delete messages",
                "edit channels",
                "start jobs/open stores",
            ]);
            Ok(())
        };
        fn no_timer(_: Duration) -> fn() -> std::future::Pending<()> {
            panic!("non-pilot route created a timer");
        }
        for (entry, master, expected) in [
            (Ordinary, None, Ok(Some(()))),
            (Dedicated, Some("true"), Err("home_invalid")),
        ] {
            let attempt = enter(
                read_facts(entry, Valid, |key| match key {
                    "SHADOW_ALL" => master.map(str::to_owned),
                    _ => None,
                }),
                || unreachable!("non-pilot route started the clock"),
                |_, _| unreachable!("non-pilot route started reporting"),
                async |_, _, _| unreachable!("non-pilot route connected"),
                std::future::pending(),
                no_timer,
                no_timer,
            );
            assert_eq!(finish_entry(attempt, ordinary_setup).await, expected);
            if matches!(entry, Ordinary) {
                assert_eq!(writes.borrow().len(), 7, "positive control missed writes");
                writes.borrow_mut().clear();
            } else {
                assert!(writes.borrow().is_empty());
            }
        }

        // Context-free event boundary only: no Serenity dispatch or transport.
        for start in [10_000, 20_000] {
            let time = Arc::new(Mutex::new((start, 0)));
            let lines = Arc::new(Mutex::new(Vec::<String>::new()));
            let cache = Arc::new(FakeCache::default());
            let (clock, output, source) = (time.clone(), lines.clone(), cache.clone());
            let (started, mut started_rx) = oneshot::channel();
            let (stop, stopped) = oneshot::channel();
            let (closed, mut closed_rx) = oneshot::channel();
            let (beat, mut beats) = mpsc::unbounded_channel();
            let entry = Entry::from_args(["bot", "--shadow-pilot"].into_iter().map(Into::into));
            let pilot = enter(
                read_facts(entry, Valid, |key| match key {
                    "SHADOW_ALL" => Some("true".into()),
                    "GUILD_ID" => Some("777111".into()),
                    "STATDOCK_INTERVAL_SECS" => Some("600".into()),
                    "STATDOCK_DOCKS" => Some("999333=channels:Sentinel {n}".into()),
                    "WELCOME_CHANNEL_ID" => Some("994433".into()),
                    "WELCOME_TEMPLATE_PATH" => Some("synthetic-welcome-sentinel".into()),
                    "JOIN_ROLE_IDS" => Some("995544".into()),
                    "FLASH_CHANNEL_IDS" => Some("996655".into()),
                    _ => None,
                }),
                move || *clock.lock().unwrap(),
                move |err, line| {
                    assert!(!err);
                    output.lock().unwrap().push(line.into());
                    Ok(())
                },
                async move |_, lifecycle: Lifecycle, cancel: oneshot::Receiver<()>| {
                    assert!(lifecycle.cache_enabled);
                    assert!(lifecycle.source.set(source).is_ok());
                    assert!(started.send(lifecycle).is_ok());
                    cancel.await.unwrap();
                    closed.send(()).unwrap();
                    Ok(())
                },
                async { stopped.await.map_err(|_| "fake_stop_closed") },
                |_| async || std::future::pending::<()>().await,
                |period| {
                    assert_eq!(period, Duration::from_secs(600));
                    async move || beats.recv().await.unwrap()
                },
            );
            let mut run = std::pin::pin!(finish_entry(pilot, ordinary_setup));
            let mut cx = Context::from_waker(Waker::noop());
            let startup = run.as_mut().poll(&mut cx);
            assert!(writes.borrow().is_empty(), "pilot reached ordinary writers");
            assert!(startup.is_pending());
            let lifecycle = started_rx.try_recv().unwrap();
            assert_eq!(lines.lock().unwrap()[0], "shadow_start state=shadow");

            let first_event_line = lines.lock().unwrap().len();
            lifecycle.ready_guilds([GuildId::new(888222), GuildId::new(888333)]);
            assert!(run.as_mut().poll(&mut cx).is_pending());
            lifecycle.ready_guilds([GuildId::new(888222)]);
            assert!(run.as_mut().poll(&mut cx).is_pending());
            assert_eq!(
                &lines.lock().unwrap()[first_event_line..],
                ["shadow_health code=unexpected_guild"]
            );
            assert!(!lifecycle.ready.load(Relaxed));
            assert!(writes.borrow().is_empty());

            *time.lock().unwrap() = (start + 600, 600_000);
            beat.send(()).unwrap();
            assert!(run.as_mut().poll(&mut cx).is_pending());
            assert_eq!(
                cache.0.load(Relaxed),
                0,
                "foreign READY admitted cache reads"
            );

            lifecycle.ready_guilds([GuildId::new(777111), GuildId::new(888222)]);
            assert!(run.as_mut().poll(&mut cx).is_pending());
            assert!(writes.borrow().is_empty());
            for guild in [None, Some(0), Some(888222)] {
                lifecycle.member_join(guild, || panic!("ignored join inspected its member"));
            }
            let mut member = serenity::all::Member::default();
            member.guild_id = GuildId::new(777111);
            member.user.id = serenity::all::UserId::new(87654321);
            member.user.name = "unlogged-member-sentinel".into();
            lifecycle.member_join(Some(member.guild_id.get()), || &member);
            let mut message = serenity::all::Message::default();
            message.id = serenity::all::MessageId::new(87654322);
            message.author.id = member.user.id;
            message.author.name = member.user.name.clone();
            message.content = "unlogged-caption-sentinel".into();
            let attachment: serenity::all::Attachment = serde_json::from_value(serde_json::json!({
                "id": "87654323",
                "filename": "unlogged-filename-sentinel",
                "url": "https://example.invalid/unlogged-url-sentinel",
                "proxy_url": "https://example.invalid/unlogged-proxy-sentinel",
                "size": 1
            }))
            .unwrap();
            message.channel_id = serenity::all::ChannelId::new(996656);
            message.attachments.push(attachment);
            for guild in [None, Some(GuildId::new(888222))] {
                message.guild_id = guild;
                lifecycle.message_create(&message, || panic!("ignored message read cache"));
            }
            message.guild_id = Some(member.guild_id);
            let thread_cache = Cache::default();
            lifecycle.message_from_cache(&thread_cache, &message);
            let attachments = std::mem::take(&mut message.attachments);
            lifecycle.message_create(&message, || ParentLookup::NotThread);
            message.channel_id = serenity::all::ChannelId::new(996655);
            message.attachments = attachments;
            lifecycle.message_create(&message, || panic!("direct match read cache"));
            assert!(writes.borrow().is_empty());
            *time.lock().unwrap() = (start + 1200, 1_200_000);
            beat.send(()).unwrap();
            assert!(run.as_mut().poll(&mut cx).is_pending());
            assert_eq!(cache.0.load(Relaxed), 1);
            assert!(writes.borrow().is_empty());

            lifecycle.reconnect();
            message.channel_id = serenity::all::ChannelId::new(996656);
            let mut guild = serenity::all::Guild::default();
            guild.id = member.guild_id;
            let mut thread = serenity::all::GuildChannel::default();
            thread.id = message.channel_id;
            thread.guild_id = guild.id;
            thread.kind = serenity::all::ChannelType::PublicThread;
            thread.parent_id = Some(serenity::all::ChannelId::new(996655));
            guild.threads.push(thread);
            let mut created: serenity::all::GuildCreateEvent =
                serde_json::from_value(serde_json::to_value(&guild).unwrap()).unwrap();
            thread_cache.update(&mut created);
            lifecycle.message_from_cache(&thread_cache, &message);
            lifecycle.message_create(&message, || ParentLookup::NotThread);
            message.author.bot = true;
            lifecycle.message_create(&message, || ParentLookup::NotThread);
            message.author.bot = false;
            message.webhook_id = Some(serenity::all::WebhookId::new(87654324));
            lifecycle.message_create(&message, || ParentLookup::NotThread);
            member.user.bot = true;
            lifecycle.member_join(Some(member.guild_id.get()), || &member);
            assert!(writes.borrow().is_empty());
            drop(lifecycle);
            assert!(run.as_mut().poll(&mut cx).is_pending());
            assert!(writes.borrow().is_empty());
            *time.lock().unwrap() = (start + 1210, 1_210_000);
            beat.send(()).unwrap(); // A queued tick must lose to stop.
            stop.send(()).unwrap();
            assert_eq!(run.as_mut().poll(&mut cx), Poll::Ready(Ok(None)));
            closed_rx.try_recv().unwrap();
            assert!(beat.is_closed());
            assert_eq!(cache.0.load(Relaxed), 1);
            assert!(writes.borrow().is_empty());

            let lines = lines.lock().unwrap();
            let dock_day = lines
                .iter()
                .find(|line| {
                    line.starts_with("shadow_daily ") && line.contains(" feature=statdocks ")
                })
                .unwrap();
            assert!(
                dock_day.contains("seen=2 would=1 skip=0 refuse=1 error=0"),
                "{dock_day}"
            );
            assert!(
                dock_day.contains("would_rename:1 coverage=gap"),
                "{dock_day}"
            );
            let missing: Vec<_> = [
                concat!(
                    "feature=flash state=observing seen=3 would=2 skip=0 refuse=1 error=0 ",
                    "reasons=facts_unknown:1,would_act:2 coverage=gap"
                ),
                concat!(
                    "feature=welcome state=observing seen=2 would=1 skip=1 refuse=0 error=0 ",
                    "reasons=bot_author:1,would_post:1 coverage=gap"
                ),
            ]
            .into_iter()
            .filter(|expected| {
                !lines
                    .iter()
                    .any(|line| line.starts_with("shadow_daily ") && line.contains(*expected))
            })
            .collect();
            assert!(missing.is_empty(), "missing {missing:?}");
            assert!(lines.iter().any(|line| line.starts_with("shadow_daily ")
                && line.contains(concat!(
                    "feature=join_roles state=observing seen=1 would=0 skip=0 refuse=1 error=0 ",
                    "reasons=facts_unknown:1 coverage=gap"
                ))));
            for sentinel in [
                "777111",
                "888222",
                "888333",
                "999333",
                "4242424",
                "Sentinel",
                "87654321",
                "unlogged-member-sentinel",
                "994433",
                "synthetic-welcome-sentinel",
                "995544",
                "996655",
                "996656",
                "87654322",
                "87654323",
                "87654324",
                "unlogged-caption-sentinel",
                "unlogged-filename-sentinel",
                "unlogged-url-sentinel",
                "unlogged-proxy-sentinel",
            ] {
                assert!(!lines.iter().any(|line| line.contains(sentinel)));
            }
        }
    }

    #[tokio::test]
    async fn bump_confirmation_and_reminder_are_counted_once_per_session() {
        use std::cell::RefCell;
        use std::task::{Context, Poll, Waker};

        let writes = RefCell::new(Vec::new());
        let ordinary = || -> Result<(), &'static str> {
            writes.borrow_mut().extend([
                "register commands",
                "send message or ping role",
                "start job or alert",
                "open store",
            ]);
            Ok(())
        };
        assert_eq!(ordinary(), Ok(()));
        assert_eq!(writes.borrow().len(), 4);
        writes.borrow_mut().clear();

        for (start, confirm) in [(10_000, true), (20_000, false)] {
            let time = Arc::new(Mutex::new((start, 0)));
            let lines = Arc::new(Mutex::new(Vec::<String>::new()));
            let (clock, output) = (time.clone(), lines.clone());
            let (stop, stopped) = oneshot::channel();
            let (started, mut started_rx) = oneshot::channel();
            let (beat, mut beats) = tokio::sync::mpsc::unbounded_channel();
            let facts = read_facts(Dedicated, Valid, |key| match key {
                "SHADOW_ALL" => Some("true".into()),
                "GUILD_ID" => Some("777111".into()),
                "SHADOW_REPORT_INTERVAL_SECS" | "BUMP_INTERVAL_SECS" => Some("600".into()),
                "BUMP_BOT_ID" => Some("87654321".into()),
                "BUMP_CHANNEL_ID" => Some("87654322".into()),
                "BUMP_ROLE_ID" => Some("87654323".into()),
                "BUMP_SUCCESS_MARKER" => Some("synthetic-bump-marker".into()),
                "FLASH_MODE" | "WELCOME_MODE" => Some("off".into()),
                _ => None,
            });
            let entry = enter(
                facts,
                move || *clock.lock().unwrap(),
                move |err, line| {
                    assert!(!err);
                    output.lock().unwrap().push(line.into());
                    Ok(())
                },
                async |_, lifecycle: Lifecycle, cancel: oneshot::Receiver<()>| {
                    lifecycle.ready();
                    assert!(started.send(lifecycle).is_ok());
                    cancel.await.unwrap();
                    Ok(())
                },
                async { stopped.await.map_err(|_| "fake_stop_closed") },
                |_| async move || beats.recv().await.unwrap(),
                |_| async || std::future::pending::<()>().await,
            );
            let mut run = std::pin::pin!(finish_entry(entry, ordinary));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(run.as_mut().poll(&mut cx).is_pending());
            let lifecycle = started_rx.try_recv().unwrap();
            assert!(writes.borrow().is_empty());

            let mut msg = Message::default();
            msg.id = serenity::all::MessageId::new(87654325);
            msg.channel_id = serenity::all::ChannelId::new(87654322);
            msg.author.id = serenity::all::UserId::new(87654321);
            msg.author.name = "synthetic-bump-author".into();
            msg.author.bot = true;
            msg.content = "synthetic-bump-caption".into();
            msg.embeds.push(
                serde_json::from_value(serde_json::json!({
                    "description": "synthetic-bump-marker"
                }))
                .unwrap(),
            );
            let cache = Cache::default();
            *time.lock().unwrap() = (start + 1, 1000);
            for guild in [None, Some(GuildId::new(888222))] {
                msg.guild_id = guild;
                lifecycle.message_from_cache(&cache, &msg);
            }
            msg.guild_id = Some(GuildId::new(777111));
            if confirm {
                let mut skipped = msg.clone();
                skipped.webhook_id = Some(serenity::all::WebhookId::new(87654327));
                lifecycle.message_from_cache(&cache, &skipped);
                skipped.webhook_id = None;
                skipped.author.id = serenity::all::UserId::new(87654328);
                lifecycle.message_from_cache(&cache, &skipped);
                skipped.author.id = msg.author.id;
                skipped.author.bot = false;
                lifecycle.message_from_cache(&cache, &skipped);
                skipped.author.bot = true;
                skipped.embeds.clear();
                lifecycle.message_from_cache(&cache, &skipped);
                lifecycle.message_from_cache(&cache, &msg);
                lifecycle.message_from_cache(&cache, &msg);
                msg.id = serenity::all::MessageId::new(87654320);
                lifecycle.message_from_cache(&cache, &msg);
            }
            assert!(writes.borrow().is_empty());

            for offset in [600, 1200, 1800, 2400] {
                *time.lock().unwrap() = (start + offset, offset * 1000);
                beat.send(()).unwrap();
                assert!(run.as_mut().poll(&mut cx).is_pending());
                assert!(writes.borrow().is_empty());
                if offset == 600 {
                    lifecycle.reconnect();
                    assert!(writes.borrow().is_empty());
                }
            }
            if confirm {
                *time.lock().unwrap() = (start + 2401, 2_401_000);
                msg.id = serenity::all::MessageId::new(87654326);
                lifecycle.message_from_cache(&cache, &msg);
            }
            *time.lock().unwrap() = (start + 3001, 3_001_000);
            beat.send(()).unwrap(); // Stop wins over a queued due check.
            stop.send(()).unwrap();
            assert_eq!(run.as_mut().poll(&mut cx), Poll::Ready(Ok(None)));
            assert!(writes.borrow().is_empty());

            let lines = lines.lock().unwrap();
            let intervals: Vec<_> = lines
                .iter()
                .filter(|line| {
                    line.starts_with("shadow_interval ") && line.contains(" feature=bump ")
                })
                .collect();
            assert!(intervals[0].contains("state=observing"));
            if confirm {
                assert!(intervals[0].contains(concat!(
                    "seen=7 would=1 skip=6 refuse=0 error=0 ",
                    "reasons=already_seen:2,bot_author:1,no_marker:1,not_listing_bot:2,would_act:1"
                )));
                assert!(intervals[1].contains("seen=0"));
                assert!(intervals[1].ends_with("coverage=gap"));
                assert!(intervals[2]
                    .contains("seen=1 would=1 skip=0 refuse=0 error=0 reasons=would_post:1"));
                assert!(intervals[3].contains("seen=0"));
                assert_eq!(
                    intervals
                        .iter()
                        .filter(|line| line.contains("would_post:"))
                        .count(),
                    1
                );
                assert!(lines.iter().any(|line| line.starts_with("shadow_daily ")
                    && line.contains(concat!(
                        "feature=bump state=observing seen=9 would=3 skip=6 refuse=0 error=0 ",
                        "reasons=already_seen:2,bot_author:1,no_marker:1,not_listing_bot:2,would_act:2,would_post:1"
                    ))));
            } else {
                assert!(intervals.iter().all(|line| line.contains("seen=0")));
            }
            for sentinel in ["synthetic-bump-", "8765432", "777111", "888222"] {
                assert!(!lines.iter().any(|line| line.contains(sentinel)));
            }
        }
    }

    #[tokio::test]
    async fn stop_discards_bump_cycle_before_the_next_start() {
        let settings = |key: &str| {
            Some(
                match key {
                    "SHADOW_ALL" => "true",
                    "GUILD_ID" => "777111",
                    "BUMP_INTERVAL_SECS" => "600",
                    "BUMP_BOT_ID" => "87654321",
                    "BUMP_CHANNEL_ID" => "87654322",
                    "BUMP_ROLE_ID" => "87654323",
                    "BUMP_SUCCESS_MARKER" => "synthetic-bump-marker",
                    "FLASH_MODE" | "WELCOME_MODE" => "off",
                    _ => return None,
                }
                .into(),
            )
        };
        let mut msg = Message::default();
        msg.guild_id = Some(GuildId::new(777111));
        msg.channel_id = serenity::all::ChannelId::new(87654322);
        msg.id = serenity::all::MessageId::new(87654324);
        msg.author.id = serenity::all::UserId::new(87654321);
        msg.author.bot = true;
        msg.content = "synthetic-bump-marker".into();

        // The second run starts after the first run's pending reminder was due.
        for start in [10_000, 20_000] {
            let facts = read_facts(Dedicated, Valid, settings);
            let retained = facts.bump.clone();
            let lines = Arc::new(Mutex::new(Vec::<String>::new()));
            let output = lines.clone();
            let (stop, stopped) = oneshot::channel();
            assert_eq!(
                enter(
                    facts,
                    move || (start, 0),
                    move |err, line| {
                        assert!(!err);
                        output.lock().unwrap().push(line.into());
                        Ok(())
                    },
                    async |_, lifecycle: Lifecycle, cancel: oneshot::Receiver<()>| {
                        lifecycle.check_bump_reminder();
                        // Replaying the same confirmation in a clean session is not a skip.
                        lifecycle.message_create(&msg, || panic!("disabled flash read cache"));
                        stop.send(()).unwrap();
                        cancel.await.unwrap();
                        Ok(())
                    },
                    async { stopped.await.map_err(|_| "fake_stop_closed") },
                    |_| async || std::future::pending::<()>().await,
                    |_| async || std::future::pending::<()>().await,
                )
                .await,
                Ok(false)
            );
            assert!(lines.lock().unwrap().iter().any(|line| {
                line.starts_with("shadow_daily ")
                    && line.contains(concat!(
                        "feature=bump state=observing seen=1 would=1 skip=0 refuse=0 error=0 ",
                        "reasons=would_act:1 coverage="
                    ))
            }));
            // Even a handle retained across shutdown cannot access the session state.
            retained.with_cycle(|_, _| panic!("stopped session retained its bump state"));
        }
    }

    #[tokio::test]
    async fn slash_response_is_classified_through_shadow_entry() {
        use crate::bump::discord::tests::slash_response_json;

        let response = slash_response_json();
        let facts = read_facts(Dedicated, Valid, |key| {
            Some(
                match key {
                    "SHADOW_ALL" => "true",
                    "GUILD_ID" => response["guild_id"].as_str().unwrap(),
                    "BUMP_BOT_ID" => response["author"]["id"].as_str().unwrap(),
                    "BUMP_CHANNEL_ID" => response["channel_id"].as_str().unwrap(),
                    "BUMP_ROLE_ID" => "910103",
                    "BUMP_SUCCESS_MARKER" => response["embeds"][0]["description"].as_str().unwrap(),
                    "FLASH_MODE" | "WELCOME_MODE" => "off",
                    _ => return None,
                }
                .into(),
            )
        });
        let mut ordinary = response.clone();
        ordinary
            .as_object_mut()
            .unwrap()
            .remove("interaction_metadata");
        ordinary["type"] = 0.into();
        let mut other_bot = response.clone();
        for field in ["webhook_id", "application_id"] {
            other_bot[field] = "910111".into();
        }
        other_bot["author"]["id"] = "910111".into();
        let mut no_marker = response.clone();
        no_marker["embeds"] = serde_json::json!([]);

        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let output = lines.clone();
        let (stop, stopped) = oneshot::channel();
        assert_eq!(
            enter(
                facts,
                || (10_000, 0),
                move |err, line| {
                    assert!(!err);
                    output.lock().unwrap().push(line.into());
                    Ok(())
                },
                async |_, lifecycle: Lifecycle, cancel: oneshot::Receiver<()>| {
                    let cache = Cache::default();
                    for payload in [ordinary, other_bot, no_marker, response.clone(), response] {
                        let message =
                            serde_json::from_value(payload).expect("synthetic message parses");
                        lifecycle.message_from_cache(&cache, &message);
                    }
                    stop.send(()).unwrap();
                    cancel.await.unwrap();
                    Ok(())
                },
                async { stopped.await.map_err(|_| "fake_stop_closed") },
                |_| async || std::future::pending::<()>().await,
                |_| async || std::future::pending::<()>().await,
            )
            .await,
            Ok(false)
        );
        let lines = lines.lock().unwrap();
        let bump = lines
            .iter()
            .find(|line| line.starts_with("shadow_daily ") && line.contains(" feature=bump "))
            .expect("bump daily report");
        assert!(
            bump.contains(concat!(
                "seen=5 would=1 skip=4 refuse=0 error=0 ",
                "reasons=already_seen:1,bot_author:1,no_marker:1,not_listing_bot:1,would_act:1 "
            )),
            "unexpected bump counters: {bump}"
        );
        assert!(lines
            .iter()
            .all(|line| !line.contains("9101") && !line.contains("synthetic-")));
    }

    const JOIN_NOW: u64 = 1_800_000_000;
    const ALLOWED: &str = "observing seen=1 would=0 skip=1 refuse=0 error=0 reasons=allowed:1";
    const UNKNOWN: &str =
        "observing seen=1 would=0 skip=0 refuse=1 error=0 reasons=facts_unknown:1";
    const WOULD: &str = "observing seen=1 would=1 skip=0 refuse=0 error=0 reasons=";
    const WELCOME: &str = "observing seen=1 would=1 skip=0 refuse=0 error=0 reasons=would_post:1";
    const OFF: &str = "off seen=0 would=0 skip=0 refuse=0 error=0 reasons=none";
    const INVALID: &str =
        "refused cause=config_invalid seen=0 would=0 skip=0 refuse=0 error=0 reasons=none";

    fn join_member(days_old: u64) -> Member {
        // Synthetic snowflake: timestamp since the Discord epoch, plus one sequence bit.
        let created = ((JOIN_NOW - days_old * 86_400) * 1000 - 1_420_070_400_000) << 22;
        let mut member = Member::default();
        member.guild_id = GuildId::new(7);
        member.user.id = serenity::all::UserId::new(created | 1);
        member.user.name = "synthetic-username".into();
        member.nick = Some("synthetic-display-name".into());
        member
    }

    async fn report_join(member: Member, pairs: &[(&str, &str)]) -> Vec<String> {
        let facts = read_facts(Dedicated, Valid, |key| {
            pairs
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| *value)
                .or(match key {
                    "SHADOW_ALL" => Some("true"),
                    "GUILD_ID" => Some("7"),
                    "FLASH_MODE" | "BUMP_MODE" => Some("off"),
                    "WELCOME_CHANNEL_ID" => Some("123"),
                    "WELCOME_TEMPLATE_PATH" => Some("synthetic-template"),
                    _ => None,
                })
                .map(str::to_owned)
        });
        let lines = Arc::new(Mutex::new(Vec::new()));
        let sink = lines.clone();
        let user_id = member.user.id.to_string();
        assert_eq!(
            enter(
                facts,
                || (JOIN_NOW, 0),
                move |err, line| {
                    assert!(!err);
                    sink.lock().unwrap().push(line.to_owned());
                    Ok(())
                },
                async |_, lifecycle: Lifecycle, _| {
                    lifecycle.member_join(Some(8), || panic!("foreign join read member"));
                    lifecycle.member_join(Some(member.guild_id.get()), || &member);
                    Ok(())
                },
                std::future::pending(),
                |_| async || std::future::pending::<()>().await,
                |_| async || std::future::pending::<()>().await,
            )
            .await,
            Ok(false)
        );
        let lines = Arc::try_unwrap(lines).unwrap().into_inner().unwrap();
        assert!(lines
            .iter()
            .all(|line| !line.contains("synthetic-") && !line.contains(&user_id)));
        lines
    }

    fn assert_join_row(lines: &[String], feature: &str, expected: &str, coverage: &str) {
        let marker = format!(" feature={feature} state=");
        let rows: Vec<_> = lines
            .iter()
            .filter(|line| line.starts_with("shadow_interval "))
            .filter_map(|line| line.split_once(&marker).map(|(_, suffix)| suffix))
            .collect();
        assert_eq!(rows, [format!("{expected} coverage={coverage}")]);
    }

    #[tokio::test]
    async fn join_gate_inherits_shadow_and_uses_snowflake_age_against_the_clock() {
        let settings = &[("JOINGATE_YOUNG_ACCOUNT", "kick"), ("WELCOME_MODE", "off")];
        for (days, expected) in [(1, format!("{WOULD}would_kick:1")), (30, ALLOWED.into())] {
            let lines = report_join(join_member(days), settings).await;
            assert_join_row(&lines, "join_gate", &expected, "partial");
            assert_join_row(&lines, "welcome", OFF, "partial");
        }
    }

    #[tokio::test]
    async fn join_gate_maps_each_event_decision_once() {
        use serenity::all::UserPublicFlags;
        let mut bot = join_member(30);
        bot.user.bot = true;
        let mut unverified = bot.clone();
        unverified.user.public_flags = Some(UserPublicFlags::empty());
        let mut verified = bot.clone();
        verified.user.public_flags = Some(UserPublicFlags::VERIFIED_BOT);
        let mut avatar = join_member(30);
        avatar.user.avatar = Some("0123456789abcdef0123456789abcdef".parse().unwrap());
        let login = &[
            ("JOINGATE_USERNAME_LIST_ACTION", "timeout"),
            ("JOINGATE_USERNAME_LIST", "=synthetic-username"),
        ];
        let display = &[
            ("JOINGATE_USERNAME_LIST_ACTION", "timeout"),
            ("JOINGATE_USERNAME_LIST", "=synthetic-display-name"),
        ];
        let no_avatar = &[("JOINGATE_NO_AVATAR", "log")][..];
        let unverified_filter = &[("JOINGATE_UNVERIFIED_BOT", "pending")][..];
        for (member, settings, expected) in [
            (join_member(30), no_avatar, format!("{WOULD}would_log:1")),
            (avatar, no_avatar, ALLOWED.into()),
            (
                join_member(30),
                &login[..],
                format!("{WOULD}would_timeout:1"),
            ),
            (
                join_member(30),
                &display[..],
                format!("{WOULD}would_timeout:1"),
            ),
            (join_member(30), &[][..], ALLOWED.into()),
            (
                bot.clone(),
                &[("JOINGATE_BOT_ADDED", "kick")][..],
                UNKNOWN.into(),
            ),
            (bot, unverified_filter, UNKNOWN.into()),
            (
                unverified,
                unverified_filter,
                format!("{WOULD}would_pending:1"),
            ),
            (verified, unverified_filter, ALLOWED.into()),
        ] {
            let lines = report_join(member, settings).await;
            assert_join_row(&lines, "join_gate", &expected, "partial");
        }
    }

    #[tokio::test]
    async fn join_gate_and_welcome_are_independent() {
        for (setting, join_gate, welcome, coverage) in [
            (("JOINGATE_MODE", "off"), OFF, WELCOME, "partial"),
            (
                ("JOINGATE_NO_AVATAR", "synthetic-invalid-action"),
                INVALID,
                WELCOME,
                "gap",
            ),
            (("JOINGATE_MODE", "invalid"), INVALID, WELCOME, "gap"),
            (
                ("WELCOME_CHANNEL_ID", "synthetic-invalid-channel"),
                ALLOWED,
                INVALID,
                "gap",
            ),
            (("WELCOME_MODE", "off"), ALLOWED, OFF, "partial"),
        ] {
            let lines = report_join(join_member(30), &[setting]).await;
            assert_join_row(&lines, "join_gate", join_gate, coverage);
            assert_join_row(&lines, "welcome", welcome, coverage);
            assert_eq!(
                lines.iter().any(|line| line
                    == "shadow_state feature=join_gate state=refused cause=config_invalid"),
                join_gate == INVALID
            );
        }
    }

    #[tokio::test]
    async fn pilot_gateway_builder_requests_intents_only_for_resolved_shadow_modes() {
        for (mode, channel, members, refused) in [
            (Some("off"), Some("123"), false, false),
            (Some("invalid"), Some("123"), false, true),
            (Some("shadow"), Some("123"), true, false),
            (None, Some("123"), true, false),
            (Some("shadow"), None, true, true),
            (None, Some("unusable-channel-sentinel"), true, true),
        ] {
            for flash in [
                (Some("off"), Some("456"), false, false),
                (Some("invalid"), Some("456"), false, true),
                (Some("shadow"), Some("456"), true, false),
                (None, Some("456"), true, false),
                (Some("shadow"), None, true, true),
                (None, Some("unusable-channel-sentinel"), true, true),
            ] {
                for bump in [
                    (Some("off"), Some("654"), false, false),
                    (Some("invalid"), Some("654"), false, true),
                    (Some("shadow"), Some("654"), true, false),
                    (None, Some("654"), true, false),
                    (Some("shadow"), None, true, true),
                    (None, Some("invalid-bot-sentinel"), true, true),
                ] {
                    for join_gate in [
                        (Some("off"), None, false, false),
                        (Some("invalid"), None, false, true),
                        (Some("shadow"), None, true, false),
                        (None, None, true, false),
                        (None, Some("synthetic-invalid-action"), true, true),
                    ] {
                        assert_pilot_intents(
                            (mode, channel, members, refused),
                            flash,
                            bump,
                            join_gate,
                        )
                        .await;
                    }
                }
            }
        }
    }

    type IntentFixture = (Option<&'static str>, Option<&'static str>, bool, bool);

    async fn assert_pilot_intents(
        welcome: IntentFixture,
        flash: IntentFixture,
        bump: IntentFixture,
        join_gate: IntentFixture,
    ) {
        let (mode, channel, members, refused) = welcome;
        let (flash_mode, flash_channels, messages, flash_refused) = flash;
        let (bump_mode, bump_bot, bump_messages, bump_refused) = bump;
        let (gate_mode, gate_filter, gate_members, gate_refused) = join_gate;
        let settings_gap = (members && refused)
            || (messages && flash_refused)
            || (bump_messages && bump_refused)
            || gate_refused;
        {
            let facts = read_facts(Dedicated, Valid, |key| match key {
                "SHADOW_ALL" => Some("true".into()),
                "GUILD_ID" => Some("7".into()),
                "WELCOME_MODE" => mode.map(str::to_owned),
                "WELCOME_CHANNEL_ID" => channel.map(str::to_owned),
                "WELCOME_TEMPLATE_PATH" => Some("synthetic-template".into()),
                "FLASH_MODE" => flash_mode.map(str::to_owned),
                "FLASH_CHANNEL_IDS" => flash_channels.map(str::to_owned),
                "BUMP_MODE" => bump_mode.map(str::to_owned),
                "BUMP_BOT_ID" => bump_bot.map(str::to_owned),
                "BUMP_CHANNEL_ID" => Some("655".into()),
                "BUMP_ROLE_ID" => Some("656".into()),
                "JOINGATE_MODE" => gate_mode.map(str::to_owned),
                "JOINGATE_NO_AVATAR" => gate_filter.map(str::to_owned),
                _ => None,
            });
            let mut expected = if members || gate_members {
                GatewayIntents::GUILDS | GatewayIntents::GUILD_MEMBERS
            } else {
                GatewayIntents::GUILDS
            };
            if messages || bump_messages {
                expected |= GatewayIntents::GUILD_MESSAGES | GatewayIntents::MESSAGE_CONTENT;
            }
            let lines = Arc::new(Mutex::new(Vec::<String>::new()));
            let output = lines.clone();
            let connected = std::cell::Cell::new(false);
            assert_eq!(
                enter(
                    facts,
                    || (0, 0),
                    move |err, line| {
                        assert!(!err);
                        output.lock().unwrap().push(line.into());
                        Ok(())
                    },
                    async |_, lifecycle: Lifecycle, _| {
                        if (refused || !members) && (gate_refused || !gate_members) {
                            lifecycle.member_join(Some(7), || {
                                panic!("unavailable observer read member")
                            });
                        }
                        // Inspect the real builder without awaiting it (no HTTP or gateway).
                        let builder = gateway_builder("synthetic-fixture", lifecycle);
                        assert_eq!(
                            builder.get_intents(),
                            expected,
                            "welcome={welcome:?}, flash={flash:?}, bump={bump:?}"
                        );
                        let cache = builder.get_cache_settings();
                        assert_eq!(cache.max_messages, 0);
                        assert_eq!(cache.cache_guilds, messages && !flash_refused);
                        assert!(!cache.cache_channels && !cache.cache_users);
                        connected.set(true);
                        Ok(())
                    },
                    std::future::pending(),
                    |_| async || std::future::pending::<()>().await,
                    |_| async || std::future::pending::<()>().await,
                )
                .await,
                Ok(false)
            );
            assert!(connected.get());
            let lines = lines.lock().unwrap();
            assert_eq!(
                lines.iter().any(|line| line
                    == "shadow_state feature=welcome state=refused cause=config_invalid"),
                refused
            );
            assert_eq!(
                lines.iter().any(|line| line.starts_with("shadow_interval ")
                    && line.contains("feature=welcome state=refused cause=config_invalid seen=0 ")
                    && line.ends_with("coverage=gap")),
                refused && settings_gap
            );
            assert_eq!(
                lines
                    .iter()
                    .any(|line| line
                        == "shadow_state feature=flash state=refused cause=config_invalid"),
                flash_refused
            );
            assert_eq!(
                lines.iter().any(|line| line.starts_with("shadow_interval ")
                    && line.contains("feature=flash state=refused cause=config_invalid seen=0 ")
                    && line.ends_with("coverage=gap")),
                flash_refused && settings_gap
            );
            assert_eq!(
                lines
                    .iter()
                    .any(|line| line
                        == "shadow_state feature=bump state=refused cause=config_invalid"),
                bump_refused
            );
            assert_eq!(
                lines.iter().any(|line| line.starts_with("shadow_interval ")
                    && line.contains("feature=bump state=refused cause=config_invalid seen=0 ")
                    && line.ends_with("coverage=gap")),
                bump_refused && settings_gap
            );
            assert!(!lines.iter().any(|line| line.contains("sentinel")));
        }
    }

    type Trace = (Result<bool, &'static str>, Vec<String>);
    fn route(entry: Entry, valid: ConfigValidity, text: &str, setup: impl FnOnce()) -> Trace {
        let input = ConfigFile::parse(text).unwrap();
        let (file, env) = (Some(&input), &|_: &str| None);
        let lookup = Layered { file, env };
        let mut lines = Vec::new();
        let facts = read_facts(entry, valid, |key| lookup.get(key));
        let result = gate(&facts, |err, line| {
            assert!(!err);
            lines.push(line.to_owned());
            Ok(())
        })
        .map(|selection| matches!(selection, Selection::Normal));
        if result == Ok(true) {
            setup();
        }
        (result, lines)
    }

    fn forbidden_setup() {
        panic!("normal setup reached its store opener");
    }

    #[test]
    fn ordinary_defaults_and_false_keep_normal_startup() {
        for settings in ["", "SHADOW_ALL = false\nSTATDOCK_MODE = 'live'"] {
            let ran = std::cell::Cell::new(false);
            let result = route(Ordinary, Valid, settings, || ran.set(true));
            assert_eq!(result, (Ok(true), vec![]));
            assert!(ran.get());
        }
    }

    #[test]
    fn pilot_with_unresolved_or_false_master_is_idle() {
        for (settings, code) in [
            ("", "master_absent"),
            ("SHADOW_ALL = false", "master_false"),
        ] {
            let (result, lines) = route(Dedicated, Valid, settings, forbidden_setup);
            assert_eq!(result, Ok(false));
            assert_eq!(lines[0], format!("shadow_start state=idle code={code}"));
        }
    }

    #[test]
    fn bad_startup_facts_never_run_normal_setup() {
        const ENTRY: &str = "dedicated_entry_required";
        const ON: &str = "SHADOW_ALL = true";
        for (entry, validity, settings, code) in [
            (Ordinary, Valid, ON, ENTRY),
            (Ordinary, Valid, "SHADOW_ALL = ''", ENTRY),
            (Dedicated, Valid, "SHADOW_ALL = ''", "master_invalid"),
            (Dedicated, FileCorrupt, "", "config_invalid"),
            (Dedicated, UnknownKeyPresent, ON, "config_invalid"),
            (Dedicated, Valid, ON, "home_invalid"),
        ] {
            let (result, _) = route(entry, validity, settings, forbidden_setup);
            assert_eq!(result, Err(code));
        }
        let interval = "SHADOW_REPORT_INTERVAL_SECS = 59";
        for (setting, code) in [
            (interval, "shadow_interval_invalid"),
            ("BUMP_MODE = 'live'", "live_conflict"),
            ("FLASH_MODE = 'live'", "live_conflict"),
            ("STATDOCK_MODE = 'live'", "live_conflict"),
            ("TICKETS_ENABLED = true", "live_conflict"),
        ] {
            let settings = format!("{ON}\nGUILD_ID = 7\n{setting}");
            let (result, _) = route(Dedicated, Valid, &settings, forbidden_setup);
            assert_eq!(result, Err(code));
        }
    }

    #[test]
    fn shadow_reports_only_registered_codes_and_never_runs_normal_setup() {
        let settings = "SHADOW_ALL = true\nGUILD_ID = 882710\nVC_MODE = 'off'\nSTATDOCK_MODE = 'shadow'\nBUMP_MODE = 'sentinel-name-and-content'";
        let (result, lines) = route(Dedicated, Valid, settings, forbidden_setup);
        assert_eq!(result, Ok(false));
        assert_eq!(lines[0], "shadow_start state=shadow");
        assert_eq!(lines.len(), Feature::COUNT + 1);
        for (feature, line) in Feature::ALL.iter().zip(&lines[1..]) {
            let state = match feature {
                Feature::VoiceRooms | Feature::VoiceControls => "off",
                Feature::Bump | Feature::Flash | Feature::Welcome => "refused code=config_invalid",
                Feature::JoinGate => "observing",
                _ => "unsupported",
            };
            let feature = feature.code();
            assert_eq!(
                line,
                &format!("shadow_status feature={feature} state={state}")
            );
        }
    }
}

// SCOPE-CH: flash and bump watch only their configured channels.
#[cfg(test)]
mod scope_ch_tests {
    use super::*;

    const HOME: u64 = 777_111;
    const FOREIGN: u64 = 888_222;
    const FLASH_CH: u64 = 996_655;
    const OTHER_CH: u64 = 996_656;
    const THREAD_FLASH: u64 = 996_657;
    const THREAD_OTHER: u64 = 996_658;
    const BUMP_CH: u64 = 87_654_322;
    const BUMP_BOT: u64 = 87_654_321;
    const WOULD: &str = "seen=1 would=1 skip=0 refuse=0 error=0 reasons=would_act:1";
    const SILENT: &str = "seen=0 would=0 skip=0 refuse=0 error=0 reasons=none";
    const UNKNOWN: &str = "seen=1 would=0 skip=0 refuse=1 error=0 reasons=facts_unknown:1";
    const SKIP: &str = "seen=1 would=0 skip=1 refuse=0 error=0 reasons=other_channel:1";
    const NONE: &[(&str, &str)] = &[];
    const THREADS_OFF: &[(&str, &str)] = &[("FLASH_INCLUDE_THREADS", "false")];
    const BASE: [(&str, &str); 3] = [
        ("SHADOW_ALL", "true"),
        ("GUILD_ID", "777111"),
        ("FLASH_CHANNEL_IDS", "996655"),
    ];
    const BUMP: [(&str, &str); 4] = [
        ("BUMP_BOT_ID", "87654321"),
        ("BUMP_CHANNEL_ID", "87654322"),
        ("BUMP_ROLE_ID", "87654323"),
        ("BUMP_SUCCESS_MARKER", "synthetic-bump-marker"),
    ];

    fn observer(extra: &[(&str, &str)]) -> (Lifecycle, Arc<Mutex<Vec<String>>>) {
        let facts = read_facts(Entry::Dedicated, ConfigValidity::Valid, |key| {
            BASE.iter()
                .chain(extra)
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_string())
        });
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let output = lines.clone();
        let report = Arc::new(
            ShadowReport::new(
                || (10_000, 0),
                move |err, line| {
                    assert!(!err);
                    output.lock().unwrap().push(line.to_string());
                    Ok(())
                },
                900,
            )
            .unwrap(),
        );
        for &feature in Feature::ALL {
            report.set_state(feature, feature_state(&facts, feature));
        }
        let lifecycle = Lifecycle {
            home: GuildId::new(HOME),
            ready: Arc::default(),
            report,
            source: Arc::default(),
            cache_enabled: false,
            foreign: Arc::default(),
            welcome: facts.welcome,
            join_gate: facts.join_gate,
            flash: facts.flash,
            bump: facts.bump,
            event_clock: Arc::new(|| 10_000),
        };
        (lifecycle, lines)
    }

    fn message(channel: u64, guild: Option<u64>, attachment: bool) -> Message {
        let mut m = Message::default();
        m.id = serenity::all::MessageId::new(5_000_001);
        m.channel_id = serenity::all::ChannelId::new(channel);
        m.guild_id = guild.map(GuildId::new);
        m.author.id = serenity::all::UserId::new(5_000_002);
        if attachment {
            let raw = serde_json::json!({"id": "5000003", "size": 1, "filename": "a.png",
                "url": "https://example.invalid/a", "proxy_url": "https://example.invalid/a"});
            let attachment: serenity::all::Attachment = serde_json::from_value(raw).unwrap();
            m.attachments.push(attachment);
        }
        m
    }

    fn bump_message(channel: u64, guild: Option<u64>, id: u64) -> Message {
        let mut m = message(channel, guild, false);
        m.id = serenity::all::MessageId::new(id);
        m.author.id = serenity::all::UserId::new(BUMP_BOT);
        m.author.bot = true;
        m.content = "synthetic-bump-marker".into();
        m
    }

    fn row(lines: &[String], feature: &str) -> String {
        lines
            .iter()
            .find(|line| {
                line.starts_with("shadow_daily ") && line.contains(&format!(" feature={feature} "))
            })
            .cloned()
            .unwrap_or_else(|| panic!("no daily row for {feature}"))
    }

    #[test]
    fn flash_counts_only_a_configured_channel_or_a_thread_of_one() {
        let plain = ParentLookup::NotThread;
        let unresolved = ParentLookup::Unavailable;
        let flash_thread = ParentLookup::Parent(FLASH_CH);
        let elsewhere = ParentLookup::Parent(OTHER_CH);
        for (channel, lookup, attachment, extra, expected) in [
            (OTHER_CH, plain, true, NONE, SILENT),
            (THREAD_OTHER, elsewhere, true, NONE, SILENT),
            (OTHER_CH, unresolved, false, NONE, SILENT),
            (FLASH_CH, plain, true, NONE, WOULD),
            (THREAD_FLASH, flash_thread, true, NONE, WOULD),
            (THREAD_FLASH, flash_thread, true, THREADS_OFF, SKIP),
            (OTHER_CH, unresolved, true, NONE, UNKNOWN),
        ] {
            let (lifecycle, lines) = observer(extra);
            let message = message(channel, Some(HOME), attachment);
            lifecycle.message_create(&message, || lookup);
            lifecycle.report.stop();
            let lines = lines.lock().unwrap();
            let row = row(&lines, "flash");
            assert!(row.contains(expected), "{row}");
        }
    }

    #[test]
    fn bump_and_flash_watch_their_own_channels_independently() {
        let in_bump = bump_message(BUMP_CH, Some(HOME), 5_000_010);
        let in_flash = message(FLASH_CH, Some(HOME), true);
        let in_other = message(OTHER_CH, Some(HOME), true);
        for (message, bump_row, flash_row) in [
            (in_bump, WOULD, SILENT),
            (in_flash, SILENT, WOULD),
            (in_other, SILENT, SILENT),
        ] {
            let (lifecycle, lines) = observer(&BUMP);
            lifecycle.message_create(&message, || ParentLookup::NotThread);
            lifecycle.report.stop();
            let lines = lines.lock().unwrap();
            let bump = row(&lines, "bump");
            let flash = row(&lines, "flash");
            assert!(bump.contains(bump_row), "{bump}");
            assert!(flash.contains(flash_row), "{flash}");
        }
    }

    #[test]
    fn a_foreign_guild_and_a_dm_never_reach_a_channel_check() {
        let (lifecycle, lines) = observer(&BUMP);
        for guild in [None, Some(FOREIGN)] {
            let flash = message(FLASH_CH, guild, true);
            let bump = bump_message(BUMP_CH, guild, 5_000_020);
            lifecycle.message_create(&flash, || panic!("read the parent"));
            lifecycle.message_create(&bump, || panic!("read the parent"));
        }
        lifecycle.report.stop();
        let lines = lines.lock().unwrap();
        let flash = row(&lines, "flash");
        let bump = row(&lines, "bump");
        assert!(flash.contains(SILENT), "{flash}");
        assert!(bump.contains(SILENT), "{bump}");
    }

    #[test]
    fn the_thread_parent_is_read_from_the_cache_and_never_from_rest() {
        let (lifecycle, lines) = observer(NONE);
        let cache = Cache::default();
        let mut guild = serenity::all::Guild::default();
        guild.id = GuildId::new(HOME);
        let mut thread = serenity::all::GuildChannel::default();
        thread.id = serenity::all::ChannelId::new(THREAD_FLASH);
        thread.guild_id = guild.id;
        thread.kind = serenity::all::ChannelType::PublicThread;
        thread.parent_id = Some(serenity::all::ChannelId::new(FLASH_CH));
        guild.threads.push(thread);
        let mut created: serenity::all::GuildCreateEvent =
            serde_json::from_value(serde_json::to_value(&guild).unwrap()).unwrap();
        cache.update(&mut created);
        lifecycle.message_from_cache(&cache, &message(THREAD_FLASH, Some(HOME), true));
        lifecycle.message_from_cache(&Cache::default(), &message(OTHER_CH, Some(HOME), true));
        lifecycle.message_from_cache(&Cache::default(), &message(OTHER_CH, Some(HOME), false));
        lifecycle.report.stop();
        let lines = lines.lock().unwrap();
        let row = row(&lines, "flash");
        let expected = "seen=2 would=1 skip=0 refuse=1 error=0 reasons=facts_unknown:1,would_act:1";
        assert!(row.contains(expected), "{row}");
    }
}
