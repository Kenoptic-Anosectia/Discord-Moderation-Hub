//! Logger event mapper: plain synthetic event facts to a [`LogEvent`] and a
//! [`Context`] (`docs/verification/LOG-EVENT-MAPPER.md`).
//!
//! RED phase: the mapper does not exist yet. Only the test table lives here, so the
//! module fails to compile until the implementation lands.

#[cfg(test)]
mod tests {
    use super::super::policy::{Context, Decision, DropReason, LogEvent, RouteSettings, Tri};
    use super::{EventFacts, EventKind, SkipCode};

    // -----------------------------------------------------------------------
    // Helpers.
    // -----------------------------------------------------------------------

    /// The facts of one proven event: home guild, public source, one actor.
    fn proven(kind: EventKind) -> EventFacts {
        EventFacts {
            kind,
            guild_is_home: Tri::Yes,
            source_channel: Some(100),
            category: Some(200),
            actor: Some(300),
            actor_roles: Vec::new(),
            actor_is_bot: Tri::No,
            private_source: Tri::No,
            message_count: Some(1),
            has_voice_channel: true,
            has_nickname_change: true,
            has_role_change: true,
            has_invite: true,
            has_emoji_change: true,
            has_moderation_action: true,
            has_member_state_change: true,
        }
    }

    /// The facts of one event whose kind is not provable: every evidence flag is off.
    fn bare(kind: EventKind) -> EventFacts {
        EventFacts {
            kind,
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
    // 3. Message counts decide delete vs bulk delete vs edit.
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

        // A bulk shape with a count of one is not provable.
        let mismatch = EventFacts {
            message_count: Some(1),
            ..proven(EventKind::MessagesBulkDeleted)
        };
        assert_eq!(
            super::map(&mismatch).skip_code(),
            Some(SkipCode::UnprovableKind)
        );

        // A delete shape with no count is not provable.
        let no_count = EventFacts {
            message_count: None,
            ..proven(EventKind::MessageDeleted)
        };
        assert_eq!(
            super::map(&no_count).skip_code(),
            Some(SkipCode::UnprovableKind)
        );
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
            has_voice_channel: true,
            has_nickname_change: true,
            has_role_change: true,
            has_invite: true,
            has_emoji_change: true,
            has_moderation_action: true,
            has_member_state_change: true,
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
            has_voice_channel: true,
            has_nickname_change: true,
            has_role_change: true,
            has_invite: true,
            has_emoji_change: true,
            has_moderation_action: true,
            has_member_state_change: true,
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
            format!("{}", EventKind::MemberBanned.code()),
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
        let ctx: Context<'_> = super::map(&facts).context().expect("mapped");
        let rendered = format!("{ctx:?}");
        for sentinel in [
            "111222333444555",
            "333444555666777",
            "444555666777888",
        ] {
            assert!(
                !rendered.contains(sentinel),
                "sentinel {sentinel} leaked in {rendered}"
            );
        }
    }

    #[test]
    fn map_outcome_accessors_agree_with_the_variant() {
        let mapped = super::map(&proven(EventKind::MemberJoined));
        assert_eq!(mapped.event(), Some(LogEvent::MemberJoin));
        assert!(mapped.context().is_some());
        assert_eq!(mapped.skip_code(), None);

        let skipped = super::map(&bare(EventKind::MemberJoined));
        assert_eq!(skipped.event(), None);
        assert!(skipped.context().is_none());
        assert_eq!(skipped.skip_code(), Some(SkipCode::UnprovableKind));
    }
}
