#![allow(dead_code)] // wired by a later card

//! Pure voice-room sorting policy: the order of the managed rooms of one category.
//!
//! No serenity type, no clock read, no I/O and no randomness. The caller passes the
//! rooms, the hub position and the time in unix seconds; nothing is stored, so the
//! plan is a value the caller may apply, record or throw away.
//!
//! The feature ships OFF. A wiring card reads the settings, calls [`plan`] and
//! applies the moves. The `VC_SORT_*` keys are not registered in `KNOWN_KEYS` yet.
//!
//! Privacy: no channel id, name or text appears in any `Debug`, `Display` or error.
//! A refused setting names the KEY only and never echoes the value.
//!
//! The move cap exists because Discord rate-limits channel position edits. The
//! exact Discord figure is not verified here: the cap is a setting, not a measured
//! limit.

use std::cmp::Reverse;
use std::fmt;

use crate::settings::{parse_duration_secs, parse_mode, Mode, SettingError};

/// Environment key that switches the sorting on.
///
/// Default: `off`. Read by the wiring card, not by this module.
pub const KEY_MODE: &str = "VC_SORT_MODE";
/// Environment key holding the state codes in priority order, comma separated.
///
/// Default: [`DEFAULT_ORDER`].
pub const KEY_ORDER: &str = "VC_SORT_ORDER";
/// Environment key holding how many position moves one run may plan.
///
/// Default: [`DEFAULT_MAX_MOVES_PER_RUN`].
pub const KEY_MAX_MOVES_PER_RUN: &str = "VC_SORT_MAX_MOVES_PER_RUN";

/// The default state order: looking, ask to join, open, do not disturb.
pub const DEFAULT_ORDER: &str = "looking,ask_to_join,open,do_not_disturb";
/// The default number of position moves one run may plan.
pub const DEFAULT_MAX_MOVES_PER_RUN: u32 = 5;
/// The smallest number of position moves one run may plan.
pub const MIN_MAX_MOVES_PER_RUN: u32 = 1;
/// The largest number of position moves one run may plan.
pub const MAX_MAX_MOVES_PER_RUN: u32 = 20;

/// The state of a room, as the sorter sees it.
///
/// The codes are the ones VC2a renders: `looking`, `ask_to_join` and
/// `do_not_disturb` are the flags of a room, `open` is a room with none of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SortState {
    /// The room is looking for more members.
    Looking,
    /// The room asks for a request before a member may enter.
    AskToJoin,
    /// The room carries none of the three state flags.
    Open,
    /// The room is closed to new members.
    DoNotDisturb,
}

impl SortState {
    /// A stable machine code. It never carries an id, a name or any text.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Looking => "looking",
            Self::AskToJoin => "ask_to_join",
            Self::Open => "open",
            Self::DoNotDisturb => "do_not_disturb",
        }
    }

    /// Reads a state code. The code is trimmed and lower-cased first.
    pub fn from_code(code: &str) -> Option<Self> {
        match code.trim().to_ascii_lowercase().as_str() {
            "looking" => Some(Self::Looking),
            "ask_to_join" => Some(Self::AskToJoin),
            "open" => Some(Self::Open),
            "do_not_disturb" => Some(Self::DoNotDisturb),
            _ => None,
        }
    }
}

/// The reason a configuration value was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsErrorKind {
    /// The value is not a number, or not one of the accepted tokens.
    Invalid,
    /// The value is a number outside the documented bounds.
    OutOfRange,
    /// The order names a state code the sorter does not know.
    UnknownState,
    /// The order names the same state code twice.
    DuplicateState,
}

impl SettingsErrorKind {
    /// A stable machine code. It never carries the refused value.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::OutOfRange => "out_of_range",
            Self::UnknownState => "unknown_state",
            Self::DuplicateState => "duplicate_state",
        }
    }
}

/// A refused configuration value.
///
/// The error names the configuration key that was refused and never echoes the
/// value, so it is safe to log verbatim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsError {
    key: &'static str,
    kind: SettingsErrorKind,
}

impl SettingsError {
    fn new(key: &'static str, kind: SettingsErrorKind) -> Self {
        Self { key, kind }
    }

    /// The configuration key that was refused.
    pub const fn key(&self) -> &'static str {
        self.key
    }

    /// The stable reason code for this refusal.
    pub const fn kind(&self) -> SettingsErrorKind {
        self.kind
    }

    /// A stable machine code for this refusal.
    pub const fn code(&self) -> &'static str {
        self.kind.code()
    }
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.key, self.code())
    }
}

impl std::error::Error for SettingsError {}

/// The validated configuration of the voice-room sorting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SortSettings {
    mode: Mode,
    order: Vec<SortState>,
    max_moves_per_run: u32,
}

impl Default for SortSettings {
    fn default() -> Self {
        Self {
            mode: Mode::Off,
            order: default_order(),
            max_moves_per_run: DEFAULT_MAX_MOVES_PER_RUN,
        }
    }
}

impl SortSettings {
    /// Reads and validates every key through `lookup`.
    ///
    /// A key that is unset or blank takes its default. The first refused value is
    /// returned as an error that names the KEY only. An unknown mode reads as
    /// `off`.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, SettingsError> {
        // An unset key and a blank value both take the default.
        let get = |key: &str| lookup(key).filter(|value| !value.trim().is_empty());
        // `parse_mode` never fails: an unset, blank or unknown token reads as off.
        let mode = match get(KEY_MODE) {
            Some(raw) => parse_mode(KEY_MODE, Some(raw.trim())).unwrap_or(Mode::Off),
            None => Mode::Off,
        };
        let order = match get(KEY_ORDER) {
            Some(raw) => parse_order(&raw)?,
            None => default_order(),
        };
        let max_moves_per_run = match get(KEY_MAX_MOVES_PER_RUN) {
            Some(raw) => parse_duration_secs(
                KEY_MAX_MOVES_PER_RUN,
                Some(raw.trim()),
                u64::from(MIN_MAX_MOVES_PER_RUN),
                u64::from(MAX_MAX_MOVES_PER_RUN),
            )
            .map_err(|err| map_setting_error(KEY_MAX_MOVES_PER_RUN, err))?
                as u32,
            None => DEFAULT_MAX_MOVES_PER_RUN,
        };
        Ok(Self {
            mode,
            order,
            max_moves_per_run,
        })
    }

    /// The operating mode.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The state codes in priority order, the first one first.
    pub fn order(&self) -> &[SortState] {
        &self.order
    }

    /// How many position moves one run may plan.
    pub fn max_moves_per_run(&self) -> u32 {
        self.max_moves_per_run
    }
}

/// The state flags of one room, as VC2a keeps them.
///
/// `nsfw` and `high_quality` are not states of the sorter, so they are not here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StateFlags {
    /// The room is looking for more members.
    pub looking_for_more: bool,
    /// The room asks for a request before a member may enter.
    pub ask_to_join: bool,
    /// The room is closed to new members.
    pub do_not_disturb: bool,
}

/// The plain facts about one channel of the category.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RoomFacts {
    /// Id of the channel.
    pub channel_id: u64,
    /// The state flags VC2a keeps for the room.
    pub flags: StateFlags,
    /// When the room was created, in epoch seconds.
    pub created_at: i64,
    /// The current position of the channel in the category.
    pub position: u32,
    /// How many members are in the room.
    pub occupancy: u32,
    /// Whether the bot tracks this channel as one of its own rooms.
    pub is_managed: bool,
}

impl fmt::Debug for RoomFacts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RoomFacts")
            .field("channel", &"<redacted>")
            .field("flags", &self.flags)
            .field("created_at", &self.created_at)
            .field("position", &self.position)
            .field("occupancy", &self.occupancy)
            .field("managed", &self.is_managed)
            .finish()
    }
}

/// One position write: the channel moves from one position to another.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Move {
    /// The channel to move.
    pub channel_id: u64,
    /// The position the channel holds now.
    pub from_position: u32,
    /// The position the channel must hold.
    pub to_position: u32,
}

impl fmt::Debug for Move {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Move")
            .field("channel", &"<redacted>")
            .field("from_position", &self.from_position)
            .field("to_position", &self.to_position)
            .finish()
    }
}

/// The plan for one category.
#[derive(Clone, PartialEq, Eq)]
pub struct SortPlan {
    moves: Vec<Move>,
    remaining: usize,
    shadow: bool,
    planned_at: i64,
}

impl SortPlan {
    /// The position writes, in the order they must be applied.
    pub fn moves(&self) -> &[Move] {
        &self.moves
    }

    /// How many moves were computed but left out because of the cap.
    pub fn remaining(&self) -> usize {
        self.remaining
    }

    /// True when the plan is a dry run and must not be applied.
    pub fn shadow(&self) -> bool {
        self.shadow
    }

    /// The time the plan was made, in epoch seconds.
    pub fn planned_at(&self) -> i64 {
        self.planned_at
    }

    /// True when the plan asks for no move at all.
    pub fn is_empty(&self) -> bool {
        self.moves.is_empty()
    }
}

impl fmt::Debug for SortPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SortPlan")
            .field("moves", &self.moves.len())
            .field("remaining", &self.remaining)
            .field("shadow", &self.shadow)
            .field("planned_at", &self.planned_at)
            .finish()
    }
}

/// Parses the comma separated state order.
///
/// An empty entry refuses the key: a half-written order is a mistake, not an order
/// to run without. A code the sorter does not know refuses the key, and so does the
/// same code twice: an order that names a code twice has two priorities for one
/// state.
fn parse_order(raw: &str) -> Result<Vec<SortState>, SettingsError> {
    let mut order: Vec<SortState> = Vec::new();
    for entry in raw.split(',') {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            return Err(SettingsError::new(KEY_ORDER, SettingsErrorKind::Invalid));
        }
        let Some(state) = SortState::from_code(trimmed) else {
            return Err(SettingsError::new(
                KEY_ORDER,
                SettingsErrorKind::UnknownState,
            ));
        };
        if order.contains(&state) {
            return Err(SettingsError::new(
                KEY_ORDER,
                SettingsErrorKind::DuplicateState,
            ));
        }
        order.push(state);
    }
    Ok(order)
}

/// The default state order.
fn default_order() -> Vec<SortState> {
    vec![
        SortState::Looking,
        SortState::AskToJoin,
        SortState::Open,
        SortState::DoNotDisturb,
    ]
}

/// Maps a helper error of `crate::settings` onto a refused value of this module.
///
/// The helper error names the key it refused; only the kind is carried over, so the
/// value never reaches the log.
fn map_setting_error(key: &'static str, err: SettingError) -> SettingsError {
    let kind = match err {
        SettingError::OutOfRange(_) => SettingsErrorKind::OutOfRange,
        SettingError::Unset(_) | SettingError::InvalidValue(_) | SettingError::ParseError(_) => {
            SettingsErrorKind::Invalid
        }
    };
    SettingsError::new(key, kind)
}

/// Plans the position moves that put the managed rooms of one category in order.
///
/// The order is the state priority of the configured order, then the occupancy
/// descending, then the creation time ascending, then the channel id ascending.
///
/// A room whose facts are unknown or conflicting, a room the bot does not manage and
/// the hub keep the position they hold: no move ever names them. A room that sits on
/// the hub's slot and a room that shares its slot with another managed room are left
/// where they are as well, because the sorter cannot say who holds that slot. A room
/// is moved exactly once, and only when it does not already hold its target position.
pub fn plan(settings: &SortSettings, rooms: &[RoomFacts], hub_position: u32, now: i64) -> SortPlan {
    let order = settings.order();
    let shadow = settings.mode == Mode::Shadow;
    // The feature ships off: an off run plans nothing at all, not even a count.
    if settings.mode == Mode::Off {
        return SortPlan {
            moves: Vec::new(),
            remaining: 0,
            shadow: false,
            planned_at: now,
        };
    }

    // Only the rooms the bot manages may be moved, and only the ones whose facts
    // are sound: a room that sits on the hub's slot, a room that shares its slot
    // with another room, and a room whose state is unknown or conflicting all keep
    // the position they hold.
    let managed: Vec<&RoomFacts> = rooms.iter().filter(|room| room.is_managed).collect();
    let mut movable: Vec<&RoomFacts> = Vec::new();
    for room in &managed {
        if room.position == hub_position {
            continue;
        }
        if managed
            .iter()
            .filter(|other| other.position == room.position)
            .count()
            > 1
        {
            continue;
        }
        if resolve_state(room.flags, order).is_none() {
            continue;
        }
        movable.push(room);
    }

    // The slots are the positions the movable rooms hold now, lowest first. A room
    // that already holds its target slot is not moved.
    let mut slots: Vec<(u32, &RoomFacts)> =
        movable.iter().map(|room| (room.position, *room)).collect();
    slots.sort_by_key(|(position, room)| (*position, room.channel_id));

    // The target order: state priority, occupancy descending, creation time
    // ascending, channel id ascending.
    let mut targets: Vec<&RoomFacts> = movable.clone();
    targets.sort_by_key(|room| {
        let state = resolve_state(room.flags, order).unwrap_or(SortState::Open);
        (
            state_priority(state, order),
            Reverse(room.occupancy),
            room.created_at,
            room.channel_id,
        )
    });

    // The minimal plan: the room that belongs in a slot moves into it, and a room
    // that already holds its target slot is not moved at all.
    let mut moves: Vec<Move> = Vec::new();
    for (index, room) in targets.iter().enumerate() {
        let Some((position, holder)) = slots.get(index).copied() else {
            break;
        };
        if holder.channel_id == room.channel_id {
            continue;
        }
        moves.push(Move {
            channel_id: room.channel_id,
            from_position: position_of(&slots, room),
            to_position: position,
        });
    }

    let cap = settings.max_moves_per_run() as usize;
    let remaining = moves.len().saturating_sub(cap);
    moves.truncate(cap);
    SortPlan {
        moves,
        remaining,
        shadow,
        planned_at: now,
    }
}

/// The position a room holds among the slots.
fn position_of(slots: &[(u32, &RoomFacts)], room: &RoomFacts) -> u32 {
    slots
        .iter()
        .find(|(_, holder)| holder.channel_id == room.channel_id)
        .map_or(room.position, |(position, _)| *position)
}

/// The state of a room, as the configured order sees it.
///
/// Two flags that contradict each other make the facts conflicting and the state
/// unknown. Otherwise the state is the flag the order names first; a room with no
/// flag at all is `open`. A state the order does not name is unknown too, because
/// the order does not say where such a room belongs.
///
/// `None` when the facts are unknown or conflicting.
fn resolve_state(flags: StateFlags, order: &[SortState]) -> Option<SortState> {
    if flags.looking_for_more && flags.do_not_disturb {
        return None;
    }
    let mut candidates: Vec<SortState> = Vec::new();
    if flags.looking_for_more {
        candidates.push(SortState::Looking);
    }
    if flags.ask_to_join {
        candidates.push(SortState::AskToJoin);
    }
    if flags.do_not_disturb {
        candidates.push(SortState::DoNotDisturb);
    }
    if candidates.is_empty() {
        candidates.push(SortState::Open);
    }
    let mut best: Option<(usize, SortState)> = None;
    for candidate in candidates {
        if let Some(index) = order.iter().position(|code| *code == candidate) {
            if best.is_none_or(|(seen, _)| index < seen) {
                best = Some((index, candidate));
            }
        }
    }
    best.map(|(_, state)| state)
}

/// The position of a state in the configured order.
fn state_priority(state: SortState, order: &[SortState]) -> usize {
    order
        .iter()
        .position(|code| *code == state)
        .unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        move |key: &str| owned.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    fn settings(pairs: &[(&str, &str)]) -> SortSettings {
        SortSettings::from_lookup(lookup(pairs)).expect("settings parse")
    }

    fn flags(looking: bool, ask_to_join: bool, do_not_disturb: bool) -> StateFlags {
        StateFlags {
            looking_for_more: looking,
            ask_to_join,
            do_not_disturb,
        }
    }

    fn room(
        channel_id: u64,
        position: u32,
        occupancy: u32,
        created_at: i64,
        flags: StateFlags,
    ) -> RoomFacts {
        RoomFacts {
            channel_id,
            flags,
            created_at,
            position,
            occupancy,
            is_managed: true,
        }
    }

    fn unmanaged(channel_id: u64, position: u32) -> RoomFacts {
        RoomFacts {
            channel_id,
            flags: StateFlags::default(),
            created_at: 0,
            position,
            occupancy: 0,
            is_managed: false,
        }
    }

    fn triples(sorted: &SortPlan) -> Vec<(u64, u32, u32)> {
        sorted
            .moves()
            .iter()
            .map(|m| (m.channel_id, m.from_position, m.to_position))
            .collect()
    }

    // ---------------------------------------------------------------------
    // Settings.
    // ---------------------------------------------------------------------

    #[test]
    fn defaults_are_literal() {
        let s = SortSettings::default();
        assert_eq!(s.mode(), Mode::Off);
        assert_eq!(
            s.order(),
            &[
                SortState::Looking,
                SortState::AskToJoin,
                SortState::Open,
                SortState::DoNotDisturb
            ]
        );
        assert_eq!(s.max_moves_per_run(), 5);
    }

    #[test]
    fn every_key_is_read() {
        let s = settings(&[
            (KEY_MODE, "shadow"),
            (KEY_ORDER, "open,looking"),
            (KEY_MAX_MOVES_PER_RUN, "7"),
        ]);
        assert_eq!(s.mode(), Mode::Shadow);
        assert_eq!(s.order(), &[SortState::Open, SortState::Looking]);
        assert_eq!(s.max_moves_per_run(), 7);
    }

    #[test]
    fn blank_values_take_the_default() {
        let s = settings(&[(KEY_MODE, ""), (KEY_ORDER, ""), (KEY_MAX_MOVES_PER_RUN, "")]);
        assert_eq!(s.mode(), Mode::Off);
        assert_eq!(s.order().len(), 4);
        assert_eq!(s.max_moves_per_run(), 5);
    }

    /// A value of blanks only is blank too: it takes the default and is not a
    /// half-written order.
    #[test]
    fn a_value_of_blanks_takes_the_default() {
        let s = settings(&[
            (KEY_MODE, "   "),
            (KEY_ORDER, "   "),
            (KEY_MAX_MOVES_PER_RUN, "   "),
        ]);
        assert_eq!(s.mode(), Mode::Off);
        assert_eq!(s.order().len(), 4);
        assert_eq!(s.max_moves_per_run(), 5);
    }

    #[test]
    fn mode_tokens_read_as_off_when_unknown() {
        for (value, mode) in [
            ("", Mode::Off),
            ("off", Mode::Off),
            ("shadow", Mode::Shadow),
            ("live", Mode::Live),
            ("SHADOW", Mode::Shadow),
            ("  live  ", Mode::Live),
            ("enabled", Mode::Off),
            ("true", Mode::Off),
        ] {
            assert_eq!(settings(&[(KEY_MODE, value)]).mode(), mode, "{value}");
        }
    }

    #[test]
    fn max_moves_bounds_table() {
        // (value, accepted value, refused code)
        for (value, expected, refused) in [
            ("1", Some(1), "out_of_range"),
            ("5", Some(5), "out_of_range"),
            ("20", Some(20), "out_of_range"),
            ("0", None, "out_of_range"),
            ("21", None, "out_of_range"),
            ("abc", None, "invalid"),
            ("-1", None, "invalid"),
            ("1e3", None, "invalid"),
        ] {
            match expected {
                Some(number) => assert_eq!(
                    settings(&[(KEY_MAX_MOVES_PER_RUN, value)]).max_moves_per_run(),
                    number,
                    "{value}"
                ),
                None => {
                    let err = SortSettings::from_lookup(lookup(&[(KEY_MAX_MOVES_PER_RUN, value)]))
                        .unwrap_err();
                    assert_eq!(err.key(), KEY_MAX_MOVES_PER_RUN, "{value}");
                    assert_eq!(err.code(), refused, "{value}");
                }
            }
        }
    }

    #[test]
    fn bad_value_names_the_key_only() {
        let err =
            SortSettings::from_lookup(lookup(&[(KEY_MAX_MOVES_PER_RUN, "SENTINEL_VALUE_77")]))
                .unwrap_err();
        assert_eq!(err.key(), KEY_MAX_MOVES_PER_RUN);
        assert_eq!(err.to_string(), "VC_SORT_MAX_MOVES_PER_RUN: invalid");
        assert!(!format!("{err:?}").contains("SENTINEL"));
    }

    #[test]
    fn order_rejects_an_unknown_code() {
        let err = SortSettings::from_lookup(lookup(&[(KEY_ORDER, "looking,bogus")])).unwrap_err();
        assert_eq!(err.key(), KEY_ORDER);
        assert_eq!(err.code(), "unknown_state");
        assert_eq!(err.to_string(), "VC_SORT_ORDER: unknown_state");
    }

    #[test]
    fn order_rejects_a_duplicate_code() {
        let err = SortSettings::from_lookup(lookup(&[(KEY_ORDER, "looking,looking")])).unwrap_err();
        assert_eq!(err.key(), KEY_ORDER);
        assert_eq!(err.code(), "duplicate_state");
        assert_eq!(err.to_string(), "VC_SORT_ORDER: duplicate_state");
    }

    #[test]
    fn order_rejects_an_empty_entry() {
        for value in ["looking,", ",looking", ",", "looking,,open"] {
            let err = SortSettings::from_lookup(lookup(&[(KEY_ORDER, value)])).unwrap_err();
            assert_eq!(err.key(), KEY_ORDER, "{value}");
            assert_eq!(err.code(), "invalid", "{value}");
        }
    }

    #[test]
    fn order_accepts_one_code_and_a_reordered_list() {
        assert_eq!(
            settings(&[(KEY_ORDER, "looking")]).order(),
            &[SortState::Looking]
        );
        assert_eq!(
            settings(&[(KEY_ORDER, "do_not_disturb,open,ask_to_join,looking")]).order(),
            &[
                SortState::DoNotDisturb,
                SortState::Open,
                SortState::AskToJoin,
                SortState::Looking
            ]
        );
    }

    // ---------------------------------------------------------------------
    // Codes.
    // ---------------------------------------------------------------------

    #[test]
    fn state_codes_are_pinned() {
        const STATES: [SortState; 4] = [
            SortState::Looking,
            SortState::AskToJoin,
            SortState::Open,
            SortState::DoNotDisturb,
        ];
        assert_eq!(
            STATES.map(|state| state.code()),
            ["looking", "ask_to_join", "open", "do_not_disturb"]
        );
        for state in STATES {
            assert_eq!(SortState::from_code(state.code()), Some(state));
        }
        assert_eq!(SortState::from_code("LOOKING"), Some(SortState::Looking));
        assert_eq!(SortState::from_code(" looking "), Some(SortState::Looking));
        assert_eq!(SortState::from_code("bogus"), None);
        assert_eq!(SortState::from_code(""), None);
    }

    #[test]
    fn settings_error_codes_are_pinned() {
        const KINDS: [SettingsErrorKind; 4] = [
            SettingsErrorKind::Invalid,
            SettingsErrorKind::OutOfRange,
            SettingsErrorKind::UnknownState,
            SettingsErrorKind::DuplicateState,
        ];
        assert_eq!(
            KINDS.map(|kind| kind.code()),
            [
                "invalid",
                "out_of_range",
                "unknown_state",
                "duplicate_state"
            ]
        );
    }

    // ---------------------------------------------------------------------
    // The plan.
    // ---------------------------------------------------------------------

    #[test]
    fn off_plans_nothing() {
        let rooms = vec![
            room(11, 1, 1, 100, flags(false, false, true)),
            room(12, 2, 1, 100, flags(true, false, false)),
        ];
        let s = settings(&[(KEY_MODE, "off")]);
        let sorted = plan(&s, &rooms, 0, 1_000);
        assert!(sorted.moves().is_empty());
        assert_eq!(sorted.remaining(), 0);
        assert!(!sorted.shadow());
        assert!(sorted.is_empty());
    }

    #[test]
    fn shadow_marks_the_plan_not_to_apply() {
        let rooms = vec![
            room(11, 1, 1, 100, flags(false, false, true)),
            room(12, 2, 1, 100, flags(true, false, false)),
        ];
        let live = settings(&[(KEY_MODE, "live")]);
        let shadow = settings(&[(KEY_MODE, "shadow")]);
        let live_plan = plan(&live, &rooms, 0, 1_000);
        let shadow_plan = plan(&shadow, &rooms, 0, 1_000);
        assert!(!live_plan.shadow());
        assert!(shadow_plan.shadow());
        assert_eq!(triples(&shadow_plan), triples(&live_plan));
        assert_eq!(shadow_plan.remaining(), live_plan.remaining());
    }

    #[test]
    fn already_sorted_category_plans_nothing() {
        let rooms = vec![
            room(11, 1, 1, 100, flags(true, false, false)),
            room(12, 2, 1, 100, flags(false, true, false)),
            room(13, 3, 1, 100, flags(false, false, false)),
            room(14, 4, 1, 100, flags(false, false, true)),
        ];
        let s = settings(&[(KEY_MODE, "live")]);
        let sorted = plan(&s, &rooms, 0, 1_000);
        assert!(sorted.moves().is_empty());
        assert_eq!(sorted.remaining(), 0);
    }

    #[test]
    fn state_priority_orders_the_rooms() {
        let rooms = vec![
            room(11, 1, 1, 100, flags(false, false, true)),
            room(12, 2, 1, 100, flags(true, false, false)),
            room(13, 3, 1, 100, flags(false, false, false)),
            room(14, 4, 1, 100, flags(false, true, false)),
        ];
        let s = settings(&[(KEY_MODE, "live")]);
        let sorted = plan(&s, &rooms, 0, 1_000);
        assert_eq!(sorted.moves().len(), 3);
        assert_eq!(sorted.remaining(), 0);
        assert_eq!(triples(&sorted), vec![(12, 2, 1), (14, 4, 2), (11, 1, 4)]);
    }

    #[test]
    fn occupancy_breaks_a_state_tie_descending() {
        let rooms = vec![
            room(11, 1, 1, 100, flags(false, false, false)),
            room(12, 2, 5, 100, flags(false, false, false)),
            room(13, 3, 3, 100, flags(false, false, false)),
        ];
        let s = settings(&[(KEY_MODE, "live")]);
        let sorted = plan(&s, &rooms, 0, 1_000);
        assert_eq!(triples(&sorted), vec![(12, 2, 1), (13, 3, 2), (11, 1, 3)]);
    }

    #[test]
    fn created_at_breaks_an_occupancy_tie_ascending() {
        let rooms = vec![
            room(11, 1, 2, 300, flags(false, false, false)),
            room(12, 2, 2, 100, flags(false, false, false)),
            room(13, 3, 2, 200, flags(false, false, false)),
        ];
        let s = settings(&[(KEY_MODE, "live")]);
        let sorted = plan(&s, &rooms, 0, 1_000);
        assert_eq!(triples(&sorted), vec![(12, 2, 1), (13, 3, 2), (11, 1, 3)]);
    }

    #[test]
    fn channel_id_breaks_a_created_at_tie() {
        let rooms = vec![
            room(13, 1, 2, 100, flags(false, false, false)),
            room(11, 2, 2, 100, flags(false, false, false)),
            room(12, 3, 2, 100, flags(false, false, false)),
        ];
        let s = settings(&[(KEY_MODE, "live")]);
        let sorted = plan(&s, &rooms, 0, 1_000);
        assert_eq!(triples(&sorted), vec![(11, 2, 1), (12, 3, 2), (13, 1, 3)]);
    }

    #[test]
    fn two_states_use_the_highest_priority_one() {
        let rooms = vec![
            room(13, 1, 1, 100, flags(false, false, true)),
            room(11, 2, 1, 100, flags(true, false, false)),
            room(12, 3, 1, 100, flags(true, true, false)),
        ];
        let s = settings(&[(KEY_MODE, "live")]);
        let sorted = plan(&s, &rooms, 0, 1_000);
        assert_eq!(triples(&sorted), vec![(11, 2, 1), (12, 3, 2), (13, 1, 3)]);

        // With ask_to_join first in the order, the same room is an ask_to_join room.
        let reordered = settings(&[
            (KEY_MODE, "live"),
            (KEY_ORDER, "ask_to_join,looking,open,do_not_disturb"),
        ]);
        let sorted = plan(&reordered, &rooms, 0, 1_000);
        assert_eq!(triples(&sorted), vec![(12, 3, 1), (13, 1, 3)]);
    }

    /// Two managed rooms that claim the same slot are contradictory facts: neither
    /// of them is moved, because the sorter cannot say which one holds the slot.
    #[test]
    fn two_managed_rooms_on_one_slot_are_left_where_they_are() {
        // Rooms 11 and 12 both claim slot 1, so neither of them may be moved.
        // Room 14 is looking and must come before the open room 13.
        let rooms = vec![
            room(11, 1, 1, 100, flags(true, false, false)),
            room(12, 1, 1, 100, flags(false, true, false)),
            room(13, 2, 1, 100, flags(false, false, false)),
            room(14, 3, 1, 100, flags(true, false, false)),
        ];
        let s = settings(&[(KEY_MODE, "live")]);
        let sorted = plan(&s, &rooms, 0, 1_000);
        // The two rooms on the free slots 2 and 3 swap, and nothing else moves.
        assert_eq!(triples(&sorted), vec![(14, 3, 2), (13, 2, 3)]);
        assert!(!sorted.moves().iter().any(|m| m.channel_id == 11));
        assert!(!sorted.moves().iter().any(|m| m.channel_id == 12));
        assert!(!sorted.moves().iter().any(|m| m.to_position == 1));
    }

    #[test]
    fn conflicting_flags_leave_the_room_where_it_is() {
        let rooms = vec![
            room(11, 1, 1, 100, flags(false, false, true)),
            room(12, 2, 1, 100, flags(true, false, true)),
            room(13, 3, 1, 100, flags(false, false, false)),
        ];
        let s = settings(&[(KEY_MODE, "live")]);
        let sorted = plan(&s, &rooms, 0, 1_000);
        assert_eq!(triples(&sorted), vec![(13, 3, 1), (11, 1, 3)]);
        assert!(!sorted.moves().iter().any(|m| m.channel_id == 12));
    }

    #[test]
    fn an_unknown_state_leaves_the_room_where_it_is() {
        let rooms = vec![
            room(13, 1, 1, 100, flags(false, false, false)),
            room(12, 2, 1, 100, flags(false, true, false)),
            room(11, 3, 1, 100, flags(true, false, false)),
        ];
        let s = settings(&[(KEY_MODE, "live"), (KEY_ORDER, "looking,open")]);
        let sorted = plan(&s, &rooms, 0, 1_000);
        assert_eq!(triples(&sorted), vec![(11, 3, 1), (13, 1, 3)]);
        assert!(!sorted.moves().iter().any(|m| m.channel_id == 12));
    }

    #[test]
    fn an_unmanaged_channel_is_never_moved() {
        let rooms = vec![
            room(12, 1, 1, 100, flags(false, false, false)),
            unmanaged(20, 2),
            room(11, 3, 1, 100, flags(true, false, false)),
        ];
        let s = settings(&[(KEY_MODE, "live")]);
        let sorted = plan(&s, &rooms, 0, 1_000);
        assert_eq!(triples(&sorted), vec![(11, 3, 1), (12, 1, 3)]);
        assert!(!sorted.moves().iter().any(|m| m.channel_id == 20));
        assert!(!sorted.moves().iter().any(|m| m.to_position == 2));
    }

    #[test]
    fn the_hub_keeps_its_slot() {
        let rooms = vec![
            room(11, 1, 1, 100, flags(true, false, false)),
            room(12, 2, 1, 100, flags(false, false, false)),
            room(13, 3, 1, 100, flags(false, false, true)),
        ];
        let s = settings(&[(KEY_MODE, "live")]);
        let sorted = plan(&s, &rooms, 0, 1_000);
        assert!(!sorted.moves().iter().any(|m| m.to_position == 0));

        // A managed room that claims the hub's slot is left where it is.
        let contested = vec![
            room(11, 0, 1, 100, flags(true, false, false)),
            room(13, 1, 1, 100, flags(false, false, true)),
            room(12, 2, 1, 100, flags(false, false, false)),
        ];
        let sorted = plan(&s, &contested, 0, 1_000);
        assert_eq!(triples(&sorted), vec![(12, 2, 1), (13, 1, 2)]);
        assert!(!sorted.moves().iter().any(|m| m.channel_id == 11));
        assert!(!sorted.moves().iter().any(|m| m.to_position == 0));
    }

    #[test]
    fn moves_never_exceed_the_cap_and_report_the_remaining() {
        let rooms = vec![
            room(11, 1, 0, 500, flags(false, false, false)),
            room(12, 2, 0, 400, flags(false, false, false)),
            room(13, 3, 0, 300, flags(false, false, false)),
            room(14, 4, 0, 200, flags(false, false, false)),
            room(15, 5, 0, 100, flags(false, false, false)),
        ];
        let full = vec![(15, 5, 1), (14, 4, 2), (12, 2, 4), (11, 1, 5)];
        for (cap, expected_moves, expected_remaining) in [
            (1, vec![(15, 5, 1)], 3),
            (2, vec![(15, 5, 1), (14, 4, 2)], 2),
            (4, full.clone(), 0),
            (5, full.clone(), 0),
            (20, full.clone(), 0),
        ] {
            let s = settings(&[
                (KEY_MODE, "live"),
                (KEY_MAX_MOVES_PER_RUN, &cap.to_string()),
            ]);
            let sorted = plan(&s, &rooms, 0, 1_000);
            assert_eq!(triples(&sorted), expected_moves, "cap {cap}");
            assert_eq!(sorted.remaining(), expected_remaining, "cap {cap}");
            assert!(sorted.moves().len() <= cap as usize, "cap {cap}");
        }
    }

    #[test]
    fn a_plan_is_deterministic() {
        let rooms = vec![
            room(11, 1, 2, 100, flags(true, false, false)),
            room(12, 2, 1, 200, flags(false, false, false)),
            room(13, 3, 3, 300, flags(false, false, true)),
        ];
        let s = settings(&[(KEY_MODE, "live")]);
        let first = plan(&s, &rooms, 0, 1_000);
        let second = plan(&s, &rooms, 0, 1_000);
        assert_eq!(triples(&first), triples(&second));
        assert_eq!(first.remaining(), second.remaining());
        assert_eq!(first.shadow(), second.shadow());
        assert_eq!(first.planned_at(), second.planned_at());
    }

    #[test]
    fn extreme_values_do_not_panic() {
        let s = settings(&[(KEY_MODE, "live")]);
        let rooms = vec![
            RoomFacts {
                channel_id: u64::MAX,
                flags: flags(true, true, false),
                created_at: i64::MIN,
                position: u32::MAX,
                occupancy: u32::MAX,
                is_managed: true,
            },
            RoomFacts {
                channel_id: 0,
                flags: flags(false, false, false),
                created_at: i64::MAX,
                position: 0,
                occupancy: 0,
                is_managed: true,
            },
        ];
        for now in [i64::MIN, -1, 0, i64::MAX] {
            let sorted = plan(&s, &rooms, u32::MAX, now);
            let _ = format!("{sorted:?}");
        }
        let sorted = plan(&s, &rooms, u32::MAX, i64::MAX);
        assert!(sorted.moves().len() <= s.max_moves_per_run() as usize);
    }

    #[test]
    fn the_debug_output_leaks_no_id_and_no_text() {
        let id = 987_654_321_012_345_678u64;
        let rooms = vec![
            room(id, 1, 1, 1_700_000_000, flags(true, false, false)),
            room(id + 1, 2, 1, 1_700_000_000, flags(false, false, false)),
        ];
        let s = settings(&[(KEY_MODE, "live")]);
        let sorted = plan(&s, &rooms, 0, 1_700_000_000);
        let err =
            SortSettings::from_lookup(lookup(&[(KEY_ORDER, "SecretSentinelText")])).unwrap_err();
        let mut all = format!("{sorted:?}");
        all += &format!("{:?}", rooms[0]);
        all += &format!("{:?}", rooms[1]);
        for move_ in sorted.moves() {
            all += &format!("{move_:?}");
        }
        all += &format!("{s:?}");
        all += &format!("{:?} {}", err, err);
        assert!(!all.contains(&id.to_string()), "{all}");
        assert!(!all.contains(&(id + 1).to_string()), "{all}");
        assert!(!all.contains("SecretSentinelText"), "{all}");
    }

    // ---------------------------------------------------------------------
    // The model of the plan, written from the rules and not from the code.
    // ---------------------------------------------------------------------

    fn model_state(flags: StateFlags, order: &[SortState]) -> Option<SortState> {
        if flags.looking_for_more && flags.do_not_disturb {
            return None;
        }
        let mut candidates: Vec<SortState> = Vec::new();
        if flags.looking_for_more {
            candidates.push(SortState::Looking);
        }
        if flags.ask_to_join {
            candidates.push(SortState::AskToJoin);
        }
        if flags.do_not_disturb {
            candidates.push(SortState::DoNotDisturb);
        }
        if candidates.is_empty() {
            candidates.push(SortState::Open);
        }
        let mut best: Option<(usize, SortState)> = None;
        for candidate in candidates {
            if let Some(index) = order.iter().position(|code| *code == candidate) {
                if best.is_none_or(|(seen, _)| index < seen) {
                    best = Some((index, candidate));
                }
            }
        }
        best.map(|(_, state)| state)
    }

    fn model_moves(
        order: &[SortState],
        rooms: &[RoomFacts],
        hub_position: u32,
    ) -> Vec<(u64, u32, u32)> {
        let managed: Vec<&RoomFacts> = rooms.iter().filter(|room| room.is_managed).collect();
        let mut duplicated: Vec<u32> = Vec::new();
        for room in &managed {
            let same = managed
                .iter()
                .filter(|other| other.position == room.position)
                .count();
            if same > 1 && !duplicated.contains(&room.position) {
                duplicated.push(room.position);
            }
        }
        let mut sortable: Vec<&RoomFacts> = Vec::new();
        for room in &managed {
            if room.position == hub_position
                || duplicated.contains(&room.position)
                || model_state(room.flags, order).is_none()
            {
                continue;
            }
            sortable.push(room);
        }
        let mut current: Vec<&RoomFacts> = sortable.clone();
        current.sort_by_key(|room| (room.position, room.channel_id));
        let mut targets: Vec<&RoomFacts> = sortable.clone();
        targets.sort_by_key(|room| {
            let state = model_state(room.flags, order).unwrap_or(SortState::Open);
            let priority = order
                .iter()
                .position(|code| *code == state)
                .unwrap_or(usize::MAX);
            (
                priority,
                Reverse(room.occupancy),
                room.created_at,
                room.channel_id,
            )
        });
        let mut moves: Vec<(u64, u32, u32)> = Vec::new();
        for (index, room) in targets.iter().enumerate() {
            let now = current
                .iter()
                .position(|other| other.position == room.position)
                .unwrap_or(index);
            if now != index {
                moves.push((room.channel_id, room.position, current[index].position));
            }
        }
        moves
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    #[test]
    fn a_seeded_sweep_matches_the_model() {
        let orders: [Vec<SortState>; 3] = [
            vec![
                SortState::Looking,
                SortState::AskToJoin,
                SortState::Open,
                SortState::DoNotDisturb,
            ],
            vec![SortState::Open, SortState::Looking],
            vec![SortState::DoNotDisturb, SortState::AskToJoin],
        ];
        let mut rng = Rng(0x5EED_1234_ABCD_0003);
        for _ in 0..2_000 {
            let order = &orders[rng.below(orders.len() as u64) as usize];
            let cap = 1 + rng.below(20) as u32;
            let hub_position = rng.below(10) as u32;
            let count = rng.below(9) as usize;
            let mut rooms: Vec<RoomFacts> = Vec::new();
            let mut position = 0u32;
            for index in 0..count {
                let flags = flags(rng.below(3) == 0, rng.below(4) == 0, rng.below(5) == 0);
                let room = RoomFacts {
                    channel_id: 1_000_000_000_000_000_000 + index as u64,
                    flags,
                    created_at: match rng.below(8) {
                        0 => i64::MIN,
                        1 => i64::MAX,
                        _ => rng.below(1_000) as i64,
                    },
                    position,
                    occupancy: rng.below(5) as u32,
                    is_managed: rng.below(8) != 0,
                };
                position += 1 + rng.below(2) as u32;
                rooms.push(room);
            }
            let s = SortSettings {
                mode: Mode::Live,
                order: order.clone(),
                max_moves_per_run: cap,
            };
            let sorted = plan(&s, &rooms, hub_position, 1_000);
            let expected = model_moves(order, &rooms, hub_position);
            let kept = expected.len().min(cap as usize);
            assert_eq!(triples(&sorted), expected[..kept].to_vec());
            assert_eq!(sorted.remaining(), expected.len() - kept);
            assert!(sorted.moves().len() <= cap as usize);
            for move_ in sorted.moves() {
                assert!(rooms
                    .iter()
                    .any(|room| room.channel_id == move_.channel_id && room.is_managed));
                assert_ne!(move_.from_position, move_.to_position);
                assert_ne!(move_.to_position, hub_position);
            }
        }
    }
}
