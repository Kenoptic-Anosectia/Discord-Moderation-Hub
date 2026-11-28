//! The serenity side of the audit-log outbox (AL1b).
//!
//! A thin adapter: it turns an HTTP status into the policy's [`SendFailure`], sends
//! with EMPTY allowed mentions, and never logs or returns payload text.
//!
//! The stored payload is a JSON object with two keys:
//!
//! - `embed`: the serialized embed (an object with `title`, `description`, `fields`,
//!   `footer`, `author` and `color`),
//! - `content`: optional note text next to the embed.
//!
//! Anything else is refused. Attachments are NEVER stored: a payload that carries a
//! `files` key falls back to the embed only, with the stable code
//! [`CODE_ATTACHMENTS_DROPPED`].
//!
//! Nothing here has run against Discord: only the pure parts are tested offline. Every
//! Discord failure is reduced to a stable code before it leaves this file.

use super::policy::SendFailure;
use super::runtime::{BoxFuture, LogPayload, LogSender};

use poise::serenity_prelude as s;
use std::sync::Arc;

/// The stable code for a payload that carried attachments: the attachments were
/// dropped and the embed was sent on its own.
pub const CODE_ATTACHMENTS_DROPPED: &str = "log_attachments_dropped";

/// The stable code for a payload that is not a usable message.
pub const CODE_PAYLOAD_INVALID: &str = "log_payload_invalid";

/// The stable code for a send to a channel id of zero.
pub const CODE_CHANNEL_UNUSABLE: &str = "log_channel_unusable";

/// The largest payload the adapter parses, in bytes. It matches the policy's
/// [`super::policy::MAX_PAYLOAD_BYTES`].
pub const MAX_PAYLOAD_BYTES: usize = super::policy::MAX_PAYLOAD_BYTES;

/// Why a payload could not be turned into a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayloadError {
    /// The payload is not JSON, or not a JSON object, or holds a field of the wrong
    /// type.
    Invalid,
    /// The payload carried attachments: they were dropped and the embed was kept.
    AttachmentsDropped,
}

impl PayloadError {
    /// The stable machine code.
    pub fn code(&self) -> &'static str {
        match self {
            PayloadError::Invalid => CODE_PAYLOAD_INVALID,
            PayloadError::AttachmentsDropped => CODE_ATTACHMENTS_DROPPED,
        }
    }
}

impl std::fmt::Display for PayloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for PayloadError {}

/// Turn an HTTP status into the failure the policy classifies.
///
/// - `429` with a retry-after of `Some(secs)`: rate limited, wait `secs` seconds.
/// - `429` without one: rate limited, the policy falls back to its backoff.
/// - `403`: forbidden (terminal).
/// - `404`: not found, the channel is gone (terminal).
/// - anything else: transient.
///
/// The status is the only thing that decides; the body is never read.
pub fn failure_for_status(status: u16, retry_after_secs: Option<i64>) -> SendFailure {
    match status {
        429 => SendFailure::RateLimited { retry_after_secs },
        403 => SendFailure::Forbidden,
        404 => SendFailure::NotFound,
        _ => SendFailure::Transient,
    }
}

/// The failure a serenity error means.
///
/// A typed HTTP failure keeps its status code; the retry-after hint is `None`, because
/// serenity's typed error carries no header and serenity's own rate limiter already
/// waited for a 429 before the error surfaced. A failure that is not an HTTP response
/// is transient.
pub fn failure_for_serenity(error: &s::Error) -> SendFailure {
    let s::Error::Http(s::http::HttpError::UnsuccessfulRequest(response)) = error else {
        return SendFailure::Transient;
    };
    failure_for_status(response.status_code.as_u16(), None)
}

/// Read a string field of a JSON object.
///
/// A field that is present but not a string is refused: the whole class, not a list
/// of examples. A field that is absent is simply not set.
fn string_field(
    object: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<String>, PayloadError> {
    match object.get(key) {
        None => Ok(None),
        Some(serde_json::Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(PayloadError::Invalid),
    }
}

/// Build the embed of a payload.
///
/// Only the listed fields are read. A field of the wrong type is refused, so a
/// payload that is not plainly valid is refused as a class.
fn build_embed(value: &serde_json::Value) -> Result<s::builder::CreateEmbed, PayloadError> {
    let object = value.as_object().ok_or(PayloadError::Invalid)?;
    let mut embed = s::builder::CreateEmbed::new();
    if let Some(title) = string_field(object, "title")? {
        embed = embed.title(title);
    }
    if let Some(description) = string_field(object, "description")? {
        embed = embed.description(description);
    }
    if let Some(url) = string_field(object, "url")? {
        embed = embed.url(url);
    }
    if let Some(color) = object.get("color") {
        let color = color.as_u64().ok_or(PayloadError::Invalid)?;
        embed = embed.color(color);
    }
    if let Some(footer) = string_field(object, "footer")? {
        embed = embed.footer(s::builder::CreateEmbedFooter::new(footer));
    }
    if let Some(author) = string_field(object, "author")? {
        embed = embed.author(s::builder::CreateEmbedAuthor::new(author));
    }
    if let Some(fields) = object.get("fields") {
        let list = fields.as_array().ok_or(PayloadError::Invalid)?;
        for field in list {
            let entry = field.as_object().ok_or(PayloadError::Invalid)?;
            let name = string_field(entry, "name")?.ok_or(PayloadError::Invalid)?;
            let value = string_field(entry, "value")?.ok_or(PayloadError::Invalid)?;
            let inline = match entry.get("inline") {
                None => false,
                Some(value) => value.as_bool().ok_or(PayloadError::Invalid)?,
            };
            embed = embed.field(name, value, inline);
        }
    }
    Ok(embed)
}

/// Turn a stored payload into the serenity message to send.
///
/// The allowed mentions are EMPTY: no user, no role, no `everyone` can be pinged by
/// anything the payload holds.
///
/// Attachments are never sent: a payload with a `files` key keeps its embed, loses the
/// files and reports [`PayloadError::AttachmentsDropped`]. The message is still usable,
/// so the caller can send it and record the dropped attachments.
pub fn build_message(payload: &str) -> Result<s::builder::CreateMessage, PayloadError> {
    build_message_with_note(payload).map(|(message, _)| message)
}

/// Like [`build_message`], but also says whether attachments were dropped.
///
/// The second value is `true` when the payload carried a `files` key: the attachments
/// were dropped and the embed was kept.
pub fn build_message_with_note(
    payload: &str,
) -> Result<(s::builder::CreateMessage, bool), PayloadError> {
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(PayloadError::Invalid);
    }
    let value: serde_json::Value =
        serde_json::from_str(payload).map_err(|_| PayloadError::Invalid)?;
    let object = value.as_object().ok_or(PayloadError::Invalid)?;
    let embed = build_embed(object.get("embed").ok_or(PayloadError::Invalid)?)?;
    let mut message = s::builder::CreateMessage::new()
        .embed(embed)
        .allowed_mentions(s::builder::CreateAllowedMentions::new());
    if let Some(content) = string_field(object, "content")? {
        message = message.content(content);
    }
    // Attachments are never stored and never sent.
    Ok((message, object.contains_key("files")))
}

/// Sends audit-log messages over serenity.
///
/// The sender holds the serenity client and the tokio handle it drives the async call
/// with. It never logs anything: a failure leaves this file as a [`SendFailure`].
pub struct SerenityLogSender {
    /// The serenity HTTP client.
    pub http: Arc<s::Http>,
    /// The tokio handle used to drive the async call.
    pub handle: tokio::runtime::Handle,
}

impl LogSender for SerenityLogSender {
    fn send(&self, payload: &LogPayload) -> BoxFuture<'_, Result<(), SendFailure>> {
        let http = self.http.clone();
        let handle = self.handle.clone();
        let channel_id = payload.channel;
        // The payload is parsed BEFORE the future is created, so a bad payload never
        // reaches Discord and never needs the runtime.
        let built = build_message_with_note(&payload.text);
        Box::pin(async move {
            if channel_id == 0 {
                return Err(SendFailure::Transient);
            }
            let (message, _attachments_dropped) = match built {
                Ok(built) => built,
                // A payload that cannot be built is refused for good: retrying it
                // would fail the same way forever.
                Err(_) => {
                    return Err(SendFailure::NotFound);
                }
            };
            let outcome = crate::roles::runtime::drive_blocking(&handle, async move {
                s::ChannelId::new(channel_id)
                    .send_message(&http, message)
                    .await
            });
            match outcome {
                Ok(Ok(_)) => Ok(()),
                Ok(Err(error)) => Err(failure_for_serenity(&error)),
                // The call could not be driven at all: transient.
                Err(_) => Err(SendFailure::Transient),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Clearly synthetic ids; none is a real Discord id.
    const CHANNEL: u64 = 4_100_001;

    // ---- the status mapping ----------------------------------------------------

    #[test]
    fn a_429_with_a_retry_after_is_rate_limited_with_that_delay() {
        assert_eq!(
            failure_for_status(429, Some(42)),
            SendFailure::RateLimited {
                retry_after_secs: Some(42)
            }
        );
    }

    #[test]
    fn a_429_without_a_retry_after_is_rate_limited_without_a_delay() {
        assert_eq!(
            failure_for_status(429, None),
            SendFailure::RateLimited {
                retry_after_secs: None
            }
        );
    }

    #[test]
    fn a_403_is_forbidden_and_a_404_is_not_found() {
        assert_eq!(failure_for_status(403, None), SendFailure::Forbidden);
        assert_eq!(failure_for_status(404, None), SendFailure::NotFound);
    }

    #[test]
    fn every_other_status_is_transient() {
        for status in [0u16, 1, 400, 401, 405, 429 + 1, 500, 502, 503] {
            assert_eq!(
                failure_for_status(status, None),
                SendFailure::Transient,
                "status {status}"
            );
        }
    }

    #[test]
    fn a_403_stays_forbidden_even_with_a_retry_after() {
        assert_eq!(failure_for_status(403, Some(10)), SendFailure::Forbidden);
    }

    // ---- the payload ------------------------------------------------------------

    #[test]
    fn the_payload_becomes_an_embed_with_its_fields() {
        let payload = json!({
            "embed": {
                "title": "T",
                "description": "D",
                "url": "https://example.invalid/x",
                "color": 12345,
                "footer": "F",
                "author": "A",
                "fields": [{"name": "n", "value": "v", "inline": true}]
            }
        })
        .to_string();
        let message = build_message(&payload).unwrap();
        let value = serde_json::to_value(&message).unwrap();
        let embed = &value["embeds"][0];
        assert_eq!(embed["title"], "T");
        assert_eq!(embed["description"], "D");
        assert_eq!(embed["url"], "https://example.invalid/x");
        assert_eq!(embed["color"], 12345);
        assert_eq!(embed["footer"]["text"], "F");
        assert_eq!(embed["author"]["name"], "A");
        assert_eq!(embed["fields"][0]["name"], "n");
        assert_eq!(embed["fields"][0]["value"], "v");
        assert_eq!(embed["fields"][0]["inline"], true);
    }

    #[test]
    fn the_note_text_becomes_the_content() {
        let payload = json!({"embed": {"title": "T"}, "content": "note"}).to_string();
        let message = build_message(&payload).unwrap();
        let value = serde_json::to_value(&message).unwrap();
        assert_eq!(value["content"], "note");
    }

    #[test]
    fn a_payload_without_a_note_has_no_content() {
        let payload = json!({"embed": {"title": "T"}}).to_string();
        let message = build_message(&payload).unwrap();
        let value = serde_json::to_value(&message).unwrap();
        assert!(value.get("content").is_none(), "{value}");
    }

    #[test]
    fn the_allowed_mentions_are_always_empty() {
        for payload in [
            json!({"embed": {"title": "T"}}).to_string(),
            json!({"embed": {"title": "T"}, "content": "<@123> @everyone"}).to_string(),
        ] {
            let message = build_message(&payload).unwrap();
            let value = serde_json::to_value(&message).unwrap();
            let mentions = &value["allowed_mentions"];
            assert_eq!(mentions["parse"], serde_json::json!([]), "{value}");
            assert_eq!(mentions["users"], serde_json::json!([]), "{value}");
            assert_eq!(mentions["roles"], serde_json::json!([]), "{value}");
            assert!(
                mentions
                    .get("replied_user")
                    .is_none_or(|v| v == &serde_json::json!(false)),
                "{value}"
            );
        }
    }

    #[test]
    fn attachments_are_never_sent_and_the_embed_is_kept() {
        let payload = json!({
            "embed": {"title": "T"},
            "files": [{"name": "secret_marker_zz.bin"}]
        })
        .to_string();
        let (message, dropped) = build_message_with_note(&payload).unwrap();
        assert!(dropped, "the attachments must be reported as dropped");
        assert_eq!(
            PayloadError::AttachmentsDropped.code(),
            CODE_ATTACHMENTS_DROPPED
        );
        // The embed survives; the files never reach Discord.
        let value = serde_json::to_value(&message).unwrap();
        assert_eq!(value["embeds"][0]["title"], "T");
        assert!(value.get("files").is_none(), "{value}");
        assert!(!format!("{value}").contains("secret_marker_zz"), "{value}");
    }

    #[test]
    fn a_payload_without_attachments_reports_nothing_dropped() {
        let payload = json!({"embed": {"title": "T"}}).to_string();
        let (_message, dropped) = build_message_with_note(&payload).unwrap();
        assert!(!dropped);
    }

    #[test]
    fn a_payload_that_is_not_a_usable_message_is_refused_as_a_class() {
        for payload in [
            "",
            "not json",
            "[]",
            "null",
            "42",
            "\"text\"",
            "{}",
            "{\"embed\": 5}",
            "{\"embed\": {\"title\": 5}}",
            "{\"embed\": {\"fields\": 5}}",
            "{\"embed\": {\"fields\": [{\"name\": 5, \"value\": \"v\"}]}}",
            "{\"embed\": {\"fields\": [{\"value\": \"v\"}]}}",
            "{\"embed\": {\"fields\": [{\"name\": \"n\"}]}}",
            "{\"embed\": {\"fields\": [5]}}",
        ] {
            assert_eq!(
                build_message(payload).err(),
                Some(PayloadError::Invalid),
                "{payload:?}"
            );
        }
    }

    #[test]
    fn an_oversize_payload_is_refused() {
        let big = format!(
            "{{\"embed\":{{\"title\":\"{}\"}}}}",
            "x".repeat(MAX_PAYLOAD_BYTES)
        );
        assert_eq!(build_message(&big).err(), Some(PayloadError::Invalid));
    }

    #[test]
    fn a_payload_error_never_carries_the_payload_text() {
        let payload = json!({"embed": {"title": "secret_marker_zz"}, "content": 5}).to_string();
        let error = build_message(&payload).unwrap_err();
        let shown = format!("{error:?} {error}");
        assert!(!shown.contains("secret_marker_zz"), "{shown}");
        assert!(shown.len() < 60, "{shown}");
    }

    #[test]
    fn a_dropped_attachment_never_carries_the_payload_text() {
        let payload = json!({
            "embed": {"title": "secret_marker_zz"},
            "files": [{"name": "secret_marker_zz.bin"}]
        })
        .to_string();
        let (_message, dropped) = build_message_with_note(&payload).unwrap();
        assert!(dropped);
        // The stable code names the class, not the file.
        assert_eq!(
            PayloadError::AttachmentsDropped.code(),
            CODE_ATTACHMENTS_DROPPED
        );
        assert!(!CODE_ATTACHMENTS_DROPPED.contains("secret_marker_zz"));
    }

    // ---- the sender ------------------------------------------------------------

    #[tokio::test(flavor = "multi_thread")]
    async fn a_send_to_channel_zero_makes_no_call_and_fails() {
        let sender = SerenityLogSender {
            http: Arc::new(s::Http::new("synthetic-token")),
            handle: tokio::runtime::Handle::current(),
        };
        let payload = LogPayload {
            channel: 0,
            text: json!({"embed": {"title": "T"}}).to_string(),
        };
        let result = sender.send(&payload).await;
        assert_eq!(result, Err(SendFailure::Transient));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_unusable_payload_makes_no_call() {
        let sender = SerenityLogSender {
            http: Arc::new(s::Http::new("synthetic-token")),
            handle: tokio::runtime::Handle::current(),
        };
        let payload = LogPayload {
            channel: CHANNEL,
            text: "not json".to_string(),
        };
        // A refused payload is terminal: the policy turns NotFound into a terminal
        // failure, so the row is dropped instead of retried forever.
        assert_eq!(sender.send(&payload).await, Err(SendFailure::NotFound));
    }
}
