//! Pure lockdown policy: decides locks, expiry and exact restore. Applies nothing.
//!
//! No serenity type, no clock read, no I/O, no randomness: time is an injected `i64` of unix
//! seconds. Every function maps (state, input) to (new state, actions) and is total.
//!
//! Privacy: no id, name or text appears in any `Debug`, `Display` or error. Actions carry
//! channel ids (the runtime needs them) but print as codes and counts only. There is NO ban,
//! kick or timeout action: [`ActionKind`] can only deny sends, restore them, alert or announce.
//!
//! One [`LockdownState`] belongs to one guild; the runtime keeps one per guild.

use std::collections::BTreeMap;
use std::fmt;

use crate::settings::{parse_duration_secs, parse_id_list, parse_mode, Mode, SettingError};

pub const KEY_MODE: &str = "LOCKDOWN_MODE";
pub const KEY_AUTO: &str = "LOCKDOWN_AUTO";
pub const KEY_AUTO_MENTIONS: &str = "LOCKDOWN_AUTO_MENTIONS";
pub const KEY_AUTO_WINDOW_SECS: &str = "LOCKDOWN_AUTO_WINDOW_SECS";
pub const KEY_AUTO_MESSAGES: &str = "LOCKDOWN_AUTO_MESSAGES";
pub const KEY_DURATION_SECS: &str = "LOCKDOWN_DURATION_SECS";
pub const KEY_AUTO_SCOPE: &str = "LOCKDOWN_AUTO_SCOPE";
pub const KEY_EXEMPT_ROLE_IDS: &str = "LOCKDOWN_EXEMPT_ROLE_IDS";
pub const KEY_MAX_CHANNELS: &str = "LOCKDOWN_MAX_CHANNELS";

pub const DEFAULT_AUTO_MENTIONS: u32 = 10;
pub const DEFAULT_AUTO_WINDOW_SECS: u32 = 10;
pub const DEFAULT_AUTO_MESSAGES: u32 = 2;
pub const DEFAULT_DURATION_SECS: u32 = 900;
pub const DEFAULT_MAX_CHANNELS: u32 = 50;
pub const MAX_EXEMPT_ROLE_IDS: usize = 20;

/// Largest window the settings allow; hit records older than this are always dropped.
pub const MAX_WINDOW_SECS: i64 = 300;
/// Longest any lock can last, in seconds; a later `until` is clamped to this.
pub const MAX_LOCK_SECS: i64 = 86_400;
/// Hard bound on locked channels whatever the setting says.
pub const HARD_MAX_CHANNELS: usize = 500;
/// Bound on tracked (channel, author) windows.
pub const MAX_TRACKED_WINDOWS: usize = 1_024;

// ---------------------------------------------------------------------------
// Settings.
// ---------------------------------------------------------------------------

/// What auto-lockdown does on a mention flood.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoMode {
    Off,
    /// Only alert staff.
    Log,
    /// Lock.
    Lock,
}

/// How far an auto lock reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoScope {
    Channel,
    Guild,
}

/// Validated settings. Build with [`LockdownSettings::parse`].
#[derive(Clone, PartialEq, Eq)]
pub struct LockdownSettings {
    pub mode: Mode,
    pub auto: AutoMode,
    pub auto_mentions: u32,
    pub auto_window_secs: u32,
    pub auto_messages: u32,
    pub duration_secs: u32,
    pub scope: AutoScope,
    pub exempt_role_ids: Vec<u64>,
    pub max_channels: u32,
}

impl fmt::Debug for LockdownSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "LockdownSettings {{ mode: {:?}, auto: {:?}, scope: {:?}, exempt_roles: {} }}",
            self.mode,
            self.auto,
            self.scope,
            self.exempt_role_ids.len()
        )
    }
}

fn bounded(
    lookup: &impl Fn(&str) -> Option<String>,
    key: &str,
    min: u32,
    max: u32,
    default: u32,
) -> Result<u32, SettingError> {
    match lookup(key) {
        None => Ok(default),
        Some(raw) => {
            parse_duration_secs(key, Some(&raw), u64::from(min), u64::from(max)).map(|v| v as u32)
        }
    }
}

impl LockdownSettings {
    /// Parses through a lookup closure. Unset keys take defaults; a bad value fails the whole
    /// parse and names the KEY only. Unknown mode or auto tokens read as off.
    pub fn parse(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, SettingError> {
        let mode = parse_mode(KEY_MODE, lookup(KEY_MODE).as_deref())?;
        let auto = match lookup(KEY_AUTO) {
            Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
                "log" => AutoMode::Log,
                "lock" => AutoMode::Lock,
                _ => AutoMode::Off,
            },
            None => AutoMode::Off,
        };
        let scope = match lookup(KEY_AUTO_SCOPE) {
            None => AutoScope::Channel,
            Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
                "channel" => AutoScope::Channel,
                "guild" => AutoScope::Guild,
                _ => return Err(SettingError::InvalidValue(KEY_AUTO_SCOPE.to_string())),
            },
        };
        let exempt_role_ids =
            parse_id_list(KEY_EXEMPT_ROLE_IDS, lookup(KEY_EXEMPT_ROLE_IDS).as_deref())?;
        if exempt_role_ids.len() > MAX_EXEMPT_ROLE_IDS {
            return Err(SettingError::OutOfRange(KEY_EXEMPT_ROLE_IDS.to_string()));
        }
        Ok(Self {
            mode,
            auto,
            auto_mentions: bounded(&lookup, KEY_AUTO_MENTIONS, 3, 100, DEFAULT_AUTO_MENTIONS)?,
            auto_window_secs: bounded(
                &lookup,
                KEY_AUTO_WINDOW_SECS,
                3,
                300,
                DEFAULT_AUTO_WINDOW_SECS,
            )?,
            auto_messages: bounded(&lookup, KEY_AUTO_MESSAGES, 1, 20, DEFAULT_AUTO_MESSAGES)?,
            duration_secs: bounded(
                &lookup,
                KEY_DURATION_SECS,
                60,
                86_400,
                DEFAULT_DURATION_SECS,
            )?,
            scope,
            exempt_role_ids,
            max_channels: bounded(&lookup, KEY_MAX_CHANNELS, 1, 500, DEFAULT_MAX_CHANNELS)?,
        })
    }

    fn defaults() -> Self {
        Self {
            mode: Mode::Off,
            auto: AutoMode::Off,
            auto_mentions: DEFAULT_AUTO_MENTIONS,
            auto_window_secs: DEFAULT_AUTO_WINDOW_SECS,
            auto_messages: DEFAULT_AUTO_MESSAGES,
            duration_secs: DEFAULT_DURATION_SECS,
            scope: AutoScope::Channel,
            exempt_role_ids: Vec::new(),
            max_channels: DEFAULT_MAX_CHANNELS,
        }
    }
}

// ---------------------------------------------------------------------------
// Inputs.
// ---------------------------------------------------------------------------

/// Three-valued answer; `Unknown` never triggers a lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tri {
    Yes,
    No,
    Unknown,
}

/// The @everyone send-permission overwrite before the lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PriorState {
    Allow,
    Deny,
    Inherit,
    Unknown,
}

/// What a restore sets. There is deliberately no `Unknown` and no widening variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restore {
    Allow,
    Deny,
    Inherit,
}

/// Plain facts about one message.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MessageFacts {
    pub guild: u64,
    pub channel: u64,
    pub author: u64,
    pub at: i64,
    pub distinct_mentions: u32,
    pub mentions_everyone: bool,
    pub author_is_bot: bool,
    pub author_exempt: Tri,
}

impl fmt::Debug for MessageFacts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "MessageFacts {{ mentions: {}, everyone: {}, bot: {}, exempt: {:?} }}",
            self.distinct_mentions, self.mentions_everyone, self.author_is_bot, self.author_exempt
        )
    }
}

/// A channel the runtime may lock with its recorded prior overwrite.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub channel: u64,
    pub prior: PriorState,
}

impl fmt::Debug for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Target {{ prior: {:?} }}", self.prior)
    }
}

/// What a lock plan covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockScope {
    Channel(Target),
    /// Every listed channel (one lock record, still bounded by `max_channels`).
    Guild(Vec<Target>),
}

/// What an unlock plan covers.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum UnlockScope {
    Channel(u64),
    Guild,
}

impl fmt::Debug for UnlockScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Channel(_) => write!(f, "UnlockScope::Channel"),
            Self::Guild => write!(f, "UnlockScope::Guild"),
        }
    }
}

/// Who started a lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockBy {
    Manual,
    Auto,
}

// ---------------------------------------------------------------------------
// State.
// ---------------------------------------------------------------------------

/// One locked channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lock {
    pub start: i64,
    pub until: i64,
    pub by: LockBy,
    pub prior: PriorState,
    pub shadow: bool,
}

/// The optional guild-wide lock record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuildLock {
    pub start: i64,
    pub until: i64,
    pub by: LockBy,
    pub shadow: bool,
}

/// Bounded lockdown state.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct LockdownState {
    clock: Option<i64>,
    locks: BTreeMap<u64, Lock>,
    guild: Option<GuildLock>,
    hits: BTreeMap<(u64, u64), Vec<i64>>,
}

impl fmt::Debug for LockdownState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "LockdownState {{ locks: {}, guild_lock: {}, windows: {} }}",
            self.locks.len(),
            self.guild.is_some(),
            self.hits.len()
        )
    }
}

impl LockdownState {
    pub fn new() -> Self {
        Self::default()
    }

    /// True when nothing is locked and nothing is tracked.
    pub fn is_empty(&self) -> bool {
        self.locks.is_empty() && self.guild.is_none() && self.hits.is_empty()
    }

    pub fn locked_count(&self) -> usize {
        self.locks.len()
    }

    pub fn lock_of(&self, channel: u64) -> Option<&Lock> {
        self.locks.get(&channel)
    }

    pub fn guild_lock(&self) -> Option<&GuildLock> {
        self.guild.as_ref()
    }

    pub fn tracked_windows(&self) -> usize {
        self.hits.len()
    }

    pub fn locked_channels(&self) -> Vec<u64> {
        self.locks.keys().copied().collect()
    }
}

// ---------------------------------------------------------------------------
// Actions.
// ---------------------------------------------------------------------------

/// What the runtime should do. No ban, kick or timeout exists here, by construction.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    DenySend { channel: u64 },
    RestoreSend { channel: u64, prior: Restore },
    StaffAlert { code: &'static str },
    Announce { channel: u64, code: &'static str },
}

impl ActionKind {
    /// A stable machine code for the kind.
    pub fn code(&self) -> &'static str {
        match self {
            Self::DenySend { .. } => "deny_send",
            Self::RestoreSend { .. } => "restore_send",
            Self::StaffAlert { code } => code,
            Self::Announce { code, .. } => code,
        }
    }
}

/// An action; `shadow` means the runtime must apply nothing and only record it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Action {
    pub kind: ActionKind,
    pub shadow: bool,
}

impl fmt::Debug for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Action {{ {}, shadow: {} }}",
            self.kind.code(),
            self.shadow
        )
    }
}

impl fmt::Debug for ActionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.code())
    }
}

pub const CODE_AUTO_TRIGGERED: &str = "lockdown_auto_triggered";
pub const CODE_CHANNEL_CAP: &str = "lockdown_channel_cap";
pub const CODE_PRIOR_UNKNOWN: &str = "lockdown_prior_unknown";
pub const CODE_BAD_UNTIL: &str = "lockdown_bad_until";
pub const CODE_STARTED: &str = "lockdown_started";
pub const CODE_ENDED: &str = "lockdown_ended";

// ---------------------------------------------------------------------------
// Decisions.
// ---------------------------------------------------------------------------

/// Observes one message: expires old locks, then maybe auto-locks or alerts.
/// `priors` are the runtime's recorded overwrites; a channel missing there reads as Unknown.
pub fn observe(
    state: &LockdownState,
    facts: &MessageFacts,
    settings: &LockdownSettings,
    priors: &[Target],
) -> (LockdownState, Vec<Action>) {
    let mut st = state.clone();
    let mut acts = Vec::new();
    let at = st.advance(facts.at);
    expire_into(&mut st, at, &mut acts);
    let shadow = settings.mode == Mode::Shadow;
    if settings.mode == Mode::Off || settings.auto == AutoMode::Off {
        return (st, acts);
    }
    // Bots, exempt authors and unknown exempt status never trigger.
    if facts.author_is_bot || facts.author_exempt != Tri::No {
        return (st, acts);
    }
    // Already locked (this channel or the whole guild): idempotent, nothing to do.
    if st.guild.is_some() || st.locks.contains_key(&facts.channel) {
        return (st, acts);
    }
    let weight = if facts.mentions_everyone {
        settings.auto_mentions
    } else {
        facts.distinct_mentions
    };
    if weight < settings.auto_mentions {
        return (st, acts);
    }
    let key = (facts.channel, facts.author);
    if !st.hits.contains_key(&key) && st.hits.len() >= MAX_TRACKED_WINDOWS {
        let oldest = st
            .hits
            .iter()
            .min_by_key(|(k, v)| (v.last().copied().unwrap_or(i64::MIN), **k))
            .map(|(k, _)| *k);
        if let Some(k) = oldest {
            st.hits.remove(&k);
        }
    }
    let window = i64::from(settings.auto_window_secs);
    let needed = settings.auto_messages as usize;
    let entry = st.hits.entry(key).or_default();
    entry.retain(|t| at.saturating_sub(*t) <= window);
    entry.push(at);
    if entry.len() < needed {
        return (st, acts);
    }
    st.hits.remove(&key);
    acts.push(Action {
        kind: ActionKind::StaffAlert {
            code: CODE_AUTO_TRIGGERED,
        },
        shadow,
    });
    if settings.auto == AutoMode::Lock {
        let until = at.saturating_add(i64::from(settings.duration_secs));
        let lookup_prior = |channel: u64| {
            priors
                .iter()
                .find(|t| t.channel == channel)
                .map_or(PriorState::Unknown, |t| t.prior)
        };
        let mut targets = vec![Target {
            channel: facts.channel,
            prior: lookup_prior(facts.channel),
        }];
        let guild = settings.scope == AutoScope::Guild;
        if guild {
            targets.extend(priors.iter().copied());
        }
        let plan = Plan {
            guild,
            until,
            by: LockBy::Auto,
            settings,
            now: at,
        };
        apply_lock(&mut st, targets, plan, &mut acts);
    }
    (st, acts)
}

/// Plans a manual or scripted lock until `until`.
pub fn plan_lock(
    state: &LockdownState,
    scope: &LockScope,
    until: i64,
    by: LockBy,
    settings: &LockdownSettings,
    now: i64,
) -> (LockdownState, Vec<Action>) {
    let mut st = state.clone();
    let mut acts = Vec::new();
    let now = st.advance(now);
    expire_into(&mut st, now, &mut acts);
    if settings.mode == Mode::Off {
        return (st, acts);
    }
    if until <= now {
        acts.push(Action {
            kind: ActionKind::StaffAlert {
                code: CODE_BAD_UNTIL,
            },
            shadow: settings.mode == Mode::Shadow,
        });
        return (st, acts);
    }
    let until = until.min(now.saturating_add(MAX_LOCK_SECS));
    let (targets, guild) = match scope {
        LockScope::Channel(t) => (vec![*t], false),
        LockScope::Guild(ts) => (ts.clone(), true),
    };
    let plan = Plan {
        guild,
        until,
        by,
        settings,
        now,
    };
    apply_lock(&mut st, targets, plan, &mut acts);
    (st, acts)
}

impl LockdownState {
    /// Moves the high-water clock forward only and returns the effective time.
    fn advance(&mut self, now: i64) -> i64 {
        let eff = self.clock.map_or(now, |c| c.max(now));
        self.clock = Some(eff);
        eff
    }
}

fn push_restore(channel: u64, lock: &Lock, acts: &mut Vec<Action>) {
    let (to, unknown) = match lock.prior {
        PriorState::Allow => (Restore::Allow, false),
        PriorState::Deny => (Restore::Deny, false),
        PriorState::Inherit => (Restore::Inherit, false),
        // Never widen: an unknown prior goes back to inheriting, and staff are told.
        PriorState::Unknown => (Restore::Inherit, true),
    };
    let shadow = lock.shadow;
    acts.push(Action {
        kind: ActionKind::RestoreSend { channel, prior: to },
        shadow,
    });
    if unknown {
        acts.push(Action {
            kind: ActionKind::StaffAlert {
                code: CODE_PRIOR_UNKNOWN,
            },
            shadow,
        });
    }
    acts.push(Action {
        kind: ActionKind::Announce {
            channel,
            code: CODE_ENDED,
        },
        shadow,
    });
}

fn expire_into(st: &mut LockdownState, now: i64, acts: &mut Vec<Action>) {
    let due: Vec<u64> = st
        .locks
        .iter()
        .filter(|(_, l)| now >= l.until)
        .map(|(c, _)| *c)
        .collect();
    for channel in due {
        if let Some(lock) = st.locks.remove(&channel) {
            push_restore(channel, &lock, acts);
        }
    }
    if st.guild.is_some_and(|g| now >= g.until) {
        st.guild = None;
    }
    st.hits.retain(|_, v| {
        v.last()
            .is_some_and(|l| now.saturating_sub(*l) <= MAX_WINDOW_SECS)
    });
}

/// How a lock is applied.
#[derive(Clone, Copy)]
struct Plan<'a> {
    guild: bool,
    until: i64,
    by: LockBy,
    settings: &'a LockdownSettings,
    now: i64,
}

/// Locks the targets (first listed wins for a channel, then ascending id), under the cap.
fn apply_lock(
    st: &mut LockdownState,
    targets: Vec<Target>,
    plan: Plan<'_>,
    acts: &mut Vec<Action>,
) {
    let Plan {
        guild,
        until,
        by,
        settings,
        now,
    } = plan;
    let shadow = settings.mode == Mode::Shadow;
    if guild && st.guild.is_some() {
        return;
    }
    // Keep the first entry per channel, then order the rest by id; the first stays first.
    let mut ordered: Vec<Target> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let lead = targets.first().copied();
    for t in targets {
        if seen.insert(t.channel) {
            ordered.push(t);
        }
    }
    if guild {
        ordered.sort_by_key(|t| t.channel);
        if let Some(l) = lead {
            if let Some(pos) = ordered.iter().position(|t| t.channel == l.channel) {
                // The channel that tripped the lock gets a slot first (auto scope only).
                if by == LockBy::Auto {
                    let t = ordered.remove(pos);
                    ordered.insert(0, t);
                }
            }
        }
    }
    let cap = (settings.max_channels as usize).min(HARD_MAX_CHANNELS);
    let mut capped = false;
    for t in ordered {
        if st.locks.contains_key(&t.channel) {
            continue;
        }
        if st.locks.len() >= cap {
            capped = true;
            continue;
        }
        st.locks.insert(
            t.channel,
            Lock {
                start: now,
                until,
                by,
                prior: t.prior,
                shadow,
            },
        );
        acts.push(Action {
            kind: ActionKind::DenySend { channel: t.channel },
            shadow,
        });
        acts.push(Action {
            kind: ActionKind::Announce {
                channel: t.channel,
                code: CODE_STARTED,
            },
            shadow,
        });
    }
    if guild {
        st.guild = Some(GuildLock {
            start: now,
            until,
            by,
            shadow,
        });
    }
    if capped {
        acts.push(Action {
            kind: ActionKind::StaffAlert {
                code: CODE_CHANNEL_CAP,
            },
            shadow,
        });
    }
}

/// Plans an unlock; restores exactly the recorded priors.
pub fn plan_unlock(
    state: &LockdownState,
    scope: UnlockScope,
    now: i64,
) -> (LockdownState, Vec<Action>) {
    let mut st = state.clone();
    let mut acts = Vec::new();
    let now = st.advance(now);
    expire_into(&mut st, now, &mut acts);
    // Unlocking works in every mode: a lock must always be undoable.
    match scope {
        UnlockScope::Channel(channel) => {
            if let Some(lock) = st.locks.remove(&channel) {
                push_restore(channel, &lock, &mut acts);
            }
        }
        UnlockScope::Guild => {
            for (channel, lock) in std::mem::take(&mut st.locks) {
                push_restore(channel, &lock, &mut acts);
            }
            st.guild = None;
        }
    }
    (st, acts)
}

/// Expires every lock whose `until` has passed.
pub fn expire(state: &LockdownState, now: i64) -> (LockdownState, Vec<Action>) {
    let mut st = state.clone();
    let mut acts = Vec::new();
    let now = st.advance(now);
    expire_into(&mut st, now, &mut acts);
    (st, acts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |key: &str| owned.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    fn cfg(pairs: &[(&str, &str)]) -> LockdownSettings {
        LockdownSettings::parse(lookup(pairs)).expect("settings parse")
    }

    fn live_auto() -> LockdownSettings {
        cfg(&[(KEY_MODE, "live"), (KEY_AUTO, "lock")])
    }

    fn msg(channel: u64, author: u64, at: i64, mentions: u32) -> MessageFacts {
        MessageFacts {
            guild: 1,
            channel,
            author,
            at,
            distinct_mentions: mentions,
            mentions_everyone: false,
            author_is_bot: false,
            author_exempt: Tri::No,
        }
    }

    fn tgt(channel: u64, prior: PriorState) -> Target {
        Target { channel, prior }
    }

    fn act(kind: ActionKind) -> Action {
        Action {
            kind,
            shadow: false,
        }
    }

    fn deny(channel: u64) -> Action {
        act(ActionKind::DenySend { channel })
    }

    fn restore(channel: u64, prior: Restore) -> Action {
        act(ActionKind::RestoreSend { channel, prior })
    }

    fn alert(code: &'static str) -> Action {
        act(ActionKind::StaffAlert { code })
    }

    fn announce(channel: u64, code: &'static str) -> Action {
        act(ActionKind::Announce { channel, code })
    }

    // ---- settings ----

    #[test]
    fn defaults_are_literal() {
        let s = cfg(&[]);
        assert_eq!(s.mode, Mode::Off);
        assert_eq!(s.auto, AutoMode::Off);
        assert_eq!(s.auto_mentions, 10);
        assert_eq!(s.auto_window_secs, 10);
        assert_eq!(s.auto_messages, 2);
        assert_eq!(s.duration_secs, 900);
        assert_eq!(s.scope, AutoScope::Channel);
        assert!(s.exempt_role_ids.is_empty());
        assert_eq!(s.max_channels, 50);
    }

    #[test]
    fn every_key_is_read() {
        let s = cfg(&[
            (KEY_MODE, "Shadow"),
            (KEY_AUTO, "LOG"),
            (KEY_AUTO_MENTIONS, "25"),
            (KEY_AUTO_WINDOW_SECS, "30"),
            (KEY_AUTO_MESSAGES, "4"),
            (KEY_DURATION_SECS, "120"),
            (KEY_AUTO_SCOPE, "guild"),
            (KEY_EXEMPT_ROLE_IDS, "30,10,10"),
            (KEY_MAX_CHANNELS, "7"),
        ]);
        assert_eq!(s.mode, Mode::Shadow);
        assert_eq!(s.auto, AutoMode::Log);
        assert_eq!(s.auto_mentions, 25);
        assert_eq!(s.auto_window_secs, 30);
        assert_eq!(s.auto_messages, 4);
        assert_eq!(s.duration_secs, 120);
        assert_eq!(s.scope, AutoScope::Guild);
        assert_eq!(s.exempt_role_ids, vec![10, 30]);
        assert_eq!(s.max_channels, 7);
    }

    #[test]
    fn numeric_bounds_table() {
        // (key, min, max)
        let table: [(&str, u32, u32); 6] = [
            (KEY_AUTO_MENTIONS, 3, 100),
            (KEY_AUTO_WINDOW_SECS, 3, 300),
            (KEY_AUTO_MESSAGES, 1, 20),
            (KEY_DURATION_SECS, 60, 86_400),
            (KEY_MAX_CHANNELS, 1, 500),
            (KEY_AUTO_MESSAGES, 1, 20),
        ];
        for (key, min, max) in table {
            let at_min = min.to_string();
            let at_max = max.to_string();
            assert!(
                LockdownSettings::parse(lookup(&[(key, &at_min)])).is_ok(),
                "{key} min"
            );
            assert!(
                LockdownSettings::parse(lookup(&[(key, &at_max)])).is_ok(),
                "{key} max"
            );
            let below = (min - 1).to_string();
            let above = (max + 1).to_string();
            for bad in [below.as_str(), above.as_str(), "abc", "-5", "", "1e3"] {
                let err = LockdownSettings::parse(lookup(&[(key, bad)])).unwrap_err();
                assert!(err.to_string().starts_with(key), "{key} {bad}");
            }
        }
    }

    #[test]
    fn bad_value_names_key_only() {
        let err = LockdownSettings::parse(lookup(&[(KEY_AUTO_MENTIONS, "SENTINEL_VALUE_77")]))
            .unwrap_err();
        assert_eq!(err.to_string(), "LOCKDOWN_AUTO_MENTIONS: parse error");
        assert!(!format!("{err:?}").contains("SENTINEL"));
    }

    #[test]
    fn unknown_mode_and_auto_read_as_off() {
        let s = cfg(&[(KEY_MODE, "enabled"), (KEY_AUTO, "ban")]);
        assert_eq!(s.mode, Mode::Off);
        assert_eq!(s.auto, AutoMode::Off);
    }

    #[test]
    fn bad_scope_is_an_error_naming_key() {
        let err = LockdownSettings::parse(lookup(&[(KEY_AUTO_SCOPE, "everywhere")])).unwrap_err();
        assert_eq!(err.to_string(), "LOCKDOWN_AUTO_SCOPE: invalid value");
    }

    #[test]
    fn exempt_roles_list_bound() {
        let twenty: Vec<String> = (1..=20).map(|n| n.to_string()).collect();
        let twenty_one: Vec<String> = (1..=21).map(|n| n.to_string()).collect();
        let ok = cfg(&[(KEY_EXEMPT_ROLE_IDS, &twenty.join(","))]);
        assert_eq!(ok.exempt_role_ids.len(), 20);
        let err = LockdownSettings::parse(lookup(&[(KEY_EXEMPT_ROLE_IDS, &twenty_one.join(","))]))
            .unwrap_err();
        assert_eq!(err.to_string(), "LOCKDOWN_EXEMPT_ROLE_IDS: out of range");
        let err = LockdownSettings::parse(lookup(&[(KEY_EXEMPT_ROLE_IDS, "5,x")])).unwrap_err();
        assert_eq!(err.to_string(), "LOCKDOWN_EXEMPT_ROLE_IDS: parse error");
    }

    // ---- types ----

    #[test]
    fn action_enum_has_no_punishment_variant() {
        // Exhaustive, no wildcard: adding a ban/kick/timeout variant breaks this match.
        fn name(k: &ActionKind) -> &'static str {
            match k {
                ActionKind::DenySend { .. } => "deny",
                ActionKind::RestoreSend { .. } => "restore",
                ActionKind::StaffAlert { .. } => "alert",
                ActionKind::Announce { .. } => "announce",
            }
        }
        assert_eq!(name(&ActionKind::DenySend { channel: 1 }), "deny");
        assert_eq!(name(&ActionKind::StaffAlert { code: "x" }), "alert");
    }

    #[test]
    fn debug_never_prints_ids() {
        let s = live_auto();
        let facts = msg(777_001, 777_002, 777_003, 1);
        let (st, acts) = plan_lock(
            &LockdownState::new(),
            &LockScope::Channel(tgt(777_004, PriorState::Allow)),
            1_000_000,
            LockBy::Manual,
            &s,
            1000,
        );
        let mut all = format!("{st:?} {acts:?} {facts:?} {s:?}");
        all += &format!("{:?}", UnlockScope::Channel(777_005));
        all += &format!(
            "{:?}",
            LockScope::Guild(vec![tgt(777_006, PriorState::Deny)])
        );
        assert!(!all.contains("777"), "{all}");
        assert!(all.contains("deny_send"));
    }

    // ---- manual lock / unlock / restore ----

    #[test]
    fn manual_lock_then_unlock_restores_exact_prior() {
        let s = live_auto();
        for (prior, want) in [
            (PriorState::Allow, Restore::Allow),
            (PriorState::Deny, Restore::Deny),
            (PriorState::Inherit, Restore::Inherit),
        ] {
            let (st, acts) = plan_lock(
                &LockdownState::new(),
                &LockScope::Channel(tgt(5, prior)),
                2000,
                LockBy::Manual,
                &s,
                1000,
            );
            assert_eq!(acts, vec![deny(5), announce(5, "lockdown_started")]);
            assert_eq!(st.locked_count(), 1);
            let (st, acts) = plan_unlock(&st, UnlockScope::Channel(5), 1500);
            assert_eq!(acts, vec![restore(5, want), announce(5, "lockdown_ended")]);
            assert!(st.is_empty());
        }
    }

    #[test]
    fn unknown_prior_restores_to_inherit_with_alert_never_allow() {
        let s = live_auto();
        let (st, _) = plan_lock(
            &LockdownState::new(),
            &LockScope::Channel(tgt(5, PriorState::Unknown)),
            2000,
            LockBy::Manual,
            &s,
            1000,
        );
        let (_, acts) = plan_unlock(&st, UnlockScope::Channel(5), 1500);
        assert_eq!(
            acts,
            vec![
                restore(5, Restore::Inherit),
                alert("lockdown_prior_unknown"),
                announce(5, "lockdown_ended"),
            ]
        );
        // Same through expiry.
        let (_, acts) = expire(&st, 2000);
        assert_eq!(acts[0], restore(5, Restore::Inherit));
        assert_eq!(acts[1], alert("lockdown_prior_unknown"));
    }

    #[test]
    fn lock_is_idempotent() {
        let s = live_auto();
        let scope = LockScope::Channel(tgt(5, PriorState::Allow));
        let (st1, a1) = plan_lock(
            &LockdownState::new(),
            &scope,
            2000,
            LockBy::Manual,
            &s,
            1000,
        );
        assert_eq!(a1.len(), 2);
        let (st2, a2) = plan_lock(&st1, &scope, 2000, LockBy::Manual, &s, 1000);
        assert!(a2.is_empty());
        assert_eq!(st1, st2);
        // A later, different prior or until does not rewrite the recorded lock.
        let other = LockScope::Channel(tgt(5, PriorState::Deny));
        let (st3, a3) = plan_lock(&st1, &other, 9000, LockBy::Auto, &s, 1100);
        assert!(a3.is_empty());
        assert_eq!(st3.lock_of(5).unwrap().prior, PriorState::Allow);
        assert_eq!(st3.lock_of(5).unwrap().until, 2000);
    }

    #[test]
    fn unlock_of_unlocked_channel_is_empty() {
        let (st, acts) = plan_unlock(&LockdownState::new(), UnlockScope::Channel(9), 10);
        assert!(acts.is_empty());
        assert!(st.is_empty());
    }

    #[test]
    fn mode_off_plans_nothing_shadow_marks_actions() {
        let off = cfg(&[]);
        let scope = LockScope::Channel(tgt(5, PriorState::Allow));
        let (st, acts) = plan_lock(
            &LockdownState::new(),
            &scope,
            2000,
            LockBy::Manual,
            &off,
            1000,
        );
        assert!(acts.is_empty());
        assert!(st.is_empty());

        let shadow = cfg(&[(KEY_MODE, "shadow")]);
        let (st, acts) = plan_lock(
            &LockdownState::new(),
            &scope,
            2000,
            LockBy::Manual,
            &shadow,
            1000,
        );
        assert_eq!(acts.len(), 2);
        assert!(acts.iter().all(|a| a.shadow));
        // The restore of a shadow lock is shadow too, even if the mode later turns live/off.
        let (_, acts) = plan_unlock(&st, UnlockScope::Channel(5), 1500);
        assert_eq!(acts.len(), 2);
        assert!(acts.iter().all(|a| a.shadow));
        let (_, acts) = expire(&st, 2000);
        assert!(acts.iter().all(|a| a.shadow));
    }

    #[test]
    fn expiry_boundary_and_clock_rules() {
        let s = live_auto();
        let scope = LockScope::Channel(tgt(5, PriorState::Allow));
        let (st, _) = plan_lock(
            &LockdownState::new(),
            &scope,
            2000,
            LockBy::Manual,
            &s,
            1000,
        );
        let (still, acts) = expire(&st, 1999);
        assert!(acts.is_empty());
        assert_eq!(still.locked_count(), 1);
        let (gone, acts) = expire(&st, 2000);
        assert_eq!(
            acts,
            vec![restore(5, Restore::Allow), announce(5, "lockdown_ended")]
        );
        assert!(gone.is_empty());

        // A clock that goes backwards does not extend: after seeing 1999, then 0, then 2000 ends.
        let (st1, _) = expire(&st, 1999);
        let (st2, acts) = expire(&st1, 0);
        assert!(acts.is_empty());
        let (st3, acts) = expire(&st2, 2000);
        assert_eq!(acts.len(), 2);
        assert!(st3.is_empty());
        // Having seen 2500, a call stamped 0 still expires the lock (high-water clock).
        let (hi, _) = expire(&st, 1500);
        let (hi, _) = plan_lock(
            &hi,
            &LockScope::Channel(tgt(6, PriorState::Deny)),
            2600,
            LockBy::Manual,
            &s,
            2500,
        );
        assert!(hi.lock_of(5).is_none());
        let (back, acts) = expire(&hi, 0);
        assert!(acts.is_empty());
        assert_eq!(back.lock_of(6).unwrap().start, 2500);
    }

    #[test]
    fn lock_start_is_clamped_to_high_water_clock() {
        let s = live_auto();
        let (st, _) = expire(&LockdownState::new(), 5000);
        let (st, _) = plan_lock(
            &st,
            &LockScope::Channel(tgt(5, PriorState::Allow)),
            6000,
            LockBy::Manual,
            &s,
            100,
        );
        assert_eq!(st.lock_of(5).unwrap().start, 5000);
    }

    #[test]
    fn until_not_in_the_future_is_refused_and_far_until_is_clamped() {
        let s = live_auto();
        let scope = LockScope::Channel(tgt(5, PriorState::Allow));
        for until in [1000, 999, i64::MIN] {
            let (st, acts) = plan_lock(
                &LockdownState::new(),
                &scope,
                until,
                LockBy::Manual,
                &s,
                1000,
            );
            assert_eq!(acts, vec![alert("lockdown_bad_until")]);
            assert!(st.is_empty());
        }
        let (st, _) = plan_lock(
            &LockdownState::new(),
            &scope,
            1001,
            LockBy::Manual,
            &s,
            1000,
        );
        assert_eq!(st.lock_of(5).unwrap().until, 1001);
        let (st, _) = plan_lock(
            &LockdownState::new(),
            &scope,
            i64::MAX,
            LockBy::Manual,
            &s,
            1000,
        );
        assert_eq!(st.lock_of(5).unwrap().until, 1000 + 86_400);
    }

    // ---- guild scope and the channel cap ----

    #[test]
    fn guild_lock_respects_cap_and_reports_excess() {
        let s = cfg(&[(KEY_MODE, "live"), (KEY_MAX_CHANNELS, "3")]);
        let targets: Vec<Target> = [9, 4, 7, 2, 5, 4]
            .iter()
            .map(|c| tgt(*c, PriorState::Inherit))
            .collect();
        let (st, acts) = plan_lock(
            &LockdownState::new(),
            &LockScope::Guild(targets.clone()),
            2000,
            LockBy::Manual,
            &s,
            1000,
        );
        assert_eq!(st.locked_channels(), vec![2, 4, 5]);
        assert!(st.guild_lock().is_some());
        let denies: Vec<u64> = acts
            .iter()
            .filter_map(|a| match a.kind {
                ActionKind::DenySend { channel } => Some(channel),
                _ => None,
            })
            .collect();
        assert_eq!(denies, vec![2, 4, 5]);
        assert_eq!(
            acts.iter()
                .filter(|a| **a == alert("lockdown_channel_cap"))
                .count(),
            1
        );
        // A second guild lock is a no-op.
        let (st2, acts2) = plan_lock(
            &st,
            &LockScope::Guild(targets),
            2000,
            LockBy::Manual,
            &s,
            1000,
        );
        assert!(acts2.is_empty());
        assert_eq!(st, st2);
    }

    #[test]
    fn guild_cap_exactly_at_limit_is_not_reported() {
        let s = cfg(&[(KEY_MODE, "live"), (KEY_MAX_CHANNELS, "3")]);
        let t: Vec<Target> = (1..=3).map(|c| tgt(c, PriorState::Allow)).collect();
        let (st, acts) = plan_lock(
            &LockdownState::new(),
            &LockScope::Guild(t),
            2000,
            LockBy::Manual,
            &s,
            1000,
        );
        assert_eq!(st.locked_count(), 3);
        assert!(!acts.contains(&alert("lockdown_channel_cap")));
        // One more channel on a full state is refused and reported.
        let (st, acts) = plan_lock(
            &st,
            &LockScope::Channel(tgt(4, PriorState::Allow)),
            2000,
            LockBy::Manual,
            &s,
            1000,
        );
        assert_eq!(st.locked_count(), 3);
        assert_eq!(acts, vec![alert("lockdown_channel_cap")]);
    }

    #[test]
    fn guild_unlock_restores_all_in_channel_order() {
        let s = live_auto();
        let t = vec![tgt(8, PriorState::Deny), tgt(3, PriorState::Allow)];
        let (st, _) = plan_lock(
            &LockdownState::new(),
            &LockScope::Guild(t),
            2000,
            LockBy::Manual,
            &s,
            1000,
        );
        let (st, acts) = plan_unlock(&st, UnlockScope::Guild, 1100);
        assert_eq!(
            acts,
            vec![
                restore(3, Restore::Allow),
                announce(3, "lockdown_ended"),
                restore(8, Restore::Deny),
                announce(8, "lockdown_ended"),
            ]
        );
        assert!(st.is_empty());
    }

    // ---- auto lockdown ----

    #[test]
    fn auto_off_and_mode_off_do_nothing() {
        let off_mode = cfg(&[(KEY_AUTO, "lock")]);
        let off_auto = cfg(&[(KEY_MODE, "live")]);
        for s in [off_mode, off_auto] {
            let (st, acts) = observe(&LockdownState::new(), &msg(5, 1, 100, 50), &s, &[]);
            assert!(acts.is_empty());
            assert!(st.is_empty());
        }
    }

    #[test]
    fn mention_threshold_boundary_single_message() {
        let s = cfg(&[
            (KEY_MODE, "live"),
            (KEY_AUTO, "lock"),
            (KEY_AUTO_MESSAGES, "1"),
        ]);
        let (st, acts) = observe(&LockdownState::new(), &msg(5, 1, 100, 9), &s, &[]);
        assert!(acts.is_empty());
        assert_eq!(st.locked_count(), 0);
        let (st, acts) = observe(
            &LockdownState::new(),
            &msg(5, 1, 100, 10),
            &s,
            &[tgt(5, PriorState::Allow)],
        );
        assert_eq!(
            acts,
            vec![
                alert("lockdown_auto_triggered"),
                deny(5),
                announce(5, "lockdown_started")
            ]
        );
        let lock = st.lock_of(5).unwrap();
        assert_eq!((lock.start, lock.until, lock.by), (100, 1000, LockBy::Auto));
        assert_eq!(lock.prior, PriorState::Allow);
    }

    #[test]
    fn default_needs_two_offending_messages_in_window() {
        let s = live_auto();
        let (st, acts) = observe(&LockdownState::new(), &msg(5, 1, 100, 10), &s, &[]);
        assert!(acts.is_empty());
        assert_eq!(st.tracked_windows(), 1);
        // A non-offending message does not count.
        let (st, acts) = observe(&st, &msg(5, 1, 101, 9), &s, &[]);
        assert!(acts.is_empty());
        // Window boundary: exactly 10s later counts, 11s later does not.
        let (_, acts) = observe(&st, &msg(5, 1, 110, 10), &s, &[]);
        assert_eq!(acts.len(), 3);
        let (_, acts) = observe(&st, &msg(5, 1, 111, 10), &s, &[]);
        assert!(acts.is_empty());
        // A different author does not combine with the first.
        let (_, acts) = observe(&st, &msg(5, 2, 102, 10), &s, &[]);
        assert!(acts.is_empty());
        // A different channel does not combine either.
        let (_, acts) = observe(&st, &msg(6, 1, 102, 10), &s, &[]);
        assert!(acts.is_empty());
    }

    #[test]
    fn unknown_prior_for_unlisted_channel_is_recorded_unknown() {
        let s = cfg(&[
            (KEY_MODE, "live"),
            (KEY_AUTO, "lock"),
            (KEY_AUTO_MESSAGES, "1"),
        ]);
        let (st, _) = observe(
            &LockdownState::new(),
            &msg(5, 1, 100, 10),
            &s,
            &[tgt(6, PriorState::Allow)],
        );
        assert_eq!(st.lock_of(5).unwrap().prior, PriorState::Unknown);
    }

    #[test]
    fn everyone_counts_as_full_threshold_for_non_exempt() {
        let s = cfg(&[
            (KEY_MODE, "live"),
            (KEY_AUTO, "lock"),
            (KEY_AUTO_MESSAGES, "1"),
        ]);
        let mut m = msg(5, 1, 100, 0);
        m.mentions_everyone = true;
        let (st, _) = observe(&LockdownState::new(), &m, &s, &[]);
        assert_eq!(st.locked_count(), 1);
        // Exempt, bot and Unknown authors never trigger, even with 100 mentions + everyone.
        for (bot, exempt) in [
            (true, Tri::No),
            (false, Tri::Yes),
            (false, Tri::Unknown),
            (true, Tri::Yes),
        ] {
            let mut m = msg(5, 1, 100, 100);
            m.mentions_everyone = true;
            m.author_is_bot = bot;
            m.author_exempt = exempt;
            let (st, acts) = observe(&LockdownState::new(), &m, &s, &[]);
            assert!(acts.is_empty(), "{bot} {exempt:?}");
            assert!(st.is_empty());
        }
    }

    #[test]
    fn log_mode_only_alerts() {
        let s = cfg(&[
            (KEY_MODE, "live"),
            (KEY_AUTO, "log"),
            (KEY_AUTO_MESSAGES, "1"),
        ]);
        let (st, acts) = observe(&LockdownState::new(), &msg(5, 1, 100, 10), &s, &[]);
        assert_eq!(acts, vec![alert("lockdown_auto_triggered")]);
        assert_eq!(st.locked_count(), 0);
        assert!(st.guild_lock().is_none());
    }

    #[test]
    fn shadow_auto_lock_is_marked_shadow_and_state_still_tracks() {
        let s = cfg(&[
            (KEY_MODE, "shadow"),
            (KEY_AUTO, "lock"),
            (KEY_AUTO_MESSAGES, "1"),
        ]);
        let (st, acts) = observe(&LockdownState::new(), &msg(5, 1, 100, 10), &s, &[]);
        assert_eq!(acts.len(), 3);
        assert!(acts.iter().all(|a| a.shadow));
        assert!(st.lock_of(5).unwrap().shadow);
    }

    #[test]
    fn locked_channel_is_not_relocked_by_observe() {
        let s = cfg(&[
            (KEY_MODE, "live"),
            (KEY_AUTO, "lock"),
            (KEY_AUTO_MESSAGES, "1"),
        ]);
        let (st, _) = observe(&LockdownState::new(), &msg(5, 1, 100, 10), &s, &[]);
        let (st2, acts) = observe(&st, &msg(5, 2, 100, 99), &s, &[]);
        assert!(acts.is_empty());
        assert_eq!(st, st2);
    }

    #[test]
    fn auto_guild_scope_locks_listed_channels_with_trigger_first_under_cap() {
        let s = cfg(&[
            (KEY_MODE, "live"),
            (KEY_AUTO, "lock"),
            (KEY_AUTO_MESSAGES, "1"),
            (KEY_AUTO_SCOPE, "guild"),
            (KEY_MAX_CHANNELS, "2"),
        ]);
        let priors = [
            tgt(1, PriorState::Allow),
            tgt(2, PriorState::Deny),
            tgt(9, PriorState::Inherit),
        ];
        let (st, acts) = observe(&LockdownState::new(), &msg(9, 1, 100, 10), &s, &priors);
        assert_eq!(st.locked_channels(), vec![1, 9]);
        assert!(st.guild_lock().is_some());
        assert!(acts.contains(&alert("lockdown_channel_cap")));
        // Guild lock active: later floods do nothing.
        let (st2, acts2) = observe(&st, &msg(2, 3, 100, 99), &s, &priors);
        assert!(acts2.is_empty());
        assert_eq!(st, st2);
    }

    #[test]
    fn auto_lock_expires_after_configured_duration() {
        let s = cfg(&[
            (KEY_MODE, "live"),
            (KEY_AUTO, "lock"),
            (KEY_AUTO_MESSAGES, "1"),
            (KEY_DURATION_SECS, "60"),
        ]);
        let (st, _) = observe(
            &LockdownState::new(),
            &msg(5, 1, 100, 10),
            &s,
            &[tgt(5, PriorState::Deny)],
        );
        assert_eq!(st.lock_of(5).unwrap().until, 160);
        // Any later call past until restores first.
        let (st, acts) = observe(&st, &msg(5, 2, 160, 0), &s, &[]);
        assert_eq!(
            acts,
            vec![restore(5, Restore::Deny), announce(5, "lockdown_ended")]
        );
        assert!(st.locked_count() == 0);
    }

    #[test]
    fn tracked_windows_are_bounded() {
        let s = cfg(&[(KEY_MODE, "live"), (KEY_AUTO, "lock")]);
        let mut st = LockdownState::new();
        for author in 1..=(MAX_TRACKED_WINDOWS as u64 + 500) {
            st = observe(&st, &msg(5, author, 100, 10), &s, &[]).0;
            assert!(st.tracked_windows() <= MAX_TRACKED_WINDOWS);
        }
        assert_eq!(st.tracked_windows(), MAX_TRACKED_WINDOWS);
    }

    #[test]
    fn extremes_do_not_panic() {
        let s = cfg(&[
            (KEY_MODE, "live"),
            (KEY_AUTO, "lock"),
            (KEY_AUTO_MESSAGES, "1"),
        ]);
        for at in [i64::MIN, -1, 0, i64::MAX] {
            let mut m = msg(u64::MAX, u64::MAX, at, u32::MAX);
            m.guild = u64::MAX;
            let (st, _) = observe(
                &LockdownState::new(),
                &m,
                &s,
                &[tgt(u64::MAX, PriorState::Allow)],
            );
            let (st, _) = observe(&st, &m, &s, &[]);
            let (st, _) = plan_lock(
                &st,
                &LockScope::Guild(vec![
                    tgt(0, PriorState::Unknown),
                    tgt(u64::MAX, PriorState::Deny),
                ]),
                i64::MAX,
                LockBy::Manual,
                &s,
                at,
            );
            let (st, _) = plan_unlock(&st, UnlockScope::Channel(u64::MAX), at);
            let (st, _) = expire(&st, at);
            let _ = format!("{st:?}");
        }
        let (st, _) = expire(&LockdownState::new(), i64::MAX);
        assert!(st.is_empty());
    }

    // ---- seeded sweep ----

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
    }

    fn apply(out: &mut std::collections::BTreeSet<u64>, acts: &[Action]) {
        for a in acts {
            match a.kind {
                ActionKind::DenySend { channel } => assert!(out.insert(channel), "double deny"),
                ActionKind::RestoreSend { channel, .. } => {
                    assert!(out.remove(&channel), "stray restore")
                }
                _ => {}
            }
        }
    }

    #[test]
    fn seeded_sweep_20000_sequences() {
        let variants = [
            cfg(&[
                (KEY_MODE, "live"),
                (KEY_AUTO, "lock"),
                (KEY_AUTO_MESSAGES, "2"),
                (KEY_MAX_CHANNELS, "3"),
                (KEY_DURATION_SECS, "60"),
            ]),
            cfg(&[
                (KEY_MODE, "shadow"),
                (KEY_AUTO, "lock"),
                (KEY_AUTO_SCOPE, "guild"),
                (KEY_AUTO_MESSAGES, "1"),
                (KEY_MAX_CHANNELS, "4"),
                (KEY_DURATION_SECS, "60"),
            ]),
            cfg(&[
                (KEY_MODE, "live"),
                (KEY_AUTO, "log"),
                (KEY_MAX_CHANNELS, "2"),
            ]),
        ];
        let priors = [
            PriorState::Allow,
            PriorState::Deny,
            PriorState::Inherit,
            PriorState::Unknown,
        ];
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for _seq in 0..20_000 {
            let s = &variants[rng.below(3) as usize];
            let cap = s.max_channels as usize;
            let mut st = LockdownState::new();
            let mut out = std::collections::BTreeSet::new();
            let mut now: i64 = rng.below(1000) as i64;
            let mut max_until: i64 = 0;
            let mut high: i64 = 0;
            for _ in 0..14 {
                now = match rng.below(6) {
                    0 => now - rng.below(50) as i64,
                    _ => now + rng.below(40) as i64,
                };
                let plist: Vec<Target> = (1..=5)
                    .map(|c| tgt(c, priors[rng.below(4) as usize]))
                    .collect();
                let (next, acts) = match rng.below(4) {
                    0 | 1 => {
                        let mut m = msg(
                            1 + rng.below(5),
                            1 + rng.below(3),
                            now,
                            rng.below(14) as u32,
                        );
                        m.mentions_everyone = rng.below(8) == 0;
                        m.author_is_bot = rng.below(10) == 0;
                        m.author_exempt = [Tri::No, Tri::No, Tri::No, Tri::Yes, Tri::Unknown]
                            [rng.below(5) as usize];
                        let r = observe(&st, &m, s, &plist);
                        assert_eq!(r, observe(&st, &m, s, &plist));
                        r
                    }
                    2 => {
                        let until = now + 1 + rng.below(200) as i64;
                        let scope = if rng.below(2) == 0 {
                            LockScope::Channel(plist[rng.below(5) as usize])
                        } else {
                            LockScope::Guild(plist.clone())
                        };
                        let r = plan_lock(&st, &scope, until, LockBy::Manual, s, now);
                        assert_eq!(r, plan_lock(&st, &scope, until, LockBy::Manual, s, now));
                        r
                    }
                    _ => {
                        if rng.below(2) == 0 {
                            plan_unlock(&st, UnlockScope::Channel(1 + rng.below(5)), now)
                        } else if rng.below(2) == 0 {
                            plan_unlock(&st, UnlockScope::Guild, now)
                        } else {
                            expire(&st, now)
                        }
                    }
                };
                st = next;
                apply(&mut out, &acts);
                for l in st.locks.values() {
                    max_until = max_until.max(l.until);
                }
                if let Some(g) = st.guild_lock() {
                    max_until = max_until.max(g.until);
                }
                high = high.max(now);
                assert!(st.locked_count() <= cap);
                assert!(st.tracked_windows() <= MAX_TRACKED_WINDOWS);
                let keys: std::collections::BTreeSet<u64> =
                    st.locked_channels().into_iter().collect();
                assert_eq!(keys, out, "every deny pending or restored");
            }
            let (end, acts) = expire(&st, max_until.max(high).saturating_add(MAX_WINDOW_SECS + 1));
            apply(&mut out, &acts);
            assert!(end.is_empty());
            assert!(out.is_empty());
        }
    }
}
