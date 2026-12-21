//! Pure decision core for the starboard feature (`docs/verification/STARBOARD-POLICY.md`).
//!
//! Everything in this module is a pure function of plain data: there is no serenity type,
//! no I/O, no clock read, no environment read and no randomness. Errors and refusal reasons
//! are stable enum codes that name at most the configuration key and never echo values,
//! user ids, message text or URLs.

use std::collections::HashSet;
use std::fmt;

pub use crate::settings::Mode;

/// The only emoji recognised by the starboard (standard Unicode star).
pub const STAR: &str = "\u{2B50}";

/// Environment key holding the starboard operating mode (`off`, `shadow`, `live`).
pub const KEY_MODE: &str = "STARBOARD_MODE";
/// Environment key holding the decimal channel id of the starboard channel.
pub const KEY_CHANNEL_ID: &str = "STARBOARD_CHANNEL_ID";
/// Environment key holding the star count threshold (`2..=50`, default `3`).
pub const KEY_THRESHOLD: &str = "STARBOARD_THRESHOLD";
/// Environment key holding the comma-separated excluded channel or category ids.
pub const KEY_EXCLUDED_CHANNEL_IDS: &str = "STARBOARD_EXCLUDED_CHANNEL_IDS";

/// Default star threshold when [`KEY_THRESHOLD`] is unset.
pub const DEFAULT_THRESHOLD: u32 = 3;
/// Minimum accepted star threshold.
pub const MIN_THRESHOLD: u32 = 2;
/// Maximum accepted star threshold.
pub const MAX_THRESHOLD: u32 = 50;
/// Maximum number of entries allowed in [`KEY_EXCLUDED_CHANNEL_IDS`].
pub const MAX_EXCLUDED_CHANNELS: usize = 200;

/// Maximum number of Unicode scalar values (`char`) in a rendered post body.
pub const MAX_BODY_CHARS: usize = 1_000;
/// Fixed marker appended when a source message body is truncated to [`MAX_BODY_CHARS`].
pub const TRUNCATION_MARKER: &str = "...";
/// Placeholder body used when a source message has neither text nor an eligible image.
pub const EMPTY_BODY_PLACEHOLDER: &str = "*No text content*";
/// Maximum accepted length in bytes of an image attachment URL.
pub const MAX_IMAGE_URL_LEN: usize = 2_048;
/// Required prefix for a valid Discord message jump URL.
pub const JUMP_URL_PREFIX: &str = "https://discord.com/channels/";

// ---------------------------------------------------------------------------
// 1. StarboardSettings and SettingsError
// ---------------------------------------------------------------------------

/// Stable reason codes for a refused starboard configuration key.
///
/// Never carries the raw value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsErrorKind {
    /// A required key was unset or blank while the mode is not `off`.
    Missing,
    /// A value was not a valid decimal number or comma-separated list.
    Malformed,
    /// An id was zero.
    ZeroId,
    /// A number was outside its allowed range.
    OutOfRange,
    /// A list had more than [`MAX_EXCLUDED_CHANNELS`] entries.
    TooManyEntries,
}

impl SettingsErrorKind {
    /// Stable machine-readable code; never contains a value.
    pub fn code(self) -> &'static str {
        match self {
            SettingsErrorKind::Missing => "missing",
            SettingsErrorKind::Malformed => "malformed",
            SettingsErrorKind::ZeroId => "zero_id",
            SettingsErrorKind::OutOfRange => "out_of_range",
            SettingsErrorKind::TooManyEntries => "too_many_entries",
        }
    }
}

/// A refused starboard setting. Names the key and a stable reason kind, never the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsError {
    /// The configuration key that failed validation.
    pub key: &'static str,
    /// The stable failure kind.
    pub kind: SettingsErrorKind,
}

impl SettingsError {
    /// Returns the configuration key that was refused.
    pub fn key(&self) -> &'static str {
        self.key
    }

    /// Returns the stable reason kind.
    pub fn kind(&self) -> SettingsErrorKind {
        self.kind
    }

    /// Returns the stable machine code.
    pub fn code(&self) -> &'static str {
        self.kind.code()
    }
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "starboard setting {} refused: {}",
            self.key,
            self.kind.code()
        )
    }
}

impl std::error::Error for SettingsError {}

/// Validated starboard settings.
///
/// `Debug` is hand-written and prints only the mode, the threshold and whether ids are
/// configured: it never prints a channel or category id.
#[derive(Clone, PartialEq, Eq)]
pub struct StarboardSettings {
    /// Operating mode (`Off`, `Shadow`, `Live`).
    pub mode: Mode,
    /// Starboard destination channel id (`Some(nonzero)` whenever `mode != Mode::Off`).
    pub channel_id: Option<u64>,
    /// Star threshold (`MIN_THRESHOLD..=MAX_THRESHOLD`).
    pub threshold: u32,
    /// Configured excluded channel and category ids (deduplicated, sorted, each nonzero).
    pub excluded_channel_ids: Vec<u64>,
}

impl fmt::Debug for StarboardSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StarboardSettings")
            .field("mode", &self.mode)
            .field("channel_configured", &self.channel_id.is_some())
            .field("threshold", &self.threshold)
            .field("excluded_entries", &self.excluded_channel_ids.len())
            .finish()
    }
}

impl StarboardSettings {
    /// Parses starboard settings from an injected key-lookup closure.
    pub fn parse(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, SettingsError> {
        let mode =
            crate::settings::parse_mode(KEY_MODE, lookup(KEY_MODE).as_deref()).unwrap_or(Mode::Off);

        let raw_channel = lookup(KEY_CHANNEL_ID);
        let channel_id = match raw_channel.as_deref().map(str::trim) {
            None | Some("") => {
                if mode != Mode::Off {
                    return Err(SettingsError {
                        key: KEY_CHANNEL_ID,
                        kind: SettingsErrorKind::Missing,
                    });
                }
                None
            }
            Some(s) => Some(parse_nonzero_id(KEY_CHANNEL_ID, s)?),
        };

        let raw_threshold = lookup(KEY_THRESHOLD);
        let threshold = match raw_threshold.as_deref().map(str::trim) {
            None | Some("") => DEFAULT_THRESHOLD,
            Some(s) => parse_threshold(s)?,
        };

        let raw_excluded = lookup(KEY_EXCLUDED_CHANNEL_IDS);
        let excluded_channel_ids = parse_excluded_ids(raw_excluded.as_deref())?;

        Ok(Self {
            mode,
            channel_id,
            threshold,
            excluded_channel_ids,
        })
    }

    /// The operating mode.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The configured board channel id, if any.
    pub fn channel_id(&self) -> Option<u64> {
        self.channel_id
    }

    /// The star threshold required to post.
    pub fn threshold(&self) -> u32 {
        self.threshold
    }

    /// The configured excluded channel and category ids.
    pub fn excluded_channel_ids(&self) -> &[u64] {
        &self.excluded_channel_ids
    }

    /// True when `id` is in the configured excluded channel/category list.
    pub fn is_excluded(&self, id: u64) -> bool {
        self.excluded_channel_ids.binary_search(&id).is_ok()
    }
}

fn parse_nonzero_id(key: &'static str, trimmed: &str) -> Result<u64, SettingsError> {
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(SettingsError {
            key,
            kind: SettingsErrorKind::Malformed,
        });
    }
    let id: u64 = trimmed.parse().map_err(|_| SettingsError {
        key,
        kind: SettingsErrorKind::Malformed,
    })?;
    if id == 0 {
        return Err(SettingsError {
            key,
            kind: SettingsErrorKind::ZeroId,
        });
    }
    Ok(id)
}

fn parse_threshold(trimmed: &str) -> Result<u32, SettingsError> {
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(SettingsError {
            key: KEY_THRESHOLD,
            kind: SettingsErrorKind::Malformed,
        });
    }
    let val: u32 = trimmed.parse().map_err(|_| SettingsError {
        key: KEY_THRESHOLD,
        kind: SettingsErrorKind::Malformed,
    })?;
    if !(MIN_THRESHOLD..=MAX_THRESHOLD).contains(&val) {
        return Err(SettingsError {
            key: KEY_THRESHOLD,
            kind: SettingsErrorKind::OutOfRange,
        });
    }
    Ok(val)
}

fn parse_excluded_ids(raw: Option<&str>) -> Result<Vec<u64>, SettingsError> {
    let Some(s) = raw.map(str::trim) else {
        return Ok(Vec::new());
    };
    if s.is_empty() {
        return Ok(Vec::new());
    }
    let parts: Vec<&str> = s.split(',').collect();
    if parts.len() > MAX_EXCLUDED_CHANNELS {
        return Err(SettingsError {
            key: KEY_EXCLUDED_CHANNEL_IDS,
            kind: SettingsErrorKind::TooManyEntries,
        });
    }
    let mut ids = Vec::with_capacity(parts.len());
    for part in parts {
        let id = parse_nonzero_id(KEY_EXCLUDED_CHANNEL_IDS, part.trim())?;
        ids.push(id);
    }
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

// ---------------------------------------------------------------------------
// 2. Channel eligibility
// ---------------------------------------------------------------------------

/// Plain facts about a message's channel, computed by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelFacts {
    /// Id of the channel the message was sent in.
    pub channel_id: u64,
    /// Id of the category the channel sits in, if any. For a thread this is the category of
    /// its parent channel. Checked against the exclusion list.
    pub category_id: Option<u64>,
    /// Id of the parent channel when the message is in a thread, else `None`. Checked against
    /// the exclusion list in addition to `category_id`, so a thread is refused when its parent
    /// channel OR that channel's category is excluded.
    pub parent_channel_id: Option<u64>,
    /// True when the event came from a direct message.
    pub is_dm: bool,
    /// True when the channel is a ticket channel.
    pub is_ticket: bool,
    /// True when the privacy scope marks the channel or its category as log-excluded.
    pub is_log_excluded: bool,
    /// True when the caller could not resolve the channel or privacy facts (fail closed).
    pub is_unknown: bool,
}

/// Stable refusal reasons for [`eligible`]. Never carries an id or name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ineligible {
    /// Channel or privacy facts were marked unknown by the caller.
    UnknownFacts,
    /// The channel id, category id or parent channel id was zero.
    ZeroId,
    /// The message is in a direct message channel.
    Dm,
    /// The message is in a ticket channel.
    Ticket,
    /// The channel or its category is excluded by the privacy scope.
    LogExcluded,
    /// The channel is the starboard channel itself.
    BoardChannel,
    /// The channel, its category or (for a thread) its parent channel is in
    /// `STARBOARD_EXCLUDED_CHANNEL_IDS`.
    ExcludedChannel,
}

impl Ineligible {
    /// Stable machine-readable refusal code.
    pub fn code(self) -> &'static str {
        match self {
            Ineligible::UnknownFacts => "unknown_facts",
            Ineligible::ZeroId => "zero_id",
            Ineligible::Dm => "dm",
            Ineligible::Ticket => "ticket",
            Ineligible::LogExcluded => "log_excluded",
            Ineligible::BoardChannel => "board_channel",
            Ineligible::ExcludedChannel => "excluded_channel",
        }
    }
}

impl fmt::Display for Ineligible {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "channel ineligible: {}", self.code())
    }
}

impl std::error::Error for Ineligible {}

/// Checks whether a channel is eligible for starboard tracking.
pub fn eligible(channel: ChannelFacts, settings: &StarboardSettings) -> Result<(), Ineligible> {
    if channel.is_unknown {
        return Err(Ineligible::UnknownFacts);
    }
    if channel.channel_id == 0
        || channel.category_id == Some(0)
        || channel.parent_channel_id == Some(0)
    {
        return Err(Ineligible::ZeroId);
    }
    if channel.is_dm {
        return Err(Ineligible::Dm);
    }
    if channel.is_ticket {
        return Err(Ineligible::Ticket);
    }
    if channel.is_log_excluded {
        return Err(Ineligible::LogExcluded);
    }
    if settings.channel_id == Some(channel.channel_id) {
        return Err(Ineligible::BoardChannel);
    }
    if settings.is_excluded(channel.channel_id)
        || channel
            .category_id
            .is_some_and(|cat| settings.is_excluded(cat))
        || channel
            .parent_channel_id
            .is_some_and(|parent| settings.is_excluded(parent))
    {
        return Err(Ineligible::ExcludedChannel);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. Star counting
// ---------------------------------------------------------------------------

/// Plain facts about one user who reacted with [`STAR`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reactor {
    /// The reactor's user id.
    pub user_id: u64,
    /// True when the reactor is a bot account.
    pub is_bot: bool,
}

impl Reactor {
    /// Builds a human reactor record.
    pub const fn human(user_id: u64) -> Self {
        Self {
            user_id,
            is_bot: false,
        }
    }

    /// Builds a bot reactor record.
    pub const fn bot(user_id: u64) -> Self {
        Self {
            user_id,
            is_bot: true,
        }
    }
}

/// Counts distinct non-bot reactors with non-zero user ids.
///
/// The message author's own star and staff stars count; bot stars and zero ids do not.
pub fn count_stars(reactors: &[Reactor], _author: u64) -> u32 {
    let mut seen = HashSet::new();
    for r in reactors {
        if !r.is_bot && r.user_id != 0 {
            seen.insert(r.user_id);
        }
    }
    u32::try_from(seen.len()).unwrap_or(u32::MAX)
}

// ---------------------------------------------------------------------------
// 4. Row state machine
// ---------------------------------------------------------------------------

/// Lifecycle state of a tracked source message row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowState {
    /// Row exists before a board message has been confirmed posted.
    Pending,
    /// Board message has been posted.
    Posted,
    /// Original source message was deleted and the board post was removed.
    Deleted,
    /// Staff deleted the board post; never reposted.
    RemovedByStaff,
}

/// Current persisted row for a source message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    /// Current lifecycle state of the row.
    pub state: RowState,
    /// Board message id once posted.
    pub board_message: Option<u64>,
    /// Last star count recorded on the board post.
    pub count: u32,
}

/// Incoming starboard-relevant event for a source message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The distinct valid star count on the source message was recomputed.
    StarsChanged {
        /// Current distinct human star count.
        count: u32,
    },
    /// The original source message was deleted.
    SourceDeleted,
    /// The original source message was edited.
    SourceEdited,
    /// The board post in the starboard channel was deleted.
    BoardPostDeleted,
}

/// Stable reason why [`decide`] ignored an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// `STARBOARD_MODE` is `off`.
    ModeOff,
    /// The source channel is not eligible.
    Ineligible(Ineligible),
}

impl Reason {
    /// Stable machine-readable code.
    pub fn code(self) -> &'static str {
        match self {
            Reason::ModeOff => "mode_off",
            Reason::Ineligible(ineligible) => ineligible.code(),
        }
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "starboard event ignored: {}", self.code())
    }
}

/// Pure state-machine decision returned by [`decide`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Event is ignored (feature is off or channel is ineligible).
    Ignore(Reason),
    /// Post the source message to the starboard channel (at most once per source message).
    Post,
    /// Update the star count displayed on the existing board post.
    UpdateCount(u32),
    /// Delete the board post and delete the row because the source message was deleted.
    RemovePostAndRow,
    /// Mark the row `RemovedByStaff` because the board post was deleted.
    MarkRemovedByStaff,
    /// Take no action.
    NoAction,
}

/// Pure decision state machine for one starboard event.
pub fn decide(
    event: Event,
    row: Option<&Row>,
    settings: &StarboardSettings,
    facts: ChannelFacts,
) -> Decision {
    if settings.mode == Mode::Off {
        return Decision::Ignore(Reason::ModeOff);
    }
    if let Err(ineligible) = eligible(facts, settings) {
        return Decision::Ignore(Reason::Ineligible(ineligible));
    }

    match event {
        Event::SourceEdited => Decision::NoAction,
        Event::SourceDeleted => match row.map(|r| r.state) {
            Some(RowState::Posted) => Decision::RemovePostAndRow,
            None | Some(RowState::Pending | RowState::Deleted | RowState::RemovedByStaff) => {
                Decision::NoAction
            }
        },
        Event::BoardPostDeleted => match row.map(|r| r.state) {
            Some(RowState::Posted) => Decision::MarkRemovedByStaff,
            None | Some(RowState::Pending | RowState::Deleted | RowState::RemovedByStaff) => {
                Decision::NoAction
            }
        },
        Event::StarsChanged { count } => match row {
            None
            | Some(Row {
                state: RowState::Pending,
                ..
            }) => {
                if count >= settings.threshold {
                    Decision::Post
                } else {
                    Decision::NoAction
                }
            }
            Some(Row {
                state: RowState::Posted,
                count: current,
                ..
            }) => {
                // A drop below the threshold still updates the displayed number
                // and NEVER removes the board post.
                if count != *current {
                    Decision::UpdateCount(count)
                } else {
                    Decision::NoAction
                }
            }
            Some(Row {
                state: RowState::Deleted | RowState::RemovedByStaff,
                ..
            }) => Decision::NoAction,
        },
    }
}

// ---------------------------------------------------------------------------
// 5. Post rendering
// ---------------------------------------------------------------------------

/// Plain metadata for one source message attachment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentFacts {
    /// MIME content type reported for the attachment (empty if absent).
    pub content_type: String,
    /// Attachment URL.
    pub url: String,
}

impl AttachmentFacts {
    /// Builds an attachment fact record.
    pub fn new(content_type: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            content_type: content_type.into(),
            url: url.into(),
        }
    }
}

/// Plain content and attachments of a starred source message.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SourceFacts {
    /// Raw text of the source message.
    pub content: String,
    /// Attachments on the source message, in order.
    pub attachments: Vec<AttachmentFacts>,
}

/// Stable reason why a jump URL was omitted from [`PostPlan::footer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JumpUrlError {
    /// The jump URL did not start with `https://discord.com/channels/` or was malformed.
    JumpUrlRejected,
}

impl JumpUrlError {
    /// Stable machine-readable refusal code.
    pub fn code(self) -> &'static str {
        match self {
            JumpUrlError::JumpUrlRejected => "jump_url_rejected",
        }
    }
}

impl fmt::Display for JumpUrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for JumpUrlError {}

/// Footer of a rendered starboard post: either the accepted jump URL or a stable rejection code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Footer {
    /// Validated jump URL kept verbatim.
    JumpUrl(String),
    /// Jump URL was rejected and omitted.
    Omitted(JumpUrlError),
}

impl Footer {
    /// Returns the verbatim jump URL when accepted.
    pub fn url(&self) -> Option<&str> {
        match self {
            Footer::JumpUrl(u) => Some(u.as_str()),
            Footer::Omitted(_) => None,
        }
    }

    /// Returns the rejection error when the jump URL was omitted.
    pub fn rejected(&self) -> Option<JumpUrlError> {
        match self {
            Footer::JumpUrl(_) => None,
            Footer::Omitted(err) => Some(*err),
        }
    }

    /// Returns the stable rejection reason code when the jump URL was omitted.
    pub fn reason_code(&self) -> Option<&'static str> {
        self.rejected().map(JumpUrlError::code)
    }
}

/// Pure rendered plan for a starboard post.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostPlan {
    /// Star count header line.
    pub header: String,
    /// Neutralised, char-boundary-truncated message body (or placeholder when empty with no image).
    pub body: String,
    /// First eligible `https://` `image/*` attachment URL, if any.
    pub image_url: Option<String>,
    /// Validated jump URL or stable omission reason.
    pub footer: Footer,
}

/// Neutralises Discord mention tokens (`@everyone`, `@here`, `<@...>`, `<@!...>`, `<@&...>`)
/// by inserting a zero-width space (`U+200B`) after every `@`.
pub fn neutralize_mentions(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        out.push(ch);
        if ch == '@' && chars.peek() != Some(&'\u{200B}') {
            out.push('\u{200B}');
        }
    }
    out
}

/// Accepts only `https://discord.com/channels/<id>/<id>[/<id>]` made of ASCII digits.
///
/// The whole class of odd spellings (whitespace, control characters, query strings, extra
/// path segments, non-ASCII) is refused rather than enumerated.
fn is_valid_jump_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix(JUMP_URL_PREFIX) else {
        return false;
    };
    let segments: Vec<&str> = rest.split('/').collect();
    if !(2..=3).contains(&segments.len()) {
        return false;
    }
    segments
        .iter()
        .all(|seg| !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_digit()))
}

/// Accepts a plain `https://` URL of printable ASCII only, with a host part, at most
/// [`MAX_IMAGE_URL_LEN`] bytes long.
fn is_valid_image_url(url: &str) -> bool {
    url.len() <= MAX_IMAGE_URL_LEN
        && url
            .strip_prefix("https://")
            .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_graphic()))
}

/// Truncates to at most [`MAX_BODY_CHARS`] scalar values; the marker replaces the tail.
fn truncate_body(text: &str) -> String {
    if text.chars().count() <= MAX_BODY_CHARS {
        return text.to_string();
    }
    let keep = MAX_BODY_CHARS - TRUNCATION_MARKER.chars().count();
    let mut out: String = text.chars().take(keep).collect();
    // Never leave a bare `@` at the cut: its neutralising zero-width space may be cut away.
    if out.ends_with('@') {
        out.pop();
    }
    out.push_str(TRUNCATION_MARKER);
    out
}

fn select_first_image(attachments: &[AttachmentFacts]) -> Option<String> {
    attachments
        .iter()
        .find(|att| {
            let ct = att.content_type.trim().to_ascii_lowercase();
            ct.starts_with("image/") && is_valid_image_url(&att.url)
        })
        .map(|att| att.url.clone())
}

/// Renders a pure [`PostPlan`] from source message facts, star count and jump URL.
pub fn render_post(source: SourceFacts, count: u32, jump_url: &str) -> PostPlan {
    let header = format!("{STAR} {count}");
    let image_url = select_first_image(&source.attachments);

    let body = if source.content.trim().is_empty() {
        if image_url.is_none() {
            EMPTY_BODY_PLACEHOLDER.to_string()
        } else {
            String::new()
        }
    } else {
        let neutralized = neutralize_mentions(&source.content);
        truncate_body(&neutralized)
    };

    let footer = if is_valid_jump_url(jump_url) {
        Footer::JumpUrl(jump_url.to_string())
    } else {
        Footer::Omitted(JumpUrlError::JumpUrlRejected)
    };

    PostPlan {
        header,
        body,
        image_url,
        footer,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

// 6. Shadow observation outcome

/// Caller-resolved visibility of the source channel of one star reaction change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceScope {
    /// Positively known public channel that is not excluded.
    Public,
    /// Private source (direct message, ticket or log-excluded channel).
    Private,
    /// Channel, category or parent listed in `STARBOARD_EXCLUDED_CHANNEL_IDS`.
    Excluded,
    /// The caller could not resolve the channel or privacy facts (fail closed).
    Unknown,
}

/// Typed facts of one star reaction change. Plain values only: no id, name or content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StarChangeFacts {
    /// Resolved visibility of the source channel.
    pub scope: SourceScope,
    /// Current distinct valid star count after the change (see [`count_stars`]).
    pub stars: u32,
    /// Configured threshold (`MIN_THRESHOLD..=MAX_THRESHOLD`).
    pub threshold: u32,
    /// `None` when no board copy exists, else the star count the copy currently shows.
    pub board_copy: Option<u32>,
    /// True when the message author has opted out of the starboard.
    pub author_opted_out: bool,
}

/// The one outcome of observing a star reaction change; never carries an id or content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observation {
    /// The live policy would post the message to the board.
    WouldPost,
    /// The live policy would update the count on the board copy. A drop below the threshold
    /// also lands here: [`decide`] never removes a board post on a star drop.
    WouldUpdate,
    /// No copy exists and the count is below the threshold.
    SkipBelowThreshold,
    /// A copy exists and already shows the current count.
    SkipNoChange,
    /// The source channel is excluded.
    SkipExcludedChannel,
    /// The source is private.
    SkipPrivateSource,
    /// The author opted out.
    SkipOptedOut,
    /// Facts were unknown or unusable, so nothing was decided (fail closed).
    RefuseFactsUnknown,
}

impl Observation {
    /// Every outcome, in report order.
    pub const ALL: [Observation; 8] = [
        Observation::WouldPost,
        Observation::WouldUpdate,
        Observation::SkipBelowThreshold,
        Observation::SkipNoChange,
        Observation::SkipExcludedChannel,
        Observation::SkipPrivateSource,
        Observation::SkipOptedOut,
        Observation::RefuseFactsUnknown,
    ];

    /// Stable machine-readable reason code for the shadow report.
    pub fn code(self) -> &'static str {
        match self {
            Observation::WouldPost => "would_post",
            Observation::WouldUpdate => "would_update",
            Observation::SkipBelowThreshold => "skip:below_threshold",
            Observation::SkipNoChange => "skip:no_change",
            Observation::SkipExcludedChannel => "skip:excluded_channel",
            Observation::SkipPrivateSource => "skip:private_source",
            Observation::SkipOptedOut => "skip:opted_out",
            Observation::RefuseFactsUnknown => "refuse:facts_unknown",
        }
    }
}

/// Stand-in id for the unseen source channel; never leaves [`observe_star_change`].
const OBSERVED_ID: u64 = 1;

fn ignored_outcome(reason: Reason) -> Observation {
    match reason {
        Reason::ModeOff | Reason::Ineligible(Ineligible::UnknownFacts | Ineligible::ZeroId) => {
            Observation::RefuseFactsUnknown
        }
        Reason::Ineligible(Ineligible::Dm | Ineligible::Ticket | Ineligible::LogExcluded) => {
            Observation::SkipPrivateSource
        }
        Reason::Ineligible(Ineligible::BoardChannel | Ineligible::ExcludedChannel) => {
            Observation::SkipExcludedChannel
        }
    }
}

/// Observes one star reaction change and returns exactly one [`Observation`].
///
/// Reuses [`decide`] (which runs [`eligible`]) on the facts mapped onto the existing types, so
/// eligibility, threshold and update rules are not restated. Precedence: scope refusal, then
/// an unusable threshold, then opt-out, then the policy decision.
#[allow(dead_code)] // attached to the shadow entry by a later card
pub fn observe_star_change(facts: StarChangeFacts) -> Observation {
    let settings = StarboardSettings {
        mode: Mode::Shadow,
        channel_id: None,
        threshold: facts.threshold,
        excluded_channel_ids: match facts.scope {
            SourceScope::Excluded => vec![OBSERVED_ID],
            _ => Vec::new(),
        },
    };
    let channel = ChannelFacts {
        channel_id: OBSERVED_ID,
        category_id: None,
        parent_channel_id: None,
        is_dm: false,
        is_ticket: false,
        is_log_excluded: facts.scope == SourceScope::Private,
        is_unknown: facts.scope == SourceScope::Unknown,
    };
    // `decide` reads only the state and the shown count of a row.
    let row = facts.board_copy.map(|shown| Row {
        state: RowState::Posted,
        board_message: None,
        count: shown,
    });
    let event = Event::StarsChanged { count: facts.stars };
    let decision = decide(event, row.as_ref(), &settings, channel);
    if let Decision::Ignore(reason) = decision {
        return ignored_outcome(reason);
    }
    if !(MIN_THRESHOLD..=MAX_THRESHOLD).contains(&facts.threshold) {
        return Observation::RefuseFactsUnknown;
    }
    if facts.author_opted_out {
        return Observation::SkipOptedOut;
    }
    match decision {
        Decision::Post => Observation::WouldPost,
        Decision::UpdateCount(_) => Observation::WouldUpdate,
        Decision::NoAction if facts.board_copy.is_some() => Observation::SkipNoChange,
        Decision::NoAction => Observation::SkipBelowThreshold,
        // A star change cannot produce these; ignored decisions returned above. Fail closed.
        Decision::Ignore(_) | Decision::RemovePostAndRow | Decision::MarkRemovedByStaff => {
            Observation::RefuseFactsUnknown
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOARD_CH: u64 = 9_001;
    const GENERAL_CH: u64 = 1_001;
    const NORMAL_CAT: u64 = 2_001;
    const EXCLUDED_CH: u64 = 3_001;
    const EXCLUDED_CAT: u64 = 3_002;
    const AUTHOR_ID: u64 = 4_001;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key: &str| owned.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    fn live_settings() -> StarboardSettings {
        StarboardSettings {
            mode: Mode::Live,
            channel_id: Some(BOARD_CH),
            threshold: DEFAULT_THRESHOLD,
            excluded_channel_ids: vec![EXCLUDED_CH, EXCLUDED_CAT],
        }
    }

    fn shadow_settings() -> StarboardSettings {
        StarboardSettings {
            mode: Mode::Shadow,
            ..live_settings()
        }
    }

    fn off_settings() -> StarboardSettings {
        StarboardSettings {
            mode: Mode::Off,
            channel_id: None,
            threshold: DEFAULT_THRESHOLD,
            excluded_channel_ids: Vec::new(),
        }
    }

    fn eligible_facts() -> ChannelFacts {
        ChannelFacts {
            channel_id: GENERAL_CH,
            category_id: Some(NORMAL_CAT),
            parent_channel_id: None,
            is_dm: false,
            is_ticket: false,
            is_log_excluded: false,
            is_unknown: false,
        }
    }

    // =======================================================================
    // 1. Settings tests
    // =======================================================================

    #[test]
    fn star_constant_is_standard_unicode_star() {
        assert_eq!(STAR, "\u{2B50}");
    }

    #[test]
    fn settings_defaults_when_all_keys_unset() {
        let s = StarboardSettings::parse(env(&[])).expect("default off settings should parse");
        assert_eq!(s.mode(), Mode::Off);
        assert_eq!(s.channel_id(), None);
        assert_eq!(s.threshold(), 3);
        assert!(s.excluded_channel_ids().is_empty());
    }

    #[test]
    fn settings_unrecognised_mode_falls_back_to_off() {
        for raw in [
            "off", "OFF", "  off  ", "enabled", "true", "1", "yes", "typo", "",
        ] {
            let s = StarboardSettings::parse(env(&[(KEY_MODE, raw)]))
                .expect("unrecognised mode maps to off");
            assert_eq!(s.mode(), Mode::Off, "raw={raw:?}");
        }
    }

    #[test]
    fn settings_live_and_shadow_require_board_channel_id() {
        for mode in ["live", "LIVE", "shadow", "  Shadow  "] {
            let err = StarboardSettings::parse(env(&[(KEY_MODE, mode)])).unwrap_err();
            assert_eq!(err.key, KEY_CHANNEL_ID);
            assert_eq!(err.kind, SettingsErrorKind::Missing);
            assert_eq!(err.code(), "missing");

            let err_blank =
                StarboardSettings::parse(env(&[(KEY_MODE, mode), (KEY_CHANNEL_ID, "   ")]))
                    .unwrap_err();
            assert_eq!(err_blank.key, KEY_CHANNEL_ID);
            assert_eq!(err_blank.kind, SettingsErrorKind::Missing);
        }
    }

    #[test]
    fn settings_channel_id_rejects_zero_malformed_unicode_and_overflow() {
        let zero = StarboardSettings::parse(env(&[(KEY_MODE, "live"), (KEY_CHANNEL_ID, "0")]))
            .unwrap_err();
        assert_eq!(zero.key, KEY_CHANNEL_ID);
        assert_eq!(zero.kind, SettingsErrorKind::ZeroId);

        for bad in [
            "abc",
            "-1",
            "+100",
            "100,200",
            "10 20",
            "\u{ff11}\u{ff12}\u{ff13}",
            "18446744073709551616",
        ] {
            let err = StarboardSettings::parse(env(&[(KEY_MODE, "live"), (KEY_CHANNEL_ID, bad)]))
                .unwrap_err();
            assert_eq!(err.key, KEY_CHANNEL_ID, "bad={bad:?}");
            assert_eq!(err.kind, SettingsErrorKind::Malformed, "bad={bad:?}");
        }
    }

    #[test]
    fn settings_threshold_bounds_inclusive_and_exclusive() {
        for (raw, expected) in [("2", 2u32), ("3", 3), ("50", 50), (" 25 ", 25)] {
            let s = StarboardSettings::parse(env(&[
                (KEY_MODE, "live"),
                (KEY_CHANNEL_ID, "9001"),
                (KEY_THRESHOLD, raw),
            ]))
            .expect("in-range threshold");
            assert_eq!(s.threshold(), expected);
        }

        for out_of_range in ["0", "1", "51", "100", "4294967295"] {
            let err = StarboardSettings::parse(env(&[
                (KEY_MODE, "live"),
                (KEY_CHANNEL_ID, "9001"),
                (KEY_THRESHOLD, out_of_range),
            ]))
            .unwrap_err();
            assert_eq!(err.key, KEY_THRESHOLD, "raw={out_of_range}");
            assert_eq!(
                err.kind,
                SettingsErrorKind::OutOfRange,
                "raw={out_of_range}"
            );
        }

        for malformed in [
            "-2",
            "+3",
            "abc",
            "3.0",
            "\u{ff13}",
            "4294967296",
            "18446744073709551616",
        ] {
            let err = StarboardSettings::parse(env(&[
                (KEY_MODE, "live"),
                (KEY_CHANNEL_ID, "9001"),
                (KEY_THRESHOLD, malformed),
            ]))
            .unwrap_err();
            assert_eq!(err.key, KEY_THRESHOLD, "raw={malformed}");
            assert_eq!(err.kind, SettingsErrorKind::Malformed, "raw={malformed}");
        }
    }

    #[test]
    fn settings_excluded_channels_empty_valid_deduped_and_sorted() {
        for empty in ["", "   "] {
            let s = StarboardSettings::parse(env(&[
                (KEY_MODE, "shadow"),
                (KEY_CHANNEL_ID, "9001"),
                (KEY_EXCLUDED_CHANNEL_IDS, empty),
            ]))
            .expect("empty excluded list");
            assert!(s.excluded_channel_ids().is_empty());
        }

        let s = StarboardSettings::parse(env(&[
            (KEY_MODE, "live"),
            (KEY_CHANNEL_ID, "9001"),
            (KEY_EXCLUDED_CHANNEL_IDS, " 300, 100, 200, 100 "),
        ]))
        .expect("valid excluded list");
        assert_eq!(s.excluded_channel_ids(), &[100, 200, 300]);
        assert!(s.is_excluded(100));
        assert!(s.is_excluded(300));
        assert!(!s.is_excluded(999));
    }

    #[test]
    fn settings_excluded_channels_cap_200_accepted_and_201_rejected() {
        let list_200: String = (1..=200u64)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let s = StarboardSettings::parse(env(&[
            (KEY_MODE, "live"),
            (KEY_CHANNEL_ID, "9001"),
            (KEY_EXCLUDED_CHANNEL_IDS, &list_200),
        ]))
        .expect("200 entries must be accepted");
        assert_eq!(s.excluded_channel_ids().len(), 200);

        let list_201: String = (1..=201u64)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let err = StarboardSettings::parse(env(&[
            (KEY_MODE, "live"),
            (KEY_CHANNEL_ID, "9001"),
            (KEY_EXCLUDED_CHANNEL_IDS, &list_201),
        ]))
        .unwrap_err();
        assert_eq!(err.key, KEY_EXCLUDED_CHANNEL_IDS);
        assert_eq!(err.kind, SettingsErrorKind::TooManyEntries);
    }

    #[test]
    fn settings_excluded_channels_malformed_or_zero_entry_fails_whole_key() {
        let zero_err = StarboardSettings::parse(env(&[
            (KEY_MODE, "live"),
            (KEY_CHANNEL_ID, "9001"),
            (KEY_EXCLUDED_CHANNEL_IDS, "100, 0, 200"),
        ]))
        .unwrap_err();
        assert_eq!(zero_err.key, KEY_EXCLUDED_CHANNEL_IDS);
        assert_eq!(zero_err.kind, SettingsErrorKind::ZeroId);

        for bad in [
            "100, abc, 200",
            "100,,200",
            ",",
            ",100",
            "100,",
            "100, -5",
            "100, +5",
            "100, \u{ff12}\u{ff10}\u{ff10}",
            "100, 18446744073709551616",
        ] {
            let err = StarboardSettings::parse(env(&[
                (KEY_MODE, "live"),
                (KEY_CHANNEL_ID, "9001"),
                (KEY_EXCLUDED_CHANNEL_IDS, bad),
            ]))
            .unwrap_err();
            assert_eq!(err.key, KEY_EXCLUDED_CHANNEL_IDS, "bad={bad:?}");
            assert_eq!(err.kind, SettingsErrorKind::Malformed, "bad={bad:?}");
        }
    }

    // =======================================================================
    // 2. Eligibility matrix tests
    // =======================================================================

    #[test]
    fn eligibility_accepts_normal_guild_channel() {
        let settings = live_settings();
        assert_eq!(eligible(eligible_facts(), &settings), Ok(()));
    }

    #[test]
    fn eligibility_matrix_refuses_each_ineligible_reason() {
        let settings = live_settings();
        let base = eligible_facts();

        let unknown = ChannelFacts {
            is_unknown: true,
            ..base
        };
        assert_eq!(eligible(unknown, &settings), Err(Ineligible::UnknownFacts));

        let zero_channel = ChannelFacts {
            channel_id: 0,
            ..base
        };
        assert_eq!(eligible(zero_channel, &settings), Err(Ineligible::ZeroId));

        let zero_category = ChannelFacts {
            category_id: Some(0),
            ..base
        };
        assert_eq!(eligible(zero_category, &settings), Err(Ineligible::ZeroId));

        let dm = ChannelFacts {
            is_dm: true,
            ..base
        };
        assert_eq!(eligible(dm, &settings), Err(Ineligible::Dm));

        let ticket = ChannelFacts {
            is_ticket: true,
            ..base
        };
        assert_eq!(eligible(ticket, &settings), Err(Ineligible::Ticket));

        let log_excluded = ChannelFacts {
            is_log_excluded: true,
            ..base
        };
        assert_eq!(
            eligible(log_excluded, &settings),
            Err(Ineligible::LogExcluded)
        );

        let board = ChannelFacts {
            channel_id: BOARD_CH,
            ..base
        };
        assert_eq!(eligible(board, &settings), Err(Ineligible::BoardChannel));

        let excluded_ch = ChannelFacts {
            channel_id: EXCLUDED_CH,
            ..base
        };
        assert_eq!(
            eligible(excluded_ch, &settings),
            Err(Ineligible::ExcludedChannel)
        );

        let excluded_cat = ChannelFacts {
            channel_id: GENERAL_CH,
            category_id: Some(EXCLUDED_CAT),
            ..base
        };
        assert_eq!(
            eligible(excluded_cat, &settings),
            Err(Ineligible::ExcludedChannel)
        );
    }

    // =======================================================================
    // 2b. Per-channel exclusion list (owner chooses excluded ids; no content rules)
    // =======================================================================

    const THREAD_ID: u64 = 1_500;

    fn thread_facts(parent_channel: u64, category: Option<u64>) -> ChannelFacts {
        ChannelFacts {
            channel_id: THREAD_ID,
            category_id: category,
            parent_channel_id: Some(parent_channel),
            ..eligible_facts()
        }
    }

    #[test]
    fn exclusion_by_channel_id_refuses_that_channel_only() {
        let settings = live_settings();
        let excluded = ChannelFacts {
            channel_id: EXCLUDED_CH,
            ..eligible_facts()
        };
        assert_eq!(
            eligible(excluded, &settings),
            Err(Ineligible::ExcludedChannel)
        );
        assert_eq!(eligible(eligible_facts(), &settings), Ok(()));
    }

    #[test]
    fn exclusion_by_category_id_refuses_every_channel_in_it() {
        let settings = live_settings();
        for channel_id in [GENERAL_CH, 1_002, 1_003] {
            let facts = ChannelFacts {
                channel_id,
                category_id: Some(EXCLUDED_CAT),
                ..eligible_facts()
            };
            assert_eq!(
                eligible(facts, &settings),
                Err(Ineligible::ExcludedChannel),
                "channel {channel_id}"
            );
        }
    }

    #[test]
    fn exclusion_thread_whose_parent_channel_is_excluded_is_refused() {
        let settings = live_settings();
        // The thread's own id and its category are not listed; only the parent channel is.
        let facts = thread_facts(EXCLUDED_CH, Some(NORMAL_CAT));
        assert_eq!(eligible(facts, &settings), Err(Ineligible::ExcludedChannel));
        // Same with no category at all.
        let no_category = thread_facts(EXCLUDED_CH, None);
        assert_eq!(
            eligible(no_category, &settings),
            Err(Ineligible::ExcludedChannel)
        );
    }

    #[test]
    fn exclusion_thread_in_plain_channel_inside_excluded_category_is_refused() {
        // Before `parent_channel_id`, a thread carried one parent id: either its parent
        // channel or that channel's category. With the category listed and the parent
        // channel not listed, only the category fact can refuse the thread.
        let settings = live_settings();
        let facts = thread_facts(GENERAL_CH, Some(EXCLUDED_CAT));
        assert_eq!(eligible(facts, &settings), Err(Ineligible::ExcludedChannel));
    }

    #[test]
    fn exclusion_thread_with_both_parent_and_category_excluded_is_refused() {
        let settings = live_settings();
        let facts = thread_facts(EXCLUDED_CH, Some(EXCLUDED_CAT));
        assert_eq!(eligible(facts, &settings), Err(Ineligible::ExcludedChannel));
    }

    #[test]
    fn exclusion_thread_in_plain_channel_and_plain_category_is_admitted() {
        let settings = live_settings();
        let facts = thread_facts(GENERAL_CH, Some(NORMAL_CAT));
        assert_eq!(eligible(facts, &settings), Ok(()));
        assert_eq!(eligible(thread_facts(GENERAL_CH, None), &settings), Ok(()));
    }

    #[test]
    fn exclusion_zero_parent_channel_id_is_refused_as_zero_id() {
        let settings = live_settings();
        let facts = thread_facts(0, Some(NORMAL_CAT));
        assert_eq!(eligible(facts, &settings), Err(Ineligible::ZeroId));
    }

    #[test]
    fn exclusion_empty_list_excludes_nothing() {
        for raw in [None, Some(""), Some("   ")] {
            let mut pairs = vec![(KEY_MODE, "live"), (KEY_CHANNEL_ID, "9001")];
            if let Some(value) = raw {
                pairs.push((KEY_EXCLUDED_CHANNEL_IDS, value));
            }
            let settings = StarboardSettings::parse(env(&pairs)).expect("empty list parses");
            assert!(settings.excluded_channel_ids().is_empty(), "raw={raw:?}");
            // Ids that the populated list refuses are admitted when the list is empty.
            let channel = ChannelFacts {
                channel_id: EXCLUDED_CH,
                ..eligible_facts()
            };
            let category = ChannelFacts {
                category_id: Some(EXCLUDED_CAT),
                ..eligible_facts()
            };
            for facts in [
                channel,
                category,
                thread_facts(EXCLUDED_CH, Some(EXCLUDED_CAT)),
            ] {
                assert_eq!(eligible(facts, &settings), Ok(()), "raw={raw:?}");
            }
        }
    }

    #[test]
    fn exclusion_malformed_list_is_an_error_never_a_silently_empty_list() {
        for bad in ["abc", "100, abc", "100,,200", "0", "100 200", "-1"] {
            for mode in ["live", "shadow", "off"] {
                let result = StarboardSettings::parse(env(&[
                    (KEY_MODE, mode),
                    (KEY_CHANNEL_ID, "9001"),
                    (KEY_EXCLUDED_CHANNEL_IDS, bad),
                ]));
                let err = result.expect_err("malformed excluded list must be an error");
                assert_eq!(err.key, KEY_EXCLUDED_CHANNEL_IDS, "bad={bad:?} mode={mode}");
            }
        }
    }

    // =======================================================================
    // 3. count_stars tests
    // =======================================================================

    #[test]
    fn count_stars_filters_bots_zeros_duplicates_and_counts_author() {
        let reactors = [
            Reactor::human(AUTHOR_ID),
            Reactor::human(AUTHOR_ID),
            Reactor::human(5_001),
            Reactor::human(5_002),
            Reactor::human(5_001),
            Reactor::bot(6_001),
            Reactor::bot(AUTHOR_ID),
            Reactor::human(0),
            Reactor::bot(0),
        ];
        assert_eq!(count_stars(&reactors, AUTHOR_ID), 3);
    }

    #[test]
    fn count_stars_author_self_star_alone_counts_as_one() {
        assert_eq!(count_stars(&[Reactor::human(AUTHOR_ID)], AUTHOR_ID), 1);
        assert_eq!(count_stars(&[Reactor::bot(AUTHOR_ID)], AUTHOR_ID), 0);
    }

    #[test]
    fn count_stars_hostile_one_million_entries_is_bounded_and_exact() {
        let mut hostile = Vec::with_capacity(1_000_000);
        for i in 0..1_000_000u64 {
            match i % 4 {
                0 => hostile.push(Reactor::human(0)),
                1 => hostile.push(Reactor::bot(10_000 + (i % 500))),
                2 => hostile.push(Reactor::human(AUTHOR_ID)),
                _ => hostile.push(Reactor::human(1 + ((i / 4) % 250))),
            }
        }
        // 250 distinct non-zero human ids (1..=250) plus AUTHOR_ID (4001) = 251.
        assert_eq!(count_stars(&hostile, AUTHOR_ID), 251);
    }

    // =======================================================================
    // 4. State machine tests
    // =======================================================================

    #[test]
    fn state_machine_full_table_exhaustively_verified() {
        let live = live_settings();
        let shadow = shadow_settings();
        let off = off_settings();
        let ok_facts = eligible_facts();
        let bad_facts = ChannelFacts {
            is_ticket: true,
            ..ok_facts
        };

        let row_none: Option<Row> = None;
        let row_pending = Some(Row {
            state: RowState::Pending,
            board_message: None,
            count: 2,
        });
        let row_posted = Some(Row {
            state: RowState::Posted,
            board_message: Some(77_001),
            count: 3,
        });
        let row_deleted = Some(Row {
            state: RowState::Deleted,
            board_message: None,
            count: 3,
        });
        let row_staff = Some(Row {
            state: RowState::RemovedByStaff,
            board_message: Some(77_001),
            count: 3,
        });

        let rows = [row_none, row_pending, row_posted, row_deleted, row_staff];
        let events = [
            Event::StarsChanged { count: 0 },
            Event::StarsChanged { count: 2 },
            Event::StarsChanged { count: 3 },
            Event::StarsChanged { count: 5 },
            Event::SourceDeleted,
            Event::SourceEdited,
            Event::BoardPostDeleted,
        ];

        // Literal expected grid (rows x events), written by hand, NOT derived from decide().
        // Threshold 3; the Posted row holds count 3.
        const N: Decision = Decision::NoAction;
        const P: Decision = Decision::Post;
        let grid: [[Decision; 7]; 5] = [
            // none
            [N, N, P, P, N, N, N],
            // pending
            [N, N, P, P, N, N, N],
            // posted(3)
            [
                Decision::UpdateCount(0),
                Decision::UpdateCount(2),
                N,
                Decision::UpdateCount(5),
                Decision::RemovePostAndRow,
                N,
                Decision::MarkRemovedByStaff,
            ],
            // deleted
            [N, N, N, N, N, N, N],
            // removed by staff
            [N, N, N, N, N, N, N],
        ];

        for (ri, row) in rows.iter().enumerate() {
            for (ei, &event) in events.iter().enumerate() {
                // Off mode always ignores with ModeOff.
                assert_eq!(
                    decide(event, row.as_ref(), &off, ok_facts),
                    Decision::Ignore(Reason::ModeOff)
                );
                assert_eq!(
                    decide(event, row.as_ref(), &off, bad_facts),
                    Decision::Ignore(Reason::ModeOff)
                );

                // Ineligible channel always ignores in Live and Shadow.
                assert_eq!(
                    decide(event, row.as_ref(), &live, bad_facts),
                    Decision::Ignore(Reason::Ineligible(Ineligible::Ticket))
                );
                assert_eq!(
                    decide(event, row.as_ref(), &shadow, bad_facts),
                    Decision::Ignore(Reason::Ineligible(Ineligible::Ticket))
                );

                let live_decision = decide(event, row.as_ref(), &live, ok_facts);
                let shadow_decision = decide(event, row.as_ref(), &shadow, ok_facts);
                let expected = grid[ri][ei];
                assert_eq!(live_decision, expected, "event={event:?} row={row:?}");
                assert_eq!(shadow_decision, live_decision, "shadow must match live");
            }
        }
    }

    #[test]
    fn state_machine_oscillation_2_3_2_3_posts_once_and_never_removes() {
        let settings = live_settings();
        let facts = eligible_facts();

        // 2 stars: below threshold -> NoAction
        assert_eq!(
            decide(Event::StarsChanged { count: 2 }, None, &settings, facts),
            Decision::NoAction
        );

        // Reaches 3 exactly -> Post
        assert_eq!(
            decide(Event::StarsChanged { count: 3 }, None, &settings, facts),
            Decision::Post
        );
        let mut row = Row {
            state: RowState::Posted,
            board_message: Some(88_001),
            count: 3,
        };

        // Drops back to 2 -> UpdateCount(2), NEVER removes the post
        assert_eq!(
            decide(
                Event::StarsChanged { count: 2 },
                Some(&row),
                &settings,
                facts
            ),
            Decision::UpdateCount(2)
        );
        row.count = 2;

        // Climbs back to 3 -> UpdateCount(3), NEVER posts a second time
        assert_eq!(
            decide(
                Event::StarsChanged { count: 3 },
                Some(&row),
                &settings,
                facts
            ),
            Decision::UpdateCount(3)
        );
    }

    #[test]
    fn state_machine_staff_removed_or_deleted_never_reposts() {
        let settings = live_settings();
        let facts = eligible_facts();

        let mut row = Row {
            state: RowState::Posted,
            board_message: Some(88_002),
            count: 3,
        };
        assert_eq!(
            decide(Event::BoardPostDeleted, Some(&row), &settings, facts),
            Decision::MarkRemovedByStaff
        );
        row.state = RowState::RemovedByStaff;

        for count in [0, 2, 3, 4, 50] {
            assert_eq!(
                decide(Event::StarsChanged { count }, Some(&row), &settings, facts),
                Decision::NoAction,
                "staff-removed row must never repost at count={count}"
            );
        }
    }

    #[test]
    fn state_machine_seeded_5000_random_sequences_match_naive_model_and_post_at_most_once() {
        let settings = live_settings();
        let facts = eligible_facts();
        let mut seed: u64 = 0x5EED_CAFE_1234_5678;
        let mut next_u32 = || -> u32 {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 32) as u32
        };

        for seq_idx in 0..5_000u32 {
            let mut row: Option<Row> = None;
            // Naive model state: (ever_posted, board_live, removed_by_staff, deleted, displayed_count)
            let mut ever_posted = false;
            let mut board_live = false;
            let mut terminal_closed = false;
            let mut displayed_count = 0u32;
            let mut post_decisions = 0u32;

            let steps = 8 + (next_u32() % 25);
            for _ in 0..steps {
                let r = next_u32();
                let event = match r % 7 {
                    0..=3 => Event::StarsChanged {
                        count: (r >> 3) % 7,
                    },
                    4 => Event::SourceEdited,
                    5 => Event::SourceDeleted,
                    _ => Event::BoardPostDeleted,
                };

                let decision = decide(event, row.as_ref(), &settings, facts);

                // Compute naive expected decision and transition.
                let expected = match event {
                    Event::SourceEdited => Decision::NoAction,
                    Event::SourceDeleted => {
                        if board_live {
                            Decision::RemovePostAndRow
                        } else {
                            Decision::NoAction
                        }
                    }
                    Event::BoardPostDeleted => {
                        if board_live {
                            Decision::MarkRemovedByStaff
                        } else {
                            Decision::NoAction
                        }
                    }
                    Event::StarsChanged { count } => {
                        if terminal_closed {
                            Decision::NoAction
                        } else if !ever_posted {
                            if count >= settings.threshold() {
                                Decision::Post
                            } else {
                                Decision::NoAction
                            }
                        } else if board_live && count != displayed_count {
                            Decision::UpdateCount(count)
                        } else {
                            Decision::NoAction
                        }
                    }
                };

                assert_eq!(
                    decision, expected,
                    "seq={seq_idx} event={event:?} row={row:?}"
                );

                match (decision, event) {
                    (Decision::Post, Event::StarsChanged { count }) => {
                        post_decisions += 1;
                        ever_posted = true;
                        board_live = true;
                        displayed_count = count;
                        row = Some(Row {
                            state: RowState::Posted,
                            board_message: Some(90_000 + u64::from(seq_idx)),
                            count,
                        });
                    }
                    (Decision::UpdateCount(new_count), _) => {
                        displayed_count = new_count;
                        if let Some(r) = row.as_mut() {
                            r.count = new_count;
                        }
                    }
                    (Decision::RemovePostAndRow, _) => {
                        board_live = false;
                        terminal_closed = true;
                        row = Some(Row {
                            state: RowState::Deleted,
                            board_message: None,
                            count: displayed_count,
                        });
                    }
                    (Decision::MarkRemovedByStaff, _) => {
                        board_live = false;
                        terminal_closed = true;
                        if let Some(r) = row.as_mut() {
                            r.state = RowState::RemovedByStaff;
                        }
                    }
                    _ => {
                        // Optionally simulate a Pending row before first post when below threshold
                        if !ever_posted && !terminal_closed && (r & 0x100) != 0 && row.is_none() {
                            if let Event::StarsChanged { count } = event {
                                row = Some(Row {
                                    state: RowState::Pending,
                                    board_message: None,
                                    count,
                                });
                            }
                        }
                    }
                }

                assert!(
                    post_decisions <= 1,
                    "source message posted more than once in sequence {seq_idx}"
                );
            }
        }
    }

    // =======================================================================
    // 5. render_post tests
    // =======================================================================

    #[test]
    fn render_post_header_has_star_and_plain_integer_count() {
        let src = SourceFacts {
            content: "hello".to_string(),
            attachments: Vec::new(),
        };
        let plan = render_post(src, 1_234, "https://discord.com/channels/1/2/3");
        assert_eq!(plan.header, format!("{STAR} 1234"));
    }

    #[test]
    fn render_post_truncates_to_1000_chars_on_multibyte_char_boundary() {
        let exact_1000 = "🦀".repeat(1_000);
        let plan_exact = render_post(
            SourceFacts {
                content: exact_1000.clone(),
                attachments: Vec::new(),
            },
            3,
            "https://discord.com/channels/1/2/3",
        );
        assert_eq!(plan_exact.body.chars().count(), 1_000);
        assert_eq!(plan_exact.body, exact_1000);

        let over_1001 = format!("{}é界", "🦀".repeat(999));
        let plan_over = render_post(
            SourceFacts {
                content: over_1001,
                attachments: Vec::new(),
            },
            3,
            "https://discord.com/channels/1/2/3",
        );
        assert_eq!(plan_over.body.chars().count(), MAX_BODY_CHARS);
        assert!(plan_over.body.ends_with(TRUNCATION_MARKER));
        assert_eq!(
            plan_over.body,
            format!("{}{TRUNCATION_MARKER}", "🦀".repeat(997))
        );
    }

    #[test]
    fn render_post_neutralises_every_mention_form() {
        let src = SourceFacts {
            content: "ping @everyone and @here and <@12345> and <@!12345> and <@&67890>"
                .to_string(),
            attachments: Vec::new(),
        };
        let plan = render_post(src, 4, "https://discord.com/channels/1/2/3");
        assert!(!plan.body.contains("@everyone"));
        assert!(!plan.body.contains("@here"));
        assert!(!plan.body.contains("<@12345>"));
        assert!(!plan.body.contains("<@!12345>"));
        assert!(!plan.body.contains("<@&67890>"));
        assert!(plan.body.contains("@\u{200B}everyone"));
        assert!(plan.body.contains("@\u{200B}here"));
        assert!(plan.body.contains("<@\u{200B}12345>"));
        assert!(plan.body.contains("<@\u{200B}!12345>"));
        assert!(plan.body.contains("<@\u{200B}&67890>"));
    }

    #[test]
    fn render_post_selects_first_https_image_attachment_only() {
        let src = SourceFacts {
            content: "look".to_string(),
            attachments: vec![
                AttachmentFacts::new("application/pdf", "https://cdn.example/doc.pdf"),
                AttachmentFacts::new("image/png", "http://cdn.example/insecure.png"),
                AttachmentFacts::new("image/png", "https://"),
                AttachmentFacts::new("image/webp", "https://cdn.example/first.webp"),
                AttachmentFacts::new("image/jpeg", "https://cdn.example/second.jpg"),
            ],
        };
        let plan = render_post(src, 3, "https://discord.com/channels/1/2/3");
        assert_eq!(
            plan.image_url.as_deref(),
            Some("https://cdn.example/first.webp")
        );
    }

    #[test]
    fn render_post_jump_url_accepted_only_with_discord_channels_prefix() {
        let src = SourceFacts {
            content: "hello".to_string(),
            attachments: Vec::new(),
        };
        let good = "https://discord.com/channels/10/20/30";
        let plan = render_post(src.clone(), 3, good);
        assert_eq!(plan.footer, Footer::JumpUrl(good.to_string()));
        assert_eq!(plan.footer.url(), Some(good));
        assert_eq!(plan.footer.reason_code(), None);

        for bad in [
            "",
            "http://discord.com/channels/10/20/30",
            "https://discordapp.com/channels/10/20/30",
            "https://evil.example/https://discord.com/channels/10/20/30",
            "https://discord.com/channels/",
            "https://discord.com/channels/10/20/30 @everyone",
            "https://discord.com/channels/10/20/30\n",
        ] {
            let rejected = render_post(src.clone(), 3, bad);
            assert_eq!(
                rejected.footer,
                Footer::Omitted(JumpUrlError::JumpUrlRejected),
                "bad={bad:?}"
            );
            assert_eq!(rejected.footer.url(), None);
            assert_eq!(rejected.footer.reason_code(), Some("jump_url_rejected"));
        }
    }

    #[test]
    fn render_post_empty_text_without_image_uses_placeholder_but_with_image_does_not() {
        let empty_no_img = SourceFacts {
            content: "   \n\t  ".to_string(),
            attachments: Vec::new(),
        };
        let plan_no_img = render_post(empty_no_img, 3, "https://discord.com/channels/1/2/3");
        assert_eq!(plan_no_img.body, EMPTY_BODY_PLACEHOLDER);
        assert!(!plan_no_img.body.is_empty());

        let empty_with_img = SourceFacts {
            content: "   ".to_string(),
            attachments: vec![AttachmentFacts::new(
                "image/png",
                "https://cdn.example/pic.png",
            )],
        };
        let plan_with_img = render_post(empty_with_img, 3, "https://discord.com/channels/1/2/3");
        assert_eq!(plan_with_img.body, "");
        assert_eq!(
            plan_with_img.image_url.as_deref(),
            Some("https://cdn.example/pic.png")
        );
    }

    #[test]
    fn sentinel_errors_and_refusals_never_leak_ids_text_or_urls() {
        let sentinel_id = "987654321098765432";
        let sentinel_text = "S3CR3T_VALUE_TOKEN";
        let sentinel_url = "https://secret.example/private/path";

        let err_ch =
            StarboardSettings::parse(env(&[(KEY_MODE, "live"), (KEY_CHANNEL_ID, sentinel_text)]))
                .unwrap_err();
        let err_thresh = StarboardSettings::parse(env(&[
            (KEY_MODE, "live"),
            (KEY_CHANNEL_ID, "9001"),
            (KEY_THRESHOLD, sentinel_id),
        ]))
        .unwrap_err();
        let err_excl = StarboardSettings::parse(env(&[
            (KEY_MODE, "live"),
            (KEY_CHANNEL_ID, "9001"),
            (KEY_EXCLUDED_CHANNEL_IDS, sentinel_url),
        ]))
        .unwrap_err();

        let plan = render_post(
            SourceFacts {
                content: "ok".to_string(),
                attachments: Vec::new(),
            },
            3,
            sentinel_url,
        );

        let mut combined = format!(
            "{err_ch:?} {err_ch} {err_thresh:?} {err_thresh} {err_excl:?} {err_excl} {:?}",
            plan.footer
        );
        for reason in [
            Ineligible::UnknownFacts,
            Ineligible::ZeroId,
            Ineligible::Dm,
            Ineligible::Ticket,
            Ineligible::LogExcluded,
            Ineligible::BoardChannel,
            Ineligible::ExcludedChannel,
        ] {
            combined.push_str(&format!(
                " {reason:?} {reason} {:?} {}",
                Reason::Ineligible(reason),
                Reason::Ineligible(reason)
            ));
        }

        assert!(!combined.contains(sentinel_id));
        assert!(!combined.contains(sentinel_text));
        assert!(!combined.contains(sentinel_url));
    }

    #[test]
    fn settings_present_but_malformed_value_is_an_error_even_when_mode_is_off() {
        for (key, bad) in [
            (KEY_THRESHOLD, "99"),
            (KEY_CHANNEL_ID, "abc"),
            (KEY_EXCLUDED_CHANNEL_IDS, "1,x"),
        ] {
            let err = StarboardSettings::parse(env(&[(KEY_MODE, "off"), (key, bad)])).unwrap_err();
            assert_eq!(err.key, key);
        }
    }

    #[test]
    fn settings_debug_never_prints_ids() {
        let s = StarboardSettings::parse(env(&[
            (KEY_MODE, "live"),
            (KEY_CHANNEL_ID, "987654321098765432"),
            (
                KEY_EXCLUDED_CHANNEL_IDS,
                "123456789012345678, 223456789012345678",
            ),
        ]))
        .expect("valid settings");
        let shown = format!("{s:?}");
        for id in [
            "987654321098765432",
            "123456789012345678",
            "223456789012345678",
        ] {
            assert!(!shown.contains(id), "settings Debug leaked an id");
        }
        assert!(shown.contains("Live"));
    }

    #[test]
    fn render_post_jump_url_refuses_the_whole_odd_spelling_class() {
        let src = SourceFacts::default();
        for ok in [
            "https://discord.com/channels/1/2",
            "https://discord.com/channels/10/20/30",
        ] {
            assert_eq!(render_post(src.clone(), 3, ok).footer.url(), Some(ok));
        }
        for bad in [
            "https://discord.com/channels/1",
            "https://discord.com/channels/1/2/3/4",
            "https://discord.com/channels/1//3",
            "https://discord.com/channels/1/2/3?x=1",
            "https://discord.com/channels/1/2/3#frag",
            "https://discord.com/channels/1/2/3\u{200B}",
            "https://discord.com/channels/1/2/3\u{0}",
            "https://discord.com/channels/\u{ff11}/2/3",
            "https://discord.com/channels/@me/2/3",
            "https://discord.com/channels/1/2/3)[x](http://e.example",
            "HTTPS://discord.com/channels/1/2/3",
        ] {
            assert_eq!(
                render_post(src.clone(), 3, bad).footer,
                Footer::Omitted(JumpUrlError::JumpUrlRejected),
                "bad={bad:?}"
            );
        }
    }

    #[test]
    fn render_post_image_url_refuses_odd_spellings_and_overlong() {
        let long = format!("https://cdn.example/{}", "a".repeat(MAX_IMAGE_URL_LEN));
        let at_limit = format!(
            "https://cdn.example/{}",
            "a".repeat(MAX_IMAGE_URL_LEN - "https://cdn.example/".len())
        );
        assert_eq!(at_limit.len(), MAX_IMAGE_URL_LEN);
        let src = SourceFacts {
            content: "x".to_string(),
            attachments: vec![
                AttachmentFacts::new("image/png", "https://cdn.example/a b.png"),
                AttachmentFacts::new("image/png", "https://cdn.example/a\u{0}.png"),
                AttachmentFacts::new("image/png", "https://cdn.example/\u{e9}.png"),
                AttachmentFacts::new("image/png", "https://cdn.example/\u{200B}.png"),
                AttachmentFacts::new("image/png", long),
                AttachmentFacts::new("", "https://cdn.example/no-type.png"),
                AttachmentFacts::new("IMAGE/PNG", at_limit.clone()),
            ],
        };
        let plan = render_post(src, 3, "https://discord.com/channels/1/2/3");
        assert_eq!(plan.image_url.as_deref(), Some(at_limit.as_str()));
    }

    #[test]
    fn render_post_mention_edge_forms_are_inert_even_after_truncation() {
        let nasty = format!("@@everyone <@<@1>> @here@here {}", "@".repeat(2_000));
        let plan = render_post(
            SourceFacts {
                content: nasty,
                attachments: Vec::new(),
            },
            3,
            "https://discord.com/channels/1/2/3",
        );
        assert!(plan.body.chars().count() <= MAX_BODY_CHARS);
        assert!(plan.body.ends_with(TRUNCATION_MARKER));
        let chars: Vec<char> = plan.body.chars().collect();
        for (i, c) in chars.iter().enumerate() {
            if *c == '@' {
                assert_eq!(chars.get(i + 1), Some(&'\u{200B}'), "bare @ at {i}");
            }
        }
    }

    #[test]
    fn sweep_ineligible_events_are_always_ignored() {
        let settings = live_settings();
        let mut seed: u64 = 0xABCD_EF01_2345_6789;
        let mut next = || -> u32 {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as u32
        };
        for _ in 0..5_000 {
            let r = next();
            let facts = match r % 5 {
                0 => ChannelFacts {
                    is_dm: true,
                    ..eligible_facts()
                },
                1 => ChannelFacts {
                    is_ticket: true,
                    ..eligible_facts()
                },
                2 => ChannelFacts {
                    is_log_excluded: true,
                    ..eligible_facts()
                },
                3 => ChannelFacts {
                    is_unknown: true,
                    ..eligible_facts()
                },
                _ => ChannelFacts {
                    channel_id: BOARD_CH,
                    ..eligible_facts()
                },
            };
            let event = match (r >> 3) % 4 {
                0 => Event::StarsChanged {
                    count: (r >> 5) % 60,
                },
                1 => Event::SourceDeleted,
                2 => Event::SourceEdited,
                _ => Event::BoardPostDeleted,
            };
            let row = Row {
                state: match (r >> 9) % 4 {
                    0 => RowState::Pending,
                    1 => RowState::Posted,
                    2 => RowState::Deleted,
                    _ => RowState::RemovedByStaff,
                },
                board_message: Some(1),
                count: (r >> 11) % 60,
            };
            for row_opt in [None, Some(&row)] {
                assert!(matches!(
                    decide(event, row_opt, &settings, facts),
                    Decision::Ignore(Reason::Ineligible(_))
                ));
            }
        }
    }

    #[test]
    fn state_machine_threshold_bounds_respect_configured_threshold() {
        for threshold in [MIN_THRESHOLD, 3, MAX_THRESHOLD] {
            let settings = StarboardSettings {
                threshold,
                ..live_settings()
            };
            let at = |count| {
                decide(
                    Event::StarsChanged { count },
                    None,
                    &settings,
                    eligible_facts(),
                )
            };
            assert_eq!(at(threshold - 1), Decision::NoAction);
            assert_eq!(at(threshold), Decision::Post);
            assert_eq!(at(threshold + 1), Decision::Post);
            assert_eq!(at(u32::MAX), Decision::Post);
        }
    }
}

// ---------------------------------------------------------------------------
// Additional tests (second RED commit): sentinel on settings, hostile URLs, literal table,
// mention principle, threshold variants and a runtime-style liveness sweep.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod more_tests {
    use super::*;

    fn settings(mode: Mode, threshold: u32) -> StarboardSettings {
        StarboardSettings {
            mode,
            channel_id: Some(9_001),
            threshold,
            excluded_channel_ids: vec![3_001, 3_002],
        }
    }

    fn facts() -> ChannelFacts {
        ChannelFacts {
            channel_id: 1_001,
            category_id: Some(2_001),
            parent_channel_id: None,
            is_dm: false,
            is_ticket: false,
            is_log_excluded: false,
            is_unknown: false,
        }
    }

    fn posted(count: u32) -> Row {
        Row {
            state: RowState::Posted,
            board_message: Some(77),
            count,
        }
    }

    fn row(state: RowState, count: u32) -> Row {
        Row {
            state,
            board_message: None,
            count,
        }
    }

    fn src(text: &str) -> SourceFacts {
        SourceFacts {
            content: text.to_string(),
            attachments: Vec::new(),
        }
    }

    const JUMP: &str = "https://discord.com/channels/1/2/3";

    fn lcg(seed: &mut u64) -> u32 {
        *seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (*seed >> 32) as u32
    }

    #[test]
    fn settings_debug_and_display_never_show_ids() {
        let s = StarboardSettings {
            mode: Mode::Live,
            channel_id: Some(987_654_321_098_765_432),
            threshold: 3,
            excluded_channel_ids: vec![111_222_333_444_555_666],
        };
        let text = format!("{s:?} {s:#?}");
        assert!(!text.contains("987654321098765432"), "{text}");
        assert!(!text.contains("111222333444555666"), "{text}");
    }

    #[test]
    fn parsed_settings_debug_never_show_ids() {
        let s = StarboardSettings::parse(|k| match k {
            KEY_MODE => Some("live".into()),
            KEY_CHANNEL_ID => Some("424242424242".into()),
            KEY_EXCLUDED_CHANNEL_IDS => Some("171717171717,181818181818".into()),
            _ => None,
        })
        .unwrap();
        let text = format!("{s:?}");
        for id in ["424242424242", "171717171717", "181818181818"] {
            assert!(!text.contains(id), "{text}");
        }
    }

    #[test]
    fn settings_errors_never_echo_hostile_values_for_any_key() {
        let hostile = "ZZ_SENTINEL_123456789";
        for key in [KEY_CHANNEL_ID, KEY_THRESHOLD, KEY_EXCLUDED_CHANNEL_IDS] {
            let err = StarboardSettings::parse(|k| {
                if k == key {
                    Some(hostile.to_string())
                } else if k == KEY_MODE {
                    Some("live".into())
                } else if k == KEY_CHANNEL_ID {
                    Some("9001".into())
                } else {
                    None
                }
            })
            .unwrap_err();
            assert_eq!(err.key(), key);
            let text = format!("{err:?} {err} {}", err.code());
            assert!(!text.contains("SENTINEL") && !text.contains("123456789"));
        }
    }

    #[test]
    fn settings_mode_off_ignores_missing_board_and_keeps_defaults() {
        let s =
            StarboardSettings::parse(|k| (k == KEY_THRESHOLD).then(|| "7".to_string())).unwrap();
        assert_eq!(s.mode(), Mode::Off);
        assert_eq!(s.threshold(), 7);
        assert_eq!(s.channel_id(), None);
    }

    #[test]
    fn settings_board_id_accepts_u64_max() {
        let s = StarboardSettings::parse(|k| match k {
            KEY_MODE => Some("shadow".into()),
            KEY_CHANNEL_ID => Some("18446744073709551615".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(s.channel_id(), Some(u64::MAX));
        assert_eq!(s.mode(), Mode::Shadow);
    }

    #[test]
    fn eligibility_unknown_wins_over_every_other_fact() {
        let all_bad = ChannelFacts {
            channel_id: 0,
            category_id: Some(0),
            parent_channel_id: Some(0),
            is_dm: true,
            is_ticket: true,
            is_log_excluded: true,
            is_unknown: true,
        };
        let s = settings(Mode::Live, 3);
        assert_eq!(eligible(all_bad, &s), Err(Ineligible::UnknownFacts));
        let no_unknown = ChannelFacts {
            is_unknown: false,
            ..all_bad
        };
        assert_eq!(eligible(no_unknown, &s), Err(Ineligible::ZeroId));
    }

    #[test]
    fn eligibility_each_privacy_flag_alone_refuses_and_none_allows() {
        let s = settings(Mode::Live, 3);
        for (dm, ticket, log, want) in [
            (true, false, false, Ineligible::Dm),
            (false, true, false, Ineligible::Ticket),
            (false, false, true, Ineligible::LogExcluded),
        ] {
            let f = ChannelFacts {
                is_dm: dm,
                is_ticket: ticket,
                is_log_excluded: log,
                ..facts()
            };
            assert_eq!(eligible(f, &s), Err(want));
        }
        let no_category = ChannelFacts {
            category_id: None,
            ..facts()
        };
        assert_eq!(eligible(no_category, &s), Ok(()));
    }

    #[test]
    fn eligibility_board_channel_refused_but_board_id_as_category_is_not_the_board() {
        let s = settings(Mode::Shadow, 3);
        let f = ChannelFacts {
            channel_id: 9_001,
            category_id: None,
            ..facts()
        };
        assert_eq!(eligible(f, &s), Err(Ineligible::BoardChannel));
        let g = ChannelFacts {
            category_id: Some(9_001),
            ..facts()
        };
        assert_eq!(eligible(g, &s), Ok(()));
    }

    #[test]
    fn eligibility_off_settings_without_board_id_still_refuse_privacy_cases() {
        let s = StarboardSettings {
            mode: Mode::Off,
            channel_id: None,
            threshold: 3,
            excluded_channel_ids: Vec::new(),
        };
        let f = ChannelFacts {
            is_ticket: true,
            ..facts()
        };
        assert_eq!(eligible(f, &s), Err(Ineligible::Ticket));
        assert_eq!(eligible(facts(), &s), Ok(()));
    }

    #[test]
    fn count_stars_is_order_independent_and_author_never_special() {
        let a = [
            Reactor::human(10),
            Reactor::human(20),
            Reactor::human(30),
            Reactor::bot(40),
        ];
        let mut b = a;
        b.reverse();
        assert_eq!(count_stars(&a, 20), 3);
        assert_eq!(count_stars(&b, 20), 3);
        assert_eq!(count_stars(&a, 999), 3);
        assert_eq!(count_stars(&a, 0), 3);
        assert_eq!(count_stars(&[], 5), 0);
    }

    #[test]
    fn count_stars_same_id_as_bot_and_human_counts_the_human_once() {
        let r = [Reactor::bot(5), Reactor::human(5), Reactor::human(5)];
        assert_eq!(count_stars(&r, 1), 1);
        let only_bots: Vec<Reactor> = (1..=50).map(Reactor::bot).collect();
        assert_eq!(count_stars(&only_bots, 1), 0);
        let only_zero = [Reactor::human(0); 10];
        assert_eq!(count_stars(&only_zero, 0), 0);
    }

    #[test]
    fn count_stars_million_identical_entries_is_one() {
        let hostile = vec![Reactor::human(7); 1_000_000];
        assert_eq!(count_stars(&hostile, 7), 1);
    }

    #[test]
    fn decide_literal_table_default_threshold() {
        let live = settings(Mode::Live, 3);
        let f = facts();
        let d = |e, r: Option<Row>| decide(e, r.as_ref(), &live, f);
        let sc = |count| Event::StarsChanged { count };
        assert_eq!(d(sc(0), None), Decision::NoAction);
        assert_eq!(d(sc(2), None), Decision::NoAction);
        assert_eq!(d(sc(3), None), Decision::Post);
        assert_eq!(d(sc(4), None), Decision::Post);
        assert_eq!(d(Event::SourceDeleted, None), Decision::NoAction);
        assert_eq!(d(Event::SourceEdited, None), Decision::NoAction);
        assert_eq!(d(Event::BoardPostDeleted, None), Decision::NoAction);
        let p = Some(row(RowState::Pending, 0));
        assert_eq!(d(sc(2), p), Decision::NoAction);
        assert_eq!(d(sc(3), p), Decision::Post);
        assert_eq!(d(Event::SourceDeleted, p), Decision::NoAction);
        assert_eq!(d(Event::BoardPostDeleted, p), Decision::NoAction);
        assert_eq!(d(Event::SourceEdited, p), Decision::NoAction);
        let r = Some(posted(3));
        assert_eq!(d(sc(3), r), Decision::NoAction);
        assert_eq!(d(sc(4), r), Decision::UpdateCount(4));
        assert_eq!(d(sc(2), r), Decision::UpdateCount(2));
        assert_eq!(d(sc(0), r), Decision::UpdateCount(0));
        assert_eq!(d(Event::SourceDeleted, r), Decision::RemovePostAndRow);
        assert_eq!(d(Event::SourceEdited, r), Decision::NoAction);
        assert_eq!(d(Event::BoardPostDeleted, r), Decision::MarkRemovedByStaff);
        for st in [RowState::Deleted, RowState::RemovedByStaff] {
            let t = Some(row(st, 3));
            for c in [0, 2, 3, 4, 50] {
                assert_eq!(d(sc(c), t), Decision::NoAction, "{st:?} {c}");
            }
            assert_eq!(d(Event::SourceDeleted, t), Decision::NoAction);
            assert_eq!(d(Event::SourceEdited, t), Decision::NoAction);
            assert_eq!(d(Event::BoardPostDeleted, t), Decision::NoAction);
        }
    }

    #[test]
    fn decide_threshold_bounds_follow_the_setting_exactly() {
        for threshold in [MIN_THRESHOLD, 3, 10, MAX_THRESHOLD] {
            let s = settings(Mode::Live, threshold);
            let below = Event::StarsChanged {
                count: threshold - 1,
            };
            let at = Event::StarsChanged { count: threshold };
            let above = Event::StarsChanged {
                count: threshold + 1,
            };
            assert_eq!(decide(below, None, &s, facts()), Decision::NoAction);
            assert_eq!(decide(at, None, &s, facts()), Decision::Post);
            assert_eq!(decide(above, None, &s, facts()), Decision::Post);
        }
    }

    #[test]
    fn decide_drop_below_threshold_updates_but_never_removes_in_every_mode() {
        for mode in [Mode::Live, Mode::Shadow] {
            let s = settings(mode, 3);
            for current in [3, 4, 10, 50] {
                for count in 0..3 {
                    let r = posted(current);
                    let d = decide(Event::StarsChanged { count }, Some(&r), &s, facts());
                    assert_eq!(d, Decision::UpdateCount(count));
                }
            }
        }
    }

    #[test]
    fn decide_off_is_inert_for_every_event_and_row_even_with_unknown_facts() {
        let off = settings(Mode::Off, 3);
        let unknown = ChannelFacts {
            is_unknown: true,
            ..facts()
        };
        let rows = [
            None,
            Some(row(RowState::Pending, 0)),
            Some(posted(5)),
            Some(row(RowState::Deleted, 5)),
            Some(row(RowState::RemovedByStaff, 5)),
        ];
        for r in rows {
            for e in [
                Event::StarsChanged { count: 9 },
                Event::SourceDeleted,
                Event::SourceEdited,
                Event::BoardPostDeleted,
            ] {
                for f in [facts(), unknown] {
                    assert_eq!(
                        decide(e, r.as_ref(), &off, f),
                        Decision::Ignore(Reason::ModeOff)
                    );
                }
            }
        }
    }

    #[test]
    fn decide_every_ineligible_reason_ignores_every_event() {
        let s = settings(Mode::Live, 3);
        let base = facts();
        let bad = [
            ChannelFacts {
                is_dm: true,
                ..base
            },
            ChannelFacts {
                is_ticket: true,
                ..base
            },
            ChannelFacts {
                is_log_excluded: true,
                ..base
            },
            ChannelFacts {
                is_unknown: true,
                ..base
            },
            ChannelFacts {
                channel_id: 9_001,
                ..base
            },
            ChannelFacts {
                channel_id: 3_001,
                ..base
            },
            ChannelFacts {
                category_id: Some(3_002),
                ..base
            },
        ];
        for f in bad {
            let expect = Decision::Ignore(Reason::Ineligible(eligible(f, &s).unwrap_err()));
            for r in [None, Some(posted(3))] {
                for e in [
                    Event::StarsChanged { count: 5 },
                    Event::SourceDeleted,
                    Event::SourceEdited,
                    Event::BoardPostDeleted,
                ] {
                    assert_eq!(decide(e, r.as_ref(), &s, f), expect);
                }
            }
        }
    }

    #[test]
    fn decide_post_then_applied_row_never_posts_again() {
        let s = settings(Mode::Live, 3);
        let e = Event::StarsChanged { count: 3 };
        assert_eq!(decide(e, None, &s, facts()), Decision::Post);
        let after = posted(3);
        for c in 0..60 {
            let d = decide(Event::StarsChanged { count: c }, Some(&after), &s, facts());
            assert_ne!(d, Decision::Post, "count {c}");
        }
    }

    #[test]
    fn sweep_runtime_model_applies_decisions_and_posts_at_most_once() {
        let mut seed = 0xD1CE_F00D_0BAD_5EEDu64;
        for seq in 0..5_000u32 {
            let threshold = MIN_THRESHOLD + lcg(&mut seed) % 6;
            let live = settings(Mode::Live, threshold);
            let shadow = settings(Mode::Shadow, threshold);
            let mut store: Option<Row> = None;
            let mut posts = 0u32;
            let mut staff_removed = false;
            let mut reached = false;
            for _ in 0..(5 + lcg(&mut seed) % 30) {
                let r = lcg(&mut seed);
                let event = match r % 8 {
                    0..=4 => Event::StarsChanged {
                        count: (r >> 4) % (threshold + 3),
                    },
                    5 => Event::SourceEdited,
                    6 => Event::SourceDeleted,
                    _ => Event::BoardPostDeleted,
                };
                let d = decide(event, store.as_ref(), &live, facts());
                assert_eq!(d, decide(event, store.as_ref(), &shadow, facts()));
                if let Event::StarsChanged { count } = event {
                    if count >= threshold && store.is_none() {
                        reached = true;
                    }
                }
                match (d, event) {
                    (Decision::Post, Event::StarsChanged { count }) => {
                        posts += 1;
                        assert!(!staff_removed, "seq {seq}: reposted after staff removal");
                        store = Some(Row {
                            state: RowState::Posted,
                            board_message: Some(1),
                            count,
                        });
                    }
                    (Decision::UpdateCount(n), _) => {
                        let s = store.as_mut().expect("update needs a row");
                        assert_eq!(s.state, RowState::Posted);
                        assert_ne!(s.count, n);
                        s.count = n;
                    }
                    (Decision::RemovePostAndRow, _) => {
                        // The source message is gone and the runtime deletes its row: no
                        // further events can follow, so the sequence ends here.
                        break;
                    }
                    (Decision::MarkRemovedByStaff, _) => {
                        store.as_mut().unwrap().state = RowState::RemovedByStaff;
                        staff_removed = true;
                    }
                    (Decision::NoAction, _) => {}
                    other => panic!("unexpected {other:?}"),
                }
                assert!(posts <= 1, "seq {seq}: two posts for one source");
            }
            if reached {
                assert_eq!(posts, 1, "seq {seq}: threshold reached but never posted");
            }
        }
    }

    #[test]
    fn mention_each_form_is_inert() {
        for form in [
            "@everyone",
            "@here",
            "<@123456789>",
            "<@!123456789>",
            "<@&123456789>",
            "@@everyone",
            "x@everyone@here",
        ] {
            let plan = render_post(src(form), 3, JUMP);
            let ats: Vec<usize> = plan.body.match_indices('@').map(|(i, _)| i).collect();
            assert!(!ats.is_empty());
            for i in ats {
                assert!(
                    plan.body[i + 1..].starts_with('\u{200B}'),
                    "form {form:?} -> {:?}",
                    plan.body
                );
            }
            for live in ["@everyone", "@here", "<@1", "<@!1", "<@&1"] {
                assert!(!plan.body.contains(live), "{form:?} leaked {live}");
            }
        }
    }

    #[test]
    fn mention_all_at_signs_stay_within_the_char_limit() {
        let plan = render_post(src(&"@".repeat(5_000)), 3, JUMP);
        assert!(plan.body.chars().count() <= MAX_BODY_CHARS);
        assert!(plan.body.ends_with(TRUNCATION_MARKER));
    }

    #[test]
    fn mention_at_the_truncation_edge_never_forms_a_live_mention() {
        for pad in 990..1_001 {
            let text = format!("{}@everyone <@123> @here", "a".repeat(pad));
            let plan = render_post(src(&text), 3, JUMP);
            assert!(plan.body.chars().count() <= MAX_BODY_CHARS, "pad {pad}");
            for (i, _) in plan.body.match_indices('@') {
                let rest = &plan.body[i + 1..];
                assert!(
                    rest.starts_with('\u{200B}')
                        || rest.starts_with(TRUNCATION_MARKER)
                        || rest.is_empty(),
                    "pad {pad}: live @ at {i}"
                );
            }
        }
    }

    #[test]
    fn mention_random_text_never_leaves_a_bare_at_sign() {
        let alphabet: Vec<char> = "@<>!&everyone here12 \u{e9}".chars().collect();
        let mut seed = 42u64;
        for _ in 0..500 {
            let len = (lcg(&mut seed) % 60) as usize;
            let text: String = (0..len)
                .map(|_| alphabet[lcg(&mut seed) as usize % alphabet.len()])
                .collect();
            let plan = render_post(src(&text), 3, JUMP);
            for (i, _) in plan.body.match_indices('@') {
                assert!(plan.body[i + 1..].starts_with('\u{200B}'), "{text:?}");
            }
        }
    }

    #[test]
    fn truncation_exact_limit_and_one_over() {
        let at_limit = render_post(src(&"a".repeat(1_000)), 3, JUMP);
        assert_eq!(at_limit.body, "a".repeat(1_000));
        let over = render_post(src(&"a".repeat(1_001)), 3, JUMP);
        assert_eq!(over.body.chars().count(), 1_000);
        assert!(over.body.ends_with(TRUNCATION_MARKER));
        let two_byte = render_post(src(&"\u{e9}".repeat(1_500)), 3, JUMP);
        assert_eq!(two_byte.body.chars().count(), 1_000);
    }

    #[test]
    fn image_rules_type_scheme_hostile_chars_and_first_wins() {
        let pick = |atts: Vec<AttachmentFacts>| {
            render_post(
                SourceFacts {
                    content: "t".into(),
                    attachments: atts,
                },
                3,
                JUMP,
            )
            .image_url
        };
        let one = |ct: &str, url: &str| pick(vec![AttachmentFacts::new(ct, url)]);
        assert_eq!(pick(Vec::new()), None);
        assert_eq!(one("", "https://a.example/x.png"), None);
        assert_eq!(one("video/mp4", "https://a.example/x.mp4"), None);
        assert_eq!(one("image/png", "ftp://a.example/x.png"), None);
        assert_eq!(one("image/png", "HTTPS://a.example/x.png"), None);
        assert_eq!(one("image/png", "https://a.example/x y.png"), None);
        assert_eq!(one("image/png", "https://a.example/x\u{0}.png"), None);
        assert_eq!(one("image/png", "https://a.example/x\r\n.png"), None);
        assert_eq!(
            pick(vec![
                AttachmentFacts::new("image/png", "http://bad"),
                AttachmentFacts::new("image/gif", "https://ok.example/a.gif"),
                AttachmentFacts::new("image/png", "https://ok.example/b.png"),
            ])
            .as_deref(),
            Some("https://ok.example/a.gif")
        );
    }

    #[test]
    fn jump_url_hostile_spellings_are_all_rejected() {
        for bad in [
            "",
            "https://discord.com/channels",
            "https://discord.com/channels/",
            "https://discord.com/channels/1/2/3\u{0}",
            "https://discord.com/channels/1/2/3\u{200B}",
            "https://discord.com/channels/1/2/3?x=@everyone",
            "https://discord.com/channels/1/2/3#frag",
            "https://discord.com/channels/1/2/abc",
            "https://discord.com/channels/@everyone",
            "https://discord.com/channels/1/2/3 extra",
            "https://discord.com/channels/1/2/3)[x](https://evil.example",
            "HTTPS://discord.com/channels/1/2/3",
            " https://discord.com/channels/1/2/3",
            "https://discord.com.evil.example/channels/1/2/3",
            "https://discord.com@evil.example/channels/1/2/3",
        ] {
            let plan = render_post(src("t"), 3, bad);
            assert_eq!(
                plan.footer,
                Footer::Omitted(JumpUrlError::JumpUrlRejected),
                "{bad:?}"
            );
        }
        for good in [
            "https://discord.com/channels/1/2",
            "https://discord.com/channels/123456789/987654321/555",
        ] {
            assert_eq!(render_post(src("t"), 3, good).footer.url(), Some(good));
        }
    }

    #[test]
    fn empty_content_variants_never_make_an_empty_embed() {
        for text in ["", " ", "\n\t\r", "\u{3000}"] {
            let plan = render_post(src(text), 3, JUMP);
            assert_eq!(plan.body, EMPTY_BODY_PLACEHOLDER, "{text:?}");
            assert_eq!(plan.image_url, None);
        }
        let plan = render_post(
            SourceFacts {
                content: String::new(),
                attachments: vec![AttachmentFacts::new(
                    "application/zip",
                    "https://a.example/z",
                )],
            },
            3,
            JUMP,
        );
        assert_eq!(plan.body, EMPTY_BODY_PLACEHOLDER);
    }

    #[test]
    fn render_is_deterministic_and_header_handles_extremes() {
        let a = render_post(src("same"), u32::MAX, JUMP);
        let b = render_post(src("same"), u32::MAX, JUMP);
        assert_eq!(a, b);
        assert_eq!(a.header, format!("{STAR} 4294967295"));
        assert_eq!(render_post(src("x"), 0, JUMP).header, format!("{STAR} 0"));
    }

    #[test]
    fn refusal_and_decision_debug_do_not_carry_ids() {
        let s = settings(Mode::Live, 3);
        let f = ChannelFacts {
            channel_id: 3_001,
            ..facts()
        };
        let d = decide(Event::SourceEdited, None, &s, f);
        assert!(!format!("{d:?}").contains("3001"));
        let err = eligible(f, &s).unwrap_err();
        assert!(!format!("{err:?} {err}").contains("3001"));
    }
}

#[cfg(test)]
mod observation_tests {
    use super::*;
    use Observation as O;
    use SourceScope as S;

    fn facts(scope: S, stars: u32, board_copy: Option<u32>) -> StarChangeFacts {
        StarChangeFacts {
            scope,
            stars,
            threshold: 3,
            board_copy,
            author_opted_out: false,
        }
    }

    fn public(stars: u32, board_copy: Option<u32>) -> StarChangeFacts {
        facts(S::Public, stars, board_copy)
    }

    fn assert_always(scope: S, opted_out: bool, want: O) {
        for stars in [0, 2, 3, 50] {
            for copy in [None, Some(3)] {
                let f = StarChangeFacts {
                    author_opted_out: opted_out,
                    ..facts(scope, stars, copy)
                };
                assert_eq!(observe_star_change(f), want, "{stars} {copy:?}");
            }
        }
    }

    #[test]
    fn observation_threshold_crossing_posts_only_at_the_threshold() {
        assert_eq!(observe_star_change(public(2, None)), O::SkipBelowThreshold);
        assert_eq!(observe_star_change(public(3, None)), O::WouldPost);
        assert_eq!(observe_star_change(public(4, None)), O::WouldPost);
    }

    #[test]
    fn observation_reversal_below_threshold_updates_and_never_removes() {
        for stars in 0..3 {
            let got = observe_star_change(public(stars, Some(3)));
            assert_eq!(got, O::WouldUpdate, "stars {stars}");
            assert!(!got.code().contains("remove"));
        }
        assert_eq!(observe_star_change(public(3, Some(3))), O::SkipNoChange);
    }

    #[test]
    fn observation_private_source_is_skipped_even_when_opted_out() {
        assert_always(S::Private, false, O::SkipPrivateSource);
        assert_always(S::Private, true, O::SkipPrivateSource);
    }

    #[test]
    fn observation_excluded_channel_is_skipped_even_when_opted_out() {
        assert_always(S::Excluded, false, O::SkipExcludedChannel);
        assert_always(S::Excluded, true, O::SkipExcludedChannel);
    }

    #[test]
    fn observation_opted_out_author_is_skipped_below_and_above_the_threshold() {
        assert_always(S::Public, true, O::SkipOptedOut);
    }

    #[test]
    fn observation_unknown_facts_are_refused_even_when_opted_out() {
        assert_always(S::Unknown, false, O::RefuseFactsUnknown);
        assert_always(S::Unknown, true, O::RefuseFactsUnknown);
    }

    #[test]
    fn observation_unusable_threshold_is_refused() {
        for threshold in [0, 1, MAX_THRESHOLD + 1, u32::MAX] {
            let f = StarChangeFacts {
                threshold,
                ..public(u32::MAX, None)
            };
            assert_eq!(observe_star_change(f), O::RefuseFactsUnknown);
        }
    }

    #[test]
    fn observation_public_scope_agrees_with_decide_for_every_threshold() {
        let channel = ChannelFacts {
            channel_id: 1_001,
            category_id: None,
            parent_channel_id: None,
            is_dm: false,
            is_ticket: false,
            is_log_excluded: false,
            is_unknown: false,
        };
        for threshold in MIN_THRESHOLD..=MAX_THRESHOLD {
            let settings = StarboardSettings {
                mode: Mode::Shadow,
                channel_id: Some(9_001),
                threshold,
                excluded_channel_ids: Vec::new(),
            };
            for stars in [0, threshold - 1, threshold, threshold + 1] {
                for copy in [None, Some(0), Some(threshold), Some(threshold + 1)] {
                    let row = copy.map(|count| Row {
                        state: RowState::Posted,
                        board_message: Some(7),
                        count,
                    });
                    let event = Event::StarsChanged { count: stars };
                    let expect = match decide(event, row.as_ref(), &settings, channel) {
                        Decision::Post => O::WouldPost,
                        Decision::UpdateCount(_) => O::WouldUpdate,
                        Decision::NoAction if copy.is_some() => O::SkipNoChange,
                        Decision::NoAction => O::SkipBelowThreshold,
                        other => panic!("unexpected {other:?}"),
                    };
                    let f = StarChangeFacts {
                        threshold,
                        ..public(stars, copy)
                    };
                    assert_eq!(
                        observe_star_change(f),
                        expect,
                        "{threshold} {stars} {copy:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn observation_codes_are_stable_and_carry_no_values() {
        let codes = O::ALL.map(O::code);
        let want = [
            "would_post",
            "would_update",
            "skip:below_threshold",
            "skip:no_change",
            "skip:excluded_channel",
            "skip:private_source",
            "skip:opted_out",
            "refuse:facts_unknown",
        ];
        assert_eq!(codes, want);
        assert!(codes.iter().all(|c| !c.bytes().any(|b| b.is_ascii_digit())));
    }
}
