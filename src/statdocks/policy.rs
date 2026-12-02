//! Pure statdocks policy: voice-channel-name counters.
//!
//! This module is the Discord-free decision core of the statdocks feature: it decides
//! which voice channel names should change, what those names may look like and how
//! often a rename may happen. The runtime that performs the renames is a later card;
//! this module only plans.
//!
//! Everything here is a pure function of plain data. There is no serenity type, no
//! I/O, no clock read and no randomness: the caller passes `now` (unix seconds) in the
//! facts and every id is passed in with the facts and the settings.
//!
//! Privacy notes:
//! * The policy reads no environment variable and no file. The configuration keys are
//!   listed as constants for the wiring card to read.
//! * `Debug` and `Display` never print a channel id, a role id, a count value, a
//!   template or a name. They print stable codes, flags and item counts only.
//! * An error names the configuration KEY that was refused and never echoes its value.
//!
//! The module-level `allow(dead_code)` in `super::mod` is removed by the wiring card.

use std::collections::BTreeMap;
use std::fmt;

use crate::settings::{parse_duration_secs, parse_id_list, parse_mode, Mode, SettingError};

// ---------------------------------------------------------------------------
// Configuration keys, defaults and bounds.
// ---------------------------------------------------------------------------

/// Environment key holding the operating mode of the statdocks feature.
///
/// Default: `off`. Read by the wiring card, not by this module.
pub const KEY_MODE: &str = "STATDOCK_MODE";
/// Environment key holding the number of seconds between two renames of one channel.
///
/// Default: [`DEFAULT_INTERVAL_SECS`]. Read by the wiring card, not by this module.
pub const KEY_INTERVAL_SECS: &str = "STATDOCK_INTERVAL_SECS";
/// Environment key holding the compact list of docks to keep up to date.
///
/// Default: empty (no dock). Read by the wiring card, not by this module.
pub const KEY_DOCKS: &str = "STATDOCK_DOCKS";
/// Environment key holding how a count is rendered into a channel name.
///
/// Default: `exact`. Read by the wiring card, not by this module.
pub const KEY_ROUNDING: &str = "STATDOCK_ROUNDING";
/// Environment key holding how many renames all docks together may make in one hour.
///
/// Default: [`DEFAULT_MAX_RENAMES_PER_HOUR`]. Read by the wiring card, not by this
/// module.
pub const KEY_MAX_RENAMES_PER_HOUR: &str = "STATDOCK_MAX_RENAMES_PER_HOUR";

/// Default number of seconds between two renames of one channel (15 minutes).
pub const DEFAULT_INTERVAL_SECS: u64 = 900;
/// Smallest accepted interval, in seconds (10 minutes).
///
/// The floor is the Discord rename rate limit as this card understands it. The limit
/// itself is NOT verified against Discord's documentation; see
/// `docs/verification/STATDOCKS-POLICY.md`.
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
///
/// A template may be at most this long because the rendered number can be 20
/// characters and a Discord channel name holds at most [`MAX_NAME_CHARS`].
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

/// Maps a helper error of `crate::settings` onto a refused value of this module.
///
/// The helper error names the key it refused; only the kind is carried over, so the
/// value never reaches the log.
fn map_setting_error(key: &'static str, err: SettingError) -> SettingsError {
    let kind = match err {
        SettingError::OutOfRange(_) => SettingsErrorKind::OutOfRange,
        SettingError::Unset(_) | SettingError::InvalidValue(_) | SettingError::ParseError(_) => {
            SettingsErrorKind::Invalid
        }
    };
    SettingsError::new(key, kind)
}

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
    /// returned as an error that names the KEY only. An unknown mode reads as
    /// `off`.
    ///
    /// The interval is the one value the parser does not refuse: a value below
    /// [`MIN_INTERVAL_SECS`] is raised to the floor and the correction is reported in
    /// [`StatdockSettings::clamp`], because the floor is a rate limit and not a taste.
    /// A value above [`MAX_INTERVAL_SECS`] is refused.
    pub fn from_lookup<F>(lookup: F) -> Result<Self, SettingsError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let get = |key: &str| lookup(key).filter(|v| !v.trim().is_empty());
        let mut s = Self::default();
        if let Some(raw) = get(KEY_MODE) {
            s.mode = match parse_mode(KEY_MODE, Some(raw.trim())) {
                Ok(mode) => mode,
                Err(_) => Mode::Off,
            };
        }
        if let Some(raw) = get(KEY_INTERVAL_SECS) {
            let secs =
                parse_duration_secs(KEY_INTERVAL_SECS, Some(raw.trim()), 0, MAX_INTERVAL_SECS)
                    .map_err(|err| map_setting_error(KEY_INTERVAL_SECS, err))?;
            if secs < MIN_INTERVAL_SECS {
                s.interval_secs = MIN_INTERVAL_SECS;
                s.clamp = Some(ClampCode::IntervalRaisedToFloor);
            } else {
                s.interval_secs = secs;
            }
        }
        if let Some(raw) = get(KEY_DOCKS) {
            s.docks = parse_docks(&raw)?;
        }
        if let Some(raw) = get(KEY_ROUNDING) {
            s.rounding = match raw.trim().to_ascii_lowercase().as_str() {
                "exact" => Rounding::Exact,
                "compact" => Rounding::Compact,
                _ => return Err(SettingsError::new(KEY_ROUNDING, SettingsErrorKind::Invalid)),
            };
        }
        if let Some(raw) = get(KEY_MAX_RENAMES_PER_HOUR) {
            let budget = parse_duration_secs(
                KEY_MAX_RENAMES_PER_HOUR,
                Some(raw.trim()),
                MIN_MAX_RENAMES_PER_HOUR,
                MAX_MAX_RENAMES_PER_HOUR,
            )
            .map_err(|err| map_setting_error(KEY_MAX_RENAMES_PER_HOUR, err))?;
            s.max_renames_per_hour = budget;
        }
        Ok(s)
    }

    /// The stable code of the correction the parser made, if it made one.
    pub fn clamp_code(&self) -> Option<&'static str> {
        self.clamp.map(ClampCode::code)
    }

    /// True when the feature does nothing at all.
    pub fn is_off(&self) -> bool {
        self.mode == Mode::Off
    }

    /// The interval the planner uses: the configured one, never below the floor.
    ///
    /// The floor wins even for a configuration that was built by hand, so no caller
    /// can make a dock rename more often than the rate limit allows.
    pub fn effective_interval_secs(&self) -> u64 {
        self.interval_secs.max(MIN_INTERVAL_SECS)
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
/// CHANNEL_ID     = plain ASCII digits, no leading zero, not zero
/// ROLE_ID        = plain ASCII digits, no leading zero, not zero
/// UNIX_TS        = plain ASCII digits, no leading zero
/// TEMPLATE       = the channel name text with exactly one '{n}' placeholder
/// ```
///
/// The kind is read first and the template is everything behind it, so a template may
/// hold a colon. One malformed entry refuses the whole key: a half-configured dock is
/// a mistake, not a dock to run without. The template may not hold a `|`: the pipe
/// separates the entries.
fn parse_docks(raw: &str) -> Result<Vec<Dock>, SettingsError> {
    let mut docks: Vec<Dock> = Vec::new();
    for entry in raw.split('|') {
        if docks.len() >= MAX_DOCKS {
            return Err(SettingsError::new(KEY_DOCKS, SettingsErrorKind::TooMany));
        }
        let (channel_text, rest) = entry
            .split_once('=')
            .ok_or_else(|| SettingsError::new(KEY_DOCKS, SettingsErrorKind::Malformed))?;
        let channel = parse_single_id(channel_text)
            .ok_or_else(|| SettingsError::new(KEY_DOCKS, SettingsErrorKind::Malformed))?;
        let (kind, template) = parse_kind_and_template(rest)
            .ok_or_else(|| SettingsError::new(KEY_DOCKS, SettingsErrorKind::Malformed))?;
        if validate_template(&template).is_none() {
            return Err(SettingsError::new(KEY_DOCKS, SettingsErrorKind::Malformed));
        }
        if docks.iter().any(|dock| dock.channel == channel) {
            return Err(SettingsError::new(KEY_DOCKS, SettingsErrorKind::Duplicate));
        }
        docks.push(Dock {
            channel,
            kind,
            template,
        });
    }
    Ok(docks)
}

/// Parses one id that must be a plain, non-zero decimal number.
///
/// The id list helper of `crate::settings` does the parsing; the digit check keeps a
/// list such as `1,1` out of a field that holds exactly one id, and the canonical
/// check refuses a padded id such as `007`: an id is written the way it is stored.
fn parse_single_id(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if !is_canonical_digits(trimmed) {
        return None;
    }
    let ids = parse_id_list(KEY_DOCKS, Some(trimmed)).ok()?;
    if ids.len() != 1 {
        return None;
    }
    Some(ids[0])
}

/// True for a decimal number written without padding.
///
/// Plain ASCII digits that do not start with a zero, unless the number is exactly
/// `0`. A padded number (`007`) names the same id as the plain one, and a grammar
/// that accepts both spellings has two names for one thing.
fn is_canonical_digits(text: &str) -> bool {
    if text.is_empty() || !text.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    text == "0" || !text.starts_with('0')
}

/// Splits the `KIND:TEMPLATE` part of one entry.
fn parse_kind_and_template(rest: &str) -> Option<(DockKind, String)> {
    let (head, tail) = rest.split_once(':')?;
    let (kind, template) = match head {
        "members" => (DockKind::Members, tail.to_string()),
        "humans" => (DockKind::Humans, tail.to_string()),
        "bots" => (DockKind::Bots, tail.to_string()),
        "boosts" => (DockKind::Boosts, tail.to_string()),
        "channels" => (DockKind::Channels, tail.to_string()),
        "role" => {
            let (id_text, template) = tail.split_once(':')?;
            (
                DockKind::Role(parse_single_id(id_text)?),
                template.to_string(),
            )
        }
        "countdown" => {
            let (ts_text, template) = tail.split_once(':')?;
            (
                DockKind::Countdown(parse_timestamp(ts_text)?),
                template.to_string(),
            )
        }
        _ => return None,
    };
    Some((kind, template))
}

/// Parses a countdown target: plain decimal digits that fit in an `i64`.
fn parse_timestamp(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if !is_canonical_digits(trimmed) {
        return None;
    }
    let secs = parse_duration_secs(KEY_DOCKS, Some(trimmed), 0, i64::MAX.unsigned_abs()).ok()?;
    i64::try_from(secs).ok()
}

/// Checks that a template holds exactly one `{n}` and nothing Discord would refuse.
///
/// The template text is trusted configuration, but it is still checked: a template
/// that carries a control character or a zero-width character would put an invisible
/// character into a channel name.
fn validate_template(template: &str) -> Option<()> {
    if template.is_empty() || template.chars().count() > MAX_TEMPLATE_CHARS {
        return None;
    }
    if template.matches("{n}").count() != 1 {
        return None;
    }
    if template.chars().filter(|c| *c == '{').count() != 1 {
        return None;
    }
    if template.chars().filter(|c| *c == '}').count() != 1 {
        return None;
    }
    if template.chars().any(is_forbidden_char) {
        return None;
    }
    Some(())
}

// ---------------------------------------------------------------------------
// Facts.
// ---------------------------------------------------------------------------

/// The role counts one set of facts carries.
///
/// The map is bounded: it holds at most [`MAX_ROLE_ENTRIES`] roles, so a guild with
/// many roles cannot make the policy's memory grow without limit. A role the runtime
/// could not read is held as `None` and reads as missing.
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
/// [`MAX_RENAME_HISTORY`] renames are remembered. The rename history is only capped
/// by count, never by age: dropping an old record would hand out budget that was
/// already spent.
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

    /// Keeps the rename history inside its bound, dropping the oldest records.
    fn cap_renames(&mut self) {
        while self.renames.len() > MAX_RENAME_HISTORY {
            self.renames.remove(0);
        }
    }

    /// Caps the number of tracked channels.
    ///
    /// The channel that was renamed longest ago goes first, and a channel with a
    /// pending failure is kept while another one can be dropped.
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
/// The docks that want a rename are served oldest first: the one that has gone
/// longest without a rename goes first, so a busy dock cannot starve a quiet one.
///
/// In shadow mode the same updates are planned and marked as shadow.
pub fn plan(state: &State, facts: &Facts, settings: &StatdockSettings) -> (State, Vec<Update>) {
    let next = state.clone();
    if settings.is_off() {
        return (next, Vec::new());
    }
    let interval = i64::try_from(settings.effective_interval_secs()).unwrap_or(i64::MAX);
    let backoff = backoff_secs(interval);
    let mut wanted: Vec<(i64, u64, String)> = Vec::new();
    for dock in &settings.docks {
        let Some(text) = value_text(dock, facts, settings.rounding) else {
            continue;
        };
        let Some(name) = sanitize_name(&dock.template.replace("{n}", &text)) else {
            continue;
        };
        let tracked = next.dock(dock.channel);
        let unchanged = tracked
            .and_then(|d| d.last_name())
            .map(|last| last == name)
            .unwrap_or(false);
        if unchanged {
            continue;
        }
        let last_at = tracked.and_then(|d| d.last_at());
        if let Some(at) = last_at {
            if facts.now.saturating_sub(at) < interval {
                continue;
            }
        }
        let failed_at = tracked.and_then(|d| d.last_failure());
        if let Some(at) = failed_at {
            if facts.now.saturating_sub(at) < backoff {
                continue;
            }
        }
        wanted.push((last_at.unwrap_or(i64::MIN), dock.channel, name));
    }
    wanted.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let used = next.renames_in_window(facts.now) as u64;
    let room = settings.max_renames_per_hour.saturating_sub(used);
    let shadow = settings.mode == Mode::Shadow;
    let mut updates = Vec::new();
    for (_, channel, name) in wanted.into_iter().take(room as usize) {
        updates.push(Update {
            channel,
            new_name: name,
            shadow,
        });
    }
    (next, updates)
}

/// Records a rename the runtime made.
///
/// The name becomes the name the channel is known to carry, so the next plan does not
/// plan the same rename again, and the rename counts against the hourly budget.
pub fn record_applied(state: &State, channel: u64, name: &str, at: i64) -> State {
    let mut next = state.clone();
    let entry = next.docks.entry(channel).or_default();
    entry.last_name = Some(name.chars().take(MAX_NAME_CHARS).collect());
    entry.last_at = Some(at);
    entry.last_failure = None;
    next.renames.push(Rename { channel, at });
    next.cap_renames();
    next.cap_docks();
    next
}

/// Records that a rename of one channel failed.
///
/// A failed rename costs no budget: it changed nothing. The dock waits twice the
/// interval before it is tried again, capped at a day, so a failing channel cannot
/// spin.
pub fn record_failed(state: &State, channel: u64, at: i64) -> State {
    let mut next = state.clone();
    let entry = next.docks.entry(channel).or_default();
    entry.last_failure = Some(at);
    next.cap_docks();
    next
}

/// The backoff after a failed rename: twice the interval, capped at a day.
fn backoff_secs(interval_secs: i64) -> i64 {
    let doubled =
        interval_secs.saturating_mul(i64::try_from(BACKOFF_MULTIPLIER).unwrap_or(i64::MAX));
    doubled.min(MAX_BACKOFF_SECS)
}

/// The text one dock writes into its channel name, if the count is known.
fn value_text(dock: &Dock, facts: &Facts, rounding: Rounding) -> Option<String> {
    let count = match dock.kind {
        DockKind::Members => facts.member_total?,
        DockKind::Humans => facts.human_total?,
        DockKind::Bots => facts.bot_total?,
        DockKind::Role(role) => facts.role_count(role)?,
        DockKind::Boosts => facts.boost_count?,
        DockKind::Channels => facts.channel_count?,
        DockKind::Countdown(target) => return Some(countdown_text(target, facts.now)),
    };
    Some(format_count(count, rounding))
}

/// Writes a count into the short or the plain form.
fn format_count(value: u64, rounding: Rounding) -> String {
    match rounding {
        Rounding::Exact => value.to_string(),
        Rounding::Compact => compact_text(value),
    }
}

/// The short form of a count: `12345` becomes `12.3k`.
///
/// The fraction is truncated, never rounded, so the short form never claims more than
/// the count holds. Below [`COMPACT_THRESHOLD`] the plain digits are kept.
fn compact_text(value: u64) -> String {
    if value < COMPACT_THRESHOLD {
        return value.to_string();
    }
    if value < COMPACT_MILLION {
        let whole = value / 1_000;
        let frac = (value % 1_000) / 100;
        return format!("{whole}.{frac}k");
    }
    let whole = value / COMPACT_MILLION;
    let frac = (value % COMPACT_MILLION) / 100_000;
    format!("{whole}.{frac}m")
}

/// The text a countdown dock writes: the time left, `0` at the target and a fixed
/// word after it.
fn countdown_text(target: i64, now: i64) -> String {
    let remaining = target.saturating_sub(now);
    if remaining < 0 {
        return COUNTDOWN_ENDED.to_string();
    }
    if remaining == 0 {
        return "0".to_string();
    }
    let days = (remaining / SECONDS_PER_DAY).min(MAX_COUNTDOWN_DAYS);
    let hours = (remaining % SECONDS_PER_DAY) / SECONDS_PER_HOUR;
    let minutes = (remaining % SECONDS_PER_HOUR) / SECONDS_PER_MINUTE;
    format!("{days}d {hours}h {minutes}m")
}

/// Cleans a rendered channel name.
///
/// A Discord channel name holds 1 to [`MAX_NAME_CHARS`] characters and holds no
/// control character and no zero-width character. The name is trimmed at both ends
/// and cut at the character limit. A name that is empty after that is refused: the
/// dock is skipped rather than given a name Discord would reject.
pub fn sanitize_name(raw: &str) -> Option<String> {
    let cleaned: String = raw.chars().filter(|c| !is_forbidden_char(*c)).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    // `trimmed` holds no leading and no trailing space, so the cut always keeps at
    // least its first character and can never be empty: the check above is the one
    // an empty name needs.
    let cut: String = trimmed.chars().take(MAX_NAME_CHARS).collect();
    Some(cut.trim_end().to_string())
}

/// True for a control character or a zero-width character.
///
/// Neither may sit in a channel name: a control character breaks the name and a
/// zero-width character hides part of it.
fn is_forbidden_char(c: char) -> bool {
    c.is_control() || is_zero_width(c)
}

/// True for the characters that draw nothing.
fn is_zero_width(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}' | '\u{200B}'..='\u{200F}' | '\u{2060}'..='\u{2064}' | '\u{FEFF}'
    )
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
    fn a_number_must_be_written_without_padding() {
        for raw in [
            "007=members:M {n}",
            "111=role:0444:R {n}",
            "111=countdown:0180000000:E {n}",
        ] {
            let e = settings(&[(KEY_DOCKS, raw)]).expect_err("padded number");
            assert_eq!(e.key(), KEY_DOCKS, "raw {raw:?}");
            assert_eq!(e.kind(), SettingsErrorKind::Malformed, "raw {raw:?}");
        }
    }

    #[test]
    fn a_template_of_the_maximum_length_is_accepted_and_one_more_is_refused() {
        // The limits are written out and not read from the constant: a test that
        // follows the constant cannot catch a wrong constant.
        let at_limit = format!("{} {{n}}", "x".repeat(76));
        assert_eq!(at_limit.chars().count(), 80);
        let s = live(&[(KEY_DOCKS, &format!("111=members:{at_limit}"))]);
        assert_eq!(s.docks.len(), 1);
        let over = format!("{} {{n}}", "x".repeat(77));
        assert_eq!(over.chars().count(), 81);
        let e = settings(&[(KEY_DOCKS, &format!("111=members:{over}"))]).expect_err("too long");
        assert_eq!(e.key(), KEY_DOCKS);
        assert_eq!(e.kind(), SettingsErrorKind::Malformed);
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
            "111=members:M {n}|222=humans:H {n}|333=bots:B {n}|444=role:444:R {n}\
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
        // The target lies in the future, so the countdown counts down to it.
        let target = NOW + 100_000;
        let s = live(&[(KEY_DOCKS, &format!("111=countdown:{target}:{{n}}"))]);
        let table = [
            (target - 59, "0d 0h 0m"),
            (target - 60, "0d 0h 1m"),
            (target - 3_599, "0d 0h 59m"),
            (target - 3_600, "0d 1h 0m"),
            (target - 3_661i64, "0d 1h 1m"),
            (target - 86_400, "1d 0h 0m"),
            (target - 90_061, "1d 1h 1m"),
            (target - 86_400 - 3_600, "1d 1h 0m"),
            (target, "0"),
            (target + 1, "ended"),
            (target + 86_400, "ended"),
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

    #[test]
    fn empty_facts_plan_nothing() {
        let s = live(&[(KEY_DOCKS, "111=members:M {n}|222=humans:H {n}")]);
        let (state, updates) = plan(&State::new(), &Facts::default(), &s);
        assert!(updates.is_empty(), "no fact means no dock");
        assert_eq!(state.tracked_docks(), 0);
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
    fn the_docks_are_served_in_the_documented_order() {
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
        let mut f = facts_at(NOW + 60);
        f.member_total = Some(3);
        let (_, updates) = plan(&state, &f, &s);
        assert!(
            updates.is_empty(),
            "the hourly budget must hold the rest back"
        );
        // The interval has elapsed for the two renamed docks, but the budget of the
        // hour is still spent: the third dock waits for the budget too.
        let mut f = facts_at(NOW + 900);
        f.member_total = Some(3);
        let (_, updates) = plan(&state, &f, &s);
        assert!(
            updates.is_empty(),
            "the hourly budget must hold the rest back once the interval elapsed"
        );
        // One second before the window ends the budget is still spent.
        let mut f = facts_at(NOW + RENAME_WINDOW_SECS - 1);
        f.member_total = Some(3);
        let (_, updates) = plan(&state, &f, &s);
        assert!(updates.is_empty(), "the budget window lasts a full hour");
        // The third dock was not dropped: an hour later it is served, oldest first.
        let mut f = facts_at(NOW + RENAME_WINDOW_SECS);
        f.member_total = Some(3);
        let (_, updates) = plan(&state, &f, &s);
        assert_eq!(channels(&updates), vec![333, 111]);
        assert_eq!(names(&updates), vec!["C 3", "A 3"]);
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
    fn a_success_clears_the_failure_and_the_next_rename_is_planned() {
        // The interval is written out and not read from the constant.
        let s = live(&[(KEY_DOCKS, "111=members:M {n}"), (KEY_INTERVAL_SECS, "900")]);
        let failed = record_failed(&State::new(), 111, NOW);
        let applied = record_applied(&failed, 111, "M 1000", NOW + 100);
        assert_eq!(
            applied.dock(111).and_then(|d| d.last_failure()),
            None,
            "a success must clear the pending failure"
        );
        // The failure is gone, so no backoff holds the dock back: the interval has
        // elapsed and the name differs, so the dock is renamed again.
        let mut f = facts_at(NOW + 1_000);
        f.member_total = Some(1_001);
        let (_, updates) = plan(&applied, &f, &s);
        assert_eq!(names(&updates), vec!["M 1001"]);
    }

    #[test]
    fn the_backoff_after_a_failure_is_capped_at_a_day() {
        // The limits are written out and not read from the constants.
        let mut s = live(&[(KEY_DOCKS, "111=members:M {n}")]);
        s.interval_secs = 86_400;
        let failed = record_failed(&State::new(), 111, NOW);
        let mut f = facts_at(NOW + 86_399);
        f.member_total = Some(5);
        let (_, updates) = plan(&failed, &f, &s);
        assert!(updates.is_empty(), "the capped backoff must hold");
        let mut f = facts_at(NOW + 86_400);
        f.member_total = Some(5);
        let (_, updates) = plan(&failed, &f, &s);
        assert_eq!(names(&updates), vec!["M 5"]);
    }

    #[test]
    fn the_budget_window_ends_exactly_one_hour_after_the_rename() {
        // The limits are written out and not read from the constants.
        let s = live(&[
            (KEY_DOCKS, "111=members:A {n}"),
            (KEY_MAX_RENAMES_PER_HOUR, "1"),
        ]);
        let state = record_applied(&State::new(), 111, "A 1", NOW);
        // One second before the window ends the rename of the hour still counts.
        let mut f = facts_at(NOW + 3_599);
        f.member_total = Some(2);
        let (_, updates) = plan(&state, &f, &s);
        assert!(updates.is_empty(), "the rename of the hour still counts");
        // At the end of the window it does not count any more.
        let mut f = facts_at(NOW + 3_600);
        f.member_total = Some(2);
        let (_, updates) = plan(&state, &f, &s);
        assert_eq!(names(&updates), vec!["A 2"]);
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
    // Bounded memory.
    // ------------------------------------------------------------------

    #[test]
    fn the_state_stays_bounded() {
        // The limits are written out and not read from the constants: a test that
        // follows the constant cannot catch a wrong constant.
        let mut state = State::new();
        for channel in 1..=200u64 {
            state = record_applied(&state, channel, "M 1", NOW);
        }
        assert_eq!(state.tracked_docks(), 64);
        assert!(state.rename_count() <= 512);
        // The name the state keeps is cut at the channel-name limit.
        let long = "z".repeat(500);
        let state = record_applied(&State::new(), 7, &long, NOW);
        let kept = state.dock(7).and_then(|d| d.last_name()).unwrap_or("");
        assert_eq!(kept.chars().count(), 100);
        // Many renames of one channel do not grow the history without limit.
        let mut state = State::new();
        for step in 0..1_000 {
            state = record_applied(&state, 7, "M 1", NOW + step);
        }
        assert_eq!(state.rename_count(), 512);
    }

    #[test]
    fn the_role_map_is_bounded() {
        // The limit is written out and not read from the constant.
        let mut roles = RoleCounts::new();
        for role in 1..=64u64 {
            assert!(roles.insert(role, Some(role)), "role {role}");
        }
        assert_eq!(roles.len(), 64);
        assert!(!roles.insert(65, Some(1)), "the map is full");
        assert!(
            roles.insert(1, Some(9)),
            "a role the map already holds may be replaced"
        );
        assert_eq!(roles.len(), 64);
        // A role the runtime could not read reads as missing.
        let roles = RoleCounts::from_pairs([(5, None)]);
        assert_eq!(roles.get(5), None);
        assert_eq!(roles.len(), 1);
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
            if rng.next().is_multiple_of(13) {
                now = now.saturating_sub((rng.next() % 400) as i64);
            }

            // Random facts; every count may be missing.
            let maybe = |r: u64| -> Option<u64> {
                if r.is_multiple_of(5) {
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
            if rng.next().is_multiple_of(11) {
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

            // The hourly budget is never exceeded: no hour holds more renames than
            // the budget allows. The window ends at the rename and reaches back one
            // hour; a rename recorded later with a larger stamp is not in it yet.
            let window = |t: i64| -> usize {
                applied
                    .iter()
                    .filter(|(_, at)| *at <= t && t.saturating_sub(*at) < RENAME_WINDOW_SECS)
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
                if rng.next().is_multiple_of(17) {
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
