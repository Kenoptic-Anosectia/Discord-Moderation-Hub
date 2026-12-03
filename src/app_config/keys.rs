//! Non-secret, non-bootstrap configuration names recognized by the parsers.

pub const KNOWN_KEYS: &[&str] = &[
    "ACTIVITY_AFK_CHANNEL_ID",
    "ACTIVITY_COUNT_SELF_DEAFENED",
    "ACTIVITY_EXCLUDED_CHANNEL_IDS",
    "ACTIVITY_MODE",
    "AGE_ROLE_1",
    "AGE_ROLE_2",
    "AGE_VERIFICATION_CATEGORY_ID",
    "BUMP_BOT_ID",
    "BUMP_CHANNEL_ID",
    "BUMP_INTERVAL_SECS",
    "BUMP_MODE",
    "BUMP_ROLE_ID",
    "BUMP_SUCCESS_MARKER",
    "CORE_DB_PATH",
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
    "LOG_CHANNEL_ID",
    "LOG_EXCLUDED_CATEGORY_IDS",
    "LOG_EXCLUDED_CHANNEL_IDS",
    "LOG_OUTBOX_MAX_AGE_DAYS",
    "LOG_OUTBOX_MAX_ROWS",
    "LOG_OUTBOX_MODE",
    "MODERATION_MODE",
    "MOD_REASON_REQUIRED",
    "MOD_STAFF_ROLE_IDS",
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
    "STAFF_ALERT_CHANNEL_ID",
    "STAFF_ROLE_ID",
    "STARBOARD_CHANNEL_ID",
    "STARBOARD_EXCLUDED_CHANNEL_IDS",
    "STARBOARD_MODE",
    "STARBOARD_THRESHOLD",
    "STATS_DEFAULT_DAYS",
    "STATS_MODE",
    "STATS_OTHERS_VISIBLE_TO",
    "TICKETS_ENABLED",
    "TICKET_ARCHIVE_RETENTION_DAYS",
    "TICKET_CATEGORY_ID",
    "TICKET_DB_PATH",
    "TICKET_GUILD_ID",
    "VC_CATEGORY_ID",
    "VC_CREATE_COOLDOWN_SECS",
    "VC_EMPTY_GRACE_SECS",
    "VC_HUB_CHANNEL_IDS",
    "VC_MAX_ROOMS",
    "VC_MODE",
    "VOICE_ROOMS_MODE",
    "VOICE_ROOM_CATEGORY_ID",
    "VOICE_ROOM_CREATE_COOLDOWN_SECS",
    "VOICE_ROOM_DEFAULT_NAME",
    "VOICE_ROOM_EMPTY_GRACE_SECS",
    "VOICE_ROOM_GLOBAL_CAP",
    "VOICE_ROOM_HUB_CHANNEL_ID",
    "VOICE_ROOM_PER_USER_CAP",
    "VOICE_ROOM_RENAME_BUDGET",
    "VOICE_ROOM_RENAME_WINDOW_SECS",
    "WELCOME_CHANNEL_ID",
    "WELCOME_CHANNEL_LINKS",
    "WELCOME_MODE",
    "WELCOME_ROLE_LINKS",
    "WELCOME_TEMPLATE_PATH",
    "XP_COOLDOWN_SECS",
    "XP_MESSAGE_MAX",
    "XP_MESSAGE_MIN",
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
