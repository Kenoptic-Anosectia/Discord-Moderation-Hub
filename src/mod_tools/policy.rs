//! Pure decisions for the moderation tools (MO3a): purge plan, infractions page, reason
//! edit, export shape and moderator activity.
//!
//! Caller-supplied facts in, a decision out. No serenity type, no database, no clock read
//! (time is an injected `i64` unix-seconds `now`), no randomness, no logging. Every refusal
//! is a small stable code ([`ToolError::code`]). No `Debug`, `Display` or error ever shows a
//! reason text, a user id or a message id; the `Debug` of every fact and decision prints
//! counts, flags and codes only.
//!
//! The Discord numbers below (bulk-delete age, count range) are PLANNING values to re-check
//! against Discord before any wiring card relies on them.

use std::collections::{BTreeMap, HashSet};
use std::fmt;

use crate::moderation::policy::{Action, MAX_REASON_CHARS};

/// Fewest messages a purge may ask for. Planning value.
pub const MIN_PURGE_COUNT: u32 = 1;
/// Most messages a purge may ask for (also the bulk-delete ceiling). Planning value.
pub const MAX_PURGE_COUNT: u32 = 100;
/// Seconds per day.
pub const SECONDS_PER_DAY: i64 = 86_400;
/// Messages older than this (strictly) cannot be bulk-deleted and are never planned: 14 days.
/// Exactly 14 days old is still planned. Planning value.
pub const BULK_MAX_AGE_SECS: i64 = 14 * SECONDS_PER_DAY;
/// A message created more than this many seconds after `now` is a clock anomaly.
pub const CLOCK_SKEW_SECS: i64 = 60;
/// Most cases on one infractions page; a larger request is capped to this.
pub const MAX_PER_PAGE: u32 = 25;
/// Longest edited reason, in chars, counted after control stripping and trimming.
pub const MAX_NEW_REASON_CHARS: usize = MAX_REASON_CHARS;
/// A case older than this many days (strictly) can only be edited by an admin.
pub const EDIT_WINDOW_DAYS: u32 = 30;
/// Most rows one export may hold; more is refused, never truncated.
pub const MAX_EXPORT_ROWS: usize = 1_000;
/// Fewest and most moderators in an activity summary.
pub const MIN_TOP: u32 = 1;
pub const MAX_TOP: u32 = 25;

/// Why a tool request was refused. Stable codes, no data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolError {
    CountOutOfRange,
    ChannelProtected,
    InvalidId,
    PerPageZero,
    PageOutOfRange,
    ReasonEmpty,
    ReasonTooLong,
    NotAllowed,
    WrongGuild,
    AdminRequired,
    NotStaff,
    OwnRecord,
    ExportTooLarge,
    InvalidRange,
    InvalidTop,
}

impl ToolError {
    /// Every error, in declaration order.
    pub const ALL: [ToolError; 15] = [
        ToolError::CountOutOfRange,
        ToolError::ChannelProtected,
        ToolError::InvalidId,
        ToolError::PerPageZero,
        ToolError::PageOutOfRange,
        ToolError::ReasonEmpty,
        ToolError::ReasonTooLong,
        ToolError::NotAllowed,
        ToolError::WrongGuild,
        ToolError::AdminRequired,
        ToolError::NotStaff,
        ToolError::OwnRecord,
        ToolError::ExportTooLarge,
        ToolError::InvalidRange,
        ToolError::InvalidTop,
    ];

    /// The stable lower-case code.
    pub fn code(&self) -> &'static str {
        match self {
            ToolError::CountOutOfRange => "count_out_of_range",
            ToolError::ChannelProtected => "channel_protected",
            ToolError::InvalidId => "invalid_id",
            ToolError::PerPageZero => "per_page_zero",
            ToolError::PageOutOfRange => "page_out_of_range",
            ToolError::ReasonEmpty => "reason_empty",
            ToolError::ReasonTooLong => "reason_too_long",
            ToolError::NotAllowed => "not_allowed",
            ToolError::WrongGuild => "wrong_guild",
            ToolError::AdminRequired => "admin_required",
            ToolError::NotStaff => "not_staff",
            ToolError::OwnRecord => "own_record",
            ToolError::ExportTooLarge => "export_too_large",
            ToolError::InvalidRange => "invalid_range",
            ToolError::InvalidTop => "invalid_top",
        }
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// The member who asks for a tool. Built by the caller from Discord facts.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ActorFacts {
    pub id: u64,
    pub guild: u64,
    pub is_staff: bool,
    pub is_admin: bool,
}

impl fmt::Debug for ActorFacts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActorFacts")
            .field("is_staff", &self.is_staff)
            .field("is_admin", &self.is_admin)
            .finish_non_exhaustive()
    }
}

/// One moderation case as the tools see it.
#[derive(Clone, PartialEq, Eq)]
pub struct CaseFacts {
    pub case_no: u64,
    pub guild: u64,
    pub subject: u64,
    pub moderator: u64,
    pub kind: Action,
    pub reason: String,
    pub created_at: i64,
    pub expires_at: Option<i64>,
}

impl fmt::Debug for CaseFacts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CaseFacts")
            .field("kind", &self.kind.code())
            .field("reason_chars", &self.reason.chars().count())
            .finish_non_exhaustive()
    }
}

// ---------------------------------------------------------------- purge

/// Which authors a purge matches.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PurgeFilter {
    Anyone,
    User(u64),
    Bots,
}

impl fmt::Debug for PurgeFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PurgeFilter::Anyone => "Anyone",
            PurgeFilter::User(_) => "User(..)",
            PurgeFilter::Bots => "Bots",
        })
    }
}

/// A purge request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PurgeRequest {
    pub count: u32,
    pub filter: PurgeFilter,
    pub include_pinned: bool,
    /// A ticket or excluded channel, decided by the caller. Refuses the whole request.
    pub channel_protected: bool,
}

/// One message as the purge planner sees it. No content.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MessageFacts {
    pub id: u64,
    pub author: u64,
    pub author_is_bot: bool,
    pub created_at: i64,
    pub pinned: bool,
}

impl fmt::Debug for MessageFacts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessageFacts")
            .field("author_is_bot", &self.author_is_bot)
            .field("pinned", &self.pinned)
            .finish_non_exhaustive()
    }
}

/// How the planned messages would be deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PurgeMode {
    /// Two to 100 messages: one bulk-delete call (bulk delete needs at least two ids).
    Bulk,
    /// Exactly one message: a single delete (bulk delete refuses a single id).
    Single,
    /// Nothing to delete.
    Nothing,
}

/// Counts of selected messages that were not planned.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SkipCounts {
    pub too_old: u32,
    pub pinned: u32,
    pub clock_anomaly: u32,
    pub duplicate: u32,
}

/// What a purge would delete.
#[derive(Clone, PartialEq, Eq)]
pub struct PurgePlan {
    /// Newest first.
    pub delete_ids: Vec<u64>,
    pub skipped: SkipCounts,
    pub mode: PurgeMode,
    /// Set when the whole request was refused; then `delete_ids` is empty.
    pub refusal: Option<ToolError>,
}

impl fmt::Debug for PurgePlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PurgePlan")
            .field("planned", &self.delete_ids.len())
            .field("skipped", &self.skipped)
            .field("mode", &self.mode)
            .field("refusal", &self.refusal.map(|e| e.code()))
            .finish()
    }
}

fn refused_plan(error: ToolError) -> PurgePlan {
    PurgePlan {
        delete_ids: Vec::new(),
        skipped: SkipCounts::default(),
        mode: PurgeMode::Nothing,
        refusal: Some(error),
    }
}

fn filter_matches(filter: PurgeFilter, message: &MessageFacts) -> bool {
    match filter {
        PurgeFilter::Anyone => true,
        PurgeFilter::User(id) => message.author == id,
        PurgeFilter::Bots => message.author_is_bot,
    }
}

type MessageKey = (i64, u64, u64, bool, bool);

/// Total order key: `(created_at, id)` first, the rest only so equal ids sort the same way
/// whatever the input order.
fn message_key(m: &MessageFacts) -> MessageKey {
    (m.created_at, m.id, m.author, m.author_is_bot, m.pinned)
}

fn bump(counter: &mut u32) {
    *counter = counter.saturating_add(1);
}

/// Plan a purge.
///
/// Order of decisions: a count outside `1..=100` is refused, then a protected channel is
/// refused (both leave an empty plan with `refusal` set). Otherwise the messages are sorted
/// newest first by `(created_at, id)` descending, filtered by the request, deduplicated by
/// id (the first in that order wins), and the newest `count` of them are CLASSIFIED: a
/// message from more than 60 s in the future is a clock anomaly, one strictly older than 14
/// days is too old (exactly 14 days is planned), a pinned one is skipped unless included.
/// A skipped message still used up one place of `count`. `skipped` only counts messages
/// among those selected; non-matching messages are not counted anywhere.
pub fn plan_purge(req: &PurgeRequest, messages: &[MessageFacts], now: i64) -> PurgePlan {
    if !(MIN_PURGE_COUNT..=MAX_PURGE_COUNT).contains(&req.count) {
        return refused_plan(ToolError::CountOutOfRange);
    }
    if req.channel_protected {
        return refused_plan(ToolError::ChannelProtected);
    }
    let mut sorted: Vec<&MessageFacts> = messages
        .iter()
        .filter(|m| filter_matches(req.filter, m))
        .collect();
    sorted.sort_by_key(|a| std::cmp::Reverse(message_key(a)));
    let mut seen = HashSet::new();
    let mut plan = PurgePlan {
        delete_ids: Vec::new(),
        skipped: SkipCounts::default(),
        mode: PurgeMode::Nothing,
        refusal: None,
    };
    let mut selected: u32 = 0;
    for m in sorted {
        if !seen.insert(m.id) {
            bump(&mut plan.skipped.duplicate);
            continue;
        }
        if selected == req.count {
            break;
        }
        selected += 1;
        let age = i128::from(now) - i128::from(m.created_at);
        if age < -i128::from(CLOCK_SKEW_SECS) {
            bump(&mut plan.skipped.clock_anomaly);
        } else if age > i128::from(BULK_MAX_AGE_SECS) {
            bump(&mut plan.skipped.too_old);
        } else if m.pinned && !req.include_pinned {
            bump(&mut plan.skipped.pinned);
        } else {
            plan.delete_ids.push(m.id);
        }
    }
    plan.mode = match plan.delete_ids.len() {
        0 => PurgeMode::Nothing,
        1 => PurgeMode::Single,
        _ => PurgeMode::Bulk,
    };
    plan
}

/// Staff-log line for a plan: counts and codes only, no text and no ids.
pub fn summary(plan: &PurgePlan) -> String {
    if let Some(error) = plan.refusal {
        return format!("purge: refused code={}", error.code());
    }
    let mode = match plan.mode {
        PurgeMode::Bulk => "bulk",
        PurgeMode::Single => "single",
        PurgeMode::Nothing => "nothing",
    };
    format!(
        "purge: mode={mode} planned={} too_old={} pinned={} clock_anomaly={} duplicate={}",
        plan.delete_ids.len(),
        plan.skipped.too_old,
        plan.skipped.pinned,
        plan.skipped.clock_anomaly,
        plan.skipped.duplicate
    )
}

// ---------------------------------------------------------------- infractions page

/// A set of case kinds. The empty set matches nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KindSet(u8);

fn kind_bit(kind: Action) -> u8 {
    match kind {
        Action::Warn => 1,
        Action::Timeout => 2,
        Action::Kick => 4,
        Action::Ban => 8,
        Action::Unban => 16,
        Action::Note => 32,
    }
}

impl KindSet {
    /// The empty set.
    pub const NONE: KindSet = KindSet(0);

    /// Every kind.
    pub fn all() -> KindSet {
        KindSet::of(&Action::ALL)
    }

    /// The set of the given kinds.
    pub fn of(kinds: &[Action]) -> KindSet {
        KindSet(kinds.iter().fold(0, |bits, kind| bits | kind_bit(*kind)))
    }

    /// True when `kind` is in the set.
    pub fn contains(&self, kind: Action) -> bool {
        self.0 & kind_bit(kind) != 0
    }
}

/// Which cases to page.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct CaseQuery {
    pub guild: u64,
    pub subject: Option<u64>,
    pub kinds: KindSet,
    /// Zero-based.
    pub page: u32,
    pub per_page: u32,
}

impl fmt::Debug for CaseQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CaseQuery")
            .field("page", &self.page)
            .field("per_page", &self.per_page)
            .finish_non_exhaustive()
    }
}

/// One page of cases, newest first.
#[derive(Clone, PartialEq, Eq)]
pub struct CasePage {
    pub items: Vec<CaseFacts>,
    /// Cases matching the query over all pages.
    pub total: usize,
    pub page: u32,
    pub pages: u32,
}

impl fmt::Debug for CasePage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CasePage")
            .field("items", &self.items.len())
            .field("total", &self.total)
            .field("page", &self.page)
            .field("pages", &self.pages)
            .finish()
    }
}

type CaseKey = (i64, u64, u64, u64, u8);

fn case_key(c: &CaseFacts) -> CaseKey {
    (
        c.created_at,
        c.case_no,
        c.subject,
        c.moderator,
        kind_bit(c.kind),
    )
}

fn to_u32(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// One page of the infractions list, newest first by `(created_at, case_no)` descending.
///
/// Refused: guild 0 (`invalid_id`), `per_page` 0 (`per_page_zero`), a page past the last one
/// (`page_out_of_range`). A larger `per_page` is capped to 25. Page 0 of an empty list is an
/// empty page with `pages` 0. Pages are zero-based. Cases of another guild never appear; the
/// empty kind set matches nothing.
pub fn page_cases(cases: &[CaseFacts], q: &CaseQuery) -> Result<CasePage, ToolError> {
    if q.guild == 0 {
        return Err(ToolError::InvalidId);
    }
    if q.per_page == 0 {
        return Err(ToolError::PerPageZero);
    }
    let per_page = q.per_page.min(MAX_PER_PAGE) as usize;
    let mut matching: Vec<&CaseFacts> = cases
        .iter()
        .filter(|c| {
            c.guild == q.guild
                && q.subject.is_none_or(|s| c.subject == s)
                && q.kinds.contains(c.kind)
        })
        .collect();
    matching.sort_by_key(|a| std::cmp::Reverse(case_key(a)));
    let total = matching.len();
    let pages = total.div_ceil(per_page);
    let page = q.page as usize;
    if page >= pages && !(page == 0 && total == 0) {
        return Err(ToolError::PageOutOfRange);
    }
    let items = matching
        .into_iter()
        .skip(page.saturating_mul(per_page))
        .take(per_page)
        .cloned()
        .collect();
    Ok(CasePage {
        items,
        total,
        page: q.page,
        pages: to_u32(pages),
    })
}

// ---------------------------------------------------------------- reason edit

/// The audit entry an edit leaves. Never the old reason text.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct HistoryEntry {
    /// Length of the old reason in chars (saturating).
    pub old_len: u32,
    /// FNV-1a 64 of the old reason bytes.
    pub old_hash: u64,
    pub actor: u64,
    pub at: i64,
}

impl fmt::Debug for HistoryEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HistoryEntry")
            .field("old_len", &self.old_len)
            .finish_non_exhaustive()
    }
}

/// An accepted edit.
#[derive(Clone, PartialEq, Eq)]
pub struct EditPlan {
    /// Sanitised, neutralised, trimmed.
    pub new_reason: String,
    pub history: HistoryEntry,
}

impl fmt::Debug for EditPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditPlan")
            .field("new_reason_chars", &self.new_reason.chars().count())
            .field("history", &self.history)
            .finish()
    }
}

/// What to do with a reason edit.
#[derive(Clone, PartialEq, Eq)]
pub enum EditDecision {
    Apply(EditPlan),
    NoChange,
    Refused(ToolError),
}

impl fmt::Debug for EditDecision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EditDecision::Apply(plan) => f.debug_tuple("Apply").field(plan).finish(),
            EditDecision::NoChange => f.write_str("NoChange"),
            EditDecision::Refused(e) => f.debug_tuple("Refused").field(&e.code()).finish(),
        }
    }
}

fn is_stripped(ch: char) -> bool {
    ch.is_control() || ch == '\u{2028}' || ch == '\u{2029}'
}

/// FNV-1a 64 over the bytes. Not a secret; it only lets an audit compare two old reasons.
fn fnv1a(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Length of a live mention at the start of `chars`: `@everyone`, `@here` (any case) or
/// `<@id>`, `<@!id>`, `<@&id>`, `<#id>` with ASCII digits.
fn mention_len(chars: &[char]) -> Option<usize> {
    match chars.first()? {
        '@' => ["@everyone", "@here"].iter().find_map(|word| {
            let n = word.len();
            let head = chars.get(..n)?;
            head.iter()
                .zip(word.chars())
                .all(|(a, b)| a.eq_ignore_ascii_case(&b))
                .then_some(n)
        }),
        '<' => {
            let start = match chars.get(1)? {
                '@' if matches!(chars.get(2), Some('!' | '&')) => 3,
                '@' | '#' => 2,
                _ => return None,
            };
            let digits = chars[start..]
                .iter()
                .take_while(|c| c.is_ascii_digit())
                .count();
            (digits > 0 && chars.get(start + digits) == Some(&'>')).then_some(start + digits + 1)
        }
        _ => None,
    }
}

/// Replace `@` with U+FF20 and `<`/`>` with U+2039/U+203A inside every live mention.
fn neutralise(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        if let Some(len) = mention_len(&chars[index..]) {
            for ch in &chars[index..index + len] {
                out.push(match ch {
                    '@' => '\u{ff20}',
                    '<' => '\u{2039}',
                    '>' => '\u{203a}',
                    other => *other,
                });
            }
            index += len;
        } else {
            out.push(chars[index]);
            index += 1;
        }
    }
    out
}

/// Decide a reason edit. First failing rule wins:
/// id 0 (`invalid_id`), another guild (`wrong_guild`), neither the case's moderator nor an
/// admin (`not_allowed`), a case older than [`EDIT_WINDOW_DAYS`] edited by a non-admin
/// (`admin_required`; exactly at the window is allowed), then the reason: control characters
/// are stripped, the rest trimmed, `reason_empty` below 1 char, `reason_too_long` above 512,
/// mentions neutralised. A result equal to the current reason is `NoChange`.
pub fn edit_reason(
    case: &CaseFacts,
    actor: &ActorFacts,
    new_reason: &str,
    now: i64,
) -> EditDecision {
    if actor.id == 0 || case.guild == 0 || actor.guild == 0 {
        return EditDecision::Refused(ToolError::InvalidId);
    }
    if case.guild != actor.guild {
        return EditDecision::Refused(ToolError::WrongGuild);
    }
    if actor.id != case.moderator && !actor.is_admin {
        return EditDecision::Refused(ToolError::NotAllowed);
    }
    let window = i128::from(EDIT_WINDOW_DAYS) * i128::from(SECONDS_PER_DAY);
    let age = i128::from(now) - i128::from(case.created_at);
    if age > window && !actor.is_admin {
        return EditDecision::Refused(ToolError::AdminRequired);
    }
    let stripped: String = new_reason.chars().filter(|c| !is_stripped(*c)).collect();
    let trimmed = stripped.trim();
    let chars = trimmed.chars().count();
    if chars < 1 {
        return EditDecision::Refused(ToolError::ReasonEmpty);
    }
    if chars > MAX_NEW_REASON_CHARS {
        return EditDecision::Refused(ToolError::ReasonTooLong);
    }
    let clean = neutralise(trimmed);
    if clean == case.reason {
        return EditDecision::NoChange;
    }
    EditDecision::Apply(EditPlan {
        new_reason: clean,
        history: HistoryEntry {
            old_len: to_u32(case.reason.chars().count()),
            old_hash: fnv1a(&case.reason),
            actor: actor.id,
            at: now,
        },
    })
}

// ---------------------------------------------------------------- export

/// One exported row: exactly these fields.
#[derive(Clone, PartialEq, Eq)]
pub struct ExportRow {
    pub case_no: u64,
    pub kind: Action,
    pub reason: String,
    pub created_at: i64,
    pub moderator: u64,
    pub expires_at: Option<i64>,
}

impl fmt::Debug for ExportRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExportRow")
            .field("kind", &self.kind.code())
            .finish_non_exhaustive()
    }
}

/// The rows of one member's export, in a deterministic order.
#[derive(Clone, PartialEq, Eq)]
pub struct ExportPlan {
    pub rows: Vec<ExportRow>,
}

impl fmt::Debug for ExportPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExportPlan")
            .field("rows", &self.rows.len())
            .finish()
    }
}

/// Shape the staff export of one member's cases.
///
/// Refused in order: requester id 0 or subject 0 (`invalid_id`), requester neither staff nor
/// admin (`not_staff`), the requester is the subject (`own_record`: that is the data-request
/// path, a different policy), more than 1,000 matching rows (`export_too_large`, never
/// truncated). Rows come only from the requester's guild and the subject, never from `Note`
/// cases (private notes), ordered by `(created_at, case_no)` ascending.
pub fn shape_export(
    cases: &[CaseFacts],
    subject: u64,
    requester: &ActorFacts,
) -> Result<ExportPlan, ToolError> {
    if requester.id == 0 || requester.guild == 0 || subject == 0 {
        return Err(ToolError::InvalidId);
    }
    if !requester.is_staff && !requester.is_admin {
        return Err(ToolError::NotStaff);
    }
    if requester.id == subject {
        return Err(ToolError::OwnRecord);
    }
    let mut matching: Vec<&CaseFacts> = cases
        .iter()
        .filter(|c| c.guild == requester.guild && c.subject == subject && c.kind != Action::Note)
        .collect();
    if matching.len() > MAX_EXPORT_ROWS {
        return Err(ToolError::ExportTooLarge);
    }
    matching.sort_by_key(|c| case_key(c));
    let rows = matching
        .into_iter()
        .map(|c| ExportRow {
            case_no: c.case_no,
            kind: c.kind,
            reason: c.reason.clone(),
            created_at: c.created_at,
            moderator: c.moderator,
            expires_at: c.expires_at,
        })
        .collect();
    Ok(ExportPlan { rows })
}

// ---------------------------------------------------------------- moderator activity

/// Case counts of one moderator.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ModeratorActivity {
    pub moderator: u64,
    pub total: u32,
    /// Indexed in `Action::ALL` order.
    pub by_kind: [u32; 6],
}

impl ModeratorActivity {
    /// Cases of `kind`.
    pub fn count(&self, kind: Action) -> u32 {
        Action::ALL
            .iter()
            .position(|a| *a == kind)
            .map_or(0, |i| self.by_kind[i])
    }
}

impl fmt::Debug for ModeratorActivity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModeratorActivity")
            .field("total", &self.total)
            .finish_non_exhaustive()
    }
}

/// Activity of the top moderators in a window.
#[derive(Clone, PartialEq, Eq)]
pub struct ActivitySummary {
    /// Most active first, ties by moderator id ascending.
    pub entries: Vec<ModeratorActivity>,
    pub refusal: Option<ToolError>,
}

impl fmt::Debug for ActivitySummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActivitySummary")
            .field("entries", &self.entries.len())
            .field("refusal", &self.refusal.map(|e| e.code()))
            .finish()
    }
}

fn refused_summary(error: ToolError) -> ActivitySummary {
    ActivitySummary {
        entries: Vec::new(),
        refusal: Some(error),
    }
}

/// Count cases per moderator and kind in `[from, to)`: a case at `from` is in, a case at
/// `to` is out. `from >= to` is `invalid_range`, `top` outside `1..=25` is `invalid_top`
/// (range first). Most cases first, ties by moderator id ascending; counters saturate. The
/// caller scopes the cases to one guild: this function has no guild input.
pub fn moderator_summary(cases: &[CaseFacts], from: i64, to: i64, top: u32) -> ActivitySummary {
    if from >= to {
        return refused_summary(ToolError::InvalidRange);
    }
    if !(MIN_TOP..=MAX_TOP).contains(&top) {
        return refused_summary(ToolError::InvalidTop);
    }
    let mut per: BTreeMap<u64, ModeratorActivity> = BTreeMap::new();
    for c in cases
        .iter()
        .filter(|c| c.created_at >= from && c.created_at < to)
    {
        let entry = per.entry(c.moderator).or_insert(ModeratorActivity {
            moderator: c.moderator,
            total: 0,
            by_kind: [0; 6],
        });
        bump(&mut entry.total);
        if let Some(i) = Action::ALL.iter().position(|a| *a == c.kind) {
            bump(&mut entry.by_kind[i]);
        }
    }
    let mut entries: Vec<ModeratorActivity> = per.into_values().collect();
    entries.sort_by(|a, b| {
        b.total
            .cmp(&a.total)
            .then_with(|| a.moderator.cmp(&b.moderator))
    });
    entries.truncate(top as usize);
    ActivitySummary {
        entries,
        refusal: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 2_000_000_000;
    const SENTINEL_ID: u64 = 987_654_321_012;
    const SENTINEL_TEXT: &str = "SENTINELTEXT";

    // ------------------------------------------------------------ helpers

    fn msg(id: u64, author: u64, created_at: i64) -> MessageFacts {
        MessageFacts {
            id,
            author,
            author_is_bot: false,
            created_at,
            pinned: false,
        }
    }

    fn req(count: u32) -> PurgeRequest {
        PurgeRequest {
            count,
            filter: PurgeFilter::Anyone,
            include_pinned: false,
            channel_protected: false,
        }
    }

    fn case(case_no: u64, created_at: i64) -> CaseFacts {
        CaseFacts {
            case_no,
            guild: 1,
            subject: 50,
            moderator: 7,
            kind: Action::Warn,
            reason: "spam".to_string(),
            created_at,
            expires_at: None,
        }
    }

    fn query(page: u32, per_page: u32) -> CaseQuery {
        CaseQuery {
            guild: 1,
            subject: None,
            kinds: KindSet::all(),
            page,
            per_page,
        }
    }

    fn actor(id: u64, staff: bool, admin: bool) -> ActorFacts {
        ActorFacts {
            id,
            guild: 1,
            is_staff: staff,
            is_admin: admin,
        }
    }

    fn nos(page: &CasePage) -> Vec<u64> {
        page.items.iter().map(|c| c.case_no).collect()
    }

    fn applied(d: EditDecision) -> EditPlan {
        match d {
            EditDecision::Apply(plan) => plan,
            other => panic!("expected Apply, got {other:?}"),
        }
    }

    fn refused(d: EditDecision) -> &'static str {
        match d {
            EditDecision::Refused(e) => e.code(),
            other => panic!("expected Refused, got {other:?}"),
        }
    }

    /// Tiny seeded generator (xorshift64*), no external crate.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    // ------------------------------------------------------------ code tables

    #[test]
    fn error_codes_are_pinned() {
        let got: Vec<&str> = ToolError::ALL.iter().map(|e| e.code()).collect();
        assert_eq!(
            got,
            vec![
                "count_out_of_range",
                "channel_protected",
                "invalid_id",
                "per_page_zero",
                "page_out_of_range",
                "reason_empty",
                "reason_too_long",
                "not_allowed",
                "wrong_guild",
                "admin_required",
                "not_staff",
                "own_record",
                "export_too_large",
                "invalid_range",
                "invalid_top",
            ]
        );
        for e in ToolError::ALL {
            assert_eq!(e.to_string(), e.code());
        }
    }

    /// Adding a variant without listing it in `ALL` and in the pinned table fails to compile
    /// here (no wildcard arm) or fails the length check.
    #[test]
    fn error_table_is_exhaustive() {
        fn slot(e: ToolError) -> usize {
            match e {
                ToolError::CountOutOfRange => 0,
                ToolError::ChannelProtected => 1,
                ToolError::InvalidId => 2,
                ToolError::PerPageZero => 3,
                ToolError::PageOutOfRange => 4,
                ToolError::ReasonEmpty => 5,
                ToolError::ReasonTooLong => 6,
                ToolError::NotAllowed => 7,
                ToolError::WrongGuild => 8,
                ToolError::AdminRequired => 9,
                ToolError::NotStaff => 10,
                ToolError::OwnRecord => 11,
                ToolError::ExportTooLarge => 12,
                ToolError::InvalidRange => 13,
                ToolError::InvalidTop => 14,
            }
        }
        for (i, e) in ToolError::ALL.iter().enumerate() {
            assert_eq!(slot(*e), i);
        }
    }

    #[test]
    fn constants_are_pinned() {
        assert_eq!(MIN_PURGE_COUNT, 1);
        assert_eq!(MAX_PURGE_COUNT, 100);
        assert_eq!(BULK_MAX_AGE_SECS, 1_209_600);
        assert_eq!(CLOCK_SKEW_SECS, 60);
        assert_eq!(MAX_PER_PAGE, 25);
        assert_eq!(MAX_NEW_REASON_CHARS, 512);
        assert_eq!(EDIT_WINDOW_DAYS, 30);
        assert_eq!(MAX_EXPORT_ROWS, 1000);
        assert_eq!((MIN_TOP, MAX_TOP), (1, 25));
    }

    // ------------------------------------------------------------ purge

    #[test]
    fn purge_count_boundaries() {
        let msgs: Vec<MessageFacts> = (1..=150).map(|i| msg(i, 5, NOW - i as i64)).collect();
        for bad in [0u32, 101, u32::MAX] {
            let plan = plan_purge(&req(bad), &msgs, NOW);
            assert_eq!(plan.refusal, Some(ToolError::CountOutOfRange), "{bad}");
            assert!(plan.delete_ids.is_empty());
            assert_eq!(plan.mode, PurgeMode::Nothing);
        }
        let one = plan_purge(&req(1), &msgs, NOW);
        assert_eq!(one.delete_ids, vec![1]);
        assert_eq!(one.mode, PurgeMode::Single);
        assert_eq!(one.refusal, None);
        let two = plan_purge(&req(2), &msgs, NOW);
        assert_eq!(two.delete_ids, vec![1, 2]);
        assert_eq!(two.mode, PurgeMode::Bulk);
        let hundred = plan_purge(&req(100), &msgs, NOW);
        assert_eq!(hundred.delete_ids.len(), 100);
        assert_eq!(hundred.delete_ids[99], 100);
        assert_eq!(hundred.mode, PurgeMode::Bulk);
    }

    #[test]
    fn purge_channel_protected_refuses_everything() {
        let mut r = req(5);
        r.channel_protected = true;
        let plan = plan_purge(&r, &[msg(1, 5, NOW)], NOW);
        assert_eq!(plan.refusal, Some(ToolError::ChannelProtected));
        assert!(plan.delete_ids.is_empty());
        assert_eq!(plan.mode, PurgeMode::Nothing);
        // A bad count is reported before the protection (documented order).
        r.count = 0;
        assert_eq!(
            plan_purge(&r, &[], NOW).refusal,
            Some(ToolError::CountOutOfRange)
        );
    }

    #[test]
    fn purge_fourteen_day_edge() {
        let msgs = [
            msg(1, 5, NOW - BULK_MAX_AGE_SECS),
            msg(2, 5, NOW - BULK_MAX_AGE_SECS - 1),
        ];
        let plan = plan_purge(&req(10), &msgs, NOW);
        assert_eq!(plan.delete_ids, vec![1]);
        assert_eq!(plan.skipped.too_old, 1);
        assert_eq!(plan.mode, PurgeMode::Single);
    }

    #[test]
    fn purge_clock_anomaly_edge() {
        let msgs = [msg(1, 5, NOW + 60), msg(2, 5, NOW + 61)];
        let plan = plan_purge(&req(10), &msgs, NOW);
        assert_eq!(plan.delete_ids, vec![1]);
        assert_eq!(plan.skipped.clock_anomaly, 1);
    }

    #[test]
    fn purge_pinned_skipped_unless_included() {
        let mut pinned = msg(1, 5, NOW - 10);
        pinned.pinned = true;
        let msgs = [pinned, msg(2, 5, NOW - 20)];
        let plan = plan_purge(&req(10), &msgs, NOW);
        assert_eq!(plan.delete_ids, vec![2]);
        assert_eq!(plan.skipped.pinned, 1);
        let mut r = req(10);
        r.include_pinned = true;
        let plan = plan_purge(&r, &msgs, NOW);
        assert_eq!(plan.delete_ids, vec![1, 2]);
        assert_eq!(plan.skipped.pinned, 0);
    }

    #[test]
    fn purge_skipped_messages_use_up_the_count() {
        let mut pinned = msg(3, 5, NOW - 1);
        pinned.pinned = true;
        let msgs = [
            pinned,
            msg(2, 5, NOW - 2),
            msg(1, 5, NOW - 3),
            msg(0, 5, NOW - 4),
        ];
        let plan = plan_purge(&req(3), &msgs, NOW);
        assert_eq!(plan.delete_ids, vec![2, 1]);
        assert_eq!(plan.skipped.pinned, 1);
    }

    #[test]
    fn purge_old_and_pinned_counts_as_too_old() {
        let mut m = msg(1, 5, NOW - BULK_MAX_AGE_SECS - 5);
        m.pinned = true;
        let plan = plan_purge(&req(5), &[m], NOW);
        assert_eq!(plan.skipped.too_old, 1);
        assert_eq!(plan.skipped.pinned, 0);
        assert_eq!(plan.mode, PurgeMode::Nothing);
    }

    #[test]
    fn purge_filter_applies_before_count() {
        let mut msgs = vec![
            msg(10, 1, NOW - 1),
            msg(11, 2, NOW - 2),
            msg(12, 1, NOW - 3),
        ];
        msgs.push(msg(13, 9, NOW - 4));
        msgs.push(msg(14, 9, NOW - 5));
        let mut r = req(2);
        r.filter = PurgeFilter::User(9);
        let plan = plan_purge(&r, &msgs, NOW);
        assert_eq!(plan.delete_ids, vec![13, 14]);
        r.filter = PurgeFilter::User(1);
        assert_eq!(plan_purge(&r, &msgs, NOW).delete_ids, vec![10, 12]);
        r.filter = PurgeFilter::User(77);
        assert_eq!(plan_purge(&r, &msgs, NOW).mode, PurgeMode::Nothing);
    }

    #[test]
    fn purge_bots_filter() {
        let mut bot = msg(2, 3, NOW - 2);
        bot.author_is_bot = true;
        let msgs = [msg(1, 4, NOW - 1), bot, msg(3, 4, NOW - 3)];
        let mut r = req(5);
        r.filter = PurgeFilter::Bots;
        let plan = plan_purge(&r, &msgs, NOW);
        assert_eq!(plan.delete_ids, vec![2]);
        assert_eq!(plan.mode, PurgeMode::Single);
    }

    #[test]
    fn purge_order_and_tie_break_are_deterministic() {
        let a = [msg(1, 5, NOW - 9), msg(3, 5, NOW - 9), msg(2, 5, NOW - 9)];
        let b = [a[2], a[0], a[1]];
        assert_eq!(plan_purge(&req(3), &a, NOW).delete_ids, vec![3, 2, 1]);
        assert_eq!(plan_purge(&req(3), &b, NOW).delete_ids, vec![3, 2, 1]);
        // created_at beats id.
        let c = [msg(100, 5, NOW - 50), msg(1, 5, NOW - 5)];
        assert_eq!(plan_purge(&req(2), &c, NOW).delete_ids, vec![1, 100]);
    }

    #[test]
    fn purge_duplicates_planned_once() {
        let msgs = [msg(5, 1, NOW - 1), msg(5, 1, NOW - 1), msg(6, 1, NOW - 2)];
        let plan = plan_purge(&req(5), &msgs, NOW);
        assert_eq!(plan.delete_ids, vec![5, 6]);
        assert_eq!(plan.skipped.duplicate, 1);
    }

    #[test]
    fn purge_empty_input_is_nothing() {
        let plan = plan_purge(&req(5), &[], NOW);
        assert_eq!(plan.mode, PurgeMode::Nothing);
        assert_eq!(plan.refusal, None);
        assert_eq!(plan.skipped, SkipCounts::default());
    }

    #[test]
    fn purge_extremes_do_not_panic() {
        let msgs = [
            msg(u64::MAX, u64::MAX, i64::MIN),
            msg(0, 0, i64::MAX),
            msg(1, 1, 0),
        ];
        for now in [i64::MIN, -1, 0, i64::MAX] {
            let plan = plan_purge(&req(100), &msgs, now);
            assert!(plan.delete_ids.len() <= 3);
        }
        // i64::MIN created_at is far older than 14 days at i64::MAX.
        let plan = plan_purge(&req(5), &[msg(1, 1, i64::MIN)], i64::MAX);
        assert_eq!(plan.skipped.too_old, 1);
        let plan = plan_purge(&req(5), &[msg(1, 1, i64::MAX)], i64::MIN);
        assert_eq!(plan.skipped.clock_anomaly, 1);
    }

    #[test]
    fn purge_summary_literal() {
        let mut p = plan_purge(&req(5), &[msg(1, 1, NOW), msg(2, 1, NOW - 1)], NOW);
        assert_eq!(
            summary(&p),
            "purge: mode=bulk planned=2 too_old=0 pinned=0 clock_anomaly=0 duplicate=0"
        );
        p.skipped = SkipCounts {
            too_old: 3,
            pinned: 2,
            clock_anomaly: 1,
            duplicate: 4,
        };
        p.delete_ids = vec![9];
        p.mode = PurgeMode::Single;
        assert_eq!(
            summary(&p),
            "purge: mode=single planned=1 too_old=3 pinned=2 clock_anomaly=1 duplicate=4"
        );
        let nothing = plan_purge(&req(5), &[], NOW);
        assert_eq!(
            summary(&nothing),
            "purge: mode=nothing planned=0 too_old=0 pinned=0 clock_anomaly=0 duplicate=0"
        );
        let mut r = req(0);
        r.channel_protected = true;
        assert_eq!(
            summary(&plan_purge(&r, &[], NOW)),
            "purge: refused code=count_out_of_range"
        );
        r.count = 3;
        assert_eq!(
            summary(&plan_purge(&r, &[], NOW)),
            "purge: refused code=channel_protected"
        );
    }

    // ------------------------------------------------------------ pages

    #[test]
    fn page_per_page_boundaries() {
        let cases: Vec<CaseFacts> = (1..=30).map(|n| case(n, 1000 + n as i64)).collect();
        assert_eq!(
            page_cases(&cases, &query(0, 0)).unwrap_err(),
            ToolError::PerPageZero
        );
        let one = page_cases(&cases, &query(0, 1)).unwrap();
        assert_eq!((nos(&one), one.pages, one.total), (vec![30], 30, 30));
        let full = page_cases(&cases, &query(0, 25)).unwrap();
        assert_eq!((full.items.len(), full.pages), (25, 2));
        let capped = page_cases(&cases, &query(0, 26)).unwrap();
        assert_eq!((capped.items.len(), capped.pages), (25, 2));
        let capped_huge = page_cases(&cases, &query(1, u32::MAX)).unwrap();
        assert_eq!(nos(&capped_huge), vec![5, 4, 3, 2, 1]);
    }

    #[test]
    fn page_order_newest_first_with_case_no_tie_break() {
        let cases = [case(1, 100), case(3, 200), case(2, 200), case(4, 50)];
        let page = page_cases(&cases, &query(0, 25)).unwrap();
        assert_eq!(nos(&page), vec![3, 2, 1, 4]);
    }

    #[test]
    fn page_out_of_range_is_refused() {
        let cases: Vec<CaseFacts> = (1..=25).map(|n| case(n, n as i64)).collect();
        assert!(page_cases(&cases, &query(0, 25)).is_ok());
        assert_eq!(
            page_cases(&cases, &query(1, 25)).unwrap_err(),
            ToolError::PageOutOfRange
        );
        assert_eq!(
            page_cases(&cases, &query(u32::MAX, 25)).unwrap_err(),
            ToolError::PageOutOfRange
        );
        let empty = page_cases(&[], &query(0, 25)).unwrap();
        assert_eq!((empty.items.len(), empty.total, empty.pages), (0, 0, 0));
        assert_eq!(
            page_cases(&[], &query(1, 25)).unwrap_err(),
            ToolError::PageOutOfRange
        );
    }

    #[test]
    fn page_guild_subject_and_kind_filters() {
        let mut other_guild = case(1, 10);
        other_guild.guild = 2;
        let mut other_subject = case(2, 20);
        other_subject.subject = 51;
        let mut ban = case(3, 30);
        ban.kind = Action::Ban;
        let cases = [other_guild, other_subject, ban, case(4, 40)];
        assert_eq!(
            nos(&page_cases(&cases, &query(0, 25)).unwrap()),
            vec![4, 3, 2]
        );
        let mut q = query(0, 25);
        q.subject = Some(50);
        assert_eq!(nos(&page_cases(&cases, &q).unwrap()), vec![4, 3]);
        q.kinds = KindSet::of(&[Action::Ban]);
        assert_eq!(nos(&page_cases(&cases, &q).unwrap()), vec![3]);
        q.kinds = KindSet::NONE;
        let none = page_cases(&cases, &q).unwrap();
        assert_eq!((none.items.len(), none.pages), (0, 0));
        q.kinds = KindSet::of(&[Action::Warn, Action::Ban]);
        q.guild = 2;
        q.subject = None;
        assert_eq!(nos(&page_cases(&cases, &q).unwrap()), vec![1]);
        q.guild = 0;
        assert_eq!(page_cases(&cases, &q).unwrap_err(), ToolError::InvalidId);
    }

    #[test]
    fn kind_set_membership() {
        let set = KindSet::of(&[Action::Kick, Action::Note]);
        for a in Action::ALL {
            assert_eq!(set.contains(a), a == Action::Kick || a == Action::Note);
            assert!(KindSet::all().contains(a));
            assert!(!KindSet::NONE.contains(a));
        }
    }

    // ------------------------------------------------------------ edit

    fn old_case(created_at: i64) -> CaseFacts {
        case(9, created_at)
    }

    #[test]
    fn edit_owner_and_admin_allowed_others_refused() {
        let c = old_case(NOW - 10);
        let owner = applied(edit_reason(&c, &actor(7, true, false), "new reason", NOW));
        assert_eq!(owner.new_reason, "new reason");
        applied(edit_reason(&c, &actor(8, true, true), "new reason", NOW));
        for a in [
            actor(8, true, false),
            actor(8, false, false),
            actor(0, true, true),
        ] {
            assert!(matches!(
                edit_reason(&c, &a, "new reason", NOW),
                EditDecision::Refused(_)
            ));
        }
        assert_eq!(
            refused(edit_reason(&c, &actor(8, true, false), "x", NOW)),
            "not_allowed"
        );
        assert_eq!(
            refused(edit_reason(&c, &actor(0, true, true), "x", NOW)),
            "invalid_id"
        );
        let mut foreign = actor(8, true, true);
        foreign.guild = 2;
        assert_eq!(refused(edit_reason(&c, &foreign, "x", NOW)), "wrong_guild");
    }

    #[test]
    fn edit_reason_length_boundaries() {
        let c = old_case(NOW);
        let a = actor(7, true, false);
        assert_eq!(refused(edit_reason(&c, &a, "", NOW)), "reason_empty");
        assert_eq!(refused(edit_reason(&c, &a, " \t\n ", NOW)), "reason_empty");
        assert_eq!(
            refused(edit_reason(&c, &a, "\u{0}\u{7}", NOW)),
            "reason_empty"
        );
        assert_eq!(applied(edit_reason(&c, &a, "x", NOW)).new_reason, "x");
        let ok = "a".repeat(512);
        assert_eq!(applied(edit_reason(&c, &a, &ok, NOW)).new_reason, ok);
        let padded = format!("  {ok}  ");
        assert_eq!(applied(edit_reason(&c, &a, &padded, NOW)).new_reason, ok);
        let too_long = "a".repeat(513);
        assert_eq!(
            refused(edit_reason(&c, &a, &too_long, NOW)),
            "reason_too_long"
        );
        // Chars, not bytes.
        let wide = "é".repeat(512);
        assert_eq!(applied(edit_reason(&c, &a, &wide, NOW)).new_reason, wide);
        let wide_long = "é".repeat(513);
        assert_eq!(
            refused(edit_reason(&c, &a, &wide_long, NOW)),
            "reason_too_long"
        );
    }

    #[test]
    fn edit_strips_controls_and_trims() {
        let c = old_case(NOW);
        let a = actor(7, true, false);
        let plan = applied(edit_reason(
            &c,
            &a,
            "\u{0}  hel\u{7}lo\u{2028}wor\nld \u{0}",
            NOW,
        ));
        assert_eq!(plan.new_reason, "helloworld");
        // 512 chars once controls are removed.
        let text = format!("{}{}", "a".repeat(512), "\u{0}".repeat(1000));
        assert_eq!(
            applied(edit_reason(&c, &a, &text, NOW)).new_reason.len(),
            512
        );
    }

    fn has_live_ping(text: &str) -> bool {
        let lower = text.to_ascii_lowercase();
        lower.contains("@everyone")
            || lower.contains("@here")
            || lower.contains("<@")
            || lower.contains("<#")
    }

    #[test]
    fn edit_neutralises_mentions() {
        let c = old_case(NOW);
        let a = actor(7, true, false);
        let cases = [
            ("stop @everyone now", "stop \u{ff20}everyone now"),
            ("@here", "\u{ff20}here"),
            ("@EVERYONE", "\u{ff20}EVERYONE"),
            ("<@123>", "\u{2039}\u{ff20}123\u{203a}"),
            ("<@!123>", "\u{2039}\u{ff20}!123\u{203a}"),
            ("<@&123>", "\u{2039}\u{ff20}&123\u{203a}"),
            ("<#123>", "\u{2039}#123\u{203a}"),
            ("ok@everyone", "ok\u{ff20}everyone"),
            (
                "a@b.c <not a mention> <@abc>",
                "a@b.c <not a mention> <@abc>",
            ),
        ];
        for (input, want) in cases {
            let plan = applied(edit_reason(&c, &a, input, NOW));
            assert_eq!(plan.new_reason, want, "{input}");
            if want != input {
                assert!(!has_live_ping(&plan.new_reason), "{input}");
            }
        }
        // "<@abc>" is not a live mention syntax, so it stays; the others are all neutralised.
    }

    #[test]
    fn edit_unchanged_is_no_change() {
        let c = old_case(NOW);
        let a = actor(7, true, false);
        assert_eq!(edit_reason(&c, &a, "spam", NOW), EditDecision::NoChange);
        assert_eq!(
            edit_reason(&c, &a, "  spam \n", NOW),
            EditDecision::NoChange
        );
        assert_eq!(
            edit_reason(&c, &a, "sp\u{0}am", NOW),
            EditDecision::NoChange
        );
        assert!(matches!(
            edit_reason(&c, &a, "Spam", NOW),
            EditDecision::Apply(_)
        ));
    }

    #[test]
    fn edit_window_boundary() {
        let window = i64::from(EDIT_WINDOW_DAYS) * SECONDS_PER_DAY;
        let at_edge = old_case(NOW - window);
        let past = old_case(NOW - window - 1);
        let owner = actor(7, true, false);
        let admin = actor(8, true, true);
        applied(edit_reason(&at_edge, &owner, "new", NOW));
        assert_eq!(
            refused(edit_reason(&past, &owner, "new", NOW)),
            "admin_required"
        );
        // Not owner, not admin on an old case: the permission check comes first.
        assert_eq!(
            refused(edit_reason(&past, &actor(9, true, false), "new", NOW)),
            "not_allowed"
        );
        applied(edit_reason(&past, &admin, "new", NOW));
        // A case from the future of `now` is never "too old".
        applied(edit_reason(&old_case(NOW + 5), &owner, "new", NOW));
    }

    #[test]
    fn edit_history_entry_carries_no_text() {
        let mut c = old_case(NOW);
        c.reason = format!("{SENTINEL_TEXT} é");
        let plan = applied(edit_reason(&c, &actor(7, true, false), "fresh", NOW + 3));
        assert_eq!(plan.history.old_len, 14);
        assert_eq!(plan.history.actor, 7);
        assert_eq!(plan.history.at, NOW + 3);
        let mut d = c.clone();
        d.reason = "other".to_string();
        let plan2 = applied(edit_reason(&d, &actor(7, true, false), "fresh", NOW));
        assert_ne!(plan.history.old_hash, plan2.history.old_hash);
        assert_eq!(plan2.history.old_len, 5);
        let again = applied(edit_reason(&c, &actor(7, true, false), "fresh", NOW + 3));
        assert_eq!(again.history, plan.history);
        // FNV-1a 64 of "spam".
        let spam = applied(edit_reason(
            &old_case(NOW),
            &actor(7, true, false),
            "x",
            NOW,
        ));
        assert_eq!(spam.history.old_hash, 0x8b7d_bd19_093c_cbc8);
        assert_eq!(spam.history.old_len, 4);
    }

    #[test]
    fn edit_total_for_hostile_input() {
        let c = old_case(NOW);
        let a = actor(7, true, false);
        let ten_mb = "x".repeat(10 * 1024 * 1024);
        assert_eq!(
            refused(edit_reason(&c, &a, &ten_mb, NOW)),
            "reason_too_long"
        );
        let nuls = "\u{0}".repeat(10 * 1024 * 1024);
        assert_eq!(refused(edit_reason(&c, &a, &nuls, NOW)), "reason_empty");
        let marks = format!("e{}", "\u{301}".repeat(511));
        assert_eq!(applied(edit_reason(&c, &a, &marks, NOW)).new_reason, marks);
        let at_signs = "@".repeat(512);
        assert_eq!(
            applied(edit_reason(&c, &a, &at_signs, NOW)).new_reason,
            at_signs
        );
        let mut old = old_case(i64::MIN);
        old.reason = ten_mb;
        let admin = actor(8, true, true);
        for now in [i64::MIN, 0, i64::MAX] {
            let _ = edit_reason(&old, &admin, "x", now);
        }
        let mut huge = old_case(0);
        huge.moderator = u64::MAX;
        let _ = edit_reason(&huge, &actor(u64::MAX, true, false), "x", i64::MAX);
    }

    // ------------------------------------------------------------ export

    #[test]
    fn export_requires_staff_or_admin() {
        let cases = [case(1, 10)];
        for a in [actor(8, false, false), actor(0, true, true)] {
            assert!(shape_export(&cases, 50, &a).is_err());
        }
        assert_eq!(
            shape_export(&cases, 50, &actor(8, false, false)).unwrap_err(),
            ToolError::NotStaff
        );
        assert_eq!(
            shape_export(&cases, 50, &actor(0, true, true)).unwrap_err(),
            ToolError::InvalidId
        );
        assert_eq!(
            shape_export(&cases, 50, &actor(8, true, false))
                .unwrap()
                .rows
                .len(),
            1
        );
        assert_eq!(
            shape_export(&cases, 50, &actor(8, false, true))
                .unwrap()
                .rows
                .len(),
            1
        );
        assert_eq!(
            shape_export(&cases, 0, &actor(8, true, true)).unwrap_err(),
            ToolError::InvalidId
        );
    }

    #[test]
    fn export_own_record_is_refused() {
        let cases = [case(1, 10)];
        assert_eq!(
            shape_export(&cases, 50, &actor(50, true, true)).unwrap_err(),
            ToolError::OwnRecord
        );
        // A non-staff requester is told not_staff first.
        assert_eq!(
            shape_export(&cases, 50, &actor(50, false, false)).unwrap_err(),
            ToolError::NotStaff
        );
    }

    #[test]
    fn export_row_limit_boundary() {
        let cases: Vec<CaseFacts> = (1..=1001).map(|n| case(n, n as i64)).collect();
        let staff = actor(8, true, false);
        let ok = shape_export(&cases[..1000], 50, &staff).unwrap();
        assert_eq!(ok.rows.len(), 1000);
        assert_eq!(
            shape_export(&cases, 50, &staff).unwrap_err(),
            ToolError::ExportTooLarge
        );
        // Other members' rows do not count towards the limit.
        let mut mixed = cases.clone();
        for c in mixed.iter_mut().take(500) {
            c.subject = 51;
        }
        assert_eq!(shape_export(&mixed, 50, &staff).unwrap().rows.len(), 501);
    }

    #[test]
    fn export_rows_have_exactly_the_listed_fields() {
        let mut c = case(4, 100);
        c.kind = Action::Timeout;
        c.reason = "r".to_string();
        c.expires_at = Some(160);
        let plan = shape_export(&[c], 50, &actor(8, true, false)).unwrap();
        // Exhaustive destructuring: a new field breaks the build here.
        let ExportRow {
            case_no,
            kind,
            reason,
            created_at,
            moderator,
            expires_at,
        } = plan.rows[0].clone();
        assert_eq!(
            (
                case_no,
                kind,
                reason.as_str(),
                created_at,
                moderator,
                expires_at
            ),
            (4, Action::Timeout, "r", 100, 7, Some(160))
        );
    }

    #[test]
    fn export_excludes_other_members_guilds_and_notes_and_orders() {
        let mut other_guild = case(1, 10);
        other_guild.guild = 2;
        let mut other_subject = case(2, 20);
        other_subject.subject = 51;
        let mut note = case(3, 30);
        note.kind = Action::Note;
        let cases = [
            case(6, 300),
            other_guild,
            other_subject,
            note,
            case(5, 300),
            case(4, 100),
        ];
        let plan = shape_export(&cases, 50, &actor(8, true, false)).unwrap();
        let order: Vec<u64> = plan.rows.iter().map(|r| r.case_no).collect();
        assert_eq!(order, vec![4, 5, 6]);
        let mut shuffled = cases.to_vec();
        shuffled.reverse();
        assert_eq!(
            shape_export(&shuffled, 50, &actor(8, true, false)).unwrap(),
            plan
        );
    }

    // ------------------------------------------------------------ activity

    fn by(moderator: u64, kind: Action, created_at: i64) -> CaseFacts {
        let mut c = case(1, created_at);
        c.moderator = moderator;
        c.kind = kind;
        c
    }

    #[test]
    fn activity_window_is_half_open() {
        let cases = [
            by(1, Action::Warn, 99),
            by(1, Action::Warn, 100),
            by(1, Action::Warn, 199),
            by(1, Action::Warn, 200),
        ];
        let s = moderator_summary(&cases, 100, 200, 5);
        assert_eq!(s.refusal, None);
        assert_eq!(s.entries.len(), 1);
        assert_eq!(s.entries[0].total, 2);
    }

    #[test]
    fn activity_range_and_top_boundaries() {
        let cases = [by(1, Action::Warn, 5)];
        for (from, to) in [(10, 10), (11, 10), (i64::MAX, i64::MIN)] {
            let s = moderator_summary(&cases, from, to, 5);
            assert_eq!(s.refusal, Some(ToolError::InvalidRange));
            assert!(s.entries.is_empty());
        }
        for top in [0u32, 26, u32::MAX] {
            let s = moderator_summary(&cases, 0, 10, top);
            assert_eq!(s.refusal, Some(ToolError::InvalidTop), "{top}");
            assert!(s.entries.is_empty());
        }
        assert_eq!(moderator_summary(&cases, 0, 10, 1).refusal, None);
        assert_eq!(moderator_summary(&cases, 0, 10, 25).refusal, None);
        assert_eq!(
            moderator_summary(&cases, i64::MIN, i64::MAX, 25)
                .entries
                .len(),
            1
        );
    }

    #[test]
    fn activity_counts_per_kind_and_orders_with_tie_break() {
        let cases = [
            by(30, Action::Warn, 1),
            by(30, Action::Ban, 2),
            by(10, Action::Warn, 3),
            by(10, Action::Kick, 4),
            by(20, Action::Warn, 5),
            by(40, Action::Warn, 6),
            by(40, Action::Warn, 7),
            by(40, Action::Note, 8),
        ];
        let s = moderator_summary(&cases, 0, 100, 25);
        let ids: Vec<u64> = s.entries.iter().map(|e| e.moderator).collect();
        assert_eq!(ids, vec![40, 10, 30, 20]);
        let top = &s.entries[0];
        assert_eq!(top.total, 3);
        assert_eq!(top.count(Action::Warn), 2);
        assert_eq!(top.count(Action::Note), 1);
        assert_eq!(top.count(Action::Ban), 0);
        assert_eq!(s.entries[1].count(Action::Kick), 1);
        let cut = moderator_summary(&cases, 0, 100, 2);
        let ids: Vec<u64> = cut.entries.iter().map(|e| e.moderator).collect();
        assert_eq!(ids, vec![40, 10]);
        let mut reversed = cases.to_vec();
        reversed.reverse();
        assert_eq!(moderator_summary(&reversed, 0, 100, 25), s);
    }

    #[test]
    fn activity_invalid_range_is_reported_before_invalid_top() {
        let s = moderator_summary(&[], 10, 10, 0);
        assert_eq!(s.refusal, Some(ToolError::InvalidRange));
    }

    #[test]
    fn counters_saturate() {
        let mut n = u32::MAX - 1;
        bump(&mut n);
        assert_eq!(n, u32::MAX);
        bump(&mut n);
        assert_eq!(n, u32::MAX);
        assert_eq!(to_u32(usize::MAX), u32::MAX);
    }

    #[test]
    fn empty_mention_brackets_are_not_mentions() {
        let c = old_case(NOW);
        let a = actor(7, true, false);
        for text in ["<@>", "<#>", "<@!>", "<@&>", "<@12", "@eve", "@her"] {
            assert_eq!(applied(edit_reason(&c, &a, text, NOW)).new_reason, text);
        }
    }

    #[test]
    fn activity_empty_input() {
        let s = moderator_summary(&[], 0, 10, 5);
        assert!(s.entries.is_empty());
        assert_eq!(s.refusal, None);
    }

    // ------------------------------------------------------------ privacy

    #[test]
    fn debug_and_errors_never_show_ids_or_text() {
        let id = SENTINEL_ID;
        let mut c = case(id, id as i64);
        c.guild = id;
        c.subject = id;
        c.moderator = id;
        c.reason = SENTINEL_TEXT.to_string();
        c.expires_at = Some(id as i64);
        let a = ActorFacts {
            id,
            guild: id,
            is_staff: true,
            is_admin: true,
        };
        let m = MessageFacts {
            id,
            author: id,
            author_is_bot: false,
            created_at: id as i64,
            pinned: false,
        };
        let request = PurgeRequest {
            count: 3,
            filter: PurgeFilter::User(id),
            include_pinned: false,
            channel_protected: false,
        };
        let q = CaseQuery {
            guild: id,
            subject: Some(id),
            kinds: KindSet::all(),
            page: 0,
            per_page: 25,
        };
        let mut c2 = c.clone();
        c2.reason = "different".to_string();
        let mut dump = vec![
            format!("{c:?}"),
            format!("{a:?}"),
            format!("{m:?}"),
            format!("{request:?}"),
            format!("{:?}", request.filter),
            format!("{q:?}"),
            format!("{:?}", plan_purge(&request, &[m], i64::MAX)),
            format!("{:?}", plan_purge(&req(5), &[m], m.created_at)),
        ];
        let page = CasePage {
            items: vec![c.clone()],
            total: 1,
            page: 0,
            pages: 1,
        };
        dump.push(format!("{page:?}"));
        let plan = applied(edit_reason(&c2, &a, SENTINEL_TEXT, NOW));
        dump.push(format!("{plan:?}"));
        dump.push(format!("{:?}", EditDecision::Apply(plan.clone())));
        dump.push(format!("{:?}", plan.history));
        dump.push(format!("{:?}", edit_reason(&c, &a, "other", NOW)));
        let exporter = ActorFacts { id: 5, ..a };
        let export = shape_export(&[c.clone()], id, &exporter).unwrap();
        assert_eq!(export.rows.len(), 1);
        dump.push(format!("{export:?}"));
        dump.push(format!("{:?}", export.rows[0]));
        let s = moderator_summary(&[c.clone()], 0, i64::MAX, 5);
        dump.push(format!("{s:?}"));
        dump.push(format!("{:?}", s.entries[0]));
        dump.push(summary(&plan_purge(&request, &[m], i64::MAX)));
        for e in ToolError::ALL {
            dump.push(format!("{e:?} {e}"));
        }
        for text in &dump {
            assert!(!text.contains(&id.to_string()), "{text}");
            assert!(!text.contains(SENTINEL_TEXT), "{text}");
        }
    }

    // ------------------------------------------------------------ seeded sweep

    #[test]
    fn seeded_sweep_purge_invariants() {
        let mut rng = Rng(0x5eed_0001);
        for round in 0..2_000u64 {
            let n = rng.below(40) as usize;
            let msgs: Vec<MessageFacts> = (0..n)
                .map(|_| MessageFacts {
                    id: rng.below(60),
                    author: rng.below(4),
                    author_is_bot: rng.below(3) == 0,
                    created_at: NOW + rng.below(3_000_000) as i64 - 2_000_000,
                    pinned: rng.below(4) == 0,
                })
                .collect();
            let filter = match rng.below(3) {
                0 => PurgeFilter::Anyone,
                1 => PurgeFilter::User(rng.below(4)),
                _ => PurgeFilter::Bots,
            };
            let r = PurgeRequest {
                count: rng.below(110) as u32,
                filter,
                include_pinned: rng.below(2) == 0,
                channel_protected: round % 17 == 0,
            };
            let plan = plan_purge(&r, &msgs, NOW);
            if plan.refusal.is_some() {
                assert!(plan.delete_ids.is_empty());
                continue;
            }
            assert!(plan.delete_ids.len() <= r.count as usize);
            let mut seen = HashSet::new();
            for id in &plan.delete_ids {
                assert!(seen.insert(*id), "duplicate");
                // Every planned id has at least one fact that satisfies every rule.
                assert!(msgs.iter().any(|m| {
                    m.id == *id
                        && NOW - m.created_at <= BULK_MAX_AGE_SECS
                        && m.created_at - NOW <= CLOCK_SKEW_SECS
                        && (r.include_pinned || !m.pinned)
                        && match r.filter {
                            PurgeFilter::Anyone => true,
                            PurgeFilter::User(u) => m.author == u,
                            PurgeFilter::Bots => m.author_is_bot,
                        }
                }));
            }
            let expected_mode = match plan.delete_ids.len() {
                0 => PurgeMode::Nothing,
                1 => PurgeMode::Single,
                _ => PurgeMode::Bulk,
            };
            assert_eq!(plan.mode, expected_mode);
            let mut shuffled = msgs.clone();
            shuffled.reverse();
            assert_eq!(plan_purge(&r, &shuffled, NOW).delete_ids, plan.delete_ids);
        }
    }

    #[test]
    fn seeded_sweep_pages_partition_exactly() {
        let mut rng = Rng(0x5eed_0002);
        let cases: Vec<CaseFacts> = (0..20_000u64)
            .map(|n| CaseFacts {
                case_no: n + 1,
                guild: 1 + rng.below(3),
                subject: 1 + rng.below(5),
                moderator: 1 + rng.below(9),
                kind: Action::ALL[rng.below(6) as usize],
                reason: String::new(),
                created_at: rng.below(500) as i64,
                expires_at: None,
            })
            .collect();
        for per_page in [1u32, 7, 25, 100] {
            let mut q = query(0, per_page);
            q.subject = Some(2);
            q.kinds = KindSet::of(&[Action::Warn, Action::Ban, Action::Kick]);
            let first = page_cases(&cases, &q).unwrap();
            let effective = per_page.min(25) as usize;
            let mut collected: Vec<u64> = Vec::new();
            for p in 0..first.pages {
                q.page = p;
                let page = page_cases(&cases, &q).unwrap();
                assert!(page.items.len() <= effective);
                assert_eq!(page.total, first.total);
                collected.extend(nos(&page));
            }
            q.page = first.pages;
            assert_eq!(
                page_cases(&cases, &q).unwrap_err(),
                ToolError::PageOutOfRange
            );
            let mut want: Vec<&CaseFacts> = cases
                .iter()
                .filter(|c| {
                    c.guild == 1
                        && c.subject == 2
                        && matches!(c.kind, Action::Warn | Action::Ban | Action::Kick)
                })
                .collect();
            want.sort_by_key(|a| std::cmp::Reverse((a.created_at, a.case_no)));
            let want: Vec<u64> = want.iter().map(|c| c.case_no).collect();
            assert_eq!(
                collected, want,
                "pages partition the filtered list in order"
            );
            assert_eq!(collected.len(), first.total);
        }
    }

    #[test]
    fn seeded_sweep_edit_and_export() {
        let mut rng = Rng(0x5eed_0003);
        for _ in 0..20_000 {
            let mut c = case(rng.below(100), NOW - rng.below(5_000_000) as i64);
            c.moderator = 1 + rng.below(5);
            let a = ActorFacts {
                id: rng.below(7),
                guild: 1,
                is_staff: rng.below(2) == 0,
                is_admin: rng.below(4) == 0,
            };
            let d = edit_reason(&c, &a, "new text", NOW);
            if a.id != c.moderator && !a.is_admin {
                assert!(matches!(d, EditDecision::Refused(_)));
            }
            if a.id == 0 {
                assert!(matches!(d, EditDecision::Refused(_)));
            }
        }
        let cases: Vec<CaseFacts> = (0..20_000u64)
            .map(|n| {
                let mut c = case(n + 1, rng.below(1_000) as i64);
                c.subject = 1 + rng.below(40);
                c
            })
            .collect();
        for subject in 1..=40u64 {
            if let Ok(plan) = shape_export(&cases, subject, &actor(99, true, false)) {
                assert!(plan.rows.len() <= MAX_EXPORT_ROWS);
                assert!(plan.rows.iter().all(|r| {
                    cases
                        .iter()
                        .any(|c| c.case_no == r.case_no && c.subject == subject)
                }));
            }
        }
    }
}
