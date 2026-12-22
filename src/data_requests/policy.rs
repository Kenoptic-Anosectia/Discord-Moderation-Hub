//! Pure data-subject request policy (DSR1): export / erasure plans, opt-out, deadline.
//!
//! Every number is a SETTING with a default, not a legal claim (lawyer review A3 pending).
//! No clock, no I/O, no serenity. No id, text or per-member count appears in any
//! `Debug`, `Display` or error: codes and aggregate counts only.

use std::fmt;

use crate::settings::{parse_duration_secs, parse_mode, Mode};

pub const KEY_MODE: &str = "DSR_MODE";
pub const KEY_REMINDER_DAYS_BEFORE: &str = "DSR_REMINDER_DAYS_BEFORE";
pub const KEY_EXPORT_MAX_ROWS: &str = "DSR_EXPORT_MAX_ROWS_PER_STORE";
pub const KEY_OPT_OUT_SCOPE: &str = "DSR_OPT_OUT_DEFAULT_SCOPE";
pub const KEY_CONFIRM_LIFETIME_MINUTES: &str = "DSR_CONFIRM_LIFETIME_MINUTES";
pub const KEY_CONFIRM_MAX_FAILURES: &str = "DSR_CONFIRM_MAX_FAILURES";
pub const KEY_CONFIRM_FAILURE_WINDOW_MINUTES: &str = "DSR_CONFIRM_FAILURE_WINDOW_MINUTES";

const SECS_PER_DAY: i64 = 86_400;

// ---------------------------------------------------------------------------
// Stores
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataStore {
    Activity,
    Levels,
    RoleMemory,
    ModerationCases,
    Tickets,
    TicketArchives,
    Safeword,
    Starboard,
    VoiceRooms,
    Verification,
    AuditLogQueue,
}

/// Every store, in the stable order plans are listed in.
pub const ALL_STORES: [DataStore; 11] = [
    DataStore::Activity,
    DataStore::Levels,
    DataStore::RoleMemory,
    DataStore::ModerationCases,
    DataStore::Tickets,
    DataStore::TicketArchives,
    DataStore::Safeword,
    DataStore::Starboard,
    DataStore::VoiceRooms,
    DataStore::Verification,
    DataStore::AuditLogQueue,
];

impl DataStore {
    pub fn code(self) -> &'static str {
        match self {
            DataStore::Activity => "activity",
            DataStore::Levels => "levels",
            DataStore::RoleMemory => "role_memory",
            DataStore::ModerationCases => "moderation_cases",
            DataStore::Tickets => "tickets",
            DataStore::TicketArchives => "ticket_archives",
            DataStore::Safeword => "safeword",
            DataStore::Starboard => "starboard",
            DataStore::VoiceRooms => "voice_rooms",
            DataStore::Verification => "verification",
            DataStore::AuditLogQueue => "audit_log_queue",
        }
    }
}

// ---------------------------------------------------------------------------
// Shared small types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tri {
    Yes,
    No,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Stats,
    Levels,
    Both,
}

impl Scope {
    pub fn code(self) -> &'static str {
        match self {
            Scope::Stats => "stats",
            Scope::Levels => "levels",
            Scope::Both => "both",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestKind {
    Export,
    Erasure,
    OptOut,
    OptIn,
}

impl RequestKind {
    pub fn code(self) -> &'static str {
        match self {
            RequestKind::Export => "export",
            RequestKind::Erasure => "erasure",
            RequestKind::OptOut => "opt_out",
            RequestKind::OptIn => "opt_in",
        }
    }
}

/// Why something was refused. Stable codes, never ids or text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    BotSubject,
    NotAuthorized,
    AuthUnknown,
    OwnerConfirmationRequired,
    IllegalTransition,
    Terminal,
    Clock,
    StaffRefused,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Refusal::BotSubject => "bot_subject",
            Refusal::NotAuthorized => "not_authorized",
            Refusal::AuthUnknown => "auth_unknown",
            Refusal::OwnerConfirmationRequired => "owner_confirmation_required",
            Refusal::IllegalTransition => "illegal_transition",
            Refusal::Terminal => "terminal",
            Refusal::Clock => "clock",
            Refusal::StaffRefused => "staff_refused",
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "data request refused ({})", self.code())
    }
}

impl std::error::Error for Refusal {}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsError {
    pub key: &'static str,
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "data request setting {} rejected", self.key)
    }
}

impl std::error::Error for SettingsError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DsrSettings {
    pub mode: Mode,
    pub reminder_days_before: u32,
    pub export_max_rows_per_store: u64,
    pub opt_out_default_scope: Scope,
    pub confirm_lifetime_minutes: u32,
    pub confirm_max_failures: u32,
    pub confirm_failure_window_minutes: u32,
}

impl Default for DsrSettings {
    fn default() -> Self {
        Self {
            mode: Mode::Off,
            reminder_days_before: 7,
            export_max_rows_per_store: 100_000,
            opt_out_default_scope: Scope::Both,
            confirm_lifetime_minutes: 10,
            confirm_max_failures: 5,
            confirm_failure_window_minutes: 15,
        }
    }
}

impl DsrSettings {
    /// Unset or blank keys take their default; the first bad value is an error naming
    /// the KEY only. An unknown mode reads as off.
    pub fn from_lookup<F>(lookup: F) -> Result<Self, SettingsError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let get = |key: &str| lookup(key).filter(|v| !v.trim().is_empty());
        let mut s = Self::default();
        if let Some(raw) = get(KEY_MODE) {
            s.mode = parse_mode(KEY_MODE, Some(&raw)).unwrap_or(Mode::Off);
        }
        if let Some(raw) = get(KEY_REMINDER_DAYS_BEFORE) {
            s.reminder_days_before = parse_int(KEY_REMINDER_DAYS_BEFORE, &raw, 1, 27)? as u32;
        }
        if let Some(raw) = get(KEY_EXPORT_MAX_ROWS) {
            s.export_max_rows_per_store = parse_int(KEY_EXPORT_MAX_ROWS, &raw, 100, 10_000_000)?;
        }
        if let Some(raw) = get(KEY_OPT_OUT_SCOPE) {
            s.opt_out_default_scope = match raw.trim().to_ascii_lowercase().as_str() {
                "stats" => Scope::Stats,
                "levels" => Scope::Levels,
                "both" => Scope::Both,
                _ => {
                    return Err(SettingsError {
                        key: KEY_OPT_OUT_SCOPE,
                    })
                }
            };
        }
        if let Some(raw) = get(KEY_CONFIRM_LIFETIME_MINUTES) {
            s.confirm_lifetime_minutes =
                parse_int(KEY_CONFIRM_LIFETIME_MINUTES, &raw, 2, 60)? as u32;
        }
        if let Some(raw) = get(KEY_CONFIRM_MAX_FAILURES) {
            s.confirm_max_failures = parse_int(KEY_CONFIRM_MAX_FAILURES, &raw, 1, 20)? as u32;
        }
        if let Some(raw) = get(KEY_CONFIRM_FAILURE_WINDOW_MINUTES) {
            s.confirm_failure_window_minutes =
                parse_int(KEY_CONFIRM_FAILURE_WINDOW_MINUTES, &raw, 5, 1440)? as u32;
        }
        Ok(s)
    }
}

fn parse_int(key: &'static str, raw: &str, min: u64, max: u64) -> Result<u64, SettingsError> {
    parse_duration_secs(key, Some(raw), min, max).map_err(|_| SettingsError { key })
}

/// Verdict for one confirmation attempt. Binding the attempt to an account,
/// home server, kind and request belongs to the journal, not here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmAttempt {
    Accept,
    Expired,
    TooManyFailures,
    ClockFault,
}

/// Whether one confirmation attempt is acceptable.
///
/// `issued_at` and `now` are unix seconds. The lifetime is inclusive: the exact
/// expiry second is still [`ConfirmAttempt::Accept`], and the next second is
/// [`ConfirmAttempt::Expired`]. Failures at or after `now` minus the failure
/// window count, including one at that exact start; `max` failures already
/// recorded is [`ConfirmAttempt::TooManyFailures`]. A `now` before `issued_at`,
/// a failure after `now`, or a lifetime that does not fit in the clock is
/// [`ConfirmAttempt::ClockFault`]. This does not bind the attempt to an account.
pub fn confirm_attempt(
    issued_at: i64,
    now: i64,
    recent_failures: &[i64],
    settings: &DsrSettings,
) -> ConfirmAttempt {
    if now < issued_at || recent_failures.iter().any(|&stamp| stamp > now) {
        return ConfirmAttempt::ClockFault;
    }
    let lifetime = i64::from(settings.confirm_lifetime_minutes).saturating_mul(60);
    let Some(expiry) = issued_at.checked_add(lifetime) else {
        return ConfirmAttempt::ClockFault;
    };
    if now > expiry {
        return ConfirmAttempt::Expired;
    }
    let window = i64::from(settings.confirm_failure_window_minutes).saturating_mul(60);
    let window_start = now.saturating_sub(window);
    let failures = recent_failures
        .iter()
        .filter(|&&stamp| stamp >= window_start && stamp <= now)
        .count();
    if failures >= settings.confirm_max_failures as usize {
        return ConfirmAttempt::TooManyFailures;
    }
    ConfirmAttempt::Accept
}

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Received,
    Verified,
    InProgress,
    Completed,
    Refused(Refusal),
}

impl State {
    pub fn code(self) -> &'static str {
        match self {
            State::Received => "received",
            State::Verified => "verified",
            State::InProgress => "in_progress",
            State::Completed => "completed",
            State::Refused(_) => "refused",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Request {
    pub id: u64,
    pub subject: u64,
    pub kind: RequestKind,
    pub received_at: i64,
    pub state: State,
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("kind", &self.kind.code())
            .field("state", &self.state.code())
            .finish()
    }
}

/// Who is acting. `is_owner` is `Unknown` when it could not be established.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Actor {
    pub id: u64,
    pub is_owner: Tri,
}

impl fmt::Debug for Actor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Actor")
            .field("is_owner", &self.is_owner)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Verify(Actor),
    Start(Actor),
    Complete(Actor),
    Refuse(Actor),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockReason {
    Clock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timing {
    OnTrack,
    ReminderDue,
    Overdue,
    Blocked(BlockReason),
}

/// Open a request. A bot subject is refused. The owner may record any kind for a
/// member. A member may open an export, opt-out, opt-in, or erasure for
/// THEMSELVES only. Unknown owner status still refuses an erasure.
pub fn open(
    id: u64,
    subject: u64,
    subject_is_bot: bool,
    actor: Actor,
    kind: RequestKind,
    now: i64,
) -> Result<Request, Refusal> {
    if subject_is_bot {
        return Err(Refusal::BotSubject);
    }
    authorize(kind, subject, actor, false)?;
    Ok(Request {
        id,
        subject,
        kind,
        received_at: now,
        state: State::Received,
    })
}

/// The owner may act for anyone. A known member may act for themselves, including
/// opening or confirming their own erasure, unless `needs_owner` is set. Unknown
/// owner status still allows non-erasure self-service and still refuses an erasure.
fn authorize(
    kind: RequestKind,
    subject: u64,
    actor: Actor,
    needs_owner: bool,
) -> Result<(), Refusal> {
    if actor.is_owner == Tri::Yes {
        return Ok(());
    }
    let self_service = !needs_owner && actor.id == subject;
    if self_service && actor.is_owner == Tri::No {
        return Ok(());
    }
    if self_service && kind != RequestKind::Erasure {
        return Ok(());
    }
    match actor.is_owner {
        Tri::Unknown => Err(Refusal::AuthUnknown),
        _ => Err(Refusal::NotAuthorized),
    }
}

/// Legal transitions only: Received -> Verified -> InProgress -> Completed, and any
/// non-terminal state -> Refused. The subject or the owner may verify an erasure.
/// Starting or completing an erasure stays owner-only, as does every refusal.
pub fn advance(req: &Request, event: Event, now: i64) -> Result<Request, Refusal> {
    let actor = match event {
        Event::Verify(a) | Event::Start(a) | Event::Complete(a) | Event::Refuse(a) => a,
    };
    let needs_owner = matches!(event, Event::Refuse(_))
        || (req.kind == RequestKind::Erasure
            && matches!(event, Event::Start(_) | Event::Complete(_)));
    authorize(req.kind, req.subject, actor, needs_owner)?;
    if req.received_at > now {
        return Err(Refusal::Clock);
    }
    let next = match (req.state, event) {
        (State::Completed | State::Refused(_), _) => return Err(Refusal::Terminal),
        (_, Event::Refuse(_)) => State::Refused(Refusal::StaffRefused),
        (State::Received, Event::Verify(_)) => State::Verified,
        (State::Verified, Event::Start(_)) => State::InProgress,
        (State::InProgress, Event::Complete(_)) => State::Completed,
        _ => return Err(Refusal::IllegalTransition),
    };
    Ok(Request {
        state: next,
        ..*req
    })
}

/// UTC due-by instant: `months` calendar months after `received_at` (same day
/// number, clamped to that month) at 23:59:59. Counted from receipt, so `1` is
/// the deadline and `3` is the extension.
pub fn due_by(received_at: i64, months: u32) -> i64 {
    match calendar_due(received_at, months) {
        Some(due) => due,
        None if received_at < 0 => i64::MIN,
        None => i64::MAX,
    }
}

/// One calendar month after receipt, at 23:59:59 UTC on the due date.
pub fn due_at(req: &Request, _settings: &DsrSettings) -> i64 {
    due_by(req.received_at, 1)
}

pub fn status(req: &Request, now: i64, settings: &DsrSettings) -> Timing {
    if req.received_at > now {
        return Timing::Blocked(BlockReason::Clock);
    }
    if matches!(req.state, State::Completed | State::Refused(_)) {
        return Timing::OnTrack;
    }
    let due = due_at(req, settings);
    let remind = reminder_at(due, settings.reminder_days_before);
    if now > due {
        Timing::Overdue
    } else if now >= remind {
        Timing::ReminderDue
    } else {
        Timing::OnTrack
    }
}

/// 00:00:00 UTC, `days_before` days before the due date.
fn reminder_at(due: i64, days_before: u32) -> i64 {
    let midnight = due.saturating_sub(SECS_PER_DAY - 1);
    midnight.saturating_sub(i64::from(days_before).saturating_mul(SECS_PER_DAY))
}

fn calendar_due(received_at: i64, months: u32) -> Option<i64> {
    let (year, month, day) = civil_from_unix_days(received_at.div_euclid(SECS_PER_DAY))?;
    let (year, month, day) = add_calendar_months(year, month, day, months)?;
    unix_days_from_civil(year, month, day)?
        .checked_mul(SECS_PER_DAY)?
        .checked_add(SECS_PER_DAY - 1)
}

fn leap(year: i64) -> bool {
    year.rem_euclid(4) == 0 && (year.rem_euclid(100) != 0 || year.rem_euclid(400) == 0)
}

fn month_length(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if leap(year) {
                29
            } else {
                28
            }
        }
    }
}

fn add_calendar_months(year: i64, month: u32, day: u32, months: u32) -> Option<(i64, u32, u32)> {
    let index = i64::from(month - 1).checked_add(i64::from(months))?;
    let year = year.checked_add(index.div_euclid(12))?;
    let month = u32::try_from(index.rem_euclid(12)).ok()? + 1;
    Some((year, month, day.min(month_length(year, month))))
}

/// Howard Hinnant's `civil_from_days`, shifted so day 0 is 1970-01-01.
fn civil_from_unix_days(days: i64) -> Option<(i64, u32, u32)> {
    let z = days.checked_add(719_468)?;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = era.checked_mul(400)?.checked_add(yoe)?;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year = year.checked_add(1)?;
    }
    Some((year, u32::try_from(month).ok()?, u32::try_from(day).ok()?))
}

/// Howard Hinnant's `days_from_civil`, as days since 1970-01-01.
fn unix_days_from_civil(mut year: i64, month: u32, day: u32) -> Option<i64> {
    let m = i64::from(month);
    if m <= 2 {
        year = year.checked_sub(1)?;
    }
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era.checked_mul(146_097)?
        .checked_add(doe)?
        .checked_sub(719_468)
}

// ---------------------------------------------------------------------------
// Facts and plans
// ---------------------------------------------------------------------------

/// Plain facts about one store for one subject. Supplied by the runtime.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct StoreFacts {
    pub store: DataStore,
    pub legal_hold: bool,
    pub ban_active: bool,
    pub ban_lifted_within_tail: bool,
    pub open_moderation_case: bool,
    pub row_count: u64,
    pub last_event_at: Option<i64>,
}

impl StoreFacts {
    pub fn plain(store: DataStore, row_count: u64) -> Self {
        Self {
            store,
            legal_hold: false,
            ban_active: false,
            ban_lifted_within_tail: false,
            open_moderation_case: false,
            row_count,
            last_event_at: None,
        }
    }
}

impl fmt::Debug for StoreFacts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoreFacts")
            .field("store", &self.store.code())
            .finish()
    }
}

/// Off is inert (empty plan); Shadow computes a plan that is never applied; Live applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    Inert,
    Shadow,
    Live,
}

impl Disposition {
    pub fn applies(self) -> bool {
        self == Disposition::Live
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportStatus {
    Complete,
    Truncated,
    FactsMissing,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ExportEntry {
    pub store: DataStore,
    pub rows: u64,
    pub include: bool,
    pub status: ExportStatus,
}

impl fmt::Debug for ExportEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExportEntry")
            .field("store", &self.store.code())
            .field("status", &self.status)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ExportPlan {
    pub subject: u64,
    pub disposition: Disposition,
    pub entries: Vec<ExportEntry>,
}

impl ExportPlan {
    pub fn truncated_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.status == ExportStatus::Truncated)
            .count()
    }
}

impl fmt::Debug for ExportPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExportPlan")
            .field("disposition", &self.disposition)
            .field("stores", &self.entries.len())
            .field("truncated", &self.truncated_count())
            .finish()
    }
}

pub fn plan_export(subject: u64, facts: &[StoreFacts], settings: &DsrSettings) -> ExportPlan {
    let disposition = disposition_of(settings);
    let mut entries = Vec::new();
    if disposition != Disposition::Inert {
        for store in ALL_STORES {
            entries.push(match find(facts, store) {
                None => ExportEntry {
                    store,
                    rows: 0,
                    include: false,
                    status: ExportStatus::FactsMissing,
                },
                Some(f) => ExportEntry {
                    store,
                    rows: f.row_count,
                    include: true,
                    status: if f.row_count > settings.export_max_rows_per_store {
                        ExportStatus::Truncated
                    } else {
                        ExportStatus::Complete
                    },
                },
            });
        }
    }
    ExportPlan {
        subject,
        disposition,
        entries,
    }
}

fn disposition_of(settings: &DsrSettings) -> Disposition {
    match settings.mode {
        Mode::Off => Disposition::Inert,
        Mode::Shadow => Disposition::Shadow,
        Mode::Live => Disposition::Live,
    }
}

/// The single facts entry for `store`; none or several (ambiguous) read as missing.
fn find(facts: &[StoreFacts], store: DataStore) -> Option<&StoreFacts> {
    let mut it = facts.iter().filter(|f| f.store == store);
    let first = it.next()?;
    if it.next().is_some() {
        None
    } else {
        Some(first)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetainReason {
    LegalHold,
    BanEvidence,
    OpenCase,
    FactsMissing,
    /// Request kind never erases (export / opt-in).
    NotErasure,
    /// Opt-out touches only the stores in its scope.
    OutOfScope,
}

impl RetainReason {
    pub fn code(self) -> &'static str {
        match self {
            RetainReason::LegalHold => "legal_hold",
            RetainReason::BanEvidence => "ban_evidence",
            RetainReason::OpenCase => "open_case",
            RetainReason::FactsMissing => "facts_missing",
            RetainReason::NotErasure => "not_erasure",
            RetainReason::OutOfScope => "out_of_scope",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Delete,
    Anonymize,
    Retain { reason: RetainReason },
}

#[derive(Clone, PartialEq, Eq)]
pub struct ErasurePlan {
    pub subject: u64,
    pub disposition: Disposition,
    /// One step per store in `ALL_STORES` order (empty when inert).
    pub steps: Vec<(DataStore, Step)>,
    /// True for an opt-out: the runtime records the opt-out flag. The flag itself is
    /// never a store here and is never deleted.
    pub record_opt_out: bool,
}

impl ErasurePlan {
    pub fn count(&self, pred: impl Fn(&Step) -> bool) -> usize {
        self.steps.iter().filter(|(_, s)| pred(s)).count()
    }
}

impl fmt::Debug for ErasurePlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ErasurePlan")
            .field("disposition", &self.disposition)
            .field("delete", &self.count(|s| *s == Step::Delete))
            .field("anonymize", &self.count(|s| *s == Step::Anonymize))
            .field("retain", &self.count(|s| matches!(s, Step::Retain { .. })))
            .finish()
    }
}

/// `kind` is Erasure or OptOut for a real plan; any other kind retains everything.
/// For an OptOut the scope is `settings.opt_out_default_scope`.
pub fn plan_erasure(
    subject: u64,
    kind: RequestKind,
    facts: &[StoreFacts],
    settings: &DsrSettings,
) -> ErasurePlan {
    let disposition = disposition_of(settings);
    let mut steps = Vec::new();
    if disposition != Disposition::Inert {
        for store in ALL_STORES {
            let step = erasure_step(
                store,
                find(facts, store),
                kind,
                settings.opt_out_default_scope,
            );
            steps.push((store, step));
        }
    }
    ErasurePlan {
        subject,
        disposition,
        steps,
        record_opt_out: kind == RequestKind::OptOut,
    }
}

/// Precedence: missing facts, legal hold, request kind, then the per-store rule.
fn erasure_step(
    store: DataStore,
    facts: Option<&StoreFacts>,
    kind: RequestKind,
    scope: Scope,
) -> Step {
    let retain = |reason| Step::Retain { reason };
    let Some(f) = facts else {
        return retain(RetainReason::FactsMissing);
    };
    if f.legal_hold {
        return retain(RetainReason::LegalHold);
    }
    let empty_or = |step: Step| if f.row_count == 0 { Step::Delete } else { step };
    match kind {
        RequestKind::Export | RequestKind::OptIn => return retain(RetainReason::NotErasure),
        RequestKind::OptOut => {
            let in_scope = match store {
                DataStore::Activity => scope != Scope::Levels,
                DataStore::Levels => scope != Scope::Stats,
                _ => false,
            };
            return if in_scope {
                empty_or(Step::Anonymize)
            } else {
                retain(RetainReason::OutOfScope)
            };
        }
        RequestKind::Erasure => {}
    }
    match store {
        DataStore::ModerationCases | DataStore::Tickets | DataStore::TicketArchives => {
            if f.ban_active || f.ban_lifted_within_tail {
                retain(RetainReason::BanEvidence)
            } else if f.open_moderation_case {
                retain(RetainReason::OpenCase)
            } else {
                empty_or(Step::Anonymize)
            }
        }
        DataStore::Verification if f.ban_active => retain(RetainReason::BanEvidence),
        DataStore::Verification
        | DataStore::Activity
        | DataStore::Levels
        | DataStore::RoleMemory
        | DataStore::Safeword
        | DataStore::Starboard
        | DataStore::VoiceRooms
        | DataStore::AuditLogQueue => Step::Delete,
    }
}

// ---------------------------------------------------------------------------
// Opt-out state
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct OptOut {
    pub subject: u64,
    pub scope: Scope,
}

impl fmt::Debug for OptOut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OptOut")
            .field("scope", &self.scope.code())
            .finish()
    }
}

/// True when `subject` is opted out of `scope` (for `Both`: of both stats and levels).
pub fn is_opted_out(records: &[OptOut], subject: u64, scope: Scope) -> bool {
    let (stats, levels) = coverage(records, subject);
    match scope {
        Scope::Stats => stats,
        Scope::Levels => levels,
        Scope::Both => stats && levels,
    }
}

/// (stats covered, levels covered) for a subject: the union of all its records.
fn coverage(records: &[OptOut], subject: u64) -> (bool, bool) {
    let mut c = (false, false);
    for r in records.iter().filter(|r| r.subject == subject) {
        c.0 |= r.scope != Scope::Levels;
        c.1 |= r.scope != Scope::Stats;
    }
    c
}

fn scope_of(stats: bool, levels: bool) -> Option<Scope> {
    match (stats, levels) {
        (true, true) => Some(Scope::Both),
        (true, false) => Some(Scope::Stats),
        (false, true) => Some(Scope::Levels),
        (false, false) => None,
    }
}

/// Returns the normalised record set (one record per subject, sorted by subject) after
/// an OptOut / OptIn of `scope`. Other kinds leave the coverage unchanged.
pub fn apply_opt_out(
    records: &[OptOut],
    subject: u64,
    scope: Scope,
    kind: RequestKind,
) -> Vec<OptOut> {
    let mut subjects: Vec<u64> = records.iter().map(|r| r.subject).collect();
    subjects.push(subject);
    subjects.sort_unstable();
    subjects.dedup();
    let change = match kind {
        RequestKind::OptOut => Some(true),
        RequestKind::OptIn => Some(false),
        _ => None,
    };
    subjects
        .into_iter()
        .filter_map(|s| {
            let (mut stats, mut levels) = coverage(records, s);
            if let (true, Some(on)) = (s == subject, change) {
                if scope != Scope::Levels {
                    stats = on;
                }
                if scope != Scope::Stats {
                    levels = on;
                }
            }
            scope_of(stats, levels).map(|scope| OptOut { subject: s, scope })
        })
        .collect()
}

/// Render rule: a member opted out of `levels` is not shown on leaderboards.
pub fn leaderboard_visible(records: &[OptOut], subject: u64) -> bool {
    !is_opted_out(records, subject, Scope::Levels)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const SENTINEL: u64 = 987_654_321;
    const ROWS_SENTINEL: u64 = 123_456_789;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let m: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k: &str| m.get(k).cloned()
    }

    fn settings(pairs: &[(&str, &str)]) -> Result<DsrSettings, SettingsError> {
        DsrSettings::from_lookup(lookup(pairs))
    }

    fn live() -> DsrSettings {
        settings(&[(KEY_MODE, "live")]).unwrap()
    }

    fn owner() -> Actor {
        Actor {
            id: 1,
            is_owner: Tri::Yes,
        }
    }

    fn member(id: u64) -> Actor {
        Actor {
            id,
            is_owner: Tri::No,
        }
    }

    fn unknown(id: u64) -> Actor {
        Actor {
            id,
            is_owner: Tri::Unknown,
        }
    }

    fn req(kind: RequestKind, state: State) -> Request {
        Request {
            id: 7,
            subject: 42,
            kind,
            received_at: 1_700_000_000,
            state,
        }
    }

    // ---- registry ----

    #[test]
    fn store_registry_is_exhaustive_and_stable() {
        let expected: [(DataStore, &str); 11] = [
            (DataStore::Activity, "activity"),
            (DataStore::Levels, "levels"),
            (DataStore::RoleMemory, "role_memory"),
            (DataStore::ModerationCases, "moderation_cases"),
            (DataStore::Tickets, "tickets"),
            (DataStore::TicketArchives, "ticket_archives"),
            (DataStore::Safeword, "safeword"),
            (DataStore::Starboard, "starboard"),
            (DataStore::VoiceRooms, "voice_rooms"),
            (DataStore::Verification, "verification"),
            (DataStore::AuditLogQueue, "audit_log_queue"),
        ];
        assert_eq!(ALL_STORES.len(), expected.len());
        for (i, (s, code)) in expected.iter().enumerate() {
            assert_eq!(ALL_STORES[i], *s);
            assert_eq!(s.code(), *code);
        }
        // Exhaustive match: adding a variant breaks the build here until it is listed.
        for s in ALL_STORES {
            match s {
                DataStore::Activity
                | DataStore::Levels
                | DataStore::RoleMemory
                | DataStore::ModerationCases
                | DataStore::Tickets
                | DataStore::TicketArchives
                | DataStore::Safeword
                | DataStore::Starboard
                | DataStore::VoiceRooms
                | DataStore::Verification
                | DataStore::AuditLogQueue => {}
            }
        }
    }

    // ---- settings ----

    #[test]
    fn settings_defaults() {
        let s = settings(&[]).unwrap();
        assert_eq!(s.mode, Mode::Off);
        assert_eq!(s.reminder_days_before, 7);
        assert_eq!(s.export_max_rows_per_store, 100_000);
        assert_eq!(s.opt_out_default_scope, Scope::Both);
        assert_eq!(s.confirm_lifetime_minutes, 10);
        assert_eq!(s.confirm_max_failures, 5);
        assert_eq!(s.confirm_failure_window_minutes, 15);
        assert_eq!(s, DsrSettings::default());
        // blank takes the default
        assert_eq!(settings(&[(KEY_REMINDER_DAYS_BEFORE, "  ")]).unwrap(), s);
    }

    #[test]
    fn settings_mode_values() {
        assert_eq!(
            settings(&[(KEY_MODE, "shadow")]).unwrap().mode,
            Mode::Shadow
        );
        assert_eq!(settings(&[(KEY_MODE, "LIVE")]).unwrap().mode, Mode::Live);
        assert_eq!(settings(&[(KEY_MODE, "off")]).unwrap().mode, Mode::Off);
        assert_eq!(settings(&[(KEY_MODE, "yes")]).unwrap().mode, Mode::Off);
    }

    #[test]
    fn settings_bounds_table() {
        let cases: [(&str, &str, bool); 10] = [
            (KEY_REMINDER_DAYS_BEFORE, "0", false),
            (KEY_REMINDER_DAYS_BEFORE, "1", true),
            (KEY_REMINDER_DAYS_BEFORE, "27", true),
            (KEY_REMINDER_DAYS_BEFORE, "28", false),
            (KEY_EXPORT_MAX_ROWS, "99", false),
            (KEY_EXPORT_MAX_ROWS, "100", true),
            (KEY_EXPORT_MAX_ROWS, "10000000", true),
            (KEY_EXPORT_MAX_ROWS, "10000001", false),
            (KEY_REMINDER_DAYS_BEFORE, "-5", false),
            (KEY_REMINDER_DAYS_BEFORE, "abc", false),
        ];
        for (key, val, ok) in cases {
            let r = settings(&[(key, val)]);
            assert_eq!(r.is_ok(), ok, "{key}={val}");
            if let Err(e) = r {
                assert_eq!(e.key, key);
                assert!(e.to_string().contains(key));
            }
        }
    }

    #[test]
    fn settings_reminder_upper_bound_is_27() {
        let ok = settings(&[(KEY_REMINDER_DAYS_BEFORE, "27")]);
        assert_eq!(ok.unwrap().reminder_days_before, 27);
        let bad = settings(&[(KEY_REMINDER_DAYS_BEFORE, "28")]);
        assert_eq!(bad.unwrap_err().key, KEY_REMINDER_DAYS_BEFORE);
    }

    #[test]
    fn settings_reminder_ignores_a_retired_deadline() {
        let ok = settings(&[("DSR_DEADLINE_DAYS", "7"), (KEY_REMINDER_DAYS_BEFORE, "8")]);
        assert_eq!(ok.unwrap().reminder_days_before, 8);
    }

    #[test]
    fn settings_scope_values_and_bad_names_key() {
        for (v, want) in [
            ("stats", Scope::Stats),
            ("Levels", Scope::Levels),
            ("both", Scope::Both),
        ] {
            assert_eq!(
                settings(&[(KEY_OPT_OUT_SCOPE, v)])
                    .unwrap()
                    .opt_out_default_scope,
                want
            );
        }
        let e = settings(&[(KEY_OPT_OUT_SCOPE, "S3CR3T")]).unwrap_err();
        assert_eq!(e.key, KEY_OPT_OUT_SCOPE);
        assert!(!format!("{e} {e:?}").contains("S3CR3T"));
        let long = "9".repeat(10_000);
        let e = settings(&[(KEY_EXPORT_MAX_ROWS, long.as_str())]).unwrap_err();
        assert_eq!(e.key, KEY_EXPORT_MAX_ROWS);
        assert!(format!("{e}").len() < 200);
    }

    #[test]
    fn confirm_setting_bounds_reject_outside_the_inclusive_range() {
        let cases = [
            ("DSR_CONFIRM_LIFETIME_MINUTES", "1", false),
            ("DSR_CONFIRM_LIFETIME_MINUTES", "2", true),
            ("DSR_CONFIRM_LIFETIME_MINUTES", "60", true),
            ("DSR_CONFIRM_LIFETIME_MINUTES", "61", false),
            ("DSR_CONFIRM_MAX_FAILURES", "0", false),
            ("DSR_CONFIRM_MAX_FAILURES", "1", true),
            ("DSR_CONFIRM_MAX_FAILURES", "20", true),
            ("DSR_CONFIRM_MAX_FAILURES", "21", false),
            ("DSR_CONFIRM_FAILURE_WINDOW_MINUTES", "4", false),
            ("DSR_CONFIRM_FAILURE_WINDOW_MINUTES", "5", true),
            ("DSR_CONFIRM_FAILURE_WINDOW_MINUTES", "1440", true),
            ("DSR_CONFIRM_FAILURE_WINDOW_MINUTES", "1441", false),
            ("DSR_CONFIRM_LIFETIME_MINUTES", "abc", false),
        ];
        for (key, val, ok) in cases {
            let r = settings(&[(key, val)]);
            assert_eq!(r.is_ok(), ok, "{key}={val}");
            if let Err(e) = r {
                assert_eq!(e.key, key);
                assert!(!e.to_string().contains(val), "{key}");
            } else {
                let stored = r.unwrap();
                let got = match key {
                    KEY_CONFIRM_LIFETIME_MINUTES => u64::from(stored.confirm_lifetime_minutes),
                    KEY_CONFIRM_MAX_FAILURES => u64::from(stored.confirm_max_failures),
                    KEY_CONFIRM_FAILURE_WINDOW_MINUTES => {
                        u64::from(stored.confirm_failure_window_minutes)
                    }
                    _ => panic!("unexpected key"),
                };
                assert_eq!(got, val.parse::<u64>().unwrap(), "{key}");
            }
        }
    }

    #[test]
    fn confirm_attempt_accepts_the_exact_lifetime_second() {
        let s = DsrSettings::default();
        let issued = 1_700_000_000_i64;
        let exact = issued + i64::from(s.confirm_lifetime_minutes) * 60;
        assert_eq!(
            confirm_attempt(issued, exact, &[], &s),
            ConfirmAttempt::Accept
        );
        assert_eq!(
            confirm_attempt(issued, exact + 1, &[], &s),
            ConfirmAttempt::Expired
        );
        assert_eq!(
            confirm_attempt(issued, issued - 1, &[], &s),
            ConfirmAttempt::ClockFault
        );
    }

    #[test]
    fn confirm_attempt_blocks_at_the_failure_count_limit() {
        let s = DsrSettings::default();
        let now = 1_700_000_000_i64;
        let start = now - i64::from(s.confirm_failure_window_minutes) * 60;
        let five = [start, start, now, now, now];
        assert_eq!(
            confirm_attempt(now, now, &five, &s),
            ConfirmAttempt::TooManyFailures
        );
        let four_inside = [start - 1, start, now, now, now];
        assert_eq!(
            confirm_attempt(now, now, &four_inside, &s),
            ConfirmAttempt::Accept
        );
        assert_eq!(
            confirm_attempt(now, now, &[now + 1], &s),
            ConfirmAttempt::ClockFault
        );
    }

    // ---- transitions ----

    #[test]
    fn transition_table() {
        use Refusal::*;
        let o = owner();
        let verify = Event::Verify(o);
        let start = Event::Start(o);
        let complete = Event::Complete(o);
        let refuse = Event::Refuse(o);
        let now = 1_700_000_100;
        type Row = (State, [Result<State, Refusal>; 4]);
        let rows: [Row; 5] = [
            (
                State::Received,
                [
                    Ok(State::Verified),
                    Err(IllegalTransition),
                    Err(IllegalTransition),
                    Ok(State::Refused(StaffRefused)),
                ],
            ),
            (
                State::Verified,
                [
                    Err(IllegalTransition),
                    Ok(State::InProgress),
                    Err(IllegalTransition),
                    Ok(State::Refused(StaffRefused)),
                ],
            ),
            (
                State::InProgress,
                [
                    Err(IllegalTransition),
                    Err(IllegalTransition),
                    Ok(State::Completed),
                    Ok(State::Refused(StaffRefused)),
                ],
            ),
            (State::Completed, [Err(Terminal); 4]),
            (State::Refused(StaffRefused), [Err(Terminal); 4]),
        ];
        for (from, expect) in rows {
            for (i, ev) in [verify, start, complete, refuse].into_iter().enumerate() {
                for kind in [
                    RequestKind::Export,
                    RequestKind::Erasure,
                    RequestKind::OptOut,
                    RequestKind::OptIn,
                ] {
                    let got = advance(&req(kind, from), ev, now).map(|r| r.state);
                    assert_eq!(got, expect[i], "{:?} {} {:?}", from, i, kind);
                }
            }
        }
    }

    #[test]
    fn advance_keeps_other_fields() {
        let r = req(RequestKind::OptOut, State::Received);
        let n = advance(&r, Event::Verify(owner()), 1_700_000_001).unwrap();
        assert_eq!(
            (n.id, n.subject, n.kind, n.received_at),
            (7, 42, r.kind, r.received_at)
        );
    }

    #[test]
    fn advance_future_request_is_clock_refusal() {
        let r = req(RequestKind::OptOut, State::Received);
        let e = advance(&r, Event::Verify(owner()), 1_699_999_999).unwrap_err();
        assert_eq!(e, Refusal::Clock);
        assert!(advance(&r, Event::Verify(owner()), 1_700_000_000).is_ok());
    }

    // ---- authorisation ----

    #[test]
    fn open_authorisation_table() {
        use RequestKind::*;
        let now = 1_700_000_000;
        // (actor, subject, bot, kind, expected)
        type Case = (Actor, u64, bool, RequestKind, Result<(), Refusal>);
        let cases: Vec<Case> = vec![
            (owner(), 42, false, Erasure, Ok(())),
            (owner(), 42, false, Export, Ok(())),
            (owner(), 42, false, OptOut, Ok(())),
            (owner(), 42, false, OptIn, Ok(())),
            (owner(), 42, true, Export, Err(Refusal::BotSubject)),
            (member(42), 42, false, OptOut, Ok(())),
            (member(42), 42, false, OptIn, Ok(())),
            (member(42), 42, false, Export, Ok(())),
            (member(42), 42, false, Erasure, Ok(())),
            (member(43), 42, false, OptOut, Err(Refusal::NotAuthorized)),
            (member(43), 42, false, Export, Err(Refusal::NotAuthorized)),
            (member(43), 42, false, Erasure, Err(Refusal::NotAuthorized)),
            (member(42), 42, true, OptOut, Err(Refusal::BotSubject)),
            (unknown(42), 42, false, OptOut, Ok(())),
            (unknown(43), 42, false, OptOut, Err(Refusal::AuthUnknown)),
            (unknown(42), 42, false, Erasure, Err(Refusal::AuthUnknown)),
            (unknown(43), 42, false, Erasure, Err(Refusal::AuthUnknown)),
        ];
        for (i, (actor, subject, bot, kind, want)) in cases.into_iter().enumerate() {
            let got = open(9, subject, bot, actor, kind, now);
            match want {
                Ok(()) => {
                    let r = got.unwrap_or_else(|e| panic!("case {i}: {e}"));
                    assert_eq!(r.state, State::Received);
                    assert_eq!(
                        (r.id, r.subject, r.kind, r.received_at),
                        (9, subject, kind, now)
                    );
                }
                Err(e) => assert_eq!(got.unwrap_err(), e, "case {i}"),
            }
        }
    }

    #[test]
    fn member_opens_and_self_verifies_erasure_but_cannot_release_it() {
        let now = 1_700_000_000;
        let opened = open(9, 42, false, member(42), RequestKind::Erasure, now).unwrap();
        assert_eq!(opened.state, State::Received);
        let verified = advance(&opened, Event::Verify(member(42)), now).unwrap();
        assert_eq!(verified.state, State::Verified);
        assert_eq!(
            advance(&verified, Event::Start(member(42)), now).unwrap_err(),
            Refusal::NotAuthorized
        );
        let started = advance(&verified, Event::Start(owner()), now).unwrap();
        assert_eq!(
            advance(&started, Event::Complete(member(42)), now).unwrap_err(),
            Refusal::NotAuthorized
        );
        assert_eq!(
            open(9, 42, false, member(43), RequestKind::Erasure, now).unwrap_err(),
            Refusal::NotAuthorized
        );
        assert_eq!(
            advance(&opened, Event::Verify(member(43)), now).unwrap_err(),
            Refusal::NotAuthorized
        );
        assert_eq!(
            advance(&opened, Event::Verify(unknown(42)), now).unwrap_err(),
            Refusal::AuthUnknown
        );
        assert_eq!(
            open(9, 42, true, member(42), RequestKind::Erasure, now).unwrap_err(),
            Refusal::BotSubject
        );
    }

    #[test]
    fn advance_authorisation_table() {
        let now = 1_700_000_001;
        let r = req(RequestKind::OptOut, State::Received); // subject 42
        assert!(advance(&r, Event::Verify(member(42)), now).is_ok());
        assert_eq!(
            advance(&r, Event::Verify(member(43)), now).unwrap_err(),
            Refusal::NotAuthorized
        );
        assert_eq!(
            advance(&r, Event::Verify(unknown(43)), now).unwrap_err(),
            Refusal::AuthUnknown
        );
        // refusing a request is a staff action
        assert_eq!(
            advance(&r, Event::Refuse(member(42)), now).unwrap_err(),
            Refusal::NotAuthorized
        );
        // an erasure's later steps are owner-only too
        let v = req(RequestKind::Erasure, State::Verified);
        assert_eq!(
            advance(&v, Event::Start(member(42)), now).unwrap_err(),
            Refusal::NotAuthorized
        );
        assert!(advance(&v, Event::Start(owner()), now).is_ok());
    }

    // ---- deadline ----

    #[test]
    fn calendar_month_due_by_matches_the_contract_table() {
        // (receipt unix, months, due unix at 23:59:59 UTC)
        let cases = [
            (1_805_068_800, 1, 1_807_833_599), // 15 Mar 2027 -> 15 Apr 2027
            (1_801_267_200, 1, 1_803_859_199), // 30 Jan 2027 -> 28 Feb 2027
            (1_801_353_600, 1, 1_803_859_199), // 31 Jan 2027 -> 28 Feb 2027
            (1_832_889_600, 1, 1_835_481_599), // 31 Jan 2028 -> 29 Feb 2028
            (1_835_395_200, 1, 1_837_987_199), // 29 Feb 2028 -> 29 Mar 2028
            (1_806_451_200, 1, 1_809_129_599), // 31 Mar 2027 -> 30 Apr 2027
            (1_819_670_400, 1, 1_822_348_799), // 31 Aug 2027 -> 30 Sep 2027
            (1_830_211_200, 1, 1_832_975_999), // 31 Dec 2027 -> 31 Jan 2028
            (1_801_353_600, 3, 1_809_129_599), // 31 Jan + 3 months -> 30 Apr, not 28 Apr
            (1_801_396_800, 1, 1_803_859_199), // 31 Jan 2027 12:00 still ends 28 Feb
            (1_805_151_600, 1, 1_807_833_599), // 15 Mar 2027 23:00 still ends 15 Apr
        ];
        for (recv, months, due) in cases {
            assert_eq!(due_by(recv, months), due, "recv={recv} n={months}");
        }
    }

    #[test]
    fn exact_due_second_stays_reminder_due() {
        let s = DsrSettings::default();
        let r = Request {
            received_at: 1_805_068_800, // 15 Mar 2027 00:00:00 UTC
            ..req(RequestKind::Export, State::Received)
        };
        let due = 1_807_833_599_i64; // 15 Apr 2027 23:59:59 UTC
        let start = 1_807_142_400_i64; // 8 Apr 2027 00:00:00 UTC, seven days before
        assert_eq!(due_at(&r, &s), due);
        assert_eq!(status(&r, start - 1, &s), Timing::OnTrack);
        assert_eq!(status(&r, start, &s), Timing::ReminderDue);
        assert_eq!(status(&r, due, &s), Timing::ReminderDue);
        assert_eq!(status(&r, due + 1, &s), Timing::Overdue);
    }

    #[test]
    fn reminder_of_27_starts_after_a_january_31_receipt() {
        let s = settings(&[(KEY_REMINDER_DAYS_BEFORE, "27")]).unwrap();
        let r = Request {
            received_at: 1_801_439_999, // 31 Jan 2027 23:59:59 UTC
            ..req(RequestKind::Export, State::Received)
        };
        assert_eq!(due_at(&r, &s), 1_803_859_199); // 28 Feb 2027 23:59:59
        assert_eq!(status(&r, r.received_at, &s), Timing::OnTrack);
        assert_eq!(status(&r, 1_801_440_000, &s), Timing::ReminderDue); // 1 Feb 00:00
    }

    #[test]
    fn retired_deadline_days_does_not_move_the_due_date() {
        let plain = settings(&[]).unwrap();
        let old = settings(&[("DSR_DEADLINE_DAYS", "7")]).unwrap();
        assert_eq!(old, plain);
        let r = req(RequestKind::Export, State::Received);
        assert_eq!(due_at(&r, &old), due_at(&r, &plain));
    }

    #[test]
    fn reminder_days_above_27_are_rejected() {
        let bad = settings(&[(KEY_REMINDER_DAYS_BEFORE, "28")]);
        assert_eq!(bad.unwrap_err().key, KEY_REMINDER_DAYS_BEFORE);
        assert_eq!(
            settings(&[(KEY_REMINDER_DAYS_BEFORE, "27")])
                .unwrap()
                .reminder_days_before,
            27
        );
    }

    #[test]
    fn deadline_math_literal() {
        // 2023-11-14T22:13:20Z is due 2023-12-14T23:59:59Z.
        let s = DsrSettings::default();
        let r = req(RequestKind::Export, State::Received);
        let due = 1_702_598_399;
        assert_eq!(due_at(&r, &s), due);
        let table = [
            (1_699_999_999, Timing::Blocked(BlockReason::Clock)),
            (1_700_000_000, Timing::OnTrack),
            (1_701_907_199, Timing::OnTrack), // 1 s before 7 Dec 00:00
            (1_701_907_200, Timing::ReminderDue),
            (due, Timing::ReminderDue),
            (due + 1, Timing::Overdue),
        ];
        for (now, want) in table {
            assert_eq!(status(&r, now, &s), want, "now={now}");
        }
        let soon = settings(&[(KEY_REMINDER_DAYS_BEFORE, "1")]).unwrap();
        assert_eq!(due_at(&r, &soon), due);
        // 13 Dec 2023 00:00:00 is one day before the due date.
        assert_eq!(status(&r, 1_702_425_599, &soon), Timing::OnTrack);
        assert_eq!(status(&r, 1_702_425_600, &soon), Timing::ReminderDue);
    }

    #[test]
    fn completed_and_refused_are_never_overdue() {
        let s = DsrSettings::default();
        for st in [State::Completed, State::Refused(Refusal::StaffRefused)] {
            let r = req(RequestKind::Export, st);
            assert_eq!(status(&r, 1_800_000_000, &s), Timing::OnTrack);
            // a future received_at is still a clock block, never Overdue
            assert_eq!(
                status(&r, 1_600_000_000, &s),
                Timing::Blocked(BlockReason::Clock)
            );
        }
    }

    #[test]
    fn deadline_extremes_do_not_panic() {
        let s = DsrSettings::default();
        for received_at in [i64::MIN, i64::MIN + 1, -1, 0, i64::MAX - 1, i64::MAX] {
            for now in [i64::MIN, 0, i64::MAX] {
                let r = Request {
                    received_at,
                    ..req(RequestKind::Export, State::Received)
                };
                let _ = due_at(&r, &s);
                let _ = status(&r, now, &s);
                let _ = advance(&r, Event::Verify(owner()), now);
            }
        }
        let r = Request {
            received_at: i64::MAX,
            ..req(RequestKind::Export, State::Received)
        };
        assert_eq!(due_at(&r, &s), i64::MAX);
        assert_eq!(status(&r, i64::MAX, &s), Timing::ReminderDue);
    }

    // ---- export ----

    #[test]
    fn export_lists_every_store_with_counts_and_truncation() {
        let s = settings(&[(KEY_MODE, "live"), (KEY_EXPORT_MAX_ROWS, "100")]).unwrap();
        let facts = [
            StoreFacts::plain(DataStore::Activity, 100), // exactly the cap
            StoreFacts::plain(DataStore::Levels, 101),   // one over
            StoreFacts::plain(DataStore::Tickets, 0),
        ];
        let p = plan_export(42, &facts, &s);
        assert_eq!(p.disposition, Disposition::Live);
        assert_eq!(p.entries.len(), 11);
        let e = |i: usize| {
            (
                p.entries[i].store,
                p.entries[i].rows,
                p.entries[i].include,
                p.entries[i].status,
            )
        };
        assert_eq!(
            e(0),
            (DataStore::Activity, 100, true, ExportStatus::Complete)
        );
        assert_eq!(
            e(1),
            (DataStore::Levels, 101, true, ExportStatus::Truncated)
        );
        assert_eq!(e(4), (DataStore::Tickets, 0, true, ExportStatus::Complete));
        assert_eq!(
            e(2),
            (DataStore::RoleMemory, 0, false, ExportStatus::FactsMissing)
        );
        assert_eq!(p.truncated_count(), 1);
        for (i, s) in ALL_STORES.iter().enumerate() {
            assert_eq!(p.entries[i].store, *s);
        }
    }

    #[test]
    fn export_duplicate_facts_fail_closed() {
        let facts = [
            StoreFacts::plain(DataStore::Activity, 5),
            StoreFacts::plain(DataStore::Activity, 6),
        ];
        let p = plan_export(42, &facts, &live());
        assert_eq!(p.entries[0].status, ExportStatus::FactsMissing);
        assert!(!p.entries[0].include);
    }

    #[test]
    fn export_off_is_inert_and_shadow_not_applied() {
        let facts = [StoreFacts::plain(DataStore::Activity, 5)];
        let off = plan_export(42, &facts, &DsrSettings::default());
        assert_eq!(off.disposition, Disposition::Inert);
        assert!(off.entries.is_empty());
        assert!(!off.disposition.applies());
        let sh = plan_export(42, &facts, &settings(&[(KEY_MODE, "shadow")]).unwrap());
        assert_eq!(sh.disposition, Disposition::Shadow);
        assert_eq!(sh.entries.len(), 11);
        assert!(!sh.disposition.applies());
        assert!(live().mode == Mode::Live);
        assert!(plan_export(42, &facts, &live()).disposition.applies());
    }

    // ---- erasure matrix ----

    use RetainReason as R;
    use Step::{Anonymize as A, Delete as D};

    fn ret(r: RetainReason) -> Step {
        Step::Retain { reason: r }
    }

    fn all_facts(rows: u64, f: impl Fn(&mut StoreFacts)) -> Vec<StoreFacts> {
        ALL_STORES
            .iter()
            .map(|s| {
                let mut x = StoreFacts::plain(*s, rows);
                f(&mut x);
                x
            })
            .collect()
    }

    fn steps(p: &ErasurePlan) -> Vec<Step> {
        p.steps.iter().map(|(_, s)| *s).collect()
    }

    // Order: Activity, Levels, RoleMemory, ModerationCases, Tickets, TicketArchives,
    // Safeword, Starboard, VoiceRooms, Verification, AuditLogQueue.
    #[test]
    fn erasure_matrix() {
        let b = R::BanEvidence;
        let lh = ret(R::LegalHold);
        let cases: Vec<(&str, RequestKind, Vec<StoreFacts>, [Step; 11])> = vec![
            (
                "plain",
                RequestKind::Erasure,
                all_facts(5, |_| {}),
                [D, D, D, A, A, A, D, D, D, D, D],
            ),
            (
                "legal_hold",
                RequestKind::Erasure,
                all_facts(5, |f| f.legal_hold = true),
                [lh; 11],
            ),
            (
                "legal_hold_zero_rows",
                RequestKind::Erasure,
                all_facts(0, |f| f.legal_hold = true),
                [lh; 11],
            ),
            (
                "active_ban",
                RequestKind::Erasure,
                all_facts(5, |f| f.ban_active = true),
                [D, D, D, ret(b), ret(b), ret(b), D, D, D, ret(b), D],
            ),
            (
                "lifted_in_tail",
                RequestKind::Erasure,
                all_facts(5, |f| f.ban_lifted_within_tail = true),
                [D, D, D, ret(b), ret(b), ret(b), D, D, D, D, D],
            ),
            (
                "open_case",
                RequestKind::Erasure,
                all_facts(5, |f| f.open_moderation_case = true),
                [
                    D,
                    D,
                    D,
                    ret(R::OpenCase),
                    ret(R::OpenCase),
                    ret(R::OpenCase),
                    D,
                    D,
                    D,
                    D,
                    D,
                ],
            ),
            (
                "ban_and_open_case_prefers_ban_evidence",
                RequestKind::Erasure,
                all_facts(5, |f| {
                    f.ban_active = true;
                    f.open_moderation_case = true
                }),
                [D, D, D, ret(b), ret(b), ret(b), D, D, D, ret(b), D],
            ),
            (
                "ban_active_zero_rows_still_retained",
                RequestKind::Erasure,
                all_facts(0, |f| f.ban_active = true),
                [D, D, D, ret(b), ret(b), ret(b), D, D, D, ret(b), D],
            ),
            (
                "zero_rows_plain",
                RequestKind::Erasure,
                all_facts(0, |_| {}),
                [D; 11],
            ),
            (
                "hold_beats_ban",
                RequestKind::Erasure,
                all_facts(5, |f| {
                    f.legal_hold = true;
                    f.ban_active = true
                }),
                [lh; 11],
            ),
            (
                "opt_out_both",
                RequestKind::OptOut,
                all_facts(5, |_| {}),
                [
                    A,
                    A,
                    ret(R::OutOfScope),
                    ret(R::OutOfScope),
                    ret(R::OutOfScope),
                    ret(R::OutOfScope),
                    ret(R::OutOfScope),
                    ret(R::OutOfScope),
                    ret(R::OutOfScope),
                    ret(R::OutOfScope),
                    ret(R::OutOfScope),
                ],
            ),
            (
                "opt_out_legal_hold",
                RequestKind::OptOut,
                all_facts(5, |f| f.legal_hold = true),
                [lh; 11],
            ),
            (
                "export_never_erases",
                RequestKind::Export,
                all_facts(5, |_| {}),
                [ret(R::NotErasure); 11],
            ),
            (
                "opt_in_never_erases",
                RequestKind::OptIn,
                all_facts(5, |_| {}),
                [ret(R::NotErasure); 11],
            ),
            (
                "missing_facts",
                RequestKind::Erasure,
                vec![],
                [ret(R::FactsMissing); 11],
            ),
            (
                "missing_facts_opt_out",
                RequestKind::OptOut,
                vec![],
                [ret(R::FactsMissing); 11],
            ),
        ];
        for (name, kind, facts, want) in cases {
            let p = plan_erasure(42, kind, &facts, &live());
            assert_eq!(steps(&p), want.to_vec(), "{name}");
            for (i, s) in ALL_STORES.iter().enumerate() {
                assert_eq!(p.steps[i].0, *s, "{name}");
            }
            assert_eq!(p.record_opt_out, kind == RequestKind::OptOut, "{name}");
            assert_eq!(p.disposition, Disposition::Live);
        }
    }

    #[test]
    fn opt_out_scope_selects_stores() {
        let facts = all_facts(5, |_| {});
        let o = ret(R::OutOfScope);
        let mut want_stats = [o; 11];
        want_stats[0] = A;
        let mut want_levels = [o; 11];
        want_levels[1] = A;
        for (scope, want) in [("stats", want_stats), ("levels", want_levels)] {
            let s = settings(&[(KEY_MODE, "live"), (KEY_OPT_OUT_SCOPE, scope)]).unwrap();
            let p = plan_erasure(42, RequestKind::OptOut, &facts, &s);
            assert_eq!(steps(&p), want.to_vec(), "{scope}");
        }
        // zero rows: Delete no-op
        let z = plan_erasure(42, RequestKind::OptOut, &all_facts(0, |_| {}), &live());
        assert_eq!(z.steps[0].1, D);
        assert_eq!(z.steps[1].1, D);
    }

    #[test]
    fn partial_missing_and_duplicate_facts_fail_closed_per_store() {
        let mut facts = vec![
            StoreFacts::plain(DataStore::Activity, 5),
            StoreFacts::plain(DataStore::Levels, 5),
            StoreFacts::plain(DataStore::Levels, 9), // duplicate: ambiguous
        ];
        facts.push(StoreFacts::plain(DataStore::Starboard, 5));
        let p = plan_erasure(42, RequestKind::Erasure, &facts, &live());
        assert_eq!(p.steps[0].1, D);
        assert_eq!(p.steps[1].1, ret(R::FactsMissing));
        assert_eq!(p.steps[2].1, ret(R::FactsMissing));
        assert_eq!(p.steps[7].1, D);
    }

    #[test]
    fn erasure_off_inert_shadow_not_applied() {
        let facts = all_facts(5, |_| {});
        let off = plan_erasure(42, RequestKind::Erasure, &facts, &DsrSettings::default());
        assert_eq!(off.disposition, Disposition::Inert);
        assert!(off.steps.is_empty());
        let sh = settings(&[(KEY_MODE, "shadow")]).unwrap();
        let p = plan_erasure(42, RequestKind::Erasure, &facts, &sh);
        assert_eq!(p.disposition, Disposition::Shadow);
        assert!(!p.disposition.applies());
        assert_eq!(steps(&p), [D, D, D, A, A, A, D, D, D, D, D].to_vec());
    }

    #[test]
    fn plans_never_mention_the_opt_out_flag_as_a_store() {
        for s in ALL_STORES {
            assert!(!s.code().contains("opt"));
        }
    }

    // ---- opt-out state ----

    #[test]
    fn opt_out_state_table() {
        let none: Vec<OptOut> = vec![];
        assert!(!is_opted_out(&none, 42, Scope::Stats));
        assert!(leaderboard_visible(&none, 42));

        let r = apply_opt_out(&none, 42, Scope::Stats, RequestKind::OptOut);
        assert!(is_opted_out(&r, 42, Scope::Stats));
        assert!(!is_opted_out(&r, 42, Scope::Levels));
        assert!(!is_opted_out(&r, 42, Scope::Both));
        assert!(!is_opted_out(&r, 43, Scope::Stats));
        assert!(leaderboard_visible(&r, 42));

        let r = apply_opt_out(&r, 42, Scope::Levels, RequestKind::OptOut);
        assert_eq!(
            r,
            vec![OptOut {
                subject: 42,
                scope: Scope::Both
            }]
        );
        assert!(is_opted_out(&r, 42, Scope::Both));
        assert!(!leaderboard_visible(&r, 42));
        assert!(leaderboard_visible(&r, 43));

        let r = apply_opt_out(&r, 42, Scope::Stats, RequestKind::OptIn);
        assert_eq!(
            r,
            vec![OptOut {
                subject: 42,
                scope: Scope::Levels
            }]
        );
        assert!(!leaderboard_visible(&r, 42));

        // other kinds change nothing
        assert_eq!(apply_opt_out(&r, 42, Scope::Both, RequestKind::Erasure), r);
        assert_eq!(apply_opt_out(&r, 42, Scope::Both, RequestKind::Export), r);

        let r = apply_opt_out(&r, 42, Scope::Both, RequestKind::OptIn);
        assert!(r.is_empty());
        // opting in when never opted out is a no-op
        assert!(apply_opt_out(&r, 5, Scope::Both, RequestKind::OptIn).is_empty());
    }

    #[test]
    fn opt_out_state_is_sorted_deduped_and_union_of_duplicates() {
        let raw = [
            OptOut {
                subject: 9,
                scope: Scope::Stats,
            },
            OptOut {
                subject: 3,
                scope: Scope::Levels,
            },
            OptOut {
                subject: 9,
                scope: Scope::Levels,
            },
        ];
        assert!(is_opted_out(&raw, 9, Scope::Both)); // union of duplicate records
        let r = apply_opt_out(&raw, 5, Scope::Both, RequestKind::OptOut);
        assert_eq!(
            r,
            vec![
                OptOut {
                    subject: 3,
                    scope: Scope::Levels
                },
                OptOut {
                    subject: 5,
                    scope: Scope::Both
                },
                OptOut {
                    subject: 9,
                    scope: Scope::Both
                },
            ]
        );
    }

    // ---- sentinel: no ids / counts in Debug / Display ----

    #[test]
    fn no_ids_or_counts_in_debug_or_display() {
        let a = Actor {
            id: SENTINEL,
            is_owner: Tri::No,
        };
        let r = Request {
            id: SENTINEL,
            subject: SENTINEL,
            kind: RequestKind::Export,
            received_at: SENTINEL as i64,
            state: State::Received,
        };
        let mut f = StoreFacts::plain(DataStore::Activity, ROWS_SENTINEL);
        f.last_event_at = Some(SENTINEL as i64);
        let facts = [f];
        let ep = plan_export(SENTINEL, &facts, &live());
        let xp = plan_erasure(SENTINEL, RequestKind::Erasure, &facts, &live());
        let oo = OptOut {
            subject: SENTINEL,
            scope: Scope::Both,
        };
        let err = open(SENTINEL, SENTINEL, true, a, RequestKind::Export, 0).unwrap_err();
        let all = format!(
            "{a:?} {r:?} {f:?} {ep:?} {xp:?} {oo:?} {err} {err:?} {:?} {:?}",
            ep.entries[0],
            Event::Verify(a)
        );
        for needle in [SENTINEL.to_string(), ROWS_SENTINEL.to_string()] {
            assert!(!all.contains(&needle), "leak of {needle} in {all}");
        }
        assert!(all.contains("activity"));
    }

    // ---- seeded sweep ----

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn chance(&mut self, n: u64) -> bool {
            self.next().is_multiple_of(n)
        }
    }

    #[test]
    fn seeded_sweep_20000() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let kinds = [
            RequestKind::Export,
            RequestKind::Erasure,
            RequestKind::OptOut,
            RequestKind::OptIn,
        ];
        let extremes = [0u64, 1, 99, 100, 101, u64::MAX, 100_000, 100_001];
        for iter in 0..20_000u32 {
            let mut facts = Vec::new();
            for s in ALL_STORES {
                if rng.chance(6) {
                    continue; // missing
                }
                let n = if rng.chance(8) { 2 } else { 1 }; // sometimes duplicated
                for _ in 0..n {
                    facts.push(StoreFacts {
                        store: s,
                        legal_hold: rng.chance(3),
                        ban_active: rng.chance(3),
                        ban_lifted_within_tail: rng.chance(3),
                        open_moderation_case: rng.chance(3),
                        row_count: extremes[(rng.next() % extremes.len() as u64) as usize],
                        last_event_at: if rng.chance(2) {
                            Some(rng.next() as i64)
                        } else {
                            None
                        },
                    });
                }
            }
            let kind = kinds[(rng.next() % 4) as usize];
            let scope = [Scope::Stats, Scope::Levels, Scope::Both][(rng.next() % 3) as usize];
            let st = DsrSettings {
                mode: Mode::Live,
                opt_out_default_scope: scope,
                ..DsrSettings::default()
            };
            let p = plan_erasure(rng.next(), kind, &facts, &st);
            assert_eq!(p, plan_erasure(p.subject, kind, &facts, &st), "iter {iter}");
            assert_eq!(p.steps.len(), 11);
            let ex = plan_export(p.subject, &facts, &st);
            assert_eq!(ex, plan_export(p.subject, &facts, &st));
            assert_eq!(ex.entries.len(), 11);
            for (store, step) in &p.steps {
                let mine: Vec<&StoreFacts> = facts.iter().filter(|f| f.store == *store).collect();
                let destructive = matches!(step, Step::Delete | Step::Anonymize);
                if mine.len() != 1 {
                    assert_eq!(*step, ret(R::FactsMissing), "iter {iter}");
                    continue;
                }
                let f = mine[0];
                if f.legal_hold {
                    assert!(!destructive, "held store destroyed, iter {iter}");
                }
                if kind == RequestKind::Erasure
                    && !f.legal_hold
                    && f.ban_active
                    && matches!(
                        store,
                        DataStore::ModerationCases
                            | DataStore::TicketArchives
                            | DataStore::Verification
                    )
                {
                    assert_eq!(*step, ret(R::BanEvidence), "iter {iter}");
                }
                if matches!(kind, RequestKind::Export | RequestKind::OptIn) {
                    assert!(!destructive);
                }
            }
            // a subject with any held store never has any Delete/Anonymize on that store
            // (checked per store above); missing facts never delete:
            for (store, step) in &p.steps {
                if facts.iter().filter(|f| f.store == *store).count() != 1 {
                    assert!(!matches!(step, Step::Delete | Step::Anonymize));
                }
            }
        }
    }

    #[test]
    fn extreme_inputs_do_not_panic() {
        let facts = [StoreFacts {
            row_count: u64::MAX,
            last_event_at: Some(i64::MIN),
            ..StoreFacts::plain(DataStore::Activity, 0)
        }];
        let p = plan_export(u64::MAX, &facts, &live());
        assert_eq!(p.entries[0].status, ExportStatus::Truncated);
        let _ = plan_erasure(0, RequestKind::Erasure, &facts, &live());
        let big = "9".repeat(10_000);
        assert!(settings(&[(KEY_MODE, big.as_str())]).is_ok());
        let _ = open(u64::MAX, 0, false, owner(), RequestKind::Export, i64::MIN);
    }
}
