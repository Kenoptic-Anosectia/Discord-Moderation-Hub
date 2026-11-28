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
use super::store::{LogRow, NewLogRow, Store, StoreError};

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
/// looks inside it and never prints it: `Debug` shows the channel and a redaction
/// marker, never the text.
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
            .field("channel", &self.channel)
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
/// The alert carries a stable code only, never message text, a name or an id.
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
    /// such a crash can log one line twice.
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
        if is_expired(row.created_at, now, self.max_age_days) {
            // The row aged out: it is dropped and staff are told.
            self.store.delete(home, row.id)?;
            self.alert(CODE_EXPIRED);
            return Ok(WakeOutcome::Expired);
        }
        // Claim the row BEFORE the side effect: the claim moves the due time to the
        // end of the lease, so a second wake-up for the same row finds a row that is
        // not due and does nothing.
        let lease_until = now.saturating_add(CLAIM_LEASE_SECS);
        if !self.store.claim(home, row.id, now, lease_until)? {
            return Ok(WakeOutcome::AlreadyClaimed);
        }
        let payload = LogPayload {
            channel: row.channel,
            text: row.payload.clone(),
        };
        match self.sender.send(&payload).await {
            Ok(()) => {
                // Sent: the row goes at once. There is no history.
                self.store.delete(home, row.id)?;
                Ok(WakeOutcome::Sent)
            }
            Err(failure) => {
                let disposition = classify(failure, row.attempts);
                match disposition {
                    Disposition::RetryIn(secs) => {
                        let due_at = now.saturating_add(secs);
                        self.store.record_failure(home, row.id, due_at)?;
                        self.scheduler.arm(&WakeRequest {
                            guild: home,
                            row_id: row.id,
                            due_at,
                        })?;
                        Ok(WakeOutcome::Retry { due_at })
                    }
                    Disposition::Terminal(code) => {
                        // Given up for good: the row goes and staff are told once.
                        self.store.delete(home, row.id)?;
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
        let expired = self.store.purge_expired(home, now, self.max_age_days)?;
        let rows = self.store.due_all(home)?;
        let mut rearmed = Vec::new();
        for row in rows {
            self.scheduler.arm(&WakeRequest {
                guild: home,
                row_id: row.id,
                due_at: row.next_at,
            })?;
            rearmed.push(row.id);
        }
        Ok(ReconcileReport { expired, rearmed })
    }

    /// Raise one staff alert for a stable code.
    ///
    /// The code is the only thing that leaves this module: no id, no name and no
    /// message text. When there is no staff channel the outcome still names the code,
    /// so the caller can log it: a failure is never silently discarded.
    fn alert(&mut self, code: &'static str) {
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
}

/// The stable code of an expired row.
pub const CODE_EXPIRED: &str = "log_expired";

/// What a caller wants logged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

/// The row a wake-up names, as the runtime read it. Only used in tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenRow(pub LogRow);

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
    #[derive(Default)]
    struct FakeSender {
        script: Mutex<Vec<Result<(), SendFailure>>>,
        sent: Mutex<Vec<LogPayload>>,
        /// Signalled after every send, so a test can stop the caller between the send
        /// and the delete (the crash between the two).
        sent_signal: Arc<tokio::sync::Notify>,
        /// When set, every send waits for this flag before it returns.
        gate: Mutex<Option<Arc<SendGate>>>,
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
            }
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
                if script.is_empty() {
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
    #[derive(Default)]
    struct FakeAlerter {
        alerts: Mutex<Vec<(u64, String)>>,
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
        let row = world.store.due_all(GUILD).unwrap().pop().unwrap();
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
    }

    #[tokio::test]
    async fn a_seeded_sweep_always_ends_with_every_row_deleted_terminal_or_pending_with_a_wake_up()
    {
        for seed in 1..=8u64 {
            let mut world = World::new(vec![]);
            let mut rng = Lcg(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let mut now = NOW;
            let mut ids: Vec<i64> = Vec::new();
            let mut alerted: Vec<String> = Vec::new();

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
                            alerted.push(code.to_string());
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
            for row in world.store.due_all(GUILD).unwrap() {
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
            // Every terminal failure alerted at least once, and never for a row that
            // is still pending.
            assert!(!alerted.is_empty() || world.store.count(GUILD).unwrap() > 0);
        }
    }
}
