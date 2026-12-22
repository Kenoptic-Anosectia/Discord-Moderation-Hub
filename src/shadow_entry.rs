use crate::app_config::startup::ConfigValidity;
use std::io;

#[derive(Clone, Copy)]
pub enum Entry {
    Ordinary,
    Dedicated,
}

struct Facts {
    entry: Entry,
    validity: ConfigValidity,
}

impl Facts {
    fn read(
        entry: Entry,
        validity: ConfigValidity,
        _lookup: impl Fn(&str) -> Option<String>,
    ) -> Self {
        Self { entry, validity }
    }
}

// RED baseline: only the existing ordinary startup route exists.
fn gate(
    _facts: Facts,
    _emit: impl FnMut(bool, &str) -> io::Result<()>,
) -> Result<bool, &'static str> {
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_config::loader::{ConfigFile, Layered};
    use crate::shadow_report::Feature;
    use ConfigValidity::*;
    use Entry::*;

    fn route(
        entry: Entry,
        validity: ConfigValidity,
        settings: &str,
        normal_setup: impl FnOnce(),
    ) -> (Result<bool, &'static str>, Vec<String>) {
        let file = ConfigFile::parse(settings).unwrap();
        let lookup = Layered {
            file: Some(&file),
            env: &|_| None,
        };
        let mut lines = Vec::new();
        let result = gate(
            Facts::read(entry, validity, |key| lookup.get(key)),
            |_, line| {
                lines.push(line.to_owned());
                Ok(())
            },
        );
        if result == Ok(true) {
            normal_setup();
        }
        (result, lines)
    }

    fn forbidden_setup() {
        fn open_store() {
            panic!("normal setup reached its store opener");
        }
        open_store();
    }

    #[test]
    fn ordinary_defaults_and_false_keep_normal_startup() {
        for settings in ["", "SHADOW_ALL = false\nSTATDOCK_MODE = 'live'"] {
            let ran = std::cell::Cell::new(false);
            assert_eq!(
                route(Ordinary, Valid, settings, || ran.set(true)),
                (Ok(true), vec![])
            );
            assert!(ran.get());
        }
    }

    #[test]
    fn pilot_with_unresolved_or_false_master_is_idle() {
        for (settings, code) in [
            ("", "master_absent"),
            ("SHADOW_ALL = false", "master_false"),
        ] {
            let (result, lines) = route(Dedicated, Valid, settings, forbidden_setup);
            assert_eq!(result, Ok(false));
            assert_eq!(lines[0], format!("shadow_start state=idle code={code}"));
        }
    }

    #[test]
    fn bad_startup_facts_never_run_normal_setup() {
        for (entry, validity, settings, code) in [
            (
                Ordinary,
                Valid,
                "SHADOW_ALL = true",
                "dedicated_entry_required",
            ),
            (
                Ordinary,
                Valid,
                "SHADOW_ALL = ''",
                "dedicated_entry_required",
            ),
            (Dedicated, Valid, "SHADOW_ALL = ''", "master_invalid"),
            (Dedicated, FileCorrupt, "", "config_invalid"),
            (
                Dedicated,
                UnknownKeyPresent,
                "SHADOW_ALL = true",
                "config_invalid",
            ),
            (Dedicated, Valid, "SHADOW_ALL = true", "home_invalid"),
            (
                Dedicated,
                Valid,
                "SHADOW_ALL = true\nGUILD_ID = 7\nSHADOW_REPORT_INTERVAL_SECS = 59",
                "shadow_interval_invalid",
            ),
            (
                Dedicated,
                Valid,
                "SHADOW_ALL = true\nGUILD_ID = 7\nBUMP_MODE = 'live'",
                "live_conflict",
            ),
            (
                Dedicated,
                Valid,
                "SHADOW_ALL = true\nGUILD_ID = 7\nTICKETS_ENABLED = true",
                "live_conflict",
            ),
        ] {
            assert_eq!(
                route(entry, validity, settings, forbidden_setup).0,
                Err(code)
            );
        }
    }

    #[test]
    fn shadow_reports_only_registered_codes_and_never_runs_normal_setup() {
        let (result, lines) = route(
            Dedicated,
            Valid,
            "SHADOW_ALL = true\nGUILD_ID = 882710\nVC_MODE = 'off'\nSTATDOCK_MODE = 'shadow'\nBUMP_MODE = 'sentinel-name-and-content'",
            forbidden_setup,
        );
        assert_eq!(result, Ok(false));
        assert_eq!(lines[0], "shadow_start state=shadow");
        assert_eq!(lines.len(), Feature::COUNT + 1);
        for (feature, line) in Feature::ALL.iter().zip(&lines[1..]) {
            let state = match feature {
                Feature::VoiceRooms | Feature::VoiceControls => "off",
                Feature::Bump => "refused code=config_invalid",
                _ => "unsupported",
            };
            assert_eq!(
                line,
                &format!("shadow_status feature={} state={state}", feature.code())
            );
        }
    }
}
