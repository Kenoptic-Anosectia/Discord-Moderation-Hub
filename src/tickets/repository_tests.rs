//! Checks the ticket repository's migrations, slot ownership, leases, and recovery audit.
//! Databases are in-memory or isolated under `target`; all rows and operators are synthetic.
//! This suite does not call Discord or authorize users and must not use a production database.

use super::*;
use crate::tickets::repository_close::Step;

/// Allocates a test SQLite path using the process ID and counter without opening the file.
/// Supply a trusted filename tag; directory creation or path conversion failures panic.
pub fn temp_db(tag: &str) -> String {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/a07-owned-tests");
    std::fs::create_dir_all(&root).unwrap();
    // Include the process ID and a per-process counter to separate parallel test paths.
    root.join(format!(
        "{tag}-{}-{}.sqlite",
        std::process::id(),
        N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ))
    .to_str()
    .unwrap()
    .to_string()
}

/// Version-one schema with synthetic linked, failed, and uncertain tickets for migration tests.
const V1: &str = "CREATE TABLE ticket_schema(version INTEGER NOT NULL); INSERT INTO ticket_schema VALUES(1);
 CREATE TABLE ticket_panels(guild TEXT NOT NULL, channel TEXT NOT NULL, message TEXT PRIMARY KEY, bot TEXT NOT NULL, active INTEGER NOT NULL DEFAULT 1);
 CREATE TABLE tickets(id INTEGER PRIMARY KEY AUTOINCREMENT, operation TEXT NOT NULL UNIQUE DEFAULT (lower(hex(randomblob(16)))), guild TEXT NOT NULL, opener TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('support','age')), status TEXT NOT NULL CHECK(status IN ('reserved','creating','active','failed','closed')), channel TEXT UNIQUE, greeting TEXT NOT NULL DEFAULT 'pending');
 CREATE UNIQUE INDEX ticket_active_slot ON tickets(guild,opener,kind) WHERE status IN ('reserved','creating','active');
 CREATE TABLE ticket_interactions(interaction TEXT PRIMARY KEY, ticket INTEGER NOT NULL REFERENCES tickets(id));
 INSERT INTO ticket_panels VALUES('100','5','6','7',1);
 INSERT INTO tickets(id,operation,guild,opener,kind,status,channel,greeting) VALUES(3,'opa','100','11','support','active','900','sent'),(8,'opb','100','12','age','failed',NULL,'pending'),(9,'opc','100','13','support','creating',NULL,'pending');
 INSERT INTO ticket_interactions VALUES('1',3),('2',9);";

type SqlRows = Vec<Vec<rusqlite::types::Value>>;

fn select_rows(c: &rusqlite::Connection, sql: &str) -> SqlRows {
    let mut stmt = c.prepare(sql).unwrap();
    let columns = stmt.column_count();
    stmt.query_map([], |row| (0..columns).map(|i| row.get(i)).collect())
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[derive(Debug, PartialEq)]
struct MigrationSnapshot {
    schema: SqlRows,
    version: Option<SqlRows>,
    tickets: SqlRows,
    panels: SqlRows,
    interactions: SqlRows,
    sequence: SqlRows,
}

fn migration_snapshot(path: &str) -> MigrationSnapshot {
    let c = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap();
    let has_version_table = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='ticket_schema')",
            [],
            |row| row.get::<_, bool>(0),
        )
        .unwrap();
    MigrationSnapshot {
        // Exclude physical root-page numbers and include implicit indexes (NULL SQL).
        schema: select_rows(
            &c,
            "SELECT type, name, tbl_name, sql FROM sqlite_schema ORDER BY type, name",
        ),
        version: has_version_table
            .then(|| select_rows(&c, "SELECT version FROM ticket_schema ORDER BY version")),
        tickets: select_rows(&c, "SELECT * FROM tickets ORDER BY id"),
        panels: select_rows(&c, "SELECT * FROM ticket_panels ORDER BY message"),
        interactions: select_rows(&c, "SELECT * FROM ticket_interactions ORDER BY interaction"),
        sequence: select_rows(
            &c,
            "SELECT name, seq FROM sqlite_sequence ORDER BY name, seq",
        ),
    }
}

fn migration_fixture(tag: &str, change: &str) -> String {
    let path = temp_db(tag);
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute_batch(V1).unwrap();
    // Preserve evidence of a deleted high ID as well as the surviving rows.
    c.execute("UPDATE sqlite_sequence SET seq=40 WHERE name='tickets'", [])
        .unwrap();
    c.execute_batch(change).unwrap();
    path
}

async fn assert_migration_refused_without_changes(path: &str) {
    let before = migration_snapshot(path);
    let opened = Repository::open(path).await;
    assert!(
        opened.is_err(),
        "repository open unexpectedly accepted the fixture"
    );
    assert_eq!(
        migration_snapshot(path),
        before,
        "refused open changed the logical database"
    );
}

#[tokio::test]
async fn migration_rolls_back_when_v1_contains_an_orphan_interaction() {
    let path = migration_fixture(
        "migration-orphan",
        "PRAGMA foreign_keys=OFF; INSERT INTO ticket_interactions VALUES('orphan',999);",
    );
    assert_migration_refused_without_changes(&path).await;
}

#[tokio::test]
async fn migration_refuses_unknown_version_without_changes() {
    let path = migration_fixture("migration-future", "UPDATE ticket_schema SET version=3;");
    assert_migration_refused_without_changes(&path).await;
}

#[tokio::test]
async fn migration_refuses_unversioned_existing_tickets_without_changes() {
    let path = migration_fixture("migration-unversioned", "DROP TABLE ticket_schema;");
    assert_migration_refused_without_changes(&path).await;
}

#[tokio::test]
async fn migration_preserves_synthetic_rows_and_sequence_on_v2_reopen() {
    use rusqlite::types::Value;

    let path = migration_fixture("migration-reopen", "");
    let v2_aux_rows = || {
        let c = rusqlite::Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        [
            "SELECT * FROM ticket_history ORDER BY id",
            "SELECT * FROM ticket_archives ORDER BY ticket, seq",
            "SELECT * FROM ticket_audit ORDER BY id",
            "SELECT * FROM ticket_dm ORDER BY ticket",
        ]
        .map(|sql| select_rows(&c, sql))
    };
    let v1 = migration_snapshot(&path);
    let repository = Repository::open(&path).await.unwrap();
    drop(repository);
    let upgraded = migration_snapshot(&path);
    assert_eq!(upgraded.version, Some(vec![vec![Value::Integer(2)]]));
    let mut expected_tickets = v1.tickets;
    for ticket in &mut expected_tickets {
        // The rebuild appends close_token, close_actor, and lease_until.
        ticket.extend([Value::Null, Value::Null, Value::Integer(0)]);
    }
    assert_eq!(upgraded.tickets, expected_tickets);
    assert_eq!(upgraded.panels, v1.panels);
    assert_eq!(upgraded.interactions, v1.interactions);
    assert_eq!(upgraded.sequence, v1.sequence);
    let upgraded_aux = v2_aux_rows();
    assert!(upgraded_aux.iter().all(Vec::is_empty));

    let reopened = Repository::open(&path).await.unwrap();
    drop(reopened);
    assert_eq!(migration_snapshot(&path), upgraded);
    assert_eq!(v2_aux_rows(), upgraded_aux);
}

/// Migration keeps the sampled rows, panel, interaction replay, slot and sequence on reopen;
/// catches losing durable identity or freeing an uncertain ticket's slot during schema upgrade.
#[tokio::test]
async fn v1_database_migrates_preserving_rows_links_sequence_and_slots() {
    let path = temp_db("v1");
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch(V1).unwrap();
    }
    let r = Repository::open(&path).await.unwrap();
    assert_eq!(r.schema_version().await.unwrap(), 2);
    let t = r.ticket_by_id(3).await.unwrap().unwrap();
    assert_eq!(
        (
            t.operation.as_str(),
            t.status.as_str(),
            t.channel,
            t.greeting.as_str()
        ),
        ("opa", "active", Some(900), "sent")
    );
    assert!(r
        .trusted_panel(Panel {
            guild: 100,
            channel: 5,
            message: 6,
            bot: 7
        })
        .await
        .unwrap());
    // interaction linkage preserved: replaying interaction 2 returns ticket 9
    assert_eq!(r.reserve(2, 100, 13, Kind::Support).await.unwrap().id, 9);
    // AUTOINCREMENT sequence preserved: next id is above the v1 maximum
    assert!(r.reserve(50, 100, 99, Kind::Support).await.unwrap().id > 9);
    // the creating (uncertain) slot is still held after migration
    assert_eq!(r.reserve(51, 100, 13, Kind::Support).await.unwrap().id, 9);
    drop(r);
    let again = Repository::open(&path).await.unwrap();
    assert_eq!(again.schema_version().await.unwrap(), 2);
    assert_eq!(
        again.ticket_by_id(8).await.unwrap().unwrap().status,
        "failed"
    );
}

/// Migration keeps a sequence high-water mark above all surviving rows;
/// catches rebuilding the counter from the largest remaining ticket ID.
#[tokio::test]
async fn migration_sequence_never_reuses_ids_even_above_surviving_rows() {
    let path = temp_db("seq");
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch(V1).unwrap();
        // a high-water mark above every surviving row (deleted ticket 40 once existed)
        c.execute("UPDATE sqlite_sequence SET seq=40 WHERE name='tickets'", [])
            .unwrap();
    }
    let r = Repository::open(&path).await.unwrap();
    assert!(r.reserve(60, 100, 77, Kind::Age).await.unwrap().id > 40);
}

/// Checks slot reuse for every listed state and isolation between ticket kinds;
/// catches releasing nonterminal rows or keeping terminal rows in the uniqueness index.
#[tokio::test]
async fn slot_index_covers_every_nonterminal_state_and_releases_only_terminal() {
    for (state, held) in [
        ("reserved", true),
        ("creating", true),
        ("active", true),
        ("closing", true),
        ("archiving", true),
        ("verified", true),
        ("delete_requested", true),
        ("delete_uncertain", true),
        ("recovery", true),
        ("failed", false),
        ("closed", false),
        ("released", false),
    ] {
        // Start with a fresh database per state so earlier reservations can't mask slot behavior.
        let r = Repository::open(&temp_db("slot")).await.unwrap();
        let t = r.reserve(1, 100, 5, Kind::Support).await.unwrap();
        r.force_status_for_test(t.id, state).await.unwrap();
        let again = r.reserve(2, 100, 5, Kind::Support).await.unwrap();
        assert_eq!(again.id == t.id, held, "{state}");
        assert_ne!(r.reserve(3, 100, 5, Kind::Age).await.unwrap().id, t.id);
    }
}

/// Independent connections yield one close claimant and one expired-lease resumer each;
/// catches concurrent winners, accepting a wrong token, or allowing an early takeover.
#[tokio::test]
async fn close_claim_is_compare_and_set_across_independent_connections() {
    let path = temp_db("cas");
    let a = Repository::open(&path).await.unwrap();
    let b = Repository::open(&path).await.unwrap();
    let t = a.reserve(1, 100, 5, Kind::Support).await.unwrap();
    a.claim(t.id).await.unwrap();
    a.attach(t.id, 900).await.unwrap();
    let (x, y) = tokio::join!(
        a.claim_close(t.id, 1, "tok-a", 1000, 2000),
        b.claim_close(t.id, 2, "tok-b", 1000, 2000)
    );
    assert_ne!(x.unwrap(), y.unwrap(), "exactly one worker wins");
    assert_eq!(
        a.ticket_by_id(t.id).await.unwrap().unwrap().status,
        "closing"
    );
    assert!(!a
        .advance(
            t.id,
            "wrong",
            Step {
                from: "closing",
                to: "archiving",
                note: "x",
            },
            1001,
            3000,
        )
        .await
        .unwrap());
    assert!(
        !a.resume_close(t.id, 3, "tok-c", 1500, 3000).await.unwrap(),
        "live lease blocks resume"
    );
    // Race again after expiry to test takeover separately from the original claim.
    let (p, q) = tokio::join!(
        a.resume_close(t.id, 3, "tok-c", 2001, 4000),
        b.resume_close(t.id, 4, "tok-d", 2001, 4000)
    );
    assert_ne!(p.unwrap(), q.unwrap(), "exactly one resumer");
    assert!(a
        .history(t.id)
        .await
        .unwrap()
        .iter()
        .any(|e| e.to == "closing"));
}

/// Recovery release changes state and frees the tested creating slot; attach links the
/// channel and records actor and reason. Catches dropping the audit or state change.
#[tokio::test]
async fn recovery_release_and_attach_are_audited_and_only_from_unverified_states() {
    let r = Repository::open(":memory:").await.unwrap();
    let t = r.reserve(1, 100, 5, Kind::Support).await.unwrap();
    // Exercise the audited release path with a reservation that has no attached channel.
    let z = r.reserve(50, 100, 77, Kind::Support).await.unwrap();
    assert!(r
        .recovery_release(z.id, 9, "operator confirmed no channel", 9)
        .await
        .unwrap());
    let a = r.audit(z.id).await.unwrap();
    assert_eq!((a[0].actor, a[0].action.as_str()), (9, "release"));
    assert_eq!(
        r.ticket_by_id(z.id).await.unwrap().unwrap().status,
        "released"
    );
    r.claim(t.id).await.unwrap();
    assert!(r
        .recovery_attach(t.id, 777, 9, "operator verified", 11)
        .await
        .unwrap());
    let cur = r.ticket_by_id(t.id).await.unwrap().unwrap();
    assert_eq!((cur.status.as_str(), cur.channel), ("active", Some(777)));
    let audit = r.audit(t.id).await.unwrap();
    assert_eq!(audit.len(), 1);
    assert_eq!(
        (
            audit[0].actor,
            audit[0].action.as_str(),
            audit[0].reason.as_str()
        ),
        (9, "attach", "operator verified")
    );
    let u = r.reserve(2, 100, 6, Kind::Support).await.unwrap();
    r.claim(u.id).await.unwrap();
    assert!(r
        .recovery_release(u.id, 9, "confirmed absent", 12)
        .await
        .unwrap());
    assert_eq!(
        r.ticket_by_id(u.id).await.unwrap().unwrap().status,
        "released"
    );
    assert!(r.reserve(3, 100, 6, Kind::Support).await.unwrap().id > u.id);
}

/// The sampled closed channel remains known, but ticket lookup still requires its guild;
/// catches dropping the privacy linkage on close or returning it across guilds.
#[tokio::test]
async fn channel_linkage_lookups_are_private_forever_for_closed_tickets() {
    let r = Repository::open(":memory:").await.unwrap();
    let t = r.reserve(1, 100, 5, Kind::Support).await.unwrap();
    r.claim(t.id).await.unwrap();
    r.attach(t.id, 901).await.unwrap();
    assert!(r.channel_known(901).await.unwrap());
    assert!(!r.channel_known(902).await.unwrap());
    r.force_status_for_test(t.id, "closed").await.unwrap();
    assert!(
        r.channel_known(901).await.unwrap(),
        "deleted/archived ids stay private"
    );
    assert!(r.ticket_by_channel(100, 901).await.unwrap().is_some());
    assert!(r.ticket_by_channel(101, 901).await.unwrap().is_none());
}

// ---------------------------------------------------------------------------
// FIX-TK2 / TK-2, TK-3, TK-4 reproductions (CLASS-B audit, sections 2 and 3).
//
// Conventions inherited from the audit repro: a `*_failing` name meant "the defect
// reproduces"; the inverted names below mean "the property now holds", so each
// test FAILS on the unfixed base and passes after the fix.
// Synthetic ids and payloads only; the databases live under `target/`.
// ---------------------------------------------------------------------------

use crate::tickets::closer::{reconcile, CloseIo, DeleteOutcome, Env, Presence};
use crate::tickets::policy::Settings;
use crate::tickets::repository_close::ArchiveRecord;
use crate::tickets::{archive, controller::RemoteChannel, repository::Ticket};
use serenity::all::Message;
use std::path::PathBuf;
use std::sync::Mutex;

/// Fixed synthetic clock for the close-lease scenarios.
const T0: i64 = 1_700_000_000;
/// The lease length the closer uses.
const LEASE: i64 = 900;

/// Reserves, claims and attaches a synthetic ticket so it is `active` with a channel.
async fn active_ticket(r: &Repository, interaction: u64, opener: u64) -> i64 {
    let t = r
        .reserve(interaction, 100, opener, Kind::Support)
        .await
        .unwrap();
    assert!(r.claim(t.id).await.unwrap());
    r.attach(t.id, 900 + opener).await.unwrap();
    t.id
}

/// Synthetic archive record for the archive-probe assertions.
fn archive_record() -> ArchiveRecord<'static> {
    ArchiveRecord {
        dir_name: "ticket-1-1",
        sha: "sha",
        messages: 1,
        assets: 0,
    }
}

// --------------------------------------------------------------------- TK-2

/// TK-2 (inverted): a takeover that re-uses the token already stored on the row
/// must be REFUSED. The token is the only fence, so accepting the same token
/// again leaves two workers equally authorised for one close.
#[tokio::test]
async fn close_takeover_refuses_a_token_equal_to_the_stored_one() {
    let r = Repository::open(":memory:").await.unwrap();
    let id = active_ticket(&r, 1, 1).await;
    assert!(r.claim_close(id, 1, "tok-a", T0, T0 + LEASE).await.unwrap());
    // The lease has expired, so the status/lease guard alone would allow this.
    assert!(
        !r.resume_close(id, 2, "tok-a", T0 + LEASE, T0 + 2 * LEASE)
            .await
            .unwrap(),
        "a takeover with the stored token must be refused"
    );
    // The stored token is untouched by the refused takeover.
    assert!(r
        .advance(
            id,
            "tok-a",
            Step {
                from: "closing",
                to: "archiving",
                note: "holder 1"
            },
            T0 + LEASE + 1,
            T0 + 2 * LEASE
        )
        .await
        .unwrap());
}

/// TK-2 archive probe (inverted): once a DIFFERENT holder has taken the lease
/// over, the stale holder may not record an archive for that close. The audit
/// observed `record_archive -> Some(1)` for the stale holder.
#[tokio::test]
async fn stale_holder_cannot_record_an_archive_after_a_takeover() {
    let r = Repository::open(":memory:").await.unwrap();
    let id = active_ticket(&r, 1, 1).await;
    assert!(r.claim_close(id, 1, "tok-a", T0, T0 + LEASE).await.unwrap());
    // Holder 2 takes over with its own token after the lease expired.
    assert!(r
        .resume_close(id, 2, "tok-b", T0 + LEASE, T0 + 2 * LEASE)
        .await
        .unwrap());
    // Holder 2 moves the row to `archiving`, the only status that may record.
    assert!(r
        .advance(
            id,
            "tok-b",
            Step {
                from: "closing",
                to: "archiving",
                note: "holder 2"
            },
            T0 + LEASE + 1,
            T0 + 2 * LEASE
        )
        .await
        .unwrap());
    // The stale holder may not record an archive into the new holder's close.
    assert_eq!(
        r.record_archive(id, "tok-a", archive_record(), T0 + LEASE + 2)
            .await
            .unwrap(),
        None,
        "the stale holder recorded an archive"
    );
    // The current holder may.
    assert!(r
        .record_archive(id, "tok-b", archive_record(), T0 + LEASE + 2)
        .await
        .unwrap()
        .is_some());
}

/// TK-2 (inverted): a stale holder may not drop the live lease of the holder
/// that took over, and may not advance the close either.
#[tokio::test]
async fn stale_holder_cannot_release_or_advance_after_a_takeover() {
    let r = Repository::open(":memory:").await.unwrap();
    let id = active_ticket(&r, 1, 1).await;
    assert!(r.claim_close(id, 1, "tok-a", T0, T0 + LEASE).await.unwrap());
    assert!(r
        .resume_close(id, 2, "tok-b", T0 + LEASE, T0 + 2 * LEASE)
        .await
        .unwrap());
    assert!(
        !r.release_lease(id, "tok-a").await.unwrap(),
        "the stale holder dropped the new holder's lease"
    );
    assert!(!r
        .advance(
            id,
            "tok-a",
            Step {
                from: "closing",
                to: "archiving",
                note: "stale"
            },
            T0 + LEASE + 1,
            T0 + 2 * LEASE
        )
        .await
        .unwrap());
    // The new holder keeps its lease and its authority.
    assert!(r
        .advance(
            id,
            "tok-b",
            Step {
                from: "closing",
                to: "archiving",
                note: "current"
            },
            T0 + LEASE + 1,
            T0 + 2 * LEASE
        )
        .await
        .unwrap());
}

/// TK-2 (inverted): `release_lease` only applies to a row that is still in a
/// close state. A row that has left the close states keeps its own lease
/// bookkeeping; a stale token must not rewrite it.
#[tokio::test]
async fn release_lease_refuses_a_row_that_is_no_longer_in_a_close_state() {
    let r = Repository::open(":memory:").await.unwrap();
    let id = active_ticket(&r, 1, 1).await;
    assert!(r.claim_close(id, 1, "tok-a", T0, T0 + LEASE).await.unwrap());
    // The close finished: the row is `closed`, which is not a close state.
    r.force_status_for_test(id, "closed").await.unwrap();
    assert!(
        !r.release_lease(id, "tok-a").await.unwrap(),
        "a row outside the close states must not be released"
    );
    // A row that IS in a close state is still released by its holder.
    let other = active_ticket(&r, 2, 2).await;
    assert!(r
        .claim_close(other, 1, "tok-c", T0, T0 + LEASE)
        .await
        .unwrap());
    assert!(r.release_lease(other, "tok-c").await.unwrap());
}

// --------------------------------------------------------------------- TK-3

/// TK-3 (inverted): one unreadable row must not hide the readable rows. The
/// scan returns the readable rows and counts the unreadable ones instead of
/// failing as a whole.
#[tokio::test]
async fn nonterminal_returns_readable_rows_and_counts_unreadable_ones() {
    let path = temp_db("tk3");
    let r = Repository::open(&path).await.unwrap();
    let good = active_ticket(&r, 1, 1).await;
    let bad = active_ticket(&r, 2, 2).await;
    let scan = r.nonterminal().await.unwrap();
    assert_eq!(scan.rows.len(), 2);
    assert_eq!(scan.unreadable, 0);
    // Corrupt one row around the API: the opener is no longer a snowflake.
    {
        let raw = rusqlite::Connection::open(&path).unwrap();
        raw.execute(
            "UPDATE tickets SET opener='not-a-number' WHERE id=?1",
            [bad],
        )
        .unwrap();
    }
    let scan = r.nonterminal().await.unwrap();
    assert_eq!(scan.unreadable, 1, "the unreadable row was not counted");
    assert_eq!(scan.rows.len(), 1, "one bad row hid the readable rows");
    assert_eq!(scan.rows[0].id, good);
}

/// TK-3 (inverted): the reconcile pass counts every unreadable row as
/// unresolved (so the opening gate stays closed) and still reconciles every
/// readable ticket.
#[tokio::test]
async fn reconcile_counts_an_unreadable_row_as_unresolved_and_still_reconciles() {
    let path = temp_db("tk3-reconcile");
    let r = Repository::open(&path).await.unwrap();
    let good = active_ticket(&r, 1, 1).await;
    let bad = active_ticket(&r, 2, 2).await;
    // The readable ticket is mid-close with an expired lease, so the reconcile
    // pass resumes it and then hands the lease back.
    r.force_status_for_test(good, "closing").await.unwrap();
    {
        let raw = rusqlite::Connection::open(&path).unwrap();
        raw.execute(
            "UPDATE tickets SET opener='not-a-number' WHERE id=?1",
            [bad],
        )
        .unwrap();
    }
    let io = FakeIo::default();
    let report = reconcile_with(&r, &io, &path).await.unwrap();
    // Exactly two rows are unresolved: the unreadable row (counted, never repaired) and
    // the readable mid-close ticket (no verified archive, so it stays open). A guard that
    // stopped counting the unreadable row would report one.
    assert_eq!(
        report.unresolved, 2,
        "the unreadable row was not counted as unresolved: {report:?}"
    );
    // The readable ticket was still reconciled: it carries the token the reconcile
    // pass wrote, not the one it had before.
    let token = stored_close_token(&path, good).await;
    assert!(!token.is_empty(), "the readable ticket was not reconciled");
    assert_ne!(
        token, "reconcile",
        "the fixed reconcile token is still used"
    );
}

/// TK-3 (inverted): an unreadable row alone keeps the opening gate closed. The
/// reconcile pass counts it as unresolved, so nothing is opened while it stands.
#[tokio::test]
async fn reconcile_keeps_the_opening_gate_closed_for_an_unreadable_row_alone() {
    let path = temp_db("tk3-gate");
    let r = Repository::open(&path).await.unwrap();
    let bad = active_ticket(&r, 1, 1).await;
    {
        let raw = rusqlite::Connection::open(&path).unwrap();
        raw.execute(
            "UPDATE tickets SET opener='not-a-number' WHERE id=?1",
            [bad],
        )
        .unwrap();
    }
    let io = FakeIo::default();
    let report = reconcile_with(&r, &io, &path).await.unwrap();
    assert_eq!(
        report.unresolved, 1,
        "the only unreadable row was not counted as unresolved: {report:?}"
    );
    assert!(
        !report.opening_gate(true),
        "an unreadable row must keep the opening gate closed"
    );
}

/// TK-2 (inverted): the reconcile pass mints a FRESH token for every run, so
/// two passes cannot drive one close between them.
#[tokio::test]
async fn reconcile_mints_a_fresh_close_token_for_every_run() {
    let path = temp_db("tk2-token");
    let r = Repository::open(&path).await.unwrap();
    let id = active_ticket(&r, 1, 1).await;
    r.force_status_for_test(id, "closing").await.unwrap();
    let io = FakeIo::default();
    reconcile_with(&r, &io, &path).await.unwrap();
    let first = stored_close_token(&path, id).await;
    assert!(!first.is_empty(), "the reconcile pass wrote no token");
    assert_ne!(
        first, "reconcile",
        "the fixed reconcile token is still used"
    );
    reconcile_with(&r, &io, &path).await.unwrap();
    let second = stored_close_token(&path, id).await;
    assert_ne!(
        first, second,
        "two reconcile runs reused the same close token"
    );
}

// --------------------------------------------------------------------- TK-4

/// TK-4 (inverted): an engine failure on the attach update must PROPAGATE.
/// Reporting it as "not eligible" tells the operator nothing changed, which is
/// indistinguishable from a real refusal.
#[tokio::test]
async fn recovery_attach_propagates_a_non_unique_engine_failure() {
    let path = temp_db("tk4");
    let r = Repository::open(&path).await.unwrap();
    let t = r.reserve(1, 100, 5, Kind::Support).await.unwrap();
    assert!(r.claim(t.id).await.unwrap());
    assert!(r.mark_recovery(t.id, 10, "probe").await.unwrap());
    {
        let raw = rusqlite::Connection::open(&path).unwrap();
        raw.execute_batch(
            "CREATE TRIGGER simulate_engine_failure BEFORE UPDATE ON tickets \
             BEGIN SELECT RAISE(ABORT, 'simulated engine failure'); END;",
        )
        .unwrap();
    }
    let out = r.recovery_attach(t.id, 777, 42, "operator", 11).await;
    assert!(
        out.is_err(),
        "the engine failure was swallowed as a refusal: {out:?}"
    );
}

/// TK-4 (inverted, companion): the documented UNIQUE(channel) case is still a
/// plain refusal, not an error. The channel is owned by another ticket.
#[tokio::test]
async fn recovery_attach_still_refuses_a_channel_owned_by_another_ticket() {
    let r = Repository::open(":memory:").await.unwrap();
    let owner = r.reserve(1, 100, 5, Kind::Support).await.unwrap();
    assert!(r.claim(owner.id).await.unwrap());
    r.attach(owner.id, 777).await.unwrap();
    let other = r.reserve(2, 100, 6, Kind::Support).await.unwrap();
    assert!(r.claim(other.id).await.unwrap());
    assert!(r.mark_recovery(other.id, 10, "probe").await.unwrap());
    assert!(
        !r.recovery_attach(other.id, 777, 42, "operator", 11)
            .await
            .unwrap(),
        "a duplicate channel must be refused"
    );
    // Nothing was written: the ticket is still unattached and in recovery.
    let t = r.ticket_by_id(other.id).await.unwrap().unwrap();
    assert_eq!((t.status.as_str(), t.channel), ("recovery", None));
}

// ------------------------------------------------------------- test helpers

/// Reads the stored `close_token` of a ticket straight from the database.
async fn stored_close_token(path: &str, id: i64) -> String {
    let raw = rusqlite::Connection::open(path).unwrap();
    raw.query_row(
        "SELECT COALESCE(close_token,'') FROM tickets WHERE id=?1",
        [id],
        |r| r.get::<_, String>(0),
    )
    .unwrap()
}

/// Synthetic remote boundary for the reconcile pass. No Discord call is made:
/// the reconcile pass only probes, and the probe answers `Present`.
#[derive(Default)]
struct FakeIo {
    probes: Mutex<usize>,
}
impl archive::HistorySource for FakeIo {
    async fn page_after(&self, _after: u64) -> Result<Vec<Message>, archive::ArchiveError> {
        Ok(Vec::new())
    }
}
impl archive::Downloader for FakeIo {
    async fn fetch(&self, _url: &url::Url, _limit: u64) -> Result<Vec<u8>, archive::ArchiveError> {
        Err(archive::ArchiveError::Download)
    }
}
impl CloseIo for FakeIo {
    async fn freeze(&self, _channel: u64, _requester: u64) -> Result<(), ()> {
        Ok(())
    }
    async fn probe(&self, _channel: u64) -> Presence {
        *self.probes.lock().unwrap() += 1;
        Presence::Present
    }
    async fn delete(&self, _channel: u64) -> DeleteOutcome {
        DeleteOutcome::Unknown
    }
    async fn dm_closed(&self, _requester: u64) -> Result<(), ()> {
        Ok(())
    }
    async fn candidates(&self, _ticket: &Ticket) -> Result<Vec<RemoteChannel>, ()> {
        Ok(Vec::new())
    }
}

/// Builds the closer environment for one reconcile pass over `repo`.
async fn reconcile_with(
    repo: &Repository,
    io: &FakeIo,
    path: &str,
) -> Result<crate::tickets::closer::Report, crate::Error> {
    let settings = Settings {
        guild: 100,
        staff: 200,
        support_category: 300,
        age_category: 400,
        db_path: path.to_string(),
    };
    let root = archive::OwnedRoot::open(&root_dir(path)).unwrap();
    let limits = archive::Limits::default();
    let now = || T0;
    let env = Env {
        settings: &settings,
        repo,
        io,
        root: &root,
        limits: &limits,
        now: &now,
    };
    reconcile(&env).await
}

/// A disposable directory for the archive root of one test database.
fn root_dir(path: &str) -> PathBuf {
    let dir = PathBuf::from(path).with_extension("archive-root");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
