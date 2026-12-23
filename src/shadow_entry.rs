//! Pre-framework selector. Fixed codes apply to this module's output only;
//! inherited startup loader diagnostics (including unknown key names) are unchanged.
//! Never on a worker token is an operator rule (SHADOW-PLAN §5); this selector
//! neither reads tokens nor determines their provenance.

use crate::app_config::startup::{self, ConfigValidity, Loaded, StartupError};
use crate::settings::{parse_duration_secs, parse_id_list, Mode};
use crate::shadow_report::{self, Feature, FeatureState, RefuseCause};
use std::io;

#[derive(Clone, Copy)]
pub enum Entry {
    Ordinary,
    Dedicated,
}

impl Entry {
    pub fn from_args(args: impl IntoIterator<Item = std::ffi::OsString>) -> Self {
        if args.into_iter().skip(1).any(|arg| arg == "--shadow-pilot") {
            Self::Dedicated
        } else {
            Self::Ordinary
        }
    }
}

// Explicit settings only. Subfeatures without a separate mode inherit their parent.
fn mode_key(feature: Feature) -> Option<&'static str> {
    use Feature::*;
    Some(match feature {
        LogRouting => "LOGROUTE_MODE",
        ExtendedLogs => "LOGEXT_MODE",
        RetryOutbox => "LOG_OUTBOX_MODE",
        Flash => "FLASH_MODE",
        Safeword => "SAFEWORD_MODE",
        Welcome | JoinRoles => "WELCOME_MODE",
        ManagedRules => "EMBED_MODE",
        Bump => "BUMP_MODE",
        ReactionRoles => "REACTION_ROLES_MODE",
        RoleAdmin => "ROLE_ADMIN_MODE",
        StatDocks => "STATDOCK_MODE",
        VoiceRooms | VoiceControls => "VC_MODE",
        Activity => "ACTIVITY_MODE",
        Levels | RankLeaderboard => "LEVELS_MODE",
        XpRetention => "XP_RETENTION_MODE",
        Stats => "STATS_MODE",
        StatsHistory => "STATSHIST_MODE",
        StatRoles => "STATROLE_MODE",
        Starboard => "STARBOARD_MODE",
        Moderation | ModTools => "MODERATION_MODE",
        WarnEscalation => "MODESC_MODE",
        Raid => "RAID_MODE",
        JoinGate => "JOINGATE_MODE",
        Lockdown => "LOCKDOWN_MODE",
        RoleMemory => "ROLE_MEMORY_MODE",
        Verification => "VERIFY_MODE",
        AltSignals => "ALTSIG_MODE",
        Suggestions => "SUGGEST_MODE",
        TicketRetention => "TICKET_RET_MODE",
        DataRights => "DSR_MODE",
        _ => return None,
    })
}

struct Facts {
    entry: Entry,
    validity: ConfigValidity,
    master: Option<Result<bool, ()>>,
    modes: [Result<Mode, RefuseCause>; Feature::COUNT],
    home_valid: bool,
    interval_valid: bool,
}

fn read_facts(
    entry: Entry,
    validity: ConfigValidity,
    get: impl Fn(&str) -> Option<String>,
) -> Facts {
    use Mode::*;
    use RefuseCause::ConfigInvalid;
    let master = get("SHADOW_ALL").map(|s| s.parse::<bool>().map_err(|_| ()));
    let pilot = matches!(entry, Entry::Dedicated)
        && validity == ConfigValidity::Valid
        && master == Some(Ok(true));
    let modes = std::array::from_fn(|i| {
        if !pilot {
            return Ok(Off);
        }
        let feature = Feature::ALL[i];
        if feature == Feature::Tickets {
            return match get("TICKETS_ENABLED").as_deref() {
                Some("true") => Ok(Live),
                Some("false") => Ok(Off),
                None => Ok(Shadow),
                _ => Err(ConfigInvalid),
            };
        }
        let raw = (feature == Feature::VoiceControls)
            .then(|| get("VC_SORT_MODE"))
            .flatten()
            .or_else(|| mode_key(feature).and_then(&get));
        let raw = raw.as_deref().unwrap_or("shadow");
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(Off),
            "shadow" => Ok(Shadow),
            "live" => Ok(Live),
            _ => Err(ConfigInvalid),
        }
    });
    let home_valid = pilot
        && parse_id_list("GUILD_ID", get("GUILD_ID").as_deref()).is_ok_and(|ids| ids.len() == 1);
    let interval_valid = pilot
        && get("SHADOW_REPORT_INTERVAL_SECS").is_none_or(|s| {
            parse_duration_secs("SHADOW_REPORT_INTERVAL_SECS", Some(&s), 60, 3600).is_ok()
        });
    Facts {
        entry,
        validity,
        master,
        modes,
        home_valid,
        interval_valid,
    }
}

enum Selection {
    Normal,
    Idle(&'static str),
    Shadow,
}

fn select(facts: &Facts) -> Result<Selection, &'static str> {
    use Entry::*;
    if facts.validity != ConfigValidity::Valid {
        return Err("config_invalid");
    }
    match (facts.entry, facts.master) {
        (Ordinary, None | Some(Ok(false))) => Ok(Selection::Normal),
        (Ordinary, _) => Err("dedicated_entry_required"),
        (Dedicated, None) => Ok(Selection::Idle("master_absent")),
        (Dedicated, Some(Ok(false))) => Ok(Selection::Idle("master_false")),
        (Dedicated, Some(Err(()))) => Err("master_invalid"),
        (Dedicated, Some(Ok(true))) if facts.modes.contains(&Ok(Mode::Live)) => {
            Err("live_conflict")
        }
        (Dedicated, Some(Ok(true))) if !facts.home_valid => Err("home_invalid"),
        (Dedicated, Some(Ok(true))) if !facts.interval_valid => Err("shadow_interval_invalid"),
        (Dedicated, Some(Ok(true))) => Ok(Selection::Shadow),
    }
}

fn gate(facts: Facts, mut emit: impl FnMut(&str) -> io::Result<()>) -> Result<bool, &'static str> {
    let mut stdout = |line: &str| emit(line).map_err(|_| "report_sink_failed");
    match select(&facts)? {
        Selection::Normal => return Ok(true),
        Selection::Idle(code) => {
            return stdout(&format!("shadow_start state=idle code={code}")).map(|()| false)
        }
        Selection::Shadow => stdout("shadow_start state=shadow")?,
    }
    // Selector-only stub: E2 attaches the gateway/ticker. No observer is wired here.
    use FeatureState::*;
    for (feature, mode) in Feature::ALL.iter().zip(facts.modes) {
        let state = match mode {
            Ok(Mode::Off) => Off,
            Ok(_) => Unsupported,
            Err(cause) => Refused(cause),
        };
        let code = match state {
            Off => "off",
            Observing => "observing",
            Unsupported => "unsupported",
            Refused(_) => "refused code=config_invalid",
        };
        let feature = feature.code();
        stdout(&format!("shadow_status feature={feature} state={code}"))?;
    }
    Ok(false)
}

type Startup = Result<Option<Loaded>, crate::Error>;
pub fn before_setup(entry: Entry, loaded: Result<Loaded, StartupError>) -> Startup {
    let validity = loaded
        .as_ref()
        .map_or_else(StartupError::validity, Loaded::validity);
    let facts = read_facts(entry, validity, |key| {
        let resolved = loaded.as_ref().ok()?.checked_lookup(key).ok()?;
        // The inherited UTF-8 lookup drops non-Unicode env values. A present value
        // is malformed, not absent; retain that distinction without its contents.
        resolved.or_else(|| startup::raw_env(key).map(|_| String::new()))
    });
    if !gate(facts, |line| shadow_report::stdout_sink(false, line))? {
        return Ok(None);
    }
    Ok(Some(loaded?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_config::loader::{ConfigFile, Layered};
    use std::{future::Future, time::Duration};
    use tokio::sync::oneshot;
    use ConfigValidity::*;
    use Entry::*;

    // RED: the selector can print status but does not run the lifecycle ports.
    async fn enter<T: AsyncFnMut()>(
        facts: Facts,
        _: impl Fn() -> (u64, u64) + Send + 'static,
        mut sink: impl FnMut(bool, &str) -> io::Result<()> + Send + 'static,
        _: impl AsyncFnOnce(Duration, Lifecycle, oneshot::Receiver<()>) -> Result<(), &'static str>,
        _: impl Future<Output = Result<(), &'static str>>,
        _: impl FnOnce(Duration) -> T,
    ) -> Result<bool, &'static str> {
        gate(facts, |line| sink(false, line))
    }

    struct Lifecycle;
    impl Lifecycle {
        fn ready(&self) {}
        fn reconnect(&self) {}
    }

    #[test]
    fn pilot_flag_matches_only_an_exact_argument_after_argv_zero() {
        for (argv, pilot) in [
            (vec!["bot", "--unused", "--shadow-pilot"], true),
            (
                vec!["--shadow-pilot", "--shadow-pilot=true", "shadow-pilot"],
                false,
            ),
            (vec!["bot"], false),
        ] {
            assert_eq!(
                matches!(
                    Entry::from_args(argv.into_iter().map(Into::into)),
                    Dedicated
                ),
                pilot
            );
        }
    }

    #[test]
    fn ordinary_invalid_config_never_runs_setup_even_with_master_absent() {
        for validity in [FileCorrupt, UnknownKeyPresent] {
            assert_eq!(
                route(Ordinary, validity, "", forbidden_setup).0,
                Err("config_invalid")
            );
        }
    }

    #[tokio::test]
    async fn shadow_ticks_and_flushes_on_two_clean_starts_without_writes() {
        use std::sync::{Arc, Mutex};
        use std::task::{Context, Poll, Waker};
        let writes = Mutex::new(Vec::new());
        let normal_setup = || {
            writes
                .lock()
                .unwrap()
                .extend(["register commands", "open store"]);
            forbidden_setup();
        };
        for start in [0, 120] {
            let time = Arc::new(Mutex::new((start, start * 1000)));
            let lines = Arc::new(Mutex::new(Vec::<String>::new()));
            let (clock, output) = (time.clone(), lines.clone());
            let (stop, stopped) = oneshot::channel();
            let (reconnect, reconnected) = oneshot::channel();
            let (beat, mut beats) = tokio::sync::mpsc::unbounded_channel();
            let (started, mut ready) = oneshot::channel();
            let (closed, mut closed_rx) = oneshot::channel();
            let facts = read_facts(Dedicated, Valid, |key| match key {
                "SHADOW_ALL" => Some("true".into()),
                "GUILD_ID" => Some("7".into()),
                "SHADOW_REPORT_INTERVAL_SECS" => Some("61".into()),
                _ => None,
            });
            let mut entry = std::pin::pin!(enter(
                facts,
                move || *clock.lock().unwrap(),
                move |err, line| {
                    assert!(!err);
                    output.lock().unwrap().push(line.into());
                    Ok(())
                },
                async move |period: Duration,
                            lifecycle: Lifecycle,
                            cancel: oneshot::Receiver<()>| {
                    assert_eq!(period, Duration::from_secs(61));
                    lifecycle.ready();
                    started.send(()).unwrap();
                    reconnected.await.unwrap();
                    lifecycle.reconnect();
                    cancel.await.unwrap();
                    closed.send(()).unwrap();
                    Ok(())
                },
                async { stopped.await.map_err(|_| "fake_stop_closed") },
                |period| {
                    assert_eq!(period, Duration::from_secs(61));
                    async move || beats.recv().await.unwrap()
                },
            ));
            let mut cx = Context::from_waker(Waker::noop());
            if let Poll::Ready(result) = entry.as_mut().poll(&mut cx) {
                if result == Ok(true) {
                    normal_setup();
                }
                panic!("shadow returned before starting the gateway/ticker: {result:?}");
            }
            ready.try_recv().unwrap();
            assert!(writes.lock().unwrap().is_empty());
            reconnect.send(()).unwrap();
            assert!(entry.as_mut().poll(&mut cx).is_pending());
            assert!(writes.lock().unwrap().is_empty());
            *time.lock().unwrap() = (start + 61, (start + 61) * 1000);
            beat.send(()).unwrap();
            assert!(entry.as_mut().poll(&mut cx).is_pending());
            assert_eq!(
                lines
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|line| line.starts_with("shadow_interval ")
                        && line.contains("state=unsupported seen=0")
                        && line.ends_with("coverage=gap"))
                    .count(),
                Feature::COUNT
            );
            *time.lock().unwrap() = (start + 70, (start + 70) * 1000);
            stop.send(()).unwrap();
            assert_eq!(entry.as_mut().poll(&mut cx), Poll::Ready(Ok(false)));
            closed_rx.try_recv().unwrap();
            assert!(beat.is_closed());
            assert!(writes.lock().unwrap().is_empty());
            let lines = lines.lock().unwrap();
            for prefix in ["shadow_interval ", "shadow_daily "] {
                assert_eq!(
                    lines
                        .iter()
                        .filter(|line| line.starts_with(prefix)
                            && line.contains("coverage=partial")
                            && line.contains("seen=0"))
                        .count(),
                    Feature::COUNT
                );
            }
        }
    }

    type Trace = (Result<bool, &'static str>, Vec<String>);
    fn route(entry: Entry, valid: ConfigValidity, text: &str, setup: impl FnOnce()) -> Trace {
        let input = ConfigFile::parse(text).unwrap();
        let (file, env) = (Some(&input), &|_: &str| None);
        let lookup = Layered { file, env };
        let mut lines = Vec::new();
        let facts = read_facts(entry, valid, |key| lookup.get(key));
        let result = gate(facts, |line| {
            lines.push(line.to_owned());
            Ok(())
        });
        if result == Ok(true) {
            setup();
        }
        (result, lines)
    }

    fn forbidden_setup() {
        panic!("normal setup reached its store opener");
    }

    #[test]
    fn ordinary_defaults_and_false_keep_normal_startup() {
        for settings in ["", "SHADOW_ALL = false\nSTATDOCK_MODE = 'live'"] {
            let ran = std::cell::Cell::new(false);
            let result = route(Ordinary, Valid, settings, || ran.set(true));
            assert_eq!(result, (Ok(true), vec![]));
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
        const ENTRY: &str = "dedicated_entry_required";
        const ON: &str = "SHADOW_ALL = true";
        for (entry, validity, settings, code) in [
            (Ordinary, Valid, ON, ENTRY),
            (Ordinary, Valid, "SHADOW_ALL = ''", ENTRY),
            (Dedicated, Valid, "SHADOW_ALL = ''", "master_invalid"),
            (Dedicated, FileCorrupt, "", "config_invalid"),
            (Dedicated, UnknownKeyPresent, ON, "config_invalid"),
            (Dedicated, Valid, ON, "home_invalid"),
        ] {
            let (result, _) = route(entry, validity, settings, forbidden_setup);
            assert_eq!(result, Err(code));
        }
        let interval = "SHADOW_REPORT_INTERVAL_SECS = 59";
        for (setting, code) in [
            (interval, "shadow_interval_invalid"),
            ("BUMP_MODE = 'live'", "live_conflict"),
            ("TICKETS_ENABLED = true", "live_conflict"),
        ] {
            let settings = format!("{ON}\nGUILD_ID = 7\n{setting}");
            let (result, _) = route(Dedicated, Valid, &settings, forbidden_setup);
            assert_eq!(result, Err(code));
        }
    }

    #[test]
    fn shadow_reports_only_registered_codes_and_never_runs_normal_setup() {
        let settings = "SHADOW_ALL = true\nGUILD_ID = 882710\nVC_MODE = 'off'\nSTATDOCK_MODE = 'shadow'\nBUMP_MODE = 'sentinel-name-and-content'";
        let (result, lines) = route(Dedicated, Valid, settings, forbidden_setup);
        assert_eq!(result, Ok(false));
        assert_eq!(lines[0], "shadow_start state=shadow");
        assert_eq!(lines.len(), Feature::COUNT + 1);
        for (feature, line) in Feature::ALL.iter().zip(&lines[1..]) {
            let state = match feature {
                Feature::VoiceRooms | Feature::VoiceControls => "off",
                Feature::Bump => "refused code=config_invalid",
                _ => "unsupported",
            };
            let feature = feature.code();
            assert_eq!(
                line,
                &format!("shadow_status feature={feature} state={state}")
            );
        }
    }
}
