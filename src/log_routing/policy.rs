//! Pure log routing policy (Discord-free): per-event destinations, presets, ignore lists,
//! and per-event switches.
//!
//! Everything here is a pure, total, deterministic function of [`RouteSettings`], [`LogEvent`],
//! and [`Context`]. No serenity types, no clock read, no I/O, and no randomness. All `Debug`
//! and `Display` representations omit Discord IDs and raw setting values.

use std::fmt;

pub use crate::settings::Mode;

// ---------------------------------------------------------------------------
// Configuration keys and bounds.
// ---------------------------------------------------------------------------

pub const KEY_MODE: &str = "LOGROUTE_MODE";
pub const KEY_DEFAULT_CHANNEL_ID: &str = "LOGROUTE_DEFAULT_CHANNEL_ID";
pub const KEY_PRESET: &str = "LOGROUTE_PRESET";
pub const KEY_ROUTES: &str = "LOGROUTE_ROUTES";
pub const KEY_DISABLED_EVENTS: &str = "LOGROUTE_DISABLED_EVENTS";
pub const KEY_IGNORE_CHANNEL_IDS: &str = "LOGROUTE_IGNORE_CHANNEL_IDS";
pub const KEY_IGNORE_ROLE_IDS: &str = "LOGROUTE_IGNORE_ROLE_IDS";
pub const KEY_IGNORE_USER_IDS: &str = "LOGROUTE_IGNORE_USER_IDS";
pub const KEY_IGNORE_BOTS: &str = "LOGROUTE_IGNORE_BOTS";

pub const MAX_ROUTES: usize = 30;
pub const MAX_DISABLED_EVENTS: usize = 20;
pub const MAX_IGNORE_IDS: usize = 100;

// ---------------------------------------------------------------------------
// LogEvent.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum LogEvent {
    MessageDelete = 0,
    MessageEdit = 1,
    MessageBulkDelete = 2,
    MemberJoin = 3,
    MemberLeave = 4,
    MemberBan = 5,
    MemberUnban = 6,
    MemberTimeout = 7,
    NicknameChange = 8,
    RoleChange = 9,
    ChannelCreate = 10,
    ChannelDelete = 11,
    ChannelUpdate = 12,
    VoiceJoin = 13,
    VoiceLeave = 14,
    VoiceMove = 15,
    InviteCreate = 16,
    InviteDelete = 17,
    EmojiChange = 18,
    ModAction = 19,
}

impl LogEvent {
    pub const ALL: [LogEvent; 20] = [
        LogEvent::MessageDelete,
        LogEvent::MessageEdit,
        LogEvent::MessageBulkDelete,
        LogEvent::MemberJoin,
        LogEvent::MemberLeave,
        LogEvent::MemberBan,
        LogEvent::MemberUnban,
        LogEvent::MemberTimeout,
        LogEvent::NicknameChange,
        LogEvent::RoleChange,
        LogEvent::ChannelCreate,
        LogEvent::ChannelDelete,
        LogEvent::ChannelUpdate,
        LogEvent::VoiceJoin,
        LogEvent::VoiceLeave,
        LogEvent::VoiceMove,
        LogEvent::InviteCreate,
        LogEvent::InviteDelete,
        LogEvent::EmojiChange,
        LogEvent::ModAction,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::MessageDelete => "message_delete",
            Self::MessageEdit => "message_edit",
            Self::MessageBulkDelete => "message_bulk_delete",
            Self::MemberJoin => "member_join",
            Self::MemberLeave => "member_leave",
            Self::MemberBan => "member_ban",
            Self::MemberUnban => "member_unban",
            Self::MemberTimeout => "member_timeout",
            Self::NicknameChange => "nickname_change",
            Self::RoleChange => "role_change",
            Self::ChannelCreate => "channel_create",
            Self::ChannelDelete => "channel_delete",
            Self::ChannelUpdate => "channel_update",
            Self::VoiceJoin => "voice_join",
            Self::VoiceLeave => "voice_leave",
            Self::VoiceMove => "voice_move",
            Self::InviteCreate => "invite_create",
            Self::InviteDelete => "invite_delete",
            Self::EmojiChange => "emoji_change",
            Self::ModAction => "mod_action",
        }
    }

    pub fn from_code(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "message_delete" => Some(Self::MessageDelete),
            "message_edit" => Some(Self::MessageEdit),
            "message_bulk_delete" => Some(Self::MessageBulkDelete),
            "member_join" => Some(Self::MemberJoin),
            "member_leave" => Some(Self::MemberLeave),
            "member_ban" => Some(Self::MemberBan),
            "member_unban" => Some(Self::MemberUnban),
            "member_timeout" => Some(Self::MemberTimeout),
            "nickname_change" => Some(Self::NicknameChange),
            "role_change" => Some(Self::RoleChange),
            "channel_create" => Some(Self::ChannelCreate),
            "channel_delete" => Some(Self::ChannelDelete),
            "channel_update" => Some(Self::ChannelUpdate),
            "voice_join" => Some(Self::VoiceJoin),
            "voice_leave" => Some(Self::VoiceLeave),
            "voice_move" => Some(Self::VoiceMove),
            "invite_create" => Some(Self::InviteCreate),
            "invite_delete" => Some(Self::InviteDelete),
            "emoji_change" => Some(Self::EmojiChange),
            "mod_action" => Some(Self::ModAction),
            _ => None,
        }
    }

    pub fn is_message_event(self) -> bool {
        matches!(
            self,
            Self::MessageDelete | Self::MessageEdit | Self::MessageBulkDelete
        )
    }
}

// ---------------------------------------------------------------------------
// Preset.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Preset {
    #[default]
    All,
    Moderation,
    Minimal,
    Off,
}

impl Preset {
    pub fn code(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Moderation => "moderation",
            Self::Minimal => "minimal",
            Self::Off => "off",
        }
    }

    pub fn includes(self, event: LogEvent) -> bool {
        match self {
            Self::All => true,
            Self::Moderation => matches!(
                event,
                LogEvent::MemberBan
                    | LogEvent::MemberUnban
                    | LogEvent::MemberTimeout
                    | LogEvent::ModAction
                    | LogEvent::MessageBulkDelete
                    | LogEvent::MemberJoin
                    | LogEvent::MemberLeave
            ),
            Self::Minimal => matches!(
                event,
                LogEvent::MemberBan | LogEvent::MemberUnban | LogEvent::ModAction
            ),
            Self::Off => false,
        }
    }
}

// ---------------------------------------------------------------------------
// SettingsError.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsErrorKind {
    Invalid,
    Duplicate,
    TooMany,
}

impl SettingsErrorKind {
    pub fn code(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::Duplicate => "duplicate",
            Self::TooMany => "too_many",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsError {
    key: &'static str,
    kind: SettingsErrorKind,
}

impl SettingsError {
    fn new(key: &'static str, kind: SettingsErrorKind) -> Self {
        Self { key, kind }
    }

    pub fn key(&self) -> &'static str {
        self.key
    }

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

// ---------------------------------------------------------------------------
// RouteSettings.
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq, Eq)]
pub struct RouteSettings {
    mode: Mode,
    default_channel_id: Option<u64>,
    preset: Preset,
    routes: [Option<u64>; 20],
    disabled: [bool; 20],
    ignore_channel_ids: Vec<u64>,
    ignore_role_ids: Vec<u64>,
    ignore_user_ids: Vec<u64>,
    ignore_bots: bool,
}

impl Default for RouteSettings {
    fn default() -> Self {
        Self {
            mode: Mode::Off,
            default_channel_id: None,
            preset: Preset::All,
            routes: [None; 20],
            disabled: [false; 20],
            ignore_channel_ids: Vec::new(),
            ignore_role_ids: Vec::new(),
            ignore_user_ids: Vec::new(),
            ignore_bots: false,
        }
    }
}

impl fmt::Debug for RouteSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let routes_count = self.routes.iter().filter(|r| r.is_some()).count();
        let disabled_count = self.disabled.iter().filter(|d| **d).count();
        f.debug_struct("RouteSettings")
            .field("mode", &self.mode)
            .field("has_default_channel", &self.default_channel_id.is_some())
            .field("preset", &self.preset)
            .field("routes_count", &routes_count)
            .field("disabled_events_count", &disabled_count)
            .field("ignored_channels_count", &self.ignore_channel_ids.len())
            .field("ignored_roles_count", &self.ignore_role_ids.len())
            .field("ignored_users_count", &self.ignore_user_ids.len())
            .field("ignore_bots", &self.ignore_bots)
            .finish()
    }
}

impl RouteSettings {
    pub fn from_lookup<F>(lookup: F) -> Result<Self, SettingsError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let mode =
            crate::settings::parse_mode(KEY_MODE, lookup(KEY_MODE).as_deref()).unwrap_or(Mode::Off);
        let default_channel_id = parse_optional_id(
            KEY_DEFAULT_CHANNEL_ID,
            lookup(KEY_DEFAULT_CHANNEL_ID).as_deref(),
        )?;
        let preset = parse_preset(KEY_PRESET, lookup(KEY_PRESET).as_deref())?;
        let routes = parse_routes(KEY_ROUTES, lookup(KEY_ROUTES).as_deref())?;
        let disabled =
            parse_disabled_events(KEY_DISABLED_EVENTS, lookup(KEY_DISABLED_EVENTS).as_deref())?;
        let ignore_channel_ids = parse_bounded_id_list(
            KEY_IGNORE_CHANNEL_IDS,
            lookup(KEY_IGNORE_CHANNEL_IDS).as_deref(),
        )?;
        let ignore_role_ids =
            parse_bounded_id_list(KEY_IGNORE_ROLE_IDS, lookup(KEY_IGNORE_ROLE_IDS).as_deref())?;
        let ignore_user_ids =
            parse_bounded_id_list(KEY_IGNORE_USER_IDS, lookup(KEY_IGNORE_USER_IDS).as_deref())?;
        let ignore_bots = parse_bool(KEY_IGNORE_BOTS, lookup(KEY_IGNORE_BOTS).as_deref())?;

        Ok(Self {
            mode,
            default_channel_id,
            preset,
            routes,
            disabled,
            ignore_channel_ids,
            ignore_role_ids,
            ignore_user_ids,
            ignore_bots,
        })
    }

    fn is_ignored_channel(&self, id: u64) -> bool {
        self.ignore_channel_ids.binary_search(&id).is_ok()
    }

    fn is_ignored_role(&self, id: u64) -> bool {
        self.ignore_role_ids.binary_search(&id).is_ok()
    }

    fn is_ignored_user(&self, id: u64) -> bool {
        self.ignore_user_ids.binary_search(&id).is_ok()
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn default_channel_id(&self) -> Option<u64> {
        self.default_channel_id
    }

    pub fn preset(&self) -> Preset {
        self.preset
    }

    pub fn route_for(&self, event: LogEvent) -> Option<u64> {
        self.routes[event as usize]
    }

    pub fn is_disabled(&self, event: LogEvent) -> bool {
        self.disabled[event as usize]
    }

    pub fn ignore_channel_ids(&self) -> &[u64] {
        &self.ignore_channel_ids
    }

    pub fn ignore_role_ids(&self) -> &[u64] {
        &self.ignore_role_ids
    }

    pub fn ignore_user_ids(&self) -> &[u64] {
        &self.ignore_user_ids
    }

    pub fn ignore_bots(&self) -> bool {
        self.ignore_bots
    }
}

// ---------------------------------------------------------------------------
// Context, DropReason, Decision, decide.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tri {
    Yes,
    No,
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Context<'a> {
    pub guild_is_home: Tri,
    pub source_channel: Option<u64>,
    pub category: Option<u64>,
    pub actor: Option<u64>,
    pub actor_roles: &'a [u64],
    pub actor_is_bot: Tri,
    pub private_source: Tri,
}

impl fmt::Debug for Context<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Context")
            .field("guild_is_home", &self.guild_is_home)
            .field("has_source_channel", &self.source_channel.is_some())
            .field("has_category", &self.category.is_some())
            .field("has_actor", &self.actor.is_some())
            .field("actor_roles_count", &self.actor_roles.len())
            .field("actor_is_bot", &self.actor_is_bot)
            .field("private_source", &self.private_source)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropReason {
    ModeOff,
    ForeignGuild,
    PrivateSource,
    EventDisabled,
    NotInPreset,
    IgnoredChannel,
    IgnoredCategory,
    IgnoredRole,
    IgnoredUser,
    IgnoredBot,
    NoDestination,
    DestinationIgnored,
}

impl DropReason {
    pub const ALL: [DropReason; 12] = [
        DropReason::ModeOff,
        DropReason::ForeignGuild,
        DropReason::PrivateSource,
        DropReason::EventDisabled,
        DropReason::NotInPreset,
        DropReason::IgnoredChannel,
        DropReason::IgnoredCategory,
        DropReason::IgnoredRole,
        DropReason::IgnoredUser,
        DropReason::IgnoredBot,
        DropReason::NoDestination,
        DropReason::DestinationIgnored,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::ModeOff => "mode_off",
            Self::ForeignGuild => "foreign_guild",
            Self::PrivateSource => "private_source",
            Self::EventDisabled => "event_disabled",
            Self::NotInPreset => "not_in_preset",
            Self::IgnoredChannel => "ignored_channel",
            Self::IgnoredCategory => "ignored_category",
            Self::IgnoredRole => "ignored_role",
            Self::IgnoredUser => "ignored_user",
            Self::IgnoredBot => "ignored_bot",
            Self::NoDestination => "no_destination",
            Self::DestinationIgnored => "destination_ignored",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Send { channel: u64, shadow: bool },
    Drop(DropReason),
}

impl fmt::Debug for Decision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Send { channel: _, shadow } => {
                f.debug_struct("Send").field("shadow", shadow).finish()
            }
            Self::Drop(reason) => f.debug_tuple("Drop").field(&reason.code()).finish(),
        }
    }
}

/// Decides whether to route `event` in `ctx` to a destination channel or drop it.
pub fn decide(settings: &RouteSettings, event: LogEvent, ctx: &Context<'_>) -> Decision {
    // 1. Mode off first.
    if settings.mode == Mode::Off {
        return Decision::Drop(DropReason::ModeOff);
    }
    // 2. Foreign or unknown guild = drop (fail closed).
    if ctx.guild_is_home != Tri::Yes {
        return Decision::Drop(DropReason::ForeignGuild);
    }
    // 3. Private or unknown-private source = drop (fail closed).
    if ctx.private_source != Tri::No {
        return Decision::Drop(DropReason::PrivateSource);
    }
    // 4. Disabled event (wins over both preset and explicit route).
    if settings.is_disabled(event) {
        return Decision::Drop(DropReason::EventDisabled);
    }
    // 5. Preset membership unless an explicit route enables this event.
    let explicit_route = settings.route_for(event);
    if explicit_route.is_none() && !settings.preset.includes(event) {
        return Decision::Drop(DropReason::NotInPreset);
    }
    // 6. Ignore lists: channel, category, role, user, bots.
    if let Some(ch) = ctx.source_channel {
        if settings.is_ignored_channel(ch) {
            return Decision::Drop(DropReason::IgnoredChannel);
        }
    }
    if let Some(cat) = ctx.category {
        if settings.is_ignored_channel(cat) {
            return Decision::Drop(DropReason::IgnoredCategory);
        }
    }
    if ctx.actor_roles.iter().any(|r| settings.is_ignored_role(*r)) {
        return Decision::Drop(DropReason::IgnoredRole);
    }
    if let Some(user) = ctx.actor {
        if settings.is_ignored_user(user) {
            return Decision::Drop(DropReason::IgnoredUser);
        }
    }
    if settings.ignore_bots && ctx.actor_is_bot == Tri::Yes {
        return Decision::Drop(DropReason::IgnoredBot);
    }
    // 7. Destination: explicit route, else default channel, else no_destination.
    let channel = match explicit_route.or(settings.default_channel_id) {
        Some(id) => id,
        None => return Decision::Drop(DropReason::NoDestination),
    };
    // 8. Destination loop / ignore prevention.
    if settings.is_ignored_channel(channel)
        || (event.is_message_event() && ctx.source_channel == Some(channel))
    {
        return Decision::Drop(DropReason::DestinationIgnored);
    }
    // 9. Send (shadow=true in shadow mode).
    Decision::Send {
        channel,
        shadow: settings.mode == Mode::Shadow,
    }
}

// ---------------------------------------------------------------------------
// Parsing helpers (key-only errors, never echo values).
// ---------------------------------------------------------------------------

fn parse_nonzero_id(key: &'static str, raw: &str) -> Result<u64, SettingsError> {
    let s = raw.trim();
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(SettingsError::new(key, SettingsErrorKind::Invalid));
    }
    let id = s
        .parse::<u64>()
        .map_err(|_| SettingsError::new(key, SettingsErrorKind::Invalid))?;
    if id == 0 {
        return Err(SettingsError::new(key, SettingsErrorKind::Invalid));
    }
    Ok(id)
}

fn parse_optional_id(key: &'static str, raw: Option<&str>) -> Result<Option<u64>, SettingsError> {
    let s = match raw {
        Some(s) => s.trim(),
        None => return Ok(None),
    };
    if s.is_empty() {
        return Ok(None);
    }
    parse_nonzero_id(key, s).map(Some)
}

fn parse_preset(key: &'static str, raw: Option<&str>) -> Result<Preset, SettingsError> {
    let s = match raw {
        Some(s) => s.trim(),
        None => return Ok(Preset::All),
    };
    if s.is_empty() {
        return Ok(Preset::All);
    }
    match s.to_ascii_lowercase().as_str() {
        "all" => Ok(Preset::All),
        "moderation" => Ok(Preset::Moderation),
        "minimal" => Ok(Preset::Minimal),
        "off" => Ok(Preset::Off),
        _ => Err(SettingsError::new(key, SettingsErrorKind::Invalid)),
    }
}

fn parse_routes(key: &'static str, raw: Option<&str>) -> Result<[Option<u64>; 20], SettingsError> {
    let mut routes = [None; 20];
    let s = match raw {
        Some(s) => s.trim(),
        None => return Ok(routes),
    };
    if s.is_empty() {
        return Ok(routes);
    }
    if s.split(',').take(MAX_ROUTES + 1).count() > MAX_ROUTES {
        return Err(SettingsError::new(key, SettingsErrorKind::TooMany));
    }
    for part in s.split(',') {
        let entry = part.trim();
        if entry.is_empty() {
            return Err(SettingsError::new(key, SettingsErrorKind::Invalid));
        }
        let (ev_raw, ch_raw) = entry
            .split_once('=')
            .ok_or_else(|| SettingsError::new(key, SettingsErrorKind::Invalid))?;
        let event = LogEvent::from_code(ev_raw)
            .ok_or_else(|| SettingsError::new(key, SettingsErrorKind::Invalid))?;
        let channel = parse_nonzero_id(key, ch_raw)?;
        let slot = &mut routes[event as usize];
        if slot.is_some() {
            return Err(SettingsError::new(key, SettingsErrorKind::Duplicate));
        }
        *slot = Some(channel);
    }
    Ok(routes)
}

fn parse_disabled_events(
    key: &'static str,
    raw: Option<&str>,
) -> Result<[bool; 20], SettingsError> {
    let mut disabled = [false; 20];
    let s = match raw {
        Some(s) => s.trim(),
        None => return Ok(disabled),
    };
    if s.is_empty() {
        return Ok(disabled);
    }
    if s.split(',').take(MAX_DISABLED_EVENTS + 1).count() > MAX_DISABLED_EVENTS {
        return Err(SettingsError::new(key, SettingsErrorKind::TooMany));
    }
    for part in s.split(',') {
        let entry = part.trim();
        if entry.is_empty() {
            return Err(SettingsError::new(key, SettingsErrorKind::Invalid));
        }
        let event = LogEvent::from_code(entry)
            .ok_or_else(|| SettingsError::new(key, SettingsErrorKind::Invalid))?;
        disabled[event as usize] = true;
    }
    Ok(disabled)
}

fn parse_bounded_id_list(key: &'static str, raw: Option<&str>) -> Result<Vec<u64>, SettingsError> {
    let s = match raw {
        Some(s) => s.trim(),
        None => return Ok(Vec::new()),
    };
    if s.is_empty() {
        return Ok(Vec::new());
    }
    if s.split(',').take(MAX_IGNORE_IDS + 1).count() > MAX_IGNORE_IDS {
        return Err(SettingsError::new(key, SettingsErrorKind::TooMany));
    }
    crate::settings::parse_id_list(key, Some(s))
        .map_err(|_| SettingsError::new(key, SettingsErrorKind::Invalid))
}

fn parse_bool(key: &'static str, raw: Option<&str>) -> Result<bool, SettingsError> {
    let s = match raw {
        Some(s) => s.trim(),
        None => return Ok(false),
    };
    if s.is_empty() {
        return Ok(false);
    }
    match s.to_ascii_lowercase().as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(SettingsError::new(key, SettingsErrorKind::Invalid)),
    }
}

// ---------------------------------------------------------------------------
// Tests (RED first: literal expectations).
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn settings_from(pairs: &[(&str, &str)]) -> Result<RouteSettings, SettingsError> {
        RouteSettings::from_lookup(|k| {
            pairs
                .iter()
                .find(|(pk, _)| *pk == k)
                .map(|(_, v)| (*v).to_string())
        })
    }

    fn ok_settings(pairs: &[(&str, &str)]) -> RouteSettings {
        settings_from(pairs).expect("valid settings")
    }

    fn clean_ctx<'a>() -> Context<'a> {
        Context {
            guild_is_home: Tri::Yes,
            source_channel: Some(100),
            category: Some(200),
            actor: Some(300),
            actor_roles: &[],
            actor_is_bot: Tri::No,
            private_source: Tri::No,
        }
    }

    // ---- 1. LogEvent & DropReason exhaustive match and codes ----

    #[test]
    fn log_event_all_and_exhaustive_match() {
        assert_eq!(LogEvent::ALL.len(), 20);
        let mut seen = HashSet::new();
        for ev in LogEvent::ALL {
            let expected = match ev {
                LogEvent::MessageDelete => ("message_delete", true),
                LogEvent::MessageEdit => ("message_edit", true),
                LogEvent::MessageBulkDelete => ("message_bulk_delete", true),
                LogEvent::MemberJoin => ("member_join", false),
                LogEvent::MemberLeave => ("member_leave", false),
                LogEvent::MemberBan => ("member_ban", false),
                LogEvent::MemberUnban => ("member_unban", false),
                LogEvent::MemberTimeout => ("member_timeout", false),
                LogEvent::NicknameChange => ("nickname_change", false),
                LogEvent::RoleChange => ("role_change", false),
                LogEvent::ChannelCreate => ("channel_create", false),
                LogEvent::ChannelDelete => ("channel_delete", false),
                LogEvent::ChannelUpdate => ("channel_update", false),
                LogEvent::VoiceJoin => ("voice_join", false),
                LogEvent::VoiceLeave => ("voice_leave", false),
                LogEvent::VoiceMove => ("voice_move", false),
                LogEvent::InviteCreate => ("invite_create", false),
                LogEvent::InviteDelete => ("invite_delete", false),
                LogEvent::EmojiChange => ("emoji_change", false),
                LogEvent::ModAction => ("mod_action", false),
            };
            assert_eq!(ev.code(), expected.0);
            assert_eq!(ev.is_message_event(), expected.1);
            assert_eq!(LogEvent::from_code(expected.0), Some(ev));
            assert!(seen.insert(ev.code()), "duplicate code: {}", ev.code());
        }
        assert_eq!(seen.len(), 20);
        assert_eq!(LogEvent::from_code(""), None);
        assert_eq!(LogEvent::from_code("unknown_event"), None);
    }

    #[test]
    fn drop_reason_all_and_exhaustive_match() {
        assert_eq!(DropReason::ALL.len(), 12);
        let mut seen = HashSet::new();
        for reason in DropReason::ALL {
            let expected = match reason {
                DropReason::ModeOff => "mode_off",
                DropReason::ForeignGuild => "foreign_guild",
                DropReason::PrivateSource => "private_source",
                DropReason::EventDisabled => "event_disabled",
                DropReason::NotInPreset => "not_in_preset",
                DropReason::IgnoredChannel => "ignored_channel",
                DropReason::IgnoredCategory => "ignored_category",
                DropReason::IgnoredRole => "ignored_role",
                DropReason::IgnoredUser => "ignored_user",
                DropReason::IgnoredBot => "ignored_bot",
                DropReason::NoDestination => "no_destination",
                DropReason::DestinationIgnored => "destination_ignored",
            };
            assert_eq!(reason.code(), expected);
            assert!(seen.insert(reason.code()));
        }
        assert_eq!(seen.len(), 12);
    }

    // ---- 2. Preset membership table: all 20 events x 4 presets ----

    #[test]
    fn preset_membership_table_20_x_4() {
        let table: [(LogEvent, bool, bool, bool, bool); 20] = [
            // (event, all, moderation, minimal, off)
            (LogEvent::MessageDelete, true, false, false, false),
            (LogEvent::MessageEdit, true, false, false, false),
            (LogEvent::MessageBulkDelete, true, true, false, false),
            (LogEvent::MemberJoin, true, true, false, false),
            (LogEvent::MemberLeave, true, true, false, false),
            (LogEvent::MemberBan, true, true, true, false),
            (LogEvent::MemberUnban, true, true, true, false),
            (LogEvent::MemberTimeout, true, true, false, false),
            (LogEvent::NicknameChange, true, false, false, false),
            (LogEvent::RoleChange, true, false, false, false),
            (LogEvent::ChannelCreate, true, false, false, false),
            (LogEvent::ChannelDelete, true, false, false, false),
            (LogEvent::ChannelUpdate, true, false, false, false),
            (LogEvent::VoiceJoin, true, false, false, false),
            (LogEvent::VoiceLeave, true, false, false, false),
            (LogEvent::VoiceMove, true, false, false, false),
            (LogEvent::InviteCreate, true, false, false, false),
            (LogEvent::InviteDelete, true, false, false, false),
            (LogEvent::EmojiChange, true, false, false, false),
            (LogEvent::ModAction, true, true, true, false),
        ];
        assert_eq!(table.len(), LogEvent::ALL.len());
        for (ev, all, moderation, minimal, off) in table {
            assert_eq!(Preset::All.includes(ev), all, "all:{}", ev.code());
            assert_eq!(
                Preset::Moderation.includes(ev),
                moderation,
                "moderation:{}",
                ev.code()
            );
            assert_eq!(
                Preset::Minimal.includes(ev),
                minimal,
                "minimal:{}",
                ev.code()
            );
            assert_eq!(Preset::Off.includes(ev), off, "off:{}", ev.code());
        }
    }

    // ---- 3. Settings grammar: valid cases ----

    #[test]
    fn settings_defaults_when_empty() {
        let s = ok_settings(&[]);
        assert_eq!(s.mode(), Mode::Off);
        assert_eq!(s.default_channel_id(), None);
        assert_eq!(s.preset(), Preset::All);
        assert!(LogEvent::ALL.iter().all(|e| s.route_for(*e).is_none()));
        assert!(LogEvent::ALL.iter().all(|e| !s.is_disabled(*e)));
        assert!(s.ignore_channel_ids().is_empty());
        assert!(s.ignore_role_ids().is_empty());
        assert!(s.ignore_user_ids().is_empty());
        assert!(!s.ignore_bots());
    }

    #[test]
    fn settings_mode_grammar() {
        let cases = [
            ("off", Mode::Off),
            ("shadow", Mode::Shadow),
            ("live", Mode::Live),
            ("  LIVE  ", Mode::Live),
            ("Shadow", Mode::Shadow),
            ("", Mode::Off),
            ("true", Mode::Off),
            ("1", Mode::Off),
            ("yes", Mode::Off),
            ("on", Mode::Off),
            ("LIVEE", Mode::Off),
        ];
        for (raw, expected) in cases {
            let s = ok_settings(&[(KEY_MODE, raw)]);
            assert_eq!(s.mode(), expected, "mode={raw}");
        }
    }

    #[test]
    fn settings_valid_all_keys() {
        let s = ok_settings(&[
            (KEY_MODE, "live"),
            (KEY_DEFAULT_CHANNEL_ID, " 9001 "),
            (KEY_PRESET, " Moderation "),
            (
                KEY_ROUTES,
                "message_delete = 1001, MEMBER_BAN=1002, mod_action=18446744073709551615",
            ),
            (KEY_DISABLED_EVENTS, "voice_join, VOICE_LEAVE, voice_join"),
            (KEY_IGNORE_CHANNEL_IDS, "30, 10, 20, 10"),
            (KEY_IGNORE_ROLE_IDS, "500, 400"),
            (KEY_IGNORE_USER_IDS, "18446744073709551615, 7"),
            (KEY_IGNORE_BOTS, " TRUE "),
        ]);
        assert_eq!(s.mode(), Mode::Live);
        assert_eq!(s.default_channel_id(), Some(9001));
        assert_eq!(s.preset(), Preset::Moderation);
        assert_eq!(s.route_for(LogEvent::MessageDelete), Some(1001));
        assert_eq!(s.route_for(LogEvent::MemberBan), Some(1002));
        assert_eq!(s.route_for(LogEvent::ModAction), Some(u64::MAX));
        assert_eq!(s.route_for(LogEvent::VoiceMove), None);
        assert!(s.is_disabled(LogEvent::VoiceJoin));
        assert!(s.is_disabled(LogEvent::VoiceLeave));
        assert!(!s.is_disabled(LogEvent::VoiceMove));
        assert_eq!(s.ignore_channel_ids(), &[10, 20, 30]);
        assert_eq!(s.ignore_role_ids(), &[400, 500]);
        assert_eq!(s.ignore_user_ids(), &[7, u64::MAX]);
        assert!(s.ignore_bots());

        let blank = ok_settings(&[
            (KEY_DEFAULT_CHANNEL_ID, "   "),
            (KEY_PRESET, " "),
            (KEY_ROUTES, " "),
            (KEY_DISABLED_EVENTS, " "),
            (KEY_IGNORE_CHANNEL_IDS, " "),
            (KEY_IGNORE_ROLE_IDS, " "),
            (KEY_IGNORE_USER_IDS, " "),
            (KEY_IGNORE_BOTS, " "),
        ]);
        assert_eq!(blank.default_channel_id(), None);
        assert_eq!(blank.preset(), Preset::All);
        assert!(!blank.ignore_bots());

        let f = ok_settings(&[(KEY_IGNORE_BOTS, "false")]);
        assert!(!f.ignore_bots());
    }

    // ---- 4. Settings grammar: refusals ----

    #[test]
    fn settings_refusal_table() {
        let cases: [(&str, &str, SettingsErrorKind); 34] = [
            // default channel id
            (KEY_DEFAULT_CHANNEL_ID, "0", SettingsErrorKind::Invalid),
            (KEY_DEFAULT_CHANNEL_ID, "-1", SettingsErrorKind::Invalid),
            (KEY_DEFAULT_CHANNEL_ID, "+5", SettingsErrorKind::Invalid),
            (KEY_DEFAULT_CHANNEL_ID, "abc", SettingsErrorKind::Invalid),
            (
                KEY_DEFAULT_CHANNEL_ID,
                "18446744073709551616",
                SettingsErrorKind::Invalid,
            ),
            (KEY_DEFAULT_CHANNEL_ID, "１２３", SettingsErrorKind::Invalid),
            (KEY_DEFAULT_CHANNEL_ID, "12 34", SettingsErrorKind::Invalid),
            // preset
            (KEY_PRESET, "custom", SettingsErrorKind::Invalid),
            (KEY_PRESET, "none", SettingsErrorKind::Invalid),
            (KEY_PRESET, "1", SettingsErrorKind::Invalid),
            // routes
            (KEY_ROUTES, "bogus=100", SettingsErrorKind::Invalid),
            (
                KEY_ROUTES,
                "mod_action=100,mod_action=200",
                SettingsErrorKind::Duplicate,
            ),
            (KEY_ROUTES, "mod_action", SettingsErrorKind::Invalid),
            (KEY_ROUTES, "mod_action=", SettingsErrorKind::Invalid),
            (KEY_ROUTES, "=100", SettingsErrorKind::Invalid),
            (KEY_ROUTES, "mod_action=0", SettingsErrorKind::Invalid),
            (KEY_ROUTES, "mod_action=-5", SettingsErrorKind::Invalid),
            (KEY_ROUTES, "mod_action=+5", SettingsErrorKind::Invalid),
            (KEY_ROUTES, "mod_action=abc", SettingsErrorKind::Invalid),
            (
                KEY_ROUTES,
                "mod_action=18446744073709551616",
                SettingsErrorKind::Invalid,
            ),
            (
                KEY_ROUTES,
                "mod_action=100,,member_ban=200",
                SettingsErrorKind::Invalid,
            ),
            (KEY_ROUTES, ",", SettingsErrorKind::Invalid),
            (KEY_ROUTES, "mod_action=100,", SettingsErrorKind::Invalid),
            (KEY_ROUTES, "mod_action=100=200", SettingsErrorKind::Invalid),
            // disabled events
            (KEY_DISABLED_EVENTS, "not_real", SettingsErrorKind::Invalid),
            (
                KEY_DISABLED_EVENTS,
                "mod_action,,member_ban",
                SettingsErrorKind::Invalid,
            ),
            (KEY_DISABLED_EVENTS, ",", SettingsErrorKind::Invalid),
            // ignore lists
            (KEY_IGNORE_CHANNEL_IDS, "0", SettingsErrorKind::Invalid),
            (
                KEY_IGNORE_CHANNEL_IDS,
                "100,,200",
                SettingsErrorKind::Invalid,
            ),
            (KEY_IGNORE_ROLE_IDS, "abc", SettingsErrorKind::Invalid),
            (KEY_IGNORE_USER_IDS, "-1", SettingsErrorKind::Invalid),
            // ignore bots
            (KEY_IGNORE_BOTS, "yes", SettingsErrorKind::Invalid),
            (KEY_IGNORE_BOTS, "1", SettingsErrorKind::Invalid),
            (KEY_IGNORE_BOTS, "0", SettingsErrorKind::Invalid),
        ];
        for (key, bad_val, expected_kind) in cases {
            let err = settings_from(&[(key, bad_val)]).expect_err(bad_val);
            assert_eq!(err.key(), key, "key for {key}={bad_val}");
            assert_eq!(err.kind(), expected_kind, "kind for {key}={bad_val}");
            assert!(err.to_string().contains(key));
        }
    }

    // ---- 5. Boundaries ----

    #[test]
    fn settings_boundaries() {
        // All 20 distinct events in LOGROUTE_ROUTES accepted.
        let all_20_routes: String = LogEvent::ALL
            .iter()
            .enumerate()
            .map(|(i, e)| format!("{}={}", e.code(), i + 1000))
            .collect::<Vec<_>>()
            .join(",");
        let s = ok_settings(&[(KEY_ROUTES, &all_20_routes)]);
        for (i, ev) in LogEvent::ALL.iter().enumerate() {
            assert_eq!(s.route_for(*ev), Some((i + 1000) as u64));
        }

        // 30 entries in LOGROUTE_ROUTES passes MAX_ROUTES (30) cap -> hits Duplicate, not TooMany.
        let routes_30 = (1..=30)
            .map(|i| format!("mod_action={i}"))
            .collect::<Vec<_>>()
            .join(",");
        let err_30 = settings_from(&[(KEY_ROUTES, &routes_30)]).unwrap_err();
        assert_eq!(err_30.key(), KEY_ROUTES);
        assert_eq!(err_30.kind(), SettingsErrorKind::Duplicate);

        // 31 entries in LOGROUTE_ROUTES refused immediately as TooMany.
        let routes_31 = (1..=31)
            .map(|i| format!("mod_action={i}"))
            .collect::<Vec<_>>()
            .join(",");
        let err_31 = settings_from(&[(KEY_ROUTES, &routes_31)]).unwrap_err();
        assert_eq!(err_31.key(), KEY_ROUTES);
        assert_eq!(err_31.kind(), SettingsErrorKind::TooMany);

        // LOGROUTE_DISABLED_EVENTS: 20 accepted, 21 refused as TooMany.
        let disabled_20 = LogEvent::ALL
            .iter()
            .map(|e| e.code())
            .collect::<Vec<_>>()
            .join(",");
        let s20 = ok_settings(&[(KEY_DISABLED_EVENTS, &disabled_20)]);
        assert!(LogEvent::ALL.iter().all(|e| s20.is_disabled(*e)));

        let disabled_21 = format!("{disabled_20},mod_action");
        let err_d21 = settings_from(&[(KEY_DISABLED_EVENTS, &disabled_21)]).unwrap_err();
        assert_eq!(err_d21.key(), KEY_DISABLED_EVENTS);
        assert_eq!(err_d21.kind(), SettingsErrorKind::TooMany);

        // Ignore ID lists: 100 accepted, 101 refused as TooMany for all three keys.
        let ids_100 = (1..=100)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let ids_101 = (1..=101)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        for key in [
            KEY_IGNORE_CHANNEL_IDS,
            KEY_IGNORE_ROLE_IDS,
            KEY_IGNORE_USER_IDS,
        ] {
            let ok = ok_settings(&[(key, &ids_100)]);
            let slice = match key {
                KEY_IGNORE_CHANNEL_IDS => ok.ignore_channel_ids(),
                KEY_IGNORE_ROLE_IDS => ok.ignore_role_ids(),
                _ => ok.ignore_user_ids(),
            };
            assert_eq!(slice.len(), 100);

            let err = settings_from(&[(key, &ids_101)]).unwrap_err();
            assert_eq!(err.key(), key);
            assert_eq!(err.kind(), SettingsErrorKind::TooMany);
        }
    }

    // ---- 6. Mode off & shadow ----

    #[test]
    fn decide_mode_off_and_shadow() {
        // Mode off wins over everything (foreign guild, private source, disabled, etc.).
        let off = ok_settings(&[
            (KEY_MODE, "off"),
            (KEY_DEFAULT_CHANNEL_ID, "900"),
            (KEY_DISABLED_EVENTS, "message_delete"),
        ]);
        let hostile_ctx = Context {
            guild_is_home: Tri::No,
            source_channel: Some(900),
            category: Some(900),
            actor: Some(1),
            actor_roles: &[2],
            actor_is_bot: Tri::Yes,
            private_source: Tri::Yes,
        };
        assert_eq!(
            decide(&off, LogEvent::MessageDelete, &hostile_ctx),
            Decision::Drop(DropReason::ModeOff)
        );

        // Shadow mirrors Live with shadow = true.
        let live = ok_settings(&[(KEY_MODE, "live"), (KEY_DEFAULT_CHANNEL_ID, "900")]);
        let shadow = ok_settings(&[(KEY_MODE, "shadow"), (KEY_DEFAULT_CHANNEL_ID, "900")]);
        let ctx = clean_ctx();
        assert_eq!(
            decide(&live, LogEvent::ModAction, &ctx),
            Decision::Send {
                channel: 900,
                shadow: false,
            }
        );
        assert_eq!(
            decide(&shadow, LogEvent::ModAction, &ctx),
            Decision::Send {
                channel: 900,
                shadow: true,
            }
        );
    }

    // ---- 7. Guild & private_source fail closed ----

    #[test]
    fn decide_guild_and_private_fail_closed() {
        let s = ok_settings(&[
            (KEY_MODE, "live"),
            (KEY_DEFAULT_CHANNEL_ID, "900"),
            (KEY_DISABLED_EVENTS, "mod_action"),
        ]);
        let mut ctx = clean_ctx();

        // Foreign or Unknown guild drops with ForeignGuild (even when private_source is Yes).
        ctx.guild_is_home = Tri::No;
        ctx.private_source = Tri::Yes;
        assert_eq!(
            decide(&s, LogEvent::ModAction, &ctx),
            Decision::Drop(DropReason::ForeignGuild)
        );
        ctx.guild_is_home = Tri::Unknown;
        assert_eq!(
            decide(&s, LogEvent::ModAction, &ctx),
            Decision::Drop(DropReason::ForeignGuild)
        );

        // Home guild + private_source Yes or Unknown drops with PrivateSource (before EventDisabled).
        ctx.guild_is_home = Tri::Yes;
        ctx.private_source = Tri::Yes;
        assert_eq!(
            decide(&s, LogEvent::ModAction, &ctx),
            Decision::Drop(DropReason::PrivateSource)
        );
        ctx.private_source = Tri::Unknown;
        assert_eq!(
            decide(&s, LogEvent::ModAction, &ctx),
            Decision::Drop(DropReason::PrivateSource)
        );
    }

    // ---- 8. Precedence: disabled vs explicit route vs preset vs default ----

    #[test]
    fn decide_precedence_disabled_route_preset_default() {
        let ctx = clean_ctx();

        // Outside preset (off) with no explicit route -> NotInPreset.
        let s_off_preset = ok_settings(&[
            (KEY_MODE, "live"),
            (KEY_PRESET, "off"),
            (KEY_DEFAULT_CHANNEL_ID, "900"),
        ]);
        assert_eq!(
            decide(&s_off_preset, LogEvent::MessageDelete, &ctx),
            Decision::Drop(DropReason::NotInPreset)
        );

        // Explicit route enables event even when preset is off.
        let s_route_overrides_preset = ok_settings(&[
            (KEY_MODE, "live"),
            (KEY_PRESET, "off"),
            (KEY_DEFAULT_CHANNEL_ID, "900"),
            (KEY_ROUTES, "message_delete=777"),
        ]);
        assert_eq!(
            decide(&s_route_overrides_preset, LogEvent::MessageDelete, &ctx),
            Decision::Send {
                channel: 777,
                shadow: false,
            }
        );
        assert_eq!(
            decide(&s_route_overrides_preset, LogEvent::MessageEdit, &ctx),
            Decision::Drop(DropReason::NotInPreset)
        );

        // Disabled event still wins over explicit route and preset (even when preset is off).
        let s_disabled_wins = ok_settings(&[
            (KEY_MODE, "live"),
            (KEY_PRESET, "all"),
            (KEY_DEFAULT_CHANNEL_ID, "900"),
            (KEY_ROUTES, "message_delete=777"),
            (KEY_DISABLED_EVENTS, "message_delete"),
            (KEY_IGNORE_CHANNEL_IDS, "100"),
        ]);
        assert_eq!(
            decide(&s_disabled_wins, LogEvent::MessageDelete, &ctx),
            Decision::Drop(DropReason::EventDisabled)
        );
        let s_disabled_before_preset = ok_settings(&[
            (KEY_MODE, "live"),
            (KEY_PRESET, "off"),
            (KEY_DEFAULT_CHANNEL_ID, "900"),
            (KEY_DISABLED_EVENTS, "message_delete"),
        ]);
        assert_eq!(
            decide(&s_disabled_before_preset, LogEvent::MessageDelete, &ctx),
            Decision::Drop(DropReason::EventDisabled)
        );

        // NotInPreset checked before ignore lists.
        let s_preset_before_ignore = ok_settings(&[
            (KEY_MODE, "live"),
            (KEY_PRESET, "minimal"),
            (KEY_DEFAULT_CHANNEL_ID, "900"),
            (KEY_IGNORE_CHANNEL_IDS, "100"),
        ]);
        assert_eq!(
            decide(&s_preset_before_ignore, LogEvent::VoiceJoin, &ctx),
            Decision::Drop(DropReason::NotInPreset)
        );

        // Explicit route overrides default channel; otherwise default channel is used.
        let s_dest = ok_settings(&[
            (KEY_MODE, "live"),
            (KEY_PRESET, "all"),
            (KEY_DEFAULT_CHANNEL_ID, "900"),
            (KEY_ROUTES, "member_ban=888"),
        ]);
        assert_eq!(
            decide(&s_dest, LogEvent::MemberBan, &ctx),
            Decision::Send {
                channel: 888,
                shadow: false,
            }
        );
        assert_eq!(
            decide(&s_dest, LogEvent::MemberJoin, &ctx),
            Decision::Send {
                channel: 900,
                shadow: false,
            }
        );

        // No explicit route and no default channel -> NoDestination.
        let s_no_dest = ok_settings(&[(KEY_MODE, "live"), (KEY_PRESET, "all")]);
        assert_eq!(
            decide(&s_no_dest, LogEvent::MemberJoin, &ctx),
            Decision::Drop(DropReason::NoDestination)
        );
    }

    // ---- 9. Ignore lists and order ----

    #[test]
    fn decide_ignore_lists_and_order() {
        let s = ok_settings(&[
            (KEY_MODE, "live"),
            (KEY_DEFAULT_CHANNEL_ID, "900"),
            (KEY_IGNORE_CHANNEL_IDS, "100,200"),
            (KEY_IGNORE_ROLE_IDS, "400"),
            (KEY_IGNORE_USER_IDS, "300"),
            (KEY_IGNORE_BOTS, "true"),
        ]);

        // All 5 match -> channel wins.
        let ctx_all = Context {
            guild_is_home: Tri::Yes,
            source_channel: Some(100),
            category: Some(200),
            actor: Some(300),
            actor_roles: &[400],
            actor_is_bot: Tri::Yes,
            private_source: Tri::No,
        };
        assert_eq!(
            decide(&s, LogEvent::ModAction, &ctx_all),
            Decision::Drop(DropReason::IgnoredChannel)
        );

        // Channel cleared -> category wins.
        let ctx_cat = Context {
            source_channel: Some(101),
            ..ctx_all
        };
        assert_eq!(
            decide(&s, LogEvent::ModAction, &ctx_cat),
            Decision::Drop(DropReason::IgnoredCategory)
        );

        // Category cleared -> role wins.
        let ctx_role = Context {
            category: Some(201),
            ..ctx_cat
        };
        assert_eq!(
            decide(&s, LogEvent::ModAction, &ctx_role),
            Decision::Drop(DropReason::IgnoredRole)
        );

        // Role cleared -> user wins.
        let ctx_user = Context {
            actor_roles: &[401, 402],
            ..ctx_role
        };
        assert_eq!(
            decide(&s, LogEvent::ModAction, &ctx_user),
            Decision::Drop(DropReason::IgnoredUser)
        );

        // User cleared -> bot wins.
        let ctx_bot = Context {
            actor: Some(301),
            ..ctx_user
        };
        assert_eq!(
            decide(&s, LogEvent::ModAction, &ctx_bot),
            Decision::Drop(DropReason::IgnoredBot)
        );

        // Unknown actor_is_bot does NOT trigger IgnoredBot.
        let ctx_unknown_bot = Context {
            actor_is_bot: Tri::Unknown,
            ..ctx_bot
        };
        assert_eq!(
            decide(&s, LogEvent::ModAction, &ctx_unknown_bot),
            Decision::Send {
                channel: 900,
                shadow: false,
            }
        );

        // ignore_bots=false allows bots.
        let s_allow_bots = ok_settings(&[
            (KEY_MODE, "live"),
            (KEY_DEFAULT_CHANNEL_ID, "900"),
            (KEY_IGNORE_BOTS, "false"),
        ]);
        assert_eq!(
            decide(&s_allow_bots, LogEvent::ModAction, &ctx_bot),
            Decision::Send {
                channel: 900,
                shadow: false,
            }
        );

        // Ignore lists are checked before NoDestination.
        let s_no_dest = ok_settings(&[(KEY_MODE, "live"), (KEY_IGNORE_CHANNEL_IDS, "100")]);
        assert_eq!(
            decide(&s_no_dest, LogEvent::ModAction, &clean_ctx()),
            Decision::Drop(DropReason::IgnoredChannel)
        );
    }

    // ---- 10. Loop prevention & destination_ignored ----

    #[test]
    fn decide_loop_prevention_and_destination_ignored() {
        // Destination itself in ignore_channel_ids -> DestinationIgnored.
        let s_dest_ignored = ok_settings(&[
            (KEY_MODE, "live"),
            (KEY_DEFAULT_CHANNEL_ID, "900"),
            (KEY_ROUTES, "member_ban=901"),
            (KEY_IGNORE_CHANNEL_IDS, "900,901"),
        ]);
        let ctx = clean_ctx();
        assert_eq!(
            decide(&s_dest_ignored, LogEvent::ModAction, &ctx),
            Decision::Drop(DropReason::DestinationIgnored)
        );
        assert_eq!(
            decide(&s_dest_ignored, LogEvent::MemberBan, &ctx),
            Decision::Drop(DropReason::DestinationIgnored)
        );

        // Destination == source_channel on message_* events -> DestinationIgnored.
        let s_loop = ok_settings(&[(KEY_MODE, "live"), (KEY_DEFAULT_CHANNEL_ID, "100")]);
        for ev in [
            LogEvent::MessageDelete,
            LogEvent::MessageEdit,
            LogEvent::MessageBulkDelete,
        ] {
            assert_eq!(
                decide(&s_loop, ev, &ctx),
                Decision::Drop(DropReason::DestinationIgnored),
                "loop guard for {}",
                ev.code()
            );
        }

        // Non-message event whose source_channel == destination (not in ignore list) still Sends.
        assert_eq!(
            decide(&s_loop, LogEvent::ChannelUpdate, &ctx),
            Decision::Send {
                channel: 100,
                shadow: false,
            }
        );
    }

    // ---- 11. Sentinel test: no id or value in Debug / Display / errors ----

    #[test]
    fn debug_display_error_sentinel_never_leaks_ids_or_values() {
        let s = ok_settings(&[
            (KEY_MODE, "live"),
            (KEY_DEFAULT_CHANNEL_ID, "987654321012345"),
            (KEY_ROUTES, "mod_action=876543210987654"),
            (KEY_IGNORE_CHANNEL_IDS, "765432109876543"),
            (KEY_IGNORE_ROLE_IDS, "654321098765432"),
            (KEY_IGNORE_USER_IDS, "543210987654321"),
        ]);
        let roles = [654321098765432u64];
        let ctx = Context {
            guild_is_home: Tri::Yes,
            source_channel: Some(111222333444555),
            category: Some(222333444555666),
            actor: Some(333444555666777),
            actor_roles: &roles,
            actor_is_bot: Tri::No,
            private_source: Tri::No,
        };
        let send_dec = Decision::Send {
            channel: 876543210987654,
            shadow: false,
        };
        let drop_dec = Decision::Drop(DropReason::IgnoredChannel);

        let sentinels = [
            "987654321012345",
            "876543210987654",
            "765432109876543",
            "654321098765432",
            "543210987654321",
            "111222333444555",
            "222333444555666",
            "333444555666777",
        ];
        for rendered in [
            format!("{s:?}"),
            format!("{ctx:?}"),
            format!("{send_dec:?}"),
            format!("{drop_dec:?}"),
        ] {
            for sentinel in sentinels {
                assert!(
                    !rendered.contains(sentinel),
                    "sentinel {sentinel} leaked in {rendered}"
                );
            }
        }

        // Secret value in every key that can error must never appear in Display or Debug.
        let secret = "S3CR3T_V4LU3";
        for key in [
            KEY_DEFAULT_CHANNEL_ID,
            KEY_PRESET,
            KEY_ROUTES,
            KEY_DISABLED_EVENTS,
            KEY_IGNORE_CHANNEL_IDS,
            KEY_IGNORE_ROLE_IDS,
            KEY_IGNORE_USER_IDS,
            KEY_IGNORE_BOTS,
        ] {
            let err = settings_from(&[(key, secret)]).expect_err(key);
            let disp = format!("{err}");
            let dbg = format!("{err:?}");
            assert!(disp.contains(key));
            assert!(!disp.contains(secret), "secret leaked in Display: {disp}");
            assert!(!dbg.contains(secret), "secret leaked in Debug: {dbg}");
        }
    }

    // ---- 12. Totality & bounds (10k-char inputs, u64 extremes, empty lists) ----

    #[test]
    fn totality_10k_strings_and_u64_extremes() {
        let big_commas = ",".repeat(10_000);
        let big_digits = "9".repeat(10_000);
        let big_garbage = "x=1,".repeat(2_500);
        for big in [&big_commas, &big_digits, &big_garbage] {
            for key in [
                KEY_MODE,
                KEY_DEFAULT_CHANNEL_ID,
                KEY_PRESET,
                KEY_ROUTES,
                KEY_DISABLED_EVENTS,
                KEY_IGNORE_CHANNEL_IDS,
                KEY_IGNORE_ROLE_IDS,
                KEY_IGNORE_USER_IDS,
                KEY_IGNORE_BOTS,
            ] {
                let _ = settings_from(&[(key, big.as_str())]);
            }
        }

        let s = ok_settings(&[
            (KEY_MODE, "live"),
            (KEY_DEFAULT_CHANNEL_ID, "18446744073709551615"),
        ]);
        let extreme_roles = [0u64, 1, u64::MAX];
        let ctx = Context {
            guild_is_home: Tri::Yes,
            source_channel: Some(0),
            category: Some(u64::MAX),
            actor: Some(0),
            actor_roles: &extreme_roles,
            actor_is_bot: Tri::Unknown,
            private_source: Tri::No,
        };
        assert_eq!(
            decide(&s, LogEvent::ModAction, &ctx),
            Decision::Send {
                channel: u64::MAX,
                shadow: false,
            }
        );
    }

    // ---- 13. Seeded 20,000-case property sweep ----

    struct XorShift64(u64);
    impl XorShift64 {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn range(&mut self, upper: usize) -> usize {
            (self.next() as usize) % upper
        }
        fn tri(&mut self) -> Tri {
            match self.range(3) {
                0 => Tri::Yes,
                1 => Tri::No,
                _ => Tri::Unknown,
            }
        }
    }

    #[test]
    fn seeded_sweep_20000_invariants() {
        let mut rng = XorShift64(0x5EED_1620_2000_u64);
        let mut sent_live = 0usize;
        let mut sent_shadow = 0usize;
        let mut drop_counts = [0usize; 12];

        for _ in 0..20_000 {
            let mode_str = match rng.range(4) {
                0 => "off",
                1 => "shadow",
                2 => "live",
                _ => "live",
            };
            let preset_str = match rng.range(4) {
                0 => "all",
                1 => "moderation",
                2 => "minimal",
                _ => "off",
            };
            let default_ch = if rng.range(4) == 0 {
                String::new()
            } else {
                ((rng.range(10) + 1) as u64).to_string()
            };

            // 0..=3 explicit routes
            let n_routes = rng.range(4);
            let mut route_events = Vec::new();
            let mut route_parts = Vec::new();
            for _ in 0..n_routes {
                let ev = LogEvent::ALL[rng.range(LogEvent::ALL.len())];
                if !route_events.contains(&ev) {
                    route_events.push(ev);
                    let ch = (rng.range(10) + 1) as u64;
                    route_parts.push(format!("{}={ch}", ev.code()));
                }
            }
            let routes_str = route_parts.join(",");

            // 0..=3 disabled events
            let n_dis = rng.range(4);
            let dis_str = (0..n_dis)
                .map(|_| LogEvent::ALL[rng.range(LogEvent::ALL.len())].code())
                .collect::<Vec<_>>()
                .join(",");

            // Ignore lists from small ID pool 1..=10 so collisions happen frequently
            let make_ids = |r: &mut XorShift64| -> String {
                let n = r.range(3);
                (0..n)
                    .map(|_| ((r.range(10) + 1) as u64).to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            };
            let ign_ch = make_ids(&mut rng);
            let ign_role = make_ids(&mut rng);
            let ign_user = make_ids(&mut rng);
            let ign_bots = if rng.range(2) == 0 { "true" } else { "false" };

            let settings = ok_settings(&[
                (KEY_MODE, mode_str),
                (KEY_DEFAULT_CHANNEL_ID, &default_ch),
                (KEY_PRESET, preset_str),
                (KEY_ROUTES, &routes_str),
                (KEY_DISABLED_EVENTS, &dis_str),
                (KEY_IGNORE_CHANNEL_IDS, &ign_ch),
                (KEY_IGNORE_ROLE_IDS, &ign_role),
                (KEY_IGNORE_USER_IDS, &ign_user),
                (KEY_IGNORE_BOTS, ign_bots),
            ]);

            let event = LogEvent::ALL[rng.range(LogEvent::ALL.len())];
            let roles_len = rng.range(3);
            let mut roles_buf = [0u64; 2];
            for slot in roles_buf.iter_mut().take(roles_len) {
                *slot = (rng.range(10) + 1) as u64;
            }
            let ctx = Context {
                guild_is_home: if rng.range(4) == 0 {
                    rng.tri()
                } else {
                    Tri::Yes
                },
                source_channel: if rng.range(6) == 0 {
                    None
                } else {
                    Some((rng.range(10) + 1) as u64)
                },
                category: if rng.range(4) == 0 {
                    None
                } else {
                    Some((rng.range(10) + 1) as u64)
                },
                actor: if rng.range(5) == 0 {
                    None
                } else {
                    Some((rng.range(10) + 1) as u64)
                },
                actor_roles: &roles_buf[..roles_len],
                actor_is_bot: rng.tri(),
                private_source: if rng.range(4) == 0 {
                    rng.tri()
                } else {
                    Tri::No
                },
            };

            let d1 = decide(&settings, event, &ctx);
            let d2 = decide(&settings, event, &ctx);
            // Invariant 7: determinism.
            assert_eq!(d1, d2);

            match d1 {
                Decision::Send { channel, shadow } => {
                    // Invariant 5: mode off never Sends.
                    assert_ne!(settings.mode(), Mode::Off);
                    assert_eq!(shadow, settings.mode() == Mode::Shadow);
                    // Invariant 1: foreign/unknown guild & private/unknown-private never Send.
                    assert_eq!(ctx.guild_is_home, Tri::Yes);
                    assert_eq!(ctx.private_source, Tri::No);
                    // Invariant 3: disabled event never Sends.
                    assert!(!settings.is_disabled(event));
                    // Invariant 4: ignored actor/channel never Sends.
                    if let Some(sc) = ctx.source_channel {
                        assert!(!settings.ignore_channel_ids().contains(&sc));
                    }
                    if let Some(cat) = ctx.category {
                        assert!(!settings.ignore_channel_ids().contains(&cat));
                    }
                    assert!(!ctx
                        .actor_roles
                        .iter()
                        .any(|r| settings.ignore_role_ids().contains(r)));
                    if let Some(u) = ctx.actor {
                        assert!(!settings.ignore_user_ids().contains(&u));
                    }
                    if settings.ignore_bots() {
                        assert_ne!(ctx.actor_is_bot, Tri::Yes);
                    }
                    // Invariant 2: Send destination is never in the ignore lists.
                    assert!(!settings.ignore_channel_ids().contains(&channel));
                    // Invariant 6: Send for a message event never targets its own source channel.
                    if event.is_message_event() {
                        assert_ne!(ctx.source_channel, Some(channel));
                    }
                    if shadow {
                        sent_shadow += 1;
                    } else {
                        sent_live += 1;
                    }
                }
                Decision::Drop(reason) => {
                    let idx = DropReason::ALL
                        .iter()
                        .position(|r| *r == reason)
                        .expect("known DropReason");
                    drop_counts[idx] += 1;
                }
            }
        }

        assert!(sent_live > 0, "sweep must exercise live sends");
        assert!(sent_shadow > 0, "sweep must exercise shadow sends");
        for (i, reason) in DropReason::ALL.iter().enumerate() {
            assert!(
                drop_counts[i] > 0,
                "sweep must exercise drop reason {}",
                reason.code()
            );
        }
    }
}
