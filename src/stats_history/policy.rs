//! Pure stats-history policy (ST3).
//!
//! Aggregate counts only: joins, leaves, end-of-day member totals, and emoji or
//! sticker use counts. No member id, name, or message text is an input or a field.
//! No serenity type, no clock read, no I/O, no randomness. Time is an injected
//! Unix second. Settings come from a lookup closure.
//!
//! A backwards `at` never deletes a newer point. A day more than one past the
//! newest day already stored is clamped to that newest day plus one, so a wild
//! future timestamp cannot become the retention anchor. The first event has no
//! anchor and is stored on its own day.

use std::fmt;

use crate::settings::Mode;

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
/// A recorded day may be at most this many days past the newest stored day.
pub const FUTURE_SLACK_DAYS: i64 = 1;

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
    pub fn from_lookup(_lookup: impl Fn(&str) -> Option<String>) -> Self {
        Self {
            mode: Mode::Off,
            retention_days: DEFAULT_RETENTION_DAYS,
            emoji_cap: DEFAULT_EMOJI_CAP,
            default_range_days: DEFAULT_RANGE_DAYS,
            invalid_keys: Vec::new(),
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
            .finish()
    }
}

impl History {
    /// Empty history. Retention comes from `settings` so [`series`] can clamp
    /// before any event. Shadow is not set until a shadow record lands.
    pub fn new(_settings: &HistorySettings) -> Self {
        Self {
            retention_days: DEFAULT_RETENTION_DAYS,
            shadow: false,
        }
    }

    /// Number of stored days. Never above the retention in force.
    pub fn day_count(&self) -> usize {
        0
    }

    /// Newest stored day, if any.
    pub fn newest_day(&self) -> Option<i64> {
        None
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
    pub fn get(&self, _day: i64) -> Option<DailyPoint> {
        None
    }

    /// Sum of stored joins.
    pub fn total_joins(&self) -> u64 {
        0
    }

    /// Sum of stored leaves.
    pub fn total_leaves(&self) -> u64 {
        0
    }
}

/// Record one join. `off` returns `state` unchanged. Otherwise returns a new state.
pub fn record_join(state: &History, _at: i64, _settings: &HistorySettings) -> History {
    state.clone()
}

/// Record one leave. `off` returns `state` unchanged.
pub fn record_leave(state: &History, _at: i64, _settings: &HistorySettings) -> History {
    state.clone()
}

/// Set the end-of-day member total for the day of `at`. Last write wins.
/// `off` returns `state` unchanged. The total is a snapshot, not a counter.
pub fn record_member_total(
    state: &History,
    _at: i64,
    _total: u32,
    _settings: &HistorySettings,
) -> History {
    state.clone()
}

/// Exactly `range_days` points ending on the day of `now`, oldest first.
/// `range_days` is clamped to 1..=retention. Missing days are zeros with
/// `members_end: None`.
pub fn series(_state: &History, _now: i64, _range_days: u32) -> Vec<DailyPoint> {
    Vec::new()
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
pub fn summary(_series: &[DailyPoint]) -> Summary {
    Summary {
        joins: 0,
        leaves: 0,
        net: 0,
        avg_joins_x100: 0,
        best_day_joins: None,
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
    shadow: bool,
}

impl fmt::Debug for Usage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Usage")
            .field("tracked", &self.len())
            .field("uses", &0u64)
            .field("shadow", &self.shadow)
            .finish()
    }
}

impl Usage {
    /// Empty usage. Not shadow.
    pub fn new() -> Self {
        Self { shadow: false }
    }

    /// Distinct ids currently tracked, across both kinds.
    pub fn len(&self) -> usize {
        0
    }

    /// True once a shadow-mode record has been applied. Sticky.
    pub fn is_shadow(&self) -> bool {
        self.shadow
    }

    /// Count for this kind and id, or 0.
    pub fn count(&self, _kind: UsageKind, _id: &str) -> u32 {
        0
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

/// Record one use. `off` returns `state` unchanged. At the cap, the lowest count
/// is evicted (ties: oldest `first_seen`, then smallest id, then emoji before
/// sticker). The id being recorded is never evicted.
pub fn record_use(
    state: &Usage,
    _kind: UsageKind,
    _id: &str,
    _at: i64,
    _settings: &HistorySettings,
) -> Usage {
    state.clone()
}

/// At most `n` rows (and at most [`MAX_TOP`]) for `kind`, count descending, id ascending.
pub fn top(_state: &Usage, _kind: UsageKind, _n: u32) -> Vec<UsageRank> {
    Vec::new()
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
        h = record_join(&h, 86_399, &s);
        assert_eq!(h.get(0).unwrap().joins, 1);
        assert!(h.get(1).is_none());
        h = record_join(&h, 86_400, &s);
        assert_eq!(h.get(0).unwrap().joins, 1);
        assert_eq!(h.get(1).unwrap().joins, 1);
        h = record_join(&h, 100, &s);
        assert_eq!(h.get(0).unwrap().joins, 2);

        let h = record_join(&History::new(&s), -1, &s);
        assert_eq!(h.get(-1).unwrap().joins, 1);
        let h = record_join(&h, -86_400, &s);
        assert_eq!(h.get(-1).unwrap().joins, 2);
        assert!(h.get(-2).is_none());
        let h = record_join(&History::new(&s), -86_401, &s);
        assert_eq!(h.get(-2).unwrap().joins, 1);
        assert!(h.get(-1).is_none());

        let h = record_leave(&History::new(&s), 86_400, &s);
        assert_eq!(h.get(1).unwrap().leaves, 1);
        assert_eq!(h.get(1).unwrap().joins, 0);
    }

    #[test]
    fn retention_boundary() {
        let s = live("30", "500");
        let mut h = History::new(&s);
        assert_eq!(h.retention_days(), 30);
        for day in 0..=29 {
            h = record_join(&h, day * 86_400, &s);
        }
        assert_eq!(h.day_count(), 30);
        assert_eq!(h.get(0).unwrap().joins, 1);
        assert_eq!(h.get(29).unwrap().joins, 1);
        h = record_join(&h, 30 * 86_400, &s);
        assert_eq!(h.day_count(), 30);
        assert!(h.get(0).is_none());
        assert_eq!(h.get(1).unwrap().joins, 1);
        assert_eq!(h.get(30).unwrap().joins, 1);
        assert_eq!(h.newest_day(), Some(30));

        let mut gapped = History::new(&s);
        gapped = record_join(&gapped, 0, &s);
        gapped = record_join(&gapped, 29 * 86_400, &s);
        assert_eq!(gapped.day_count(), 2);
        assert_eq!(gapped.get(0).unwrap().joins, 1);
        gapped = record_join(&gapped, 30 * 86_400, &s);
        assert!(gapped.get(0).is_none());
        assert_eq!(gapped.get(29).unwrap().joins, 1);
        assert_eq!(gapped.get(30).unwrap().joins, 1);
        assert_eq!(gapped.day_count(), 2);
    }

    #[test]
    fn future_day_is_clamped_to_now_plus_one() {
        let s = live("365", "500");
        let mut h = History::new(&s);
        h = record_join(&h, 10 * 86_400, &s);
        h = record_join(&h, 11 * 86_400, &s);
        assert_eq!(h.get(10).unwrap().joins, 1);
        assert_eq!(h.get(11).unwrap().joins, 1);
        h = record_join(&h, 13 * 86_400, &s);
        assert!(h.get(13).is_none());
        assert_eq!(h.get(12).unwrap().joins, 1);
        assert_eq!(h.newest_day(), Some(12));

        let mut far = History::new(&s);
        far = record_join(&far, 10_000 * 86_400, &s);
        assert_eq!(far.get(10_000).unwrap().joins, 1);
        far = record_join(&far, 20_000 * 86_400, &s);
        assert!(far.get(20_000).is_none());
        assert_eq!(far.get(10_001).unwrap().joins, 1);
        assert_eq!(far.newest_day(), Some(10_001));
    }

    #[test]
    fn backwards_clock_keeps_newer_points() {
        let s = live("30", "500");
        let mut h = History::new(&s);
        h = record_join(&h, 10 * 86_400, &s);
        h = record_leave(&h, 20 * 86_400, &s);
        h = record_member_total(&h, 29 * 86_400, 42, &s);
        h = record_join(&h, i64::MIN, &s);
        assert_eq!(h.get(10).unwrap().joins, 1);
        assert_eq!(h.get(10).unwrap().leaves, 0);
        assert_eq!(h.get(20).unwrap().leaves, 1);
        assert_eq!(h.get(20).unwrap().joins, 0);
        assert_eq!(h.get(29).unwrap().members_end, Some(42));
        assert_eq!(h.get(29).unwrap().joins, 0);
        assert!(h.get(-106_751_991_167_301).is_none());
        assert_eq!(h.newest_day(), Some(29));
        assert_eq!(h.day_count(), 3);

        h = record_join(&h, 5 * 86_400, &s);
        assert_eq!(h.get(5).unwrap().joins, 1);
        assert_eq!(h.get(10).unwrap().joins, 1);
        assert_eq!(h.get(29).unwrap().members_end, Some(42));
        assert_eq!(h.newest_day(), Some(29));
    }

    #[test]
    fn gap_filling_and_series_clamp() {
        let s = live("30", "500");
        let mut h = History::new(&s);
        h = record_member_total(&h, 0, 15, &s);
        h = record_join(&h, 2 * 86_400, &s);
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
        let h = record_join(&History::new(&wide), 0, &narrow);
        assert_eq!(h.retention_days(), 30);
        assert_eq!(series(&h, 0, 100).len(), 30);
        assert_eq!(series(&h, 0, 30).len(), 30);
        assert_eq!(series(&h, 0, 1).len(), 1);

        let off = parsed(&[
            ("STATSHIST_MODE", "off"),
            ("STATSHIST_RETENTION_DAYS", "30"),
        ]);
        let untouched = record_join(&History::new(&wide), 0, &off);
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
        h = record_join(&h, 0, &s);
        h = record_leave(&h, 0, &s);
        h = record_leave(&h, 0, &s);
        h = record_join(&h, 86_400, &s);
        h = record_join(&h, 86_400, &s);
        h = record_join(&h, 86_400, &s);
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
        assert_eq!(raw.count(UsageKind::Emoji, "  ab  "), 1);
        assert_eq!(raw.count(UsageKind::Emoji, "ab"), 0);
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
        let skipped = record_join(&fresh, 0, &off);
        assert_eq!(skipped, fresh);
        assert_eq!(skipped.day_count(), 0);
        assert!(!skipped.is_shadow());
        let skipped_leave = record_leave(&fresh, 0, &off);
        assert_eq!(skipped_leave, fresh);
        let skipped_total = record_member_total(&fresh, 0, 9, &off);
        assert_eq!(skipped_total, fresh);

        let shadowed = record_join(&History::new(&shadow), 0, &shadow);
        assert_eq!(shadowed.day_count(), 1);
        assert_eq!(shadowed.get(0).unwrap().joins, 1);
        assert!(shadowed.is_shadow());
        let still = record_join(&shadowed, 86_400, &live);
        assert!(still.is_shadow());
        assert_eq!(still.get(1).unwrap().joins, 1);

        let lived = record_join(&History::new(&live), 0, &live);
        assert!(!lived.is_shadow());
        assert_eq!(lived.get(0).unwrap().joins, 1);
        let marked = record_leave(&lived, 0, &shadow);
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
        let h = record_join(&History::new(&s), i64::MAX, &s);
        assert_eq!(h.get(106_751_991_167_300).unwrap().joins, 1);
        assert_eq!(h.day_count(), 1);
        let srs = series(&h, i64::MAX, 1);
        assert_eq!(srs.len(), 1);
        assert_eq!(srs[0].day, 106_751_991_167_300);
        assert_eq!(srs[0].joins, 1);
        let _ = summary(&srs);

        let h = record_join(&History::new(&s), i64::MIN, &s);
        assert_eq!(h.get(-106_751_991_167_301).unwrap().joins, 1);
        let h = record_join(&h, i64::MAX, &s);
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

        let h = record_member_total(&History::new(&s), 0, u32::MAX, &s);
        assert_eq!(h.get(0).unwrap().members_end, Some(u32::MAX));
        let h = record_member_total(&h, 0, 0, &s);
        assert_eq!(h.get(0).unwrap().members_end, Some(0));
        let h = record_leave(&History::new(&s), i64::MIN, &s);
        assert_eq!(h.get(-106_751_991_167_301).unwrap().leaves, 1);

        let empty_id = record_use(&Usage::new(), UsageKind::Emoji, "", 0, &s);
        assert_eq!(empty_id.count(UsageKind::Emoji, ""), 1);
        assert_eq!(top(&empty_id, UsageKind::Emoji, 1)[0].id, "");
        let long = "Q".repeat(10_000);
        let long_u = record_use(&Usage::new(), UsageKind::Sticker, &long, i64::MAX, &s);
        assert_eq!(long_u.count(UsageKind::Sticker, &long), 1);
        assert_eq!(long_u.len(), 1);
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
        let h = record_join(&History::new(&s), 0, &s);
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
                        Ev::Join(at) => h = record_join(&h, *at, &settings),
                        Ev::Leave(at) => h = record_leave(&h, *at, &settings),
                        Ev::Total(at, total) => h = record_member_total(&h, *at, *total, &settings),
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
                let after = record_join(&before, i64::MIN, &settings);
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
                let frozen = record_join(&h, 123, &off);
                assert_eq!(frozen, h);
                let side = record_join(&History::new(&shadow), 0, &shadow);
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
}
