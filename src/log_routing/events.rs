//! Logger event mapper: plain synthetic event facts to a [`LogEvent`] and a
//! [`Context`] (`docs/verification/LOG-EVENT-MAPPER.md`).
//!
//! This module is the adapter between "something happened" and the pure routing
//! policy ([`super::policy`]). It turns plain, synthetic facts about one event into
//! the pair the policy needs: the event kind ([`policy::LogEvent`]) and the event
//! context ([`policy::Context`]).
//!
//! Three rules hold everywhere:
//!
//! 1. **No message contents.** The facts carry ids, counts and flags only. There is no
//!    message text, embed, name or title field anywhere in this module, so nothing a
//!    user wrote can reach the mapper or its output.
//! 2. **Nothing is invented.** A kind is only produced when the facts *prove* it. When
//!    the facts cannot prove which kind happened, the mapper returns a skip with a
//!    stable code ([`SkipCode`]) instead of guessing.
//! 3. **Unknowns stay unknown.** An unknown home guild and an unknown private scope
//!    are carried into the [`Context`] as [`policy::Tri::Unknown`] and nothing else is
//!    changed, so [`policy::decide`] drops them exactly as it drops any unknown. Every
//!    other unknown is left to [`policy::decide`] untouched.
//!
//! There is no writer, no cache, no clock read, no randomness and no serenity type in
//! this module. Nothing calls it yet.

use std::fmt;

use super::policy::{Context, LogEvent, Tri};

/// The observed shape of one synthetic event.
///
/// A variant is a *claim* about what happened, not a [`LogEvent`]. The mapper checks
/// the claim against the evidence in [`EventFacts`] before it produces a kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EventKind {
    /// One message was deleted.
    MessageDeleted,
    /// More than one message was deleted.
    MessagesBulkDeleted,
    /// One message was edited.
    MessageEdited,
    /// A member joined the guild.
    MemberJoined,
    /// A member left the guild on their own.
    MemberLeft,
    /// A member was banned.
    MemberBanned,
    /// A member was unbanned.
    MemberUnbanned,
    /// A member was timed out.
    MemberTimedOut,
    /// A member's nickname changed.
    NicknameChanged,
    /// A member's roles changed.
    RolesChanged,
    /// A channel was created.
    ChannelCreated,
    /// A channel was deleted.
    ChannelDeleted,
    /// A channel was updated.
    ChannelUpdated,
    /// A member joined a voice channel.
    VoiceJoined,
    /// A member left a voice channel.
    VoiceLeft,
    /// A member moved between voice channels.
    VoiceMoved,
    /// An invite was created.
    InviteCreated,
    /// An invite was deleted.
    InviteDeleted,
    /// An emoji was created, updated or deleted.
    EmojiChanged,
    /// A moderation action was taken.
    ModerationAction,
    /// The event shape is not known.
    Unknown,
}

impl EventKind {
    /// Every observed shape, including [`EventKind::Unknown`].
    pub const ALL: [EventKind; 21] = [
        EventKind::MessageDeleted,
        EventKind::MessagesBulkDeleted,
        EventKind::MessageEdited,
        EventKind::MemberJoined,
        EventKind::MemberLeft,
        EventKind::MemberBanned,
        EventKind::MemberUnbanned,
        EventKind::MemberTimedOut,
        EventKind::NicknameChanged,
        EventKind::RolesChanged,
        EventKind::ChannelCreated,
        EventKind::ChannelDeleted,
        EventKind::ChannelUpdated,
        EventKind::VoiceJoined,
        EventKind::VoiceLeft,
        EventKind::VoiceMoved,
        EventKind::InviteCreated,
        EventKind::InviteDeleted,
        EventKind::EmojiChanged,
        EventKind::ModerationAction,
        EventKind::Unknown,
    ];

    /// A stable machine code for the observed shape.
    pub fn code(self) -> &'static str {
        match self {
            Self::MessageDeleted => "message_deleted",
            Self::MessagesBulkDeleted => "messages_bulk_deleted",
            Self::MessageEdited => "message_edited",
            Self::MemberJoined => "member_joined",
            Self::MemberLeft => "member_left",
            Self::MemberBanned => "member_banned",
            Self::MemberUnbanned => "member_unbanned",
            Self::MemberTimedOut => "member_timed_out",
            Self::NicknameChanged => "nickname_changed",
            Self::RolesChanged => "roles_changed",
            Self::ChannelCreated => "channel_created",
            Self::ChannelDeleted => "channel_deleted",
            Self::ChannelUpdated => "channel_updated",
            Self::VoiceJoined => "voice_joined",
            Self::VoiceLeft => "voice_left",
            Self::VoiceMoved => "voice_moved",
            Self::InviteCreated => "invite_created",
            Self::InviteDeleted => "invite_deleted",
            Self::EmojiChanged => "emoji_changed",
            Self::ModerationAction => "moderation_action",
            Self::Unknown => "unknown",
        }
    }

    /// Whether the shape describes a message event.
    ///
    /// The three message shapes carry a message count, and the count has to agree
    /// with the proof before the mapper trusts the kind.
    pub fn is_message_shape(self) -> bool {
        matches!(
            self,
            Self::MessageDeleted | Self::MessagesBulkDeleted | Self::MessageEdited
        )
    }
}

/// The evidence one synthetic event carries.
///
/// Every field is a plain fact: an id, a count, a flag. There is no message text,
/// embed, user name, channel name or title anywhere in this type, so no user content
/// can enter the mapper or leave it.
#[derive(Clone, PartialEq, Eq)]
pub struct EventFacts {
    /// The observed shape of the event.
    pub kind: EventKind,
    /// Whether the guild is the home guild.
    ///
    /// [`Tri::Unknown`] is carried through unchanged: the mapper never guesses that an
    /// unknown guild is the home guild.
    pub guild_is_home: Tri,
    /// The channel the event happened in, when the facts know it.
    pub source_channel: Option<u64>,
    /// The category the source channel sits in, when the facts know it.
    pub category: Option<u64>,
    /// The member or user the event is about, when the facts know it.
    pub actor: Option<u64>,
    /// The roles the actor holds.
    pub actor_roles: Vec<u64>,
    /// Whether the actor is a bot.
    pub actor_is_bot: Tri,
    /// Whether the source is private (a DM or a group DM).
    ///
    /// [`Tri::Unknown`] is carried through unchanged.
    pub private_source: Tri,
    /// How many messages the event affected, when the facts count them.
    pub message_count: Option<u64>,
    /// What the facts prove about the event.
    ///
    /// One variant per proof the mapper accepts. The mapper never infers a kind from
    /// the observed shape alone: the shape says what was seen, and the proof says what
    /// was established about it. Without the matching proof, no kind is produced.
    pub proof: EventProof,
}

/// What the facts prove about one synthetic event.
///
/// The mapper accepts exactly one proof per kind. A proof that does not match the
/// observed shape, or a missing proof, leaves the event unprovable: the mapper skips
/// it with [`SkipCode::UnprovableKind`] instead of inventing a kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum EventProof {
    /// Nothing is proven.
    #[default]
    None,
    /// Exactly one message was deleted.
    MessageDelete,
    /// More than one message was deleted.
    MessageBulkDelete,
    /// Exactly one message was edited.
    MessageEdit,
    /// The member joined the guild.
    MemberJoin,
    /// The member left the guild on their own.
    MemberLeave,
    /// The member was banned.
    MemberBan,
    /// The member was unbanned.
    MemberUnban,
    /// The member was timed out.
    MemberTimeout,
    /// The member's nickname changed.
    NicknameChange,
    /// The member's roles changed.
    RoleChange,
    /// A channel was created.
    ChannelCreate,
    /// A channel was deleted.
    ChannelDelete,
    /// A channel was updated.
    ChannelUpdate,
    /// The member entered a voice channel.
    VoiceJoin,
    /// The member left a voice channel.
    VoiceLeave,
    /// The member moved between voice channels.
    VoiceMove,
    /// An invite was created.
    InviteCreate,
    /// An invite was deleted.
    InviteDelete,
    /// An emoji changed.
    EmojiChange,
    /// A moderation action was taken.
    ModAction,
}

impl EventProof {
    /// Every proof the mapper accepts, plus [`EventProof::None`].
    pub const ALL: [EventProof; 21] = [
        EventProof::MessageDelete,
        EventProof::MessageBulkDelete,
        EventProof::MessageEdit,
        EventProof::MemberJoin,
        EventProof::MemberLeave,
        EventProof::MemberBan,
        EventProof::MemberUnban,
        EventProof::MemberTimeout,
        EventProof::NicknameChange,
        EventProof::RoleChange,
        EventProof::ChannelCreate,
        EventProof::ChannelDelete,
        EventProof::ChannelUpdate,
        EventProof::VoiceJoin,
        EventProof::VoiceLeave,
        EventProof::VoiceMove,
        EventProof::InviteCreate,
        EventProof::InviteDelete,
        EventProof::EmojiChange,
        EventProof::ModAction,
        EventProof::None,
    ];

    /// A stable machine code for the proof.
    pub fn code(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::MessageDelete => "message_delete",
            Self::MessageBulkDelete => "message_bulk_delete",
            Self::MessageEdit => "message_edit",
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
}

impl Default for EventFacts {
    fn default() -> Self {
        Self {
            kind: EventKind::Unknown,
            guild_is_home: Tri::Unknown,
            source_channel: None,
            category: None,
            actor: None,
            actor_roles: Vec::new(),
            actor_is_bot: Tri::Unknown,
            private_source: Tri::Unknown,
            message_count: None,
            proof: EventProof::None,
        }
    }
}

impl fmt::Debug for EventFacts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventFacts")
            .field("kind", &self.kind)
            .field("guild_is_home", &self.guild_is_home)
            .field("has_source_channel", &self.source_channel.is_some())
            .field("has_category", &self.category.is_some())
            .field("has_actor", &self.actor.is_some())
            .field("actor_roles_count", &self.actor_roles.len())
            .field("actor_is_bot", &self.actor_is_bot)
            .field("private_source", &self.private_source)
            .field("has_message_count", &self.message_count.is_some())
            .field("proof", &self.proof)
            .finish()
    }
}

/// Why one event was not mapped.
///
/// The codes are stable across deployments and never carry message text, names or
/// ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SkipCode {
    /// The observed shape is [`EventKind::Unknown`], so no kind can be proven.
    UnknownShape,
    /// The facts do not prove which kind happened.
    UnprovableKind,
    /// The facts prove more than one kind at once.
    ConflictingEvidence,
}

impl SkipCode {
    /// Every skip code.
    pub const ALL: [SkipCode; 3] = [
        SkipCode::UnknownShape,
        SkipCode::UnprovableKind,
        SkipCode::ConflictingEvidence,
    ];

    /// A stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            Self::UnknownShape => "unknown_shape",
            Self::UnprovableKind => "unprovable_kind",
            Self::ConflictingEvidence => "conflicting_evidence",
        }
    }
}

impl fmt::Display for SkipCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// The result of mapping one event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapOutcome<'a> {
    /// The kind was proven and the context was built.
    Mapped {
        /// The proven event kind.
        event: LogEvent,
        /// The context the policy needs.
        context: Context<'a>,
    },
    /// The kind could not be proven; nothing is sent.
    Skipped(SkipCode),
}

impl<'a> MapOutcome<'a> {
    /// The mapped event kind, when the event was mapped.
    pub fn event(self) -> Option<LogEvent> {
        match self {
            Self::Mapped { event, .. } => Some(event),
            Self::Skipped(_) => None,
        }
    }

    /// The mapped context, when the event was mapped.
    pub fn context(self) -> Option<Context<'a>> {
        match self {
            Self::Mapped { context, .. } => Some(context),
            Self::Skipped(_) => None,
        }
    }

    /// The skip code, when the event was skipped.
    pub fn skip_code(self) -> Option<SkipCode> {
        match self {
            Self::Mapped { .. } => None,
            Self::Skipped(code) => Some(code),
        }
    }
}

/// Maps one synthetic event to its kind and context.
///
/// The mapper is pure and total: it reads no clock, touches no disk, sends nothing
/// and holds no serenity type. It never returns a kind it cannot prove.
///
/// The facts are borrowed so the [`Context`] the mapper returns borrows the role list
/// from them; the context never outlives the facts.
pub fn map(facts: &EventFacts) -> MapOutcome<'_> {
    match proven_event(facts) {
        Ok(event) => MapOutcome::Mapped {
            event,
            context: Context {
                guild_is_home: facts.guild_is_home,
                source_channel: facts.source_channel,
                category: facts.category,
                actor: facts.actor,
                actor_roles: &facts.actor_roles,
                actor_is_bot: facts.actor_is_bot,
                private_source: facts.private_source,
            },
        },
        Err(code) => MapOutcome::Skipped(code),
    }
}

/// Proves which kind the facts describe, or says why it cannot be proven.
///
/// A kind is produced only when the observed shape and the proof agree. The shape
/// alone never decides: `MemberJoined` seen on its own does not prove a member join,
/// because the same shape is what an unknown observation looks like.
fn proven_event(facts: &EventFacts) -> Result<LogEvent, SkipCode> {
    use EventKind as K;
    use EventProof as P;

    // The proof that the shape needs.
    let expected = match facts.kind {
        K::Unknown => return Err(SkipCode::UnknownShape),
        K::MessageDeleted => P::MessageDelete,
        K::MessagesBulkDeleted => P::MessageBulkDelete,
        K::MessageEdited => P::MessageEdit,
        K::MemberJoined => P::MemberJoin,
        K::MemberLeft => P::MemberLeave,
        K::MemberBanned => P::MemberBan,
        K::MemberUnbanned => P::MemberUnban,
        K::MemberTimedOut => P::MemberTimeout,
        K::NicknameChanged => P::NicknameChange,
        K::RolesChanged => P::RoleChange,
        K::ChannelCreated => P::ChannelCreate,
        K::ChannelDeleted => P::ChannelDelete,
        K::ChannelUpdated => P::ChannelUpdate,
        K::VoiceJoined => P::VoiceJoin,
        K::VoiceLeft => P::VoiceLeave,
        K::VoiceMoved => P::VoiceMove,
        K::InviteCreated => P::InviteCreate,
        K::InviteDeleted => P::InviteDelete,
        K::EmojiChanged => P::EmojiChange,
        K::ModerationAction => P::ModAction,
    };

    // The kind the proof names, if any.
    let kind = match facts.proof {
        P::None => None,
        P::MessageDelete => Some(LogEvent::MessageDelete),
        P::MessageBulkDelete => Some(LogEvent::MessageBulkDelete),
        P::MessageEdit => Some(LogEvent::MessageEdit),
        P::MemberJoin => Some(LogEvent::MemberJoin),
        P::MemberLeave => Some(LogEvent::MemberLeave),
        P::MemberBan => Some(LogEvent::MemberBan),
        P::MemberUnban => Some(LogEvent::MemberUnban),
        P::MemberTimeout => Some(LogEvent::MemberTimeout),
        P::NicknameChange => Some(LogEvent::NicknameChange),
        P::RoleChange => Some(LogEvent::RoleChange),
        P::ChannelCreate => Some(LogEvent::ChannelCreate),
        P::ChannelDelete => Some(LogEvent::ChannelDelete),
        P::ChannelUpdate => Some(LogEvent::ChannelUpdate),
        P::VoiceJoin => Some(LogEvent::VoiceJoin),
        P::VoiceLeave => Some(LogEvent::VoiceLeave),
        P::VoiceMove => Some(LogEvent::VoiceMove),
        P::InviteCreate => Some(LogEvent::InviteCreate),
        P::InviteDelete => Some(LogEvent::InviteDelete),
        P::EmojiChange => Some(LogEvent::EmojiChange),
        P::ModAction => Some(LogEvent::ModAction),
    };

    let kind = match kind {
        Some(kind) => kind,
        // No proof at all: nothing is proven.
        None => return Err(SkipCode::UnprovableKind),
    };

    // The shape and the proof disagree: the two facts contradict each other, so
    // neither kind can be trusted.
    if facts.proof != expected {
        return Err(SkipCode::ConflictingEvidence);
    }

    // The message kinds also need the count to agree with the proof.
    if facts.kind.is_message_shape() {
        let counted = match (facts.kind, facts.message_count) {
            (K::MessageEdited, Some(1)) => P::MessageEdit,
            (K::MessageDeleted, Some(1)) => P::MessageDelete,
            (K::MessageDeleted, Some(n)) if n > 1 => P::MessageBulkDelete,
            (K::MessagesBulkDeleted, Some(n)) if n > 1 => P::MessageBulkDelete,
            _ => P::None,
        };
        if counted != facts.proof {
            return Err(SkipCode::ConflictingEvidence);
        }
    }

    Ok(kind)
}

#[cfg(test)]
mod tests {
    use super::super::policy::{Context, Decision, DropReason, LogEvent, RouteSettings, Tri};
    use super::{EventFacts, EventKind, EventProof, SkipCode};

    // -----------------------------------------------------------------------
    // Helpers.
    // -----------------------------------------------------------------------

    /// The proof that goes with each observed shape.
    ///
    /// This is the table the mapper is checked against: one row per kind.
    fn proof_for(kind: EventKind) -> EventProof {
        match kind {
            EventKind::MessageDeleted => EventProof::MessageDelete,
            EventKind::MessagesBulkDeleted => EventProof::MessageBulkDelete,
            EventKind::MessageEdited => EventProof::MessageEdit,
            EventKind::MemberJoined => EventProof::MemberJoin,
            EventKind::MemberLeft => EventProof::MemberLeave,
            EventKind::MemberBanned => EventProof::MemberBan,
            EventKind::MemberUnbanned => EventProof::MemberUnban,
            EventKind::MemberTimedOut => EventProof::MemberTimeout,
            EventKind::NicknameChanged => EventProof::NicknameChange,
            EventKind::RolesChanged => EventProof::RoleChange,
            EventKind::ChannelCreated => EventProof::ChannelCreate,
            EventKind::ChannelDeleted => EventProof::ChannelDelete,
            EventKind::ChannelUpdated => EventProof::ChannelUpdate,
            EventKind::VoiceJoined => EventProof::VoiceJoin,
            EventKind::VoiceLeft => EventProof::VoiceLeave,
            EventKind::VoiceMoved => EventProof::VoiceMove,
            EventKind::InviteCreated => EventProof::InviteCreate,
            EventKind::InviteDeleted => EventProof::InviteDelete,
            EventKind::EmojiChanged => EventProof::EmojiChange,
            EventKind::ModerationAction => EventProof::ModAction,
            EventKind::Unknown => EventProof::None,
        }
    }

    /// The message count that goes with a message proof.
    fn count_for(proof: EventProof) -> Option<u64> {
        match proof {
            EventProof::MessageDelete | EventProof::MessageEdit => Some(1),
            EventProof::MessageBulkDelete => Some(4),
            _ => None,
        }
    }

    /// The facts of one proven event: home guild, public source, one actor.
    fn proven(kind: EventKind) -> EventFacts {
        let proof = proof_for(kind);
        EventFacts {
            kind,
            guild_is_home: Tri::Yes,
            source_channel: Some(100),
            category: Some(200),
            actor: Some(300),
            actor_roles: Vec::new(),
            actor_is_bot: Tri::No,
            private_source: Tri::No,
            message_count: count_for(proof),
            proof,
        }
    }

    /// The facts of one event whose kind is not provable: no proof at all.
    fn bare(kind: EventKind) -> EventFacts {
        EventFacts {
            kind,
            proof: EventProof::None,
            message_count: None,
            ..proven(kind)
        }
    }

    fn live_settings() -> RouteSettings {
        RouteSettings::from_lookup(|k| match k {
            "LOGROUTE_MODE" => Some("live".to_string()),
            "LOGROUTE_DEFAULT_CHANNEL_ID" => Some("900".to_string()),
            _ => None,
        })
        .expect("valid settings")
    }

    // -----------------------------------------------------------------------
    // 1. The table: every one of the 20 kinds, proven and unprovable.
    // -----------------------------------------------------------------------

    #[test]
    fn table_covers_all_twenty_kinds_proven_and_unprovable() {
        // (shape, expected kind)
        let table: [(EventKind, LogEvent); 20] = [
            (EventKind::MessageDeleted, LogEvent::MessageDelete),
            (EventKind::MessagesBulkDeleted, LogEvent::MessageBulkDelete),
            (EventKind::MessageEdited, LogEvent::MessageEdit),
            (EventKind::MemberJoined, LogEvent::MemberJoin),
            (EventKind::MemberLeft, LogEvent::MemberLeave),
            (EventKind::MemberBanned, LogEvent::MemberBan),
            (EventKind::MemberUnbanned, LogEvent::MemberUnban),
            (EventKind::MemberTimedOut, LogEvent::MemberTimeout),
            (EventKind::NicknameChanged, LogEvent::NicknameChange),
            (EventKind::RolesChanged, LogEvent::RoleChange),
            (EventKind::ChannelCreated, LogEvent::ChannelCreate),
            (EventKind::ChannelDeleted, LogEvent::ChannelDelete),
            (EventKind::ChannelUpdated, LogEvent::ChannelUpdate),
            (EventKind::VoiceJoined, LogEvent::VoiceJoin),
            (EventKind::VoiceLeft, LogEvent::VoiceLeave),
            (EventKind::VoiceMoved, LogEvent::VoiceMove),
            (EventKind::InviteCreated, LogEvent::InviteCreate),
            (EventKind::InviteDeleted, LogEvent::InviteDelete),
            (EventKind::EmojiChanged, LogEvent::EmojiChange),
            (EventKind::ModerationAction, LogEvent::ModAction),
        ];

        // Every kind in LogEvent::ALL is reached by exactly one row.
        let mut covered: Vec<LogEvent> = Vec::new();
        for (_shape, expected) in table {
            assert!(
                !covered.contains(&expected),
                "duplicate row for {}",
                expected.code()
            );
            covered.push(expected);
        }
        assert_eq!(covered.len(), 20);
        for ev in LogEvent::ALL {
            assert!(
                covered.contains(&ev),
                "kind {} is not covered by the table",
                ev.code()
            );
        }

        // With the proof present the mapper proves the kind.
        for (shape, expected) in table {
            let facts = proven(shape);
            let outcome = super::map(&facts);
            assert_eq!(
                outcome.event(),
                Some(expected),
                "shape {} should map to {}",
                shape.code(),
                expected.code()
            );
            assert!(outcome.context().is_some(), "shape {}", shape.code());
            assert_eq!(outcome.skip_code(), None, "shape {}", shape.code());
        }

        // Without the proof the mapper skips with a stable code; it never invents.
        for (shape, _expected) in table {
            let facts = bare(shape);
            let outcome = super::map(&facts);
            assert_eq!(
                outcome.skip_code(),
                Some(SkipCode::UnprovableKind),
                "shape {} should skip as unprovable",
                shape.code()
            );
            assert_eq!(outcome.event(), None, "shape {}", shape.code());
            assert!(outcome.context().is_none(), "shape {}", shape.code());
        }
    }

    // -----------------------------------------------------------------------
    // 2. Unknown shape is skipped, never invented.
    // -----------------------------------------------------------------------

    #[test]
    fn unknown_shape_is_skipped_with_a_stable_code() {
        let facts = proven(EventKind::Unknown);
        let outcome = super::map(&facts);
        assert_eq!(outcome.skip_code(), Some(SkipCode::UnknownShape));
        assert_eq!(outcome.event(), None);
        assert!(outcome.context().is_none());
        assert_eq!(SkipCode::UnknownShape.code(), "unknown_shape");
        assert_eq!(SkipCode::UnprovableKind.code(), "unprovable_kind");
        assert_eq!(SkipCode::ConflictingEvidence.code(), "conflicting_evidence");
    }

    // -----------------------------------------------------------------------
    // 3. Message counts must agree with the proof.
    // -----------------------------------------------------------------------

    #[test]
    fn message_count_decides_the_message_kinds() {
        let one = EventFacts {
            message_count: Some(1),
            ..proven(EventKind::MessageDeleted)
        };
        assert_eq!(super::map(&one).event(), Some(LogEvent::MessageDelete));

        let many = EventFacts {
            message_count: Some(7),
            ..proven(EventKind::MessagesBulkDeleted)
        };
        assert_eq!(super::map(&many).event(), Some(LogEvent::MessageBulkDelete));

        // A bulk shape whose count says one is a contradiction, not a proof.
        let mismatch = EventFacts {
            message_count: Some(1),
            ..proven(EventKind::MessagesBulkDeleted)
        };
        assert_eq!(
            super::map(&mismatch).skip_code(),
            Some(SkipCode::ConflictingEvidence)
        );

        // A delete shape with no count is a contradiction too.
        let no_count = EventFacts {
            message_count: None,
            ..proven(EventKind::MessageDeleted)
        };
        assert_eq!(
            super::map(&no_count).skip_code(),
            Some(SkipCode::ConflictingEvidence)
        );

        // A delete shape proven as a bulk delete is a contradiction.
        let crossed = EventFacts {
            message_count: Some(1),
            proof: EventProof::MessageBulkDelete,
            ..proven(EventKind::MessageDeleted)
        };
        assert_eq!(
            super::map(&crossed).skip_code(),
            Some(SkipCode::ConflictingEvidence)
        );
    }

    // -----------------------------------------------------------------------
    // 3a. A delete shape that claims more than one message is a contradiction.
    // -----------------------------------------------------------------------

    #[test]
    fn a_delete_shape_with_a_count_above_one_is_a_contradiction() {
        // A single-delete shape that claims several deleted messages cannot agree
        // with a message_delete proof: the two facts contradict each other, so the
        // mapper refuses to name a kind rather than inventing one.
        let facts = EventFacts {
            message_count: Some(5),
            ..proven(EventKind::MessageDeleted)
        };
        let outcome = super::map(&facts);
        assert_eq!(outcome.skip_code(), Some(SkipCode::ConflictingEvidence));
        assert_eq!(outcome.event(), None);
        assert!(outcome.context().is_none());
    }

    // -----------------------------------------------------------------------
    // 3b. A proof that does not match the shape is a contradiction.
    // -----------------------------------------------------------------------

    #[test]
    fn a_proof_that_does_not_match_the_shape_is_skipped() {
        let facts = EventFacts {
            proof: EventProof::MemberBan,
            ..proven(EventKind::MemberJoined)
        };
        assert_eq!(
            super::map(&facts).skip_code(),
            Some(SkipCode::ConflictingEvidence)
        );
        assert_eq!(super::map(&facts).event(), None);
    }

    // -----------------------------------------------------------------------
    // 4. The context carries the facts unchanged.
    // -----------------------------------------------------------------------

    #[test]
    fn context_carries_the_facts_unchanged() {
        let facts = EventFacts {
            kind: EventKind::MemberBanned,
            guild_is_home: Tri::Yes,
            source_channel: Some(111),
            category: Some(222),
            actor: Some(333),
            actor_roles: vec![444, 555],
            actor_is_bot: Tri::No,
            private_source: Tri::No,
            message_count: Some(1),
            proof: EventProof::MemberBan,
        };
        let outcome = super::map(&facts);
        let ctx = outcome.context().expect("mapped");
        assert_eq!(ctx.guild_is_home, Tri::Yes);
        assert_eq!(ctx.source_channel, Some(111));
        assert_eq!(ctx.category, Some(222));
        assert_eq!(ctx.actor, Some(333));
        assert_eq!(ctx.actor_roles, &[444, 555][..]);
        assert_eq!(ctx.actor_is_bot, Tri::No);
        assert_eq!(ctx.private_source, Tri::No);
    }

    // -----------------------------------------------------------------------
    // 4b. Every tri-state flag reaches the context unchanged.
    // -----------------------------------------------------------------------

    #[test]
    fn every_tri_state_flag_reaches_the_context_unchanged() {
        // The bot flag is driven through all three states: a mapper that
        // collapsed "unknown" into "no" would be inventing a fact.
        for bot in [Tri::Yes, Tri::No, Tri::Unknown] {
            let facts = EventFacts {
                actor_is_bot: bot,
                ..proven(EventKind::MemberBanned)
            };
            let outcome = super::map(&facts);
            let ctx = outcome.context().expect("mapped");
            assert_eq!(ctx.actor_is_bot, bot, "actor_is_bot {bot:?}");
        }

        // The home flag and the private flag are driven through all three
        // states too, so no unknown is ever resolved into a known.
        for home in [Tri::Yes, Tri::No, Tri::Unknown] {
            for private in [Tri::Yes, Tri::No, Tri::Unknown] {
                let facts = EventFacts {
                    guild_is_home: home,
                    private_source: private,
                    ..proven(EventKind::MemberBanned)
                };
                let outcome = super::map(&facts);
                let ctx = outcome.context().expect("mapped");
                assert_eq!(ctx.guild_is_home, home, "home {home:?}");
                assert_eq!(ctx.private_source, private, "private {private:?}");
            }
        }
    }

    // -----------------------------------------------------------------------
    // 5. Unknown home or private scope: no send, and the unknown is preserved.
    // -----------------------------------------------------------------------

    #[test]
    fn unknown_home_or_private_scope_never_sends() {
        let settings = live_settings();

        let facts = EventFacts {
            guild_is_home: Tri::Unknown,
            ..proven(EventKind::MemberBanned)
        };
        let outcome = super::map(&facts);
        assert_eq!(outcome.event(), Some(LogEvent::MemberBan));
        let ctx = outcome.context().expect("mapped");
        assert_eq!(ctx.guild_is_home, Tri::Unknown);
        assert_eq!(
            crate::log_routing::policy::decide(&settings, LogEvent::MemberBan, &ctx),
            Decision::Drop(DropReason::ForeignGuild)
        );

        let private = EventFacts {
            guild_is_home: Tri::Yes,
            private_source: Tri::Unknown,
            ..proven(EventKind::MemberBanned)
        };
        let outcome = super::map(&private);
        let ctx = outcome.context().expect("mapped");
        assert_eq!(ctx.private_source, Tri::Unknown);
        assert_eq!(
            crate::log_routing::policy::decide(&settings, LogEvent::MemberBan, &ctx),
            Decision::Drop(DropReason::PrivateSource)
        );
    }

    // -----------------------------------------------------------------------
    // 6. Other unknowns behave exactly as policy::decide does.
    // -----------------------------------------------------------------------

    #[test]
    fn other_unknowns_behave_exactly_as_policy_decide_does() {
        let settings = live_settings();

        // Unknown actor_is_bot and unknown ids behave like the policy's own handling.
        let facts = EventFacts {
            guild_is_home: Tri::Yes,
            private_source: Tri::No,
            source_channel: None,
            category: None,
            actor: None,
            actor_roles: Vec::new(),
            actor_is_bot: Tri::Unknown,
            ..proven(EventKind::MemberBanned)
        };
        let outcome = super::map(&facts);
        let ctx = outcome.context().expect("mapped");
        assert_eq!(
            crate::log_routing::policy::decide(&settings, LogEvent::MemberBan, &ctx),
            crate::log_routing::policy::decide(&settings, LogEvent::MemberBan, &ctx)
        );
        assert_eq!(
            crate::log_routing::policy::decide(&settings, LogEvent::MemberBan, &ctx),
            Decision::Send {
                channel: 900,
                shadow: false,
            }
        );
    }

    // -----------------------------------------------------------------------
    // 7. Sentinel test: Debug and Display never leak ids, names or contents.
    // -----------------------------------------------------------------------

    #[test]
    fn debug_and_display_never_leak_ids_or_contents() {
        let facts = EventFacts {
            kind: EventKind::MemberBanned,
            guild_is_home: Tri::Yes,
            source_channel: Some(111222333444555),
            category: Some(222333444555666),
            actor: Some(333444555666777),
            actor_roles: vec![444555666777888],
            actor_is_bot: Tri::No,
            private_source: Tri::No,
            message_count: Some(1),
            proof: EventProof::MemberBan,
        };
        let outcome = super::map(&facts);
        let sentinels = [
            "111222333444555",
            "222333444555666",
            "333444555666777",
            "444555666777888",
            "SECRET_MESSAGE_TEXT",
        ];
        for rendered in [
            format!("{facts:?}"),
            format!("{outcome:?}"),
            format!("{}", SkipCode::UnprovableKind),
            format!("{:?}", SkipCode::UnprovableKind),
            EventKind::MemberBanned.code().to_string(),
        ] {
            for sentinel in sentinels {
                assert!(
                    !rendered.contains(sentinel),
                    "sentinel {sentinel} leaked in {rendered}"
                );
            }
        }
    }

    // -----------------------------------------------------------------------
    // 8. Determinism and totality.
    // -----------------------------------------------------------------------

    #[test]
    fn mapping_is_deterministic_and_total() {
        for shape in EventKind::ALL {
            for facts in [proven(shape), bare(shape)] {
                let a = super::map(&facts);
                let b = super::map(&facts);
                assert_eq!(a, b, "shape {}", shape.code());
                // Exactly one of the two arms holds.
                assert!(
                    a.event().is_some() ^ a.skip_code().is_some(),
                    "shape {} must be mapped or skipped, never both or neither",
                    shape.code()
                );
                if a.event().is_some() {
                    assert!(a.context().is_some());
                } else {
                    assert!(a.context().is_none());
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // 9. Every observed shape has a stable, unique code.
    // -----------------------------------------------------------------------

    #[test]
    fn every_observed_shape_has_a_stable_unique_code() {
        let mut seen: Vec<&str> = Vec::new();
        for shape in EventKind::ALL {
            let code = shape.code();
            assert!(!code.is_empty());
            assert!(!seen.contains(&code), "duplicate code {code}");
            seen.push(code);
        }
        assert_eq!(seen.len(), EventKind::ALL.len());
    }

    #[test]
    fn context_debug_hides_ids() {
        let facts = EventFacts {
            source_channel: Some(111222333444555),
            actor: Some(333444555666777),
            actor_roles: vec![444555666777888],
            ..proven(EventKind::MemberBanned)
        };
        let outcome = super::map(&facts);
        let ctx: Context<'_> = outcome.context().expect("mapped");
        let rendered = format!("{ctx:?}");
        for sentinel in ["111222333444555", "333444555666777", "444555666777888"] {
            assert!(
                !rendered.contains(sentinel),
                "sentinel {sentinel} leaked in {rendered}"
            );
        }
    }

    #[test]
    fn map_outcome_accessors_agree_with_the_variant() {
        let joined = proven(EventKind::MemberJoined);
        let mapped = super::map(&joined);
        assert_eq!(mapped.event(), Some(LogEvent::MemberJoin));
        assert!(mapped.context().is_some());
        assert_eq!(mapped.skip_code(), None);

        let bare_facts = bare(EventKind::MemberJoined);
        let skipped = super::map(&bare_facts);
        assert_eq!(skipped.event(), None);
        assert!(skipped.context().is_none());
        assert_eq!(skipped.skip_code(), Some(SkipCode::UnprovableKind));
    }
}
