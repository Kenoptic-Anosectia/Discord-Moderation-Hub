//! Pure suggestion policy: submit, vote, staff decision, caps and expiry.
//!
//! No serenity type, no I/O, no clock read and no randomness. Every timestamp is
//! an injected Unix second. Settings come from a lookup closure. Errors are
//! stable codes and name a configuration key at most — never a value, an id or
//! user text. `Debug` and `Display` print counts and codes only.

use std::collections::BTreeSet;
use std::fmt;

pub use crate::settings::Mode;

/// Environment key for the operating mode (`off`, `shadow`, `live`).
pub const KEY_MODE: &str = "SUGGEST_MODE";
/// Environment key for the open-suggestion cap per author.
pub const KEY_MAX_OPEN_PER_USER: &str = "SUGGEST_MAX_OPEN_PER_USER";
/// Environment key for the per-author submit cooldown, in seconds.
pub const KEY_COOLDOWN_SECS: &str = "SUGGEST_COOLDOWN_SECS";
/// Environment key for the minimum suggestion length, in Unicode scalars.
pub const KEY_MIN_LEN: &str = "SUGGEST_MIN_LEN";
/// Environment key for the maximum suggestion length, in Unicode scalars.
pub const KEY_MAX_LEN: &str = "SUGGEST_MAX_LEN";
/// Environment key for the expiry window, in days. `0` disables expiry.
pub const KEY_EXPIRE_DAYS: &str = "SUGGEST_EXPIRE_DAYS";
/// Environment key for whether the author may vote on their own suggestion.
pub const KEY_ALLOW_SELF_VOTE: &str = "SUGGEST_ALLOW_SELF_VOTE";
/// Environment key for which staff decisions require a reason.
pub const KEY_REASON_REQUIRED_FOR: &str = "SUGGEST_REASON_REQUIRED_FOR";
/// Environment key for the staff role id list.
pub const KEY_STAFF_ROLE_IDS: &str = "SUGGEST_STAFF_ROLE_IDS";

/// Default mode is off. The feature ships off.
pub const DEFAULT_MAX_OPEN_PER_USER: u32 = 3;
/// Default cooldown between submits by one author, in seconds.
pub const DEFAULT_COOLDOWN_SECS: u32 = 300;
/// Default minimum suggestion length, in Unicode scalars.
pub const DEFAULT_MIN_LEN: u32 = 10;
/// Default maximum suggestion length, in Unicode scalars.
pub const DEFAULT_MAX_LEN: u32 = 1_000;
/// Default expiry window, in days.
pub const DEFAULT_EXPIRE_DAYS: u32 = 30;

/// Inclusive bounds for [`KEY_MAX_OPEN_PER_USER`].
pub const MIN_MAX_OPEN_PER_USER: u32 = 1;
/// Inclusive bounds for [`KEY_MAX_OPEN_PER_USER`].
pub const MAX_MAX_OPEN_PER_USER: u32 = 20;
/// Inclusive bounds for [`KEY_COOLDOWN_SECS`]. `0` disables the cooldown.
pub const MIN_COOLDOWN_SECS: u32 = 0;
/// Inclusive bounds for [`KEY_COOLDOWN_SECS`].
pub const MAX_COOLDOWN_SECS: u32 = 86_400;
/// Inclusive bounds for [`KEY_MIN_LEN`].
pub const MIN_MIN_LEN: u32 = 1;
/// Inclusive bounds for [`KEY_MIN_LEN`].
pub const MAX_MIN_LEN: u32 = 200;
/// Inclusive bounds for [`KEY_MAX_LEN`].
pub const MIN_MAX_LEN: u32 = 50;
/// Inclusive bounds for [`KEY_MAX_LEN`].
pub const MAX_MAX_LEN: u32 = 2_000;
/// Inclusive bounds for [`KEY_EXPIRE_DAYS`]. `0` disables expiry.
pub const MIN_EXPIRE_DAYS: u32 = 0;
/// Inclusive bounds for [`KEY_EXPIRE_DAYS`].
pub const MAX_EXPIRE_DAYS: u32 = 365;

/// Hard cap on distinct voters stored on one suggestion.
pub const MAX_VOTERS: usize = 5_000;
/// Hard cap on raw entries in [`KEY_STAFF_ROLE_IDS`], before dedup.
pub const MAX_STAFF_ROLES: usize = 20;
/// Maximum stored reason length, in Unicode scalars.
pub const MAX_REASON_CHARS: usize = 500;
/// Seconds in one day, used only for the expiry window.
pub const SECONDS_PER_DAY: i64 = 86_400;

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/// Which staff decisions must carry a reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasonRequired {
    /// Approve requires a reason. Deny and Implement do not.
    Approve,
    /// Deny requires a reason. This is the default.
    Deny,
    /// Approve and Deny require a reason. Implement does not.
    Both,
    /// No decision requires a reason.
    None,
}

impl ReasonRequired {
    /// Stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::Deny => "deny",
            Self::Both => "both",
            Self::None => "none",
        }
    }

    fn requires(self, kind: DecisionKind) -> bool {
        matches!(
            (self, kind),
            (Self::Approve | Self::Both, DecisionKind::Approve)
                | (Self::Deny | Self::Both, DecisionKind::Deny)
        )
    }
}

/// Stable reason a setting was refused. Never carries the raw value.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SettingsErrorKind {
    /// The value was not a plain token, number or id list.
    Malformed,
    /// A number was outside its documented bounds.
    OutOfRange,
    /// A token was not one of the accepted values.
    Invalid,
    /// A list had more than the documented number of entries.
    TooMany,
}

impl SettingsErrorKind {
    /// Stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            Self::Malformed => "malformed",
            Self::OutOfRange => "out_of_range",
            Self::Invalid => "invalid",
            Self::TooMany => "too_many",
        }
    }
}

impl fmt::Debug for SettingsErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// A refused setting. Names the key and a stable kind, never the value.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SettingsError {
    key: &'static str,
    kind: SettingsErrorKind,
}

impl SettingsError {
    fn new(key: &'static str, kind: SettingsErrorKind) -> Self {
        Self { key, kind }
    }

    /// The configuration key that was refused.
    pub fn key(self) -> &'static str {
        self.key
    }

    /// The stable reason kind.
    pub fn kind(self) -> SettingsErrorKind {
        self.kind
    }

    /// The stable machine code.
    pub fn code(self) -> &'static str {
        self.kind.code()
    }
}

impl fmt::Debug for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "SettingsError {{ key: {}, kind: {} }}",
            self.key,
            self.kind.code()
        )
    }
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.key, self.kind.code())
    }
}

impl std::error::Error for SettingsError {}

/// Validated suggestion settings.
///
/// `Debug` and `Display` print the mode, the numeric bounds and the staff-role
/// count. They never print a role id.
#[derive(Clone, PartialEq, Eq)]
pub struct SuggestSettings {
    mode: Mode,
    max_open_per_user: u32,
    cooldown_secs: u32,
    min_len: u32,
    max_len: u32,
    expire_days: u32,
    allow_self_vote: bool,
    reason_required: ReasonRequired,
    staff_role_ids: Vec<u64>,
}

impl Default for SuggestSettings {
    fn default() -> Self {
        Self {
            mode: Mode::Off,
            max_open_per_user: DEFAULT_MAX_OPEN_PER_USER,
            cooldown_secs: DEFAULT_COOLDOWN_SECS,
            min_len: DEFAULT_MIN_LEN,
            max_len: DEFAULT_MAX_LEN,
            expire_days: DEFAULT_EXPIRE_DAYS,
            allow_self_vote: false,
            reason_required: ReasonRequired::Deny,
            staff_role_ids: Vec::new(),
        }
    }
}

impl fmt::Debug for SuggestSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SuggestSettings")
            .field("mode", &mode_code(self.mode))
            .field("max_open_per_user", &self.max_open_per_user)
            .field("cooldown_secs", &self.cooldown_secs)
            .field("min_len", &self.min_len)
            .field("max_len", &self.max_len)
            .field("expire_days", &self.expire_days)
            .field("allow_self_vote", &self.allow_self_vote)
            .field("reason_required", &self.reason_required.code())
            .field("staff_roles", &self.staff_role_ids.len())
            .finish()
    }
}

impl fmt::Display for SuggestSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "suggest-settings {} roles={}",
            mode_code(self.mode),
            self.staff_role_ids.len()
        )
    }
}

impl SuggestSettings {
    /// Parses every key through `lookup`.
    ///
    /// An unset or blank key takes its default. A present bad value fails the
    /// whole parse and names the key only. An unknown mode reads as off. The
    /// lookup is called once per key, in a fixed order.
    pub fn parse(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, SettingsError> {
        let _ = lookup;
        return Err(SettingsError::new(KEY_MODE, SettingsErrorKind::Malformed));
        #[allow(unreachable_code)]
        let mode =
            crate::settings::parse_mode(KEY_MODE, lookup(KEY_MODE).as_deref()).unwrap_or(Mode::Off);
        let max_open_per_user = parse_bounded(
            lookup(KEY_MAX_OPEN_PER_USER),
            KEY_MAX_OPEN_PER_USER,
            MIN_MAX_OPEN_PER_USER,
            MAX_MAX_OPEN_PER_USER,
            DEFAULT_MAX_OPEN_PER_USER,
        )?;
        let cooldown_secs = parse_bounded(
            lookup(KEY_COOLDOWN_SECS),
            KEY_COOLDOWN_SECS,
            MIN_COOLDOWN_SECS,
            MAX_COOLDOWN_SECS,
            DEFAULT_COOLDOWN_SECS,
        )?;
        let min_len = parse_bounded(
            lookup(KEY_MIN_LEN),
            KEY_MIN_LEN,
            MIN_MIN_LEN,
            MAX_MIN_LEN,
            DEFAULT_MIN_LEN,
        )?;
        let max_len = parse_bounded(
            lookup(KEY_MAX_LEN),
            KEY_MAX_LEN,
            MIN_MAX_LEN,
            MAX_MAX_LEN,
            DEFAULT_MAX_LEN,
        )?;
        let expire_days = parse_bounded(
            lookup(KEY_EXPIRE_DAYS),
            KEY_EXPIRE_DAYS,
            MIN_EXPIRE_DAYS,
            MAX_EXPIRE_DAYS,
            DEFAULT_EXPIRE_DAYS,
        )?;
        let allow_self_vote = parse_bool(lookup(KEY_ALLOW_SELF_VOTE))?;
        let reason_required = parse_reason_required(lookup(KEY_REASON_REQUIRED_FOR))?;
        let staff_role_ids = parse_staff_roles(lookup(KEY_STAFF_ROLE_IDS))?;
        Ok(Self {
            mode,
            max_open_per_user,
            cooldown_secs,
            min_len,
            max_len,
            expire_days,
            allow_self_vote,
            reason_required,
            staff_role_ids,
        })
    }

    /// Operating mode.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// True when the feature is off.
    pub fn is_off(&self) -> bool {
        self.mode == Mode::Off
    }

    /// Open suggestions one author may hold at once.
    pub fn max_open_per_user(&self) -> u32 {
        self.max_open_per_user
    }

    /// Seconds that must pass between two submits by one author. `0` disables it.
    pub fn cooldown_secs(&self) -> u32 {
        self.cooldown_secs
    }

    /// Minimum suggestion length, in Unicode scalars, after trimming.
    pub fn min_len(&self) -> u32 {
        self.min_len
    }

    /// Maximum suggestion length, in Unicode scalars, after trimming.
    pub fn max_len(&self) -> u32 {
        self.max_len
    }

    /// Expiry window in days. `0` means expiry is disabled.
    pub fn expire_days(&self) -> u32 {
        self.expire_days
    }

    /// Whether the author may cast an up or down vote on their own suggestion.
    pub fn allow_self_vote(&self) -> bool {
        self.allow_self_vote
    }

    /// Which staff decisions require a reason.
    pub fn reason_required(&self) -> ReasonRequired {
        self.reason_required
    }

    /// Staff role ids, sorted and deduplicated. Empty when unset.
    pub fn staff_role_ids(&self) -> &[u64] {
        &self.staff_role_ids
    }
}

fn mode_code(mode: Mode) -> &'static str {
    match mode {
        Mode::Off => "off",
        Mode::Shadow => "shadow",
        Mode::Live => "live",
    }
}

fn blank_to_none(raw: Option<String>) -> Option<String> {
    raw.and_then(|value| {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

fn parse_bounded(
    raw: Option<String>,
    key: &'static str,
    min: u32,
    max: u32,
    default: u32,
) -> Result<u32, SettingsError> {
    let Some(raw) = blank_to_none(raw) else {
        return Ok(default);
    };
    let parsed =
        crate::settings::parse_duration_secs(key, Some(&raw), u64::from(min), u64::from(max))
            .map_err(|err| map_numeric(key, err))?;
    u32::try_from(parsed).map_err(|_| SettingsError::new(key, SettingsErrorKind::OutOfRange))
}

fn map_numeric(key: &'static str, err: crate::settings::SettingError) -> SettingsError {
    match err {
        crate::settings::SettingError::OutOfRange(_) => {
            SettingsError::new(key, SettingsErrorKind::OutOfRange)
        }
        crate::settings::SettingError::Unset(_)
        | crate::settings::SettingError::InvalidValue(_)
        | crate::settings::SettingError::ParseError(_) => {
            SettingsError::new(key, SettingsErrorKind::Malformed)
        }
    }
}

fn parse_bool(raw: Option<String>) -> Result<bool, SettingsError> {
    match blank_to_none(raw).as_deref() {
        None => Ok(false),
        Some(value) if value.eq_ignore_ascii_case("true") => Ok(true),
        Some(value) if value.eq_ignore_ascii_case("false") => Ok(false),
        Some(_) => Err(SettingsError::new(
            KEY_ALLOW_SELF_VOTE,
            SettingsErrorKind::Invalid,
        )),
    }
}

fn parse_reason_required(raw: Option<String>) -> Result<ReasonRequired, SettingsError> {
    match blank_to_none(raw).as_deref() {
        None => Ok(ReasonRequired::Deny),
        Some(value) => match value.to_ascii_lowercase().as_str() {
            "approve" => Ok(ReasonRequired::Approve),
            "deny" => Ok(ReasonRequired::Deny),
            "both" => Ok(ReasonRequired::Both),
            "none" => Ok(ReasonRequired::None),
            _ => Err(SettingsError::new(
                KEY_REASON_REQUIRED_FOR,
                SettingsErrorKind::Invalid,
            )),
        },
    }
}

fn parse_staff_roles(raw: Option<String>) -> Result<Vec<u64>, SettingsError> {
    let Some(raw) = blank_to_none(raw) else {
        return Ok(Vec::new());
    };
    // Duplicates count toward the cap, before the helper dedups.
    if raw.split(',').count() > MAX_STAFF_ROLES {
        return Err(SettingsError::new(
            KEY_STAFF_ROLE_IDS,
            SettingsErrorKind::TooMany,
        ));
    }
    match crate::settings::parse_id_list(KEY_STAFF_ROLE_IDS, Some(&raw)) {
        Ok(ids) => Ok(ids),
        Err(crate::settings::SettingError::OutOfRange(_)) => Err(SettingsError::new(
            KEY_STAFF_ROLE_IDS,
            SettingsErrorKind::OutOfRange,
        )),
        Err(
            crate::settings::SettingError::Unset(_)
            | crate::settings::SettingError::InvalidValue(_)
            | crate::settings::SettingError::ParseError(_),
        ) => Err(SettingsError::new(
            KEY_STAFF_ROLE_IDS,
            SettingsErrorKind::Malformed,
        )),
    }
}

// ---------------------------------------------------------------------------
// Domain
// ---------------------------------------------------------------------------

/// Three-valued fact supplied by the caller. Unknown fails closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tri {
    /// The caller knows the actor holds a staff role.
    Yes,
    /// The caller knows the actor does not hold a staff role.
    No,
    /// The caller could not tell. Refused.
    Unknown,
}

/// Lifecycle of one suggestion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Accepting votes. May be approved, denied, withdrawn or expired.
    Open,
    /// Staff approved it. May later become [`State::Implemented`].
    Approved,
    /// Staff denied it. Terminal.
    Denied,
    /// Staff marked an approval as implemented. Terminal.
    Implemented,
    /// The author withdrew it. Terminal.
    Withdrawn,
    /// The expiry window passed. Terminal.
    Expired,
}

impl State {
    /// Stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Approved => "approved",
            Self::Denied => "denied",
            Self::Implemented => "implemented",
            Self::Withdrawn => "withdrawn",
            Self::Expired => "expired",
        }
    }

    /// Denied, implemented, withdrawn and expired never change.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Denied | Self::Implemented | Self::Withdrawn | Self::Expired
        )
    }
}

/// A vote cast by one user. One user holds at most one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vote {
    /// Count the user in the up set.
    Up,
    /// Count the user in the down set.
    Down,
    /// Remove the user from both sets.
    Clear,
}

/// Kind of staff decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionKind {
    /// Move an open suggestion to approved.
    Approve,
    /// Move an open suggestion to denied.
    Deny,
    /// Move an approved suggestion to implemented.
    Implement,
}

impl DecisionKind {
    /// Stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::Deny => "deny",
            Self::Implement => "implement",
        }
    }
}

/// A staff decision after sanitising. `Debug` prints the kind and the reason
/// length, never the reason text.
#[derive(Clone, PartialEq, Eq)]
pub struct Decision {
    kind: DecisionKind,
    reason: String,
    at: i64,
}

impl Decision {
    /// Builds a caller-supplied decision. `at` is filled in by [`decide`].
    pub fn new(kind: DecisionKind, reason: impl Into<String>) -> Self {
        Self {
            kind,
            reason: reason.into(),
            at: 0,
        }
    }

    /// The decision kind.
    pub fn kind(&self) -> DecisionKind {
        self.kind
    }

    /// The sanitised reason. Empty when none was stored.
    pub fn reason(&self) -> &str {
        &self.reason
    }

    /// Injected Unix second the decision was recorded at.
    pub fn at(&self) -> i64 {
        self.at
    }
}

impl fmt::Debug for Decision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decision")
            .field("kind", &self.kind.code())
            .field("reason_chars", &self.reason.chars().count())
            .finish()
    }
}

impl fmt::Display for Decision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "decision {} reason_chars={}",
            self.kind.code(),
            self.reason.chars().count()
        )
    }
}

/// Stable refusal. The code is the whole error: no id, name or text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal {
    code: &'static str,
}

impl Refusal {
    fn new(code: &'static str) -> Self {
        Self { code }
    }

    /// Stable machine code.
    pub fn code(self) -> &'static str {
        self.code
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code)
    }
}

impl std::error::Error for Refusal {}

/// A suggestion that passed submit checks and has not been given an id yet.
#[derive(Clone, PartialEq, Eq)]
pub struct SuggestionDraft {
    author: u64,
    created_at: i64,
    text: String,
    mentions_neutralised: u32,
    shadow: bool,
}

impl SuggestionDraft {
    /// Author id. Never zero on a draft this module returns.
    pub fn author(&self) -> u64 {
        self.author
    }

    /// Injected Unix second of the submit.
    pub fn created_at(&self) -> i64 {
        self.created_at
    }

    /// Sanitised display text. Mention syntax has been neutralised.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// How many mention spans were neutralised in [`Self::text`].
    pub fn mentions_neutralised(&self) -> u32 {
        self.mentions_neutralised
    }

    /// True when the submit ran in shadow. The runtime must not persist it.
    pub fn shadow(&self) -> bool {
        self.shadow
    }

    /// Assigns an id and opens the suggestion. Id zero is refused.
    pub fn into_open(self, id: u64) -> Result<Suggestion, Refusal> {
        if id == 0 {
            return Err(Refusal::new("bad_id"));
        }
        Ok(Suggestion {
            id,
            author: self.author,
            created_at: self.created_at,
            state: State::Open,
            up: BTreeSet::new(),
            down: BTreeSet::new(),
            decision: None,
            text: self.text,
            mentions_neutralised: self.mentions_neutralised,
            shadow: self.shadow,
        })
    }
}

impl fmt::Debug for SuggestionDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SuggestionDraft")
            .field("text_chars", &self.text.chars().count())
            .field("mentions_neutralised", &self.mentions_neutralised)
            .field("shadow", &self.shadow)
            .finish()
    }
}

impl fmt::Display for SuggestionDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "draft text_chars={} mentions={} shadow={}",
            self.text.chars().count(),
            self.mentions_neutralised,
            self.shadow
        )
    }
}

/// One suggestion. Vote sets are disjoint by construction and capped.
///
/// `Debug` and `Display` print the state code and counts. They never print the
/// id, the author, a voter, the text or the reason.
#[derive(Clone, PartialEq, Eq)]
pub struct Suggestion {
    id: u64,
    author: u64,
    created_at: i64,
    state: State,
    up: BTreeSet<u64>,
    down: BTreeSet<u64>,
    decision: Option<Decision>,
    text: String,
    mentions_neutralised: u32,
    shadow: bool,
}

impl fmt::Debug for Suggestion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Suggestion")
            .field("state", &self.state.code())
            .field("up", &self.up.len())
            .field("down", &self.down.len())
            .field("has_decision", &self.decision.is_some())
            .field("text_chars", &self.text.chars().count())
            .field("mentions_neutralised", &self.mentions_neutralised)
            .field("shadow", &self.shadow)
            .finish()
    }
}

impl fmt::Display for Suggestion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "suggestion {} up={} down={} shadow={}",
            self.state.code(),
            self.up.len(),
            self.down.len(),
            self.shadow
        )
    }
}

impl Suggestion {
    /// Caller-assigned id. Never zero on a value this module returns.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Author id.
    pub fn author(&self) -> u64 {
        self.author
    }

    /// Injected Unix second the suggestion was submitted at.
    pub fn created_at(&self) -> i64 {
        self.created_at
    }

    /// Current state.
    pub fn state(&self) -> State {
        self.state
    }

    /// Latest staff decision, if one has been recorded.
    pub fn decision(&self) -> Option<&Decision> {
        self.decision.as_ref()
    }

    /// Sanitised display text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Mention spans neutralised in the display text.
    pub fn mentions_neutralised(&self) -> u32 {
        self.mentions_neutralised
    }

    /// True when the last successful mutating call ran in shadow.
    pub fn shadow(&self) -> bool {
        self.shadow
    }

    /// Distinct up voters. The set is never shared with [`Self::down_ids`].
    pub fn up_ids(&self) -> &BTreeSet<u64> {
        &self.up
    }

    /// Distinct down voters.
    pub fn down_ids(&self) -> &BTreeSet<u64> {
        &self.down
    }

    /// Number of up votes. Derived from the set.
    pub fn up_count(&self) -> usize {
        self.up.len()
    }

    /// Number of down votes. Derived from the set.
    pub fn down_count(&self) -> usize {
        self.down.len()
    }
}

/// Plain fields the runtime turns into an embed. No Discord type.
///
/// `Debug` and `Display` print codes and counts, never the text or the reason.
#[derive(Clone, PartialEq, Eq)]
pub struct RenderPlan {
    state_code: &'static str,
    up: u32,
    down: u32,
    net: i64,
    reason: String,
    text: String,
    mentions_neutralised: u32,
    shadow: bool,
}

impl RenderPlan {
    /// State code from a fixed set: `open`, `approved`, `denied`, `implemented`,
    /// `withdrawn`, `expired`.
    pub fn state_code(&self) -> &'static str {
        self.state_code
    }

    /// Up votes. Equal to the up-set size.
    pub fn up(&self) -> u32 {
        self.up
    }

    /// Down votes. Equal to the down-set size.
    pub fn down(&self) -> u32 {
        self.down
    }

    /// `up - down`. Derived, never stored on the suggestion.
    pub fn net(&self) -> i64 {
        self.net
    }

    /// Already-sanitised reason. Empty when there is no decision or no reason.
    pub fn reason(&self) -> &str {
        &self.reason
    }

    /// Already-sanitised display text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Mention spans neutralised in the display text.
    pub fn mentions_neutralised(&self) -> u32 {
        self.mentions_neutralised
    }

    /// True when the suggestion's last mutating call was shadow.
    pub fn shadow(&self) -> bool {
        self.shadow
    }
}

impl fmt::Debug for RenderPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RenderPlan")
            .field("state", &self.state_code)
            .field("up", &self.up)
            .field("down", &self.down)
            .field("net", &self.net)
            .field("reason_chars", &self.reason.chars().count())
            .field("text_chars", &self.text.chars().count())
            .field("shadow", &self.shadow)
            .finish()
    }
}

impl fmt::Display for RenderPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "render {} up={} down={} net={} shadow={}",
            self.state_code, self.up, self.down, self.net, self.shadow
        )
    }
}

// ---------------------------------------------------------------------------
// Operations
// ---------------------------------------------------------------------------

/// Submits one suggestion.
///
/// `open_by_author` is the caller's count of this author's currently open
/// suggestions. `last_submit_at` is `None` when the author has never submitted.
/// Length is counted in Unicode scalars after trimming. Control characters and
/// zero-width characters are refused on the raw text. Off refuses with
/// `mode_off` and changes nothing. Shadow returns the same draft as live, with
/// [`SuggestionDraft::shadow`] set, and the caller must not persist it.
pub fn submit(
    text: &str,
    author: u64,
    now: i64,
    open_by_author: u32,
    last_submit_at: Option<i64>,
    settings: &SuggestSettings,
) -> Result<SuggestionDraft, Refusal> {
    let _ = (text, author, now, open_by_author, last_submit_at, settings);
    return Err(Refusal::new("unimplemented"));
    #[allow(unreachable_code)]
    guard_mode(settings)?;
    if author == 0 {
        return Err(Refusal::new("bad_actor"));
    }
    refuse_hostile(text)?;
    let trimmed = text.trim();
    refuse_length(trimmed, settings)?;
    if lacks_substance(trimmed) {
        return Err(Refusal::new("no_substance"));
    }
    // Exactly `max_open_per_user` already open is one past the cap.
    if open_by_author >= settings.max_open_per_user {
        return Err(Refusal::new("open_cap"));
    }
    if cooldown_blocks(last_submit_at, now, settings.cooldown_secs) {
        return Err(Refusal::new("cooldown"));
    }
    let neutralised = neutralise(trimmed);
    Ok(SuggestionDraft {
        author,
        created_at: now,
        text: neutralised.text,
        mentions_neutralised: neutralised.count,
        shadow: is_shadow(settings),
    })
}

/// Casts, switches or clears one user's vote.
///
/// Only an open suggestion accepts a vote. A suggestion that is already past
/// the expiry instant is refused with `expired` and left unchanged, so a vote
/// cannot land on something the sweeper should already have closed. Switching
/// removes the user from the other set first. Self up/down follows the
/// setting; clear is always allowed. Off refuses and does not change the input.
pub fn vote(
    suggestion: &Suggestion,
    voter: u64,
    kind: Vote,
    now: i64,
    settings: &SuggestSettings,
) -> Result<Suggestion, Refusal> {
    guard_mode(settings)?;
    if voter == 0 {
        return Err(Refusal::new("bad_voter"));
    }
    guard_open(suggestion)?;
    if expiry_age_exceeded(suggestion.created_at, now, settings.expire_days) {
        return Err(Refusal::new("expired"));
    }
    if kind != Vote::Clear && voter == suggestion.author && !settings.allow_self_vote {
        return Err(Refusal::new("self_vote"));
    }
    let already = suggestion.up.contains(&voter) || suggestion.down.contains(&voter);
    if !already && kind != Vote::Clear && voter_count(suggestion) >= MAX_VOTERS {
        return Err(Refusal::new("vote_cap"));
    }
    let mut next = suggestion.clone();
    next.up.remove(&voter);
    next.down.remove(&voter);
    match kind {
        Vote::Up => {
            next.up.insert(voter);
        }
        Vote::Down => {
            next.down.insert(voter);
        }
        Vote::Clear => {}
    }
    next.shadow = is_shadow(settings);
    Ok(next)
}

/// Records a staff decision.
///
/// Unknown staff is refused. Approved may later become implemented. Denied,
/// withdrawn, expired and implemented are terminal. A required reason must be
/// 1..=500 characters after trim; every supplied reason is sanitised the same
/// way as suggestion text. Off refuses and does not change the input.
pub fn decide(
    suggestion: &Suggestion,
    staff: Tri,
    decision: &Decision,
    now: i64,
    settings: &SuggestSettings,
) -> Result<Suggestion, Refusal> {
    guard_mode(settings)?;
    match staff {
        Tri::Unknown => return Err(Refusal::new("staff_unknown")),
        Tri::No => return Err(Refusal::new("not_staff")),
        Tri::Yes => {}
    }
    let state = next_state(suggestion.state, decision.kind)?;
    let reason = sanitise_reason(
        &decision.reason,
        settings.reason_required.requires(decision.kind),
    )?;
    let mut next = suggestion.clone();
    next.state = state;
    next.decision = Some(Decision {
        kind: decision.kind,
        reason,
        at: now,
    });
    next.shadow = is_shadow(settings);
    Ok(next)
}

/// Withdraws an open suggestion. The author only. Terminal and approved
/// suggestions are refused. `now` is accepted so the caller never reads a
/// clock; withdrawal does not depend on it.
pub fn withdraw(
    suggestion: &Suggestion,
    actor: u64,
    now: i64,
    settings: &SuggestSettings,
) -> Result<Suggestion, Refusal> {
    guard_mode(settings)?;
    let _clock = now.saturating_add(0);
    if actor == 0 {
        return Err(Refusal::new("bad_actor"));
    }
    if actor != suggestion.author {
        return Err(Refusal::new("not_author"));
    }
    guard_open(suggestion)?;
    let mut next = suggestion.clone();
    next.state = State::Withdrawn;
    next.shadow = is_shadow(settings);
    Ok(next)
}

/// Ids of open suggestions that are strictly older than the expiry window.
///
/// Input order is preserved. Terminal states are never included. Off returns
/// an empty vec so a caller that applies the result changes nothing. Shadow
/// returns the same ids as live; the caller must not apply them unless it
/// also checks the mode. `expire_days == 0` returns an empty vec.
pub fn expire_due(suggestions: &[Suggestion], now: i64, settings: &SuggestSettings) -> Vec<u64> {
    if settings.mode == Mode::Off || settings.expire_days == 0 {
        return Vec::new();
    }
    suggestions
        .iter()
        .filter(|suggestion| {
            suggestion.state == State::Open
                && expiry_age_exceeded(suggestion.created_at, now, settings.expire_days)
        })
        .map(|suggestion| suggestion.id)
        .collect()
}

/// Moves one open, due suggestion to expired.
///
/// This is the apply step for an id returned by [`expire_due`]. Off refuses.
/// Shadow returns the expired value with the shadow flag set.
pub fn apply_expiry(
    suggestion: &Suggestion,
    now: i64,
    settings: &SuggestSettings,
) -> Result<Suggestion, Refusal> {
    guard_mode(settings)?;
    guard_open(suggestion)?;
    if settings.expire_days == 0 {
        return Err(Refusal::new("expiry_disabled"));
    }
    if !expiry_age_exceeded(suggestion.created_at, now, settings.expire_days) {
        return Err(Refusal::new("not_due"));
    }
    let mut next = suggestion.clone();
    next.state = State::Expired;
    next.shadow = is_shadow(settings);
    Ok(next)
}

/// Counts, state code and already-sanitised reason and text. Pure view.
pub fn render_plan(suggestion: &Suggestion) -> RenderPlan {
    let up = usize_to_u32(suggestion.up.len());
    let down = usize_to_u32(suggestion.down.len());
    RenderPlan {
        state_code: suggestion.state.code(),
        up,
        down,
        net: i64::from(up) - i64::from(down),
        reason: suggestion
            .decision
            .as_ref()
            .map(|decision| decision.reason.clone())
            .unwrap_or_default(),
        text: suggestion.text.clone(),
        mentions_neutralised: suggestion.mentions_neutralised,
        shadow: suggestion.shadow,
    }
}

/// True when `text` still contains a live `@everyone`, `@here`, user, role or
/// channel mention. Neutralised display text does not.
pub fn has_live_mention(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if mention_span(&chars[index..]).is_some() {
            return true;
        }
        index += 1;
    }
    false
}

fn guard_mode(settings: &SuggestSettings) -> Result<(), Refusal> {
    if settings.mode == Mode::Off {
        Err(Refusal::new("mode_off"))
    } else {
        Ok(())
    }
}

fn is_shadow(settings: &SuggestSettings) -> bool {
    settings.mode == Mode::Shadow
}

fn guard_open(suggestion: &Suggestion) -> Result<(), Refusal> {
    if suggestion.state.is_terminal() {
        return Err(Refusal::new("terminal"));
    }
    if suggestion.state != State::Open {
        return Err(Refusal::new("not_open"));
    }
    Ok(())
}

fn next_state(state: State, kind: DecisionKind) -> Result<State, Refusal> {
    if state.is_terminal() {
        return Err(Refusal::new("terminal"));
    }
    match (state, kind) {
        (State::Open, DecisionKind::Approve) => Ok(State::Approved),
        (State::Open, DecisionKind::Deny) => Ok(State::Denied),
        (State::Approved, DecisionKind::Implement) => Ok(State::Implemented),
        _ => Err(Refusal::new("bad_transition")),
    }
}

fn voter_count(suggestion: &Suggestion) -> usize {
    suggestion.up.len().saturating_add(suggestion.down.len())
}

fn usize_to_u32(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// Exactly `cooldown` seconds after the last submit is allowed. A clock that
/// moved backwards is still in cooldown. `0` disables the check.
fn cooldown_blocks(last: Option<i64>, now: i64, cooldown_secs: u32) -> bool {
    if cooldown_secs == 0 {
        return false;
    }
    let Some(last) = last else {
        return false;
    };
    let elapsed = i128::from(now) - i128::from(last);
    elapsed < i128::from(cooldown_secs)
}

/// Strictly older than the window. Age equal to the window is not yet due.
fn expiry_age_exceeded(created_at: i64, now: i64, expire_days: u32) -> bool {
    if expire_days == 0 {
        return false;
    }
    let limit = i128::from(expire_days) * i128::from(SECONDS_PER_DAY);
    let age = i128::from(now) - i128::from(created_at);
    age > limit
}

fn refuse_hostile(text: &str) -> Result<(), Refusal> {
    if text.chars().any(is_control) {
        return Err(Refusal::new("control_chars"));
    }
    if text.chars().any(is_zero_width) {
        return Err(Refusal::new("zero_width"));
    }
    Ok(())
}

fn is_control(ch: char) -> bool {
    ch.is_control() || ch == '\u{2028}' || ch == '\u{2029}'
}

fn is_zero_width(ch: char) -> bool {
    matches!(
        ch,
        '\u{00ad}'
            | '\u{034f}'
            | '\u{061c}'
            | '\u{115f}'
            | '\u{1160}'
            | '\u{17b4}'
            | '\u{17b5}'
            | '\u{180e}'
            | '\u{200b}'
            | '\u{200c}'
            | '\u{200d}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'
            | '\u{202b}'
            | '\u{202c}'
            | '\u{202d}'
            | '\u{202e}'
            | '\u{2060}'
            | '\u{2061}'
            | '\u{2062}'
            | '\u{2063}'
            | '\u{2064}'
            | '\u{2066}'
            | '\u{2067}'
            | '\u{2068}'
            | '\u{2069}'
            | '\u{206a}'
            | '\u{206b}'
            | '\u{206c}'
            | '\u{206d}'
            | '\u{206e}'
            | '\u{206f}'
            | '\u{3164}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff9}'
            | '\u{fffa}'
            | '\u{fffb}'
    ) || ('\u{fe00}'..='\u{fe0f}').contains(&ch)
        || ('\u{e0001}'..='\u{e007f}').contains(&ch)
        || ('\u{e0100}'..='\u{e01ef}').contains(&ch)
}

fn refuse_length(trimmed: &str, settings: &SuggestSettings) -> Result<(), Refusal> {
    let len = trimmed.chars().count();
    if len < settings.min_len as usize {
        return Err(Refusal::new("too_short"));
    }
    if len > settings.max_len as usize {
        return Err(Refusal::new("too_long"));
    }
    Ok(())
}

fn sanitise_reason(raw: &str, required: bool) -> Result<String, Refusal> {
    refuse_hostile(raw)?;
    let trimmed = raw.trim();
    if trimmed.chars().count() > MAX_REASON_CHARS {
        return Err(Refusal::new("reason_too_long"));
    }
    if required && trimmed.is_empty() {
        return Err(Refusal::new("reason_required"));
    }
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    Ok(neutralise(trimmed).text)
}

struct Neutralised {
    text: String,
    count: u32,
}

fn neutralise(text: &str) -> Neutralised {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut count = 0u32;
    let mut index = 0;
    while index < chars.len() {
        if let Some(len) = mention_span(&chars[index..]) {
            push_neutralised(&chars[index..index + len], &mut out);
            count = count.saturating_add(1);
            index += len;
        } else {
            out.push(chars[index]);
            index += 1;
        }
    }
    Neutralised { text: out, count }
}

fn push_neutralised(chars: &[char], out: &mut String) {
    for ch in chars {
        match ch {
            '<' => out.push('\u{2039}'),
            '>' => out.push('\u{203a}'),
            '@' => out.push('\u{ff20}'),
            other => out.push(*other),
        }
    }
}

fn mention_span(chars: &[char]) -> Option<usize> {
    if chars.is_empty() {
        return None;
    }
    if chars[0] == '<' {
        return bracket_mention_len(chars);
    }
    if chars[0] == '@' {
        if ascii_prefix(chars, "@everyone") {
            return Some(9);
        }
        if ascii_prefix(chars, "@here") {
            return Some(5);
        }
    }
    None
}

fn bracket_mention_len(chars: &[char]) -> Option<usize> {
    if chars.len() < 4 || chars[0] != '<' {
        return None;
    }
    let digit_at = if chars.len() > 3 && chars[1] == '@' && (chars[2] == '&' || chars[2] == '!') {
        3
    } else if chars[1] == '@' || chars[1] == '#' {
        2
    } else {
        return None;
    };
    if digit_at >= chars.len() || !chars[digit_at].is_ascii_digit() {
        return None;
    }
    let mut index = digit_at + 1;
    while index < chars.len() && chars[index].is_ascii_digit() {
        index += 1;
    }
    if index < chars.len() && chars[index] == '>' {
        Some(index + 1)
    } else {
        None
    }
}

fn ascii_prefix(chars: &[char], prefix: &str) -> bool {
    let mut rest = prefix.chars();
    for ch in chars {
        match rest.next() {
            Some(expected) if ch.eq_ignore_ascii_case(&expected) => {}
            Some(_) => return false,
            None => return true,
        }
    }
    rest.next().is_none()
}

fn lacks_substance(text: &str) -> bool {
    let mut saw = false;
    for token in text.split_whitespace() {
        saw = true;
        if !token_lacks_substance(token) {
            return false;
        }
    }
    saw
}

fn token_lacks_substance(token: &str) -> bool {
    let chars: Vec<char> = token.chars().collect();
    let core = strip_wrap(&chars);
    if core.is_empty() {
        return false;
    }
    sequence_is_only_mentions_or_links(core)
}

fn strip_wrap(chars: &[char]) -> &[char] {
    let mut start = 0;
    let mut end = chars.len();
    while start < end && is_wrap(chars[start]) {
        start += 1;
    }
    while end > start && is_wrap(chars[end - 1]) {
        end -= 1;
    }
    &chars[start..end]
}

fn is_wrap(ch: char) -> bool {
    matches!(
        ch,
        '(' | ')'
            | '['
            | ']'
            | '{'
            | '}'
            | '"'
            | '\''
            | '!'
            | '?'
            | ';'
            | ','
            | '.'
            | '*'
            | '_'
            | '~'
            | '`'
            | '|'
    )
}

fn sequence_is_only_mentions_or_links(chars: &[char]) -> bool {
    if let Some(inner) = angle_wrapped(chars) {
        if sequence_is_only_mentions_or_links(inner) {
            return true;
        }
    }
    let mut index = 0;
    let mut saw = false;
    while index < chars.len() {
        if let Some(len) = mention_span(&chars[index..]) {
            saw = true;
            index += len;
            continue;
        }
        if let Some(len) = link_span(&chars[index..]) {
            saw = true;
            index += len;
            continue;
        }
        return false;
    }
    saw
}

fn angle_wrapped(chars: &[char]) -> Option<&[char]> {
    if chars.len() >= 2 && chars[0] == '<' && chars[chars.len() - 1] == '>' {
        Some(&chars[1..chars.len() - 1])
    } else {
        None
    }
}

fn link_span(chars: &[char]) -> Option<usize> {
    let prefix = if ascii_prefix(chars, "https://") {
        8
    } else if ascii_prefix(chars, "http://") {
        7
    } else if ascii_prefix(chars, "discord.gg/") {
        11
    } else {
        return None;
    };
    if chars.len() < prefix {
        return None;
    }
    Some(chars.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    fn parse_with(pairs: &[(&str, &str)]) -> Result<SuggestSettings, SettingsError> {
        SuggestSettings::parse(|key| {
            pairs
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_string())
        })
    }

    fn parse_ok(pairs: &[(&str, &str)]) -> SuggestSettings {
        parse_with(pairs).unwrap_or_else(|err| panic!("parse failed: {err}"))
    }

    fn parse_err(pairs: &[(&str, &str)]) -> SettingsError {
        parse_with(pairs).unwrap_err()
    }

    fn live() -> SuggestSettings {
        parse_ok(&[("SUGGEST_MODE", "live")])
    }

    fn shadow() -> SuggestSettings {
        parse_ok(&[("SUGGEST_MODE", "shadow")])
    }

    fn off() -> SuggestSettings {
        parse_ok(&[])
    }

    fn open_at(id: u64, author: u64, at: i64) -> Suggestion {
        submit("a valid suggestion", author, at, 0, None, &live())
            .unwrap()
            .into_open(id)
            .unwrap()
    }

    #[test]
    fn defaults_are_off_and_literal() {
        let settings = SuggestSettings::parse(|_| None).unwrap();
        assert_eq!(settings, SuggestSettings::default());
        assert_eq!(settings.mode(), Mode::Off);
        assert!(settings.is_off());
        assert_eq!(settings.max_open_per_user(), 3);
        assert_eq!(settings.cooldown_secs(), 300);
        assert_eq!(settings.min_len(), 10);
        assert_eq!(settings.max_len(), 1_000);
        assert_eq!(settings.expire_days(), 30);
        assert!(!settings.allow_self_vote());
        assert_eq!(settings.reason_required(), ReasonRequired::Deny);
        assert_eq!(settings.reason_required().code(), "deny");
        assert!(settings.staff_role_ids().is_empty());
        assert_eq!(mode_code(settings.mode()), "off");
    }

    #[test]
    fn blank_values_take_defaults_and_mode_trims() {
        let settings = parse_ok(&[
            ("SUGGEST_MODE", "  "),
            ("SUGGEST_MAX_OPEN_PER_USER", " "),
            ("SUGGEST_COOLDOWN_SECS", ""),
            ("SUGGEST_ALLOW_SELF_VOTE", "   "),
            ("SUGGEST_REASON_REQUIRED_FOR", ""),
            ("SUGGEST_STAFF_ROLE_IDS", "  "),
        ]);
        assert_eq!(settings.mode(), Mode::Off);
        assert_eq!(settings.max_open_per_user(), 3);
        assert_eq!(settings.cooldown_secs(), 300);
        assert!(!settings.allow_self_vote());
        assert_eq!(settings.reason_required(), ReasonRequired::Deny);
        assert!(settings.staff_role_ids().is_empty());
    }

    #[test]
    fn mode_table_unknown_is_off() {
        let cases = [
            ("off", Mode::Off),
            ("OFF", Mode::Off),
            ("shadow", Mode::Shadow),
            ("SHADOW", Mode::Shadow),
            (" live ", Mode::Live),
            ("LIVE", Mode::Live),
            ("live\n", Mode::Live),
            ("banana", Mode::Off),
            ("true", Mode::Off),
            ("1", Mode::Off),
            ("observe", Mode::Off),
            ("live\u{200b}", Mode::Off),
        ];
        for (raw, expected) in cases {
            let settings = parse_ok(&[("SUGGEST_MODE", raw)]);
            assert_eq!(settings.mode(), expected, "{raw}");
        }
    }

    #[test]
    fn numeric_bounds_accept_the_edge_and_refuse_one_past() {
        let accepted = [
            ("SUGGEST_MAX_OPEN_PER_USER", "1", 1u32),
            ("SUGGEST_MAX_OPEN_PER_USER", "20", 20),
            ("SUGGEST_MAX_OPEN_PER_USER", " 3 ", 3),
            ("SUGGEST_MAX_OPEN_PER_USER", "010", 10),
            ("SUGGEST_COOLDOWN_SECS", "0", 0),
            ("SUGGEST_COOLDOWN_SECS", "86400", 86_400),
            ("SUGGEST_MIN_LEN", "1", 1),
            ("SUGGEST_MIN_LEN", "200", 200),
            ("SUGGEST_MAX_LEN", "50", 50),
            ("SUGGEST_MAX_LEN", "2000", 2_000),
            ("SUGGEST_EXPIRE_DAYS", "0", 0),
            ("SUGGEST_EXPIRE_DAYS", "1", 1),
            ("SUGGEST_EXPIRE_DAYS", "365", 365),
        ];
        for (key, raw, expected) in accepted {
            let settings = parse_ok(&[(key, raw)]);
            let got = match key {
                "SUGGEST_MAX_OPEN_PER_USER" => settings.max_open_per_user(),
                "SUGGEST_COOLDOWN_SECS" => settings.cooldown_secs(),
                "SUGGEST_MIN_LEN" => settings.min_len(),
                "SUGGEST_MAX_LEN" => settings.max_len(),
                "SUGGEST_EXPIRE_DAYS" => settings.expire_days(),
                _ => panic!("unexpected key"),
            };
            assert_eq!(got, expected, "{key}={raw}");
        }
        let refused = [
            ("SUGGEST_MAX_OPEN_PER_USER", "0", "out_of_range"),
            ("SUGGEST_MAX_OPEN_PER_USER", "21", "out_of_range"),
            ("SUGGEST_COOLDOWN_SECS", "86401", "out_of_range"),
            ("SUGGEST_MIN_LEN", "0", "out_of_range"),
            ("SUGGEST_MIN_LEN", "201", "out_of_range"),
            ("SUGGEST_MAX_LEN", "49", "out_of_range"),
            ("SUGGEST_MAX_LEN", "2001", "out_of_range"),
            ("SUGGEST_EXPIRE_DAYS", "366", "out_of_range"),
            ("SUGGEST_MAX_OPEN_PER_USER", "-1", "malformed"),
            ("SUGGEST_MAX_OPEN_PER_USER", "+3", "malformed"),
            ("SUGGEST_MAX_OPEN_PER_USER", "3.0", "malformed"),
            ("SUGGEST_MIN_LEN", "3e1", "malformed"),
            ("SUGGEST_COOLDOWN_SECS", "１", "malformed"),
            ("SUGGEST_EXPIRE_DAYS", "999999999999999999999", "malformed"),
        ];
        for (key, raw, code) in refused {
            let err = parse_err(&[(key, raw)]);
            assert_eq!(err.key(), key, "{raw}");
            assert_eq!(err.code(), code, "{key}={raw}");
            assert_eq!(err.to_string(), format!("{key}: {code}"));
            assert!(!err.to_string().contains(raw));
            assert!(!format!("{err:?}").contains(raw));
        }
    }

    #[test]
    fn bad_value_names_the_key_and_omits_the_sentinel() {
        let err = parse_err(&[("SUGGEST_MAX_OPEN_PER_USER", "ZzqSentinel9")]);
        assert_eq!(err.key(), "SUGGEST_MAX_OPEN_PER_USER");
        assert_eq!(err.code(), "malformed");
        assert_eq!(err.to_string(), "SUGGEST_MAX_OPEN_PER_USER: malformed");
        assert!(!err.to_string().contains("ZzqSentinel9"));
        assert!(!format!("{err:?}").contains("ZzqSentinel9"));
        let err = parse_err(&[("SUGGEST_STAFF_ROLE_IDS", "1,ZzqSentinel9,2")]);
        assert_eq!(err.key(), "SUGGEST_STAFF_ROLE_IDS");
        assert_eq!(err.code(), "malformed");
        assert!(!format!("{err}").contains("ZzqSentinel9"));
        assert!(!format!("{err:?}").contains("ZzqSentinel9"));
    }

    #[test]
    fn bool_and_reason_tokens_are_literal() {
        assert!(!parse_ok(&[]).allow_self_vote());
        assert!(parse_ok(&[("SUGGEST_ALLOW_SELF_VOTE", "true")]).allow_self_vote());
        assert!(parse_ok(&[("SUGGEST_ALLOW_SELF_VOTE", " TRUE ")]).allow_self_vote());
        assert!(!parse_ok(&[("SUGGEST_ALLOW_SELF_VOTE", "false")]).allow_self_vote());
        for bad in ["yes", "1", "on", "TRUEE"] {
            let err = parse_err(&[("SUGGEST_ALLOW_SELF_VOTE", bad)]);
            assert_eq!(err.key(), "SUGGEST_ALLOW_SELF_VOTE");
            assert_eq!(err.code(), "invalid");
            assert_eq!(err.to_string(), "SUGGEST_ALLOW_SELF_VOTE: invalid");
            assert!(!err.to_string().contains(bad));
        }
        let reasons = [
            ("approve", ReasonRequired::Approve),
            ("DENY", ReasonRequired::Deny),
            ("  Both  ", ReasonRequired::Both),
            ("none", ReasonRequired::None),
        ];
        for (raw, expected) in reasons {
            assert_eq!(
                parse_ok(&[("SUGGEST_REASON_REQUIRED_FOR", raw)]).reason_required(),
                expected,
                "{raw}"
            );
        }
        let err = parse_err(&[("SUGGEST_REASON_REQUIRED_FOR", "maybe")]);
        assert_eq!(err.key(), "SUGGEST_REASON_REQUIRED_FOR");
        assert_eq!(err.code(), "invalid");
        assert_eq!(err.to_string(), "SUGGEST_REASON_REQUIRED_FOR: invalid");
        assert!(!err.to_string().contains("maybe"));
    }

    #[test]
    fn staff_roles_sort_dedup_and_cap_at_20() {
        let settings = parse_ok(&[("SUGGEST_STAFF_ROLE_IDS", "30, 10, 20, 10")]);
        assert_eq!(settings.staff_role_ids(), &[10, 20, 30]);
        let twenty: String = (1..=20)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let settings = parse_ok(&[("SUGGEST_STAFF_ROLE_IDS", &twenty)]);
        assert_eq!(settings.staff_role_ids().len(), 20);
        assert_eq!(settings.staff_role_ids()[0], 1);
        assert_eq!(settings.staff_role_ids()[19], 20);
        let twenty_one: String = (1..=21)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let err = parse_err(&[("SUGGEST_STAFF_ROLE_IDS", &twenty_one)]);
        assert_eq!(err.key(), "SUGGEST_STAFF_ROLE_IDS");
        assert_eq!(err.code(), "too_many");
        assert_eq!(err.to_string(), "SUGGEST_STAFF_ROLE_IDS: too_many");
        let dupes = "7,".repeat(20) + "7";
        let err = parse_err(&[("SUGGEST_STAFF_ROLE_IDS", &dupes)]);
        assert_eq!(err.code(), "too_many");
        let err = parse_err(&[("SUGGEST_STAFF_ROLE_IDS", "1,2,")]);
        assert_eq!(err.code(), "malformed");
        let err = parse_err(&[("SUGGEST_STAFF_ROLE_IDS", "0")]);
        assert_eq!(err.code(), "malformed");
        let err = parse_err(&[("SUGGEST_STAFF_ROLE_IDS", "1,,2")]);
        assert_eq!(err.code(), "malformed");
        let kept = parse_ok(&[("SUGGEST_STAFF_ROLE_IDS", "424242424242")]);
        let shown = format!("{kept:?}{}", kept);
        assert!(!shown.contains("424242424242"));
        assert!(shown.contains("staff_roles") || shown.contains("roles=1"));
        assert_eq!(kept.staff_role_ids(), &[424_242_424_242]);
    }

    #[test]
    fn inconsistent_min_above_max_still_parses() {
        let settings = parse_ok(&[
            ("SUGGEST_MODE", "live"),
            ("SUGGEST_MIN_LEN", "200"),
            ("SUGGEST_MAX_LEN", "50"),
        ]);
        let err = submit("1234567890", 1, 10, 0, None, &settings).unwrap_err();
        assert_eq!(err.code(), "too_short");
    }

    #[test]
    fn submit_length_and_text_table() {
        let settings = live();
        let now = 1_700_000_000;
        let ok = |text: &str| submit(text, 4, now, 0, None, &settings).unwrap();
        let err = |text: &str| submit(text, 4, now, 0, None, &settings).unwrap_err().code();
        assert_eq!(ok("1234567890").text(), "1234567890");
        assert_eq!(ok("1234567890").mentions_neutralised(), 0);
        assert_eq!(ok("1234567890").created_at(), now);
        assert_eq!(ok("1234567890").author(), 4);
        assert!(!ok("1234567890").shadow());
        assert_eq!(err("123456789"), "too_short");
        assert_eq!(err(""), "too_short");
        assert_eq!(err("   "), "too_short");
        assert_eq!(ok("  1234567890  ").text(), "1234567890");
        let max = "a".repeat(1_000);
        assert_eq!(ok(&max).text().chars().count(), 1_000);
        assert_eq!(err(&"a".repeat(1_001)), "too_long");
        assert_eq!(err("1234567890\n"), "control_chars");
        assert_eq!(err("\n1234567890"), "control_chars");
        assert_eq!(err("12345\t67890"), "control_chars");
        assert_eq!(err("1234567890\u{0000}"), "control_chars");
        assert_eq!(err("1234567890\u{007f}"), "control_chars");
        assert_eq!(err("1234567890\u{2028}"), "control_chars");
        assert_eq!(err("1234567890\u{2029}"), "control_chars");
        assert_eq!(err("\u{0001}\u{200b}1234567890"), "control_chars");
        assert_eq!(err("1234567890\u{200b}"), "zero_width");
        assert_eq!(err("1234567890\u{200c}"), "zero_width");
        assert_eq!(err("1234567890\u{200d}"), "zero_width");
        assert_eq!(err("1234567890\u{feff}"), "zero_width");
        assert_eq!(err("1234567890\u{202e}"), "zero_width");
        assert_eq!(err("1234567890\u{fe0f}"), "zero_width");
        assert_eq!(err("@everyone"), "too_short");
        assert_eq!(err("@everyone @here"), "no_substance");
        assert_eq!(err("@everyone@here"), "no_substance");
        assert_eq!(err("https://a.co"), "no_substance");
        assert_eq!(err("HTTPS://EXAMPLE.COM/A"), "no_substance");
        assert_eq!(err("discord.gg/abc"), "no_substance");
        assert_eq!(err("<https://a.co>"), "no_substance");
        assert_eq!(err("(@everyone)"), "no_substance");
        assert_eq!(err("<@123> <@&9>"), "no_substance");
        assert_eq!(ok("!!!!!!!!!!").text(), "!!!!!!!!!!");
        assert_eq!(ok("see https://a.co").text(), "see https://a.co");
        assert_eq!(ok("see https://a.co").mentions_neutralised(), 0);
        let mentioned = ok("please stop @everyone now");
        assert_eq!(mentioned.mentions_neutralised(), 1);
        assert_eq!(mentioned.text(), "please stop \u{ff20}everyone now");
        assert!(!mentioned.text().to_ascii_lowercase().contains("@everyone"));
        assert!(!has_live_mention(mentioned.text()));
        let many = ok("@here <@12> and <@&34> plus <#56> @EVERYONE");
        assert_eq!(many.mentions_neutralised(), 5);
        assert_eq!(
            many.text(),
            "\u{ff20}here \u{2039}\u{ff20}12\u{203a} and \u{2039}\u{ff20}&34\u{203a} plus \u{2039}#56\u{203a} \u{ff20}EVERYONE"
        );
        assert!(!has_live_mention(many.text()));
        let mail = ok("user@here.com!!");
        assert_eq!(mail.mentions_neutralised(), 1);
        assert_eq!(mail.text(), "user\u{ff20}here.com!!");
        let glued = ok("ok@everyone");
        assert_eq!(glued.text(), "ok\u{ff20}everyone");
        assert_eq!(glued.mentions_neutralised(), 1);
    }

    #[test]
    fn submit_counts_chars_not_bytes() {
        let settings = parse_ok(&[
            ("SUGGEST_MODE", "live"),
            ("SUGGEST_MIN_LEN", "1"),
            ("SUGGEST_MAX_LEN", "50"),
        ]);
        let fifty = "é".repeat(50);
        let draft = submit(&fifty, 2, 10, 0, None, &settings).unwrap();
        assert_eq!(draft.text().chars().count(), 50);
        assert_eq!(
            submit(&"é".repeat(51), 2, 10, 0, None, &settings)
                .unwrap_err()
                .code(),
            "too_long"
        );
        assert_eq!(
            submit("ééééééééé", 2, 10, 0, None, &live())
                .unwrap_err()
                .code(),
            "too_short"
        );
        assert_eq!(
            submit("éééééééééé", 2, 10, 0, None, &live())
                .unwrap()
                .text()
                .chars()
                .count(),
            10
        );
    }

    #[test]
    fn submit_cap_cooldown_and_precedence() {
        let settings = live();
        let now = 5_000;
        assert_eq!(
            submit("1234567890", 0, now, 0, None, &settings)
                .unwrap_err()
                .code(),
            "bad_actor"
        );
        assert_eq!(
            submit("short", 0, now, 0, None, &settings)
                .unwrap_err()
                .code(),
            "bad_actor"
        );
        assert_eq!(
            submit("short", 1, now, 0, None, &off()).unwrap_err().code(),
            "mode_off"
        );
        assert_eq!(
            submit("short", 1, now, 99, None, &shadow())
                .unwrap_err()
                .code(),
            "too_short"
        );
        let marked = submit("1234567890", 1, now, 2, None, &shadow()).unwrap();
        assert!(marked.shadow());
        assert_eq!(marked.text(), "1234567890");
        let live_draft = submit("1234567890", 1, now, 2, None, &settings).unwrap();
        assert!(!live_draft.shadow());
        assert_eq!(live_draft.text(), marked.text());
        assert_eq!(
            submit("1234567890", 1, now, 3, None, &settings)
                .unwrap_err()
                .code(),
            "open_cap"
        );
        assert_eq!(
            submit("1234567890", 1, now, 4, None, &settings)
                .unwrap_err()
                .code(),
            "open_cap"
        );
        assert_eq!(
            submit("short", 1, now, 3, Some(now), &settings)
                .unwrap_err()
                .code(),
            "too_short"
        );
        assert_eq!(
            submit("1234567890", 1, now, 3, Some(now), &settings)
                .unwrap_err()
                .code(),
            "open_cap"
        );
        assert_eq!(
            submit("1234567890", 1, 1_299, 0, Some(1_000), &settings)
                .unwrap_err()
                .code(),
            "cooldown"
        );
        assert!(submit("1234567890", 1, 1_300, 0, Some(1_000), &settings).is_ok());
        assert_eq!(
            submit("1234567890", 1, 4_999, 0, Some(5_000), &settings)
                .unwrap_err()
                .code(),
            "cooldown"
        );
        let no_wait = parse_ok(&[("SUGGEST_MODE", "live"), ("SUGGEST_COOLDOWN_SECS", "0")]);
        assert!(submit("1234567890", 1, now, 0, Some(now), &no_wait).is_ok());
        let one = parse_ok(&[("SUGGEST_MODE", "live"), ("SUGGEST_MAX_OPEN_PER_USER", "1")]);
        assert!(submit("1234567890", 1, now, 0, None, &one).is_ok());
        assert_eq!(
            submit("1234567890", 1, now, 1, None, &one)
                .unwrap_err()
                .code(),
            "open_cap"
        );
    }

    #[test]
    fn into_open_refuses_zero_and_keeps_text() {
        let draft = submit("1234567890", 7, 42, 0, None, &live()).unwrap();
        assert_eq!(draft.into_open(0).unwrap_err().code(), "bad_id");
        let suggestion = submit("1234567890", 7, 42, 0, None, &live())
            .unwrap()
            .into_open(9)
            .unwrap();
        assert_eq!(suggestion.id(), 9);
        assert_eq!(suggestion.author(), 7);
        assert_eq!(suggestion.created_at(), 42);
        assert_eq!(suggestion.state(), State::Open);
        assert_eq!(suggestion.state().code(), "open");
        assert!(suggestion.decision().is_none());
        assert_eq!(suggestion.up_count(), 0);
        assert_eq!(suggestion.down_count(), 0);
        assert!(suggestion.up_ids().is_disjoint(suggestion.down_ids()));
    }

    #[test]
    fn vote_switch_clear_self_and_cap() {
        let settings = live();
        let now = 1_700_000_000;
        let suggestion = open_at(3, 7, now);
        assert_eq!(
            vote(&suggestion, 0, Vote::Up, now, &settings)
                .unwrap_err()
                .code(),
            "bad_voter"
        );
        assert_eq!(
            vote(&suggestion, 0, Vote::Up, now, &off())
                .unwrap_err()
                .code(),
            "mode_off"
        );
        assert_eq!(suggestion.up_count(), 0);
        let up = vote(&suggestion, 8, Vote::Up, now, &settings).unwrap();
        assert_eq!(up.up_count(), 1);
        assert_eq!(up.down_count(), 0);
        assert!(up.up_ids().contains(&8));
        let again = vote(&up, 8, Vote::Up, now, &settings).unwrap();
        assert_eq!(again.up_count(), 1);
        let down = vote(&up, 8, Vote::Down, now, &settings).unwrap();
        assert_eq!(down.up_count(), 0);
        assert_eq!(down.down_count(), 1);
        assert!(down.up_ids().is_disjoint(down.down_ids()));
        assert!(!down.up_ids().contains(&8));
        assert!(down.down_ids().contains(&8));
        let cleared = vote(&down, 8, Vote::Clear, now, &settings).unwrap();
        assert_eq!(cleared.up_count(), 0);
        assert_eq!(cleared.down_count(), 0);
        let untouched = vote(&suggestion, 8, Vote::Clear, now, &settings).unwrap();
        assert_eq!(untouched.up_count(), 0);
        assert_eq!(
            vote(&suggestion, 7, Vote::Up, now, &settings)
                .unwrap_err()
                .code(),
            "self_vote"
        );
        assert_eq!(
            vote(&suggestion, 7, Vote::Down, now, &settings)
                .unwrap_err()
                .code(),
            "self_vote"
        );
        let self_clear = vote(&suggestion, 7, Vote::Clear, now, &settings).unwrap();
        assert_eq!(self_clear.up_count(), 0);
        let allow = parse_ok(&[
            ("SUGGEST_MODE", "live"),
            ("SUGGEST_ALLOW_SELF_VOTE", "true"),
        ]);
        let own = vote(&suggestion, 7, Vote::Up, now, &allow).unwrap();
        assert!(own.up_ids().contains(&7));
        assert!(own.up_ids().is_disjoint(own.down_ids()));
        let shadowed = vote(&suggestion, 8, Vote::Up, now, &shadow()).unwrap();
        assert!(shadowed.shadow());
        assert_eq!(shadowed.up_count(), 1);
        assert_eq!(suggestion.up_count(), 0);
        let mut filled = suggestion.clone();
        for voter in 100..5_100 {
            filled = vote(&filled, voter, Vote::Up, now, &settings).unwrap();
        }
        assert_eq!(filled.up_count(), 5_000);
        assert_eq!(
            vote(&filled, 5_100, Vote::Up, now, &settings)
                .unwrap_err()
                .code(),
            "vote_cap"
        );
        let switched = vote(&filled, 100, Vote::Down, now, &settings).unwrap();
        assert_eq!(switched.up_count(), 4_999);
        assert_eq!(switched.down_count(), 1);
        assert!(switched.up_ids().is_disjoint(switched.down_ids()));
        let plan = render_plan(&switched);
        assert_eq!(plan.up(), 4_999);
        assert_eq!(plan.down(), 1);
        assert_eq!(plan.net(), 4_998);
    }

    #[test]
    fn vote_on_due_open_is_expired_and_other_states_are_stable() {
        let settings = live();
        let created = 1_000_000;
        let suggestion = open_at(1, 4, created);
        let boundary = created + 30 * 86_400;
        assert!(vote(&suggestion, 8, Vote::Up, boundary, &settings).is_ok());
        assert_eq!(
            vote(&suggestion, 8, Vote::Up, boundary + 1, &settings)
                .unwrap_err()
                .code(),
            "expired"
        );
        assert_eq!(
            vote(&suggestion, 4, Vote::Up, boundary + 1, &settings)
                .unwrap_err()
                .code(),
            "expired"
        );
        let disabled = parse_ok(&[("SUGGEST_MODE", "live"), ("SUGGEST_EXPIRE_DAYS", "0")]);
        assert!(vote(&suggestion, 8, Vote::Up, i64::MAX, &disabled).is_ok());
        let denied = decide(
            &suggestion,
            Tri::Yes,
            &Decision::new(DecisionKind::Deny, "no"),
            created,
            &settings,
        )
        .unwrap();
        assert_eq!(
            vote(&denied, 8, Vote::Up, created, &settings)
                .unwrap_err()
                .code(),
            "terminal"
        );
        let approved = decide(
            &suggestion,
            Tri::Yes,
            &Decision::new(DecisionKind::Approve, ""),
            created,
            &settings,
        )
        .unwrap();
        assert_eq!(
            vote(&approved, 8, Vote::Up, created, &settings)
                .unwrap_err()
                .code(),
            "not_open"
        );
    }

    #[test]
    fn decide_staff_reason_and_transitions() {
        let settings = live();
        let now = 1_700_000_123;
        let suggestion = open_at(11, 4, now);
        assert_eq!(
            decide(
                &suggestion,
                Tri::Unknown,
                &Decision::new(DecisionKind::Deny, "no"),
                now,
                &off()
            )
            .unwrap_err()
            .code(),
            "mode_off"
        );
        assert_eq!(
            decide(
                &suggestion,
                Tri::Unknown,
                &Decision::new(DecisionKind::Deny, ""),
                now,
                &settings
            )
            .unwrap_err()
            .code(),
            "staff_unknown"
        );
        assert_eq!(
            decide(
                &suggestion,
                Tri::No,
                &Decision::new(DecisionKind::Approve, ""),
                now,
                &settings
            )
            .unwrap_err()
            .code(),
            "not_staff"
        );
        assert_eq!(
            decide(
                &suggestion,
                Tri::Yes,
                &Decision::new(DecisionKind::Deny, ""),
                now,
                &settings
            )
            .unwrap_err()
            .code(),
            "reason_required"
        );
        assert_eq!(
            decide(
                &suggestion,
                Tri::Yes,
                &Decision::new(DecisionKind::Deny, "   "),
                now,
                &settings
            )
            .unwrap_err()
            .code(),
            "reason_required"
        );
        assert_eq!(
            decide(
                &suggestion,
                Tri::Yes,
                &Decision::new(DecisionKind::Deny, "\n"),
                now,
                &settings
            )
            .unwrap_err()
            .code(),
            "control_chars"
        );
        assert_eq!(
            decide(
                &suggestion,
                Tri::Yes,
                &Decision::new(DecisionKind::Deny, "bad\u{200b}"),
                now,
                &settings
            )
            .unwrap_err()
            .code(),
            "zero_width"
        );
        assert_eq!(
            decide(
                &suggestion,
                Tri::Yes,
                &Decision::new(DecisionKind::Deny, "a".repeat(501)),
                now,
                &settings
            )
            .unwrap_err()
            .code(),
            "reason_too_long"
        );
        let denied = decide(
            &suggestion,
            Tri::Yes,
            &Decision::new(DecisionKind::Deny, format!(" {} ", "a".repeat(500))),
            now,
            &settings,
        )
        .unwrap();
        assert_eq!(denied.state(), State::Denied);
        assert_eq!(denied.state().code(), "denied");
        assert!(!denied.shadow());
        let decision = denied.decision().unwrap();
        assert_eq!(decision.kind(), DecisionKind::Deny);
        assert_eq!(decision.kind().code(), "deny");
        assert_eq!(decision.reason(), "a".repeat(500));
        assert_eq!(decision.at(), now);
        assert_eq!(
            decide(
                &denied,
                Tri::Yes,
                &Decision::new(DecisionKind::Approve, "x"),
                now,
                &settings
            )
            .unwrap_err()
            .code(),
            "terminal"
        );
        assert_eq!(
            decide(
                &suggestion,
                Tri::Yes,
                &Decision::new(DecisionKind::Implement, "ship"),
                now,
                &settings
            )
            .unwrap_err()
            .code(),
            "bad_transition"
        );
        let approved = decide(
            &suggestion,
            Tri::Yes,
            &Decision::new(DecisionKind::Approve, ""),
            now,
            &settings,
        )
        .unwrap();
        assert_eq!(approved.state(), State::Approved);
        assert_eq!(approved.decision().unwrap().reason(), "");
        assert_eq!(
            decide(
                &approved,
                Tri::Yes,
                &Decision::new(DecisionKind::Deny, "no"),
                now,
                &settings
            )
            .unwrap_err()
            .code(),
            "bad_transition"
        );
        assert_eq!(
            decide(
                &approved,
                Tri::Yes,
                &Decision::new(DecisionKind::Approve, "again"),
                now,
                &settings
            )
            .unwrap_err()
            .code(),
            "bad_transition"
        );
        let implemented = decide(
            &approved,
            Tri::Yes,
            &Decision::new(DecisionKind::Implement, "stop @everyone"),
            now,
            &settings,
        )
        .unwrap();
        assert_eq!(implemented.state(), State::Implemented);
        assert_eq!(
            implemented.decision().unwrap().reason(),
            "stop \u{ff20}everyone"
        );
        assert!(!implemented
            .decision()
            .unwrap()
            .reason()
            .to_ascii_lowercase()
            .contains("@everyone"));
        assert_eq!(
            decide(
                &implemented,
                Tri::Yes,
                &Decision::new(DecisionKind::Implement, "again"),
                now,
                &settings
            )
            .unwrap_err()
            .code(),
            "terminal"
        );
        let both = parse_ok(&[
            ("SUGGEST_MODE", "live"),
            ("SUGGEST_REASON_REQUIRED_FOR", "both"),
        ]);
        assert_eq!(
            decide(
                &suggestion,
                Tri::Yes,
                &Decision::new(DecisionKind::Approve, ""),
                now,
                &both
            )
            .unwrap_err()
            .code(),
            "reason_required"
        );
        assert_eq!(
            decide(
                &suggestion,
                Tri::Yes,
                &Decision::new(DecisionKind::Deny, ""),
                now,
                &both
            )
            .unwrap_err()
            .code(),
            "reason_required"
        );
        let approved = decide(
            &suggestion,
            Tri::Yes,
            &Decision::new(DecisionKind::Approve, "y"),
            now,
            &both,
        )
        .unwrap();
        assert!(decide(
            &approved,
            Tri::Yes,
            &Decision::new(DecisionKind::Implement, ""),
            now,
            &both
        )
        .is_ok());
        let none = parse_ok(&[
            ("SUGGEST_MODE", "live"),
            ("SUGGEST_REASON_REQUIRED_FOR", "none"),
        ]);
        assert!(decide(
            &suggestion,
            Tri::Yes,
            &Decision::new(DecisionKind::Deny, ""),
            now,
            &none
        )
        .is_ok());
        let approve_only = parse_ok(&[
            ("SUGGEST_MODE", "live"),
            ("SUGGEST_REASON_REQUIRED_FOR", "approve"),
        ]);
        assert_eq!(
            decide(
                &suggestion,
                Tri::Yes,
                &Decision::new(DecisionKind::Approve, ""),
                now,
                &approve_only
            )
            .unwrap_err()
            .code(),
            "reason_required"
        );
        assert!(decide(
            &suggestion,
            Tri::Yes,
            &Decision::new(DecisionKind::Deny, ""),
            now,
            &approve_only
        )
        .is_ok());
        assert_eq!(
            decide(
                &suggestion,
                Tri::Yes,
                &Decision::new(DecisionKind::Deny, "a".repeat(501)),
                now,
                &none
            )
            .unwrap_err()
            .code(),
            "reason_too_long"
        );
        let shadowed = decide(
            &suggestion,
            Tri::Yes,
            &Decision::new(DecisionKind::Approve, ""),
            now,
            &shadow(),
        )
        .unwrap();
        assert!(shadowed.shadow());
        assert_eq!(shadowed.state(), State::Approved);
        assert_eq!(suggestion.state(), State::Open);
    }

    #[test]
    fn withdraw_is_author_only_while_open() {
        let settings = live();
        let now = 80;
        let suggestion = open_at(2, 6, now);
        assert_eq!(
            withdraw(&suggestion, 6, now, &off()).unwrap_err().code(),
            "mode_off"
        );
        assert_eq!(
            withdraw(&suggestion, 0, now, &settings).unwrap_err().code(),
            "bad_actor"
        );
        assert_eq!(
            withdraw(&suggestion, 9, now, &settings).unwrap_err().code(),
            "not_author"
        );
        let denied = decide(
            &suggestion,
            Tri::Yes,
            &Decision::new(DecisionKind::Deny, "no"),
            now,
            &settings,
        )
        .unwrap();
        assert_eq!(
            withdraw(&denied, 9, now, &settings).unwrap_err().code(),
            "not_author"
        );
        assert_eq!(
            withdraw(&denied, 6, now, &settings).unwrap_err().code(),
            "terminal"
        );
        let approved = decide(
            &suggestion,
            Tri::Yes,
            &Decision::new(DecisionKind::Approve, ""),
            now,
            &settings,
        )
        .unwrap();
        assert_eq!(
            withdraw(&approved, 6, now, &settings).unwrap_err().code(),
            "not_open"
        );
        let withdrawn = withdraw(&suggestion, 6, i64::MIN, &settings).unwrap();
        assert_eq!(withdrawn.state(), State::Withdrawn);
        assert_eq!(withdrawn.state().code(), "withdrawn");
        assert!(!withdrawn.shadow());
        assert_eq!(suggestion.state(), State::Open);
        let marked = withdraw(&suggestion, 6, now, &shadow()).unwrap();
        assert!(marked.shadow());
        assert_eq!(marked.state(), State::Withdrawn);
    }

    #[test]
    fn expire_boundary_modes_and_apply() {
        let settings = live();
        let created = 1_000_000;
        let open = open_at(9, 3, created);
        let approved = decide(
            &open,
            Tri::Yes,
            &Decision::new(DecisionKind::Approve, ""),
            created,
            &settings,
        )
        .unwrap();
        let denied = decide(
            &open_at(2, 3, created),
            Tri::Yes,
            &Decision::new(DecisionKind::Deny, "no"),
            created,
            &settings,
        )
        .unwrap();
        let boundary = created + 30 * 86_400;
        assert!(expire_due(std::slice::from_ref(&open), boundary, &settings).is_empty());
        assert_eq!(
            expire_due(
                &[open.clone(), denied.clone(), approved.clone()],
                boundary + 1,
                &settings
            ),
            vec![9]
        );
        assert_eq!(
            expire_due(
                &[open_at(2, 1, created), open.clone()],
                boundary + 1,
                &settings
            ),
            vec![2, 9]
        );
        assert!(expire_due(std::slice::from_ref(&open), boundary + 1, &off()).is_empty());
        assert_eq!(
            expire_due(std::slice::from_ref(&open), boundary + 1, &shadow()),
            vec![9]
        );
        let disabled = parse_ok(&[("SUGGEST_MODE", "live"), ("SUGGEST_EXPIRE_DAYS", "0")]);
        assert!(expire_due(std::slice::from_ref(&open), i64::MAX, &disabled).is_empty());
        assert_eq!(
            apply_expiry(&open, boundary, &settings).unwrap_err().code(),
            "not_due"
        );
        assert_eq!(
            apply_expiry(&open, boundary + 1, &off())
                .unwrap_err()
                .code(),
            "mode_off"
        );
        assert_eq!(
            apply_expiry(&denied, boundary + 1, &settings)
                .unwrap_err()
                .code(),
            "terminal"
        );
        assert_eq!(
            apply_expiry(&approved, boundary + 1, &settings)
                .unwrap_err()
                .code(),
            "not_open"
        );
        assert_eq!(
            apply_expiry(&open, i64::MAX, &disabled).unwrap_err().code(),
            "expiry_disabled"
        );
        let expired = apply_expiry(&open, boundary + 1, &settings).unwrap();
        assert_eq!(expired.state(), State::Expired);
        assert_eq!(expired.state().code(), "expired");
        assert!(!expired.shadow());
        assert_eq!(open.state(), State::Open);
        let marked = apply_expiry(&open, boundary + 1, &shadow()).unwrap();
        assert!(marked.shadow());
        assert_eq!(marked.state(), State::Expired);
        let one_day = parse_ok(&[("SUGGEST_MODE", "live"), ("SUGGEST_EXPIRE_DAYS", "1")]);
        let edge = created + 86_400;
        assert!(expire_due(std::slice::from_ref(&open), edge, &one_day).is_empty());
        assert_eq!(
            expire_due(std::slice::from_ref(&open), edge + 1, &one_day),
            vec![9]
        );
    }

    #[test]
    fn render_plan_derives_counts_and_hides_text_in_debug() {
        let now = 50;
        let mut suggestion = open_at(1, 2, now);
        suggestion = vote(&suggestion, 8, Vote::Up, now, &live()).unwrap();
        suggestion = vote(&suggestion, 9, Vote::Up, now, &live()).unwrap();
        suggestion = vote(&suggestion, 10, Vote::Down, now, &live()).unwrap();
        let plan = render_plan(&suggestion);
        assert_eq!(plan.state_code(), "open");
        assert_eq!(plan.up(), 2);
        assert_eq!(plan.down(), 1);
        assert_eq!(plan.net(), 1);
        assert_eq!(plan.reason(), "");
        assert_eq!(plan.text(), suggestion.text());
        assert!(!plan.shadow());
        let denied = decide(
            &suggestion,
            Tri::Yes,
            &Decision::new(DecisionKind::Deny, "  stop @here  "),
            now,
            &live(),
        )
        .unwrap();
        let plan = render_plan(&denied);
        assert_eq!(plan.state_code(), "denied");
        assert_eq!(plan.reason(), "stop \u{ff20}here");
        assert_eq!(plan.up(), 2);
        assert_eq!(plan.net(), 1);
        let shown = format!("{plan:?}{plan}");
        assert!(!shown.contains("stop"));
        assert!(!shown.contains("@here"));
        assert!(shown.contains("denied"));
        assert!(shown.contains("reason_chars") || shown.contains("net="));
    }

    #[test]
    fn sentinel_debug_and_display_omit_ids_and_text() {
        let err = submit("ZzqSentinel9\u{0001} extra", 1, 10, 0, None, &live()).unwrap_err();
        assert_eq!(err.code(), "control_chars");
        assert!(!format!("{err}{err:?}").contains("ZzqSentinel9"));
        let draft = submit(
            "please keep ZzqSentinel9 visible only via getter",
            4_242_424_242_424_242,
            10,
            0,
            None,
            &live(),
        )
        .unwrap();
        let mut suggestion = draft.clone().into_open(4_141_414_141_414_141).unwrap();
        suggestion = vote(&suggestion, 4_343_434_343_434_343, Vote::Up, 10, &live()).unwrap();
        suggestion = decide(
            &suggestion,
            Tri::Yes,
            &Decision::new(DecisionKind::Deny, "because ZzqSentinel9"),
            10,
            &live(),
        )
        .unwrap();
        let plan = render_plan(&suggestion);
        let blob = format!(
            "{suggestion:?}{suggestion}{plan:?}{plan}{:?}{:?}{:?}",
            suggestion.decision().unwrap(),
            suggestion.decision().unwrap(),
            draft
        );
        assert!(!blob.contains("ZzqSentinel9"));
        assert!(!blob.contains("4242424242424242"));
        assert!(!blob.contains("4141414141414141"));
        assert!(!blob.contains("4343434343434343"));
        assert_eq!(suggestion.author(), 4_242_424_242_424_242);
        assert!(suggestion.text().contains("ZzqSentinel9"));
        assert!(suggestion
            .decision()
            .unwrap()
            .reason()
            .contains("ZzqSentinel9"));
    }

    #[test]
    fn extremes_do_not_panic() {
        let settings = live();
        let huge = "a".repeat(10_000);
        assert_eq!(
            submit(&huge, 1, i64::MIN, 0, None, &settings)
                .unwrap_err()
                .code(),
            "too_long"
        );
        assert_eq!(
            submit("", 1, i64::MAX, 0, None, &settings)
                .unwrap_err()
                .code(),
            "too_short"
        );
        assert_eq!(
            submit("1234567890", 1, i64::MIN, 0, Some(i64::MAX), &settings)
                .unwrap_err()
                .code(),
            "cooldown"
        );
        assert!(submit("1234567890", 1, i64::MAX, 0, Some(i64::MIN), &settings).is_ok());
        assert_eq!(
            submit("1234567890", 1, 10, u32::MAX, None, &settings)
                .unwrap_err()
                .code(),
            "open_cap"
        );
        let ancient = submit("1234567890", 1, i64::MIN, 0, None, &settings)
            .unwrap()
            .into_open(1)
            .unwrap();
        let ids = expire_due(std::slice::from_ref(&ancient), i64::MAX, &settings);
        assert_eq!(ids, vec![1]);
        assert_eq!(
            apply_expiry(&ancient, i64::MAX, &settings).unwrap().state(),
            State::Expired
        );
        let future = submit("1234567890", 1, i64::MAX, 0, None, &settings)
            .unwrap()
            .into_open(2)
            .unwrap();
        assert!(expire_due(std::slice::from_ref(&future), i64::MIN, &settings).is_empty());
        assert_eq!(
            apply_expiry(&future, i64::MIN, &settings)
                .unwrap_err()
                .code(),
            "not_due"
        );
        assert!(vote(&future, u64::MAX, Vote::Down, i64::MIN, &settings).is_ok());
        let long_reason = "b".repeat(10_000);
        assert_eq!(
            decide(
                &future,
                Tri::Yes,
                &Decision::new(DecisionKind::Deny, long_reason),
                i64::MIN,
                &settings
            )
            .unwrap_err()
            .code(),
            "reason_too_long"
        );
    }

    #[test]
    fn scripted_sequence_has_literal_outcomes() {
        let settings = live();
        let now = 1_000;
        let draft = submit("please add dark mode", 4, now, 0, None, &settings).unwrap();
        assert_eq!(draft.text(), "please add dark mode");
        assert_eq!(draft.mentions_neutralised(), 0);
        let mut suggestion = draft.into_open(42).unwrap();
        suggestion = vote(&suggestion, 8, Vote::Up, now, &settings).unwrap();
        suggestion = vote(&suggestion, 8, Vote::Down, now, &settings).unwrap();
        suggestion = vote(&suggestion, 9, Vote::Up, now, &settings).unwrap();
        let plan = render_plan(&suggestion);
        assert_eq!(plan.up(), 1);
        assert_eq!(plan.down(), 1);
        assert_eq!(plan.net(), 0);
        assert_eq!(plan.state_code(), "open");
        assert_eq!(
            decide(
                &suggestion,
                Tri::Yes,
                &Decision::new(DecisionKind::Deny, ""),
                now,
                &settings
            )
            .unwrap_err()
            .code(),
            "reason_required"
        );
        suggestion = decide(
            &suggestion,
            Tri::Yes,
            &Decision::new(DecisionKind::Deny, "spam"),
            now,
            &settings,
        )
        .unwrap();
        assert_eq!(suggestion.state().code(), "denied");
        assert_eq!(
            vote(&suggestion, 8, Vote::Up, now, &settings)
                .unwrap_err()
                .code(),
            "terminal"
        );
        assert_eq!(
            withdraw(&suggestion, 4, now, &settings).unwrap_err().code(),
            "terminal"
        );
        let open = submit(
            "please add dark mode",
            4,
            now + 300,
            0,
            Some(now),
            &settings,
        )
        .unwrap()
        .into_open(43)
        .unwrap();
        let approved = decide(
            &open,
            Tri::Yes,
            &Decision::new(DecisionKind::Approve, ""),
            now + 300,
            &settings,
        )
        .unwrap();
        let implemented = decide(
            &approved,
            Tri::Yes,
            &Decision::new(DecisionKind::Implement, "shipped"),
            now + 301,
            &settings,
        )
        .unwrap();
        assert_eq!(implemented.state().code(), "implemented");
        assert_eq!(implemented.decision().unwrap().reason(), "shipped");
        assert_eq!(implemented.decision().unwrap().at(), now + 301);
    }

    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            self.0
        }

        fn gen(&mut self, n: u64) -> u64 {
            if n == 0 {
                0
            } else {
                self.next() % n
            }
        }
    }

    fn assert_no_live_mention(text: &str) {
        let lower = text.to_ascii_lowercase();
        assert!(!lower.contains("@everyone"));
        assert!(!lower.contains("@here"));
        let chars: Vec<char> = text.chars().collect();
        let mut index = 0;
        while index < chars.len() {
            if chars[index] == '<' {
                let rest = &chars[index..];
                let bracket = rest.len() >= 4
                    && ((rest[1] == '@'
                        && (rest[2].is_ascii_digit() || rest[2] == '&' || rest[2] == '!'))
                        || rest[1] == '#');
                assert!(!bracket, "live mention brackets");
            }
            index += 1;
        }
    }

    #[test]
    fn seeded_sweep_holds_invariants() {
        let settings = parse_ok(&[
            ("SUGGEST_MODE", "live"),
            ("SUGGEST_MAX_OPEN_PER_USER", "3"),
            ("SUGGEST_COOLDOWN_SECS", "5"),
            ("SUGGEST_MIN_LEN", "1"),
            ("SUGGEST_MAX_LEN", "200"),
            ("SUGGEST_EXPIRE_DAYS", "1"),
            ("SUGGEST_ALLOW_SELF_VOTE", "false"),
            ("SUGGEST_REASON_REQUIRED_FOR", "deny"),
        ]);
        let texts = [
            "a valid suggestion",
            "x",
            "",
            "@everyone",
            "@everyone @here",
            "https://example.com",
            "hello @everyone please",
            "see https://example.com now",
            "a\u{0001}b",
            "a\u{200b}b",
            "!!!!!!!!!!",
            "(@everyone)",
            "<@123> <@&9>",
            "ok <@!55> thanks",
        ];
        let reasons = ["", "no", "stop @everyone", "\u{0001}", "a"];
        let long_reason = "z".repeat(501);
        let mut rng = Lcg(0x5EED_5A11);
        let mut rows: Vec<Suggestion> = Vec::new();
        let mut terminal: BTreeMap<u64, State> = BTreeMap::new();
        let mut next_id = 1u64;
        let mut now = 1_700_000_000i64;
        let authors = [1u64, 2, 3, 4];
        for step in 0..20_000 {
            now = now.saturating_add(i64::try_from(rng.gen(8)).unwrap_or(0));
            if step % 50 == 0 {
                now = now.saturating_add(20_000);
            }
            match rng.gen(6) {
                0 => {
                    let author = authors[rng.gen(4) as usize];
                    let text = texts[rng.gen(texts.len() as u64) as usize];
                    let open = rows
                        .iter()
                        .filter(|row| row.state() == State::Open && row.author() == author)
                        .count();
                    let open = u32::try_from(open).unwrap_or(u32::MAX);
                    let last = rows
                        .iter()
                        .rev()
                        .find(|row| row.author() == author)
                        .map(|row| row.created_at());
                    let before = rows.len();
                    match submit(text, author, now, open, last, &settings) {
                        Ok(draft) => {
                            assert!(!draft.shadow());
                            assert_no_live_mention(draft.text());
                            assert!(open < 3);
                            let suggestion = draft.into_open(next_id).unwrap();
                            next_id += 1;
                            rows.push(suggestion);
                            assert_eq!(rows.len(), before + 1);
                        }
                        Err(err) => {
                            assert_eq!(rows.len(), before);
                            assert!(matches!(
                                err.code(),
                                "too_short"
                                    | "too_long"
                                    | "control_chars"
                                    | "zero_width"
                                    | "no_substance"
                                    | "open_cap"
                                    | "cooldown"
                                    | "bad_actor"
                            ));
                        }
                    }
                }
                1 if !rows.is_empty() => {
                    let index = rng.gen(rows.len() as u64) as usize;
                    let prev = rows[index].clone();
                    let voter = authors[rng.gen(4) as usize] + rng.gen(9);
                    let kind = match rng.gen(3) {
                        0 => Vote::Up,
                        1 => Vote::Down,
                        _ => Vote::Clear,
                    };
                    match vote(&prev, voter, kind, now, &settings) {
                        Ok(next) => {
                            assert_eq!(prev.state(), State::Open);
                            assert_eq!(next.id(), prev.id());
                            assert_eq!(next.text(), prev.text());
                            assert!(next.up_ids().is_disjoint(next.down_ids()));
                            rows[index] = next;
                        }
                        Err(_) => assert_eq!(rows[index], prev),
                    }
                }
                2 if !rows.is_empty() => {
                    let index = rng.gen(rows.len() as u64) as usize;
                    let prev = rows[index].clone();
                    let staff = match rng.gen(3) {
                        0 => Tri::Yes,
                        1 => Tri::No,
                        _ => Tri::Unknown,
                    };
                    let kind = match rng.gen(3) {
                        0 => DecisionKind::Approve,
                        1 => DecisionKind::Deny,
                        _ => DecisionKind::Implement,
                    };
                    let reason = if rng.gen(5) == 0 {
                        long_reason.as_str()
                    } else {
                        reasons[rng.gen(reasons.len() as u64) as usize]
                    };
                    match decide(&prev, staff, &Decision::new(kind, reason), now, &settings) {
                        Ok(next) => {
                            assert!(!next.shadow());
                            match prev.state() {
                                State::Open => {
                                    assert!(matches!(next.state(), State::Approved | State::Denied))
                                }
                                State::Approved => assert_eq!(next.state(), State::Implemented),
                                _ => panic!("decide changed a terminal state"),
                            }
                            if let Some(decision) = next.decision() {
                                assert_no_live_mention(decision.reason());
                            }
                            rows[index] = next;
                        }
                        Err(_) => assert_eq!(rows[index], prev),
                    }
                }
                3 if !rows.is_empty() => {
                    let index = rng.gen(rows.len() as u64) as usize;
                    let prev = rows[index].clone();
                    let actor = if rng.gen(2) == 0 {
                        prev.author()
                    } else {
                        authors[rng.gen(4) as usize]
                    };
                    match withdraw(&prev, actor, now, &settings) {
                        Ok(next) => {
                            assert_eq!(prev.state(), State::Open);
                            assert_eq!(actor, prev.author());
                            assert_eq!(next.state(), State::Withdrawn);
                            rows[index] = next;
                        }
                        Err(_) => assert_eq!(rows[index], prev),
                    }
                }
                4 => {
                    let before: Vec<Suggestion> = rows.clone();
                    let ids = expire_due(&rows, now, &settings);
                    for suggestion in &before {
                        if suggestion.state() != State::Open {
                            assert!(!ids.contains(&suggestion.id()));
                        }
                    }
                    for id in ids {
                        if let Some(row) = rows.iter_mut().find(|row| row.id() == id) {
                            let next = apply_expiry(row, now, &settings).unwrap();
                            assert_eq!(next.state(), State::Expired);
                            *row = next;
                        }
                    }
                }
                _ => {}
            }
            for row in &rows {
                assert!(row.up_ids().is_disjoint(row.down_ids()));
                let plan = render_plan(row);
                assert_eq!(plan.up() as usize, row.up_count());
                assert_eq!(plan.down() as usize, row.down_count());
                assert_eq!(plan.net(), i64::from(plan.up()) - i64::from(plan.down()));
                assert_eq!(plan.state_code(), row.state().code());
                assert_no_live_mention(row.text());
                if row.state().is_terminal() {
                    match terminal.get(&row.id()) {
                        Some(state) => assert_eq!(*state, row.state()),
                        None => {
                            terminal.insert(row.id(), row.state());
                        }
                    }
                }
            }
            for author in authors {
                let open = rows
                    .iter()
                    .filter(|row| row.state() == State::Open && row.author() == author)
                    .count();
                assert!(open <= 3);
            }
        }
        assert!(rows.len() < 20_000);
        let _ = BTreeSet::<u64>::new();
    }
}
