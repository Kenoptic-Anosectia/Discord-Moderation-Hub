mod activity;
mod alt_signal;
mod app_config;
mod archive_safety;
mod bump;
mod challenge_token;
mod config;
mod data_requests;
mod deletion_attribution;
mod embeds;
mod features;
mod flash;
mod jobs;
mod join_gate;
mod levels;
mod lockdown;
mod log_outbox;
mod log_routing;
mod mod_tools;
mod moderation;
mod permissions;
mod preflight;
mod preflight_wiring;
mod privacy_scope;
mod raid;
mod role_admin;
mod role_memory;
mod role_menus;
mod roles;
mod safeword;
mod settings;
mod shadow_entry;
mod shadow_report;
mod starboard;
mod statdocks;
mod statroles;
mod stats;
mod stats_history;
mod storage;
mod suggestions;
mod text_helpers;
mod ticket_retention;
mod tickets;
mod verification;
mod voice_rooms;
mod welcome;

use config::Config;
use deletion_attribution::{
    attribute_deletion, AuditEntryLite, AuditLookupFailed, DeletedBy, LastSeenCounts,
    LOOKUP_DELAYS_MS,
};
use poise::serenity_prelude as serenity;
use poise::serenity_prelude::Mentionable;
use rusqlite::params;
#[cfg(test)]
use serenity::all::{ChannelId, PermissionOverwrite, PermissionOverwriteType, Permissions};
use serenity::builder::{
    CreateAttachment, CreateEmbed, CreateEmbedAuthor, CreateEmbedFooter, CreateMessage,
};
use serenity::model::channel::{ChannelType, ReactionType};
use serenity::model::colour::Colour;
use serenity::model::guild::audit_log::{Action, MemberAction, MessageAction};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use text_helpers::{
    code_block_or_placeholder, normalize_reaction_type, parse_emoji_input, truncate_for_embed,
};
use tokio::sync::RwLock;
use tokio::time::sleep;
use tokio_rusqlite::Connection;

type Error = Box<dyn std::error::Error + Send + Sync>;
type Context<'a> = poise::Context<'a, Data, Error>;

const AUDIT_MATCH_WINDOW_MS: u64 = 8000;
const CACHE_LIMIT: usize = 10000;

struct Data {
    config: Arc<Config>,
    message_cache: Arc<RwLock<HashMap<serenity::MessageId, CachedMessage>>>,
    rr_db: Arc<Connection>,
    tickets: Option<tickets::repository::Repository>,
    features: Arc<AppFeatures>,
    log_exclusion: features::LogExclusion,
    /// What the W2 wiring decided at start-up (see [`WiredFeatures`]).
    wired: WiredFeatures,
}

/// Start-up decisions of the optional features that the event handler and the commands read.
#[derive(Clone, Default)]
struct WiredFeatures {
    /// True when the new reaction-role feature owns the reaction events; the legacy
    /// `ReactionAdd`/`ReactionRemove` arms in `log_event_body` then stand down.
    reaction_roles_owned: bool,
    /// The running safeword feature, for the `/safeword` command. `None` when it is off or was
    /// dropped at start-up.
    safeword: Option<Arc<safeword::discord::SafewordRuntime>>,
    /// The running `/embed` runtime. `None` when embeds are off or were dropped at start-up.
    embeds: Option<Arc<embeds::discord::EmbedRuntime>>,
    bump: Option<Arc<bump::discord::BumpRuntime>>,
    log_outbox: Option<Arc<log_outbox::wiring::Handle>>,
    /// The logger routing shadow observer (W8-LG-B): it counts decisions and sends nothing.
    log_routing: Option<Arc<features::LogRoutingObserver>>,
}

/// The feature registry as the running bot uses it.
type AppFeatures = features::Features<serenity::Context, Data>;

#[derive(Clone)]
struct CachedMessage {
    author_id: u64,
    author_tag: String,
    author_avatar_url: Option<String>,
    content: String,
    embeds: Vec<serenity::Embed>,
    is_bot: bool,
}

#[derive(Clone)]
struct AuditActorInfo {
    moderator: String,
    reason: Option<String>,
}

// Retained baseline regression for Serenity's cache permission calculation.
#[cfg(test)]
macro_rules! cached_channel_permissions {
    ($cache:expr, $channel:expr, $user_id:expr) => {{
        let cache: &serenity::Cache = $cache;
        let channel: &serenity::GuildChannel = $channel;
        let user_id: serenity::UserId = $user_id;
        cache.guild(channel.guild_id).and_then(|guild| {
            let member = guild.members.get(&user_id)?;
            Some(guild.user_permissions_in(channel, member))
        })
    }};
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn configured_commands_are_unchanged_by_the_core_settings() {
        // None of the core settings adds or removes a command.
        let names = |enabled: bool| -> Vec<String> {
            configured_commands(enabled)
                .iter()
                .map(|c| c.name.to_string())
                .collect()
        };
        assert_eq!(names(false), vec!["age-verified", "reactionrole"]);
        assert_eq!(
            names(true),
            vec![
                "age-verified",
                "reactionrole",
                "ticket-panel-post",
                "ticket-close",
                "ticket-recover",
                "ticket-archives"
            ]
        );
    }

    #[test]
    fn ticket_commands_are_registered_only_with_valid_enabled_config() {
        assert!(!configured_commands(false)
            .iter()
            .any(|c| c.name == "ticket-panel-post"));
        assert!(configured_commands(true)
            .iter()
            .any(|c| c.name == "ticket-panel-post"));
    }
    #[test]
    fn archive_command_is_gated_and_has_slash_metadata() {
        const NAME: &str = "ticket-archives";
        assert!(!configured_commands(false).iter().any(|c| c.name == NAME));
        let enabled = configured_commands(true);
        let command = enabled.iter().find(|c| c.name == NAME).expect("registered");
        assert!(command.guild_only && command.slash_action.is_some());
        let params: Vec<_> = command
            .parameters
            .iter()
            .map(|p| (&*p.name, p.required))
            .collect();
        assert_eq!(params, [("action", true), ("id", false), ("offset", false)]);
    }

    #[test]
    fn close_and_recovery_commands_have_real_metadata_and_are_gated() {
        for name in ["ticket-close", "ticket-recover"] {
            assert!(!configured_commands(false).iter().any(|c| c.name == name));
            let on = configured_commands(true);
            let c = on.iter().find(|c| c.name == name).expect("registered");
            assert!(c.guild_only && c.slash_action.is_some());
        }
        let on = configured_commands(true);
        let rec = on.iter().find(|c| c.name == "ticket-recover").unwrap();
        let names: Vec<_> = rec.parameters.iter().map(|p| &*p.name).collect();
        assert_eq!(
            names,
            ["ticket_id", "action", "channel", "confirm", "reason"]
        );
        const {
            assert!(
                !tickets::runtime::OPENING_APPROVED,
                "opening stays gated in this change"
            )
        };
    }

    #[test]
    fn ticket_cached_permissions_preserve_visibility_and_cache_miss_policy() {
        let guild_id = serenity::GuildId::new(100);
        let user_id = serenity::UserId::new(200);
        // Exercise Serenity's real cache, role calculation, and channel overwrites offline.
        for case in 0..9 {
            let cache = serenity::Cache::default();
            let mut guild = serenity::Guild::default();
            guild.id = guild_id;
            guild.owner_id = serenity::UserId::new(if case == 6 { 200 } else { 999 });
            let mut member = serenity::Member::default();
            member.guild_id = guild_id;
            member.user.id = user_id;
            let mut everyone = serenity::Role::default();
            everyone.id = serenity::RoleId::new(guild_id.get());
            everyone.guild_id = guild_id;
            everyone.permissions = if case == 4 {
                Permissions::empty()
            } else {
                Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES
            };
            guild.roles.insert(everyone.id, everyone);
            let mut channel = serenity::GuildChannel::default();
            channel.id = ChannelId::new(300);
            channel.guild_id = guild_id;
            if matches!(case, 3 | 5 | 6) {
                channel.permission_overwrites.push(PermissionOverwrite {
                    allow: Permissions::empty(),
                    deny: Permissions::VIEW_CHANNEL,
                    kind: PermissionOverwriteType::Member(user_id),
                });
            }
            if case == 4 {
                channel.permission_overwrites.push(PermissionOverwrite {
                    allow: Permissions::VIEW_CHANNEL,
                    deny: Permissions::empty(),
                    kind: PermissionOverwriteType::Member(user_id),
                });
            }
            if matches!(case, 5 | 8) {
                let mut role = serenity::Role::default();
                role.id = serenity::RoleId::new(400);
                role.guild_id = guild_id;
                role.permissions = if case == 5 {
                    Permissions::ADMINISTRATOR
                } else {
                    Permissions::VIEW_CHANNEL
                };
                member.roles.push(role.id);
                guild.roles.insert(role.id, role);
                if case == 8 {
                    channel.permission_overwrites.push(PermissionOverwrite {
                        allow: Permissions::empty(),
                        deny: Permissions::VIEW_CHANNEL,
                        kind: PermissionOverwriteType::Role(serenity::RoleId::new(400)),
                    });
                }
            }
            if case != 1 {
                guild.members.insert(user_id, member);
            }
            if case != 0 {
                let mut event: serenity::GuildCreateEvent =
                    serde_json::from_value(serde_json::to_value(&guild).unwrap()).unwrap();
                cache.update(&mut event);
            }
            if case == 7 {
                // Lookup must use the channel's guild, not an interaction's guild.
                channel.guild_id = serenity::GuildId::new(101);
            }
            let permissions = cached_channel_permissions!(&cache, &channel, user_id);
            assert_eq!(
                permissions.is_none(),
                matches!(case, 0 | 1 | 7),
                "case {case}"
            );
            assert_eq!(
                permissions.map(|p| p.view_channel()).unwrap_or(false),
                matches!(case, 2 | 4 | 5 | 6),
                "case {case}"
            );
            if case == 2 {
                assert!(permissions.unwrap().send_messages());
            }
        }
    }

    fn age_member(roles: &[u64], permissions: Permissions) -> serenity::Member {
        let mut member = serenity::Member::default();
        member.guild_id = serenity::GuildId::new(100);
        member.roles = roles.iter().map(|id| serenity::RoleId::new(*id)).collect();
        member.permissions = Some(permissions);
        member
    }

    fn age_request<'a>(
        caller: &'a serenity::Member,
        target: &'a serenity::Member,
    ) -> AgeRoleRequest<'a> {
        AgeRoleRequest {
            guild_id: Some(serenity::GuildId::new(100)),
            caller: Some(caller),
            target,
            staff_role_id: Some(200),
            grant_roles: [300, 400],
            guild_roles: {
                const ROLES: &[serenity::RoleId] = &[
                    serenity::RoleId::new(200),
                    serenity::RoleId::new(300),
                    serenity::RoleId::new(400),
                ];
                ROLES
            },
        }
    }

    #[tokio::test]
    async fn age_nonstaff_with_manage_roles_is_denied_before_writes() {
        for permissions in [
            Permissions::empty(),
            Permissions::MANAGE_ROLES,
            Permissions::ADMINISTRATOR,
        ] {
            let caller = age_member(&[999], permissions);
            let target = age_member(&[777], Permissions::empty());
            let mut writes = Vec::new();
            let message = execute_age_roles(age_request(&caller, &target), |role| {
                writes.push(role);
                std::future::ready(Ok::<_, ()>(()))
            })
            .await;
            assert_eq!(
                message,
                "Only members of the configured staff role can use this command."
            );
            assert!(writes.is_empty());
        }
    }

    #[tokio::test]
    async fn age_invalid_context_or_configuration_never_writes() {
        let staff = age_member(&[200, 100, 999], Permissions::empty());
        let target = age_member(&[777], Permissions::empty());
        let mut foreign = staff.clone();
        foreign.guild_id = serenity::GuildId::new(101);
        for case in 0..13 {
            let mut request = age_request(&staff, &target);
            match case {
                0 => request.guild_id = None,
                1 => request.caller = None,
                2 => request.caller = Some(&foreign),
                3 => request.target = &foreign,
                4 => request.staff_role_id = None,
                5 => request.staff_role_id = Some(0),
                6 => request.staff_role_id = Some(100), // @everyone
                7 => request.staff_role_id = Some(999), // not a guild role
                8 => request.grant_roles[0] = 0,
                9 => request.grant_roles[1] = 0,
                10 => request.grant_roles[0] = 100,
                11 => request.grant_roles[1] = 200, // must not grant staff
                12 => request.grant_roles[1] = 999,
                _ => unreachable!(),
            }
            let mut writes = Vec::new();
            let message = execute_age_roles(request, |role| {
                writes.push(role);
                std::future::ready(Ok::<_, ()>(()))
            })
            .await;
            assert!(writes.is_empty(), "case {case}: {message}");
            assert!(!message.contains("now granted"));
        }
    }

    #[tokio::test]
    async fn age_staff_grants_are_ordered_additive_and_repeatable() {
        let staff = age_member(&[200], Permissions::empty());
        let target = age_member(&[777], Permissions::empty());
        let mut held = std::collections::HashSet::from([777]);
        // Existing roles are retained; explicit repeats restore either removed role.
        for removed in [None, None, Some(300), Some(400)] {
            if let Some(role) = removed {
                held.remove(&role);
            }
            let mut writes = Vec::new();
            let message = execute_age_roles(age_request(&staff, &target), |role| {
                writes.push(role.get());
                held.insert(role.get());
                std::future::ready(Ok::<_, ()>(()))
            })
            .await;
            assert_eq!(writes, [300, 400]);
            assert_eq!(held, std::collections::HashSet::from([777, 300, 400]));
            assert_eq!(message, "Both configured age roles are now granted.");
        }
    }

    #[tokio::test]
    async fn age_failed_grants_report_progress_and_never_rollback() {
        let staff = age_member(&[200], Permissions::empty());
        let target = age_member(&[777], Permissions::empty());
        for fail_at in [1, 2] {
            for preexisting in [vec![777], vec![777, 300, 400]] {
                let mut held: std::collections::HashSet<_> = preexisting.iter().copied().collect();
                let mut writes = Vec::new();
                let message = execute_age_roles(age_request(&staff, &target), |role| {
                    writes.push(role.get());
                    let result = if writes.len() == fail_at {
                        Err("synthetic private error")
                    } else {
                        held.insert(role.get());
                        Ok(())
                    };
                    std::future::ready(result)
                })
                .await;
                assert_eq!(writes.len(), fail_at);
                assert!(preexisting.iter().all(|role| held.contains(role)));
                assert_eq!(
                    message,
                    if fail_at == 1 {
                        "AGE_ROLE_1 request failed; AGE_ROLE_2 was not attempted. Existing roles were not removed. Discord may have applied the failed request; check the member before retrying."
                    } else {
                        "AGE_ROLE_1 request succeeded; AGE_ROLE_2 request failed. No roles were removed. Discord may have applied the failed request; check the member before retrying."
                    }
                );
                if fail_at == 2 {
                    assert!(held.contains(&300));
                }
                assert!(!message.contains("Both configured"));
                assert!(!message.contains("synthetic private error"));
            }
        }
    }

    #[test]
    fn age_command_metadata_allows_staff_without_manage_roles() {
        let command = age_verified();
        assert_eq!(command.name, "age-verified");
        assert!(command.guild_only);
        assert!(command.required_permissions.is_empty());
        assert!(command.default_member_permissions.is_empty());
        assert_eq!(command.required_bot_permissions, Permissions::MANAGE_ROLES);
        assert_eq!(command.parameters.len(), 1);
        assert_eq!(command.parameters[0].name, "user");
        assert!(command.slash_action.is_some());
        let registration =
            serde_json::to_value(command.create_as_slash_command().unwrap()).unwrap();
        // Discord treats a literal permissions "0" differently from no gate:
        // require the generated registration to omit/null the caller restriction.
        assert!(registration["default_member_permissions"].is_null());
        assert_eq!(registration["options"][0]["required"], true);
        assert_eq!(registration["options"][0]["type"], 6); // Discord USER option
    }

    // ---------------------------------------------------------------------
    // SF4: DM events must never reach the guild log channel.
    //
    // The logger's production routing seam is `guarded_log`: it runs the log-write sink
    // only for events that are provably guild events. These tests drive that real seam
    // with synthetic events whose guild id is absent (DM / group DM) and with the same
    // events carrying a guild id, and observe whether the sink ran.
    // ---------------------------------------------------------------------

    /// Synthetic guild id used by the logger scope tests.
    const SYNTHETIC_GUILD: u64 = 900_001;
    /// Synthetic DM channel id used by the logger scope tests.
    const SYNTHETIC_DM_CHANNEL: u64 = 900_002;
    /// Synthetic guild channel id used by the logger scope tests.
    const SYNTHETIC_GUILD_CHANNEL: u64 = 900_003;

    /// A synthetic message-create event in the given channel, with the given guild id.
    fn synthetic_message(ch: u64, guild: Option<u64>) -> serenity::FullEvent {
        let mut m = serenity::Message::default();
        m.id = serenity::MessageId::new(900_010);
        m.channel_id = serenity::ChannelId::new(ch);
        m.guild_id = guild.map(serenity::GuildId::new);
        m.content = "SYNTHETIC private DM text".to_string();
        serenity::FullEvent::Message { new_message: m }
    }

    /// A synthetic message-update event in the given channel, with the given guild id.
    fn synthetic_update(ch: u64, guild: Option<u64>) -> serenity::FullEvent {
        let mut payload = serde_json::json!({
            "id": "900011",
            "channel_id": ch.to_string(),
            "content": "SYNTHETIC private DM text",
        });
        if let Some(g) = guild {
            payload["guild_id"] = serde_json::json!(g.to_string());
        }
        serenity::FullEvent::MessageUpdate {
            old_if_available: None,
            new: None,
            event: serde_json::from_value(payload).unwrap(),
        }
    }

    /// A synthetic message-delete event in the given channel, with the given guild id.
    fn synthetic_delete(ch: u64, guild: Option<u64>) -> serenity::FullEvent {
        serenity::FullEvent::MessageDelete {
            channel_id: serenity::ChannelId::new(ch),
            deleted_message_id: serenity::MessageId::new(900_012),
            guild_id: guild.map(serenity::GuildId::new),
        }
    }

    /// A synthetic bulk-delete event in the given channel, with the given guild id.
    fn synthetic_bulk_delete(ch: u64, guild: Option<u64>) -> serenity::FullEvent {
        serenity::FullEvent::MessageDeleteBulk {
            channel_id: serenity::ChannelId::new(ch),
            multiple_deleted_messages_ids: vec![serenity::MessageId::new(900_013)],
            guild_id: guild.map(serenity::GuildId::new),
        }
    }

    /// A synthetic voice-state event with the given guild id.
    fn synthetic_voice(guild: Option<u64>) -> serenity::FullEvent {
        let mut payload = serde_json::json!({
            "user_id": "900014",
            "session_id": "synthetic",
            "deaf": false,
            "mute": false,
            "self_deaf": false,
            "self_mute": false,
            "self_video": false,
            "suppress": false,
        });
        if let Some(g) = guild {
            payload["guild_id"] = serde_json::json!(g.to_string());
        }
        serenity::FullEvent::VoiceStateUpdate {
            old: None,
            new: serde_json::from_value(payload).unwrap(),
        }
    }

    /// A synthetic invite-create event for the given channel, with the given guild id.
    fn synthetic_invite_create(ch: u64, guild: Option<u64>) -> serenity::FullEvent {
        let mut payload = serde_json::json!({
            "channel_id": ch.to_string(),
            "code": "SYNTHETIC",
            "created_at": "2026-01-01T00:00:00Z",
            "max_age": 0,
            "max_uses": 0,
            "temporary": false,
            "uses": 0,
        });
        if let Some(g) = guild {
            payload["guild_id"] = serde_json::json!(g.to_string());
        }
        serenity::FullEvent::InviteCreate {
            data: serde_json::from_value(payload).unwrap(),
        }
    }

    /// A synthetic invite-delete event for the given channel, with the given guild id.
    fn synthetic_invite_delete(ch: u64, guild: Option<u64>) -> serenity::FullEvent {
        let mut payload = serde_json::json!({
            "channel_id": ch.to_string(),
            "code": "SYNTHETIC",
        });
        if let Some(g) = guild {
            payload["guild_id"] = serde_json::json!(g.to_string());
        }
        serenity::FullEvent::InviteDelete {
            data: serde_json::from_value(payload).unwrap(),
        }
    }

    /// A synthetic reaction-add event for the given channel, with the given guild id.
    fn synthetic_reaction(ch: u64, guild: Option<u64>) -> serenity::FullEvent {
        let mut payload = serde_json::json!({
            "channel_id": ch.to_string(),
            "message_id": "900015",
            "user_id": "900016",
            "emoji": {"name": "x"},
            "burst": false,
            "burst_colours": [],
            "type": 0,
        });
        if let Some(g) = guild {
            payload["guild_id"] = serde_json::json!(g.to_string());
        }
        serenity::FullEvent::ReactionAdd {
            add_reaction: serde_json::from_value(payload).unwrap(),
        }
    }

    /// Every logger path that can see an event with no guild id (DM / group DM).
    fn synthetic_dm_events() -> Vec<serenity::FullEvent> {
        vec![
            synthetic_message(SYNTHETIC_DM_CHANNEL, None),
            synthetic_update(SYNTHETIC_DM_CHANNEL, None),
            synthetic_delete(SYNTHETIC_DM_CHANNEL, None),
            synthetic_bulk_delete(SYNTHETIC_DM_CHANNEL, None),
            synthetic_voice(None),
            synthetic_invite_create(SYNTHETIC_DM_CHANNEL, None),
            synthetic_invite_delete(SYNTHETIC_DM_CHANNEL, None),
            synthetic_reaction(SYNTHETIC_DM_CHANNEL, None),
        ]
    }

    /// The same logger paths carrying a guild id: these are ordinary guild events.
    fn synthetic_guild_events() -> Vec<serenity::FullEvent> {
        vec![
            synthetic_message(SYNTHETIC_GUILD_CHANNEL, Some(SYNTHETIC_GUILD)),
            synthetic_update(SYNTHETIC_GUILD_CHANNEL, Some(SYNTHETIC_GUILD)),
            synthetic_delete(SYNTHETIC_GUILD_CHANNEL, Some(SYNTHETIC_GUILD)),
            synthetic_bulk_delete(SYNTHETIC_GUILD_CHANNEL, Some(SYNTHETIC_GUILD)),
            synthetic_voice(Some(SYNTHETIC_GUILD)),
            synthetic_invite_create(SYNTHETIC_GUILD_CHANNEL, Some(SYNTHETIC_GUILD)),
            synthetic_invite_delete(SYNTHETIC_GUILD_CHANNEL, Some(SYNTHETIC_GUILD)),
            synthetic_reaction(SYNTHETIC_GUILD_CHANNEL, Some(SYNTHETIC_GUILD)),
        ]
    }

    /// Drives the REAL production routing seam and reports how often the log-write sink ran.
    async fn sink_runs(event: &serenity::FullEvent) -> (usize, bool) {
        let runs = std::sync::atomic::AtomicUsize::new(0);
        let out = guarded_log(event, || async {
            runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })
        .await;
        (
            runs.load(std::sync::atomic::Ordering::SeqCst),
            out.is_some(),
        )
    }

    /// Proves an event with no guild id (DM / group DM) never reaches the guild log channel:
    /// the production seam performs zero log writes for every logger path that can see one.
    /// Fails if any DM path starts writing to the log channel again.
    #[tokio::test]
    async fn dm_events_never_reach_the_guild_log_channel() {
        for ev in synthetic_dm_events() {
            let (runs, ran) = sink_runs(&ev).await;
            assert_eq!(runs, 0, "DM event must not write to the log channel");
            assert!(!ran, "DM event must not run the log sink");
        }
    }

    /// Proves the fix does not silence ordinary guild logging: the same paths carrying a
    /// guild id still run the log-write sink exactly once. Fails if the guard is too broad.
    #[tokio::test]
    async fn guild_events_still_reach_the_guild_log_channel() {
        for ev in synthetic_guild_events() {
            let (runs, ran) = sink_runs(&ev).await;
            assert_eq!(runs, 1, "guild event must still write to the log channel");
            assert!(ran, "guild event must still run the log sink");
        }
    }

    /// Proves the content-bearing DM path (message edit) is skipped, so the DM's before and
    /// after text can never be mirrored into the guild log channel. Fails if the update arm
    /// starts handling DM events again.
    #[tokio::test]
    async fn dm_message_update_never_mirrors_content_into_the_log_channel() {
        let dm_update = synthetic_update(SYNTHETIC_DM_CHANNEL, None);
        let (runs, _) = sink_runs(&dm_update).await;
        assert_eq!(runs, 0);

        // The same edit in a guild is still logged.
        let guild_update = synthetic_update(SYNTHETIC_GUILD_CHANNEL, Some(SYNTHETIC_GUILD));
        let (runs, _) = sink_runs(&guild_update).await;
        assert_eq!(runs, 1);
    }

    /// Proves the DM message-delete path is skipped, so cached DM content can never be
    /// mirrored into the guild log channel. Fails if the delete arm handles DMs again.
    #[tokio::test]
    async fn dm_message_delete_never_mirrors_cached_content_into_the_log_channel() {
        let (runs, _) = sink_runs(&synthetic_delete(SYNTHETIC_DM_CHANNEL, None)).await;
        assert_eq!(runs, 0);
        let (runs, _) = sink_runs(&synthetic_bulk_delete(SYNTHETIC_DM_CHANNEL, None)).await;
        assert_eq!(runs, 0);

        let (runs, _) = sink_runs(&synthetic_delete(
            SYNTHETIC_GUILD_CHANNEL,
            Some(SYNTHETIC_GUILD),
        ))
        .await;
        assert_eq!(runs, 1);
        let (runs, _) = sink_runs(&synthetic_bulk_delete(
            SYNTHETIC_GUILD_CHANNEL,
            Some(SYNTHETIC_GUILD),
        ))
        .await;
        assert_eq!(runs, 1);
    }

    /// Proves a DM message-create event is not cached for later mirroring: the production
    /// seam skips it, so no DM content is retained for a later log write. Fails if the
    /// create path starts handling DM events again.
    #[tokio::test]
    async fn dm_message_create_is_not_cached_for_later_mirroring() {
        let (runs, _) = sink_runs(&synthetic_message(SYNTHETIC_DM_CHANNEL, None)).await;
        assert_eq!(runs, 0);
        let (runs, _) = sink_runs(&synthetic_message(
            SYNTHETIC_GUILD_CHANNEL,
            Some(SYNTHETIC_GUILD),
        ))
        .await;
        assert_eq!(runs, 1);
    }

    // ---------------------------------------------------------------------
    // W1: feature dispatch, guild filter and log exclusions on the real
    // routing seam (`route_event`), with synthetic ids only.
    // ---------------------------------------------------------------------

    const W1_GUILD: u64 = 700_001;
    const W1_OTHER_GUILD: u64 = 700_002;
    const W1_PLAIN: u64 = 710_001;
    const W1_EXCLUDED: u64 = 710_002;
    const W1_IN_EXCLUDED_CATEGORY: u64 = 710_003;
    const W1_EXCLUDED_CATEGORY: u64 = 720_001;

    struct W1Lookup(HashMap<u64, tickets::privacy::Lookup>);

    impl W1Lookup {
        fn new() -> Self {
            use tickets::privacy::Lookup::Guild;
            let mut m = HashMap::new();
            m.insert(W1_PLAIN, Guild { parent: None });
            m.insert(W1_EXCLUDED, Guild { parent: None });
            m.insert(
                W1_IN_EXCLUDED_CATEGORY,
                Guild {
                    parent: Some(W1_EXCLUDED_CATEGORY),
                },
            );
            m.insert(W1_EXCLUDED_CATEGORY, Guild { parent: None });
            W1Lookup(m)
        }
    }

    impl tickets::privacy::ChannelLookup for W1Lookup {
        async fn lookup(&self, channel: serenity::ChannelId) -> tickets::privacy::Lookup {
            self.0
                .get(&channel.get())
                .copied()
                .unwrap_or(tickets::privacy::Lookup::Unknown)
        }
    }

    /// A feature that only records that dispatch reached it.
    struct Trace(Arc<std::sync::Mutex<Vec<&'static str>>>);

    impl features::Feature<(), Data> for Trace {
        fn name(&self) -> &'static str {
            "trace"
        }
        fn enabled(&self) -> bool {
            true
        }
        fn handle<'a>(
            &'a self,
            _ctx: &'a (),
            _event: &'a serenity::FullEvent,
            _data: &'a Data,
            _guild: Option<u64>,
            _core_db: Option<&'a Connection>,
        ) -> jobs::runner::BoxFuture<'a, ()> {
            Box::pin(async move {
                self.0.lock().unwrap().push("dispatch");
            })
        }
    }

    fn w1_settings(guild: features::GuildFilter) -> features::Settings {
        features::Settings {
            guild,
            core_db_path: None,
            reserved_db_paths: vec![],
            staff_alert_channel: None,
            protected_role_count: 0,
            log_excluded_channels: 0,
            log_excluded_categories: 0,
            migration: features::MigrationSnapshot::absent(),
        }
    }

    async fn w1_features(
        guild: features::GuildFilter,
        order: &Arc<std::sync::Mutex<Vec<&'static str>>>,
    ) -> features::Features<(), Data> {
        let settings = w1_settings(guild);
        features::Features::start(
            features::StartRequest {
                features: vec![Box::new(Trace(order.clone()))],
                settings: &settings,
            },
            &features::TokioJobStarter,
        )
        .await
    }

    async fn w1_data() -> Data {
        let settings = w1_settings(features::GuildFilter::Any);
        let no_features = features::Features::<serenity::Context, Data>::start(
            features::StartRequest {
                features: vec![],
                settings: &settings,
            },
            &features::TokioJobStarter,
        )
        .await;
        Data {
            config: Arc::new(Config {
                discord_token: "synthetic-token".to_string(),
                log_channel_id: 700_010,
                age_role_1: 1,
                age_role_2: 2,
                reaction_role_db_path: "reaction-test.sqlite".to_string(),
                staff_role_id: None,
                tickets: None,
                ticket_archive_retention: tickets::retention::RetentionPolicy::Disabled,
                ticket_privacy_lockdown: false,
                core_db_path: None,
                guild_id: None,
                staff_alert_channel_id: None,
                log_excluded_channel_ids: vec![],
                log_excluded_category_ids: vec![],
                protected_role_ids: vec![],
                invalid_core_keys: vec![],
            }),
            message_cache: Arc::new(RwLock::new(HashMap::new())),
            rr_db: Arc::new(Connection::open_in_memory().await.unwrap()),
            tickets: None,
            features: Arc::new(no_features),
            log_exclusion: features::LogExclusion::Off,
            wired: WiredFeatures::default(),
        }
    }

    fn w1_scope() -> features::LogExclusion {
        features::LogExclusion::Scope(privacy_scope::Scope::new(
            vec![W1_EXCLUDED],
            vec![W1_EXCLUDED_CATEGORY],
            vec![],
        ))
    }

    /// Routes `event` through the real `route_event`; the sink is the real cache
    /// insert for a message-create event, and records its order.
    async fn w1_route(
        features: &features::Features<(), Data>,
        data: &Data,
        exclusion: &features::LogExclusion,
        lockdown: bool,
        event: &serenity::FullEvent,
        order: &Arc<std::sync::Mutex<Vec<&'static str>>>,
    ) {
        let lookup = W1Lookup::new();
        route_event(
            Route {
                features,
                ctx: &(),
                data,
                event,
                lookup: &lookup,
                exclusion,
                ticket_lockdown: lockdown,
                ticket_settings: None,
                ticket_repo: None,
            },
            || async {
                order.lock().unwrap().push("sink");
                if let serenity::FullEvent::Message { new_message } = event {
                    insert_cache(
                        data,
                        new_message.id,
                        cached_message_from_message(new_message),
                    )
                    .await;
                }
                Ok(())
            },
        )
        .await
        .unwrap();
    }

    fn w1_events(ch: u64) -> Vec<serenity::FullEvent> {
        vec![
            synthetic_message(ch, Some(W1_GUILD)),
            synthetic_update(ch, Some(W1_GUILD)),
            synthetic_delete(ch, Some(W1_GUILD)),
            synthetic_bulk_delete(ch, Some(W1_GUILD)),
        ]
    }

    #[tokio::test]
    async fn with_everything_off_a_message_is_cached_and_logged_as_before() {
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let none = features::Features::<(), Data>::start(
            features::StartRequest {
                features: vec![],
                settings: &w1_settings(features::GuildFilter::Any),
            },
            &features::TokioJobStarter,
        )
        .await;
        let data = w1_data().await;
        for event in w1_events(W1_PLAIN) {
            w1_route(
                &none,
                &data,
                &features::LogExclusion::Off,
                false,
                &event,
                &order,
            )
            .await;
        }
        assert_eq!(
            *order.lock().unwrap(),
            vec!["sink"; 4],
            "every event reaches the logger"
        );
        assert_eq!(
            data.message_cache.read().await.len(),
            1,
            "the message was cached"
        );
    }

    #[tokio::test]
    async fn dispatch_runs_before_the_guard_and_before_the_logger() {
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let f = w1_features(features::GuildFilter::Any, &order).await;
        let data = w1_data().await;
        let event = synthetic_message(W1_PLAIN, Some(W1_GUILD));
        w1_route(
            &f,
            &data,
            &features::LogExclusion::Off,
            false,
            &event,
            &order,
        )
        .await;
        assert_eq!(*order.lock().unwrap(), vec!["dispatch", "sink"]);
    }

    #[tokio::test]
    async fn dispatch_still_runs_when_the_guard_skips_and_never_touches_the_message_cache() {
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let f = w1_features(features::GuildFilter::Any, &order).await;
        let data = w1_data().await;
        // Ticket lockdown without settings: the real guard skips message events.
        let event = synthetic_message(W1_PLAIN, Some(W1_GUILD));
        w1_route(
            &f,
            &data,
            &features::LogExclusion::Off,
            true,
            &event,
            &order,
        )
        .await;
        assert_eq!(
            *order.lock().unwrap(),
            vec!["dispatch"],
            "dispatch ran, the logger did not"
        );
        assert!(
            data.message_cache.read().await.is_empty(),
            "nothing was cached"
        );
    }

    #[tokio::test]
    async fn excluded_channels_and_categories_are_never_cached_or_logged() {
        let data = w1_data().await;
        let none = w1_features(
            features::GuildFilter::Any,
            &Arc::new(std::sync::Mutex::new(Vec::new())),
        )
        .await;
        for ch in [W1_EXCLUDED, W1_IN_EXCLUDED_CATEGORY] {
            let order = Arc::new(std::sync::Mutex::new(Vec::new()));
            for event in w1_events(ch) {
                w1_route(&none, &data, &w1_scope(), false, &event, &order).await;
            }
            assert!(
                !order.lock().unwrap().contains(&"sink"),
                "channel {ch}: no create, edit, delete or bulk delete may reach the logger"
            );
            assert!(
                data.message_cache.read().await.is_empty(),
                "channel {ch}: nothing cached"
            );
        }
        // The same events in a channel that is not excluded are unchanged.
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        for event in w1_events(W1_PLAIN) {
            w1_route(&none, &data, &w1_scope(), false, &event, &order).await;
        }
        let sinks = order
            .lock()
            .unwrap()
            .iter()
            .filter(|s| **s == "sink")
            .count();
        assert_eq!(sinks, 4);
        assert_eq!(data.message_cache.read().await.len(), 1);
    }

    #[tokio::test]
    async fn an_excluded_channel_still_reaches_feature_dispatch() {
        // Exclusions are a logging rule: they must not blind the features.
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let f = w1_features(features::GuildFilter::Any, &order).await;
        let data = w1_data().await;
        let event = synthetic_message(W1_EXCLUDED, Some(W1_GUILD));
        w1_route(&f, &data, &w1_scope(), false, &event, &order).await;
        assert_eq!(*order.lock().unwrap(), vec!["dispatch"]);
    }

    #[tokio::test]
    async fn the_stricter_of_the_ticket_guard_and_the_exclusion_wins() {
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let none = w1_features(
            features::GuildFilter::Any,
            &Arc::new(std::sync::Mutex::new(Vec::new())),
        )
        .await;
        let data = w1_data().await;
        let event = synthetic_message(W1_PLAIN, Some(W1_GUILD));
        // Ticket guard skips (lockdown, no settings), exclusion allows: skipped.
        w1_route(&none, &data, &w1_scope(), true, &event, &order).await;
        assert!(order.lock().unwrap().is_empty());
        // Ticket guard allows, exclusion skips: skipped.
        let excluded = synthetic_message(W1_EXCLUDED, Some(W1_GUILD));
        w1_route(&none, &data, &w1_scope(), false, &excluded, &order).await;
        assert!(order.lock().unwrap().is_empty());
        // An unreadable exclusion list blocks messages but not other events.
        w1_route(
            &none,
            &data,
            &features::LogExclusion::BlockMessages,
            false,
            &event,
            &order,
        )
        .await;
        assert!(order.lock().unwrap().is_empty());
        let voice = synthetic_voice(Some(W1_GUILD));
        w1_route(
            &none,
            &data,
            &features::LogExclusion::BlockMessages,
            false,
            &voice,
            &order,
        )
        .await;
        assert_eq!(*order.lock().unwrap(), vec!["sink"]);
    }

    #[tokio::test]
    async fn an_event_from_another_guild_is_ignored_by_dispatch_but_still_logged() {
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let f = w1_features(features::GuildFilter::Only(W1_GUILD), &order).await;
        let data = w1_data().await;
        let foreign = synthetic_message(W1_PLAIN, Some(W1_OTHER_GUILD));
        w1_route(
            &f,
            &data,
            &features::LogExclusion::Off,
            false,
            &foreign,
            &order,
        )
        .await;
        assert_eq!(
            *order.lock().unwrap(),
            vec!["sink"],
            "GUILD_ID filters features, not the logger"
        );
        order.lock().unwrap().clear();
        let own = synthetic_message(W1_PLAIN, Some(W1_GUILD));
        w1_route(&f, &data, &features::LogExclusion::Off, false, &own, &order).await;
        assert_eq!(*order.lock().unwrap(), vec!["dispatch", "sink"]);
    }

    // ---------------------------------------------------------------------
    // W1B: the two glue lines (`build_data` carries the configured exclusion,
    // `event_route` hands it to `route_event`) on the real code path.
    // ---------------------------------------------------------------------

    fn w1b_config(channels: Vec<u64>, categories: Vec<u64>, invalid: Vec<&'static str>) -> Config {
        Config {
            discord_token: "synthetic-token".to_string(),
            log_channel_id: 700_010,
            age_role_1: 1,
            age_role_2: 2,
            reaction_role_db_path: "reaction-test.sqlite".to_string(),
            staff_role_id: None,
            tickets: None,
            ticket_archive_retention: tickets::retention::RetentionPolicy::Disabled,
            ticket_privacy_lockdown: false,
            core_db_path: None,
            guild_id: None,
            staff_alert_channel_id: None,
            log_excluded_channel_ids: channels,
            log_excluded_category_ids: categories,
            protected_role_ids: vec![],
            invalid_core_keys: invalid,
        }
    }

    /// `Data` built by the production `build_data` from a config, with offline parts.
    async fn w1b_data(config: Config) -> Data {
        let settings = w1_settings(features::GuildFilter::Any);
        let features = features::Features::<serenity::Context, Data>::start(
            features::StartRequest {
                features: vec![],
                settings: &settings,
            },
            &features::TokioJobStarter,
        )
        .await;
        build_data(
            Arc::new(config),
            DataParts {
                rr_db: Arc::new(Connection::open_in_memory().await.unwrap()),
                tickets: None,
                features: Arc::new(features),
                wiring: AppWiring {
                    flash_log_excluded: vec![],
                    wired: WiredFeatures::default(),
                },
            },
        )
    }

    /// Routes `event` through the production `event_route` and the real
    /// `route_event`; returns how many times the sink (cache insert + log) ran.
    async fn w1b_route(data: &Data, event: &serenity::FullEvent) -> usize {
        let none = features::Features::<(), Data>::start(
            features::StartRequest {
                features: vec![],
                settings: &w1_settings(features::GuildFilter::Any),
            },
            &features::TokioJobStarter,
        )
        .await;
        let lookup = W1Lookup::new();
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = runs.clone();
        route_event(event_route(&none, &(), data, event, &lookup), || async {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let serenity::FullEvent::Message { new_message } = event {
                insert_cache(
                    data,
                    new_message.id,
                    cached_message_from_message(new_message),
                )
                .await;
            }
            Ok(())
        })
        .await
        .unwrap();
        runs.load(std::sync::atomic::Ordering::SeqCst)
    }

    async fn w1b_gate(data: &Data, ch: u64) -> features::Gate {
        let event = synthetic_message(ch, Some(W1_GUILD));
        features::message_gate(&data.log_exclusion, &event, &W1Lookup::new()).await
    }

    /// `Data` built by the production `build_data` with the W2 parts chosen by the caller.
    async fn w2_data(config: Config, flash: Vec<u64>, owned: bool) -> Data {
        let settings = w1_settings(features::GuildFilter::Any);
        let features = features::Features::<serenity::Context, Data>::start(
            features::StartRequest {
                features: vec![],
                settings: &settings,
            },
            &features::TokioJobStarter,
        )
        .await;
        build_data(
            Arc::new(config),
            DataParts {
                rr_db: Arc::new(Connection::open_in_memory().await.unwrap()),
                tickets: None,
                features: Arc::new(features),
                wiring: AppWiring {
                    flash_log_excluded: flash,
                    wired: WiredFeatures {
                        reaction_roles_owned: owned,
                        ..Default::default()
                    },
                },
            },
        )
    }

    fn command_names(commands: &[poise::Command<Data, Error>]) -> Vec<String> {
        commands.iter().map(|c| c.name.to_string()).collect()
    }

    // ---- CMD-GUILD: every registered slash command and subcommand is guild-only ----
    //
    // Private single-guild bot (owner decision Q4): no command may work in a DM. The check
    // below walks the command tree the bot really registers (`framework_commands`, which
    // `setup` hands to the framework), so a command added later is covered without editing
    // a list.

    /// Paths ("bump reset") of every command or subcommand in `commands` that is not guild-only.
    fn commands_missing_guild_only(commands: &[poise::Command<Data, Error>]) -> Vec<String> {
        fn walk(commands: &[poise::Command<Data, Error>], prefix: &str, out: &mut Vec<String>) {
            for command in commands {
                let path = format!("{prefix}{}", command.name);
                if !command.guild_only {
                    out.push(path.clone());
                }
                walk(&command.subcommands, &format!("{path} "), out);
            }
        }
        let mut missing = Vec::new();
        walk(commands, "", &mut missing);
        missing
    }

    /// Fails with the offending paths when any command or subcommand is not guild-only.
    fn assert_all_guild_only(commands: &[poise::Command<Data, Error>]) {
        let missing = commands_missing_guild_only(commands);
        assert!(
            missing.is_empty(),
            "slash commands missing guild_only (they would work in DMs): {missing:?}"
        );
    }

    /// The command list as production builds it with every optional command planned and the
    /// ticket commands enabled: the largest list the bot can register.
    fn every_registered_command() -> Vec<poise::Command<Data, Error>> {
        let mut pairs: Vec<(&str, &str)> = Vec::new();
        pairs.extend(W2_SAFEWORD);
        pairs.extend(W3B_EMBED);
        pairs.extend([
            ("BUMP_MODE", "live"),
            ("BUMP_CHANNEL_ID", "910102"),
            ("BUMP_ROLE_ID", "910103"),
            ("BUMP_BOT_ID", "910104"),
        ]);
        framework_commands(true, &w2_plan(&pairs))
    }

    /// Every command path (parents and subcommands) in registration order.
    fn command_paths(commands: &[poise::Command<Data, Error>], prefix: &str) -> Vec<String> {
        let mut paths = Vec::new();
        for command in commands {
            let path = format!("{prefix}{}", command.name);
            paths.push(path.clone());
            paths.extend(command_paths(&command.subcommands, &format!("{path} ")));
        }
        paths
    }

    #[test]
    fn every_registered_slash_command_and_subcommand_is_guild_only() {
        let commands = every_registered_command();
        // The walk must really cover the optional commands and the nested ones, or a pass
        // would prove nothing.
        let mut top = command_names(&configured_commands(true));
        top.extend(["safeword", "embed", "bump"].map(String::from));
        assert_eq!(command_names(&commands), top);
        let paths = command_paths(&commands, "");
        for nested in [
            "reactionrole add",
            "bump reset",
            "safeword strike",
            "embed sync",
        ] {
            assert!(paths.iter().any(|p| p == nested), "{nested} not walked");
        }
        assert_all_guild_only(&commands);
        // Smaller registered lists are subsets of the one above, but check them as built too.
        for tickets in [false, true] {
            assert_all_guild_only(&framework_commands(tickets, &w2_plan(&[])));
        }
    }

    #[test]
    fn the_guild_only_check_reports_a_command_or_subcommand_that_lacks_it() {
        // Synthetic regressions built from the real commands: a top-level command and a
        // nested one each lose `guild_only`.
        let mut commands = every_registered_command();
        assert!(commands_missing_guild_only(&commands).is_empty());
        commands[0].guild_only = false;
        let bump = commands.iter_mut().find(|c| c.name == "bump").unwrap();
        bump.subcommands[1].guild_only = false;
        assert_eq!(
            commands_missing_guild_only(&commands),
            ["age-verified", "bump reset"]
        );
    }

    #[test]
    #[should_panic(expected = "slash commands missing guild_only")]
    fn the_guild_only_assertion_fails_on_a_synthetic_dm_capable_command() {
        let mut commands = every_registered_command();
        commands
            .iter_mut()
            .find(|c| c.name == "safeword")
            .unwrap()
            .subcommands[0]
            .guild_only = false;
        assert_all_guild_only(&commands);
    }

    #[test]
    fn with_every_feature_off_the_command_list_is_identical_to_today() {
        for tickets in [false, true] {
            let before = command_names(&configured_commands(tickets));
            let after = command_names(&with_optional_commands(configured_commands(tickets), false));
            assert_eq!(before, after, "tickets={tickets}");
        }
    }

    #[test]
    fn safeword_on_adds_exactly_the_safeword_command_with_its_three_subcommands() {
        for tickets in [false, true] {
            let mut expected = command_names(&configured_commands(tickets));
            expected.push("safeword".to_string());
            let commands = with_optional_commands(configured_commands(tickets), true);
            assert_eq!(command_names(&commands), expected, "tickets={tickets}");
            let safeword = commands.last().unwrap();
            assert_eq!(
                command_names(&safeword.subcommands),
                vec!["status", "strike", "clear"]
            );
            assert!(safeword.guild_only, "the command works only inside a guild");
            assert!(safeword.slash_action.is_some());
        }
    }

    #[tokio::test]
    async fn the_legacy_reaction_arms_stand_down_exactly_when_the_new_feature_owns_the_events() {
        let config = || w1b_config(vec![], vec![], vec![]);
        let off = w2_data(config(), vec![], false).await;
        assert!(
            legacy_reaction_roles_active(&off),
            "off: the old arms act as before"
        );
        let on = w2_data(config(), vec![], true).await;
        assert!(
            !legacy_reaction_roles_active(&on),
            "on: the new path owns them"
        );
    }

    // ---- the production wiring functions `main` and `setup` call ------------------
    const W2_GUILD: u64 = 770_900;
    const W2_FLASH: u64 = 770_001;

    fn w2_plan(pairs: &[(&str, &str)]) -> features::FeaturePlan {
        let mut config = w1b_config(vec![], vec![], vec![]);
        config.guild_id = Some(W2_GUILD);
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        features::plan_features(
            &|key| owned.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()),
            &config,
        )
    }

    fn w2_runtime(plan: &features::FeaturePlan) -> Option<Arc<safeword::discord::SafewordRuntime>> {
        features::safeword_runtime(
            plan,
            features::SafewordParts {
                http: Arc::new(serenity::Http::new("synthetic-token")),
                cache: Arc::new(serenity::Cache::new()),
                bot_user_id: 770_002,
                store: safeword::discord::StoreSpec {
                    path: None,
                    reserved: vec![],
                },
                protected_role_ids: vec![],
            },
        )
    }

    const W2_SAFEWORD: [(&str, &str); 6] = [
        ("SAFEWORD_MODE", "live"),
        ("SAFEWORD_ROLE_ID", "770201"),
        ("SAFEWORD_CHANNEL_ID", "770202"),
        ("SAFEWORD_MESSAGE_ID", "770203"),
        ("SAFEWORD_EMOJI_ID", "770204"),
        ("SAFEWORD_RESTRICTED_ROLE_IDS", "770205"),
    ];

    /// `Data` built by the production `build_data` from the production `app_wiring`.
    async fn w2_wired_data(plan: &features::FeaturePlan, running: &'static [&'static str]) -> Data {
        let settings = w1_settings(features::GuildFilter::Any);
        let features = features::Features::<serenity::Context, Data>::start(
            features::StartRequest {
                features: vec![],
                settings: &settings,
            },
            &features::TokioJobStarter,
        )
        .await;
        build_data(
            Arc::new(w1b_config(vec![], vec![], vec![])),
            DataParts {
                rr_db: Arc::new(Connection::open_in_memory().await.unwrap()),
                tickets: None,
                features: Arc::new(features),
                wiring: app_wiring(
                    plan,
                    &|name| running.contains(&name),
                    w2_runtime(plan),
                    None,
                    None,
                    None,
                ),
            },
        )
    }

    #[test]
    fn framework_commands_from_an_empty_environment_are_todays_list() {
        let plan = w2_plan(&[]);
        for tickets in [false, true] {
            assert_eq!(
                command_names(&framework_commands(tickets, &plan)),
                command_names(&configured_commands(tickets)),
                "tickets={tickets}"
            );
        }
        // Another feature on does not add the /safeword command either.
        let flash = w2_plan(&[("FLASH_MODE", "live"), ("FLASH_CHANNEL_IDS", "770001")]);
        assert!(!command_names(&framework_commands(false, &flash))
            .iter()
            .any(|name| name == "safeword"));
    }

    #[test]
    fn framework_commands_list_safeword_only_when_the_plan_has_it() {
        let plan = w2_plan(&W2_SAFEWORD);
        let mut expected = command_names(&configured_commands(false));
        expected.push("safeword".to_string());
        assert_eq!(command_names(&framework_commands(false, &plan)), expected);
        // A safeword that was requested but refused (a key is missing) is not listed.
        let refused = w2_plan(&[("SAFEWORD_MODE", "live")]);
        assert_eq!(
            command_names(&framework_commands(false, &refused)),
            command_names(&configured_commands(false))
        );
    }

    const W3B_EMBED: [(&str, &str); 2] = [
        ("EMBED_MODE", "live"),
        ("EMBED_TEMPLATE_DIR", "synthetic-templates"),
    ];

    #[tokio::test]
    async fn bump_commands_are_planned_but_unavailable_without_a_running_handle() {
        let plan = w2_plan(&[
            ("BUMP_MODE", "live"),
            ("BUMP_CHANNEL_ID", "910102"),
            ("BUMP_ROLE_ID", "910103"),
            ("BUMP_BOT_ID", "910104"),
        ]);
        for tickets in [false, true] {
            let mut names = command_names(&configured_commands(tickets));
            let refused = w2_plan(&[("BUMP_MODE", "live")]);
            assert_eq!(command_names(&framework_commands(tickets, &refused)), names);
            names.push("bump".into());
            let commands = framework_commands(tickets, &plan);
            assert_eq!(command_names(&commands), names);
            let bump = commands.last().unwrap();
            assert_eq!(command_names(&bump.subcommands), ["status", "reset"]);
            assert!(bump.guild_only && bump.slash_action.is_some());
        }
        let runtime = bump::discord::build(
            &plan,
            safeword::discord::StoreSpec {
                path: None,
                reserved: Vec::new(),
            },
            Arc::new(serenity::Http::new("synthetic-token")),
        )
        .unwrap();
        assert!(app_wiring(
            &plan,
            &|name| name == "bump",
            None,
            None,
            Some(runtime.clone()),
            None,
        )
        .wired
        .bump
        .is_some());
        let wired = app_wiring(&plan, &|_| false, None, None, Some(runtime), None).wired;
        for call in [bump::discord::Call::Status, bump::discord::Call::Reset] {
            assert_eq!(
                bump::discord::reply(wired.bump.as_ref(), plan.home_guild, &[], call).await,
                "bump_unavailable"
            );
        }
    }

    #[test]
    fn with_embeds_off_the_command_list_is_byte_identical_to_today() {
        for tickets in [false, true] {
            let today = command_names(&configured_commands(tickets));
            let kept = with_embed_command(configured_commands(tickets), false);
            assert_eq!(command_names(&kept), today, "tickets={tickets}");
            assert_eq!(
                command_names(&framework_commands(tickets, &w2_plan(&[]))),
                today,
                "tickets={tickets}"
            );
            // Embeds requested but refused (no template directory): not listed either.
            let refused = w2_plan(&[("EMBED_MODE", "live")]);
            assert_eq!(command_names(&framework_commands(tickets, &refused)), today);
            // The key names only matter with the mode on.
            let off = w2_plan(&[("EMBED_MODE", "off"), ("EMBED_TEMPLATE_DIR", "x")]);
            assert_eq!(command_names(&framework_commands(tickets, &off)), today);
        }
    }

    #[test]
    fn embeds_on_adds_exactly_the_embed_command_with_post_sync_and_list() {
        for mode in ["live", "shadow"] {
            for tickets in [false, true] {
                let plan = w2_plan(&[("EMBED_MODE", mode), W3B_EMBED[1]]);
                assert!(plan.embeds.is_some(), "{mode}");
                let mut expected = command_names(&configured_commands(tickets));
                expected.push("embed".to_string());
                let commands = framework_commands(tickets, &plan);
                assert_eq!(
                    command_names(&commands),
                    expected,
                    "{mode} tickets={tickets}"
                );
                let embed = commands.last().unwrap();
                assert_eq!(
                    command_names(&embed.subcommands),
                    vec!["post", "sync", "list"]
                );
                assert!(embed.guild_only && embed.slash_action.is_some());
                let params = |name: &str| -> Vec<String> {
                    let sub = embed.subcommands.iter().find(|c| c.name == name).unwrap();
                    sub.parameters.iter().map(|p| p.name.to_string()).collect()
                };
                assert_eq!(params("post"), vec!["key", "channel", "recreate"]);
                assert_eq!(params("sync"), vec!["key", "recreate"]);
                assert!(params("list").is_empty());
            }
        }
    }

    #[test]
    fn embeds_and_safeword_together_add_both_commands_and_nothing_else() {
        let mut pairs = W2_SAFEWORD.to_vec();
        pairs.extend(W3B_EMBED);
        let plan = w2_plan(&pairs);
        let mut expected = command_names(&configured_commands(false));
        expected.extend(["safeword".to_string(), "embed".to_string()]);
        assert_eq!(command_names(&framework_commands(false, &plan)), expected);
    }

    #[test]
    fn the_embed_runtime_is_kept_only_while_the_feature_is_planned_and_running() {
        let plan = w2_plan(&W3B_EMBED);
        let runtime = || {
            embeds::discord::embed_runtime(&plan, Arc::new(serenity::Http::new("synthetic-token")))
        };
        assert!(runtime().is_some());
        let running = app_wiring(&plan, &|name| name == "embeds", None, runtime(), None, None);
        assert!(running.wired.embeds.is_some());
        let dropped = app_wiring(&plan, &|_| false, None, runtime(), None, None);
        assert!(dropped.wired.embeds.is_none(), "planned but not running");
        let off = w2_plan(&[]);
        let never = app_wiring(&off, &|_| true, None, runtime(), None, None);
        assert!(never.wired.embeds.is_none(), "running but never planned");
        // Nothing else changes.
        assert!(!running.wired.reaction_roles_owned && running.wired.safeword.is_none());
        assert!(running.flash_log_excluded.is_empty());
    }

    #[test]
    fn framework_commands_and_wiring_are_unchanged_by_welcome() {
        let welcome = w2_plan(&[
            ("WELCOME_MODE", "live"),
            ("WELCOME_CHANNEL_ID", "770301"),
            ("WELCOME_TEMPLATE_PATH", "welcome"),
        ]);
        assert!(welcome.welcome.is_some(), "the plan has welcome");
        for tickets in [false, true] {
            assert_eq!(
                command_names(&framework_commands(tickets, &welcome)),
                command_names(&configured_commands(tickets)),
                "welcome adds no command (tickets={tickets})"
            );
        }
        let wiring = app_wiring(&welcome, &|_| true, None, None, None, None);
        assert!(wiring.flash_log_excluded.is_empty());
        assert!(!wiring.wired.reaction_roles_owned);
        assert!(wiring.wired.safeword.is_none());
    }

    #[test]
    fn app_wiring_from_an_empty_plan_is_all_off_even_if_every_feature_name_reports_running() {
        let plan = w2_plan(&[]);
        let wiring = app_wiring(&plan, &|_| true, None, None, None, None);
        assert!(wiring.flash_log_excluded.is_empty());
        assert!(!wiring.wired.reaction_roles_owned);
        assert!(wiring.wired.safeword.is_none());
    }

    #[tokio::test]
    async fn the_legacy_arms_stand_down_only_for_a_reaction_feature_that_planned_and_started() {
        let plan = w2_plan(&[("REACTION_ROLES_MODE", "live")]);
        let started = w2_wired_data(&plan, &["reaction_roles"]).await;
        assert!(
            !legacy_reaction_roles_active(&started),
            "owned by the new path"
        );
        let dropped = w2_wired_data(&plan, &[]).await;
        assert!(
            legacy_reaction_roles_active(&dropped),
            "planned but dropped at start-up: the old arms keep working"
        );
        let off = w2_wired_data(&w2_plan(&[]), &["reaction_roles"]).await;
        assert!(
            legacy_reaction_roles_active(&off),
            "mode off: the old arms act"
        );
    }

    #[tokio::test]
    async fn the_safeword_runtime_is_kept_only_while_the_feature_runs() {
        let plan = w2_plan(&W2_SAFEWORD);
        assert!(w2_wired_data(&plan, &["safeword"])
            .await
            .wired
            .safeword
            .is_some());
        assert!(w2_wired_data(&plan, &[]).await.wired.safeword.is_none());
    }

    #[tokio::test]
    async fn flash_channels_are_excluded_from_the_logger_exactly_when_flash_is_planned() {
        let flash = w2_plan(&[("FLASH_MODE", "live"), ("FLASH_CHANNEL_IDS", "770001")]);
        let on = w2_wired_data(&flash, &["flash"]).await;
        assert_eq!(
            w1b_gate(&on, W2_FLASH).await,
            features::Gate::Skip(features::GateReason::Excluded)
        );
        assert_eq!(w1b_gate(&on, W1_PLAIN).await, features::Gate::Allow);
        let off = w2_wired_data(&w2_plan(&[]), &["flash"]).await;
        assert!(matches!(off.log_exclusion, features::LogExclusion::Off));
        assert_eq!(w1b_gate(&off, W2_FLASH).await, features::Gate::Allow);
    }

    #[tokio::test]
    async fn built_data_excludes_flash_channels_only_when_they_are_passed_in() {
        const FLASH: u64 = 770_001;
        let off = w2_data(w1b_config(vec![], vec![], vec![]), vec![], false).await;
        assert!(matches!(off.log_exclusion, features::LogExclusion::Off));
        assert_eq!(w1b_gate(&off, FLASH).await, features::Gate::Allow);
        let on = w2_data(w1b_config(vec![], vec![], vec![]), vec![FLASH], false).await;
        assert_eq!(
            w1b_gate(&on, FLASH).await,
            features::Gate::Skip(features::GateReason::Excluded)
        );
        assert_eq!(w1b_gate(&on, W1_PLAIN).await, features::Gate::Allow);
    }

    #[tokio::test]
    async fn built_data_with_the_default_parts_keeps_the_configured_exclusion() {
        let config = w1b_config(vec![W1_EXCLUDED], vec![], vec![]);
        let data = w2_data(config, vec![], false).await;
        assert_eq!(
            w1b_gate(&data, W1_EXCLUDED).await,
            features::Gate::Skip(features::GateReason::Excluded)
        );
    }

    #[tokio::test]
    async fn built_data_carries_an_enabled_exclusion_that_blocks_the_excluded_channel() {
        let data = w1b_data(w1b_config(
            vec![W1_EXCLUDED],
            vec![W1_EXCLUDED_CATEGORY],
            vec![],
        ))
        .await;
        let skip = features::Gate::Skip(features::GateReason::Excluded);
        assert_eq!(w1b_gate(&data, W1_EXCLUDED).await, skip, "excluded channel");
        assert_eq!(
            w1b_gate(&data, W1_IN_EXCLUDED_CATEGORY).await,
            skip,
            "channel under an excluded category"
        );
        assert_eq!(
            w1b_gate(&data, 999_999).await,
            skip,
            "an unresolvable channel is skipped while exclusions are configured"
        );
        assert_eq!(w1b_gate(&data, W1_PLAIN).await, features::Gate::Allow);
    }

    #[tokio::test]
    async fn built_data_keeps_the_off_and_unusable_list_modes() {
        // Nothing configured: a plain channel and an unresolvable one are both allowed.
        let off = w1b_data(w1b_config(vec![], vec![], vec![])).await;
        for ch in [W1_PLAIN, 999_999] {
            assert_eq!(w1b_gate(&off, ch).await, features::Gate::Allow);
        }
        // An unusable list in either key: guild messages are blocked.
        for key in [
            config::LOG_EXCLUDED_CHANNEL_IDS_KEY,
            config::LOG_EXCLUDED_CATEGORY_IDS_KEY,
        ] {
            let blocked = w1b_data(w1b_config(vec![], vec![], vec![key])).await;
            assert_eq!(
                w1b_gate(&blocked, W1_PLAIN).await,
                features::Gate::Skip(features::GateReason::ConfigInvalid),
                "{key}"
            );
        }
    }

    #[tokio::test]
    async fn an_excluded_message_routed_with_built_data_is_not_cached_or_logged() {
        let data = w1b_data(w1b_config(
            vec![W1_EXCLUDED],
            vec![W1_EXCLUDED_CATEGORY],
            vec![],
        ))
        .await;
        for ch in [W1_EXCLUDED, W1_IN_EXCLUDED_CATEGORY] {
            for event in w1_events(ch) {
                assert_eq!(
                    w1b_route(&data, &event).await,
                    0,
                    "channel {ch}: logger ran"
                );
            }
            assert!(
                data.message_cache.read().await.is_empty(),
                "channel {ch}: nothing cached"
            );
        }
        // Control: the same four events in a plain channel reach the logger.
        for event in w1_events(W1_PLAIN) {
            assert_eq!(w1b_route(&data, &event).await, 1);
        }
        assert_eq!(data.message_cache.read().await.len(), 1);
    }

    #[tokio::test]
    async fn an_unusable_list_routed_with_built_data_blocks_guild_messages() {
        let data = w1b_data(w1b_config(
            vec![],
            vec![],
            vec![config::LOG_EXCLUDED_CHANNEL_IDS_KEY],
        ))
        .await;
        let event = synthetic_message(W1_PLAIN, Some(W1_GUILD));
        assert_eq!(w1b_route(&data, &event).await, 0);
        assert!(data.message_cache.read().await.is_empty());
        // Not a message event: still logged.
        assert_eq!(w1b_route(&data, &synthetic_voice(Some(W1_GUILD))).await, 1);
    }

    /// The guild log footer that staff read carries the current project name and
    /// no longer carries the retired one.
    ///
    /// The footer is rendered into the embed that the log channel actually shows,
    /// so this test reads the text a moderator would see, not a copy of it.
    #[test]
    fn the_log_footer_carries_the_current_brand() {
        let embed = CreateEmbed::new().footer(build_log_footer());
        let json = serde_json::to_value(&embed).expect("the log embed must serialise");
        let footer = json["footer"]["text"]
            .as_str()
            .expect("the log embed must carry a footer text");
        assert_eq!(footer, "DISCORD // MODERATION HUB • Logger");
        assert!(
            !embeds::template::footer_uses_retired_brand(footer),
            "the log footer still names the retired project: {footer:?}"
        );
    }

    // ---------------------------------------------------------------------
    // W8-LG-B: the logger routing shadow observer on the real routing seam.
    //
    // The observer is driven through the real `route_event` and the real
    // `with_audit_scope`, with a recording legacy sink. The observer counts
    // decisions and sends nothing: the sink sequence with the observer and
    // without it must be identical.
    //
    // The tests below drive the PRODUCTION seam (`log_event_guarded`), not a
    // copy of it: the observer call and its position behind the guards are
    // the production ones, so removing the call or moving it in front of a
    // guard breaks a test here.
    // ---------------------------------------------------------------------

    /// The synthetic home guild of the observer tests.
    const LGB_GUILD: u64 = 792_001;
    /// A plain guild channel.
    const LGB_PLAIN: u64 = 792_010;
    /// A channel the logger excludes.
    const LGB_EXCLUDED: u64 = 792_011;
    /// The observer's destination channel.
    const LGB_DESTINATION: u64 = 792_900;

    /// The observer of the tests: a shadow over the synthetic home guild.
    fn lgb_observer() -> Arc<features::LogRoutingObserver> {
        let settings = crate::log_routing::policy::RouteSettings::from_lookup(|key| match key {
            crate::log_routing::policy::KEY_MODE => Some("shadow".to_string()),
            crate::log_routing::policy::KEY_DEFAULT_CHANNEL_ID => Some(LGB_DESTINATION.to_string()),
            _ => None,
        })
        .expect("valid settings");
        Arc::new(features::LogRoutingObserver::new(settings, LGB_GUILD))
    }

    /// The legacy sink: it records the order of what reached it.
    type LgbSink = Arc<std::sync::Mutex<Vec<&'static str>>>;

    /// A cache that knows the home guild and its channels.
    ///
    /// The observer reads the channel out of the cache: a channel the cache
    /// does not know is a private channel, and the policy fails closed on it.
    fn lgb_cache() -> serenity::Cache {
        let cache = serenity::Cache::new();
        // The synthetic guild and the synthetic channels are built from JSON:
        // `Guild`, `GuildCreateEvent` and `ChannelCreateEvent` are
        // non-exhaustive, so they cannot be built with a struct expression.
        let mut guild = serde_json::to_value(serenity::Guild::default())
            .expect("the default guild must serialise");
        guild["id"] = serde_json::json!(LGB_GUILD.to_string());
        guild["name"] = serde_json::json!("SYNTHETIC HOME GUILD");
        let event: serenity::model::event::GuildCreateEvent =
            serde_json::from_value(guild).expect("the synthetic guild must deserialise");
        let mut event = event;
        cache.update(&mut event);
        for id in [LGB_PLAIN, LGB_EXCLUDED] {
            let channel = serde_json::json!({
                "id": id.to_string(),
                "guild_id": LGB_GUILD.to_string(),
                "name": "synthetic-channel",
                "type": 0,
                "position": 0,
                "nsfw": false
            });
            let mut created: serenity::model::event::ChannelCreateEvent =
                serde_json::from_value(channel).expect("the synthetic channel must deserialise");
            cache.update(&mut created);
        }
        cache
    }

    /// Routes `event` through the real `route_event` and the real
    /// `log_event_guarded`, and returns the recorded sink sequence.
    ///
    /// The sink of `route_event` is the PRODUCTION logger body: the real
    /// `log_event_guarded` with the real observer. The ticket privacy guard
    /// and the log exclusion gate therefore run in front of the observer,
    /// exactly as they run in front of the legacy logger.
    async fn lgb_route(
        data: &Data,
        exclusion: &features::LogExclusion,
        lockdown: bool,
        event: &serenity::FullEvent,
        sink: &LgbSink,
        cache: &serenity::Cache,
    ) {
        let none = features::Features::<(), Data>::start(
            features::StartRequest {
                features: vec![],
                settings: &w1_settings(features::GuildFilter::Any),
            },
            &features::TokioJobStarter,
        )
        .await;
        let lookup = W1Lookup::new();
        route_event(
            Route {
                features: &none,
                ctx: &(),
                data,
                event,
                lookup: &lookup,
                exclusion,
                ticket_lockdown: lockdown,
                ticket_settings: None,
                ticket_repo: None,
            },
            || async {
                // The production logger body: the observer runs inside the
                // guarded scope of `log_event_guarded`, and the legacy sink
                // runs after it.
                log_event_guarded(data, event, cache, || async {
                    sink.lock().unwrap().push("sink");
                    Ok(())
                })
                .await
                .unwrap_or(Ok(()))
            },
        )
        .await
        .unwrap();
    }

    /// `Data` with the observer attached, built by the production `build_data`.
    async fn lgb_data(observer: Option<Arc<features::LogRoutingObserver>>) -> Data {
        let settings = w1_settings(features::GuildFilter::Any);
        let features = features::Features::<serenity::Context, Data>::start(
            features::StartRequest {
                features: vec![],
                settings: &settings,
            },
            &features::TokioJobStarter,
        )
        .await;
        let mut wiring = AppWiring {
            flash_log_excluded: vec![],
            wired: WiredFeatures::default(),
        };
        wiring.wired.log_routing = observer;
        build_data(
            Arc::new(Config {
                discord_token: "synthetic-token".to_string(),
                log_channel_id: LGB_DESTINATION,
                age_role_1: 1,
                age_role_2: 2,
                reaction_role_db_path: "reaction-test.sqlite".to_string(),
                staff_role_id: None,
                tickets: None,
                ticket_archive_retention: tickets::retention::RetentionPolicy::Disabled,
                ticket_privacy_lockdown: false,
                core_db_path: None,
                guild_id: Some(LGB_GUILD),
                staff_alert_channel_id: None,
                log_excluded_channel_ids: vec![],
                log_excluded_category_ids: vec![],
                protected_role_ids: vec![],
                invalid_core_keys: vec![],
            }),
            DataParts {
                rr_db: Arc::new(Connection::open_in_memory().await.unwrap()),
                tickets: None,
                features: Arc::new(features),
                wiring,
            },
        )
    }

    /// A synthetic bulk delete of TWO messages in the given channel.
    ///
    /// A bulk delete always carries more than one message: a bulk delete of a
    /// single message is a plain message delete. The mapper refuses a bulk
    /// delete whose count contradicts its proof, so the fixture carries the
    /// real count.
    fn lgb_bulk_delete(ch: u64, guild: Option<u64>) -> serenity::FullEvent {
        serenity::FullEvent::MessageDeleteBulk {
            channel_id: serenity::ChannelId::new(ch),
            multiple_deleted_messages_ids: vec![
                serenity::MessageId::new(900_013),
                serenity::MessageId::new(900_014),
            ],
            guild_id: guild.map(serenity::GuildId::new),
        }
    }

    /// The synthetic events of the observer tests: a delete, an edit and a
    /// bulk delete, all in the plain channel of the home guild.
    fn lgb_events() -> Vec<serenity::FullEvent> {
        vec![
            synthetic_delete(LGB_PLAIN, Some(LGB_GUILD)),
            synthetic_update(LGB_PLAIN, Some(LGB_GUILD)),
            lgb_bulk_delete(LGB_PLAIN, Some(LGB_GUILD)),
        ]
    }

    /// The adapter reads the guild out of the event: an event of another guild
    /// is dropped as a foreign guild, never as a would-send.
    #[test]
    fn an_event_of_another_guild_is_dropped_as_a_foreign_guild() {
        let observer = lgb_observer();
        let cache = lgb_cache();
        let event = synthetic_delete(LGB_PLAIN, Some(LGB_GUILD + 1));
        features::observe_log_routing(Some(&observer), &event, &cache);
        assert_eq!(observer.counts().would_send(), 0, "{observer}");
        assert_eq!(
            observer
                .counts()
                .dropped(crate::log_routing::policy::DropReason::ForeignGuild),
            1,
            "{observer}"
        );
    }

    /// The adapter reads the source out of the cache: a channel the cache does
    /// not know is a private source, so the event is dropped rather than sent.
    #[test]
    fn an_event_in_an_unknown_channel_is_dropped_as_a_private_source() {
        let observer = lgb_observer();
        let cache = lgb_cache();
        // The cache knows the home guild and its two channels only.
        let event = synthetic_delete(LGB_PLAIN + 500, Some(LGB_GUILD));
        features::observe_log_routing(Some(&observer), &event, &cache);
        assert_eq!(observer.counts().would_send(), 0, "{observer}");
        assert_eq!(
            observer
                .counts()
                .dropped(crate::log_routing::policy::DropReason::PrivateSource),
            1,
            "{observer}"
        );
    }

    /// The allowed fixture is observed once, and the legacy sink runs once.
    ///
    /// The observation goes through the PRODUCTION logger body: the observer
    /// call and its position behind the guards are the production ones.
    #[tokio::test]
    async fn an_allowed_event_is_observed_once_and_the_legacy_sink_still_runs() {
        let observer = lgb_observer();
        let data = lgb_data(Some(observer.clone())).await;
        let cache = lgb_cache();
        let sink: LgbSink = Arc::new(std::sync::Mutex::new(Vec::new()));
        let event = synthetic_delete(LGB_PLAIN, Some(LGB_GUILD));
        lgb_route(
            &data,
            &features::LogExclusion::Off,
            false,
            &event,
            &sink,
            &cache,
        )
        .await;
        assert_eq!(*sink.lock().unwrap(), vec!["sink"]);
        // The event was observed exactly once, and it would have been sent.
        assert_eq!(
            observer.counts().total(),
            1,
            "the observer counted: {observer}"
        );
        assert_eq!(
            observer.counts().would_send(),
            1,
            "the observer counted: {observer}"
        );
    }

    /// A DM, a ticket-lockdown event and an excluded channel never reach the
    /// observer: the guards run before the sink.
    ///
    /// The DM goes through the PRODUCTION `log_event_guarded`, and the ticket
    /// and excluded events go through the PRODUCTION `route_event` whose sink
    /// is the production logger body. An observer call in front of a guard
    /// would make one of these counts non-zero.
    #[tokio::test]
    async fn a_dm_a_ticket_event_and_an_excluded_channel_are_denied() {
        let observer = lgb_observer();
        let data = lgb_data(Some(observer.clone())).await;
        let cache = lgb_cache();

        // A DM: no guild id, so the guild guard of `log_event_guarded` refuses.
        let dm = synthetic_delete(LGB_PLAIN, None);
        let dm_sink: LgbSink = Arc::new(std::sync::Mutex::new(Vec::new()));
        log_event_guarded(&data, &dm, &cache, || async {
            dm_sink.lock().unwrap().push("sink");
            Ok::<(), Error>(())
        })
        .await;
        assert!(
            dm_sink.lock().unwrap().is_empty(),
            "a DM must not reach the logger"
        );
        assert_eq!(
            observer.counts().total(),
            0,
            "a DM must not reach the observer either"
        );

        // Ticket lockdown: the privacy guard of `route_event` refuses.
        let sink: LgbSink = Arc::new(std::sync::Mutex::new(Vec::new()));
        lgb_route(
            &data,
            &features::LogExclusion::Off,
            true,
            &synthetic_delete(LGB_PLAIN, Some(LGB_GUILD)),
            &sink,
            &cache,
        )
        .await;
        assert!(
            sink.lock().unwrap().is_empty(),
            "a ticket event must not reach the logger"
        );
        assert_eq!(
            observer.counts().total(),
            0,
            "a ticket event must not reach the observer either"
        );

        // An excluded channel: the exclusion gate refuses.
        let sink: LgbSink = Arc::new(std::sync::Mutex::new(Vec::new()));
        lgb_route(
            &data,
            &features::LogExclusion::Scope(privacy_scope::Scope::new(
                vec![LGB_EXCLUDED],
                vec![],
                vec![],
            )),
            false,
            &synthetic_delete(LGB_EXCLUDED, Some(LGB_GUILD)),
            &sink,
            &cache,
        )
        .await;
        assert!(
            sink.lock().unwrap().is_empty(),
            "an excluded channel must not reach the logger"
        );
        assert_eq!(
            observer.counts().total(),
            0,
            "an excluded channel must not reach the observer either"
        );
    }

    /// The legacy sink sequence is identical with the observer and without it:
    /// the observer changes nothing about the legacy path.
    ///
    /// The shadow run carries a REAL observer in the production `Data`, so the
    /// two runs really differ: the shadow run observes, the off run does not.
    /// The shadow run is also checked for having observed, so a comparison
    /// between two runs that both did nothing cannot pass.
    #[tokio::test]
    async fn the_legacy_sink_sequence_is_identical_off_and_in_shadow() {
        let cache = lgb_cache();
        let off_data = lgb_data(None).await;
        let shadow_observer = lgb_observer();
        let shadow_data = lgb_data(Some(shadow_observer.clone())).await;
        let off_sink: LgbSink = Arc::new(std::sync::Mutex::new(Vec::new()));
        let shadow_sink: LgbSink = Arc::new(std::sync::Mutex::new(Vec::new()));
        for event in lgb_events() {
            lgb_route(
                &off_data,
                &features::LogExclusion::Off,
                false,
                &event,
                &off_sink,
                &cache,
            )
            .await;
            lgb_route(
                &shadow_data,
                &features::LogExclusion::Off,
                false,
                &event,
                &shadow_sink,
                &cache,
            )
            .await;
        }
        // The control: the off run had no observer at all, so the two runs
        // really differ.
        assert!(off_data.wired.log_routing.is_none());
        // The shadow run really observed: the comparison is not vacuous.
        assert_eq!(
            shadow_observer.counts().total(),
            3,
            "the shadow run observed: {shadow_observer}"
        );
        // The legacy path is byte-identical with and without the observer.
        assert_eq!(*off_sink.lock().unwrap(), vec!["sink"; 3]);
        assert_eq!(*off_sink.lock().unwrap(), *shadow_sink.lock().unwrap());
    }

    /// The observer owns no sender: it has no way to post and no way to write.
    #[test]
    fn the_observer_owns_no_sender() {
        let observer = lgb_observer();
        let shown = format!("{observer:?} {observer}");
        assert!(shown.contains("would_send=0"), "{shown}");
        // The observer is not a writer, a sender or a Discord client: it is a
        // counter behind a mutex.
        assert!(
            !shown.contains("http")
                && !shown.contains("token")
                && !shown.contains("sender")
                && !shown.contains("writer"),
            "the observer names a capability it must not have: {shown}"
        );
    }
}

fn build_log_footer() -> CreateEmbedFooter {
    CreateEmbedFooter::new(embeds::template::LOG_FOOTER_TEXT)
}

/// Guild scope of an event, for the guild log channel.
///
/// The guild log channel is a shared staff channel. Only an event that is provably a guild
/// event may be written there: an event with no guild id (a DM or group DM) is private and
/// must never appear in a staff channel, not even without its message body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuildScope {
    /// The payload proves a guild id: the event may be written to the guild log channel.
    Guild,
    /// The payload carries no guild id (a DM or group DM): the event must never be written
    /// to the guild log channel, and its content must never appear there.
    NotGuild,
}

/// Classifies an event for the guild log channel.
///
/// Fails closed: an event is `Guild` only when its payload proves a guild id. A DM or group
/// DM carries none and is `NotGuild`. Interaction events are not channel-logging paths (the
/// ticket runtime handles them and they never write to the log channel), so they stay
/// `Guild` and are not affected by this guard.
fn guild_scope(event: &serenity::FullEvent) -> GuildScope {
    let guild_id = match event {
        serenity::FullEvent::Message { new_message } => new_message.guild_id,
        serenity::FullEvent::MessageUpdate { event, new, .. } => event
            .guild_id
            .or_else(|| new.as_ref().and_then(|m| m.guild_id)),
        serenity::FullEvent::MessageDelete { guild_id, .. } => *guild_id,
        serenity::FullEvent::MessageDeleteBulk { guild_id, .. } => *guild_id,
        serenity::FullEvent::VoiceStateUpdate { new, .. } => new.guild_id,
        serenity::FullEvent::InviteCreate { data } => data.guild_id,
        serenity::FullEvent::InviteDelete { data } => data.guild_id,
        serenity::FullEvent::ReactionAdd { add_reaction } => add_reaction.guild_id,
        serenity::FullEvent::ReactionRemove { removed_reaction } => removed_reaction.guild_id,
        // Everything else (roles, members, channels, threads, interactions) is a guild-only
        // event or is not a channel-logging path at all.
        _ => return GuildScope::Guild,
    };
    match guild_id {
        Some(_) => GuildScope::Guild,
        None => GuildScope::NotGuild,
    }
}

/// Production routing seam for the general logger.
///
/// Runs the sink only for events that are provably guild events. An event with no guild id
/// (a DM or group DM) is skipped, so neither its metadata nor its content can reach the
/// guild log channel. The sink runs at most once.
async fn guarded_log<F, Fut, T>(event: &serenity::FullEvent, sink: F) -> Option<T>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = T>,
{
    if guild_scope(event) == GuildScope::NotGuild {
        return None;
    }
    Some(sink().await)
}

async fn log_to_channel_with_files(
    ctx: &(impl AuditPost + AuditDefer),
    log_channel_id: u64,
    embed: CreateEmbed,
    files: Vec<CreateAttachment>,
    route: log_outbox::wiring::Route,
    outbox: Option<Arc<log_outbox::wiring::Handle>>,
) -> Result<(), Box<serenity::Error>> {
    let had_files = !files.is_empty();
    log_outbox::wiring::send_with_fallback(
        embed,
        |embed| async move {
            let mut message = CreateMessage::new().embed(embed);
            for file in files {
                message = message.add_file(file);
            }
            ctx.post_audit(log_channel_id, message).await
        },
        outbox.map(|handle| {
            move |embed| ctx.defer_audit(handle, log_channel_id, route, embed, had_files)
        }),
    )
    .await
}

fn build_author(name: &str, avatar_url: Option<&str>) -> CreateEmbedAuthor {
    let author = CreateEmbedAuthor::new(name);
    if let Some(url) = avatar_url {
        author.icon_url(url)
    } else {
        author
    }
}

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn format_user_label(user: &serenity::User) -> String {
    user.name.clone()
}

fn embeds_to_pretty_json(embeds: &[serenity::Embed]) -> String {
    if embeds.is_empty() {
        "*No embeds*".to_string()
    } else {
        serde_json::to_string_pretty(embeds)
            .unwrap_or_else(|_| "*Failed to serialize embeds*".to_string())
    }
}

fn cached_message_from_message(message: &serenity::Message) -> CachedMessage {
    CachedMessage {
        author_id: message.author.id.get(),
        author_tag: format_user_label(&message.author),
        author_avatar_url: message.author.avatar_url(),
        content: message.content.clone(),
        embeds: message.embeds.clone(),
        is_bot: message.author.bot,
    }
}

fn format_voice_channel(channel_id: Option<serenity::ChannelId>) -> String {
    match channel_id {
        Some(id) => format!("<#{}> (`{}`)", id.get(), id.get()),
        None => "Not in a voice channel".to_string(),
    }
}

fn option_bool(value: Option<bool>) -> bool {
    value.unwrap_or(false)
}

fn push_voice_change(changes: &mut Vec<String>, label: &str, before: bool, after: bool) {
    if before != after {
        changes.push(format!(
            "{}: {} -> {}",
            label,
            if before { "On" } else { "Off" },
            if after { "On" } else { "Off" }
        ));
    }
}

fn describe_voice_state_changes(
    old: Option<&serenity::VoiceState>,
    new: &serenity::VoiceState,
) -> Vec<String> {
    let old_self_mute = old.map(|s| s.self_mute).unwrap_or(false);
    let new_self_mute = new.self_mute;

    let old_self_deaf = old.map(|s| s.self_deaf).unwrap_or(false);
    let new_self_deaf = new.self_deaf;

    let old_mute = old.map(|s| s.mute).unwrap_or(false);
    let new_mute = new.mute;

    let old_deaf = old.map(|s| s.deaf).unwrap_or(false);
    let new_deaf = new.deaf;

    let old_stream = old.map(|s| option_bool(s.self_stream)).unwrap_or(false);
    let new_stream = option_bool(new.self_stream);

    let old_video = old.map(|s| s.self_video).unwrap_or(false);
    let new_video = new.self_video;

    let old_suppress = old.map(|s| s.suppress).unwrap_or(false);
    let new_suppress = new.suppress;

    let mut changes = Vec::new();

    push_voice_change(&mut changes, "Self Mute", old_self_mute, new_self_mute);
    push_voice_change(&mut changes, "Self Deaf", old_self_deaf, new_self_deaf);
    push_voice_change(&mut changes, "Server Mute", old_mute, new_mute);
    push_voice_change(&mut changes, "Server Deaf", old_deaf, new_deaf);
    push_voice_change(&mut changes, "Streaming", old_stream, new_stream);
    push_voice_change(&mut changes, "Camera", old_video, new_video);
    push_voice_change(&mut changes, "Suppressed", old_suppress, new_suppress);

    changes
}

fn voice_state_flags(state: &serenity::VoiceState) -> String {
    let mut flags = Vec::new();

    if state.self_mute {
        flags.push("self-muted");
    }
    if state.self_deaf {
        flags.push("self-deafened");
    }
    if state.mute {
        flags.push("server-muted");
    }
    if state.deaf {
        flags.push("server-deafened");
    }
    if state.self_stream.unwrap_or(false) {
        flags.push("streaming");
    }
    if state.self_video {
        flags.push("camera");
    }
    if state.suppress {
        flags.push("suppressed");
    }

    if flags.is_empty() {
        "No special voice flags".to_string()
    } else {
        flags.join(", ")
    }
}

fn channel_kind_name(kind: ChannelType) -> &'static str {
    match kind {
        ChannelType::Text => "Text",
        ChannelType::Voice => "Voice",
        ChannelType::Category => "Category",
        ChannelType::News => "Announcement",
        ChannelType::Stage => "Stage",
        ChannelType::Forum => "Forum",
        ChannelType::NewsThread => "News Thread",
        ChannelType::PublicThread => "Public Thread",
        ChannelType::PrivateThread => "Private Thread",
        ChannelType::Directory => "Directory",
        _ => "Other",
    }
}

fn option_string(value: Option<String>) -> String {
    match value {
        Some(v) if !v.is_empty() => v,
        _ => "*None*".to_string(),
    }
}

fn format_role_list(role_ids: &[serenity::RoleId]) -> String {
    if role_ids.is_empty() {
        "*None*".to_string()
    } else {
        role_ids
            .iter()
            .map(|id| format!("<@&{}>", id.get()))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn format_invite_max_age(max_age: u32) -> String {
    if max_age == 0 {
        "Never expires".to_string()
    } else {
        format!("{} seconds", max_age)
    }
}

fn format_invite_max_uses(max_uses: u8) -> String {
    if max_uses == 0 {
        "Unlimited".to_string()
    } else {
        max_uses.to_string()
    }
}

fn format_automod_trigger(rule: &serenity::model::guild::automod::Rule) -> String {
    format!("{:?}", rule.trigger)
}

fn format_automod_event_type(
    event_type: serenity::model::guild::automod::EventType,
) -> &'static str {
    match event_type {
        serenity::model::guild::automod::EventType::MessageSend => "Message Send",
        serenity::model::guild::automod::EventType::Unknown(_) => "Unknown",
        _ => "Other",
    }
}

fn format_automod_action_count(actions: &[serenity::model::guild::automod::Action]) -> String {
    if actions.is_empty() {
        "*None*".to_string()
    } else {
        actions.len().to_string()
    }
}

fn format_optional_text(value: Option<String>) -> String {
    value.unwrap_or_else(|| "*None*".to_string())
}

fn format_user_id_codeblock(executor_id: u64, target_id: u64) -> String {
    format!(
        "```text\nExecutor = {}\nTarget   = {}\n```",
        executor_id, target_id
    )
}

fn json_bytes_file(name: &str, value: &str) -> CreateAttachment {
    CreateAttachment::bytes(value.as_bytes().to_vec(), name.to_string())
}

async fn insert_cache(data: &Data, message_id: serenity::MessageId, cached: CachedMessage) {
    let mut cache = data.message_cache.write().await;

    if cache.len() >= CACHE_LIMIT {
        if let Some(first_key) = cache.keys().next().cloned() {
            cache.remove(&first_key);
        }
    }

    cache.insert(message_id, cached);
}

tokio::task_local! {
    static AUDIT_OUTBOX: (Arc<log_outbox::wiring::Handle>, Option<u64>);
}

async fn log_to_channel(
    ctx: &(impl AuditPost + AuditDefer),
    log_channel_id: u64,
    embed: CreateEmbed,
) -> Result<(), Box<serenity::Error>> {
    if let Ok((handle, guild)) = AUDIT_OUTBOX.try_with(Clone::clone) {
        return log_to_channel_with_files(
            ctx,
            log_channel_id,
            embed,
            vec![],
            log_outbox::wiring::Route::Metadata(guild),
            Some(handle),
        )
        .await;
    }
    log_to_channel_best_effort(ctx, log_channel_id, embed).await
}

async fn log_message_event_to_channel(
    ctx: &(impl AuditPost + AuditDefer),
    destination: u64,
    embed: CreateEmbed,
    files: Vec<CreateAttachment>,
    origin: (Option<serenity::GuildId>, serenity::ChannelId),
    outbox: Option<Arc<log_outbox::wiring::Handle>>,
) -> Result<(), Box<serenity::Error>> {
    log_to_channel_with_files(
        ctx,
        destination,
        embed,
        files,
        log_outbox::wiring::Route::Message {
            guild: origin.0.map(|id| id.get()),
            channel: origin.1.get(),
        },
        outbox,
    )
    .await
}

async fn log_to_channel_best_effort(
    ctx: &impl AuditPost,
    log_channel_id: u64,
    embed: CreateEmbed,
) -> Result<(), Box<serenity::Error>> {
    ctx.post_audit(log_channel_id, CreateMessage::new().embed(embed))
        .await
}

trait AuditPost {
    fn post_audit(
        &self,
        destination: u64,
        message: CreateMessage,
    ) -> impl std::future::Future<Output = Result<(), Box<serenity::Error>>> + Send;
}

trait AuditDefer {
    fn defer_audit(
        &self,
        handle: Arc<log_outbox::wiring::Handle>,
        destination: u64,
        route: log_outbox::wiring::Route,
        embed: CreateEmbed,
        had_files: bool,
    ) -> impl std::future::Future<Output = ()> + Send;
}

impl AuditDefer for serenity::Context {
    async fn defer_audit(
        &self,
        handle: Arc<log_outbox::wiring::Handle>,
        destination: u64,
        route: log_outbox::wiring::Route,
        embed: CreateEmbed,
        had_files: bool,
    ) {
        handle.defer_failure(self.clone(), destination, route, embed, had_files);
    }
}

impl AuditPost for serenity::Context {
    async fn post_audit(
        &self,
        destination: u64,
        message: CreateMessage,
    ) -> Result<(), Box<serenity::Error>> {
        serenity::ChannelId::new(destination)
            .send_message(&self.http, message)
            .await?;
        Ok(())
    }
}

async fn find_recent_audit_actor(
    ctx: &serenity::Context,
    guild_id: serenity::GuildId,
    target_user_id: serenity::UserId,
    action: Action,
) -> Result<Option<AuditActorInfo>, Box<serenity::Error>> {
    let audit_logs = guild_id
        .audit_logs(&ctx.http, Some(action), None, None, Some(10))
        .await?;

    let now_ms = unix_now_ms();

    for entry in audit_logs.entries {
        let target_matches = entry
            .target_id
            .map(|id| id.get() == target_user_id.get())
            .unwrap_or(false);

        if !target_matches {
            continue;
        }

        let entry_ts_ms = entry.id.created_at().unix_timestamp() as u64 * 1000;
        let age_ms = now_ms.saturating_sub(entry_ts_ms);

        if age_ms <= AUDIT_MATCH_WINDOW_MS {
            return Ok(Some(AuditActorInfo {
                moderator: format!("<@{}>", entry.user_id.get()),
                reason: entry.reason.clone(),
            }));
        }
    }

    Ok(None)
}

async fn find_recent_audit_actor_with_retry(
    ctx: &serenity::Context,
    guild_id: serenity::GuildId,
    target_user_id: serenity::UserId,
    action: Action,
) -> Option<AuditActorInfo> {
    for delay_ms in [0_u64, 1000, 2000, 4000] {
        if delay_ms > 0 {
            sleep(Duration::from_millis(delay_ms)).await;
        }

        if let Ok(Some(info)) = find_recent_audit_actor(ctx, guild_id, target_user_id, action).await
        {
            return Some(info);
        }
    }

    None
}

static DELETE_AUDIT_SEEN: std::sync::OnceLock<std::sync::Mutex<LastSeenCounts>> =
    std::sync::OnceLock::new();

/// Thin Serenity shell around `deletion_attribution::attribute_deletion`.
async fn lookup_deleted_by(
    ctx: &serenity::Context,
    guild_id: Option<serenity::GuildId>,
    author_id: u64,
    author_is_bot: bool,
    channel_id: u64,
) -> DeletedBy {
    let Some(guild_id) = guild_id else {
        return DeletedBy::AuditUnavailable;
    };

    let mut result = DeletedBy::AuditUnavailable;
    for delay_ms in LOOKUP_DELAYS_MS {
        if delay_ms > 0 {
            sleep(Duration::from_millis(delay_ms)).await;
        }

        let fetched = guild_id
            .audit_logs(
                &ctx.http,
                Some(Action::Message(MessageAction::Delete)),
                None,
                None,
                Some(50),
            )
            .await
            .map(|logs| {
                logs.entries
                    .iter()
                    .map(|entry| AuditEntryLite {
                        id: entry.id.get(),
                        executor_id: entry.user_id.get(),
                        target_id: entry.target_id.map(|id| id.get()),
                        channel_id: entry
                            .options
                            .as_ref()
                            .and_then(|o| o.channel_id)
                            .map(|id| id.get()),
                        count: entry.options.as_ref().and_then(|o| o.count).unwrap_or(1),
                        created_ms: entry.id.created_at().unix_timestamp() as u64 * 1000,
                    })
                    .collect::<Vec<_>>()
            })
            .map_err(|_| AuditLookupFailed);

        result = {
            let mut seen = DELETE_AUDIT_SEEN
                .get_or_init(|| std::sync::Mutex::new(LastSeenCounts::new()))
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            attribute_deletion(
                author_id,
                author_is_bot,
                channel_id,
                unix_now_ms(),
                fetched.as_deref().map_err(|e| *e),
                &mut seen,
            )
        };

        if matches!(result, DeletedBy::Executor(_)) {
            break;
        }
    }

    result
}

async fn find_recent_member_role_update_actor(
    ctx: &serenity::Context,
    guild_id: serenity::GuildId,
    target_user_id: serenity::UserId,
) -> Option<AuditActorInfo> {
    for delay_ms in [0_u64, 1000, 2000, 4000] {
        if delay_ms > 0 {
            sleep(Duration::from_millis(delay_ms)).await;
        }

        let result = guild_id
            .audit_logs(
                &ctx.http,
                Some(Action::Member(MemberAction::Update)),
                None,
                None,
                Some(10),
            )
            .await;

        let Ok(audit_logs) = result else {
            continue;
        };

        let now_ms = unix_now_ms();

        for entry in audit_logs.entries {
            let target_matches = entry
                .target_id
                .map(|id| id.get() == target_user_id.get())
                .unwrap_or(false);

            if !target_matches {
                continue;
            }

            let entry_ts_ms = entry.id.created_at().unix_timestamp() as u64 * 1000;
            let age_ms = now_ms.saturating_sub(entry_ts_ms);

            if age_ms <= AUDIT_MATCH_WINDOW_MS {
                return Some(AuditActorInfo {
                    moderator: format!("<@{}>", entry.user_id.get()),
                    reason: entry.reason.clone(),
                });
            }
        }
    }

    None
}

async fn init_reaction_role_db(path: &str) -> Result<Arc<Connection>, Error> {
    let conn = Connection::open(path).await?;

    conn.call(|conn| -> Result<(), rusqlite::Error> {
        conn.execute_batch(
            r#"
CREATE TABLE IF NOT EXISTS reaction_roles (
    guild_id TEXT NOT NULL,
    channel_id TEXT NOT NULL,
    message_id TEXT NOT NULL,
    emoji_key TEXT NOT NULL,
    role_id TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (message_id, emoji_key, role_id)
);
"#,
        )?;
        Ok(())
    })
    .await?;

    Ok(Arc::new(conn))
}

async fn rr_add_binding(
    db: Arc<Connection>,
    guild_id: u64,
    channel_id: u64,
    message_id: u64,
    emoji_key: &str,
    role_id: u64,
    created_by: u64,
) -> Result<(), Error> {
    let emoji_key = emoji_key.to_string();

    db.call(move |conn| -> Result<(), rusqlite::Error> {
        conn.execute(
            "INSERT OR REPLACE INTO reaction_roles
            (guild_id, channel_id, message_id, emoji_key, role_id, created_by, created_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, strftime('%s','now'))",
            params![
                guild_id.to_string(),
                channel_id.to_string(),
                message_id.to_string(),
                emoji_key,
                role_id.to_string(),
                created_by.to_string(),
            ],
        )?;
        Ok(())
    })
    .await?;

    Ok(())
}

async fn rr_remove_binding(
    db: Arc<Connection>,
    message_id: u64,
    role_id: u64,
) -> Result<usize, Error> {
    let affected = db
        .call(move |conn| -> Result<usize, rusqlite::Error> {
            let rows = conn.execute(
                "DELETE FROM reaction_roles WHERE message_id = ?1 AND role_id = ?2",
                params![message_id.to_string(), role_id.to_string()],
            )?;
            Ok(rows)
        })
        .await?;

    Ok(affected)
}

type ReactionRoleRow = (String, String, String, String, String);

async fn rr_list_bindings(
    db: Arc<Connection>,
    message_id: u64,
) -> Result<Vec<ReactionRoleRow>, Error> {
    let rows = db
        .call(
            move |conn| -> Result<Vec<ReactionRoleRow>, rusqlite::Error> {
                let mut stmt = conn.prepare(
                    "SELECT guild_id, channel_id, message_id, emoji_key, role_id
                     FROM reaction_roles
                     WHERE message_id = ?1
                     ORDER BY emoji_key ASC",
                )?;

                let mapped = stmt.query_map(params![message_id.to_string()], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                    ))
                })?;

                let mut out = Vec::new();
                for item in mapped {
                    out.push(item?);
                }

                Ok(out)
            },
        )
        .await?;

    Ok(rows)
}

async fn rr_lookup_roles_for_message_emoji(
    db: Arc<Connection>,
    message_id: u64,
    emoji_key: String,
) -> Result<Vec<u64>, Error> {
    let rows = db
        .call(move |conn| -> Result<Vec<u64>, rusqlite::Error> {
            let mut stmt = conn.prepare(
                "SELECT role_id
                 FROM reaction_roles
                 WHERE message_id = ?1 AND emoji_key = ?2",
            )?;

            let mapped = stmt.query_map(params![message_id.to_string(), emoji_key], |row| {
                row.get::<_, String>(0)
            })?;

            let mut out = Vec::new();
            for item in mapped {
                if let Ok(parsed) = item?.parse::<u64>() {
                    out.push(parsed);
                }
            }

            Ok(out)
        })
        .await?;

    Ok(rows)
}

// The injected operation is the single-role additive Discord endpoint, never a
// replacement of the target's complete (potentially stale) role snapshot.
struct AgeRoleRequest<'a> {
    guild_id: Option<serenity::GuildId>,
    caller: Option<&'a serenity::Member>,
    target: &'a serenity::Member,
    staff_role_id: Option<u64>,
    grant_roles: [u64; 2],
    guild_roles: &'a [serenity::RoleId],
}

async fn execute_age_roles<F, Fut, E>(request: AgeRoleRequest<'_>, mut grant: F) -> &'static str
where
    F: FnMut(serenity::RoleId) -> Fut,
    Fut: std::future::Future<Output = Result<(), E>>,
{
    let Some(guild_id) = request.guild_id else {
        return "This command can only be used in a server.";
    };
    if request.target.guild_id != guild_id
        || !request
            .caller
            .is_some_and(|caller| caller.guild_id == guild_id)
    {
        return "Could not verify caller and target membership in this server. No roles were requested.";
    }
    let valid_role = |id: u64| {
        id != 0 && id != guild_id.get() && request.guild_roles.iter().any(|role| role.get() == id)
    };
    let Some(staff) = request.staff_role_id.filter(|id| valid_role(*id)) else {
        return "This command is disabled: configure a valid STAFF_ROLE_ID for this server.";
    };
    if !request
        .caller
        .is_some_and(|caller| caller.roles.iter().any(|role| role.get() == staff))
    {
        return "Only members of the configured staff role can use this command.";
    }
    if request
        .grant_roles
        .iter()
        .any(|id| !valid_role(*id) || *id == staff)
    {
        return "This command is disabled: AGE_ROLE_1 and AGE_ROLE_2 must be valid non-staff roles in this server.";
    }
    for (index, role) in request.grant_roles.into_iter().enumerate() {
        if grant(serenity::RoleId::new(role)).await.is_err() {
            // A transport failure need not mean Discord did not apply the PUT.
            return if index == 0 {
                "AGE_ROLE_1 request failed; AGE_ROLE_2 was not attempted. Existing roles were not removed. Discord may have applied the failed request; check the member before retrying."
            } else {
                "AGE_ROLE_1 request succeeded; AGE_ROLE_2 request failed. No roles were removed. Discord may have applied the failed request; check the member before retrying."
            };
        }
    }
    "Both configured age roles are now granted."
}

#[poise::command(
    slash_command,
    guild_only,
    rename = "age-verified",
    required_bot_permissions = "MANAGE_ROLES"
)]
async fn age_verified(
    ctx: Context<'_>,
    #[description = "The user to mark as age verified"] user: serenity::Member,
) -> Result<(), Error> {
    // Defer privately before any network lookup or mutation. If acknowledging
    // fails, return before touching roles; never silently discard reply errors.
    ctx.defer_ephemeral()
        .await
        .map_err(|_| "age-verified: private acknowledgement failed; no role writes attempted")?;
    let http = &ctx.serenity_context().http;
    let caller = ctx.author_member().await;
    let config = &ctx.data().config;
    let guild_roles = match ctx.guild_id() {
        Some(guild) => match guild.roles(http).await {
            Ok(roles) => roles.into_keys().collect::<Vec<_>>(),
            Err(_) => {
                ctx.send(poise::CreateReply::default()
                    .content("Could not validate this server's roles. No role writes were attempted; try again later.")
                    .ephemeral(true))
                    .await
                    .map_err(|_| "age-verified: private validation-failure reply failed; no role writes attempted")?;
                return Ok(());
            }
        },
        None => Vec::new(),
    };
    let message = execute_age_roles(
        AgeRoleRequest {
            guild_id: ctx.guild_id(),
            caller: caller.as_deref(),
            target: &user,
            staff_role_id: config.staff_role_id,
            grant_roles: [config.age_role_1, config.age_role_2],
            guild_roles: &guild_roles,
        },
        |role| user.add_role(http, role),
    )
    .await;

    ctx.send(
        poise::CreateReply::default()
            .content(message)
            .ephemeral(true),
    )
    .await
    .map_err(|_| format!("age-verified: private result reply failed; outcome: {message}"))?;
    Ok(())
}

#[poise::command(
    slash_command,
    guild_only,
    subcommands("reactionrole_add", "reactionrole_remove", "reactionrole_list")
)]
async fn reactionrole(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

#[poise::command(
    slash_command,
    guild_only,
    rename = "add",
    required_permissions = "MANAGE_ROLES",
    default_member_permissions = "MANAGE_ROLES",
    required_bot_permissions = "MANAGE_ROLES | ADD_REACTIONS | READ_MESSAGE_HISTORY"
)]
async fn reactionrole_add(
    ctx: Context<'_>,
    #[description = "Message ID"] message_id: String,
    #[description = "Emoji, e.g. 😀 or <:name:id>"] emoji: String,
    #[description = "Role to assign"] role: serenity::Role,
    #[description = "Channel containing the target message"] channel: serenity::GuildChannel,
) -> Result<(), Error> {
    let guild_id = ctx
        .guild_id()
        .ok_or("This command can only be used in a server")?;
    let parsed_message_id = message_id.parse::<u64>()?;
    let emoji_key = parse_emoji_input(&emoji);

    let target_message = channel
        .id
        .message(
            &ctx.serenity_context().http,
            serenity::MessageId::new(parsed_message_id),
        )
        .await?;

    rr_add_binding(
        ctx.data().rr_db.clone(),
        guild_id.get(),
        channel.id.get(),
        parsed_message_id,
        &emoji_key,
        role.id.get(),
        ctx.author().id.get(),
    )
    .await?;

    let reaction_type = if emoji.starts_with("<:") || emoji.starts_with("<a:") {
        ReactionType::try_from(emoji.as_str())?
    } else {
        ReactionType::Unicode(emoji.clone())
    };

    let _ = target_message
        .react(&ctx.serenity_context().http, reaction_type)
        .await;

    ctx.send(
        poise::CreateReply::default()
            .content(format!(
                "Added reaction role: {} -> {} on message `{}` in {}.",
                emoji,
                role.mention(),
                parsed_message_id,
                channel.id.mention()
            ))
            .ephemeral(true),
    )
    .await?;

    Ok(())
}

#[poise::command(
    slash_command,
    guild_only,
    rename = "remove",
    required_permissions = "MANAGE_ROLES",
    default_member_permissions = "MANAGE_ROLES",
    required_bot_permissions = "MANAGE_ROLES"
)]
async fn reactionrole_remove(
    ctx: Context<'_>,
    #[description = "Role to unbind"] role: serenity::Role,
    #[description = "Target message ID"] message_id: String,
) -> Result<(), Error> {
    let parsed_message_id = message_id.parse::<u64>()?;

    let removed =
        rr_remove_binding(ctx.data().rr_db.clone(), parsed_message_id, role.id.get()).await?;

    ctx.send(
        poise::CreateReply::default()
            .content(if removed == 0 {
                format!(
                    "No reaction-role binding found for {} on message `{}`.",
                    role.mention(),
                    parsed_message_id
                )
            } else {
                format!(
                    "Removed {} reaction-role binding(s) for {} on message `{}`.",
                    removed,
                    role.mention(),
                    parsed_message_id
                )
            })
            .ephemeral(true),
    )
    .await?;

    Ok(())
}

#[poise::command(
    slash_command,
    guild_only,
    rename = "list",
    required_permissions = "MANAGE_ROLES",
    default_member_permissions = "MANAGE_ROLES"
)]
async fn reactionrole_list(
    ctx: Context<'_>,
    #[description = "Target message ID"] message_id: String,
) -> Result<(), Error> {
    let parsed_message_id = message_id.parse::<u64>()?;
    let bindings = rr_list_bindings(ctx.data().rr_db.clone(), parsed_message_id).await?;

    let description = if bindings.is_empty() {
        "No reaction-role bindings found for that message.".to_string()
    } else {
        bindings
            .into_iter()
            .map(|(_, channel_id, _, emoji_key, role_id)| {
                format!("- `{}` -> <@&{}> in <#{}>", emoji_key, role_id, channel_id)
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let embed = CreateEmbed::new()
        .title("Reaction Role Bindings")
        .description(description)
        .color(Colour::BLUE);

    ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
        .await?;

    Ok(())
}

/// The parts of `Data` that `setup` opens at runtime (database handles and the
/// started feature registry); everything else in `Data` comes from `Config`.
struct DataParts {
    rr_db: Arc<Connection>,
    tickets: Option<tickets::repository::Repository>,
    features: Arc<AppFeatures>,
    /// What the start-up wiring decided (see [`app_wiring`]).
    wiring: AppWiring,
}

/// The start-up decisions `setup` hands to [`build_data`]. Only [`app_wiring`] builds one in
/// production.
struct AppWiring {
    /// Flash channel ids the logger must not record (empty unless flash is on).
    flash_log_excluded: Vec<u64>,
    /// See [`Data::wired`].
    wired: WiredFeatures,
}

/// Turns the plan and the registry's view of what really started into the values `Data` keeps.
/// `setup` calls this and nothing else to decide them; it is pure, so a test can run it from an
/// empty plan (all-off parity) and from planned-but-dropped features.
fn app_wiring(
    plan: &features::FeaturePlan,
    is_active: &dyn Fn(&str) -> bool,
    safeword: Option<Arc<safeword::discord::SafewordRuntime>>,
    embeds: Option<Arc<embeds::discord::EmbedRuntime>>,
    bump: Option<Arc<bump::discord::BumpRuntime>>,
    log_outbox: Option<Arc<log_outbox::wiring::Handle>>,
) -> AppWiring {
    let decided = features::wire(plan, is_active);
    AppWiring {
        flash_log_excluded: decided.flash_log_excluded,
        wired: WiredFeatures {
            reaction_roles_owned: decided.reaction_roles_owned,
            safeword: safeword.filter(|_| decided.safeword_active),
            embeds: embeds.filter(|_| decided.embeds_active),
            bump: bump.filter(|_| decided.bump_active),
            log_outbox: log_outbox.filter(|_| is_active(log_outbox::wiring::NAME)),
            log_routing: None,
        },
    }
}

/// The slash commands the framework is built with: the baseline plus planned optional commands.
fn framework_commands(
    tickets_enabled: bool,
    plan: &features::FeaturePlan,
) -> Vec<poise::Command<Data, Error>> {
    let mut commands = with_embed_command(
        with_optional_commands(
            configured_commands(tickets_enabled),
            plan.safeword_command(),
        ),
        plan.embeds_command(),
    );
    if plan.bump_command() {
        commands.push(bump::discord::bump());
    }
    commands
}

/// Builds the shared bot state. `setup` is the only production caller, so the
/// log exclusion the event handler later reads is derived from `config` here.
fn build_data(config: Arc<Config>, parts: DataParts) -> Data {
    let AppWiring {
        flash_log_excluded,
        wired,
    } = parts.wiring;
    // With no flash channel the exclusion is exactly the configured one, as before W2.
    let log_exclusion = if flash_log_excluded.is_empty() {
        features::LogExclusion::from_config(&config)
    } else {
        features::LogExclusion::from_config_with_flash(&config, &flash_log_excluded)
    };
    Data {
        log_exclusion,
        config,
        message_cache: Arc::new(RwLock::new(HashMap::new())),
        rr_db: parts.rr_db,
        tickets: parts.tickets,
        features: parts.features,
        wired,
    }
}

/// Whether the legacy reaction-role arms act. They stand down exactly when the new
/// reaction-role feature owns the events, so a reaction is never handled twice.
fn legacy_reaction_roles_active(data: &Data) -> bool {
    !data.wired.reaction_roles_owned
}

/// Builds the `Route` for one event from the shared state. `event_handler` is the
/// only production caller; the registry and context are passed in so a test can
/// supply offline ones.
fn event_route<'a, X, L>(
    features: &'a features::Features<X, Data>,
    ctx: &'a X,
    data: &'a Data,
    event: &'a serenity::FullEvent,
    lookup: &'a L,
) -> Route<'a, X, Data, L> {
    Route {
        features,
        ctx,
        data,
        event,
        lookup,
        exclusion: &data.log_exclusion,
        ticket_lockdown: data.config.ticket_privacy_lockdown,
        ticket_settings: data.config.tickets.as_ref(),
        ticket_repo: data.tickets.as_ref(),
    }
}

async fn event_handler(
    ctx: &serenity::Context,
    event: &serenity::FullEvent,
    _framework: poise::FrameworkContext<'_, Data, Error>,
    data: &Data,
) -> Result<(), Error> {
    route_event(
        event_route(
            data.features.as_ref(),
            ctx,
            data,
            event,
            &tickets::privacy::SerenityLookup(ctx),
        ),
        || log_event(ctx, event, data),
    )
    .await
}

/// Everything `route_event` needs besides the log sink.
struct Route<'a, X, D, L> {
    features: &'a features::Features<X, D>,
    ctx: &'a X,
    data: &'a D,
    event: &'a serenity::FullEvent,
    lookup: &'a L,
    exclusion: &'a features::LogExclusion,
    ticket_lockdown: bool,
    ticket_settings: Option<&'a tickets::policy::Settings>,
    ticket_repo: Option<&'a tickets::repository::Repository>,
}

/// Routes one event: feature dispatch first, then the guarded logger.
///
/// 1. `features.dispatch` runs before anything else, so a feature is never
///    skipped because the logger's privacy guard said no. It never touches the
///    message cache.
/// 2. The ticket privacy guard runs next, exactly as before.
/// 3. Inside it, the log exclusion gate: a message in an excluded channel or
///    category (or any message while an exclusion list is unusable) never
///    reaches `sink`, so it is never cached and never logged on edit or delete.
///    The sink therefore runs only when both the ticket guard and the gate allow.
async fn route_event<X, D, L, F, Fut>(route: Route<'_, X, D, L>, sink: F) -> Result<(), Error>
where
    X: Sync + 'static,
    D: Sync + 'static,
    L: tickets::privacy::ChannelLookup,
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(), Error>>,
{
    route
        .features
        .dispatch(route.ctx, route.event, route.data)
        .await;
    // Fail-closed private-scope guard: ALL cache insertion / log construction runs inside the
    // sink, which is only invoked when the guard allows the event.
    tickets::privacy::guarded(
        route.ticket_lockdown,
        route.ticket_settings,
        route.ticket_repo,
        route.event,
        route.lookup,
        &tickets::privacy::COUNTERS,
        || async {
            match features::message_gate(route.exclusion, route.event, route.lookup).await {
                features::Gate::Allow => sink().await,
                features::Gate::Skip(_) => Ok(()),
            }
        },
    )
    .await
    .unwrap_or(Ok(()))
}

async fn log_event(
    ctx: &serenity::Context,
    event: &serenity::FullEvent,
    data: &Data,
) -> Result<(), Error> {
    log_event_guarded(data, event, &ctx.cache, || log_event_body(ctx, event, data))
        .await
        .unwrap_or(Ok(()))
}

/// The guarded body of the general logger (W8-LG-B).
///
/// The logger routing shadow observer runs INSIDE the guild guard of
/// `with_audit_scope` and BEFORE the legacy sink, so the observer sees
/// exactly what the legacy logger sees: no DM, no ticket-lockdown event and
/// no excluded channel reaches it. The observer is read out of `data`, so
/// the wiring decision is part of this seam and not of the caller. The
/// observer owns no sender: it counts the decision and sends nothing.
async fn log_event_guarded<T, F, Fut>(
    data: &Data,
    event: &serenity::FullEvent,
    cache: &serenity::Cache,
    sink: F,
) -> Option<T>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = T>,
{
    with_audit_scope(event, data.wired.log_outbox.as_ref(), || async {
        features::observe_log_routing(data.wired.log_routing.as_ref(), event, cache);
        sink().await
    })
    .await
}

async fn with_audit_scope<T, F, Fut>(
    event: &serenity::FullEvent,
    outbox: Option<&Arc<log_outbox::wiring::Handle>>,
    sink: F,
) -> Option<T>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = T>,
{
    // Fail closed: an event with no guild id (a DM or group DM) is never a guild event and
    // must not reach the guild log channel. Its content must never appear there either, so
    // the whole logger body - cache insertion, embed construction and the log write - runs
    // only behind this guard.
    guarded_log(event, || async {
        let body = sink();
        if let Some(handle) = outbox {
            let guild = match (event, features::event_guild(event)) {
                (serenity::FullEvent::GuildEmojisUpdate { guild_id, .. }, _) => {
                    Some(guild_id.get())
                }
                (_, features::EventGuild::Guild(id)) => Some(id),
                _ => None,
            };
            AUDIT_OUTBOX.scope((handle.clone(), guild), body).await
        } else {
            body.await
        }
    })
    .await
}

/// The general logger body: builds the log embed and writes it to the guild log channel.
///
/// Only reached for events that are provably guild events (see `guarded_log`).
async fn log_event_body(
    ctx: &serenity::Context,
    event: &serenity::FullEvent,
    data: &Data,
) -> Result<(), Error> {
    let log_channel_id = data.config.log_channel_id;

    match event {
        serenity::FullEvent::InteractionCreate {
            interaction: serenity::Interaction::Component(component),
        } => {
            if let (Some(settings), Some(repo)) = (&data.config.tickets, &data.tickets) {
                // Do not propagate raw ticket errors into Poise's general error logs.
                if tickets::runtime::component(ctx, component, settings, repo)
                    .await
                    .is_err()
                {
                    eprintln!("ticket interaction: private response unavailable");
                }
            }
        }
        serenity::FullEvent::Message { new_message } => {
            if new_message.channel_id.get() == log_channel_id {
                return Ok(());
            }

            let cached = cached_message_from_message(new_message);
            insert_cache(data, new_message.id, cached).await;
        }

        serenity::FullEvent::ReactionAdd { add_reaction } => {
            // The new reaction-role feature owns these events when it is on (W2).
            if !legacy_reaction_roles_active(data) {
                return Ok(());
            }
            if add_reaction.user_id == Some(ctx.cache.current_user().id) {
                return Ok(());
            }

            let Some(guild_id) = add_reaction.guild_id else {
                return Ok(());
            };

            let Some(user_id) = add_reaction.user_id else {
                return Ok(());
            };

            let emoji_key = normalize_reaction_type(&add_reaction.emoji);

            let role_ids = rr_lookup_roles_for_message_emoji(
                data.rr_db.clone(),
                add_reaction.message_id.get(),
                emoji_key,
            )
            .await?;

            if role_ids.is_empty() {
                return Ok(());
            }

            let member = guild_id.member(&ctx.http, user_id).await?;
            for role_id in role_ids {
                let _ = member
                    .add_role(&ctx.http, serenity::RoleId::new(role_id))
                    .await;
            }
        }

        serenity::FullEvent::ReactionRemove { removed_reaction } => {
            // The new reaction-role feature owns these events when it is on (W2).
            if !legacy_reaction_roles_active(data) {
                return Ok(());
            }
            let Some(guild_id) = removed_reaction.guild_id else {
                return Ok(());
            };

            let Some(user_id) = removed_reaction.user_id else {
                return Ok(());
            };

            if user_id == ctx.cache.current_user().id {
                return Ok(());
            }

            let emoji_key = normalize_reaction_type(&removed_reaction.emoji);

            let role_ids = rr_lookup_roles_for_message_emoji(
                data.rr_db.clone(),
                removed_reaction.message_id.get(),
                emoji_key,
            )
            .await?;

            if role_ids.is_empty() {
                return Ok(());
            }

            let member = guild_id.member(&ctx.http, user_id).await?;
            for role_id in role_ids {
                let _ = member
                    .remove_role(&ctx.http, serenity::RoleId::new(role_id))
                    .await;
            }
        }

        serenity::FullEvent::MessageDelete {
            channel_id,
            deleted_message_id,
            guild_id,
        } => {
            let origin = (*guild_id, *channel_id);
            let outbox = data.wired.log_outbox.clone();
            let cached = data.message_cache.write().await.remove(deleted_message_id);

            if let Some(cached) = cached {
                // Timestamp is taken at the delete event, not after the audit lookup.
                let event_time = serenity::Timestamp::now();
                let ctx = ctx.clone();
                let channel_id = *channel_id;
                let guild_id = *guild_id;
                // The audit lookup retries briefly, so it runs off the event handler.
                // This code is only reached through log_event, i.e. after the privacy guard.
                tokio::spawn(async move {
                    let deleted_by = lookup_deleted_by(
                        &ctx,
                        guild_id,
                        cached.author_id,
                        cached.is_bot,
                        channel_id.get(),
                    )
                    .await;
                    let embed = CreateEmbed::new()
                        .author(build_author(
                            &cached.author_tag,
                            cached.author_avatar_url.as_deref(),
                        ))
                        .title("Message Deleted")
                        .color(Colour::DARK_RED)
                        .field(
                            "Channel",
                            format!("<#{}> (`{}`)", channel_id.get(), channel_id.get()),
                            false,
                        )
                        .field("Author ID", format!("`{}`", cached.author_id), true)
                        .field(
                            "Author Type",
                            if cached.is_bot { "Bot" } else { "User" },
                            true,
                        )
                        .field("Deleted By", deleted_by.field_text(), true)
                        .field("Content", code_block_or_placeholder(&cached.content), false)
                        .footer(build_log_footer())
                        .timestamp(event_time);

                    let _ = log_message_event_to_channel(
                        &ctx,
                        log_channel_id,
                        embed,
                        vec![],
                        origin,
                        outbox,
                    )
                    .await;
                });
            } else {
                let embed = CreateEmbed::new()
                    .title("Message Deleted")
                    .color(Colour::DARK_RED)
                    .field(
                        "Channel",
                        format!("<#{}> (`{}`)", channel_id.get(), channel_id.get()),
                        false,
                    )
                    .field(
                        "Message ID",
                        format!("`{}`", deleted_message_id.get()),
                        false,
                    )
                    .field("Deleted By", DeletedBy::NotCached.field_text(), false)
                    .description("Original message data was not available in cache.")
                    .footer(build_log_footer())
                    .timestamp(serenity::Timestamp::now());

                let _ = log_message_event_to_channel(
                    ctx,
                    log_channel_id,
                    embed,
                    vec![],
                    origin,
                    outbox,
                )
                .await;
            }
        }

        serenity::FullEvent::MessageDeleteBulk {
            channel_id,
            multiple_deleted_messages_ids,
            guild_id,
        } => {
            if channel_id.get() == log_channel_id {
                return Ok(());
            }

            let count = multiple_deleted_messages_ids.len();

            let preview = multiple_deleted_messages_ids
                .iter()
                .take(10)
                .map(|id| format!("`{}`", id.get()))
                .collect::<Vec<_>>()
                .join(", ");

            let extra = if count > 10 {
                format!("\nAnd {} more...", count - 10)
            } else {
                String::new()
            };

            let embed = CreateEmbed::new()
                .title("Bulk Message Delete")
                .color(Colour::DARK_RED)
                .field(
                    "Channel",
                    format!("<#{}> (`{}`)", channel_id.get(), channel_id.get()),
                    false,
                )
                .field("Deleted Messages", format!("`{}`", count), true)
                .field(
                    "Message IDs",
                    if preview.is_empty() {
                        "*No message IDs provided*".to_string()
                    } else {
                        format!("{}{}", preview, extra)
                    },
                    false,
                )
                .footer(build_log_footer())
                .timestamp(serenity::Timestamp::now());

            let _ = log_message_event_to_channel(
                ctx,
                log_channel_id,
                embed,
                vec![],
                (*guild_id, *channel_id),
                data.wired.log_outbox.clone(),
            )
            .await;
        }

        serenity::FullEvent::MessageUpdate {
            old_if_available,
            new,
            event,
        } => {
            if event.channel_id.get() == log_channel_id {
                return Ok(());
            }

            let existing_cache = data.message_cache.read().await.get(&event.id).cloned();

            let author_name = existing_cache
                .as_ref()
                .map(|c| c.author_tag.clone())
                .or_else(|| new.as_ref().map(|m| format_user_label(&m.author)))
                .or_else(|| {
                    old_if_available
                        .as_ref()
                        .map(|m| format_user_label(&m.author))
                })
                .unwrap_or_else(|| "Unknown User".to_string());

            let author_avatar = existing_cache
                .as_ref()
                .and_then(|c| c.author_avatar_url.clone())
                .or_else(|| new.as_ref().and_then(|m| m.author.avatar_url()))
                .or_else(|| {
                    old_if_available
                        .as_ref()
                        .and_then(|m| m.author.avatar_url())
                });

            let author_id = existing_cache
                .as_ref()
                .map(|c| c.author_id)
                .or_else(|| new.as_ref().map(|m| m.author.id.get()))
                .or_else(|| old_if_available.as_ref().map(|m| m.author.id.get()))
                .unwrap_or(0);

            let is_bot = existing_cache
                .as_ref()
                .map(|c| c.is_bot)
                .or_else(|| new.as_ref().map(|m| m.author.bot))
                .or_else(|| old_if_available.as_ref().map(|m| m.author.bot))
                .unwrap_or(false);

            let before = existing_cache
                .as_ref()
                .map(|c| c.content.clone())
                .or_else(|| old_if_available.as_ref().map(|m| m.content.clone()))
                .unwrap_or_default();

            let after = new
                .as_ref()
                .map(|m| m.content.clone())
                .or_else(|| event.content.clone())
                .unwrap_or_default();

            let before_embeds = existing_cache
                .as_ref()
                .map(|c| c.embeds.clone())
                .or_else(|| old_if_available.as_ref().map(|m| m.embeds.clone()))
                .unwrap_or_default();

            let after_embeds = new
                .as_ref()
                .map(|m| m.embeds.clone())
                .or_else(|| event.embeds.clone())
                .unwrap_or_default();

            let text_changed = before != after;
            let embeds_changed = before_embeds != after_embeds;

            if !text_changed && !embeds_changed {
                return Ok(());
            }

            let before_display = if before.trim().is_empty() {
                "*No text content*".to_string()
            } else {
                before.clone()
            };

            let after_display = if after.trim().is_empty() {
                "*No text content*".to_string()
            } else {
                after.clone()
            };

            let before_embed_json = embeds_to_pretty_json(&before_embeds);
            let after_embed_json = embeds_to_pretty_json(&after_embeds);

            let mut embed = CreateEmbed::new()
                .author(build_author(&author_name, author_avatar.as_deref()))
                .title("Message Updated")
                .color(Colour::ORANGE)
                .field(
                    "Channel",
                    format!(
                        "<#{}> (`{}`)",
                        event.channel_id.get(),
                        event.channel_id.get()
                    ),
                    false,
                )
                .field(
                    "Author",
                    if author_id == 0 {
                        author_name.clone()
                    } else {
                        format!("{} (`{}`)", author_name, author_id)
                    },
                    false,
                )
                .field("Author Type", if is_bot { "Bot" } else { "User" }, true)
                .field(
                    "Text Changed",
                    if text_changed { "Yes" } else { "No" },
                    true,
                )
                .field(
                    "Embeds Changed",
                    if embeds_changed { "Yes" } else { "No" },
                    true,
                );

            if text_changed {
                embed = embed
                    .field(
                        "Before Text",
                        code_block_or_placeholder(&before_display),
                        false,
                    )
                    .field(
                        "After Text",
                        code_block_or_placeholder(&after_display),
                        false,
                    );
            }

            if embeds_changed {
                embed = embed.field(
                    "Embed Payloads",
                    "Rich embed JSON attached as file(s).",
                    false,
                );
            }

            embed = embed
                .footer(build_log_footer())
                .timestamp(serenity::Timestamp::now());

            let origin = (
                event
                    .guild_id
                    .or_else(|| new.as_ref().and_then(|message| message.guild_id)),
                event.channel_id,
            );
            let outbox = data.wired.log_outbox.clone();
            if embeds_changed {
                let mut files = Vec::new();

                if before_embed_json != "*No embeds*" {
                    files.push(json_bytes_file("before_embeds.json", &before_embed_json));
                }

                if after_embed_json != "*No embeds*" {
                    files.push(json_bytes_file("after_embeds.json", &after_embed_json));
                }

                let _ =
                    log_message_event_to_channel(ctx, log_channel_id, embed, files, origin, outbox)
                        .await;
            } else {
                let _ = log_message_event_to_channel(
                    ctx,
                    log_channel_id,
                    embed,
                    vec![],
                    origin,
                    outbox,
                )
                .await;
            }

            let cached = CachedMessage {
                author_id,
                author_tag: author_name,
                author_avatar_url: author_avatar,
                content: after,
                embeds: after_embeds,
                is_bot,
            };

            insert_cache(data, event.id, cached).await;
        }

        serenity::FullEvent::VoiceStateUpdate { old, new } => {
            let user_id = new.user_id;
            let old_channel = old.as_ref().and_then(|s| s.channel_id);
            let new_channel = new.channel_id;

            let member = if let Some(guild_id) = new.guild_id {
                guild_id.member(&ctx.http, user_id).await.ok()
            } else {
                None
            };

            let author_name = member
                .as_ref()
                .map(|m| m.user.name.clone())
                .unwrap_or_else(|| format!("User {}", user_id.get()));

            let author_avatar = member.as_ref().and_then(|m| m.user.avatar_url());

            if old_channel != new_channel {
                let title = if old_channel.is_none() && new_channel.is_some() {
                    "Voice Joined"
                } else if old_channel.is_some() && new_channel.is_none() {
                    "Voice Left"
                } else {
                    "Voice Moved"
                };

                let embed = CreateEmbed::new()
                    .author(build_author(&author_name, author_avatar.as_deref()))
                    .title(title)
                    .color(Colour::BLUE)
                    .field("Member", format!("<@{}>", user_id.get()), true)
                    .field("User ID", format!("`{}`", user_id.get()), true)
                    .field("Before", format_voice_channel(old_channel), false)
                    .field("After", format_voice_channel(new_channel), false)
                    .field("State", voice_state_flags(new), false)
                    .footer(build_log_footer())
                    .timestamp(serenity::Timestamp::now());

                let _ = log_to_channel(ctx, log_channel_id, embed).await;
                return Ok(());
            }

            let changes = describe_voice_state_changes(old.as_ref(), new);

            if changes.is_empty() {
                return Ok(());
            }

            let embed = CreateEmbed::new()
                .author(build_author(&author_name, author_avatar.as_deref()))
                .title("Voice Status Updated")
                .color(Colour::from_rgb(0, 170, 170))
                .field("Member", format!("<@{}>", user_id.get()), true)
                .field("User ID", format!("`{}`", user_id.get()), true)
                .field("Channel", format_voice_channel(new_channel), false)
                .field("Changes", changes.join("\n"), false)
                .footer(build_log_footer())
                .timestamp(serenity::Timestamp::now());

            let _ = log_to_channel(ctx, log_channel_id, embed).await;
        }

        serenity::FullEvent::ChannelCreate { channel } => {
            let embed = CreateEmbed::new()
                .title("Channel Created")
                .color(Colour::DARK_GREEN)
                .field(
                    "Channel",
                    format!("<#{}> (`{}`)", channel.id.get(), channel.id.get()),
                    false,
                )
                .field("Name", channel.name.clone(), true)
                .field("Type", channel_kind_name(channel.kind), true)
                .field(
                    "Category",
                    match channel.parent_id {
                        Some(id) => format!("<#{}> (`{}`)", id.get(), id.get()),
                        None => "*None*".to_string(),
                    },
                    false,
                )
                .field("NSFW", if channel.nsfw { "Yes" } else { "No" }, true)
                .field("Topic", option_string(channel.topic.clone()), false)
                .footer(build_log_footer())
                .timestamp(serenity::Timestamp::now());

            let _ = log_to_channel_best_effort(ctx, log_channel_id, embed).await;
        }

        serenity::FullEvent::ChannelDelete {
            channel,
            messages: _,
        } => {
            let embed = CreateEmbed::new()
                .title("Channel Deleted")
                .color(Colour::DARK_RED)
                .field("Channel ID", format!("`{}`", channel.id.get()), true)
                .field("Name", channel.name.clone(), true)
                .field("Type", channel_kind_name(channel.kind), true)
                .field(
                    "Category",
                    match channel.parent_id {
                        Some(id) => format!("<#{}> (`{}`)", id.get(), id.get()),
                        None => "*None*".to_string(),
                    },
                    false,
                )
                .field("NSFW", if channel.nsfw { "Yes" } else { "No" }, true)
                .field("Topic", option_string(channel.topic.clone()), false)
                .footer(build_log_footer())
                .timestamp(serenity::Timestamp::now());

            let _ = log_to_channel_best_effort(ctx, log_channel_id, embed).await;
        }

        serenity::FullEvent::ChannelUpdate { old, new } => {
            let old_name = old
                .as_ref()
                .map(|c| c.name.clone())
                .unwrap_or_else(|| "*Unknown*".to_string());
            let new_name = new.name.clone();

            let old_kind = old
                .as_ref()
                .map(|c| channel_kind_name(c.kind).to_string())
                .unwrap_or_else(|| "*Unknown*".to_string());
            let new_kind = channel_kind_name(new.kind).to_string();

            let old_topic = old.as_ref().and_then(|c| c.topic.clone());
            let new_topic = new.topic.clone();

            let old_nsfw = old.as_ref().map(|c| c.nsfw).unwrap_or(false);
            let new_nsfw = new.nsfw;

            let old_parent = old.as_ref().and_then(|c| c.parent_id);
            let new_parent = new.parent_id;

            let embed = CreateEmbed::new()
                .title("Channel Updated")
                .color(Colour::ORANGE)
                .field(
                    "Channel",
                    format!("<#{}> (`{}`)", new.id.get(), new.id.get()),
                    false,
                )
                .field("Name Before", old_name, true)
                .field("Name After", new_name, true)
                .field("Type Before", old_kind, true)
                .field("Type After", new_kind, true)
                .field("Topic Before", option_string(old_topic), false)
                .field("Topic After", option_string(new_topic), false)
                .field("NSFW Before", if old_nsfw { "Yes" } else { "No" }, true)
                .field("NSFW After", if new_nsfw { "Yes" } else { "No" }, true)
                .field(
                    "Category Before",
                    match old_parent {
                        Some(id) => format!("<#{}> (`{}`)", id.get(), id.get()),
                        None => "*None*".to_string(),
                    },
                    false,
                )
                .field(
                    "Category After",
                    match new_parent {
                        Some(id) => format!("<#{}> (`{}`)", id.get(), id.get()),
                        None => "*None*".to_string(),
                    },
                    false,
                )
                .footer(build_log_footer())
                .timestamp(serenity::Timestamp::now());

            let _ = log_to_channel_best_effort(ctx, log_channel_id, embed).await;
        }

        serenity::FullEvent::GuildRoleCreate { new } => {
            let embed = CreateEmbed::new()
                .title("Role Created")
                .color(Colour::DARK_GREEN)
                .field("Role", format!("<@&{}>", new.id.get()), true)
                .field("Role ID", format!("`{}`", new.id.get()), true)
                .field("Name", new.name.clone(), true)
                .field("Color", format!("`#{:06X}`", new.colour.0), true)
                .field("Hoisted", if new.hoist { "Yes" } else { "No" }, true)
                .field(
                    "Mentionable",
                    if new.mentionable { "Yes" } else { "No" },
                    true,
                )
                .field(
                    "Permissions",
                    format!("`{}`", new.permissions.bits()),
                    false,
                )
                .footer(build_log_footer())
                .timestamp(serenity::Timestamp::now());

            let _ = log_to_channel(ctx, log_channel_id, embed).await;
        }

        serenity::FullEvent::GuildRoleDelete {
            guild_id: _,
            removed_role_id,
            removed_role_data_if_available,
        } => {
            let role_name = removed_role_data_if_available
                .as_ref()
                .map(|r| r.name.clone())
                .unwrap_or_else(|| "*Unknown*".to_string());

            let role_color = removed_role_data_if_available
                .as_ref()
                .map(|r| format!("`#{:06X}`", r.colour.0))
                .unwrap_or_else(|| "*Unknown*".to_string());

            let embed = CreateEmbed::new()
                .title("Role Deleted")
                .color(Colour::DARK_RED)
                .field("Role ID", format!("`{}`", removed_role_id.get()), true)
                .field("Name", role_name, true)
                .field("Color", role_color, true)
                .field(
                    "Mentionable",
                    removed_role_data_if_available
                        .as_ref()
                        .map(|r| if r.mentionable { "Yes" } else { "No" })
                        .unwrap_or("*Unknown*"),
                    true,
                )
                .field(
                    "Hoisted",
                    removed_role_data_if_available
                        .as_ref()
                        .map(|r| if r.hoist { "Yes" } else { "No" })
                        .unwrap_or("*Unknown*"),
                    true,
                )
                .field(
                    "Permissions",
                    removed_role_data_if_available
                        .as_ref()
                        .map(|r| format!("`{}`", r.permissions.bits()))
                        .unwrap_or_else(|| "*Unknown*".to_string()),
                    false,
                )
                .footer(build_log_footer())
                .timestamp(serenity::Timestamp::now());

            let _ = log_to_channel(ctx, log_channel_id, embed).await;
        }

        serenity::FullEvent::GuildRoleUpdate {
            old_data_if_available,
            new,
        } => {
            let old_name = old_data_if_available
                .as_ref()
                .map(|r| r.name.clone())
                .unwrap_or_else(|| "*Unknown*".to_string());

            let old_color = old_data_if_available
                .as_ref()
                .map(|r| format!("`#{:06X}`", r.colour.0))
                .unwrap_or_else(|| "*Unknown*".to_string());

            let old_hoist = old_data_if_available
                .as_ref()
                .map(|r| r.hoist)
                .unwrap_or(false);
            let old_mentionable = old_data_if_available
                .as_ref()
                .map(|r| r.mentionable)
                .unwrap_or(false);

            let old_permissions = old_data_if_available
                .as_ref()
                .map(|r| format!("`{}`", r.permissions.bits()))
                .unwrap_or_else(|| "*Unknown*".to_string());

            let embed = CreateEmbed::new()
                .title("Role Updated")
                .color(Colour::ORANGE)
                .field("Role", format!("<@&{}>", new.id.get()), true)
                .field("Role ID", format!("`{}`", new.id.get()), true)
                .field("Name Before", old_name, true)
                .field("Name After", new.name.clone(), true)
                .field("Color Before", old_color, true)
                .field("Color After", format!("`#{:06X}`", new.colour.0), true)
                .field("Hoisted Before", if old_hoist { "Yes" } else { "No" }, true)
                .field("Hoisted After", if new.hoist { "Yes" } else { "No" }, true)
                .field(
                    "Mentionable Before",
                    if old_mentionable { "Yes" } else { "No" },
                    true,
                )
                .field(
                    "Mentionable After",
                    if new.mentionable { "Yes" } else { "No" },
                    true,
                )
                .field("Permissions Before", old_permissions, false)
                .field(
                    "Permissions After",
                    format!("`{}`", new.permissions.bits()),
                    false,
                )
                .footer(build_log_footer())
                .timestamp(serenity::Timestamp::now());

            let _ = log_to_channel(ctx, log_channel_id, embed).await;
        }

        serenity::FullEvent::GuildMemberAddition { new_member } => {
            let avatar = new_member.user.avatar_url();
            let embed = CreateEmbed::new()
                .author(build_author(
                    &format_user_label(&new_member.user),
                    avatar.as_deref(),
                ))
                .title("Member Joined")
                .color(Colour::DARK_GREEN)
                .field("Member", format!("<@{}>", new_member.user.id.get()), true)
                .field("User ID", format!("`{}`", new_member.user.id.get()), true)
                .footer(build_log_footer())
                .timestamp(serenity::Timestamp::now());

            let _ = log_to_channel(ctx, log_channel_id, embed).await;
        }

        serenity::FullEvent::GuildMemberUpdate {
            old_if_available,
            new,
            event,
        } => {
            let user_id = event.user.id;

            let old_nick = old_if_available.as_ref().and_then(|m| m.nick.clone());
            let new_nick = new
                .as_ref()
                .and_then(|m| m.nick.clone())
                .or_else(|| event.nick.clone());

            let old_roles = old_if_available
                .as_ref()
                .map(|m| m.roles.clone())
                .unwrap_or_default();

            let new_roles = new
                .as_ref()
                .map(|m| m.roles.clone())
                .unwrap_or_else(|| event.roles.clone());

            let old_pending = old_if_available
                .as_ref()
                .map(|m| m.pending)
                .unwrap_or(false);
            let new_pending = new.as_ref().map(|m| m.pending).unwrap_or(event.pending);

            let old_timeout = old_if_available
                .as_ref()
                .and_then(|m| m.communication_disabled_until);

            let new_timeout = new
                .as_ref()
                .and_then(|m| m.communication_disabled_until)
                .or(event.communication_disabled_until);

            let display_name = new
                .as_ref()
                .map(|m| m.user.name.clone())
                .unwrap_or_else(|| event.user.name.clone());

            let avatar = new
                .as_ref()
                .and_then(|m| m.user.avatar_url())
                .or_else(|| event.user.avatar_url());

            let added_roles: Vec<serenity::RoleId> = new_roles
                .iter()
                .filter(|role| !old_roles.contains(role))
                .copied()
                .collect();

            let removed_roles: Vec<serenity::RoleId> = old_roles
                .iter()
                .filter(|role| !new_roles.contains(role))
                .copied()
                .collect();

            let role_change_actor = if !added_roles.is_empty() || !removed_roles.is_empty() {
                find_recent_member_role_update_actor(ctx, event.guild_id, user_id).await
            } else {
                None
            };

            let mut embed = CreateEmbed::new()
                .author(build_author(&display_name, avatar.as_deref()))
                .title("Member Updated")
                .color(Colour::ORANGE)
                .field("Member", format!("<@{}>", user_id.get()), true)
                .field("User ID", format!("`{}`", user_id.get()), true)
                .field("Nickname Before", format_optional_text(old_nick), true)
                .field("Nickname After", format_optional_text(new_nick), true)
                .field("Roles Before", format_role_list(&old_roles), false)
                .field("Roles After", format_role_list(&new_roles), false);

            if !added_roles.is_empty() {
                embed = embed.field("Role Added", format_role_list(&added_roles), false);
            }

            if !removed_roles.is_empty() {
                embed = embed.field("Role Removed", format_role_list(&removed_roles), false);
            }

            if let Some(actor) = role_change_actor {
                let executor_id = actor
                    .moderator
                    .trim_start_matches("<@")
                    .trim_start_matches('!')
                    .trim_end_matches('>')
                    .parse::<u64>()
                    .unwrap_or(0);

                embed = embed
                    .field("Executor", actor.moderator, true)
                    .field("Target", format!("<@{}>", user_id.get()), true)
                    .field(
                        "ID",
                        format_user_id_codeblock(executor_id, user_id.get()),
                        false,
                    );
            }

            embed = embed
                .field(
                    "Pending Before",
                    if old_pending { "Yes" } else { "No" },
                    true,
                )
                .field(
                    "Pending After",
                    if new_pending { "Yes" } else { "No" },
                    true,
                )
                .field(
                    "Timeout Before",
                    old_timeout
                        .map(|t| t.to_string())
                        .unwrap_or_else(|| "*None*".to_string()),
                    false,
                )
                .field(
                    "Timeout After",
                    new_timeout
                        .map(|t| t.to_string())
                        .unwrap_or_else(|| "*None*".to_string()),
                    false,
                )
                .footer(build_log_footer())
                .timestamp(serenity::Timestamp::now());

            let _ = log_to_channel(ctx, log_channel_id, embed).await;
        }

        serenity::FullEvent::GuildMemberRemoval {
            guild_id,
            user,
            member_data_if_available: _,
        } => {
            let avatar = user.avatar_url();

            sleep(Duration::from_millis(2000)).await;

            if let Some(info) = find_recent_audit_actor_with_retry(
                ctx,
                *guild_id,
                user.id,
                Action::Member(MemberAction::BanAdd),
            )
            .await
            {
                let executor_id = info
                    .moderator
                    .trim_start_matches("<@")
                    .trim_start_matches('!')
                    .trim_end_matches('>')
                    .parse::<u64>()
                    .unwrap_or(0);

                let embed = CreateEmbed::new()
                    .author(build_author(&format_user_label(user), avatar.as_deref()))
                    .title("Member Banned")
                    .color(Colour::from_rgb(180, 32, 42))
                    .field("Member", format!("<@{}>", user.id.get()), true)
                    .field("User ID", format!("`{}`", user.id.get()), true)
                    .field("Moderator", info.moderator, false)
                    .field(
                        "ID",
                        format_user_id_codeblock(executor_id, user.id.get()),
                        false,
                    )
                    .field(
                        "Reason",
                        info.reason
                            .unwrap_or_else(|| "*No reason provided*".to_string()),
                        false,
                    )
                    .footer(build_log_footer())
                    .timestamp(serenity::Timestamp::now());

                let _ = log_to_channel(ctx, log_channel_id, embed).await;
                return Ok(());
            }

            if let Some(info) = find_recent_audit_actor_with_retry(
                ctx,
                *guild_id,
                user.id,
                Action::Member(MemberAction::Kick),
            )
            .await
            {
                let executor_id = info
                    .moderator
                    .trim_start_matches("<@")
                    .trim_start_matches('!')
                    .trim_end_matches('>')
                    .parse::<u64>()
                    .unwrap_or(0);

                let embed = CreateEmbed::new()
                    .author(build_author(&format_user_label(user), avatar.as_deref()))
                    .title("Member Kicked")
                    .color(Colour::RED)
                    .field("Member", format!("<@{}>", user.id.get()), true)
                    .field("User ID", format!("`{}`", user.id.get()), true)
                    .field("Moderator", info.moderator, false)
                    .field(
                        "ID",
                        format_user_id_codeblock(executor_id, user.id.get()),
                        false,
                    )
                    .field(
                        "Reason",
                        info.reason
                            .unwrap_or_else(|| "*No reason provided*".to_string()),
                        false,
                    )
                    .footer(build_log_footer())
                    .timestamp(serenity::Timestamp::now());

                let _ = log_to_channel(ctx, log_channel_id, embed).await;
                return Ok(());
            }

            let embed = CreateEmbed::new()
                .author(build_author(&format_user_label(user), avatar.as_deref()))
                .title("Member Left")
                .color(Colour::DARK_GREY)
                .field("Member", format!("<@{}>", user.id.get()), true)
                .field("User ID", format!("`{}`", user.id.get()), true)
                .footer(build_log_footer())
                .timestamp(serenity::Timestamp::now());

            let _ = log_to_channel(ctx, log_channel_id, embed).await;
        }

        serenity::FullEvent::InviteCreate { data } => {
            let embed = CreateEmbed::new()
                .title("Invite Created")
                .color(Colour::DARK_GREEN)
                .field("Code", format!("`{}`", data.code), true)
                .field(
                    "Channel",
                    format!("<#{}> (`{}`)", data.channel_id.get(), data.channel_id.get()),
                    false,
                )
                .field(
                    "Inviter",
                    data.inviter
                        .as_ref()
                        .map(|u| format!("<@{}> (`{}`)", u.id.get(), u.id.get()))
                        .unwrap_or_else(|| "*Unknown*".to_string()),
                    false,
                )
                .field("Temporary", if data.temporary { "Yes" } else { "No" }, true)
                .field("Max Uses", format_invite_max_uses(data.max_uses), true)
                .field("Max Age", format_invite_max_age(data.max_age), true)
                .footer(build_log_footer())
                .timestamp(serenity::Timestamp::now());

            let _ = log_to_channel_best_effort(ctx, log_channel_id, embed).await;
        }

        serenity::FullEvent::InviteDelete { data } => {
            let embed = CreateEmbed::new()
                .title("Invite Deleted")
                .color(Colour::DARK_RED)
                .field("Code", format!("`{}`", data.code), true)
                .field(
                    "Channel",
                    format!("<#{}> (`{}`)", data.channel_id.get(), data.channel_id.get()),
                    false,
                )
                .footer(build_log_footer())
                .timestamp(serenity::Timestamp::now());

            let _ = log_to_channel_best_effort(ctx, log_channel_id, embed).await;
        }

        serenity::FullEvent::GuildBanAddition {
            guild_id,
            banned_user,
        } => {
            let avatar = banned_user.avatar_url();

            let audit = find_recent_audit_actor_with_retry(
                ctx,
                *guild_id,
                banned_user.id,
                Action::Member(MemberAction::BanAdd),
            )
            .await;

            let executor_id = audit
                .as_ref()
                .and_then(|a| {
                    a.moderator
                        .trim_start_matches("<@")
                        .trim_start_matches('!')
                        .trim_end_matches('>')
                        .parse::<u64>()
                        .ok()
                })
                .unwrap_or(0);

            let embed = CreateEmbed::new()
                .author(build_author(
                    &format_user_label(banned_user),
                    avatar.as_deref(),
                ))
                .title("Member Banned")
                .color(Colour::from_rgb(180, 32, 42))
                .field("Member", format!("<@{}>", banned_user.id.get()), true)
                .field("User ID", format!("`{}`", banned_user.id.get()), true)
                .field(
                    "Moderator",
                    audit
                        .as_ref()
                        .map(|a| a.moderator.clone())
                        .unwrap_or_else(|| "Unknown".to_string()),
                    false,
                )
                .field(
                    "ID",
                    format_user_id_codeblock(executor_id, banned_user.id.get()),
                    false,
                )
                .field(
                    "Reason",
                    audit
                        .and_then(|a| a.reason)
                        .unwrap_or_else(|| "*No reason provided*".to_string()),
                    false,
                )
                .footer(build_log_footer())
                .timestamp(serenity::Timestamp::now());

            let _ = log_to_channel(ctx, log_channel_id, embed).await;
        }

        serenity::FullEvent::GuildBanRemoval {
            guild_id,
            unbanned_user,
        } => {
            let avatar = unbanned_user.avatar_url();

            let audit = find_recent_audit_actor_with_retry(
                ctx,
                *guild_id,
                unbanned_user.id,
                Action::Member(MemberAction::BanRemove),
            )
            .await;

            let executor_id = audit
                .as_ref()
                .and_then(|a| {
                    a.moderator
                        .trim_start_matches("<@")
                        .trim_start_matches('!')
                        .trim_end_matches('>')
                        .parse::<u64>()
                        .ok()
                })
                .unwrap_or(0);

            let embed = CreateEmbed::new()
                .author(build_author(
                    &format_user_label(unbanned_user),
                    avatar.as_deref(),
                ))
                .title("Member Unbanned")
                .color(Colour::DARK_GREEN)
                .field("Member", format!("<@{}>", unbanned_user.id.get()), true)
                .field("User ID", format!("`{}`", unbanned_user.id.get()), true)
                .field(
                    "Moderator",
                    audit
                        .as_ref()
                        .map(|a| a.moderator.clone())
                        .unwrap_or_else(|| "Unknown".to_string()),
                    false,
                )
                .field(
                    "ID",
                    format_user_id_codeblock(executor_id, unbanned_user.id.get()),
                    false,
                )
                .field(
                    "Reason",
                    audit
                        .and_then(|a| a.reason)
                        .unwrap_or_else(|| "*No reason provided*".to_string()),
                    false,
                )
                .footer(build_log_footer())
                .timestamp(serenity::Timestamp::now());

            let _ = log_to_channel(ctx, log_channel_id, embed).await;
        }

        serenity::FullEvent::GuildEmojisUpdate {
            guild_id,
            current_state,
        } => {
            let emoji_count = current_state.len();

            let emoji_preview = current_state
                .values()
                .take(20)
                .map(|emoji| format!(":{}: (`{}`)", emoji.name, emoji.id.get()))
                .collect::<Vec<_>>()
                .join(", ");

            let embed = CreateEmbed::new()
                .title("Guild Emojis Updated")
                .color(Colour::ORANGE)
                .field("Guild ID", format!("`{}`", guild_id.get()), true)
                .field("Emoji Count", format!("`{}`", emoji_count), true)
                .field(
                    "Current Emojis",
                    if emoji_preview.is_empty() {
                        "*No emojis present*".to_string()
                    } else {
                        truncate_for_embed(&emoji_preview, 1000)
                    },
                    false,
                )
                .footer(build_log_footer())
                .timestamp(serenity::Timestamp::now());

            let _ = log_to_channel(ctx, log_channel_id, embed).await;
        }

        serenity::FullEvent::AutoModRuleCreate { rule } => {
            let embed = CreateEmbed::new()
                .title("AutoMod Rule Created")
                .color(Colour::DARK_GREEN)
                .field("Rule Name", rule.name.clone(), true)
                .field("Rule ID", format!("`{}`", rule.id.get()), true)
                .field("Guild ID", format!("`{}`", rule.guild_id.get()), true)
                .field(
                    "Creator",
                    format!("<@{}> (`{}`)", rule.creator_id.get(), rule.creator_id.get()),
                    false,
                )
                .field(
                    "Event Type",
                    format_automod_event_type(rule.event_type),
                    true,
                )
                .field(
                    "Trigger",
                    truncate_for_embed(&format_automod_trigger(rule), 1000),
                    false,
                )
                .field("Enabled", if rule.enabled { "Yes" } else { "No" }, true)
                .field("Actions", format_automod_action_count(&rule.actions), true)
                .field("Exempt Roles", format_role_list(&rule.exempt_roles), false)
                .field(
                    "Exempt Channels",
                    if rule.exempt_channels.is_empty() {
                        "*None*".to_string()
                    } else {
                        rule.exempt_channels
                            .iter()
                            .map(|id| format!("<#{}>", id.get()))
                            .collect::<Vec<_>>()
                            .join(", ")
                    },
                    false,
                )
                .footer(build_log_footer())
                .timestamp(serenity::Timestamp::now());

            let _ = log_to_channel_best_effort(ctx, log_channel_id, embed).await;
        }

        serenity::FullEvent::AutoModRuleUpdate { rule } => {
            let embed = CreateEmbed::new()
                .title("AutoMod Rule Updated")
                .color(Colour::ORANGE)
                .field("Rule Name", rule.name.clone(), true)
                .field("Rule ID", format!("`{}`", rule.id.get()), true)
                .field("Guild ID", format!("`{}`", rule.guild_id.get()), true)
                .field(
                    "Creator",
                    format!("<@{}> (`{}`)", rule.creator_id.get(), rule.creator_id.get()),
                    false,
                )
                .field(
                    "Event Type",
                    format_automod_event_type(rule.event_type),
                    true,
                )
                .field(
                    "Trigger",
                    truncate_for_embed(&format_automod_trigger(rule), 1000),
                    false,
                )
                .field("Enabled", if rule.enabled { "Yes" } else { "No" }, true)
                .field("Actions", format_automod_action_count(&rule.actions), true)
                .field("Exempt Roles", format_role_list(&rule.exempt_roles), false)
                .field(
                    "Exempt Channels",
                    if rule.exempt_channels.is_empty() {
                        "*None*".to_string()
                    } else {
                        rule.exempt_channels
                            .iter()
                            .map(|id| format!("<#{}>", id.get()))
                            .collect::<Vec<_>>()
                            .join(", ")
                    },
                    false,
                )
                .footer(build_log_footer())
                .timestamp(serenity::Timestamp::now());

            let _ = log_to_channel_best_effort(ctx, log_channel_id, embed).await;
        }

        serenity::FullEvent::AutoModRuleDelete { rule } => {
            let embed = CreateEmbed::new()
                .title("AutoMod Rule Deleted")
                .color(Colour::DARK_RED)
                .field("Rule Name", rule.name.clone(), true)
                .field("Rule ID", format!("`{}`", rule.id.get()), true)
                .field("Guild ID", format!("`{}`", rule.guild_id.get()), true)
                .field(
                    "Creator",
                    format!("<@{}> (`{}`)", rule.creator_id.get(), rule.creator_id.get()),
                    false,
                )
                .field(
                    "Event Type",
                    format_automod_event_type(rule.event_type),
                    true,
                )
                .field(
                    "Trigger",
                    truncate_for_embed(&format_automod_trigger(rule), 1000),
                    false,
                )
                .field("Enabled", if rule.enabled { "Yes" } else { "No" }, true)
                .field("Actions", format_automod_action_count(&rule.actions), true)
                .footer(build_log_footer())
                .timestamp(serenity::Timestamp::now());

            let _ = log_to_channel_best_effort(ctx, log_channel_id, embed).await;
        }

        _ => {}
    }

    Ok(())
}

#[poise::command(slash_command, guild_only, rename = "ticket-panel-post")]
async fn ticket_panel_post(
    ctx: Context<'_>,
    #[description = "Channel to post the ticket panel in"] channel: serenity::GuildChannel,
) -> Result<(), Error> {
    tickets::runtime::publish(ctx, channel).await
}

#[poise::command(slash_command, guild_only, rename = "ticket-close")]
async fn ticket_close(ctx: Context<'_>) -> Result<(), Error> {
    tickets::runtime_close::close(ctx).await
}

#[poise::command(slash_command, guild_only, rename = "ticket-recover")]
async fn ticket_recover(
    ctx: Context<'_>,
    #[description = "Ticket id"] ticket_id: i64,
    #[description = "status, attach or release"] action: String,
    #[description = "Channel id (attach only)"] channel: Option<u64>,
    #[description = "Explicit confirmation for attach/release"] confirm: Option<bool>,
    #[description = "Audit reason for attach/release"] reason: Option<String>,
) -> Result<(), Error> {
    tickets::runtime_close::recover(
        ctx,
        ticket_id,
        action,
        channel,
        confirm.unwrap_or(false),
        reason,
    )
    .await
}

#[poise::command(slash_command, guild_only, rename = "ticket-archives")]
async fn ticket_archives(
    ctx: Context<'_>,
    #[description = "list, show, health, orphans, retention or restore"] action: String,
    #[description = "Opaque archive ID (show or restore)"] id: Option<String>,
    #[description = "Number of rows to skip (list or health)"] offset: Option<u32>,
) -> Result<(), Error> {
    tickets::runtime_archives::command(ctx, &action, id.as_deref(), offset.unwrap_or(0) as usize)
        .await
}

fn configured_commands(enabled: bool) -> Vec<poise::Command<Data, Error>> {
    let mut commands = vec![age_verified(), reactionrole()];
    if enabled {
        commands.push(ticket_panel_post());
        commands.push(ticket_close());
        commands.push(ticket_recover());
        commands.push(ticket_archives());
    }
    commands
}

/// Adds the commands of the optional features that are on. With every feature off the list is
/// returned as it came in.
fn with_optional_commands(
    mut commands: Vec<poise::Command<Data, Error>>,
    safeword: bool,
) -> Vec<poise::Command<Data, Error>> {
    if safeword {
        commands.push(safeword::slash::safeword());
    }
    commands
}

/// Adds `/embed` when the plan has the managed embed posts. With embeds off the list is
/// returned as it came in.
fn with_embed_command(
    mut commands: Vec<poise::Command<Data, Error>>,
    embeds: bool,
) -> Vec<poise::Command<Data, Error>> {
    if embeds {
        commands.push(embeds::discord::embed());
    }
    commands
}

#[tokio::main]
async fn main() -> Result<(), Error> {
    let pilot = std::env::args_os().skip(1).any(|a| a == "--shadow-pilot");
    let Some(loaded) = shadow_entry::before_setup(
        if pilot {
            shadow_entry::Entry::Dedicated
        } else {
            shadow_entry::Entry::Ordinary
        },
        app_config::startup::load(),
    )?
    else {
        return Ok(());
    };
    let config = Arc::new(Config::from_lookup(&loaded.lookup())?);
    let token = config.discord_token.clone();
    // The optional features that are on, read once from the layered settings. With every
    // `*_MODE` key unset the plan is empty.
    let plan = Arc::new(features::plan_features(&loaded.lookup(), &config));
    // The logger routing shadow observer (W8-LG-B): gated plan only, no sender.
    let log_routing = features::compose_log_routing_observer(&loaded.lookup(), &config);
    let migration_approvals = loaded.lookup()("MIGRATION_APPROVALS");
    let migration_backup_verified = loaded.lookup()("MIGRATION_BACKUP_VERIFIED");
    // Filled by `setup` once the feature registry is built, so shutdown can stop its runner.
    let features_slot: Arc<std::sync::OnceLock<Arc<AppFeatures>>> =
        Arc::new(std::sync::OnceLock::new());

    let intents = serenity::GatewayIntents::GUILDS
        | serenity::GatewayIntents::GUILD_MEMBERS
        | serenity::GatewayIntents::GUILD_MESSAGES
        | serenity::GatewayIntents::GUILD_MESSAGE_REACTIONS
        | serenity::GatewayIntents::MESSAGE_CONTENT
        | serenity::GatewayIntents::GUILD_MODERATION
        | serenity::GatewayIntents::GUILD_VOICE_STATES
        | serenity::GatewayIntents::AUTO_MODERATION_CONFIGURATION;

    let framework = poise::Framework::builder()
        .options(poise::FrameworkOptions {
            commands: framework_commands(config.tickets.is_some(), &plan),
            // poise 0.7 passes (framework, event); the serenity context and our Data live inside the
            // framework context, so adapt here and keep `event_handler` itself unchanged.
            event_handler: |framework, event| {
                let (ctx, data) = (framework.serenity_context, framework.user_data);
                Box::pin(event_handler(ctx, event, framework, data))
            },
            ..Default::default()
        })
        .setup({
            let config = config.clone();
            let features_slot = features_slot.clone();
            let plan = plan.clone();
            let log_routing = log_routing.clone();
            let migration_approvals = migration_approvals.clone();
            let migration_backup_verified = migration_backup_verified.clone();
            move |ctx, ready, framework| {
                let config = config.clone();
                let features_slot = features_slot.clone();
                let plan = plan.clone();
                let log_routing = log_routing.clone();
                let migration_approvals = migration_approvals.clone();
                let migration_backup_verified = migration_backup_verified.clone();
                Box::pin(async move {
                    println!("Bot is online as {}", ready.user.name);

                    poise::builtins::register_globally(ctx, &framework.options().commands).await?;

                    let rr_db = init_reaction_role_db(&config.reaction_role_db_path).await?;
                    let tickets=match &config.tickets {
                        Some(settings)=>Some(tickets::repository::Repository::open(&settings.db_path).await?),
                        None=>None,
                    };
                    if let (Some(settings), Some(repo)) = (&config.tickets, &tickets) {
                        // Reconciliation runs before opening could ever be approved; failure keeps opening gated.
                        match tickets::runtime_close::startup_reconcile(ctx, settings, repo).await {
                            Ok(r) => { tickets::runtime::record_reconcile(Some(&r)); println!("Ticket reconciliation: {} to recovery, {} closed by known absence, {} unresolved; opening permitted: {}", r.moved_to_recovery, r.closed_by_known_absence, r.unresolved, tickets::runtime::opening_permitted()) }
                            Err(_) => { tickets::runtime::record_reconcile(None); println!("Ticket reconciliation failed; opening remains gated.") }
                        }
                    }
                    if config.ticket_privacy_lockdown { println!("Ticket privacy lockdown: channel events in private ticket scope are skipped fail-closed; ticket opening remains gated."); }

                    let mut feature_settings = features::Settings::from_config_with_migration(
                        &config,
                        migration_approvals.as_deref(),
                        migration_backup_verified.as_deref(),
                    );
                    if let Some(path) = plan.log_outbox.as_ref().and_then(|outbox| outbox.ticket_path.as_ref()) {
                        feature_settings.reserved_db_paths.push(std::path::PathBuf::from(path));
                    }
                    println!("{}", feature_settings.summary());
                    for line in &plan.lines {
                        println!("{line}");
                    }
                    // Startup preflight (W3a): the bot's real permissions and role positions are
                    // checked for every planned feature and only the features that pass are
                    // built and started (`features::start_gated`, tested offline). With every
                    // feature off nothing is asked and nothing is printed. What is wired (the
                    // log exclusions, the legacy reaction arms) is still decided from `plan`.
                    let bot_user_id = ready.user.id.get();
                    let preflight_roles = roles::runtime::CachedRoleSource::new(
                        roles::runtime::SerenityCacheSource {
                            cache: ctx.cache.clone(),
                        },
                        roles::runtime::SerenityHttpSource {
                            http: ctx.http.clone(),
                        },
                    );
                    let preflight_facts = preflight_wiring::SerenityFacts {
                        http: ctx.http.clone(),
                    };
                    let read_template = |key: &str| {
                        welcome::discord::read_template_file(
                            std::path::Path::new(welcome::discord::TEMPLATE_DIR),
                            key,
                        )
                    };
                    let reaction = |lookup: Option<role_menus::reactions::SafewordLookup>| {
                        Arc::new(role_menus::reactions::SerenityReactionServices::new(
                            ctx.http.clone(),
                            ctx.cache.clone(),
                            rr_db.clone(),
                            config.staff_alert_channel_id,
                            lookup,
                        )) as Arc<dyn role_menus::reactions::ReactionServices>
                    };
                    let composed = features::start_gated(features::GatedStart {
                        plan: &plan,
                        bot_user_id,
                        http: ctx.http.clone(),
                        cache: ctx.cache.clone(),
                        facts: &preflight_facts,
                        roles: &preflight_roles,
                        store: safeword::discord::StoreSpec {
                            path: feature_settings.core_db_path.clone(),
                            reserved: feature_settings.reserved_db_paths.clone(),
                        },
                        protected_role_ids: config.protected_role_ids.clone(),
                        reaction: &reaction,
                        read_template: &read_template,
                    })
                    .await;
                    for line in &composed.lines {
                        println!("{line}");
                    }
                    let optional = composed.features;
                    let safeword = composed.safeword;
                    let embeds = composed.embeds;
                    let bump = composed.bump;
                    let features = Arc::new(
                        AppFeatures::start(
                            features::StartRequest {
                                features: optional,
                                settings: &feature_settings,
                            },
                            &features::TokioJobStarter,
                        )
                        .await,
                    );
                    for line in features.lines() {
                        println!("{line}");
                    }
                    let _ = features_slot.set(features.clone());
                    let mut wiring = app_wiring(
                        &plan,
                        &|name| features.is_active(name),
                        safeword,
                        embeds,
                        bump,
                        composed.log_outbox,
                    );
                    wiring.wired.log_routing = log_routing;

                    Ok(build_data(
                        config,
                        DataParts {
                            rr_db,
                            tickets,
                            features,
                            wiring,
                        },
                    ))
                })
            }
        })
        .build();

    let mut client = serenity::ClientBuilder::new(token, intents)
        .framework(framework)
        .await?;

    let outcome = client.start().await;
    // Stop the job runner (if one was started) before the process leaves.
    if let Some(features) = features_slot.get() {
        features.stop().await;
    }
    outcome?;

    Ok(())
}
