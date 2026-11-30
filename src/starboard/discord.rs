//! Serenity implementation of the board port. No Discord error crosses the port boundary.
use super::policy::{PostPlan, JUMP_URL_PREFIX, STAR};
use super::repository::Message;
use super::runtime::{Attempt, BoardPoster, PostFailure};
use serenity::all::{
    ChannelId, CreateAllowedMentions, CreateEmbed, CreateEmbedFooter, CreateMessage, EditMessage,
    Http, HttpError, Message as DiscordMessage, MessageId, UserId,
};
use std::sync::Arc;
use std::time::Duration;

/// Wiring supplies a fail-closed check for current View Channel and Read Message History
/// permissions. Discord can return an empty successful history page without the latter.
pub struct SerenityBoard<H> {
    http: Arc<Http>,
    channel: ChannelId,
    bot: UserId,
    history_allowed: H,
}

impl<H> SerenityBoard<H> {
    pub fn new(http: Arc<Http>, channel: ChannelId, bot: UserId, history_allowed: H) -> Self {
        Self {
            http,
            channel,
            bot,
            history_allowed,
        }
    }

    async fn edit_embed(&self, board: u64, count: u32) -> Result<(), PostFailure> {
        let id = MessageId::new(board);
        let msg = self
            .http
            .get_message(self.channel, id)
            .await
            .map_err(|e| existing_board_error(&e))?;
        if msg.author.id != self.bot || msg.webhook_id.is_some() {
            return Err(PostFailure::Forbidden);
        }
        let embed = msg
            .embeds
            .into_iter()
            .next()
            .ok_or(PostFailure::Transient)?;
        let edit = EditMessage::new()
            .embed(CreateEmbed::from(embed).title(format!("{STAR} {count}")))
            .allowed_mentions(CreateAllowedMentions::new());
        self.channel
            .edit_message(&self.http, id, edit)
            .await
            .map_err(|e| existing_board_error(&e))?;
        Ok(())
    }
}

fn from_status(status: Option<u16>) -> PostFailure {
    match status {
        // Serenity consumes Retry-After in its own limiter and doesn't expose it in
        // ErrorResponse. If a 429 reaches this layer, use the conservative capped wait.
        Some(429) => PostFailure::RateLimited(60),
        Some(401 | 403) => PostFailure::Forbidden,
        Some(404) => PostFailure::NotFound,
        _ => PostFailure::Transient,
    }
}

fn response(error: &serenity::Error) -> Option<&serenity::http::ErrorResponse> {
    match error {
        serenity::Error::Http(HttpError::UnsuccessfulRequest(res)) => Some(res),
        _ => None,
    }
}

fn classify(error: &serenity::Error) -> PostFailure {
    from_status(response(error).map(|res| res.status_code.as_u16()))
}

fn existing_board_error(error: &serenity::Error) -> PostFailure {
    if classify(error) == PostFailure::NotFound
        && !response(error).is_some_and(|res| res.error.code == 10008)
    {
        // Unknown channel or masked permissions cannot prove that the copy is gone.
        PostFailure::Transient
    } else {
        classify(error)
    }
}

fn build_post(plan: PostPlan) -> CreateMessage {
    let mut embed = CreateEmbed::new().title(plan.header);
    if !plan.body.is_empty() {
        embed = embed.description(plan.body);
    }
    if let Some(url) = plan.image_url {
        embed = embed.image(url);
    }
    if let Some(url) = plan.footer.url() {
        embed = embed.footer(CreateEmbedFooter::new(url));
    }
    CreateMessage::new()
        .embed(embed)
        .allowed_mentions(CreateAllowedMentions::new())
}

fn matches_source(footer: &str, source: Message) -> bool {
    footer
        == format!(
            "{JUMP_URL_PREFIX}{}/{}/{}",
            source.guild, source.channel, source.id
        )
}

fn reconcile_page(
    messages: &[DiscordMessage],
    bot: UserId,
    attempt: Attempt,
    limit: u8,
) -> Result<Option<u64>, PostFailure> {
    let window = messages.iter().take(usize::from(limit));
    if let Some(post) = window.clone().find(|msg| {
        msg.author.id == bot
            && msg.webhook_id.is_none()
            && msg.embeds.iter().any(|embed| {
                embed
                    .footer
                    .as_ref()
                    .is_some_and(|footer| matches_source(&footer.text, attempt.source))
            })
    }) {
        return Ok(Some(post.id.get()));
    }
    if messages.len() >= usize::from(limit)
        && window
            .map(|msg| msg.timestamp.unix_timestamp())
            .min()
            .is_some_and(|oldest| oldest >= attempt.at)
    {
        return Err(PostFailure::ReconcileGap);
    }
    Ok(None)
}

impl<H: Fn() -> bool + Sync> BoardPoster for SerenityBoard<H> {
    async fn post(&self, plan: PostPlan) -> Result<u64, PostFailure> {
        let post = tokio::time::timeout(
            Duration::from_secs(90),
            self.channel.send_message(&self.http, build_post(plan)),
        )
        .await
        .map_err(|_| PostFailure::Transient)?
        .map_err(|e| classify(&e))?;
        Ok(post.id.get())
    }

    async fn edit_count(&self, board: u64, count: u32) -> Result<(), PostFailure> {
        tokio::time::timeout(Duration::from_secs(25), self.edit_embed(board, count))
            .await
            .map_err(|_| PostFailure::Transient)?
    }

    async fn delete(&self, board: u64) -> Result<(), PostFailure> {
        self.channel
            .delete_message(&self.http, MessageId::new(board))
            .await
            .map_err(|e| existing_board_error(&e))
    }

    async fn find_post_for_source(
        &self,
        source_message: Attempt,
        limit: u8,
    ) -> Result<Option<u64>, PostFailure> {
        if !(self.history_allowed)() {
            return Err(PostFailure::Forbidden);
        }
        let limit = limit.clamp(1, 100);
        let messages = self
            .http
            .get_messages(self.channel, None, Some(limit))
            .await
            .map_err(|e| classify(&e))?;
        if !(self.history_allowed)() {
            return Err(PostFailure::Forbidden);
        }
        reconcile_page(&messages, self.bot, source_message, limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::starboard::policy::{render_post, AttachmentFacts, SourceFacts};

    #[test]
    fn embed_preserves_plan_with_mentions_disabled() {
        let jump = "https://discord.com/channels/1/2/3";
        let image = "https://cdn.example.invalid/example.png";
        let plan = render_post(
            SourceFacts {
                content: "@here".into(),
                attachments: vec![AttachmentFacts::new("image/png", image)],
            },
            3,
            jump,
        );
        let json = serde_json::to_value(build_post(plan)).unwrap();
        assert_eq!(json["allowed_mentions"]["parse"], serde_json::json!([]));
        assert_eq!(json["embeds"][0]["description"], "@\u{200b}here");
        assert_eq!(json["embeds"][0]["title"], "⭐ 3");
        assert_eq!(json["embeds"][0]["footer"]["text"], jump);
        assert_eq!(json["embeds"][0]["image"]["url"], image);
    }

    #[test]
    fn footer_requires_the_exact_canonical_jump_url() {
        let source = Message {
            guild: 1,
            channel: 2,
            id: 3,
        };
        assert!(matches_source("https://discord.com/channels/1/2/3", source));
        for bad in [
            "1/2/13", "1/2/03", "1/2/+3", "1/2/３", "1/2/3?4", "1/2/3/4", "4/2/3", "1/4/3", "2/3",
        ] {
            assert!(!matches_source(&format!("{JUMP_URL_PREFIX}{bad}"), source));
        }
    }

    #[test]
    fn status_mapping_exposes_only_stable_failures() {
        assert_eq!(from_status(Some(429)), PostFailure::RateLimited(60));
        assert_eq!(from_status(Some(403)), PostFailure::Forbidden);
        assert_eq!(from_status(Some(404)), PostFailure::NotFound);
        assert_eq!(from_status(Some(500)), PostFailure::Transient);
        assert_eq!(from_status(None), PostFailure::Transient);
    }

    #[test]
    fn page_filter_checks_ownership_and_coverage_before_retry() {
        let attempt = Attempt {
            source: Message {
                guild: 1,
                channel: 2,
                id: 3,
            },
            at: 60,
        };
        let bot = UserId::new(4);
        let mut hit = DiscordMessage::default();
        hit.id = MessageId::new(5);
        hit.author.id = bot;
        hit.timestamp = serenity::all::Timestamp::from_unix_timestamp(70).unwrap();
        hit.embeds.push(
            serde_json::from_value(serde_json::json!({
                "type": "rich", "footer": { "text": "https://discord.com/channels/1/2/3" }
            }))
            .unwrap(),
        );
        let mut forged = hit.clone();
        forged.author.id = UserId::new(6);
        let mut webhook = hit.clone();
        webhook.webhook_id = Some(serenity::all::WebhookId::new(7));
        let mut page = vec![forged, webhook];
        assert_eq!(
            reconcile_page(&page, bot, attempt, 2),
            Err(PostFailure::ReconcileGap)
        );
        assert_eq!(reconcile_page(&page, bot, attempt, 3), Ok(None));
        page.push(hit);
        assert_eq!(
            reconcile_page(&page, bot, attempt, 2),
            Err(PostFailure::ReconcileGap)
        );
        assert_eq!(reconcile_page(&page, bot, attempt, 3), Ok(Some(5)));
        page[1].timestamp = serenity::all::Timestamp::from_unix_timestamp(59).unwrap();
        assert_eq!(reconcile_page(&page, bot, attempt, 2), Ok(None));
    }
}
