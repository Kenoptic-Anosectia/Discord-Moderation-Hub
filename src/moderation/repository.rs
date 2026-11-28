//! SQLite persistence for moderation cases (MO1).
//!
//! One row per case in `mod_cases` inside the shared core database, opened through
//! `storage::open` and versioned through `storage::migrate` under the feature name
//! [`FEATURE`]. Holds no Discord types and reads no clock: the caller passes ids and `now`.
//! EVERY query is scoped by guild, so a case of another guild is invisible to every function.
//! The module only records; it never performs a moderation action.

use super::policy::{Action, MAX_TIMEOUT_SECS};
use crate::storage::{self, Migration, StorageError};
use rusqlite::types::Value;
use rusqlite::{params, Connection, TransactionBehavior};
use std::path::PathBuf;

/// Feature name used with `storage::migrate`.
pub const FEATURE: &str = "moderation";

/// Most rows one `list_for_target` call returns, whatever limit the caller asks for.
pub const MAX_LIST: u32 = 100;

const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    sql: "CREATE TABLE mod_cases (\
          id INTEGER PRIMARY KEY AUTOINCREMENT, \
          guild TEXT NOT NULL, target TEXT NOT NULL, actor TEXT NOT NULL, \
          action TEXT NOT NULL, reason TEXT NOT NULL, duration_secs INTEGER, \
          created_at INTEGER NOT NULL, expires_at INTEGER, status TEXT NOT NULL);\
          CREATE INDEX mod_cases_guild_target ON mod_cases (guild, target);",
}];

const COLUMNS: &str =
    "id, guild, target, actor, action, reason, duration_secs, created_at, expires_at, status";

/// Stable error codes. Never carries SQL text, reason text, ids or paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoError {
    /// A guild, target or actor id was zero.
    InvalidId,
    /// The action text is not one of the six codes.
    InvalidAction,
    /// The status text is not `open`, `closed` or `expired`.
    InvalidStatus,
    /// The duration cannot be stored (larger than SQLite's signed 64-bit integer).
    InvalidDuration,
    /// A stored action text is not one of the six codes.
    UnknownAction,
    /// A stored status text is not one of the three statuses.
    UnknownStatus,
    /// A stored column has the wrong type or an impossible value.
    CorruptRow,
    /// Underlying storage failure (code from the storage layer).
    Storage(StorageError),
}

impl RepoError {
    pub fn code(&self) -> &'static str {
        match self {
            RepoError::InvalidId => "invalid_id",
            RepoError::InvalidAction => "invalid_action",
            RepoError::InvalidStatus => "invalid_status",
            RepoError::InvalidDuration => "invalid_duration",
            RepoError::UnknownAction => "unknown_action",
            RepoError::UnknownStatus => "unknown_status",
            RepoError::CorruptRow => "corrupt_row",
            RepoError::Storage(e) => e.code(),
        }
    }
}

impl std::fmt::Display for RepoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for RepoError {}

impl From<StorageError> for RepoError {
    fn from(e: StorageError) -> Self {
        RepoError::Storage(e)
    }
}

impl From<rusqlite::Error> for RepoError {
    fn from(_: rusqlite::Error) -> Self {
        RepoError::Storage(StorageError::Sqlite)
    }
}

/// Where a case stands. Codes are stable lower-case words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Open,
    Closed,
    Expired,
}

impl Status {
    pub fn code(&self) -> &'static str {
        match self {
            Status::Open => "open",
            Status::Closed => "closed",
            Status::Expired => "expired",
        }
    }

    /// Exact lower-case code only.
    pub fn parse(text: &str) -> Option<Status> {
        [Status::Open, Status::Closed, Status::Expired]
            .into_iter()
            .find(|s| s.code() == text)
    }
}

/// A case to record. `action` and `status` are codes, re-validated by [`Repository::open_case`].
#[derive(Clone, PartialEq, Eq)]
pub struct NewCase {
    pub guild: u64,
    pub target: u64,
    pub actor: u64,
    pub action: String,
    pub reason: String,
    pub duration_secs: Option<u64>,
    pub created_at: i64,
    pub status: String,
}

impl std::fmt::Debug for NewCase {
    // The reason is free text from a moderator: show only its length.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewCase")
            .field("guild", &self.guild)
            .field("target", &self.target)
            .field("actor", &self.actor)
            .field("action", &self.action)
            .field("reason_chars", &self.reason.chars().count())
            .field("duration_secs", &self.duration_secs)
            .field("created_at", &self.created_at)
            .field("status", &self.status)
            .finish()
    }
}

/// A stored case, read back and fully validated.
#[derive(Clone, PartialEq, Eq)]
pub struct Case {
    pub id: i64,
    pub guild: u64,
    pub target: u64,
    pub actor: u64,
    pub action: Action,
    pub reason: String,
    pub duration_secs: Option<u64>,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub status: Status,
}

impl std::fmt::Debug for Case {
    // The reason is free text from a moderator: show only its length.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Case")
            .field("id", &self.id)
            .field("guild", &self.guild)
            .field("target", &self.target)
            .field("actor", &self.actor)
            .field("action", &self.action)
            .field("reason_chars", &self.reason.chars().count())
            .field("duration_secs", &self.duration_secs)
            .field("created_at", &self.created_at)
            .field("expires_at", &self.expires_at)
            .field("status", &self.status)
            .finish()
    }
}

/// Applies the moderation migrations (idempotent). Returns the resulting schema version.
pub fn migrate(conn: &mut Connection) -> Result<u32, RepoError> {
    Ok(storage::migrate(conn, FEATURE, MIGRATIONS)?)
}

fn int(v: Value) -> Result<i64, RepoError> {
    match v {
        Value::Integer(i) => Ok(i),
        _ => Err(RepoError::CorruptRow),
    }
}

fn opt_int(v: Value) -> Result<Option<i64>, RepoError> {
    match v {
        Value::Null => Ok(None),
        other => int(other).map(Some),
    }
}

fn text(v: Value) -> Result<String, RepoError> {
    match v {
        Value::Text(t) => Ok(t),
        _ => Err(RepoError::CorruptRow),
    }
}

/// A stored id: canonical decimal text of a non-zero `u64` (no sign, no leading zeros).
fn id_text(v: Value) -> Result<u64, RepoError> {
    let t = text(v)?;
    match t.parse::<u64>() {
        Ok(n) if n != 0 && n.to_string() == t => Ok(n),
        _ => Err(RepoError::CorruptRow),
    }
}

/// Turns one raw row (columns in [`COLUMNS`] order) into a validated [`Case`].
fn decode(row: Vec<Value>) -> Result<Case, RepoError> {
    let [id, guild, target, actor, action, reason, duration, created_at, expires_at, status]: [Value; 10] =
        row.try_into().map_err(|_| RepoError::CorruptRow)?;
    let duration_secs = match opt_int(duration)? {
        None => None,
        Some(d) => Some(u64::try_from(d).map_err(|_| RepoError::CorruptRow)?),
    };
    Ok(Case {
        id: int(id)?,
        guild: id_text(guild)?,
        target: id_text(target)?,
        actor: id_text(actor)?,
        action: Action::parse(&text(action)?).ok_or(RepoError::UnknownAction)?,
        reason: text(reason)?,
        duration_secs,
        created_at: int(created_at)?,
        expires_at: opt_int(expires_at)?,
        status: Status::parse(&text(status)?).ok_or(RepoError::UnknownStatus)?,
    })
}

fn nonzero(id: u64) -> Result<(), RepoError> {
    if id == 0 {
        Err(RepoError::InvalidId)
    } else {
        Ok(())
    }
}

/// Runs a `SELECT {COLUMNS} ...` and decodes every row; one bad row fails the whole read.
fn select_cases(
    conn: &Connection,
    sql: &str,
    args: &[&dyn rusqlite::ToSql],
) -> Result<Vec<Case>, RepoError> {
    let mut stmt = conn.prepare(sql)?;
    let raw = stmt
        .query_map(args, |r| {
            (0..10)
                .map(|i| r.get::<_, Value>(i))
                .collect::<Result<Vec<_>, _>>()
        })?
        .collect::<Result<Vec<_>, _>>()?;
    raw.into_iter().map(decode).collect()
}

/// Moderation case store over one core-database connection.
#[derive(Debug)]
pub struct Repository {
    conn: Connection,
}

impl Repository {
    /// Opens the core database (refusing `reserved` paths) and applies the migrations.
    pub fn open(path: &str, reserved: &[PathBuf]) -> Result<Self, RepoError> {
        Self::new(storage::open(path, reserved)?)
    }

    /// Applies the moderation migrations to an already opened connection.
    pub fn new(mut conn: Connection) -> Result<Self, RepoError> {
        migrate(&mut conn)?;
        Ok(Self { conn })
    }

    /// Records a case and returns its id (monotonic, never reused).
    ///
    /// Re-validates ids, action, status and duration itself; nothing is written on refusal.
    /// A Timeout needs 1..=`MAX_TIMEOUT_SECS` seconds and every other action takes none
    /// (`InvalidDuration`). The reason is stored as given (no length or content check here;
    /// that is the policy's job).
    /// `expires_at` is set only for a timeout with a duration: `created_at + duration`,
    /// saturating at the `i64` limits.
    pub fn open_case(&mut self, new: &NewCase) -> Result<i64, RepoError> {
        nonzero(new.guild)?;
        nonzero(new.target)?;
        nonzero(new.actor)?;
        let action = Action::parse(&new.action).ok_or(RepoError::InvalidAction)?;
        let status = Status::parse(&new.status).ok_or(RepoError::InvalidStatus)?;
        let duration = match new.duration_secs {
            None => None,
            Some(d) => Some(i64::try_from(d).map_err(|_| RepoError::InvalidDuration)?),
        };
        // A timeout needs 1..=28 days (so it always has an expiry); nothing else takes one.
        let expires_at = match (action, duration) {
            (Action::Timeout, Some(d)) if (1..=MAX_TIMEOUT_SECS as i64).contains(&d) => {
                Some(new.created_at.saturating_add(d))
            }
            (Action::Timeout, _) | (_, Some(_)) => return Err(RepoError::InvalidDuration),
            (_, None) => None,
        };
        // One INSERT statement: it either adds the whole row or nothing.
        self.conn.execute(
            "INSERT INTO mod_cases (guild, target, actor, action, reason, duration_secs, \
             created_at, expires_at, status) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                new.guild.to_string(),
                new.target.to_string(),
                new.actor.to_string(),
                action.code(),
                new.reason,
                duration,
                new.created_at,
                expires_at,
                status.code(),
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// One case of `guild`, or `Ok(None)` when there is none (including another guild's).
    /// A stored row that cannot be read back exactly is an error, never a default.
    pub fn get(&self, guild: u64, id: i64) -> Result<Option<Case>, RepoError> {
        nonzero(guild)?;
        let sql = format!("SELECT {COLUMNS} FROM mod_cases WHERE guild = ?1 AND id = ?2");
        let rows = select_cases(&self.conn, &sql, &[&guild.to_string(), &id])?;
        Ok(rows.into_iter().next())
    }

    /// Up to `limit` (at most [`MAX_LIST`]) cases of `target` in `guild`, newest first.
    pub fn list_for_target(
        &self,
        guild: u64,
        target: u64,
        limit: u32,
    ) -> Result<Vec<Case>, RepoError> {
        nonzero(guild)?;
        nonzero(target)?;
        let sql = format!(
            "SELECT {COLUMNS} FROM mod_cases WHERE guild = ?1 AND target = ?2 \
             ORDER BY id DESC LIMIT ?3"
        );
        select_cases(
            &self.conn,
            &sql,
            &[
                &guild.to_string(),
                &target.to_string(),
                &i64::from(limit.min(MAX_LIST)),
            ],
        )
    }

    /// `open` -> `closed`, exactly once. `Ok(false)` when there is no such open case in
    /// `guild`. The schema has no closed-at column, so `_now` is accepted but not stored.
    /// A corrupt row is reported as an error and left as it is.
    pub fn close_case(&mut self, guild: u64, id: i64, _now: i64) -> Result<bool, RepoError> {
        nonzero(guild)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let sql = format!("SELECT {COLUMNS} FROM mod_cases WHERE guild = ?1 AND id = ?2");
        let guild_text = guild.to_string();
        let Some(case) = select_cases(&tx, &sql, &[&guild_text, &id])?
            .into_iter()
            .next()
        else {
            return Ok(false);
        };
        if case.status != Status::Open {
            return Ok(false);
        }
        let changed = tx.execute(
            "UPDATE mod_cases SET status = 'closed' \
             WHERE guild = ?1 AND id = ?2 AND status = 'open'",
            params![guild_text, id],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    /// Marks open timeouts of `guild` whose `expires_at <= now` as `expired`; returns the count.
    pub fn expire_due(&mut self, guild: u64, now: i64) -> Result<u32, RepoError> {
        nonzero(guild)?;
        let changed = self.conn.execute(
            "UPDATE mod_cases SET status = 'expired' \
             WHERE guild = ?1 AND action = 'timeout' AND status = 'open' \
             AND typeof(expires_at) = 'integer' AND expires_at <= ?2",
            params![guild.to_string(), now],
        )?;
        Ok(u32::try_from(changed).unwrap_or(u32::MAX))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUILD: u64 = 1_000_001;
    const OTHER_GUILD: u64 = 1_000_002;
    const TARGET: u64 = 2_000_001;
    const OTHER_TARGET: u64 = 2_000_002;
    const ACTOR: u64 = 3_000_001;
    const SENTINEL: &str = "SENTINEL-REASON-5521";

    fn scratch(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("mo1-tests")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("core.sqlite")
    }

    fn mem() -> Repository {
        Repository::open(":memory:", &[]).unwrap()
    }

    fn case(guild: u64, target: u64, action: Action) -> NewCase {
        NewCase {
            guild,
            target,
            actor: ACTOR,
            action: action.code().to_string(),
            reason: "spam".to_string(),
            duration_secs: None,
            created_at: 1_700_000_000,
            status: "open".to_string(),
        }
    }

    fn timeout(guild: u64, target: u64, created_at: i64, secs: u64) -> NewCase {
        NewCase {
            duration_secs: Some(secs),
            created_at,
            ..case(guild, target, Action::Timeout)
        }
    }

    fn count(repo: &Repository) -> i64 {
        repo.conn
            .query_row("SELECT COUNT(*) FROM mod_cases", [], |r| r.get(0))
            .unwrap()
    }

    fn raw(repo: &Repository, sql: &str) {
        repo.conn.execute_batch(sql).unwrap();
    }

    fn status_of(repo: &Repository, guild: u64, id: i64) -> Status {
        repo.get(guild, id).unwrap().unwrap().status
    }

    // ---- schema and migration ----

    #[test]
    fn the_table_has_the_columns_the_plan_names() {
        let repo = mem();
        let mut stmt = repo.conn.prepare("PRAGMA table_info(mod_cases)").unwrap();
        let cols: Vec<(String, String, bool)> = stmt
            .query_map([], |r| Ok((r.get(1)?, r.get(2)?, r.get::<_, i64>(3)? == 1)))
            .unwrap()
            .map(|c| c.unwrap())
            .collect();
        let expect = [
            ("id", "INTEGER", false),
            ("guild", "TEXT", true),
            ("target", "TEXT", true),
            ("actor", "TEXT", true),
            ("action", "TEXT", true),
            ("reason", "TEXT", true),
            ("duration_secs", "INTEGER", false),
            ("created_at", "INTEGER", true),
            ("expires_at", "INTEGER", false),
            ("status", "TEXT", true),
        ];
        let got: Vec<(&str, &str, bool)> = cols
            .iter()
            .map(|(a, b, c)| (a.as_str(), b.as_str(), *c))
            .collect();
        assert_eq!(got, expect);
    }

    #[test]
    fn there_is_an_index_on_guild_and_target() {
        let repo = mem();
        let cols: Vec<String> = repo
            .conn
            .prepare("PRAGMA index_info(mod_cases_guild_target)")
            .unwrap()
            .query_map([], |r| r.get(2))
            .unwrap()
            .map(|c| c.unwrap())
            .collect();
        assert_eq!(cols, ["guild", "target"]);
    }

    #[test]
    fn migrating_twice_is_idempotent_and_reports_version_one() {
        let mut conn = storage::open(":memory:", &[]).unwrap();
        assert_eq!(migrate(&mut conn).unwrap(), 1);
        conn.execute(
            "INSERT INTO mod_cases (guild, target, actor, action, reason, created_at, status) \
             VALUES ('1','2','3','warn','r',0,'open')",
            [],
        )
        .unwrap();
        assert_eq!(migrate(&mut conn).unwrap(), 1);
        assert_eq!(migrate(&mut conn).unwrap(), 1);
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM mod_cases", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "re-running the migration must keep the data");
        let v: i64 = conn
            .query_row(
                "SELECT version FROM schema_versions WHERE feature = 'moderation'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(v, 1);
    }

    #[test]
    fn a_newer_stored_schema_is_refused_with_a_stable_code() {
        let mut conn = storage::open(":memory:", &[]).unwrap();
        migrate(&mut conn).unwrap();
        conn.execute(
            "UPDATE schema_versions SET version = 9 WHERE feature = 'moderation'",
            [],
        )
        .unwrap();
        let err = migrate(&mut conn).unwrap_err();
        assert_eq!(err, RepoError::Storage(StorageError::StoredVersionNewer));
        assert_eq!(err.code(), "stored_version_newer");
    }

    #[test]
    fn cases_survive_closing_and_reopening_the_file() {
        let path = scratch("reopen");
        let p = path.to_str().unwrap();
        let id = {
            let mut repo = Repository::open(p, &[]).unwrap();
            repo.open_case(&case(GUILD, TARGET, Action::Warn)).unwrap()
        };
        let mut repo = Repository::open(p, &[]).unwrap();
        let got = repo.get(GUILD, id).unwrap().unwrap();
        assert_eq!(
            (got.id, got.guild, got.target, got.action),
            (id, GUILD, TARGET, Action::Warn)
        );
        assert_eq!(
            repo.open_case(&case(GUILD, TARGET, Action::Note)).unwrap(),
            id + 1
        );
    }

    #[test]
    fn the_shared_opener_still_refuses_a_reserved_path() {
        let path = scratch("reserved");
        let err =
            Repository::open(path.to_str().unwrap(), std::slice::from_ref(&path)).unwrap_err();
        assert_eq!(err, RepoError::Storage(StorageError::ReservedPath));
    }

    // ---- ids ----

    #[test]
    fn ids_start_at_one_and_increase() {
        let mut repo = mem();
        let ids: Vec<i64> = (0..4)
            .map(|_| repo.open_case(&case(GUILD, TARGET, Action::Warn)).unwrap())
            .collect();
        assert_eq!(ids, [1, 2, 3, 4]);
    }

    #[test]
    fn an_id_is_never_reused_after_the_last_row_is_deleted() {
        let mut repo = mem();
        repo.open_case(&case(GUILD, TARGET, Action::Warn)).unwrap();
        let last = repo.open_case(&case(GUILD, TARGET, Action::Warn)).unwrap();
        raw(&repo, &format!("DELETE FROM mod_cases WHERE id = {last}"));
        assert_eq!(
            repo.open_case(&case(GUILD, TARGET, Action::Warn)).unwrap(),
            last + 1
        );
        raw(&repo, "DELETE FROM mod_cases");
        assert_eq!(
            repo.open_case(&case(GUILD, TARGET, Action::Warn)).unwrap(),
            last + 2
        );
    }

    #[test]
    fn an_id_is_never_reused_after_a_delete_and_reopen_of_the_file() {
        let path = scratch("monotonic-reopen");
        let p = path.to_str().unwrap();
        let last = {
            let mut repo = Repository::open(p, &[]).unwrap();
            let id = repo.open_case(&case(GUILD, TARGET, Action::Warn)).unwrap();
            raw(&repo, "DELETE FROM mod_cases");
            id
        };
        let mut repo = Repository::open(p, &[]).unwrap();
        assert_eq!(
            repo.open_case(&case(GUILD, TARGET, Action::Warn)).unwrap(),
            last + 1
        );
    }

    // ---- open_case and get ----

    #[test]
    fn a_case_round_trips_every_field() {
        let mut repo = mem();
        let mut new = timeout(GUILD, TARGET, 1_700_000_000, 3600);
        new.reason = "line one\nline two — ünï 🙂".to_string();
        let id = repo.open_case(&new).unwrap();
        let got = repo.get(GUILD, id).unwrap().unwrap();
        assert_eq!(
            got,
            Case {
                id,
                guild: GUILD,
                target: TARGET,
                actor: ACTOR,
                action: Action::Timeout,
                reason: new.reason.clone(),
                duration_secs: Some(3600),
                created_at: 1_700_000_000,
                expires_at: Some(1_700_003_600),
                status: Status::Open,
            }
        );
    }

    #[test]
    fn ids_above_i64_max_round_trip_as_text() {
        let mut repo = mem();
        let mut new = case(u64::MAX, u64::MAX - 1, Action::Note);
        new.actor = u64::MAX - 2;
        let id = repo.open_case(&new).unwrap();
        let got = repo.get(u64::MAX, id).unwrap().unwrap();
        assert_eq!(
            (got.guild, got.target, got.actor),
            (u64::MAX, u64::MAX - 1, u64::MAX - 2)
        );
    }

    #[test]
    fn only_a_timeout_gets_an_expiry() {
        let mut repo = mem();
        for action in [
            Action::Warn,
            Action::Kick,
            Action::Ban,
            Action::Unban,
            Action::Note,
        ] {
            let id = repo.open_case(&case(GUILD, TARGET, action)).unwrap();
            let got = repo.get(GUILD, id).unwrap().unwrap();
            assert_eq!(got.expires_at, None, "{action:?}");
            assert_eq!(got.duration_secs, None, "{action:?}");
        }
        let id = repo
            .open_case(&timeout(GUILD, TARGET, 1_700_000_000, 60))
            .unwrap();
        let got = repo.get(GUILD, id).unwrap().unwrap();
        assert_eq!(got.expires_at, Some(1_700_000_060));
        assert_eq!(got.duration_secs, Some(60));
    }

    #[test]
    fn a_timeout_without_a_usable_duration_is_refused_and_writes_nothing() {
        let mut repo = mem();
        let max = crate::moderation::policy::MAX_TIMEOUT_SECS;
        for bad in [None, Some(0), Some(max + 1), Some(u64::MAX)] {
            let mut new = case(GUILD, TARGET, Action::Timeout);
            new.duration_secs = bad;
            assert_eq!(
                repo.open_case(&new).unwrap_err(),
                RepoError::InvalidDuration,
                "{bad:?}"
            );
        }
        assert_eq!(count(&repo), 0);
        // No id was burnt by the refusals.
        let id = repo.open_case(&timeout(GUILD, TARGET, 5, max)).unwrap();
        assert_eq!(id, 1);
        assert_eq!(
            repo.get(GUILD, id).unwrap().unwrap().duration_secs,
            Some(max)
        );
    }

    #[test]
    fn the_smallest_timeout_is_accepted() {
        let mut repo = mem();
        let id = repo.open_case(&timeout(GUILD, TARGET, 5, 1)).unwrap();
        assert_eq!(repo.get(GUILD, id).unwrap().unwrap().expires_at, Some(6));
    }

    #[test]
    fn an_action_that_takes_no_duration_is_refused_with_one_and_writes_nothing() {
        let mut repo = mem();
        for action in [
            Action::Warn,
            Action::Kick,
            Action::Ban,
            Action::Unban,
            Action::Note,
        ] {
            for secs in [0u64, 1, 5, 60, u64::MAX] {
                let mut new = case(GUILD, TARGET, action);
                new.duration_secs = Some(secs);
                assert_eq!(
                    repo.open_case(&new).unwrap_err(),
                    RepoError::InvalidDuration,
                    "{action:?} {secs}"
                );
            }
        }
        assert_eq!(count(&repo), 0);
    }

    #[test]
    fn an_open_timeout_always_has_an_expiry_so_it_can_expire() {
        let mut repo = mem();
        let id = repo.open_case(&timeout(GUILD, TARGET, 0, 7)).unwrap();
        assert_eq!(repo.get(GUILD, id).unwrap().unwrap().expires_at, Some(7));
        assert_eq!(repo.expire_due(GUILD, 7).unwrap(), 1);
        assert_eq!(status_of(&repo, GUILD, id), Status::Expired);
    }

    #[test]
    fn the_expiry_saturates_instead_of_overflowing() {
        let mut repo = mem();
        let id = repo
            .open_case(&timeout(GUILD, TARGET, i64::MAX - 5, 100))
            .unwrap();
        assert_eq!(
            repo.get(GUILD, id).unwrap().unwrap().expires_at,
            Some(i64::MAX)
        );
        let id = repo
            .open_case(&timeout(
                GUILD,
                TARGET,
                i64::MAX - 1,
                crate::moderation::policy::MAX_TIMEOUT_SECS,
            ))
            .unwrap();
        assert_eq!(
            repo.get(GUILD, id).unwrap().unwrap().expires_at,
            Some(i64::MAX)
        );
        let id = repo
            .open_case(&timeout(GUILD, TARGET, i64::MIN, 5))
            .unwrap();
        assert_eq!(
            repo.get(GUILD, id).unwrap().unwrap().expires_at,
            Some(i64::MIN + 5)
        );
    }

    #[test]
    fn a_duration_too_large_to_store_is_refused_and_writes_nothing() {
        let mut repo = mem();
        let err = repo
            .open_case(&timeout(GUILD, TARGET, 1, i64::MAX as u64 + 1))
            .unwrap_err();
        assert_eq!(err, RepoError::InvalidDuration);
        assert_eq!(count(&repo), 0);
    }

    #[test]
    fn a_zero_id_is_refused_and_writes_nothing() {
        let mut repo = mem();
        for field in ["guild", "target", "actor"] {
            let mut new = case(GUILD, TARGET, Action::Warn);
            match field {
                "guild" => new.guild = 0,
                "target" => new.target = 0,
                _ => new.actor = 0,
            }
            assert_eq!(
                repo.open_case(&new).unwrap_err(),
                RepoError::InvalidId,
                "{field}"
            );
        }
        assert_eq!(count(&repo), 0);
    }

    #[test]
    fn an_unknown_or_miscased_action_is_refused_and_writes_nothing() {
        let mut repo = mem();
        for bad in ["", "Warn", "BAN", "nuke", "warn ", "timeout\0"] {
            let mut new = case(GUILD, TARGET, Action::Warn);
            new.action = bad.to_string();
            assert_eq!(
                repo.open_case(&new).unwrap_err(),
                RepoError::InvalidAction,
                "{bad:?}"
            );
        }
        assert_eq!(count(&repo), 0);
    }

    #[test]
    fn an_unknown_status_is_refused_and_writes_nothing() {
        let mut repo = mem();
        for bad in ["", "Open", "done", "closed ", "pending"] {
            let mut new = case(GUILD, TARGET, Action::Warn);
            new.status = bad.to_string();
            assert_eq!(
                repo.open_case(&new).unwrap_err(),
                RepoError::InvalidStatus,
                "{bad:?}"
            );
        }
        assert_eq!(count(&repo), 0);
    }

    #[test]
    fn a_case_may_be_recorded_already_closed() {
        let mut repo = mem();
        let mut new = case(GUILD, TARGET, Action::Ban);
        new.status = "closed".to_string();
        let id = repo.open_case(&new).unwrap();
        assert_eq!(status_of(&repo, GUILD, id), Status::Closed);
        assert!(!repo.close_case(GUILD, id, 5).unwrap());
    }

    #[test]
    fn get_of_a_missing_case_is_none() {
        let repo = mem();
        assert_eq!(repo.get(GUILD, 1).unwrap(), None);
        assert_eq!(repo.get(GUILD, 0).unwrap(), None);
        assert_eq!(repo.get(GUILD, -1).unwrap(), None);
    }

    #[test]
    fn a_zero_guild_or_target_is_refused_by_every_reader_and_writer() {
        let mut repo = mem();
        assert_eq!(repo.get(0, 1).unwrap_err(), RepoError::InvalidId);
        assert_eq!(
            repo.list_for_target(0, TARGET, 10).unwrap_err(),
            RepoError::InvalidId
        );
        assert_eq!(
            repo.list_for_target(GUILD, 0, 10).unwrap_err(),
            RepoError::InvalidId
        );
        assert_eq!(repo.close_case(0, 1, 0).unwrap_err(), RepoError::InvalidId);
        assert_eq!(repo.expire_due(0, 0).unwrap_err(), RepoError::InvalidId);
    }

    // ---- list ----

    #[test]
    fn list_is_newest_first_and_scoped_to_one_target() {
        let mut repo = mem();
        let a = repo.open_case(&case(GUILD, TARGET, Action::Warn)).unwrap();
        let other = repo
            .open_case(&case(GUILD, OTHER_TARGET, Action::Warn))
            .unwrap();
        let b = repo.open_case(&case(GUILD, TARGET, Action::Note)).unwrap();
        let c = repo.open_case(&case(GUILD, TARGET, Action::Kick)).unwrap();
        let ids: Vec<i64> = repo
            .list_for_target(GUILD, TARGET, 10)
            .unwrap()
            .iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, [c, b, a]);
        let ids: Vec<i64> = repo
            .list_for_target(GUILD, OTHER_TARGET, 10)
            .unwrap()
            .iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, [other]);
        assert!(repo.list_for_target(GUILD, 777, 10).unwrap().is_empty());
    }

    #[test]
    fn list_honours_a_small_limit_and_a_zero_limit() {
        let mut repo = mem();
        for _ in 0..5 {
            repo.open_case(&case(GUILD, TARGET, Action::Warn)).unwrap();
        }
        let ids: Vec<i64> = repo
            .list_for_target(GUILD, TARGET, 2)
            .unwrap()
            .iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, [5, 4]);
        assert!(repo.list_for_target(GUILD, TARGET, 0).unwrap().is_empty());
    }

    #[test]
    fn list_is_capped_at_one_hundred_whatever_the_limit() {
        let mut repo = mem();
        for _ in 0..120 {
            repo.open_case(&case(GUILD, TARGET, Action::Note)).unwrap();
        }
        for limit in [100, 101, 1000, u32::MAX] {
            let rows = repo.list_for_target(GUILD, TARGET, limit).unwrap();
            assert_eq!(rows.len(), 100, "limit {limit}");
            assert_eq!(rows[0].id, 120);
            assert_eq!(rows[99].id, 21);
        }
        assert_eq!(repo.list_for_target(GUILD, TARGET, 99).unwrap().len(), 99);
    }

    // ---- close ----

    #[test]
    fn a_case_closes_exactly_once() {
        let mut repo = mem();
        let id = repo.open_case(&case(GUILD, TARGET, Action::Warn)).unwrap();
        assert!(repo.close_case(GUILD, id, 10).unwrap());
        assert_eq!(status_of(&repo, GUILD, id), Status::Closed);
        assert!(!repo.close_case(GUILD, id, 11).unwrap());
        assert!(!repo.close_case(GUILD, id, 12).unwrap());
        assert_eq!(status_of(&repo, GUILD, id), Status::Closed);
    }

    #[test]
    fn closing_a_missing_case_is_false() {
        let mut repo = mem();
        assert!(!repo.close_case(GUILD, 1, 0).unwrap());
        assert!(!repo.close_case(GUILD, -1, 0).unwrap());
    }

    #[test]
    fn closing_leaves_every_other_case_alone() {
        let mut repo = mem();
        let a = repo.open_case(&case(GUILD, TARGET, Action::Warn)).unwrap();
        let b = repo.open_case(&case(GUILD, TARGET, Action::Warn)).unwrap();
        assert!(repo.close_case(GUILD, a, 0).unwrap());
        assert_eq!(status_of(&repo, GUILD, b), Status::Open);
    }

    #[test]
    fn an_expired_case_cannot_be_closed() {
        let mut repo = mem();
        let id = repo.open_case(&timeout(GUILD, TARGET, 100, 10)).unwrap();
        assert_eq!(repo.expire_due(GUILD, 200).unwrap(), 1);
        assert!(!repo.close_case(GUILD, id, 300).unwrap());
        assert_eq!(status_of(&repo, GUILD, id), Status::Expired);
    }

    // ---- expire ----

    #[test]
    fn a_timeout_expires_exactly_at_its_expiry() {
        let mut repo = mem();
        let id = repo.open_case(&timeout(GUILD, TARGET, 1000, 60)).unwrap(); // expires_at 1060
        assert_eq!(repo.expire_due(GUILD, 1059).unwrap(), 0);
        assert_eq!(status_of(&repo, GUILD, id), Status::Open);
        assert_eq!(repo.expire_due(GUILD, 1060).unwrap(), 1);
        assert_eq!(status_of(&repo, GUILD, id), Status::Expired);
        assert_eq!(
            repo.expire_due(GUILD, 9999).unwrap(),
            0,
            "expiring is not repeated"
        );
    }

    #[test]
    fn expire_counts_every_due_timeout_and_leaves_the_rest() {
        let mut repo = mem();
        let due1 = repo.open_case(&timeout(GUILD, TARGET, 0, 10)).unwrap();
        let due2 = repo
            .open_case(&timeout(GUILD, OTHER_TARGET, 5, 10))
            .unwrap();
        let later = repo.open_case(&timeout(GUILD, TARGET, 0, 1000)).unwrap();
        assert_eq!(repo.expire_due(GUILD, 15).unwrap(), 2);
        assert_eq!(status_of(&repo, GUILD, due1), Status::Expired);
        assert_eq!(status_of(&repo, GUILD, due2), Status::Expired);
        assert_eq!(status_of(&repo, GUILD, later), Status::Open);
    }

    #[test]
    fn only_open_timeouts_expire() {
        let mut repo = mem();
        let warn = repo.open_case(&case(GUILD, TARGET, Action::Warn)).unwrap();
        // A non-timeout row that somehow carries an expiry (written behind the repository's
        // back) must still never be expired: expiry is for timeouts only.
        raw(
            &repo,
            &format!("UPDATE mod_cases SET duration_secs = 1, expires_at = 1 WHERE id = {warn}"),
        );
        let closed = repo.open_case(&timeout(GUILD, TARGET, 0, 1)).unwrap();
        assert!(repo.close_case(GUILD, closed, 0).unwrap());
        assert_eq!(repo.expire_due(GUILD, i64::MAX).unwrap(), 0);
        assert_eq!(status_of(&repo, GUILD, warn), Status::Open);
        assert_eq!(status_of(&repo, GUILD, closed), Status::Closed);
    }

    #[test]
    fn a_timeout_whose_expiry_is_not_an_integer_is_reported_and_never_expired() {
        let (mut repo, id) = corrupt("expires_at = 5.5");
        assert_eq!(repo.expire_due(GUILD, i64::MAX).unwrap(), 0);
        assert_eq!(repo.get(GUILD, id).unwrap_err(), RepoError::CorruptRow);
        let status: String = repo
            .conn
            .query_row("SELECT status FROM mod_cases WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(status, "open");
    }

    #[test]
    fn a_saturated_expiry_only_expires_at_the_maximum() {
        let mut repo = mem();
        let id = repo
            .open_case(&timeout(GUILD, TARGET, i64::MAX - 5, 100))
            .unwrap();
        assert_eq!(repo.expire_due(GUILD, i64::MAX - 1).unwrap(), 0);
        assert_eq!(repo.expire_due(GUILD, i64::MAX).unwrap(), 1);
        assert_eq!(status_of(&repo, GUILD, id), Status::Expired);
    }

    // ---- guild scope ----

    #[test]
    fn two_guilds_cannot_see_or_close_each_others_cases() {
        let mut repo = mem();
        let mine = repo.open_case(&case(GUILD, TARGET, Action::Warn)).unwrap();
        let theirs = repo
            .open_case(&case(OTHER_GUILD, TARGET, Action::Warn))
            .unwrap();
        assert_eq!(repo.get(GUILD, theirs).unwrap(), None);
        assert_eq!(repo.get(OTHER_GUILD, mine).unwrap(), None);
        assert_eq!(repo.get(GUILD, mine).unwrap().unwrap().guild, GUILD);
        let ids: Vec<i64> = repo
            .list_for_target(GUILD, TARGET, 10)
            .unwrap()
            .iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, [mine]);
        let ids: Vec<i64> = repo
            .list_for_target(OTHER_GUILD, TARGET, 10)
            .unwrap()
            .iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, [theirs]);
        assert!(!repo.close_case(GUILD, theirs, 0).unwrap());
        assert_eq!(status_of(&repo, OTHER_GUILD, theirs), Status::Open);
        assert!(!repo.close_case(OTHER_GUILD, mine, 0).unwrap());
        assert_eq!(status_of(&repo, GUILD, mine), Status::Open);
    }

    #[test]
    fn expiring_one_guild_leaves_the_other_guilds_timeouts_open() {
        let mut repo = mem();
        let mine = repo.open_case(&timeout(GUILD, TARGET, 0, 10)).unwrap();
        let theirs = repo
            .open_case(&timeout(OTHER_GUILD, TARGET, 0, 10))
            .unwrap();
        assert_eq!(repo.expire_due(GUILD, 100).unwrap(), 1);
        assert_eq!(status_of(&repo, GUILD, mine), Status::Expired);
        assert_eq!(status_of(&repo, OTHER_GUILD, theirs), Status::Open);
        assert_eq!(repo.expire_due(OTHER_GUILD, 100).unwrap(), 1);
        assert_eq!(status_of(&repo, OTHER_GUILD, theirs), Status::Expired);
    }

    // ---- corrupt rows ----

    fn corrupt(sql_set: &str) -> (Repository, i64) {
        let mut repo = mem();
        let id = repo.open_case(&timeout(GUILD, TARGET, 100, 50)).unwrap();
        raw(
            &repo,
            &format!("UPDATE mod_cases SET {sql_set} WHERE id = {id}"),
        );
        (repo, id)
    }

    #[test]
    fn a_corrupt_row_is_a_code_in_get_never_a_panic_or_a_default() {
        let cases: [(&str, RepoError); 14] = [
            ("target = 'abc'", RepoError::CorruptRow),
            ("target = '0'", RepoError::CorruptRow),
            ("target = '+5'", RepoError::CorruptRow),
            ("target = '007'", RepoError::CorruptRow),
            ("target = '-3'", RepoError::CorruptRow),
            ("actor = '18446744073709551616'", RepoError::CorruptRow),
            ("actor = x'3535'", RepoError::CorruptRow),
            ("action = 'nuke'", RepoError::UnknownAction),
            ("action = 'Warn'", RepoError::UnknownAction),
            ("status = 'zzz'", RepoError::UnknownStatus),
            ("reason = x'41'", RepoError::CorruptRow),
            ("created_at = 'yesterday'", RepoError::CorruptRow),
            ("duration_secs = -5", RepoError::CorruptRow),
            ("expires_at = 'soon'", RepoError::CorruptRow),
        ];
        for (set, want) in cases {
            let (repo, id) = corrupt(set);
            assert_eq!(repo.get(GUILD, id).unwrap_err(), want, "{set}");
        }
    }

    #[test]
    fn a_null_in_a_required_column_is_corrupt_not_a_default() {
        let repo = mem();
        raw(&repo, "DROP TABLE mod_cases");
        raw(
            &repo,
            "CREATE TABLE mod_cases (id INTEGER PRIMARY KEY AUTOINCREMENT, guild TEXT, target TEXT, \
             actor TEXT, action TEXT, reason TEXT, duration_secs INTEGER, created_at INTEGER, \
             expires_at INTEGER, status TEXT); \
             INSERT INTO mod_cases (guild, target, actor, action, reason, created_at, status) \
             VALUES ('1000001','2000001','3000001','warn',NULL,5,'open');",
        );
        assert_eq!(repo.get(1_000_001, 1).unwrap_err(), RepoError::CorruptRow);
    }

    #[test]
    fn a_corrupt_row_in_a_list_is_an_error_not_a_silent_skip() {
        let (mut repo, _) = corrupt("action = 'nuke'");
        repo.open_case(&case(GUILD, TARGET, Action::Warn)).unwrap();
        assert_eq!(
            repo.list_for_target(GUILD, TARGET, 10).unwrap_err(),
            RepoError::UnknownAction
        );
    }

    #[test]
    fn a_corrupt_row_is_reported_by_close_and_left_untouched() {
        let (mut repo, id) = corrupt("status = 'zzz'");
        assert_eq!(
            repo.close_case(GUILD, id, 0).unwrap_err(),
            RepoError::UnknownStatus
        );
        let status: String = repo
            .conn
            .query_row("SELECT status FROM mod_cases WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(status, "zzz");
    }

    #[test]
    fn a_corrupt_row_of_another_guild_is_invisible() {
        let mut repo = mem();
        let theirs = repo
            .open_case(&case(OTHER_GUILD, TARGET, Action::Warn))
            .unwrap();
        raw(&repo, "UPDATE mod_cases SET action = 'nuke'");
        assert_eq!(repo.get(GUILD, theirs).unwrap(), None);
        assert!(repo.list_for_target(GUILD, TARGET, 10).unwrap().is_empty());
        assert!(!repo.close_case(GUILD, theirs, 0).unwrap());
        assert_eq!(repo.expire_due(GUILD, 0).unwrap(), 0);
    }

    // ---- failed writes and error text ----

    #[test]
    fn a_failed_write_leaves_no_half_row_and_does_not_burn_an_id() {
        let mut repo = mem();
        repo.open_case(&case(GUILD, TARGET, Action::Warn)).unwrap();
        raw(
            &repo,
            "CREATE TRIGGER mod_cases_test_abort BEFORE INSERT ON mod_cases \
             WHEN NEW.reason LIKE '%SENTINEL%' BEGIN SELECT RAISE(ABORT, 'forced'); END;",
        );
        let mut bad = case(GUILD, TARGET, Action::Warn);
        bad.reason = SENTINEL.to_string();
        let err = repo.open_case(&bad).unwrap_err();
        assert_eq!(err, RepoError::Storage(StorageError::Sqlite));
        assert_eq!(count(&repo), 1);
        assert_eq!(
            repo.open_case(&case(GUILD, TARGET, Action::Note)).unwrap(),
            2
        );
        assert_eq!(count(&repo), 2);
    }

    #[test]
    fn error_debug_and_display_never_contain_the_reason_or_the_ids() {
        let mut repo = mem();
        raw(
            &repo,
            "CREATE TRIGGER mod_cases_test_abort BEFORE INSERT ON mod_cases \
             BEGIN SELECT RAISE(ABORT, 'forced SENTINEL text'); END;",
        );
        let mut bad = case(GUILD, TARGET, Action::Warn);
        bad.reason = SENTINEL.to_string();
        let err = repo.open_case(&bad).unwrap_err();
        let shown = format!("{err:?} {err} {}", err.code());
        assert!(!shown.contains("SENTINEL"), "{shown}");
        assert!(
            !shown.contains(&GUILD.to_string()) && !shown.contains(&TARGET.to_string()),
            "{shown}"
        );
        let mut worse = bad.clone();
        worse.action = "nuke".to_string();
        let err = repo.open_case(&worse).unwrap_err();
        assert!(!format!("{err:?} {err}").contains("SENTINEL"));
    }

    #[test]
    fn debug_of_a_case_and_a_new_case_hides_the_reason_text() {
        let mut new = case(GUILD, TARGET, Action::Warn);
        new.reason = SENTINEL.to_string();
        let mut repo = mem();
        let id = repo.open_case(&new).unwrap();
        let got = repo.get(GUILD, id).unwrap().unwrap();
        assert!(!format!("{new:?}").contains("SENTINEL"));
        assert!(!format!("{got:?}").contains("SENTINEL"));
        assert!(format!("{got:?}").contains("reason_chars"));
    }

    #[test]
    fn repo_error_codes_are_stable() {
        let all = [
            (RepoError::InvalidId, "invalid_id"),
            (RepoError::InvalidAction, "invalid_action"),
            (RepoError::InvalidStatus, "invalid_status"),
            (RepoError::InvalidDuration, "invalid_duration"),
            (RepoError::UnknownAction, "unknown_action"),
            (RepoError::UnknownStatus, "unknown_status"),
            (RepoError::CorruptRow, "corrupt_row"),
            (RepoError::Storage(StorageError::Sqlite), "sqlite_error"),
        ];
        for (e, code) in all {
            assert_eq!(e.code(), code);
            assert_eq!(e.to_string(), code);
        }
    }

    #[test]
    fn status_codes_parse_exactly() {
        for s in [Status::Open, Status::Closed, Status::Expired] {
            assert_eq!(Status::parse(s.code()), Some(s));
        }
        assert_eq!(Status::parse("OPEN"), None);
        assert_eq!(Status::parse(" open"), None);
        assert_eq!(Status::parse(""), None);
    }

    // ---- seeded sweep against a model ----

    #[derive(Clone)]
    struct Model {
        id: i64,
        guild: u64,
        target: u64,
        action: Action,
        expires_at: Option<i64>,
        status: Status,
    }

    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self, n: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) % n
        }
    }

    fn agree(repo: &Repository, model: &[Model], ctx: &str) {
        for guild in [GUILD, OTHER_GUILD] {
            for target in [TARGET, OTHER_TARGET] {
                let mut want: Vec<&Model> = model
                    .iter()
                    .filter(|m| m.guild == guild && m.target == target)
                    .collect();
                want.sort_by_key(|m| std::cmp::Reverse(m.id));
                let got = repo.list_for_target(guild, target, 100).unwrap();
                assert_eq!(got.len(), want.len(), "{ctx}");
                for (g, w) in got.iter().zip(want) {
                    assert_eq!(
                        (g.id, g.action, g.expires_at, g.status),
                        (w.id, w.action, w.expires_at, w.status),
                        "{ctx}"
                    );
                }
            }
        }
        for m in model {
            assert_eq!(
                repo.get(m.guild, m.id).unwrap().unwrap().status,
                m.status,
                "{ctx}"
            );
            let other = if m.guild == GUILD { OTHER_GUILD } else { GUILD };
            assert_eq!(repo.get(other, m.id).unwrap(), None, "{ctx}");
        }
    }

    #[test]
    fn five_hundred_random_sequences_agree_with_a_plain_model() {
        let mut rng = Lcg(0x4d4f_315f_5345_4544);
        for seq in 0..500 {
            let mut repo = mem();
            let mut model: Vec<Model> = Vec::new();
            let mut next_id = 1i64;
            let mut clock = 1000i64;
            let ops = 10 + rng.next(30);
            for step in 0..ops {
                let ctx = format!("seq {seq} step {step}");
                clock += rng.next(50) as i64;
                let guild = [GUILD, OTHER_GUILD][rng.next(2) as usize];
                match rng.next(10) {
                    0..=4 => {
                        let action = Action::ALL[rng.next(6) as usize];
                        let target = [TARGET, OTHER_TARGET][rng.next(2) as usize];
                        let mut new = case(guild, target, action);
                        new.created_at = clock;
                        if action == Action::Timeout {
                            new.duration_secs = Some(1 + rng.next(200));
                        }
                        if rng.next(5) == 0 {
                            // An invalid duration for this action is refused and burns nothing.
                            let mut bad = new.clone();
                            bad.duration_secs = if action == Action::Timeout {
                                [None, Some(0)][rng.next(2) as usize]
                            } else {
                                Some(1 + rng.next(200))
                            };
                            assert_eq!(
                                repo.open_case(&bad).unwrap_err(),
                                RepoError::InvalidDuration,
                                "{ctx}"
                            );
                        }
                        let id = repo.open_case(&new).unwrap();
                        assert_eq!(id, next_id, "{ctx}");
                        let expires_at = match (action, new.duration_secs) {
                            (Action::Timeout, Some(d)) => Some(clock + d as i64),
                            _ => None,
                        };
                        model.push(Model {
                            id,
                            guild,
                            target,
                            action,
                            expires_at,
                            status: Status::Open,
                        });
                        next_id += 1;
                    }
                    5..=7 => {
                        let id = 1 + rng.next(next_id as u64 + 2) as i64; // may miss
                        let got = repo.close_case(guild, id, clock).unwrap();
                        let want = match model.iter_mut().find(|m| m.id == id && m.guild == guild) {
                            Some(m) if m.status == Status::Open => {
                                m.status = Status::Closed;
                                true
                            }
                            _ => false,
                        };
                        assert_eq!(got, want, "{ctx} close {id}");
                    }
                    _ => {
                        let now = clock + rng.next(100) as i64 - 20;
                        let got = repo.expire_due(guild, now).unwrap();
                        let mut want = 0;
                        for m in model.iter_mut().filter(|m| m.guild == guild) {
                            let due = m.expires_at.is_some_and(|e| e <= now);
                            if m.action == Action::Timeout && m.status == Status::Open && due {
                                m.status = Status::Expired;
                                want += 1;
                            }
                        }
                        assert_eq!(got, want, "{ctx} expire at {now}");
                    }
                }
                agree(&repo, &model, &ctx);
            }
            assert_eq!(count(&repo), model.len() as i64);
        }
    }
}
