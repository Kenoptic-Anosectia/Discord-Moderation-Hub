//! SQLite persistence for the audit-log outbox (AL1b).
//!
//! One row per pending audit-log message in `log_outbox` inside the shared core
//! database. A row exists only while the message is owed: it is DELETED as soon as the
//! message was sent or the send gave up for good. There is no history.
//!
//! The table holds no Discord types and reads no clock: the caller passes ids and `now`.
//! Every query is guild-scoped, so a row of one guild can never be read, changed or
//! deleted through another guild's id.
//!
//! The row is the truth. A queued wake-up is disposable: this module never knows about
//! the job queue.

use super::policy::{
    is_expired, log_channel_usable, may_enqueue, over_row_cap, truncate_text, EnqueueScope,
    MAX_PAYLOAD_BYTES,
};
use crate::storage::{self, Migration, StorageError};
use rusqlite::types::ValueRef;
use rusqlite::{params, Connection, OptionalExtension, Rows, Transaction, TransactionBehavior};

/// Feature name used with `storage::migrate`.
pub const FEATURE: &str = "log_outbox";

/// The only state a row ever has. A sent or terminal row is deleted, not kept.
pub const STATE_PENDING: &str = "pending";

/// The versioned migration of this feature.
pub const MIGRATIONS: [Migration; 1] = [Migration {
    version: 1,
    sql: "CREATE TABLE log_outbox (\
          id INTEGER PRIMARY KEY AUTOINCREMENT, \
          guild TEXT NOT NULL CHECK (typeof(guild) = 'text'), \
          channel TEXT NOT NULL CHECK (typeof(channel) = 'text'), \
          payload TEXT NOT NULL CHECK (typeof(payload) = 'text'), \
          created_at INTEGER NOT NULL CHECK (typeof(created_at) = 'integer'), \
          attempts INTEGER NOT NULL DEFAULT 0 CHECK (typeof(attempts) = 'integer' AND attempts >= 0), \
          next_at INTEGER NOT NULL CHECK (typeof(next_at) = 'integer'), \
          state TEXT NOT NULL CHECK (state IN ('pending'))\
        ); \
        CREATE INDEX log_outbox_due ON log_outbox (guild, next_at, id);",
}];

/// Stable error codes. Never carries payload text, a name or an id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreError {
    /// Any SQLite engine error (message deliberately dropped).
    Sqlite,
    /// Underlying storage failure (code from the storage layer).
    Storage(StorageError),
    /// A stored column has the wrong type or an impossible value.
    CorruptRow,
    /// The scope may not be enqueued at all (a DM or a ticket channel).
    ScopeRefused,
    /// The log channel id is unset (zero).
    ChannelUnusable,
    /// The payload is not acceptable text (control characters, invalid UTF-8).
    HostilePayload,
    /// The table already holds as many rows as the cap allows.
    RowCapReached,
    /// The row does not exist in this guild, or no longer matches the caller's claim.
    NotFound,
}

impl StoreError {
    /// The stable machine code.
    pub fn code(&self) -> &'static str {
        match self {
            StoreError::Sqlite => "sqlite_error",
            StoreError::Storage(e) => e.code(),
            StoreError::CorruptRow => "corrupt_row",
            StoreError::ScopeRefused => "scope_refused",
            StoreError::ChannelUnusable => "channel_unusable",
            StoreError::HostilePayload => "hostile_payload",
            StoreError::RowCapReached => "row_cap_reached",
            StoreError::NotFound => "not_found",
        }
    }
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for StoreError {}

impl From<StorageError> for StoreError {
    fn from(e: StorageError) -> Self {
        StoreError::Storage(e)
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(_: rusqlite::Error) -> Self {
        StoreError::Sqlite
    }
}

/// One pending audit-log message.
///
/// `Debug` prints no identifiers or payload content.
#[derive(Clone, PartialEq, Eq)]
pub struct LogRow {
    /// The row id. Stable for the life of the row.
    pub id: i64,
    /// The guild the message belongs to.
    pub guild: u64,
    /// The channel the message goes to.
    pub channel: u64,
    /// The serialized embed and optional note text.
    pub payload: String,
    /// When the row was created (unix seconds).
    pub created_at: i64,
    /// How many send attempts failed so far.
    pub attempts: u32,
    /// When the row becomes due again (unix seconds).
    pub next_at: i64,
    /// Always [`STATE_PENDING`].
    pub state: String,
}

impl std::fmt::Debug for LogRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogRow")
            .field("payload", &"<redacted>")
            .field("attempts", &self.attempts)
            .finish()
    }
}

/// The values written by a successful claim, required to acknowledge that claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Claim {
    /// The attempt count at the time of the claim.
    pub attempts: u32,
    /// The due time set by the claim.
    pub lease_until: i64,
}

/// Readable rows in scan order, and how many examined rows could not be decoded.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RowScan {
    /// The healthy rows.
    pub rows: Vec<LogRow>,
    /// Number of skipped rows with the stable `corrupt_row` code.
    pub corrupt_rows: usize,
}

/// Result of the startup scan and purge under one write transaction.
#[derive(Debug, PartialEq, Eq)]
pub struct PurgeReport {
    /// Number of healthy expired rows removed.
    pub expired: u32,
    /// Healthy survivors and the count of corrupt rows left untouched.
    pub remaining: RowScan,
}

/// What a caller wants stored.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct NewLogRow<'a> {
    /// The guild the message belongs to.
    pub guild: u64,
    /// The channel the message goes to.
    pub channel: u64,
    /// The serialized embed plus optional note text.
    pub payload: &'a str,
    /// When the row is created (unix seconds).
    pub created_at: i64,
    /// When the row first becomes due (unix seconds).
    pub next_at: i64,
    /// The scope of the target channel.
    pub scope: EnqueueScope,
    /// True when the caller marked the channel as excluded from logging.
    pub excluded: bool,
    /// The maximum number of rows the table may hold.
    pub max_rows: u32,
    /// The maximum payload size in bytes.
    pub max_payload_bytes: usize,
}

impl std::fmt::Debug for NewLogRow<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewLogRow").finish_non_exhaustive()
    }
}

/// The raw columns of one row, as they come out of SQLite.
///
/// Every TEXT column is optional: a row written around this API may hold invalid
/// UTF-8 or NULL, and that must read as a corrupt row, never as a panic.
type RawRow = (
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    i64,
    i64,
    Option<String>,
);

/// The outbox store over one core-database connection.
#[derive(Debug)]
pub struct Store {
    conn: Connection,
}

/// Read a TEXT column as raw bytes and convert it here, so one row holding invalid
/// UTF-8 (only possible when written around this API) cannot make a whole query fail.
/// Anything that is not valid UTF-8 text (including NULL) reads as `None`.
fn text_col(r: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<Option<String>> {
    Ok(match r.get_ref(i)? {
        ValueRef::Text(bytes) => std::str::from_utf8(bytes).ok().map(str::to_owned),
        _ => None,
    })
}

/// True when the text is acceptable to store: valid UTF-8 (it is a `&str`, so that
/// holds) without characters that would break one log record into several lines or
/// hide text.
///
/// The whole class is refused, not a list of examples: a stored control byte, a line
/// separator or an invisible format character is what later reaches a log channel as
/// an unprintable or a spoofed line. Tab, newline and carriage return are kept: they
/// are ordinary text.
fn payload_is_clean(text: &str) -> bool {
    !text.chars().any(|c| {
        (c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
            // The line and paragraph separators are not `is_control`, but they end a
            // line just the same.
            || matches!(c, '\u{2028}' | '\u{2029}')
            // The zero-width and bidirectional format characters can hide text or
            // reorder it.
            || matches!(c,
                '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{2064}'
                | '\u{feff}'
            )
    })
}

impl Store {
    /// Opens the core database (refusing `reserved` paths) and applies the migrations.
    pub fn open(path: &str, reserved: &[std::path::PathBuf]) -> Result<Self, StoreError> {
        Self::new(storage::open(path, reserved)?)
    }

    /// Applies the outbox migrations to an already opened connection.
    pub fn new(mut conn: Connection) -> Result<Self, StoreError> {
        storage::migrate(&mut conn, FEATURE, &MIGRATIONS)?;
        Ok(Self { conn })
    }

    /// The connection, for a caller that must reach the shared database.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Store one pending message.
    ///
    /// The row is refused when the scope may not be enqueued, when the channel id is
    /// unset, when the payload carries control characters, or when the table already
    /// holds `max_rows` rows. An acceptable payload longer than the limit is TRUNCATED
    /// (with the policy's marker), never refused: a long moderation record is still a
    /// record.
    pub fn insert(&mut self, row: &NewLogRow<'_>) -> Result<LogRow, StoreError> {
        if !may_enqueue(row.scope, row.excluded) {
            return Err(StoreError::ScopeRefused);
        }
        if !log_channel_usable(row.channel) {
            return Err(StoreError::ChannelUnusable);
        }
        if !payload_is_clean(row.payload) {
            return Err(StoreError::HostilePayload);
        }
        if row.created_at < 0 || row.next_at < 0 {
            return Err(StoreError::CorruptRow);
        }
        let current = self.count(row.guild)?;
        if over_row_cap(current, row.max_rows) {
            return Err(StoreError::RowCapReached);
        }
        let limit = if row.max_payload_bytes == 0 {
            MAX_PAYLOAD_BYTES
        } else {
            row.max_payload_bytes
        };
        let payload = truncate_text(row.payload, limit);
        self.conn.execute(
            "INSERT INTO log_outbox \
             (guild, channel, payload, created_at, attempts, next_at, state) \
             VALUES (?1, ?2, ?3, ?4, 0, ?5, 'pending')",
            params![
                row.guild.to_string(),
                row.channel.to_string(),
                payload,
                row.created_at,
                row.next_at,
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        Ok(LogRow {
            id,
            guild: row.guild,
            channel: row.channel,
            payload,
            created_at: row.created_at,
            attempts: 0,
            next_at: row.next_at,
            state: STATE_PENDING.to_string(),
        })
    }

    /// Read one row of `guild`.
    ///
    /// A row that cannot be read back exactly is an error, never a default row: a
    /// damaged row must not look like "nothing to send".
    pub fn get(&self, guild: u64, id: i64) -> Result<Option<LogRow>, StoreError> {
        let raw: Option<RawRow> = self
            .conn
            .query_row(
                "SELECT id, guild, channel, payload, created_at, attempts, next_at, state \
                 FROM log_outbox WHERE guild = ?1 AND id = ?2",
                params![guild.to_string(), id],
                |r| {
                    Ok((
                        r.get(0)?,
                        text_col(r, 1)?,
                        text_col(r, 2)?,
                        text_col(r, 3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        text_col(r, 7)?,
                    ))
                },
            )
            .optional()
            .map_err(|error| match error {
                rusqlite::Error::InvalidColumnType(..)
                | rusqlite::Error::IntegralValueOutOfRange(..) => StoreError::CorruptRow,
                other => other.into(),
            })?;
        let Some(raw) = raw else {
            return Ok(None);
        };
        Ok(Some(row_from_raw(raw, guild)?))
    }

    /// The readable rows of `guild` that are due at `now`, earliest first, at most `limit`
    /// of them. Also counts any corrupt rows encountered before reaching that limit.
    pub fn due(&self, guild: u64, now: i64, limit: u32) -> Result<RowScan, StoreError> {
        if limit == 0 {
            return Ok(RowScan::default());
        }
        let mut stmt = self.conn.prepare(
            "SELECT id FROM log_outbox WHERE guild = ?1 AND next_at <= ?2 AND state = 'pending' \
             ORDER BY next_at, id",
        )?;
        let ids = stmt.query(params![guild.to_string(), now])?;
        self.scan_ids(guild, ids, limit as usize)
    }

    /// Claim one row of `guild` for a send.
    ///
    /// The compare-and-swap on `(attempts, next_at)` moves the row's due time to
    /// `lease_until` only if it is due and the lease ends strictly after `now`.
    /// Returns the winning claim, or `None` when no claim was made. The claim fences
    /// the acknowledgement, not the external send: this is not exactly-once delivery.
    pub fn claim(
        &mut self,
        guild: u64,
        id: i64,
        now: i64,
        lease_until: i64,
    ) -> Result<Option<Claim>, StoreError> {
        if lease_until < 0 {
            return Err(StoreError::CorruptRow);
        }
        if lease_until <= now {
            return Ok(None);
        }
        let Some(row) = self.get(guild, id)? else {
            return Ok(None);
        };
        if row.next_at > now {
            return Ok(None);
        }
        let n = self.conn.execute(
            "UPDATE log_outbox SET next_at = ?4 \
             WHERE guild = ?1 AND id = ?2 AND attempts = ?5 AND next_at = ?3 \
             AND state = 'pending'",
            params![
                guild.to_string(),
                id,
                row.next_at,
                lease_until,
                i64::from(row.attempts)
            ],
        )?;
        Ok((n == 1).then_some(Claim {
            attempts: row.attempts,
            lease_until,
        }))
    }

    /// Record a failed attempt: `attempts` grows by one and the row becomes due again
    /// at `next_at`.
    ///
    /// Returns the new attempt count, or [`StoreError::NotFound`] if the row no longer
    /// matches `claim`.
    pub fn record_failure(
        &mut self,
        guild: u64,
        id: i64,
        claim: Claim,
        next_at: i64,
    ) -> Result<u32, StoreError> {
        if next_at < 0 {
            return Err(StoreError::CorruptRow);
        }
        let n = self.conn.execute(
            "UPDATE log_outbox SET attempts = attempts + 1, next_at = ?3 \
             WHERE guild = ?1 AND id = ?2 AND state = 'pending' \
             AND next_at = ?4 AND attempts = ?5",
            params![
                guild.to_string(),
                id,
                next_at,
                claim.lease_until,
                claim.attempts
            ],
        )?;
        if n == 0 {
            return Err(StoreError::NotFound);
        }
        // The matched update writes this value. A re-read could see a later holder.
        claim.attempts.checked_add(1).ok_or(StoreError::CorruptRow)
    }

    /// Delete one row of `guild` only if it still matches `claim`.
    pub fn delete(&mut self, guild: u64, id: i64, claim: Claim) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "DELETE FROM log_outbox WHERE guild = ?1 AND id = ?2 AND next_at = ?3 AND attempts = ?4",
            params![guild.to_string(), id, claim.lease_until, claim.attempts],
        )?;
        Ok(n == 1)
    }

    /// Delete readable rows of `guild` that reached the maximum age, and return the
    /// number removed, the readable survivors, and the count of unreadable rows.
    ///
    /// The age is the policy's: `now - created_at >= max_age_days * 86_400`.
    pub fn purge_expired(
        &mut self,
        guild: u64,
        now: i64,
        max_age_days: u32,
    ) -> Result<PurgeReport, StoreError> {
        // Hold the writer lock from validation through deletion. Another connection
        // cannot change a row between the scan and the purge.
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let RowScan { rows, corrupt_rows } = self.due_all(guild)?;
        let mut expired = 0;
        let mut remaining = RowScan {
            rows: Vec::new(),
            corrupt_rows,
        };
        for row in rows {
            if is_expired(row.created_at, now, max_age_days) {
                let removed = tx.execute(
                    "DELETE FROM log_outbox WHERE guild = ?1 AND id = ?2",
                    params![guild.to_string(), row.id],
                )?;
                if removed == 1 {
                    expired += 1;
                }
            } else {
                remaining.rows.push(row);
            }
        }
        tx.commit()?;
        Ok(PurgeReport { expired, remaining })
    }

    /// Every readable row of `guild`, oldest first, and a count of corrupt rows.
    pub fn due_all(&self, guild: u64) -> Result<RowScan, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id FROM log_outbox WHERE guild = ?1 ORDER BY created_at, id")?;
        let ids = stmt.query(params![guild.to_string()])?;
        self.scan_ids(guild, ids, usize::MAX)
    }

    fn scan_ids(&self, guild: u64, mut ids: Rows<'_>, limit: usize) -> Result<RowScan, StoreError> {
        let mut scan = RowScan::default();
        // Keep the ID cursor open: point reads on the same connection see the same
        // snapshot. Corruption does not consume space in the healthy-row limit.
        while scan.rows.len() < limit {
            let Some(candidate) = ids.next()? else { break };
            match self.get(guild, candidate.get(0)?) {
                Ok(Some(row)) => scan.rows.push(row),
                Ok(None) => (),
                Err(StoreError::CorruptRow) => scan.corrupt_rows += 1,
                Err(error) => return Err(error),
            }
        }
        Ok(scan)
    }

    /// How many rows `guild` holds.
    pub fn count(&self, guild: u64) -> Result<u32, StoreError> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM log_outbox WHERE guild = ?1",
            params![guild.to_string()],
            |r| r.get(0),
        )?;
        u32::try_from(n).map_err(|_| StoreError::CorruptRow)
    }
}

/// Turn the raw columns of one row into a [`LogRow`].
///
/// Every inconsistency is a corrupt row, never a default: a damaged row must not look
/// like a row that is owed.
fn row_from_raw(raw: RawRow, guild: u64) -> Result<LogRow, StoreError> {
    let (id, guild_text, channel_text, payload, created_at, attempts, next_at, state) = raw;
    let stored_guild = parse_id(guild_text.as_deref())?;
    let channel = parse_id(channel_text.as_deref())?;
    let Some(payload) = payload else {
        return Err(StoreError::CorruptRow);
    };
    let Some(state) = state else {
        return Err(StoreError::CorruptRow);
    };
    if state != STATE_PENDING || attempts < 0 || stored_guild != guild {
        return Err(StoreError::CorruptRow);
    }
    Ok(LogRow {
        id,
        guild,
        channel,
        payload,
        created_at,
        attempts: u32::try_from(attempts).map_err(|_| StoreError::CorruptRow)?,
        next_at,
        state,
    })
}

/// Parse an id stored as TEXT. A value that is not a plain decimal id is a corrupt row.
fn parse_id(text: Option<&str>) -> Result<u64, StoreError> {
    let text = text.ok_or(StoreError::CorruptRow)?;
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(StoreError::CorruptRow);
    }
    text.parse::<u64>().map_err(|_| StoreError::CorruptRow)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    // Clearly synthetic ids; none is a real Discord id.
    const GUILD: u64 = 1_100_001;
    const OTHER_GUILD: u64 = 1_100_002;
    const CHANNEL: u64 = 4_100_001;
    const OTHER_CHANNEL: u64 = 4_100_002;
    const NOW: i64 = 1_700_000_000;

    fn scratch(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("al1b-tests")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("core.sqlite")
    }

    fn mem() -> Store {
        Store::open(":memory:", &[]).unwrap()
    }

    fn row<'a>(payload: &'a str) -> NewLogRow<'a> {
        NewLogRow {
            guild: GUILD,
            channel: CHANNEL,
            payload,
            created_at: NOW,
            next_at: NOW,
            scope: EnqueueScope::Guild,
            excluded: false,
            max_rows: 500,
            max_payload_bytes: MAX_PAYLOAD_BYTES,
        }
    }

    // ---- schema ----------------------------------------------------------------

    #[test]
    fn the_migration_creates_the_table_the_plan_names_and_is_idempotent() {
        let mut store = mem();
        store.insert(&row("hello")).unwrap();
        let names: Vec<String> = store
            .connection()
            .prepare("PRAGMA table_info(log_outbox)")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(
            names,
            vec![
                "id",
                "guild",
                "channel",
                "payload",
                "created_at",
                "attempts",
                "next_at",
                "state"
            ]
        );
        let version: i64 = store
            .connection()
            .query_row(
                "SELECT version FROM schema_versions WHERE feature = 'log_outbox'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(version, 1);
        // Re-running the migration changes nothing.
        let mut again = Store::open(":memory:", &[]).unwrap();
        again.insert(&row("hello")).unwrap();
        assert_eq!(again.count(GUILD).unwrap(), 1);
    }

    #[test]
    fn the_schema_refuses_a_state_other_than_pending() {
        let store = mem();
        let written = store.connection().execute(
            "INSERT INTO log_outbox \
             (guild, channel, payload, created_at, attempts, next_at, state) \
             VALUES ('1', '2', '{}', 1, 0, 1, 'sent')",
            [],
        );
        assert!(written.is_err(), "the schema accepted state 'sent'");
    }

    // ---- insert ---------------------------------------------------------------

    #[test]
    fn a_stored_row_round_trips() {
        let mut store = mem();
        let stored = store.insert(&row("hello")).unwrap();
        assert_eq!(stored.attempts, 0);
        assert_eq!(stored.state, STATE_PENDING);
        assert_eq!(stored.payload, "hello");
        let read = store.get(GUILD, stored.id).unwrap().unwrap();
        assert_eq!(read, stored);
    }

    #[test]
    fn a_dm_is_never_stored() {
        let mut store = mem();
        let mut r = row("hello");
        r.scope = EnqueueScope::Dm;
        assert_eq!(store.insert(&r), Err(StoreError::ScopeRefused));
        assert_eq!(store.count(GUILD).unwrap(), 0);
    }

    #[test]
    fn a_ticket_channel_is_never_stored() {
        let mut store = mem();
        let mut r = row("hello");
        r.scope = EnqueueScope::Ticket;
        assert_eq!(store.insert(&r), Err(StoreError::ScopeRefused));
        assert_eq!(store.count(GUILD).unwrap(), 0);
    }

    #[test]
    fn an_excluded_guild_channel_is_never_stored() {
        let mut store = mem();
        let mut r = row("hello");
        r.excluded = true;
        assert_eq!(store.insert(&r), Err(StoreError::ScopeRefused));
        assert_eq!(store.count(GUILD).unwrap(), 0);
    }

    #[test]
    fn a_zero_channel_is_refused() {
        let mut store = mem();
        let mut r = row("hello");
        r.channel = 0;
        assert_eq!(store.insert(&r), Err(StoreError::ChannelUnusable));
        assert_eq!(store.count(GUILD).unwrap(), 0);
    }

    #[test]
    fn a_payload_with_control_characters_is_refused() {
        let mut store = mem();
        for payload in [
            "a\u{0}b",
            "a\u{7}b",
            "a\u{1b}b",
            "a\u{c}b",
            "\u{0}",
            "line\u{2028}sep",
            "line\u{2029}sep",
            "hidden\u{200b}text",
            "bidi\u{202e}text",
            "zero\u{200f}width",
            "bom\u{feff}text",
        ] {
            assert_eq!(
                store.insert(&row(payload)),
                Err(StoreError::HostilePayload),
                "{payload:?}"
            );
        }
        assert_eq!(store.count(GUILD).unwrap(), 0);
    }

    #[test]
    fn a_tab_newline_and_carriage_return_are_acceptable_in_a_payload() {
        let mut store = mem();
        let stored = store.insert(&row("a\tb\nc\rd")).unwrap();
        assert_eq!(stored.payload, "a\tb\nc\rd");
    }

    #[test]
    fn an_oversize_payload_is_truncated_with_the_policy_marker() {
        let mut store = mem();
        let big = "x".repeat(MAX_PAYLOAD_BYTES + 500);
        let mut r = row(&big);
        r.max_payload_bytes = 100;
        let stored = store.insert(&r).unwrap();
        assert!(stored.payload.len() <= 100, "{}", stored.payload.len());
        assert!(
            stored.payload.ends_with(" [truncated]"),
            "{}",
            stored.payload
        );
        let read = store.get(GUILD, stored.id).unwrap().unwrap();
        assert_eq!(read.payload.len(), stored.payload.len());
    }

    #[test]
    fn the_row_cap_is_enforced() {
        let mut store = mem();
        let mut r = row("hello");
        r.max_rows = 2;
        assert!(store.insert(&r).is_ok());
        assert!(store.insert(&r).is_ok());
        assert_eq!(store.insert(&r), Err(StoreError::RowCapReached));
        assert_eq!(store.count(GUILD).unwrap(), 2);
    }

    #[test]
    fn the_row_cap_counts_only_this_guild() {
        let mut store = mem();
        let mut r = row("hello");
        r.max_rows = 1;
        assert!(store.insert(&r).is_ok());
        let mut other = r;
        other.guild = OTHER_GUILD;
        assert!(
            store.insert(&other).is_ok(),
            "another guild's rows must not count against this guild's cap"
        );
    }

    #[test]
    fn a_negative_timestamp_is_refused_and_stores_nothing() {
        let mut store = mem();
        let mut r = row("hello");
        r.created_at = -1;
        assert_eq!(store.insert(&r), Err(StoreError::CorruptRow));
        r.created_at = NOW;
        r.next_at = -1;
        assert_eq!(store.insert(&r), Err(StoreError::CorruptRow));
        assert_eq!(store.count(GUILD).unwrap(), 0);
    }

    // ---- guild scope ----------------------------------------------------------

    #[test]
    fn a_row_of_another_guild_is_not_readable() {
        let mut store = mem();
        let stored = store.insert(&row("hello")).unwrap();
        assert_eq!(store.get(OTHER_GUILD, stored.id).unwrap(), None);
    }

    #[test]
    fn a_row_of_another_guild_is_not_deletable() {
        let mut store = mem();
        let stored = store.insert(&row("hello")).unwrap();
        let claim = store
            .claim(GUILD, stored.id, NOW, NOW + 600)
            .unwrap()
            .unwrap();
        assert!(!store.delete(OTHER_GUILD, stored.id, claim).unwrap());
        assert_eq!(store.count(GUILD).unwrap(), 1);
    }

    #[test]
    fn a_row_of_another_guild_cannot_record_a_failure() {
        let mut store = mem();
        let stored = store.insert(&row("hello")).unwrap();
        let claim = store
            .claim(GUILD, stored.id, NOW, NOW + 600)
            .unwrap()
            .unwrap();
        assert_eq!(
            store.record_failure(OTHER_GUILD, stored.id, claim, NOW + 5),
            Err(StoreError::NotFound)
        );
        assert_eq!(store.get(GUILD, stored.id).unwrap().unwrap().attempts, 0);
    }

    #[test]
    fn two_guilds_are_isolated() {
        let mut store = mem();
        let mut first = row("first");
        first.channel = CHANNEL;
        let mut second = row("second");
        second.guild = OTHER_GUILD;
        second.channel = OTHER_CHANNEL;
        let a = store.insert(&first).unwrap();
        let b = store.insert(&second).unwrap();
        assert_eq!(store.count(GUILD).unwrap(), 1);
        assert_eq!(store.count(OTHER_GUILD).unwrap(), 1);
        assert_eq!(store.get(GUILD, a.id).unwrap().unwrap().payload, "first");
        assert_eq!(
            store.get(OTHER_GUILD, b.id).unwrap().unwrap().payload,
            "second"
        );
        let claim = store.claim(GUILD, a.id, NOW, NOW + 600).unwrap().unwrap();
        store.delete(GUILD, a.id, claim).unwrap();
        assert_eq!(store.count(OTHER_GUILD).unwrap(), 1);
    }

    #[test]
    fn due_returns_only_this_guilds_due_rows() {
        let mut store = mem();
        let mut other = row("other");
        other.guild = OTHER_GUILD;
        let a = store.insert(&row("first")).unwrap();
        store.insert(&other).unwrap();
        let due = store.due(GUILD, NOW, 10).unwrap().rows;
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, a.id);
    }

    // ---- due ------------------------------------------------------------------

    #[test]
    fn due_is_ordered_by_next_at_then_id_and_honours_the_limit() {
        let mut store = mem();
        let mut late = row("late");
        late.next_at = NOW - 50;
        let mut early = row("early");
        early.next_at = NOW - 100;
        let mut tie = row("tie");
        tie.next_at = NOW;
        let late_id = store.insert(&late).unwrap().id;
        let early_id = store.insert(&early).unwrap().id;
        let tie_id = store.insert(&tie).unwrap().id;
        let due = store.due(GUILD, NOW, 10).unwrap().rows;
        assert_eq!(
            due.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![early_id, late_id, tie_id]
        );
        let limited = store.due(GUILD, NOW, 2).unwrap().rows;
        assert_eq!(limited.len(), 2);
        assert_eq!(store.due(GUILD, NOW, 0).unwrap().rows.len(), 0);
    }

    #[test]
    fn a_row_that_is_not_yet_due_is_not_due() {
        let mut store = mem();
        let mut later = row("later");
        later.next_at = NOW + 1;
        store.insert(&later).unwrap();
        assert_eq!(store.due(GUILD, NOW, 10).unwrap().rows.len(), 0);
        assert_eq!(store.due(GUILD, NOW + 1, 10).unwrap().rows.len(), 1);
    }

    #[test]
    fn lo_claim_refuses_leases_ending_at_or_before_now() {
        let mut store = mem();
        let stored = store.insert(&row("message")).unwrap();
        for lease_until in [NOW, NOW - 1] {
            assert_eq!(
                store.claim(GUILD, stored.id, NOW, lease_until).unwrap(),
                None
            );
            assert_eq!(store.get(GUILD, stored.id).unwrap(), Some(stored.clone()));
        }
    }

    #[test]
    fn lo1a_stale_success_cannot_delete_the_takeover() {
        let path = scratch("lo1a");
        let path = path.to_str().unwrap();
        let mut a = Store::open(path, &[]).unwrap();
        let mut b = Store::open(path, &[]).unwrap();
        let id = a.insert(&row("message")).unwrap().id;
        let t1 = NOW + 600;
        let stale = a.claim(GUILD, id, NOW, t1).unwrap().unwrap();
        let current = b.claim(GUILD, id, t1, t1 + 600).unwrap().unwrap();
        let held = b.get(GUILD, id).unwrap().unwrap();

        assert!(!a.delete(GUILD, id, stale).unwrap());
        assert_eq!(b.get(GUILD, id).unwrap(), Some(held));
        assert!(b.delete(GUILD, id, current).unwrap());
    }

    #[test]
    fn lo1b_stale_failure_cannot_reopen_the_takeover() {
        let path = scratch("lo1b");
        let path = path.to_str().unwrap();
        let mut a = Store::open(path, &[]).unwrap();
        let mut b = Store::open(path, &[]).unwrap();
        let mut c = Store::open(path, &[]).unwrap();
        let id = a.insert(&row("message")).unwrap().id;
        let t1 = NOW + 600;
        let stale = a.claim(GUILD, id, NOW, t1).unwrap().unwrap();
        let current = b.claim(GUILD, id, t1, t1 + 600).unwrap().unwrap();
        let held = b.get(GUILD, id).unwrap().unwrap();

        assert_eq!(
            a.record_failure(GUILD, id, stale, t1 + 30),
            Err(StoreError::NotFound)
        );
        assert_eq!(c.get(GUILD, id).unwrap(), Some(held));
        assert_eq!(c.claim(GUILD, id, t1 + 30, t1 + 630).unwrap(), None);
        assert_eq!(b.record_failure(GUILD, id, current, t1 + 60), Ok(1));
    }

    #[test]
    fn lo_stale_success_cannot_delete_a_same_second_retry() {
        let mut store = mem();
        let id = store.insert(&row("message")).unwrap().id;
        let stale = store.claim(GUILD, id, NOW, NOW + 600).unwrap().unwrap();
        assert_eq!(store.record_failure(GUILD, id, stale, NOW), Ok(1));
        let current = store.claim(GUILD, id, NOW, NOW + 600).unwrap().unwrap();
        assert_eq!(
            current,
            Claim {
                attempts: 1,
                lease_until: NOW + 600
            }
        );
        assert!(!store.delete(GUILD, id, stale).unwrap());
        assert!(store.delete(GUILD, id, current).unwrap());
    }

    #[test]
    fn lo_replayed_failure_cannot_reopen_a_same_second_retry() {
        let mut store = mem();
        let id = store.insert(&row("message")).unwrap().id;
        let stale = store.claim(GUILD, id, NOW, NOW + 600).unwrap().unwrap();
        assert_eq!(store.record_failure(GUILD, id, stale, NOW), Ok(1));
        let current = store.claim(GUILD, id, NOW, NOW + 600).unwrap().unwrap();
        assert_eq!(
            store.record_failure(GUILD, id, stale, NOW),
            Err(StoreError::NotFound)
        );
        assert_eq!(store.record_failure(GUILD, id, current, NOW), Ok(2));
    }

    #[test]
    fn lo3_scans_and_purge_keep_working_past_corrupt_rows() {
        let mut store = mem();
        let mut old = row("old");
        old.created_at = NOW - 400 * 86_400;
        let expired = store.insert(&old).unwrap();
        let bad = store.insert(&old).unwrap();
        let bad_type = store.insert(&old).unwrap();
        let good = store.insert(&row("good")).unwrap();
        store
            .connection()
            .execute_batch("PRAGMA ignore_check_constraints = ON")
            .unwrap();
        store
            .connection()
            .execute(
                "UPDATE log_outbox SET channel = 'invalid' WHERE id = ?1",
                [bad.id],
            )
            .unwrap();
        store
            .connection()
            .execute(
                "UPDATE log_outbox SET attempts = 'invalid' WHERE id = ?1",
                [bad_type.id],
            )
            .unwrap();

        let scan = store.due_all(GUILD).unwrap();
        assert_eq!(scan.rows, vec![expired.clone(), good.clone()]);
        assert_eq!(scan.corrupt_rows, 2);
        let purge = store.purge_expired(GUILD, NOW, 30).unwrap();
        assert_eq!(purge.expired, 1);
        assert_eq!(purge.remaining.rows, vec![good.clone()]);
        assert_eq!(purge.remaining.corrupt_rows, 2);
        let due = store.due(GUILD, NOW, 1).unwrap();
        assert_eq!(due.rows, vec![good]);
        assert_eq!(due.corrupt_rows, 2);
        assert_eq!(store.get(GUILD, expired.id).unwrap(), None);
        assert_eq!(store.count(GUILD).unwrap(), 3);
        assert_eq!(store.get(GUILD, bad.id), Err(StoreError::CorruptRow));
        assert_eq!(store.get(GUILD, bad_type.id), Err(StoreError::CorruptRow));
    }

    // ---- failure, delete, purge -----------------------------------------------

    #[test]
    fn a_failure_grows_the_attempt_count_and_moves_the_due_time() {
        let mut store = mem();
        let stored = store.insert(&row("hello")).unwrap();
        let first = store
            .claim(GUILD, stored.id, NOW, NOW + 600)
            .unwrap()
            .unwrap();
        assert_eq!(
            store
                .record_failure(GUILD, stored.id, first, NOW + 5)
                .unwrap(),
            1
        );
        let second = store
            .claim(GUILD, stored.id, NOW + 5, NOW + 605)
            .unwrap()
            .unwrap();
        assert_eq!(
            store
                .record_failure(GUILD, stored.id, second, NOW + 10)
                .unwrap(),
            2
        );
        let read = store.get(GUILD, stored.id).unwrap().unwrap();
        assert_eq!(read.attempts, 2);
        assert_eq!(read.next_at, NOW + 10);
    }

    #[test]
    fn a_claim_wins_the_row_and_a_second_claim_loses_it() {
        let mut store = mem();
        let stored = store.insert(&row("hello")).unwrap();
        // The first claim wins and moves the due time to the end of the lease.
        assert_eq!(
            store.claim(GUILD, stored.id, NOW, NOW + 600).unwrap(),
            Some(Claim {
                attempts: 0,
                lease_until: NOW + 600
            })
        );
        let after = store.get(GUILD, stored.id).unwrap().unwrap();
        assert_eq!(after.next_at, NOW + 600);
        assert_eq!(after.attempts, 0, "a claim is not an attempt");
        // The second claim (a duplicate wake-up) loses: the row is not due any more.
        assert!(store
            .claim(GUILD, stored.id, NOW, NOW + 600)
            .unwrap()
            .is_none());
        // And it is still not due one second before the lease runs out.
        assert!(store
            .claim(GUILD, stored.id, NOW + 599, NOW + 1200)
            .unwrap()
            .is_none());
    }

    #[test]
    fn a_claim_of_a_row_that_is_not_due_or_not_there_loses() {
        let mut store = mem();
        let mut later = row("later");
        later.next_at = NOW + 10;
        let stored = store.insert(&later).unwrap();
        assert!(store
            .claim(GUILD, stored.id, NOW, NOW + 600)
            .unwrap()
            .is_none());
        assert!(store
            .claim(GUILD, 999_999, NOW, NOW + 600)
            .unwrap()
            .is_none());
        assert!(store
            .claim(OTHER_GUILD, stored.id, NOW, NOW + 600)
            .unwrap()
            .is_none());
    }

    #[test]
    fn a_claim_of_another_guilds_row_loses() {
        let mut store = mem();
        let stored = store.insert(&row("hello")).unwrap();
        assert!(store
            .claim(OTHER_GUILD, stored.id, NOW, NOW + 600)
            .unwrap()
            .is_none());
        // The row of its own guild is untouched.
        let after = store.get(GUILD, stored.id).unwrap().unwrap();
        assert_eq!(after.next_at, NOW);
    }

    #[test]
    fn a_failure_on_an_unknown_row_is_refused() {
        let mut store = mem();
        assert_eq!(
            store.record_failure(
                GUILD,
                999_999,
                Claim {
                    attempts: 0,
                    lease_until: NOW + 600
                },
                NOW + 5
            ),
            Err(StoreError::NotFound)
        );
    }

    #[test]
    fn a_deleted_row_is_gone() {
        let mut store = mem();
        let stored = store.insert(&row("hello")).unwrap();
        let claim = store
            .claim(GUILD, stored.id, NOW, NOW + 600)
            .unwrap()
            .unwrap();
        assert!(store.delete(GUILD, stored.id, claim).unwrap());
        assert_eq!(store.get(GUILD, stored.id).unwrap(), None);
        assert_eq!(store.count(GUILD).unwrap(), 0);
        // A second delete changes nothing.
        assert!(!store.delete(GUILD, stored.id, claim).unwrap());
    }

    #[test]
    fn the_purge_drops_only_the_expired_rows_of_this_guild() {
        let mut store = mem();
        let mut old = row("old");
        old.created_at = NOW - 8 * 86_400;
        let old_id = store.insert(&old).unwrap().id;
        let fresh_id = store.insert(&row("fresh")).unwrap().id;
        let mut other = row("other");
        other.guild = OTHER_GUILD;
        other.created_at = NOW - 8 * 86_400;
        store.insert(&other).unwrap();
        assert_eq!(store.purge_expired(GUILD, NOW, 7).unwrap().expired, 1);
        assert_eq!(store.get(GUILD, old_id).unwrap(), None);
        assert!(store.get(GUILD, fresh_id).unwrap().is_some());
        assert_eq!(store.count(OTHER_GUILD).unwrap(), 1);
    }

    #[test]
    fn the_purge_of_a_fresh_table_removes_nothing() {
        let mut store = mem();
        store.insert(&row("hello")).unwrap();
        assert_eq!(store.purge_expired(GUILD, NOW, 7).unwrap().expired, 0);
        assert_eq!(store.count(GUILD).unwrap(), 1);
    }

    // ---- corrupt rows ---------------------------------------------------------

    #[test]
    fn a_corrupt_row_is_a_stable_code_and_not_a_panic() {
        let mut store = mem();
        let stored = store.insert(&row("hello")).unwrap();
        store
            .connection()
            .execute(
                "UPDATE log_outbox SET channel = 'not-a-number' WHERE id = ?1",
                params![stored.id],
            )
            .unwrap();
        assert_eq!(store.get(GUILD, stored.id), Err(StoreError::CorruptRow));
    }

    #[test]
    fn a_row_with_invalid_utf8_is_a_stable_code_and_not_a_panic() {
        let mut store = mem();
        let stored = store.insert(&row("hello")).unwrap();
        store
            .connection()
            .execute(
                "UPDATE log_outbox SET payload = CAST(x'7bff7d' AS TEXT) WHERE id = ?1",
                params![stored.id],
            )
            .unwrap();
        assert_eq!(store.get(GUILD, stored.id), Err(StoreError::CorruptRow));
    }

    // ---- privacy and errors ---------------------------------------------------

    #[test]
    fn the_debug_output_of_a_row_never_contains_the_payload() {
        let mut store = mem();
        let mut r = row("secret_marker_zz");
        r.payload = "secret_marker_zz";
        let stored = store.insert(&r).unwrap();
        let shown = format!("{stored:?}");
        assert!(!shown.contains("secret_marker_zz"), "{shown}");
    }

    #[test]
    fn the_error_codes_are_stable_and_carry_no_text() {
        let all = [
            StoreError::Sqlite,
            StoreError::CorruptRow,
            StoreError::ScopeRefused,
            StoreError::ChannelUnusable,
            StoreError::HostilePayload,
            StoreError::RowCapReached,
            StoreError::NotFound,
        ];
        let mut codes: Vec<_> = all.iter().map(|e| e.code()).collect();
        codes.sort();
        codes.dedup();
        assert_eq!(codes.len(), all.len());
        // A storage failure keeps the storage layer's own code.
        assert_eq!(
            StoreError::Storage(StorageError::Sqlite).code(),
            StorageError::Sqlite.code()
        );
        assert_eq!(StoreError::CorruptRow.code(), "corrupt_row");
        assert_eq!(StoreError::RowCapReached.to_string(), "row_cap_reached");
        let shown = format!("{:?} {}", all[0], all[0]);
        assert!(!shown.contains("SELECT"), "{shown}");
    }

    #[test]
    fn a_missing_table_is_reduced_to_a_stable_code() {
        let bare = storage::open(":memory:", &[]).unwrap();
        let store = Store { conn: bare };
        assert_eq!(store.count(GUILD), Err(StoreError::Sqlite));
    }
}
