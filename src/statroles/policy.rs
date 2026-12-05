//! Pure statroles policy: activity roles from a time window.
//!
//! This is the Discord-free decision core of the statroles feature: from caller-supplied
//! member facts it plans which activity roles to grant (a message or voice threshold met
//! inside a window, or silence for a window) and which to remove (the member no longer
//! meets the rule). The runtime that applies a plan is a later card; this module only plans.
//!
//! Everything here is a pure function of plain data. There is no serenity type, no I/O, no
//! clock read and no randomness: the caller passes `now` (unix seconds) and every id, count
//! and role fact. Nothing is stored.
//!
//! Privacy notes:
//! * The policy reads no environment variable and no file. The configuration keys are
//!   listed as constants for the wiring card to read.
//! * `Debug` and `Display` never print a member id, a role id, a timestamp or a count. They
//!   print stable codes, flags and item counts only.
//! * An error names the configuration KEY that was refused and never echoes its value.
//!
//! The module-level `allow(dead_code)` in `super::mod` is removed by the wiring card.

use std::collections::BTreeMap;
use std::fmt;

use crate::settings::{parse_duration_secs, parse_id_list, parse_mode, Mode, SettingError};

// ---------------------------------------------------------------------------
// Configuration keys, defaults and bounds.
// ---------------------------------------------------------------------------

/// Environment key holding the operating mode of the statroles feature.
///
/// Default: `off`. Read by the wiring card, not by this module.
pub const KEY_MODE: &str = "STATROLE_MODE";
/// Environment key holding the compact list of activity rules.
///
/// Default: empty (no rule). Read by the wiring card, not by this module.
pub const KEY_RULES: &str = "STATROLE_RULES";
/// Environment key holding how many role changes one run may plan.
///
/// Default: [`DEFAULT_MAX_CHANGES_PER_RUN`]. Read by the wiring card, not by this module.
pub const KEY_MAX_CHANGES_PER_RUN: &str = "STATROLE_MAX_CHANGES_PER_RUN";

/// Default number of role changes one run may plan.
pub const DEFAULT_MAX_CHANGES_PER_RUN: u64 = 20;
/// Smallest accepted per-run change budget.
pub const MIN_MAX_CHANGES_PER_RUN: u64 = 1;
/// Largest accepted per-run change budget.
pub const MAX_MAX_CHANGES_PER_RUN: u64 = 100;
/// Largest number of rules one configuration may name.
pub const MAX_RULES: usize = 10;
/// Smallest accepted window, in days.
pub const MIN_WINDOW_DAYS: u64 = 1;
/// Largest accepted window, in days.
pub const MAX_WINDOW_DAYS: u64 = 365;
/// Smallest accepted threshold of a `messages` or `voice_minutes` rule.
pub const MIN_THRESHOLD: u64 = 1;
/// Largest accepted threshold of a `messages` or `voice_minutes` rule.
pub const MAX_THRESHOLD: u64 = 1_000_000;
/// Seconds in one day.
pub const SECONDS_PER_DAY: i128 = 86_400;

// ---------------------------------------------------------------------------
// Settings.
// ---------------------------------------------------------------------------

/// Stable reason codes for a refused configuration value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsErrorKind {
    /// The value is not a plain decimal number.
    Invalid,
    /// The value is a number outside the documented bounds.
    OutOfRange,
    /// A rule entry does not follow the documented grammar.
    Malformed,
    /// The configuration names more rules than [`MAX_RULES`].
    TooMany,
    /// Two rules name the same role.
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

/// A refused configuration value: the KEY and a stable reason, never the value.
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

    /// The stable reason for this refusal.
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
        write!(f, "{}: {}", self.key, self.kind.code())
    }
}

impl std::error::Error for SettingsError {}

/// What one rule measures.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RuleKind {
    /// Messages sent inside the window.
    Messages,
    /// Minutes spent in voice inside the window.
    VoiceMinutes,
    /// No activity at all for the whole window.
    Inactive,
}

impl RuleKind {
    /// A stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            Self::Messages => "messages",
            Self::VoiceMinutes => "voice_minutes",
            Self::Inactive => "inactive",
        }
    }
}

impl fmt::Debug for RuleKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// One rule: a member holds `role` exactly while the measure meets the threshold.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    role: u64,
    kind: RuleKind,
    threshold: u64,
    window_days: u16,
}

impl Rule {
    /// The role the rule grants and removes.
    pub fn role(&self) -> u64 {
        self.role
    }

    /// What the rule measures.
    pub fn kind(&self) -> RuleKind {
        self.kind
    }

    /// The threshold; always `0` for an `inactive` rule.
    pub fn threshold(&self) -> u64 {
        self.threshold
    }

    /// The window of the rule, in days.
    pub fn window_days(&self) -> u16 {
        self.window_days
    }
}

impl fmt::Debug for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rule")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// The validated configuration of the statroles feature.
#[derive(Clone, PartialEq, Eq)]
pub struct StatroleSettings {
    mode: Mode,
    rules: Vec<Rule>,
    max_changes: u64,
}

impl Default for StatroleSettings {
    fn default() -> Self {
        Self {
            mode: Mode::Off,
            rules: Vec::new(),
            max_changes: DEFAULT_MAX_CHANGES_PER_RUN,
        }
    }
}

impl StatroleSettings {
    /// Reads and validates every key through `lookup`.
    ///
    /// A key that is unset or blank takes its default. The first refused value is returned
    /// as an error that names the KEY only. An unknown mode reads as `off`.
    pub fn from_lookup<F>(lookup: F) -> Result<Self, SettingsError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let get = |key: &str| lookup(key).filter(|value| !value.trim().is_empty());
        let mut settings = Self::default();
        if let Some(raw) = get(KEY_MODE) {
            settings.mode = parse_mode(KEY_MODE, Some(raw.trim())).unwrap_or(Mode::Off);
        }
        if let Some(raw) = get(KEY_RULES) {
            settings.rules = parse_rules(&raw)?;
        }
        if let Some(raw) = get(KEY_MAX_CHANGES_PER_RUN) {
            settings.max_changes =
                parse_number(raw.trim(), MIN_MAX_CHANGES_PER_RUN, MAX_MAX_CHANGES_PER_RUN)
                    .map_err(|kind| SettingsError::new(KEY_MAX_CHANGES_PER_RUN, kind))?;
        }
        Ok(settings)
    }

    /// The operating mode.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The rules, in configuration order.
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// How many role changes one run may plan.
    pub fn max_changes(&self) -> u64 {
        self.max_changes
    }
}

/// Parses the compact rule list.
///
/// The grammar is:
///
/// ```text
/// STATROLE_RULES = ENTRY ('|' ENTRY)*
/// ENTRY          = ROLE_ID '=' KIND ':' THRESHOLD ':' WINDOW_DAYS
/// KIND           = 'messages' | 'voice_minutes' | 'inactive'
/// ROLE_ID        = plain ASCII digits, no leading zero, not zero
/// THRESHOLD      = plain ASCII digits, no leading zero; 1..=1000000, or exactly 0 for
///                  'inactive'
/// WINDOW_DAYS    = plain ASCII digits, no leading zero; 1..=365
/// ```
///
/// Spaces around an entry and around its fields are ignored. One malformed entry refuses
/// the whole key: a half-configured rule is a mistake, not a rule to run without. More
/// than [`MAX_RULES`] entries are refused before their content is read.
fn parse_rules(raw: &str) -> Result<Vec<Rule>, SettingsError> {
    let refuse = |kind| SettingsError::new(KEY_RULES, kind);
    if raw.split('|').count() > MAX_RULES {
        return Err(refuse(SettingsErrorKind::TooMany));
    }
    let mut rules: Vec<Rule> = Vec::new();
    for entry in raw.split('|') {
        let rule = parse_rule(entry).map_err(refuse)?;
        if rules.iter().any(|known| known.role == rule.role) {
            return Err(refuse(SettingsErrorKind::Duplicate));
        }
        rules.push(rule);
    }
    Ok(rules)
}

fn parse_rule(entry: &str) -> Result<Rule, SettingsErrorKind> {
    let malformed = SettingsErrorKind::Malformed;
    let (role_text, rest) = entry.split_once('=').ok_or(malformed)?;
    let role = parse_single_id(role_text).ok_or(malformed)?;
    let mut parts = rest.split(':');
    let (Some(kind_text), Some(threshold_text), Some(window_text), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(malformed);
    };
    let kind = match kind_text.trim() {
        "messages" => RuleKind::Messages,
        "voice_minutes" => RuleKind::VoiceMinutes,
        "inactive" => RuleKind::Inactive,
        _ => return Err(malformed),
    };
    let (min, max) = match kind {
        RuleKind::Inactive => (0, 0),
        RuleKind::Messages | RuleKind::VoiceMinutes => (MIN_THRESHOLD, MAX_THRESHOLD),
    };
    let field = |text: &str, min, max| {
        parse_number(text.trim(), min, max).map_err(|kind| match kind {
            SettingsErrorKind::Invalid => malformed,
            other => other,
        })
    };
    let threshold = field(threshold_text, min, max)?;
    let window = field(window_text, MIN_WINDOW_DAYS, MAX_WINDOW_DAYS)?;
    Ok(Rule {
        role,
        kind,
        threshold,
        window_days: u16::try_from(window).map_err(|_| malformed)?,
    })
}

/// Parses a plain decimal number inside `min..=max`.
fn parse_number(text: &str, min: u64, max: u64) -> Result<u64, SettingsErrorKind> {
    if !is_canonical_digits(text) {
        return Err(SettingsErrorKind::Invalid);
    }
    parse_duration_secs("", Some(text), min, max).map_err(|err| match err {
        SettingError::OutOfRange(_) => SettingsErrorKind::OutOfRange,
        SettingError::Unset(_) | SettingError::InvalidValue(_) | SettingError::ParseError(_) => {
            SettingsErrorKind::Invalid
        }
    })
}

/// Parses one id that must be a plain, non-zero decimal number.
fn parse_single_id(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if !is_canonical_digits(trimmed) {
        return None;
    }
    parse_id_list(KEY_RULES, Some(trimmed))
        .ok()?
        .first()
        .copied()
}

/// True for a decimal number written without padding: ASCII digits, no leading zero unless
/// the number is exactly `0`.
fn is_canonical_digits(text: &str) -> bool {
    if text.is_empty() || !text.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    text == "0" || !text.starts_with('0')
}

impl fmt::Debug for StatroleSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mode = match self.mode {
            Mode::Off => "off",
            Mode::Shadow => "shadow",
            Mode::Live => "live",
        };
        f.debug_struct("StatroleSettings")
            .field("mode", &mode)
            .field("rules", &self.rules.len())
            .field("max_changes", &self.max_changes)
            .finish()
    }
}

// ---------------------------------------------------------------------------
// Facts.
// ---------------------------------------------------------------------------

/// The activity of one member inside one window length, as the caller counted it.
///
/// A `None` count records that the caller could not read it; it is never read as zero.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct WindowActivity {
    /// The window length in days the counts were taken over, ending at `now`.
    pub window_days: u16,
    /// Messages sent inside the window.
    pub messages: Option<u64>,
    /// Minutes spent in voice inside the window.
    pub voice_minutes: Option<u64>,
}

impl fmt::Debug for WindowActivity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WindowActivity")
            .field("messages_known", &self.messages.is_some())
            .field("voice_known", &self.voice_minutes.is_some())
            .finish_non_exhaustive()
    }
}

/// The facts about one member.
#[derive(Clone, PartialEq, Eq)]
pub struct MemberFacts {
    /// The member id.
    pub id: u64,
    /// True when the member is a bot account. A bot is never touched.
    pub is_bot: bool,
    /// True while a safeword restriction is active for the member.
    pub safeword_active: bool,
    /// When the member was last active, in unix seconds; `None` when unknown.
    pub last_active_at: Option<i64>,
    /// The roles the member holds now; `None` when unknown.
    pub held_roles: Option<Vec<u64>>,
    /// The counts per window length.
    pub windows: Vec<WindowActivity>,
}

impl fmt::Debug for MemberFacts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemberFacts")
            .field("is_bot", &self.is_bot)
            .field("safeword_active", &self.safeword_active)
            .field("held_known", &self.held_roles.is_some())
            .field("windows", &self.windows.len())
            .finish_non_exhaustive()
    }
}

/// The guild-level facts about one role (the same facts role memory uses).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RoleFacts {
    /// The role id.
    pub id: u64,
    /// False when the role was deleted.
    pub exists: bool,
    /// True for an integration-managed role.
    pub managed: bool,
    /// True for the `@everyone` role.
    pub is_everyone: bool,
    /// True when the role is at or above the bot's highest role.
    pub at_or_above_bot: bool,
    /// True when the role carries any bit of the privileged permission mask.
    pub privileged: bool,
    /// True when the role is in the protected role list.
    pub protected: bool,
    /// True when a safeword restriction forbids the role while it is active.
    pub safeword_restricted: bool,
}

impl fmt::Debug for RoleFacts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RoleFacts")
            .field("exists", &self.exists)
            .field("privileged", &self.privileged)
            .field("protected", &self.protected)
            .finish_non_exhaustive()
    }
}

/// Everything one plan run reads.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// When the previous run happened, in unix seconds; `None` for the first run.
    pub last_run_at: Option<i64>,
    /// The members to consider.
    pub members: Vec<MemberFacts>,
    /// The facts about the roles the rules name.
    pub roles: Vec<RoleFacts>,
}

impl fmt::Debug for Facts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Facts")
            .field("members", &self.members.len())
            .field("roles", &self.roles.len())
            .finish_non_exhaustive()
    }
}

// ---------------------------------------------------------------------------
// The plan.
// ---------------------------------------------------------------------------

/// Why a whole run planned nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockReason {
    /// The feature is off.
    Off,
    /// The clock is behind the previous run.
    Clock,
}

impl BlockReason {
    /// A stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Clock => "clock",
        }
    }
}

/// Which way a role changes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// The member gains the role.
    Grant,
    /// The member loses the role.
    Remove,
}

impl ChangeKind {
    /// A stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            Self::Grant => "grant",
            Self::Remove => "remove",
        }
    }
}

impl fmt::Debug for ChangeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// One planned role change.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Change {
    /// The member.
    pub member: u64,
    /// The role.
    pub role: u64,
    /// Grant or remove.
    pub kind: ChangeKind,
}

impl fmt::Debug for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Change")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// Why a member or one role of a member was left alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// The member id is zero.
    InvalidMember,
    /// The same member id appears more than once.
    DuplicateMember,
    /// The member is a bot.
    Bot,
    /// The roles the member holds are unknown.
    RolesUnknown,
    /// The activity is unknown, so the member is neither active nor inactive.
    ActivityUnknown,
    /// The last activity lies after `now`.
    Clock,
    /// The role is missing, deleted or described by conflicting facts.
    NotExists,
    /// The role is `@everyone`.
    Everyone,
    /// The role is managed by an integration.
    Managed,
    /// The role is at or above the bot.
    AtOrAboveBot,
    /// The role carries a privileged permission.
    Privileged,
    /// The role is protected.
    Protected,
    /// The role is restricted while the member's safeword is active.
    SafewordRestricted,
}

impl SkipReason {
    /// A stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            Self::InvalidMember => "invalid_member",
            Self::DuplicateMember => "duplicate_member",
            Self::Bot => "bot",
            Self::RolesUnknown => "roles_unknown",
            Self::ActivityUnknown => "activity_unknown",
            Self::Clock => "clock",
            Self::NotExists => "not_exists",
            Self::Everyone => "everyone",
            Self::Managed => "managed",
            Self::AtOrAboveBot => "at_or_above_bot",
            Self::Privileged => "privileged",
            Self::Protected => "protected",
            Self::SafewordRestricted => "safeword_restricted",
        }
    }
}

/// One member, or one role of a member, that was left alone.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Skip {
    /// The member.
    pub member: u64,
    /// The role, or `None` when the whole member was skipped.
    pub role: Option<u64>,
    /// Why.
    pub reason: SkipReason,
}

impl fmt::Debug for Skip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Skip")
            .field("reason", &self.reason.code())
            .finish_non_exhaustive()
    }
}

/// The outcome of one run.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Plan {
    /// True in shadow mode: the plan is what live would do, and must not be applied.
    pub shadow: bool,
    /// Set when the whole run planned nothing.
    pub blocked: Option<BlockReason>,
    /// The changes to make, in member id then role id order, at most the per-run budget.
    pub changes: Vec<Change>,
    /// The members and roles left alone.
    pub skipped: Vec<Skip>,
    /// How many further changes the per-run budget held back.
    pub deferred: usize,
}

impl Plan {
    /// True only when the runtime may apply `changes`: live mode and not blocked.
    pub fn applies(&self) -> bool {
        !self.shadow && self.blocked.is_none()
    }
}

impl fmt::Debug for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Plan")
            .field("shadow", &self.shadow)
            .field("blocked", &self.blocked.map(BlockReason::code))
            .field("changes", &self.changes.len())
            .field("skipped", &self.skipped.len())
            .field("deferred", &self.deferred)
            .finish()
    }
}

/// Plans the role changes of one run.
pub fn plan(settings: &StatroleSettings, facts: &Facts, now: i64) -> Plan {
    let mut plan = Plan {
        shadow: settings.mode == Mode::Shadow,
        ..Plan::default()
    };
    if settings.mode == Mode::Off {
        plan.blocked = Some(BlockReason::Off);
        return plan;
    }
    // A clock behind the previous run cannot tell how long anything has been quiet.
    if facts.last_run_at.is_some_and(|last| now < last) {
        plan.blocked = Some(BlockReason::Clock);
        return plan;
    }
    let roles = role_index(&facts.roles);
    let mut rules: Vec<&Rule> = settings.rules.iter().collect();
    rules.sort_by_key(|rule| rule.role);
    let mut members: Vec<&MemberFacts> = facts.members.iter().collect();
    members.sort_by_key(|member| member.id);
    let mut all = Vec::new();
    for group in members.chunk_by(|a, b| a.id == b.id) {
        let [first, rest @ ..] = group else { continue };
        if first.id == 0 {
            plan.skipped
                .push(member_skip(first.id, SkipReason::InvalidMember));
        } else if !rest.is_empty() {
            plan.skipped
                .push(member_skip(first.id, SkipReason::DuplicateMember));
        } else {
            plan_member(first, &rules, &roles, now, &mut all, &mut plan.skipped);
        }
    }
    let budget = usize::try_from(settings.max_changes).unwrap_or(usize::MAX);
    plan.deferred = all.len().saturating_sub(budget);
    all.truncate(budget);
    plan.changes = all;
    plan
}

fn member_skip(member: u64, reason: SkipReason) -> Skip {
    Skip {
        member,
        role: None,
        reason,
    }
}

/// Indexes the role facts by id. Identical duplicates are harmless; conflicting duplicates
/// make the role unknown (`None`), which reads as missing.
fn role_index(roles: &[RoleFacts]) -> BTreeMap<u64, Option<&RoleFacts>> {
    let mut by_id: BTreeMap<u64, Option<&RoleFacts>> = BTreeMap::new();
    for role in roles {
        by_id
            .entry(role.id)
            .and_modify(|known| {
                if *known != Some(role) {
                    *known = None;
                }
            })
            .or_insert(Some(role));
    }
    by_id
}

/// Plans one member against every rule, in role id order.
fn plan_member(
    member: &MemberFacts,
    rules: &[&Rule],
    roles: &BTreeMap<u64, Option<&RoleFacts>>,
    now: i64,
    changes: &mut Vec<Change>,
    skipped: &mut Vec<Skip>,
) {
    if member.is_bot {
        skipped.push(member_skip(member.id, SkipReason::Bot));
        return;
    }
    let Some(held) = &member.held_roles else {
        skipped.push(member_skip(member.id, SkipReason::RolesUnknown));
        return;
    };
    for rule in rules {
        let role_skip = |reason| Skip {
            member: member.id,
            role: Some(rule.role),
            reason,
        };
        let wants = match verdict(rule, member, now) {
            Verdict::Met => true,
            Verdict::NotMet => false,
            Verdict::Unknown(reason) => {
                skipped.push(role_skip(reason));
                continue;
            }
        };
        if wants == held.contains(&rule.role) {
            continue;
        }
        let known = roles.get(&rule.role).copied().flatten();
        if let Some(reason) = role_guard(known, member.safeword_active) {
            skipped.push(role_skip(reason));
            continue;
        }
        changes.push(Change {
            member: member.id,
            role: rule.role,
            kind: if wants {
                ChangeKind::Grant
            } else {
                ChangeKind::Remove
            },
        });
    }
}

/// Why a role may not change for a member; first match wins.
///
/// The guards hold for a removal as well as a grant: an automatic rule never touches a
/// privileged or protected role in either direction.
fn role_guard(role: Option<&RoleFacts>, safeword_active: bool) -> Option<SkipReason> {
    let Some(role) = role else {
        return Some(SkipReason::NotExists);
    };
    if !role.exists {
        Some(SkipReason::NotExists)
    } else if role.is_everyone {
        Some(SkipReason::Everyone)
    } else if role.managed {
        Some(SkipReason::Managed)
    } else if role.at_or_above_bot {
        Some(SkipReason::AtOrAboveBot)
    } else if role.privileged {
        Some(SkipReason::Privileged)
    } else if role.protected {
        Some(SkipReason::Protected)
    } else if role.safeword_restricted && safeword_active {
        Some(SkipReason::SafewordRestricted)
    } else {
        None
    }
}

/// Whether a member meets one rule right now.
enum Verdict {
    Met,
    NotMet,
    Unknown(SkipReason),
}

fn verdict(rule: &Rule, member: &MemberFacts, now: i64) -> Verdict {
    match rule.kind {
        RuleKind::Messages => counted(window_value(member, rule.window_days, |w| w.messages), rule),
        RuleKind::VoiceMinutes => counted(
            window_value(member, rule.window_days, |w| w.voice_minutes),
            rule,
        ),
        RuleKind::Inactive => {
            let Some(last) = member.last_active_at else {
                return Verdict::Unknown(SkipReason::ActivityUnknown);
            };
            let quiet = i128::from(now) - i128::from(last);
            if quiet < 0 {
                Verdict::Unknown(SkipReason::Clock)
            } else if quiet >= i128::from(rule.window_days) * SECONDS_PER_DAY {
                Verdict::Met
            } else {
                Verdict::NotMet
            }
        }
    }
}

fn counted(value: Option<u64>, rule: &Rule) -> Verdict {
    match value {
        None => Verdict::Unknown(SkipReason::ActivityUnknown),
        Some(count) if count >= rule.threshold => Verdict::Met,
        Some(_) => Verdict::NotMet,
    }
}

/// The count of one window length; `None` when absent, unreadable or contradicted.
fn window_value(
    member: &MemberFacts,
    window_days: u16,
    pick: impl Fn(&WindowActivity) -> Option<u64>,
) -> Option<u64> {
    let mut values = member
        .windows
        .iter()
        .filter(|w| w.window_days == window_days)
        .map(pick);
    let first = values.next()??;
    if values.any(|value| value != Some(first)) {
        return None;
    }
    Some(first)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::BTreeSet;

    const NOW: i64 = 1_800_000_000;
    const SENTINEL_ROLE: u64 = 777_000_111_222_333;
    const SENTINEL_MEMBER: u64 = 888_000_111_222_333;

    fn settings(entries: &[(&str, &str)]) -> StatroleSettings {
        StatroleSettings::from_lookup(|key| {
            entries
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).into())
        })
        .unwrap()
    }

    fn refused(entries: &[(&str, &str)]) -> SettingsError {
        StatroleSettings::from_lookup(|key| {
            entries
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).into())
        })
        .unwrap_err()
    }

    fn live(rules: &str) -> StatroleSettings {
        settings(&[("STATROLE_MODE", "live"), ("STATROLE_RULES", rules)])
    }

    fn role(id: u64) -> RoleFacts {
        RoleFacts {
            id,
            exists: true,
            managed: false,
            is_everyone: false,
            at_or_above_bot: false,
            privileged: false,
            protected: false,
            safeword_restricted: false,
        }
    }

    fn win(days: u16, messages: Option<u64>, voice: Option<u64>) -> WindowActivity {
        WindowActivity {
            window_days: days,
            messages,
            voice_minutes: voice,
        }
    }

    fn member(id: u64) -> MemberFacts {
        MemberFacts {
            id,
            is_bot: false,
            safeword_active: false,
            last_active_at: Some(NOW),
            held_roles: Some(Vec::new()),
            windows: Vec::new(),
        }
    }

    fn talker(id: u64, messages: u64) -> MemberFacts {
        MemberFacts {
            windows: vec![win(7, Some(messages), None)],
            ..member(id)
        }
    }

    fn facts(members: Vec<MemberFacts>, roles: Vec<RoleFacts>) -> Facts {
        Facts {
            last_run_at: None,
            members,
            roles,
        }
    }

    fn grant(member: u64, role: u64) -> Change {
        Change {
            member,
            role,
            kind: ChangeKind::Grant,
        }
    }

    fn remove(member: u64, role: u64) -> Change {
        Change {
            member,
            role,
            kind: ChangeKind::Remove,
        }
    }

    fn skip(member: u64, role: Option<u64>, reason: SkipReason) -> Skip {
        Skip {
            member,
            role,
            reason,
        }
    }

    /// The plan of one live run over one role rule `10=messages:100:7`.
    fn one(member: MemberFacts, role: RoleFacts) -> Plan {
        plan(
            &live("10=messages:100:7"),
            &facts(vec![member], vec![role]),
            NOW,
        )
    }

    // ---- settings ----

    #[test]
    fn settings_defaults() {
        let s = StatroleSettings::from_lookup(|_| None).unwrap();
        assert_eq!(s.mode(), Mode::Off);
        assert!(s.rules().is_empty());
        assert_eq!(s.max_changes(), 20);
        assert_eq!(s, StatroleSettings::default());
    }

    #[test]
    fn settings_read_only_the_three_keys() {
        let asked = RefCell::new(BTreeSet::new());
        let _ = StatroleSettings::from_lookup(|key| {
            asked.borrow_mut().insert(key.to_string());
            None
        });
        let asked: Vec<String> = asked.into_inner().into_iter().collect();
        assert_eq!(
            asked,
            vec![
                "STATROLE_MAX_CHANGES_PER_RUN".to_string(),
                "STATROLE_MODE".to_string(),
                "STATROLE_RULES".to_string()
            ]
        );
    }

    #[test]
    fn mode_table() {
        for (raw, mode) in [
            ("off", Mode::Off),
            ("", Mode::Off),
            ("   ", Mode::Off),
            ("shadow", Mode::Shadow),
            ("live", Mode::Live),
            (" live ", Mode::Live),
            ("LIVE", Mode::Live),
            ("Shadow", Mode::Shadow),
            ("true", Mode::Off),
            ("1", Mode::Off),
            ("enabled", Mode::Off),
            ("shadow,live", Mode::Off),
            ("liv", Mode::Off),
        ] {
            assert_eq!(settings(&[("STATROLE_MODE", raw)]).mode(), mode, "{raw:?}");
        }
        let long = "l".repeat(10_000);
        assert_eq!(settings(&[("STATROLE_MODE", &long)]).mode(), Mode::Off);
    }

    #[test]
    fn max_changes_table() {
        for (raw, want) in [
            ("1", 1),
            ("2", 2),
            ("20", 20),
            ("99", 99),
            ("100", 100),
            (" 50 ", 50),
            ("", 20),
            ("   ", 20),
        ] {
            let s = settings(&[("STATROLE_MAX_CHANGES_PER_RUN", raw)]);
            assert_eq!(s.max_changes(), want, "{raw:?}");
        }
        for (raw, code) in [
            ("0", "out_of_range"),
            ("101", "out_of_range"),
            ("1000", "out_of_range"),
            ("-1", "invalid"),
            ("+5", "invalid"),
            ("abc", "invalid"),
            ("1.5", "invalid"),
            ("5 5", "invalid"),
            ("007", "invalid"),
            ("00", "invalid"),
            ("\u{663}", "invalid"),
            ("18446744073709551616", "invalid"),
            ("99999999999999999999999999", "invalid"),
        ] {
            let err = refused(&[("STATROLE_MAX_CHANGES_PER_RUN", raw)]);
            assert_eq!(err.key(), "STATROLE_MAX_CHANGES_PER_RUN", "{raw:?}");
            assert_eq!(err.code(), code, "{raw:?}");
        }
        let long = "9".repeat(10_000);
        let err = refused(&[("STATROLE_MAX_CHANGES_PER_RUN", &long)]);
        assert_eq!(err.code(), "invalid");
    }

    #[test]
    fn rules_valid_table() {
        let s = settings(&[("STATROLE_RULES", "10=messages:100:7")]);
        assert_eq!(s.rules().len(), 1);
        let r = s.rules()[0];
        assert_eq!(
            (r.role(), r.kind().code(), r.threshold(), r.window_days()),
            (10, "messages", 100, 7)
        );
        let s = settings(&[(
            "STATROLE_RULES",
            " 11 = voice_minutes : 60 : 30 | 12=inactive:0:90 |13=messages:1:1",
        )]);
        let got: Vec<_> = s
            .rules()
            .iter()
            .map(|r| (r.role(), r.kind().code(), r.threshold(), r.window_days()))
            .collect();
        assert_eq!(
            got,
            vec![
                (11, "voice_minutes", 60, 30),
                (12, "inactive", 0, 90),
                (13, "messages", 1, 1)
            ]
        );
        for blank in ["", "   "] {
            assert!(settings(&[("STATROLE_RULES", blank)]).rules().is_empty());
        }
    }

    #[test]
    fn rules_boundaries_exactly_at_limit_accepted_one_past_refused() {
        for raw in [
            "10=messages:1:1",
            "10=messages:1000000:365",
            "10=voice_minutes:1:365",
            "10=voice_minutes:1000000:1",
            "10=inactive:0:1",
            "10=inactive:0:365",
            "18446744073709551615=messages:5:5",
        ] {
            assert_eq!(
                settings(&[("STATROLE_RULES", raw)]).rules().len(),
                1,
                "{raw}"
            );
        }
        for (raw, code) in [
            ("10=messages:0:7", "out_of_range"),
            ("10=voice_minutes:0:7", "out_of_range"),
            ("10=messages:1000001:7", "out_of_range"),
            ("10=voice_minutes:1000001:7", "out_of_range"),
            ("10=messages:5:0", "out_of_range"),
            ("10=messages:5:366", "out_of_range"),
            ("10=inactive:0:0", "out_of_range"),
            ("10=inactive:0:366", "out_of_range"),
            ("10=inactive:1:30", "out_of_range"),
            ("10=inactive:5:30", "out_of_range"),
            ("18446744073709551616=messages:5:5", "malformed"),
        ] {
            let err = refused(&[("STATROLE_RULES", raw)]);
            assert_eq!(err.key(), "STATROLE_RULES", "{raw}");
            assert_eq!(err.code(), code, "{raw}");
        }
    }

    #[test]
    fn rules_malformed_table() {
        for raw in [
            "10",
            "10=",
            "=messages:5:7",
            "0=messages:5:7",
            "007=messages:5:7",
            "+10=messages:5:7",
            "ab=messages:5:7",
            "1,2=messages:5:7",
            "10=messages",
            "10=messages:5",
            "10=messages:5:7:9",
            "10=Messages:5:7",
            "10=MESSAGES:5:7",
            "10=voice:5:7",
            "10=unknown:5:7",
            "10=messages:x:7",
            "10=messages:05:7",
            "10=messages:+5:7",
            "10=messages:5:07",
            "10=messages:5:x",
            "10=messages:-5:7",
            "10=messages:5.0:7",
            "10=messages::7",
            "10=messages:5:",
            "10=messages:99999999999999999999999:7",
            "10=messages:5:99999999999999999999999",
            "10=messages:5:7|",
            "|10=messages:5:7",
            "10=messages:5:7||11=messages:5:7",
            "10=messages:5:7|garbage",
            "10=messages:5:7,11=messages:5:7",
            "10=messages:5:7;11=messages:5:7",
            "10=messages:5:7=1",
            "|",
        ] {
            let err = refused(&[("STATROLE_RULES", raw)]);
            assert_eq!(
                (err.key(), err.code()),
                ("STATROLE_RULES", "malformed"),
                "{raw}"
            );
        }
    }

    #[test]
    fn one_malformed_entry_refuses_the_whole_key() {
        let err = refused(&[(
            "STATROLE_RULES",
            "10=messages:5:7|11=voice_minutes:5:7|12=nonsense",
        )]);
        assert_eq!(err.code(), "malformed");
        // A refused rules key refuses the whole settings value even in live mode.
        let err = refused(&[
            ("STATROLE_MODE", "live"),
            ("STATROLE_RULES", "10=messages:5:7|oops"),
        ]);
        assert_eq!(err.key(), "STATROLE_RULES");
    }

    #[test]
    fn rules_duplicate_role_and_count_limit() {
        let err = refused(&[("STATROLE_RULES", "10=messages:5:7|10=inactive:0:30")]);
        assert_eq!(err.code(), "duplicate");
        let err = refused(&[(
            "STATROLE_RULES",
            "10=messages:5:7|11=messages:5:7|10=messages:5:7",
        )]);
        assert_eq!(err.code(), "duplicate");
        let entries = |n: u64| {
            (1..=n)
                .map(|i| format!("{}=messages:5:7", 100 + i))
                .collect::<Vec<_>>()
                .join("|")
        };
        assert_eq!(
            settings(&[("STATROLE_RULES", &entries(10))]).rules().len(),
            10
        );
        let err = refused(&[("STATROLE_RULES", &entries(11))]);
        assert_eq!(err.code(), "too_many");
        // The count is checked before the content.
        let junk = ["junk"; 11].join("|");
        assert_eq!(refused(&[("STATROLE_RULES", &junk)]).code(), "too_many");
        let junk = ["junk"; 10].join("|");
        assert_eq!(refused(&[("STATROLE_RULES", &junk)]).code(), "malformed");
    }

    #[test]
    fn long_values_are_total() {
        let big = [
            "a".repeat(10_000),
            "|".repeat(10_000),
            "1".repeat(10_000),
            "=".repeat(10_000),
            ":".repeat(10_000),
            "10=messages:5:7|".repeat(1_000),
        ];
        for raw in &big {
            for key in [
                "STATROLE_MODE",
                "STATROLE_RULES",
                "STATROLE_MAX_CHANGES_PER_RUN",
            ] {
                let _ = StatroleSettings::from_lookup(|k| (k == key).then(|| raw.clone()));
            }
        }
        assert_eq!(refused(&[("STATROLE_RULES", &big[0])]).code(), "malformed");
        assert_eq!(refused(&[("STATROLE_RULES", &big[1])]).code(), "too_many");
        assert_eq!(refused(&[("STATROLE_RULES", &big[5])]).code(), "too_many");
    }

    #[test]
    fn errors_name_the_key_and_never_echo_the_value() {
        let value = "private-sentinel-xyz";
        for key in ["STATROLE_RULES", "STATROLE_MAX_CHANGES_PER_RUN"] {
            let err = refused(&[(key, value)]);
            let shown = format!("{err} {err:?}");
            assert!(shown.contains(key), "{shown}");
            assert!(!shown.contains("sentinel"), "{shown}");
            assert!(!shown.contains(value), "{shown}");
        }
        let err = refused(&[("STATROLE_RULES", "10=messages:5:7|private-sentinel-xyz")]);
        let shown = format!("{err} {err:?} {}", err.code());
        assert!(
            !shown.contains("sentinel") && !shown.contains("10="),
            "{shown}"
        );
        assert_eq!(
            format!("{}", refused(&[("STATROLE_RULES", "x")])),
            "STATROLE_RULES: malformed"
        );
        assert_eq!(
            format!("{}", refused(&[("STATROLE_MAX_CHANGES_PER_RUN", "0")])),
            "STATROLE_MAX_CHANGES_PER_RUN: out_of_range"
        );
    }

    // ---- modes ----

    #[test]
    fn off_plans_nothing_even_when_every_rule_is_met() {
        let s = settings(&[("STATROLE_RULES", "10=messages:100:7")]);
        assert_eq!(s.mode(), Mode::Off);
        let p = plan(&s, &facts(vec![talker(1, 500)], vec![role(10)]), NOW);
        assert_eq!(
            p,
            Plan {
                shadow: false,
                blocked: Some(BlockReason::Off),
                changes: vec![],
                skipped: vec![],
                deferred: 0,
            }
        );
        assert!(!p.applies());
    }

    #[test]
    fn shadow_returns_the_live_plan_marked_not_to_apply() {
        let rules = "10=messages:100:7";
        let f = facts(vec![talker(1, 500), talker(2, 5)], vec![role(10)]);
        let live_plan = plan(&live(rules), &f, NOW);
        let shadow_plan = plan(
            &settings(&[("STATROLE_MODE", "shadow"), ("STATROLE_RULES", rules)]),
            &f,
            NOW,
        );
        assert_eq!(live_plan.changes, vec![grant(1, 10)]);
        assert!(live_plan.applies());
        assert!(!live_plan.shadow);
        assert_eq!(shadow_plan.changes, vec![grant(1, 10)]);
        assert_eq!(shadow_plan.blocked, None);
        assert!(shadow_plan.shadow);
        assert!(!shadow_plan.applies());
        assert_eq!(
            Plan {
                shadow: false,
                ..shadow_plan
            },
            live_plan
        );
    }

    // ---- thresholds ----

    #[test]
    fn messages_threshold_met_exactly_is_met_one_below_is_not() {
        for (count, expected) in [
            (0, vec![]),
            (99, vec![]),
            (100, vec![grant(1, 10)]),
            (101, vec![grant(1, 10)]),
            (u64::MAX, vec![grant(1, 10)]),
        ] {
            let p = one(talker(1, count), role(10));
            assert_eq!(p.changes, expected, "count {count}");
            assert_eq!(p.skipped, vec![], "count {count}");
        }
    }

    #[test]
    fn voice_minutes_threshold_met_exactly_is_met_one_below_is_not() {
        let s = live("10=voice_minutes:60:30");
        for (minutes, expected) in [
            (0, vec![]),
            (59, vec![]),
            (60, vec![grant(1, 10)]),
            (61, vec![grant(1, 10)]),
        ] {
            let m = MemberFacts {
                windows: vec![win(30, Some(0), Some(minutes))],
                ..member(1)
            };
            let p = plan(&s, &facts(vec![m], vec![role(10)]), NOW);
            assert_eq!(p.changes, expected, "minutes {minutes}");
        }
    }

    #[test]
    fn messages_rule_ignores_voice_and_voice_rule_ignores_messages() {
        let m = MemberFacts {
            windows: vec![win(7, Some(0), Some(1_000)), win(30, Some(1_000), Some(0))],
            ..member(1)
        };
        let p = plan(
            &live("10=messages:5:7"),
            &facts(vec![m.clone()], vec![role(10)]),
            NOW,
        );
        assert_eq!(p.changes, vec![]);
        let p = plan(
            &live("10=voice_minutes:5:7"),
            &facts(vec![m.clone()], vec![role(10)]),
            NOW,
        );
        assert_eq!(p.changes, vec![grant(1, 10)]);
        let p = plan(
            &live("10=messages:5:30"),
            &facts(vec![m], vec![role(10)]),
            NOW,
        );
        assert_eq!(p.changes, vec![grant(1, 10)]);
    }

    #[test]
    fn a_held_role_is_removed_below_the_threshold_and_kept_at_it() {
        let held = |count| MemberFacts {
            held_roles: Some(vec![10, 99]),
            ..talker(1, count)
        };
        assert_eq!(one(held(99), role(10)).changes, vec![remove(1, 10)]);
        assert_eq!(one(held(0), role(10)).changes, vec![remove(1, 10)]);
        assert_eq!(one(held(100), role(10)).changes, vec![]);
        assert_eq!(one(held(101), role(10)).changes, vec![]);
        // Already held and still met, or not held and not met: nothing to do, nothing skipped.
        assert_eq!(one(held(100), role(10)).skipped, vec![]);
        assert_eq!(one(talker(1, 99), role(10)).skipped, vec![]);
    }

    #[test]
    fn inactive_rule_boundary_is_exactly_the_window() {
        let s = live("10=inactive:0:30");
        let window = 30 * 86_400;
        for (ago, holds, expected) in [
            (window, false, vec![grant(1, 10)]),
            (window + 1, false, vec![grant(1, 10)]),
            (window - 1, false, vec![]),
            (0, false, vec![]),
            (window, true, vec![]),
            (window - 1, true, vec![remove(1, 10)]),
            (0, true, vec![remove(1, 10)]),
        ] {
            let m = MemberFacts {
                last_active_at: Some(NOW - ago),
                held_roles: Some(if holds { vec![10] } else { vec![] }),
                ..member(1)
            };
            let p = plan(&s, &facts(vec![m], vec![role(10)]), NOW);
            assert_eq!(p.changes, expected, "ago {ago} holds {holds}");
            assert_eq!(p.skipped, vec![], "ago {ago} holds {holds}");
        }
    }

    #[test]
    fn inactive_window_is_counted_in_days() {
        let m = MemberFacts {
            last_active_at: Some(NOW - 86_400),
            ..member(1)
        };
        let day1 = plan(
            &live("10=inactive:0:1"),
            &facts(vec![m.clone()], vec![role(10)]),
            NOW,
        );
        assert_eq!(day1.changes, vec![grant(1, 10)]);
        let day2 = plan(
            &live("10=inactive:0:2"),
            &facts(vec![m], vec![role(10)]),
            NOW,
        );
        assert_eq!(day2.changes, vec![]);
    }

    #[test]
    fn window_facts_are_matched_by_window_days() {
        let s = live("10=messages:5:7");
        let cases = [
            (vec![win(7, Some(5), None)], vec![grant(1, 10)], vec![]),
            (
                vec![win(30, Some(500), None)],
                vec![],
                vec![skip(1, Some(10), SkipReason::ActivityUnknown)],
            ),
            (
                vec![],
                vec![],
                vec![skip(1, Some(10), SkipReason::ActivityUnknown)],
            ),
            (
                vec![win(7, None, Some(500))],
                vec![],
                vec![skip(1, Some(10), SkipReason::ActivityUnknown)],
            ),
            (
                vec![win(30, Some(0), None), win(7, Some(5), None)],
                vec![grant(1, 10)],
                vec![],
            ),
            // Identical duplicates are harmless; conflicting duplicates make the count unknown.
            (
                vec![win(7, Some(5), None), win(7, Some(5), Some(9))],
                vec![grant(1, 10)],
                vec![],
            ),
            (
                vec![win(7, Some(5), None), win(7, Some(6), None)],
                vec![],
                vec![skip(1, Some(10), SkipReason::ActivityUnknown)],
            ),
            (
                vec![win(7, Some(5), None), win(7, None, None)],
                vec![],
                vec![skip(1, Some(10), SkipReason::ActivityUnknown)],
            ),
        ];
        for (windows, changes, skipped) in cases {
            let m = MemberFacts {
                windows: windows.clone(),
                ..member(1)
            };
            let p = plan(&s, &facts(vec![m], vec![role(10)]), NOW);
            assert_eq!((p.changes, p.skipped), (changes, skipped), "{windows:?}");
        }
    }

    // ---- unknown activity ----

    #[test]
    fn unknown_activity_is_skipped_never_treated_as_inactive() {
        let inactive = live("10=inactive:0:30");
        let m = MemberFacts {
            last_active_at: None,
            ..member(1)
        };
        let p = plan(&inactive, &facts(vec![m.clone()], vec![role(10)]), NOW);
        assert_eq!(p.changes, vec![]);
        assert_eq!(
            p.skipped,
            vec![skip(1, Some(10), SkipReason::ActivityUnknown)]
        );
        // The role a member holds is not removed when the activity is unknown either.
        let holder = MemberFacts {
            held_roles: Some(vec![10]),
            ..m
        };
        let p = plan(&inactive, &facts(vec![holder], vec![role(10)]), NOW);
        assert_eq!(p.changes, vec![]);
        assert_eq!(
            p.skipped,
            vec![skip(1, Some(10), SkipReason::ActivityUnknown)]
        );
        // Unknown messages: a holder keeps the role.
        let m = MemberFacts {
            windows: vec![win(7, None, None)],
            held_roles: Some(vec![10]),
            ..member(1)
        };
        let p = one(m, role(10));
        assert_eq!(p.changes, vec![]);
        assert_eq!(
            p.skipped,
            vec![skip(1, Some(10), SkipReason::ActivityUnknown)]
        );
    }

    #[test]
    fn unknown_activity_of_one_rule_does_not_block_another() {
        let s = live("10=messages:5:7|11=inactive:0:30");
        let m = MemberFacts {
            last_active_at: None,
            windows: vec![win(7, Some(5), None)],
            ..member(1)
        };
        let p = plan(&s, &facts(vec![m], vec![role(10), role(11)]), NOW);
        assert_eq!(p.changes, vec![grant(1, 10)]);
        assert_eq!(
            p.skipped,
            vec![skip(1, Some(11), SkipReason::ActivityUnknown)]
        );
    }

    // ---- clock ----

    #[test]
    fn a_clock_behind_the_previous_run_plans_nothing() {
        let f = |last_run_at| Facts {
            last_run_at,
            ..facts(vec![talker(1, 500)], vec![role(10)])
        };
        for (last_run_at, ok) in [
            (None, true),
            (Some(NOW - 1), true),
            (Some(NOW), true),
            (Some(NOW + 1), false),
            (Some(i64::MAX), false),
        ] {
            for mode in ["live", "shadow"] {
                let s = settings(&[
                    ("STATROLE_MODE", mode),
                    ("STATROLE_RULES", "10=messages:100:7"),
                ]);
                let p = plan(&s, &f(last_run_at), NOW);
                if ok {
                    assert_eq!((p.changes.len(), p.blocked), (1, None), "{last_run_at:?}");
                } else {
                    assert_eq!(
                        p,
                        Plan {
                            shadow: mode == "shadow",
                            blocked: Some(BlockReason::Clock),
                            changes: vec![],
                            skipped: vec![],
                            deferred: 0,
                        },
                        "{last_run_at:?}"
                    );
                    assert!(!p.applies());
                }
            }
        }
    }

    #[test]
    fn off_wins_over_the_clock_block() {
        let s = settings(&[("STATROLE_RULES", "10=messages:100:7")]);
        let f = Facts {
            last_run_at: Some(i64::MAX),
            ..facts(vec![], vec![])
        };
        assert_eq!(plan(&s, &f, NOW).blocked, Some(BlockReason::Off));
    }

    #[test]
    fn activity_after_now_is_a_clock_skip_not_inactivity() {
        let s = live("10=inactive:0:1");
        let m = |last| MemberFacts {
            last_active_at: Some(last),
            ..member(1)
        };
        let p = plan(&s, &facts(vec![m(NOW + 1)], vec![role(10)]), NOW);
        assert_eq!(p.changes, vec![]);
        assert_eq!(p.skipped, vec![skip(1, Some(10), SkipReason::Clock)]);
        let p = plan(&s, &facts(vec![m(NOW)], vec![role(10)]), NOW);
        assert_eq!((p.changes, p.skipped), (vec![], vec![]));
    }

    #[test]
    fn time_extremes_do_not_panic_and_are_exact() {
        let s = live("10=inactive:0:365");
        let at = |now: i64, last: i64| {
            let m = MemberFacts {
                last_active_at: Some(last),
                ..member(1)
            };
            plan(&s, &facts(vec![m], vec![role(10)]), now)
        };
        assert_eq!(at(i64::MAX, i64::MIN).changes, vec![grant(1, 10)]);
        assert_eq!(
            at(i64::MIN, i64::MAX).skipped,
            vec![skip(1, Some(10), SkipReason::Clock)]
        );
        assert_eq!(at(i64::MIN, i64::MIN).changes, vec![]);
        assert_eq!(at(i64::MAX, i64::MAX).changes, vec![]);
        assert_eq!(at(0, i64::MIN).changes, vec![grant(1, 10)]);
        assert_eq!(at(i64::MAX, 0).changes, vec![grant(1, 10)]);
        // Exactly 365 days apart at the top of the range.
        assert_eq!(
            at(i64::MAX, i64::MAX - 365 * 86_400).changes,
            vec![grant(1, 10)]
        );
        assert_eq!(at(i64::MAX, i64::MAX - 365 * 86_400 + 1).changes, vec![]);
    }

    // ---- members ----

    #[test]
    fn bots_are_never_touched() {
        let held = MemberFacts {
            is_bot: true,
            held_roles: Some(vec![10]),
            ..talker(1, 0)
        };
        for m in [
            MemberFacts {
                is_bot: true,
                ..talker(1, 500)
            },
            held,
        ] {
            let p = one(m, role(10));
            assert_eq!(p.changes, vec![]);
            assert_eq!(p.skipped, vec![skip(1, None, SkipReason::Bot)]);
        }
    }

    #[test]
    fn member_level_skips_and_their_precedence() {
        let f = |m: MemberFacts| one(m, role(10)).skipped;
        assert_eq!(
            f(MemberFacts {
                held_roles: None,
                ..talker(1, 500)
            }),
            vec![skip(1, None, SkipReason::RolesUnknown)]
        );
        assert_eq!(
            f(MemberFacts {
                is_bot: true,
                held_roles: None,
                ..talker(1, 500)
            }),
            vec![skip(1, None, SkipReason::Bot)]
        );
        assert_eq!(
            f(talker(0, 500)),
            vec![skip(0, None, SkipReason::InvalidMember)]
        );
        let p = plan(
            &live("10=messages:100:7"),
            &facts(
                vec![talker(5, 500), talker(5, 500), talker(6, 500)],
                vec![role(10)],
            ),
            NOW,
        );
        assert_eq!(p.changes, vec![grant(6, 10)]);
        assert_eq!(p.skipped, vec![skip(5, None, SkipReason::DuplicateMember)]);
        let p = plan(
            &live("10=messages:100:7"),
            &facts(vec![talker(0, 500), talker(0, 500)], vec![role(10)]),
            NOW,
        );
        assert_eq!(p.skipped, vec![skip(0, None, SkipReason::InvalidMember)]);
    }

    // ---- role guards ----

    #[test]
    fn role_guards_literal_table_for_grant_and_remove() {
        let cases: [(RoleFacts, SkipReason); 7] = [
            (
                RoleFacts {
                    exists: false,
                    ..role(10)
                },
                SkipReason::NotExists,
            ),
            (
                RoleFacts {
                    is_everyone: true,
                    ..role(10)
                },
                SkipReason::Everyone,
            ),
            (
                RoleFacts {
                    managed: true,
                    ..role(10)
                },
                SkipReason::Managed,
            ),
            (
                RoleFacts {
                    at_or_above_bot: true,
                    ..role(10)
                },
                SkipReason::AtOrAboveBot,
            ),
            (
                RoleFacts {
                    privileged: true,
                    ..role(10)
                },
                SkipReason::Privileged,
            ),
            (
                RoleFacts {
                    protected: true,
                    ..role(10)
                },
                SkipReason::Protected,
            ),
            (
                RoleFacts {
                    safeword_restricted: true,
                    ..role(10)
                },
                SkipReason::SafewordRestricted,
            ),
        ];
        for (facts_of_role, reason) in cases {
            // Grant path.
            let grantee = MemberFacts {
                safeword_active: true,
                ..talker(1, 500)
            };
            let p = one(grantee, facts_of_role);
            assert_eq!(p.changes, vec![], "{reason:?}");
            assert_eq!(p.skipped, vec![skip(1, Some(10), reason)], "{reason:?}");
            // Removal path.
            let holder = MemberFacts {
                safeword_active: true,
                held_roles: Some(vec![10]),
                ..talker(1, 0)
            };
            let p = one(holder, facts_of_role);
            assert_eq!(p.changes, vec![], "{reason:?}");
            assert_eq!(p.skipped, vec![skip(1, Some(10), reason)], "{reason:?}");
        }
    }

    #[test]
    fn role_guard_precedence_first_match_wins() {
        let flag = |role_facts: &mut RoleFacts, index: usize| match index {
            0 => role_facts.exists = false,
            1 => role_facts.is_everyone = true,
            2 => role_facts.managed = true,
            3 => role_facts.at_or_above_bot = true,
            4 => role_facts.privileged = true,
            5 => role_facts.protected = true,
            _ => role_facts.safeword_restricted = true,
        };
        let order = [
            SkipReason::NotExists,
            SkipReason::Everyone,
            SkipReason::Managed,
            SkipReason::AtOrAboveBot,
            SkipReason::Privileged,
            SkipReason::Protected,
            SkipReason::SafewordRestricted,
        ];
        for (first, expected) in order.into_iter().enumerate() {
            for second in first + 1..7 {
                for (a, b) in [(first, second), (second, first)] {
                    let mut r = role(10);
                    flag(&mut r, a);
                    flag(&mut r, b);
                    let m = MemberFacts {
                        safeword_active: true,
                        ..talker(1, 500)
                    };
                    let p = one(m, r);
                    assert_eq!(
                        p.skipped,
                        vec![skip(1, Some(10), expected)],
                        "{first} {second}"
                    );
                }
            }
        }
    }

    #[test]
    fn safeword_restriction_needs_both_the_role_flag_and_an_active_safeword() {
        for (restricted, active, granted) in [
            (true, true, false),
            (true, false, true),
            (false, true, true),
            (false, false, true),
        ] {
            let m = MemberFacts {
                safeword_active: active,
                ..talker(1, 500)
            };
            let r = RoleFacts {
                safeword_restricted: restricted,
                ..role(10)
            };
            let p = one(m, r);
            assert_eq!(
                p.changes.len(),
                usize::from(granted),
                "{restricted} {active}"
            );
        }
    }

    #[test]
    fn privileged_and_protected_roles_are_never_granted_or_removed() {
        for r in [
            RoleFacts {
                privileged: true,
                ..role(10)
            },
            RoleFacts {
                protected: true,
                ..role(10)
            },
            RoleFacts {
                privileged: true,
                protected: true,
                ..role(10)
            },
        ] {
            assert_eq!(one(talker(1, 500), r).changes, vec![]);
            let holder = MemberFacts {
                held_roles: Some(vec![10]),
                ..talker(1, 0)
            };
            assert_eq!(one(holder, r).changes, vec![]);
        }
    }

    #[test]
    fn role_facts_missing_or_conflicting_read_as_not_existing() {
        let m = talker(1, 500);
        let s = live("10=messages:100:7");
        let skipped = vec![skip(1, Some(10), SkipReason::NotExists)];
        // No fact at all.
        assert_eq!(
            plan(&s, &facts(vec![m.clone()], vec![]), NOW).skipped,
            skipped
        );
        // A fact about another role only.
        assert_eq!(
            plan(&s, &facts(vec![m.clone()], vec![role(11)]), NOW).skipped,
            skipped
        );
        // Conflicting duplicate facts.
        let conflicting = vec![
            role(10),
            RoleFacts {
                managed: true,
                ..role(10)
            },
        ];
        let p = plan(&s, &facts(vec![m.clone()], conflicting), NOW);
        assert_eq!((p.changes, p.skipped), (vec![], skipped));
        // Identical duplicate facts are harmless.
        let p = plan(&s, &facts(vec![m], vec![role(10), role(10)]), NOW);
        assert_eq!(p.changes, vec![grant(1, 10)]);
    }

    // ---- ordering and the per-run budget ----

    #[test]
    fn guards_apply_only_to_a_wanted_change_and_unknown_activity_comes_first() {
        let privileged = RoleFacts {
            privileged: true,
            ..role(10)
        };
        // Nothing would change, so nothing is skipped either.
        let p = one(talker(1, 99), privileged);
        assert_eq!((p.changes, p.skipped), (vec![], vec![]));
        let holder = MemberFacts {
            held_roles: Some(vec![10]),
            ..talker(1, 100)
        };
        let p = one(holder, privileged);
        assert_eq!((p.changes, p.skipped), (vec![], vec![]));
        // Unknown activity is reported before any role guard.
        let unknown = MemberFacts {
            windows: vec![],
            ..member(1)
        };
        let p = one(unknown, privileged);
        assert_eq!(
            p.skipped,
            vec![skip(1, Some(10), SkipReason::ActivityUnknown)]
        );
        // A missing role fact is not reported while nothing would change.
        let p = plan(
            &live("10=messages:100:7"),
            &facts(vec![talker(1, 99)], vec![]),
            NOW,
        );
        assert_eq!((p.changes, p.skipped), (vec![], vec![]));
    }

    #[test]
    fn changes_are_ordered_by_member_then_role() {
        let s = live("30=messages:5:7|10=messages:5:7|20=messages:5:7");
        let f = facts(
            vec![talker(9, 5), talker(2, 5), talker(5, 5)],
            vec![role(30), role(10), role(20)],
        );
        let p = plan(&s, &f, NOW);
        assert_eq!(
            p.changes,
            vec![
                grant(2, 10),
                grant(2, 20),
                grant(2, 30),
                grant(5, 10),
                grant(5, 20),
                grant(5, 30),
                grant(9, 10),
                grant(9, 20),
                grant(9, 30),
            ]
        );
        assert_eq!(p.deferred, 0);
    }

    #[test]
    fn budget_defers_the_rest_in_order_with_a_count() {
        let members = || {
            vec![
                talker(30, 5),
                talker(10, 5),
                talker(50, 5),
                talker(20, 5),
                talker(40, 5),
            ]
        };
        for (cap, changes, deferred) in [
            ("1", vec![grant(10, 7)], 4),
            ("2", vec![grant(10, 7), grant(20, 7)], 3),
            (
                "4",
                vec![grant(10, 7), grant(20, 7), grant(30, 7), grant(40, 7)],
                1,
            ),
            (
                "5",
                vec![
                    grant(10, 7),
                    grant(20, 7),
                    grant(30, 7),
                    grant(40, 7),
                    grant(50, 7),
                ],
                0,
            ),
            (
                "6",
                vec![
                    grant(10, 7),
                    grant(20, 7),
                    grant(30, 7),
                    grant(40, 7),
                    grant(50, 7),
                ],
                0,
            ),
        ] {
            let s = settings(&[
                ("STATROLE_MODE", "live"),
                ("STATROLE_RULES", "7=messages:5:7"),
                ("STATROLE_MAX_CHANGES_PER_RUN", cap),
            ]);
            let p = plan(&s, &facts(members(), vec![role(7)]), NOW);
            assert_eq!((p.changes, p.deferred), (changes, deferred), "cap {cap}");
        }
    }

    #[test]
    fn budget_counts_removals_and_grants_together_and_defaults_to_twenty() {
        let rules = "7=messages:5:7";
        let many = |n: u64| (1..=n).map(|i| talker(i, 5)).collect::<Vec<_>>();
        for (n, changes, deferred) in [(19, 19, 0), (20, 20, 0), (21, 20, 1), (25, 20, 5)] {
            let p = plan(&live(rules), &facts(many(n), vec![role(7)]), NOW);
            assert_eq!(
                (p.changes.len(), p.deferred),
                (changes, deferred),
                "{n} members"
            );
        }
        let s = settings(&[
            ("STATROLE_MODE", "live"),
            ("STATROLE_RULES", rules),
            ("STATROLE_MAX_CHANGES_PER_RUN", "100"),
        ]);
        for (n, changes, deferred) in [(100, 100, 0), (101, 100, 1)] {
            let p = plan(&s, &facts(many(n), vec![role(7)]), NOW);
            assert_eq!(
                (p.changes.len(), p.deferred),
                (changes, deferred),
                "{n} members"
            );
        }
        // Removals share the budget with grants and sort by member id.
        let s = settings(&[
            ("STATROLE_MODE", "live"),
            ("STATROLE_RULES", rules),
            ("STATROLE_MAX_CHANGES_PER_RUN", "2"),
        ]);
        let holder = |id| MemberFacts {
            held_roles: Some(vec![7]),
            ..talker(id, 0)
        };
        let p = plan(
            &s,
            &facts(vec![talker(3, 5), holder(1), holder(2)], vec![role(7)]),
            NOW,
        );
        assert_eq!(p.changes, vec![remove(1, 7), remove(2, 7)]);
        assert_eq!(p.deferred, 1);
    }

    #[test]
    fn skips_do_not_use_the_budget() {
        let s = settings(&[
            ("STATROLE_MODE", "live"),
            ("STATROLE_RULES", "7=messages:5:7"),
            ("STATROLE_MAX_CHANGES_PER_RUN", "1"),
        ]);
        let bot = MemberFacts {
            is_bot: true,
            ..talker(1, 5)
        };
        let p = plan(
            &s,
            &facts(vec![bot, talker(2, 5), talker(3, 5)], vec![role(7)]),
            NOW,
        );
        assert_eq!(p.changes, vec![grant(2, 7)]);
        assert_eq!(p.deferred, 1);
        assert_eq!(p.skipped, vec![skip(1, None, SkipReason::Bot)]);
    }

    #[test]
    fn the_plan_does_not_depend_on_input_order() {
        let s = live("20=messages:5:7|10=inactive:0:1");
        let mut members = vec![talker(4, 5), talker(1, 9), talker(3, 0), talker(2, 5)];
        members[2].last_active_at = None;
        members[1].is_bot = true;
        let roles = vec![role(10), role(20)];
        let base = plan(&s, &facts(members.clone(), roles.clone()), NOW);
        members.reverse();
        let reversed = plan(
            &s,
            &facts(members.clone(), roles.iter().rev().copied().collect()),
            NOW,
        );
        assert_eq!(base, reversed);
        members.swap(0, 2);
        assert_eq!(base, plan(&s, &facts(members, roles), NOW));
        // The scenario is not trivial: one grant of each kind and the skips are all present.
        assert_eq!(base.changes, vec![grant(2, 20), grant(4, 20)]);
        assert_eq!(
            base.skipped,
            vec![
                skip(1, None, SkipReason::Bot),
                skip(3, Some(10), SkipReason::ActivityUnknown),
            ]
        );
    }

    #[test]
    fn extreme_ids_and_counts_do_not_panic() {
        let s = live("18446744073709551615=messages:1:365");
        let m = MemberFacts {
            windows: vec![win(365, Some(u64::MAX), Some(u64::MAX))],
            ..member(u64::MAX)
        };
        let p = plan(&s, &facts(vec![m], vec![role(u64::MAX)]), i64::MIN);
        assert_eq!(p.changes, vec![grant(u64::MAX, u64::MAX)]);
    }

    #[test]
    fn empty_rules_and_empty_facts_plan_nothing() {
        let p = plan(&live(""), &facts(vec![talker(1, 500)], vec![role(10)]), NOW);
        assert_eq!(
            p,
            Plan {
                shadow: false,
                blocked: None,
                changes: vec![],
                skipped: vec![],
                deferred: 0,
            }
        );
        let p = plan(&live("10=messages:100:7"), &Facts::default(), NOW);
        assert_eq!(p.changes, vec![]);
    }

    // ---- codes and redaction ----

    fn skip_index(reason: SkipReason) -> usize {
        match reason {
            SkipReason::InvalidMember => 0,
            SkipReason::DuplicateMember => 1,
            SkipReason::Bot => 2,
            SkipReason::RolesUnknown => 3,
            SkipReason::ActivityUnknown => 4,
            SkipReason::Clock => 5,
            SkipReason::NotExists => 6,
            SkipReason::Everyone => 7,
            SkipReason::Managed => 8,
            SkipReason::AtOrAboveBot => 9,
            SkipReason::Privileged => 10,
            SkipReason::Protected => 11,
            SkipReason::SafewordRestricted => 12,
        }
    }

    fn block_index(reason: BlockReason) -> usize {
        match reason {
            BlockReason::Off => 0,
            BlockReason::Clock => 1,
        }
    }

    fn change_index(kind: ChangeKind) -> usize {
        match kind {
            ChangeKind::Grant => 0,
            ChangeKind::Remove => 1,
        }
    }

    fn rule_index(kind: RuleKind) -> usize {
        match kind {
            RuleKind::Messages => 0,
            RuleKind::VoiceMinutes => 1,
            RuleKind::Inactive => 2,
        }
    }

    fn error_index(kind: SettingsErrorKind) -> usize {
        match kind {
            SettingsErrorKind::Invalid => 0,
            SettingsErrorKind::OutOfRange => 1,
            SettingsErrorKind::Malformed => 2,
            SettingsErrorKind::TooMany => 3,
            SettingsErrorKind::Duplicate => 4,
        }
    }

    #[test]
    fn stable_codes_are_pinned() {
        let skips = [
            (SkipReason::InvalidMember, "invalid_member"),
            (SkipReason::DuplicateMember, "duplicate_member"),
            (SkipReason::Bot, "bot"),
            (SkipReason::RolesUnknown, "roles_unknown"),
            (SkipReason::ActivityUnknown, "activity_unknown"),
            (SkipReason::Clock, "clock"),
            (SkipReason::NotExists, "not_exists"),
            (SkipReason::Everyone, "everyone"),
            (SkipReason::Managed, "managed"),
            (SkipReason::AtOrAboveBot, "at_or_above_bot"),
            (SkipReason::Privileged, "privileged"),
            (SkipReason::Protected, "protected"),
            (SkipReason::SafewordRestricted, "safeword_restricted"),
        ];
        assert_eq!(skips.len(), 13);
        for (i, (reason, code)) in skips.iter().enumerate() {
            assert_eq!(skip_index(*reason), i);
            assert_eq!(reason.code(), *code);
        }
        let blocks = [(BlockReason::Off, "off"), (BlockReason::Clock, "clock")];
        for (i, (reason, code)) in blocks.iter().enumerate() {
            assert_eq!(block_index(*reason), i);
            assert_eq!(reason.code(), *code);
        }
        let changes = [(ChangeKind::Grant, "grant"), (ChangeKind::Remove, "remove")];
        for (i, (kind, code)) in changes.iter().enumerate() {
            assert_eq!(change_index(*kind), i);
            assert_eq!(kind.code(), *code);
        }
        let rules = [
            (RuleKind::Messages, "messages"),
            (RuleKind::VoiceMinutes, "voice_minutes"),
            (RuleKind::Inactive, "inactive"),
        ];
        for (i, (kind, code)) in rules.iter().enumerate() {
            assert_eq!(rule_index(*kind), i);
            assert_eq!(kind.code(), *code);
        }
        let errors = [
            (SettingsErrorKind::Invalid, "invalid"),
            (SettingsErrorKind::OutOfRange, "out_of_range"),
            (SettingsErrorKind::Malformed, "malformed"),
            (SettingsErrorKind::TooMany, "too_many"),
            (SettingsErrorKind::Duplicate, "duplicate"),
        ];
        for (i, (kind, code)) in errors.iter().enumerate() {
            assert_eq!(error_index(*kind), i);
            assert_eq!(kind.code(), *code);
        }
    }

    #[test]
    fn key_constants_are_pinned() {
        assert_eq!(KEY_MODE, "STATROLE_MODE");
        assert_eq!(KEY_RULES, "STATROLE_RULES");
        assert_eq!(KEY_MAX_CHANGES_PER_RUN, "STATROLE_MAX_CHANGES_PER_RUN");
    }

    #[test]
    fn no_id_or_value_reaches_any_debug_or_display() {
        let rules = format!("{SENTINEL_ROLE}=messages:5:7");
        let s = live(&rules);
        let m = MemberFacts {
            held_roles: Some(vec![SENTINEL_ROLE]),
            last_active_at: Some(1_234_567_891),
            windows: vec![win(7, Some(123_456_789), Some(987_654_321))],
            ..member(SENTINEL_MEMBER)
        };
        let r = RoleFacts {
            privileged: true,
            ..role(SENTINEL_ROLE)
        };
        let f = facts(vec![m.clone()], vec![r]);
        let p = plan(&s, &f, NOW);
        let shown = [
            format!("{s:?}"),
            format!("{:?}", s.rules()),
            format!("{f:?}"),
            format!("{m:?}"),
            format!("{:?}", m.windows),
            format!("{r:?}"),
            format!("{p:?}"),
            format!("{:?}", p.skipped),
            format!("{:?}", grant(SENTINEL_MEMBER, SENTINEL_ROLE)),
            format!(
                "{:?}",
                skip(SENTINEL_MEMBER, Some(SENTINEL_ROLE), SkipReason::Bot)
            ),
            format!(
                "{:?}",
                refused(&[("STATROLE_RULES", &format!("{rules}|{rules}"))])
            ),
            format!(
                "{}",
                refused(&[("STATROLE_RULES", &format!("{rules}|{rules}"))])
            ),
        ]
        .join("\n");
        for needle in [
            "777000111222333",
            "888000111222333",
            "1234567891",
            "123456789",
            "987654321",
        ] {
            assert!(!shown.contains(needle), "{needle} leaked: {shown}");
        }
        assert!(shown.contains("privileged"));
        assert_eq!(format!("{:?}", grant(1, 2)), "Change { kind: grant, .. }");
        assert_eq!(
            format!("{:?}", skip(1, Some(2), SkipReason::Everyone)),
            "Skip { reason: \"everyone\", .. }"
        );
    }

    // ---- seeded sweeps ----

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }

        fn chance(&mut self, one_in: u64) -> bool {
            self.below(one_in) == 0
        }
    }

    /// An independent, deliberately naive recomputation of the change list.
    fn oracle(s: &StatroleSettings, f: &Facts, now: i64) -> Vec<Change> {
        let mut members: Vec<&MemberFacts> = f.members.iter().collect();
        members.sort_by_key(|m| m.id);
        let mut rules: Vec<Rule> = s.rules().to_vec();
        rules.sort_by_key(|r| r.role());
        let mut out = Vec::new();
        for m in members {
            let Some(held) = &m.held_roles else { continue };
            if m.is_bot {
                continue;
            }
            for rule in &rules {
                let want = match rule.kind() {
                    RuleKind::Inactive => {
                        let Some(last) = m.last_active_at else {
                            continue;
                        };
                        if last > now {
                            continue;
                        }
                        i128::from(now) - i128::from(last)
                            >= i128::from(rule.window_days()) * 86_400
                    }
                    kind => {
                        let Some(w) = m
                            .windows
                            .iter()
                            .find(|w| w.window_days == rule.window_days())
                        else {
                            continue;
                        };
                        let value = if kind == RuleKind::Messages {
                            w.messages
                        } else {
                            w.voice_minutes
                        };
                        let Some(value) = value else { continue };
                        value >= rule.threshold()
                    }
                };
                let holds = held.contains(&rule.role());
                if want == holds {
                    continue;
                }
                let Some(r) = f.roles.iter().find(|r| r.id == rule.role()) else {
                    continue;
                };
                if !r.exists
                    || r.is_everyone
                    || r.managed
                    || r.at_or_above_bot
                    || r.privileged
                    || r.protected
                    || (r.safeword_restricted && m.safeword_active)
                {
                    continue;
                }
                out.push(Change {
                    member: m.id,
                    role: rule.role(),
                    kind: if want {
                        ChangeKind::Grant
                    } else {
                        ChangeKind::Remove
                    },
                });
            }
        }
        out
    }

    fn random_case(rng: &mut Rng) -> (StatroleSettings, Facts, i64) {
        let rule_count = 1 + rng.below(3);
        let mut entries = Vec::new();
        for i in 0..rule_count {
            let role_id = 10 + i + 3 * rng.below(3);
            let days = 1 + rng.below(3);
            entries.push(match rng.below(3) {
                0 => format!("{role_id}=messages:{}:{days}", 1 + rng.below(5)),
                1 => format!("{role_id}=voice_minutes:{}:{days}", 1 + rng.below(5)),
                _ => format!("{role_id}=inactive:0:{days}"),
            });
        }
        let rules = entries.join("|");
        let cap = 1 + rng.below(100);
        let mode = ["live", "shadow"][rng.below(2) as usize];
        let s = settings(&[
            ("STATROLE_MODE", mode),
            ("STATROLE_RULES", &rules),
            ("STATROLE_MAX_CHANGES_PER_RUN", &cap.to_string()),
        ]);
        let now = NOW + rng.below(1_000_000) as i64;
        let mut members = Vec::new();
        for i in 0..rng.below(31) {
            let id = 1 + i * 7 + rng.below(7);
            let held: Vec<u64> = (10..22).filter(|_| rng.chance(3)).collect();
            let last = match rng.below(12) {
                0 => None,
                1 => Some(now + 1 + rng.below(1000) as i64),
                _ => Some(now - rng.below(4 * 86_400) as i64),
            };
            let mut windows = Vec::new();
            for days in 1..=3u16 {
                if !rng.chance(6) {
                    let count = |rng: &mut Rng| (!rng.chance(8)).then(|| rng.below(7));
                    windows.push(win(days, count(rng), count(rng)));
                }
            }
            members.push(MemberFacts {
                id,
                is_bot: rng.chance(8),
                safeword_active: rng.chance(4),
                last_active_at: last,
                held_roles: (!rng.chance(10)).then_some(held),
                windows,
            });
        }
        let mut roles = Vec::new();
        for id in 10..22 {
            if !rng.chance(12) {
                roles.push(RoleFacts {
                    id,
                    exists: !rng.chance(12),
                    managed: rng.chance(12),
                    is_everyone: rng.chance(20),
                    at_or_above_bot: rng.chance(12),
                    privileged: rng.chance(8),
                    protected: rng.chance(8),
                    safeword_restricted: rng.chance(4),
                });
            }
        }
        (s, facts(members, roles), now)
    }

    #[test]
    fn seeded_sweep_matches_the_oracle_and_keeps_every_invariant() {
        let mut rng = Rng(0x5eed_1234_abcd_ef01);
        let mut non_trivial = 0;
        let mut deferred_cases = 0;
        let mut removals = 0;
        for case in 0..10_000 {
            let (s, f, now) = random_case(&mut rng);
            let p = plan(&s, &f, now);
            let all = oracle(&s, &f, now);
            let cap = usize::try_from(s.max_changes()).unwrap();
            let expected: Vec<Change> = all.iter().take(cap).copied().collect();
            assert_eq!(p.changes, expected, "case {case}");
            assert_eq!(p.deferred, all.len().saturating_sub(cap), "case {case}");
            assert_eq!(p.shadow, s.mode() == Mode::Shadow, "case {case}");
            assert_eq!(p.blocked, None);
            assert_eq!(p.applies(), s.mode() == Mode::Live);
            assert!(p.changes.len() <= cap);
            for pair in p.changes.windows(2) {
                assert!(
                    (pair[0].member, pair[0].role) < (pair[1].member, pair[1].role),
                    "case {case}"
                );
            }
            for change in &p.changes {
                let m = f.members.iter().find(|m| m.id == change.member).unwrap();
                let r = f.roles.iter().find(|r| r.id == change.role).unwrap();
                assert!(
                    !m.is_bot && !r.privileged && !r.protected && r.exists,
                    "case {case}"
                );
                assert!(
                    !r.is_everyone && !r.managed && !r.at_or_above_bot,
                    "case {case}"
                );
            }
            // Planning is pure: the same inputs give the same plan.
            assert_eq!(p, plan(&s, &f, now), "case {case}");
            // The off settings with the same facts plan nothing.
            let off = StatroleSettings::default();
            assert_eq!(plan(&off, &f, now).changes, vec![], "case {case}");
            non_trivial += usize::from(!p.changes.is_empty());
            deferred_cases += usize::from(p.deferred > 0);
            removals += p
                .changes
                .iter()
                .filter(|c| c.kind == ChangeKind::Remove)
                .count();
        }
        // The sweep must actually exercise changes, removals and the budget.
        assert!(non_trivial > 3_000, "{non_trivial}");
        assert!(removals > 1_000, "{removals}");
        assert!(deferred_cases > 20, "{deferred_cases}");
    }

    #[test]
    fn seeded_totality_sweep_never_panics_on_extreme_values() {
        let mut rng = Rng(0x0dd5_eed5_0000_0001);
        let extremes_i = [i64::MIN, i64::MIN + 1, -1, 0, 1, i64::MAX - 1, i64::MAX];
        let extremes_u = [0, 1, u64::MAX - 1, u64::MAX];
        let s = live("1=messages:1:1|2=voice_minutes:1000000:365|3=inactive:0:1|4=inactive:0:365");
        for _ in 0..10_000 {
            let pick_i = |rng: &mut Rng| extremes_i[rng.below(7) as usize];
            let pick_u = |rng: &mut Rng| extremes_u[rng.below(4) as usize];
            let members: Vec<MemberFacts> = (0..rng.below(6))
                .map(|_| MemberFacts {
                    id: pick_u(&mut rng),
                    is_bot: rng.chance(2),
                    safeword_active: rng.chance(2),
                    last_active_at: rng.chance(2).then(|| pick_i(&mut rng)),
                    held_roles: rng.chance(2).then(|| vec![pick_u(&mut rng) % 6, 1, 2]),
                    windows: vec![
                        win(
                            1,
                            rng.chance(2).then(|| pick_u(&mut rng)),
                            rng.chance(2).then(|| pick_u(&mut rng)),
                        ),
                        win(
                            365,
                            rng.chance(2).then(|| pick_u(&mut rng)),
                            rng.chance(2).then(|| pick_u(&mut rng)),
                        ),
                    ],
                })
                .collect();
            let roles: Vec<RoleFacts> = (0..6).map(role).collect();
            let f = Facts {
                last_run_at: rng.chance(2).then(|| pick_i(&mut rng)),
                members,
                roles,
            };
            let p = plan(&s, &f, pick_i(&mut rng));
            assert!(p.changes.len() <= 20);
        }
    }
}
