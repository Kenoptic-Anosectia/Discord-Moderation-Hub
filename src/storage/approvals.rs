//! Pure migration approval policy.

use super::{ProbeReport, ProbeStatus};

const MAX_INPUT_BYTES: usize = 1024;
const MAX_TOKENS: usize = 32;
const MAX_FEATURE_LEN: usize = 32;
const MAX_VERSION: u32 = 9999;
const DESTRUCTIVE_MARKER: &str = "destructive";

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Approval<'a> {
    feature: &'a str,
    from: u32,
    to: u32,
    destructive: bool,
}

impl Approval<'_> {
    /// Read-only view of one parsed token, for an owned copy elsewhere.
    /// Nothing here lets a caller build an `Approval`: only the parser can.
    pub(crate) fn feature(&self) -> &str {
        self.feature
    }

    pub(crate) fn source_version(&self) -> u32 {
        self.from
    }

    pub(crate) fn target_version(&self) -> u32 {
        self.to
    }

    pub(crate) fn destructive(&self) -> bool {
        self.destructive
    }
}

/// Fieldless so neither `Display` nor `Debug` can carry the input.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(crate) enum ApprovalError {
    TooLong,
    TooMany,
    Malformed,
    BadFeature,
    BadVersion,
    Duplicate,
}

impl ApprovalError {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::TooLong => "too_long",
            Self::TooMany => "too_many",
            Self::Malformed => "malformed",
            Self::BadFeature => "bad_feature",
            Self::BadVersion => "bad_version",
            Self::Duplicate => "duplicate",
        }
    }

    pub(crate) fn operator_code(self) -> &'static str {
        "migration_approvals_invalid"
    }
}

impl std::fmt::Display for ApprovalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for ApprovalError {}

fn ascii_whitespace(c: char) -> bool {
    matches!(c, ' ' | '\t'..='\r')
}

/// Parse the entire setting or return one input-free error. Never return a partial list.
pub(crate) fn parse_approvals(input: &str) -> Result<Vec<Approval<'_>>, ApprovalError> {
    if input.len() > MAX_INPUT_BYTES {
        return Err(ApprovalError::TooLong);
    }
    if input.trim_matches(ascii_whitespace).is_empty() {
        return Ok(Vec::new());
    }
    let tokens = input.split(',');
    if tokens.clone().count() > MAX_TOKENS {
        return Err(ApprovalError::TooMany);
    }
    let mut approvals: Vec<Approval<'_>> = Vec::new();
    for raw in tokens {
        let approval = parse_token(raw.trim_matches(ascii_whitespace))?;
        if approvals.iter().any(|a| a.feature == approval.feature) {
            return Err(ApprovalError::Duplicate);
        }
        approvals.push(approval);
    }
    Ok(approvals)
}

fn parse_token(token: &str) -> Result<Approval<'_>, ApprovalError> {
    use ApprovalError::{BadFeature, BadVersion, Malformed};
    if !token.is_ascii() || token.contains(ascii_whitespace) {
        return Err(Malformed);
    }
    let (transition, destructive) = match token.split_once('!') {
        None => (token, false),
        Some((prefix, DESTRUCTIVE_MARKER)) => (prefix, true),
        Some(_) => return Err(Malformed),
    };
    let (feature, versions) = transition.split_once('@').ok_or(Malformed)?;
    let (from, to) = versions.split_once('>').ok_or(Malformed)?;
    if feature.is_empty()
        || from.is_empty()
        || to.is_empty()
        || versions.contains('@')
        || to.contains('>')
    {
        return Err(Malformed);
    }
    if !valid_feature(feature) {
        return Err(BadFeature);
    }
    let from = parse_version(from)?;
    let to = parse_version(to)?;
    if !valid_transition(from, to) {
        return Err(BadVersion);
    }
    Ok(Approval {
        feature,
        from,
        to,
        destructive,
    })
}

fn valid_feature(feature: &str) -> bool {
    feature.len() <= MAX_FEATURE_LEN
        && feature
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase())
        && feature
            .bytes()
            .skip(1)
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn parse_version(version: &str) -> Result<u32, ApprovalError> {
    if (version.len() > 1 && version.starts_with('0'))
        || !version.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(ApprovalError::BadVersion);
    }
    version.parse().map_err(|_| ApprovalError::BadVersion)
}

fn valid_transition(from: u32, to: u32) -> bool {
    from < to && to <= MAX_VERSION
}

pub(crate) fn backup_verified(input: Option<&str>) -> bool {
    input == Some("true")
}

/// A versioned pending transition whose suggestion can be parsed back.
#[derive(Clone, Copy)]
pub(crate) struct PendingStep {
    feature: &'static str,
    from: u32,
    to: u32,
    destructive: bool,
}

impl PendingStep {
    pub(crate) fn from_report(report: &ProbeReport) -> Option<Self> {
        if !needs_migration(report.status) {
            return None;
        }
        let from = report.from.unwrap_or(0);
        let to = report.to?;
        if !valid_feature(report.feature) || !valid_transition(from, to) {
            return None;
        }
        Some(Self {
            feature: report.feature,
            from,
            to,
            destructive: report.destructive,
        })
    }
}

fn needs_migration(status: ProbeStatus) -> bool {
    matches!(status, ProbeStatus::Absent | ProbeStatus::Pending)
}

pub(crate) fn suggest_token(step: PendingStep) -> String {
    let PendingStep {
        feature,
        from,
        to,
        destructive,
    } = step;
    let mut token = format!("{feature}@{from}>{to}");
    if destructive {
        token.push('!');
        token.push_str(DESTRUCTIVE_MARKER);
    }
    token
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    Approved,
    NotApproved(NonApproval),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NonApproval {
    NoMatchingToken,
    DestructiveUnmarked,
    DestructiveMismatch,
    BackupMissing,
}

impl NonApproval {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::NoMatchingToken => "migration_not_approved",
            Self::DestructiveUnmarked => "migration_destructive_unmarked",
            Self::DestructiveMismatch => "migration_destructive_mismatch",
            Self::BackupMissing => "migration_backup_missing",
        }
    }
}

/// Evaluate one probe row. `None` preserves a Current or Refused probe outcome;
/// a pending unversioned layout has no expressible token and is not approved.
pub(crate) fn decide(
    report: &ProbeReport,
    approvals: &[Approval<'_>],
    has_backup: bool,
) -> Option<Decision> {
    use Decision::{Approved, NotApproved};
    use NonApproval::{BackupMissing, DestructiveMismatch, DestructiveUnmarked, NoMatchingToken};
    if !needs_migration(report.status) {
        return None;
    }
    let Some(step) = PendingStep::from_report(report) else {
        return Some(NotApproved(NoMatchingToken));
    };
    let Some(token) = approvals
        .iter()
        .find(|a| a.feature == step.feature && a.from == step.from && a.to == step.to)
    else {
        return Some(NotApproved(NoMatchingToken));
    };
    Some(match (step.destructive, token.destructive) {
        (true, false) => NotApproved(DestructiveUnmarked),
        (false, true) => NotApproved(DestructiveMismatch),
        _ if (step.from >= 1 || step.destructive) && !has_backup => NotApproved(BackupMissing),
        _ => Approved,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{MigrationFamily, ProbeRefusal, MIGRATION_INVENTORY};
    use ApprovalError::*;
    use Decision::{Approved, NotApproved};

    fn approval(feature: &str, from: u32, to: u32, destructive: bool) -> Approval<'_> {
        Approval {
            feature,
            from,
            to,
            destructive,
        }
    }

    #[test]
    fn literal_approval_grammar() {
        let cases = [
            ("", Ok(vec![])),
            (" \t\r\n\x0b\x0c", Ok(vec![])),
            ("a@0>1", Ok(vec![approval("a", 0, 1, false)])),
            ("z_09@1>2", Ok(vec![approval("z_09", 1, 2, false)])),
            (
                "ticket_schema@1>2!destructive",
                Ok(vec![approval("ticket_schema", 1, 2, true)]),
            ),
            ("a@9998>9999", Ok(vec![approval("a", 9998, 9999, false)])),
            ("a@0>9999", Ok(vec![approval("a", 0, 9999, false)])),
            (
                "abcdefghijklmnopqrstuvwxyz12345@0>1",
                Ok(vec![approval(
                    "abcdefghijklmnopqrstuvwxyz12345",
                    0,
                    1,
                    false,
                )]),
            ),
            (
                "abcdefghijklmnopqrstuvwxyz123456@0>1",
                Ok(vec![approval(
                    "abcdefghijklmnopqrstuvwxyz123456",
                    0,
                    1,
                    false,
                )]),
            ),
            (
                " \x0ba@0>1\x0c \r,\t\nb_2@2>3!destructive\n",
                Ok(vec![
                    approval("a", 0, 1, false),
                    approval("b_2", 2, 3, true),
                ]),
            ),
            (
                "a@0>1,b@0>1",
                Ok(vec![approval("a", 0, 1, false), approval("b", 0, 1, false)]),
            ),
            (
                "a@2>3,z@0>1",
                Ok(vec![approval("a", 2, 3, false), approval("z", 0, 1, false)]),
            ),
            ("a@0>1!destructive", Ok(vec![approval("a", 0, 1, true)])),
            ("a@0>1\x0b", Ok(vec![approval("a", 0, 1, false)])),
            ("a@1>0", Err(BadVersion)),
            ("a@0>0", Err(BadVersion)),
            ("a@7>7", Err(BadVersion)),
            ("a@9>8", Err(BadVersion)),
            ("a@9999>10000", Err(BadVersion)),
            ("a@10000>10001", Err(BadVersion)),
            ("a@0>10000", Err(BadVersion)),
            ("a@00>1", Err(BadVersion)),
            ("a@01>2", Err(BadVersion)),
            ("a@0>01", Err(BadVersion)),
            ("a@0>00", Err(BadVersion)),
            ("a@+0>1", Err(BadVersion)),
            ("a@-1>1", Err(BadVersion)),
            ("a@0>+1", Err(BadVersion)),
            ("a@0>-1", Err(BadVersion)),
            ("a@0>4294967296", Err(BadVersion)),
            ("a@0>1_2", Err(BadVersion)),
            ("a@0>2e1", Err(BadVersion)),
            ("a@x>1", Err(BadVersion)),
            ("a@0>one", Err(BadVersion)),
            ("a@1.0>2", Err(BadVersion)),
            ("A@0>1", Err(BadFeature)),
            ("aZ@0>1", Err(BadFeature)),
            ("1a@0>1", Err(BadFeature)),
            ("_a@0>1", Err(BadFeature)),
            ("a-b@0>1", Err(BadFeature)),
            ("a.b@0>1", Err(BadFeature)),
            ("a/b@0>1", Err(BadFeature)),
            ("abcdefghijklmnopqrstuvwxyz1234567@0>1", Err(BadFeature)),
            ("a@0>1,a@0>1", Err(Duplicate)),
            ("a@0>1,a@0>2", Err(Duplicate)),
            ("a@0>1,a@1>2!destructive", Err(Duplicate)),
            ("a@0>1,b@0>1,a@0>1", Err(Duplicate)),
            (",", Err(Malformed)),
            (",a@0>1", Err(Malformed)),
            ("a@0>1,", Err(Malformed)),
            ("a@0>1,,b@0>1", Err(Malformed)),
            ("a@0>1, \t ,b@0>1", Err(Malformed)),
            ("a@0>1,bad", Err(Malformed)),
            ("a0>1", Err(Malformed)),
            ("a@1", Err(Malformed)),
            ("a@@0>1", Err(Malformed)),
            ("a@0>>1", Err(Malformed)),
            ("a@0>1>2", Err(Malformed)),
            ("@0>1", Err(Malformed)),
            ("a@", Err(Malformed)),
            ("a@>1", Err(Malformed)),
            ("a@0>", Err(Malformed)),
            ("a@0>!destructive", Err(Malformed)),
            ("a @0>1", Err(Malformed)),
            ("a@ 0>1", Err(Malformed)),
            ("a@0\t>1", Err(Malformed)),
            ("a@0>\n1", Err(Malformed)),
            ("a@0>1 !destructive", Err(Malformed)),
            ("a@0>1!", Err(Malformed)),
            ("a@0>1!Destructive", Err(Malformed)),
            ("a@0>1!DESTRUCTIVE", Err(Malformed)),
            ("a@0>1!destructivE", Err(Malformed)),
            ("a@0>1!destru", Err(Malformed)),
            ("a@0>1!destructivex", Err(Malformed)),
            ("a@0>1!destructive!destructive", Err(Malformed)),
            ("a@0>1!!destructive", Err(Malformed)),
            ("a@０>1", Err(Malformed)),
            ("a@0>１", Err(Malformed)),
            ("а@0>1", Err(Malformed)),
            ("a＠0>1", Err(Malformed)),
            ("a@0＞1", Err(Malformed)),
            ("a@0>1！destructive", Err(Malformed)),
            ("a@0>1\u{a0}", Err(Malformed)),
            ("\u{2003}", Err(Malformed)),
        ];
        for (input, expected) in cases {
            assert_eq!(parse_approvals(input), expected, "{input:?}");
        }
    }

    #[test]
    fn byte_and_token_caps() {
        const FULL: &str = concat!(
            "a0@0>1,a1@0>1,a2@0>1,a3@0>1,a4@0>1,a5@0>1,a6@0>1,a7@0>1,",
            "a8@0>1,a9@0>1,b0@0>1,b1@0>1,b2@0>1,b3@0>1,b4@0>1,b5@0>1,",
            "b6@0>1,b7@0>1,b8@0>1,b9@0>1,c0@0>1,c1@0>1,c2@0>1,c3@0>1,",
            "c4@0>1,c5@0>1,c6@0>1,c7@0>1,c8@0>1,c9@0>1,d0@0>1,d1@0>1"
        );
        let expected: Vec<_> = [
            "a0", "a1", "a2", "a3", "a4", "a5", "a6", "a7", "a8", "a9", "b0", "b1", "b2", "b3",
            "b4", "b5", "b6", "b7", "b8", "b9", "c0", "c1", "c2", "c3", "c4", "c5", "c6", "c7",
            "c8", "c9", "d0", "d1",
        ]
        .into_iter()
        .map(|f| approval(f, 0, 1, false))
        .collect();
        assert_eq!(parse_approvals(FULL), Ok(expected));
        assert_eq!(parse_approvals(&format!("{FULL},d2@0>1")), Err(TooMany));
        assert_eq!(parse_approvals(&format!("{FULL},")), Err(TooMany));
        assert_eq!(
            parse_approvals(&format!("{:1024}", "a@0>1")),
            Ok(vec![approval("a", 0, 1, false)])
        );
        assert_eq!(parse_approvals(&format!("{:1025}", "a@0>1")), Err(TooLong));
        assert_eq!(parse_approvals(&" ".repeat(1024)), Ok(vec![]));
        assert_eq!(parse_approvals(&" ".repeat(1025)), Err(TooLong));
        assert_eq!(parse_approvals(&"é".repeat(512)), Err(Malformed));
        assert_eq!(
            parse_approvals(&format!("{}a", "é".repeat(512))),
            Err(TooLong)
        );
    }

    #[test]
    fn backup_attestation_has_no_coercion_or_trimming() {
        for (input, expected) in [
            (None, false),
            (Some(""), false),
            (Some("true"), true),
            (Some("True"), false),
            (Some("TRUE"), false),
            (Some("false"), false),
            (Some("1"), false),
            (Some("yes"), false),
            (Some(" true"), false),
            (Some("true\n"), false),
            (Some("true\0"), false),
            (Some("tru"), false),
            (Some("truе"), false),
        ] {
            assert_eq!(backup_verified(input), expected, "{input:?}");
        }
    }

    fn report(
        status: ProbeStatus,
        from: Option<u32>,
        to: Option<u32>,
        destructive: bool,
    ) -> ProbeReport {
        ProbeReport {
            family: MigrationFamily::Core,
            feature: "bump",
            status,
            from,
            to,
            destructive,
        }
    }

    #[test]
    fn decision_codes_and_precedence() {
        let cases = [
            (0, false, "", false, Some("migration_not_approved")),
            (0, false, "jobs@0>2", true, Some("migration_not_approved")),
            (
                0,
                false,
                "bump_extra@0>2",
                true,
                Some("migration_not_approved"),
            ),
            (0, false, "bump@1>2", true, Some("migration_not_approved")),
            (0, false, "bump@0>1", true, Some("migration_not_approved")),
            (0, false, "bump@0>3", true, Some("migration_not_approved")),
            (
                1,
                true,
                "bump@0>2!destructive",
                true,
                Some("migration_not_approved"),
            ),
            (1, true, "bump@1>3", false, Some("migration_not_approved")),
            (0, false, "bump@0>2", false, None),
            (0, false, "bump@0>2", true, None),
            (0, false, "jobs@0>1,bump@0>2", false, None),
            (
                1,
                false,
                "bump@1>2",
                false,
                Some("migration_backup_missing"),
            ),
            (1, false, "bump@1>2", true, None),
            (
                0,
                true,
                "bump@0>2!destructive",
                false,
                Some("migration_backup_missing"),
            ),
            (0, true, "bump@0>2!destructive", true, None),
            (
                1,
                true,
                "bump@1>2!destructive",
                false,
                Some("migration_backup_missing"),
            ),
            (1, true, "bump@1>2!destructive", true, None),
            (
                0,
                true,
                "bump@0>2",
                false,
                Some("migration_destructive_unmarked"),
            ),
            (
                1,
                true,
                "bump@1>2",
                false,
                Some("migration_destructive_unmarked"),
            ),
            (
                1,
                true,
                "bump@1>2",
                true,
                Some("migration_destructive_unmarked"),
            ),
            (
                0,
                false,
                "bump@0>2!destructive",
                true,
                Some("migration_destructive_mismatch"),
            ),
            (
                1,
                false,
                "bump@1>2!destructive",
                false,
                Some("migration_destructive_mismatch"),
            ),
        ];
        let later_update = [
            (
                2,
                false,
                "bump@2>3",
                false,
                Some("migration_backup_missing"),
            ),
            (2, false, "bump@2>3", true, None),
        ];
        let cases = cases
            .into_iter()
            .map(|case| (2, case))
            .chain(later_update.into_iter().map(|case| (3, case)));
        for (to, (from, destructive, input, backed_up, denied_code)) in cases {
            let probe = report(ProbeStatus::Pending, Some(from), Some(to), destructive);
            let approvals = parse_approvals(input).unwrap();
            let decision = decide(&probe, &approvals, backed_up).unwrap();
            match denied_code {
                None => assert_eq!(decision, Approved, "{input:?}"),
                Some(expected) => {
                    let NotApproved(reason) = decision else {
                        panic!(
                            "{input:?}, backup={backed_up}: expected {expected}, got {decision:?}"
                        )
                    };
                    assert_eq!(reason.code(), expected);
                }
            }
        }
    }

    #[test]
    fn only_pending_or_absent_reports_can_be_considered() {
        let approvals = parse_approvals("bump@0>2").unwrap();
        for status in [ProbeStatus::Absent, ProbeStatus::Pending] {
            let probe = report(status, None, Some(2), false);
            assert_eq!(decide(&probe, &approvals, false), Some(Approved));
            let probe = report(status, None, None, false);
            assert!(matches!(
                decide(&probe, &approvals, true),
                Some(NotApproved(_))
            ));
            assert!(PendingStep::from_report(&probe).is_none());
        }

        let current = report(ProbeStatus::Current, Some(2), Some(2), false);
        assert_eq!(decide(&current, &approvals, true), None); // Stale first-creation token.
        let matching_fields = report(ProbeStatus::Current, None, Some(2), false);
        assert_eq!(decide(&matching_fields, &approvals, true), None);
        assert!(PendingStep::from_report(&matching_fields).is_none());

        for reason in [
            ProbeRefusal::Unreadable,
            ProbeRefusal::CorruptStore,
            ProbeRefusal::UnversionedSchema,
            ProbeRefusal::UnknownLayout,
            ProbeRefusal::CorruptVersion,
            ProbeRefusal::NewerVersion,
            ProbeRefusal::AmbiguousWal,
            ProbeRefusal::Busy,
            ProbeRefusal::ChangedDuringProbe,
        ] {
            // Deliberately matching the token: metadata cannot override a refusal status.
            let probe = report(ProbeStatus::Refused(reason), None, Some(2), false);
            assert_eq!(decide(&probe, &approvals, true), None, "{reason:?}");
            assert!(PendingStep::from_report(&probe).is_none(), "{reason:?}");
        }
    }

    #[test]
    fn suggestions_round_trip_for_all_inventory_transitions() {
        for entry in MIGRATION_INVENTORY {
            let Some(latest) = entry.latest else { continue };
            let latest = u32::try_from(latest).unwrap();
            let variants = [(ProbeStatus::Absent, None), (ProbeStatus::Pending, None)]
                .into_iter()
                .chain((0..latest).map(|from| (ProbeStatus::Pending, Some(from))));
            for (status, from) in variants {
                let from_version = from.unwrap_or(0);
                let destructive = entry.destructive && from_version > 0;
                let probe = ProbeReport {
                    family: entry.family,
                    feature: entry.feature,
                    status,
                    from,
                    to: Some(latest),
                    destructive,
                };
                let suggestion = suggest_token(PendingStep::from_report(&probe).unwrap());
                let suffix = if destructive { "!destructive" } else { "" };
                assert_eq!(
                    suggestion,
                    format!("{}@{from_version}>{latest}{suffix}", entry.feature)
                );
                let parsed = parse_approvals(&suggestion).unwrap();
                assert_eq!(
                    parsed,
                    [approval(entry.feature, from_version, latest, destructive)]
                );
                assert_eq!(decide(&probe, &parsed, true), Some(Approved));
            }
        }
    }

    #[test]
    fn invalid_versioned_reports_cannot_suggest_unusable_tokens() {
        let largest = report(ProbeStatus::Pending, Some(9998), Some(9999), false);
        assert!(PendingStep::from_report(&largest).is_some());
        for probe in [
            report(ProbeStatus::Pending, Some(9999), Some(10000), false),
            report(ProbeStatus::Pending, Some(2), Some(2), false),
            report(ProbeStatus::Pending, Some(3), Some(2), false),
            ProbeReport {
                feature: "Bad",
                ..largest
            },
        ] {
            assert!(PendingStep::from_report(&probe).is_none());
            assert!(matches!(decide(&probe, &[], true), Some(NotApproved(_))));
        }
    }

    fn safe_error_text(error: ApprovalError) {
        let (code, debug) = match error {
            TooLong => ("too_long", "TooLong"),
            TooMany => ("too_many", "TooMany"),
            Malformed => ("malformed", "Malformed"),
            BadFeature => ("bad_feature", "BadFeature"),
            BadVersion => ("bad_version", "BadVersion"),
            Duplicate => ("duplicate", "Duplicate"),
        };
        // Exact allowlist, not substring checks: random input can itself be a code fragment.
        assert_eq!(error.code(), code);
        assert_eq!(error.to_string(), code);
        assert_eq!(format!("{error:?}"), debug);
        assert_eq!(error.operator_code(), "migration_approvals_invalid");
    }

    #[test]
    fn every_error_format_is_input_free() {
        for (input, error) in [
            ("CANARY".repeat(200), TooLong),
            ("canary@0>1,".repeat(33), TooMany),
            ("canary@0>1!CANARY".to_owned(), Malformed),
            ("CANARY@0>1".to_owned(), BadFeature),
            ("canary@0>CANARY".to_owned(), BadVersion),
            ("canary@0>1,canary@1>2".to_owned(), Duplicate),
        ] {
            let result = parse_approvals(&input).unwrap_err();
            assert_eq!(result, error);
            safe_error_text(result);
        }
    }

    #[test]
    fn seeded_inputs_never_panic_leak_or_approve_without_exact_match() {
        fn next(seed: &mut u32) -> u32 {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 17;
            *seed ^= *seed << 5;
            *seed
        }
        let mut seed = 0x716a_bc37;
        let mut approved = 0;
        let mut rejected = 0;
        let mut split_utf8 = 0;
        for i in 0..24_000 {
            let from = next(&mut seed) % 9999;
            let to = from + 1;
            let destructive = next(&mut seed) & 1 != 0;
            let suffix = if destructive { "!destructive" } else { "" };
            let (input, feature) = match i % 4 {
                0 => (format!("bump@{from}>{to}{suffix}"), "bump"),
                1 => (format!("jobs@{from}>{to}{suffix}"), "bump"),
                2 => {
                    let text: String = (0..next(&mut seed) % 1100)
                        .map(|_| char::from_u32(next(&mut seed) % 0x110000).unwrap_or('\u{fffd}'))
                        .collect();
                    (text, "bump")
                }
                _ => {
                    let text = format!("é{}@{from}>{to}{suffix}🧪", next(&mut seed));
                    // Rust cannot pass invalid UTF-8 to &str. Slice bytes through
                    // the multibyte characters, then test their lossy string view.
                    let end = text.len() - 1 - (next(&mut seed) as usize % 3);
                    let bytes = &text.as_bytes()[1..end];
                    assert!(std::str::from_utf8(bytes).is_err());
                    split_utf8 += 1;
                    (String::from_utf8_lossy(bytes).into_owned(), "bump")
                }
            };
            match parse_approvals(&input) {
                Err(error) => {
                    safe_error_text(error);
                    rejected += 1;
                }
                Ok(parsed) => {
                    let probe = report(ProbeStatus::Pending, Some(from), Some(to), destructive);
                    if decide(&probe, &parsed, true) == Some(Approved) {
                        approved += 1;
                        let expected = format!("{feature}@{from}>{to}{suffix}");
                        assert!(input.split(',').any(|literal| literal.trim() == expected));
                        assert!(parsed.contains(&approval(feature, from, to, destructive)));
                    }
                }
            }
        }
        assert_eq!(approved, 6_000);
        assert!(rejected >= 6_000);
        assert_eq!(split_utf8, 6_000);
    }
}
