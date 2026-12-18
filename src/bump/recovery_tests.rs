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
    /// When `hold` is set, a taken helper lock waits here instead of sleeping
    /// for 6s. The fixed sleep is what a late write can outlast.
    lock_gate: Arc<LockGate>,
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
            lock_gate: Arc::new(LockGate {
                hold: AtomicBool::new(false),
                release: std::sync::Mutex::new(false),
                cv: std::sync::Condvar::new(),
            }),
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
        self.locks_taken.fetch_add(1, SeqCst);
        let gate = Arc::clone(&self.lock_gate);
        let hold = gate.hold.load(SeqCst);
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
        queue::get(&self.inspect(), id).unwrap()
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
    /// `reads_before` is the bump-clock count just before this claim is released.
    /// The claim reads the clock, then marks. The staff alert after `storage_busy`
    /// reads it again, still before the runner records the retry. Releasing on
    /// that second read lets the acknowledgement land, and the caller must not
    /// advance the fake clock until it has observed `Pending`.
    async fn hold_lock_until_busy_mark_fails(&self, reads_before: usize) {
        assert!(
            wait_for(|| self.time.locks_taken.load(SeqCst) >= 1, 10).await,
            "handler did not take the busy lock"
        );
        let failed = wait_for(
            || self.time.clock_reads.load(SeqCst) >= reads_before + 2,
            20,
        )
        .await;
        assert!(
            failed,
            "busy mark did not fail while the lock was held; reads={}",
            self.time.clock_reads.load(SeqCst)
        );
        self.time.release_held_lock();
    }

    async fn drive_to_terminal(&self, runtime: &Arc<BumpRuntime>, id: i64, max_rounds: usize) {
        for _ in 0..max_rounds {
            let not_running = wait_for(
                || self.job(id).is_some_and(|j| j.state != JobState::Running),
                25,
            )
            .await;
            assert!(
                not_running,
                "timed out waiting for job {id} to leave running: {:?}",
                self.job(id)
            );
            let Some(current) = self.job(id) else {
                panic!("job {id} disappeared before reaching terminal");
            };
            if current.state.is_terminal() {
                return;
            }
            let before_attempts = current.attempts;
            self.time.advance(300);
            runtime.retry_signal.notify_one();
            let progressed = wait_for(
                || {
                    self.job(id)
                        .is_some_and(|j| j.attempts > before_attempts || j.state.is_terminal())
                },
                10,
            )
            .await;
            assert!(
                progressed,
                "timed out waiting for runner to reclaim job {id}: {:?}",
                self.job(id)
            );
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
    let reads_before = rig.time.clock_reads.load(SeqCst);
    rig.time.lock_reads_left.store(1, SeqCst);
    rig.time.set(due);
    rig.hold_lock_until_busy_mark_fails(reads_before).await;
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
    let reads_before = rig.time.clock_reads.load(SeqCst);
    rig.time.lock_reads_left.store(1, SeqCst);
    rig.time.set(after_first.due_at);
    rig.hold_lock_until_busy_mark_fails(reads_before).await;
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
        "exhaustion alert not delivered"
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

    rig.time.skew_once.store(1, SeqCst);
    rig.time.set(due);
    assert!(
        wait_for(|| rig.time.skew_once.load(SeqCst) == 0, 10).await,
        "handler did not run"
    );
    rig.settle(job_id).await;
    assert!(
        runtime.home.lock().await.retry.is_some(),
        "early wake must not clear retry"
    );
    assert!(!rig.has_alert("not_yet_due"));
    registry.stop().await;
}
