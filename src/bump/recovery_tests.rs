//! BUMP-B recovery and guard tests against the real `Runner` and `BumpRuntime`.

use super::*;
use crate::bump::runtime::{RearmOutcome, KIND_REMINDER};
use crate::features::{
    BumpPlan, Features, GuildFilter, JobStarter, Settings, StartRequest, StartedJobs,
};
use crate::jobs::queue::JobState;
use crate::jobs::runner::{Runner, RunnerConfig};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering::SeqCst};
use tokio::sync::watch;

const GUILD: u64 = 930_101;
const CHANNEL: u64 = 930_102;
const ROLE: u64 = 930_103;
const BOT: u64 = 930_104;
const STAFF: u64 = 930_105;
const ALERT: u64 = 930_106;
const MESSAGE: u64 = 930_107;
const MARKER: &str = "synthetic-success-marker";
const INTERVAL: i64 = 600;

struct TestTime {
    secs: watch::Sender<i64>,
    bump_freeze: std::sync::Mutex<Option<i64>>,
    skew_once: AtomicI64,
    db_path: std::sync::Mutex<Option<String>>,
    lock_reads_left: AtomicI64,
    last_lock_at: AtomicI64,
    locks_taken: AtomicUsize,
    /// Wall-clock delay after a helper lock is taken, before `now` returns.
    /// The unheld helper lock lasts a fixed 6s from that take, while the real
    /// connection gives up after 5s, so a delay here lets the write outlast
    /// the lock. Zero except where a test is reproducing that gap.
    stall_after_lock_ms: AtomicU64,
    /// Bump-clock reads. A busy mark fails before the staff alert reads the
    /// clock again, which is the second read of that claim.
    clock_reads: AtomicUsize,
    /// `clock_reads` when the latest helper lock was taken (before that read counts).
    reads_at_lock: AtomicUsize,
    /// When `hold` is set, a taken helper lock waits here instead of sleeping
    /// for 6s. The fixed sleep is what a late write can outlast.
    lock_gate: Arc<LockGate>,
    /// Real-time stalls for the next runner clock reads, taken one per read in
    /// order. Models a runner thread that is descheduled while it holds a claim.
    runner_stalls_ms: std::sync::Mutex<Vec<u64>>,
    /// One-shot real-time stall applied after the next `Rig::job` read, so the
    /// caller acts on a view that is stale by this long.
    stale_read_ms: AtomicU64,
}

struct LockGate {
    hold: AtomicBool,
    release: std::sync::Mutex<bool>,
    cv: std::sync::Condvar,
}

impl TestTime {
    fn new(start: i64) -> Arc<Self> {
        Arc::new(Self {
            secs: watch::channel(start).0,
            bump_freeze: std::sync::Mutex::new(None),
            skew_once: AtomicI64::new(0),
            db_path: std::sync::Mutex::new(None),
            lock_reads_left: AtomicI64::new(0),
            last_lock_at: AtomicI64::new(i64::MIN),
            locks_taken: AtomicUsize::new(0),
            stall_after_lock_ms: AtomicU64::new(0),
            clock_reads: AtomicUsize::new(0),
            reads_at_lock: AtomicUsize::new(0),
            lock_gate: Arc::new(LockGate {
                hold: AtomicBool::new(false),
                release: std::sync::Mutex::new(false),
                cv: std::sync::Condvar::new(),
            }),
            runner_stalls_ms: std::sync::Mutex::new(Vec::new()),
            stale_read_ms: AtomicU64::new(0),
        })
    }

    fn runner_secs(&self) -> i64 {
        *self.secs.borrow()
    }

    fn set(&self, v: i64) {
        self.secs.send_replace(v);
    }

    fn advance(&self, d: i64) {
        self.secs.send_modify(|v| *v += d);
    }

    fn bump_peek(&self) -> i64 {
        self.bump_freeze
            .lock()
            .unwrap()
            .unwrap_or_else(|| self.runner_secs())
    }

    fn maybe_lock(&self, runner: i64) -> bool {
        if self.lock_reads_left.load(SeqCst) <= 0 || self.last_lock_at.load(SeqCst) == runner {
            return false;
        }
        let Some(path) = self.db_path.lock().unwrap().clone() else {
            return false;
        };
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.busy_timeout(Duration::from_secs(10)).unwrap();
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        self.last_lock_at.store(runner, SeqCst);
        self.lock_reads_left.fetch_sub(1, SeqCst);
        // Before `locks_taken` moves, so a waiter that sees lock N sees its read count.
        self.reads_at_lock
            .store(self.clock_reads.load(SeqCst), SeqCst);
        self.locks_taken.fetch_add(1, SeqCst);
        let gate = Arc::clone(&self.lock_gate);
        let hold = gate.hold.load(SeqCst);
        if hold {
            // The previous held lock is gone (this one could not start before its
            // rollback), so the gate is closed again for this lock.
            *gate.release.lock().unwrap() = false;
        }
        std::thread::spawn(move || {
            if hold {
                let mut released = gate.release.lock().unwrap();
                while !*released {
                    released = gate.cv.wait(released).unwrap();
                }
            } else {
                std::thread::sleep(Duration::from_millis(6_000));
            }
            let _ = conn.execute_batch("ROLLBACK");
        });
        true
    }

    fn release_held_lock(&self) {
        let mut released = self.lock_gate.release.lock().unwrap();
        *released = true;
        self.lock_gate.cv.notify_all();
    }

    fn wait_until(&self, target: i64) -> BoxFuture<'_, ()> {
        let mut rx = self.secs.subscribe();
        Box::pin(async move {
            loop {
                if *rx.borrow_and_update() >= target {
                    return;
                }
                if rx.changed().await.is_err() {
                    return;
                }
            }
        })
    }
}

impl Clock for TestTime {
    fn now(&self) -> i64 {
        let runner = self.runner_secs();
        if self.maybe_lock(runner) {
            let stall = self.stall_after_lock_ms.load(SeqCst);
            if stall > 0 {
                std::thread::sleep(Duration::from_millis(stall));
            }
        }
        self.clock_reads.fetch_add(1, SeqCst);
        if let Some(v) = *self.bump_freeze.lock().unwrap() {
            return v;
        }
        runner - self.skew_once.swap(0, SeqCst)
    }
}

impl runner::Clock for TestTime {
    fn now(&self) -> i64 {
        let stall = {
            let mut stalls = self.runner_stalls_ms.lock().unwrap();
            if stalls.is_empty() {
                0
            } else {
                stalls.remove(0)
            }
        };
        if stall > 0 {
            std::thread::sleep(Duration::from_millis(stall));
        }
        self.runner_secs()
    }

    fn sleep(&self, d: Duration) -> BoxFuture<'_, ()> {
        let target = self.runner_secs() + i64::try_from(d.as_secs()).unwrap_or(i64::MAX).max(1);
        self.wait_until(target)
    }

    fn sleep_until(&self, deadline: i64) -> BoxFuture<'_, ()> {
        self.wait_until(deadline)
    }
}

struct FakeTimeStarter(Arc<TestTime>);

impl JobStarter for FakeTimeStarter {
    fn start(
        &self,
        db: tokio_rusqlite::Connection,
        registry: runner::Registry,
    ) -> BoxFuture<'_, Result<StartedJobs, runner::RunnerError>> {
        self.start_with_hook(db, registry, Box::pin(async {}))
    }

    fn start_with_hook<'a>(
        &'a self,
        db: tokio_rusqlite::Connection,
        registry: runner::Registry,
        before_claims: BoxFuture<'a, ()>,
    ) -> BoxFuture<'a, Result<StartedJobs, runner::RunnerError>> {
        Box::pin(async move {
            let runner = Runner::new(db, self.0.clone(), registry, RunnerConfig::DEFAULT)?;
            let wake = runner.wake_handle();
            let shutdown = runner.shutdown_handle();
            let started = runner.start().await?;
            before_claims.await;
            let task = tokio::spawn(started.run());
            Ok(StartedJobs {
                counts: crate::features::ReportCounts::default(),
                wake: Arc::new(move || wake.wake()),
                shutdown: Arc::new(move || shutdown.trigger()),
                finished: Box::pin(async move {
                    let _ = task.await;
                }),
            })
        })
    }
}

struct Sent {
    reminder: Reminder,
    bump_now: i64,
}

struct Outbox {
    time: Arc<TestTime>,
    fail_send: AtomicBool,
    reminders: std::sync::Mutex<Vec<Sent>>,
    alerts: std::sync::Mutex<Vec<String>>,
    fallback_alerts: Arc<std::sync::Mutex<Vec<String>>>,
}

impl ReminderChannel for Arc<Outbox> {
    fn send(&self, reminder: &Reminder) -> BoxFuture<'_, Result<(), RuntimeError>> {
        let fail = self.fail_send.load(SeqCst);
        let sent = Sent {
            reminder: reminder.clone(),
            bump_now: self.time.bump_peek(),
        };
        Box::pin(async move {
            if fail {
                return Err(RuntimeError::SendFailed);
            }
            self.reminders.lock().unwrap().push(sent);
            Ok(())
        })
    }
}

impl AlertPost for Arc<Outbox> {
    fn post(&self, _channel: u64, text: &str) {
        self.alerts.lock().unwrap().push(text.into());
    }
}

struct BumpStateRow {
    reminded: i64,
}

struct Rig {
    dir: PathBuf,
    settings: Settings,
    time: Arc<TestTime>,
    outbox: Arc<Outbox>,
    t0: i64,
}

impl Rig {
    fn new_with_alert_channel(alert_channel: Option<u64>) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join("skynet-bump-recovery-tests");
        std::fs::create_dir_all(&root).unwrap();
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = loop {
            let candidate = root.join(format!(
                "{}-{nonce}-{}",
                std::process::id(),
                NEXT.fetch_add(1, SeqCst)
            ));
            match std::fs::create_dir(&candidate) {
                Ok(()) => break candidate,
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("could not create bump recovery test dir: {err}"),
            }
        };
        let path: String = dir.join("core.sqlite").to_str().unwrap().into();
        let t0 = 1_796_000_000;
        let time = TestTime::new(t0);
        *time.db_path.lock().unwrap() = Some(path.clone());
        let settings = Settings {
            guild: GuildFilter::Any,
            core_db_path: Some(path),
            reserved_db_paths: Vec::new(),
            staff_alert_channel: alert_channel,
            protected_role_count: 0,
            log_excluded_channels: 0,
            log_excluded_categories: 0,
            migration: crate::features::MigrationSnapshot::absent(),
        };
        let outbox = Arc::new(Outbox {
            time: time.clone(),
            fail_send: AtomicBool::new(false),
            reminders: Default::default(),
            alerts: Default::default(),
            fallback_alerts: Default::default(),
        });
        Self {
            dir,
            settings,
            time,
            outbox,
            t0,
        }
    }

    fn new() -> Self {
        Self::new_with_alert_channel(Some(ALERT))
    }

    fn runtime(&self) -> Arc<BumpRuntime> {
        let settings = crate::bump::config::bump_settings(
            |key| match key {
                "BUMP_MODE" => Some("live".into()),
                "BUMP_CHANNEL_ID" => Some(CHANNEL.to_string()),
                "BUMP_ROLE_ID" => Some(ROLE.to_string()),
                "BUMP_BOT_ID" => Some(BOT.to_string()),
                "BUMP_INTERVAL_SECS" => Some(INTERVAL.to_string()),
                "BUMP_SUCCESS_MARKER" => Some(MARKER.into()),
                _ => None,
            },
            Some(GUILD),
        );
        BumpRuntime::new(
            BumpPlan {
                settings,
                staff_role: Some(STAFF),
            },
            StoreSpec {
                path: self.settings.core_db_path.clone(),
                reserved: Vec::new(),
            },
            self.settings.staff_alert_channel,
            Ports {
                channel: Box::new(self.outbox.clone()),
                clock: self.time.clone(),
                alerts: Box::new(self.outbox.clone()),
                fallback_alerts: Some(self.outbox.fallback_alerts.clone()),
            },
        )
        .unwrap()
    }

    async fn start(&self, runtime: &Arc<BumpRuntime>) -> Features<(), ()> {
        Features::start(
            StartRequest {
                features: vec![Box::new(BumpHook::new(runtime.clone()))],
                settings: &self.settings,
            },
            &FakeTimeStarter(self.time.clone()),
        )
        .await
    }

    fn inspect(&self) -> rusqlite::Connection {
        let c = rusqlite::Connection::open_with_flags(
            self.settings.core_db_path.as_deref().unwrap(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )
        .unwrap();
        c.busy_timeout(Duration::from_secs(10)).unwrap();
        c
    }

    fn can_write_lock(&self) -> bool {
        let c = rusqlite::Connection::open_with_flags(
            self.settings.core_db_path.as_deref().unwrap(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )
        .unwrap();
        c.busy_timeout(Duration::ZERO).unwrap();
        if c.execute_batch("BEGIN IMMEDIATE").is_ok() {
            let _ = c.execute_batch("ROLLBACK");
            true
        } else {
            false
        }
    }

    fn jobs(&self) -> Vec<queue::JobView> {
        let c = self.inspect();
        let mut stmt = c.prepare("SELECT id FROM jobs ORDER BY id").unwrap();
        let ids: Vec<i64> = stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        ids.into_iter()
            .map(|id| {
                queue::get(&c, id)
                    .unwrap()
                    .expect("listed job id must exist")
            })
            .collect()
    }

    fn job(&self, id: i64) -> Option<queue::JobView> {
        let view = queue::get(&self.inspect(), id).unwrap();
        let stale = self.time.stale_read_ms.swap(0, SeqCst);
        if stale > 0 {
            std::thread::sleep(Duration::from_millis(stale));
        }
        view
    }

    fn row(&self) -> Option<BumpStateRow> {
        self.inspect()
            .query_row("SELECT reminded FROM bump_state", [], |r| {
                Ok(BumpStateRow {
                    reminded: r.get(0)?,
                })
            })
            .ok()
    }

    fn sent(&self) -> Vec<(String, i64)> {
        self.outbox
            .reminders
            .lock()
            .unwrap()
            .iter()
            .map(|s| (s.reminder.content.clone(), s.bump_now))
            .collect()
    }

    fn alerts(&self) -> Vec<String> {
        self.outbox.alerts.lock().unwrap().clone()
    }

    fn fallback_alerts(&self) -> Vec<String> {
        self.outbox.fallback_alerts.lock().unwrap().clone()
    }

    fn has_alert(&self, code: &str) -> bool {
        self.alerts().iter().any(|a| a.contains(code))
    }

    async fn pump(&self, runtime: &Arc<BumpRuntime>, steps: usize, step: i64) {
        for _ in 0..steps {
            self.time.advance(step);
            runtime.retry_signal.notify_one();
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }

    async fn settle(&self, id: i64) {
        let settled = wait_for(
            || {
                self.job(id)
                    .is_some_and(|j| j.attempts >= 1 && j.state != JobState::Running)
            },
            25,
        )
        .await;
        assert!(
            settled,
            "timed out waiting for job {id} acknowledgement: {:?}",
            self.job(id)
        );
    }

    /// Keep the helper lock until the busy mark has failed.
    ///
    /// `nth_lock` is the 1-based helper lock of the claim being held. The claim
    /// reads the bump clock (taking the lock), then marks. The staff alert after
    /// `storage_busy` reads it again, still before the runner records the retry,
    /// so that second read is the observable event "the mark has failed".
    /// Releasing on it lets the acknowledgement land, and the caller must not
    /// advance the fake clock until it has observed `Pending`.
    async fn hold_lock_until_busy_mark_fails(&self, nth_lock: usize) {
        assert!(
            wait_for(|| self.time.locks_taken.load(SeqCst) >= nth_lock, 25).await,
            "handler did not take busy lock {nth_lock}"
        );
        let failed = wait_for(
            || self.time.clock_reads.load(SeqCst) >= self.time.reads_at_lock.load(SeqCst) + 2,
            20,
        )
        .await;
        assert!(
            failed,
            "busy mark did not fail while lock {nth_lock} was held; reads={}",
            self.time.clock_reads.load(SeqCst)
        );
        self.time.release_held_lock();
    }

    /// Drive `id` to a terminal state, one claim per round.
    ///
    /// Round N waits until claim N has been acknowledged (`attempts >= N` and
    /// not running, judged from a single read), and only then advances the fake
    /// clock past the retry delay. "Not running" alone is not enough: a job
    /// that has not been claimed yet is not running either, and a clock moved
    /// while a claim is in flight is what that claim's acknowledgement is
    /// stamped with, so its retry would not be due.
    async fn drive_to_terminal(&self, runtime: &Arc<BumpRuntime>, id: i64, max_rounds: usize) {
        for claim in 1..=max_rounds {
            if self.time.lock_gate.hold.load(SeqCst) {
                self.hold_lock_until_busy_mark_fails(claim).await;
            }
            let wanted = i64::try_from(claim).unwrap();
            let mut seen = None;
            let acked = wait_for(
                || {
                    seen = self
                        .job(id)
                        .filter(|j| j.attempts >= wanted && j.state != JobState::Running);
                    seen.is_some()
                },
                25,
            )
            .await;
            assert!(
                acked,
                "timed out waiting for claim {claim} of job {id} to be acknowledged: {:?} runner={}",
                self.job(id),
                self.time.runner_secs()
            );
            let Some(current) = seen else {
                panic!("job {id} disappeared before reaching terminal");
            };
            if current.state.is_terminal() {
                return;
            }
            assert_ne!(
                self.job(id).map(|j| j.state),
                Some(JobState::Running),
                "the fake clock must not move while claim {claim} of job {id} is in flight"
            );
            self.time.advance(300);
            runtime.retry_signal.notify_one();
        }
        panic!(
            "job {id} did not reach terminal within {max_rounds} rounds: {:?}",
            self.job(id)
        );
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn confirmation(id: u64) -> s::FullEvent {
    let mut message = s::Message::default();
    message.id = s::MessageId::new(id);
    message.channel_id = s::ChannelId::new(CHANNEL);
    message.guild_id = Some(s::GuildId::new(GUILD));
    message.author.id = s::UserId::new(BOT);
    message.author.bot = true;
    let mut embed = s::Embed::default();
    embed.description = Some(MARKER.into());
    message.embeds.push(embed);
    s::FullEvent::Message {
        new_message: message,
    }
}

async fn staff_reset(runtime: &Arc<BumpRuntime>) -> String {
    reply(
        Some(runtime),
        Some(GUILD),
        &[s::RoleId::new(STAFF)],
        Call::Reset,
    )
    .await
}

async fn wait_for(mut pred: impl FnMut() -> bool, secs: u64) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(secs);
    while std::time::Instant::now() < deadline {
        if pred() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    pred()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r1_busy_mark_is_retried_by_the_runner_and_posts_once() {
    let rig = Rig::new();
    let runtime = rig.runtime();
    let registry = rig.start(&runtime).await;
    registry.dispatch(&(), &confirmation(MESSAGE), &()).await;
    let due = rig.t0 + INTERVAL;
    let initial_jobs = rig.jobs();
    assert_eq!(
        initial_jobs.len(),
        1,
        "precondition: one wake-up for cycle 1"
    );
    let job_id = initial_jobs[0].id;

    // Longer than the 1s margin between the 6s helper lock and the 5s busy
    // timeout. The hold below keeps the lock across this gap; without it the
    // late write commits and the claim is Done.
    rig.time.stall_after_lock_ms.store(4_500, SeqCst);
    rig.time.lock_gate.hold.store(true, SeqCst);
    rig.time.lock_reads_left.store(1, SeqCst);
    rig.time.set(due);
    rig.hold_lock_until_busy_mark_fails(1).await;
    rig.settle(job_id).await;
    let after_first = rig.jobs();
    assert_eq!(after_first.len(), 1);
    assert_eq!(after_first[0].id, job_id);
    assert_eq!(
        after_first[0].state,
        JobState::Pending,
        "busy claim must stay pending until the clock advances; job={:?} reminded={:?} sent={}",
        after_first[0],
        rig.row().map(|row| row.reminded),
        rig.sent().len()
    );
    assert_eq!(after_first[0].attempts, 1);
    assert_eq!(
        after_first[0].last_error_code.as_deref(),
        Some("storage_busy")
    );
    assert_eq!(
        after_first[0].due_at,
        due + queue::RetryPolicy::DEFAULT.backoff_secs(1)
    );

    rig.time.set(after_first[0].due_at);
    assert!(
        wait_for(
            || rig.job(job_id).is_some_and(|j| j.state == JobState::Done),
            10
        )
        .await,
        "job did not complete on retry"
    );
    let jobs = rig.jobs();
    let sent = rig.sent();
    registry.stop().await;
    assert_eq!(
        sent.len(),
        1,
        "exactly one reminder must be sent (no restart)"
    );
    assert!(sent[0].1 >= due, "never before the due time");
    assert_eq!(
        jobs.len(),
        1,
        "exactly one wake-up row: the same job is retried"
    );
    assert_eq!(jobs[0].id, job_id);
    assert_eq!(jobs[0].state, JobState::Done);
    assert_eq!(
        jobs[0].attempts, 2,
        "two claims: the busy one and the retry"
    );
    assert_eq!(
        rig.row().unwrap().reminded,
        1,
        "the cycle is marked (persisted)"
    );
    assert!(
        !rig.has_alert("bump_reminder_retry_exhausted"),
        "Done with previous_error is not exhaustion"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r6_an_early_wake_is_retried_through_the_runner_and_posts_once() {
    let rig = Rig::new();
    let runtime = rig.runtime();
    let registry = rig.start(&runtime).await;
    registry.dispatch(&(), &confirmation(MESSAGE), &()).await;
    let due = rig.t0 + INTERVAL;
    let job_id = rig.jobs()[0].id;

    rig.time.skew_once.store(1, SeqCst);
    rig.time.set(due);
    assert!(
        wait_for(|| rig.time.skew_once.load(SeqCst) == 0, 10).await,
        "handler did not run"
    );
    rig.settle(job_id).await;
    let after_first = rig.jobs();
    let sent_after_first = rig.sent().len();
    assert_eq!(sent_after_first, 0, "no post on the early read");
    assert_eq!(after_first.len(), 1);
    assert_eq!(after_first[0].id, job_id);
    assert_eq!(after_first[0].state, JobState::Pending);
    assert_eq!(after_first[0].attempts, 1);
    assert_eq!(
        after_first[0].last_error_code.as_deref(),
        Some("not_yet_due")
    );
    assert_eq!(
        after_first[0].due_at,
        due + queue::RetryPolicy::DEFAULT.backoff_secs(1),
        "ordinary early skew honors default backoff"
    );

    rig.time.set(after_first[0].due_at);
    assert!(
        wait_for(
            || rig.job(job_id).is_some_and(|j| j.state == JobState::Done),
            10
        )
        .await,
        "job did not complete on retry"
    );
    let jobs = rig.jobs();
    let sent = rig.sent();
    registry.stop().await;
    assert_eq!(sent.len(), 1, "exactly one reminder after the retry claim");
    assert!(sent[0].1 >= due, "posted at or after due by the bump clock");
    assert_eq!(
        jobs.len(),
        1,
        "the same job is retried; no second wake-up row"
    );
    assert_eq!(jobs[0].state, JobState::Done);
    assert_eq!(jobs[0].attempts, 2, "done after exactly two claims");
    assert!(
        jobs[0].due_at >= due,
        "the retry claim was due at or after `due`"
    );
    assert!(
        !rig.has_alert("not_yet_due"),
        "an early wake is not a staff alert"
    );
    assert!(
        !rig.has_alert("bump_reminder_retry_exhausted"),
        "Done with previous_error is not exhaustion"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r6b_large_early_skew_honors_min_delay_over_default_backoff() {
    let rig = Rig::new();
    let runtime = rig.runtime();
    let registry = rig.start(&runtime).await;
    registry.dispatch(&(), &confirmation(MESSAGE), &()).await;
    let due = rig.t0 + INTERVAL;
    let job_id = rig.jobs()[0].id;
    let large_skew = queue::RetryPolicy::DEFAULT.backoff_secs(1) + 90;

    rig.time.skew_once.store(large_skew, SeqCst);
    rig.time.set(due);
    assert!(
        wait_for(|| rig.time.skew_once.load(SeqCst) == 0, 10).await,
        "handler did not run"
    );
    rig.settle(job_id).await;
    let after_first = rig.jobs();
    assert_eq!(after_first[0].state, JobState::Pending);
    assert_eq!(
        after_first[0].last_error_code.as_deref(),
        Some("not_yet_due")
    );
    assert_eq!(
        after_first[0].due_at,
        due + large_skew,
        "large early skew must honor min_delay_secs over default backoff"
    );

    rig.time.set(due + large_skew - 1);
    rig.pump(&runtime, 2, 0).await;
    assert_eq!(rig.job(job_id).unwrap().state, JobState::Pending);
    assert_eq!(rig.sent().len(), 0);

    rig.time.set(due + large_skew);
    assert!(
        wait_for(
            || rig.job(job_id).is_some_and(|j| j.state == JobState::Done),
            10
        )
        .await,
        "job did not complete at min_delay_secs"
    );
    registry.stop().await;
    assert_eq!(rig.sent().len(), 1);
    assert_eq!(rig.job(job_id).unwrap().attempts, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r6c_mixed_early_and_busy_failures_share_one_claim_budget() {
    let rig = Rig::new();
    let runtime = rig.runtime();
    let registry = rig.start(&runtime).await;
    registry.dispatch(&(), &confirmation(MESSAGE), &()).await;
    let due = rig.t0 + INTERVAL;
    let job_id = rig.jobs()[0].id;

    rig.time.skew_once.store(1, SeqCst);
    rig.time.set(due);
    assert!(
        wait_for(|| rig.time.skew_once.load(SeqCst) == 0, 10).await,
        "first claim did not run"
    );
    rig.settle(job_id).await;
    let after_first = rig.job(job_id).unwrap();
    assert_eq!(after_first.attempts, 1);
    assert_eq!(after_first.last_error_code.as_deref(), Some("not_yet_due"));

    rig.time.stall_after_lock_ms.store(4_500, SeqCst);
    rig.time.lock_gate.hold.store(true, SeqCst);
    rig.time.lock_reads_left.store(1, SeqCst);
    rig.time.set(after_first.due_at);
    rig.hold_lock_until_busy_mark_fails(1).await;
    rig.settle(job_id).await;
    let after_second = rig.job(job_id).unwrap();
    assert_eq!(
        after_second.attempts,
        2,
        "job={:?} reminded={:?} sent={}",
        after_second,
        rig.row().map(|row| row.reminded),
        rig.sent().len()
    );
    assert_eq!(
        after_second.state,
        JobState::Pending,
        "busy claim must stay pending until the clock advances; job={:?} reminded={:?} sent={}",
        after_second,
        rig.row().map(|row| row.reminded),
        rig.sent().len()
    );
    assert_eq!(
        after_second.last_error_code.as_deref(),
        Some("storage_busy")
    );

    rig.time.set(after_second.due_at);
    assert!(
        wait_for(
            || rig.job(job_id).is_some_and(|j| j.state == JobState::Done),
            10
        )
        .await,
        "third claim did not complete"
    );
    registry.stop().await;
    assert_eq!(rig.jobs().len(), 1);
    assert_eq!(rig.job(job_id).unwrap().attempts, 3);
    assert_eq!(rig.sent().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r7_a_stale_retried_wake_does_not_post_a_duplicate() {
    let rig = Rig::new();
    let runtime = rig.runtime();
    let registry = rig.start(&runtime).await;
    registry.dispatch(&(), &confirmation(MESSAGE), &()).await;
    let due = rig.t0 + INTERVAL;
    let job1_id = rig.jobs()[0].id;

    rig.time.skew_once.store(1, SeqCst);
    rig.time.set(due);
    assert!(
        wait_for(|| rig.time.skew_once.load(SeqCst) == 0, 10).await,
        "handler did not run"
    );
    rig.settle(job1_id).await;
    let after_first = rig.job(job1_id).unwrap();
    assert_eq!(after_first.state, JobState::Pending);
    assert_eq!(after_first.attempts, 1);
    assert_eq!(after_first.last_error_code.as_deref(), Some("not_yet_due"));

    let _reply = staff_reset(&runtime).await;
    let jobs_after_reset = rig.jobs();
    assert_eq!(jobs_after_reset.len(), 2);
    let job2_id = jobs_after_reset[1].id;

    rig.time.set(after_first.due_at);
    assert!(
        wait_for(
            || rig.job(job1_id).is_some_and(|j| j.state == JobState::Done),
            10
        )
        .await,
        "old job did not complete on second claim"
    );
    assert_eq!(rig.job(job1_id).unwrap().attempts, 2);
    assert_eq!(rig.sent().len(), 0, "stale old job must not post");

    rig.time.set(jobs_after_reset[1].due_at);
    assert!(
        wait_for(
            || rig.job(job2_id).is_some_and(|j| j.state == JobState::Done),
            10
        )
        .await,
        "cycle 2 job did not complete"
    );
    let sent = rig.sent();
    registry.stop().await;
    assert_eq!(sent.len(), 1, "one reminder");
    assert!(
        sent[0].0.contains("(cycle 2)"),
        "for the current cycle only"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r8_an_early_wake_stops_at_the_attempt_limit() {
    let rig = Rig::new();
    let runtime = rig.runtime();
    let registry = rig.start(&runtime).await;
    registry.dispatch(&(), &confirmation(MESSAGE), &()).await;
    let due = rig.t0 + INTERVAL;
    let job_id = rig.jobs()[0].id;

    *rig.time.bump_freeze.lock().unwrap() = Some(due - 1);
    rig.time.set(due);
    rig.drive_to_terminal(&runtime, job_id, 8).await;
    assert!(
        wait_for(|| rig.has_alert("bump_reminder_retry_exhausted"), 5).await,
        "exhaustion alert not delivered"
    );

    let jobs = rig.jobs();
    let row = rig.row();
    let alerts = rig.alerts();
    let sent_at_limit = rig.sent().len();
    assert_eq!(jobs.len(), 1, "no automatic replacement generation");
    assert_eq!(jobs[0].state, JobState::Failed);
    assert_eq!(
        jobs[0].attempts,
        i64::from(queue::RetryPolicy::DEFAULT.max_attempts)
    );
    assert_eq!(jobs[0].last_error_code.as_deref(), Some("not_yet_due"));
    assert_eq!(sent_at_limit, 0, "no post before due");
    assert_eq!(
        alerts
            .iter()
            .filter(|a| a.contains("bump_reminder_retry_exhausted"))
            .count(),
        1,
        "one best-effort staff alert"
    );
    assert!(!rig.has_alert("not_yet_due"));
    assert_eq!(row.unwrap().reminded, 0, "the debt stays in the row");

    *rig.time.bump_freeze.lock().unwrap() = None;
    let rearm = runtime
        .operate(Action::Rearm, |rt, now| rt.rearm(now))
        .await;
    assert_eq!(rearm, Ok(RearmOutcome::Scheduled));
    let jobs_after_rearm = rig.jobs();
    assert_eq!(
        jobs_after_rearm.len(),
        2,
        "one fresh generation for same cycle"
    );
    let job2_id = jobs_after_rearm[1].id;
    rig.time.set(jobs_after_rearm[1].due_at);
    assert!(
        wait_for(
            || rig.job(job2_id).is_some_and(|j| j.state == JobState::Done),
            10
        )
        .await,
        "rearmed job did not complete"
    );
    assert_eq!(
        rig.sent().len(),
        1,
        "recovered exactly once after the re-arm"
    );
    assert_eq!(
        rig.row().unwrap().reminded,
        1,
        "cycle marked after explicit rearm"
    );

    let repeat_rearm = runtime
        .operate(Action::Rearm, |rt, now| rt.rearm(now))
        .await;
    assert_eq!(repeat_rearm, Ok(RearmOutcome::NothingToDo));
    let stale_job = queue::ClaimedJob {
        id: 999,
        kind: KIND_REMINDER.into(),
        payload_json: serde_json::json!({"guild": GUILD, "cycle": 1, "due_at": due}).to_string(),
        attempts: 1,
    };
    assert_eq!(runtime.dispatch_job(stale_job).await, Ok(()));
    registry.stop().await;
    assert_eq!(
        rig.sent().len(),
        1,
        "repeat rearm and stale dispatch cannot send"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r9_wake_path_contention_stops_at_the_attempt_limit() {
    let rig = Rig::new();
    let runtime = rig.runtime();
    let registry = rig.start(&runtime).await;
    registry.dispatch(&(), &confirmation(MESSAGE), &()).await;
    let due = rig.t0 + INTERVAL;
    let job_id = rig.jobs()[0].id;

    // A write that starts more than 1s after a helper lock is taken would
    // outlive a fixed 6s sleep (the real connection gives up after 5s), so each
    // lock is held until its claim's busy mark has failed (`drive_to_terminal`).
    rig.time.stall_after_lock_ms.store(1_500, SeqCst);
    rig.time.lock_gate.hold.store(true, SeqCst);
    rig.time.lock_reads_left.store(50, SeqCst);
    rig.time.set(due);
    assert!(
        wait_for(|| rig.time.locks_taken.load(SeqCst) >= 1, 10).await,
        "handler did not run"
    );
    rig.drive_to_terminal(&runtime, job_id, 8).await;
    rig.time.lock_reads_left.store(0, SeqCst);
    assert!(
        wait_for(|| rig.can_write_lock(), 15).await,
        "last helper lock was not released"
    );
    assert!(
        wait_for(|| rig.has_alert("bump_reminder_retry_exhausted"), 5).await,
        "exhaustion alert not delivered; jobs={:?} alerts={:?} locks={} runner={}",
        rig.jobs(),
        rig.alerts(),
        rig.time.locks_taken.load(SeqCst),
        rig.time.runner_secs()
    );

    let jobs = rig.jobs();
    let row = rig.row();
    let alerts = rig.alerts();
    assert_eq!(jobs.len(), 1, "no automatic replacement generation");
    assert_eq!(jobs[0].state, JobState::Failed);
    assert_eq!(
        jobs[0].attempts,
        i64::from(queue::RetryPolicy::DEFAULT.max_attempts),
        "bounded by the runner's effective policy, not one claim"
    );
    assert_eq!(jobs[0].last_error_code.as_deref(), Some("storage_busy"));
    assert!(rig.sent().is_empty(), "nothing posted at limit");
    assert_eq!(
        alerts
            .iter()
            .filter(|a| a.contains("bump_reminder_retry_exhausted"))
            .count(),
        1,
        "one best-effort staff alert"
    );
    assert_eq!(row.unwrap().reminded, 0, "the debt stays in the row");

    let rearm = runtime
        .operate(Action::Rearm, |rt, now| rt.rearm(now))
        .await;
    assert_eq!(rearm, Ok(RearmOutcome::Scheduled));
    let jobs_after_rearm = rig.jobs();
    assert_eq!(
        jobs_after_rearm.len(),
        2,
        "one fresh generation for same cycle"
    );
    let job2_id = jobs_after_rearm[1].id;
    rig.time.set(jobs_after_rearm[1].due_at);
    assert!(
        wait_for(
            || rig.job(job2_id).is_some_and(|j| j.state == JobState::Done),
            10
        )
        .await,
        "rearmed job did not complete"
    );
    assert_eq!(
        rig.sent().len(),
        1,
        "recovered exactly once after the re-arm"
    );
    assert_eq!(
        rig.row().unwrap().reminded,
        1,
        "cycle marked after explicit rearm"
    );

    let repeat_rearm = runtime
        .operate(Action::Rearm, |rt, now| rt.rearm(now))
        .await;
    assert_eq!(repeat_rearm, Ok(RearmOutcome::NothingToDo));
    let stale_job = queue::ClaimedJob {
        id: 999,
        kind: KIND_REMINDER.into(),
        payload_json: serde_json::json!({"guild": GUILD, "cycle": 1, "due_at": due}).to_string(),
        attempts: 1,
    };
    assert_eq!(runtime.dispatch_job(stale_job).await, Ok(()));
    registry.stop().await;
    assert_eq!(
        rig.sent().len(),
        1,
        "repeat rearm and stale dispatch cannot send"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn exhaustion_without_alert_channel_uses_redacted_fallback() {
    let rig = Rig::new_with_alert_channel(None);
    let runtime = rig.runtime();
    let registry = rig.start(&runtime).await;
    registry.dispatch(&(), &confirmation(MESSAGE), &()).await;
    let due = rig.t0 + INTERVAL;
    let job_id = rig.jobs()[0].id;

    *rig.time.bump_freeze.lock().unwrap() = Some(due - 1);
    rig.time.set(due);
    rig.drive_to_terminal(&runtime, job_id, 8).await;
    assert!(
        wait_for(|| !rig.fallback_alerts().is_empty(), 5).await,
        "redacted fallback alert was not produced"
    );
    registry.stop().await;

    let jobs = rig.jobs();
    assert_eq!(jobs[0].state, JobState::Failed);
    assert_eq!(jobs[0].last_error_code.as_deref(), Some("not_yet_due"));
    assert!(rig.alerts().is_empty(), "no channel means no Discord post");
    assert_eq!(
        rig.fallback_alerts(),
        vec!["Bump operation failed (bump_reminder_retry_exhausted).".to_string()]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn drive_to_terminal_waits_for_a_claim_that_lands_late() {
    let rig = Rig::new();
    let runtime = rig.runtime();
    let registry = rig.start(&runtime).await;
    registry.dispatch(&(), &confirmation(MESSAGE), &()).await;
    let due = rig.t0 + INTERVAL;
    let job_id = rig.jobs()[0].id;

    *rig.time.bump_freeze.lock().unwrap() = Some(due - 1);
    // The runner is slow to claim (first read) and slow to stamp the ack
    // (second read), so the claim is `Running` for about half a second. The
    // caller's first view of the job is stale: it still shows the job unclaimed
    // while the claim is already running.
    rig.time.runner_stalls_ms.lock().unwrap().extend([100, 400]);
    rig.time.stale_read_ms.store(300, SeqCst);
    rig.time.set(due);
    rig.drive_to_terminal(&runtime, job_id, 8).await;
    registry.stop().await;

    let job = rig.job(job_id).unwrap();
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(
        job.attempts,
        i64::from(queue::RetryPolicy::DEFAULT.max_attempts)
    );
    assert_eq!(job.last_error_code.as_deref(), Some("not_yet_due"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn guard_corrupt_load_is_terminal_in_one_attempt() {
    let rig = Rig::new();
    let runtime = rig.runtime();
    let registry = rig.start(&runtime).await;
    registry.dispatch(&(), &confirmation(MESSAGE), &()).await;
    let due = rig.t0 + INTERVAL;
    let job_id = rig.jobs()[0].id;

    rig.inspect()
        .execute("UPDATE bump_state SET last_bumper = 'not-a-number'", [])
        .unwrap();
    rig.time.set(due);
    rig.settle(job_id).await;
    registry.stop().await;

    let job = rig.job(job_id).unwrap();
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(job.attempts, 1, "corrupt_state must not be retried");
    assert_eq!(job.last_error_code.as_deref(), Some("corrupt_state"));
    assert!(!rig.has_alert("bump_reminder_retry_exhausted"));
    assert!(rig.sent().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn guard_failed_send_stays_marked_and_terminal_in_one_attempt() {
    let rig = Rig::new();
    let runtime = rig.runtime();
    let registry = rig.start(&runtime).await;
    registry.dispatch(&(), &confirmation(MESSAGE), &()).await;
    let due = rig.t0 + INTERVAL;
    let job_id = rig.jobs()[0].id;

    rig.outbox.fail_send.store(true, SeqCst);
    rig.time.set(due);
    rig.settle(job_id).await;
    registry.stop().await;

    let job = rig.job(job_id).unwrap();
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(job.attempts, 1, "send_failed must not be retried");
    assert_eq!(job.last_error_code.as_deref(), Some("send_failed"));
    assert_eq!(
        rig.row().unwrap().reminded,
        1,
        "cycle stays marked after failed send"
    );
    assert!(!rig.has_alert("bump_reminder_retry_exhausted"));
    assert!(rig.sent().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn guard_early_wake_does_not_clear_independent_retry_work() {
    early_wake_keeps_the_retry_armed().await;
}

/// The same guard when the retry worker is not scheduled until the test first
/// yields, as happens on a loaded machine. On one thread that order is fixed.
#[tokio::test(flavor = "current_thread")]
async fn guard_early_wake_keeps_retry_when_the_retry_worker_runs_late() {
    early_wake_keeps_the_retry_armed().await;
}

async fn early_wake_keeps_the_retry_armed() {
    let rig = Rig::new();
    let runtime = rig.runtime();
    let registry = rig.start(&runtime).await;
    registry.dispatch(&(), &confirmation(MESSAGE), &()).await;
    let due = rig.t0 + INTERVAL;
    let job_id = rig.jobs()[0].id;

    let blocker = rig.inspect();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    let _ = runtime
        .operate(Action::Rearm, |rt, now| rt.rearm(now))
        .await;
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    assert!(
        runtime.home.lock().await.retry.is_some(),
        "precondition: retry armed"
    );

    // Early wake: the bump clock stays at t0, before the job is due and before
    // the armed retry's own deadline. A one-shot skew would be consumed by
    // whichever reader comes first, including the retry worker, which then
    // runs the retry and (correctly) clears it; a frozen reading is the same
    // for every reader, so only the claim can act on it.
    *rig.time.bump_freeze.lock().unwrap() = Some(rig.t0);
    rig.time.set(due);
    rig.settle(job_id).await;
    assert_eq!(
        rig.job(job_id).unwrap().last_error_code.as_deref(),
        Some("not_yet_due"),
        "the wake ran early"
    );
    assert!(
        runtime.home.lock().await.retry.is_some(),
        "early wake must not clear retry"
    );
    assert!(!rig.has_alert("not_yet_due"));
    registry.stop().await;
}

// =============================================================================================
// BUMP-C: ordered confirmation replay with bounded ownership.
//
// Owner decisions (OWNER-DECISIONS-W8.md, "Bump recovery decisions"): D-1 ten attempts, the
// first included; D-2 at the limit the debt stops, the unmarked row stays for an explicit or
// startup re-arm; D-3 an unpersisted candidate may be lost at process exit or at the limit; D-4
// every non-retryable re-arm error stops its own retry; ordering: the numeric message id decides
// precedence and wall time is never an ordering token.
//
// Tests that need the runner use the real `Runner`. Tests that count attempts drive the owner
// by hand (no runner, no retry worker) so that every attempt is accounted for. A lock held by a
// second connection is the real transient failure; where many failed attempts are needed the
// runtime's own connections get a zero busy timeout so that an attempt fails at once instead of
// after the production 5 s wait.
// =============================================================================================

use rusqlite::OptionalExtension;

/// Owner decision D-1: ten attempts for one unresolved episode, the first included.
const D1_ATTEMPTS: usize = 10;
const DROPPED: &str = "bump_confirmation_dropped";
const REPAIR_EXHAUSTED: &str = "bump_storage_retry_exhausted";
/// The proposed reply for a reset whose row committed but whose wake-up could not be scheduled.
const RESET_COMMITTED_PENDING: &str = "bump_reset_committed_schedule_pending";

#[derive(Debug, PartialEq, Eq)]
struct FullRow {
    cycle: i64,
    reminded: i64,
    next_due_at: Option<i64>,
    last_bump_at: Option<i64>,
    last_bumper: Option<String>,
}

fn message(id: u64) -> s::Message {
    match confirmation(id) {
        s::FullEvent::Message { new_message } => new_message,
        _ => unreachable!("confirmation() builds a message event"),
    }
}

/// A message that passes the adapter's guild/channel/author filter but is not a genuine
/// confirmation for the reason named.
#[derive(Clone, Copy)]
enum Invalid {
    NoMarker,
    Webhook,
    NotBotAccount,
}

fn invalid_message(id: u64, kind: Invalid) -> s::Message {
    let mut m = message(id);
    match kind {
        Invalid::NoMarker => m.embeds.clear(),
        Invalid::Webhook => m.webhook_id = Some(s::WebhookId::new(930_999)),
        Invalid::NotBotAccount => m.author.bot = false,
    }
    m
}

impl Rig {
    fn full_row(&self) -> Option<FullRow> {
        self.inspect()
            .query_row(
                "SELECT cycle, reminded, next_due_at, last_bump_at, last_bumper FROM bump_state",
                [],
                |r| {
                    Ok(FullRow {
                        cycle: r.get(0)?,
                        reminded: r.get(1)?,
                        next_due_at: r.get(2)?,
                        last_bump_at: r.get(3)?,
                        last_bumper: r.get(4)?,
                    })
                },
            )
            .optional()
            .expect("a row query error is a test failure, not an absent row")
    }

    fn payloads(&self) -> Vec<String> {
        let c = self.inspect();
        let mut stmt = c
            .prepare("SELECT payload_json FROM jobs ORDER BY id")
            .unwrap();
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
        rows.collect::<Result<Vec<_>, _>>().unwrap()
    }

    fn hold_write_lock(&self) -> rusqlite::Connection {
        let c = self.inspect();
        c.execute_batch("BEGIN IMMEDIATE").unwrap();
        c
    }

    fn count_alerts(&self, code: &str) -> usize {
        self.alerts().iter().filter(|a| a.contains(code)).count()
    }

    fn refuse_wakes(&self) {
        self.inspect()
            .execute_batch(
                "CREATE TRIGGER refuse_wake BEFORE INSERT ON jobs \
                 BEGIN SELECT RAISE(FAIL, 'synthetic-only'); END",
            )
            .unwrap();
    }

    fn allow_wakes(&self) {
        self.inspect()
            .execute_batch("DROP TRIGGER refuse_wake")
            .unwrap();
    }

    /// Claim the one job that is due at `now`, as the runner would.
    fn claim_one(&self, now: i64) -> queue::ClaimedJob {
        let mut claimed = queue::claim_due(&self.inspect(), now, 1).unwrap().claimed;
        assert_eq!(claimed.len(), 1, "exactly one job must be due at {now}");
        claimed.pop().unwrap()
    }

    /// An owner with no runner and no retry worker, so the test decides every attempt.
    async fn manual(&self) -> Arc<BumpRuntime> {
        let runtime = self.runtime();
        runtime.open().await.unwrap();
        let mut conn = self.inspect();
        queue::init(&mut conn).unwrap();
        drop(conn);
        fast_busy(&runtime).await;
        runtime
    }

    /// One owner step: move time past any backoff (the cap is 300 s) and run a re-arm tick.
    async fn step(&self, runtime: &Arc<BumpRuntime>) {
        self.time.advance(300);
        runtime.rearm().await;
    }

    /// Advance time in `step` second increments, nudging the retry worker, until `cond` holds.
    /// Fails (returns false) after `max_steps`; never succeeds by sleeping alone.
    async fn advance_until(
        &self,
        runtime: &Arc<BumpRuntime>,
        step: i64,
        max_steps: usize,
        mut cond: impl FnMut() -> bool,
    ) -> bool {
        for _ in 0..max_steps {
            if cond() {
                return true;
            }
            self.time.advance(step);
            runtime.retry_signal.notify_one();
            if wait_for(&mut cond, 1).await {
                return true;
            }
        }
        cond()
    }
}

/// The owner's own connections stop waiting for a lock: an attempt under a held lock fails at
/// once. Used wherever many failed attempts are counted.
async fn fast_busy(runtime: &BumpRuntime) {
    let home = runtime.home.lock().await;
    let store = home.store.as_ref().expect("the store is open");
    store
        .repo
        .connection()
        .busy_timeout(Duration::ZERO)
        .unwrap();
    store
        .queue
        .as_ref()
        .expect("the queue connection is open")
        .0
        .lock()
        .unwrap()
        .busy_timeout(Duration::ZERO)
        .unwrap();
}

async fn retry_armed(runtime: &Arc<BumpRuntime>) -> bool {
    runtime.home.lock().await.retry.is_some()
}

async fn wait_retry(runtime: &Arc<BumpRuntime>, armed: bool, secs: u64) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(secs);
    loop {
        if retry_armed(runtime).await == armed {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

// ---- ported fixtures: r2, r3, r4, r5, r5b, r10 -------------------------------------------------

/// A confirmation whose write met real contention is persisted later WITH ITS ORIGINAL
/// observation time (retry-time clocks must not move the deadline); the runner then posts once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r2_busy_confirmation_is_persisted_with_its_original_time() {
    let rig = Rig::new();
    let runtime = rig.runtime();
    let registry = rig.start(&runtime).await;
    let blocker = rig.hold_write_lock();
    // The production busy timeout (5 s) really elapses here.
    registry.dispatch(&(), &confirmation(MESSAGE), &()).await;
    assert!(rig.full_row().is_none(), "precondition: nothing persisted");
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    let due = rig.t0 + INTERVAL;

    assert!(
        rig.advance_until(&runtime, 5, 40, || rig.full_row().is_some())
            .await,
        "the confirmation was never persisted"
    );
    let row = rig.full_row().unwrap();
    assert_eq!(row.cycle, 1);
    assert_eq!(row.last_bumper, Some(MESSAGE.to_string()));
    assert_eq!(
        row.last_bump_at,
        Some(rig.t0),
        "last_bump_at is the ORIGINAL observation time"
    );
    assert_eq!(
        row.next_due_at,
        Some(due),
        "the deadline is t0 + interval, not retry time + interval"
    );
    assert!(
        wait_for(|| rig.jobs().len() == 1, 10).await,
        "exactly one wake-up must exist"
    );
    let jobs = rig.jobs();
    assert_eq!(jobs[0].due_at, due);
    assert_eq!(jobs[0].state, JobState::Pending);
    assert_eq!(jobs[0].attempts, 0, "nothing claimed before the due time");
    assert_eq!(
        rig.payloads(),
        vec![format!(
            "{{\"guild\":{GUILD},\"cycle\":1,\"due_at\":{due}}}"
        )]
    );
    assert!(rig.sent().is_empty(), "no post before the due time");

    rig.time.set(due);
    assert!(
        wait_for(
            || rig
                .job(jobs[0].id)
                .is_some_and(|j| j.state == JobState::Done),
            10
        )
        .await,
        "the wake-up did not complete"
    );
    registry.stop().await;
    assert_eq!(rig.sent().len(), 1, "exactly one reminder");
    assert_eq!(rig.row().unwrap().reminded, 1);
}

/// A reset that commits while a failed confirmation is pending supersedes it: the reset's row
/// absorbs the pending id (so the message can never confirm later), the replay never starts a
/// second cycle or moves the deadline, and exactly one reminder (cycle 1, the reset's) is posted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r3_a_reset_during_recovery_supersedes_the_pending_confirmation() {
    let rig = Rig::new();
    let runtime = rig.runtime();
    let registry = rig.start(&runtime).await;
    fast_busy(&runtime).await;
    let blocker = rig.hold_write_lock();
    registry.dispatch(&(), &confirmation(MESSAGE), &()).await;
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    assert!(rig.full_row().is_none(), "precondition: nothing persisted");

    let reply = staff_reset(&runtime).await;
    assert!(reply.starts_with("Bump cycle reset: cycle 1"), "{reply}");
    let after_reset = rig.full_row().unwrap();
    assert_eq!(
        after_reset.last_bumper,
        Some(MESSAGE.to_string()),
        "the reset absorbs the superseded message id into the watermark"
    );
    assert_eq!(after_reset.next_due_at, Some(rig.t0 + INTERVAL));

    // Retry ticks run after the reset; none may change the row or start another cycle.
    rig.pump(&runtime, 6, 5).await;
    assert_eq!(rig.full_row().unwrap(), after_reset);
    assert!(wait_for(|| rig.jobs().len() == 1, 10).await);
    let job_id = rig.jobs()[0].id;
    rig.time.set(rig.t0 + INTERVAL);
    assert!(
        wait_for(
            || rig.job(job_id).is_some_and(|j| j.state == JobState::Done),
            10
        )
        .await,
        "the reset's wake-up did not complete"
    );
    registry.stop().await;
    let sent = rig.sent();
    assert_eq!(sent.len(), 1, "exactly one reminder");
    assert!(sent[0].0.contains("(cycle 1)"));
    assert_eq!(rig.jobs().len(), 1, "no second cycle was ever scheduled");
}

/// Two failed confirmations: only the newest survives, with its own observation time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r4_two_failed_confirmations_keep_only_the_newest() {
    let rig = Rig::new();
    let runtime = rig.runtime();
    let registry = rig.start(&runtime).await;
    fast_busy(&runtime).await;
    let blocker = rig.hold_write_lock();
    registry.dispatch(&(), &confirmation(MESSAGE), &()).await;
    rig.time.set(rig.t0 + 10);
    registry
        .dispatch(&(), &confirmation(MESSAGE + 1), &())
        .await;
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    assert!(
        rig.advance_until(&runtime, 5, 40, || rig.full_row().is_some())
            .await,
        "the newest confirmation was never persisted"
    );
    let row = rig.full_row().unwrap();
    assert_eq!(row.cycle, 1, "one cycle for the newest only");
    assert_eq!(row.last_bumper, Some((MESSAGE + 1).to_string()));
    assert_eq!(
        row.last_bump_at,
        Some(rig.t0 + 10),
        "the second confirmation's own observation time"
    );
    assert!(wait_for(|| rig.jobs().len() == 1, 10).await);
    let jobs = rig.jobs();
    assert_eq!(jobs.len(), 1, "one wake-up");
    assert_eq!(jobs[0].due_at, rig.t0 + 10 + INTERVAL);

    rig.time.set(rig.t0 + INTERVAL);
    rig.pump(&runtime, 1, 0).await;
    assert!(rig.sent().is_empty(), "nothing at the superseded due time");
    rig.time.set(rig.t0 + 10 + INTERVAL);
    assert!(
        wait_for(
            || rig
                .job(jobs[0].id)
                .is_some_and(|j| j.state == JobState::Done),
            10
        )
        .await,
        "the newest cycle's wake-up did not complete"
    );
    registry.stop().await;
    assert_eq!(rig.sent().len(), 1);
}

/// Contention that never ends is bounded: exactly D-1 attempts (the first included), then one
/// dropped diagnostic, no retry left armed, no later attempt, nothing persisted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r5_endless_contention_drops_the_confirmation_exactly_at_the_budget() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE)).await; // attempt 1
    assert!(retry_armed(&runtime).await, "the failure arms the retry");
    for attempt in 2..=D1_ATTEMPTS {
        assert_eq!(
            rig.count_alerts(DROPPED),
            0,
            "dropped before attempt {attempt}"
        );
        rig.step(&runtime).await; // attempt `attempt`
    }
    assert_eq!(
        rig.count_alerts(DROPPED),
        1,
        "the tenth failed attempt is the terminal transition"
    );
    assert!(!retry_armed(&runtime).await, "no retry stays armed");
    for _ in 0..3 {
        rig.step(&runtime).await;
    }
    assert_eq!(
        rig.count_alerts(DROPPED),
        1,
        "exactly one terminal diagnostic"
    );
    assert!(!retry_armed(&runtime).await);
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    rig.step(&runtime).await;
    assert!(
        rig.full_row().is_none(),
        "the dropped candidate is never replayed"
    );
    assert!(rig.jobs().is_empty());
}

/// Budget N-1: the lock clears before the tenth attempt, so the original winner commits with
/// its original time and due, one wake-up, one reminder, and nothing is dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r5_unlock_before_the_limit_still_persists_original_row_and_sends_once() {
    let rig = Rig::new();
    let runtime = rig.runtime();
    let registry = rig.start(&runtime).await;
    fast_busy(&runtime).await;
    let blocker = rig.hold_write_lock();
    registry.dispatch(&(), &confirmation(MESSAGE), &()).await;
    // Fail several more replays under the lock, one per time step.
    for _ in 0..4 {
        rig.time.advance(300);
        runtime.rearm().await;
    }
    assert_eq!(rig.count_alerts(DROPPED), 0);
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    rig.step(&runtime).await;
    let row = rig.full_row().expect("the winner was never persisted");
    assert_eq!(row.last_bumper, Some(MESSAGE.to_string()));
    assert_eq!(row.last_bump_at, Some(rig.t0), "original observation time");
    assert_eq!(row.next_due_at, Some(rig.t0 + INTERVAL), "original due");
    assert_eq!(row.cycle, 1);
    let jobs = rig.jobs();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].due_at, rig.t0 + INTERVAL);
    rig.time.set(rig.t0 + INTERVAL);
    assert!(
        wait_for(
            || rig
                .job(jobs[0].id)
                .is_some_and(|j| j.state == JobState::Done),
            10
        )
        .await,
        "the wake-up did not complete"
    );
    registry.stop().await;
    assert_eq!(rig.sent().len(), 1, "one reminder for one cycle");
    assert_eq!(rig.count_alerts(DROPPED), 0);
    assert_eq!(rig.row().unwrap().reminded, 1);
}

/// GUARD: a corrupt row is never retried: an arriving confirmation reports corrupt_state once,
/// no retry is armed and the row is left as it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r5b_a_corrupt_row_is_not_retried() {
    let rig = Rig::new();
    let runtime = rig.runtime();
    let registry = rig.start(&runtime).await;
    registry.dispatch(&(), &confirmation(MESSAGE), &()).await;
    rig.inspect()
        .execute("UPDATE bump_state SET last_bumper = 'not-a-number'", [])
        .unwrap();
    registry
        .dispatch(&(), &confirmation(MESSAGE + 1), &())
        .await;
    rig.pump(&runtime, 10, 30).await;
    assert!(!retry_armed(&runtime).await);
    registry.stop().await;
    assert_eq!(rig.count_alerts("corrupt_state"), 1);
    assert_eq!(
        rig.full_row().unwrap().last_bumper.as_deref(),
        Some("not-a-number")
    );
}

/// A re-arm that meets a CORRUPT row while a retry is armed stops that retry instead of looping
/// every <= 300 s (D-4), and reports the stable code once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r10_an_armed_retry_stops_on_a_corrupt_row() {
    let rig = Rig::new();
    let runtime = rig.runtime();
    let registry = rig.start(&runtime).await;
    fast_busy(&runtime).await;
    registry.dispatch(&(), &confirmation(MESSAGE), &()).await;
    let blocker = rig.hold_write_lock();
    let first = runtime
        .operate(Action::Rearm, |rt, now| rt.rearm(now))
        .await;
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    assert_eq!(first, Err(RuntimeError::QueueRefused), "precondition");
    assert!(
        retry_armed(&runtime).await,
        "precondition: the queue refusal armed the retry"
    );
    rig.inspect()
        .execute("UPDATE bump_state SET last_bumper = 'not-a-number'", [])
        .unwrap();
    rig.pump(&runtime, 10, 30).await;
    assert!(
        wait_retry(&runtime, false, 10).await,
        "a corrupt row must not keep the retry armed"
    );
    rig.pump(&runtime, 5, 30).await;
    assert_eq!(
        rig.count_alerts("corrupt_state"),
        1,
        "stopped on the first corrupt re-arm"
    );
    registry.stop().await;
}

// ---- ordering: higher pending / lower incoming, both failure orders ----------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn higher_pending_lower_incoming_both_fail_keeps_the_higher() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE + 2)).await;
    rig.time.set(rig.t0 + 7);
    runtime.observe(&message(MESSAGE + 1)).await;
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    rig.step(&runtime).await;
    let row = rig.full_row().expect("the higher winner must persist");
    assert_eq!(row.last_bumper, Some((MESSAGE + 2).to_string()));
    assert_eq!(row.last_bump_at, Some(rig.t0), "the winner's own time");
    assert_eq!(row.next_due_at, Some(rig.t0 + INTERVAL));
    assert_eq!(row.cycle, 1, "one justified cycle, not two");
    assert_eq!(rig.jobs().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn higher_pending_lower_arriving_after_the_lock_clears_cannot_overtake_it() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE + 2)).await;
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    rig.time.set(rig.t0 + 3);
    runtime.observe(&message(MESSAGE + 1)).await; // lower: must not clear or overtake the winner
    rig.step(&runtime).await;
    let row = rig.full_row().expect("the higher winner must persist");
    assert_eq!(
        row.last_bumper,
        Some((MESSAGE + 2).to_string()),
        "the lower id must not win because the lock cleared in its favour"
    );
    assert_eq!(row.last_bump_at, Some(rig.t0));
    assert_eq!(row.cycle, 1);
    assert_eq!(rig.jobs().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lower_pending_higher_incoming_replaces_it_whichever_failure_order() {
    for lock_clears_first in [false, true] {
        let rig = Rig::new();
        let runtime = rig.manual().await;
        let blocker = rig.hold_write_lock();
        runtime.observe(&message(MESSAGE + 1)).await;
        if lock_clears_first {
            blocker.execute_batch("ROLLBACK").unwrap();
        }
        rig.time.set(rig.t0 + 7);
        runtime.observe(&message(MESSAGE + 2)).await;
        if !lock_clears_first {
            blocker.execute_batch("ROLLBACK").unwrap();
        }
        drop(blocker);
        rig.step(&runtime).await;
        let row = rig
            .full_row()
            .unwrap_or_else(|| panic!("no row (lock_clears_first={lock_clears_first})"));
        assert_eq!(
            row.last_bumper,
            Some((MESSAGE + 2).to_string()),
            "lock_clears_first={lock_clears_first}"
        );
        assert_eq!(row.last_bump_at, Some(rig.t0 + 7), "the winner's own time");
        assert_eq!(row.cycle, 1, "lock_clears_first={lock_clears_first}");
        assert_eq!(rig.jobs().len(), 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn equal_id_redelivery_after_the_lock_clears_keeps_the_original_time() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE)).await;
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    rig.time.set(rig.t0 + 20);
    runtime.observe(&message(MESSAGE)).await; // redelivery at a different time
    rig.step(&runtime).await;
    let row = rig.full_row().expect("the winner must persist");
    assert_eq!(
        row.last_bump_at,
        Some(rig.t0),
        "the redelivery must not move the deadline"
    );
    assert_eq!(row.next_due_at, Some(rig.t0 + INTERVAL));
    assert_eq!(row.cycle, 1);
    assert_eq!(rig.jobs().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invalid_larger_ids_neither_displace_nor_get_absorbed_by_a_reset() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE)).await;
    for (offset, kind) in [
        (50, Invalid::NoMarker),
        (60, Invalid::Webhook),
        (70, Invalid::NotBotAccount),
    ] {
        runtime
            .observe(&invalid_message(MESSAGE + offset, kind))
            .await;
    }
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    let reply = staff_reset(&runtime).await;
    assert!(reply.starts_with("Bump cycle reset: cycle 1"), "{reply}");
    let row = rig.full_row().unwrap();
    assert_eq!(
        row.last_bumper,
        Some(MESSAGE.to_string()),
        "the reset absorbs the pending id, not an invalid larger one"
    );
    // A genuine id between the pending one and the invalid ones is still a confirmation.
    runtime.observe(&message(MESSAGE + 10)).await;
    let row = rig.full_row().unwrap();
    assert_eq!(row.cycle, 2, "valid traffic after the reset still counts");
    assert_eq!(row.last_bumper, Some((MESSAGE + 10).to_string()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_backwards_clock_does_not_discard_a_genuinely_newer_confirmation() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    runtime.observe(&message(MESSAGE)).await;
    assert_eq!(rig.full_row().unwrap().last_bump_at, Some(rig.t0));
    // Wall time steps back; a genuinely newer confirmation arrives and its write is busy.
    rig.time.set(rig.t0 - 1);
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE + 1)).await;
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    rig.step(&runtime).await;
    let row = rig.full_row().unwrap();
    assert_eq!(
        row.cycle, 2,
        "nothing superseded it: it must not be dropped"
    );
    assert_eq!(row.last_bumper, Some((MESSAGE + 1).to_string()));
    assert_eq!(
        row.last_bump_at,
        Some(rig.t0 - 1),
        "its own captured time, even though it is earlier than the stored one"
    );
    assert_eq!(row.next_due_at, Some(rig.t0 - 1 + INTERVAL));
}

// ---- admission order: delayed first acquisition ------------------------------------------------

/// Hold the owner, queue two operations in a known order and release. The runtime is
/// single-threaded so a queued task has certainly reached its first await on the owner lock.
async fn park(handle: &tokio::task::JoinHandle<()>) {
    for _ in 0..4 {
        tokio::task::yield_now().await;
    }
    assert!(
        !handle.is_finished(),
        "the operation must be parked on the owner"
    );
}

#[tokio::test]
async fn barrier_an_observation_admitted_before_a_reset_is_covered_by_the_reset() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let guard = runtime.home.clone().lock_owned().await;
    rig.time.set(rig.t0 + 5);
    let obs = tokio::spawn({
        let rt = runtime.clone();
        async move { rt.observe(&message(MESSAGE)).await }
    });
    park(&obs).await;
    let reset = tokio::spawn({
        let rt = runtime.clone();
        async move {
            let reply = staff_reset(&rt).await;
            assert!(reply.starts_with("Bump cycle reset: cycle 2"), "{reply}");
        }
    });
    park(&reset).await;
    rig.time.set(rig.t0 + 9);
    drop(guard);
    obs.await.unwrap();
    reset.await.unwrap();
    let row = rig.full_row().unwrap();
    assert_eq!(row.cycle, 2, "observation first, then the reset");
    assert_eq!(row.last_bump_at, Some(rig.t0 + 9), "the reset's time");
    assert_eq!(row.last_bumper, Some(MESSAGE.to_string()));
    assert_eq!(rig.jobs().len(), 2);
}

#[tokio::test]
async fn barrier_a_reset_admitted_first_does_not_cover_a_later_arrival_whose_time_was_captured_earlier(
) {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let guard = runtime.home.clone().lock_owned().await;
    let reset = tokio::spawn({
        let rt = runtime.clone();
        async move {
            let reply = staff_reset(&rt).await;
            assert!(reply.starts_with("Bump cycle reset: cycle 1"), "{reply}");
        }
    });
    park(&reset).await;
    rig.time.set(rig.t0 + 5);
    let obs = tokio::spawn({
        let rt = runtime.clone();
        async move { rt.observe(&message(MESSAGE)).await }
    });
    park(&obs).await;
    rig.time.set(rig.t0 + 9);
    drop(guard);
    reset.await.unwrap();
    obs.await.unwrap();
    let row = rig.full_row().unwrap();
    assert_eq!(row.cycle, 2, "reset first, then the unseen higher id");
    assert_eq!(row.last_bumper, Some(MESSAGE.to_string()));
    assert_eq!(
        row.last_bump_at,
        Some(rig.t0 + 5),
        "the captured arrival time determines the due, wall time orders nothing"
    );
    assert_eq!(row.next_due_at, Some(rig.t0 + 5 + INTERVAL));
}

// ---- reset outcomes -------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_denied_reset_leaves_the_pending_confirmation_alone() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE)).await;
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    let denied = reply(Some(&runtime), Some(GUILD), &[], Call::Reset).await;
    assert_eq!(denied, crate::bump::runtime::reset_reply_not_staff());
    assert!(rig.full_row().is_none(), "a denial writes nothing");
    rig.step(&runtime).await;
    let row = rig
        .full_row()
        .expect("the candidate must still be replayed");
    assert_eq!(row.last_bumper, Some(MESSAGE.to_string()));
    assert_eq!(row.last_bump_at, Some(rig.t0));
    assert_eq!(row.cycle, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_reset_neither_replays_nor_consumes_the_candidate() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE)).await;
    assert_eq!(staff_reset(&runtime).await, "storage_busy");
    assert!(rig.full_row().is_none(), "the failed reset wrote nothing");
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    rig.step(&runtime).await;
    let row = rig
        .full_row()
        .expect("the candidate must survive a failed reset");
    assert_eq!(row.cycle, 1, "the failed reset is never replayed");
    assert_eq!(row.last_bumper, Some(MESSAGE.to_string()));
    assert_eq!(row.last_bump_at, Some(rig.t0), "the candidate's own time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_committed_reset_whose_enqueue_fails_is_repaired_not_repeated() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE)).await;
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    rig.refuse_wakes();
    let reply = staff_reset(&runtime).await;
    assert_eq!(
        reply, RESET_COMMITTED_PENDING,
        "committed: staff must not repeat it"
    );
    let row = rig.full_row().unwrap();
    assert_eq!(row.cycle, 1);
    assert_eq!(row.last_bumper, Some(MESSAGE.to_string()));
    assert!(rig.jobs().is_empty());
    assert!(retry_armed(&runtime).await, "the schedule debt is retained");
    assert!(rig.has_alert("queue_refused"), "the real cause is alerted");

    rig.step(&runtime).await; // still refused: backoff grows, nothing replayed
    assert_eq!(rig.full_row().unwrap(), row, "no replayed cycle");
    rig.allow_wakes();
    rig.step(&runtime).await;
    assert_eq!(rig.jobs().len(), 1, "the committed reset gets its wake-up");
    assert_eq!(rig.full_row().unwrap(), row, "still one cycle");
    assert!(
        !retry_armed(&runtime).await,
        "repaired: nothing left to retry"
    );
    let due = rig.t0 + INTERVAL;
    rig.time.set(due);
    let job = rig.claim_one(due);
    assert_eq!(runtime.dispatch_job(job).await, Ok(()));
    assert_eq!(rig.sent().len(), 1);
    assert!(rig.sent()[0].0.contains("(cycle 1)"));
}

// ---- replay outcomes ------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replay_commit_then_queue_refusal_keeps_the_row_and_retries_only_the_schedule() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE)).await;
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    rig.refuse_wakes();
    rig.step(&runtime).await;
    let row = rig.full_row().expect("the replay must commit the row");
    assert_eq!(row.last_bump_at, Some(rig.t0));
    assert_eq!(row.next_due_at, Some(rig.t0 + INTERVAL));
    assert!(rig.jobs().is_empty(), "the enqueue was refused");
    assert!(rig.has_alert("queue_refused"));
    assert!(retry_armed(&runtime).await, "schedule debt retained");

    rig.allow_wakes();
    rig.step(&runtime).await;
    assert_eq!(
        rig.full_row().unwrap(),
        row,
        "the schedule retry writes no cycle"
    );
    assert_eq!(
        rig.payloads(),
        vec![format!(
            "{{\"guild\":{GUILD},\"cycle\":1,\"due_at\":{}}}",
            rig.t0 + INTERVAL
        )],
        "the original due, one job"
    );
    assert!(!retry_armed(&runtime).await);
    let due = rig.t0 + INTERVAL;
    rig.time.set(due);
    assert_eq!(runtime.dispatch_job(rig.claim_one(due)).await, Ok(()));
    assert_eq!(rig.sent().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_permanent_replay_error_is_reported_even_when_the_rearm_succeeds() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE)).await;
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    // The save fails for a reason that is not contention; the re-arm of an empty store succeeds.
    rig.inspect()
        .execute_batch(
            "CREATE TRIGGER block_save BEFORE INSERT ON bump_state \
             BEGIN SELECT RAISE(FAIL, 'synthetic-only'); END",
        )
        .unwrap();
    rig.step(&runtime).await;
    assert!(
        rig.has_alert("corrupt_state"),
        "the replay failure is reported although the re-arm succeeded"
    );
    assert!(
        !retry_armed(&runtime).await,
        "a non-retryable error stops its own retry"
    );
    rig.inspect()
        .execute_batch("DROP TRIGGER block_save")
        .unwrap();
    for _ in 0..3 {
        rig.step(&runtime).await;
    }
    assert!(
        rig.full_row().is_none(),
        "the permanently failed candidate is never replayed again"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_busy_replay_then_unlock_before_the_limit_keeps_the_original_row() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE)).await;
    for _ in 0..(D1_ATTEMPTS - 3) {
        rig.step(&runtime).await;
    }
    assert_eq!(rig.count_alerts(DROPPED), 0);
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    rig.step(&runtime).await;
    let row = rig.full_row().expect("unlocked before the limit");
    assert_eq!(row.last_bump_at, Some(rig.t0));
    assert_eq!(row.next_due_at, Some(rig.t0 + INTERVAL));
    assert_eq!(rig.jobs().len(), 1);
    assert_eq!(rig.jobs()[0].due_at, rig.t0 + INTERVAL);
    assert_eq!(rig.count_alerts(DROPPED), 0);
    let due = rig.t0 + INTERVAL;
    rig.time.set(due);
    assert_eq!(runtime.dispatch_job(rig.claim_one(due)).await, Ok(()));
    assert_eq!(rig.sent().len(), 1, "one post for the one cycle");
}

// ---- bounds: replacement, reset storm, no early or late attempt -----------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replacement_does_not_buy_a_fresh_budget() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE)).await; // attempt 1
    for _ in 0..4 {
        rig.step(&runtime).await; // attempts 2..=5
    }
    runtime.observe(&message(MESSAGE + 1)).await; // replaces the winner; no attempt
    for attempt in 6..=D1_ATTEMPTS {
        assert_eq!(
            rig.count_alerts(DROPPED),
            0,
            "dropped before attempt {attempt}"
        );
        rig.step(&runtime).await;
    }
    assert_eq!(
        rig.count_alerts(DROPPED),
        1,
        "ten attempts for the whole episode, replacement included"
    );
    assert!(!retry_armed(&runtime).await);
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    rig.step(&runtime).await;
    assert!(rig.full_row().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reset_storm_of_failed_resets_does_not_exhaust_the_candidate_budget() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE)).await; // attempt 1
    for _ in 0..(2 * D1_ATTEMPTS) {
        assert_eq!(staff_reset(&runtime).await, "storage_busy");
    }
    assert_eq!(
        rig.count_alerts(DROPPED),
        0,
        "disjoint reset errors are free"
    );
    for attempt in 2..=D1_ATTEMPTS {
        assert_eq!(
            rig.count_alerts(DROPPED),
            0,
            "dropped before attempt {attempt}"
        );
        rig.step(&runtime).await;
    }
    assert_eq!(
        rig.count_alerts(DROPPED),
        1,
        "only the candidate's own attempts count"
    );
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
}

// ---- wake while a candidate is pending ------------------------------------------------------

/// Cycle 1 committed at t0, its wake-up due at t0 + 600. A newer genuine confirmation observed
/// at the due time awaits persistence. The older owed cycle must not post before it is resolved.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_old_wake_waits_for_an_admitted_newer_confirmation_which_then_supersedes_it() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    runtime.observe(&message(MESSAGE)).await;
    let due = rig.t0 + INTERVAL;
    rig.time.set(due);
    let old = rig.claim_one(due);

    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE + 1)).await; // newer genuine confirmation, busy
    let deferred = runtime.dispatch_job(old.clone()).await;
    assert_eq!(
        deferred.unwrap_err().code(),
        "confirmation_pending",
        "the old wake waits for the admitted candidate"
    );
    assert!(rig.sent().is_empty(), "the older owed cycle is not sent");
    assert_eq!(rig.row().unwrap().reminded, 0, "and not marked");

    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    rig.time.advance(300);
    assert_eq!(
        runtime.dispatch_job(old).await,
        Ok(()),
        "a newer cycle committed: the old wake is stale-completed"
    );
    assert!(
        rig.sent().is_empty(),
        "never a reminder for the superseded cycle"
    );
    let row = rig.full_row().unwrap();
    assert_eq!(row.cycle, 2);
    assert_eq!(row.last_bumper, Some((MESSAGE + 1).to_string()));
    assert_eq!(row.last_bump_at, Some(due), "the candidate's own time");
    assert_eq!(row.reminded, 0);
    assert_eq!(rig.jobs().len(), 2, "cycle 2 has its own wake-up");
}

/// When the candidate is lost at the limit, the owed cycle that was persisted before it is
/// still reminded: the budget end never silently discards the older debt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn when_the_candidate_is_dropped_the_older_owed_cycle_is_still_sent() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    runtime.observe(&message(MESSAGE)).await;
    let due = rig.t0 + INTERVAL;
    rig.time.set(due);
    let old = rig.claim_one(due);
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE + 1)).await; // attempt 1
    for _ in 2..D1_ATTEMPTS {
        rig.step(&runtime).await; // attempts 2..=9
    }
    assert_eq!(rig.count_alerts(DROPPED), 0);
    assert!(rig.sent().is_empty());
    rig.step(&runtime).await; // attempt 10: the candidate is lost
    assert_eq!(rig.count_alerts(DROPPED), 1);
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    assert_eq!(runtime.dispatch_job(old).await, Ok(()));
    assert_eq!(rig.sent().len(), 1, "the owed cycle 1 reminder is sent");
    assert!(rig.sent()[0].0.contains("(cycle 1)"));
    assert_eq!(rig.row().unwrap().reminded, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_stale_wakes_post_nothing_and_the_current_cycle_posts_once() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    runtime.observe(&message(MESSAGE)).await;
    let old_due = rig.t0 + INTERVAL;
    let old = rig.claim_one(old_due);
    rig.time.set(rig.t0 + 100);
    let reply = staff_reset(&runtime).await;
    assert!(reply.starts_with("Bump cycle reset: cycle 2"), "{reply}");
    let new_due = rig.t0 + 100 + INTERVAL;
    rig.time.set(new_due);
    for _ in 0..3 {
        assert_eq!(runtime.dispatch_job(old.clone()).await, Ok(()));
    }
    assert!(rig.sent().is_empty(), "a stale wake never posts");
    assert_eq!(rig.row().unwrap().reminded, 0, "and never marks");
    let current = rig.claim_one(new_due);
    assert_eq!(runtime.dispatch_job(current.clone()).await, Ok(()));
    assert_eq!(runtime.dispatch_job(current).await, Ok(()));
    for _ in 0..2 {
        assert_eq!(runtime.dispatch_job(old.clone()).await, Ok(()));
    }
    let sent = rig.sent();
    assert_eq!(sent.len(), 1, "one send for one cycle");
    assert!(sent[0].0.contains("(cycle 2)"));
}

// ---- repair debt: terminal transition, explicit rearm ---------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repair_debt_stops_at_the_limit_and_an_explicit_rearm_recovers_the_cycle() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    runtime.observe(&message(MESSAGE)).await;
    let due = rig.t0 + INTERVAL;
    assert_eq!(rig.jobs().len(), 1);
    // A stale stored due time makes every re-arm write the row; under the lock that is Busy.
    rig.inspect()
        .execute("UPDATE bump_state SET next_due_at = next_due_at + 1", [])
        .unwrap();
    let blocker = rig.hold_write_lock();
    for attempt in 1..=D1_ATTEMPTS {
        assert_eq!(
            rig.count_alerts(REPAIR_EXHAUSTED),
            0,
            "exhausted before attempt {attempt}"
        );
        rig.step(&runtime).await;
    }
    assert_eq!(
        rig.count_alerts(REPAIR_EXHAUSTED),
        1,
        "the tenth failed repair attempt is terminal"
    );
    assert!(!retry_armed(&runtime).await, "no timer after exhaustion");
    assert_eq!(
        rig.full_row().unwrap().reminded,
        0,
        "the debt stays unmarked"
    );
    assert_eq!(rig.jobs().len(), 1, "no automatic new generation");
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);

    // An explicit re-arm (the same entry the startup hook uses) repairs the stored due time.
    runtime.rearm().await;
    assert_eq!(rig.full_row().unwrap().next_due_at, Some(due));
    assert!(!retry_armed(&runtime).await);
    rig.time.set(due);
    assert_eq!(runtime.dispatch_job(rig.claim_one(due)).await, Ok(()));
    assert_eq!(rig.sent().len(), 1, "recovered exactly once");
    assert_eq!(rig.count_alerts(REPAIR_EXHAUSTED), 1);
}

// ---- keep: s5-equivalent queue recovery, process-loss limitation ----------------------------

/// s5 of CLASS2-S: a re-arm that is blocked by a held lock is retried by the worker and, once
/// the lock clears, schedules the wake-up the cycle was missing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s5_a_rearm_blocked_by_a_lock_is_retried_until_it_schedules() {
    let rig = Rig::new();
    let runtime = rig.runtime();
    let registry = rig.start(&runtime).await;
    fast_busy(&runtime).await;
    registry.dispatch(&(), &confirmation(MESSAGE), &()).await;
    assert_eq!(rig.jobs().len(), 1);
    rig.inspect().execute("DELETE FROM jobs", []).unwrap();
    let blocker = rig.hold_write_lock();
    let first = runtime
        .operate(Action::Rearm, |rt, now| rt.rearm(now))
        .await;
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    assert_eq!(first, Err(RuntimeError::QueueRefused));
    assert!(retry_armed(&runtime).await);
    assert!(
        rig.advance_until(&runtime, 5, 40, || rig.jobs().len() == 1)
            .await,
        "the retry worker never re-armed the schedule"
    );
    assert!(
        wait_retry(&runtime, false, 10).await,
        "the retry ends once the schedule exists"
    );
    registry.stop().await;
    assert_eq!(rig.jobs().len(), 1);
}

/// D-3 limitation, demonstrated: a candidate that never reached the database does not survive
/// the process. A new runtime finds no row, no wake-up and posts nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn d3_an_unpersisted_candidate_is_lost_when_the_process_exits() {
    let rig = Rig::new();
    let first = rig.manual().await;
    let blocker = rig.hold_write_lock();
    first.observe(&message(MESSAGE)).await;
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    drop(first);

    let second = rig.manual().await;
    for _ in 0..3 {
        rig.step(&second).await;
    }
    assert!(
        rig.full_row().is_none(),
        "nothing persisted, nothing replayed"
    );
    assert!(rig.jobs().is_empty());
    assert!(rig.sent().is_empty());
}

// ---- owner state: attempt accounting, ordering, terminal transitions ---------------------------
//
// These tests read the owner's private state (`Home::owed`) next to its observable effects, so
// that "no immediate reattempt", "N-1/N" and "exactly one terminal diagnostic" are asserted on
// the counters themselves and not inferred from side effects.

#[derive(Debug, PartialEq, Eq)]
struct CandidateView {
    id: u64,
    observed_at: i64,
    failed: u32,
    delay: i64,
    next_at: i64,
    content: String,
    embeds_text: String,
}

async fn candidate(runtime: &Arc<BumpRuntime>) -> Option<CandidateView> {
    let home = runtime.home.lock().await;
    home.owed.candidate.as_ref().map(|held| CandidateView {
        id: held.facts.message_id,
        observed_at: held.observed_at,
        failed: held.failed,
        delay: held.delay,
        next_at: held.next_at,
        content: held.facts.content.clone(),
        embeds_text: held.facts.embeds_text.clone(),
    })
}

/// `(failed busy attempts, delay, next_at)` of the repair debt.
async fn repair(runtime: &Arc<BumpRuntime>) -> Option<(u32, i64, i64)> {
    let home = runtime.home.lock().await;
    home.owed
        .repair
        .as_ref()
        .map(|debt| (debt.failed, debt.delay, debt.next_at))
}

#[test]
fn d1_the_budget_is_ten_attempts_including_the_first() {
    assert_eq!(MAX_ATTEMPTS as usize, D1_ATTEMPTS);
    assert_eq!(MAX_BACKOFF_SECS, 300);
    assert_eq!(next_delay(0), 1);
    let mut delay = 0;
    let mut waits = Vec::new();
    for _ in 1..D1_ATTEMPTS {
        delay = next_delay(delay);
        waits.push(delay);
    }
    assert_eq!(waits, [1, 2, 4, 8, 16, 32, 64, 128, 256]);
    assert_eq!(
        waits.iter().sum::<i64>(),
        511,
        "nominal wait before the limit"
    );
    assert_eq!(next_delay(256), 300, "capped");
    assert_eq!(next_delay(300), 300);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_attempt_is_counted_once_and_the_tenth_is_terminal() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE)).await;
    let first = candidate(&runtime).await.expect("retained after attempt 1");
    assert_eq!(first.id, MESSAGE);
    assert_eq!(first.observed_at, rig.t0);
    assert_eq!(first.failed, 1);
    assert_eq!((first.delay, first.next_at), (1, rig.t0 + 1));
    assert_eq!(
        first.content, MARKER,
        "only the marker is kept, never the message body"
    );
    assert!(first.embeds_text.is_empty());
    {
        let home = runtime.home.lock().await;
        let timer = home.retry.as_ref().unwrap();
        assert_eq!((timer.at, timer.delay), (rig.t0 + 1, 1));
    }

    // No immediate reattempt: a tick before the backoff has elapsed changes nothing.
    runtime.rearm().await;
    runtime.retry_tick().await;
    assert_eq!(candidate(&runtime).await.unwrap(), first);

    let mut expected_delay = 1;
    for attempt in 2..D1_ATTEMPTS {
        rig.step(&runtime).await;
        expected_delay = (expected_delay * 2).min(300);
        let held = candidate(&runtime)
            .await
            .unwrap_or_else(|| panic!("lost at attempt {attempt}"));
        assert_eq!(held.failed as usize, attempt, "attempt {attempt}");
        assert_eq!(held.delay, expected_delay);
        assert_eq!(held.observed_at, rig.t0, "the original time is kept");
        assert_eq!(held.next_at, rig.time.runner_secs() + expected_delay);
    }
    assert_eq!(
        rig.count_alerts(DROPPED),
        0,
        "attempts 1..=9 are not terminal"
    );

    rig.step(&runtime).await; // attempt 10
    assert!(candidate(&runtime).await.is_none(), "the episode is over");
    assert!(
        runtime.home.lock().await.retry.is_none(),
        "no timer survives the episode"
    );
    assert_eq!(rig.count_alerts(DROPPED), 1);

    // Post-limit ticks, explicit and worker-style, neither attempt nor re-alert.
    for _ in 0..3 {
        rig.time.advance(300);
        runtime.rearm().await;
        runtime.retry_tick().await;
    }
    assert_eq!(
        rig.count_alerts(DROPPED),
        1,
        "exactly one terminal diagnostic"
    );
    assert!(candidate(&runtime).await.is_none());
    assert!(repair(&runtime).await.is_none());
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn traffic_neither_restarts_the_backoff_nor_buys_budget() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE + 5)).await;
    for _ in 0..3 {
        rig.step(&runtime).await;
    }
    let before = candidate(&runtime).await.unwrap();
    assert_eq!(before.failed, 4);

    // Equal and lower ids change nothing at all, however often they arrive.
    rig.time.advance(10);
    for _ in 0..20 {
        runtime.observe(&message(MESSAGE + 5)).await;
        runtime.observe(&message(MESSAGE + 4)).await;
        runtime.observe(&message(MESSAGE)).await;
    }
    assert_eq!(candidate(&runtime).await.unwrap(), before);

    // A higher id replaces the winner (id, time, minimal facts) but keeps the episode.
    runtime.observe(&message(MESSAGE + 9)).await;
    let after = candidate(&runtime).await.unwrap();
    assert_eq!(after.id, MESSAGE + 9);
    assert_eq!(after.observed_at, rig.time.runner_secs());
    assert_eq!(
        (after.failed, after.delay, after.next_at),
        (before.failed, before.delay, before.next_at),
        "no fresh budget, no restarted backoff"
    );

    // Invalid traffic of any id is invisible to the owner.
    runtime
        .observe(&invalid_message(MESSAGE + 99, Invalid::NoMarker))
        .await;
    runtime
        .observe(&invalid_message(MESSAGE + 98, Invalid::Webhook))
        .await;
    assert_eq!(candidate(&runtime).await.unwrap(), after);
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_attempt_is_timed_from_its_completion_with_a_positive_delay() {
    let rig = Rig::new();
    let runtime = rig.runtime();
    runtime.open().await.unwrap(); // the production 5 s busy timeout stays in force
    let blocker = rig.hold_write_lock();
    let started = std::time::Instant::now();
    runtime.observe(&message(MESSAGE)).await;
    let waited = started.elapsed().as_secs();
    assert!(
        waited >= 4,
        "the real busy wait must have elapsed: {waited}s"
    );
    let held = candidate(&runtime).await.unwrap();
    assert!(
        held.next_at > rig.t0 + 1,
        "the 1 s backoff was timed from before the {waited}s wait: {held:?}"
    );
    assert!(
        (rig.t0 + 5..=rig.t0 + i64::try_from(waited).unwrap() + 1).contains(&held.next_at),
        "completion time plus the first backoff: {held:?}"
    );
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
}

#[test]
fn the_attempt_clock_is_monotonic_elapsed_added_to_the_reading() {
    let tick = Tick {
        now: 1_000,
        started: std::time::Instant::now() - Duration::from_secs(7),
        live: true,
    };
    assert_eq!(tick.done(), 1_007);
    let fresh = Tick {
        now: i64::MAX - 1,
        started: std::time::Instant::now() - Duration::from_secs(7),
        live: true,
    };
    assert_eq!(fresh.done(), i64::MAX, "saturates");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reset_discharges_the_candidate_even_when_its_schedule_fails() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE)).await;
    assert_eq!(staff_reset(&runtime).await, "storage_busy");
    assert_eq!(
        candidate(&runtime).await.unwrap().failed,
        1,
        "a failed reset spends nothing"
    );
    let denied = reply(Some(&runtime), Some(GUILD), &[], Call::Reset).await;
    assert_eq!(denied, crate::bump::runtime::reset_reply_not_staff());
    assert_eq!(
        candidate(&runtime).await.unwrap().failed,
        1,
        "a denial spends nothing"
    );
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    rig.refuse_wakes();
    assert_eq!(staff_reset(&runtime).await, RESET_COMMITTED_PENDING);
    assert!(
        candidate(&runtime).await.is_none(),
        "the committed reset covered the candidate at once"
    );
    assert!(
        repair(&runtime).await.is_some(),
        "the schedule is the debt now"
    );
    rig.allow_wakes();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dropped_candidate_leaves_the_older_owed_cycle_to_its_own_repair() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    runtime.observe(&message(MESSAGE)).await; // cycle 1, one job
    rig.inspect().execute("DELETE FROM jobs", []).unwrap(); // its wake-up is lost
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE + 1)).await; // attempt 1
    for _ in 2..=D1_ATTEMPTS {
        // Worker-style ticks only: nothing explicit may create the repair debt for us.
        rig.time.advance(300);
        runtime.retry_tick().await; // attempt 10 drops it; the queue is blocked as well
    }
    assert_eq!(rig.count_alerts(DROPPED), 1);
    assert!(candidate(&runtime).await.is_none());
    assert!(
        repair(&runtime).await.is_some(),
        "the persisted owed cycle still needs its wake-up"
    );
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    rig.time.advance(300);
    runtime.retry_tick().await; // the worker-style tick, nothing explicit
    assert_eq!(rig.jobs().len(), 1, "the older cycle got its wake-up");
    assert!(repair(&runtime).await.is_none());
    assert!(runtime.home.lock().await.retry.is_none());
    let row = rig.full_row().unwrap();
    assert_eq!(row.cycle, 1, "the dropped candidate never became a cycle");
    assert_eq!(row.last_bumper, Some(MESSAGE.to_string()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repair_waits_for_the_candidate_and_the_timer_follows_the_debt() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    runtime.observe(&message(MESSAGE)).await; // cycle 1 scheduled
    rig.inspect().execute("DELETE FROM jobs", []).unwrap();
    let blocker = rig.hold_write_lock();
    // A repair debt through a refused re-arm, then a candidate behind it.
    runtime.rearm().await;
    let debt = repair(&runtime).await.expect("repair debt");
    assert_eq!(debt.0, 0, "a queue refusal is not a counted busy attempt");
    runtime.observe(&message(MESSAGE + 1)).await;
    let held = candidate(&runtime).await.unwrap();
    {
        let home = runtime.home.lock().await;
        assert_eq!(
            home.retry.as_ref().map(|timer| timer.at),
            Some(held.next_at),
            "while a candidate waits it owns the timer"
        );
    }
    // A worker tick at the candidate's time attempts only the candidate (it fails again).
    rig.time.set(held.next_at);
    let repair_before = repair(&runtime).await.unwrap();
    runtime.retry_tick().await;
    assert_eq!(candidate(&runtime).await.unwrap().failed, 2);
    assert_eq!(
        repair(&runtime).await.unwrap(),
        repair_before,
        "no repair attempt while a candidate is retained"
    );
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    rig.time.advance(300);
    runtime.retry_tick().await; // candidate commits, schedules cycle 2, repair is moot
    assert_eq!(rig.full_row().unwrap().cycle, 2);
    assert_eq!(rig.jobs().len(), 1, "only cycle 2's wake-up exists");
    assert!(repair(&runtime).await.is_none());
    assert!(candidate(&runtime).await.is_none());
    assert!(runtime.home.lock().await.retry.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_worker_tick_runs_only_what_is_due() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    runtime.observe(&message(MESSAGE)).await;
    rig.inspect().execute("DELETE FROM jobs", []).unwrap();
    rig.refuse_wakes();
    runtime.rearm().await; // refused: repair debt, backoff 1
    let first = repair(&runtime).await.unwrap();
    runtime.retry_tick().await; // not due yet
    assert_eq!(repair(&runtime).await.unwrap(), first, "no early attempt");
    rig.time.set(first.2);
    runtime.retry_tick().await; // due: refused again, the backoff doubles
    let second = repair(&runtime).await.unwrap();
    assert_eq!(second.1, 2);
    assert_eq!(second.0, 0, "queue refusals never count against the limit");
    rig.allow_wakes();
    rig.time.set(second.2);
    runtime.retry_tick().await;
    assert!(repair(&runtime).await.is_none());
    assert_eq!(rig.jobs().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repair_exhaustion_is_counted_per_debt_and_leaves_the_row_for_a_rearm() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    runtime.observe(&message(MESSAGE)).await;
    rig.inspect()
        .execute("UPDATE bump_state SET next_due_at = next_due_at + 1", [])
        .unwrap();
    let blocker = rig.hold_write_lock();
    for attempt in 1..D1_ATTEMPTS {
        rig.step(&runtime).await;
        let (failed, _, _) = repair(&runtime)
            .await
            .unwrap_or_else(|| panic!("repair ended early at attempt {attempt}"));
        assert_eq!(failed as usize, attempt);
    }
    rig.step(&runtime).await; // the tenth failed attempt
    assert!(repair(&runtime).await.is_none());
    assert!(runtime.home.lock().await.retry.is_none());
    assert_eq!(rig.count_alerts(REPAIR_EXHAUSTED), 1);
    for _ in 0..3 {
        rig.time.advance(300);
        runtime.retry_tick().await; // a worker tick has nothing left to do
    }
    assert_eq!(rig.count_alerts(REPAIR_EXHAUSTED), 1);
    assert_eq!(rig.full_row().unwrap().reminded, 0);
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_nonretryable_rearm_error_stops_its_own_retry_and_is_reported_once() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    runtime.observe(&message(MESSAGE)).await;
    rig.inspect().execute("DELETE FROM jobs", []).unwrap();
    rig.refuse_wakes();
    runtime.rearm().await;
    assert!(repair(&runtime).await.is_some());
    rig.inspect()
        .execute("UPDATE bump_state SET last_bumper = 'not-a-number'", [])
        .unwrap();
    rig.step(&runtime).await;
    assert!(
        repair(&runtime).await.is_none(),
        "D-4: no retry on corruption"
    );
    assert!(runtime.home.lock().await.retry.is_none());
    assert_eq!(rig.count_alerts("corrupt_state"), 1);
    for _ in 0..3 {
        rig.time.advance(300);
        runtime.retry_tick().await; // the worker has nothing left to do
    }
    assert_eq!(
        rig.count_alerts("corrupt_state"),
        1,
        "no automatic attempt follows the stop"
    );
}

// ---- wake while a candidate is pending, through the real runner -----------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_runner_defers_an_old_wake_behind_a_pending_candidate_then_completes_it_as_stale() {
    let rig = Rig::new();
    let runtime = rig.runtime();
    let registry = rig.start(&runtime).await;
    fast_busy(&runtime).await;
    registry.dispatch(&(), &confirmation(MESSAGE), &()).await;
    let due = rig.t0 + INTERVAL;
    let old_id = rig.jobs()[0].id;

    // A newer confirmation fails at due-10 and is retried until its next attempt is at due+5.
    rig.time.set(due - 10);
    let blocker = rig.hold_write_lock();
    registry
        .dispatch(&(), &confirmation(MESSAGE + 1), &())
        .await;
    for at in [due - 9, due - 7, due - 3] {
        rig.time.set(at);
        runtime.rearm().await;
    }
    let held = candidate(&runtime).await.unwrap();
    assert_eq!((held.failed, held.next_at), (4, due + 5));
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);

    rig.time.set(due);
    assert!(
        wait_for(
            || rig.job(old_id).is_some_and(|job| {
                job.attempts == 1
                    && job.state == JobState::Pending
                    && job.last_error_code.as_deref() == Some("confirmation_pending")
            }),
            10
        )
        .await,
        "the old wake was not acknowledged as deferred: {:?}",
        rig.job(old_id)
    );
    let deferred = rig.job(old_id).unwrap();
    assert_eq!(
        deferred.last_error_code.as_deref(),
        Some("confirmation_pending")
    );
    assert!(
        deferred.due_at >= due + 5,
        "no earlier than the candidate's attempt"
    );
    assert!(rig.sent().is_empty(), "the older cycle is not sent");
    assert_eq!(rig.row().unwrap().reminded, 0);
    assert!(
        !rig.has_alert("confirmation_pending"),
        "waiting is not a failure"
    );

    // The candidate's own attempt (the worker) commits cycle 2 with its original time.
    assert!(
        rig.advance_until(&runtime, 1, 20, || rig
            .full_row()
            .is_some_and(|row| row.cycle == 2))
            .await,
        "the candidate never committed"
    );
    let row = rig.full_row().unwrap();
    assert_eq!(row.last_bump_at, Some(due - 10));
    assert_eq!(row.next_due_at, Some(due - 10 + INTERVAL));

    rig.time.set(deferred.due_at.max(rig.time.runner_secs()));
    assert!(
        wait_for(
            || rig
                .job(old_id)
                .is_some_and(|job| job.state == JobState::Done),
            10
        )
        .await,
        "the old wake did not complete: {:?}",
        rig.job(old_id)
    );
    assert!(rig.sent().is_empty(), "stale-completed, never posted");
    rig.time.set(due - 10 + INTERVAL);
    assert!(
        wait_for(|| rig.sent().len() == 1, 10).await,
        "the newest cycle's reminder was never posted"
    );
    registry.stop().await;
    assert!(rig.sent()[0].0.contains("(cycle 2)"));
    assert_eq!(rig.count_alerts(DROPPED), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_exhausted_deferred_wake_arms_a_repair_for_the_owed_cycle() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    runtime.observe(&message(MESSAGE)).await;
    let due = rig.t0 + INTERVAL;
    rig.time.set(due);
    let old = rig.claim_one(due);
    // The runner gave up on the deferred wake: its job is terminal, nothing else is timed.
    queue::fail(
        &rig.inspect(),
        old.id,
        "confirmation_pending",
        due,
        &queue::RetryPolicy {
            max_attempts: 1,
            ..queue::RetryPolicy::DEFAULT
        },
    )
    .unwrap();
    assert_eq!(rig.job(old.id).unwrap().state, JobState::Failed);
    runtime.observe_final_outcome(runner::FinalOutcome::Failed {
        code: "confirmation_pending",
    });
    assert!(
        wait_for(|| rig.has_alert("bump_reminder_retry_exhausted"), 5).await,
        "the exhaustion alert was not raised"
    );
    assert!(
        wait_retry(&runtime, true, 5).await,
        "a repair must be timed for the owed cycle"
    );
    runtime.retry_tick().await;
    assert_eq!(
        rig.jobs().len(),
        2,
        "one fresh generation for the same cycle"
    );
    assert_eq!(rig.payloads()[0], rig.payloads()[1], "same cycle, same due");
    assert_eq!(runtime.dispatch_job(rig.claim_one(due)).await, Ok(()));
    assert_eq!(rig.sent().len(), 1, "the owed cycle is delivered once");
    assert_eq!(rig.row().unwrap().reminded, 1);
}

// ---- shadow and off never retain, queue or post -----------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shadow_and_off_never_retain_a_candidate_or_touch_the_database() {
    for mode in ["shadow", "off"] {
        let rig = Rig::new();
        let settings = crate::bump::config::bump_settings(
            |key| match key {
                "BUMP_MODE" => Some(mode.into()),
                "BUMP_CHANNEL_ID" => Some(CHANNEL.to_string()),
                "BUMP_ROLE_ID" => Some(ROLE.to_string()),
                "BUMP_BOT_ID" => Some(BOT.to_string()),
                "BUMP_INTERVAL_SECS" => Some(INTERVAL.to_string()),
                "BUMP_SUCCESS_MARKER" => Some(MARKER.into()),
                _ => None,
            },
            Some(GUILD),
        );
        let runtime = BumpRuntime::new(
            BumpPlan {
                settings,
                staff_role: Some(STAFF),
            },
            StoreSpec {
                path: rig.settings.core_db_path.clone(),
                reserved: Vec::new(),
            },
            Some(ALERT),
            Ports {
                channel: Box::new(rig.outbox.clone()),
                clock: rig.time.clone(),
                alerts: Box::new(rig.outbox.clone()),
                fallback_alerts: None,
            },
        )
        .unwrap();
        runtime.observe(&message(MESSAGE)).await;
        runtime.observe(&message(MESSAGE + 1)).await;
        let _ = staff_reset(&runtime).await;
        runtime.rearm().await;
        {
            let home = runtime.home.lock().await;
            assert!(home.owed.candidate.is_none(), "{mode}");
            assert!(home.owed.repair.is_none(), "{mode}");
            assert!(home.retry.is_none(), "{mode}");
        }
        assert!(rig.alerts().is_empty(), "{mode}");
        assert!(rig.sent().is_empty(), "{mode}");
        assert!(
            !rig.dir.join("core.sqlite").exists(),
            "{mode}: no persistent database"
        );
    }
}

// ---- more ordering and ownership guards ---------------------------------------------------------

/// Stateless predicates run before the fallible row load: with a corrupt row, invalid traffic
/// must not even reach the load (no alert, nothing retained), while genuine traffic does.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invalid_traffic_is_screened_before_any_row_load() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    runtime.observe(&message(MESSAGE)).await;
    rig.inspect()
        .execute("UPDATE bump_state SET last_bumper = 'not-a-number'", [])
        .unwrap();
    for (offset, kind) in [
        (1, Invalid::NoMarker),
        (2, Invalid::Webhook),
        (3, Invalid::NotBotAccount),
    ] {
        runtime
            .observe(&invalid_message(MESSAGE + offset, kind))
            .await;
    }
    assert!(
        rig.alerts().is_empty(),
        "invalid traffic must not touch the row: {:?}",
        rig.alerts()
    );
    assert!(candidate(&runtime).await.is_none());
    runtime.observe(&message(MESSAGE + 4)).await;
    assert_eq!(
        rig.count_alerts("corrupt_state"),
        1,
        "genuine traffic does load"
    );
    assert!(
        candidate(&runtime).await.is_none(),
        "a nonretryable load error retains nothing"
    );
    assert!(!retry_armed(&runtime).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_absorbed_message_redelivered_never_creates_a_cycle() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE)).await;
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    let reply = staff_reset(&runtime).await;
    assert!(reply.starts_with("Bump cycle reset: cycle 1"), "{reply}");
    let after_reset = rig.full_row().unwrap();
    for _ in 0..3 {
        rig.time.advance(40);
        runtime.observe(&message(MESSAGE)).await; // gateway redelivery
        runtime.rearm().await;
    }
    assert_eq!(rig.full_row().unwrap(), after_reset, "no second cycle");
    assert!(candidate(&runtime).await.is_none(), "nothing is retained");
    assert_eq!(rig.jobs().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unrelated_work_cannot_disarm_a_pending_candidate() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE)).await;
    let before = candidate(&runtime).await.unwrap();
    let timer_before = {
        let home = runtime.home.lock().await;
        home.retry.as_ref().map(|timer| (timer.at, timer.delay))
    };
    // A successful read, a successful (empty) re-arm and a denied reset run meanwhile.
    let status = reply(Some(&runtime), Some(GUILD), &[], Call::Status).await;
    assert!(status.starts_with("Bump status (cycle 0)"), "{status}");
    runtime.rearm().await;
    runtime.retry_tick().await;
    let denied = reply(Some(&runtime), Some(GUILD), &[], Call::Reset).await;
    assert_eq!(denied, crate::bump::runtime::reset_reply_not_staff());
    assert_eq!(candidate(&runtime).await.unwrap(), before);
    {
        let home = runtime.home.lock().await;
        assert_eq!(
            home.retry.as_ref().map(|timer| (timer.at, timer.delay)),
            timer_before,
            "the candidate's timer is untouched"
        );
    }
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    rig.step(&runtime).await;
    assert_eq!(
        rig.full_row().unwrap().last_bumper,
        Some(MESSAGE.to_string())
    );
}

/// The startup hook runs the same explicit re-arm: terminal repair debt in one process life is
/// recovered by the next, with no automatic generation in between.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn startup_rearm_recovers_a_cycle_whose_repair_debt_went_terminal() {
    let rig = Rig::new();
    let first = rig.manual().await;
    first.observe(&message(MESSAGE)).await;
    let due = rig.t0 + INTERVAL;
    rig.inspect()
        .execute("UPDATE bump_state SET next_due_at = next_due_at + 1", [])
        .unwrap();
    let blocker = rig.hold_write_lock();
    for _ in 0..D1_ATTEMPTS {
        rig.step(&first).await;
    }
    assert_eq!(rig.count_alerts(REPAIR_EXHAUSTED), 1);
    assert_eq!(rig.jobs().len(), 1, "no automatic new generation");
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    drop(first);

    rig.time.set(rig.t0);
    let second = rig.runtime();
    let registry = rig.start(&second).await; // before_claims -> the explicit re-arm
    assert_eq!(
        rig.full_row().unwrap().next_due_at,
        Some(due),
        "the startup re-arm repaired the stored due time"
    );
    let job_id = rig.jobs()[0].id;
    rig.time.set(due);
    assert!(
        wait_for(
            || rig
                .job(job_id)
                .is_some_and(|job| job.state == JobState::Done),
            10
        )
        .await,
        "the recovered wake did not complete"
    );
    registry.stop().await;
    assert_eq!(rig.sent().len(), 1, "recovered exactly once");
    assert_eq!(rig.row().unwrap().reminded, 1);
}

/// A reset that wrote nothing (here: the staff check refuses it at the owner) neither absorbs
/// nor discharges the candidate. `reply` filters most of these earlier; the owner must not rely
/// on that.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_owner_level_refusal_keeps_the_candidate_and_its_budget() {
    let rig = Rig::new();
    let runtime = rig.manual().await;
    let blocker = rig.hold_write_lock();
    runtime.observe(&message(MESSAGE)).await;
    let before = candidate(&runtime).await.unwrap();
    let refused = runtime
        .operate_owned(Action::Change, |rt, owed, tick| {
            owed.reset(rt, StaffCheck::NotStaff, Some(GUILD), tick)
        })
        .await;
    assert!(matches!(refused, Ok(CommandOutcome::NotStaff { .. })));
    let wrong_guild = runtime
        .operate_owned(Action::Change, |rt, owed, tick| {
            owed.reset(rt, StaffCheck::Staff, Some(GUILD + 1), tick)
        })
        .await;
    assert!(matches!(wrong_guild, Ok(CommandOutcome::WrongGuild { .. })));
    assert_eq!(candidate(&runtime).await.unwrap(), before);
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    rig.step(&runtime).await;
    assert_eq!(
        rig.full_row().unwrap().last_bumper,
        Some(MESSAGE.to_string())
    );
    assert_eq!(rig.full_row().unwrap().cycle, 1, "no reset happened");
}
