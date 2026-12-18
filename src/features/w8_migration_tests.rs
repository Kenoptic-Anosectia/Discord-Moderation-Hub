//! W8-MIG-C: carry migration settings into startup. The carry is inert.
//!
//! The registered approval list and backup flag are parsed into the settings
//! the feature layer receives. Nothing here authorises a migration, logs the
//! values, or changes the feature plan.

use super::*;

fn config() -> Config {
    Config {
        discord_token: "synthetic-token".to_string(),
        log_channel_id: 700_010,
        age_role_1: 1,
        age_role_2: 2,
        reaction_role_db_path: "reaction-test.sqlite".to_string(),
        staff_role_id: None,
        tickets: None,
        ticket_archive_retention: crate::tickets::retention::RetentionPolicy::Disabled,
        ticket_privacy_lockdown: false,
        core_db_path: Some("core-test.sqlite".to_string()),
        guild_id: None,
        staff_alert_channel_id: None,
        log_excluded_channel_ids: vec![],
        log_excluded_category_ids: vec![],
        protected_role_ids: vec![],
        invalid_core_keys: vec![],
    }
}

fn carried(approvals: Option<&str>, backup: Option<&str>) -> MigrationSnapshot {
    Settings::from_config_with_migration(&config(), approvals, backup).migration
}

#[test]
fn absent_migration_keys_carry_an_empty_list_and_unverified_backup() {
    let snapshot = carried(None, None);
    assert!(
        matches!(snapshot.approvals, MigrationApprovals::List(ref list) if list.is_empty()),
        "absent keys must carry an empty parsed list"
    );
    assert!(!snapshot.backup_verified);
    let defaults = Settings::from_config(&config());
    assert!(
        matches!(
            defaults.migration.approvals,
            MigrationApprovals::List(ref list) if list.is_empty()
        ),
        "from_config stays absent when no migration values are passed"
    );
    assert!(!defaults.migration.backup_verified);
}

#[test]
fn valid_approval_list_is_carried_as_parsed_tokens() {
    let snapshot = carried(Some("jobs@0>1, voice_rooms@1>2!destructive"), Some("true"));
    match snapshot.approvals {
        MigrationApprovals::List(list) => {
            assert_eq!(list.len(), 2, "both tokens are carried");
            assert_eq!(list[0].feature, "jobs");
            assert_eq!(list[0].from, 0);
            assert_eq!(list[0].to, 1);
            assert!(!list[0].destructive);
            assert_eq!(list[1].feature, "voice_rooms");
            assert_eq!(list[1].from, 1);
            assert_eq!(list[1].to, 2);
            assert!(list[1].destructive);
        }
        MigrationApprovals::Invalid(code) => {
            panic!("a valid list must not be a parse error ({code})")
        }
    }
    assert!(snapshot.backup_verified);
}

#[test]
fn bad_token_makes_the_whole_list_a_parse_error() {
    let snapshot = carried(Some("jobs@0>1, NOT_A_TOKEN"), None);
    match snapshot.approvals {
        MigrationApprovals::Invalid(code) => {
            assert_eq!(code, "migration_approvals_invalid");
        }
        MigrationApprovals::List(list) => {
            panic!(
                "a bad token must not keep a partial list (len {})",
                list.len()
            );
        }
    }
    assert!(!snapshot.backup_verified);
}

#[test]
fn backup_word_variants_are_false_unless_exact_true() {
    let cases = [
        (None, false),
        (Some("true"), true),
        (Some("True"), false),
        (Some("TRUE"), false),
        (Some(" true"), false),
        (Some("true "), false),
        (Some("yes"), false),
    ];
    for (raw, expected) in cases {
        let snapshot = carried(None, raw);
        assert_eq!(
            snapshot.backup_verified, expected,
            "backup {raw:?} must be {expected}"
        );
    }
}

#[test]
fn debug_and_display_never_show_the_raw_approval_text() {
    let raw = "zzsentinel@0>1, voice_rooms@0>2";
    let settings = Settings::from_config_with_migration(&config(), Some(raw), Some("true"));
    let debug = format!("{settings:?}");
    let snapshot_debug = format!("{:?}", settings.migration);
    let snapshot_display = settings.migration.to_string();
    for (label, text) in [
        ("settings debug", debug.as_str()),
        ("snapshot debug", snapshot_debug.as_str()),
        ("snapshot display", snapshot_display.as_str()),
    ] {
        assert!(!text.contains(raw), "{label} contains the raw list: {text}");
        assert!(
            !text.contains("zzsentinel"),
            "{label} contains the approval feature: {text}"
        );
        assert!(
            !text.contains("voice_rooms"),
            "{label} contains a carried token: {text}"
        );
    }
    assert!(!settings.summary().contains(raw));
    assert!(!settings.summary().contains("zzsentinel"));

    let bad = "zzsentinelbad, jobs@0>1";
    let bad_settings = Settings::from_config_with_migration(&config(), Some(bad), Some("TRUE"));
    let bad_debug = format!("{bad_settings:?}");
    let bad_display = bad_settings.migration.to_string();
    assert!(!bad_debug.contains(bad), "{bad_debug}");
    assert!(!bad_debug.contains("zzsentinelbad"), "{bad_debug}");
    assert!(!bad_debug.contains("TRUE"), "{bad_debug}");
    assert!(!bad_display.contains(bad), "{bad_display}");
    assert!(!bad_display.contains("zzsentinelbad"), "{bad_display}");
    assert!(!bad_display.contains("TRUE"), "{bad_display}");
    assert!(
        bad_debug.contains("migration_approvals_invalid"),
        "the fixed parse-error code is the redacted form: {bad_debug}"
    );
}

#[test]
fn migration_keys_leave_the_feature_plan_unchanged() {
    let bare = plan_features(&|_| None, &config());
    let with_keys = plan_features(
        &|key| match key {
            "MIGRATION_APPROVALS" => Some("jobs@0>1, zzsentinel@0>2".to_string()),
            "MIGRATION_BACKUP_VERIFIED" => Some("true".to_string()),
            _ => None,
        },
        &config(),
    );
    assert_eq!(bare.lines, with_keys.lines);
    assert!(bare.lines.is_empty(), "unset modes stay silent");
    assert_eq!(bare.flash.is_some(), with_keys.flash.is_some());
    assert_eq!(bare.safeword.is_some(), with_keys.safeword.is_some());
    assert_eq!(
        bare.reaction_roles.is_some(),
        with_keys.reaction_roles.is_some()
    );
    assert_eq!(bare.welcome.is_some(), with_keys.welcome.is_some());
    assert_eq!(bare.embeds.is_some(), with_keys.embeds.is_some());
    assert_eq!(bare.bump.is_some(), with_keys.bump.is_some());
    assert_eq!(bare.log_outbox.is_some(), with_keys.log_outbox.is_some());
    assert_eq!(bare.voice_rooms.is_some(), with_keys.voice_rooms.is_some());
    assert_eq!(bare.staff_alert_channel, with_keys.staff_alert_channel);
    assert_eq!(bare.home_guild, with_keys.home_guild);
    assert!(bare.flash.is_none());
    assert!(bare.voice_rooms.is_none());
    let joined = with_keys.lines.join("\n");
    assert!(!joined.contains("zzsentinel"));
    assert!(!joined.contains("jobs@0>1"));

    let absent = Settings::from_config(&config());
    let carried_settings = Settings::from_config_with_migration(
        &config(),
        Some("jobs@0>1, zzsentinel@0>2"),
        Some("true"),
    );
    assert_eq!(absent.summary(), carried_settings.summary());
    assert!(!carried_settings.summary().contains("zzsentinel"));
    assert_eq!(absent.guild, carried_settings.guild);
    assert_eq!(absent.core_db_path, carried_settings.core_db_path);
    assert_eq!(
        absent.protected_role_count,
        carried_settings.protected_role_count
    );
}
