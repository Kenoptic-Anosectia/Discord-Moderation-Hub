//! Shadow simulation adapter for the statdocks feature
//! (`docs/verification/STATDOCKS-SHADOW.md`).
//!
//! This module simulates the renames the statdocks feature WOULD make, without
//! touching Discord. It is the dry-run half of the feature: the pure policy
//! ([`super::policy`]) decides, this module simulates, and no channel is ever
//! renamed.
//!
//! How one tick works:
//! 1. the mode decides whether the adapter runs at all: `off` and `live` leave it
//!    out, only `shadow` runs it;
//! 2. the policy plans the updates ([`policy::plan`]) - the adapter makes no
//!    decision of its own;
//! 3. every planned update that is marked as a shadow update is recorded with
//!    [`policy::record_applied`] as if the rename had happened, so the next tick
//!    does not plan the same name again and the hourly budget is spent;
//! 4. the tick returns the next shadow state and redacted counts - no channel id,
//!    no channel name, no member count and no template.
//!
//! There is no Discord call, no HTTP client and no endpoint in this module: the
//! whole public surface is three plain-data types and one pure function. The clock
//! is not read here either: the time comes in with the facts.
//!
//! The shadow memory is a distinct type ([`ShadowState`]) and never hands out the
//! policy's state, so a simulated rename can never be counted as a live one. A
//! live run needs its own state; the two must not be mixed.
//!
//! The module-level `allow(dead_code)` in `super::mod` is removed by the wiring
//! card.

use std::fmt;

use crate::settings::Mode;
use crate::statdocks::policy;

/// What the adapter did with one tick.
///
/// The disposition is the first thing to read: a report that is `Off` or `Live`
/// carries no counts at all, because the adapter did not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShadowDisposition {
    /// The mode is `off`: the feature does nothing at all.
    ///
    /// This is the default, so a report that was never filled in says that the
    /// adapter did not run.
    #[default]
    Off,
    /// The mode is `shadow`: the tick was simulated and recorded in the shadow
    /// state. No channel was renamed.
    Simulated,
    /// The mode is `live`: the live path owns the renames and the adapter stays
    /// out of it.
    Live,
}

impl ShadowDisposition {
    /// A stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Simulated => "simulated",
            Self::Live => "live",
        }
    }
}

impl fmt::Display for ShadowDisposition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// The shadow memory of the statdocks feature.
///
/// The policy's state lives inside this type and never leaves it: there is no
/// accessor that hands out a `policy::State`, so the live path - which takes a
/// `policy::State` - can never be fed a simulated one. The two memories are
/// separate on purpose, and the live run keeps its own.
///
/// Every accessor of this type returns a count. No channel id, no channel name
/// and no member count is reachable from here.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ShadowState {
    inner: policy::State,
}

impl ShadowState {
    /// An empty shadow memory.
    pub fn new() -> Self {
        Self {
            inner: policy::State::new(),
        }
    }

    /// How many channels the shadow memory tracks. A count, never an id.
    pub fn tracked_docks(&self) -> usize {
        self.inner.tracked_docks()
    }

    /// How many simulated renames the shadow memory remembers. A count.
    pub fn simulated_renames(&self) -> usize {
        self.inner.rename_count()
    }

    /// How many simulated renames the shadow memory holds in the hour that ends at
    /// `now`. A count.
    pub fn simulated_renames_in_window(&self, now: i64) -> usize {
        self.inner.renames_in_window(now)
    }

    /// Records a simulated failure of one rename.
    ///
    /// A shadow tick never fails - there is no Discord call that could fail - but
    /// the backoff the policy applies after a failure has to be exercised before
    /// the feature goes live. This records that failure in the shadow memory and
    /// returns the next memory; the memory it was called on is not changed.
    pub fn record_failed(&self, channel: u64, at: i64) -> ShadowState {
        ShadowState {
            inner: policy::record_failed(&self.inner, channel, at),
        }
    }
}

impl fmt::Debug for ShadowState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShadowState")
            .field("tracked_docks", &self.inner.tracked_docks())
            .field("simulated_renames", &self.inner.rename_count())
            .finish()
    }
}

/// What one shadow tick did, in redacted counts.
///
/// Every field is a count of items. No channel id, no channel name, no member
/// count and no template ever reaches this struct, so a report can be printed
/// as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShadowReport {
    /// What the adapter did with the tick.
    pub disposition: ShadowDisposition,
    /// The docks the configuration names.
    pub docks_configured: usize,
    /// The docks that were not simulated in this tick. They wait for their turn,
    /// they are never dropped.
    pub docks_not_simulated: usize,
    /// The renames the adapter simulated and recorded.
    pub renames_simulated: usize,
    /// The renames the adapter refused because the update was not marked as a
    /// shadow update. This is zero in every reachable path today; the counter
    /// exists so a future change of the policy cannot make the adapter record a
    /// live update.
    pub renames_not_shadow: usize,
    /// The simulated renames the shadow memory holds in the hour that ends at the
    /// tick's time.
    pub renames_in_window: usize,
    /// The renames the hourly budget still allows in that hour.
    pub budget_remaining: usize,
}

/// The result of one shadow tick: the next shadow state and the redacted counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShadowOutcome {
    /// The shadow state after the tick. It is the state the adapter was given,
    /// unchanged, when the adapter did not run.
    pub state: ShadowState,
    /// The redacted counts of the tick.
    pub report: ShadowReport,
}

/// Simulates one tick of the feature.
///
/// The adapter runs only in the `shadow` mode: `off` and `live` leave it out
/// and the tick returns the memory it was given, unchanged, with the
/// disposition that says why.
///
/// The policy plans the updates and the adapter records them; the adapter makes
/// no decision of its own. Every planned update that is marked as a shadow
/// update is recorded with [`policy::record_applied`] as if the rename had
/// happened, so the next tick does not plan the same name again and the hourly
/// budget is spent. An update that is NOT marked as a shadow update is refused
/// and counted: the adapter never records a live update.
///
/// The function is pure: the memory it is given is not changed, the time comes
/// in with the facts and nothing is read from the clock or from Discord.
pub fn simulate(
    state: &ShadowState,
    facts: &policy::Facts,
    settings: &policy::StatdockSettings,
) -> ShadowOutcome {
    let disposition = match settings.mode {
        Mode::Shadow => ShadowDisposition::Simulated,
        Mode::Off => ShadowDisposition::Off,
        Mode::Live => ShadowDisposition::Live,
    };
    if disposition != ShadowDisposition::Simulated {
        // The adapter did not run: the memory is handed back unchanged and the
        // report carries no counts at all.
        return ShadowOutcome {
            state: state.clone(),
            report: ShadowReport {
                disposition,
                ..ShadowReport::default()
            },
        };
    }

    let (planned, updates) = policy::plan(&state.inner, facts, settings);

    let mut next = planned;
    let mut renames_simulated = 0usize;
    let mut renames_not_shadow = 0usize;
    for update in &updates {
        if !update.shadow {
            renames_not_shadow += 1;
            continue;
        }
        next = policy::record_applied(&next, update.channel, &update.new_name, facts.now);
        renames_simulated += 1;
    }

    let renames_in_window = next.renames_in_window(facts.now);
    let used = u64::try_from(renames_in_window).unwrap_or(u64::MAX);
    let budget_remaining = settings.max_renames_per_hour.saturating_sub(used);
    let docks_configured = settings.docks.len();

    ShadowOutcome {
        state: ShadowState { inner: next },
        report: ShadowReport {
            disposition,
            docks_configured,
            docks_not_simulated: docks_configured.saturating_sub(renames_simulated),
            renames_simulated,
            renames_not_shadow,
            renames_in_window,
            budget_remaining: usize::try_from(budget_remaining).unwrap_or(usize::MAX),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::statdocks::policy::{
        self, Facts, RoleCounts, StatdockSettings, State, KEY_DOCKS, KEY_INTERVAL_SECS,
        KEY_MAX_RENAMES_PER_HOUR, KEY_MODE, KEY_ROUNDING,
    };

    const NOW: i64 = 1_800_000_000;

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

    fn shadow(pairs: &[(&str, &str)]) -> StatdockSettings {
        settings("shadow", pairs)
    }

    fn facts_at(now: i64) -> Facts {
        Facts {
            member_total: Some(1000),
            human_total: Some(900),
            bot_total: Some(100),
            role_counts: RoleCounts::from_pairs([(444, Some(40))]),
            boost_count: Some(7),
            channel_count: Some(50),
            now,
        }
    }

    // ------------------------------------------------------------------
    // The mode decides whether the adapter runs at all.
    // ------------------------------------------------------------------

    #[test]
    fn off_does_not_trigger_the_adapter_and_changes_nothing() {
        let s = settings("off", &[(KEY_DOCKS, "111=members:M {n}")]);
        let state = ShadowState::new();
        let outcome = simulate(&state, &facts_at(NOW), &s);
        assert_eq!(outcome.report.disposition, ShadowDisposition::Off);
        assert_eq!(outcome.report.renames_simulated, 0);
        assert_eq!(outcome.report.docks_configured, 0);
        assert_eq!(outcome.report.budget_remaining, 0);
        assert_eq!(outcome.state.tracked_docks(), 0);
        assert_eq!(outcome.state.simulated_renames(), 0);
        assert_eq!(state, outcome.state, "the memory must not change");
    }

    #[test]
    fn an_off_or_live_tick_hands_the_whole_memory_back() {
        // The memory is NOT empty here: a fresh memory would look the same as a
        // memory that was thrown away, so the tick would pass either way.
        let shadow_settings = shadow(&[(KEY_DOCKS, "111=members:M {n}")]);
        let seeded = simulate(&ShadowState::new(), &facts_at(NOW), &shadow_settings).state;
        assert_eq!(seeded.tracked_docks(), 1);
        assert_eq!(seeded.simulated_renames(), 1);

        for mode in ["off", "live"] {
            let s = settings(mode, &[(KEY_DOCKS, "111=members:M {n}")]);
            let outcome = simulate(&seeded, &facts_at(NOW + 60), &s);
            assert_eq!(
                outcome.state, seeded,
                "the memory must be handed back whole in the {mode} mode"
            );
            assert_eq!(outcome.state.tracked_docks(), 1);
            assert_eq!(outcome.state.simulated_renames(), 1);
            assert_eq!(outcome.report.renames_simulated, 0);
        }
    }

    #[test]
    fn live_does_not_trigger_the_adapter_and_changes_nothing() {
        let s = settings("live", &[(KEY_DOCKS, "111=members:M {n}")]);
        let state = ShadowState::new();
        let outcome = simulate(&state, &facts_at(NOW), &s);
        assert_eq!(outcome.report.disposition, ShadowDisposition::Live);
        assert_eq!(outcome.report.renames_simulated, 0);
        assert_eq!(outcome.report.docks_configured, 0);
        assert_eq!(outcome.state.tracked_docks(), 0);
        assert_eq!(outcome.state.simulated_renames(), 0);
        assert_eq!(state, outcome.state, "the memory must not change");
    }

    #[test]
    fn the_disposition_says_which_path_owns_the_renames() {
        assert_eq!(ShadowDisposition::default(), ShadowDisposition::Off);
        assert_eq!(ShadowDisposition::Off.code(), "off");
        assert_eq!(ShadowDisposition::Simulated.code(), "simulated");
        assert_eq!(ShadowDisposition::Live.code(), "live");
        assert_eq!(format!("{}", ShadowDisposition::Simulated), "simulated");
    }

    // ------------------------------------------------------------------
    // The shadow tick itself.
    // ------------------------------------------------------------------

    #[test]
    fn a_shadow_tick_simulates_the_rename_and_records_it() {
        let s = shadow(&[(KEY_DOCKS, "111=members:M {n}")]);
        let state = ShadowState::new();
        let outcome = simulate(&state, &facts_at(NOW), &s);
        assert_eq!(outcome.report.disposition, ShadowDisposition::Simulated);
        assert_eq!(outcome.report.renames_simulated, 1);
        assert_eq!(outcome.report.docks_configured, 1);
        assert_eq!(outcome.report.docks_not_simulated, 0);
        assert_eq!(outcome.report.renames_not_shadow, 0);
        assert_eq!(outcome.report.renames_in_window, 1);
        assert_eq!(outcome.report.budget_remaining, 5);
        assert_eq!(outcome.state.tracked_docks(), 1);
        assert_eq!(outcome.state.simulated_renames(), 1);
        assert_eq!(
            outcome.state.simulated_renames_in_window(NOW),
            1,
            "the simulated rename must spend the hourly budget"
        );
        // The window is pinned at its edge: one second before it ends the rename
        // still counts, at the end it does not.
        assert_eq!(outcome.state.simulated_renames_in_window(NOW + 3_599), 1);
        assert_eq!(outcome.state.simulated_renames_in_window(NOW + 3_600), 0);
        assert_eq!(
            state.tracked_docks(),
            0,
            "the memory the caller holds must not change"
        );
    }

    #[test]
    fn a_repeated_tick_simulates_nothing_the_second_time() {
        let s = shadow(&[(KEY_DOCKS, "111=members:M {n}")]);
        let state = ShadowState::new();
        let first = simulate(&state, &facts_at(NOW), &s);
        assert_eq!(first.report.renames_simulated, 1);
        // The name did not change: nothing is simulated again, whatever the time.
        let second = simulate(&first.state, &facts_at(NOW + 3_600), &s);
        assert_eq!(second.report.renames_simulated, 0);
        assert_eq!(second.report.docks_not_simulated, 1);
        assert_eq!(second.state.simulated_renames(), 1);
        assert_eq!(second.state.tracked_docks(), 1);
    }

    #[test]
    fn a_missing_count_skips_its_dock_and_is_never_written_as_zero() {
        let s = shadow(&[(KEY_DOCKS, "111=members:M {n}|222=humans:H {n}")]);
        let mut f = facts_at(NOW);
        f.member_total = None;
        let outcome = simulate(&ShadowState::new(), &f, &s);
        assert_eq!(
            outcome.report.renames_simulated, 1,
            "the dock with a readable count is simulated"
        );
        assert_eq!(outcome.report.docks_not_simulated, 1);
        assert_eq!(
            outcome.state.tracked_docks(),
            1,
            "the dock without a count must not be tracked"
        );
        // Both counts missing: nothing is simulated at all.
        let mut f = facts_at(NOW);
        f.member_total = None;
        f.human_total = None;
        let outcome = simulate(&ShadowState::new(), &f, &s);
        assert_eq!(outcome.report.renames_simulated, 0);
        assert_eq!(outcome.report.docks_not_simulated, 2);
        assert_eq!(outcome.state.tracked_docks(), 0);
        assert_eq!(outcome.state.simulated_renames(), 0);
    }

    #[test]
    fn a_changed_count_simulates_a_new_rename_once_the_interval_elapsed() {
        let s = shadow(&[(KEY_DOCKS, "111=members:M {n}")]);
        let state = ShadowState::new();
        let first = simulate(&state, &facts_at(NOW), &s);
        assert_eq!(first.report.renames_simulated, 1);
        // The same count, the interval elapsed: the name is the same, so nothing.
        let same = simulate(&first.state, &facts_at(NOW + 3_600), &s);
        assert_eq!(same.report.renames_simulated, 0);
        // A changed count: the name changes and the interval has elapsed.
        let mut changed = facts_at(NOW + 3_600);
        changed.member_total = Some(1_001);
        let next = simulate(&same.state, &changed, &s);
        assert_eq!(next.report.renames_simulated, 1);
        assert_eq!(next.state.simulated_renames(), 2);
        assert_eq!(next.state.tracked_docks(), 1);
    }

    #[test]
    fn a_changed_count_before_the_interval_elapsed_simulates_nothing() {
        let s = shadow(&[(KEY_DOCKS, "111=members:M {n}")]);
        let state = ShadowState::new();
        let first = simulate(&state, &facts_at(NOW), &s);
        let mut changed = facts_at(NOW + 899);
        changed.member_total = Some(1_001);
        let next = simulate(&first.state, &changed, &s);
        assert_eq!(
            next.report.renames_simulated, 0,
            "the interval must hold the rename back"
        );
        assert_eq!(next.state.simulated_renames(), 1);
    }

    #[test]
    fn a_simulated_failure_holds_the_dock_back_for_the_backoff() {
        // The interval is written out and not read from the constant.
        let s = shadow(&[(KEY_DOCKS, "111=members:M {n}"), (KEY_INTERVAL_SECS, "900")]);
        let state = ShadowState::new();
        let failed = state.record_failed(111, NOW);
        let held = simulate(&failed, &facts_at(NOW + 1_799), &s);
        assert_eq!(
            held.report.renames_simulated, 0,
            "the backoff must hold the rename back"
        );
        let released = simulate(&failed, &facts_at(NOW + 1_800), &s);
        assert_eq!(released.report.renames_simulated, 1);
        assert_eq!(
            state.tracked_docks(),
            0,
            "the memory the caller holds must not change"
        );
    }

    #[test]
    fn a_clock_that_goes_backwards_simulates_nothing() {
        let s = shadow(&[(KEY_DOCKS, "111=members:M {n}")]);
        let state = ShadowState::new();
        let first = simulate(&state, &facts_at(NOW), &s);
        assert_eq!(first.report.renames_simulated, 1);
        let mut regressed = facts_at(NOW - 10_000);
        regressed.member_total = Some(1_001);
        let outcome = simulate(&first.state, &regressed, &s);
        assert_eq!(
            outcome.report.renames_simulated, 0,
            "a regressed clock must not simulate a rename"
        );
        assert_eq!(outcome.state.simulated_renames(), 1);
        assert_eq!(outcome.state.tracked_docks(), 1);
    }

    #[test]
    fn the_hourly_budget_is_shared_by_all_docks() {
        let s = shadow(&[
            (
                KEY_DOCKS,
                "111=members:A {n}|222=members:B {n}|333=members:C {n}",
            ),
            (KEY_MAX_RENAMES_PER_HOUR, "2"),
        ]);
        let state = ShadowState::new();
        let first = simulate(&state, &facts_at(NOW), &s);
        assert_eq!(
            first.report.renames_simulated, 2,
            "the budget of the hour is two renames for all docks together"
        );
        assert_eq!(first.report.docks_configured, 3);
        assert_eq!(first.report.docks_not_simulated, 1);
        assert_eq!(first.report.budget_remaining, 0);
        assert_eq!(first.report.renames_in_window, 2);
        // The budget of the hour is spent: the third dock waits for it.
        let mut changed = facts_at(NOW + 60);
        changed.member_total = Some(2_000);
        let second = simulate(&first.state, &changed, &s);
        assert_eq!(second.report.renames_simulated, 0);
        assert_eq!(second.report.budget_remaining, 0);
        // One hour later the window is free again.
        let mut later = facts_at(NOW + 3_600);
        later.member_total = Some(3_000);
        let third = simulate(&first.state, &later, &s);
        assert_eq!(third.report.renames_simulated, 2);
        assert_eq!(third.report.renames_in_window, 2);
        assert_eq!(third.report.budget_remaining, 0);
    }

    #[test]
    fn the_budget_remaining_never_goes_below_zero() {
        let s = shadow(&[
            (KEY_DOCKS, "111=members:A {n}"),
            (KEY_MAX_RENAMES_PER_HOUR, "1"),
        ]);
        let state = ShadowState::new();
        let first = simulate(&state, &facts_at(NOW), &s);
        assert_eq!(first.report.budget_remaining, 0);
        let mut changed = facts_at(NOW + 3_600);
        changed.member_total = Some(2);
        let second = simulate(&first.state, &changed, &s);
        assert_eq!(second.report.renames_simulated, 1);
        assert_eq!(second.report.budget_remaining, 0);
    }

    // ------------------------------------------------------------------
    // The shadow memory is never the live memory.
    // ------------------------------------------------------------------

    #[test]
    fn the_shadow_memory_is_never_the_live_memory() {
        let s = shadow(&[(KEY_DOCKS, "111=members:M {n}")]);
        let live_settings = settings("live", &[(KEY_DOCKS, "111=members:M {n}")]);
        let state = ShadowState::new();
        let outcome = simulate(&state, &facts_at(NOW), &s);
        assert_eq!(outcome.report.renames_simulated, 1);
        assert_eq!(
            state.tracked_docks(),
            0,
            "the shadow tick must not change the memory the caller holds"
        );
        // The live path still plans the rename: the shadow tick touched nothing live.
        let live_state = State::new();
        let (next_live, live_updates) = policy::plan(&live_state, &facts_at(NOW), &live_settings);
        assert_eq!(live_updates.len(), 1);
        assert_eq!(
            next_live.tracked_docks(),
            0,
            "the live state must not carry the simulated rename"
        );
        assert!(
            !live_updates[0].shadow,
            "a live update is not a shadow update"
        );
    }

    #[test]
    fn a_live_tick_is_never_simulated_and_a_shadow_tick_is_never_live() {
        let s = shadow(&[(KEY_DOCKS, "111=members:M {n}")]);
        let live_settings = settings("live", &[(KEY_DOCKS, "111=members:M {n}")]);
        let state = ShadowState::new();
        let live_outcome = simulate(&state, &facts_at(NOW), &live_settings);
        assert_eq!(live_outcome.report.disposition, ShadowDisposition::Live);
        assert_eq!(live_outcome.report.renames_simulated, 0);
        assert_eq!(live_outcome.state.tracked_docks(), 0);
        let shadow_outcome = simulate(&state, &facts_at(NOW), &s);
        assert_eq!(
            shadow_outcome.report.disposition,
            ShadowDisposition::Simulated
        );
        assert_eq!(shadow_outcome.report.renames_simulated, 1);
        assert_eq!(shadow_outcome.report.renames_not_shadow, 0);
    }

    // ------------------------------------------------------------------
    // Purity, privacy and the edges.
    // ------------------------------------------------------------------

    #[test]
    fn the_shadow_tick_is_a_pure_function_of_its_inputs() {
        let s = shadow(&[(KEY_DOCKS, "111=members:M {n}")]);
        let state = ShadowState::new();
        let first = simulate(&state, &facts_at(NOW), &s);
        let second = simulate(&state, &facts_at(NOW), &s);
        assert_eq!(first.report, second.report);
        assert_eq!(first.state, second.state);
        assert_eq!(state.tracked_docks(), 0);
        assert_eq!(state.simulated_renames(), 0);
    }

    #[test]
    fn no_id_no_name_and_no_count_reaches_a_report_or_a_debug_output() {
        let channel = 1_111_222_333_444_555_666u64;
        let s = shadow(&[(KEY_DOCKS, &format!("{channel}=members:SentinelName {{n}}"))]);
        let mut f = facts_at(NOW);
        f.member_total = Some(4_242_424);
        let state = ShadowState::new();
        let outcome = simulate(&state, &f, &s);
        let shown = format!(
            "{outcome:?} {state:?} {report:?} {next_state:?}",
            report = outcome.report,
            next_state = outcome.state
        );
        for secret in ["1111222333444555666", "SentinelName", "4242424"] {
            assert!(!shown.contains(secret), "leaked {secret}: {shown}");
        }
    }

    /// The debug output of the shadow memory and of the report is pinned word
    /// for word: it shows the two counts of the memory and nothing else. A
    /// dropped or an added field must fail here.
    #[test]
    fn the_debug_output_of_the_memory_and_the_report_is_pinned() {
        let s = shadow(&[(KEY_DOCKS, "111=members:A {n}")]);
        let empty = ShadowState::new();
        assert_eq!(
            format!("{empty:?}"),
            "ShadowState { tracked_docks: 0, simulated_renames: 0 }"
        );
        let mut f = facts_at(NOW);
        f.member_total = Some(1_000);
        let outcome = simulate(&empty, &f, &s);
        assert_eq!(
            format!("{:?}", outcome.state),
            "ShadowState { tracked_docks: 1, simulated_renames: 1 }"
        );
        assert_eq!(
            format!("{:?}", outcome.report),
            "ShadowReport { disposition: Simulated, docks_configured: 1, \
             docks_not_simulated: 0, renames_simulated: 1, renames_not_shadow: 0, \
             renames_in_window: 1, budget_remaining: 5 }"
        );
    }

    #[test]
    fn the_compact_rounding_is_simulated_like_the_exact_one() {
        let s = shadow(&[(KEY_DOCKS, "111=members:{n}"), (KEY_ROUNDING, "compact")]);
        let mut f = facts_at(NOW);
        f.member_total = Some(12_345);
        let outcome = simulate(&ShadowState::new(), &f, &s);
        assert_eq!(outcome.report.renames_simulated, 1);
        assert_eq!(outcome.state.tracked_docks(), 1);
    }

    #[test]
    fn extreme_inputs_never_panic() {
        let s = shadow(&[(
            KEY_DOCKS,
            "111=members:M {n}|222=countdown:1800000000:C {n}",
        )]);
        for now in [i64::MIN, i64::MAX, 0, -1, NOW] {
            let mut f = facts_at(now);
            f.member_total = Some(u64::MAX);
            f.human_total = None;
            let outcome = simulate(&ShadowState::new(), &f, &s);
            assert!(outcome.report.renames_simulated <= 2, "now {now}");
            assert!(outcome.report.budget_remaining <= 12, "now {now}");
        }
    }

    #[test]
    fn an_empty_configuration_simulates_nothing() {
        let s = shadow(&[]);
        let outcome = simulate(&ShadowState::new(), &facts_at(NOW), &s);
        assert_eq!(outcome.report.disposition, ShadowDisposition::Simulated);
        assert_eq!(outcome.report.docks_configured, 0);
        assert_eq!(outcome.report.renames_simulated, 0);
        assert_eq!(outcome.state.tracked_docks(), 0);
    }

    #[test]
    fn the_shadow_memory_stays_bounded() {
        // The limit is written out and not read from the constant of the policy.
        let s = shadow(&[(KEY_DOCKS, "111=members:M {n}")]);
        let mut state = ShadowState::new();
        for step in 0..1_000u64 {
            let mut f = facts_at(NOW + step as i64 * 1_000);
            f.member_total = Some(step);
            state = simulate(&state, &f, &s).state;
        }
        assert_eq!(state.tracked_docks(), 1);
        assert!(state.simulated_renames() <= 512);
    }

    /// Every field of the report of a shadow tick is pinned with a literal: the
    /// disposition, the three dock counts, the two rename counts, the window and
    /// the remaining budget. A count that drifts by one or a counter that is
    /// moved to another field must fail here.
    #[test]
    fn every_field_of_the_shadow_report_is_pinned() {
        let s = shadow(&[
            (
                KEY_DOCKS,
                "111=members:A {n}|222=humans:B {n}|333=members:C {n}",
            ),
            (KEY_MAX_RENAMES_PER_HOUR, "5"),
        ]);
        let outcome = simulate(&ShadowState::new(), &facts_at(NOW), &s);
        assert_eq!(
            outcome.report,
            ShadowReport {
                disposition: ShadowDisposition::Simulated,
                docks_configured: 3,
                docks_not_simulated: 0,
                renames_simulated: 3,
                renames_not_shadow: 0,
                renames_in_window: 3,
                budget_remaining: 2,
            }
        );
        // The same report with the count of one dock unreadable: that dock waits
        // for its turn, the other two are simulated.
        let mut f = facts_at(NOW);
        f.human_total = None;
        let outcome = simulate(&ShadowState::new(), &f, &s);
        assert_eq!(
            outcome.report,
            ShadowReport {
                disposition: ShadowDisposition::Simulated,
                docks_configured: 3,
                docks_not_simulated: 1,
                renames_simulated: 2,
                renames_not_shadow: 0,
                renames_in_window: 2,
                budget_remaining: 3,
            }
        );
        // The report of a tick that did not run carries no count at all.
        for (mode, disposition) in [
            ("off", ShadowDisposition::Off),
            ("live", ShadowDisposition::Live),
        ] {
            let s = settings(mode, &[(KEY_DOCKS, "111=members:A {n}")]);
            let outcome = simulate(&ShadowState::new(), &facts_at(NOW), &s);
            assert_eq!(
                outcome.report,
                ShadowReport {
                    disposition,
                    docks_configured: 0,
                    docks_not_simulated: 0,
                    renames_simulated: 0,
                    renames_not_shadow: 0,
                    renames_in_window: 0,
                    budget_remaining: 0,
                }
            );
        }
    }

    /// The adapter never records a live update: the marker of the policy decides
    /// whether an update is simulated, and the counter of the refused updates is
    /// counted apart. The marker is always set in the shadow mode, so the counter
    /// stays at zero - and it must stay a separate field.
    #[test]
    fn an_update_that_is_not_marked_as_shadow_is_never_recorded() {
        let s = shadow(&[(KEY_DOCKS, "111=members:A {n}")]);
        let outcome = simulate(&ShadowState::new(), &facts_at(NOW), &s);
        assert_eq!(outcome.report.renames_not_shadow, 0);
        assert_eq!(outcome.report.renames_simulated, 1);
        assert_eq!(outcome.state.simulated_renames(), 1);
        // The policy marks every update of a shadow tick as a shadow update, so
        // the two counts can never both be non-zero.
        assert!(!(outcome.report.renames_not_shadow > 0 && outcome.report.renames_simulated > 0));
    }
}
