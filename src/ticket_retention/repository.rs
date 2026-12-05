//! Unwired SQLite side tables. This repository never opens a database or deletes anything.

use super::policy::{
    self, BlockedCode, Category, MemberHistory, Mode, RetentionSettings, SettingsError,
    TicketFacts, Verdict,
};
use crate::storage::{self, Migration, StorageError};
use rusqlite::types::ValueRef;
use rusqlite::{params, Connection, Row, Transaction, TransactionBehavior};
use std::fmt;

pub const FEATURE: &str = "ticket_retention";
pub const MAX_BATCH: usize = 500;
const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    sql: "CREATE TABLE main.ticket_retention_facts (
              guild TEXT NOT NULL, ticket TEXT NOT NULL, category TEXT NOT NULL,
              closed_at INTEGER NOT NULL, legal_hold INTEGER NOT NULL, hold_set_at INTEGER,
              PRIMARY KEY (guild, ticket));
          CREATE INDEX main.ticket_retention_sweep
              ON ticket_retention_facts (guild, closed_at, length(ticket), ticket);
          CREATE TABLE main.ticket_retention_history (
              revision INTEGER PRIMARY KEY AUTOINCREMENT,
              guild TEXT NOT NULL, ticket TEXT NOT NULL, old_category TEXT,
              new_category TEXT NOT NULL, changed_at INTEGER NOT NULL);
          CREATE INDEX main.ticket_retention_history_key
              ON ticket_retention_history (guild, ticket);",
}];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoError {
    InvalidInput,
    Conflict,
    CorruptRow,
    Storage,
}
impl RepoError {
    pub fn code(self) -> &'static str {
        match self {
            Self::InvalidInput => "invalid_input",
            Self::Conflict => "conflict",
            Self::CorruptRow => "corrupt_row",
            Self::Storage => "storage",
        }
    }
}
impl std::fmt::Display for RepoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for RepoError {}

impl From<rusqlite::Error> for RepoError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Storage
    }
}

impl From<StorageError> for RepoError {
    fn from(_: StorageError) -> Self {
        Self::Storage
    }
}

/// Uses the shared fail-closed mode parser and TR1's existing clock validation.
#[derive(Debug)]
pub struct Settings(RetentionSettings);
impl Settings {
    pub fn parse(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, SettingsError> {
        let mode = match crate::settings::parse_mode(
            policy::KEY_MODE,
            lookup(policy::KEY_MODE).as_deref(),
        ) {
            Ok(Mode::Live) => "live",
            Ok(Mode::Shadow) => "shadow",
            Ok(Mode::Off) | Err(_) => "off",
        };
        RetentionSettings::parse(|key| {
            if key == policy::KEY_MODE {
                Some(mode.to_owned())
            } else {
                lookup(key)
            }
        })
        .map(Self)
    }
    pub fn mode(&self) -> Mode {
        self.0.mode()
    }
}

/// Facts observed on this database. Do not reuse across databases, restores or rebuilds.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Observed {
    pub guild: u64,
    pub ticket: u64,
    pub category: Category,
    pub closed_at: i64,
    pub held_at: Option<i64>,
    changed_at: i64,
    revision: i64,
}

impl fmt::Debug for Observed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Observed").finish_non_exhaustive()
    }
}

/// Raw key identifies even invalid UTF-8 TEXT, without printing it.
#[derive(PartialEq, Eq)]
pub struct CorruptKey {
    pub guild: u64,
    pub ticket: Vec<u8>,
    pub ticket_is_text: bool,
}

impl fmt::Debug for CorruptKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CorruptKey").finish_non_exhaustive()
    }
}

/// Advisory only: later work must revalidate both this observation and external facts.
#[derive(Debug, PartialEq, Eq)]
pub struct Candidate {
    pub observed: Observed,
    pub expires_at: i64,
}
#[derive(Debug)]
pub struct DueBatch {
    pub mode: Mode,
    pub candidates: Vec<Candidate>,
    pub corrupt: Vec<CorruptKey>,
    pub held: usize,
    pub history_missing: usize,
    pub clock_anomalies: usize,
    pub reductions: usize,
}

pub fn migrate(conn: &mut Connection) -> Result<u32, RepoError> {
    Ok(storage::migrate(conn, FEATURE, MIGRATIONS)?)
}

const SELECT_FACTS: &str = "SELECT f.ticket, f.category, f.closed_at, f.legal_hold,
       f.hold_set_at, h.revision, h.new_category, h.changed_at
    FROM main.ticket_retention_facts AS f
    LEFT JOIN main.ticket_retention_history AS h ON h.revision = (
        SELECT latest.revision FROM main.ticket_retention_history AS latest
        WHERE latest.guild = f.guild AND latest.ticket = f.ticket
        ORDER BY latest.revision DESC LIMIT 1)
    WHERE f.guild = ?1";

fn guild_key(guild: u64) -> Result<String, RepoError> {
    if guild == 0 {
        return Err(RepoError::InvalidInput);
    }
    Ok(guild.to_string())
}

fn keys(guild: u64, ticket: u64) -> Result<[String; 2], RepoError> {
    if ticket == 0 {
        return Err(RepoError::InvalidInput);
    }
    Ok([guild_key(guild)?, ticket.to_string()])
}

fn canonical_id(bytes: &[u8]) -> Option<u64> {
    let text = std::str::from_utf8(bytes).ok()?;
    let id: u64 = text.parse().ok()?;
    (id != 0 && id.to_string() == text).then_some(id)
}

fn decode(row: &Row<'_>, guild: u64, ticket: u64) -> Result<Observed, RepoError> {
    use ValueRef::{Integer, Null, Text};
    let Text(code) = row.get_ref(1)? else {
        return Err(RepoError::CorruptRow);
    };
    let category = Category::ALL
        .into_iter()
        .find(|cat| cat.code().as_bytes() == code)
        .ok_or(RepoError::CorruptRow)?;
    let (Integer(closed_at), Integer(revision), Text(latest_code), Integer(changed_at)) = (
        row.get_ref(2)?,
        row.get_ref(5)?,
        row.get_ref(6)?,
        row.get_ref(7)?,
    ) else {
        return Err(RepoError::CorruptRow);
    };
    if revision <= 0 || latest_code != code || changed_at < closed_at {
        return Err(RepoError::CorruptRow);
    }
    let held_at = match (row.get_ref(3)?, row.get_ref(4)?) {
        (Integer(0), Null) => None,
        (Integer(1), Integer(at)) if (closed_at..=changed_at).contains(&at) => Some(at),
        _ => return Err(RepoError::CorruptRow),
    };
    Ok(Observed {
        guild,
        ticket,
        category,
        closed_at,
        held_at,
        changed_at,
        revision,
    })
}

pub fn load(conn: &Connection, guild: u64, ticket: u64) -> Result<Option<Observed>, RepoError> {
    let key = keys(guild, ticket)?;
    let mut stmt = conn.prepare(&format!("{SELECT_FACTS} AND f.ticket = ?2"))?;
    let mut rows = stmt.query(key)?;
    rows.next()?
        .map(|row| decode(row, guild, ticket))
        .transpose()
}

fn one_row(affected: usize) -> Result<(), RepoError> {
    if affected == 1 {
        Ok(())
    } else {
        Err(RepoError::Storage)
    }
}

fn append(
    tx: &Transaction<'_>,
    [guild, ticket]: &[String; 2],
    old: Option<Category>,
    new: Category,
    at: i64,
) -> Result<(), RepoError> {
    one_row(tx.execute(
        "INSERT INTO main.ticket_retention_history
         (guild, ticket, old_category, new_category, changed_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![guild, ticket, old.map(Category::code), new.code(), at],
    )?)
}

/// Record once. Identical retries leave both the current hold and history intact.
pub fn record(
    conn: &mut Connection,
    guild: u64,
    ticket: u64,
    category: Category,
    closed_at: i64,
) -> Result<bool, RepoError> {
    let key = keys(guild, ticket)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some(current) = load(&tx, guild, ticket)? {
        return if current.category == category && current.closed_at == closed_at {
            Ok(false)
        } else {
            Err(RepoError::Conflict)
        };
    }
    // Surviving history can belong to a held ticket whose facts were lost.
    let has_history: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM main.ticket_retention_history WHERE guild = ?1 AND ticket = ?2)",
        params![key[0], key[1]],
        |row| row.get(0),
    )?;
    if has_history {
        return Err(RepoError::CorruptRow);
    }
    one_row(tx.execute(
        "INSERT INTO main.ticket_retention_facts
         (guild, ticket, category, closed_at, legal_hold, hold_set_at) VALUES (?1, ?2, ?3, ?4, 0, NULL)",
        params![key[0], key[1], category.code(), closed_at],
    )?)?;
    append(&tx, &key, None, category, closed_at)?;
    tx.commit()?;
    Ok(true)
}

enum Change {
    Category(Category),
    Hold(bool),
}

fn change(
    conn: &mut Connection,
    expected: &Observed,
    change: Change,
    at: i64,
) -> Result<bool, RepoError> {
    let key = keys(expected.guild, expected.ticket)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let current = load(&tx, expected.guild, expected.ticket)?.ok_or(RepoError::Conflict)?;
    if current != *expected {
        return Err(RepoError::Conflict);
    }
    if at < current.changed_at {
        return Err(RepoError::InvalidInput);
    }
    let (category, held_at) = match change {
        Change::Category(next) => {
            if current.category == Category::BanLinked && next != Category::BanLinked {
                return Err(RepoError::InvalidInput);
            }
            (next, current.held_at)
        }
        Change::Hold(held) => {
            if held == current.held_at.is_some() {
                return Ok(false);
            }
            (current.category, held.then_some(at))
        }
    };
    if (category, held_at) == (current.category, current.held_at) {
        return Ok(false);
    }
    // IMMEDIATE holds the writer lock across the full observation comparison and write.
    one_row(tx.execute(
        "UPDATE main.ticket_retention_facts SET category = ?3, legal_hold = ?4, hold_set_at = ?5
         WHERE guild = ?1 AND ticket = ?2",
        params![key[0], key[1], category.code(), held_at.is_some(), held_at],
    )?)?;
    append(&tx, &key, Some(current.category), category, at)?;
    tx.commit()?;
    Ok(true)
}

/// Change the stored effective category, preserving the close time and any hold.
pub fn reclassify(
    conn: &mut Connection,
    expected: &Observed,
    category: Category,
    at: i64,
) -> Result<bool, RepoError> {
    change(conn, expected, Change::Category(category), at)
}

/// Set or release a legal hold without changing category or close time.
pub fn set_hold(
    conn: &mut Connection,
    expected: &Observed,
    held: bool,
    at: i64,
) -> Result<bool, RepoError> {
    change(conn, expected, Change::Hold(held), at)
}

/// Inspect a bounded oldest-first slice. The lookup uses `(guild, ticket)` and must
/// return `None` if the associated member's facts are unknown. No result authorizes a write.
pub fn due(
    conn: &Connection,
    guild: u64,
    now: i64,
    limit: usize,
    settings: &Settings,
    mut member_history: impl FnMut(u64, u64) -> Option<MemberHistory>,
) -> Result<DueBatch, RepoError> {
    const UNKNOWN: MemberHistory = MemberHistory {
        last_sanction_at: None,
        last_event_at: None,
        ban_active: false,
        ban_lifted_at: None,
    };
    let key = guild_key(guild)?;
    let mode = settings.mode();
    let mut batch = DueBatch {
        mode,
        candidates: Vec::new(),
        corrupt: Vec::new(),
        held: 0,
        history_missing: 0,
        clock_anomalies: 0,
        reductions: 0,
    };
    if mode == Mode::Off || limit == 0 {
        return Ok(batch);
    }
    let mut stmt = conn.prepare(&format!(
        "{SELECT_FACTS} ORDER BY f.closed_at, length(f.ticket), f.ticket LIMIT ?2"
    ))?;
    let mut rows = stmt.query(params![key, limit.min(MAX_BATCH) as i64])?;
    while let Some(row) = rows.next()? {
        let (bytes, ticket_is_text) = match row.get_ref(0)? {
            ValueRef::Text(bytes) => (bytes, true),
            ValueRef::Blob(bytes) => (bytes, false),
            // A NOT NULL TEXT-affinity column can only contain these two storage classes.
            _ => return Err(RepoError::Storage),
        };
        let observed = ticket_is_text
            .then(|| canonical_id(bytes))
            .flatten()
            .ok_or(RepoError::CorruptRow)
            .and_then(|ticket| decode(row, guild, ticket));
        let observed = match observed {
            Ok(observed) => observed,
            Err(RepoError::CorruptRow) => {
                batch.corrupt.push(CorruptKey {
                    guild,
                    ticket: bytes.to_vec(),
                    ticket_is_text,
                });
                continue;
            }
            Err(error) => return Err(error),
        };
        let facts = TicketFacts {
            id: observed.ticket,
            member: 0, // TR1 does not use the member ID; history is already resolved by key.
            category: observed.category,
            closed_at: observed.closed_at,
            legal_hold: observed.held_at.is_some(),
            became_ban_case: false, // Escalations are already reflected by the stored category.
            became_moderation_case: false,
        };
        let history = member_history(guild, observed.ticket);
        let verdict = policy::decide(
            &facts,
            history.as_ref().unwrap_or(&UNKNOWN),
            now,
            &settings.0,
        );
        match verdict {
            Verdict::Held => batch.held += 1,
            // An observed release/reclassification in the future cannot authorize current work.
            _ if observed.changed_at > now => batch.clock_anomalies += 1,
            // The placeholder can preserve a hold but must not produce any actionable result.
            _ if history.is_none() => batch.history_missing += 1,
            Verdict::Blocked {
                code: BlockedCode::HistoryMissing,
            } => batch.history_missing += 1,
            Verdict::Blocked {
                code: BlockedCode::Clock,
            } => batch.clock_anomalies += 1,
            Verdict::ReduceToSummary => batch.reductions += 1,
            Verdict::Due { expires_at } => batch.candidates.push(Candidate {
                observed,
                expires_at,
            }),
            Verdict::Keep { .. } => {}
        }
    }
    batch
        .candidates
        .sort_by_key(|c| (c.expires_at, c.observed.ticket));
    Ok(batch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Category::*;

    const EMPTY_HISTORY: MemberHistory = MemberHistory {
        last_sanction_at: None,
        last_event_at: None,
        ban_active: false,
        ban_lifted_at: None,
    };

    fn db() -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        assert_eq!(migrate(&mut conn), Ok(1));
        conn
    }

    fn settings(mode: &str) -> Settings {
        Settings::parse(|key| (key == "TICKET_RET_MODE").then(|| mode.to_owned())).unwrap()
    }

    fn get(conn: &Connection, guild: u64, ticket: u64) -> Observed {
        load(conn, guild, ticket).unwrap().unwrap()
    }

    fn scan(conn: &Connection, guild: u64, now: i64, limit: usize) -> DueBatch {
        due(conn, guild, now, limit, &settings("live"), |_, _| {
            Some(EMPTY_HISTORY)
        })
        .unwrap()
    }

    type HistoryRow = (Option<String>, String, i64);
    fn history(conn: &Connection, guild: u64, ticket: u64) -> Vec<HistoryRow> {
        let mut stmt = conn
            .prepare(
                "SELECT old_category, new_category, changed_at
            FROM ticket_retention_history WHERE guild=?1 AND ticket=?2 ORDER BY rowid",
            )
            .unwrap();
        stmt.query_map(params![guild.to_string(), ticket.to_string()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
    }

    #[test]
    fn migration_is_explicit_additive_and_idempotent() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE tickets (id INTEGER PRIMARY KEY, marker TEXT);
            INSERT INTO tickets VALUES (7,'NEIGHBOUR_SENTINEL');",
        )
        .unwrap();
        assert_eq!(load(&conn, 1, 7), Err(RepoError::Storage));
        assert_eq!(migrate(&mut conn), Ok(1));
        assert_eq!(record(&mut conn, 1, 7, General, 5), Ok(true));
        assert_eq!(migrate(&mut conn), Ok(1));
        assert_eq!(get(&conn, 1, 7).closed_at, 5);
        assert_eq!(history(&conn, 1, 7).len(), 1);
        assert_eq!(
            conn.query_row(
                "SELECT version FROM schema_versions WHERE feature='ticket_retention'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT marker FROM tickets WHERE id=7", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "NEIGHBOUR_SENTINEL"
        );
    }

    #[test]
    fn migration_rolls_back_schema_on_collision() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE ticket_retention_history (unrelated TEXT)")
            .unwrap();
        assert_eq!(migrate(&mut conn), Err(RepoError::Storage));
        assert_eq!(conn.query_row("SELECT count(*) FROM sqlite_schema WHERE name IN ('ticket_retention_facts','schema_versions')", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }

    #[test]
    fn text_keys_round_trip_and_isolate_guilds() {
        let mut conn = db();
        let id = 18_446_744_073_709_551_615;
        assert_eq!(
            record(&mut conn, id, id, AgeVerification, i64::MIN),
            Ok(true)
        );
        assert_eq!(record(&mut conn, 2, id, Sensitive, i64::MAX), Ok(true));
        assert_eq!(load(&conn, 3, id), Ok(None));
        let left = get(&conn, id, id);
        assert_eq!(
            (left.guild, left.ticket, left.closed_at),
            (id, id, i64::MIN)
        );
        assert_eq!(set_hold(&mut conn, &left, true, 0), Ok(true));
        let right = get(&conn, 2, id);
        assert_eq!((right.closed_at, right.held_at), (i64::MAX, None));
        assert_eq!(reclassify(&mut conn, &right, General, i64::MAX), Ok(true));
        assert_eq!(get(&conn, id, id).category, AgeVerification);
        assert_eq!(history(&conn, id, id).len(), 2);
        assert_eq!(history(&conn, 2, id).len(), 2);
        assert_eq!(conn.query_row("SELECT typeof(guild),typeof(ticket) FROM ticket_retention_facts WHERE guild='18446744073709551615'", [], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).unwrap(), ("text".to_owned(),"text".to_owned()));
        assert_eq!(scan(&conn, id, i64::MAX, 1).held, 1);
        assert!(scan(&conn, 2, i64::MAX, 1).candidates.is_empty());
    }

    #[test]
    fn change_history_replays_and_stale_same_second_snapshots() {
        let mut conn = db();
        assert_eq!(record(&mut conn, 1, 2, General, 10), Ok(true));
        let original = get(&conn, 1, 2);
        assert_eq!(record(&mut conn, 1, 2, General, 10), Ok(false));
        assert_eq!(
            record(&mut conn, 1, 2, General, 11),
            Err(RepoError::Conflict)
        );
        assert_eq!(
            record(&mut conn, 1, 2, Sensitive, 10),
            Err(RepoError::Conflict)
        );
        assert_eq!(reclassify(&mut conn, &original, General, 10), Ok(false));
        assert_eq!(set_hold(&mut conn, &original, false, 10), Ok(false));
        assert_eq!(
            reclassify(&mut conn, &original, Sensitive, 9),
            Err(RepoError::InvalidInput)
        );
        assert_eq!(set_hold(&mut conn, &original, true, 10), Ok(true));
        let held = get(&conn, 1, 2);
        assert_eq!(held.held_at, Some(10));
        assert_eq!(set_hold(&mut conn, &held, true, 11), Ok(false));
        assert_eq!(record(&mut conn, 1, 2, General, 10), Ok(false));
        assert_eq!(get(&conn, 1, 2), held);
        assert_eq!(set_hold(&mut conn, &held, false, 10), Ok(true));
        assert_eq!(get(&conn, 1, 2).held_at, None);
        assert_eq!(
            reclassify(&mut conn, &original, Sensitive, 10),
            Err(RepoError::Conflict)
        );
        let current = get(&conn, 1, 2);
        assert_eq!(reclassify(&mut conn, &current, Moderation, 11), Ok(true));
        let moderated = get(&conn, 1, 2);
        assert_eq!(
            set_hold(&mut conn, &moderated, true, 10),
            Err(RepoError::InvalidInput)
        );
        assert_eq!(reclassify(&mut conn, &moderated, BanLinked, 11), Ok(true));
        let banned = get(&conn, 1, 2);
        assert_eq!(
            reclassify(&mut conn, &banned, General, 11),
            Err(RepoError::InvalidInput)
        );
        let actual: Vec<_> = history(&conn, 1, 2);
        let expected = [
            (None, "general", 10),
            (Some("general"), "general", 10),
            (Some("general"), "general", 10),
            (Some("general"), "moderation", 11),
            (Some("moderation"), "ban_linked", 11),
        ];
        assert_eq!(
            actual,
            expected.map(|(old, new, at)| (old.map(str::to_owned), new.to_owned(), at))
        );
    }

    #[test]
    fn record_refuses_orphan_history_without_resetting_hold() {
        let mut conn = db();
        assert_eq!(record(&mut conn, 1, 21, AgeVerification, 0), Ok(true));
        let original = get(&conn, 1, 21);
        assert_eq!(set_hold(&mut conn, &original, true, 1), Ok(true));
        let held = get(&conn, 1, 21);
        let before = history(&conn, 1, 21);
        assert_eq!(held.held_at, Some(1));
        assert_eq!(before.len(), 2);

        // An intact retry must preserve the hold and its history.
        assert_eq!(record(&mut conn, 1, 21, AgeVerification, 0), Ok(false));
        assert_eq!(get(&conn, 1, 21), held);
        assert_eq!(history(&conn, 1, 21), before);

        // Simulate a partial restore that lost only the facts row.
        assert_eq!(
            conn.execute(
                "DELETE FROM ticket_retention_facts WHERE guild='1' AND ticket='21'",
                [],
            )
            .unwrap(),
            1
        );
        let replay = record(&mut conn, 1, 21, AgeVerification, 0);
        let batch = scan(&conn, 1, 2_592_001, 500);
        let after = history(&conn, 1, 21);
        assert_eq!(
            (replay, batch.candidates.len(), after.len()),
            (Err(RepoError::CorruptRow), 0, 2)
        );
        assert_eq!(after, before);
        assert_eq!(load(&conn, 1, 21), Ok(None));

        // Orphan history must not block an unrelated key in either dimension.
        assert_eq!(record(&mut conn, 1, 22, AgeVerification, 0), Ok(true));
        assert_eq!(record(&mut conn, 2, 21, AgeVerification, 0), Ok(true));
        assert_eq!(history(&conn, 1, 22).len(), 1);
        assert_eq!(history(&conn, 2, 21).len(), 1);
    }

    #[test]
    fn constraint_failures_and_ignored_writes_leave_both_tables_unchanged() {
        let mut conn = db();
        record(&mut conn, 1, 2, General, 0).unwrap();
        let before = get(&conn, 1, 2);
        for (sql, drop_sql) in [
            ("CREATE TRIGGER block BEFORE INSERT ON ticket_retention_history BEGIN SELECT RAISE(ABORT,'SQL_SENTINEL'); END;", "DROP TRIGGER block;"),
            ("CREATE TRIGGER block BEFORE INSERT ON ticket_retention_history BEGIN SELECT RAISE(IGNORE); END;", "DROP TRIGGER block;"),
        ] {
            conn.execute_batch(sql).unwrap();
            assert_eq!(record(&mut conn, 1, 3, General, 0), Err(RepoError::Storage));
            assert_eq!(load(&conn, 1, 3), Ok(None));
            assert_eq!(reclassify(&mut conn, &before, Sensitive, 1), Err(RepoError::Storage));
            assert_eq!(set_hold(&mut conn, &before, true, 1), Err(RepoError::Storage));
            assert_eq!(get(&conn, 1, 2), before);
            assert_eq!(history(&conn, 1, 2).len(), 1);
            conn.execute_batch(drop_sql).unwrap();
        }
        conn.execute_batch("CREATE TRIGGER block BEFORE UPDATE ON ticket_retention_facts BEGIN SELECT RAISE(IGNORE); END;").unwrap();
        assert_eq!(
            set_hold(&mut conn, &before, true, 1),
            Err(RepoError::Storage)
        );
        assert_eq!(history(&conn, 1, 2).len(), 1);
        conn.execute_batch("DROP TRIGGER block; CREATE TRIGGER block BEFORE INSERT ON ticket_retention_facts BEGIN SELECT RAISE(IGNORE); END;").unwrap();
        assert_eq!(record(&mut conn, 1, 3, General, 0), Err(RepoError::Storage));
        assert!(history(&conn, 1, 3).is_empty());
        conn.execute_batch("DROP TRIGGER block;").unwrap();
        assert_eq!(set_hold(&mut conn, &before, true, 1), Ok(true));
    }

    #[test]
    fn corrupt_rows_are_identified_without_admitting_or_repairing_them() {
        let mut conn = db();
        for id in 1..=13 {
            record(&mut conn, 1, id, AgeVerification, 0).unwrap();
        }
        let stale = get(&conn, 1, 1);
        conn.execute_batch(
            "UPDATE ticket_retention_facts SET category='RAW_SENTINEL' WHERE ticket='1';
            UPDATE ticket_retention_facts SET closed_at=x'ff' WHERE ticket='2';
            UPDATE ticket_retention_facts SET legal_hold=2 WHERE ticket='3';
            UPDATE ticket_retention_facts SET hold_set_at=0 WHERE ticket='4';
            UPDATE ticket_retention_facts SET legal_hold=1 WHERE ticket='5';
            UPDATE ticket_retention_facts SET legal_hold=1,hold_set_at=-1 WHERE ticket='6';
            UPDATE ticket_retention_facts SET legal_hold=1,hold_set_at=1 WHERE ticket='7';
            UPDATE ticket_retention_history SET new_category='general' WHERE ticket='8';
            UPDATE ticket_retention_history SET changed_at=-1 WHERE ticket='9';
            UPDATE ticket_retention_facts SET ticket='010' WHERE ticket='10';
            UPDATE ticket_retention_facts SET ticket=x'3131' WHERE ticket='11';
            UPDATE ticket_retention_facts SET ticket=CAST(x'ff' AS TEXT) WHERE ticket='12';",
        )
        .unwrap();
        assert_eq!(load(&conn, 1, 1), Err(RepoError::CorruptRow));
        assert_eq!(
            reclassify(&mut conn, &stale, General, 1),
            Err(RepoError::CorruptRow)
        );
        assert_eq!(
            record(&mut conn, 1, 1, General, 0),
            Err(RepoError::CorruptRow)
        );
        let batch = scan(&conn, 1, 2_592_001, 500);
        assert_eq!(batch.candidates[0].observed.ticket, 13);
        assert_eq!(batch.candidates.len(), 1);
        let mut keys: Vec<_> = batch
            .corrupt
            .into_iter()
            .map(|k| (k.guild, k.ticket, k.ticket_is_text))
            .collect();
        keys.sort();
        let expected = [
            (b"010".as_slice(), true),
            (b"1", true),
            (b"11", false),
            (b"2", true),
            (b"3", true),
            (b"4", true),
            (b"5", true),
            (b"6", true),
            (b"7", true),
            (b"8", true),
            (b"9", true),
            (b"\xff", true),
        ];
        assert_eq!(keys, expected.map(|(key, text)| (1, key.to_vec(), text)));
        assert_eq!(
            conn.query_row("SELECT count(*) FROM ticket_retention_facts", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            13
        );
    }

    #[test]
    fn canonical_ticket_ids_reject_even_when_history_matches() {
        let conn = db();
        let long = "9".repeat(10_000);
        for key in [
            "",
            "0",
            "+1",
            "01",
            " 1",
            "18446744073709551616",
            long.as_str(),
        ] {
            conn.execute(
                "INSERT INTO ticket_retention_facts VALUES('1',?1,'general',0,0,NULL)",
                [key],
            )
            .unwrap();
            conn.execute("INSERT INTO ticket_retention_history (guild,ticket,old_category,new_category,changed_at) VALUES('1',?1,NULL,'general',0)", [key]).unwrap();
        }
        let batch = scan(&conn, 1, i64::MAX, 500);
        assert!(batch.candidates.is_empty());
        assert_eq!(batch.corrupt.len(), 7);
    }

    #[test]
    fn cap_is_a_bounded_guild_page_and_due_reads_only() {
        let mut conn = db();
        for id in 1..=501 {
            record(&mut conn, 1, id, AgeVerification, 0).unwrap();
        }
        record(&mut conn, 2, 800, AgeVerification, i64::MIN).unwrap();
        conn.execute_batch("PRAGMA query_only=ON;").unwrap();
        for (limit, count, last) in [
            (0, 0, None),
            (499, 499, Some(499)),
            (500, 500, Some(500)),
            (501, 500, Some(500)),
            (usize::MAX, 500, Some(500)),
        ] {
            let mut lookups = 0;
            let batch = due(&conn, 1, 2_592_001, limit, &settings("live"), |guild, _| {
                assert_eq!(guild, 1);
                lookups += 1;
                Some(EMPTY_HISTORY)
            })
            .unwrap();
            assert_eq!(lookups, count);
            assert_eq!(batch.candidates.len(), count);
            assert_eq!(batch.candidates.last().map(|c| c.observed.ticket), last);
        }
        assert_eq!(
            conn.query_row("SELECT count(*) FROM ticket_retention_facts", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            502
        );
    }

    #[test]
    fn expiry_boundaries_and_policy_history_are_used() {
        let mut conn = db();
        for (ticket, category, expires) in [
            (1, AgeVerification, 2_592_000),
            (2, Sensitive, 7_776_000),
            (3, General, 31_536_000),
            (4, Moderation, 94_608_100),
            (5, BanLinked, 157_680_200),
        ] {
            record(&mut conn, ticket, ticket, category, 0).unwrap();
            let facts = |guild, key| {
                assert_eq!((guild, key), (ticket, ticket));
                Some(MemberHistory {
                    last_sanction_at: Some(100),
                    last_event_at: Some(100),
                    ban_lifted_at: Some(200),
                    ..EMPTY_HISTORY
                })
            };
            let settings = settings("live");
            assert!(due(&conn, ticket, expires, 1, &settings, facts)
                .unwrap()
                .candidates
                .is_empty());
            let batch = due(&conn, ticket, expires + 1, 1, &settings, facts).unwrap();
            assert_eq!(
                batch.candidates,
                vec![Candidate {
                    observed: get(&conn, ticket, ticket),
                    expires_at: expires
                }]
            );
        }
    }

    #[test]
    fn hold_ban_missing_and_clock_outcomes_fail_closed() {
        let mut conn = db();
        for (id, category) in [
            (1, AgeVerification),
            (2, General),
            (3, General),
            (4, Moderation),
            (5, BanLinked),
            (6, General),
            (7, General),
            (8, Moderation),
            (9, General),
            (10, Moderation),
        ] {
            record(&mut conn, 1, id, category, 0).unwrap();
        }
        let old = get(&conn, 1, 1);
        set_hold(&mut conn, &old, true, 1).unwrap();
        let old = get(&conn, 1, 9);
        reclassify(&mut conn, &old, AgeVerification, 63_072_002).unwrap();
        let history = |_, id| match id {
            1 | 2 => Some(MemberHistory {
                ban_active: true,
                ..EMPTY_HISTORY
            }),
            3 => None,
            6 => Some(MemberHistory {
                last_event_at: Some(63_072_002),
                ..EMPTY_HISTORY
            }),
            8 => Some(MemberHistory {
                last_sanction_at: Some(2),
                last_event_at: Some(1),
                ..EMPTY_HISTORY
            }),
            10 => Some(MemberHistory {
                last_sanction_at: Some(0),
                last_event_at: Some(0),
                ..EMPTY_HISTORY
            }),
            _ => Some(EMPTY_HISTORY),
        };
        for (now, reductions) in [(63_071_999, 0), (63_072_000, 1), (63_072_001, 2)] {
            let b = due(&conn, 1, now, 500, &settings("live"), history).unwrap();
            assert_eq!(
                (b.held, b.history_missing, b.clock_anomalies, b.reductions),
                (1, 4, 2, reductions)
            );
            assert_eq!(b.candidates.len(), 1);
            assert_eq!(b.candidates[0].observed.ticket, 7);
        }
        let b = due(&conn, 1, 63_072_001, 1, &settings("live"), |_, _| None).unwrap();
        assert_eq!((b.held, b.history_missing), (1, 0));
    }

    #[test]
    fn stale_candidate_no_longer_due_under_new_facts_and_order_is_expiry_then_id() {
        let mut conn = db();
        for (ticket, category) in [(10, AgeVerification), (3, AgeVerification), (2, General)] {
            record(&mut conn, 1, ticket, category, 0).unwrap();
        }
        let b = scan(&conn, 1, 31_536_001, 500);
        assert_eq!(
            b.candidates
                .iter()
                .map(|c| c.observed.ticket)
                .collect::<Vec<_>>(),
            [3, 10, 2]
        );
        let old = b.candidates[0].observed;
        assert_eq!(set_hold(&mut conn, &old, true, 31_536_001), Ok(true));
        assert_eq!(
            set_hold(&mut conn, &old, false, 31_536_001),
            Err(RepoError::Conflict)
        );
        let b = scan(&conn, 1, 31_536_001, 500);
        assert_eq!(
            b.candidates
                .iter()
                .map(|c| c.observed.ticket)
                .collect::<Vec<_>>(),
            [10, 2]
        );
        assert_eq!(b.held, 1);
    }

    #[test]
    fn mode_off_never_reads_and_shadow_marks_same_candidates() {
        let conn = Connection::open_in_memory().unwrap();
        let oversized = "?".repeat(10_000);
        for raw in [
            None,
            Some(""),
            Some("off"),
            Some("MODE_SENTINEL"),
            Some(oversized.as_str()),
        ] {
            let s = Settings::parse(|key| {
                if key == "TICKET_RET_MODE" {
                    raw.map(str::to_owned)
                } else {
                    None
                }
            })
            .unwrap();
            assert_eq!(s.mode(), Mode::Off);
            let b = due(&conn, 1, i64::MAX, 500, &s, |_, _| {
                panic!("unexpected lookup")
            })
            .unwrap();
            assert_eq!((b.mode, b.candidates.len()), (Mode::Off, 0));
        }
        assert!(due(&conn, 1, i64::MAX, 0, &settings("live"), |_, _| panic!(
            "unexpected lookup"
        ))
        .unwrap()
        .candidates
        .is_empty());
        let mut conn = db();
        record(&mut conn, 1, 2, AgeVerification, 0).unwrap();
        for (raw, mode) in [(" SHADOW ", Mode::Shadow), (" LiVe ", Mode::Live)] {
            let b = due(&conn, 1, 2_592_001, 500, &settings(raw), |_, _| {
                Some(EMPTY_HISTORY)
            })
            .unwrap();
            assert_eq!((b.mode, b.candidates[0].observed.ticket), (mode, 2));
        }
    }

    #[test]
    fn settings_refuse_bad_values_with_key_only() {
        for (key, raw) in [
            ("TICKET_RET_AGE_DAYS", "VALUE_SENTINEL"),
            ("TICKET_RET_GENERAL_DAYS", "29"),
            ("TICKET_RET_AGE_DAYS", "366"),
            ("TICKET_RET_MODERATION_CAP_YEARS", "2"),
            ("TICKET_RET_TIER_DAYS", "29"),
            ("TICKET_RET_BAN_TAIL_YEARS", "16"),
            ("TICKET_RET_SENSITIVE_DAYS", "731"),
            ("TICKET_RET_MODERATION_YEARS", "11"),
        ] {
            let e = Settings::parse(|k| (k == key).then(|| raw.to_owned())).unwrap_err();
            assert_eq!(e.key(), key);
            assert!(!format!("{e:?} {e}").contains("VALUE_SENTINEL"));
        }
        let huge = "9".repeat(10_000);
        assert_eq!(
            Settings::parse(|k| (k == "TICKET_RET_AGE_DAYS").then(|| huge.clone()))
                .unwrap_err()
                .key(),
            "TICKET_RET_AGE_DAYS"
        );
        for (raw, expires) in [("1", 86_400), ("365", 31_536_000)] {
            let s = Settings::parse(|key| match key {
                "TICKET_RET_MODE" => Some("live".to_owned()),
                "TICKET_RET_AGE_DAYS" => Some(raw.to_owned()),
                _ => None,
            })
            .unwrap();
            let mut conn = db();
            record(&mut conn, 1, 1, AgeVerification, 0).unwrap();
            assert_eq!(
                due(&conn, 1, expires + 1, 1, &s, |_, _| Some(EMPTY_HISTORY))
                    .unwrap()
                    .candidates[0]
                    .expires_at,
                expires
            );
        }
    }

    #[test]
    fn invalid_ids_codes_and_diagnostics_are_redacted() {
        let mut conn = db();
        for (g, t) in [(0, 1), (1, 0), (0, 0)] {
            assert_eq!(
                record(&mut conn, g, t, General, 0),
                Err(RepoError::InvalidInput)
            );
            assert_eq!(load(&conn, g, t), Err(RepoError::InvalidInput));
        }
        assert!(matches!(
            due(&conn, 0, 0, 0, &settings("off"), |_, _| None),
            Err(RepoError::InvalidInput)
        ));
        use RepoError::*;
        for (e, expected) in [
            (InvalidInput, "invalid_input"),
            (Conflict, "conflict"),
            (CorruptRow, "corrupt_row"),
            (Storage, "storage"),
        ] {
            match e {
                InvalidInput | Conflict | CorruptRow | Storage => {}
            }
            assert_eq!(e.code(), expected);
            assert_eq!(e.to_string(), expected);
        }
        let guild = 987_654_321_987_654_321;
        let id = 123_456_789_123_456_789;
        record(&mut conn, guild, id, AgeVerification, 0).unwrap();
        let row = get(&conn, guild, id);
        conn.execute(
            "INSERT INTO ticket_retention_facts VALUES(?1,'RAW_SENTINEL','general',0,0,NULL)",
            [guild.to_string()],
        )
        .unwrap();
        let b = scan(&conn, guild, 2_592_001, 500);
        conn.execute_batch("CREATE TRIGGER fail BEFORE INSERT ON ticket_retention_history BEGIN SELECT RAISE(ABORT,'SQL_SENTINEL'); END;").unwrap();
        let e = set_hold(&mut conn, &row, true, 1).unwrap_err();
        let s = format!("{row:?} {b:?} {:?} {e:?} {e}", b.corrupt[0]);
        for forbidden in [
            guild.to_string(),
            id.to_string(),
            "SQL_SENTINEL".to_owned(),
            "RAW_SENTINEL".to_owned(),
            format!("{:?}", b"RAW_SENTINEL"),
        ] {
            assert!(!s.contains(&forbidden));
        }
    }

    #[test]
    fn seeded_transition_model_agrees_with_repository() {
        let mut conn = db();
        let mut seed = 0x7257_aabb_2510_6752u64;
        let mut model = [[(AgeVerification, None, 1usize); 8]; 2];
        for g in 1..=2 {
            for id in 1..=8 {
                assert_eq!(record(&mut conn, g, id, AgeVerification, 0), Ok(true));
            }
        }
        for at in 1..=2_000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let g = ((seed >> 33) % 2) as usize;
            let id = ((seed >> 37) % 8) as usize;
            let old = get(&conn, g as u64 + 1, id as u64 + 1);
            let (category, held, events) = &mut model[g][id];
            let changed = match (seed >> 42) % 4 {
                op @ (0 | 1) => {
                    let next = if op == 0 { Some(at) } else { None };
                    let changed = held.is_some() != next.is_some();
                    assert_eq!(set_hold(&mut conn, &old, next.is_some(), at), Ok(changed));
                    if changed {
                        *held = next;
                    }
                    changed
                }
                op => {
                    let next = if op == 2 { General } else { AgeVerification };
                    let changed = *category != next;
                    assert_eq!(reclassify(&mut conn, &old, next, at), Ok(changed));
                    *category = next;
                    changed
                }
            };
            if changed {
                *events += 1;
                assert_eq!(
                    set_hold(&mut conn, &old, false, at),
                    Err(RepoError::Conflict)
                );
            }
            if at % 19 == 0 {
                let b = scan(&conn, g as u64 + 1, 3_000_000, 500);
                let expected: Vec<_> = model[g]
                    .iter()
                    .enumerate()
                    .filter(|(_, (c, h, _))| *c == AgeVerification && h.is_none())
                    .map(|(i, _)| i as u64 + 1)
                    .collect();
                assert_eq!(
                    b.candidates
                        .iter()
                        .map(|c| c.observed.ticket)
                        .collect::<Vec<_>>(),
                    expected
                );
            }
        }
        for (g, rows) in model.iter().enumerate() {
            for (i, &(category, held, events)) in rows.iter().enumerate() {
                let (g, t) = (g as u64 + 1, i as u64 + 1);
                let s = get(&conn, g, t);
                assert_eq!((s.category, s.held_at), (category, held));
                assert_eq!(history(&conn, g, t).len(), events);
            }
        }
    }
}
