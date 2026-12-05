//! Pure policy for the extended log events the general logger does not cover yet: thread
//! create/update/delete, stage instance start/end, sticker changes, scheduled events,
//! soundboard changes and webhook updates.
//!
//! [`classify`] turns validated settings plus plain event facts into either a content-free
//! [`LogPlan`] or a stable [`SkipReason`]. It stores nothing, talks to no Discord, reads no
//! clock (time is an injected `i64` of unix seconds) and does no I/O or randomness.
//!
//! Routing is DELEGATED to [`super::policy::decide`]: every kind maps onto an existing
//! [`LogEvent`], so destinations, presets, ignore lists, disabled events and the router's own
//! mode keep their LG2 meaning. Privacy exclusions are delegated to
//! [`crate::privacy_scope::may_log`]. Nothing here re-implements either.
//!
//! Privacy: facts and plans hold ids and counts only, never a name, text, URL or token. No id
//! appears in any `Debug`, `Display` or error; a bad setting names its KEY only.

use std::fmt;

use super::policy::{decide, Context, Decision, DropReason, LogEvent, RouteSettings, Tri};
use crate::privacy_scope::{self, ChannelFacts, LogDecision, ParentResolution, Scope};
use crate::settings::{parse_mode, Mode, SettingError};

pub const KEY_MODE: &str = "LOGEXT_MODE";
pub const KEY_ENABLED_KINDS: &str = "LOGEXT_ENABLED_KINDS";

/// Most changed things (fields, stickers, sounds) one event may report; one more is malformed.
pub const MAX_CHANGED: u32 = 100;
/// Oldest event, in seconds before `now`, that is still planned; one more is stale.
pub const MAX_EVENT_AGE_SECS: i64 = 3_600;
/// Furthest an event may sit after `now`; one more second is malformed (clock skew guard).
pub const MAX_FUTURE_SKEW_SECS: i64 = 60;

// ---------------------------------------------------------------------------
// Kinds.
// ---------------------------------------------------------------------------

/// What a plan may show about the subject; contents, URLs and tokens are never representable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Redaction {
    /// The public name of the subject may be shown (it is never a private or ticket subject).
    NamesAllowed,
    /// Counts and codes only; no name at all.
    CountsOnly,
}

impl Redaction {
    pub fn code(self) -> &'static str {
        match self {
            Self::NamesAllowed => "names_allowed",
            Self::CountsOnly => "counts_only",
        }
    }
}

/// An extended log event kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum ExtKind {
    ThreadCreate = 0,
    ThreadUpdate = 1,
    ThreadDelete = 2,
    StageStart = 3,
    StageEnd = 4,
    StickerChange = 5,
    ScheduledEventCreate = 6,
    ScheduledEventUpdate = 7,
    ScheduledEventDelete = 8,
    SoundboardChange = 9,
    WebhookUpdate = 10,
}

impl ExtKind {
    pub const ALL: [ExtKind; 11] = [
        ExtKind::ThreadCreate,
        ExtKind::ThreadUpdate,
        ExtKind::ThreadDelete,
        ExtKind::StageStart,
        ExtKind::StageEnd,
        ExtKind::StickerChange,
        ExtKind::ScheduledEventCreate,
        ExtKind::ScheduledEventUpdate,
        ExtKind::ScheduledEventDelete,
        ExtKind::SoundboardChange,
        ExtKind::WebhookUpdate,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::ThreadCreate => "thread_create",
            Self::ThreadUpdate => "thread_update",
            Self::ThreadDelete => "thread_delete",
            Self::StageStart => "stage_start",
            Self::StageEnd => "stage_end",
            Self::StickerChange => "sticker_change",
            Self::ScheduledEventCreate => "scheduled_event_create",
            Self::ScheduledEventUpdate => "scheduled_event_update",
            Self::ScheduledEventDelete => "scheduled_event_delete",
            Self::SoundboardChange => "soundboard_change",
            Self::WebhookUpdate => "webhook_update",
        }
    }

    /// Case-insensitive and trimmed; anything else (including empty) is `None`.
    pub fn from_code(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "thread_create" => Some(Self::ThreadCreate),
            "thread_update" => Some(Self::ThreadUpdate),
            "thread_delete" => Some(Self::ThreadDelete),
            "stage_start" => Some(Self::StageStart),
            "stage_end" => Some(Self::StageEnd),
            "sticker_change" => Some(Self::StickerChange),
            "scheduled_event_create" => Some(Self::ScheduledEventCreate),
            "scheduled_event_update" => Some(Self::ScheduledEventUpdate),
            "scheduled_event_delete" => Some(Self::ScheduledEventDelete),
            "soundboard_change" => Some(Self::SoundboardChange),
            "webhook_update" => Some(Self::WebhookUpdate),
            _ => None,
        }
    }

    /// The existing LG2 event this kind is routed as. Presets, per-event routes and the
    /// disabled-events list of `LOGROUTE_*` therefore apply to it unchanged.
    pub fn route_event(self) -> LogEvent {
        match self {
            Self::ThreadCreate | Self::ScheduledEventCreate => LogEvent::ChannelCreate,
            Self::ThreadDelete | Self::ScheduledEventDelete => LogEvent::ChannelDelete,
            Self::ThreadUpdate
            | Self::StageStart
            | Self::StageEnd
            | Self::ScheduledEventUpdate
            | Self::WebhookUpdate => LogEvent::ChannelUpdate,
            Self::StickerChange | Self::SoundboardChange => LogEvent::EmojiChange,
        }
    }

    /// Kinds that always happen inside a channel; facts without one are malformed. Sticker
    /// and soundboard changes are guild-level, and a scheduled event may be external.
    pub fn requires_channel(self) -> bool {
        matches!(
            self,
            Self::ThreadCreate
                | Self::ThreadUpdate
                | Self::ThreadDelete
                | Self::StageStart
                | Self::StageEnd
                | Self::WebhookUpdate
        )
    }

    /// Kinds that only mean something when at least one thing changed.
    pub fn needs_change(self) -> bool {
        matches!(
            self,
            Self::ThreadUpdate
                | Self::ScheduledEventUpdate
                | Self::StickerChange
                | Self::SoundboardChange
        )
    }

    /// Webhook events show counts only (no name, and never a URL or token); the rest may show
    /// the public name of a subject that already passed the privacy and private-source checks.
    pub fn redaction(self) -> Redaction {
        match self {
            Self::WebhookUpdate => Redaction::CountsOnly,
            _ => Redaction::NamesAllowed,
        }
    }
}

// ---------------------------------------------------------------------------
// Settings.
// ---------------------------------------------------------------------------

/// Validated `LOGEXT_*` settings. Build with [`ExtSettings::from_lookup`].
#[derive(Clone, PartialEq, Eq)]
pub struct ExtSettings {
    mode: Mode,
    enabled: [bool; 11],
}

impl Default for ExtSettings {
    fn default() -> Self {
        Self {
            mode: Mode::Off,
            enabled: [false; 11],
        }
    }
}

impl fmt::Debug for ExtSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExtSettings")
            .field("mode", &self.mode)
            .field(
                "enabled_count",
                &self.enabled.iter().filter(|e| **e).count(),
            )
            .finish()
    }
}

impl ExtSettings {
    /// Unset keys take the defaults (mode off, no kinds). An unknown mode reads as off. An
    /// unknown, duplicate or empty kind refuses the whole `LOGEXT_ENABLED_KINDS` key; the
    /// error names the KEY only and never echoes the value.
    pub fn from_lookup<F>(lookup: F) -> Result<Self, SettingError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let mode = parse_mode(KEY_MODE, lookup(KEY_MODE).as_deref()).unwrap_or(Mode::Off);
        let enabled = parse_enabled_kinds(lookup(KEY_ENABLED_KINDS).as_deref())?;
        Ok(Self { mode, enabled })
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn is_enabled(&self, kind: ExtKind) -> bool {
        self.enabled[kind as usize]
    }
}

fn parse_enabled_kinds(raw: Option<&str>) -> Result<[bool; 11], SettingError> {
    let mut enabled = [false; 11];
    let s = match raw {
        Some(s) => s.trim(),
        None => return Ok(enabled),
    };
    if s.is_empty() {
        return Ok(enabled);
    }
    for part in s.split(',') {
        let kind = ExtKind::from_code(part)
            .ok_or_else(|| SettingError::InvalidValue(KEY_ENABLED_KINDS.to_string()))?;
        let slot = &mut enabled[kind as usize];
        if *slot {
            return Err(SettingError::InvalidValue(KEY_ENABLED_KINDS.to_string()));
        }
        *slot = true;
    }
    Ok(enabled)
}

// ---------------------------------------------------------------------------
// Facts and outcomes.
// ---------------------------------------------------------------------------

/// Plain facts about one extended event. Ids and counts only: there is no field that could
/// carry a name, text, URL or token.
#[derive(Clone, Copy)]
pub struct ExtFacts<'a> {
    pub kind: ExtKind,
    /// When the event happened, unix seconds.
    pub at: i64,
    pub guild_is_home: Tri,
    /// Private thread, ticket channel or unknown: anything but `Tri::No` is never logged.
    pub private_source: Tri,
    /// The channel (for a thread: the thread) with its parent and category resolutions.
    pub channel: Option<&'a ChannelFacts>,
    pub actor: Option<u64>,
    pub actor_roles: &'a [u64],
    pub actor_is_bot: Tri,
    /// How many fields, stickers or sounds changed.
    pub changed: u32,
}

impl fmt::Debug for ExtFacts<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExtFacts")
            .field("kind", &self.kind.code())
            .field("guild_is_home", &self.guild_is_home)
            .field("private_source", &self.private_source)
            .field("has_channel", &self.channel.is_some())
            .field("has_actor", &self.actor.is_some())
            .field("actor_roles_count", &self.actor_roles.len())
            .field("actor_is_bot", &self.actor_is_bot)
            .field("changed", &self.changed)
            .finish()
    }
}

/// Why an event is not planned. Codes are stable and never carry an id, name or text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// `LOGEXT_MODE` is off.
    ExtOff,
    /// The kind is not in `LOGEXT_ENABLED_KINDS`.
    KindNotEnabled,
    /// Impossible or inconsistent facts (fail closed).
    MalformedFacts,
    /// The event is older than [`MAX_EVENT_AGE_SECS`].
    StaleEvent,
    /// An update-like kind reported nothing changed.
    NoChange,
    /// A parent or category lookup is unresolved (fail closed).
    UnknownLookup,
    /// The channel, its parent or its category is privacy-excluded.
    PrivacyExcluded,
    /// The LG2 router dropped it; the router's own reason is carried.
    Route(DropReason),
}

impl SkipReason {
    /// The reasons this module raises itself; routing reasons are `Route(DropReason::ALL)`.
    pub const OWN: [SkipReason; 7] = [
        SkipReason::ExtOff,
        SkipReason::KindNotEnabled,
        SkipReason::MalformedFacts,
        SkipReason::StaleEvent,
        SkipReason::NoChange,
        SkipReason::UnknownLookup,
        SkipReason::PrivacyExcluded,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::ExtOff => "ext_off",
            Self::KindNotEnabled => "kind_not_enabled",
            Self::MalformedFacts => "malformed_facts",
            Self::StaleEvent => "stale_event",
            Self::NoChange => "no_change",
            Self::UnknownLookup => "unknown_lookup",
            Self::PrivacyExcluded => "privacy_excluded",
            Self::Route(reason) => match reason {
                DropReason::ModeOff => "route_mode_off",
                DropReason::ForeignGuild => "route_foreign_guild",
                DropReason::PrivateSource => "route_private_source",
                DropReason::EventDisabled => "route_event_disabled",
                DropReason::NotInPreset => "route_not_in_preset",
                DropReason::IgnoredChannel => "route_ignored_channel",
                DropReason::IgnoredCategory => "route_ignored_category",
                DropReason::IgnoredRole => "route_ignored_role",
                DropReason::IgnoredUser => "route_ignored_user",
                DropReason::IgnoredBot => "route_ignored_bot",
                DropReason::NoDestination => "route_no_destination",
                DropReason::DestinationIgnored => "route_destination_ignored",
            },
        }
    }
}

/// A content-free instruction for a later card to act on. Plans come only from [`classify`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct LogPlan {
    kind: ExtKind,
    destination: u64,
    apply: bool,
    changed: u32,
    redaction: Redaction,
}

impl LogPlan {
    pub fn kind(&self) -> ExtKind {
        self.kind
    }

    /// The channel the LG2 router chose.
    pub fn destination(&self) -> u64 {
        self.destination
    }

    /// `false` in shadow (either this module's or the router's): observe, never send.
    pub fn apply(&self) -> bool {
        self.apply
    }

    pub fn changed(&self) -> u32 {
        self.changed
    }

    pub fn redaction(&self) -> Redaction {
        self.redaction
    }
}

impl fmt::Debug for LogPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LogPlan")
            .field("kind", &self.kind.code())
            .field("apply", &self.apply)
            .field("changed", &self.changed)
            .field("redaction", &self.redaction.code())
            .finish()
    }
}

/// The answer of [`classify`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Plan(LogPlan),
    Skip(SkipReason),
}

impl fmt::Debug for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Plan(plan) => f.debug_tuple("Plan").field(plan).finish(),
            Self::Skip(reason) => f.debug_tuple("Skip").field(&reason.code()).finish(),
        }
    }
}

// ---------------------------------------------------------------------------
// classify.
// ---------------------------------------------------------------------------

fn unresolved(r: &ParentResolution) -> bool {
    matches!(r, ParentResolution::Unknown)
}

fn resolved_id(r: &ParentResolution) -> Option<u64> {
    match r {
        ParentResolution::Id(id) => Some(*id),
        ParentResolution::None | ParentResolution::Unknown => None,
    }
}

/// Decides whether and where to log one extended event. Total and deterministic.
///
/// Checks run top to bottom and the first that fires wins:
/// 1. `LOGEXT_MODE` off, 2. kind not enabled, 3. malformed facts, 4. stale event,
/// 5. update with nothing changed, 6. unresolved lookup, 7. privacy exclusion
/// ([`privacy_scope::may_log`]), 8. the LG2 router ([`decide`]) for the mapped event and,
/// for a threaded channel, again for its parent channel.
///
/// A plan is `apply = false` unless BOTH this module and the router are live.
pub fn classify(
    settings: &ExtSettings,
    routing: &RouteSettings,
    scope: &Scope,
    facts: &ExtFacts<'_>,
    now: i64,
) -> Outcome {
    let skip = Outcome::Skip;
    if settings.mode == Mode::Off {
        return skip(SkipReason::ExtOff);
    }
    let kind = facts.kind;
    if !settings.is_enabled(kind) {
        return skip(SkipReason::KindNotEnabled);
    }

    // Malformed facts fail closed.
    if facts.changed > MAX_CHANGED {
        return skip(SkipReason::MalformedFacts);
    }
    let age = match now.checked_sub(facts.at) {
        Some(age) => age,
        None => return skip(SkipReason::MalformedFacts),
    };
    if age < -MAX_FUTURE_SKEW_SECS {
        return skip(SkipReason::MalformedFacts);
    }
    let channel = match facts.channel {
        Some(c) => {
            if c.guild_id.is_none() || c.channel_id.is_none() {
                return skip(SkipReason::MalformedFacts);
            }
            Some(c)
        }
        None if kind.requires_channel() => return skip(SkipReason::MalformedFacts),
        None => None,
    };

    if age > MAX_EVENT_AGE_SECS {
        return skip(SkipReason::StaleEvent);
    }
    if kind.needs_change() && facts.changed == 0 {
        return skip(SkipReason::NoChange);
    }

    if let Some(c) = channel {
        if unresolved(&c.parent_id)
            || unresolved(&c.category_id)
            || unresolved(&c.old_parent_id)
            || unresolved(&c.new_parent_id)
        {
            return skip(SkipReason::UnknownLookup);
        }
        match privacy_scope::may_log(scope, c) {
            LogDecision::Allow => {}
            LogDecision::Skip(privacy_scope::SkipReason::UnknownLookup) => {
                return skip(SkipReason::UnknownLookup)
            }
            LogDecision::Skip(_) => return skip(SkipReason::PrivacyExcluded),
        }
    }

    // Delegate routing to LG2.
    let event = kind.route_event();
    let ctx = Context {
        guild_is_home: facts.guild_is_home,
        source_channel: channel.and_then(|c| c.channel_id),
        category: channel.and_then(|c| resolved_id(&c.category_id)),
        actor: facts.actor,
        actor_roles: facts.actor_roles,
        actor_is_bot: facts.actor_is_bot,
        private_source: facts.private_source,
    };
    let (destination, router_shadow) = match decide(routing, event, &ctx) {
        Decision::Send { channel, shadow } => (channel, shadow),
        Decision::Drop(reason) => return skip(SkipReason::Route(reason)),
    };
    // The router only checks the source channel and category against its ignore lists; a
    // thread's parent channel is checked by asking it again with the parent as the source.
    if let Some(parent) = channel.and_then(|c| resolved_id(&c.parent_id)) {
        let parent_ctx = Context {
            source_channel: Some(parent),
            ..ctx
        };
        if let Decision::Drop(reason) = decide(routing, event, &parent_ctx) {
            return skip(SkipReason::Route(reason));
        }
    }

    Outcome::Plan(LogPlan {
        kind,
        destination,
        apply: settings.mode == Mode::Live && !router_shadow,
        changed: facts.changed,
        redaction: kind.redaction(),
    })
}
// ---------------------------------------------------------------------------
// Tests (RED first: literal expectations).
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::super::policy as rp;
    use super::*;
    use std::collections::HashSet;

    const NOW: i64 = 1_800_000_000;
    const GUILD: u64 = 11;
    const THREAD: u64 = 5000;
    const PARENT: u64 = 4000;
    const CAT: u64 = 3000;
    const DEST: u64 = 9000;
    const ACTOR: u64 = 70;

    fn ext_from(pairs: &[(&str, &str)]) -> Result<ExtSettings, SettingError> {
        ExtSettings::from_lookup(|k| {
            pairs
                .iter()
                .find(|(pk, _)| *pk == k)
                .map(|(_, v)| (*v).to_string())
        })
    }

    fn ext(mode: &str, kinds: &str) -> ExtSettings {
        ext_from(&[(KEY_MODE, mode), (KEY_ENABLED_KINDS, kinds)]).expect("valid ext settings")
    }

    fn all_kinds() -> String {
        ExtKind::ALL
            .iter()
            .map(|k| k.code())
            .collect::<Vec<_>>()
            .join(",")
    }

    fn ext_live() -> ExtSettings {
        ext("live", &all_kinds())
    }

    fn route(pairs: &[(&str, &str)]) -> RouteSettings {
        RouteSettings::from_lookup(|k| {
            pairs
                .iter()
                .find(|(pk, _)| *pk == k)
                .map(|(_, v)| (*v).to_string())
        })
        .expect("valid route settings")
    }

    fn route_live() -> RouteSettings {
        route(&[(rp::KEY_MODE, "live"), (rp::KEY_DEFAULT_CHANNEL_ID, "9000")])
    }

    fn empty_scope() -> Scope {
        Scope::new(vec![], vec![], vec![])
    }

    fn chan() -> ChannelFacts {
        ChannelFacts {
            guild_id: Some(GUILD),
            channel_id: Some(THREAD),
            parent_id: ParentResolution::Id(PARENT),
            category_id: ParentResolution::Id(CAT),
            old_parent_id: ParentResolution::None,
            new_parent_id: ParentResolution::None,
        }
    }

    fn facts(kind: ExtKind, channel: Option<&ChannelFacts>) -> ExtFacts<'_> {
        ExtFacts {
            kind,
            at: NOW,
            guild_is_home: Tri::Yes,
            private_source: Tri::No,
            channel,
            actor: Some(ACTOR),
            actor_roles: &[],
            actor_is_bot: Tri::No,
            changed: 1,
        }
    }

    fn run(e: &ExtSettings, r: &RouteSettings, s: &Scope, f: &ExtFacts<'_>) -> Outcome {
        classify(e, r, s, f, NOW)
    }

    fn skip(reason: SkipReason) -> Outcome {
        Outcome::Skip(reason)
    }

    fn plan(kind: ExtKind, destination: u64, apply: bool, changed: u32) -> Outcome {
        Outcome::Plan(LogPlan {
            kind,
            destination,
            apply,
            changed,
            redaction: kind.redaction(),
        })
    }

    // ---- 1. Kind table with an exhaustive-match guard ----

    #[test]
    fn kind_table_is_exhaustive_and_literal() {
        assert_eq!(ExtKind::ALL.len(), 11);
        let mut seen = HashSet::new();
        for kind in ExtKind::ALL {
            // (code, routed as, requires channel, needs change, redaction)
            let (code, routed, requires_channel, needs_change, redaction) = match kind {
                ExtKind::ThreadCreate => (
                    "thread_create",
                    LogEvent::ChannelCreate,
                    true,
                    false,
                    Redaction::NamesAllowed,
                ),
                ExtKind::ThreadUpdate => (
                    "thread_update",
                    LogEvent::ChannelUpdate,
                    true,
                    true,
                    Redaction::NamesAllowed,
                ),
                ExtKind::ThreadDelete => (
                    "thread_delete",
                    LogEvent::ChannelDelete,
                    true,
                    false,
                    Redaction::NamesAllowed,
                ),
                ExtKind::StageStart => (
                    "stage_start",
                    LogEvent::ChannelUpdate,
                    true,
                    false,
                    Redaction::NamesAllowed,
                ),
                ExtKind::StageEnd => (
                    "stage_end",
                    LogEvent::ChannelUpdate,
                    true,
                    false,
                    Redaction::NamesAllowed,
                ),
                ExtKind::StickerChange => (
                    "sticker_change",
                    LogEvent::EmojiChange,
                    false,
                    true,
                    Redaction::NamesAllowed,
                ),
                ExtKind::ScheduledEventCreate => (
                    "scheduled_event_create",
                    LogEvent::ChannelCreate,
                    false,
                    false,
                    Redaction::NamesAllowed,
                ),
                ExtKind::ScheduledEventUpdate => (
                    "scheduled_event_update",
                    LogEvent::ChannelUpdate,
                    false,
                    true,
                    Redaction::NamesAllowed,
                ),
                ExtKind::ScheduledEventDelete => (
                    "scheduled_event_delete",
                    LogEvent::ChannelDelete,
                    false,
                    false,
                    Redaction::NamesAllowed,
                ),
                ExtKind::SoundboardChange => (
                    "soundboard_change",
                    LogEvent::EmojiChange,
                    false,
                    true,
                    Redaction::NamesAllowed,
                ),
                ExtKind::WebhookUpdate => (
                    "webhook_update",
                    LogEvent::ChannelUpdate,
                    true,
                    false,
                    Redaction::CountsOnly,
                ),
            };
            assert_eq!(kind.code(), code);
            assert_eq!(kind.route_event(), routed, "route_event {code}");
            assert_eq!(kind.requires_channel(), requires_channel, "channel {code}");
            assert_eq!(kind.needs_change(), needs_change, "change {code}");
            assert_eq!(kind.redaction(), redaction, "redaction {code}");
            assert_eq!(ExtKind::from_code(code), Some(kind));
            assert_eq!(kind as usize, seen.len(), "discriminant order {code}");
            assert!(seen.insert(code), "duplicate code {code}");
        }
        assert_eq!(
            ExtKind::from_code("  Thread_CREATE "),
            Some(ExtKind::ThreadCreate)
        );
        assert_eq!(ExtKind::from_code(""), None);
        assert_eq!(ExtKind::from_code("thread"), None);
        assert_eq!(ExtKind::from_code("thread_create,thread_update"), None);
        // The extended codes never collide with an LG2 event code.
        for kind in ExtKind::ALL {
            assert_eq!(LogEvent::from_code(kind.code()), None, "{}", kind.code());
        }
    }

    #[test]
    fn skip_reason_table_is_exhaustive_and_literal() {
        assert_eq!(SkipReason::OWN.len(), 7);
        let mut all: Vec<SkipReason> = SkipReason::OWN.to_vec();
        all.extend(DropReason::ALL.iter().map(|d| SkipReason::Route(*d)));
        assert_eq!(all.len(), 19);
        let mut seen = HashSet::new();
        for reason in all {
            let expected = match reason {
                SkipReason::ExtOff => "ext_off",
                SkipReason::KindNotEnabled => "kind_not_enabled",
                SkipReason::MalformedFacts => "malformed_facts",
                SkipReason::StaleEvent => "stale_event",
                SkipReason::NoChange => "no_change",
                SkipReason::UnknownLookup => "unknown_lookup",
                SkipReason::PrivacyExcluded => "privacy_excluded",
                SkipReason::Route(d) => match d {
                    DropReason::ModeOff => "route_mode_off",
                    DropReason::ForeignGuild => "route_foreign_guild",
                    DropReason::PrivateSource => "route_private_source",
                    DropReason::EventDisabled => "route_event_disabled",
                    DropReason::NotInPreset => "route_not_in_preset",
                    DropReason::IgnoredChannel => "route_ignored_channel",
                    DropReason::IgnoredCategory => "route_ignored_category",
                    DropReason::IgnoredRole => "route_ignored_role",
                    DropReason::IgnoredUser => "route_ignored_user",
                    DropReason::IgnoredBot => "route_ignored_bot",
                    DropReason::NoDestination => "route_no_destination",
                    DropReason::DestinationIgnored => "route_destination_ignored",
                },
            };
            assert_eq!(reason.code(), expected);
            assert!(seen.insert(expected), "duplicate skip code {expected}");
        }
        assert_eq!(Redaction::NamesAllowed.code(), "names_allowed");
        assert_eq!(Redaction::CountsOnly.code(), "counts_only");
    }

    // ---- 2. Settings ----

    #[test]
    fn settings_default_is_off_and_empty() {
        for s in [ExtSettings::default(), ext_from(&[]).unwrap()] {
            assert_eq!(s.mode(), Mode::Off);
            assert!(ExtKind::ALL.iter().all(|k| !s.is_enabled(*k)));
        }
        assert_eq!(KEY_MODE, "LOGEXT_MODE");
        assert_eq!(KEY_ENABLED_KINDS, "LOGEXT_ENABLED_KINDS");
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
            ("on", Mode::Off),
            ("LIVEE", Mode::Off),
        ];
        for (raw, expected) in cases {
            let s = ext_from(&[(KEY_MODE, raw)]).expect("a mode never errors");
            assert_eq!(s.mode(), expected, "mode={raw:?}");
        }
        // A bad kinds list still errors even when the mode is garbage.
        assert!(ext_from(&[(KEY_MODE, "zzz"), (KEY_ENABLED_KINDS, "nope")]).is_err());
    }

    #[test]
    fn settings_kinds_valid_forms() {
        let s = ext_from(&[(
            KEY_ENABLED_KINDS,
            " Thread_Create , stage_end,WEBHOOK_UPDATE ",
        )])
        .unwrap();
        let on: Vec<&str> = ExtKind::ALL
            .iter()
            .filter(|k| s.is_enabled(**k))
            .map(|k| k.code())
            .collect();
        assert_eq!(on, ["thread_create", "stage_end", "webhook_update"]);
        for blank in ["", "   ", "\t"] {
            let s = ext_from(&[(KEY_ENABLED_KINDS, blank)]).unwrap();
            assert!(ExtKind::ALL.iter().all(|k| !s.is_enabled(*k)), "{blank:?}");
        }
        // Boundary: all 11 distinct kinds accepted.
        let s = ext_from(&[(KEY_ENABLED_KINDS, &all_kinds())]).unwrap();
        assert!(ExtKind::ALL.iter().all(|k| s.is_enabled(*k)));
        // Mode parses independently of kinds.
        assert_eq!(ext("shadow", "").mode(), Mode::Shadow);
    }

    #[test]
    fn settings_kinds_refusal_table() {
        let twelve = format!("{},thread_create", all_kinds());
        let cases: [&str; 12] = [
            "bogus",
            "thread_create,bogus",
            "thread_create,thread_create",
            "thread_create,THREAD_CREATE",
            "thread_create, thread_create ",
            "thread_create,,stage_end",
            ",",
            "thread_create,",
            ",thread_create",
            "message_delete",
            "thread_create stage_end",
            &twelve,
        ];
        for raw in cases {
            let err = ext_from(&[(KEY_ENABLED_KINDS, raw)]).expect_err(raw);
            assert_eq!(
                err,
                SettingError::InvalidValue(KEY_ENABLED_KINDS.to_string())
            );
            assert_eq!(err.to_string(), "LOGEXT_ENABLED_KINDS: invalid value");
        }
    }

    #[test]
    fn settings_errors_never_echo_the_value() {
        let secret = "S3CR3T_V4LU3";
        for raw in [secret.to_string(), format!("thread_create,{secret}")] {
            let err = ext_from(&[(KEY_ENABLED_KINDS, &raw)]).unwrap_err();
            assert!(!format!("{err}").contains(secret));
            assert!(!format!("{err:?}").contains(secret));
        }
    }

    // ---- 3. Mode and enablement gates ----

    #[test]
    fn mode_off_plans_nothing_even_for_hostile_facts() {
        let rs = route_live();
        let ch = chan();
        let mut f = facts(ExtKind::ThreadUpdate, None);
        f.changed = u32::MAX;
        f.at = i64::MIN;
        let all_on_but_off = ext("off", &all_kinds());
        let default = ExtSettings::default();
        for e in [&all_on_but_off, &default] {
            assert_eq!(run(e, &rs, &empty_scope(), &f), skip(SkipReason::ExtOff));
            let good = facts(ExtKind::ThreadCreate, Some(&ch));
            assert_eq!(run(e, &rs, &empty_scope(), &good), skip(SkipReason::ExtOff));
        }
    }

    #[test]
    fn only_enabled_kinds_are_planned() {
        let rs = route_live();
        let ch = chan();
        for enabled in ExtKind::ALL {
            let e = ext("live", enabled.code());
            for kind in ExtKind::ALL {
                let f = facts(kind, Some(&ch));
                let got = run(&e, &rs, &empty_scope(), &f);
                if kind == enabled {
                    assert_eq!(got, plan(kind, DEST, true, 1), "{}", kind.code());
                } else {
                    assert_eq!(
                        got,
                        skip(SkipReason::KindNotEnabled),
                        "{} with only {} enabled",
                        kind.code(),
                        enabled.code()
                    );
                }
            }
        }
    }

    #[test]
    fn kind_not_enabled_wins_over_malformed_facts() {
        let e = ext("live", "thread_create");
        let mut f = facts(ExtKind::StageEnd, None);
        f.changed = u32::MAX;
        assert_eq!(
            run(&e, &route_live(), &empty_scope(), &f),
            skip(SkipReason::KindNotEnabled)
        );
    }

    #[test]
    fn shadow_and_live_matrix_with_router_mode() {
        let ch = chan();
        let f = facts(ExtKind::ThreadCreate, Some(&ch));
        let rs_live = route_live();
        let rs_shadow = route(&[
            (rp::KEY_MODE, "shadow"),
            (rp::KEY_DEFAULT_CHANNEL_ID, "9000"),
        ]);
        let cases = [
            ("live", &rs_live, true),
            ("live", &rs_shadow, false),
            ("shadow", &rs_live, false),
            ("shadow", &rs_shadow, false),
        ];
        for (mode, rs, apply) in cases {
            let e = ext(mode, &all_kinds());
            assert_eq!(
                run(&e, rs, &empty_scope(), &f),
                plan(ExtKind::ThreadCreate, DEST, apply, 1),
                "ext={mode} router={:?}",
                rs.mode()
            );
        }
    }

    // ---- 4. Malformed facts, boundaries exactly-at-limit and one past ----

    #[test]
    fn changed_count_boundary() {
        let ch = chan();
        let (e, rs, sc) = (ext_live(), route_live(), empty_scope());
        let mut f = facts(ExtKind::ThreadCreate, Some(&ch));
        f.changed = MAX_CHANGED;
        assert_eq!(MAX_CHANGED, 100);
        assert_eq!(
            run(&e, &rs, &sc, &f),
            plan(ExtKind::ThreadCreate, DEST, true, 100)
        );
        f.changed = MAX_CHANGED + 1;
        assert_eq!(run(&e, &rs, &sc, &f), skip(SkipReason::MalformedFacts));
        f.changed = u32::MAX;
        assert_eq!(run(&e, &rs, &sc, &f), skip(SkipReason::MalformedFacts));
        f.changed = 0;
        assert_eq!(
            run(&e, &rs, &sc, &f),
            plan(ExtKind::ThreadCreate, DEST, true, 0)
        );
    }

    #[test]
    fn event_age_boundaries_and_extremes() {
        let ch = chan();
        let (e, rs, sc) = (ext_live(), route_live(), empty_scope());
        assert_eq!(MAX_EVENT_AGE_SECS, 3_600);
        assert_eq!(MAX_FUTURE_SKEW_SECS, 60);
        let at_now = |now: i64, at: i64| {
            let mut f = facts(ExtKind::ThreadCreate, Some(&ch));
            f.at = at;
            classify(&e, &rs, &sc, &f, now)
        };
        let ok = plan(ExtKind::ThreadCreate, DEST, true, 1);
        let stale = skip(SkipReason::StaleEvent);
        let bad = skip(SkipReason::MalformedFacts);
        let table: [(i64, i64, Outcome); 16] = [
            (NOW, NOW, ok),
            (NOW, NOW - 3_600, ok),
            (NOW, NOW - 3_601, stale),
            (NOW, NOW + 60, ok),
            (NOW, NOW + 61, bad),
            (0, 0, ok),
            (0, -3_600, ok),
            (0, -3_601, stale),
            (i64::MAX, i64::MAX, ok),
            (i64::MAX, i64::MAX - 3_600, ok),
            (i64::MAX, i64::MAX - 3_601, stale),
            (i64::MIN, i64::MIN + 60, ok),
            (i64::MIN, i64::MIN + 61, bad),
            (i64::MAX, i64::MIN, bad),
            (i64::MIN, i64::MAX, bad),
            (0, i64::MIN, bad),
        ];
        for (now, at, expected) in table {
            assert_eq!(at_now(now, at), expected, "now={now} at={at}");
        }
    }

    #[test]
    fn channel_requirement_per_kind() {
        let rs = route_live();
        // A non-empty scope must not block a guild-level event that has no channel.
        let sc = Scope::new(vec![THREAD], vec![CAT], vec![]);
        for kind in ExtKind::ALL {
            let f = facts(kind, None);
            let got = run(&ext_live(), &rs, &sc, &f);
            if kind.requires_channel() {
                assert_eq!(got, skip(SkipReason::MalformedFacts), "{}", kind.code());
            } else {
                assert_eq!(got, plan(kind, DEST, true, 1), "{}", kind.code());
            }
        }
    }

    #[test]
    fn channel_without_guild_or_id_is_malformed() {
        let (e, rs, sc) = (ext_live(), route_live(), empty_scope());
        let mut no_guild = chan();
        no_guild.guild_id = None;
        let mut no_id = chan();
        no_id.channel_id = None;
        for kind in ExtKind::ALL {
            for bad in [&no_guild, &no_id] {
                let f = facts(kind, Some(bad));
                assert_eq!(
                    run(&e, &rs, &sc, &f),
                    skip(SkipReason::MalformedFacts),
                    "{}",
                    kind.code()
                );
            }
        }
    }

    #[test]
    fn malformed_wins_over_stale_and_stale_over_no_change() {
        let ch = chan();
        let (e, rs, sc) = (ext_live(), route_live(), empty_scope());
        let mut f = facts(ExtKind::ThreadUpdate, Some(&ch));
        f.at = NOW - 10_000;
        f.changed = 0;
        assert_eq!(run(&e, &rs, &sc, &f), skip(SkipReason::StaleEvent));
        f.changed = 101;
        assert_eq!(run(&e, &rs, &sc, &f), skip(SkipReason::MalformedFacts));
        let mut g = facts(ExtKind::ThreadUpdate, None);
        g.at = NOW - 10_000;
        assert_eq!(run(&e, &rs, &sc, &g), skip(SkipReason::MalformedFacts));
    }

    // ---- 5. Update kinds need a change ----

    #[test]
    fn update_kinds_need_at_least_one_change() {
        let ch = chan();
        let (e, rs, sc) = (ext_live(), route_live(), empty_scope());
        for kind in ExtKind::ALL {
            let mut f = facts(kind, Some(&ch));
            f.changed = 0;
            let got = run(&e, &rs, &sc, &f);
            if kind.needs_change() {
                assert_eq!(got, skip(SkipReason::NoChange), "{}", kind.code());
                f.changed = 1;
                assert_eq!(run(&e, &rs, &sc, &f), plan(kind, DEST, true, 1));
            } else {
                assert_eq!(got, plan(kind, DEST, true, 0), "{}", kind.code());
            }
        }
    }

    // ---- 6. Unknown lookups fail closed, even with an empty privacy scope ----

    #[test]
    fn unresolved_lookups_fail_closed() {
        let (e, rs, sc) = (ext_live(), route_live(), empty_scope());
        let none = ParentResolution::None;
        let unknown = ParentResolution::Unknown;
        let mutate: [fn(&mut ChannelFacts, ParentResolution); 4] = [
            |c, r| c.parent_id = r,
            |c, r| c.category_id = r,
            |c, r| c.old_parent_id = r,
            |c, r| c.new_parent_id = r,
        ];
        for kind in ExtKind::ALL {
            for set in mutate {
                let mut c = chan();
                set(&mut c, unknown.clone());
                assert_eq!(
                    run(&e, &rs, &sc, &facts(kind, Some(&c))),
                    skip(SkipReason::UnknownLookup),
                    "{}",
                    kind.code()
                );
                let mut c = chan();
                set(&mut c, none.clone());
                assert_eq!(
                    run(&e, &rs, &sc, &facts(kind, Some(&c))),
                    plan(kind, DEST, true, 1)
                );
            }
        }
    }

    // ---- 7. Privacy exclusions (delegated to privacy_scope::may_log) ----

    #[test]
    fn privacy_excluded_channels_and_categories_never_log() {
        let (e, rs) = (ext_live(), route_live());
        let scopes: [(&str, Scope, ChannelFacts); 7] = [
            ("channel", Scope::new(vec![THREAD], vec![], vec![]), chan()),
            ("parent", Scope::new(vec![PARENT], vec![], vec![]), chan()),
            ("category", Scope::new(vec![], vec![CAT], vec![]), chan()),
            ("flash", Scope::new(vec![], vec![], vec![THREAD]), chan()),
            (
                "is_category",
                Scope::new(vec![], vec![THREAD], vec![]),
                chan(),
            ),
            (
                "moved_in",
                Scope::new(vec![], vec![7777], vec![]),
                ChannelFacts {
                    new_parent_id: ParentResolution::Id(7777),
                    ..chan()
                },
            ),
            (
                "moved_out",
                Scope::new(vec![], vec![7777], vec![]),
                ChannelFacts {
                    old_parent_id: ParentResolution::Id(7777),
                    ..chan()
                },
            ),
        ];
        for (name, scope, ch) in &scopes {
            for kind in ExtKind::ALL {
                assert_eq!(
                    run(&e, &rs, scope, &facts(kind, Some(ch))),
                    skip(SkipReason::PrivacyExcluded),
                    "{name} {}",
                    kind.code()
                );
            }
        }
        // Unrelated exclusions leave the event alone.
        let other = Scope::new(vec![1, 2], vec![3], vec![4]);
        let ch = chan();
        assert_eq!(
            run(&e, &rs, &other, &facts(ExtKind::ThreadCreate, Some(&ch))),
            plan(ExtKind::ThreadCreate, DEST, true, 1)
        );
    }

    #[test]
    fn privacy_wins_over_routing() {
        // Private source AND excluded: the privacy reason is reported first.
        let ch = chan();
        let mut f = facts(ExtKind::ThreadCreate, Some(&ch));
        f.private_source = Tri::Yes;
        let sc = Scope::new(vec![THREAD], vec![], vec![]);
        assert_eq!(
            run(&ext_live(), &route_live(), &sc, &f),
            skip(SkipReason::PrivacyExcluded)
        );
    }

    // ---- 8. Routing is delegated to LG2 ----

    #[test]
    fn route_mode_off_and_guild_and_private_source() {
        let ch = chan();
        let (e, sc) = (ext_live(), empty_scope());
        let off = route(&[(rp::KEY_MODE, "off"), (rp::KEY_DEFAULT_CHANNEL_ID, "9000")]);
        for kind in ExtKind::ALL {
            let f = facts(kind, Some(&ch));
            assert_eq!(
                run(&e, &off, &sc, &f),
                skip(SkipReason::Route(DropReason::ModeOff)),
                "{}",
                kind.code()
            );
        }
        for guild in [Tri::No, Tri::Unknown] {
            let mut f = facts(ExtKind::StageStart, Some(&ch));
            f.guild_is_home = guild;
            assert_eq!(
                run(&e, &route_live(), &sc, &f),
                skip(SkipReason::Route(DropReason::ForeignGuild))
            );
        }
        // Private thread, ticket thread (both `Yes`) and unknown never log.
        for private in [Tri::Yes, Tri::Unknown] {
            for kind in ExtKind::ALL {
                let mut f = facts(kind, Some(&ch));
                f.private_source = private;
                assert_eq!(
                    run(&e, &route_live(), &sc, &f),
                    skip(SkipReason::Route(DropReason::PrivateSource)),
                    "{} {private:?}",
                    kind.code()
                );
            }
        }
    }

    #[test]
    fn destinations_follow_the_mapped_lg2_event() {
        let ch = chan();
        let (e, sc) = (ext_live(), empty_scope());
        let rs = route(&[
            (rp::KEY_MODE, "live"),
            (rp::KEY_DEFAULT_CHANNEL_ID, "9000"),
            (
                rp::KEY_ROUTES,
                "channel_create=101, channel_update=102, channel_delete=103, emoji_change=104",
            ),
        ]);
        let table: [(ExtKind, u64); 11] = [
            (ExtKind::ThreadCreate, 101),
            (ExtKind::ThreadUpdate, 102),
            (ExtKind::ThreadDelete, 103),
            (ExtKind::StageStart, 102),
            (ExtKind::StageEnd, 102),
            (ExtKind::StickerChange, 104),
            (ExtKind::ScheduledEventCreate, 101),
            (ExtKind::ScheduledEventUpdate, 102),
            (ExtKind::ScheduledEventDelete, 103),
            (ExtKind::SoundboardChange, 104),
            (ExtKind::WebhookUpdate, 102),
        ];
        for (kind, dest) in table {
            assert_eq!(
                run(&e, &rs, &sc, &facts(kind, Some(&ch))),
                plan(kind, dest, true, 1),
                "{}",
                kind.code()
            );
        }
        // Only one mapped event routed: the rest fall back to the default channel.
        let one = route(&[
            (rp::KEY_MODE, "live"),
            (rp::KEY_DEFAULT_CHANNEL_ID, "9000"),
            (rp::KEY_ROUTES, "emoji_change=104"),
        ]);
        assert_eq!(
            run(&e, &one, &sc, &facts(ExtKind::ThreadCreate, Some(&ch))),
            plan(ExtKind::ThreadCreate, DEST, true, 1)
        );
        // No route and no default: no destination.
        let none = route(&[(rp::KEY_MODE, "live")]);
        assert_eq!(
            run(&e, &none, &sc, &facts(ExtKind::ThreadCreate, Some(&ch))),
            skip(SkipReason::Route(DropReason::NoDestination))
        );
    }

    #[test]
    fn presets_and_disabled_events_apply_through_the_mapping() {
        let ch = chan();
        let (e, sc) = (ext_live(), empty_scope());
        for preset in ["moderation", "minimal", "off"] {
            let rs = route(&[
                (rp::KEY_MODE, "live"),
                (rp::KEY_DEFAULT_CHANNEL_ID, "9000"),
                (rp::KEY_PRESET, preset),
            ]);
            for kind in ExtKind::ALL {
                assert_eq!(
                    run(&e, &rs, &sc, &facts(kind, Some(&ch))),
                    skip(SkipReason::Route(DropReason::NotInPreset)),
                    "{preset} {}",
                    kind.code()
                );
            }
        }
        // An explicit route enables exactly the kinds mapped to that event.
        let rs = route(&[
            (rp::KEY_MODE, "live"),
            (rp::KEY_PRESET, "off"),
            (rp::KEY_ROUTES, "channel_update=102"),
        ]);
        for kind in ExtKind::ALL {
            let want = if kind.route_event() == LogEvent::ChannelUpdate {
                plan(kind, 102, true, 1)
            } else {
                skip(SkipReason::Route(DropReason::NotInPreset))
            };
            assert_eq!(
                run(&e, &rs, &sc, &facts(kind, Some(&ch))),
                want,
                "{}",
                kind.code()
            );
        }
        // A disabled LG2 event disables every extended kind mapped to it, and no other.
        let rs = route(&[
            (rp::KEY_MODE, "live"),
            (rp::KEY_DEFAULT_CHANNEL_ID, "9000"),
            (rp::KEY_DISABLED_EVENTS, "channel_create"),
        ]);
        for kind in ExtKind::ALL {
            let want = if kind.route_event() == LogEvent::ChannelCreate {
                skip(SkipReason::Route(DropReason::EventDisabled))
            } else {
                plan(kind, DEST, true, 1)
            };
            assert_eq!(
                run(&e, &rs, &sc, &facts(kind, Some(&ch))),
                want,
                "{}",
                kind.code()
            );
        }
    }

    #[test]
    fn ignore_lists_apply_in_lg2_order() {
        let e = ext_live();
        let sc = empty_scope();
        let ch = chan();
        let base = |extra: &[(&'static str, &'static str)]| {
            let mut pairs = vec![(rp::KEY_MODE, "live"), (rp::KEY_DEFAULT_CHANNEL_ID, "9000")];
            pairs.extend_from_slice(extra);
            route(&pairs)
        };
        let roles = [400u64];
        let mut f = facts(ExtKind::ThreadUpdate, Some(&ch));
        f.actor_roles = &roles;
        f.actor_is_bot = Tri::Yes;
        let cases: [(&[(&str, &str)], DropReason); 6] = [
            (
                &[(rp::KEY_IGNORE_CHANNEL_IDS, "5000")],
                DropReason::IgnoredChannel,
            ),
            (
                &[(rp::KEY_IGNORE_CHANNEL_IDS, "3000")],
                DropReason::IgnoredCategory,
            ),
            (&[(rp::KEY_IGNORE_ROLE_IDS, "400")], DropReason::IgnoredRole),
            (&[(rp::KEY_IGNORE_USER_IDS, "70")], DropReason::IgnoredUser),
            (&[(rp::KEY_IGNORE_BOTS, "true")], DropReason::IgnoredBot),
            (
                &[(rp::KEY_IGNORE_CHANNEL_IDS, "9000")],
                DropReason::DestinationIgnored,
            ),
        ];
        for (extra, reason) in cases {
            assert_eq!(
                run(&e, &base(extra), &sc, &f),
                skip(SkipReason::Route(reason)),
                "{reason:?}"
            );
        }
        // Unknown bot-ness is not "bot".
        let mut unknown_bot = f;
        unknown_bot.actor_is_bot = Tri::Unknown;
        assert_eq!(
            run(
                &e,
                &base(&[(rp::KEY_IGNORE_BOTS, "true")]),
                &sc,
                &unknown_bot
            ),
            plan(ExtKind::ThreadUpdate, DEST, true, 1)
        );
    }

    #[test]
    fn ignored_parent_channel_blocks_a_thread() {
        let e = ext_live();
        let sc = empty_scope();
        let rs = route(&[
            (rp::KEY_MODE, "live"),
            (rp::KEY_DEFAULT_CHANNEL_ID, "9000"),
            (rp::KEY_IGNORE_CHANNEL_IDS, "4000"),
        ]);
        let ch = chan();
        for kind in ExtKind::ALL {
            assert_eq!(
                run(&e, &rs, &sc, &facts(kind, Some(&ch))),
                skip(SkipReason::Route(DropReason::IgnoredChannel)),
                "{}",
                kind.code()
            );
        }
        // Without a parent (top-level) the same ignore list does not fire.
        let top = ChannelFacts {
            parent_id: ParentResolution::None,
            ..chan()
        };
        assert_eq!(
            run(&e, &rs, &sc, &facts(ExtKind::StageStart, Some(&top))),
            plan(ExtKind::StageStart, DEST, true, 1)
        );
    }

    // ---- 9. Precedence chain: each fix reveals the next gate ----

    #[test]
    fn precedence_chain_top_to_bottom() {
        let e = ext_live();
        let ch_ok = chan();
        let ch_unknown = ChannelFacts {
            parent_id: ParentResolution::Unknown,
            ..chan()
        };
        let scope_excl = Scope::new(vec![THREAD], vec![], vec![]);
        let none = empty_scope();
        let rs = route_live();
        // Violates: stale, no change, unknown lookup, excluded, private.
        let mut f = facts(ExtKind::ThreadUpdate, Some(&ch_unknown));
        f.at = NOW - 3_601;
        f.changed = 0;
        f.private_source = Tri::Yes;
        assert_eq!(run(&e, &rs, &scope_excl, &f), skip(SkipReason::StaleEvent));
        f.at = NOW;
        assert_eq!(run(&e, &rs, &scope_excl, &f), skip(SkipReason::NoChange));
        f.changed = 1;
        assert_eq!(
            run(&e, &rs, &scope_excl, &f),
            skip(SkipReason::UnknownLookup)
        );
        f.channel = Some(&ch_ok);
        assert_eq!(
            run(&e, &rs, &scope_excl, &f),
            skip(SkipReason::PrivacyExcluded)
        );
        assert_eq!(
            run(&e, &rs, &none, &f),
            skip(SkipReason::Route(DropReason::PrivateSource))
        );
        f.private_source = Tri::No;
        assert_eq!(
            run(&e, &rs, &none, &f),
            plan(ExtKind::ThreadUpdate, DEST, true, 1)
        );
    }

    // ---- 10. Plan content ----

    #[test]
    fn plans_are_content_free_and_pinned() {
        let ch = chan();
        let (e, rs, sc) = (ext("shadow", &all_kinds()), route_live(), empty_scope());
        let mut f = facts(ExtKind::WebhookUpdate, Some(&ch));
        f.changed = 7;
        let got = run(&e, &rs, &sc, &f);
        assert_eq!(
            format!("{got:?}"),
            "Plan(LogPlan { kind: \"webhook_update\", apply: false, changed: 7, \
             redaction: \"counts_only\" })"
        );
        let Outcome::Plan(p) = got else {
            panic!("expected a plan")
        };
        assert_eq!(p.kind(), ExtKind::WebhookUpdate);
        assert_eq!(p.destination(), DEST);
        assert!(!p.apply());
        assert_eq!(p.changed(), 7);
        assert_eq!(p.redaction(), Redaction::CountsOnly);

        let live = run(
            &ext_live(),
            &rs,
            &sc,
            &facts(ExtKind::ThreadDelete, Some(&ch)),
        );
        assert_eq!(
            format!("{live:?}"),
            "Plan(LogPlan { kind: \"thread_delete\", apply: true, changed: 1, \
             redaction: \"names_allowed\" })"
        );
        assert_eq!(
            format!("{:?}", skip(SkipReason::Route(DropReason::IgnoredBot))),
            "Skip(\"route_ignored_bot\")"
        );
    }

    // ---- 11. Sentinel: no id, name or text in Debug/Display/errors ----

    #[test]
    fn debug_display_error_sentinel_never_leaks_ids() {
        let ch = ChannelFacts {
            guild_id: Some(111_222_333_444_555),
            channel_id: Some(222_333_444_555_666),
            parent_id: ParentResolution::Id(333_444_555_666_777),
            category_id: ParentResolution::Id(444_555_666_777_888),
            old_parent_id: ParentResolution::None,
            new_parent_id: ParentResolution::None,
        };
        let roles = [555_666_777_888_999u64];
        let mut f = facts(ExtKind::ThreadCreate, Some(&ch));
        f.actor = Some(666_777_888_999_111);
        f.actor_roles = &roles;
        let rs = route(&[
            (rp::KEY_MODE, "live"),
            (rp::KEY_DEFAULT_CHANNEL_ID, "777888999111222"),
        ]);
        let e = ext_live();
        let got = run(&e, &rs, &empty_scope(), &f);
        assert!(matches!(got, Outcome::Plan(_)));
        let mut rendered = vec![
            format!("{got:?}"),
            format!("{f:?}"),
            format!("{e:?}"),
            format!("{:?}", ext_from(&[(KEY_ENABLED_KINDS, "x")]).unwrap_err()),
            format!("{}", ext_from(&[(KEY_ENABLED_KINDS, "x")]).unwrap_err()),
        ];
        if let Outcome::Plan(p) = got {
            rendered.push(format!("{p:?}"));
        }
        for reason in SkipReason::OWN {
            rendered.push(format!("{reason:?}"));
        }
        let sentinels = [
            "111222333444555",
            "222333444555666",
            "333444555666777",
            "444555666777888",
            "555666777888999",
            "666777888999111",
            "777888999111222",
        ];
        for text in &rendered {
            for s in sentinels {
                assert!(!text.contains(s), "sentinel {s} leaked in {text}");
            }
        }
    }

    // ---- 12. Totality ----

    #[test]
    fn totality_for_extremes_and_huge_inputs() {
        let big_commas = ",".repeat(10_000);
        let big_digits = "9".repeat(10_000);
        let big_kinds = "thread_create,".repeat(1_000);
        for big in [&big_commas, &big_digits, &big_kinds] {
            assert!(ext_from(&[(KEY_ENABLED_KINDS, big)]).is_err());
            let s = ext_from(&[(KEY_MODE, big)]).unwrap();
            assert_eq!(s.mode(), Mode::Off);
        }
        let ch = ChannelFacts {
            guild_id: Some(u64::MAX),
            channel_id: Some(u64::MAX),
            parent_id: ParentResolution::Id(0),
            category_id: ParentResolution::Id(u64::MAX),
            old_parent_id: ParentResolution::None,
            new_parent_id: ParentResolution::None,
        };
        let roles: Vec<u64> = (0..10_000u64).chain([u64::MAX]).collect();
        let sc = Scope::new(vec![u64::MAX - 1], vec![u64::MAX - 3], vec![u64::MAX - 2]);
        let rs = route(&[
            (rp::KEY_MODE, "live"),
            (rp::KEY_DEFAULT_CHANNEL_ID, "18446744073709551615"),
        ]);
        for kind in ExtKind::ALL {
            let mut f = facts(kind, Some(&ch));
            f.actor = Some(0);
            f.actor_roles = &roles;
            f.changed = u32::MAX;
            for now in [i64::MIN, -1, 0, 1, i64::MAX] {
                for at in [i64::MIN, -1, 0, 1, i64::MAX] {
                    f.at = at;
                    let _ = classify(&ext_live(), &rs, &sc, &f, now);
                }
            }
            f.changed = 1;
            f.at = NOW;
            assert_eq!(
                run(&ext_live(), &rs, &sc, &f),
                plan(kind, u64::MAX, true, 1),
                "{}",
                kind.code()
            );
        }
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
        fn id(&mut self) -> u64 {
            (self.range(10) + 1) as u64
        }
        fn resolution(&mut self) -> ParentResolution {
            match self.range(20) {
                0 => ParentResolution::Unknown,
                1..=6 => ParentResolution::None,
                _ => ParentResolution::Id(self.id()),
            }
        }
        fn tri(&mut self, yes_in: usize) -> Tri {
            // Mostly `base`, sometimes anything.
            match self.range(yes_in) {
                0 => Tri::Unknown,
                1 => Tri::No,
                _ => Tri::Yes,
            }
        }
    }

    fn id_list(rng: &mut XorShift64, max: usize) -> String {
        (0..rng.range(max + 1))
            .map(|_| rng.id().to_string())
            .collect::<Vec<_>>()
            .join(",")
    }

    #[test]
    fn seeded_sweep_20000_invariants() {
        let mut rng = XorShift64(0x4C47_3345_5854_0001);
        let mut plans_live = 0usize;
        let mut plans_shadow = 0usize;
        let mut own_seen = [0usize; 7];
        let mut route_seen: HashSet<&'static str> = HashSet::new();

        for _ in 0..20_000 {
            let mode = ["off", "shadow", "live", "live", "live"][rng.range(5)];
            let kinds: String = ExtKind::ALL
                .iter()
                .filter(|_| rng.range(4) != 0)
                .map(|k| k.code())
                .collect::<Vec<_>>()
                .join(",");
            let e = ext(mode, &kinds);

            let rmode = [
                "off", "shadow", "live", "live", "live", "live", "live", "live",
            ][rng.range(8)];
            let preset = ["all", "all", "all", "moderation", "minimal", "off"][rng.range(6)];
            let default_ch = if rng.range(5) == 0 {
                String::new()
            } else {
                rng.id().to_string()
            };
            let mut route_parts: Vec<String> = Vec::new();
            for code in [
                "channel_create",
                "channel_update",
                "channel_delete",
                "emoji_change",
            ] {
                if rng.range(4) == 0 {
                    route_parts.push(format!("{code}={}", rng.id()));
                }
            }
            let routes = route_parts.join(",");
            let disabled = ["", "", "", "", "channel_update", "emoji_change"][rng.range(6)];
            let (ign_ch, ign_role, ign_user) = (
                id_list(&mut rng, 2),
                id_list(&mut rng, 1),
                id_list(&mut rng, 1),
            );
            let ign_bots = ["true", "false"][rng.range(2)];
            let rs = route(&[
                (rp::KEY_MODE, rmode),
                (rp::KEY_PRESET, preset),
                (rp::KEY_DEFAULT_CHANNEL_ID, &default_ch),
                (rp::KEY_ROUTES, &routes),
                (rp::KEY_DISABLED_EVENTS, disabled),
                (rp::KEY_IGNORE_CHANNEL_IDS, &ign_ch),
                (rp::KEY_IGNORE_ROLE_IDS, &ign_role),
                (rp::KEY_IGNORE_USER_IDS, &ign_user),
                (rp::KEY_IGNORE_BOTS, ign_bots),
            ]);
            let sc = Scope::new(
                (0..rng.range(3)).map(|_| rng.id()).collect(),
                (0..rng.range(2)).map(|_| rng.id()).collect(),
                (0..rng.range(2)).map(|_| rng.id()).collect(),
            );

            let ch = ChannelFacts {
                guild_id: if rng.range(40) == 0 {
                    None
                } else {
                    Some(GUILD)
                },
                channel_id: if rng.range(40) == 0 {
                    None
                } else {
                    Some(rng.id())
                },
                parent_id: rng.resolution(),
                category_id: rng.resolution(),
                old_parent_id: if rng.range(10) == 0 {
                    rng.resolution()
                } else {
                    ParentResolution::None
                },
                new_parent_id: if rng.range(10) == 0 {
                    rng.resolution()
                } else {
                    ParentResolution::None
                },
            };
            let roles_len = rng.range(3);
            let mut roles = [0u64; 2];
            for slot in roles.iter_mut().take(roles_len) {
                *slot = rng.id();
            }
            let kind = ExtKind::ALL[rng.range(ExtKind::ALL.len())];
            let at = match rng.range(40) {
                0 => i64::MIN,
                1 => i64::MAX,
                _ => NOW + 100 - rng.range(3_900) as i64,
            };
            let changed = if rng.range(12) == 0 {
                rng.range(110) as u32
            } else {
                rng.range(4) as u32
            };
            let f = ExtFacts {
                kind,
                at,
                guild_is_home: rng.tri(12),
                private_source: match rng.range(12) {
                    0 => Tri::Yes,
                    1 => Tri::Unknown,
                    _ => Tri::No,
                },
                channel: if rng.range(5) == 0 { None } else { Some(&ch) },
                actor: if rng.range(5) == 0 {
                    None
                } else {
                    Some(rng.id())
                },
                actor_roles: &roles[..roles_len],
                actor_is_bot: rng.tri(3),
                changed,
            };

            let got = classify(&e, &rs, &sc, &f, NOW);
            assert_eq!(got, classify(&e, &rs, &sc, &f, NOW), "determinism");

            if e.mode() == Mode::Off {
                assert_eq!(got, skip(SkipReason::ExtOff));
            } else if !e.is_enabled(kind) {
                assert_eq!(got, skip(SkipReason::KindNotEnabled));
            }

            match got {
                Outcome::Skip(reason) => match reason {
                    SkipReason::Route(d) => {
                        route_seen.insert(d.code());
                    }
                    own => {
                        let idx = SkipReason::OWN.iter().position(|r| *r == own).unwrap();
                        own_seen[idx] += 1;
                    }
                },
                Outcome::Plan(p) => {
                    let event = kind.route_event();
                    // Gates this module owns.
                    assert_ne!(e.mode(), Mode::Off);
                    assert!(e.is_enabled(kind));
                    assert_eq!(p.kind(), kind);
                    assert_eq!(p.changed(), changed);
                    assert!(changed <= MAX_CHANGED);
                    assert_eq!(p.redaction(), kind.redaction());
                    assert!(!kind.needs_change() || changed >= 1);
                    let age = NOW.checked_sub(at).expect("no overflow in a plan");
                    assert!((-MAX_FUTURE_SKEW_SECS..=MAX_EVENT_AGE_SECS).contains(&age));
                    assert!(!kind.requires_channel() || f.channel.is_some());
                    // Privacy.
                    if let Some(c) = f.channel {
                        assert!(c.guild_id.is_some() && c.channel_id.is_some());
                        for r in [
                            &c.parent_id,
                            &c.category_id,
                            &c.old_parent_id,
                            &c.new_parent_id,
                        ] {
                            assert!(!matches!(r, ParentResolution::Unknown));
                        }
                        assert_eq!(privacy_scope::may_log(&sc, c), LogDecision::Allow);
                        let ignored = rs.ignore_channel_ids();
                        assert!(!ignored.contains(&c.channel_id.unwrap()));
                        if let ParentResolution::Id(id) = c.parent_id {
                            assert!(!ignored.contains(&id), "parent ignored but planned");
                        }
                        if let ParentResolution::Id(id) = c.category_id {
                            assert!(!ignored.contains(&id));
                        }
                    }
                    // Routing.
                    assert_eq!(f.guild_is_home, Tri::Yes);
                    assert_eq!(f.private_source, Tri::No);
                    assert_ne!(rs.mode(), Mode::Off);
                    assert!(!rs.is_disabled(event));
                    assert_eq!(
                        Some(p.destination()),
                        rs.route_for(event).or(rs.default_channel_id())
                    );
                    assert!(!rs.ignore_channel_ids().contains(&p.destination()));
                    assert!(!f
                        .actor_roles
                        .iter()
                        .any(|r| rs.ignore_role_ids().contains(r)));
                    if let Some(a) = f.actor {
                        assert!(!rs.ignore_user_ids().contains(&a));
                    }
                    if rs.ignore_bots() {
                        assert_ne!(f.actor_is_bot, Tri::Yes);
                    }
                    assert_eq!(p.apply(), e.mode() == Mode::Live && rs.mode() == Mode::Live);
                    if p.apply() {
                        plans_live += 1;
                    } else {
                        plans_shadow += 1;
                    }
                }
            }
        }

        assert!(plans_live > 100, "live plans: {plans_live}");
        assert!(plans_shadow > 100, "shadow plans: {plans_shadow}");
        for (i, reason) in SkipReason::OWN.iter().enumerate() {
            assert!(own_seen[i] > 0, "sweep must hit {}", reason.code());
        }
        for reason in DropReason::ALL {
            assert!(
                route_seen.contains(reason.code()),
                "sweep must hit route reason {}",
                reason.code()
            );
        }
    }
}
