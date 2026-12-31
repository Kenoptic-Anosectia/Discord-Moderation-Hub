//! Pure join gate policy (RED stage: types and stubs, behavior not implemented yet).

use std::fmt;

pub const KEY_MODE: &str = "JOINGATE_MODE";
pub const KEY_NO_AVATAR: &str = "JOINGATE_NO_AVATAR";
pub const KEY_YOUNG_ACCOUNT: &str = "JOINGATE_YOUNG_ACCOUNT";
pub const KEY_AD_NAME: &str = "JOINGATE_AD_NAME";
pub const KEY_USERNAME_LIST_ACTION: &str = "JOINGATE_USERNAME_LIST_ACTION";
pub const KEY_BOT_ADDED: &str = "JOINGATE_BOT_ADDED";
pub const KEY_UNVERIFIED_BOT: &str = "JOINGATE_UNVERIFIED_BOT";
pub const KEY_MIN_ACCOUNT_DAYS: &str = "JOINGATE_MIN_ACCOUNT_DAYS";
pub const KEY_USERNAME_PATTERNS: &str = "JOINGATE_USERNAME_LIST";
pub const KEY_BOT_ADD_ALLOW_USER_IDS: &str = "JOINGATE_BOT_ADD_ALLOW_USER_IDS";
pub const KEY_TIMEOUT_SECS: &str = "JOINGATE_TIMEOUT_SECS";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Off,
    Shadow,
    Live,
}

/// What a single filter is configured to do. Ordered by severity (least to most).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FilterAction {
    Off,
    Log,
    Pending,
    Timeout,
    Kick,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterCode {
    NoAvatar,
    YoungAccount,
    AdName,
    UsernameList,
    BotAdded,
    UnverifiedBot,
}

impl FilterCode {
    pub const ALL: [FilterCode; 6] = [
        FilterCode::NoAvatar,
        FilterCode::YoungAccount,
        FilterCode::AdName,
        FilterCode::UsernameList,
        FilterCode::BotAdded,
        FilterCode::UnverifiedBot,
    ];

    /// Stable code for logs and staff-facing output. Never carries user text.
    pub fn code(self) -> &'static str {
        match self {
            FilterCode::NoAvatar => "JG_NO_AVATAR",
            FilterCode::YoungAccount => "JG_YOUNG_ACCOUNT",
            FilterCode::AdName => "JG_AD_NAME",
            FilterCode::UsernameList => "JG_USERNAME_LIST",
            FilterCode::BotAdded => "JG_BOT_ADDED",
            FilterCode::UnverifiedBot => "JG_UNVERIFIED_BOT",
        }
    }

    fn action_key(self) -> &'static str {
        match self {
            FilterCode::NoAvatar => KEY_NO_AVATAR,
            FilterCode::YoungAccount => KEY_YOUNG_ACCOUNT,
            FilterCode::AdName => KEY_AD_NAME,
            FilterCode::UsernameList => KEY_USERNAME_LIST_ACTION,
            FilterCode::BotAdded => KEY_BOT_ADDED,
            FilterCode::UnverifiedBot => KEY_UNVERIFIED_BOT,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tri {
    Yes,
    No,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatternOp {
    Contains,
    Exact,
    EndsWith,
    StartsWith,
}

#[derive(Clone, PartialEq, Eq)]
pub struct UsernamePattern {
    pub op: PatternOp,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsErrorKind {
    Invalid,
    OutOfRange,
    TooMany,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsError {
    pub key: &'static str,
    pub kind: SettingsErrorKind,
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "join gate setting {} rejected ({:?})",
            self.key, self.kind
        )
    }
}

impl std::error::Error for SettingsError {}

#[derive(Clone, PartialEq, Eq)]
pub struct JoinGateSettings {
    pub mode: Mode,
    pub actions: [FilterAction; 6],
    pub min_account_days: u32,
    pub username_patterns: Vec<UsernamePattern>,
    pub bot_add_allow: Vec<u64>,
    pub timeout_secs: u64,
}

impl Default for JoinGateSettings {
    fn default() -> Self {
        Self {
            mode: Mode::Off,
            actions: [FilterAction::Off; 6],
            min_account_days: 7,
            username_patterns: Vec::new(),
            bot_add_allow: Vec::new(),
            timeout_secs: 3600,
        }
    }
}

impl fmt::Debug for JoinGateSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JoinGateSettings")
            .field("mode", &self.mode)
            .field("patterns", &self.username_patterns.len())
            .field("allowed_adders", &self.bot_add_allow.len())
            .finish()
    }
}

impl JoinGateSettings {
    /// Reads and validates every key through `lookup`. An unset or blank key takes its
    /// default. The first bad value is returned as an error naming the KEY only.
    pub fn from_lookup<F>(lookup: F) -> Result<Self, SettingsError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let get = |key: &str| lookup(key).filter(|v| !v.trim().is_empty());
        let mut s = Self::default();
        if let Some(raw) = get(KEY_MODE) {
            s.mode = match raw.trim().to_ascii_lowercase().as_str() {
                "live" => Mode::Live,
                "shadow" => Mode::Shadow,
                _ => Mode::Off,
            };
        }
        for code in FilterCode::ALL {
            let key = code.action_key();
            if let Some(raw) = get(key) {
                s.actions[code as usize] = match raw.trim().to_ascii_lowercase().as_str() {
                    "off" => FilterAction::Off,
                    "log" => FilterAction::Log,
                    "pending" => FilterAction::Pending,
                    "timeout" => FilterAction::Timeout,
                    "kick" => FilterAction::Kick,
                    _ => return Err(SettingsError::new(key, SettingsErrorKind::Invalid)),
                };
            }
        }
        if let Some(raw) = get(KEY_MIN_ACCOUNT_DAYS) {
            let n = parse_int(KEY_MIN_ACCOUNT_DAYS, &raw, 1, 365)?;
            s.min_account_days = n as u32;
        }
        if let Some(raw) = get(KEY_TIMEOUT_SECS) {
            s.timeout_secs = parse_int(KEY_TIMEOUT_SECS, &raw, 60, MAX_TIMEOUT_SECS)?;
        }
        if let Some(raw) = get(KEY_USERNAME_PATTERNS) {
            s.username_patterns = parse_patterns(&raw)?;
        }
        if let Some(raw) = get(KEY_BOT_ADD_ALLOW_USER_IDS) {
            s.bot_add_allow = parse_ids(&raw)?;
        }
        Ok(s)
    }

    pub fn action_for(&self, code: FilterCode) -> FilterAction {
        self.actions[code as usize]
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct JoinFacts {
    pub guild: u64,
    pub user: u64,
    pub at: i64,
    pub account_created_at: Option<i64>,
    pub has_avatar: Tri,
    pub username: String,
    pub display_name: String,
    pub is_bot: bool,
    pub bot_verified: Tri,
    pub added_by: Option<u64>,
}

impl fmt::Debug for JoinFacts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JoinFacts")
            .field("username_chars", &self.username.chars().count())
            .field("display_name_chars", &self.display_name.chars().count())
            .field("is_bot", &self.is_bot)
            .field("has_age", &self.account_created_at.is_some())
            .field("has_adder", &self.added_by.is_some())
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Allow,
    Log,
    Pending,
    Timeout { secs: u64 },
    Kick,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub action: Action,
    pub matched: Vec<FilterCode>,
    pub shadow: bool,
}

const MAX_TIMEOUT_SECS: u64 = 2_419_200;
const MAX_PATTERNS: usize = 50;
const MAX_PATTERN_CHARS: usize = 64;
const MAX_ALLOWED_ADDERS: usize = 20;
const SECONDS_PER_DAY: i128 = 86_400;

impl SettingsError {
    fn new(key: &'static str, kind: SettingsErrorKind) -> Self {
        Self { key, kind }
    }
}

/// Parses a plain decimal integer (digits only) and checks `min..=max`.
fn parse_int(key: &'static str, raw: &str, min: u64, max: u64) -> Result<u64, SettingsError> {
    let t = raw.trim();
    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
        return Err(SettingsError::new(key, SettingsErrorKind::Invalid));
    }
    match t.parse::<u64>() {
        Ok(n) if (min..=max).contains(&n) => Ok(n),
        _ => Err(SettingsError::new(key, SettingsErrorKind::OutOfRange)),
    }
}

fn parse_patterns(raw: &str) -> Result<Vec<UsernamePattern>, SettingsError> {
    let key = KEY_USERNAME_PATTERNS;
    let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
    if parts.len() > MAX_PATTERNS {
        return Err(SettingsError::new(key, SettingsErrorKind::TooMany));
    }
    let mut out = Vec::with_capacity(parts.len());
    for part in parts {
        let chars = part.chars().count();
        if chars == 0 {
            return Err(SettingsError::new(key, SettingsErrorKind::Invalid));
        }
        if chars > MAX_PATTERN_CHARS {
            return Err(SettingsError::new(key, SettingsErrorKind::OutOfRange));
        }
        let mut it = part.chars();
        let first = it.next().unwrap_or(' ');
        let (op, body) = match first {
            '=' => (PatternOp::Exact, it.as_str()),
            '$' => (PatternOp::EndsWith, it.as_str()),
            '^' => (PatternOp::StartsWith, it.as_str()),
            _ => (PatternOp::Contains, part),
        };
        let text = normalise(body);
        if text.is_empty() {
            // an empty body would match every name
            return Err(SettingsError::new(key, SettingsErrorKind::Invalid));
        }
        out.push(UsernamePattern { op, text });
    }
    Ok(out)
}

fn parse_ids(raw: &str) -> Result<Vec<u64>, SettingsError> {
    let key = KEY_BOT_ADD_ALLOW_USER_IDS;
    let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
    if parts.len() > MAX_ALLOWED_ADDERS {
        return Err(SettingsError::new(key, SettingsErrorKind::TooMany));
    }
    let mut out = Vec::with_capacity(parts.len());
    for part in parts {
        let ok = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        match part.parse::<u64>() {
            Ok(id) if ok && id != 0 => out.push(id),
            _ => return Err(SettingsError::new(key, SettingsErrorKind::Invalid)),
        }
    }
    Ok(out)
}

/// Characters removed before matching: zero-width and invisible format characters,
/// variation selectors, tag characters, combining marks and control characters.
fn is_dropped(c: char) -> bool {
    c.is_control()
        || matches!(c as u32,
            0x00AD | 0x034F | 0x061C | 0x115F | 0x1160 | 0x17B4 | 0x17B5 | 0x3164 | 0xFEFF
            | 0xFFA0
            | 0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x180B..=0x180F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0xE0000..=0xE007F
            | 0xE0100..=0xE01EF)
}

/// Folds one character to its canonical look-alike, or `None` when it is stripped.
fn fold_char(c: char) -> Option<char> {
    // Full-width ASCII forms fold to plain ASCII (the NFKC part std can do).
    let c = match c as u32 {
        0xFF01..=0xFF5E => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
        _ => c,
    };
    if is_dropped(c) || c.is_whitespace() || matches!(c, '.' | '_' | '-') {
        return None;
    }
    Some(match c {
        '0' => 'o',
        '1' => 'l',
        '3' => 'e',
        '4' => 'a',
        '5' => 's',
        '@' => 'a',
        '$' => 's',
        // Cyrillic letters that look like Latin ones
        '\u{0430}' => 'a',
        '\u{0435}' => 'e',
        '\u{043E}' => 'o',
        '\u{0440}' => 'p',
        '\u{0441}' => 'c',
        '\u{0445}' => 'x',
        '\u{0443}' => 'y',
        '\u{0456}' => 'i',
        other => other,
    })
}

/// Folds a name for matching: lowercase, drop invisible and combining characters, map common
/// look-alikes and strip spaces and `._-`. Total and idempotent.
pub fn normalise(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        let c = match c as u32 {
            0xFF01..=0xFF5E => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            _ => c,
        };
        for lower in c.to_lowercase() {
            if let Some(f) = fold_char(lower) {
                out.push(f);
            }
        }
    }
    out
}

/// Like [`normalise`] but keeps dots, so `.gg/` can be told apart from `gg/`.
fn normalise_keep_dots(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        let c = match c as u32 {
            0xFF01..=0xFF5E => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            _ => c,
        };
        for lower in c.to_lowercase() {
            if lower == '.' {
                out.push('.');
            } else if let Some(f) = fold_char(lower) {
                out.push(f);
            }
        }
    }
    out
}

/// The ad filter also treats `i` and `l` as the same letter, so `d1sc0rd` (which folds to
/// `dlscord`) still equals `discord`.
fn ad_skeleton(s: &str) -> String {
    s.replace('i', "l")
}

fn ad_patterns() -> [String; 4] {
    [
        "discord.gg/",
        "discord.com/invite",
        "discordapp.com/invite",
        "dsc.gg/",
    ]
    .map(|p| ad_skeleton(&normalise(p)))
}

fn has_ad(name: &str) -> bool {
    let folded = ad_skeleton(&normalise(name));
    if ad_patterns().iter().any(|p| folded.contains(p.as_str())) {
        return true;
    }
    // `.gg/` followed by two or more alphanumerics, with the dot still required.
    let dotted = normalise_keep_dots(name);
    let mut rest = dotted.as_str();
    while let Some(pos) = rest.find(".gg/") {
        let after = &rest[pos + 4..];
        if after
            .chars()
            .take(2)
            .filter(|c| c.is_alphanumeric())
            .count()
            == 2
        {
            return true;
        }
        rest = &rest[pos + 1..];
    }
    false
}

fn pattern_matches(p: &UsernamePattern, text: &str) -> bool {
    match p.op {
        PatternOp::Contains => text.contains(p.text.as_str()),
        PatternOp::Exact => text == p.text,
        PatternOp::EndsWith => text.ends_with(p.text.as_str()),
        PatternOp::StartsWith => text.starts_with(p.text.as_str()),
    }
}

fn is_young(settings: &JoinGateSettings, facts: &JoinFacts) -> bool {
    match facts.account_created_at {
        None => true,
        Some(created) => {
            let age = i128::from(facts.at) - i128::from(created);
            age < i128::from(settings.min_account_days) * SECONDS_PER_DAY
        }
    }
}

fn triggers(code: FilterCode, settings: &JoinGateSettings, facts: &JoinFacts) -> bool {
    match code {
        FilterCode::NoAvatar => !facts.is_bot && facts.has_avatar == Tri::No,
        FilterCode::YoungAccount => !facts.is_bot && is_young(settings, facts),
        FilterCode::AdName => {
            !facts.is_bot && (has_ad(&facts.username) || has_ad(&facts.display_name))
        }
        FilterCode::UsernameList => {
            if facts.is_bot || settings.username_patterns.is_empty() {
                return false;
            }
            let names = [normalise(&facts.username), normalise(&facts.display_name)];
            settings
                .username_patterns
                .iter()
                .any(|p| names.iter().any(|n| pattern_matches(p, n)))
        }
        FilterCode::BotAdded => {
            facts.is_bot
                && !facts
                    .added_by
                    .is_some_and(|id| settings.bot_add_allow.contains(&id))
        }
        FilterCode::UnverifiedBot => facts.is_bot && facts.bot_verified == Tri::No,
    }
}

/// Decides what the join gate would do for one joining account or added bot. Pure and total.
pub fn decide(settings: &JoinGateSettings, facts: &JoinFacts) -> Decision {
    if settings.mode == Mode::Off {
        return Decision {
            action: Action::Allow,
            matched: Vec::new(),
            shadow: false,
        };
    }
    let mut matched = Vec::new();
    let mut worst = FilterAction::Off;
    for code in FilterCode::ALL {
        let configured = settings.action_for(code);
        if configured != FilterAction::Off && triggers(code, settings, facts) {
            matched.push(code);
            worst = worst.max(configured);
        }
    }
    let action = match worst {
        FilterAction::Off => Action::Allow,
        FilterAction::Log => Action::Log,
        FilterAction::Pending => Action::Pending,
        FilterAction::Timeout => Action::Timeout {
            secs: settings.timeout_secs,
        },
        FilterAction::Kick => Action::Kick,
    };
    Decision {
        action,
        matched,
        shadow: settings.mode == Mode::Shadow,
    }
}

// ---------------------------------------------------------------------------
// Shadow observation outcome
// ---------------------------------------------------------------------------

/// The one outcome of observing a join; never carries an id, a name or content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observation {
    /// The live policy would log the join.
    WouldLog,
    /// The live policy would hold the account in the pending state.
    WouldPending,
    /// The live policy would time the account out.
    WouldTimeout,
    /// The live policy would kick the account.
    WouldKick,
    /// No acting filter matched, so the live policy allows the join.
    SkipAllowed,
    /// A fact an acting filter needs is unknown, so nothing was decided (fail closed).
    RefuseFactsUnknown,
}

impl Observation {
    /// Every outcome, in report order.
    pub const ALL: [Observation; 6] = [
        Observation::WouldLog,
        Observation::WouldPending,
        Observation::WouldTimeout,
        Observation::WouldKick,
        Observation::SkipAllowed,
        Observation::RefuseFactsUnknown,
    ];

    /// Stable machine-readable reason code for the shadow report.
    pub fn code(self) -> &'static str {
        match self {
            Observation::WouldLog => "would_log",
            Observation::WouldPending => "would_pending",
            Observation::WouldTimeout => "would_timeout",
            Observation::WouldKick => "would_kick",
            Observation::SkipAllowed => "skip:allowed",
            Observation::RefuseFactsUnknown => "refuse:facts_unknown",
        }
    }
}

/// True when an acting filter needs a fact this join does not carry.
///
/// Only the filters that can fire for this account are consulted: the four human filters
/// need `has_avatar` and `account_created_at`, the two bot filters need `added_by` and
/// `bot_verified`. The name filters read plain strings, which have no unknown state.
fn needs_unknown_fact(settings: &JoinGateSettings, facts: &JoinFacts) -> bool {
    if settings.mode == Mode::Off {
        // `decide` consults no filter while the gate is off, so no fact is needed.
        return false;
    }
    let acting = |code: FilterCode| settings.action_for(code) != FilterAction::Off;
    if facts.is_bot {
        (acting(FilterCode::BotAdded) && facts.added_by.is_none())
            || (acting(FilterCode::UnverifiedBot) && facts.bot_verified == Tri::Unknown)
    } else {
        (acting(FilterCode::NoAvatar) && facts.has_avatar == Tri::Unknown)
            || (acting(FilterCode::YoungAccount) && facts.account_created_at.is_none())
    }
}

/// Observes one join and returns exactly one [`Observation`].
///
/// Reuses [`decide`], so the filters, the severity merge and the allow case are not
/// restated. A fact that an acting filter needs and that is unknown is a refusal and never
/// a proposed action, so it outranks a match on the known facts. The outcome carries no
/// id, name or configured value, not even the timeout length.
pub fn observe_join(settings: &JoinGateSettings, facts: &JoinFacts) -> Observation {
    if needs_unknown_fact(settings, facts) {
        return Observation::RefuseFactsUnknown;
    }
    match decide(settings, facts).action {
        Action::Allow => Observation::SkipAllowed,
        Action::Log => Observation::WouldLog,
        Action::Pending => Observation::WouldPending,
        Action::Timeout { .. } => Observation::WouldTimeout,
        Action::Kick => Observation::WouldKick,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;
    const DAY: i64 = 86_400;

    fn settings(pairs: &[(&str, &str)]) -> Result<JoinGateSettings, SettingsError> {
        JoinGateSettings::from_lookup(|k| {
            pairs
                .iter()
                .find(|(pk, _)| *pk == k)
                .map(|(_, v)| (*v).to_string())
        })
    }

    fn live(pairs: &[(&str, &str)]) -> JoinGateSettings {
        let mut all = vec![(KEY_MODE, "live")];
        all.extend_from_slice(pairs);
        settings(&all).expect("valid settings")
    }

    fn human() -> JoinFacts {
        JoinFacts {
            guild: 1001,
            user: 2002,
            at: NOW,
            account_created_at: Some(NOW - 400 * DAY),
            has_avatar: Tri::Yes,
            username: "alice".into(),
            display_name: "Alice".into(),
            is_bot: false,
            bot_verified: Tri::Unknown,
            added_by: None,
        }
    }

    fn bot() -> JoinFacts {
        JoinFacts {
            is_bot: true,
            bot_verified: Tri::Yes,
            added_by: Some(777),
            username: "helper".into(),
            ..human()
        }
    }

    fn err(pairs: &[(&str, &str)]) -> SettingsError {
        settings(pairs).expect_err("must be rejected")
    }

    #[test]
    fn defaults_are_off_and_literal() {
        let s = settings(&[]).unwrap();
        assert_eq!(s.mode, Mode::Off);
        assert!(FilterCode::ALL
            .iter()
            .all(|c| s.action_for(*c) == FilterAction::Off));
        assert_eq!(s.min_account_days, 7);
        assert_eq!(s.timeout_secs, 3600);
        assert!(s.username_patterns.is_empty());
        assert!(s.bot_add_allow.is_empty());
    }

    #[test]
    fn mode_parsing_unrecognised_is_off() {
        assert_eq!(settings(&[(KEY_MODE, "live")]).unwrap().mode, Mode::Live);
        assert_eq!(
            settings(&[(KEY_MODE, " SHADOW ")]).unwrap().mode,
            Mode::Shadow
        );
        assert_eq!(settings(&[(KEY_MODE, "off")]).unwrap().mode, Mode::Off);
        assert_eq!(settings(&[(KEY_MODE, "banana")]).unwrap().mode, Mode::Off);
        assert_eq!(settings(&[(KEY_MODE, "")]).unwrap().mode, Mode::Off);
    }

    #[test]
    fn filter_action_values_and_bad_value_names_key_only() {
        let keys = [
            (KEY_NO_AVATAR, FilterCode::NoAvatar),
            (KEY_YOUNG_ACCOUNT, FilterCode::YoungAccount),
            (KEY_AD_NAME, FilterCode::AdName),
            (KEY_USERNAME_LIST_ACTION, FilterCode::UsernameList),
            (KEY_BOT_ADDED, FilterCode::BotAdded),
            (KEY_UNVERIFIED_BOT, FilterCode::UnverifiedBot),
        ];
        for (key, code) in keys {
            for (v, want) in [
                ("off", FilterAction::Off),
                ("log", FilterAction::Log),
                ("pending", FilterAction::Pending),
                (" Timeout ", FilterAction::Timeout),
                ("KICK", FilterAction::Kick),
            ] {
                assert_eq!(
                    settings(&[(key, v)]).unwrap().action_for(code),
                    want,
                    "{key}={v}"
                );
            }
            for bad in ["ban", "banana", "kick,log"] {
                let e = err(&[(key, bad)]);
                assert_eq!(e.key, key);
                assert_eq!(e.kind, SettingsErrorKind::Invalid);
                let shown = format!("{e} {e:?}");
                assert!(!shown.contains(bad), "value leaked: {shown}");
            }
        }
    }

    #[test]
    fn min_days_bounds() {
        let days = |v: &str| settings(&[(KEY_MIN_ACCOUNT_DAYS, v)]);
        assert_eq!(days("1").unwrap().min_account_days, 1);
        assert_eq!(days("365").unwrap().min_account_days, 365);
        for bad in ["0", "366", "-1", "x", "7.5"] {
            assert_eq!(
                err(&[(KEY_MIN_ACCOUNT_DAYS, bad)]).key,
                KEY_MIN_ACCOUNT_DAYS
            );
        }
        assert_eq!(
            err(&[(KEY_MIN_ACCOUNT_DAYS, "366")]).kind,
            SettingsErrorKind::OutOfRange
        );
        assert_eq!(
            err(&[(KEY_MIN_ACCOUNT_DAYS, "0")]).kind,
            SettingsErrorKind::OutOfRange
        );
        assert_eq!(
            err(&[(KEY_MIN_ACCOUNT_DAYS, "x")]).kind,
            SettingsErrorKind::Invalid
        );
    }

    #[test]
    fn timeout_secs_bounds() {
        let t = |v: &str| settings(&[(KEY_TIMEOUT_SECS, v)]);
        assert_eq!(t("60").unwrap().timeout_secs, 60);
        assert_eq!(t("2419200").unwrap().timeout_secs, 2_419_200);
        for bad in ["59", "2419201", "0", "-5", "abc"] {
            assert_eq!(err(&[(KEY_TIMEOUT_SECS, bad)]).key, KEY_TIMEOUT_SECS);
        }
    }

    #[test]
    fn username_list_parsing_and_limits() {
        let s = settings(&[(KEY_USERNAME_PATTERNS, "=Exact, $End ,^Start,plain")]).unwrap();
        let ops: Vec<PatternOp> = s.username_patterns.iter().map(|p| p.op).collect();
        assert_eq!(
            ops,
            [
                PatternOp::Exact,
                PatternOp::EndsWith,
                PatternOp::StartsWith,
                PatternOp::Contains
            ]
        );
        assert_eq!(s.username_patterns[0].text, "exact");
        let fifty = (0..50)
            .map(|i| format!("p{i}"))
            .collect::<Vec<_>>()
            .join(",");
        assert_eq!(
            settings(&[(KEY_USERNAME_PATTERNS, &fifty)])
                .unwrap()
                .username_patterns
                .len(),
            50
        );
        let fifty_one = format!("{fifty},extra");
        let e = err(&[(KEY_USERNAME_PATTERNS, &fifty_one)]);
        assert_eq!(
            (e.key, e.kind),
            (KEY_USERNAME_PATTERNS, SettingsErrorKind::TooMany)
        );
        let long64 = "a".repeat(64);
        assert!(settings(&[(KEY_USERNAME_PATTERNS, &long64)]).is_ok());
        let long65 = "a".repeat(65);
        assert_eq!(
            err(&[(KEY_USERNAME_PATTERNS, &long65)]).kind,
            SettingsErrorKind::OutOfRange
        );
        for bad in [
            "good,,bad",
            "good,",
            ",good",
            "=",
            "^",
            "good, $",
            "...",
            "good, ._-",
        ] {
            assert_eq!(
                err(&[(KEY_USERNAME_PATTERNS, bad)]).key,
                KEY_USERNAME_PATTERNS
            );
        }
    }

    #[test]
    fn allow_list_parsing_and_limits() {
        let s = settings(&[(KEY_BOT_ADD_ALLOW_USER_IDS, "11, 22,33")]).unwrap();
        assert_eq!(s.bot_add_allow, vec![11, 22, 33]);
        let twenty = (1..=20)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        assert_eq!(
            settings(&[(KEY_BOT_ADD_ALLOW_USER_IDS, &twenty)])
                .unwrap()
                .bot_add_allow
                .len(),
            20
        );
        let over = format!("{twenty},21");
        assert_eq!(
            err(&[(KEY_BOT_ADD_ALLOW_USER_IDS, &over)]).kind,
            SettingsErrorKind::TooMany
        );
        for bad in [
            "11,abc",
            "11,,22",
            "0",
            "-4",
            "11,",
            "99999999999999999999999",
        ] {
            let e = err(&[(KEY_BOT_ADD_ALLOW_USER_IDS, bad)]);
            assert_eq!(
                (e.key, e.kind),
                (KEY_BOT_ADD_ALLOW_USER_IDS, SettingsErrorKind::Invalid),
                "{bad}"
            );
        }
    }

    #[test]
    fn normalisation_table() {
        let table: [(&str, &str); 13] = [
            ("", ""),
            ("Alice", "alice"),
            ("d1sc0rd . gg / x", "dlscordgg/x"),
            ("ＡＢＣ１", "abcl"),
            ("Ad\u{200B}m\u{200D}in", "admin"),
            ("e\u{0301}", "e"),
            ("a.b_c-d e\tf", "abcdef"),
            ("$h4d0w", "shadow"),
            ("@dm1n", "admln"),
            ("3v1l", "evll"),
            ("5ky", "sky"),
            ("\u{0430}dmin", "admin"),
            ("\u{FEFF}x\u{202E}y", "xy"),
        ];
        for (input, want) in table {
            assert_eq!(normalise(input), want, "input {input:?}");
        }
        assert_eq!(normalise("ÀB"), "àb");
    }

    #[test]
    fn ad_name_patterns() {
        let s = live(&[(KEY_AD_NAME, "kick")]);
        let hits = [
            "join discord.gg/abc",
            "discord.gg/",
            "d1sc0rd . gg /",
            "D1SC0RDAPP.com/1nvite/zz",
            "Discord.com/invite/zz",
            "discordapp.com/invite/zz",
            "dsc.gg/cool",
            "DISCORD . GG / aB",
            "free nitro .gg/ab",
            "d\u{200B}iscord\u{FF0E}gg/ab",
        ];
        for name in hits {
            let mut f = human();
            f.username = name.into();
            assert_eq!(decide(&s, &f).action, Action::Kick, "{name:?}");
            let mut g = human();
            g.display_name = name.into();
            assert_eq!(decide(&s, &g).action, Action::Kick, "display {name:?}");
        }
        let misses = [
            "discord",
            "discord.gg",
            ".gg/a",
            "gg",
            "my discord server",
            "http://example.com/x",
        ];
        for name in misses {
            let mut f = human();
            f.username = name.into();
            assert_eq!(decide(&s, &f).action, Action::Allow, "{name:?}");
        }
    }

    #[test]
    fn username_operators() {
        let s = live(&[
            (KEY_USERNAME_LIST_ACTION, "timeout"),
            (KEY_USERNAME_PATTERNS, "=exactname,$suffix,^prefix,inside"),
        ]);
        let t = Action::Timeout { secs: 3600 };
        let cases = [
            ("ExactName", t),
            ("exactname1", Action::Allow),
            ("xexactname", Action::Allow),
            ("my_suffix", t),
            ("suffixes", Action::Allow),
            ("Prefix_guy", t),
            ("aprefix", Action::Allow),
            ("a-INSIDE-b", t),
            ("ins1de", Action::Allow),
            ("1nside", Action::Allow),
            ("", Action::Allow),
            ("p.r.e.f.i.x", t),
            ("1n51de", Action::Allow),
            ("ExAcTn4Me", t),
            ("xexactn4me", Action::Allow),
        ];
        for (name, want) in cases {
            let mut f = human();
            f.username = name.into();
            f.display_name = String::new();
            assert_eq!(decide(&s, &f).action, want, "{name:?}");
        }
        // the display name counts too
        let mut f = human();
        f.display_name = "INSIDE".into();
        assert_eq!(decide(&s, &f).action, t);
    }

    #[test]
    fn username_filter_with_empty_list_never_matches() {
        let s = live(&[(KEY_USERNAME_LIST_ACTION, "kick")]);
        let mut f = human();
        f.username = "anything".into();
        assert_eq!(decide(&s, &f).action, Action::Allow);
    }

    fn trigger_table() -> Vec<(&'static str, FilterCode, JoinFacts, JoinFacts)> {
        let mut no_avatar = human();
        no_avatar.has_avatar = Tri::No;
        let mut young = human();
        young.account_created_at = Some(NOW - DAY);
        let mut ad = human();
        ad.username = "join discord.gg/abc".into();
        let mut listed = human();
        listed.username = "xbadwordx".into();
        let mut added = bot();
        added.added_by = Some(999);
        let mut unverified = bot();
        unverified.bot_verified = Tri::No;
        vec![
            (KEY_NO_AVATAR, FilterCode::NoAvatar, no_avatar, human()),
            (KEY_YOUNG_ACCOUNT, FilterCode::YoungAccount, young, human()),
            (KEY_AD_NAME, FilterCode::AdName, ad, human()),
            (
                KEY_USERNAME_LIST_ACTION,
                FilterCode::UsernameList,
                listed,
                human(),
            ),
            (KEY_BOT_ADDED, FilterCode::BotAdded, added, bot()),
            (
                KEY_UNVERIFIED_BOT,
                FilterCode::UnverifiedBot,
                unverified,
                bot(),
            ),
        ]
    }

    #[test]
    fn each_filter_times_each_action() {
        let extra = [
            (KEY_USERNAME_PATTERNS, "badword"),
            (KEY_BOT_ADD_ALLOW_USER_IDS, "777"),
        ];
        for (key, code, hit, miss) in trigger_table() {
            for (val, want) in [
                ("log", Action::Log),
                ("pending", Action::Pending),
                ("timeout", Action::Timeout { secs: 3600 }),
                ("kick", Action::Kick),
            ] {
                let mut pairs = vec![(key, val)];
                pairs.extend_from_slice(&extra);
                let s = live(&pairs);
                let d = decide(&s, &hit);
                assert_eq!(d.action, want, "{key}={val} hit");
                assert_eq!(d.matched, vec![code], "{key}={val} hit codes");
                assert!(!d.shadow);
                let d = decide(&s, &miss);
                assert_eq!(d.action, Action::Allow, "{key}={val} miss");
                assert!(d.matched.is_empty());
            }
            // configured off: the triggering facts do nothing
            let mut pairs = vec![(key, "off")];
            pairs.extend_from_slice(&extra);
            let d = decide(&live(&pairs), &hit);
            assert_eq!((d.action, d.matched.len()), (Action::Allow, 0), "{key} off");
        }
    }

    #[test]
    fn timeout_uses_configured_secs() {
        let s = live(&[(KEY_NO_AVATAR, "timeout"), (KEY_TIMEOUT_SECS, "600")]);
        let mut f = human();
        f.has_avatar = Tri::No;
        assert_eq!(decide(&s, &f).action, Action::Timeout { secs: 600 });
    }

    #[test]
    fn severity_merge_most_severe_wins_and_order_is_fixed() {
        let mut f = human();
        f.has_avatar = Tri::No;
        f.account_created_at = Some(NOW - DAY);
        f.username = "discord.gg/abc".into();
        let all = vec![
            FilterCode::NoAvatar,
            FilterCode::YoungAccount,
            FilterCode::AdName,
        ];
        let t = Action::Timeout { secs: 3600 };
        let cases: [([&str; 3], Action, Vec<FilterCode>); 8] = [
            (["log", "pending", "kick"], Action::Kick, all.clone()),
            (["kick", "timeout", "pending"], Action::Kick, all.clone()),
            (["log", "timeout", "pending"], t, all.clone()),
            (["timeout", "pending", "log"], t, all.clone()),
            (["pending", "log", "log"], Action::Pending, all.clone()),
            (["log", "log", "pending"], Action::Pending, all.clone()),
            (["log", "log", "log"], Action::Log, all.clone()),
            (
                ["off", "pending", "off"],
                Action::Pending,
                vec![FilterCode::YoungAccount],
            ),
        ];
        for (acts, want, codes) in cases {
            let s = live(&[
                (KEY_NO_AVATAR, acts[0]),
                (KEY_YOUNG_ACCOUNT, acts[1]),
                (KEY_AD_NAME, acts[2]),
            ]);
            let d = decide(&s, &f);
            assert_eq!(d.action, want, "{acts:?}");
            assert_eq!(d.matched, codes, "{acts:?}");
        }
        // a matched filter is listed once even when username and display name both hit
        let mut g = human();
        g.username = "discord.gg/abc".into();
        g.display_name = "discord.gg/abc".into();
        let d = decide(&live(&[(KEY_AD_NAME, "log")]), &g);
        assert_eq!(d.matched, vec![FilterCode::AdName]);
    }

    #[test]
    fn bots_and_humans_use_separate_filters() {
        let all = [
            (KEY_NO_AVATAR, "kick"),
            (KEY_YOUNG_ACCOUNT, "kick"),
            (KEY_AD_NAME, "kick"),
            (KEY_USERNAME_LIST_ACTION, "kick"),
            (KEY_USERNAME_PATTERNS, "helper"),
        ];
        let s = live(&all);
        let mut b = bot();
        b.has_avatar = Tri::No;
        b.account_created_at = None;
        b.username = "helper discord.gg/abc".into();
        assert_eq!(
            decide(&s, &b),
            Decision {
                action: Action::Allow,
                matched: vec![],
                shadow: false
            }
        );

        let s = live(&[(KEY_BOT_ADDED, "kick"), (KEY_UNVERIFIED_BOT, "kick")]);
        let mut h = human();
        h.bot_verified = Tri::No;
        h.added_by = Some(999);
        assert_eq!(decide(&s, &h).action, Action::Allow);
        assert!(decide(&s, &h).matched.is_empty());
    }

    #[test]
    fn bot_added_allow_list() {
        let s = live(&[
            (KEY_BOT_ADDED, "pending"),
            (KEY_BOT_ADD_ALLOW_USER_IDS, "777,888"),
        ]);
        for (adder, want) in [
            (Some(777), Action::Allow),
            (Some(888), Action::Allow),
            (Some(999), Action::Pending),
            (None, Action::Pending),
        ] {
            let mut b = bot();
            b.added_by = adder;
            assert_eq!(decide(&s, &b).action, want, "{adder:?}");
        }
        let s = live(&[(KEY_BOT_ADDED, "pending")]);
        assert_eq!(decide(&s, &bot()).action, Action::Pending);
    }

    #[test]
    fn unknown_lookups_never_act() {
        let s = live(&[(KEY_NO_AVATAR, "kick"), (KEY_UNVERIFIED_BOT, "kick")]);
        let mut h = human();
        h.has_avatar = Tri::Unknown;
        assert_eq!(decide(&s, &h).action, Action::Allow);
        let mut b = bot();
        b.bot_verified = Tri::Unknown;
        assert_eq!(decide(&s, &b).action, Action::Allow);
        b.bot_verified = Tri::No;
        assert_eq!(decide(&s, &b).action, Action::Kick);
        h.has_avatar = Tri::No;
        assert_eq!(decide(&s, &h).action, Action::Kick);
    }

    #[test]
    fn young_account_boundary_future_missing_and_extremes() {
        let s = live(&[(KEY_YOUNG_ACCOUNT, "kick"), (KEY_MIN_ACCOUNT_DAYS, "7")]);
        let at = |created: Option<i64>| {
            let mut f = human();
            f.account_created_at = created;
            decide(&s, &f).action
        };
        assert_eq!(at(Some(NOW - 7 * DAY)), Action::Allow);
        assert_eq!(at(Some(NOW - 7 * DAY - 1)), Action::Allow);
        assert_eq!(at(Some(NOW - 7 * DAY + 1)), Action::Kick);
        assert_eq!(at(Some(NOW - 6 * DAY)), Action::Kick);
        assert_eq!(at(Some(NOW)), Action::Kick);
        assert_eq!(at(Some(NOW + 1)), Action::Kick);
        assert_eq!(at(None), Action::Kick);
        assert_eq!(at(Some(i64::MAX)), Action::Kick);
        assert_eq!(at(Some(i64::MIN)), Action::Allow);
        let mut f = human();
        f.at = i64::MIN;
        f.account_created_at = Some(i64::MAX);
        assert_eq!(decide(&s, &f).action, Action::Kick);
        f.at = i64::MAX;
        f.account_created_at = Some(i64::MIN);
        assert_eq!(decide(&s, &f).action, Action::Allow);
        // the threshold follows the setting
        let s1 = live(&[(KEY_YOUNG_ACCOUNT, "kick"), (KEY_MIN_ACCOUNT_DAYS, "1")]);
        let mut f = human();
        f.account_created_at = Some(NOW - DAY);
        assert_eq!(decide(&s1, &f).action, Action::Allow);
        f.account_created_at = Some(NOW - DAY + 1);
        assert_eq!(decide(&s1, &f).action, Action::Kick);
        let s365 = live(&[(KEY_YOUNG_ACCOUNT, "kick"), (KEY_MIN_ACCOUNT_DAYS, "365")]);
        f.account_created_at = Some(NOW - 364 * DAY);
        assert_eq!(decide(&s365, &f).action, Action::Kick);
        f.account_created_at = Some(NOW - 365 * DAY);
        assert_eq!(decide(&s365, &f).action, Action::Allow);
    }

    #[test]
    fn shadow_equals_live_with_flag_and_off_is_inert() {
        let pairs = [
            (KEY_NO_AVATAR, "log"),
            (KEY_YOUNG_ACCOUNT, "timeout"),
            (KEY_AD_NAME, "pending"),
        ];
        let mut f = human();
        f.has_avatar = Tri::No;
        f.account_created_at = None;
        let live_d = decide(&live(&pairs), &f);
        let mut p = vec![(KEY_MODE, "shadow")];
        p.extend_from_slice(&pairs);
        let shadow_d = decide(&settings(&p).unwrap(), &f);
        assert_eq!(live_d.action, Action::Timeout { secs: 3600 });
        assert!(!live_d.shadow);
        assert!(shadow_d.shadow);
        assert_eq!(shadow_d.action, live_d.action);
        assert_eq!(shadow_d.matched, live_d.matched);
        // shadow with nothing matching is still flagged shadow and allows
        let d = decide(&settings(&p).unwrap(), &human());
        assert_eq!(
            (d.action, d.matched.len(), d.shadow),
            (Action::Allow, 0, true)
        );
        // off is inert whatever the filters say
        let mut p = vec![(KEY_MODE, "off")];
        p.extend_from_slice(&pairs);
        let d = decide(&settings(&p).unwrap(), &f);
        assert_eq!(
            d,
            Decision {
                action: Action::Allow,
                matched: vec![],
                shadow: false
            }
        );
    }

    #[test]
    fn action_enum_is_exhaustive_and_has_no_ban() {
        fn label(a: Action) -> &'static str {
            match a {
                Action::Allow => "allow",
                Action::Log => "log",
                Action::Pending => "pending",
                Action::Timeout { .. } => "timeout",
                Action::Kick => "kick",
            }
        }
        assert_eq!(label(Action::Kick), "kick");
        assert_eq!(label(Action::Timeout { secs: 1 }), "timeout");
        assert_eq!(label(Action::Allow), "allow");
        assert!(settings(&[(KEY_NO_AVATAR, "ban")]).is_err());
    }

    #[test]
    fn filter_codes_are_stable_literals() {
        let codes: Vec<&str> = FilterCode::ALL.iter().map(|c| c.code()).collect();
        assert_eq!(
            codes,
            [
                "JG_NO_AVATAR",
                "JG_YOUNG_ACCOUNT",
                "JG_AD_NAME",
                "JG_USERNAME_LIST",
                "JG_BOT_ADDED",
                "JG_UNVERIFIED_BOT"
            ]
        );
    }

    #[test]
    fn debug_prints_counts_only() {
        let mut f = human();
        f.guild = 424_242_424;
        f.user = 515_151_515;
        f.added_by = Some(636_363_636);
        f.username = "SentinelUserName".into();
        f.display_name = "SentinelDisplay".into();
        let shown = format!("{f:?}");
        for secret in [
            "424242424",
            "515151515",
            "636363636",
            "Sentinel",
            "sentinel",
        ] {
            assert!(!shown.contains(secret), "leaked {secret}: {shown}");
        }
        assert!(shown.contains("16"), "{shown}");
        let s = live(&[
            (KEY_USERNAME_PATTERNS, "sentinelpattern"),
            (KEY_BOT_ADD_ALLOW_USER_IDS, "737373737"),
        ]);
        let shown = format!("{s:?}");
        assert!(
            !shown.contains("sentinel") && !shown.contains("737373737"),
            "{shown}"
        );
        assert!(shown.contains("patterns: 1"), "{shown}");
    }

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
    fn extreme_inputs_do_not_panic() {
        let s = live(&[
            (KEY_NO_AVATAR, "kick"),
            (KEY_AD_NAME, "kick"),
            (KEY_USERNAME_LIST_ACTION, "kick"),
            (KEY_USERNAME_PATTERNS, "=a,$b,^c,d"),
            (KEY_BOT_ADDED, "kick"),
        ]);
        for name in [
            String::new(),
            "x".repeat(10_000),
            "\u{200B}".repeat(10_000),
            "é".repeat(10_000),
        ] {
            let mut f = human();
            f.username = name.clone();
            f.display_name = name;
            let _ = decide(&s, &f);
        }
        let mut f = human();
        f.at = i64::MIN;
        f.account_created_at = Some(i64::MAX);
        let _ = decide(&s, &f);
        // a 10k-char ad name still matches
        let mut f = human();
        f.username = format!("{}discord.gg/ab", "x".repeat(10_000));
        assert_eq!(decide(&s, &f).action, Action::Kick);
    }

    #[test]
    fn seeded_fuzz_never_panics_and_normalisation_is_idempotent() {
        let s = live(&[
            (KEY_NO_AVATAR, "log"),
            (KEY_AD_NAME, "kick"),
            (KEY_USERNAME_LIST_ACTION, "timeout"),
            (KEY_USERNAME_PATTERNS, "=ab,$cd,^ef,gh"),
        ]);
        let mut rng = Lcg(0x5EED);
        let pool: Vec<char> = "aZ09@$._- /\u{200B}\u{0301}ＡİßΣ\u{0430}\u{FF0E}\u{FEFF}\u{3000}"
            .chars()
            .collect();
        for _ in 0..5_000 {
            let len = (rng.next() % 40) as usize;
            let name: String = (0..len)
                .map(|_| {
                    let r = rng.next();
                    if r.is_multiple_of(3) {
                        char::from_u32((rng.next() % 0x11_0000) as u32).unwrap_or('?')
                    } else {
                        pool[(r as usize) % pool.len()]
                    }
                })
                .collect();
            let n1 = normalise(&name);
            assert_eq!(normalise(&n1), n1, "not idempotent");
            let mut f = human();
            f.username = name.clone();
            f.display_name = name;
            f.has_avatar = Tri::No;
            let d = decide(&s, &f);
            assert!(d.matched.contains(&FilterCode::NoAvatar));
        }
    }

    fn shadow(pairs: &[(&str, &str)]) -> JoinGateSettings {
        let mut all = vec![(KEY_MODE, "shadow")];
        all.extend_from_slice(pairs);
        settings(&all).expect("valid settings")
    }

    #[test]
    fn observation_maps_every_decided_action_and_allows_a_miss() {
        let extra = [
            (KEY_USERNAME_PATTERNS, "badword"),
            (KEY_BOT_ADD_ALLOW_USER_IDS, "777"),
        ];
        for (key, _, hit, miss) in trigger_table() {
            for (val, action, want) in [
                ("log", Action::Log, Observation::WouldLog),
                ("pending", Action::Pending, Observation::WouldPending),
                (
                    "timeout",
                    Action::Timeout { secs: 3600 },
                    Observation::WouldTimeout,
                ),
                ("kick", Action::Kick, Observation::WouldKick),
            ] {
                let mut pairs = vec![(key, val)];
                pairs.extend_from_slice(&extra);
                let s = shadow(&pairs);
                assert_eq!(decide(&s, &hit).action, action, "{key}={val}");
                assert_eq!(observe_join(&s, &hit), want, "{key}={val}");
                assert_eq!(decide(&s, &miss).action, Action::Allow, "{key}={val}");
                assert_eq!(
                    observe_join(&s, &miss),
                    Observation::SkipAllowed,
                    "{key}={val}"
                );
            }
        }
    }

    #[test]
    fn observation_refuses_an_unknown_fact_an_acting_filter_needs() {
        let mut no_avatar = human();
        no_avatar.has_avatar = Tri::Unknown;
        let mut no_age = human();
        no_age.account_created_at = None;
        let mut no_adder = bot();
        no_adder.added_by = None;
        let mut unverified = bot();
        unverified.bot_verified = Tri::Unknown;
        for (key, facts) in [
            (KEY_NO_AVATAR, no_avatar.clone()),
            (KEY_YOUNG_ACCOUNT, no_age.clone()),
            (KEY_BOT_ADDED, no_adder.clone()),
            (KEY_UNVERIFIED_BOT, unverified),
        ] {
            for val in ["log", "pending", "timeout", "kick"] {
                let got = observe_join(&shadow(&[(key, val)]), &facts);
                assert_eq!(got, Observation::RefuseFactsUnknown, "{key}={val}");
                assert_eq!(got.code(), "refuse:facts_unknown");
            }
        }
        // `decide` alone would turn two of these unknown facts into a punishment.
        let young = shadow(&[(KEY_YOUNG_ACCOUNT, "kick")]);
        assert_eq!(decide(&young, &no_age).action, Action::Kick);
        let added = shadow(&[(KEY_BOT_ADDED, "kick")]);
        assert_eq!(decide(&added, &no_adder).action, Action::Kick);
    }

    #[test]
    fn observation_ignores_an_unknown_fact_no_acting_filter_needs() {
        let mut no_age = human();
        no_age.account_created_at = None;
        no_age.has_avatar = Tri::No;
        let young_off = shadow(&[(KEY_NO_AVATAR, "kick"), (KEY_YOUNG_ACCOUNT, "off")]);
        assert_eq!(observe_join(&young_off, &no_age), Observation::WouldKick);

        let mut b = bot();
        b.account_created_at = None;
        b.has_avatar = Tri::Unknown;
        let human_filters = shadow(&[(KEY_NO_AVATAR, "kick"), (KEY_YOUNG_ACCOUNT, "kick")]);
        assert_eq!(observe_join(&human_filters, &b), Observation::SkipAllowed);

        let h = human();
        let bot_filters = shadow(&[(KEY_BOT_ADDED, "kick"), (KEY_UNVERIFIED_BOT, "kick")]);
        assert_eq!(observe_join(&bot_filters, &h), Observation::SkipAllowed);

        let off = settings(&[(KEY_MODE, "off"), (KEY_YOUNG_ACCOUNT, "kick")]).unwrap();
        assert_eq!(observe_join(&off, &no_age), Observation::SkipAllowed);
    }

    #[test]
    fn observation_refusal_outranks_a_known_match() {
        let mut f = human();
        f.has_avatar = Tri::No;
        f.account_created_at = None;
        f.username = "join discord.gg/abc".into();
        let s = shadow(&[
            (KEY_NO_AVATAR, "kick"),
            (KEY_AD_NAME, "log"),
            (KEY_YOUNG_ACCOUNT, "kick"),
        ]);
        assert_eq!(decide(&s, &f).action, Action::Kick);
        assert_eq!(observe_join(&s, &f), Observation::RefuseFactsUnknown);
    }

    #[test]
    fn observation_codes_are_stable_and_carry_no_id_name_or_value() {
        let codes: Vec<&str> = Observation::ALL.iter().map(|o| o.code()).collect();
        assert_eq!(
            codes,
            [
                "would_log",
                "would_pending",
                "would_timeout",
                "would_kick",
                "skip:allowed",
                "refuse:facts_unknown"
            ]
        );
        let mut f = human();
        f.guild = 424_242_424;
        f.user = 515_151_515;
        f.added_by = Some(636_363_636);
        f.username = "SentinelUserName".into();
        f.display_name = "SentinelDisplay".into();
        let s = shadow(&[(KEY_AD_NAME, "kick"), (KEY_TIMEOUT_SECS, "7200")]);
        let mut t = f.clone();
        t.has_avatar = Tri::No;
        let s2 = shadow(&[(KEY_NO_AVATAR, "timeout"), (KEY_TIMEOUT_SECS, "7200")]);
        let got = observe_join(&s, &f);
        let got2 = observe_join(&s2, &t);
        assert_eq!(got2, Observation::WouldTimeout);
        let shown = format!("{got:?} {got2:?} {} {}", got.code(), got2.code());
        for secret in [
            "424242424",
            "515151515",
            "636363636",
            "Sentinel",
            "sentinel",
            "7200",
        ] {
            assert!(!shown.contains(secret), "leaked {secret}: {shown}");
        }
    }
}
