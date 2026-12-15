//! Guild-scoped starboard metadata in the shared core database.
use super::policy::{Row, RowState};
use crate::storage::{self, Migration, StorageError};
use rusqlite::{params, Connection, OptionalExtension, Params};

const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    sql: "CREATE TABLE starboard_rows (
        guild TEXT NOT NULL, source_channel TEXT NOT NULL, source_message TEXT NOT NULL,
        board_message TEXT, count INTEGER NOT NULL, state TEXT NOT NULL,
        created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, attempt_at INTEGER,
        shown_count INTEGER, edit_at INTEGER, gap_at INTEGER,
        PRIMARY KEY (guild, source_message));
        CREATE UNIQUE INDEX starboard_board ON starboard_rows (guild, board_message);",
}];
const ROW_CAP: u32 = 5000;
pub const SWEEP_LIMIT: u32 = 25;
const FIELDS: &str = "source_channel, source_message, board_message, count, state,
                      created_at, updated_at, attempt_at, shown_count, gap_at, edit_at";

pub fn migrate(conn: &mut Connection) -> Result<u32, StorageError> {
    storage::migrate(conn, "starboard", MIGRATIONS)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Message {
    pub guild: u64,
    pub channel: u64,
    pub id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoError {
    CorruptRow,
    RowCap,
    InvalidInput,
    Storage(StorageError),
}

impl RepoError {
    pub fn code(self) -> &'static str {
        match self {
            Self::CorruptRow => "corrupt_row",
            Self::RowCap => "row_cap",
            Self::InvalidInput => "invalid_input",
            Self::Storage(error) => error.code(),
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
        Self::Storage(StorageError::Sqlite)
    }
}

pub struct StoredRow {
    pub source: Message,
    pub row: Row,
    pub attempt_at: Option<i64>,
    pub shown_count: Option<u32>,
    pub gap_at: Option<i64>,
}

impl std::fmt::Debug for StoredRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StoredRow { .. }")
    }
}

pub struct Repository(Connection);

fn id(value: u64) -> Result<String, RepoError> {
    (value != 0)
        .then(|| value.to_string())
        .ok_or(RepoError::InvalidInput)
}

fn parse_id(s: &str) -> Result<u64, RepoError> {
    // Canonical decimal prevents the same snowflake being spelled as two keys.
    s.parse::<u64>()
        .ok()
        .filter(|v| *v != 0 && v.to_string() == s)
        .ok_or(RepoError::CorruptRow)
}

fn column<T: rusqlite::types::FromSql>(
    row: &rusqlite::Row<'_>,
    index: usize,
) -> Result<T, RepoError> {
    row.get(index).map_err(|_| RepoError::CorruptRow)
}

fn decode(guild: u64, row: &rusqlite::Row<'_>) -> Result<StoredRow, RepoError> {
    let state = match column::<String>(row, 4)?.as_str() {
        "pending" => RowState::Pending,
        "posted" => RowState::Posted,
        "deleted" => RowState::Deleted,
        "removed_by_staff" => RowState::RemovedByStaff,
        _ => return Err(RepoError::CorruptRow),
    };
    let board_message = column::<Option<String>>(row, 2)?
        .as_deref()
        .map(parse_id)
        .transpose()?;
    let shown_count: Option<u32> = column(row, 8)?;
    if (state == RowState::Posted && board_message.is_none())
        || (state == RowState::Pending && board_message.is_some())
    {
        return Err(RepoError::CorruptRow);
    }
    column::<i64>(row, 5)?;
    column::<i64>(row, 6)?;
    column::<Option<i64>>(row, 10)?;
    Ok(StoredRow {
        source: Message {
            guild,
            channel: parse_id(&column::<String>(row, 0)?)?,
            id: parse_id(&column::<String>(row, 1)?)?,
        },
        row: Row {
            state,
            board_message,
            count: column(row, 3)?,
        },
        attempt_at: column(row, 7)?,
        shown_count,
        gap_at: column(row, 9)?,
    })
}

impl Repository {
    pub fn open(path: &str, reserved: &[std::path::PathBuf]) -> Result<Self, RepoError> {
        Self::new(storage::open(path, reserved).map_err(RepoError::Storage)?)
    }

    pub fn new(mut conn: Connection) -> Result<Self, RepoError> {
        migrate(&mut conn).map_err(RepoError::Storage)?;
        Ok(Self(conn))
    }

    fn rows(
        &self,
        guild: u64,
        clause: &str,
        args: impl Params,
    ) -> Result<Vec<StoredRow>, RepoError> {
        let mut stmt = self.0.prepare(&format!(
            "SELECT {FIELDS} FROM starboard_rows WHERE guild=?1 AND {clause}"
        ))?;
        let mut cursor = stmt.query(args)?;
        let mut result = Vec::new();
        while let Some(row) = cursor.next()? {
            result.push(decode(guild, row)?);
        }
        Ok(result)
    }

    pub fn get(&self, guild: u64, source: u64) -> Result<Option<StoredRow>, RepoError> {
        Ok(self
            .rows(guild, "source_message=?2", params![id(guild)?, id(source)?])?
            .pop())
    }

    pub fn get_by_board(&self, guild: u64, board: u64) -> Result<Option<StoredRow>, RepoError> {
        Ok(self
            .rows(guild, "board_message=?2", params![id(guild)?, id(board)?])?
            .pop())
    }

    pub fn insert_pending(&self, msg: Message, count: u32, now: i64) -> Result<bool, RepoError> {
        let guild = id(msg.guild)?;
        let source = id(msg.id)?;
        // A single writer statement enforces the cap, even across connections.
        let inserted = self
            .0
            .query_row(
                "INSERT INTO starboard_rows (guild, source_channel, source_message, count, state,
                                         created_at, updated_at)
             SELECT ?1, ?2, ?3, ?4, 'pending', ?5, ?5
             WHERE (SELECT COUNT(*) FROM starboard_rows WHERE guild=?1) < ?6
             ON CONFLICT (guild, source_message) DO NOTHING RETURNING 1",
                params![guild, id(msg.channel)?, source, count, now, ROW_CAP],
                |_| Ok(()),
            )
            .optional()?;
        if inserted.is_some() {
            return Ok(true);
        }
        if self.get(msg.guild, msg.id)?.is_some() {
            Ok(false)
        } else {
            Err(RepoError::RowCap)
        }
    }

    fn change(&self, sql: &str, args: impl Params) -> Result<bool, RepoError> {
        Ok(self.0.execute(sql, args)? == 1)
    }

    pub fn mark_posted(&self, msg: Message, board: u64, now: i64) -> Result<bool, RepoError> {
        self.finish_post(msg, board, now, None)
    }

    pub fn finish_post(
        &self,
        msg: Message,
        board: u64,
        now: i64,
        attempt: Option<i64>,
    ) -> Result<bool, RepoError> {
        self.change(
            "UPDATE starboard_rows SET state='posted', board_message=?4, updated_at=?5,
                     shown_count=count WHERE guild=?1 AND source_message=?2 AND source_channel=?3
                     AND state='pending' AND (?6 IS NULL OR attempt_at=?6)",
            params![
                id(msg.guild)?,
                id(msg.id)?,
                id(msg.channel)?,
                id(board)?,
                now,
                attempt
            ],
        )
    }

    pub fn claim_post(
        &self,
        msg: Message,
        expected: Option<i64>,
        count: u32,
        now: i64,
    ) -> Result<bool, RepoError> {
        self.change(
            "UPDATE starboard_rows SET attempt_at=?4, count=?5, updated_at=?4, gap_at=NULL
                     WHERE guild=?1 AND source_message=?2 AND source_channel=?3 AND state='pending'
                     AND attempt_at IS ?6",
            params![
                id(msg.guild)?,
                id(msg.id)?,
                id(msg.channel)?,
                now,
                count,
                expected
            ],
        )
    }

    pub fn clear_attempt(&self, msg: Message, attempt: i64) -> Result<bool, RepoError> {
        self.change(
            "UPDATE starboard_rows SET attempt_at=NULL, gap_at=NULL
                     WHERE guild=?1 AND source_message=?2 AND state='pending' AND attempt_at=?3",
            params![id(msg.guild)?, id(msg.id)?, attempt],
        )
    }

    pub fn record_gap(&self, msg: Message, attempt: i64, now: i64) -> Result<bool, RepoError> {
        self.change(
            "UPDATE starboard_rows SET gap_at=?4 WHERE guild=?1 AND source_message=?2
                     AND state='pending' AND attempt_at=?3 AND gap_at IS NULL",
            params![id(msg.guild)?, id(msg.id)?, attempt, now],
        )
    }

    pub fn update_count(&self, msg: Message, count: u32, now: i64) -> Result<bool, RepoError> {
        self.change(
            "UPDATE starboard_rows SET count=?3, updated_at=?4
                     WHERE guild=?1 AND source_message=?2 AND state='posted' AND count<>?3",
            params![id(msg.guild)?, id(msg.id)?, count, now],
        )
    }

    pub fn claim_edit(&self, msg: Message, count: u32, now: i64) -> Result<bool, RepoError> {
        self.change(
            "UPDATE starboard_rows SET edit_at=?4, shown_count=NULL WHERE guild=?1 AND source_message=?2
                     AND state='posted' AND count=?3 AND shown_count IS NOT ?3
                     AND (edit_at IS NULL OR edit_at<=?5)",
            params![
                id(msg.guild)?,
                id(msg.id)?,
                count,
                now,
                now.saturating_sub(30)
            ],
        )
    }

    pub fn finish_edit(
        &self,
        msg: Message,
        count: u32,
        claim: i64,
        now: i64,
    ) -> Result<bool, RepoError> {
        self.change(
            "UPDATE starboard_rows SET shown_count=?3, edit_at=MAX(edit_at, ?5)
                     WHERE guild=?1 AND source_message=?2
                     AND state='posted' AND edit_at=?4",
            params![id(msg.guild)?, id(msg.id)?, count, claim, now],
        )
    }

    /// Drop the remembered display after a lost edit, so a later sweep can send it again.
    ///
    /// Only a posted row is changed. `true` means that row was updated, not that the board already matches.
    pub fn clear_shown_count(&self, msg: Message) -> Result<bool, RepoError> {
        self.change(
            "UPDATE starboard_rows SET shown_count=NULL
             WHERE guild=?1 AND source_message=?2 AND source_channel=?3 AND state='posted'",
            params![id(msg.guild)?, id(msg.id)?, id(msg.channel)?],
        )
    }

    pub fn defer_edit(&self, msg: Message, claim: i64, not_before: i64) -> Result<bool, RepoError> {
        self.change(
            "UPDATE starboard_rows SET edit_at=MAX(edit_at, ?4) WHERE guild=?1 AND source_message=?2
             AND state='posted' AND edit_at=?3",
            params![id(msg.guild)?, id(msg.id)?, claim, not_before.saturating_sub(30)],
        )
    }

    pub fn mark_removed_by_staff(
        &self,
        msg: Message,
        board: u64,
        now: i64,
    ) -> Result<bool, RepoError> {
        self.change(
            "UPDATE starboard_rows SET state='removed_by_staff', updated_at=?4
                     WHERE guild=?1 AND source_message=?2 AND state='posted' AND board_message=?3",
            params![id(msg.guild)?, id(msg.id)?, id(board)?, now],
        )
    }

    pub fn delete_row(&self, msg: Message) -> Result<bool, RepoError> {
        self.change(
            "DELETE FROM starboard_rows WHERE guild=?1 AND source_message=?2 AND source_channel=?3",
            params![id(msg.guild)?, id(msg.id)?, id(msg.channel)?],
        )
    }

    pub fn delete_pending(&self, msg: Message, attempt: Option<i64>) -> Result<bool, RepoError> {
        self.change(
            "DELETE FROM starboard_rows WHERE guild=?1 AND source_message=?2 AND source_channel=?3
                     AND state='pending' AND attempt_at IS ?4",
            params![id(msg.guild)?, id(msg.id)?, id(msg.channel)?, attempt],
        )
    }

    pub fn recent_posted(
        &self,
        guild: u64,
        since: i64,
        limit: u32,
    ) -> Result<Vec<StoredRow>, RepoError> {
        self.rows(
            guild,
            "state='posted' AND created_at>=?2 ORDER BY created_at DESC, source_message LIMIT ?3",
            params![id(guild)?, since, limit.min(SWEEP_LIMIT)],
        )
    }

    pub fn due_page(
        &self,
        guild: u64,
        since: i64,
        cutoff: Option<i64>,
        after: &str,
    ) -> Result<Vec<StoredRow>, RepoError> {
        self.rows(guild, "source_message>?4 AND ((state='posted' AND created_at>=?2)
                           OR (state='pending' AND attempt_at<=?3)) ORDER BY source_message LIMIT ?5",
                  params![id(guild)?, since, cutoff, after, SWEEP_LIMIT])
    }

    pub fn purge_deleted_older_than(&self, guild: u64, cutoff: i64) -> Result<usize, RepoError> {
        Ok(self.0.execute(
            "DELETE FROM starboard_rows WHERE guild=?1 AND state='deleted' AND updated_at<?2",
            params![id(guild)?, cutoff],
        )?)
    }

    #[cfg(test)]
    pub fn connection(&self) -> &Connection {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_is_per_guild_and_cas_cannot_overwrite_a_posted_row() {
        let repo = Repository::open(":memory:", &[]).unwrap();
        let mut msg = Message {
            guild: 1,
            channel: 2,
            id: 1,
        };
        for id in 1..=5000 {
            msg.id = id;
            assert!(repo.insert_pending(msg, 3, 100).unwrap());
        }
        assert!(!repo.insert_pending(msg, 3, 100).unwrap());
        msg.id += 1;
        assert_eq!(repo.insert_pending(msg, 3, 100), Err(RepoError::RowCap));
        msg.guild = 2;
        assert!(repo.insert_pending(msg, 3, 100).unwrap());
        assert!(repo.mark_posted(msg, 44, 100).unwrap());
        assert!(!repo.mark_posted(msg, 45, 101).unwrap());
        assert_eq!(
            repo.get(2, msg.id).unwrap().unwrap().row.board_message,
            Some(44)
        );
        assert!(repo.get(1, msg.id).unwrap().is_none());
    }

    #[test]
    fn hostile_stored_values_are_redacted() {
        let repo = Repository::open(":memory:", &[]).unwrap();
        let msg = Message {
            guild: 7777777,
            channel: 2,
            id: 3,
        };
        assert!(repo.insert_pending(msg, 3, 100).unwrap());
        let debug = format!("{:?}", repo.get(msg.guild, msg.id).unwrap().unwrap());
        assert!(!debug.contains("7777777"));
        for (col, value) in [("state", "PRIVATE_SENTINEL"), ("source_channel", "+17")] {
            repo.connection()
                .execute(
                    &format!("UPDATE starboard_rows SET {col}=?1 WHERE guild='7777777'"),
                    [value],
                )
                .unwrap();
            let err = repo.get(msg.guild, msg.id).unwrap_err();
            assert_eq!(err, RepoError::CorruptRow);
            assert!(!format!("{err:?}").contains(value));
            repo.connection().execute("UPDATE starboard_rows SET state='pending', source_channel='2' WHERE guild='7777777'", []).unwrap();
        }
    }

    #[test]
    fn clear_shown_count_only_updates_a_posted_row() {
        let repo = Repository::open(":memory:", &[]).unwrap();
        let pending = Message {
            guild: 1,
            channel: 2,
            id: 3,
        };
        assert!(repo.insert_pending(pending, 4, 10).unwrap());
        assert!(!repo.clear_shown_count(pending).unwrap());
        let posted = Message {
            guild: 1,
            channel: 2,
            id: 4,
        };
        assert!(repo.insert_pending(posted, 4, 10).unwrap());
        assert!(repo.mark_posted(posted, 40, 11).unwrap());
        assert_eq!(repo.get(1, 4).unwrap().unwrap().shown_count, Some(4));
        assert!(repo.clear_shown_count(posted).unwrap());
        assert_eq!(repo.get(1, 4).unwrap().unwrap().shown_count, None);
        let removed = Message {
            guild: 1,
            channel: 2,
            id: 5,
        };
        assert!(repo.insert_pending(removed, 6, 13).unwrap());
        assert!(repo.mark_posted(removed, 50, 14).unwrap());
        assert_eq!(repo.get(1, 5).unwrap().unwrap().shown_count, Some(6));
        assert!(repo.mark_removed_by_staff(removed, 50, 15).unwrap());
        assert!(!repo.clear_shown_count(removed).unwrap());
        assert_eq!(repo.get(1, 5).unwrap().unwrap().shown_count, Some(6));
    }
}
