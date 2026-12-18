//! Bump reminder runtime (BU2).
//!
//! The thin layer between the pure policy ([`super::policy`]) and Discord. It does
//! four things and nothing else:
//!
//! 1. **Detect.** A message event becomes [`policy::MessageFacts`]; the policy decides
//!    whether it is a real bump confirmation. The runtime adds one restriction of its
//!    own: the message must come from the configured bump channel.
//! 2. **Persist.** A confirmed bump is written to the `bump_state` row (see
//!    [`super::repository`]) and the cycle number grows by one.
//! 3. **Schedule.** The row owns the reminder; queue jobs are disposable wake-ups.
//!    The queue deduplicates by guild, cycle, due time and persisted wake generation.
//! 4. **Command logic.** `/bump status` and the staff-only `/bump reset` are plain
//!    async functions plus pure reply builders; the poise registration is the wiring
//!    card's job (W3).
//!
//! Every Discord and queue call sits behind a small trait so the tests inject fakes.
//! The decision functions are pure: `now` and the ids are passed in, no clock is read,
//! no randomness is used, and no serenity type appears in this file.
//!
//! Modes: `shadow` performs no send at all and only produces a structured
//! [`WouldDo`] record (counts and stable codes, never message text).

use super::config::BumpSettings;
use super::policy::{self, BumpConfig, Decision, IgnoreReason, MessageFacts, ReminderStatus};
use super::repository::{BumpState, RepoError, Repository};
use crate::jobs::queue::JobState;

use std::future::Future;
use std::pin::Pin;

/// A boxed future, so the traits below need no serenity dependency.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The job kind used for bump reminders. It is registered with
/// [`RestartPolicy::AtMostOnce`]: a reminder is a user-visible post and must never
/// be repeated after a restart.
pub const KIND_REMINDER: &str = "bump_reminder";

/// The `(kind, policy)` table the job queue's restart reconciliation uses.
pub const KIND_TABLE: &[(&str, crate::jobs::queue::RestartPolicy)] =
    &[(KIND_REMINDER, crate::jobs::queue::RestartPolicy::AtMostOnce)];

/// Stable reason codes. Never carries message text, a name or a member id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeError {
    /// The stored row could not be read back exactly.
    CorruptState,
    /// The database or table was temporarily busy or locked.
    ///
    /// Errors already converted through `StorageError` at startup cannot be
    /// reclassified here because `StorageError` erases the raw SQLite error code.
    StorageBusy,
    /// The stored cycle is not yet due at the handler's clock reading.
    NotYetDue { retry_in: i64 },
    /// An older owed cycle is due but a newer genuine confirmation was admitted and is not
    /// persisted yet. The newer confirmation has priority, so the older wake waits.
    ConfirmationPending { retry_in: i64 },
    /// The job queue refused the schedule.
    QueueRefused,
    /// The reminder could not be posted.
    SendFailed,
    /// The command was used by somebody who is not staff.
    NotStaff,
    /// The command came from a guild other than the configured home guild, or no
    /// home guild is configured while the feature is on.
    WrongGuild,
    /// The feature is off (or its configuration was refused).
    Disabled,
}

impl RuntimeError {
    /// The stable machine code.
    pub fn code(&self) -> &'static str {
        match self {
            RuntimeError::CorruptState => "corrupt_state",
            RuntimeError::StorageBusy => "storage_busy",
            RuntimeError::NotYetDue { .. } => "not_yet_due",
            RuntimeError::ConfirmationPending { .. } => "confirmation_pending",
            RuntimeError::QueueRefused => "queue_refused",
            RuntimeError::SendFailed => "send_failed",
            RuntimeError::NotStaff => "not_staff",
            RuntimeError::WrongGuild => "wrong_guild",
            RuntimeError::Disabled => "disabled",
        }
    }
}

impl std::fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for RuntimeError {}

impl From<RepoError> for RuntimeError {
    fn from(e: RepoError) -> Self {
        match e {
            RepoError::Busy => RuntimeError::StorageBusy,
            // The storage layer's own codes stay visible to the caller.
            RepoError::Storage(_) => RuntimeError::CorruptState,
            RepoError::CorruptRow => RuntimeError::CorruptState,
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

/// What a reminder message says and who it may mention.
///
/// The allowed mentions are explicit and minimal: only the bump role. The content is
/// fixed text; the runtime never copies a message body into a reminder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reminder {
    /// The channel the reminder goes to.
    pub channel_id: u64,
    /// The only role the reminder may mention. `None` means no mention at all.
    pub role_id: Option<u64>,
    /// The reminder text. Fixed wording, never a message body.
    pub content: String,
}

impl Reminder {
    /// The allowed mention string for this reminder: `<@&id>` for the bump role, or
    /// an empty string when no role may be mentioned.
    pub fn allowed_mention(&self) -> String {
        match self.role_id {
            Some(id) => format!("<@&{id}>"),
            None => String::new(),
        }
    }
}

/// Where a reminder is posted. Discord calls live behind this trait.
pub trait ReminderChannel: Send + Sync {
    /// Post `reminder`. `Err` means the post did not happen.
    fn send(&self, reminder: &Reminder) -> BoxFuture<'_, Result<(), RuntimeError>>;
}

/// The request to schedule one reminder job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRequest {
    /// The job kind. Always [`KIND_REMINDER`] here.
    pub kind: &'static str,
    /// The dedupe key for this guild, cycle, due time and wake generation.
    pub dedupe_key: String,
    /// The JSON payload: guild id, cycle and due time.
    pub payload_json: String,
    /// When the job becomes due (unix seconds).
    pub due_at: i64,
}

/// What the queue did with a schedule request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleOutcome {
    /// A new job row was created.
    Created,
    /// The dedupe key already existed; nothing was written.
    Duplicate { state: JobState },
}

/// One reminder job, as the queue hands it out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReminderJob {
    /// The job id.
    pub id: i64,
    /// The job kind.
    pub kind: String,
    /// The payload the job carries.
    pub payload_json: String,
}

impl ReminderJob {
    /// The reminder job of a claimed job, if that job is a reminder at all.
    ///
    /// The wiring card's handler uses this to turn the queue's claimed job into
    /// the runtime's job.
    pub fn from_claimed(claimed: &crate::jobs::queue::ClaimedJob) -> Option<Self> {
        if claimed.kind != KIND_REMINDER {
            return None;
        }
        Some(Self {
            id: claimed.id,
            kind: claimed.kind.clone(),
            payload_json: claimed.payload_json.clone(),
        })
    }
}

/// The durable job queue. The real implementation calls
/// [`crate::jobs::queue::schedule`] and [`crate::jobs::queue::claim_due`]; the tests
/// use a fake that behaves the same way.
pub trait JobQueue: Send + Sync {
    /// Schedule one job. `Err` means the job was not scheduled.
    fn schedule(&self, request: &JobRequest) -> Result<ScheduleOutcome, RuntimeError>;
    /// The jobs that are due at `now`, claimed (at most `limit` of them).
    ///
    /// A reminder is only ever sent from a job this queue handed out.
    fn claim_due(&self, now: i64, limit: u32) -> Result<Vec<ReminderJob>, RuntimeError>;
}

/// The payload of a reminder job: the guild, the cycle and the due time the job
/// carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReminderPayload {
    /// The guild the cycle belongs to.
    pub guild: u64,
    /// The cycle the job was scheduled for.
    pub cycle: i64,
    /// The due time the job carries.
    pub due_at: i64,
}

/// Read the payload of a reminder job.
///
/// Pure: a payload that is not a plain object with the three plain fields is
/// refused with a stable code. The text is never echoed.
pub fn parse_reminder_payload(text: &str) -> Result<ReminderPayload, RuntimeError> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|_| RuntimeError::CorruptState)?;
    let Some(object) = value.as_object() else {
        return Err(RuntimeError::CorruptState);
    };
    let guild = object
        .get("guild")
        .and_then(serde_json::Value::as_u64)
        .ok_or(RuntimeError::CorruptState)?;
    let cycle = object
        .get("cycle")
        .and_then(serde_json::Value::as_i64)
        .ok_or(RuntimeError::CorruptState)?;
    let due_at = object
        .get("due_at")
        .and_then(serde_json::Value::as_i64)
        .ok_or(RuntimeError::CorruptState)?;
    Ok(ReminderPayload {
        guild,
        cycle,
        due_at,
    })
}

/// Who is allowed to use the staff-only command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaffCheck {
    /// The caller may reset the cycle.
    Staff,
    /// The caller may not.
    NotStaff,
}

/// What the runtime would do, in shadow mode. Counts and stable codes only; there is
/// no message text and no member id in this record.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WouldDo {
    /// How many reminders would have been sent.
    pub reminders: usize,
    /// How many cycles would have been started.
    pub cycles: usize,
    /// How many job rows would have been scheduled.
    pub jobs: usize,
    /// The reason codes behind the counts.
    pub codes: Vec<&'static str>,
}

impl WouldDo {
    fn note(&mut self, code: &'static str) {
        if !self.codes.contains(&code) {
            self.codes.push(code);
        }
    }
}

/// Stable reason codes for a message that was not counted as a bump.
///
/// The runtime adds one reason to the policy's: a message from a channel other
/// than the configured bump channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IgnoreCode {
    /// The message came from a webhook.
    Webhook,
    /// The message was outside the configured guild (or in no guild).
    WrongGuild,
    /// The author is not the configured listing bot.
    NotListingBot,
    /// The author id matches but the author is not a bot account.
    NotBotAccount,
    /// The message id was zero.
    InvalidMessageId,
    /// Neither the text nor the embed text holds the success marker.
    NoSuccessMarker,
    /// The message id was already confirmed, or is older than the last one.
    AlreadySeen,
    /// The message came from a channel other than the configured bump channel.
    WrongChannel,
}

impl IgnoreCode {
    /// The stable machine code.
    pub fn code(&self) -> &'static str {
        match self {
            IgnoreCode::Webhook => "webhook",
            IgnoreCode::WrongGuild => "wrong_guild",
            IgnoreCode::NotListingBot => "not_listing_bot",
            IgnoreCode::NotBotAccount => "not_bot_account",
            IgnoreCode::InvalidMessageId => "invalid_message_id",
            IgnoreCode::NoSuccessMarker => "no_success_marker",
            IgnoreCode::AlreadySeen => "already_seen",
            IgnoreCode::WrongChannel => "wrong_channel",
        }
    }

    /// The runtime's code for a policy reason.
    pub fn from_policy(reason: IgnoreReason) -> Self {
        match reason {
            IgnoreReason::Webhook => IgnoreCode::Webhook,
            IgnoreReason::WrongGuild => IgnoreCode::WrongGuild,
            IgnoreReason::NotListingBot => IgnoreCode::NotListingBot,
            IgnoreReason::NotBotAccount => IgnoreCode::NotBotAccount,
            IgnoreReason::InvalidMessageId => IgnoreCode::InvalidMessageId,
            IgnoreReason::NoSuccessMarker => IgnoreCode::NoSuccessMarker,
            IgnoreReason::AlreadySeen => IgnoreCode::AlreadySeen,
        }
    }
}

/// What the runtime observed about one message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Observation {
    /// The message was a real bump confirmation; a cycle was started.
    Confirmed {
        /// The message id that confirmed the bump.
        message_id: u64,
        /// When the reminder becomes due.
        next_due: i64,
        /// The cycle number that was started.
        cycle: i64,
    },
    /// The message was not a bump confirmation. The reason code is stable.
    Ignored(IgnoreCode),
    /// The message was already seen, but the reminder job of the current cycle was
    /// missing and has now been scheduled.
    Repaired {
        /// The cycle whose job was scheduled.
        cycle: i64,
    },
    /// The feature is off or its configuration was refused; nothing happened.
    Disabled,
}

/// What a re-arm did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RearmOutcome {
    /// Nothing to do: the feature is off or in shadow, there is no cycle, or the
    /// cycle is already reminded.
    NothingToDo,
    /// A pending or running wake-up for the current cycle and due time already existed.
    AlreadyScheduled,
    /// A new job was scheduled for the current cycle and due time.
    Scheduled,
}

/// The outcome of a `/bump status` or `/bump reset` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandOutcome {
    /// The command ran; the reply text is ready.
    Done {
        /// The reply text. It never carries a member name or message text.
        reply: String,
    },
    /// The caller is not staff.
    NotStaff {
        /// The reply text.
        reply: String,
    },
    /// The command came from another guild. Nothing was changed.
    WrongGuild {
        /// The reply text. It never names the home guild.
        reply: String,
    },
    /// The feature is off.
    Disabled {
        /// The reply text.
        reply: String,
    },
    /// The stored state could not be read.
    Failed {
        /// The reply text.
        reply: String,
    },
}

/// What one attempt to apply a validated confirmation did to the stored row.
///
/// A `Result` alone cannot say whether the row changed: the row write and the wake-up
/// scheduling are two steps, and the second may fail after the first has committed. The
/// owner needs the difference, because only a committed row discharges a retained candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmOutcome {
    /// The row was committed (a new cycle started). `schedule` is the result of the wake-up
    /// scheduling that followed; an `Err` there is schedule debt, not a lost confirmation.
    Written {
        /// What the runtime observed.
        observation: Observation,
        /// The scheduling result after the commit.
        schedule: Result<(), RuntimeError>,
    },
    /// The row was not changed: disabled, shadow, ignored, or already seen. For an already
    /// seen message `schedule` carries the result of repairing the current cycle's wake-up.
    NotWritten {
        /// What the runtime observed.
        observation: Observation,
        /// The repair result for the current cycle's wake-up.
        schedule: Result<(), RuntimeError>,
    },
}

/// What a reset did, with the commit separated from the scheduling that follows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetReport {
    /// The command outcome as `reset` reports it when everything worked.
    pub outcome: CommandOutcome,
    /// True when the new cycle was written to the row.
    pub committed: bool,
    /// The wake-up scheduling result after the commit. `Err` means committed but unscheduled.
    pub schedule: Result<(), RuntimeError>,
}

/// The runtime's view of the world: the configuration, the stored state and the two
/// outbound traits.
///
/// Use one serialized owner per guild for observe, reset, rearm and job handling.
/// The mutable repository borrow enforces this for a shared instance, not for
/// independently opened connections. Do not hold a SQLite write transaction while
/// scheduling on the queue's connection to the shared core database.
pub struct Runtime<'a> {
    /// The parsed settings.
    pub settings: &'a BumpSettings,
    /// The validated policy configuration.
    pub config: BumpConfig,
    /// The stored bump state.
    pub repo: &'a mut Repository,
    /// The job queue.
    pub queue: &'a dyn JobQueue,
    /// The channel reminders are posted to.
    pub channel: &'a dyn ReminderChannel,
}

/// Key for a wake-up at this due time. A new generation bypasses a terminal key.
pub fn dedupe_key(guild: u64, cycle: i64, due_at: i64, wake_gen: i64) -> String {
    format!("bump:{guild}:{cycle}:{due_at}:{wake_gen}")
}

/// The payload of the reminder job for one cycle and due time. It holds the guild
/// id, the cycle number and the due time and nothing else.
pub fn payload_json(guild: u64, cycle: i64, due_at: i64) -> String {
    format!("{{\"guild\":{guild},\"cycle\":{cycle},\"due_at\":{due_at}}}")
}

/// Build the reminder a cycle owes.
pub fn build_reminder(settings: &BumpSettings, cycle: i64) -> Reminder {
    Reminder {
        channel_id: settings.channel_id.unwrap_or(0),
        role_id: settings.role_id,
        content: format!("Bump reminder: the server can be bumped again (cycle {cycle})."),
    }
}

/// The reply of `/bump status` for a guild with no cycle yet.
pub fn status_reply_no_cycle() -> String {
    "No bump cycle is running. The next bump will start one.".to_string()
}

/// The reply of `/bump status`.
///
/// The reply carries the time and the message id of the last confirmation and the
/// time the next reminder is due. It never carries a member name or message text.
pub fn status_reply(state: &BumpState, status: ReminderStatus, now: i64) -> String {
    let cycle = state.cycle;
    let last = match (state.last_bump_at, state.last_bumper) {
        (Some(at), Some(id)) => format!("last bump: message {id} at {at}"),
        (Some(at), None) => format!("last bump: at {at}"),
        (None, _) => "last bump: none recorded".to_string(),
    };
    let next = match status {
        ReminderStatus::NoCycle => "next reminder: no cycle running".to_string(),
        ReminderStatus::NotYet { due_at } => format!("next reminder: due at {due_at}"),
        ReminderStatus::Due { due_at } => format!("next reminder: due now (was due at {due_at})"),
        ReminderStatus::AlreadyReminded { due_at } => {
            format!("next reminder: already sent for this cycle (due at {due_at})")
        }
    };
    let state_text = if state.reminded {
        "reminded"
    } else {
        "not reminded"
    };
    format!("Bump status (cycle {cycle}): {last}; {next}; {state_text}; checked at {now}.")
}

/// The reply of `/bump reset` for a caller who is not staff.
pub fn reset_reply_not_staff() -> String {
    "Only staff can reset the bump cycle.".to_string()
}

/// The reply of `/bump reset` after a successful reset.
pub fn reset_reply_done(state: &BumpState) -> String {
    format!(
        "Bump cycle reset: cycle {} is running and its reminder is due at {}.",
        state.cycle,
        state
            .next_due_at
            .map(|at| at.to_string())
            .unwrap_or_else(|| "unknown".to_string())
    )
}

/// The reply of a command that came from another guild.
///
/// It says nothing was done and never names the home guild.
pub fn command_reply_wrong_guild() -> String {
    "This command can only be used in the configured server. Nothing was changed.".to_string()
}

/// The reply of `/bump reset` in shadow mode.
///
/// Shadow changes nothing, so the reply says so. It names the cycle a real reset
/// would have started.
pub fn reset_reply_shadow(would_cycle: i64, would_due_at: i64) -> String {
    format!(
        "Shadow mode: nothing was changed. A reset would start cycle {would_cycle}, \
         with its reminder due at {would_due_at}."
    )
}

impl Runtime<'_> {
    /// True when the feature may act at all.
    pub fn is_enabled(&self) -> bool {
        self.settings.effective_mode() != crate::settings::Mode::Off
    }

    /// True when the feature may only record what it would do.
    pub fn is_shadow(&self) -> bool {
        self.settings.effective_mode() == crate::settings::Mode::Shadow
    }

    /// The stored row for the configured guild, or an empty state when there is none.
    pub fn load_state(&self) -> Result<BumpState, RuntimeError> {
        let guild = self.config.guild_id();
        Ok(self
            .repo
            .load(guild)?
            .unwrap_or_else(|| BumpState::empty(guild)))
    }

    /// The channel restriction: only the configured bump channel counts.
    ///
    /// It fails closed: a runtime without a configured channel trusts no message
    /// at all, because it cannot tell the bump channel from any other one.
    fn channel_allowed(&self, facts: &MessageFacts) -> bool {
        match self.settings.channel_id {
            Some(id) => facts.channel_id == id,
            None => false,
        }
    }

    /// Observe one message: detect a bump, persist the cycle and schedule the
    /// reminder job for it.
    ///
    /// The decision is the policy's. A confirmed bump starts a new cycle: the row is
    /// written with the new cycle number and the reminder is not marked as sent, and
    /// the job for that cycle is scheduled. A message that is not a confirmation
    /// changes nothing.
    ///
    /// In shadow mode the decision is still made and reported, but nothing is
    /// written and no job is scheduled: a shadow run must not arm a real reminder.
    pub fn observe(&mut self, facts: &MessageFacts, now: i64) -> Result<Observation, RuntimeError> {
        match self.confirm(facts, now)? {
            ConfirmOutcome::Written {
                observation,
                schedule,
            }
            | ConfirmOutcome::NotWritten {
                observation,
                schedule,
            } => schedule.map(|()| observation),
        }
    }

    /// The stateless part of the decision, before any row is read.
    ///
    /// `None` means `facts` is a genuine confirmation as far as the message alone can tell
    /// (the feature is live, the channel, guild, author, bot flag, webhook flag, id and
    /// success marker all hold). Whether the id is already covered by the stored watermark
    /// still depends on the row. `Some` is the observation of traffic that must never occupy a
    /// retained slot, spend a retry budget or move a watermark.
    pub fn screen(&self, facts: &MessageFacts) -> Option<Observation> {
        if !self.is_enabled() {
            return Some(Observation::Disabled);
        }
        if !self.channel_allowed(facts) {
            return Some(Observation::Ignored(IgnoreCode::WrongChannel));
        }
        // No row is consulted: an empty state never reports `AlreadySeen`.
        match policy::decide(facts, &self.config, &policy::State::default(), 0) {
            Decision::Confirmed(_) => None,
            ignored @ Decision::Ignored(_) => Some(Observation::Ignored(IgnoreCode::from_policy(
                ignore_reason(&ignored),
            ))),
        }
    }

    /// The least a retained candidate needs: the identity the policy checks, a success marker
    /// and nothing else. The message body and embed text never stay in memory.
    pub fn minimal_facts(&self, facts: &MessageFacts) -> MessageFacts {
        MessageFacts {
            message_id: facts.message_id,
            guild_id: facts.guild_id,
            channel_id: facts.channel_id,
            author_id: facts.author_id,
            author_is_bot: facts.author_is_bot,
            is_webhook: facts.is_webhook,
            content: self.config.success_marker().to_string(),
            embeds_text: String::new(),
            interaction_name: None,
        }
    }

    /// Apply one validated confirmation observed at `observed_at` and report what changed.
    ///
    /// `observed_at` fixes the cycle start and the deadline; it is never compared with the
    /// stored time (a clock that stepped back must not discard a genuinely newer message).
    /// `Err` is returned only for a failure BEFORE the row commit: nothing was written, so a
    /// retained candidate stays owed. Once the row has committed, a scheduling failure is part
    /// of the `Ok` outcome as schedule debt.
    pub fn confirm(
        &mut self,
        facts: &MessageFacts,
        observed_at: i64,
    ) -> Result<ConfirmOutcome, RuntimeError> {
        let not_written = |observation| ConfirmOutcome::NotWritten {
            observation,
            schedule: Ok(()),
        };
        if !self.is_enabled() {
            return Ok(not_written(Observation::Disabled));
        }
        if !self.channel_allowed(facts) {
            return Ok(not_written(Observation::Ignored(IgnoreCode::WrongChannel)));
        }
        let current = self.load_state()?;
        let policy_state = current.to_policy();
        let (decision, next_state) =
            policy::observe(facts, &self.config, &policy_state, observed_at);
        let Decision::Confirmed(confirmation) = decision else {
            // A redelivered confirmation re-runs the idempotent schedule for the
            // current cycle: a queue that refused the schedule left the cycle with
            // no job, and the dedupe key makes a second schedule harmless.
            let mut observation =
                Observation::Ignored(IgnoreCode::from_policy(ignore_reason(&decision)));
            let mut schedule = Ok(());
            if let Decision::Ignored(IgnoreReason::AlreadySeen) = decision {
                match self.repair_schedule(&current) {
                    Ok(Some(repaired)) => observation = repaired,
                    Ok(None) => {}
                    Err(error) => schedule = Err(error),
                }
            }
            return Ok(ConfirmOutcome::NotWritten {
                observation,
                schedule,
            });
        };
        let cycle = current.cycle + 1;
        let observation = Observation::Confirmed {
            message_id: confirmation.message_id,
            next_due: confirmation.next_due,
            cycle,
        };
        if self.is_shadow() {
            // Shadow writes nothing and schedules nothing.
            return Ok(not_written(observation));
        }
        let next = BumpState::from_policy(
            self.config.guild_id(),
            cycle,
            &next_state,
            Some(confirmation.next_due),
        );
        self.repo.save(&next)?;
        // From here the row is committed whatever the scheduling does.
        let schedule = self.schedule_for(&next, confirmation.next_due).map(|_| ());
        Ok(ConfirmOutcome::Written {
            observation,
            schedule,
        })
    }

    /// Re-run the schedule of the current cycle.
    ///
    /// It is the repair for a cycle whose schedule was refused: the dedupe key
    /// makes the call idempotent: an active job is left alone; a missing or
    /// terminal one is replaced. It returns `None` when there is nothing to
    /// repair (no cycle, the cycle is already reminded, or the feature is in
    /// shadow mode).
    fn repair_schedule(
        &mut self,
        current: &BumpState,
    ) -> Result<Option<Observation>, RuntimeError> {
        if self.is_shadow() {
            return Ok(None);
        }
        if current.cycle <= 0 || current.reminded {
            return Ok(None);
        }
        let Some(due_at) = current.next_due_at else {
            return Ok(None);
        };
        let outcome = self.schedule_for(current, due_at)?;
        Ok(
            (outcome == RearmOutcome::Scheduled).then_some(Observation::Repaired {
                cycle: current.cycle,
            }),
        )
    }

    /// Ensure a wake-up exists for an already persisted, unmarked cycle.
    fn schedule_for(
        &mut self,
        state: &BumpState,
        due_at: i64,
    ) -> Result<RearmOutcome, RuntimeError> {
        match self.schedule_wake(state, due_at)? {
            ScheduleOutcome::Created => return Ok(RearmOutcome::Scheduled),
            ScheduleOutcome::Duplicate { state } if !state.is_terminal() => {
                return Ok(RearmOutcome::AlreadyScheduled);
            }
            ScheduleOutcome::Duplicate { .. } => {}
        }

        // Commit the next generation before a single retry. If the queue refuses,
        // a later rearm can retry from the persisted row without losing the debt.
        let mut next = state.clone();
        next.wake_gen = next
            .wake_gen
            .checked_add(1)
            .ok_or(RuntimeError::CorruptState)?;
        self.repo.save(&next)?;
        match self.schedule_wake(&next, due_at)? {
            ScheduleOutcome::Created => Ok(RearmOutcome::Scheduled),
            ScheduleOutcome::Duplicate { state } if !state.is_terminal() => {
                Ok(RearmOutcome::AlreadyScheduled)
            }
            ScheduleOutcome::Duplicate { .. } => Err(RuntimeError::QueueRefused),
        }
    }

    fn schedule_wake(
        &self,
        state: &BumpState,
        due_at: i64,
    ) -> Result<ScheduleOutcome, RuntimeError> {
        let request = JobRequest {
            kind: KIND_REMINDER,
            dedupe_key: dedupe_key(state.guild, state.cycle, due_at, state.wake_gen),
            payload_json: payload_json(state.guild, state.cycle, due_at),
            due_at,
        };
        self.queue.schedule(&request)
    }

    /// Re-arm after queue reconciliation and before workers claim on startup.
    ///
    /// The stored due time may be stale (the interval was changed at the
    /// restart). The policy decides what is due now; the row is updated and a job
    /// scheduled for that moment. Old jobs for a different due time do nothing.
    /// A terminal duplicate at the current due time needs a fresh generation.
    ///
    /// The result tells the truth: [`RearmOutcome::NothingToDo`] when there is
    /// nothing to do, [`RearmOutcome::AlreadyScheduled`] when the job was already
    /// there and [`RearmOutcome::Scheduled`] when a new job was created.
    pub fn rearm(&mut self, now: i64) -> Result<RearmOutcome, RuntimeError> {
        if !self.is_enabled() || self.is_shadow() {
            return Ok(RearmOutcome::NothingToDo);
        }
        let mut state = self.load_state()?;
        if state.cycle <= 0 || state.reminded {
            return Ok(RearmOutcome::NothingToDo);
        }
        let status = policy::reminder_status(&state.to_policy(), &self.config, now);
        let due_at = match status {
            ReminderStatus::NotYet { due_at } | ReminderStatus::Due { due_at } => due_at,
            _ => return Ok(RearmOutcome::NothingToDo),
        };
        if state.next_due_at != Some(due_at) {
            state.next_due_at = Some(due_at);
            self.repo.save(&state)?;
        }
        self.schedule_for(&state, due_at)
    }

    /// The outcome of the reminder job for one cycle.
    ///
    /// The decision is pure: given the stored state and `now`, it says whether a
    /// reminder is owed. A cycle that was already reminded owes nothing, and a
    /// cycle that is not due yet owes nothing.
    pub fn reminder_due(&self, state: &BumpState, now: i64) -> bool {
        matches!(
            stored_reminder_status(state, now),
            ReminderStatus::Due { .. }
        )
    }

    /// Run the reminder of one job the queue handed out.
    ///
    /// A wake-up only acts for the configured guild and the stored cycle and due
    /// time. The row alone determines whether a reminder is owed.
    ///
    /// The cycle is marked as reminded BEFORE the post, so a crash between the mark
    /// and the post cannot produce a second reminder. The mark is conditional on
    /// guild, cycle, due time and the row not already being marked. If the post
    /// fails, the failure is reported to the caller by code; the cycle stays
    /// marked, because a repeated post would be a duplicate.
    ///
    /// In shadow mode nothing is written and nothing is posted.
    pub async fn run_reminder(
        &mut self,
        now: i64,
        job: &ReminderJob,
    ) -> Result<bool, RuntimeError> {
        if !self.is_enabled() || self.is_shadow() || job.kind != KIND_REMINDER {
            return Ok(false);
        }
        let payload = parse_reminder_payload(&job.payload_json)?;
        if payload.guild != self.config.guild_id() {
            return Ok(false);
        }
        let state = self.load_state()?;
        match stored_reminder_status(&state, now) {
            ReminderStatus::Due { due_at } => {
                if state.cycle != payload.cycle || due_at != payload.due_at {
                    return Ok(false);
                }
                if !self.repo.mark_reminded(state.guild, state.cycle, due_at)? {
                    return Ok(false);
                }
                let reminder = build_reminder(self.settings, state.cycle);
                self.channel.send(&reminder).await?;
                Ok(true)
            }
            ReminderStatus::NotYet { due_at } => {
                if state.cycle != payload.cycle || due_at != payload.due_at {
                    return Ok(false);
                }
                Err(RuntimeError::NotYetDue {
                    retry_in: due_at.saturating_sub(now).max(1),
                })
            }
            ReminderStatus::AlreadyReminded { .. } | ReminderStatus::NoCycle => Ok(false),
        }
    }

    /// True when this wake would claim the send for the stored row right now: the payload is
    /// well formed and for this guild, and the stored cycle, due time and unmarked row match
    /// it at a clock reading that has reached the due time.
    ///
    /// It only reads. The owner asks it before `run_reminder` so that an admitted newer
    /// confirmation can be resolved first; a wake that would not send anyway (stale, marked,
    /// early) never waits for a candidate.
    pub fn wake_owes_send(&self, now: i64, job: &ReminderJob) -> Result<bool, RuntimeError> {
        if !self.is_enabled() || self.is_shadow() || job.kind != KIND_REMINDER {
            return Ok(false);
        }
        let payload = parse_reminder_payload(&job.payload_json)?;
        if payload.guild != self.config.guild_id() {
            return Ok(false);
        }
        let state = self.load_state()?;
        Ok(matches!(
            stored_reminder_status(&state, now),
            ReminderStatus::Due { due_at }
                if state.cycle == payload.cycle && due_at == payload.due_at
        ))
    }

    /// True when a command may act for the guild it was invoked in.
    ///
    /// The commands are registered globally, so they can be invoked from ANY guild
    /// the bot is in. Only the configured home guild may act. When the feature is
    /// on and no home guild is configured the check FAILS CLOSED: the command is
    /// denied and nothing changes.
    pub fn allows_command_from(&self, guild_id: Option<u64>) -> bool {
        match self.settings.guild_id {
            Some(home) => guild_id == Some(home),
            // No home guild configured: deny, whatever the caller says.
            None => false,
        }
    }

    /// `/bump status`: report the stored cycle.
    ///
    /// `guild_id` is the guild the command was invoked in. A command from another
    /// guild is denied and changes nothing.
    pub fn status(
        &mut self,
        guild_id: Option<u64>,
        now: i64,
    ) -> Result<CommandOutcome, RuntimeError> {
        if !self.is_enabled() {
            return Ok(CommandOutcome::Disabled {
                reply: "The bump feature is off.".to_string(),
            });
        }
        if !self.allows_command_from(guild_id) {
            return Ok(CommandOutcome::WrongGuild {
                reply: command_reply_wrong_guild(),
            });
        }
        let state = self.load_state()?;
        let status = stored_reminder_status(&state, now);
        Ok(CommandOutcome::Done {
            reply: status_reply(&state, status, now),
        })
    }

    /// `/bump reset`: staff only.
    ///
    /// A reset starts a new cycle from `now` and keeps the last confirmed message id,
    /// so an old message cannot undo the reset. The new cycle gets its own job: the
    /// cycle number grows, so the dedupe key differs from the previous cycle's.
    ///
    /// In shadow mode nothing is written and no job is scheduled.
    ///
    /// `guild_id` is the guild the command was invoked in. A command from another
    /// guild is denied and changes nothing.
    pub fn reset(
        &mut self,
        staff: StaffCheck,
        guild_id: Option<u64>,
        now: i64,
    ) -> Result<CommandOutcome, RuntimeError> {
        let report = self.reset_absorbing(staff, guild_id, now, None)?;
        report.schedule?;
        Ok(report.outcome)
    }

    /// `/bump reset` with the commit and the scheduling reported separately, and with the
    /// message id of an admitted, not yet persisted confirmation absorbed into the watermark.
    ///
    /// The new cycle, its time and due, and `max(stored watermark, absorb)` are written by one
    /// row save, so a superseded candidate can never confirm later. A denial, a disabled or
    /// shadow runtime, or a failed save writes nothing and `committed` is false. `Err` is
    /// returned only when the row could not be read or saved; a scheduling failure after the
    /// save is `committed: true` with `schedule: Err(..)`.
    pub fn reset_absorbing(
        &mut self,
        staff: StaffCheck,
        guild_id: Option<u64>,
        now: i64,
        absorb: Option<u64>,
    ) -> Result<ResetReport, RuntimeError> {
        let refused = |outcome| ResetReport {
            outcome,
            committed: false,
            schedule: Ok(()),
        };
        if !self.is_enabled() {
            return Ok(refused(CommandOutcome::Disabled {
                reply: "The bump feature is off.".to_string(),
            }));
        }
        if !self.allows_command_from(guild_id) {
            return Ok(refused(CommandOutcome::WrongGuild {
                reply: command_reply_wrong_guild(),
            }));
        }
        if staff != StaffCheck::Staff {
            return Ok(refused(CommandOutcome::NotStaff {
                reply: reset_reply_not_staff(),
            }));
        }
        let current = self.load_state()?;
        let mut reset_state = current.to_policy().reset(now);
        reset_state.last_message_id = reset_state.last_message_id.max(absorb);
        let cycle = current.cycle + 1;
        let next_due = now.saturating_add(self.config.interval_secs() as i64);
        let mut next =
            BumpState::from_policy(self.config.guild_id(), cycle, &reset_state, Some(next_due));
        // A reset clears the "reminded" mark of the old cycle: the new cycle owes its
        // own reminder.
        next.reminded = false;
        if self.is_shadow() {
            // Shadow changes nothing, so the reply says so.
            return Ok(refused(CommandOutcome::Done {
                reply: reset_reply_shadow(next.cycle, next_due),
            }));
        }
        self.repo.save(&next)?;
        let schedule = self.schedule_for(&next, next_due).map(|_| ());
        Ok(ResetReport {
            outcome: CommandOutcome::Done {
                reply: reset_reply_done(&next),
            },
            committed: true,
            schedule,
        })
    }

    /// The shadow-mode record for one message: what the runtime would have done.
    ///
    /// It carries counts and stable codes only. No message text, no member id.
    pub fn would_do(&mut self, facts: &MessageFacts, now: i64) -> Result<WouldDo, RuntimeError> {
        let mut record = WouldDo::default();
        if !self.is_enabled() {
            record.note("disabled");
            return Ok(record);
        }
        if !self.channel_allowed(facts) {
            record.note(IgnoreCode::WrongChannel.code());
            return Ok(record);
        }
        let current = self.load_state()?;
        let (decision, next_state) =
            policy::observe(facts, &self.config, &current.to_policy(), now);
        let Decision::Confirmed(confirmation) = decision else {
            record.note(IgnoreCode::from_policy(ignore_reason(&decision)).code());
            return Ok(record);
        };
        let cycle = current.cycle + 1;
        record.cycles = 1;
        record.jobs = 1;
        record.reminders = 1;
        record.note("confirmed");
        // The shadow record says what would happen; nothing is written or sent.
        let _ = (confirmation, next_state, cycle);
        Ok(record)
    }
}

fn stored_reminder_status(state: &BumpState, now: i64) -> ReminderStatus {
    match state.next_due_at {
        Some(due_at) if state.cycle > 0 => {
            if state.reminded {
                ReminderStatus::AlreadyReminded { due_at }
            } else if now >= due_at {
                ReminderStatus::Due { due_at }
            } else {
                ReminderStatus::NotYet { due_at }
            }
        }
        _ => ReminderStatus::NoCycle,
    }
}

/// The ignore reason of a decision that is not a confirmation.
fn ignore_reason(decision: &Decision) -> IgnoreReason {
    match decision {
        Decision::Ignored(reason) => *reason,
        Decision::Confirmed(_) => IgnoreReason::AlreadySeen,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bump::config::bump_settings;
    use crate::bump::policy::DEFAULT_INTERVAL_SECS;
    use crate::jobs::queue::{self, NewJob, RestartPolicy, ScheduleOutcome as QueueOutcome};
    use rusqlite::Connection;
    use std::sync::Mutex;

    // Clearly synthetic ids; none is a real Discord id.
    const GUILD: u64 = 1_000_001;
    const OTHER_GUILD: u64 = 1_000_002;
    const CHANNEL: u64 = 4_000_001;
    const OTHER_CHANNEL: u64 = 4_000_002;
    const ROLE: u64 = 5_000_001;
    const BOT: u64 = 2_000_001;
    const USER: u64 = 3_000_001;
    const NOW: i64 = 1_700_000_000;
    const INTERVAL: u64 = DEFAULT_INTERVAL_SECS;

    // ---- fakes -----------------------------------------------------------------------

    /// Records every reminder the runtime wanted to post.
    #[derive(Default)]
    struct FakeChannel {
        sent: Mutex<Vec<Reminder>>,
        fail: Mutex<bool>,
    }

    impl FakeChannel {
        fn sent(&self) -> Vec<Reminder> {
            self.sent.lock().unwrap().clone()
        }
        fn fail(&self) {
            *self.fail.lock().unwrap() = true;
        }
        fn work(&self) {
            *self.fail.lock().unwrap() = false;
        }
    }

    impl ReminderChannel for FakeChannel {
        fn send(&self, reminder: &Reminder) -> BoxFuture<'_, Result<(), RuntimeError>> {
            // The reminder is copied into the future so the returned box does not
            // borrow the caller's argument.
            let reminder = reminder.clone();
            Box::pin(async move {
                if *self.fail.lock().unwrap() {
                    return Err(RuntimeError::SendFailed);
                }
                self.sent.lock().unwrap().push(reminder);
                Ok(())
            })
        }
    }

    /// One job held by the faithful in-memory queue.
    #[derive(Debug, Clone)]
    struct MemJob {
        id: i64,
        dedupe_key: String,
        payload_json: String,
        due_at: i64,
        claimed: bool,
    }

    /// The state of the faithful in-memory queue.
    #[derive(Default)]
    struct FakeQueueState {
        requests: Vec<JobRequest>,
        jobs: Vec<MemJob>,
        fail: bool,
        next_id: i64,
    }

    /// A faithful in-memory job queue.
    ///
    /// It behaves like the real queue: it holds the jobs, refuses a dedupe key it
    /// already knows and hands out the jobs that are due. A reminder can only be
    /// sent from a job this queue handed out.
    #[derive(Default)]
    struct FakeQueue {
        state: Mutex<FakeQueueState>,
    }

    impl FakeQueue {
        fn requests(&self) -> Vec<JobRequest> {
            self.state.lock().unwrap().requests.clone()
        }
        fn keys(&self) -> Vec<String> {
            self.requests().into_iter().map(|r| r.dedupe_key).collect()
        }
        fn fail(&self) {
            self.state.lock().unwrap().fail = true;
        }
        fn work(&self) {
            self.state.lock().unwrap().fail = false;
        }
        /// The jobs that are still waiting to be claimed.
        fn pending_jobs(&self) -> Vec<MemJob> {
            self.state
                .lock()
                .unwrap()
                .jobs
                .iter()
                .filter(|j| !j.claimed)
                .cloned()
                .collect()
        }
    }

    impl JobQueue for FakeQueue {
        fn schedule(&self, request: &JobRequest) -> Result<ScheduleOutcome, RuntimeError> {
            let mut state = self.state.lock().unwrap();
            if state.fail {
                return Err(RuntimeError::QueueRefused);
            }
            state.requests.push(request.clone());
            if let Some(job) = state
                .jobs
                .iter()
                .find(|j| j.dedupe_key == request.dedupe_key)
            {
                return Ok(ScheduleOutcome::Duplicate {
                    state: if job.claimed {
                        JobState::Running
                    } else {
                        JobState::Pending
                    },
                });
            }
            state.next_id += 1;
            let id = state.next_id;
            state.jobs.push(MemJob {
                id,
                dedupe_key: request.dedupe_key.clone(),
                payload_json: request.payload_json.clone(),
                due_at: request.due_at,
                claimed: false,
            });
            Ok(ScheduleOutcome::Created)
        }

        fn claim_due(&self, now: i64, limit: u32) -> Result<Vec<ReminderJob>, RuntimeError> {
            let mut state = self.state.lock().unwrap();
            if state.fail {
                return Err(RuntimeError::QueueRefused);
            }
            let mut out = Vec::new();
            for job in state.jobs.iter_mut() {
                if out.len() as u32 >= limit {
                    break;
                }
                if !job.claimed && job.due_at <= now {
                    job.claimed = true;
                    out.push(ReminderJob {
                        id: job.id,
                        kind: KIND_REMINDER.to_string(),
                        payload_json: job.payload_json.clone(),
                    });
                }
            }
            Ok(out)
        }
    }

    /// The real job queue, so the "one job per cycle" claim is proved by the queue's
    /// own UNIQUE dedupe key rather than by a fake.
    ///
    /// The connection sits behind a mutex because a rusqlite connection is not
    /// `Sync`; the queue's own CAS is what serialises the real callers.
    struct RealQueue {
        conn: Mutex<Connection>,
        unavailable: std::sync::atomic::AtomicBool,
    }

    impl RealQueue {
        fn new(conn: Connection) -> Self {
            Self {
                conn: Mutex::new(conn),
                unavailable: false.into(),
            }
        }

        fn set_available(&self, available: bool) {
            self.unavailable
                .store(!available, std::sync::atomic::Ordering::Relaxed);
        }

        fn check_available(&self) -> Result<(), RuntimeError> {
            if self.unavailable.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(RuntimeError::QueueRefused);
            }
            Ok(())
        }
    }

    impl JobQueue for RealQueue {
        fn schedule(&self, request: &JobRequest) -> Result<ScheduleOutcome, RuntimeError> {
            self.check_available()?;
            let job = NewJob {
                kind: request.kind,
                dedupe_key: &request.dedupe_key,
                payload_json: &request.payload_json,
                due_at: request.due_at,
            };
            let conn = self.conn.lock().unwrap();
            match queue::schedule(&conn, &job, NOW).map_err(|_| RuntimeError::QueueRefused)? {
                QueueOutcome::Created { .. } => Ok(ScheduleOutcome::Created),
                QueueOutcome::Duplicate { state, .. } => Ok(ScheduleOutcome::Duplicate { state }),
            }
        }

        fn claim_due(&self, now: i64, limit: u32) -> Result<Vec<ReminderJob>, RuntimeError> {
            self.check_available()?;
            let conn = self.conn.lock().unwrap();
            let batch =
                queue::claim_due(&conn, now, limit).map_err(|_| RuntimeError::QueueRefused)?;
            Ok(batch
                .claimed
                .iter()
                .filter_map(ReminderJob::from_claimed)
                .collect())
        }
    }

    // ---- helpers ---------------------------------------------------------------------

    fn settings(mode: &str) -> BumpSettings {
        let pairs = [
            ("BUMP_MODE".to_string(), mode.to_string()),
            ("BUMP_CHANNEL_ID".to_string(), CHANNEL.to_string()),
            ("BUMP_ROLE_ID".to_string(), ROLE.to_string()),
            ("BUMP_BOT_ID".to_string(), BOT.to_string()),
        ];
        bump_settings(
            move |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()),
            Some(GUILD),
        )
    }

    fn repo() -> Repository {
        Repository::open(":memory:", &[]).unwrap()
    }

    fn success(message_id: u64) -> MessageFacts {
        MessageFacts {
            message_id,
            guild_id: Some(GUILD),
            channel_id: CHANNEL,
            author_id: BOT,
            author_is_bot: true,
            is_webhook: false,
            content: String::new(),
            embeds_text: "Bump done! Your server is listed.".to_string(),
            interaction_name: Some("bump".to_string()),
        }
    }

    /// The job the queue would hold for one cycle and due time.
    fn job_for(cycle: i64, due_at: i64) -> ReminderJob {
        ReminderJob {
            id: 0,
            kind: KIND_REMINDER.to_string(),
            payload_json: payload_json(GUILD, cycle, due_at),
        }
    }

    struct Harness {
        settings: BumpSettings,
        config: BumpConfig,
        repo: Repository,
        queue: FakeQueue,
        channel: FakeChannel,
    }

    impl Harness {
        fn new(mode: &str) -> Self {
            let settings = settings(mode);
            let config = settings.policy_config().unwrap();
            Harness {
                settings,
                config,
                repo: repo(),
                queue: FakeQueue::default(),
                channel: FakeChannel::default(),
            }
        }

        /// Change the reminder interval, as a restart with a new setting would.
        fn set_interval(&mut self, secs: u64) {
            let mut s = self.settings.clone();
            s.interval_secs = secs;
            self.config = BumpConfig::new(GUILD, BOT, &s.success_marker, secs).unwrap();
            self.settings = s;
        }

        fn runtime(&mut self) -> Runtime<'_> {
            Runtime {
                settings: &self.settings,
                config: self.config.clone(),
                repo: &mut self.repo,
                queue: &self.queue,
                channel: &self.channel,
            }
        }
    }

    /// A harness on the real job queue.
    struct RealHarness {
        settings: BumpSettings,
        config: BumpConfig,
        repo: Repository,
        queue: RealQueue,
        channel: FakeChannel,
    }

    impl RealHarness {
        fn new(mode: &str, interval: u64) -> Self {
            let mut settings = settings(mode);
            settings.interval_secs = interval;
            let config = settings.policy_config().unwrap();
            let mut conn = Connection::open_in_memory().unwrap();
            queue::init(&mut conn).unwrap();
            RealHarness {
                settings,
                config,
                repo: repo(),
                queue: RealQueue::new(conn),
                channel: FakeChannel::default(),
            }
        }

        fn interval(&self) -> u64 {
            self.config.interval_secs()
        }

        fn set_interval(&mut self, secs: u64) {
            let mut s = self.settings.clone();
            s.interval_secs = secs;
            self.config = BumpConfig::new(GUILD, BOT, &s.success_marker, secs).unwrap();
            self.settings = s;
        }

        fn runtime(&mut self) -> Runtime<'_> {
            Runtime {
                settings: &self.settings,
                config: self.config.clone(),
                repo: &mut self.repo,
                queue: &self.queue,
                channel: &self.channel,
            }
        }

        /// Claim every job that is due and run it through the runtime.
        async fn drive(&mut self, now: i64) {
            drive_queue(self, now).await.unwrap();
        }
    }

    // ---- detection -------------------------------------------------------------------

    #[test]
    fn a_real_bump_starts_a_cycle_and_schedules_one_job() {
        let mut h = Harness::new("live");
        let observation = {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap()
        };
        assert_eq!(
            observation,
            Observation::Confirmed {
                message_id: 100,
                next_due: NOW + INTERVAL as i64,
                cycle: 1,
            }
        );
        let requests = h.queue.requests();
        assert_eq!(requests.len(), 1, "{requests:?}");
        assert_eq!(requests[0].kind, KIND_REMINDER);
        assert_eq!(requests[0].due_at, NOW + INTERVAL as i64);
        assert_eq!(
            requests[0].payload_json,
            format!(
                "{{\"guild\":{GUILD},\"cycle\":1,\"due_at\":{}}}",
                NOW + INTERVAL as i64
            )
        );
    }

    #[test]
    fn the_stored_row_carries_the_cycle() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        let state = h.repo.load(GUILD).unwrap().unwrap();
        assert_eq!(state.cycle, 1);
        assert_eq!(state.last_bump_at, Some(NOW));
        assert_eq!(state.last_bumper, Some(100));
        assert_eq!(state.next_due_at, Some(NOW + INTERVAL as i64));
        assert!(!state.reminded);
    }

    #[test]
    fn an_identical_user_post_is_never_a_bump() {
        let mut h = Harness::new("live");
        let mut facts = success(100);
        facts.author_id = USER;
        facts.author_is_bot = false;
        let observation = {
            let mut rt = h.runtime();
            rt.observe(&facts, NOW).unwrap()
        };
        assert_eq!(observation, Observation::Ignored(IgnoreCode::NotListingBot));
        assert!(h.queue.requests().is_empty());
        assert!(h.repo.load(GUILD).unwrap().is_none());
    }

    #[test]
    fn a_webhook_post_is_never_a_bump() {
        let mut h = Harness::new("live");
        let mut facts = success(100);
        facts.is_webhook = true;
        let observation = {
            let mut rt = h.runtime();
            rt.observe(&facts, NOW).unwrap()
        };
        assert_eq!(observation, Observation::Ignored(IgnoreCode::Webhook));
        assert!(h.queue.requests().is_empty());
        assert!(h.repo.load(GUILD).unwrap().is_none());
    }

    #[test]
    fn the_cooldown_error_reply_does_not_reset_the_timer() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        let before = h.repo.load(GUILD).unwrap().unwrap();
        let mut facts = success(200);
        facts.embeds_text = "Please wait another 1 hour and 59 minutes".to_string();
        let observation = {
            let mut rt = h.runtime();
            rt.observe(&facts, NOW + 3_000).unwrap()
        };
        assert_eq!(
            observation,
            Observation::Ignored(IgnoreCode::NoSuccessMarker)
        );
        let after = h.repo.load(GUILD).unwrap().unwrap();
        assert_eq!(after, before, "the cooldown reply changed the state");
    }

    #[test]
    fn the_same_message_id_twice_starts_one_cycle() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        let observation = {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW + 5).unwrap()
        };
        assert_eq!(observation, Observation::Ignored(IgnoreCode::AlreadySeen));
        assert_eq!(h.repo.load(GUILD).unwrap().unwrap().cycle, 1);
        // The redelivery re-runs the schedule, which is idempotent: the queue still
        // holds exactly one job for the cycle.
        assert_eq!(h.queue.requests().len(), 2, "the schedule was not re-run");
        assert_eq!(
            h.queue.pending_jobs().len(),
            1,
            "the re-run created a second job for the cycle"
        );
        assert_eq!(h.queue.keys()[0], h.queue.keys()[1]);
    }

    #[test]
    fn a_second_bump_starts_a_second_cycle_with_its_own_job() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        let observation = {
            let mut rt = h.runtime();
            rt.observe(&success(200), NOW + INTERVAL as i64 + 10)
                .unwrap()
        };
        assert_eq!(
            observation,
            Observation::Confirmed {
                message_id: 200,
                next_due: NOW + INTERVAL as i64 + 10 + INTERVAL as i64,
                cycle: 2,
            }
        );
        assert_eq!(h.queue.keys().len(), 2);
        assert_ne!(h.queue.keys()[0], h.queue.keys()[1]);
    }

    #[test]
    fn a_message_from_another_guild_is_ignored() {
        let mut h = Harness::new("live");
        let mut facts = success(100);
        facts.guild_id = Some(OTHER_GUILD);
        let observation = {
            let mut rt = h.runtime();
            rt.observe(&facts, NOW).unwrap()
        };
        assert_eq!(observation, Observation::Ignored(IgnoreCode::WrongGuild));
        assert!(h.queue.requests().is_empty());
        assert!(h.repo.load(GUILD).unwrap().is_none());
    }

    // ---- rule 1: the channel restriction -----------------------------------------------

    #[test]
    fn a_message_from_another_channel_is_ignored() {
        let mut h = Harness::new("live");
        let mut facts = success(100);
        facts.channel_id = OTHER_CHANNEL;
        let observation = {
            let mut rt = h.runtime();
            rt.observe(&facts, NOW).unwrap()
        };
        assert_eq!(observation, Observation::Ignored(IgnoreCode::WrongChannel));
        assert!(
            h.queue.requests().is_empty(),
            "a foreign channel armed a job"
        );
        assert!(
            h.repo.load(GUILD).unwrap().is_none(),
            "a foreign channel wrote a row"
        );
    }

    #[test]
    fn a_message_from_another_channel_does_not_open_a_cycle() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        let mut facts = success(200);
        facts.channel_id = OTHER_CHANNEL;
        let observation = {
            let mut rt = h.runtime();
            rt.observe(&facts, NOW + 10).unwrap()
        };
        assert_eq!(observation, Observation::Ignored(IgnoreCode::WrongChannel));
        assert_eq!(h.repo.load(GUILD).unwrap().unwrap().cycle, 1);
    }

    #[test]
    fn the_shadow_record_names_the_wrong_channel() {
        let mut h = Harness::new("shadow");
        let mut facts = success(100);
        facts.channel_id = OTHER_CHANNEL;
        let record = {
            let mut rt = h.runtime();
            rt.would_do(&facts, NOW).unwrap()
        };
        assert_eq!(record.cycles, 0);
        assert_eq!(record.reminders, 0);
        assert_eq!(record.jobs, 0);
        assert_eq!(record.codes, vec!["wrong_channel"]);
    }

    #[test]
    fn the_channel_restriction_fails_closed_without_a_configured_channel() {
        let mut settings = settings("live");
        settings.channel_id = None;
        let config = BumpConfig::new(GUILD, BOT, &settings.success_marker, INTERVAL).unwrap();
        let mut repo = repo();
        let queue = FakeQueue::default();
        let channel = FakeChannel::default();
        let mut rt = Runtime {
            settings: &settings,
            config,
            repo: &mut repo,
            queue: &queue,
            channel: &channel,
        };
        let observation = rt.observe(&success(100), NOW).unwrap();
        assert_eq!(observation, Observation::Ignored(IgnoreCode::WrongChannel));
        assert!(queue.requests().is_empty());
    }

    // ---- the reminder is sent exactly once per cycle ----------------------------------

    #[tokio::test]
    async fn a_restart_before_the_reminder_is_due_still_produces_one_reminder() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        let due = NOW + INTERVAL as i64;
        // Restart: rearm the cycle from the stored row.
        {
            let mut rt = h.runtime();
            assert_ne!(
                rt.rearm(NOW + 10).unwrap(),
                RearmOutcome::NothingToDo,
                "the re-arm did nothing at all"
            );
        }
        // The observe and the re-arm all ask for the same cycle and due time: the
        // queue refuses every duplicate, so one job exists for the cycle.
        assert_eq!(
            h.queue.requests().len(),
            2,
            "not every schedule was recorded"
        );
        assert_eq!(
            h.queue.keys()[0],
            h.queue.keys()[1],
            "a schedule used another key"
        );
        // One reminder, at the due time.
        {
            let mut rt = h.runtime();
            assert!(rt.run_reminder(due, &job_for(1, due)).await.unwrap());
        }
        assert_eq!(h.channel.sent().len(), 1);
        // A second run at the same time sends nothing.
        {
            let mut rt = h.runtime();
            assert!(!rt.run_reminder(due, &job_for(1, due)).await.unwrap());
        }
        assert_eq!(h.channel.sent().len(), 1);
    }

    #[tokio::test]
    async fn a_restart_after_the_reminder_was_sent_produces_no_duplicate() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        let due = NOW + INTERVAL as i64;
        {
            let mut rt = h.runtime();
            assert!(rt.run_reminder(due, &job_for(1, due)).await.unwrap());
        }
        assert_eq!(h.channel.sent().len(), 1);
        // Restart after the send: rearm does nothing, the reminder is not repeated.
        {
            let mut rt = h.runtime();
            assert_eq!(rt.rearm(due + 100).unwrap(), RearmOutcome::NothingToDo);
        }
        {
            let mut rt = h.runtime();
            assert!(!rt.run_reminder(due + 100, &job_for(1, due)).await.unwrap());
        }
        assert_eq!(h.channel.sent().len(), 1, "a duplicate reminder was sent");
    }

    #[tokio::test]
    async fn the_reminder_is_not_sent_before_it_is_due() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        {
            let mut rt = h.runtime();
            assert_eq!(
                rt.run_reminder(
                    NOW + INTERVAL as i64 - 1,
                    &job_for(1, NOW + INTERVAL as i64)
                )
                .await,
                Err(RuntimeError::NotYetDue { retry_in: 1 })
            );
        }
        assert!(h.channel.sent().is_empty());
    }

    #[tokio::test]
    async fn not_yet_due_computes_delay_and_code() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        let due = NOW + INTERVAL as i64;
        let err = h
            .runtime()
            .run_reminder(due - 42, &job_for(1, due))
            .await
            .unwrap_err();
        assert_eq!(err, RuntimeError::NotYetDue { retry_in: 42 });
        assert_eq!(err.code(), "not_yet_due");
    }

    #[tokio::test]
    async fn mismatched_or_marked_not_yet_returns_ok_false() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        let due = NOW + INTERVAL as i64;
        assert!(!h
            .runtime()
            .run_reminder(due - 10, &job_for(2, due))
            .await
            .unwrap());
        assert!(!h
            .runtime()
            .run_reminder(due - 10, &job_for(1, due + 1))
            .await
            .unwrap());
        assert!(h.repo.mark_reminded(GUILD, 1, due).unwrap());
        assert!(!h
            .runtime()
            .run_reminder(due - 10, &job_for(1, due))
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn malformed_payload_is_corrupt_state_not_stale() {
        let mut h = Harness::new("live");
        let bad_job = ReminderJob {
            id: 1,
            kind: KIND_REMINDER.into(),
            payload_json: "not-json".into(),
        };
        assert_eq!(
            h.runtime().run_reminder(NOW, &bad_job).await,
            Err(RuntimeError::CorruptState)
        );
    }

    #[tokio::test]
    async fn a_failed_send_leaves_the_cycle_marked_so_no_duplicate_follows() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        h.channel.fail();
        let due = NOW + INTERVAL as i64;
        let result = {
            let mut rt = h.runtime();
            rt.run_reminder(due, &job_for(1, due)).await
        };
        assert_eq!(result, Err(RuntimeError::SendFailed));
        // The cycle is marked before the post, so a retry does not post again.
        assert!(h.repo.load(GUILD).unwrap().unwrap().reminded);
        h.channel.fail(); // still failing
        {
            let mut rt = h.runtime();
            assert!(!rt.run_reminder(due + 1, &job_for(1, due)).await.unwrap());
        }
        assert!(h.channel.sent().is_empty());
    }

    // ---- rule 2: the stale job must not consume the reminder ---------------------------

    #[tokio::test]
    async fn a_stale_job_does_not_consume_the_reminder() {
        let mut h = Harness::new("live");
        // The bump is confirmed with a long interval, so the job carries a late
        // due time.
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        // A restart with a shorter interval moves the cycle's due time.
        h.set_interval(7_200);
        {
            let mut rt = h.runtime();
            let _ = rt.rearm(NOW + 10);
        }
        // The old job fires late. It carries a due time that is no longer the
        // cycle's due time, so it is stale and does nothing at all.
        let stale_due = NOW + 9_000;
        {
            let mut rt = h.runtime();
            assert!(
                !rt.run_reminder(stale_due, &job_for(1, stale_due))
                    .await
                    .unwrap(),
                "a stale job consumed the reminder"
            );
        }
        assert!(h.channel.sent().is_empty(), "a stale job posted a reminder");
        assert!(
            !h.repo.load(GUILD).unwrap().unwrap().reminded,
            "a stale job marked the cycle"
        );
    }

    #[tokio::test]
    async fn raising_the_interval_at_a_restart_still_produces_exactly_one_reminder() {
        let mut h = RealHarness::new("live", 7_200);
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        // A restart with a longer interval moves the cycle's due time.
        h.set_interval(9_000);
        {
            let mut rt = h.runtime();
            assert_eq!(
                rt.rearm(NOW + 10).unwrap(),
                RearmOutcome::Scheduled,
                "the re-arm scheduled no job of its own"
            );
        }
        // Drive the real queue to NOW + 9060.
        for t in [NOW + 7_200, NOW + 9_000, NOW + 9_060] {
            h.drive(t).await;
        }
        assert_eq!(
            h.channel.sent().len(),
            1,
            "the reminder was lost or sent twice"
        );
    }

    #[tokio::test]
    async fn lowering_the_interval_at_a_restart_still_produces_exactly_one_reminder() {
        let mut h = RealHarness::new("live", 9_000);
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        // A restart with a shorter interval moves the cycle's due time.
        h.set_interval(7_200);
        {
            let mut rt = h.runtime();
            assert_eq!(rt.rearm(NOW + 10).unwrap(), RearmOutcome::Scheduled);
        }
        // Drive the real queue past both due times.
        for t in [NOW + 7_200, NOW + 9_000, NOW + 9_060] {
            h.drive(t).await;
        }
        assert_eq!(
            h.channel.sent().len(),
            1,
            "the reminder was lost or sent twice"
        );
    }

    #[tokio::test]
    async fn an_unchanged_interval_at_a_restart_produces_no_duplicate() {
        let mut h = RealHarness::new("live", 7_200);
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        {
            let mut rt = h.runtime();
            assert_eq!(
                rt.rearm(NOW + 10).unwrap(),
                RearmOutcome::AlreadyScheduled,
                "the re-arm scheduled a second job for the same cycle and due time"
            );
        }
        for t in [NOW + 7_200, NOW + 9_000, NOW + 9_060] {
            h.drive(t).await;
        }
        assert_eq!(
            h.channel.sent().len(),
            1,
            "the reminder was lost or sent twice"
        );
    }

    #[test]
    fn the_rearm_reports_the_truth() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        // Nothing to do: there is no cycle yet in a fresh guild.
        {
            let mut h2 = Harness::new("live");
            let mut rt = h2.runtime();
            assert_eq!(rt.rearm(NOW).unwrap(), RearmOutcome::NothingToDo);
        }
        // A first re-arm creates the job.
        {
            let mut rt = h.runtime();
            let outcome = rt.rearm(NOW + 10).unwrap();
            assert_ne!(outcome, RearmOutcome::NothingToDo);
        }
        // A second re-arm finds the same job.
        {
            let mut rt = h.runtime();
            assert_ne!(rt.rearm(NOW + 20).unwrap(), RearmOutcome::NothingToDo);
        }
    }

    // ---- rule 3: a refused schedule must be repairable ----------------------------------

    #[test]
    fn a_redelivered_confirmation_repairs_a_refused_schedule() {
        let mut h = Harness::new("live");
        h.queue.fail();
        let result = {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW)
        };
        assert_eq!(result, Err(RuntimeError::QueueRefused));
        // The row is there, but no job is.
        assert_eq!(h.repo.load(GUILD).unwrap().unwrap().cycle, 1);
        assert!(
            h.queue.pending_jobs().is_empty(),
            "the refused schedule left a job behind"
        );
        // The queue works again and the same message is delivered again.
        h.queue.work();
        let observation = {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW + 5)
        };
        assert!(
            matches!(observation, Ok(Observation::Repaired { cycle: 1 })),
            "{observation:?}"
        );
        assert!(
            !h.queue.pending_jobs().is_empty(),
            "the redelivery did not repair the schedule"
        );
    }

    #[test]
    fn the_rearm_repairs_a_refused_schedule() {
        let mut h = Harness::new("live");
        h.queue.fail();
        {
            let mut rt = h.runtime();
            assert_eq!(
                rt.observe(&success(100), NOW),
                Err(RuntimeError::QueueRefused)
            );
        }
        h.queue.work();
        {
            let mut rt = h.runtime();
            let outcome = rt.rearm(NOW + 10).unwrap();
            assert_eq!(outcome, RearmOutcome::Scheduled, "{outcome:?}");
        }
        assert!(
            !h.queue.pending_jobs().is_empty(),
            "the re-arm did not repair the schedule"
        );
    }

    #[tokio::test]
    async fn a_repaired_schedule_still_produces_one_reminder() {
        let mut h = Harness::new("live");
        h.queue.fail();
        {
            let mut rt = h.runtime();
            assert_eq!(
                rt.observe(&success(100), NOW),
                Err(RuntimeError::QueueRefused)
            );
        }
        h.queue.work();
        {
            let mut rt = h.runtime();
            let _ = rt.observe(&success(100), NOW + 5);
        }
        let due = NOW + INTERVAL as i64;
        {
            let mut rt = h.runtime();
            assert!(rt.run_reminder(due, &job_for(1, due)).await.unwrap());
        }
        assert_eq!(h.channel.sent().len(), 1);
    }

    // ---- the stale mark must not touch a newer cycle ------------------------------------

    #[tokio::test]
    async fn a_job_of_an_older_cycle_is_stale_even_with_the_same_due_time() {
        // A reset at the same moment as the confirmation opens the next cycle
        // with the SAME due time, so only the cycle number tells the two jobs
        // apart. The job of the older cycle must not act.
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        {
            let mut rt = h.runtime();
            rt.reset(StaffCheck::Staff, Some(GUILD), NOW).unwrap();
        }
        let state = h.repo.load(GUILD).unwrap().unwrap();
        assert_eq!(state.cycle, 2);
        assert_eq!(state.next_due_at, Some(NOW + INTERVAL as i64));
        // The job of cycle 1 carries the same due time as the stored row.
        let old = job_for(1, NOW + INTERVAL as i64);
        assert_eq!(
            parse_reminder_payload(&old.payload_json).unwrap().due_at,
            state.next_due_at.unwrap(),
            "the old job must carry the same due time for this test to bite"
        );
        {
            let mut rt = h.runtime();
            assert!(
                !rt.run_reminder(NOW + INTERVAL as i64, &old).await.unwrap(),
                "a job of an older cycle acted"
            );
        }
        assert!(
            h.channel.sent().is_empty(),
            "an old cycle posted a reminder"
        );
        let state = h.repo.load(GUILD).unwrap().unwrap();
        assert_eq!(state.cycle, 2);
        assert!(
            !state.reminded,
            "an old cycle marked the newer cycle as reminded"
        );
    }

    #[tokio::test]
    async fn a_stale_reminder_cannot_mark_a_newer_cycle() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        // A staff reset opens a new cycle while the old job is still in the queue.
        {
            let mut rt = h.runtime();
            rt.reset(StaffCheck::Staff, Some(GUILD), NOW + 10).unwrap();
        }
        assert_eq!(h.repo.load(GUILD).unwrap().unwrap().cycle, 2);
        // The old job fires for the old cycle.
        {
            let mut rt = h.runtime();
            assert!(!rt
                .run_reminder(NOW + INTERVAL as i64, &job_for(1, NOW + INTERVAL as i64))
                .await
                .unwrap());
        }
        assert!(h.channel.sent().is_empty(), "a stale job posted a reminder");
        let state = h.repo.load(GUILD).unwrap().unwrap();
        assert_eq!(state.cycle, 2);
        assert!(
            !state.reminded,
            "a stale job marked the newer cycle as reminded"
        );
    }

    // ---- mentions ----------------------------------------------------------------------

    #[tokio::test]
    async fn the_reminder_mentions_only_the_bump_role() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        let due = NOW + INTERVAL as i64;
        {
            let mut rt = h.runtime();
            rt.run_reminder(due, &job_for(1, due)).await.unwrap();
        }
        let sent = h.channel.sent();
        assert_eq!(sent.len(), 1);
        let reminder = &sent[0];
        assert_eq!(reminder.channel_id, CHANNEL);
        assert_eq!(reminder.role_id, Some(ROLE));
        assert_eq!(reminder.allowed_mention(), format!("<@&{ROLE}>"));
        // No other id appears anywhere in the message.
        assert!(!reminder.content.contains(&OTHER_GUILD.to_string()));
        assert!(!reminder.content.contains(&BOT.to_string()));
        assert!(!reminder.content.contains(&USER.to_string()));
    }

    #[test]
    fn a_reminder_without_a_role_mentions_nobody() {
        let reminder = Reminder {
            channel_id: CHANNEL,
            role_id: None,
            content: "text".to_string(),
        };
        assert_eq!(reminder.allowed_mention(), "");
    }

    // ---- commands ----------------------------------------------------------------------

    #[test]
    fn status_reports_the_stored_cycle() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        let outcome = {
            let mut rt = h.runtime();
            rt.status(Some(GUILD), NOW + 5).unwrap()
        };
        let CommandOutcome::Done { reply } = outcome else {
            panic!("expected Done, got {outcome:?}");
        };
        assert!(reply.contains("cycle 1"), "{reply}");
        assert!(reply.contains(&NOW.to_string()), "{reply}");
        assert!(
            reply.contains(&(NOW + INTERVAL as i64).to_string()),
            "{reply}"
        );
        assert!(reply.contains("message 100"), "{reply}");
        assert!(!reply.contains(&USER.to_string()), "{reply}");
    }

    #[test]
    fn status_without_a_cycle_says_so() {
        let mut h = Harness::new("live");
        let outcome = {
            let mut rt = h.runtime();
            rt.status(Some(GUILD), NOW).unwrap()
        };
        let CommandOutcome::Done { reply } = outcome else {
            panic!("expected Done, got {outcome:?}");
        };
        assert!(reply.contains("no cycle"), "{reply}");
    }

    #[test]
    fn reset_is_staff_only_and_changes_nothing_for_others() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        let before = h.repo.load(GUILD).unwrap().unwrap();
        let outcome = {
            let mut rt = h.runtime();
            rt.reset(StaffCheck::NotStaff, Some(GUILD), NOW + 10)
                .unwrap()
        };
        assert!(matches!(outcome, CommandOutcome::NotStaff { .. }));
        assert_eq!(h.repo.load(GUILD).unwrap().unwrap(), before);
        assert_eq!(
            h.queue.requests().len(),
            1,
            "a non-staff reset scheduled a job"
        );
    }

    #[test]
    fn a_staff_reset_starts_a_new_cycle_with_its_own_job() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        let outcome = {
            let mut rt = h.runtime();
            rt.reset(StaffCheck::Staff, Some(GUILD), NOW + 10).unwrap()
        };
        let CommandOutcome::Done { reply } = outcome else {
            panic!("expected Done, got {outcome:?}");
        };
        assert!(reply.contains("cycle 2"), "{reply}");
        let state = h.repo.load(GUILD).unwrap().unwrap();
        assert_eq!(state.cycle, 2);
        assert_eq!(state.last_bump_at, Some(NOW + 10));
        assert_eq!(state.last_bumper, Some(100), "the dedupe id was lost");
        assert!(!state.reminded);
        assert_eq!(h.queue.keys().len(), 2);
        assert_ne!(h.queue.keys()[0], h.queue.keys()[1]);
    }

    #[test]
    fn a_reset_before_any_bump_starts_the_first_cycle() {
        let mut h = Harness::new("live");
        let outcome = {
            let mut rt = h.runtime();
            rt.reset(StaffCheck::Staff, Some(GUILD), NOW).unwrap()
        };
        assert!(matches!(outcome, CommandOutcome::Done { .. }));
        let state = h.repo.load(GUILD).unwrap().unwrap();
        assert_eq!(state.cycle, 1);
        assert_eq!(state.next_due_at, Some(NOW + INTERVAL as i64));
    }

    #[tokio::test]
    async fn a_reset_opens_the_reminder_again() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        let due = NOW + INTERVAL as i64;
        {
            let mut rt = h.runtime();
            rt.run_reminder(due, &job_for(1, due)).await.unwrap();
        }
        assert_eq!(h.channel.sent().len(), 1);
        {
            let mut rt = h.runtime();
            rt.reset(StaffCheck::Staff, Some(GUILD), due + 1).unwrap();
        }
        let reset_at = due + 1;
        {
            let mut rt = h.runtime();
            assert!(rt
                .run_reminder(
                    reset_at + INTERVAL as i64,
                    &job_for(2, reset_at + INTERVAL as i64)
                )
                .await
                .unwrap());
        }
        assert_eq!(
            h.channel.sent().len(),
            2,
            "the reset did not reopen the reminder"
        );
    }

    #[test]
    fn a_replayed_message_cannot_undo_a_reset() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        {
            let mut rt = h.runtime();
            rt.reset(StaffCheck::Staff, Some(GUILD), NOW + 10).unwrap();
        }
        let observation = {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW + 20).unwrap()
        };
        assert_eq!(observation, Observation::Ignored(IgnoreCode::AlreadySeen));
        assert_eq!(h.repo.load(GUILD).unwrap().unwrap().cycle, 2);
    }

    // ---- BUMP-C: commit, absorption and ordering inputs ---------------------------------

    #[test]
    fn confirm_reports_the_commit_apart_from_a_refused_schedule() {
        let mut h = Harness::new("live");
        h.queue.fail();
        let outcome = h.runtime().confirm(&success(100), NOW).unwrap();
        assert_eq!(
            outcome,
            ConfirmOutcome::Written {
                observation: Observation::Confirmed {
                    message_id: 100,
                    next_due: NOW + INTERVAL as i64,
                    cycle: 1,
                },
                schedule: Err(RuntimeError::QueueRefused),
            }
        );
        let row = h.repo.load(GUILD).unwrap().unwrap();
        assert_eq!((row.cycle, row.last_bumper), (1, Some(100)));
        assert_eq!(row.last_bump_at, Some(NOW));
        // The compatibility entry still reports the schedule failure as an error.
        let mut again = Harness::new("live");
        again.queue.fail();
        assert_eq!(
            again.runtime().observe(&success(100), NOW),
            Err(RuntimeError::QueueRefused)
        );
        // A redelivery after recovery repairs the schedule and writes nothing.
        h.queue.work();
        let outcome = h.runtime().confirm(&success(100), NOW + 50).unwrap();
        assert_eq!(
            outcome,
            ConfirmOutcome::NotWritten {
                observation: Observation::Repaired { cycle: 1 },
                schedule: Ok(()),
            }
        );
        assert_eq!(h.repo.load(GUILD).unwrap().unwrap(), row);
    }

    #[test]
    fn confirm_uses_the_supplied_time_even_when_it_is_older_than_the_stored_cycle() {
        let mut h = Harness::new("live");
        h.runtime().confirm(&success(100), NOW).unwrap();
        let outcome = h.runtime().confirm(&success(101), NOW - 5).unwrap();
        assert!(matches!(outcome, ConfirmOutcome::Written { .. }));
        let row = h.repo.load(GUILD).unwrap().unwrap();
        assert_eq!(row.cycle, 2, "a clock that stepped back drops nothing");
        assert_eq!(row.last_bump_at, Some(NOW - 5));
        assert_eq!(row.next_due_at, Some(NOW - 5 + INTERVAL as i64));
        assert_eq!(row.last_bumper, Some(101));
    }

    #[test]
    fn confirm_in_shadow_or_off_writes_and_schedules_nothing() {
        for mode in ["shadow", "off"] {
            let mut h = Harness::new(mode);
            let outcome = h.runtime().confirm(&success(100), NOW).unwrap();
            assert!(
                matches!(outcome, ConfirmOutcome::NotWritten { .. }),
                "{mode}"
            );
            assert_eq!(h.repo.load(GUILD).unwrap(), None, "{mode}");
            assert!(h.queue.requests().is_empty(), "{mode}");
        }
    }

    #[test]
    fn screen_passes_only_a_genuine_confirmation_and_never_reads_the_row() {
        let mut h = Harness::new("live");
        let rt = h.runtime();
        assert_eq!(rt.screen(&success(100)), None);
        let mut webhook = success(100);
        webhook.is_webhook = true;
        let mut not_bot = success(100);
        not_bot.author_is_bot = false;
        let mut wrong_author = success(100);
        wrong_author.author_id = USER;
        let mut zero = success(100);
        zero.message_id = 0;
        let mut no_marker = success(100);
        no_marker.embeds_text = "Please wait before bumping again".to_string();
        let mut wrong_guild = success(100);
        wrong_guild.guild_id = Some(OTHER_GUILD);
        let mut wrong_channel = success(100);
        wrong_channel.channel_id = OTHER_CHANNEL;
        for (facts, code) in [
            (webhook, IgnoreCode::Webhook),
            (not_bot, IgnoreCode::NotBotAccount),
            (wrong_author, IgnoreCode::NotListingBot),
            (zero, IgnoreCode::InvalidMessageId),
            (no_marker, IgnoreCode::NoSuccessMarker),
            (wrong_guild, IgnoreCode::WrongGuild),
            (wrong_channel, IgnoreCode::WrongChannel),
        ] {
            assert_eq!(rt.screen(&facts), Some(Observation::Ignored(code)));
        }
        // An id the stored watermark already covers is still a candidate for the screen:
        // that is the one predicate that needs the row.
        drop(rt);
        h.runtime().observe(&success(100), NOW).unwrap();
        assert_eq!(h.runtime().screen(&success(50)), None);
        let off = Harness::new("off").runtime().screen(&success(100));
        assert_eq!(off, Some(Observation::Disabled));
    }

    #[test]
    fn minimal_facts_keep_the_identity_and_the_marker_but_no_message_text() {
        let mut h = Harness::new("live");
        let mut facts = success(100);
        facts.content = "chatter that is not retained".to_string();
        facts.embeds_text = "Bump done! The embed text is not retained either".to_string();
        let rt = h.runtime();
        let minimal = rt.minimal_facts(&facts);
        assert_eq!(minimal.message_id, 100);
        assert_eq!(minimal.guild_id, Some(GUILD));
        assert_eq!(minimal.channel_id, CHANNEL);
        assert_eq!(minimal.author_id, BOT);
        assert!(minimal.author_is_bot && !minimal.is_webhook);
        assert_eq!(minimal.content, rt.config.success_marker());
        assert!(minimal.embeds_text.is_empty());
        assert_eq!(minimal.interaction_name, None);
        assert_eq!(rt.screen(&minimal), None, "still a genuine confirmation");
    }

    #[test]
    fn reset_absorbs_the_larger_of_the_stored_watermark_and_the_pending_id() {
        for (stored, absorb, expected) in [
            (Some(100), Some(105), Some(105)),
            (Some(100), Some(50), Some(100)),
            (Some(100), None, Some(100)),
            (None, Some(7), Some(7)),
            (None, None, None),
        ] {
            let mut h = Harness::new("live");
            if let Some(id) = stored {
                h.runtime().observe(&success(id), NOW).unwrap();
            }
            let report = h
                .runtime()
                .reset_absorbing(StaffCheck::Staff, Some(GUILD), NOW + 10, absorb)
                .unwrap();
            assert!(report.committed);
            assert_eq!(report.schedule, Ok(()));
            let row = h.repo.load(GUILD).unwrap().unwrap();
            assert_eq!(
                row.last_bumper, expected,
                "stored {stored:?}, absorb {absorb:?}"
            );
            assert_eq!(row.last_bump_at, Some(NOW + 10));
            assert_eq!(row.next_due_at, Some(NOW + 10 + INTERVAL as i64));
            assert!(!row.reminded);
            if let (Some(pending), true) = (absorb, expected == absorb) {
                // The absorbed message can never confirm afterwards.
                let seen = h.runtime().observe(&success(pending), NOW + 20).unwrap();
                assert_eq!(seen, Observation::Ignored(IgnoreCode::AlreadySeen));
            }
        }
    }

    #[test]
    fn a_reset_that_wrote_nothing_absorbs_nothing() {
        let mut h = Harness::new("live");
        h.runtime().observe(&success(100), NOW).unwrap();
        let before = h.repo.load(GUILD).unwrap().unwrap();
        let denied = h
            .runtime()
            .reset_absorbing(StaffCheck::NotStaff, Some(GUILD), NOW + 10, Some(999))
            .unwrap();
        let wrong = h
            .runtime()
            .reset_absorbing(StaffCheck::Staff, Some(OTHER_GUILD), NOW + 10, Some(999))
            .unwrap();
        assert!(!denied.committed && !wrong.committed);
        assert!(matches!(denied.outcome, CommandOutcome::NotStaff { .. }));
        assert!(matches!(wrong.outcome, CommandOutcome::WrongGuild { .. }));
        assert_eq!(h.repo.load(GUILD).unwrap().unwrap(), before);
        for mode in ["shadow", "off"] {
            let mut h = Harness::new(mode);
            let report = h
                .runtime()
                .reset_absorbing(StaffCheck::Staff, Some(GUILD), NOW, Some(999))
                .unwrap();
            assert!(!report.committed, "{mode}");
            assert_eq!(h.repo.load(GUILD).unwrap(), None, "{mode}");
        }
    }

    #[test]
    fn a_committed_reset_reports_a_refused_schedule_apart_from_its_commit() {
        let mut h = Harness::new("live");
        h.queue.fail();
        let report = h
            .runtime()
            .reset_absorbing(StaffCheck::Staff, Some(GUILD), NOW, Some(42))
            .unwrap();
        assert!(report.committed, "the row was written");
        assert_eq!(report.schedule, Err(RuntimeError::QueueRefused));
        assert!(matches!(report.outcome, CommandOutcome::Done { .. }));
        assert_eq!(h.repo.load(GUILD).unwrap().unwrap().last_bumper, Some(42));
        // The original entry point keeps its contract: the failure is the result.
        assert_eq!(
            h.runtime().reset(StaffCheck::Staff, Some(GUILD), NOW + 1),
            Err(RuntimeError::QueueRefused)
        );
        assert_eq!(h.repo.load(GUILD).unwrap().unwrap().cycle, 2);
    }

    #[test]
    fn a_wake_owes_a_send_only_when_it_matches_an_unmarked_due_cycle() {
        let mut h = Harness::new("live");
        h.runtime().observe(&success(100), NOW).unwrap();
        let due = NOW + INTERVAL as i64;
        let rt = h.runtime();
        assert_eq!(rt.wake_owes_send(due, &job_for(1, due)), Ok(true));
        assert_eq!(
            rt.wake_owes_send(due - 1, &job_for(1, due)),
            Ok(false),
            "early"
        );
        assert_eq!(
            rt.wake_owes_send(due, &job_for(2, due)),
            Ok(false),
            "other cycle"
        );
        assert_eq!(
            rt.wake_owes_send(due, &job_for(1, due + 1)),
            Ok(false),
            "other due"
        );
        let mut other_guild = job_for(1, due);
        other_guild.payload_json = payload_json(OTHER_GUILD, 1, due);
        assert_eq!(rt.wake_owes_send(due, &other_guild), Ok(false));
        let mut malformed = job_for(1, due);
        malformed.payload_json = "not json".to_string();
        assert_eq!(
            rt.wake_owes_send(due, &malformed),
            Err(RuntimeError::CorruptState)
        );
        drop(rt);
        h.repo.mark_reminded(GUILD, 1, due).unwrap();
        assert_eq!(
            h.runtime().wake_owes_send(due, &job_for(1, due)),
            Ok(false),
            "a marked cycle owes nothing"
        );
        let shadow = Harness::new("shadow")
            .runtime()
            .wake_owes_send(due, &job_for(1, due));
        assert_eq!(shadow, Ok(false));
    }

    // ---- modes -----------------------------------------------------------------------

    #[tokio::test]
    async fn shadow_mode_sends_nothing() {
        let mut h = Harness::new("shadow");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        assert!(h.channel.sent().is_empty(), "shadow posted a reminder");
        // Shadow does not schedule a job either: nothing is queued to be sent later.
        assert!(h.queue.requests().is_empty(), "shadow scheduled a job");
        {
            let mut rt = h.runtime();
            rt.run_reminder(NOW + INTERVAL as i64, &job_for(1, NOW + INTERVAL as i64))
                .await
                .unwrap();
        }
        assert!(h.channel.sent().is_empty(), "shadow posted a reminder");
    }

    #[tokio::test]
    async fn shadow_mode_sends_nothing_even_when_a_cycle_is_due() {
        // A cycle that is due and waiting: the shadow guard alone must stop the post.
        // (Without it the cycle check would hide the bug, because shadow never
        // writes a cycle of its own.)
        let mut h = Harness::new("shadow");
        let state = BumpState {
            guild: GUILD,
            last_bump_at: Some(NOW),
            last_bumper: Some(100),
            next_due_at: Some(NOW + INTERVAL as i64),
            cycle: 1,
            reminded: false,
            wake_gen: 0,
        };
        // The stored row is written directly, so the cycle really is due.
        h.repo.save(&state).unwrap();
        let due = NOW + INTERVAL as i64;
        {
            let mut rt = h.runtime();
            assert!(
                !rt.run_reminder(due, &job_for(1, due)).await.unwrap(),
                "shadow reported a sent reminder"
            );
        }
        assert!(h.channel.sent().is_empty(), "shadow posted a reminder");
        assert!(
            !h.repo.load(GUILD).unwrap().unwrap().reminded,
            "shadow marked the cycle as reminded"
        );
    }

    #[test]
    fn shadow_mode_produces_a_structured_would_do_record() {
        let mut h = Harness::new("shadow");
        let record = {
            let mut rt = h.runtime();
            rt.would_do(&success(100), NOW).unwrap()
        };
        assert_eq!(record.cycles, 1);
        assert_eq!(record.reminders, 1);
        assert_eq!(record.jobs, 1);
        assert_eq!(record.codes, vec!["confirmed"]);
        // The record holds counts and codes, never message text.
        let shown = format!("{record:?}");
        assert!(!shown.contains("Bump done"), "{shown}");
        assert!(!shown.contains(&USER.to_string()), "{shown}");
    }

    #[test]
    fn the_would_do_record_of_an_ignored_message_names_the_reason() {
        let mut h = Harness::new("shadow");
        let mut facts = success(100);
        facts.is_webhook = true;
        let record = {
            let mut rt = h.runtime();
            rt.would_do(&facts, NOW).unwrap()
        };
        assert_eq!(record.cycles, 0);
        assert_eq!(record.reminders, 0);
        assert_eq!(record.jobs, 0);
        assert_eq!(record.codes, vec!["webhook"]);
    }

    #[test]
    fn shadow_mode_writes_no_state() {
        let mut h = Harness::new("shadow");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        assert!(h.repo.load(GUILD).unwrap().is_none(), "shadow wrote a row");
    }

    #[test]
    fn the_shadow_reset_reply_says_nothing_was_changed() {
        let mut h = Harness::new("shadow");
        let outcome = {
            let mut rt = h.runtime();
            rt.reset(StaffCheck::Staff, Some(GUILD), NOW).unwrap()
        };
        let CommandOutcome::Done { reply } = outcome else {
            panic!("expected Done, got {outcome:?}");
        };
        assert!(
            reply.contains("nothing was changed"),
            "the shadow reply claims a reset that did not happen: {reply}"
        );
        // Nothing was written and nothing was scheduled.
        assert!(h.repo.load(GUILD).unwrap().is_none(), "shadow wrote a row");
        assert!(h.queue.requests().is_empty(), "shadow scheduled a job");
    }

    #[test]
    fn an_off_feature_does_nothing() {
        let mut h = Harness::new("off");
        let observation = {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap()
        };
        assert_eq!(observation, Observation::Disabled);
        assert!(h.queue.requests().is_empty());
        assert!(h.repo.load(GUILD).unwrap().is_none());
    }

    #[test]
    fn an_off_feature_reports_the_commands_as_disabled() {
        let mut h = Harness::new("off");
        let outcome = {
            let mut rt = h.runtime();
            rt.status(Some(GUILD), NOW).unwrap()
        };
        assert!(matches!(outcome, CommandOutcome::Disabled { .. }));
        let outcome = {
            let mut rt = h.runtime();
            rt.reset(StaffCheck::Staff, Some(GUILD), NOW).unwrap()
        };
        assert!(matches!(outcome, CommandOutcome::Disabled { .. }));
    }

    // ---- rule 9: the commands are home-guild only ---------------------------------------

    #[test]
    fn a_status_from_another_guild_is_denied_and_changes_nothing() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        let before = h.repo.load(GUILD).unwrap().unwrap();
        let outcome = {
            let mut rt = h.runtime();
            rt.status(Some(OTHER_GUILD), NOW + 5).unwrap()
        };
        assert!(matches!(outcome, CommandOutcome::WrongGuild { .. }));
        assert_eq!(h.repo.load(GUILD).unwrap().unwrap(), before);
        // The reply never names the home guild.
        let CommandOutcome::WrongGuild { reply } = outcome else {
            panic!("expected WrongGuild, got {outcome:?}");
        };
        assert!(!reply.contains(&GUILD.to_string()), "{reply}");
    }

    #[test]
    fn a_reset_from_another_guild_is_denied_and_changes_nothing() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        let before = h.repo.load(GUILD).unwrap().unwrap();
        let requests_before = h.queue.requests().len();
        let outcome = {
            let mut rt = h.runtime();
            rt.reset(StaffCheck::Staff, Some(OTHER_GUILD), NOW + 10)
                .unwrap()
        };
        assert!(matches!(outcome, CommandOutcome::WrongGuild { .. }));
        assert_eq!(h.repo.load(GUILD).unwrap().unwrap(), before);
        assert_eq!(
            h.queue.requests().len(),
            requests_before,
            "a denied reset scheduled a job"
        );
        // The reply never names the home guild.
        let CommandOutcome::WrongGuild { reply } = outcome else {
            panic!("expected WrongGuild, got {outcome:?}");
        };
        assert!(!reply.contains(&GUILD.to_string()), "{reply}");
    }

    #[test]
    fn a_reset_from_another_guild_is_denied_for_a_non_staff_caller_too() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        let before = h.repo.load(GUILD).unwrap().unwrap();
        let outcome = {
            let mut rt = h.runtime();
            rt.reset(StaffCheck::NotStaff, Some(OTHER_GUILD), NOW + 10)
                .unwrap()
        };
        assert!(matches!(outcome, CommandOutcome::WrongGuild { .. }));
        assert_eq!(h.repo.load(GUILD).unwrap().unwrap(), before);
    }

    #[test]
    fn the_commands_fail_closed_when_no_home_guild_is_set() {
        let mut settings = settings("live");
        settings.guild_id = None;
        let config = BumpConfig::new(GUILD, BOT, &settings.success_marker, INTERVAL).unwrap();
        let mut repo = repo();
        let queue = FakeQueue::default();
        let channel = FakeChannel::default();
        let mut rt = Runtime {
            settings: &settings,
            config,
            repo: &mut repo,
            queue: &queue,
            channel: &channel,
        };
        // The feature is on (the mode is live) but no home guild is configured.
        assert!(rt.is_enabled(), "the feature must be on for this test");
        let outcome = rt.status(Some(GUILD), NOW).unwrap();
        assert!(matches!(outcome, CommandOutcome::WrongGuild { .. }));
        let outcome = rt.reset(StaffCheck::Staff, Some(GUILD), NOW).unwrap();
        assert!(matches!(outcome, CommandOutcome::WrongGuild { .. }));
        // Nothing was written and nothing was scheduled.
        assert!(
            repo.load(GUILD).unwrap().is_none(),
            "a denied command wrote a row"
        );
        assert!(
            queue.requests().is_empty(),
            "a denied command scheduled a job"
        );
    }

    #[test]
    fn the_commands_still_work_in_the_home_guild() {
        let mut h = Harness::new("live");
        {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW).unwrap();
        }
        let outcome = {
            let mut rt = h.runtime();
            rt.status(Some(GUILD), NOW + 5).unwrap()
        };
        assert!(matches!(outcome, CommandOutcome::Done { .. }));
        let outcome = {
            let mut rt = h.runtime();
            rt.reset(StaffCheck::Staff, Some(GUILD), NOW + 10).unwrap()
        };
        assert!(matches!(outcome, CommandOutcome::Done { .. }));
        assert_eq!(h.repo.load(GUILD).unwrap().unwrap().cycle, 2);
    }

    #[test]
    fn a_command_without_a_guild_is_denied() {
        let mut h = Harness::new("live");
        let outcome = {
            let mut rt = h.runtime();
            rt.status(None, NOW).unwrap()
        };
        assert!(matches!(outcome, CommandOutcome::WrongGuild { .. }));
    }

    // ---- the real queue --------------------------------------------------------------

    // Reopen the same synthetic core database with a fresh runtime and queue connection.
    fn disk_harness(path: &std::path::Path, interval: u64, channel: FakeChannel) -> RealHarness {
        let mut h = RealHarness::new("live", interval);
        h.repo = Repository::open(path.to_str().unwrap(), &[]).unwrap();
        let mut conn = Connection::open(path).unwrap();
        queue::init(&mut conn).unwrap();
        h.queue.conn = Mutex::new(conn);
        h.channel = channel;
        h
    }

    fn runtime_db(name: &str) -> std::path::PathBuf {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/bu2-tests")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("core.sqlite")
    }

    fn reconcile(h: &RealHarness, now: i64) -> queue::Report {
        queue::reconcile_after_restart(
            &h.queue.conn.lock().unwrap(),
            now,
            KIND_TABLE,
            &queue::RetryPolicy::DEFAULT,
        )
        .unwrap()
    }

    async fn interval_a_b_a_replaces_the_completed_stale_wake() {
        let path = runtime_db("round3-interval");
        let mut a = disk_harness(&path, 7_200, FakeChannel::default());
        a.runtime().observe(&success(100), NOW).unwrap();
        drop(a);

        let mut b = disk_harness(&path, 9_000, FakeChannel::default());
        assert!(reconcile(&b, NOW + 1).entries.is_empty());
        assert_eq!(b.runtime().rearm(NOW + 1), Ok(RearmOutcome::Scheduled));
        let early_due = NOW + 7_200;
        let early = b.queue.claim_due(early_due, 32).unwrap();
        assert_eq!(early.len(), 1);
        let before = b.repo.load(GUILD).unwrap().unwrap();
        assert!(!b
            .runtime()
            .run_reminder(early_due, &early[0])
            .await
            .unwrap());
        assert_eq!(b.repo.load(GUILD).unwrap(), Some(before));
        assert!(b.channel.sent().is_empty());
        queue::complete(&b.queue.conn.lock().unwrap(), early[0].id, early_due).unwrap();
        drop(b);

        let mut a = disk_harness(&path, 7_200, FakeChannel::default());
        assert!(reconcile(&a, early_due + 1).entries.is_empty());
        assert_eq!(
            a.runtime().rearm(early_due + 1),
            Ok(RearmOutcome::Scheduled),
            "a completed stale wake cannot satisfy the newly owed reminder"
        );
        assert_eq!(a.repo.load(GUILD).unwrap().unwrap().wake_gen, 1);
        a.drive(early_due + 1).await;
        assert!(a.repo.load(GUILD).unwrap().unwrap().reminded);
        a.drive(NOW + 9_000).await;
        assert_eq!(a.channel.sent().len(), 1);
    }

    async fn claim_crash_reconcile_rearms_the_owed_reminder() {
        let path = runtime_db("round3-crash");
        let mut h = disk_harness(&path, INTERVAL, FakeChannel::default());
        h.runtime().observe(&success(100), NOW).unwrap();
        let due = NOW + INTERVAL as i64;
        let claimed = h.queue.claim_due(due, 32).unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(h.runtime().rearm(due), Ok(RearmOutcome::AlreadyScheduled));
        assert!(!h.repo.load(GUILD).unwrap().unwrap().reminded);
        drop(h); // Crashed after claim, before the handler marked the row.

        let mut h = disk_harness(&path, INTERVAL, FakeChannel::default());
        let report = reconcile(&h, due);
        assert_eq!(report.entries.len(), 1);
        assert_eq!(report.entries[0].id, claimed[0].id);
        assert_eq!(
            report.entries[0].outcome,
            queue::ReconcileOutcome::AbandonedAtMostOnce
        );
        assert_eq!(h.runtime().rearm(due), Ok(RearmOutcome::Scheduled));
        assert_eq!(h.repo.load(GUILD).unwrap().unwrap().wake_gen, 1);
        assert_eq!(h.runtime().rearm(due), Ok(RearmOutcome::AlreadyScheduled));
        a_wait_for_one_delivery(&mut h, due).await;
        drop(h);

        let mut h = disk_harness(&path, INTERVAL, FakeChannel::default());
        assert_eq!(h.runtime().rearm(due), Ok(RearmOutcome::NothingToDo));
        h.drive(due).await;
        assert!(h.channel.sent().is_empty());
    }

    async fn a_wait_for_one_delivery(h: &mut RealHarness, due: i64) {
        h.drive(due).await;
        assert!(h.repo.load(GUILD).unwrap().unwrap().reminded);
        assert_eq!(h.channel.sent().len(), 1);
    }

    #[tokio::test]
    async fn round3_foreign_guild_wake_cannot_consume_the_home_reminder() {
        let mut h = RealHarness::new("live", INTERVAL);
        let due = NOW + INTERVAL as i64;
        let foreign = JobRequest {
            kind: KIND_REMINDER,
            dedupe_key: format!("foreign:{OTHER_GUILD}"),
            payload_json: payload_json(OTHER_GUILD, 1, due),
            due_at: due,
        };
        assert_eq!(h.queue.schedule(&foreign), Ok(ScheduleOutcome::Created));
        h.runtime().observe(&success(100), NOW).unwrap();
        let before = h.repo.load(GUILD).unwrap();
        let claimed = h.queue.claim_due(due, 1).unwrap();
        assert_eq!(claimed[0].payload_json, foreign.payload_json);
        assert!(!h.runtime().run_reminder(due, &claimed[0]).await.unwrap());
        assert_eq!(h.repo.load(GUILD).unwrap(), before);
        assert!(h.channel.sent().is_empty());
        a_wait_for_one_delivery(&mut h, due).await;
    }

    #[test]
    fn round3_status_reports_the_row_due_not_the_unapplied_config() {
        let mut h = RealHarness::new("live", 7_200);
        h.runtime().observe(&success(100), NOW).unwrap();
        h.set_interval(9_000);
        let now = NOW + 7_200;
        let CommandOutcome::Done { reply } = h.runtime().status(Some(GUILD), now).unwrap() else {
            panic!("home-guild status was denied");
        };
        assert!(
            reply.contains(&format!("due now (was due at {now})")),
            "{reply}"
        );
    }

    #[test]
    fn the_real_queue_refuses_a_second_job_for_the_same_cycle() {
        let mut conn = Connection::open_in_memory().unwrap();
        queue::init(&mut conn).unwrap();
        let due = NOW + INTERVAL as i64;
        let request = JobRequest {
            kind: KIND_REMINDER,
            dedupe_key: dedupe_key(GUILD, 1, due, 0),
            payload_json: payload_json(GUILD, 1, due),
            due_at: due,
        };
        let real = RealQueue::new(conn);
        assert_eq!(real.schedule(&request), Ok(ScheduleOutcome::Created));
        assert_eq!(
            real.schedule(&request),
            Ok(ScheduleOutcome::Duplicate {
                state: JobState::Pending
            })
        );
        let count: i64 = {
            let conn = real.conn.lock().unwrap();
            conn.query_row(
                "SELECT COUNT(*) FROM jobs WHERE kind = ?1",
                [KIND_REMINDER],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(count, 1);
    }

    #[test]
    fn the_reminder_kind_is_at_most_once() {
        assert_eq!(KIND_TABLE.len(), 1);
        assert_eq!(KIND_TABLE[0].0, KIND_REMINDER);
        assert_eq!(KIND_TABLE[0].1, RestartPolicy::AtMostOnce);
    }

    // ---- failures --------------------------------------------------------------------

    #[test]
    fn a_refused_schedule_is_reported_by_code() {
        let mut h = Harness::new("live");
        h.queue.fail();
        let result = {
            let mut rt = h.runtime();
            rt.observe(&success(100), NOW)
        };
        assert_eq!(result, Err(RuntimeError::QueueRefused));
    }

    #[test]
    fn the_error_codes_are_stable_and_carry_no_text() {
        for e in [
            RuntimeError::CorruptState,
            RuntimeError::StorageBusy,
            RuntimeError::QueueRefused,
            RuntimeError::SendFailed,
            RuntimeError::NotStaff,
            RuntimeError::Disabled,
        ] {
            let shown = format!("{e:?} {e}");
            assert!(!shown.contains("1000001"), "{shown}");
            assert!(!shown.contains("Bump"), "{shown}");
        }
        assert_eq!(RuntimeError::SendFailed.code(), "send_failed");
        assert_eq!(RuntimeError::NotStaff.code(), "not_staff");
    }

    #[test]
    fn repo_busy_and_locked_map_to_storage_busy_and_controls_do_not() {
        for rc in [
            rusqlite::ffi::SQLITE_BUSY,
            rusqlite::ffi::SQLITE_LOCKED,
            rusqlite::ffi::SQLITE_BUSY | (1 << 8),
            rusqlite::ffi::SQLITE_LOCKED | (1 << 8),
        ] {
            let repo_err = RepoError::from(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rc),
                None,
            ));
            let rt_err = RuntimeError::from(repo_err);
            assert_eq!(rt_err, RuntimeError::StorageBusy, "rc={rc}");
            assert_eq!(rt_err.code(), "storage_busy", "rc={rc}");
            assert_eq!(format!("{rt_err}"), "storage_busy", "rc={rc}");
        }

        for rc in [
            rusqlite::ffi::SQLITE_CORRUPT,
            rusqlite::ffi::SQLITE_NOTADB,
            rusqlite::ffi::SQLITE_IOERR,
            rusqlite::ffi::SQLITE_FULL,
        ] {
            let repo_err = RepoError::from(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rc),
                None,
            ));
            let rt_err = RuntimeError::from(repo_err);
            assert_eq!(rt_err, RuntimeError::CorruptState, "rc={rc}");
            assert_eq!(rt_err.code(), "corrupt_state", "rc={rc}");
        }

        let non_sqlite = RuntimeError::from(RepoError::from(rusqlite::Error::QueryReturnedNoRows));
        assert_eq!(non_sqlite, RuntimeError::CorruptState);
        assert_eq!(
            RuntimeError::from(RepoError::CorruptRow),
            RuntimeError::CorruptState
        );
        assert_eq!(
            RuntimeError::from(RepoError::from(crate::storage::StorageError::Sqlite)),
            RuntimeError::CorruptState
        );

        // Real locked mark on a disposable database converts to RuntimeError storage_busy.
        let dir = std::env::temp_dir().join(format!("skynet-bump-a-rt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("core.sqlite");
        let path_str = db_path.to_str().unwrap();
        let mut repo = Repository::open(path_str, &[]).unwrap();
        let state = BumpState {
            guild: GUILD,
            last_bump_at: Some(NOW),
            last_bumper: Some(1),
            next_due_at: Some(NOW + 7_200),
            cycle: 1,
            reminded: false,
            wake_gen: 0,
        };
        repo.save(&state).unwrap();
        let blocker = crate::storage::open(path_str, &[]).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
        let repo_err = repo.mark_reminded(GUILD, 1, NOW + 7_200).unwrap_err();
        blocker.execute_batch("ROLLBACK").unwrap();
        drop(blocker);
        drop(repo);
        let _ = std::fs::remove_dir_all(&dir);

        let rt_err = RuntimeError::from(repo_err);
        assert_eq!(rt_err, RuntimeError::StorageBusy);
        assert_eq!(rt_err.code(), "storage_busy");
    }

    #[test]
    fn the_ignore_codes_are_stable_and_carry_no_text() {
        for code in [
            IgnoreCode::Webhook,
            IgnoreCode::WrongGuild,
            IgnoreCode::NotListingBot,
            IgnoreCode::NotBotAccount,
            IgnoreCode::InvalidMessageId,
            IgnoreCode::NoSuccessMarker,
            IgnoreCode::AlreadySeen,
            IgnoreCode::WrongChannel,
        ] {
            let shown = format!("{code:?} {}", code.code());
            assert!(!shown.contains("1000001"), "{shown}");
            assert!(!shown.contains("Bump"), "{shown}");
        }
        assert_eq!(IgnoreCode::WrongChannel.code(), "wrong_channel");
    }

    #[test]
    fn a_payload_that_is_not_a_plain_object_is_refused() {
        for bad in [
            "",
            "{",
            "not json",
            "[]",
            "null",
            "42",
            "{\"guild\":1}",
            "{\"guild\":\"1\",\"cycle\":1,\"due_at\":1}",
            "{\"guild\":1,\"cycle\":1}",
            "{\"guild\":1,\"cycle\":1,\"due_at\":1} trailing",
        ] {
            assert_eq!(
                parse_reminder_payload(bad),
                Err(RuntimeError::CorruptState),
                "payload {bad:?}"
            );
        }
        let ok = parse_reminder_payload(&payload_json(GUILD, 3, 1_700_000_000)).unwrap();
        assert_eq!(ok.guild, GUILD);
        assert_eq!(ok.cycle, 3);
        assert_eq!(ok.due_at, 1_700_000_000);
    }

    // ---- liveness --------------------------------------------------------------------

    fn lcg(seed: &mut u64) -> u64 {
        *seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        *seed >> 33
    }

    /// Return attempted sends and successful posts, settling each claimed wake-up.
    async fn drive_queue(h: &mut RealHarness, now: i64) -> Result<(usize, usize), RuntimeError> {
        let mut attempted = 0usize;
        let mut posted = 0usize;
        loop {
            let claimed = h.queue.claim_due(now, 32)?;
            if claimed.is_empty() {
                return Ok((attempted, posted));
            }
            for job in claimed {
                match h.runtime().run_reminder(now, &job).await {
                    Ok(true) => {
                        attempted += 1;
                        posted += 1;
                    }
                    Err(RuntimeError::SendFailed) => attempted += 1, // Marked; don't retry post.
                    Ok(false) => {}
                    Err(other) => return Err(other),
                }
                queue::complete(&h.queue.conn.lock().unwrap(), job.id, now).unwrap();
            }
        }
    }

    /// The liveness sweep.
    ///
    /// The model fires reminders ONLY from jobs the queue holds and claims: the
    /// sweep drives the queue, and every reminder the runtime posts must come from
    /// a claimed job. Reopen the actual database in both restart regressions, then
    /// sweep with failures. Every owed reminder must be attempted when the queue
    /// recovers, not merely when the queue happens to have a matching job.
    #[tokio::test]
    async fn seeded_sequences_fire_reminders_only_from_claimed_jobs() {
        interval_a_b_a_replaces_the_completed_stale_wake().await;
        claim_crash_reconcile_rearms_the_owed_reminder().await;
        for seed0 in 0..40u64 {
            let mut seed = seed0 + 1;
            let mut now = NOW;
            let mut next_id = 1_000u64;
            let mut h = RealHarness::new("live", INTERVAL);
            // The model of the cycle.
            let mut model_cycle = 0i64;
            let mut model_last_at = 0i64;
            let mut model_due = 0i64;
            let mut model_reminded = false;
            let mut model_posts = 0usize;

            for _ in 0..200 {
                now += 1 + (lcg(&mut seed) % 3_000) as i64;
                // The queue's state is decided once per step: a queue that refuses
                // hands out nothing, so no reminder can go out that step.
                let queue_up = !lcg(&mut seed).is_multiple_of(5);
                h.queue.set_available(queue_up);
                match lcg(&mut seed) % 8 {
                    0 => {
                        // A real bump.
                        next_id += 1 + lcg(&mut seed) % 50;
                        let result = {
                            let mut rt = h.runtime();
                            rt.observe(&success(next_id), now)
                        };
                        if queue_up {
                            assert!(
                                matches!(result, Ok(Observation::Confirmed { .. })),
                                "seed {seed0}: {result:?}"
                            );
                        } else {
                            assert_eq!(result, Err(RuntimeError::QueueRefused), "seed {seed0}");
                            // The row was written, but no job was scheduled.
                        }
                        model_cycle += 1;
                        model_last_at = now;
                        model_due = now + h.interval() as i64;
                        model_reminded = false;
                    }
                    1 => {
                        // Hostile noise: it must not change anything.
                        let mut facts = success(next_id + 1 + lcg(&mut seed) % 50);
                        match lcg(&mut seed) % 5 {
                            0 => facts.author_is_bot = false,
                            1 => facts.author_id = USER,
                            2 => facts.is_webhook = true,
                            3 => facts.embeds_text = "Please wait".to_string(),
                            _ => facts.guild_id = Some(OTHER_GUILD),
                        }
                        let observation = {
                            let mut rt = h.runtime();
                            rt.observe(&facts, now)
                        };
                        // Noise never reaches the queue: it is ignored before
                        // anything is scheduled. (A redelivered confirmation would
                        // reach the repair path, but the noise ids here are always
                        // new ones, so the policy ignores them.)
                        assert!(
                            matches!(observation, Ok(Observation::Ignored(_))),
                            "seed {seed0}: {observation:?}"
                        );
                    }
                    2 => {
                        // A restart: the interval may have changed, and the cycle is
                        // re-armed from the stored row.
                        if lcg(&mut seed).is_multiple_of(2) {
                            let secs = if lcg(&mut seed).is_multiple_of(2) {
                                7_200
                            } else {
                                9_000
                            };
                            h.set_interval(secs);
                        }
                        let result = {
                            let mut rt = h.runtime();
                            rt.rearm(now)
                        };
                        if !queue_up {
                            // A re-arm that has nothing to do never reaches the
                            // queue, so it reports "nothing to do" even when the
                            // queue is down.
                            match result {
                                Ok(RearmOutcome::NothingToDo) => {}
                                Ok(RearmOutcome::Scheduled)
                                | Ok(RearmOutcome::AlreadyScheduled) => {
                                    // The queue was down, so no job was scheduled.
                                    panic!(
                                        "seed {seed0}: the queue was down but the re-arm succeeded"
                                    );
                                }
                                Err(other) => {
                                    assert_eq!(other, RuntimeError::QueueRefused, "seed {seed0}");
                                    // The due time moved, but no job was scheduled
                                    // for it.
                                    if model_cycle > 0 && !model_reminded {
                                        model_due = model_last_at + h.interval() as i64;
                                    }
                                }
                            }
                        } else {
                            match result {
                                Ok(RearmOutcome::Scheduled)
                                | Ok(RearmOutcome::AlreadyScheduled) => {
                                    if model_cycle > 0 && !model_reminded {
                                        model_due = model_last_at + h.interval() as i64;
                                    }
                                }
                                Ok(RearmOutcome::NothingToDo) => {}
                                Err(other) => panic!("seed {seed0}: rearm failed with {other:?}"),
                            }
                        }
                    }
                    3 => {
                        // A staff reset.
                        let result = {
                            let mut rt = h.runtime();
                            rt.reset(StaffCheck::Staff, Some(GUILD), now)
                        };
                        if queue_up {
                            assert!(
                                matches!(result, Ok(CommandOutcome::Done { .. })),
                                "seed {seed0}: {result:?}"
                            );
                        } else {
                            assert_eq!(result, Err(RuntimeError::QueueRefused), "seed {seed0}");
                        }
                        model_cycle += 1;
                        model_last_at = now;
                        model_due = now + h.interval() as i64;
                        model_reminded = false;
                    }
                    4 => {
                        // The channel may fail.
                        if lcg(&mut seed).is_multiple_of(2) {
                            h.channel.fail();
                        } else {
                            h.channel.work();
                        }
                    }
                    _ => {}
                }

                // The model and the stored row must agree.
                let stored = h.repo.load(GUILD).unwrap();
                match stored {
                    Some(s) => {
                        assert_eq!(s.cycle, model_cycle, "seed {seed0}: cycle");
                        assert_eq!(s.reminded, model_reminded, "seed {seed0}: reminded");
                        assert_eq!(s.next_due_at, Some(model_due), "seed {seed0}: next due");
                    }
                    None => assert_eq!(model_cycle, 0, "seed {seed0}: a row is missing"),
                }

                // W3's repair tick retries before claiming as soon as the queue recovers.
                if !queue_up {
                    assert_eq!(
                        drive_queue(&mut h, now).await,
                        Err(RuntimeError::QueueRefused)
                    );
                    assert_eq!(
                        h.channel.sent().len(),
                        model_posts,
                        "seed {seed0}: queue down"
                    );
                    continue;
                }
                h.runtime().rearm(now).unwrap();
                let (attempted, posted) = drive_queue(&mut h, now).await.unwrap();
                let owed = model_cycle > 0 && !model_reminded && now >= model_due;
                if owed {
                    assert_eq!(attempted, 1, "seed {seed0}: the owed reminder was not sent");
                    model_reminded = true;
                    model_posts += posted;
                } else {
                    assert_eq!(
                        attempted, 0,
                        "seed {seed0}: a reminder was not owed (cycle {model_cycle}, \
                         due {model_due}, now {now}, reminded {model_reminded})"
                    );
                }
            }

            // Drain all debt with a healthy queue and channel, even on the last tick.
            h.queue.set_available(true);
            h.channel.work();
            now = now.max(model_due);
            h.runtime().rearm(now).unwrap();
            let (attempted, posted) = drive_queue(&mut h, now).await.unwrap();
            let owed = usize::from(model_cycle > 0 && !model_reminded);
            assert_eq!((attempted, posted), (owed, owed), "seed {seed0}: drain");
            model_posts += posted;
            let stored = h.repo.load(GUILD).unwrap().unwrap();
            assert!(
                stored.reminded,
                "seed {seed0}: overdue cycle not marked: {stored:?}"
            );
            assert_eq!(
                h.channel.sent().len(),
                model_posts,
                "seed {seed0}: the reminders do not match the model"
            );
            assert!(
                model_posts <= model_cycle as usize,
                "seed {seed0}: more reminders than cycles"
            );
        }
    }
}
