//! `/stats me`, `/stats user` and `/stats server` as plain functions (ST2).
//!
//! No slash registration, no serenity type, no environment read. The wiring card
//! owns those. Every reply is ephemeral. Nothing here is called from `main.rs`.

use super::chart::{bucket_daily, day_of, format_count, sparkline, MAX_SPAN_DAYS, MIN_SPAN_DAYS};
use super::config::{OthersVisibleTo, StatsSettings};
use super::query::{self, ChannelTotals, DayTotals, StatsError, Totals, UserTotals};
use crate::settings::Mode;
use rusqlite::Connection;

/// Longest reply, in Unicode scalar values. Longer text is cut on a char boundary.
pub const MAX_REPLY_CHARS: usize = 1_800;

const SHADOW_PREFIX: &str = "[shadow] ";
const NO_ACTIVITY: &str = "no activity recorded";
const TOP: usize = 5;
/// Largest channel list the query will return. Filter, then keep [`TOP`].
const CHANNEL_FETCH: u32 = 10;
const MEMBER_FETCH: u32 = 5;

/// What one command returns. `ephemeral` is always true.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// The reply text.
    pub text: String,
    /// Whether only the caller sees the reply.
    pub ephemeral: bool,
}

/// Read-only stats queries. Production code forwards to [`super::query`].
pub trait StatsData {
    /// One row per day that has stored data for this member.
    fn member_daily(
        &self,
        guild: u64,
        user: u64,
        from_day: i64,
        to_day: i64,
    ) -> Result<Vec<DayTotals>, StatsError>;

    /// Summed counts for one member.
    fn member_totals(
        &self,
        guild: u64,
        user: u64,
        from_day: i64,
        to_day: i64,
    ) -> Result<Totals, StatsError>;

    /// Ranked channels for one member. The query clamps `limit` to 1..=10.
    fn member_top_channels(
        &self,
        guild: u64,
        user: u64,
        from_day: i64,
        to_day: i64,
        limit: u32,
    ) -> Result<Vec<ChannelTotals>, StatsError>;

    /// One row per day for the whole guild.
    fn server_daily(
        &self,
        guild: u64,
        from_day: i64,
        to_day: i64,
    ) -> Result<Vec<DayTotals>, StatsError>;

    /// Ranked members. The query clamps `limit` to 1..=25.
    fn server_top_members(
        &self,
        guild: u64,
        from_day: i64,
        to_day: i64,
        limit: u32,
    ) -> Result<Vec<UserTotals>, StatsError>;

    /// Ranked channels for the guild. The query clamps `limit` to 1..=10.
    fn server_top_channels(
        &self,
        guild: u64,
        from_day: i64,
        to_day: i64,
        limit: u32,
    ) -> Result<Vec<ChannelTotals>, StatsError>;
}

/// Whether the caller can view a channel. False means the channel is hidden.
pub trait ChannelAccess {
    /// True only when `caller` can view `channel`.
    fn can_view(&self, caller: u64, channel: u64) -> bool;
}

/// Display names. `None` means unknown: the reply uses a fixed label, never the id.
pub trait Names {
    /// Display name of a user, if known.
    fn user_name(&self, user: u64) -> Option<String>;
    /// Display name of a channel, if known.
    fn channel_name(&self, channel: u64) -> Option<String>;
}

/// Whether the caller is staff. `Err` fails closed (not staff).
pub trait Staff {
    /// `Ok(true)` only when `caller` is staff.
    fn is_staff(&self, caller: u64) -> Result<bool, ()>;
}

/// Unix seconds. The command does not read a clock of its own.
pub trait Clock {
    /// Unix time in seconds.
    fn now(&self) -> i64;
}

/// A `/stats me` call. `Debug` hides ids.
pub struct MeRequest<'a> {
    /// Guild the command ran in.
    pub guild: u64,
    /// Who ran it.
    pub caller: u64,
    /// Configured home guild. `None` or zero fails closed.
    pub home_guild: Option<u64>,
    /// Requested span in days. `None` uses the config default.
    pub days: Option<u32>,
    /// Parsed settings.
    pub settings: &'a StatsSettings,
    /// Stats store.
    pub data: &'a dyn StatsData,
    /// Channel visibility for the caller.
    pub access: &'a dyn ChannelAccess,
    /// Display names.
    pub names: &'a dyn Names,
    /// Clock.
    pub clock: &'a dyn Clock,
}

impl std::fmt::Debug for MeRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MeRequest")
            .field("days", &self.days)
            .finish_non_exhaustive()
    }
}

/// A `/stats user` call. `Debug` hides ids.
pub struct UserRequest<'a> {
    /// Guild the command ran in.
    pub guild: u64,
    /// Who ran it.
    pub caller: u64,
    /// Member being looked up.
    pub target: u64,
    /// Configured home guild. `None` or zero fails closed.
    pub home_guild: Option<u64>,
    /// Requested span in days. `None` uses the config default.
    pub days: Option<u32>,
    /// Parsed settings.
    pub settings: &'a StatsSettings,
    /// Stats store.
    pub data: &'a dyn StatsData,
    /// Channel visibility for the caller, not the target.
    pub access: &'a dyn ChannelAccess,
    /// Display names.
    pub names: &'a dyn Names,
    /// Staff check. `Err` is not staff.
    pub staff: &'a dyn Staff,
    /// Clock.
    pub clock: &'a dyn Clock,
}

impl std::fmt::Debug for UserRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserRequest")
            .field("days", &self.days)
            .finish_non_exhaustive()
    }
}

/// A `/stats server` call. `Debug` hides ids.
pub struct ServerRequest<'a> {
    /// Guild the command ran in.
    pub guild: u64,
    /// Who ran it. Used for channel visibility.
    pub caller: u64,
    /// Configured home guild. `None` or zero fails closed.
    pub home_guild: Option<u64>,
    /// Requested span in days. `None` uses the config default.
    pub days: Option<u32>,
    /// Parsed settings.
    pub settings: &'a StatsSettings,
    /// Stats store.
    pub data: &'a dyn StatsData,
    /// Channel visibility for the caller.
    pub access: &'a dyn ChannelAccess,
    /// Display names.
    pub names: &'a dyn Names,
    /// Clock.
    pub clock: &'a dyn Clock,
}

impl std::fmt::Debug for ServerRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerRequest")
            .field("days", &self.days)
            .finish_non_exhaustive()
    }
}

/// Forwards the six query functions. SELECT only.
pub struct SqliteStatsData<'a> {
    conn: &'a Connection,
}

impl<'a> SqliteStatsData<'a> {
    /// Wrap a connection that already has the activity tables.
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }
}

impl StatsData for SqliteStatsData<'_> {
    fn member_daily(
        &self,
        guild: u64,
        user: u64,
        from_day: i64,
        to_day: i64,
    ) -> Result<Vec<DayTotals>, StatsError> {
        query::member_daily(self.conn, guild, user, from_day, to_day)
    }

    fn member_totals(
        &self,
        guild: u64,
        user: u64,
        from_day: i64,
        to_day: i64,
    ) -> Result<Totals, StatsError> {
        query::member_totals(self.conn, guild, user, from_day, to_day)
    }

    fn member_top_channels(
        &self,
        guild: u64,
        user: u64,
        from_day: i64,
        to_day: i64,
        limit: u32,
    ) -> Result<Vec<ChannelTotals>, StatsError> {
        query::member_top_channels(self.conn, guild, user, from_day, to_day, limit)
    }

    fn server_daily(
        &self,
        guild: u64,
        from_day: i64,
        to_day: i64,
    ) -> Result<Vec<DayTotals>, StatsError> {
        query::server_daily(self.conn, guild, from_day, to_day)
    }

    fn server_top_members(
        &self,
        guild: u64,
        from_day: i64,
        to_day: i64,
        limit: u32,
    ) -> Result<Vec<UserTotals>, StatsError> {
        query::server_top_members(self.conn, guild, from_day, to_day, limit)
    }

    fn server_top_channels(
        &self,
        guild: u64,
        from_day: i64,
        to_day: i64,
        limit: u32,
    ) -> Result<Vec<ChannelTotals>, StatsError> {
        query::server_top_channels(self.conn, guild, from_day, to_day, limit)
    }
}

struct SpanWindow {
    today: i64,
    from: i64,
    span: u32,
}

struct Labels<'a> {
    caller: u64,
    access: &'a dyn ChannelAccess,
    names: &'a dyn Names,
}

fn feature_off() -> Answer {
    Answer {
        text: "feature_off".to_string(),
        ephemeral: true,
    }
}

fn cap(text: String) -> String {
    if text.chars().count() <= MAX_REPLY_CHARS {
        text
    } else {
        text.chars().take(MAX_REPLY_CHARS).collect()
    }
}

fn finish(mode: Mode, body: String) -> Answer {
    let text = if mode == Mode::Shadow {
        cap(format!("{SHADOW_PREFIX}{body}"))
    } else {
        cap(body)
    };
    Answer {
        text,
        ephemeral: true,
    }
}

fn unavailable(mode: Mode, err: StatsError) -> Answer {
    finish(mode, format!("stats_unavailable ({})", err.code()))
}

fn span_of(days: Option<u32>, settings: &StatsSettings) -> u32 {
    days.unwrap_or(settings.default_days)
        .clamp(MIN_SPAN_DAYS, MAX_SPAN_DAYS)
}

fn window_of(now: i64, span: u32) -> SpanWindow {
    let today = day_of(now);
    let from = today.saturating_sub(i64::from(span) - 1);
    SpanWindow { today, from, span }
}

/// Off first, then a missing home guild, then zero ids, then a foreign guild.
fn open_gate(
    settings: &StatsSettings,
    home_guild: Option<u64>,
    guild: u64,
    caller: u64,
) -> Result<Mode, Answer> {
    let mode = settings.effective_mode();
    if mode == Mode::Off {
        return Err(feature_off());
    }
    let Some(home) = home_guild.filter(|id| *id != 0) else {
        return Err(finish(mode, "foreign_guild".to_string()));
    };
    if guild == 0 || caller == 0 {
        return Err(finish(mode, "invalid_id".to_string()));
    }
    if guild != home {
        return Err(finish(mode, "foreign_guild".to_string()));
    }
    Ok(mode)
}

fn sanitize_label(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii() && !ch.is_ascii_control() {
            out.push(ch);
            if ch == '@' || ch == '<' {
                out.push('\u{200B}');
            }
        } else {
            out.push('?');
        }
    }
    if out.is_empty() {
        out.push('?');
    }
    out
}

fn channel_label(names: &dyn Names, channel: u64) -> String {
    names
        .channel_name(channel)
        .map(|name| sanitize_label(&name))
        .unwrap_or_else(|| "unknown channel".to_string())
}

fn user_label(names: &dyn Names, user: u64) -> String {
    names
        .user_name(user)
        .map(|name| sanitize_label(&name))
        .unwrap_or_else(|| "unknown member".to_string())
}

fn append_channels(text: &mut String, channels: &[ChannelTotals], labels: &Labels<'_>) {
    let mut shown = 0_usize;
    for channel in channels {
        if !labels.access.can_view(labels.caller, channel.channel) {
            continue;
        }
        if shown == TOP {
            break;
        }
        shown += 1;
        text.push('\n');
        text.push_str(&channel_label(labels.names, channel.channel));
        text.push(' ');
        text.push_str(&format_count(channel.messages));
    }
}

fn render_member(
    totals: &Totals,
    daily: &[DayTotals],
    channels: &[ChannelTotals],
    window: &SpanWindow,
    labels: &Labels<'_>,
) -> String {
    if totals.messages == 0 && totals.voice_secs == 0 && totals.active_days == 0 {
        return NO_ACTIVITY.to_string();
    }
    let msg_pairs: Vec<(i64, u64)> = daily.iter().map(|day| (day.day, day.messages)).collect();
    let min_pairs: Vec<(i64, u64)> = daily
        .iter()
        .map(|day| (day.day, day.voice_secs / 60))
        .collect();
    let msg_spark = sparkline(&bucket_daily(&msg_pairs, window.today, window.span));
    let min_spark = sparkline(&bucket_daily(&min_pairs, window.today, window.span));
    let mut text = format!(
        "messages {}\nvoice {} sec\nactive days {}\nmsg {}\nvoice min {}\nchannels:",
        format_count(totals.messages),
        format_count(totals.voice_secs),
        format_count(totals.active_days),
        msg_spark,
        min_spark
    );
    append_channels(&mut text, channels, labels);
    text
}

fn render_server(
    daily: &[DayTotals],
    members: &[UserTotals],
    channels: &[ChannelTotals],
    window: &SpanWindow,
    labels: &Labels<'_>,
) -> String {
    if daily.is_empty() {
        return NO_ACTIVITY.to_string();
    }
    let messages = daily
        .iter()
        .fold(0_u64, |acc, day| acc.saturating_add(day.messages));
    let voice = daily
        .iter()
        .fold(0_u64, |acc, day| acc.saturating_add(day.voice_secs));
    let active = u64::try_from(daily.len()).unwrap_or(u64::MAX);
    let msg_pairs: Vec<(i64, u64)> = daily.iter().map(|day| (day.day, day.messages)).collect();
    let msg_spark = sparkline(&bucket_daily(&msg_pairs, window.today, window.span));
    let mut text = format!(
        "messages {}\nvoice {} sec\nactive days {}\nmsg {}\nmembers:",
        format_count(messages),
        format_count(voice),
        format_count(active),
        msg_spark
    );
    for member in members.iter().take(TOP) {
        text.push('\n');
        text.push_str(&user_label(labels.names, member.user));
        text.push(' ');
        text.push_str(&format_count(member.messages));
    }
    text.push_str("\nchannels:");
    append_channels(&mut text, channels, labels);
    text
}

fn member_body(
    data: &dyn StatsData,
    guild: u64,
    user: u64,
    window: &SpanWindow,
    labels: &Labels<'_>,
) -> Result<String, StatsError> {
    let totals = data.member_totals(guild, user, window.from, window.today)?;
    let daily = data.member_daily(guild, user, window.from, window.today)?;
    let channels =
        data.member_top_channels(guild, user, window.from, window.today, CHANNEL_FETCH)?;
    Ok(render_member(&totals, &daily, &channels, window, labels))
}

/// The caller's own stats over the requested span.
pub fn stats_me(req: &MeRequest<'_>) -> Answer {
    let mode = match open_gate(req.settings, req.home_guild, req.guild, req.caller) {
        Ok(mode) => mode,
        Err(denied) => return denied,
    };
    let window = window_of(req.clock.now(), span_of(req.days, req.settings));
    let labels = Labels {
        caller: req.caller,
        access: req.access,
        names: req.names,
    };
    match member_body(req.data, req.guild, req.caller, &window, &labels) {
        Ok(body) => finish(mode, body),
        Err(err) => unavailable(mode, err),
    }
}

/// Another member's stats, or the caller's own when `target` is the caller.
pub fn stats_user(req: &UserRequest<'_>) -> Answer {
    let mode = match open_gate(req.settings, req.home_guild, req.guild, req.caller) {
        Ok(mode) => mode,
        Err(denied) => return denied,
    };
    if req.target == 0 {
        return finish(mode, "invalid_id".to_string());
    }
    if req.target != req.caller && req.settings.others_visible_to != OthersVisibleTo::Everyone {
        let staff = req.staff.is_staff(req.caller).unwrap_or(false);
        if !staff {
            return finish(mode, "others_not_visible".to_string());
        }
    }
    let window = window_of(req.clock.now(), span_of(req.days, req.settings));
    let labels = Labels {
        caller: req.caller,
        access: req.access,
        names: req.names,
    };
    match member_body(req.data, req.guild, req.target, &window, &labels) {
        Ok(body) => finish(mode, body),
        Err(err) => unavailable(mode, err),
    }
}

/// Server-wide aggregate stats. Visible to everyone in the home guild.
pub fn stats_server(req: &ServerRequest<'_>) -> Answer {
    let mode = match open_gate(req.settings, req.home_guild, req.guild, req.caller) {
        Ok(mode) => mode,
        Err(denied) => return denied,
    };
    let window = window_of(req.clock.now(), span_of(req.days, req.settings));
    let daily = match req.data.server_daily(req.guild, window.from, window.today) {
        Ok(rows) => rows,
        Err(err) => return unavailable(mode, err),
    };
    let members =
        match req
            .data
            .server_top_members(req.guild, window.from, window.today, MEMBER_FETCH)
        {
            Ok(rows) => rows,
            Err(err) => return unavailable(mode, err),
        };
    let channels =
        match req
            .data
            .server_top_channels(req.guild, window.from, window.today, CHANNEL_FETCH)
        {
            Ok(rows) => rows,
            Err(err) => return unavailable(mode, err),
        };
    let labels = Labels {
        caller: req.caller,
        access: req.access,
        names: req.names,
    };
    finish(
        mode,
        render_server(&daily, &members, &channels, &window, &labels),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::repository::Repository;
    use crate::settings::Mode;
    use crate::stats::chart::{day_of, sparkline, SPARK_GLYPHS};
    use crate::stats::config::{OthersVisibleTo, StatsSettings, KEY_OTHERS};
    use rusqlite::{params, Connection};
    use std::cell::Cell;

    const HOME: u64 = 11;
    const OTHER: u64 = 22;
    const U1: u64 = 101;
    const U2: u64 = 102;
    const U3: u64 = 103;
    const C1: u64 = 201;
    const C2: u64 = 202;
    const C3: u64 = 203;
    /// 2024-03-03, the same day number `query` tests call `D4`.
    const TODAY: i64 = 19_785;
    const NOW: i64 = TODAY * 86_400;
    const SENTINEL: u64 = 8_675_309;

    const ME_TEXT: &str = "\
messages 23
voice 187 sec
active days 4
msg █▁▁▁▄
voice min █▁▁▁▁
channels:
alpha 18
beta 5
gamma 0";

    const USER_TEXT: &str = "\
messages 31
voice 20 sec
active days 4
msg ▂▅█▃▁
voice min ▁▁▁▁▁
channels:
beta 16
alpha 11
gamma 4";

    const SERVER_TEXT: &str = "\
messages 71
voice 234 sec
active days 5
msg █▅▇▅▇
members:
bea 31
ada 23
cy 17
channels:
alpha 31
beta 27
gamma 13";

    fn live() -> StatsSettings {
        StatsSettings {
            mode: Mode::Live,
            others_visible_to: OthersVisibleTo::Staff,
            default_days: 30,
            invalid_keys: Vec::new(),
        }
    }

    fn mode(mode: Mode, others: OthersVisibleTo) -> StatsSettings {
        StatsSettings {
            mode,
            others_visible_to: others,
            default_days: 30,
            invalid_keys: Vec::new(),
        }
    }

    struct FixedClock(i64);
    impl Clock for FixedClock {
        fn now(&self) -> i64 {
            self.0
        }
    }

    struct AllowAll;
    impl ChannelAccess for AllowAll {
        fn can_view(&self, _caller: u64, _channel: u64) -> bool {
            true
        }
    }

    struct DenyChannel(u64);
    impl ChannelAccess for DenyChannel {
        fn can_view(&self, _caller: u64, channel: u64) -> bool {
            channel != self.0
        }
    }

    struct CallerDeny {
        caller: u64,
        channel: u64,
    }
    impl ChannelAccess for CallerDeny {
        fn can_view(&self, caller: u64, channel: u64) -> bool {
            !(caller == self.caller && channel == self.channel)
        }
    }

    struct MapNames {
        users: Vec<(u64, Option<String>)>,
        channels: Vec<(u64, Option<String>)>,
    }
    impl Names for MapNames {
        fn user_name(&self, user: u64) -> Option<String> {
            self.users
                .iter()
                .find(|(id, _)| *id == user)
                .and_then(|(_, name)| name.clone())
        }
        fn channel_name(&self, channel: u64) -> Option<String> {
            self.channels
                .iter()
                .find(|(id, _)| *id == channel)
                .and_then(|(_, name)| name.clone())
        }
    }

    fn fixture_names() -> MapNames {
        MapNames {
            users: vec![
                (U1, Some("ada".to_string())),
                (U2, Some("bea".to_string())),
                (U3, Some("cy".to_string())),
            ],
            channels: vec![
                (C1, Some("alpha".to_string())),
                (C2, Some("beta".to_string())),
                (C3, Some("gamma".to_string())),
            ],
        }
    }

    struct BoolStaff(bool);
    impl Staff for BoolStaff {
        fn is_staff(&self, _caller: u64) -> Result<bool, ()> {
            Ok(self.0)
        }
    }

    struct ErrStaff;
    impl Staff for ErrStaff {
        fn is_staff(&self, _caller: u64) -> Result<bool, ()> {
            Err(())
        }
    }

    struct PanicStaff;
    impl Staff for PanicStaff {
        fn is_staff(&self, _caller: u64) -> Result<bool, ()> {
            panic!("staff looked up");
        }
    }

    struct PanicAccess;
    impl ChannelAccess for PanicAccess {
        fn can_view(&self, _caller: u64, _channel: u64) -> bool {
            panic!("channel access looked up");
        }
    }

    struct PanicNames;
    impl Names for PanicNames {
        fn user_name(&self, _user: u64) -> Option<String> {
            panic!("name looked up");
        }
        fn channel_name(&self, _channel: u64) -> Option<String> {
            panic!("name looked up");
        }
    }

    struct CountingData {
        hits: Cell<u32>,
    }
    impl CountingData {
        fn new() -> Self {
            Self { hits: Cell::new(0) }
        }
        fn bump(&self) {
            self.hits.set(self.hits.get() + 1);
        }
    }
    impl StatsData for CountingData {
        fn member_daily(
            &self,
            _: u64,
            _: u64,
            _: i64,
            _: i64,
        ) -> Result<Vec<DayTotals>, StatsError> {
            self.bump();
            Ok(Vec::new())
        }
        fn member_totals(&self, _: u64, _: u64, _: i64, _: i64) -> Result<Totals, StatsError> {
            self.bump();
            Ok(Totals {
                messages: 0,
                voice_secs: 0,
                active_days: 0,
            })
        }
        fn member_top_channels(
            &self,
            _: u64,
            _: u64,
            _: i64,
            _: i64,
            _: u32,
        ) -> Result<Vec<ChannelTotals>, StatsError> {
            self.bump();
            Ok(Vec::new())
        }
        fn server_daily(&self, _: u64, _: i64, _: i64) -> Result<Vec<DayTotals>, StatsError> {
            self.bump();
            Ok(Vec::new())
        }
        fn server_top_members(
            &self,
            _: u64,
            _: i64,
            _: i64,
            _: u32,
        ) -> Result<Vec<UserTotals>, StatsError> {
            self.bump();
            Ok(Vec::new())
        }
        fn server_top_channels(
            &self,
            _: u64,
            _: i64,
            _: i64,
            _: u32,
        ) -> Result<Vec<ChannelTotals>, StatsError> {
            self.bump();
            Ok(Vec::new())
        }
    }

    struct ErrData(StatsError);
    impl StatsData for ErrData {
        fn member_daily(
            &self,
            _: u64,
            _: u64,
            _: i64,
            _: i64,
        ) -> Result<Vec<DayTotals>, StatsError> {
            Err(self.0)
        }
        fn member_totals(&self, _: u64, _: u64, _: i64, _: i64) -> Result<Totals, StatsError> {
            Err(self.0)
        }
        fn member_top_channels(
            &self,
            _: u64,
            _: u64,
            _: i64,
            _: i64,
            _: u32,
        ) -> Result<Vec<ChannelTotals>, StatsError> {
            Err(self.0)
        }
        fn server_daily(&self, _: u64, _: i64, _: i64) -> Result<Vec<DayTotals>, StatsError> {
            Err(self.0)
        }
        fn server_top_members(
            &self,
            _: u64,
            _: i64,
            _: i64,
            _: u32,
        ) -> Result<Vec<UserTotals>, StatsError> {
            Err(self.0)
        }
        fn server_top_channels(
            &self,
            _: u64,
            _: i64,
            _: i64,
            _: u32,
        ) -> Result<Vec<ChannelTotals>, StatsError> {
            Err(self.0)
        }
    }

    /// Fails only one member method. The others return a non-empty success.
    struct FailMember {
        which: u8,
        err: StatsError,
    }
    impl StatsData for FailMember {
        fn member_daily(
            &self,
            _: u64,
            _: u64,
            _: i64,
            _: i64,
        ) -> Result<Vec<DayTotals>, StatsError> {
            if self.which == 1 {
                return Err(self.err);
            }
            Ok(vec![DayTotals {
                day: TODAY,
                messages: 1,
                voice_secs: 0,
            }])
        }
        fn member_totals(&self, _: u64, _: u64, _: i64, _: i64) -> Result<Totals, StatsError> {
            if self.which == 0 {
                return Err(self.err);
            }
            Ok(Totals {
                messages: 1,
                voice_secs: 0,
                active_days: 1,
            })
        }
        fn member_top_channels(
            &self,
            _: u64,
            _: u64,
            _: i64,
            _: i64,
            _: u32,
        ) -> Result<Vec<ChannelTotals>, StatsError> {
            if self.which == 2 {
                return Err(self.err);
            }
            Ok(Vec::new())
        }
        fn server_daily(&self, _: u64, _: i64, _: i64) -> Result<Vec<DayTotals>, StatsError> {
            Err(self.err)
        }
        fn server_top_members(
            &self,
            _: u64,
            _: i64,
            _: i64,
            _: u32,
        ) -> Result<Vec<UserTotals>, StatsError> {
            Err(self.err)
        }
        fn server_top_channels(
            &self,
            _: u64,
            _: i64,
            _: i64,
            _: u32,
        ) -> Result<Vec<ChannelTotals>, StatsError> {
            Err(self.err)
        }
    }

    struct FailServer {
        which: u8,
        err: StatsError,
    }
    impl StatsData for FailServer {
        fn member_daily(
            &self,
            _: u64,
            _: u64,
            _: i64,
            _: i64,
        ) -> Result<Vec<DayTotals>, StatsError> {
            Err(self.err)
        }
        fn member_totals(&self, _: u64, _: u64, _: i64, _: i64) -> Result<Totals, StatsError> {
            Err(self.err)
        }
        fn member_top_channels(
            &self,
            _: u64,
            _: u64,
            _: i64,
            _: i64,
            _: u32,
        ) -> Result<Vec<ChannelTotals>, StatsError> {
            Err(self.err)
        }
        fn server_daily(&self, _: u64, _: i64, _: i64) -> Result<Vec<DayTotals>, StatsError> {
            if self.which == 0 {
                return Err(self.err);
            }
            Ok(vec![DayTotals {
                day: TODAY,
                messages: 1,
                voice_secs: 0,
            }])
        }
        fn server_top_members(
            &self,
            _: u64,
            _: i64,
            _: i64,
            _: u32,
        ) -> Result<Vec<UserTotals>, StatsError> {
            if self.which == 1 {
                return Err(self.err);
            }
            Ok(Vec::new())
        }
        fn server_top_channels(
            &self,
            _: u64,
            _: i64,
            _: i64,
            limit: u32,
        ) -> Result<Vec<ChannelTotals>, StatsError> {
            let _ = limit;
            if self.which == 2 {
                return Err(self.err);
            }
            Ok(Vec::new())
        }
    }

    /// Six already-ranked channels. Honors `limit` so take-then-filter is visible.
    struct SixChannels {
        seen_limit: Cell<u32>,
    }
    impl StatsData for SixChannels {
        fn member_daily(
            &self,
            _: u64,
            _: u64,
            _: i64,
            _: i64,
        ) -> Result<Vec<DayTotals>, StatsError> {
            Ok(vec![DayTotals {
                day: TODAY,
                messages: 1,
                voice_secs: 0,
            }])
        }
        fn member_totals(&self, _: u64, _: u64, _: i64, _: i64) -> Result<Totals, StatsError> {
            Ok(Totals {
                messages: 21,
                voice_secs: 0,
                active_days: 1,
            })
        }
        fn member_top_channels(
            &self,
            _: u64,
            _: u64,
            _: i64,
            _: i64,
            limit: u32,
        ) -> Result<Vec<ChannelTotals>, StatsError> {
            self.seen_limit.set(limit);
            let all: Vec<ChannelTotals> = (1..=6)
                .map(|n| ChannelTotals {
                    channel: 300 + n,
                    messages: 10 - n,
                    voice_secs: 0,
                })
                .collect();
            let n = usize::try_from(limit).unwrap_or(0);
            Ok(all.into_iter().take(n).collect())
        }
        fn server_daily(&self, _: u64, _: i64, _: i64) -> Result<Vec<DayTotals>, StatsError> {
            Ok(vec![DayTotals {
                day: TODAY,
                messages: 21,
                voice_secs: 0,
            }])
        }
        fn server_top_members(
            &self,
            _: u64,
            _: i64,
            _: i64,
            _: u32,
        ) -> Result<Vec<UserTotals>, StatsError> {
            Ok(vec![UserTotals {
                user: U1,
                messages: 21,
                voice_secs: 0,
            }])
        }
        fn server_top_channels(
            &self,
            _: u64,
            _: i64,
            _: i64,
            limit: u32,
        ) -> Result<Vec<ChannelTotals>, StatsError> {
            self.seen_limit.set(limit);
            let all: Vec<ChannelTotals> = (1..=6)
                .map(|n| ChannelTotals {
                    channel: 300 + n,
                    messages: 10 - n,
                    voice_secs: 0,
                })
                .collect();
            let n = usize::try_from(limit).unwrap_or(0);
            Ok(all.into_iter().take(n).collect())
        }
    }

    fn open_db() -> Connection {
        let mut conn = Connection::open_in_memory().expect("memory");
        Repository::new(&mut conn).migrate().expect("migrate");
        conn
    }

    fn insert(
        conn: &Connection,
        day: &str,
        guild: u64,
        user: u64,
        channel: u64,
        messages: i64,
        voice: i64,
    ) {
        conn.execute(
            "INSERT INTO activity_daily VALUES (?1,?2,?3,?4,?5,?6)",
            params![
                day,
                guild.to_string(),
                user.to_string(),
                channel.to_string(),
                messages,
                voice
            ],
        )
        .expect("insert");
    }

    fn seed_fixture(conn: &Connection) {
        let rows = [
            ("2024-02-28", HOME, U1, C1, 10, 100),
            ("2024-02-28", HOME, U1, C2, 5, 50),
            ("2024-02-29", HOME, U1, C1, 1, 0),
            ("2024-03-01", HOME, U1, C3, 0, 30),
            ("2024-03-03", HOME, U1, C1, 7, 7),
            ("2024-02-28", HOME, U2, C1, 3, 9),
            ("2024-02-29", HOME, U2, C2, 8, 1),
            ("2024-03-01", HOME, U2, C1, 8, 4),
            ("2024-03-01", HOME, U2, C2, 8, 2),
            ("2024-03-02", HOME, U2, C3, 4, 4),
            ("2024-02-29", HOME, U3, C1, 2, 20),
            ("2024-03-02", HOME, U3, C2, 6, 6),
            ("2024-03-03", HOME, U3, C3, 9, 1),
            ("2024-02-27", HOME, U1, C1, 99, 99),
            ("2024-03-04", HOME, U1, C1, 88, 88),
            ("2024-02-28", OTHER, U1, C1, 1000, 5000),
            ("2024-02-29", OTHER, U2, C2, 1000, 5000),
            ("2024-03-01", OTHER, U3, C3, 1000, 5000),
            ("2024-03-03", OTHER, U1, C2, 1000, 5000),
        ];
        for row in rows {
            insert(conn, row.0, row.1, row.2, row.3, row.4, row.5);
        }
    }

    fn fingerprint(conn: &Connection) -> (i64, u64) {
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM activity_daily", [], |row| row.get(0))
            .expect("count");
        (count, conn.total_changes())
    }

    macro_rules! me {
        ($settings:expr, $data:expr, $access:expr, $names:expr, $clock:expr, $days:expr, $guild:expr, $caller:expr $(,)?) => {
            stats_me(&MeRequest {
                guild: $guild,
                caller: $caller,
                home_guild: Some(HOME),
                days: $days,
                settings: $settings,
                data: $data,
                access: $access,
                names: $names,
                clock: $clock,
            })
        };
    }

    macro_rules! user {
        ($settings:expr, $data:expr, $access:expr, $names:expr, $staff:expr, $clock:expr, $target:expr, $days:expr $(,)?) => {
            stats_user(&UserRequest {
                guild: HOME,
                caller: U1,
                target: $target,
                home_guild: Some(HOME),
                days: $days,
                settings: $settings,
                data: $data,
                access: $access,
                names: $names,
                staff: $staff,
                clock: $clock,
            })
        };
    }

    fn server<'a>(
        settings: &'a StatsSettings,
        data: &'a dyn StatsData,
        access: &'a dyn ChannelAccess,
        names: &'a dyn Names,
        clock: &'a dyn Clock,
        days: Option<u32>,
    ) -> Answer {
        stats_server(&ServerRequest {
            guild: HOME,
            caller: U1,
            home_guild: Some(HOME),
            days,
            settings,
            data,
            access,
            names,
            clock,
        })
    }

    fn assert_reply(answer: &Answer, text: &str) {
        assert_eq!(answer.text, text);
        assert!(answer.ephemeral, "ephemeral");
        assert!(answer.text.chars().count() <= 1_800);
        for ch in answer.text.chars() {
            assert!(
                ch.is_ascii() || SPARK_GLYPHS.contains(&ch) || ch == '\u{200B}',
                "bad char {ch:?}"
            );
        }
        assert!(
            !answer.text.contains('░'),
            "bar glyph is not a sparkline glyph"
        );
    }

    #[test]
    fn hand_glyphs_match_the_chart_function() {
        // Guards the fixture literals. The command tests compare against the literals.
        assert_eq!(day_of(NOW), TODAY);
        assert_eq!(sparkline(&[15, 1, 0, 0, 7]), "█▁▁▁▄");
        assert_eq!(sparkline(&[2, 0, 0, 0, 0]), "█▁▁▁▁");
        assert_eq!(sparkline(&[3, 8, 16, 4, 0]), "▂▅█▃▁");
        assert_eq!(sparkline(&[0, 0, 0, 0, 0]), "▁▁▁▁▁");
        assert_eq!(sparkline(&[18, 11, 16, 10, 16]), "█▅▇▅▇");
    }

    #[test]
    fn me_user_and_server_match_the_hand_fixture() {
        let conn = open_db();
        seed_fixture(&conn);
        let before = fingerprint(&conn);
        let data = SqliteStatsData::new(&conn);
        let names = fixture_names();
        let clock = FixedClock(NOW);
        let settings = live();
        let access = AllowAll;
        let staff = BoolStaff(true);
        let mine = me!(&settings, &data, &access, &names, &clock, Some(5), HOME, U1);
        assert_reply(&mine, ME_TEXT);
        let self_lookup = user!(
            &settings,
            &data,
            &access,
            &names,
            &staff,
            &clock,
            U1,
            Some(5),
        );
        assert_eq!(self_lookup.text, mine.text, "self-lookup is me");
        assert!(self_lookup.ephemeral);
        let other = user!(
            &settings,
            &data,
            &access,
            &names,
            &staff,
            &clock,
            U2,
            Some(5),
        );
        assert_reply(&other, USER_TEXT);
        let wide = server(&settings, &data, &access, &names, &clock, Some(5));
        assert_reply(&wide, SERVER_TEXT);
        assert!(
            !wide.text.contains("1000"),
            "other guild leaked: {}",
            wide.text
        );
        assert!(
            !wide.text.contains("1.0k"),
            "other guild leaked: {}",
            wide.text
        );
        assert_eq!(
            fingerprint(&conn),
            before,
            "row count or total_changes moved"
        );
    }

    #[test]
    fn visibility_matrix_staff_config_and_self() {
        let conn = open_db();
        seed_fixture(&conn);
        let data = SqliteStatsData::new(&conn);
        let names = fixture_names();
        let clock = FixedClock(NOW);
        let access = AllowAll;
        let cases = [
            (false, OthersVisibleTo::Staff, U1, true, ME_TEXT),
            (
                false,
                OthersVisibleTo::Staff,
                U2,
                false,
                "others_not_visible",
            ),
            (false, OthersVisibleTo::Everyone, U2, true, USER_TEXT),
            (true, OthersVisibleTo::Staff, U2, true, USER_TEXT),
            (true, OthersVisibleTo::Everyone, U2, true, USER_TEXT),
            (false, OthersVisibleTo::Everyone, U1, true, ME_TEXT),
        ];
        for (is_staff, others, target, allowed, expect) in cases {
            let settings = mode(Mode::Live, others);
            let staff = BoolStaff(is_staff);
            let answer = user!(
                &settings,
                &data,
                &access,
                &names,
                &staff,
                &clock,
                target,
                Some(5),
            );
            let expect = if allowed {
                expect
            } else {
                "others_not_visible"
            };
            assert_eq!(
                answer.text, expect,
                "staff={is_staff} others={others:?} target={target}"
            );
            assert!(answer.ephemeral);
        }
    }

    #[test]
    fn staff_error_fails_closed_and_everyone_does_not_need_staff() {
        let conn = open_db();
        seed_fixture(&conn);
        let data = SqliteStatsData::new(&conn);
        let names = fixture_names();
        let clock = FixedClock(NOW);
        let access = AllowAll;
        let staff_only = mode(Mode::Live, OthersVisibleTo::Staff);
        let denied = user!(
            &staff_only,
            &data,
            &access,
            &names,
            &ErrStaff,
            &clock,
            U2,
            Some(5),
        );
        assert_eq!(denied.text, "others_not_visible");
        assert!(denied.ephemeral);
        let everyone = mode(Mode::Live, OthersVisibleTo::Everyone);
        let allowed = user!(
            &everyone,
            &data,
            &access,
            &names,
            &ErrStaff,
            &clock,
            U2,
            Some(5),
        );
        assert_eq!(allowed.text, USER_TEXT);
        let not_staff = user!(
            &staff_only,
            &data,
            &access,
            &names,
            &BoolStaff(false),
            &clock,
            U2,
            Some(5),
        );
        assert_eq!(not_staff.text, "others_not_visible");
    }

    #[test]
    fn denied_channel_is_dropped_before_the_top_5() {
        let data = SixChannels {
            seen_limit: Cell::new(0),
        };
        let names = MapNames {
            users: vec![(U1, Some("ada".to_string()))],
            channels: (1..=6).map(|n| (300 + n, Some(format!("ch{n}")))).collect(),
        };
        let clock = FixedClock(NOW);
        let settings = live();
        // Deny the highest-ranked channel. The 6th must still appear.
        let access = DenyChannel(301);
        let answer = me!(&settings, &data, &access, &names, &clock, Some(1), HOME, U1);
        assert!(answer.ephemeral);
        assert!(
            !answer.text.contains("ch1"),
            "denied channel named: {}",
            answer.text
        );
        assert!(
            answer.text.contains("ch6"),
            "6th channel missing: {}",
            answer.text
        );
        assert!(answer.text.contains("ch2"));
        assert!(answer.text.contains("ch5"));
        let wide = server(&settings, &data, &access, &names, &clock, Some(1));
        assert!(
            !wide.text.contains("ch1"),
            "denied server channel: {}",
            wide.text
        );
        assert!(
            wide.text.contains("ch6"),
            "6th server channel missing: {}",
            wide.text
        );
    }

    #[test]
    fn staff_view_uses_the_caller_access_not_the_target() {
        let conn = open_db();
        seed_fixture(&conn);
        let data = SqliteStatsData::new(&conn);
        let names = fixture_names();
        let clock = FixedClock(NOW);
        let settings = live();
        let staff = BoolStaff(true);
        // Caller U1 cannot see C2. Target U2's beta channel must stay hidden.
        let access = CallerDeny {
            caller: U1,
            channel: C2,
        };
        let answer = user!(
            &settings,
            &data,
            &access,
            &names,
            &staff,
            &clock,
            U2,
            Some(5),
        );
        assert!(answer.ephemeral);
        assert!(
            !answer.text.contains("beta"),
            "hidden channel named: {}",
            answer.text
        );
        assert!(answer.text.contains("alpha"), "{}", answer.text);
        assert!(answer.text.contains("gamma"), "{}", answer.text);
        assert!(
            answer.text.contains("messages 31"),
            "headline dropped a hidden channel: {}",
            answer.text
        );
        assert!(
            answer.text.contains("voice 20 sec"),
            "headline dropped a hidden channel: {}",
            answer.text
        );
    }

    #[test]
    fn span_clamps_to_1_through_90() {
        let conn = open_db();
        insert(&conn, "2024-03-03", HOME, U1, C1, 4, 0);
        let data = SqliteStatsData::new(&conn);
        let names = fixture_names();
        let clock = FixedClock(NOW);
        let settings = live();
        let access = AllowAll;
        let cases = [
            (Some(0), 1_usize),
            (Some(1), 1),
            (Some(90), 90),
            (Some(91), 90),
            (Some(u32::MAX), 90),
            (None, 30),
        ];
        for (days, len) in cases {
            let answer = me!(&settings, &data, &access, &names, &clock, days, HOME, U1);
            let msg_line = answer
                .text
                .lines()
                .find(|line| line.starts_with("msg "))
                .unwrap_or("");
            let glyphs = msg_line.trim_start_matches("msg ");
            assert_eq!(
                glyphs.chars().count(),
                len,
                "days={days:?} text={}",
                answer.text
            );
            assert!(answer.ephemeral);
        }
    }

    #[test]
    fn no_data_is_a_fixed_line_and_a_zero_row_is_not() {
        let conn = open_db();
        insert(&conn, "2024-03-03", HOME, U2, C1, 0, 0);
        let data = SqliteStatsData::new(&conn);
        let names = fixture_names();
        let clock = FixedClock(NOW);
        let settings = live();
        let access = AllowAll;
        let staff = BoolStaff(true);
        let empty = me!(&settings, &data, &access, &names, &clock, Some(7), HOME, U1);
        assert_eq!(empty.text, "no activity recorded");
        assert!(empty.ephemeral);
        assert!(!empty.text.contains("msg "), "{}", empty.text);
        let zero = user!(
            &settings,
            &data,
            &access,
            &names,
            &staff,
            &clock,
            U2,
            Some(1),
        );
        assert_eq!(
            zero.text,
            "messages 0\nvoice 0 sec\nactive days 1\nmsg ▁\nvoice min ▁\nchannels:\nalpha 0"
        );
        let bare = open_db();
        let bare_data = SqliteStatsData::new(&bare);
        let wide = server(&settings, &bare_data, &access, &names, &clock, Some(3));
        assert_eq!(wide.text, "no activity recorded");
    }

    #[test]
    fn unknown_names_use_fixed_labels_never_the_id() {
        let conn = open_db();
        insert(&conn, "2024-03-03", HOME, SENTINEL, SENTINEL, 4, 0);
        let data = SqliteStatsData::new(&conn);
        let names = MapNames {
            users: vec![],
            channels: vec![],
        };
        let clock = FixedClock(NOW);
        let settings = live();
        let access = AllowAll;
        let answer = server(&settings, &data, &access, &names, &clock, Some(1));
        assert!(answer.text.contains("unknown member"), "{}", answer.text);
        assert!(answer.text.contains("unknown channel"), "{}", answer.text);
        assert!(
            !answer.text.contains(&SENTINEL.to_string()),
            "{}",
            answer.text
        );
        assert!(
            !answer.text.contains(&format!("{SENTINEL:x}")),
            "{}",
            answer.text
        );
        assert!(answer.ephemeral);
    }

    #[test]
    fn off_queries_nothing_shadow_prefixes_live_text() {
        let conn = open_db();
        seed_fixture(&conn);
        let before = fingerprint(&conn);
        let data = CountingData::new();
        let names = PanicNames;
        let clock = FixedClock(NOW);
        let access = PanicAccess;
        let off = mode(Mode::Off, OthersVisibleTo::Everyone);
        let answer = me!(&off, &data, &access, &names, &clock, Some(5), HOME, U1);
        assert_eq!(answer.text, "feature_off");
        assert!(answer.ephemeral);
        assert_eq!(data.hits.get(), 0, "off queried");
        let real = SqliteStatsData::new(&conn);
        let names = fixture_names();
        let access = AllowAll;
        let shadow = mode(Mode::Shadow, OthersVisibleTo::Staff);
        let shaded = me!(&shadow, &real, &access, &names, &clock, Some(5), HOME, U1);
        assert_eq!(shaded.text, format!("[shadow] {ME_TEXT}"));
        assert!(shaded.ephemeral);
        let live_answer = me!(&live(), &real, &access, &names, &clock, Some(5), HOME, U1);
        assert_eq!(live_answer.text, ME_TEXT);
        assert!(!live_answer.text.starts_with("[shadow]"));
        assert_eq!(fingerprint(&conn), before);
    }

    #[test]
    fn foreign_guild_and_unset_home_query_nothing() {
        let data = CountingData::new();
        let names = PanicNames;
        let clock = FixedClock(NOW);
        let access = PanicAccess;
        let settings = live();
        let foreign = stats_me(&MeRequest {
            guild: OTHER,
            caller: U1,
            home_guild: Some(HOME),
            days: Some(5),
            settings: &settings,
            data: &data,
            access: &access,
            names: &names,
            clock: &clock,
        });
        assert_eq!(foreign.text, "foreign_guild");
        assert!(foreign.ephemeral);
        assert_eq!(data.hits.get(), 0);
        let unset = stats_me(&MeRequest {
            guild: HOME,
            caller: U1,
            home_guild: None,
            days: Some(5),
            settings: &settings,
            data: &data,
            access: &access,
            names: &names,
            clock: &clock,
        });
        assert_eq!(unset.text, "foreign_guild");
        let zero_home = stats_server(&ServerRequest {
            guild: HOME,
            caller: U1,
            home_guild: Some(0),
            days: Some(5),
            settings: &settings,
            data: &data,
            access: &access,
            names: &names,
            clock: &clock,
        });
        assert_eq!(zero_home.text, "foreign_guild");
        assert_eq!(data.hits.get(), 0);
        let shadow = mode(Mode::Shadow, OthersVisibleTo::Staff);
        let shaded = stats_user(&UserRequest {
            guild: OTHER,
            caller: U1,
            target: U2,
            home_guild: Some(HOME),
            days: Some(5),
            settings: &shadow,
            data: &data,
            access: &access,
            names: &names,
            staff: &PanicStaff,
            clock: &clock,
        });
        assert_eq!(shaded.text, "[shadow] foreign_guild");
        assert_eq!(data.hits.get(), 0);
    }

    #[test]
    fn zero_ids_are_invalid_and_query_nothing() {
        let data = CountingData::new();
        let names = PanicNames;
        let clock = FixedClock(NOW);
        let access = PanicAccess;
        let settings = live();
        let staff = PanicStaff;
        let caller = stats_me(&MeRequest {
            guild: HOME,
            caller: 0,
            home_guild: Some(HOME),
            days: Some(1),
            settings: &settings,
            data: &data,
            access: &access,
            names: &names,
            clock: &clock,
        });
        assert_eq!(caller.text, "invalid_id");
        let guild = stats_server(&ServerRequest {
            guild: 0,
            caller: U1,
            home_guild: Some(HOME),
            days: Some(1),
            settings: &settings,
            data: &data,
            access: &access,
            names: &names,
            clock: &clock,
        });
        assert_eq!(guild.text, "invalid_id");
        let target = stats_user(&UserRequest {
            guild: HOME,
            caller: U1,
            target: 0,
            home_guild: Some(HOME),
            days: Some(1),
            settings: &settings,
            data: &data,
            access: &access,
            names: &names,
            staff: &staff,
            clock: &clock,
        });
        assert_eq!(target.text, "invalid_id");
        assert!(target.ephemeral);
        assert_eq!(data.hits.get(), 0);
    }

    #[test]
    fn off_wins_over_a_foreign_guild() {
        let data = CountingData::new();
        let settings = mode(Mode::Off, OthersVisibleTo::Everyone);
        let answer = stats_me(&MeRequest {
            guild: OTHER,
            caller: 0,
            home_guild: None,
            days: Some(1),
            settings: &settings,
            data: &data,
            access: &PanicAccess,
            names: &PanicNames,
            clock: &FixedClock(NOW),
        });
        assert_eq!(answer.text, "feature_off");
        assert_eq!(data.hits.get(), 0);
    }

    #[test]
    fn each_stats_error_is_a_fixed_sentence_without_values() {
        let names = fixture_names();
        let clock = FixedClock(NOW);
        let access = AllowAll;
        let settings = live();
        let staff = BoolStaff(true);
        let codes = [
            StatsError::InvalidId,
            StatsError::RangeInvalid,
            StatsError::RangeTooLarge,
            StatsError::CorruptRow,
            StatsError::QueryFailed,
        ];
        for err in codes {
            let expect = format!("stats_unavailable ({})", err.code());
            let member = FailMember { which: 0, err };
            let from_totals = me!(
                &settings,
                &member,
                &access,
                &names,
                &clock,
                Some(5),
                HOME,
                U1,
            );
            assert_eq!(from_totals.text, expect, "totals {}", err.code());
            let daily = FailMember { which: 1, err };
            let from_daily = user!(
                &settings,
                &daily,
                &access,
                &names,
                &staff,
                &clock,
                U1,
                Some(5),
            );
            assert_eq!(from_daily.text, expect, "daily {}", err.code());
            let channels = FailMember { which: 2, err };
            let from_channels = me!(
                &settings,
                &channels,
                &access,
                &names,
                &clock,
                Some(5),
                HOME,
                U1,
            );
            assert_eq!(from_channels.text, expect, "channels {}", err.code());
            for which in 0..3 {
                let server_data = FailServer { which, err };
                let wide = server(&settings, &server_data, &access, &names, &clock, Some(5));
                assert_eq!(wide.text, expect, "server which={which} {}", err.code());
                assert!(wide.ephemeral);
                assert!(!wide.text.contains("8675309"), "{}", wide.text);
                assert!(!wide.text.contains(&SENTINEL.to_string()));
            }
        }
    }

    #[test]
    fn a_real_query_error_uses_the_same_sentence() {
        let conn = Connection::open_in_memory().expect("memory");
        let data = SqliteStatsData::new(&conn);
        let names = fixture_names();
        let clock = FixedClock(NOW);
        let settings = live();
        let access = AllowAll;
        let answer = me!(&settings, &data, &access, &names, &clock, Some(1), HOME, U1);
        assert_eq!(answer.text, "stats_unavailable (query_failed)");
        assert!(!answer.text.contains("activity_daily"), "{}", answer.text);
        assert!(!answer.text.contains("no such"), "{}", answer.text);
        assert!(answer.ephemeral);
    }

    #[test]
    fn reply_is_cut_to_1800_chars_on_a_char_boundary() {
        let data = SixChannels {
            seen_limit: Cell::new(0),
        };
        let huge = "@".repeat(2_000);
        let names = MapNames {
            users: vec![(U1, Some(huge.clone()))],
            channels: vec![(301, Some(huge))],
        };
        let clock = FixedClock(NOW);
        let settings = live();
        let access = AllowAll;
        let answer = me!(&settings, &data, &access, &names, &clock, Some(1), HOME, U1);
        assert_eq!(
            answer.text.chars().count(),
            1_800,
            "{}",
            answer.text.chars().count()
        );
        assert!(answer.ephemeral);
        assert!(answer.text.is_char_boundary(answer.text.len()));
        assert!(!answer.text.contains("@everyone"));
        let shadow = mode(Mode::Shadow, OthersVisibleTo::Staff);
        let shaded = server(&shadow, &data, &access, &names, &clock, Some(1));
        assert_eq!(shaded.text.chars().count(), 1_800);
        assert!(shaded.text.starts_with("[shadow] "));
    }

    #[test]
    fn hostile_names_cannot_form_a_mention_or_a_new_line() {
        let conn = open_db();
        insert(&conn, "2024-03-03", HOME, U1, C1, 2, 0);
        let data = SqliteStatsData::new(&conn);
        let names = MapNames {
            users: vec![(U1, Some("café".to_string()))],
            channels: vec![(C1, Some("café bad@everyone <#4242>\nnext".to_string()))],
        };
        let clock = FixedClock(NOW);
        let settings = live();
        let access = AllowAll;
        let answer = me!(&settings, &data, &access, &names, &clock, Some(1), HOME, U1);
        assert!(answer.ephemeral);
        assert!(!answer.text.contains("@everyone"), "{}", answer.text);
        assert!(!answer.text.contains("<#4242>"), "{}", answer.text);
        assert!(answer.text.contains("@\u{200B}"), "{}", answer.text);
        assert!(answer.text.contains("<\u{200B}"), "{}", answer.text);
        assert!(answer.text.contains("caf?"), "{}", answer.text);
        assert!(
            !answer.text.contains('\n') || answer.text.lines().count() == 7,
            "{}",
            answer.text
        );
        assert!(!answer.text.contains("next\n") || !answer.text.contains("\nnext"));
        // The injected newline is a '?', so "next" stays on the channel line.
        let channel_line = answer
            .text
            .lines()
            .find(|line| line.contains("next"))
            .unwrap_or("");
        assert!(
            channel_line.contains('?'),
            "newline not replaced: {channel_line}"
        );
        assert!(!channel_line.starts_with("next"));
    }

    #[test]
    fn voice_minutes_floor_the_daily_total_not_each_channel() {
        let conn = open_db();
        insert(&conn, "2024-03-03", HOME, U1, C1, 1, 50);
        insert(&conn, "2024-03-03", HOME, U1, C2, 0, 50);
        let data = SqliteStatsData::new(&conn);
        let names = fixture_names();
        let clock = FixedClock(NOW);
        let settings = live();
        let answer = me!(
            &settings,
            &data,
            &AllowAll,
            &names,
            &clock,
            Some(1),
            HOME,
            U1,
        );
        assert_eq!(
            answer.text,
            "messages 1\nvoice 100 sec\nactive days 1\nmsg █\nvoice min █\nchannels:\nalpha 1\nbeta 0"
        );
    }

    #[test]
    fn zero_fill_crosses_the_month_and_the_year() {
        let conn = open_db();
        insert(&conn, "2024-02-28", HOME, U1, C1, 5, 0);
        insert(&conn, "2024-12-31", HOME, U1, C1, 3, 0);
        let data = SqliteStatsData::new(&conn);
        let names = fixture_names();
        let settings = live();
        let access = AllowAll;
        // 2024-03-01 is day 19783. Span 3 is Feb 28, Feb 29, Mar 1.
        let march = FixedClock(19_783 * 86_400);
        let month = me!(&settings, &data, &access, &names, &march, Some(3), HOME, U1);
        let month_line = month
            .text
            .lines()
            .find(|line| line.starts_with("msg "))
            .unwrap_or("");
        assert_eq!(month_line, "msg █▁▁", "month zero-fill: {}", month.text);
        // 2025-01-01 is day 20089. Span 2 is Dec 31 and Jan 1.
        let january = FixedClock(20_089 * 86_400);
        let year = me!(
            &settings,
            &data,
            &access,
            &names,
            &january,
            Some(2),
            HOME,
            U1,
        );
        assert!(
            year.text.contains("msg █▁"),
            "year zero-fill: {}",
            year.text
        );
        assert!(year.ephemeral);
    }

    #[test]
    fn two_guilds_stay_out_of_every_command() {
        let conn = open_db();
        insert(&conn, "2024-03-03", HOME, U1, C1, 4, 8);
        insert(&conn, "2024-03-03", OTHER, U1, C2, 50_000, 60_000);
        insert(&conn, "2024-03-03", OTHER, SENTINEL, SENTINEL, 50_000, 0);
        let data = SqliteStatsData::new(&conn);
        let names = MapNames {
            users: vec![
                (U1, Some("ada".to_string())),
                (SENTINEL, Some("other-guild-user".to_string())),
            ],
            channels: vec![
                (C1, Some("alpha".to_string())),
                (C2, Some("beta".to_string())),
                (SENTINEL, Some("other-guild-chan".to_string())),
            ],
        };
        let clock = FixedClock(NOW);
        let settings = live();
        let access = AllowAll;
        let staff = BoolStaff(true);
        let mine = me!(&settings, &data, &access, &names, &clock, Some(1), HOME, U1);
        let other_user = user!(
            &settings,
            &data,
            &access,
            &names,
            &staff,
            &clock,
            U1,
            Some(1),
        );
        let wide = server(&settings, &data, &access, &names, &clock, Some(1));
        for answer in [&mine, &other_user, &wide] {
            assert!(answer.ephemeral);
            assert!(!answer.text.contains("50.0k"), "leak {}", answer.text);
            assert!(!answer.text.contains("60.0k"), "leak {}", answer.text);
            assert!(!answer.text.contains("50000"), "leak {}", answer.text);
            assert!(!answer.text.contains("other-guild"), "leak {}", answer.text);
            assert!(
                !answer.text.contains(&SENTINEL.to_string()),
                "leak {}",
                answer.text
            );
            assert!(
                answer.text.contains("alpha") || answer.text.contains("messages 4"),
                "{}",
                answer.text
            );
        }
        assert_eq!(mine.text, other_user.text);
    }

    #[test]
    fn file_bytes_and_row_count_stay_put_after_every_command() {
        let dir = std::path::Path::new("target/st2-tests");
        std::fs::create_dir_all(dir).expect("scratch");
        let path = dir.join("readonly.sqlite");
        let _ = std::fs::remove_file(&path);
        {
            let mut conn = Connection::open(&path).expect("file db");
            Repository::new(&mut conn).migrate().expect("migrate");
            insert(&conn, "2024-03-03", HOME, U1, C1, 3, 4);
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                .expect("checkpoint");
        }
        let before = std::fs::read(&path).expect("read before");
        {
            let conn = Connection::open(&path).expect("reopen");
            let count_before = fingerprint(&conn);
            let data = SqliteStatsData::new(&conn);
            let names = fixture_names();
            let clock = FixedClock(NOW);
            let settings = live();
            let access = AllowAll;
            let staff = BoolStaff(true);
            let mine = me!(&settings, &data, &access, &names, &clock, Some(1), HOME, U1);
            assert!(mine.text.contains("messages 3"), "{}", mine.text);
            let _ = user!(
                &settings,
                &data,
                &access,
                &names,
                &staff,
                &clock,
                U1,
                Some(1),
            );
            let _ = server(&settings, &data, &access, &names, &clock, Some(1));
            let off = mode(Mode::Off, OthersVisibleTo::Staff);
            let _ = me!(&off, &data, &access, &names, &clock, Some(1), HOME, U1);
            assert_eq!(fingerprint(&conn), count_before);
        }
        let after = std::fs::read(&path).expect("read after");
        assert_eq!(before, after);
    }

    #[test]
    fn sentinel_id_is_absent_from_reply_error_and_debug() {
        let conn = open_db();
        insert(&conn, "2024-03-03", HOME, U1, SENTINEL, 6, 12);
        let data = SqliteStatsData::new(&conn);
        let names = MapNames {
            users: vec![(U1, Some("ada".to_string()))],
            channels: vec![(SENTINEL, Some("lobby".to_string()))],
        };
        let clock = FixedClock(NOW);
        let settings = live();
        let access = AllowAll;
        let staff = BoolStaff(true);
        let request = MeRequest {
            guild: HOME,
            caller: U1,
            home_guild: Some(HOME),
            days: Some(1),
            settings: &settings,
            data: &data,
            access: &access,
            names: &names,
            clock: &clock,
        };
        let answer = stats_me(&request);
        assert!(answer.text.contains("lobby"), "{}", answer.text);
        let user_request = UserRequest {
            guild: HOME,
            caller: U1,
            target: U1,
            home_guild: Some(HOME),
            days: Some(1),
            settings: &settings,
            data: &data,
            access: &access,
            names: &names,
            staff: &staff,
            clock: &clock,
        };
        let server_request = ServerRequest {
            guild: HOME,
            caller: U1,
            home_guild: Some(HOME),
            days: Some(1),
            settings: &settings,
            data: &data,
            access: &access,
            names: &names,
            clock: &clock,
        };
        let err_data = ErrData(StatsError::CorruptRow);
        let err = stats_me(&MeRequest {
            guild: HOME,
            caller: U1,
            home_guild: Some(HOME),
            days: Some(1),
            settings: &settings,
            data: &err_data,
            access: &access,
            names: &names,
            clock: &clock,
        });
        let blobs = [
            answer.text.clone(),
            err.text.clone(),
            format!("{answer:?}"),
            format!("{err:?}"),
            format!("{request:?}"),
            format!("{user_request:?}"),
            format!("{server_request:?}"),
            format!("{:?}", StatsError::CorruptRow),
            StatsError::CorruptRow.to_string(),
        ];
        let hex = format!("{SENTINEL:x}");
        let upper = format!("{SENTINEL:X}");
        for blob in &blobs {
            assert!(!blob.contains(&SENTINEL.to_string()), "{blob}");
            assert!(!blob.contains(&hex), "{blob}");
            assert!(!blob.contains(&upper), "{blob}");
            assert!(!blob.contains(&format!("<@{SENTINEL}>")), "{blob}");
            assert!(!blob.contains(&format!("<#{SENTINEL}>")), "{blob}");
        }
    }

    #[test]
    fn clock_extremes_do_not_panic() {
        let data = CountingData::new();
        let names = MapNames {
            users: vec![],
            channels: vec![],
        };
        let settings = live();
        let access = AllowAll;
        for now in [i64::MIN, i64::MAX, -1, 0] {
            let answer = me!(
                &settings,
                &data,
                &access,
                &names,
                &FixedClock(now),
                Some(90),
                HOME,
                U1,
            );
            assert!(answer.ephemeral, "{now}");
            assert!(
                answer.text == "no activity recorded"
                    || answer.text.starts_with("stats_unavailable ("),
                "{now} {}",
                answer.text
            );
        }
    }

    #[test]
    fn large_counts_use_format_count() {
        let conn = open_db();
        insert(&conn, "2024-03-03", HOME, U1, C1, 1_500, 2_550_000);
        let data = SqliteStatsData::new(&conn);
        let names = fixture_names();
        let clock = FixedClock(NOW);
        let settings = live();
        let answer = me!(
            &settings,
            &data,
            &AllowAll,
            &names,
            &clock,
            Some(1),
            HOME,
            U1,
        );
        assert!(answer.text.contains("1.5k"), "{}", answer.text);
        assert!(answer.text.contains("2.5M"), "{}", answer.text);
        assert!(!answer.text.contains("1500"), "{}", answer.text);
        assert!(!answer.text.contains("2550000"), "{}", answer.text);
    }

    #[test]
    fn bad_others_value_stays_staff_and_is_not_echoed() {
        let conn = open_db();
        seed_fixture(&conn);
        let data = SqliteStatsData::new(&conn);
        let names = fixture_names();
        let clock = FixedClock(NOW);
        let access = AllowAll;
        let secret = "OTHERS_SECRET_ZZZ_77";
        let settings = crate::stats::config::parse(|key| {
            if key == crate::stats::config::KEY_MODE {
                Some("live".to_string())
            } else if key == KEY_OTHERS {
                Some(secret.to_string())
            } else {
                None
            }
        });
        assert_eq!(settings.others_visible_to, OthersVisibleTo::Staff);
        let denied = user!(
            &settings,
            &data,
            &access,
            &names,
            &BoolStaff(false),
            &clock,
            U2,
            Some(5),
        );
        assert_eq!(denied.text, "others_not_visible");
        assert!(!denied.text.contains(secret), "{}", denied.text);
        let allowed = user!(
            &settings,
            &data,
            &access,
            &names,
            &BoolStaff(true),
            &clock,
            U2,
            Some(5),
        );
        assert_eq!(allowed.text, USER_TEXT);
        assert!(!format!("{settings:?}").contains(secret));
    }

    #[test]
    fn seeded_sweep_matches_a_naive_recomputation() {
        let conn = open_db();
        let mut seed = 0x57A7_5EEDu64;
        let mut next = || {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            seed
        };
        for n in 0..1_000 {
            conn.execute("DELETE FROM activity_daily", [])
                .expect("clear");
            let span = (next() % 7) as u32 + 1;
            let user = 101 + (next() % 3);
            let deny = 201 + (next() % 6);
            let mut rows: Vec<(i64, u64, u64, u64, u64)> = Vec::new();
            let count = (next() % 8) as usize;
            for _ in 0..count {
                let day = TODAY - i64::try_from(next() % u64::from(span + 2)).expect("day offset");
                let who = 101 + (next() % 3);
                let channel = 201 + (next() % 6);
                let messages = next() % 20;
                let voice = next() % 180;
                if let Some(slot) = rows
                    .iter_mut()
                    .find(|row| row.0 == day && row.1 == who && row.2 == channel)
                {
                    slot.3 = slot.3.saturating_add(messages);
                    slot.4 = slot.4.saturating_add(voice);
                } else {
                    rows.push((day, who, channel, messages, voice));
                }
            }
            for row in &rows {
                insert(
                    &conn,
                    day_text_for(row.0),
                    HOME,
                    row.1,
                    row.2,
                    i64::try_from(row.3).unwrap(),
                    i64::try_from(row.4).unwrap(),
                );
            }
            // A second guild's row must never show up. 50_000 formats as 50.0k.
            insert(&conn, "2024-03-03", OTHER, user, 909, 50_000, 60_000);
            let data = SqliteStatsData::new(&conn);
            let names = MapNames {
                users: (101..104).map(|id| (id, Some(format!("u{id}")))).collect(),
                channels: (201..207).map(|id| (id, Some(format!("c{id}")))).collect(),
            };
            let clock = FixedClock(NOW);
            let settings = live();
            let access = DenyChannel(deny);
            let answer = me!(
                &settings,
                &data,
                &access,
                &names,
                &clock,
                Some(span),
                HOME,
                user,
            );
            let expect = naive_member(&rows, user, TODAY, span, deny);
            assert_eq!(
                answer.text, expect,
                "seed case {n} span {span} user {user} deny {deny}"
            );
            assert!(answer.ephemeral);
            assert!(!answer.text.contains("50.0k"), "guild leak case {n}");
            assert!(!answer.text.contains("60.0k"), "guild leak case {n}");
        }
    }

    fn day_text_for(day: i64) -> &'static str {
        // The sweep only emits days near TODAY (2024-03-03 = 19785) within span+2 <= 9.
        match day {
            19_776 => "2024-02-23",
            19_777 => "2024-02-24",
            19_778 => "2024-02-25",
            19_779 => "2024-02-26",
            19_780 => "2024-02-27",
            19_781 => "2024-02-28",
            19_782 => "2024-02-29",
            19_783 => "2024-03-01",
            19_784 => "2024-03-02",
            19_785 => "2024-03-03",
            _ => panic!("unexpected sweep day {day}"),
        }
    }

    fn naive_member(
        rows: &[(i64, u64, u64, u64, u64)],
        user: u64,
        today: i64,
        span: u32,
        deny: u64,
    ) -> String {
        use crate::stats::chart::{bucket_daily, format_count};
        let from = today - i64::from(span) + 1;
        let mine: Vec<_> = rows
            .iter()
            .copied()
            .filter(|row| row.1 == user && row.0 >= from && row.0 <= today)
            .collect();
        let messages: u64 = mine.iter().fold(0, |acc, row| acc.saturating_add(row.3));
        let voice: u64 = mine.iter().fold(0, |acc, row| acc.saturating_add(row.4));
        let mut days = Vec::new();
        for row in &mine {
            if !days.contains(&row.0) {
                days.push(row.0);
            }
        }
        if messages == 0 && voice == 0 && days.is_empty() {
            return "no activity recorded".to_string();
        }
        let mut msg_pairs = Vec::new();
        let mut min_pairs = Vec::new();
        for day in &days {
            let mut msg = 0_u64;
            let mut sec = 0_u64;
            for row in &mine {
                if row.0 == *day {
                    msg = msg.saturating_add(row.3);
                    sec = sec.saturating_add(row.4);
                }
            }
            msg_pairs.push((*day, msg));
            min_pairs.push((*day, sec / 60));
        }
        let msg_spark = sparkline(&bucket_daily(&msg_pairs, today, span));
        let min_spark = sparkline(&bucket_daily(&min_pairs, today, span));
        let mut channels: Vec<(u64, u64, u64)> = Vec::new();
        for row in &mine {
            if let Some(slot) = channels.iter_mut().find(|item| item.0 == row.2) {
                slot.1 = slot.1.saturating_add(row.3);
                slot.2 = slot.2.saturating_add(row.4);
            } else {
                channels.push((row.2, row.3, row.4));
            }
        }
        channels.sort_by(|left, right| {
            right
                .1
                .cmp(&left.1)
                .then(right.2.cmp(&left.2))
                .then(left.0.cmp(&right.0))
        });
        let visible: Vec<_> = channels
            .into_iter()
            .filter(|item| item.0 != deny)
            .take(5)
            .collect();
        let mut text = format!(
            "messages {}\nvoice {} sec\nactive days {}\nmsg {}\nvoice min {}\nchannels:",
            format_count(messages),
            format_count(voice),
            format_count(u64::try_from(days.len()).unwrap_or(u64::MAX)),
            msg_spark,
            min_spark
        );
        for (channel, messages, _) in visible {
            text.push('\n');
            text.push_str(&format!("c{channel} {}", format_count(messages)));
        }
        text
    }
}
