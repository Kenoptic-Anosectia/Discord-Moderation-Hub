//! Report core; the dedicated entry owns scheduling and calls `stop` on shutdown.
#![allow(dead_code)] // Wired only by the dedicated-entry card.
use std::io::{self, Write};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
const DAY: u64 = 86_400;
pub const SINK_FAILURE_HEALTH_LINE: &str = "shadow_health code=report_sink_failed";
macro_rules! code_enum {
    ($name:ident; $($variant:ident => $code:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
        pub enum $name { $($variant),+ }
        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];
            pub const COUNT: usize = Self::ALL.len();
            pub fn code(self) -> &'static str { match self { $(Self::$variant => $code),+ } }
        }
    };
}
code_enum!(Feature;
    Logger => "logger", LogRouting => "log_routing", ExtendedLogs => "extended_logs",
    RetryOutbox => "retry_outbox", Flash => "flash", Safeword => "safeword",
    Welcome => "welcome", JoinRoles => "join_roles", ManagedRules => "managed_rules",
    Bump => "bump", ReactionRoles => "reaction_roles", ReactionRoleAdmin => "reaction_role_admin",
    AgeRoles => "age_roles", RoleAdmin => "role_admin", RoleMenus => "role_menus",
    StatDocks => "statdocks", VoiceRooms => "voice_rooms", VoiceControls => "voice_controls",
    Activity => "activity", Levels => "levels", RankLeaderboard => "rank_leaderboard",
    XpRetention => "xp_retention", Stats => "stats", StatsHistory => "stats_history",
    StatRoles => "statroles", Starboard => "starboard", Moderation => "moderation",
    ModTools => "mod_tools", WarnEscalation => "warn_escalation", Raid => "raid",
    JoinGate => "join_gate", Lockdown => "lockdown", Permissions => "permissions",
    RoleMemory => "role_memory", Verification => "verification", AltSignals => "alt_signals",
    ChallengeToken => "challenge_token", Suggestions => "suggestions", Tickets => "tickets",
    TicketRetention => "ticket_retention", DataRights => "data_rights", Preflight => "preflight",
    JobRunner => "job_runner", Honeypot => "honeypot",
);
code_enum!(Outcome; Would => "would", Skip => "skip", Refuse => "refuse", Error => "error");
// Lexical order is also the serialization order. `PolicySkip` stays the catch-all.
code_enum!(Reason;
    Allowed => "allowed", AlreadySeen => "already_seen", BelowThreshold => "below_threshold",
    BotAuthor => "bot_author",
    BudgetCapped => "budget_capped", CacheIncomplete => "cache_incomplete", Excluded => "excluded",
    Exempt => "exempt", FactsUnknown => "facts_unknown", NoAttachments => "no_attachments",
    NoMarker => "no_marker", NotListingBot => "not_listing_bot", ObserverFailed => "observer_failed",
    OtherChannel => "other_channel", PolicySkip => "policy_skip", Unchanged => "unchanged",
    WouldAct => "would_act", WouldCreate => "would_create", WouldGrant => "would_grant",
    WouldKick => "would_kick", WouldLog => "would_log", WouldPending => "would_pending",
    WouldPost => "would_post", WouldRename => "would_rename", WouldTimeout => "would_timeout",
);
code_enum!(RefuseCause; ConfigInvalid => "config_invalid", PreflightFailed => "preflight_failed", PrivacyScopeMissing => "privacy_scope_missing");
code_enum!(Coverage; Complete => "complete", Partial => "partial", Gap => "gap");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeatureState {
    Observing,
    Off,
    Unsupported,
    Refused(RefuseCause),
}
impl FeatureState {
    fn code(self) -> &'static str {
        match self {
            Self::Observing => "observing",
            Self::Off => "off",
            Self::Unsupported => "unsupported",
            Self::Refused(_) => "refused",
        }
    }
}
pub fn system_clock() -> (u64, u64) {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    let utc = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    (
        utc.as_secs(),
        EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64,
    )
}
pub fn stdout_sink(stderr: bool, line: &str) -> io::Result<()> {
    if stderr {
        writeln!(io::stderr().lock(), "{line}")
    } else {
        let mut out = io::stdout().lock();
        writeln!(out, "{line}")?;
        out.flush()
    }
}

type Clock = Box<dyn Fn() -> (u64, u64) + Send>;
type Sink = Box<dyn FnMut(bool, &str) -> io::Result<()> + Send>;
// seen, outcomes, reasons; every accepted decision increments all three.
type Counts = (u64, [u64; Outcome::COUNT], [u64; Reason::COUNT]);
const EMPTY: Counts = (0, [0; Outcome::COUNT], [0; Reason::COUNT]);
struct Inner {
    clock: Clock,
    sink: Sink,
    cadence_ms: u64,
    deadline: u64,
    last: (u64, u64),
    states: [FeatureState; Feature::COUNT],
    failed: [bool; Feature::COUNT],
    starts: [u64; 2], // interval, UTC-day segment
    coverage: [Coverage; 2],
    counts: [[Counts; Feature::COUNT]; 2],
    stopped: bool,
}
pub struct ShadowReport(Mutex<Inner>);
impl ShadowReport {
    /// Clock returns UTC seconds and monotonic milliseconds; ports must not panic or reenter.
    pub fn new(
        clock: impl Fn() -> (u64, u64) + Send + 'static,
        sink: impl FnMut(bool, &str) -> io::Result<()> + Send + 'static,
        secs: u64,
    ) -> Result<Self, &'static str> {
        if !(60..=3600).contains(&secs) {
            return Err("shadow_interval_invalid");
        }
        let last = clock();
        Ok(Self(Mutex::new(Inner {
            clock: Box::new(clock),
            sink: Box::new(sink),
            cadence_ms: secs * 1000,
            deadline: last.1.saturating_add(secs * 1000),
            last,
            states: [FeatureState::Off; Feature::COUNT],
            failed: [false; Feature::COUNT],
            starts: [last.0; 2],
            coverage: [Coverage::Complete, Coverage::Partial],
            counts: [[EMPTY; Feature::COUNT]; 2],
            stopped: false,
        })))
    }
    // Clock sampling, rotation and update are one operation, including at midnight.
    fn act(&self, f: impl FnOnce(&mut Inner)) -> bool {
        self.0.lock().is_ok_and(|mut g| {
            if g.stopped {
                return false;
            }
            g.advance();
            if !g.stopped {
                f(&mut g);
            }
            !g.stopped
        })
    }
    pub fn set_state(&self, feature: Feature, state: FeatureState) {
        self.act(|g| {
            let i = feature as usize;
            let previous = std::mem::replace(&mut g.states[i], state);
            if previous == state {
                return;
            }
            g.failed[i] = false;
            match (previous, state) {
                (_, FeatureState::Refused(cause)) => g.status(feature, cause.code()),
                (FeatureState::Refused(_), FeatureState::Observing) => {
                    g.status(feature, "recovered")
                }
                _ => (),
            }
        });
    }
    pub fn record(&self, feature: Feature, outcome: Outcome, reason: Reason) {
        self.act(|g| {
            let i = feature as usize;
            if g.states[i] != FeatureState::Observing {
                return;
            }
            // The day contains the interval. Drop an overflowing decision from both or neither.
            if g.counts[1][i].0 == u64::MAX {
                g.mark(Coverage::Partial);
                return;
            }
            for window in &mut g.counts {
                let (seen, outcomes, reasons) = &mut window[i];
                *seen += 1;
                outcomes[outcome as usize] += 1;
                reasons[reason as usize] += 1;
            }
            let failed = outcome == Outcome::Error;
            let cause = ["recovered", "observer_failed"][usize::from(failed)];
            if std::mem::replace(&mut g.failed[i], failed) != failed {
                g.status(feature, cause);
            }
        });
    }
    pub fn mark_gap(&self) {
        if let Ok(mut inner) = self.0.lock() {
            inner.mark(Coverage::Gap);
        }
    }
    /// False indicates the sink failed or the reporter already stopped.
    pub fn tick(&self) -> bool {
        self.act(|_| {})
    }
    pub fn stop(&self) {
        self.act(|g| {
            g.mark(Coverage::Partial);
            g.flush(0, g.last.0);
            g.flush(1, g.last.0);
            g.stopped = true;
        });
    }
}

impl Inner {
    fn mark(&mut self, coverage: Coverage) {
        self.coverage = self.coverage.map(|old| old.max(coverage));
    }
    fn advance(&mut self) {
        let (wall, mono) = (self.clock)();
        let (last_utc, last_mono) = self.last;
        let utc = wall.max(last_utc); // Don't reopen a closed UTC segment on rollback.
        let elapsed = mono.saturating_sub(last_mono);
        let due = mono >= self.deadline;
        let old_day = self.starts[1] / DAY;
        let skipped_day = utc / DAY > old_day + 1;
        let gap = skipped_day
            || wall < last_utc
            || mono < last_mono
            || (utc - last_utc).saturating_mul(1000).abs_diff(elapsed) > 1000
            || (due && mono - self.deadline >= self.cadence_ms);
        if gap {
            self.mark(Coverage::Gap);
        }
        if utc / DAY > old_day {
            let midnight = (old_day + 1) * DAY;
            self.flush(0, midnight);
            self.flush(1, midnight);
            self.starts = [if skipped_day { utc } else { midnight }; 2];
            self.coverage = [if gap {
                Coverage::Gap
            } else {
                Coverage::Complete
            }; 2];
        } else if due {
            self.flush(0, utc);
            self.starts[0] = utc;
            self.coverage[0] = Coverage::Complete;
        }
        if due {
            self.deadline =
                mono.saturating_add(self.cadence_ms - (mono - self.deadline) % self.cadence_ms);
        }
        self.last = (utc, mono);
    }
    fn status(&mut self, feature: Feature, cause: &'static str) {
        let (feature_code, state) = (feature.code(), self.states[feature as usize].code());
        self.emit(&format!(
            "shadow_state feature={feature_code} state={state} cause={cause}"
        ));
    }
    fn emit(&mut self, line: &str) {
        if !self.stopped && (self.sink)(false, line).is_err() {
            self.stopped = true;
            let _ = (self.sink)(true, SINK_FAILURE_HEALTH_LINE);
        }
    }
    fn flush(&mut self, index: usize, end: u64) {
        let start = fmt_ts(self.starts[index]);
        let end = fmt_ts(end);
        let date = start.split('T').next().unwrap_or_default();
        let coverage = self.coverage[index].code();
        let counts = std::mem::replace(&mut self.counts[index], [EMPTY; Feature::COUNT]);
        for (&feature, (seen, [would, skip, refuse, error], reasons)) in
            Feature::ALL.iter().zip(counts)
        {
            if self.stopped {
                break;
            }
            let reasons = Reason::ALL
                .iter()
                .zip(reasons)
                .filter(|(_, n)| *n != 0)
                .map(|(reason, n)| format!("{}:{n}", reason.code()))
                .collect::<Vec<_>>()
                .join(",");
            let state = self.states[feature as usize];
            let cause = match state {
                FeatureState::Refused(c) => format!(" cause={}", c.code()),
                _ => String::new(),
            };
            let (feature, state) = (feature.code(), state.code());
            let bounds = format!(" utc={start} end={end}");
            let (header, bounds) = if index == 0 {
                (format!("shadow_interval{bounds}"), String::new())
            } else {
                (format!("shadow_daily date={date}"), bounds)
            };
            self.emit(&format!("{header} feature={feature} state={state}{cause} seen={seen} would={would} skip={skip} refuse={refuse} error={error} reasons={} coverage={coverage}{bounds}", if reasons.is_empty() { "none" } else { &reasons }));
        }
    }
}
fn fmt_ts(secs: u64) -> String {
    // Gregorian calendar in March-based 400-year eras.
    let days = secs / DAY + 719_468;
    let (era, doe) = (days / 146_097, days % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let d = doy - (153 * mp + 2) / 5 + 1;
    let y = yoe + era * 400 + u64::from(m <= 2);
    let (h, min, s) = (secs % DAY / 3600, secs / 60 % 60, secs % 60);
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    use std::sync::Arc;
    type Log = Mutex<Vec<String>>;
    const MIDNIGHT: u64 = 1_700_006_400;
    const SENTINELS: &str = "SENTINEL_999 secret_tok /var/priv raw_err";
    #[derive(Default)]
    struct Fake {
        time: Mutex<(u64, u64)>,
        fail: AtomicBool,
        out: Log,
        err: Log,
    }
    impl Fake {
        fn advance(&self, secs: u64) {
            let mut time = self.time.lock().unwrap();
            *time = (time.0 + secs, time.1 + secs * 1000);
        }
        fn lines(&self) -> Vec<String> {
            self.out.lock().unwrap().clone()
        }
        fn sink(&self, err: bool, line: &str) -> io::Result<()> {
            if !err && self.fail.load(SeqCst) {
                return Err(io::Error::other(SENTINELS));
            }
            let log = if err { &self.err } else { &self.out };
            log.lock().unwrap().push(line.into());
            Ok(())
        }
    }
    fn mk(utc: u64, secs: u64) -> (ShadowReport, Arc<Fake>) {
        let fake = Arc::new(Fake {
            time: Mutex::new((utc, 1000)),
            ..Fake::default()
        });
        let (c, s) = (fake.clone(), fake.clone());
        let clock = move || *c.time.lock().unwrap();
        let sink = move |err, line: &str| s.sink(err, line);
        let report = ShadowReport::new(clock, sink, secs).unwrap();
        (report, fake)
    }
    fn chk(h: &Fake, prefix: &str, text: &str) {
        let matches = |x: &String| x.starts_with(prefix) && x.contains(text);
        let found = h.lines().iter().any(matches);
        assert!(found, "{prefix} :: {text}");
    }
    const IV: &str = "shadow_interval ";
    const D14: &str = "shadow_daily date=2023-11-14";
    const D15: &str = "shadow_daily date=2023-11-15";
    const LOGGER: Feature = Feature::Logger;
    #[test]
    fn deadlines_precede_new_decisions_and_ignore_early_ticks() {
        let (r, h) = mk(0, 60);
        r.set_state(LOGGER, FeatureState::Observing);
        let rec = || r.record(LOGGER, Outcome::Skip, Reason::Unchanged);
        rec();
        r.tick();
        assert!(h.lines().is_empty());
        h.advance(60);
        rec(); // This thread wins the lock before the ticker at the deadline.
        r.tick();
        let closed =
            "shadow_interval utc=1970-01-01T00:00:00Z end=1970-01-01T00:01:00Z feature=logger";
        chk(&h, closed, "seen=1");
        assert_eq!(h.lines().len(), Feature::COUNT);
        r.stop();
        let opened = "shadow_interval utc=1970-01-01T00:01:00Z";
        chk(&h, opened, "feature=logger state=observing seen=1");
        let day = "shadow_daily date=1970-01-01";
        chk(&h, day, "feature=logger state=observing seen=2");
    }

    #[test]
    fn missed_deadlines_and_clock_rollback_do_not_emit_catchup_rows() {
        let (r, h) = mk(0, 60);
        h.advance(120);
        r.tick();
        assert_eq!(h.lines().len(), Feature::COUNT);
        chk(&h, IV, "coverage=gap");
        *h.time.lock().unwrap() = (100, 122_000);
        r.stop();
        chk(&h, "shadow_daily date=1970-01-01", "coverage=gap");
    }

    #[test]
    fn stop_splits_at_midnight_and_restart_starts_a_new_segment() {
        let (r, h) = mk(MIDNIGHT - 1, 60);
        r.set_state(LOGGER, FeatureState::Observing);
        r.record(LOGGER, Outcome::Skip, Reason::Unchanged);
        h.advance(2);
        r.stop();
        let old = "shadow_daily date=2023-11-14 feature=logger";
        let new = "shadow_daily date=2023-11-15 feature=logger";
        chk(&h, old, "seen=1");
        chk(&h, new, "seen=0");
        chk(&h, new, "utc=2023-11-15T00:00:00Z end=2023-11-15T00:00:01Z");
        let (restarted, log) = mk(MIDNIGHT + 10, 60);
        restarted.stop();
        chk(
            &log,
            new,
            "utc=2023-11-15T00:00:10Z end=2023-11-15T00:00:10Z",
        );
        chk(&log, new, "coverage=partial");
    }

    #[test]
    fn idle_mixed_midnight_and_redaction() {
        use {Feature::*, FeatureState::*, Outcome::*, Reason::*};
        assert!(ShadowReport::new(system_clock, stdout_sink, 59).is_err());
        let (r, h) = mk(MIDNIGHT - 300, 900);
        r.set_state(StatDocks, Observing);
        r.set_state(Logger, Observing);
        r.set_state(VoiceRooms, Unsupported);
        r.set_state(Welcome, Refused(RefuseCause::PreflightFailed));
        r.record(Welcome, Error, ObserverFailed); // A startup refusal isn't an event.
        let rec = |o, n| r.record(StatDocks, o, n);
        rec(Would, WouldRename);
        rec(Would, WouldRename);
        rec(Skip, Unchanged);
        rec(Refuse, CacheIncomplete);
        rec(Error, ObserverFailed);
        h.advance(300);
        r.tick();
        for &f in Feature::ALL {
            let field = format!(" feature={} ", f.code());
            for prefix in [IV, D14] {
                let matches = |x: &&String| x.starts_with(prefix) && x.contains(&field);
                assert_eq!(h.lines().iter().filter(matches).count(), 1);
            }
        }
        let chk = |prefix, text| chk(&h, prefix, text);
        chk(IV, "feature=levels state=off seen=0");
        chk(IV, "feature=logger state=observing seen=0");
        chk(IV, "feature=voice_rooms state=unsupported seen=0");
        chk(IV, "state=refused cause=preflight_failed seen=0");
        let five = "statdocks state=observing seen=5 would=2 skip=1 refuse=1 error=1";
        chk(IV, five);
        let reasons = "reasons=cache_incomplete:1,observer_failed:1,unchanged:1,would_rename:2";
        chk(IV, reasons);
        h.advance(300);
        rec(Skip, Unchanged);
        r.stop();
        chk(D14, five);
        let one = "statdocks state=observing seen=1 would=0 skip=1 refuse=0 error=0";
        chk(D15, one);
        chk(D15, "reasons=unchanged:1 coverage=partial");
        for sentinel in SENTINELS.split_whitespace() {
            assert!(!h.lines().iter().any(|x| x.contains(sentinel)));
        }
    }

    #[test]
    fn gap_sink_failure_and_rollover_race() {
        let (r, h) = mk(1_700_000_000, 60);
        r.set_state(LOGGER, FeatureState::Observing);
        let record = || r.record(LOGGER, Outcome::Would, Reason::WouldAct);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| (0..25).for_each(|_| record()));
            }
            scope.spawn(|| {
                for _ in 0..5 {
                    h.advance(60);
                    r.tick();
                }
            });
        });
        r.mark_gap();
        h.advance(60);
        r.tick();
        chk(&h, IV, "coverage=gap");
        let lines = h.lines();
        let logger_row = |x: &&String| x.starts_with(IV) && x.contains("feature=logger ");
        let seen = |x: &String| {
            let (_, counts) = x.split_once("seen=").unwrap();
            counts.split_once(' ').unwrap().0.parse::<u64>().unwrap()
        };
        assert_eq!(lines.iter().filter(logger_row).map(seen).sum::<u64>(), 100);
        h.fail.store(true, SeqCst);
        let before = h.lines().len();
        h.advance(60);
        assert!(!r.tick());
        assert_eq!(*h.err.lock().unwrap(), [SINK_FAILURE_HEALTH_LINE]);
        h.fail.store(false, SeqCst);
        r.stop();
        assert!(!r.tick());
        assert_eq!(h.lines().len(), before);
        let all = h.lines().join("\n") + &h.err.lock().unwrap().join("\n");
        for sentinel in SENTINELS.split_whitespace() {
            assert!(!all.contains(sentinel));
        }
    }

    #[test]
    fn shadow_state_lines_cover_refusal_failure_and_recovery() {
        let (r, h) = mk(0, 60);
        r.set_state(LOGGER, FeatureState::Refused(RefuseCause::ConfigInvalid));
        r.set_state(LOGGER, FeatureState::Observing);
        r.record(LOGGER, Outcome::Error, Reason::ObserverFailed);
        r.record(LOGGER, Outcome::Error, Reason::ObserverFailed); // A repeat adds no line.
        r.record(LOGGER, Outcome::Skip, Reason::Unchanged);
        let expected = [
            "shadow_state feature=logger state=refused cause=config_invalid",
            "shadow_state feature=logger state=observing cause=recovered",
            "shadow_state feature=logger state=observing cause=observer_failed",
            "shadow_state feature=logger state=observing cause=recovered",
        ];
        assert_eq!(h.lines(), expected.map(String::from));
    }

    #[test]
    fn full_interval_row_reports_complete_coverage() {
        let (r, h) = mk(0, 60);
        r.set_state(LOGGER, FeatureState::Observing);
        r.record(LOGGER, Outcome::Skip, Reason::Unchanged);
        h.advance(60);
        r.tick();
        chk(&h, IV, "feature=logger state=observing seen=1");
        chk(&h, IV, "coverage=complete");
    }

    #[test]
    fn interval_setting_accepts_bounds_and_rejects_outside() {
        for secs in [60, 3600] {
            assert!(ShadowReport::new(system_clock, stdout_sink, secs).is_ok());
        }
        for secs in [59, 3601] {
            assert_eq!(
                ShadowReport::new(system_clock, stdout_sink, secs).err(),
                Some("shadow_interval_invalid")
            );
        }
    }

    // The serialization order: every code, lexically sorted. Existing codes never change.
    const REASON_CODES: [&str; 25] = [
        "allowed",
        "already_seen",
        "below_threshold",
        "bot_author",
        "budget_capped",
        "cache_incomplete",
        "excluded",
        "exempt",
        "facts_unknown",
        "no_attachments",
        "no_marker",
        "not_listing_bot",
        "observer_failed",
        "other_channel",
        "policy_skip",
        "unchanged",
        "would_act",
        "would_create",
        "would_grant",
        "would_kick",
        "would_log",
        "would_pending",
        "would_post",
        "would_rename",
        "would_timeout",
    ];
    fn reason(code: &str) -> Reason {
        let found = Reason::ALL.iter().find(|r| r.code() == code);
        *found.unwrap_or_else(|| panic!("missing reason code {code}"))
    }
    #[test]
    fn reason_codes_are_stable_unique_and_lexically_ordered() {
        let codes: Vec<&str> = Reason::ALL.iter().map(|r| r.code()).collect();
        let mut sorted = REASON_CODES;
        sorted.sort_unstable();
        assert_eq!(sorted, REASON_CODES, "the pinned list is lexical");
        assert_eq!(codes, REASON_CODES);
        assert_eq!(Reason::COUNT, REASON_CODES.len());
        assert!(Reason::ALL.windows(2).all(|w| w[0] < w[1]));
        for code in codes {
            assert!(code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
        }
    }

    #[test]
    fn finer_skip_reasons_serialize_in_order_on_one_bounded_line() {
        let (r, h) = mk(0, 60);
        r.set_state(LOGGER, FeatureState::Observing);
        for code in REASON_CODES {
            r.record(LOGGER, Outcome::Skip, reason(code));
        }
        h.advance(60);
        r.tick();
        let expected = REASON_CODES.map(|c| format!("{c}:1")).join(",");
        let row = "feature=logger state=observing seen=25 would=0 skip=25 refuse=0 error=0";
        chk(
            &h,
            IV,
            &format!("{row} reasons={expected} coverage=complete"),
        );
        // The widest counters still give one bounded line.
        let (r, h) = mk(0, 60);
        let refused = FeatureState::Refused(RefuseCause::PrivacyScopeMissing);
        r.set_state(Feature::Honeypot, refused);
        r.0.lock().unwrap().counts[0][Feature::Honeypot as usize].2 = [u64::MAX; Reason::COUNT];
        h.advance(60);
        r.tick();
        let lines = h.lines();
        let widest = lines
            .iter()
            .find(|x| x.starts_with(IV) && x.contains("feature=honeypot "))
            .unwrap();
        assert!(
            !widest.contains('\n') && widest.len() <= 1024,
            "{}",
            widest.len()
        );
        assert_eq!(
            widest.matches(":18446744073709551615").count(),
            Reason::COUNT
        );
    }

    #[test]
    fn day_counter_at_u64_max_drops_decision_and_marks_partial() {
        let (r, h) = mk(0, 60);
        r.set_state(LOGGER, FeatureState::Observing);
        r.record(LOGGER, Outcome::Skip, Reason::Unchanged);
        // Counting alone cannot overflow the day window; seed it to its limit.
        r.0.lock().unwrap().counts[1][LOGGER as usize].0 = u64::MAX;
        r.record(LOGGER, Outcome::Skip, Reason::Unchanged); // Dropped from both windows.
        h.advance(60);
        r.tick();
        chk(&h, IV, "feature=logger");
        chk(&h, IV, "seen=1");
        chk(&h, IV, "coverage=partial");
    }
}
