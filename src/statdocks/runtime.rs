//! Cache-only facts adapter and one pure shadow tick for statdocks
//! (`docs/verification/STATDOCKS-RUNTIME.md`).
//!
//! RED skeleton: the types exist, the behaviour does not.

use crate::statdocks::policy::{Facts, StatdockSettings};
use crate::statdocks::shadow::{ShadowOutcome, ShadowState};

/// Largest number of role entries the adapter hands to the policy.
pub const MAX_ROLE_FACTS: usize = 64;

/// One role of a cached guild.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CachedRole {
    pub id: u64,
    pub holders: Option<u64>,
}

/// What the cache holds about one guild.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CachedGuild {
    pub id: u64,
    pub available: bool,
    pub member_count: Option<u64>,
    pub cached_members: Option<u64>,
    pub cached_bots: Option<u64>,
    pub roles: Vec<CachedRole>,
    pub boost_count: Option<u64>,
    pub channel_count: Option<u64>,
}

/// A plain snapshot of the cache.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CacheSnapshot {
    guilds: Vec<CachedGuild>,
}

impl CacheSnapshot {
    pub fn from_guilds(guilds: Vec<CachedGuild>) -> Self {
        Self { guilds }
    }

    pub fn guild_count(&self) -> usize {
        self.guilds.len()
    }
}

/// How far the home guild could be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeStatus {
    Complete,
    Partial,
    Unavailable,
    Missing,
    Ambiguous,
    NotRead,
}

impl HomeStatus {
    pub fn code(self) -> &'static str {
        unimplemented!()
    }
}

impl std::fmt::Display for HomeStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

/// The facts of the home guild and how far they could be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeFacts {
    pub facts: Facts,
    pub status: HomeStatus,
}

/// Turns the cache into policy facts for the home guild.
pub fn home_facts(_snapshot: &CacheSnapshot, _home: u64, _now: i64) -> HomeFacts {
    unimplemented!()
}

/// The result of one tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TickOutcome {
    pub shadow: ShadowOutcome,
    pub home: HomeStatus,
}

/// One pure shadow tick over the cache.
pub fn tick(
    _state: &ShadowState,
    _snapshot: &CacheSnapshot,
    _home: u64,
    _now: i64,
    _settings: &StatdockSettings,
) -> TickOutcome {
    unimplemented!()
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
        assert_eq!(MAX_ROLE_FACTS, 64);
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
}
