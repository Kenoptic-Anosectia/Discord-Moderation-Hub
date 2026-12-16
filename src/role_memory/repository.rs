//! SQLite persistence for role memory (RJ2).
//!
//! One row per `(guild, user)` in `role_memory`. No Discord types, no clock: the caller passes
//! ids and `now`. The policy (`policy.rs`) decides WHETHER to save and WHEN a record is due;
//! this module only stores and reads back exactly what it is given.

use super::policy::{RoleMemorySettings, SavedKind, SavedRecord};
use crate::storage::{self, Migration, StorageError};
use rusqlite::types::Value;
use rusqlite::{params, Connection, OptionalExtension};

/// Feature name used with `storage::migrate`.
pub const FEATURE: &str = "role_memory";
/// Most rows one `due` call reads and most keys one `purge` call accepts.
pub const MAX_BATCH: u32 = 500;

const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    sql: "CREATE TABLE role_memory (\
          guild TEXT NOT NULL, \
          user TEXT NOT NULL, \
          roles TEXT NOT NULL, \
          kind TEXT NOT NULL, \
          saved_at INTEGER NOT NULL, \
          PRIMARY KEY (guild, user));\
          CREATE INDEX role_memory_sweep ON role_memory (guild, saved_at);",
}];

/// Stable error codes. Never carries SQL text, a path, an id or a role list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoError {
    /// A stored row cannot be read back exactly.
    CorruptRow,
    /// The caller passed a zero id, an oversize batch or a record the policy would refuse.
    InvalidInput,
    /// Underlying storage failure (code from the storage layer).
    Storage(StorageError),
}

impl RepoError {
    /// The stable machine code.
    pub fn code(&self) -> &'static str {
        match self {
            RepoError::CorruptRow => "corrupt_row",
            RepoError::InvalidInput => "invalid_input",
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

/// What `save` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveOutcome {
    Inserted,
    Replaced,
}

/// One purge candidate: the user, the `saved_at` and a digest of the content observed by
/// `due`. Only [`PurgeKey::observing`] builds one. `Debug` hides the id.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PurgeKey {
    pub user: u64,
    pub saved_at: i64,
    digest: u64,
}

/// Digest of the stored content of a record: FNV-1a 64 over `"<roles>|<kind>"`, the same
/// canonical text the row holds. Not cryptographic: it only has to tell a changed row from
/// the one `due` observed, and the inputs are not attacker-chosen hash-collision material.
fn content_digest(roles: &[u64], kind: SavedKind) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let text = format!("{}|{}", encode_roles(roles), kind_text(kind));
    text.bytes().fold(OFFSET, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(PRIME)
    })
}

impl PurgeKey {
    /// The key for the row exactly as `rec` stores it.
    pub fn observing(rec: &SavedRecord) -> Self {
        Self {
            user: rec.user(),
            saved_at: rec.left_at(),
            digest: content_digest(rec.roles(), rec.kind()),
        }
    }
}

impl std::fmt::Debug for PurgeKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PurgeKey")
            .field("user", &"[id]")
            .finish_non_exhaustive()
    }
}

/// The result of one `due` call.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct DueBatch {
    /// Expired rows, as the policy returned them (oldest first).
    pub purge: Vec<PurgeKey>,
    /// Rows saved in the future relative to `now` (policy count); never purged.
    pub clock_anomalies: usize,
    /// Users whose row could not be read back; never deleted here.
    pub corrupt: Vec<u64>,
    /// Corrupt rows whose user key itself is unreadable.
    pub unkeyed_corrupt: usize,
}

impl std::fmt::Debug for DueBatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DueBatch")
            .field("purge_count", &self.purge.len())
            .field("clock_anomalies", &self.clock_anomalies)
            .field("corrupt_count", &self.corrupt.len())
            .field("unkeyed_corrupt", &self.unkeyed_corrupt)
            .finish()
    }
}

/// Opaque keyset cursor for [`Repository::due_after`]. `Debug` hides all row values.
#[derive(Clone, PartialEq)]
pub struct DueCursor {
    guild: u64,
    saved_at: Value,
    user_len: i64,
    user: Value,
}

impl std::fmt::Debug for DueCursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DueCursor").finish_non_exhaustive()
    }
}

/// One page from [`Repository::due_after`].
#[derive(Clone, Default, PartialEq)]
pub struct DuePage {
    /// Rows examined in this page, split into purge keys, corrupt users, and counts.
    pub batch: DueBatch,
    /// Continuation cursor when more rows remain for this guild after this page.
    pub next: Option<DueCursor>,
}

impl std::fmt::Debug for DuePage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DuePage")
            .field("batch", &self.batch)
            .field("has_next", &self.next.is_some())
            .finish()
    }
}

/// Apply the role-memory migration. NOT called at startup by RJ2.
pub fn migrate(conn: &mut Connection) -> Result<u32, StorageError> {
    storage::migrate(conn, FEATURE, MIGRATIONS)
}

fn check_ids(guild: u64, user: u64) -> Result<(), RepoError> {
    if guild == 0 || user == 0 {
        Err(RepoError::InvalidInput)
    } else {
        Ok(())
    }
}

/// Canonical decimal id: ASCII digits, no leading zero (so no zero), fits a `u64`.
fn parse_id(text: &str) -> Option<u64> {
    if text.is_empty() || text.starts_with('0') || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn read_user(value: Value) -> Result<u64, RepoError> {
    match value {
        Value::Text(text) => parse_id(&text).ok_or(RepoError::CorruptRow),
        _ => Err(RepoError::CorruptRow),
    }
}

fn kind_text(kind: SavedKind) -> &'static str {
    match kind {
        SavedKind::Left => "left",
        SavedKind::Kicked => "kicked",
    }
}

fn encode_roles(roles: &[u64]) -> String {
    let parts: Vec<String> = roles.iter().map(u64::to_string).collect();
    parts.join(",")
}

/// Rebuilds a record from stored columns; anything the policy would not have produced is
/// corrupt. The role limit is the policy's own (`SavedRecord::new`), not a copy.
fn read_record(
    guild: u64,
    user: u64,
    roles: Value,
    kind: Value,
    saved_at: Value,
) -> Result<SavedRecord, RepoError> {
    let (Value::Text(roles), Value::Text(kind), Value::Integer(saved_at)) = (roles, kind, saved_at)
    else {
        return Err(RepoError::CorruptRow);
    };
    let kind = match kind.as_str() {
        "left" => SavedKind::Left,
        "kicked" => SavedKind::Kicked,
        _ => return Err(RepoError::CorruptRow),
    };
    let mut ids: Vec<u64> = Vec::new();
    for part in roles.split(',') {
        ids.push(parse_id(part).ok_or(RepoError::CorruptRow)?);
        // Bounded work on a hostile row: the policy refuses oversize sets below anyway.
        if ids.len() > 4096 {
            return Err(RepoError::CorruptRow);
        }
    }
    if ids.windows(2).any(|w| w[0] >= w[1]) {
        return Err(RepoError::CorruptRow);
    }
    let count = ids.len();
    let rec =
        SavedRecord::new(guild, user, ids, saved_at, kind).map_err(|_| RepoError::CorruptRow)?;
    if rec.roles().len() != count {
        return Err(RepoError::CorruptRow);
    }
    Ok(rec)
}

/// Role-memory store over a borrowed connection.
pub struct Repository<'a> {
    conn: &'a Connection,
}

impl std::fmt::Debug for Repository<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Repository").finish_non_exhaustive()
    }
}

impl<'a> Repository<'a> {
    /// Wraps a connection on which [`migrate`] has already run.
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    /// Upserts a record. The policy decided to save; this only stores.
    pub fn save(&self, rec: &SavedRecord) -> Result<SaveOutcome, RepoError> {
        check_ids(rec.guild(), rec.user())?;
        // A record the policy would not rebuild identically is refused.
        let again = SavedRecord::new(
            rec.guild(),
            rec.user(),
            rec.roles().to_vec(),
            rec.left_at(),
            rec.kind(),
        )
        .map_err(|_| RepoError::InvalidInput)?;
        if &again != rec {
            return Err(RepoError::InvalidInput);
        }
        let guild = rec.guild().to_string();
        let user = rec.user().to_string();
        let tx = self.conn.unchecked_transaction()?;
        let changed = tx.execute(
            "DELETE FROM role_memory WHERE guild = ?1 AND user = ?2",
            params![guild, user],
        )?;
        tx.execute(
            "INSERT INTO role_memory (guild, user, roles, kind, saved_at) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                guild,
                user,
                encode_roles(rec.roles()),
                kind_text(rec.kind()),
                rec.left_at()
            ],
        )?;
        tx.commit()?;
        Ok(if changed == 0 {
            SaveOutcome::Inserted
        } else {
            SaveOutcome::Replaced
        })
    }

    /// Loads one record. `Ok(None)` means no row; a damaged row is `CorruptRow`.
    pub fn load(&self, guild: u64, user: u64) -> Result<Option<SavedRecord>, RepoError> {
        check_ids(guild, user)?;
        let mut stmt = self.conn.prepare(
            "SELECT roles, kind, saved_at FROM role_memory WHERE guild = ?1 AND user = ?2",
        )?;
        let mut rows = stmt.query(params![guild.to_string(), user.to_string()])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let rec = read_record(
            guild,
            user,
            row.get::<_, Value>(0)?,
            row.get::<_, Value>(1)?,
            row.get::<_, Value>(2)?,
        )?;
        Ok(Some(rec))
    }

    /// Deletes one record (ban / forget path). `Ok(true)` when a row existed.
    pub fn forget(&self, guild: u64, user: u64) -> Result<bool, RepoError> {
        check_ids(guild, user)?;
        let changed = self.conn.execute(
            "DELETE FROM role_memory WHERE guild = ?1 AND user = ?2",
            params![guild.to_string(), user.to_string()],
        )?;
        Ok(changed > 0)
    }

    /// Number of rows stored for the guild (corrupt rows included).
    pub fn count(&self, guild: u64) -> Result<u64, RepoError> {
        check_ids(guild, 1)?;
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM role_memory WHERE guild = ?1",
            params![guild.to_string()],
            |r| r.get(0),
        )?;
        u64::try_from(n).map_err(|_| RepoError::CorruptRow)
    }

    /// Reads at most `limit` (capped at [`MAX_BATCH`]) rows, oldest first, and lets the policy
    /// decide which are expired. The expiry boundary lives only in `policy::sweep_expired`.
    pub fn due(
        &self,
        guild: u64,
        now: i64,
        limit: u32,
        settings: &RoleMemorySettings,
    ) -> Result<DueBatch, RepoError> {
        Ok(self.due_after(guild, now, limit, None, settings)?.batch)
    }

    /// Reads at most `limit` (capped at [`MAX_BATCH`]) rows after `after`, oldest first, and lets
    /// the policy decide which are expired. Returns `next` when more rows remain for `guild`
    /// after this page, so a non-actionable prefix cannot hide later expired rows.
    pub fn due_after(
        &self,
        guild: u64,
        now: i64,
        limit: u32,
        after: Option<&DueCursor>,
        settings: &RoleMemorySettings,
    ) -> Result<DuePage, RepoError> {
        check_ids(guild, 1)?;
        if let Some(cursor) = after {
            if cursor.guild != guild {
                return Err(RepoError::InvalidInput);
            }
        }
        let take = limit.min(MAX_BATCH);
        if take == 0 {
            return Ok(DuePage::default());
        }
        let fetch = i64::from(take) + 1;
        let guild_text = guild.to_string();
        let map_row = |r: &rusqlite::Row<'_>| {
            Ok((
                r.get::<_, Value>(0)?,
                r.get::<_, Value>(1)?,
                r.get::<_, Value>(2)?,
                r.get::<_, Value>(3)?,
                r.get::<_, i64>(4)?,
            ))
        };
        let mut raw_rows: Vec<(Value, Value, Value, Value, i64)> = Vec::new();
        if let Some(cursor) = after {
            let mut stmt = self.conn.prepare(
                "SELECT user, roles, kind, saved_at, length(user) FROM role_memory \
                 WHERE guild = ?1 \
                 AND (saved_at > ?2 \
                      OR (saved_at = ?2 AND length(user) > ?3) \
                      OR (saved_at = ?2 AND length(user) = ?3 AND user > ?4)) \
                 ORDER BY saved_at ASC, length(user) ASC, user ASC LIMIT ?5",
            )?;
            let rows = stmt.query_map(
                params![
                    guild_text,
                    &cursor.saved_at,
                    cursor.user_len,
                    &cursor.user,
                    fetch
                ],
                map_row,
            )?;
            for row in rows {
                raw_rows.push(row?);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT user, roles, kind, saved_at, length(user) FROM role_memory \
                 WHERE guild = ?1 \
                 ORDER BY saved_at ASC, length(user) ASC, user ASC LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![guild_text, fetch], map_row)?;
            for row in rows {
                raw_rows.push(row?);
            }
        }

        let has_more = raw_rows.len() > take as usize;
        if has_more {
            raw_rows.truncate(take as usize);
        }
        let next = if has_more {
            raw_rows
                .last()
                .map(|(user, _, _, saved_at, user_len)| DueCursor {
                    guild,
                    saved_at: saved_at.clone(),
                    user_len: *user_len,
                    user: user.clone(),
                })
        } else {
            None
        };

        let mut batch = DueBatch::default();
        let mut readable: Vec<(PurgeKey, i64)> = Vec::new();
        for (user, roles, kind, saved_at, _) in raw_rows {
            let Ok(user) = read_user(user) else {
                batch.unkeyed_corrupt += 1;
                continue;
            };
            match read_record(guild, user, roles, kind, saved_at) {
                Ok(rec) => readable.push((PurgeKey::observing(&rec), rec.left_at())),
                Err(_) => batch.corrupt.push(user),
            }
        }
        let sweep = super::policy::sweep_expired(&readable, now, settings);
        batch.purge = sweep.purge;
        batch.clock_anomalies = sweep.clock_anomalies;
        Ok(DuePage { batch, next })
    }

    /// Deletes the given keys in one transaction: all or nothing on a storage error. Each key
    /// is checked against the row as it is NOW, inside that transaction: the row must still
    /// be readable (a damaged row is never deleted, even if it was fine when `due` ran) and
    /// must equal what `due` observed (`saved_at`, roles and kind). A gone, damaged or
    /// changed row is SKIPPED, not an error. Returns the number of rows deleted.
    pub fn purge(&self, guild: u64, keys: &[PurgeKey]) -> Result<u64, RepoError> {
        check_ids(guild, 1)?;
        if keys.len() > MAX_BATCH as usize || keys.iter().any(|k| k.user == 0) {
            return Err(RepoError::InvalidInput);
        }
        let guild_text = guild.to_string();
        let tx = self.conn.unchecked_transaction()?;
        let mut deleted = 0u64;
        {
            let mut read = tx.prepare(
                "SELECT roles, kind, saved_at FROM role_memory WHERE guild = ?1 AND user = ?2",
            )?;
            // The delete repeats the full comparison, so it stays a compare-and-delete even
            // if the transaction behaviour were ever changed.
            let mut delete = tx.prepare(
                "DELETE FROM role_memory WHERE guild = ?1 AND user = ?2 \
                 AND roles = ?3 AND kind = ?4 AND saved_at = ?5",
            )?;
            for key in keys {
                let user_text = key.user.to_string();
                let current = read
                    .query_row(params![guild_text, user_text], |r| {
                        Ok((
                            r.get::<_, Value>(0)?,
                            r.get::<_, Value>(1)?,
                            r.get::<_, Value>(2)?,
                        ))
                    })
                    .optional()?;
                let Some((roles, kind, saved_at)) = current else {
                    continue;
                };
                let Ok(rec) = read_record(guild, key.user, roles, kind, saved_at) else {
                    continue;
                };
                if PurgeKey::observing(&rec) != *key {
                    continue;
                }
                deleted += delete.execute(params![
                    guild_text,
                    user_text,
                    encode_roles(rec.roles()),
                    kind_text(rec.kind()),
                    rec.left_at()
                ])? as u64;
            }
        }
        tx.commit()?;
        Ok(deleted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const G1: u64 = 700_000_001;
    const G2: u64 = 700_000_002;
    const U1: u64 = 800_000_001;
    const U2: u64 = 800_000_002;
    const TTL: i64 = 365 * 86_400;
    const NOW: i64 = 1_800_000_000;

    fn conn() -> Connection {
        let mut c = Connection::open_in_memory().unwrap();
        assert_eq!(migrate(&mut c), Ok(1));
        c
    }

    fn settings(days: Option<&str>) -> RoleMemorySettings {
        RoleMemorySettings::from_lookup(|k| match (k, days) {
            ("ROLE_MEMORY_TTL_DAYS", Some(d)) => Some(d.to_string()),
            _ => None,
        })
        .unwrap()
    }

    fn rec(g: u64, u: u64, roles: &[u64], at: i64, kind: SavedKind) -> SavedRecord {
        SavedRecord::new(g, u, roles.to_vec(), at, kind).unwrap()
    }

    fn raw(c: &Connection, g: u64, u: &str, roles: Value, kind: Value, at: Value) {
        c.execute(
            "INSERT INTO role_memory (guild, user, roles, kind, saved_at) VALUES (?1,?2,?3,?4,?5)",
            params![g.to_string(), u, roles, kind, at],
        )
        .unwrap();
    }

    fn txt(s: &str) -> Value {
        Value::Text(s.to_string())
    }

    #[test]
    fn round_trip_exact_with_extreme_ids_and_times() {
        let c = conn();
        let repo = Repository::new(&c);
        let big = i64::MAX as u64;
        for (user, at, kind) in [
            (U1, i64::MIN, SavedKind::Left),
            (U2, i64::MAX, SavedKind::Kicked),
            (u64::MAX, 0, SavedKind::Left),
        ] {
            let r = rec(G1, user, &[u64::MAX, 1, big + 1, big, 2], at, kind);
            assert_eq!(repo.save(&r), Ok(SaveOutcome::Inserted));
            let got = repo.load(G1, user).unwrap().unwrap();
            assert_eq!(got, r);
            assert_eq!(got.roles(), &[1, 2, big, big + 1, u64::MAX]);
            assert_eq!(got.left_at(), at);
            assert_eq!(got.kind(), kind);
        }
        let raw_roles: String = c
            .query_row(
                "SELECT roles FROM role_memory WHERE user = ?1",
                [U1.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            raw_roles,
            "1,2,9223372036854775807,9223372036854775808,18446744073709551615"
        );
        assert_eq!(repo.load(G1, 12345).unwrap(), None);
    }

    #[test]
    fn upsert_replaces_and_reports_replaced() {
        let c = conn();
        let repo = Repository::new(&c);
        let a = rec(G1, U1, &[5, 6], 100, SavedKind::Left);
        let b = rec(G1, U1, &[7], 50, SavedKind::Kicked);
        assert_eq!(repo.save(&a), Ok(SaveOutcome::Inserted));
        assert_eq!(repo.save(&b), Ok(SaveOutcome::Replaced));
        assert_eq!(repo.load(G1, U1).unwrap(), Some(b.clone()));
        assert_eq!(repo.count(G1), Ok(1));
        assert_eq!(repo.save(&b), Ok(SaveOutcome::Replaced));
    }

    #[test]
    fn guild_isolation() {
        let c = conn();
        let repo = Repository::new(&c);
        let a = rec(G1, U1, &[5], 100, SavedKind::Left);
        let b = rec(G2, U1, &[6], 200, SavedKind::Kicked);
        assert_eq!(repo.save(&a), Ok(SaveOutcome::Inserted));
        assert_eq!(repo.save(&b), Ok(SaveOutcome::Inserted));
        assert_eq!(repo.load(G1, U1).unwrap(), Some(a.clone()));
        assert_eq!(repo.load(G2, U1).unwrap(), Some(b.clone()));
        assert_eq!(repo.count(G1), Ok(1));
        assert_eq!(repo.count(G2), Ok(1));
        // A key observed in G1 cannot purge G2's row, and forget is per guild.
        let key = PurgeKey::observing(&b);
        assert_eq!(repo.purge(G1, &[key]), Ok(0));
        assert_eq!(repo.load(G2, U1).unwrap(), Some(b.clone()));
        let s = settings(None);
        assert_eq!(repo.due(G1, NOW, 10, &s).unwrap().purge.len(), 1);
        assert_eq!(repo.forget(G1, U1), Ok(true));
        assert_eq!(repo.load(G1, U1).unwrap(), None);
        assert_eq!(repo.load(G2, U1).unwrap(), Some(b));
        assert_eq!(repo.count(G2), Ok(1));
    }

    #[test]
    fn forget_reports_existence() {
        let c = conn();
        let repo = Repository::new(&c);
        assert_eq!(repo.forget(G1, U1), Ok(false));
        repo.save(&rec(G1, U1, &[5], 1, SavedKind::Left)).unwrap();
        assert_eq!(repo.forget(G1, U1), Ok(true));
        assert_eq!(repo.forget(G1, U1), Ok(false));
        assert_eq!(repo.count(G1), Ok(0));
    }

    #[test]
    fn zero_ids_are_invalid_input() {
        let c = conn();
        let repo = Repository::new(&c);
        let s = settings(None);
        assert_eq!(repo.load(0, U1), Err(RepoError::InvalidInput));
        assert_eq!(repo.load(G1, 0), Err(RepoError::InvalidInput));
        assert_eq!(repo.forget(0, U1), Err(RepoError::InvalidInput));
        assert_eq!(repo.forget(G1, 0), Err(RepoError::InvalidInput));
        assert_eq!(repo.count(0), Err(RepoError::InvalidInput));
        assert_eq!(
            repo.due(0, NOW, 1, &s).unwrap_err(),
            RepoError::InvalidInput
        );
        assert_eq!(repo.purge(0, &[]), Err(RepoError::InvalidInput));
        let bad = PurgeKey {
            user: 0,
            saved_at: 1,
            digest: 0,
        };
        assert_eq!(repo.purge(G1, &[bad]), Err(RepoError::InvalidInput));
    }

    #[test]
    fn role_set_limits_follow_the_policy() {
        let c = conn();
        let repo = Repository::new(&c);
        let ids = |n: u64| (1..=n).map(|i| 1_000 + i).collect::<Vec<_>>();
        let ok = rec(G1, U1, &ids(250), 1, SavedKind::Left);
        assert_eq!(repo.save(&ok), Ok(SaveOutcome::Inserted));
        assert_eq!(repo.load(G1, U1).unwrap().unwrap().roles().len(), 250);
        // The policy refuses 251, an empty set, and collapses duplicates; the repository
        // can never be handed such a record.
        assert!(SavedRecord::new(G1, U1, ids(251), 1, SavedKind::Left).is_err());
        assert!(SavedRecord::new(G1, U1, vec![], 1, SavedKind::Left).is_err());
        let dup = rec(G1, U2, &[9, 9, 8], 1, SavedKind::Left);
        assert_eq!(dup.roles(), &[8, 9]);
        // A hand-written 251-role row is corrupt, not silently truncated.
        let long = ids(251)
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        raw(&c, G1, "5", txt(&long), txt("left"), Value::Integer(1));
        assert_eq!(repo.load(G1, 5), Err(RepoError::CorruptRow));
        let long250 = ids(250)
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        raw(&c, G1, "6", txt(&long250), txt("left"), Value::Integer(1));
        assert_eq!(repo.load(G1, 6).unwrap().unwrap().roles().len(), 250);
    }

    #[test]
    fn due_limit_and_cap() {
        let c = conn();
        let repo = Repository::new(&c);
        let s = settings(None);
        for i in 0..501u64 {
            repo.save(&rec(
                G1,
                10_000 + i,
                &[3],
                1_000 + i as i64,
                SavedKind::Left,
            ))
            .unwrap();
        }
        let now = 1_000 + TTL + 10_000;
        assert_eq!(repo.due(G1, now, 0, &s).unwrap().purge.len(), 0);
        assert_eq!(repo.due(G1, now, 1, &s).unwrap().purge.len(), 1);
        assert_eq!(repo.due(G1, now, 499, &s).unwrap().purge.len(), 499);
        assert_eq!(repo.due(G1, now, 500, &s).unwrap().purge.len(), 500);
        assert_eq!(repo.due(G1, now, 501, &s).unwrap().purge.len(), 500);
        let all = repo.due(G1, now, u32::MAX, &s).unwrap();
        assert_eq!(all.purge.len(), 500);
        // Oldest first.
        assert_eq!(
            all.purge[0],
            PurgeKey::observing(&rec(G1, 10_000, &[3], 1_000, SavedKind::Left))
        );
        assert_eq!(
            all.purge[499],
            PurgeKey::observing(&rec(G1, 10_499, &[3], 1_499, SavedKind::Left))
        );
        // purge accepts 500 keys, refuses 501.
        assert_eq!(repo.purge(G1, &all.purge), Ok(500));
        assert_eq!(repo.count(G1), Ok(1));
        let many = vec![
            PurgeKey {
                user: 1,
                saved_at: 1,
                digest: 0
            };
            501
        ];
        assert_eq!(repo.purge(G1, &many), Err(RepoError::InvalidInput));
        assert_eq!(repo.purge(G1, &many[..500]), Ok(0));
    }

    #[test]
    fn ttl_edge_follows_the_policy() {
        let c = conn();
        let repo = Repository::new(&c);
        let s = settings(None);
        let t = 1_000_000_000i64;
        repo.save(&rec(G1, 1, &[3], t, SavedKind::Left)).unwrap();
        // Exactly at the edge: still current.
        assert_eq!(
            repo.due(G1, t + TTL - 1, 10, &s).unwrap(),
            DueBatch::default()
        );
        assert_eq!(repo.due(G1, t + TTL, 10, &s).unwrap(), DueBatch::default());
        // One second past: due.
        let b = repo.due(G1, t + TTL + 1, 10, &s).unwrap();
        assert_eq!(
            b.purge,
            vec![PurgeKey::observing(&rec(G1, 1, &[3], t, SavedKind::Left))]
        );
        // Row saved after `now`: clock anomaly, never due.
        let b = repo.due(G1, t - 1, 10, &s).unwrap();
        assert_eq!((b.purge.len(), b.clock_anomalies), (0, 1));
        let b = repo.due(G1, i64::MIN, 10, &s).unwrap();
        assert_eq!((b.purge.len(), b.clock_anomalies), (0, 1));
        // One day TTL.
        let one = settings(Some("1"));
        assert_eq!(repo.due(G1, t + 86_400, 10, &one).unwrap().purge.len(), 0);
        assert_eq!(repo.due(G1, t + 86_401, 10, &one).unwrap().purge.len(), 1);
        // Extremes do not overflow.
        repo.save(&rec(G1, 2, &[3], i64::MIN, SavedKind::Kicked))
            .unwrap();
        let b = repo.due(G1, i64::MAX, 10, &s).unwrap();
        assert_eq!(b.purge.len(), 2);
    }

    #[test]
    fn compare_and_delete_spares_a_resaved_row() {
        let c = conn();
        let repo = Repository::new(&c);
        let s = settings(None);
        repo.save(&rec(G1, U1, &[3], 1_000, SavedKind::Left))
            .unwrap();
        let now = 1_000 + TTL + 5;
        let batch = repo.due(G1, now, 10, &s).unwrap();
        assert_eq!(batch.purge.len(), 1);
        let fresh = rec(G1, U1, &[4], now - 1, SavedKind::Left);
        repo.save(&fresh).unwrap();
        assert_eq!(repo.purge(G1, &batch.purge), Ok(0));
        assert_eq!(repo.load(G1, U1).unwrap(), Some(fresh));
        // A vanished row is skipped too.
        repo.forget(G1, U1).unwrap();
        assert_eq!(repo.purge(G1, &batch.purge), Ok(0));
    }

    #[test]
    fn stale_key_is_skipped_not_an_error_and_good_key_still_deleted() {
        let c = conn();
        let repo = Repository::new(&c);
        let r1 = rec(G1, U1, &[3], 10, SavedKind::Left);
        let r2 = rec(G1, U2, &[3], 20, SavedKind::Left);
        repo.save(&r1).unwrap();
        repo.save(&r2).unwrap();
        let keys = [
            PurgeKey {
                saved_at: 11,
                ..PurgeKey::observing(&r1)
            },
            PurgeKey::observing(&r2),
        ];
        assert_eq!(repo.purge(G1, &keys), Ok(1));
        assert!(repo.load(G1, U1).unwrap().is_some());
        assert_eq!(repo.load(G1, U2).unwrap(), None);
    }

    #[test]
    fn purge_is_atomic_when_a_delete_fails() {
        let c = conn();
        let repo = Repository::new(&c);
        let r1 = rec(G1, U1, &[3], 10, SavedKind::Left);
        let r2 = rec(G1, U2, &[3], 20, SavedKind::Left);
        repo.save(&r1).unwrap();
        repo.save(&r2).unwrap();
        c.execute_batch(&format!(
            "CREATE TRIGGER block BEFORE DELETE ON role_memory WHEN OLD.user = '{U2}' \
             BEGIN SELECT RAISE(ABORT, 'no'); END;"
        ))
        .unwrap();
        let keys = [PurgeKey::observing(&r1), PurgeKey::observing(&r2)];
        let err = repo.purge(G1, &keys).unwrap_err();
        assert_eq!(err, RepoError::Storage(StorageError::Sqlite));
        assert_eq!(err.code(), "sqlite_error");
        assert_eq!(repo.count(G1), Ok(2));
        assert!(repo.load(G1, U1).unwrap().is_some());
    }

    #[test]
    fn corrupt_rows_are_reported_per_row() {
        let c = conn();
        let repo = Repository::new(&c);
        let big = "18446744073709551616";
        let cases: Vec<(&str, Value, Value, Value)> = vec![
            ("11", txt("abc"), txt("left"), Value::Integer(1)),
            ("12", txt("0"), txt("left"), Value::Integer(1)),
            ("13", txt("-5"), txt("left"), Value::Integer(1)),
            ("14", txt("2,1"), txt("left"), Value::Integer(1)),
            ("15", txt("1,1"), txt("left"), Value::Integer(1)),
            ("16", txt(""), txt("left"), Value::Integer(1)),
            ("17", txt("01"), txt("left"), Value::Integer(1)),
            ("18", txt(big), txt("left"), Value::Integer(1)),
            ("19", txt("5"), txt("banned"), Value::Integer(1)),
            ("20", txt("5"), txt("left"), txt("x")),
            (
                "21",
                Value::Blob(b"5".to_vec()),
                txt("left"),
                Value::Integer(1),
            ),
            ("22", txt("5,"), txt("left"), Value::Integer(1)),
            ("23", txt(" 5"), txt("left"), Value::Integer(1)),
            ("24", txt(&G1.to_string()), txt("left"), Value::Integer(1)),
            ("25", txt("5"), txt("left"), Value::Real(1.5)),
        ];
        for (u, roles, kind, at) in cases.iter().cloned() {
            raw(&c, G1, u, roles, kind, at);
            let user: u64 = u.parse().unwrap();
            assert_eq!(repo.load(G1, user), Err(RepoError::CorruptRow), "user {u}");
        }
        assert_eq!(RepoError::CorruptRow.code(), "corrupt_row");
    }

    #[test]
    fn due_reports_corrupt_rows_and_keeps_going() {
        let c = conn();
        let repo = Repository::new(&c);
        let s = settings(None);
        let r1 = rec(G1, U1, &[3], 100, SavedKind::Left);
        repo.save(&r1).unwrap();
        raw(&c, G1, "31", txt("x"), txt("left"), Value::Integer(50));
        raw(&c, G1, "abc", txt("5"), txt("left"), Value::Integer(60));
        raw(&c, G1, "032", txt("5"), txt("left"), Value::Integer(70));
        raw(
            &c,
            G1,
            "33",
            txt("5"),
            txt("left"),
            Value::Integer(i64::MAX),
        );
        let b = repo.due(G1, 100 + TTL + 1, 10, &s).unwrap();
        assert_eq!(b.purge, vec![PurgeKey::observing(&r1)]);
        assert_eq!(b.corrupt, vec![31]);
        assert_eq!(b.unkeyed_corrupt, 2);
        assert_eq!(b.clock_anomalies, 1);
        // Nothing was deleted by `due`.
        assert_eq!(repo.count(G1), Ok(5));
    }

    const T0: i64 = 1_000_000_000;
    const LATE: i64 = T0 + TTL + 5;

    /// Saves `r` (expired at `LATE`) and returns the key `due` hands out for it.
    fn due_key(repo: &Repository<'_>, r: &SavedRecord) -> PurgeKey {
        repo.save(r).unwrap();
        let batch = repo.due(r.guild(), LATE, 10, &settings(None)).unwrap();
        *batch.purge.iter().find(|k| k.user == r.user()).unwrap()
    }

    fn stored(c: &Connection, user: u64) -> (Value, Value, Value) {
        c.query_row(
            "SELECT roles, kind, saved_at FROM role_memory WHERE guild = ?1 AND user = ?2",
            params![G1.to_string(), user.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
    }

    fn damage(c: &Connection, user: u64, column: &str, value: Value) {
        c.execute(
            &format!("UPDATE role_memory SET {column} = ?1 WHERE guild = ?2 AND user = ?3"),
            params![value, G1.to_string(), user.to_string()],
        )
        .unwrap();
    }

    #[test]
    fn purge_spares_a_row_damaged_between_due_and_purge() {
        let damages: [(&str, Value); 7] = [
            ("roles", txt("x")),
            ("roles", txt("2,1")),
            ("roles", txt("5,5")),
            ("roles", txt("")),
            ("roles", Value::Blob(b"3".to_vec())),
            ("kind", txt("banned")),
            ("saved_at", txt("x")),
        ];
        for (column, bad) in damages {
            let c = conn();
            let repo = Repository::new(&c);
            let key = due_key(&repo, &rec(G1, U1, &[3, 4], T0, SavedKind::Left));
            damage(&c, U1, column, bad);
            let before = stored(&c, U1);
            assert_eq!(repo.load(G1, U1), Err(RepoError::CorruptRow), "{column}");
            assert_eq!(repo.purge(G1, &[key]), Ok(0), "{column}");
            assert_eq!(stored(&c, U1), before, "{column}");
            assert_eq!(repo.count(G1), Ok(1), "{column}");
            let batch = repo.due(G1, LATE, 10, &settings(None)).unwrap();
            assert_eq!(batch.corrupt, vec![U1], "{column}");
            assert!(batch.purge.is_empty(), "{column}");
        }
    }

    #[test]
    fn same_second_resave_with_other_content_is_spared() {
        let variants: [(&[u64], SavedKind); 3] = [
            (&[3, 5], SavedKind::Left),
            (&[3, 4], SavedKind::Kicked),
            (&[7], SavedKind::Kicked),
        ];
        for (roles, kind) in variants {
            let c = conn();
            let repo = Repository::new(&c);
            let key = due_key(&repo, &rec(G1, U1, &[3, 4], T0, SavedKind::Left));
            let newer = rec(G1, U1, roles, T0, kind);
            assert_eq!(repo.save(&newer), Ok(SaveOutcome::Replaced));
            assert_eq!(repo.purge(G1, &[key]), Ok(0), "{roles:?} {kind:?}");
            assert_eq!(repo.load(G1, U1).unwrap(), Some(newer));
        }
    }

    #[test]
    fn identical_resave_in_the_same_second_is_indistinguishable() {
        // Documented limit: byte-identical content at the same second carries no new
        // information, so the old observation still matches and the row is purged.
        let c = conn();
        let repo = Repository::new(&c);
        let r = rec(G1, U1, &[3, 4], T0, SavedKind::Left);
        let key = due_key(&repo, &r);
        assert_eq!(repo.save(&r), Ok(SaveOutcome::Replaced));
        assert_eq!(repo.purge(G1, &[key]), Ok(1));
        assert_eq!(repo.load(G1, U1), Ok(None));
    }

    #[test]
    fn a_key_that_does_not_match_the_row_is_skipped() {
        let c = conn();
        let repo = Repository::new(&c);
        let r1 = rec(G1, U1, &[3, 4], T0, SavedKind::Left);
        let r2 = rec(G1, U2, &[5], T0, SavedKind::Left);
        repo.save(&r1).unwrap();
        repo.save(&r2).unwrap();
        let k1 = PurgeKey::observing(&r1);
        let flipped = PurgeKey {
            digest: k1.digest ^ 1,
            ..k1
        };
        let crossed = PurgeKey {
            digest: PurgeKey::observing(&r2).digest,
            ..k1
        };
        assert_eq!(repo.purge(G1, &[flipped, crossed]), Ok(0));
        assert_eq!(repo.count(G1), Ok(2));
        assert_eq!(repo.purge(G1, &[k1]), Ok(1));
    }

    #[test]
    fn mixed_batch_deletes_only_rows_still_as_observed() {
        let c = conn();
        let repo = Repository::new(&c);
        let (a, b, cc, d, e) = (801, 802, 803, 804, 805);
        let keys: Vec<PurgeKey> = [a, b, cc, d, e]
            .iter()
            .map(|&u| due_key(&repo, &rec(G1, u, &[3], T0, SavedKind::Left)))
            .collect();
        damage(&c, b, "kind", txt("banned"));
        let damaged = stored(&c, b);
        let newer = rec(G1, cc, &[9], T0, SavedKind::Left);
        repo.save(&newer).unwrap();
        assert_eq!(repo.forget(G1, d), Ok(true));
        assert_eq!(repo.purge(G1, &keys), Ok(2));
        assert_eq!(repo.load(G1, a), Ok(None));
        assert_eq!(repo.load(G1, e), Ok(None));
        assert_eq!(repo.load(G1, cc).unwrap(), Some(newer));
        assert_eq!(stored(&c, b), damaged);
        assert_eq!(repo.count(G1), Ok(2));
    }

    #[test]
    fn storage_failure_rolls_back_a_mixed_batch_and_retry_still_spares_damage() {
        let c = conn();
        let repo = Repository::new(&c);
        let (a, b, cc) = (801, 802, 803);
        let keys: Vec<PurgeKey> = [a, b, cc]
            .iter()
            .map(|&u| due_key(&repo, &rec(G1, u, &[3], T0, SavedKind::Left)))
            .collect();
        damage(&c, b, "roles", txt("x"));
        let damaged = stored(&c, b);
        c.execute_batch(&format!(
            "CREATE TRIGGER block BEFORE DELETE ON role_memory WHEN OLD.user = '{cc}' \
             BEGIN SELECT RAISE(ABORT, 'no'); END;"
        ))
        .unwrap();
        assert_eq!(
            repo.purge(G1, &keys),
            Err(RepoError::Storage(StorageError::Sqlite))
        );
        assert_eq!(repo.count(G1), Ok(3));
        assert!(repo.load(G1, a).unwrap().is_some());
        assert_eq!(stored(&c, b), damaged);
        c.execute_batch("DROP TRIGGER block;").unwrap();
        assert_eq!(repo.purge(G1, &keys), Ok(2));
        assert_eq!(stored(&c, b), damaged);
        assert_eq!(repo.count(G1), Ok(1));
    }

    #[test]
    fn content_digest_known_answers() {
        // FNV-1a 64 over "<ascending roles>|<kind>", the stored text form.
        let big = i64::MAX as u64;
        assert_eq!(
            content_digest(&[1, 2], SavedKind::Left),
            0xca83_13c6_cd41_64db
        );
        assert_eq!(
            content_digest(&[1, 2], SavedKind::Kicked),
            0xeab7_2b7a_949c_1a89
        );
        assert_eq!(content_digest(&[3], SavedKind::Left), 0xf92a_2271_82ca_fb37);
        assert_eq!(
            content_digest(&[1, 2, big, big + 1, u64::MAX], SavedKind::Kicked),
            0xa9bf_bfc2_b600_f1e3
        );
        let k = PurgeKey::observing(&rec(G1, U1, &[1, 2], 77, SavedKind::Left));
        assert_eq!(
            (k.user, k.saved_at, k.digest),
            (U1, 77, 0xca83_13c6_cd41_64db)
        );
    }

    #[test]
    fn an_integer_in_a_text_column_is_coerced_and_not_corrupt() {
        // Characterization of the historical RED fixture "21": SQLite's TEXT affinity
        // stores Integer(5) as the text "5", which is a valid role set, so only a Blob is
        // a genuinely non-text roles value.
        let c = conn();
        let repo = Repository::new(&c);
        raw(
            &c,
            G1,
            "21",
            Value::Integer(5),
            txt("left"),
            Value::Integer(1),
        );
        let kind: String = c
            .query_row("SELECT typeof(roles) FROM role_memory", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kind, "text");
        let got = repo.load(G1, 21).unwrap().unwrap();
        assert_eq!(got.roles(), &[5]);
        raw(
            &c,
            G1,
            "22",
            Value::Blob(b"5".to_vec()),
            txt("left"),
            Value::Integer(1),
        );
        assert_eq!(repo.load(G1, 22), Err(RepoError::CorruptRow));
    }

    #[test]
    fn migration_is_idempotent() {
        let mut c = Connection::open_in_memory().unwrap();
        assert_eq!(migrate(&mut c), Ok(1));
        Repository::new(&c)
            .save(&rec(G1, U1, &[3], 1, SavedKind::Left))
            .unwrap();
        assert_eq!(storage::migrate(&mut c, FEATURE, MIGRATIONS), Ok(1));
        assert_eq!(migrate(&mut c), Ok(1));
        assert_eq!(FEATURE, "role_memory");
        assert!(Repository::new(&c).load(G1, U1).unwrap().is_some());
        let idx: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='role_memory_sweep'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(idx, 1);
    }

    #[test]
    fn unmigrated_connection_is_a_stable_storage_error() {
        let c = Connection::open_in_memory().unwrap();
        let err = Repository::new(&c).count(G1).unwrap_err();
        assert_eq!(err.code(), "sqlite_error");
    }

    #[test]
    fn nothing_leaks_ids_roles_or_sql() {
        let c = conn();
        let repo = Repository::new(&c);
        let s = settings(None);
        let r = rec(
            G1,
            777_123_456,
            &[888_654_321, 999],
            123_456_789,
            SavedKind::Left,
        );
        repo.save(&r).unwrap();
        raw(
            &c,
            G1,
            "777123457",
            txt("zz"),
            txt("left"),
            Value::Integer(1),
        );
        let batch = repo.due(G1, i64::MAX, 10, &s).unwrap();
        let mut text = vec![
            format!("{batch:?}"),
            format!("{:?}", batch.purge[0]),
            format!("{repo:?}"),
            format!("{:?}", SaveOutcome::Replaced),
        ];
        for e in [
            RepoError::CorruptRow,
            RepoError::InvalidInput,
            RepoError::Storage(StorageError::Sqlite),
            repo.load(G1, 777_123_457).unwrap_err(),
            Repository::new(&Connection::open_in_memory().unwrap())
                .count(G1)
                .unwrap_err(),
        ] {
            text.push(format!("{e}"));
            text.push(format!("{e:?}"));
        }
        for t in &text {
            for needle in [
                "777",
                "888",
                "654321",
                "123456789",
                "role_memory",
                "SELECT",
                "zz",
            ] {
                assert!(!t.contains(needle), "{t} contains {needle}");
            }
        }
        assert_eq!(text[1], "PurgeKey { user: \"[id]\", .. }");
        assert_eq!(
            text[0],
            "DueBatch { purge_count: 1, clock_anomalies: 0, corrupt_count: 1, unkeyed_corrupt: 0 }"
        );
    }

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    #[test]
    fn seeded_sweep_matches_a_model() {
        let c = conn();
        let repo = Repository::new(&c);
        let s = settings(Some("1"));
        let day = 86_400i64;
        let guilds = [G1, G2];
        let users = [U1, U2, 3, u64::MAX, i64::MAX as u64 + 1, 77];
        let pool = [1u64, 2, 40, i64::MAX as u64, u64::MAX, 123_456_789_012];
        let mut model: HashMap<(u64, u64), (SavedRecord, i64)> = HashMap::new();
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let mut now = 10 * day;
        for _ in 0..20_000 {
            now += rng.below(day as u64 / 2) as i64;
            let g = guilds[rng.below(2) as usize];
            let u = users[rng.below(6) as usize];
            match rng.below(5) {
                0 | 1 => {
                    let n = 1 + rng.below(4) as usize;
                    let roles: Vec<u64> = (0..n).map(|_| pool[rng.below(6) as usize]).collect();
                    let at = now - rng.below(3 * day as u64) as i64 + day;
                    let kind = if rng.below(2) == 0 {
                        SavedKind::Left
                    } else {
                        SavedKind::Kicked
                    };
                    let r = rec(g, u, &roles, at, kind);
                    let expect = if model.contains_key(&(g, u)) {
                        SaveOutcome::Replaced
                    } else {
                        SaveOutcome::Inserted
                    };
                    assert_eq!(repo.save(&r), Ok(expect));
                    model.insert((g, u), (r, at));
                }
                2 => {
                    assert_eq!(repo.forget(g, u), Ok(model.remove(&(g, u)).is_some()));
                }
                3 => {
                    let got = repo.load(g, u).unwrap();
                    assert_eq!(got.as_ref(), model.get(&(g, u)).map(|m| &m.0));
                }
                _ => {
                    let batch = repo.due(g, now, 7, &s).unwrap();
                    let mut keys = batch.purge.clone();
                    // Re-save one candidate fresh between due and purge.
                    let mut spared = None;
                    if !keys.is_empty() && rng.below(2) == 0 {
                        let k = keys[rng.below(keys.len() as u64) as usize];
                        let r = rec(g, k.user, &[5], now, SavedKind::Left);
                        repo.save(&r).unwrap();
                        model.insert((g, k.user), (r, now));
                        spared = Some(k.user);
                    }
                    for k in &keys {
                        let (_, at) = &model[&(g, k.user)];
                        if Some(k.user) != spared {
                            assert_eq!(*at, k.saved_at);
                            assert!(i128::from(now) - i128::from(*at) > i128::from(day));
                        }
                    }
                    let expect = keys.iter().filter(|k| Some(k.user) != spared).count() as u64;
                    assert_eq!(repo.purge(g, &keys), Ok(expect));
                    keys.retain(|k| Some(k.user) != spared);
                    for k in keys {
                        model.remove(&(g, k.user));
                    }
                }
            }
        }
        for g in guilds {
            let want = model.keys().filter(|k| k.0 == g).count() as u64;
            assert_eq!(repo.count(g), Ok(want));
            for u in users {
                assert_eq!(
                    repo.load(g, u).unwrap().as_ref(),
                    model.get(&(g, u)).map(|m| &m.0)
                );
            }
        }
    }

    #[test]
    fn r3_corrupt_prefix_must_not_hide_later_expired_row() {
        let c = conn();
        let repo = Repository::new(&c);
        let s = settings(None);
        raw(
            &c,
            G1,
            &U1.to_string(),
            txt("not-roles"),
            txt("left"),
            Value::Integer(T0),
        );
        let later = rec(G1, U2, &[9], T0 + 10, SavedKind::Left);
        assert_eq!(repo.save(&later), Ok(SaveOutcome::Inserted));
        let now = T0 + 10 + TTL + 5;

        let first = repo.due_after(G1, now, 1, None, &s).unwrap();
        assert!(first.batch.purge.is_empty());
        assert_eq!(first.batch.corrupt, vec![U1]);
        assert!(first.next.is_some());

        let second = repo.due_after(G1, now, 1, first.next.as_ref(), &s).unwrap();
        assert_eq!(second.batch.purge, vec![PurgeKey::observing(&later)]);
        assert!(second.batch.corrupt.is_empty());
        assert_eq!(second.next, None);

        // Corrupt row remains stored; purging the second page deletes only the valid expired row.
        assert_eq!(repo.count(G1), Ok(2));
        assert_eq!(repo.load(G1, U1), Err(RepoError::CorruptRow));
        assert_eq!(repo.load(G1, U2).unwrap().as_ref(), Some(&later));
        assert_eq!(repo.purge(G1, &second.batch.purge), Ok(1));
        assert_eq!(repo.count(G1), Ok(1));
        assert_eq!(repo.load(G1, U1), Err(RepoError::CorruptRow));
    }

    #[test]
    fn due_after_reaches_later_row_when_page_still_has_room() {
        let c = conn();
        let repo = Repository::new(&c);
        let s = settings(None);
        raw(
            &c,
            G1,
            &U1.to_string(),
            txt("not-roles"),
            txt("left"),
            Value::Integer(T0),
        );
        let later = rec(G1, U2, &[9], T0 + 10, SavedKind::Left);
        assert_eq!(repo.save(&later), Ok(SaveOutcome::Inserted));
        let now = T0 + 10 + TTL + 5;

        let page = repo.due_after(G1, now, 10, None, &s).unwrap();
        assert_eq!(page.batch.corrupt, vec![U1]);
        assert_eq!(page.batch.purge, vec![PurgeKey::observing(&later)]);
        assert_eq!(page.next, None);
        assert_eq!(repo.count(G1), Ok(2));
    }

    #[test]
    fn due_after_advances_across_corrupt_prefix_of_max_batch() {
        let c = conn();
        let repo = Repository::new(&c);
        let s = settings(None);
        for i in 0..u64::from(MAX_BATCH) {
            let user = if i % 2 == 0 {
                (10_000 + i).to_string()
            } else {
                format!("bad-{i}")
            };
            raw(
                &c,
                G1,
                &user,
                txt("not-roles"),
                txt("left"),
                Value::Integer(T0 + i as i64),
            );
        }
        let later = rec(
            G1,
            99_999,
            &[4],
            T0 + i64::from(MAX_BATCH) + 1,
            SavedKind::Kicked,
        );
        assert_eq!(repo.save(&later), Ok(SaveOutcome::Inserted));
        let now = T0 + i64::from(MAX_BATCH) + 1 + TTL + 5;

        let first = repo.due_after(G1, now, MAX_BATCH, None, &s).unwrap();
        assert!(first.batch.purge.is_empty());
        assert_eq!(
            first.batch.corrupt.len() + first.batch.unkeyed_corrupt,
            MAX_BATCH as usize
        );
        assert!(first.next.is_some());

        let second = repo
            .due_after(G1, now, u32::MAX, first.next.as_ref(), &s)
            .unwrap();
        assert_eq!(second.batch.purge, vec![PurgeKey::observing(&later)]);
        assert!(second.batch.corrupt.is_empty());
        assert_eq!(second.batch.unkeyed_corrupt, 0);
        assert_eq!(second.next, None);
        assert_eq!(repo.count(G1), Ok(u64::from(MAX_BATCH) + 1));
    }

    #[test]
    fn due_after_rejects_zero_guild_and_mismatched_cursor_guild() {
        let c = conn();
        let repo = Repository::new(&c);
        let s = settings(None);
        assert_eq!(
            repo.due_after(0, NOW, 1, None, &s).unwrap_err(),
            RepoError::InvalidInput
        );
        repo.save(&rec(G1, U1, &[3], T0, SavedKind::Left)).unwrap();
        repo.save(&rec(G1, U2, &[4], T0 + 1, SavedKind::Left))
            .unwrap();
        repo.save(&rec(G2, U1, &[5], T0, SavedKind::Left)).unwrap();
        let now = T0 + TTL + 10;

        let first = repo.due_after(G1, now, 1, None, &s).unwrap();
        let cursor = first.next.as_ref().unwrap();
        assert_eq!(
            repo.due_after(G2, now, 1, Some(cursor), &s).unwrap_err(),
            RepoError::InvalidInput
        );
        assert_eq!(
            repo.due_after(G2, now, 0, Some(cursor), &s).unwrap_err(),
            RepoError::InvalidInput
        );
        // Guild isolation: G2's row is never returned when continuing G1.
        let second = repo.due_after(G1, now, 10, Some(cursor), &s).unwrap();
        assert_eq!(second.batch.purge.len(), 1);
        assert_eq!(second.batch.purge[0].user, U2);
        assert_eq!(second.next, None);
    }

    #[test]
    fn due_after_zero_limit_returns_empty_without_cursor() {
        let c = conn();
        let repo = Repository::new(&c);
        let s = settings(None);
        repo.save(&rec(G1, U1, &[3], T0, SavedKind::Left)).unwrap();
        let page = repo.due_after(G1, T0 + TTL + 5, 0, None, &s).unwrap();
        assert_eq!(page.batch, DueBatch::default());
        assert_eq!(page.next, None);
    }

    #[test]
    fn due_after_tiebreaks_equal_saved_at_by_user_length_and_lex_order() {
        let c = conn();
        let repo = Repository::new(&c);
        let s = settings(None);
        raw(&c, G1, "9", txt("bad"), txt("left"), Value::Integer(T0));
        raw(&c, G1, "10", txt("bad"), txt("left"), Value::Integer(T0));
        let expired = rec(G1, 11, &[3], T0, SavedKind::Left);
        repo.save(&expired).unwrap();
        let now = T0 + TTL + 5;

        let p1 = repo.due_after(G1, now, 1, None, &s).unwrap();
        assert_eq!(p1.batch.corrupt, vec![9]);
        assert!(p1.next.is_some());

        let p2 = repo.due_after(G1, now, 1, p1.next.as_ref(), &s).unwrap();
        assert_eq!(p2.batch.corrupt, vec![10]);
        assert!(p2.next.is_some());

        let p3 = repo.due_after(G1, now, 1, p2.next.as_ref(), &s).unwrap();
        assert_eq!(p3.batch.purge, vec![PurgeKey::observing(&expired)]);
        assert_eq!(p3.next, None);
    }

    #[test]
    fn due_after_debug_hides_ids_and_sql() {
        let c = conn();
        let repo = Repository::new(&c);
        let s = settings(None);
        repo.save(&rec(G1, 777_123_456, &[888_654_321], T0, SavedKind::Left))
            .unwrap();
        repo.save(&rec(
            G1,
            777_123_457,
            &[888_654_322],
            T0 + 1,
            SavedKind::Left,
        ))
        .unwrap();
        let page = repo.due_after(G1, T0 + TTL + 10, 1, None, &s).unwrap();
        let cursor = page.next.as_ref().unwrap();
        let text = [format!("{page:?}"), format!("{cursor:?}")];
        for t in &text {
            for needle in ["777", "888", "role_memory", "SELECT", &T0.to_string()] {
                assert!(!t.contains(needle), "{t} contains {needle}");
            }
        }
    }
}
