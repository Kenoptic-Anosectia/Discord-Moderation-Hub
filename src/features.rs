//! Feature registry (W1, `docs/verification/WIRING-A.md`).
//!
//! One place that knows which optional features are enabled, owns the state
//! they share (the core database and the durable job runner) and hands every
//! gateway event to them before the logger sees it.
//!
//! The decisions are pure functions over plain values ([`guild_filter`],
//! [`guild_allows`], [`plan`], [`report_counts`], [`build_facts`]); only
//! [`event_guild`], [`message_gate`], [`Features`] and [`TokioJobStarter`]
//! touch serenity, SQLite or tokio. The registry is generic over the context
//! type `X` and the data type `D` that the bot passes to its handlers, so it
//! can be tested without a Discord connection.
//!
//! No real feature is registered yet (`production_features` is empty): with
//! every feature off the registry opens no database, starts no runner and
//! `dispatch` returns at once.

use crate::bump::config::{self as bump_config, BumpSettings};
use crate::bump::discord::{self as bump_discord, BumpHook, BumpRuntime};
use crate::config::{
    Config, CORE_DB_PATH_KEY, GUILD_ID_KEY, LOG_EXCLUDED_CATEGORY_IDS_KEY,
    LOG_EXCLUDED_CHANNEL_IDS_KEY, PROTECTED_ROLE_IDS_KEY,
};
use crate::embeds::config::{self as embed_config, EmbedConfig};
use crate::embeds::discord::{self as embed_discord, embed_runtime, EmbedHook, EmbedRuntime};
use crate::flash::config::{self as flash_config, FlashConfigErrorKind, FlashSettings};
use crate::flash::runtime::{FlashDeps, FlashFeature, SerenityFlashPorts};
use crate::jobs::queue::{self, ReconcileOutcome, Report};
use crate::jobs::runner::{BoxFuture, Registry, Runner, RunnerConfig, RunnerError, SystemClock};
use crate::preflight;
use crate::preflight_wiring::{startup_preflight, FactSource};
use crate::privacy_scope::{self, ChannelFacts, LogDecision, ParentResolution, Scope};
use crate::role_menus::reactions::{
    self, ReactionEnv, ReactionRolesFeature, ReactionServices, SafewordLookup,
};
use crate::roles::grant::{RoleWriter, Sleeper};
use crate::roles::runtime::RoleSource;
use crate::safeword::command::CommandConfig;
use crate::safeword::config::{self as safeword_config, SafewordConfig};
use crate::safeword::discord::{
    RuntimeDeps, SafewordHook, SafewordRuntime, SharedStore, StoreSpec,
};
use crate::settings::{parse_id_list, parse_mode, Mode};
use crate::storage;
use crate::tickets::privacy::{ChannelLookup, Lookup};
use crate::welcome::config::{self as welcome_config, WelcomeConfig};
use crate::welcome::discord::{WelcomeJobs, WelcomePorts};
use crate::welcome::render::{IdMap, WelcomeTemplate};
use crate::welcome::runtime::{
    validate_join_roles, GrantPolicy, GuildLookup, MessageSender, StaffAlerter, WelcomeFeature,
    WelcomeRuntime,
};
use poise::serenity_prelude as serenity;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A cheap, cloneable callback (wake the job runner, stop the job runner).
pub type JobSignal = Arc<dyn Fn() + Send + Sync>;

/// How long `stop` waits beyond the runner's own shutdown grace.
const STOP_MARGIN: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------------------
// Guild filter (pure)
// ---------------------------------------------------------------------------

/// Which guilds feature dispatch serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuildFilter {
    /// `GUILD_ID` is not set: every guild is served.
    Any,
    /// `GUILD_ID` is set: only this guild is served.
    Only(u64),
    /// `GUILD_ID` was set but is unusable: no event is served.
    Closed,
}

/// What an event says about the guild it belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventGuild {
    /// The payload names this guild.
    Guild(u64),
    /// The event kind can carry a guild id and this one does not (a DM).
    NoGuild,
    /// The event kind has no guild by nature (gateway-level events).
    NotGuildBound,
    /// The classifier does not know this event kind.
    Unknown,
}

/// Derives the filter from the parsed `GUILD_ID` and the list of unusable keys.
///
/// A `GUILD_ID` that was set but could not be read closes the filter: a typo
/// must never widen the scope to every guild.
pub fn guild_filter(guild_id: Option<u64>, invalid_keys: &[&str]) -> GuildFilter {
    if invalid_keys.contains(&GUILD_ID_KEY) {
        return GuildFilter::Closed;
    }
    match guild_id {
        Some(id) => GuildFilter::Only(id),
        None => GuildFilter::Any,
    }
}

/// True when a feature may see an event of this guild.
///
/// With a single guild configured only an event that provably belongs to it
/// passes, plus events that have no guild by nature. An event with no guild
/// id (a DM) or of an unclassified kind is not passed.
pub fn guild_allows(filter: GuildFilter, event: EventGuild) -> bool {
    match filter {
        GuildFilter::Any => true,
        GuildFilter::Closed => false,
        GuildFilter::Only(wanted) => match event {
            EventGuild::Guild(id) => id == wanted,
            EventGuild::NotGuildBound => true,
            EventGuild::NoGuild | EventGuild::Unknown => false,
        },
    }
}

/// Reads the guild of an event. Only the event kinds listed here are
/// classified; every other kind is `Unknown` (and so refused by a configured
/// filter) until a feature card that needs it adds it.
pub fn event_guild(event: &serenity::FullEvent) -> EventGuild {
    use serenity::FullEvent as E;
    let maybe = |g: Option<serenity::GuildId>| {
        g.map_or(EventGuild::NoGuild, |g| EventGuild::Guild(g.get()))
    };
    let some = |g: serenity::GuildId| EventGuild::Guild(g.get());
    match event {
        E::Message { new_message } => maybe(new_message.guild_id),
        E::MessageUpdate { event, new, .. } => maybe(
            event
                .guild_id
                .or_else(|| new.as_ref().and_then(|m| m.guild_id)),
        ),
        E::MessageDelete { guild_id, .. } | E::MessageDeleteBulk { guild_id, .. } => {
            maybe(*guild_id)
        }
        E::ReactionAdd { add_reaction } => maybe(add_reaction.guild_id),
        E::ReactionRemove { removed_reaction } => maybe(removed_reaction.guild_id),
        E::VoiceStateUpdate { new, .. } => maybe(new.guild_id),
        E::InviteCreate { data } => maybe(data.guild_id),
        E::InviteDelete { data } => maybe(data.guild_id),
        E::InteractionCreate { interaction } => maybe(interaction.guild_id()),
        E::GuildMemberAddition { new_member } => some(new_member.guild_id),
        E::GuildMemberRemoval { guild_id, .. } => some(*guild_id),
        E::GuildMemberUpdate { event, .. } => some(event.guild_id),
        E::GuildRoleCreate { new } => some(new.guild_id),
        E::GuildRoleUpdate { new, .. } => some(new.guild_id),
        E::GuildRoleDelete { guild_id, .. } => some(*guild_id),
        E::ChannelCreate { channel } => some(channel.guild_id),
        E::ChannelUpdate { new, .. } => some(new.guild_id),
        E::ChannelDelete { channel, .. } => some(channel.guild_id),
        E::CategoryCreate { category } | E::CategoryDelete { category } => some(category.guild_id),
        E::ThreadCreate { thread } => some(thread.guild_id),
        E::ThreadUpdate { new, .. } => some(new.guild_id),
        E::ThreadDelete { thread, .. } => some(thread.guild_id),
        E::GuildCreate { guild, .. } => some(guild.id),
        E::GuildUpdate { new_data, .. } => some(new_data.id),
        E::GuildDelete { incomplete, .. } => some(incomplete.id),
        E::GuildBanAddition { guild_id, .. } | E::GuildBanRemoval { guild_id, .. } => {
            some(*guild_id)
        }
        E::GuildAuditLogEntryCreate { guild_id, .. } => some(*guild_id),
        E::Ready { .. }
        | E::Resume { .. }
        | E::CacheReady { .. }
        | E::ShardsReady { .. }
        | E::ShardStageUpdate { .. }
        | E::UserUpdate { .. } => EventGuild::NotGuildBound,
        _ => EventGuild::Unknown,
    }
}

// ---------------------------------------------------------------------------
// Start-up plan and job-report counts (pure)
// ---------------------------------------------------------------------------

/// Plain facts about one registered feature, for the pure start-up plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeatureInfo {
    pub enabled: bool,
    pub needs_core_db: bool,
}

/// What start-up must do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// Per feature (same order as the input): keep it.
    pub keep: Vec<bool>,
    /// True only when a kept feature needs the core database.
    pub open_core_db: bool,
}

/// Keeps the enabled features and says whether the core database is needed.
pub fn plan(infos: &[FeatureInfo]) -> Plan {
    Plan {
        keep: infos.iter().map(|i| i.enabled).collect(),
        open_core_db: infos.iter().any(|i| i.enabled && i.needs_core_db),
    }
}

/// Counts of what the start-up reconcile did. Numbers only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReportCounts {
    pub requeued: usize,
    pub abandoned_at_most_once: usize,
    pub abandoned_unregistered: usize,
    pub failed_max_attempts: usize,
}

/// Counts the entries of a reconcile report by outcome.
pub fn report_counts(report: &Report) -> ReportCounts {
    let mut counts = ReportCounts::default();
    for entry in &report.entries {
        match entry.outcome {
            ReconcileOutcome::Requeued => counts.requeued += 1,
            ReconcileOutcome::AbandonedAtMostOnce => counts.abandoned_at_most_once += 1,
            ReconcileOutcome::AbandonedUnregistered => counts.abandoned_unregistered += 1,
            ReconcileOutcome::FailedMaxAttempts => counts.failed_max_attempts += 1,
        }
    }
    counts
}

impl ReportCounts {
    /// The start-up line: numbers only, no job id, kind or payload.
    pub fn line(&self) -> String {
        format!(
            "Job runner started; restart reconcile: requeued={} abandoned_at_most_once={} abandoned_unregistered={} failed_max_attempts={}",
            self.requeued,
            self.abandoned_at_most_once,
            self.abandoned_unregistered,
            self.failed_max_attempts
        )
    }
}

/// One parsed approval token, owned: the raw text is never kept.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct CarriedApproval {
    feature: String,
    from: u32,
    to: u32,
    destructive: bool,
}

/// Owned parsed tokens or the single fixed parse-error code; never raw text.
#[derive(Clone)]
pub(crate) struct MigrationSnapshot {
    invalid: Option<&'static str>,
    parsed: Vec<CarriedApproval>,
    backup_verified: bool,
}

impl MigrationSnapshot {
    pub(crate) fn absent() -> Self {
        Self::from_raw(None, None)
    }

    /// Parse with the real parser and copy the fields out into owned tokens.
    pub(crate) fn from_raw(approvals_raw: Option<&str>, backup_raw: Option<&str>) -> Self {
        let parsed = match approvals_raw.map(crate::storage::approvals::parse_approvals) {
            None => Ok(Vec::new()),
            Some(Ok(tokens)) => Ok(tokens
                .iter()
                .map(|token| CarriedApproval {
                    feature: token.feature().to_string(),
                    from: token.source_version(),
                    to: token.target_version(),
                    destructive: token.destructive(),
                })
                .collect()),
            Some(Err(error)) => Err(error),
        };
        let (invalid, parsed) = parsed.map_or_else(
            |error| (Some(error.operator_code()), Vec::new()),
            |parsed| (None, parsed),
        );
        let backup = crate::storage::approvals::backup_verified(backup_raw);
        Self {
            invalid,
            parsed,
            backup_verified: backup,
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn parsed_approvals(&self) -> Result<&[CarriedApproval], &'static str> {
        self.invalid.map_or(Ok(self.parsed.as_slice()), Err)
    }
}

impl std::fmt::Display for MigrationSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let approvals = self.invalid.unwrap_or("redacted");
        write!(
            f,
            "MigrationSnapshot {{ approvals: {approvals}, backup_verified: {} }}",
            self.backup_verified
        )
    }
}

impl std::fmt::Debug for MigrationSnapshot {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, formatter)
    }
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/// Settings the feature layer needs, taken from `Config`.
#[derive(Clone, Debug)]
pub struct Settings {
    pub guild: GuildFilter,
    /// `None` when `CORE_DB_PATH` was unusable.
    pub core_db_path: Option<String>,
    /// Files the core database must never alias (ticket and reaction-role files).
    pub reserved_db_paths: Vec<PathBuf>,
    pub staff_alert_channel: Option<u64>,
    pub protected_role_count: usize,
    pub log_excluded_channels: usize,
    pub log_excluded_categories: usize,
    /// Parsed migration settings. Startup does not read this.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) migration: MigrationSnapshot,
}

impl Settings {
    pub fn from_config(config: &Config) -> Self {
        let mut reserved = vec![PathBuf::from(&config.reaction_role_db_path)];
        if let Some(tickets) = &config.tickets {
            reserved.push(PathBuf::from(&tickets.db_path));
        }
        Settings {
            guild: guild_filter(config.guild_id, &config.invalid_core_keys),
            core_db_path: config.core_db_path.clone(),
            reserved_db_paths: reserved,
            staff_alert_channel: config.staff_alert_channel_id,
            protected_role_count: config.protected_role_ids.len(),
            log_excluded_channels: config.log_excluded_channel_ids.len(),
            log_excluded_categories: config.log_excluded_category_ids.len(),
            migration: MigrationSnapshot::absent(),
        }
    }

    /// Carries the registered migration settings. Inert: nothing reads them to
    /// authorise, log or change the feature plan.
    pub fn from_config_with_migration(
        config: &Config,
        approvals_raw: Option<&str>,
        backup_raw: Option<&str>,
    ) -> Self {
        let mut settings = Self::from_config(config);
        settings.migration = MigrationSnapshot::from_raw(approvals_raw, backup_raw);
        settings
    }

    /// One start-up line with states and counts. It carries no id and no path.
    pub fn summary(&self) -> String {
        let guild = match self.guild {
            GuildFilter::Any => "any",
            GuildFilter::Only(_) => "one",
            GuildFilter::Closed => "closed (GUILD_ID unusable)",
        };
        format!(
            "Feature layer: guild filter={guild}; staff alert channel={}; protected roles={}; log exclusions={} channels, {} categories; core database path={}",
            if self.staff_alert_channel.is_some() { "set" } else { "unset" },
            self.protected_role_count,
            self.log_excluded_channels,
            self.log_excluded_categories,
            if self.core_db_path.is_some() { "usable" } else { "unusable" },
        )
    }
}

// ---------------------------------------------------------------------------
// Log exclusions
// ---------------------------------------------------------------------------

/// What the general logger does with message events.
#[derive(Clone, Debug)]
pub enum LogExclusion {
    /// Nothing is excluded: the logger is exactly as before.
    Off,
    /// Message create, edit, delete and bulk delete in these channels and
    /// categories (and under them) are not cached or logged.
    Scope(Scope),
    /// An exclusion list was unusable: guild message events are not cached or
    /// logged until it is fixed (the list cannot be dropped, see K05).
    BlockMessages,
}

impl LogExclusion {
    pub fn from_config(config: &Config) -> Self {
        Self::from_config_with_flash(config, &[])
    }

    /// Like [`LogExclusion::from_config`], with the flash channel ids added to the scope so the
    /// logger never records flash content. An unusable exclusion list still blocks messages.
    pub fn from_config_with_flash(config: &Config, flash_channels: &[u64]) -> Self {
        let unusable = config
            .invalid_core_keys
            .iter()
            .any(|k| *k == LOG_EXCLUDED_CHANNEL_IDS_KEY || *k == LOG_EXCLUDED_CATEGORY_IDS_KEY);
        if unusable {
            return LogExclusion::BlockMessages;
        }
        if config.log_excluded_channel_ids.is_empty()
            && config.log_excluded_category_ids.is_empty()
            && flash_channels.is_empty()
        {
            return LogExclusion::Off;
        }
        LogExclusion::Scope(Scope::new(
            config.log_excluded_channel_ids.clone(),
            config.log_excluded_category_ids.clone(),
            flash_channels.to_vec(),
        ))
    }
}
/// Why a message event may not be cached or logged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateReason {
    /// The channel is, or sits under, an excluded channel or category, or it
    /// could not be resolved while exclusions are configured.
    Excluded,
    /// An exclusion list is unusable.
    ConfigInvalid,
}

/// Verdict of the exclusion gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    Allow,
    Skip(GateReason),
}

/// The guild and channel of the four message events the logger caches or logs.
fn message_channel(event: &serenity::FullEvent) -> Option<(Option<u64>, u64)> {
    use serenity::FullEvent as E;
    match event {
        E::Message { new_message } => Some((
            new_message.guild_id.map(|g| g.get()),
            new_message.channel_id.get(),
        )),
        E::MessageUpdate { event, new, .. } => Some((
            event
                .guild_id
                .or_else(|| new.as_ref().and_then(|m| m.guild_id))
                .map(|g| g.get()),
            event.channel_id.get(),
        )),
        E::MessageDelete {
            channel_id,
            guild_id,
            ..
        }
        | E::MessageDeleteBulk {
            channel_id,
            guild_id,
            ..
        } => Some((guild_id.map(|g| g.get()), channel_id.get())),
        _ => None,
    }
}

/// What one lookup says about a channel's parent.
fn parent_of(found: Lookup) -> ParentResolution {
    match found {
        // Discord ids are never 0: a 0 parent is a bad answer, not "no parent".
        Lookup::Guild { parent: Some(0) } => ParentResolution::Unknown,
        Lookup::Guild { parent: Some(id) } => ParentResolution::Id(id),
        Lookup::Guild { parent: None } => ParentResolution::None,
        // A channel an event claims to be in a guild cannot be "not a guild channel".
        Lookup::NotGuild | Lookup::Unknown => ParentResolution::Unknown,
    }
}

/// Builds the predicate's input for a guild message from the lookups.
///
/// `channel` is what the channel lookup said (its parent is the category, or
/// the parent channel of a thread); `parent` is what the lookup of that parent
/// said (its parent is the category of a thread's parent channel). Pass `None`
/// for `parent` only when `channel` has no parent.
pub fn build_facts(
    guild: u64,
    channel_id: u64,
    channel: Lookup,
    parent: Option<Lookup>,
) -> ChannelFacts {
    let parent_id = parent_of(channel);
    let category_id = match (&parent_id, parent) {
        (ParentResolution::Id(_), Some(found)) => parent_of(found),
        (ParentResolution::Id(_), None) => ParentResolution::Unknown,
        (other, _) => other.clone(),
    };
    ChannelFacts {
        guild_id: Some(guild),
        channel_id: Some(channel_id),
        parent_id,
        category_id,
        old_parent_id: ParentResolution::None,
        new_parent_id: ParentResolution::None,
    }
}

async fn lookup_channel(lookup: &impl ChannelLookup, id: u64) -> Lookup {
    if id == 0 {
        return Lookup::Unknown;
    }
    lookup.lookup(serenity::ChannelId::new(id)).await
}

/// Decides whether a message event may be cached or logged.
///
/// Only the four message events are gated; every other event is `Allow`. A
/// message with no guild id (a DM) is left to the DM guard. With nothing
/// configured the answer is `Allow` before any lookup. With exclusions
/// configured, a channel that cannot be resolved is skipped.
pub async fn message_gate(
    exclusion: &LogExclusion,
    event: &serenity::FullEvent,
    lookup: &impl ChannelLookup,
) -> Gate {
    let scope = match exclusion {
        LogExclusion::Off => return Gate::Allow,
        LogExclusion::BlockMessages => {
            return match message_channel(event) {
                Some((Some(_), _)) => Gate::Skip(GateReason::ConfigInvalid),
                _ => Gate::Allow,
            };
        }
        LogExclusion::Scope(scope) => scope,
    };
    let Some((Some(guild), channel_id)) = message_channel(event) else {
        return Gate::Allow;
    };
    let channel = lookup_channel(lookup, channel_id).await;
    let parent = match parent_of(channel) {
        ParentResolution::Id(parent_id) => Some(lookup_channel(lookup, parent_id).await),
        _ => None,
    };
    let facts = build_facts(guild, channel_id, channel, parent);
    match privacy_scope::may_log(scope, &facts) {
        LogDecision::Allow => Gate::Allow,
        LogDecision::Skip(_) => Gate::Skip(GateReason::Excluded),
    }
}

// ---------------------------------------------------------------------------
// The registry
// ---------------------------------------------------------------------------

/// An optional feature.
///
/// A later card implements this for its feature and adds it to
/// [`production_features`]. All methods except `name` and `enabled` default to
/// doing nothing.
pub trait Feature<X, D>: Send + Sync {
    /// Stable name used in start-up lines.
    fn name(&self) -> &'static str;
    /// Whether the feature is switched on (its own parsed setting).
    fn enabled(&self) -> bool;
    /// True when the feature uses the core database. A feature that registers
    /// job kinds must return true: `register_jobs` is only called for those.
    fn needs_core_db(&self) -> bool {
        false
    }
    /// Registers the feature's job kinds with the shared runner.
    fn register_jobs(&self, _registry: &mut Registry) -> Result<(), RunnerError> {
        Ok(())
    }
    /// Called once after the runner started, with a callback that wakes it.
    /// Call it after every job you schedule.
    fn jobs_started(&self, _wake: JobSignal) {}
    fn jobs_stopping(&self) {}
    /// Called after reconciliation and before the first worker claim.
    fn before_claims(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
    /// Called once with the shared core database, after it opened and before the job runner
    /// starts, for a feature that `needs_core_db`. A feature that must prepare its tables does it
    /// here; an `Err` is a stable code and drops the feature (with a line that names the code).
    fn core_db_ready<'a>(
        &'a self,
        _db: &'a tokio_rusqlite::Connection,
    ) -> BoxFuture<'a, Result<(), &'static str>> {
        Box::pin(async { Ok(()) })
    }
    /// Called for every event the guild filter lets through, before the
    /// logger. `guild` is the event's guild when it names one; `core_db` is
    /// the shared database for a feature that needs it.
    fn handle<'a>(
        &'a self,
        _ctx: &'a X,
        _event: &'a serenity::FullEvent,
        _data: &'a D,
        _guild: Option<u64>,
        _core_db: Option<&'a tokio_rusqlite::Connection>,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

/// What a started job runner hands back.
pub struct StartedJobs {
    pub counts: ReportCounts,
    /// Wakes the runner (call after scheduling a job).
    pub wake: JobSignal,
    /// Asks the runner to stop.
    pub shutdown: JobSignal,
    /// Completes when the runner has stopped.
    pub finished: BoxFuture<'static, ()>,
}

/// Starts the job runner (injected so tests can fake it).
pub trait JobStarter: Send + Sync {
    fn start(
        &self,
        db: tokio_rusqlite::Connection,
        registry: Registry,
    ) -> BoxFuture<'_, Result<StartedJobs, RunnerError>>;

    fn start_with_hook<'a>(
        &'a self,
        db: tokio_rusqlite::Connection,
        registry: Registry,
        before_claims: BoxFuture<'a, ()>,
    ) -> BoxFuture<'a, Result<StartedJobs, RunnerError>> {
        Box::pin(async move {
            before_claims.await;
            self.start(db, registry).await
        })
    }
}

/// Everything `Features::start` needs.
pub struct StartRequest<'a, X, D> {
    pub features: Vec<Box<dyn Feature<X, D>>>,
    pub settings: &'a Settings,
}

/// The features that are registered in production without any setting. None: each
/// configurable feature is added by [`build_features`] from the settings in [`FeaturePlan`].
pub fn production_features<X, D>() -> Vec<Box<dyn Feature<X, D>>> {
    Vec::new()
}

// ---------------------------------------------------------------------------
// Production wiring (W2, `docs/verification/WIRING-B.md`)
// ---------------------------------------------------------------------------

/// Reaction roles, as planned from the settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReactionRolesPlan {
    pub home_guild: u64,
    pub protected_roles_invalid: bool,
    pub protected_role_ids: Vec<u64>,
    pub safeword_restricted_role_ids: Vec<u64>,
    pub staff_alert_channel: Option<u64>,
}

/// Which optional features are on, read from the environment and `Config`. Pure: no Discord,
/// no I/O. With every `*_MODE` key unset it is empty and `lines` is empty.
#[derive(Clone, Debug, Default)]
pub struct FeaturePlan {
    pub flash: Option<FlashSettings>,
    pub safeword: Option<CommandConfig>,
    pub reaction_roles: Option<ReactionRolesPlan>,
    pub welcome: Option<WelcomePlan>,
    pub embeds: Option<EmbedPlan>,
    pub bump: Option<BumpPlan>,
    pub log_outbox: Option<crate::log_outbox::wiring::Plan>,
    /// The voice-room shadow (W8-VR-B): present only for a valid `shadow` mode with a usable
    /// home guild, a category and a hub. `live` is refused, so this is never a live plan.
    pub voice_rooms: Option<VoiceRoomsPlan>,
    pub staff_alert_channel: Option<u64>,
    /// The home guild (`GUILD_ID`) when it is usable; every optional feature works there only.
    pub home_guild: Option<u64>,
    /// Start-up lines: states, counts and stable codes. Never an id, a path or a value.
    pub lines: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct BumpPlan {
    pub settings: BumpSettings,
    pub staff_role: Option<u64>,
}

/// The statdocks feature, as planned from the settings (W8-SD-B).
///
/// The plan exists only for a valid `shadow` mode with a usable home guild.
/// `live` is refused and `off` is silent, so the plan is never a live plan.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)] // the startup card wires this seam; W8-SD-B composes it only
pub struct StatdockPlan {
    /// The parsed `STATDOCK_*` keys.
    pub settings: crate::statdocks::policy::StatdockSettings,
    /// `GUILD_ID`: the one guild the statdocks read.
    pub home_guild: u64,
}

/// The outcome of planning the statdocks feature (W8-SD-B).
///
/// The plan and the lines travel together, so a caller cannot compose a
/// scheduler without also being able to print why one was not composed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)] // the startup card wires this seam; W8-SD-B composes it only
pub struct StatdockOutcome {
    /// The plan, present only for a valid shadow with a usable home guild.
    pub plan: Option<StatdockPlan>,
    /// Start-up lines: states and stable codes. Never an id, a value or a name.
    pub lines: Vec<String>,
}

/// The welcome feature, as planned from the settings (W3a, `docs/verification/WIRING-C1.md`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WelcomePlan {
    /// The parsed `WELCOME_*` and `JOIN_ROLE_IDS` keys. Usable: a channel and a template are set.
    pub config: WelcomeConfig,
    pub home_guild: u64,
    pub channel_id: u64,
    pub protected_role_ids: Vec<u64>,
    pub staff_alert_channel: Option<u64>,
    /// The channels and roles a template may name (`{channel:KEY}`, `{role:KEY}`).
    pub ids: IdMap,
}

/// The managed embed posts feature, as planned from the settings (W3b,
/// `docs/verification/WIRING-C2.md`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmbedPlan {
    /// The parsed `EMBED_*` keys: a mode that is on, a template directory, who may publish.
    pub config: EmbedConfig,
    /// `GUILD_ID`: the one guild `/embed` serves.
    pub home_guild: u64,
    /// `STAFF_ROLE_ID`, for `EMBED_PUBLISHERS=staff`.
    pub staff_role_id: Option<u64>,
    /// `STAFF_ALERT_CHANNEL_ID`: where failure codes go.
    pub staff_alert_channel: Option<u64>,
}

impl FeaturePlan {
    pub fn bump_command(&self) -> bool {
        self.bump.is_some()
    }

    /// True when the `/embed` command is part of the command list.
    pub fn embeds_command(&self) -> bool {
        self.embeds.is_some()
    }

    /// Flash channel ids the logger must never record (empty unless flash is planned).
    pub fn log_excluded_channels(&self) -> Vec<u64> {
        self.flash
            .as_ref()
            .map(|settings| settings.policy().channel_ids().to_vec())
            .unwrap_or_default()
    }

    /// True when the `/safeword` command is part of the command list.
    pub fn safeword_command(&self) -> bool {
        self.safeword.is_some()
    }

    /// True when the new reaction-role path owns the reaction events (the legacy arms stand down).
    pub fn reaction_roles_owned(&self) -> bool {
        self.reaction_roles.is_some()
    }
}

/// True when the key names a mode other than off. Unset, blank and unknown words are off, as
/// everywhere else, so a feature that is off stays silent even when its other keys are bad.
fn mode_requested(lookup: &dyn Fn(&str) -> Option<String>, key: &str) -> bool {
    parse_mode(key, lookup(key).as_deref()).unwrap_or(Mode::Off) != Mode::Off
}

fn mode_word(mode: Mode) -> &'static str {
    match mode {
        Mode::Off => "off",
        Mode::Shadow => "shadow",
        Mode::Live => "live",
    }
}

fn stays_off(feature: &str, why: &str) -> String {
    format!("Feature {feature} stays off: {why}.")
}

fn plan_flash(plan: &mut FeaturePlan, lookup: &dyn Fn(&str) -> Option<String>, home: Option<u64>) {
    if !mode_requested(lookup, flash_config::KEY_MODE) {
        return;
    }
    if home.is_none() {
        plan.lines.push(stays_off(
            "flash",
            "home guild missing (home_guild_missing)",
        ));
        return;
    }
    let loaded = flash_config::load(lookup, home);
    if let Some(error) = loaded.error {
        let code = match error.kind() {
            FlashConfigErrorKind::Unreadable => "unreadable",
            FlashConfigErrorKind::OutOfRange => "out_of_range",
        };
        plan.lines.push(stays_off(
            "flash",
            &format!("setting refused ({}: {code})", error.key()),
        ));
        return;
    }
    let settings = loaded.settings;
    if !settings.is_active() {
        plan.lines
            .push(stays_off("flash", "no flash channel set (no_channels)"));
        return;
    }
    plan.lines.push(format!(
        "Feature flash on: mode={}; channels={}.",
        mode_word(settings.mode()),
        settings.policy().channel_ids().len()
    ));
    plan.flash = Some(settings);
}

fn plan_safeword(
    plan: &mut FeaturePlan,
    lookup: &dyn Fn(&str) -> Option<String>,
    config: &Config,
    home: Option<u64>,
) {
    if !mode_requested(lookup, safeword_config::KEY_MODE) {
        return;
    }
    if home.is_none() {
        plan.lines.push(stays_off(
            "safeword",
            "home guild missing (home_guild_missing)",
        ));
        return;
    }
    // The safeword writes roles under the protected-role rule; an unusable list cannot be
    // read as "nothing is protected".
    if config.invalid_core_keys.contains(&PROTECTED_ROLE_IDS_KEY) {
        plan.lines.push(stays_off(
            "safeword",
            "protected role list unusable (protected_roles_invalid)",
        ));
        return;
    }
    match SafewordConfig::from_lookup(lookup) {
        Err(error) => plan.lines.push(stays_off(
            "safeword",
            &format!("setting refused ({}: {})", error.key(), error.kind().code()),
        )),
        Ok(parsed) => {
            let staff = if config.staff_role_id.is_some() {
                "staff role=set".to_string()
            } else {
                "staff_role_unset (strike and clear are denied)".to_string()
            };
            plan.lines.push(format!(
                "Feature safeword on: mode={}; restricted roles={}; {staff}.",
                mode_word(parsed.mode),
                parsed.restricted_role_ids.len()
            ));
            plan.safeword = Some(CommandConfig {
                safeword: parsed,
                home_guild: home,
                staff_role_id: config.staff_role_id,
            });
        }
    }
}

fn plan_reaction_roles(
    plan: &mut FeaturePlan,
    lookup: &dyn Fn(&str) -> Option<String>,
    config: &Config,
    home: Option<u64>,
) {
    match reactions::load_enabled(lookup) {
        Ok(false) => return,
        Err(refusal) => {
            plan.lines.push(stays_off("reaction_roles", refusal.code()));
            return;
        }
        Ok(true) => {}
    }
    let Some(home_guild) = home else {
        plan.lines.push(stays_off(
            "reaction_roles",
            "home guild missing (home_guild_missing)",
        ));
        return;
    };
    // The safeword's restricted roles matter only while the safeword runs; if its list cannot
    // be read, the reaction path cannot tell what to deny and stays off (fail closed).
    let restricted = if mode_requested(lookup, safeword_config::KEY_MODE) {
        match parse_id_list(
            safeword_config::KEY_RESTRICTED_ROLE_IDS,
            lookup(safeword_config::KEY_RESTRICTED_ROLE_IDS).as_deref(),
        ) {
            Ok(ids) => ids,
            Err(_) => {
                plan.lines.push(stays_off(
                    "reaction_roles",
                    "safeword restricted roles unusable (restricted_roles_invalid)",
                ));
                return;
            }
        }
    } else {
        Vec::new()
    };
    // The safeword is requested but did not start (a refused key, no home guild, an unusable
    // protected list): reaction roles would then read every member as "not under safeword" and
    // could hand out a restricted role. Refuse instead (fail closed); the legacy arms stay.
    if mode_requested(lookup, safeword_config::KEY_MODE) && plan.safeword.is_none() {
        plan.lines.push(stays_off(
            "reaction_roles",
            "safeword requested but not running (safeword_unavailable)",
        ));
        return;
    }
    plan.lines.push(format!(
        "Feature reaction_roles on: mode=live; protected roles={}; it owns the reaction events.",
        config.protected_role_ids.len()
    ));
    plan.reaction_roles = Some(ReactionRolesPlan {
        home_guild,
        protected_roles_invalid: config.invalid_core_keys.contains(&PROTECTED_ROLE_IDS_KEY),
        protected_role_ids: config.protected_role_ids.clone(),
        safeword_restricted_role_ids: restricted,
        staff_alert_channel: config.staff_alert_channel_id,
    });
}

/// Reads the optional-feature settings. A feature whose mode is off is absent and silent; a
/// feature that is on but cannot run is absent with one line naming a key and a stable code.
pub fn plan_features(lookup: &dyn Fn(&str) -> Option<String>, config: &Config) -> FeaturePlan {
    let home = match guild_filter(config.guild_id, &config.invalid_core_keys) {
        GuildFilter::Only(guild) => Some(guild),
        GuildFilter::Any | GuildFilter::Closed => None,
    };
    let mut plan = FeaturePlan {
        staff_alert_channel: config.staff_alert_channel_id,
        home_guild: home,
        ..FeaturePlan::default()
    };
    plan_flash(&mut plan, lookup, home);
    plan_safeword(&mut plan, lookup, config, home);
    plan_reaction_roles(&mut plan, lookup, config, home);
    plan_welcome(&mut plan, lookup, config, home);
    plan_embeds(&mut plan, lookup, config, home);
    plan_bump(&mut plan, lookup, config.staff_role_id);
    plan_log_outbox(&mut plan, lookup, config);
    plan_log_routing_feature(&mut plan, lookup, config);
    plan_voice_rooms_feature(&mut plan, lookup, config);
    plan
}

fn plan_log_outbox(
    plan: &mut FeaturePlan,
    lookup: &dyn Fn(&str) -> Option<String>,
    config: &Config,
) {
    use crate::log_outbox::{config as outbox, wiring};
    let settings = outbox::parse(lookup);
    if settings.effective_mode() == Mode::Off {
        // Unrequested settings are silent; a typo in the mode itself is reported.
        for key in &settings.invalid_keys {
            if settings.mode != Mode::Off || *key == outbox::KEY_MODE {
                plan.lines
                    .push(stays_off(wiring::NAME, &format!("{key}: invalid_setting")));
            }
        }
        return;
    }
    let Some(guild) = plan.home_guild.filter(|id| *id != 0) else {
        plan.lines
            .push(stays_off(wiring::NAME, "home_guild_missing"));
        return;
    };
    if config.log_channel_id == 0 {
        plan.lines
            .push(stays_off(wiring::NAME, "log_channel_unusable"));
        return;
    }
    plan.lines.push(format!(
        "Feature log_outbox planned: mode={}.",
        mode_word(settings.mode)
    ));
    plan.log_outbox = Some(wiring::Plan {
        settings,
        guild,
        destination: config.log_channel_id,
        ticket_path: config
            .tickets
            .as_ref()
            .map(|ticket| ticket.db_path.clone())
            .or_else(|| lookup("TICKET_DB_PATH")),
        staff_channel: plan.staff_alert_channel,
        exclusion: LogExclusion::from_config_with_flash(config, &plan.log_excluded_channels()),
    });
}

/// Plans the statdocks feature (W8-SD-B).
///
/// The rules are the composition rules of the card:
/// * the mode key absent, blank, `off` or a word that is not a mode -> the
///   feature is absent and silent;
/// * `live` -> refused with a stable code, because this card builds the shadow
///   only and the live path is a separate, separately gated card;
/// * a refused setting -> absent with one line naming the key and a stable code,
///   never the value;
/// * no usable home guild -> absent with the `home_guild_missing` code.
///
/// Pure: it reads the settings through `lookup` and the guild through `config`,
/// and it touches no file, no clock and no Discord.
#[allow(dead_code)] // the startup card wires this seam; W8-SD-B composes it only
pub fn plan_statdocks(lookup: &dyn Fn(&str) -> Option<String>, config: &Config) -> StatdockOutcome {
    use crate::statdocks::policy as statdock_policy;
    let mut outcome = StatdockOutcome::default();
    let raw = lookup(statdock_policy::KEY_MODE);
    let word = raw.as_deref().map(str::trim).unwrap_or("");
    if word.is_empty() {
        // Absent: the feature was not asked for, so it says nothing at all.
        return outcome;
    }
    match crate::settings::parse_mode(statdock_policy::KEY_MODE, Some(word)) {
        // The shared parser returns Off for both a typo and an explicit off, so
        // the raw word decides which one it is.
        Ok(crate::settings::Mode::Off) if !word.eq_ignore_ascii_case("off") => {
            // The mode key is named, the word is not.
            outcome.lines.push(stays_off(
                "statdocks",
                &format!("{}: invalid_setting", statdock_policy::KEY_MODE),
            ));
            return outcome;
        }
        Ok(crate::settings::Mode::Off) => {
            // Explicitly off: silent, like every other feature.
            return outcome;
        }
        Ok(crate::settings::Mode::Live) => {
            // The live path is a separate card with its own port and its own gate.
            // Refusing it here keeps this card shadow-only. The code names the
            // refusal, not the mode word, so the value never reaches the line.
            outcome.lines.push(stays_off(
                "statdocks",
                "setting refused (STATDOCK_MODE: mode_not_supported)",
            ));
            return outcome;
        }
        Ok(crate::settings::Mode::Shadow) => {}
        Err(_) => {
            // An unreadable mode word is off. The mode key is named, the word is not.
            outcome.lines.push(stays_off(
                "statdocks",
                &format!("{}: invalid_setting", statdock_policy::KEY_MODE),
            ));
            return outcome;
        }
    }
    let home = match guild_filter(config.guild_id, &config.invalid_core_keys) {
        GuildFilter::Only(guild) => Some(guild),
        GuildFilter::Any | GuildFilter::Closed => None,
    };
    let Some(home_guild) = home.filter(|id| *id != 0) else {
        outcome.lines.push(stays_off(
            "statdocks",
            "home guild missing (home_guild_missing)",
        ));
        return outcome;
    };
    match statdock_policy::StatdockSettings::from_lookup(|key| lookup(key)) {
        Err(error) => {
            outcome.lines.push(stays_off(
                "statdocks",
                &format!("setting refused ({}: {})", error.key(), error.kind().code()),
            ));
        }
        Ok(settings) => {
            // A shadow with no dock has nothing to count: it would tick forever
            // and simulate nothing. It is refused like an empty channel list is
            // refused elsewhere, so a started shadow always has work to do.
            if settings.docks.is_empty() {
                outcome.lines.push(stays_off(
                    "statdocks",
                    &format!("no dock set ({}: no_docks)", statdock_policy::KEY_DOCKS),
                ));
                return outcome;
            }
            outcome.lines.push(format!(
                "Feature statdocks planned: mode={}; docks={}.",
                mode_word(settings.mode),
                settings.docks.len()
            ));
            outcome.plan = Some(StatdockPlan {
                settings,
                home_guild,
            });
        }
    }
    outcome
}

/// True when the statdocks feature needs the core database.
#[allow(dead_code)] // the startup card wires this seam; W8-SD-B composes it only
pub fn statdocks_needs_core_db(_plan: &StatdockPlan) -> bool {
    false
}

fn plan_bump(
    plan: &mut FeaturePlan,
    lookup: &dyn Fn(&str) -> Option<String>,
    staff_role: Option<u64>,
) {
    let mode = lookup(bump_config::KEY_MODE);
    if mode
        .as_deref()
        .is_none_or(|raw| raw.trim().is_empty() || raw.trim().eq_ignore_ascii_case("off"))
    {
        return;
    }
    let home = plan.home_guild.filter(|id| *id != 0);
    let settings = bump_config::bump_settings(
        |key| {
            if key == bump_config::KEY_MODE {
                mode.clone()
            } else {
                lookup(key).map(|value| {
                    if matches!(
                        key,
                        bump_config::KEY_CHANNEL_ID
                            | bump_config::KEY_ROLE_ID
                            | crate::bump::policy::KEY_BOT_ID
                    ) && value.contains(',')
                    {
                        // ID-list parsing deduplicates; these keys name exactly one ID.
                        "\0".into()
                    } else {
                        value
                    }
                })
            }
        },
        home,
    );
    if settings.mode != Mode::Off && home.is_none() {
        plan.lines.push(stays_off("bump", "home_guild_missing"));
        return;
    }
    if !settings.is_usable() {
        for key in settings.invalid_keys {
            plan.lines
                .push(stays_off("bump", &format!("{key}: invalid_setting")));
        }
        return;
    }
    plan.lines.push(format!(
        "Feature bump planned: mode={}.",
        mode_word(settings.mode)
    ));
    plan.bump = Some(BumpPlan {
        settings,
        staff_role,
    });
}

/// Plans the managed embed posts (`docs/verification/WIRING-C2.md`).
fn plan_embeds(
    plan: &mut FeaturePlan,
    lookup: &dyn Fn(&str) -> Option<String>,
    config: &Config,
    home: Option<u64>,
) {
    if !mode_requested(lookup, embed_config::MODE_KEY) {
        return;
    }
    let Some(home_guild) = home else {
        plan.lines.push(stays_off(
            "embeds",
            "home guild missing (home_guild_missing)",
        ));
        return;
    };
    match embed_config::parse(|key| lookup(key)) {
        Err(error) => {
            let keys: Vec<String> = error
                .keys
                .iter()
                .map(|key| format!("{key}: invalid_setting"))
                .collect();
            plan.lines.push(stays_off(
                "embeds",
                &format!("setting refused ({})", keys.join(", ")),
            ));
        }
        Ok(parsed) => {
            let publishers = match parsed.publishers {
                embed_config::Publishers::OwnerOnly => "owner",
                embed_config::Publishers::Staff => "staff",
            };
            // Staff may publish only with a staff role to recognise them by.
            let staff_role = if parsed.publishers == embed_config::Publishers::Staff
                && config.staff_role_id.is_none()
            {
                "; staff_role_unset (only the owner can publish)"
            } else {
                ""
            };
            plan.lines.push(format!(
                "Feature embeds on: mode={}; publishers={publishers}; staff alerts={}{staff_role}.",
                mode_word(parsed.mode),
                if config.staff_alert_channel_id.is_some() {
                    "set"
                } else {
                    "unset"
                }
            ));
            plan.embeds = Some(EmbedPlan {
                config: parsed,
                home_guild,
                staff_role_id: config.staff_role_id,
                staff_alert_channel: config.staff_alert_channel_id,
            });
        }
    }
}

/// Plans the welcome feature (`docs/verification/WIRING-C1.md`). A mode that is off is silent. A
/// mode that is on but cannot run is dropped with one line naming a key or a stable code.
fn plan_welcome(
    plan: &mut FeaturePlan,
    lookup: &dyn Fn(&str) -> Option<String>,
    config: &Config,
    home: Option<u64>,
) {
    if !mode_requested(lookup, welcome_config::KEY_MODE) {
        return;
    }
    let Some(home_guild) = home else {
        plan.lines.push(stays_off(
            "welcome",
            "home guild missing (home_guild_missing)",
        ));
        return;
    };
    // The join roles are checked against the protected-role rule; an unusable list cannot be
    // read as "nothing is protected".
    if config.invalid_core_keys.contains(&PROTECTED_ROLE_IDS_KEY) {
        plan.lines.push(stays_off(
            "welcome",
            "protected role list unusable (protected_roles_invalid)",
        ));
        return;
    }
    let parsed = welcome_config::parse(|key| lookup(key).map(std::ffi::OsString::from));
    let (ids, link_keys) =
        match welcome_config::parse_id_map(|key| lookup(key).map(std::ffi::OsString::from)) {
            Ok(ids) => (ids, Vec::new()),
            Err(keys) => (IdMap::default(), keys),
        };
    let mut invalid_keys = parsed.invalid_keys.clone();
    invalid_keys.extend(link_keys);
    if !invalid_keys.is_empty() {
        let keys: Vec<String> = invalid_keys
            .iter()
            .map(|key| format!("{key}: invalid_setting"))
            .collect();
        plan.lines.push(stays_off(
            "welcome",
            &format!("setting refused ({})", keys.join(", ")),
        ));
        return;
    }
    let Some(channel_id) = parsed.channel_id else {
        plan.lines
            .push(stays_off("welcome", "no channel set (no_channel)"));
        return;
    };
    if parsed.template_path.is_none() {
        plan.lines
            .push(stays_off("welcome", "no template set (no_template)"));
        return;
    }
    // K03 rule 6: a join role must never be one the safeword takes away or marks a member with.
    // Safeword state survives a leave, so a member under safeword can rejoin; the join path
    // does not look at that state, so such a role is refused here. A requested safeword that is
    // not running cannot say what it restricts: welcome stays off (fail closed).
    if mode_requested(lookup, safeword_config::KEY_MODE) {
        let Some(command) = &plan.safeword else {
            plan.lines.push(stays_off(
                "welcome",
                "safeword requested but not running (safeword_unavailable)",
            ));
            return;
        };
        let guarded = |id: &u64| {
            *id == command.safeword.role_id || command.safeword.restricted_role_ids.contains(id)
        };
        if parsed.join_role_ids.iter().any(guarded) {
            plan.lines.push(stays_off(
                "welcome",
                &format!(
                    "join role refused ({}: safeword_restricted)",
                    welcome_config::KEY_JOIN_ROLE_IDS
                ),
            ));
            return;
        }
    }
    plan.lines.push(format!(
        "Feature welcome on: mode={}; join roles={}; staff alerts={}.",
        mode_word(parsed.mode),
        parsed.join_role_ids.len(),
        if config.staff_alert_channel_id.is_some() {
            "set"
        } else {
            "unset"
        }
    ));
    plan.welcome = Some(WelcomePlan {
        config: parsed,
        home_guild,
        channel_id,
        protected_role_ids: config.protected_role_ids.clone(),
        staff_alert_channel: config.staff_alert_channel_id,
        ids,
    });
}

/// What the preflight is asked about: one request per planned feature that grants roles or posts
/// into channels (flash, safeword, welcome), with that feature's own ids. Empty when none is
/// planned, and then nothing is looked up and nothing is printed.
pub fn preflight_requests(plan: &FeaturePlan) -> Vec<preflight::FeatureRequest> {
    let mut requests = Vec::new();
    if let Some(flash) = &plan.flash {
        let mut request = preflight::FeatureRequest::new(preflight::Feature::Flash, flash.mode());
        request.channels = flash.policy().channel_ids().to_vec();
        requests.push(request);
    }
    if let Some(command) = &plan.safeword {
        let mut request =
            preflight::FeatureRequest::new(preflight::Feature::Safeword, command.safeword.mode);
        // The swap writes the safeword role and removes and restores every restricted role,
        // so the bot must be able to manage each of them.
        let mut roles = vec![command.safeword.role_id];
        for id in &command.safeword.restricted_role_ids {
            if !roles.contains(id) {
                roles.push(*id);
            }
        }
        request.roles = roles;
        requests.push(request);
    }
    if let Some(welcome) = &plan.welcome {
        let mut request =
            preflight::FeatureRequest::new(preflight::Feature::Welcome, welcome.config.mode);
        request.channels = vec![welcome.channel_id];
        request.roles = welcome.config.join_role_ids.clone();
        requests.push(request);
    }
    if let Some(bump) = &plan.bump {
        let mut request =
            preflight::FeatureRequest::new(preflight::Feature::Bump, bump.settings.mode);
        request.channels.extend(bump.settings.channel_id);
        request.roles.extend(bump.settings.role_id);
        requests.push(request);
    }
    if let Some(voice) = &plan.voice_rooms {
        // The shadow asks for the same rights as the live feature will: the preflight is the
        // one gate, and the category is the one place it looks. No channel or role is named:
        // the shadow reads events and writes nothing.
        let mut request =
            preflight::FeatureRequest::new(preflight::Feature::VoiceRooms, voice.settings.mode());
        request.category = voice.settings.category_id();
        requests.push(request);
    }
    requests
}

/// The plan after the startup preflight, and the lines to print for it.
#[derive(Clone, Debug)]
pub struct Gated {
    /// The plan with every feature that may not run removed.
    pub plan: FeaturePlan,
    /// Feature names, statuses and stable codes only: never an id, a name, a path or a value.
    pub lines: Vec<String>,
}

/// The reason text of a feature the preflight does not let start, or `None` when it may start.
/// A planned feature with no verdict at all does not start (fail closed).
fn not_ready(report: &preflight::Report, feature: preflight::Feature) -> Option<String> {
    match report.feature(feature) {
        Some(entry) if entry.status == preflight::Status::Ready => None,
        Some(entry) if entry.reasons.is_empty() => Some("preflight_not_ready".to_string()),
        Some(entry) => Some(
            entry
                .reasons
                .iter()
                .map(|reason| reason.code())
                .collect::<Vec<_>>()
                .join(", "),
        ),
        None => Some("preflight_no_verdict".to_string()),
    }
}

/// Applies the preflight verdicts to a plan. Pure.
///
/// A planned feature whose verdict is not `ready` is removed from the plan (it is not started)
/// with a line naming the reason codes. The welcome join roles are also checked against the role
/// policy with the facts the preflight gathered (`validate_join_roles`): a refused role removes
/// welcome with the key `JOIN_ROLE_IDS` and the policy code. A safeword that does not start takes
/// reaction roles with it, as the plan already does for a safeword that cannot be planned.
pub fn gate_plan(plan: &FeaturePlan, input: &preflight::PreflightInput) -> Gated {
    let report = preflight::evaluate(input);
    let mut gated = plan.clone();
    let mut lines: Vec<String> = report
        .render_lines()
        .into_iter()
        .map(|line| format!("Preflight {line}"))
        .collect();
    if gated.flash.is_some() {
        if let Some(why) = not_ready(&report, preflight::Feature::Flash) {
            gated.flash = None;
            lines.push(stays_off("flash", &format!("preflight disabled ({why})")));
        }
    }
    if gated.safeword.is_some() {
        if let Some(why) = not_ready(&report, preflight::Feature::Safeword) {
            gated.safeword = None;
            lines.push(stays_off(
                "safeword",
                &format!("preflight disabled ({why})"),
            ));
            if gated.reaction_roles.take().is_some() {
                lines.push(stays_off(
                    "reaction_roles",
                    "safeword requested but not running (safeword_unavailable)",
                ));
            }
        }
    }
    if let Some(welcome) = gated.welcome.clone() {
        if let Some(why) = not_ready(&report, preflight::Feature::Welcome) {
            gated.welcome = None;
            lines.push(stays_off("welcome", &format!("preflight disabled ({why})")));
        } else {
            let refusals = validate_join_roles(
                &welcome.config.join_role_ids,
                welcome.home_guild,
                &welcome.protected_role_ids,
                input.bot_top_position,
                &input.role_facts,
            );
            let mut codes: Vec<&'static str> = Vec::new();
            for refusal in &refusals {
                if !codes.contains(&refusal.reason) {
                    codes.push(refusal.reason);
                }
            }
            if !refusals.is_empty() {
                gated.welcome = None;
                let key = refusals[0].key;
                for code in codes {
                    lines.push(stays_off(
                        "welcome",
                        &format!("join role refused ({key}: {code})"),
                    ));
                }
            }
        }
    }
    if gated.bump.is_some() {
        if let Some(why) = not_ready(&report, preflight::Feature::Bump) {
            gated.bump = None;
            lines.push(stays_off("bump", &format!("preflight disabled ({why})")));
        }
    }
    if gated.voice_rooms.is_some() {
        if let Some(why) = not_ready(&report, preflight::Feature::VoiceRooms) {
            gated.voice_rooms = None;
            lines.push(stays_off(
                "voice_rooms",
                &format!("preflight disabled ({why})"),
            ));
        }
    }
    Gated { plan: gated, lines }
}

/// Builds the welcome feature from its plan: reads and validates the template, wires the runtime
/// to the given ports and wraps it for the registry (core database, two job kinds, home guild).
/// `Ok(None)` when welcome is not planned. An unusable template stops welcome with one line that
/// names a stable code (`template_unreadable`, or the template's own refusal code) and nothing
/// from the file.
pub fn build_welcome<X, D, S, W, P, M, A, G>(
    plan: &FeaturePlan,
    ports: WelcomePorts<S, W, P, M, A, G>,
    bot_user_id: u64,
    read_template: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<Box<dyn Feature<X, D>>>, String>
where
    X: Send + Sync + 'static,
    D: Send + Sync + 'static,
    S: RoleSource + Send + Sync + 'static,
    W: RoleWriter + Send + Sync + 'static,
    P: Sleeper + Send + Sync + 'static,
    M: MessageSender + Send + Sync + 'static,
    A: StaffAlerter + Send + Sync + 'static,
    G: GuildLookup + 'static,
{
    let Some(welcome) = &plan.welcome else {
        return Ok(None);
    };
    let key = welcome.config.template_path.as_deref().unwrap_or("");
    let Some(source) = read_template(key) else {
        return Err(stays_off(
            "welcome",
            "template unreadable (template_unreadable)",
        ));
    };
    let ids = welcome.ids.clone();
    let template = WelcomeTemplate::load(&source, &ids).map_err(|error| {
        stays_off(
            "welcome",
            &format!(
                "template refused ({}: {})",
                welcome_config::KEY_TEMPLATE_PATH,
                error.kind().code()
            ),
        )
    })?;
    let runtime = WelcomeRuntime {
        config: welcome.config.clone(),
        template,
        ids,
        source: ports.source,
        writer: ports.writer,
        sleeper: ports.sleeper,
        sender: ports.sender,
        alerter: ports.alerter,
        staff_alert_channel: welcome.staff_alert_channel,
        bot_user_id,
        grant_policy: GrantPolicy {
            protected_role_ids: welcome.protected_role_ids.clone(),
            ..GrantPolicy::default()
        },
    };
    let feature = WelcomeFeature::new(runtime, ports.guilds);
    Ok(Some(Box::new(WelcomeJobs::new(
        Box::new(feature),
        welcome.home_guild,
    ))))
}

/// What building the features needs from Discord.
pub struct Services {
    pub http: Arc<serenity::Http>,
    pub cache: Arc<serenity::Cache>,
    pub bot_user_id: u64,
    pub reaction: Arc<dyn ReactionServices>,
    /// The safeword runtime, present exactly when the plan has the safeword (see
    /// [`safeword_runtime`]).
    pub safeword: Option<Arc<SafewordRuntime>>,
    /// The `/embed` runtime, present exactly when the plan has embeds (see [`embed_runtime`]).
    pub embeds: Option<Arc<EmbedRuntime>>,
}

/// What [`safeword_runtime`] needs besides the plan.
pub struct SafewordParts {
    pub http: Arc<serenity::Http>,
    pub cache: Arc<serenity::Cache>,
    pub bot_user_id: u64,
    pub store: StoreSpec,
    pub protected_role_ids: Vec<u64>,
}

/// The safeword runtime for a plan that has the safeword; `None` otherwise.
pub fn safeword_runtime(plan: &FeaturePlan, parts: SafewordParts) -> Option<Arc<SafewordRuntime>> {
    let command = plan.safeword.clone()?;
    Some(Arc::new(SafewordRuntime::new(RuntimeDeps {
        command,
        http: parts.http,
        cache: parts.cache,
        bot_user_id: parts.bot_user_id,
        store: SharedStore::new(parts.store),
        staff_alert_channel: plan.staff_alert_channel,
        protected_role_ids: parts.protected_role_ids,
    })))
}

/// Builds the planned features, in registration order: flash, safeword, reaction roles. An empty
/// plan builds nothing.
pub fn build_features<X: Sync + 'static, D: Sync + 'static>(
    plan: &FeaturePlan,
    services: &Services,
) -> Vec<Box<dyn Feature<X, D>>> {
    let mut built: Vec<Box<dyn Feature<X, D>>> = Vec::new();
    if let Some(settings) = &plan.flash {
        let ports = Arc::new(SerenityFlashPorts {
            http: services.http.clone(),
            cache: services.cache.clone(),
            staff_alert_channel: plan.staff_alert_channel,
        });
        built.push(Box::new(FlashFeature::new(FlashDeps {
            settings: settings.clone(),
            ports: ports.clone(),
            alerts: ports,
            clock: Arc::new(SystemClock),
        })));
    }
    if let (Some(_), Some(runtime)) = (&plan.safeword, &services.safeword) {
        built.push(Box::new(SafewordHook::new(runtime.clone())));
    }
    if let Some(rr) = &plan.reaction_roles {
        let env = ReactionEnv {
            home_guild_id: Some(rr.home_guild),
            protected_roles_invalid: rr.protected_roles_invalid,
            protected_role_ids: rr.protected_role_ids.clone(),
            safeword_restricted_role_ids: rr.safeword_restricted_role_ids.clone(),
            staff_alert_channel_id: rr.staff_alert_channel,
            bot_user_id: services.bot_user_id,
        };
        built.push(Box::new(ReactionRolesFeature::live(
            env,
            services.reaction.clone(),
        )));
    }
    if let (Some(_), Some(runtime)) = (&plan.embeds, &services.embeds) {
        built.push(Box::new(EmbedHook::new(runtime.clone())));
    }
    built
}

// ---------------------------------------------------------------------------
// The statdocks shadow composition (W8-SD-B)
// ---------------------------------------------------------------------------

/// The dedicated entry has its own timer and owns this memory until shutdown.
/// It needs neither the ordinary scheduler task nor a live rename port.
pub(crate) struct StatdockObserver {
    settings: crate::statdocks::policy::StatdockSettings,
    state: crate::statdocks::shadow::ShadowState,
}

impl StatdockObserver {
    pub(crate) fn new(settings: crate::statdocks::policy::StatdockSettings) -> Self {
        Self {
            settings,
            state: crate::statdocks::shadow::ShadowState::new(),
        }
    }

    pub(crate) fn period(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.settings.effective_interval_secs())
    }

    pub(crate) fn observe(
        &mut self,
        snapshot: &crate::statdocks::runtime::CacheSnapshot,
        home: u64,
        now: i64,
        report: &crate::shadow_report::ShadowReport,
    ) {
        use crate::shadow_report::{Feature::StatDocks, Outcome, Reason};
        use crate::statdocks::policy::DockKind;
        use crate::statdocks::runtime::{self, HomeStatus};

        let read = runtime::home_facts(snapshot, home, now);
        let available = matches!(read.status, HomeStatus::Complete | HomeStatus::Partial);
        let mut settings = self.settings.clone();
        // Even an initially complete member snapshot can go stale: GUILDS does
        // not deliver the privileged GUILD_MEMBERS membership stream.
        settings.docks.retain(|dock| {
            available
                && match dock.kind {
                    DockKind::Boosts => read.facts.boost_count.is_some(),
                    DockKind::Channels => read.facts.channel_count.is_some(),
                    DockKind::Countdown(_) => true,
                    DockKind::Members | DockKind::Humans | DockKind::Bots | DockKind::Role(_) => {
                        false
                    }
                }
        });
        let missing = self.settings.docks.len() - settings.docks.len();
        let result = runtime::tick(&self.state, snapshot, home, now, &settings);
        self.state = result.shadow.state;
        let counts = result.shadow.report;
        for (count, outcome, reason) in [
            (missing, Outcome::Refuse, Reason::CacheIncomplete),
            (
                counts.renames_simulated,
                Outcome::Would,
                Reason::WouldRename,
            ),
            (
                counts.renames_not_shadow,
                Outcome::Error,
                Reason::ObserverFailed,
            ),
            (
                counts.docks_not_simulated - counts.renames_not_shadow,
                Outcome::Skip,
                Reason::PolicySkip,
            ),
        ] {
            for _ in 0..count {
                report.record(StatDocks, outcome, reason);
            }
        }
        if missing != 0 {
            report.mark_gap();
        }
    }
}

/// The composed statdocks shadow: the one scheduler the plan asked for.
///
/// The composition owns no rename port. It holds the shadow task and the handle
/// that stops it; the only thing it can do is read the cache through the
/// injected [`SnapshotSource`] and hand redacted counts to the injected
/// [`ShadowSink`].
#[allow(dead_code)] // the startup card wires this seam; W8-SD-B composes it only
pub struct StatdockComposition {
    handle: crate::statdocks::runtime::ShadowSchedulerHandle,
    schedulers: usize,
}

impl StatdockComposition {
    /// How many schedulers this composition holds.
    #[allow(dead_code)] // the startup card wires this seam; W8-SD-B composes it only
    pub fn schedulers(&self) -> usize {
        self.schedulers
    }

    /// The handle of the shadow task.
    #[allow(dead_code)] // the startup card wires this seam; W8-SD-B composes it only
    pub fn handle(&self) -> &crate::statdocks::runtime::ShadowSchedulerHandle {
        &self.handle
    }

    /// Stops the shadow task and waits for it to exit.
    #[allow(dead_code)] // the startup card wires this seam; W8-SD-B composes it only
    pub async fn stop(self) {
        self.handle.shutdown();
        self.handle.join().await;
    }
}

impl fmt::Debug for StatdockComposition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StatdockComposition")
            .field("schedulers", &self.schedulers)
            .field("finished", &self.handle.is_finished())
            .finish()
    }
}

/// Composes the statdocks shadow scheduler from the gated plan.
///
/// `None` when the plan does not hold a statdocks feature: an absent, off,
/// refused or `live` statdocks composes nothing, starts no task and reads no
/// cache. Otherwise exactly one scheduler is built and started.
///
/// The composition is deliberately free of any write capability: the cache is
/// read through the injected [`SnapshotSource`], the counts leave through the
/// injected [`ShadowSink`], and there is no rename port to hand to anybody.
#[allow(dead_code)] // the startup card wires this seam; W8-SD-B composes it only
pub fn compose_statdocks<C, S, K>(
    plan: &StatdockPlan,
    source: Arc<S>,
    sink: Arc<K>,
    clock: Arc<C>,
) -> Option<StatdockComposition>
where
    C: crate::jobs::runner::Clock,
    S: crate::statdocks::runtime::SnapshotSource,
    K: crate::statdocks::runtime::ShadowSink,
{
    // Only a shadow runs here. A plan that somehow holds another mode composes
    // nothing rather than a task that would do nothing.
    if plan.settings.mode != crate::settings::Mode::Shadow {
        return None;
    }
    let scheduler = crate::statdocks::runtime::ShadowScheduler::new(
        clock,
        source,
        sink,
        plan.home_guild,
        plan.settings.clone(),
    );
    let handle = scheduler.spawn();
    Some(StatdockComposition {
        handle,
        schedulers: 1,
    })
}

// ---------------------------------------------------------------------------
// The log routing shadow composition (W8-LG-B)
// ---------------------------------------------------------------------------

/// The log routing feature, as planned from the settings (W8-LG-B).
///
/// The plan exists only for a valid `shadow` mode with a usable home guild.
/// `live` is refused and `off` is silent, so the plan is never a live plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogRoutingPlan {
    /// The parsed `LOGROUTE_*` keys.
    pub settings: crate::log_routing::policy::RouteSettings,
    /// `GUILD_ID`: the one guild the observer watches.
    pub home_guild: u64,
}

/// The outcome of planning the log routing feature (W8-LG-B).
///
/// The plan and the lines travel together, so a caller cannot compose an
/// observer without also being able to print why one was not composed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogRoutingOutcome {
    /// The plan, present only for a valid shadow with a usable home guild.
    pub plan: Option<LogRoutingPlan>,
    /// Start-up lines: states and stable codes. Never an id, a value or a name.
    pub lines: Vec<String>,
}

/// What one Serenity event proves to the log routing observer (W8-LG-B).
///
/// The struct holds plain facts only: ids, counts and flags. It carries no
/// message text, no user name, no channel name and no title, so no user
/// content can enter the observer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogRoutingFacts {
    /// The guild the event belongs to, when the event proved one.
    pub guild_id: Option<u64>,
    /// The channel the event happened in, when the facts know it.
    pub source_channel: Option<u64>,
    /// The category the source channel sits in, when the facts know it.
    pub category: Option<u64>,
    /// The member or user the event is about, when the facts know it.
    pub actor: Option<u64>,
    /// The roles the actor holds.
    pub actor_roles: Vec<u64>,
    /// Whether the actor is a bot, when the facts know it.
    pub actor_is_bot: Option<bool>,
    /// Whether the source is private (a DM or a group DM), when the facts know it.
    pub private_source: Option<bool>,
    /// How many messages the event affected, when the facts count them.
    pub message_count: Option<u64>,
}

/// The facts the observer needs, read from one Serenity event.
///
/// The adapter is deliberately conservative: it reports only what the event
/// payload itself proves. An event whose kind cannot be proven becomes
/// [`EventKind::Unknown`], and the mapper then skips it, so the observer never
/// invents a kind.
pub fn log_routing_facts(
    event: &serenity::FullEvent,
    facts: &LogRoutingFacts,
    home_guild: u64,
) -> crate::log_routing::events::EventFacts {
    use crate::log_routing::events::{EventFacts, EventKind, EventProof};
    use crate::log_routing::policy::Tri;

    let tri = |value: Option<bool>| match value {
        Some(true) => Tri::Yes,
        Some(false) => Tri::No,
        None => Tri::Unknown,
    };
    // Fail closed: the guild is the home one only when the event proved the
    // home guild itself. An event with no guild id is never the home guild.
    let guild_is_home = match facts.guild_id {
        Some(id) if id == home_guild => Tri::Yes,
        Some(_) => Tri::No,
        None => Tri::Unknown,
    };
    let (kind, proof) = match event {
        serenity::FullEvent::MessageDelete { .. } => {
            let count = facts.message_count.unwrap_or(1);
            if count > 1 {
                (
                    EventKind::MessagesBulkDeleted,
                    EventProof::MessageBulkDelete,
                )
            } else {
                (EventKind::MessageDeleted, EventProof::MessageDelete)
            }
        }
        serenity::FullEvent::MessageDeleteBulk { .. } => (
            EventKind::MessagesBulkDeleted,
            EventProof::MessageBulkDelete,
        ),
        serenity::FullEvent::MessageUpdate { .. } => {
            (EventKind::MessageEdited, EventProof::MessageEdit)
        }
        serenity::FullEvent::GuildMemberAddition { .. } => {
            (EventKind::MemberJoined, EventProof::MemberJoin)
        }
        serenity::FullEvent::GuildMemberRemoval { .. } => {
            (EventKind::MemberLeft, EventProof::MemberLeave)
        }
        serenity::FullEvent::GuildBanAddition { .. } => {
            (EventKind::MemberBanned, EventProof::MemberBan)
        }
        serenity::FullEvent::GuildBanRemoval { .. } => {
            (EventKind::MemberUnbanned, EventProof::MemberUnban)
        }
        serenity::FullEvent::GuildMemberUpdate { .. } => {
            (EventKind::RolesChanged, EventProof::RoleChange)
        }
        serenity::FullEvent::ChannelCreate { .. } => {
            (EventKind::ChannelCreated, EventProof::ChannelCreate)
        }
        serenity::FullEvent::ChannelDelete { .. } => {
            (EventKind::ChannelDeleted, EventProof::ChannelDelete)
        }
        serenity::FullEvent::ChannelUpdate { .. } => {
            (EventKind::ChannelUpdated, EventProof::ChannelUpdate)
        }
        serenity::FullEvent::VoiceStateUpdate { .. } => {
            (EventKind::VoiceJoined, EventProof::VoiceJoin)
        }
        serenity::FullEvent::InviteCreate { .. } => {
            (EventKind::InviteCreated, EventProof::InviteCreate)
        }
        serenity::FullEvent::InviteDelete { .. } => {
            (EventKind::InviteDeleted, EventProof::InviteDelete)
        }
        serenity::FullEvent::GuildEmojisUpdate { .. } => {
            (EventKind::EmojiChanged, EventProof::EmojiChange)
        }
        // Every other event: the shape is not known, so no kind is proven.
        _ => (EventKind::Unknown, EventProof::None),
    };
    EventFacts {
        kind,
        guild_is_home,
        source_channel: facts.source_channel,
        category: facts.category,
        actor: facts.actor,
        actor_roles: facts.actor_roles.clone(),
        actor_is_bot: tri(facts.actor_is_bot),
        private_source: tri(facts.private_source),
        message_count: facts.message_count,
        proof,
    }
}

/// Reads the facts of one Serenity event out of the cache.
///
/// The reader is deliberately conservative: it reports only what the event
/// payload or the cache proves. A fact that is not proven stays `None`, and
/// the policy then fails closed on it.
///
/// It reads the cache only: it makes no HTTP call, writes nothing and holds no
/// sender.
pub fn read_log_routing_facts(
    event: &serenity::FullEvent,
    cache: &serenity::Cache,
) -> LogRoutingFacts {
    use serenity::FullEvent as E;
    let mut facts = LogRoutingFacts::default();
    let (guild, channel, actor, count) = match event {
        E::Message { new_message } => (
            new_message.guild_id.map(|g| g.get()),
            Some(new_message.channel_id.get()),
            Some(new_message.author.id.get()),
            Some(1),
        ),
        E::MessageUpdate { event, new, .. } => (
            event
                .guild_id
                .or_else(|| new.as_ref().and_then(|m| m.guild_id))
                .map(|g| g.get()),
            Some(event.channel_id.get()),
            event.author.as_ref().map(|a| a.id.get()),
            Some(1),
        ),
        E::MessageDelete {
            channel_id,
            guild_id,
            ..
        } => (
            guild_id.map(|g| g.get()),
            Some(channel_id.get()),
            None,
            Some(1),
        ),
        E::MessageDeleteBulk {
            channel_id,
            guild_id,
            multiple_deleted_messages_ids,
        } => (
            guild_id.map(|g| g.get()),
            Some(channel_id.get()),
            None,
            // A bulk delete carries the count of the messages it removed: the
            // mapper refuses a bulk delete that claims to be a single one, so
            // reporting one here would make every bulk delete unprovable.
            Some(multiple_deleted_messages_ids.len() as u64),
        ),
        E::GuildMemberAddition { new_member } => (
            Some(new_member.guild_id.get()),
            None,
            Some(new_member.user.id.get()),
            None,
        ),
        E::GuildMemberRemoval { guild_id, user, .. } => {
            (Some(guild_id.get()), None, Some(user.id.get()), None)
        }
        E::GuildBanAddition {
            guild_id,
            banned_user,
        } => (Some(guild_id.get()), None, Some(banned_user.id.get()), None),
        E::GuildBanRemoval {
            guild_id,
            unbanned_user,
        } => (
            Some(guild_id.get()),
            None,
            Some(unbanned_user.id.get()),
            None,
        ),
        E::GuildMemberUpdate { event, .. } => (
            Some(event.guild_id.get()),
            None,
            Some(event.user.id.get()),
            None,
        ),
        E::ChannelCreate { channel } => (Some(channel.guild_id.get()), None, None, None),
        E::ChannelDelete { channel, .. } => (Some(channel.guild_id.get()), None, None, None),
        E::ChannelUpdate { old, .. } => (old.as_ref().map(|c| c.guild_id.get()), None, None, None),
        E::VoiceStateUpdate { new, .. } => (
            new.guild_id.map(|g| g.get()),
            new.channel_id.map(|c| c.get()),
            Some(new.user_id.get()),
            None,
        ),
        E::InviteCreate { data } => (data.guild_id.map(|g| g.get()), None, None, None),
        E::InviteDelete { data } => (data.guild_id.map(|g| g.get()), None, None, None),
        E::GuildEmojisUpdate { guild_id, .. } => (Some(guild_id.get()), None, None, None),
        // Every other event: the facts stay empty, so the mapper skips it.
        _ => (None, None, None, None),
    };
    facts.guild_id = guild;
    facts.message_count = count;
    // A channel id of zero is "no channel", not the channel with id zero.
    facts.source_channel = channel.filter(|id| *id != 0);
    facts.actor = actor;
    // The roles the actor holds and whether it is a bot, when the cache knows
    // the member.
    if let (Some(guild_id), Some(actor)) = (guild, actor) {
        if let Some(cached) = cache.guild(serenity::GuildId::new(guild_id)) {
            if let Some(member) = cached.members.get(&serenity::UserId::new(actor)) {
                facts.actor_roles = member.roles.iter().map(|r| r.get()).collect();
                facts.actor_is_bot = Some(member.user.bot);
            }
        }
    }
    // A private source: an event with no guild id is never a guild event, and
    // a channel the cache does not know is a private channel, not a guild one.
    facts.private_source = match guild {
        None => Some(true),
        Some(_) => facts.source_channel.map(|id| !is_guild_channel(cache, id)),
    };
    // The category of the source channel, when the cache knows the channel.
    facts.category = facts
        .source_channel
        .and_then(|id| category_of(cache, id))
        .filter(|id| *id != 0);
    facts
}

/// The category a channel sits in, when the cache knows the channel.
fn category_of(cache: &serenity::Cache, channel_id: u64) -> Option<u64> {
    let channel = serenity::ChannelId::new(channel_id);
    for guild in cache.guilds() {
        let Some(guild) = cache.guild(guild) else {
            continue;
        };
        if let Some(found) = guild.channels.get(&channel) {
            return found.parent_id.map(|p| p.get());
        }
    }
    None
}

/// Whether the cache knows the channel as a guild channel.
///
/// A channel the cache does not know is not widened into a guild channel: the
/// source is treated as private, so the policy fails closed.
fn is_guild_channel(cache: &serenity::Cache, channel_id: u64) -> bool {
    let channel = serenity::ChannelId::new(channel_id);
    for guild in cache.guilds() {
        let Some(guild) = cache.guild(guild) else {
            continue;
        };
        if guild.channels.contains_key(&channel) {
            return true;
        }
    }
    false
}

/// The shadow observer of the log router (W8-LG-B).
///
/// The observer owns NO sender: it has no writer, no HTTP client, no database
/// handle and no way to reach Discord, so it can never post and can never
/// write to SQLite. It counts what the pure policy would have done.
pub struct LogRoutingObserver {
    settings: crate::log_routing::policy::RouteSettings,
    home_guild: u64,
    counter: Mutex<crate::log_routing::shadow::ShadowCounter>,
}

impl fmt::Debug for LogRoutingObserver {
    /// The `Debug` form of the observer.
    ///
    /// It prints counts and stable codes only: the home guild id, the settings
    /// and the counted destinations are never written out.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LogRoutingObserver")
            .field("mode", &self.settings.mode())
            .field("is_active", &self.is_active())
            .field("counts", &self.counts())
            .finish()
    }
}

impl LogRoutingObserver {
    /// A new observer for the given settings and home guild.
    pub fn new(settings: crate::log_routing::policy::RouteSettings, home_guild: u64) -> Self {
        let mode = settings.mode();
        Self {
            settings,
            home_guild,
            counter: Mutex::new(crate::log_routing::shadow::ShadowCounter::new(mode)),
        }
    }

    /// Whether the observer observes and emits at all.
    pub fn is_active(&self) -> bool {
        self.counter.lock().unwrap().is_active()
    }

    /// Observes one Serenity event.
    ///
    /// The facts are read from the cache, mapped by the pure mapper and
    /// decided by the pure policy. The observer only counts the decision: it
    /// sends nothing and writes nothing.
    pub fn observe_event(&self, event: &serenity::FullEvent, cache: &serenity::Cache) {
        let facts = read_log_routing_facts(event, cache);
        let built = log_routing_facts(event, &facts, self.home_guild);
        self.observe(&built);
    }

    /// Observes one already-mapped event.
    ///
    /// The facts are mapped by the pure mapper and decided by the pure policy;
    /// the observer only counts the decision.
    pub fn observe(&self, facts: &crate::log_routing::events::EventFacts) {
        let mut counter = self.counter.lock().unwrap();
        let mapped = crate::log_routing::events::map(facts);
        let Some(context) = mapped.context() else {
            return;
        };
        let Some(event) = mapped.event() else {
            return;
        };
        let decision = crate::log_routing::policy::decide(&self.settings, event, &context);
        counter.observe(decision);
    }

    /// The counts collected so far in the open hour.
    pub fn counts(&self) -> crate::log_routing::shadow::Counts {
        self.counter.lock().unwrap().counts().clone()
    }

    /// The aggregate of the hour that ended, if a new hour started.
    ///
    /// The hourly emission is not wired yet: the counter's own window is
    /// opened by the first call, and the aggregate of the hour that ended is
    /// handed out by the first call in the next hour.
    #[allow(dead_code)] // the hourly emission is wired by a later card
    pub fn aggregate(&self, now: i64) -> Option<crate::log_routing::shadow::Aggregate> {
        self.counter.lock().unwrap().aggregate(now)
    }
}

impl fmt::Display for LogRoutingObserver {
    /// The counts of the open hour, as `would_send=<n>` and one
    /// `drop:<reason>=<n>` per drop reason that was counted.
    ///
    /// The line carries counts and stable codes only: no channel id, no user
    /// id, no name and no message text.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let counts = self.counts();
        let mut parts = vec![format!("would_send={}", counts.would_send())];
        for (outcome, count) in counts.outcomes() {
            if let crate::log_routing::shadow::Outcome::Drop(reason) = outcome {
                parts.push(format!("drop:{}={}", reason.code(), count));
            }
        }
        f.write_str(&parts.join(" "))
    }
}

/// The composed log routing observer: the one observer the plan asked for.
#[derive(Clone, Debug)]
pub struct LogRoutingComposition {
    observer: Arc<LogRoutingObserver>,
}

impl LogRoutingComposition {
    /// The observer of the composition.
    pub fn observer(&self) -> &Arc<LogRoutingObserver> {
        &self.observer
    }
}

/// Observes one Serenity event with the observer, if there is one.
///
/// `None` means the feature is off, refused or was never composed: the event
/// is then not observed at all. The observer counts what the router would do
/// and sends nothing.
pub fn observe_log_routing(
    observer: Option<&Arc<LogRoutingObserver>>,
    event: &serenity::FullEvent,
    cache: &serenity::Cache,
) {
    if let Some(observer) = observer {
        observer.observe_event(event, cache);
    }
}

/// Plans the log routing feature (W8-LG-B).
///
/// The rules are the composition rules of the card:
/// * the mode key absent, blank, `off` or a word that is not a mode -> the
///   feature is absent and silent;
/// * `live` -> refused with a stable code, because this card builds the shadow
///   only and the live path is a separate, separately gated card;
/// * a refused setting -> absent with one line naming the key and a stable
///   code, never the value;
/// * no usable home guild -> absent with the `home_guild_missing` code.
///
/// Pure: it reads the settings through `lookup` and the guild through
/// `config`, and it touches no file, no clock and no Discord.
pub fn plan_log_routing(
    lookup: &dyn Fn(&str) -> Option<String>,
    config: &Config,
) -> LogRoutingOutcome {
    use crate::log_routing::policy as route_policy;
    let mut outcome = LogRoutingOutcome::default();
    let raw = lookup(route_policy::KEY_MODE);
    let word = raw.as_deref().map(str::trim).unwrap_or("");
    if word.is_empty() {
        // Absent: the feature was not asked for, so it says nothing at all.
        return outcome;
    }
    match crate::settings::parse_mode(route_policy::KEY_MODE, Some(word)) {
        // The shared parser returns Off for both a typo and an explicit off, so
        // the raw word decides which one it is.
        Ok(Mode::Off) if !word.eq_ignore_ascii_case("off") => {
            // The mode key is named, the word is not.
            outcome.lines.push(stays_off(
                "log_routing",
                &format!("{}: invalid_setting", route_policy::KEY_MODE),
            ));
            return outcome;
        }
        Ok(Mode::Off) => {
            // Explicitly off: silent, like every other feature.
            return outcome;
        }
        Ok(Mode::Live) => {
            // The live path is a separate card with its own port and its own gate.
            // Refusing it here keeps this card shadow-only. The code names the
            // refusal, not the mode word, so the value never reaches the line.
            outcome.lines.push(stays_off(
                "log_routing",
                &format!(
                    "setting refused ({}: mode_not_supported)",
                    route_policy::KEY_MODE
                ),
            ));
            return outcome;
        }
        Ok(Mode::Shadow) => {}
        Err(_) => {
            // An unreadable mode word is off. The mode key is named, the word is not.
            outcome.lines.push(stays_off(
                "log_routing",
                &format!("{}: invalid_setting", route_policy::KEY_MODE),
            ));
            return outcome;
        }
    }
    let home = match guild_filter(config.guild_id, &config.invalid_core_keys) {
        GuildFilter::Only(guild) => Some(guild),
        GuildFilter::Any | GuildFilter::Closed => None,
    };
    let Some(home_guild) = home.filter(|id| *id != 0) else {
        outcome.lines.push(stays_off(
            "log_routing",
            "home guild missing (home_guild_missing)",
        ));
        return outcome;
    };
    match route_policy::RouteSettings::from_lookup(|key| lookup(key)) {
        Err(error) => {
            outcome.lines.push(stays_off(
                "log_routing",
                &format!("setting refused ({}: {})", error.key(), error.kind().code()),
            ));
        }
        Ok(settings) => {
            outcome.lines.push(format!(
                "Feature log_routing planned: mode={}.",
                mode_word(settings.mode())
            ));
            outcome.plan = Some(LogRoutingPlan {
                settings,
                home_guild,
            });
        }
    }
    outcome
}

/// Plans the logger routing feature and merges its lines into the plan.
///
/// The lines become the lines of the plan, so the caller that prints the
/// plan's lines prints the log routing line too. The plan of the feature
/// itself stays separate: only the composition reads it.
pub fn plan_log_routing_feature(
    plan: &mut FeaturePlan,
    lookup: &dyn Fn(&str) -> Option<String>,
    config: &Config,
) {
    let outcome = plan_log_routing(lookup, config);
    plan.lines.extend(outcome.lines);
}

/// Composes the logger routing shadow observer (W8-LG-B) from the gated plan.
///
/// `None` when the feature is absent, off, refused or `live`. Otherwise
/// exactly one observer is built. The observer counts decisions and sends
/// nothing.
pub fn compose_log_routing_observer(
    lookup: &dyn Fn(&str) -> Option<String>,
    config: &Config,
) -> Option<Arc<LogRoutingObserver>> {
    plan_log_routing(lookup, config)
        .plan
        .as_ref()
        .and_then(compose_log_routing)
        .map(|composed| composed.observer().clone())
}

/// Composes the log routing observer from the gated plan.
///
/// `None` when the plan does not hold a log routing feature: an absent, off,
/// refused or `live` feature composes nothing, starts no task and reads no
/// event. Otherwise exactly one observer is built.
///
/// The composition is deliberately free of any write capability: the observer
/// holds the policy settings and the shadow counter and nothing else, so it
/// owns no sender and can never post.
pub fn compose_log_routing(plan: &LogRoutingPlan) -> Option<LogRoutingComposition> {
    // Only a shadow runs here. A plan that somehow holds another mode composes
    // nothing rather than an observer that would do nothing.
    if plan.settings.mode() != Mode::Shadow {
        return None;
    }
    Some(LogRoutingComposition {
        observer: Arc::new(LogRoutingObserver::new(
            plan.settings.clone(),
            plan.home_guild,
        )),
    })
}

/// True when the log routing feature needs the core database.
///
/// The observer is a counter in memory: it reads no store and writes none, so
/// it never needs the core database.
#[allow(dead_code)] // the startup card reads this seam; the observer needs no store
pub fn log_routing_needs_core_db(_plan: &LogRoutingPlan) -> bool {
    false
}

// ---------------------------------------------------------------------------
// The voice-room shadow composition (W8-VR-B)
// ---------------------------------------------------------------------------

/// The voice-room feature, as planned from the settings (W8-VR-B).
///
/// The plan exists only for a valid `shadow` mode with a usable home guild, a category and a
/// hub channel. `live` is refused and `off` is silent, so the plan is never a live plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceRoomsPlan {
    /// The parsed `VC_*` keys.
    pub settings: crate::voice_rooms::config::VoiceSettings,
    /// `GUILD_ID`: the one guild the shadow counts hub joins in.
    pub home_guild: u64,
}

/// The outcome of planning the voice-room feature (W8-VR-B): the plan and the start-up lines
/// travel together.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VoiceRoomsOutcome {
    /// The plan, present only for a valid shadow.
    pub plan: Option<VoiceRoomsPlan>,
    /// Start-up lines: states and stable codes. Never an id, a value or a name.
    pub lines: Vec<String>,
}

/// Plans the voice-room feature (W8-VR-B).
///
/// The rules are the composition rules of the card:
/// * the mode key absent, blank or `off` -> the feature is absent and silent;
/// * a word that is not a mode -> absent with one line naming the key (never the word);
/// * `live` -> refused with a stable code, because this card builds the shadow only and the
///   live path is a separate, separately gated card;
/// * no usable home guild -> absent with the `home_guild_missing` code;
/// * a refused setting -> absent with one line naming the key and a stable code, never the
///   value;
/// * a shadow with no category or no hub channel -> absent with the `not ready` code, so a
///   started shadow always has somewhere to count.
///
/// Pure: it reads the settings through `lookup` and the guild through `config`, and it touches
/// no file, no clock and no Discord.
pub fn plan_voice_rooms(
    lookup: &dyn Fn(&str) -> Option<String>,
    config: &Config,
) -> VoiceRoomsOutcome {
    use crate::voice_rooms::config as voice_config;
    const NAME: &str = "voice_rooms";
    let mut outcome = VoiceRoomsOutcome::default();
    let raw = lookup(voice_config::KEY_MODE);
    let word = raw.as_deref().map(str::trim).unwrap_or("");
    if word.is_empty() {
        // Absent: the feature was not asked for, so it says nothing at all.
        return outcome;
    }
    match crate::settings::parse_mode(voice_config::KEY_MODE, Some(word)) {
        // The shared parser returns Off for both a typo and an explicit off, so the raw word
        // decides which one it is.
        Ok(Mode::Off) if !word.eq_ignore_ascii_case("off") => {
            outcome.lines.push(stays_off(
                NAME,
                &format!("{}: invalid_setting", voice_config::KEY_MODE),
            ));
            return outcome;
        }
        Ok(Mode::Off) => return outcome,
        Ok(Mode::Live) => {
            // The live path is a separate card with its own ports, store and owner gate. The
            // code names the refusal, not the mode word, so the value never reaches the line.
            outcome.lines.push(stays_off(
                NAME,
                &format!(
                    "setting refused ({}: mode_not_supported)",
                    voice_config::KEY_MODE
                ),
            ));
            return outcome;
        }
        Ok(Mode::Shadow) => {}
        Err(_) => {
            outcome.lines.push(stays_off(
                NAME,
                &format!("{}: invalid_setting", voice_config::KEY_MODE),
            ));
            return outcome;
        }
    }
    let home = match guild_filter(config.guild_id, &config.invalid_core_keys) {
        GuildFilter::Only(guild) => Some(guild),
        GuildFilter::Any | GuildFilter::Closed => None,
    };
    let Some(home_guild) = home.filter(|id| *id != 0) else {
        outcome
            .lines
            .push(stays_off(NAME, "home guild missing (home_guild_missing)"));
        return outcome;
    };
    let loaded = voice_config::load(|key| lookup(key), Some(home_guild));
    if let Some(error) = loaded.error {
        let code = match error.kind() {
            voice_config::ConfigErrorKind::Unreadable => "invalid_setting",
            voice_config::ConfigErrorKind::OutOfRange => "out_of_range",
        };
        outcome.lines.push(stays_off(
            NAME,
            &format!("setting refused ({}: {code})", error.key()),
        ));
        return outcome;
    }
    let settings = loaded.settings;
    match settings.readiness() {
        voice_config::Readiness::Ready => {}
        voice_config::Readiness::Misconfigured(reason) => {
            outcome
                .lines
                .push(stays_off(NAME, &format!("not ready ({})", reason.code())));
            return outcome;
        }
        // The mode is Shadow here, so the settings are never `Off`; a settings value that says
        // otherwise is refused rather than planned.
        voice_config::Readiness::Off => {
            outcome.lines.push(stays_off(
                NAME,
                &format!("{}: invalid_setting", voice_config::KEY_MODE),
            ));
            return outcome;
        }
    }
    outcome.lines.push(format!(
        "Feature voice_rooms planned: mode={}.",
        mode_word(settings.mode())
    ));
    outcome.plan = Some(VoiceRoomsPlan {
        settings,
        home_guild,
    });
    outcome
}

/// Plans the voice-room feature into the plan: the plan of the feature and its start-up lines.
fn plan_voice_rooms_feature(
    plan: &mut FeaturePlan,
    lookup: &dyn Fn(&str) -> Option<String>,
    config: &Config,
) {
    let outcome = plan_voice_rooms(lookup, config);
    plan.voice_rooms = outcome.plan;
    plan.lines.extend(outcome.lines);
}

/// What the composed voice-room shadow is built on. The ports are handed to the runtime because
/// it owns them, but in shadow the runtime never calls one of them.
pub struct VoiceRoomsParts {
    pub ports: Arc<dyn crate::voice_rooms::runtime::RoomPorts>,
    pub alerts: Arc<dyn crate::voice_rooms::runtime::StaffAlerter>,
    pub clock: Arc<dyn crate::jobs::runner::Clock>,
    /// The bot's own user id: its own voice events are ignored.
    pub bot_user_id: Option<u64>,
}

/// The composed voice-room shadow: the one runtime the plan asked for.
pub struct VoiceRoomsComposition {
    feature: Arc<crate::voice_rooms::runtime::VoiceRoomsFeature>,
}

impl fmt::Debug for VoiceRoomsComposition {
    /// The tally as codes and counts only: no id, no setting and no name.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VoiceRoomsComposition")
            .field("tally", &self.feature.shadow_summary())
            .finish()
    }
}

impl VoiceRoomsComposition {
    /// The shadow runtime (its tally is `shadow_summary`: codes and counts).
    pub fn feature(&self) -> &Arc<crate::voice_rooms::runtime::VoiceRoomsFeature> {
        &self.feature
    }

    /// The registry hook of the shadow.
    pub fn hook(&self) -> VoiceRoomsHook {
        VoiceRoomsHook {
            feature: self.feature.clone(),
        }
    }
}

/// The registry hook of the voice-room shadow.
///
/// The hook is the shadow-only face of the runtime: it hands the runtime voice-state updates
/// and nothing else, it never passes a database, it registers no job kind and it ignores the
/// end of the cache fill (the runtime's reconcile). The runtime's own shadow rules are the
/// second layer; this hook does not rely on them to stay away from the store.
pub struct VoiceRoomsHook {
    feature: Arc<crate::voice_rooms::runtime::VoiceRoomsFeature>,
}

impl<X: Sync + 'static, D: Sync + 'static> Feature<X, D> for VoiceRoomsHook {
    fn name(&self) -> &'static str {
        "voice_rooms"
    }

    fn enabled(&self) -> bool {
        <crate::voice_rooms::runtime::VoiceRoomsFeature as Feature<X, D>>::enabled(&self.feature)
    }

    /// The shadow reads, writes and schedules nothing: it never needs the core database, so the
    /// registry opens none, registers no job kind and starts no runner for it.
    fn needs_core_db(&self) -> bool {
        false
    }

    fn handle<'a>(
        &'a self,
        _ctx: &'a X,
        event: &'a serenity::FullEvent,
        _data: &'a D,
        _guild: Option<u64>,
        _core_db: Option<&'a tokio_rusqlite::Connection>,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let serenity::FullEvent::VoiceStateUpdate { old, new } = event {
                let facts = crate::voice_rooms::runtime::facts_from_voice(old.as_ref(), new);
                // No database, whatever the registry offers: the shadow has no store.
                let _ = self.feature.process(facts, None).await;
            }
        })
    }
}

/// Composes the voice-room shadow from the gated plan (W8-VR-B).
///
/// `None` when the plan does not hold a shadow: a plan of any other mode, a plan whose settings
/// are not ready, or a plan for a guild other than the settings' own composes nothing. Otherwise
/// exactly one runtime is built from the existing `VoiceRoomsFeature`; no command is added and
/// nothing is registered with the Discord client.
pub fn compose_voice_rooms(
    plan: &VoiceRoomsPlan,
    parts: VoiceRoomsParts,
) -> Option<VoiceRoomsComposition> {
    // Only a shadow runs here. A plan that somehow holds another mode composes nothing.
    if plan.settings.mode() != Mode::Shadow || !plan.settings.is_active() {
        return None;
    }
    if plan.home_guild == 0 || plan.settings.guild_id() != Some(plan.home_guild) {
        return None;
    }
    let feature = crate::voice_rooms::runtime::VoiceRoomsFeature::new(
        crate::voice_rooms::runtime::VoiceDeps {
            settings: plan.settings.clone(),
            ports: parts.ports,
            alerts: parts.alerts,
            clock: parts.clock,
            bot_user_id: parts.bot_user_id,
        },
    );
    Some(VoiceRoomsComposition {
        feature: Arc::new(feature),
    })
}

/// True when the voice-room shadow needs the core database.
///
/// The shadow is a tally in memory: it reads no store and writes none, so it never does.
#[allow(dead_code)] // the startup card reads this seam; the shadow needs no store
pub fn voice_rooms_needs_core_db(_plan: &VoiceRoomsPlan) -> bool {
    false
}

/// What [`start_gated`] needs.
pub struct GatedStart<'a> {
    pub plan: &'a FeaturePlan,
    pub bot_user_id: u64,
    pub http: Arc<serenity::Http>,
    pub cache: Arc<serenity::Cache>,
    pub facts: &'a dyn FactSource,
    pub roles: &'a dyn RoleSource,
    pub store: StoreSpec,
    pub protected_role_ids: Vec<u64>,
    /// Builds the reaction-role services; it gets the safeword lookup when the safeword runs.
    pub reaction: &'a (dyn Fn(Option<SafewordLookup>) -> Arc<dyn ReactionServices> + Sync),
    pub read_template: &'a (dyn Fn(&str) -> Option<String> + Sync),
}

/// What [`start_gated`] hands to `setup`.
pub struct GatedFeatures<X, D> {
    /// The features to register, in order.
    pub features: Vec<Box<dyn Feature<X, D>>>,
    /// The safeword runtime, present exactly when the safeword was planned AND passed.
    pub safeword: Option<Arc<SafewordRuntime>>,
    /// The `/embed` runtime, present exactly when embeds were planned.
    pub embeds: Option<Arc<EmbedRuntime>>,
    pub bump: Option<Arc<BumpRuntime>>,
    pub log_outbox: Option<Arc<crate::log_outbox::wiring::Handle>>,
    /// The voice-room shadow runtime (W8-VR-B), present exactly when the voice rooms were planned
    /// in `shadow` mode AND passed the preflight. Its tally is counts only.
    #[allow(dead_code)] // read by the card that prints the shadow tally
    pub voice_rooms: Option<Arc<crate::voice_rooms::runtime::VoiceRoomsFeature>>,
    /// Preflight lines and the line of a welcome that could not be built. No id, path or value.
    pub lines: Vec<String>,
}

/// Preflight, then build: the one place that turns "what the environment asked for" into "what
/// is registered". Everything is built from the GATED plan: a feature the preflight refused has no
/// runtime, no feature and no registration, and the others still start.
pub async fn start_gated<X: Send + Sync + 'static, D: Send + Sync + 'static>(
    request: GatedStart<'_>,
) -> GatedFeatures<X, D> {
    let gated = startup_preflight(
        request.plan,
        request.bot_user_id,
        request.facts,
        request.roles,
    )
    .await;
    let mut lines = gated.lines;
    let built_plan = gated.plan;
    let mut outbox_store = request.store.clone();
    let log_outbox = if let Some(plan) = &built_plan.log_outbox {
        use crate::log_outbox::wiring;
        outbox_store
            .reserved
            .extend(plan.ticket_path.as_ref().map(PathBuf::from));
        match wiring::build(
            plan.clone(),
            request.bot_user_id,
            request.facts,
            request.http.clone(),
        )
        .await
        {
            Ok(handle) => Some(handle),
            Err(code) => {
                lines.push(stays_off(wiring::NAME, code));
                None
            }
        }
    } else {
        None
    };
    let bump = bump_discord::build(&built_plan, request.store.clone(), request.http.clone());
    let safeword = safeword_runtime(
        &built_plan,
        SafewordParts {
            http: request.http.clone(),
            cache: request.cache.clone(),
            bot_user_id: request.bot_user_id,
            store: request.store,
            protected_role_ids: request.protected_role_ids,
        },
    );
    // Reaction roles ask the safeword store whether a member is under safeword.
    let lookup: Option<SafewordLookup> = safeword.as_ref().map(|runtime| {
        let runtime = runtime.clone();
        Arc::new(move |guild: u64, member: u64| runtime.store().reaction_state(guild, member))
            as SafewordLookup
    });
    let services = Services {
        http: request.http.clone(),
        cache: request.cache.clone(),
        bot_user_id: request.bot_user_id,
        reaction: (request.reaction)(lookup),
        safeword: safeword.clone(),
        embeds: embed_runtime(&built_plan, request.http.clone()),
    };
    let embeds = services.embeds.clone();
    let mut features: Vec<Box<dyn Feature<X, D>>> = production_features();
    features.extend(build_features(&built_plan, &services));
    if let Some(welcome) = &built_plan.welcome {
        let ports = crate::welcome::discord::serenity_ports(
            request.http.clone(),
            request.cache.clone(),
            welcome.home_guild,
        );
        match build_welcome(
            &built_plan,
            ports,
            request.bot_user_id,
            request.read_template,
        ) {
            Ok(Some(feature)) => features.push(feature),
            Ok(None) => {}
            Err(line) => lines.push(line),
        }
    }
    if let Some(runtime) = &bump {
        features.push(Box::new(BumpHook::new(runtime.clone())));
    }
    if let Some(handle) = &log_outbox {
        features.push(Box::new(crate::log_outbox::wiring::Hook {
            handle: handle.clone(),
            store: outbox_store,
        }));
    }
    // The voice-room shadow (W8-VR-B): built only from the GATED plan, so a verdict that is not
    // `ready` leaves no runtime and no registration. The ports are the real ones but the shadow
    // never calls them; the hook needs no database and adds no command.
    let voice_rooms = built_plan.voice_rooms.as_ref().and_then(|voice| {
        let ports = Arc::new(crate::voice_rooms::runtime::SerenityRoomPorts {
            http: request.http.clone(),
            cache: request.cache.clone(),
            staff_alert_channel: built_plan.staff_alert_channel,
        });
        let composed = compose_voice_rooms(
            voice,
            VoiceRoomsParts {
                ports: ports.clone(),
                alerts: ports,
                clock: Arc::new(SystemClock),
                bot_user_id: Some(request.bot_user_id).filter(|id| *id != 0),
            },
        )?;
        features.push(Box::new(composed.hook()));
        Some(composed.feature().clone())
    });
    GatedFeatures {
        features,
        safeword,
        embeds,
        bump,
        log_outbox,
        voice_rooms,
        lines,
    }
}

/// The start-up decisions that depend on which planned features really started. Production
/// `setup` and `main` take these values from [`wire`] and from nowhere else.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wiring {
    /// The new reaction-role feature owns the reaction events (the legacy arms stand down).
    pub reaction_roles_owned: bool,
    /// The `/safeword` command has a running feature behind it.
    pub safeword_active: bool,
    /// The `/embed` command has a running feature behind it.
    pub embeds_active: bool,
    pub bump_active: bool,
    /// Channel ids the logger must never record (flash).
    pub flash_log_excluded: Vec<u64>,
}

/// Decides [`Wiring`] from the plan and from which features survived start-up. Pure.
pub fn wire(plan: &FeaturePlan, is_active: &dyn Fn(&str) -> bool) -> Wiring {
    Wiring {
        // Owned only if the feature was planned AND really started: a dropped feature must
        // leave the legacy arms in charge.
        reaction_roles_owned: plan.reaction_roles_owned() && is_active(reactions::FEATURE_NAME),
        safeword_active: plan.safeword_command() && is_active(SAFEWORD_FEATURE_NAME),
        embeds_active: plan.embeds_command() && is_active(embed_discord::FEATURE_NAME),
        bump_active: plan.bump_command() && is_active(bump_discord::FEATURE_NAME),
        flash_log_excluded: plan.log_excluded_channels(),
    }
}

/// The name the safeword feature registers under.
const SAFEWORD_FEATURE_NAME: &str = "safeword";

/// Stops the runner started by [`TokioJobStarter`].
struct JobControl {
    shutdown: JobSignal,
    finished: BoxFuture<'static, ()>,
}

/// The registry of enabled features and their shared state.
pub struct Features<X, D> {
    active: Vec<Box<dyn Feature<X, D>>>,
    guild: GuildFilter,
    core_db: Option<tokio_rusqlite::Connection>,
    jobs: Mutex<Option<JobControl>>,
    lines: Vec<String>,
}

/// Opens the core database (and its job table when jobs are wanted) off the
/// executor. The error is a stable code.
async fn open_core_db(
    settings: &Settings,
    init_jobs: bool,
) -> Result<rusqlite::Connection, &'static str> {
    let Some(path) = settings.core_db_path.clone() else {
        return Err("unusable_setting");
    };
    let reserved = settings.reserved_db_paths.clone();
    tokio::task::spawn_blocking(move || {
        let mut conn = storage::open(&path, &reserved).map_err(|e| e.code())?;
        if init_jobs {
            queue::init(&mut conn).map_err(|e| e.code())?;
        }
        Ok(conn)
    })
    .await
    .unwrap_or(Err("open_task_failed"))
}

/// Builds the shared job registry from the features that need the database.
/// A feature whose registration fails is dropped (named, with a code) and the
/// registry is rebuilt without it, so no half-registered kind survives.
fn build_registry<X, D>(
    active: &mut Vec<Box<dyn Feature<X, D>>>,
    lines: &mut Vec<String>,
) -> Registry {
    loop {
        let mut registry = Registry::new();
        let mut failed = None;
        for (index, feature) in active.iter().enumerate() {
            if !feature.needs_core_db() {
                continue;
            }
            if let Err(error) = feature.register_jobs(&mut registry) {
                failed = Some((index, error));
                break;
            }
        }
        match failed {
            None => return registry,
            Some((index, error)) => {
                let feature = active.remove(index);
                lines.push(format!(
                    "Feature {} stays off: job registration failed ({}).",
                    feature.name(),
                    error.code()
                ));
            }
        }
    }
}

fn drop_database_features<X, D>(active: &mut Vec<Box<dyn Feature<X, D>>>) {
    active.retain(|feature| !feature.needs_core_db());
}

/// Hands the opened core database to each feature that needs it (`Feature::core_db_ready`), in
/// order and once. A feature that refuses is dropped with a line that names the feature and the
/// stable code. True when any feature was dropped.
async fn prepare_database_features<X, D>(
    active: &mut Vec<Box<dyn Feature<X, D>>>,
    db: &tokio_rusqlite::Connection,
    lines: &mut Vec<String>,
) -> bool {
    let mut dropped = false;
    let mut index = 0;
    while index < active.len() {
        if !active[index].needs_core_db() {
            index += 1;
            continue;
        }
        let outcome = active[index].core_db_ready(db).await;
        match outcome {
            Ok(()) => index += 1,
            Err(code) => {
                let feature = active.remove(index);
                lines.push(format!(
                    "Feature {} stays off: database setup failed ({code}).",
                    feature.name()
                ));
                dropped = true;
            }
        }
    }
    dropped
}

impl<X: Sync + 'static, D: Sync + 'static> Features<X, D> {
    /// Builds the registry: keeps the enabled features, opens the core
    /// database only when one of them needs it, and starts the job runner only
    /// when one of them registered a job kind. Any failure turns the features
    /// that need the database off and is reported as a stable code.
    pub async fn start<S: JobStarter>(req: StartRequest<'_, X, D>, starter: &S) -> Self {
        let StartRequest { features, settings } = req;
        let infos: Vec<FeatureInfo> = features
            .iter()
            .map(|f| FeatureInfo {
                enabled: f.enabled(),
                needs_core_db: f.needs_core_db(),
            })
            .collect();
        let plan = plan(&infos);
        let mut active: Vec<Box<dyn Feature<X, D>>> = features
            .into_iter()
            .zip(plan.keep)
            .filter_map(|(feature, keep)| keep.then_some(feature))
            .collect();
        let mut lines = Vec::new();
        let mut core_db = None;
        let mut jobs = None;

        if plan.open_core_db {
            let registry = build_registry(&mut active, &mut lines);
            if active.iter().any(|f| f.needs_core_db()) {
                match open_core_db(settings, !registry.is_empty()).await {
                    Err(code) => {
                        lines.push(format!(
                            "Core database unavailable ({code}); {CORE_DB_PATH_KEY} is unusable or refused, so features that need it stay off."
                        ));
                        drop_database_features(&mut active);
                    }
                    Ok(conn) => {
                        let conn: tokio_rusqlite::Connection = conn.into();
                        // A feature that cannot prepare its tables is dropped; its job kinds go
                        // with it, so the registry is built again.
                        let registry =
                            if prepare_database_features(&mut active, &conn, &mut lines).await {
                                build_registry(&mut active, &mut lines)
                            } else {
                                registry
                            };
                        if registry.is_empty() {
                            core_db = Some(conn);
                        } else {
                            let started = starter
                                .start_with_hook(
                                    conn.clone(),
                                    registry,
                                    Box::pin(async {
                                        for feature in &active {
                                            feature.before_claims().await;
                                        }
                                    }),
                                )
                                .await;
                            match started {
                                Ok(started) => {
                                    lines.push(started.counts.line());
                                    for feature in active.iter().filter(|f| f.needs_core_db()) {
                                        feature.jobs_started(started.wake.clone());
                                    }
                                    jobs = Some(JobControl {
                                        shutdown: started.shutdown,
                                        finished: started.finished,
                                    });
                                    core_db = Some(conn);
                                }
                                Err(error) => {
                                    lines.push(format!(
                                        "Job runner could not start ({}); features that need the core database stay off.",
                                        error.code()
                                    ));
                                    drop_database_features(&mut active);
                                }
                            }
                        }
                    }
                }
            }
        }

        Features {
            active,
            guild: settings.guild,
            core_db,
            jobs: Mutex::new(jobs),
            lines,
        }
    }

    /// Start-up lines for the caller to print (states and counts, no ids).
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// True when the named feature survived start-up (enabled, and its database and job
    /// registration worked).
    pub fn is_active(&self, name: &str) -> bool {
        self.active.iter().any(|feature| feature.name() == name)
    }

    /// Hands the event to every active feature, in registration order, when
    /// the guild filter lets it through. Returns how many features saw it.
    ///
    /// Features are awaited one after the other, so a slow feature delays the
    /// logger; a feature must not block. Dispatch itself never touches the message
    /// cache (a feature receives `data` and must not use it for that). With no
    /// active feature this returns before looking at the event.
    pub async fn dispatch(&self, ctx: &X, event: &serenity::FullEvent, data: &D) -> usize {
        if self.active.is_empty() {
            return 0;
        }
        let guild = event_guild(event);
        if !guild_allows(self.guild, guild) {
            return 0;
        }
        let guild_id = match guild {
            EventGuild::Guild(id) => Some(id),
            _ => None,
        };
        for feature in &self.active {
            let core_db = if feature.needs_core_db() {
                self.core_db.as_ref()
            } else {
                None
            };
            feature.handle(ctx, event, data, guild_id, core_db).await;
        }
        self.active.len()
    }

    /// Stops the job runner, if one was started, and waits for it (at most
    /// the runner's shutdown grace plus a small margin). Safe to call twice.
    pub async fn stop(&self) {
        let control = self
            .jobs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        let Some(JobControl { shutdown, finished }) = control else {
            return;
        };
        for feature in &self.active {
            feature.jobs_stopping();
        }
        shutdown();
        if tokio::time::timeout(RunnerConfig::DEFAULT.shutdown_grace + STOP_MARGIN, finished)
            .await
            .is_err()
        {
            eprintln!("Job runner did not stop in time.");
        }
    }
}

// ---------------------------------------------------------------------------
// The real job starter
// ---------------------------------------------------------------------------

/// Starts the real runner: reconcile once, then run on a tokio task.
pub struct TokioJobStarter;

impl JobStarter for TokioJobStarter {
    fn start(
        &self,
        db: tokio_rusqlite::Connection,
        registry: Registry,
    ) -> BoxFuture<'_, Result<StartedJobs, RunnerError>> {
        self.start_with_hook(db, registry, Box::pin(async {}))
    }

    fn start_with_hook<'a>(
        &'a self,
        db: tokio_rusqlite::Connection,
        registry: Registry,
        before_claims: BoxFuture<'a, ()>,
    ) -> BoxFuture<'a, Result<StartedJobs, RunnerError>> {
        Box::pin(async move {
            let runner = Runner::new(db, Arc::new(SystemClock), registry, RunnerConfig::DEFAULT)?;
            let wake = runner.wake_handle();
            let shutdown = runner.shutdown_handle();
            let started = runner.start().await?;
            let counts = report_counts(started.report());
            before_claims.await;
            let task = tokio::spawn(async move {
                match started.run().await {
                    Ok(summary) => println!(
                        "Job runner stopped: claimed={} completed={} retried={} failed={} left_running={}",
                        summary.claimed,
                        summary.completed,
                        summary.retried,
                        summary.failed,
                        summary.left_running.len()
                    ),
                    Err(error) => println!("Job runner stopped with an error ({}).", error.code()),
                }
            });
            Ok(StartedJobs {
                counts,
                wake: Arc::new(move || wake.wake()),
                shutdown: Arc::new(move || shutdown.trigger()),
                finished: Box::pin(async move {
                    let _ = task.await;
                }),
            })
        })
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod al2_tests;

#[cfg(test)]
mod wiring_tests;

#[cfg(test)]
mod welcome_wiring_tests;

// ---------------------------------------------------------------------------
// W3b: the managed embed posts (`docs/verification/WIRING-C2.md`)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod w3b_tests;

// ---------------------------------------------------------------------------
// W8-SD-B: the statdocks shadow scheduler, composed from the gated plan.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod w8_statdocks_tests;

// ---------------------------------------------------------------------------
// W8-LG-B: the logger routing shadow observer, composed from the gated plan.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod w8_log_routing_tests;

// ---------------------------------------------------------------------------
// W8-VR-B: the voice-room shadow runtime, composed from the gated plan.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod w8_voice_rooms_tests;

// ---------------------------------------------------------------------------
// W8-MIG-C: migration settings carried into startup, inert and redacted.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod w8_migration_tests;

#[cfg(test)]
mod w3c_tests {
    use super::*;

    // Synthetic IDs, intentionally distinct from the confirmation message ID.
    const GUILD: u64 = 910_001;
    const CHANNEL: u64 = 910_002;
    const ROLE: u64 = 910_003;
    const BOT: u64 = 910_004;

    fn config() -> Config {
        Config {
            discord_token: "synthetic-token".into(),
            log_channel_id: 910_007,
            age_role_1: 1,
            age_role_2: 2,
            reaction_role_db_path: "reaction-test.sqlite".into(),
            staff_role_id: Some(910_005),
            tickets: None,
            ticket_archive_retention: crate::tickets::retention::RetentionPolicy::Disabled,
            ticket_privacy_lockdown: false,
            core_db_path: Some("core.sqlite".into()),
            guild_id: Some(GUILD),
            staff_alert_channel_id: Some(910_006),
            log_excluded_channel_ids: vec![],
            log_excluded_category_ids: vec![],
            protected_role_ids: vec![],
            invalid_core_keys: vec![],
        }
    }

    fn plan(config: &Config, overrides: &[(&str, &str)]) -> FeaturePlan {
        plan_features(
            &|key| {
                overrides
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| v.to_string())
                    .or_else(|| match key {
                        "BUMP_MODE" => Some("live".into()),
                        "BUMP_CHANNEL_ID" => Some(CHANNEL.to_string()),
                        "BUMP_ROLE_ID" => Some(ROLE.to_string()),
                        "BUMP_BOT_ID" => Some(BOT.to_string()),
                        _ => None,
                    })
            },
            config,
        )
    }

    #[test]
    fn bump_requests_only_its_channel_and_role() {
        for mode in ["live", "shadow"] {
            let p = plan(&config(), &[("BUMP_MODE", mode)]);
            let requests = preflight_requests(&p);
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0].feature, preflight::Feature::Bump);
            assert_eq!(requests[0].channels, [CHANNEL]);
            assert_eq!(requests[0].roles, [ROLE]);
        }
    }

    #[test]
    fn bump_needs_a_nonzero_home_guild() {
        for home in [None, Some(0)] {
            let mut cfg = config();
            cfg.guild_id = home;
            let p = plan(&cfg, &[]);
            assert!(preflight_requests(&p).is_empty());
            assert!(p.lines.join("\n").contains("home_guild_missing"));
        }
    }

    #[test]
    fn bump_refusals_name_the_key_and_code_without_the_value() {
        for key in [
            "BUMP_MODE",
            "BUMP_CHANNEL_ID",
            "BUMP_ROLE_ID",
            "BUMP_BOT_ID",
            "BUMP_INTERVAL_SECS",
            "BUMP_SUCCESS_MARKER",
        ] {
            let sentinel = "HOSTILE-SETTING\n".repeat(100);
            let p = plan(&config(), &[(key, &sentinel)]);
            let lines = p.lines.join("\n");
            assert!(preflight_requests(&p).is_empty());
            assert!(lines.contains(&format!("{key}: invalid_setting")), "{key}");
            assert!(!lines.contains("HOSTILE-SETTING"));
            for id in [GUILD, CHANNEL, ROLE, BOT] {
                assert!(!lines.contains(&id.to_string()));
            }
        }
    }

    #[test]
    fn off_bump_is_silent_even_with_invalid_unused_settings() {
        let p = plan(&config(), &[("BUMP_MODE", "off"), ("BUMP_ROLE_ID", "!")]);
        assert!(p.lines.is_empty());
        assert!(preflight_requests(&p).is_empty());
    }

    #[test]
    fn duplicate_id_spellings_are_not_single_ids() {
        for key in ["BUMP_CHANNEL_ID", "BUMP_ROLE_ID", "BUMP_BOT_ID"] {
            let p = plan(&config(), &[(key, "910002,910002")]);
            assert!(p.bump.is_none());
            assert!(p
                .lines
                .join("\n")
                .contains(&format!("{key}: invalid_setting")));
        }
    }

    struct Facts(Option<serenity::Permissions>, Option<bool>);

    #[::serenity::async_trait]
    impl FactSource for Facts {
        async fn guild_permissions(&self, _: u64, _: u64) -> Option<u64> {
            Some(0)
        }

        async fn channel_permissions(&self, guild: u64, _: u64, channel: u64) -> Option<u64> {
            assert_eq!((guild, channel), (GUILD, CHANNEL));
            self.0.map(|bits| bits.bits())
        }

        async fn role_mentionable(&self, guild: u64, role: u64) -> Option<bool> {
            assert_eq!((guild, role), (GUILD, ROLE));
            self.1
        }
    }

    #[tokio::test]
    async fn bump_preflight_checks_effective_permissions_position_and_mentionability() {
        use crate::preflight_wiring::fakes::FakeRoles;
        use crate::roles::runtime::RoleEntry;
        use poise::serenity_prelude::Permissions as P;
        let cfg = config();
        let ready = P::VIEW_CHANNEL | P::SEND_MESSAGES | P::READ_MESSAGE_HISTORY;
        let plan = plan(&cfg, &[]);
        let role = |id, position| RoleEntry {
            id,
            position,
            managed: false,
            permissions: 0,
        };
        let bot_role = 910_008;
        for (facts, position, expected) in [
            (Facts(Some(ready), Some(true)), 2, "ready"),
            (Facts(Some(ready | P::MENTION_EVERYONE), None), 2, "ready"),
            (Facts(None, Some(true)), 2, "permissions_unknown"),
            (Facts(Some(ready), None), 2, "permissions_unknown"),
            (Facts(Some(ready), Some(true)), 3, "bump_role_position"),
            (
                Facts(Some(ready), Some(false)),
                2,
                "bump_role_not_mentionable",
            ),
            (
                Facts(Some(ready - P::VIEW_CHANNEL), Some(true)),
                2,
                "missing_view_channel",
            ),
            (
                Facts(Some(ready - P::SEND_MESSAGES), Some(true)),
                2,
                "missing_send_messages",
            ),
            (
                Facts(Some(ready - P::READ_MESSAGE_HISTORY), Some(true)),
                2,
                "missing_read_message_history",
            ),
        ] {
            let roles = FakeRoles::new(
                vec![role(ROLE, position), role(bot_role, 3)],
                vec![bot_role],
            );
            let gated = startup_preflight(&plan, BOT, &facts, &roles).await;
            assert_eq!(gated.plan.bump.is_some(), expected == "ready");
            let text = gated.lines.join("\n");
            assert!(text.contains(expected), "{text} should contain {expected}");
            for id in [GUILD, CHANNEL, ROLE, BOT] {
                assert!(!text.contains(&id.to_string()));
            }
        }
    }
}
