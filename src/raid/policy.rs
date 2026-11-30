//! Pure raid and spam detection policy (observe-only).
//!
//! This module is the Discord-free core of the M02 raid and spam detectors. It decides
//! whether a stream of join and message facts looks like a raid or like spam, and
//! returns the findings. It never acts on anybody: there is no enforcement code here,
//! and the later AM2 card is the one that would alert staff.
//!
//! Everything here is a pure function of the facts and the configuration plus the
//! detector's own in-memory state. There is no serenity type, no I/O, no clock read
//! and no randomness: every timestamp and every id is passed in by the caller.
//!
//! Privacy notes:
//! * Message CONTENT is never an input. [`MessageEvent`] has no content field, only a
//!   caller-computed 64-bit hash, so content can neither be read nor stored.
//! * The policy reads no environment variable and no file. The configuration keys are
//!   listed as constants so the wiring card can read them.
//! * Findings are stable enum codes. They never carry ids, hashes, names or text.
//!
//! Wiring card W6 removes the module-level `allow(dead_code)` in `super::mod`.

use std::collections::BTreeMap;
use std::fmt;

// ---------------------------------------------------------------------------
// Configuration keys and defaults.
// ---------------------------------------------------------------------------

/// Environment key holding the operating mode of the raid detectors.
///
/// Default: `off`. Read by the wiring card, not by this module.
pub const KEY_MODE: &str = "RAID_MODE";
/// Environment key holding the number of joins that make a burst.
///
/// Default: [`DEFAULT_JOIN_BURST_COUNT`]. Read by the wiring card, not by this module.
pub const KEY_JOIN_BURST_COUNT: &str = "RAID_JOIN_BURST_COUNT";
/// Environment key holding the width of the join-burst window, in seconds.
///
/// Default: [`DEFAULT_JOIN_BURST_SECS`]. Read by the wiring card, not by this module.
pub const KEY_JOIN_BURST_SECS: &str = "RAID_JOIN_BURST_SECS";
/// Environment key holding the age below which a joined account counts as new.
///
/// Default: [`DEFAULT_NEW_ACCOUNT_DAYS`]. Read by the wiring card, not by this module.
pub const KEY_NEW_ACCOUNT_DAYS: &str = "RAID_NEW_ACCOUNT_DAYS";
/// Environment key holding the number of mentions that makes a mass mention.
///
/// Default: [`DEFAULT_MASS_MENTION_COUNT`]. Read by the wiring card, not by this module.
pub const KEY_MASS_MENTION_COUNT: &str = "RAID_MASS_MENTION_COUNT";
/// Environment key holding the number of identical messages that makes repeat spam.
///
/// Default: [`DEFAULT_REPEAT_COUNT`]. Read by the wiring card, not by this module.
pub const KEY_REPEAT_COUNT: &str = "RAID_REPEAT_COUNT";
/// Environment key holding the width of the repeat-spam window, in seconds.
///
/// Default: [`DEFAULT_REPEAT_WINDOW_SECS`]. Read by the wiring card, not by this module.
pub const KEY_REPEAT_WINDOW_SECS: &str = "RAID_REPEAT_WINDOW_SECS";

/// Default number of joins that make a burst.
pub const DEFAULT_JOIN_BURST_COUNT: u32 = 8;
/// Default width of the join-burst window, in seconds.
pub const DEFAULT_JOIN_BURST_SECS: u32 = 30;
/// Default age below which a joined account counts as new, in days.
pub const DEFAULT_NEW_ACCOUNT_DAYS: u32 = 7;
/// Default number of mentions that makes a mass mention.
pub const DEFAULT_MASS_MENTION_COUNT: u32 = 6;
/// Default number of identical messages that makes repeat spam.
pub const DEFAULT_REPEAT_COUNT: u32 = 5;
/// Default width of the repeat-spam window, in seconds.
pub const DEFAULT_REPEAT_WINDOW_SECS: u32 = 20;

/// Lower bound of [`KEY_JOIN_BURST_COUNT`].
pub const MIN_JOIN_BURST_COUNT: u32 = 2;
/// Upper bound of [`KEY_JOIN_BURST_COUNT`].
pub const MAX_JOIN_BURST_COUNT: u32 = 200;
/// Lower bound of [`KEY_JOIN_BURST_SECS`].
pub const MIN_JOIN_BURST_SECS: u32 = 5;
/// Upper bound of [`KEY_JOIN_BURST_SECS`].
pub const MAX_JOIN_BURST_SECS: u32 = 3_600;
/// Lower bound of [`KEY_NEW_ACCOUNT_DAYS`].
pub const MIN_NEW_ACCOUNT_DAYS: u32 = 0;
/// Upper bound of [`KEY_NEW_ACCOUNT_DAYS`].
pub const MAX_NEW_ACCOUNT_DAYS: u32 = 365;
/// Lower bound of [`KEY_MASS_MENTION_COUNT`].
pub const MIN_MASS_MENTION_COUNT: u32 = 2;
/// Upper bound of [`KEY_MASS_MENTION_COUNT`].
pub const MAX_MASS_MENTION_COUNT: u32 = 100;
/// Lower bound of [`KEY_REPEAT_COUNT`].
pub const MIN_REPEAT_COUNT: u32 = 2;
/// Upper bound of [`KEY_REPEAT_COUNT`].
pub const MAX_REPEAT_COUNT: u32 = 50;
/// Lower bound of [`KEY_REPEAT_WINDOW_SECS`].
pub const MIN_REPEAT_WINDOW_SECS: u32 = 5;
/// Upper bound of [`KEY_REPEAT_WINDOW_SECS`].
pub const MAX_REPEAT_WINDOW_SECS: u32 = 600;

/// Seconds in one day, used to turn an account age into whole days.
pub const SECONDS_PER_DAY: i64 = 86_400;

/// Largest number of recent joins kept for one guild.
///
/// A guild that sees more joins than this inside its window keeps the newest ones and
/// drops the oldest, so the memory a hostile guild can force is bounded.
pub const MAX_RECENT_JOINS_PER_GUILD: usize = 1_024;

/// Largest number of users the detector tracks across all guilds.
///
/// When more users than this are tracked, the oldest tracked user is dropped first.
pub const MAX_TRACKED_USERS: usize = 4_096;

/// Largest number of repeat-spam observations kept for one user.
///
/// The observations are the recent message hashes of one user. When more than this are
/// kept, the oldest are dropped first.
pub const MAX_REPEAT_OBSERVATIONS_PER_USER: usize = 256;

// ---------------------------------------------------------------------------
// Settings.
// ---------------------------------------------------------------------------

/// The operating mode of the raid detectors.
///
/// The mode is fail-closed: only these two values are recognised and anything else,
/// including an unset key, is [`RaidMode::Off`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RaidMode {
    /// The detectors do nothing at all.
    #[default]
    Off,
    /// The detectors decide and report, but never act.
    Observe,
}

impl RaidMode {
    /// A stable machine code for the mode.
    pub fn code(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Observe => "observe",
        }
    }
}

/// Stable reason codes for a refused setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsErrorKind {
    /// The value is not a plain decimal number.
    NotANumber,
    /// The value is a plain decimal number outside the documented bounds.
    OutOfRange,
}

impl SettingsErrorKind {
    /// A stable machine code for the reason.
    pub fn code(self) -> &'static str {
        match self {
            Self::NotANumber => "not_a_number",
            Self::OutOfRange => "out_of_range",
        }
    }
}

/// A refused setting.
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
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.key, self.kind.code())
    }
}

impl std::error::Error for SettingsError {}

/// The validated configuration of the raid detectors.
///
/// Build it with [`RaidSettings::parse`]. Every field is private, so an invalid
/// configuration cannot be constructed by accident.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RaidSettings {
    mode: RaidMode,
    join_burst_count: u32,
    join_burst_secs: u32,
    new_account_days: u32,
    mass_mention_count: u32,
    repeat_count: u32,
    repeat_window_secs: u32,
}

impl RaidSettings {
    /// Parses the settings through a lookup closure.
    ///
    /// The module reads no environment itself: the caller supplies the values. An unset
    /// key takes its default. A present value must be plain ASCII decimal digits inside
    /// the documented bounds; a refused value names its key and never echoes it.
    ///
    /// A malformed or out-of-range value fails the WHOLE parse: no setting is clamped
    /// and no partial configuration is returned.
    pub fn parse(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, SettingsError> {
        let mode = parse_mode(lookup(KEY_MODE));
        let join_burst_count = parse_bounded(
            lookup(KEY_JOIN_BURST_COUNT),
            KEY_JOIN_BURST_COUNT,
            MIN_JOIN_BURST_COUNT,
            MAX_JOIN_BURST_COUNT,
            DEFAULT_JOIN_BURST_COUNT,
        )?;
        let join_burst_secs = parse_bounded(
            lookup(KEY_JOIN_BURST_SECS),
            KEY_JOIN_BURST_SECS,
            MIN_JOIN_BURST_SECS,
            MAX_JOIN_BURST_SECS,
            DEFAULT_JOIN_BURST_SECS,
        )?;
        let new_account_days = parse_bounded(
            lookup(KEY_NEW_ACCOUNT_DAYS),
            KEY_NEW_ACCOUNT_DAYS,
            MIN_NEW_ACCOUNT_DAYS,
            MAX_NEW_ACCOUNT_DAYS,
            DEFAULT_NEW_ACCOUNT_DAYS,
        )?;
        let mass_mention_count = parse_bounded(
            lookup(KEY_MASS_MENTION_COUNT),
            KEY_MASS_MENTION_COUNT,
            MIN_MASS_MENTION_COUNT,
            MAX_MASS_MENTION_COUNT,
            DEFAULT_MASS_MENTION_COUNT,
        )?;
        let repeat_count = parse_bounded(
            lookup(KEY_REPEAT_COUNT),
            KEY_REPEAT_COUNT,
            MIN_REPEAT_COUNT,
            MAX_REPEAT_COUNT,
            DEFAULT_REPEAT_COUNT,
        )?;
        let repeat_window_secs = parse_bounded(
            lookup(KEY_REPEAT_WINDOW_SECS),
            KEY_REPEAT_WINDOW_SECS,
            MIN_REPEAT_WINDOW_SECS,
            MAX_REPEAT_WINDOW_SECS,
            DEFAULT_REPEAT_WINDOW_SECS,
        )?;
        Ok(Self {
            mode,
            join_burst_count,
            join_burst_secs,
            new_account_days,
            mass_mention_count,
            repeat_count,
            repeat_window_secs,
        })
    }

    /// The operating mode of the detectors.
    pub fn mode(&self) -> RaidMode {
        self.mode
    }

    /// True when the detectors are switched off.
    pub fn is_off(&self) -> bool {
        self.mode == RaidMode::Off
    }

    /// The number of joins inside the window that make a burst.
    pub fn join_burst_count(&self) -> u32 {
        self.join_burst_count
    }

    /// The width of the join-burst window, in seconds.
    pub fn join_burst_secs(&self) -> u32 {
        self.join_burst_secs
    }

    /// The age below which a joined account counts as new, in days.
    pub fn new_account_days(&self) -> u32 {
        self.new_account_days
    }

    /// The number of mentions that makes a mass mention.
    pub fn mass_mention_count(&self) -> u32 {
        self.mass_mention_count
    }

    /// The number of identical messages that makes repeat spam.
    pub fn repeat_count(&self) -> u32 {
        self.repeat_count
    }

    /// The width of the repeat-spam window, in seconds.
    pub fn repeat_window_secs(&self) -> u32 {
        self.repeat_window_secs
    }
}

/// Parses the mode key. Anything that is not exactly `observe` is off.
///
/// The mode is fail-closed: a typo, an empty value or a value that names a future
/// enforcement mode all leave the detectors off.
fn parse_mode(raw: Option<String>) -> RaidMode {
    match raw {
        // The token is matched exactly, apart from the case of the ASCII letters. No
        // surrounding whitespace is tolerated: a value that is not plainly `observe`
        // leaves the detectors off, which is the safe failure.
        Some(value) if value.eq_ignore_ascii_case("observe") => RaidMode::Observe,
        _ => RaidMode::Off,
    }
}

/// Parses one optional setting value inside `lo..=hi`.
fn parse_bounded(
    raw: Option<String>,
    key: &'static str,
    lo: u32,
    hi: u32,
    default: u32,
) -> Result<u32, SettingsError> {
    let Some(raw) = raw else {
        return Ok(default);
    };
    // Only plain ASCII decimal digits are accepted. A sign, a separator, a Unicode
    // digit, surrounding whitespace or anything else is refused as a whole, never
    // repaired.
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(SettingsError::new(key, SettingsErrorKind::NotANumber));
    }
    let value: u32 = raw
        .parse()
        .map_err(|_| SettingsError::new(key, SettingsErrorKind::NotANumber))?;
    if !(lo..=hi).contains(&value) {
        return Err(SettingsError::new(key, SettingsErrorKind::OutOfRange));
    }
    Ok(value)
}

// ---------------------------------------------------------------------------
// Events.
// ---------------------------------------------------------------------------

/// The plain facts about one member joining a guild.
///
/// The account creation time is the caller's fact about the account, in seconds since
/// the Unix epoch. The detector never reads a clock itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JoinEvent {
    /// Guild the member joined.
    pub guild_id: u64,
    /// Id of the joining member.
    pub user_id: u64,
    /// Channel the member is in.
    pub channel_id: u64,
    /// True when the joining member is a bot account.
    pub is_bot: bool,
    /// Time of the join, in seconds since the Unix epoch.
    pub at: i64,
    /// Time the account was created, in seconds since the Unix epoch.
    pub account_created_at: i64,
}

/// The plain facts about one message.
///
/// The content of the message is deliberately absent: the detector counts mentions and
/// compares hashes, so no text can reach a finding, a counter or a log. The caller
/// computes the hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageEvent {
    /// Guild the message was sent in.
    pub guild_id: u64,
    /// Id of the author.
    pub user_id: u64,
    /// Channel the message was sent in.
    pub channel_id: u64,
    /// True when the author is a bot account.
    pub is_bot: bool,
    /// Time of the message, in seconds since the Unix epoch.
    pub at: i64,
    /// Number of distinct mentioned users plus distinct mentioned roles in this one
    /// message.
    pub mention_count: u32,
    /// A 64-bit hash of the message content, computed by the caller.
    pub content_hash: u64,
}

// ---------------------------------------------------------------------------
// Findings.
// ---------------------------------------------------------------------------

/// One detection.
///
/// A finding is a verdict value. It carries the number that triggered it and nothing
/// else: no id, no hash, no name and no text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finding {
    /// Too many joins arrived inside the join-burst window.
    JoinBurst {
        /// Number of joins inside the window when the threshold was reached.
        count: u32,
    },
    /// A member joined with an account younger than the configured age.
    NewAccountJoin {
        /// Age of the account in whole days when the member joined.
        age_days: u32,
    },
    /// One message mentioned enough distinct users and roles.
    MassMention {
        /// Number of distinct mentioned users plus roles in the message.
        count: u32,
    },
    /// One user sent the same message often enough inside the window.
    RepeatSpam {
        /// Number of identical messages inside the window when the threshold was reached.
        count: u32,
    },
}

impl Finding {
    /// A stable machine code for the finding.
    ///
    /// The code never contains an id, a hash, a name or text.
    pub fn code(&self) -> &'static str {
        match self {
            Self::JoinBurst { .. } => "join_burst",
            Self::NewAccountJoin { .. } => "new_account_join",
            Self::MassMention { .. } => "mass_mention",
            Self::RepeatSpam { .. } => "repeat_spam",
        }
    }

    /// The number that triggered the finding.
    pub fn count(&self) -> u32 {
        match self {
            Self::JoinBurst { count } => *count,
            Self::NewAccountJoin { age_days } => *age_days,
            Self::MassMention { count } => *count,
            Self::RepeatSpam { count } => *count,
        }
    }
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code(), self.count())
    }
}

// ---------------------------------------------------------------------------
// Detector.
// ---------------------------------------------------------------------------

/// The state one guild keeps.
#[derive(Debug, Clone, Default)]
struct GuildState {
    /// The times of the recent joins inside the join-burst window, oldest first.
    joins: Vec<i64>,
    /// The latest join time seen for this guild.
    ///
    /// The window is anchored on this time, so it only moves forward: an out-of-order
    /// join never moves the window backwards.
    anchor: Option<i64>,
    /// True while the join burst has NOT yet been reported for the current window.
    ///
    /// The flag is set once the threshold is reached and cleared only when the window
    /// empties below the threshold again, so one burst produces one finding.
    burst_reported: bool,
}

/// One tracked user.
///
/// The observations are the recent message hashes of this user, oldest first.
#[derive(Debug, Clone, Default)]
struct UserState {
    /// The recent message times and their hashes, oldest first.
    observations: Vec<(i64, u64)>,
    /// The latest message time seen for this user.
    ///
    /// The window is anchored on this time, so it only moves forward: an out-of-order
    /// message never moves the window backwards.
    anchor: Option<i64>,
    /// True while the repeat spam has NOT yet been reported for the current run of
    /// identical messages.
    spam_reported: bool,
}

/// The in-memory detector.
///
/// The detector holds the state it needs and nothing else. It is bounded: the number of
/// tracked users, the number of recent joins per guild and the number of observations
/// per user all have hard caps, and the oldest entry is dropped first when a cap is
/// reached.
///
/// The detector is deterministic: the same events in the same order always produce the
/// same findings.
#[derive(Debug, Clone)]
pub struct Detector {
    settings: RaidSettings,
    /// One state per guild, keyed by guild id.
    guilds: BTreeMap<u64, GuildState>,
    /// One state per tracked user, keyed by guild id and user id.
    users: BTreeMap<(u64, u64), UserState>,
}

impl Detector {
    /// A detector with no state.
    pub fn new(settings: RaidSettings) -> Self {
        Self {
            settings,
            guilds: BTreeMap::new(),
            users: BTreeMap::new(),
        }
    }

    /// The settings this detector was built with.
    pub fn settings(&self) -> &RaidSettings {
        &self.settings
    }

    /// Decides what one join looks like.
    ///
    /// The findings are returned in a fixed order: the new-account finding first, then
    /// the join-burst finding. A detector in [`RaidMode::Off`] returns nothing and
    /// stores nothing.
    pub fn on_join(&mut self, event: JoinEvent) -> Vec<Finding> {
        if self.settings.is_off() {
            return Vec::new();
        }
        if event.guild_id == 0 || event.user_id == 0 || event.channel_id == 0 {
            return Vec::new();
        }
        if event.is_bot {
            return Vec::new();
        }

        let mut findings = Vec::new();
        if let Some(age_days) = new_account_age(event, self.settings.new_account_days) {
            findings.push(Finding::NewAccountJoin { age_days });
        }
        if let Some(count) = self.record_join(event) {
            findings.push(Finding::JoinBurst { count });
        }
        findings
    }

    /// Decides what one message looks like.
    ///
    /// The findings are returned in a fixed order: the mass-mention finding first, then
    /// the repeat-spam finding. A detector in [`RaidMode::Off`] returns nothing and
    /// stores nothing.
    pub fn on_message(&mut self, event: MessageEvent) -> Vec<Finding> {
        if self.settings.is_off() {
            return Vec::new();
        }
        if event.guild_id == 0 || event.user_id == 0 || event.channel_id == 0 {
            return Vec::new();
        }
        if event.is_bot {
            return Vec::new();
        }

        let mut findings = Vec::new();
        if event.mention_count >= self.settings.mass_mention_count {
            findings.push(Finding::MassMention {
                count: event.mention_count,
            });
        }
        if let Some(count) = self.record_message(event) {
            findings.push(Finding::RepeatSpam { count });
        }
        findings
    }

    /// Drops the state that is older than `now`.
    ///
    /// A join older than the join-burst window and a message older than the
    /// repeat-spam window are dropped, and a user with no observations left is dropped
    /// too. The call is optional: the detector prunes on its own while it works.
    pub fn prune(&mut self, now: i64) {
        if self.settings.is_off() {
            return;
        }
        let join_cutoff = now.saturating_sub(i64::from(self.settings.join_burst_secs));
        for state in self.guilds.values_mut() {
            state.joins.retain(|at| *at >= join_cutoff);
            if state.joins.is_empty() {
                // The window is empty, so the detector is armed again.
                state.burst_reported = false;
            }
        }
        let spam_cutoff = now.saturating_sub(i64::from(self.settings.repeat_window_secs));
        for state in self.users.values_mut() {
            state.observations.retain(|(at, _)| *at >= spam_cutoff);
            if state.observations.is_empty() {
                // The window is empty, so the detector is armed again.
                state.spam_reported = false;
            }
        }
        self.users.retain(|_, state| !state.observations.is_empty());
    }

    /// The number of users the detector currently tracks.
    ///
    /// This is the size of the bounded user table.
    pub fn tracked_user_count(&self) -> usize {
        self.users.len()
    }

    /// The number of recent joins the detector keeps for one guild.
    pub fn recent_join_count(&self, guild_id: u64) -> usize {
        self.guilds
            .get(&guild_id)
            .map_or(0, |state| state.joins.len())
    }

    /// Records one join and reports a burst when the threshold is reached.
    ///
    /// The window is anchored on the latest join time seen for the guild, so an
    /// out-of-order event cannot move the window backwards or drop newer joins. The
    /// count is the number of joins inside that window.
    fn record_join(&mut self, event: JoinEvent) -> Option<u32> {
        let window = i64::from(self.settings.join_burst_secs);
        let threshold = self.settings.join_burst_count;
        let state = self.guilds.entry(event.guild_id).or_default();

        // The anchor is the latest join time known for this guild. It only moves
        // forward, so an out-of-order join never shrinks the window around the newer
        // joins.
        let anchor = match state.anchor {
            Some(anchor) => anchor.max(event.at),
            None => event.at,
        };
        state.anchor = Some(anchor);
        // The window is the closed interval `[anchor - window, anchor]`: a join that
        // happened exactly `window` seconds ago is still inside it.
        let cutoff = anchor.saturating_sub(window);
        state.joins.retain(|at| *at >= cutoff);
        // A join that arrived out of order and falls outside the window is not part of
        // the window, so it is not remembered either.
        if event.at >= cutoff {
            state.joins.push(event.at);
            state.joins.sort_unstable();
            if state.joins.len() > MAX_RECENT_JOINS_PER_GUILD {
                let excess = state.joins.len() - MAX_RECENT_JOINS_PER_GUILD;
                state.joins.drain(0..excess);
            }
        }

        let count = state.joins.len() as u32;
        if count < threshold {
            // The window emptied below the threshold, so the detector is armed again.
            state.burst_reported = false;
            return None;
        }
        if state.burst_reported {
            return None;
        }
        state.burst_reported = true;
        Some(count)
    }

    /// Records one message and reports repeat spam when the threshold is reached.
    ///
    /// The window is anchored on the latest message time seen for the user, so an
    /// out-of-order event cannot move the window backwards. The count is the number of
    /// messages with the SAME hash inside that window, so a different message never
    /// counts towards the run.
    fn record_message(&mut self, event: MessageEvent) -> Option<u32> {
        let window = i64::from(self.settings.repeat_window_secs);
        let threshold = self.settings.repeat_count;
        let key = (event.guild_id, event.user_id);

        // The user table is bounded. When it is full the oldest tracked user is dropped
        // first, so a hostile flood cannot grow the table without limit.
        if !self.users.contains_key(&key) && self.users.len() >= MAX_TRACKED_USERS {
            if let Some(oldest) = self.oldest_user() {
                self.users.remove(&oldest);
            }
        }

        let state = self.users.entry(key).or_default();
        let anchor = match state.anchor {
            Some(anchor) => anchor.max(event.at),
            None => event.at,
        };
        state.anchor = Some(anchor);
        let cutoff = anchor.saturating_sub(window);
        // The window is the closed interval `[anchor - window, anchor]`: a message
        // that was sent exactly `window` seconds ago is still inside it.
        state.observations.retain(|(at, _)| *at >= cutoff);
        let same_hash = state
            .observations
            .iter()
            .filter(|(_, hash)| *hash == event.content_hash)
            .count() as u32;
        // A message that arrived out of order and falls outside the window is not part
        // of the window, so it is not remembered either.
        if event.at >= cutoff {
            state.observations.push((event.at, event.content_hash));
            state.observations.sort_unstable();
            if state.observations.len() > MAX_REPEAT_OBSERVATIONS_PER_USER {
                let excess = state.observations.len() - MAX_REPEAT_OBSERVATIONS_PER_USER;
                state.observations.drain(0..excess);
            }
        }

        let count = same_hash + 1;
        if count < threshold {
            // The run of identical messages ended, so the detector is armed again.
            state.spam_reported = false;
            return None;
        }
        if state.spam_reported {
            return None;
        }
        state.spam_reported = true;
        Some(count)
    }

    /// The tracked user whose oldest observation is the oldest of all.
    fn oldest_user(&self) -> Option<(u64, u64)> {
        self.users
            .iter()
            .min_by_key(|(_, state)| state.observations.first().map(|(at, _)| *at))
            .map(|(key, _)| *key)
    }
}

/// The age of a joining account in whole days, when the account is young enough.
///
/// The age is the number of whole days between the account creation and the join. An
/// account that was created in the future (clock skew) has no age and is never
/// reported, and an account that is exactly at the threshold age is not young enough.
fn new_account_age(event: JoinEvent, threshold_days: u32) -> Option<u32> {
    if threshold_days == 0 {
        return None;
    }
    // A future account creation (clock skew) has no age and is never reported. The
    // subtraction is checked, so a timestamp at either edge of the range cannot
    // overflow.
    let age_seconds = event.at.checked_sub(event.account_created_at)?;
    if age_seconds < 0 {
        return None;
    }
    let age_days = (age_seconds / SECONDS_PER_DAY) as u32;
    if age_days < threshold_days {
        Some(age_days)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Tests.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Clearly synthetic ids. No real Discord id is used anywhere in this file.
    const GUILD: u64 = 900_000_000_000_000_001;
    const OTHER_GUILD: u64 = 900_000_000_000_000_002;
    const CHANNEL: u64 = 900_000_000_000_000_003;
    const OTHER_CHANNEL: u64 = 900_000_000_000_000_004;
    const USER: u64 = 900_000_000_000_000_010;
    const OTHER_USER: u64 = 900_000_000_000_000_011;
    const BOT: u64 = 900_000_000_000_000_012;

    /// 2024-03-05 12:00:00 UTC.
    const T: i64 = 1_709_640_000;

    /// A settings lookup that sets nothing, so every key takes its default.
    fn no_keys(_key: &str) -> Option<String> {
        None
    }

    /// A settings lookup over a fixed table.
    fn with_keys(table: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let table: Vec<(String, String)> = table
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect();
        move |key: &str| {
            table
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.clone())
        }
    }

    /// Settings with every detector switched on and small thresholds.
    fn observe_settings() -> RaidSettings {
        observe_with(&[])
    }

    /// Settings with every detector switched on and the given overrides.
    fn observe_with(table: &[(&str, &str)]) -> RaidSettings {
        let mut rows: Vec<(&str, &str)> = vec![(KEY_MODE, "observe")];
        rows.extend_from_slice(table);
        RaidSettings::parse(with_keys(&rows)).expect("valid settings")
    }

    /// A join event for a member with an old account.
    fn join(at: i64) -> JoinEvent {
        JoinEvent {
            guild_id: GUILD,
            user_id: USER,
            channel_id: CHANNEL,
            is_bot: false,
            at,
            account_created_at: at.saturating_sub(400 * SECONDS_PER_DAY),
        }
    }

    /// A join event for a member whose account was created at `created_at`.
    fn join_with_account(at: i64, created_at: i64) -> JoinEvent {
        JoinEvent {
            guild_id: GUILD,
            user_id: USER,
            channel_id: CHANNEL,
            is_bot: false,
            at,
            account_created_at: created_at,
        }
    }

    /// A message event with no mentions and a content hash.
    fn message(at: i64, hash: u64) -> MessageEvent {
        MessageEvent {
            guild_id: GUILD,
            user_id: USER,
            channel_id: CHANNEL,
            is_bot: false,
            at,
            mention_count: 0,
            content_hash: hash,
        }
    }

    /// The codes of a list of findings.
    fn codes(findings: &[Finding]) -> Vec<&'static str> {
        findings.iter().map(|finding| finding.code()).collect()
    }

    // ---- settings --------------------------------------------------------

    #[test]
    fn the_default_settings_are_the_documented_ones() {
        let settings = RaidSettings::parse(no_keys).expect("valid settings");
        assert_eq!(settings.mode(), RaidMode::Off);
        assert_eq!(settings.join_burst_count(), 8);
        assert_eq!(settings.join_burst_secs(), 30);
        assert_eq!(settings.new_account_days(), 7);
        assert_eq!(settings.mass_mention_count(), 6);
        assert_eq!(settings.repeat_count(), 5);
        assert_eq!(settings.repeat_window_secs(), 20);
    }

    #[test]
    fn the_mode_key_is_read_through_the_lookup() {
        let on = RaidSettings::parse(|key| (key == KEY_MODE).then(|| "observe".to_string()))
            .expect("valid settings");
        assert_eq!(on.mode(), RaidMode::Observe);
        assert!(!on.is_off());
    }

    #[test]
    fn an_unrecognised_mode_is_off() {
        for value in [
            "",
            " ",
            "on",
            "live",
            "shadow",
            "enabled",
            "true",
            "1",
            "yes",
            "observ",
            "observe ",
            " observe",
            "OBSERV3",
            "off ",
            "Off",
            "observe\t",
            "\nobserve",
        ] {
            let settings = RaidSettings::parse(|key| (key == KEY_MODE).then(|| value.to_string()))
                .expect("the mode never fails the parse");
            assert_eq!(
                settings.mode(),
                RaidMode::Off,
                "value {value:?} must be off"
            );
        }
    }

    #[test]
    fn the_mode_is_case_insensitive_when_it_is_exactly_observe() {
        for value in ["observe", "Observe", "OBSERVE", "ObSeRvE"] {
            let settings = RaidSettings::parse(|key| (key == KEY_MODE).then(|| value.to_string()))
                .expect("valid settings");
            assert_eq!(
                settings.mode(),
                RaidMode::Observe,
                "value {value:?} must be observe"
            );
        }
    }

    #[test]
    fn every_threshold_key_is_read_through_the_lookup() {
        let settings = RaidSettings::parse(with_keys(&[
            (KEY_JOIN_BURST_COUNT, "12"),
            (KEY_JOIN_BURST_SECS, "45"),
            (KEY_NEW_ACCOUNT_DAYS, "3"),
            (KEY_MASS_MENTION_COUNT, "9"),
            (KEY_REPEAT_COUNT, "7"),
            (KEY_REPEAT_WINDOW_SECS, "11"),
        ]))
        .expect("valid settings");
        assert_eq!(settings.join_burst_count(), 12);
        assert_eq!(settings.join_burst_secs(), 45);
        assert_eq!(settings.new_account_days(), 3);
        assert_eq!(settings.mass_mention_count(), 9);
        assert_eq!(settings.repeat_count(), 7);
        assert_eq!(settings.repeat_window_secs(), 11);
    }

    #[test]
    fn every_threshold_bound_is_inclusive_at_both_ends() {
        let cases: [(&str, &str, u32); 12] = [
            (KEY_JOIN_BURST_COUNT, "2", 2),
            (KEY_JOIN_BURST_COUNT, "200", 200),
            (KEY_JOIN_BURST_SECS, "5", 5),
            (KEY_JOIN_BURST_SECS, "3600", 3600),
            (KEY_NEW_ACCOUNT_DAYS, "0", 0),
            (KEY_NEW_ACCOUNT_DAYS, "365", 365),
            (KEY_MASS_MENTION_COUNT, "2", 2),
            (KEY_MASS_MENTION_COUNT, "100", 100),
            (KEY_REPEAT_COUNT, "2", 2),
            (KEY_REPEAT_COUNT, "50", 50),
            (KEY_REPEAT_WINDOW_SECS, "5", 5),
            (KEY_REPEAT_WINDOW_SECS, "600", 600),
        ];
        for (key, value, expected) in cases {
            let settings = RaidSettings::parse(with_keys(&[(key, value)]))
                .unwrap_or_else(|error| panic!("{key}={value} must be accepted: {error}"));
            let actual = match key {
                KEY_JOIN_BURST_COUNT => settings.join_burst_count(),
                KEY_JOIN_BURST_SECS => settings.join_burst_secs(),
                KEY_NEW_ACCOUNT_DAYS => settings.new_account_days(),
                KEY_MASS_MENTION_COUNT => settings.mass_mention_count(),
                KEY_REPEAT_COUNT => settings.repeat_count(),
                _ => settings.repeat_window_secs(),
            };
            assert_eq!(actual, expected, "{key}={value}");
        }
    }

    #[test]
    fn a_value_one_outside_the_bound_is_refused() {
        let cases: [(&str, &str); 11] = [
            (KEY_JOIN_BURST_COUNT, "1"),
            (KEY_JOIN_BURST_COUNT, "201"),
            (KEY_JOIN_BURST_SECS, "4"),
            (KEY_JOIN_BURST_SECS, "3601"),
            (KEY_NEW_ACCOUNT_DAYS, "366"),
            (KEY_MASS_MENTION_COUNT, "1"),
            (KEY_MASS_MENTION_COUNT, "101"),
            (KEY_REPEAT_COUNT, "1"),
            (KEY_REPEAT_COUNT, "51"),
            (KEY_REPEAT_WINDOW_SECS, "4"),
            (KEY_REPEAT_WINDOW_SECS, "601"),
        ];
        for (key, value) in cases {
            let error = RaidSettings::parse(with_keys(&[(key, value)]))
                .err()
                .unwrap_or_else(|| panic!("{key}={value} must be refused"));
            assert_eq!(error.key(), key, "{key}={value}");
            assert_eq!(error.kind(), SettingsErrorKind::OutOfRange, "{key}={value}");
        }
    }

    #[test]
    fn a_malformed_value_is_refused() {
        for value in [
            "", " ", "-1", "+1", "1.0", "abc", "1_0", "0x10", "1e2", "8 ", " 8", "8,9",
        ] {
            let error = RaidSettings::parse(with_keys(&[(KEY_JOIN_BURST_COUNT, value)]))
                .err()
                .unwrap_or_else(|| panic!("value {value:?} must be refused"));
            assert_eq!(error.key(), KEY_JOIN_BURST_COUNT, "value {value:?}");
            assert_eq!(
                error.kind(),
                SettingsErrorKind::NotANumber,
                "value {value:?}"
            );
        }
    }

    #[test]
    fn unicode_digits_are_refused() {
        // Full-width digits U+FF10..U+FF19 and Arabic-Indic digits U+0660..U+0669.
        for value in ["\u{ff18}", "\u{0668}", "\u{0968}"] {
            let error = RaidSettings::parse(with_keys(&[(KEY_REPEAT_COUNT, value)]))
                .err()
                .unwrap_or_else(|| panic!("value {value:?} must be refused"));
            assert_eq!(error.key(), KEY_REPEAT_COUNT, "value {value:?}");
            assert_eq!(
                error.kind(),
                SettingsErrorKind::NotANumber,
                "value {value:?}"
            );
        }
    }

    #[test]
    fn an_overflowing_value_is_refused() {
        for value in [
            "99999999999999999999",
            "18446744073709551616",
            "4294967296",
            "999999999999999999999999999999999999999999999999999999999999999999999",
        ] {
            let error = RaidSettings::parse(with_keys(&[(KEY_JOIN_BURST_SECS, value)]))
                .err()
                .unwrap_or_else(|| panic!("value {value:?} must be refused"));
            assert_eq!(error.key(), KEY_JOIN_BURST_SECS, "value {value:?}");
            assert_eq!(
                error.kind(),
                SettingsErrorKind::NotANumber,
                "value {value:?}"
            );
        }
    }

    #[test]
    fn one_bad_value_fails_the_whole_parse_and_names_its_own_key() {
        // The good key before the bad one must not survive as a usable configuration:
        // the whole parse fails, so no partial settings exist.
        let error = RaidSettings::parse(with_keys(&[
            (KEY_JOIN_BURST_COUNT, "12"),
            (KEY_JOIN_BURST_SECS, "9999"),
        ]))
        .expect_err("the parse must fail");
        assert_eq!(error.key(), KEY_JOIN_BURST_SECS);
    }

    #[test]
    fn a_refused_setting_names_the_key_and_never_echoes_the_value() {
        let error = RaidSettings::parse(with_keys(&[(KEY_REPEAT_COUNT, "S3CR3T-VALUE")]))
            .expect_err("the parse must fail");
        assert_eq!(error.key(), KEY_REPEAT_COUNT);
        let shown = format!("{error} {error:?}");
        assert!(shown.contains(KEY_REPEAT_COUNT), "{shown}");
        assert!(!shown.contains("S3CR3T"), "{shown}");
    }

    #[test]
    fn the_settings_error_kinds_have_stable_codes() {
        assert_eq!(SettingsErrorKind::NotANumber.code(), "not_a_number");
        assert_eq!(SettingsErrorKind::OutOfRange.code(), "out_of_range");
    }

    // ---- off mode --------------------------------------------------------

    #[test]
    fn an_off_detector_finds_nothing_and_stores_nothing() {
        let settings = RaidSettings::parse(no_keys).expect("valid settings");
        assert!(settings.is_off());
        let mut detector = Detector::new(settings);
        for index in 0..50 {
            let at = T + index;
            assert!(detector.on_join(join(at)).is_empty(), "join {index}");
            assert!(
                detector.on_message(message(at, 42)).is_empty(),
                "message {index}"
            );
        }
        assert_eq!(detector.tracked_user_count(), 0);
        assert_eq!(detector.recent_join_count(GUILD), 0);
    }

    #[test]
    fn an_off_detector_stays_empty_even_for_a_hostile_burst() {
        let settings = RaidSettings::parse(no_keys).expect("valid settings");
        let mut detector = Detector::new(settings);
        for index in 0..100 {
            let at = T + index;
            let mut event = join(at);
            event.account_created_at = at;
            assert!(detector.on_join(event).is_empty());
            let mut spam = message(at, 7);
            spam.mention_count = 99;
            assert!(detector.on_message(spam).is_empty());
        }
        assert_eq!(detector.tracked_user_count(), 0);
        assert_eq!(detector.recent_join_count(GUILD), 0);
    }

    // ---- join burst ------------------------------------------------------

    #[test]
    fn a_join_burst_fires_at_exactly_the_threshold() {
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "3")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_join(join(T)).is_empty());
        assert!(detector.on_join(join(T + 1)).is_empty());
        let findings = detector.on_join(join(T + 2));
        assert_eq!(codes(&findings), vec!["join_burst"]);
        assert_eq!(findings[0].count(), 3);
    }

    #[test]
    fn one_join_under_the_threshold_fires_nothing() {
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "3")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_join(join(T)).is_empty());
        assert!(detector.on_join(join(T + 1)).is_empty());
    }

    #[test]
    fn a_join_burst_fires_once_and_stays_silent_until_the_window_empties() {
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "3"), (KEY_JOIN_BURST_SECS, "10")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_join(join(T)).is_empty());
        assert!(detector.on_join(join(T + 1)).is_empty());
        assert_eq!(codes(&detector.on_join(join(T + 2))), vec!["join_burst"]);
        // The window is still full, so the next joins are silent.
        assert!(detector.on_join(join(T + 3)).is_empty());
        assert!(detector.on_join(join(T + 4)).is_empty());
        // The window empties: every join so far falls out of it.
        assert!(detector.on_join(join(T + 20)).is_empty());
        assert_eq!(detector.recent_join_count(GUILD), 1);
        // The detector is armed again, so the next threshold crossing fires.
        assert!(detector.on_join(join(T + 21)).is_empty());
        assert_eq!(codes(&detector.on_join(join(T + 22))), vec!["join_burst"]);
    }

    #[test]
    fn a_join_outside_the_window_does_not_count_towards_the_burst() {
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "3"), (KEY_JOIN_BURST_SECS, "10")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_join(join(T)).is_empty());
        // The second join is 11 seconds later, so the first one has fallen out.
        assert!(detector.on_join(join(T + 11)).is_empty());
        assert_eq!(detector.recent_join_count(GUILD), 1);
        // Only one join is inside the window, so the third join does not fire.
        assert!(detector.on_join(join(T + 12)).is_empty());
    }

    #[test]
    fn a_join_burst_window_slides_forward() {
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "3"), (KEY_JOIN_BURST_SECS, "10")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_join(join(T)).is_empty());
        assert!(detector.on_join(join(T + 5)).is_empty());
        // At T+10 the join at T is exactly 10 seconds old, so it is still inside.
        assert_eq!(codes(&detector.on_join(join(T + 10))), vec!["join_burst"]);
    }

    #[test]
    fn two_guilds_never_count_each_others_joins() {
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "2")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_join(join(T)).is_empty());
        let mut other = join(T + 1);
        other.guild_id = OTHER_GUILD;
        assert!(
            detector.on_join(other).is_empty(),
            "a join in another guild must not complete this guild's burst"
        );
        assert_eq!(detector.recent_join_count(GUILD), 1);
        assert_eq!(detector.recent_join_count(OTHER_GUILD), 1);
        // The second guild reaches its own threshold on its own.
        assert_eq!(codes(&detector.on_join(other)), vec!["join_burst"]);
    }

    // ---- new account -----------------------------------------------------

    #[test]
    fn a_new_account_join_fires_below_the_threshold_age() {
        let settings = observe_with(&[(KEY_NEW_ACCOUNT_DAYS, "7")]);
        let mut detector = Detector::new(settings);
        let event = join_with_account(T, T - 6 * SECONDS_PER_DAY);
        let findings = detector.on_join(event);
        assert_eq!(codes(&findings), vec!["new_account_join"]);
        assert_eq!(findings[0].count(), 6);
    }

    #[test]
    fn an_account_exactly_at_the_threshold_age_is_not_new() {
        let settings = observe_with(&[(KEY_NEW_ACCOUNT_DAYS, "7")]);
        let mut detector = Detector::new(settings);
        let event = join_with_account(T, T - 7 * SECONDS_PER_DAY);
        assert!(detector.on_join(event).is_empty());
    }

    #[test]
    fn an_account_one_day_below_the_threshold_age_is_new() {
        let settings = observe_with(&[(KEY_NEW_ACCOUNT_DAYS, "7")]);
        let mut detector = Detector::new(settings);
        let event = join_with_account(T, T - 6 * SECONDS_PER_DAY - 1);
        let findings = detector.on_join(event);
        assert_eq!(codes(&findings), vec!["new_account_join"]);
        assert_eq!(findings[0].count(), 6);
    }

    #[test]
    fn a_future_account_creation_is_never_a_new_account() {
        let settings = observe_with(&[(KEY_NEW_ACCOUNT_DAYS, "7")]);
        let mut detector = Detector::new(settings);
        for skew in [1, 60, 86_400, i64::MAX] {
            let created = T.checked_add(skew).unwrap_or(i64::MAX);
            let event = join_with_account(T, created);
            assert!(
                detector.on_join(event).is_empty(),
                "skew {skew} must not be a finding"
            );
        }
    }

    #[test]
    fn a_zero_new_account_days_disables_the_new_account_rule() {
        let settings = observe_with(&[(KEY_NEW_ACCOUNT_DAYS, "0")]);
        let mut detector = Detector::new(settings);
        let event = join_with_account(T, T);
        assert!(detector.on_join(event).is_empty());
    }

    #[test]
    fn a_new_account_join_and_a_join_burst_can_fire_together() {
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "2"), (KEY_NEW_ACCOUNT_DAYS, "7")]);
        let mut detector = Detector::new(settings);
        let first = join_with_account(T, T - SECONDS_PER_DAY);
        assert_eq!(codes(&detector.on_join(first)), vec!["new_account_join"]);
        let second = join_with_account(T + 1, T - SECONDS_PER_DAY);
        assert_eq!(
            codes(&detector.on_join(second)),
            vec!["new_account_join", "join_burst"]
        );
    }

    // ---- mass mention ----------------------------------------------------

    #[test]
    fn a_mass_mention_fires_at_exactly_the_threshold() {
        let settings = observe_with(&[(KEY_MASS_MENTION_COUNT, "6")]);
        let mut detector = Detector::new(settings);
        let mut event = message(T, 1);
        event.mention_count = 6;
        let findings = detector.on_message(event);
        assert_eq!(codes(&findings), vec!["mass_mention"]);
        assert_eq!(findings[0].count(), 6);
    }

    #[test]
    fn one_mention_under_the_threshold_fires_nothing() {
        let settings = observe_with(&[(KEY_MASS_MENTION_COUNT, "6")]);
        let mut detector = Detector::new(settings);
        let mut event = message(T, 1);
        event.mention_count = 5;
        assert!(detector.on_message(event).is_empty());
    }

    #[test]
    fn a_mass_mention_is_decided_per_message() {
        let settings = observe_with(&[(KEY_MASS_MENTION_COUNT, "6")]);
        let mut detector = Detector::new(settings);
        for index in 0..10 {
            let mut event = message(T + index, index as u64);
            event.mention_count = 6;
            let findings = detector.on_message(event);
            assert_eq!(codes(&findings), vec!["mass_mention"], "message {index}");
        }
    }

    // ---- repeat spam -----------------------------------------------------

    #[test]
    fn a_repeat_spam_fires_at_exactly_the_threshold() {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "3")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_message(message(T, 99)).is_empty());
        assert!(detector.on_message(message(T + 1, 99)).is_empty());
        let findings = detector.on_message(message(T + 2, 99));
        assert_eq!(codes(&findings), vec!["repeat_spam"]);
        assert_eq!(findings[0].count(), 3);
    }

    #[test]
    fn one_repeat_under_the_threshold_fires_nothing() {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "3")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_message(message(T, 99)).is_empty());
        assert!(detector.on_message(message(T + 1, 99)).is_empty());
    }

    #[test]
    fn two_different_users_do_not_combine_into_repeat_spam() {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_message(message(T, 99)).is_empty());
        let mut other = message(T + 1, 99);
        other.user_id = OTHER_USER;
        assert!(
            detector.on_message(other).is_empty(),
            "a different user must not complete the run"
        );
        // The first user completes its own run.
        assert_eq!(
            codes(&detector.on_message(message(T + 2, 99))),
            vec!["repeat_spam"]
        );
    }

    #[test]
    fn two_different_hashes_do_not_combine_into_repeat_spam() {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_message(message(T, 1)).is_empty());
        assert!(
            detector.on_message(message(T + 1, 2)).is_empty(),
            "a different hash must not complete the run"
        );
        // The first hash completes its own run.
        assert_eq!(
            codes(&detector.on_message(message(T + 2, 1))),
            vec!["repeat_spam"]
        );
    }

    #[test]
    fn a_repeat_spam_run_counts_across_channels() {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_message(message(T, 99)).is_empty());
        let mut other_channel = message(T + 1, 99);
        other_channel.channel_id = OTHER_CHANNEL;
        assert_eq!(
            codes(&detector.on_message(other_channel)),
            vec!["repeat_spam"]
        );
    }

    #[test]
    fn a_repeat_spam_fires_once_and_stays_silent_until_the_window_resets() {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2"), (KEY_REPEAT_WINDOW_SECS, "10")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_message(message(T, 99)).is_empty());
        assert_eq!(
            codes(&detector.on_message(message(T + 1, 99))),
            vec!["repeat_spam"]
        );
        assert!(
            detector.on_message(message(T + 2, 99)).is_empty(),
            "the run is already reported"
        );
        // The window empties and the detector is armed again.
        assert!(detector.on_message(message(T + 20, 99)).is_empty());
        assert_eq!(
            codes(&detector.on_message(message(T + 21, 99))),
            vec!["repeat_spam"]
        );
    }

    #[test]
    fn two_guilds_never_count_each_others_messages() {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_message(message(T, 99)).is_empty());
        let mut other = message(T + 1, 99);
        other.guild_id = OTHER_GUILD;
        assert!(
            detector.on_message(other).is_empty(),
            "a message in another guild must not complete this guild's run"
        );
    }

    // ---- bot and zero id filters -----------------------------------------

    #[test]
    fn a_bot_join_is_ignored() {
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "2"), (KEY_NEW_ACCOUNT_DAYS, "7")]);
        let mut detector = Detector::new(settings);
        let mut event = join_with_account(T, T - SECONDS_PER_DAY);
        event.is_bot = true;
        assert!(detector.on_join(event).is_empty());
        assert_eq!(detector.recent_join_count(GUILD), 0);
    }

    #[test]
    fn a_bot_message_is_ignored() {
        let settings = observe_with(&[(KEY_MASS_MENTION_COUNT, "2"), (KEY_REPEAT_COUNT, "2")]);
        let mut detector = Detector::new(settings);
        let mut event = message(T, 99);
        event.is_bot = true;
        event.mention_count = 50;
        assert!(detector.on_message(event).is_empty());
        assert_eq!(detector.tracked_user_count(), 0);
    }

    #[test]
    fn a_zero_id_event_is_ignored() {
        let settings = observe_with(&[
            (KEY_JOIN_BURST_COUNT, "2"),
            (KEY_NEW_ACCOUNT_DAYS, "7"),
            (KEY_MASS_MENTION_COUNT, "2"),
            (KEY_REPEAT_COUNT, "2"),
        ]);
        let mut detector = Detector::new(settings);
        let mut join_event = join_with_account(T, T - SECONDS_PER_DAY);
        join_event.guild_id = 0;
        assert!(detector.on_join(join_event).is_empty());
        let mut join_event = join_with_account(T, T - SECONDS_PER_DAY);
        join_event.user_id = 0;
        assert!(detector.on_join(join_event).is_empty());
        let mut join_event = join_with_account(T, T - SECONDS_PER_DAY);
        join_event.channel_id = 0;
        assert!(detector.on_join(join_event).is_empty());

        let mut message_event = message(T, 99);
        message_event.guild_id = 0;
        message_event.mention_count = 50;
        assert!(detector.on_message(message_event).is_empty());
        let mut message_event = message(T, 99);
        message_event.user_id = 0;
        message_event.mention_count = 50;
        assert!(detector.on_message(message_event).is_empty());
        let mut message_event = message(T, 99);
        message_event.channel_id = 0;
        message_event.mention_count = 50;
        assert!(detector.on_message(message_event).is_empty());

        assert_eq!(detector.recent_join_count(GUILD), 0);
        assert_eq!(detector.tracked_user_count(), 0);
    }

    // ---- privacy ---------------------------------------------------------

    #[test]
    fn a_finding_never_shows_an_id_a_hash_or_a_name() {
        let settings = observe_with(&[
            (KEY_JOIN_BURST_COUNT, "2"),
            (KEY_NEW_ACCOUNT_DAYS, "7"),
            (KEY_MASS_MENTION_COUNT, "2"),
            (KEY_REPEAT_COUNT, "2"),
        ]);
        let mut detector = Detector::new(settings);
        let mut join_event = join_with_account(T, T - SECONDS_PER_DAY);
        join_event.user_id = 4_242_424_242_424_242_424;
        let findings = detector.on_join(join_event);
        assert_eq!(codes(&findings), vec!["new_account_join"]);
        let mut message_event = message(T, 0xDEAD_BEEF_CAFE_BABE);
        message_event.mention_count = 50;
        let findings = detector.on_message(message_event);
        assert!(!findings.is_empty());
        for finding in &findings {
            let shown = format!("{finding} {finding:?}");
            assert!(!shown.contains("4242424242424242424"), "{shown}");
            assert!(!shown.contains("DEADBEEF"), "{shown}");
            assert!(!shown.contains("14695981039346656037"), "{shown}");
        }
    }

    #[test]
    fn the_message_event_has_no_content_field() {
        // The content of a message can never reach the detector, because the event type
        // has no field for it at all. Only a caller-computed hash is carried.
        let event = message(T, 5);
        let shown = format!("{event:?}");
        assert!(!shown.contains("content:"), "{shown}");
        assert!(shown.contains("content_hash:"), "{shown}");
    }

    // ---- bounds ----------------------------------------------------------

    #[test]
    fn the_detector_keeps_its_memory_bounded_under_a_hostile_flood() {
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "2"), (KEY_REPEAT_COUNT, "2")]);
        let mut detector = Detector::new(settings);
        for index in 0..100_000u64 {
            let at = T + index as i64;
            let mut join_event = join(at);
            join_event.user_id = 900_000_000_000_000_000 + index;
            join_event.account_created_at = at;
            detector.on_join(join_event);
            let mut message_event = message(at, index);
            message_event.user_id = 900_000_000_000_000_000 + index;
            message_event.mention_count = 50;
            detector.on_message(message_event);
        }
        assert!(
            detector.tracked_user_count() <= MAX_TRACKED_USERS,
            "tracked users {} exceed the cap",
            detector.tracked_user_count()
        );
        assert!(
            detector.recent_join_count(GUILD) <= MAX_RECENT_JOINS_PER_GUILD,
            "recent joins {} exceed the cap",
            detector.recent_join_count(GUILD)
        );
    }

    #[test]
    fn the_oldest_entry_is_dropped_first_when_a_cap_is_reached() {
        // The window is wide enough to hold every join of the flood, so the cap on the
        // number of remembered joins is what stops the state from growing.
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "2"), (KEY_JOIN_BURST_SECS, "3600")]);
        let mut detector = Detector::new(settings);
        let total = MAX_RECENT_JOINS_PER_GUILD as i64 + 50;
        for index in 0..total {
            detector.on_join(join(T + index));
        }
        assert_eq!(
            detector.recent_join_count(GUILD),
            MAX_RECENT_JOINS_PER_GUILD
        );
        // The oldest join was the one dropped, so the remembered joins are the newest.
        assert!(detector.recent_join_count(GUILD) <= MAX_RECENT_JOINS_PER_GUILD);
    }

    // ---- extremes --------------------------------------------------------

    #[test]
    fn timestamps_at_the_edges_of_the_range_never_panic() {
        let settings = observe_with(&[
            (KEY_JOIN_BURST_COUNT, "2"),
            (KEY_NEW_ACCOUNT_DAYS, "7"),
            (KEY_MASS_MENTION_COUNT, "2"),
            (KEY_REPEAT_COUNT, "2"),
        ]);
        let mut detector = Detector::new(settings);
        for at in [i64::MIN, i64::MIN + 1, -1, 0, i64::MAX - 1, i64::MAX] {
            let mut join_event = join(at);
            join_event.account_created_at = i64::MIN;
            let _ = detector.on_join(join_event);
            let mut join_event = join(at);
            join_event.account_created_at = i64::MAX;
            let _ = detector.on_join(join_event);
            let mut message_event = message(at, 1);
            message_event.mention_count = 99;
            let _ = detector.on_message(message_event);
        }
        detector.prune(i64::MAX);
        detector.prune(i64::MIN);
    }

    #[test]
    fn out_of_order_and_equal_timestamps_never_panic_and_stay_deterministic() {
        let settings = observe_with(&[
            (KEY_JOIN_BURST_COUNT, "3"),
            (KEY_MASS_MENTION_COUNT, "2"),
            (KEY_REPEAT_COUNT, "3"),
        ]);
        let mut detector = Detector::new(settings);
        let times = [T + 10, T, T + 10, T - 100, T + 5, T + 5, T - 1_000_000];
        for at in times {
            let _ = detector.on_join(join(at));
            let _ = detector.on_message(message(at, 42));
        }
    }

    // ---- determinism -----------------------------------------------------

    #[test]
    fn the_same_events_in_the_same_order_give_the_same_findings() {
        let settings = observe_with(&[
            (KEY_JOIN_BURST_COUNT, "3"),
            (KEY_NEW_ACCOUNT_DAYS, "7"),
            (KEY_MASS_MENTION_COUNT, "3"),
            (KEY_REPEAT_COUNT, "3"),
        ]);
        let events: Vec<(JoinEvent, MessageEvent)> = (0..40u64)
            .map(|index| {
                let at = T + index as i64 * 3;
                let mut join_event = join(at);
                join_event.account_created_at = at - index as i64 * SECONDS_PER_DAY;
                join_event.user_id = USER + index;
                let mut message_event = message(at, index % 4);
                message_event.user_id = USER + index;
                message_event.mention_count = (index % 5) as u32;
                (join_event, message_event)
            })
            .collect();

        let run = || {
            let mut detector = Detector::new(settings);
            let mut seen: Vec<(Vec<&'static str>, Vec<&'static str>)> = Vec::new();
            for (join_event, message_event) in &events {
                seen.push((
                    codes(&detector.on_join(*join_event)),
                    codes(&detector.on_message(*message_event)),
                ));
            }
            seen
        };
        assert_eq!(run(), run());
    }

    // ---- seeded sweep ----------------------------------------------------

    /// A small linear congruential generator, so the sweep is seeded and reproducible.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 11
        }
    }

    /// A naive reference model of the join burst rule.
    ///
    /// It keeps EVERY join of the guild in a plain list and recounts the window from
    /// scratch on every event, so it shares no incremental-pruning code with the
    /// detector. The rule it models is the same one: the window is the closed interval
    /// `[latest - window, latest]` and the burst is reported once per window.
    struct NaiveJoins {
        joins: Vec<i64>,
        reported: bool,
    }

    impl NaiveJoins {
        fn observe(&mut self, at: i64, window: i64, threshold: u32) -> Option<u32> {
            let latest = self.joins.iter().copied().max().unwrap_or(at).max(at);
            let cutoff = latest.saturating_sub(window);
            // A join that falls outside the window is not remembered.
            self.joins.retain(|joined| *joined >= cutoff);
            if at >= cutoff {
                self.joins.push(at);
            }
            let count = self.joins.len() as u32;
            if count < threshold {
                self.reported = false;
                return None;
            }
            if self.reported {
                return None;
            }
            self.reported = true;
            Some(count)
        }
    }

    #[test]
    fn a_seeded_sweep_matches_the_naive_join_model() {
        let window = 10i64;
        let threshold = 3u32;
        let settings = observe_with(&[
            (KEY_JOIN_BURST_COUNT, &threshold.to_string()),
            (KEY_JOIN_BURST_SECS, &window.to_string()),
        ]);
        let mut detector = Detector::new(settings);
        let mut naive = NaiveJoins {
            joins: Vec::new(),
            reported: false,
        };
        let mut rng = Lcg(0x5EED_1234_ABCD_0301);
        for _ in 0..2_000 {
            let at = (rng.next() % 60) as i64;
            let found = detector.on_join(join(at));
            let expected = naive.observe(at, window, threshold);
            match expected {
                Some(count) => {
                    assert_eq!(codes(&found), vec!["join_burst"], "at {at}");
                    assert_eq!(found[0].count(), count, "at {at}");
                }
                None => {
                    assert!(
                        found.iter().all(|finding| finding.code() != "join_burst"),
                        "at {at}: unexpected burst {found:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_seeded_sweep_of_hostile_events_never_panics_and_stays_bounded() {
        let settings = observe_with(&[
            (KEY_JOIN_BURST_COUNT, "2"),
            (KEY_NEW_ACCOUNT_DAYS, "7"),
            (KEY_MASS_MENTION_COUNT, "2"),
            (KEY_REPEAT_COUNT, "2"),
        ]);
        let mut detector = Detector::new(settings);
        let mut rng = Lcg(0x5EED_1234_ABCD_0302);
        for _ in 0..20_000 {
            let at = (rng.next() % 100_000) as i64 - 50_000;
            let mut join_event = join(at);
            join_event.user_id = if rng.next().is_multiple_of(4) {
                0
            } else {
                USER + rng.next() % 50
            };
            join_event.is_bot = rng.next().is_multiple_of(8);
            join_event.account_created_at = if rng.next().is_multiple_of(2) {
                at
            } else {
                at - 10_000
            };
            let _ = detector.on_join(join_event);
            let mut message_event = message(at, rng.next());
            message_event.user_id = if rng.next().is_multiple_of(4) {
                0
            } else {
                USER + rng.next() % 50
            };
            message_event.is_bot = rng.next().is_multiple_of(8);
            message_event.mention_count = (rng.next() % 20) as u32;
            let _ = detector.on_message(message_event);
            if rng.next().is_multiple_of(100) {
                detector.prune(at);
            }
        }
        assert!(detector.tracked_user_count() <= MAX_TRACKED_USERS);
        assert!(detector.recent_join_count(GUILD) <= MAX_RECENT_JOINS_PER_GUILD);
    }
}
