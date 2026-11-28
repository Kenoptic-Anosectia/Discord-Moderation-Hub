//! Pure decision logic for the audit-log outbox.
//!
//! This is the Discord-free core of the persisted retry queue for audit-log messages.
//! Nothing is known about Discord internals here: no serenity types, no I/O, no clock read,
//! no randomness. Every decision is a pure function of its arguments.
//!
//! Functions in this module decide:
//! - [`may_enqueue`] — whether a given scope may be enqueued at all.
//! - [`log_channel_usable`] — whether a channel id is non-zero.
//! - [`truncate_text`] — char-boundary-safe truncation with a marker.
//! - [`backoff_secs`] — exponential backoff in seconds.
//! - [`classify`] — whether a failure is transient (retry) or terminal.
//! - [`is_expired`] — whether a row has reached its maximum age.
//! - [`over_row_cap`] — whether the row count is at or above the cap.
//!
//! All constants and error codes are public so the wiring card and the retry queue card
//! (AL1b) can reference them. Error codes never carry user data, ids or channel names.

/// Maximum payload size per row, in bytes (16 KiB).
pub const MAX_PAYLOAD_BYTES: usize = 16 * 1024;
/// Marker appended when text is truncated.
pub const TRUNCATION_MARKER: &str = " [truncated]";

/// Default maximum number of rows in the outbox table.
pub const DEFAULT_MAX_ROWS: u32 = 500;
/// Minimum accepted value for `max_rows`.
pub const MIN_MAX_ROWS: u32 = 10;
/// Maximum accepted value for `max_rows`.
pub const MAX_MAX_ROWS: u32 = 10_000;

/// Default maximum age of a row, in days.
pub const DEFAULT_MAX_AGE_DAYS: u32 = 7;
/// Minimum accepted value for `max_age_days`.
pub const MIN_MAX_AGE_DAYS: u32 = 1;
/// Maximum accepted value for `max_age_days`.
pub const MAX_MAX_AGE_DAYS: u32 = 30;

/// Base backoff delay in seconds.
pub const BASE_BACKOFF_SECS: i64 = 5;
/// Maximum backoff delay in seconds (10 minutes).
pub const MAX_BACKOFF_SECS: i64 = 600;

/// Minimum retry-after value in seconds (1 second).
pub const MIN_RETRY_AFTER_SECS: i64 = 1;
/// Maximum retry-after value in seconds (1 hour).
pub const MAX_RETRY_AFTER_SECS: i64 = 3600;

/// Stable error code for a 403/Forbidden response.
pub const CODE_FORBIDDEN: &str = "log_forbidden";
/// Stable error code for a 404/NotFound (channel gone) response.
pub const CODE_CHANNEL_GONE: &str = "log_channel_gone";
/// Stable error code for an expired row.
pub const CODE_EXPIRED: &str = "log_expired";

/// The scope of an enqueue operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnqueueScope {
    /// A normal guild channel.
    Guild,
    /// A direct message channel.
    Dm,
    /// A ticket (private) channel.
    Ticket,
}

/// Decide whether a message may be enqueued for this scope.
///
/// Only an ordinary guild channel that is not excluded may be stored. A DM or a ticket
/// channel is never enqueued, regardless of the `excluded` flag.
pub fn may_enqueue(scope: EnqueueScope, excluded: bool) -> bool {
    matches!(scope, EnqueueScope::Guild) && !excluded
}

/// Decide whether a log channel id is usable.
///
/// A channel id of 0 (an unset `LOG_CHANNEL_ID`) is unusable (audit finding CARD-016).
/// Any non-zero id is considered usable.
pub fn log_channel_usable(channel_id: u64) -> bool {
    channel_id != 0
}

/// Char-boundary-safe truncation of `text` to at most `max_bytes`.
///
/// - If the text is already `<= max_bytes` bytes, it is returned unchanged.
/// - Otherwise the longest prefix that ends on a char boundary and leaves room for
///   [`TRUNCATION_MARKER`] is kept, then the marker is appended.
/// - The result is never longer than `max_bytes`.
/// - If truncation is needed and the marker does not fit, the result is `""`.
pub fn truncate_text(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let marker = TRUNCATION_MARKER;
    if max_bytes < marker.len() {
        return String::new();
    }
    let mut end = max_bytes - marker.len();
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let truncated = &text[..end];
    format!("{truncated}{marker}")
}

/// Exponential backoff in seconds: `BASE_BACKOFF_SECS * 2^attempts`, capped at `MAX_BACKOFF_SECS`.
///
/// - `attempts = 0` returns `BASE_BACKOFF_SECS` (5).
/// - Returns the cap for any `attempts` value that would overflow or exceed it.
/// - Never panics or overflows for any `u32` input.
pub fn backoff_secs(attempts: u32) -> i64 {
    let mut result = BASE_BACKOFF_SECS;
    // Stop as soon as the delay reaches the cap, regardless of the attempt count.
    for _ in 0..attempts {
        result = result.saturating_mul(2);
        if result >= MAX_BACKOFF_SECS {
            return MAX_BACKOFF_SECS;
        }
    }
    result
}

/// Types of send failures the retry queue may encounter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendFailure {
    /// Rate-limited. `retry_after_secs` is the server's suggested delay (or None).
    RateLimited { retry_after_secs: Option<i64> },
    /// Forbidden (403).
    Forbidden,
    /// Not found (404) — channel gone.
    NotFound,
    /// A transient error (network, timeout, etc.).
    Transient,
}

/// The disposition of a failed send: retry later or give up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    /// Retry after the given number of seconds.
    RetryIn(i64),
    /// Terminal failure with the given stable error code.
    Terminal(&'static str),
}

/// Classify a send failure into a disposition.
///
/// - `RateLimited` with `Some(s)`: `RetryIn(s clamped to MIN_RETRY_AFTER_SECS..=MAX_RETRY_AFTER_SECS)`.
///   A zero or negative `s` becomes the minimum.
/// - `RateLimited` with `None` and `Transient`: `RetryIn(backoff_secs(attempts))`.
/// - `Forbidden`: `Terminal(CODE_FORBIDDEN)`.
/// - `NotFound`: `Terminal(CODE_CHANNEL_GONE)`.
pub fn classify(failure: SendFailure, attempts: u32) -> Disposition {
    match failure {
        SendFailure::RateLimited { retry_after_secs } => match retry_after_secs {
            Some(s) => Disposition::RetryIn(s.clamp(MIN_RETRY_AFTER_SECS, MAX_RETRY_AFTER_SECS)),
            None => Disposition::RetryIn(backoff_secs(attempts)),
        },
        SendFailure::Transient => Disposition::RetryIn(backoff_secs(attempts)),
        SendFailure::Forbidden => Disposition::Terminal(CODE_FORBIDDEN),
        SendFailure::NotFound => Disposition::Terminal(CODE_CHANNEL_GONE),
    }
}

/// Decide whether a row is expired at `now`.
///
/// True when `now - created_at >= max_age_days * 86_400` (saturating arithmetic, no overflow).
/// A `created_at` in the future (clock skew) is NOT expired.
/// `max_age_days = 0` is treated as `MIN_MAX_AGE_DAYS`.
pub fn is_expired(created_at: i64, now: i64, max_age_days: u32) -> bool {
    let days = if max_age_days == 0 {
        MIN_MAX_AGE_DAYS
    } else {
        max_age_days
    };
    let max_age_secs = i64::from(days).saturating_mul(86_400);
    // A future creation time gives a negative elapsed time, below any age limit.
    let elapsed = now.saturating_sub(created_at);
    elapsed >= max_age_secs
}

/// Decide whether storing one more row would exceed the cap.
///
/// True when `current_rows >= max_rows`. `max_rows = 0` is treated as `MIN_MAX_ROWS`.
pub fn over_row_cap(current_rows: u32, max_rows: u32) -> bool {
    let limit = if max_rows == 0 {
        MIN_MAX_ROWS
    } else {
        max_rows
    };
    current_rows >= limit
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // ---- truncate_text ----

    #[test]
    fn truncate_text_shorter_than_max_returns_unchanged() {
        assert_eq!(truncate_text("hello", 10), "hello");
    }

    #[test]
    fn truncate_text_exact_fit_returns_unchanged() {
        assert_eq!(truncate_text("hello", 5), "hello");
    }

    #[test]
    fn truncate_text_max_bytes_0_returns_empty() {
        assert_eq!(truncate_text("hello", 0), "");
    }

    #[test]
    fn truncate_text_max_bytes_1_returns_empty() {
        assert_eq!(truncate_text("hello", 1), "");
    }

    #[test]
    fn truncate_text_max_bytes_smaller_than_marker_returns_empty() {
        // Text longer than max_bytes, and max_bytes < marker.len(): can't fit marker at all.
        let long = "hello world xxx"; // 15 bytes
        assert_eq!(truncate_text(long, TRUNCATION_MARKER.len() - 1), "");
    }

    #[test]
    fn truncate_text_max_bytes_equal_to_marker_returns_only_marker() {
        let long = "hello world xxx"; // 15 bytes
        let result = truncate_text(long, TRUNCATION_MARKER.len());
        assert_eq!(result.len(), TRUNCATION_MARKER.len());
        assert_eq!(result, TRUNCATION_MARKER);
    }

    #[test]
    fn truncate_text_max_bytes_marker_plus_1_keeps_one_byte() {
        let long = "hello world xxx";
        let result = truncate_text(long, TRUNCATION_MARKER.len() + 1);
        assert!(result.ends_with(TRUNCATION_MARKER));
        assert!(result.len() <= TRUNCATION_MARKER.len() + 1);
    }

    #[test]
    fn truncate_text_truncates_when_longer() {
        let long = "a".repeat(100);
        let result = truncate_text(&long, 50);
        assert!(result.len() <= 50);
        assert!(result.ends_with(TRUNCATION_MARKER));
    }

    #[test]
    fn truncate_text_multi_byte_emoji_not_cut_in_half() {
        // 🌍 is 4 bytes. Text "a🌍b" = 6 bytes.
        // The short input already fits these budgets.
        assert_eq!(truncate_text("a🌍b", 20), "a🌍b");

        assert_eq!(truncate_text("a🌍b", TRUNCATION_MARKER.len()), "a🌍b");

        assert_eq!(truncate_text("a🌍b", TRUNCATION_MARKER.len() + 1), "a🌍b");
        // Force truncation with a longer input.
        let long = "a🌍b🌍c🌍d🌍e🌍f🌍g🌍h🌍i🌍j🌍";
        let result = truncate_text(long, 20);
        assert!(result.len() <= 20);
        assert!(result.ends_with(TRUNCATION_MARKER));
    }

    #[test]
    fn truncate_text_multi_byte_emoji_exact_boundary() {
        // "ab" = 2 bytes, emoji = 4 bytes, total = 6. max = 6: should return whole string.
        let text = "ab🌍";
        assert_eq!(truncate_text(text, 6), text);
    }

    #[test]
    fn truncate_text_multi_byte_cut_at_boundary() {
        // The first budget cannot fit the marker; the second fits the entire input.
        let text = "ab🌍";
        assert_eq!(truncate_text(text, 3), "");

        assert_eq!(truncate_text(text, TRUNCATION_MARKER.len() + 1), "ab🌍");
    }

    #[test]
    fn truncate_text_combining_mark_not_cut_in_half() {
        // e + combining acute = 3 bytes total (e=1, combining acute=2).
        // max_bytes = 3: return whole.
        let text = "e\u{0301}";
        assert_eq!(truncate_text(text, 3), text);

        assert_eq!(truncate_text(text, 2), "");

        assert_eq!(truncate_text(text, TRUNCATION_MARKER.len() + 1), text);
        // Test actual truncation with longer combining text:
        // "e\u{0301}e\u{0301}e\u{0301}e\u{0301}e\u{0301}" = 15 bytes
        let long = "e\u{0301}e\u{0301}e\u{0301}e\u{0301}e\u{0301}";

        assert_eq!(truncate_text(long, 10), "");

        let result = truncate_text(long, TRUNCATION_MARKER.len());
        assert_eq!(result.len(), TRUNCATION_MARKER.len());
        assert_eq!(result, TRUNCATION_MARKER);

        assert_eq!(truncate_text(long, TRUNCATION_MARKER.len() - 1), "");
        // An even smaller budget cannot fit the marker either.
        assert_eq!(truncate_text(long, TRUNCATION_MARKER.len() - 2), "");
        // There is room for two prefix bytes, but the combining mark needs both of its bytes.
        let result = truncate_text(long, 14);
        assert!(result.len() <= 14);
        assert!(result.ends_with(TRUNCATION_MARKER));
    }

    #[test]
    fn truncate_text_empty_text() {
        assert_eq!(truncate_text("", 10), "");
    }

    #[test]
    fn truncate_text_long_multi_byte_text_is_truncated_at_char_boundary() {
        let text = "\u{1F30D}\u{1F30D}\u{1F30D}"; // 3 emojis = 12 bytes
        assert_eq!(truncate_text(text, 10), "");

        assert_eq!(truncate_text(text, 17), text);

        assert_eq!(truncate_text(text, 11), "");

        assert_eq!(truncate_text(text, 18), text);

        assert_eq!(truncate_text(text, 19), text);
        // Use longer text to force truncation rather than the unchanged fast path.
        let long = "🌍🌍🌍🌍";
        let result = truncate_text(long, TRUNCATION_MARKER.len() + 1);
        assert!(result.len() <= 14);
        assert!(result.ends_with(TRUNCATION_MARKER));
        let result = truncate_text(long, TRUNCATION_MARKER.len());
        assert_eq!(result, TRUNCATION_MARKER);
    }

    // ---- seeded sweep for truncate_text ----

    #[test]
    fn seeded_sweep_truncate_text_2000_iterations() {
        let mut seed = 12345u64;
        fn lcg(s: &mut u64) -> u64 {
            *s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            *s >> 33
        }
        let alphabet = ['a', 'Z', 'é', '\u{0301}', '界', '🌍'];
        let mut cuts_inside_char = 0;
        for _ in 0..2_000 {
            let len = (lcg(&mut seed) % 64) as usize;
            let text: String = (0..len)
                .map(|_| alphabet[lcg(&mut seed) as usize % alphabet.len()])
                .collect();
            let max_bytes = lcg(&mut seed) as usize % (text.len() + 2);
            let result = truncate_text(&text, max_bytes);
            // Length bound
            assert!(
                result.len() <= max_bytes,
                "truncate_text len {} > max {} for text {text:?}",
                result.len(),
                max_bytes
            );
            if text.len() <= max_bytes {
                assert_eq!(result, text);
            } else if max_bytes < TRUNCATION_MARKER.len() {
                assert!(result.is_empty());
            } else {
                assert!(
                    result.ends_with(TRUNCATION_MARKER),
                    "missing marker for text {text:?} max {max_bytes}"
                );
                let prefix = result.strip_suffix(TRUNCATION_MARKER).unwrap();
                let budget = max_bytes - TRUNCATION_MARKER.len();
                assert_eq!(text.get(..prefix.len()), Some(prefix));
                assert!(prefix.len() <= budget);
                let next_char = text[prefix.len()..].chars().next().unwrap();
                assert!(prefix.len() + next_char.len_utf8() > budget);
                cuts_inside_char += usize::from(!text.is_char_boundary(budget));
            }
        }
        assert!(cuts_inside_char > 0);
    }

    #[test]
    fn truncation_keeps_the_longest_whole_char_prefix() {
        let tail = "long enough to force truncation";
        for (first, next) in [('a', '🌍'), ('e', '\u{0301}')] {
            let text = format!("{first}{next}{tail}");
            for bytes in 1..1 + next.len_utf8() {
                assert_eq!(
                    truncate_text(&text, TRUNCATION_MARKER.len() + bytes),
                    format!("{first}{TRUNCATION_MARKER}")
                );
            }
            assert_eq!(
                truncate_text(&text, TRUNCATION_MARKER.len() + 1 + next.len_utf8()),
                format!("{first}{next}{TRUNCATION_MARKER}")
            );
        }
    }

    // ---- backoff_secs ----

    #[test]
    fn backoff_secs_at_zero_returns_base() {
        assert_eq!(backoff_secs(0), BASE_BACKOFF_SECS); // 5
    }

    #[test]
    fn backoff_secs_at_one_returns_10() {
        assert_eq!(backoff_secs(1), 10);
    }

    #[test]
    fn backoff_secs_at_two_returns_20() {
        assert_eq!(backoff_secs(2), 20);
    }

    #[test]
    fn backoff_secs_at_three_returns_40() {
        assert_eq!(backoff_secs(3), 40);
    }

    #[test]
    fn backoff_secs_at_four_returns_80() {
        assert_eq!(backoff_secs(4), 80);
    }

    #[test]
    fn backoff_secs_at_five_returns_160() {
        assert_eq!(backoff_secs(5), 160);
    }

    #[test]
    fn backoff_secs_at_six_returns_320() {
        assert_eq!(backoff_secs(6), 320);
    }

    #[test]
    fn backoff_secs_at_seven_returns_600_cap() {
        assert_eq!(backoff_secs(7), 600); // 640 would exceed cap
    }

    #[test]
    fn backoff_secs_at_eight_returns_cap() {
        assert_eq!(backoff_secs(8), 600);
    }

    #[test]
    fn backoff_secs_at_twelve_returns_cap() {
        assert_eq!(backoff_secs(12), 600);
    }

    #[test]
    fn backoff_secs_matches_the_sequence_through_attempt_12() {
        for (attempt, expected) in
            (0..=12).zip([5, 10, 20, 40, 80, 160, 320, 600, 600, 600, 600, 600, 600])
        {
            assert_eq!(backoff_secs(attempt), expected);
        }
    }

    #[test]
    fn backoff_secs_u32_max_returns_cap() {
        assert_eq!(backoff_secs(u32::MAX), 600);
    }

    #[test]
    fn backoff_secs_no_overflow_for_any_u32() {
        // Large attempt counts still produce the cap.
        assert_eq!(backoff_secs(100), 600);
        assert_eq!(backoff_secs(1000), 600);
    }

    // ---- may_enqueue ----

    #[test]
    fn may_enqueue_guild_not_excluded_is_true() {
        assert!(may_enqueue(EnqueueScope::Guild, false));
    }

    #[test]
    fn may_enqueue_guild_excluded_is_false() {
        assert!(!may_enqueue(EnqueueScope::Guild, true));
    }

    #[test]
    fn may_enqueue_dm_is_always_false() {
        assert!(!may_enqueue(EnqueueScope::Dm, false));
        assert!(!may_enqueue(EnqueueScope::Dm, true));
    }

    #[test]
    fn may_enqueue_ticket_is_always_false() {
        assert!(!may_enqueue(EnqueueScope::Ticket, false));
        assert!(!may_enqueue(EnqueueScope::Ticket, true));
    }

    // ---- log_channel_usable ----

    #[test]
    fn log_channel_usable_zero_is_false() {
        assert!(!log_channel_usable(0));
    }

    #[test]
    fn log_channel_usable_nonzero_is_true() {
        assert!(log_channel_usable(1));
    }

    #[test]
    fn log_channel_usable_u64_max_is_true() {
        assert!(log_channel_usable(u64::MAX));
    }

    // ---- classify ----

    #[test]
    fn classify_transient_returns_retry_in_base() {
        let d = classify(SendFailure::Transient, 0);
        assert!(matches!(d, Disposition::RetryIn(5)));
    }

    #[test]
    fn classify_transient_returns_retry_in_backoff() {
        let d = classify(SendFailure::Transient, 3);
        assert!(matches!(d, Disposition::RetryIn(40)));
    }

    #[test]
    fn classify_rate_limited_with_retry_after_clamps() {
        // 0 -> MIN (1)
        assert!(matches!(
            classify(
                SendFailure::RateLimited {
                    retry_after_secs: Some(0)
                },
                0
            ),
            Disposition::RetryIn(1)
        ));
        // -5 -> MIN (1)
        assert!(matches!(
            classify(
                SendFailure::RateLimited {
                    retry_after_secs: Some(-5)
                },
                0
            ),
            Disposition::RetryIn(1)
        ));
        // 1 -> 1
        assert!(matches!(
            classify(
                SendFailure::RateLimited {
                    retry_after_secs: Some(1)
                },
                0
            ),
            Disposition::RetryIn(1)
        ));
        // 3600 -> 3600
        assert!(matches!(
            classify(
                SendFailure::RateLimited {
                    retry_after_secs: Some(3600)
                },
                0
            ),
            Disposition::RetryIn(3600)
        ));
        // 99999 -> MAX (3600)
        assert!(matches!(
            classify(
                SendFailure::RateLimited {
                    retry_after_secs: Some(99999)
                },
                0
            ),
            Disposition::RetryIn(3600)
        ));
        // i64::MAX -> MAX (3600)
        assert!(matches!(
            classify(
                SendFailure::RateLimited {
                    retry_after_secs: Some(i64::MAX)
                },
                0
            ),
            Disposition::RetryIn(3600)
        ));
    }

    #[test]
    fn classify_rate_limited_none_is_transient() {
        let d = classify(
            SendFailure::RateLimited {
                retry_after_secs: None,
            },
            0,
        );
        assert!(matches!(d, Disposition::RetryIn(5)));
    }

    #[test]
    fn classify_rate_limits_at_integer_extremes() {
        assert_eq!(
            classify(
                SendFailure::RateLimited {
                    retry_after_secs: Some(i64::MIN)
                },
                u32::MAX
            ),
            Disposition::RetryIn(1)
        );
        assert_eq!(
            classify(
                SendFailure::RateLimited {
                    retry_after_secs: None
                },
                u32::MAX
            ),
            Disposition::RetryIn(600)
        );
    }

    #[test]
    fn classify_forbidden_is_terminal() {
        let d = classify(SendFailure::Forbidden, 0);
        assert!(matches!(d, Disposition::Terminal(CODE_FORBIDDEN)));
    }

    #[test]
    fn classify_not_found_is_terminal() {
        let d = classify(SendFailure::NotFound, 0);
        assert!(matches!(d, Disposition::Terminal(CODE_CHANNEL_GONE)));
    }

    // ---- is_expired ----

    #[test]
    fn is_expired_at_exactly_the_limit() {
        let created_at = 1_000_000i64;
        let now = 1_000_000 + 7 * 86_400; // exactly 7 days
        assert!(is_expired(created_at, now, 7));
    }

    #[test]
    fn is_expired_one_second_before_limit() {
        let created_at = 1_000_000i64;
        let now = 1_000_000 + 7 * 86_400 - 1;
        assert!(!is_expired(created_at, now, 7));
    }

    #[test]
    fn is_expired_future_created_at_is_not_expired() {
        let created_at = 2_000_000i64;
        let now = 1_000_000i64;
        assert!(!is_expired(created_at, now, 7));
    }

    #[test]
    fn is_expired_i64_min_no_panic() {
        let created_at = i64::MIN;
        let now = 0i64;
        // elapsed = 0 - i64::MIN would overflow, but saturating gives i64::MAX
        // which is >= 7 * 86400, so it IS expired
        assert!(is_expired(created_at, now, 7));
    }

    #[test]
    fn is_expired_i64_max_now_no_panic() {
        let created_at = 0i64;
        let now = i64::MAX;
        assert!(is_expired(created_at, now, 7));
    }

    #[test]
    fn is_expired_max_age_days_zero_treated_as_min() {
        let created_at = 1_000_000i64;
        let now = 1_000_000 + 86_400; // exactly 1 day (MIN)
        assert!(is_expired(created_at, now, 0));
    }

    #[test]
    fn is_expired_at_both_timestamp_extremes_and_max_age() {
        let threshold = i64::from(u32::MAX) * 86_400;
        assert!(!is_expired(0, threshold - 1, u32::MAX));
        assert!(is_expired(0, threshold, u32::MAX));
        assert!(is_expired(i64::MIN, i64::MAX, u32::MAX));
        assert!(!is_expired(i64::MAX, i64::MIN, 1));
        assert!(!is_expired(0, 86_399, 0));
    }

    #[test]
    fn is_expired_not_expired_within_window() {
        let created_at = 1_000_000i64;
        let now = 1_000_000 + 3 * 86_400;
        assert!(!is_expired(created_at, now, 7));
    }

    #[test]
    fn is_expired_i64_max_inputs_no_overflow() {
        assert!(!is_expired(i64::MAX, i64::MAX, 7)); // no elapsed
    }

    // ---- over_row_cap ----

    #[test]
    fn over_row_cap_at_cap_minus_one_is_false() {
        assert!(!over_row_cap(9, 10));
    }

    #[test]
    fn over_row_cap_at_cap_is_true() {
        assert!(over_row_cap(10, 10));
    }

    #[test]
    fn over_row_cap_at_cap_plus_one_is_true() {
        assert!(over_row_cap(11, 10));
    }

    #[test]
    fn over_row_cap_max_rows_zero_treated_as_min() {
        assert!(!over_row_cap(9, 0));
        assert!(over_row_cap(10, 0));
    }

    #[test]
    fn over_row_cap_current_rows_zero_is_false() {
        assert!(!over_row_cap(0, 10));
    }

    #[test]
    fn over_row_cap_u32_max_is_true() {
        assert!(over_row_cap(u32::MAX, 10));
        assert!(over_row_cap(u32::MAX, u32::MAX));
        assert!(!over_row_cap(u32::MAX - 1, u32::MAX));
    }

    // ---- constants sanity ----

    #[test]
    fn constants_have_expected_values() {
        assert_eq!(MAX_PAYLOAD_BYTES, 16 * 1024);
        assert_eq!(TRUNCATION_MARKER, " [truncated]");
        assert_eq!(DEFAULT_MAX_ROWS, 500);
        assert_eq!(MIN_MAX_ROWS, 10);
        assert_eq!(MAX_MAX_ROWS, 10_000);
        assert_eq!(DEFAULT_MAX_AGE_DAYS, 7);
        assert_eq!(MIN_MAX_AGE_DAYS, 1);
        assert_eq!(MAX_MAX_AGE_DAYS, 30);
        assert_eq!(BASE_BACKOFF_SECS, 5);
        assert_eq!(MAX_BACKOFF_SECS, 600);
        assert_eq!(MIN_RETRY_AFTER_SECS, 1);
        assert_eq!(MAX_RETRY_AFTER_SECS, 3600);
        assert_eq!(CODE_FORBIDDEN, "log_forbidden");
        assert_eq!(CODE_CHANNEL_GONE, "log_channel_gone");
        assert_eq!(CODE_EXPIRED, "log_expired");
    }
}
