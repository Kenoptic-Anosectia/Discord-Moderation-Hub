//! Moderation command configuration (MO2).
//!
//! Pure parsing of the `MODERATION_*` keys. The module reads no environment itself: the
//! caller passes a lookup closure (`Fn(&str) -> Option<String>`), the same shape the
//! other feature config modules use (`bump::config`, `embeds::config`).
//!
//! Every value is parsed through the K06 helpers in `crate::settings`
//! ([`settings::parse_mode`], [`settings::parse_id_list`]). Nothing here parses a mode
//! or an id list by hand.
//!
//! Fail-closed rule: a key whose value is refused puts that key in
//! [`ModerationSettings::invalid_keys`] and the feature is switched OFF. An error names
//! the KEY and never the value, so a secret cannot leak through the startup line.
//!
//! The keys are READ by the wiring card (W5), not by this module: it stages them in
//! `.env.example` and supplies the values here.

use crate::settings::{parse_id_list, parse_mode, Mode};

/// Environment key holding the feature mode (`off`, `shadow`, `live`).
pub const KEY_MODE: &str = "MODERATION_MODE";
/// Environment key holding the comma-separated ids of the roles that count as staff.
pub const KEY_STAFF_ROLE_IDS: &str = "MOD_STAFF_ROLE_IDS";
/// Environment key holding whether a reason is required (`true` by default).
pub const KEY_REASON_REQUIRED: &str = "MOD_REASON_REQUIRED";

/// The default of [`KEY_REASON_REQUIRED`]: a reason is required unless the key says
/// otherwise.
pub const DEFAULT_REASON_REQUIRED: bool = true;

/// The parsed moderation settings.
///
/// `invalid_keys` lists every key whose value was refused. A non-empty list means the
/// feature must stay off: [`ModerationSettings::is_usable`] is false and
/// [`ModerationSettings::effective_mode`] is [`Mode::Off`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModerationSettings {
    /// The requested mode. `Off` unless the feature is switched on explicitly.
    pub mode: Mode,
    /// The roles whose holders are staff. Empty means only the guild owner is staff.
    pub staff_role_ids: Vec<u64>,
    /// Whether an acting command needs a non-empty reason.
    pub reason_required: bool,
    /// Keys whose value was refused. The feature stays off while this is not empty.
    pub invalid_keys: Vec<&'static str>,
}

impl ModerationSettings {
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
/// The K06 helpers trim their input, so an empty string would parse as "unset" for the
/// mode but as an empty id list for the roles. Treating it as unset here keeps one rule
/// for every key: an empty value means "not configured".
fn read(lookup: &impl Fn(&str) -> Option<String>, key: &str) -> Option<String> {
    lookup(key).filter(|raw| !raw.trim().is_empty())
}

/// Parse a boolean value: only `true` and `false` (case-insensitive, trimmed).
///
/// Anything else is a refused value, not a default: the key is named and the feature
/// goes off.
fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// Parse every `MODERATION_*` key.
///
/// `lookup` is the only source of values: this module never reads the environment.
///
/// Safe-failure rules:
/// - `MODERATION_MODE` unset: the feature is off. A value that is present but is
///   neither `off`, `shadow` nor `live` is a typo: the key is named and the feature
///   is off.
/// - `MOD_STAFF_ROLE_IDS` unset: no staff role is configured, so only the guild owner
///   may act. A value that is present but refused (a bad id, an empty entry) names the
///   key and switches the feature off.
/// - `MOD_REASON_REQUIRED` unset: the reason is required. A value that is present but
///   is neither `true` nor `false` names the key and switches the feature off.
pub fn moderation_settings(lookup: impl Fn(&str) -> Option<String>) -> ModerationSettings {
    let mut invalid: Vec<&'static str> = Vec::new();

    // The mode is read first, but every key is checked on its own: a key that is
    // present and refused is named, whatever the mode says. An unset mode is not a
    // refused value, so it names nothing.
    let mode_raw = read(&lookup, KEY_MODE);
    let mode = parse_mode(KEY_MODE, mode_raw.as_deref()).unwrap_or(Mode::Off);
    if mode_raw.is_some() && mode == Mode::Off {
        // `parse_mode` maps anything it does not know to `Off`. A present value that is
        // not the literal "off" is a typo, and the key is named so the wiring card can
        // report it.
        let trimmed = mode_raw
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        if trimmed != "off" {
            invalid.push(KEY_MODE);
        }
    }

    let staff_role_ids = match read(&lookup, KEY_STAFF_ROLE_IDS) {
        None => Vec::new(),
        Some(raw) => match parse_id_list(KEY_STAFF_ROLE_IDS, Some(&raw)) {
            Ok(ids) => ids,
            Err(_) => {
                invalid.push(KEY_STAFF_ROLE_IDS);
                Vec::new()
            }
        },
    };

    let reason_required = match read(&lookup, KEY_REASON_REQUIRED) {
        None => DEFAULT_REASON_REQUIRED,
        Some(raw) => match parse_bool(&raw) {
            Some(value) => value,
            None => {
                invalid.push(KEY_REASON_REQUIRED);
                DEFAULT_REASON_REQUIRED
            }
        },
    };

    invalid.sort_unstable();
    invalid.dedup();

    ModerationSettings {
        mode,
        staff_role_ids,
        reason_required,
        invalid_keys: invalid,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROLE: u64 = 5_000_001;
    const OTHER_ROLE: u64 = 5_000_002;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    // ---- defaults ----

    #[test]
    fn unset_keys_leave_the_feature_off_and_nothing_is_invalid() {
        let s = moderation_settings(env(&[]));
        assert_eq!(s.mode, Mode::Off);
        assert_eq!(s.effective_mode(), Mode::Off);
        assert!(s.invalid_keys.is_empty());
        assert!(s.is_usable());
        assert!(s.staff_role_ids.is_empty());
        assert_eq!(s.reason_required, DEFAULT_REASON_REQUIRED);
        // The default is "true": a reason is required unless the key says otherwise.
        const _: () = assert!(DEFAULT_REASON_REQUIRED);
    }

    #[test]
    fn a_complete_live_configuration_is_usable() {
        let s = moderation_settings(env(&[
            (KEY_MODE, "live"),
            (KEY_STAFF_ROLE_IDS, "5000001,5000002"),
        ]));
        assert_eq!(s.mode, Mode::Live);
        assert_eq!(s.effective_mode(), Mode::Live);
        assert!(s.is_usable());
        assert!(s.invalid_keys.is_empty());
        assert_eq!(s.staff_role_ids, vec![ROLE, OTHER_ROLE]);
        assert!(s.reason_required);
    }

    #[test]
    fn shadow_is_a_mode_of_its_own() {
        let s = moderation_settings(env(&[(KEY_MODE, "shadow")]));
        assert_eq!(s.mode, Mode::Shadow);
        assert_eq!(s.effective_mode(), Mode::Shadow);
        assert!(s.is_usable());
    }

    #[test]
    fn an_explicit_off_is_not_a_typo() {
        let s = moderation_settings(env(&[(KEY_MODE, "off")]));
        assert_eq!(s.mode, Mode::Off);
        assert!(s.invalid_keys.is_empty());
        assert!(s.is_usable());
    }

    // ---- refused values ----

    #[test]
    fn a_mode_typo_names_the_key_and_switches_the_feature_off() {
        for bad in ["shadoww", "livee", "on", "yes", "1"] {
            let s = moderation_settings(env(&[(KEY_MODE, bad)]));
            assert_eq!(s.mode, Mode::Off, "value {bad:?}");
            assert_eq!(s.effective_mode(), Mode::Off, "value {bad:?}");
            assert!(s.invalid_keys.contains(&KEY_MODE), "value {bad:?}");
        }
    }

    #[test]
    fn a_bad_role_id_names_the_key_and_switches_the_feature_off() {
        for bad in [
            "0",
            "-1",
            "abc",
            "5000001,,5000002",
            "+5",
            "5000001,",
            "１２３",
            "18446744073709551616",
        ] {
            let s = moderation_settings(env(&[(KEY_MODE, "live"), (KEY_STAFF_ROLE_IDS, bad)]));
            assert_eq!(s.effective_mode(), Mode::Off, "value {bad:?}");
            assert!(
                s.invalid_keys.contains(&KEY_STAFF_ROLE_IDS),
                "value {bad:?}"
            );
            assert!(s.staff_role_ids.is_empty(), "value {bad:?}");
        }
    }

    #[test]
    fn a_reason_flag_that_is_not_a_boolean_names_the_key_and_switches_the_feature_off() {
        // An empty value means "not configured" (the default applies), so it is not a
        // refused value.
        for bad in ["yes", "no", "1", "0", "TRUEish", "maybe"] {
            let s = moderation_settings(env(&[(KEY_REASON_REQUIRED, bad)]));
            assert!(
                s.invalid_keys.contains(&KEY_REASON_REQUIRED),
                "value {bad:?}"
            );
            assert_eq!(s.effective_mode(), Mode::Off, "value {bad:?}");
            assert_eq!(s.reason_required, DEFAULT_REASON_REQUIRED);
        }
    }

    #[test]
    fn the_reason_flag_accepts_true_and_false_in_any_case() {
        for raw in ["true", "TRUE", "True", " true "] {
            let s = moderation_settings(env(&[(KEY_REASON_REQUIRED, raw)]));
            assert!(s.reason_required, "value {raw:?}");
            assert!(s.invalid_keys.is_empty(), "value {raw:?}");
        }
        for raw in ["false", "FALSE", "False", " false "] {
            let s = moderation_settings(env(&[(KEY_REASON_REQUIRED, raw)]));
            assert!(!s.reason_required, "value {raw:?}");
            assert!(s.invalid_keys.is_empty(), "value {raw:?}");
        }
    }

    #[test]
    fn a_refused_key_is_named_whatever_the_mode_says() {
        // The mode is read first, but every key is checked on its own: a key that
        // is present and refused is named even when the feature is off.
        let s = moderation_settings(env(&[(KEY_MODE, ""), (KEY_REASON_REQUIRED, "yes")]));
        assert!(s.invalid_keys.contains(&KEY_REASON_REQUIRED));
        assert_eq!(s.effective_mode(), Mode::Off);
        // An unset mode is not a refused value, so it names nothing.
        let s = moderation_settings(env(&[(KEY_MODE, "")]));
        assert!(s.invalid_keys.is_empty());
        assert!(s.is_usable());
    }

    #[test]
    fn an_empty_value_means_not_configured() {
        // An empty mode is "off", an empty role list is "no staff role", an empty
        // reason flag is "not configured" (so the default applies).
        let s = moderation_settings(env(&[
            (KEY_MODE, ""),
            (KEY_STAFF_ROLE_IDS, ""),
            (KEY_REASON_REQUIRED, ""),
        ]));
        assert_eq!(s.mode, Mode::Off);
        assert!(s.staff_role_ids.is_empty());
        assert!(s.reason_required);
        assert!(s.invalid_keys.is_empty());
    }

    #[test]
    fn an_empty_role_list_is_not_a_refused_value() {
        let s = moderation_settings(env(&[(KEY_MODE, "live"), (KEY_STAFF_ROLE_IDS, "  ")]));
        assert!(s.is_usable());
        assert!(s.staff_role_ids.is_empty());
    }

    #[test]
    fn duplicate_role_ids_are_deduplicated_and_sorted() {
        let s = moderation_settings(env(&[(KEY_STAFF_ROLE_IDS, "5000002,5000001,5000002")]));
        assert_eq!(s.staff_role_ids, vec![ROLE, OTHER_ROLE]);
        assert!(s.is_usable());
    }

    // ---- no leak ----

    #[test]
    fn a_refused_value_is_never_echoed() {
        let secret = "S3CR3T-VALUE";
        let s = moderation_settings(env(&[
            (KEY_MODE, "live"),
            (KEY_STAFF_ROLE_IDS, secret),
            (KEY_REASON_REQUIRED, secret),
        ]));
        assert!(!s.invalid_keys.is_empty());
        let shown = format!("{s:?}");
        assert!(!shown.contains("S3CR3T"), "{shown}");
    }

    #[test]
    fn the_keys_are_the_documented_names() {
        assert_eq!(KEY_MODE, "MODERATION_MODE");
        assert_eq!(KEY_STAFF_ROLE_IDS, "MOD_STAFF_ROLE_IDS");
        assert_eq!(KEY_REASON_REQUIRED, "MOD_REASON_REQUIRED");
    }
}
