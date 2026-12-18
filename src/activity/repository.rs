//! SQLite activity storage on the shared core database.
use super::policy::{OpenSnapshot, SegmentSnapshot, MAX_SNAPSHOT_SEGMENTS};
use crate::storage::{self, Migration, StorageError};
use rusqlite::{params, Connection, Row, TransactionBehavior};
use std::collections::BTreeMap;
use std::fmt::Write as _;

const MAX_SEGMENT_BYTES: usize = 44 * MAX_SNAPSHOT_SEGMENTS;
const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    sql: r#"
        CREATE TABLE activity_daily (
            day TEXT NOT NULL CHECK(day GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'
                AND length(CAST(day AS BLOB)) = 10),
            guild TEXT NOT NULL CHECK(length(guild) BETWEEN 1 AND 20 AND guild GLOB '[1-9]*'
                AND guild NOT GLOB '*[^0-9]*' AND instr(guild,char(0))=0),
            user TEXT NOT NULL CHECK(length(user) BETWEEN 1 AND 20 AND user GLOB '[1-9]*'
                AND user NOT GLOB '*[^0-9]*' AND instr(user,char(0))=0),
            channel TEXT NOT NULL CHECK(length(channel) BETWEEN 1 AND 20 AND channel GLOB '[1-9]*'
                AND channel NOT GLOB '*[^0-9]*' AND instr(channel,char(0))=0),
            messages INTEGER NOT NULL CHECK(messages >= 0),
            voice_secs INTEGER NOT NULL CHECK(voice_secs >= 0),
            PRIMARY KEY(day,guild,user,channel)
        ) STRICT;
        CREATE TABLE voice_sessions (
            guild TEXT NOT NULL CHECK(length(guild) BETWEEN 1 AND 20 AND guild GLOB '[1-9]*'
                AND guild NOT GLOB '*[^0-9]*' AND instr(guild,char(0))=0),
            user TEXT NOT NULL CHECK(length(user) BETWEEN 1 AND 20 AND user GLOB '[1-9]*'
                AND user NOT GLOB '*[^0-9]*' AND instr(user,char(0))=0),
            channel TEXT NOT NULL CHECK(length(channel) BETWEEN 1 AND 20 AND channel GLOB '[1-9]*'
                AND channel NOT GLOB '*[^0-9]*' AND instr(channel,char(0))=0),
            started_at INTEGER NOT NULL,
            last_seen_at INTEGER NOT NULL CHECK(last_seen_at >= started_at),
            segments TEXT NOT NULL CHECK(length(segments) BETWEEN 1 AND 45056
                AND segments NOT GLOB '*[^0-9:;-]*' AND instr(segments,char(0))=0),
            PRIMARY KEY(guild,user)
        ) STRICT;
    "#,
}];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DailyKey {
    pub day: String,
    pub user: u64,
    pub channel: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub messages: i64,
    pub voice_secs: i64,
}

pub type Batch = BTreeMap<DailyKey, Counts>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedSession {
    pub snapshot: OpenSnapshot,
    pub last_seen_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoError {
    Sqlite,
    Migration(StorageError),
    InvalidSnapshot,
    ClockRegression,
    ConnectionUnavailable,
    StateUnavailable,
    Stale,
}

impl RepoError {
    pub fn code(self) -> &'static str {
        match self {
            Self::Sqlite => "activity_sqlite",
            Self::Migration(error) => error.code(),
            Self::InvalidSnapshot => "snapshot_malformed",
            Self::ClockRegression => "activity_clock_regression",
            Self::ConnectionUnavailable => "activity_db_unavailable",
            Self::StateUnavailable => "activity_state_unavailable",
            Self::Stale => "activity_stale",
        }
    }
}

impl From<rusqlite::Error> for RepoError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Sqlite
    }
}

/// A malformed row is a per-row diagnostic, not a failed database read.
pub type LoadedSession = Result<SavedSession, &'static str>;

pub trait Store {
    fn load(&mut self, guild: u64) -> Result<Vec<LoadedSession>, RepoError>;
    /// Atomically adds daily deltas and replaces this guild's open checkpoint set
    /// when the current persisted sessions match `expected`.
    fn commit(
        &mut self,
        guild: u64,
        batch: &Batch,
        open: &[SavedSession],
        expected: &[SavedSession],
    ) -> Result<(), RepoError>;
}

pub struct Repository<'a>(&'a mut Connection);

impl<'a> Repository<'a> {
    pub fn new(conn: &'a mut Connection) -> Self {
        Self(conn)
    }

    pub fn migrate(&mut self) -> Result<(), RepoError> {
        storage::migrate(self.0, "activity", MIGRATIONS)
            .map(|_| ())
            .map_err(RepoError::Migration)
    }
}

fn load_from(conn: &Connection, guild: u64) -> Result<Vec<LoadedSession>, RepoError> {
    let mut stmt = conn.prepare(
        "SELECT user, channel, started_at, last_seen_at, segments
        FROM voice_sessions WHERE guild=?1 ORDER BY user",
    )?;
    let mut rows = stmt.query([guild.to_string()])?;
    let mut loaded = Vec::new();
    while let Some(row) = rows.next()? {
        loaded.push(decode(row, guild));
    }
    Ok(loaded)
}

fn sessions_match(current: &[LoadedSession], expected: &[SavedSession]) -> bool {
    let mut current_ok: Vec<&SavedSession> =
        current.iter().filter_map(|row| row.as_ref().ok()).collect();
    let mut expected_sorted: Vec<&SavedSession> = expected.iter().collect();
    current_ok.sort_by_key(|s| s.snapshot.user_id);
    expected_sorted.sort_by_key(|s| s.snapshot.user_id);
    current_ok == expected_sorted
}

impl Store for Repository<'_> {
    fn load(&mut self, guild: u64) -> Result<Vec<LoadedSession>, RepoError> {
        load_from(self.0, guild)
    }

    fn commit(
        &mut self,
        guild: u64,
        batch: &Batch,
        open: &[SavedSession],
        expected: &[SavedSession],
    ) -> Result<(), RepoError> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = load_from(&tx, guild)?;
        if !sessions_match(&current, expected) {
            return Err(RepoError::Stale);
        }
        let guild_text = guild.to_string();
        {
            let mut upsert = tx.prepare(
                "INSERT INTO activity_daily VALUES (?1,?2,?3,?4,?5,?6)
                 ON CONFLICT(day,guild,user,channel) DO UPDATE SET
                   messages=messages+excluded.messages, voice_secs=voice_secs+excluded.voice_secs",
            )?;
            for (key, counts) in batch {
                upsert.execute(params![
                    key.day,
                    guild_text,
                    key.user.to_string(),
                    key.channel.to_string(),
                    counts.messages,
                    counts.voice_secs
                ])?;
            }
        }
        tx.execute("DELETE FROM voice_sessions WHERE guild=?1", [&guild_text])?;
        {
            let mut insert = tx.prepare("INSERT INTO voice_sessions VALUES (?1,?2,?3,?4,?5,?6)")?;
            for row in open {
                let snapshot = &row.snapshot;
                let first = snapshot
                    .segments
                    .first()
                    .ok_or(RepoError::InvalidSnapshot)?;
                if snapshot.guild_id != guild
                    || snapshot.segments.len() > MAX_SNAPSHOT_SEGMENTS
                    || snapshot
                        .segments
                        .iter()
                        .any(|s| s.start > s.end || s.end > row.last_seen_at)
                    || snapshot.segments.windows(2).any(|w| w[0].end > w[1].start)
                {
                    return Err(RepoError::InvalidSnapshot);
                }
                let mut encoded = String::new();
                for segment in &snapshot.segments {
                    if !encoded.is_empty() {
                        encoded.push(';');
                    }
                    write!(
                        encoded,
                        "{}:{}:{}",
                        segment.start,
                        segment.end,
                        u8::from(segment.self_deaf)
                    )
                    .map_err(|_| RepoError::InvalidSnapshot)?;
                }
                insert.execute(params![
                    guild_text,
                    snapshot.user_id.to_string(),
                    snapshot.channel_id.to_string(),
                    first.start,
                    row.last_seen_at,
                    encoded
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}

fn decode(row: &Row<'_>, guild_id: u64) -> LoadedSession {
    const MALFORMED: &str = "snapshot_malformed";
    let text = |index: usize| {
        row.get_ref(index)
            .ok()
            .and_then(|r| r.as_str().ok())
            .ok_or(MALFORMED)
    };
    let id = |index| text(index)?.parse::<u64>().map_err(|_| MALFORMED);
    let user_id = id(0)?;
    let channel_id = id(1)?;
    let started_at = row.get::<_, i64>(2).map_err(|_| MALFORMED)?;
    let last_seen_at = row.get::<_, i64>(3).map_err(|_| MALFORMED)?;
    let source = text(4)?;
    if source.len() > MAX_SEGMENT_BYTES {
        return Err("snapshot_too_many_segments");
    }
    if source.is_empty() {
        return Err("snapshot_empty");
    }
    let mut segments = Vec::new();
    for entry in source.split(';') {
        if segments.len() == MAX_SNAPSHOT_SEGMENTS {
            return Err("snapshot_too_many_segments");
        }
        let mut fields = entry.split(':');
        let start = fields.next().and_then(decimal).ok_or(MALFORMED)?;
        let end = fields.next().and_then(decimal).ok_or(MALFORMED)?;
        let self_deaf = match (fields.next(), fields.next()) {
            (Some("0"), None) => false,
            (Some("1"), None) => true,
            _ => return Err(MALFORMED),
        };
        if end > last_seen_at {
            return Err(MALFORMED);
        }
        segments.push(SegmentSnapshot {
            start,
            end,
            self_deaf,
        });
    }
    if segments.first().is_none_or(|s| s.start != started_at) {
        return Err(MALFORMED);
    }
    Ok(SavedSession {
        snapshot: OpenSnapshot {
            guild_id,
            user_id,
            channel_id,
            segments,
        },
        last_seen_at,
    })
}

fn decimal(value: &str) -> Option<i64> {
    let number = value.parse::<i64>().ok()?;
    (number.to_string() == value).then_some(number)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ac2_schema_has_only_numeric_facts_and_day_keys() {
        let mut conn = Connection::open_in_memory().unwrap();
        Repository::new(&mut conn).migrate().unwrap();
        for (table, expected) in [
            (
                "activity_daily",
                &["day", "guild", "user", "channel", "messages", "voice_secs"][..],
            ),
            (
                "voice_sessions",
                &[
                    "guild",
                    "user",
                    "channel",
                    "started_at",
                    "last_seen_at",
                    "segments",
                ][..],
            ),
        ] {
            let columns = conn
                .prepare(&format!("PRAGMA table_info({table})"))
                .unwrap()
                .query_map([], |r| r.get::<_, String>(1))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(columns, expected);
        }
        assert!(conn
            .execute(
                "INSERT INTO voice_sessions VALUES ('1','2','3',0,1,'letters')",
                []
            )
            .is_err());
        assert!(conn
            .execute(
                "INSERT INTO activity_daily VALUES ('hello-text','1','2','3',0,0)",
                []
            )
            .is_err());
    }

    const TEST_GUILD: u64 = 42;
    const TEST_CHANNEL: u64 = 9;

    fn test_session(user: u64, start: i64, end: i64) -> SavedSession {
        SavedSession {
            snapshot: OpenSnapshot {
                guild_id: TEST_GUILD,
                user_id: user,
                channel_id: TEST_CHANNEL,
                segments: vec![SegmentSnapshot {
                    start,
                    end,
                    self_deaf: false,
                }],
            },
            last_seen_at: end,
        }
    }

    fn voice_delta(user: u64, secs: i64) -> Batch {
        let mut batch = Batch::new();
        batch.insert(
            DailyKey {
                day: "2026-01-01".to_string(),
                user,
                channel: TEST_CHANNEL,
            },
            Counts {
                messages: 0,
                voice_secs: secs,
            },
        );
        batch
    }

    fn loaded_user_ids(loaded: &[LoadedSession]) -> Vec<u64> {
        loaded
            .iter()
            .filter_map(|row| row.as_ref().ok())
            .map(|saved| saved.snapshot.user_id)
            .collect()
    }

    fn voice_total(conn: &Connection) -> i64 {
        conn.query_row(
            "SELECT COALESCE(SUM(voice_secs), 0) FROM activity_daily",
            [],
            |row| row.get(0),
        )
        .unwrap()
    }

    #[test]
    fn a1_stale_reconcile_must_not_drop_or_double_count() {
        let mut conn = Connection::open_in_memory().unwrap();
        let users = {
            let mut repo = Repository::new(&mut conn);
            repo.migrate().unwrap();
            let seed = [test_session(1, 0, 100)];
            repo.commit(TEST_GUILD, &Batch::new(), &seed, &[]).unwrap();
            let observed = repo.load(TEST_GUILD).unwrap();
            let expected: Vec<SavedSession> = observed
                .iter()
                .filter_map(|r| r.as_ref().ok().cloned())
                .collect();
            assert_eq!(loaded_user_ids(&observed), vec![1]);
            let flushed = voice_delta(1, 100);
            repo.commit(
                TEST_GUILD,
                &flushed,
                &[test_session(1, 100, 150), test_session(2, 0, 40)],
                &seed,
            )
            .unwrap();
            let stale = voice_delta(1, 100);
            assert_eq!(
                repo.commit(TEST_GUILD, &stale, &[], &expected),
                Err(RepoError::Stale)
            );
            loaded_user_ids(&repo.load(TEST_GUILD).unwrap())
        };
        let voice = voice_total(&conn);
        assert!(
            voice == 100 && users == vec![1, 2],
            "stale reconcile voice={voice} users={users:?}; expected voice=100 and users [1, 2]"
        );
    }

    #[test]
    fn x1_atomic_reconcile_then_old_shutdown_must_not_double_count() {
        let mut conn = Connection::open_in_memory().unwrap();
        {
            let mut repo = Repository::new(&mut conn);
            repo.migrate().unwrap();
            let old_open = [test_session(1, 0, 100)];
            repo.commit(TEST_GUILD, &Batch::new(), &old_open, &[])
                .unwrap();
            let loaded = repo.load(TEST_GUILD).unwrap();
            let expected: Vec<SavedSession> = loaded
                .iter()
                .filter_map(|r| r.as_ref().ok().cloned())
                .collect();
            assert_eq!(loaded.len(), 1);
            repo.commit(TEST_GUILD, &voice_delta(1, 100), &[], &expected)
                .unwrap();
            assert_eq!(
                repo.commit(TEST_GUILD, &voice_delta(1, 100), &[], &old_open),
                Err(RepoError::Stale)
            );
        }
        let voice = voice_total(&conn);
        assert_eq!(
            voice, 100,
            "old shutdown credited the reconciled session again"
        );
    }

    #[test]
    fn s1_single_writer_reconcile_credits_once() {
        let mut conn = Connection::open_in_memory().unwrap();
        let users = {
            let mut repo = Repository::new(&mut conn);
            repo.migrate().unwrap();
            repo.commit(TEST_GUILD, &Batch::new(), &[test_session(1, 0, 100)], &[])
                .unwrap();
            let observed = repo.load(TEST_GUILD).unwrap();
            let expected: Vec<SavedSession> = observed
                .iter()
                .filter_map(|r| r.as_ref().ok().cloned())
                .collect();
            assert_eq!(loaded_user_ids(&observed), vec![1]);
            repo.commit(TEST_GUILD, &voice_delta(1, 100), &[], &expected)
                .unwrap();
            loaded_user_ids(&repo.load(TEST_GUILD).unwrap())
        };
        assert_eq!(voice_total(&conn), 100);
        assert!(users.is_empty());
    }

    #[test]
    fn k4_failed_session_insert_rolls_back_delta_and_delete() {
        let mut conn = Connection::open_in_memory().unwrap();
        let seed = [test_session(1, 0, 100)];
        {
            let mut repo = Repository::new(&mut conn);
            repo.migrate().unwrap();
            repo.commit(TEST_GUILD, &Batch::new(), &seed, &[]).unwrap();
        }
        conn.execute_batch(
            "CREATE TRIGGER reject BEFORE INSERT ON voice_sessions BEGIN SELECT raise(FAIL,'fault'); END;",
        )
        .unwrap();
        let res = Repository::new(&mut conn).commit(
            TEST_GUILD,
            &voice_delta(1, 100),
            &[test_session(2, 0, 50)],
            &seed,
        );
        let voice = voice_total(&conn);
        let kept: i64 = conn
            .query_row("SELECT COUNT(*) FROM voice_sessions", [], |r| r.get(0))
            .unwrap();
        assert!(res.is_err());
        assert_eq!(voice, 0);
        assert_eq!(kept, 1);
    }

    #[test]
    fn intervening_malformed_row_insertion_returns_stale_without_writes() {
        let mut conn = Connection::open_in_memory().unwrap();
        let mut repo = Repository::new(&mut conn);
        repo.migrate().unwrap();
        drop(repo);
        conn.execute(
            "INSERT INTO voice_sessions VALUES ('42','1','9',0,100,'0:100:2')",
            [],
        )
        .unwrap();

        let err = Repository::new(&mut conn)
            .commit(TEST_GUILD, &voice_delta(1, 100), &[], &[])
            .unwrap_err();
        assert_eq!(err, RepoError::Stale);
        assert_eq!(voice_total(&conn), 0);
        let kept: i64 = conn
            .query_row("SELECT COUNT(*) FROM voice_sessions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, 1);
    }
}
