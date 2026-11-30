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
        write!(f, "starboard setting {} refused: {}", self.key, self.kind.code())
    }
}

impl std::error::Error for SettingsError {}

/// Validated starboard settings.
#[derive(Debug, Clone, PartialEq, Eq)]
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

impl StarboardSettings {
    /// Parses starboard settings from an injected key-lookup closure.
    pub fn parse(_lookup: impl Fn(&str) -> Option<String>) -> Result<Self, SettingsError> {
        Err(SettingsError {
            key: KEY_MODE,
            kind: SettingsErrorKind::Malformed,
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

// ---------------------------------------------------------------------------
// 2. Channel eligibility
// ---------------------------------------------------------------------------

/// Plain facts about a message's channel, computed by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelFacts {
    /// Id of the channel the message was sent in.
    pub channel_id: u64,
    /// Id of the parent category (or parent channel), if any.
    pub category_id: Option<u64>,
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
    /// The channel id (or parent category id) was zero.
    ZeroId,
    /// The message is in a direct message channel.
    Dm,
    /// The message is in a ticket channel.
    Ticket,
    /// The channel or its category is excluded by the privacy scope.
    LogExcluded,
    /// The channel is the starboard channel itself.
    BoardChannel,
    /// The channel or its parent category is in `STARBOARD_EXCLUDED_CHANNEL_IDS`.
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
pub fn eligible(_channel: ChannelFacts, _settings: &StarboardSettings) -> Result<(), Ineligible> {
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
pub fn count_stars(_reactors: &[Reactor], _author: u64) -> u32 {
    let _ = HashSet::<u64>::new();
    0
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
    _event: Event,
    _row: Option<&Row>,
    _settings: &StarboardSettings,
    _facts: ChannelFacts,
) -> Decision {
    Decision::NoAction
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
    text.to_string()
}

/// Renders a pure [`PostPlan`] from source message facts, star count and jump URL.
pub fn render_post(_source: SourceFacts, _count: u32, _jump_url: &str) -> PostPlan {
    PostPlan {
        header: String::new(),
        body: String::new(),
        image_url: None,
        footer: Footer::Omitted(JumpUrlError::JumpUrlRejected),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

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
        move |key: &str| {
            owned
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
        }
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
        for raw in ["off", "OFF", "  off  ", "enabled", "true", "1", "yes", "typo", ""] {
            let s = StarboardSettings::parse(env(&[(KEY_MODE, raw)]))
                .expect("unrecognised mode maps to off");
            assert_eq!(s.mode(), Mode::Off, "raw={raw:?}");
        }
    }

    #[test]
    fn settings_live_and_shadow_require_board_channel_id() {
        for mode in ["live", "LIVE", "shadow", " render ", "  Shadow  "] {
            if mode.trim() == "render" {
                continue;
            }
            let err = StarboardSettings::parse(env(&[(KEY_MODE, mode)])).unwrap_err();
            assert_eq!(err.key, KEY_CHANNEL_ID);
            assert_eq!(err.kind, SettingsErrorKind::Missing);
            assert_eq!(err.code(), "missing");

            let err_blank = StarboardSettings::parse(env(&[
                (KEY_MODE, mode),
                (KEY_CHANNEL_ID, "   "),
            ]))
            .unwrap_err();
            assert_eq!(err_blank.key, KEY_CHANNEL_ID);
            assert_eq!(err_blank.kind, SettingsErrorKind::Missing);
        }
    }

    #[test]
    fn settings_channel_id_rejects_zero_malformed_unicode_and_overflow() {
        let zero = StarboardSettings::parse(env(&[
            (KEY_MODE, "live"),
            (KEY_CHANNEL_ID, "0"),
        ]))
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
            let err = StarboardSettings::parse(env(&[
                (KEY_MODE, "live"),
                (KEY_CHANNEL_ID, bad),
            ]))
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
            assert_eq!(err.kind, SettingsErrorKind::OutOfRange, "raw={out_of_range}");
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
                _ => hostile.push(Reactor::human(1 + (i % 250))),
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

        for row in &rows {
            for &event in &events {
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

                let expected = match (event, row.as_ref().map(|r| r.state)) {
                    (Event::SourceEdited, _) => Decision::NoAction,
                    (Event::SourceDeleted, Some(RowState::Posted)) => Decision::RemovePostAndRow,
                    (Event::SourceDeleted, _) => Decision::NoAction,
                    (Event::BoardPostDeleted, Some(RowState::Posted)) => {
                        Decision::MarkRemovedByStaff
                    }
                    (Event::BoardPostDeleted, _) => Decision::NoAction,
                    (Event::StarsChanged { count }, None | Some(RowState::Pending)) => {
                        if count >= live.threshold() {
                            Decision::Post
                        } else {
                            Decision::NoAction
                        }
                    }
                    (Event::StarsChanged { count }, Some(RowState::Posted)) => {
                        let current = row.as_ref().unwrap().count;
                        if count != current {
                            Decision::UpdateCount(count)
                        } else {
                            Decision::NoAction
                        }
                    }
                    (
                        Event::StarsChanged { .. },
                        Some(RowState::Deleted | RowState::RemovedByStaff),
                    ) => Decision::NoAction,
                };

                let live_decision = decide(event, row.as_ref(), &live, ok_facts);
                let shadow_decision = decide(event, row.as_ref(), &shadow, ok_facts);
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
                    0..=3 => Event::StarsChanged { count: (r >> 3) % 7 },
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

        let err_ch = StarboardSettings::parse(env(&[
            (KEY_MODE, "live"),
            (KEY_CHANNEL_ID, sentinel_text),
        ]))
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
            combined.push_str(&format!(" {reason:?} {reason} {:?} {}", Reason::Ineligible(reason), Reason::Ineligible(reason)));
        }

        assert!(!combined.contains(sentinel_id));
        assert!(!combined.contains(sentinel_text));
        assert!(!combined.contains(sentinel_url));
    }
}
