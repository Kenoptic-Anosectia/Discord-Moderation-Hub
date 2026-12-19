//! W8-MIG-C: carry migration settings into startup. The carry is inert.
//!
//! The registered approval list and backup flag reach the feature settings as
//! owned parsed tokens. Nothing here authorises a migration, logs the values,
//! or changes the plan.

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

fn token(feature: &str, from: u32, to: u32, destructive: bool) -> CarriedApproval {
    CarriedApproval {
        feature: feature.to_string(),
        from,
        to,
        destructive,
    }
}

#[test]
fn absent_migration_keys_carry_an_empty_list_and_unverified_backup() {
    let snapshot = carried(None, None);
    assert!(snapshot.parsed_approvals().unwrap().is_empty());
    assert!(!snapshot.backup_verified);
    let defaults = Settings::from_config(&config());
    assert!(defaults.migration.parsed_approvals().unwrap().is_empty());
    assert!(!defaults.migration.backup_verified);
}

#[test]
fn valid_approval_list_is_carried_as_owned_parsed_tokens() {
    let snapshot = carried(Some("jobs@0>1, voice_rooms@1>2!destructive"), Some("true"));
    let parsed = snapshot.parsed_approvals().unwrap();
    assert!(parsed.len() == 2, "{:?}", parsed.len());
    assert!(parsed[0] == token("jobs", 0, 1, false));
    assert!(parsed[1] == token("voice_rooms", 1, 2, true));
    assert!(snapshot.backup_verified);
}

#[test]
fn bad_token_makes_the_whole_list_a_parse_error() {
    let snapshot = carried(Some("jobs@0>1, NOT_A_TOKEN"), None);
    assert_eq!(
        snapshot.parsed_approvals().err(),
        Some("migration_approvals_invalid")
    );
    assert!(snapshot.parsed.is_empty(), "never a partial list");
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
        assert_eq!(carried(None, raw).backup_verified, expected, "{raw:?}");
    }
}

#[test]
fn debug_and_display_never_show_the_raw_approval_text() {
    let raw = "zzsentinel@0>1, voice_rooms@0>2";
    let settings = Settings::from_config_with_migration(&config(), Some(raw), Some("true"));
    for text in [
        format!("{settings:?}"),
        format!("{:?}", settings.migration),
        settings.migration.to_string(),
        settings.summary(),
    ] {
        assert!(!text.contains(raw), "{text}");
        assert!(!text.contains("zzsentinel"), "{text}");
        assert!(!text.contains("voice_rooms"), "{text}");
    }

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
        "{bad_debug}"
    );
}

/// The carry holds owned parsed tokens, never raw text to parse again.
#[test]
fn carried_tokens_are_owned_parsed_values_not_reparsed_text() {
    let mut raw = String::from("jobs@0>1, voice_rooms@1>2!destructive");
    let snapshot = carried(Some(&raw), Some("true"));
    raw.clear();
    // Structural: the stored representation is owned parsed tokens.
    let stored: &[CarriedApproval] = &snapshot.parsed;
    assert!(stored.len() == 2, "{:?}", stored.len());
    assert!(stored[0] == token("jobs", 0, 1, false));
    assert!(stored[1] == token("voice_rooms", 1, 2, true));
    // The accessor hands back those same tokens; it parses nothing.
    let parsed: &[CarriedApproval] = snapshot.parsed_approvals().unwrap();
    assert!(std::ptr::eq(parsed.as_ptr(), stored.as_ptr()));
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
    assert_eq!(
        (
            bare.flash.is_some(),
            bare.safeword.is_some(),
            bare.reaction_roles.is_some(),
            bare.welcome.is_some(),
            bare.embeds.is_some(),
            bare.bump.is_some(),
            bare.log_outbox.is_some(),
            bare.voice_rooms.is_some(),
            bare.staff_alert_channel,
            bare.home_guild,
        ),
        (
            with_keys.flash.is_some(),
            with_keys.safeword.is_some(),
            with_keys.reaction_roles.is_some(),
            with_keys.welcome.is_some(),
            with_keys.embeds.is_some(),
            with_keys.bump.is_some(),
            with_keys.log_outbox.is_some(),
            with_keys.voice_rooms.is_some(),
            with_keys.staff_alert_channel,
            with_keys.home_guild,
        )
    );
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
