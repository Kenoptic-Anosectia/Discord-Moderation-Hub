//! Cache-only facts adapter and one pure shadow tick for statdocks
//! (`docs/verification/STATDOCKS-RUNTIME.md`).
//!
//! The adapter turns a plain snapshot of what a cache holds about its guilds into the
//! [`policy::Facts`] of ONE home guild, and one pure tick threads the shadow memory
//! through [`shadow::simulate`] with those facts. [`SerenitySnapshotSource`] builds
//! that snapshot from the gateway cache; the fact and tick functions stay pure.
//!
//! The rules:
//! * Cache only. The source holds only the cache and the home id, not a Serenity
//!   context or HTTP client. No clock, file or environment read is needed to make a
//!   snapshot; `now` comes in with the tick.
//! * A count that is unknown or incomplete is `None`, never zero. A known zero stays
//!   `Some(0)`.
//! * Only the home guild is read. Another guild in the snapshot never reaches the facts.
//!   A missing, zero, unavailable or doubly listed home guild yields no count at all.
//! * The member split needs a complete member cache: the humans, the bots and the role
//!   counts are known only when the cache holds exactly as many members as the guild
//!   reports. A partial cache keeps the reported total and drops the rest.
//! * The tick leaves the cache alone unless the mode is `shadow`; in `off` and `live` the
//!   memory is handed back unchanged and the cache is not read.
//! * `Debug` and `Display` print stable codes, flags and item counts only: never an id, a
//!   count value, a name or a template.
//!
//! The module-level `allow(dead_code)` in `super::mod` is removed by the wiring card.

use std::collections::btree_map::Entry;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use serenity::all::{Cache, GuildId};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::jobs::runner::Clock;
use crate::settings::Mode;
use crate::statdocks::policy::{Facts, RoleCounts, StatdockSettings, MIN_INTERVAL_SECS};
use crate::statdocks::shadow::{
    simulate, ShadowDisposition, ShadowOutcome, ShadowReport, ShadowState,
};

/// One role of a cached guild.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct CachedRole {
    /// The role id.
    pub id: u64,
    /// How many cached members hold the role, if the cache can say.
    pub holders: Option<u64>,
}

impl fmt::Debug for CachedRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CachedRole")
            .field("id", &"<redacted>")
            .field("has_holders", &self.holders.is_some())
            .finish()
    }
}

/// What the cache holds about one guild.
///
/// Every count is optional: a value the cache does not hold is `None`. The default is
/// an unavailable guild without any count, so a half-built entry never claims a fact.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct CachedGuild {
    /// The guild id.
    pub id: u64,
    /// False while the guild is unavailable (an outage or not yet received): no count
    /// of it is trusted.
    pub available: bool,
    /// The number of members the guild reports, bots included.
    pub member_count: Option<u64>,
    /// How many member objects the cache holds.
    pub cached_members: Option<u64>,
    /// How many of the cached members are bots.
    pub cached_bots: Option<u64>,
    /// The roles the cache holds a holder count for.
    pub roles: Vec<CachedRole>,
    /// The boost count of the guild.
    pub boost_count: Option<u64>,
    /// The channel count of the guild.
    pub channel_count: Option<u64>,
}

impl fmt::Debug for CachedGuild {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CachedGuild")
            .field("id", &"<redacted>")
            .field("available", &self.available)
            .field("has_member_count", &self.member_count.is_some())
            .field("has_cached_members", &self.cached_members.is_some())
            .field("has_cached_bots", &self.cached_bots.is_some())
            .field("roles", &self.roles.len())
            .field("has_boost_count", &self.boost_count.is_some())
            .field("has_channel_count", &self.channel_count.is_some())
            .finish()
    }
}

/// A plain snapshot of the cache: the guilds it holds.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct CacheSnapshot {
    guilds: Vec<CachedGuild>,
}

impl CacheSnapshot {
    /// A snapshot of the given guilds.
    pub fn from_guilds(guilds: Vec<CachedGuild>) -> Self {
        Self { guilds }
    }

    /// How many guilds the snapshot holds.
    pub fn guild_count(&self) -> usize {
        self.guilds.len()
    }
}

impl fmt::Debug for CacheSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CacheSnapshot")
            .field("guilds", &self.guilds.len())
            .finish()
    }
}

/// How far the home guild could be read from the cache.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HomeStatus {
    /// The home guild is available and every guild-wide count is known.
    Complete,
    /// The home guild is available and at least one guild-wide count is unknown.
    Partial,
    /// The home guild is in the cache but marked unavailable: no count is trusted.
    Unavailable,
    /// The cache holds no entry for the home guild, or no home guild is named.
    Missing,
    /// The cache holds more than one entry for the home guild: none is trusted.
    Ambiguous,
    /// The cache was not read, because the mode is not `shadow`.
    NotRead,
}

impl HomeStatus {
    /// A stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Partial => "partial",
            Self::Unavailable => "unavailable",
            Self::Missing => "missing",
            Self::Ambiguous => "ambiguous",
            Self::NotRead => "not_read",
        }
    }
}

impl fmt::Debug for HomeStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl fmt::Display for HomeStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// The facts of the home guild and how far they could be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeFacts {
    /// The facts for the policy. Every count the cache cannot vouch for is `None`.
    pub facts: Facts,
    /// How far the home guild could be read.
    pub status: HomeStatus,
}

/// Turns the cache into the policy facts of the home guild.
///
/// Pure: the snapshot is not changed and `now` is carried into the facts as it is.
pub fn home_facts(snapshot: &CacheSnapshot, home: u64, now: i64) -> HomeFacts {
    let none = |status| HomeFacts {
        facts: Facts {
            now,
            ..Facts::default()
        },
        status,
    };
    if home == 0 {
        return none(HomeStatus::Missing);
    }
    let mut matches = snapshot.guilds.iter().filter(|guild| guild.id == home);
    let Some(guild) = matches.next() else {
        return none(HomeStatus::Missing);
    };
    if matches.next().is_some() {
        return none(HomeStatus::Ambiguous);
    }
    if !guild.available {
        return none(HomeStatus::Unavailable);
    }
    let facts = guild_facts(guild, now);
    let known = [
        facts.member_total,
        facts.human_total,
        facts.bot_total,
        facts.boost_count,
        facts.channel_count,
    ]
    .iter()
    .all(Option::is_some);
    let status = if known {
        HomeStatus::Complete
    } else {
        HomeStatus::Partial
    };
    HomeFacts { facts, status }
}

/// The facts of one available guild.
fn guild_facts(guild: &CachedGuild, now: i64) -> Facts {
    // The cache vouches for the split and the roles only when it holds exactly as many
    // members as the guild reports.
    let complete = matches!(
        (guild.member_count, guild.cached_members),
        (Some(total), Some(cached)) if total == cached
    );
    // `checked_sub` is the guard: more bots than members is a stale cache, not a number.
    let split = if complete {
        guild
            .member_count
            .zip(guild.cached_bots)
            .and_then(|(total, bots)| total.checked_sub(bots).map(|humans| (humans, bots)))
    } else {
        None
    };
    let mut roles: BTreeMap<u64, Option<u64>> = BTreeMap::new();
    for role in &guild.roles {
        let holders = if complete { role.holders } else { None };
        match roles.entry(role.id) {
            Entry::Vacant(slot) => {
                slot.insert(holders);
            }
            // A role listed twice cannot be trusted, even when both entries agree.
            Entry::Occupied(mut slot) => {
                slot.insert(None);
            }
        }
    }
    Facts {
        member_total: guild.member_count,
        human_total: split.map(|(humans, _)| humans),
        bot_total: split.map(|(_, bots)| bots),
        // The map is iterated in id order and `RoleCounts` caps it, so the roles that
        // survive the cap do not depend on the order of the input.
        role_counts: RoleCounts::from_pairs(roles),
        boost_count: guild.boost_count,
        channel_count: guild.channel_count,
        now,
    }
}

/// The result of one tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TickOutcome {
    /// The next shadow state and the redacted counts of the tick.
    pub shadow: ShadowOutcome,
    /// How far the home guild could be read.
    pub home: HomeStatus,
}

/// One pure shadow tick over the cache.
///
/// In `shadow` mode the cache is read for the home guild and the facts go through
/// [`simulate`]. In `off` and `live` the cache is not read, the shadow memory is handed
/// back unchanged and the home status is [`HomeStatus::NotRead`]. The memory that was
/// passed in is never changed.
pub fn tick(
    state: &ShadowState,
    snapshot: &CacheSnapshot,
    home: u64,
    now: i64,
    settings: &StatdockSettings,
) -> TickOutcome {
    if settings.mode != Mode::Shadow {
        let facts = Facts {
            now,
            ..Facts::default()
        };
        return TickOutcome {
            shadow: simulate(state, &facts, settings),
            home: HomeStatus::NotRead,
        };
    }
    let read = home_facts(snapshot, home, now);
    TickOutcome {
        shadow: simulate(state, &read.facts, settings),
        home: read.status,
    }
}

/// Read-only source of cache snapshots for the shadow scheduler.
pub trait SnapshotSource: Send + Sync + 'static {
    /// Returns the current cache snapshot.
    fn snapshot(&self) -> CacheSnapshot;
}

/// Snapshot source scoped to the configured home guild in the gateway cache.
pub struct SerenitySnapshotSource {
    cache: Arc<Cache>,
    home: u64,
}

impl SerenitySnapshotSource {
    /// Uses the existing gateway cache. A zero home id always yields a cache miss.
    pub fn new(cache: Arc<Cache>, home: u64) -> Self {
        Self { cache, home }
    }
}

impl SnapshotSource for SerenitySnapshotSource {
    fn snapshot(&self) -> CacheSnapshot {
        if self.home == 0 {
            return CacheSnapshot::default();
        }

        let id = GuildId::new(self.home);
        let unavailable = || {
            CacheSnapshot::from_guilds(vec![CachedGuild {
                id: self.home,
                ..CachedGuild::default()
            }])
        };
        if self.cache.unavailable_guilds().get(&id).is_some() {
            return unavailable();
        }
        let Some(guild) = self.cache.guild(id) else {
            return CacheSnapshot::default();
        };
        if guild.unavailable {
            return unavailable();
        }

        // Read the totals and member map from the same cache view. On a mismatch,
        // do not scan members or publish counts from the subset we have.
        let cached_members = u64::try_from(guild.members.len()).ok();
        let complete = cached_members == Some(guild.member_count);
        let mut holders: BTreeMap<_, _> = guild
            .roles
            .keys()
            .map(|role| (role.get(), complete.then_some(0)))
            .collect();
        let cached_bots = complete.then(|| {
            let mut bots = 0;
            for member in guild.members.values() {
                bots += u64::from(member.user.bot);
                for role in &member.roles {
                    if let Some(Some(count)) = holders.get_mut(&role.get()) {
                        *count += 1;
                    }
                }
            }
            // The guild-wide role is implicit in Discord member role lists.
            if let Some(count) = holders.get_mut(&self.home) {
                *count = Some(guild.member_count);
            }
            bots
        });
        let roles = holders
            .into_iter()
            .map(|(id, holders)| CachedRole { id, holders })
            .collect();
        CacheSnapshot::from_guilds(vec![CachedGuild {
            id: self.home,
            available: true,
            member_count: Some(guild.member_count),
            cached_members,
            cached_bots,
            roles,
            boost_count: guild.premium_subscription_count,
            // The guild channel map excludes threads, which are cached separately.
            channel_count: u64::try_from(guild.channels.len()).ok(),
        }])
    }
}

/// Redacted summary emitted by one scheduled shadow tick.
///
/// Allowlist only: disposition, configured and skipped docks, simulated renames,
/// and remaining budget.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct ShadowTickSummary {
    /// What the adapter did with the tick.
    pub disposition: ShadowDisposition,
    /// Number of configured docks.
    pub configured_docks: usize,
    /// Number of configured docks skipped in this tick.
    pub skipped_docks: usize,
    /// Number of renames simulated in this tick.
    pub simulated_renames: usize,
    /// Remaining hourly rename budget.
    pub remaining_budget: usize,
}

impl From<&ShadowReport> for ShadowTickSummary {
    fn from(report: &ShadowReport) -> Self {
        Self {
            disposition: report.disposition,
            configured_docks: report.docks_configured,
            skipped_docks: report.docks_not_simulated,
            simulated_renames: report.renames_simulated,
            remaining_budget: report.budget_remaining,
        }
    }
}

impl fmt::Debug for ShadowTickSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShadowTickSummary")
            .field("disposition", &self.disposition)
            .field("configured_docks", &self.configured_docks)
            .field("skipped_docks", &self.skipped_docks)
            .field("simulated_renames", &self.simulated_renames)
            .field("remaining_budget", &self.remaining_budget)
            .finish()
    }
}

impl fmt::Display for ShadowTickSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "disposition={} configured_docks={} skipped_docks={} simulated_renames={} remaining_budget={}",
            self.disposition,
            self.configured_docks,
            self.skipped_docks,
            self.simulated_renames,
            self.remaining_budget
        )
    }
}

/// Read-only observer of redacted shadow tick summaries.
pub trait ShadowSink: Send + Sync + 'static {
    /// Records one redacted shadow tick summary.
    fn emit(&self, summary: ShadowTickSummary);
}

/// Handle to a held, cancellable shadow scheduler task.
pub struct ShadowSchedulerHandle {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl ShadowSchedulerHandle {
    /// Requests the scheduler task to stop.
    pub fn shutdown(&self) {
        self.stop.send_replace(true);
    }

    /// True once the scheduler task has exited.
    pub fn is_finished(&self) -> bool {
        self.task.is_finished()
    }

    /// Waits for the scheduler task to exit.
    pub async fn join(self) {
        let _ = self.task.await;
    }
}

impl fmt::Debug for ShadowSchedulerHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShadowSchedulerHandle")
            .field("finished", &self.task.is_finished())
            .finish()
    }
}

/// Held, cancellable shadow scheduler driven by an injected clock.
pub struct ShadowScheduler<C, S, K> {
    clock: Arc<C>,
    source: Arc<S>,
    sink: Arc<K>,
    home: u64,
    settings: StatdockSettings,
    state: ShadowState,
}

impl<C, S, K> ShadowScheduler<C, S, K> {
    /// Creates a new unspawned scheduler.
    pub fn new(
        clock: Arc<C>,
        source: Arc<S>,
        sink: Arc<K>,
        home: u64,
        settings: StatdockSettings,
    ) -> Self {
        Self {
            clock,
            source,
            sink,
            home,
            settings,
            state: ShadowState::new(),
        }
    }
}

impl<C, S, K> ShadowScheduler<C, S, K>
where
    C: Clock,
    S: SnapshotSource,
    K: ShadowSink,
{
    /// Spawns the held, cancellable scheduler task.
    pub fn spawn(self) -> ShadowSchedulerHandle {
        let (stop, rx) = watch::channel(false);
        let task = tokio::spawn(self.run(rx));
        ShadowSchedulerHandle { stop, task }
    }

    /// Runs the scheduler loop until shutdown or non-shadow mode.
    pub async fn run(mut self, mut stop: watch::Receiver<bool>) {
        if self.settings.mode != Mode::Shadow || *stop.borrow_and_update() {
            return;
        }
        let min_interval = i64::try_from(MIN_INTERVAL_SECS).unwrap_or(600);
        let interval_secs = i64::try_from(self.settings.effective_interval_secs())
            .unwrap_or(i64::MAX)
            .max(min_interval);
        let mut last_tick_at: Option<i64> = None;

        loop {
            if *stop.borrow_and_update() {
                break;
            }
            let now = self.clock.now();
            if let Some(last) = last_tick_at {
                if now.saturating_sub(last) < interval_secs {
                    let deadline = last.saturating_add(interval_secs);
                    if !wait_or_stop(&*self.clock, &mut stop, deadline).await {
                        break;
                    }
                    continue;
                }
            }

            let snapshot = self.source.snapshot();
            let outcome = tick(&self.state, &snapshot, self.home, now, &self.settings);
            self.state = outcome.shadow.state;
            self.sink
                .emit(ShadowTickSummary::from(&outcome.shadow.report));
            last_tick_at = Some(now);

            let deadline = now.saturating_add(interval_secs);
            if !wait_or_stop(&*self.clock, &mut stop, deadline).await {
                break;
            }
        }
    }
}

async fn wait_or_stop<C: Clock>(
    clock: &C,
    stop: &mut watch::Receiver<bool>,
    deadline: i64,
) -> bool {
    tokio::select! {
        biased;
        changed = stop.changed() => matches!(changed, Ok(()) if !*stop.borrow_and_update()),
        () = clock.sleep_until(deadline) => true,
    }
}

impl<C, S, K> fmt::Debug for ShadowScheduler<C, S, K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShadowScheduler")
            .field("home_set", &(self.home != 0))
            .field("docks_configured", &self.settings.docks.len())
            .field("tracked_docks", &self.state.tracked_docks())
            .field("simulated_renames", &self.state.simulated_renames())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::statdocks::policy::{RoleCounts, KEY_DOCKS, KEY_MAX_RENAMES_PER_HOUR, KEY_MODE};
    use crate::statdocks::shadow::{simulate, ShadowDisposition};

    const NOW: i64 = 1_800_000_000;
    const HOME: u64 = 7_700_000_000_000_001;
    const OTHER: u64 = 8_800_000_000_000_002;
    const DOCKS: &str = "111=members:M {n}|222=humans:H {n}|333=bots:B {n}|444=role:444:R {n}\
                         |666=boosts:Bo {n}|777=channels:C {n}";

    fn lookup<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        }
    }

    fn settings(mode: &str, pairs: &[(&str, &str)]) -> StatdockSettings {
        let mut all = vec![(KEY_MODE, mode)];
        all.extend_from_slice(pairs);
        StatdockSettings::from_lookup(lookup(&all)).expect("settings must parse")
    }

    fn role(id: u64, holders: Option<u64>) -> CachedRole {
        CachedRole { id, holders }
    }

    fn home_guild() -> CachedGuild {
        CachedGuild {
            id: HOME,
            available: true,
            member_count: Some(1000),
            cached_members: Some(1000),
            cached_bots: Some(100),
            roles: vec![role(444, Some(40))],
            boost_count: Some(7),
            channel_count: Some(50),
        }
    }

    fn other_guild() -> CachedGuild {
        CachedGuild {
            id: OTHER,
            available: true,
            member_count: Some(5000),
            cached_members: Some(5000),
            cached_bots: Some(5),
            roles: vec![role(444, Some(99))],
            boost_count: Some(30),
            channel_count: Some(80),
        }
    }

    fn two_guilds() -> CacheSnapshot {
        CacheSnapshot::from_guilds(vec![other_guild(), home_guild()])
    }

    fn only(guild: CachedGuild) -> CacheSnapshot {
        CacheSnapshot::from_guilds(vec![guild])
    }

    fn empty_facts(now: i64) -> Facts {
        Facts {
            now,
            ..Facts::default()
        }
    }

    fn facts_of(guild: CachedGuild) -> Facts {
        home_facts(&only(guild), HOME, NOW).facts
    }

    // ------------------------------------------------------------------
    // The facts adapter.
    // ------------------------------------------------------------------

    #[test]
    fn a_complete_home_guild_becomes_complete_facts() {
        let got = home_facts(&two_guilds(), HOME, NOW);
        let want = Facts {
            member_total: Some(1000),
            human_total: Some(900),
            bot_total: Some(100),
            role_counts: RoleCounts::from_pairs([(444, Some(40))]),
            boost_count: Some(7),
            channel_count: Some(50),
            now: NOW,
        };
        assert_eq!(got.facts, want);
        assert_eq!(got.status, HomeStatus::Complete);
    }

    #[test]
    fn the_other_guild_never_leaks_into_the_home_facts() {
        let snapshot = two_guilds();
        let home = home_facts(&snapshot, HOME, NOW);
        let other = home_facts(&snapshot, OTHER, NOW);
        assert_eq!(home.facts.member_total, Some(1000));
        assert_eq!(other.facts.member_total, Some(5000));
        assert_eq!(other.facts.human_total, Some(4995));
        assert_eq!(other.facts.bot_total, Some(5));
        assert_eq!(other.facts.role_count(444), Some(99));
        assert_eq!(home.facts.role_count(444), Some(40));
        assert_eq!(other.facts.boost_count, Some(30));
        assert_eq!(other.facts.channel_count, Some(80));
        // The order of the guilds in the cache does not matter.
        let reversed = CacheSnapshot::from_guilds(vec![home_guild(), other_guild()]);
        assert_eq!(home_facts(&reversed, HOME, NOW), home);
    }

    #[test]
    fn the_injected_time_is_carried_and_never_read_from_a_clock() {
        for now in [i64::MIN, -1, 0, NOW, i64::MAX] {
            assert_eq!(home_facts(&two_guilds(), HOME, now).facts.now, now);
            assert_eq!(
                home_facts(&CacheSnapshot::default(), HOME, now).facts.now,
                now
            );
        }
    }

    #[test]
    fn unknown_counts_stay_none_and_are_never_zero() {
        let guild = CachedGuild {
            id: HOME,
            available: true,
            ..CachedGuild::default()
        };
        let got = home_facts(&only(guild), HOME, NOW);
        assert_eq!(got.facts, empty_facts(NOW));
        assert_eq!(got.facts.member_total, None);
        assert_eq!(got.facts.human_total, None);
        assert_eq!(got.facts.bot_total, None);
        assert_eq!(got.facts.boost_count, None);
        assert_eq!(got.facts.channel_count, None);
        assert!(got.facts.role_counts.is_empty());
        assert_eq!(got.status, HomeStatus::Partial);
    }

    #[test]
    fn a_known_zero_stays_zero() {
        let guild = CachedGuild {
            id: HOME,
            available: true,
            member_count: Some(0),
            cached_members: Some(0),
            cached_bots: Some(0),
            roles: vec![role(444, Some(0))],
            boost_count: Some(0),
            channel_count: Some(0),
        };
        let got = home_facts(&only(guild), HOME, NOW);
        assert_eq!(got.facts.member_total, Some(0));
        assert_eq!(got.facts.human_total, Some(0));
        assert_eq!(got.facts.bot_total, Some(0));
        assert_eq!(got.facts.role_count(444), Some(0));
        assert_eq!(got.facts.boost_count, Some(0));
        assert_eq!(got.facts.channel_count, Some(0));
        assert_eq!(got.status, HomeStatus::Complete);
    }

    #[test]
    fn a_partial_member_cache_keeps_the_total_and_drops_the_split() {
        // Boundary: one member short of the total and one member over it.
        for cached in [999u64, 1001] {
            let mut g = home_guild();
            g.cached_members = Some(cached);
            let got = home_facts(&only(g), HOME, NOW);
            assert_eq!(got.facts.member_total, Some(1000), "cached {cached}");
            assert_eq!(got.facts.human_total, None, "cached {cached}");
            assert_eq!(got.facts.bot_total, None, "cached {cached}");
            assert_eq!(got.facts.role_count(444), None, "cached {cached}");
            assert_eq!(got.facts.boost_count, Some(7), "cached {cached}");
            assert_eq!(got.facts.channel_count, Some(50), "cached {cached}");
            assert_eq!(got.status, HomeStatus::Partial, "cached {cached}");
        }
        let mut g = home_guild();
        g.cached_members = None;
        let got = home_facts(&only(g), HOME, NOW);
        assert_eq!(got.facts.human_total, None);
        assert_eq!(got.facts.bot_total, None);
        assert_eq!(got.facts.role_count(444), None);
    }

    #[test]
    fn an_unknown_member_total_drops_the_split_and_the_roles() {
        let mut g = home_guild();
        g.member_count = None;
        let got = home_facts(&only(g), HOME, NOW);
        assert_eq!(got.facts.member_total, None);
        assert_eq!(got.facts.human_total, None);
        assert_eq!(got.facts.bot_total, None);
        assert_eq!(got.facts.role_count(444), None);
        assert_eq!(got.facts.boost_count, Some(7));
    }

    #[test]
    fn an_unknown_bot_count_drops_the_split_only() {
        let mut g = home_guild();
        g.cached_bots = None;
        let got = home_facts(&only(g), HOME, NOW);
        assert_eq!(got.facts.member_total, Some(1000));
        assert_eq!(got.facts.human_total, None);
        assert_eq!(got.facts.bot_total, None);
        assert_eq!(got.facts.role_count(444), Some(40));
        assert_eq!(got.status, HomeStatus::Partial);
    }

    #[test]
    fn the_bot_count_boundary_is_the_member_total() {
        let mut g = home_guild();
        g.cached_bots = Some(1000);
        let got = home_facts(&only(g), HOME, NOW);
        assert_eq!(got.facts.bot_total, Some(1000));
        assert_eq!(got.facts.human_total, Some(0));
        let mut g = home_guild();
        g.cached_bots = Some(1001);
        let got = home_facts(&only(g), HOME, NOW);
        assert_eq!(got.facts.bot_total, None, "more bots than members is stale");
        assert_eq!(got.facts.human_total, None, "never a wrapped subtraction");
        assert_eq!(got.facts.member_total, Some(1000));
    }

    #[test]
    fn an_unavailable_guild_yields_no_count_at_all() {
        let mut g = home_guild();
        g.available = false;
        let got = home_facts(&only(g), HOME, NOW);
        assert_eq!(got.facts, empty_facts(NOW));
        assert_eq!(got.status, HomeStatus::Unavailable);
    }

    #[test]
    fn a_missing_or_zero_or_ambiguous_home_yields_no_count_at_all() {
        let missing = home_facts(&only(other_guild()), HOME, NOW);
        assert_eq!(missing.facts, empty_facts(NOW));
        assert_eq!(missing.status, HomeStatus::Missing);
        let empty = home_facts(&CacheSnapshot::default(), HOME, NOW);
        assert_eq!(empty.facts, empty_facts(NOW));
        assert_eq!(empty.status, HomeStatus::Missing);
        // Id zero names no guild, even when a cached guild carries id zero.
        let mut zero = home_guild();
        zero.id = 0;
        let got = home_facts(&only(zero), 0, NOW);
        assert_eq!(got.facts, empty_facts(NOW));
        assert_eq!(got.status, HomeStatus::Missing);
        // Two entries for the home guild: the cache cannot say which one is right.
        let twice = CacheSnapshot::from_guilds(vec![home_guild(), home_guild()]);
        let got = home_facts(&twice, HOME, NOW);
        assert_eq!(got.facts, empty_facts(NOW));
        assert_eq!(got.status, HomeStatus::Ambiguous);
    }

    #[test]
    fn a_role_count_needs_a_complete_member_cache_and_a_known_holder_count() {
        let mut g = home_guild();
        g.roles = vec![role(1, Some(3)), role(2, None), role(3, Some(0))];
        let f = facts_of(g);
        assert_eq!(f.role_count(1), Some(3));
        assert_eq!(f.role_count(2), None);
        assert_eq!(f.role_count(3), Some(0));
        assert_eq!(f.role_count(4), None, "a role the cache does not list");
        assert_eq!(f.role_counts.len(), 3);
    }

    #[test]
    fn a_role_listed_twice_is_unknown() {
        let mut g = home_guild();
        g.roles = vec![
            role(5, Some(1)),
            role(5, Some(2)),
            role(6, Some(9)),
            role(6, Some(9)),
        ];
        let f = facts_of(g);
        assert_eq!(f.role_count(5), None, "conflicting duplicates are unknown");
        assert_eq!(f.role_count(6), None, "even equal duplicates are unknown");
        assert_eq!(f.role_counts.len(), 2);
    }

    #[test]
    fn the_role_list_is_bounded_and_independent_of_the_input_order() {
        // The limit is written out and not read from the constant.
        let roles: Vec<CachedRole> = (1..=65u64).map(|id| role(id, Some(id))).collect();
        let mut g = home_guild();
        g.roles = roles.clone();
        let f = facts_of(g.clone());
        assert_eq!(f.role_counts.len(), 64);
        assert_eq!(f.role_count(64), Some(64));
        assert_eq!(
            f.role_count(65),
            None,
            "the 65th role is dropped, not zeroed"
        );
        let mut reversed = roles;
        reversed.reverse();
        g.roles = reversed;
        assert_eq!(facts_of(g), f, "the input order must not change the facts");
    }

    #[test]
    fn the_extreme_counts_never_panic() {
        let mut g = home_guild();
        g.member_count = Some(u64::MAX);
        g.cached_members = Some(u64::MAX);
        g.cached_bots = Some(u64::MAX);
        g.boost_count = Some(u64::MAX);
        g.channel_count = Some(u64::MAX);
        g.roles = vec![role(u64::MAX, Some(u64::MAX)), role(0, Some(0))];
        let f = facts_of(g);
        assert_eq!(f.member_total, Some(u64::MAX));
        assert_eq!(f.bot_total, Some(u64::MAX));
        assert_eq!(f.human_total, Some(0));
        assert_eq!(f.role_count(u64::MAX), Some(u64::MAX));
    }

    // ------------------------------------------------------------------
    // The tick.
    // ------------------------------------------------------------------

    #[test]
    fn a_shadow_tick_feeds_the_home_facts_through_simulate() {
        let s = settings("shadow", &[(KEY_DOCKS, DOCKS)]);
        let state = ShadowState::new();
        let got = tick(&state, &two_guilds(), HOME, NOW, &s);
        // Every value reaches the memory: the same tick over hand-built facts
        // leaves the identical memory, names included.
        let want = simulate(&state, &home_facts(&two_guilds(), HOME, NOW).facts, &s);
        assert_eq!(got.shadow, want);
        assert_eq!(got.shadow.report.disposition, ShadowDisposition::Simulated);
        assert_eq!(got.shadow.report.renames_simulated, 6);
        assert_eq!(got.shadow.report.docks_not_simulated, 0);
        assert_eq!(got.shadow.state.tracked_docks(), 6);
        assert_eq!(got.home, HomeStatus::Complete);
        // The value of the foreign guild would have produced a different memory.
        let foreign = tick(&state, &two_guilds(), OTHER, NOW, &s);
        assert_ne!(foreign.shadow.state, got.shadow.state);
    }

    #[test]
    fn a_tick_never_changes_the_state_it_was_given() {
        let s = settings("shadow", &[(KEY_DOCKS, DOCKS)]);
        let state = ShadowState::new();
        let before = state.clone();
        let _ = tick(&state, &two_guilds(), HOME, NOW, &s);
        assert_eq!(state, before);
        assert_eq!(state.tracked_docks(), 0);
    }

    #[test]
    fn a_tick_is_a_pure_function_of_its_inputs() {
        let s = settings("shadow", &[(KEY_DOCKS, DOCKS)]);
        let state = ShadowState::new();
        let a = tick(&state, &two_guilds(), HOME, NOW, &s);
        let b = tick(&state, &two_guilds(), HOME, NOW, &s);
        assert_eq!(a, b);
    }

    #[test]
    fn a_second_tick_with_the_same_cache_simulates_nothing() {
        let s = settings("shadow", &[(KEY_DOCKS, DOCKS)]);
        let first = tick(&ShadowState::new(), &two_guilds(), HOME, NOW, &s);
        let second = tick(&first.shadow.state, &two_guilds(), HOME, NOW + 3_600, &s);
        assert_eq!(second.shadow.report.renames_simulated, 0);
        assert_eq!(second.shadow.report.docks_not_simulated, 6);
        assert_eq!(second.shadow.state, first.shadow.state);
    }

    #[test]
    fn a_tick_skips_the_docks_whose_count_is_unknown() {
        let s = settings("shadow", &[(KEY_DOCKS, DOCKS)]);
        let mut g = home_guild();
        g.cached_members = Some(10); // partial: members stay, humans/bots/role drop
        let got = tick(&ShadowState::new(), &only(g), HOME, NOW, &s);
        assert_eq!(got.shadow.report.renames_simulated, 3);
        assert_eq!(got.shadow.report.docks_configured, 6);
        assert_eq!(got.shadow.report.docks_not_simulated, 3);
        assert_eq!(got.shadow.state.tracked_docks(), 3);
        assert_eq!(got.home, HomeStatus::Partial);
        // Nothing readable at all: nothing is simulated and nothing is written as 0.
        let none = tick(
            &ShadowState::new(),
            &CacheSnapshot::default(),
            HOME,
            NOW,
            &s,
        );
        assert_eq!(none.shadow.report.renames_simulated, 0);
        assert_eq!(none.shadow.report.docks_not_simulated, 6);
        assert_eq!(none.shadow.state.tracked_docks(), 0);
        assert_eq!(none.shadow.state.simulated_renames(), 0);
        assert_eq!(none.home, HomeStatus::Missing);
    }

    #[test]
    fn a_tick_obeys_the_hourly_budget() {
        let s = settings(
            "shadow",
            &[(KEY_DOCKS, DOCKS), (KEY_MAX_RENAMES_PER_HOUR, "2")],
        );
        let first = tick(&ShadowState::new(), &two_guilds(), HOME, NOW, &s);
        assert_eq!(first.shadow.report.renames_simulated, 2);
        assert_eq!(first.shadow.report.docks_not_simulated, 4);
        assert_eq!(first.shadow.report.budget_remaining, 0);
        assert_eq!(first.shadow.report.renames_in_window, 2);
        // One second before the window ends the budget is still spent.
        let held = tick(&first.shadow.state, &two_guilds(), HOME, NOW + 3_599, &s);
        assert_eq!(held.shadow.report.renames_simulated, 0);
        assert_eq!(held.shadow.report.budget_remaining, 0);
        // At the end of the window the held docks are served.
        let next = tick(&first.shadow.state, &two_guilds(), HOME, NOW + 3_600, &s);
        assert_eq!(next.shadow.report.renames_simulated, 2);
    }

    #[test]
    fn off_and_live_do_not_advance_the_state_and_do_not_read_the_cache() {
        let shadow = settings("shadow", &[(KEY_DOCKS, DOCKS)]);
        // A seeded, non-empty memory: a thrown-away memory would look different.
        let seeded = tick(&ShadowState::new(), &two_guilds(), HOME, NOW, &shadow)
            .shadow
            .state;
        assert_eq!(seeded.tracked_docks(), 6);
        for (mode, disposition) in [
            ("off", ShadowDisposition::Off),
            ("live", ShadowDisposition::Live),
        ] {
            let s = settings(mode, &[(KEY_DOCKS, DOCKS)]);
            let mut changed = home_guild();
            changed.member_count = Some(2000);
            changed.cached_members = Some(2000);
            let got = tick(&seeded, &only(changed), HOME, NOW + 7_200, &s);
            assert_eq!(got.shadow.state, seeded, "{mode} must hand the memory back");
            assert_eq!(got.shadow.report.disposition, disposition, "{mode}");
            assert_eq!(got.shadow.report.renames_simulated, 0, "{mode}");
            assert_eq!(got.shadow.report.docks_configured, 0, "{mode}");
            assert_eq!(
                got.home,
                HomeStatus::NotRead,
                "{mode} must not read the cache"
            );
        }
        // The default settings are off as well.
        let got = tick(
            &seeded,
            &two_guilds(),
            HOME,
            NOW,
            &StatdockSettings::default(),
        );
        assert_eq!(got.shadow.state, seeded);
        assert_eq!(got.home, HomeStatus::NotRead);
    }

    #[test]
    fn a_tick_with_an_unavailable_or_ambiguous_home_reports_why() {
        let s = settings("shadow", &[(KEY_DOCKS, DOCKS)]);
        let mut g = home_guild();
        g.available = false;
        let got = tick(&ShadowState::new(), &only(g), HOME, NOW, &s);
        assert_eq!(got.home, HomeStatus::Unavailable);
        assert_eq!(got.shadow.report.renames_simulated, 0);
        let twice = CacheSnapshot::from_guilds(vec![home_guild(), home_guild()]);
        let got = tick(&ShadowState::new(), &twice, HOME, NOW, &s);
        assert_eq!(got.home, HomeStatus::Ambiguous);
        assert_eq!(got.shadow.report.renames_simulated, 0);
    }

    #[test]
    fn extreme_times_never_panic() {
        let s = settings(
            "shadow",
            &[(
                KEY_DOCKS,
                "111=members:M {n}|222=countdown:1800000000:C {n}",
            )],
        );
        for now in [i64::MIN, i64::MAX, 0, -1, NOW] {
            let got = tick(&ShadowState::new(), &two_guilds(), HOME, now, &s);
            assert!(got.shadow.report.renames_simulated <= 2, "now {now}");
        }
    }

    // ------------------------------------------------------------------
    // Privacy.
    // ------------------------------------------------------------------

    #[test]
    fn the_status_codes_are_stable() {
        let table = [
            (HomeStatus::Complete, "complete"),
            (HomeStatus::Partial, "partial"),
            (HomeStatus::Unavailable, "unavailable"),
            (HomeStatus::Missing, "missing"),
            (HomeStatus::Ambiguous, "ambiguous"),
            (HomeStatus::NotRead, "not_read"),
        ];
        for (status, code) in table {
            assert_eq!(status.code(), code);
            assert_eq!(format!("{status}"), code);
            assert_eq!(format!("{status:?}"), code);
        }
    }

    #[test]
    fn no_id_name_text_or_count_reaches_a_debug_or_display_output() {
        let guild_id = 1_111_222_333_444_555_666u64;
        let other_id = 6_665_554_443_332_221_110u64;
        let role_id = 9_998_877_665_544_332_211u64;
        let g = CachedGuild {
            id: guild_id,
            available: true,
            member_count: Some(4_242_424),
            cached_members: Some(4_242_424),
            cached_bots: Some(3_131_313),
            roles: vec![role(role_id, Some(2_727_272))],
            boost_count: Some(1_818_181),
            channel_count: Some(1_616_161),
        };
        let o = CachedGuild {
            id: other_id,
            ..g.clone()
        };
        let snapshot = CacheSnapshot::from_guilds(vec![g.clone(), o]);
        let s = settings(
            "shadow",
            &[(
                KEY_DOCKS,
                &format!("5550001112223334445=role:{role_id}:SentinelTemplate {{n}}"),
            )],
        );
        let home = home_facts(&snapshot, guild_id, NOW);
        let ambiguous = home_facts(&snapshot, other_id, NOW);
        let outcome = tick(&ShadowState::new(), &snapshot, guild_id, NOW, &s);
        let shown = format!(
            "{g:?} {:?} {snapshot:?} {home:?} {ambiguous:?} {outcome:?} {} {:?} {:#?}",
            g.roles[0], home.status, outcome.home, outcome,
        );
        for secret in [
            "1111222333444555666",
            "6665554443332221110",
            "9998877665544332211",
            "5550001112223334445",
            "4242424",
            "3131313",
            "2727272",
            "1818181",
            "1616161",
            "SentinelTemplate",
        ] {
            assert!(!shown.contains(secret), "leaked {secret}: {shown}");
        }
        // The shape stays readable: stable codes and flags.
        assert!(shown.contains("complete"), "{shown}");
    }

    // ------------------------------------------------------------------
    // Scheduler (W8-SD-TICK).
    // ------------------------------------------------------------------

    use crate::jobs::runner::BoxFuture;
    use crate::statdocks::policy::KEY_INTERVAL_SECS;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use std::time::Duration;

    struct FakeClock {
        secs: watch::Sender<i64>,
    }

    impl FakeClock {
        fn new(start: i64) -> Arc<Self> {
            Arc::new(Self {
                secs: watch::channel(start).0,
            })
        }

        fn advance(&self, delta: i64) {
            self.secs.send_modify(|t| *t = t.saturating_add(delta));
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> i64 {
            *self.secs.borrow()
        }

        fn sleep(&self, d: Duration) -> BoxFuture<'_, ()> {
            let delta = i64::try_from(d.as_secs()).unwrap_or(i64::MAX);
            self.sleep_until(self.now().saturating_add(delta))
        }

        fn sleep_until(&self, deadline: i64) -> BoxFuture<'_, ()> {
            let mut rx = self.secs.subscribe();
            Box::pin(async move {
                loop {
                    if *rx.borrow_and_update() >= deadline {
                        return;
                    }
                    if rx.changed().await.is_err() {
                        return;
                    }
                }
            })
        }
    }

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

    struct TestSink {
        emitted: Mutex<Vec<ShadowTickSummary>>,
    }

    impl TestSink {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                emitted: Mutex::new(Vec::new()),
            })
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

    fn test_rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("current-thread runtime")
    }

    async fn settle() {
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
    }

    fn seed_serenity_guild(cache: &serenity::all::Cache, id: u64, total: u64, members: &[bool]) {
        use serenity::all::{
            ChannelId, Guild, GuildChannel, GuildCreateEvent, GuildId, Member, Role, RoleId, UserId,
        };

        let mut guild = Guild::default();
        guild.id = GuildId::new(id);
        guild.member_count = total;
        guild.premium_subscription_count = (id == HOME).then_some(0);
        for raw_id in [444, 555, id] {
            let mut role = Role::default();
            role.id = RoleId::new(raw_id);
            role.guild_id = guild.id;
            guild.roles.insert(role.id, role);
        }
        for (i, &bot) in members.iter().enumerate() {
            let mut member = Member::default();
            member.guild_id = guild.id;
            member.user.id = UserId::new(i as u64 + 1);
            member.user.bot = bot;
            if i == 0 {
                member.roles.push(RoleId::new(444));
            }
            guild.members.insert(member.user.id, member);
        }
        let mut channel = GuildChannel::default();
        channel.id = ChannelId::new(777);
        channel.guild_id = guild.id;
        guild.channels.insert(channel.id, channel);
        let mut event: GuildCreateEvent =
            serde_json::from_value(serde_json::to_value(&guild).unwrap()).unwrap();
        cache.update(&mut event);
    }

    #[test]
    fn serenity_snapshot_converts_only_the_home_guild() {
        let cache = Arc::new(serenity::all::Cache::default());
        seed_serenity_guild(&cache, OTHER, 1, &[false]);
        seed_serenity_guild(&cache, HOME, 2, &[false, true]);
        let source = SerenitySnapshotSource::new(cache.clone(), HOME);
        let snapshot = source.snapshot();
        assert_eq!(snapshot.guild_count(), 1);
        let home = home_facts(&snapshot, HOME, NOW);
        assert_eq!(home.status, HomeStatus::Complete);
        assert_eq!(home.facts.member_total, Some(2));
        assert_eq!(home.facts.human_total, Some(1));
        assert_eq!(home.facts.bot_total, Some(1));
        assert_eq!(home.facts.role_count(444), Some(1));
        assert_eq!(home.facts.role_count(555), Some(0));
        assert_eq!(home.facts.role_count(HOME), Some(2)); // implicit @everyone
        assert_eq!(home.facts.role_count(666), None); // uncached role
        assert_eq!(home.facts.boost_count, Some(0));
        assert_eq!(home.facts.channel_count, Some(1));
        assert_eq!(
            home_facts(&snapshot, OTHER, NOW).status,
            HomeStatus::Missing
        );
        let other = SerenitySnapshotSource::new(cache, OTHER).snapshot();
        assert_eq!(home_facts(&other, OTHER, NOW).facts.boost_count, None);
    }

    #[test]
    fn serenity_snapshot_does_not_publish_partial_member_counts_as_facts() {
        for (total, members) in [
            (3, &[false, true][..]),
            (1, &[false, true][..]),
            (2, &[][..]),
        ] {
            let cache = Arc::new(serenity::all::Cache::default());
            seed_serenity_guild(&cache, HOME, total, members);
            let snapshot = SerenitySnapshotSource::new(cache, HOME).snapshot();
            assert_eq!(snapshot.guild_count(), 1);
            let guild = &snapshot.guilds[0];
            assert_eq!(guild.cached_bots, None);
            assert!(guild.roles.iter().all(|role| role.holders.is_none()));
            let home = home_facts(&snapshot, HOME, NOW);
            assert_eq!(home.status, HomeStatus::Partial);
            assert_eq!(home.facts.member_total, Some(total));
            assert_eq!(home.facts.human_total, None);
            assert_eq!(home.facts.bot_total, None);
            assert_eq!(home.facts.role_count(444), None);
            assert_eq!(home.facts.role_count(555), None);
            assert_eq!(home.facts.role_count(HOME), None);
        }
    }

    #[test]
    fn serenity_snapshot_discards_facts_for_an_unavailable_home() {
        let cache = Arc::new(serenity::all::Cache::default());
        let source = SerenitySnapshotSource::new(cache.clone(), HOME);
        assert_eq!(
            home_facts(&source.snapshot(), HOME, NOW).status,
            HomeStatus::Missing
        );
        seed_serenity_guild(&cache, HOME, 1, &[false]);
        let mut event: serenity::all::GuildDeleteEvent =
            serde_json::from_value(serde_json::json!({
                "id": HOME.to_string(), "unavailable": true
            }))
            .unwrap();
        cache.update(&mut event);
        let snapshot = source.snapshot();
        let home = home_facts(&snapshot, HOME, NOW);
        assert_eq!(home.status, HomeStatus::Unavailable);
        assert_eq!(home.facts, empty_facts(NOW));
        assert_eq!(
            SerenitySnapshotSource::new(cache, 0)
                .snapshot()
                .guild_count(),
            0
        );
    }

    #[test]
    fn serenity_snapshot_scheduler_records_only_simulated_renames_with_known_facts() {
        test_rt().block_on(async {
            for (total, simulated) in [(1, 3), (2, 1)] {
                let cache = Arc::new(serenity::all::Cache::default());
                seed_serenity_guild(&cache, HOME, total, &[false]);
                let source = Arc::new(SerenitySnapshotSource::new(cache, HOME));
                let sink = TestSink::new();
                let clock = FakeClock::new(NOW);
                let docks = "111=members:FixtureMembers {n}|222=humans:FixtureHumans {n}|444=role:444:FixtureRole {n}";
                let config = settings("shadow", &[(KEY_DOCKS, docks)]);
                let handle = ShadowScheduler::new(clock.clone(), source, sink.clone(), HOME, config).spawn();
                settle().await;
                handle.shutdown();
                handle.join().await;
                clock.advance(3_600);
                settle().await;

                let reports = sink.take();
                assert_eq!(reports.len(), 1);
                assert_eq!(reports[0].simulated_renames, simulated);
                assert_eq!(reports[0].skipped_docks, 3 - simulated);
                let rendered = format!("{} {:?}", reports[0], reports[0]);
                assert!(!rendered.contains("Fixture"));
                assert!(!rendered.contains(&HOME.to_string()));
            }
        });
    }

    #[test]
    fn scheduler_does_not_tick_in_off_or_live_modes() {
        let rt = test_rt();
        rt.block_on(async {
            for mode in ["off", "live"] {
                let clock = FakeClock::new(NOW);
                let source = TestSource::new(two_guilds());
                let sink = TestSink::new();
                let s = settings(mode, &[(KEY_DOCKS, DOCKS)]);
                let handle =
                    ShadowScheduler::new(clock.clone(), source.clone(), sink.clone(), HOME, s)
                        .spawn();
                settle().await;
                clock.advance(1_200);
                settle().await;
                handle.shutdown();
                handle.join().await;
                assert_eq!(source.reads.load(Ordering::SeqCst), 0, "{mode}");
                assert!(sink.take().is_empty(), "{mode}");
            }
        });
    }

    #[test]
    fn scheduler_emits_at_most_once_per_effective_interval_and_clamps_floor() {
        let rt = test_rt();
        rt.block_on(async {
            let clock = FakeClock::new(NOW);
            let source = TestSource::new(two_guilds());
            let sink = TestSink::new();
            let mut s = settings(
                "shadow",
                &[(KEY_DOCKS, "111=members:M {n}"), (KEY_INTERVAL_SECS, "60")],
            );
            // Even a hand-built interval below 600s is clamped to >= 600s.
            s.interval_secs = 10;
            let handle =
                ShadowScheduler::new(clock.clone(), source.clone(), sink.clone(), HOME, s).spawn();
            settle().await;
            assert_eq!(sink.take().len(), 1);
            clock.advance(MIN_INTERVAL_SECS as i64 - 1);
            settle().await;
            assert_eq!(sink.take().len(), 1, "must not tick before 600s");
            clock.advance(1);
            settle().await;
            assert_eq!(sink.take().len(), 2, "must tick at 600s");
            handle.shutdown();
            handle.join().await;
        });
    }

    #[test]
    fn scheduler_never_catches_up_in_a_burst_after_a_stall() {
        let rt = test_rt();
        rt.block_on(async {
            let clock = FakeClock::new(NOW);
            let source = TestSource::new(two_guilds());
            let sink = TestSink::new();
            let s = settings("shadow", &[(KEY_DOCKS, "111=members:M {n}")]);
            let handle =
                ShadowScheduler::new(clock.clone(), source.clone(), sink.clone(), HOME, s).spawn();
            settle().await;
            assert_eq!(sink.take().len(), 1);
            // Stall across 6 intervals: must emit once, not 6 times.
            clock.advance(5_400);
            settle().await;
            assert_eq!(sink.take().len(), 2, "no catch-up burst after stall");
            clock.advance(899);
            settle().await;
            assert_eq!(sink.take().len(), 2);
            clock.advance(1);
            settle().await;
            assert_eq!(sink.take().len(), 3);
            handle.shutdown();
            handle.join().await;
        });
    }

    #[test]
    fn scheduler_stops_on_shutdown_and_ignores_future_clock_advances() {
        let rt = test_rt();
        rt.block_on(async {
            let clock = FakeClock::new(NOW);
            let source = TestSource::new(two_guilds());
            let sink = TestSink::new();
            let s = settings("shadow", &[(KEY_DOCKS, "111=members:M {n}")]);
            let handle =
                ShadowScheduler::new(clock.clone(), source.clone(), sink.clone(), HOME, s).spawn();
            settle().await;
            assert_eq!(sink.take().len(), 1);
            handle.shutdown();
            handle.join().await;
            clock.advance(3_600);
            settle().await;
            assert_eq!(sink.take().len(), 1, "no ticks after shutdown");

            // Pre-cancelled before run starts.
            let (tx, rx) = watch::channel(true);
            drop(tx);
            let sink2 = TestSink::new();
            ShadowScheduler::new(
                clock,
                source,
                sink2.clone(),
                HOME,
                settings("shadow", &[(KEY_DOCKS, "111=members:M {n}")]),
            )
            .run(rx)
            .await;
            assert!(sink2.take().is_empty());
        });
    }

    #[test]
    fn scheduler_summary_allowlist_and_privacy_redaction() {
        let rt = test_rt();
        rt.block_on(async {
            let guild_id = 7_770_001_002_003_004u64;
            let chan_a = 8_880_001_002_003_001u64;
            let chan_b = 8_880_001_002_003_002u64;
            let g = CachedGuild {
                id: guild_id,
                available: true,
                member_count: Some(42_424),
                cached_members: Some(42_424),
                cached_bots: Some(1_000),
                roles: vec![],
                boost_count: Some(5),
                channel_count: Some(12),
            };
            let s = settings(
                "shadow",
                &[
                    (
                        KEY_DOCKS,
                        &format!(
                            "{chan_a}=members:SecretDockA {{n}}|{chan_b}=bots:SecretDockB {{n}}"
                        ),
                    ),
                    (KEY_MAX_RENAMES_PER_HOUR, "1"),
                ],
            );
            let clock = FakeClock::new(NOW);
            let source = TestSource::new(only(g));
            let sink = TestSink::new();
            let sched = ShadowScheduler::new(clock, source, sink.clone(), guild_id, s);
            let sched_dbg = format!("{sched:?}");
            let handle = sched.spawn();
            let handle_dbg = format!("{handle:?}");
            settle().await;
            handle.shutdown();
            handle.join().await;
            let items = sink.take();
            assert_eq!(items.len(), 1);
            assert_eq!(
                items[0],
                ShadowTickSummary {
                    disposition: ShadowDisposition::Simulated,
                    configured_docks: 2,
                    skipped_docks: 1,
                    simulated_renames: 1,
                    remaining_budget: 0,
                }
            );
            let rendered = format!("{} {:?} {sched_dbg} {handle_dbg}", items[0], items[0]);
            for secret in [
                "7770001002003004",
                "8880001002003001",
                "8880001002003002",
                "SecretDockA",
                "SecretDockB",
                "42424",
            ] {
                assert!(!rendered.contains(secret), "leaked {secret}: {rendered}");
            }
            assert!(rendered.contains("disposition=simulated"), "{rendered}");
            assert!(rendered.contains("configured_docks=2"), "{rendered}");
            assert!(rendered.contains("skipped_docks=1"), "{rendered}");
            assert!(rendered.contains("simulated_renames=1"), "{rendered}");
            assert!(rendered.contains("remaining_budget=0"), "{rendered}");
        });
    }
}
