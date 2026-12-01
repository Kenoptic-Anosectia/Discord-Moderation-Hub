//! Pure verification decision core.
//!
//! Discord-free. No serenity type, no I/O, no clock read, no randomness. Every
//! timestamp and every id is passed in. `Debug` and `Display` print stable codes
//! or counts only: never an id, a timestamp, or a raw setting value.
//!
//! The wiring card reads the `VERIFY_*` keys. This module does not.

use std::fmt;

use crate::settings::Mode;

/// Environment key for the operating mode (`off`, `shadow`, `live`).
///
/// Default: `off`. An unrecognised value is `off`, not an error. Read by the
/// wiring card, not by this module.
pub const KEY_MODE: &str = "VERIFY_MODE";
/// Environment key for the established-account age, in whole days.
///
/// Default: `90`. Accepted range: `7..=3650`.
pub const KEY_ESTABLISHED_ACCOUNT_DAYS: &str = "VERIFY_ESTABLISHED_ACCOUNT_DAYS";
/// Environment key for the young-account age, in whole days.
///
/// Default: `30`. Accepted range: `1..=365`. Must be strictly less than the
/// established-account value or the whole parse fails with `inconsistent`.
pub const KEY_YOUNG_ACCOUNT_DAYS: &str = "VERIFY_YOUNG_ACCOUNT_DAYS";
/// Environment key for how long a pending review stays open, in hours.
///
/// Default: `24`. Accepted range: `1..=168`.
pub const KEY_PENDING_TIMEOUT_HOURS: &str = "VERIFY_PENDING_TIMEOUT_HOURS";
/// Environment key for the per-user attempt cap in a rolling hour.
///
/// Default: `5`. Accepted range: `1..=60`. Recorded count `>=` this denies.
pub const KEY_MAX_ATTEMPTS_PER_USER_HOUR: &str = "VERIFY_MAX_ATTEMPTS_PER_USER_HOUR";
/// Environment key for the per-network attempt cap in a rolling hour.
///
/// Default: `20`. Accepted range: `1..=500`. Recorded count `>=` this denies.
pub const KEY_MAX_ATTEMPTS_PER_NETWORK_HOUR: &str = "VERIFY_MAX_ATTEMPTS_PER_NETWORK_HOUR";
/// Environment key for the cooldown between attempts, in seconds.
///
/// Default: `120`. Accepted range: `0..=3600`.
pub const KEY_COOLDOWN_SECS: &str = "VERIFY_COOLDOWN_SECS";
/// Environment key for how many independent banned-account signals raise an alert.
///
/// Default: `2`. Accepted range: `1..=3`.
pub const KEY_ALERT_MIN_LINKED_SIGNALS: &str = "VERIFY_ALERT_MIN_LINKED_SIGNALS";

/// Default established-account age in days.
pub const DEFAULT_ESTABLISHED_ACCOUNT_DAYS: u32 = 90;
/// Inclusive minimum established-account age in days.
pub const MIN_ESTABLISHED_ACCOUNT_DAYS: u32 = 7;
/// Inclusive maximum established-account age in days.
pub const MAX_ESTABLISHED_ACCOUNT_DAYS: u32 = 3650;
/// Default young-account age in days.
pub const DEFAULT_YOUNG_ACCOUNT_DAYS: u32 = 30;
/// Inclusive minimum young-account age in days.
pub const MIN_YOUNG_ACCOUNT_DAYS: u32 = 1;
/// Inclusive maximum young-account age in days.
pub const MAX_YOUNG_ACCOUNT_DAYS: u32 = 365;
/// Default pending-review lifetime in hours.
pub const DEFAULT_PENDING_TIMEOUT_HOURS: u32 = 24;
/// Inclusive minimum pending-review lifetime in hours.
pub const MIN_PENDING_TIMEOUT_HOURS: u32 = 1;
/// Inclusive maximum pending-review lifetime in hours.
pub const MAX_PENDING_TIMEOUT_HOURS: u32 = 168;
/// Default per-user attempts allowed in an hour.
pub const DEFAULT_MAX_ATTEMPTS_PER_USER_HOUR: u32 = 5;
/// Inclusive minimum per-user hourly cap.
pub const MIN_MAX_ATTEMPTS_PER_USER_HOUR: u32 = 1;
/// Inclusive maximum per-user hourly cap.
pub const MAX_MAX_ATTEMPTS_PER_USER_HOUR: u32 = 60;
/// Default per-network attempts allowed in an hour.
pub const DEFAULT_MAX_ATTEMPTS_PER_NETWORK_HOUR: u32 = 20;
/// Inclusive minimum per-network hourly cap.
pub const MIN_MAX_ATTEMPTS_PER_NETWORK_HOUR: u32 = 1;
/// Inclusive maximum per-network hourly cap.
pub const MAX_MAX_ATTEMPTS_PER_NETWORK_HOUR: u32 = 500;
/// Default cooldown between attempts, in seconds.
pub const DEFAULT_COOLDOWN_SECS: u32 = 120;
/// Inclusive minimum cooldown, in seconds.
pub const MIN_COOLDOWN_SECS: u32 = 0;
/// Inclusive maximum cooldown, in seconds.
pub const MAX_COOLDOWN_SECS: u32 = 3600;
/// Default independent banned-account signals required for an alert.
pub const DEFAULT_ALERT_MIN_LINKED_SIGNALS: u8 = 2;
/// Inclusive minimum alert threshold.
pub const MIN_ALERT_MIN_LINKED_SIGNALS: u8 = 1;
/// Inclusive maximum alert threshold.
pub const MAX_ALERT_MIN_LINKED_SIGNALS: u8 = 3;

/// Seconds in one UTC day. Age bands use whole days of this length.
pub const SECONDS_PER_DAY: i64 = 86_400;

/// Stable reason a settings key was refused. Never carries the raw value.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SettingsErrorKind {
    /// The value was not a plain ASCII integer (or, for mode, this kind is unused).
    Malformed,
    /// The integer was outside the key's inclusive range.
    OutOfRange,
    /// The digit string does not fit in a `u32`, including a value above `u64`.
    Overflow,
    /// Young-account days were not strictly less than established-account days.
    Inconsistent,
}

impl SettingsErrorKind {
    /// Stable machine code. Never a value.
    pub fn code(self) -> &'static str {
        match self {
            SettingsErrorKind::Malformed => "malformed",
            SettingsErrorKind::OutOfRange => "out_of_range",
            SettingsErrorKind::Overflow => "overflow",
            SettingsErrorKind::Inconsistent => "inconsistent",
        }
    }
}

impl fmt::Debug for SettingsErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl fmt::Display for SettingsErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// A refused verification setting. Names the key and a stable kind, never the value.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SettingsError {
    /// The configuration key that failed.
    pub key: &'static str,
    /// The stable failure kind.
    pub kind: SettingsErrorKind,
}

impl SettingsError {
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
        f.debug_struct("SettingsError")
            .field("key", &self.key)
            .field("kind", &self.kind.code())
            .finish()
    }
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "verification setting {} refused: {}",
            self.key,
            self.kind.code()
        )
    }
}

impl std::error::Error for SettingsError {}

/// Validated verification settings. Build only with [`VerificationSettings::parse`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct VerificationSettings {
    mode: Mode,
    established_account_days: u32,
    young_account_days: u32,
    pending_timeout_hours: u32,
    max_attempts_per_user_hour: u32,
    max_attempts_per_network_hour: u32,
    cooldown_secs: u32,
    alert_min_linked_signals: u8,
}

impl VerificationSettings {
    /// Parses settings from an injected lookup.
    ///
    /// A missing or blank value uses that key's default. A bad value refuses the
    /// whole parse and names the key only. An unrecognised mode is `off`.
    pub fn parse(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, SettingsError> {
        let mode = parse_mode_value(lookup(KEY_MODE));
        let established_account_days = parse_u32(
            KEY_ESTABLISHED_ACCOUNT_DAYS,
            lookup(KEY_ESTABLISHED_ACCOUNT_DAYS),
            DEFAULT_ESTABLISHED_ACCOUNT_DAYS,
            MIN_ESTABLISHED_ACCOUNT_DAYS,
            MAX_ESTABLISHED_ACCOUNT_DAYS,
        )?;
        let young_account_days = parse_u32(
            KEY_YOUNG_ACCOUNT_DAYS,
            lookup(KEY_YOUNG_ACCOUNT_DAYS),
            DEFAULT_YOUNG_ACCOUNT_DAYS,
            MIN_YOUNG_ACCOUNT_DAYS,
            MAX_YOUNG_ACCOUNT_DAYS,
        )?;
        let pending_timeout_hours = parse_u32(
            KEY_PENDING_TIMEOUT_HOURS,
            lookup(KEY_PENDING_TIMEOUT_HOURS),
            DEFAULT_PENDING_TIMEOUT_HOURS,
            MIN_PENDING_TIMEOUT_HOURS,
            MAX_PENDING_TIMEOUT_HOURS,
        )?;
        let max_attempts_per_user_hour = parse_u32(
            KEY_MAX_ATTEMPTS_PER_USER_HOUR,
            lookup(KEY_MAX_ATTEMPTS_PER_USER_HOUR),
            DEFAULT_MAX_ATTEMPTS_PER_USER_HOUR,
            MIN_MAX_ATTEMPTS_PER_USER_HOUR,
            MAX_MAX_ATTEMPTS_PER_USER_HOUR,
        )?;
        let max_attempts_per_network_hour = parse_u32(
            KEY_MAX_ATTEMPTS_PER_NETWORK_HOUR,
            lookup(KEY_MAX_ATTEMPTS_PER_NETWORK_HOUR),
            DEFAULT_MAX_ATTEMPTS_PER_NETWORK_HOUR,
            MIN_MAX_ATTEMPTS_PER_NETWORK_HOUR,
            MAX_MAX_ATTEMPTS_PER_NETWORK_HOUR,
        )?;
        let cooldown_secs = parse_u32(
            KEY_COOLDOWN_SECS,
            lookup(KEY_COOLDOWN_SECS),
            DEFAULT_COOLDOWN_SECS,
            MIN_COOLDOWN_SECS,
            MAX_COOLDOWN_SECS,
        )?;
        let alert_min = parse_u32(
            KEY_ALERT_MIN_LINKED_SIGNALS,
            lookup(KEY_ALERT_MIN_LINKED_SIGNALS),
            u32::from(DEFAULT_ALERT_MIN_LINKED_SIGNALS),
            u32::from(MIN_ALERT_MIN_LINKED_SIGNALS),
            u32::from(MAX_ALERT_MIN_LINKED_SIGNALS),
        )?;
        if young_account_days >= established_account_days {
            return Err(SettingsError {
                key: KEY_YOUNG_ACCOUNT_DAYS,
                kind: SettingsErrorKind::Inconsistent,
            });
        }
        Ok(Self {
            mode,
            established_account_days,
            young_account_days,
            pending_timeout_hours,
            max_attempts_per_user_hour,
            max_attempts_per_network_hour,
            cooldown_secs,
            alert_min_linked_signals: alert_min as u8,
        })
    }

    /// Operating mode.
    pub fn mode(self) -> Mode {
        self.mode
    }

    /// Established-account age in whole days.
    pub fn established_account_days(self) -> u32 {
        self.established_account_days
    }

    /// Young-account age in whole days.
    pub fn young_account_days(self) -> u32 {
        self.young_account_days
    }

    /// Pending-review lifetime in hours.
    pub fn pending_timeout_hours(self) -> u32 {
        self.pending_timeout_hours
    }

    /// Inclusive cap on attempts already recorded for this user in an hour.
    pub fn max_attempts_per_user_hour(self) -> u32 {
        self.max_attempts_per_user_hour
    }

    /// Inclusive cap on attempts already recorded for this network in an hour.
    pub fn max_attempts_per_network_hour(self) -> u32 {
        self.max_attempts_per_network_hour
    }

    /// Cooldown between attempts, in seconds.
    pub fn cooldown_secs(self) -> u32 {
        self.cooldown_secs
    }

    /// Independent banned-account signals required for an alert.
    pub fn alert_min_linked_signals(self) -> u8 {
        self.alert_min_linked_signals
    }
}

impl fmt::Debug for VerificationSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerificationSettings")
            .field("mode", &mode_code(self.mode))
            .field("established_account_days", &self.established_account_days)
            .field("young_account_days", &self.young_account_days)
            .field("pending_timeout_hours", &self.pending_timeout_hours)
            .field(
                "max_attempts_per_user_hour",
                &self.max_attempts_per_user_hour,
            )
            .field(
                "max_attempts_per_network_hour",
                &self.max_attempts_per_network_hour,
            )
            .field("cooldown_secs", &self.cooldown_secs)
            .field("alert_min_linked_signals", &self.alert_min_linked_signals)
            .finish()
    }
}

impl fmt::Display for VerificationSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "mode={} established_days={} young_days={} pending_hours={} user_cap={} network_cap={} cooldown_secs={} alert_min={}",
            mode_code(self.mode),
            self.established_account_days,
            self.young_account_days,
            self.pending_timeout_hours,
            self.max_attempts_per_user_hour,
            self.max_attempts_per_network_hour,
            self.cooldown_secs,
            self.alert_min_linked_signals
        )
    }
}

fn mode_code(mode: Mode) -> &'static str {
    match mode {
        Mode::Off => "off",
        Mode::Shadow => "shadow",
        Mode::Live => "live",
    }
}

/// A three-way lookup result. `Unknown` means the lookup failed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tri {
    /// The lookup succeeded and the flag is set.
    Yes,
    /// The lookup succeeded and the flag is clear.
    No,
    /// The lookup failed. Never a denial by itself.
    Unknown,
}

impl Tri {
    /// Stable code: `yes`, `no`, or `unknown`.
    pub fn code(self) -> &'static str {
        match self {
            Tri::Yes => "yes",
            Tri::No => "no",
            Tri::Unknown => "unknown",
        }
    }
}

impl fmt::Debug for Tri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl fmt::Display for Tri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// Plain facts for one verification attempt. Ids and timestamps are inputs only.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct AttemptFacts {
    /// Guild the attempt belongs to. Not printed.
    pub guild_id: u64,
    /// User the attempt belongs to. Not printed.
    pub user_id: u64,
    /// Attempt time, unix seconds. Not printed.
    pub at: i64,
    /// Account creation time, unix seconds, or `None` if the caller could not derive it.
    ///
    /// Not printed. `None` or a time after `at` counts as a young account.
    pub account_created_at: Option<i64>,
    /// VPN / proxy lookup.
    pub vpn: Tri,
    /// Datacenter lookup.
    pub datacenter: Tri,
    /// Independent banned-account signal kinds (network, device, asn+user-agent).
    ///
    /// Values above 3 are clamped to 3.
    pub linked_banned_signals: u8,
    /// Count of other linked accounts that are not a banned-account signal.
    pub linked_other_accounts: u16,
    /// Attempts already recorded, not counting the current one; the runtime
    /// counts only attempts it recorded before this call. Per user, last hour.
    pub attempts_user_last_hour: u16,
    /// Attempts already recorded, not counting the current one; the runtime
    /// counts only attempts it recorded before this call. Per network prefix,
    /// last hour.
    pub attempts_network_last_hour: u16,
    /// Time of the previous attempt, if any. Not printed.
    pub last_attempt_at: Option<i64>,
    /// The member already passed the optional wallet age check on this attempt.
    pub wallet_age_proof: bool,
    /// The account is a bot.
    pub is_bot: bool,
}

impl fmt::Debug for AttemptFacts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AttemptFacts")
            .field("vpn", &self.vpn.code())
            .field("datacenter", &self.datacenter.code())
            .field("linked_banned_signals", &self.linked_banned_signals)
            .field("linked_other_accounts", &self.linked_other_accounts)
            .field("attempts_user_last_hour", &self.attempts_user_last_hour)
            .field(
                "attempts_network_last_hour",
                &self.attempts_network_last_hour,
            )
            .field("wallet", &yes_no(self.wallet_age_proof))
            .field("bot", &yes_no(self.is_bot))
            .field("age", &presence(self.account_created_at.is_some()))
            .field("last_attempt", &presence(self.last_attempt_at.is_some()))
            .finish()
    }
}

impl fmt::Display for AttemptFacts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "vpn={} datacenter={} signals={} other={} user_attempts={} network_attempts={} wallet={} bot={} age={} last={}",
            self.vpn.code(),
            self.datacenter.code(),
            self.linked_banned_signals,
            self.linked_other_accounts,
            self.attempts_user_last_hour,
            self.attempts_network_last_hour,
            yes_no(self.wallet_age_proof),
            yes_no(self.is_bot),
            presence(self.account_created_at.is_some()),
            presence(self.last_attempt_at.is_some())
        )
    }
}

fn yes_no(value: bool) -> &'static str {
    if value {
        "yes"
    } else {
        "no"
    }
}

fn presence(present: bool) -> &'static str {
    if present {
        "present"
    } else {
        "missing"
    }
}

/// A fact that contributed to the decision. Printed as its stable code.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// Mode is off, so no other fact was applied.
    ModeOff,
    /// The account is a bot.
    BotAccount,
    /// The per-user hourly cap was exceeded.
    AttemptCapUser,
    /// The per-network hourly cap was exceeded.
    AttemptCapNetwork,
    /// The attempt fell inside the cooldown window.
    Cooldown,
    /// VPN / proxy was yes or unknown.
    Vpn,
    /// Datacenter was yes or unknown.
    Datacenter,
    /// The account was classified as young, including unknown or future age.
    YoungAccount,
    /// Account age was missing, in the future, or not representable.
    AccountAgeUnknown,
    /// The account sat in the middle age band and a network flag was present.
    MiddleBand,
    /// The account was established and a network flag was present.
    EstablishedAccount,
    /// Exactly one independent banned-account signal (after clamping).
    LinkedBanned1,
    /// Two or more independent banned-account signals (after clamping).
    LinkedBanned2Plus,
    /// Other linked accounts were reported.
    LinkedOther,
    /// A wallet age proof was supplied on this attempt.
    WalletProof,
}

impl Reason {
    /// Stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            Reason::ModeOff => "mode_off",
            Reason::BotAccount => "bot_account",
            Reason::AttemptCapUser => "attempt_cap_user",
            Reason::AttemptCapNetwork => "attempt_cap_network",
            Reason::Cooldown => "cooldown",
            Reason::Vpn => "vpn",
            Reason::Datacenter => "datacenter",
            Reason::YoungAccount => "young_account",
            Reason::AccountAgeUnknown => "account_age_unknown",
            Reason::MiddleBand => "middle_band",
            Reason::EstablishedAccount => "established_account",
            Reason::LinkedBanned1 => "linked_banned_1",
            Reason::LinkedBanned2Plus => "linked_banned_2plus",
            Reason::LinkedOther => "linked_other",
            Reason::WalletProof => "wallet_proof",
        }
    }
}

impl fmt::Debug for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// A staff alert code. Printed as its stable code.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AlertCode {
    /// Several independent signals link this attempt to a banned account.
    LinkedToBanned,
}

impl AlertCode {
    /// Stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            AlertCode::LinkedToBanned => "linked_to_banned",
        }
    }
}

impl fmt::Debug for AlertCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl fmt::Display for AlertCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// Why an attempt was denied. There is no ban, kick, or timeout reason.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DenyReason {
    /// The account is a bot.
    BotAccount,
    /// A per-user or per-network hourly cap was exceeded.
    AttemptCap,
    /// The attempt repeated inside the cooldown window.
    Cooldown,
}

impl DenyReason {
    /// Stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            DenyReason::BotAccount => "bot_account",
            DenyReason::AttemptCap => "attempt_cap",
            DenyReason::Cooldown => "cooldown",
        }
    }
}

impl fmt::Debug for DenyReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl fmt::Display for DenyReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// Risk tier. Higher is riskier. A denial does not remove the tier.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// No risk flag that changes the outcome.
    T0,
    /// Network flag on an account that is not a confirmed-young denial path.
    T1,
    /// Confirmed network plus young account, or a single banned-account lead.
    T2,
    /// Banned-account signals at or above the alert threshold.
    T3,
}

impl Tier {
    /// Stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            Tier::T0 => "tier_0",
            Tier::T1 => "tier_1",
            Tier::T2 => "tier_2",
            Tier::T3 => "tier_3",
        }
    }
}

impl fmt::Debug for Tier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl fmt::Display for Tier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// Challenge difficulty the runtime should issue. This module does not issue it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Challenge {
    /// Ordinary proof-of-work.
    Normal,
    /// Harder proof-of-work.
    Hard,
}

impl Challenge {
    /// Stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            Challenge::Normal => "normal",
            Challenge::Hard => "hard",
        }
    }
}

impl fmt::Debug for Challenge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl fmt::Display for Challenge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// What the runtime should do. There is no ban, kick, or timeout variant.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Let the member through.
    Pass,
    /// Let the member into a pending review role.
    PassPending {
        /// Hours until the pending review expires. A count, not a timestamp.
        expires_after_hours: u32,
    },
    /// Refuse this attempt. Not a ban, kick, or timeout.
    Deny(DenyReason),
}

impl Action {
    /// Stable machine code, without the pending-hour count.
    pub fn code(self) -> &'static str {
        match self {
            Action::Pass => "pass",
            Action::PassPending { .. } => "pass_pending",
            Action::Deny(_) => "deny",
        }
    }
}

impl fmt::Debug for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Action::Pass => f.write_str("pass"),
            Action::PassPending {
                expires_after_hours,
            } => {
                write!(f, "pass_pending:{expires_after_hours}")
            }
            Action::Deny(reason) => write!(f, "deny:{}", reason.code()),
        }
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

/// The decision for one attempt.
#[derive(Clone, PartialEq, Eq)]
pub struct Decision {
    /// Risk tier. Independent of a cap, cooldown, or bot denial.
    pub tier: Tier,
    /// Facts that contributed, in a fixed order, each at most once.
    pub reasons: Vec<Reason>,
    /// Challenge the runtime should issue.
    pub challenge: Challenge,
    /// Cooldown the runtime should record, in seconds.
    pub cooldown_secs: u32,
    /// Enforcement outcome. Never a ban, kick, or timeout.
    pub action: Action,
    /// Whether a staff review item should be opened.
    pub review_item: bool,
    /// Staff alert, if the banned-account threshold was met.
    pub alert: Option<AlertCode>,
}

impl fmt::Debug for Decision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decision")
            .field("tier", &self.tier.code())
            .field("reasons", &reason_codes(&self.reasons))
            .field("challenge", &self.challenge.code())
            .field("cooldown_secs", &self.cooldown_secs)
            .field("action", &self.action)
            .field("review", &yes_no(self.review_item))
            .field("alert", &alert_code(self.alert))
            .finish()
    }
}

impl fmt::Display for Decision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "tier={} reasons={} challenge={} cooldown_secs={} action={} review={} alert={}",
            self.tier.code(),
            reason_codes(&self.reasons),
            self.challenge.code(),
            self.cooldown_secs,
            self.action,
            yes_no(self.review_item),
            alert_code(self.alert)
        )
    }
}

fn reason_codes(reasons: &[Reason]) -> String {
    let mut out = String::new();
    for (index, reason) in reasons.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(reason.code());
    }
    out
}

fn alert_code(alert: Option<AlertCode>) -> &'static str {
    match alert {
        Some(code) => code.code(),
        None => "none",
    }
}

/// Decides one attempt from validated settings and plain facts.
///
/// `off` is inert. `shadow` and `live` share one path and return the same
/// decision. This module does not apply or record the decision.
pub fn decide(settings: &VerificationSettings, facts: &AttemptFacts) -> Decision {
    if settings.mode == Mode::Off {
        return Decision {
            tier: Tier::T0,
            reasons: vec![Reason::ModeOff],
            challenge: Challenge::Normal,
            cooldown_secs: 0,
            action: Action::Pass,
            review_item: false,
            alert: None,
        };
    }

    let age = classify_age(
        facts.at,
        facts.account_created_at,
        settings.young_account_days,
        settings.established_account_days,
    );
    let signals = facts.linked_banned_signals.min(3);
    let confirmed = facts.vpn == Tri::Yes || facts.datacenter == Tri::Yes;
    let any_flag = facts.vpn != Tri::No || facts.datacenter != Tri::No;
    let is_young = matches!(age, AgeKind::Young | AgeKind::Unknown);
    let mut tier = if signals >= settings.alert_min_linked_signals {
        Tier::T3
    } else if signals >= 1 || (confirmed && is_young) {
        Tier::T2
    } else if any_flag {
        Tier::T1
    } else {
        Tier::T0
    };
    // Wallet proof downgrades only a tier-2 caused by a confirmed network flag
    // plus a young account, with no banned-account signal. Datacenter counts as
    // that network flag so adding vpn cannot lower the tier.
    if facts.wallet_age_proof && tier == Tier::T2 && signals == 0 && confirmed && is_young {
        tier = Tier::T1;
    }

    // Inclusive limit on attempts already recorded, not counting this call.
    let over_user = u32::from(facts.attempts_user_last_hour) >= settings.max_attempts_per_user_hour;
    let over_network =
        u32::from(facts.attempts_network_last_hour) >= settings.max_attempts_per_network_hour;
    let cooled = in_cooldown(facts.at, facts.last_attempt_at, settings.cooldown_secs);
    let action = if facts.is_bot {
        Action::Deny(DenyReason::BotAccount)
    } else if over_user || over_network {
        Action::Deny(DenyReason::AttemptCap)
    } else if cooled {
        Action::Deny(DenyReason::Cooldown)
    } else if tier >= Tier::T2 {
        Action::PassPending {
            expires_after_hours: settings.pending_timeout_hours,
        }
    } else {
        Action::Pass
    };
    let challenge = if tier >= Tier::T1 {
        Challenge::Hard
    } else {
        Challenge::Normal
    };
    let cooldown_secs = if matches!(action, Action::Deny(_)) || tier >= Tier::T1 {
        settings.cooldown_secs
    } else {
        0
    };

    let mut reasons = Vec::new();
    if facts.is_bot {
        reasons.push(Reason::BotAccount);
    }
    if over_user {
        reasons.push(Reason::AttemptCapUser);
    }
    if over_network {
        reasons.push(Reason::AttemptCapNetwork);
    }
    if cooled {
        reasons.push(Reason::Cooldown);
    }
    if facts.vpn != Tri::No {
        reasons.push(Reason::Vpn);
    }
    if facts.datacenter != Tri::No {
        reasons.push(Reason::Datacenter);
    }
    if is_young && (any_flag || matches!(age, AgeKind::Unknown)) {
        reasons.push(Reason::YoungAccount);
    }
    if matches!(age, AgeKind::Unknown) {
        reasons.push(Reason::AccountAgeUnknown);
    }
    if matches!(age, AgeKind::Middle) && any_flag {
        reasons.push(Reason::MiddleBand);
    }
    if matches!(age, AgeKind::Established) && any_flag {
        reasons.push(Reason::EstablishedAccount);
    }
    if signals == 1 {
        reasons.push(Reason::LinkedBanned1);
    }
    if signals >= 2 {
        reasons.push(Reason::LinkedBanned2Plus);
    }
    if facts.linked_other_accounts > 0 {
        reasons.push(Reason::LinkedOther);
    }
    if facts.wallet_age_proof {
        reasons.push(Reason::WalletProof);
    }

    Decision {
        tier,
        reasons,
        challenge,
        cooldown_secs,
        action,
        review_item: tier >= Tier::T2,
        alert: if tier == Tier::T3 {
            Some(AlertCode::LinkedToBanned)
        } else {
            None
        },
    }
}

enum AgeKind {
    Young,
    Middle,
    Established,
    Unknown,
}

fn parse_mode_value(raw: Option<String>) -> Mode {
    let Some(raw) = raw else {
        return Mode::Off;
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "off" => Mode::Off,
        "shadow" => Mode::Shadow,
        "live" => Mode::Live,
        _ => Mode::Off,
    }
}

fn parse_u32(
    key: &'static str,
    raw: Option<String>,
    default: u32,
    min: u32,
    max: u32,
) -> Result<u32, SettingsError> {
    let Some(raw) = raw else {
        return Ok(default);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(default);
    }
    if !trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(SettingsError {
            key,
            kind: SettingsErrorKind::Malformed,
        });
    }
    let value: u64 = match trimmed.parse() {
        Ok(value) => value,
        Err(_) => {
            return Err(SettingsError {
                key,
                kind: SettingsErrorKind::Overflow,
            });
        }
    };
    if value > u64::from(u32::MAX) {
        return Err(SettingsError {
            key,
            kind: SettingsErrorKind::Overflow,
        });
    }
    let value = value as u32;
    if value < min || value > max {
        return Err(SettingsError {
            key,
            kind: SettingsErrorKind::OutOfRange,
        });
    }
    Ok(value)
}

fn classify_age(at: i64, created: Option<i64>, young_days: u32, established_days: u32) -> AgeKind {
    let Some(created) = created else {
        return AgeKind::Unknown;
    };
    let elapsed = i128::from(at) - i128::from(created);
    if elapsed < 0 {
        return AgeKind::Unknown;
    }
    let days = elapsed / i128::from(SECONDS_PER_DAY);
    if days < i128::from(young_days) {
        AgeKind::Young
    } else if days >= i128::from(established_days) {
        AgeKind::Established
    } else {
        AgeKind::Middle
    }
}

fn in_cooldown(at: i64, last: Option<i64>, cooldown_secs: u32) -> bool {
    let Some(last) = last else {
        return false;
    };
    let elapsed = i128::from(at) - i128::from(last);
    elapsed < i128::from(cooldown_secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: i64 = 1_700_000_000;
    /// Literal pending hours the tier table expects under default settings.
    const TABLE_PENDING_HOURS: u32 = 24;

    fn parse_with(pairs: &[(&str, &str)]) -> Result<VerificationSettings, SettingsError> {
        VerificationSettings::parse(|key| {
            pairs
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_string())
        })
    }

    fn live(extra: &[(&str, &str)]) -> VerificationSettings {
        VerificationSettings::parse(|key| {
            if key == KEY_MODE {
                return Some("live".to_string());
            }
            extra
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_string())
        })
        .unwrap_or_else(|err| panic!("live settings refused: {err}"))
    }

    fn assert_value_hidden(err: &SettingsError, raw: &str) {
        let display = err.to_string();
        let debug = format!("{err:?}");
        assert!(
            !display.contains(raw),
            "display echoed the value: {display}"
        );
        assert!(!debug.contains(raw), "debug echoed the value: {debug}");
    }

    fn base() -> AttemptFacts {
        AttemptFacts {
            guild_id: 42,
            user_id: 43,
            at: AT,
            account_created_at: Some(AT - 200 * SECONDS_PER_DAY),
            vpn: Tri::No,
            datacenter: Tri::No,
            linked_banned_signals: 0,
            linked_other_accounts: 0,
            attempts_user_last_hour: 0,
            attempts_network_last_hour: 0,
            last_attempt_at: None,
            wallet_age_proof: false,
            is_bot: false,
        }
    }

    #[test]
    fn settings_defaults_when_unset() {
        let settings = VerificationSettings::parse(|_| None).unwrap();
        assert_eq!(settings.mode(), Mode::Off);
        assert_eq!(settings.established_account_days(), 90);
        assert_eq!(settings.young_account_days(), 30);
        assert_eq!(settings.pending_timeout_hours(), 24);
        assert_eq!(settings.max_attempts_per_user_hour(), 5);
        assert_eq!(settings.max_attempts_per_network_hour(), 20);
        assert_eq!(settings.cooldown_secs(), 120);
        assert_eq!(settings.alert_min_linked_signals(), 2);
    }

    #[test]
    fn settings_empty_and_whitespace_use_defaults() {
        let settings = parse_with(&[
            (KEY_MODE, "   "),
            (KEY_ESTABLISHED_ACCOUNT_DAYS, ""),
            (KEY_YOUNG_ACCOUNT_DAYS, " "),
            (KEY_PENDING_TIMEOUT_HOURS, "\t"),
            (KEY_MAX_ATTEMPTS_PER_USER_HOUR, ""),
            (KEY_MAX_ATTEMPTS_PER_NETWORK_HOUR, "  "),
            (KEY_COOLDOWN_SECS, ""),
            (KEY_ALERT_MIN_LINKED_SIGNALS, " "),
        ])
        .unwrap();
        assert_eq!(settings.mode(), Mode::Off);
        assert_eq!(settings.established_account_days(), 90);
        assert_eq!(settings.young_account_days(), 30);
        assert_eq!(settings.pending_timeout_hours(), 24);
        assert_eq!(settings.max_attempts_per_user_hour(), 5);
        assert_eq!(settings.max_attempts_per_network_hour(), 20);
        assert_eq!(settings.cooldown_secs(), 120);
        assert_eq!(settings.alert_min_linked_signals(), 2);
    }

    #[test]
    fn settings_bounds_inclusive() {
        let established_min = parse_with(&[
            (KEY_ESTABLISHED_ACCOUNT_DAYS, "7"),
            (KEY_YOUNG_ACCOUNT_DAYS, "1"),
        ])
        .unwrap();
        assert_eq!(established_min.established_account_days(), 7);
        assert_eq!(established_min.young_account_days(), 1);

        let established_max = parse_with(&[(KEY_ESTABLISHED_ACCOUNT_DAYS, "3650")]).unwrap();
        assert_eq!(established_max.established_account_days(), 3650);

        let young_min = parse_with(&[(KEY_YOUNG_ACCOUNT_DAYS, "1")]).unwrap();
        assert_eq!(young_min.young_account_days(), 1);

        let young_max = parse_with(&[
            (KEY_YOUNG_ACCOUNT_DAYS, "365"),
            (KEY_ESTABLISHED_ACCOUNT_DAYS, "3650"),
        ])
        .unwrap();
        assert_eq!(young_max.young_account_days(), 365);
        assert_eq!(young_max.established_account_days(), 3650);

        let pending = parse_with(&[
            (KEY_PENDING_TIMEOUT_HOURS, "1"),
            (KEY_MAX_ATTEMPTS_PER_USER_HOUR, "1"),
            (KEY_MAX_ATTEMPTS_PER_NETWORK_HOUR, "1"),
            (KEY_COOLDOWN_SECS, "0"),
            (KEY_ALERT_MIN_LINKED_SIGNALS, "1"),
        ])
        .unwrap();
        assert_eq!(pending.pending_timeout_hours(), 1);
        assert_eq!(pending.max_attempts_per_user_hour(), 1);
        assert_eq!(pending.max_attempts_per_network_hour(), 1);
        assert_eq!(pending.cooldown_secs(), 0);
        assert_eq!(pending.alert_min_linked_signals(), 1);

        let tops = parse_with(&[
            (KEY_PENDING_TIMEOUT_HOURS, "168"),
            (KEY_MAX_ATTEMPTS_PER_USER_HOUR, "60"),
            (KEY_MAX_ATTEMPTS_PER_NETWORK_HOUR, "500"),
            (KEY_COOLDOWN_SECS, "3600"),
            (KEY_ALERT_MIN_LINKED_SIGNALS, "3"),
        ])
        .unwrap();
        assert_eq!(tops.pending_timeout_hours(), 168);
        assert_eq!(tops.max_attempts_per_user_hour(), 60);
        assert_eq!(tops.max_attempts_per_network_hour(), 500);
        assert_eq!(tops.cooldown_secs(), 3600);
        assert_eq!(tops.alert_min_linked_signals(), 3);
    }

    #[test]
    fn settings_bounds_exclusive() {
        let cases = [
            (KEY_ESTABLISHED_ACCOUNT_DAYS, "6"),
            (KEY_ESTABLISHED_ACCOUNT_DAYS, "3651"),
            (KEY_YOUNG_ACCOUNT_DAYS, "0"),
            (KEY_YOUNG_ACCOUNT_DAYS, "366"),
            (KEY_PENDING_TIMEOUT_HOURS, "0"),
            (KEY_PENDING_TIMEOUT_HOURS, "169"),
            (KEY_MAX_ATTEMPTS_PER_USER_HOUR, "0"),
            (KEY_MAX_ATTEMPTS_PER_USER_HOUR, "61"),
            (KEY_MAX_ATTEMPTS_PER_NETWORK_HOUR, "0"),
            (KEY_MAX_ATTEMPTS_PER_NETWORK_HOUR, "501"),
            (KEY_COOLDOWN_SECS, "3601"),
            (KEY_ALERT_MIN_LINKED_SIGNALS, "0"),
            (KEY_ALERT_MIN_LINKED_SIGNALS, "4"),
        ];
        for (key, raw) in cases {
            let err = parse_with(&[(key, raw)]).unwrap_err();
            assert_eq!(err.key(), key, "{key}={raw}");
            assert_eq!(err.kind(), SettingsErrorKind::OutOfRange, "{key}={raw}");
            assert_value_hidden(&err, raw);
        }
    }

    #[test]
    fn settings_young_not_less_than_established_is_inconsistent() {
        let equal = parse_with(&[
            (KEY_YOUNG_ACCOUNT_DAYS, "90"),
            (KEY_ESTABLISHED_ACCOUNT_DAYS, "90"),
        ])
        .unwrap_err();
        assert_eq!(equal.key(), KEY_YOUNG_ACCOUNT_DAYS);
        assert_eq!(equal.kind(), SettingsErrorKind::Inconsistent);
        assert_value_hidden(&equal, "90");

        let greater = parse_with(&[
            (KEY_YOUNG_ACCOUNT_DAYS, "31"),
            (KEY_ESTABLISHED_ACCOUNT_DAYS, "30"),
        ])
        .unwrap_err();
        assert_eq!(greater.key(), KEY_YOUNG_ACCOUNT_DAYS);
        assert_eq!(greater.kind(), SettingsErrorKind::Inconsistent);
        assert_value_hidden(&greater, "31");

        let ok = parse_with(&[
            (KEY_YOUNG_ACCOUNT_DAYS, "29"),
            (KEY_ESTABLISHED_ACCOUNT_DAYS, "30"),
        ])
        .unwrap();
        assert_eq!(ok.young_account_days(), 29);
        assert_eq!(ok.established_account_days(), 30);
    }

    #[test]
    fn settings_malformed_names_the_key_only() {
        let cases = [
            (KEY_ESTABLISHED_ACCOUNT_DAYS, "abc"),
            (KEY_YOUNG_ACCOUNT_DAYS, "-1"),
            (KEY_PENDING_TIMEOUT_HOURS, "+5"),
            (KEY_MAX_ATTEMPTS_PER_USER_HOUR, "1.5"),
            (KEY_MAX_ATTEMPTS_PER_NETWORK_HOUR, "1e2"),
            (KEY_COOLDOWN_SECS, "3 0"),
            (KEY_ALERT_MIN_LINKED_SIGNALS, "0x2"),
        ];
        for (key, raw) in cases {
            let err = parse_with(&[(key, raw)]).unwrap_err();
            assert_eq!(err.key(), key, "{raw}");
            assert_eq!(err.kind(), SettingsErrorKind::Malformed, "{raw}");
            assert_eq!(err.code(), "malformed");
            assert_value_hidden(&err, raw);
        }
    }

    #[test]
    fn settings_unicode_digits_are_malformed() {
        let fullwidth = "\u{FF19}\u{FF10}";
        let err = parse_with(&[(KEY_ESTABLISHED_ACCOUNT_DAYS, fullwidth)]).unwrap_err();
        assert_eq!(err.key(), KEY_ESTABLISHED_ACCOUNT_DAYS);
        assert_eq!(err.kind(), SettingsErrorKind::Malformed);
        assert_value_hidden(&err, fullwidth);

        let arabic = "\u{0661}";
        let err = parse_with(&[(KEY_YOUNG_ACCOUNT_DAYS, arabic)]).unwrap_err();
        assert_eq!(err.key(), KEY_YOUNG_ACCOUNT_DAYS);
        assert_eq!(err.kind(), SettingsErrorKind::Malformed);
        assert_value_hidden(&err, arabic);
    }

    #[test]
    fn settings_overflow_names_the_key_only() {
        let raw = "9".repeat(40);
        let err = parse_with(&[(KEY_COOLDOWN_SECS, &raw)]).unwrap_err();
        assert_eq!(err.key(), KEY_COOLDOWN_SECS);
        assert_eq!(err.kind(), SettingsErrorKind::Overflow);
        assert_eq!(err.code(), "overflow");
        assert_value_hidden(&err, &raw);
    }

    #[test]
    fn settings_unrecognised_mode_is_off() {
        for raw in ["on", "true", "1", "enabled", "LIVE!", "\u{043E}ff"] {
            let settings = parse_with(&[(KEY_MODE, raw)]).unwrap();
            assert_eq!(settings.mode(), Mode::Off, "{raw}");
        }
    }

    #[test]
    fn settings_mode_accepts_off_shadow_live() {
        assert_eq!(parse_with(&[(KEY_MODE, "off")]).unwrap().mode(), Mode::Off);
        assert_eq!(
            parse_with(&[(KEY_MODE, "SHADOW")]).unwrap().mode(),
            Mode::Shadow
        );
        assert_eq!(
            parse_with(&[(KEY_MODE, " Live ")]).unwrap().mode(),
            Mode::Live
        );
    }

    #[test]
    fn settings_first_bad_key_fails_the_whole_parse() {
        let err = parse_with(&[
            (KEY_ESTABLISHED_ACCOUNT_DAYS, "nope"),
            (KEY_YOUNG_ACCOUNT_DAYS, "also-bad"),
        ])
        .unwrap_err();
        assert_eq!(err.key(), KEY_ESTABLISHED_ACCOUNT_DAYS);
        assert_eq!(err.kind(), SettingsErrorKind::Malformed);
        assert_value_hidden(&err, "nope");
        assert_value_hidden(&err, "also-bad");
    }

    #[test]
    fn tier_table_every_cell() {
        let settings = live(&[]);
        let lines: Vec<&str> = TIER_TABLE.lines().filter(|line| !line.is_empty()).collect();
        assert_eq!(
            lines.len(),
            270,
            "vpn x datacenter x age x signals x wallet"
        );
        for line in lines {
            let (facts, expected) = expected_cell(line);
            let got = decide(&settings, &facts);
            assert_eq!(got.tier, expected.tier, "{line}");
            assert_eq!(got.action, expected.action, "{line}");
            assert_eq!(got.challenge, expected.challenge, "{line}");
            assert_eq!(got.cooldown_secs, expected.cooldown_secs, "{line}");
            assert_eq!(got.review_item, expected.review_item, "{line}");
            assert_eq!(got.alert, expected.alert, "{line}");
            assert_eq!(got.reasons, expected.reasons, "{line}");
        }
    }

    #[test]
    fn boundary_established_days() {
        let settings = live(&[]);
        let mut exact = base();
        exact.vpn = Tri::Yes;
        exact.account_created_at = Some(AT - 90 * SECONDS_PER_DAY);
        let at_90 = decide(&settings, &exact);
        assert_eq!(at_90.tier, Tier::T1);
        assert_eq!(at_90.action, Action::Pass);
        assert_eq!(at_90.challenge, Challenge::Hard);
        assert_eq!(at_90.cooldown_secs, 120);
        assert!(!at_90.review_item);
        assert_eq!(at_90.alert, None);
        assert_eq!(at_90.reasons, vec![Reason::Vpn, Reason::EstablishedAccount]);

        let mut just_under = exact;
        just_under.account_created_at = Some(AT - 89 * SECONDS_PER_DAY);
        let at_89 = decide(&settings, &just_under);
        assert_eq!(at_89.tier, Tier::T1);
        assert_eq!(at_89.action, Action::Pass);
        assert_eq!(at_89.reasons, vec![Reason::Vpn, Reason::MiddleBand]);

        let mut one_second_under = exact;
        one_second_under.account_created_at = Some(AT - 90 * SECONDS_PER_DAY + 1);
        let almost = decide(&settings, &one_second_under);
        assert_eq!(almost.reasons, vec![Reason::Vpn, Reason::MiddleBand]);
    }

    #[test]
    fn boundary_young_days() {
        let settings = live(&[]);
        let mut exact = base();
        exact.vpn = Tri::Yes;
        exact.account_created_at = Some(AT - 30 * SECONDS_PER_DAY);
        let at_30 = decide(&settings, &exact);
        assert_eq!(at_30.tier, Tier::T1);
        assert_eq!(at_30.action, Action::Pass);
        assert_eq!(at_30.challenge, Challenge::Hard);
        assert_eq!(at_30.reasons, vec![Reason::Vpn, Reason::MiddleBand]);

        let mut just_under = exact;
        just_under.account_created_at = Some(AT - 29 * SECONDS_PER_DAY);
        let at_29 = decide(&settings, &just_under);
        assert_eq!(at_29.tier, Tier::T2);
        assert_eq!(
            at_29.action,
            Action::PassPending {
                expires_after_hours: 24
            }
        );
        assert!(at_29.review_item);
        assert_eq!(at_29.alert, None);
        assert_eq!(at_29.reasons, vec![Reason::Vpn, Reason::YoungAccount]);

        let mut one_second_under = exact;
        one_second_under.account_created_at = Some(AT - 30 * SECONDS_PER_DAY + 1);
        let almost = decide(&settings, &one_second_under);
        assert_eq!(almost.tier, Tier::T2);
        assert_eq!(almost.reasons, vec![Reason::Vpn, Reason::YoungAccount]);
    }

    #[test]
    fn boundary_linked_signals() {
        let settings = live(&[]);
        let none = decide(&settings, &base());
        assert_eq!(none.tier, Tier::T0);
        assert_eq!(none.action, Action::Pass);
        assert_eq!(none.challenge, Challenge::Normal);
        assert_eq!(none.cooldown_secs, 0);
        assert!(!none.review_item);
        assert_eq!(none.alert, None);
        assert!(none.reasons.is_empty());

        let mut one = base();
        one.linked_banned_signals = 1;
        let lead = decide(&settings, &one);
        assert_eq!(lead.tier, Tier::T2);
        assert_eq!(
            lead.action,
            Action::PassPending {
                expires_after_hours: 24
            }
        );
        assert!(lead.review_item);
        assert_eq!(lead.alert, None);
        assert_eq!(lead.reasons, vec![Reason::LinkedBanned1]);

        let mut two = base();
        two.linked_banned_signals = 2;
        let alerted = decide(&settings, &two);
        assert_eq!(alerted.tier, Tier::T3);
        assert_eq!(
            alerted.action,
            Action::PassPending {
                expires_after_hours: 24
            }
        );
        assert!(alerted.review_item);
        assert_eq!(alerted.alert, Some(AlertCode::LinkedToBanned));
        assert_eq!(alerted.reasons, vec![Reason::LinkedBanned2Plus]);
    }

    #[test]
    fn boundary_attempt_caps() {
        // Caps are inclusive limits on attempts already recorded, not counting
        // this call. Recorded N-1 passes. Recorded N denies. Literals, not the
        // settings getters.
        let settings = live(&[]);
        let mut under_user = base();
        under_user.attempts_user_last_hour = 4;
        let allowed = decide(&settings, &under_user);
        assert_eq!(allowed.action, Action::Pass);
        assert_eq!(allowed.action.code(), "pass");
        assert!(allowed.reasons.is_empty());

        let mut at_user = base();
        at_user.attempts_user_last_hour = 5;
        let denied = decide(&settings, &at_user);
        assert_eq!(denied.action, Action::Deny(DenyReason::AttemptCap));
        assert_eq!(denied.action.code(), "deny");
        assert_eq!(DenyReason::AttemptCap.code(), "attempt_cap");
        assert_eq!(denied.cooldown_secs, 120);
        assert_eq!(denied.tier, Tier::T0);
        assert_eq!(denied.reasons, vec![Reason::AttemptCapUser]);
        assert_eq!(Reason::AttemptCapUser.code(), "attempt_cap_user");

        let mut over_user = base();
        over_user.attempts_user_last_hour = 6;
        assert_eq!(
            decide(&settings, &over_user).action,
            Action::Deny(DenyReason::AttemptCap)
        );

        let mut under_net = base();
        under_net.attempts_network_last_hour = 19;
        let net_allowed = decide(&settings, &under_net);
        assert_eq!(net_allowed.action, Action::Pass);
        assert_eq!(net_allowed.action.code(), "pass");
        assert!(net_allowed.reasons.is_empty());

        let mut at_net = base();
        at_net.attempts_network_last_hour = 20;
        let denied_net = decide(&settings, &at_net);
        assert_eq!(denied_net.action, Action::Deny(DenyReason::AttemptCap));
        assert_eq!(denied_net.action.code(), "deny");
        assert_eq!(denied_net.reasons, vec![Reason::AttemptCapNetwork]);
        assert_eq!(Reason::AttemptCapNetwork.code(), "attempt_cap_network");

        let mut over_net = base();
        over_net.attempts_network_last_hour = 21;
        assert_eq!(
            decide(&settings, &over_net).action,
            Action::Deny(DenyReason::AttemptCap)
        );

        let mut both = base();
        both.attempts_user_last_hour = 5;
        both.attempts_network_last_hour = 20;
        let both_denied = decide(&settings, &both);
        assert_eq!(both_denied.action, Action::Deny(DenyReason::AttemptCap));
        assert_eq!(both_denied.action.code(), "deny");
        assert_eq!(
            both_denied.reasons,
            vec![Reason::AttemptCapUser, Reason::AttemptCapNetwork]
        );

        let custom = live(&[(KEY_MAX_ATTEMPTS_PER_USER_HOUR, "1")]);
        let mut under_custom = base();
        under_custom.attempts_user_last_hour = 0;
        assert_eq!(decide(&custom, &under_custom).action.code(), "pass");
        let mut at_custom = base();
        at_custom.attempts_user_last_hour = 1;
        let custom_denied = decide(&custom, &at_custom);
        assert_eq!(custom_denied.action, Action::Deny(DenyReason::AttemptCap));
        assert_eq!(custom_denied.action.code(), "deny");
        assert_eq!(custom_denied.reasons, vec![Reason::AttemptCapUser]);

        let custom_net = live(&[(KEY_MAX_ATTEMPTS_PER_NETWORK_HOUR, "2")]);
        let mut under_net_custom = base();
        under_net_custom.attempts_network_last_hour = 1;
        assert_eq!(decide(&custom_net, &under_net_custom).action.code(), "pass");
        let mut at_net_custom = base();
        at_net_custom.attempts_network_last_hour = 2;
        let custom_net_denied = decide(&custom_net, &at_net_custom);
        assert_eq!(
            custom_net_denied.action,
            Action::Deny(DenyReason::AttemptCap)
        );
        assert_eq!(custom_net_denied.reasons, vec![Reason::AttemptCapNetwork]);
    }

    #[test]
    fn boundary_cooldown() {
        let settings = live(&[]);
        let mut exact = base();
        exact.last_attempt_at = Some(AT - 120);
        let at_window = decide(&settings, &exact);
        assert_eq!(at_window.action, Action::Pass);
        assert!(at_window.reasons.is_empty());

        let mut inside = base();
        inside.last_attempt_at = Some(AT - 119);
        let denied = decide(&settings, &inside);
        assert_eq!(denied.action, Action::Deny(DenyReason::Cooldown));
        assert_eq!(denied.tier, Tier::T0);
        assert_eq!(denied.cooldown_secs, 120);
        assert_eq!(denied.reasons, vec![Reason::Cooldown]);
        assert!(!denied.review_item);
        assert_eq!(denied.alert, None);

        let mut future_last = base();
        future_last.last_attempt_at = Some(AT + 1);
        assert_eq!(
            decide(&settings, &future_last).action,
            Action::Deny(DenyReason::Cooldown)
        );

        let zero = live(&[(KEY_COOLDOWN_SECS, "0")]);
        let mut same_second = base();
        same_second.last_attempt_at = Some(AT);
        assert_eq!(decide(&zero, &same_second).action, Action::Pass);
        let mut skewed = base();
        skewed.last_attempt_at = Some(AT + 5);
        assert_eq!(
            decide(&zero, &skewed).action,
            Action::Deny(DenyReason::Cooldown)
        );
    }

    #[test]
    fn future_and_missing_age_fail_closed() {
        let settings = live(&[]);
        let mut future = base();
        future.vpn = Tri::Yes;
        future.account_created_at = Some(AT + 100 * SECONDS_PER_DAY);
        let denied_path = decide(&settings, &future);
        assert_eq!(denied_path.tier, Tier::T2);
        assert_eq!(
            denied_path.action,
            Action::PassPending {
                expires_after_hours: 24
            }
        );
        assert_eq!(
            denied_path.reasons,
            vec![Reason::Vpn, Reason::YoungAccount, Reason::AccountAgeUnknown]
        );
        assert!(!denied_path.reasons.contains(&Reason::EstablishedAccount));

        let mut missing = base();
        missing.vpn = Tri::Yes;
        missing.account_created_at = None;
        let missing_decision = decide(&settings, &missing);
        assert_eq!(missing_decision.tier, Tier::T2);
        assert_eq!(
            missing_decision.reasons,
            vec![Reason::Vpn, Reason::YoungAccount, Reason::AccountAgeUnknown]
        );

        let mut quiet = base();
        quiet.account_created_at = None;
        let quiet_decision = decide(&settings, &quiet);
        assert_eq!(quiet_decision.tier, Tier::T0);
        assert_eq!(quiet_decision.action, Action::Pass);
        assert_eq!(
            quiet_decision.reasons,
            vec![Reason::YoungAccount, Reason::AccountAgeUnknown]
        );
    }

    #[test]
    fn unknown_lookups_never_deny() {
        let settings = live(&[]);
        let ages = [
            Some(AT - 10 * SECONDS_PER_DAY),
            Some(AT - 60 * SECONDS_PER_DAY),
            Some(AT - 120 * SECONDS_PER_DAY),
            None,
            Some(AT + SECONDS_PER_DAY),
        ];
        for vpn in [Tri::No, Tri::Unknown, Tri::Yes] {
            for datacenter in [Tri::No, Tri::Unknown, Tri::Yes] {
                if vpn != Tri::Unknown && datacenter != Tri::Unknown {
                    continue;
                }
                for created in ages {
                    let mut facts = base();
                    facts.vpn = vpn;
                    facts.datacenter = datacenter;
                    facts.account_created_at = created;
                    let decision = decide(&settings, &facts);
                    assert!(
                        !matches!(decision.action, Action::Deny(_)),
                        "unknown lookup denied: {decision}"
                    );
                }
            }
        }

        let mut established = base();
        established.vpn = Tri::Unknown;
        established.account_created_at = Some(AT - 120 * SECONDS_PER_DAY);
        let decision = decide(&settings, &established);
        assert_eq!(decision.tier, Tier::T1);
        assert_eq!(decision.action, Action::Pass);
        assert_eq!(decision.challenge, Challenge::Hard);
        assert_eq!(
            decision.reasons,
            vec![Reason::Vpn, Reason::EstablishedAccount]
        );
    }

    #[test]
    fn unknown_plus_young_does_not_drop_below_middle() {
        let settings = live(&[]);
        let mut middle = base();
        middle.vpn = Tri::Unknown;
        middle.account_created_at = Some(AT - 60 * SECONDS_PER_DAY);
        let mut young = middle;
        young.account_created_at = Some(AT - 10 * SECONDS_PER_DAY);
        let older = decide(&settings, &middle);
        let newer = decide(&settings, &young);
        assert_eq!(older.tier, Tier::T1);
        assert_eq!(newer.tier, Tier::T1);
        assert!(newer.tier >= older.tier);
        assert_eq!(newer.action, Action::Pass);
    }

    #[test]
    fn bot_is_denied_and_wins_over_caps() {
        let settings = live(&[]);
        let mut bot = base();
        bot.is_bot = true;
        let decision = decide(&settings, &bot);
        assert_eq!(decision.action, Action::Deny(DenyReason::BotAccount));
        assert_eq!(decision.reasons, vec![Reason::BotAccount]);

        let mut both = bot;
        both.attempts_user_last_hour = 6;
        both.vpn = Tri::Yes;
        let denied = decide(&settings, &both);
        assert_eq!(denied.action, Action::Deny(DenyReason::BotAccount));
        assert_eq!(
            denied.reasons,
            vec![
                Reason::BotAccount,
                Reason::AttemptCapUser,
                Reason::Vpn,
                Reason::EstablishedAccount
            ]
        );
    }

    #[test]
    fn caps_before_tiers_and_cooldown() {
        let settings = live(&[]);
        let mut facts = base();
        facts.attempts_user_last_hour = 6;
        facts.vpn = Tri::Yes;
        facts.account_created_at = Some(AT - 10 * SECONDS_PER_DAY);
        facts.last_attempt_at = Some(AT - 10);
        let decision = decide(&settings, &facts);
        assert_eq!(decision.action, Action::Deny(DenyReason::AttemptCap));
        assert_eq!(decision.tier, Tier::T2);
        assert!(decision.review_item);
        assert_eq!(decision.alert, None);
        assert_eq!(
            decision.reasons,
            vec![
                Reason::AttemptCapUser,
                Reason::Cooldown,
                Reason::Vpn,
                Reason::YoungAccount
            ]
        );
    }

    #[test]
    fn cooldown_is_not_a_new_risk_tier() {
        let settings = live(&[]);
        let mut facts = base();
        facts.last_attempt_at = Some(AT - 1);
        let decision = decide(&settings, &facts);
        assert_eq!(decision.action, Action::Deny(DenyReason::Cooldown));
        assert_eq!(decision.tier, Tier::T0);
        assert_eq!(decision.reasons, vec![Reason::Cooldown]);
    }

    #[test]
    fn wallet_downgrade_only_without_banned_link() {
        let settings = live(&[]);
        let mut vpn_young = base();
        vpn_young.vpn = Tri::Yes;
        vpn_young.account_created_at = Some(AT - 10 * SECONDS_PER_DAY);
        vpn_young.wallet_age_proof = true;
        let downgraded = decide(&settings, &vpn_young);
        assert_eq!(downgraded.tier, Tier::T1);
        assert_eq!(downgraded.action, Action::Pass);
        assert_eq!(downgraded.challenge, Challenge::Hard);
        assert!(!downgraded.review_item);
        assert_eq!(
            downgraded.reasons,
            vec![Reason::Vpn, Reason::YoungAccount, Reason::WalletProof]
        );

        let mut linked = vpn_young;
        linked.linked_banned_signals = 1;
        let kept = decide(&settings, &linked);
        assert_eq!(kept.tier, Tier::T2);
        assert_eq!(
            kept.action,
            Action::PassPending {
                expires_after_hours: 24
            }
        );
        assert!(kept.review_item);
        assert_eq!(kept.alert, None);

        let mut datacenter = base();
        datacenter.datacenter = Tri::Yes;
        datacenter.account_created_at = Some(AT - 10 * SECONDS_PER_DAY);
        datacenter.wallet_age_proof = true;
        let dc = decide(&settings, &datacenter);
        assert_eq!(dc.tier, Tier::T1);
        assert_eq!(dc.action, Action::Pass);

        let mut alerted = vpn_young;
        alerted.linked_banned_signals = 2;
        let tier3 = decide(&settings, &alerted);
        assert_eq!(tier3.tier, Tier::T3);
        assert_eq!(tier3.alert, Some(AlertCode::LinkedToBanned));
    }

    #[test]
    fn monotonicity_seeded_sweep() {
        let configs = [
            live(&[]),
            live(&[(KEY_ALERT_MIN_LINKED_SIGNALS, "1")]),
            live(&[(KEY_ALERT_MIN_LINKED_SIGNALS, "3")]),
            live(&[
                (KEY_YOUNG_ACCOUNT_DAYS, "7"),
                (KEY_ESTABLISHED_ACCOUNT_DAYS, "8"),
                (KEY_COOLDOWN_SECS, "0"),
            ]),
        ];
        let mut rng = Lcg(0x5650_3101);
        let mut saw_increase = false;
        for index in 0..20_000 {
            let settings = &configs[index % configs.len()];
            let left = random_facts(&mut rng);
            let right = more_risk(&left, &mut rng);
            let tier_a = decide(settings, &left).tier;
            let tier_b = decide(settings, &right).tier;
            assert!(
                tier_b >= tier_a,
                "pair {index}: {} -> {}",
                tier_a.code(),
                tier_b.code()
            );
            if tier_b > tier_a {
                saw_increase = true;
            }
        }
        assert!(saw_increase, "sweep never observed a tier increase");
    }

    #[test]
    fn shadow_equals_live() {
        let live_settings = live(&[]);
        let shadow_settings = parse_with(&[(KEY_MODE, "shadow")]).unwrap();
        let samples = [
            base(),
            {
                let mut facts = base();
                facts.vpn = Tri::Yes;
                facts.account_created_at = Some(AT - 10 * SECONDS_PER_DAY);
                facts
            },
            {
                let mut facts = base();
                facts.linked_banned_signals = 2;
                facts.is_bot = true;
                facts.attempts_user_last_hour = 9;
                facts
            },
        ];
        for facts in samples {
            let live_decision = decide(&live_settings, &facts);
            let shadow_decision = decide(&shadow_settings, &facts);
            assert_eq!(shadow_decision, live_decision);
        }
        let mut young_vpn = base();
        young_vpn.vpn = Tri::Yes;
        young_vpn.account_created_at = Some(AT - 10 * SECONDS_PER_DAY);
        let decision = decide(&shadow_settings, &young_vpn);
        assert_eq!(decision.tier, Tier::T2);
        assert_eq!(
            decision.action,
            Action::PassPending {
                expires_after_hours: 24
            }
        );
        assert!(decision.review_item);
        assert_eq!(decision.alert, None);
    }

    #[test]
    fn off_is_inert() {
        let settings = VerificationSettings::parse(|_| None).unwrap();
        assert_eq!(settings.mode(), Mode::Off);
        let mut facts = base();
        facts.is_bot = true;
        facts.vpn = Tri::Yes;
        facts.datacenter = Tri::Unknown;
        facts.linked_banned_signals = 3;
        facts.attempts_user_last_hour = 100;
        facts.attempts_network_last_hour = 100;
        facts.last_attempt_at = Some(AT - 1);
        facts.account_created_at = None;
        facts.wallet_age_proof = true;
        facts.linked_other_accounts = 4;
        let decision = decide(&settings, &facts);
        assert_eq!(
            decision,
            Decision {
                tier: Tier::T0,
                reasons: vec![Reason::ModeOff],
                challenge: Challenge::Normal,
                cooldown_secs: 0,
                action: Action::Pass,
                review_item: false,
                alert: None,
            }
        );
    }

    #[test]
    fn action_and_tier_variants_are_exhaustive() {
        let actions = [
            Action::Pass,
            Action::PassPending {
                expires_after_hours: 24,
            },
            Action::Deny(DenyReason::BotAccount),
            Action::Deny(DenyReason::AttemptCap),
            Action::Deny(DenyReason::Cooldown),
        ];
        let mut codes = Vec::new();
        for action in &actions {
            codes.push(action_variant(action));
        }
        assert_eq!(
            codes,
            vec![
                "pass",
                "pass_pending",
                "bot_account",
                "attempt_cap",
                "cooldown"
            ]
        );

        let tiers = [Tier::T0, Tier::T1, Tier::T2, Tier::T3];
        let mut tier_codes = Vec::new();
        for tier in tiers {
            tier_codes.push(tier_variant(tier));
        }
        assert_eq!(tier_codes, vec!["tier_0", "tier_1", "tier_2", "tier_3"]);
    }

    #[test]
    fn sentinel_no_ids_or_timestamps_in_output() {
        let guild = 1_111_222_233_334_444_555_u64;
        let user = 5_555_666_677_778_888_999_u64;
        let at = 1_700_000_000_123_i64;
        let created = 1_600_000_000_456_i64;
        let last = 1_699_999_999_888_i64;
        let facts = AttemptFacts {
            guild_id: guild,
            user_id: user,
            at,
            account_created_at: Some(created),
            vpn: Tri::Yes,
            datacenter: Tri::Unknown,
            linked_banned_signals: 1,
            linked_other_accounts: 2,
            attempts_user_last_hour: 3,
            attempts_network_last_hour: 4,
            last_attempt_at: Some(last),
            wallet_age_proof: true,
            is_bot: false,
        };
        let hostile = "hostile-value-ZZZ";
        let err = parse_with(&[(KEY_ESTABLISHED_ACCOUNT_DAYS, hostile)])
            .expect_err("hostile value must be refused");
        let decision = decide(&live(&[]), &facts);
        let blobs = [
            format!("{facts:?}"),
            format!("{facts}"),
            format!("{decision:?}"),
            format!("{decision}"),
            format!("{err:?}"),
            format!("{err}"),
        ];
        let needles = [
            guild.to_string(),
            user.to_string(),
            at.to_string(),
            created.to_string(),
            last.to_string(),
            hostile.to_string(),
        ];
        for blob in &blobs {
            for needle in &needles {
                assert!(!blob.contains(needle), "output contained {needle}: {blob}");
            }
        }
    }

    #[test]
    fn extremes_do_not_panic() {
        let settings = live(&[]);
        let samples = [
            AttemptFacts {
                guild_id: u64::MAX,
                user_id: u64::MAX,
                at: i64::MIN,
                account_created_at: Some(i64::MAX),
                vpn: Tri::Yes,
                datacenter: Tri::Yes,
                linked_banned_signals: u8::MAX,
                linked_other_accounts: u16::MAX,
                attempts_user_last_hour: u16::MAX,
                attempts_network_last_hour: u16::MAX,
                last_attempt_at: Some(i64::MAX),
                wallet_age_proof: true,
                is_bot: true,
            },
            AttemptFacts {
                guild_id: 0,
                user_id: 0,
                at: i64::MAX,
                account_created_at: Some(i64::MIN),
                vpn: Tri::Yes,
                datacenter: Tri::No,
                linked_banned_signals: 0,
                linked_other_accounts: 0,
                attempts_user_last_hour: 0,
                attempts_network_last_hour: 0,
                last_attempt_at: Some(i64::MIN),
                wallet_age_proof: false,
                is_bot: false,
            },
        ];
        for facts in samples {
            let decision = decide(&settings, &facts);
            let _ = format!("{decision} {decision:?} {facts} {facts:?}");
        }

        let mut future = base();
        future.at = i64::MIN;
        future.account_created_at = Some(i64::MAX);
        future.vpn = Tri::Yes;
        future.attempts_user_last_hour = 0;
        future.attempts_network_last_hour = 0;
        future.last_attempt_at = None;
        future.is_bot = false;
        let young = decide(&settings, &future);
        assert_eq!(young.tier, Tier::T2);
        assert!(young.reasons.contains(&Reason::AccountAgeUnknown));

        let mut ancient = base();
        ancient.at = i64::MAX;
        ancient.account_created_at = Some(i64::MIN);
        ancient.vpn = Tri::Yes;
        ancient.last_attempt_at = Some(i64::MIN);
        ancient.is_bot = false;
        ancient.attempts_user_last_hour = 0;
        ancient.attempts_network_last_hour = 0;
        let old = decide(&settings, &ancient);
        assert_eq!(old.tier, Tier::T1);
        assert!(old.reasons.contains(&Reason::EstablishedAccount));
        assert_eq!(old.action, Action::Pass);
    }

    #[test]
    fn linked_other_is_a_reason_not_a_tier() {
        let settings = live(&[]);
        let mut facts = base();
        facts.linked_other_accounts = 4;
        let decision = decide(&settings, &facts);
        assert_eq!(decision.tier, Tier::T0);
        assert_eq!(decision.action, Action::Pass);
        assert_eq!(decision.reasons, vec![Reason::LinkedOther]);
    }

    #[test]
    fn signal_count_above_three_is_clamped() {
        let settings = live(&[]);
        let mut three = base();
        three.linked_banned_signals = 3;
        let mut four = base();
        four.linked_banned_signals = 4;
        let mut maxed = base();
        maxed.linked_banned_signals = u8::MAX;
        let a = decide(&settings, &three);
        let b = decide(&settings, &four);
        let c = decide(&settings, &maxed);
        assert_eq!(a, b);
        assert_eq!(b, c);
        assert_eq!(a.tier, Tier::T3);
        assert_eq!(a.reasons, vec![Reason::LinkedBanned2Plus]);
    }

    #[test]
    fn pending_hours_and_cooldown_follow_settings() {
        let settings = live(&[(KEY_PENDING_TIMEOUT_HOURS, "48"), (KEY_COOLDOWN_SECS, "7")]);
        let mut pending = base();
        pending.linked_banned_signals = 1;
        let decision = decide(&settings, &pending);
        assert_eq!(
            decision.action,
            Action::PassPending {
                expires_after_hours: 48
            }
        );
        assert_eq!(decision.cooldown_secs, 7);

        let mut hard = base();
        hard.vpn = Tri::Yes;
        hard.account_created_at = Some(AT - 120 * SECONDS_PER_DAY);
        let tier1 = decide(&settings, &hard);
        assert_eq!(tier1.action, Action::Pass);
        assert_eq!(tier1.challenge, Challenge::Hard);
        assert_eq!(tier1.cooldown_secs, 7);
    }

    #[test]
    fn alert_threshold_one_and_three() {
        let one = live(&[(KEY_ALERT_MIN_LINKED_SIGNALS, "1")]);
        let mut single = base();
        single.linked_banned_signals = 1;
        let alerted = decide(&one, &single);
        assert_eq!(alerted.tier, Tier::T3);
        assert_eq!(alerted.alert, Some(AlertCode::LinkedToBanned));

        let three = live(&[(KEY_ALERT_MIN_LINKED_SIGNALS, "3")]);
        let lead = decide(&three, &single);
        assert_eq!(lead.tier, Tier::T2);
        assert_eq!(lead.alert, None);

        let mut two = base();
        two.linked_banned_signals = 2;
        let still_lead = decide(&three, &two);
        assert_eq!(still_lead.tier, Tier::T2);
        assert_eq!(still_lead.alert, None);
        assert_eq!(still_lead.reasons, vec![Reason::LinkedBanned2Plus]);

        let mut triple = base();
        triple.linked_banned_signals = 3;
        let raised = decide(&three, &triple);
        assert_eq!(raised.tier, Tier::T3);
        assert_eq!(raised.alert, Some(AlertCode::LinkedToBanned));
    }

    #[test]
    fn reason_order_is_fixed() {
        let settings = live(&[]);
        let facts = AttemptFacts {
            guild_id: 42,
            user_id: 43,
            at: AT,
            account_created_at: Some(AT - 10 * SECONDS_PER_DAY),
            vpn: Tri::Yes,
            datacenter: Tri::Unknown,
            linked_banned_signals: 1,
            linked_other_accounts: 2,
            attempts_user_last_hour: 6,
            attempts_network_last_hour: 21,
            last_attempt_at: Some(AT - 10),
            wallet_age_proof: true,
            is_bot: true,
        };
        let decision = decide(&settings, &facts);
        assert_eq!(decision.action, Action::Deny(DenyReason::BotAccount));
        assert_eq!(
            decision.reasons,
            vec![
                Reason::BotAccount,
                Reason::AttemptCapUser,
                Reason::AttemptCapNetwork,
                Reason::Cooldown,
                Reason::Vpn,
                Reason::Datacenter,
                Reason::YoungAccount,
                Reason::LinkedBanned1,
                Reason::LinkedOther,
                Reason::WalletProof,
            ]
        );
        let mut codes = Vec::new();
        for reason in &decision.reasons {
            assert!(!codes.contains(&reason.code()));
            codes.push(reason.code());
        }
    }

    #[test]
    fn guild_id_does_not_change_the_decision() {
        let settings = live(&[]);
        let mut other = base();
        other.guild_id = 99;
        other.user_id = 100;
        assert_eq!(decide(&settings, &base()), decide(&settings, &other));
    }

    #[test]
    fn cooldown_denies_tier2_and_keeps_review() {
        let settings = live(&[]);
        let mut facts = base();
        facts.linked_banned_signals = 1;
        facts.last_attempt_at = Some(AT - 119);
        let decision = decide(&settings, &facts);
        assert_eq!(decision.action, Action::Deny(DenyReason::Cooldown));
        assert_eq!(decision.action.code(), "deny");
        assert_eq!(DenyReason::Cooldown.code(), "cooldown");
        assert_eq!(decision.tier, Tier::T2);
        assert_eq!(decision.tier.code(), "tier_2");
        assert!(decision.review_item);
        assert_eq!(decision.alert, None);
        assert!(decision.reasons.contains(&Reason::Cooldown));
    }

    #[test]
    fn cooldown_denies_tier3_and_keeps_alert() {
        let settings = live(&[]);
        let mut facts = base();
        facts.linked_banned_signals = 2;
        facts.last_attempt_at = Some(AT - 1);
        let decision = decide(&settings, &facts);
        assert_eq!(decision.action, Action::Deny(DenyReason::Cooldown));
        assert_eq!(decision.tier, Tier::T3);
        assert_eq!(decision.tier.code(), "tier_3");
        assert!(decision.review_item);
        assert_eq!(decision.alert, Some(AlertCode::LinkedToBanned));
        assert_eq!(
            decision.alert.map(AlertCode::code),
            Some("linked_to_banned")
        );
        assert!(decision.reasons.contains(&Reason::Cooldown));
    }

    #[test]
    fn tier3_alert_survives_cap_cooldown_and_bot() {
        let settings = live(&[]);

        let mut by_cap = base();
        by_cap.linked_banned_signals = 2;
        by_cap.attempts_user_last_hour = 6;
        let cap = decide(&settings, &by_cap);
        assert_eq!(cap.action, Action::Deny(DenyReason::AttemptCap));
        assert_eq!(cap.tier, Tier::T3);
        assert!(cap.review_item);
        assert_eq!(cap.alert, Some(AlertCode::LinkedToBanned));
        assert_eq!(cap.alert.map(AlertCode::code), Some("linked_to_banned"));

        let mut by_cooldown = base();
        by_cooldown.linked_banned_signals = 2;
        by_cooldown.last_attempt_at = Some(AT - 119);
        let cooled = decide(&settings, &by_cooldown);
        assert_eq!(cooled.action, Action::Deny(DenyReason::Cooldown));
        assert_eq!(cooled.tier, Tier::T3);
        assert!(cooled.review_item);
        assert_eq!(cooled.alert, Some(AlertCode::LinkedToBanned));

        let mut by_bot = base();
        by_bot.linked_banned_signals = 2;
        by_bot.is_bot = true;
        let bot = decide(&settings, &by_bot);
        assert_eq!(bot.action, Action::Deny(DenyReason::BotAccount));
        assert_eq!(bot.tier, Tier::T3);
        assert!(bot.review_item);
        assert_eq!(bot.alert, Some(AlertCode::LinkedToBanned));
    }

    #[test]
    fn age_band_boundaries_use_raw_second_literals() {
        // Raw seconds, not SECONDS_PER_DAY. Default bands: 30 young, 90 established.
        // 2592000 is 30*86400 (middle / tier 1). 2591999 is tier 2.
        // 7776000 is 90*86400 (established). 7775999 is middle.
        let settings = live(&[]);

        let mut at_thirty = base();
        at_thirty.vpn = Tri::Yes;
        at_thirty.account_created_at = Some(AT - 2_592_000);
        let middle = decide(&settings, &at_thirty);
        assert_eq!(middle.tier, Tier::T1);
        assert_eq!(middle.action, Action::Pass);
        assert_eq!(middle.reasons, vec![Reason::Vpn, Reason::MiddleBand]);

        let mut under_thirty = base();
        under_thirty.vpn = Tri::Yes;
        under_thirty.account_created_at = Some(AT - 2_591_999);
        let young = decide(&settings, &under_thirty);
        assert_eq!(young.tier, Tier::T2);
        assert_eq!(
            young.action,
            Action::PassPending {
                expires_after_hours: 24
            }
        );
        assert_eq!(young.reasons, vec![Reason::Vpn, Reason::YoungAccount]);

        let mut at_ninety = base();
        at_ninety.vpn = Tri::Yes;
        at_ninety.account_created_at = Some(AT - 7_776_000);
        let established = decide(&settings, &at_ninety);
        assert_eq!(established.tier, Tier::T1);
        assert_eq!(established.action, Action::Pass);
        assert_eq!(
            established.reasons,
            vec![Reason::Vpn, Reason::EstablishedAccount]
        );

        let mut under_ninety = base();
        under_ninety.vpn = Tri::Yes;
        under_ninety.account_created_at = Some(AT - 7_775_999);
        let almost = decide(&settings, &under_ninety);
        assert_eq!(almost.tier, Tier::T1);
        assert_eq!(almost.action, Action::Pass);
        assert_eq!(almost.reasons, vec![Reason::Vpn, Reason::MiddleBand]);
    }

    #[test]
    fn u32_overflow_does_not_wrap_into_range() {
        // 4294967386 wraps through `as u32` to 90. 4294967296 is u32::MAX+1 and
        // wraps to 0. Both sit inside the cooldown range, so a missing check
        // would accept them. 4294967295 fits in u32 and is out of range.
        let wrap_to_ninety = "4294967386";
        let wrapped = parse_with(&[(KEY_COOLDOWN_SECS, wrap_to_ninety)]).unwrap_err();
        assert_eq!(wrapped.key(), KEY_COOLDOWN_SECS);
        assert_eq!(wrapped.kind(), SettingsErrorKind::Overflow);
        assert_eq!(wrapped.code(), "overflow");
        assert_value_hidden(&wrapped, wrap_to_ninety);

        let above_u32 = "4294967296";
        let above = parse_with(&[(KEY_COOLDOWN_SECS, above_u32)]).unwrap_err();
        assert_eq!(above.key(), KEY_COOLDOWN_SECS);
        assert_eq!(above.kind(), SettingsErrorKind::Overflow);
        assert_eq!(above.code(), "overflow");
        assert_value_hidden(&above, above_u32);

        let u32_max = "4294967295";
        let at_max = parse_with(&[(KEY_COOLDOWN_SECS, u32_max)]).unwrap_err();
        assert_eq!(at_max.key(), KEY_COOLDOWN_SECS);
        assert_eq!(at_max.kind(), SettingsErrorKind::OutOfRange);
        assert_eq!(at_max.code(), "out_of_range");
        assert_value_hidden(&at_max, u32_max);
    }

    fn action_variant(action: &Action) -> &'static str {
        match action {
            Action::Pass => "pass",
            Action::PassPending { .. } => "pass_pending",
            Action::Deny(reason) => reason.code(),
        }
    }

    fn tier_variant(tier: Tier) -> &'static str {
        match tier {
            Tier::T0 => "tier_0",
            Tier::T1 => "tier_1",
            Tier::T2 => "tier_2",
            Tier::T3 => "tier_3",
        }
    }

    fn expected_cell(line: &str) -> (AttemptFacts, Decision) {
        let (left, rest) = line
            .split_once(" | ")
            .unwrap_or_else(|| panic!("bad cell {line}"));
        let (mid, reasons_raw) = rest
            .split_once(" | ")
            .unwrap_or_else(|| panic!("bad cell {line}"));
        let mut left_parts = left.split_whitespace();
        let vpn = tri_token(left_parts.next().unwrap());
        let datacenter = tri_token(left_parts.next().unwrap());
        let age = left_parts.next().unwrap();
        let signals: u8 = left_parts.next().unwrap().parse().unwrap();
        let wallet = left_parts.next().unwrap() == "1";
        let mut mid_parts = mid.split_whitespace();
        let tier = tier_token(mid_parts.next().unwrap());
        let action = action_token(mid_parts.next().unwrap());
        let challenge = challenge_token(mid_parts.next().unwrap());
        let cooldown: u32 = mid_parts.next().unwrap().parse().unwrap();
        let review = mid_parts.next().unwrap() == "1";
        let alert = mid_parts.next().unwrap() == "1";
        let reasons = reason_list(reasons_raw.trim());
        let facts = AttemptFacts {
            guild_id: 42,
            user_id: 43,
            at: AT,
            account_created_at: created_for(age),
            vpn,
            datacenter,
            linked_banned_signals: signals,
            linked_other_accounts: 0,
            attempts_user_last_hour: 0,
            attempts_network_last_hour: 0,
            last_attempt_at: None,
            wallet_age_proof: wallet,
            is_bot: false,
        };
        let decision = Decision {
            tier,
            reasons,
            challenge,
            cooldown_secs: cooldown,
            action,
            review_item: review,
            alert: if alert {
                Some(AlertCode::LinkedToBanned)
            } else {
                None
            },
        };
        (facts, decision)
    }

    fn tri_token(token: &str) -> Tri {
        match token {
            "N" => Tri::No,
            "U" => Tri::Unknown,
            "Y" => Tri::Yes,
            other => panic!("bad tri {other}"),
        }
    }

    fn created_for(age: &str) -> Option<i64> {
        match age {
            "Y" => Some(AT - 10 * SECONDS_PER_DAY),
            "M" => Some(AT - 60 * SECONDS_PER_DAY),
            "E" => Some(AT - 120 * SECONDS_PER_DAY),
            "X" => None,
            "F" => Some(AT + SECONDS_PER_DAY),
            other => panic!("bad age {other}"),
        }
    }

    fn tier_token(token: &str) -> Tier {
        match token {
            "0" => Tier::T0,
            "1" => Tier::T1,
            "2" => Tier::T2,
            "3" => Tier::T3,
            other => panic!("bad tier {other}"),
        }
    }

    fn action_token(token: &str) -> Action {
        match token {
            "pass" => Action::Pass,
            "pending" => Action::PassPending {
                expires_after_hours: TABLE_PENDING_HOURS,
            },
            other => panic!("bad action {other}"),
        }
    }

    fn challenge_token(token: &str) -> Challenge {
        match token {
            "normal" => Challenge::Normal,
            "hard" => Challenge::Hard,
            other => panic!("bad challenge {other}"),
        }
    }

    fn reason_list(raw: &str) -> Vec<Reason> {
        if raw.is_empty() {
            return Vec::new();
        }
        raw.split(',').map(reason_token).collect()
    }

    fn reason_token(token: &str) -> Reason {
        match token {
            "mode_off" => Reason::ModeOff,
            "bot_account" => Reason::BotAccount,
            "attempt_cap_user" => Reason::AttemptCapUser,
            "attempt_cap_network" => Reason::AttemptCapNetwork,
            "cooldown" => Reason::Cooldown,
            "vpn" => Reason::Vpn,
            "datacenter" => Reason::Datacenter,
            "young_account" => Reason::YoungAccount,
            "account_age_unknown" => Reason::AccountAgeUnknown,
            "middle_band" => Reason::MiddleBand,
            "established_account" => Reason::EstablishedAccount,
            "linked_banned_1" => Reason::LinkedBanned1,
            "linked_banned_2plus" => Reason::LinkedBanned2Plus,
            "linked_other" => Reason::LinkedOther,
            "wallet_proof" => Reason::WalletProof,
            other => panic!("bad reason {other}"),
        }
    }

    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            self.0
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    fn random_facts(rng: &mut Lcg) -> AttemptFacts {
        let age = rng.below(5);
        let created = match age {
            0 => Some(AT - 200 * SECONDS_PER_DAY),
            1 => Some(AT - 60 * SECONDS_PER_DAY),
            2 => Some(AT - 10 * SECONDS_PER_DAY),
            3 => None,
            _ => Some(AT + SECONDS_PER_DAY),
        };
        AttemptFacts {
            guild_id: 42,
            user_id: 43,
            at: AT,
            account_created_at: created,
            vpn: random_tri(rng),
            datacenter: random_tri(rng),
            linked_banned_signals: rng.below(6) as u8,
            linked_other_accounts: rng.below(4) as u16,
            attempts_user_last_hour: rng.below(8) as u16,
            attempts_network_last_hour: rng.below(25) as u16,
            last_attempt_at: if rng.below(2) == 0 {
                None
            } else {
                Some(AT - rng.below(400) as i64)
            },
            wallet_age_proof: rng.below(2) == 1,
            is_bot: rng.below(5) == 0,
        }
    }

    fn random_tri(rng: &mut Lcg) -> Tri {
        match rng.below(3) {
            0 => Tri::No,
            1 => Tri::Unknown,
            _ => Tri::Yes,
        }
    }

    fn more_risk(facts: &AttemptFacts, rng: &mut Lcg) -> AttemptFacts {
        let mut raised = *facts;
        raised.vpn = raise_tri(facts.vpn, rng);
        raised.datacenter = raise_tri(facts.datacenter, rng);
        raised.account_created_at = raise_age(facts, rng);
        raised.linked_banned_signals = facts
            .linked_banned_signals
            .saturating_add(rng.below(4) as u8);
        raised.linked_other_accounts = facts
            .linked_other_accounts
            .saturating_add(rng.below(3) as u16);
        raised.attempts_user_last_hour = facts
            .attempts_user_last_hour
            .saturating_add(rng.below(3) as u16);
        raised.attempts_network_last_hour = facts
            .attempts_network_last_hour
            .saturating_add(rng.below(3) as u16);
        if !facts.is_bot && rng.below(2) == 1 {
            raised.is_bot = true;
        }
        raised
    }

    fn raise_tri(value: Tri, rng: &mut Lcg) -> Tri {
        match value {
            Tri::No => match rng.below(3) {
                0 => Tri::No,
                1 => Tri::Unknown,
                _ => Tri::Yes,
            },
            Tri::Unknown => {
                if rng.below(2) == 0 {
                    Tri::Unknown
                } else {
                    Tri::Yes
                }
            }
            Tri::Yes => Tri::Yes,
        }
    }

    fn raise_age(facts: &AttemptFacts, rng: &mut Lcg) -> Option<i64> {
        match facts.account_created_at {
            None => {
                if rng.below(2) == 0 {
                    None
                } else {
                    Some(facts.at.saturating_add(1 + rng.below(1_000) as i64))
                }
            }
            Some(created) if created > facts.at => {
                if rng.below(2) == 0 {
                    None
                } else {
                    Some(created)
                }
            }
            Some(created) => match rng.below(4) {
                0 => Some(created),
                1 => {
                    let span = facts.at.saturating_sub(created);
                    if span <= 0 {
                        Some(created)
                    } else {
                        Some(created.saturating_add(rng.below(span as u64 + 1) as i64))
                    }
                }
                2 => None,
                _ => Some(facts.at.saturating_add(1 + rng.below(1_000) as i64)),
            },
        }
    }

    const TIER_TABLE: &str = r#"
N N Y 0 0 | 0 pass normal 0 0 0 | 
N N Y 0 1 | 0 pass normal 0 0 0 | wallet_proof
N N Y 1 0 | 2 pending hard 120 1 0 | linked_banned_1
N N Y 1 1 | 2 pending hard 120 1 0 | linked_banned_1,wallet_proof
N N Y 2 0 | 3 pending hard 120 1 1 | linked_banned_2plus
N N Y 2 1 | 3 pending hard 120 1 1 | linked_banned_2plus,wallet_proof
N N M 0 0 | 0 pass normal 0 0 0 | 
N N M 0 1 | 0 pass normal 0 0 0 | wallet_proof
N N M 1 0 | 2 pending hard 120 1 0 | linked_banned_1
N N M 1 1 | 2 pending hard 120 1 0 | linked_banned_1,wallet_proof
N N M 2 0 | 3 pending hard 120 1 1 | linked_banned_2plus
N N M 2 1 | 3 pending hard 120 1 1 | linked_banned_2plus,wallet_proof
N N E 0 0 | 0 pass normal 0 0 0 | 
N N E 0 1 | 0 pass normal 0 0 0 | wallet_proof
N N E 1 0 | 2 pending hard 120 1 0 | linked_banned_1
N N E 1 1 | 2 pending hard 120 1 0 | linked_banned_1,wallet_proof
N N E 2 0 | 3 pending hard 120 1 1 | linked_banned_2plus
N N E 2 1 | 3 pending hard 120 1 1 | linked_banned_2plus,wallet_proof
N N X 0 0 | 0 pass normal 0 0 0 | young_account,account_age_unknown
N N X 0 1 | 0 pass normal 0 0 0 | young_account,account_age_unknown,wallet_proof
N N X 1 0 | 2 pending hard 120 1 0 | young_account,account_age_unknown,linked_banned_1
N N X 1 1 | 2 pending hard 120 1 0 | young_account,account_age_unknown,linked_banned_1,wallet_proof
N N X 2 0 | 3 pending hard 120 1 1 | young_account,account_age_unknown,linked_banned_2plus
N N X 2 1 | 3 pending hard 120 1 1 | young_account,account_age_unknown,linked_banned_2plus,wallet_proof
N N F 0 0 | 0 pass normal 0 0 0 | young_account,account_age_unknown
N N F 0 1 | 0 pass normal 0 0 0 | young_account,account_age_unknown,wallet_proof
N N F 1 0 | 2 pending hard 120 1 0 | young_account,account_age_unknown,linked_banned_1
N N F 1 1 | 2 pending hard 120 1 0 | young_account,account_age_unknown,linked_banned_1,wallet_proof
N N F 2 0 | 3 pending hard 120 1 1 | young_account,account_age_unknown,linked_banned_2plus
N N F 2 1 | 3 pending hard 120 1 1 | young_account,account_age_unknown,linked_banned_2plus,wallet_proof
N U Y 0 0 | 1 pass hard 120 0 0 | datacenter,young_account
N U Y 0 1 | 1 pass hard 120 0 0 | datacenter,young_account,wallet_proof
N U Y 1 0 | 2 pending hard 120 1 0 | datacenter,young_account,linked_banned_1
N U Y 1 1 | 2 pending hard 120 1 0 | datacenter,young_account,linked_banned_1,wallet_proof
N U Y 2 0 | 3 pending hard 120 1 1 | datacenter,young_account,linked_banned_2plus
N U Y 2 1 | 3 pending hard 120 1 1 | datacenter,young_account,linked_banned_2plus,wallet_proof
N U M 0 0 | 1 pass hard 120 0 0 | datacenter,middle_band
N U M 0 1 | 1 pass hard 120 0 0 | datacenter,middle_band,wallet_proof
N U M 1 0 | 2 pending hard 120 1 0 | datacenter,middle_band,linked_banned_1
N U M 1 1 | 2 pending hard 120 1 0 | datacenter,middle_band,linked_banned_1,wallet_proof
N U M 2 0 | 3 pending hard 120 1 1 | datacenter,middle_band,linked_banned_2plus
N U M 2 1 | 3 pending hard 120 1 1 | datacenter,middle_band,linked_banned_2plus,wallet_proof
N U E 0 0 | 1 pass hard 120 0 0 | datacenter,established_account
N U E 0 1 | 1 pass hard 120 0 0 | datacenter,established_account,wallet_proof
N U E 1 0 | 2 pending hard 120 1 0 | datacenter,established_account,linked_banned_1
N U E 1 1 | 2 pending hard 120 1 0 | datacenter,established_account,linked_banned_1,wallet_proof
N U E 2 0 | 3 pending hard 120 1 1 | datacenter,established_account,linked_banned_2plus
N U E 2 1 | 3 pending hard 120 1 1 | datacenter,established_account,linked_banned_2plus,wallet_proof
N U X 0 0 | 1 pass hard 120 0 0 | datacenter,young_account,account_age_unknown
N U X 0 1 | 1 pass hard 120 0 0 | datacenter,young_account,account_age_unknown,wallet_proof
N U X 1 0 | 2 pending hard 120 1 0 | datacenter,young_account,account_age_unknown,linked_banned_1
N U X 1 1 | 2 pending hard 120 1 0 | datacenter,young_account,account_age_unknown,linked_banned_1,wallet_proof
N U X 2 0 | 3 pending hard 120 1 1 | datacenter,young_account,account_age_unknown,linked_banned_2plus
N U X 2 1 | 3 pending hard 120 1 1 | datacenter,young_account,account_age_unknown,linked_banned_2plus,wallet_proof
N U F 0 0 | 1 pass hard 120 0 0 | datacenter,young_account,account_age_unknown
N U F 0 1 | 1 pass hard 120 0 0 | datacenter,young_account,account_age_unknown,wallet_proof
N U F 1 0 | 2 pending hard 120 1 0 | datacenter,young_account,account_age_unknown,linked_banned_1
N U F 1 1 | 2 pending hard 120 1 0 | datacenter,young_account,account_age_unknown,linked_banned_1,wallet_proof
N U F 2 0 | 3 pending hard 120 1 1 | datacenter,young_account,account_age_unknown,linked_banned_2plus
N U F 2 1 | 3 pending hard 120 1 1 | datacenter,young_account,account_age_unknown,linked_banned_2plus,wallet_proof
N Y Y 0 0 | 2 pending hard 120 1 0 | datacenter,young_account
N Y Y 0 1 | 1 pass hard 120 0 0 | datacenter,young_account,wallet_proof
N Y Y 1 0 | 2 pending hard 120 1 0 | datacenter,young_account,linked_banned_1
N Y Y 1 1 | 2 pending hard 120 1 0 | datacenter,young_account,linked_banned_1,wallet_proof
N Y Y 2 0 | 3 pending hard 120 1 1 | datacenter,young_account,linked_banned_2plus
N Y Y 2 1 | 3 pending hard 120 1 1 | datacenter,young_account,linked_banned_2plus,wallet_proof
N Y M 0 0 | 1 pass hard 120 0 0 | datacenter,middle_band
N Y M 0 1 | 1 pass hard 120 0 0 | datacenter,middle_band,wallet_proof
N Y M 1 0 | 2 pending hard 120 1 0 | datacenter,middle_band,linked_banned_1
N Y M 1 1 | 2 pending hard 120 1 0 | datacenter,middle_band,linked_banned_1,wallet_proof
N Y M 2 0 | 3 pending hard 120 1 1 | datacenter,middle_band,linked_banned_2plus
N Y M 2 1 | 3 pending hard 120 1 1 | datacenter,middle_band,linked_banned_2plus,wallet_proof
N Y E 0 0 | 1 pass hard 120 0 0 | datacenter,established_account
N Y E 0 1 | 1 pass hard 120 0 0 | datacenter,established_account,wallet_proof
N Y E 1 0 | 2 pending hard 120 1 0 | datacenter,established_account,linked_banned_1
N Y E 1 1 | 2 pending hard 120 1 0 | datacenter,established_account,linked_banned_1,wallet_proof
N Y E 2 0 | 3 pending hard 120 1 1 | datacenter,established_account,linked_banned_2plus
N Y E 2 1 | 3 pending hard 120 1 1 | datacenter,established_account,linked_banned_2plus,wallet_proof
N Y X 0 0 | 2 pending hard 120 1 0 | datacenter,young_account,account_age_unknown
N Y X 0 1 | 1 pass hard 120 0 0 | datacenter,young_account,account_age_unknown,wallet_proof
N Y X 1 0 | 2 pending hard 120 1 0 | datacenter,young_account,account_age_unknown,linked_banned_1
N Y X 1 1 | 2 pending hard 120 1 0 | datacenter,young_account,account_age_unknown,linked_banned_1,wallet_proof
N Y X 2 0 | 3 pending hard 120 1 1 | datacenter,young_account,account_age_unknown,linked_banned_2plus
N Y X 2 1 | 3 pending hard 120 1 1 | datacenter,young_account,account_age_unknown,linked_banned_2plus,wallet_proof
N Y F 0 0 | 2 pending hard 120 1 0 | datacenter,young_account,account_age_unknown
N Y F 0 1 | 1 pass hard 120 0 0 | datacenter,young_account,account_age_unknown,wallet_proof
N Y F 1 0 | 2 pending hard 120 1 0 | datacenter,young_account,account_age_unknown,linked_banned_1
N Y F 1 1 | 2 pending hard 120 1 0 | datacenter,young_account,account_age_unknown,linked_banned_1,wallet_proof
N Y F 2 0 | 3 pending hard 120 1 1 | datacenter,young_account,account_age_unknown,linked_banned_2plus
N Y F 2 1 | 3 pending hard 120 1 1 | datacenter,young_account,account_age_unknown,linked_banned_2plus,wallet_proof
U N Y 0 0 | 1 pass hard 120 0 0 | vpn,young_account
U N Y 0 1 | 1 pass hard 120 0 0 | vpn,young_account,wallet_proof
U N Y 1 0 | 2 pending hard 120 1 0 | vpn,young_account,linked_banned_1
U N Y 1 1 | 2 pending hard 120 1 0 | vpn,young_account,linked_banned_1,wallet_proof
U N Y 2 0 | 3 pending hard 120 1 1 | vpn,young_account,linked_banned_2plus
U N Y 2 1 | 3 pending hard 120 1 1 | vpn,young_account,linked_banned_2plus,wallet_proof
U N M 0 0 | 1 pass hard 120 0 0 | vpn,middle_band
U N M 0 1 | 1 pass hard 120 0 0 | vpn,middle_band,wallet_proof
U N M 1 0 | 2 pending hard 120 1 0 | vpn,middle_band,linked_banned_1
U N M 1 1 | 2 pending hard 120 1 0 | vpn,middle_band,linked_banned_1,wallet_proof
U N M 2 0 | 3 pending hard 120 1 1 | vpn,middle_band,linked_banned_2plus
U N M 2 1 | 3 pending hard 120 1 1 | vpn,middle_band,linked_banned_2plus,wallet_proof
U N E 0 0 | 1 pass hard 120 0 0 | vpn,established_account
U N E 0 1 | 1 pass hard 120 0 0 | vpn,established_account,wallet_proof
U N E 1 0 | 2 pending hard 120 1 0 | vpn,established_account,linked_banned_1
U N E 1 1 | 2 pending hard 120 1 0 | vpn,established_account,linked_banned_1,wallet_proof
U N E 2 0 | 3 pending hard 120 1 1 | vpn,established_account,linked_banned_2plus
U N E 2 1 | 3 pending hard 120 1 1 | vpn,established_account,linked_banned_2plus,wallet_proof
U N X 0 0 | 1 pass hard 120 0 0 | vpn,young_account,account_age_unknown
U N X 0 1 | 1 pass hard 120 0 0 | vpn,young_account,account_age_unknown,wallet_proof
U N X 1 0 | 2 pending hard 120 1 0 | vpn,young_account,account_age_unknown,linked_banned_1
U N X 1 1 | 2 pending hard 120 1 0 | vpn,young_account,account_age_unknown,linked_banned_1,wallet_proof
U N X 2 0 | 3 pending hard 120 1 1 | vpn,young_account,account_age_unknown,linked_banned_2plus
U N X 2 1 | 3 pending hard 120 1 1 | vpn,young_account,account_age_unknown,linked_banned_2plus,wallet_proof
U N F 0 0 | 1 pass hard 120 0 0 | vpn,young_account,account_age_unknown
U N F 0 1 | 1 pass hard 120 0 0 | vpn,young_account,account_age_unknown,wallet_proof
U N F 1 0 | 2 pending hard 120 1 0 | vpn,young_account,account_age_unknown,linked_banned_1
U N F 1 1 | 2 pending hard 120 1 0 | vpn,young_account,account_age_unknown,linked_banned_1,wallet_proof
U N F 2 0 | 3 pending hard 120 1 1 | vpn,young_account,account_age_unknown,linked_banned_2plus
U N F 2 1 | 3 pending hard 120 1 1 | vpn,young_account,account_age_unknown,linked_banned_2plus,wallet_proof
U U Y 0 0 | 1 pass hard 120 0 0 | vpn,datacenter,young_account
U U Y 0 1 | 1 pass hard 120 0 0 | vpn,datacenter,young_account,wallet_proof
U U Y 1 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,linked_banned_1
U U Y 1 1 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,linked_banned_1,wallet_proof
U U Y 2 0 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,linked_banned_2plus
U U Y 2 1 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,linked_banned_2plus,wallet_proof
U U M 0 0 | 1 pass hard 120 0 0 | vpn,datacenter,middle_band
U U M 0 1 | 1 pass hard 120 0 0 | vpn,datacenter,middle_band,wallet_proof
U U M 1 0 | 2 pending hard 120 1 0 | vpn,datacenter,middle_band,linked_banned_1
U U M 1 1 | 2 pending hard 120 1 0 | vpn,datacenter,middle_band,linked_banned_1,wallet_proof
U U M 2 0 | 3 pending hard 120 1 1 | vpn,datacenter,middle_band,linked_banned_2plus
U U M 2 1 | 3 pending hard 120 1 1 | vpn,datacenter,middle_band,linked_banned_2plus,wallet_proof
U U E 0 0 | 1 pass hard 120 0 0 | vpn,datacenter,established_account
U U E 0 1 | 1 pass hard 120 0 0 | vpn,datacenter,established_account,wallet_proof
U U E 1 0 | 2 pending hard 120 1 0 | vpn,datacenter,established_account,linked_banned_1
U U E 1 1 | 2 pending hard 120 1 0 | vpn,datacenter,established_account,linked_banned_1,wallet_proof
U U E 2 0 | 3 pending hard 120 1 1 | vpn,datacenter,established_account,linked_banned_2plus
U U E 2 1 | 3 pending hard 120 1 1 | vpn,datacenter,established_account,linked_banned_2plus,wallet_proof
U U X 0 0 | 1 pass hard 120 0 0 | vpn,datacenter,young_account,account_age_unknown
U U X 0 1 | 1 pass hard 120 0 0 | vpn,datacenter,young_account,account_age_unknown,wallet_proof
U U X 1 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown,linked_banned_1
U U X 1 1 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown,linked_banned_1,wallet_proof
U U X 2 0 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,account_age_unknown,linked_banned_2plus
U U X 2 1 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,account_age_unknown,linked_banned_2plus,wallet_proof
U U F 0 0 | 1 pass hard 120 0 0 | vpn,datacenter,young_account,account_age_unknown
U U F 0 1 | 1 pass hard 120 0 0 | vpn,datacenter,young_account,account_age_unknown,wallet_proof
U U F 1 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown,linked_banned_1
U U F 1 1 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown,linked_banned_1,wallet_proof
U U F 2 0 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,account_age_unknown,linked_banned_2plus
U U F 2 1 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,account_age_unknown,linked_banned_2plus,wallet_proof
U Y Y 0 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account
U Y Y 0 1 | 1 pass hard 120 0 0 | vpn,datacenter,young_account,wallet_proof
U Y Y 1 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,linked_banned_1
U Y Y 1 1 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,linked_banned_1,wallet_proof
U Y Y 2 0 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,linked_banned_2plus
U Y Y 2 1 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,linked_banned_2plus,wallet_proof
U Y M 0 0 | 1 pass hard 120 0 0 | vpn,datacenter,middle_band
U Y M 0 1 | 1 pass hard 120 0 0 | vpn,datacenter,middle_band,wallet_proof
U Y M 1 0 | 2 pending hard 120 1 0 | vpn,datacenter,middle_band,linked_banned_1
U Y M 1 1 | 2 pending hard 120 1 0 | vpn,datacenter,middle_band,linked_banned_1,wallet_proof
U Y M 2 0 | 3 pending hard 120 1 1 | vpn,datacenter,middle_band,linked_banned_2plus
U Y M 2 1 | 3 pending hard 120 1 1 | vpn,datacenter,middle_band,linked_banned_2plus,wallet_proof
U Y E 0 0 | 1 pass hard 120 0 0 | vpn,datacenter,established_account
U Y E 0 1 | 1 pass hard 120 0 0 | vpn,datacenter,established_account,wallet_proof
U Y E 1 0 | 2 pending hard 120 1 0 | vpn,datacenter,established_account,linked_banned_1
U Y E 1 1 | 2 pending hard 120 1 0 | vpn,datacenter,established_account,linked_banned_1,wallet_proof
U Y E 2 0 | 3 pending hard 120 1 1 | vpn,datacenter,established_account,linked_banned_2plus
U Y E 2 1 | 3 pending hard 120 1 1 | vpn,datacenter,established_account,linked_banned_2plus,wallet_proof
U Y X 0 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown
U Y X 0 1 | 1 pass hard 120 0 0 | vpn,datacenter,young_account,account_age_unknown,wallet_proof
U Y X 1 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown,linked_banned_1
U Y X 1 1 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown,linked_banned_1,wallet_proof
U Y X 2 0 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,account_age_unknown,linked_banned_2plus
U Y X 2 1 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,account_age_unknown,linked_banned_2plus,wallet_proof
U Y F 0 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown
U Y F 0 1 | 1 pass hard 120 0 0 | vpn,datacenter,young_account,account_age_unknown,wallet_proof
U Y F 1 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown,linked_banned_1
U Y F 1 1 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown,linked_banned_1,wallet_proof
U Y F 2 0 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,account_age_unknown,linked_banned_2plus
U Y F 2 1 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,account_age_unknown,linked_banned_2plus,wallet_proof
Y N Y 0 0 | 2 pending hard 120 1 0 | vpn,young_account
Y N Y 0 1 | 1 pass hard 120 0 0 | vpn,young_account,wallet_proof
Y N Y 1 0 | 2 pending hard 120 1 0 | vpn,young_account,linked_banned_1
Y N Y 1 1 | 2 pending hard 120 1 0 | vpn,young_account,linked_banned_1,wallet_proof
Y N Y 2 0 | 3 pending hard 120 1 1 | vpn,young_account,linked_banned_2plus
Y N Y 2 1 | 3 pending hard 120 1 1 | vpn,young_account,linked_banned_2plus,wallet_proof
Y N M 0 0 | 1 pass hard 120 0 0 | vpn,middle_band
Y N M 0 1 | 1 pass hard 120 0 0 | vpn,middle_band,wallet_proof
Y N M 1 0 | 2 pending hard 120 1 0 | vpn,middle_band,linked_banned_1
Y N M 1 1 | 2 pending hard 120 1 0 | vpn,middle_band,linked_banned_1,wallet_proof
Y N M 2 0 | 3 pending hard 120 1 1 | vpn,middle_band,linked_banned_2plus
Y N M 2 1 | 3 pending hard 120 1 1 | vpn,middle_band,linked_banned_2plus,wallet_proof
Y N E 0 0 | 1 pass hard 120 0 0 | vpn,established_account
Y N E 0 1 | 1 pass hard 120 0 0 | vpn,established_account,wallet_proof
Y N E 1 0 | 2 pending hard 120 1 0 | vpn,established_account,linked_banned_1
Y N E 1 1 | 2 pending hard 120 1 0 | vpn,established_account,linked_banned_1,wallet_proof
Y N E 2 0 | 3 pending hard 120 1 1 | vpn,established_account,linked_banned_2plus
Y N E 2 1 | 3 pending hard 120 1 1 | vpn,established_account,linked_banned_2plus,wallet_proof
Y N X 0 0 | 2 pending hard 120 1 0 | vpn,young_account,account_age_unknown
Y N X 0 1 | 1 pass hard 120 0 0 | vpn,young_account,account_age_unknown,wallet_proof
Y N X 1 0 | 2 pending hard 120 1 0 | vpn,young_account,account_age_unknown,linked_banned_1
Y N X 1 1 | 2 pending hard 120 1 0 | vpn,young_account,account_age_unknown,linked_banned_1,wallet_proof
Y N X 2 0 | 3 pending hard 120 1 1 | vpn,young_account,account_age_unknown,linked_banned_2plus
Y N X 2 1 | 3 pending hard 120 1 1 | vpn,young_account,account_age_unknown,linked_banned_2plus,wallet_proof
Y N F 0 0 | 2 pending hard 120 1 0 | vpn,young_account,account_age_unknown
Y N F 0 1 | 1 pass hard 120 0 0 | vpn,young_account,account_age_unknown,wallet_proof
Y N F 1 0 | 2 pending hard 120 1 0 | vpn,young_account,account_age_unknown,linked_banned_1
Y N F 1 1 | 2 pending hard 120 1 0 | vpn,young_account,account_age_unknown,linked_banned_1,wallet_proof
Y N F 2 0 | 3 pending hard 120 1 1 | vpn,young_account,account_age_unknown,linked_banned_2plus
Y N F 2 1 | 3 pending hard 120 1 1 | vpn,young_account,account_age_unknown,linked_banned_2plus,wallet_proof
Y U Y 0 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account
Y U Y 0 1 | 1 pass hard 120 0 0 | vpn,datacenter,young_account,wallet_proof
Y U Y 1 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,linked_banned_1
Y U Y 1 1 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,linked_banned_1,wallet_proof
Y U Y 2 0 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,linked_banned_2plus
Y U Y 2 1 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,linked_banned_2plus,wallet_proof
Y U M 0 0 | 1 pass hard 120 0 0 | vpn,datacenter,middle_band
Y U M 0 1 | 1 pass hard 120 0 0 | vpn,datacenter,middle_band,wallet_proof
Y U M 1 0 | 2 pending hard 120 1 0 | vpn,datacenter,middle_band,linked_banned_1
Y U M 1 1 | 2 pending hard 120 1 0 | vpn,datacenter,middle_band,linked_banned_1,wallet_proof
Y U M 2 0 | 3 pending hard 120 1 1 | vpn,datacenter,middle_band,linked_banned_2plus
Y U M 2 1 | 3 pending hard 120 1 1 | vpn,datacenter,middle_band,linked_banned_2plus,wallet_proof
Y U E 0 0 | 1 pass hard 120 0 0 | vpn,datacenter,established_account
Y U E 0 1 | 1 pass hard 120 0 0 | vpn,datacenter,established_account,wallet_proof
Y U E 1 0 | 2 pending hard 120 1 0 | vpn,datacenter,established_account,linked_banned_1
Y U E 1 1 | 2 pending hard 120 1 0 | vpn,datacenter,established_account,linked_banned_1,wallet_proof
Y U E 2 0 | 3 pending hard 120 1 1 | vpn,datacenter,established_account,linked_banned_2plus
Y U E 2 1 | 3 pending hard 120 1 1 | vpn,datacenter,established_account,linked_banned_2plus,wallet_proof
Y U X 0 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown
Y U X 0 1 | 1 pass hard 120 0 0 | vpn,datacenter,young_account,account_age_unknown,wallet_proof
Y U X 1 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown,linked_banned_1
Y U X 1 1 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown,linked_banned_1,wallet_proof
Y U X 2 0 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,account_age_unknown,linked_banned_2plus
Y U X 2 1 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,account_age_unknown,linked_banned_2plus,wallet_proof
Y U F 0 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown
Y U F 0 1 | 1 pass hard 120 0 0 | vpn,datacenter,young_account,account_age_unknown,wallet_proof
Y U F 1 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown,linked_banned_1
Y U F 1 1 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown,linked_banned_1,wallet_proof
Y U F 2 0 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,account_age_unknown,linked_banned_2plus
Y U F 2 1 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,account_age_unknown,linked_banned_2plus,wallet_proof
Y Y Y 0 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account
Y Y Y 0 1 | 1 pass hard 120 0 0 | vpn,datacenter,young_account,wallet_proof
Y Y Y 1 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,linked_banned_1
Y Y Y 1 1 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,linked_banned_1,wallet_proof
Y Y Y 2 0 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,linked_banned_2plus
Y Y Y 2 1 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,linked_banned_2plus,wallet_proof
Y Y M 0 0 | 1 pass hard 120 0 0 | vpn,datacenter,middle_band
Y Y M 0 1 | 1 pass hard 120 0 0 | vpn,datacenter,middle_band,wallet_proof
Y Y M 1 0 | 2 pending hard 120 1 0 | vpn,datacenter,middle_band,linked_banned_1
Y Y M 1 1 | 2 pending hard 120 1 0 | vpn,datacenter,middle_band,linked_banned_1,wallet_proof
Y Y M 2 0 | 3 pending hard 120 1 1 | vpn,datacenter,middle_band,linked_banned_2plus
Y Y M 2 1 | 3 pending hard 120 1 1 | vpn,datacenter,middle_band,linked_banned_2plus,wallet_proof
Y Y E 0 0 | 1 pass hard 120 0 0 | vpn,datacenter,established_account
Y Y E 0 1 | 1 pass hard 120 0 0 | vpn,datacenter,established_account,wallet_proof
Y Y E 1 0 | 2 pending hard 120 1 0 | vpn,datacenter,established_account,linked_banned_1
Y Y E 1 1 | 2 pending hard 120 1 0 | vpn,datacenter,established_account,linked_banned_1,wallet_proof
Y Y E 2 0 | 3 pending hard 120 1 1 | vpn,datacenter,established_account,linked_banned_2plus
Y Y E 2 1 | 3 pending hard 120 1 1 | vpn,datacenter,established_account,linked_banned_2plus,wallet_proof
Y Y X 0 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown
Y Y X 0 1 | 1 pass hard 120 0 0 | vpn,datacenter,young_account,account_age_unknown,wallet_proof
Y Y X 1 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown,linked_banned_1
Y Y X 1 1 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown,linked_banned_1,wallet_proof
Y Y X 2 0 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,account_age_unknown,linked_banned_2plus
Y Y X 2 1 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,account_age_unknown,linked_banned_2plus,wallet_proof
Y Y F 0 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown
Y Y F 0 1 | 1 pass hard 120 0 0 | vpn,datacenter,young_account,account_age_unknown,wallet_proof
Y Y F 1 0 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown,linked_banned_1
Y Y F 1 1 | 2 pending hard 120 1 0 | vpn,datacenter,young_account,account_age_unknown,linked_banned_1,wallet_proof
Y Y F 2 0 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,account_age_unknown,linked_banned_2plus
Y Y F 2 1 | 3 pending hard 120 1 1 | vpn,datacenter,young_account,account_age_unknown,linked_banned_2plus,wallet_proof
"#;
}
