use super::*;
use crate::log_outbox::policy::EnqueueScope;
use crate::log_outbox::runtime::{EnqueueRequest, LogPayload};
use crate::log_outbox::store::{LogRow, NewLogRow};

const GUILD: u64 = 910_921_932;
const CHANNEL: u64 = 940_951_962;
const TEXT: &str = "al2-private-sentinel";

fn assert_redacted(value: impl std::fmt::Debug) {
    for rendered in [format!("{value:?}"), format!("{value:#?}")] {
        assert!(!rendered.contains(&GUILD.to_string()), "guild leaked");
        assert!(!rendered.contains(&CHANNEL.to_string()), "channel leaked");
        assert!(!rendered.contains(TEXT), "text leaked");
    }
}

#[test]
fn enqueue_request_debug_redacts() {
    assert_redacted(EnqueueRequest {
        guild: GUILD,
        channel: CHANNEL,
        payload: TEXT,
        scope: EnqueueScope::Guild,
        excluded: false,
    });
}

#[test]
fn new_log_row_debug_redacts() {
    assert_redacted(NewLogRow {
        guild: GUILD,
        channel: CHANNEL,
        payload: TEXT,
        created_at: 0,
        next_at: 0,
        scope: EnqueueScope::Guild,
        excluded: false,
        max_rows: 10,
        max_payload_bytes: 100,
    });
}

#[test]
fn log_payload_debug_redacts() {
    assert_redacted(LogPayload {
        channel: CHANNEL,
        text: TEXT.into(),
    });
}

#[test]
fn log_row_debug_redacts() {
    assert_redacted(LogRow {
        id: 1,
        guild: GUILD,
        channel: CHANNEL,
        payload: TEXT.into(),
        created_at: 0,
        attempts: 0,
        next_at: 0,
        state: "pending".into(),
    });
}

fn config() -> Config {
    Config {
        discord_token: String::new(),
        log_channel_id: CHANNEL,
        age_role_1: 1,
        age_role_2: 2,
        reaction_role_db_path: "unused-reactions.sqlite".into(),
        staff_role_id: None,
        tickets: None,
        ticket_archive_retention: crate::tickets::retention::RetentionPolicy::Disabled,
        ticket_privacy_lockdown: false,
        core_db_path: None,
        guild_id: Some(GUILD),
        staff_alert_channel_id: None,
        log_excluded_channel_ids: vec![],
        log_excluded_category_ids: vec![],
        protected_role_ids: vec![],
        invalid_core_keys: vec![],
    }
}

fn from_keys(config: &Config, keys: &[(&str, &str)]) -> FeaturePlan {
    plan_features(
        &|key| {
            keys.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).into())
        },
        config,
    )
}

#[test]
fn outbox_mode_on_requires_home_guild() {
    for home in [None, Some(0)] {
        let mut config = config();
        config.guild_id = home;
        assert!(from_keys(&config, &[("LOG_OUTBOX_MODE", "live")])
            .lines
            .join("\n")
            .contains("home_guild_missing"));
    }
}

#[test]
fn outbox_bad_keys_report_codes_and_never_values() {
    for key in [
        "LOG_OUTBOX_MODE",
        "LOG_OUTBOX_MAX_ROWS",
        "LOG_OUTBOX_MAX_AGE_DAYS",
    ] {
        let plan = from_keys(&config(), &[(key, TEXT), ("LOG_OUTBOX_MODE", "live")]);
        let lines = plan.lines.join("\n");
        assert!(lines.contains(&format!("{key}: invalid_setting")));
        for sentinel in [TEXT.to_string(), GUILD.to_string(), CHANNEL.to_string()] {
            assert!(!lines.contains(&sentinel));
        }
    }
}
