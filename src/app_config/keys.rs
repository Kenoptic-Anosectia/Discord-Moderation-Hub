//! Non-secret, non-bootstrap configuration names recognized by the parsers.

pub const KNOWN_KEYS: &[&str] = &[
    "ACTIVITY_AFK_CHANNEL_ID",
    "ACTIVITY_COUNT_SELF_DEAFENED",
    "ACTIVITY_EXCLUDED_CHANNEL_IDS",
    "ACTIVITY_MODE",
    "AGE_ROLE_1",
    "AGE_ROLE_2",
    "AGE_VERIFICATION_CATEGORY_ID",
    "ALTSIG_BAN_DAYS",
    "ALTSIG_LEAVE_DAYS",
    "ALTSIG_MODE",
    "BUMP_BOT_ID",
    "BUMP_CHANNEL_ID",
    "BUMP_INTERVAL_SECS",
    "BUMP_MODE",
    "BUMP_ROLE_ID",
    "BUMP_SUCCESS_MARKER",
    "CORE_DB_PATH",
    "DSR_CONFIRM_FAILURE_WINDOW_MINUTES",
    "DSR_CONFIRM_LIFETIME_MINUTES",
    "DSR_CONFIRM_MAX_FAILURES",
    "DSR_EXPORT_MAX_ROWS_PER_STORE",
    "DSR_MODE",
    "DSR_OPT_OUT_DEFAULT_SCOPE",
    "DSR_REMINDER_DAYS_BEFORE",
    "EMBED_MODE",
    "EMBED_PUBLISHERS",
    "EMBED_TEMPLATE_DIR",
    "FLASH_CHANNEL_IDS",
    "FLASH_DELAY_SECS",
    "FLASH_INCLUDE_THREADS",
    "FLASH_MODE",
    "FLASH_PING_ROLE_ID",
    "GUILD_ID",
    "JOINGATE_AD_NAME",
    "JOINGATE_BOT_ADDED",
    "JOINGATE_BOT_ADD_ALLOW_USER_IDS",
    "JOINGATE_MIN_ACCOUNT_DAYS",
    "JOINGATE_MODE",
    "JOINGATE_NO_AVATAR",
    "JOINGATE_TIMEOUT_SECS",
    "JOINGATE_UNVERIFIED_BOT",
    "JOINGATE_USERNAME_LIST",
    "JOINGATE_USERNAME_LIST_ACTION",
    "JOINGATE_YOUNG_ACCOUNT",
    "JOIN_ROLE_IDS",
    "LEVELS_MODE",
    "LEVEL_CURVE",
    "LEVEL_REWARDS",
    "LEVEL_REWARD_STACK",
    "LEVEL_UP_CHANNEL_ID",
    "LOCKDOWN_AUTO",
    "LOCKDOWN_AUTO_MENTIONS",
    "LOCKDOWN_AUTO_MESSAGES",
    "LOCKDOWN_AUTO_SCOPE",
    "LOCKDOWN_AUTO_WINDOW_SECS",
    "LOCKDOWN_DURATION_SECS",
    "LOCKDOWN_EXEMPT_ROLE_IDS",
    "LOCKDOWN_MAX_CHANNELS",
    "LOCKDOWN_MODE",
    "LOGEXT_ENABLED_KINDS",
    "LOGEXT_MODE",
    "LOGROUTE_DEFAULT_CHANNEL_ID",
    "LOGROUTE_DISABLED_EVENTS",
    "LOGROUTE_IGNORE_BOTS",
    "LOGROUTE_IGNORE_CHANNEL_IDS",
    "LOGROUTE_IGNORE_ROLE_IDS",
    "LOGROUTE_IGNORE_USER_IDS",
    "LOGROUTE_MODE",
    "LOGROUTE_PRESET",
    "LOGROUTE_ROUTES",
    "LOG_CHANNEL_ID",
    "LOG_EXCLUDED_CATEGORY_IDS",
    "LOG_EXCLUDED_CHANNEL_IDS",
    "LOG_OUTBOX_MAX_AGE_DAYS",
    "LOG_OUTBOX_MAX_ROWS",
    "LOG_OUTBOX_MODE",
    "MIGRATION_APPROVALS",
    "MIGRATION_BACKUP_VERIFIED",
    "MODERATION_MODE",
    "MODESC_LADDER",
    "MODESC_MODE",
    "MOD_REASON_REQUIRED",
    "MOD_STAFF_ROLE_IDS",
    "PERM_COMMAND_PERMITS",
    "PERM_EXEMPT_JOIN_GATE_IDS",
    "PERM_EXEMPT_LINK_FILTER_IDS",
    "PERM_EXEMPT_LOCKDOWN_IDS",
    "PERM_EXEMPT_RAID_IDS",
    "PERM_EXEMPT_VERIFICATION_IDS",
    "PERM_OWNER_IDS",
    "PERM_STAFF_ROLE_IDS",
    "PERM_TRUSTED_ADMIN_IDS",
    "PROTECTED_ROLE_IDS",
    "RAID_JOIN_BURST_COUNT",
    "RAID_JOIN_BURST_SECS",
    "RAID_MASS_MENTION_COUNT",
    "RAID_MODE",
    "RAID_NEW_ACCOUNT_DAYS",
    "RAID_REPEAT_COUNT",
    "RAID_REPEAT_WINDOW_SECS",
    "REACTION_ROLES_MODE",
    "REACTION_ROLE_DB_PATH",
    "ROLE_ADMIN_MODE",
    "ROLE_MEMORY_ALLOW_ROLE_IDS",
    "ROLE_MEMORY_ALWAYS_RESTORE_ROLE_IDS",
    "ROLE_MEMORY_MODE",
    "ROLE_MEMORY_REQUIRE_VERIFICATION",
    "ROLE_MEMORY_TTL_DAYS",
    "SAFEWORD_CHANNEL_ID",
    "SAFEWORD_DEFER_GRANTS",
    "SAFEWORD_DM",
    "SAFEWORD_EMOJI_ID",
    "SAFEWORD_MESSAGE_ID",
    "SAFEWORD_MODE",
    "SAFEWORD_RESTRICTED_ROLE_IDS",
    "SAFEWORD_ROLE_ID",
    "SHADOW_ALL",
    "SHADOW_REPORT_INTERVAL_SECS",
    "STAFF_ALERT_CHANNEL_ID",
    "STAFF_ROLE_ID",
    "STARBOARD_CHANNEL_ID",
    "STARBOARD_EXCLUDED_CHANNEL_IDS",
    "STARBOARD_MODE",
    "STARBOARD_THRESHOLD",
    "STATDOCK_DOCKS",
    "STATDOCK_INTERVAL_SECS",
    "STATDOCK_MAX_RENAMES_PER_HOUR",
    "STATDOCK_MODE",
    "STATDOCK_ROUNDING",
    "STATROLE_MAX_CHANGES_PER_RUN",
    "STATROLE_MODE",
    "STATROLE_RULES",
    "STATSHIST_DEFAULT_RANGE_DAYS",
    "STATSHIST_EMOJI_CAP",
    "STATSHIST_MODE",
    "STATSHIST_RETENTION_DAYS",
    "STATS_DEFAULT_DAYS",
    "STATS_MODE",
    "STATS_OTHERS_VISIBLE_TO",
    "SUGGEST_ALLOW_SELF_VOTE",
    "SUGGEST_COOLDOWN_SECS",
    "SUGGEST_EXPIRE_DAYS",
    "SUGGEST_MAX_LEN",
    "SUGGEST_MAX_OPEN_PER_USER",
    "SUGGEST_MIN_LEN",
    "SUGGEST_MODE",
    "SUGGEST_REASON_REQUIRED_FOR",
    "SUGGEST_STAFF_ROLE_IDS",
    "TICKETS_ENABLED",
    "TICKET_ARCHIVE_RETENTION_DAYS",
    "TICKET_CATEGORY_ID",
    "TICKET_DB_PATH",
    "TICKET_GUILD_ID",
    "TICKET_RET_AGE_DAYS",
    "TICKET_RET_BAN_TAIL_YEARS",
    "TICKET_RET_GENERAL_DAYS",
    "TICKET_RET_MODE",
    "TICKET_RET_MODERATION_CAP_YEARS",
    "TICKET_RET_MODERATION_YEARS",
    "TICKET_RET_SENSITIVE_DAYS",
    "TICKET_RET_TIER_DAYS",
    "VC_CATEGORY_ID",
    "VC_CREATE_COOLDOWN_SECS",
    "VC_DEFAULT_NAME",
    "VC_EMPTY_GRACE_SECS",
    "VC_HUB_CHANNEL_IDS",
    "VC_JOIN_REQUEST_COOLDOWN_SECS",
    "VC_MAX_ROOMS",
    "VC_MODE",
    "VC_OVERRIDE_ROLE_IDS",
    "VC_PER_USER_CAP",
    "VC_RENAME_BUDGET",
    "VC_RENAME_WINDOW_SECS",
    "VC_SETUP_TIMEOUT_SECS",
    "VC_SORT_MAX_MOVES_PER_RUN",
    "VC_SORT_MODE",
    "VC_SORT_ORDER",
    "VERIFY_ALERT_MIN_LINKED_SIGNALS",
    "VERIFY_COOLDOWN_SECS",
    "VERIFY_ESTABLISHED_ACCOUNT_DAYS",
    "VERIFY_MAX_ATTEMPTS_PER_NETWORK_HOUR",
    "VERIFY_MAX_ATTEMPTS_PER_USER_HOUR",
    "VERIFY_MODE",
    "VERIFY_PENDING_TIMEOUT_HOURS",
    "VERIFY_YOUNG_ACCOUNT_DAYS",
    "WELCOME_CHANNEL_ID",
    "WELCOME_CHANNEL_LINKS",
    "WELCOME_MODE",
    "WELCOME_ROLE_LINKS",
    "WELCOME_TEMPLATE_PATH",
    "XP_COOLDOWN_SECS",
    "XP_MESSAGE_MAX",
    "XP_MESSAGE_MIN",
    "XP_RETENTION_DAYS",
    "XP_RETENTION_MODE",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_config::loader::{is_secret_key, KEY_CONFIG_PATH};

    #[test]
    fn keys_are_strictly_sorted_and_not_secret_or_bootstrap() {
        assert!(KNOWN_KEYS.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(KNOWN_KEYS
            .iter()
            .all(|key| !is_secret_key(key) && *key != KEY_CONFIG_PATH));
    }

    const EXAMPLE: &str = include_str!("../../config.example.toml");
    const DOC_ROOMS: &str = include_str!("../../docs/verification/VOICE-ROOMS.md");
    const DOC_STATES: &str = include_str!("../../docs/verification/VOICE-ROOM-STATES.md");
    const DOC_SORTING: &str = include_str!("../../docs/verification/VOICE-ROOM-SORTING.md");

    /// Owner decision Q5: `VC_*` is the only voice-room key family. (retired name, replacement).
    /// `VOICE_ROOM_GLOBAL_CAP` and `VC_MAX_ROOMS` are the same concept (the cap on rooms that
    /// exist at once), so the two merge into `VC_MAX_ROOMS`.
    const VOICE_KEY_MAP: &[(&str, &str)] = &[
        ("VOICE_ROOMS_MODE", "VC_MODE"),
        ("VOICE_ROOM_CATEGORY_ID", "VC_CATEGORY_ID"),
        ("VOICE_ROOM_CREATE_COOLDOWN_SECS", "VC_CREATE_COOLDOWN_SECS"),
        ("VOICE_ROOM_EMPTY_GRACE_SECS", "VC_EMPTY_GRACE_SECS"),
        ("VOICE_ROOM_HUB_CHANNEL_ID", "VC_HUB_CHANNEL_IDS"),
        ("VOICE_ROOM_PER_USER_CAP", "VC_PER_USER_CAP"),
        ("VOICE_ROOM_GLOBAL_CAP", "VC_MAX_ROOMS"),
        ("VOICE_ROOM_DEFAULT_NAME", "VC_DEFAULT_NAME"),
        ("VOICE_ROOM_RENAME_BUDGET", "VC_RENAME_BUDGET"),
        ("VOICE_ROOM_RENAME_WINDOW_SECS", "VC_RENAME_WINDOW_SECS"),
        ("SETUP_TIMEOUT_SECS", "VC_SETUP_TIMEOUT_SECS"),
        (
            "JOIN_REQUEST_COOLDOWN_SECS",
            "VC_JOIN_REQUEST_COOLDOWN_SECS",
        ),
        ("VOICE_OVERRIDE_ROLE_IDS", "VC_OVERRIDE_ROLE_IDS"),
    ];

    /// The voice-room keys that were already `VC_*` and are not renamed.
    const VC_KEYS_ALREADY_PREFIXED: &[&str] =
        &["VC_SORT_MAX_MOVES_PER_RUN", "VC_SORT_MODE", "VC_SORT_ORDER"];

    /// Every `VC_*` key there must be, sorted.
    const EXPECTED_VC_KEYS: &[&str] = &[
        "VC_CATEGORY_ID",
        "VC_CREATE_COOLDOWN_SECS",
        "VC_DEFAULT_NAME",
        "VC_EMPTY_GRACE_SECS",
        "VC_HUB_CHANNEL_IDS",
        "VC_JOIN_REQUEST_COOLDOWN_SECS",
        "VC_MAX_ROOMS",
        "VC_MODE",
        "VC_OVERRIDE_ROLE_IDS",
        "VC_PER_USER_CAP",
        "VC_RENAME_BUDGET",
        "VC_RENAME_WINDOW_SECS",
        "VC_SETUP_TIMEOUT_SECS",
        "VC_SORT_MAX_MOVES_PER_RUN",
        "VC_SORT_MODE",
        "VC_SORT_ORDER",
    ];

    /// The `KEY = ` assignments of the example, commented out or not.
    fn example_assignment_keys() -> Vec<&'static str> {
        EXAMPLE
            .lines()
            .filter_map(|line| {
                line.trim_start()
                    .trim_start_matches('#')
                    .trim_start()
                    .split_once('=')
            })
            .map(|(key, _)| key.trim())
            .collect()
    }

    /// True when `doc` names `key` in backticks inside a table row (`| `KEY` | ...`).
    fn doc_has_table_row(doc: &str, key: &str) -> bool {
        let cell = format!("`{key}`");
        doc.lines()
            .any(|line| line.trim_start().starts_with('|') && line.contains(&cell))
    }

    #[test]
    fn retired_voice_names_are_gone_from_registry_and_example() {
        let example = example_assignment_keys();
        for (old, _) in VOICE_KEY_MAP {
            assert!(
                KNOWN_KEYS.binary_search(old).is_err(),
                "{old} is still registered"
            );
            assert!(!example.contains(old), "{old} is still in the example");
        }
        assert!(
            KNOWN_KEYS.iter().all(|key| !key.starts_with("VOICE_")),
            "a VOICE_* key is still registered"
        );
    }

    #[test]
    fn replacement_voice_names_are_registered_documented_and_inert() {
        let example = example_assignment_keys();
        for (old, new) in VOICE_KEY_MAP {
            assert!(
                KNOWN_KEYS.binary_search(new).is_ok(),
                "{old} -> {new}: not registered"
            );
            assert!(
                doc_has_table_row(DOC_ROOMS, new),
                "{old} -> {new}: missing from the VOICE-ROOMS.md before/after table"
            );
            assert!(
                doc_has_table_row(DOC_ROOMS, old),
                "{old} -> {new}: the retired name is missing from the before/after table"
            );
            assert_eq!(
                example.iter().filter(|key| *key == new).count(),
                1,
                "{old} -> {new}: needs exactly one example assignment"
            );
            // Inert: the example line is a comment, so copying the file changes nothing.
            let line = EXAMPLE
                .lines()
                .find(|line| {
                    line.trim_start_matches('#')
                        .trim_start()
                        .split_once('=')
                        .is_some_and(|(key, _)| key.trim() == *new)
                })
                .expect("example line");
            assert!(
                line.starts_with("# "),
                "{new}: example line is not commented"
            );
        }
        for key in VC_KEYS_ALREADY_PREFIXED {
            assert!(
                KNOWN_KEYS.binary_search(key).is_ok(),
                "{key}: not registered"
            );
            assert!(
                doc_has_table_row(DOC_SORTING, key),
                "{key}: missing from VOICE-ROOM-SORTING.md"
            );
            assert_eq!(example.iter().filter(|k| *k == key).count(), 1, "{key}");
        }
        for key in [
            "VC_SETUP_TIMEOUT_SECS",
            "VC_JOIN_REQUEST_COOLDOWN_SECS",
            "VC_OVERRIDE_ROLE_IDS",
        ] {
            assert!(
                doc_has_table_row(DOC_STATES, key),
                "{key}: missing from VOICE-ROOM-STATES.md"
            );
        }
    }

    #[test]
    fn vc_is_the_only_voice_key_family() {
        let registered: Vec<&str> = KNOWN_KEYS
            .iter()
            .copied()
            .filter(|key| key.starts_with("VC_"))
            .collect();
        assert_eq!(registered, EXPECTED_VC_KEYS);
        // Every replacement is a different key (the global cap merges into the existing
        // `VC_MAX_ROOMS`, not into another retired name), so the table has no duplicate target.
        let mut targets: Vec<&str> = VOICE_KEY_MAP.iter().map(|(_, new)| *new).collect();
        targets.sort_unstable();
        targets.dedup();
        assert_eq!(targets.len(), VOICE_KEY_MAP.len(), "duplicate target");
        for new in targets.iter().chain(VC_KEYS_ALREADY_PREFIXED) {
            assert!(
                EXPECTED_VC_KEYS.contains(new),
                "{new} is not an expected VC_ key"
            );
        }
        assert_eq!(
            targets.len() + VC_KEYS_ALREADY_PREFIXED.len(),
            EXPECTED_VC_KEYS.len()
        );
        assert!(VOICE_KEY_MAP.iter().all(|(old, new)| old != new));
    }

    #[test]
    fn every_voice_room_module_key_is_registered() {
        use crate::voice_rooms::{config, policy, sorting};
        for key in [
            config::KEY_MODE,
            config::KEY_HUB_CHANNEL_IDS,
            config::KEY_CATEGORY_ID,
            config::KEY_CREATE_COOLDOWN_SECS,
            config::KEY_MAX_ROOMS,
            config::KEY_EMPTY_GRACE_SECS,
            policy::KEY_MODE,
            policy::KEY_HUB_CHANNEL_IDS,
            policy::KEY_CATEGORY_ID,
            policy::KEY_PER_USER_CAP,
            policy::KEY_MAX_ROOMS,
            policy::KEY_CREATE_COOLDOWN_SECS,
            policy::KEY_EMPTY_GRACE_SECS,
            policy::KEY_DEFAULT_NAME,
            policy::KEY_RENAME_BUDGET,
            policy::KEY_RENAME_WINDOW_SECS,
            sorting::KEY_MODE,
            sorting::KEY_ORDER,
            sorting::KEY_MAX_MOVES_PER_RUN,
        ] {
            assert!(
                KNOWN_KEYS.binary_search(&key).is_ok(),
                "{key}: not registered"
            );
            assert!(EXPECTED_VC_KEYS.contains(&key), "{key}: not a VC_ key");
        }
    }

    /// Shadow-mode settings: registered and documented, but nothing reads them yet.
    const SHADOW_KEYS: &[&str] = &["SHADOW_ALL", "SHADOW_REPORT_INTERVAL_SECS"];

    #[test]
    fn shadow_keys_are_registered_once_and_the_example_stays_inert() {
        let example = example_assignment_keys();
        for key in SHADOW_KEYS {
            assert_eq!(
                KNOWN_KEYS.iter().filter(|known| *known == key).count(),
                1,
                "{key}: must be registered exactly once"
            );
            assert_eq!(
                example.iter().filter(|name| *name == key).count(),
                1,
                "{key}: needs exactly one example assignment"
            );
            // Inert: the example line is a comment, so copying the file changes nothing.
            let line = EXAMPLE
                .lines()
                .find(|line| {
                    line.trim_start_matches('#')
                        .trim_start()
                        .split_once('=')
                        .is_some_and(|(name, _)| name.trim() == *key)
                })
                .expect("example line");
            assert!(
                line.starts_with("# "),
                "{key}: example line is not commented"
            );
        }
        assert!(
            EXAMPLE
                .lines()
                .all(|line| !line.trim_start().starts_with("SHADOW_")),
            "a SHADOW_ key is active in the example"
        );
        assert!(EXAMPLE.contains("# SHADOW_ALL = \"false\""));
        assert!(EXAMPLE.contains("# SHADOW_REPORT_INTERVAL_SECS = \"900\""));
    }

    #[test]
    fn retired_deadline_days_is_not_a_known_key() {
        assert!(
            KNOWN_KEYS.binary_search(&"DSR_DEADLINE_DAYS").is_err(),
            "DSR_DEADLINE_DAYS is still registered"
        );
        assert!(
            !example_assignment_keys().contains(&"DSR_DEADLINE_DAYS"),
            "DSR_DEADLINE_DAYS is still assigned in the example"
        );
    }

    #[test]
    fn confirm_settings_are_registered_once_and_the_example_stays_inert() {
        const KEYS: &[&str] = &[
            "DSR_CONFIRM_FAILURE_WINDOW_MINUTES",
            "DSR_CONFIRM_LIFETIME_MINUTES",
            "DSR_CONFIRM_MAX_FAILURES",
        ];
        let example = example_assignment_keys();
        for key in KEYS {
            assert_eq!(
                KNOWN_KEYS.iter().filter(|known| *known == key).count(),
                1,
                "{key}: must be registered exactly once"
            );
            assert_eq!(
                example.iter().filter(|name| *name == key).count(),
                1,
                "{key}: needs exactly one example assignment"
            );
            let line = EXAMPLE
                .lines()
                .find(|line| {
                    line.trim_start_matches('#')
                        .trim_start()
                        .split_once('=')
                        .is_some_and(|(name, _)| name.trim() == *key)
                })
                .expect("example line");
            assert!(
                line.starts_with("# "),
                "{key}: example line is not commented"
            );
        }
    }

    #[test]
    fn includes_documented_example_assignments() {
        for line in include_str!("../../.env.example").lines() {
            let line = line.trim().trim_start_matches('#').trim_start();
            for word in line.split_whitespace() {
                let Some((key, _)) = word.split_once('=') else {
                    continue;
                };
                if key.starts_with(|c: char| c.is_ascii_uppercase())
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                {
                    assert!(
                        key == "DISCORD_TOKEN" || KNOWN_KEYS.binary_search(&key).is_ok(),
                        "missing example key {key}"
                    );
                }
            }
        }
    }
}
