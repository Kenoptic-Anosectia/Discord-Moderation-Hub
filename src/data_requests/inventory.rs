//! Read-only, counts-only inventory of known SQLite subject rows.

use std::fmt;

use rusqlite::Connection;

// Independent of the policy's export threshold. One extra matching row is enough
// to distinguish a count at the cap from a store we cannot report exactly.
const ROW_CAP: u32 = 100_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Store {
    ActivityDaily,
    VoiceSessions,
    Levels,
    XpRetention,
    RoleMemory,
    ModerationCases,
    Tickets,
    TicketArchives,
    Safeword,
    Starboard,
    VoiceRooms,
    VoiceRoomDeputies,
    Verification,
    AuditLogQueue,
}

impl Store {
    pub fn code(self) -> &'static str {
        match self {
            Self::ActivityDaily => "activity_daily",
            Self::VoiceSessions => "voice_sessions",
            Self::Levels => "levels",
            Self::XpRetention => "xp_retention",
            Self::RoleMemory => "role_memory",
            Self::ModerationCases => "moderation_cases",
            Self::Tickets => "tickets",
            Self::TicketArchives => "ticket_archives",
            Self::Safeword => "safeword",
            Self::Starboard => "starboard",
            Self::VoiceRooms => "voice_rooms",
            Self::VoiceRoomDeputies => "voice_room_deputies",
            Self::Verification => "verification",
            Self::AuditLogQueue => "audit_log_queue",
        }
    }
}

impl fmt::Debug for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Count(u64),
    NotStored,
    StoreAbsent,
    Unreadable,
    TooLarge,
}

impl Status {
    pub fn code(self) -> &'static str {
        match self {
            Self::Count(_) => "count",
            Self::NotStored => "not_stored",
            Self::StoreAbsent => "store_absent",
            Self::Unreadable => "unreadable",
            Self::TooLarge => "too_large",
        }
    }
}

impl fmt::Debug for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Count(rows) => f.debug_tuple(self.code()).field(rows).finish(),
            _ => f.write_str(self.code()),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Entry {
    pub store: Store,
    pub status: Status,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Inventory {
    pub entries: Vec<Entry>,
}

/// Reads only the caller's `main` database. The caller supplies a read snapshot
/// (or a quiescent connection) if the counts must describe one consistent state.
pub fn inventory(conn: &Connection, guild: u64, subject: u64) -> Inventory {
    use Store::*;
    let ids = (guild.to_string(), subject.to_string());
    Inventory {
        entries: [
            ActivityDaily,
            VoiceSessions,
            Levels,
            XpRetention,
            RoleMemory,
            ModerationCases,
            Tickets,
            TicketArchives,
            Safeword,
            Starboard,
            VoiceRooms,
            VoiceRoomDeputies,
            Verification,
            AuditLogQueue,
        ]
        .map(|store| Entry {
            store,
            status: match store.source() {
                Some(source) => count(conn, &source, (&ids.0, &ids.1)),
                None => Status::NotStored,
            },
        })
        .into(),
    }
}

struct Source {
    table: &'static str,
    parent: Option<&'static str>,
    sql: &'static str,
}

// Identifiers are compile-time literals. Only the two decimal IDs and the limit
// are bound. Qualified column references cannot turn into SQLite string literals.
macro_rules! direct {
    ($table:literal, $subject_column:literal) => {
        Some(Source {
            table: $table,
            parent: None,
            sql: concat!(
                "SELECT COUNT(*) FROM (SELECT 1 FROM main.",
                $table,
                " AS s WHERE s.guild = ?1 AND s.",
                $subject_column,
                " = ?2 LIMIT ?3)"
            ),
        })
    };
}

impl Store {
    fn source(self) -> Option<Source> {
        match self {
            Self::ActivityDaily => direct!("activity_daily", "user"),
            Self::VoiceSessions => direct!("voice_sessions", "user"),
            Self::Levels => direct!("xp_members", "user"),
            Self::XpRetention => direct!("xp_left", "user"),
            Self::RoleMemory => direct!("role_memory", "user"),
            Self::ModerationCases => direct!("mod_cases", "target"),
            Self::Tickets => direct!("tickets", "opener"),
            Self::Safeword => direct!("safeword_state", "user"),
            Self::VoiceRooms => direct!("voice_rooms", "owner"),
            Self::VoiceRoomDeputies => Some(Source {
                table: "voice_room_deputies",
                parent: Some("voice_rooms"),
                sql: "SELECT COUNT(*) FROM (SELECT 1 FROM main.voice_room_deputies AS d
                    JOIN main.voice_rooms AS r ON r.channel = d.channel
                    WHERE r.guild = ?1 AND d.user = ?2 LIMIT ?3)",
            }),
            Self::TicketArchives | Self::Starboard | Self::Verification | Self::AuditLogQueue => {
                None
            }
        }
    }
}

/// `Ok(false)` means no such object; a namesake view is not a readable table.
fn main_table(conn: &Connection, name: &str) -> Result<bool, ()> {
    let counts = conn.query_row(
        "SELECT COUNT(*), COUNT(CASE WHEN type = 'table' THEN 1 END)
         FROM main.sqlite_schema WHERE name = ?1 COLLATE NOCASE AND type IN ('table', 'view')",
        [name],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
    );
    match counts {
        Ok((0, 0)) => Ok(false),
        Ok((1, 1)) => Ok(true),
        _ => Err(()),
    }
}

fn count(conn: &Connection, source: &Source, (guild, subject): (&str, &str)) -> Status {
    match main_table(conn, source.table) {
        Ok(true) => {}
        Ok(false) => return Status::StoreAbsent,
        Err(()) => return Status::Unreadable,
    }
    if let Some(parent) = source.parent {
        if main_table(conn, parent) != Ok(true) {
            return Status::Unreadable;
        }
    }
    match conn.query_row(source.sql, (guild, subject, ROW_CAP + 1), |row| {
        row.get::<_, u32>(0)
    }) {
        Ok(rows) if rows <= ROW_CAP => Status::Count(u64::from(rows)),
        Ok(_) => Status::TooLarge,
        Err(_) => Status::Unreadable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{params, Connection};

    const GUILD: u64 = 18_446_744_073_709_551_615;
    const SUBJECT: u64 = 9_223_372_036_854_775_808;
    const PRIVATE: &str = "private-fixture-sentinel";

    // Table DDL from the activity, levels, levels retention, role memory, safeword,
    // moderation, tickets V2, and voice-room migrations. Omit secondary indexes/triggers.
    const SCHEMA: &str = r#"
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
        CREATE TABLE xp_members (guild TEXT NOT NULL, user TEXT NOT NULL,
            xp INTEGER NOT NULL, level INTEGER NOT NULL, last_award_at INTEGER,
            PRIMARY KEY (guild, user));
        CREATE TABLE main.xp_left (guild TEXT NOT NULL, user TEXT NOT NULL,
            left_at INTEGER NOT NULL, departure_id INTEGER NOT NULL, PRIMARY KEY (guild, user));
        CREATE TABLE role_memory (guild TEXT NOT NULL, user TEXT NOT NULL,
            roles TEXT NOT NULL, kind TEXT NOT NULL, saved_at INTEGER NOT NULL,
            PRIMARY KEY (guild, user));
        CREATE TABLE safeword_state (guild TEXT NOT NULL, user TEXT NOT NULL, state TEXT NOT NULL,
            snapshot_json TEXT NOT NULL, struck_json TEXT NOT NULL, deferred_json TEXT NOT NULL,
            version INTEGER NOT NULL CHECK (version >= 1), updated_at INTEGER NOT NULL,
            PRIMARY KEY (guild, user));
        CREATE TABLE mod_cases (id INTEGER PRIMARY KEY AUTOINCREMENT,
            guild TEXT NOT NULL, target TEXT NOT NULL, actor TEXT NOT NULL,
            action TEXT NOT NULL, reason TEXT NOT NULL, duration_secs INTEGER,
            created_at INTEGER NOT NULL, expires_at INTEGER, status TEXT NOT NULL);
        CREATE TABLE tickets (id INTEGER PRIMARY KEY AUTOINCREMENT,
            operation TEXT NOT NULL UNIQUE DEFAULT (lower(hex(randomblob(16)))),
            guild TEXT NOT NULL, opener TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('support','age')),
            status TEXT NOT NULL CHECK(status IN ('reserved','creating','active','failed','closed',
                'closing','archiving','verified','delete_requested','delete_uncertain','recovery','released')),
            channel TEXT UNIQUE, greeting TEXT NOT NULL DEFAULT 'pending', close_token TEXT,
            close_actor TEXT, lease_until INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE voice_rooms (channel TEXT NOT NULL PRIMARY KEY,
            guild TEXT NOT NULL, owner TEXT NOT NULL, created_at INTEGER NOT NULL,
            locked INTEGER NOT NULL DEFAULT 0 CHECK (locked IN (0,1)),
            user_limit INTEGER NOT NULL DEFAULT 0 CHECK (user_limit >= 0));
        CREATE TABLE voice_room_deputies (channel TEXT NOT NULL, user TEXT NOT NULL,
            added_at INTEGER NOT NULL, PRIMARY KEY (channel, user));
    "#;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn
    }

    fn seed(conn: &Connection, guild: u64, user: u64, channel: u64, repetitions: u8) {
        let (guild, user) = (guild.to_string(), user.to_string());
        for sql in [
            "INSERT INTO voice_sessions VALUES (?1, ?2, '1', 0, 0, '0:1')",
            "INSERT INTO xp_members VALUES (?1, ?2, 0, 0, NULL)",
            "INSERT INTO xp_left VALUES (?1, ?2, 0, 1)",
        ] {
            conn.execute(sql, [&guild, &user]).unwrap();
        }
        conn.execute(
            "INSERT INTO role_memory VALUES (?1, ?2, ?3, 'leave', 0)",
            params![guild, user, PRIVATE],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO safeword_state VALUES (?1, ?2, ?3, '', '', '', 1, 0)",
            params![guild, user, PRIVATE],
        )
        .unwrap();
        for offset in 0..u64::from(repetitions) {
            let channel = (channel + offset).to_string();
            conn.execute(
                "INSERT INTO activity_daily VALUES ('2026-01-01', ?1, ?2, ?3, 5, 6)",
                params![guild, user, channel],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO mod_cases (guild, target, actor, action, reason, created_at, status)
                VALUES (?1, ?2, '1', 'warn', ?3, 0, 'closed')",
                params![guild, user, PRIVATE],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tickets (operation, guild, opener, kind, status)
                VALUES (?3, ?1, ?2, 'support', 'closed')",
                params![guild, user, channel],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO voice_rooms (channel, guild, owner, created_at)
                VALUES (?3, ?1, ?2, 0)",
                params![guild, user, channel],
            )
            .unwrap();
            let deputy_channel = format!("9{channel}");
            conn.execute(
                "INSERT INTO voice_rooms (channel, guild, owner, created_at)
                VALUES (?2, ?1, '1', 0)",
                params![guild, deputy_channel],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO voice_room_deputies VALUES (?1, ?2, 0)",
                params![deputy_channel, user],
            )
            .unwrap();
        }
    }

    #[test]
    fn stable_catalog_counts_only_the_scoped_subject() {
        let conn = db();
        seed(&conn, GUILD, SUBJECT, 100, 2);
        seed(&conn, 2, SUBJECT, 200, 3);
        seed(&conn, GUILD, 3, 300, 4);
        conn.execute(
            "INSERT INTO mod_cases (guild, target, actor, action, reason, created_at, status)
            VALUES (?1, '3', ?2, 'warn', ?3, 0, 'closed')",
            params![GUILD.to_string(), SUBJECT.to_string(), PRIVATE],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tickets (operation, guild, opener, kind, status, close_actor)
            VALUES ('close', ?1, '3', 'support', 'closed', ?2)",
            params![GUILD.to_string(), SUBJECT.to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO voice_room_deputies VALUES ('404', ?1, 0)",
            [SUBJECT.to_string()],
        )
        .unwrap();
        let before = conn.total_changes();
        conn.execute_batch("PRAGMA query_only = ON;").unwrap();
        let result = inventory(&conn, GUILD, SUBJECT);
        let actual: Vec<_> = result
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                // Tie every variant to its slot in the literal code table below.
                // A new variant must update this test even if it is never emitted.
                let expected_index = match entry.store {
                    Store::ActivityDaily => 0,
                    Store::VoiceSessions => 1,
                    Store::Levels => 2,
                    Store::XpRetention => 3,
                    Store::RoleMemory => 4,
                    Store::ModerationCases => 5,
                    Store::Tickets => 6,
                    Store::TicketArchives => 7,
                    Store::Safeword => 8,
                    Store::Starboard => 9,
                    Store::VoiceRooms => 10,
                    Store::VoiceRoomDeputies => 11,
                    Store::Verification => 12,
                    Store::AuditLogQueue => 13,
                };
                assert_eq!(index, expected_index, "{:?}", entry.store);
                (entry.store.code(), entry.status.code(), entry.status)
            })
            .collect();
        use Status::{Count, NotStored};
        assert_eq!(
            actual,
            [
                ("activity_daily", "count", Count(2)),
                ("voice_sessions", "count", Count(1)),
                ("levels", "count", Count(1)),
                ("xp_retention", "count", Count(1)),
                ("role_memory", "count", Count(1)),
                ("moderation_cases", "count", Count(2)),
                ("tickets", "count", Count(2)),
                ("ticket_archives", "not_stored", NotStored),
                ("safeword", "count", Count(1)),
                ("starboard", "not_stored", NotStored),
                ("voice_rooms", "count", Count(2)),
                ("voice_room_deputies", "count", Count(2)),
                ("verification", "not_stored", NotStored),
                ("audit_log_queue", "not_stored", NotStored),
            ]
        );
        assert_eq!(conn.total_changes(), before);
        let shown = format!("{result:?}");
        for secret in [PRIVATE.to_owned(), GUILD.to_string(), SUBJECT.to_string()] {
            assert!(!shown.contains(&secret));
        }
    }

    #[test]
    fn stable_status_codes_cover_every_variant() {
        use Status::{Count, NotStored, StoreAbsent, TooLarge, Unreadable};
        for status in [Count(0), NotStored, StoreAbsent, Unreadable, TooLarge] {
            let expected_code = match status {
                Count(_) => "count",
                NotStored => "not_stored",
                StoreAbsent => "store_absent",
                Unreadable => "unreadable",
                TooLarge => "too_large",
            };
            assert_eq!(status.code(), expected_code);
        }
    }

    #[test]
    fn absent_main_tables_ignore_temp_and_attached_namesakes() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "ATTACH ':memory:' AS sibling;
            CREATE TABLE sibling.xp_members (guild TEXT, user TEXT);
            INSERT INTO sibling.xp_members VALUES ('11', '22');
            CREATE TEMP TABLE xp_members (guild TEXT, user TEXT);
            INSERT INTO temp.xp_members VALUES ('11', '22');",
        )
        .unwrap();
        let result = inventory(&conn, 11, 22);
        let codes: Vec<_> = result
            .entries
            .iter()
            .map(|entry| entry.status.code())
            .collect();
        assert_eq!(
            codes,
            [
                "store_absent",
                "store_absent",
                "store_absent",
                "store_absent",
                "store_absent",
                "store_absent",
                "store_absent",
                "not_stored",
                "store_absent",
                "not_stored",
                "store_absent",
                "store_absent",
                "not_stored",
                "not_stored"
            ]
        );
        let main_tables: i64 = conn
            .query_row("SELECT COUNT(*) FROM main.sqlite_schema", [], |r| r.get(0))
            .unwrap();
        assert_eq!(main_tables, 0);
    }

    #[test]
    fn malformed_tables_views_and_missing_join_parent_fail_closed() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE xp_members (guild TEXT, \"private-fixture-sentinel\" TEXT);
            CREATE VIEW role_memory AS SELECT '11' AS guild, '22' AS user;
            CREATE TABLE voice_room_deputies (channel TEXT, user TEXT, added_at INTEGER);
            CREATE TEMP TABLE voice_rooms (channel TEXT, guild TEXT, owner TEXT);
            CREATE TABLE safeword_state (guild TEXT, user TEXT);",
        )
        .unwrap();
        for with_view in [false, true] {
            if with_view {
                conn.execute_batch("CREATE VIEW voice_rooms AS SELECT '11' AS guild, '22' AS owner, '1' AS channel;
                    INSERT INTO voice_room_deputies VALUES ('1', '22', 0);").unwrap();
            }
            let result = inventory(&conn, 11, 22);
            for store in [Store::Levels, Store::RoleMemory, Store::VoiceRoomDeputies] {
                let status = status(&result, store);
                assert_eq!(status, Status::Unreadable);
                assert_eq!(status.code(), "unreadable");
            }
            assert_eq!(status(&result, Store::Safeword), Status::Count(0));
            assert!(!format!("{result:?}").contains(PRIVATE));
        }
    }

    #[test]
    fn present_main_tables_take_precedence_over_temp_decoys() {
        let conn = db();
        conn.execute_batch("ALTER TABLE main.xp_members RENAME TO xp_members_old;
            ALTER TABLE main.xp_members_old RENAME TO XP_Members;
            CREATE TEMP TABLE xp_members (guild TEXT, user TEXT);
            INSERT INTO temp.xp_members VALUES ('11', '22');
            CREATE TEMP TABLE voice_rooms (channel TEXT, guild TEXT, owner TEXT);
            INSERT INTO temp.voice_rooms VALUES ('1', '11', '22');
            INSERT INTO main.voice_rooms (channel, guild, owner, created_at) VALUES ('1', '12', '22', 0);
            INSERT INTO main.voice_room_deputies VALUES ('1', '22', 0);
            CREATE TEMP TABLE voice_room_deputies (channel TEXT, user TEXT);
            INSERT INTO main.voice_rooms (channel, guild, owner, created_at) VALUES ('2', '11', '3', 0);
            INSERT INTO main.voice_room_deputies VALUES ('2', '22', 0);").unwrap();
        let result = inventory(&conn, 11, 22);
        assert_eq!(status(&result, Store::Levels), Status::Count(0));
        assert_eq!(status(&result, Store::VoiceRooms), Status::Count(0));
        assert_eq!(status(&result, Store::VoiceRoomDeputies), Status::Count(1));
    }

    fn status(result: &Inventory, store: Store) -> Status {
        result
            .entries
            .iter()
            .find(|entry| entry.store == store)
            .unwrap()
            .status
    }

    #[test]
    fn cap_accepts_exactly_the_limit_and_refuses_one_more() {
        let conn = db();
        conn.execute_batch(
            "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<100000)
            INSERT INTO mod_cases (guild, target, actor, action, reason, created_at, status)
            SELECT '11', '22', '1', 'warn', '', 0, 'closed' FROM n;
            INSERT INTO mod_cases (guild, target, actor, action, reason, created_at, status)
            VALUES ('12', '22', '1', 'warn', '', 0, 'closed');",
        )
        .unwrap();
        assert_eq!(
            status(&inventory(&conn, 11, 22), Store::ModerationCases),
            Status::Count(100_000)
        );
        conn.execute_batch(
            "INSERT INTO mod_cases (guild, target, actor, action, reason, created_at, status)
            VALUES ('11', '22', '1', 'warn', '', 0, 'closed');",
        )
        .unwrap();
        let result = status(&inventory(&conn, 11, 22), Store::ModerationCases);
        assert_eq!(result, Status::TooLarge);
        assert_eq!(result.code(), "too_large");
    }

    #[test]
    fn seeded_sweep_matches_fixture_cardinality_for_each_pair() {
        let conn = db();
        let mut pairs = Vec::new();
        let mut seed_state = 0x71A8_0092_8E44_A76B_u64;
        for i in 1..=40 {
            seed_state = seed_state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let guild = 1 + (seed_state >> 48) % 3;
            let user = u64::MAX - i;
            let rows = (seed_state >> 56) as u8 % 5;
            seed(&conn, guild, user, 1000 + i * 10, rows);
            pairs.push((guild, user, u64::from(rows)));
        }
        for (guild, user, rows) in pairs {
            let result = inventory(&conn, guild, user);
            for store in [
                Store::ActivityDaily,
                Store::ModerationCases,
                Store::Tickets,
                Store::VoiceRooms,
                Store::VoiceRoomDeputies,
            ] {
                assert_eq!(
                    status(&result, store),
                    Status::Count(rows),
                    "{}",
                    store.code()
                );
                assert_eq!(
                    status(&inventory(&conn, guild + 3, user), store),
                    Status::Count(0)
                );
            }
            for store in [
                Store::VoiceSessions,
                Store::Levels,
                Store::XpRetention,
                Store::RoleMemory,
                Store::Safeword,
            ] {
                assert_eq!(status(&result, store), Status::Count(1));
                assert_eq!(status(&inventory(&conn, guild, 0), store), Status::Count(0));
            }
        }
    }
}
