//! Coverage bridge: counts inventory (physical sources) to policy `StoreFacts`.
//!
//! Pure, no I/O. A store gets facts only when every source behind it was counted
//! from the right database; anything else leaves it out, so the planners report
//! `facts_missing`. Missing never means zero. Debug shows codes only, no counts.
//! Source -> policy store (each source feeds exactly one store; `row_count` is the
//! sum): activity_daily + voice_sessions -> activity; levels + xp_retention ->
//! levels; role_memory; moderation_cases; tickets (ticket DB only); ticket_archives;
//! safeword; starboard; voice_rooms + voice_room_deputies -> voice_rooms;
//! verification; audit_log_queue. `SOURCES` is that mapping.

use super::inventory::{Inventory, Status, Store as S};
use super::policy::{DataStore as D, StoreFacts, ALL_STORES};

#[rustfmt::skip]
const SOURCES: [(S, D); 14] = [
    (S::ActivityDaily, D::Activity), (S::VoiceSessions, D::Activity),
    (S::Levels, D::Levels), (S::XpRetention, D::Levels), (S::RoleMemory, D::RoleMemory),
    (S::ModerationCases, D::ModerationCases), (S::Tickets, D::Tickets),
    (S::TicketArchives, D::TicketArchives), (S::Safeword, D::Safeword),
    (S::Starboard, D::Starboard), (S::VoiceRooms, D::VoiceRooms),
    (S::VoiceRoomDeputies, D::VoiceRooms), (S::Verification, D::Verification),
    (S::AuditLogQueue, D::AuditLogQueue),
];

/// Stores the inventory doc lists with no subject rows (source `none`, no member
/// column), so `not_stored` reads as zero. Ticket archives (files) and starboard
/// (no author column yet) are unknown, never zero.
const NO_SUBJECT_ROWS: [D; 2] = [D::Verification, D::AuditLogQueue];

/// Caller-supplied hold, ban and case facts for one store (no database is read).
/// One per store, in `ALL_STORES` order, so none can be missing or duplicated.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HoldFacts {
    pub legal_hold: bool,
    pub ban_active: bool,
    pub ban_lifted_within_tail: bool,
    pub open_moderation_case: bool,
}

#[rustfmt::skip]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Counted, NoSubjectRows, StoreAbsent, Unreadable, TooLarge, SourceMissing,
    DuplicateSource, NotStoredUnknown, TicketDbMissing,
}

impl Outcome {
    #[rustfmt::skip]
    pub fn code(self) -> &'static str {
        match self {
            Self::Counted => "counted", Self::NoSubjectRows => "no_subject_rows",
            Self::StoreAbsent => "store_absent", Self::Unreadable => "unreadable",
            Self::TooLarge => "too_large", Self::SourceMissing => "source_missing",
            Self::DuplicateSource => "duplicate_source",
            Self::NotStoredUnknown => "not_stored_unknown",
            Self::TicketDbMissing => "ticket_db_missing",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coverage {
    pub facts: Vec<StoreFacts>,
    /// One `(store, outcome)` per policy store, in `ALL_STORES` order.
    pub report: Vec<(D, Outcome)>,
}

/// Sum of every source behind `store` in one inventory; any gap is an error.
fn sum_rows(inv: &Inventory, store: D) -> Result<u64, Outcome> {
    let mut total = 0u64;
    for (source, _) in SOURCES.iter().filter(|s| s.1 == store) {
        let mut found = inv.entries.iter().filter(|e| e.store == *source);
        let status = match (found.next(), found.next()) {
            (None, _) => return Err(Outcome::SourceMissing),
            (Some(_), Some(_)) => return Err(Outcome::DuplicateSource),
            (Some(entry), None) => entry.status,
        };
        let rows = match status {
            Status::Count(rows) => rows,
            Status::NotStored if NO_SUBJECT_ROWS.contains(&store) => 0,
            Status::NotStored => return Err(Outcome::NotStoredUnknown),
            Status::StoreAbsent => return Err(Outcome::StoreAbsent),
            Status::Unreadable => return Err(Outcome::Unreadable),
            Status::TooLarge => return Err(Outcome::TooLarge),
        };
        total = total.checked_add(rows).ok_or(Outcome::TooLarge)?;
    }
    Ok(total)
}

/// `facts` goes to `plan_export` / `plan_erasure`.
pub fn coverage(main: &Inventory, tickets: Option<&Inventory>, hold: &[HoldFacts; 11]) -> Coverage {
    let (mut facts, mut report) = (Vec::new(), Vec::new());
    for (store, h) in ALL_STORES.into_iter().zip(hold) {
        // Tickets come only from the ticket DB; everything else only from the main DB.
        let rows = match (store, tickets) {
            (D::Tickets, None) => Err(Outcome::TicketDbMissing),
            (D::Tickets, Some(inv)) => sum_rows(inv, store),
            _ => sum_rows(main, store),
        };
        let outcome = match rows {
            Ok(rows) => {
                facts.push(StoreFacts {
                    legal_hold: h.legal_hold,
                    ban_active: h.ban_active,
                    ban_lifted_within_tail: h.ban_lifted_within_tail,
                    open_moderation_case: h.open_moderation_case,
                    ..StoreFacts::plain(store, rows)
                });
                match NO_SUBJECT_ROWS.contains(&store) {
                    true => Outcome::NoSubjectRows,
                    false => Outcome::Counted,
                }
            }
            Err(outcome) => outcome,
        };
        report.push((store, outcome));
    }
    Coverage { facts, report }
}

#[cfg(test)]
mod tests {
    use super::super::inventory::{inventory, Entry};
    use super::super::policy::*;
    use super::*;
    const N: u64 = 424_242_424; // sentinel: must never show in Debug
    const fn kept(reason: RetainReason) -> Step {
        Step::Retain { reason }
    }
    // (source, rows, policy store); every other source is not_stored.
    #[rustfmt::skip]
    const COUNTED: [(S, u64, D); 10] = [
        (S::ActivityDaily, 3, D::Activity), (S::VoiceSessions, 4, D::Activity),
        (S::Levels, 5, D::Levels), (S::XpRetention, 6, D::Levels),
        (S::RoleMemory, 2, D::RoleMemory), (S::ModerationCases, 8, D::ModerationCases),
        (S::Safeword, 9, D::Safeword), (S::VoiceRooms, 10, D::VoiceRooms),
        (S::VoiceRoomDeputies, 20, D::VoiceRooms), (S::Tickets, 13, D::Tickets),
    ];

    #[rustfmt::skip]
    fn all(f: impl Fn(S) -> Status) -> Inventory {
        let entry = |s: &(S, D)| Entry { store: s.0, status: f(s.0) };
        Inventory { entries: SOURCES.iter().map(entry).collect() }
    }

    // Main DB: its tickets entry is a wrong-database sentinel. Ticket DB: only tickets.
    fn main_inv() -> Inventory {
        all(|s| match COUNTED.iter().find(|c| c.0 == s) {
            Some(_) if s == S::Tickets => Status::Count(N),
            Some(c) => Status::Count(c.1),
            None => Status::NotStored,
        })
    }

    fn tix_inv() -> Inventory {
        all(|s| match s {
            S::Tickets => Status::Count(13),
            _ => Status::StoreAbsent,
        })
    }

    fn set(inv: &mut Inventory, src: S, status: Status) {
        let e = inv.entries.iter_mut().find(|e| e.store == src).unwrap();
        e.status = status;
    }

    fn live() -> DsrSettings {
        DsrSettings::from_lookup(|k| (k == KEY_MODE).then(|| "live".into())).unwrap()
    }

    fn run(main: &Inventory, tix: &Inventory) -> Coverage {
        coverage(main, Some(tix), &[HoldFacts::default(); 11])
    }

    fn code(c: &Coverage, s: D) -> &'static str {
        c.report.iter().find(|r| r.0 == s).unwrap().1.code()
    }

    fn rows(c: &Coverage, s: D) -> Option<u64> {
        c.facts.iter().find(|f| f.store == s).map(|f| f.row_count)
    }

    fn step(c: &Coverage, s: D) -> Step {
        let plan = plan_erasure(1, RequestKind::Erasure, &c.facts, &live());
        plan.steps.iter().find(|x| x.0 == s).unwrap().1
    }

    /// The store has no facts, and the real planners both report facts_missing.
    fn omitted(c: &Coverage, s: D, why: &str) {
        let missing = kept(RetainReason::FactsMissing);
        assert_eq!((code(c, s), rows(c, s), step(c, s)), (why, None, missing));
        let export = plan_export(1, &c.facts, &live());
        let e = export.entries.iter().find(|e| e.store == s).unwrap();
        assert_eq!((e.status, e.include), (ExportStatus::FactsMissing, false));
    }

    #[test]
    fn all_good_feeds_a_correct_plan() {
        let c = run(&main_inv(), &tix_inv());
        let export = plan_export(1, &c.facts, &live());
        #[rustfmt::skip]
        let want = [
            (D::Activity, 7, Step::Delete), (D::Levels, 11, Step::Delete),
            (D::RoleMemory, 2, Step::Delete), (D::ModerationCases, 8, Step::Anonymize),
            (D::Tickets, 13, Step::Anonymize), (D::Safeword, 9, Step::Delete),
            (D::VoiceRooms, 30, Step::Delete), (D::Verification, 0, Step::Delete),
            (D::AuditLogQueue, 0, Step::Delete),
        ];
        assert_eq!((c.facts.len(), c.report.len()), (want.len(), 11));
        for (s, n, expect) in want {
            assert_eq!((rows(&c, s), step(&c, s)), (Some(n), expect));
            let e = export.entries.iter().find(|e| e.store == s).unwrap();
            assert_eq!((e.rows, e.include), (n, true));
            assert_eq!(e.status, ExportStatus::Complete);
        }
        assert_eq!(code(&c, D::Verification), "no_subject_rows");
        omitted(&c, D::Starboard, "not_stored_unknown");
        omitted(&c, D::TicketArchives, "not_stored_unknown");
    }

    #[test]
    fn each_failure_status_on_each_source_omits_only_its_store() {
        for (src, _, store) in COUNTED {
            for status in [Status::StoreAbsent, Status::Unreadable, Status::TooLarge] {
                let (mut main, mut tix) = (main_inv(), tix_inv());
                set(&mut main, src, status); // the wrong DB's copy is ignored
                set(&mut tix, src, status);
                let c = run(&main, &tix);
                omitted(&c, store, status.code());
                assert_eq!(c.facts.len(), 8, "{src:?}");
            }
        }
    }

    #[test]
    fn wrong_database_never_counts_and_zero_stays_listed() {
        let c = coverage(&main_inv(), None, &[HoldFacts::default(); 11]);
        omitted(&c, D::Tickets, "ticket_db_missing");
        let mut tix = tix_inv();
        set(&mut tix, S::ActivityDaily, Status::Count(500)); // wrong DB: ignored
        let c = run(&main_inv(), &tix);
        let (activity, tickets) = (rows(&c, D::Activity), rows(&c, D::Tickets));
        assert_eq!((activity, tickets), (Some(7), Some(13)));
        let zero = all(|_| Status::Count(0));
        let c = run(&zero, &zero);
        assert_eq!(rows(&c, D::Activity), Some(0));
        assert_eq!(code(&c, D::Activity), "counted");
    }

    #[test]
    fn gaps_in_the_entries_omit_the_store() {
        let tix = tix_inv();
        let mut main = main_inv();
        main.entries.retain(|e| e.store != S::VoiceSessions);
        omitted(&run(&main, &tix), D::Activity, "source_missing");
        let mut main = main_inv();
        #[rustfmt::skip]
        let dup = Entry { store: S::Safeword, status: Status::Count(0) };
        main.entries.push(dup);
        omitted(&run(&main, &tix), D::Safeword, "duplicate_source");
        let mut main = main_inv();
        set(&mut main, S::ActivityDaily, Status::NotStored); // a real table is never "not stored"
        omitted(&run(&main, &tix), D::Activity, "not_stored_unknown");
        let nothing = run(&main_inv(), &all(|_| Status::NotStored));
        omitted(&nothing, D::Tickets, "not_stored_unknown");
    }

    #[test]
    fn hold_facts_reach_the_planner() {
        let mut holds = [HoldFacts::default(); 11];
        holds[4].legal_hold = true; // ALL_STORES[4] is tickets
        let c = coverage(&main_inv(), Some(&tix_inv()), &holds);
        assert_eq!(step(&c, D::Tickets), kept(RetainReason::LegalHold));
    }

    #[test]
    fn debug_output_has_no_counts() {
        let all_n = all(|_| Status::Count(N));
        let c = run(&all_n, &all_n);
        let plan = plan_erasure(N, RequestKind::Erasure, &c.facts, &live());
        let export = plan_export(N, &c.facts, &live());
        let text = format!("{c:?}{plan:?}{export:?}{:?}", c.facts);
        assert!(!text.contains(&N.to_string()) && !text.contains(&(2 * N).to_string()));
        assert!(text.contains("activity"));
    }

    #[test]
    fn real_inventory_without_tables_never_reads_as_zero() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let inv = inventory(&conn, 1, 2);
        let got: Vec<S> = inv.entries.iter().map(|e| e.store).collect();
        assert_eq!(got, SOURCES.map(|s| s.0));
        let c = run(&inv, &inv);
        assert_eq!(c.facts.len(), 2, "only the stores with no subject rows");
        omitted(&c, D::Levels, "store_absent");
    }
}
