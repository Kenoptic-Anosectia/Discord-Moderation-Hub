//! Pure statdocks policy (RED stage: types and stubs, behavior not implemented yet).

use std::collections::BTreeMap;
use std::fmt;

use crate::settings::Mode;

// ---------------------------------------------------------------------------
// Configuration keys, defaults and bounds.
// ---------------------------------------------------------------------------

/// Environment key holding the operating mode of the statdocks feature.
pub const KEY_MODE: &str = "STATDOCK_MODE";
/// Environment key holding the number of seconds between two renames of one channel.
pub const KEY_INTERVAL_SECS: &str = "STATDOCK_INTERVAL_SECS";
/// Environment key holding the compact list of docks to keep up to date.
pub const KEY_DOCKS: &str = "STATDOCK_DOCKS";
/// Environment key holding how a count is rendered into a channel name.
pub const KEY_ROUNDING: &str = "STATDOCK_ROUNDING";
/// Environment key holding how many renames all docks together may make in one hour.
pub const KEY_MAX_RENAMES_PER_HOUR: &str = "STATDOCK_MAX_RENAMES_PER_HOUR";

/// Default number of seconds between two renames of one channel (15 minutes).
pub const DEFAULT_INTERVAL_SECS: u64 = 900;
/// Smallest accepted interval, in seconds (10 minutes).
pub const MIN_INTERVAL_SECS: u64 = 600;
/// Largest accepted interval, in seconds (24 hours).
pub const MAX_INTERVAL_SECS: u64 = 86_400;

/// Default number of renames all docks together may make in one hour.
pub const DEFAULT_MAX_RENAMES_PER_HOUR: u64 = 6;
/// Smallest accepted hourly rename budget.
pub const MIN_MAX_RENAMES_PER_HOUR: u64 = 1;
/// Largest accepted hourly rename budget.
pub const MAX_MAX_RENAMES_PER_HOUR: u64 = 12;

/// Largest number of docks one configuration may name.
pub const MAX_DOCKS: usize = 10;
/// Largest number of characters a Discord channel name may have.
pub const MAX_NAME_CHARS: usize = 100;
/// Largest number of characters a template may have.
pub const MAX_TEMPLATE_CHARS: usize = 80;
/// Largest number of role counts one set of facts may carry.
pub const MAX_ROLE_ENTRIES: usize = 64;

/// Width of the rename budget window, in seconds (one hour).
pub const RENAME_WINDOW_SECS: i64 = 3_600;
/// Factor the interval is multiplied with when a rename failed.
pub const BACKOFF_MULTIPLIER: u64 = 2;
/// Largest backoff after a failed rename, in seconds (24 hours).
pub const MAX_BACKOFF_SECS: i64 = 86_400;

/// Smallest count that is rendered in the compact form.
pub const COMPACT_THRESHOLD: u64 = 10_000;
/// Smallest count that is rendered in millions.
pub const COMPACT_MILLION: u64 = 1_000_000;

/// Seconds in one day.
pub const SECONDS_PER_DAY: i64 = 86_400;
/// Seconds in one hour.
pub const SECONDS_PER_HOUR: i64 = 3_600;
/// Seconds in one minute.
pub const SECONDS_PER_MINUTE: i64 = 60;

/// Largest number of days a countdown may still show.
pub const MAX_COUNTDOWN_DAYS: i64 = 9_999;

/// The word a countdown shows once its target has passed.
pub const COUNTDOWN_ENDED: &str = "ended";

/// Largest number of channels the state may track at the same time.
pub const MAX_TRACKED_DOCKS: usize = 64;
/// Largest number of rename records the state may keep.
pub const MAX_RENAME_HISTORY: usize = 512;

// ---------------------------------------------------------------------------
// Settings.
// ---------------------------------------------------------------------------

/// Stable reason codes for a refused configuration value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsErrorKind {
    /// The value is not a number, or not one of the accepted tokens.
    Invalid,
    /// The value is a number outside the documented bounds.
    OutOfRange,
    /// A dock entry does not follow the documented grammar.
    Malformed,
    /// The configuration names more docks than [`MAX_DOCKS`].
    TooMany,
    /// Two docks name the same channel.
    Duplicate,
}

impl SettingsErrorKind {
    /// A stable machine code. It never carries the refused value.
    pub fn code(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::OutOfRange => "out_of_range",
            Self::Malformed => "malformed",
            Self::TooMany => "too_many",
            Self::Duplicate => "duplicate",
        }
    }
}

/// A refused configuration value.
///
/// The error names the configuration key that was refused and never echoes the value,
/// so it is safe to log verbatim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsError {
    key: &'static str,
    kind: SettingsErrorKind,
}

impl SettingsError {
    fn new(key: &'static str, kind: SettingsErrorKind) -> Self {
        Self { key, kind }
    }

    /// The configuration key that was refused.
    pub fn key(&self) -> &'static str {
        self.key
    }

    /// The stable reason code for this refusal.
    pub fn kind(&self) -> SettingsErrorKind {
        self.kind
    }

    /// A stable machine code for this refusal.
    pub fn code(&self) -> &'static str {
        self.kind.code()
    }
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let key = self.key;
        let code = self.kind.code();
        write!(f, "{key}: {code}")
    }
}

impl std::error::Error for SettingsError {}

/// A value the parser corrected instead of refusing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClampCode {
    /// The configured interval was below the floor and was raised to it.
    IntervalRaisedToFloor,
}

impl ClampCode {
    /// A stable machine code. It never carries the refused value.
    pub fn code(self) -> &'static str {
        match self {
            Self::IntervalRaisedToFloor => "SD_INTERVAL_RAISED_TO_FLOOR",
        }
    }
}

impl fmt::Display for ClampCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// How a count is written into a channel name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rounding {
    /// The plain decimal digits of the count.
    Exact,
    /// A short form with one decimal and a `k` or `m` suffix.
    Compact,
}

impl Rounding {
    /// A stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Compact => "compact",
        }
    }
}

/// What one dock counts.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DockKind {
    /// Every member of the guild, bots included.
    Members,
    /// Every member of the guild that is not a bot.
    Humans,
    /// Every bot of the guild.
    Bots,
    /// Every member that holds one role.
    Role(u64),
    /// The boost count of the guild.
    Boosts,
    /// The channel count of the guild.
    Channels,
    /// The time left until one target timestamp.
    Countdown(i64),
}

impl DockKind {
    /// A stable machine code. It never carries the role id or the target timestamp.
    pub fn code(self) -> &'static str {
        match self {
            Self::Members => "members",
            Self::Humans => "humans",
            Self::Bots => "bots",
            Self::Role(_) => "role",
            Self::Boosts => "boosts",
            Self::Channels => "channels",
            Self::Countdown(_) => "countdown",
        }
    }
}

impl fmt::Debug for DockKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// One dock: a channel, what it counts and the name template it wears.
#[derive(Clone, PartialEq, Eq)]
pub struct Dock {
    /// The channel to rename.
    pub channel: u64,
    /// What the dock counts.
    pub kind: DockKind,
    /// The channel name text with exactly one `{n}` placeholder.
    pub template: String,
}

impl fmt::Debug for Dock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Dock")
            .field("channel", &"<redacted>")
            .field("kind", &self.kind)
            .field("template_chars", &self.template.chars().count())
            .finish()
    }
}

/// The validated configuration of the statdocks feature.
#[derive(Clone, PartialEq, Eq)]
pub struct StatdockSettings {
    /// The operating mode.
    pub mode: Mode,
    /// The number of seconds between two renames of one channel. Never below the
    /// floor.
    pub interval_secs: u64,
    /// The docks to keep up to date, in configuration order.
    pub docks: Vec<Dock>,
    /// How a count is written into a channel name.
    pub rounding: Rounding,
    /// How many renames all docks together may make in one hour.
    pub max_renames_per_hour: u64,
    /// The value the parser corrected, if it corrected one.
    pub clamp: Option<ClampCode>,
}

impl Default for StatdockSettings {
    fn default() -> Self {
        Self {
            mode: Mode::Off,
            interval_secs: DEFAULT_INTERVAL_SECS,
            docks: Vec::new(),
            rounding: Rounding::Exact,
            max_renames_per_hour: DEFAULT_MAX_RENAMES_PER_HOUR,
            clamp: None,
        }
    }
}

impl StatdockSettings {
    /// Reads and validates every key through `lookup`.
    ///
    /// A key that is unset or blank takes its default. The first refused value is
    /// returned as an error that names the KEY only.
    ///
    /// The interval is the one value the parser does not refuse: a value below
    /// [`MIN_INTERVAL_SECS`] is raised to the floor and the correction is reported in
    /// [`StatdockSettings::clamp`], because the floor is a rate limit and not a taste.
    pub fn from_lookup<F>(lookup: F) -> Result<Self, SettingsError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let _ = lookup;
        Ok(Self::default())
    }

    /// The stable code of the correction the parser made, if it made one.
    pub fn clamp_code(&self) -> Option<&'static str> {
        self.clamp.map(ClampCode::code)
    }

    /// True when the feature does nothing at all.
    pub fn is_off(&self) -> bool {
        self.mode == Mode::Off
    }
}

impl fmt::Debug for StatdockSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StatdockSettings")
            .field("mode", &mode_code(self.mode))
            .field("rounding", &self.rounding.code())
            .field("docks", &self.docks.len())
            .field("clamp", &self.clamp.map(ClampCode::code))
            .finish()
    }
}

/// A stable machine code for the operating mode.
fn mode_code(mode: Mode) -> &'static str {
    match mode {
        Mode::Off => "off",
        Mode::Shadow => "shadow",
        Mode::Live => "live",
    }
}

// ---------------------------------------------------------------------------
// The dock grammar.
// ---------------------------------------------------------------------------

/// Parses the compact dock list.
///
/// The grammar is:
///
/// ```text
/// STATDOCK_DOCKS = ENTRY ('|' ENTRY)*
/// ENTRY          = CHANNEL_ID '=' KIND ':' TEMPLATE
/// KIND           = 'members' | 'humans' | 'bots' | 'boosts' | 'channels'
///                | 'role:' ROLE_ID ':' TEMPLATE
///                | 'countdown:' UNIX_TS ':' TEMPLATE
/// CHANNEL_ID     = one or more ASCII digits, not zero
/// ROLE_ID        = one or more ASCII digits, not zero
/// UNIX_TS        = one or more ASCII digits
/// TEMPLATE       = the channel name text with exactly one '{n}' placeholder
/// ```
///
/// One malformed entry refuses the whole key: a half-configured dock is a mistake, not
/// a dock to run without. The template may not hold a `|`: the pipe separates the
/// entries.
fn parse_docks(raw: &str) -> Result<Vec<Dock>, SettingsError> {
    let _ = raw;
    Ok(Vec::new())
}

/// Parses one id that must be a plain, non-zero decimal number.
fn parse_single_id(raw: &str) -> Option<u64> {
    let _ = raw;
    None
}

/// Splits the `KIND:TEMPLATE` part of one entry.
fn parse_kind_and_template(rest: &str) -> Option<(DockKind, String)> {
    let _ = rest;
    None
}

/// Parses a countdown target: plain decimal digits that fit in an `i64`.
fn parse_timestamp(raw: &str) -> Option<i64> {
    let _ = raw;
    None
}

/// Checks that a template holds exactly one `{n}` and nothing Discord would refuse.
///
/// The template text is trusted configuration, but it is still checked: a template
/// that carries a control character or a zero-width character would put an invisible
/// character into a channel name.
fn validate_template(template: &str) -> Option<()> {
    let _ = template;
    None
}

// ---------------------------------------------------------------------------
// Facts.
// ---------------------------------------------------------------------------

/// The role counts one set of facts carries.
///
/// The map is bounded: it holds at most [`MAX_ROLE_ENTRIES`] roles, so a guild with
/// many roles cannot make the policy's memory grow without limit.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct RoleCounts {
    entries: BTreeMap<u64, Option<u64>>,
}

impl RoleCounts {
    /// An empty map.
    pub fn new() -> Self {
        Self::default()
    }

    /// A map built from the given pairs, capped at [`MAX_ROLE_ENTRIES`] entries.
    ///
    /// A pair whose count is `None` records that the runtime could not read the count
    /// of that role.
    pub fn from_pairs<I>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (u64, Option<u64>)>,
    {
        let mut map = Self::new();
        for (role, count) in pairs {
            map.insert(role, count);
        }
        map
    }

    /// Adds one role count. Returns false when the map is full.
    pub fn insert(&mut self, role: u64, count: Option<u64>) -> bool {
        if self.entries.len() >= MAX_ROLE_ENTRIES && !self.entries.contains_key(&role) {
            return false;
        }
        self.entries.insert(role, count);
        true
    }

    /// The member count of one role, if the runtime could read it.
    pub fn get(&self, role: u64) -> Option<u64> {
        self.entries.get(&role).copied().flatten()
    }

    /// How many roles the map holds.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when the map holds no role at all.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl fmt::Debug for RoleCounts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RoleCounts")
            .field("roles", &self.entries.len())
            .finish()
    }
}

/// The counts one plan run may use.
///
/// Every count is optional: a value the runtime could not read is `None`, and a dock
/// whose count is missing is skipped. A missing count is never written as zero.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Facts {
    /// Every member of the guild, bots included.
    pub member_total: Option<u64>,
    /// Every member of the guild that is not a bot.
    pub human_total: Option<u64>,
    /// Every bot of the guild.
    pub bot_total: Option<u64>,
    /// The member count of every role the runtime could read.
    pub role_counts: RoleCounts,
    /// The boost count of the guild.
    pub boost_count: Option<u64>,
    /// The channel count of the guild.
    pub channel_count: Option<u64>,
    /// The current time, in seconds since the Unix epoch.
    pub now: i64,
}

impl Facts {
    /// The member count of one role, if the runtime could read it.
    pub fn role_count(&self, role: u64) -> Option<u64> {
        self.role_counts.get(role)
    }
}

impl fmt::Debug for Facts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Facts")
            .field("has_member_total", &self.member_total.is_some())
            .field("has_human_total", &self.human_total.is_some())
            .field("has_bot_total", &self.bot_total.is_some())
            .field("has_role_counts", &!self.role_counts.is_empty())
            .field("has_boost_count", &self.boost_count.is_some())
            .field("has_channel_count", &self.channel_count.is_some())
            .finish()
    }
}

// ---------------------------------------------------------------------------
// State.
// ---------------------------------------------------------------------------

/// What is known about one channel the feature renames.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct DockState {
    last_name: Option<String>,
    last_at: Option<i64>,
    last_failure: Option<i64>,
}

impl DockState {
    /// The name the channel was last renamed to, if it was renamed.
    pub fn last_name(&self) -> Option<&str> {
        self.last_name.as_deref()
    }

    /// The time the channel was last renamed, if it was renamed.
    pub fn last_at(&self) -> Option<i64> {
        self.last_at
    }

    /// The time the last rename of this channel failed, if one failed.
    pub fn last_failure(&self) -> Option<i64> {
        self.last_failure
    }
}

impl fmt::Debug for DockState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DockState")
            .field("has_name", &self.last_name.is_some())
            .field("has_last_at", &self.last_at.is_some())
            .field("has_last_failure", &self.last_failure.is_some())
            .finish()
    }
}

/// One rename the runtime made.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Rename {
    channel: u64,
    at: i64,
}

/// The memory the feature keeps between runs.
///
/// It is bounded: at most [`MAX_TRACKED_DOCKS`] channels are tracked and at most
/// [`MAX_RENAME_HISTORY`] renames are remembered.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct State {
    docks: BTreeMap<u64, DockState>,
    renames: Vec<Rename>,
}

impl State {
    /// An empty state.
    pub fn new() -> Self {
        Self::default()
    }

    /// What is known about one channel.
    pub fn dock(&self, channel: u64) -> Option<&DockState> {
        self.docks.get(&channel)
    }

    /// How many channels are tracked.
    pub fn tracked_docks(&self) -> usize {
        self.docks.len()
    }

    /// How many renames are remembered.
    pub fn rename_count(&self) -> usize {
        self.renames.len()
    }

    /// How many renames were made inside the hour that ends at `now`.
    pub fn renames_in_window(&self, now: i64) -> usize {
        self.renames
            .iter()
            .filter(|r| now.saturating_sub(r.at) < RENAME_WINDOW_SECS)
            .count()
    }

    /// Drops the renames that fell out of the budget window and caps the history.
    fn prune(&mut self, now: i64) {
        let _ = now;
    }

    /// Caps the number of tracked channels.
    fn cap_docks(&mut self) {
        while self.docks.len() > MAX_TRACKED_DOCKS {
            let victim = self
                .docks
                .iter()
                .filter(|(_, d)| d.last_failure.is_none())
                .min_by_key(|(ch, d)| (d.last_at.unwrap_or(i64::MIN), **ch))
                .or_else(|| {
                    self.docks
                        .iter()
                        .min_by_key(|(ch, d)| (d.last_failure.unwrap_or(i64::MIN), **ch))
                })
                .map(|(ch, _)| *ch);
            match victim {
                Some(channel) => {
                    self.docks.remove(&channel);
                }
                None => break,
            }
        }
    }
}

impl fmt::Debug for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("State")
            .field("docks", &self.docks.len())
            .field("renames", &self.renames.len())
            .finish()
    }
}

// ---------------------------------------------------------------------------
// The plan.
// ---------------------------------------------------------------------------

/// One planned channel rename.
///
/// `shadow` marks the update as a dry run: the runtime must not apply it.
#[derive(Clone, PartialEq, Eq)]
pub struct Update {
    /// The channel to rename.
    pub channel: u64,
    /// The name the channel should carry.
    pub new_name: String,
    /// True in shadow mode: the update is planned but must not be applied.
    pub shadow: bool,
}

impl fmt::Debug for Update {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Update")
            .field("channel", &"<redacted>")
            .field("new_name", &"<redacted>")
            .field("shadow", &self.shadow)
            .finish()
    }
}

/// Plans the renames the feature would make.
///
/// Pure: the state is not changed, a new state is returned. An update is planned only
/// when the rendered name differs from the name that was last recorded as applied,
/// the interval of the dock has elapsed and the global hourly rename budget allows it.
/// Docks that do not get their turn wait for the next run; they are never dropped.
///
/// In shadow mode the same updates are planned and marked as shadow.
pub fn plan(state: &State, facts: &Facts, settings: &StatdockSettings) -> (State, Vec<Update>) {
    let _ = (facts, settings);
    (state.clone(), Vec::new())
}

/// Records a rename the runtime made.
///
/// The name becomes the name the channel is known to carry, so the next plan does not
/// plan the same rename again, and the rename counts against the hourly budget.
pub fn record_applied(state: &State, channel: u64, name: &str, at: i64) -> State {
    let _ = (channel, name, at);
    state.clone()
}

/// Records that a rename of one channel failed.
///
/// A failed rename costs no budget: it changed nothing. The dock waits twice the
/// interval before it is tried again, capped at a day, so a failing channel cannot
/// spin.
pub fn record_failed(state: &State, channel: u64, at: i64) -> State {
    let _ = (channel, at);
    state.clone()
}

/// The backoff after a failed rename: twice the interval, capped at a day.
fn backoff_secs(interval_secs: u64) -> i64 {
    let _ = interval_secs;
    0
}

/// The text one dock writes into its channel name, if the count is known.
fn value_text(dock: &Dock, facts: &Facts, rounding: Rounding) -> Option<String> {
    let _ = (dock, facts, rounding);
    None
}

/// Writes a count into the short or the plain form.
fn format_count(value: u64, rounding: Rounding) -> String {
    let _ = (value, rounding);
    String::new()
}

/// The short form of a count: `12345` becomes `12.3k`.
///
/// The fraction is truncated, never rounded, so the short form never claims more than
/// the count holds.
fn compact_text(value: u64) -> String {
    let _ = value;
    String::new()
}

/// The text a countdown dock writes: the time left, `0` at the target and a fixed
/// word after it.
fn countdown_text(target: i64, now: i64) -> String {
    let _ = (target, now);
    String::new()
}

/// Cleans a rendered channel name.
///
/// A Discord channel name holds 1 to [`MAX_NAME_CHARS`] characters and holds no
/// control character and no zero-width character. The name is trimmed at both ends
/// and cut at the character limit. A name that is empty after that is refused: the
/// dock is skipped rather than given a name Discord would reject.
pub fn sanitize_name(raw: &str) -> Option<String> {
    let _ = raw;
    None
}

/// True for a control character or a zero-width character.
///
/// Neither may sit in a channel name: a control character breaks the name and a
/// zero-width character hides part of it.
fn is_forbidden_char(c: char) -> bool {
    let _ = c;
    false
}

/// True for the characters that draw nothing.
fn is_zero_width(c: char) -> bool {
    let _ = c;
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn lookup<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        }
    }

    fn settings(pairs: &[(&str, &str)]) -> Result<StatdockSettings, SettingsError> {
        StatdockSettings::from_lookup(lookup(pairs))
    }

    fn ok(pairs: &[(&str, &str)]) -> StatdockSettings {
        settings(pairs).expect("settings must parse")
    }

    fn live(pairs: &[(&str, &str)]) -> StatdockSettings {
        let mut all = vec![(KEY_MODE, "live")];
        all.extend_from_slice(pairs);
        ok(&all)
    }

    fn facts_at(now: i64) -> Facts {
        Facts {
            member_total: Some(1000),
            human_total: Some(900),
            bot_total: Some(100),
            role_counts: RoleCounts::from_pairs([(444, Some(40))]),
            boost_count: Some(7),
            channel_count: Some(50),
            now,
        }
    }

    fn names(updates: &[Update]) -> Vec<&str> {
        updates.iter().map(|u| u.new_name.as_str()).collect()
    }

    fn channels(updates: &[Update]) -> Vec<u64> {
        updates.iter().map(|u| u.channel).collect()
    }

    // ------------------------------------------------------------------
    // Settings.
    // ------------------------------------------------------------------

    #[test]
    fn settings_defaults_are_off_and_the_documented_numbers() {
        let s = ok(&[]);
        assert_eq!(s.mode, Mode::Off);
        assert_eq!(s.interval_secs, 900);
        assert_eq!(s.rounding, Rounding::Exact);
        assert_eq!(s.max_renames_per_hour, 6);
        assert!(s.docks.is_empty());
        assert_eq!(s.clamp, None);
        assert_eq!(s.clamp_code(), None);
        assert!(s.is_off());
    }

    #[test]
    fn mode_table_reads_off_shadow_live_and_treats_anything_else_as_off() {
        let cases = [
            ("off", Mode::Off),
            ("shadow", Mode::Shadow),
            ("live", Mode::Live),
            ("LIVE", Mode::Live),
            ("  Shadow  ", Mode::Shadow),
            ("banana", Mode::Off),
            ("", Mode::Off),
        ];
        for (raw, want) in cases {
            let s = ok(&[(KEY_MODE, raw)]);
            assert_eq!(s.mode, want, "raw {raw:?}");
        }
        assert_eq!(ok(&[]).mode, Mode::Off);
    }

    #[test]
    fn interval_table_clamps_to_the_floor_and_refuses_the_rest() {
        let table = [
            ("600", 600u64, None),
            ("900", 900, None),
            ("3600", 3600, None),
            ("86400", 86400, None),
            ("599", 600, Some("SD_INTERVAL_RAISED_TO_FLOOR")),
            ("1", 600, Some("SD_INTERVAL_RAISED_TO_FLOOR")),
            ("0", 600, Some("SD_INTERVAL_RAISED_TO_FLOOR")),
            (" 600 ", 600, None),
        ];
        for (raw, want_secs, want_clamp) in table {
            let s = ok(&[(KEY_INTERVAL_SECS, raw)]);
            assert_eq!(s.interval_secs, want_secs, "raw {raw:?}");
            assert_eq!(s.clamp_code(), want_clamp, "raw {raw:?}");
        }
        let e = settings(&[(KEY_INTERVAL_SECS, "86401")]).expect_err("too large");
        assert_eq!(e.key(), KEY_INTERVAL_SECS);
        assert_eq!(e.kind(), SettingsErrorKind::OutOfRange);
        let e = settings(&[(KEY_INTERVAL_SECS, "abc")]).expect_err("not a number");
        assert_eq!(e.key(), KEY_INTERVAL_SECS);
        assert_eq!(e.kind(), SettingsErrorKind::Invalid);
        let e = settings(&[(KEY_INTERVAL_SECS, "-1")]).expect_err("negative");
        assert_eq!(e.key(), KEY_INTERVAL_SECS);
    }

    #[test]
    fn rounding_table_reads_exact_and_compact_only() {
        assert_eq!(ok(&[(KEY_ROUNDING, "exact")]).rounding, Rounding::Exact);
        assert_eq!(ok(&[(KEY_ROUNDING, "compact")]).rounding, Rounding::Compact);
        assert_eq!(
            ok(&[(KEY_ROUNDING, " COMPACT ")]).rounding,
            Rounding::Compact
        );
        let e = settings(&[(KEY_ROUNDING, "banana")]).expect_err("unknown token");
        assert_eq!(e.key(), KEY_ROUNDING);
        assert_eq!(e.kind(), SettingsErrorKind::Invalid);
    }

    #[test]
    fn hourly_budget_table_is_one_to_twelve() {
        assert_eq!(
            ok(&[(KEY_MAX_RENAMES_PER_HOUR, "1")]).max_renames_per_hour,
            1
        );
        assert_eq!(
            ok(&[(KEY_MAX_RENAMES_PER_HOUR, "12")]).max_renames_per_hour,
            12
        );
        for bad in ["0", "13", "abc"] {
            let e = settings(&[(KEY_MAX_RENAMES_PER_HOUR, bad)]).expect_err("out of range");
            assert_eq!(e.key(), KEY_MAX_RENAMES_PER_HOUR, "bad {bad:?}");
        }
    }

    // ------------------------------------------------------------------
    // The dock grammar.
    // ------------------------------------------------------------------

    #[test]
    fn the_dock_grammar_reads_every_kind() {
        let s = live(&[(
            KEY_DOCKS,
            "111=members:M {n}|222=humans:H {n}|333=bots:B {n}|444=role:555:R {n}\
             |666=boosts:Bo {n}|777=channels:C {n}|888=countdown:1800000000:E {n}",
        )]);
        assert_eq!(s.docks.len(), 7);
        assert_eq!(s.docks[0].channel, 111);
        assert_eq!(s.docks[0].kind, DockKind::Members);
        assert_eq!(s.docks[0].template, "M {n}");
        assert_eq!(s.docks[1].kind, DockKind::Humans);
        assert_eq!(s.docks[2].kind, DockKind::Bots);
        assert_eq!(s.docks[3].kind, DockKind::Role(555));
        assert_eq!(s.docks[4].kind, DockKind::Boosts);
        assert_eq!(s.docks[5].kind, DockKind::Channels);
        assert_eq!(s.docks[6].kind, DockKind::Countdown(1_800_000_000));
        assert_eq!(s.docks[6].template, "E {n}");
    }

    #[test]
    fn a_malformed_dock_entry_refuses_the_whole_key() {
        let cases = [
            "111",
            "111=",
            "111=members",
            "111=members:",
            "111=members:no placeholder",
            "111=members:{n} and {n}",
            "111=members:{n} and a stray }",
            "111=unknown:U {n}",
            "111=role:abc:R {n}",
            "111=role:0:R {n}",
            "111=role:555",
            "111=countdown:abc:E {n}",
            "111=countdown:1800000000",
            "0=members:M {n}",
            "abc=members:M {n}",
            "111=members:M {n}|222",
            "111=members:M {n}|222=members:N {n}|",
        ];
        for raw in cases {
            let e = settings(&[(KEY_DOCKS, raw)]).expect_err("must be refused");
            assert_eq!(e.key(), KEY_DOCKS, "raw {raw:?}");
            assert_eq!(e.kind(), SettingsErrorKind::Malformed, "raw {raw:?}");
        }
    }

    #[test]
    fn a_control_character_in_a_template_refuses_the_key() {
        let e = settings(&[(KEY_DOCKS, "111=members:M\u{0} {n}")]).expect_err("control char");
        assert_eq!(e.key(), KEY_DOCKS);
        assert_eq!(e.kind(), SettingsErrorKind::Malformed);
        let e = settings(&[(KEY_DOCKS, "111=members:M\u{200B} {n}")]).expect_err("zero width");
        assert_eq!(e.key(), KEY_DOCKS);
    }

    #[test]
    fn more_than_ten_docks_refuse_the_key() {
        let ten: Vec<String> = (1..=10).map(|i| format!("{i}00=members:M {{n}}")).collect();
        let joined = ten.join("|");
        let s = live(&[(KEY_DOCKS, &joined)]);
        assert_eq!(s.docks.len(), 10);
        let eleven = format!("{joined}|1100=members:M {{n}}");
        let e = settings(&[(KEY_DOCKS, &eleven)]).expect_err("too many");
        assert_eq!(e.key(), KEY_DOCKS);
        assert_eq!(e.kind(), SettingsErrorKind::TooMany);
    }

    #[test]
    fn the_later_duplicate_channel_is_refused_at_parse_time() {
        let e =
            settings(&[(KEY_DOCKS, "111=members:M {n}|111=humans:H {n}")]).expect_err("duplicate");
        assert_eq!(e.key(), KEY_DOCKS);
        assert_eq!(e.kind(), SettingsErrorKind::Duplicate);
        let mut parts: Vec<String> = (1..=9).map(|i| format!("{i}00=members:M {{n}}")).collect();
        parts.push("100=members:M {n}".to_string());
        let e = settings(&[(KEY_DOCKS, &parts.join("|"))]).expect_err("duplicate");
        assert_eq!(e.kind(), SettingsErrorKind::Duplicate);
    }

    #[test]
    fn a_refused_value_names_the_key_and_never_the_value() {
        let sentinel = "S3CR3T";
        let e = settings(&[(KEY_DOCKS, sentinel)]).expect_err("refused");
        let shown = format!("{e} {e:?}");
        assert!(shown.contains(KEY_DOCKS), "{shown}");
        assert!(!shown.contains(sentinel), "{shown}");
        let e = settings(&[(KEY_ROUNDING, sentinel)]).expect_err("refused");
        let shown = format!("{e} {e:?}");
        assert!(shown.contains(KEY_ROUNDING), "{shown}");
        assert!(!shown.contains(sentinel), "{shown}");
    }

    // ------------------------------------------------------------------
    // Rendering.
    // ------------------------------------------------------------------

    #[test]
    fn every_kind_renders_its_own_count() {
        let s = live(&[(
            KEY_DOCKS,
            "111=members:M {n}|222=humans:H {n}|333=bots:B {n}|444=role:555:R {n}\
             |666=boosts:Bo {n}|777=channels:C {n}",
        )]);
        let (state, updates) = plan(&State::new(), &facts_at(NOW), &s);
        assert_eq!(state.tracked_docks(), 0);
        assert_eq!(
            names(&updates),
            vec!["M 1000", "H 900", "B 100", "R 40", "Bo 7", "C 50"]
        );
    }

    #[test]
    fn the_compact_form_starts_above_9999_and_switches_to_millions() {
        let s = live(&[(KEY_DOCKS, "111=members:{n}"), (KEY_ROUNDING, "compact")]);
        let table = [
            (0u64, "0"),
            (999u64, "999"),
            (9_999u64, "9999"),
            (10_000u64, "10.0k"),
            (12_345u64, "12.3k"),
            (99_999u64, "99.9k"),
            (999_999u64, "999.9k"),
            (1_000_000u64, "1.0m"),
            (1_234_567u64, "1.2m"),
            (999_999_999u64, "999.9m"),
            (1_000_000_000u64, "1000.0m"),
        ];
        for (value, want) in table {
            let mut f = facts_at(NOW);
            f.member_total = Some(value);
            let (_, updates) = plan(&State::new(), &f, &s);
            assert_eq!(names(&updates), vec![want], "value {value}");
        }
    }

    #[test]
    fn the_exact_form_is_the_plain_digits() {
        let s = live(&[(KEY_DOCKS, "111=members:{n}")]);
        for value in [0u64, 9_999, 10_000, 1_000_000, u64::MAX] {
            let mut f = facts_at(NOW);
            f.member_total = Some(value);
            let (_, updates) = plan(&State::new(), &f, &s);
            assert_eq!(names(&updates), vec![value.to_string()], "value {value}");
        }
    }

    #[test]
    fn a_countdown_renders_days_hours_and_minutes_then_zero_then_ended() {
        let s = live(&[(KEY_DOCKS, "111=countdown:1800000000:{n}")]);
        let table = [
            (NOW + 3_661i64, "0d 1h 1m"),
            (NOW + 86_400, "1d 0h 0m"),
            (NOW + 90_061, "1d 1h 1m"),
            (NOW + 86_400 + 3_600, "1d 1h 0m"),
            (NOW, "0"),
            (NOW - 1, "ended"),
            (NOW - 86_400, "ended"),
        ];
        for (now, want) in table {
            let f = facts_at(now);
            let (_, updates) = plan(&State::new(), &f, &s);
            assert_eq!(names(&updates), vec![want], "now {now}");
        }
    }

    #[test]
    fn a_countdown_is_clamped_and_never_overflows() {
        let s = live(&[(KEY_DOCKS, "111=countdown:9223372036854775807:{n}")]);
        let (_, updates) = plan(&State::new(), &facts_at(0), &s);
        assert_eq!(names(&updates), vec!["9999d 15h 30m"]);
        assert!(
            settings(&[(KEY_DOCKS, "111=countdown:-9223372036854775808:{n}")]).is_err(),
            "a negative target must be refused"
        );
    }

    #[test]
    fn names_are_sanitised_for_discord() {
        assert_eq!(sanitize_name("Members 12"), Some("Members 12".to_string()));
        assert_eq!(
            sanitize_name("Mem\u{0}bers 12"),
            Some("Members 12".to_string())
        );
        assert_eq!(
            sanitize_name("Mem\u{200B}bers 12"),
            Some("Members 12".to_string())
        );
        assert_eq!(
            sanitize_name("  Members 12  "),
            Some("Members 12".to_string())
        );
        assert_eq!(sanitize_name(""), None);
        assert_eq!(sanitize_name("   "), None);
        assert_eq!(sanitize_name("\u{0}"), None);
        let long = "x".repeat(500);
        assert_eq!(sanitize_name(&long).map(|s| s.chars().count()), Some(100));
        let over = format!("{}{}", "y".repeat(99), "12345");
        assert_eq!(sanitize_name(&over).map(|s| s.chars().count()), Some(100));
    }

    #[test]
    fn a_missing_fact_skips_its_dock_and_is_never_written_as_zero() {
        let s = live(&[(KEY_DOCKS, "111=members:M {n}|222=humans:H {n}")]);
        let mut f = facts_at(NOW);
        f.member_total = None;
        let (_, updates) = plan(&State::new(), &f, &s);
        assert_eq!(channels(&updates), vec![222]);
        assert_eq!(names(&updates), vec!["H 900"]);
        let mut f = facts_at(NOW);
        f.human_total = None;
        f.member_total = None;
        let (_, updates) = plan(&State::new(), &f, &s);
        assert!(updates.is_empty());
    }

    // ------------------------------------------------------------------
    // Spacing, budget and ordering.
    // ------------------------------------------------------------------

    #[test]
    fn exactly_at_the_interval_is_allowed_and_one_second_earlier_is_refused() {
        let s = live(&[(KEY_DOCKS, "111=members:M {n}")]);
        let applied = record_applied(&State::new(), 111, "M 1000", NOW);
        let mut f = facts_at(NOW + 899);
        f.member_total = Some(1001);
        let (_, updates) = plan(&applied, &f, &s);
        assert!(updates.is_empty(), "one second early must be refused");
        let mut f = facts_at(NOW + 900);
        f.member_total = Some(1001);
        let (_, updates) = plan(&applied, &f, &s);
        assert_eq!(names(&updates), vec!["M 1001"]);
    }

    #[test]
    fn the_floor_wins_even_when_the_settings_were_built_by_hand() {
        let mut s = live(&[(KEY_DOCKS, "111=members:M {n}")]);
        s.interval_secs = 1;
        let applied = record_applied(&State::new(), 111, "M 1000", NOW);
        let mut f = facts_at(NOW + 599);
        f.member_total = Some(1001);
        let (_, updates) = plan(&applied, &f, &s);
        assert!(updates.is_empty(), "the floor must hold");
        let mut f = facts_at(NOW + 600);
        f.member_total = Some(1001);
        let (_, updates) = plan(&applied, &f, &s);
        assert_eq!(names(&updates), vec!["M 1001"]);
    }

    #[test]
    fn an_unchanged_name_is_never_renamed_again() {
        let s = live(&[(KEY_DOCKS, "111=members:M {n}")]);
        let applied = record_applied(&State::new(), 111, "M 1000", NOW);
        let f = facts_at(NOW + 3_600);
        let (_, updates) = plan(&applied, &f, &s);
        assert!(updates.is_empty());
    }

    #[test]
    fn the_oldest_dock_is_served_first_when_the_budget_is_short() {
        let s = live(&[(
            KEY_DOCKS,
            "111=members:A {n}|222=members:B {n}|333=members:C {n}",
        )]);
        // 111 was renamed long ago, 222 more recently, 333 never.
        let mut state = record_applied(&State::new(), 111, "A 1", NOW - 7_200);
        state = record_applied(&state, 222, "B 1", NOW - 3_600);
        let mut f = facts_at(NOW);
        f.member_total = Some(2);
        let (_, updates) = plan(&state, &f, &s);
        assert_eq!(channels(&updates), vec![333, 111, 222]);
    }

    #[test]
    fn the_hourly_budget_holds_the_rest_back_and_never_drops_them() {
        let s = live(&[
            (
                KEY_DOCKS,
                "111=members:A {n}|222=members:B {n}|333=members:C {n}",
            ),
            (KEY_MAX_RENAMES_PER_HOUR, "2"),
        ]);
        let mut f = facts_at(NOW);
        f.member_total = Some(2);
        let (_, updates) = plan(&State::new(), &f, &s);
        assert_eq!(channels(&updates), vec![111, 222]);
        // The runtime applied both renames: the budget of the hour is used up.
        let mut state = State::new();
        for u in &updates {
            state = record_applied(&state, u.channel, &u.new_name, NOW);
        }
        let (_, updates) = plan(&state, &f, &s);
        assert!(
            updates.is_empty(),
            "the hourly budget must hold the rest back"
        );
        // The third dock was not dropped: an hour later it is served.
        let mut f = facts_at(NOW + RENAME_WINDOW_SECS);
        f.member_total = Some(3);
        let (_, updates) = plan(&state, &f, &s);
        assert_eq!(channels(&updates), vec![333]);
        assert_eq!(names(&updates), vec!["C 3"]);
    }

    #[test]
    fn a_failed_rename_backs_off_for_twice_the_interval() {
        let s = live(&[(KEY_DOCKS, "111=members:M {n}")]);
        let failed = record_failed(&State::new(), 111, NOW);
        let mut f = facts_at(NOW + 1_799);
        f.member_total = Some(5);
        let (_, updates) = plan(&failed, &f, &s);
        assert!(updates.is_empty(), "the backoff must hold");
        let mut f = facts_at(NOW + 1_800);
        f.member_total = Some(5);
        let (_, updates) = plan(&failed, &f, &s);
        assert_eq!(names(&updates), vec!["M 5"]);
    }

    #[test]
    fn a_failed_rename_costs_no_budget() {
        let s = live(&[
            (KEY_DOCKS, "111=members:M {n}|222=members:N {n}"),
            (KEY_MAX_RENAMES_PER_HOUR, "1"),
        ]);
        let failed = record_failed(&State::new(), 111, NOW);
        let mut f = facts_at(NOW + 1_799);
        f.member_total = Some(2);
        let (_, updates) = plan(&failed, &f, &s);
        assert_eq!(channels(&updates), vec![222]);
    }

    #[test]
    fn a_clock_that_goes_backwards_never_causes_an_extra_update() {
        let s = live(&[(KEY_DOCKS, "111=members:M {n}")]);
        let applied = record_applied(&State::new(), 111, "M 1000", NOW);
        let mut f = facts_at(NOW - 10_000);
        f.member_total = Some(1001);
        let (_, updates) = plan(&applied, &f, &s);
        assert!(updates.is_empty(), "a regressed clock must not rename");
    }

    #[test]
    fn off_plans_nothing_and_shadow_marks_every_update() {
        let docks = (KEY_DOCKS, "111=members:M {n}");
        let off = ok(&[docks]);
        let (state, updates) = plan(&State::new(), &facts_at(NOW), &off);
        assert!(updates.is_empty());
        assert_eq!(state.tracked_docks(), 0);
        let shadow = ok(&[(KEY_MODE, "shadow"), docks]);
        let (_, updates) = plan(&State::new(), &facts_at(NOW), &shadow);
        assert_eq!(names(&updates), vec!["M 1000"]);
        assert!(updates.iter().all(|u| u.shadow));
        let live_settings = live(&[docks]);
        let (_, updates) = plan(&State::new(), &facts_at(NOW), &live_settings);
        assert!(updates.iter().all(|u| !u.shadow));
    }

    #[test]
    fn the_plan_never_changes_the_state_it_was_given() {
        let s = live(&[(KEY_DOCKS, "111=members:M {n}")]);
        let state = record_applied(&State::new(), 111, "M 1000", NOW);
        let before = state.clone();
        let _ = plan(&state, &facts_at(NOW + 5_000), &s);
        assert_eq!(state, before);
    }

    // ------------------------------------------------------------------
    // Privacy.
    // ------------------------------------------------------------------

    #[test]
    fn no_id_count_or_name_reaches_a_debug_or_display_output() {
        let channel = 1_111_222_333_444_555_666u64;
        let role = 9_998_877_665_544_332_211u64;
        let template = "SentinelTemplate";
        let s = live(&[(
            KEY_DOCKS,
            &format!("{channel}=role:{role}:{template} {{n}}"),
        )]);
        let mut f = facts_at(NOW);
        f.member_total = Some(4_242_424);
        f.human_total = Some(4_242_424);
        f.bot_total = Some(4_242_424);
        f.boost_count = Some(4_242_424);
        f.channel_count = Some(4_242_424);
        f.role_counts = RoleCounts::from_pairs([(role, Some(4_242_424))]);
        let (state, updates) = plan(&State::new(), &f, &s);
        let applied = record_applied(&state, channel, "SentinelName 1", NOW);
        let failed = record_failed(&state, channel, NOW);
        let error = SettingsError::new(KEY_DOCKS, SettingsErrorKind::Malformed);
        let shown = format!(
            "{s:?} {f:?} {state:?} {applied:?} {failed:?} {updates:?} {error:?} {error} \
             {:?} {:?} {:?}",
            s.docks[0],
            s.docks[0].kind,
            applied.dock(channel),
        );
        for secret in [
            "1111222333444555666",
            "9998877665544332211",
            "SentinelTemplate",
            "SentinelName",
            "4242424",
        ] {
            assert!(!shown.contains(secret), "leaked {secret}: {shown}");
        }
        // The stable codes stay.
        assert!(shown.contains("malformed"), "{shown}");
    }

    // ------------------------------------------------------------------
    // The seeded sweep.
    // ------------------------------------------------------------------

    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 33
        }
    }

    #[test]
    fn the_seeded_sweep_holds_every_invariant() {
        const ROUNDS: usize = 20_000;
        const BUDGET: u64 = 6;
        const FLOOR: i64 = 600;
        const ROLE: u64 = 444;

        let s = live(&[
            (
                KEY_DOCKS,
                "111=members:M {n}|222=humans:H {n}|333=role:444:R {n}",
            ),
            (KEY_MAX_RENAMES_PER_HOUR, "6"),
        ]);

        let mut rng = Lcg(0x5EED_5D0C);
        let mut state = State::new();
        let mut now = 1_000_000i64;
        let mut applied: Vec<(u64, i64)> = Vec::new();

        for _ in 0..ROUNDS {
            // The clock moves forward and sometimes steps back.
            now = now.saturating_add((rng.next() % 1_200) as i64);
            if rng.next() % 13 == 0 {
                now = now.saturating_sub((rng.next() % 400) as i64);
            }

            // Random facts; every count may be missing.
            let maybe = |r: u64| -> Option<u64> {
                if r % 5 == 0 {
                    None
                } else {
                    Some(r % 5_000)
                }
            };
            let mut f = Facts {
                member_total: maybe(rng.next()),
                human_total: maybe(rng.next()),
                bot_total: Some(rng.next() % 100),
                role_counts: RoleCounts::from_pairs([(ROLE, maybe(rng.next()))]),
                boost_count: Some(rng.next() % 50),
                channel_count: Some(rng.next() % 50),
                now,
            };
            if rng.next() % 11 == 0 {
                f.role_counts = RoleCounts::new();
            }

            let present = |channel: u64| -> bool {
                match channel {
                    111 => f.member_total.is_some(),
                    222 => f.human_total.is_some(),
                    _ => f.role_counts.get(ROLE).is_some(),
                }
            };

            let (next_state, updates) = plan(&state, &f, &s);
            state = next_state;

            for u in &updates {
                // The name is never empty and never too long.
                assert!(!u.new_name.is_empty());
                assert!(u.new_name.chars().count() <= 100);
                assert!(!u.new_name.chars().any(is_forbidden_char));
                // A missing fact never produces an update.
                assert!(present(u.channel), "missing fact produced an update");
                // The per-dock spacing is never below the floor.
                let last = state.dock(u.channel).and_then(|d| d.last_at());
                if let Some(last) = last {
                    let gap = now.saturating_sub(last);
                    assert!(
                        gap >= FLOOR,
                        "spacing {gap} below the floor for channel {}",
                        u.channel
                    );
                }
            }

            // The hourly budget is never exceeded.
            let window = |t: i64| -> usize {
                applied
                    .iter()
                    .filter(|(_, at)| t.saturating_sub(*at) < RENAME_WINDOW_SECS)
                    .count()
            };
            for (_, at) in &applied {
                assert!(
                    window(*at) <= BUDGET as usize,
                    "hourly renames exceeded the budget at {at}"
                );
            }

            // The runtime applies (or fails) each planned update.
            for u in &updates {
                if rng.next() % 17 == 0 {
                    state = record_failed(&state, u.channel, now);
                } else {
                    state = record_applied(&state, u.channel, &u.new_name, now);
                    applied.push((u.channel, now));
                }
            }
            applied.retain(|(_, at)| now.saturating_sub(*at) < 2 * RENAME_WINDOW_SECS);
        }

        // The state stays bounded.
        assert!(state.tracked_docks() <= MAX_TRACKED_DOCKS);
        assert!(state.rename_count() <= MAX_RENAME_HISTORY);
        // The sweep really did exercise the planner.
        assert!(!applied.is_empty());
    }

    #[test]
    fn extreme_inputs_never_panic() {
        let s = live(&[(
            KEY_DOCKS,
            "111=members:M {n}|222=countdown:1800000000:C {n}",
        )]);
        for now in [i64::MIN, i64::MAX, 0, -1, NOW] {
            let mut f = facts_at(now);
            f.member_total = Some(u64::MAX);
            f.human_total = None;
            let (state, updates) = plan(&State::new(), &f, &s);
            let _ = record_applied(&state, 111, &"z".repeat(10_000), now);
            let _ = record_failed(&state, 222, now);
            assert!(updates.iter().all(|u| u.new_name.chars().count() <= 100));
        }
        let long = "x".repeat(10_000);
        assert!(settings(&[(KEY_DOCKS, &format!("111=members:{long} {{n}}"))]).is_err());
    }
}
