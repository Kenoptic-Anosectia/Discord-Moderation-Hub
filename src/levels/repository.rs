//! SQLite persistence for XP (LV2).
//!
//! One row per `(guild, user)` in `xp_members` inside the shared core database. Holds no
//! Discord types and reads no clock: the caller passes ids and `now`.
//!
//! ## What the columns mean
//!
//! * `xp` is the member's total XP (stored as a signed 64-bit integer; a total above
//!   `i64::MAX` is stored as `i64::MAX`).
//! * `level` is the level whose REWARD ROLES were last settled, NOT the level the XP reaches
//!   (that is derived from `xp` and the curve every time). An award never moves it; only
//!   [`Repository::settle_level`] does. So a level whose roles could not be written yet (a
//!   safeword-restricted member, a failed write, a shadow-mode award) is still owed, and the
//!   difference between this column and the XP level is what the runtime retries.
//! * `last_award_at` is the unix second of the last award.
//!
//! Every query names its guild. A row that cannot be read back exactly is a stable
//! [`RepoError::CorruptRow`], never a default and never a panic.
//!
//! The three compare-and-swap writes ([`Repository::upsert_award`] on an existing row,
//! [`Repository::remove_xp`] and [`Repository::settle_level`]) also require the WHOLE row to be
//! valid, not just the column they compare: a row that [`Repository::get`] would refuse (damage
//! done outside this module after the writer read it) is left exactly as found and the write
//! reports `Ok(false)`.

use super::policy::MAX_LEVEL;
use crate::storage::{self, Migration, StorageError};
use rusqlite::types::Value;
use rusqlite::{params, Connection, OptionalExtension};

/// Feature name used with `storage::migrate`.
pub const FEATURE: &str = "levels";
/// Largest page the leaderboard query returns; a larger request is capped to this.
pub const MAX_PAGE_SIZE: u32 = 25;

const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    sql: "CREATE TABLE xp_members (\
          guild TEXT NOT NULL, \
          user TEXT NOT NULL, \
          xp INTEGER NOT NULL, \
          level INTEGER NOT NULL, \
          last_award_at INTEGER, \
          PRIMARY KEY (guild, user));\
          CREATE INDEX xp_members_rank ON xp_members (guild, xp DESC);",
}];

/// The whole-row validity predicate appended to every XP compare-and-swap `UPDATE`: every
/// column holds exactly what [`Repository::get`] accepts. `$max` is the placeholder that the
/// statement binds to [`MAX_LEVEL`].
macro_rules! whole_row_is_valid {
    ($max:literal) => {
        concat!(
            "typeof(xp) = 'integer' AND xp >= 0 \
             AND typeof(level) = 'integer' AND level BETWEEN 0 AND ",
            $max,
            " AND (last_award_at IS NULL OR typeof(last_award_at) = 'integer')"
        )
    };
}

/// Stable error codes. Never carries SQL text, a path or an id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoError {
    /// A stored column has the wrong type or an impossible value.
    CorruptRow,
    /// The caller passed an id of zero or an impossible write.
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

/// One member's stored row (the guild and user are the caller's own arguments).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberRow {
    /// Total XP.
    pub xp: u64,
    /// The level whose reward roles were last settled (see the module doc).
    pub level: u32,
    /// Unix seconds of the last award.
    pub last_award_at: Option<i64>,
}

/// One leaderboard entry. `Debug` hides the user id.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct LeaderEntry {
    /// The member.
    pub user: u64,
    /// Total XP.
    pub xp: u64,
    /// The settled level column (see the module doc).
    pub level: u32,
}

impl std::fmt::Debug for LeaderEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LeaderEntry")
            .field("user", &"[id]")
            .field("xp", &self.xp)
            .field("level", &self.level)
            .finish()
    }
}

/// What a compare-and-swap award expects to find.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Expected {
    /// The XP total the writer read.
    pub xp: u64,
    /// The last-award time the writer read.
    pub last_award_at: Option<i64>,
}

/// One award write. `expected: None` means "the writer saw no row".
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct AwardWrite {
    /// The guild.
    pub guild: u64,
    /// The member.
    pub user: u64,
    /// What the writer read.
    pub expected: Option<Expected>,
    /// The new XP total.
    pub new_xp: u64,
    /// The new last-award time.
    pub new_last_award_at: i64,
}

impl std::fmt::Debug for AwardWrite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AwardWrite")
            .field("new_xp", &self.new_xp)
            .finish_non_exhaustive()
    }
}

/// One XP removal write (compare-and-swap on the previous XP).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RemoveWrite {
    /// The guild.
    pub guild: u64,
    /// The member.
    pub user: u64,
    /// The XP total the writer read.
    pub expected_xp: u64,
    /// The new, lower or equal, total.
    pub new_xp: u64,
}

impl std::fmt::Debug for RemoveWrite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoveWrite")
            .field("new_xp", &self.new_xp)
            .finish_non_exhaustive()
    }
}

/// One settle write (compare-and-swap on the previous settled level).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SettleWrite {
    /// The guild.
    pub guild: u64,
    /// The member.
    pub user: u64,
    /// The settled level the writer read.
    pub expected_level: u32,
    /// The level whose roles are now settled.
    pub new_level: u32,
}

impl std::fmt::Debug for SettleWrite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SettleWrite")
            .field("new_level", &self.new_level)
            .finish_non_exhaustive()
    }
}

/// Apply the levels migration to an opened connection. Returns the resulting version.
pub fn migrate(conn: &mut Connection) -> Result<u32, StorageError> {
    storage::migrate(conn, FEATURE, MIGRATIONS)
}

/// Both ids must be real (non-zero) Discord ids.
fn check_ids(guild: u64, user: u64) -> Result<(), RepoError> {
    if guild == 0 || user == 0 {
        Err(RepoError::InvalidInput)
    } else {
        Ok(())
    }
}

/// A total as stored: above `i64::MAX` it is stored as `i64::MAX`.
fn stored_xp(xp: u64) -> i64 {
    i64::try_from(xp).unwrap_or(i64::MAX)
}

/// A stored integer column as a non-negative number, or a corrupt row.
fn non_negative(value: Value) -> Result<u64, RepoError> {
    match value {
        Value::Integer(n) => u64::try_from(n).map_err(|_| RepoError::CorruptRow),
        _ => Err(RepoError::CorruptRow),
    }
}

fn read_level(value: Value) -> Result<u32, RepoError> {
    let level = non_negative(value)?;
    if level > u64::from(MAX_LEVEL) {
        return Err(RepoError::CorruptRow);
    }
    Ok(level as u32)
}

fn read_last_award(value: Value) -> Result<Option<i64>, RepoError> {
    match value {
        Value::Null => Ok(None),
        Value::Integer(n) => Ok(Some(n)),
        _ => Err(RepoError::CorruptRow),
    }
}

/// A user key as stored: plain ASCII decimal digits that fit a `u64` and are not zero.
fn read_user(value: Value) -> Result<u64, RepoError> {
    let Value::Text(text) = value else {
        return Err(RepoError::CorruptRow);
    };
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(RepoError::CorruptRow);
    }
    match text.parse::<u64>() {
        Ok(id) if id != 0 => Ok(id),
        _ => Err(RepoError::CorruptRow),
    }
}

/// XP store over one core-database connection.
#[derive(Debug)]
pub struct Repository {
    conn: Connection,
}

impl Repository {
    /// Opens the core database (refusing `reserved` paths) and applies the migration.
    pub fn open(path: &str, reserved: &[std::path::PathBuf]) -> Result<Self, RepoError> {
        Self::new(storage::open(path, reserved)?)
    }

    /// Applies the migration to an already opened connection.
    pub fn new(mut conn: Connection) -> Result<Self, RepoError> {
        migrate(&mut conn)?;
        Ok(Self { conn })
    }

    /// Loads one member's row. `Ok(None)` means no row yet.
    ///
    /// A row that cannot be read back exactly is an error, never a default: a damaged row
    /// must not look like "no XP".
    pub fn get(&self, guild: u64, user: u64) -> Result<Option<MemberRow>, RepoError> {
        check_ids(guild, user)?;
        let raw = self
            .conn
            .query_row(
                "SELECT xp, level, last_award_at FROM xp_members WHERE guild = ?1 AND user = ?2",
                params![guild.to_string(), user.to_string()],
                |r| {
                    Ok((
                        r.get::<_, Value>(0)?,
                        r.get::<_, Value>(1)?,
                        r.get::<_, Value>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((xp, level, last_award_at)) = raw else {
            return Ok(None);
        };
        Ok(Some(MemberRow {
            xp: non_negative(xp)?,
            level: read_level(level)?,
            last_award_at: read_last_award(last_award_at)?,
        }))
    }

    /// Writes one award as a compare-and-swap. `Ok(true)` means it landed; `Ok(false)` means
    /// another writer got there first and nothing was written.
    ///
    /// A first award (`expected: None`) inserts the row with settled level 0 and loses if a
    /// row exists. An update needs the same XP AND the same last-award time the writer read.
    /// The settled level is never touched by an award. An update also needs the whole row to be
    /// valid (see the module doc); a damaged row loses like any other lost compare.
    pub fn upsert_award(&mut self, write: &AwardWrite) -> Result<bool, RepoError> {
        check_ids(write.guild, write.user)?;
        let guild = write.guild.to_string();
        let user = write.user.to_string();
        let changed = match write.expected {
            None => self.conn.execute(
                "INSERT INTO xp_members (guild, user, xp, level, last_award_at) \
                 VALUES (?1, ?2, ?3, 0, ?4) ON CONFLICT (guild, user) DO NOTHING",
                params![
                    guild,
                    user,
                    stored_xp(write.new_xp),
                    write.new_last_award_at
                ],
            )?,
            Some(expected) => self.conn.execute(
                concat!(
                    "UPDATE xp_members SET xp = ?3, last_award_at = ?4 \
                     WHERE guild = ?1 AND user = ?2 AND xp = ?5 AND last_award_at IS ?6 AND ",
                    whole_row_is_valid!("?7")
                ),
                params![
                    guild,
                    user,
                    stored_xp(write.new_xp),
                    write.new_last_award_at,
                    stored_xp(expected.xp),
                    expected.last_award_at,
                    MAX_LEVEL
                ],
            )?,
        };
        Ok(changed == 1)
    }

    /// Lowers a member's XP as a compare-and-swap. A new total above the expected one is
    /// refused as `InvalidInput`. `Ok(false)` means the row changed under the writer, or is not
    /// a valid row any more (see the module doc).
    pub fn remove_xp(&mut self, write: &RemoveWrite) -> Result<bool, RepoError> {
        check_ids(write.guild, write.user)?;
        if write.new_xp > write.expected_xp {
            return Err(RepoError::InvalidInput);
        }
        let changed = self.conn.execute(
            concat!(
                "UPDATE xp_members SET xp = ?3 WHERE guild = ?1 AND user = ?2 AND xp = ?4 AND ",
                whole_row_is_valid!("?5")
            ),
            params![
                write.guild.to_string(),
                write.user.to_string(),
                stored_xp(write.new_xp),
                stored_xp(write.expected_xp),
                MAX_LEVEL
            ],
        )?;
        Ok(changed == 1)
    }

    /// Records that the reward roles of `new_level` are settled, as a compare-and-swap. `Ok(false)`
    /// also covers a row that is not valid any more (see the module doc).
    pub fn settle_level(&mut self, write: &SettleWrite) -> Result<bool, RepoError> {
        check_ids(write.guild, write.user)?;
        if write.new_level > MAX_LEVEL || write.expected_level > MAX_LEVEL {
            return Err(RepoError::InvalidInput);
        }
        let changed = self.conn.execute(
            concat!(
                "UPDATE xp_members SET level = ?3 WHERE guild = ?1 AND user = ?2 AND level = ?4 \
                 AND ",
                whole_row_is_valid!("?5")
            ),
            params![
                write.guild.to_string(),
                write.user.to_string(),
                write.new_level,
                write.expected_level,
                MAX_LEVEL
            ],
        )?;
        Ok(changed == 1)
    }

    /// One page of a guild's leaderboard: XP descending, then user ascending (numerically).
    /// `page` counts from 0; `page_size` is capped at [`MAX_PAGE_SIZE`].
    ///
    /// The user key is TEXT; ordering by its length first and then its text orders canonical
    /// decimal ids numerically, so the order is stable and the same on every run.
    pub fn leaderboard(
        &self,
        guild: u64,
        page: u32,
        page_size: u32,
    ) -> Result<Vec<LeaderEntry>, RepoError> {
        check_ids(guild, 1)?;
        let size = page_size.min(MAX_PAGE_SIZE);
        if size == 0 {
            return Ok(Vec::new());
        }
        let offset = i64::from(page) * i64::from(size);
        let mut stmt = self.conn.prepare(
            "SELECT user, xp, level, last_award_at FROM xp_members WHERE guild = ?1 \
             ORDER BY xp DESC, length(user) ASC, user ASC LIMIT ?2 OFFSET ?3",
        )?;
        let rows = stmt.query_map(params![guild.to_string(), i64::from(size), offset], |r| {
            Ok((
                r.get::<_, Value>(0)?,
                r.get::<_, Value>(1)?,
                r.get::<_, Value>(2)?,
                r.get::<_, Value>(3)?,
            ))
        })?;
        let mut entries = Vec::new();
        for row in rows {
            let (user, xp, level, last_award_at) = row?;
            // The whole row must read back exactly, even the column the board does not show.
            read_last_award(last_award_at)?;
            entries.push(LeaderEntry {
                user: read_user(user)?,
                xp: non_negative(xp)?,
                level: read_level(level)?,
            });
        }
        Ok(entries)
    }

    /// Erases one member's row (privacy erasure). `Ok(true)` when a row existed.
    ///
    /// A member who merely LEFT the guild is not erased: the runtime hides them from the
    /// leaderboard and keeps the row, so a member who comes back keeps their XP.
    pub fn forget(&mut self, guild: u64, user: u64) -> Result<bool, RepoError> {
        check_ids(guild, user)?;
        let changed = self.conn.execute(
            "DELETE FROM xp_members WHERE guild = ?1 AND user = ?2",
            params![guild.to_string(), user.to_string()],
        )?;
        Ok(changed == 1)
    }

    /// The connection, for a test or a caller that must reach the shared database.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage;
    use std::path::PathBuf;

    const G1: u64 = 1_000_001;
    const G2: u64 = 1_000_002;
    const U1: u64 = 2_000_001;
    const U2: u64 = 2_000_002;
    const U3: u64 = 2_000_003;

    fn scratch(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("lv2-tests")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("core.sqlite")
    }

    fn mem() -> Repository {
        Repository::open(":memory:", &[]).unwrap()
    }

    fn first_award(guild: u64, user: u64, xp: u64, at: i64) -> AwardWrite {
        AwardWrite {
            guild,
            user,
            expected: None,
            new_xp: xp,
            new_last_award_at: at,
        }
    }

    fn put(repo: &mut Repository, guild: u64, user: u64, xp: u64) {
        assert!(repo
            .upsert_award(&first_award(guild, user, xp, 10))
            .unwrap());
    }

    #[test]
    fn the_table_has_exactly_the_columns_the_card_names() {
        let repo = mem();
        let cols: Vec<(String, String, i64, i64)> = repo
            .connection()
            .prepare("PRAGMA table_info(xp_members)")
            .unwrap()
            .query_map([], |r| Ok((r.get(1)?, r.get(2)?, r.get(3)?, r.get(5)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        let named: Vec<(&str, &str, i64, i64)> = cols
            .iter()
            .map(|(n, t, nn, pk)| (n.as_str(), t.as_str(), *nn, *pk))
            .collect();
        assert_eq!(
            named,
            vec![
                ("guild", "TEXT", 1, 1),
                ("user", "TEXT", 1, 2),
                ("xp", "INTEGER", 1, 0),
                ("level", "INTEGER", 1, 0),
                ("last_award_at", "INTEGER", 0, 0),
            ]
        );
    }

    #[test]
    fn the_migration_is_versioned_and_idempotent() {
        let mut conn = storage::open(":memory:", &[]).unwrap();
        assert_eq!(migrate(&mut conn).unwrap(), 1);
        assert_eq!(
            migrate(&mut conn).unwrap(),
            1,
            "a second run changes nothing"
        );
        let stored: i64 = conn
            .query_row(
                "SELECT version FROM schema_versions WHERE feature = ?1",
                [FEATURE],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored, 1);
    }

    #[test]
    fn a_first_award_inserts_a_row_with_level_zero() {
        let mut repo = mem();
        assert_eq!(repo.get(G1, U1).unwrap(), None);
        assert!(repo.upsert_award(&first_award(G1, U1, 20, 1_000)).unwrap());
        assert_eq!(
            repo.get(G1, U1).unwrap(),
            Some(MemberRow {
                xp: 20,
                level: 0,
                last_award_at: Some(1_000)
            })
        );
    }

    #[test]
    fn a_second_first_award_loses_the_compare_and_swap() {
        let mut repo = mem();
        assert!(repo.upsert_award(&first_award(G1, U1, 20, 1_000)).unwrap());
        assert!(
            !repo.upsert_award(&first_award(G1, U1, 99, 1_001)).unwrap(),
            "a writer that saw no row must lose once a row exists"
        );
        assert_eq!(
            repo.get(G1, U1).unwrap().unwrap().xp,
            20,
            "nothing was overwritten"
        );
    }

    #[test]
    fn an_update_needs_both_the_xp_and_the_time_it_read() {
        let mut repo = mem();
        put(&mut repo, G1, U1, 20);
        let stale_xp = AwardWrite {
            expected: Some(Expected {
                xp: 19,
                last_award_at: Some(10),
            }),
            new_xp: 40,
            new_last_award_at: 70,
            ..first_award(G1, U1, 0, 0)
        };
        assert!(!repo.upsert_award(&stale_xp).unwrap());
        let stale_time = AwardWrite {
            expected: Some(Expected {
                xp: 20,
                last_award_at: Some(9),
            }),
            ..stale_xp
        };
        assert!(!repo.upsert_award(&stale_time).unwrap());
        let no_time = AwardWrite {
            expected: Some(Expected {
                xp: 20,
                last_award_at: None,
            }),
            ..stale_xp
        };
        assert!(!repo.upsert_award(&no_time).unwrap());
        assert_eq!(repo.get(G1, U1).unwrap().unwrap().xp, 20);
        let right = AwardWrite {
            expected: Some(Expected {
                xp: 20,
                last_award_at: Some(10),
            }),
            ..stale_xp
        };
        assert!(repo.upsert_award(&right).unwrap());
        let row = repo.get(G1, U1).unwrap().unwrap();
        assert_eq!((row.xp, row.last_award_at, row.level), (40, Some(70), 0));
    }

    #[test]
    fn an_award_never_moves_the_settled_level() {
        let mut repo = mem();
        put(&mut repo, G1, U1, 20);
        assert!(repo
            .settle_level(&SettleWrite {
                guild: G1,
                user: U1,
                expected_level: 0,
                new_level: 3
            })
            .unwrap());
        let w = AwardWrite {
            expected: Some(Expected {
                xp: 20,
                last_award_at: Some(10),
            }),
            new_xp: 500,
            new_last_award_at: 99,
            ..first_award(G1, U1, 0, 0)
        };
        assert!(repo.upsert_award(&w).unwrap());
        assert_eq!(repo.get(G1, U1).unwrap().unwrap().level, 3);
    }

    #[test]
    fn two_connections_racing_the_same_award_land_exactly_one() {
        let path = scratch("race");
        let p = path.to_str().unwrap();
        let mut a = Repository::open(p, &[]).unwrap();
        let mut b = Repository::open(p, &[]).unwrap();
        // Both writers saw no row.
        let (wa, wb) = (first_award(G1, U1, 20, 100), first_award(G1, U1, 25, 100));
        let (ra, rb) = (a.upsert_award(&wa).unwrap(), b.upsert_award(&wb).unwrap());
        assert_eq!([ra, rb].iter().filter(|x| **x).count(), 1);
        // Both writers read the same row, then race an update.
        let expected = Some(Expected {
            xp: a.get(G1, U1).unwrap().unwrap().xp,
            last_award_at: Some(100),
        });
        let ua = AwardWrite {
            expected,
            new_xp: 100,
            new_last_award_at: 200,
            ..wa
        };
        let ub = AwardWrite {
            expected,
            new_xp: 200,
            new_last_award_at: 200,
            ..wa
        };
        let (ra, rb) = (a.upsert_award(&ua).unwrap(), b.upsert_award(&ub).unwrap());
        assert_eq!(
            [ra, rb].iter().filter(|x| **x).count(),
            1,
            "one of two racing awards wins"
        );
        let xp = a.get(G1, U1).unwrap().unwrap().xp;
        assert_eq!(
            xp,
            if ra { 100 } else { 200 },
            "the winner's value, no mixture"
        );
    }

    #[test]
    fn remove_xp_is_a_compare_and_swap_that_can_only_lower() {
        let mut repo = mem();
        put(&mut repo, G1, U1, 100);
        let up = RemoveWrite {
            guild: G1,
            user: U1,
            expected_xp: 100,
            new_xp: 101,
        };
        assert_eq!(
            repo.remove_xp(&up),
            Err(RepoError::InvalidInput),
            "cannot raise"
        );
        let stale = RemoveWrite {
            guild: G1,
            user: U1,
            expected_xp: 99,
            new_xp: 10,
        };
        assert!(!repo.remove_xp(&stale).unwrap());
        let ok = RemoveWrite {
            guild: G1,
            user: U1,
            expected_xp: 100,
            new_xp: 40,
        };
        assert!(repo.remove_xp(&ok).unwrap());
        assert_eq!(repo.get(G1, U1).unwrap().unwrap().xp, 40);
        let to_zero = RemoveWrite {
            guild: G1,
            user: U1,
            expected_xp: 40,
            new_xp: 0,
        };
        assert!(repo.remove_xp(&to_zero).unwrap());
        assert_eq!(
            repo.get(G1, U1).unwrap().unwrap().xp,
            0,
            "zero XP keeps the row"
        );
        let missing = RemoveWrite {
            guild: G1,
            user: U2,
            expected_xp: 5,
            new_xp: 1,
        };
        assert!(!repo.remove_xp(&missing).unwrap());
    }

    #[test]
    fn settle_level_is_a_compare_and_swap_and_bounded() {
        let mut repo = mem();
        put(&mut repo, G1, U1, 100);
        let stale = SettleWrite {
            guild: G1,
            user: U1,
            expected_level: 2,
            new_level: 3,
        };
        assert!(!repo.settle_level(&stale).unwrap());
        let ok = SettleWrite {
            guild: G1,
            user: U1,
            expected_level: 0,
            new_level: 3,
        };
        assert!(repo.settle_level(&ok).unwrap());
        assert_eq!(repo.get(G1, U1).unwrap().unwrap().level, 3);
        let too_high = SettleWrite {
            guild: G1,
            user: U1,
            expected_level: 3,
            new_level: 1_001,
        };
        assert_eq!(repo.settle_level(&too_high), Err(RepoError::InvalidInput));
        let missing = SettleWrite {
            guild: G1,
            user: U2,
            expected_level: 0,
            new_level: 1,
        };
        assert!(!repo.settle_level(&missing).unwrap());
    }

    #[test]
    fn zero_ids_are_refused_everywhere() {
        let mut repo = mem();
        assert_eq!(repo.get(0, U1), Err(RepoError::InvalidInput));
        assert_eq!(repo.get(G1, 0), Err(RepoError::InvalidInput));
        assert_eq!(
            repo.upsert_award(&first_award(0, U1, 1, 1)),
            Err(RepoError::InvalidInput)
        );
        assert_eq!(
            repo.upsert_award(&first_award(G1, 0, 1, 1)),
            Err(RepoError::InvalidInput)
        );
        assert_eq!(repo.leaderboard(0, 0, 10), Err(RepoError::InvalidInput));
        assert_eq!(repo.forget(G1, 0), Err(RepoError::InvalidInput));
    }

    #[test]
    fn the_leaderboard_orders_by_xp_then_user_numerically() {
        let mut repo = mem();
        put(&mut repo, G1, 9, 50);
        put(&mut repo, G1, 10, 50); // same XP: 9 before 10 numerically (not "10" < "9" as text)
        put(&mut repo, G1, 100, 50);
        put(&mut repo, G1, 7, 90);
        put(&mut repo, G1, 8, 10);
        let users: Vec<u64> = repo
            .leaderboard(G1, 0, 25)
            .unwrap()
            .iter()
            .map(|e| e.user)
            .collect();
        assert_eq!(users, vec![7, 9, 10, 100, 8]);
    }

    #[test]
    fn the_leaderboard_pages_without_gaps_or_repeats() {
        let mut repo = mem();
        for u in 1..=7u64 {
            put(&mut repo, G1, u + 1_000, 1_000 - u * 10);
        }
        let p0 = repo.leaderboard(G1, 0, 3).unwrap();
        let p1 = repo.leaderboard(G1, 1, 3).unwrap();
        let p2 = repo.leaderboard(G1, 2, 3).unwrap();
        let p3 = repo.leaderboard(G1, 3, 3).unwrap();
        assert_eq!((p0.len(), p1.len(), p2.len(), p3.len()), (3, 3, 1, 0));
        let all: Vec<u64> = p0.iter().chain(&p1).chain(&p2).map(|e| e.user).collect();
        assert_eq!(all, (1..=7u64).map(|u| u + 1_000).collect::<Vec<_>>());
        assert!(repo.leaderboard(G1, u32::MAX, 25).unwrap().is_empty());
    }

    #[test]
    fn the_page_size_is_capped_at_25() {
        let mut repo = mem();
        for u in 1..=40u64 {
            put(&mut repo, G1, u, u);
        }
        assert_eq!(repo.leaderboard(G1, 0, 1_000).unwrap().len(), 25);
        assert_eq!(repo.leaderboard(G1, 0, u32::MAX).unwrap().len(), 25);
        assert_eq!(
            repo.leaderboard(G1, 1, 1_000).unwrap().len(),
            15,
            "page 1 starts at row 25"
        );
        assert!(repo.leaderboard(G1, 0, 0).unwrap().is_empty());
    }

    #[test]
    fn two_guilds_never_see_each_other() {
        let mut repo = mem();
        put(&mut repo, G1, U1, 100);
        put(&mut repo, G2, U1, 7);
        put(&mut repo, G2, U2, 9);
        assert_eq!(repo.get(G1, U1).unwrap().unwrap().xp, 100);
        assert_eq!(repo.get(G2, U1).unwrap().unwrap().xp, 7);
        assert_eq!(repo.get(G1, U2).unwrap(), None);
        assert_eq!(repo.leaderboard(G1, 0, 25).unwrap().len(), 1);
        assert_eq!(repo.leaderboard(G2, 0, 25).unwrap().len(), 2);
        let rm = RemoveWrite {
            guild: G1,
            user: U1,
            expected_xp: 100,
            new_xp: 1,
        };
        assert!(repo.remove_xp(&rm).unwrap());
        assert_eq!(
            repo.get(G2, U1).unwrap().unwrap().xp,
            7,
            "the other guild is untouched"
        );
        assert!(repo.forget(G1, U1).unwrap());
        assert_eq!(repo.get(G2, U1).unwrap().unwrap().xp, 7);
        let settle = SettleWrite {
            guild: G2,
            user: U1,
            expected_level: 0,
            new_level: 4,
        };
        assert!(repo.settle_level(&settle).unwrap());
        assert_eq!(repo.get(G1, U1).unwrap(), None);
    }

    #[test]
    fn forget_erases_one_row_and_reports_whether_it_existed() {
        let mut repo = mem();
        put(&mut repo, G1, U1, 5);
        put(&mut repo, G1, U2, 6);
        assert!(repo.forget(G1, U1).unwrap());
        assert!(!repo.forget(G1, U1).unwrap());
        assert_eq!(repo.get(G1, U1).unwrap(), None);
        assert_eq!(repo.get(G1, U2).unwrap().unwrap().xp, 6);
    }

    #[test]
    fn xp_above_i64_max_is_stored_saturated_not_wrapped() {
        let mut repo = mem();
        assert!(repo
            .upsert_award(&first_award(G1, U1, u64::MAX, 1))
            .unwrap());
        assert_eq!(repo.get(G1, U1).unwrap().unwrap().xp, i64::MAX as u64);
    }

    fn raw_insert(repo: &Repository, user: &str, xp: &str, level: &str, at: &str) {
        repo.connection()
            .execute_batch(&format!(
                "INSERT INTO xp_members (guild, user, xp, level, last_award_at) \
                 VALUES ('{G1}', '{user}', {xp}, {level}, {at});"
            ))
            .unwrap();
    }

    #[test]
    fn a_corrupt_row_is_a_stable_code_never_a_panic() {
        let cases: [(&str, &str, &str, &str, &str); 7] = [
            ("11", "'abc'", "0", "NULL", "text xp"),
            ("12", "-5", "0", "NULL", "negative xp"),
            ("13", "5", "-1", "NULL", "negative level"),
            ("14", "5", "1001", "NULL", "level above the cap"),
            ("15", "5", "'x'", "NULL", "text level"),
            ("16", "5", "0", "'x'", "text last_award_at"),
            ("17", "5.5", "0", "NULL", "fractional xp"),
        ];
        for (user, xp, level, at, why) in cases {
            let repo = mem();
            raw_insert(&repo, user, xp, level, at);
            let uid: u64 = user.parse().unwrap();
            assert_eq!(repo.get(G1, uid), Err(RepoError::CorruptRow), "{why}");
            assert_eq!(
                repo.leaderboard(G1, 0, 25),
                Err(RepoError::CorruptRow),
                "{why}"
            );
        }
        // A user key that is not a plain id is corrupt too.
        for bad in ["abc", "-5", "+5", "05x", "99999999999999999999999"] {
            let repo = mem();
            raw_insert(&repo, bad, "5", "0", "NULL");
            assert_eq!(
                repo.leaderboard(G1, 0, 25),
                Err(RepoError::CorruptRow),
                "user {bad}"
            );
        }
    }

    #[test]
    fn a_corrupt_row_in_another_guild_does_not_break_this_guild() {
        let mut repo = mem();
        put(&mut repo, G1, U1, 5);
        repo.connection()
            .execute_batch(&format!(
                "INSERT INTO xp_members VALUES ('{G2}', 'bad', 'x', 'y', 'z');"
            ))
            .unwrap();
        assert_eq!(repo.leaderboard(G1, 0, 25).unwrap().len(), 1);
        assert_eq!(repo.leaderboard(G2, 0, 25), Err(RepoError::CorruptRow));
    }

    #[test]
    fn error_codes_are_stable_and_carry_nothing_else() {
        assert_eq!(RepoError::CorruptRow.code(), "corrupt_row");
        assert_eq!(RepoError::InvalidInput.code(), "invalid_input");
        assert_eq!(
            RepoError::Storage(StorageError::Sqlite).code(),
            "sqlite_error"
        );
        assert_eq!(RepoError::CorruptRow.to_string(), "corrupt_row");
    }

    #[test]
    fn debug_output_hides_ids() {
        let e = LeaderEntry {
            user: 777_777_777,
            xp: 5,
            level: 1,
        };
        assert!(!format!("{e:?}").contains("777777777"));
        let w = first_award(888_888_888, 777_777_777, 5, 1);
        let text = format!(
            "{w:?} {:?} {:?}",
            RemoveWrite {
                guild: 888_888_888,
                user: 777_777_777,
                expected_xp: 1,
                new_xp: 0
            },
            SettleWrite {
                guild: 888_888_888,
                user: 777_777_777,
                expected_level: 0,
                new_level: 1
            }
        );
        assert!(
            !text.contains("777777777") && !text.contains("888888888"),
            "{text}"
        );
    }

    #[test]
    fn the_reserved_path_rule_of_the_core_opener_applies() {
        let path = scratch("reserved");
        assert_eq!(
            Repository::open(path.to_str().unwrap(), std::slice::from_ref(&path)).unwrap_err(),
            RepoError::Storage(StorageError::ReservedPath)
        );
    }

    #[test]
    fn the_data_survives_a_reopen() {
        let path = scratch("reopen");
        let p = path.to_str().unwrap();
        {
            let mut repo = Repository::open(p, &[]).unwrap();
            put(&mut repo, G1, U1, 33);
            put(&mut repo, G1, U3, 44);
        }
        let repo = Repository::open(p, &[]).unwrap();
        assert_eq!(repo.get(G1, U1).unwrap().unwrap().xp, 33);
        assert_eq!(repo.leaderboard(G1, 0, 25).unwrap()[0].user, U3);
    }

    // ---- LV-D5: the XP compare-and-swaps refuse a row that is not whole ------------------

    type RawRow = (Value, Value, Value);

    fn raw_row(repo: &Repository) -> RawRow {
        repo.connection()
            .query_row("SELECT xp, level, last_award_at FROM xp_members", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap()
    }

    /// A valid row (100 XP, settled level 0, last award at 10) that `damage` then breaks.
    fn damaged(damage: &str) -> Repository {
        let mut repo = mem();
        put(&mut repo, G1, U1, 100);
        repo.connection().execute_batch(damage).unwrap();
        repo
    }

    /// Every way one column can stop being valid, after a writer read the row.
    fn damages() -> Vec<(&'static str, String)> {
        let over = MAX_LEVEL + 1;
        vec![
            ("xp text", "UPDATE xp_members SET xp = 'x'".to_string()),
            ("xp negative", "UPDATE xp_members SET xp = -5".to_string()),
            ("xp real", "UPDATE xp_members SET xp = 100.5".to_string()),
            (
                "level text",
                "UPDATE xp_members SET level = 'x'".to_string(),
            ),
            (
                "level negative",
                "UPDATE xp_members SET level = -1".to_string(),
            ),
            (
                "level above the maximum",
                format!("UPDATE xp_members SET level = {over}"),
            ),
            (
                "level real",
                "UPDATE xp_members SET level = 0.5".to_string(),
            ),
            (
                "last award text",
                "UPDATE xp_members SET last_award_at = 'x'".to_string(),
            ),
            (
                "last award real",
                "UPDATE xp_members SET last_award_at = 10.5".to_string(),
            ),
        ]
    }

    /// The three compare-and-swaps, each aimed at the row as the writer read it (100 XP, level
    /// 0, last award 10).
    fn run_cas(repo: &mut Repository, which: &str) -> Result<bool, RepoError> {
        match which {
            "award" => repo.upsert_award(&AwardWrite {
                guild: G1,
                user: U1,
                expected: Some(Expected {
                    xp: 100,
                    last_award_at: Some(10),
                }),
                new_xp: 110,
                new_last_award_at: 70,
            }),
            "remove" => repo.remove_xp(&RemoveWrite {
                guild: G1,
                user: U1,
                expected_xp: 100,
                new_xp: 40,
            }),
            _ => repo.settle_level(&SettleWrite {
                guild: G1,
                user: U1,
                expected_level: 0,
                new_level: 1,
            }),
        }
    }

    #[test]
    fn d5_cas_writes_refuse_a_row_that_became_corrupt_after_the_read() {
        let mut landed = Vec::new();
        for which in ["award", "remove", "settle"] {
            for (what, sql) in damages() {
                let mut repo = damaged(&sql);
                assert_eq!(repo.get(G1, U1), Err(RepoError::CorruptRow), "{what}");
                let before = raw_row(&repo);
                let ok = run_cas(&mut repo, which);
                if ok != Ok(false) {
                    landed.push(format!("{which}/{what}: {ok:?}"));
                }
                assert_eq!(
                    raw_row(&repo),
                    before,
                    "{which}/{what}: a damaged row must be left exactly as it was"
                );
            }
        }
        assert!(
            landed.is_empty(),
            "CAS writes that did not refuse a damaged row: {landed:?}"
        );
    }

    #[test]
    fn the_four_audit_cases_are_refused() {
        // award/level, remove/level, remove/last_award_at, settle/xp (CLASS-L D5).
        let cases = [
            ("award", "UPDATE xp_members SET level = 'x'"),
            ("remove", "UPDATE xp_members SET level = 'x'"),
            ("remove", "UPDATE xp_members SET last_award_at = 'x'"),
            ("settle", "UPDATE xp_members SET xp = -5"),
        ];
        for (which, sql) in cases {
            let mut repo = damaged(sql);
            assert_eq!(run_cas(&mut repo, which), Ok(false), "{which} on {sql}");
        }
    }

    #[test]
    fn the_edge_values_of_a_valid_row_are_not_refused() {
        // Level 0 and the maximum level, zero XP, a NULL last award: all valid, all writable.
        for which in ["award", "remove", "settle"] {
            let mut repo = mem();
            assert!(repo.upsert_award(&first_award(G1, U1, 100, 10)).unwrap());
            assert_eq!(run_cas(&mut repo, which), Ok(true), "{which}: level 0");
        }
        let at_max = format!("UPDATE xp_members SET level = {MAX_LEVEL}");
        for which in ["award", "remove"] {
            let mut repo = damaged(&at_max);
            assert_eq!(repo.get(G1, U1).unwrap().unwrap().level, MAX_LEVEL);
            assert_eq!(run_cas(&mut repo, which), Ok(true), "{which}: max level");
        }
        let mut repo = damaged(&at_max);
        let settle = repo.settle_level(&SettleWrite {
            guild: G1,
            user: U1,
            expected_level: MAX_LEVEL,
            new_level: 3,
        });
        assert_eq!(settle, Ok(true), "settle from the maximum level");

        let zero_xp = "UPDATE xp_members SET xp = 0";
        let mut repo = damaged(zero_xp);
        let award = repo.upsert_award(&AwardWrite {
            guild: G1,
            user: U1,
            expected: Some(Expected {
                xp: 0,
                last_award_at: Some(10),
            }),
            new_xp: 10,
            new_last_award_at: 70,
        });
        assert_eq!(award, Ok(true), "award from zero XP");
        let mut repo = damaged(zero_xp);
        assert_eq!(
            repo.remove_xp(&RemoveWrite {
                guild: G1,
                user: U1,
                expected_xp: 0,
                new_xp: 0,
            }),
            Ok(true),
            "remove from zero XP"
        );
        let mut repo = damaged(zero_xp);
        assert_eq!(run_cas(&mut repo, "settle"), Ok(true), "settle at zero XP");

        let null_award = "UPDATE xp_members SET last_award_at = NULL";
        let mut repo = damaged(null_award);
        let award = repo.upsert_award(&AwardWrite {
            guild: G1,
            user: U1,
            expected: Some(Expected {
                xp: 100,
                last_award_at: None,
            }),
            new_xp: 110,
            new_last_award_at: 70,
        });
        assert_eq!(award, Ok(true), "award with no earlier award");
        let mut repo = damaged(null_award);
        assert_eq!(run_cas(&mut repo, "remove"), Ok(true), "remove, NULL award");
        let mut repo = damaged(null_award);
        assert_eq!(run_cas(&mut repo, "settle"), Ok(true), "settle, NULL award");
    }
}
