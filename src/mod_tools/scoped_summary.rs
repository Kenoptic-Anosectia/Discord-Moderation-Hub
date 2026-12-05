//! Guild selection for the pure moderation activity summary.

use super::policy::{moderator_summary, ActivitySummary, CaseFacts, ToolError};

/// Summarize only cases belonging to the selected guild.
///
/// A missing or zero guild is refused before checking the window or `top`.
/// For a valid guild, [`moderator_summary`] retains its usual rules.
pub fn scoped_moderator_summary(
    cases: &[CaseFacts],
    selected_guild: Option<u64>,
    from: i64,
    to: i64,
    top: u32,
) -> ActivitySummary {
    let Some(guild) = selected_guild.filter(|&guild| guild != 0) else {
        return ActivitySummary {
            entries: Vec::new(),
            refusal: Some(ToolError::InvalidId),
        };
    };
    let scoped: Vec<_> = cases
        .iter()
        .filter(|case| case.guild == guild)
        .cloned()
        .collect();
    moderator_summary(&scoped, from, to, top)
}

#[cfg(test)]
mod tests {
    use super::{moderator_summary, scoped_moderator_summary, CaseFacts, ToolError};
    use crate::moderation::policy::Action;

    fn case(guild: u64, moderator: u64, kind: Action, created_at: i64) -> CaseFacts {
        CaseFacts {
            case_no: created_at as u64,
            guild,
            subject: 1,
            moderator,
            kind,
            reason: String::new(),
            created_at,
            expires_at: None,
        }
    }

    #[test]
    fn other_guilds_cannot_change_the_summary() {
        let selected = [case(1, 20, Action::Warn, 10), case(1, 10, Action::Kick, 11)];
        let mixed = [
            case(2, 20, Action::Ban, 10),
            selected[0].clone(),
            case(2, 5, Action::Ban, 11),
            case(0, 5, Action::Ban, 12),
            selected[1].clone(),
        ];
        for top in [1, 25] {
            let expected = moderator_summary(&selected, 10, 20, top);
            assert_eq!(
                scoped_moderator_summary(&mixed, Some(1), 10, 20, top),
                expected
            );
            assert_ne!(moderator_summary(&mixed, 10, 20, top), expected);
        }
    }

    #[test]
    fn missing_or_zero_guild_is_refused_without_case_data() {
        let cases = [case(0, 20, Action::Warn, 10), case(1, 10, Action::Kick, 11)];
        for guild in [None, Some(0)] {
            for (from, to, top) in [(10, 20, 25), (20, 10, 0)] {
                let summary = scoped_moderator_summary(&cases, guild, from, to, top);
                assert!(summary.entries.is_empty());
                assert_eq!(summary.refusal, Some(ToolError::InvalidId));
                assert_eq!(summary.refusal.unwrap().to_string(), "invalid_id");
            }
        }
    }

    #[test]
    fn valid_guild_preserves_the_window_top_limit_and_tie_break() {
        let cases = [
            case(1, 5, Action::Ban, 9),
            case(1, 20, Action::Warn, 10),
            case(1, 10, Action::Kick, 19),
            case(1, 5, Action::Ban, 20),
            case(2, 5, Action::Ban, 19),
        ];
        let summary = scoped_moderator_summary(&cases, Some(1), 10, 20, 25);
        assert_eq!(summary.refusal, None);
        let counts: Vec<_> = summary
            .entries
            .iter()
            .map(|e| (e.moderator, e.total))
            .collect();
        assert_eq!(counts, [(10, 1), (20, 1)]);
        assert_eq!(summary.entries[0].count(Action::Kick), 1);
        assert_eq!(summary.entries[1].count(Action::Warn), 1);

        let top = scoped_moderator_summary(&cases, Some(1), 10, 20, 1);
        assert_eq!(top.refusal, None);
        assert_eq!(top.entries, summary.entries[..1]);
    }

    #[test]
    fn valid_guild_preserves_range_and_top_refusals() {
        for (from, to, top, error) in [
            (10, 10, 0, ToolError::InvalidRange),
            (11, 10, 25, ToolError::InvalidRange),
            (10, 20, 0, ToolError::InvalidTop),
            (10, 20, 26, ToolError::InvalidTop),
        ] {
            let summary = scoped_moderator_summary(&[], Some(1), from, to, top);
            assert!(summary.entries.is_empty());
            assert_eq!(summary.refusal, Some(error));
        }
    }

    #[test]
    fn valid_guild_with_no_matches_gets_an_empty_summary() {
        let cases = [case(2, 10, Action::Warn, 10)];
        let summary = scoped_moderator_summary(&cases, Some(1), 10, 20, 25);
        assert!(summary.entries.is_empty());
        assert_eq!(summary.refusal, None);
    }

    /// A missing or zero guild is refused even when cases of guild 0 exist and
    /// even when the window and the top are valid: the guild check comes first,
    /// the refusal is `invalid_id` and no entry is reported.
    #[test]
    fn a_missing_or_zero_guild_is_refused_even_with_matching_cases() {
        let cases = [
            case(0, 20, Action::Warn, 10),
            case(0, 30, Action::Kick, 11),
            case(1, 10, Action::Kick, 11),
        ];
        for guild in [None, Some(0)] {
            let summary = scoped_moderator_summary(&cases, guild, 10, 20, 25);
            assert!(
                summary.entries.is_empty(),
                "a refused guild must report no entry: {summary:?}"
            );
            assert_eq!(summary.refusal, Some(ToolError::InvalidId));
            assert_eq!(summary.refusal.unwrap().to_string(), "invalid_id");
        }
        // The guild check comes before the range and the top check.
        for guild in [None, Some(0)] {
            for (from, to, top) in [(20, 10, 0), (11, 10, 26)] {
                let summary = scoped_moderator_summary(&cases, guild, from, to, top);
                assert!(summary.entries.is_empty());
                assert_eq!(summary.refusal, Some(ToolError::InvalidId));
            }
        }
        // The same cases with the valid guild 1 are summarized, not refused.
        let summary = scoped_moderator_summary(&cases, Some(1), 10, 20, 25);
        assert_eq!(summary.refusal, None);
        let counts: Vec<_> = summary
            .entries
            .iter()
            .map(|e| (e.moderator, e.total))
            .collect();
        assert_eq!(counts, [(10, 1)]);
    }

    /// The guild of the selected scope decides which cases are counted: a case
    /// of another guild never changes the summary, not even when it is the
    /// busier moderator.
    #[test]
    fn the_selected_guild_alone_decides_the_counts() {
        let selected = [case(1, 20, Action::Warn, 10)];
        let mixed = [
            case(2, 20, Action::Warn, 10),
            case(3, 30, Action::Kick, 10),
            case(4, 40, Action::Ban, 10),
            selected[0].clone(),
        ];
        let expected = moderator_summary(&selected, 10, 20, 25);
        let summary = scoped_moderator_summary(&mixed, Some(1), 10, 20, 25);
        assert_eq!(summary, expected);
        let counts: Vec<_> = summary
            .entries
            .iter()
            .map(|e| (e.moderator, e.total))
            .collect();
        assert_eq!(counts, [(20, 1)]);
    }
}
