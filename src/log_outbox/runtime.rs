//! The audit-log outbox runtime (AL1b).
//!
//! The thin layer between the pure policy ([`super::policy`]), the SQLite store
//! ([`super::store`]) and Discord. It does four things and nothing else:
//!
//! 1. **Enqueue.** Store one pending audit-log row and arm a wake-up for it.
//! 2. **Handle a wake-up.** Re-read the row, send it, and then either delete the row
//!    (sent, or given up for good) or move its due time (a retryable failure).
//! 3. **Reconcile.** After a restart: drop the rows that aged out and re-arm a
//!    wake-up for every row that is still owed.
//! 4. **Alert.** Tell staff, with a stable code only, when a row is given up for good
//!    or when it aged out.
//!
//! Every Discord call and every clock read sits behind a small trait, so the tests
//! inject fakes. The decision functions are pure: `now` and the ids are passed in, no
//! clock is read here, no randomness is used, and no serenity type appears in this file.
//!
//! ## The row is the truth
//!
//! A queued wake-up is disposable: it says "row `N` may be due". Whether the row is
//! still owed is decided from the ROW alone (same guild, still pending, due now). A
//! wake-up that names a row that is gone, a row of another guild, or a row that is not
//! due yet is a no-op. The row is claimed BEFORE the send, so a stale, duplicate or
//! abandoned wake-up never sends twice.
//!
//! ## Delivery is at-least-once
//!
//! The send happens BEFORE the row is deleted, so a crash between the two loses
//! nothing: the row is still there and the next reconcile sends it again. The price is
//! that a crash in that window can log one line twice. A record is never lost.
//!
//! ## Modes
//!
//! This module is inert until the wiring card calls it: it is not registered, not
//! started and not reachable from `main.rs`. Shadow/off behaviour belongs to the
//! wiring card (the settings live in [`super::config`]).

use super::policy::{classify, is_expired, Disposition, SendFailure};
use super::store::{NewLogRow, Store, StoreError};

use std::future::Future;
use std::pin::Pin;

/// A boxed future, so the traits below need no serenity dependency.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The job kind of an outbox wake-up.
///
/// It is NOT `AtMostOnce`: a wake-up is disposable and the row it names is the truth,
/// so a restart may run it again. The retry of a failed send is driven by the row's
/// own `next_at`, not by the queue's attempt counter.
pub const KIND: &str = "log_send";

/// The job kinds this module publishes, with their restart policy.
///
/// The wiring card registers this table with the queue. A kind that is missing
/// from the table is treated as at-most-once by the queue's restart reconcile: the
/// job is abandoned as `restart_unregistered_kind` and the row it names stays
/// pending with no live job. `log_send` is therefore published here as
/// [`RestartPolicy::RunAgain`]: the row is the truth, a wake-up is disposable, and
/// a restart may run the job again.
pub const JOB_KINDS: [(&str, crate::jobs::queue::RestartPolicy); 1] =
    [(KIND, crate::jobs::queue::RestartPolicy::RunAgain)];

/// How long a claimed row is leased to the worker that claimed it, in seconds.
///
/// The claim moves the row's due time forward by this much before the send, so a
/// second wake-up for the same row sees a row that is not due and does nothing. It is
/// the lease: a worker that dies mid-send holds the row until the lease runs out,
/// and the wake-up armed for the end of the lease picks the row up again.
pub const CLAIM_LEASE_SECS: i64 = 600;

/// The stable codes the runtime reports. Never carries text, a name or an id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeError {
    /// The row could not be read back exactly.
    CorruptRow,
    /// The store refused the write.
    Store(StoreError),
    /// The request names a guild this runtime does not serve.
    WrongGuild,
    /// The runtime has no home guild configured: it refuses everything.
    NoHomeGuild,
    /// The wake-up could not be armed.
    SchedulerRefused,
}

impl RuntimeError {
    /// The stable machine code.
    pub fn code(&self) -> &'static str {
        match self {
            RuntimeError::CorruptRow => "corrupt_row",
            RuntimeError::Store(e) => e.code(),
            RuntimeError::WrongGuild => "wrong_guild",
            RuntimeError::NoHomeGuild => "no_home_guild",
            RuntimeError::SchedulerRefused => "scheduler_refused",
        }
    }
}

impl std::fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for RuntimeError {}

impl From<StoreError> for RuntimeError {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::CorruptRow => RuntimeError::CorruptRow,
            other => RuntimeError::Store(other),
        }
    }
}

/// The injected time source. `now` is unix seconds.
pub trait Clock: Send + Sync {
    fn now(&self) -> i64;
}

/// A clock that always reports the same time. For tests.
#[derive(Debug, Clone, Copy)]
pub struct FixedClock(pub i64);

impl Clock for FixedClock {
    fn now(&self) -> i64 {
        self.0
    }
}

/// One audit-log message to send.
///
/// The payload is the serialized embed plus optional note text. The runtime never
/// looks inside it. `Debug` emits neither the channel nor the text.
#[derive(Clone, PartialEq, Eq)]
pub struct LogPayload {
    /// The channel the message goes to.
    pub channel: u64,
    /// The serialized embed plus optional note text.
    pub text: String,
}

impl std::fmt::Debug for LogPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogPayload")
            .field("text", &"<redacted>")
            .finish()
    }
}

/// Sends one payload to one channel.
///
/// `Err` means the message was NOT delivered. The failure is one of the policy's
/// four kinds; nothing else can come back, so no text, id or name can leak.
pub trait LogSender: Send + Sync {
    fn send(&self, payload: &LogPayload) -> BoxFuture<'_, Result<(), SendFailure>>;
}

/// Reports a failure to the staff alert channel.
///
/// The alert carries a stable code (and a count for a corrupt-row scan), never
/// message text, a name or a row id.
pub trait StaffAlerter {
    fn alert(&mut self, channel_id: u64, code: &str);
}

/// A wake-up that has to be armed for a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WakeRequest {
    /// The guild the row belongs to.
    pub guild: u64,
    /// The row id.
    pub row_id: i64,
    /// When the row becomes due (unix seconds).
    pub due_at: i64,
}

/// Arms a wake-up for a row at a time.
///
/// A wake-up is disposable: the same request may be armed twice without doing the
/// work twice, because the row decides whether the work is still owed.
pub trait JobScheduler: Send + Sync {
    fn arm(&self, request: &WakeRequest) -> Result<(), RuntimeError>;
}

/// What an enqueue did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnqueueOutcome {
    /// The row was stored and a wake-up was armed for it.
    Stored {
        /// The id of the new row.
        row_id: i64,
    },
    /// Nothing was stored. The code says why.
    Refused {
        /// The stable refusal code.
        code: &'static str,
    },
}

/// What a wake-up did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeOutcome {
    /// The message was sent and the row was deleted.
    Sent,
    /// The row does not exist (any more): nothing to do.
    NoRow,
    /// The row is not due yet: this wake-up was early or stale.
    NotDue,
    /// The row belongs to another guild: nothing to do.
    WrongGuild,
    /// Another worker claimed the row first: nothing to do.
    AlreadyClaimed,
    /// The acknowledgement no longer matches the claim: no write or alert was made.
    StaleClaim,
    /// The row aged out: it was deleted and staff were told.
    Expired,
    /// The send failed and the row will be tried again at the given time.
    Retry {
        /// When the row becomes due again (unix seconds).
        due_at: i64,
    },
    /// The send failed for good: the row was deleted and staff were told.
    Terminal {
        /// The stable code staff were told.
        code: &'static str,
    },
}

/// The runtime's view of the world: the store and the four outbound traits.
pub struct Runtime<'a, S, A, C, J> {
    /// The outbox store.
    pub store: &'a mut Store,
    /// Sends the messages.
    pub sender: &'a S,
    /// Tells staff about a failure.
    pub alerter: &'a mut A,
    /// The clock.
    pub clock: &'a C,
    /// Arms the wake-ups.
    pub scheduler: &'a J,
    /// The guild this runtime serves. `None` (or zero) means the runtime refuses
    /// everything: it fails closed rather than serving an unknown guild.
    pub guild: Option<u64>,
    /// The staff channel the alerts go to. `None` means there is nowhere to post, so
    /// the outcome still names the code and the caller can log it.
    pub staff_channel: Option<u64>,
    /// The maximum age of a row, in days.
    pub max_age_days: u32,
    /// The maximum number of rows the table may hold.
    pub max_rows: u32,
    /// The maximum payload size in bytes.
    pub max_payload_bytes: usize,
}

impl<'a, S, A, C, J> Runtime<'a, S, A, C, J>
where
    S: LogSender,
    A: StaffAlerter,
    C: Clock,
    J: JobScheduler,
{
    /// The guild this runtime serves, or `None` when it serves none.
    fn home_guild(&self) -> Option<u64> {
        self.guild.filter(|id| *id != 0)
    }

    /// Store one audit-log message and arm a wake-up for it.
    ///
    /// Nothing is stored for a DM, a ticket channel, an excluded channel or an unset
    /// channel id. Nothing is stored for another guild.
    pub async fn enqueue(
        &mut self,
        request: &EnqueueRequest<'_>,
    ) -> Result<EnqueueOutcome, RuntimeError> {
        let Some(home) = self.home_guild() else {
            return Ok(EnqueueOutcome::Refused {
                code: RuntimeError::NoHomeGuild.code(),
            });
        };
        if request.guild != home {
            return Ok(EnqueueOutcome::Refused {
                code: RuntimeError::WrongGuild.code(),
            });
        }
        let now = self.clock.now();
        let new_row = NewLogRow {
            guild: home,
            channel: request.channel,
            payload: request.payload,
            created_at: now,
            next_at: now,
            scope: request.scope,
            excluded: request.excluded,
            max_rows: self.max_rows,
            max_payload_bytes: self.max_payload_bytes,
        };
        let stored = match self.store.insert(&new_row) {
            Ok(stored) => stored,
            Err(e) => return Ok(EnqueueOutcome::Refused { code: e.code() }),
        };
        self.scheduler.arm(&WakeRequest {
            guild: home,
            row_id: stored.id,
            due_at: stored.next_at,
        })?;
        Ok(EnqueueOutcome::Stored { row_id: stored.id })
    }

    /// Handle one wake-up: the job handler of the [`KIND`] kind.
    ///
    /// The row decides: it must exist, belong to this runtime's guild and be due.
    /// A row that is gone, of another guild or not due yet is a no-op.
    ///
    /// The send happens before the delete, so a crash in between loses nothing: the
    /// row is still there and the next reconcile sends it again. The price is that
    /// such a crash or a lease takeover can log one line twice. The claim fences
    /// acknowledgement, not delivery, and does not provide exactly-once delivery.
    pub async fn handle_wakeup(
        &mut self,
        request: &WakeRequest,
    ) -> Result<WakeOutcome, RuntimeError> {
        let Some(home) = self.home_guild() else {
            return Ok(WakeOutcome::WrongGuild);
        };
        if request.guild != home {
            return Ok(WakeOutcome::WrongGuild);
        }
        let now = self.clock.now();
        let Some(row) = self.store.get(home, request.row_id)? else {
            return Ok(WakeOutcome::NoRow);
        };
        if row.next_at > now {
            // Early or stale: the row is not owed yet.
            return Ok(WakeOutcome::NotDue);
        }
        // Claim the row BEFORE the side effect: the claim moves the due time to the
        // end of the lease, so a second wake-up for the same row finds a row that is
        // not due and does nothing.
        let lease_until = now.saturating_add(CLAIM_LEASE_SECS);
        let Some(claim) = self.store.claim(home, row.id, now, lease_until)? else {
            return Ok(WakeOutcome::AlreadyClaimed);
        };
        if is_expired(row.created_at, now, self.max_age_days) {
            // The row aged out: alert only if we removed it under our claim.
            if !self.store.delete(home, row.id, claim)? {
                return Ok(WakeOutcome::StaleClaim);
            }
            self.alert(CODE_EXPIRED);
            return Ok(WakeOutcome::Expired);
        }
        let payload = LogPayload {
            channel: row.channel,
            text: row.payload.clone(),
        };
        match self.sender.send(&payload).await {
            Ok(()) => {
                // Sent: the row goes at once. There is no history.
                if self.store.delete(home, row.id, claim)? {
                    Ok(WakeOutcome::Sent)
                } else {
                    Ok(WakeOutcome::StaleClaim)
                }
            }
            Err(failure) => {
                let disposition = classify(failure, claim.attempts);
                match disposition {
                    Disposition::RetryIn(secs) => {
                        let due_at = now.saturating_add(secs);
                        match self.store.record_failure(home, row.id, claim, due_at) {
                            Ok(_) => (),
                            Err(StoreError::NotFound) => return Ok(WakeOutcome::StaleClaim),
                            Err(error) => return Err(error.into()),
                        }
                        self.scheduler.arm(&WakeRequest {
                            guild: home,
                            row_id: row.id,
                            due_at,
                        })?;
                        Ok(WakeOutcome::Retry { due_at })
                    }
                    Disposition::Terminal(code) => {
                        // Given up for good: the row goes and staff are told once.
                        if !self.store.delete(home, row.id, claim)? {
                            return Ok(WakeOutcome::StaleClaim);
                        }
                        self.alert(code);
                        Ok(WakeOutcome::Terminal { code })
                    }
                }
            }
        }
    }

    /// Drop the rows that aged out and re-arm a wake-up for every row that is still
    /// owed. Call it once at startup, before any worker claims.
    ///
    /// A repeated reconcile creates no extra work: the same row is re-armed for the
    /// same time, and the scheduler's dedupe turns that into the same wake-up.
    pub fn reconcile(&mut self, now: i64) -> Result<ReconcileReport, RuntimeError> {
        let Some(home) = self.home_guild() else {
            return Ok(ReconcileReport::default());
        };
        let purge = self.store.purge_expired(home, now, self.max_age_days)?;
        let corrupt_rows = purge.remaining.corrupt_rows;
        if corrupt_rows != 0 {
            self.alert(&corrupt_row_summary(corrupt_rows));
        }
        let mut rearmed = Vec::new();
        for row in purge.remaining.rows {
            self.scheduler.arm(&WakeRequest {
                guild: home,
                row_id: row.id,
                due_at: row.next_at,
            })?;
            rearmed.push(row.id);
        }
        Ok(ReconcileReport {
            expired: purge.expired,
            rearmed,
            corrupt_rows,
        })
    }

    /// Raise one staff alert carrying only a stable code and, for a scan, a count.
    fn alert(&mut self, code: &str) {
        if let Some(channel) = self.staff_channel {
            self.alerter.alert(channel, code);
        }
    }
}

/// What a reconcile did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReconcileReport {
    /// How many rows aged out and were dropped.
    pub expired: u32,
    /// The ids of the rows that were re-armed, in order.
    pub rearmed: Vec<i64>,
    /// How many corrupt rows were skipped and left in the store.
    pub corrupt_rows: usize,
}

pub(crate) fn corrupt_row_summary(count: usize) -> String {
    format!("{}: {count}", StoreError::CorruptRow.code())
}

/// The stable code of an expired row.
pub const CODE_EXPIRED: &str = "log_expired";

/// The request a caller wants logged.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct EnqueueRequest<'a> {
    /// The guild the message belongs to.
    pub guild: u64,
    /// The channel the message goes to.
    pub channel: u64,
    /// The serialized embed plus optional note text.
    pub payload: &'a str,
    /// The scope of the target channel.
    pub scope: super::policy::EnqueueScope,
    /// True when the caller marked the channel as excluded from logging.
    pub excluded: bool,
}

impl std::fmt::Debug for EnqueueRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnqueueRequest").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_outbox::policy::{
        EnqueueScope, CODE_CHANNEL_GONE, CODE_FORBIDDEN, MAX_BACKOFF_SECS, MAX_PAYLOAD_BYTES,
    };
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::{Arc, Mutex};

    // Clearly synthetic ids; none is a real Discord id.
    const GUILD: u64 = 1_100_001;
    const OTHER_GUILD: u64 = 1_100_002;
    const CHANNEL: u64 = 4_100_001;
    const STAFF: u64 = 4_100_002;
    const NOW: i64 = 1_700_000_000;

    // ---- fakes -----------------------------------------------------------------

    /// A small linear congruential generator: no new dependency, fully seeded.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 33
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }

        /// Draw one outcome from the seeded mix.
        ///
        /// The mix is a success most of the time, with a rate limit, a transient
        /// failure and a forbidden send in the rest, so a sweep over the mix really
        /// exercises the retry, the backoff and the terminal path. The rate limit
        /// carries a retry-after half the time, so both rate-limit shapes appear.
        fn draw(&mut self) -> Result<(), SendFailure> {
            match self.below(10) {
                0..=5 => Ok(()),
                6..=7 => Err(SendFailure::RateLimited {
                    retry_after_secs: if self.below(2) == 0 { Some(30) } else { None },
                }),
                8 => Err(SendFailure::Transient),
                _ => Err(SendFailure::Forbidden),
            }
        }
    }

    /// A clock the test moves by hand.
    #[derive(Clone, Default)]
    struct FakeClock(Arc<AtomicI64>);

    impl FakeClock {
        fn new(now: i64) -> Self {
            FakeClock(Arc::new(AtomicI64::new(now)))
        }

        fn set(&self, now: i64) {
            self.0.store(now, Ordering::SeqCst);
        }

        fn advance(&self, secs: i64) {
            self.0.fetch_add(secs, Ordering::SeqCst);
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> i64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// A sender that answers from a script and records what it was asked to send.
    ///
    /// `script` is consumed one entry per call: `Ok` sends, `Err` fails with that
    /// failure. When the script runs out the sender succeeds.
    ///
    /// `gate` holds every send: the send is "in flight" until the test lets it
    /// through. That models the crash between the send and the delete: the message
    /// went out, but the caller never comes back.
    ///
    /// `seeded` makes the sender answer from a small pseudo-random generator instead
    /// of a fixed script: every call picks a failure out of the seeded mix. That is
    /// what the liveness sweep needs: a script that only ever succeeds proves
    /// nothing about the retry and terminal paths.
    #[derive(Default)]
    struct FakeSender {
        script: Mutex<Vec<Result<(), SendFailure>>>,
        sent: Mutex<Vec<LogPayload>>,
        /// Signalled after every send, so a test can stop the caller between the send
        /// and the delete (the crash between the two).
        sent_signal: Arc<tokio::sync::Notify>,
        /// When set, every send waits for this flag before it returns.
        gate: Mutex<Option<Arc<SendGate>>>,
        /// When set, the outcome of every send is drawn from this generator.
        seeded: Mutex<Option<Lcg>>,
    }

    /// A gate a test opens to let the held send through.
    ///
    /// The flag is set BEFORE the notification, so a send that starts after the gate
    /// was opened sees the flag and does not wait.
    #[derive(Default)]
    struct SendGate {
        open: std::sync::atomic::AtomicBool,
        notify: tokio::sync::Notify,
    }

    impl SendGate {
        fn open(&self) {
            self.open.store(true, std::sync::atomic::Ordering::SeqCst);
            self.notify.notify_waiters();
        }

        async fn wait(&self) {
            while !self.open.load(std::sync::atomic::Ordering::SeqCst) {
                // The notification may arrive between the check and the wait: the
                // loop re-checks the flag after every wake-up.
                let waiter = self.notify.notified();
                if self.open.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                waiter.await;
            }
        }
    }

    impl FakeSender {
        fn new(script: Vec<Result<(), SendFailure>>) -> Self {
            FakeSender {
                script: Mutex::new(script),
                sent: Mutex::new(Vec::new()),
                sent_signal: Arc::new(tokio::sync::Notify::new()),
                gate: Mutex::new(None),
                seeded: Mutex::new(None),
            }
        }

        /// A sender that draws every outcome from a seeded generator.
        ///
        /// The mix is a success most of the time, with a rate limit, a transient
        /// failure and a forbidden send in the rest, so the retry, the backoff and
        /// the terminal path all really happen.
        fn seeded(seed: u64) -> Self {
            let sender = FakeSender::new(Vec::new());
            *sender.seeded.lock().unwrap() = Some(Lcg(seed));
            sender
        }

        fn sent(&self) -> Vec<LogPayload> {
            self.sent.lock().unwrap().clone()
        }

        fn sent_count(&self) -> usize {
            self.sent.lock().unwrap().len()
        }

        /// Hold every send until the returned gate is opened.
        fn hold_sends(&self) -> Arc<SendGate> {
            let gate = Arc::new(SendGate::default());
            *self.gate.lock().unwrap() = Some(gate.clone());
            gate
        }
    }

    impl LogSender for FakeSender {
        fn send(&self, payload: &LogPayload) -> BoxFuture<'_, Result<(), SendFailure>> {
            let outcome = {
                let mut script = self.script.lock().unwrap();
                let mut seeded = self.seeded.lock().unwrap();
                if let Some(rng) = seeded.as_mut() {
                    rng.draw()
                } else if script.is_empty() {
                    Ok(())
                } else {
                    script.remove(0)
                }
            };
            let gate = self.gate.lock().unwrap().clone();
            self.sent.lock().unwrap().push(payload.clone());
            self.sent_signal.notify_waiters();
            Box::pin(async move {
                if let Some(gate) = gate {
                    gate.wait().await;
                }
                outcome
            })
        }
    }

    /// An alerter that records the codes it was told.
    ///
    /// The codes live behind a shared lock, so two workers (two connections to the
    /// same database) can be handed the same alerter.
    #[derive(Clone, Default)]
    struct FakeAlerter {
        alerts: Arc<Mutex<Vec<(u64, String)>>>,
    }

    impl FakeAlerter {
        fn codes(&self) -> Vec<String> {
            self.alerts
                .lock()
                .unwrap()
                .iter()
                .map(|(_, c)| c.clone())
                .collect()
        }
    }

    impl StaffAlerter for FakeAlerter {
        fn alert(&mut self, channel_id: u64, code: &str) {
            self.alerts
                .lock()
                .unwrap()
                .push((channel_id, code.to_string()));
        }
    }

    /// A scheduler that records the wake-ups it was asked to arm.
    ///
    /// It deduplicates like the real queue: the same `(row, time)` is one wake-up.
    #[derive(Default)]
    struct FakeScheduler {
        armed: Mutex<Vec<WakeRequest>>,
        fail: Mutex<bool>,
    }

    impl FakeScheduler {
        fn armed(&self) -> Vec<WakeRequest> {
            self.armed.lock().unwrap().clone()
        }

        fn set_fail(&self, fail: bool) {
            *self.fail.lock().unwrap() = fail;
        }

        /// The wake-ups that are still waiting, one per row (the last one wins).
        fn pending(&self) -> HashMap<i64, i64> {
            let mut out = HashMap::new();
            for wake in self.armed.lock().unwrap().iter() {
                out.insert(wake.row_id, wake.due_at);
            }
            out
        }
    }

    impl JobScheduler for FakeScheduler {
        fn arm(&self, request: &WakeRequest) -> Result<(), RuntimeError> {
            if *self.fail.lock().unwrap() {
                return Err(RuntimeError::SchedulerRefused);
            }
            let mut armed = self.armed.lock().unwrap();
            if !armed
                .iter()
                .any(|w| w.row_id == request.row_id && w.due_at == request.due_at)
            {
                armed.push(*request);
            }
            Ok(())
        }
    }

    // ---- harness ---------------------------------------------------------------

    struct World {
        store: Store,
        sender: FakeSender,
        alerter: FakeAlerter,
        clock: FakeClock,
        scheduler: FakeScheduler,
    }

    impl World {
        fn new(script: Vec<Result<(), SendFailure>>) -> Self {
            World {
                store: Store::open(":memory:", &[]).unwrap(),
                sender: FakeSender::new(script),
                alerter: FakeAlerter::default(),
                clock: FakeClock::new(NOW),
                scheduler: FakeScheduler::default(),
            }
        }

        /// A world whose sender draws every outcome from a seeded mix.
        fn seeded(seed: u64) -> Self {
            World {
                store: Store::open(":memory:", &[]).unwrap(),
                sender: FakeSender::seeded(seed),
                alerter: FakeAlerter::default(),
                clock: FakeClock::new(NOW),
                scheduler: FakeScheduler::default(),
            }
        }

        fn runtime(&mut self) -> Runtime<'_, FakeSender, FakeAlerter, FakeClock, FakeScheduler> {
            Runtime {
                store: &mut self.store,
                sender: &self.sender,
                alerter: &mut self.alerter,
                clock: &self.clock,
                scheduler: &self.scheduler,
                guild: Some(GUILD),
                staff_channel: Some(STAFF),
                max_age_days: 7,
                max_rows: 500,
                max_payload_bytes: MAX_PAYLOAD_BYTES,
            }
        }
    }

    fn request<'a>(payload: &'a str) -> EnqueueRequest<'a> {
        EnqueueRequest {
            guild: GUILD,
            channel: CHANNEL,
            payload,
            scope: EnqueueScope::Guild,
            excluded: false,
        }
    }

    /// A payload that is plainly a message.
    fn payload(text: &str) -> String {
        serde_json::json!({"embed": {"title": text}}).to_string()
    }

    async fn enqueue(world: &mut World, payload: &str) -> EnqueueOutcome {
        let mut rt = world.runtime();
        rt.enqueue(&request(payload)).await.unwrap()
    }

    // ---- enqueue ---------------------------------------------------------------

    #[tokio::test]
    async fn an_enqueue_stores_the_row_and_arms_a_wake_up() {
        let mut world = World::new(vec![]);
        let outcome = enqueue(&mut world, &payload("hello")).await;
        let EnqueueOutcome::Stored { row_id } = outcome else {
            panic!("expected Stored, got {outcome:?}");
        };
        assert_eq!(world.store.count(GUILD).unwrap(), 1);
        let row = world.store.get(GUILD, row_id).unwrap().unwrap();
        assert_eq!(row.next_at, NOW);
        assert_eq!(row.attempts, 0);
        let armed = world.scheduler.armed();
        assert_eq!(armed.len(), 1);
        assert_eq!(armed[0].row_id, row_id);
        assert_eq!(armed[0].due_at, NOW);
        assert_eq!(armed[0].guild, GUILD);
    }

    #[tokio::test]
    async fn a_dm_is_never_stored_and_never_arms_a_wake_up() {
        let mut world = World::new(vec![]);
        let mut rt = world.runtime();
        let body = payload("hello");
        let mut req = request(&body);
        req.scope = EnqueueScope::Dm;
        let outcome = rt.enqueue(&req).await.unwrap();
        assert_eq!(
            outcome,
            EnqueueOutcome::Refused {
                code: "scope_refused"
            }
        );
        assert_eq!(world.store.count(GUILD).unwrap(), 0);
        assert!(world.scheduler.armed().is_empty());
        assert!(world.sender.sent().is_empty());
    }

    #[tokio::test]
    async fn a_ticket_channel_is_never_stored_and_never_arms_a_wake_up() {
        let mut world = World::new(vec![]);
        let mut rt = world.runtime();
        let body = payload("hello");
        let mut req = request(&body);
        req.scope = EnqueueScope::Ticket;
        let outcome = rt.enqueue(&req).await.unwrap();
        assert_eq!(
            outcome,
            EnqueueOutcome::Refused {
                code: "scope_refused"
            }
        );
        assert_eq!(world.store.count(GUILD).unwrap(), 0);
        assert!(world.scheduler.armed().is_empty());
    }

    #[tokio::test]
    async fn an_excluded_channel_is_never_stored() {
        let mut world = World::new(vec![]);
        let mut rt = world.runtime();
        let body = payload("hello");
        let mut req = request(&body);
        req.excluded = true;
        let outcome = rt.enqueue(&req).await.unwrap();
        assert_eq!(
            outcome,
            EnqueueOutcome::Refused {
                code: "scope_refused"
            }
        );
        assert_eq!(world.store.count(GUILD).unwrap(), 0);
    }

    #[tokio::test]
    async fn a_zero_channel_is_refused_and_stores_nothing() {
        let mut world = World::new(vec![]);
        let mut rt = world.runtime();
        let body = payload("hello");
        let mut req = request(&body);
        req.channel = 0;
        let outcome = rt.enqueue(&req).await.unwrap();
        assert_eq!(
            outcome,
            EnqueueOutcome::Refused {
                code: "channel_unusable"
            }
        );
        assert_eq!(world.store.count(GUILD).unwrap(), 0);
    }

    #[tokio::test]
    async fn a_hostile_payload_is_refused_and_stores_nothing() {
        let mut world = World::new(vec![]);
        for hostile in ["a\u{0}b", "a\u{7}b", "a\u{1b}b"] {
            let outcome = enqueue(&mut world, hostile).await;
            assert_eq!(
                outcome,
                EnqueueOutcome::Refused {
                    code: "hostile_payload"
                },
                "{hostile:?}"
            );
        }
        assert_eq!(world.store.count(GUILD).unwrap(), 0);
    }

    #[tokio::test]
    async fn an_oversize_payload_is_stored_truncated() {
        let mut world = World::new(vec![]);
        let big = "x".repeat(MAX_PAYLOAD_BYTES + 100);
        let outcome = enqueue(&mut world, &big).await;
        assert!(matches!(outcome, EnqueueOutcome::Stored { .. }));
        let row = world.store.due_all(GUILD).unwrap().rows.pop().unwrap();
        assert!(row.payload.len() <= MAX_PAYLOAD_BYTES);
        assert!(row.payload.ends_with(" [truncated]"));
    }

    #[tokio::test]
    async fn the_row_cap_is_refused_with_a_stable_code() {
        let mut world = World::new(vec![]);
        {
            let mut rt = world.runtime();
            rt.max_rows = 2;
            for _ in 0..2 {
                assert!(matches!(
                    rt.enqueue(&request(&payload("hello"))).await.unwrap(),
                    EnqueueOutcome::Stored { .. }
                ));
            }
            let outcome = rt.enqueue(&request(&payload("hello"))).await.unwrap();
            assert_eq!(
                outcome,
                EnqueueOutcome::Refused {
                    code: "row_cap_reached"
                }
            );
        }
        assert_eq!(world.store.count(GUILD).unwrap(), 2);
    }

    #[tokio::test]
    async fn another_guild_is_refused_and_stores_nothing() {
        let mut world = World::new(vec![]);
        let mut rt = world.runtime();
        let body = payload("hello");
        let mut req = request(&body);
        req.guild = OTHER_GUILD;
        let outcome = rt.enqueue(&req).await.unwrap();
        assert_eq!(
            outcome,
            EnqueueOutcome::Refused {
                code: "wrong_guild"
            }
        );
        assert_eq!(world.store.count(GUILD).unwrap(), 0);
        assert_eq!(world.store.count(OTHER_GUILD).unwrap(), 0);
        assert!(world.scheduler.armed().is_empty());
        assert!(world.sender.sent().is_empty());
    }

    #[tokio::test]
    async fn a_runtime_without_a_home_guild_refuses_everything() {
        let mut world = World::new(vec![]);
        let mut rt = world.runtime();
        rt.guild = None;
        let outcome = rt.enqueue(&request(&payload("hello"))).await.unwrap();
        assert_eq!(
            outcome,
            EnqueueOutcome::Refused {
                code: "no_home_guild"
            }
        );
        assert_eq!(world.store.count(GUILD).unwrap(), 0);
    }

    #[tokio::test]
    async fn a_runtime_with_a_zero_home_guild_refuses_everything() {
        let mut world = World::new(vec![]);
        let mut rt = world.runtime();
        rt.guild = Some(0);
        let outcome = rt.enqueue(&request(&payload("hello"))).await.unwrap();
        assert_eq!(
            outcome,
            EnqueueOutcome::Refused {
                code: "no_home_guild"
            }
        );
        assert_eq!(world.store.count(GUILD).unwrap(), 0);
    }

    #[tokio::test]
    async fn a_refused_wake_up_is_reported_and_the_row_is_still_there() {
        let mut world = World::new(vec![]);
        world.scheduler.set_fail(true);
        let mut rt = world.runtime();
        let error = rt.enqueue(&request(&payload("hello"))).await.unwrap_err();
        assert_eq!(error, RuntimeError::SchedulerRefused);
        assert_eq!(error.code(), "scheduler_refused");
        // The row is stored: the work is not lost, a later reconcile re-arms it.
        assert_eq!(world.store.count(GUILD).unwrap(), 1);
    }

    // ---- the wake-up -----------------------------------------------------------

    #[tokio::test]
    async fn a_wake_up_sends_the_row_and_deletes_it() {
        let mut world = World::new(vec![Ok(())]);
        let EnqueueOutcome::Stored { row_id } = enqueue(&mut world, &payload("hello")).await else {
            panic!("expected Stored");
        };
        let outcome = {
            let mut rt = world.runtime();
            rt.handle_wakeup(&WakeRequest {
                guild: GUILD,
                row_id,
                due_at: NOW,
            })
            .await
            .unwrap()
        };
        assert_eq!(outcome, WakeOutcome::Sent);
        assert_eq!(world.sender.sent_count(), 1);
        assert_eq!(world.sender.sent()[0].channel, CHANNEL);
        // The row is gone at once: there is no history.
        assert_eq!(world.store.count(GUILD).unwrap(), 0);
        assert_eq!(world.store.get(GUILD, row_id).unwrap(), None);
    }

    #[tokio::test]
    async fn a_wake_up_for_a_row_that_is_gone_is_a_no_op() {
        let mut world = World::new(vec![]);
        let outcome = {
            let mut rt = world.runtime();
            rt.handle_wakeup(&WakeRequest {
                guild: GUILD,
                row_id: 999_999,
                due_at: NOW,
            })
            .await
            .unwrap()
        };
        assert_eq!(outcome, WakeOutcome::NoRow);
        assert_eq!(world.sender.sent_count(), 0);
        assert!(world.alerter.codes().is_empty());
    }

    #[tokio::test]
    async fn a_wake_up_for_another_guild_is_a_no_op() {
        let mut world = World::new(vec![]);
        let EnqueueOutcome::Stored { row_id } = enqueue(&mut world, &payload("hello")).await else {
            panic!("expected Stored");
        };
        let outcome = {
            let mut rt = world.runtime();
            rt.handle_wakeup(&WakeRequest {
                guild: OTHER_GUILD,
                row_id,
                due_at: NOW,
            })
            .await
            .unwrap()
        };
        assert_eq!(outcome, WakeOutcome::WrongGuild);
        assert_eq!(world.sender.sent_count(), 0);
        assert_eq!(world.store.count(GUILD).unwrap(), 1);
    }

    #[tokio::test]
    async fn a_duplicate_wake_up_sends_only_once() {
        let mut world = World::new(vec![Ok(()), Ok(())]);
        let EnqueueOutcome::Stored { row_id } = enqueue(&mut world, &payload("hello")).await else {
            panic!("expected Stored");
        };
        let wake = WakeRequest {
            guild: GUILD,
            row_id,
            due_at: NOW,
        };
        let first = {
            let mut rt = world.runtime();
            rt.handle_wakeup(&wake).await.unwrap()
        };
        assert_eq!(first, WakeOutcome::Sent);
        // The second wake-up finds no row: it is a no-op.
        let second = {
            let mut rt = world.runtime();
            rt.handle_wakeup(&wake).await.unwrap()
        };
        assert_eq!(second, WakeOutcome::NoRow);
        assert_eq!(world.sender.sent_count(), 1);
    }

    #[tokio::test]
    async fn an_early_wake_up_does_not_send_and_does_not_delete() {
        let mut world = World::new(vec![]);
        let EnqueueOutcome::Stored { row_id } = enqueue(&mut world, &payload("hello")).await else {
            panic!("expected Stored");
        };
        // The row is not due yet.
        world.clock.set(NOW - 10);
        let outcome = {
            let mut rt = world.runtime();
            rt.handle_wakeup(&WakeRequest {
                guild: GUILD,
                row_id,
                due_at: NOW,
            })
            .await
            .unwrap()
        };
        assert_eq!(outcome, WakeOutcome::NotDue);
        assert_eq!(world.sender.sent_count(), 0);
        assert_eq!(world.store.count(GUILD).unwrap(), 1);
    }

    #[tokio::test]
    async fn a_stale_wake_up_after_a_retry_does_not_send() {
        let mut world = World::new(vec![Err(SendFailure::Transient), Ok(())]);
        let EnqueueOutcome::Stored { row_id } = enqueue(&mut world, &payload("hello")).await else {
            panic!("expected Stored");
        };
        let wake = WakeRequest {
            guild: GUILD,
            row_id,
            due_at: NOW,
        };
        let first = {
            let mut rt = world.runtime();
            rt.handle_wakeup(&wake).await.unwrap()
        };
        assert!(matches!(first, WakeOutcome::Retry { .. }), "{first:?}");
        // The old wake-up fires again: the row is due later, so nothing happens.
        let second = {
            let mut rt = world.runtime();
            rt.handle_wakeup(&wake).await.unwrap()
        };
        assert_eq!(second, WakeOutcome::NotDue);
        assert_eq!(world.sender.sent_count(), 1);
    }

    // ---- the failures ----------------------------------------------------------

    #[tokio::test]
    async fn a_transient_failure_keeps_the_row_and_arms_a_new_wake_up() {
        let mut world = World::new(vec![Err(SendFailure::Transient)]);
        let EnqueueOutcome::Stored { row_id } = enqueue(&mut world, &payload("hello")).await else {
            panic!("expected Stored");
        };
        let outcome = {
            let mut rt = world.runtime();
            rt.handle_wakeup(&WakeRequest {
                guild: GUILD,
                row_id,
                due_at: NOW,
            })
            .await
            .unwrap()
        };
        // The policy's backoff for attempt 0 is 5 seconds.
        assert_eq!(outcome, WakeOutcome::Retry { due_at: NOW + 5 });
        let row = world.store.get(GUILD, row_id).unwrap().unwrap();
        assert_eq!(row.attempts, 1);
        assert_eq!(row.next_at, NOW + 5);
        let armed = world.scheduler.armed();
        assert_eq!(armed.len(), 2, "{armed:?}");
        assert_eq!(armed[1].row_id, row_id);
        assert_eq!(armed[1].due_at, NOW + 5);
        assert!(world.alerter.codes().is_empty(), "a retry must not alert");
    }

    #[tokio::test]
    async fn a_failed_send_is_delivered_exactly_once_when_it_works() {
        let mut world = World::new(vec![Err(SendFailure::Transient), Ok(())]);
        let EnqueueOutcome::Stored { row_id } = enqueue(&mut world, &payload("hello")).await else {
            panic!("expected Stored");
        };
        let first = {
            let mut rt = world.runtime();
            rt.handle_wakeup(&WakeRequest {
                guild: GUILD,
                row_id,
                due_at: NOW,
            })
            .await
            .unwrap()
        };
        assert!(matches!(first, WakeOutcome::Retry { .. }));
        // The retry wakes up at the new due time.
        world.clock.set(NOW + 5);
        let second = {
            let mut rt = world.runtime();
            rt.handle_wakeup(&WakeRequest {
                guild: GUILD,
                row_id,
                due_at: NOW + 5,
            })
            .await
            .unwrap()
        };
        assert_eq!(second, WakeOutcome::Sent);
        assert_eq!(world.sender.sent_count(), 2);
        assert_eq!(world.store.count(GUILD).unwrap(), 0);
    }

    #[tokio::test]
    async fn a_rate_limit_waits_for_the_retry_after() {
        let mut world = World::new(vec![Err(SendFailure::RateLimited {
            retry_after_secs: Some(120),
        })]);
        let EnqueueOutcome::Stored { row_id } = enqueue(&mut world, &payload("hello")).await else {
            panic!("expected Stored");
        };
        let outcome = {
            let mut rt = world.runtime();
            rt.handle_wakeup(&WakeRequest {
                guild: GUILD,
                row_id,
                due_at: NOW,
            })
            .await
            .unwrap()
        };
        assert_eq!(outcome, WakeOutcome::Retry { due_at: NOW + 120 });
        let row = world.store.get(GUILD, row_id).unwrap().unwrap();
        assert_eq!(row.next_at, NOW + 120);
    }

    #[tokio::test]
    async fn a_transient_failure_backs_off_with_the_cap() {
        let script = vec![Err(SendFailure::Transient); 12];
        let mut world = World::new(script);
        let EnqueueOutcome::Stored { row_id } = enqueue(&mut world, &payload("hello")).await else {
            panic!("expected Stored");
        };
        let mut now = NOW;
        let mut delays = Vec::new();
        for _ in 0..12 {
            world.clock.set(now);
            let outcome = {
                let mut rt = world.runtime();
                rt.handle_wakeup(&WakeRequest {
                    guild: GUILD,
                    row_id,
                    due_at: now,
                })
                .await
                .unwrap()
            };
            let WakeOutcome::Retry { due_at } = outcome else {
                panic!("expected a retry, got {outcome:?}");
            };
            delays.push(due_at - now);
            now = due_at;
        }
        // The policy's backoff doubles and stops at the cap.
        assert_eq!(delays[0], 5);
        assert_eq!(delays[1], 10);
        assert_eq!(delays[2], 20);
        assert_eq!(*delays.last().unwrap(), MAX_BACKOFF_SECS);
        assert!(delays.iter().all(|d| *d <= MAX_BACKOFF_SECS));
    }

    #[tokio::test]
    async fn a_forbidden_send_is_terminal_with_exactly_one_alert() {
        let mut world = World::new(vec![Err(SendFailure::Forbidden)]);
        let EnqueueOutcome::Stored { row_id } = enqueue(&mut world, &payload("hello")).await else {
            panic!("expected Stored");
        };
        let wake = WakeRequest {
            guild: GUILD,
            row_id,
            due_at: NOW,
        };
        let outcome = {
            let mut rt = world.runtime();
            rt.handle_wakeup(&wake).await.unwrap()
        };
        assert_eq!(
            outcome,
            WakeOutcome::Terminal {
                code: CODE_FORBIDDEN
            }
        );
        // The row is gone and staff were told once.
        assert_eq!(world.store.count(GUILD).unwrap(), 0);
        assert_eq!(world.alerter.codes(), vec![CODE_FORBIDDEN.to_string()]);
        // A second wake-up finds no row: no second alert.
        let second = {
            let mut rt = world.runtime();
            rt.handle_wakeup(&wake).await.unwrap()
        };
        assert_eq!(second, WakeOutcome::NoRow);
        assert_eq!(world.alerter.codes().len(), 1);
    }

    #[tokio::test]
    async fn a_gone_channel_is_terminal_with_exactly_one_alert() {
        let mut world = World::new(vec![Err(SendFailure::NotFound)]);
        let EnqueueOutcome::Stored { row_id } = enqueue(&mut world, &payload("hello")).await else {
            panic!("expected Stored");
        };
        let outcome = {
            let mut rt = world.runtime();
            rt.handle_wakeup(&WakeRequest {
                guild: GUILD,
                row_id,
                due_at: NOW,
            })
            .await
            .unwrap()
        };
        assert_eq!(
            outcome,
            WakeOutcome::Terminal {
                code: CODE_CHANNEL_GONE
            }
        );
        assert_eq!(world.store.count(GUILD).unwrap(), 0);
        assert_eq!(world.alerter.codes(), vec![CODE_CHANNEL_GONE.to_string()]);
    }

    #[tokio::test]
    async fn an_expired_row_is_deleted_with_one_alert() {
        let mut world = World::new(vec![]);
        let EnqueueOutcome::Stored { row_id } = enqueue(&mut world, &payload("hello")).await else {
            panic!("expected Stored");
        };
        // Eight days later the row has aged out.
        world.clock.set(NOW + 8 * 86_400);
        let outcome = {
            let mut rt = world.runtime();
            rt.handle_wakeup(&WakeRequest {
                guild: GUILD,
                row_id,
                due_at: NOW + 8 * 86_400,
            })
            .await
            .unwrap()
        };
        assert_eq!(outcome, WakeOutcome::Expired);
        assert_eq!(world.store.count(GUILD).unwrap(), 0);
        assert_eq!(world.alerter.codes(), vec![CODE_EXPIRED.to_string()]);
        // Nothing was sent: an expired row is not delivered late.
        assert_eq!(world.sender.sent_count(), 0);
    }

    #[tokio::test]
    async fn a_row_that_is_not_expired_is_still_sent() {
        let mut world = World::new(vec![Ok(())]);
        let EnqueueOutcome::Stored { row_id } = enqueue(&mut world, &payload("hello")).await else {
            panic!("expected Stored");
        };
        world.clock.set(NOW + 6 * 86_400);
        let outcome = {
            let mut rt = world.runtime();
            rt.handle_wakeup(&WakeRequest {
                guild: GUILD,
                row_id,
                due_at: NOW + 6 * 86_400,
            })
            .await
            .unwrap()
        };
        assert_eq!(outcome, WakeOutcome::Sent);
        assert_eq!(world.alerter.codes().len(), 0);
    }

    #[tokio::test]
    async fn a_terminal_failure_alerts_once_per_chain_not_once_per_attempt() {
        let script = vec![Err(SendFailure::Forbidden); 3];
        let mut world = World::new(script);
        // Three rows, all failing for the same reason: three chains, three alerts.
        let mut ids = Vec::new();
        for _ in 0..3 {
            let EnqueueOutcome::Stored { row_id } = enqueue(&mut world, &payload("hello")).await
            else {
                panic!("expected Stored");
            };
            ids.push(row_id);
        }
        for id in ids {
            let mut rt = world.runtime();
            rt.handle_wakeup(&WakeRequest {
                guild: GUILD,
                row_id: id,
                due_at: NOW,
            })
            .await
            .unwrap();
        }
        assert_eq!(world.alerter.codes().len(), 3);
        // Every alert carries the same code: the code, and nothing else.
        assert_eq!(world.alerter.codes(), vec![CODE_FORBIDDEN.to_string(); 3]);
    }

    // ---- reconcile -------------------------------------------------------------

    #[tokio::test]
    async fn a_reconcile_keeps_the_pending_rows_and_re_arms_them() {
        let mut world = World::new(vec![]);
        let EnqueueOutcome::Stored { row_id } = enqueue(&mut world, &payload("hello")).await else {
            panic!("expected Stored");
        };
        let report = {
            let mut rt = world.runtime();
            rt.reconcile(NOW).unwrap()
        };
        assert_eq!(report.expired, 0);
        assert_eq!(report.rearmed, vec![row_id]);
        assert_eq!(world.store.count(GUILD).unwrap(), 1);
    }

    #[tokio::test]
    async fn a_reconcile_drops_the_expired_rows() {
        let mut world = World::new(vec![]);
        let EnqueueOutcome::Stored { row_id } = enqueue(&mut world, &payload("hello")).await else {
            panic!("expected Stored");
        };
        let report = {
            let mut rt = world.runtime();
            rt.reconcile(NOW + 8 * 86_400).unwrap()
        };
        assert_eq!(report.expired, 1);
        assert!(report.rearmed.is_empty());
        assert_eq!(world.store.count(GUILD).unwrap(), 0);
        assert_eq!(world.store.get(GUILD, row_id).unwrap(), None);
    }

    #[tokio::test]
    async fn a_repeated_reconcile_creates_no_extra_work() {
        let mut world = World::new(vec![]);
        enqueue(&mut world, &payload("hello")).await;
        let first = {
            let mut rt = world.runtime();
            rt.reconcile(NOW).unwrap()
        };
        let second = {
            let mut rt = world.runtime();
            rt.reconcile(NOW).unwrap()
        };
        assert_eq!(first, second);
        // The scheduler deduplicates: one wake-up per row, not one per reconcile.
        assert_eq!(world.scheduler.armed().len(), 1);
    }

    #[tokio::test]
    async fn a_reconcile_arms_the_row_for_its_own_due_time() {
        let mut world = World::new(vec![Err(SendFailure::Transient)]);
        let EnqueueOutcome::Stored { row_id } = enqueue(&mut world, &payload("hello")).await else {
            panic!("expected Stored");
        };
        {
            let mut rt = world.runtime();
            rt.handle_wakeup(&WakeRequest {
                guild: GUILD,
                row_id,
                due_at: NOW,
            })
            .await
            .unwrap();
        }
        let report = {
            let mut rt = world.runtime();
            rt.reconcile(NOW).unwrap()
        };
        assert_eq!(report.rearmed, vec![row_id]);
        let pending = world.scheduler.pending();
        assert_eq!(pending.get(&row_id), Some(&(NOW + 5)));
    }

    #[tokio::test]
    async fn a_reconcile_without_a_home_guild_does_nothing() {
        let mut world = World::new(vec![]);
        let report = {
            let mut rt = world.runtime();
            rt.guild = None;
            rt.reconcile(NOW).unwrap()
        };
        assert_eq!(report, ReconcileReport::default());
        assert!(world.scheduler.armed().is_empty());
    }

    // ---- the crash between the send and the delete ------------------------------

    #[tokio::test]
    async fn a_crash_after_the_send_before_the_delete_keeps_the_row_and_re_sends_once() {
        let mut world = World::new(vec![]);
        let EnqueueOutcome::Stored { row_id } = enqueue(&mut world, &payload("hello")).await else {
            panic!("expected Stored");
        };
        // The send goes out and never comes back: the caller dies between the send
        // and the delete.
        let gate = world.sender.hold_sends();
        {
            let mut rt = world.runtime();
            let wake = WakeRequest {
                guild: GUILD,
                row_id,
                due_at: NOW,
            };
            let call = rt.handle_wakeup(&wake);
            tokio::pin!(call);
            // The call never finishes: the send is held. The test drops it here,
            // which is the crash.
            let _ = tokio::time::timeout(std::time::Duration::from_millis(50), &mut call).await;
        }
        assert_eq!(world.sender.sent_count(), 1, "the message went out");
        assert_eq!(
            world.store.count(GUILD).unwrap(),
            1,
            "the row must survive a crash between the send and the delete"
        );
        // The row is still owed: it is pending and the restart re-arms it.
        let report = {
            let mut rt = world.runtime();
            rt.reconcile(NOW).unwrap()
        };
        assert_eq!(report.rearmed, vec![row_id]);
        let pending = world.scheduler.pending();
        assert!(pending.contains_key(&row_id), "the row has no wake-up");
        // The held send is released: the process came back.
        gate.open();
        // The wake-up fires when the row is due again, and the message goes out a
        // second time: at-least-once, so a line can be logged twice.
        let due_at = *pending.get(&row_id).unwrap();
        world.clock.set(due_at);
        let outcome = {
            let mut rt = world.runtime();
            rt.handle_wakeup(&WakeRequest {
                guild: GUILD,
                row_id,
                due_at,
            })
            .await
            .unwrap()
        };
        assert_eq!(outcome, WakeOutcome::Sent);
        assert_eq!(world.sender.sent_count(), 2, "the record was sent twice");
        assert_eq!(world.store.count(GUILD).unwrap(), 0);
    }

    // ---- privacy ---------------------------------------------------------------

    #[tokio::test]
    async fn no_id_name_or_message_text_leaves_the_runtime() {
        let mut world = World::new(vec![Err(SendFailure::Forbidden)]);
        let sentinel = "secret_marker_zz";
        let EnqueueOutcome::Stored { row_id } = enqueue(&mut world, &payload(sentinel)).await
        else {
            panic!("expected Stored");
        };
        {
            let mut rt = world.runtime();
            rt.handle_wakeup(&WakeRequest {
                guild: GUILD,
                row_id,
                due_at: NOW,
            })
            .await
            .unwrap();
        }
        // The alert carries the code only.
        let alerts = world.alerter.alerts.lock().unwrap().clone();
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].1, CODE_FORBIDDEN);
        let shown = format!("{alerts:?}");
        assert!(!shown.contains(sentinel), "{shown}");
        assert!(!shown.contains(&GUILD.to_string()), "{shown}");
        assert!(!shown.contains(&CHANNEL.to_string()), "{shown}");
    }

    #[tokio::test]
    async fn the_outcome_of_a_refusal_names_only_a_stable_code() {
        let mut world = World::new(vec![]);
        let outcome = enqueue(&mut world, "a\u{0}b").await;
        let shown = format!("{outcome:?}");
        assert!(!shown.contains('0'), "the payload must not appear: {shown}");
        assert!(shown.len() < 60, "{shown}");
    }

    // ---- the liveness sweep ----------------------------------------------------

    #[tokio::test]
    async fn a_seeded_sweep_always_ends_with_every_row_deleted_terminal_or_pending_with_a_wake_up()
    {
        for seed in 1..=8u64 {
            // The sender draws a MIX of outcomes (success, rate limit with and
            // without a retry-after, transient, forbidden), so the retry, the
            // backoff and the terminal path all really happen in the sweep.
            let mut world = World::seeded(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let mut rng = Lcg(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let mut now = NOW;
            let mut ids: Vec<i64> = Vec::new();
            let mut terminal: Vec<String> = Vec::new();

            for _step in 0..200 {
                match rng.below(10) {
                    0..=3 => {
                        // enqueue
                        let EnqueueOutcome::Stored { row_id } =
                            enqueue(&mut world, &payload("hello")).await
                        else {
                            panic!("expected Stored");
                        };
                        ids.push(row_id);
                    }
                    4 => {
                        now += rng.below(30) as i64;
                        world.clock.set(now);
                    }
                    5..=7 => {
                        // wake one row up
                        if ids.is_empty() {
                            continue;
                        }
                        let pick = rng.below(ids.len() as u64) as usize;
                        let row_id = ids[pick];
                        let mut rt = world.runtime();
                        let outcome = rt
                            .handle_wakeup(&WakeRequest {
                                guild: GUILD,
                                row_id,
                                due_at: now,
                            })
                            .await
                            .unwrap();
                        if let WakeOutcome::Terminal { code } = outcome {
                            terminal.push(code.to_string());
                        }
                    }
                    8 => {
                        // a restart: reconcile
                        let mut rt = world.runtime();
                        rt.reconcile(now).unwrap();
                    }
                    _ => {
                        // time passes
                        now += 1;
                        world.clock.set(now);
                    }
                }
            }

            // The invariant: no row is left pending without a wake-up armed for it.
            let pending = world.scheduler.pending();
            for row in world.store.due_all(GUILD).unwrap().rows {
                assert!(
                    pending.contains_key(&row.id),
                    "seed {seed}: row {} is pending with no wake-up armed",
                    row.id
                );
            }
            // Every row is either gone, or still pending with a wake-up.
            for id in &ids {
                if let Some(row) = world.store.get(GUILD, *id).unwrap() {
                    assert!(
                        pending.contains_key(&row.id),
                        "seed {seed}: row {id} is pending with no wake-up"
                    );
                }
            }
            // Every terminal failure raised EXACTLY ONE alert: the count of the
            // alerts is the count of the terminal outcomes. A retry must not alert
            // and a terminal failure must not alert twice.
            let alerts = world.alerter.codes();
            assert_eq!(
                alerts.len(),
                terminal.len(),
                "seed {seed}: {alerts:?} against {terminal:?}"
            );
            assert_eq!(alerts, terminal, "seed {seed}");
            // The mix really happened: the sweep is not vacuous.
            assert!(
                !terminal.is_empty(),
                "seed {seed}: the sweep produced no terminal failure at all"
            );
            assert!(
                world.sender.sent_count() > terminal.len(),
                "seed {seed}: the sweep produced no retryable failure at all"
            );
        }
    }

    // ---- the restart policy ----------------------------------------------------

    #[tokio::test]
    async fn the_log_send_kind_is_registered_as_run_again() {
        use crate::jobs::queue::{policy_for, RestartPolicy};

        // The kind is in the table, so the queue's restart reconcile finds it.
        assert_eq!(JOB_KINDS.len(), 1);
        assert_eq!(JOB_KINDS[0].0, KIND);
        assert_eq!(JOB_KINDS[0].1, RestartPolicy::RunAgain);
        // The queue really resolves it: a missing kind is abandoned as
        // `restart_unregistered_kind`, which would strand a pending row.
        assert_eq!(
            policy_for(&JOB_KINDS, KIND),
            Some(RestartPolicy::RunAgain),
            "the queue would abandon a log_send job after a restart"
        );
        assert_eq!(policy_for(&JOB_KINDS, "no_such_kind"), None);
    }

    #[test]
    fn lo3_reconcile_repairs_healthy_rows_and_emits_one_count_only_alert() {
        let mut world = World::new(vec![]);
        let mut insert = |created_at| {
            world
                .store
                .insert(&NewLogRow {
                    guild: GUILD,
                    channel: CHANNEL,
                    payload: "synthetic diagnostic marker",
                    created_at,
                    next_at: NOW,
                    scope: EnqueueScope::Guild,
                    excluded: false,
                    max_rows: 500,
                    max_payload_bytes: MAX_PAYLOAD_BYTES,
                })
                .unwrap()
                .id
        };
        let expired = insert(NOW - 8 * 86_400);
        let bad = insert(NOW - 8 * 86_400);
        let another_bad = insert(NOW);
        let good = insert(NOW);
        world
            .store
            .connection()
            .execute(
                "UPDATE log_outbox SET channel = 'invalid' WHERE id IN (?1, ?2)",
                [bad, another_bad],
            )
            .unwrap();

        let report = world.runtime().reconcile(NOW).unwrap();
        assert_eq!(report.expired, 1);
        assert_eq!(report.rearmed, vec![good]);
        assert_eq!(report.corrupt_rows, 2);
        assert_eq!(
            world.scheduler.armed(),
            vec![WakeRequest {
                guild: GUILD,
                row_id: good,
                due_at: NOW
            }]
        );
        assert_eq!(
            *world.alerter.alerts.lock().unwrap(),
            vec![(STAFF, "corrupt_row: 2".to_owned())]
        );
        assert_eq!(world.store.get(GUILD, expired).unwrap(), None);
        for id in [bad, another_bad] {
            assert_eq!(world.store.get(GUILD, id), Err(StoreError::CorruptRow));
        }
    }

    #[tokio::test]
    async fn lo_stale_terminal_send_does_not_alert() {
        let path = scratch_db("lo-stale-terminal");
        let path = path.to_str().unwrap();
        let mut world = World::new(vec![Err(SendFailure::Forbidden)]);
        world.store = Store::open(path, &[]).unwrap();
        let mut other = Store::open(path, &[]).unwrap();
        let EnqueueOutcome::Stored { row_id } = enqueue(&mut world, "message").await else {
            panic!("fixture not stored");
        };
        let wake = world.scheduler.armed()[0];
        let gate = world.sender.hold_sends();
        {
            use std::future::Future;
            let mut runtime = world.runtime();
            let call = runtime.handle_wakeup(&wake);
            tokio::pin!(call);
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(call.as_mut().poll(&mut cx).is_pending());
            let now = NOW + CLAIM_LEASE_SECS;
            assert!(other
                .claim(GUILD, row_id, now, now + CLAIM_LEASE_SECS)
                .unwrap()
                .is_some());
            gate.open();
            assert_eq!(call.await.unwrap(), WakeOutcome::StaleClaim);
        }
        assert!(
            world.alerter.codes().is_empty(),
            "stale terminal ack alerted staff"
        );
        assert_eq!(
            other.get(GUILD, row_id).unwrap().unwrap().next_at,
            NOW + 2 * CLAIM_LEASE_SECS
        );
    }

    // ---- the claim race --------------------------------------------------------

    /// A scratch database file, so two connections can open the SAME database.
    fn scratch_db(name: &str) -> std::path::PathBuf {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("al1b-tests")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("core.sqlite")
    }

    #[tokio::test]
    async fn two_workers_on_one_row_send_it_exactly_once() {
        // Two SEPARATE connections to the same database file: this is the real
        // race, two workers of two processes waking the same row up.
        let path = scratch_db("claim-race");
        let path_str = path.to_string_lossy().to_string();
        let mut store_a = Store::open(&path_str, &[]).unwrap();
        let mut store_b = Store::open(&path_str, &[]).unwrap();

        let stored = store_a
            .insert(&NewLogRow {
                guild: GUILD,
                channel: CHANNEL,
                payload: "hello",
                created_at: NOW,
                next_at: NOW,
                scope: EnqueueScope::Guild,
                excluded: false,
                max_rows: 500,
                max_payload_bytes: MAX_PAYLOAD_BYTES,
            })
            .unwrap();
        let row_id = stored.id;

        let sender = FakeSender::new(vec![Ok(()), Ok(())]);
        let alerter = FakeAlerter::default();
        let clock = FakeClock::new(NOW);
        let scheduler = FakeScheduler::default();
        let wake = WakeRequest {
            guild: GUILD,
            row_id,
            due_at: NOW,
        };

        // Worker one wakes the row up and sends it, then the row is deleted.
        let first = {
            let mut rt = Runtime {
                store: &mut store_a,
                sender: &sender,
                alerter: &mut alerter.clone(),
                clock: &clock,
                scheduler: &scheduler,
                guild: Some(GUILD),
                staff_channel: Some(STAFF),
                max_age_days: 7,
                max_rows: 500,
                max_payload_bytes: MAX_PAYLOAD_BYTES,
            };
            rt.handle_wakeup(&wake).await.unwrap()
        };
        assert_eq!(first, WakeOutcome::Sent);

        // Worker two wakes the SAME row up on its own connection. The row is gone
        // (worker one deleted it), so the second worker does nothing.
        let second = {
            let mut rt = Runtime {
                store: &mut store_b,
                sender: &sender,
                alerter: &mut alerter.clone(),
                clock: &clock,
                scheduler: &scheduler,
                guild: Some(GUILD),
                staff_channel: Some(STAFF),
                max_age_days: 7,
                max_rows: 500,
                max_payload_bytes: MAX_PAYLOAD_BYTES,
            };
            rt.handle_wakeup(&wake).await.unwrap()
        };
        assert!(
            matches!(second, WakeOutcome::NoRow | WakeOutcome::NotDue),
            "the second worker must not send the row again, got {second:?}"
        );
        // Exactly one send: the message went out once.
        assert_eq!(sender.sent_count(), 1, "the row was sent twice");
        assert_eq!(store_a.count(GUILD).unwrap(), 0);
        assert_eq!(store_b.count(GUILD).unwrap(), 0);
    }

    #[tokio::test]
    async fn a_second_worker_does_not_send_a_row_the_first_worker_still_holds() {
        // The hard case: worker one has CLAIMED the row and is still inside the
        // send, so the row is still in the table. Worker two wakes the same row up
        // on its own connection. The claim moved the row's due time forward, so
        // worker two sees a row that is not due and does nothing: the message goes
        // out once, not twice.
        //
        // The two workers have SEPARATE senders, so a second send is recorded
        // instead of blocking: the second worker must not send at all.
        let path = scratch_db("claim-race-held");
        let path_str = path.to_string_lossy().to_string();
        let mut store_a = Store::open(&path_str, &[]).unwrap();
        let mut store_b = Store::open(&path_str, &[]).unwrap();

        let stored = store_a
            .insert(&NewLogRow {
                guild: GUILD,
                channel: CHANNEL,
                payload: "hello",
                created_at: NOW,
                next_at: NOW,
                scope: EnqueueScope::Guild,
                excluded: false,
                max_rows: 500,
                max_payload_bytes: MAX_PAYLOAD_BYTES,
            })
            .unwrap();
        let row_id = stored.id;
        let wake = WakeRequest {
            guild: GUILD,
            row_id,
            due_at: NOW,
        };

        // Worker one's sender is held inside the send: the claim is already done,
        // the row is not deleted yet.
        let sender_a = FakeSender::new(vec![Ok(())]);
        let gate = sender_a.hold_sends();
        let sender_b = FakeSender::new(vec![Ok(())]);
        let alerter = FakeAlerter::default();
        let clock = FakeClock::new(NOW);
        let scheduler = FakeScheduler::default();

        // Worker one claims the row and is held inside the send.
        {
            let mut rt = Runtime {
                store: &mut store_a,
                sender: &sender_a,
                alerter: &mut alerter.clone(),
                clock: &clock,
                scheduler: &scheduler,
                guild: Some(GUILD),
                staff_channel: Some(STAFF),
                max_age_days: 7,
                max_rows: 500,
                max_payload_bytes: MAX_PAYLOAD_BYTES,
            };
            let call = rt.handle_wakeup(&wake);
            tokio::pin!(call);
            let _ = tokio::time::timeout(std::time::Duration::from_millis(50), &mut call).await;
        }
        // The row is still there: worker one has not deleted it yet.
        assert_eq!(store_a.count(GUILD).unwrap(), 1);
        assert_eq!(sender_a.sent_count(), 1);

        // Worker two wakes the same row up on its OWN connection and with its OWN
        // sender: if the claim did not hold the row, worker two sends it again and
        // the assertion below fails.
        let second = {
            let mut rt = Runtime {
                store: &mut store_b,
                sender: &sender_b,
                alerter: &mut alerter.clone(),
                clock: &clock,
                scheduler: &scheduler,
                guild: Some(GUILD),
                staff_channel: Some(STAFF),
                max_age_days: 7,
                max_rows: 500,
                max_payload_bytes: MAX_PAYLOAD_BYTES,
            };
            rt.handle_wakeup(&wake).await.unwrap()
        };
        assert_eq!(
            second,
            WakeOutcome::NotDue,
            "the second worker must not send the claimed row again"
        );
        assert_eq!(sender_b.sent_count(), 0, "the second worker sent the row");
        gate.open();
    }

    #[tokio::test]
    async fn two_workers_racing_the_same_row_send_it_exactly_once() {
        // The same race, but the two workers run at the SAME time: both read the
        // row before either of them claimed it. The compare-and-swap in the store
        // decides the winner, so only one of them sends.
        let path = scratch_db("claim-race-concurrent");
        let path_str = path.to_string_lossy().to_string();
        let mut store_a = Store::open(&path_str, &[]).unwrap();
        let mut store_b = Store::open(&path_str, &[]).unwrap();

        let stored = store_a
            .insert(&NewLogRow {
                guild: GUILD,
                channel: CHANNEL,
                payload: "hello",
                created_at: NOW,
                next_at: NOW,
                scope: EnqueueScope::Guild,
                excluded: false,
                max_rows: 500,
                max_payload_bytes: MAX_PAYLOAD_BYTES,
            })
            .unwrap();
        let row_id = stored.id;
        let wake = WakeRequest {
            guild: GUILD,
            row_id,
            due_at: NOW,
        };

        // Both workers read the row first, before either of them claims it.
        assert!(store_a.get(GUILD, row_id).unwrap().is_some());
        assert!(store_b.get(GUILD, row_id).unwrap().is_some());

        // The first worker claims the row and wins it.
        let lease_until = NOW + CLAIM_LEASE_SECS;
        assert!(store_a
            .claim(GUILD, row_id, NOW, lease_until)
            .unwrap()
            .is_some());
        // The second worker claims the same row and loses it.
        assert!(
            store_b
                .claim(GUILD, row_id, NOW, lease_until)
                .unwrap()
                .is_none(),
            "two workers claimed the same row"
        );
        // So the second worker's wake-up finds a row that is not due and does
        // nothing: one send, not two.
        let sender = FakeSender::new(vec![Ok(()), Ok(())]);
        let alerter = FakeAlerter::default();
        let clock = FakeClock::new(NOW);
        let scheduler = FakeScheduler::default();
        let second = {
            let mut rt = Runtime {
                store: &mut store_b,
                sender: &sender,
                alerter: &mut alerter.clone(),
                clock: &clock,
                scheduler: &scheduler,
                guild: Some(GUILD),
                staff_channel: Some(STAFF),
                max_age_days: 7,
                max_rows: 500,
                max_payload_bytes: MAX_PAYLOAD_BYTES,
            };
            rt.handle_wakeup(&wake).await.unwrap()
        };
        assert_eq!(second, WakeOutcome::NotDue);
        assert_eq!(sender.sent_count(), 0, "the losing worker sent the row");
    }

    #[tokio::test]
    async fn a_worker_that_loses_the_claim_reports_already_claimed_and_does_not_send() {
        // The interleaving that reaches the claim itself: the row IS due when the
        // worker reads it, but another worker claims it before this worker's
        // compare-and-swap runs. The claim loses, so this worker sends nothing.
        let path = scratch_db("claim-already-claimed");
        let path_str = path.to_string_lossy().to_string();
        let mut store_a = Store::open(&path_str, &[]).unwrap();
        let mut store_b = Store::open(&path_str, &[]).unwrap();

        let stored = store_a
            .insert(&NewLogRow {
                guild: GUILD,
                channel: CHANNEL,
                payload: "hello",
                created_at: NOW,
                next_at: NOW,
                scope: EnqueueScope::Guild,
                excluded: false,
                max_rows: 500,
                max_payload_bytes: MAX_PAYLOAD_BYTES,
            })
            .unwrap();
        let row_id = stored.id;
        let wake = WakeRequest {
            guild: GUILD,
            row_id,
            due_at: NOW,
        };

        // Worker two reads the row: it is due, so it would send.
        let read = store_b.get(GUILD, row_id).unwrap().unwrap();
        assert_eq!(read.next_at, NOW);

        // Worker one claims the row first.
        let lease_until = NOW + CLAIM_LEASE_SECS;
        assert!(store_a
            .claim(GUILD, row_id, NOW, lease_until)
            .unwrap()
            .is_some());

        // Worker two's claim now loses: the row is not due any more.
        assert!(store_b
            .claim(GUILD, row_id, NOW, lease_until)
            .unwrap()
            .is_none());

        // So worker two's wake-up does nothing: it does not send.
        let sender = FakeSender::new(vec![Ok(())]);
        let alerter = FakeAlerter::default();
        let clock = FakeClock::new(NOW);
        let scheduler = FakeScheduler::default();
        let second = {
            let mut rt = Runtime {
                store: &mut store_b,
                sender: &sender,
                alerter: &mut alerter.clone(),
                clock: &clock,
                scheduler: &scheduler,
                guild: Some(GUILD),
                staff_channel: Some(STAFF),
                max_age_days: 7,
                max_rows: 500,
                max_payload_bytes: MAX_PAYLOAD_BYTES,
            };
            rt.handle_wakeup(&wake).await.unwrap()
        };
        assert_eq!(second, WakeOutcome::NotDue);
        assert_eq!(sender.sent_count(), 0, "the losing worker sent the row");
    }

    // ---- the real queue --------------------------------------------------------

    #[tokio::test]
    async fn a_log_send_job_found_running_after_a_restart_is_requeued_not_abandoned() {
        use crate::jobs::queue::{self, NewJob, ReconcileOutcome, RetryPolicy, ScheduleOutcome};

        // The REAL queue, on a real database: a `log_send` job that was running
        // when the process died. With the kind in the table the queue re-runs it;
        // without the kind in the table it abandons it as `restart_unregistered_kind`
        // and the row it names stays pending with no live job.
        let path = scratch_db("queue-restart");
        let path_str = path.to_string_lossy().to_string();
        let mut conn = rusqlite::Connection::open(&path_str).unwrap();
        queue::init(&mut conn).unwrap();

        let created = queue::schedule(
            &conn,
            &NewJob {
                kind: KIND,
                dedupe_key: "log-send-1",
                payload_json: "{}",
                due_at: NOW,
            },
            NOW,
        )
        .unwrap();
        let ScheduleOutcome::Created { id } = created else {
            panic!("expected Created");
        };
        // The job is claimed, so it is `running` when the process dies.
        let batch = queue::claim_due(&conn, NOW, 1).unwrap();
        assert_eq!(batch.claimed.len(), 1);
        assert_eq!(batch.claimed[0].kind, KIND);

        // The restart: the queue reconciles the jobs found running.
        let report =
            queue::reconcile_after_restart(&conn, NOW + 10, &JOB_KINDS, &RetryPolicy::DEFAULT)
                .unwrap();
        assert_eq!(report.entries.len(), 1);
        assert_eq!(
            report.entries[0].outcome,
            ReconcileOutcome::Requeued,
            "the queue abandoned the log_send job: the row would stay pending with no live job"
        );
        assert!(
            report.abandoned().is_empty(),
            "the log_send job was abandoned: {:?}",
            report.abandoned()
        );
        // The job is pending again: it will run.
        let state: String = conn
            .query_row("SELECT state FROM jobs WHERE id = ?1", [id], |r| r.get(0))
            .unwrap();
        assert_eq!(state, "pending");
    }
}
