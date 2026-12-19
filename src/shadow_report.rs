#![allow(dead_code)]

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const SECS_PER_DAY: u64 = 86_400;
pub const SINK_FAILURE_HEALTH_LINE: &str = "shadow_health code=report_sink_failed";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Feature {
    StatDocks = 0,
    Logger = 1,
    LogRouting = 2,
    Welcome = 3,
    JoinRoles = 4,
    VoiceRooms = 5,
    Flash = 6,
    Safeword = 7,
    ReactionRoles = 8,
    Bump = 9,
    Activity = 10,
    Levels = 11,
}

impl Feature {
    pub const COUNT: usize = 12;
    pub const ALL: [Self; Self::COUNT] = [
        Self::StatDocks,
        Self::Logger,
        Self::LogRouting,
        Self::Welcome,
        Self::JoinRoles,
        Self::VoiceRooms,
        Self::Flash,
        Self::Safeword,
        Self::ReactionRoles,
        Self::Bump,
        Self::Activity,
        Self::Levels,
    ];
    pub fn code(self) -> &'static str {
        match self {
            Self::StatDocks => "statdocks",
            Self::Logger => "logger",
            Self::LogRouting => "log_routing",
            Self::Welcome => "welcome",
            Self::JoinRoles => "join_roles",
            Self::VoiceRooms => "voice_rooms",
            Self::Flash => "flash",
            Self::Safeword => "safeword",
            Self::ReactionRoles => "reaction_roles",
            Self::Bump => "bump",
            Self::Activity => "activity",
            Self::Levels => "levels",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Outcome {
    Would = 0,
    Skip = 1,
    Refuse = 2,
    Error = 3,
}
impl Outcome {
    pub const COUNT: usize = 4;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Reason {
    BudgetCapped = 0,
    CacheIncomplete = 1,
    ConfigRefused = 2,
    Excluded = 3,
    FactsUnknown = 4,
    ObserverFailed = 5,
    PolicySkip = 6,
    Unchanged = 7,
    WouldAct = 8,
    WouldCreate = 9,
    WouldGrant = 10,
    WouldPost = 11,
    WouldRename = 12,
}
impl Reason {
    pub const COUNT: usize = 13;
    pub fn code(self) -> &'static str {
        match self {
            Self::BudgetCapped => "budget_capped",
            Self::CacheIncomplete => "cache_incomplete",
            Self::ConfigRefused => "config_refused",
            Self::Excluded => "excluded",
            Self::FactsUnknown => "facts_unknown",
            Self::ObserverFailed => "observer_failed",
            Self::PolicySkip => "policy_skip",
            Self::Unchanged => "unchanged",
            Self::WouldAct => "would_act",
            Self::WouldCreate => "would_create",
            Self::WouldGrant => "would_grant",
            Self::WouldPost => "would_post",
            Self::WouldRename => "would_rename",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefuseCause {
    ConfigInvalid,
    PreflightFailed,
    PrivacyScopeMissing,
}
impl RefuseCause {
    pub fn code(self) -> &'static str {
        match self {
            Self::ConfigInvalid => "config_invalid",
            Self::PreflightFailed => "preflight_failed",
            Self::PrivacyScopeMissing => "privacy_scope_missing",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeatureState {
    Observing,
    Off,
    Unsupported,
    Refused(RefuseCause),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coverage {
    Complete,
    Partial,
    Gap,
}

pub trait Clock: Send + Sync {
    fn now_utc_secs(&self) -> u64;
    fn now_mono_millis(&self) -> u64;
}

pub struct SystemClock;
impl Clock for SystemClock {
    fn now_utc_secs(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }
    fn now_mono_millis(&self) -> u64 {
        0
    }
}

pub trait ReportSink: Send + Sync {
    fn emit_stdout(&mut self, line: &str) -> Result<(), ()>;
    fn emit_stderr(&mut self, line: &str);
}

pub struct StdoutSink;
impl ReportSink for StdoutSink {
    fn emit_stdout(&mut self, line: &str) -> Result<(), ()> {
        let mut out = std::io::stdout().lock();
        writeln!(out, "{line}").map_err(|_| ())
    }
    fn emit_stderr(&mut self, line: &str) {
        let _ = writeln!(std::io::stderr().lock(), "{line}");
    }
}

pub struct ShadowReport<C: Clock, S: ReportSink> {
    _clock: C,
    _sink: Mutex<S>,
}

impl<C: Clock, S: ReportSink> ShadowReport<C, S> {
    pub fn new(clock: C, sink: S, _interval_secs: u64) -> Result<Self, &'static str> {
        Ok(Self {
            _clock: clock,
            _sink: Mutex::new(sink),
        })
    }
    pub fn set_state(&self, _feature: Feature, _state: FeatureState) {}
    pub fn record(&self, _feature: Feature, _outcome: Outcome, _reason: Reason) {}
    pub fn mark_gap(&self) {}
    pub fn tick(&self) {}
    pub fn stop(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    struct FakeClock {
        utc: AtomicU64,
        mono: AtomicU64,
    }
    impl FakeClock {
        fn new(utc: u64, mono: u64) -> Self {
            Self {
                utc: AtomicU64::new(utc),
                mono: AtomicU64::new(mono),
            }
        }
        fn advance(&self, secs: u64) {
            self.utc.fetch_add(secs, Ordering::SeqCst);
            self.mono.fetch_add(secs * 1000, Ordering::SeqCst);
        }
    }
    impl Clock for FakeClock {
        fn now_utc_secs(&self) -> u64 {
            self.utc.load(Ordering::SeqCst)
        }
        fn now_mono_millis(&self) -> u64 {
            self.mono.load(Ordering::SeqCst)
        }
    }

    #[derive(Clone, Default)]
    struct RecordingSink {
        stdout: Arc<Mutex<Vec<String>>>,
        stderr: Arc<Mutex<Vec<String>>>,
        fail_stdout: Arc<AtomicBool>,
    }
    impl ReportSink for RecordingSink {
        fn emit_stdout(&mut self, line: &str) -> Result<(), ()> {
            if self.fail_stdout.load(Ordering::SeqCst) {
                return Err(());
            }
            self.stdout.lock().unwrap().push(line.to_string());
            Ok(())
        }
        fn emit_stderr(&mut self, line: &str) {
            self.stderr.lock().unwrap().push(line.to_string());
        }
    }

    #[test]
    fn idle_emits_one_row_per_feature() {
        let clock = FakeClock::new(1_700_000_000, 1_000);
        let sink = RecordingSink::default();
        let out = sink.stdout.clone();
        let rep = ShadowReport::new(clock, sink, 900).unwrap();
        rep.set_state(Feature::StatDocks, FeatureState::Observing);
        rep.set_state(Feature::Levels, FeatureState::Off);
        rep.set_state(Feature::Bump, FeatureState::Unsupported);
        rep.tick();
        let lines = out.lock().unwrap();
        let iv: Vec<&String> = lines
            .iter()
            .filter(|l| l.starts_with("shadow_interval "))
            .collect();
        assert_eq!(iv.len(), Feature::COUNT);
        assert!(iv
            .iter()
            .any(|l| l.contains("feature=statdocks state=observing seen=0")));
        assert!(iv
            .iter()
            .any(|l| l.contains("feature=levels state=off seen=0")));
        assert!(iv
            .iter()
            .any(|l| l.contains("feature=bump state=unsupported seen=0")));
    }

    #[test]
    fn mixed_codes_reconcile_with_seen_and_sorted_reasons() {
        let clock = FakeClock::new(1_700_000_000, 1_000);
        let sink = RecordingSink::default();
        let out = sink.stdout.clone();
        let rep = ShadowReport::new(clock, sink, 900).unwrap();
        rep.set_state(Feature::StatDocks, FeatureState::Observing);
        rep.record(Feature::StatDocks, Outcome::Would, Reason::WouldRename);
        rep.record(Feature::StatDocks, Outcome::Would, Reason::WouldRename);
        rep.record(Feature::StatDocks, Outcome::Skip, Reason::Unchanged);
        rep.record(Feature::StatDocks, Outcome::Refuse, Reason::CacheIncomplete);
        rep.record(Feature::StatDocks, Outcome::Error, Reason::ObserverFailed);
        rep.tick();
        let lines = out.lock().unwrap();
        let row = lines
            .iter()
            .find(|l| l.contains("shadow_interval ") && l.contains("feature=statdocks"))
            .unwrap();
        assert!(
            row.contains("seen=5 would=2 skip=1 refuse=1 error=1"),
            "{row}"
        );
        assert!(
            row.contains("reasons=cache_incomplete:1,observer_failed:1,unchanged:1,would_rename:2"),
            "{row}"
        );
    }

    #[test]
    fn midnight_splits_utc_day_rollup_and_stop_flushes_partial() {
        // 2023-11-14T23:55:00Z = 1_700_006_100
        let clock = FakeClock::new(1_700_006_100, 1_000);
        let sink = RecordingSink::default();
        let out = sink.stdout.clone();
        let rep = ShadowReport::new(clock, sink, 900).unwrap();
        rep.set_state(Feature::StatDocks, FeatureState::Observing);
        rep.record(Feature::StatDocks, Outcome::Would, Reason::WouldRename);
        rep._clock.advance(600); // crosses 00:00:00Z -> 2023-11-15T00:05:00Z
        rep.record(Feature::StatDocks, Outcome::Skip, Reason::Unchanged);
        rep.stop();
        let lines = out.lock().unwrap();
        assert!(lines.iter().any(|l| l
            .starts_with("shadow_daily date=2023-11-14 feature=statdocks")
            && l.contains("seen=1 would=1")));
        assert!(lines.iter().any(|l| l
            .starts_with("shadow_daily date=2023-11-15 feature=statdocks")
            && l.contains("seen=1 skip=1")
            && l.contains("coverage=partial")));
    }

    #[test]
    fn redaction_blocks_sentinels_and_sink_failure_stops() {
        let clock = FakeClock::new(1_700_000_000, 1_000);
        let sink = RecordingSink::default();
        let out = sink.stdout.clone();
        let err = sink.stderr.clone();
        let fail = sink.fail_stdout.clone();
        let rep = ShadowReport::new(clock, sink, 900).unwrap();
        let sentinels = [
            "SENTINEL_GUILD_999",
            "secret_tok",
            "/var/private/path",
            "raw_err_msg",
        ];
        rep.set_state(
            Feature::Welcome,
            FeatureState::Refused(RefuseCause::PreflightFailed),
        );
        rep.record(Feature::Welcome, Outcome::Error, Reason::ObserverFailed);
        rep.tick();
        for line in out.lock().unwrap().iter().chain(err.lock().unwrap().iter()) {
            for s in sentinels {
                assert!(!line.contains(s), "leaked {s} in {line}");
            }
        }
        let before = out.lock().unwrap().len();
        fail.store(true, Ordering::SeqCst);
        rep.tick();
        assert!(err
            .lock()
            .unwrap()
            .iter()
            .any(|l| l == SINK_FAILURE_HEALTH_LINE));
        fail.store(false, Ordering::SeqCst);
        rep.tick();
        assert_eq!(out.lock().unwrap().len(), before);
    }

    #[test]
    fn interval_rollover_race_preserves_exact_totals() {
        let clock = FakeClock::new(1_700_000_000, 1_000);
        let sink = RecordingSink::default();
        let out = sink.stdout.clone();
        let rep = Arc::new(ShadowReport::new(clock, sink, 60).unwrap());
        rep.set_state(Feature::Logger, FeatureState::Observing);
        std::thread::scope(|s| {
            for _ in 0..4 {
                let r = Arc::clone(&rep);
                s.spawn(move || {
                    for _ in 0..25 {
                        r.record(Feature::Logger, Outcome::Would, Reason::WouldAct);
                    }
                });
            }
            let r = Arc::clone(&rep);
            s.spawn(move || {
                for _ in 0..5 {
                    r._clock.advance(60);
                    r.tick();
                }
            });
        });
        rep.stop();
        let lines = out.lock().unwrap();
        let iv_sum: u64 = lines
            .iter()
            .filter(|l| l.starts_with("shadow_interval ") && l.contains("feature=logger"))
            .filter_map(|l| l.split_whitespace().find(|w| w.starts_with("seen=")))
            .map(|w| w.strip_prefix("seen=").unwrap().parse::<u64>().unwrap())
            .sum();
        assert_eq!(iv_sum, 100);
    }
}
