//! Pure role-memory decisions over caller-supplied facts and Unix seconds.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

pub const KEY_MODE: &str = "ROLE_MEMORY_MODE";
pub const KEY_TTL_DAYS: &str = "ROLE_MEMORY_TTL_DAYS";
pub const KEY_ALLOW: &str = "ROLE_MEMORY_ALLOW_ROLE_IDS";
pub const KEY_ALWAYS_RESTORE: &str = "ROLE_MEMORY_ALWAYS_RESTORE_ROLE_IDS";
pub const KEY_REQUIRE_VERIFICATION: &str = "ROLE_MEMORY_REQUIRE_VERIFICATION";
const MAX_ROLES: usize = 250;
const DAY: i64 = 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Off,
    Shadow,
    Live,
}

#[derive(Clone, PartialEq, Eq)]
pub struct RoleMemorySettings {
    mode: Mode,
    ttl_days: u16,
    allow: Vec<u64>,
    always_restore: Vec<u64>,
    require_verification: bool,
}

impl fmt::Debug for RoleMemorySettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RoleMemorySettings")
            .field("mode", &self.mode)
            .field("ttl_days", &self.ttl_days)
            .field("require_verification", &self.require_verification)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigError(&'static str);

impl ConfigError {
    pub fn key(self) -> &'static str {
        self.0
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for ConfigError {}

impl RoleMemorySettings {
    pub fn from_lookup(
        mut lookup: impl FnMut(&str) -> Option<String>,
    ) -> Result<Self, ConfigError> {
        let mode = match lookup(KEY_MODE).as_deref() {
            Some("shadow") => Mode::Shadow,
            Some("live") => Mode::Live,
            _ => Mode::Off,
        };
        let ttl_days = match lookup(KEY_TTL_DAYS) {
            None => 365,
            Some(raw) => decimal(&raw)
                .filter(|days| (1..=730).contains(days))
                .ok_or(ConfigError(KEY_TTL_DAYS))?,
        };
        let allow = role_ids(lookup(KEY_ALLOW).as_deref(), KEY_ALLOW, 50)?;
        let always_restore = role_ids(
            lookup(KEY_ALWAYS_RESTORE).as_deref(),
            KEY_ALWAYS_RESTORE,
            20,
        )?;
        let require_verification = match lookup(KEY_REQUIRE_VERIFICATION).as_deref() {
            None | Some("false") => false,
            Some("true") => true,
            Some(_) => return Err(ConfigError(KEY_REQUIRE_VERIFICATION)),
        };
        Ok(Self {
            mode,
            ttl_days,
            allow,
            always_restore,
            require_verification,
        })
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn ttl_days(&self) -> u16 {
        self.ttl_days
    }

    pub fn require_verification(&self) -> bool {
        self.require_verification
    }

    /// Mode-aware capture entry point. A ban is a deletion, not a capture.
    pub fn capture(&self, event: LeaveFacts, existing: Option<&SavedRecord>) -> Capture {
        if self.mode == Mode::Off && event.kind != LeaveKind::Banned {
            Capture::Skip(CaptureReason::Off)
        } else {
            capture(event, existing)
        }
    }

    fn protected_exception(&self, id: u64) -> bool {
        self.allow.binary_search(&id).is_ok() || self.always_restore.binary_search(&id).is_ok()
    }
}

fn decimal<T: FromStr>(raw: &str) -> Option<T> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

fn role_ids(raw: Option<&str>, key: &'static str, limit: usize) -> Result<Vec<u64>, ConfigError> {
    let raw = raw.unwrap_or_default().trim_matches(' ');
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let mut ids = Vec::new();
    for entry in raw.split(',') {
        if ids.len() == limit {
            return Err(ConfigError(key));
        }
        let id = decimal(entry.trim_matches(' '))
            .filter(|&id| id != 0)
            .ok_or(ConfigError(key))?;
        ids.push(id);
    }
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaveKind {
    Left,
    Kicked,
    Banned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavedKind {
    Left,
    Kicked,
}

#[derive(Clone, PartialEq, Eq)]
pub struct SavedRecord {
    guild: u64,
    user: u64,
    roles: Vec<u64>,
    left_at: i64,
    kind: SavedKind,
}

impl SavedRecord {
    pub fn new(
        guild: u64,
        user: u64,
        mut roles: Vec<u64>,
        left_at: i64,
        kind: SavedKind,
    ) -> Result<Self, CaptureReason> {
        if guild == 0 || user == 0 {
            return Err(CaptureReason::InvalidIdentity);
        }
        roles.retain(|&id| id != 0 && id != guild);
        roles.sort_unstable();
        roles.dedup();
        if roles.is_empty() {
            return Err(CaptureReason::NoRoles);
        }
        if roles.len() > MAX_ROLES {
            return Err(CaptureReason::TooManyRoles);
        }
        Ok(Self {
            guild,
            user,
            roles,
            left_at,
            kind,
        })
    }

    pub fn guild(&self) -> u64 {
        self.guild
    }
    pub fn user(&self) -> u64 {
        self.user
    }
    pub fn roles(&self) -> &[u64] {
        &self.roles
    }
    pub fn left_at(&self) -> i64 {
        self.left_at
    }
    pub fn kind(&self) -> SavedKind {
        self.kind
    }
}

impl fmt::Debug for SavedRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SavedRecord {{ role_count: {} }}", self.roles.len())
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct LeaveFacts {
    pub guild: u64,
    pub user: u64,
    pub is_bot: bool,
    pub kind: LeaveKind,
    pub left_at: i64,
    pub roles_at_leave: Option<Vec<u64>>,
    pub last_known_roles: Option<Vec<u64>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureReason {
    Off,
    Bot,
    InvalidIdentity,
    RolesUnknown,
    NoRoles,
    TooManyRoles,
}

impl CaptureReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Bot => "bot",
            Self::InvalidIdentity => "invalid_identity",
            Self::RolesUnknown => "roles_unknown",
            Self::NoRoles => "no_roles",
            Self::TooManyRoles => "too_many_roles",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Capture {
    Skip(CaptureReason),
    KeepExisting(CaptureReason),
    Save(SavedRecord),
    Forget,
}

/// Decide a leave in an enabled mode; runtime should use the mode-aware settings method.
pub fn capture(event: LeaveFacts, existing: Option<&SavedRecord>) -> Capture {
    if event.guild == 0 || event.user == 0 {
        return Capture::Skip(CaptureReason::InvalidIdentity);
    }
    let kind = match event.kind {
        LeaveKind::Banned => return Capture::Forget,
        LeaveKind::Left => SavedKind::Left,
        LeaveKind::Kicked => SavedKind::Kicked,
    };
    if event.is_bot {
        return Capture::Skip(CaptureReason::Bot);
    }
    let preserve = |reason| {
        if existing.is_some_and(|row| row.guild == event.guild && row.user == event.user) {
            Capture::KeepExisting(reason)
        } else {
            Capture::Skip(reason)
        }
    };
    let Some(roles) = event.roles_at_leave.or(event.last_known_roles) else {
        return preserve(CaptureReason::RolesUnknown);
    };
    match SavedRecord::new(event.guild, event.user, roles, event.left_at, kind) {
        Ok(record) => Capture::Save(record),
        Err(reason) => preserve(reason),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RoleFacts {
    pub id: u64,
    pub exists: bool,
    pub managed: bool,
    pub is_everyone: bool,
    pub at_or_above_bot: bool,
    pub privileged: bool, // Any bit in K03's privileged permission mask.
    pub protected: bool,  // Membership in K03's protected role list.
    pub safeword_restricted: bool,
    pub already_held: bool,
    pub exclusive_group: Option<u32>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemberFacts {
    pub is_bot: bool,
    pub safeword_active: bool,
    pub banned: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    NotExists,
    Everyone,
    Managed,
    AtOrAboveBot,
    AlreadyHeld,
    Privileged,
    Protected,
    SafewordRestricted,
    ExclusiveGroup,
}

impl SkipReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::NotExists => "not_exists",
            Self::Everyone => "everyone",
            Self::Managed => "managed",
            Self::AtOrAboveBot => "at_or_above_bot",
            Self::AlreadyHeld => "already_held",
            Self::Privileged => "privileged",
            Self::Protected => "protected",
            Self::SafewordRestricted => "safeword_restricted",
            Self::ExclusiveGroup => "exclusive_group",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockReason {
    Off,
    Clock,
    Expired,
    VerificationPending,
    Bot,
    Banned,
}

impl BlockReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Clock => "clock",
            Self::Expired => "expired",
            Self::VerificationPending => "verification_pending",
            Self::Bot => "bot",
            Self::Banned => "banned",
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct RestorePlan {
    pub grant: Vec<u64>,
    pub skipped: Vec<(u64, SkipReason)>,
    pub blocked: Option<BlockReason>,
}

impl fmt::Debug for RestorePlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RestorePlan")
            .field("grant_count", &self.grant.len())
            .field("skip_count", &self.skipped.len())
            .field("blocked", &self.blocked)
            .finish()
    }
}

/// Roles must include facts about already-held exclusive roles even if they were not saved.
/// The caller validates guild/member identity and supplies facts from the current membership.
pub fn restore_plan(
    record: &SavedRecord,
    now: i64,
    settings: &RoleMemorySettings,
    member: MemberFacts,
    roles: &[RoleFacts],
    verification_passed: bool,
) -> RestorePlan {
    let blocked = if settings.mode == Mode::Off {
        Some(BlockReason::Off)
    } else {
        match record_age(record.left_at, now, settings.ttl_days) {
            Age::Future => Some(BlockReason::Clock),
            Age::Expired => Some(BlockReason::Expired),
            Age::Current => {
                if settings.require_verification && !verification_passed {
                    Some(BlockReason::VerificationPending)
                } else if member.is_bot {
                    Some(BlockReason::Bot)
                } else if member.banned {
                    Some(BlockReason::Banned)
                } else {
                    None
                }
            }
        }
    };
    let mut plan = RestorePlan {
        blocked,
        ..RestorePlan::default()
    };
    if blocked.is_some() {
        return plan;
    }

    // Identical facts are harmless; conflicting facts make the role unknown.
    let mut by_id = BTreeMap::new();
    let mut held = BTreeSet::new();
    for role in roles {
        by_id
            .entry(role.id)
            .and_modify(|known| {
                if *known != Some(role) {
                    *known = None;
                }
            })
            .or_insert(Some(role));
        if role.already_held {
            held.insert(role.id);
        }
    }
    // If held facts disagree, conservatively reserve all groups reported for that held id.
    let mut occupied: BTreeSet<_> = roles
        .iter()
        .filter(|role| held.contains(&role.id))
        .filter_map(|role| role.exclusive_group)
        .collect();
    for &id in &record.roles {
        let reason = match by_id.get(&id).copied().flatten() {
            None => Some(SkipReason::NotExists),
            Some(role) => role_skip(role, settings, member, &mut occupied),
        };
        if let Some(reason) = reason {
            plan.skipped.push((id, reason));
        } else {
            plan.grant.push(id);
        }
    }
    plan
}

fn role_skip(
    role: &RoleFacts,
    settings: &RoleMemorySettings,
    member: MemberFacts,
    occupied: &mut BTreeSet<u32>,
) -> Option<SkipReason> {
    if !role.exists {
        Some(SkipReason::NotExists)
    } else if role.is_everyone {
        Some(SkipReason::Everyone)
    } else if role.managed {
        Some(SkipReason::Managed)
    } else if role.at_or_above_bot {
        Some(SkipReason::AtOrAboveBot)
    } else if role.already_held {
        Some(SkipReason::AlreadyHeld)
    } else if role.privileged {
        Some(SkipReason::Privileged)
    } else if role.protected && !settings.protected_exception(role.id) {
        Some(SkipReason::Protected)
    } else if role.safeword_restricted && member.safeword_active {
        Some(SkipReason::SafewordRestricted)
    } else if role
        .exclusive_group
        .is_some_and(|group| !occupied.insert(group))
    {
        Some(SkipReason::ExclusiveGroup)
    } else {
        None
    }
}

enum Age {
    Future,
    Current,
    Expired,
}

fn record_age(left_at: i64, now: i64, ttl_days: u16) -> Age {
    let age = i128::from(now) - i128::from(left_at);
    if age < 0 {
        Age::Future
    } else if age > i128::from(ttl_days) * i128::from(DAY) {
        Age::Expired
    } else {
        Age::Current
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ExpirySweep<K> {
    pub purge: Vec<K>,
    pub clock_anomalies: usize,
}

impl<K> fmt::Debug for ExpirySweep<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExpirySweep")
            .field("purge_count", &self.purge.len())
            .field("clock_anomalies", &self.clock_anomalies)
            .finish()
    }
}

pub fn sweep_expired<K: Clone>(
    records_left_at: &[(K, i64)],
    now: i64,
    settings: &RoleMemorySettings,
) -> ExpirySweep<K> {
    let mut sweep = ExpirySweep {
        purge: Vec::new(),
        clock_anomalies: 0,
    };
    for (key, left_at) in records_left_at {
        match record_age(*left_at, now, settings.ttl_days) {
            Age::Future => sweep.clock_anomalies += 1,
            Age::Current => (),
            Age::Expired => sweep.purge.push(key.clone()),
        }
    }
    sweep
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    const GUILD: u64 = 900_000_001;
    const USER: u64 = 900_000_002;
    const AT: i64 = 1_700_000_000;

    fn settings(entries: &[(&str, &str)]) -> RoleMemorySettings {
        RoleMemorySettings::from_lookup(|key| {
            entries
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).into())
        })
        .unwrap()
    }

    fn live() -> RoleMemorySettings {
        settings(&[(KEY_MODE, "live")])
    }

    fn saved(roles: Vec<u64>) -> SavedRecord {
        SavedRecord::new(GUILD, USER, roles, AT, SavedKind::Left).unwrap()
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
            already_held: false,
            exclusive_group: None,
        }
    }

    fn leave(
        kind: LeaveKind,
        roles_at_leave: Option<Vec<u64>>,
        last_known_roles: Option<Vec<u64>>,
    ) -> LeaveFacts {
        LeaveFacts {
            guild: GUILD,
            user: USER,
            is_bot: false,
            kind,
            left_at: AT,
            roles_at_leave,
            last_known_roles,
        }
    }

    fn expected(
        grant: Vec<u64>,
        skipped: Vec<(u64, SkipReason)>,
        blocked: Option<BlockReason>,
    ) -> RestorePlan {
        RestorePlan {
            grant,
            skipped,
            blocked,
        }
    }

    #[test]
    fn settings_table() {
        let defaults = settings(&[]);
        assert_eq!(
            (
                defaults.mode(),
                defaults.ttl_days(),
                defaults.require_verification()
            ),
            (Mode::Off, 365, false)
        );
        for (raw, mode) in [
            ("off", Mode::Off),
            ("", Mode::Off),
            ("LIVE", Mode::Off),
            (" live ", Mode::Off),
            ("shadow", Mode::Shadow),
            ("live", Mode::Live),
        ] {
            assert_eq!(settings(&[(KEY_MODE, raw)]).mode(), mode);
        }
        for (raw, days) in [("1", 1), ("365", 365), ("730", 730)] {
            assert_eq!(settings(&[(KEY_TTL_DAYS, raw)]).ttl_days(), days);
        }
        assert!(settings(&[(KEY_REQUIRE_VERIFICATION, "true")]).require_verification());
        assert!(!settings(&[(KEY_REQUIRE_VERIFICATION, "false")]).require_verification());
        for (key, raw) in [
            (KEY_TTL_DAYS, "0"),
            (KEY_TTL_DAYS, "731"),
            (KEY_TTL_DAYS, ""),
            (KEY_TTL_DAYS, "+1"),
            (KEY_TTL_DAYS, "9999999999999999999999"),
            (KEY_REQUIRE_VERIFICATION, "TRUE"),
            (KEY_REQUIRE_VERIFICATION, " false"),
            (KEY_REQUIRE_VERIFICATION, "1"),
        ] {
            assert_eq!(
                RoleMemorySettings::from_lookup(|k| (k == key).then(|| raw.into()))
                    .unwrap_err()
                    .key(),
                key
            );
        }
        for (key, cap) in [(KEY_ALLOW, 50), (KEY_ALWAYS_RESTORE, 20)] {
            for raw in [
                ",",
                "1,",
                ",1",
                "1,,2",
                "1,+2",
                "1,0",
                "1,２",
                "1,18446744073709551616",
                "1,private-sentinel",
            ] {
                assert_eq!(
                    RoleMemorySettings::from_lookup(|k| (k == key).then(|| raw.into()))
                        .unwrap_err()
                        .key(),
                    key
                );
            }
            let list = (1..=cap)
                .map(|id| id.to_string())
                .collect::<Vec<_>>()
                .join(",");
            let facts = [RoleFacts {
                protected: true,
                ..role(cap)
            }];
            let config = settings(&[(KEY_MODE, "live"), (key, &list)]);
            assert_eq!(
                restore_plan(
                    &saved(vec![cap]),
                    AT,
                    &config,
                    MemberFacts::default(),
                    &facts,
                    false
                )
                .grant,
                vec![cap]
            );
            let too_many = format!("{list},1");
            assert_eq!(
                RoleMemorySettings::from_lookup(|k| (k == key).then(|| too_many.clone()))
                    .unwrap_err()
                    .key(),
                key
            );
        }
    }

    #[test]
    fn record_normalizes_and_rejects_invalid_sets() {
        let record = saved(vec![5, GUILD, 0, 3, 5]);
        assert_eq!(
            (
                record.guild(),
                record.user(),
                record.roles(),
                record.left_at(),
                record.kind()
            ),
            (GUILD, USER, &[3, 5][..], AT, SavedKind::Left)
        );
        assert_eq!(saved(vec![1; 10_000]).roles(), &[1]);
        assert_eq!(saved((1..=250).rev().collect()).roles().len(), 250);
        for (guild, user, roles, code) in [
            (GUILD, USER, vec![0, GUILD], "no_roles"),
            (GUILD, USER, (1..=251).collect(), "too_many_roles"),
            (GUILD, USER, (1..=10_000).collect(), "too_many_roles"),
            (0, USER, vec![5], "invalid_identity"),
            (GUILD, 0, vec![5], "invalid_identity"),
        ] {
            assert_eq!(
                SavedRecord::new(guild, user, roles, AT, SavedKind::Left)
                    .unwrap_err()
                    .code(),
                code
            );
        }
    }

    #[test]
    fn capture_matrix() {
        let prior = saved(vec![9]);
        for existing in [None, Some(&prior)] {
            let preserve = |reason| {
                if existing.is_some() {
                    Capture::KeepExisting(reason)
                } else {
                    Capture::Skip(reason)
                }
            };
            for kind in [LeaveKind::Left, LeaveKind::Kicked, LeaveKind::Banned] {
                let saved_kind = if kind == LeaveKind::Kicked {
                    SavedKind::Kicked
                } else {
                    SavedKind::Left
                };
                for (cached, fallback, outcome) in [
                    (
                        Some(vec![5, GUILD, 3, 5]),
                        Some(vec![7]),
                        Capture::Save(SavedRecord {
                            roles: vec![3, 5],
                            kind: saved_kind,
                            ..prior.clone()
                        }),
                    ),
                    (
                        None,
                        Some(vec![7]),
                        Capture::Save(SavedRecord {
                            roles: vec![7],
                            kind: saved_kind,
                            ..prior.clone()
                        }),
                    ),
                    (None, None, preserve(CaptureReason::RolesUnknown)),
                    (None, Some(vec![]), preserve(CaptureReason::NoRoles)),
                    (
                        Some(vec![]),
                        Some(vec![7]),
                        preserve(CaptureReason::NoRoles),
                    ),
                    (Some(vec![GUILD, 0]), None, preserve(CaptureReason::NoRoles)),
                    (
                        Some((1..=251).collect()),
                        Some(vec![7]),
                        preserve(CaptureReason::TooManyRoles),
                    ),
                ] {
                    let actual = capture(leave(kind, cached, fallback), existing);
                    assert_eq!(
                        actual,
                        if kind == LeaveKind::Banned {
                            Capture::Forget
                        } else {
                            outcome
                        }
                    );
                }
            }
        }
    }

    #[test]
    fn capture_ban_forgets_even_without_roles_and_off() {
        let mut event = leave(LeaveKind::Banned, None, None);
        assert_eq!(
            capture(event.clone(), Some(&saved(vec![9]))),
            Capture::Forget
        );
        event.is_bot = true;
        assert_eq!(settings(&[]).capture(event, None), Capture::Forget);
    }

    #[test]
    fn capture_keep_existing_only_for_matching_identity() {
        let prior = saved(vec![9]);
        let mut event = leave(LeaveKind::Left, None, None);
        assert_eq!(
            capture(event.clone(), Some(&prior)),
            Capture::KeepExisting(CaptureReason::RolesUnknown)
        );
        event.guild += 1;
        assert_eq!(
            capture(event, Some(&prior)),
            Capture::Skip(CaptureReason::RolesUnknown)
        );
        let mut event = leave(LeaveKind::Kicked, Some(vec![]), None);
        event.user += 1;
        assert_eq!(
            capture(event, Some(&prior)),
            Capture::Skip(CaptureReason::NoRoles)
        );
    }

    #[test]
    fn capture_modes_and_bot() {
        let mut event = leave(LeaveKind::Left, Some(vec![9]), None);
        assert_eq!(
            settings(&[]).capture(event.clone(), None),
            Capture::Skip(CaptureReason::Off)
        );
        assert_eq!(
            settings(&[(KEY_MODE, "shadow")]).capture(event.clone(), None),
            Capture::Save(saved(vec![9]))
        );
        event.is_bot = true;
        assert_eq!(capture(event, None), Capture::Skip(CaptureReason::Bot));
    }

    #[test]
    fn restore_skip_order_and_literal_codes() {
        let mut facts = [role(1); 9];
        for (i, fact) in facts.iter_mut().enumerate() {
            *fact = RoleFacts {
                exists: i != 0,
                is_everyone: i <= 1,
                managed: i <= 2,
                at_or_above_bot: i <= 3,
                already_held: i <= 4,
                privileged: i <= 5,
                protected: i <= 6,
                safeword_restricted: i <= 7,
                exclusive_group: Some(1),
                ..role(i as u64 + 1)
            };
        }
        let config = settings(&[(KEY_MODE, "live"), (KEY_ALLOW, "6")]);
        let member = MemberFacts {
            safeword_active: true,
            ..MemberFacts::default()
        };
        let plan = restore_plan(
            &saved((1..=10).rev().collect()),
            AT,
            &config,
            member,
            &facts,
            false,
        );
        assert!(plan.grant.is_empty());
        assert_eq!(plan.blocked, None);
        assert_eq!(
            plan.skipped
                .iter()
                .map(|(id, r)| (*id, r.code()))
                .collect::<Vec<_>>(),
            vec![
                (1, "not_exists"),
                (2, "everyone"),
                (3, "managed"),
                (4, "at_or_above_bot"),
                (5, "already_held"),
                (6, "privileged"),
                (7, "protected"),
                (8, "safeword_restricted"),
                (9, "exclusive_group"),
                (10, "not_exists"),
            ]
        );
    }

    #[test]
    fn exceptions_only_bypass_protected_and_safeword_wins() {
        let config = settings(&[
            (KEY_MODE, "live"),
            (KEY_ALLOW, " 1,1,5,6 "),
            (KEY_ALWAYS_RESTORE, "2,4,7"),
        ]);
        let facts = [
            RoleFacts {
                protected: true,
                ..role(1)
            },
            RoleFacts {
                protected: true,
                ..role(2)
            },
            RoleFacts {
                protected: true,
                ..role(3)
            },
            RoleFacts {
                protected: true,
                safeword_restricted: true,
                ..role(4)
            },
            RoleFacts {
                managed: true,
                ..role(5)
            },
            RoleFacts {
                protected: true,
                privileged: true,
                ..role(6)
            },
            RoleFacts {
                protected: true,
                privileged: true,
                ..role(7)
            },
        ];
        let record = saved((1..=7).collect());
        let member = MemberFacts {
            safeword_active: true,
            ..MemberFacts::default()
        };
        let blocked_roles = vec![
            (3, SkipReason::Protected),
            (4, SkipReason::SafewordRestricted),
            (5, SkipReason::Managed),
            (6, SkipReason::Privileged),
            (7, SkipReason::Privileged),
        ];
        assert_eq!(
            restore_plan(&record, AT, &config, member, &facts, false),
            expected(vec![1, 2], blocked_roles, None)
        );
        assert_eq!(
            restore_plan(&record, AT, &config, MemberFacts::default(), &facts, false).grant,
            vec![1, 2, 4]
        );
    }

    #[test]
    fn exclusive_groups_use_lowest_eligible_and_count_unsaved_held_roles() {
        let grouped = |id, group| RoleFacts {
            exclusive_group: Some(group),
            ..role(id)
        };
        let facts = [
            grouped(5, 2),
            grouped(3, 2),
            grouped(2, 1),
            grouped(1, 1),
            RoleFacts {
                already_held: true,
                ..grouped(99, 2)
            },
            RoleFacts {
                already_held: true,
                ..role(4)
            },
        ];
        let record = saved(vec![5, 4, 3, 2, 1]);
        let config = live();
        let member = MemberFacts::default();
        assert_eq!(
            restore_plan(&record, AT, &config, member, &facts, false),
            expected(
                vec![1],
                vec![
                    (2, SkipReason::ExclusiveGroup),
                    (3, SkipReason::ExclusiveGroup),
                    (4, SkipReason::AlreadyHeld),
                    (5, SkipReason::ExclusiveGroup)
                ],
                None
            )
        );
        assert_eq!(
            restore_plan(&record, AT, &config, member, &facts[..4], false).grant,
            vec![1, 3]
        );
    }

    #[test]
    fn conflicting_duplicate_facts_fail_closed_regardless_of_order() {
        let mut facts = [
            role(1),
            RoleFacts {
                privileged: true,
                ..role(1)
            },
            role(2),
            role(2),
        ];
        let record = saved(vec![1, 2]);
        let config = live();
        for _ in 0..2 {
            assert_eq!(
                restore_plan(&record, AT, &config, MemberFacts::default(), &facts, false),
                expected(vec![2], vec![(1, SkipReason::NotExists)], None)
            );
            facts.reverse();
        }
    }

    #[test]
    fn restore_ttl_exact_edge_and_extremes() {
        let config = live();
        for (left_at, now, grant, block) in [
            (AT, AT + 365 * DAY, vec![1], None),
            (AT, AT + 365 * DAY + 1, vec![], Some(BlockReason::Expired)),
            (AT, AT - 1, vec![], Some(BlockReason::Clock)),
            (i64::MIN, i64::MAX, vec![], Some(BlockReason::Expired)),
            (i64::MAX, i64::MIN, vec![], Some(BlockReason::Clock)),
            (i64::MIN, i64::MIN, vec![1], None),
        ] {
            let record = SavedRecord::new(GUILD, USER, vec![1], left_at, SavedKind::Left).unwrap();
            assert_eq!(
                restore_plan(
                    &record,
                    now,
                    &config,
                    MemberFacts::default(),
                    &[role(1)],
                    false
                ),
                expected(grant, vec![], block)
            );
        }
    }

    #[test]
    fn verification_gate_and_modes() {
        let record = saved(vec![1]);
        let plan = |config: &RoleMemorySettings, pass| {
            restore_plan(
                &record,
                AT,
                config,
                MemberFacts::default(),
                &[role(1)],
                pass,
            )
        };
        for (mode, require, pass, granted, block) in [
            ("off", "false", true, vec![], Some(BlockReason::Off)),
            (
                "live",
                "true",
                false,
                vec![],
                Some(BlockReason::VerificationPending),
            ),
            (
                "shadow",
                "true",
                false,
                vec![],
                Some(BlockReason::VerificationPending),
            ),
            ("live", "true", true, vec![1], None),
            ("shadow", "true", true, vec![1], None),
            ("live", "false", false, vec![1], None),
            ("shadow", "false", false, vec![1], None),
        ] {
            let config = settings(&[(KEY_MODE, mode), (KEY_REQUIRE_VERIFICATION, require)]);
            assert_eq!(plan(&config, pass), expected(granted, vec![], block));
        }
    }

    #[test]
    fn bot_and_banned_members_never_get_grants() {
        for (member, code) in [
            (
                MemberFacts {
                    is_bot: true,
                    ..MemberFacts::default()
                },
                "bot",
            ),
            (
                MemberFacts {
                    banned: true,
                    ..MemberFacts::default()
                },
                "banned",
            ),
        ] {
            let plan = restore_plan(&saved(vec![1]), AT, &live(), member, &[role(1)], true);
            assert!(plan.grant.is_empty() && plan.skipped.is_empty());
            assert_eq!(plan.blocked.map(BlockReason::code), Some(code));
        }
    }

    #[test]
    fn sweep_uses_same_strict_ttl_and_reports_clock_anomalies() {
        let config = live();
        let rows = [
            ("edge", AT - 365 * DAY),
            ("expired", AT - 365 * DAY - 1),
            ("future", AT + 1),
            ("oldest", i64::MIN),
            ("latest", i64::MAX),
        ];
        assert_eq!(
            sweep_expired(&rows, AT, &config),
            ExpirySweep {
                purge: vec!["expired", "oldest"],
                clock_anomalies: 2
            }
        );
        assert_eq!(
            sweep_expired(&rows, i64::MIN, &config),
            ExpirySweep {
                purge: vec![],
                clock_anomalies: 4
            }
        );
        assert_eq!(
            sweep_expired(&rows, i64::MAX, &config),
            ExpirySweep {
                purge: vec!["edge", "expired", "future", "oldest"],
                clock_anomalies: 0
            }
        );
        let one_day = settings(&[(KEY_TTL_DAYS, "1")]);
        assert_eq!(
            sweep_expired(&[(1, AT - DAY), (2, AT - DAY - 1)], AT, &one_day).purge,
            vec![2]
        );
    }

    #[test]
    fn seeded_restore_invariants() {
        let mut state = 0x5231_2026_u64;
        let mut draw = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            state >> 32
        };
        let config = settings(&[
            (KEY_MODE, "live"),
            (KEY_ALLOW, "1,3,5"),
            (KEY_ALWAYS_RESTORE, "2,4,6"),
        ]);
        let mut saw_grant = false;
        for _ in 0..10_000 {
            let mut facts = Vec::new();
            let mut saved_ids = vec![1];
            let count = 1 + draw() % 48;
            for id in (1..=count).rev() {
                let bits = draw();
                if bits & 1 == 0 {
                    saved_ids.push(id);
                }
                facts.push(RoleFacts {
                    privileged: bits & 2 != 0,
                    already_held: bits & 12 == 12,
                    protected: bits & 16 != 0,
                    safeword_restricted: bits & 32 != 0,
                    exclusive_group: (bits & 64 != 0).then_some((bits >> 7) as u32 % 5),
                    ..role(id)
                });
            }
            let record = saved(saved_ids);
            let member = MemberFacts {
                safeword_active: draw() & 1 != 0,
                banned: draw() % 13 == 0,
                ..MemberFacts::default()
            };
            let plan = restore_plan(&record, AT, &config, member, &facts, true);
            saw_grant |= !plan.grant.is_empty();
            assert!(!member.banned || plan.grant.is_empty());
            assert!(plan.grant.windows(2).all(|pair| pair[0] < pair[1]));
            let mut groups: BTreeSet<_> = facts
                .iter()
                .filter(|f| f.already_held)
                .filter_map(|f| f.exclusive_group)
                .collect();
            for id in plan.grant {
                assert!(record.roles().contains(&id));
                let fact = facts.iter().find(|fact| fact.id == id).unwrap();
                assert!(!fact.privileged && !fact.already_held);
                if let Some(group) = fact.exclusive_group {
                    assert!(groups.insert(group));
                }
            }
        }
        assert!(saw_grant, "invariants must exercise grants");
    }

    #[test]
    fn large_facts_input_still_grants_at_most_250() {
        let facts: Vec<_> = (1..=10_000).rev().map(role).collect();
        assert_eq!(
            restore_plan(
                &saved((1..=250).rev().collect()),
                AT,
                &live(),
                MemberFacts::default(),
                &facts,
                false
            )
            .grant,
            (1..=250).collect::<Vec<_>>()
        );
    }

    #[test]
    fn diagnostic_sentinels_and_stable_codes() {
        let record = saved(vec![988_000_777]);
        assert_eq!(format!("{record:?}"), "SavedRecord { role_count: 1 }");
        assert_eq!(format!("{record:#?}"), "SavedRecord { role_count: 1 }");
        assert_eq!(
            format!("{:?}", Capture::Save(record)),
            "Save(SavedRecord { role_count: 1 })"
        );
        let plan = expected(
            vec![988_000_777],
            vec![(988_000_778, SkipReason::Managed)],
            None,
        );
        assert!(!format!("{plan:#?}").contains("98800077"));
        let config = settings(&[(KEY_ALLOW, "988000777")]);
        assert!(!format!("{config:#?}").contains("988000777"));
        let sweep = ExpirySweep {
            purge: vec!["private-sentinel"],
            clock_anomalies: 1,
        };
        assert!(!format!("{sweep:#?}").contains("private-sentinel"));
        let err = RoleMemorySettings::from_lookup(|k| {
            (k == KEY_ALLOW).then(|| "private-sentinel".into())
        })
        .unwrap_err();
        assert_eq!(err.to_string(), KEY_ALLOW);
        assert!(!format!("{err:?}").contains("private-sentinel"));
        assert_eq!(
            [
                BlockReason::Off,
                BlockReason::Clock,
                BlockReason::Expired,
                BlockReason::VerificationPending,
                BlockReason::Bot,
                BlockReason::Banned
            ]
            .map(BlockReason::code),
            [
                "off",
                "clock",
                "expired",
                "verification_pending",
                "bot",
                "banned"
            ]
        );
        assert_eq!(
            [
                CaptureReason::Off,
                CaptureReason::Bot,
                CaptureReason::InvalidIdentity,
                CaptureReason::RolesUnknown,
                CaptureReason::NoRoles,
                CaptureReason::TooManyRoles
            ]
            .map(CaptureReason::code),
            [
                "off",
                "bot",
                "invalid_identity",
                "roles_unknown",
                "no_roles",
                "too_many_roles"
            ]
        );
    }
}
