//! Stats command configuration (ST2).
//!
//! Pure parsing of the `STATS_*` keys. This module reads no environment: the caller
//! passes a lookup closure, the same shape as [`crate::bump::config::bump_settings`].
//! A refused value is recorded as the key name only, never the value.

use crate::settings::{parse_mode, Mode};

/// Environment key for the feature mode (`off`, `shadow`, `live`).
pub const KEY_MODE: &str = "STATS_MODE";
/// Environment key for who may view another member (`staff` or `everyone`).
pub const KEY_OTHERS: &str = "STATS_OTHERS_VISIBLE_TO";
/// Environment key for the default span in days.
pub const KEY_DAYS: &str = "STATS_DEFAULT_DAYS";

/// Default span when the days key is unset or refused.
pub const DEFAULT_DAYS: u32 = 30;
/// Smallest accepted default span.
pub const MIN_DAYS: u32 = 1;
/// Largest accepted default span.
pub const MAX_DAYS: u32 = 90;

/// Who may look up another member. Anything other than `everyone` is staff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OthersVisibleTo {
    /// Only staff may view another member. This is the refusing default.
    Staff,
    /// Any member of the home guild may view another member.
    Everyone,
}

/// Parsed stats settings.
///
/// `invalid_keys` names every key whose value was refused. It never holds the value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatsSettings {
    /// Requested mode. Unset or unrecognised is [`Mode::Off`].
    pub mode: Mode,
    /// Who may view another member. A refused value is [`OthersVisibleTo::Staff`].
    pub others_visible_to: OthersVisibleTo,
    /// Default span in days, already in 1..=90.
    pub default_days: u32,
    /// Keys whose value was refused. Names only.
    pub invalid_keys: Vec<&'static str>,
}

impl StatsSettings {
    /// True when every present value was accepted.
    pub fn is_usable(&self) -> bool {
        self.invalid_keys.is_empty()
    }

    /// The mode commands actually run in.
    ///
    /// Off when the mode is off. A refused days or others value does not by itself
    /// switch the mode off: those fields already hold the refusing defaults.
    pub fn effective_mode(&self) -> Mode {
        self.mode
    }
}

fn present(lookup: &impl Fn(&str) -> Option<String>, key: &str) -> Option<String> {
    lookup(key).filter(|raw| !raw.trim().is_empty())
}

/// Parse every `STATS_*` key this card owns.
///
/// `lookup` is the only source of values. Safe-failure:
/// - `STATS_MODE` unset or unrecognised: off. A present typo names the key.
/// - `STATS_OTHERS_VISIBLE_TO` unset: staff. Anything other than `staff` or
///   `everyone` (trimmed, any case) is staff and names the key.
/// - `STATS_DEFAULT_DAYS` unset: 30. A present value outside 1..=90, or not a
///   plain decimal without a leading zero, is 30 and names the key.
pub fn parse(lookup: impl Fn(&str) -> Option<String>) -> StatsSettings {
    let mut invalid: Vec<&'static str> = Vec::new();

    let mode_raw = present(&lookup, KEY_MODE);
    let mode = parse_mode(KEY_MODE, mode_raw.as_deref()).unwrap_or(Mode::Off);
    if mode_raw.is_some() && mode == Mode::Off {
        let trimmed = mode_raw.as_deref().unwrap_or_default().trim();
        if !trimmed.eq_ignore_ascii_case("off") {
            invalid.push(KEY_MODE);
        }
    }

    let others_visible_to = match present(&lookup, KEY_OTHERS) {
        None => OthersVisibleTo::Staff,
        Some(raw) => match raw.trim().to_lowercase().as_str() {
            "staff" => OthersVisibleTo::Staff,
            "everyone" => OthersVisibleTo::Everyone,
            _ => {
                invalid.push(KEY_OTHERS);
                OthersVisibleTo::Staff
            }
        },
    };

    let default_days = match present(&lookup, KEY_DAYS) {
        None => DEFAULT_DAYS,
        Some(raw) => match parse_days(raw.trim()) {
            Some(days) => days,
            None => {
                invalid.push(KEY_DAYS);
                DEFAULT_DAYS
            }
        },
    };

    StatsSettings {
        mode,
        others_visible_to,
        default_days,
        invalid_keys: invalid,
    }
}

/// Plain decimal in 1..=90, no sign and no leading zero.
fn parse_days(raw: &str) -> Option<u32> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if raw.len() > 1 && raw.starts_with('0') {
        return None;
    }
    let value = raw.parse::<u32>().ok()?;
    if (MIN_DAYS..=MAX_DAYS).contains(&value) {
        Some(value)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        }
    }

    fn shown(settings: &StatsSettings) -> String {
        format!("{settings:?}")
    }

    #[test]
    fn unset_keys_are_off_staff_and_30() {
        let settings = parse(env(&[]));
        assert_eq!(settings.mode, Mode::Off);
        assert_eq!(settings.effective_mode(), Mode::Off);
        assert_eq!(settings.others_visible_to, OthersVisibleTo::Staff);
        assert_eq!(settings.default_days, 30);
        assert!(settings.invalid_keys.is_empty());
        assert!(settings.is_usable());
    }

    #[test]
    fn explicit_off_is_not_an_invalid_key() {
        let settings = parse(env(&[(KEY_MODE, "off")]));
        assert_eq!(settings.mode, Mode::Off);
        assert!(
            settings.invalid_keys.is_empty(),
            "{:?}",
            settings.invalid_keys
        );
    }

    #[test]
    fn parses_shadow_live_everyone_and_a_span() {
        let shadow = parse(env(&[(KEY_MODE, "shadow")]));
        assert_eq!(shadow.mode, Mode::Shadow);
        assert!(shadow.invalid_keys.is_empty());
        let live = parse(env(&[
            (KEY_MODE, "live"),
            (KEY_OTHERS, "everyone"),
            (KEY_DAYS, "14"),
        ]));
        assert_eq!(live.mode, Mode::Live);
        assert_eq!(live.effective_mode(), Mode::Live);
        assert_eq!(live.others_visible_to, OthersVisibleTo::Everyone);
        assert_eq!(live.default_days, 14);
        assert!(live.is_usable());
    }

    #[test]
    fn trim_and_case_are_accepted() {
        let settings = parse(env(&[
            (KEY_MODE, "  LIVE "),
            (KEY_OTHERS, " Staff "),
            (KEY_DAYS, " 90 "),
        ]));
        assert_eq!(settings.mode, Mode::Live);
        assert_eq!(settings.others_visible_to, OthersVisibleTo::Staff);
        assert_eq!(settings.default_days, 90);
        assert!(
            settings.invalid_keys.is_empty(),
            "{:?}",
            settings.invalid_keys
        );
    }

    #[test]
    fn empty_string_is_unset() {
        let settings = parse(env(&[(KEY_MODE, "  "), (KEY_OTHERS, ""), (KEY_DAYS, "\t")]));
        assert_eq!(settings.mode, Mode::Off);
        assert_eq!(settings.others_visible_to, OthersVisibleTo::Staff);
        assert_eq!(settings.default_days, 30);
        assert!(
            settings.invalid_keys.is_empty(),
            "{:?}",
            settings.invalid_keys
        );
    }

    #[test]
    fn unrecognised_mode_is_off_and_names_the_key_only() {
        let secret = "MODE_SECRET_ZZZ_91";
        let settings = parse(env(&[(KEY_MODE, secret)]));
        assert_eq!(settings.mode, Mode::Off);
        assert_eq!(settings.effective_mode(), Mode::Off);
        assert_eq!(settings.invalid_keys, vec![KEY_MODE]);
        assert!(!shown(&settings).contains(secret), "{}", shown(&settings));
        assert!(!shown(&settings).contains("91"), "{}", shown(&settings));
    }

    #[test]
    fn others_typo_is_staff_and_names_the_key_only() {
        let secret = "OTHERS_SECRET_ZZZ_77";
        let settings = parse(env(&[(KEY_MODE, "live"), (KEY_OTHERS, secret)]));
        assert_eq!(settings.mode, Mode::Live);
        assert_eq!(settings.others_visible_to, OthersVisibleTo::Staff);
        assert_eq!(settings.invalid_keys, vec![KEY_OTHERS]);
        assert!(!shown(&settings).contains(secret), "{}", shown(&settings));
        assert!(!shown(&settings).contains("77"), "{}", shown(&settings));
    }

    #[test]
    fn bad_days_use_30_and_name_the_key_only() {
        let secrets = [
            "0",
            "91",
            "00",
            "08",
            "30x",
            "+30",
            "-1",
            "3 0",
            "1e2",
            "３０",
            "999999999999",
        ];
        for secret in secrets {
            let settings = parse(env(&[(KEY_DAYS, secret)]));
            assert_eq!(settings.default_days, 30, "{secret}");
            assert_eq!(settings.invalid_keys, vec![KEY_DAYS], "{secret}");
            let text = shown(&settings);
            assert!(
                !text.contains(&format!("\"{secret}\"")),
                "{secret} quoted in {text}"
            );
            // "0" is a substring of the default 30. A quoted value is the leak.
            let benign = ["30", "Off", "Staff", KEY_DAYS];
            if benign.iter().all(|part| !part.contains(secret)) {
                assert!(!text.contains(secret), "{secret} in {text}");
            }
        }
    }

    #[test]
    fn days_bounds_accept_1_and_90_only() {
        let low = parse(env(&[(KEY_DAYS, "1")]));
        let high = parse(env(&[(KEY_DAYS, "90")]));
        assert_eq!(low.default_days, 1);
        assert_eq!(high.default_days, 90);
        assert!(low.invalid_keys.is_empty());
        assert!(high.invalid_keys.is_empty());
    }

    #[test]
    fn several_bad_keys_are_all_named_and_values_stay_out() {
        let settings = parse(env(&[
            (KEY_MODE, "sometimes"),
            (KEY_OTHERS, "world"),
            (KEY_DAYS, "abc"),
        ]));
        assert_eq!(settings.mode, Mode::Off);
        assert_eq!(settings.others_visible_to, OthersVisibleTo::Staff);
        assert_eq!(settings.default_days, 30);
        assert_eq!(settings.invalid_keys, vec![KEY_MODE, KEY_OTHERS, KEY_DAYS]);
        let text = shown(&settings);
        assert!(!text.contains("sometimes"), "{text}");
        assert!(!text.contains("world"), "{text}");
        assert!(!text.contains("abc"), "{text}");
    }
}
