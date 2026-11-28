//! Pure chart helpers for stats text output.

pub const SPARK_GLYPHS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
pub const MAX_BAR_WIDTH: usize = 40;
pub const MIN_SPAN_DAYS: u32 = 1;
pub const MAX_SPAN_DAYS: u32 = 90;

/// One glyph per value. Empty slice -> "". All zero -> every glyph is '▁'. Otherwise
/// index = (value * 7 + max / 2) / max computed in u128 (rounds to nearest; u64::MAX must not overflow or panic),
/// so the largest value is always '█' and a zero is always '▁'.
pub fn sparkline(values: &[u64]) -> String {
    if values.is_empty() {
        return String::new();
    }
    let max = *values.iter().max().unwrap();
    if max == 0 {
        return SPARK_GLYPHS[0].to_string().repeat(values.len());
    }
    let max_u128 = max as u128;
    let mut s = String::with_capacity(values.len());
    for &v in values {
        let idx = ((v as u128) * 7 + max_u128 / 2) / max_u128;
        let idx = (idx as usize).min(7);
        s.push(SPARK_GLYPHS[idx]);
    }
    s
}

/// A bar of exactly `width` characters (width is first clamped to MAX_BAR_WIDTH; 0 gives ""): `filled` '█' then '░'.
/// filled = (value.min(max) * width + max / 2) / max in u128; max == 0 -> filled 0. value >= max -> all filled.
pub fn bar(value: u64, max: u64, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let clamped = width.min(MAX_BAR_WIDTH);
    if max == 0 {
        return '░'.to_string().repeat(clamped);
    }
    let filled = ((value.min(max) as u128) * (clamped as u128) + (max as u128) / 2) / (max as u128);
    let filled = filled as usize;
    let filled = filled.min(clamped);
    let empty = clamped - filled;
    format!("{}{}", "█".repeat(filled), "░".repeat(empty))
}

/// Daily totals for the `span` days ending at `today`, OLDEST FIRST, length = span clamped to MIN..=MAX_SPAN_DAYS.
/// `days` holds (day_number, count) pairs where day_number is whole days since the Unix epoch (UTC). A day inside
/// the window is the sum of every pair for it (saturating add); pairs outside the window are ignored; a missing day is 0.
/// `today` near i64::MIN or i64::MAX must not overflow or panic (use checked/saturating arithmetic).
pub fn bucket_daily(days: &[(i64, u64)], today: i64, span: u32) -> Vec<u64> {
    let span = span.clamp(MIN_SPAN_DAYS, MAX_SPAN_DAYS);
    // `today` is already a day number. Window start saturates so today near
    // i64::MIN cannot underflow or panic. Distance from that start is the index.
    let start_day = today.saturating_sub(i64::from(span) - 1);
    let mut buckets = vec![0u64; span as usize];
    for &(dn, cnt) in days {
        if dn < start_day || dn > today {
            continue;
        }
        let Some(delta) = dn.checked_sub(start_day) else {
            continue;
        };
        let Ok(idx) = usize::try_from(delta) else {
            continue;
        };
        if let Some(slot) = buckets.get_mut(idx) {
            *slot = slot.saturating_add(cnt);
        }
    }
    buckets
}

/// 0..=999 -> "0".."999". 1_000..=999_999 -> thousands with ONE decimal, truncated not rounded: 1_000 -> "1.0k",
/// 12_345 -> "12.3k", 999_999 -> "999.9k". 1_000_000.. -> millions the same way with 'M': 1_000_000 -> "1.0M",
/// 2_550_000 -> "2.5M"; u64::MAX must not panic (use the M form; keep the digits, no 'B').
pub fn format_count(n: u64) -> String {
    if n < 1_000 {
        return n.to_string();
    }
    if n < 1_000_000 {
        // thousands: truncated to one decimal
        let whole = n / 1_000;
        let frac = (n % 1_000) / 100; // truncation
        return format!("{whole}.{frac}k");
    }
    // millions
    let whole = n / 1_000_000;
    let frac = (n % 1_000_000) / 100_000; // truncation
    format!("{whole}.{frac}M")
}

/// Day number (days since the Unix epoch, UTC) of a Unix timestamp in seconds, rounding DOWN for negatives:
/// 0 -> 0, 86_399 -> 0, 86_400 -> 1, -1 -> -1, -86_400 -> -1, -86_401 -> -2. i64::MIN and i64::MAX must not panic.
pub fn day_of(unix_secs: i64) -> i64 {
    let quotient = unix_secs / 86_400;
    let remainder = unix_secs % 86_400;
    // `/` truncates toward zero. A negative remainder means the floor is one less.
    if remainder < 0 {
        quotient.saturating_sub(1)
    } else {
        quotient
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ─── sparkline ────────────────────────────────────────────────────

    #[test]
    fn sparkline_empty() {
        assert_eq!(sparkline(&[]), "");
    }

    #[test]
    fn sparkline_single_value() {
        // single non-zero -> highest glyph
        assert_eq!(sparkline(&[42]), "█");
    }

    #[test]
    fn sparkline_all_zero() {
        assert_eq!(sparkline(&[0, 0, 0]), "▁▁▁");
    }

    #[test]
    fn sparkline_max_value() {
        assert_eq!(sparkline(&[u64::MAX]), "█");
    }

    #[test]
    fn sparkline_mixed_huge_tiny() {
        let result = sparkline(&[1, u64::MAX]);
        // smallest should be ▁, largest should be █
        let chars: Vec<char> = result.chars().collect();
        assert_eq!(chars[0], '▁');
        assert_eq!(chars[1], '█');
    }

    #[test]
    fn sparkline_two_equal() {
        let r = sparkline(&[5, 5]);
        assert_eq!(r.chars().count(), 2);
        assert!(r.chars().all(|c| SPARK_GLYPHS.contains(&c)));
    }

    #[test]
    fn sparkline_all_same_nonzero() {
        let r = sparkline(&[100, 100, 100]);
        assert_eq!(r.chars().count(), 3);
        // all same value -> same glyph
        let chars: Vec<char> = r.chars().collect();
        assert_eq!(chars[0], chars[1]);
        assert_eq!(chars[1], chars[2]);
        assert_eq!(chars[0], '█');
    }

    #[test]
    fn sparkline_increasing() {
        // max = 8. Round-to-nearest indices are 1,2,3,4,4,5,6,7.
        assert_eq!(sparkline(&[1, 2, 3, 4, 5, 6, 7, 8]), "▂▃▄▅▅▆▇█");
    }

    #[test]
    fn sparkline_all_values_max() {
        let r = sparkline(&[u64::MAX, u64::MAX, u64::MAX]);
        assert_eq!(r, "█".repeat(3));
    }

    #[test]
    fn sparkline_property_length_matches() {
        // LCG-based sweep: length always equals input length
        let mut seed = 12345u64;
        for len in 0..=50 {
            let vals: Vec<u64> = (0..len)
                .map(|_| {
                    seed = seed
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    seed
                })
                .collect();
            let r = sparkline(&vals);
            assert_eq!(r.chars().count(), vals.len(), "len={}", len);
        }
    }

    #[test]
    fn sparkline_property_glyphs_from_set() {
        // LCG-based: every glyph must be in SPARK_GLYPHS
        let mut seed = 999u64;
        for _ in 0..2000 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let n = (seed % 20) as usize + 1;
            let vals: Vec<u64> = (0..n)
                .map(|_| {
                    seed = seed
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    seed
                })
                .collect();
            let r = sparkline(&vals);
            assert_eq!(r.chars().count(), vals.len());
            for c in r.chars() {
                assert!(SPARK_GLYPHS.contains(&c), "glyph {c:?} not in SPARK_GLYPHS");
            }
        }
    }

    // ─── bar ──────────────────────────────────────────────────────────

    #[test]
    fn bar_width_zero() {
        assert_eq!(bar(10, 100, 0), "");
    }

    #[test]
    fn bar_width_one() {
        assert_eq!(bar(0, 100, 1), "░");
        assert_eq!(bar(100, 100, 1), "█");
    }

    #[test]
    fn bar_width_forty() {
        let r = bar(50, 100, 40);
        assert_eq!(r.chars().count(), 40);
    }

    #[test]
    fn bar_width_fortyone() {
        // clamped to MAX_BAR_WIDTH (40)
        let r = bar(50, 100, 41);
        assert_eq!(r.chars().count(), MAX_BAR_WIDTH);
    }

    #[test]
    fn bar_width_usize_max() {
        let r = bar(50, 100, usize::MAX);
        assert_eq!(r.chars().count(), MAX_BAR_WIDTH);
    }

    #[test]
    fn bar_max_zero() {
        let r = bar(100, 0, 10);
        assert_eq!(r, "░".repeat(10));
    }

    #[test]
    fn bar_value_exceeds_max() {
        let r = bar(200, 100, 10);
        assert_eq!(r, "█".repeat(10));
    }

    #[test]
    fn bar_value_zero() {
        let r = bar(0, 100, 10);
        assert_eq!(r, "░".repeat(10));
    }

    #[test]
    fn bar_value_equals_max() {
        let r = bar(100, 100, 10);
        assert_eq!(r, "█".repeat(10));
    }

    #[test]
    fn bar_half_filled() {
        // (50 * 10 + 50) / 100 = 5 filled; width stays 10 characters.
        assert_eq!(bar(50, 100, 10), "█████░░░░░");
        // (1 * 2 + 1) / 3 = 1. Without + max/2 this is 0.
        assert_eq!(bar(1, 3, 2), "█░");
    }

    #[test]
    fn bar_u64_max_value() {
        let r = bar(u64::MAX, 1, 10);
        assert_eq!(r, "█".repeat(10));
    }

    #[test]
    fn bar_property_always_clamped_width() {
        // LCG-based: bar always returns exactly clamped width chars
        let mut seed = 777u64;
        for _ in 0..2000 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let width = (seed % 100) as usize;
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let max = seed % 1000;
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let value = seed % 2000;
            let clamped = width.min(MAX_BAR_WIDTH);
            let r = bar(value, max, width);
            assert_eq!(
                r.chars().count(),
                clamped,
                "width={width} max={max} value={value} got chars={}",
                r.chars().count()
            );
        }
    }

    // ─── bucket_daily ─────────────────────────────────────────────────

    #[test]
    fn bucket_empty_days() {
        let r = bucket_daily(&[], 0, 1);
        assert_eq!(r.len(), 1);
        assert_eq!(r, vec![0]);
    }

    #[test]
    fn bucket_span_zero_clamped_to_one() {
        let r = bucket_daily(&[], 100, 0);
        assert_eq!(r.len(), 1);
    }

    #[test]
    fn bucket_span_one() {
        let today_day = 10;
        let r = bucket_daily(&[(today_day, 5)], today_day, 1);
        assert_eq!(r, vec![5]);
    }

    #[test]
    fn bucket_span_ninety() {
        let today_day = 100i64;
        let oldest = today_day - 89;
        let r = bucket_daily(
            &[(oldest, 2), (oldest - 1, 9), (today_day, 3)],
            today_day,
            90,
        );
        assert_eq!(r.len(), 90);
        assert_eq!(r[0], 2);
        assert_eq!(r[89], 3);
    }

    #[test]
    fn bucket_span_ninetyone_clamped_to_ninety() {
        let r = bucket_daily(&[], 100, 91);
        assert_eq!(r.len(), MAX_SPAN_DAYS as usize);
    }

    #[test]
    fn bucket_span_u32_max_clamped() {
        let r = bucket_daily(&[], 100, u32::MAX);
        assert_eq!(r.len(), MAX_SPAN_DAYS as usize);
    }

    #[test]
    fn bucket_duplicates_summed() {
        let today_day = 10;
        let days = vec![(today_day, 3), (today_day, 4)];
        let r = bucket_daily(&days, today_day, 1);
        assert_eq!(r, vec![7]);
    }

    #[test]
    fn bucket_out_of_window_ignored() {
        // today = day 100, span = 10 => window [91, 100], oldest first.
        let days = vec![(0, 999), (90, 8), (91, 3), (100, 4), (101, 7)];
        let r = bucket_daily(&days, 100, 10);
        let mut expected = vec![0u64; 10];
        expected[0] = 3;
        expected[9] = 4;
        assert_eq!(r, expected);
    }

    #[test]
    fn bucket_today_i64_min() {
        // today is the day number, not a timestamp. span 1: only that day counts.
        let today = i64::MIN;
        let r = bucket_daily(&[(today, 4), (today + 1, 9)], today, 1);
        assert_eq!(r, vec![4]);
    }

    #[test]
    fn bucket_today_i64_min_span_90() {
        // span 90 ending at i64::MIN: start saturates at i64::MIN (no underflow, no panic).
        // The only representable day is today, at index 0 (distance from the saturated start).
        // today+1 is outside the end and does not count.
        let today = i64::MIN;
        let r = bucket_daily(&[(today, 4), (today + 1, 9)], today, 90);
        let mut expected = vec![0u64; 90];
        expected[0] = 4;
        assert_eq!(r, expected);
    }

    #[test]
    fn bucket_today_i64_max() {
        let today = i64::MAX;
        let r = bucket_daily(&[(today, 3), (today - 1, 8)], today, 1);
        assert_eq!(r, vec![3]);
    }

    #[test]
    fn bucket_today_i64_max_span_90() {
        // span 90 ending at i64::MAX: [MAX-89, MAX]. Both edges count.
        // One day before the start does not. No day exists after i64::MAX.
        let today = i64::MAX;
        let oldest = today - 89;
        let r = bucket_daily(&[(oldest - 1, 9), (oldest, 2), (today, 5)], today, 90);
        let mut expected = vec![0u64; 90];
        expected[0] = 2;
        expected[89] = 5;
        assert_eq!(r, expected);
    }

    #[test]
    fn bucket_exact_edges_count_outside_does_not() {
        // A pair at exactly today and exactly today-(span-1) counts.
        // One day outside either end does not.
        let today = 40i64;
        let span = 7u32;
        let oldest = today - (i64::from(span) - 1);
        let days = vec![(oldest - 1, 100), (oldest, 3), (today, 8), (today + 1, 100)];
        let r = bucket_daily(&days, today, span);
        let mut expected = vec![0u64; span as usize];
        expected[0] = 3;
        expected[span as usize - 1] = 8;
        assert_eq!(r, expected);
    }

    #[test]
    fn bucket_negative_today_floor_day() {
        // today is a day number. Negative days are not re-floored here; day_of is separate.
        assert_eq!(bucket_daily(&[(-1, 7), (0, 9)], -1, 1), vec![7]);
        // Same case as timestamp -86_400, whose day number is -1: day -2 is outside.
        assert_eq!(bucket_daily(&[(-1, 6), (-2, 1)], -1, 1), vec![6]);
        // Same case as timestamp -86_401, whose day number is -2. span 2 => days [-3, -2].
        assert_eq!(
            bucket_daily(&[(-3, 3), (-2, 4), (-1, 9)], -2, 2),
            vec![3, 4]
        );
    }

    #[test]
    fn bucket_multiple_days_with_gaps() {
        // today = day 5, span = 3 => days [3, 4, 5], oldest first.
        let days = vec![(3, 10), (5, 20)];
        let r = bucket_daily(&days, 5, 3);
        assert_eq!(r, vec![10, 0, 20]);
    }

    #[test]
    fn bucket_saturating_add() {
        let today_day = 5;
        let days = vec![(today_day, u64::MAX), (today_day, 1)];
        let r = bucket_daily(&days, today_day, 1);
        assert_eq!(r, vec![u64::MAX]);
    }

    #[test]
    fn bucket_property_length_equals_clamped_span() {
        // LCG-based: bucket_daily length always equals clamped span
        let mut seed = 42u64;
        for _ in 0..2000 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let span = seed;
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let today = seed as i64;
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let n_pairs = (seed % 10) as usize;
            let days: Vec<(i64, u64)> = (0..n_pairs)
                .map(|_| {
                    seed = seed
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    let dn = seed as i64;
                    seed = seed
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    let cnt = seed;
                    (dn, cnt)
                })
                .collect();
            let clamped_span = (span as u32).clamp(MIN_SPAN_DAYS, MAX_SPAN_DAYS);
            let r = bucket_daily(&days, today, span as u32);
            assert_eq!(
                r.len(),
                clamped_span as usize,
                "span={span} today={today} pairs={n_pairs} got len={}",
                r.len()
            );
        }
    }

    // ─── format_count ─────────────────────────────────────────────────

    #[test]
    fn format_zero() {
        assert_eq!(format_count(0), "0");
    }

    #[test]
    fn format_999() {
        assert_eq!(format_count(999), "999");
    }

    #[test]
    fn format_1000() {
        assert_eq!(format_count(1_000), "1.0k");
    }

    #[test]
    fn format_12_345() {
        assert_eq!(format_count(12_345), "12.3k");
    }

    #[test]
    fn format_999_999() {
        assert_eq!(format_count(999_999), "999.9k");
    }

    #[test]
    fn format_1_000_000() {
        assert_eq!(format_count(1_000_000), "1.0M");
    }

    #[test]
    fn format_2_550_000() {
        assert_eq!(format_count(2_550_000), "2.5M");
    }

    #[test]
    fn format_u64_max() {
        assert_eq!(format_count(u64::MAX), "18446744073709.5M");
    }

    #[test]
    fn format_count_truncation_not_rounding() {
        // 1_999 -> "1.9k" not "2.0k" (truncated, not rounded)
        assert_eq!(format_count(1_999), "1.9k");
        // 1_099 -> "1.0k" not "1.1k"
        assert_eq!(format_count(1_099), "1.0k");
        // 2.59M truncated is 2.5M, not 2.6M. No billions suffix.
        assert_eq!(format_count(2_599_999), "2.5M");
        assert_eq!(format_count(1_000_000_000), "1000.0M");
    }

    // ─── day_of ───────────────────────────────────────────────────────

    #[test]
    fn day_of_zero() {
        assert_eq!(day_of(0), 0);
    }

    #[test]
    fn day_of_86399() {
        assert_eq!(day_of(86_399), 0);
    }

    #[test]
    fn day_of_86400() {
        assert_eq!(day_of(86_400), 1);
    }

    #[test]
    fn day_of_minus_one() {
        assert_eq!(day_of(-1), -1);
    }

    #[test]
    fn day_of_minus_86400() {
        assert_eq!(day_of(-86_400), -1);
    }

    #[test]
    fn day_of_minus_86401() {
        assert_eq!(day_of(-86_401), -2);
    }

    #[test]
    fn day_of_i64_min() {
        assert_eq!(day_of(i64::MIN), -106_751_991_167_301);
    }

    #[test]
    fn day_of_i64_max() {
        assert_eq!(day_of(i64::MAX), 106_751_991_167_300);
    }

    #[test]
    fn day_of_positive() {
        assert_eq!(day_of(172_800), 2);
    }

    // ─── Mutation tests ───────────────────────────────────────────────
    // These verify that the test suite catches common implementation bugs.
    // Each comment says which mutation we are checking for.

    #[test]
    fn mutation_sparkline_all_zero_still_returns_glyphs() {
        // Rounding removed (no + max/2): (1*7)/8 = 0 → '▁', not '▂'.
        assert_eq!(sparkline(&[1, 8]), "▂█");
        assert_eq!(sparkline(&[0, 5, 0]), "▁█▁");
    }

    #[test]
    fn mutation_bar_clamp_applied() {
        // Clamp removed would keep width 41 and usize::MAX.
        assert_eq!(bar(50, 100, 41).chars().count(), MAX_BAR_WIDTH);
        assert_eq!(bar(50, 100, usize::MAX).chars().count(), MAX_BAR_WIDTH);
    }

    #[test]
    fn mutation_bucket_window_boundary() {
        // Window off by one, or newest-first, fails this oldest-first [8, 9, 10].
        let days = vec![(7, 1), (8, 42), (10, 9), (11, 5)];
        let r = bucket_daily(&days, 10, 3);
        assert_eq!(r, vec![42, 0, 9]);
    }
}
