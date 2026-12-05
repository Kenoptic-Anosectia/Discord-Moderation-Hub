//! Offline, redacted preview of the role-memory restore policy.

use std::collections::{BTreeMap, BTreeSet};

use super::policy::{
    restore_plan, BlockReason, ConfigError, MemberFacts, Mode, RoleFacts, RoleMemorySettings,
    SavedRecord,
};

/// Current state for the member identified by `PreviewFacts`.
pub enum Membership<'a> {
    Unknown,
    Absent,
    Present {
        /// Supply only when all member safety facts are known.
        member: MemberFacts,
        /// All explicitly held roles, including ones not in the saved record.
        held_role_ids: &'a [u64],
    },
}

pub struct PreviewFacts<'a> {
    pub guild: u64,
    pub user: u64,
    pub now: i64,
    pub membership: Membership<'a>,
    /// A CAPTCHA pass on this membership; `None` means unknown.
    pub verification_passed: Option<bool>,
    /// Complete facts for all saved and held roles; represent known deletion explicitly.
    pub roles: Option<&'a [RoleFacts]>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct PreviewCounts {
    pub eligible_count: usize,
    pub skipped_counts: BTreeMap<&'static str, usize>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PreviewBlock {
    InvalidSettings,
    HomeGuildUnknown,
    WrongGuild,
    WrongMember,
    MembershipUnknown,
    NotMember,
    VerificationUnknown,
    RoleFactsIncomplete,
    Policy(BlockReason),
}

impl PreviewBlock {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidSettings => "invalid_settings",
            Self::HomeGuildUnknown => "home_guild_unknown",
            Self::WrongGuild => "wrong_guild",
            Self::WrongMember => "wrong_member",
            Self::MembershipUnknown => "membership_unknown",
            Self::NotMember => "not_member",
            Self::VerificationUnknown => "verification_unknown",
            Self::RoleFactsIncomplete => "role_facts_incomplete",
            Self::Policy(reason) => reason.code(),
        }
    }
}

/// Summarize hypothetical eligibility, never actions, in both shadow and live mode.
pub fn preview_restore(
    home_guild: Option<u64>,
    record: &SavedRecord,
    settings: &Result<RoleMemorySettings, ConfigError>,
    facts: PreviewFacts<'_>,
) -> Result<PreviewCounts, PreviewBlock> {
    let settings = settings
        .as_ref()
        .map_err(|_| PreviewBlock::InvalidSettings)?;
    if settings.mode() == Mode::Off {
        return Err(PreviewBlock::Policy(BlockReason::Off));
    }
    let home = home_guild
        .filter(|&id| id != 0)
        .ok_or(PreviewBlock::HomeGuildUnknown)?;
    if facts.guild != home || record.guild() != home {
        return Err(PreviewBlock::WrongGuild);
    }
    if facts.user != record.user() {
        return Err(PreviewBlock::WrongMember);
    }
    let (member, held_role_ids) = match facts.membership {
        Membership::Present {
            member,
            held_role_ids,
        } => (member, held_role_ids),
        Membership::Unknown => return Err(PreviewBlock::MembershipUnknown),
        Membership::Absent => return Err(PreviewBlock::NotMember),
    };
    let verification_passed = match facts.verification_passed {
        Some(passed) => passed,
        None if settings.require_verification() => return Err(PreviewBlock::VerificationUnknown),
        None => false,
    };
    let roles = facts.roles.ok_or(PreviewBlock::RoleFactsIncomplete)?;
    if !role_facts_complete(roles, record.roles(), held_role_ids) {
        return Err(PreviewBlock::RoleFactsIncomplete);
    }
    let plan = restore_plan(
        record,
        facts.now,
        settings,
        member,
        roles,
        verification_passed,
    );
    if let Some(reason) = plan.blocked {
        return Err(PreviewBlock::Policy(reason));
    }
    let mut skipped_counts = BTreeMap::new();
    for (_, reason) in plan.skipped {
        *skipped_counts.entry(reason.code()).or_insert(0) += 1;
    }
    Ok(PreviewCounts {
        eligible_count: plan.grant.len(),
        skipped_counts,
    })
}

fn role_facts_complete(roles: &[RoleFacts], saved_ids: &[u64], held_ids: &[u64]) -> bool {
    let held: BTreeSet<_> = held_ids.iter().copied().collect();
    let mut by_id = BTreeMap::new();
    for role in roles {
        if role.id == 0
            || role.already_held != held.contains(&role.id)
            || (role.already_held && !role.exists)
            || by_id
                .insert(role.id, role)
                .is_some_and(|previous| previous != role)
        {
            return false;
        }
    }
    saved_ids
        .iter()
        .chain(held_ids)
        .all(|id| by_id.contains_key(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::role_memory::policy::{
        SavedKind, KEY_ALLOW, KEY_ALWAYS_RESTORE, KEY_MODE, KEY_REQUIRE_VERIFICATION, KEY_TTL_DAYS,
    };

    const GUILD: u64 = 900_000_101;
    const USER: u64 = 900_000_102;
    const ROLE: u64 = 900_000_103;

    fn settings(entries: &[(&str, &str)]) -> Result<RoleMemorySettings, ConfigError> {
        RoleMemorySettings::from_lookup(|key| {
            entries
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, value)| (*value).into())
        })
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

    fn facts(roles: &[RoleFacts]) -> PreviewFacts<'_> {
        PreviewFacts {
            guild: GUILD,
            user: USER,
            now: 10,
            membership: Membership::Present {
                member: MemberFacts::default(),
                held_role_ids: &[],
            },
            verification_passed: None,
            roles: Some(roles),
        }
    }

    fn record(roles: Vec<u64>) -> SavedRecord {
        SavedRecord::new(GUILD, USER, roles, 10, SavedKind::Left).unwrap()
    }

    #[test]
    fn shadow_reports_only_counts_at_the_inclusive_ttl_edge() {
        let settings = settings(&[(KEY_MODE, "shadow"), (KEY_TTL_DAYS, "1")]);
        let record = record(vec![ROLE]);
        let roles = [role(ROLE)];
        let mut input = facts(&roles);
        input.now = 10 + 86_400;
        assert_eq!(
            preview_restore(Some(GUILD), &record, &settings, input),
            Ok(PreviewCounts {
                eligible_count: 1,
                skipped_counts: BTreeMap::new()
            })
        );
        let mut input = facts(&roles);
        input.now = 10 + 86_401;
        assert_eq!(
            preview_restore(Some(GUILD), &record, &settings, input),
            Err(PreviewBlock::Policy(BlockReason::Expired))
        );
    }

    #[test]
    fn requires_a_supplied_home_guild_and_matching_record_and_facts() {
        let settings = settings(&[(KEY_MODE, "shadow")]);
        let record = record(vec![ROLE]);
        let roles = [role(ROLE)];
        for (home, guild, user, reason) in [
            (None, GUILD, USER, PreviewBlock::HomeGuildUnknown),
            (Some(0), GUILD, USER, PreviewBlock::HomeGuildUnknown),
            (Some(GUILD), GUILD + 10, USER, PreviewBlock::WrongGuild),
            (Some(GUILD + 10), GUILD + 10, USER, PreviewBlock::WrongGuild),
            (Some(GUILD), GUILD, USER + 10, PreviewBlock::WrongMember),
        ] {
            let mut input = facts(&roles);
            input.guild = guild;
            input.user = user;
            assert_eq!(
                preview_restore(home, &record, &settings, input),
                Err(reason)
            );
        }
    }

    #[test]
    fn fails_closed_when_membership_is_unknown_or_absent() {
        let settings = settings(&[(KEY_MODE, "shadow")]);
        let record = record(vec![ROLE]);
        let roles = [role(ROLE)];
        for (membership, expected) in [
            (Membership::Unknown, PreviewBlock::MembershipUnknown),
            (Membership::Absent, PreviewBlock::NotMember),
        ] {
            let mut input = facts(&roles);
            input.membership = membership;
            input.verification_passed = Some(true);
            assert_eq!(
                preview_restore(Some(GUILD), &record, &settings, input),
                Err(expected)
            );
        }
    }

    #[test]
    fn required_verification_distinguishes_unknown_pending_and_passed() {
        let settings = settings(&[(KEY_MODE, "shadow"), (KEY_REQUIRE_VERIFICATION, "true")]);
        let record = record(vec![ROLE]);
        let roles = [role(ROLE)];
        assert_eq!(
            preview_restore(Some(GUILD), &record, &settings, facts(&roles)),
            Err(PreviewBlock::VerificationUnknown)
        );
        let mut input = facts(&roles);
        input.verification_passed = Some(false);
        assert_eq!(
            preview_restore(Some(GUILD), &record, &settings, input),
            Err(PreviewBlock::Policy(BlockReason::VerificationPending))
        );
        let mut input = facts(&roles);
        input.verification_passed = Some(true);
        assert_eq!(
            preview_restore(Some(GUILD), &record, &settings, input)
                .unwrap()
                .eligible_count,
            1
        );
    }

    #[test]
    fn off_and_invalid_settings_block_even_without_membership_facts() {
        let record = record(vec![ROLE]);
        let roles = [role(ROLE)];
        let invalid = settings(&[(KEY_MODE, "shadow"), (KEY_TTL_DAYS, "invalid-sentinel")]);
        let mut input = facts(&roles);
        input.membership = Membership::Unknown;
        let result = preview_restore(Some(GUILD), &record, &invalid, input);
        assert_eq!(result, Err(PreviewBlock::InvalidSettings));
        assert!(!format!("{result:?}").contains("invalid-sentinel"));
        assert_eq!(result.unwrap_err().code(), "invalid_settings");
        for mode in ["off", "unknown"] {
            let settings = settings(&[(KEY_MODE, mode)]);
            let mut input = facts(&roles);
            input.membership = Membership::Unknown;
            let result = preview_restore(Some(GUILD), &record, &settings, input);
            assert_eq!(result, Err(PreviewBlock::Policy(BlockReason::Off)));
            assert_eq!(result.unwrap_err().code(), "off");
        }
    }

    #[test]
    fn incomplete_or_contradictory_role_facts_block_the_entire_preview() {
        let settings = settings(&[(KEY_MODE, "shadow")]);
        let record = record(vec![ROLE]);
        let eligible = role(ROLE);
        let conflict = RoleFacts {
            privileged: true,
            ..eligible
        };
        let claims_held = RoleFacts {
            already_held: true,
            ..eligible
        };
        let held_id = ROLE + 10;
        let held = [held_id];
        let roles = [eligible];
        let missing_held = RoleFacts {
            exists: false,
            already_held: true,
            ..role(held_id)
        };
        for (role_facts, held_role_ids) in [
            (None, &[][..]),
            (Some(&[][..]), &[][..]),
            (Some(&[eligible, conflict][..]), &[][..]),
            (Some(&[claims_held][..]), &[][..]),
            (Some(&roles[..]), &held[..]),
            (Some(&[eligible, role(held_id)][..]), &held[..]),
            (Some(&[eligible, missing_held][..]), &held[..]),
            (Some(&[eligible, role(0)][..]), &[][..]),
        ] {
            let mut input = facts(&roles);
            input.roles = role_facts;
            input.membership = Membership::Present {
                member: MemberFacts::default(),
                held_role_ids,
            };
            assert_eq!(
                preview_restore(Some(GUILD), &record, &settings, input),
                Err(PreviewBlock::RoleFactsIncomplete)
            );
        }
    }

    #[test]
    fn shadow_and_live_both_aggregate_policy_skips_without_exposing_ids() {
        let privileged = ROLE + 1;
        let privileged_too = ROLE + 2;
        let restricted = ROLE + 3;
        let deleted = ROLE + 4;
        let grouped = ROLE + 5;
        let held = ROLE + 6;
        let allow = format!("{privileged},{restricted}");
        let always_restore = format!("{privileged_too},{restricted}");
        let record = record(vec![
            ROLE,
            privileged,
            privileged_too,
            restricted,
            deleted,
            grouped,
        ]);
        let roles = [
            role(ROLE),
            RoleFacts {
                privileged: true,
                ..role(privileged)
            },
            RoleFacts {
                privileged: true,
                ..role(privileged_too)
            },
            RoleFacts {
                safeword_restricted: true,
                ..role(restricted)
            },
            RoleFacts {
                exists: false,
                ..role(deleted)
            },
            RoleFacts {
                exclusive_group: Some(3),
                ..role(grouped)
            },
            RoleFacts {
                already_held: true,
                exclusive_group: Some(3),
                ..role(held)
            },
        ];
        for mode in ["shadow", "live"] {
            let settings = settings(&[
                (KEY_MODE, mode),
                (KEY_ALLOW, &allow),
                (KEY_ALWAYS_RESTORE, &always_restore),
            ]);
            let held_role_ids = [held];
            let mut input = facts(&roles);
            input.membership = Membership::Present {
                member: MemberFacts {
                    safeword_active: true,
                    ..MemberFacts::default()
                },
                held_role_ids: &held_role_ids,
            };
            let result = preview_restore(Some(GUILD), &record, &settings, input).unwrap();
            assert_eq!(
                result,
                PreviewCounts {
                    eligible_count: 1,
                    skipped_counts: BTreeMap::from([
                        ("exclusive_group", 1),
                        ("not_exists", 1),
                        ("privileged", 2),
                        ("safeword_restricted", 1),
                    ]),
                }
            );
            let debug = format!("{result:?}");
            for id in [GUILD, USER]
                .into_iter()
                .chain(roles.iter().map(|role| role.id))
            {
                assert!(!debug.contains(&id.to_string()));
            }
        }
    }

    /// Every stable code of the block table is pinned: a renamed or dropped code
    /// changes what a caller sees and must fail here.
    #[test]
    fn every_block_code_is_pinned() {
        for (block, code) in [
            (PreviewBlock::InvalidSettings, "invalid_settings"),
            (PreviewBlock::HomeGuildUnknown, "home_guild_unknown"),
            (PreviewBlock::WrongGuild, "wrong_guild"),
            (PreviewBlock::WrongMember, "wrong_member"),
            (PreviewBlock::MembershipUnknown, "membership_unknown"),
            (PreviewBlock::NotMember, "not_member"),
            (PreviewBlock::VerificationUnknown, "verification_unknown"),
            (PreviewBlock::RoleFactsIncomplete, "role_facts_incomplete"),
        ] {
            assert_eq!(block.code(), code, "{block:?}");
        }
        for (reason, code) in [
            (BlockReason::Off, "off"),
            (BlockReason::Clock, "clock"),
            (BlockReason::Expired, "expired"),
            (BlockReason::VerificationPending, "verification_pending"),
            (BlockReason::Bot, "bot"),
            (BlockReason::Banned, "banned"),
        ] {
            assert_eq!(PreviewBlock::Policy(reason).code(), code, "{reason:?}");
        }
    }

    /// The code of the block the caller actually gets is the code of the table:
    /// a missing home guild, a foreign guild and a foreign member each answer
    /// with their own code and not with a neighbour's.
    #[test]
    fn the_answered_block_carries_its_own_code() {
        let settings = settings(&[(KEY_MODE, "shadow")]);
        let record = record(vec![ROLE]);
        let roles = [role(ROLE)];
        let input = facts(&roles);
        assert_eq!(
            preview_restore(None, &record, &settings, input)
                .unwrap_err()
                .code(),
            "home_guild_unknown"
        );
        let mut input = facts(&roles);
        input.guild = GUILD + 1;
        assert_eq!(
            preview_restore(Some(GUILD), &record, &settings, input)
                .unwrap_err()
                .code(),
            "wrong_guild"
        );
        let mut input = facts(&roles);
        input.user = USER + 1;
        assert_eq!(
            preview_restore(Some(GUILD), &record, &settings, input)
                .unwrap_err()
                .code(),
            "wrong_member"
        );
        let mut input = facts(&roles);
        input.membership = Membership::Unknown;
        assert_eq!(
            preview_restore(Some(GUILD), &record, &settings, input)
                .unwrap_err()
                .code(),
            "membership_unknown"
        );
        let mut input = facts(&roles);
        input.membership = Membership::Absent;
        assert_eq!(
            preview_restore(Some(GUILD), &record, &settings, input)
                .unwrap_err()
                .code(),
            "not_member"
        );
        let mut input = facts(&roles);
        input.roles = None;
        assert_eq!(
            preview_restore(Some(GUILD), &record, &settings, input)
                .unwrap_err()
                .code(),
            "role_facts_incomplete"
        );
    }
}
