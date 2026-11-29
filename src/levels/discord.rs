//! Thin serenity adapters for the levels runtime (LV2).
//!
//! What lives here: [`SerenityMemberSource`] (the three member lookups over HTTP), the level-up
//! post ([`SerenityLevelUpPoster`] and the pure [`level_up_message`] builder with its allowed
//! mentions) and [`message_event`], which turns a serenity message into the runtime's
//! [`MessageEvent`].
//!
//! `message_event` reads only the author id, the guild id, the channel id and two flags
//! (bot, webhook). It does not touch `content`, an embed or an attachment, and the event type
//! has no field for them: the runtime is told that a message happened, nothing about what it
//! said.
//!
//! NOT here: the real [`super::runtime::RoleService`] (the wiring card composes the role
//! executor with it), the channel and parent lookups that build the privacy `ChannelFacts`
//! (the caller passes them in), and any registration or event hook.

use super::runtime::{
    BoxFuture, LevelUpPost, LevelUpPoster, LookupCode, MemberSource, MessageEvent, PostFailed,
};
use crate::privacy_scope::ChannelFacts;
use crate::roles::grant::{classify, FailCode, WriteError};
use crate::roles::runtime::map_serenity_error;
use poise::serenity_prelude as s;
use std::sync::Arc;

/// What a failed member fetch means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberLookup {
    /// Discord says the member (or user) does not exist in the guild: they left.
    Absent,
    /// Anything else: the answer is unknown, so the caller fails closed.
    Failed,
}

/// Classify the failure facts of a member fetch with the role executor's own table
/// ([`crate::roles::grant::classify`]): only a 404 carrying the unknown-member or unknown-user
/// api code means "left"; a bare 404 or any other status is unknown.
pub fn classify_member_error(error: &WriteError) -> MemberLookup {
    match classify(error) {
        FailCode::UnknownMember => MemberLookup::Absent,
        _ => MemberLookup::Failed,
    }
}

/// Member lookups over the Discord HTTP API.
pub struct SerenityMemberSource {
    http: Arc<s::http::Http>,
}

impl SerenityMemberSource {
    /// A source that fetches through `http`.
    pub fn new(http: Arc<s::http::Http>) -> Self {
        Self { http }
    }

    /// Fetch the member. `Ok(None)` means Discord says they are not in the guild; any other
    /// failure (and a zero id, which serenity cannot even represent) is `Unavailable`.
    async fn fetch(&self, guild: u64, user: u64) -> Result<Option<s::Member>, LookupCode> {
        if guild == 0 || user == 0 {
            return Err(LookupCode::Unavailable);
        }
        match self
            .http
            .get_member(s::GuildId::new(guild), s::UserId::new(user))
            .await
        {
            Ok(member) => Ok(Some(member)),
            Err(error) => match classify_member_error(&map_serenity_error(&error)) {
                MemberLookup::Absent => Ok(None),
                MemberLookup::Failed => Err(LookupCode::Unavailable),
            },
        }
    }
}

impl MemberSource for SerenityMemberSource {
    fn is_bot(&self, guild: u64, user: u64) -> BoxFuture<'_, Result<bool, LookupCode>> {
        Box::pin(async move {
            // A user who is not a member cannot be classified, so the answer is "unknown".
            match self.fetch(guild, user).await? {
                Some(member) => Ok(member.user.bot),
                None => Err(LookupCode::Unavailable),
            }
        })
    }

    fn is_member(&self, guild: u64, user: u64) -> BoxFuture<'_, Result<bool, LookupCode>> {
        Box::pin(async move { Ok(self.fetch(guild, user).await?.is_some()) })
    }

    fn roles_held(&self, guild: u64, user: u64) -> BoxFuture<'_, Result<Vec<u64>, LookupCode>> {
        Box::pin(async move {
            match self.fetch(guild, user).await? {
                Some(member) => Ok(member.roles.iter().map(|r| r.get()).collect()),
                None => Err(LookupCode::Unavailable),
            }
        })
    }
}

/// The message to send for a level-up: the fixed text, and an allowed-mentions block that
/// parses nothing and names the one member. `None` when the member id is zero (a serenity id
/// cannot be zero).
pub fn level_up_message(post: &LevelUpPost) -> Option<s::CreateMessage> {
    if post.user_id == 0 {
        return None;
    }
    let mentions = s::CreateAllowedMentions::new().users([s::UserId::new(post.user_id)]);
    Some(
        s::CreateMessage::new()
            .content(post.content.clone())
            .allowed_mentions(mentions),
    )
}

/// Posts level-up messages over the Discord HTTP API.
pub struct SerenityLevelUpPoster {
    http: Arc<s::http::Http>,
}

impl SerenityLevelUpPoster {
    /// A poster that sends through `http`.
    pub fn new(http: Arc<s::http::Http>) -> Self {
        Self { http }
    }
}

impl LevelUpPoster for SerenityLevelUpPoster {
    fn post<'a>(&'a self, post: &'a LevelUpPost) -> BoxFuture<'a, Result<(), PostFailed>> {
        Box::pin(async move {
            if post.channel_id == 0 {
                return Err(PostFailed);
            }
            let message = level_up_message(post).ok_or(PostFailed)?;
            s::ChannelId::new(post.channel_id)
                .send_message(&*self.http, message)
                .await
                .map(|_| ())
                .map_err(|_| PostFailed)
        })
    }
}

/// The runtime's event for a serenity message, or `None` when the message can never earn XP:
/// no guild, a bot or webhook author, or facts that do not describe this message's own guild
/// and channel. `facts` is built by the caller (channel and parent lookups).
pub fn message_event(message: &s::Message, facts: ChannelFacts) -> Option<MessageEvent> {
    if message.author.bot || message.webhook_id.is_some() {
        return None;
    }
    let guild = message.guild_id?.get();
    if facts.guild_id != Some(guild) || facts.channel_id != Some(message.channel_id.get()) {
        return None;
    }
    Some(MessageEvent {
        channel: facts,
        user_id: message.author.id.get(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::levels::runtime::level_up_text;
    use crate::privacy_scope::ParentResolution;
    use crate::roles::grant::{
        API_CODE_UNKNOWN_MEMBER, API_CODE_UNKNOWN_ROLE, API_CODE_UNKNOWN_USER,
    };

    const GUILD: u64 = 1_000_001;
    const CHANNEL: u64 = 3_000_001;
    const USER: u64 = 2_000_001;
    const CONTENT_SENTINEL: &str = "SECRET-MESSAGE-TEXT-4711";

    fn message(guild: Option<u64>, bot: bool, webhook: bool) -> s::Message {
        let mut json = serde_json::json!({
            "id": "9000000000000001",
            "channel_id": CHANNEL.to_string(),
            "author": {
                "id": USER.to_string(),
                "username": "synthetic",
                "discriminator": "0",
                "avatar": null,
                "bot": bot,
            },
            "content": CONTENT_SENTINEL,
            "timestamp": "2026-01-01T00:00:00.000000+00:00",
            "edited_timestamp": null,
            "tts": false,
            "mention_everyone": false,
            "mentions": [],
            "mention_roles": [],
            "attachments": [],
            "embeds": [],
            "pinned": false,
            "type": 0,
        });
        if let Some(g) = guild {
            json["guild_id"] = serde_json::json!(g.to_string());
        }
        if webhook {
            json["webhook_id"] = serde_json::json!("9000000000099");
        }
        serde_json::from_value(json).expect("the synthetic message deserialises")
    }

    fn facts(guild: Option<u64>, channel: Option<u64>) -> ChannelFacts {
        ChannelFacts {
            guild_id: guild,
            channel_id: channel,
            parent_id: ParentResolution::None,
            category_id: ParentResolution::None,
            old_parent_id: ParentResolution::None,
            new_parent_id: ParentResolution::None,
        }
    }

    #[test]
    fn a_guild_message_becomes_an_event_with_ids_only() {
        let msg = message(Some(GUILD), false, false);
        let event = message_event(&msg, facts(Some(GUILD), Some(CHANNEL))).expect("an event");
        assert_eq!(event.user_id, USER);
        assert_eq!(event.channel.guild_id, Some(GUILD));
        assert_eq!(event.channel.channel_id, Some(CHANNEL));
        let text = format!("{event:?}");
        assert!(
            !text.contains(CONTENT_SENTINEL),
            "the content is never carried: {text}"
        );
    }

    #[test]
    fn a_message_that_can_never_earn_xp_is_not_an_event() {
        let good = facts(Some(GUILD), Some(CHANNEL));
        assert!(
            message_event(&message(None, false, false), facts(None, Some(CHANNEL))).is_none(),
            "a DM"
        );
        assert!(
            message_event(&message(Some(GUILD), true, false), good.clone()).is_none(),
            "a bot"
        );
        assert!(
            message_event(&message(Some(GUILD), false, true), good.clone()).is_none(),
            "a webhook"
        );
        assert!(
            message_event(
                &message(Some(GUILD), false, false),
                facts(Some(GUILD + 1), Some(CHANNEL))
            )
            .is_none(),
            "facts for another guild"
        );
        assert!(
            message_event(
                &message(Some(GUILD), false, false),
                facts(Some(GUILD), Some(CHANNEL + 1))
            )
            .is_none(),
            "facts for another channel"
        );
        assert!(
            message_event(
                &message(Some(GUILD), false, false),
                facts(Some(GUILD), None)
            )
            .is_none(),
            "facts with no channel"
        );
    }

    #[test]
    fn the_level_up_message_mentions_only_the_member() {
        let post = LevelUpPost {
            channel_id: CHANNEL,
            user_id: USER,
            content: level_up_text(USER, 5),
        };
        let json = serde_json::to_value(level_up_message(&post).expect("a message")).unwrap();
        assert_eq!(json["content"], format!("<@{USER}> reached level 5."));
        let mentions = &json["allowed_mentions"];
        assert_eq!(
            mentions["parse"],
            serde_json::json!([]),
            "nothing is parsed from the text"
        );
        assert_eq!(mentions["users"], serde_json::json!([USER.to_string()]));
        assert!(mentions
            .get("roles")
            .is_none_or(|r| r == &serde_json::json!([])));
    }

    #[test]
    fn a_post_with_a_zero_id_builds_no_message_instead_of_panicking() {
        for (channel, user) in [(0, USER), (CHANNEL, 0)] {
            let post = LevelUpPost {
                channel_id: channel,
                user_id: user,
                content: "x".into(),
            };
            if channel == 0 {
                // The channel id is not part of the message body; the poster refuses it.
                assert!(level_up_message(&post).is_some());
            } else {
                assert!(level_up_message(&post).is_none());
            }
        }
    }

    #[test]
    fn only_an_unknown_member_api_code_means_the_member_left() {
        let err = |status, api_code| WriteError {
            status,
            api_code,
            retry_after_ms: None,
        };
        assert_eq!(
            classify_member_error(&err(404, Some(API_CODE_UNKNOWN_MEMBER))),
            MemberLookup::Absent
        );
        assert_eq!(
            classify_member_error(&err(404, Some(API_CODE_UNKNOWN_USER))),
            MemberLookup::Absent
        );
        for failed in [
            err(404, None),
            err(404, Some(API_CODE_UNKNOWN_ROLE)),
            err(403, Some(API_CODE_UNKNOWN_MEMBER)),
            err(429, None),
            err(500, None),
            err(0, None),
        ] {
            assert_eq!(
                classify_member_error(&failed),
                MemberLookup::Failed,
                "{failed:?}"
            );
        }
    }

    #[tokio::test]
    async fn zero_ids_fail_closed_before_any_request() {
        // The client has no route to Discord in a test: a zero id must not even get that far,
        // and serenity ids panic on zero, so the guard is the only thing between us and one.
        let source =
            SerenityMemberSource::new(Arc::new(s::http::Http::new("synthetic-test-token")));
        assert_eq!(source.is_bot(0, USER).await, Err(LookupCode::Unavailable));
        assert_eq!(
            source.is_member(GUILD, 0).await,
            Err(LookupCode::Unavailable)
        );
        assert_eq!(source.roles_held(0, 0).await, Err(LookupCode::Unavailable));
        let poster =
            SerenityLevelUpPoster::new(Arc::new(s::http::Http::new("synthetic-test-token")));
        let post = LevelUpPost {
            channel_id: 0,
            user_id: USER,
            content: "x".into(),
        };
        assert_eq!(poster.post(&post).await, Err(PostFailed));
        let post = LevelUpPost {
            channel_id: CHANNEL,
            user_id: 0,
            content: "x".into(),
        };
        assert_eq!(poster.post(&post).await, Err(PostFailed));
    }
}
