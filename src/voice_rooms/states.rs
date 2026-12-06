//! Pure voice-room state and setup decisions.

use std::{collections::BTreeMap, fmt};

use super::repository::RoomRow;
use super::{config, policy};
use crate::settings::{parse_duration_secs, parse_id_list, Mode, SettingError};

const MAX_PENDING: usize = 10;
const MAX_OVERRIDE_ROLES: usize = 10;
const REQUEST_LIFETIME_SECS: i64 = 120;
// Owner decision Q5: `VC_*` is the only voice-room key family; the unprefixed names these
// replaced (`SETUP_TIMEOUT_SECS`, `JOIN_REQUEST_COOLDOWN_SECS`, `VOICE_OVERRIDE_ROLE_IDS`) are
// not read and have no alias. All three are registered in `KNOWN_KEYS`.
const KEY_SETUP_TIMEOUT: &str = "VC_SETUP_TIMEOUT_SECS";
const KEY_JOIN_COOLDOWN: &str = "VC_JOIN_REQUEST_COOLDOWN_SECS";
const KEY_OVERRIDE_ROLES: &str = "VC_OVERRIDE_ROLE_IDS";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RoomFlags {
    pub looking_for_more: bool,
    pub ask_to_join: bool,
    pub do_not_disturb: bool,
    pub nsfw: bool,
    pub high_quality: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RoomView {
    flags: RoomFlags,
    owner: u64,
    locked: bool,
    user_limit: u32,
    pub bitrate_request: u32,
}

impl RoomView {
    /// Use the stored owner, lock and limit; the new flags never overwrite those facts.
    pub fn new(row: &RoomRow, mut flags: RoomFlags, bitrate_request: u32) -> Self {
        if flags.do_not_disturb {
            flags.looking_for_more = false;
        }
        Self {
            flags,
            owner: row.owner,
            locked: row.locked,
            user_limit: row.user_limit,
            bitrate_request,
        }
    }

    pub fn flags(&self) -> RoomFlags {
        self.flags
    }

    // Same authority as VR4: current owner row or a current deputy row, not role permissions.
    // `deputies` comes from repository::deputies at the I/O boundary; don't fall back to cached
    // deputies on a read failure. VR4's command authority helper itself performs I/O.
    fn may_manage(&self, actor: u64, deputies: &[u64]) -> bool {
        actor != 0 && (actor == self.owner || deputies.contains(&actor))
    }
}

impl fmt::Debug for RoomView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RoomView")
            .field("flags", &self.flags)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateButton {
    Looking,
    AskToJoin,
    DoNotDisturb,
    Nsfw,
    HighQuality,
    NameRoom,
    Done,
}

impl StateButton {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Looking => "looking",
            Self::AskToJoin => "ask_to_join",
            Self::DoNotDisturb => "do_not_disturb",
            Self::Nsfw => "nsfw",
            Self::HighQuality => "high_quality",
            Self::NameRoom => "name_room",
            Self::Done => "done",
        }
    }
}

#[derive(PartialEq, Eq)]
pub enum Outcome {
    Refused(Refusal),
    Updated {
        flags: RoomFlags,
        cleared: Option<StateButton>,
        granted_bitrate: Option<u32>,
    },
    OpenNameModal,
    Done,
    Rename {
        name: String,
    },
    KeepDefaultName,
    Unchanged,
    DirectJoin,
    Requested,
    GrantConnect {
        requester: u64,
    },
    Denied,
}

impl Outcome {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Refused(reason) => reason.code(),
            Self::Updated { .. } => "updated",
            Self::OpenNameModal => "open_name_modal",
            Self::Done => "done",
            Self::Rename { .. } => "rename",
            Self::KeepDefaultName => "keep_default_name",
            Self::Unchanged => "unchanged",
            Self::DirectJoin => "direct_join",
            Self::Requested => "requested",
            Self::GrantConnect { .. } => "grant_connect",
            Self::Denied => "denied",
        }
    }
}

impl fmt::Debug for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = f.debug_struct("Outcome");
        out.field("code", &self.code());
        if let Self::Updated { flags, cleared, .. } = self {
            out.field("flags", flags)
                .field("cleared", &cleared.map(StateButton::code));
        }
        out.finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    NotOwner,
    AgeAccessRequired,
    SetupNotStarted,
    AlreadyNamed,
    InvalidName,
    InvalidRequester,
    MemberBlocked,
    AccessUnknown,
    RequestRequired,
    RequestsClosed,
    Locked,
    DoNotDisturb,
    RoomFull,
    AlreadyPending,
    Cooldown,
    QueueFull,
    NotPending,
    PermitIneligible,
}

impl Refusal {
    pub const fn code(self) -> &'static str {
        match self {
            Self::NotOwner => "not_owner",
            Self::AgeAccessRequired => "age_access_required",
            Self::SetupNotStarted => "setup_not_started",
            Self::AlreadyNamed => "already_named",
            Self::InvalidName => "invalid_name",
            Self::InvalidRequester => "invalid_requester",
            Self::MemberBlocked => "member_blocked",
            Self::AccessUnknown => "access_unknown",
            Self::RequestRequired => "request_required",
            Self::RequestsClosed => "requests_closed",
            Self::Locked => "locked",
            Self::DoNotDisturb => "do_not_disturb",
            Self::RoomFull => "room_full",
            Self::AlreadyPending => "already_pending",
            Self::Cooldown => "cooldown",
            Self::QueueFull => "queue_full",
            Self::NotPending => "not_pending",
            Self::PermitIneligible => "permit_ineligible",
        }
    }
}

pub fn press(room: &RoomView, button: StateButton, actor: u64, facts: PressFacts<'_>) -> Outcome {
    if !room.may_manage(actor, facts.deputies) {
        return Outcome::Refused(Refusal::NotOwner);
    }
    let mut flags = room.flags;
    let mut cleared = None;
    let mut granted_bitrate = None;
    let enabled = facts.enabled;
    match button {
        StateButton::Looking => {
            flags.looking_for_more = enabled;
            if enabled && flags.do_not_disturb {
                flags.do_not_disturb = false;
                cleared = Some(StateButton::DoNotDisturb);
            }
        }
        StateButton::AskToJoin => flags.ask_to_join = enabled,
        StateButton::DoNotDisturb => {
            flags.do_not_disturb = enabled;
            if enabled && flags.looking_for_more {
                flags.looking_for_more = false;
                cleared = Some(StateButton::Looking);
            }
        }
        StateButton::Nsfw => {
            if enabled && facts.owner_has_age_access != AgeAccess::Yes {
                return Outcome::Refused(Refusal::AgeAccessRequired);
            }
            flags.nsfw = enabled;
        }
        StateButton::HighQuality => {
            flags.high_quality = enabled;
            if enabled {
                granted_bitrate = Some(room.bitrate_request.min(facts.max_bitrate));
            }
        }
        StateButton::NameRoom => return Outcome::OpenNameModal,
        StateButton::Done => return Outcome::Done,
    }
    Outcome::Updated {
        flags,
        cleared,
        granted_bitrate,
    }
}

pub struct PressFacts<'a> {
    pub deputies: &'a [u64],
    /// Desired value encoded by the rendered button, not XOR of the current state.
    pub enabled: bool,
    pub owner_has_age_access: AgeAccess,
    pub max_bitrate: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgeAccess {
    Yes,
    No,
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Setup {
    Created { at: i64 },
    AwaitingName { since: i64 },
    Named,
    TimedOut,
}

impl fmt::Debug for Setup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Created { .. } => "created",
            Self::AwaitingName { .. } => "awaiting_name",
            Self::Named => "named",
            Self::TimedOut => "timed_out",
        })
    }
}

impl Setup {
    pub fn begin(&mut self) {
        if let Self::Created { at } = *self {
            *self = Self::AwaitingName { since: at };
        }
    }

    pub fn submit_name(
        &mut self,
        raw: &str,
        room: &RoomView,
        actor: u64,
        deputies: &[u64],
    ) -> Outcome {
        if !room.may_manage(actor, deputies) {
            return Outcome::Refused(Refusal::NotOwner);
        }
        match self {
            Self::Created { .. } => return Outcome::Refused(Refusal::SetupNotStarted),
            Self::Named => return Outcome::Refused(Refusal::AlreadyNamed),
            Self::AwaitingName { .. } | Self::TimedOut => {}
        }
        if raw.chars().take(policy::MAX_NAME_CHARS + 1).count() > policy::MAX_NAME_CHARS {
            return Outcome::Refused(Refusal::InvalidName);
        }
        let name = policy::sanitize_name(raw, "");
        // An alternate fallback distinguishes an empty cleaned input from a literal default name.
        if name == policy::DEFAULT_ROOM_NAME && policy::sanitize_name(raw, "Room") != name {
            return Outcome::Refused(Refusal::InvalidName);
        }
        *self = Self::Named;
        Outcome::Rename { name }
    }

    pub fn tick(&mut self, now: i64, settings: &Settings) -> Outcome {
        let since = match *self {
            Self::Created { at } => at,
            Self::AwaitingName { since } => since,
            Self::Named | Self::TimedOut => return Outcome::Unchanged,
        };
        if elapsed(now, since, settings.setup_timeout_secs) {
            *self = Self::TimedOut;
            Outcome::KeepDefaultName
        } else {
            Outcome::Unchanged
        }
    }
}

fn elapsed(now: i64, since: i64, secs: i64) -> bool {
    now.saturating_sub(since) >= secs
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Override {
    None,
    Staff,
    MusicBot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberAccess {
    Clear,
    Banned,
    Rejected,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JoinFacts {
    pub access: MemberAccess,
    pub age_access: AgeAccess,
    pub override_role: Override,
    pub occupants: u32,
    /// A current explicit CONNECT grant, not the category's default permission.
    pub has_connect_grant: bool,
}

fn check_member(room: &RoomView, facts: JoinFacts) -> Result<(), Refusal> {
    match facts.access {
        MemberAccess::Clear => {}
        MemberAccess::Banned | MemberAccess::Rejected => return Err(Refusal::MemberBlocked),
        MemberAccess::Unknown => return Err(Refusal::AccessUnknown),
    }
    if room.flags.nsfw
        && facts.age_access != AgeAccess::Yes
        && facts.override_role != Override::Staff
    {
        return Err(Refusal::AgeAccessRequired);
    }
    Ok(())
}

/// Evaluate VC2 restrictions in addition to, not in place of, base Discord access.
pub fn direct_join(room: &RoomView, facts: JoinFacts) -> Outcome {
    if let Err(reason) = check_member(room, facts) {
        return Outcome::Refused(reason);
    }
    if facts.override_role != Override::None {
        return Outcome::DirectJoin;
    }
    if !facts.has_connect_grant {
        if room.flags.ask_to_join {
            return Outcome::Refused(Refusal::RequestRequired);
        }
        if room.flags.do_not_disturb {
            return Outcome::Refused(Refusal::DoNotDisturb);
        }
        if room.locked {
            return Outcome::Refused(Refusal::Locked);
        }
    }
    if room.user_limit != 0 && facts.occupants >= room.user_limit {
        return Outcome::Refused(Refusal::RoomFull);
    }
    Outcome::DirectJoin
}

/// One queue per room. Times and requester IDs are never logged by the core.
#[derive(Clone)]
pub struct Pending {
    requests: BTreeMap<u64, i64>,
    denied: BTreeMap<u64, i64>,
    cooldown_secs: i64,
}

impl fmt::Debug for Pending {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pending")
            .field("requests", &self.requests.len())
            .field("cooldowns", &self.denied.len())
            .finish()
    }
}

#[derive(Clone, Copy)]
pub struct ReviewFacts<'a> {
    pub actor: u64,
    pub deputies: &'a [u64],
    pub now: i64,
}

pub fn request_join(
    room: &RoomView,
    requester: u64,
    now: i64,
    pending: &mut Pending,
    facts: JoinFacts,
) -> Outcome {
    if !room.flags.ask_to_join {
        return Outcome::Refused(Refusal::RequestsClosed);
    }
    if requester == 0 || requester == room.owner {
        return Outcome::Refused(Refusal::InvalidRequester);
    }
    if let Err(reason) = check_member(room, facts) {
        return Outcome::Refused(reason);
    }
    pending.expire_requests(now);
    if pending.requests.contains_key(&requester) {
        return Outcome::Refused(Refusal::AlreadyPending);
    }
    if pending.denied.contains_key(&requester) {
        return Outcome::Refused(Refusal::Cooldown);
    }
    if pending.requests.len() >= MAX_PENDING {
        return Outcome::Refused(Refusal::QueueFull);
    }
    pending.requests.insert(requester, now);
    Outcome::Requested
}

impl Pending {
    pub fn new(settings: &Settings) -> Self {
        Self {
            requests: BTreeMap::new(),
            denied: BTreeMap::new(),
            cooldown_secs: settings.join_request_cooldown_secs,
        }
    }

    pub fn len(&self) -> usize {
        self.requests.len()
    }

    pub fn is_empty(&self) -> bool {
        self.requests.is_empty()
    }

    /// Clears stale requests and cooldowns. Returns the count of expired requests only.
    pub fn expire_requests(&mut self, now: i64) -> usize {
        let before = self.requests.len();
        self.requests
            .retain(|_, at| !elapsed(now, *at, REQUEST_LIFETIME_SECS));
        self.denied
            .retain(|_, at| !elapsed(now, *at, self.cooldown_secs));
        before - self.requests.len()
    }

    fn review(
        &mut self,
        room: &RoomView,
        requester: u64,
        review: ReviewFacts<'_>,
    ) -> Result<(), Refusal> {
        if !room.may_manage(review.actor, review.deputies) {
            return Err(Refusal::NotOwner);
        }
        self.expire_requests(review.now);
        if self
            .requests
            .get(&requester)
            .is_none_or(|at| *at > review.now)
        {
            return Err(Refusal::NotPending);
        }
        Ok(())
    }

    /// Recheck current VR3/VR4 facts, including the runtime's permit eligibility verdict.
    pub fn approve(
        &mut self,
        room: &RoomView,
        requester: u64,
        review: ReviewFacts<'_>,
        facts: JoinFacts,
        permit_eligible: bool,
    ) -> Outcome {
        if let Err(reason) = self.review(room, requester, review) {
            return Outcome::Refused(reason);
        }
        if !room.flags.ask_to_join {
            return Outcome::Refused(Refusal::RequestsClosed);
        }
        if requester == room.owner {
            return Outcome::Refused(Refusal::InvalidRequester);
        }
        if let Err(reason) = check_member(room, facts) {
            return Outcome::Refused(reason);
        }
        if !permit_eligible {
            return Outcome::Refused(Refusal::PermitIneligible);
        }
        self.requests.remove(&requester);
        Outcome::GrantConnect { requester }
    }

    pub fn deny(&mut self, room: &RoomView, requester: u64, review: ReviewFacts<'_>) -> Outcome {
        if let Err(reason) = self.review(room, requester, review) {
            return Outcome::Refused(reason);
        }
        self.requests.remove(&requester);
        self.denied.insert(requester, review.now);
        Outcome::Denied
    }
}

#[derive(Clone, Default)]
pub struct OverrideRoles {
    staff: Vec<u64>,
    music_bot: Vec<u64>,
}

impl fmt::Debug for OverrideRoles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OverrideRoles")
            .field("staff", &self.staff.len())
            .field("music_bot", &self.music_bot.len())
            .finish()
    }
}

impl OverrideRoles {
    pub fn classify(&self, roles: &[u64]) -> Override {
        if self.staff.iter().any(|id| roles.contains(id)) {
            Override::Staff
        } else if self.music_bot.iter().any(|id| roles.contains(id)) {
            Override::MusicBot
        } else {
            Override::None
        }
    }

    fn parse(raw: Option<&str>) -> Result<Self, SettingsError> {
        let raw = raw.unwrap_or_default().trim();
        let list = |raw| {
            parse_id_list(KEY_OVERRIDE_ROLES, Some(raw))
                .map_err(|err| SettingsError::from_parse(KEY_OVERRIDE_ROLES, err))
        };
        let mut roles = Self::default();
        if raw.contains([':', ';']) {
            let mut staff = None;
            let mut music_bot = None;
            for group in raw.split(';') {
                let Some((label, ids)) = group.split_once(':') else {
                    return Err(SettingsError::unreadable(KEY_OVERRIDE_ROLES));
                };
                let slot = match label.trim() {
                    "staff" if staff.is_none() => &mut staff,
                    "music_bot" if music_bot.is_none() => &mut music_bot,
                    _ => return Err(SettingsError::unreadable(KEY_OVERRIDE_ROLES)),
                };
                *slot = Some(list(ids)?);
            }
            roles.staff = staff.unwrap_or_default();
            roles.music_bot = music_bot.unwrap_or_default();
        } else {
            // An unclassified override never receives the staff-only age exception.
            roles.music_bot = list(raw)?;
        }
        if roles.staff.len() + roles.music_bot.len() > MAX_OVERRIDE_ROLES {
            return Err(SettingsError {
                key: KEY_OVERRIDE_ROLES,
                kind: SettingsErrorKind::OutOfRange,
            });
        }
        Ok(roles)
    }
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub mode: Mode,
    pub overrides: OverrideRoles,
    setup_timeout_secs: i64,
    join_request_cooldown_secs: i64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: Mode::Off,
            overrides: OverrideRoles::default(),
            setup_timeout_secs: 120,
            join_request_cooldown_secs: 60,
        }
    }
}

impl Settings {
    pub fn from_lookup(
        lookup: impl Fn(&str) -> Option<String>,
        guild_id: Option<u64>,
    ) -> Result<Self, SettingsError> {
        let inherited = config::load(&lookup, guild_id);
        if let Some(error) = inherited.error {
            let kind = match error.kind() {
                config::ConfigErrorKind::OutOfRange => SettingsErrorKind::OutOfRange,
                config::ConfigErrorKind::Unreadable => SettingsErrorKind::Unreadable,
            };
            return Err(SettingsError {
                key: error.key(),
                kind,
            });
        }
        let defaults = Self::default();
        let duration = |key: &'static str, min, max, default| {
            match parse_duration_secs(key, lookup(key).as_deref(), min, max) {
                Ok(value) => Ok(value as i64), // both callers bound max well below i64::MAX
                Err(SettingError::Unset(_)) => Ok(default),
                Err(error) => Err(SettingsError::from_parse(key, error)),
            }
        };
        Ok(Self {
            mode: inherited.settings.mode(),
            setup_timeout_secs: duration(KEY_SETUP_TIMEOUT, 30, 900, defaults.setup_timeout_secs)?,
            join_request_cooldown_secs: duration(
                KEY_JOIN_COOLDOWN,
                10,
                3600,
                defaults.join_request_cooldown_secs,
            )?,
            overrides: OverrideRoles::parse(lookup(KEY_OVERRIDE_ROLES).as_deref())?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsErrorKind {
    Unreadable,
    OutOfRange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsError {
    pub key: &'static str,
    pub kind: SettingsErrorKind,
}

impl SettingsError {
    fn unreadable(key: &'static str) -> Self {
        Self {
            key,
            kind: SettingsErrorKind::Unreadable,
        }
    }
    fn from_parse(key: &'static str, error: SettingError) -> Self {
        let kind = match error {
            SettingError::OutOfRange(_) => SettingsErrorKind::OutOfRange,
            _ => SettingsErrorKind::Unreadable,
        };
        Self { key, kind }
    }
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: {}",
            self.key,
            match self.kind {
                SettingsErrorKind::Unreadable => "unreadable",
                SettingsErrorKind::OutOfRange => "out_of_range",
            }
        )
    }
}

impl std::error::Error for SettingsError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn room() -> RoomView {
        RoomView::new(
            &RoomRow {
                owner: 1,
                channel: 10,
                guild: 20,
                locked: false,
                user_limit: 0,
                created_at: 0,
            },
            RoomFlags::default(),
            96_000,
        )
    }

    #[test]
    fn owner_can_enable_looking() {
        assert_eq!(
            press(
                &room(),
                StateButton::Looking,
                1,
                PressFacts {
                    deputies: &[],
                    enabled: true,
                    owner_has_age_access: AgeAccess::Unknown,
                    max_bitrate: 64_000,
                },
            ),
            Outcome::Updated {
                flags: RoomFlags {
                    looking_for_more: true,
                    ..RoomFlags::default()
                },
                cleared: None,
                granted_bitrate: None,
            }
        );
    }

    const BUTTONS: [StateButton; 7] = [
        StateButton::Looking,
        StateButton::AskToJoin,
        StateButton::DoNotDisturb,
        StateButton::Nsfw,
        StateButton::HighQuality,
        StateButton::NameRoom,
        StateButton::Done,
    ];

    fn buttons(enabled: bool, age: AgeAccess, max_bitrate: u32) -> PressFacts<'static> {
        PressFacts {
            deputies: &[2, 0],
            enabled,
            owner_has_age_access: age,
            max_bitrate,
        }
    }

    fn member() -> JoinFacts {
        JoinFacts {
            access: MemberAccess::Clear,
            age_access: AgeAccess::Unknown,
            override_role: Override::None,
            occupants: 1,
            has_connect_grant: false,
        }
    }

    fn ask_room() -> RoomView {
        let mut room = room();
        room.flags.ask_to_join = true;
        room
    }

    fn reviewer(actor: u64, now: i64) -> ReviewFacts<'static> {
        ReviewFacts {
            actor,
            now,
            deputies: &[2],
        }
    }

    #[test]
    fn button_codes_and_authority() {
        assert_eq!(
            BUTTONS.map(StateButton::code),
            [
                "looking",
                "ask_to_join",
                "do_not_disturb",
                "nsfw",
                "high_quality",
                "name_room",
                "done"
            ]
        );
        let room = room();
        for button in BUTTONS {
            for actor in [0, 3] {
                assert_eq!(
                    press(&room, button, actor, buttons(true, AgeAccess::Yes, 96_000)).code(),
                    "not_owner"
                );
            }
        }
        assert_eq!(
            press(
                &room,
                StateButton::NameRoom,
                2,
                buttons(true, AgeAccess::No, 0)
            )
            .code(),
            "open_name_modal"
        );
        assert_eq!(
            press(&room, StateButton::Done, 1, buttons(true, AgeAccess::No, 0)).code(),
            "done"
        );
    }

    #[test]
    fn desired_toggles_are_idempotent_and_conflicts_clear_both_ways() {
        let mut room = ask_room();
        room.flags.looking_for_more = true;
        for (button, expected_looking, expected_dnd, cleared) in [
            (StateButton::DoNotDisturb, false, true, StateButton::Looking),
            (StateButton::Looking, true, false, StateButton::DoNotDisturb),
        ] {
            let flags = RoomFlags {
                looking_for_more: expected_looking,
                do_not_disturb: expected_dnd,
                ask_to_join: true,
                ..RoomFlags::default()
            };
            assert_eq!(
                press(&room, button, 2, buttons(true, AgeAccess::No, 0)),
                Outcome::Updated {
                    flags,
                    cleared: Some(cleared),
                    granted_bitrate: None
                }
            );
            room.flags = flags;
            assert_eq!(
                press(&room, button, 2, buttons(true, AgeAccess::No, 0)),
                Outcome::Updated {
                    flags,
                    cleared: None,
                    granted_bitrate: None
                }
            );
        }
        for (on, expected) in [(true, "request_required"), (false, "direct_join")] {
            let Outcome::Updated { flags, .. } = press(
                &room,
                StateButton::AskToJoin,
                1,
                buttons(on, AgeAccess::No, 0),
            ) else {
                panic!("not updated")
            };
            room.flags = flags;
            assert_eq!(direct_join(&room, member()).code(), expected);
        }
    }

    #[test]
    fn conflicting_stored_flags_keep_dnd_through_high_quality_press() {
        let room = RoomView::new(
            &RoomRow {
                owner: 1,
                channel: 10,
                guild: 20,
                locked: false,
                user_limit: 0,
                created_at: 0,
            },
            RoomFlags {
                looking_for_more: true,
                do_not_disturb: true,
                ..RoomFlags::default()
            },
            96_000,
        );
        let projected = RoomFlags {
            looking_for_more: false,
            do_not_disturb: true,
            ..RoomFlags::default()
        };
        assert_eq!(room.flags(), projected);
        assert_eq!(
            press(
                &room,
                StateButton::HighQuality,
                1,
                buttons(true, AgeAccess::Unknown, 64_000)
            ),
            Outcome::Updated {
                flags: RoomFlags {
                    high_quality: true,
                    ..projected
                },
                cleared: None,
                granted_bitrate: Some(64_000)
            }
        );
    }

    #[test]
    fn owner_age_and_bitrate_checks() {
        let mut room = room();
        for (age, code) in [
            (AgeAccess::No, "age_access_required"),
            (AgeAccess::Unknown, "age_access_required"),
            (AgeAccess::Yes, "updated"),
        ] {
            let outcome = press(&room, StateButton::Nsfw, 2, buttons(true, age, 0));
            assert_eq!(outcome.code(), code);
            if let Outcome::Updated { flags, .. } = outcome {
                assert!(flags.nsfw);
            }
        }
        room.flags.nsfw = true;
        assert_eq!(
            press(
                &room,
                StateButton::Nsfw,
                1,
                buttons(false, AgeAccess::Unknown, 0)
            ),
            Outcome::Updated {
                flags: RoomFlags::default(),
                cleared: None,
                granted_bitrate: None
            }
        );
        for (max, granted) in [(0, 0), (95_999, 95_999), (96_000, 96_000), (96_001, 96_000)] {
            assert_eq!(
                press(
                    &room,
                    StateButton::HighQuality,
                    2,
                    buttons(true, AgeAccess::No, max)
                ),
                Outcome::Updated {
                    flags: RoomFlags {
                        high_quality: true,
                        nsfw: true,
                        ..RoomFlags::default()
                    },
                    cleared: None,
                    granted_bitrate: Some(granted)
                }
            );
        }
    }

    #[test]
    fn setup_timeout_and_single_late_name() {
        let room = room();
        let settings = Settings::default();
        let mut setup = Setup::Created { at: 10 };
        assert_eq!(
            setup.submit_name("Study", &room, 1, &[]).code(),
            "setup_not_started"
        );
        setup.begin();
        assert_eq!(setup, Setup::AwaitingName { since: 10 });
        assert_eq!(setup.tick(129, &settings).code(), "unchanged");
        assert_eq!(setup.tick(130, &settings).code(), "keep_default_name");
        setup.begin();
        assert_eq!(setup, Setup::TimedOut);
        assert_eq!(setup.tick(i64::MAX, &settings).code(), "unchanged");
        for invalid in [
            "",
            "  ",
            "😃",
            "<@123>",
            "https://example.com",
            &"x".repeat(101),
            &"x".repeat(10_000),
        ] {
            assert_eq!(
                setup.submit_name(invalid, &room, 1, &[]).code(),
                "invalid_name"
            );
            assert_eq!(setup, Setup::TimedOut);
        }
        assert_eq!(
            setup.submit_name("Study", &room, 3, &[2]).code(),
            "not_owner"
        );
        assert_eq!(
            setup.submit_name(" Study  😃 nook ", &room, 2, &[2]),
            Outcome::Rename {
                name: "Study nook".into()
            }
        );
        assert_eq!(
            setup.submit_name("Again", &room, 1, &[]).code(),
            "already_named"
        );
        setup.begin();
        setup.tick(i64::MAX, &settings);
        assert_eq!(setup, Setup::Named);
        let mut extreme = Setup::Created { at: i64::MAX };
        assert_eq!(extreme.tick(i64::MIN, &settings).code(), "unchanged");
        assert_eq!(extreme.tick(i64::MAX, &settings).code(), "unchanged");
        extreme = Setup::Created { at: i64::MIN };
        assert_eq!(
            extreme.tick(i64::MAX, &settings).code(),
            "keep_default_name"
        );
        assert_eq!(
            extreme.submit_name("Voice Room", &room, 1, &[]),
            Outcome::Rename {
                name: "Voice Room".into()
            }
        );
        let mut awaiting = Setup::AwaitingName { since: 0 };
        let max = "é".repeat(100);
        assert_eq!(
            awaiting.submit_name(&max, &room, 1, &[]),
            Outcome::Rename { name: max.clone() }
        );
    }

    #[test]
    fn queue_cap_duplicate_cooldown_and_expiry() {
        let room = ask_room();
        let mut pending = Pending::new(&Settings::default());
        for requester in 10..20 {
            assert_eq!(
                request_join(&room, requester, 0, &mut pending, member()).code(),
                "requested"
            );
        }
        assert_eq!(pending.len(), 10);
        assert_eq!(
            request_join(&room, 20, 0, &mut pending, member()).code(),
            "queue_full"
        );
        assert_eq!(
            request_join(&room, 19, 0, &mut pending, member()).code(),
            "already_pending"
        );
        assert_eq!(pending.deny(&room, 10, reviewer(3, 0)).code(), "not_owner");
        assert_eq!(pending.deny(&room, 10, reviewer(2, 0)).code(), "denied");
        assert_eq!(
            request_join(&room, 20, 0, &mut pending, member()).code(),
            "requested"
        );
        assert_eq!(
            request_join(&room, 10, 59, &mut pending, member()).code(),
            "cooldown"
        );
        assert_eq!(pending.expire_requests(119), 0);
        assert_eq!(pending.expire_requests(120), 10);
        assert_eq!(
            pending
                .approve(&room, 11, reviewer(1, 120), member(), true)
                .code(),
            "not_pending"
        );
        assert!(pending.is_empty());
        assert_eq!(
            request_join(&room, 10, 120, &mut pending, member()).code(),
            "requested"
        );
        assert_eq!(
            pending.approve(&room, 10, reviewer(2, 120), member(), true),
            Outcome::GrantConnect { requester: 10 }
        );
        assert_eq!(
            pending
                .approve(&room, 10, reviewer(2, 120), member(), true)
                .code(),
            "not_pending"
        );
        assert_eq!(
            request_join(&room, 10, 120, &mut pending, member()).code(),
            "requested"
        );
        assert_eq!(pending.deny(&room, 10, reviewer(1, 120)).code(), "denied");
        assert_eq!(
            request_join(&room, 10, 179, &mut pending, member()).code(),
            "cooldown"
        );
        assert_eq!(
            request_join(&room, 10, 180, &mut pending, member()).code(),
            "requested"
        );
    }

    #[test]
    fn review_expires_stale_requests_without_a_sweep() {
        let room = ask_room();
        for (now, approve, deny) in [
            (129, "grant_connect", "denied"),
            (130, "not_pending", "not_pending"),
        ] {
            let mut pending = Pending::new(&Settings::default());
            assert_eq!(
                request_join(&room, 10, 10, &mut pending, member()).code(),
                "requested"
            );
            // Each decision starts with the same unswept request in its own queue.
            let mut for_approval = pending.clone();
            assert_eq!(
                for_approval
                    .approve(&room, 10, reviewer(1, now), member(), true)
                    .code(),
                approve,
                "approve at {now}"
            );
            assert_eq!(
                pending.deny(&room, 10, reviewer(1, now)).code(),
                deny,
                "deny at {now}"
            );
        }
    }

    #[test]
    fn review_requires_current_authority_and_eligibility() {
        let mut room = ask_room();
        let mut pending = Pending::new(&Settings::default());
        for requester in [0, 1] {
            assert_eq!(
                request_join(&room, requester, 10, &mut pending, member()).code(),
                "invalid_requester"
            );
        }
        assert_eq!(
            request_join(&room, 10, 10, &mut pending, member()).code(),
            "requested"
        );
        let staff = JoinFacts {
            override_role: Override::Staff,
            ..member()
        };
        assert_eq!(
            pending
                .approve(&room, 10, reviewer(3, 130), staff, true)
                .code(),
            "not_owner"
        );
        assert_eq!(pending.len(), 1);
        assert_eq!(
            pending
                .approve(&room, 10, reviewer(1, 9), staff, true)
                .code(),
            "not_pending"
        );
        for (access, expected) in [
            (MemberAccess::Banned, "member_blocked"),
            (MemberAccess::Rejected, "member_blocked"),
            (MemberAccess::Unknown, "access_unknown"),
        ] {
            let facts = JoinFacts { access, ..staff };
            assert_eq!(
                pending
                    .approve(&room, 10, reviewer(2, 10), facts, true)
                    .code(),
                expected
            );
            assert_eq!(
                request_join(&room, 11, 10, &mut pending, facts).code(),
                expected
            );
        }
        assert_eq!(
            pending
                .approve(&room, 10, reviewer(2, 10), staff, false)
                .code(),
            "permit_ineligible"
        );
        room.owner = 10;
        assert_eq!(
            pending
                .approve(&room, 10, reviewer(2, 10), staff, true)
                .code(),
            "invalid_requester"
        );
        room.owner = 1;
        room.flags.nsfw = true;
        assert_eq!(
            pending
                .approve(&room, 10, reviewer(2, 10), member(), true)
                .code(),
            "age_access_required"
        );
        room.flags.ask_to_join = false;
        assert_eq!(
            request_join(&room, 11, 10, &mut pending, staff).code(),
            "requests_closed"
        );
        assert_eq!(
            pending
                .approve(&room, 10, reviewer(2, 10), staff, true)
                .code(),
            "requests_closed"
        );
        room.flags.ask_to_join = true;
        assert_eq!(
            pending.approve(&room, 10, reviewer(2, 10), staff, true),
            Outcome::GrantConnect { requester: 10 }
        );
    }

    #[test]
    fn direct_join_precedence_and_override_asymmetry() {
        let mut room = ask_room();
        room.flags.nsfw = true;
        room.flags.do_not_disturb = true;
        room.locked = true;
        room.user_limit = 1;
        for (access, age, override_role, expected) in [
            (
                MemberAccess::Rejected,
                AgeAccess::Unknown,
                Override::Staff,
                "member_blocked",
            ),
            (
                MemberAccess::Unknown,
                AgeAccess::Unknown,
                Override::Staff,
                "access_unknown",
            ),
            (
                MemberAccess::Clear,
                AgeAccess::Unknown,
                Override::MusicBot,
                "age_access_required",
            ),
            (
                MemberAccess::Clear,
                AgeAccess::No,
                Override::MusicBot,
                "age_access_required",
            ),
            (
                MemberAccess::Clear,
                AgeAccess::Yes,
                Override::MusicBot,
                "direct_join",
            ),
            (
                MemberAccess::Clear,
                AgeAccess::No,
                Override::Staff,
                "direct_join",
            ),
            (
                MemberAccess::Clear,
                AgeAccess::Yes,
                Override::None,
                "request_required",
            ),
        ] {
            assert_eq!(
                direct_join(
                    &room,
                    JoinFacts {
                        access,
                        age_access: age,
                        override_role,
                        ..member()
                    }
                )
                .code(),
                expected
            );
        }
        let mut facts = JoinFacts {
            age_access: AgeAccess::Yes,
            ..member()
        };
        room.flags.ask_to_join = false;
        assert_eq!(direct_join(&room, facts).code(), "do_not_disturb");
        room.flags.do_not_disturb = false;
        assert_eq!(direct_join(&room, facts).code(), "locked");
        room.flags.ask_to_join = true;
        facts.has_connect_grant = true;
        assert_eq!(direct_join(&room, facts).code(), "room_full");
        facts.occupants = 0;
        assert_eq!(direct_join(&room, facts).code(), "direct_join");
    }

    fn settings(key: &str, value: &str) -> Result<Settings, SettingsError> {
        Settings::from_lookup(|k| (k == key).then(|| value.to_owned()), None)
    }

    #[test]
    fn settings_boundaries_mode_and_classes() {
        for (key, value, expected) in [
            ("VC_SETUP_TIMEOUT_SECS", "29", None),
            ("VC_SETUP_TIMEOUT_SECS", "30", Some(30)),
            ("VC_SETUP_TIMEOUT_SECS", "900", Some(900)),
            ("VC_SETUP_TIMEOUT_SECS", "901", None),
            ("VC_JOIN_REQUEST_COOLDOWN_SECS", "9", None),
            ("VC_JOIN_REQUEST_COOLDOWN_SECS", "10", Some(10)),
            ("VC_JOIN_REQUEST_COOLDOWN_SECS", "3600", Some(3600)),
            ("VC_JOIN_REQUEST_COOLDOWN_SECS", "3601", None),
        ] {
            match expected {
                None => assert_eq!(
                    settings(key, value).unwrap_err(),
                    SettingsError {
                        key,
                        kind: SettingsErrorKind::OutOfRange
                    }
                ),
                Some(secs) => {
                    let s = settings(key, value).unwrap();
                    assert_eq!(
                        if key == "VC_SETUP_TIMEOUT_SECS" {
                            s.setup_timeout_secs
                        } else {
                            s.join_request_cooldown_secs
                        },
                        secs
                    );
                }
            }
        }
        for (value, mode) in [
            ("", Mode::Off),
            ("unknown", Mode::Off),
            ("live", Mode::Live),
            ("shadow", Mode::Shadow),
        ] {
            assert_eq!(settings("VC_MODE", value).unwrap().mode, mode);
        }
        assert_eq!(
            settings("VC_CATEGORY_ID", "0").unwrap_err().key,
            "VC_CATEGORY_ID"
        );
        let key = "VC_OVERRIDE_ROLE_IDS";
        let s = settings(key, "staff:1,2,3,4,5;music_bot:6,7,8,9,10").unwrap();
        for (roles, expected) in [
            (&[5, 10][..], Override::Staff),
            (&[10][..], Override::MusicBot),
            (&[11][..], Override::None),
        ] {
            assert_eq!(s.overrides.classify(roles), expected);
        }
        assert_eq!(
            settings(key, "42").unwrap().overrides.classify(&[42]),
            Override::MusicBot
        );
        assert_eq!(
            settings(key, "staff:1,2,3,4,5;music_bot:6,7,8,9,10,11")
                .unwrap_err()
                .kind,
            SettingsErrorKind::OutOfRange
        );
        for value in [
            "admin:42",
            "staff:1;staff:2",
            "staff:0",
            "staff:1;;music_bot:2",
            &"9".repeat(10_000),
        ] {
            assert_eq!(
                settings(key, value).unwrap_err(),
                SettingsError {
                    key,
                    kind: SettingsErrorKind::Unreadable
                }
            );
        }
    }

    #[test]
    fn sentinel_debug_and_errors_do_not_leak_inputs() {
        let id = 987654321012345678;
        let text = "SecretRoomSentinel";
        let mut room = ask_room();
        room.owner = id;
        let mut setup = Setup::AwaitingName { since: id as i64 };
        let setup_debug = format!("{setup:?}");
        let rename = setup.submit_name(text, &room, id, &[]);
        let s = settings("VC_OVERRIDE_ROLE_IDS", "staff:987654321012345678").unwrap();
        let err = settings("VC_OVERRIDE_ROLE_IDS", text).unwrap_err();
        let mut pending = Pending::new(&s);
        room.owner = 1;
        request_join(&room, id, 0, &mut pending, member());
        let with_pending = format!("{pending:?}");
        let grant = pending.approve(&room, id, reviewer(1, 0), member(), true);
        room.owner = id;
        for output in [
            setup_debug,
            with_pending,
            format!("{room:?} {s:?} {rename:?} {grant:?} {err:?} {err}"),
        ] {
            assert!(!output.contains(text));
            assert!(!output.contains(&id.to_string()));
        }
    }

    #[test]
    fn configured_durations_drive_setup_and_queue() {
        let s = Settings::from_lookup(
            |key| match key {
                "VC_SETUP_TIMEOUT_SECS" => Some("30".into()),
                "VC_JOIN_REQUEST_COOLDOWN_SECS" => Some("10".into()),
                _ => None,
            },
            None,
        )
        .unwrap();
        let mut setup = Setup::Created { at: 0 };
        setup.begin();
        assert_eq!(setup.tick(29, &s).code(), "unchanged");
        assert_eq!(setup.tick(30, &s).code(), "keep_default_name");

        let room = ask_room();
        let mut pending = Pending::new(&s);
        assert_eq!(
            request_join(&room, 10, i64::MAX - 10, &mut pending, member()).code(),
            "requested"
        );
        assert_eq!(
            pending.deny(&room, 10, reviewer(1, i64::MAX - 10)).code(),
            "denied"
        );
        assert_eq!(
            request_join(&room, 10, i64::MAX - 1, &mut pending, member()).code(),
            "cooldown"
        );
        assert_eq!(
            request_join(&room, 10, i64::MAX, &mut pending, member()).code(),
            "requested"
        );
    }

    #[test]
    fn setting_keys_are_the_registered_vc_names() {
        use crate::app_config::keys::KNOWN_KEYS;
        for (key, name) in [
            (KEY_SETUP_TIMEOUT, "VC_SETUP_TIMEOUT_SECS"),
            (KEY_JOIN_COOLDOWN, "VC_JOIN_REQUEST_COOLDOWN_SECS"),
            (KEY_OVERRIDE_ROLES, "VC_OVERRIDE_ROLE_IDS"),
        ] {
            assert_eq!(key, name);
            assert!(
                KNOWN_KEYS.binary_search(&key).is_ok(),
                "{key}: not registered"
            );
        }
    }

    #[test]
    fn retired_unprefixed_names_are_not_read() {
        // Nothing reads the old names: an out-of-range value under a retired name is ignored
        // and the default stays.
        for old in [
            "SETUP_TIMEOUT_SECS",
            "JOIN_REQUEST_COOLDOWN_SECS",
            "VOICE_OVERRIDE_ROLE_IDS",
        ] {
            let s = settings(old, "999999999").expect("a retired name is ignored, not refused");
            let d = Settings::default();
            assert_eq!(s.setup_timeout_secs, d.setup_timeout_secs, "{old}");
            assert_eq!(
                s.join_request_cooldown_secs, d.join_request_cooldown_secs,
                "{old}"
            );
            assert_eq!(
                s.overrides.classify(&[999_999_999]),
                Override::None,
                "{old}"
            );
        }
    }

    #[test]
    fn seeded_twenty_thousand_sequences() {
        let mut seed = 0x7c2a_1234_5678_9abcu64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            seed >> 32
        };
        let s = Settings::default();
        for _ in 0..20_000 {
            let mut room = room();
            let mut queue = Pending::new(&s);
            let mut setup = Setup::Created { at: i64::MIN };
            for step in 0..24 {
                let button = BUTTONS[(next() % 7) as usize];
                let actor = next() % 4;
                let max = next() as u32;
                let outcome = press(
                    &room,
                    button,
                    actor,
                    buttons(next().is_multiple_of(2), AgeAccess::Yes, max),
                );
                if actor == 0 || actor == 3 {
                    assert_eq!(outcome.code(), "not_owner");
                }
                if let Outcome::Updated {
                    flags,
                    granted_bitrate,
                    ..
                } = outcome
                {
                    assert!(granted_bitrate.is_none_or(|bitrate| bitrate <= max));
                    room.flags = flags;
                }
                assert!(!(room.flags.looking_for_more && room.flags.do_not_disturb));
                let requester = 10 + next() % 16;
                let now = if step == 23 {
                    i64::MAX
                } else {
                    i64::MIN + step * 10
                };
                match next() % 6 {
                    0 => {
                        queue.deny(&room, requester, reviewer(actor, now));
                    }
                    1 => {
                        queue.approve(&room, requester, reviewer(actor, now), member(), true);
                    }
                    _ => {
                        request_join(&room, requester, now, &mut queue, member());
                    }
                }
                assert!(queue.len() <= 10);
                let before = setup;
                match next() % 3 {
                    0 => setup.begin(),
                    1 => {
                        setup.tick(now, &s);
                    }
                    _ => {
                        setup.submit_name("Study 😃", &room, actor, &[2]);
                    }
                }
                if before == Setup::Named {
                    assert_eq!(setup, Setup::Named);
                }
                if before == Setup::TimedOut {
                    assert!(matches!(setup, Setup::TimedOut | Setup::Named));
                }
            }
        }
    }
}
