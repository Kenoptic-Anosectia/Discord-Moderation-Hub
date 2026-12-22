//! Read-only DSR counts for offline synthetic scenarios, never a runtime plan.

use std::collections::BTreeMap;
use std::fmt;

use crate::settings::Mode;

use super::policy::{
    self, Actor, DataStore, DsrSettings, Event, ExportStatus, Refusal, RequestKind, Step,
    StoreFacts, Tri,
};

const FIXTURE_SUBJECT: u64 = 1;

/// Describes opening a new synthetic request and a separate verification event.
pub struct PreviewRequest {
    pub kind: RequestKind,
    pub subject_is_bot: bool,
    pub requester: ActorFacts,
    pub verifier: ActorFacts,
}

/// Synthetic facts about the actor's relationship to the subject, not credentials.
#[derive(Clone, Copy)]
pub struct ActorFacts {
    pub is_subject: bool,
    pub is_owner: Tri,
}

/// Synthetic store counts and policy flags; no timestamps or row contents.
#[derive(Clone, Copy)]
pub struct PreviewStoreFacts {
    pub store: DataStore,
    pub row_count: u64,
    pub legal_hold: bool,
    pub ban_active: bool,
    pub ban_lifted_within_tail: bool,
    pub open_moderation_case: bool,
}

#[derive(Default, PartialEq, Eq)]
pub struct ExportCounts {
    /// Raw observed count in the policy plan, not a capped export size.
    pub observed_rows: u128,
    pub complete_stores: usize,
    pub truncated_stores: usize,
    pub facts_missing_stores: usize,
}

impl fmt::Debug for ExportCounts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExportCounts")
            .field("complete_stores", &self.complete_stores)
            .field("truncated_stores", &self.truncated_stores)
            .field("facts_missing_stores", &self.facts_missing_stores)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct RetentionCounts {
    pub delete_stores: usize,
    pub anonymize_stores: usize,
    pub retain_stores_by_reason: BTreeMap<&'static str, usize>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Preview {
    Off,
    Export(ExportCounts),
    Retention(RetentionCounts),
}

/// Off returns no counts. Shadow and live use the same projection; neither can apply it.
pub fn preview(
    request: PreviewRequest,
    facts: &[PreviewStoreFacts],
    settings: &DsrSettings,
) -> Result<Preview, Refusal> {
    if settings.mode == Mode::Off {
        return Ok(Preview::Off);
    }
    // The policy only checks actor-subject equality. These local placeholders
    // carry that relationship, not any real identity or timestamp.
    let actor = |facts: ActorFacts| Actor {
        id: if facts.is_subject { FIXTURE_SUBJECT } else { 2 },
        is_owner: facts.is_owner,
    };
    let opened = policy::open(
        0,
        FIXTURE_SUBJECT,
        request.subject_is_bot,
        actor(request.requester),
        request.kind,
        0,
    )?;
    let verified = policy::advance(&opened, Event::Verify(actor(request.verifier)), 0)?;
    let facts: Vec<_> = facts
        .iter()
        .map(|f| StoreFacts {
            store: f.store,
            legal_hold: f.legal_hold,
            ban_active: f.ban_active,
            ban_lifted_within_tail: f.ban_lifted_within_tail,
            open_moderation_case: f.open_moderation_case,
            row_count: f.row_count,
            last_event_at: None,
        })
        .collect();

    match verified.kind {
        RequestKind::Export => {
            let plan = policy::plan_export(verified.subject, &facts, settings);
            let mut counts = ExportCounts::default();
            for entry in plan.entries {
                counts.observed_rows += u128::from(entry.rows);
                match entry.status {
                    ExportStatus::Complete => counts.complete_stores += 1,
                    ExportStatus::Truncated => counts.truncated_stores += 1,
                    ExportStatus::FactsMissing => counts.facts_missing_stores += 1,
                }
            }
            Ok(Preview::Export(counts))
        }
        RequestKind::Erasure | RequestKind::OptOut | RequestKind::OptIn => {
            let plan = policy::plan_erasure(verified.subject, verified.kind, &facts, settings);
            let mut counts = RetentionCounts::default();
            for (_, step) in plan.steps {
                match step {
                    Step::Delete => counts.delete_stores += 1,
                    Step::Anonymize => counts.anonymize_stores += 1,
                    Step::Retain { reason } => {
                        *counts
                            .retain_stores_by_reason
                            .entry(reason.code())
                            .or_default() += 1;
                    }
                }
            }
            Ok(Preview::Retention(counts))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEMBER_SELF: ActorFacts = ActorFacts {
        is_subject: true,
        is_owner: Tri::No,
    };

    const MEMBER_OTHER: ActorFacts = ActorFacts {
        is_subject: false,
        is_owner: Tri::No,
    };
    const OWNER: ActorFacts = ActorFacts {
        is_subject: false,
        is_owner: Tri::Yes,
    };
    const UNKNOWN_OTHER: ActorFacts = ActorFacts {
        is_subject: false,
        is_owner: Tri::Unknown,
    };

    fn subject_export() -> PreviewRequest {
        PreviewRequest {
            kind: RequestKind::Export,
            subject_is_bot: false,
            requester: MEMBER_SELF,
            verifier: MEMBER_SELF,
        }
    }

    fn settings(mode: Mode) -> DsrSettings {
        DsrSettings {
            mode,
            ..DsrSettings::default()
        }
    }

    fn facts(store: DataStore, row_count: u64) -> PreviewStoreFacts {
        PreviewStoreFacts {
            store,
            row_count,
            legal_hold: false,
            ban_active: false,
            ban_lifted_within_tail: false,
            open_moderation_case: false,
        }
    }

    #[test]
    fn off_is_inert_even_for_an_unauthorized_submission() {
        let request = PreviewRequest {
            kind: RequestKind::Erasure,
            subject_is_bot: true,
            requester: MEMBER_SELF,
            verifier: MEMBER_SELF,
        };
        let facts = [facts(DataStore::Activity, u64::MAX)];
        assert_eq!(
            preview(request, &facts, &DsrSettings::default()),
            Ok(Preview::Off)
        );
    }

    #[test]
    fn denied_submission_keeps_policy_refusal_codes() {
        let facts = [facts(DataStore::Activity, u64::MAX)];
        for (kind, requester, subject_is_bot, reason, code) in [
            (
                RequestKind::Export,
                OWNER,
                true,
                Refusal::BotSubject,
                "bot_subject",
            ),
            (
                RequestKind::Export,
                MEMBER_OTHER,
                false,
                Refusal::NotAuthorized,
                "not_authorized",
            ),
            (
                RequestKind::Export,
                UNKNOWN_OTHER,
                false,
                Refusal::AuthUnknown,
                "auth_unknown",
            ),
            (
                RequestKind::Erasure,
                MEMBER_OTHER,
                false,
                Refusal::NotAuthorized,
                "not_authorized",
            ),
        ] {
            let request = PreviewRequest {
                kind,
                requester,
                subject_is_bot,
                ..subject_export()
            };
            let refusal = preview(request, &facts, &settings(Mode::Shadow)).unwrap_err();
            assert_eq!(refusal, reason);
            assert_eq!(refusal.code(), code);
        }
    }

    #[test]
    fn member_may_self_confirm_an_erasure_but_cannot_start_it() {
        let live = settings(Mode::Live);
        for (requester, verifier) in [(MEMBER_SELF, MEMBER_SELF), (OWNER, MEMBER_SELF)] {
            let request = PreviewRequest {
                kind: RequestKind::Erasure,
                requester,
                verifier,
                ..subject_export()
            };
            let got = preview(request, &[], &live);
            assert!(matches!(got, Ok(Preview::Retention(_))));
        }
        for (verifier, reason) in [
            (MEMBER_OTHER, Refusal::NotAuthorized),
            (UNKNOWN_OTHER, Refusal::AuthUnknown),
        ] {
            let request = PreviewRequest {
                kind: RequestKind::Erasure,
                requester: OWNER,
                verifier,
                ..subject_export()
            };
            assert_eq!(preview(request, &[], &settings(Mode::Live)), Err(reason));
        }
        let member = Actor {
            id: FIXTURE_SUBJECT,
            is_owner: Tri::No,
        };
        let owner = Actor {
            id: 2,
            is_owner: Tri::Yes,
        };
        let opened =
            policy::open(0, FIXTURE_SUBJECT, false, member, RequestKind::Erasure, 0).unwrap();
        let verified = policy::advance(&opened, Event::Verify(member), 0).unwrap();
        let deny = Err(Refusal::NotAuthorized);
        assert_eq!(policy::advance(&verified, Event::Start(member), 0), deny);
        let started = policy::advance(&verified, Event::Start(owner), 0).unwrap();
        assert_eq!(policy::advance(&started, Event::Complete(member), 0), deny);
    }

    #[test]
    fn shadow_export_counts_extreme_rows_and_drops_ambiguous_facts() {
        let facts = [
            facts(DataStore::Activity, u64::MAX),
            facts(DataStore::Levels, u64::MAX),
            facts(DataStore::Tickets, 100_000), // Exactly at the default cap.
            facts(DataStore::Safeword, 2),
            facts(DataStore::Safeword, 3),
        ];
        let report = preview(subject_export(), &facts, &settings(Mode::Shadow)).unwrap();
        assert_eq!(
            report,
            preview(subject_export(), &facts, &settings(Mode::Live)).unwrap()
        );
        let Preview::Export(counts) = &report else {
            panic!("expected export counts");
        };
        assert_eq!(counts.observed_rows, 2 * u128::from(u64::MAX) + 100_000);
        assert_eq!(counts.complete_stores, 1);
        assert_eq!(counts.truncated_stores, 2);
        assert_eq!(counts.facts_missing_stores, 8);
        assert!(!format!("{report:?}").contains(&counts.observed_rows.to_string()));
    }

    #[test]
    fn shadow_erasure_only_counts_store_outcomes_and_retention_reasons() {
        let facts = [
            facts(DataStore::Activity, u64::MAX),
            PreviewStoreFacts {
                legal_hold: true,
                ..facts(DataStore::Levels, 0)
            },
            facts(DataStore::RoleMemory, 5),
            facts(DataStore::RoleMemory, 6),
            PreviewStoreFacts {
                ban_active: true,
                open_moderation_case: true,
                ..facts(DataStore::ModerationCases, 5)
            },
            PreviewStoreFacts {
                open_moderation_case: true,
                ..facts(DataStore::Tickets, 5)
            },
            facts(DataStore::TicketArchives, u64::MAX),
        ];
        let request = PreviewRequest {
            kind: RequestKind::Erasure,
            requester: OWNER,
            verifier: OWNER,
            ..subject_export()
        };
        assert_eq!(
            preview(request, &facts, &settings(Mode::Shadow)),
            Ok(Preview::Retention(RetentionCounts {
                delete_stores: 1,
                anonymize_stores: 1,
                retain_stores_by_reason: BTreeMap::from([
                    ("ban_evidence", 1),
                    ("facts_missing", 6),
                    ("legal_hold", 1),
                    ("open_case", 1),
                ]),
            }))
        );
    }

    #[test]
    fn opt_out_scope_and_opt_in_follow_the_retention_plan() {
        let facts = [
            facts(DataStore::Activity, 1),
            facts(DataStore::Levels, 1),
            facts(DataStore::Tickets, 1),
        ];
        let settings = DsrSettings {
            opt_out_default_scope: policy::Scope::Levels,
            ..settings(Mode::Shadow)
        };
        for (kind, anonymize_stores, reason, reason_stores) in [
            (RequestKind::OptOut, 1, "out_of_scope", 2),
            (RequestKind::OptIn, 0, "not_erasure", 3),
        ] {
            let request = PreviewRequest {
                kind,
                ..subject_export()
            };
            assert_eq!(
                preview(request, &facts, &settings),
                Ok(Preview::Retention(RetentionCounts {
                    delete_stores: 0,
                    anonymize_stores,
                    retain_stores_by_reason: BTreeMap::from([
                        ("facts_missing", 8),
                        (reason, reason_stores),
                    ]),
                }))
            );
        }
    }

    /// A ban that was lifted inside the tail still keeps its evidence: the store
    /// is retained as `ban_evidence`, not anonymized. The flag reaches the policy
    /// unchanged, so dropping it on the way in must be visible here.
    #[test]
    fn a_ban_lifted_inside_the_tail_keeps_its_evidence() {
        let lifted = [
            PreviewStoreFacts {
                ban_lifted_within_tail: true,
                ..facts(DataStore::ModerationCases, 5)
            },
            PreviewStoreFacts {
                ban_lifted_within_tail: true,
                ..facts(DataStore::Tickets, 5)
            },
            PreviewStoreFacts {
                ban_lifted_within_tail: true,
                ..facts(DataStore::TicketArchives, 5)
            },
        ];
        let erasure = || PreviewRequest {
            kind: RequestKind::Erasure,
            requester: OWNER,
            verifier: OWNER,
            ..subject_export()
        };
        assert_eq!(
            preview(erasure(), &lifted, &settings(Mode::Shadow)),
            Ok(Preview::Retention(RetentionCounts {
                delete_stores: 0,
                anonymize_stores: 0,
                retain_stores_by_reason: BTreeMap::from([
                    ("ban_evidence", 3),
                    ("facts_missing", 8),
                ]),
            }))
        );
        // The same stores without the tail flag are anonymized instead.
        let plain = [
            facts(DataStore::ModerationCases, 5),
            facts(DataStore::Tickets, 5),
            facts(DataStore::TicketArchives, 5),
        ];
        assert_eq!(
            preview(erasure(), &plain, &settings(Mode::Shadow)),
            Ok(Preview::Retention(RetentionCounts {
                delete_stores: 0,
                anonymize_stores: 3,
                retain_stores_by_reason: BTreeMap::from([("facts_missing", 8)]),
            }))
        );
    }

    /// Every flag of the store facts reaches the policy unchanged: a legal hold
    /// retains, an open case retains, a bot subject is refused and the row count
    /// is what the export counts. Each flag is checked on its own.
    #[test]
    fn every_store_flag_reaches_the_policy_unchanged() {
        let erasure = || PreviewRequest {
            kind: RequestKind::Erasure,
            requester: OWNER,
            verifier: OWNER,
            ..subject_export()
        };
        // A legal hold outranks everything else on that store.
        let held = [PreviewStoreFacts {
            legal_hold: true,
            ban_active: true,
            open_moderation_case: true,
            ..facts(DataStore::ModerationCases, 5)
        }];
        assert_eq!(
            preview(erasure(), &held, &settings(Mode::Shadow)),
            Ok(Preview::Retention(RetentionCounts {
                delete_stores: 0,
                anonymize_stores: 0,
                retain_stores_by_reason: BTreeMap::from(
                    [("facts_missing", 10), ("legal_hold", 1),]
                ),
            }))
        );
        // An open case alone keeps the store.
        let open = [PreviewStoreFacts {
            open_moderation_case: true,
            ..facts(DataStore::ModerationCases, 5)
        }];
        assert_eq!(
            preview(erasure(), &open, &settings(Mode::Shadow)),
            Ok(Preview::Retention(RetentionCounts {
                delete_stores: 0,
                anonymize_stores: 0,
                retain_stores_by_reason: BTreeMap::from([("facts_missing", 10), ("open_case", 1),]),
            }))
        );
        // A bot subject is refused before any count is made.
        let bot = PreviewRequest {
            kind: RequestKind::Erasure,
            subject_is_bot: true,
            requester: OWNER,
            verifier: OWNER,
        };
        assert_eq!(
            preview(
                bot,
                &[facts(DataStore::Activity, 5)],
                &settings(Mode::Shadow)
            ),
            Err(Refusal::BotSubject)
        );
        // The row count is what the export observes.
        let export = preview(
            subject_export(),
            &[facts(DataStore::Activity, 12_345)],
            &settings(Mode::Shadow),
        )
        .unwrap();
        let Preview::Export(counts) = &export else {
            panic!("expected export counts");
        };
        assert_eq!(counts.observed_rows, 12_345);
        assert_eq!(counts.complete_stores, 1);
    }
}
