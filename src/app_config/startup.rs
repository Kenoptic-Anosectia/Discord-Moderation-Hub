//! Startup boundary for the process environment and the app config file.

use std::env;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use super::keys::KNOWN_KEYS;
use super::loader::{ConfigError, ConfigFile, ErrorCode, Layered, KEY_CONFIG_PATH, MAX_TEXT_BYTES};

/// File validity only: callers still validate required settings and their values.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ConfigValidity {
    Valid,
    FileCorrupt,
    UnknownKeyPresent,
}

impl ConfigValidity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Valid => "valid",
            Self::FileCorrupt => "file_corrupt",
            Self::UnknownKeyPresent => "unknown_key_present",
        }
    }
}

impl fmt::Display for ConfigValidity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for ConfigValidity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

pub struct Loaded {
    file: Option<ConfigFile>,
    validity: ConfigValidity,
}

impl Loaded {
    #[allow(dead_code, reason = "consumed by the follow-up shadow selector")]
    pub fn validity(&self) -> ConfigValidity {
        self.validity
    }

    /// Like `lookup`, but never reads a value when the config file is invalid.
    #[allow(dead_code, reason = "consumed by the follow-up shadow selector")]
    pub fn checked_lookup(&self, key: &str) -> Result<Option<String>, ConfigValidity> {
        match self.validity() {
            ConfigValidity::Valid => Ok(self.lookup()(key)),
            invalid => Err(invalid),
        }
    }

    pub fn lookup(&self) -> impl Fn(&str) -> Option<String> + '_ {
        let env: &dyn Fn(&str) -> Option<String> = &|key| match std::env::var(key) {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotUnicode(_))
                if key.starts_with("BUMP_") || key.starts_with("LOG_OUTBOX_") =>
            {
                Some("\0".into())
            }
            Err(_) => None,
        };
        let layered = Layered {
            file: self.file.as_ref(),
            env,
        };
        move |key| layered.get(key)
    }
}

/// The only diagnostic retained from a refused config file is its code and safe key.
pub struct StartupError {
    code: &'static str,
    key: Option<String>,
}

impl StartupError {
    /// A refused file never creates a `Loaded`; selectors can report this verdict
    /// instead of formatting the ordinary startup diagnostic.
    #[allow(dead_code, reason = "consumed by the follow-up shadow selector")]
    pub fn validity(&self) -> ConfigValidity {
        ConfigValidity::FileCorrupt
    }
}

impl fmt::Display for StartupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Config file refused: {}", self.code)?;
        if let Some(key) = &self.key {
            write!(f, " (key {key})")?;
        }
        Ok(())
    }
}

impl fmt::Debug for StartupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `main`'s Result termination uses Debug; give it the same safe line.
        fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for StartupError {}

impl From<ConfigError> for StartupError {
    fn from(error: ConfigError) -> Self {
        let _omitted_line = error.line();
        Self {
            code: error.code().as_str(),
            key: error.key().map(str::to_owned),
        }
    }
}

pub(crate) fn raw_env(key: &str) -> Option<OsString> {
    env::var_os(key)
}

pub(crate) fn process_env(key: &str) -> Option<String> {
    env::var(key).ok()
}

fn read_config(path: &Path) -> Result<Option<ConfigFile>, StartupError> {
    let unreadable = || StartupError {
        code: "unreadable",
        key: None,
    };
    let too_large = || StartupError {
        code: ErrorCode::TooLarge.as_str(),
        key: None,
    };
    let check_metadata = |metadata: fs::Metadata| {
        if !metadata.is_file() {
            Err(unreadable())
        } else if metadata.len() > MAX_TEXT_BYTES as u64 {
            Err(too_large())
        } else {
            Ok(())
        }
    };
    match fs::metadata(path) {
        Ok(metadata) => check_metadata(metadata)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(unreadable()),
    }
    let file = File::open(path).map_err(|_| unreadable())?;
    check_metadata(file.metadata().map_err(|_| unreadable())?)?;
    let mut bytes = Vec::new();
    file.take(MAX_TEXT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unreadable())?;
    if bytes.len() > MAX_TEXT_BYTES {
        return Err(too_large());
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| unreadable())?;
    Ok(Some(ConfigFile::parse(text)?))
}

pub fn load() -> Result<Loaded, StartupError> {
    match dotenvy::from_path("./.env") {
        Ok(()) => println!(".env: loaded"),
        Err(error) if error.not_found() => println!(".env: none"),
        Err(_) => println!(".env: unreadable"),
    }

    let path = raw_env(KEY_CONFIG_PATH).unwrap_or_else(|| "config.toml".into());
    let file = read_config(Path::new(&path))?;
    match &file {
        Some(file) => println!("Config file: loaded ({} keys)", file.len()),
        None => println!("Config file: none"),
    }

    let names: Vec<_> = env::vars_os()
        .filter_map(|(key, _)| key.into_string().ok())
        .collect();
    let empty = ConfigFile::empty();
    let report = file.as_ref().unwrap_or(&empty);
    let unknown = if report.is_empty() {
        Vec::new()
    } else {
        report.unknown_keys(KNOWN_KEYS)
    };
    report_names("Config unknown keys", &unknown);
    report_names(
        "Config env keys to move",
        &report.env_keys_to_move(&names, KNOWN_KEYS),
    );
    let validity = if unknown.is_empty() {
        ConfigValidity::Valid
    } else {
        ConfigValidity::UnknownKeyPresent
    };
    Ok(Loaded { file, validity })
}

fn report_names(label: &str, names: &[String]) {
    if names.is_empty() {
        println!("{label}: none");
    } else {
        println!("{label}: {}", names.join(", "));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::tickets::retention::RetentionPolicy;
    use std::path::PathBuf;
    use std::process::{Command, Output};
    use std::time::{SystemTime, UNIX_EPOCH};

    const CHILD: &str = "CF3_STARTUP_TEST_CHILD";
    const ENV: &[(&str, &str)] = &[
        ("DISCORD_TOKEN", "synthetic-process-token"),
        ("LOG_CHANNEL_ID", "101"),
        ("AGE_ROLE_1", "201"),
        ("AGE_ROLE_2", "202"),
        ("REACTION_ROLE_DB_PATH", "synthetic-rr.sqlite"),
        ("STAFF_ROLE_ID", "301"),
        ("TICKETS_ENABLED", "true"),
        ("TICKET_GUILD_ID", "401"),
        ("TICKET_CATEGORY_ID", "402"),
        ("AGE_VERIFICATION_CATEGORY_ID", "403"),
        ("TICKET_DB_PATH", "synthetic-tickets.sqlite"),
        ("TICKET_ARCHIVE_RETENTION_DAYS", "7"),
        ("CORE_DB_PATH", "synthetic-core.sqlite"),
        ("GUILD_ID", "501"),
        ("STAFF_ALERT_CHANNEL_ID", "502"),
        ("LOG_EXCLUDED_CHANNEL_IDS", "503,504"),
        ("LOG_EXCLUDED_CATEGORY_IDS", "505"),
        ("PROTECTED_ROLE_IDS", "506"),
    ];

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = env::temp_dir().join(format!("cf3-{label}-{}-{nanos}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            if let Err(error) = fs::remove_dir_all(&self.0) {
                if !std::thread::panicking() {
                    panic!("failed to remove startup fixture: {error}");
                }
            }
        }
    }

    fn child() -> bool {
        env::var_os(CHILD).is_some()
    }

    fn command(name: &str, cwd: &Path) -> Command {
        let mut command = Command::new(env::current_exe().unwrap());
        command.current_dir(cwd).env_clear().env(CHILD, "1").args([
            "--exact",
            name,
            "--nocapture",
            "--test-threads=1",
        ]);
        command
    }

    fn assert_passed(output: Output) -> String {
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            output.status.success(),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(stdout.contains("1 passed"), "{stdout}");
        stdout
    }

    #[test]
    fn file_overrides_core_and_feature_settings_and_preserves_fallback() {
        if child() {
            let loaded = load().unwrap();
            let config = Config::from_lookup(&loaded.lookup()).unwrap();
            assert_eq!(config.log_channel_id, 901);
            assert_eq!(config.age_role_1, 201);
            assert_eq!(
                config.ticket_archive_retention,
                RetentionPolicy::AfterDays(11)
            );
            assert_eq!(config.log_excluded_channel_ids, [902, 903]);
            assert!(config.log_excluded_category_ids.is_empty());
            let plan = crate::features::plan_features(&loaded.lookup(), &config);
            assert!(plan.flash.is_some());
            return;
        }
        let scratch = Scratch::new("precedence");
        fs::write(
            scratch.0.join("selected.toml"),
            concat!(
                "LOG_CHANNEL_ID = 901\n",
                "TICKET_ARCHIVE_RETENTION_DAYS = 11\n",
                "LOG_EXCLUDED_CHANNEL_IDS = [902, 903]\n",
                "LOG_EXCLUDED_CATEGORY_IDS = ''\n",
                "FLASH_MODE = 'shadow'\n",
                "FLASH_CHANNEL_IDS = [904]\n",
            ),
        )
        .unwrap();
        assert_passed(command(
            "app_config::startup::tests::file_overrides_core_and_feature_settings_and_preserves_fallback",
            &scratch.0,
        ).envs(ENV.iter().copied()).env("FLASH_MODE", "off")
            .env("CONFIG_PATH", "selected.toml").output().unwrap());
    }

    #[test]
    fn secret_must_come_from_the_environment() {
        if child() {
            let loaded = load().unwrap();
            let layered = loaded.lookup();
            let config = Config::from_lookup(&|key| {
                if key == "DISCORD_TOKEN" {
                    Some("not-the-process-token".into())
                } else {
                    layered(key)
                }
            })
            .unwrap();
            assert_eq!(config.discord_token, "synthetic-process-token");
            return;
        }
        let scratch = Scratch::new("token-env");
        assert_passed(
            command(
                "app_config::startup::tests::secret_must_come_from_the_environment",
                &scratch.0,
            )
            .envs(ENV.iter().copied())
            .output()
            .unwrap(),
        );
    }

    #[test]
    fn invalid_files_refuse_with_redacted_startup_errors() {
        if child() {
            let expected = env::var("CF3_EXPECTED_ERROR").unwrap();
            let error = load().err().expect("must refuse startup");
            assert_eq!(error.to_string(), expected);
            assert!(!format!("{error:?}").contains("sentinel-not-for-output"));
            return;
        }
        let scratch = Scratch::new("refuse");
        let path = scratch.0.join("sentinel-not-for-output.toml");
        let run =
            |expected: &str| {
                let stdout = assert_passed(command(
                "app_config::startup::tests::invalid_files_refuse_with_redacted_startup_errors",
                &scratch.0,
            ).env("CONFIG_PATH", path.file_name().unwrap())
                .env("CF3_EXPECTED_ERROR", expected).output().unwrap());
                assert!(!stdout.contains("Config file: none"));
                assert!(!stdout.contains("sentinel-not-for-output"));
            };
        for (contents, expected) in [
            (
                "BROKEN = [ # sentinel-not-for-output",
                "Config file refused: parse_error",
            ),
            (
                "DISCORD_TOKEN = 'sentinel-not-for-output'",
                "Config file refused: secret_in_config (key DISCORD_TOKEN)",
            ),
        ] {
            fs::write(&path, contents).unwrap();
            run(expected);
        }
        fs::write(&path, [0xff]).unwrap();
        run("Config file refused: unreadable");
        fs::File::create(&path).unwrap().set_len(262_145).unwrap();
        run("Config file refused: too_large");
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        run("Config file refused: unreadable");
    }

    #[test]
    fn missing_file_matches_from_env_field_by_field() {
        if child() {
            let config = Config::from_lookup(&load().unwrap().lookup()).unwrap();
            let baseline = Config::from_env().unwrap();
            assert_eq!(config.discord_token, baseline.discord_token);
            assert_eq!(config.log_channel_id, baseline.log_channel_id);
            assert_eq!(config.age_role_1, baseline.age_role_1);
            assert_eq!(config.age_role_2, baseline.age_role_2);
            assert_eq!(config.reaction_role_db_path, baseline.reaction_role_db_path);
            assert_eq!(config.staff_role_id, baseline.staff_role_id);
            let ticket_fields = |settings: crate::tickets::policy::Settings| {
                (
                    settings.guild,
                    settings.staff,
                    settings.support_category,
                    settings.age_category,
                    settings.db_path,
                )
            };
            assert_eq!(
                config.tickets.map(ticket_fields),
                baseline.tickets.map(ticket_fields)
            );
            assert_eq!(
                config.ticket_archive_retention,
                baseline.ticket_archive_retention
            );
            assert_eq!(
                config.ticket_privacy_lockdown,
                baseline.ticket_privacy_lockdown
            );
            assert_eq!(config.core_db_path, baseline.core_db_path);
            assert_eq!(config.guild_id, baseline.guild_id);
            assert_eq!(
                config.staff_alert_channel_id,
                baseline.staff_alert_channel_id
            );
            assert_eq!(
                config.log_excluded_channel_ids,
                baseline.log_excluded_channel_ids
            );
            assert_eq!(
                config.log_excluded_category_ids,
                baseline.log_excluded_category_ids
            );
            assert_eq!(config.protected_role_ids, baseline.protected_role_ids);
            assert_eq!(config.invalid_core_keys, baseline.invalid_core_keys);
            return;
        }
        let scratch = Scratch::new("missing");
        let stdout = assert_passed(
            command(
                "app_config::startup::tests::missing_file_matches_from_env_field_by_field",
                &scratch.0,
            )
            .envs(ENV.iter().copied())
            .output()
            .unwrap(),
        );
        assert!(stdout.contains("Config file: none"));
    }

    #[test]
    fn unknown_safety_key_refuses_checked_lookup_without_disclosing_the_key() {
        const TYPO: &str = "SHADOW_ALL_SENTINEL_TYPO";
        if child() {
            let loaded = load().unwrap();
            let verdict = loaded.validity();
            assert_eq!(verdict, ConfigValidity::UnknownKeyPresent);
            assert_eq!(verdict.as_str(), "unknown_key_present");
            let debug = format!("{verdict:?}");
            assert!(!debug.contains(TYPO));
            assert_eq!(debug, "unknown_key_present");
            assert_eq!(verdict.to_string(), "unknown_key_present");

            // Ordinary callers still see the environment fallback, but checked
            // callers must not get a value (even a valid one) from either layer.
            assert_eq!(loaded.lookup()("SHADOW_ALL").as_deref(), Some("true"));
            assert_eq!(loaded.lookup()("GUILD_ID").as_deref(), Some("501"));
            for key in ["SHADOW_ALL", "GUILD_ID", "VC_MODE"] {
                assert_eq!(loaded.checked_lookup(key), Err(verdict));
            }
            return;
        }

        let scratch = Scratch::new("unknown-safety-key");
        let name = "shadow-verdict.toml";
        fs::write(
            scratch.0.join(name),
            format!("{TYPO} = true\nGUILD_ID = 501\n"),
        )
        .unwrap();
        let stdout = assert_passed(
            command(
                "app_config::startup::tests::unknown_safety_key_refuses_checked_lookup_without_disclosing_the_key",
                &scratch.0,
            )
            .env("CONFIG_PATH", name)
            .env("SHADOW_ALL", "true")
            .output()
            .unwrap(),
        );
        assert!(stdout
            .lines()
            .any(|line| line == format!("Config unknown keys: {TYPO}")));
    }

    #[test]
    fn omitted_safety_key_is_valid_and_checked_lookup_preserves_layering() {
        if child() {
            let loaded = load().unwrap();
            let verdict = loaded.validity();
            assert_eq!(verdict, ConfigValidity::Valid);
            assert_eq!(verdict.as_str(), "valid");
            assert_eq!(format!("{verdict:?}"), "valid");
            assert_eq!(verdict.to_string(), "valid");
            assert_eq!(loaded.checked_lookup("SHADOW_ALL"), Ok(None));
            assert_eq!(loaded.checked_lookup("GUILD_ID"), Ok(Some("501".into())));
            assert_eq!(loaded.checked_lookup("FLASH_MODE"), Ok(Some("".into())));
            assert_eq!(loaded.checked_lookup("VC_MODE"), Ok(Some("off".into())));
            return;
        }

        let scratch = Scratch::new("omitted-safety-key");
        let name = "shadow-verdict.toml";
        fs::write(scratch.0.join(name), "GUILD_ID = 501\nFLASH_MODE = ''\n").unwrap();
        assert_passed(
            command(
                "app_config::startup::tests::omitted_safety_key_is_valid_and_checked_lookup_preserves_layering",
                &scratch.0,
            )
            .env("CONFIG_PATH", name)
            .env("GUILD_ID", "601")
            .env("FLASH_MODE", "shadow")
            .env("VC_MODE", "off")
            .output()
            .unwrap(),
        );
    }

    #[test]
    fn corrupt_file_refuses_loading_with_a_redacted_validity_verdict() {
        if child() {
            let error = load()
                .err()
                .expect("corrupt config must not yield a lookup");
            let verdict = error.validity();
            assert_eq!(verdict, ConfigValidity::FileCorrupt);
            assert_eq!(verdict.as_str(), "file_corrupt");
            assert_eq!(format!("{verdict:?}"), "file_corrupt");
            assert_eq!(verdict.to_string(), "file_corrupt");
            return;
        }

        let scratch = Scratch::new("corrupt-shadow-config");
        let name = "sentinel-corrupt-shadow.toml";
        fs::write(
            scratch.0.join(name),
            "SHADOW_ALL = [ # sentinel-corrupt-value",
        )
        .unwrap();
        assert_passed(
            command(
                "app_config::startup::tests::corrupt_file_refuses_loading_with_a_redacted_validity_verdict",
                &scratch.0,
            )
            .env("CONFIG_PATH", name)
            .env("SHADOW_ALL", "true")
            .output()
            .unwrap(),
        );
    }

    #[test]
    fn only_cwd_dotenv_is_loaded() {
        if child() {
            let loaded = load().unwrap();
            assert_eq!(loaded.lookup()("CF3_PARENT_ONLY"), None);
            assert_eq!(
                loaded.lookup()("CF3_LOCAL_ONLY").as_deref(),
                env::var("CF3_EXPECT_LOCAL").ok().as_deref()
            );
            assert_eq!(
                loaded.lookup()("CF3_ALREADY_SET").as_deref(),
                Some("process")
            );
            return;
        }
        let scratch = Scratch::new("dotenv");
        fs::write(scratch.0.join(".env"), "CF3_PARENT_ONLY=must-not-load\n").unwrap();
        let cwd = scratch.0.join("child");
        fs::create_dir(&cwd).unwrap();
        let run = || {
            let mut child = command(
                "app_config::startup::tests::only_cwd_dotenv_is_loaded",
                &cwd,
            );
            child.env("CF3_ALREADY_SET", "process");
            child
        };
        let stdout = assert_passed(run().output().unwrap());
        assert!(stdout.contains(".env: none"));
        fs::write(
            cwd.join(".env"),
            "CF3_LOCAL_ONLY=local\nCF3_ALREADY_SET=must-not-replace\n",
        )
        .unwrap();
        let stdout = assert_passed(run().env("CF3_EXPECT_LOCAL", "local").output().unwrap());
        assert!(stdout.contains(".env: loaded"));
    }

    #[test]
    fn reports_print_names_only() {
        if child() {
            load().unwrap();
            return;
        }
        let scratch = Scratch::new("reports");
        let name = "sentinel-not-for-output.toml";
        fs::write(
            scratch.0.join(name),
            "UNKNOWN_TYPO = 'sentinel-not-for-output'\n",
        )
        .unwrap();
        let stdout = assert_passed(
            command(
                "app_config::startup::tests::reports_print_names_only",
                &scratch.0,
            )
            .env("CONFIG_PATH", name)
            .env("REACTION_ROLE_DB_PATH", "sentinel-not-for-output")
            .env("DISCORD_TOKEN", "sentinel-not-for-output")
            .output()
            .unwrap(),
        );
        assert!(stdout
            .lines()
            .any(|line| line == "Config file: loaded (1 keys)"));
        assert!(stdout
            .lines()
            .any(|line| line == "Config unknown keys: UNKNOWN_TYPO"));
        assert!(stdout
            .lines()
            .any(|line| line == "Config env keys to move: REACTION_ROLE_DB_PATH"));
        assert!(!stdout.contains("sentinel-not-for-output"));
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn non_unicode_fallback_preserves_feature_and_core_rules() {
        if child() {
            let loaded = load().unwrap();
            let lookup = loaded.lookup();
            assert_eq!(lookup("BUMP_MODE").as_deref(), Some("\0"));
            assert_eq!(lookup("LOG_OUTBOX_MODE").as_deref(), Some("\0"));
            assert_eq!(lookup("FLASH_MODE"), None);
            let config = Config::from_lookup(&lookup).unwrap();
            assert_eq!(config.invalid_core_keys, ["LOG_EXCLUDED_CHANNEL_IDS"]);
            if loaded.file.is_some() {
                assert_eq!(
                    config.ticket_archive_retention,
                    RetentionPolicy::AfterDays(13)
                );
                assert!(config.tickets.is_some());
            } else {
                assert_eq!(config.ticket_archive_retention, RetentionPolicy::Disabled);
                assert!(config.tickets.is_none());
                assert!(config.ticket_privacy_lockdown);
            }
            return;
        }
        #[cfg(unix)]
        let invalid = {
            use std::os::unix::ffi::OsStringExt;
            OsString::from_vec(vec![0xff])
        };
        #[cfg(windows)]
        let invalid = {
            use std::os::windows::ffi::OsStringExt;
            OsString::from_wide(&[0xd800])
        };
        let scratch = Scratch::new("non-unicode");
        let run = || {
            assert_passed(command("app_config::startup::tests::non_unicode_fallback_preserves_feature_and_core_rules", &scratch.0)
                .envs(ENV.iter().copied())
                .env("BUMP_MODE", &invalid)
                .env("LOG_OUTBOX_MODE", &invalid)
                .env("FLASH_MODE", &invalid)
                .env("TICKET_ARCHIVE_RETENTION_DAYS", &invalid)
                .env("LOG_EXCLUDED_CHANNEL_IDS", &invalid)
                .output().unwrap());
        };
        run();
        fs::write(
            scratch.0.join("config.toml"),
            "TICKET_ARCHIVE_RETENTION_DAYS = 13\n",
        )
        .unwrap();
        run();
    }
}
