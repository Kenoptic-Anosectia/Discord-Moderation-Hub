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
//! * The `Debug` of the detector and of the two event types is REDACTED: it prints
//!   the shape of the value and never an id, a hash or a timestamp.
//!
//! Time is injected twice over. Every event carries the second it happened at, and
//! [`Detector::prune`] carries the caller's clock. The window of a rule is anchored
//! on the event that is being decided, never on the newest event the detector has
//! seen, so an event with a wrong timestamp can neither complete a rule nor destroy
//! the state that came before it.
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

/// Largest number of guilds the detector tracks at the same time.
///
/// The guild table is a per-guild state table, so it needs a cap of its own: a
/// hostile stream that carries a different guild id on every event must not grow it
/// without limit. When the cap is reached, the oldest guild is dropped first.
pub const MAX_TRACKED_GUILDS: usize = 256;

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
/// The mode is fail-closed: only `shadow` is recognised and anything else, including
/// an unset key, is [`RaidMode::Off`]. The token is the one the consolidation plan
/// gives every feature.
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
            Self::Observe => "shadow",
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

/// Parses the mode key. Anything that is not `shadow` is off.
///
/// The mode is fail-closed: a typo, an empty value or a value that names a future
/// enforcement mode all leave the detectors off.
///
/// The consolidation plan wins over this card's wording, because the card says THE
/// DOCS WIN. PLAN.md:141 says every feature reads `<FEATURE>_MODE=off|shadow|live`
/// and that "any other value means off", and PLAN.md:83 says M02 "accepts only
/// `off|shadow` until X02". The AM2 slice repeats it: "RAID_MODE=live rejected
/// (only off|shadow)". So `shadow` is the one token that turns the detectors on and
/// every other value, `observe` included, leaves them off.
fn parse_mode(raw: Option<String>) -> RaidMode {
    match raw {
        // The token is matched exactly, apart from the case of the ASCII letters. No
        // surrounding whitespace is tolerated: a value that is not plainly `shadow`
        // leaves the detectors off, which is the safe failure.
        Some(value) if value.eq_ignore_ascii_case("shadow") => RaidMode::Observe,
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
#[derive(Clone, Copy, PartialEq, Eq)]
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

/// A redacted Debug for the join event.
///
/// The derived Debug would print the guild id, the user id and the channel id. No id
/// may reach a Debug output, so every value is replaced by a marker and only the
/// shape of the event is printed.
impl fmt::Debug for JoinEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JoinEvent")
            .field("guild_id", &"<redacted>")
            .field("user_id", &"<redacted>")
            .field("channel_id", &"<redacted>")
            .field("is_bot", &self.is_bot)
            .field("at", &"<redacted>")
            .field("account_created_at", &"<redacted>")
            .finish()
    }
}

/// The plain facts about one message.
///
/// The content of the message is deliberately absent: the detector counts mentions and
/// compares hashes, so no text can reach a finding, a counter or a log. The caller
/// computes the hash.
#[derive(Clone, Copy, PartialEq, Eq)]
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

/// A redacted Debug for the message event.
///
/// The derived Debug would print the guild id, the user id and the content hash. No
/// id and no hash may reach a Debug output, so every value is replaced by a marker
/// and only the shape of the event is printed.
impl fmt::Debug for MessageEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessageEvent")
            .field("guild_id", &"<redacted>")
            .field("user_id", &"<redacted>")
            .field("channel_id", &"<redacted>")
            .field("is_bot", &self.is_bot)
            .field("at", &"<redacted>")
            .field("mention_count", &self.mention_count)
            .field("content_hash", &"<redacted>")
            .finish()
    }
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
///
/// The remembered joins are the join times of that guild, oldest first. They are
/// NOT trimmed while the guild is busy: the detector only ages them out in
/// [`Detector::prune`], which is the one place that trusts the caller's clock. A
/// join stamped in the future therefore cannot erase the joins that came before
/// it.
#[derive(Clone, Default)]
struct GuildState {
    /// The remembered join times of this guild, oldest first.
    joins: Vec<i64>,
    /// True while the join burst is reported.
    ///
    /// The flag is set when the threshold is first reached and is lifted only by the
    /// event path (see `Detector::record_join`), so one burst produces one finding.
    burst_reported: bool,
    /// The newest stamp of the reported burst; meaningful only while it is reported.
    reported_at: i64,
}

impl GuildState {
    /// Remembers one join time, oldest first, and drops the oldest ones when the
    /// guild holds more than `cap`.
    fn remember_join(&mut self, at: i64, cap: usize) {
        let position = self.joins.partition_point(|joined| *joined <= at);
        self.joins.insert(position, at);
        if self.joins.len() > cap {
            let excess = self.joins.len() - cap;
            self.joins.drain(0..excess);
        }
    }

    /// The number of remembered joins inside the closed window that ends at `at`.
    ///
    /// The window is `[at - width, at]`: a join that happened exactly `width`
    /// seconds before `at` is still inside it, and a join that happens AFTER `at`
    /// is not. The window is anchored on the event that is being decided, not on
    /// the newest join the guild has seen, so a join stamped in the future can
    /// neither inflate nor shrink the count of a later event.
    fn count_in_window(&self, at: i64, width: i64) -> u32 {
        let low = at.saturating_sub(width);
        let first = self.joins.partition_point(|joined| *joined < low);
        let last = self.joins.partition_point(|joined| *joined <= at);
        u32::try_from(last.saturating_sub(first)).unwrap_or(u32::MAX)
    }
}

/// One tracked user.
///
/// The observations are the remembered messages of this user, oldest first: the
/// time and the content hash. They are NOT trimmed while the user is busy: the
/// detector only ages them out in [`Detector::prune`], which is the one place
/// that trusts the caller's clock.
#[derive(Clone, Default)]
struct UserState {
    /// The remembered message times and their hashes, oldest first.
    observations: Vec<(i64, u64)>,
    /// The hashes whose run is currently reported, with the newest stamp of that run.
    ///
    /// The one-finding rule belongs to the RUN of one hash, not to the user: a run
    /// is reported once when it reaches the threshold and stays reported until the
    /// event path lifts it (see `Detector::record_message`). A different hash is a
    /// different run, and a filler hash in between must not re-arm a run.
    reported: Vec<(u64, i64)>,
}

impl UserState {
    /// True when the run of this hash is currently reported.
    fn is_reported(&self, hash: u64) -> bool {
        self.reported.iter().any(|(reported, _)| *reported == hash)
    }

    /// Marks the run of this hash as reported, or moves its newest stamp forward.
    /// The stamp never moves back.
    fn mark_reported(&mut self, hash: u64, at: i64) {
        match self
            .reported
            .iter_mut()
            .find(|(reported, _)| *reported == hash)
        {
            Some(entry) => entry.1 = entry.1.max(at),
            None => self.reported.push((hash, at)),
        }
    }

    /// Lifts the report of this hash when `at` is not earlier than the newest stamp
    /// of the reported run. An earlier (late) stamp leaves the report alone.
    fn lift_reported(&mut self, hash: u64, at: i64) {
        self.reported
            .retain(|(reported, since)| *reported != hash || at < *since);
    }

    /// Remembers one message, oldest first, and drops the oldest ones when the
    /// user holds more than `cap`.
    fn remember_message(&mut self, at: i64, hash: u64, cap: usize) {
        let position = self.observations.partition_point(|(sent, _)| *sent <= at);
        self.observations.insert(position, (at, hash));
        if self.observations.len() > cap {
            let excess = self.observations.len() - cap;
            let dropped: Vec<u64> = self
                .observations
                .drain(0..excess)
                .map(|(_, hash)| hash)
                .collect();
            // A run whose last message was just dropped is gone, exactly as the prune
            // sees it, so its report goes too. Only the dropped hashes are checked, so
            // the list holds at most one entry per remembered message and the work per
            // event stays bounded by the cap.
            for hash in dropped {
                if !self.observations.iter().any(|(_, seen)| *seen == hash) {
                    self.reported.retain(|(reported, _)| *reported != hash);
                }
            }
        }
    }

    /// The number of remembered messages with this hash inside the closed window
    /// that ends at `at`.
    ///
    /// The window is `[at - width, at]`, the same window the burst rule uses.
    fn run_length(&self, at: i64, width: i64, hash: u64) -> u32 {
        let low = at.saturating_sub(width);
        let count = self
            .observations
            .iter()
            .filter(|(sent, observed)| *observed == hash && *sent >= low && *sent <= at)
            .count();
        u32::try_from(count).unwrap_or(u32::MAX)
    }
}

/// The in-memory detector.
///
/// The detector holds the state it needs and nothing else. It is bounded: the number of
/// tracked guilds, the number of tracked users, the number of recent joins per guild
/// and the number of observations per user all have hard caps, and the oldest entry is
/// dropped first when a cap is reached.
///
/// The event path never ages the remembered state out, because it cannot know the
/// current time. [`Detector::prune`] is the one place that trusts the caller's clock
/// and the one place that ages the state out.
///
/// The detector is deterministic: the same events in the same order always produce the
/// same findings.
#[derive(Clone)]
pub struct Detector {
    settings: RaidSettings,
    /// One state per guild, keyed by guild id.
    guilds: BTreeMap<u64, GuildState>,
    /// One state per tracked user, keyed by guild id and user id.
    users: BTreeMap<(u64, u64), UserState>,
}

/// A redacted Debug for the detector.
///
/// The derived Debug would print every guild id, every user id and every content
/// hash. Nothing of that may reach a log line, so the Debug prints the shape of the
/// state and nothing else.
impl fmt::Debug for Detector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Detector")
            .field("mode", &self.settings.mode().code())
            .field("tracked_guilds", &self.guilds.len())
            .field("tracked_users", &self.users.len())
            .field(
                "recent_joins",
                &self
                    .guilds
                    .values()
                    .map(|state| state.joins.len())
                    .sum::<usize>(),
            )
            .field(
                "observations",
                &self
                    .users
                    .values()
                    .map(|state| state.observations.len())
                    .sum::<usize>(),
            )
            .finish()
    }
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
        if let Some(age_days) = self.new_account_age(event) {
            findings.push(Finding::NewAccountJoin { age_days });
        }
        if let Some(count) = self.record_join(event) {
            findings.push(Finding::JoinBurst { count });
        }
        findings
    }

    /// The age of the joining account, when the account is young enough to report.
    ///
    /// A threshold of zero days disables the rule: no account is younger than zero
    /// days, so nothing is ever reported. An account exactly at the threshold age is
    /// not young enough either.
    fn new_account_age(&self, event: JoinEvent) -> Option<u32> {
        let age_days = account_age_days(event)?;
        if age_days < self.settings.new_account_days {
            Some(age_days)
        } else {
            None
        }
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
    /// `now` is the caller's clock, and it is the ONLY trustworthy time the detector
    /// ever sees. The prune is what ages the remembered state out: a join older than
    /// the join-burst window and a message older than the repeat-spam window are
    /// dropped, and a user with no observations left is dropped too.
    ///
    /// A join or a message stamped LATER than `now` is dropped as well, because a
    /// timestamp the caller has not reached yet cannot be trusted.
    ///
    /// A guild whose window emptied is dropped too, so the guild table cannot grow
    /// without limit.
    ///
    /// The prune only EVICTS. It never lifts the report of a burst or a run that
    /// still holds events, so as long as the user and guild tables stay under their
    /// caps the findings do not depend on when or how often it is called. `now` is the
    /// eviction horizon: the caller promises that no later event
    /// is stamped before `now` and that no stored stamp is later than `now` (a stamp
    /// later than `now` is dropped). A caller that only feeds events sees the state
    /// grow until the caps drop the oldest entries.
    pub fn prune(&mut self, now: i64) {
        if self.settings.is_off() {
            return;
        }
        let join_width = i64::from(self.settings.join_burst_secs);
        let join_cutoff = now.saturating_sub(join_width);
        for state in self.guilds.values_mut() {
            state.joins.retain(|at| *at >= join_cutoff && *at <= now);
            // The prune only evicts. It never lifts a report, because it cannot know
            // whether the next join keeps the window at the threshold. The one
            // exception is a stamp the clock has not reached: the report is anchored
            // no later than `now`, so a future stamp cannot hold it for ever.
            state.reported_at = state.reported_at.min(now);
        }
        // A guild that holds no join left is dropped, so its state does not stay in
        // the table for ever.
        self.guilds.retain(|_, state| !state.joins.is_empty());
        let spam_width = i64::from(self.settings.repeat_window_secs);
        let spam_cutoff = now.saturating_sub(spam_width);
        for state in self.users.values_mut() {
            state
                .observations
                .retain(|(at, _)| *at >= spam_cutoff && *at <= now);
            // A run with no message left is gone. A run that still holds messages
            // stays reported, whatever it holds: only the event path lifts a report.
            let observations = &state.observations;
            state
                .reported
                .retain(|(hash, _)| observations.iter().any(|(_, observed)| observed == hash));
            for (_, since) in &mut state.reported {
                *since = (*since).min(now);
            }
        }
        // A user with no observation left is dropped, so its reported runs go with
        // it.
        self.users.retain(|_, state| !state.observations.is_empty());
    }

    /// The number of users the detector currently tracks.
    ///
    /// This is the size of the bounded user table.
    pub fn tracked_user_count(&self) -> usize {
        self.users.len()
    }

    /// The number of guilds the detector currently tracks.
    ///
    /// This is the size of the bounded guild table.
    pub fn tracked_guild_count(&self) -> usize {
        self.guilds.len()
    }

    /// The number of joins inside the current join-burst window of one guild.
    ///
    /// The window is the closed interval that ends at the newest join the detector
    /// remembers for that guild, so this is the number of joins a burst would be
    /// counted from right now. A guild the detector does not track has no window.
    pub fn recent_join_count(&self, guild_id: u64) -> usize {
        let Some(state) = self.guilds.get(&guild_id) else {
            return 0;
        };
        let Some(newest) = state.joins.last().copied() else {
            return 0;
        };
        state.count_in_window(newest, i64::from(self.settings.join_burst_secs)) as usize
    }

    /// The oldest join time the detector still remembers for one guild.
    ///
    /// The detector drops the oldest join first when the cap on the number of
    /// remembered joins is reached, so this time moves forward as the flood grows.
    pub fn oldest_recent_join(&self, guild_id: u64) -> Option<i64> {
        self.guilds
            .get(&guild_id)
            .and_then(|state| state.joins.first().copied())
    }

    /// The newest join time the detector still remembers for one guild.
    pub fn newest_recent_join(&self, guild_id: u64) -> Option<i64> {
        self.guilds
            .get(&guild_id)
            .and_then(|state| state.joins.last().copied())
    }

    /// The number of messages inside the current repeat-spam window of one user.
    ///
    /// The window is the closed interval that ends at the newest message the
    /// detector remembers for that user, so this is the number of messages a run
    /// would be counted from right now. A user the detector does not track has no
    /// window.
    pub fn observation_count(&self, guild_id: u64, user_id: u64) -> usize {
        let Some(state) = self.users.get(&(guild_id, user_id)) else {
            return 0;
        };
        let Some(newest) = state.observations.last().map(|(at, _)| *at) else {
            return 0;
        };
        let low = newest.saturating_sub(i64::from(self.settings.repeat_window_secs));
        state
            .observations
            .iter()
            .filter(|(at, _)| *at >= low && *at <= newest)
            .count()
    }

    /// True when the join burst of one guild is armed to report a finding.
    ///
    /// A guild that has never seen a join is armed. A guild whose window is still
    /// above the threshold is not armed, because its burst has already been reported.
    pub fn burst_is_armed(&self, guild_id: u64) -> bool {
        self.guilds
            .get(&guild_id)
            .is_none_or(|state| !state.burst_reported)
    }

    /// True when the repeat spam of one user is armed to report a finding.
    ///
    /// A user that is not tracked at all is armed. A user whose every run has dropped
    /// below the threshold is armed again.
    pub fn spam_is_armed(&self, guild_id: u64, user_id: u64) -> bool {
        self.users
            .get(&(guild_id, user_id))
            .is_none_or(|state| state.reported.is_empty())
    }

    /// True when the run of one hash is currently reported for one user.
    ///
    /// This is the per-hash view of the one-finding rule: the run of one hash is
    /// reported on its own, so a different hash of the same user can still fire.
    pub fn spam_run_is_reported(&self, guild_id: u64, user_id: u64, content_hash: u64) -> bool {
        self.users
            .get(&(guild_id, user_id))
            .is_some_and(|state| state.is_reported(content_hash))
    }

    /// Records one join and reports a burst when the threshold is reached.
    ///
    /// The window is the closed interval `[at - width, at]`, anchored on the join
    /// that is being decided. The count is the number of remembered joins of that
    /// guild inside that window.
    ///
    /// The window is NOT anchored on the newest join the guild has seen. A join
    /// stamped in the future is simply outside the window of every earlier join, so
    /// it can neither complete a burst nor destroy the joins that came before it.
    fn record_join(&mut self, event: JoinEvent) -> Option<u32> {
        let width = i64::from(self.settings.join_burst_secs);
        let threshold = self.settings.join_burst_count;

        // The guild table is bounded. When it is full the oldest guild is dropped
        // first, so a hostile stream that carries a different guild id on every event
        // cannot grow the table without limit.
        if !self.guilds.contains_key(&event.guild_id) && self.guilds.len() >= MAX_TRACKED_GUILDS {
            if let Some(oldest) = self.oldest_guild() {
                self.guilds.remove(&oldest);
            }
        }

        let state = self.guilds.entry(event.guild_id).or_default();
        state.remember_join(event.at, MAX_RECENT_JOINS_PER_GUILD);

        let count = state.count_in_window(event.at, width);
        if count < threshold {
            // The window of THIS join, which includes the join itself, holds fewer
            // joins than the threshold. That lifts the report, but only for a join
            // that is not earlier than the reported burst: a late stamp is not
            // evidence that the burst is over.
            if state.burst_reported && event.at >= state.reported_at {
                state.burst_reported = false;
            }
            return None;
        }
        if state.burst_reported {
            state.reported_at = state.reported_at.max(event.at);
            return None;
        }
        state.burst_reported = true;
        state.reported_at = event.at;
        Some(count)
    }

    /// Records one message and reports repeat spam when the threshold is reached.
    ///
    /// The window is the closed interval `[at - width, at]`, anchored on the message
    /// that is being decided. The count is the number of remembered messages of the
    /// SAME hash inside that window, so a different message never counts towards the
    /// run.
    ///
    /// The one-finding rule belongs to the RUN of one hash: the run is reported once
    /// when it reaches the threshold and stays reported until that run drops below
    /// the threshold again. A filler hash in between therefore does not re-arm a run
    /// that is still above the threshold, and a second hash has its own run.
    fn record_message(&mut self, event: MessageEvent) -> Option<u32> {
        let width = i64::from(self.settings.repeat_window_secs);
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
        state.remember_message(
            event.at,
            event.content_hash,
            MAX_REPEAT_OBSERVATIONS_PER_USER,
        );

        let count = state.run_length(event.at, width, event.content_hash);
        if count < threshold {
            // The count INCLUDES the message that was just recorded, so a run that is
            // still at the threshold is never lifted by this message. A late stamp
            // is not evidence that the run is over either.
            state.lift_reported(event.content_hash, event.at);
            return None;
        }
        if state.is_reported(event.content_hash) {
            // This run is already reported, so the detector stays silent until the run
            // drops below the threshold again.
            state.mark_reported(event.content_hash, event.at);
            return None;
        }
        state.mark_reported(event.content_hash, event.at);
        Some(count)
    }

    /// The tracked user whose oldest observation is the oldest of all.
    fn oldest_user(&self) -> Option<(u64, u64)> {
        self.users
            .iter()
            .min_by_key(|(_, state)| state.observations.first().map(|(at, _)| *at))
            .map(|(key, _)| *key)
    }

    /// The tracked guild whose newest join is the oldest of all.
    ///
    /// A guild that holds no join is the oldest of all, because it is the state that
    /// matters least.
    fn oldest_guild(&self) -> Option<u64> {
        self.guilds
            .iter()
            .min_by_key(|(_, state)| state.joins.last().copied())
            .map(|(guild_id, _)| *guild_id)
    }
}

/// The age of a joining account in whole days.
///
/// The age is the number of whole days between the account creation and the join, and
/// it is a floor: an account 6 days and 23 hours old is 6 days old.
///
/// An account that was created in the future (clock skew) has no age at all and is
/// never reported. The subtraction is checked, so a timestamp at either edge of the
/// `i64` range cannot overflow. The conversion to days saturates: an account older
/// than the whole `u32` range of days is simply very old, and a wrapped age would
/// make it look young.
fn account_age_days(event: JoinEvent) -> Option<u32> {
    let age_seconds = event.at.checked_sub(event.account_created_at)?;
    if age_seconds < 0 {
        return None;
    }
    let age_days = age_seconds / SECONDS_PER_DAY;
    Some(u32::try_from(age_days).unwrap_or(u32::MAX))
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
        let mut rows: Vec<(&str, &str)> = vec![(KEY_MODE, "shadow")];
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
        let on = RaidSettings::parse(|key| (key == KEY_MODE).then(|| "shadow".to_string()))
            .expect("valid settings");
        assert_eq!(on.mode(), RaidMode::Observe);
        assert!(!on.is_off());
    }

    #[test]
    fn an_unrecognised_mode_is_off() {
        // Every value here is NOT the one on-token (`shadow`), so each one must leave
        // the detectors off. The near-misses of the token are in this list on purpose:
        // a typo of a real token is not a real token.
        //
        // `observe` is in this list because the consolidation plan wins: PLAN.md:141
        // says every feature reads `<FEATURE>_MODE=off|shadow|live` and "any other
        // value means off", and PLAN.md:83 says M02 "accepts only `off|shadow` until
        // X02". The AM2 slice repeats it ("RAID_MODE=live rejected (only
        // off|shadow)"). So `observe` is an unrecognised value and means off.
        for value in [
            "", " ", "on", "live", "observe", "shadoww", "shadows", "shadow ", " shadow",
            "enabled", "true", "1", "yes", "observ", "observe ", " observe", "OBSERV3", "off ",
            "Off", "shadow\t", "\nshadow",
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
    fn the_mode_is_case_insensitive_when_it_is_exactly_shadow() {
        for value in ["shadow", "Shadow", "SHADOW", "sHaDoW"] {
            let settings = RaidSettings::parse(|key| (key == KEY_MODE).then(|| value.to_string()))
                .expect("the mode never fails the parse");
            assert_eq!(
                settings.mode(),
                RaidMode::Observe,
                "value {value:?} must be observe"
            );
        }
    }

    #[test]
    fn the_shadow_token_turns_the_detectors_on() {
        // The consolidation plan gives every feature the mode `off|shadow|live` and
        // names `off|shadow` for M02, so `shadow` is the token that turns the
        // detectors on. The plan wins over the card's `observe`, because the card
        // says THE DOCS WIN.
        let settings = RaidSettings::parse(|key| (key == KEY_MODE).then(|| "shadow".to_string()))
            .expect("the mode never fails the parse");
        assert_eq!(settings.mode(), RaidMode::Observe);
        assert!(!settings.is_off());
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
    fn a_message_exactly_at_the_window_edge_still_counts() {
        // The window is the closed interval `[latest - width, latest]`, so a message
        // that was sent exactly `width` seconds ago is still inside it.
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2"), (KEY_REPEAT_WINDOW_SECS, "10")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_message(message(T, 99)).is_empty());
        // The second message is exactly 10 seconds later, so the first one is still
        // inside the window and the run completes.
        assert_eq!(
            codes(&detector.on_message(message(T + 10, 99))),
            vec!["repeat_spam"]
        );
    }

    #[test]
    fn a_message_one_second_past_the_window_edge_does_not_count() {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2"), (KEY_REPEAT_WINDOW_SECS, "10")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_message(message(T, 99)).is_empty());
        // The second message is 11 seconds later, so the first one has fallen out.
        assert!(
            detector.on_message(message(T + 11, 99)).is_empty(),
            "a message past the window edge must not complete the run"
        );
    }

    #[test]
    fn an_out_of_order_message_outside_the_window_is_not_remembered() {
        // The message at T+100 moves the window forward. The message at T arrives
        // afterwards and falls outside that window, so it is not remembered and it
        // does not complete a run.
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2"), (KEY_REPEAT_WINDOW_SECS, "10")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_message(message(T + 100, 99)).is_empty());
        assert!(detector.on_message(message(T, 99)).is_empty());
        assert_eq!(detector.observation_count(GUILD, USER), 1);
    }

    #[test]
    fn an_out_of_order_message_inside_the_window_is_remembered() {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "3"), (KEY_REPEAT_WINDOW_SECS, "10")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_message(message(T + 100, 99)).is_empty());
        // The message at T+95 is inside the window `[T+90, T+100]`, so it is
        // remembered.
        assert!(detector.on_message(message(T + 95, 99)).is_empty());
        assert_eq!(detector.observation_count(GUILD, USER), 2);
    }

    #[test]
    fn the_new_account_rule_is_off_when_the_threshold_is_zero_days() {
        // A threshold of zero days disables the rule: no account is younger than zero
        // days, so a brand new account is never reported.
        let settings = observe_with(&[(KEY_NEW_ACCOUNT_DAYS, "0")]);
        let mut detector = Detector::new(settings);
        for age in [0, 1, 7, 365] {
            let event = join_with_account(T, T - age * SECONDS_PER_DAY);
            assert!(
                detector.on_join(event).is_empty(),
                "an account {age} day(s) old must not be reported"
            );
        }
    }

    #[test]
    fn the_observation_cap_is_reached_and_the_oldest_is_dropped() {
        // The window is wide enough to hold every observation of the flood, so the cap
        // on the number of remembered observations is what stops the state growing.
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2"), (KEY_REPEAT_WINDOW_SECS, "600")]);
        let mut detector = Detector::new(settings);
        let total = MAX_REPEAT_OBSERVATIONS_PER_USER as i64 + 20;
        for index in 0..total {
            detector.on_message(message(T + index, index as u64));
        }
        assert_eq!(
            detector.observation_count(GUILD, USER),
            MAX_REPEAT_OBSERVATIONS_PER_USER
        );
    }

    #[test]
    fn the_observation_cap_keeps_the_newest_observations() {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2"), (KEY_REPEAT_WINDOW_SECS, "600")]);
        let mut detector = Detector::new(settings);
        let total = MAX_REPEAT_OBSERVATIONS_PER_USER as i64 + 20;
        for index in 0..total {
            detector.on_message(message(T + index, index as u64));
        }
        // The newest observation is still there, so the run of the newest hash is
        // remembered and a repeat of it is reported.
        let newest = (total - 1) as u64;
        assert_eq!(
            codes(&detector.on_message(message(T + total, newest))),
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
    fn a_prune_keeps_a_join_exactly_at_the_window_edge() {
        // The prune uses the same closed window as the detector, so a join that is
        // exactly `join_burst_secs` old is still remembered.
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "2"), (KEY_JOIN_BURST_SECS, "10")]);
        let mut detector = Detector::new(settings);
        detector.on_join(join(T));
        detector.prune(T + 10);
        assert_eq!(detector.recent_join_count(GUILD), 1);
    }

    #[test]
    fn a_prune_drops_a_join_past_the_window_edge() {
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "2"), (KEY_JOIN_BURST_SECS, "10")]);
        let mut detector = Detector::new(settings);
        detector.on_join(join(T));
        detector.prune(T + 11);
        assert_eq!(detector.recent_join_count(GUILD), 0);
    }

    #[test]
    fn a_prune_keeps_a_message_exactly_at_the_window_edge() {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2"), (KEY_REPEAT_WINDOW_SECS, "10")]);
        let mut detector = Detector::new(settings);
        detector.on_message(message(T, 99));
        detector.prune(T + 10);
        assert_eq!(detector.observation_count(GUILD, USER), 1);
    }

    #[test]
    fn a_prune_drops_a_message_past_the_window_edge() {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2"), (KEY_REPEAT_WINDOW_SECS, "10")]);
        let mut detector = Detector::new(settings);
        detector.on_message(message(T, 99));
        detector.prune(T + 11);
        assert_eq!(detector.observation_count(GUILD, USER), 0);
    }

    #[test]
    fn a_prune_lets_the_burst_fire_again_after_the_window_emptied() {
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "3"), (KEY_JOIN_BURST_SECS, "10")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_join(join(T)).is_empty());
        assert!(detector.on_join(join(T + 1)).is_empty());
        assert_eq!(codes(&detector.on_join(join(T + 2))), vec!["join_burst"]);
        // The prune empties the window, so the detector is armed again.
        detector.prune(T + 100);
        assert_eq!(detector.recent_join_count(GUILD), 0);
        assert!(detector.on_join(join(T + 101)).is_empty());
        assert!(detector.on_join(join(T + 102)).is_empty());
        assert_eq!(codes(&detector.on_join(join(T + 103))), vec!["join_burst"]);
    }

    #[test]
    fn a_prune_arms_the_spam_detector_again_after_the_window_emptied() {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2"), (KEY_REPEAT_WINDOW_SECS, "10")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_message(message(T, 99)).is_empty());
        assert_eq!(
            codes(&detector.on_message(message(T + 1, 99))),
            vec!["repeat_spam"]
        );
        // The prune empties the window, so the detector is armed again.
        detector.prune(T + 100);
        assert_eq!(detector.observation_count(GUILD, USER), 0);
        assert!(detector.on_message(message(T + 101, 99)).is_empty());
        assert_eq!(
            codes(&detector.on_message(message(T + 102, 99))),
            vec!["repeat_spam"]
        );
    }

    #[test]
    fn a_prune_arms_the_burst_detector_again_after_the_window_emptied() {
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "3"), (KEY_JOIN_BURST_SECS, "10")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_join(join(T)).is_empty());
        assert!(detector.on_join(join(T + 1)).is_empty());
        assert_eq!(codes(&detector.on_join(join(T + 2))), vec!["join_burst"]);
        assert!(!detector.burst_is_armed(GUILD), "the burst was reported");
        // The prune empties the window, so the detector is armed again.
        detector.prune(T + 100);
        assert!(
            detector.burst_is_armed(GUILD),
            "the prune must arm the detector"
        );
    }

    #[test]
    fn a_prune_arms_the_spam_detector_state_again_after_the_window_emptied() {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2"), (KEY_REPEAT_WINDOW_SECS, "10")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_message(message(T, 99)).is_empty());
        assert_eq!(
            codes(&detector.on_message(message(T + 1, 99))),
            vec!["repeat_spam"]
        );
        assert!(!detector.spam_is_armed(GUILD, USER), "the run was reported");
        // The prune empties the window, so the detector is armed again.
        detector.prune(T + 100);
        assert!(
            detector.spam_is_armed(GUILD, USER),
            "the prune must arm the detector"
        );
    }

    #[test]
    fn a_prune_drops_a_user_whose_window_emptied() {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2"), (KEY_REPEAT_WINDOW_SECS, "10")]);
        let mut detector = Detector::new(settings);
        detector.on_message(message(T, 99));
        assert_eq!(detector.tracked_user_count(), 1);
        detector.prune(T + 100);
        assert_eq!(
            detector.tracked_user_count(),
            0,
            "a user with no observations left is dropped"
        );
    }

    #[test]
    fn a_prune_keeps_a_user_whose_window_is_not_empty() {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2"), (KEY_REPEAT_WINDOW_SECS, "10")]);
        let mut detector = Detector::new(settings);
        detector.on_message(message(T, 99));
        detector.prune(T + 10);
        assert_eq!(detector.tracked_user_count(), 1);
    }

    #[test]
    fn a_mass_mention_and_a_repeat_spam_fire_together_in_a_fixed_order() {
        let settings = observe_with(&[(KEY_MASS_MENTION_COUNT, "2"), (KEY_REPEAT_COUNT, "2")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_message(message(T, 99)).is_empty());
        let mut event = message(T + 1, 99);
        event.mention_count = 7;
        let findings = detector.on_message(event);
        assert_eq!(codes(&findings), vec!["mass_mention", "repeat_spam"]);
        assert_eq!(findings[0].count(), 7);
        assert_eq!(findings[1].count(), 2);
    }

    #[test]
    fn the_account_age_is_measured_in_whole_days() {
        // The age is a floor of whole days, so an account 6 days and 23 hours old is
        // 6 days old, and an account 7 days old is 7 days old. An account just under
        // seven days old is therefore still younger than seven days.
        let settings = observe_with(&[(KEY_NEW_ACCOUNT_DAYS, "7")]);
        let mut detector = Detector::new(settings);
        let almost_seven = join_with_account(T, T - (7 * SECONDS_PER_DAY - 3_600));
        let findings = detector.on_join(almost_seven);
        assert_eq!(codes(&findings), vec!["new_account_join"]);
        assert_eq!(findings[0].count(), 6, "the age is six whole days");
        // Six days and one hour old is also six whole days.
        let six_days = join_with_account(T, T - (6 * SECONDS_PER_DAY + 3_600));
        let findings = detector.on_join(six_days);
        assert_eq!(codes(&findings), vec!["new_account_join"]);
        assert_eq!(findings[0].count(), 6, "the age is six whole days");
    }

    #[test]
    fn the_oldest_tracked_user_is_dropped_first_when_the_user_cap_is_reached() {
        // The user table is full, so the oldest tracked user is the one that goes.
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "50"), (KEY_REPEAT_WINDOW_SECS, "600")]);
        let mut detector = Detector::new(settings);
        for index in 0..(MAX_TRACKED_USERS as u64) {
            let mut event = message(T + index as i64, 1);
            event.user_id = USER + index;
            detector.on_message(event);
        }
        assert_eq!(detector.tracked_user_count(), MAX_TRACKED_USERS);
        // The next user needs a slot, so the oldest tracked user is dropped.
        let mut newcomer = message(T, 1);
        newcomer.user_id = USER + MAX_TRACKED_USERS as u64;
        detector.on_message(newcomer);
        assert_eq!(detector.tracked_user_count(), MAX_TRACKED_USERS);
        assert_eq!(
            detector.observation_count(GUILD, USER),
            0,
            "the oldest tracked user is the one that was dropped"
        );
    }

    #[test]
    fn an_account_just_under_one_day_old_is_zero_days_old() {
        // The age is the floor of the whole days, so an account 86,399 seconds old is
        // 0 days old, not 1.
        let settings = observe_with(&[(KEY_NEW_ACCOUNT_DAYS, "7")]);
        let mut detector = Detector::new(settings);
        let event = join_with_account(T, T - (SECONDS_PER_DAY - 1));
        let findings = detector.on_join(event);
        assert_eq!(codes(&findings), vec!["new_account_join"]);
        assert_eq!(findings[0].count(), 0, "the age is zero whole days");
    }

    #[test]
    fn the_join_cap_keeps_the_newest_joins() {
        // The window is wide enough to hold every join of the flood, so the cap on the
        // number of remembered joins is what stops the state from growing. The oldest
        // joins are the ones that go, so the remembered count never grows past the
        // cap no matter how many more joins arrive.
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
        // The newest join is the one that is still remembered, and the oldest one is
        // the one that was dropped.
        assert_eq!(detector.newest_recent_join(GUILD), Some(T + total - 1));
        assert_eq!(
            detector.oldest_recent_join(GUILD),
            Some(T + total - MAX_RECENT_JOINS_PER_GUILD as i64)
        );
        for index in total..(total + 100) {
            detector.on_join(join(T + index));
        }
        assert_eq!(
            detector.recent_join_count(GUILD),
            MAX_RECENT_JOINS_PER_GUILD,
            "the oldest join is dropped for every new one"
        );
        assert_eq!(detector.newest_recent_join(GUILD), Some(T + total + 99));
        assert_eq!(
            detector.oldest_recent_join(GUILD),
            Some(T + total + 99 - MAX_RECENT_JOINS_PER_GUILD as i64 + 1)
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

    /// A naive reference model of the join burst rule. It has NO prune at all.
    ///
    /// It keeps EVERY join of the guild in a plain list and recounts the window from
    /// scratch on every event. The rule is a pure function of the events seen so
    /// far: the window is the closed interval `[at - width, at]`, anchored on the
    /// join being decided; the burst is reported when that count first reaches the
    /// threshold; the report is lifted only by a join that is NOT earlier than the
    /// newest join of the reported burst and whose own count is below the threshold.
    #[derive(Clone)]
    struct NaiveJoins {
        /// Every join of the guild, in arrival order.
        joins: Vec<i64>,
        /// The time of the newest join of the reported burst, while it is reported.
        reported: Option<i64>,
    }

    impl NaiveJoins {
        fn observe(&mut self, at: i64, window: i64, threshold: u32) -> Option<u32> {
            self.joins.push(at);
            let count = self
                .joins
                .iter()
                .filter(|joined| at.saturating_sub(window) <= **joined && **joined <= at)
                .count() as u32;
            if count < threshold {
                if self.reported.is_some_and(|since| at >= since) {
                    self.reported = None;
                }
                return None;
            }
            if let Some(since) = self.reported {
                self.reported = Some(since.max(at));
                return None;
            }
            self.reported = Some(at);
            Some(count)
        }
    }

    #[test]
    fn a_seeded_sweep_matches_the_naive_join_model() {
        // The sweep mixes steady rates, out-of-order joins and future stamps, so the
        // window rules are exercised and not just the happy path.
        let window = 10i64;
        let threshold = 3u32;
        let settings = observe_with(&[
            (KEY_JOIN_BURST_COUNT, &threshold.to_string()),
            (KEY_JOIN_BURST_SECS, &window.to_string()),
        ]);
        let mut rng = Lcg(0x5EED_1234_ABCD_0301);
        for seed in 0..2_000u64 {
            let mut detector = Detector::new(settings);
            let mut naive = NaiveJoins {
                joins: Vec::new(),
                reported: None,
            };
            let mut clock = T;
            for step in 0..24u64 {
                let roll = rng.next();
                // A steady rate, an out-of-order join, a future stamp or a plain
                // random join, so every shape of the window rule is reached.
                let at = match roll % 8 {
                    0 => clock,
                    1 => clock + 2,
                    2 => clock - 5,
                    3 => clock + 86_400,
                    4 => clock + 86_400 + 1,
                    _ => clock + (roll % 15) as i64,
                };
                clock = clock.max(at.min(clock + 20));
                let found = detector.on_join(join(at));
                let expected = naive.observe(at, window, threshold);
                assert_eq!(
                    found.iter().filter(|f| f.code() == "join_burst").count(),
                    usize::from(expected.is_some()),
                    "seed {seed} step {step} at {at}"
                );
                if let Some(count) = expected {
                    assert_eq!(found[0].count(), count, "seed {seed} step {step}");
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

    /// A naive reference model of the repeat-spam rule.
    ///
    /// It keeps EVERY message of one user in a plain list and recounts the run of one
    /// hash from scratch on every event, so it shares no incremental-counting code
    /// with the detector. The rule it models is the same one: the window is the
    /// closed interval `[at - width, at]`, anchored on the message that is being
    /// decided, the count is the number of messages with the SAME hash inside it,
    /// and a run is reported once at the threshold and stays reported until the run
    /// drops below the threshold again.
    ///
    /// Like the join model it has NO prune, and a reported run is lifted only by a
    /// message of that hash that is not earlier than the newest message of the
    /// reported run and whose own count is below the threshold.
    #[derive(Clone)]
    struct NaiveSpam {
        /// Every message of the user, in arrival order.
        messages: Vec<(i64, u64)>,
        /// The hashes whose run is currently reported, with the newest time of the run.
        reported: Vec<(u64, i64)>,
    }

    impl NaiveSpam {
        fn observe(&mut self, at: i64, hash: u64, window: i64, threshold: u32) -> Option<u32> {
            self.messages.push((at, hash));
            let count = self.run_length(at, window, hash);
            let slot = self.reported.iter().position(|(h, _)| *h == hash);
            if count < threshold {
                if let Some(index) = slot {
                    if at >= self.reported[index].1 {
                        self.reported.remove(index);
                    }
                }
                return None;
            }
            if let Some(index) = slot {
                self.reported[index].1 = self.reported[index].1.max(at);
                return None;
            }
            self.reported.push((hash, at));
            Some(count)
        }

        /// The number of messages with this hash inside the window that ends at
        /// `at`.
        fn run_length(&self, at: i64, window: i64, hash: u64) -> u32 {
            let low = at.saturating_sub(window);
            self.messages
                .iter()
                .filter(|(sent, sent_hash)| *sent_hash == hash && *sent >= low && *sent <= at)
                .count() as u32
        }
    }

    #[test]
    fn a_seeded_sweep_matches_the_naive_spam_model() {
        // The sweep mixes users, hashes and a filler hash, so the one-finding rule of
        // one RUN is exercised, not just the one-finding rule of one user.
        let window = 20i64;
        let threshold = 3u32;
        let settings = observe_with(&[
            (KEY_REPEAT_COUNT, &threshold.to_string()),
            (KEY_REPEAT_WINDOW_SECS, &window.to_string()),
        ]);
        let mut rng = Lcg(0x5EED_1234_ABCD_0303);
        for seed in 0..2_000u64 {
            let mut detector = Detector::new(settings);
            let mut naive = NaiveSpam {
                messages: Vec::new(),
                reported: Vec::new(),
            };
            let mut clock = T;
            for step in 0..24u64 {
                let roll = rng.next();
                // A steady rate, an out-of-order message, a future stamp or a plain
                // random message, so every shape of the window rule is reached.
                let at = match roll % 8 {
                    0 => clock,
                    1 => clock + 3,
                    2 => clock - 5,
                    3 => clock + 86_400,
                    4 => clock + 86_400 + 1,
                    _ => clock + (roll % 15) as i64,
                };
                clock = clock.max(at.min(clock + 20));
                // Three hashes, so a filler hash lands between two runs from time to
                // time.
                let hash = roll % 3;
                let found = detector.on_message(message(at, hash));
                let expected = naive.observe(at, hash, window, threshold);
                assert_eq!(
                    found.iter().filter(|f| f.code() == "repeat_spam").count(),
                    usize::from(expected.is_some()),
                    "seed {seed} step {step} at {at}"
                );
                if let Some(count) = expected {
                    assert_eq!(found[0].count(), count, "seed {seed} step {step}");
                }
            }
        }
    }

    #[test]
    fn a_seeded_sweep_matches_the_naive_spam_model_with_several_users() {
        // The same model, but every user has its own run, so the sweep proves that
        // two users never share a run.
        let window = 20i64;
        let threshold = 3u32;
        let settings = observe_with(&[
            (KEY_REPEAT_COUNT, &threshold.to_string()),
            (KEY_REPEAT_WINDOW_SECS, &window.to_string()),
        ]);
        let mut rng = Lcg(0x5EED_1234_ABCD_0304);
        for seed in 0..2_000u64 {
            let mut detector = Detector::new(settings);
            let mut naive: Vec<NaiveSpam> = vec![
                NaiveSpam {
                    messages: Vec::new(),
                    reported: Vec::new(),
                };
                4
            ];
            let mut clock = T;
            for step in 0..24u64 {
                let roll = rng.next();
                let at = match roll % 8 {
                    0 => clock,
                    1 => clock + 3,
                    2 => clock - 5,
                    3 => clock + 86_400,
                    4 => clock + 86_400 + 1,
                    _ => clock + (roll % 15) as i64,
                };
                clock = clock.max(at.min(clock + 20));
                let user = (roll % 4) as usize;
                let hash = rng.next() % 3;
                let mut event = message(at, hash);
                event.user_id = USER + user as u64;
                let found = detector.on_message(event);
                let expected = naive[user].observe(at, hash, window, threshold);
                assert_eq!(
                    found.iter().filter(|f| f.code() == "repeat_spam").count(),
                    usize::from(expected.is_some()),
                    "seed {seed} step {step} at {at}"
                );
                if let Some(count) = expected {
                    assert_eq!(found[0].count(), count, "seed {seed} step {step}");
                }
            }
        }
    }

    #[test]
    fn a_seeded_sweep_matches_the_naive_models_across_two_guilds() {
        // Both models at once, with two guilds, so a burst in one guild never counts
        // in the other and a run in one guild never completes in the other.
        let join_window = 30i64;
        let join_threshold = 3u32;
        let spam_window = 20i64;
        let spam_threshold = 3u32;
        let settings = observe_with(&[
            (KEY_JOIN_BURST_COUNT, &join_threshold.to_string()),
            (KEY_JOIN_BURST_SECS, &join_window.to_string()),
            (KEY_REPEAT_COUNT, &spam_threshold.to_string()),
            (KEY_REPEAT_WINDOW_SECS, &spam_window.to_string()),
        ]);
        let mut rng = Lcg(0x5EED_1234_ABCD_0305);
        for seed in 0..2_000u64 {
            let mut detector = Detector::new(settings);
            let mut naive_joins = vec![
                NaiveJoins {
                    joins: Vec::new(),
                    reported: None,
                };
                2
            ];
            let mut naive_spam = vec![
                NaiveSpam {
                    messages: Vec::new(),
                    reported: Vec::new(),
                };
                4
            ];
            let mut clock = T;
            for step in 0..24u64 {
                let roll = rng.next();
                let at = match roll % 8 {
                    0 => clock,
                    1 => clock + 4,
                    2 => clock - 5,
                    3 => clock + 86_400,
                    4 => clock + 86_400 + 1,
                    _ => clock + (roll % 15) as i64,
                };
                clock = clock.max(at.min(clock + 20));
                let guild = (roll % 2) as usize;
                let user = ((rng.next() % 2) as usize) + guild * 2;
                let hash = rng.next() % 3;

                let mut join_event = join(at);
                join_event.guild_id = if guild == 0 { GUILD } else { OTHER_GUILD };
                join_event.user_id = USER + user as u64;
                let found = detector.on_join(join_event);
                let expected = naive_joins[guild].observe(at, join_window, join_threshold);
                assert_eq!(
                    found.iter().filter(|f| f.code() == "join_burst").count(),
                    usize::from(expected.is_some()),
                    "seed {seed} step {step} at {at}"
                );
                if let Some(count) = expected {
                    assert_eq!(found[0].count(), count, "seed {seed} step {step}");
                }

                let mut message_event = message(at, hash);
                message_event.guild_id = join_event.guild_id;
                message_event.user_id = USER + user as u64;
                let found = detector.on_message(message_event);
                let expected = naive_spam[user].observe(at, hash, spam_window, spam_threshold);
                assert_eq!(
                    found.iter().filter(|f| f.code() == "repeat_spam").count(),
                    usize::from(expected.is_some()),
                    "seed {seed} step {step} at {at}"
                );
                if let Some(count) = expected {
                    assert_eq!(found[0].count(), count, "seed {seed} step {step}");
                }
            }
        }
    }

    // ---- the re-arm rule is a function of the events, not of the prune schedule ----
    //
    // The rule: a report is lifted only by an event whose OWN window count is below
    // the threshold AND whose stamp is not earlier than the newest event of the
    // reported burst or run. `prune` never lifts a report; it only evicts state.

    /// One event of a mixed stream: a join, or a message (time, user offset, hash).
    #[derive(Clone, Copy)]
    enum Ev {
        Join(i64),
        Msg(i64, u64, u64),
    }

    impl Ev {
        fn at(self) -> i64 {
            match self {
                Ev::Join(at) | Ev::Msg(at, _, _) => at,
            }
        }
    }

    /// One finding as the caller sees it: the event index, the code and the count.
    type Seen = (usize, &'static str, u32);

    fn tiny_settings(
        join_count: u32,
        join_secs: u32,
        repeat_count: u32,
        repeat_secs: u32,
    ) -> RaidSettings {
        let mut settings = observe_settings();
        settings.join_burst_count = join_count;
        settings.join_burst_secs = join_secs;
        settings.repeat_count = repeat_count;
        settings.repeat_window_secs = repeat_secs;
        settings
    }

    fn feed(detector: &mut Detector, index: usize, event: Ev, out: &mut Vec<Seen>) {
        let found = match event {
            Ev::Join(at) => detector.on_join(join(at)),
            Ev::Msg(at, user, hash) => {
                let mut message_event = message(at, hash);
                message_event.user_id = USER + user;
                detector.on_message(message_event)
            }
        };
        for finding in found {
            out.push((index, finding.code(), finding.count()));
        }
    }

    /// The reference: no prune, nothing evicted, the rule written out per scope.
    fn reference_findings(stream: &[Ev], settings: &RaidSettings) -> Vec<Seen> {
        let join_window = i64::from(settings.join_burst_secs);
        let spam_window = i64::from(settings.repeat_window_secs);
        let mut joins = NaiveJoins {
            joins: Vec::new(),
            reported: None,
        };
        let mut users: Vec<NaiveSpam> = Vec::new();
        let mut out = Vec::new();
        for (index, event) in stream.iter().enumerate() {
            match *event {
                Ev::Join(at) => {
                    if let Some(count) = joins.observe(at, join_window, settings.join_burst_count) {
                        out.push((index, "join_burst", count));
                    }
                }
                Ev::Msg(at, user, hash) => {
                    let user = user as usize;
                    while users.len() <= user {
                        users.push(NaiveSpam {
                            messages: Vec::new(),
                            reported: Vec::new(),
                        });
                    }
                    if let Some(count) =
                        users[user].observe(at, hash, spam_window, settings.repeat_count)
                    {
                        out.push((index, "repeat_spam", count));
                    }
                }
            }
        }
        out
    }

    /// The range of `now` values a caller may pass to `prune` before event `index`
    /// (`index == stream.len()` is after the last event). `now` is the eviction
    /// horizon: no stored stamp is later than it and no later event is stamped
    /// before it. `None` when the stream has no such moment there.
    fn safe_now(stream: &[Ev], index: usize) -> Option<(i64, i64)> {
        let lo = stream[..index].iter().map(|event| event.at()).max()?;
        let hi = stream[index..]
            .iter()
            .map(|event| event.at())
            .min()
            .unwrap_or(lo);
        (lo <= hi).then_some((lo, hi))
    }

    #[derive(Clone, Copy, Debug)]
    enum Schedule {
        Never,
        /// Before every event, with the latest `now` that is still safe.
        BeforeEach,
        /// After every event, with the earliest `now` that is still safe.
        AfterEach,
        /// Whenever the stream clock has moved this many seconds since the last prune.
        Timer(i64),
        Random(u64),
    }

    /// Feeds the stream under one prune schedule. Returns the findings, the
    /// detector at the end and the number of prunes that were called.
    fn run_stream(
        stream: &[Ev],
        settings: RaidSettings,
        schedule: Schedule,
    ) -> (Vec<Seen>, Detector, usize) {
        let mut detector = Detector::new(settings);
        let mut out = Vec::new();
        let mut prunes = 0usize;
        let mut rng = Lcg(match schedule {
            Schedule::Random(seed) => seed,
            _ => 1,
        });
        let mut last_prune = i64::MIN;
        for index in 0..=stream.len() {
            if let Some((lo, hi)) = safe_now(stream, index) {
                let now = match schedule {
                    Schedule::Never => None,
                    Schedule::BeforeEach => (index < stream.len()).then_some(hi),
                    Schedule::AfterEach => Some(lo),
                    Schedule::Timer(period) => {
                        (lo.saturating_sub(last_prune) >= period).then_some(lo)
                    }
                    Schedule::Random(_) => match rng.next() % 4 {
                        0 => None,
                        1 => Some(lo),
                        2 => Some(hi),
                        _ => Some(lo + (hi - lo) / 2),
                    },
                };
                if let Some(now) = now {
                    detector.prune(now);
                    prunes += 1;
                    last_prune = now;
                }
            }
            if let Some(event) = stream.get(index) {
                feed(&mut detector, index, *event, &mut out);
            }
        }
        (out, detector, prunes)
    }

    fn random_stream(rng: &mut Lcg) -> Vec<Ev> {
        let length = 6 + (rng.next() % 22) as usize;
        let mut clock = T;
        let mut stream = Vec::new();
        for _ in 0..length {
            let roll = rng.next();
            clock += match roll % 10 {
                0 | 1 => 0,
                2 | 3 => 1,
                4 => 3,
                5 => 5,
                6 => 9,
                7 => -4,
                8 => 40,
                _ => 2,
            };
            // A rare stamp a day in the future that does not move the clock.
            let at = if roll.is_multiple_of(53) {
                clock + 86_400
            } else {
                clock
            };
            stream.push(if (roll >> 24).is_multiple_of(2) {
                Ev::Join(at)
            } else {
                Ev::Msg(at, (roll >> 8) % 2, 1 + (roll >> 16) % 3)
            });
        }
        stream
    }

    #[test]
    fn the_findings_are_identical_under_every_prune_schedule() {
        // The same event stream is fed under many prune schedules. The findings must
        // be IDENTICAL for all of them, and equal to a reference that has no prune.
        // Only the amount of kept state may differ.
        let parameter_sets = [(3, 10, 3, 10), (2, 5, 2, 5), (4, 20, 3, 8)];
        let mut rng = Lcg(0x5EED_1234_ABCD_0401);
        let mut total_findings = 0usize;
        let mut total_prunes = 0usize;
        let mut evicted_somewhere = false;
        for seed in 0..2_000u64 {
            let (jt, jw, st, sw) = parameter_sets[(seed % 3) as usize];
            let settings = tiny_settings(jt, jw, st, sw);
            let stream = random_stream(&mut rng);
            let expected = reference_findings(&stream, &settings);
            total_findings += expected.len();
            let (never, never_detector, _) = run_stream(&stream, settings, Schedule::Never);
            assert_eq!(never, expected, "seed {seed}: no prune vs reference");
            let schedules = [
                Schedule::BeforeEach,
                Schedule::AfterEach,
                Schedule::Timer(1),
                Schedule::Timer(10),
                Schedule::Random(seed),
                Schedule::Random(seed ^ 0xFFFF),
            ];
            for schedule in schedules {
                let (found, detector, prunes) = run_stream(&stream, settings, schedule);
                total_prunes += prunes;
                assert_eq!(found, expected, "seed {seed}: {schedule:?}");
                // Eviction is the only visible difference.
                assert!(detector.tracked_user_count() <= never_detector.tracked_user_count());
                assert!(
                    detector.recent_join_count(GUILD) <= never_detector.recent_join_count(GUILD)
                        || detector.newest_recent_join(GUILD)
                            == never_detector.newest_recent_join(GUILD)
                );
                evicted_somewhere |=
                    detector.tracked_user_count() < never_detector.tracked_user_count();
            }
        }
        assert!(total_findings > 1_000, "the streams must produce findings");
        assert!(total_prunes > 5_000, "the schedules must really prune");
        assert!(evicted_somewhere, "pruning must evict some state");
    }

    #[test]
    fn a_steady_stream_is_reported_once_under_every_prune_schedule() {
        let settings = tiny_settings(8, 30, 5, 20);
        let messages: Vec<Ev> = (0..30).map(|i| Ev::Msg(T + 5 * i, 0, 7)).collect();
        let joins: Vec<Ev> = (0..30).map(|i| Ev::Join(T + 4 * i)).collect();
        for stream in [&messages, &joins] {
            for schedule in [
                Schedule::Never,
                Schedule::BeforeEach,
                Schedule::AfterEach,
                Schedule::Timer(1),
                Schedule::Timer(10),
                Schedule::Random(9),
            ] {
                let (found, _, _) = run_stream(stream, settings, schedule);
                assert_eq!(found.len(), 1, "{schedule:?}: {found:?}");
            }
        }
    }

    #[test]
    fn the_exhaustive_tiny_parameter_join_check_matches_the_reference() {
        // Threshold 2-3, window 2-4 s, six joins, EVERY spacing from 2 s back in time
        // to one second past the window. The detector, without a prune and with a
        // safe prune before every event, must equal the reference that has no prune.
        let mut checked = 0usize;
        for threshold in 2..=3u32 {
            for window in 2..=4u32 {
                let settings = tiny_settings(threshold, window, 2, 5);
                let choices = i64::from(window) + 4; // gaps -2 ..= window + 1
                for code in 0..choices.pow(5) {
                    let mut stream = vec![Ev::Join(T)];
                    let mut rest = code;
                    let mut at = T;
                    for _ in 0..5 {
                        at += rest % choices - 2;
                        rest /= choices;
                        stream.push(Ev::Join(at));
                    }
                    let expected = reference_findings(&stream, &settings);
                    let (plain, _, _) = run_stream(&stream, settings, Schedule::Never);
                    assert_eq!(plain, expected, "t{threshold} w{window} code {code}");
                    let (pruned, _, _) = run_stream(&stream, settings, Schedule::BeforeEach);
                    assert_eq!(
                        pruned, expected,
                        "pruned t{threshold} w{window} code {code}"
                    );
                    checked += 1;
                }
            }
        }
        assert_eq!(checked, 2 * (6usize.pow(5) + 7usize.pow(5) + 8usize.pow(5)));
    }

    #[test]
    fn the_exhaustive_tiny_parameter_message_check_matches_the_reference() {
        // The same for messages: five messages of two hashes, every spacing from one
        // second back in time to one second past the window.
        let mut checked = 0usize;
        for threshold in 2..=3u32 {
            for window in 2..=4u32 {
                let settings = tiny_settings(2, 5, threshold, window);
                let choices = i64::from(window) + 3; // gaps -1 ..= window + 1
                for code in 0..(choices.pow(4) * 32) {
                    let mut hashes = code / choices.pow(4);
                    let mut rest = code % choices.pow(4);
                    let mut stream = vec![Ev::Msg(T, 0, (1 + hashes % 2) as u64)];
                    let mut at = T;
                    for _ in 0..4 {
                        at += rest % choices - 1;
                        rest /= choices;
                        hashes /= 2;
                        stream.push(Ev::Msg(at, 0, (1 + hashes % 2) as u64));
                    }
                    let expected = reference_findings(&stream, &settings);
                    let (plain, _, _) = run_stream(&stream, settings, Schedule::Never);
                    assert_eq!(plain, expected, "t{threshold} w{window} code {code}");
                    let (pruned, _, _) = run_stream(&stream, settings, Schedule::BeforeEach);
                    assert_eq!(
                        pruned, expected,
                        "pruned t{threshold} w{window} code {code}"
                    );
                    checked += 1;
                }
            }
        }
        assert_eq!(
            checked,
            2 * 32 * (5usize.pow(4) + 6usize.pow(4) + 7usize.pow(4))
        );
    }

    // ---- regression: the qa-3 round 1 probes -------------------------------

    #[test]
    fn a_finding_display_shows_the_code_and_the_count_in_decimal() {
        // The Display of a finding is what a log line carries, so it must show the
        // stable code and the count and nothing else. The count is a plain decimal
        // number, so a reader (and a log scraper) can read it.
        let finding = Finding::RepeatSpam { count: 255 };
        assert_eq!(finding.to_string(), "repeat_spam: 255");
        let finding = Finding::JoinBurst { count: 8 };
        assert_eq!(finding.to_string(), "join_burst: 8");
        let finding = Finding::NewAccountJoin { age_days: 6 };
        assert_eq!(finding.to_string(), "new_account_join: 6");
        let finding = Finding::MassMention { count: 6 };
        assert_eq!(finding.to_string(), "mass_mention: 6");
    }

    #[test]
    fn a_settings_error_display_shows_the_key_and_the_reason_and_nothing_else() {
        // The Display of a settings error is what a log line carries. It names the
        // key and the stable reason code, and it never echoes the value: the error
        // does not even hold the value, so it cannot be echoed.
        let error = RaidSettings::parse(with_keys(&[(KEY_REPEAT_COUNT, "S3CR3T-VALUE")]))
            .expect_err("the parse must fail");
        assert_eq!(error.to_string(), "RAID_REPEAT_COUNT: not_a_number");
        let error = RaidSettings::parse(with_keys(&[(KEY_REPEAT_COUNT, "999")]))
            .expect_err("the parse must fail");
        assert_eq!(error.to_string(), "RAID_REPEAT_COUNT: out_of_range");
    }

    #[test]
    fn a_filler_hash_does_not_re_arm_the_repeat_spam_detector() {
        // The one-finding rule belongs to the RUN of one hash, not to the user. A
        // different message in between must not re-arm the detector, or one burst of
        // identical messages produces a stream of findings.
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "5"), (KEY_REPEAT_WINDOW_SECS, "20")]);
        let mut detector = Detector::new(settings);
        // The first four messages are below the threshold, the fifth reaches it.
        for index in 0..4 {
            assert!(
                detector.on_message(message(T + index, 77)).is_empty(),
                "the run is below the threshold"
            );
        }
        assert_eq!(
            codes(&detector.on_message(message(T + 4, 77))),
            vec!["repeat_spam"],
            "the run reaches the threshold"
        );
        // Now a filler hash is interleaved with more of the same hash. The run of
        // hash 77 never dropped below the threshold, so nothing more may fire.
        for index in 0..6 {
            let hash = if index % 2 == 0 { 88 } else { 77 };
            let findings = detector.on_message(message(T + 5 + index, hash));
            assert!(
                findings.is_empty(),
                "the filler hash must not re-arm the run: {findings:?}"
            );
        }
    }

    #[test]
    fn a_run_that_drops_below_the_threshold_fires_again() {
        // The counterpart of the test above: when the run of one hash really does
        // drop below the threshold, the detector is armed again for THAT hash.
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "3"), (KEY_REPEAT_WINDOW_SECS, "10")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_message(message(T, 77)).is_empty());
        assert!(detector.on_message(message(T + 1, 77)).is_empty());
        assert_eq!(
            codes(&detector.on_message(message(T + 2, 77))),
            vec!["repeat_spam"]
        );
        // The window slides far enough that the run of hash 77 empties.
        assert!(detector.on_message(message(T + 30, 77)).is_empty());
        assert!(detector.on_message(message(T + 31, 77)).is_empty());
        assert_eq!(
            codes(&detector.on_message(message(T + 32, 77))),
            vec!["repeat_spam"],
            "the run emptied, so the detector is armed again"
        );
    }

    #[test]
    fn the_event_path_arms_a_run_that_a_prune_shrank_below_the_threshold() {
        // The user keeps another hash alive, so the user state stays and the run of
        // the first hash has to be re-armed by the prune itself. The event path would
        // never see this: the run only drops below the threshold when the prune ages
        // the observations out.
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "3"), (KEY_REPEAT_WINDOW_SECS, "10")]);
        let mut detector = Detector::new(settings);
        // Three messages of hash 77 complete a run.
        assert!(detector.on_message(message(T, 77)).is_empty());
        assert!(detector.on_message(message(T + 1, 77)).is_empty());
        assert_eq!(
            codes(&detector.on_message(message(T + 2, 77))),
            vec!["repeat_spam"]
        );
        // A different hash keeps the user alive across the prune.
        assert!(detector.on_message(message(T + 3, 88)).is_empty());
        assert!(
            detector.spam_run_is_reported(GUILD, USER, 77),
            "the run of hash 77 is still reported"
        );
        // The prune ages two of the three messages of hash 77 out of the window, so
        // the run drops below the threshold and the prune must arm it again. The user
        // stays, because the message of hash 88 is still inside the window.
        detector.prune(T + 12);
        assert_eq!(detector.observation_count(GUILD, USER), 2);
        assert!(
            detector.spam_run_is_reported(GUILD, USER, 77),
            "the prune only evicts: the run still holds a message, so it stays reported"
        );
        // The first message of a new run lifts the report on the event path (its own
        // count is below the threshold), so a new run of hash 77 fires again.
        assert!(detector.on_message(message(T + 12, 77)).is_empty());
        assert!(detector.on_message(message(T + 13, 77)).is_empty());
        assert_eq!(
            codes(&detector.on_message(message(T + 14, 77))),
            vec!["repeat_spam"],
            "the pruned run must fire again"
        );
    }

    #[test]
    fn the_reported_state_belongs_to_one_hash_and_not_to_the_user() {
        // Two hashes of the SAME user are two runs. Each run is reported on its own.
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2"), (KEY_REPEAT_WINDOW_SECS, "10")]);
        let mut detector = Detector::new(settings);
        assert!(detector.on_message(message(T, 11)).is_empty());
        assert_eq!(
            codes(&detector.on_message(message(T + 1, 11))),
            vec!["repeat_spam"]
        );
        assert!(detector.on_message(message(T + 2, 22)).is_empty());
        assert_eq!(
            codes(&detector.on_message(message(T + 3, 22))),
            vec!["repeat_spam"],
            "the second hash has its own run"
        );
        // The first run is still reported, so it stays silent.
        assert!(
            detector.on_message(message(T + 4, 11)).is_empty(),
            "the run of hash 11 is already reported"
        );
    }

    #[test]
    fn an_account_older_than_the_u32_range_is_not_a_new_account() {
        // The age in days does not fit in a u32 for an account that is more than
        // 4,294,967,296 days old. The age must NOT wrap around: a wrapped age would
        // look like a young account.
        let settings = observe_with(&[(KEY_NEW_ACCOUNT_DAYS, "7")]);
        let mut detector = Detector::new(settings);
        let ancient = (4_294_967_296i64 + 3).saturating_mul(SECONDS_PER_DAY);
        let event = join_with_account(T, T.saturating_sub(ancient));
        assert!(
            detector.on_join(event).is_empty(),
            "an account older than the u32 range is not a new account"
        );
    }

    #[test]
    fn an_account_age_of_the_largest_i64_is_not_a_new_account() {
        let settings = observe_with(&[(KEY_NEW_ACCOUNT_DAYS, "365")]);
        let mut detector = Detector::new(settings);
        let event = join_with_account(T, i64::MIN);
        assert!(
            detector.on_join(event).is_empty(),
            "the oldest possible account age is not a new account"
        );
    }

    #[test]
    fn a_future_join_does_not_silence_the_burst_detector() {
        // A join stamped in the future must not stretch the window forward, or one
        // bad timestamp turns the burst detector off for that guild forever.
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "3"), (KEY_JOIN_BURST_SECS, "30")]);
        let mut detector = Detector::new(settings);
        detector.on_join(join(T + 86_400));
        detector.prune(T);
        assert!(detector.on_join(join(T)).is_empty());
        assert!(detector.on_join(join(T + 1)).is_empty());
        assert_eq!(
            codes(&detector.on_join(join(T + 2))),
            vec!["join_burst"],
            "the burst must still fire"
        );
    }

    #[test]
    fn a_future_join_does_not_stretch_the_window_of_a_guild_that_keeps_its_joins() {
        // The guild keeps a join that is inside the window, so the guild state stays
        // and the anchor has to be reset to the newest TRUSTED join. Without the
        // reset the stale future anchor would narrow the window and swallow the
        // oldest join.
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "3"), (KEY_JOIN_BURST_SECS, "30")]);
        let mut detector = Detector::new(settings);
        detector.on_join(join(T));
        // A join a few seconds in the future is still inside the window, so the join
        // at T survives and the anchor moves to the future time.
        detector.on_join(join(T + 5));
        assert_eq!(detector.newest_recent_join(GUILD), Some(T + 5));
        // The prune is told that the current time is T + 3, so the join at T + 5 is
        // not trusted and is dropped, and the anchor falls back to the join at T.
        detector.prune(T + 3);
        assert_eq!(detector.recent_join_count(GUILD), 1);
        assert_eq!(
            detector.newest_recent_join(GUILD),
            Some(T),
            "the anchor must fall back to the newest trusted join"
        );
        // A join that is 28 seconds old is inside the window anchored on T (the
        // window is 30 seconds wide) and outside the window anchored on T + 5. It
        // must be remembered, or the stale anchor silently narrowed the window.
        detector.on_join(join(T - 28));
        assert_eq!(
            detector.recent_join_count(GUILD),
            2,
            "the join 28 seconds old is inside the window anchored on the trusted join"
        );
        // The window is anchored on the trusted join at T, so the third join inside
        // it completes a burst.
        assert_eq!(
            codes(&detector.on_join(join(T + 1))),
            vec!["join_burst"],
            "the burst must still fire"
        );
    }

    #[test]
    fn a_join_stamped_at_the_largest_i64_does_not_silence_the_burst_detector() {
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "3"), (KEY_JOIN_BURST_SECS, "30")]);
        let mut detector = Detector::new(settings);
        detector.on_join(join(i64::MAX));
        detector.prune(T);
        assert!(detector.on_join(join(T)).is_empty());
        assert!(detector.on_join(join(T + 1)).is_empty());
        assert_eq!(
            codes(&detector.on_join(join(T + 2))),
            vec!["join_burst"],
            "the burst must still fire"
        );
    }

    #[test]
    fn a_future_message_does_not_silence_the_spam_detector() {
        // The same rule on the message path: a message stamped in the future must not
        // keep the user's window from advancing.
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "3"), (KEY_REPEAT_WINDOW_SECS, "20")]);
        let mut detector = Detector::new(settings);
        detector.on_message(message(T + 86_400, 99));
        detector.prune(T);
        assert!(detector.on_message(message(T, 99)).is_empty());
        assert!(detector.on_message(message(T + 1, 99)).is_empty());
        assert_eq!(
            codes(&detector.on_message(message(T + 2, 99))),
            vec!["repeat_spam"],
            "the run must still fire"
        );
    }

    #[test]
    fn a_future_message_does_not_stretch_the_window_of_a_user_that_keeps_its_messages() {
        // The user keeps a message that is inside the window, so the user state
        // stays and the anchor has to be reset to the newest TRUSTED message.
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "3"), (KEY_REPEAT_WINDOW_SECS, "20")]);
        let mut detector = Detector::new(settings);
        detector.on_message(message(T, 99));
        // A message a few seconds in the future is still inside the window, so the
        // message at T survives and the anchor moves to the future time.
        detector.on_message(message(T + 5, 99));
        // The prune is told that the current time is T + 3, so the message at T + 5 is
        // not trusted and is dropped, and the anchor falls back to the message at T.
        detector.prune(T + 3);
        assert_eq!(detector.observation_count(GUILD, USER), 1);
        // A message that is 18 seconds old is inside the window anchored on T (the
        // window is 20 seconds wide) and outside the window anchored on T + 5. It
        // must be remembered, or the stale anchor silently narrowed the window.
        detector.on_message(message(T - 18, 99));
        assert_eq!(
            detector.observation_count(GUILD, USER),
            2,
            "the message 18 seconds old is inside the window anchored on the trusted one"
        );
        // The window is anchored on the trusted message at T, so the third message
        // of that hash inside it completes a run.
        assert_eq!(
            codes(&detector.on_message(message(T + 1, 99))),
            vec!["repeat_spam"],
            "the run must still fire"
        );
    }

    #[test]
    fn the_detector_debug_output_carries_no_id_and_no_hash() {
        // The card requires that no id, hash or user content reaches a Debug output.
        // The hash is printed in DECIMAL by the derived Debug, so the sentinel has to
        // look for the decimal spelling and not for the hex spelling. The guild id
        // and the channel id are checked too, because the detector holds the guild
        // ids as the keys of its guild table.
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2"), (KEY_MASS_MENTION_COUNT, "2")]);
        let mut detector = Detector::new(settings);
        let mut message_event = message(T, 0xDEAD_BEEF_CAFE_BABE);
        message_event.user_id = 4_242_424_242_424_242_424;
        message_event.mention_count = 50;
        let _ = detector.on_message(message_event);
        let mut join_event = join_with_account(T, T - SECONDS_PER_DAY);
        join_event.user_id = 4_242_424_242_424_242_424;
        let _ = detector.on_join(join_event);
        let shown = format!("{detector:?}");
        assert!(!shown.contains("4242424242424242424"), "{shown}");
        assert!(!shown.contains("16045690984503098046"), "{shown}");
        assert!(!shown.contains("DEADBEEF"), "{shown}");
        assert!(!shown.contains("900000000000000001"), "{shown}");
        assert!(!shown.contains("900000000000000003"), "{shown}");
    }

    #[test]
    fn the_join_event_debug_output_carries_no_id() {
        let event = join_with_account(T, T - SECONDS_PER_DAY);
        let shown = format!("{event:?}");
        assert!(!shown.contains("900000000000000010"), "{shown}");
        assert!(!shown.contains("900000000000000001"), "{shown}");
        assert!(!shown.contains("900000000000000003"), "{shown}");
    }

    #[test]
    fn the_message_event_debug_output_carries_no_id_and_no_hash() {
        let mut event = message(T, 0xDEAD_BEEF_CAFE_BABE);
        event.user_id = 4_242_424_242_424_242_424;
        let shown = format!("{event:?}");
        assert!(!shown.contains("4242424242424242424"), "{shown}");
        assert!(!shown.contains("16045690984503098046"), "{shown}");
        assert!(!shown.contains("DEADBEEF"), "{shown}");
    }

    #[test]
    fn the_guild_table_stays_bounded_under_a_flood_of_guilds() {
        // A hostile stream can carry a different guild id on every event. The guild
        // table must not grow without limit.
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "2")]);
        let mut detector = Detector::new(settings);
        for index in 0..100_000u64 {
            let mut event = join(T + index as i64);
            event.guild_id = 800_000_000_000_000_000 + index;
            detector.on_join(event);
        }
        assert!(
            detector.tracked_guild_count() <= MAX_TRACKED_GUILDS,
            "tracked guilds {} exceed the cap",
            detector.tracked_guild_count()
        );
    }

    #[test]
    fn a_prune_drops_the_guild_states_that_hold_nothing() {
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "2")]);
        let mut detector = Detector::new(settings);
        for index in 0..10u64 {
            let mut event = join(T + index as i64);
            event.guild_id = 800_000_000_000_000_000 + index;
            detector.on_join(event);
        }
        assert_eq!(detector.tracked_guild_count(), 10);
        detector.prune(T + 10_000);
        assert_eq!(
            detector.tracked_guild_count(),
            0,
            "a guild with no join left must be dropped"
        );
    }

    #[test]
    fn the_oldest_guild_is_dropped_first_when_the_guild_cap_is_reached() {
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "2")]);
        let mut detector = Detector::new(settings);
        // The cap is spelled out here on purpose: a test that reads the constant
        // cannot see the constant change.
        for index in 0..266u64 {
            let mut event = join(T + index as i64);
            event.guild_id = 800_000_000_000_000_000 + index;
            detector.on_join(event);
        }
        assert_eq!(detector.tracked_guild_count(), 256);
        assert_eq!(
            detector.recent_join_count(800_000_000_000_000_000),
            0,
            "the oldest guild is the one that was dropped"
        );
        assert_eq!(
            detector.recent_join_count(800_000_000_000_000_000 + 265),
            1,
            "the newest guild is kept"
        );
    }

    // ---- regression: the qa-3 round 2 probes -------------------------------

    /// The number of findings with this code in a list of findings.
    fn count_code(findings: &[Finding], code: &str) -> usize {
        findings
            .iter()
            .filter(|finding| finding.code() == code)
            .count()
    }

    #[test]
    fn a_steady_spammer_gets_exactly_one_finding() {
        // The same message every 5 seconds. The window is 20 seconds wide and the
        // threshold is 5, so the run never leaves the window: the count stays at the
        // threshold for every message after the fifth. The one-finding rule says the
        // detector reports the run ONCE, so a steady spammer must not produce one
        // alert per message.
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "5"), (KEY_REPEAT_WINDOW_SECS, "20")]);
        let mut detector = Detector::new(settings);
        let mut findings = Vec::new();
        for index in 0..13i64 {
            let found = detector.on_message(message(T + 5 * index, 0xAAAA));
            findings.push(count_code(&found, "repeat_spam"));
        }
        assert_eq!(
            findings.iter().sum::<usize>(),
            1,
            "a steady spammer must be reported once, not once per message"
        );
    }

    #[test]
    fn a_steady_joiner_gets_exactly_one_finding() {
        // The same on the join path: a join every 4 seconds with a 30 second window
        // and a threshold of 8. The burst must be reported once.
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "8"), (KEY_JOIN_BURST_SECS, "30")]);
        let mut detector = Detector::new(settings);
        let mut findings = Vec::new();
        for index in 0..30i64 {
            let found = detector.on_join(join(T + 4 * index));
            findings.push(count_code(&found, "join_burst"));
        }
        assert_eq!(
            findings.iter().sum::<usize>(),
            1,
            "a steady stream of joins must be reported once"
        );
    }

    #[test]
    fn a_future_join_does_not_silence_the_burst_detector_without_a_prune() {
        // A join stamped a day in the future must not switch the burst detector off
        // for that guild. The caller is not required to prune before every event, so
        // the event path itself has to stay safe.
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "8"), (KEY_JOIN_BURST_SECS, "30")]);
        let mut detector = Detector::new(settings);
        detector.on_join(join(T + 86_400));
        let mut findings = Vec::new();
        for index in 0..20i64 {
            let found = detector.on_join(join(T + index));
            findings.push(count_code(&found, "join_burst"));
        }
        assert_eq!(
            findings.iter().sum::<usize>(),
            1,
            "the burst must still fire exactly once"
        );
    }

    #[test]
    fn a_future_message_does_not_silence_the_spam_detector_without_a_prune() {
        // The same rule on the message path.
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "5"), (KEY_REPEAT_WINDOW_SECS, "20")]);
        let mut detector = Detector::new(settings);
        detector.on_message(message(T + 86_400, 0xBBBB));
        let mut findings = Vec::new();
        for index in 0..10i64 {
            let found = detector.on_message(message(T + index, 0xAAAA));
            findings.push(count_code(&found, "repeat_spam"));
        }
        assert_eq!(
            findings.iter().sum::<usize>(),
            1,
            "the run must still fire exactly once"
        );
    }

    #[test]
    fn a_future_join_does_not_erase_the_real_joins_of_its_window() {
        // Seven real joins, then one join stamped a day in the future, then a prune
        // that tells the detector the current time. The bad timestamp must not
        // destroy the seven real joins, or eight real joins inside nine seconds are
        // never seen as a burst.
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "8"), (KEY_JOIN_BURST_SECS, "30")]);
        let mut detector = Detector::new(settings);
        for index in 0..7i64 {
            assert!(detector.on_join(join(T + index)).is_empty());
        }
        detector.on_join(join(T + 86_400));
        detector.prune(T + 7);
        let found = detector.on_join(join(T + 8));
        assert_eq!(
            count_code(&found, "join_burst"),
            1,
            "eight real joins inside nine seconds are a burst"
        );
    }

    #[test]
    fn a_future_message_does_not_erase_the_real_messages_of_its_window() {
        // The same rule on the message path: four real messages of one hash, one
        // message stamped a day in the future, a prune, and then the fifth real
        // message. The bad timestamp must not destroy the four real messages.
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "5"), (KEY_REPEAT_WINDOW_SECS, "20")]);
        let mut detector = Detector::new(settings);
        for index in 0..4i64 {
            assert!(detector.on_message(message(T + index, 0xAAAA)).is_empty());
        }
        detector.on_message(message(T + 86_400, 0xBBBB));
        detector.prune(T + 4);
        let found = detector.on_message(message(T + 5, 0xAAAA));
        assert_eq!(
            count_code(&found, "repeat_spam"),
            1,
            "five real messages of one hash are a run"
        );
    }

    #[test]
    fn a_future_join_between_prunes_re_arms_the_burst_but_keeps_the_real_joins() {
        // The documented limit: the stamp has an empty window of its own, so it
        // re-arms the burst and one more finding can follow. The real joins
        // before it are kept, and the next prune drops the stamp.
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "8"), (KEY_JOIN_BURST_SECS, "30")]);
        let mut detector = Detector::new(settings);
        let mut fired = 0;
        for index in 0..8i64 {
            fired += count_code(&detector.on_join(join(T + index)), "join_burst");
        }
        assert_eq!(fired, 1);
        detector.on_join(join(T + 86_400));
        assert_eq!(
            detector.recent_join_count(GUILD),
            1,
            "the stamp is the newest"
        );
        assert_eq!(
            detector.oldest_recent_join(GUILD),
            Some(T),
            "real joins kept"
        );
        let again = count_code(&detector.on_join(join(T + 8)), "join_burst");
        assert_eq!(again, 1, "the documented limit: one more finding");
        detector.prune(T + 9);
        assert_eq!(detector.newest_recent_join(GUILD), Some(T + 8));
    }

    // ---- regression: the qa-3 round 3 findings -----------------------------

    /// Feeds one message every 5 seconds and calls `prune` with the given clock rule.
    fn steady_spam_findings(prune_every: Option<i64>, prune_before_each: bool) -> usize {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "5"), (KEY_REPEAT_WINDOW_SECS, "20")]);
        let mut detector = Detector::new(settings);
        let mut fired = 0;
        for second in 0..=65i64 {
            let now = T + second;
            if prune_every.is_some_and(|every| second % every == 0) {
                detector.prune(now);
            }
            if second % 5 == 0 {
                if prune_before_each {
                    detector.prune(now);
                }
                fired += count_code(&detector.on_message(message(now, 0xAAAA)), "repeat_spam");
            }
        }
        fired
    }

    /// The same for joins: one every 4 seconds, 8 inside 30 seconds.
    fn steady_join_findings(prune_every: Option<i64>, prune_before_each: bool) -> usize {
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "8"), (KEY_JOIN_BURST_SECS, "30")]);
        let mut detector = Detector::new(settings);
        let mut fired = 0;
        for second in 0..=120i64 {
            let now = T + second;
            if prune_every.is_some_and(|every| second % every == 0) {
                detector.prune(now);
            }
            if second % 4 == 0 {
                if prune_before_each {
                    detector.prune(now);
                }
                fired += count_code(&detector.on_join(join(now)), "join_burst");
            }
        }
        fired
    }

    #[test]
    fn a_steady_spammer_is_reported_once_when_the_caller_prunes_before_every_message() {
        assert_eq!(steady_spam_findings(None, true), 1);
    }

    #[test]
    fn a_steady_joiner_is_reported_once_when_the_caller_prunes_before_every_join() {
        assert_eq!(steady_join_findings(None, true), 1);
    }

    #[test]
    fn a_steady_spammer_is_reported_once_under_a_timer_prune() {
        assert_eq!(steady_spam_findings(Some(1), false), 1, "1 s timer");
        assert_eq!(steady_spam_findings(Some(10), false), 1, "10 s timer");
        assert_eq!(steady_spam_findings(None, false), 1, "no prune");
    }

    #[test]
    fn a_steady_joiner_is_reported_once_under_a_timer_prune() {
        assert_eq!(steady_join_findings(Some(1), false), 1, "1 s timer");
        assert_eq!(steady_join_findings(Some(10), false), 1, "10 s timer");
        assert_eq!(steady_join_findings(None, false), 1, "no prune");
    }

    #[test]
    fn a_late_join_does_not_re_arm_the_burst() {
        // A burst, then one join stamped long before it, then one real join. The late
        // stamp has a window of its own that holds one join, but it is earlier than
        // the reported burst, so it must not lift the report.
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "3"), (KEY_JOIN_BURST_SECS, "10")]);
        let mut detector = Detector::new(settings);
        let mut fired = 0;
        for index in 0..3i64 {
            fired += count_code(&detector.on_join(join(T + index)), "join_burst");
        }
        assert_eq!(fired, 1);
        detector.on_join(join(T - 1_000));
        fired += count_code(&detector.on_join(join(T + 3)), "join_burst");
        assert_eq!(fired, 1, "one burst, one finding");
    }

    #[test]
    fn a_late_message_does_not_re_arm_the_run() {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "3"), (KEY_REPEAT_WINDOW_SECS, "10")]);
        let mut detector = Detector::new(settings);
        let mut fired = 0;
        for index in 0..3i64 {
            fired += count_code(&detector.on_message(message(T + index, 5)), "repeat_spam");
        }
        assert_eq!(fired, 1);
        // The late message carries the SAME hash as the run.
        detector.on_message(message(T - 1_000, 5));
        fired += count_code(&detector.on_message(message(T + 3, 5)), "repeat_spam");
        assert_eq!(fired, 1, "one run, one finding");
    }

    #[test]
    fn repeated_late_joins_cannot_multiply_the_findings() {
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "3"), (KEY_JOIN_BURST_SECS, "10")]);
        let mut detector = Detector::new(settings);
        let mut fired = 0;
        for index in 0..3i64 {
            fired += count_code(&detector.on_join(join(T + index)), "join_burst");
        }
        for round in 0..10i64 {
            detector.on_join(join(T - 1_000 - round));
            fired += count_code(&detector.on_join(join(T + 3 + round)), "join_burst");
        }
        assert_eq!(fired, 1, "ten late stamps inside one window");
    }

    #[test]
    fn repeated_late_messages_cannot_multiply_the_findings() {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "3"), (KEY_REPEAT_WINDOW_SECS, "10")]);
        let mut detector = Detector::new(settings);
        let mut fired = 0;
        for index in 0..3i64 {
            fired += count_code(&detector.on_message(message(T + index, 5)), "repeat_spam");
        }
        for round in 0..10i64 {
            detector.on_message(message(T - 1_000 - round, 5));
            fired += count_code(
                &detector.on_message(message(T + 3 + round, 5)),
                "repeat_spam",
            );
        }
        assert_eq!(fired, 1, "ten late stamps inside one window");
    }

    #[test]
    fn a_prune_never_lifts_the_report_of_a_burst_that_still_holds_joins() {
        // Five of the eight joins are still inside the window after the prune. The
        // prune cannot know whether the next join keeps the window at the threshold,
        // so only the event path may lift the report.
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "8"), (KEY_JOIN_BURST_SECS, "30")]);
        let mut detector = Detector::new(settings);
        for index in 0..8i64 {
            detector.on_join(join(T + index));
        }
        detector.prune(T + 33);
        assert_eq!(detector.recent_join_count(GUILD), 5);
        assert!(!detector.burst_is_armed(GUILD), "the prune must not re-arm");
    }

    #[test]
    fn a_prune_never_lifts_the_report_of_a_run_that_still_holds_messages() {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "5"), (KEY_REPEAT_WINDOW_SECS, "20")]);
        let mut detector = Detector::new(settings);
        for index in 0..5i64 {
            detector.on_message(message(T + index, 0xAAAA));
        }
        detector.prune(T + 22);
        // The window [T + 2, T + 22] keeps three of the five messages.
        assert_eq!(detector.observation_count(GUILD, USER), 3);
        assert!(
            !detector.spam_is_armed(GUILD, USER),
            "the prune must not re-arm"
        );
        assert!(detector.spam_run_is_reported(GUILD, USER, 0xAAAA));
    }

    #[test]
    fn a_future_stamp_does_not_keep_the_report_after_the_prune_drops_it() {
        // Three joins stamped a day ahead complete a burst; the report is anchored on
        // that stamp. Once the prune drops the stamps, real joins must lift it.
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "3"), (KEY_JOIN_BURST_SECS, "10")]);
        let mut detector = Detector::new(settings);
        detector.on_join(join(T));
        for index in 0..3i64 {
            detector.on_join(join(T + 86_400 + index));
        }
        detector.prune(T + 1);
        let mut fired = 0;
        for index in 2..6i64 {
            fired += count_code(&detector.on_join(join(T + index)), "join_burst");
        }
        assert_eq!(fired, 1, "the real burst of four joins is reported");
    }

    #[test]
    fn one_user_flooding_pairs_keeps_the_reported_list_bounded_without_a_prune() {
        // Every pair of messages shares a hash and completes a run of two, so every
        // pair adds one reported run. The list must be trimmed on the event path.
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2")]);
        let mut detector = Detector::new(settings);
        for index in 0..100_000u64 {
            detector.on_message(message(T + index as i64, index / 2));
        }
        let state = &detector.users[&(GUILD, USER)];
        assert!(state.observations.len() <= MAX_REPEAT_OBSERVATIONS_PER_USER);
        assert!(
            state.reported.len() <= MAX_REPEAT_OBSERVATIONS_PER_USER,
            "reported list holds {} entries",
            state.reported.len()
        );
        // Every reported run still has an observation: no stale entry is kept.
        for (hash, _) in &state.reported {
            assert!(state.observations.iter().any(|(_, seen)| seen == hash));
        }
    }

    #[test]
    fn a_cap_drop_keeps_the_report_of_a_run_that_still_has_a_message() {
        // The cap drops the oldest message of a reported run but the run keeps one
        // more. Its report must stay, or the same run would fire a second time.
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2"), (KEY_REPEAT_WINDOW_SECS, "600")]);
        let mut detector = Detector::new(settings);
        let mut fired = 0;
        fired += count_code(&detector.on_message(message(T, 7)), "repeat_spam");
        fired += count_code(&detector.on_message(message(T + 1, 7)), "repeat_spam");
        assert_eq!(fired, 1);
        for index in 0..MAX_REPEAT_OBSERVATIONS_PER_USER as i64 - 1 {
            detector.on_message(message(T + 2 + index, 1_000 + index as u64));
        }
        assert_eq!(
            detector.observation_count(GUILD, USER),
            MAX_REPEAT_OBSERVATIONS_PER_USER
        );
        assert!(detector.spam_run_is_reported(GUILD, USER, 7));
        fired += count_code(&detector.on_message(message(T + 300, 7)), "repeat_spam");
        assert_eq!(fired, 1, "the same run must not fire again");
    }

    #[test]
    fn a_cap_drop_of_another_hash_keeps_the_report_of_a_live_run() {
        // The cap drops (T, 9), the only message of hash 9. The report of run 7 is
        // another hash and must stay: one finding in all, not a second one.
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "2"), (KEY_REPEAT_WINDOW_SECS, "600")]);
        let mut detector = Detector::new(settings);
        let mut fired = 0;
        fired += count_code(&detector.on_message(message(T, 9)), "repeat_spam");
        fired += count_code(&detector.on_message(message(T + 1, 7)), "repeat_spam");
        fired += count_code(&detector.on_message(message(T + 2, 7)), "repeat_spam");
        for index in 0..253i64 {
            fired += count_code(
                &detector.on_message(message(T + 3 + index, 1_000 + index as u64)),
                "repeat_spam",
            );
        }
        assert_eq!(
            detector.observation_count(GUILD, USER),
            MAX_REPEAT_OBSERVATIONS_PER_USER
        );
        fired += count_code(&detector.on_message(message(T + 300, 7)), "repeat_spam");
        assert_eq!(fired, 1);
    }

    #[test]
    fn a_cap_active_stream_gives_the_same_findings_with_and_without_a_prune() {
        // 2 messages a second for 500 s, one user, window 60 s: the 256-message cap
        // is hit when nothing prunes. Some hashes rotate (about 400), some repeat.
        let settings = tiny_settings(8, 30, 3, 60);
        let stream: Vec<Ev> = (0..1_000u64)
            .map(|i| {
                let hash = if i % 10 < 3 {
                    5_000 + (i / 10) % 4
                } else {
                    i % 400
                };
                Ev::Msg(T + (i / 2) as i64, 0, hash)
            })
            .collect();
        let mut plain = Detector::new(settings);
        let mut plain_seen = Vec::new();
        for (index, event) in stream.iter().enumerate() {
            feed(&mut plain, index, *event, &mut plain_seen);
        }
        assert_eq!(
            plain.users[&(GUILD, USER)].observations.len(),
            MAX_REPEAT_OBSERVATIONS_PER_USER,
            "the message cap must be hit without a prune"
        );
        let mut pruned = Detector::new(settings);
        let mut pruned_seen = Vec::new();
        let mut last: Option<i64> = None;
        for (index, event) in stream.iter().enumerate() {
            if let Some(stamp) = last {
                pruned.prune(stamp);
            }
            feed(&mut pruned, index, *event, &mut pruned_seen);
            last = Some(event.at());
        }
        assert!(!plain_seen.is_empty());
        assert_eq!(plain_seen, pruned_seen);
    }

    #[test]
    fn a_future_message_stamp_does_not_keep_the_run_report_after_the_prune() {
        let mut detector = Detector::new(observe_settings());
        let mut fired = 0;
        for index in 0..5i64 {
            fired += count_code(&detector.on_message(message(T + index, 7)), "repeat_spam");
        }
        assert_eq!(fired, 1);
        for index in 0..5i64 {
            detector.on_message(message(T + 86_400 + index, 7));
        }
        detector.prune(T + 6);
        let mut later = 0;
        later += count_code(&detector.on_message(message(T + 7, 7)), "repeat_spam");
        for index in 40..45i64 {
            later += count_code(&detector.on_message(message(T + index, 7)), "repeat_spam");
        }
        assert_eq!(later, 1, "the real run after the prune is reported");
    }

    #[test]
    fn a_late_cluster_that_reaches_the_threshold_does_not_move_the_join_anchor_back() {
        let settings = observe_with(&[(KEY_JOIN_BURST_COUNT, "3"), (KEY_JOIN_BURST_SECS, "10")]);
        let mut detector = Detector::new(settings);
        let mut fired = 0;
        for offset in [10, 11, 12, -20, -19, -18, 5, 13] {
            fired += count_code(&detector.on_join(join(T + offset)), "join_burst");
        }
        assert_eq!(fired, 1, "a late cluster must not re-arm the burst");
    }

    #[test]
    fn a_late_cluster_that_reaches_the_threshold_does_not_move_the_run_anchor_back() {
        let settings = observe_with(&[(KEY_REPEAT_COUNT, "3"), (KEY_REPEAT_WINDOW_SECS, "10")]);
        let mut detector = Detector::new(settings);
        let mut fired = 0;
        for offset in [10, 11, 12, -20, -19, -18, 5, 13] {
            fired += count_code(&detector.on_message(message(T + offset, 7)), "repeat_spam");
        }
        assert_eq!(fired, 1, "a late cluster must not re-arm the run");
    }

    // -----------------------------------------------------------------------
    // Mutation evidence.
    //
    // Each line below is one deliberate mutation of this file and the test that
    // catches it. Every mutant was applied to this file, the suite was run, and
    // the mutant was restored afterwards; all 28 were caught.
    //
    // M1  join burst threshold `count < threshold` -> `count <= threshold`
    //       a_join_burst_fires_at_exactly_the_threshold
    // M2  mass mention threshold `>=` -> `>`
    //       a_mass_mention_fires_at_exactly_the_threshold
    // M3  repeat spam threshold `count < threshold` -> `count <= threshold`
    //       a_repeat_spam_fires_at_exactly_the_threshold
    // M4  new account threshold `age_days < N` -> `age_days <= N`
    //       an_account_exactly_at_the_threshold_age_is_not_new
    // M5  join window edge `*at >= cutoff` -> `*at > cutoff`
    //       a_join_burst_window_slides_forward
    // M6  spam window edge `*at >= cutoff` -> `*at > cutoff`
    //       a_message_exactly_at_the_window_edge_still_counts
    // M7  join one-finding rule: the `burst_reported` guard removed
    //       a_join_burst_fires_once_and_stays_silent_until_the_window_empties
    // M8  spam one-finding rule: the `spam_reported` guard removed
    //       a_repeat_spam_fires_once_and_stays_silent_until_the_window_resets
    // M9  guild scoping: the join state keyed by a constant guild
    //       two_guilds_never_count_each_others_joins
    // M10 bot filter on the join path removed
    //       a_bot_join_is_ignored
    // M11 bot filter on the message path removed
    //       a_bot_message_is_ignored
    // M12 user scoping: the spam state keyed by the user alone
    //       two_different_users_do_not_combine_into_repeat_spam
    // M13 zero guild id filter removed
    //       a_zero_id_event_is_ignored
    // M14 off mode: the `is_off` guard removed
    //       an_off_detector_finds_nothing_and_stores_nothing
    // M15 spam hash filter: any hash counts as the same run
    //       two_different_hashes_do_not_combine_into_repeat_spam
    // M16 the user cap never evicts
    //       the_oldest_tracked_user_is_dropped_first_when_the_user_cap_is_reached
    // M17 the join cap never evicts
    //       the_join_cap_keeps_the_newest_joins
    // M18 the observation cap never evicts
    //       the_observation_cap_is_reached_and_the_oldest_is_dropped
    // M19 prune: the join window edge becomes open
    //       a_prune_keeps_a_join_exactly_at_the_window_edge
    // M20 out of order join: an old join is remembered and counted
    //       a_seeded_sweep_matches_the_naive_join_model
    // M21 out of order message: an old message is remembered and counted
    //       an_out_of_order_message_outside_the_window_is_not_remembered
    // M22 settings: an out of range value clamped instead of refused
    //       a_value_one_outside_the_bound_is_refused
    // M23 settings: a malformed value repaired instead of refused
    //       a_malformed_value_is_refused
    // M24 mode: an unrecognised mode turns the detectors on
    //       an_unrecognised_mode_is_off
    // M25 mode: the mode key is never read, so everything stays off
    //       the_mode_key_is_read_through_the_lookup
    // M26 a future account creation becomes a new account
    //       a_future_account_creation_is_never_a_new_account
    // M27 the mass mention threshold raised by one
    //       a_mass_mention_fires_at_exactly_the_threshold
    // M28 the account age measured in hours instead of whole days
    //       the_account_age_is_measured_in_whole_days
    //
    // The mutations of the second round (the qa-3 round 1 findings). Each one was
    // applied to this file, the suite was run, and the mutant was restored
    // afterwards; all 32 were caught.
    //
    // M29 the event path no longer re-arms the runs that dropped below the threshold
    //       a_filler_hash_does_not_re_arm_the_repeat_spam_detector
    // M30 the account age wraps through `as u32` again
    //       an_account_older_than_the_u32_range_is_not_a_new_account
    // M31 the prune keeps the joins stamped after `now`
    //       a_future_join_does_not_silence_the_burst_detector
    // M32 the prune does not reset the guild anchor
    //       a_future_join_does_not_stretch_the_window_of_a_guild_that_keeps_its_joins
    // M33 the prune keeps the observations stamped after `now`
    //       a_future_message_does_not_silence_the_spam_detector
    // M34 the guild table has no cap
    //       the_guild_table_stays_bounded_under_a_flood_of_guilds
    // M35 the prune never drops the empty guild states
    //       a_prune_drops_the_guild_states_that_hold_nothing
    // M36 the detector Debug prints the guild ids again
    //       the_detector_debug_output_carries_no_id_and_no_hash
    // M37 the join event Debug prints the ids again
    //       the_join_event_debug_output_carries_no_id
    // M38 the message event Debug prints the hash again
    //       the_message_event_debug_output_carries_no_id_and_no_hash
    // M39 the mode parser accepts `observe` again
    //       an_unrecognised_mode_is_off
    // M40 the re-arm runs after the new message is counted
    //       a_filler_hash_does_not_re_arm_the_repeat_spam_detector
    // M41 the reported state is per user again
    //       the_reported_state_belongs_to_one_hash_and_not_to_the_user
    // M42 the guild eviction never happens
    //       the_oldest_guild_is_dropped_first_when_the_guild_cap_is_reached
    // M43 the run length counts every hash
    //       two_different_hashes_do_not_combine_into_repeat_spam
    // M44 the account age is measured in hours
    //       the_account_age_is_measured_in_whole_days
    // M45 the prune does not re-arm the dropped runs
    //       a_prune_arms_the_run_of_a_hash_whose_run_emptied
    // M46 the account age cast saturates to zero instead of the maximum
    //       an_account_older_than_the_u32_range_is_not_a_new_account
    // M47 the per-hash reported check is removed
    //       the_reported_state_belongs_to_one_hash_and_not_to_the_user
    // M48 the guild cap is one guild too small
    //       the_oldest_guild_is_dropped_first_when_the_guild_cap_is_reached
    // M49 the prune does not reset the user anchor
    //       a_future_message_does_not_stretch_the_window_of_a_user_that_keeps_its_messages
    // M50 the re-arm keeps a run that dropped below the threshold
    //       a_prune_arms_the_run_of_a_hash_whose_run_emptied
    // M51 the run length is off by one
    //       a_repeat_spam_fires_at_exactly_the_threshold
    // M52 the bot filter is removed from the message path
    //       a_bot_message_is_ignored
    // M53 the bot filter is removed from the join path
    //       a_bot_join_is_ignored
    // M54 the zero channel id filter is removed from the join path
    //       a_zero_id_event_is_ignored
    // M55 the mass mention threshold becomes exclusive
    //       a_mass_mention_fires_at_exactly_the_threshold
    // M56 the join burst threshold becomes exclusive
    //       a_join_burst_fires_at_exactly_the_threshold
    // M57 the new account threshold becomes inclusive
    //       an_account_exactly_at_the_threshold_age_is_not_new
    // M58 the repeat spam threshold becomes exclusive
    //       a_repeat_spam_fires_at_exactly_the_threshold
    // M59 the join window edge becomes open
    //       a_join_burst_window_slides_forward
    // M60 the spam window edge becomes open
    //       a_message_exactly_at_the_window_edge_still_counts
    //
    // The mutations of the third round (the qa-3 round 2 findings). Each one was
    // applied to this file, the suite was run, and the mutant was restored
    // afterwards; all 42 were caught.
    //
    // M61 the join window is anchored on the guild instead of the event
    //       a_join_burst_fires_once_and_stays_silent_until_the_window_empties
    // M62 the join window counts the events after the event as well
    //       a_seeded_sweep_matches_the_naive_join_model
    // M63 the join window drops its lower edge
    //       a_join_burst_window_slides_forward
    // M64 the join window drops its upper edge
    //       a_future_join_does_not_erase_the_real_joins_of_its_window
    // M65 the burst threshold becomes exclusive
    //       a_future_join_does_not_erase_the_real_joins_of_its_window
    // M66 the one-finding rule on the join path is removed
    //       a_future_join_does_not_silence_the_burst_detector_without_a_prune
    // M67 the burst is never re-armed
    //       a_join_burst_fires_once_and_stays_silent_until_the_window_empties
    // M68 the spam run length counts the events after the event as well
    //       a_seeded_sweep_matches_the_naive_models_across_two_guilds
    // M69 the spam run length drops its lower edge
    //       a_message_exactly_at_the_window_edge_still_counts
    // M70 the spam threshold becomes exclusive
    //       a_filler_hash_does_not_re_arm_the_repeat_spam_detector
    // M71 the re-arm happens before the new message is counted
    //       a_filler_hash_does_not_re_arm_the_repeat_spam_detector
    // M72 the per-hash re-arm is removed
    //       a_repeat_spam_fires_once_and_stays_silent_until_the_window_resets
    // M73 the one-finding rule on the message path is removed
    //       a_filler_hash_does_not_re_arm_the_repeat_spam_detector
    // M74 (superseded in round 4: the prune never re-arms; see M103 and M104)
    // M75 (superseded in round 4: the prune never re-arms; see M103 and M104)
    // M76 the prune keeps the joins stamped after now
    //       a_future_join_does_not_stretch_the_window_of_a_guild_that_keeps_its_joins
    // M77 the prune keeps the messages stamped after now
    //       a_future_message_does_not_stretch_the_window_of_a_user_that_keeps_its_messages
    // M78 the guild cap never evicts
    //       the_guild_table_stays_bounded_under_a_flood_of_guilds
    // M79 the user cap never evicts
    //       the_detector_keeps_its_memory_bounded_under_a_hostile_flood
    // M80 the join cap never evicts
    //       the_join_cap_keeps_the_newest_joins
    // M81 the message cap never evicts
    //       the_observation_cap_is_reached_and_the_oldest_is_dropped
    // M82 the guild scoping of the join state is removed
    //       a_future_join_does_not_stretch_the_window_of_a_guild_that_keeps_its_joins
    // M83 the user scoping of the spam state is removed
    //       a_future_message_does_not_stretch_the_window_of_a_user_that_keeps_its_messages
    // M84 the bot filter is removed from the join path
    //       a_bot_join_is_ignored
    // M85 the bot filter is removed from the message path
    //       a_bot_message_is_ignored
    // M86 the zero id filter is removed from the join path
    //       a_zero_id_event_is_ignored
    // M87 the mass mention threshold becomes exclusive
    //       a_mass_mention_fires_at_exactly_the_threshold
    // M88 the new account threshold becomes inclusive
    //       a_zero_new_account_days_disables_the_new_account_rule
    // M89 the account age wraps through `as u32` again
    //       an_account_older_than_the_u32_range_is_not_a_new_account
    // M90 the off mode is ignored on the join path
    //       an_off_detector_finds_nothing_and_stores_nothing
    // M91 the off mode is ignored on the message path
    //       an_off_detector_finds_nothing_and_stores_nothing
    // M92 the mode parser accepts `observe` again
    //       an_unrecognised_mode_is_off
    // M93 the settings clamp an out of range value
    //       a_value_one_outside_the_bound_is_refused
    // M94 the settings repair a malformed value
    //       a_malformed_value_is_refused
    // M95 the detector Debug prints the guild ids again
    //       the_detector_debug_output_carries_no_id_and_no_hash
    // M96 the message event Debug prints the hash again
    //       the_message_event_debug_output_carries_no_id_and_no_hash
    // M97 the finding Display prints the count as a hex word
    //       a_finding_display_shows_the_code_and_the_count_in_decimal
    // M98 the settings error Display grows a second clause
    //       a_settings_error_display_shows_the_key_and_the_reason_and_nothing_else
    // M99 the prune keeps the guild states that hold nothing
    //       a_prune_drops_the_guild_states_that_hold_nothing
    // M100 the prune keeps the users that hold nothing
    //       a_prune_drops_a_user_whose_window_emptied
    // M101 the oldest guild is not dropped first
    //       the_oldest_guild_is_dropped_first_when_the_guild_cap_is_reached
    // M102 the oldest user is not dropped first
    //       the_oldest_tracked_user_is_dropped_first_when_the_user_cap_is_reached
    //
    // The mutations of the fourth round (one schedule-independent re-arm rule). Each
    // was applied, the suite was run, and the mutant was restored afterwards.
    //
    // M103 the prune lifts the burst report
    //       a_prune_never_lifts_the_report_of_a_burst_that_still_holds_joins
    //       a_steady_joiner_is_reported_once_when_the_caller_prunes_before_every_join
    //       the_findings_are_identical_under_every_prune_schedule
    // M104 the prune lifts the run reports
    //       a_prune_never_lifts_the_report_of_a_run_that_still_holds_messages
    //       a_steady_spammer_is_reported_once_when_the_caller_prunes_before_every_message
    //       the_exhaustive_tiny_parameter_message_check_matches_the_reference
    // M105 the join window edge becomes open
    //       a_join_burst_window_slides_forward
    //       the_exhaustive_tiny_parameter_join_check_matches_the_reference
    // M106 the spam window edge becomes open
    //       a_message_exactly_at_the_window_edge_still_counts
    // M107 a late join lifts the burst report
    //       a_late_join_does_not_re_arm_the_burst
    // M108 a late message lifts the run report
    //       a_late_message_does_not_re_arm_the_run
    // M109 the join state is shared by every guild
    //       a_join_burst_fires_once_and_stays_silent_until_the_window_empties
    // M110 the spam state is shared by every guild
    //       a_future_message_does_not_stretch_the_window_of_a_user_that_keeps_its_messages
    // M111 the bot filter is removed from the join path
    //       a_bot_join_is_ignored
    // M112 the bot filter is removed from the message path
    //       a_bot_message_is_ignored
    //
    // The mutations of the fifth round. Each was applied, the suite was run, and the
    // mutant was restored afterwards.
    //
    // M113 the cap drain keeps the reported runs of dropped messages
    //       one_user_flooding_pairs_keeps_the_reported_list_bounded_without_a_prune
    // M114 the cap drain drops the report of a run that still has a message
    //       a_cap_drop_keeps_the_report_of_a_run_that_still_has_a_message
    // M115 the prune does not clamp the run anchor to `now`
    //       a_future_message_stamp_does_not_keep_the_run_report_after_the_prune
    // M116 a reported burst takes the late stamp as its anchor
    //       a_late_cluster_that_reaches_the_threshold_does_not_move_the_join_anchor_back
    // M117 a reported run takes the late stamp as its anchor
    //       a_late_cluster_that_reaches_the_threshold_does_not_move_the_run_anchor_back
    //
    // The mutation of the sixth round.
    //
    // M118 the cap drain keeps only the reports of the dropped hash (`!=` became `==`)
    //       a_cap_drop_of_another_hash_keeps_the_report_of_a_live_run and
    //       a_cap_active_stream_gives_the_same_findings_with_and_without_a_prune
}

// Shadow observation outcome.

/// What the caller knows about the accounts of one window; an exempt window is mapped onto
/// the bot guard the live detectors already apply, so the exemption is not restated here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActorFacts {
    /// Human members the raid rules apply to.
    Member,
    /// Exempt accounts, which the live detectors ignore.
    Exempt,
    /// The caller could not resolve the accounts (fail closed).
    Unknown,
}

/// The typed facts of one observed window. Plain values only: no id and no content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowFacts {
    /// Joins inside the join-burst window; `None` when the caller could not count them.
    JoinBurst {
        joins: Option<u32>,
        actor: ActorFacts,
    },
    /// One message that mentioned distinct users and roles.
    Mention {
        mentions: Option<u32>,
        actor: ActorFacts,
    },
}

/// The one outcome of observing a window; never carries an id, a hash or content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observation {
    /// The live policy would report this finding.
    Finding(Finding),
    /// The accounts are exempt, so the live policy reports nothing.
    SkipExempt,
    /// The window is below the configured threshold.
    SkipBelowThreshold,
    /// Facts were unknown or unusable, so nothing was decided (fail closed).
    RefuseFactsUnknown,
}

impl Observation {
    /// Stable machine-readable reason code for the shadow report.
    pub fn code(self) -> &'static str {
        match self {
            Self::Finding(_) => "finding",
            Self::SkipExempt => "skip:exempt",
            Self::SkipBelowThreshold => "skip:below_threshold",
            Self::RefuseFactsUnknown => "refuse:facts_unknown",
        }
    }
}

// Stand-in ids and stamps fed to the existing detector; none of them leaves this module.
// The account stamp is ten years before `OBSERVED_AT`, older than `MAX_NEW_ACCOUNT_DAYS`,
// so the new-account rule cannot fire on a synthetic join.
const OBSERVED_ID: u64 = 1;
const OBSERVED_AT: i64 = 1_000;
const OBSERVED_ACCOUNT_CREATED_AT: i64 = OBSERVED_AT - 3_650 * SECONDS_PER_DAY;

/// Observes one join burst or mention window and returns exactly one [`Observation`].
///
/// Reuses [`Detector::on_join`] and [`Detector::on_message`] on a fresh detector, so the
/// thresholds, the bot guard and the one-finding rule stay the existing policy's. An
/// unknown account, a switched-off configuration and an uncounted window are refusals; a
/// window that reports nothing is exempt when its accounts are exempt, below the threshold
/// otherwise. At most [`MAX_RECENT_JOINS_PER_GUILD`] synthetic joins are fed, which cannot
/// change a decision because every accepted threshold is below that cap.
pub fn observe_window(settings: &RaidSettings, facts: WindowFacts) -> Observation {
    let (actor, count) = match facts {
        WindowFacts::JoinBurst { joins, actor } => (actor, joins),
        WindowFacts::Mention { mentions, actor } => (actor, mentions),
    };
    if actor == ActorFacts::Unknown || settings.is_off() {
        return Observation::RefuseFactsUnknown;
    }
    let Some(count) = count else {
        return Observation::RefuseFactsUnknown;
    };
    // An exempt window is decided by the bot guard the live detectors already apply.
    let is_bot = actor == ActorFacts::Exempt;
    let mut detector = Detector::new(*settings);
    let finding = match facts {
        WindowFacts::JoinBurst { .. } => {
            let mut found = None;
            for _ in 0..count.min(MAX_RECENT_JOINS_PER_GUILD as u32) {
                let event = JoinEvent {
                    guild_id: OBSERVED_ID,
                    user_id: OBSERVED_ID,
                    channel_id: OBSERVED_ID,
                    is_bot,
                    at: OBSERVED_AT,
                    account_created_at: OBSERVED_ACCOUNT_CREATED_AT,
                };
                // The one-finding rule reports a burst once, so the first finding ends it.
                if let Some(finding) = detector.on_join(event).first() {
                    found = Some(*finding);
                    break;
                }
            }
            found
        }
        WindowFacts::Mention { .. } => {
            let event = MessageEvent {
                guild_id: OBSERVED_ID,
                user_id: OBSERVED_ID,
                channel_id: OBSERVED_ID,
                is_bot,
                at: OBSERVED_AT,
                mention_count: count,
                content_hash: OBSERVED_ID,
            };
            detector.on_message(event).first().copied()
        }
    };
    match finding {
        Some(finding) => Observation::Finding(finding),
        None if is_bot => Observation::SkipExempt,
        None => Observation::SkipBelowThreshold,
    }
}

#[cfg(test)]
mod observation_tests {
    use super::*;
    use ActorFacts as A;
    use Observation as O;
    use WindowFacts as W;

    /// `shadow` settings with the given overrides; the unreachable rules stay sensitive.
    fn settings(overrides: &[(&str, &str)]) -> RaidSettings {
        let mut rows: Vec<(&str, &str)> = vec![
            (KEY_MODE, "shadow"),
            (KEY_NEW_ACCOUNT_DAYS, "365"),
            (KEY_REPEAT_COUNT, "2"),
        ];
        rows.extend_from_slice(overrides);
        let lookup = |key: &str| {
            rows.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_string())
        };
        RaidSettings::parse(lookup).expect("valid settings")
    }

    fn joins(count: Option<u32>, actor: A) -> W {
        W::JoinBurst {
            joins: count,
            actor,
        }
    }

    fn mentions(count: Option<u32>, actor: A) -> W {
        W::Mention {
            mentions: count,
            actor,
        }
    }

    fn assert_all(settings: &RaidSettings, windows: &[W], want: O) {
        for window in windows {
            assert_eq!(observe_window(settings, *window), want, "{window:?}");
        }
    }

    fn reference_join(settings: RaidSettings, count: u32) -> Option<Finding> {
        let event = JoinEvent {
            guild_id: OBSERVED_ID,
            user_id: OBSERVED_ID,
            channel_id: OBSERVED_ID,
            is_bot: false,
            at: OBSERVED_AT,
            account_created_at: OBSERVED_ACCOUNT_CREATED_AT,
        };
        let mut detector = Detector::new(settings);
        let mut findings = Vec::new();
        for _ in 0..count {
            findings.extend(detector.on_join(event));
        }
        findings.first().copied()
    }

    #[test]
    fn observation_reports_only_at_the_threshold() {
        let settings = settings(&[(KEY_JOIN_BURST_COUNT, "4"), (KEY_MASS_MENTION_COUNT, "3")]);
        let below = [
            joins(Some(0), A::Member),
            joins(Some(3), A::Member),
            mentions(Some(0), A::Member),
            mentions(Some(2), A::Member),
        ];
        assert_all(&settings, &below, O::SkipBelowThreshold);
        let burst = |count: u32| observe_window(&settings, joins(Some(count), A::Member));
        let mention = |count: u32| observe_window(&settings, mentions(Some(count), A::Member));
        let burst_finding = O::Finding(Finding::JoinBurst { count: 4 });
        assert_eq!(burst(4), burst_finding);
        assert_eq!(burst(9), burst_finding);
        assert_eq!(mention(3), O::Finding(Finding::MassMention { count: 3 }));
        assert_eq!(mention(9), O::Finding(Finding::MassMention { count: 9 }));
    }

    #[test]
    fn observation_work_is_bounded_for_an_unbounded_join_count() {
        let settings = settings(&[(KEY_JOIN_BURST_COUNT, "2")]);
        let got = observe_window(&settings, joins(Some(u32::MAX), A::Member));
        assert_eq!(got, O::Finding(Finding::JoinBurst { count: 2 }));
    }

    #[test]
    fn observation_exempt_accounts_are_skipped_below_and_above_the_threshold() {
        let settings = settings(&[(KEY_JOIN_BURST_COUNT, "2"), (KEY_MASS_MENTION_COUNT, "2")]);
        for count in [0, 1, 2, 3, u32::MAX] {
            let both = [
                joins(Some(count), A::Exempt),
                mentions(Some(count), A::Exempt),
            ];
            assert_all(&settings, &both, O::SkipExempt);
        }
    }

    #[test]
    fn observation_unknown_facts_and_unusable_settings_are_refused() {
        let on = settings(&[(KEY_JOIN_BURST_COUNT, "2"), (KEY_MASS_MENTION_COUNT, "2")]);
        let off = RaidSettings::parse(|_key: &str| None::<String>).expect("valid settings");
        assert!(off.is_off());
        for count in [None, Some(0), Some(2), Some(u32::MAX)] {
            let unknown = [joins(count, A::Unknown), mentions(count, A::Unknown)];
            let known = [joins(count, A::Member), mentions(count, A::Exempt)];
            assert_all(&on, &unknown, O::RefuseFactsUnknown);
            assert_all(&off, &unknown, O::RefuseFactsUnknown);
            assert_all(&off, &known, O::RefuseFactsUnknown);
            if count.is_none() {
                assert_all(&on, &known, O::RefuseFactsUnknown);
            }
        }
    }

    #[test]
    fn observation_agrees_with_the_detector_for_every_threshold() {
        let cap = MAX_RECENT_JOINS_PER_GUILD as u32;
        for threshold in MIN_JOIN_BURST_COUNT..=MAX_JOIN_BURST_COUNT {
            let text = threshold.to_string();
            let settings = settings(&[(KEY_JOIN_BURST_COUNT, text.as_str())]);
            for count in [0, threshold - 1, threshold, threshold + 1, cap] {
                let reference = reference_join(settings, count);
                let want = reference.map_or(O::SkipBelowThreshold, O::Finding);
                let got = observe_window(&settings, joins(Some(count), A::Member));
                assert_eq!(got, want, "join threshold {threshold} joins {count}");
                let code = reference.map(|finding| finding.code());
                assert!(matches!(code, None | Some("join_burst")), "{code:?}");
            }
        }
        for threshold in MIN_MASS_MENTION_COUNT..=MAX_MASS_MENTION_COUNT {
            let text = threshold.to_string();
            let settings = settings(&[(KEY_MASS_MENTION_COUNT, text.as_str())]);
            for count in [0, threshold - 1, threshold, threshold + 1, u32::MAX] {
                let event = MessageEvent {
                    guild_id: OBSERVED_ID,
                    user_id: OBSERVED_ID,
                    channel_id: OBSERVED_ID,
                    is_bot: false,
                    at: OBSERVED_AT,
                    mention_count: count,
                    content_hash: OBSERVED_ID,
                };
                let reference = Detector::new(settings).on_message(event).first().copied();
                let want = reference.map_or(O::SkipBelowThreshold, O::Finding);
                let got = observe_window(&settings, mentions(Some(count), A::Member));
                assert_eq!(got, want, "mention threshold {threshold} mentions {count}");
                let code = reference.map(|finding| finding.code());
                assert!(matches!(code, None | Some("mass_mention")), "{code:?}");
            }
        }
    }

    #[test]
    fn observation_codes_are_stable_and_carry_no_values() {
        let codes = [
            O::Finding(Finding::JoinBurst { count: 7 }).code(),
            O::SkipExempt.code(),
            O::SkipBelowThreshold.code(),
            O::RefuseFactsUnknown.code(),
        ];
        let want = [
            "finding",
            "skip:exempt",
            "skip:below_threshold",
            "refuse:facts_unknown",
        ];
        assert_eq!(codes, want);
        let digits = |code: &&str| code.bytes().any(|byte| byte.is_ascii_digit());
        assert!(!codes.iter().any(digits));
    }
}
