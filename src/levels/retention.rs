//! XP retention policy and its unwired SQLite side table.

#![allow(dead_code)] // wired by a later card

use crate::settings;
use std::fmt;

pub mod policy {
    const SECONDS_PER_DAY: u64 = 86_400;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum DueState {
        Kept,
        Due,
        ClockAnomaly,
    }
    /// The exact retention boundary is kept; future departures are not eligible.
    pub fn due(left_at: i64, now: i64, days: u64) -> DueState {
        if left_at > now {
            DueState::ClockAnomaly
        } else if now.abs_diff(left_at) > days.saturating_mul(SECONDS_PER_DAY) {
            DueState::Due
        } else {
            DueState::Kept
        }
    }
}

pub use crate::settings::Mode as RetentionMode;
pub const KEY_MODE: &str = "XP_RETENTION_MODE";
pub const KEY_DAYS: &str = "XP_RETENTION_DAYS";
const DEFAULT_DAYS: u64 = 365;
const MIN_DAYS: u64 = 30;
const MAX_DAYS: u64 = 1095;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionSettings {
    mode: RetentionMode,
    days: u64,
}

impl Default for RetentionSettings {
    fn default() -> Self {
        Self {
            mode: RetentionMode::Off,
            days: DEFAULT_DAYS,
        }
    }
}

impl RetentionSettings {
    /// Invalid days return no usable settings. Keep retention off on that path.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let mode = settings::parse_mode(KEY_MODE, lookup(KEY_MODE).as_deref())
            .map_err(|_| ConfigError(KEY_MODE))?;
        let days = match lookup(KEY_DAYS).as_deref() {
            None => DEFAULT_DAYS,
            raw => settings::parse_duration_secs(KEY_DAYS, raw, MIN_DAYS, MAX_DAYS)
                .map_err(|_| ConfigError(KEY_DAYS))?,
        };
        Ok(Self { mode, days })
    }
    pub fn mode(&self) -> RetentionMode {
        self.mode
    }
    pub fn days(&self) -> u64 {
        self.days
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigError(&'static str);

impl ConfigError {
    pub fn key(&self) -> &'static str {
        self.0
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.key())
    }
}

impl std::error::Error for ConfigError {}

#[derive(Debug, Clone, Copy)]
pub enum LeaveKind {
    Voluntary,
    Kicked,
}
#[derive(Debug, Clone, Copy)]
pub enum Event {
    Left { kind: LeaveKind },
    Rejoined,
    Banned,
}
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Effect {
    MarkLeft,
    ClearLeft,
    ForgetAll,
}
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Action {
    Nothing,
    /// The live decision, but authorizes no write.
    Shadow(Effect),
    Apply(Effect),
}

pub fn decide(settings: &RetentionSettings, event: Event, has_xp: bool, is_bot: bool) -> Action {
    let effect = match event {
        Event::Banned => Effect::ForgetAll,
        _ if settings.mode == RetentionMode::Off => return Action::Nothing,
        Event::Rejoined => Effect::ClearLeft,
        Event::Left { .. } if has_xp && !is_bot => Effect::MarkLeft,
        Event::Left { .. } => return Action::Nothing,
    };
    if settings.mode == RetentionMode::Shadow {
        Action::Shadow(effect)
    } else {
        Action::Apply(effect)
    }
}

// ---------------------------------------------------------------------------
// SQLite repository (migration is explicit; this module opens no connection).
// ---------------------------------------------------------------------------

use crate::storage::{self, Migration};
use rusqlite::types::{ToSql, ToSqlOutput, Value, ValueRef};
use rusqlite::{params, Connection, TransactionBehavior};

pub const FEATURE: &str = "levels_retention";
const MAX_BATCH: usize = 500;

const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    sql: "CREATE TABLE main.xp_left (
              guild TEXT NOT NULL,
              user TEXT NOT NULL,
              left_at INTEGER NOT NULL,
              departure_id INTEGER NOT NULL,
              PRIMARY KEY (guild, user));
          CREATE INDEX main.xp_left_sweep ON xp_left (guild, left_at, user);
          CREATE TABLE main.xp_left_sequence (
              slot INTEGER PRIMARY KEY CHECK (slot = 1),
              last_id INTEGER NOT NULL CHECK (last_id >= 0)) STRICT;
          INSERT INTO main.xp_left_sequence (slot, last_id) VALUES (1, 0);",
}];

/// Stable and diagnostic-safe. Never retains an underlying SQLite error.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum RepoError {
    Storage,
    MissingLevels,
    InvalidInput,
    BatchTooLarge,
}
impl RepoError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Storage => "storage",
            Self::MissingLevels => "missing_levels",
            Self::InvalidInput => "invalid_input",
            Self::BatchTooLarge => "batch_too_large",
        }
    }
}
impl fmt::Display for RepoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for RepoError {}

impl From<rusqlite::Error> for RepoError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Storage
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct Forgotten {
    pub xp: bool,
    pub left: bool,
}
#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
pub struct PurgeResult {
    pub purged: usize,
    pub skipped: usize,
    /// Marker removed because an integer `last_award_at` is strictly newer than it.
    pub stale: usize,
    /// XP kept, marker kept: `last_award_at` was present but not an integer.
    pub reported: usize,
}
/// An opaque compare-and-delete key issued only by the sweep. Keep it within the
/// lifetime of a sweep on the originating database (not across a restore).
#[derive(PartialEq, Eq, Clone, Copy)]
pub struct Observed {
    guild: u64,
    user: u64,
    left_at: i64,
    departure_id: i64,
}

impl Observed {
    pub fn guild(&self) -> u64 {
        self.guild
    }
    pub fn user(&self) -> u64 {
        self.user
    }
    pub fn left_at(&self) -> i64 {
        self.left_at
    }
}

impl fmt::Debug for Observed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Observed").finish_non_exhaustive()
    }
}

pub struct CorruptKey {
    pub guild: u64,
    /// Raw bytes preserve even ill-formed SQLite TEXT. Do not log them.
    pub user: Vec<u8>,
    /// Separates identical bytes stored as TEXT and BLOB.
    pub user_is_text: bool,
}

impl fmt::Debug for CorruptKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CorruptKey").finish_non_exhaustive()
    }
}

#[derive(Default)]
pub struct DueBatch {
    pub keys: Vec<Observed>,
    pub corrupt: Vec<CorruptKey>,
    pub clock_anomalies: usize,
}
impl fmt::Debug for DueBatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DueBatch")
            .field("due", &self.keys.len())
            .field("corrupt", &self.corrupt.len())
            .field("clock_anomalies", &self.clock_anomalies)
            .finish()
    }
}

/// Storage `left_at` as SQLite ordered it. Kept so a cursor can continue past
/// a value that is not an integer.
#[derive(Clone, PartialEq, Eq)]
enum Stored {
    Null,
    Integer(i64),
    /// `f64::to_bits`, so the cursor stays `Eq` without collapsing `-0.5` to `0`.
    Real(u64),
    Text(Vec<u8>),
    Blob(Vec<u8>),
}

fn stored_of(value: ValueRef<'_>) -> Stored {
    match value {
        ValueRef::Null => Stored::Null,
        ValueRef::Integer(v) => Stored::Integer(v),
        ValueRef::Real(v) => Stored::Real(v.to_bits()),
        ValueRef::Text(bytes) => Stored::Text(bytes.to_vec()),
        ValueRef::Blob(bytes) => Stored::Blob(bytes.to_vec()),
    }
}

struct SqlStored<'a>(&'a Stored);

impl ToSql for SqlStored<'_> {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(match self.0 {
            Stored::Null => ToSqlOutput::Borrowed(ValueRef::Null),
            Stored::Integer(v) => ToSqlOutput::Owned(Value::Integer(*v)),
            Stored::Real(bits) => ToSqlOutput::Owned(Value::Real(f64::from_bits(*bits))),
            Stored::Text(bytes) => ToSqlOutput::Borrowed(ValueRef::Text(bytes)),
            Stored::Blob(bytes) => ToSqlOutput::Borrowed(ValueRef::Blob(bytes)),
        })
    }
}

/// Last examined `(left_at, user)` sort key for one guild sweep.
/// Formable from a corrupt row's storage `left_at` and user bytes, not only
/// from a parsed observation. Raw key bytes are omitted from `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct SweepCursor {
    guild: u64,
    left: Stored,
    user: Vec<u8>,
    user_is_text: bool,
}

impl SweepCursor {
    /// Build a cursor from an examined row, including one `due` could not parse.
    pub fn from_examined(guild: u64, left_at: i64, user: &[u8], user_is_text: bool) -> Self {
        Self {
            guild,
            left: Stored::Integer(left_at),
            user: user.to_vec(),
            user_is_text,
        }
    }
}

impl fmt::Debug for SweepCursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SweepCursor").finish_non_exhaustive()
    }
}

/// One page of `due_after`. `next` is the last row examined, if any.
pub struct DuePage {
    pub batch: DueBatch,
    pub next: Option<SweepCursor>,
}

pub fn migrate(conn: &mut Connection) -> Result<u32, RepoError> {
    storage::migrate(conn, FEATURE, MIGRATIONS).map_err(|_| RepoError::Storage)
}

fn guild_key(guild: u64) -> Result<String, RepoError> {
    if guild == 0 {
        return Err(RepoError::InvalidInput);
    }
    Ok(guild.to_string())
}

fn member_key(guild: u64, user: u64) -> Result<[String; 2], RepoError> {
    if user == 0 {
        return Err(RepoError::InvalidInput);
    }
    Ok([guild_key(guild)?, user.to_string()])
}

/// Every mark gets a fresh identity, even when it replaces the same Unix second.
/// A failed write rolls back the allocation; a committed identity is never recycled.
pub fn mark_left(conn: &mut Connection, guild: u64, user: u64, now: i64) -> Result<(), RepoError> {
    let [guild, user] = member_key(guild, user)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let departure_id: i64 = tx.query_row(
        "UPDATE main.xp_left_sequence SET last_id = last_id + 1
         WHERE slot = 1 AND last_id < ?1 RETURNING last_id",
        [i64::MAX],
        |row| row.get(0),
    )?;
    let changed = tx.execute(
        "INSERT INTO main.xp_left (guild, user, left_at, departure_id) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (guild, user) DO UPDATE SET
             left_at = excluded.left_at, departure_id = excluded.departure_id",
        params![guild, user, now, departure_id],
    )?;
    if changed != 1 {
        return Err(RepoError::Storage);
    }
    Ok(tx.commit()?)
}

const DELETE_LEFT: &str = "DELETE FROM main.xp_left WHERE guild = ?1 AND user = ?2";
const DELETE_XP: &str = "DELETE FROM main.xp_members WHERE guild = ?1 AND user = ?2";

/// Delete the departure observed before this call.
/// `None` deletes nothing: a rejoin that saw no marker must not remove a later one.
/// `forget_all` stays the unguarded erasure and does not use this token.
pub fn clear_left(
    conn: &Connection,
    guild: u64,
    user: u64,
    departure_id: Option<i64>,
) -> Result<bool, RepoError> {
    let [guild, user] = member_key(guild, user)?;
    let Some(departure_id) = departure_id else {
        return Ok(false);
    };
    Ok(conn.execute(
        "DELETE FROM main.xp_left WHERE guild = ?1 AND user = ?2
         AND departure_id = ?3 AND typeof(departure_id) = 'integer'",
        params![guild, user, departure_id],
    )? != 0)
}

fn require_levels(conn: &Connection) -> Result<(), RepoError> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE type = 'table' AND name = ?1)",
        ["xp_members"],
        |row| row.get(0),
    )?;
    if !exists {
        return Err(RepoError::MissingLevels);
    }
    Ok(())
}

/// Immediate deletion for a ban, independent of an observed departure.
pub fn forget_all(conn: &mut Connection, guild: u64, user: u64) -> Result<Forgotten, RepoError> {
    let [guild, user] = member_key(guild, user)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    require_levels(&tx)?;
    let left = tx.execute(DELETE_LEFT, [&guild, &user])? != 0;
    let xp = tx.execute(DELETE_XP, [&guild, &user])? != 0;
    tx.commit()?;
    Ok(Forgotten { xp, left })
}

pub fn count_left(conn: &Connection, guild: u64) -> Result<usize, RepoError> {
    let count: i64 = conn.query_row(
        "SELECT count(*) FROM main.xp_left WHERE guild = ?1",
        [guild_key(guild)?],
        |row| row.get(0),
    )?;
    usize::try_from(count).map_err(|_| RepoError::Storage)
}

fn canonical_user(bytes: &[u8]) -> Option<u64> {
    let text = std::str::from_utf8(bytes).ok()?;
    let user: u64 = text.parse().ok()?;
    (user != 0 && user.to_string() == text).then_some(user)
}

/// Inspect the oldest bounded slice in the guild, including kept and invalid records.
pub fn due(
    conn: &Connection,
    guild: u64,
    now: i64,
    limit: usize,
    days: u64,
) -> Result<DueBatch, RepoError> {
    Ok(due_after(conn, guild, now, limit, days, None)?.batch)
}

/// Like `due`, continuing strictly after `after` when it is `Some`.
/// The returned cursor is the last row examined in this page, including a
/// corrupt or kept row, or `None` when the page is empty. It keeps the storage
/// type of `left_at` and the user bytes, so a corrupt row can form one.
/// A cursor from another guild is `invalid_input`. Raw key bytes are not logged.
/// The cap stays `limit.min(500)`.
pub fn due_after(
    conn: &Connection,
    guild: u64,
    now: i64,
    limit: usize,
    days: u64,
    after: Option<&SweepCursor>,
) -> Result<DuePage, RepoError> {
    let guild_text = guild_key(guild)?;
    if after.is_some_and(|cursor| cursor.guild != guild) {
        return Err(RepoError::InvalidInput);
    }
    let cap = i64::try_from(limit.min(MAX_BATCH)).map_err(|_| RepoError::Storage)?;
    let (active, left, user_key) = match after {
        None => (0_i64, Stored::Null, Stored::Null),
        Some(cursor) => {
            let user_key = if cursor.user_is_text {
                Stored::Text(cursor.user.clone())
            } else {
                Stored::Blob(cursor.user.clone())
            };
            (1_i64, cursor.left.clone(), user_key)
        }
    };
    let mut stmt = conn.prepare(
        "SELECT user, left_at, departure_id FROM main.xp_left
         WHERE guild = ?1
           AND (?2 = 0 OR left_at > ?3 OR (left_at = ?3 AND user > ?4))
         ORDER BY left_at ASC, user ASC
         LIMIT ?5",
    )?;
    let mut rows = stmt.query(params![
        guild_text,
        active,
        SqlStored(&left),
        SqlStored(&user_key),
        cap
    ])?;
    let mut batch = DueBatch::default();
    let mut next = None;
    while let Some(row) = rows.next()? {
        let (bytes, user_is_text) = match row.get_ref(0)? {
            ValueRef::Text(bytes) => (bytes, true),
            ValueRef::Blob(bytes) => (bytes, false),
            // Non-null TEXT affinity yields TEXT or BLOB; another kind signals schema damage.
            _ => return Err(RepoError::Storage),
        };
        let left_at = row.get_ref(1)?;
        let departure = row.get_ref(2)?;
        next = Some(SweepCursor {
            guild,
            left: stored_of(left_at),
            user: bytes.to_vec(),
            user_is_text,
        });
        match (
            user_is_text.then(|| canonical_user(bytes)).flatten(),
            left_at,
            departure,
        ) {
            (Some(user), ValueRef::Integer(left_at), ValueRef::Integer(departure_id))
                if departure_id > 0 =>
            {
                match policy::due(left_at, now, days) {
                    policy::DueState::Due => batch.keys.push(Observed {
                        guild,
                        user,
                        left_at,
                        departure_id,
                    }),
                    policy::DueState::ClockAnomaly => batch.clock_anomalies += 1,
                    policy::DueState::Kept => {}
                }
            }
            _ => batch.corrupt.push(CorruptKey {
                guild,
                user: bytes.to_vec(),
                user_is_text,
            }),
        }
    }
    Ok(DuePage { batch, next })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum XpAward {
    /// Missing, NULL, or an integer at or before the departure.
    Delete,
    /// Integer strictly after the departure.
    Newer,
    /// Present, but not an integer timestamp.
    Report,
}

fn xp_award(
    conn: &Connection,
    guild: &str,
    user: &str,
    left_at: i64,
) -> Result<XpAward, RepoError> {
    let mut stmt =
        conn.prepare("SELECT last_award_at FROM main.xp_members WHERE guild = ?1 AND user = ?2")?;
    let mut rows = stmt.query(params![guild, user])?;
    let Some(row) = rows.next()? else {
        return Ok(XpAward::Delete);
    };
    Ok(match row.get_ref(0)? {
        ValueRef::Null => XpAward::Delete,
        ValueRef::Integer(at) if at <= left_at => XpAward::Delete,
        ValueRef::Integer(_) => XpAward::Newer,
        _ => XpAward::Report,
    })
}

fn marker_matches(
    conn: &Connection,
    guild: &str,
    user: &str,
    key: &Observed,
) -> Result<bool, RepoError> {
    let matched: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM main.xp_left WHERE guild = ?1 AND user = ?2
         AND left_at = ?3 AND departure_id = ?4
         AND typeof(left_at) = 'integer' AND typeof(departure_id) = 'integer')",
        params![guild, user, key.left_at, key.departure_id],
        |row| row.get(0),
    )?;
    Ok(matched)
}

/// Delete XP only after the marker comparison wins inside this transaction.
/// An integer `last_award_at` strictly after `left_at` keeps the XP, drops the
/// marker, and counts `stale` (the member is active again; keeping the marker
/// would re-examine it forever). Equality still deletes: one second cannot
/// order the two events, and dropping it is a privacy choice. NULL or a missing
/// row deletes. A non-integer `last_award_at` keeps both and counts `reported`.
pub fn purge(conn: &mut Connection, keys: &[Observed]) -> Result<PurgeResult, RepoError> {
    if keys.len() > MAX_BATCH {
        return Err(RepoError::BatchTooLarge);
    }
    let mut result = PurgeResult::default();
    if keys.is_empty() {
        return Ok(result);
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    require_levels(&tx)?;
    for key in keys {
        let guild = key.guild.to_string();
        let user = key.user.to_string();
        match xp_award(&tx, &guild, &user, key.left_at)? {
            XpAward::Report => {
                if marker_matches(&tx, &guild, &user, key)? {
                    result.reported += 1;
                } else {
                    result.skipped += 1;
                }
            }
            disposition => {
                let changed = tx.execute(
                    "DELETE FROM main.xp_left WHERE guild = ?1 AND user = ?2
                     AND left_at = ?3 AND departure_id = ?4
                     AND typeof(left_at) = 'integer' AND typeof(departure_id) = 'integer'",
                    params![guild, user, key.left_at, key.departure_id],
                )?;
                if changed == 0 {
                    result.skipped += 1;
                } else if disposition == XpAward::Newer {
                    result.stale += 1;
                } else {
                    tx.execute(DELETE_XP, [&guild, &user])?;
                    result.purged += 1;
                }
            }
        }
    }
    tx.commit()?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{params, Connection, OptionalExtension};
    use std::collections::BTreeMap;

    fn config(mode: Option<&str>, days: Option<&str>) -> Result<RetentionSettings, ConfigError> {
        RetentionSettings::from_lookup(|key| match key {
            "XP_RETENTION_MODE" => mode.map(str::to_owned),
            "XP_RETENTION_DAYS" => days.map(str::to_owned),
            _ => None,
        })
    }

    #[test]
    fn settings_are_bounded_and_fail_closed() {
        assert_eq!(RetentionSettings::default().mode(), RetentionMode::Off);
        assert_eq!(RetentionSettings::default().days(), 365);
        for (raw, mode) in [
            (None, RetentionMode::Off),
            (Some("off"), RetentionMode::Off),
            (Some(" SHADOW "), RetentionMode::Shadow),
            (Some("live"), RetentionMode::Live),
            (Some(""), RetentionMode::Off),
            (Some("unknown"), RetentionMode::Off),
            (Some("?".repeat(10_000).as_str()), RetentionMode::Off),
        ] {
            let settings = config(raw, None).unwrap();
            assert_eq!(settings.mode(), mode);
            assert_eq!(settings.days(), 365);
        }
        for (raw, days) in [("30", 30), ("1095", 1095)] {
            assert_eq!(config(Some("live"), Some(raw)).unwrap().days(), days);
        }
        for raw in [
            "29",
            "1096",
            "SETTINGS_SENTINEL",
            "",
            "+30",
            &"9".repeat(10_000),
        ] {
            let err = config(Some("live"), Some(raw)).unwrap_err();
            assert_eq!(err.key(), "XP_RETENTION_DAYS");
            assert_eq!(err.to_string(), "XP_RETENTION_DAYS");
            assert!(!format!("{err:?}").contains("SETTINGS_SENTINEL"));
        }
    }

    #[test]
    fn decisions_match_every_mode_and_event() {
        use Action::{Apply, Nothing, Shadow};
        use Effect::{ClearLeft, ForgetAll, MarkLeft};
        // Within a row: no XP/human, no XP/bot, XP/human, XP/bot.
        let cases = [
            (
                Event::Left {
                    kind: LeaveKind::Voluntary,
                },
                [Nothing; 4],
                [Nothing, Nothing, Shadow(MarkLeft), Nothing],
                [Nothing, Nothing, Apply(MarkLeft), Nothing],
            ),
            (
                Event::Left {
                    kind: LeaveKind::Kicked,
                },
                [Nothing; 4],
                [Nothing, Nothing, Shadow(MarkLeft), Nothing],
                [Nothing, Nothing, Apply(MarkLeft), Nothing],
            ),
            (
                Event::Rejoined,
                [Nothing; 4],
                [Shadow(ClearLeft); 4],
                [Apply(ClearLeft); 4],
            ),
            (
                Event::Banned,
                [Apply(ForgetAll); 4],
                [Shadow(ForgetAll); 4],
                [Apply(ForgetAll); 4],
            ),
        ];
        for (event, off, shadow, live) in cases {
            for (mode, expected) in [("off", off), ("shadow", shadow), ("live", live)] {
                let settings = config(Some(mode), None).unwrap();
                for ((xp, bot), expected) in
                    [(false, false), (false, true), (true, false), (true, true)]
                        .into_iter()
                        .zip(expected)
                {
                    assert_eq!(
                        decide(&settings, event, xp, bot),
                        expected,
                        "{mode} {event:?} {xp} {bot}"
                    );
                }
            }
        }
    }

    #[test]
    fn policy_has_strict_seconds_and_handles_extreme_clocks() {
        use policy::DueState::{ClockAnomaly, Due, Kept};
        for (left_at, now, days, expected) in [
            (0, 31_535_999, 365, Kept),
            (0, 31_536_000, 365, Kept),
            (0, 31_536_001, 365, Due),
            (0, 31_622_400, 365, Due),
            (0, 2_592_000, 30, Kept),
            (0, 2_592_001, 30, Due),
            (0, 94_608_000, 1095, Kept),
            (0, 94_608_001, 1095, Due),
            (1, 0, 365, ClockAnomaly),
            (0, 0, 0, Kept),
            (0, 1, 0, Due),
            (i64::MAX, i64::MIN, 365, ClockAnomaly),
            (i64::MIN, i64::MAX, 365, Due),
            (i64::MIN, i64::MAX, u64::MAX, Kept),
            (i64::MIN, i64::MAX, u64::MAX / 86_400, Due),
        ] {
            assert_eq!(policy::due(left_at, now, days), expected);
        }
    }

    const YEAR: i64 = 31_536_000;
    const XP_SCHEMA: &str = "CREATE TABLE xp_members (
        guild TEXT NOT NULL, user TEXT NOT NULL, xp INTEGER NOT NULL,
        level INTEGER NOT NULL, last_award_at INTEGER, PRIMARY KEY (guild, user));";

    fn db() -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(XP_SCHEMA).unwrap();
        assert_eq!(migrate(&mut conn).unwrap(), 1);
        conn
    }

    fn seed_xp(conn: &Connection, guild: u64, user: u64) {
        conn.execute(
            "INSERT OR IGNORE INTO xp_members VALUES (?1, ?2, 717171717, 4, 88)",
            params![guild.to_string(), user.to_string()],
        )
        .unwrap();
    }

    fn xp(conn: &Connection, guild: u64, user: u64) -> Option<(i64, i64, i64)> {
        conn.query_row(
            "SELECT xp, level, last_award_at FROM xp_members WHERE guild=?1 AND user=?2",
            params![guild.to_string(), user.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .unwrap()
    }

    #[test]
    fn rejoin_clears_only_departure_and_preserves_xp() {
        let mut conn = db();
        seed_xp(&conn, 1, 2);
        mark_left(&mut conn, 1, 2, 0).unwrap();
        let observed = due(&conn, 1, YEAR + 1, 500, 365).unwrap().keys;
        assert_eq!(observed.len(), 1);
        assert!(clear_left(&conn, 1, 2, Some(observed[0].departure_id)).unwrap());
        assert!(!clear_left(&conn, 1, 2, Some(observed[0].departure_id)).unwrap());
        assert_eq!(
            purge(&mut conn, &observed).unwrap(),
            PurgeResult {
                purged: 0,
                skipped: 1,
                stale: 0,
                reported: 0
            }
        );
        assert_eq!(xp(&conn, 1, 2), Some((717171717, 4, 88)));
        assert_eq!(count_left(&conn, 1).unwrap(), 0);
    }

    #[test]
    fn stale_observation_cannot_remove_a_repeated_departure_at_the_same_second() {
        let mut conn = db();
        seed_xp(&conn, 1, 2);
        for clear in [true, false] {
            mark_left(&mut conn, 1, 2, 10).unwrap();
            let observed = due(&conn, 1, YEAR + 11, 1, 365).unwrap().keys;
            assert_eq!(observed.len(), 1);
            if clear {
                assert!(clear_left(&conn, 1, 2, Some(observed[0].departure_id)).unwrap());
            }
            mark_left(&mut conn, 1, 2, 10).unwrap();
            assert_eq!(
                purge(&mut conn, &observed).unwrap(),
                PurgeResult {
                    purged: 0,
                    skipped: 1,
                    stale: 0,
                    reported: 0
                }
            );
            assert_eq!(xp(&conn, 1, 2), Some((717171717, 4, 88)));
            assert_eq!(count_left(&conn, 1).unwrap(), 1);
        }
        let observed = due(&conn, 1, YEAR + 11, 1, 365).unwrap().keys;
        mark_left(&mut conn, 1, 2, 11).unwrap();
        assert!(due(&conn, 1, YEAR + 11, 1, 365).unwrap().keys.is_empty());
        assert_eq!(purge(&mut conn, &observed).unwrap().skipped, 1);
        assert_eq!(
            due(&conn, 1, YEAR + 12, 1, 365).unwrap().keys[0].left_at(),
            11
        );
    }

    #[test]
    fn changed_or_invalid_marker_is_never_erased_by_an_old_observation() {
        let mut conn = db();
        seed_xp(&conn, 1, 2);
        for (sql, is_corrupt) in [
            ("UPDATE xp_left SET left_at = 12", false),
            ("UPDATE xp_left SET left_at = 'CORRUPT_SENTINEL'", true),
            ("UPDATE xp_left SET departure_id = 0", true),
            ("UPDATE xp_left SET departure_id = x'ff'", true),
        ] {
            mark_left(&mut conn, 1, 2, 10).unwrap();
            let observed = due(&conn, 1, YEAR + 11, 1, 365).unwrap().keys;
            conn.execute_batch(sql).unwrap();
            assert_eq!(
                purge(&mut conn, &observed).unwrap(),
                PurgeResult {
                    purged: 0,
                    skipped: 1,
                    stale: 0,
                    reported: 0
                }
            );
            let batch = due(&conn, 1, YEAR + 11, 1, 365).unwrap();
            assert!(batch.keys.is_empty());
            assert_eq!(batch.corrupt.len(), usize::from(is_corrupt));
            assert_eq!(xp(&conn, 1, 2), Some((717171717, 4, 88)));
            assert_eq!(count_left(&conn, 1).unwrap(), 1);
        }
    }

    #[test]
    fn compare_delete_requires_integer_storage_even_for_numerically_equal_values() {
        let mut conn = db();
        seed_xp(&conn, 1, 2);
        mark_left(&mut conn, 1, 2, 0).unwrap();
        let keys = due(&conn, 1, YEAR + 1, 1, 365).unwrap().keys;
        // The ordinary INTEGER affinity normalizes equal reals. Simulate schema drift so
        // that numerically equal but invalid types actually reach the purge predicate.
        conn.execute_batch(
            "ALTER TABLE xp_left RENAME TO original_left;
            CREATE TABLE xp_left (guild TEXT, user TEXT, left_at, departure_id,
                                  PRIMARY KEY (guild, user));
            INSERT INTO xp_left SELECT * FROM original_left;",
        )
        .unwrap();
        for sql in [
            "UPDATE xp_left SET left_at = CAST(left_at AS REAL)",
            "UPDATE xp_left SET left_at = CAST(left_at AS INTEGER),
             departure_id = CAST(departure_id AS REAL)",
        ] {
            conn.execute_batch(sql).unwrap();
            assert_eq!(
                purge(&mut conn, &keys).unwrap(),
                PurgeResult {
                    purged: 0,
                    skipped: 1,
                    stale: 0,
                    reported: 0
                }
            );
            assert_eq!(xp(&conn, 1, 2), Some((717171717, 4, 88)));
            assert_eq!(count_left(&conn, 1).unwrap(), 1);
        }
    }

    #[test]
    fn compare_delete_cannot_match_the_same_observation_under_another_key() {
        let mut conn = db();
        seed_xp(&conn, 1, 2);
        mark_left(&mut conn, 1, 2, 0).unwrap();
        let keys = due(&conn, 1, YEAR + 1, 1, 365).unwrap().keys;
        // Simulate out-of-band damage: the observed tuple now belongs to another key.
        for sql in [
            "UPDATE xp_left SET guild = '4'",
            "UPDATE xp_left SET guild = '1', user = '3'",
        ] {
            conn.execute_batch(sql).unwrap();
            assert_eq!(
                purge(&mut conn, &keys).unwrap(),
                PurgeResult {
                    purged: 0,
                    skipped: 1,
                    stale: 0,
                    reported: 0
                }
            );
            assert_eq!(xp(&conn, 1, 2), Some((717171717, 4, 88)));
        }
    }

    #[test]
    fn purge_uses_exact_boundary_and_isolates_guild_and_user() {
        let mut conn = db();
        let guild = u64::MAX;
        let user = u64::MAX - 1;
        for (g, u) in [(guild, user), (7, user), (guild, 8), (guild, 9)] {
            seed_xp(&conn, g, u);
        }
        for (g, u, at) in [(guild, user, 0), (7, user, 0), (guild, 8, 1)] {
            mark_left(&mut conn, g, u, at).unwrap();
        }
        assert!(due(&conn, guild, YEAR, 500, 365).unwrap().keys.is_empty());
        let batch = due(&conn, guild, YEAR + 1, 500, 365).unwrap();
        assert_eq!(batch.keys.len(), 1);
        assert_eq!(
            (
                batch.keys[0].guild(),
                batch.keys[0].user(),
                batch.keys[0].left_at()
            ),
            (guild, user, 0)
        );
        let key = batch.keys[0];
        // The seeded award time is 88, after this departure at 0. This test is
        // the delete path, so the award must not be newer than left_at.
        conn.execute(
            "UPDATE xp_members SET last_award_at = 0 WHERE guild = ?1 AND user = ?2",
            params![guild.to_string(), user.to_string()],
        )
        .unwrap();
        assert_eq!(
            purge(&mut conn, &[key, key]).unwrap(),
            PurgeResult {
                purged: 1,
                skipped: 1,
                stale: 0,
                reported: 0
            }
        );
        assert_eq!(xp(&conn, guild, user), None);
        for (g, u) in [(7, user), (guild, 8), (guild, 9)] {
            assert_eq!(xp(&conn, g, u), Some((717171717, 4, 88)));
        }
        assert_eq!(count_left(&conn, guild).unwrap(), 1);
        assert_eq!(count_left(&conn, 7).unwrap(), 1);
    }

    #[test]
    fn adjacent_unsigned_guilds_remain_distinct_for_the_same_user() {
        let mut conn = db();
        // Integer affinity rounds both of these into the same SQLite REAL value.
        let (first, second) = (u64::MAX - 1, u64::MAX);
        mark_left(&mut conn, first, 2, 0).unwrap();
        mark_left(&mut conn, second, 2, 1).unwrap();
        let first_keys = due(&conn, first, YEAR + 1, 1, 365).unwrap().keys;
        assert_eq!(first_keys.len(), 1);
        assert!(due(&conn, second, YEAR + 1, 1, 365)
            .unwrap()
            .keys
            .is_empty());
        assert_eq!(purge(&mut conn, &first_keys).unwrap().purged, 1);
        assert_eq!(count_left(&conn, first).unwrap(), 0);
        assert_eq!(count_left(&conn, second).unwrap(), 1);
    }

    #[test]
    fn sweep_uses_configured_days() {
        let mut conn = db();
        mark_left(&mut conn, 1, 2, 0).unwrap();
        let days = config(Some("live"), Some("30")).unwrap().days();
        assert!(due(&conn, 1, 2_592_000, 1, days).unwrap().keys.is_empty());
        assert_eq!(due(&conn, 1, 2_592_001, 1, days).unwrap().keys.len(), 1);
    }

    #[test]
    fn ban_deletes_both_in_off_mode_and_reports_what_existed() {
        let mut conn = db();
        seed_xp(&conn, 1, 2);
        seed_xp(&conn, 1, 3);
        seed_xp(&conn, 4, 2);
        mark_left(&mut conn, 1, 2, 0).unwrap();
        mark_left(&mut conn, 1, 5, 0).unwrap();
        mark_left(&mut conn, 4, 2, 0).unwrap();
        assert_eq!(
            decide(&RetentionSettings::default(), Event::Banned, false, true),
            Action::Apply(Effect::ForgetAll)
        );
        for (user, expected) in [
            (
                2,
                Forgotten {
                    xp: true,
                    left: true,
                },
            ),
            (
                2,
                Forgotten {
                    xp: false,
                    left: false,
                },
            ),
            (
                3,
                Forgotten {
                    xp: true,
                    left: false,
                },
            ),
            (
                5,
                Forgotten {
                    xp: false,
                    left: true,
                },
            ),
        ] {
            assert_eq!(forget_all(&mut conn, 1, user).unwrap(), expected);
            assert_eq!(xp(&conn, 1, user), None);
        }
        assert_eq!(count_left(&conn, 1).unwrap(), 0);
        assert_eq!(count_left(&conn, 4).unwrap(), 1);
        assert_eq!(xp(&conn, 4, 2), Some((717171717, 4, 88)));
    }

    #[test]
    fn failures_roll_back_the_whole_purge_and_ban() {
        let mut conn = db();
        for user in [2, 3] {
            seed_xp(&conn, 1, user);
            mark_left(&mut conn, 1, user, user as i64).unwrap();
        }
        conn.execute_batch(
            "CREATE TRIGGER fail_xp BEFORE DELETE ON xp_members
            WHEN OLD.user = '3' BEGIN SELECT RAISE(ABORT, 'PRIVATE_FAILURE_SENTINEL'); END;",
        )
        .unwrap();
        // Departures are at 2 and 3. The seeded award time 88 is newer, which
        // keeps the XP. Move it to the departure so the delete still runs and
        // the trigger can abort the transaction.
        conn.execute("UPDATE xp_members SET last_award_at = 0", [])
            .unwrap();
        let keys = due(&conn, 1, YEAR + 4, 500, 365).unwrap().keys;
        assert_eq!(keys.len(), 2);
        let err = purge(&mut conn, &keys).unwrap_err();
        assert_eq!(err, RepoError::Storage);
        assert!(!format!("{err:?} {err}").contains("PRIVATE_FAILURE_SENTINEL"));
        assert_eq!(forget_all(&mut conn, 1, 3), Err(RepoError::Storage));
        for user in [2, 3] {
            assert_eq!(xp(&conn, 1, user), Some((717171717, 4, 0)));
        }
        assert_eq!(due(&conn, 1, YEAR + 4, 500, 365).unwrap().keys, keys);
    }

    #[test]
    fn absent_levels_table_refuses_both_deletion_operations() {
        let mut conn = Connection::open_in_memory().unwrap();
        assert_eq!(
            purge(&mut conn, &[]).unwrap(),
            PurgeResult {
                purged: 0,
                skipped: 0,
                stale: 0,
                reported: 0
            }
        );
        migrate(&mut conn).unwrap();
        mark_left(&mut conn, 1, 2, 0).unwrap();
        let keys = due(&conn, 1, YEAR + 1, 1, 365).unwrap().keys;
        conn.execute_batch(
            "CREATE TEMP TABLE xp_members (guild TEXT, user TEXT);
            CREATE TABLE decoy (guild TEXT, user TEXT);",
        )
        .unwrap();
        assert_eq!(forget_all(&mut conn, 1, 2), Err(RepoError::MissingLevels));
        assert_eq!(purge(&mut conn, &keys), Err(RepoError::MissingLevels));
        assert_eq!(count_left(&conn, 1).unwrap(), 1);
        conn.execute_batch("CREATE VIEW main.xp_members AS SELECT * FROM decoy")
            .unwrap();
        assert_eq!(forget_all(&mut conn, 1, 2), Err(RepoError::MissingLevels));
    }

    #[test]
    fn corrupt_rows_are_listed_by_key_and_anomalies_are_separate() {
        let mut conn = db();
        mark_left(&mut conn, 1, 8, -1).unwrap();
        mark_left(&mut conn, 1, 9, YEAR + 1).unwrap();
        conn.execute_batch(
            "INSERT INTO xp_left (guild,user,left_at,departure_id) VALUES
            ('1','0',-2,100), ('1','03',-3,101), ('1',CAST(x'ff' AS TEXT),-4,102),
            ('1','77','PRIVATE_ROW_SENTINEL',103), ('1','88',-5,0), ('1',x'31',-6,104),
            ('1','18446744073709551616',-7,105), ('1','+6',-8,106), ('1','89',-9,1.25);",
        )
        .unwrap();
        let batch = due(&conn, 1, YEAR, 500, 365).unwrap();
        assert_eq!(batch.clock_anomalies, 1);
        assert_eq!(batch.keys.len(), 1);
        assert_eq!(batch.keys[0].user(), 8);
        assert_eq!(
            batch
                .corrupt
                .iter()
                .map(|key| (key.guild, key.user.as_slice()))
                .collect::<Vec<_>>(),
            vec![
                (1, b"89".as_slice()),
                (1, b"+6"),
                (1, b"18446744073709551616"),
                (1, b"1"),
                (1, b"88"),
                (1, b"\xff"),
                (1, b"03"),
                (1, b"0"),
                (1, b"77")
            ]
        );
        assert_eq!(
            purge(&mut conn, &batch.keys).unwrap(),
            PurgeResult {
                purged: 1,
                skipped: 0,
                stale: 0,
                reported: 0
            }
        );
        assert_eq!(count_left(&conn, 1).unwrap(), 10);
    }

    #[test]
    fn sweep_is_oldest_first_with_deterministic_ties_and_caps() {
        let mut conn = db();
        // Insert backwards; tied users are ordered by their stored text, not insertion order.
        for user in (1..=501).rev() {
            mark_left(&mut conn, 1, user, -(user as i64)).unwrap();
        }
        mark_left(&mut conn, 1, 900, -501).unwrap();
        mark_left(&mut conn, 2, 999, -600).unwrap();
        for (asked, expected) in [
            (0, 0),
            (499, 499),
            (500, 500),
            (501, 500),
            (usize::MAX, 500),
        ] {
            let batch = due(&conn, 1, YEAR, asked, 365).unwrap();
            assert_eq!(batch.keys.len(), expected);
            if expected > 0 {
                assert_eq!(
                    (
                        batch.keys[0].user(),
                        batch.keys[1].user(),
                        batch.keys[2].user()
                    ),
                    (501, 900, 500)
                );
            }
        }
        let keys = due(&conn, 1, YEAR, 500, 365).unwrap().keys;
        let mut too_many = keys.clone();
        too_many.push(keys[0]);
        assert_eq!(purge(&mut conn, &too_many), Err(RepoError::BatchTooLarge));
        assert_eq!(count_left(&conn, 1).unwrap(), 502);
        assert_eq!(
            purge(&mut conn, &keys[..499]).unwrap(),
            PurgeResult {
                purged: 499,
                skipped: 0,
                stale: 0,
                reported: 0
            }
        );
        assert_eq!(count_left(&conn, 1).unwrap(), 3);
        assert_eq!(
            purge(&mut conn, &keys).unwrap(),
            PurgeResult {
                purged: 1,
                skipped: 499,
                stale: 0,
                reported: 0
            }
        );
        assert_eq!(count_left(&conn, 1).unwrap(), 2);
        assert_eq!(count_left(&conn, 2).unwrap(), 1);
    }

    #[test]
    fn migration_is_independent_and_idempotent_and_allocator_fails_closed() {
        let mut conn = Connection::open_in_memory().unwrap();
        assert_eq!(FEATURE, "levels_retention");
        assert_eq!(migrate(&mut conn).unwrap(), 1);
        let mut index = conn
            .prepare("SELECT name FROM pragma_index_info('xp_left_sweep') ORDER BY seqno")
            .unwrap();
        let columns = index
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(columns, ["guild", "left_at", "user"]);
        drop(index);
        mark_left(&mut conn, 1, 2, 0).unwrap();
        let keys = due(&conn, 1, YEAR + 1, 1, 365).unwrap().keys;
        assert_eq!(migrate(&mut conn).unwrap(), 1);
        assert_eq!(due(&conn, 1, YEAR + 1, 1, 365).unwrap().keys, keys);
        conn.execute_batch("UPDATE xp_left_sequence SET last_id = 9223372036854775807")
            .unwrap();
        assert_eq!(mark_left(&mut conn, 1, 2, 99), Err(RepoError::Storage));
        assert_eq!(due(&conn, 1, YEAR + 1, 1, 365).unwrap().keys, keys);
    }

    #[test]
    fn migration_enforces_key_and_sequence_constraints() {
        let mut conn = db();
        for sql in [
            "INSERT INTO xp_left VALUES (NULL, '2', 0, 1)",
            "INSERT INTO xp_left VALUES ('1', NULL, 0, 1)",
            "INSERT INTO xp_left VALUES ('1', '2', NULL, 1)",
            "INSERT INTO xp_left VALUES ('1', '2', 0, NULL)",
            "INSERT INTO xp_left_sequence VALUES (2, 0)",
            "INSERT INTO xp_left_sequence VALUES (1, 0)",
            "UPDATE xp_left_sequence SET last_id = -1",
            "UPDATE xp_left_sequence SET last_id = NULL",
            "UPDATE xp_left_sequence SET last_id = 1.5",
        ] {
            assert!(conn.execute_batch(sql).is_err(), "constraint bypass: {sql}");
        }
        conn.execute_batch("INSERT INTO xp_left VALUES ('1', '2', 0, 99)")
            .unwrap();
        assert!(conn
            .execute_batch("INSERT INTO xp_left VALUES ('1', '2', 1, 100)")
            .is_err());
        conn.execute_batch(
            "UPDATE schema_versions SET version = 2 WHERE feature = 'levels_retention'",
        )
        .unwrap();
        assert_eq!(migrate(&mut conn), Err(RepoError::Storage));
    }

    #[test]
    fn mark_does_not_allocate_from_a_damaged_wrong_slot() {
        let mut conn = db();
        mark_left(&mut conn, 1, 2, 0).unwrap();
        let keys = due(&conn, 1, YEAR + 1, 1, 365).unwrap().keys;
        conn.execute_batch(
            "ALTER TABLE xp_left_sequence RENAME TO original_sequence;
             CREATE TABLE xp_left_sequence (slot INTEGER PRIMARY KEY, last_id INTEGER);
             INSERT INTO xp_left_sequence VALUES (2, 0);",
        )
        .unwrap();
        assert_eq!(mark_left(&mut conn, 1, 2, 1), Err(RepoError::Storage));
        assert_eq!(due(&conn, 1, YEAR + 1, 1, 365).unwrap().keys, keys);
    }

    #[test]
    fn mark_rolls_back_the_identity_allocation_when_the_departure_write_fails() {
        let mut conn = db();
        conn.execute_batch(
            "CREATE TRIGGER fail_mark BEFORE INSERT ON xp_left
            BEGIN SELECT RAISE(ABORT, 'PRIVATE_FAILURE_SENTINEL'); END;",
        )
        .unwrap();
        assert_eq!(mark_left(&mut conn, 1, 2, 0), Err(RepoError::Storage));
        let counter = conn
            .query_row("SELECT last_id FROM xp_left_sequence", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        assert_eq!(counter, 0);
        assert_eq!(count_left(&conn, 1).unwrap(), 0);
        conn.execute_batch(
            "DROP TRIGGER fail_mark;
            CREATE TRIGGER ignore_mark BEFORE INSERT ON xp_left
            BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
        assert_eq!(mark_left(&mut conn, 1, 2, 0), Err(RepoError::Storage));
        let counter = conn
            .query_row("SELECT last_id FROM xp_left_sequence", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        assert_eq!(counter, 0);
        assert_eq!(count_left(&conn, 1).unwrap(), 0);
    }

    #[test]
    fn invalid_ids_and_error_codes_are_stable() {
        fn expected(error: RepoError) -> &'static str {
            match error {
                RepoError::Storage => "storage",
                RepoError::MissingLevels => "missing_levels",
                RepoError::InvalidInput => "invalid_input",
                RepoError::BatchTooLarge => "batch_too_large",
            }
        }
        for err in [
            RepoError::Storage,
            RepoError::MissingLevels,
            RepoError::InvalidInput,
            RepoError::BatchTooLarge,
        ] {
            assert_eq!(err.code(), expected(err));
            assert_eq!(err.to_string(), expected(err));
        }
        let mut conn = db();
        for (g, u) in [(0, 1), (1, 0)] {
            assert_eq!(mark_left(&mut conn, g, u, 0), Err(RepoError::InvalidInput));
            assert_eq!(
                clear_left(&conn, g, u, Some(1)),
                Err(RepoError::InvalidInput)
            );
            assert_eq!(forget_all(&mut conn, g, u), Err(RepoError::InvalidInput));
        }
        assert_eq!(
            due(&conn, 0, YEAR, 1, 365).unwrap_err(),
            RepoError::InvalidInput
        );
        assert_eq!(count_left(&conn, 0), Err(RepoError::InvalidInput));
        assert_eq!(count_left(&conn, 1).unwrap(), 0);
    }

    #[test]
    fn diagnostics_redact_departure_and_corrupt_key_bytes() {
        let mut conn = db();
        let guild = 123456789;
        mark_left(&mut conn, guild, 987654321, 111222333).unwrap();
        conn.execute_batch(
            "INSERT INTO xp_left (guild,user,left_at,departure_id)
            VALUES ('123456789','CORRUPT_USER_SENTINEL',0,2)",
        )
        .unwrap();
        let batch = due(&conn, guild, 200_000_000, 500, 365).unwrap();
        for output in [
            format!("{batch:?}"),
            format!("{:?}", batch.keys[0]),
            format!("{:?}", batch.corrupt[0]),
        ] {
            for private in [
                "123456789",
                "987654321",
                "111222333",
                "CORRUPT_USER_SENTINEL",
                "67, 79, 82",
            ] {
                assert!(!output.contains(private), "private diagnostic: {output}");
            }
        }
    }

    #[test]
    fn seeded_sweep_matches_twenty_thousand_model_operations() {
        let mut conn = db();
        let mut rng = 0x42c0_ffee_8119_8213_u64;
        let mut rand = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        let mut left = BTreeMap::new();
        let mut balances = BTreeMap::new();
        let mut pending = Vec::new();
        for _serial in 1..=20_000 {
            let guild = rand() % 3 + 1;
            let user = rand() % 13 + (u64::MAX - 16);
            let who = (guild, user);
            let at = (rand() % 5) as i64;
            match rand() % 7 {
                0 => {
                    seed_xp(&conn, guild, user);
                    balances.insert(who, (717171717, 4, 88));
                }
                1 | 2 => {
                    mark_left(&mut conn, guild, user, at).unwrap();
                    let departure_id: i64 = conn
                        .query_row(
                            "SELECT departure_id FROM xp_left WHERE guild = ?1 AND user = ?2",
                            params![guild.to_string(), user.to_string()],
                            |row| row.get(0),
                        )
                        .unwrap();
                    left.insert(who, (at, departure_id));
                }
                3 => assert_eq!(
                    clear_left(&conn, guild, user, left.get(&who).map(|(_, id)| *id)).unwrap(),
                    left.remove(&who).is_some()
                ),
                4 => assert_eq!(
                    forget_all(&mut conn, guild, user).unwrap(),
                    Forgotten {
                        xp: balances.remove(&who).is_some(),
                        left: left.remove(&who).is_some()
                    }
                ),
                5 => {
                    let now = if rand() & 1 == 0 { YEAR + at } else { at };
                    let limit = (rand() % 9) as usize;
                    let mut expected = left
                        .iter()
                        .filter(|((g, _), _)| *g == guild)
                        .map(|((_, u), (at, version))| (*at, *u, *version))
                        .collect::<Vec<_>>();
                    expected.sort_unstable(); // All ids in this fixture have the same text width.
                    expected.truncate(limit);
                    let batch = due(&conn, guild, now, limit, 365).unwrap();
                    assert_eq!(
                        batch.clock_anomalies,
                        expected.iter().filter(|&&(at, _, _)| at > now).count()
                    );
                    assert!(batch.corrupt.is_empty());
                    expected.retain(|&(at, _, _)| i128::from(now) - i128::from(at) > 31_536_000);
                    assert_eq!(batch.keys.len(), expected.len());
                    for (key, (at, user, version)) in batch.keys.into_iter().zip(expected) {
                        assert_eq!((key.guild(), key.user(), key.left_at()), (guild, user, at));
                        pending.push((key, (at, version)));
                    }
                }
                _ => {
                    let mut purged = 0;
                    let mut stale = 0;
                    let keys = pending
                        .iter()
                        .map(|&(key, observed)| {
                            let who = (key.guild(), key.user());
                            if left.get(&who) == Some(&observed) {
                                let (left_at, _) = observed;
                                left.remove(&who);
                                if let Some((_, _, award_at)) = balances.get(&who).copied() {
                                    if award_at > left_at {
                                        stale += 1;
                                    } else {
                                        balances.remove(&who);
                                        purged += 1;
                                    }
                                } else {
                                    purged += 1;
                                }
                            }
                            key
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(
                        purge(&mut conn, &keys).unwrap(),
                        PurgeResult {
                            purged,
                            skipped: keys.len() - purged - stale,
                            stale,
                            reported: 0
                        }
                    );
                    pending.clear();
                }
            }
            for (g, u) in [(guild, user), (guild % 3 + 1, user)] {
                assert_eq!(xp(&conn, g, u), balances.get(&(g, u)).copied());
                assert_eq!(
                    count_left(&conn, g).unwrap(),
                    left.keys().filter(|(other, _)| *other == g).count()
                );
            }
        }
    }

    fn departure_of(conn: &Connection, guild: u64, user: u64) -> i64 {
        conn.query_row(
            "SELECT departure_id FROM xp_left WHERE guild = ?1 AND user = ?2",
            params![guild.to_string(), user.to_string()],
            |row| row.get(0),
        )
        .unwrap()
    }

    fn set_award(conn: &Connection, guild: u64, user: u64, at: Option<i64>) {
        conn.execute(
            "UPDATE xp_members SET last_award_at = ?1 WHERE guild = ?2 AND user = ?3",
            params![at, guild.to_string(), user.to_string()],
        )
        .unwrap();
    }

    #[test]
    fn d3_purge_keeps_xp_earned_after_the_departure_marker() {
        let mut conn = db();
        let (guild, user) = (1, 2);
        let left_at = 1_000_000i64;
        seed_xp(&conn, guild, user);
        mark_left(&mut conn, guild, user, left_at).unwrap();
        let active_at = left_at + YEAR / 2;
        conn.execute(
            "UPDATE xp_members SET xp = 9000, last_award_at = ?1 WHERE guild = ?2 AND user = ?3",
            params![active_at, guild.to_string(), user.to_string()],
        )
        .unwrap();
        assert_eq!(
            decide(&RetentionSettings::default(), Event::Rejoined, true, false),
            Action::Nothing
        );
        let batch = due(&conn, guild, left_at + YEAR + 1, 500, 365).unwrap();
        assert_eq!(batch.keys.len(), 1);
        let result = purge(&mut conn, &batch.keys).unwrap();
        assert_eq!(
            result,
            PurgeResult {
                purged: 0,
                skipped: 0,
                stale: 1,
                reported: 0
            }
        );
        assert_eq!(xp(&conn, guild, user), Some((9000, 4, active_at)));
        assert_eq!(count_left(&conn, guild).unwrap(), 0);
    }

    #[test]
    fn d3_award_exactly_at_left_at_is_deleted() {
        let mut conn = db();
        seed_xp(&conn, 1, 2);
        mark_left(&mut conn, 1, 2, 50).unwrap();
        set_award(&conn, 1, 2, Some(50));
        let keys = due(&conn, 1, 50 + YEAR + 1, 1, 365).unwrap().keys;
        assert_eq!(
            purge(&mut conn, &keys).unwrap(),
            PurgeResult {
                purged: 1,
                skipped: 0,
                stale: 0,
                reported: 0
            }
        );
        assert_eq!(xp(&conn, 1, 2), None);
        assert_eq!(count_left(&conn, 1).unwrap(), 0);
    }

    #[test]
    fn d3_award_one_second_after_left_at_is_kept() {
        let mut conn = db();
        seed_xp(&conn, 1, 2);
        mark_left(&mut conn, 1, 2, 50).unwrap();
        set_award(&conn, 1, 2, Some(51));
        let keys = due(&conn, 1, 50 + YEAR + 1, 1, 365).unwrap().keys;
        assert_eq!(
            purge(&mut conn, &keys).unwrap(),
            PurgeResult {
                purged: 0,
                skipped: 0,
                stale: 1,
                reported: 0
            }
        );
        assert_eq!(xp(&conn, 1, 2), Some((717171717, 4, 51)));
        assert_eq!(count_left(&conn, 1).unwrap(), 0);
    }

    #[test]
    fn d3_null_last_award_is_deleted() {
        let mut conn = db();
        seed_xp(&conn, 1, 2);
        mark_left(&mut conn, 1, 2, 50).unwrap();
        set_award(&conn, 1, 2, None);
        let keys = due(&conn, 1, 50 + YEAR + 1, 1, 365).unwrap().keys;
        assert_eq!(
            purge(&mut conn, &keys).unwrap(),
            PurgeResult {
                purged: 1,
                skipped: 0,
                stale: 0,
                reported: 0
            }
        );
        assert_eq!(xp(&conn, 1, 2), None);
    }

    #[test]
    fn d3_missing_xp_row_is_not_stale() {
        let mut conn = db();
        mark_left(&mut conn, 1, 2, 50).unwrap();
        let keys = due(&conn, 1, 50 + YEAR + 1, 1, 365).unwrap().keys;
        assert_eq!(
            purge(&mut conn, &keys).unwrap(),
            PurgeResult {
                purged: 1,
                skipped: 0,
                stale: 0,
                reported: 0
            }
        );
        assert_eq!(count_left(&conn, 1).unwrap(), 0);
    }

    #[test]
    fn d3_text_last_award_is_kept_and_reported() {
        let mut conn = db();
        seed_xp(&conn, 1, 2);
        mark_left(&mut conn, 1, 2, 50).unwrap();
        conn.execute(
            "UPDATE xp_members SET last_award_at = 'NOT_AN_INSTANT' WHERE guild = '1' AND user = '2'",
            [],
        )
        .unwrap();
        let keys = due(&conn, 1, 50 + YEAR + 1, 1, 365).unwrap().keys;
        let result = purge(&mut conn, &keys).unwrap();
        assert_eq!(
            result,
            PurgeResult {
                purged: 0,
                skipped: 0,
                stale: 0,
                reported: 1
            }
        );
        let stored: String = conn
            .query_row(
                "SELECT last_award_at FROM xp_members WHERE guild = '1' AND user = '2'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stored, "NOT_AN_INSTANT");
        assert_eq!(count_left(&conn, 1).unwrap(), 1);
        assert_eq!(departure_of(&conn, 1, 2), keys[0].departure_id);
    }

    #[test]
    fn d6_stale_clear_must_not_drop_a_newer_departure_marker() {
        let mut conn = db();
        conn.execute("INSERT INTO xp_members VALUES ('1', '2', 50, 1, 10)", [])
            .unwrap();
        mark_left(&mut conn, 1, 2, 1_000).unwrap();
        let older = departure_of(&conn, 1, 2);
        mark_left(&mut conn, 1, 2, 2_000).unwrap();
        let newer = departure_of(&conn, 1, 2);
        assert_ne!(older, newer);
        let removed = clear_left(&conn, 1, 2, Some(older)).unwrap();
        assert!(
            !removed,
            "a clear decided against an older departure must not drop the newer marker"
        );
        assert_eq!(count_left(&conn, 1).unwrap(), 1);
        assert_eq!(departure_of(&conn, 1, 2), newer);
        let batch = due(&conn, 1, 2_000 + YEAR + 1, 10, 365).unwrap();
        assert_eq!(batch.keys.len(), 1);
        assert_eq!(batch.keys[0].departure_id, newer);
        assert_eq!(xp(&conn, 1, 2), Some((50, 1, 10)));
    }

    #[test]
    fn d6_clear_of_the_current_departure_removes_it() {
        let mut conn = db();
        mark_left(&mut conn, 1, 2, 10).unwrap();
        let current = departure_of(&conn, 1, 2);
        assert!(clear_left(&conn, 1, 2, Some(current)).unwrap());
        assert!(!clear_left(&conn, 1, 2, Some(current)).unwrap());
        assert_eq!(count_left(&conn, 1).unwrap(), 0);
    }

    #[test]
    fn d6_absent_observation_does_not_delete() {
        let mut conn = db();
        mark_left(&mut conn, 1, 2, 10).unwrap();
        assert!(!clear_left(&conn, 1, 2, None).unwrap());
        assert_eq!(count_left(&conn, 1).unwrap(), 1);
    }

    #[test]
    fn d6_forget_all_still_removes_a_newer_marker() {
        let mut conn = db();
        seed_xp(&conn, 1, 2);
        mark_left(&mut conn, 1, 2, 10).unwrap();
        let older = departure_of(&conn, 1, 2);
        mark_left(&mut conn, 1, 2, 11).unwrap();
        assert_ne!(departure_of(&conn, 1, 2), older);
        assert_eq!(
            forget_all(&mut conn, 1, 2).unwrap(),
            Forgotten {
                xp: true,
                left: true
            }
        );
        assert_eq!(count_left(&conn, 1).unwrap(), 0);
        assert_eq!(xp(&conn, 1, 2), None);
    }

    #[test]
    fn d6_non_integer_departure_id_is_not_cleared() {
        let mut conn = db();
        mark_left(&mut conn, 1, 2, 10).unwrap();
        let current = departure_of(&conn, 1, 2);
        conn.execute_batch(
            "ALTER TABLE xp_left RENAME TO original_left;
             CREATE TABLE xp_left (guild TEXT, user TEXT, left_at, departure_id,
                                   PRIMARY KEY (guild, user));
             INSERT INTO xp_left SELECT * FROM original_left;
             UPDATE xp_left SET departure_id = CAST(departure_id AS REAL);",
        )
        .unwrap();
        assert!(!clear_left(&conn, 1, 2, Some(current)).unwrap());
        assert_eq!(count_left(&conn, 1).unwrap(), 1);
    }

    #[test]
    fn d4_corrupt_oldest_markers_do_not_starve_a_later_due_marker() {
        let mut conn = db();
        conn.execute_batch("BEGIN").unwrap();
        for i in 0..500i64 {
            conn.execute(
                "INSERT INTO xp_left (guild, user, left_at, departure_id) VALUES ('1', ?1, ?2, 0)",
                params![(10_000 + i).to_string(), -1_000 + i],
            )
            .unwrap();
        }
        conn.execute_batch("COMMIT").unwrap();
        mark_left(&mut conn, 1, 77, 0).unwrap();
        let first = due_after(&conn, 1, YEAR + 1, 500, 365, None).unwrap();
        assert_eq!(first.batch.keys.len(), 0);
        assert_eq!(first.batch.corrupt.len(), 500);
        assert!(
            first
                .batch
                .corrupt
                .iter()
                .all(|key| key.user.as_slice() != b"77"),
            "the valid marker is past the corrupt prefix"
        );
        let cursor = first
            .next
            .expect("the sweep must return a cursor from the corrupt prefix");
        let second = due_after(&conn, 1, YEAR + 1, 500, 365, Some(&cursor)).unwrap();
        assert!(
            second.batch.keys.iter().any(|key| key.user() == 77),
            "the valid due marker must be reached on the next page"
        );
        assert_eq!(count_left(&conn, 1).unwrap(), 501);
        let capped = due_after(&conn, 1, YEAR + 1, usize::MAX, 365, None).unwrap();
        assert_eq!(capped.batch.corrupt.len(), 500);
        assert!(capped.batch.keys.is_empty());
    }

    #[test]
    fn d4_cursor_built_from_corrupt_storage_reaches_the_later_marker() {
        let mut conn = db();
        for i in 0..500i64 {
            conn.execute(
                "INSERT INTO xp_left (guild, user, left_at, departure_id) VALUES ('1', ?1, ?2, 0)",
                params![(10_000 + i).to_string(), -1_000 + i],
            )
            .unwrap();
        }
        mark_left(&mut conn, 1, 77, 0).unwrap();
        // Last corrupt sort key: left_at -501, user text 10499. Not an Observed.
        let cursor = SweepCursor::from_examined(1, -501, b"10499", true);
        let page = due_after(&conn, 1, YEAR + 1, 500, 365, Some(&cursor)).unwrap();
        assert!(
            page.batch.keys.iter().any(|key| key.user() == 77),
            "a cursor formed from corrupt storage must walk past that prefix"
        );
        assert!(page.batch.corrupt.is_empty());
        let rendered = format!("{cursor:?}");
        assert!(!rendered.contains("10499"));
        assert!(!rendered.contains("-501"));
    }

    #[test]
    fn d4_fractional_left_at_cursor_reaches_the_following_marker() {
        let mut conn = db();
        conn.execute(
            "INSERT INTO xp_left (guild, user, left_at, departure_id) VALUES ('1', '2', -0.5, 0)",
            [],
        )
        .unwrap();
        mark_left(&mut conn, 1, 1, 0).unwrap();
        let first = due_after(&conn, 1, YEAR + 1, 1, 365, None).unwrap();
        assert!(first.batch.keys.is_empty());
        assert_eq!(first.batch.corrupt.len(), 1);
        let cursor = first.next.expect("cursor from the fractional left_at");
        let second = due_after(&conn, 1, YEAR + 1, 1, 365, Some(&cursor)).unwrap();
        assert!(
            second.batch.keys.iter().any(|key| key.user() == 1),
            "truncating a fractional left_at must not skip the next marker"
        );
    }

    #[test]
    fn d4_cursor_from_another_guild_is_refused() {
        let mut conn = db();
        mark_left(&mut conn, 2, 3, 0).unwrap();
        let cursor = SweepCursor::from_examined(1, 0, b"3", true);
        assert_eq!(
            due_after(&conn, 2, YEAR + 1, 10, 365, Some(&cursor)).err(),
            Some(RepoError::InvalidInput)
        );
        assert_eq!(count_left(&conn, 2).unwrap(), 1);
    }

    #[test]
    fn d4_same_second_page_returns_the_later_user() {
        let mut conn = db();
        // Text order is "1" < "2" < "3". User 9 shares none of that second.
        mark_left(&mut conn, 1, 3, 10).unwrap();
        mark_left(&mut conn, 1, 1, 10).unwrap();
        mark_left(&mut conn, 1, 9, 11).unwrap();
        mark_left(&mut conn, 1, 2, 10).unwrap();
        let now = 11 + YEAR + 1;
        let first = due_after(&conn, 1, now, 1, 365, None).unwrap();
        assert!(first.batch.corrupt.is_empty());
        assert_eq!(first.batch.keys.len(), 1);
        assert_eq!(
            (first.batch.keys[0].user(), first.batch.keys[0].left_at()),
            (1, 10)
        );
        let cursor = first
            .next
            .expect("the first same-second row must form a cursor");
        let second = due_after(&conn, 1, now, 1, 365, Some(&cursor)).unwrap();
        assert_eq!(second.batch.keys.len(), 1);
        assert_eq!(
            (second.batch.keys[0].user(), second.batch.keys[0].left_at()),
            (2, 10),
            "the next page must be the later user at this left_at, not user 9 at 11"
        );
        let cursor = second.next.expect("the tied row must form a cursor");
        let third = due_after(&conn, 1, now, 1, 365, Some(&cursor)).unwrap();
        assert_eq!(
            (third.batch.keys[0].user(), third.batch.keys[0].left_at()),
            (3, 10)
        );
        let cursor = third.next.expect("the last tied row must form a cursor");
        let later = due_after(&conn, 1, now, 1, 365, Some(&cursor)).unwrap();
        assert_eq!(
            (later.batch.keys[0].user(), later.batch.keys[0].left_at()),
            (9, 11)
        );
    }
}
