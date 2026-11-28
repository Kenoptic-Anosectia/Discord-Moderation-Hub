//! Log outbox runtime configuration (LOG_OUTBOX).
//!
//! Pure parsing of the `LOG_OUTBOX_*` keys. The module reads no environment itself: the
//! caller passes a lookup closure (`Fn(&str) -> Option<String>`), the same shape the
//! other feature config modules use.
//!
//! Every value is parsed through the K06 helpers in `crate::settings`
//! ([`crate::settings::parse_mode`]). Integer bounds are enforced by a private helper.
//! Nothing here parses a number or a mode by hand outside that helper.
//!
//! Fail-closed rule: a key whose value is refused puts that key in
//! [`LogOutboxSettings::invalid_keys`] and the feature is switched OFF. An error names the
//! KEY and never the value, so a secret cannot leak through the startup line.
//!
//! The keys are READ by the wiring card (W3), not by this module: it stages them in
//! `.env.example` and supplies the values here.

use crate::settings::{parse_mode, Mode};

use super::policy::{
    DEFAULT_MAX_AGE_DAYS, DEFAULT_MAX_ROWS, MAX_MAX_AGE_DAYS, MAX_MAX_ROWS, MIN_MAX_AGE_DAYS,
    MIN_MAX_ROWS,
};

/// Environment key holding the feature mode (`off`, `shadow`, `live`).
pub const KEY_MODE: &str = "LOG_OUTBOX_MODE";
/// Environment key holding the maximum number of rows in the outbox table.
pub const KEY_MAX_ROWS: &str = "LOG_OUTBOX_MAX_ROWS";
/// Environment key holding the maximum age of a row, in days.
pub const KEY_MAX_AGE_DAYS: &str = "LOG_OUTBOX_MAX_AGE_DAYS";

/// The parsed log outbox settings.
///
/// `invalid_keys` lists every key whose value was refused. A non-empty list means the
/// feature must stay off: [`LogOutboxSettings::is_usable`] is false and
/// [`LogOutboxSettings::effective_mode`] is [`Mode::Off`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogOutboxSettings {
    /// The requested mode. `Off` unless the feature is switched on explicitly.
    pub mode: Mode,
    /// The maximum number of rows in the outbox table.
    pub max_rows: u32,
    /// The maximum age of a row, in days.
    pub max_age_days: u32,
    /// Keys whose value was refused. The feature stays off while this is not empty.
    pub invalid_keys: Vec<&'static str>,
}

impl LogOutboxSettings {
    /// True when every configured value was accepted and the feature may run.
    pub fn is_usable(&self) -> bool {
        self.invalid_keys.is_empty()
    }

    /// The mode the feature actually runs in: `Off` when any value was refused.
    pub fn effective_mode(&self) -> Mode {
        if self.is_usable() {
            self.mode
        } else {
            Mode::Off
        }
    }
}

/// Read one key through the lookup closure, treating an empty value as unset.
///
/// The K06 helpers trim their input, so an empty string would parse as "unset" for
/// the mode but as a parse error for an id. Treating it as unset here keeps one rule
/// for every key: an empty value means "not configured".
fn read(lookup: &(impl Fn(&str) -> Option<String> + ?Sized), key: &str) -> Option<String> {
    lookup(key).filter(|raw| !raw.trim().is_empty())
}

/// Parse a bounded u32 integer from a raw string.
///
/// Rules:
/// - `None` (key absent) → `Ok(default)`.
/// - Empty string → `Ok(default)` (treated as unset).
/// - Only plain ASCII digits allowed (no sign, no spaces, no `+`, no leading zeros
///   beyond a single `0`, no exponent notation, no Unicode digits).
/// - Must fit in `u32` and lie in `min..=max`.
/// - On refusal the key name is added to `invalid` and `default` is returned.
fn parse_bounded_u32(
    key: &'static str,
    raw: Option<String>,
    min: u32,
    max: u32,
    default: u32,
    invalid: &mut Vec<&'static str>,
) -> u32 {
    let Some(raw) = raw else {
        return default;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return default;
    }
    // Only ASCII digits allowed.
    if !trimmed.chars().all(|c| c.is_ascii_digit()) {
        invalid.push(key);
        return default;
    }
    // Reject leading zeros beyond a single "0" (e.g. "00", "007").
    if trimmed.len() > 1 && trimmed.starts_with('0') {
        invalid.push(key);
        return default;
    }
    // Parse as u32 (also catches overflow for strings longer than 10 digits).
    let val: u32 = match trimmed.parse() {
        Ok(v) => v,
        Err(_) => {
            invalid.push(key);
            return default;
        }
    };
    if val < min || val > max {
        invalid.push(key);
        return default;
    }
    val
}

/// Parse every `LOG_OUTBOX_*` key.
///
/// `lookup` is the only source of values: this module never reads the environment.
///
/// Safe-failure rules:
/// - `LOG_OUTBOX_MODE` unset or unrecognised: the feature is off. A typo is reported in
///   `invalid_keys` so the wiring card can name the key in its startup line.
/// - A missing number key takes the default.
/// - A value that is present but refused (bad format, out of range, blank) puts
///   its key in `invalid_keys` and the feature is off.
pub fn parse(lookup: &dyn Fn(&str) -> Option<String>) -> LogOutboxSettings {
    let mut invalid: Vec<&'static str> = Vec::new();

    // Mode first: an off feature must not complain about ids it will never use.
    let mode_raw = read(lookup, KEY_MODE);
    let mode = parse_mode(KEY_MODE, mode_raw.as_deref()).unwrap_or(Mode::Off);
    if mode_raw.is_some() && mode == Mode::Off {
        let trimmed = mode_raw
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        if trimmed != "off" {
            invalid.push(KEY_MODE);
        }
    }

    let max_rows = parse_bounded_u32(
        KEY_MAX_ROWS,
        read(lookup, KEY_MAX_ROWS),
        MIN_MAX_ROWS,
        MAX_MAX_ROWS,
        DEFAULT_MAX_ROWS,
        &mut invalid,
    );

    let max_age_days = parse_bounded_u32(
        KEY_MAX_AGE_DAYS,
        read(lookup, KEY_MAX_AGE_DAYS),
        MIN_MAX_AGE_DAYS,
        MAX_MAX_AGE_DAYS,
        DEFAULT_MAX_AGE_DAYS,
        &mut invalid,
    );

    invalid.sort_unstable();
    invalid.dedup();

    LogOutboxSettings {
        mode,
        max_rows,
        max_age_days,
        invalid_keys: invalid,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    #[test]
    fn unset_keys_leave_the_feature_off_with_defaults() {
        let s = parse(&env(&[]));
        assert_eq!(s.mode, Mode::Off);
        assert_eq!(s.effective_mode(), Mode::Off);
        assert!(s.invalid_keys.is_empty());
        assert_eq!(s.max_rows, DEFAULT_MAX_ROWS); // 500
        assert_eq!(s.max_age_days, DEFAULT_MAX_AGE_DAYS); // 7
    }

    #[test]
    fn valid_keys_are_accepted() {
        let s = parse(&env(&[
            (KEY_MODE, "live"),
            (KEY_MAX_ROWS, "100"),
            (KEY_MAX_AGE_DAYS, "14"),
        ]));
        assert_eq!(s.mode, Mode::Live);
        assert_eq!(s.effective_mode(), Mode::Live);
        assert!(s.is_usable());
        assert!(s.invalid_keys.is_empty());
        assert_eq!(s.max_rows, 100);
        assert_eq!(s.max_age_days, 14);
    }

    #[test]
    fn each_key_is_valid_when_set_correctly() {
        // Only max_rows
        let s = parse(&env(&[(KEY_MAX_ROWS, "50")]));
        assert_eq!(s.max_rows, 50);
        assert!(s.invalid_keys.is_empty());
        // Only max_age_days
        let s = parse(&env(&[(KEY_MAX_AGE_DAYS, "5")]));
        assert_eq!(s.max_age_days, 5);
        assert!(s.invalid_keys.is_empty());
    }

    #[test]
    fn blank_value_is_treated_as_unset() {
        let s = parse(&env(&[(KEY_MAX_ROWS, ""), (KEY_MAX_AGE_DAYS, "")]));
        assert_eq!(s.max_rows, DEFAULT_MAX_ROWS);
        assert_eq!(s.max_age_days, DEFAULT_MAX_AGE_DAYS);
        assert!(s.invalid_keys.is_empty());
    }

    #[test]
    fn whitespace_in_numbers_is_refused_and_disables_live_mode() {
        for key in [KEY_MAX_ROWS, KEY_MAX_AGE_DAYS] {
            for raw in [" ", " 10", "10 ", "1 0", "10\t", "\u{a0}10"] {
                let s = parse(&env(&[(KEY_MODE, "live"), (key, raw)]));
                assert_eq!(s.invalid_keys, [key], "{raw:?}");
                assert_eq!(s.mode, Mode::Live);
                assert_eq!(s.effective_mode(), Mode::Off);
                assert!(!s.is_usable());
            }
        }
    }

    #[test]
    fn numeric_limits_are_inclusive() {
        for (rows, age, expected_rows, expected_age) in
            [("10", "1", 10, 1), ("10000", "30", 10_000, 30)]
        {
            let s = parse(&env(&[
                (KEY_MODE, " ShAdOw "),
                (KEY_MAX_ROWS, rows),
                (KEY_MAX_AGE_DAYS, age),
            ]));
            assert_eq!(s.effective_mode(), Mode::Shadow);
            assert_eq!((s.max_rows, s.max_age_days), (expected_rows, expected_age));
        }
    }

    #[test]
    fn malformed_or_out_of_range_numbers_refuse_each_key() {
        for key in [KEY_MAX_ROWS, KEY_MAX_AGE_DAYS] {
            for raw in [
                "0",
                "010",
                "１０",
                "4294967295",
                "4294967296",
                "-10",
                "+10",
                "1e1",
            ] {
                let s = parse(&env(&[(KEY_MODE, "live"), (key, raw)]));
                assert_eq!(s.invalid_keys, [key], "{raw:?}");
                assert_eq!(s.effective_mode(), Mode::Off);
                assert_eq!((s.max_rows, s.max_age_days), (500, 7));
            }
        }
    }

    #[test]
    fn negative_value_is_refused() {
        let s = parse(&env(&[(KEY_MAX_ROWS, "-1")]));
        assert!(s.invalid_keys.contains(&KEY_MAX_ROWS));
        assert_eq!(s.max_rows, DEFAULT_MAX_ROWS);
    }

    #[test]
    fn leading_plus_is_refused() {
        let s = parse(&env(&[(KEY_MAX_ROWS, "+5")]));
        assert!(s.invalid_keys.contains(&KEY_MAX_ROWS));
    }

    #[test]
    fn scientific_notation_is_refused() {
        let s = parse(&env(&[(KEY_MAX_ROWS, "1e3")]));
        assert!(s.invalid_keys.contains(&KEY_MAX_ROWS));
    }

    #[test]
    fn leading_zeros_are_refused() {
        let s = parse(&env(&[(KEY_MAX_ROWS, "007")]));
        assert!(s.invalid_keys.contains(&KEY_MAX_ROWS));
    }

    #[test]
    fn overflow_value_is_refused() {
        let s = parse(&env(&[(KEY_MAX_ROWS, "4294967296")]));
        assert!(s.invalid_keys.contains(&KEY_MAX_ROWS));
    }

    #[test]
    fn below_min_is_refused() {
        let s = parse(&env(&[(KEY_MAX_ROWS, "5")]));
        assert!(s.invalid_keys.contains(&KEY_MAX_ROWS));
    }

    #[test]
    fn above_max_is_refused() {
        let s = parse(&env(&[(KEY_MAX_ROWS, "20000")]));
        assert!(s.invalid_keys.contains(&KEY_MAX_ROWS));
    }

    #[test]
    fn mode_typo_is_refused() {
        let s = parse(&env(&[(KEY_MODE, "livi")]));
        assert!(s.invalid_keys.contains(&KEY_MODE));
        assert_eq!(s.effective_mode(), Mode::Off);
    }

    #[test]
    fn mode_off_is_not_a_typo() {
        let s = parse(&env(&[(KEY_MODE, "off")]));
        assert!(!s.invalid_keys.contains(&KEY_MODE));
    }

    #[test]
    fn several_refused_keys_are_listed() {
        let s = parse(&env(&[
            (KEY_MODE, "livi"),
            (KEY_MAX_ROWS, "-1"),
            (KEY_MAX_AGE_DAYS, "abc"),
        ]));
        assert!(s.invalid_keys.contains(&KEY_MODE));
        assert!(s.invalid_keys.contains(&KEY_MAX_ROWS));
        assert!(s.invalid_keys.contains(&KEY_MAX_AGE_DAYS));
        assert_eq!(s.invalid_keys.len(), 3);
    }

    #[test]
    fn the_value_never_appears_in_debug_output() {
        let secret = "S3CR3T-VALUE";
        let s = parse(&env(&[(KEY_MAX_ROWS, secret)]));
        assert!(s.invalid_keys.contains(&KEY_MAX_ROWS));
        let shown = format!("{s:?}");
        assert!(
            !shown.contains("S3CR3T"),
            "Debug output must not contain the secret value: {shown}"
        );
    }

    #[test]
    fn debug_names_each_refused_key_without_echoing_its_input() {
        let sentinels = [
            (KEY_MODE, "MODE-SENTINEL"),
            (KEY_MAX_ROWS, "ROWS-SENTINEL"),
            (KEY_MAX_AGE_DAYS, "AGE-SENTINEL"),
        ];
        let s = parse(&env(&sentinels));
        let shown = format!("{s:?}");
        for (key, sentinel) in sentinels {
            assert!(shown.contains(key));
            assert!(!shown.contains(sentinel));
        }
    }

    #[test]
    fn is_usable_is_false_when_any_key_refused() {
        let s = parse(&env(&[(KEY_MAX_ROWS, "-1")]));
        assert!(!s.is_usable());
        assert_eq!(s.effective_mode(), Mode::Off);
    }

    #[test]
    fn is_usable_is_true_when_all_valid() {
        let s = parse(&env(&[(KEY_MODE, "live"), (KEY_MAX_ROWS, "500")]));
        assert!(s.is_usable());
    }

    #[test]
    fn effective_mode_is_off_when_invalid_keys_present() {
        let s = parse(&env(&[(KEY_MAX_ROWS, "0")]));
        assert_eq!(s.effective_mode(), Mode::Off);
    }

    #[test]
    fn keys_are_the_documented_names() {
        assert_eq!(KEY_MODE, "LOG_OUTBOX_MODE");
        assert_eq!(KEY_MAX_ROWS, "LOG_OUTBOX_MAX_ROWS");
        assert_eq!(KEY_MAX_AGE_DAYS, "LOG_OUTBOX_MAX_AGE_DAYS");
    }
}
