#![allow(dead_code)]
use std::io::Write;
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const DAY: u64 = 86_400;
pub const SINK_FAILURE_HEALTH_LINE: &str = "shadow_health code=report_sink_failed";

macro_rules! code_enum {
    ($n:ident, $k:expr; $($v:ident => $c:expr),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
        pub enum $n { $($v),+ }
        impl $n {
            pub const COUNT: usize = $k;
            pub const ALL: [Self; $k] = [$(Self::$v),+];
            pub fn code(self) -> &'static str { match self { $(Self::$v => $c),+ } }
        }
    };
}
code_enum!(Feature, 12; StatDocks => "statdocks", Logger => "logger", LogRouting => "log_routing", Welcome => "welcome", JoinRoles => "join_roles", VoiceRooms => "voice_rooms", Flash => "flash", Safeword => "safeword", ReactionRoles => "reaction_roles", Bump => "bump", Activity => "activity", Levels => "levels");
code_enum!(Outcome, 4; Would => "would", Skip => "skip", Refuse => "refuse", Error => "error");
code_enum!(Reason, 12; BudgetCapped => "budget_capped", CacheIncomplete => "cache_incomplete", ConfigRefused => "config_refused", Excluded => "excluded", FactsUnknown => "facts_unknown", ObserverFailed => "observer_failed", PolicySkip => "policy_skip", Unchanged => "unchanged", WouldAct => "would_act", WouldGrant => "would_grant", WouldPost => "would_post", WouldRename => "would_rename");
code_enum!(RefuseCause, 3; ConfigInvalid => "config_invalid", PreflightFailed => "preflight_failed", PrivacyScopeMissing => "privacy_scope_missing");
code_enum!(Coverage, 3; Complete => "complete", Partial => "partial", Gap => "gap");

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
    static E: OnceLock<Instant> = OnceLock::new();
    let u = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    (u, E.get_or_init(Instant::now).elapsed().as_millis() as u64)
}
pub fn stdout_sink(stderr: bool, l: &str) -> bool {
    if stderr {
        let _ = writeln!(std::io::stderr().lock(), "{l}");
        true
    } else {
        writeln!(std::io::stdout().lock(), "{l}").is_ok()
    }
}

type Counters = ([u64; 4], [u64; Reason::COUNT]);
type Clk = Box<dyn Fn() -> (u64, u64) + Send + Sync>;
type Snk = Box<dyn FnMut(bool, &str) -> bool + Send>;
struct Inner {
    clock: Clk,
    sink: Snk,
    secs: u64,
    st: [FeatureState; 12],
    wins: [[Counters; 12]; 2],
    iv: u64,
    dl: u64,
    day: u64,
    cov: [Coverage; 2],
    stop: bool,
}
pub struct ShadowReport(Mutex<Inner>);

impl ShadowReport {
    pub fn new(
        clock: impl Fn() -> (u64, u64) + Send + Sync + 'static,
        sink: impl FnMut(bool, &str) -> bool + Send + 'static,
        secs: u64,
    ) -> Result<Self, &'static str> {
        if !(60..=3600).contains(&secs) {
            return Err("shadow_interval_invalid");
        }
        let (u, m) = clock();
        Ok(Self(Mutex::new(Inner {
            clock: Box::new(clock),
            sink: Box::new(sink),
            secs,
            st: [FeatureState::Off; 12],
            wins: [[([0; 4], [0; 12]); 12]; 2],
            iv: u,
            dl: m.saturating_add(secs * 1000),
            day: u / DAY,
            cov: [Coverage::Complete, Coverage::Partial],
            stop: false,
        })))
    }
    fn act(&self, f: impl FnOnce(&mut Inner)) {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !g.stop {
            f(&mut g);
        }
    }
    pub fn set_state(&self, f: Feature, s: FeatureState) {
        self.act(|g| {
            let c = match (std::mem::replace(&mut g.st[f as usize], s), s) {
                (p, FeatureState::Refused(x)) if p != s => x.code(),
                (FeatureState::Refused(_), FeatureState::Observing) => "recovered",
                _ => return,
            };
            let (ts, fc, sc) = (fmt_ts((g.clock)().0), f.code(), s.code());
            emit(
                g,
                &format!("shadow_state utc={ts} feature={fc} state={sc} cause={c}"),
            );
        });
    }
    pub fn record(&self, f: Feature, o: Outcome, r: Reason) {
        self.act(|g| {
            check_day(g, (g.clock)().0);
            for w in 0..2 {
                let c = &mut g.wins[w][f as usize];
                for slot in [&mut c.0[o as usize], &mut c.1[r as usize]] {
                    if *slot == u64::MAX {
                        g.cov[w] = g.cov[w].max(Coverage::Partial);
                    } else {
                        *slot += 1;
                    }
                }
            }
        });
    }
    pub fn mark_gap(&self) {
        self.act(|g| g.cov = [Coverage::Gap; 2]);
    }
    pub fn tick(&self) {
        self.act(|g| {
            let (u, m) = (g.clock)();
            if m > g.dl.saturating_add(g.secs * 1000) {
                g.cov = [Coverage::Gap; 2];
            }
            if !check_day(g, u) {
                flush(g, 0, g.cov[0]);
                g.iv = u;
                g.cov[0] = Coverage::Complete;
            }
            g.dl = m.saturating_add(g.secs * 1000);
        });
    }
    pub fn stop(&self) {
        self.act(|g| {
            flush(g, 0, g.cov[0].max(Coverage::Partial));
            flush(g, 1, g.cov[1].max(Coverage::Partial));
            g.stop = true;
        });
    }
}
fn check_day(g: &mut Inner, u: u64) -> bool {
    if u < g.iv {
        g.cov = [Coverage::Gap; 2];
    }
    if u / DAY <= g.day {
        return false;
    }
    if u / DAY > g.day + 1 {
        g.cov[1] = Coverage::Gap;
    }
    flush(g, 0, g.cov[0]);
    flush(g, 1, g.cov[1]);
    g.day = u / DAY;
    g.cov = [Coverage::Complete; 2];
    g.iv = u;
    true
}
fn emit(g: &mut Inner, l: &str) {
    if !g.stop && !(g.sink)(false, l) {
        (g.sink)(true, SINK_FAILURE_HEALTH_LINE);
        g.stop = true;
    }
}
fn flush(g: &mut Inner, w: usize, cov: Coverage) {
    let ts = fmt_ts(if w == 0 { g.iv } else { g.day * DAY });
    let hdr = if w == 0 {
        format!("shadow_interval utc={ts}")
    } else {
        format!("shadow_daily date={}", &ts[..10])
    };
    for f in Feature::ALL {
        let (c, st) = (g.wins[w][f as usize], g.st[f as usize]);
        let seen = c.0.iter().fold(0u64, |a, &x| a.saturating_add(x));
        let rs: Vec<_> = Reason::ALL
            .into_iter()
            .filter(|r| c.1[*r as usize] > 0)
            .map(|r| format!("{}:{}", r.code(), c.1[r as usize]))
            .collect();
        let rs = if rs.is_empty() {
            "none".into()
        } else {
            rs.join(",")
        };
        let cause = if let (0, FeatureState::Refused(r)) = (w, st) {
            format!(" cause={}", r.code())
        } else {
            String::new()
        };
        let (fc, sc, cc, o) = (f.code(), st.code(), cov.code(), c.0);
        emit(g, &format!("{hdr} feature={fc} state={sc}{cause} seen={seen} would={} skip={} refuse={} error={} reasons={rs} coverage={cc}", o[0], o[1], o[2], o[3]));
    }
    g.wins[w] = [([0; 4], [0; 12]); 12];
}
fn fmt_ts(secs: u64) -> String {
    let z = (secs / DAY) as i64 + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097) as u64);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let (d, y, s) = (
        doy - (153 * mp + 2) / 5 + 1,
        yoe as i64 + era * 400 + i64::from(m <= 2),
        secs % DAY,
    );
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        s / 3600,
        (s % 3600) / 60,
        s % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
        Arc,
    };
    type Log = Mutex<Vec<String>>;
    type Fake = (AtomicU64, AtomicU64, AtomicBool, Log, Log);
    fn mk(u: u64, s: u64) -> (Arc<ShadowReport>, Arc<Fake>) {
        let h = Arc::new((
            AtomicU64::new(u),
            AtomicU64::new(1_000),
            AtomicBool::default(),
            Log::default(),
            Log::default(),
        ));
        let (c, k) = (Arc::clone(&h), Arc::clone(&h));
        let snk = move |e: bool, l: &str| {
            if !e && k.2.load(SeqCst) {
                return false;
            }
            (if e { &k.4 } else { &k.3 }).lock().unwrap().push(l.into());
            true
        };
        (
            Arc::new(
                ShadowReport::new(move || (c.0.load(SeqCst), c.1.load(SeqCst)), snk, s).unwrap(),
            ),
            h,
        )
    }
    fn chk(v: &Log, p: &str, c: &str) {
        assert!(
            v.lock()
                .unwrap()
                .iter()
                .any(|x| x.starts_with(p) && x.contains(c)),
            "{p} :: {c}"
        );
    }
    #[test]
    fn deadlines_precede_new_decisions_and_ignore_early_ticks() {
        let (r, h) = mk(0, 60);
        r.set_state(Feature::Logger, FeatureState::Observing);
        let record = || r.record(Feature::Logger, Outcome::Skip, Reason::Unchanged);
        record();
        r.tick();
        assert!(h.3.lock().unwrap().is_empty());
        h.0.store(60, SeqCst);
        h.1.store(61_000, SeqCst);
        record(); // This thread wins the lock before the ticker at the deadline.
        r.tick();
        chk(
            &h.3,
            "shadow_interval utc=1970-01-01T00:00:00Z end=1970-01-01T00:01:00Z feature=logger",
            "seen=1",
        );
        assert_eq!(h.3.lock().unwrap().len(), Feature::COUNT);
        r.stop();
        chk(
            &h.3,
            "shadow_interval utc=1970-01-01T00:01:00Z",
            "feature=logger state=observing seen=1",
        );
        chk(
            &h.3,
            "shadow_daily date=1970-01-01",
            "feature=logger state=observing seen=2",
        );
    }

    #[test]
    fn missed_deadlines_and_clock_rollback_do_not_emit_catchup_rows() {
        let (r, h) = mk(0, 60);
        h.0.store(120, SeqCst);
        h.1.store(121_000, SeqCst);
        r.tick();
        assert_eq!(h.3.lock().unwrap().len(), Feature::COUNT);
        chk(&h.3, "shadow_interval ", "coverage=gap");
        h.0.store(100, SeqCst);
        h.1.store(122_000, SeqCst);
        r.stop();
        chk(&h.3, "shadow_daily date=1970-01-01", "coverage=gap");
    }

    #[test]
    fn stop_splits_at_midnight_and_restart_starts_a_new_segment() {
        let midnight = 1_700_006_400;
        let (r, h) = mk(midnight - 1, 60);
        r.set_state(Feature::Logger, FeatureState::Observing);
        r.record(Feature::Logger, Outcome::Skip, Reason::Unchanged);
        h.0.store(midnight + 1, SeqCst);
        h.1.store(3_000, SeqCst);
        r.stop();
        chk(
            &h.3,
            "shadow_daily date=2023-11-14 feature=logger",
            "seen=1",
        );
        chk(
            &h.3,
            "shadow_daily date=2023-11-15 feature=logger",
            "seen=0",
        );
        chk(
            &h.3,
            "shadow_daily date=2023-11-15 feature=logger",
            "utc=2023-11-15T00:00:00Z end=2023-11-15T00:00:01Z",
        );
        let (restarted, log) = mk(midnight + 10, 60);
        restarted.stop();
        chk(
            &log.3,
            "shadow_daily date=2023-11-15 feature=logger",
            "utc=2023-11-15T00:00:10Z end=2023-11-15T00:00:10Z",
        );
        chk(
            &log.3,
            "shadow_daily date=2023-11-15 feature=logger",
            "coverage=partial",
        );
    }

    #[test]
    fn idle_mixed_midnight_and_redaction() {
        use {Feature::*, FeatureState::*, Outcome::*, Reason::*};
        assert!(ShadowReport::new(system_clock, stdout_sink, 59).is_err());
        let (r, h) = mk(1_700_006_100, 900);
        r.set_state(StatDocks, Observing);
        r.set_state(VoiceRooms, Unsupported);
        r.set_state(Welcome, Refused(RefuseCause::PreflightFailed));
        let rec = |o, n| r.record(StatDocks, o, n);
        rec(Would, WouldRename);
        rec(Would, WouldRename);
        rec(Skip, Unchanged);
        rec(Refuse, CacheIncomplete);
        rec(Error, ObserverFailed);
        r.tick();
        let i = "shadow_interval ";
        assert_eq!(
            h.3.lock()
                .unwrap()
                .iter()
                .filter(|x| x.starts_with(i))
                .count(),
            12
        );
        let c = |p, s| chk(&h.3, p, s);
        c(i, "feature=levels state=off seen=0");
        c(i, "feature=voice_rooms state=unsupported seen=0");
        let s1 = "statdocks state=observing seen=5 would=2 skip=1 refuse=1 error=1";
        c(i, s1);
        c(
            i,
            "reasons=cache_incomplete:1,observer_failed:1,unchanged:1,would_rename:2",
        );
        h.0.fetch_add(600, SeqCst);
        rec(Skip, Unchanged);
        r.stop();
        c("shadow_daily date=2023-11-14", s1);
        let d15 = "shadow_daily date=2023-11-15";
        c(
            d15,
            "statdocks state=observing seen=1 would=0 skip=1 refuse=0 error=0",
        );
        c(d15, "reasons=unchanged:1 coverage=partial");
        for sn in ["SENTINEL_999", "secret_tok", "/var/priv", "raw_err"] {
            assert!(!h.3.lock().unwrap().iter().any(|x| x.contains(sn)));
        }
    }
    #[test]
    fn gap_sink_failure_and_rollover_race() {
        use {Feature::Logger, Outcome::Would, Reason::WouldAct};
        let (r, h) = mk(1_700_000_000, 60);
        r.set_state(Logger, FeatureState::Observing);
        std::thread::scope(|sc| {
            for _ in 0..4 {
                sc.spawn(|| (0..25).for_each(|_| r.record(Logger, Would, WouldAct)));
            }
            sc.spawn(|| {
                for _ in 0..5 {
                    h.0.fetch_add(60, SeqCst);
                    h.1.fetch_add(60_000, SeqCst);
                    r.tick();
                }
            });
        });
        r.mark_gap();
        r.tick();
        chk(&h.3, "shadow_interval ", "coverage=gap");
        let sum: u64 =
            h.3.lock()
                .unwrap()
                .iter()
                .filter(|x| x.starts_with("shadow_interval ") && x.contains("feature=logger"))
                .filter_map(|x| {
                    x.split("seen=")
                        .nth(1)?
                        .split(' ')
                        .next()?
                        .parse::<u64>()
                        .ok()
                })
                .sum();
        assert_eq!(sum, 100);
        h.2.store(true, SeqCst);
        let before = h.3.lock().unwrap().len();
        r.stop();
        chk(&h.4, SINK_FAILURE_HEALTH_LINE, "");
        h.2.store(false, SeqCst);
        r.tick();
        assert_eq!(h.3.lock().unwrap().len(), before);
    }
}
