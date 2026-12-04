//! Pure stats-history policy (ST3).
//!
//! Aggregate counts only: joins, leaves, end-of-day member totals, and emoji or
//! sticker use counts. No member id, name, or message text is an input or a field.
//! No serenity type, no clock read, no I/O, no randomness. Time is an injected
//! Unix second. Settings come from a lookup closure.
//!
//! A day later than `now + 1` is clamped. A `now` step of more than
//! [`MAX_CLOCK_JUMP_DAYS`] is not applied, so a spike cannot become the
//! retention anchor. An accepted anchor is the newest stored day and does not
//! move backwards. Three agreeing backward observations adopt that clock.

use std::collections::BTreeMap;
use std::fmt;

use crate::settings::{parse_duration_secs, parse_mode, Mode};

/// `STATSHIST_MODE`: `off`, `shadow`, or `live`. Default `off`.
pub const KEY_MODE: &str = "STATSHIST_MODE";
/// `STATSHIST_RETENTION_DAYS`. Default 365, accepted range 30..=1095.
pub const KEY_RETENTION_DAYS: &str = "STATSHIST_RETENTION_DAYS";
/// `STATSHIST_EMOJI_CAP`. Default 500, accepted range 50..=2000.
pub const KEY_EMOJI_CAP: &str = "STATSHIST_EMOJI_CAP";
/// `STATSHIST_DEFAULT_RANGE_DAYS`. Default 30, accepted range 1..=365.
pub const KEY_DEFAULT_RANGE_DAYS: &str = "STATSHIST_DEFAULT_RANGE_DAYS";

/// Default retention when the key is unset or refused.
pub const DEFAULT_RETENTION_DAYS: u32 = 365;
/// Smallest accepted retention.
pub const MIN_RETENTION_DAYS: u32 = 30;
/// Largest accepted retention.
pub const MAX_RETENTION_DAYS: u32 = 1095;
/// Default distinct emoji and sticker ids tracked.
pub const DEFAULT_EMOJI_CAP: u32 = 500;
/// Smallest accepted emoji/sticker cap.
pub const MIN_EMOJI_CAP: u32 = 50;
/// Largest accepted emoji/sticker cap.
pub const MAX_EMOJI_CAP: u32 = 2000;
/// Default chart span in days.
pub const DEFAULT_RANGE_DAYS: u32 = 30;
/// Smallest series length.
pub const MIN_RANGE_DAYS: u32 = 1;
/// Largest accepted default range.
pub const MAX_RANGE_DAYS: u32 = 365;
/// Seconds in one UTC day. Day index is `at.div_euclid(SECONDS_PER_DAY)`.
pub const SECONDS_PER_DAY: i64 = 86_400;
/// Largest `n` [`top`] will return.
pub const MAX_TOP: u32 = 25;
/// A recorded day may be at most this many days past the caller `now`.
pub const FUTURE_SLACK_DAYS: i64 = 1;
/// Largest plausible step of `now`, in days. Exactly this is accepted; one more
/// is a clock fault. Above max retention so a long downtime still ages out,
/// and far below an `i64::MAX` spike.
pub const MAX_CLOCK_JUMP_DAYS: i64 = 4_096;
/// Backward observations, each beyond [`MAX_CLOCK_JUMP_DAYS`] and within that
/// bound of each other, before that clock is adopted. A forward jump never
/// adopts, so a repeated spike cannot become the anchor.
pub const CLOCK_ADOPT_HITS: u8 = 3;
/// Longest accepted opaque id, in bytes. One more is refused.
pub const MAX_OPAQUE_ID_LEN: usize = 32;

/// A `now` jump that was not applied. The raw timestamp is never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockFault {
    /// `now` moved forward by more than [`MAX_CLOCK_JUMP_DAYS`].
    FutureJump,
    /// `now` moved backward by more than [`MAX_CLOCK_JUMP_DAYS`].
    BackwardJump,
}

impl ClockFault {
    /// Stable code: `clock_future_jump` or `clock_backward_jump`.
    pub fn code(self) -> &'static str {
        match self {
            Self::FutureJump => "clock_future_jump",
            Self::BackwardJump => "clock_backward_jump",
        }
    }
}

/// Why an opaque id was not stored. The raw id is never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdFault {
    /// Empty string.
    Empty,
    /// Longer than [`MAX_OPAQUE_ID_LEN`] bytes.
    TooLong,
    /// A byte outside ASCII alphanumeric or underscore.
    Charset,
}

impl IdFault {
    /// Stable code: `id_empty`, `id_too_long`, or `id_charset`.
    pub fn code(self) -> &'static str {
        match self {
            Self::Empty => "id_empty",
            Self::TooLong => "id_too_long",
            Self::Charset => "id_charset",
        }
    }
}

/// Parsed `STATSHIST_*` settings. A refused value is replaced by the default and
/// the key name is recorded. The raw value is never stored.
#[derive(Clone, PartialEq, Eq)]
pub struct HistorySettings {
    mode: Mode,
    retention_days: u32,
    emoji_cap: u32,
    default_range_days: u32,
    invalid_keys: Vec<&'static str>,
}

impl fmt::Debug for HistorySettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HistorySettings")
            .field("mode", &self.mode_code())
            .field("retention_days", &self.retention_days)
            .field("emoji_cap", &self.emoji_cap)
            .field("default_range_days", &self.default_range_days)
            .field("invalid_keys", &self.invalid_keys)
            .finish()
    }
}

impl HistorySettings {
    /// Read every `STATSHIST_*` key. Unset or blank is the default. A present bad
    /// value is the default and names the key only. An unknown mode is off.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let mut invalid_keys = Vec::new();
        Self {
            mode: mode_from(&lookup, &mut invalid_keys),
            retention_days: bounded_u32(
                &lookup,
                KEY_RETENTION_DAYS,
                DEFAULT_RETENTION_DAYS,
                MIN_RETENTION_DAYS,
                MAX_RETENTION_DAYS,
                &mut invalid_keys,
            ),
            emoji_cap: bounded_u32(
                &lookup,
                KEY_EMOJI_CAP,
                DEFAULT_EMOJI_CAP,
                MIN_EMOJI_CAP,
                MAX_EMOJI_CAP,
                &mut invalid_keys,
            ),
            default_range_days: bounded_u32(
                &lookup,
                KEY_DEFAULT_RANGE_DAYS,
                DEFAULT_RANGE_DAYS,
                MIN_RANGE_DAYS,
                MAX_RANGE_DAYS,
                &mut invalid_keys,
            ),
            invalid_keys,
        }
    }

    /// Requested mode. Unknown or unset is [`Mode::Off`].
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Stable mode code: `off`, `shadow`, or `live`.
    pub fn mode_code(&self) -> &'static str {
        match self.mode {
            Mode::Off => "off",
            Mode::Shadow => "shadow",
            Mode::Live => "live",
        }
    }

    /// Retention in days, already inside 30..=1095.
    pub fn retention_days(&self) -> u32 {
        self.retention_days
    }

    /// Distinct emoji and sticker ids tracked, already inside 50..=2000.
    pub fn emoji_cap(&self) -> u32 {
        self.emoji_cap
    }

    /// Default chart span, already inside 1..=365.
    pub fn default_range_days(&self) -> u32 {
        self.default_range_days
    }

    /// Keys whose present value was refused. Names only, in parse order.
    pub fn invalid_keys(&self) -> &[&'static str] {
        &self.invalid_keys
    }
}

/// One UTC day of aggregate member movement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DailyPoint {
    /// Days since the Unix epoch, `at.div_euclid(86_400)`.
    pub day: i64,
    /// Joins recorded on this day. Saturates at `u32::MAX`.
    pub joins: u32,
    /// Leaves recorded on this day. Saturates at `u32::MAX`.
    pub leaves: u32,
    /// Last member-total snapshot for this day. Never invented.
    pub members_end: Option<u32>,
}

/// Bounded per-day history. Days are keyed in a `BTreeMap`.
#[derive(Clone, PartialEq, Eq)]
pub struct History {
    points: BTreeMap<i64, DailyPoint>,
    max_day: Option<i64>,
    last_now_day: Option<i64>,
    pending_day: Option<i64>,
    pending_hits: u8,
    clock_fault: Option<ClockFault>,
    retention_days: u32,
    shadow: bool,
}

impl fmt::Debug for History {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("History")
            .field("days", &self.day_count())
            .field("joins", &self.total_joins())
            .field("leaves", &self.total_leaves())
            .field("shadow", &self.shadow)
            .field("retention_days", &self.retention_days)
            .field(
                "clock",
                &self.clock_fault.map(ClockFault::code).unwrap_or("ok"),
            )
            .finish()
    }
}

impl History {
    /// Empty history. Retention comes from `settings` so [`series`] can clamp
    /// before any event. Shadow is not set until a shadow record lands.
    pub fn new(settings: &HistorySettings) -> Self {
        Self {
            points: BTreeMap::new(),
            max_day: None,
            last_now_day: None,
            pending_day: None,
            pending_hits: 0,
            clock_fault: None,
            retention_days: settings.retention_days,
            shadow: false,
        }
    }

    /// Clock jump from the last accepted `now` that this state did not apply.
    /// `None` after a successful record. The raw timestamp is not here.
    pub fn clock_fault(&self) -> Option<ClockFault> {
        self.clock_fault
    }

    /// Number of stored days. Never above the retention in force.
    pub fn day_count(&self) -> usize {
        self.points.len()
    }

    /// Newest stored day, if any.
    pub fn newest_day(&self) -> Option<i64> {
        self.max_day
    }

    /// True once a shadow-mode record has been applied. Sticky.
    pub fn is_shadow(&self) -> bool {
        self.shadow
    }

    /// Retention last applied, or the retention from [`History::new`].
    pub fn retention_days(&self) -> u32 {
        self.retention_days
    }

    /// The stored point for `day`, if it survived retention.
    pub fn get(&self, day: i64) -> Option<DailyPoint> {
        self.points.get(&day).copied()
    }

    /// Sum of stored joins.
    pub fn total_joins(&self) -> u64 {
        self.points
            .values()
            .map(|point| u64::from(point.joins))
            .sum()
    }

    /// Sum of stored leaves.
    pub fn total_leaves(&self) -> u64 {
        self.points
            .values()
            .map(|point| u64::from(point.leaves))
            .sum()
    }
}

enum DayEdit {
    Join,
    Leave,
    Total(u32),
}

fn day_of(at: i64) -> i64 {
    at.div_euclid(SECONDS_PER_DAY)
}

fn prune(points: &mut BTreeMap<i64, DailyPoint>, max_day: i64, retention: u32) {
    let window = i64::from(retention).saturating_sub(1);
    let oldest = max_day.saturating_sub(window);
    points.retain(|day, _| *day >= oldest);
}

fn clock_jump(last: Option<i64>, now_day: i64) -> Option<ClockFault> {
    let prev = last?;
    if now_day.saturating_sub(prev) > MAX_CLOCK_JUMP_DAYS {
        return Some(ClockFault::FutureJump);
    }
    if prev.saturating_sub(now_day) > MAX_CLOCK_JUMP_DAYS {
        return Some(ClockFault::BackwardJump);
    }
    None
}

fn within_jump(left: i64, right: i64) -> bool {
    left.saturating_sub(right) <= MAX_CLOCK_JUMP_DAYS
        && right.saturating_sub(left) <= MAX_CLOCK_JUMP_DAYS
}

fn refuse_clock(state: &History, fault: ClockFault) -> History {
    let mut next = state.clone();
    next.clock_fault = Some(fault);
    if fault == ClockFault::FutureJump {
        // A forward spike must not continue a backward confirmation.
        next.pending_day = None;
        next.pending_hits = 0;
    }
    next
}

fn apply_day(
    state: &History,
    at: i64,
    now: i64,
    settings: &HistorySettings,
    edit: DayEdit,
) -> History {
    if settings.mode == Mode::Off {
        return state.clone();
    }
    let now_day = day_of(now);
    match clock_jump(state.last_now_day, now_day) {
        Some(ClockFault::FutureJump) => refuse_clock(state, ClockFault::FutureJump),
        Some(ClockFault::BackwardJump) => note_or_adopt(state, at, now, settings, edit, now_day),
        None => apply_accepted(state, at, now, settings, edit, false),
    }
}

fn note_or_adopt(
    state: &History,
    at: i64,
    now: i64,
    settings: &HistorySettings,
    edit: DayEdit,
    now_day: i64,
) -> History {
    let agrees = state
        .pending_day
        .is_some_and(|pending| within_jump(pending, now_day));
    let hits = if agrees {
        state.pending_hits.saturating_add(1)
    } else {
        1
    };
    if hits >= CLOCK_ADOPT_HITS {
        return apply_accepted(state, at, now, settings, edit, true);
    }
    let mut next = refuse_clock(state, ClockFault::BackwardJump);
    next.pending_day = Some(now_day);
    next.pending_hits = hits;
    next
}

fn apply_accepted(
    state: &History,
    at: i64,
    now: i64,
    settings: &HistorySettings,
    edit: DayEdit,
    adopt: bool,
) -> History {
    let now_day = day_of(now);
    let limit = now_day.saturating_add(FUTURE_SLACK_DAYS);
    let raw = day_of(at);
    let day = if raw > limit { limit } else { raw };
    let mut points = state.points.clone();
    let point = points.entry(day).or_insert(DailyPoint {
        day,
        joins: 0,
        leaves: 0,
        members_end: None,
    });
    match edit {
        DayEdit::Join => point.joins = point.joins.saturating_add(1),
        DayEdit::Leave => point.leaves = point.leaves.saturating_add(1),
        DayEdit::Total(total) => point.members_end = Some(total),
    }
    if adopt {
        // The old regime is the outlier. Drop days the new clock cannot see.
        points.retain(|stored, _| *stored <= limit);
    }
    if let Some(&max_day) = points.keys().next_back() {
        prune(&mut points, max_day, settings.retention_days);
    }
    let max_day = points.keys().next_back().copied();
    History {
        points,
        max_day,
        last_now_day: Some(now_day),
        pending_day: None,
        pending_hits: 0,
        clock_fault: None,
        retention_days: settings.retention_days,
        shadow: state.shadow || settings.mode == Mode::Shadow,
    }
}

/// Record one join. `off` returns `state` unchanged. Otherwise returns a new state.
/// `now` is the caller clock. A day past `now + 1 day` is clamped. A `now` jump
/// past [`MAX_CLOCK_JUMP_DAYS`] is not applied; [`History::clock_fault`] names it.
pub fn record_join(state: &History, at: i64, now: i64, settings: &HistorySettings) -> History {
    apply_day(state, at, now, settings, DayEdit::Join)
}

/// Record one leave. `off` returns `state` unchanged.
pub fn record_leave(state: &History, at: i64, now: i64, settings: &HistorySettings) -> History {
    apply_day(state, at, now, settings, DayEdit::Leave)
}

/// Set the end-of-day member total for the day of `at`. Last write wins.
/// `off` returns `state` unchanged. The total is a snapshot, not a counter.
pub fn record_member_total(
    state: &History,
    at: i64,
    now: i64,
    total: u32,
    settings: &HistorySettings,
) -> History {
    apply_day(state, at, now, settings, DayEdit::Total(total))
}

/// Exactly `range_days` points ending on the day of `now`, oldest first.
/// `range_days` is clamped to 1..=retention. Missing days are zeros with
/// `members_end: None`.
pub fn series(state: &History, now: i64, range_days: u32) -> Vec<DailyPoint> {
    let hi = state.retention_days.max(1);
    let range = range_days.clamp(1, hi);
    let today = now.div_euclid(SECONDS_PER_DAY);
    let mut out = Vec::with_capacity(range as usize);
    for offset in (0..range).rev() {
        let day = today.saturating_sub(i64::from(offset));
        let point = state.points.get(&day).copied().unwrap_or(DailyPoint {
            day,
            joins: 0,
            leaves: 0,
            members_end: None,
        });
        out.push(point);
    }
    out
}

/// Totals over a series. `avg_joins_x100` is integer division, truncated, no float.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    /// Sum of daily joins.
    pub joins: u64,
    /// Sum of daily leaves.
    pub leaves: u64,
    /// `joins - leaves`, saturating into `i64`.
    pub net: i64,
    /// `joins * 100 / days`, truncated. Zero when `series` is empty. Saturates.
    pub avg_joins_x100: u32,
    /// Day with the most joins. Ties take the smaller day. `None` if empty.
    pub best_day_joins: Option<i64>,
}

/// Summarise a series. An empty slice is all zeros and no best day.
pub fn summary(series: &[DailyPoint]) -> Summary {
    let mut joins = 0u64;
    let mut leaves = 0u64;
    let mut best: Option<(u32, i64)> = None;
    for point in series {
        joins = joins.saturating_add(u64::from(point.joins));
        leaves = leaves.saturating_add(u64::from(point.leaves));
        best = Some(match best {
            None => (point.joins, point.day),
            Some((best_joins, best_day)) => {
                if point.joins > best_joins || (point.joins == best_joins && point.day < best_day) {
                    (point.joins, point.day)
                } else {
                    (best_joins, best_day)
                }
            }
        });
    }
    let net_i128 = i128::from(joins) - i128::from(leaves);
    let clamped = net_i128.clamp(i128::from(i64::MIN), i128::from(i64::MAX));
    let net = i64::try_from(clamped).unwrap_or(0);
    let avg_joins_x100 = if series.is_empty() {
        0
    } else {
        let days = u128::try_from(series.len()).unwrap_or(1);
        let quotient = u128::from(joins).saturating_mul(100) / days;
        u32::try_from(quotient).unwrap_or(u32::MAX)
    };
    Summary {
        joins,
        leaves,
        net,
        avg_joins_x100,
        best_day_joins: best.map(|(_, day)| day),
    }
}

/// Which counter an opaque id belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UsageKind {
    /// A custom emoji id.
    Emoji,
    /// A sticker id.
    Sticker,
}

impl UsageKind {
    /// Stable code: `emoji` or `sticker`.
    pub fn code(self) -> &'static str {
        match self {
            Self::Emoji => "emoji",
            Self::Sticker => "sticker",
        }
    }
}

/// Bounded emoji and sticker counts. One shared cap. No per-user data.
#[derive(Clone, PartialEq, Eq)]
pub struct Usage {
    entries: BTreeMap<UsageKey, UsageEntry>,
    id_fault: Option<IdFault>,
    shadow: bool,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct UsageKey {
    kind: UsageKind,
    id: String,
}

#[derive(Clone, PartialEq, Eq)]
struct UsageEntry {
    count: u32,
    first_seen: i64,
}

impl fmt::Debug for Usage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let uses = self
            .entries
            .values()
            .map(|entry| u64::from(entry.count))
            .sum::<u64>();
        f.debug_struct("Usage")
            .field("tracked", &self.len())
            .field("uses", &uses)
            .field("shadow", &self.shadow)
            .field(
                "id_fault",
                &self.id_fault.map(IdFault::code).unwrap_or("ok"),
            )
            .finish()
    }
}

impl Usage {
    /// Empty usage. Not shadow.
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            id_fault: None,
            shadow: false,
        }
    }

    /// Why the last id was refused. `None` after a successful record, and after
    /// `off` (that path returns the previous state unchanged).
    pub fn id_fault(&self) -> Option<IdFault> {
        self.id_fault
    }

    /// Distinct ids currently tracked, across both kinds.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True once a shadow-mode record has been applied. Sticky.
    pub fn is_shadow(&self) -> bool {
        self.shadow
    }

    /// Count for this kind and id, or 0. An id that would be refused is 0.
    pub fn count(&self, kind: UsageKind, id: &str) -> u32 {
        if validate_opaque_id(id).is_err() {
            return 0;
        }
        self.entries
            .get(&UsageKey {
                kind,
                id: id.to_string(),
            })
            .map(|entry| entry.count)
            .unwrap_or(0)
    }
}

/// One row of [`top`]. `Debug` prints the kind code and the count, never the id.
#[derive(Clone, PartialEq, Eq)]
pub struct UsageRank {
    /// Opaque id. Present for the caller. Never written by `Debug`.
    pub id: String,
    /// Emoji or sticker.
    pub kind: UsageKind,
    /// Times recorded. Saturates at `u32::MAX`.
    pub count: u32,
}

impl fmt::Debug for UsageRank {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UsageRank")
            .field("kind", &self.kind.code())
            .field("count", &self.count)
            .field("id_chars", &self.id.chars().count())
            .finish()
    }
}

/// Record one use. `off` returns `state` unchanged. An id that is empty, longer
/// than [`MAX_OPAQUE_ID_LEN`], or not ASCII alphanumeric or underscore is not
/// stored; [`Usage::id_fault`] names the reason. At the cap, the lowest count
/// is evicted (ties: oldest `first_seen`, then smallest id, then emoji before
/// sticker). The id being recorded is never evicted.
pub fn record_use(
    state: &Usage,
    kind: UsageKind,
    id: &str,
    at: i64,
    settings: &HistorySettings,
) -> Usage {
    if settings.mode == Mode::Off {
        return state.clone();
    }
    if let Err(fault) = validate_opaque_id(id) {
        let mut next = state.clone();
        next.id_fault = Some(fault);
        return next;
    }
    let key = UsageKey {
        kind,
        id: id.to_string(),
    };
    let mut entries = state.entries.clone();
    match entries.get_mut(&key) {
        Some(entry) => entry.count = entry.count.saturating_add(1),
        None => {
            entries.insert(
                key.clone(),
                UsageEntry {
                    count: 1,
                    first_seen: at,
                },
            );
        }
    }
    let cap = usize::try_from(settings.emoji_cap).unwrap_or(usize::MAX);
    while entries.len() > cap {
        let Some(victim) = eviction_victim(&entries, &key) else {
            break;
        };
        entries.remove(&victim);
    }
    Usage {
        entries,
        id_fault: None,
        shadow: state.shadow || settings.mode == Mode::Shadow,
    }
}

fn validate_opaque_id(id: &str) -> Result<(), IdFault> {
    if id.is_empty() {
        return Err(IdFault::Empty);
    }
    if id.len() > MAX_OPAQUE_ID_LEN {
        return Err(IdFault::TooLong);
    }
    if !id
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return Err(IdFault::Charset);
    }
    Ok(())
}

fn eviction_victim(
    entries: &BTreeMap<UsageKey, UsageEntry>,
    protect: &UsageKey,
) -> Option<UsageKey> {
    entries
        .iter()
        .filter(|(key, _)| *key != protect)
        .min_by(|(left_key, left), (right_key, right)| {
            left.count
                .cmp(&right.count)
                .then(left.first_seen.cmp(&right.first_seen))
                .then(left_key.id.cmp(&right_key.id))
                .then(left_key.kind.cmp(&right_key.kind))
        })
        .map(|(key, _)| key.clone())
}

/// At most `n` rows (and at most [`MAX_TOP`]) for `kind`, count descending, id ascending.
pub fn top(state: &Usage, kind: UsageKind, n: u32) -> Vec<UsageRank> {
    let limit = usize::try_from(n.min(MAX_TOP)).unwrap_or(0);
    if limit == 0 {
        return Vec::new();
    }
    let mut rows: Vec<UsageRank> = state
        .entries
        .iter()
        .filter(|(key, _)| key.kind == kind)
        .map(|(key, entry)| UsageRank {
            id: key.id.clone(),
            kind,
            count: entry.count,
        })
        .collect();
    rows.sort_by(|left, right| right.count.cmp(&left.count).then(left.id.cmp(&right.id)));
    rows.truncate(limit);
    rows
}

fn mode_from(lookup: &impl Fn(&str) -> Option<String>, invalid: &mut Vec<&'static str>) -> Mode {
    let raw = lookup(KEY_MODE);
    let mode = parse_mode(KEY_MODE, raw.as_deref()).unwrap_or(Mode::Off);
    if let Some(raw) = raw.as_deref() {
        let token = raw.trim();
        if !token.is_empty() {
            let lower = token.to_ascii_lowercase();
            if lower != "off" && lower != "shadow" && lower != "live" {
                invalid.push(KEY_MODE);
            }
        }
    }
    mode
}

fn bounded_u32(
    lookup: &impl Fn(&str) -> Option<String>,
    key: &'static str,
    default: u32,
    min: u32,
    max: u32,
    invalid: &mut Vec<&'static str>,
) -> u32 {
    let Some(raw) = lookup(key) else {
        return default;
    };
    if raw.trim().is_empty() {
        return default;
    }
    match parse_duration_secs(key, Some(raw.trim()), u64::from(min), u64::from(max)) {
        Ok(value) => u32::try_from(value).unwrap_or(default),
        Err(_) => {
            invalid.push(key);
            default
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        }
    }

    fn parsed(pairs: &[(&str, &str)]) -> HistorySettings {
        HistorySettings::from_lookup(env(pairs))
    }

    fn live(retention: &str, cap: &str) -> HistorySettings {
        parsed(&[
            ("STATSHIST_MODE", "live"),
            ("STATSHIST_RETENTION_DAYS", retention),
            ("STATSHIST_EMOJI_CAP", cap),
        ])
    }

    #[test]
    fn settings_table() {
        struct Case {
            pairs: &'static [(&'static str, &'static str)],
            mode: Mode,
            retention: u32,
            cap: u32,
            range: u32,
            invalid: &'static [&'static str],
        }
        let cases = [
            Case {
                pairs: &[],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &[],
            },
            Case {
                pairs: &[("STATSHIST_MODE", "off")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &[],
            },
            Case {
                pairs: &[("STATSHIST_MODE", "shadow")],
                mode: Mode::Shadow,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &[],
            },
            Case {
                pairs: &[("STATSHIST_MODE", "live")],
                mode: Mode::Live,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &[],
            },
            Case {
                pairs: &[("STATSHIST_MODE", " LIVE ")],
                mode: Mode::Live,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &[],
            },
            Case {
                pairs: &[("STATSHIST_MODE", "Shadow")],
                mode: Mode::Shadow,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &[],
            },
            Case {
                pairs: &[("STATSHIST_MODE", "LiVe")],
                mode: Mode::Live,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &[],
            },
            Case {
                pairs: &[("STATSHIST_MODE", "observe")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &["STATSHIST_MODE"],
            },
            Case {
                pairs: &[("STATSHIST_MODE", "yes")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &["STATSHIST_MODE"],
            },
            Case {
                pairs: &[("STATSHIST_MODE", "")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &[],
            },
            Case {
                pairs: &[("STATSHIST_MODE", "   ")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &[],
            },
            Case {
                pairs: &[("STATSHIST_RETENTION_DAYS", "30")],
                mode: Mode::Off,
                retention: 30,
                cap: 500,
                range: 30,
                invalid: &[],
            },
            Case {
                pairs: &[("STATSHIST_RETENTION_DAYS", "1095")],
                mode: Mode::Off,
                retention: 1095,
                cap: 500,
                range: 30,
                invalid: &[],
            },
            Case {
                pairs: &[("STATSHIST_RETENTION_DAYS", "365")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &[],
            },
            Case {
                pairs: &[("STATSHIST_RETENTION_DAYS", "29")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &["STATSHIST_RETENTION_DAYS"],
            },
            Case {
                pairs: &[("STATSHIST_RETENTION_DAYS", "1096")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &["STATSHIST_RETENTION_DAYS"],
            },
            Case {
                pairs: &[("STATSHIST_RETENTION_DAYS", "abc")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &["STATSHIST_RETENTION_DAYS"],
            },
            Case {
                pairs: &[("STATSHIST_RETENTION_DAYS", "-1")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &["STATSHIST_RETENTION_DAYS"],
            },
            Case {
                pairs: &[("STATSHIST_RETENTION_DAYS", "0365")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &[],
            },
            Case {
                pairs: &[("STATSHIST_RETENTION_DAYS", "")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &[],
            },
            Case {
                pairs: &[("STATSHIST_RETENTION_DAYS", " 30 ")],
                mode: Mode::Off,
                retention: 30,
                cap: 500,
                range: 30,
                invalid: &[],
            },
            Case {
                pairs: &[("STATSHIST_EMOJI_CAP", "50")],
                mode: Mode::Off,
                retention: 365,
                cap: 50,
                range: 30,
                invalid: &[],
            },
            Case {
                pairs: &[("STATSHIST_EMOJI_CAP", "2000")],
                mode: Mode::Off,
                retention: 365,
                cap: 2000,
                range: 30,
                invalid: &[],
            },
            Case {
                pairs: &[("STATSHIST_EMOJI_CAP", "49")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &["STATSHIST_EMOJI_CAP"],
            },
            Case {
                pairs: &[("STATSHIST_EMOJI_CAP", "2001")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &["STATSHIST_EMOJI_CAP"],
            },
            Case {
                pairs: &[("STATSHIST_EMOJI_CAP", "050")],
                mode: Mode::Off,
                retention: 365,
                cap: 50,
                range: 30,
                invalid: &[],
            },
            Case {
                pairs: &[("STATSHIST_DEFAULT_RANGE_DAYS", "1")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 1,
                invalid: &[],
            },
            Case {
                pairs: &[("STATSHIST_DEFAULT_RANGE_DAYS", "365")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 365,
                invalid: &[],
            },
            Case {
                pairs: &[("STATSHIST_DEFAULT_RANGE_DAYS", "0")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &["STATSHIST_DEFAULT_RANGE_DAYS"],
            },
            Case {
                pairs: &[("STATSHIST_DEFAULT_RANGE_DAYS", "366")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &["STATSHIST_DEFAULT_RANGE_DAYS"],
            },
            Case {
                pairs: &[
                    ("STATSHIST_MODE", "nope"),
                    ("STATSHIST_RETENTION_DAYS", "1"),
                    ("STATSHIST_EMOJI_CAP", "1"),
                    ("STATSHIST_DEFAULT_RANGE_DAYS", "0"),
                ],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &[
                    "STATSHIST_MODE",
                    "STATSHIST_RETENTION_DAYS",
                    "STATSHIST_EMOJI_CAP",
                    "STATSHIST_DEFAULT_RANGE_DAYS",
                ],
            },
            Case {
                pairs: &[
                    ("STATSHIST_MODE", "live"),
                    ("STATSHIST_RETENTION_DAYS", "10"),
                    ("STATSHIST_EMOJI_CAP", "50"),
                    ("STATSHIST_DEFAULT_RANGE_DAYS", "9"),
                ],
                mode: Mode::Live,
                retention: 365,
                cap: 50,
                range: 9,
                invalid: &["STATSHIST_RETENTION_DAYS"],
            },
            Case {
                pairs: &[("STATSHIST_RETENTION_DAYS", "３０")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &["STATSHIST_RETENTION_DAYS"],
            },
            Case {
                pairs: &[("STATSHIST_RETENTION_DAYS", "+365")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &["STATSHIST_RETENTION_DAYS"],
            },
            Case {
                pairs: &[("STATSHIST_RETENTION_DAYS", "365.0")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &["STATSHIST_RETENTION_DAYS"],
            },
            Case {
                pairs: &[("STATSHIST_EMOJI_CAP", "999999999999999999999")],
                mode: Mode::Off,
                retention: 365,
                cap: 500,
                range: 30,
                invalid: &["STATSHIST_EMOJI_CAP"],
            },
        ];
        for (i, case) in cases.iter().enumerate() {
            let got = parsed(case.pairs);
            assert_eq!(got.mode(), case.mode, "case {i} mode");
            assert_eq!(got.retention_days(), case.retention, "case {i} retention");
            assert_eq!(got.emoji_cap(), case.cap, "case {i} cap");
            assert_eq!(got.default_range_days(), case.range, "case {i} range");
            assert_eq!(got.invalid_keys(), case.invalid, "case {i} invalid");
        }
    }

    #[test]
    fn mode_codes() {
        let off = parsed(&[]);
        assert_eq!(off.mode_code(), "off");
        let shadow = parsed(&[("STATSHIST_MODE", "shadow")]);
        assert_eq!(shadow.mode_code(), "shadow");
        let live = parsed(&[("STATSHIST_MODE", "live")]);
        assert_eq!(live.mode_code(), "live");
        assert_eq!(UsageKind::Emoji.code(), "emoji");
        assert_eq!(UsageKind::Sticker.code(), "sticker");
    }

    #[test]
    fn day_boundary() {
        let s = live("365", "500");
        let mut h = History::new(&s);
        h = record_join(&h, 86_399, 86_399, &s);
        assert_eq!(h.get(0).unwrap().joins, 1);
        assert!(h.get(1).is_none());
        h = record_join(&h, 86_400, 86_400, &s);
        assert_eq!(h.get(0).unwrap().joins, 1);
        assert_eq!(h.get(1).unwrap().joins, 1);
        h = record_join(&h, 100, 100, &s);
        assert_eq!(h.get(0).unwrap().joins, 2);

        let h = record_join(&History::new(&s), -1, -1, &s);
        assert_eq!(h.get(-1).unwrap().joins, 1);
        let h = record_join(&h, -86_400, -86_400, &s);
        assert_eq!(h.get(-1).unwrap().joins, 2);
        assert!(h.get(-2).is_none());
        let h = record_join(&History::new(&s), -86_401, -86_401, &s);
        assert_eq!(h.get(-2).unwrap().joins, 1);
        assert!(h.get(-1).is_none());

        let h = record_leave(&History::new(&s), 86_400, 86_400, &s);
        assert_eq!(h.get(1).unwrap().leaves, 1);
        assert_eq!(h.get(1).unwrap().joins, 0);
    }

    #[test]
    fn retention_boundary() {
        let s = live("30", "500");
        let mut h = History::new(&s);
        assert_eq!(h.retention_days(), 30);
        for day in 0..=29 {
            h = record_join(&h, day * 86_400, day * 86_400, &s);
        }
        assert_eq!(h.day_count(), 30);
        assert_eq!(h.get(0).unwrap().joins, 1);
        assert_eq!(h.get(29).unwrap().joins, 1);
        h = record_join(&h, 30 * 86_400, 30 * 86_400, &s);
        assert_eq!(h.day_count(), 30);
        assert!(h.get(0).is_none());
        assert_eq!(h.get(1).unwrap().joins, 1);
        assert_eq!(h.get(30).unwrap().joins, 1);
        assert_eq!(h.newest_day(), Some(30));

        let mut gapped = History::new(&s);
        gapped = record_join(&gapped, 0, 0, &s);
        gapped = record_join(&gapped, 29 * 86_400, 29 * 86_400, &s);
        assert_eq!(gapped.day_count(), 2);
        assert_eq!(gapped.get(0).unwrap().joins, 1);
        gapped = record_join(&gapped, 30 * 86_400, 30 * 86_400, &s);
        assert!(gapped.get(0).is_none());
        assert_eq!(gapped.get(29).unwrap().joins, 1);
        assert_eq!(gapped.get(30).unwrap().joins, 1);
        assert_eq!(gapped.day_count(), 2);
    }

    #[test]
    fn future_day_is_clamped_to_now_plus_one() {
        let s = live("365", "500");
        let mut h = History::new(&s);
        h = record_join(&h, 10 * 86_400, 10 * 86_400, &s);
        h = record_join(&h, 11 * 86_400, 10 * 86_400, &s);
        assert_eq!(h.get(10).unwrap().joins, 1);
        assert_eq!(h.get(11).unwrap().joins, 1);
        h = record_join(&h, 12 * 86_400, 10 * 86_400, &s);
        assert!(h.get(12).is_none());
        assert_eq!(h.get(11).unwrap().joins, 2);
        assert_eq!(h.newest_day(), Some(11));

        let mut far = History::new(&s);
        far = record_join(&far, 10_000 * 86_400, 10_000 * 86_400, &s);
        assert_eq!(far.get(10_000).unwrap().joins, 1);
        far = record_join(&far, 20_000 * 86_400, 10_000 * 86_400, &s);
        assert!(far.get(20_000).is_none());
        assert_eq!(far.get(10_001).unwrap().joins, 1);
        assert_eq!(far.newest_day(), Some(10_001));
    }

    #[test]
    fn backwards_clock_keeps_newer_points() {
        let s = live("30", "500");
        let mut h = History::new(&s);
        h = record_join(&h, 10 * 86_400, 10 * 86_400, &s);
        h = record_leave(&h, 20 * 86_400, 20 * 86_400, &s);
        h = record_member_total(&h, 29 * 86_400, 29 * 86_400, 42, &s);
        h = record_join(&h, i64::MIN, 29 * 86_400, &s);
        assert_eq!(h.get(10).unwrap().joins, 1);
        assert_eq!(h.get(10).unwrap().leaves, 0);
        assert_eq!(h.get(20).unwrap().leaves, 1);
        assert_eq!(h.get(20).unwrap().joins, 0);
        assert_eq!(h.get(29).unwrap().members_end, Some(42));
        assert_eq!(h.get(29).unwrap().joins, 0);
        assert!(h.get(-106_751_991_167_301).is_none());
        assert_eq!(h.newest_day(), Some(29));
        assert_eq!(h.day_count(), 3);

        h = record_join(&h, 5 * 86_400, 5 * 86_400, &s);
        assert_eq!(h.get(5).unwrap().joins, 1);
        assert_eq!(h.get(10).unwrap().joins, 1);
        assert_eq!(h.get(29).unwrap().members_end, Some(42));
        assert_eq!(h.newest_day(), Some(29));
    }

    #[test]
    fn gap_filling_and_series_clamp() {
        let s = live("30", "500");
        let mut h = History::new(&s);
        h = record_member_total(&h, 0, 0, 15, &s);
        h = record_join(&h, 2 * 86_400, 2 * 86_400, &s);
        let srs = series(&h, 2 * 86_400, 3);
        assert_eq!(srs.len(), 3);
        assert_eq!(srs[0].day, 0);
        assert_eq!(srs[0].joins, 0);
        assert_eq!(srs[0].leaves, 0);
        assert_eq!(srs[0].members_end, Some(15));
        assert_eq!(srs[1].day, 1);
        assert_eq!(srs[1].joins, 0);
        assert_eq!(srs[1].leaves, 0);
        assert_eq!(srs[1].members_end, None);
        assert_eq!(srs[2].day, 2);
        assert_eq!(srs[2].joins, 1);
        assert_eq!(srs[2].members_end, None);
        let sum: u64 = srs.iter().map(|p| u64::from(p.joins)).sum();
        assert_eq!(sum, 1);
        assert_eq!(sum, h.total_joins());

        let wide = live("365", "500");
        let empty = History::new(&wide);
        assert_eq!(series(&empty, 86_400, 0).len(), 1);
        assert_eq!(series(&empty, 86_400, 0)[0].day, 1);
        assert_eq!(series(&empty, 86_400, 0)[0].joins, 0);
        assert!(series(&empty, 86_400, 0)[0].members_end.is_none());
        assert_eq!(series(&empty, 86_400 + 100, 1)[0].day, 1);
        assert_eq!(series(&empty, 0, 100).len(), 100);
        assert_eq!(series(&empty, 0, 365).len(), 365);
        assert_eq!(series(&empty, 0, 366).len(), 365);
        assert_eq!(series(&empty, 0, u32::MAX).len(), 365);

        let narrow = live("30", "500");
        let h = record_join(&History::new(&wide), 0, 0, &narrow);
        assert_eq!(h.retention_days(), 30);
        assert_eq!(series(&h, 0, 100).len(), 30);
        assert_eq!(series(&h, 0, 30).len(), 30);
        assert_eq!(series(&h, 0, 1).len(), 1);

        let off = parsed(&[
            ("STATSHIST_MODE", "off"),
            ("STATSHIST_RETENTION_DAYS", "30"),
        ]);
        let untouched = record_join(&History::new(&wide), 0, 0, &off);
        assert_eq!(untouched.retention_days(), 365);
        assert_eq!(untouched.day_count(), 0);
        assert_eq!(series(&untouched, 0, 100).len(), 100);

        let window = series(&h, 5 * 86_400, 3);
        assert_eq!(window.len(), 3);
        assert_eq!(window[0].day, 3);
        assert_eq!(window[2].day, 5);
        assert_eq!(window.iter().map(|p| p.joins).sum::<u32>(), 0);
    }

    #[test]
    fn summary_arithmetic() {
        let points = [
            DailyPoint {
                day: 4,
                joins: 2,
                leaves: 1,
                members_end: None,
            },
            DailyPoint {
                day: 5,
                joins: 0,
                leaves: 4,
                members_end: Some(9),
            },
            DailyPoint {
                day: 9,
                joins: 5,
                leaves: 0,
                members_end: None,
            },
        ];
        let sum = summary(&points);
        assert_eq!(sum.joins, 7);
        assert_eq!(sum.leaves, 5);
        assert_eq!(sum.net, 2);
        assert_eq!(sum.avg_joins_x100, 233);
        assert_eq!(sum.best_day_joins, Some(9));

        let tied = [
            DailyPoint {
                day: 9,
                joins: 5,
                leaves: 0,
                members_end: None,
            },
            DailyPoint {
                day: 4,
                joins: 5,
                leaves: 1,
                members_end: None,
            },
        ];
        assert_eq!(summary(&tied).best_day_joins, Some(4));

        let empty = summary(&[]);
        assert_eq!(empty.joins, 0);
        assert_eq!(empty.leaves, 0);
        assert_eq!(empty.net, 0);
        assert_eq!(empty.avg_joins_x100, 0);
        assert_eq!(empty.best_day_joins, None);

        let zeros = [
            DailyPoint {
                day: 3,
                joins: 0,
                leaves: 2,
                members_end: None,
            },
            DailyPoint {
                day: 1,
                joins: 0,
                leaves: 0,
                members_end: None,
            },
        ];
        assert_eq!(summary(&zeros).best_day_joins, Some(1));
        assert_eq!(summary(&zeros).net, -2);
        assert_eq!(summary(&zeros).joins, 0);
        assert_eq!(summary(&zeros).leaves, 2);

        let one = [DailyPoint {
            day: 8,
            joins: 1,
            leaves: 4,
            members_end: None,
        }];
        let neg = summary(&one);
        assert_eq!(neg.net, -3);
        assert_eq!(neg.avg_joins_x100, 100);
        assert_eq!(neg.best_day_joins, Some(8));

        let mut month = vec![
            DailyPoint {
                day: 0,
                joins: 0,
                leaves: 0,
                members_end: None,
            };
            30
        ];
        month[29].day = 29;
        month[29].joins = 1;
        assert_eq!(summary(&month).avg_joins_x100, 3);
        assert_eq!(summary(&month).joins, 1);
        assert_eq!(summary(&month).best_day_joins, Some(29));

        let huge = [
            DailyPoint {
                day: 0,
                joins: u32::MAX,
                leaves: 0,
                members_end: None,
            },
            DailyPoint {
                day: 1,
                joins: u32::MAX,
                leaves: 0,
                members_end: None,
            },
        ];
        let sat = summary(&huge);
        assert_eq!(sat.joins, 8_589_934_590);
        assert_eq!(sat.avg_joins_x100, 4_294_967_295);
        assert_eq!(sat.net, 8_589_934_590);
        assert_eq!(sat.best_day_joins, Some(0));

        let s = live("30", "500");
        let mut h = History::new(&s);
        h = record_join(&h, 0, 0, &s);
        h = record_leave(&h, 0, 0, &s);
        h = record_leave(&h, 0, 0, &s);
        h = record_join(&h, 86_400, 86_400, &s);
        h = record_join(&h, 86_400, 86_400, &s);
        h = record_join(&h, 86_400, 86_400, &s);
        let srs = series(&h, 86_400, 2);
        let end = summary(&srs);
        assert_eq!(end.joins, 4);
        assert_eq!(end.leaves, 2);
        assert_eq!(end.net, 2);
        assert_eq!(end.avg_joins_x100, 200);
        assert_eq!(end.best_day_joins, Some(1));
    }

    #[test]
    fn cap_eviction_tie_breaks() {
        let s = live("365", "50");
        let mut u = Usage::new();
        u = record_use(&u, UsageKind::Emoji, "a49", 0, &s);
        for i in 0..49 {
            let id = format!("a{i:02}");
            u = record_use(&u, UsageKind::Emoji, &id, i64::from(i) + 1, &s);
        }
        assert_eq!(u.len(), 50);
        u = record_use(&u, UsageKind::Emoji, "newbie", 100, &s);
        assert_eq!(u.len(), 50);
        assert_eq!(u.count(UsageKind::Emoji, "a49"), 0);
        assert_eq!(u.count(UsageKind::Emoji, "a00"), 1);
        assert_eq!(u.count(UsageKind::Emoji, "newbie"), 1);

        let mut same = Usage::new();
        for i in 0..50 {
            let id = format!("b{i:02}");
            same = record_use(&same, UsageKind::Emoji, &id, 5, &s);
        }
        same = record_use(&same, UsageKind::Emoji, "newbie", 5, &s);
        assert_eq!(same.count(UsageKind::Emoji, "b00"), 0);
        assert_eq!(same.count(UsageKind::Emoji, "b01"), 1);
        assert_eq!(same.count(UsageKind::Emoji, "newbie"), 1);

        let mut counted = Usage::new();
        for _ in 0..3 {
            counted = record_use(&counted, UsageKind::Emoji, "keeper", 0, &s);
        }
        for i in 0..49 {
            let id = format!("c{i:02}");
            counted = record_use(&counted, UsageKind::Emoji, &id, i64::from(i) + 1, &s);
        }
        assert_eq!(counted.len(), 50);
        counted = record_use(&counted, UsageKind::Emoji, "newbie", 80, &s);
        assert_eq!(counted.count(UsageKind::Emoji, "keeper"), 3);
        assert_eq!(counted.count(UsageKind::Emoji, "c00"), 0);
        assert_eq!(counted.count(UsageKind::Emoji, "newbie"), 1);

        let mut protect = Usage::new();
        for i in 0..50 {
            let id = format!("d{i:02}");
            protect = record_use(&protect, UsageKind::Emoji, &id, i64::from(i), &s);
        }
        protect = record_use(&protect, UsageKind::Emoji, "d00", 1_000, &s);
        assert_eq!(protect.len(), 50);
        assert_eq!(protect.count(UsageKind::Emoji, "d00"), 2);
        assert_eq!(protect.count(UsageKind::Emoji, "d01"), 1);

        let mut kinds = Usage::new();
        for i in 0..49 {
            let id = format!("e{i:02}");
            kinds = record_use(&kinds, UsageKind::Emoji, &id, 0, &s);
        }
        kinds = record_use(&kinds, UsageKind::Sticker, "e00", 0, &s);
        assert_eq!(kinds.len(), 50);
        kinds = record_use(&kinds, UsageKind::Emoji, "newbie", 1, &s);
        assert_eq!(kinds.count(UsageKind::Emoji, "e00"), 0);
        assert_eq!(kinds.count(UsageKind::Sticker, "e00"), 1);
        assert_eq!(kinds.count(UsageKind::Emoji, "newbie"), 1);

        let wide = live("365", "500");
        let narrow = live("365", "50");
        let mut grown = Usage::new();
        for i in 0..60 {
            let id = format!("i{i:02}");
            grown = record_use(&grown, UsageKind::Emoji, &id, i64::from(i), &wide);
        }
        assert_eq!(grown.len(), 60);
        grown = record_use(&grown, UsageKind::Emoji, "newbie", 1_000, &narrow);
        assert_eq!(grown.len(), 50);
        assert_eq!(grown.count(UsageKind::Emoji, "newbie"), 1);
        assert_eq!(grown.count(UsageKind::Emoji, "i00"), 0);
        assert_eq!(grown.count(UsageKind::Emoji, "i10"), 0);
        assert_eq!(grown.count(UsageKind::Emoji, "i11"), 1);
        assert_eq!(grown.count(UsageKind::Emoji, "i59"), 1);

        let raw = record_use(&Usage::new(), UsageKind::Emoji, "  ab  ", 0, &wide);
        assert_eq!(raw.len(), 0);
        assert_eq!(raw.id_fault().map(|fault| fault.code()), Some("id_charset"));
        assert_eq!(raw.count(UsageKind::Emoji, "  ab  "), 0);
        assert_eq!(raw.count(UsageKind::Emoji, "ab"), 0);
        assert!(!format!("{raw:?}").contains("ab"));

        let mut guarded = Usage::new();
        for i in 0..50 {
            let id = format!("p{i:02}");
            guarded = record_use(&guarded, UsageKind::Emoji, &id, 0, &s);
            guarded = record_use(&guarded, UsageKind::Emoji, &id, 1, &s);
        }
        assert_eq!(guarded.len(), 50);
        guarded = record_use(&guarded, UsageKind::Emoji, "newbie", 0, &s);
        assert_eq!(guarded.len(), 50);
        assert_eq!(guarded.count(UsageKind::Emoji, "newbie"), 1);
        assert_eq!(guarded.count(UsageKind::Emoji, "p00"), 0);
    }

    #[test]
    fn top_order_and_limit() {
        let s = live("365", "500");
        let mut u = Usage::new();
        for _ in 0..3 {
            u = record_use(&u, UsageKind::Emoji, "b", 1, &s);
            u = record_use(&u, UsageKind::Emoji, "a", 1, &s);
        }
        u = record_use(&u, UsageKind::Emoji, "c", 2, &s);
        u = record_use(&u, UsageKind::Sticker, "a", 3, &s);
        u = record_use(&u, UsageKind::Sticker, "a", 4, &s);
        u = record_use(&u, UsageKind::Sticker, "a", 5, &s);
        u = record_use(&u, UsageKind::Sticker, "a", 6, &s);
        u = record_use(&u, UsageKind::Sticker, "a", 7, &s);
        u = record_use(&u, UsageKind::Sticker, "a", 8, &s);
        u = record_use(&u, UsageKind::Sticker, "a", 9, &s);
        u = record_use(&u, UsageKind::Sticker, "a", 10, &s);
        u = record_use(&u, UsageKind::Sticker, "a", 11, &s);

        let top2 = top(&u, UsageKind::Emoji, 2);
        assert_eq!(top2.len(), 2);
        assert_eq!(top2[0].id, "a");
        assert_eq!(top2[0].count, 3);
        assert_eq!(top2[0].kind, UsageKind::Emoji);
        assert_eq!(top2[1].id, "b");
        assert_eq!(top2[1].count, 3);
        assert!(top(&u, UsageKind::Emoji, 0).is_empty());
        let all = top(&u, UsageKind::Emoji, 25);
        assert_eq!(all.len(), 3);
        assert_eq!(all[2].id, "c");
        assert_eq!(all[2].count, 1);
        assert_eq!(top(&u, UsageKind::Emoji, 100).len(), 3);
        let stickers = top(&u, UsageKind::Sticker, 25);
        assert_eq!(stickers.len(), 1);
        assert_eq!(stickers[0].id, "a");
        assert_eq!(stickers[0].count, 9);
        assert_eq!(stickers[0].kind, UsageKind::Sticker);

        let mut many = Usage::new();
        for i in 0..30 {
            let id = format!("m{i:02}");
            let count = 30 - i;
            for _ in 0..count {
                many = record_use(&many, UsageKind::Emoji, &id, i64::from(i), &s);
            }
        }
        let n25 = top(&many, UsageKind::Emoji, 25);
        assert_eq!(n25.len(), 25);
        assert_eq!(n25[0].id, "m00");
        assert_eq!(n25[0].count, 30);
        assert_eq!(n25[24].id, "m24");
        assert_eq!(n25[24].count, 6);
        assert_eq!(top(&many, UsageKind::Emoji, 26).len(), 25);
        assert_eq!(top(&many, UsageKind::Emoji, 24).len(), 24);
        assert_eq!(top(&many, UsageKind::Emoji, 24)[23].id, "m23");
        assert_eq!(top(&many, UsageKind::Emoji, 24)[23].count, 7);
        let mut seen = BTreeSet::new();
        for (i, row) in n25.iter().enumerate() {
            assert!(seen.insert(row.id.clone()));
            if i > 0 {
                let prev = &n25[i - 1];
                assert!(prev.count > row.count || (prev.count == row.count && prev.id < row.id));
            }
        }
    }

    #[test]
    fn shadow_and_off() {
        let off = parsed(&[("STATSHIST_MODE", "off")]);
        let shadow = parsed(&[("STATSHIST_MODE", "shadow")]);
        let live = parsed(&[("STATSHIST_MODE", "live")]);
        let fresh = History::new(&live);
        let skipped = record_join(&fresh, 0, 0, &off);
        assert_eq!(skipped, fresh);
        assert_eq!(skipped.day_count(), 0);
        assert!(!skipped.is_shadow());
        let skipped_leave = record_leave(&fresh, 0, 0, &off);
        assert_eq!(skipped_leave, fresh);
        let skipped_total = record_member_total(&fresh, 0, 0, 9, &off);
        assert_eq!(skipped_total, fresh);

        let shadowed = record_join(&History::new(&shadow), 0, 0, &shadow);
        assert_eq!(shadowed.day_count(), 1);
        assert_eq!(shadowed.get(0).unwrap().joins, 1);
        assert!(shadowed.is_shadow());
        let still = record_join(&shadowed, 86_400, 86_400, &live);
        assert!(still.is_shadow());
        assert_eq!(still.get(1).unwrap().joins, 1);

        let lived = record_join(&History::new(&live), 0, 0, &live);
        assert!(!lived.is_shadow());
        assert_eq!(lived.get(0).unwrap().joins, 1);
        let marked = record_leave(&lived, 0, 0, &shadow);
        assert!(marked.is_shadow());
        assert_eq!(marked.get(0).unwrap().leaves, 1);

        let u0 = Usage::new();
        let u_off = record_use(&u0, UsageKind::Emoji, "e", 0, &off);
        assert_eq!(u_off, u0);
        assert_eq!(u_off.len(), 0);
        assert!(!u_off.is_shadow());
        let u_shadow = record_use(&u0, UsageKind::Sticker, "s", 0, &shadow);
        assert!(u_shadow.is_shadow());
        assert_eq!(u_shadow.count(UsageKind::Sticker, "s"), 1);
        let u_live_after = record_use(&u_shadow, UsageKind::Sticker, "s", 1, &live);
        assert!(u_live_after.is_shadow());
        assert_eq!(u_live_after.count(UsageKind::Sticker, "s"), 2);
        let u_live = record_use(&u0, UsageKind::Emoji, "e", 0, &live);
        assert!(!u_live.is_shadow());
        assert_eq!(u_live.count(UsageKind::Emoji, "e"), 1);
    }

    #[test]
    fn extremes_do_not_panic() {
        let s = live("30", "500");
        let h = record_join(&History::new(&s), i64::MAX, i64::MAX, &s);
        assert_eq!(h.get(106_751_991_167_300).unwrap().joins, 1);
        assert_eq!(h.day_count(), 1);
        let srs = series(&h, i64::MAX, 1);
        assert_eq!(srs.len(), 1);
        assert_eq!(srs[0].day, 106_751_991_167_300);
        assert_eq!(srs[0].joins, 1);
        let _ = summary(&srs);

        let h = record_join(&History::new(&s), i64::MIN, i64::MIN, &s);
        assert_eq!(h.get(-106_751_991_167_301).unwrap().joins, 1);
        let h = record_join(&h, i64::MAX, i64::MIN, &s);
        assert_eq!(h.get(-106_751_991_167_300).unwrap().joins, 1);
        assert!(h.get(106_751_991_167_300).is_none());
        assert_eq!(h.day_count(), 2);
        let srs = series(&History::new(&s), i64::MIN, 3);
        assert_eq!(srs.len(), 3);
        assert_eq!(srs[0].day, -106_751_991_167_303);
        assert_eq!(srs[1].day, -106_751_991_167_302);
        assert_eq!(srs[2].day, -106_751_991_167_301);
        assert_eq!(srs[0].joins, 0);
        assert!(srs[0].members_end.is_none());
        let _ = summary(&series(&h, i64::MIN, 30));
        let _ = summary(&series(&h, i64::MAX, u32::MAX));

        let h = record_member_total(&History::new(&s), 0, 0, u32::MAX, &s);
        assert_eq!(h.get(0).unwrap().members_end, Some(u32::MAX));
        let h = record_member_total(&h, 0, 0, 0, &s);
        assert_eq!(h.get(0).unwrap().members_end, Some(0));
        let h = record_leave(&History::new(&s), i64::MIN, i64::MIN, &s);
        assert_eq!(h.get(-106_751_991_167_301).unwrap().leaves, 1);

        let empty_id = record_use(&Usage::new(), UsageKind::Emoji, "", 0, &s);
        assert_eq!(empty_id.len(), 0);
        assert_eq!(
            empty_id.id_fault().map(|fault| fault.code()),
            Some("id_empty")
        );
        assert_eq!(empty_id.count(UsageKind::Emoji, ""), 0);
        assert!(top(&empty_id, UsageKind::Emoji, 1).is_empty());
        let long = "Q".repeat(10_000);
        let long_u = record_use(&Usage::new(), UsageKind::Sticker, &long, i64::MAX, &s);
        assert_eq!(long_u.len(), 0);
        assert_eq!(
            long_u.id_fault().map(|fault| fault.code()),
            Some("id_too_long")
        );
        assert_eq!(long_u.count(UsageKind::Sticker, &long), 0);
        let shown = format!("{long_u:?}");
        assert!(!shown.contains("QQQQQQQQQQ"));
        assert!(shown.len() < 200);

        let big = "Z".repeat(10_000);
        let settings = HistorySettings::from_lookup(|key| {
            if key == "STATSHIST_EMOJI_CAP" {
                Some(big.clone())
            } else {
                None
            }
        });
        assert_eq!(settings.emoji_cap(), 500);
        assert_eq!(settings.invalid_keys(), &["STATSHIST_EMOJI_CAP"]);
        assert!(!format!("{settings:?}").contains("ZZZZZZZZZZ"));
    }

    #[test]
    fn debug_sentinel_hides_ids_and_bad_values() {
        const SENTINEL: &str = "SENTINEL_EMOJI_zz9";
        const BAD: &str = "SENTINEL_BAD_VALUE_zz";
        let s = live("365", "500");
        let u = record_use(&Usage::new(), UsageKind::Emoji, SENTINEL, 0, &s);
        let shown = format!("{u:?}");
        assert!(!shown.contains(SENTINEL), "{shown}");
        let ranks = top(&u, UsageKind::Emoji, 1);
        assert_eq!(ranks.len(), 1);
        assert_eq!(ranks[0].id, SENTINEL);
        assert_eq!(ranks[0].count, 1);
        let rank_shown = format!("{:?}", ranks[0]);
        assert!(!rank_shown.contains(SENTINEL), "{rank_shown}");
        let h = record_join(&History::new(&s), 0, 0, &s);
        assert!(!format!("{h:?}").contains(SENTINEL));
        let settings = HistorySettings::from_lookup(|key| {
            if key == "STATSHIST_RETENTION_DAYS" {
                Some(BAD.to_string())
            } else {
                None
            }
        });
        let settings_shown = format!("{settings:?}");
        assert!(!settings_shown.contains(BAD), "{settings_shown}");
        assert_eq!(settings.invalid_keys(), &["STATSHIST_RETENTION_DAYS"]);
        assert_eq!(settings.retention_days(), 365);
    }

    #[test]
    fn seeded_sweep() {
        struct Rng(u64);
        impl Rng {
            fn next(&mut self) -> u64 {
                let mut x = self.0;
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                if x == 0 {
                    x = 0x9E37_79B9_7F4A_7C15;
                }
                self.0 = x;
                x
            }

            fn gen_at(&mut self) -> i64 {
                match self.next() % 16 {
                    0 => i64::MIN,
                    1 => i64::MAX,
                    2 => -1,
                    3 => 0,
                    4 => 86_399,
                    5 => 86_400,
                    6 => -86_401,
                    _ => {
                        let day = (self.next() % 80) as i64 - 10;
                        let sec = (self.next() % 86_400) as i64;
                        day.saturating_mul(86_400).saturating_add(sec)
                    }
                }
            }
        }

        enum Ev {
            Join(i64),
            Leave(i64),
            Total(i64, u32),
            Emoji(String, i64),
            Sticker(String, i64),
        }

        let settings = live("30", "50");
        let off = parsed(&[
            ("STATSHIST_MODE", "off"),
            ("STATSHIST_RETENTION_DAYS", "30"),
            ("STATSHIST_EMOJI_CAP", "50"),
        ]);
        let shadow = parsed(&[
            ("STATSHIST_MODE", "shadow"),
            ("STATSHIST_RETENTION_DAYS", "30"),
            ("STATSHIST_EMOJI_CAP", "50"),
        ]);
        let mut rng = Rng(0x57A7_0311_5EED);
        for stream in 0..20_000 {
            let n_events = (rng.next() % 8) + 1;
            let mut events = Vec::with_capacity(n_events as usize);
            for _ in 0..n_events {
                let at = rng.gen_at();
                let ev = match rng.next() % 5 {
                    0 => Ev::Join(at),
                    1 => Ev::Leave(at),
                    2 => Ev::Total(at, rng.next() as u32),
                    3 => Ev::Emoji(format!("id{:02}", rng.next() % 70), at),
                    _ => Ev::Sticker(format!("id{:02}", rng.next() % 70), at),
                };
                events.push(ev);
            }

            let apply = |h0: &History, u0: &Usage, evs: &[Ev]| {
                let mut h = h0.clone();
                let mut u = u0.clone();
                for ev in evs {
                    match ev {
                        Ev::Join(at) => h = record_join(&h, *at, *at, &settings),
                        Ev::Leave(at) => h = record_leave(&h, *at, *at, &settings),
                        Ev::Total(at, total) => {
                            h = record_member_total(&h, *at, *at, *total, &settings)
                        }
                        Ev::Emoji(id, at) => {
                            u = record_use(&u, UsageKind::Emoji, id, *at, &settings)
                        }
                        Ev::Sticker(id, at) => {
                            u = record_use(&u, UsageKind::Sticker, id, *at, &settings)
                        }
                    }
                    assert!(h.day_count() <= 30, "stream {stream} days");
                    assert!(u.len() <= 50, "stream {stream} usage");
                }
                (h, u)
            };

            let (h, u) = apply(&History::new(&settings), &Usage::new(), &events);
            let (h2, u2) = apply(&History::new(&settings), &Usage::new(), &events);
            assert_eq!(h, h2, "stream {stream} history replay");
            assert_eq!(u, u2, "stream {stream} usage replay");

            let now = rng.gen_at();
            let range = (rng.next() % 400) as u32;
            let srs = series(&h, now, range);
            let expect = range.clamp(1, 30) as usize;
            assert_eq!(srs.len(), expect, "stream {stream} series len");
            let mut sum_joins = 0u64;
            for point in &srs {
                match h.get(point.day) {
                    None => {
                        assert_eq!(point.joins, 0);
                        assert_eq!(point.leaves, 0);
                        assert!(point.members_end.is_none());
                    }
                    Some(stored) => assert_eq!(*point, stored),
                }
                sum_joins += u64::from(point.joins);
            }
            let stored_sum: u64 = srs
                .iter()
                .map(|p| u64::from(h.get(p.day).map(|d| d.joins).unwrap_or(0)))
                .sum();
            assert_eq!(sum_joins, stored_sum);

            if let Some(max_day) = h.newest_day() {
                if let Some(anchor) = max_day.checked_mul(86_400) {
                    let full = series(&h, anchor, 30);
                    let full_joins: u64 = full.iter().map(|p| u64::from(p.joins)).sum();
                    assert_eq!(full_joins, h.total_joins(), "stream {stream} join sum");
                    let full_leaves: u64 = full.iter().map(|p| u64::from(p.leaves)).sum();
                    assert_eq!(full_leaves, h.total_leaves(), "stream {stream} leave sum");
                }
                let oldest = max_day.saturating_sub(29);
                let before = h.clone();
                let now = max_day.saturating_mul(86_400);
                let after = record_join(&before, i64::MIN, now, &settings);
                for day in oldest..=max_day {
                    if let Some(prev) = before.get(day) {
                        let now_point = after.get(day).expect("lost a day newer than retention");
                        assert!(now_point.joins >= prev.joins);
                        assert_eq!(now_point.leaves, prev.leaves);
                        assert_eq!(now_point.members_end, prev.members_end);
                    }
                }
                assert!(after.day_count() <= 30);
                assert_eq!(after.newest_day(), before.newest_day());
            }

            for kind in [UsageKind::Emoji, UsageKind::Sticker] {
                let ranks = top(&u, kind, 25);
                assert!(ranks.len() <= 25);
                let mut seen = BTreeSet::new();
                for (i, row) in ranks.iter().enumerate() {
                    assert!(seen.insert(row.id.clone()));
                    assert_eq!(row.kind, kind);
                    assert_eq!(row.count, u.count(kind, &row.id));
                    if i > 0 {
                        let prev = &ranks[i - 1];
                        assert!(
                            prev.count > row.count || (prev.count == row.count && prev.id < row.id)
                        );
                    }
                }
            }

            if stream % 100 == 0 {
                let frozen = record_join(&h, 123, 123, &off);
                assert_eq!(frozen, h);
                let side = record_join(&History::new(&shadow), 0, 0, &shadow);
                assert!(side.is_shadow());
                assert_eq!(side.get(0).unwrap().joins, 1);
                let used = record_use(&Usage::new(), UsageKind::Emoji, "side", 0, &shadow);
                assert!(used.is_shadow());
                assert_eq!(used.count(UsageKind::Emoji, "side"), 1);
                let unused = record_use(&used, UsageKind::Emoji, "side", 1, &off);
                assert_eq!(unused, used);
            }
        }
    }

    #[test]
    fn clock_recoverable_policy() {
        let s = live("30", "500");

        // Reviewer's exact sequence: a future spike must not delete day 0 or stick.
        let h = record_join(&History::new(&s), 0, 0, &s);
        assert_eq!(h.get(0).map(|p| p.joins), Some(1));
        assert_eq!(h.newest_day(), Some(0));
        let spiked = record_join(&h, i64::MAX, i64::MAX, &s);
        assert_eq!(
            spiked.get(0).map(|p| p.joins),
            Some(1),
            "spike must not delete day 0"
        );
        assert_eq!(
            spiked.newest_day(),
            Some(0),
            "spike must not poison newest_day"
        );
        assert!(spiked.get(106_751_991_167_300).is_none());
        assert_eq!(spiked.day_count(), 1);
        assert_eq!(
            spiked.clock_fault().map(|fault| fault.code()),
            Some("clock_future_jump")
        );
        let shown = format!("{spiked:?}");
        assert!(shown.contains("clock_future_jump"), "{shown}");
        assert!(!shown.contains("106751991167300"), "{shown}");
        assert!(!shown.contains("9223372036854775807"), "{shown}");
        let after = record_join(&spiked, 0, 0, &s);
        assert_eq!(after.get(0).map(|p| p.joins), Some(2));
        assert_eq!(after.newest_day(), Some(0));
        assert!(after.get(106_751_991_167_300).is_none());
        assert_eq!(after.clock_fault(), None);
        assert_eq!(after.day_count(), 1);

        // A repeated future spike still must not adopt the bad clock.
        let mut repeated = record_join(&History::new(&s), 0, 0, &s);
        for _ in 0..3 {
            repeated = record_join(&repeated, i64::MAX, i64::MAX, &s);
            assert_eq!(
                repeated.clock_fault().map(|fault| fault.code()),
                Some("clock_future_jump")
            );
            assert_eq!(repeated.get(0).map(|p| p.joins), Some(1));
            assert_eq!(repeated.newest_day(), Some(0));
            assert!(repeated.get(106_751_991_167_300).is_none());
        }
        repeated = record_join(&repeated, 86_400, 86_400, &s);
        assert_eq!(repeated.get(0).map(|p| p.joins), Some(1));
        assert_eq!(repeated.get(1).map(|p| p.joins), Some(1));
        assert_eq!(repeated.newest_day(), Some(1));
        assert_eq!(repeated.clock_fault(), None);

        // Spike, then normal events: prior history and the new events survive.
        let mut h = History::new(&s);
        h = record_join(&h, 0, 0, &s);
        h = record_leave(&h, 86_400, 86_400, &s);
        h = record_member_total(&h, 86_400, 86_400, 7, &s);
        h = record_join(&h, i64::MAX, i64::MAX, &s);
        assert_eq!(
            h.clock_fault().map(|fault| fault.code()),
            Some("clock_future_jump")
        );
        h = record_join(&h, 2 * 86_400, 2 * 86_400, &s);
        h = record_leave(&h, 3 * 86_400, 3 * 86_400, &s);
        assert_eq!(h.get(0).map(|p| p.joins), Some(1));
        assert_eq!(h.get(1).map(|p| p.leaves), Some(1));
        assert_eq!(h.get(1).map(|p| p.members_end), Some(Some(7)));
        assert_eq!(h.get(2).map(|p| p.joins), Some(1));
        assert_eq!(h.get(3).map(|p| p.leaves), Some(1));
        assert_eq!(h.newest_day(), Some(3));
        assert_eq!(h.day_count(), 4);
        assert_eq!(h.clock_fault(), None);
        assert!(h.get(106_751_991_167_300).is_none());

        // Within-bound backward clock keeps newer points. An extreme one does not delete them.
        let mut h = History::new(&s);
        h = record_join(&h, 10 * 86_400, 10 * 86_400, &s);
        h = record_join(&h, 20 * 86_400, 20 * 86_400, &s);
        h = record_join(&h, 5 * 86_400, 5 * 86_400, &s);
        assert_eq!(h.clock_fault(), None);
        assert_eq!(h.get(5).map(|p| p.joins), Some(1));
        assert_eq!(h.get(10).map(|p| p.joins), Some(1));
        assert_eq!(h.get(20).map(|p| p.joins), Some(1));
        assert_eq!(h.newest_day(), Some(20));
        let back = record_join(&h, i64::MIN, i64::MIN, &s);
        assert_eq!(
            back.clock_fault().map(|fault| fault.code()),
            Some("clock_backward_jump")
        );
        assert_eq!(back.get(5).map(|p| p.joins), Some(1));
        assert_eq!(back.get(10).map(|p| p.joins), Some(1));
        assert_eq!(back.get(20).map(|p| p.joins), Some(1));
        assert_eq!(back.newest_day(), Some(20));
        assert!(back.get(-106_751_991_167_301).is_none());
        let shown = format!("{back:?}");
        assert!(shown.contains("clock_backward_jump"), "{shown}");
        assert!(!shown.contains("9223372036854775808"), "{shown}");
        let again = record_join(&back, 21 * 86_400, 21 * 86_400, &s);
        assert_eq!(again.clock_fault(), None);
        assert_eq!(again.get(21).map(|p| p.joins), Some(1));
        assert_eq!(again.get(20).map(|p| p.joins), Some(1));
        assert_eq!(again.newest_day(), Some(21));

        // Backward jump bound: 4096 accepted, 4097 refused. The anchor day survives both.
        let anchor = 5_000_i64;
        let base = record_join(&History::new(&s), anchor * 86_400, anchor * 86_400, &s);
        let edge = anchor - 4_096;
        let kept = record_join(&base, edge * 86_400, edge * 86_400, &s);
        assert_eq!(kept.clock_fault(), None);
        assert_eq!(kept.get(anchor).map(|p| p.joins), Some(1));
        assert_eq!(kept.newest_day(), Some(anchor));
        let over = anchor - 4_097;
        let refused = record_join(&base, over * 86_400, over * 86_400, &s);
        assert_eq!(
            refused.clock_fault().map(|fault| fault.code()),
            Some("clock_backward_jump")
        );
        assert_eq!(refused.get(anchor).map(|p| p.joins), Some(1));
        assert_eq!(refused.newest_day(), Some(anchor));
        assert!(refused.get(over).is_none());

        // Forward jump bound: 4096 accepted and ages a 30-day window. 4097 refused.
        let start = record_join(&History::new(&s), 0, 0, &s);
        let forward = record_join(&start, 4_096 * 86_400, 4_096 * 86_400, &s);
        assert_eq!(forward.clock_fault(), None);
        assert!(forward.get(0).is_none());
        assert_eq!(forward.get(4_096).map(|p| p.joins), Some(1));
        assert_eq!(forward.newest_day(), Some(4_096));
        assert_eq!(forward.day_count(), 1);
        let too_far = record_join(&start, 4_097 * 86_400, 4_097 * 86_400, &s);
        assert_eq!(
            too_far.clock_fault().map(|fault| fault.code()),
            Some("clock_future_jump")
        );
        assert_eq!(too_far.get(0).map(|p| p.joins), Some(1));
        assert!(too_far.get(4_097).is_none());
        assert_eq!(too_far.newest_day(), Some(0));

        // Multi-month gap inside retention keeps both days.
        let wide = live("365", "500");
        let mut gap = record_join(&History::new(&wide), 0, 0, &wide);
        gap = record_join(&gap, 120 * 86_400, 120 * 86_400, &wide);
        assert_eq!(gap.clock_fault(), None);
        assert_eq!(gap.get(0).map(|p| p.joins), Some(1));
        assert_eq!(gap.get(120).map(|p| p.joins), Some(1));
        assert_eq!(gap.newest_day(), Some(120));
        assert_eq!(gap.day_count(), 2);

        // Downtime longer than retention, still inside the jump bound, ages day 0 out.
        let mut aged = record_join(&History::new(&s), 0, 0, &s);
        aged = record_join(&aged, 90 * 86_400, 90 * 86_400, &s);
        assert_eq!(aged.clock_fault(), None);
        assert!(aged.get(0).is_none());
        assert_eq!(aged.get(90).map(|p| p.joins), Some(1));
        assert_eq!(aged.newest_day(), Some(90));
        assert_eq!(aged.day_count(), 1);

        // Longer than max retention (1095) and still inside 4096: ages out.
        let max_ret = live("1095", "500");
        let mut long = record_join(&History::new(&max_ret), 0, 0, &max_ret);
        long = record_join(&long, 1_096 * 86_400, 1_096 * 86_400, &max_ret);
        assert_eq!(long.clock_fault(), None);
        assert!(long.get(0).is_none());
        assert_eq!(long.get(1_096).map(|p| p.joins), Some(1));
        assert_eq!(long.newest_day(), Some(1_096));

        // Retention edge: days 0..=29 kept, day 30 prunes day 0 and keeps day 1.
        let mut edge_h = History::new(&s);
        for day in 0..=29 {
            edge_h = record_join(&edge_h, day * 86_400, day * 86_400, &s);
        }
        assert_eq!(edge_h.day_count(), 30);
        assert_eq!(edge_h.get(0).map(|p| p.joins), Some(1));
        assert_eq!(edge_h.get(29).map(|p| p.joins), Some(1));
        assert_eq!(edge_h.newest_day(), Some(29));
        edge_h = record_join(&edge_h, 30 * 86_400, 30 * 86_400, &s);
        assert_eq!(edge_h.day_count(), 30);
        assert!(edge_h.get(0).is_none());
        assert_eq!(edge_h.get(1).map(|p| p.joins), Some(1));
        assert_eq!(edge_h.get(30).map(|p| p.joins), Some(1));
        assert_eq!(edge_h.newest_day(), Some(30));

        // A first-event spike must not wedge. Two far-backward calls keep it; the third adopts.
        let far = 20_000_i64;
        let mut poisoned = record_join(&History::new(&s), far * 86_400, far * 86_400, &s);
        assert_eq!(poisoned.get(far).map(|p| p.joins), Some(1));
        assert_eq!(poisoned.newest_day(), Some(far));
        poisoned = record_join(&poisoned, 0, 0, &s);
        assert_eq!(
            poisoned.clock_fault().map(|fault| fault.code()),
            Some("clock_backward_jump")
        );
        assert_eq!(poisoned.get(far).map(|p| p.joins), Some(1));
        assert!(poisoned.get(0).is_none());
        assert_eq!(poisoned.newest_day(), Some(far));
        poisoned = record_join(&poisoned, 86_400, 86_400, &s);
        assert_eq!(
            poisoned.clock_fault().map(|fault| fault.code()),
            Some("clock_backward_jump")
        );
        assert_eq!(poisoned.get(far).map(|p| p.joins), Some(1));
        assert!(poisoned.get(1).is_none());
        poisoned = record_join(&poisoned, 2 * 86_400, 2 * 86_400, &s);
        assert_eq!(poisoned.clock_fault(), None);
        assert!(poisoned.get(far).is_none());
        assert_eq!(poisoned.get(2).map(|p| p.joins), Some(1));
        assert_eq!(poisoned.newest_day(), Some(2));
        assert_eq!(poisoned.day_count(), 1);
    }

    #[test]
    fn opaque_id_bounds() {
        let s = live("30", "50");
        let off = parsed(&[("STATSHIST_MODE", "off"), ("STATSHIST_EMOJI_CAP", "50")]);
        let shadow = parsed(&[("STATSHIST_MODE", "shadow"), ("STATSHIST_EMOJI_CAP", "50")]);

        let max_id = "a".repeat(32);
        let accepted = record_use(&Usage::new(), UsageKind::Emoji, &max_id, 7, &s);
        assert_eq!(accepted.id_fault(), None);
        assert_eq!(accepted.len(), 1);
        assert_eq!(accepted.count(UsageKind::Emoji, &max_id), 1);
        assert_eq!(top(&accepted, UsageKind::Emoji, 1)[0].id, max_id);
        assert_eq!(top(&accepted, UsageKind::Emoji, 1)[0].count, 1);
        let shown = format!("{accepted:?}");
        assert!(!shown.contains(&max_id), "{shown}");
        let rank = format!("{:?}", top(&accepted, UsageKind::Emoji, 1)[0]);
        assert!(!rank.contains(&max_id), "{rank}");

        let over = "b".repeat(33);
        let refused = record_use(&Usage::new(), UsageKind::Sticker, &over, 7, &s);
        assert_eq!(refused.len(), 0);
        assert_eq!(
            refused.id_fault().map(|fault| fault.code()),
            Some("id_too_long")
        );
        assert_eq!(refused.count(UsageKind::Sticker, &over), 0);
        assert!(top(&refused, UsageKind::Sticker, 1).is_empty());

        let empty = record_use(&Usage::new(), UsageKind::Emoji, "", 0, &s);
        assert_eq!(empty.len(), 0);
        assert_eq!(empty.id_fault().map(|fault| fault.code()), Some("id_empty"));
        assert_eq!(empty.count(UsageKind::Emoji, ""), 0);
        assert!(!empty.is_shadow());

        let non_ascii = record_use(&Usage::new(), UsageKind::Emoji, "caf\u{00e9}", 0, &s);
        assert_eq!(non_ascii.len(), 0);
        assert_eq!(
            non_ascii.id_fault().map(|fault| fault.code()),
            Some("id_charset")
        );
        assert_eq!(non_ascii.count(UsageKind::Emoji, "caf\u{00e9}"), 0);
        assert!(!format!("{non_ascii:?}").contains("caf"));

        let hyphen = record_use(&Usage::new(), UsageKind::Emoji, "ab-cd", 0, &s);
        assert_eq!(
            hyphen.id_fault().map(|fault| fault.code()),
            Some("id_charset")
        );
        assert_eq!(hyphen.len(), 0);
        assert_eq!(hyphen.count(UsageKind::Emoji, "ab"), 0);

        let mb = "Z".repeat(1_000_000);
        let huge = record_use(&Usage::new(), UsageKind::Sticker, &mb, i64::MAX, &s);
        assert_eq!(huge.len(), 0);
        assert_eq!(
            huge.id_fault().map(|fault| fault.code()),
            Some("id_too_long")
        );
        assert_eq!(huge.count(UsageKind::Sticker, &mb), 0);
        let huge_shown = format!("{huge:?}");
        assert!(!huge_shown.contains("ZZZZZZZZZZ"), "{huge_shown}");
        assert!(huge_shown.len() < 200, "{}", huge_shown.len());
        assert!(top(&huge, UsageKind::Sticker, 5).is_empty());

        let snowflake = record_use(&Usage::new(), UsageKind::Emoji, "123456789012345678", 1, &s);
        assert_eq!(snowflake.count(UsageKind::Emoji, "123456789012345678"), 1);
        assert_eq!(snowflake.id_fault(), None);
        let mixed = record_use(&Usage::new(), UsageKind::Sticker, "AbC_12", 2, &s);
        assert_eq!(mixed.count(UsageKind::Sticker, "AbC_12"), 1);
        assert_eq!(mixed.count(UsageKind::Sticker, "abc_12"), 0);

        let skipped = record_use(&Usage::new(), UsageKind::Emoji, "", 0, &off);
        assert_eq!(skipped, Usage::new());
        assert_eq!(skipped.id_fault(), None);
        assert_eq!(skipped.len(), 0);

        let marked = record_use(&Usage::new(), UsageKind::Emoji, "", 0, &shadow);
        assert!(!marked.is_shadow());
        assert_eq!(
            marked.id_fault().map(|fault| fault.code()),
            Some("id_empty")
        );
        let then = record_use(&marked, UsageKind::Emoji, "ok", 3, &shadow);
        assert!(then.is_shadow());
        assert_eq!(then.id_fault(), None);
        assert_eq!(then.count(UsageKind::Emoji, "ok"), 1);

        let mut full = Usage::new();
        for i in 0..50 {
            let id = format!("k{i:02}");
            full = record_use(&full, UsageKind::Emoji, &id, i64::from(i), &s);
        }
        assert_eq!(full.len(), 50);
        let blocked = record_use(&full, UsageKind::Emoji, &mb, 9, &s);
        assert_eq!(blocked.len(), 50);
        assert_eq!(
            blocked.id_fault().map(|fault| fault.code()),
            Some("id_too_long")
        );
        assert_eq!(blocked.count(UsageKind::Emoji, "k00"), 1);
        assert_eq!(blocked.count(UsageKind::Emoji, &mb), 0);
    }

    #[test]
    fn oracle_window_sweep() {
        // Vec fold written here. It does not call series, get, prune, or record_*.
        struct Rng(u64);
        impl Rng {
            fn next(&mut self) -> u64 {
                let mut x = self.0;
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                if x == 0 {
                    x = 0x9E37_79B9_7F4A_7C15;
                }
                self.0 = x;
                x
            }
        }

        struct DayRec {
            day: i64,
            joins: u32,
            leaves: u32,
            members: Option<u32>,
        }
        struct UseRec {
            emoji: bool,
            id: String,
            count: u32,
            first_seen: i64,
        }

        fn day_index(at: i64) -> i64 {
            at.div_euclid(86_400)
        }

        fn plausible(last: Option<i64>, now_day: i64) -> bool {
            let Some(prev) = last else {
                return true;
            };
            now_day.saturating_sub(prev) <= 4_096 && prev.saturating_sub(now_day) <= 4_096
        }

        fn clamp_day(at: i64, now_day: i64) -> i64 {
            let raw = day_index(at);
            let limit = now_day.saturating_add(1);
            if raw > limit {
                limit
            } else {
                raw
            }
        }

        fn prune_days(days: &mut Vec<DayRec>) {
            let Some(max_day) = days.iter().map(|row| row.day).max() else {
                return;
            };
            let oldest = max_day.saturating_sub(29);
            days.retain(|row| row.day >= oldest);
        }

        fn ensure_day(days: &mut Vec<DayRec>, day: i64) -> usize {
            if let Some(index) = days.iter().position(|row| row.day == day) {
                index
            } else {
                days.push(DayRec {
                    day,
                    joins: 0,
                    leaves: 0,
                    members: None,
                });
                days.len() - 1
            }
        }

        fn oracle_join(days: &mut Vec<DayRec>, at: i64, now_day: i64) {
            let index = ensure_day(days, clamp_day(at, now_day));
            days[index].joins = days[index].joins.saturating_add(1);
            prune_days(days);
        }

        fn oracle_leave(days: &mut Vec<DayRec>, at: i64, now_day: i64) {
            let index = ensure_day(days, clamp_day(at, now_day));
            days[index].leaves = days[index].leaves.saturating_add(1);
            prune_days(days);
        }

        fn oracle_total(days: &mut Vec<DayRec>, at: i64, now_day: i64, total: u32) {
            let index = ensure_day(days, clamp_day(at, now_day));
            days[index].members = Some(total);
            prune_days(days);
        }

        fn oracle_use(uses: &mut Vec<UseRec>, emoji: bool, id: &str, at: i64) {
            if let Some(row) = uses
                .iter_mut()
                .find(|row| row.emoji == emoji && row.id == id)
            {
                row.count = row.count.saturating_add(1);
                return;
            }
            uses.push(UseRec {
                emoji,
                id: id.to_string(),
                count: 1,
                first_seen: at,
            });
            while uses.len() > 50 {
                let mut victim: Option<usize> = None;
                for (index, row) in uses.iter().enumerate() {
                    if row.emoji == emoji && row.id == id {
                        continue;
                    }
                    let replace = match victim {
                        None => true,
                        Some(best) => {
                            let other = &uses[best];
                            let row_key = (
                                row.count,
                                row.first_seen,
                                row.id.as_str(),
                                u8::from(!row.emoji),
                            );
                            let other_key = (
                                other.count,
                                other.first_seen,
                                other.id.as_str(),
                                u8::from(!other.emoji),
                            );
                            row_key < other_key
                        }
                    };
                    if replace {
                        victim = Some(index);
                    }
                }
                match victim {
                    Some(index) => {
                        uses.remove(index);
                    }
                    None => break,
                }
            }
        }

        fn assert_oracle(h: &History, u: &Usage, days: &[DayRec], uses: &[UseRec], label: &str) {
            assert_eq!(h.day_count(), days.len(), "{label} days");
            let mut joins = 0u64;
            let mut leaves = 0u64;
            for row in days {
                let point = h
                    .get(row.day)
                    .unwrap_or_else(|| panic!("{label} missing {}", row.day));
                assert_eq!(point.joins, row.joins, "{label} joins {}", row.day);
                assert_eq!(point.leaves, row.leaves, "{label} leaves {}", row.day);
                assert_eq!(
                    point.members_end, row.members,
                    "{label} members {}",
                    row.day
                );
                joins += u64::from(row.joins);
                leaves += u64::from(row.leaves);
            }
            assert_eq!(h.total_joins(), joins, "{label} join sum");
            assert_eq!(h.total_leaves(), leaves, "{label} leave sum");
            assert_eq!(u.len(), uses.len(), "{label} uses");
            for row in uses {
                let kind = if row.emoji {
                    UsageKind::Emoji
                } else {
                    UsageKind::Sticker
                };
                assert_eq!(u.count(kind, &row.id), row.count, "{label} {}", row.id);
            }
        }

        let settings = live("30", "50");
        assert_eq!(settings.retention_days(), 30);
        assert_eq!(settings.emoji_cap(), 50);

        let mut days = Vec::new();
        let mut uses = Vec::new();
        let mut last: Option<i64> = None;
        let mut h = History::new(&settings);
        let mut u = Usage::new();
        for day in 0..=39 {
            let at = day * 86_400;
            assert!(plausible(last, day));
            oracle_join(&mut days, at, day);
            h = record_join(&h, at, at, &settings);
            last = Some(day);
        }
        assert_eq!(h.day_count(), 30);
        assert!(h.get(9).is_none());
        assert_eq!(h.get(10).map(|p| p.joins), Some(1));
        assert_eq!(h.get(39).map(|p| p.joins), Some(1));
        assert_eq!(h.total_joins(), 30);
        assert_eq!(h.newest_day(), Some(39));
        assert_oracle(&h, &u, &days, &uses, "after 40 days");

        let back_day = 34_i64;
        assert!(plausible(last, back_day));
        oracle_join(&mut days, back_day * 86_400, back_day);
        h = record_join(&h, back_day * 86_400, back_day * 86_400, &settings);
        last = Some(back_day);
        assert_eq!(h.get(39).map(|p| p.joins), Some(1));
        assert_eq!(h.get(34).map(|p| p.joins), Some(2));
        assert_eq!(h.get(10).map(|p| p.joins), Some(1));
        assert_eq!(h.newest_day(), Some(39));
        assert_eq!(h.total_joins(), 31);
        assert_oracle(&h, &u, &days, &uses, "backward to 34");

        let before_joins = h.total_joins();
        let before_newest = h.newest_day();
        h = record_join(&h, i64::MAX, i64::MAX, &settings);
        assert_eq!(h.total_joins(), before_joins, "spike deleted history");
        assert_eq!(h.newest_day(), before_newest, "spike moved newest_day");
        assert_eq!(
            h.clock_fault().map(|fault| fault.code()),
            Some("clock_future_jump")
        );
        assert_oracle(&h, &u, &days, &uses, "after spike");

        assert!(plausible(last, 40));
        oracle_join(&mut days, 40 * 86_400, 40);
        h = record_join(&h, 40 * 86_400, 40 * 86_400, &settings);
        assert!(h.get(10).is_none());
        assert_eq!(h.get(11).map(|p| p.joins), Some(1));
        assert_eq!(h.get(34).map(|p| p.joins), Some(2));
        assert_eq!(h.get(40).map(|p| p.joins), Some(1));
        assert_eq!(h.newest_day(), Some(40));
        assert_eq!(h.day_count(), 30);
        assert_eq!(h.total_joins(), 31);
        assert_eq!(h.clock_fault(), None);
        assert_oracle(&h, &u, &days, &uses, "day 40");

        // at two days past now clamps to now+1. Hand check, then the oracle.
        oracle_join(&mut days, 42 * 86_400, 40);
        h = record_join(&h, 42 * 86_400, 40 * 86_400, &settings);
        assert!(h.get(42).is_none());
        assert_eq!(h.get(41).map(|p| p.joins), Some(1));
        assert_eq!(h.newest_day(), Some(41));
        assert_oracle(&h, &u, &days, &uses, "clamped future at");

        for i in 0..60 {
            let id = format!("e{i:02}");
            oracle_use(&mut uses, true, &id, i64::from(i));
            u = record_use(&u, UsageKind::Emoji, &id, i64::from(i), &settings);
        }
        assert_eq!(u.len(), 50);
        assert_eq!(u.count(UsageKind::Emoji, "e09"), 0);
        assert_eq!(u.count(UsageKind::Emoji, "e10"), 1);
        assert_eq!(u.count(UsageKind::Emoji, "e59"), 1);
        assert_oracle(&h, &u, &days, &uses, "cap 50");
        oracle_use(&mut uses, false, "e10", 100);
        u = record_use(&u, UsageKind::Sticker, "e10", 100, &settings);
        assert_eq!(u.len(), 50);
        assert_eq!(u.count(UsageKind::Emoji, "e10"), 0);
        assert_eq!(u.count(UsageKind::Sticker, "e10"), 1);
        assert_eq!(u.count(UsageKind::Emoji, "e11"), 1);
        assert_oracle(&h, &u, &days, &uses, "sticker eviction");

        let mut rng = Rng(0x57A7_0C10_5EED);
        for stream in 0..30 {
            let mut clock = (rng.next() % 150) as i64;
            let mut seen = None;
            let mut days = Vec::new();
            let mut uses = Vec::new();
            let mut h = History::new(&settings);
            let mut u = Usage::new();
            for step in 0..40 {
                if rng.next().is_multiple_of(5) {
                    clock = clock.saturating_sub(1);
                } else {
                    clock = clock.saturating_add((rng.next() % 3) as i64);
                }
                if step == 20 {
                    clock = clock.saturating_add(35);
                }
                let now_day = clock;
                let now = now_day.saturating_mul(86_400);
                let at = now.saturating_add((rng.next() % 100) as i64);
                assert!(
                    plausible(seen, now_day),
                    "stream {stream} clock left the bound"
                );
                seen = Some(now_day);
                match rng.next() % 3 {
                    0 => {
                        oracle_join(&mut days, at, now_day);
                        h = record_join(&h, at, now, &settings);
                    }
                    1 => {
                        oracle_leave(&mut days, at, now_day);
                        h = record_leave(&h, at, now, &settings);
                    }
                    _ => {
                        let total = rng.next() as u32;
                        oracle_total(&mut days, at, now_day, total);
                        h = record_member_total(&h, at, now, total, &settings);
                    }
                }
                assert!(h.day_count() <= 30, "stream {stream} days");
            }
            clock = clock.saturating_sub(3);
            let now = clock.saturating_mul(86_400);
            assert!(plausible(seen, clock), "stream {stream} backward");
            oracle_join(&mut days, now, clock);
            h = record_join(&h, now, now, &settings);
            seen = Some(clock);
            assert_oracle(&h, &u, &days, &uses, &format!("stream {stream} backward"));

            let joins_before = h.total_joins();
            let newest_before = h.newest_day();
            h = record_join(&h, i64::MAX, i64::MAX, &settings);
            assert_eq!(h.total_joins(), joins_before, "stream {stream} spike");
            assert_eq!(h.newest_day(), newest_before, "stream {stream} spike day");
            assert_eq!(
                h.clock_fault().map(|fault| fault.code()),
                Some("clock_future_jump"),
                "stream {stream} spike code"
            );
            assert_oracle(&h, &u, &days, &uses, &format!("stream {stream} spike"));

            h = record_join(&h, i64::MIN, i64::MIN, &settings);
            assert_eq!(h.total_joins(), joins_before, "stream {stream} min");
            assert_eq!(h.newest_day(), newest_before, "stream {stream} min day");
            assert_eq!(
                h.clock_fault().map(|fault| fault.code()),
                Some("clock_backward_jump")
            );
            assert_oracle(&h, &u, &days, &uses, &format!("stream {stream} min"));

            for i in 0..60 {
                let id = format!("s{stream:02}{i:02}");
                oracle_use(&mut uses, true, &id, i64::from(i));
                u = record_use(&u, UsageKind::Emoji, &id, i64::from(i), &settings);
            }
            assert_eq!(u.len(), 50, "stream {stream} cap");
            for _ in 0..15 {
                let i = (rng.next() % 60) as i64;
                let id = format!("s{stream:02}{i:02}");
                let emoji = rng.next().is_multiple_of(2);
                let at = 1_000 + i;
                oracle_use(&mut uses, emoji, &id, at);
                let kind = if emoji {
                    UsageKind::Emoji
                } else {
                    UsageKind::Sticker
                };
                u = record_use(&u, kind, &id, at, &settings);
                assert!(u.len() <= 50, "stream {stream} cap hold");
            }
            assert_oracle(&h, &u, &days, &uses, &format!("stream {stream} uses"));

            clock = clock.saturating_add(1);
            let now = clock.saturating_mul(86_400);
            assert!(plausible(seen, clock), "stream {stream} recover clock");
            oracle_join(&mut days, now, clock);
            h = record_join(&h, now, now, &settings);
            assert_eq!(h.clock_fault(), None, "stream {stream} recovered");
            assert_eq!(
                h.get(clock).map(|p| p.joins).unwrap_or(0),
                days.iter()
                    .find(|row| row.day == clock)
                    .map(|row| row.joins)
                    .unwrap_or(0)
            );
            assert_oracle(&h, &u, &days, &uses, &format!("stream {stream} recovered"));
        }
    }

    #[test]
    fn forward_spike_resets_backward_counter() {
        let s = live("30", "500");
        let anchor = 5_000_i64;
        let back = anchor - 4_097;
        let spike = anchor + 4_097;
        let at = |day: i64| day * 86_400;

        let h = record_join(&History::new(&s), at(anchor), at(anchor), &s);
        assert_eq!(h.newest_day(), Some(5_000));
        assert_eq!(h.get(5_000).map(|p| p.joins), Some(1));
        assert_eq!(h.clock_fault(), None);
        assert_eq!(h.pending_hits, 0);

        // Backward observation: hit 1. Refused. History kept.
        let hit1 = record_join(&h, at(back), at(back), &s);
        assert_eq!(hit1.pending_hits, 1);
        assert_eq!(hit1.pending_day, Some(903));
        assert_eq!(
            hit1.clock_fault().map(|fault| fault.code()),
            Some("clock_backward_jump")
        );
        assert_eq!(hit1.get(5_000).map(|p| p.joins), Some(1));
        assert_eq!(hit1.newest_day(), Some(5_000));
        assert!(hit1.get(903).is_none());

        // Forward spike resets the backward counter.
        let spiked = record_join(&hit1, at(spike), at(spike), &s);
        assert_eq!(spiked.pending_hits, 0);
        assert_eq!(spiked.pending_day, None);
        assert_eq!(
            spiked.clock_fault().map(|fault| fault.code()),
            Some("clock_future_jump")
        );
        assert_eq!(spiked.get(5_000).map(|p| p.joins), Some(1));
        assert_eq!(spiked.newest_day(), Some(5_000));
        assert!(spiked.get(9_097).is_none());

        // Backward observation: hit 1 again, not a continuation of the pre-spike hit.
        let again = record_join(&spiked, at(back), at(back), &s);
        assert_eq!(again.pending_hits, 1);
        assert_eq!(
            again.clock_fault().map(|fault| fault.code()),
            Some("clock_backward_jump")
        );
        assert_eq!(again.get(5_000).map(|p| p.joins), Some(1));
        assert_eq!(again.newest_day(), Some(5_000));
        assert!(again.get(903).is_none());

        // Hit 2: still refused, history kept.
        let hit2 = record_join(&again, at(back), at(back), &s);
        assert_eq!(hit2.pending_hits, 2);
        assert_eq!(
            hit2.clock_fault().map(|fault| fault.code()),
            Some("clock_backward_jump")
        );
        assert_eq!(hit2.get(5_000).map(|p| p.joins), Some(1));
        assert_eq!(hit2.newest_day(), Some(5_000));
        assert!(hit2.get(903).is_none());
        assert_eq!(hit2.day_count(), 1);

        // Hit 3: adopts. Day 5000 is newer than now + 1, so it is dropped.
        let adopted = record_join(&hit2, at(back), at(back), &s);
        assert_eq!(adopted.pending_hits, 0);
        assert_eq!(adopted.clock_fault(), None);
        assert!(adopted.get(5_000).is_none());
        assert_eq!(adopted.get(903).map(|p| p.joins), Some(1));
        assert_eq!(adopted.newest_day(), Some(903));
    }

    // ST3-Q boundary coverage. Synthetic days only. Each helper call records one join whose
    // `at` and `now` are the start of the given day.
    fn join_on_days(start: &History, days: &[i64], s: &HistorySettings) -> History {
        days.iter().fold(start.clone(), |h, day| {
            record_join(&h, day * 86_400, day * 86_400, s)
        })
    }

    #[test]
    fn backward_adopt_needs_clocks_within_4096_days_of_each_other() {
        let s = live("30", "500");
        let base = record_join(&History::new(&s), 20_000 * 86_400, 20_000 * 86_400, &s);
        let code = |h: &History| h.clock_fault().map(|fault| fault.code());

        // Ascending, each step exactly 4096 days: three agreeing clocks adopt on the third.
        let two = join_on_days(&base, &[100, 4_196], &s);
        assert_eq!(code(&two), Some("clock_backward_jump"));
        assert_eq!(two.get(20_000).map(|p| p.joins), Some(1));
        let asc = join_on_days(&base, &[100, 4_196, 8_292], &s);
        assert_eq!(asc.clock_fault(), None);
        assert!(asc.get(20_000).is_none());
        assert_eq!(asc.get(8_292).map(|p| p.joins), Some(1));
        assert_eq!(asc.newest_day(), Some(8_292));
        assert_eq!(asc.day_count(), 1);

        // Descending, each step exactly 4096 days: same result.
        let desc = join_on_days(&base, &[8_292, 4_196, 100], &s);
        assert_eq!(desc.clock_fault(), None);
        assert!(desc.get(20_000).is_none());
        assert_eq!(desc.get(100).map(|p| p.joins), Some(1));
        assert_eq!(desc.newest_day(), Some(100));

        // Ascending step of 4097 days disagrees and restarts the count at one.
        let split = join_on_days(&base, &[100, 4_197, 4_197], &s);
        assert_eq!(code(&split), Some("clock_backward_jump"));
        assert_eq!(split.get(20_000).map(|p| p.joins), Some(1));
        assert!(split.get(4_197).is_none());
        assert_eq!(split.newest_day(), Some(20_000));
        assert_eq!(split.day_count(), 1);
        let split_done = join_on_days(&split, &[4_197], &s);
        assert_eq!(split_done.clock_fault(), None);
        assert!(split_done.get(20_000).is_none());
        assert_eq!(split_done.get(4_197).map(|p| p.joins), Some(1));
        assert_eq!(split_done.newest_day(), Some(4_197));

        // Descending step of 4097 days disagrees too.
        let split_desc = join_on_days(&base, &[4_197, 100, 100], &s);
        assert_eq!(code(&split_desc), Some("clock_backward_jump"));
        assert_eq!(split_desc.get(20_000).map(|p| p.joins), Some(1));
        assert_eq!(split_desc.newest_day(), Some(20_000));
        let split_desc_done = join_on_days(&split_desc, &[100], &s);
        assert_eq!(split_desc_done.clock_fault(), None);
        assert!(split_desc_done.get(20_000).is_none());
        assert_eq!(split_desc_done.newest_day(), Some(100));
    }

    #[test]
    fn accepted_record_restarts_backward_count() {
        let s = live("30", "500");
        let base = record_join(&History::new(&s), 20_000 * 86_400, 20_000 * 86_400, &s);

        let two = join_on_days(&base, &[100, 100], &s);
        assert_eq!(
            two.clock_fault().map(|fault| fault.code()),
            Some("clock_backward_jump")
        );
        // A normal record on the anchor clock clears the fault and the count.
        let healed = join_on_days(&two, &[20_000], &s);
        assert_eq!(healed.clock_fault(), None);
        assert_eq!(healed.get(20_000).map(|p| p.joins), Some(2));

        // Two more backward observations are only hits one and two. Nothing is adopted.
        let again = join_on_days(&healed, &[100, 100], &s);
        assert_eq!(
            again.clock_fault().map(|fault| fault.code()),
            Some("clock_backward_jump")
        );
        assert_eq!(again.get(20_000).map(|p| p.joins), Some(2));
        assert!(again.get(100).is_none());
        assert_eq!(again.newest_day(), Some(20_000));
        assert_eq!(again.day_count(), 1);

        // The third in a row adopts, and only that call's join is stored.
        let adopted = join_on_days(&again, &[100], &s);
        assert_eq!(adopted.clock_fault(), None);
        assert!(adopted.get(20_000).is_none());
        assert_eq!(adopted.get(100).map(|p| p.joins), Some(1));
        assert_eq!(adopted.newest_day(), Some(100));
        assert_eq!(adopted.day_count(), 1);
    }

    #[test]
    fn adopt_keeps_day_equal_to_new_now_plus_one_and_drops_the_next() {
        let s = live("30", "500");
        // Days 100 and 101 are stored under a late clock (day 20000).
        let mut h = History::new(&s);
        h = record_join(&h, 100 * 86_400, 20_000 * 86_400, &s);
        h = record_join(&h, 101 * 86_400, 20_000 * 86_400, &s);
        assert_eq!(h.get(100).map(|p| p.joins), Some(1));
        assert_eq!(h.get(101).map(|p| p.joins), Some(1));
        assert_eq!(h.newest_day(), Some(101));

        // Three agreeing clocks at day 99 adopt it. The limit is 99 + 1 = 100.
        let adopted = join_on_days(&h, &[99, 99, 99], &s);
        assert_eq!(adopted.clock_fault(), None);
        assert_eq!(adopted.get(99).map(|p| p.joins), Some(1));
        assert_eq!(adopted.get(100).map(|p| p.joins), Some(1));
        assert!(adopted.get(101).is_none());
        assert_eq!(adopted.newest_day(), Some(100));
        assert_eq!(adopted.day_count(), 2);
    }

    #[test]
    fn real_clock_reads_as_future_jump_after_adopt_until_stepped_back_in() {
        let s = live("30", "500");
        let base = record_join(&History::new(&s), 5_001 * 86_400, 5_001 * 86_400, &s);
        let adopted = join_on_days(&base, &[50, 50, 50], &s);
        assert_eq!(adopted.clock_fault(), None);
        assert_eq!(adopted.newest_day(), Some(50));
        assert_eq!(adopted.get(50).map(|p| p.joins), Some(1));
        assert!(adopted.get(5_001).is_none());

        // The real clock is 4951 days past the adopted anchor: refused, nothing lost.
        let real = join_on_days(&adopted, &[5_001], &s);
        assert_eq!(
            real.clock_fault().map(|fault| fault.code()),
            Some("clock_future_jump")
        );
        assert_eq!(real.get(50).map(|p| p.joins), Some(1));
        assert!(real.get(5_001).is_none());
        assert_eq!(real.newest_day(), Some(50));

        // 4097 days past the anchor is still a fault. Exactly 4096 is accepted.
        let over = join_on_days(&adopted, &[4_147], &s);
        assert_eq!(
            over.clock_fault().map(|fault| fault.code()),
            Some("clock_future_jump")
        );
        assert_eq!(over.newest_day(), Some(50));
        let step = join_on_days(&adopted, &[4_146], &s);
        assert_eq!(step.clock_fault(), None);
        assert!(step.get(50).is_none());
        assert_eq!(step.get(4_146).map(|p| p.joins), Some(1));
        assert_eq!(step.newest_day(), Some(4_146));

        // From there the real clock is 855 days ahead and is accepted.
        let back = join_on_days(&step, &[5_001], &s);
        assert_eq!(back.clock_fault(), None);
        assert_eq!(back.get(5_001).map(|p| p.joins), Some(1));
        assert!(back.get(4_146).is_none());
        assert_eq!(back.newest_day(), Some(5_001));
        assert_eq!(back.day_count(), 1);
    }

    #[test]
    fn off_returns_state_before_any_clock_check() {
        let s = live("30", "500");
        let off = parsed(&[
            ("STATSHIST_MODE", "off"),
            ("STATSHIST_RETENTION_DAYS", "30"),
        ]);
        let base = record_join(&History::new(&s), 5_000 * 86_400, 5_000 * 86_400, &s);

        // Forward and backward jumps far beyond 4096 days are not even noticed.
        let fwd = record_join(&base, i64::MAX, i64::MAX, &off);
        assert_eq!(fwd, base);
        assert_eq!(fwd.clock_fault(), None);
        let bwd = record_leave(&base, i64::MIN, i64::MIN, &off);
        assert_eq!(bwd, base);
        assert_eq!(bwd.clock_fault(), None);
        let total = record_member_total(&base, 0, 0, 7, &off);
        assert_eq!(total, base);
        assert_eq!(total.clock_fault(), None);

        // A pending fault and count are carried through an off call unchanged.
        let hit = join_on_days(&base, &[100], &s);
        assert_eq!(
            hit.clock_fault().map(|fault| fault.code()),
            Some("clock_backward_jump")
        );
        let kept = record_join(&hit, 100 * 86_400, 100 * 86_400, &off);
        assert_eq!(kept, hit);
        let after = join_on_days(&kept, &[100], &s);
        assert_eq!(after.get(5_000).map(|p| p.joins), Some(1));
        assert_eq!(after.newest_day(), Some(5_000));
        let adopted = join_on_days(&after, &[100], &s);
        assert!(adopted.get(5_000).is_none());
        assert_eq!(adopted.newest_day(), Some(100));
    }

    #[test]
    fn future_clamp_follows_day_of_now_to_the_second_and_for_negative_now() {
        let s = live("365", "500");
        // now is noon on day 10. The last second of day 11 is kept as day 11.
        let noon = 10 * 86_400 + 43_200;
        let mut h = History::new(&s);
        h = record_join(&h, 12 * 86_400 - 1, noon, &s);
        assert_eq!(h.get(11).map(|p| p.joins), Some(1));
        // The first second of day 12 is past now + 1 day and lands on day 11.
        h = record_join(&h, 12 * 86_400, noon, &s);
        assert_eq!(h.get(11).map(|p| p.joins), Some(2));
        assert!(h.get(12).is_none());
        assert_eq!(h.newest_day(), Some(11));
        assert_eq!(h.day_count(), 1);

        // now = -1 is day -1 (not day 0). Day 0 is the limit, day 1 clamps to it.
        let mut neg = History::new(&s);
        neg = record_join(&neg, 86_399, -1, &s);
        assert_eq!(neg.get(0).map(|p| p.joins), Some(1));
        neg = record_join(&neg, 86_400, -1, &s);
        assert_eq!(neg.get(0).map(|p| p.joins), Some(2));
        assert!(neg.get(1).is_none());
        assert_eq!(neg.newest_day(), Some(0));
        assert_eq!(neg.day_count(), 1);

        // now = -86_401 is day -2. The limit is day -1.
        let mut deep = History::new(&s);
        deep = record_leave(&deep, -1, -86_401, &s);
        assert_eq!(deep.get(-1).map(|p| p.leaves), Some(1));
        deep = record_leave(&deep, 0, -86_401, &s);
        assert_eq!(deep.get(-1).map(|p| p.leaves), Some(2));
        assert!(deep.get(0).is_none());
        assert_eq!(deep.newest_day(), Some(-1));
    }

    #[test]
    fn eviction_tie_uses_first_seen_from_the_first_record_not_the_latest() {
        let s = live("365", "50");
        let mut u = Usage::new();
        // Smaller ids are the newer ones: w49 is oldest (first_seen 0), w00 is newest (49).
        for i in 0..50 {
            let id = format!("w{:02}", 49 - i);
            u = record_use(&u, UsageKind::Emoji, &id, i64::from(i), &s);
        }
        // Every id is recorded again at the same later time. All counts are now 2.
        for i in 0..50 {
            let id = format!("w{:02}", i);
            u = record_use(&u, UsageKind::Emoji, &id, 1_000, &s);
        }
        assert_eq!(u.len(), 50);
        assert_eq!(u.count(UsageKind::Emoji, "w00"), 2);
        assert_eq!(u.count(UsageKind::Emoji, "w49"), 2);

        u = record_use(&u, UsageKind::Emoji, "newbie", 2_000, &s);
        assert_eq!(u.len(), 50);
        assert_eq!(u.count(UsageKind::Emoji, "w49"), 0);
        assert_eq!(u.count(UsageKind::Emoji, "w00"), 2);
        assert_eq!(u.count(UsageKind::Emoji, "w48"), 2);
        assert_eq!(u.count(UsageKind::Emoji, "newbie"), 1);
    }
}
