//! Read-only aggregations over `activity_daily`.
//!
//! Counts only: the table has no message content, and neither do these types.
//! Callers pass a guild id and a day-number range. This module never writes.

use rusqlite::Connection;

/// One UTC day of summed counts. `day` is whole days since the Unix epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayTotals {
    pub day: i64,
    pub messages: u64,
    pub voice_secs: u64,
}

/// Summed counts for one member over a range, plus how many days had a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Totals {
    pub messages: u64,
    pub voice_secs: u64,
    pub active_days: u64,
}

/// One channel's summed counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelTotals {
    pub channel: u64,
    pub messages: u64,
    pub voice_secs: u64,
}

/// One member's summed counts (server rankings).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserTotals {
    pub user: u64,
    pub messages: u64,
    pub voice_secs: u64,
}

/// Stable codes only. `Debug` and `Display` are the code, never an id or a day.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StatsError {
    InvalidId,
    RangeInvalid,
    RangeTooLarge,
    CorruptRow,
    QueryFailed,
}

impl StatsError {
    pub fn code(self) -> &'static str {
        match self {
            Self::InvalidId => "invalid_id",
            Self::RangeInvalid => "range_invalid",
            Self::RangeTooLarge => "range_too_large",
            Self::CorruptRow => "corrupt_row",
            Self::QueryFailed => "query_failed",
        }
    }
}

impl std::fmt::Display for StatsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::fmt::Debug for StatsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for StatsError {}

impl From<rusqlite::Error> for StatsError {
    fn from(_: rusqlite::Error) -> Self {
        Self::QueryFailed
    }
}

/// Strict `YYYY-MM-DD` in 1970..=9999, or `None`.
pub fn parse_day(text: &str) -> Option<i64> {
    let _ = text;
    None
}

/// Inverse of [`parse_day`]. `None` outside 1970-01-01..=9999-12-31.
pub fn day_text(day: i64) -> Option<String> {
    let _ = day;
    None
}

/// One row per day with stored data, oldest first. Inclusive range, max 366 days.
pub fn member_daily(
    conn: &Connection,
    guild: u64,
    user: u64,
    from_day: i64,
    to_day: i64,
) -> Result<Vec<DayTotals>, StatsError> {
    let _ = (conn, guild, user, from_day, to_day);
    Ok(Vec::new())
}

/// Messages, voice seconds, and the number of days that had a row.
pub fn member_totals(
    conn: &Connection,
    guild: u64,
    user: u64,
    from_day: i64,
    to_day: i64,
) -> Result<Totals, StatsError> {
    let _ = (conn, guild, user, from_day, to_day);
    Ok(Totals {
        messages: 0,
        voice_secs: 0,
        active_days: 0,
    })
}

/// Up to `limit` channels (clamped to 1..=10), messages then voice descending.
pub fn member_top_channels(
    conn: &Connection,
    guild: u64,
    user: u64,
    from_day: i64,
    to_day: i64,
    limit: u32,
) -> Result<Vec<ChannelTotals>, StatsError> {
    let _ = (conn, guild, user, from_day, to_day, limit);
    Ok(Vec::new())
}

/// One row per day for every member of the guild.
pub fn server_daily(
    conn: &Connection,
    guild: u64,
    from_day: i64,
    to_day: i64,
) -> Result<Vec<DayTotals>, StatsError> {
    let _ = (conn, guild, from_day, to_day);
    Ok(Vec::new())
}

/// Up to `limit` members (clamped to 1..=25). Ties break by user id ascending.
pub fn server_top_members(
    conn: &Connection,
    guild: u64,
    from_day: i64,
    to_day: i64,
    limit: u32,
) -> Result<Vec<UserTotals>, StatsError> {
    let _ = (conn, guild, from_day, to_day, limit);
    Ok(Vec::new())
}

/// Up to `limit` channels (clamped to 1..=10) across the guild.
pub fn server_top_channels(
    conn: &Connection,
    guild: u64,
    from_day: i64,
    to_day: i64,
    limit: u32,
) -> Result<Vec<ChannelTotals>, StatsError> {
    let _ = (conn, guild, from_day, to_day, limit);
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::repository::Repository;
    use crate::stats::chart::day_of;
    use rusqlite::params;
    use rusqlite::Connection;
    use std::time::Instant;

    const G1: u64 = 11;
    const G2: u64 = 22;
    const U1: u64 = 101;
    const U2: u64 = 102;
    const U3: u64 = 103;
    const C1: u64 = 201;
    const C2: u64 = 202;
    const C3: u64 = 203;
    // 2024-02-27 .. 2024-03-04. Day numbers agree with `chart::day_of`.
    const D_BEFORE: i64 = 19_780;
    const D0: i64 = 19_781;
    const D1: i64 = 19_782;
    const D2: i64 = 19_783;
    const D3: i64 = 19_784;
    const D4: i64 = 19_785;
    const D_AFTER: i64 = 19_786;

    fn open_db() -> Connection {
        let mut conn = Connection::open_in_memory().expect("memory db");
        Repository::new(&mut conn)
            .migrate()
            .expect("activity migrate");
        conn
    }

    fn insert(
        conn: &Connection,
        day: &str,
        guild: u64,
        user: u64,
        channel: u64,
        messages: i64,
        voice: i64,
    ) {
        conn.execute(
            "INSERT INTO activity_daily VALUES (?1,?2,?3,?4,?5,?6)",
            params![
                day,
                guild.to_string(),
                user.to_string(),
                channel.to_string(),
                messages,
                voice
            ],
        )
        .expect("insert");
    }

    fn seed_fixture(conn: &Connection) {
        let rows = [
            ("2024-02-28", G1, U1, C1, 10, 100),
            ("2024-02-28", G1, U1, C2, 5, 50),
            ("2024-02-29", G1, U1, C1, 1, 0),
            ("2024-03-01", G1, U1, C3, 0, 30),
            ("2024-03-03", G1, U1, C1, 7, 7),
            ("2024-02-28", G1, U2, C1, 3, 9),
            ("2024-02-29", G1, U2, C2, 8, 1),
            ("2024-03-01", G1, U2, C1, 8, 4),
            ("2024-03-01", G1, U2, C2, 8, 2),
            ("2024-03-02", G1, U2, C3, 4, 4),
            ("2024-02-29", G1, U3, C1, 2, 20),
            ("2024-03-02", G1, U3, C2, 6, 6),
            ("2024-03-03", G1, U3, C3, 9, 1),
            ("2024-02-27", G1, U1, C1, 99, 99),
            ("2024-03-04", G1, U1, C1, 88, 88),
            ("2024-02-28", G2, U1, C1, 1000, 5000),
            ("2024-02-29", G2, U2, C2, 1000, 5000),
            ("2024-03-01", G2, U3, C3, 1000, 5000),
            ("2024-03-03", G2, U1, C2, 1000, 5000),
        ];
        for row in rows {
            insert(conn, row.0, row.1, row.2, row.3, row.4, row.5);
        }
    }

    fn expect_code<T: std::fmt::Debug>(result: Result<T, StatsError>, code: &str) {
        match result {
            Err(err) => {
                assert_eq!(err.code(), code, "{err:?}");
                assert_eq!(err.to_string(), code);
                assert_eq!(format!("{err:?}"), code);
            }
            Ok(value) => panic!("expected {code}, got Ok({value:?})"),
        }
    }

    fn fingerprint(conn: &Connection) -> (i64, i64, u64) {
        let version: i64 = conn
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .expect("data_version");
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM activity_daily", [], |row| row.get(0))
            .expect("count");
        (version, count, conn.total_changes())
    }

    #[test]
    fn parse_day_accepts_only_real_dates_in_range() {
        let valid = [
            ("1970-01-01", 0_i64),
            ("1970-01-02", 1),
            ("1972-02-29", 789),
            ("2000-02-29", 11_016),
            ("2024-01-01", 19_723),
            ("2024-02-28", D0),
            ("2024-02-29", D1),
            ("2024-03-01", D2),
            ("2024-12-31", 20_088),
            ("2025-01-01", 20_089),
            ("2400-02-29", 157_113),
            ("9999-12-31", 2_932_896),
        ];
        for (text, day) in valid {
            assert_eq!(parse_day(text), Some(day), "{text}");
            assert_eq!(day_of(day * 86_400), day, "{text}");
        }
        let invalid = [
            "2023-02-29",
            "2100-02-29",
            "1900-02-29",
            "2024-13-01",
            "2024-00-10",
            "2024-02-00",
            "2024-02-30",
            "2024-04-31",
            "2024-06-31",
            "2024-09-31",
            "2024-11-31",
            "1969-12-31",
            "10000-01-01",
            "2024-1-1",
            "2024-01-1",
            " 2024-01-01",
            "2024-01-01 ",
            "2024-01-01\n",
            "2024-01-01\0",
            "2024-02-2\0",
            "\02024-01-01",
            "2024\0-01-01",
            "+1970-01-01",
            "-1970-01-01",
            "1970/01/01",
            "0999-01-01",
            "999-01-01",
            "",
            "2024-01-011",
            "2024-01-0",
            "\u{FF12}\u{FF10}\u{FF12}\u{FF14}-\u{FF10}\u{FF11}-\u{FF10}\u{FF11}",
            "2024-01-0\u{0661}",
            "2024-01-0\u{0660}",
        ];
        for text in invalid {
            assert_eq!(parse_day(text), None, "{text:?}");
        }
        let long = "2".repeat(10_000);
        assert_eq!(parse_day(&long), None);
        assert_eq!(parse_day("2024-02-29"), Some(D1));
    }

    #[test]
    fn day_text_is_the_inverse_and_refuses_the_outside() {
        assert_eq!(day_text(0).as_deref(), Some("1970-01-01"));
        assert_eq!(day_text(D1).as_deref(), Some("2024-02-29"));
        assert_eq!(day_text(2_932_896).as_deref(), Some("9999-12-31"));
        assert_eq!(day_text(-1), None);
        assert_eq!(day_text(2_932_897), None);
        assert_eq!(day_text(i64::MIN), None);
        assert_eq!(day_text(i64::MAX), None);
        assert_eq!(parse_day("1969-12-31"), None);
        assert_eq!(parse_day("10000-01-01"), None);
    }

    #[test]
    fn parse_day_round_trips_a_seeded_sweep_and_agrees_with_day_of() {
        let cases = [
            ("1970-01-01", 0_i64, 0_i64),
            ("1970-01-02", 1, 86_400),
            ("1972-02-29", 789, 68_169_600),
            ("2000-02-29", 11_016, 951_782_400),
            ("2024-02-29", D1, 1_709_164_800),
            ("9999-12-31", 2_932_896, 253_402_214_400),
        ];
        for (text, day, midnight) in cases {
            assert_eq!(parse_day(text), Some(day), "{text}");
            assert_eq!(day_of(midnight), day, "{text}");
            assert_eq!(day_of(midnight + 86_399), day, "{text}");
            assert_eq!(day_text(day).as_deref(), Some(text));
        }
        let start = 19_723_i64;
        for day in start..start + 366 {
            assert_eq!(day_text(day).as_deref().and_then(parse_day), Some(day));
            assert_eq!(day_of(day * 86_400), day);
            assert_eq!(day_of(day * 86_400 + 86_399), day);
        }
        assert_eq!(day_text(start + 365).as_deref(), Some("2024-12-31"));
        assert_eq!(day_text(start + 366).as_deref(), Some("2025-01-01"));

        let mut seed = 0x51A7_5EEDu64;
        let span = 2_932_896_u64 + 1;
        for _ in 0..10_000 {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let day = (seed % span) as i64;
            assert_eq!(day_text(day).as_deref().and_then(parse_day), Some(day));
            let midnight = day * 86_400;
            assert_eq!(day_of(midnight), day);
            assert_eq!(day_of(midnight + 86_399), day);
        }
    }

    #[test]
    fn fixture_member_daily_sums_channels_and_orders_by_day() {
        let conn = open_db();
        seed_fixture(&conn);
        let rows = member_daily(&conn, G1, U1, D0, D4).expect("daily");
        assert_eq!(
            rows,
            vec![
                DayTotals {
                    day: D0,
                    messages: 15,
                    voice_secs: 150
                },
                DayTotals {
                    day: D1,
                    messages: 1,
                    voice_secs: 0
                },
                DayTotals {
                    day: D2,
                    messages: 0,
                    voice_secs: 30
                },
                DayTotals {
                    day: D4,
                    messages: 7,
                    voice_secs: 7
                },
            ]
        );
    }

    #[test]
    fn fixture_member_totals_count_distinct_days() {
        let conn = open_db();
        seed_fixture(&conn);
        assert_eq!(
            member_totals(&conn, G1, U1, D0, D4).expect("totals"),
            Totals {
                messages: 23,
                voice_secs: 187,
                active_days: 4
            }
        );
    }

    #[test]
    fn fixture_member_top_channels() {
        let conn = open_db();
        seed_fixture(&conn);
        assert_eq!(
            member_top_channels(&conn, G1, U1, D0, D4, 10).expect("channels"),
            vec![
                ChannelTotals {
                    channel: C1,
                    messages: 18,
                    voice_secs: 107
                },
                ChannelTotals {
                    channel: C2,
                    messages: 5,
                    voice_secs: 50
                },
                ChannelTotals {
                    channel: C3,
                    messages: 0,
                    voice_secs: 30
                },
            ]
        );
    }

    #[test]
    fn fixture_server_daily_sums_every_member() {
        let conn = open_db();
        seed_fixture(&conn);
        assert_eq!(
            server_daily(&conn, G1, D0, D4).expect("server daily"),
            vec![
                DayTotals {
                    day: D0,
                    messages: 18,
                    voice_secs: 159
                },
                DayTotals {
                    day: D1,
                    messages: 11,
                    voice_secs: 21
                },
                DayTotals {
                    day: D2,
                    messages: 16,
                    voice_secs: 36
                },
                DayTotals {
                    day: D3,
                    messages: 10,
                    voice_secs: 10
                },
                DayTotals {
                    day: D4,
                    messages: 16,
                    voice_secs: 8
                },
            ]
        );
    }

    #[test]
    fn fixture_server_top_members_and_channels() {
        let conn = open_db();
        seed_fixture(&conn);
        assert_eq!(
            server_top_members(&conn, G1, D0, D4, 25).expect("members"),
            vec![
                UserTotals {
                    user: U2,
                    messages: 31,
                    voice_secs: 20
                },
                UserTotals {
                    user: U1,
                    messages: 23,
                    voice_secs: 187
                },
                UserTotals {
                    user: U3,
                    messages: 17,
                    voice_secs: 27
                },
            ]
        );
        assert_eq!(
            server_top_channels(&conn, G1, D0, D4, 10).expect("channels"),
            vec![
                ChannelTotals {
                    channel: C1,
                    messages: 31,
                    voice_secs: 140
                },
                ChannelTotals {
                    channel: C2,
                    messages: 27,
                    voice_secs: 59
                },
                ChannelTotals {
                    channel: C3,
                    messages: 13,
                    voice_secs: 35
                },
            ]
        );
    }

    #[test]
    fn two_guilds_stay_isolated_in_every_function() {
        let conn = open_db();
        seed_fixture(&conn);
        assert_eq!(
            member_daily(&conn, G2, U1, D0, D4).expect("g2 daily"),
            vec![
                DayTotals {
                    day: D0,
                    messages: 1000,
                    voice_secs: 5000
                },
                DayTotals {
                    day: D4,
                    messages: 1000,
                    voice_secs: 5000
                },
            ]
        );
        assert_eq!(
            member_totals(&conn, G2, U1, D0, D4).expect("g2 totals"),
            Totals {
                messages: 2000,
                voice_secs: 10_000,
                active_days: 2
            }
        );
        assert_eq!(
            member_top_channels(&conn, G2, U1, D0, D4, 10).expect("g2 ch"),
            vec![
                ChannelTotals {
                    channel: C1,
                    messages: 1000,
                    voice_secs: 5000
                },
                ChannelTotals {
                    channel: C2,
                    messages: 1000,
                    voice_secs: 5000
                },
            ]
        );
        assert_eq!(
            server_daily(&conn, G2, D0, D4).expect("g2 server"),
            vec![
                DayTotals {
                    day: D0,
                    messages: 1000,
                    voice_secs: 5000
                },
                DayTotals {
                    day: D1,
                    messages: 1000,
                    voice_secs: 5000
                },
                DayTotals {
                    day: D2,
                    messages: 1000,
                    voice_secs: 5000
                },
                DayTotals {
                    day: D4,
                    messages: 1000,
                    voice_secs: 5000
                },
            ]
        );
        let members = server_top_members(&conn, G2, D0, D4, 25).expect("g2 members");
        assert_eq!(
            members,
            vec![
                UserTotals {
                    user: U1,
                    messages: 2000,
                    voice_secs: 10_000
                },
                UserTotals {
                    user: U2,
                    messages: 1000,
                    voice_secs: 5000
                },
                UserTotals {
                    user: U3,
                    messages: 1000,
                    voice_secs: 5000
                },
            ]
        );
        let channels = server_top_channels(&conn, G2, D0, D4, 10).expect("g2 channels");
        assert!(channels.iter().all(|row| row.messages == 1000));
        assert_eq!(channels.len(), 3);
        let home = member_totals(&conn, G1, U1, D0, D4).expect("home");
        assert_eq!(home.messages, 23);
        assert_ne!(home.messages, 2000);
    }

    #[test]
    fn range_edges_are_inclusive_and_the_outside_day_is_not() {
        let conn = open_db();
        seed_fixture(&conn);
        assert_eq!(
            member_daily(&conn, G1, U1, D0, D0).expect("from"),
            vec![DayTotals {
                day: D0,
                messages: 15,
                voice_secs: 150
            }]
        );
        assert_eq!(
            member_daily(&conn, G1, U1, D4, D4).expect("to"),
            vec![DayTotals {
                day: D4,
                messages: 7,
                voice_secs: 7
            }]
        );
        assert_eq!(
            member_daily(&conn, G1, U1, D1, D3)
                .expect("middle")
                .iter()
                .map(|row| row.day)
                .collect::<Vec<_>>(),
            vec![D1, D2]
        );
        assert_eq!(
            member_daily(&conn, G1, U1, D_BEFORE, D_BEFORE).expect("before"),
            vec![DayTotals {
                day: D_BEFORE,
                messages: 99,
                voice_secs: 99
            }]
        );
        assert!(member_daily(&conn, G1, U1, D0, D4)
            .expect("window")
            .iter()
            .all(|row| row.day != D_BEFORE && row.day != D_AFTER));
        assert_eq!(
            server_daily(&conn, G1, D4, D4).expect("server edge"),
            vec![DayTotals {
                day: D4,
                messages: 16,
                voice_secs: 8
            }]
        );
    }

    #[test]
    fn empty_range_and_unknown_member_are_empty_ok() {
        let conn = open_db();
        seed_fixture(&conn);
        assert_eq!(
            member_daily(&conn, G1, U1, D3, D3).expect("gap"),
            Vec::new()
        );
        assert_eq!(
            member_totals(&conn, G1, 999, D0, D4).expect("nobody"),
            Totals {
                messages: 0,
                voice_secs: 0,
                active_days: 0
            }
        );
        assert_eq!(
            member_top_channels(&conn, G1, 999, D0, D4, 5).expect("no ch"),
            Vec::new()
        );
        assert_eq!(
            server_daily(&conn, 33, D0, D4).expect("no guild"),
            Vec::new()
        );
        assert_eq!(
            server_top_members(&conn, 33, D0, D4, 5).expect("no members"),
            Vec::new()
        );
        assert_eq!(
            server_top_channels(&conn, 33, D0, D4, 5).expect("no channels"),
            Vec::new()
        );
    }

    #[test]
    fn a_stored_zero_row_is_a_day_with_data() {
        let conn = open_db();
        insert(&conn, "2024-02-29", G1, U1, C1, 0, 0);
        assert_eq!(
            member_daily(&conn, G1, U1, D1, D1).expect("zero"),
            vec![DayTotals {
                day: D1,
                messages: 0,
                voice_secs: 0
            }]
        );
        assert_eq!(
            member_totals(&conn, G1, U1, D1, D1)
                .expect("zero totals")
                .active_days,
            1
        );
    }

    #[test]
    fn every_function_rejects_an_inverted_or_oversized_range() {
        let conn = open_db();
        expect_code(member_daily(&conn, G1, U1, 5, 4), "range_invalid");
        expect_code(member_totals(&conn, G1, U1, 5, 4), "range_invalid");
        expect_code(member_top_channels(&conn, G1, U1, 5, 4, 3), "range_invalid");
        expect_code(server_daily(&conn, G1, 5, 4), "range_invalid");
        expect_code(server_top_members(&conn, G1, 5, 4, 3), "range_invalid");
        expect_code(server_top_channels(&conn, G1, 5, 4, 3), "range_invalid");
        expect_code(
            member_daily(&conn, G1, U1, i64::MAX, i64::MIN),
            "range_invalid",
        );

        expect_code(member_daily(&conn, G1, U1, 0, 366), "range_too_large");
        expect_code(member_totals(&conn, G1, U1, 0, 366), "range_too_large");
        expect_code(
            member_top_channels(&conn, G1, U1, 0, 366, 3),
            "range_too_large",
        );
        expect_code(server_daily(&conn, G1, 0, 366), "range_too_large");
        expect_code(server_top_members(&conn, G1, 0, 366, 3), "range_too_large");
        expect_code(server_top_channels(&conn, G1, 0, 366, 3), "range_too_large");
        expect_code(
            member_daily(&conn, G1, U1, i64::MIN, i64::MAX),
            "range_too_large",
        );

        assert_eq!(
            member_daily(&conn, G1, U1, 0, 365).expect("366"),
            Vec::new()
        );
        assert_eq!(
            server_daily(&conn, G1, 0, 365).expect("366 server"),
            Vec::new()
        );
        assert_eq!(
            member_totals(&conn, G1, U1, D0, D0).expect("one day"),
            Totals {
                messages: 0,
                voice_secs: 0,
                active_days: 0
            }
        );
        assert_eq!(
            member_daily(&conn, G1, U1, i64::MIN, i64::MIN).expect("min"),
            Vec::new()
        );
        assert_eq!(
            server_daily(&conn, G1, i64::MAX, i64::MAX).expect("max"),
            Vec::new()
        );
    }

    #[test]
    fn zero_ids_are_invalid_and_errors_carry_no_sentinel() {
        let conn = open_db();
        let sentinel_user = 8_675_309_u64;
        expect_code(member_daily(&conn, 0, sentinel_user, D0, D4), "invalid_id");
        expect_code(member_totals(&conn, G1, 0, D0, D4), "invalid_id");
        expect_code(member_top_channels(&conn, 0, 0, D0, D4, 1), "invalid_id");
        expect_code(server_daily(&conn, 0, D0, D4), "invalid_id");
        expect_code(server_top_members(&conn, 0, D0, D4, 1), "invalid_id");
        expect_code(server_top_channels(&conn, 0, D0, D4, 1), "invalid_id");

        let err = member_daily(&conn, 0, sentinel_user, 8_675_309, 8_675_309).unwrap_err();
        let shown = format!("{err} {err:?}");
        assert_eq!(shown, "invalid_id invalid_id");
        assert!(!shown.contains("8675309"), "{shown}");
        let err = member_daily(&conn, G1, U1, 8_675_309, 1).unwrap_err();
        let shown = format!("{err} {err:?}");
        assert_eq!(err.code(), "range_invalid");
        assert!(!shown.contains("8675309"), "{shown}");
    }

    #[test]
    fn limit_clamps_and_tie_breaks_are_numeric() {
        let conn = open_db();
        for n in 1..=12_u64 {
            insert(&conn, "2024-02-29", G1, U1, 300 + n, n as i64, 1);
        }
        let top = member_top_channels(&conn, G1, U1, D1, D1, 100).expect("clamp");
        assert_eq!(top.len(), 10);
        assert_eq!(top[0].channel, 312);
        assert_eq!(top[0].messages, 12);
        assert_eq!(top[9].messages, 3);
        assert_eq!(
            member_top_channels(&conn, G1, U1, D1, D1, 0)
                .expect("zero limit")
                .len(),
            1
        );
        let server = server_top_channels(&conn, G1, D1, D1, u32::MAX).expect("server clamp");
        assert_eq!(server.len(), 10);

        let conn = open_db();
        for n in 1..=30_u64 {
            insert(&conn, "2024-02-29", G1, 400 + n, C1, n as i64, 1);
        }
        let members = server_top_members(&conn, G1, D1, D1, 100).expect("member clamp");
        assert_eq!(members.len(), 25);
        assert_eq!(members[0].user, 430);
        assert_eq!(members[0].messages, 30);
        assert_eq!(members[24].messages, 6);
        assert_eq!(
            server_top_members(&conn, G1, D1, D1, 0)
                .expect("zero")
                .len(),
            1
        );

        let conn = open_db();
        insert(&conn, "2024-02-29", G1, U1, 10, 5, 5);
        insert(&conn, "2024-02-29", G1, U1, 9, 5, 5);
        insert(&conn, "2024-02-29", G1, U1, 2, 5, 5);
        let tied = member_top_channels(&conn, G1, U1, D1, D1, 10).expect("tie");
        assert_eq!(
            tied.iter().map(|row| row.channel).collect::<Vec<_>>(),
            vec![2, 9, 10]
        );
        assert_eq!(
            member_top_channels(&conn, G1, U1, D1, D1, 1).expect("top1")[0].channel,
            2
        );
        let server_tied = server_top_channels(&conn, G1, D1, D1, 10).expect("server tie");
        assert_eq!(
            server_tied
                .iter()
                .map(|row| row.channel)
                .collect::<Vec<_>>(),
            vec![2, 9, 10]
        );

        let conn = open_db();
        insert(&conn, "2024-02-29", G1, U1, C1, 5, 1);
        insert(&conn, "2024-02-29", G1, U1, C2, 5, 9);
        let voice = member_top_channels(&conn, G1, U1, D1, D1, 10).expect("voice");
        assert_eq!(voice[0].channel, C2);
        assert_eq!(voice[1].channel, C1);
        insert(&conn, "2024-02-29", G1, U1, C3, 1, 100);
        let by_messages = member_top_channels(&conn, G1, U1, D1, D1, 1).expect("msg");
        assert_eq!(by_messages[0].channel, C2);

        let conn = open_db();
        insert(&conn, "2024-02-29", G1, 10, C1, 4, 4);
        insert(&conn, "2024-02-29", G1, 9, C1, 4, 4);
        insert(&conn, "2024-02-29", G1, 2, C1, 4, 4);
        let users = server_top_members(&conn, G1, D1, D1, 25).expect("user tie");
        assert_eq!(
            users.iter().map(|row| row.user).collect::<Vec<_>>(),
            vec![2, 9, 10]
        );
        insert(&conn, "2024-02-29", G1, 2, C2, 0, 5);
        let voice_users = server_top_members(&conn, G1, D1, D1, 1).expect("user voice");
        assert_eq!(voice_users[0].user, 2);
    }

    #[test]
    fn messages_outrank_voice_for_members() {
        let conn = open_db();
        insert(&conn, "2024-02-29", G1, U1, C1, 1, 100);
        insert(&conn, "2024-02-29", G1, U2, C1, 2, 0);
        let ranked = server_top_members(&conn, G1, D1, D1, 25).expect("rank");
        assert_eq!(ranked[0].user, U2);
        assert_eq!(ranked[1].user, U1);
    }

    #[test]
    fn every_call_leaves_the_database_unchanged() {
        let conn = open_db();
        seed_fixture(&conn);
        let before = fingerprint(&conn);
        let _ = member_daily(&conn, G1, U1, D0, D4).expect("daily");
        let _ = member_totals(&conn, G1, U1, D0, D4).expect("totals");
        let _ = member_top_channels(&conn, G1, U1, D0, D4, 10).expect("ch");
        let _ = server_daily(&conn, G1, D0, D4).expect("server");
        let _ = server_top_members(&conn, G1, D0, D4, 25).expect("members");
        let _ = server_top_channels(&conn, G1, D0, D4, 10).expect("channels");
        let _ = member_daily(&conn, 0, U1, D0, D4);
        let _ = member_daily(&conn, G1, U1, D4, D0);
        assert_eq!(fingerprint(&conn), before);
    }

    #[test]
    fn file_bytes_are_unchanged_after_every_call() {
        let dir = std::path::Path::new("target/st1b-tests");
        std::fs::create_dir_all(dir).expect("scratch dir");
        let path = dir.join("readonly.sqlite");
        let _ = std::fs::remove_file(&path);
        {
            let mut conn = Connection::open(&path).expect("file db");
            Repository::new(&mut conn).migrate().expect("migrate");
            insert(&conn, "2024-02-29", G1, U1, C1, 3, 4);
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                .expect("checkpoint");
        }
        let before = std::fs::read(&path).expect("read before");
        {
            let conn = Connection::open(&path).expect("reopen");
            let _ = member_daily(&conn, G1, U1, D1, D1).expect("daily");
            let _ = member_totals(&conn, G1, U1, D1, D1).expect("totals");
            let _ = member_top_channels(&conn, G1, U1, D1, D1, 3).expect("ch");
            let _ = server_daily(&conn, G1, D1, D1).expect("server");
            let _ = server_top_members(&conn, G1, D1, D1, 5).expect("members");
            let _ = server_top_channels(&conn, G1, D1, D1, 3).expect("channels");
        }
        let after = std::fs::read(&path).expect("read after");
        assert_eq!(before, after);
    }

    #[test]
    fn a_day_that_fails_parse_day_is_corrupt_row() {
        let conn = open_db();
        insert(&conn, "2024-02-29", G1, U1, C1, 4, 1);
        insert(&conn, "2024-02-30", G1, U1, C1, 9, 9);
        let err = member_daily(&conn, G1, U1, D0, D4).expect_err("corrupt day");
        assert_eq!(err.code(), "corrupt_row");
        let shown = format!("{err} {err:?}");
        assert_eq!(shown, "corrupt_row corrupt_row");
        assert!(!shown.contains("2024-02-30"), "{shown}");
        assert!(!shown.contains("11"), "{shown}");
        expect_code(server_daily(&conn, G1, D0, D4), "corrupt_row");
        expect_code(member_totals(&conn, G1, U1, D0, D4), "corrupt_row");
    }

    #[test]
    fn negative_or_absurd_stored_counts_are_corrupt_row() {
        let conn = open_db();
        conn.execute_batch(
            "CREATE TABLE activity_daily_scratch AS SELECT * FROM activity_daily;
             DROP TABLE activity_daily;
             ALTER TABLE activity_daily_scratch RENAME TO activity_daily;",
        )
        .expect("bypass check");
        insert(&conn, "2024-02-29", G1, U1, C1, -8_675_309, 1);
        let err = member_daily(&conn, G1, U1, D1, D1).expect_err("negative");
        let shown = format!("{err} {err:?}");
        assert_eq!(err.code(), "corrupt_row");
        assert!(!shown.contains("8675309"), "{shown}");
        expect_code(member_totals(&conn, G1, U1, D1, D1), "corrupt_row");
        expect_code(server_top_members(&conn, G1, D1, D1, 5), "corrupt_row");

        let conn = open_db();
        conn.execute_batch(
            "CREATE TABLE activity_daily_scratch AS SELECT * FROM activity_daily;
             DROP TABLE activity_daily;
             ALTER TABLE activity_daily_scratch RENAME TO activity_daily;",
        )
        .expect("bypass check");
        conn.execute(
            "INSERT INTO activity_daily VALUES (?1,?2,?3,?4,?5,?6)",
            params!["2024-02-29", "11", "101", "201", "absurd", 1_i64],
        )
        .expect("text count");
        expect_code(member_daily(&conn, G1, U1, D1, D1), "corrupt_row");
        expect_code(server_top_channels(&conn, G1, D1, D1, 5), "corrupt_row");
    }

    #[test]
    fn sums_saturate_instead_of_wrapping() {
        let conn = open_db();
        let huge = i64::MAX;
        insert(&conn, "2024-02-29", G1, U1, C1, huge, huge);
        insert(&conn, "2024-02-29", G1, U1, C2, huge, 0);
        let two = member_daily(&conn, G1, U1, D1, D1).expect("two");
        assert_eq!(two[0].messages, u64::MAX - 1);
        assert_eq!(two[0].voice_secs, huge as u64);
        insert(&conn, "2024-02-29", G1, U1, C3, huge, huge);
        let three = member_totals(&conn, G1, U1, D1, D1).expect("three");
        assert_eq!(three.messages, u64::MAX);
        assert_eq!(three.voice_secs, u64::MAX);
        let server = server_daily(&conn, G1, D1, D1).expect("server");
        assert_eq!(server[0].messages, u64::MAX);
    }

    #[test]
    fn fifty_thousand_rows_finish_within_the_budget() {
        let conn = open_db();
        let tx = conn.unchecked_transaction().expect("tx");
        {
            let mut stmt = tx
                .prepare("INSERT INTO activity_daily VALUES (?1,?2,?3,?4,?5,?6)")
                .expect("prepare");
            for user in 1..=50_000_u64 {
                stmt.execute(params![
                    "2024-02-29",
                    "11",
                    user.to_string(),
                    "201",
                    user as i64,
                    1_i64
                ])
                .expect("row");
            }
        }
        tx.commit().expect("commit");
        let started = Instant::now();
        let daily = server_daily(&conn, G1, D1, D1).expect("daily");
        let members = server_top_members(&conn, G1, D1, D1, 25).expect("members");
        let totals = member_totals(&conn, G1, 50_000, D1, D1).expect("one");
        assert!(started.elapsed().as_secs() < 10, "query exceeded 10s");
        assert_eq!(daily.len(), 1);
        assert_eq!(daily[0].messages, 1_250_025_000);
        assert_eq!(daily[0].voice_secs, 50_000);
        assert_eq!(members.len(), 25);
        assert_eq!(members[0].user, 50_000);
        assert_eq!(members[0].messages, 50_000);
        assert_eq!(members[24].user, 49_976);
        assert_eq!(totals.messages, 50_000);
        assert_eq!(totals.active_days, 1);
    }

    #[test]
    fn a_missing_table_is_query_failed_not_a_panic() {
        let conn = Connection::open_in_memory().expect("memory");
        let err = member_daily(&conn, G1, U1, D0, D4).expect_err("no table");
        let shown = format!("{err} {err:?}");
        assert_eq!(err.code(), "query_failed");
        assert!(!shown.contains("activity_daily"), "{shown}");
        assert!(!shown.contains("SELECT"), "{shown}");
        assert!(!shown.contains("11"), "{shown}");
    }

    #[test]
    fn repeated_calls_are_identical() {
        let conn = open_db();
        seed_fixture(&conn);
        let first = member_daily(&conn, G1, U1, D0, D4).expect("first");
        let second = member_daily(&conn, G1, U1, D0, D4).expect("second");
        assert_eq!(first, second);
        let rank = server_top_members(&conn, G1, D0, D4, 25).expect("rank");
        assert_eq!(
            rank,
            server_top_members(&conn, G1, D0, D4, 25).expect("again")
        );
    }
}
