use super::policy::Row;
use rusqlite::Connection;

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
}

pub struct StoredRow {
    pub row: Row,
    pub attempt_at: Option<i64>,
}

pub struct Repository(Connection);

impl Repository {
    pub fn open(path: &str, reserved: &[std::path::PathBuf]) -> Result<Self, RepoError> {
        Ok(Self(crate::storage::open(path, reserved).unwrap()))
    }

    pub fn get(&self, _guild: u64, _source: u64) -> Result<Option<StoredRow>, RepoError> {
        Ok(None)
    }

    pub fn insert_pending(&self, _msg: Message, _count: u32, _now: i64) -> Result<bool, RepoError> {
        Ok(false)
    }

    pub fn mark_posted(&self, _msg: Message, _board: u64, _now: i64) -> Result<bool, RepoError> {
        Ok(false)
    }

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
}

impl std::fmt::Debug for StoredRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StoredRow { .. }")
    }
}
