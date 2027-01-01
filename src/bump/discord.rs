//! W3c adapters and the single serialized owner of the home guild's bump cycle.

use super::policy::{BumpConfig, MessageFacts};
use super::repository::Repository;
use super::runtime::{
    BoxFuture, Clock, CommandOutcome, ConfirmOutcome, JobQueue, JobRequest, RearmOutcome, Reminder,
    ReminderChannel, ReminderJob, Runtime, RuntimeError, ScheduleOutcome, StaffCheck, KIND_TABLE,
};
use crate::features::{BumpPlan, Feature, FeaturePlan, JobSignal};
use crate::jobs::{queue, runner};
use crate::safeword::discord::StoreSpec;
use crate::settings::Mode;
use crate::welcome::discord::{AlertPost, FloodControlledAlerter, SystemUnixClock, UnixClock};
use crate::welcome::runtime::StaffAlerter;
use crate::{Context, Error};
use poise::serenity_prelude as s;
use s::Mentionable;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::{Mutex, Notify};

pub const FEATURE_NAME: &str = "bump";
const UNAVAILABLE: &str = "bump_unavailable";

impl Clock for SystemUnixClock {
    fn now(&self) -> i64 {
        self.now_secs()
    }
}

struct AlertClock(Arc<dyn Clock>);
impl UnixClock for AlertClock {
    fn now_secs(&self) -> i64 {
        self.0.now()
    }
}

struct BumpPost {
    inner: Box<dyn AlertPost>,
    #[cfg(test)]
    fallback: Option<Arc<std::sync::Mutex<Vec<String>>>>,
}

impl AlertPost for BumpPost {
    fn post(&self, channel_id: u64, text: &str) {
        let code = text.strip_prefix("welcome alert: ").unwrap_or("unknown");
        if channel_id == 0 {
            let line = format!("Bump operation failed ({code}).");
            eprintln!("{line}");
            #[cfg(test)]
            if let Some(fallback) = &self.fallback {
                fallback.lock().unwrap().push(line);
            }
        } else {
            self.inner.post(channel_id, &format!("bump alert: {code}"));
        }
    }
}

struct SerenityBumpAlert(Arc<s::Http>);

impl AlertPost for SerenityBumpAlert {
    fn post(&self, channel_id: u64, text: &str) {
        let http = self.0.clone();
        let message = s::CreateMessage::new()
            .content(text)
            .allowed_mentions(s::CreateAllowedMentions::new());
        tokio::spawn(async move {
            if s::ChannelId::new(channel_id)
                .send_message(&http, message)
                .await
                .is_err()
            {
                eprintln!("Bump staff alert failed (alert_send_failed).");
            }
        });
    }
}

struct SerenityChannel {
    http: Arc<s::Http>,
    channel: s::ChannelId,
    role: s::RoleId,
}

impl SerenityChannel {
    fn payload(&self, reminder: &Reminder) -> s::CreateMessage {
        s::CreateMessage::new()
            .content(format!("{} {}", reminder.content, self.role.mention()))
            .allowed_mentions(s::CreateAllowedMentions::new().roles([self.role]))
    }
}

impl ReminderChannel for SerenityChannel {
    fn send(&self, reminder: &Reminder) -> BoxFuture<'_, Result<(), RuntimeError>> {
        let message = self.payload(reminder);
        Box::pin(async move {
            tokio::time::timeout(
                Duration::from_secs(8),
                self.channel.send_message(&self.http, message),
            )
            .await
            .map_err(|_| RuntimeError::SendFailed)?
            .map(|_| ())
            .map_err(|_| RuntimeError::SendFailed)
        })
    }
}

// rusqlite::Connection is Send but not Sync. Keep the queue connection behind a
// synchronous mutex; the owner only uses it on a blocking thread.
struct QueueAdapter(std::sync::Mutex<rusqlite::Connection>);

struct QueueAt<'a> {
    queue: Option<&'a QueueAdapter>,
    now: i64,
}

impl JobQueue for QueueAt<'_> {
    fn schedule(&self, request: &JobRequest) -> Result<ScheduleOutcome, RuntimeError> {
        let conn = self
            .queue
            .ok_or(RuntimeError::QueueRefused)?
            .0
            .lock()
            .map_err(|_| RuntimeError::QueueRefused)?;
        let new = queue::NewJob {
            kind: request.kind,
            dedupe_key: &request.dedupe_key,
            payload_json: &request.payload_json,
            due_at: request.due_at,
        };
        match queue::schedule(&conn, &new, self.now).map_err(|_| RuntimeError::QueueRefused)? {
            queue::ScheduleOutcome::Created { .. } => Ok(ScheduleOutcome::Created),
            queue::ScheduleOutcome::Duplicate { state, .. } => {
                Ok(ScheduleOutcome::Duplicate { state })
            }
        }
    }

    fn claim_due(&self, now: i64, limit: u32) -> Result<Vec<ReminderJob>, RuntimeError> {
        let conn = self
            .queue
            .ok_or(RuntimeError::QueueRefused)?
            .0
            .lock()
            .map_err(|_| RuntimeError::QueueRefused)?;
        let batch = queue::claim_due(&conn, now, limit).map_err(|_| RuntimeError::QueueRefused)?;
        Ok(batch
            .claimed
            .iter()
            .filter_map(ReminderJob::from_claimed)
            .collect())
    }
}

struct Store {
    repo: Repository,
    queue: Option<QueueAdapter>,
}

/// Owner decision D-1: one unresolved episode gets this many attempts, the first included.
/// Attempts are counted, never elapsed time, and new traffic cannot buy a fresh budget.
const MAX_ATTEMPTS: u32 = 10;
/// The longest wait between two attempts of one debt.
const MAX_BACKOFF_SECS: i64 = 300;
const CONFIRMATION_DROPPED: &str = "bump_confirmation_dropped";
const REPAIR_EXHAUSTED: &str = "bump_storage_retry_exhausted";
const RETRY_EXHAUSTED: &str = "bump_reminder_retry_exhausted";
/// The reply for a reset whose row committed but whose wake-up could not be scheduled: the
/// schedule is repaired in the background, so staff must not repeat a committed reset.
const RESET_COMMITTED_PENDING: &str = "bump_reset_committed_schedule_pending";

/// What the retry worker reads: when the next attempt of any debt is due. It is derived from
/// the debts by [`Owed::timer`] and never set on its own, so a timer can only exist while a
/// debt does.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Retry {
    at: i64,
    delay: i64,
}

/// The one validated confirmation the owner holds because its row write has not committed.
///
/// It lives in memory only (owner decision D-3) and holds the least the policy needs to
/// decide it again. `observed_at` fixes the cycle start and the deadline of the winner and is
/// never compared with another time; the numeric message id alone decides precedence.
struct Candidate {
    facts: MessageFacts,
    observed_at: i64,
    /// Failed attempts so far, the first included.
    failed: u32,
    delay: i64,
    next_at: i64,
}

/// A committed row whose wake-up could not be scheduled. Only the current row is repaired.
struct Repair {
    /// Failed `StorageBusy` attempts. A queue refusal keeps its own capped, uncounted backoff.
    failed: u32,
    delay: i64,
    next_at: i64,
}

/// What the owner owes beyond its database row. Each debt has its own budget and its own
/// terminal transition; neither resets the other.
#[derive(Default)]
struct Owed {
    candidate: Option<Candidate>,
    repair: Option<Repair>,
    /// Failures to alert in `finish`, in the order they happened. Filled by the helpers so
    /// that no failure is lost when a later step of the same operation succeeds.
    errors: Vec<RuntimeError>,
    /// Terminal diagnostics, each emitted once at its transition.
    codes: Vec<&'static str>,
}

/// One operation's clock: the reading under the owner and a monotonic start, so the next
/// attempt is timed from the COMPLETION of this one even when a busy wait took seconds.
#[derive(Clone, Copy)]
struct Tick {
    now: i64,
    started: std::time::Instant,
    live: bool,
}

impl Tick {
    fn done(&self) -> i64 {
        let elapsed = i64::try_from(self.started.elapsed().as_secs()).unwrap_or(i64::MAX);
        self.now.saturating_add(elapsed)
    }
}

fn next_delay(previous: i64) -> i64 {
    if previous <= 0 {
        1
    } else {
        previous.saturating_mul(2).min(MAX_BACKOFF_SECS)
    }
}

enum Attempt {
    /// The candidate no longer owes anything: committed, already seen, or no longer valid.
    Resolved,
    /// Contention again, budget left: it stays and is timed from this attempt's completion.
    Retained,
    /// The episode ended: the budget ran out or the error is not retryable.
    Lost,
}

impl Owed {
    fn timer(&self) -> Option<Retry> {
        // While a candidate waits it owns the timer: repair of the older row runs after it is
        // resolved, so no timer may fire for work that cannot run yet.
        if let Some(candidate) = &self.candidate {
            return Some(Retry {
                at: candidate.next_at,
                delay: candidate.delay,
            });
        }
        self.repair.as_ref().map(|repair| Retry {
            at: repair.next_at,
            delay: repair.delay,
        })
    }

    /// Hold a repair debt for the current row that is due immediately.
    fn reconcile(&mut self, now: i64) {
        if self.repair.is_none() {
            self.repair = Some(Repair {
                failed: 0,
                delay: 0,
                next_at: now,
            });
        }
    }

    /// Apply one attempt of the candidate. The row commit alone discharges it, before any
    /// scheduling is tried.
    fn run_candidate(
        &mut self,
        rt: &mut Runtime<'_>,
        mut candidate: Candidate,
        tick: Tick,
    ) -> Attempt {
        match rt.confirm(&candidate.facts, candidate.observed_at) {
            Ok(ConfirmOutcome::Written { schedule, .. }) => {
                match schedule {
                    Ok(()) => self.repair = None,
                    Err(error) => self.schedule_failed(error, tick),
                }
                Attempt::Resolved
            }
            Ok(ConfirmOutcome::NotWritten { schedule, .. }) => {
                if let Err(error) = schedule {
                    self.schedule_failed(error, tick);
                }
                Attempt::Resolved
            }
            Err(RuntimeError::StorageBusy) => {
                self.errors.push(RuntimeError::StorageBusy);
                candidate.failed += 1;
                if candidate.failed >= MAX_ATTEMPTS {
                    // Terminal transition (D-3): the unpersisted candidate is given up. A row
                    // that was persisted before it may still be owed, so repair it separately.
                    self.codes.push(CONFIRMATION_DROPPED);
                    self.reconcile(tick.now);
                    return Attempt::Lost;
                }
                candidate.delay = next_delay(candidate.delay);
                candidate.next_at = tick.done().saturating_add(candidate.delay);
                self.candidate = Some(candidate);
                Attempt::Retained
            }
            Err(error) => {
                // Not retryable: reported once, never replayed, nothing claimed as persisted.
                self.errors.push(error);
                Attempt::Lost
            }
        }
    }

    /// The row committed and its wake-up could not be scheduled: that is schedule debt.
    fn schedule_failed(&mut self, error: RuntimeError, tick: Tick) {
        self.errors.push(error);
        self.repair_failed(error, tick, false);
    }

    /// One failed attempt to schedule the current row. `grow` doubles an existing backoff
    /// (the failed attempt was the debt's own retry); a first failure always starts at 1 s.
    fn repair_failed(&mut self, error: RuntimeError, tick: Tick, grow: bool) {
        match error {
            RuntimeError::QueueRefused => match &mut self.repair {
                Some(repair) => {
                    if grow {
                        repair.delay = next_delay(repair.delay);
                        repair.next_at = tick.done().saturating_add(repair.delay);
                    }
                }
                None => {
                    self.repair = Some(Repair {
                        failed: 0,
                        delay: 1,
                        next_at: tick.done().saturating_add(1),
                    });
                }
            },
            RuntimeError::StorageBusy => {
                let repair = self.repair.get_or_insert(Repair {
                    failed: 0,
                    delay: 0,
                    next_at: tick.now,
                });
                repair.failed += 1;
                if repair.failed >= MAX_ATTEMPTS {
                    // Terminal transition (D-2): the job stays unmarked for an explicit or
                    // startup re-arm; no timer and no new generation is created.
                    self.repair = None;
                    self.codes.push(REPAIR_EXHAUSTED);
                } else {
                    repair.delay = next_delay(repair.delay);
                    repair.next_at = tick.done().saturating_add(repair.delay);
                }
            }
            // D-4: every other error is not retryable, so its retry stops.
            _ => self.repair = None,
        }
    }

    fn rearm_result(&mut self, result: &Result<RearmOutcome, RuntimeError>, tick: Tick) {
        match result {
            Ok(_) => self.repair = None,
            Err(error) => self.repair_failed(*error, tick, true),
        }
    }

    /// The debt bookkeeping of an operation that does not manage its own debts.
    fn after_generic(&mut self, action: Action, error: Option<RuntimeError>, tick: Tick) {
        match (action, error) {
            (Action::Rearm, outcome) => match outcome {
                None => self.repair = None,
                Some(error) => self.repair_failed(error, tick, true),
            },
            (_, Some(RuntimeError::QueueRefused)) => {
                self.repair_failed(RuntimeError::QueueRefused, tick, false);
            }
            _ => {}
        }
    }

    /// Admit a message that reached the owner. Invalid traffic changes nothing. A valid id is
    /// compared with the retained candidate by number alone, before any write is tried.
    fn admit(
        &mut self,
        rt: &mut Runtime<'_>,
        facts: MessageFacts,
        observed_at: i64,
        tick: Tick,
    ) -> Result<(), RuntimeError> {
        if !tick.live {
            return rt.observe(&facts, observed_at).map(|_| ());
        }
        if rt.screen(&facts).is_some() {
            return Ok(());
        }
        let facts = rt.minimal_facts(&facts);
        if let Some(held) = self.candidate.as_mut() {
            // Lower cannot overtake, equal keeps the original time, higher replaces as one
            // justified supersession. No attempt, no new backoff, no new budget.
            if facts.message_id > held.facts.message_id {
                held.facts = facts;
                held.observed_at = observed_at;
            }
            return Ok(());
        }
        let candidate = Candidate {
            facts,
            observed_at,
            failed: 0,
            delay: 0,
            next_at: tick.now,
        };
        self.run_candidate(rt, candidate, tick);
        Ok(())
    }

    /// A staff reset. Only a reset that wrote the row can supersede the candidate; the same
    /// save absorbs its id, and the candidate is discharged even if scheduling then fails.
    fn reset(
        &mut self,
        rt: &mut Runtime<'_>,
        staff: StaffCheck,
        guild: Option<u64>,
        tick: Tick,
    ) -> Result<CommandOutcome, RuntimeError> {
        if !tick.live {
            return rt.reset(staff, guild, tick.now);
        }
        let absorb = self.candidate.as_ref().map(|held| held.facts.message_id);
        let report = rt.reset_absorbing(staff, guild, tick.now, absorb)?;
        if !report.committed {
            return Ok(report.outcome);
        }
        self.candidate = None;
        match report.schedule {
            Ok(()) => {
                self.repair = None;
                Ok(report.outcome)
            }
            Err(error) => {
                self.schedule_failed(error, tick);
                Ok(CommandOutcome::Done {
                    reply: RESET_COMMITTED_PENDING.into(),
                })
            }
        }
    }

    /// A claimed wake whose cycle would send now. A newer admitted confirmation has priority
    /// over sending an older owed cycle: resolve it first, or make the wake wait.
    fn before_send(&mut self, rt: &mut Runtime<'_>, tick: Tick) -> Result<(), RuntimeError> {
        let Some(candidate) = self.candidate.take() else {
            return Ok(());
        };
        if candidate.next_at > tick.now {
            let retry_in = candidate.next_at - tick.now;
            self.candidate = Some(candidate);
            return Err(RuntimeError::ConfirmationPending { retry_in });
        }
        match self.run_candidate(rt, candidate, tick) {
            Attempt::Resolved | Attempt::Lost => Ok(()),
            Attempt::Retained => {
                let at = self
                    .candidate
                    .as_ref()
                    .map_or(tick.now, |held| held.next_at);
                Err(RuntimeError::ConfirmationPending {
                    retry_in: at.saturating_sub(tick.now).max(1),
                })
            }
        }
    }

    /// One retry tick. The candidate goes first when it is due and its failure is kept
    /// whatever the schedule repair then does. Repair of the older row waits until no
    /// candidate is retained, unless the caller asked for an explicit re-arm.
    fn step(
        &mut self,
        rt: &mut Runtime<'_>,
        tick: Tick,
        explicit: bool,
    ) -> Result<RearmOutcome, RuntimeError> {
        if !tick.live {
            return rt.rearm(tick.now);
        }
        if self
            .candidate
            .as_ref()
            .is_some_and(|held| held.next_at <= tick.now)
        {
            if let Some(candidate) = self.candidate.take() {
                self.run_candidate(rt, candidate, tick);
            }
        }
        if !explicit {
            let repair_due = self
                .repair
                .as_ref()
                .is_some_and(|repair| repair.next_at <= tick.now);
            if self.candidate.is_some() || !repair_due {
                return Ok(RearmOutcome::NothingToDo);
            }
        }
        let result = rt.rearm(tick.now);
        self.rearm_result(&result, tick);
        result
    }
}

struct Home {
    store: Option<Store>,
    alerts: FloodControlledAlerter<AlertClock, BumpPost>,
    retry: Option<Retry>,
    owed: Owed,
}

struct Ports {
    channel: Box<dyn ReminderChannel>,
    clock: Arc<dyn Clock>,
    alerts: Box<dyn AlertPost>,
    #[cfg(test)]
    fallback_alerts: Option<Arc<std::sync::Mutex<Vec<String>>>>,
}

pub struct BumpRuntime {
    plan: BumpPlan,
    policy: BumpConfig,
    store: StoreSpec,
    clock: Arc<dyn Clock>,
    channel: Box<dyn ReminderChannel>,
    alert_channel: Option<u64>,
    home: Arc<Mutex<Home>>,
    wake: OnceLock<JobSignal>,
    retry_signal: Arc<Notify>,
}

pub fn build(plan: &FeaturePlan, store: StoreSpec, http: Arc<s::Http>) -> Option<Arc<BumpRuntime>> {
    let bump = plan.bump.clone()?;
    let channel = SerenityChannel {
        http: http.clone(),
        channel: s::ChannelId::new(bump.settings.channel_id?),
        role: s::RoleId::new(bump.settings.role_id?),
    };
    BumpRuntime::new(
        bump,
        store,
        plan.staff_alert_channel,
        Ports {
            channel: Box::new(channel),
            clock: Arc::new(SystemUnixClock),
            alerts: Box::new(SerenityBumpAlert(http)),
            #[cfg(test)]
            fallback_alerts: None,
        },
    )
}

impl BumpRuntime {
    fn new(
        plan: BumpPlan,
        store: StoreSpec,
        alert_channel: Option<u64>,
        ports: Ports,
    ) -> Option<Arc<Self>> {
        let policy = plan.settings.policy_config().ok()?;
        Some(Arc::new(Self {
            plan,
            policy,
            store,
            alert_channel,
            channel: ports.channel,
            home: Arc::new(Mutex::new(Home {
                store: None,
                alerts: FloodControlledAlerter::new(
                    AlertClock(ports.clock.clone()),
                    BumpPost {
                        inner: ports.alerts,
                        #[cfg(test)]
                        fallback: ports.fallback_alerts,
                    },
                ),
                retry: None,
                owed: Owed::default(),
            })),
            clock: ports.clock,
            wake: OnceLock::new(),
            retry_signal: Arc::new(Notify::new()),
        }))
    }

    fn live(&self) -> bool {
        self.plan.settings.effective_mode() == Mode::Live
    }

    async fn open(&self) -> Result<(), &'static str> {
        let spec = self.store.clone();
        let store = tokio::task::spawn_blocking(move || {
            let path = spec.path.as_deref().ok_or("unusable_setting")?;
            let repo = Repository::open(path, &spec.reserved).map_err(|err| err.code())?;
            let conn = crate::storage::open(path, &spec.reserved).map_err(|err| err.code())?;
            Ok::<_, &'static str>(Store {
                repo,
                queue: Some(QueueAdapter(std::sync::Mutex::new(conn))),
            })
        })
        .await
        .map_err(|_| "open_task_failed")??;
        self.home.lock().await.store = Some(store);
        Ok(())
    }

    // Move the shared owner and its lock into the blocking task. Cancellation of the
    // async caller cannot let another operation pass it before its commit/send.
    async fn operate<T: Send + 'static>(
        self: &Arc<Self>,
        action: Action,
        f: impl FnOnce(&mut Runtime<'_>, i64) -> Result<T, RuntimeError> + Send + 'static,
    ) -> Result<T, RuntimeError> {
        self.operate_owned(action, move |runtime, owed, tick| {
            let result = f(runtime, tick.now);
            if tick.live {
                owed.after_generic(action, result.as_ref().err().copied(), tick);
            }
            result
        })
        .await
    }

    // The owner-aware form: the closure also sees what the owner owes. Used by the actions
    // that retain, replay or supersede a confirmation; `operate` stays for the rest.
    async fn operate_owned<T: Send + 'static>(
        self: &Arc<Self>,
        action: Action,
        f: impl FnOnce(&mut Runtime<'_>, &mut Owed, Tick) -> Result<T, RuntimeError> + Send + 'static,
    ) -> Result<T, RuntimeError> {
        let this = self.clone();
        let handle = tokio::runtime::Handle::current();
        let mut guard = self.home.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let home: &mut Home = &mut guard;
            if home.store.is_none() && !this.live() {
                // Shadow does not open or migrate the persistent database or start workers.
                let conn = rusqlite::Connection::open_in_memory()
                    .map_err(|_| RuntimeError::CorruptState)?;
                home.store = Some(Store {
                    repo: Repository::new(conn)?,
                    queue: None,
                });
            }
            let store = home.store.as_mut().ok_or(RuntimeError::Disabled)?;
            let now = this.clock.now();
            let tick = Tick {
                now,
                started: std::time::Instant::now(),
                live: this.live(),
            };
            let queue = QueueAt {
                queue: store.queue.as_ref(),
                now,
            };
            let result = f(
                &mut Runtime {
                    settings: &this.plan.settings,
                    config: this.policy.clone(),
                    repo: &mut store.repo,
                    queue: &queue,
                    channel: this.channel.as_ref(),
                },
                &mut home.owed,
                tick,
            );
            if tick.live {
                let _entered = handle.enter();
                this.finish(home, action, result.as_ref().err().copied());
            }
            result
        })
        .await
        .map_err(|_| RuntimeError::CorruptState)?
    }

    fn finish(&self, home: &mut Home, action: Action, error: Option<RuntimeError>) {
        let channel = self.alert_channel.unwrap_or(0);
        let mut failed = false;
        // Failures the helpers kept first, then the operation's own: none is swallowed
        // because a later step of the same operation succeeded.
        let kept = std::mem::take(&mut home.owed.errors);
        for error in kept.into_iter().chain(error) {
            failed = true;
            if !matches!(
                error,
                RuntimeError::NotYetDue { .. } | RuntimeError::ConfirmationPending { .. }
            ) {
                home.alerts.alert(channel, error.code());
            }
        }
        for code in std::mem::take(&mut home.owed.codes) {
            home.alerts.alert(channel, code);
        }
        self.sync_timer(home);
        if !failed && action != Action::Read {
            if let Some(wake) = self.wake.get() {
                wake();
            }
        }
    }

    /// Make the worker's timer reflect the debts. A timer exists only while a debt does.
    fn sync_timer(&self, home: &mut Home) {
        let timer = home.owed.timer();
        if timer != home.retry {
            home.retry = timer;
            if timer.is_some() {
                self.retry_signal.notify_one();
            }
        }
    }

    // The explicit re-arm (startup hook, tests): a repair attempt whether or not its timer is
    // due, after any candidate that is due.
    async fn rearm(self: &Arc<Self>) {
        self.run_step(true).await;
    }

    // The retry worker's tick: only what is due, in order, candidate before repair.
    async fn retry_tick(self: &Arc<Self>) {
        self.run_step(false).await;
    }

    async fn run_step(self: &Arc<Self>, explicit: bool) {
        let _ = self
            .operate_owned(Action::Rearm, move |runtime, owed, tick| {
                owed.step(runtime, tick, explicit)
            })
            .await;
    }

    async fn observe(self: &Arc<Self>, msg: &s::Message) {
        if msg.guild_id.map(|id| id.get()) != self.plan.settings.guild_id
            || Some(msg.channel_id.get()) != self.plan.settings.channel_id
            || Some(msg.author.id.get()) != self.plan.settings.bot_id
        {
            return;
        }
        let facts = message_facts(msg);
        // The arrival time is sampled once, on receipt, and fixes the deadline only. Its order
        // against a reset or a claim is decided by admission to the owner, never by this value.
        let observed_at = self.clock.now();
        let _ = self
            .operate_owned(Action::Change, move |runtime, owed, tick| {
                owed.admit(runtime, facts, observed_at, tick)
            })
            .await;
    }

    async fn dispatch_job(self: &Arc<Self>, job: queue::ClaimedJob) -> runner::HandlerResult {
        let Some(job) = ReminderJob::from_claimed(&job) else {
            return Ok(());
        };
        let handle = tokio::runtime::Handle::current();
        self.operate_owned(Action::Read, move |runtime, owed, tick| {
            // A newer admitted confirmation takes priority over sending an older owed cycle.
            if tick.live && owed.candidate.is_some() && runtime.wake_owes_send(tick.now, &job)? {
                owed.before_send(runtime, tick)?;
            }
            handle.block_on(runtime.run_reminder(tick.now, &job))
        })
        .await
        .map(|_| ())
        .map_err(|err| match err {
            RuntimeError::StorageBusy => runner::HandlerError::retry_after(err.code(), 1),
            RuntimeError::NotYetDue { retry_in }
            | RuntimeError::ConfirmationPending { retry_in } => {
                runner::HandlerError::retry_after(err.code(), retry_in.max(1))
            }
            other => runner::HandlerError::terminal(other.code()),
        })
    }

    fn observe_final_outcome(self: &Arc<Self>, outcome: runner::FinalOutcome) {
        let runner::FinalOutcome::Failed { code } = outcome else {
            return;
        };
        let waiting = code == (RuntimeError::ConfirmationPending { retry_in: 0 }).code();
        if code != RuntimeError::StorageBusy.code()
            && code != (RuntimeError::NotYetDue { retry_in: 0 }).code()
            && !waiting
        {
            return;
        }
        let runtime = self.clone();
        tokio::spawn(async move {
            let mut home = runtime.home.lock().await;
            home.alerts
                .alert(runtime.alert_channel.unwrap_or(0), RETRY_EXHAUSTED);
            if waiting {
                // The wake gave up while a newer confirmation was still unresolved. Its cycle
                // is still owed, so repair it once the candidate is resolved: the timer that
                // existed for the failed job is gone, and nothing else would.
                home.owed.reconcile(runtime.clock.now());
                runtime.sync_timer(&mut home);
            }
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Read,
    Change,
    Rearm,
}

pub(crate) fn message_facts(msg: &s::Message) -> MessageFacts {
    let mut parts = Vec::new();
    for embed in &msg.embeds {
        parts.extend(embed.title.as_deref());
        parts.extend(embed.description.as_deref());
        for field in &embed.fields {
            parts.extend([field.name.as_str(), field.value.as_str()]);
        }
        parts.extend(embed.footer.as_ref().map(|footer| footer.text.as_str()));
    }
    // Discord interaction replies may carry a webhook id. Keep ordinary webhooks blocked.
    #[allow(
        deprecated,
        reason = "Discord may send only the legacy interaction field"
    )]
    let is_webhook =
        msg.webhook_id.is_some() && msg.interaction_metadata.is_none() && msg.interaction.is_none();
    MessageFacts {
        message_id: msg.id.get(),
        guild_id: msg.guild_id.map(|id| id.get()),
        channel_id: msg.channel_id.get(),
        author_id: msg.author.id.get(),
        author_is_bot: msg.author.bot,
        is_webhook,
        content: msg.content.clone(),
        embeds_text: parts.join("\n"),
        interaction_name: None,
    }
}

pub struct BumpHook {
    runtime: Arc<BumpRuntime>,
    retry_task: OnceLock<tokio::task::JoinHandle<()>>,
}

impl BumpHook {
    pub fn new(runtime: Arc<BumpRuntime>) -> Self {
        Self {
            runtime,
            retry_task: OnceLock::new(),
        }
    }
}

impl Drop for BumpHook {
    fn drop(&mut self) {
        if let Some(task) = self.retry_task.get() {
            task.abort();
        }
    }
}

impl<X: Sync, D: Sync> Feature<X, D> for BumpHook {
    fn name(&self) -> &'static str {
        FEATURE_NAME
    }
    fn enabled(&self) -> bool {
        self.runtime.plan.settings.effective_mode() != Mode::Off
    }
    fn needs_core_db(&self) -> bool {
        self.runtime.live()
    }

    fn core_db_ready<'a>(
        &'a self,
        _: &'a tokio_rusqlite::Connection,
    ) -> BoxFuture<'a, Result<(), &'static str>> {
        Box::pin(self.runtime.open())
    }

    fn register_jobs(&self, registry: &mut runner::Registry) -> Result<(), runner::RunnerError> {
        for &(kind, policy) in KIND_TABLE {
            let runtime = self.runtime.clone();
            registry.register(kind, policy, move |job| {
                let runtime = runtime.clone();
                async move { runtime.dispatch_job(job).await }
            })?;
            let runtime = self.runtime.clone();
            registry.observe_final(kind, move |outcome| {
                let runtime = runtime.clone();
                async move {
                    runtime.observe_final_outcome(outcome);
                }
            })?;
        }
        Ok(())
    }

    fn before_claims(&self) -> BoxFuture<'_, ()> {
        Box::pin(self.runtime.rearm())
    }

    fn jobs_stopping(&self) {
        if let Some(task) = self.retry_task.get() {
            task.abort();
        }
    }

    fn jobs_started(&self, wake: JobSignal) {
        if self.runtime.wake.set(wake).is_err() {
            return;
        }
        let runtime = self.runtime.clone();
        let _ = self.retry_task.set(tokio::spawn(async move {
            loop {
                let at = runtime
                    .home
                    .lock()
                    .await
                    .retry
                    .as_ref()
                    .map(|retry| retry.at);
                match at {
                    None => runtime.retry_signal.notified().await,
                    Some(at) if at <= runtime.clock.now() => {
                        runtime.retry_tick().await;
                        // A wall clock that stepped back can leave a timer no tick can serve
                        // yet. Never spin on it: wait for a nudge or a second.
                        let unchanged = runtime
                            .home
                            .lock()
                            .await
                            .retry
                            .as_ref()
                            .is_some_and(|retry| retry.at == at);
                        if unchanged {
                            tokio::select! {
                                () = runtime.retry_signal.notified() => {},
                                () = tokio::time::sleep(Duration::from_secs(1)) => {},
                            }
                        }
                    }
                    Some(at) => {
                        let delay = at.saturating_sub(runtime.clock.now()).clamp(1, 300);
                        tokio::select! {
                            () = runtime.retry_signal.notified() => {},
                            () = tokio::time::sleep(Duration::from_secs(delay as u64)) => {},
                        }
                    }
                }
            }
        }));
    }

    fn handle<'a>(
        &'a self,
        _: &'a X,
        event: &'a s::FullEvent,
        _: &'a D,
        _: Option<u64>,
        _: Option<&'a tokio_rusqlite::Connection>,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let s::FullEvent::Message { new_message } = event {
                self.runtime.observe(new_message).await;
            }
        })
    }
}

#[derive(Clone, Copy)]
pub enum Call {
    Status,
    Reset,
}

pub async fn reply(
    runtime: Option<&Arc<BumpRuntime>>,
    guild: Option<u64>,
    roles: &[s::RoleId],
    call: Call,
) -> String {
    let Some(runtime) = runtime else {
        return UNAVAILABLE.into();
    };
    if guild != Some(runtime.policy.guild_id()) {
        return super::runtime::command_reply_wrong_guild();
    }
    let staff = match runtime
        .plan
        .staff_role
        .filter(|id| *id != 0 && Some(*id) != guild)
    {
        Some(role) if roles.contains(&s::RoleId::new(role)) => StaffCheck::Staff,
        _ => StaffCheck::NotStaff,
    };
    if matches!(call, Call::Reset) && staff == StaffCheck::NotStaff {
        return super::runtime::reset_reply_not_staff();
    }
    let result = match call {
        Call::Status => {
            runtime
                .operate(Action::Read, move |runtime, now| runtime.status(guild, now))
                .await
        }
        Call::Reset => {
            runtime
                .operate_owned(Action::Change, move |runtime, owed, tick| {
                    owed.reset(runtime, staff, guild, tick)
                })
                .await
        }
    };
    match result {
        Ok(
            CommandOutcome::Done { reply }
            | CommandOutcome::WrongGuild { reply }
            | CommandOutcome::NotStaff { reply }
            | CommandOutcome::Disabled { reply }
            | CommandOutcome::Failed { reply },
        ) => reply,
        Err(error) => error.code().into(),
    }
}

async fn command(ctx: Context<'_>, call: Call) -> Result<(), Error> {
    let runtime = ctx.data().wired.bump.as_ref();
    let guild = ctx.guild_id().map(|id| id.get());
    if runtime.is_some_and(|r| guild == Some(r.policy.guild_id()))
        && ctx.defer_ephemeral().await.is_err()
    {
        eprintln!("Bump command reply failed (reply_failed).");
        return Ok(());
    }
    let member = if matches!(call, Call::Reset)
        && runtime
            .is_some_and(|r| guild == Some(r.policy.guild_id()) && r.plan.staff_role.is_some())
    {
        ctx.author_member().await
    } else {
        None
    };
    let roles = member.as_deref().map_or(&[][..], |m| m.roles.as_slice());
    let text = reply(runtime, guild, roles, call).await;
    if ctx.send(ephemeral_reply(text)).await.is_err() {
        eprintln!("Bump command reply failed (reply_failed).");
    }
    Ok(())
}

fn ephemeral_reply(text: String) -> poise::CreateReply {
    poise::CreateReply::default().content(text).ephemeral(true)
}

/// Bump reminder cycle commands.
#[poise::command(
    slash_command,
    guild_only,
    subcommands("status", "reset"),
    subcommand_required
)]
pub async fn bump(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// Show the current reminder cycle.
#[poise::command(slash_command, guild_only)]
async fn status(ctx: Context<'_>) -> Result<(), Error> {
    command(ctx, Call::Status).await
}

/// Start a new reminder cycle (staff only).
#[poise::command(slash_command, guild_only)]
async fn reset(ctx: Context<'_>) -> Result<(), Error> {
    command(ctx, Call::Reset).await
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::features::{
        Features, GuildFilter, JobStarter, Settings, StartRequest, StartedJobs, TokioJobStarter,
    };
    use crate::jobs::queue::JobState;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering::SeqCst};

    const GUILD: u64 = 910_101;
    const CHANNEL: u64 = 910_102;
    const ROLE: u64 = 910_103;
    const BOT: u64 = 910_104;
    const STAFF: u64 = 910_105;
    const ALERT: u64 = 910_106;
    const MESSAGE: u64 = 910_107;
    const FOREIGN: u64 = 910_108;
    const MARKER: &str = "synthetic-success-marker";

    struct TestClock(AtomicI64);
    impl Clock for TestClock {
        fn now(&self) -> i64 {
            self.0.load(SeqCst)
        }
    }

    #[derive(Default)]
    struct Outbox {
        reminders: std::sync::Mutex<Vec<Reminder>>,
        alerts: std::sync::Mutex<Vec<(u64, String)>>,
        fail: AtomicBool,
        pause: AtomicBool,
        entered: Notify,
        release: Notify,
    }

    impl ReminderChannel for Arc<Outbox> {
        fn send(&self, reminder: &Reminder) -> BoxFuture<'_, Result<(), RuntimeError>> {
            let reminder = reminder.clone();
            Box::pin(async move {
                self.reminders.lock().unwrap().push(reminder);
                self.entered.notify_one();
                if self.pause.load(SeqCst) {
                    tokio::time::timeout(Duration::from_secs(5), self.release.notified())
                        .await
                        .map_err(|_| RuntimeError::SendFailed)?;
                }
                if self.fail.load(SeqCst) {
                    Err(RuntimeError::SendFailed)
                } else {
                    Ok(())
                }
            })
        }
    }

    impl AlertPost for Arc<Outbox> {
        fn post(&self, channel: u64, text: &str) {
            self.alerts.lock().unwrap().push((channel, text.into()));
        }
    }

    // The real runner is used for restart and delivery; this starter holds the queue
    // still for cases that intentionally interrupt a claim or advance a fake clock.
    struct Parked;
    impl JobStarter for Parked {
        fn start(
            &self,
            _: tokio_rusqlite::Connection,
            registry: runner::Registry,
        ) -> BoxFuture<'_, Result<StartedJobs, runner::RunnerError>> {
            assert_eq!(registry.len(), 1);
            Box::pin(async {
                Ok(StartedJobs {
                    counts: crate::features::ReportCounts::default(),
                    wake: Arc::new(|| {}),
                    shutdown: Arc::new(|| {}),
                    finished: Box::pin(async {}),
                })
            })
        }
    }

    struct NoRunner;
    impl JobStarter for NoRunner {
        fn start(
            &self,
            _: tokio_rusqlite::Connection,
            _: runner::Registry,
        ) -> BoxFuture<'_, Result<StartedJobs, runner::RunnerError>> {
            panic!("off or shadow must not start the runner")
        }
    }

    struct Rig {
        dir: PathBuf,
        settings: Settings,
        clock: Arc<TestClock>,
        outbox: Arc<Outbox>,
    }

    impl Rig {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root =
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/w3c-bump-wiring-tests");
            std::fs::create_dir_all(&root).unwrap();
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            // A stale SQLite directory must never be reused, even if Windows recycled the PID.
            let dir = loop {
                let candidate = root.join(format!(
                    "{}-{nonce}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, SeqCst)
                ));
                match std::fs::create_dir(&candidate) {
                    Ok(()) => break candidate,
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(err) => panic!("could not create bump test directory: {err}"),
                }
            };
            let settings = Settings {
                // Keep the outer registry permissive for the isolation test: this exercises
                // the bump hook's own guard rather than only the registry's guard.
                guild: GuildFilter::Any,
                core_db_path: Some(dir.join("core.sqlite").to_str().unwrap().into()),
                reserved_db_paths: Vec::new(),
                staff_alert_channel: Some(ALERT),
                protected_role_count: 0,
                log_excluded_channels: 0,
                log_excluded_categories: 0,
                migration: crate::features::MigrationSnapshot::absent(),
            };
            Self {
                dir,
                settings,
                clock: Arc::new(TestClock(AtomicI64::new(SystemUnixClock.now() - 20_000))),
                outbox: Arc::new(Outbox::default()),
            }
        }

        fn runtime(&self, mode: &str, staff_role: Option<u64>) -> Arc<BumpRuntime> {
            let settings = crate::bump::config::bump_settings(
                |key| match key {
                    "BUMP_MODE" => Some(mode.into()),
                    "BUMP_CHANNEL_ID" => Some(CHANNEL.to_string()),
                    "BUMP_ROLE_ID" => Some(ROLE.to_string()),
                    "BUMP_BOT_ID" => Some(BOT.to_string()),
                    "BUMP_INTERVAL_SECS" => Some("600".into()),
                    "BUMP_SUCCESS_MARKER" => Some(MARKER.into()),
                    _ => None,
                },
                Some(GUILD),
            );
            BumpRuntime::new(
                BumpPlan {
                    settings,
                    staff_role,
                },
                StoreSpec {
                    path: self.settings.core_db_path.clone(),
                    reserved: Vec::new(),
                },
                Some(ALERT),
                Ports {
                    channel: Box::new(self.outbox.clone()),
                    clock: self.clock.clone(),
                    alerts: Box::new(self.outbox.clone()),
                    fallback_alerts: None,
                },
            )
            .unwrap()
        }

        async fn start(
            &self,
            runtime: &Arc<BumpRuntime>,
            starter: &impl JobStarter,
        ) -> Features<(), ()> {
            Features::start(
                StartRequest {
                    features: vec![Box::new(BumpHook::new(runtime.clone()))],
                    settings: &self.settings,
                },
                starter,
            )
            .await
        }

        fn inspect(&self) -> rusqlite::Connection {
            rusqlite::Connection::open_with_flags(
                self.settings.core_db_path.as_deref().unwrap(),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
            )
            .unwrap()
        }

        fn job_count(&self) -> i64 {
            self.inspect()
                .query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get(0))
                .unwrap()
        }

        async fn eventually(&self, check: impl Fn() -> bool) {
            tokio::time::timeout(Duration::from_secs(5), async {
                while !check() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("real work did not complete in time");
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn event(guild: u64, channel: u64, bot: u64, webhook: bool) -> s::FullEvent {
        let mut message = s::Message::default();
        message.id = s::MessageId::new(MESSAGE);
        message.channel_id = s::ChannelId::new(channel);
        message.guild_id = Some(s::GuildId::new(guild));
        message.author.id = s::UserId::new(bot);
        message.author.bot = true;
        message.webhook_id = webhook.then(|| s::WebhookId::new(FOREIGN));
        let mut embed = s::Embed::default();
        embed.description = Some(MARKER.into());
        message.embeds.push(embed);
        s::FullEvent::Message {
            new_message: message,
        }
    }

    fn home_event() -> s::FullEvent {
        event(GUILD, CHANNEL, BOT, false)
    }

    pub(crate) fn slash_response_json() -> serde_json::Value {
        serde_json::json!({
            "id": MESSAGE.to_string(),
            "guild_id": GUILD.to_string(),
            "channel_id": CHANNEL.to_string(),
            "author": {"id": BOT.to_string(), "username": "synthetic-listing-bot", "bot": true},
            "content": "",
            "timestamp": "2026-01-01T00:00:00Z",
            "tts": false,
            "mention_everyone": false,
            "mentions": [],
            "mention_roles": [],
            "attachments": [],
            "embeds": [{"type": "rich", "description": MARKER}],
            "pinned": false,
            "type": 20,
            "webhook_id": BOT.to_string(),
            "application_id": BOT.to_string(),
            "interaction_metadata": {
                "id": "910109", "type": 2,
                "user": {"id": "910110", "username": "synthetic-invoker"},
                "authorizing_integration_owners": {"0": GUILD.to_string()}
            }
        })
    }

    #[tokio::test]
    async fn slash_response_confirms_through_live_hook() {
        for legacy in [false, true] {
            let rig = Rig::new();
            let runtime = rig.runtime("live", None);
            let registry = rig.start(&runtime, &Parked).await;
            let mut payload = slash_response_json();
            if legacy {
                let mut interaction = payload
                    .as_object_mut()
                    .unwrap()
                    .remove("interaction_metadata")
                    .unwrap();
                interaction
                    .as_object_mut()
                    .unwrap()
                    .remove("authorizing_integration_owners");
                interaction["name"] = "bump".into();
                payload["interaction"] = interaction;
            }
            let input = s::FullEvent::Message {
                new_message: serde_json::from_value(payload)
                    .expect("synthetic slash response parses"),
            };
            assert_eq!(registry.dispatch(&(), &input, &()).await, 1);
            let jobs = rig.job_count();
            registry.stop().await;
            assert_eq!(
                jobs, 1,
                "slash confirmation must schedule a job (legacy={legacy})"
            );
        }
    }

    #[tokio::test]
    async fn slash_response_exception_does_not_admit_ordinary_webhook_through_live_hook() {
        let rig = Rig::new();
        let runtime = rig.runtime("live", None);
        let registry = rig.start(&runtime, &Parked).await;
        let mut payload = slash_response_json();
        payload
            .as_object_mut()
            .unwrap()
            .remove("interaction_metadata");
        payload["type"] = 0.into();
        let input = s::FullEvent::Message {
            new_message: serde_json::from_value(payload)
                .expect("synthetic ordinary webhook parses"),
        };
        assert_eq!(registry.dispatch(&(), &input, &()).await, 1);
        let jobs = rig.job_count();
        registry.stop().await;
        assert_eq!(jobs, 0);
    }

    fn redact(text: &str, status: bool) {
        for id in [GUILD, CHANNEL, ROLE, BOT, STAFF, ALERT, FOREIGN] {
            assert!(!text.contains(&id.to_string()), "configured ID in output");
        }
        assert_eq!(text.contains(&MESSAGE.to_string()), status);
        assert!(!text.contains(MARKER) && !text.contains("core.sqlite"));
    }

    #[tokio::test]
    async fn two_guilds_and_wrong_bot_are_filtered_before_repository_access() {
        let rig = Rig::new();
        let runtime = rig.runtime("live", None);
        let registry = rig.start(&runtime, &Parked).await;
        assert!(registry.is_active(FEATURE_NAME));
        let conn = rig.inspect();
        // A forbidden read would yield corrupt_state and alert. The unchanged database
        // alone would not catch slipping past our filter into BU2's extra guards.
        conn.execute_batch("ALTER TABLE bump_state RENAME TO hidden_bump_state")
            .unwrap();
        for input in [
            event(FOREIGN, CHANNEL, BOT, false),
            event(GUILD, FOREIGN, BOT, false),
            event(GUILD, CHANNEL, FOREIGN, false),
            event(GUILD, CHANNEL, FOREIGN, true),
        ] {
            assert_eq!(registry.dispatch(&(), &input, &()).await, 1);
        }
        let staff = [s::RoleId::new(STAFF)];
        assert_eq!(
            reply(Some(&runtime), Some(FOREIGN), &staff, Call::Reset).await,
            super::super::runtime::command_reply_wrong_guild()
        );
        assert_eq!(
            reply(Some(&runtime), Some(GUILD), &staff, Call::Reset).await,
            super::super::runtime::reset_reply_not_staff()
        );
        assert!(rig.outbox.alerts.lock().unwrap().is_empty());
        assert_eq!(rig.job_count(), 0);
        conn.execute_batch("ALTER TABLE hidden_bump_state RENAME TO bump_state")
            .unwrap();
        registry.dispatch(&(), &home_event(), &()).await;
        assert_eq!(rig.job_count(), 1);
        registry.stop().await;
    }

    #[tokio::test]
    async fn reset_denies_missing_unrelated_and_everyone_roles_without_writes() {
        for (configured, held) in [(STAFF, None), (STAFF, Some(ROLE)), (GUILD, Some(GUILD))] {
            let rig = Rig::new();
            let runtime = rig.runtime("live", Some(configured));
            let registry = rig.start(&runtime, &Parked).await;
            let held: Vec<_> = held.into_iter().map(s::RoleId::new).collect();
            assert_eq!(
                reply(Some(&runtime), Some(GUILD), &held, Call::Reset).await,
                super::super::runtime::reset_reply_not_staff(),
                "configured={configured}, held={held:?}"
            );
            let cycles: i64 = rig
                .inspect()
                .query_row("SELECT COUNT(*) FROM bump_state", [], |row| row.get(0))
                .unwrap();
            assert_eq!(cycles, 0);
            assert_eq!(rig.job_count(), 0);
            registry.stop().await;
        }
    }

    #[tokio::test]
    async fn shadow_through_feature_handles_observe_and_truthful_reset_without_effects() {
        let rig = Rig::new();
        let runtime = rig.runtime("shadow", Some(STAFF));
        let registry = rig.start(&runtime, &NoRunner).await;
        let status = reply(Some(&runtime), Some(GUILD), &[], Call::Status).await;
        assert_eq!(registry.dispatch(&(), &home_event(), &()).await, 1);
        let reset = reply(
            Some(&runtime),
            Some(GUILD),
            &[s::RoleId::new(STAFF)],
            Call::Reset,
        )
        .await;
        assert!(reset.contains("nothing was changed"));
        assert_eq!(
            reply(Some(&runtime), Some(GUILD), &[], Call::Status).await,
            status
        );
        assert!(!rig.dir.join("core.sqlite").exists());
        assert!(rig.outbox.reminders.lock().unwrap().is_empty());
        assert!(rig.outbox.alerts.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn restarted_runner_reconciles_then_rearms_then_claims_and_never_resends() {
        for fail in [false, true] {
            let rig = Rig::new();
            rig.outbox.fail.store(fail, SeqCst);
            let first = rig.runtime("live", Some(STAFF));
            let registry = rig.start(&first, &Parked).await;
            registry.dispatch(&(), &home_event(), &()).await;
            assert_eq!(rig.job_count(), 1);
            let status = ephemeral_reply(reply(Some(&first), Some(GUILD), &[], Call::Status).await);
            let body = serde_json::to_value(
                status.to_slash_followup_response(s::CreateInteractionResponseFollowup::new()),
            )
            .unwrap();
            assert_eq!(body["flags"].as_u64().unwrap_or(0) & 64, 64);
            redact(body["content"].as_str().unwrap(), true);
            let due = rig.clock.now() + 600;
            let conn = rig.inspect();
            let interrupted = queue::claim_due(&conn, due, 1)
                .unwrap()
                .claimed
                .pop()
                .unwrap();
            assert_eq!(interrupted.kind, "bump_reminder");
            registry.stop().await;
            drop(registry);
            drop(first);
            conn.execute_batch("CREATE TABLE ordering (step TEXT);
                CREATE TRIGGER record_reconcile AFTER UPDATE OF state ON jobs WHEN NEW.state = 'abandoned'
                BEGIN INSERT INTO ordering VALUES ('reconciled'); END;
                CREATE TRIGGER record_rearm AFTER INSERT ON jobs
                BEGIN INSERT INTO ordering VALUES ('rearmed'); END;
                CREATE TRIGGER record_claim AFTER UPDATE OF state ON jobs WHEN NEW.state = 'running'
                BEGIN INSERT INTO ordering VALUES ('claimed'); END;").unwrap();
            rig.clock.0.store(due, SeqCst);
            let fresh = rig.runtime("live", Some(STAFF));
            let restarted = rig.start(&fresh, &TokioJobStarter).await;
            rig.eventually(|| {
                queue::get(&conn, interrupted.id + 1)
                    .unwrap()
                    .is_some_and(|view| view.state.is_terminal())
            })
            .await;
            let order: String = conn
                .query_row("SELECT group_concat(step, ',') FROM ordering", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(order, "reconciled,rearmed,claimed");
            assert_eq!(
                queue::get(&conn, interrupted.id).unwrap().unwrap().state,
                JobState::Abandoned
            );
            let wake = queue::get(&conn, interrupted.id + 1).unwrap().unwrap();
            assert_eq!(
                wake.dedupe_key,
                super::super::runtime::dedupe_key(GUILD, 1, due, 1)
            );
            assert_eq!(
                wake.state,
                if fail {
                    JobState::Failed
                } else {
                    JobState::Done
                }
            );
            assert_eq!(
                wake.last_error_code.as_deref(),
                fail.then_some("send_failed")
            );
            assert_eq!(rig.outbox.reminders.lock().unwrap().len(), 1);
            for line in restarted.lines() {
                redact(line, false);
            }
            let alert_texts = rig.outbox.alerts.lock().unwrap().clone();
            assert_eq!(alert_texts.len(), usize::from(fail));
            for (channel, text) in alert_texts {
                assert_eq!(channel, ALERT);
                redact(&text, false);
            }

            // Inject a second real wake with the same guild/cycle/due, not a replay of a
            // previously completed queue ID. Acknowledging it must not attempt a second send.
            let queue::ScheduleOutcome::Created { id } = queue::schedule(
                &conn,
                &queue::NewJob {
                    kind: &interrupted.kind,
                    dedupe_key: "synthetic-duplicate-wake",
                    payload_json: &interrupted.payload_json,
                    due_at: due,
                },
                due,
            )
            .unwrap() else {
                panic!("new wake expected")
            };
            fresh.wake.get().unwrap()();
            rig.eventually(|| queue::get(&conn, id).unwrap().unwrap().state == JobState::Done)
                .await;
            assert_eq!(rig.outbox.reminders.lock().unwrap().len(), 1);
            restarted.stop().await;
            drop(restarted);
            drop(fresh);
            let third = rig.runtime("live", Some(STAFF));
            let registry = rig.start(&third, &TokioJobStarter).await;
            assert_eq!(rig.job_count(), 3);
            assert_eq!(rig.outbox.reminders.lock().unwrap().len(), 1);
            let reset = reply(
                Some(&third),
                Some(GUILD),
                &[s::RoleId::new(STAFF)],
                Call::Reset,
            )
            .await;
            assert!(reset.starts_with("Bump cycle reset:"));
            redact(&reset, false);
            registry.stop().await;
        }
    }

    #[tokio::test]
    async fn refused_queue_alerts_once_and_retry_worker_rearms_with_fake_clock() {
        let rig = Rig::new();
        let runtime = rig.runtime("live", Some(STAFF));
        let registry = rig.start(&runtime, &Parked).await;
        let conn = rig.inspect();
        conn.execute_batch("CREATE TRIGGER refuse_wake BEFORE INSERT ON jobs BEGIN SELECT RAISE(FAIL, 'synthetic-only'); END").unwrap();
        // Let the worker park on Notify with no retry deadline before the first refusal.
        tokio::time::sleep(Duration::from_millis(50)).await;
        registry.dispatch(&(), &home_event(), &()).await;
        assert_eq!(rig.job_count(), 0);
        assert_eq!(
            *rig.outbox.alerts.lock().unwrap(),
            vec![(ALERT, "bump alert: queue_refused".into())]
        );
        let now = rig.clock.now();
        assert_eq!(
            runtime.home.lock().await.retry.as_ref().unwrap().at,
            now + 1
        );
        rig.clock.0.store(now + 1, SeqCst);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if runtime
                    .home
                    .lock()
                    .await
                    .retry
                    .as_ref()
                    .is_some_and(|retry| retry.at == now + 3)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("queue refusal did not wake the idle retry worker");
        conn.execute_batch("DROP TRIGGER refuse_wake").unwrap();
        rig.clock.0.store(now + 2, SeqCst);
        assert_eq!(rig.job_count(), 0);
        rig.clock.0.store(now + 3, SeqCst);
        rig.eventually(|| rig.job_count() == 1).await;
        assert_eq!(rig.outbox.alerts.lock().unwrap().len(), 1);
        assert!(runtime.home.lock().await.retry.is_none());
        registry.stop().await;
    }

    #[tokio::test]
    async fn repeated_queue_refusals_cap_backoff_at_five_minutes() {
        let rig = Rig::new();
        let runtime = rig.runtime("live", Some(STAFF));
        // Drive real rearm attempts at their deadlines ourselves, without starting the timer.
        runtime.open().await.unwrap();
        let mut conn = rig.inspect();
        queue::init(&mut conn).unwrap();
        conn.execute_batch("CREATE TRIGGER refuse_wake BEFORE INSERT ON jobs BEGIN SELECT RAISE(FAIL, 'synthetic-only'); END").unwrap();
        assert_eq!(
            reply(
                Some(&runtime),
                Some(GUILD),
                &[s::RoleId::new(STAFF)],
                Call::Reset,
            )
            .await,
            RESET_COMMITTED_PENDING
        );
        for delay in [1, 2, 4, 8, 16, 32, 64, 128, 256, 300, 300] {
            let deadline = rig.clock.now() + delay;
            {
                let home = runtime.home.lock().await;
                let retry = home.retry.as_ref().unwrap();
                assert_eq!(retry.delay, delay);
                assert_eq!(retry.at, deadline);
            }
            rig.clock.0.store(deadline, SeqCst);
            runtime.rearm().await;
        }
        assert_eq!(rig.job_count(), 0);
    }

    #[tokio::test]
    async fn all_off_registry_creates_no_file_route_or_runner() {
        let rig = Rig::new();
        let registry = Features::<(), ()>::start(
            StartRequest {
                features: crate::features::production_features(),
                settings: &rig.settings,
            },
            &NoRunner,
        )
        .await;
        assert_eq!(registry.dispatch(&(), &home_event(), &()).await, 0);
        assert!(!rig.dir.join("core.sqlite").exists());
        assert!(registry.lines().is_empty());
    }

    #[tokio::test]
    async fn real_runner_does_not_claim_pending_wakes_during_the_startup_hook() {
        let rig = Rig::new();
        let first = rig.runtime("live", Some(STAFF));
        let registry = rig.start(&first, &Parked).await;
        registry.dispatch(&(), &home_event(), &()).await;
        registry.stop().await;
        let conn = rig.inspect();
        let db = rig.inspect().into();
        let mut jobs = runner::Registry::new();
        jobs.register(KIND_TABLE[0].0, KIND_TABLE[0].1, |_| async { Ok(()) })
            .unwrap();
        let hook_db = rig.inspect();
        let started = TokioJobStarter
            .start_with_hook(
                db,
                jobs,
                Box::pin(async move {
                    // The old wake is overdue even while the startup hook is suspended.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    assert_eq!(
                        queue::get(&hook_db, 1).unwrap().unwrap().state,
                        JobState::Pending
                    );
                }),
            )
            .await
            .unwrap();
        rig.eventually(|| queue::get(&conn, 1).unwrap().unwrap().state == JobState::Done)
            .await;
        (started.shutdown)();
        started.finished.await;
    }

    #[tokio::test]
    async fn pending_and_running_duplicates_hold_the_key_but_terminal_duplicates_advance() {
        let rig = Rig::new();
        let runtime = rig.runtime("live", Some(STAFF));
        let registry = rig.start(&runtime, &Parked).await;
        registry.dispatch(&(), &home_event(), &()).await;
        runtime.rearm().await;
        assert_eq!(rig.job_count(), 1);
        let now = rig.clock.0.fetch_add(600, SeqCst) + 600;
        let conn = rig.inspect();
        let job = queue::claim_due(&conn, now, 1)
            .unwrap()
            .claimed
            .pop()
            .unwrap();
        runtime.rearm().await;
        assert_eq!(rig.job_count(), 1);
        queue::complete(&conn, job.id, now).unwrap();
        runtime.rearm().await;
        assert_eq!(rig.job_count(), 2);
        assert_eq!(
            queue::get(&conn, job.id + 1).unwrap().unwrap().dedupe_key,
            super::super::runtime::dedupe_key(GUILD, 1, now, 1)
        );
        registry.stop().await;
    }

    #[tokio::test]
    async fn reset_waits_for_reminder_without_holding_a_sqlite_write_transaction() {
        let rig = Rig::new();
        rig.outbox.pause.store(true, SeqCst);
        let runtime = rig.runtime("live", Some(STAFF));
        let registry = rig.start(&runtime, &Parked).await;
        registry.dispatch(&(), &home_event(), &()).await;
        let now = rig.clock.0.fetch_add(600, SeqCst) + 600;
        let conn = rig.inspect();
        let job = queue::claim_due(&conn, now, 1)
            .unwrap()
            .claimed
            .pop()
            .unwrap();
        let sending = tokio::spawn({
            let rt = runtime.clone();
            async move { rt.dispatch_job(job).await }
        });
        tokio::time::timeout(Duration::from_secs(2), rig.outbox.entered.notified())
            .await
            .unwrap();
        // A separate connection can write during the send, and can already see the mark.
        conn.execute_batch("CREATE TABLE commit_probe(n INTEGER)")
            .unwrap();
        assert!(conn
            .query_row("SELECT reminded FROM bump_state", [], |row| row
                .get::<_, bool>(0))
            .unwrap());
        let staff = [s::RoleId::new(STAFF)];
        let mut reset = Box::pin(reply(Some(&runtime), Some(GUILD), &staff, Call::Reset));
        assert!(tokio::time::timeout(Duration::from_millis(50), &mut reset)
            .await
            .is_err());
        rig.outbox.release.notify_one();
        sending.await.unwrap().unwrap();
        assert!(reset.await.starts_with("Bump cycle reset: cycle 2"));
        assert_eq!(rig.job_count(), 2);
        registry.stop().await;
    }

    #[tokio::test]
    async fn seeded_queue_refusals_and_failed_delivery_drain_owed_cycles() {
        let rig = Rig::new();
        let runtime = rig.runtime("live", Some(STAFF));
        let registry = rig.start(&runtime, &Parked).await;
        let conn = rig.inspect();
        let staff = [s::RoleId::new(STAFF)];
        let mut seed = 42u32;
        for cycle in 1..=24 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let refusal = seed & 0x100 != 0;
            let failure = seed & 0x200 != 0;
            if refusal {
                conn.execute_batch("CREATE TRIGGER refuse_wake BEFORE INSERT ON jobs BEGIN SELECT RAISE(FAIL, 'synthetic-only'); END").unwrap();
            }
            let reset = reply(Some(&runtime), Some(GUILD), &staff, Call::Reset).await;
            if refusal {
                assert_eq!(reset, RESET_COMMITTED_PENDING);
                assert_eq!(rig.job_count(), cycle - 1);
                conn.execute_batch("DROP TRIGGER refuse_wake").unwrap();
                rig.clock.0.fetch_add(1, SeqCst);
                runtime.retry_signal.notify_one();
            } else {
                assert!(reset.starts_with("Bump cycle reset:"));
            }
            rig.eventually(|| rig.job_count() == cycle).await;
            let now = rig.clock.0.fetch_add(600, SeqCst) + 600;
            let jobs = queue::claim_due(&conn, now, 5).unwrap().claimed;
            assert_eq!(jobs.len(), 1, "an owed cycle went quiet or had extra wakes");
            let job = jobs.into_iter().next().unwrap();
            let id = job.id;
            rig.outbox.fail.store(failure, SeqCst);
            let result = runtime.dispatch_job(job).await;
            if failure {
                assert_eq!(result.unwrap_err().code(), "send_failed");
                queue::fail(
                    &conn,
                    id,
                    "send_failed",
                    now,
                    &queue::RetryPolicy {
                        max_attempts: 1,
                        ..queue::RetryPolicy::DEFAULT
                    },
                )
                .unwrap();
            } else {
                result.unwrap();
                queue::complete(&conn, id, now).unwrap();
            }
            assert_eq!(rig.outbox.reminders.lock().unwrap().len(), cycle as usize);
            runtime.rearm().await;
            assert_eq!(rig.job_count(), cycle);
        }
        registry.stop().await;
    }

    #[test]
    fn reminder_payload_limits_mentions_to_the_configured_role() {
        let channel = SerenityChannel {
            http: Arc::new(s::Http::new("synthetic-token")),
            channel: s::ChannelId::new(CHANNEL),
            role: s::RoleId::new(ROLE),
        };
        let json = serde_json::to_value(channel.payload(&Reminder {
            content: "Bump reminder: the server can be bumped again (cycle 1).".into(),
            channel_id: FOREIGN,
            role_id: Some(FOREIGN),
        }))
        .unwrap();
        assert_eq!(
            json["allowed_mentions"]["roles"],
            serde_json::json!([ROLE.to_string()])
        );
        assert_eq!(json["allowed_mentions"]["parse"], serde_json::json!([]));
        assert_eq!(
            json["content"],
            format!("Bump reminder: the server can be bumped again (cycle 1). <@&{ROLE}>")
        );
    }
}

#[cfg(test)]
#[path = "recovery_tests.rs"]
mod recovery_tests;
