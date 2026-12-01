//! Pure ticket-retention policy for TR1 (`docs/verification/TICKET-RETENTION-POLICY.md`).
//!
//! Everything here is a pure function of plain data: no serenity type, no I/O, no clock
//! read, no environment read and no randomness. The caller passes `now` and the facts in.
//!
//! The module only decides WHAT IS DUE. It never deletes anything and it is not wired into
//! the bot yet.

use std::fmt;

pub use crate::settings::Mode;

/// Environment key holding the ticket-retention operating mode (`off`, `shadow`, `live`).
pub const KEY_MODE: &str = "TICKET_RET_MODE";
/// Environment key holding the age-verification clock in days (`1..=365`, default 30).
pub const KEY_AGE_DAYS: &str = "TICKET_RET_AGE_DAYS";
/// Environment key holding the general clock in days (`30..=3650`, default 365).
pub const KEY_GENERAL_DAYS: &str = "TICKET_RET_GENERAL_DAYS";
/// Environment key holding the moderation clock in years (`1..=10`, default 3).
pub const KEY_MODERATION_YEARS: &str = "TICKET_RET_MODERATION_YEARS";
/// Environment key holding the moderation cap in years (`1..=15`, default 5).
pub const KEY_MODERATION_CAP_YEARS: &str = "TICKET_RET_MODERATION_CAP_YEARS";
/// Environment key holding the ban tail in years (`1..=15`, default 5).
pub const KEY_BAN_TAIL_YEARS: &str = "TICKET_RET_BAN_TAIL_YEARS";
/// Environment key holding the sensitive clock in days (`7..=730`, default 90).
pub const KEY_SENSITIVE_DAYS: &str = "TICKET_RET_SENSITIVE_DAYS";
/// Environment key holding the tiering clock in days (`0` or `30..=3650`, default 730).
pub const KEY_TIER_DAYS: &str = "TICKET_RET_TIER_DAYS";

/// Default age-verification clock in days.
pub const DEFAULT_AGE_DAYS: u32 = 30;
/// Smallest accepted age-verification clock in days.
pub const MIN_AGE_DAYS: u32 = 1;
/// Largest accepted age-verification clock in days.
pub const MAX_AGE_DAYS: u32 = 365;

/// Default general clock in days.
pub const DEFAULT_GENERAL_DAYS: u32 = 365;
/// Smallest accepted general clock in days.
pub const MIN_GENERAL_DAYS: u32 = 30;
/// Largest accepted general clock in days.
pub const MAX_GENERAL_DAYS: u32 = 3650;

/// Default moderation clock in years.
pub const DEFAULT_MODERATION_YEARS: u32 = 3;
/// Smallest accepted moderation clock in years.
pub const MIN_MODERATION_YEARS: u32 = 1;
/// Largest accepted moderation clock in years.
pub const MAX_MODERATION_YEARS: u32 = 10;

/// Default moderation cap in years.
pub const DEFAULT_MODERATION_CAP_YEARS: u32 = 5;
/// Smallest accepted moderation cap in years.
pub const MIN_MODERATION_CAP_YEARS: u32 = 1;
/// Largest accepted moderation cap in years.
pub const MAX_MODERATION_CAP_YEARS: u32 = 15;

/// Default ban tail in years.
pub const DEFAULT_BAN_TAIL_YEARS: u32 = 5;
/// Smallest accepted ban tail in years.
pub const MIN_BAN_TAIL_YEARS: u32 = 1;
/// Largest accepted ban tail in years.
pub const MAX_BAN_TAIL_YEARS: u32 = 15;

/// Default sensitive clock in days.
pub const DEFAULT_SENSITIVE_DAYS: u32 = 90;
/// Smallest accepted sensitive clock in days.
pub const MIN_SENSITIVE_DAYS: u32 = 7;
/// Largest accepted sensitive clock in days.
pub const MAX_SENSITIVE_DAYS: u32 = 730;

/// Default tiering clock in days.
pub const DEFAULT_TIER_DAYS: u32 = 730;
/// Smallest accepted tiering clock in days (`0` turns tiering off).
pub const MIN_TIER_DAYS: u32 = 30;
/// Largest accepted tiering clock in days.
pub const MAX_TIER_DAYS: u32 = 3650;

/// Seconds in one day.
pub const SECONDS_PER_DAY: i64 = 86_400;
/// Days in the fixed year used for year arithmetic (a year is always 365 days).
pub const DAYS_PER_YEAR: i64 = 365;

/// Largest number of rows a due list may contain.
pub const MAX_DUE_ROWS: usize = 1_000;

// ---------------------------------------------------------------------------
// 1. Category
// ---------------------------------------------------------------------------

/// Retention category of a ticket, chosen when the ticket closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Category {
    /// Age-verification ticket: short clock, holds nothing of value.
    AgeVerification,
    /// General support or question ticket.
    General,
    /// Moderation ticket: warning, mute, timeout or kick.
    Moderation,
    /// Ticket linked to a ban (including the ban appeal).
    BanLinked,
    /// Minor or otherwise sensitive content.
    Sensitive,
}

impl Category {
    /// Stable machine-readable code. Never carries a name, an id or message text.
    pub fn code(self) -> &'static str {
        match self {
            Category::AgeVerification => "age_verification",
            Category::General => "general",
            Category::Moderation => "moderation",
            Category::BanLinked => "ban_linked",
            Category::Sensitive => "sensitive",
        }
    }

    /// Every category, in code order.
    pub const ALL: [Category; 5] = [
        Category::AgeVerification,
        Category::General,
        Category::Moderation,
        Category::BanLinked,
        Category::Sensitive,
    ];
}

// ---------------------------------------------------------------------------
// 2. Settings
// ---------------------------------------------------------------------------

/// Stable reason codes for a refused ticket-retention setting.
///
/// Never carries the offending value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsErrorKind {
    /// The value is not a plain decimal number, or not one of the accepted mode words.
    Malformed,
    /// The value is a number outside the accepted range for its key.
    OutOfRange,
    /// The moderation cap is smaller than the moderation clock.
    Inconsistent,
}

impl SettingsErrorKind {
    /// Stable machine-readable code; never contains a value.
    pub fn code(self) -> &'static str {
        match self {
            SettingsErrorKind::Malformed => "malformed",
            SettingsErrorKind::OutOfRange => "out_of_range",
            SettingsErrorKind::Inconsistent => "inconsistent",
        }
    }
}

/// A refused ticket-retention setting. Names the key and a stable kind, never the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsError {
    /// The configuration key that failed validation.
    pub key: &'static str,
    /// The stable failure kind.
    pub kind: SettingsErrorKind,
}

impl SettingsError {
    /// Returns the configuration key that was refused.
    pub fn key(&self) -> &'static str {
        self.key
    }

    /// Returns the stable failure kind.
    pub fn kind(&self) -> SettingsErrorKind {
        self.kind
    }

    /// Returns the stable machine code.
    pub fn code(&self) -> &'static str {
        self.kind.code()
    }
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ticket retention setting {} refused: {}",
            self.key,
            self.kind.code()
        )
    }
}

impl std::error::Error for SettingsError {}

/// Validated ticket-retention settings.
///
/// `Debug` prints every field: no id, name or message text is kept here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionSettings {
    /// Operating mode (`Off`, `Shadow`, `Live`).
    pub mode: Mode,
    /// Age-verification clock in days (`1..=365`).
    pub age_days: u32,
    /// General clock in days (`30..=3650`).
    pub general_days: u32,
    /// Moderation clock in years (`1..=10`).
    pub moderation_years: u32,
    /// Moderation cap in years (`1..=15`, never below `moderation_years`).
    pub moderation_cap_years: u32,
    /// Ban tail in years (`1..=15`).
    pub ban_tail_years: u32,
    /// Sensitive clock in days (`7..=730`).
    pub sensitive_days: u32,
    /// Tiering clock in days (`0` turns tiering off, otherwise `30..=3650`).
    pub tier_days: u32,
}

impl RetentionSettings {
    /// The documented defaults: everything off, with the owner's default clocks.
    pub const fn defaults() -> Self {
        Self {
            mode: Mode::Off,
            age_days: DEFAULT_AGE_DAYS,
            general_days: DEFAULT_GENERAL_DAYS,
            moderation_years: DEFAULT_MODERATION_YEARS,
            moderation_cap_years: DEFAULT_MODERATION_CAP_YEARS,
            ban_tail_years: DEFAULT_BAN_TAIL_YEARS,
            sensitive_days: DEFAULT_SENSITIVE_DAYS,
            tier_days: DEFAULT_TIER_DAYS,
        }
    }

    /// Parses ticket-retention settings from an injected key-lookup closure.
    ///
    /// An unset or blank key takes its default. A malformed value, a value outside the
    /// accepted range, or a moderation cap below the moderation clock is refused with a
    /// [`SettingsError`] that names the key only.
    pub fn parse(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, SettingsError> {
        let mode = read_mode(&lookup)?;
        let age_days = read_bounded(
            &lookup,
            KEY_AGE_DAYS,
            DEFAULT_AGE_DAYS,
            MIN_AGE_DAYS,
            MAX_AGE_DAYS,
        )?;
        let general_days = read_bounded(
            &lookup,
            KEY_GENERAL_DAYS,
            DEFAULT_GENERAL_DAYS,
            MIN_GENERAL_DAYS,
            MAX_GENERAL_DAYS,
        )?;
        let moderation_years = read_bounded(
            &lookup,
            KEY_MODERATION_YEARS,
            DEFAULT_MODERATION_YEARS,
            MIN_MODERATION_YEARS,
            MAX_MODERATION_YEARS,
        )?;
        let moderation_cap_years = read_bounded(
            &lookup,
            KEY_MODERATION_CAP_YEARS,
            DEFAULT_MODERATION_CAP_YEARS,
            MIN_MODERATION_CAP_YEARS,
            MAX_MODERATION_CAP_YEARS,
        )?;
        let ban_tail_years = read_bounded(
            &lookup,
            KEY_BAN_TAIL_YEARS,
            DEFAULT_BAN_TAIL_YEARS,
            MIN_BAN_TAIL_YEARS,
            MAX_BAN_TAIL_YEARS,
        )?;
        let sensitive_days = read_bounded(
            &lookup,
            KEY_SENSITIVE_DAYS,
            DEFAULT_SENSITIVE_DAYS,
            MIN_SENSITIVE_DAYS,
            MAX_SENSITIVE_DAYS,
        )?;
        let tier_days = read_tier_days(&lookup)?;
        if moderation_cap_years < moderation_years {
            return Err(SettingsError {
                key: KEY_MODERATION_CAP_YEARS,
                kind: SettingsErrorKind::Inconsistent,
            });
        }
        Ok(Self {
            mode,
            age_days,
            general_days,
            moderation_years,
            moderation_cap_years,
            ban_tail_years,
            sensitive_days,
            tier_days,
        })
    }

    /// The operating mode.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// True when tiering is switched on (`tier_days` above zero).
    pub fn tiering_enabled(&self) -> bool {
        self.tier_days > 0
    }
}

/// Reads the operating mode. Unset or blank is `Off`; anything unrecognised is refused.
fn read_mode(lookup: &impl Fn(&str) -> Option<String>) -> Result<Mode, SettingsError> {
    let Some(raw) = lookup(KEY_MODE) else {
        return Ok(Mode::Off);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Mode::Off);
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "off" => Ok(Mode::Off),
        "shadow" => Ok(Mode::Shadow),
        "live" => Ok(Mode::Live),
        _ => Err(SettingsError {
            key: KEY_MODE,
            kind: SettingsErrorKind::Malformed,
        }),
    }
}

/// Reads one optional decimal number. Unset or blank is `None`.
///
/// A value that is not a plain decimal number is `Malformed`; a plain number that is too
/// large for the accepted range is `OutOfRange`.
fn read_number(
    lookup: &impl Fn(&str) -> Option<String>,
    key: &'static str,
) -> Result<Option<u32>, SettingsError> {
    let Some(raw) = lookup(key) else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(SettingsError {
            key,
            kind: SettingsErrorKind::Malformed,
        });
    }
    let value = trimmed.parse::<u64>().map_err(|_| SettingsError {
        key,
        kind: SettingsErrorKind::OutOfRange,
    })?;
    let value = u32::try_from(value).map_err(|_| SettingsError {
        key,
        kind: SettingsErrorKind::OutOfRange,
    })?;
    Ok(Some(value))
}

/// Reads one optional decimal number and enforces its inclusive range.
fn read_bounded(
    lookup: &impl Fn(&str) -> Option<String>,
    key: &'static str,
    default: u32,
    min: u32,
    max: u32,
) -> Result<u32, SettingsError> {
    let Some(value) = read_number(lookup, key)? else {
        return Ok(default);
    };
    if !(min..=max).contains(&value) {
        return Err(SettingsError {
            key,
            kind: SettingsErrorKind::OutOfRange,
        });
    }
    Ok(value)
}

/// Reads the tiering clock: `0` switches tiering off, otherwise `30..=3650`.
fn read_tier_days(lookup: &impl Fn(&str) -> Option<String>) -> Result<u32, SettingsError> {
    let Some(value) = read_number(lookup, KEY_TIER_DAYS)? else {
        return Ok(DEFAULT_TIER_DAYS);
    };
    if value == 0 {
        return Ok(0);
    }
    if !(MIN_TIER_DAYS..=MAX_TIER_DAYS).contains(&value) {
        return Err(SettingsError {
            key: KEY_TIER_DAYS,
            kind: SettingsErrorKind::OutOfRange,
        });
    }
    Ok(value)
}

// ---------------------------------------------------------------------------
// 3. Input facts
// ---------------------------------------------------------------------------

/// The facts about one ticket that the retention schedule needs.
///
/// `Debug` never prints the ticket id or the member id.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TicketFacts {
    /// Id of the ticket (used for ordering and for the caller to act on).
    pub id: u64,
    /// Id of the member the ticket belongs to.
    pub member: u64,
    /// The category chosen when the ticket closes.
    pub category: Category,
    /// Unix seconds at which the ticket was closed.
    pub closed_at: i64,
    /// True while the owner holds this ticket's deletion.
    pub legal_hold: bool,
    /// True when the ticket ended in a ban case.
    pub became_ban_case: bool,
    /// True when the ticket ended in a moderation case.
    pub became_moderation_case: bool,
}

impl fmt::Debug for TicketFacts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TicketFacts")
            .field("category", &self.category.code())
            .field("closed_at", &self.closed_at)
            .field("legal_hold", &self.legal_hold)
            .field("became_ban_case", &self.became_ban_case)
            .field("became_moderation_case", &self.became_moderation_case)
            .finish()
    }
}

/// The member history the retention schedule needs. Supplied by the runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberHistory {
    /// Unix seconds of the member's last sanction, if any.
    pub last_sanction_at: Option<i64>,
    /// Unix seconds of the member's last event, if any.
    pub last_event_at: Option<i64>,
    /// True while the member's ban is active.
    pub ban_active: bool,
    /// Unix seconds at which the member's ban was lifted, if it was.
    pub ban_lifted_at: Option<i64>,
}

// ---------------------------------------------------------------------------
// 4. Verdict
// ---------------------------------------------------------------------------

/// Stable reason why a ticket is kept instead of being due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepReason {
    /// The retention clock has not run out yet.
    NotDueYet,
    /// The member's ban is active, so nothing is due for that member.
    BanActive,
}

impl KeepReason {
    /// Stable machine-readable code; never contains a value.
    pub fn code(self) -> &'static str {
        match self {
            KeepReason::NotDueYet => "not_due_yet",
            KeepReason::BanActive => "ban_active",
        }
    }
}

/// Stable reason why a decision was blocked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockedCode {
    /// A timestamp lies in the future relative to `now`.
    Clock,
    /// Required member history is missing.
    HistoryMissing,
}

impl BlockedCode {
    /// Stable machine-readable code; never contains a value.
    pub fn code(self) -> &'static str {
        match self {
            BlockedCode::Clock => "clock",
            BlockedCode::HistoryMissing => "history_missing",
        }
    }
}

/// The pure decision for one ticket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Keep the ticket; the reason says why.
    Keep { reason: KeepReason },
    /// Keep the ticket but reduce the transcript to the summary and key evidence.
    ReduceToSummary,
    /// The ticket is due; `expires_at` is the Unix second it expired at.
    Due { expires_at: i64 },
    /// The owner holds this ticket: it is never due.
    Held,
    /// No decision could be made; the code says why.
    Blocked { code: BlockedCode },
}

impl Verdict {
    /// Stable machine-readable code of the verdict kind.
    pub fn code(self) -> &'static str {
        match self {
            Verdict::Keep { .. } => "keep",
            Verdict::ReduceToSummary => "reduce_to_summary",
            Verdict::Due { .. } => "due",
            Verdict::Held => "held",
            Verdict::Blocked { .. } => "blocked",
        }
    }

    /// The Unix second the ticket expires at, when it is due.
    pub fn expires_at(self) -> Option<i64> {
        match self {
            Verdict::Due { expires_at } => Some(expires_at),
            _ => None,
        }
    }
}

impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Verdict::Keep { reason } => write!(f, "keep:{}", reason.code()),
            Verdict::ReduceToSummary => f.write_str("reduce_to_summary"),
            Verdict::Due { .. } => f.write_str("due"),
            Verdict::Held => f.write_str("held"),
            Verdict::Blocked { code } => write!(f, "blocked:{}", code.code()),
        }
    }
}

// ---------------------------------------------------------------------------
// 5. The decision
// ---------------------------------------------------------------------------

/// The category whose clock actually applies to a ticket.
///
/// A ticket that ended in a ban case follows the ban clock, a ticket that ended in a
/// moderation case follows the moderation clock. A ban-linked ticket is never moved to
/// a shorter clock: the ban appeal evidence stays under the ban tail.
pub fn effective_category(facts: &TicketFacts) -> Category {
    if facts.category == Category::BanLinked {
        return Category::BanLinked;
    }
    if facts.became_ban_case {
        return Category::BanLinked;
    }
    if facts.became_moderation_case {
        return Category::Moderation;
    }
    facts.category
}

/// Decides what happens to one ticket at `now`.
///
/// The decision is total and deterministic: it never panics, never reads the clock and
/// never deletes anything. A ticket with doubtful data is blocked, never due.
///
/// The order of the checks is fixed:
/// 1. a legal hold is `Held`;
/// 2. an active ban keeps every ticket of that member, and a ticket that is
///    older than the tiering clock is reduced to its summary;
/// 3. a timestamp in the future relative to `now` is `Blocked(clock)`;
/// 4. member history the effective clock needs and does not have, or history
///    that is not credible, is `Blocked(history_missing)`;
/// 5. the clock of the effective category decides `Due` or `Keep`;
/// 6. a kept ticket past the tiering clock becomes `ReduceToSummary`.
pub fn decide(
    facts: &TicketFacts,
    history: &MemberHistory,
    now: i64,
    settings: &RetentionSettings,
) -> Verdict {
    if facts.legal_hold {
        return Verdict::Held;
    }
    if history.ban_active {
        // An active ban keeps the ticket, but it does not keep the full
        // transcript for ever: past the tiering clock it is reduced.
        if ban_tier_applies(facts.closed_at, now, settings) {
            return Verdict::ReduceToSummary;
        }
        return Verdict::Keep {
            reason: KeepReason::BanActive,
        };
    }
    if clock_regression(facts, history, now) {
        return Verdict::Blocked {
            code: BlockedCode::Clock,
        };
    }
    let category = effective_category(facts);
    let expires_at = match category {
        Category::AgeVerification => add_days(facts.closed_at, settings.age_days),
        Category::General => add_days(facts.closed_at, settings.general_days),
        Category::Sensitive => add_days(facts.closed_at, settings.sensitive_days),
        Category::Moderation => {
            let Some(sanction) = history.last_sanction_at else {
                return Verdict::Blocked {
                    code: BlockedCode::HistoryMissing,
                };
            };
            let Some(event) = history.last_event_at else {
                return Verdict::Blocked {
                    code: BlockedCode::HistoryMissing,
                };
            };
            // A sanction is itself an event, so the last event of a member can
            // never be older than the last sanction. History that says
            // otherwise is not credible and is never due.
            if event < sanction {
                return Verdict::Blocked {
                    code: BlockedCode::HistoryMissing,
                };
            }
            // Three years after the member's last sanction, never later than the cap
            // after the member's last event, never earlier than the general clock of
            // this ticket's own close.
            let sanction_clock = add_years(sanction, settings.moderation_years);
            let cap_clock = add_years(event, settings.moderation_cap_years);
            let general_floor = add_days(facts.closed_at, settings.general_days);
            sanction_clock.min(cap_clock).max(general_floor)
        }
        Category::BanLinked => {
            let Some(lifted) = history.ban_lifted_at else {
                return Verdict::Blocked {
                    code: BlockedCode::HistoryMissing,
                };
            };
            add_years(lifted, settings.ban_tail_years)
        }
    };
    if now > expires_at {
        return Verdict::Due { expires_at };
    }
    if tier_applies(facts.closed_at, now, settings) {
        return Verdict::ReduceToSummary;
    }
    Verdict::Keep {
        reason: KeepReason::NotDueYet,
    }
}

/// True when any timestamp the decision reads lies in the future relative to `now`.
///
/// A timestamp in the future means the data is doubtful, so the ticket is never due.
fn clock_regression(facts: &TicketFacts, history: &MemberHistory, now: i64) -> bool {
    facts.closed_at > now
        || history.last_sanction_at.is_some_and(|at| at > now)
        || history.last_event_at.is_some_and(|at| at > now)
        || history.ban_lifted_at.is_some_and(|at| at > now)
}

/// True when the tiering clock has run out since the ticket was closed.
fn tier_applies(closed_at: i64, now: i64, settings: &RetentionSettings) -> bool {
    if !settings.tiering_enabled() {
        return false;
    }
    let elapsed = now.saturating_sub(closed_at);
    elapsed >= i64::from(settings.tier_days).saturating_mul(SECONDS_PER_DAY)
}

/// True when a ticket under an active ban is older than the tiering clock.
///
/// The reduction starts one second after the tiering clock, so a ticket that is
/// exactly `tier_days` old is still kept whole.
fn ban_tier_applies(closed_at: i64, now: i64, settings: &RetentionSettings) -> bool {
    if !settings.tiering_enabled() {
        return false;
    }
    let elapsed = now.saturating_sub(closed_at);
    elapsed > i64::from(settings.tier_days).saturating_mul(SECONDS_PER_DAY)
}

/// Adds whole days with saturating arithmetic (never panics, never wraps).
fn add_days(timestamp: i64, days: u32) -> i64 {
    let seconds = i64::from(days).saturating_mul(SECONDS_PER_DAY);
    timestamp.saturating_add(seconds)
}

/// Adds whole years with saturating arithmetic. A year is always [`DAYS_PER_YEAR`] days.
fn add_years(timestamp: i64, years: u32) -> i64 {
    let days = i64::from(years).saturating_mul(DAYS_PER_YEAR);
    let seconds = days.saturating_mul(SECONDS_PER_DAY);
    timestamp.saturating_add(seconds)
}

// ---------------------------------------------------------------------------
// 6. The due list
// ---------------------------------------------------------------------------

/// One ticket that the schedule marks as due.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct DueEntry {
    /// Id of the ticket that is due.
    pub ticket_id: u64,
    /// The category whose clock applied.
    pub category: Category,
    /// The Unix second the ticket expired at.
    pub expires_at: i64,
}

impl fmt::Debug for DueEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DueEntry")
            .field("category", &self.category.code())
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// How many due tickets each category contributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CategoryCounts {
    /// Due age-verification tickets.
    pub age_verification: u32,
    /// Due general tickets.
    pub general: u32,
    /// Due moderation tickets.
    pub moderation: u32,
    /// Due ban-linked tickets.
    pub ban_linked: u32,
    /// Due sensitive tickets.
    pub sensitive: u32,
}

impl CategoryCounts {
    /// The count for one category.
    pub fn get(&self, category: Category) -> u32 {
        match category {
            Category::AgeVerification => self.age_verification,
            Category::General => self.general,
            Category::Moderation => self.moderation,
            Category::BanLinked => self.ban_linked,
            Category::Sensitive => self.sensitive,
        }
    }

    /// The total number of counted tickets.
    pub fn total(&self) -> u32 {
        self.age_verification + self.general + self.moderation + self.ban_linked + self.sensitive
    }

    /// Adds one ticket to its category count.
    fn add(&mut self, category: Category) {
        match category {
            Category::AgeVerification => self.age_verification += 1,
            Category::General => self.general += 1,
            Category::Moderation => self.moderation += 1,
            Category::BanLinked => self.ban_linked += 1,
            Category::Sensitive => self.sensitive += 1,
        }
    }
}

/// The tickets the schedule marks as due, in the order the runtime should act on them.
#[derive(Clone, PartialEq, Eq)]
pub struct DueList {
    mode: Mode,
    entries: Vec<DueEntry>,
    counts: CategoryCounts,
    total_due: usize,
    truncated: bool,
}

impl DueList {
    /// An empty list for the given mode.
    fn empty(mode: Mode) -> Self {
        Self {
            mode,
            entries: Vec::new(),
            counts: CategoryCounts::default(),
            total_due: 0,
            truncated: false,
        }
    }

    /// The mode the list was built in.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// True when the list was built in shadow mode: the same rows, but nothing may act.
    pub fn is_shadow(&self) -> bool {
        self.mode == Mode::Shadow
    }

    /// The due tickets, sorted by expiry and then by ticket id.
    pub fn entries(&self) -> &[DueEntry] {
        &self.entries
    }

    /// The per-category counts of the rows in this list.
    pub fn counts(&self) -> &CategoryCounts {
        &self.counts
    }

    /// How many tickets were due in total, including rows dropped by the bound.
    pub fn total_due(&self) -> usize {
        self.total_due
    }

    /// True when rows were dropped because the list reached [`MAX_DUE_ROWS`].
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// The number of rows in this list.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when the list holds no rows.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl fmt::Debug for DueList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DueList")
            .field("mode", &mode_code(self.mode))
            .field("entries", &self.entries.len())
            .field("total_due", &self.total_due)
            .field("truncated", &self.truncated)
            .field("counts", &self.counts)
            .finish()
    }
}

impl fmt::Display for DueList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ticket retention due list: mode={} entries={} total_due={} truncated={} \
             age_verification={} general={} moderation={} ban_linked={} sensitive={}",
            mode_code(self.mode),
            self.entries.len(),
            self.total_due,
            self.truncated,
            self.counts.age_verification,
            self.counts.general,
            self.counts.moderation,
            self.counts.ban_linked,
            self.counts.sensitive,
        )
    }
}

/// The stable code of an operating mode.
fn mode_code(mode: Mode) -> &'static str {
    match mode {
        Mode::Off => "off",
        Mode::Shadow => "shadow",
        Mode::Live => "live",
    }
}

/// Builds the due list for a set of tickets at `now`.
///
/// The rows are sorted by expiry and then by ticket id, and the list is bounded by
/// [`MAX_DUE_ROWS`]. In `Off` mode the list is empty; in `Shadow` mode it holds the same
/// rows as `Live` mode but is marked as shadow, so the runtime reports without acting.
///
/// The per-category counts describe the rows the list carries; [`DueList::total_due`]
/// reports how many tickets were due in total, including rows the bound dropped.
pub fn due_list(
    items: &[(TicketFacts, MemberHistory)],
    now: i64,
    settings: &RetentionSettings,
) -> DueList {
    if settings.mode == Mode::Off {
        return DueList::empty(Mode::Off);
    }
    let mut due: Vec<DueEntry> = Vec::new();
    for (facts, history) in items {
        if let Verdict::Due { expires_at } = decide(facts, history, now, settings) {
            due.push(DueEntry {
                ticket_id: facts.id,
                category: effective_category(facts),
                expires_at,
            });
        }
    }
    due.sort_by_key(|entry| (entry.expires_at, entry.ticket_id));
    let total_due = due.len();
    let truncated = total_due > MAX_DUE_ROWS;
    due.truncate(MAX_DUE_ROWS);
    let mut counts = CategoryCounts::default();
    for entry in &due {
        counts.add(entry.category);
    }
    DueList {
        mode: settings.mode,
        entries: due,
        counts,
        total_due,
        truncated,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixed base instant: 2023-11-14T22:13:20Z.
    const T0: i64 = 1_700_000_000;
    /// T0 + 30 days (age-verification clock, default).
    const T0_AGE: i64 = 1_702_592_000;
    /// T0 + 90 days (sensitive clock, default).
    const T0_SENSITIVE: i64 = 1_707_776_000;
    /// T0 + 365 days (general clock and one year, default).
    const T0_YEAR: i64 = 1_731_536_000;
    /// T0 + 730 days (tiering clock and two years, default).
    const T0_TIER: i64 = 1_763_072_000;
    /// T0 + 2 years.
    const T0_Y2: i64 = 1_763_072_000;
    /// T0 + 3 years (moderation clock, default).
    const T0_Y3: i64 = 1_794_608_000;
    /// T0 + 5 years (ban tail and moderation cap, default).
    const T0_Y5: i64 = 1_857_680_000;
    /// T0 - 1 year.
    const T0_MINUS_Y1: i64 = 1_668_464_000;
    /// T0 - 3 years.
    const T0_MINUS_Y3: i64 = 1_605_392_000;
    /// T0 - 5 years.
    const T0_MINUS_Y5: i64 = 1_542_320_000;

    /// Synthetic ticket id used in the tests.
    const TICKET_ID: u64 = 4_242_424_242;
    /// Synthetic member id used in the tests.
    const MEMBER_ID: u64 = 5_353_535_353;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key: &str| owned.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    fn settings() -> RetentionSettings {
        RetentionSettings {
            mode: Mode::Live,
            ..RetentionSettings::defaults()
        }
    }

    fn facts(category: Category) -> TicketFacts {
        TicketFacts {
            id: TICKET_ID,
            member: MEMBER_ID,
            category,
            closed_at: T0,
            legal_hold: false,
            became_ban_case: false,
            became_moderation_case: false,
        }
    }

    fn history() -> MemberHistory {
        MemberHistory {
            last_sanction_at: None,
            last_event_at: None,
            ban_active: false,
            ban_lifted_at: None,
        }
    }

    // =======================================================================
    // 1. Settings
    // =======================================================================

    #[test]
    fn settings_defaults_when_every_key_is_unset() {
        let s = RetentionSettings::parse(env(&[])).expect("defaults must parse");
        assert_eq!(s.mode(), Mode::Off);
        assert_eq!(s.age_days, 30);
        assert_eq!(s.general_days, 365);
        assert_eq!(s.moderation_years, 3);
        assert_eq!(s.moderation_cap_years, 5);
        assert_eq!(s.ban_tail_years, 5);
        assert_eq!(s.sensitive_days, 90);
        assert_eq!(s.tier_days, 730);
        assert!(s.tiering_enabled());
    }

    #[test]
    fn settings_blank_values_take_the_default() {
        let s = RetentionSettings::parse(env(&[
            (KEY_MODE, "  "),
            (KEY_AGE_DAYS, ""),
            (KEY_GENERAL_DAYS, "   "),
            (KEY_MODERATION_YEARS, ""),
            (KEY_MODERATION_CAP_YEARS, ""),
            (KEY_BAN_TAIL_YEARS, ""),
            (KEY_SENSITIVE_DAYS, ""),
            (KEY_TIER_DAYS, ""),
        ]))
        .expect("blank values are unset");
        assert_eq!(s.mode(), Mode::Off);
        assert_eq!(s.age_days, 30);
        assert_eq!(s.general_days, 365);
        assert_eq!(s.moderation_years, 3);
        assert_eq!(s.moderation_cap_years, 5);
        assert_eq!(s.ban_tail_years, 5);
        assert_eq!(s.sensitive_days, 90);
        assert_eq!(s.tier_days, 730);
    }

    #[test]
    fn settings_mode_accepts_off_shadow_and_live() {
        for (raw, want) in [
            ("off", Mode::Off),
            ("shadow", Mode::Shadow),
            ("live", Mode::Live),
            (" LIVE ", Mode::Live),
            ("Shadow", Mode::Shadow),
        ] {
            let s = RetentionSettings::parse(env(&[(KEY_MODE, raw)])).expect("known mode");
            assert_eq!(s.mode(), want, "raw={raw:?}");
        }
    }

    #[test]
    fn settings_unrecognised_mode_is_refused_and_names_the_key() {
        for raw in [
            "enabled", "true", "1", "yes", "on", "liver", "shadpw", "off;live",
        ] {
            let err = RetentionSettings::parse(env(&[(KEY_MODE, raw)])).expect_err("unknown mode");
            assert_eq!(err.key, KEY_MODE, "raw={raw:?}");
            assert_eq!(err.kind, SettingsErrorKind::Malformed, "raw={raw:?}");
            assert_eq!(err.code(), "malformed");
        }
    }

    /// The value a key stores in the settings, read back from the field itself.
    fn stored(settings: &RetentionSettings, key: &str) -> u32 {
        match key {
            KEY_AGE_DAYS => settings.age_days,
            KEY_GENERAL_DAYS => settings.general_days,
            KEY_MODERATION_YEARS => settings.moderation_years,
            KEY_MODERATION_CAP_YEARS => settings.moderation_cap_years,
            KEY_BAN_TAIL_YEARS => settings.ban_tail_years,
            KEY_SENSITIVE_DAYS => settings.sensitive_days,
            KEY_TIER_DAYS => settings.tier_days,
            _ => panic!("no field for {key}"),
        }
    }

    #[test]
    fn settings_bounds_are_inclusive_and_out_of_range_values_name_their_key() {
        // The card's own numbers, written out literally: a test that builds its
        // inputs from the constants under test proves nothing about them.
        let table: [(&'static str, u32, u32); 7] = [
            (KEY_AGE_DAYS, 1, 365),
            (KEY_GENERAL_DAYS, 30, 3650),
            (KEY_MODERATION_YEARS, 1, 10),
            (KEY_MODERATION_CAP_YEARS, 1, 15),
            (KEY_BAN_TAIL_YEARS, 1, 15),
            (KEY_SENSITIVE_DAYS, 7, 730),
            (KEY_TIER_DAYS, 30, 3650),
        ];
        for (key, min, max) in table {
            // The moderation pair must stay consistent, so the other half of the
            // pair is pinned while the key under test moves.
            let companion: Option<(&str, &str)> = match key {
                KEY_MODERATION_YEARS => Some((KEY_MODERATION_CAP_YEARS, "15")),
                KEY_MODERATION_CAP_YEARS => Some((KEY_MODERATION_YEARS, "1")),
                _ => None,
            };
            for good in [min, max] {
                let value = good.to_string();
                let mut pairs: Vec<(&str, &str)> = vec![(key, value.as_str())];
                if let Some((k, v)) = companion {
                    pairs.push((k, v));
                }
                let s = RetentionSettings::parse(env(&pairs))
                    .unwrap_or_else(|e| panic!("{key}={good} must be accepted: {e}"));
                // An accepted value must land in the field it belongs to.
                assert_eq!(stored(&s, key), good, "key={key} must land in its field");
            }
            for bad in [min - 1, max + 1] {
                let value = bad.to_string();
                let mut pairs: Vec<(&str, &str)> = vec![(key, value.as_str())];
                if let Some((k, v)) = companion {
                    pairs.push((k, v));
                }
                let err = RetentionSettings::parse(env(&pairs)).expect_err("out of range value");
                assert_eq!(err.key, key, "key={key} bad={bad}");
                assert_eq!(
                    err.kind,
                    SettingsErrorKind::OutOfRange,
                    "key={key} bad={bad}"
                );
                assert_eq!(err.code(), "out_of_range");
            }
        }
    }

    #[test]
    fn the_bounds_above_are_the_ones_the_code_actually_uses() {
        // The literal table above and the constants in the code must agree.
        assert_eq!((MIN_AGE_DAYS, MAX_AGE_DAYS), (1, 365));
        assert_eq!((MIN_GENERAL_DAYS, MAX_GENERAL_DAYS), (30, 3650));
        assert_eq!((MIN_MODERATION_YEARS, MAX_MODERATION_YEARS), (1, 10));
        assert_eq!(
            (MIN_MODERATION_CAP_YEARS, MAX_MODERATION_CAP_YEARS),
            (1, 15)
        );
        assert_eq!((MIN_BAN_TAIL_YEARS, MAX_BAN_TAIL_YEARS), (1, 15));
        assert_eq!((MIN_SENSITIVE_DAYS, MAX_SENSITIVE_DAYS), (7, 730));
        assert_eq!((MIN_TIER_DAYS, MAX_TIER_DAYS), (30, 3650));
        assert_eq!(MAX_DUE_ROWS, 1_000);
    }

    #[test]
    fn settings_malformed_numbers_name_their_key() {
        for bad in [
            "abc", "-1", "+1", "1.5", "1_0", "0x10", " 1 2 ", "٣٠", "1e3", "--1",
        ] {
            let err = RetentionSettings::parse(env(&[(KEY_AGE_DAYS, bad)])).expect_err("malformed");
            assert_eq!(err.key, KEY_AGE_DAYS, "bad={bad:?}");
            assert_eq!(err.kind, SettingsErrorKind::Malformed, "bad={bad:?}");
            assert_eq!(err.code(), "malformed");
        }
    }

    #[test]
    fn settings_numbers_too_large_for_the_range_are_refused_as_out_of_range() {
        for bad in [
            "4294967296",
            "18446744073709551616",
            "99999999999999999999999999",
        ] {
            let err = RetentionSettings::parse(env(&[(KEY_AGE_DAYS, bad)])).expect_err("too large");
            assert_eq!(err.key, KEY_AGE_DAYS, "bad={bad:?}");
            assert_eq!(err.kind, SettingsErrorKind::OutOfRange, "bad={bad:?}");
            assert_eq!(err.code(), "out_of_range");
        }
    }

    #[test]
    fn settings_tier_days_zero_turns_tiering_off_and_one_is_refused() {
        let s = RetentionSettings::parse(env(&[(KEY_TIER_DAYS, "0")])).expect("0 is allowed");
        assert_eq!(s.tier_days, 0);
        assert!(!s.tiering_enabled());
        let err = RetentionSettings::parse(env(&[(KEY_TIER_DAYS, "1")])).expect_err("1 is refused");
        assert_eq!(err.key, KEY_TIER_DAYS);
        assert_eq!(err.kind, SettingsErrorKind::OutOfRange);
    }

    #[test]
    fn settings_cap_below_the_moderation_clock_is_inconsistent() {
        let err = RetentionSettings::parse(env(&[
            (KEY_MODERATION_YEARS, "5"),
            (KEY_MODERATION_CAP_YEARS, "4"),
        ]))
        .expect_err("cap below years");
        assert_eq!(err.key, KEY_MODERATION_CAP_YEARS);
        assert_eq!(err.kind, SettingsErrorKind::Inconsistent);
        assert_eq!(err.code(), "inconsistent");

        let ok = RetentionSettings::parse(env(&[
            (KEY_MODERATION_YEARS, "5"),
            (KEY_MODERATION_CAP_YEARS, "5"),
        ]))
        .expect("cap equal to years is fine");
        assert_eq!(ok.moderation_years, 5);
        assert_eq!(ok.moderation_cap_years, 5);
    }

    #[test]
    fn settings_errors_never_echo_the_value() {
        let sentinel = "S3CR3T_VALUE_123456789";
        for key in [
            KEY_MODE,
            KEY_AGE_DAYS,
            KEY_GENERAL_DAYS,
            KEY_MODERATION_YEARS,
            KEY_MODERATION_CAP_YEARS,
            KEY_BAN_TAIL_YEARS,
            KEY_SENSITIVE_DAYS,
            KEY_TIER_DAYS,
        ] {
            let err = RetentionSettings::parse(env(&[(key, sentinel)])).expect_err("refused");
            let text = format!("{err:?} {err} {}", err.code());
            assert!(
                !text.contains(sentinel),
                "key={key} leaked the value: {text}"
            );
            assert!(text.contains(key), "key={key} must be named: {text}");
        }
    }

    // =======================================================================
    // 2. Decision table
    // =======================================================================

    #[test]
    fn category_codes_are_stable() {
        assert_eq!(Category::AgeVerification.code(), "age_verification");
        assert_eq!(Category::General.code(), "general");
        assert_eq!(Category::Moderation.code(), "moderation");
        assert_eq!(Category::BanLinked.code(), "ban_linked");
        assert_eq!(Category::Sensitive.code(), "sensitive");
    }

    #[test]
    fn a_legal_hold_is_always_held() {
        for category in Category::ALL {
            let held = TicketFacts {
                legal_hold: true,
                ..facts(category)
            };
            let verdict = decide(&held, &history(), T0_Y5, &settings());
            assert_eq!(verdict, Verdict::Held, "category={category:?}");
        }
    }

    #[test]
    fn age_verification_is_due_thirty_days_after_close() {
        let f = facts(Category::AgeVerification);
        assert_eq!(
            decide(&f, &history(), T0_AGE, &settings()),
            Verdict::Keep {
                reason: KeepReason::NotDueYet
            }
        );
        assert_eq!(
            decide(&f, &history(), T0_AGE + 1, &settings()),
            Verdict::Due { expires_at: T0_AGE }
        );
    }

    #[test]
    fn general_is_due_after_the_general_clock() {
        let f = facts(Category::General);
        assert_eq!(
            decide(&f, &history(), T0_YEAR, &settings()),
            Verdict::Keep {
                reason: KeepReason::NotDueYet
            }
        );
        assert_eq!(
            decide(&f, &history(), T0_YEAR + 1, &settings()),
            Verdict::Due {
                expires_at: T0_YEAR
            }
        );
    }

    #[test]
    fn sensitive_is_due_after_the_sensitive_clock() {
        let f = facts(Category::Sensitive);
        assert_eq!(
            decide(&f, &history(), T0_SENSITIVE, &settings()),
            Verdict::Keep {
                reason: KeepReason::NotDueYet
            }
        );
        assert_eq!(
            decide(&f, &history(), T0_SENSITIVE + 1, &settings()),
            Verdict::Due {
                expires_at: T0_SENSITIVE
            }
        );
    }

    #[test]
    fn moderation_is_due_after_the_last_sanction() {
        let f = facts(Category::Moderation);
        let h = MemberHistory {
            last_sanction_at: Some(T0),
            last_event_at: Some(T0),
            ..history()
        };
        assert_eq!(decide(&f, &h, T0_Y3, &settings()), Verdict::ReduceToSummary);
        assert_eq!(
            decide(&f, &h, T0_Y3 + 1, &settings()),
            Verdict::Due { expires_at: T0_Y3 }
        );
    }

    #[test]
    fn a_later_sanction_extends_an_earlier_ticket() {
        let f = facts(Category::Moderation);
        let early = MemberHistory {
            last_sanction_at: Some(T0_MINUS_Y1),
            last_event_at: Some(T0_MINUS_Y1),
            ..history()
        };
        let late = MemberHistory {
            last_sanction_at: Some(T0),
            last_event_at: Some(T0),
            ..history()
        };
        let early_expiry = decide(&f, &early, T0_Y3 + 1, &settings()).expires_at();
        let late_expiry = decide(&f, &late, T0_Y3 + 1, &settings()).expires_at();
        assert_eq!(early_expiry, Some(T0_Y2));
        assert_eq!(late_expiry, Some(T0_Y3));
        assert!(
            late_expiry > early_expiry,
            "a later sanction must extend the ticket"
        );
    }

    #[test]
    fn a_moderation_cap_that_would_shorten_the_clock_is_refused_as_doubtful_history() {
        // The last event is older than the last sanction, so the cap would pull
        // the expiry a whole year earlier. That history is not credible and is
        // never due.
        let f = facts(Category::Moderation);
        let h = MemberHistory {
            last_sanction_at: Some(T0),
            last_event_at: Some(T0_MINUS_Y3),
            ..history()
        };
        for now in [T0, T0_Y2, T0_Y2 + 1, T0_Y3, T0_Y5 + 1] {
            assert_eq!(
                decide(&f, &h, now, &settings()),
                Verdict::Blocked {
                    code: BlockedCode::HistoryMissing
                },
                "now={now}"
            );
        }
    }

    #[test]
    fn moderation_never_expires_before_the_general_clock_of_its_own_close() {
        let f = facts(Category::Moderation);
        let h = MemberHistory {
            last_sanction_at: Some(T0_MINUS_Y5),
            last_event_at: Some(T0_MINUS_Y5),
            ..history()
        };
        assert_eq!(
            decide(&f, &h, T0_YEAR, &settings()),
            Verdict::Keep {
                reason: KeepReason::NotDueYet
            }
        );
        assert_eq!(
            decide(&f, &h, T0_YEAR + 1, &settings()),
            Verdict::Due {
                expires_at: T0_YEAR
            }
        );
    }

    #[test]
    fn a_ban_linked_ticket_is_kept_while_the_ban_is_active() {
        let f = facts(Category::BanLinked);
        let h = MemberHistory {
            ban_active: true,
            ..history()
        };
        // Before the tiering clock the whole ticket is kept.
        for now in [T0, T0_YEAR] {
            assert_eq!(
                decide(&f, &h, now, &settings()),
                Verdict::Keep {
                    reason: KeepReason::BanActive
                },
                "now={now}"
            );
        }
        // Past the tiering clock it is reduced to its summary, never due.
        for now in [1_763_072_001, T0_Y5, T0_Y5 + 10_000_000] {
            assert_eq!(
                decide(&f, &h, now, &settings()),
                Verdict::ReduceToSummary,
                "now={now}"
            );
        }
    }

    #[test]
    fn a_ban_linked_ticket_is_due_after_the_ban_tail() {
        let f = facts(Category::BanLinked);
        let h = MemberHistory {
            ban_lifted_at: Some(T0),
            ..history()
        };
        assert_eq!(decide(&f, &h, T0_Y5, &settings()), Verdict::ReduceToSummary);
        assert_eq!(
            decide(&f, &h, T0_Y5 + 1, &settings()),
            Verdict::Due { expires_at: T0_Y5 }
        );
    }

    #[test]
    fn a_ban_linked_ticket_is_never_moved_to_a_shorter_clock() {
        // A ban appeal that also ended in a moderation case: the ban tail wins.
        let f = TicketFacts {
            became_moderation_case: true,
            ..facts(Category::BanLinked)
        };
        let h = MemberHistory {
            last_sanction_at: Some(T0),
            last_event_at: Some(T0),
            ban_lifted_at: Some(T0),
            ..history()
        };
        assert_eq!(effective_category(&f), Category::BanLinked);
        // The moderation clock would have expired at 1_794_608_000; it must not.
        assert_eq!(
            decide(&f, &h, 1_794_608_001, &settings()),
            Verdict::ReduceToSummary
        );
        // The ban tail is what runs out, and only then.
        assert_eq!(
            decide(&f, &h, 1_857_680_001, &settings()),
            Verdict::Due {
                expires_at: 1_857_680_000
            }
        );
    }

    #[test]
    fn the_ban_tail_is_not_the_moderation_cap() {
        let f = facts(Category::BanLinked);
        let h = MemberHistory {
            ban_lifted_at: Some(T0),
            ..history()
        };
        // A two-year ban tail, not the five-year moderation cap.
        let short_tail = RetentionSettings {
            ban_tail_years: 2,
            ..settings()
        };
        assert_eq!(
            decide(&f, &h, 1_763_072_001, &short_tail),
            Verdict::Due {
                expires_at: 1_763_072_000
            }
        );
        // With the default five-year tail the same ticket is not due yet: it is
        // only reduced to its summary, because the tiering clock has passed.
        assert_eq!(
            decide(&f, &h, 1_763_072_001, &settings()),
            Verdict::ReduceToSummary
        );
        assert_eq!(
            decide(&f, &h, 1_857_680_001, &settings()),
            Verdict::Due {
                expires_at: 1_857_680_000
            }
        );
    }

    #[test]
    fn a_moderation_history_with_the_event_before_the_sanction_is_blocked() {
        // A sanction is itself an event, so the last event can never be older
        // than the last sanction. Such history is doubtful and is never due.
        let f = facts(Category::Moderation);
        let h = MemberHistory {
            last_sanction_at: Some(T0),
            last_event_at: Some(T0_MINUS_Y1),
            ..history()
        };
        for now in [T0, T0_Y2, T0_Y3, T0_Y5, T0_Y5 + 1] {
            assert_eq!(
                decide(&f, &h, now, &settings()),
                Verdict::Blocked {
                    code: BlockedCode::HistoryMissing
                },
                "now={now}"
            );
        }
    }

    #[test]
    fn a_moderation_history_with_the_event_equal_to_the_sanction_uses_the_sanction_clock() {
        let f = facts(Category::Moderation);
        let h = MemberHistory {
            last_sanction_at: Some(T0),
            last_event_at: Some(T0),
            ..history()
        };
        assert_eq!(decide(&f, &h, T0_Y3, &settings()), Verdict::ReduceToSummary);
        assert_eq!(
            decide(&f, &h, T0_Y3 + 1, &settings()),
            Verdict::Due { expires_at: T0_Y3 }
        );
    }

    #[test]
    fn a_moderation_history_with_a_later_event_uses_the_sanction_clock() {
        // The event only feeds the cap; a later event never shortens the ticket.
        let f = facts(Category::Moderation);
        let h = MemberHistory {
            last_sanction_at: Some(T0),
            last_event_at: Some(T0_YEAR),
            ..history()
        };
        assert_eq!(decide(&f, &h, T0_Y3, &settings()), Verdict::ReduceToSummary);
        assert_eq!(
            decide(&f, &h, T0_Y3 + 1, &settings()),
            Verdict::Due { expires_at: T0_Y3 }
        );
    }

    #[test]
    fn a_ticket_under_an_active_ban_is_kept_until_the_tiering_clock_then_reduced() {
        // Privacy first: an active ban no longer keeps the full transcript for
        // ever. Once the ticket is older than the tiering clock it is reduced
        // to its summary.
        let f = facts(Category::General);
        let h = MemberHistory {
            ban_active: true,
            ..history()
        };
        // Exactly at the tiering clock the ticket is still kept whole.
        assert_eq!(
            decide(&f, &h, 1_763_072_000, &settings()),
            Verdict::Keep {
                reason: KeepReason::BanActive
            }
        );
        // One second later it is reduced to its summary.
        assert_eq!(
            decide(&f, &h, 1_763_072_001, &settings()),
            Verdict::ReduceToSummary
        );
        // A legal hold still wins and is never tiered.
        let held = TicketFacts {
            legal_hold: true,
            ..facts(Category::General)
        };
        assert_eq!(decide(&held, &h, 1_763_072_001, &settings()), Verdict::Held);
        // With tiering off the whole ticket is kept.
        let off = RetentionSettings {
            tier_days: 0,
            ..settings()
        };
        assert_eq!(
            decide(&f, &h, 1_763_072_001, &off),
            Verdict::Keep {
                reason: KeepReason::BanActive
            }
        );
    }

    #[test]
    fn an_age_ticket_that_became_a_ban_case_follows_the_ban_clock() {
        let f = TicketFacts {
            became_ban_case: true,
            ..facts(Category::AgeVerification)
        };
        let h = MemberHistory {
            ban_lifted_at: Some(T0),
            ..history()
        };
        assert_eq!(effective_category(&f), Category::BanLinked);
        assert_eq!(
            decide(&f, &h, T0_Y5 + 1, &settings()),
            Verdict::Due { expires_at: T0_Y5 }
        );
    }

    #[test]
    fn an_age_ticket_that_became_a_moderation_case_follows_the_moderation_clock() {
        let f = TicketFacts {
            became_moderation_case: true,
            ..facts(Category::AgeVerification)
        };
        let h = MemberHistory {
            last_sanction_at: Some(T0),
            last_event_at: Some(T0),
            ..history()
        };
        assert_eq!(effective_category(&f), Category::Moderation);
        assert_eq!(
            decide(&f, &h, T0_Y3 + 1, &settings()),
            Verdict::Due { expires_at: T0_Y3 }
        );
    }

    #[test]
    fn a_sensitive_ticket_that_became_a_ban_case_follows_the_ban_clock() {
        let f = TicketFacts {
            became_ban_case: true,
            ..facts(Category::Sensitive)
        };
        let h = MemberHistory {
            ban_active: true,
            ..history()
        };
        assert_eq!(effective_category(&f), Category::BanLinked);
        // While the ban is active the ticket is kept whole, until the tiering clock.
        assert_eq!(
            decide(&f, &h, T0, &settings()),
            Verdict::Keep {
                reason: KeepReason::BanActive
            }
        );
        // Past the tiering clock it is reduced to its summary, never due.
        assert_eq!(decide(&f, &h, T0_Y5, &settings()), Verdict::ReduceToSummary);
    }

    #[test]
    fn tiering_reduces_a_kept_ticket_to_its_summary() {
        let f = facts(Category::BanLinked);
        let h = MemberHistory {
            ban_lifted_at: Some(T0),
            ..history()
        };
        assert_eq!(
            decide(&f, &h, T0_TIER - 1, &settings()),
            Verdict::Keep {
                reason: KeepReason::NotDueYet
            }
        );
        assert_eq!(
            decide(&f, &h, T0_TIER, &settings()),
            Verdict::ReduceToSummary
        );
    }

    #[test]
    fn tiering_off_keeps_the_full_ticket() {
        let f = facts(Category::BanLinked);
        let h = MemberHistory {
            ban_lifted_at: Some(T0),
            ..history()
        };
        let off = RetentionSettings {
            tier_days: 0,
            ..settings()
        };
        assert_eq!(
            decide(&f, &h, T0_TIER, &off),
            Verdict::Keep {
                reason: KeepReason::NotDueYet
            }
        );
        assert_eq!(
            decide(&f, &h, T0_Y5 + 1, &off),
            Verdict::Due { expires_at: T0_Y5 }
        );
    }

    #[test]
    fn a_future_timestamp_is_blocked_as_a_clock_problem() {
        let future = TicketFacts {
            closed_at: T0 + 1,
            ..facts(Category::General)
        };
        assert_eq!(
            decide(&future, &history(), T0, &settings()),
            Verdict::Blocked {
                code: BlockedCode::Clock
            }
        );

        let moderation = facts(Category::Moderation);
        let h = MemberHistory {
            last_sanction_at: Some(T0 + 1),
            last_event_at: Some(T0),
            ..history()
        };
        assert_eq!(
            decide(&moderation, &h, T0, &settings()),
            Verdict::Blocked {
                code: BlockedCode::Clock
            }
        );

        let h = MemberHistory {
            last_sanction_at: Some(T0),
            last_event_at: Some(T0 + 1),
            ..history()
        };
        assert_eq!(
            decide(&moderation, &h, T0, &settings()),
            Verdict::Blocked {
                code: BlockedCode::Clock
            }
        );

        let ban = facts(Category::BanLinked);
        let h = MemberHistory {
            ban_lifted_at: Some(T0 + 1),
            ..history()
        };
        assert_eq!(
            decide(&ban, &h, T0, &settings()),
            Verdict::Blocked {
                code: BlockedCode::Clock
            }
        );

        let plain = facts(Category::General);
        assert_eq!(
            decide(&plain, &history(), T0, &settings()),
            Verdict::Keep {
                reason: KeepReason::NotDueYet
            }
        );
        // A blocked ticket stays blocked even long after the tiering clock: the
        // doubtful data is refused before anything else is decided.
        let moderation = facts(Category::Moderation);
        let h = MemberHistory {
            last_sanction_at: Some(T0_Y5 + 1),
            last_event_at: Some(T0),
            ..history()
        };
        assert_eq!(
            decide(&moderation, &h, T0_Y5, &settings()),
            Verdict::Blocked {
                code: BlockedCode::Clock
            }
        );
    }

    #[test]
    fn missing_member_history_is_blocked() {
        let moderation = facts(Category::Moderation);
        assert_eq!(
            decide(&moderation, &history(), T0, &settings()),
            Verdict::Blocked {
                code: BlockedCode::HistoryMissing
            }
        );
        let h = MemberHistory {
            last_sanction_at: Some(T0),
            ..history()
        };
        assert_eq!(
            decide(&moderation, &h, T0, &settings()),
            Verdict::Blocked {
                code: BlockedCode::HistoryMissing
            }
        );
        // The sanction anchor alone is not enough: without it the moderation clock
        // cannot start, even though the last event is known.
        let h = MemberHistory {
            last_event_at: Some(T0),
            ..history()
        };
        assert_eq!(
            decide(&moderation, &h, T0, &settings()),
            Verdict::Blocked {
                code: BlockedCode::HistoryMissing
            }
        );
        let ban = facts(Category::BanLinked);
        assert_eq!(
            decide(&ban, &history(), T0, &settings()),
            Verdict::Blocked {
                code: BlockedCode::HistoryMissing
            }
        );
    }

    #[test]
    fn an_active_ban_keeps_every_ticket_of_that_member() {
        let h = MemberHistory {
            ban_active: true,
            ..history()
        };
        for category in Category::ALL {
            let f = facts(category);
            // Before the tiering clock the whole ticket is kept.
            assert_eq!(
                decide(&f, &h, T0, &settings()),
                Verdict::Keep {
                    reason: KeepReason::BanActive
                },
                "category={category:?}"
            );
            // Past the tiering clock it is reduced to its summary, never due.
            assert_eq!(
                decide(&f, &h, T0_Y5, &settings()),
                Verdict::ReduceToSummary,
                "category={category:?}"
            );
        }
    }

    #[test]
    fn extreme_timestamps_give_literal_verdicts() {
        // A close at the very end of time: the clock saturates, nothing is due.
        let at_max = TicketFacts {
            closed_at: i64::MAX,
            ..facts(Category::General)
        };
        assert_eq!(
            decide(&at_max, &history(), i64::MAX, &settings()),
            Verdict::Keep {
                reason: KeepReason::NotDueYet
            }
        );

        // A close at the very start of time: the clock still runs forward.
        let at_min = TicketFacts {
            closed_at: i64::MIN,
            ..facts(Category::General)
        };
        assert_eq!(
            decide(&at_min, &history(), i64::MIN, &settings()),
            Verdict::Keep {
                reason: KeepReason::NotDueYet
            }
        );

        // Thirty days after the oldest possible close the ticket is still kept.
        let age = TicketFacts {
            closed_at: i64::MIN,
            ..facts(Category::AgeVerification)
        };
        assert_eq!(
            decide(&age, &history(), i64::MIN + 2_592_000, &settings()),
            Verdict::Keep {
                reason: KeepReason::NotDueYet
            }
        );
        // One second later it is due, at the second the clock ran out.
        assert_eq!(
            decide(&age, &history(), i64::MIN + 2_592_001, &settings()),
            Verdict::Due {
                expires_at: i64::MIN + 2_592_000
            }
        );

        // The year clock saturates too: a ban lifted at the last second of time
        // has no tail that can run out.
        let ban = TicketFacts {
            closed_at: i64::MAX,
            ..facts(Category::BanLinked)
        };
        let h = MemberHistory {
            ban_lifted_at: Some(i64::MAX),
            ..history()
        };
        assert_eq!(
            decide(&ban, &h, i64::MAX, &settings()),
            Verdict::Keep {
                reason: KeepReason::NotDueYet
            }
        );

        // The moderation year clock saturates as well.
        let moderation = TicketFacts {
            closed_at: T0_MINUS_Y5,
            ..facts(Category::Moderation)
        };
        let h = MemberHistory {
            last_sanction_at: Some(i64::MAX),
            last_event_at: Some(i64::MAX),
            ..history()
        };
        assert_eq!(
            decide(&moderation, &h, i64::MAX, &settings()),
            Verdict::ReduceToSummary
        );
    }

    #[test]
    fn extreme_timestamps_never_panic() {
        let f = TicketFacts {
            closed_at: i64::MAX,
            ..facts(Category::General)
        };
        let _ = decide(&f, &history(), i64::MAX, &settings());

        let f = TicketFacts {
            closed_at: i64::MIN,
            ..facts(Category::General)
        };
        let _ = decide(&f, &history(), i64::MAX, &settings());
        let _ = decide(&f, &history(), i64::MIN, &settings());

        let moderation = facts(Category::Moderation);
        let h = MemberHistory {
            last_sanction_at: Some(i64::MAX),
            last_event_at: Some(i64::MAX),
            ..history()
        };
        let _ = decide(&moderation, &h, i64::MAX, &settings());
        let h = MemberHistory {
            last_sanction_at: Some(i64::MIN),
            last_event_at: Some(i64::MIN),
            ..history()
        };
        let _ = decide(&moderation, &h, i64::MAX, &settings());
    }

    // =======================================================================
    // 3. Due list
    // =======================================================================

    #[test]
    fn the_due_list_is_sorted_by_expiry_and_then_by_id() {
        let items = vec![
            (
                TicketFacts {
                    id: 30,
                    closed_at: T0,
                    ..facts(Category::General)
                },
                history(),
            ),
            (
                TicketFacts {
                    id: 10,
                    closed_at: T0,
                    ..facts(Category::General)
                },
                history(),
            ),
            (
                TicketFacts {
                    id: 20,
                    closed_at: T0 - 86_400,
                    ..facts(Category::General)
                },
                history(),
            ),
        ];
        let list = due_list(&items, T0_YEAR + 1, &settings());
        let ids: Vec<u64> = list.entries().iter().map(|e| e.ticket_id).collect();
        assert_eq!(ids, vec![20, 10, 30]);
        assert_eq!(list.entries()[0].expires_at, T0_YEAR - 86_400);
        assert_eq!(list.len(), 3);
        assert_eq!(list.total_due(), 3);
        assert!(!list.truncated());
        assert_eq!(list.counts().general, 3);
        assert_eq!(list.counts().total(), 3);
    }

    #[test]
    fn the_due_list_is_bounded_to_one_thousand_rows() {
        let items: Vec<(TicketFacts, MemberHistory)> = (0..1_050u64)
            .map(|i| {
                (
                    TicketFacts {
                        id: i,
                        closed_at: T0,
                        ..facts(Category::General)
                    },
                    history(),
                )
            })
            .collect();
        let list = due_list(&items, T0_YEAR + 1, &settings());
        assert_eq!(list.len(), 1_000);
        assert_eq!(list.total_due(), 1_050);
        assert!(list.truncated());
        assert_eq!(list.counts().general as usize, 1_000);
    }

    #[test]
    fn exactly_one_thousand_due_rows_are_not_truncated() {
        let items: Vec<(TicketFacts, MemberHistory)> = (0..1_000u64)
            .map(|i| {
                (
                    TicketFacts {
                        id: i,
                        closed_at: T0,
                        ..facts(Category::General)
                    },
                    history(),
                )
            })
            .collect();
        let list = due_list(&items, T0_YEAR + 1, &settings());
        assert_eq!(list.len(), 1_000);
        assert_eq!(list.total_due(), 1_000);
        assert!(!list.truncated());
        assert_eq!(list.counts().general as usize, 1_000);
        assert_eq!(list.counts().total(), 1_000);
    }

    #[test]
    fn one_thousand_and_one_due_rows_are_truncated_to_one_thousand() {
        let items: Vec<(TicketFacts, MemberHistory)> = (0..1_001u64)
            .map(|i| {
                (
                    TicketFacts {
                        id: i,
                        closed_at: T0,
                        ..facts(Category::General)
                    },
                    history(),
                )
            })
            .collect();
        let list = due_list(&items, T0_YEAR + 1, &settings());
        assert_eq!(list.len(), 1_000);
        assert_eq!(list.total_due(), 1_001);
        assert!(list.truncated());
    }

    #[test]
    fn the_due_list_is_empty_in_off_mode() {
        let items = vec![(facts(Category::General), history())];
        let off = RetentionSettings {
            mode: Mode::Off,
            ..settings()
        };
        let list = due_list(&items, T0_YEAR + 1, &off);
        assert!(list.is_empty());
        assert_eq!(list.len(), 0);
        assert_eq!(list.total_due(), 0);
        assert_eq!(list.counts().total(), 0);
        assert_eq!(list.mode(), Mode::Off);
    }

    #[test]
    fn the_shadow_due_list_holds_the_same_rows_as_the_live_one() {
        let items = vec![
            (facts(Category::General), history()),
            (facts(Category::AgeVerification), history()),
        ];
        let live = due_list(&items, T0_YEAR + 1, &settings());
        let shadow = due_list(
            &items,
            T0_YEAR + 1,
            &RetentionSettings {
                mode: Mode::Shadow,
                ..settings()
            },
        );
        assert_eq!(shadow.entries(), live.entries());
        assert_eq!(shadow.counts(), live.counts());
        assert!(shadow.is_shadow());
        assert!(!live.is_shadow());
    }

    #[test]
    fn the_due_list_counts_every_category() {
        let items = vec![
            (facts(Category::AgeVerification), history()),
            (facts(Category::General), history()),
            (facts(Category::General), history()),
            (
                TicketFacts {
                    became_ban_case: true,
                    ..facts(Category::Sensitive)
                },
                MemberHistory {
                    ban_lifted_at: Some(T0),
                    ..history()
                },
            ),
        ];
        let list = due_list(&items, T0_Y5 + 1, &settings());
        assert_eq!(list.counts().age_verification, 1);
        assert_eq!(list.counts().general, 2);
        assert_eq!(list.counts().ban_linked, 1);
        assert_eq!(list.counts().moderation, 0);
        assert_eq!(list.counts().sensitive, 0);
        assert_eq!(list.counts().total(), 4);
    }

    #[test]
    fn a_held_or_banned_ticket_is_never_in_the_due_list() {
        let held = TicketFacts {
            legal_hold: true,
            ..facts(Category::General)
        };
        let banned = facts(Category::General);
        let items = vec![
            (held, history()),
            (
                banned,
                MemberHistory {
                    ban_active: true,
                    ..history()
                },
            ),
            (facts(Category::General), history()),
        ];
        let list = due_list(&items, T0_YEAR + 1, &settings());
        assert_eq!(list.len(), 1);
        assert_eq!(list.entries()[0].ticket_id, TICKET_ID);
    }

    #[test]
    fn the_due_list_never_prints_an_id_or_a_member_id() {
        let sentinel_ticket = "424242424242";
        let sentinel_member = "535353535353";
        let f = TicketFacts {
            id: 424_242_424_242,
            member: 535_353_535_353,
            ..facts(Category::General)
        };
        let list = due_list(&[(f, history())], T0_YEAR + 1, &settings());
        let text = format!("{list:?} {list}");
        for entry in list.entries() {
            let text = format!("{entry:?}");
            assert!(
                !text.contains(sentinel_ticket),
                "entry Debug leaked the id: {text}"
            );
        }
        assert!(
            !text.contains(sentinel_ticket),
            "list leaked the ticket id: {text}"
        );
        assert!(
            !text.contains(sentinel_member),
            "list leaked the member id: {text}"
        );
    }

    #[test]
    fn the_ticket_facts_debug_never_prints_an_id_or_a_member_id() {
        let f = TicketFacts {
            id: 424_242_424_242,
            member: 535_353_535_353,
            ..facts(Category::General)
        };
        let text = format!("{f:?}");
        assert!(!text.contains("424242424242"), "{text}");
        assert!(!text.contains("535353535353"), "{text}");
        assert!(text.contains("general"), "{text}");
    }

    // =======================================================================
    // 4. Seeded property sweep
    // =======================================================================

    /// A small deterministic generator: no dependency, no clock, no randomness source.
    fn lcg(seed: &mut u64) -> u64 {
        *seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        *seed >> 11
    }

    /// A pseudo-random offset in `[0, span)`.
    fn jitter(seed: &mut u64, span: u64) -> i64 {
        let raw = lcg(seed) % span.max(1);
        i64::try_from(raw).unwrap_or(0)
    }

    /// A pseudo-random category.
    fn pick_category(seed: &mut u64) -> Category {
        let index = usize::try_from(lcg(seed) % 5).unwrap_or(0);
        Category::ALL[index]
    }

    #[test]
    fn a_seeded_sweep_keeps_every_hard_guarantee() {
        let mut seed: u64 = 0x5EED_CAFE_F00D_BEEF;
        let settings = settings();

        for _ in 0..10_000 {
            let category = pick_category(&mut seed);
            let closed_at = T0 + jitter(&mut seed, 4_000_000_000) - 2_000_000_000;
            let facts = TicketFacts {
                id: lcg(&mut seed),
                member: lcg(&mut seed),
                category,
                closed_at,
                legal_hold: lcg(&mut seed).is_multiple_of(10),
                became_ban_case: lcg(&mut seed).is_multiple_of(4),
                became_moderation_case: lcg(&mut seed).is_multiple_of(4),
            };
            let history = MemberHistory {
                last_sanction_at: if lcg(&mut seed).is_multiple_of(8) {
                    None
                } else {
                    Some(closed_at + jitter(&mut seed, 2_000_000_000) - 1_000_000_000)
                },
                last_event_at: if lcg(&mut seed).is_multiple_of(8) {
                    None
                } else {
                    Some(closed_at + jitter(&mut seed, 2_000_000_000) - 1_000_000_000)
                },
                ban_active: lcg(&mut seed).is_multiple_of(3),
                ban_lifted_at: if lcg(&mut seed).is_multiple_of(3) {
                    None
                } else {
                    Some(closed_at + jitter(&mut seed, 2_000_000_000) - 1_000_000_000)
                },
            };
            let now = closed_at + jitter(&mut seed, 4_000_000_000);

            let verdict = decide(&facts, &history, now, &settings);

            if facts.legal_hold {
                assert_eq!(verdict, Verdict::Held, "facts={facts:?}");
            }
            if history.ban_active {
                assert!(
                    !matches!(verdict, Verdict::Due { .. }),
                    "an active ban must never be due: {verdict:?}"
                );
            }
            if let Verdict::Due { expires_at } = verdict {
                assert!(expires_at <= now, "a due ticket must already have expired");
                let later = decide(&facts, &history, now.saturating_add(86_400), &settings);
                assert_eq!(
                    later,
                    Verdict::Due { expires_at },
                    "moving now later must not un-due a ticket"
                );
            }
        }
    }
}
