//! Who may take which moderation action against whom (pure policy, MO1).
//!
//! No serenity types, no I/O, no clock and no randomness: the caller passes every fact in
//! and gets back `Ok(())` or one stable [`Refusal`] code. A refusal never carries a name,
//! an id or the reason text.

/// The longest timeout Discord accepts, in seconds (28 days).
pub const MAX_TIMEOUT_SECS: u64 = 2_419_200;
/// The longest reason, in characters, counted after trimming.
pub const MAX_REASON_CHARS: usize = 512;

/// A moderation action. Codes are stable lower-case words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    Warn,
    Timeout,
    Kick,
    Ban,
    Unban,
    Note,
}

impl Action {
    /// Every action, in declaration order.
    pub const ALL: [Action; 6] = [
        Action::Warn,
        Action::Timeout,
        Action::Kick,
        Action::Ban,
        Action::Unban,
        Action::Note,
    ];

    /// The stable lower-case code stored in the case record.
    pub fn code(&self) -> &'static str {
        match self {
            Action::Warn => "warn",
            Action::Timeout => "timeout",
            Action::Kick => "kick",
            Action::Ban => "ban",
            Action::Unban => "unban",
            Action::Note => "note",
        }
    }

    /// Exact lower-case code only: no trimming, no case folding.
    pub fn parse(text: &str) -> Option<Action> {
        Action::ALL.into_iter().find(|a| a.code() == text)
    }
}

/// One member as the policy sees it. Built by the caller from Discord facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Member {
    pub id: u64,
    /// True when the caller says this member owns the guild (cross-checked with the id).
    pub is_owner: bool,
    pub is_staff: bool,
    /// Position of the member's highest role (higher = more senior).
    pub top_role_position: i64,
}

/// Everything [`check`] needs.
#[derive(Debug, Clone, Copy)]
pub struct CheckRequest<'a> {
    pub action: Action,
    pub actor: Member,
    pub target: Member,
    pub bot: Member,
    pub guild_owner_id: u64,
    pub duration_secs: Option<u64>,
    pub reason: &'a str,
}

/// Why an action is refused. Stable codes only; no data from the request is carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Refusal {
    ActorNotStaff,
    TargetIsSelf,
    TargetIsGuildOwner,
    TargetIsBotAccount,
    TargetOutranksActor,
    TargetOutranksBot,
    DurationRequired,
    DurationNotAllowed,
    TimeoutTooLong,
    ReasonTooLong,
    ReasonInvalid,
    InvalidId,
}

impl Refusal {
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::ActorNotStaff => "actor_not_staff",
            Refusal::TargetIsSelf => "target_is_self",
            Refusal::TargetIsGuildOwner => "target_is_guild_owner",
            Refusal::TargetIsBotAccount => "target_is_bot_account",
            Refusal::TargetOutranksActor => "target_outranks_actor",
            Refusal::TargetOutranksBot => "target_outranks_bot",
            Refusal::DurationRequired => "duration_required",
            Refusal::DurationNotAllowed => "duration_not_allowed",
            Refusal::TimeoutTooLong => "timeout_too_long",
            Refusal::ReasonTooLong => "reason_too_long",
            Refusal::ReasonInvalid => "reason_invalid",
            Refusal::InvalidId => "invalid_id",
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for Refusal {}

/// Characters that draw nothing or reorder what is drawn: format (Cf) characters and the
/// default-ignorable ones (soft hyphen, Arabic letter mark, zero-width and joiner characters,
/// text-direction marks/overrides/isolates, invisible operators, fillers, variation
/// selectors, annotation marks, tag characters). A logged reason must show everything it
/// says, so the whole class is refused, joiners and variation selectors included.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00ad}'
            | '\u{034f}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061c}'
            | '\u{06dd}'
            | '\u{070f}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08e2}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fffb}'
            | '\u{110bd}'
            | '\u{110cd}'
            | '\u{13430}'..='\u{1343f}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
    )
}

/// Characters a reason may not contain: control characters other than newline, the
/// invisible class above, and the line/paragraph separators.
fn is_hostile(c: char) -> bool {
    (c.is_control() && c != '\n') || is_invisible(c) || matches!(c, '\u{2028}' | '\u{2029}')
}

/// A character a reader can see. Whitespace and the blank-looking braille pattern (a symbol,
/// not whitespace) do not count. Hostile characters are refused before this is asked.
fn is_visible(c: char) -> bool {
    !c.is_whitespace() && c != '\u{2800}'
}

/// Decide whether the request is allowed. The first failing rule wins, in this order:
/// ids, actor, self, bot account, guild owner, hierarchy, duration, reason. The 512-character
/// limit applies to the trimmed reason; the caller should store or send the trimmed text.
pub fn check(req: &CheckRequest<'_>) -> Result<(), Refusal> {
    let CheckRequest {
        action,
        actor,
        target,
        bot,
        guild_owner_id,
        duration_secs,
        reason,
    } = *req;
    if [actor.id, target.id, bot.id, guild_owner_id].contains(&0) {
        return Err(Refusal::InvalidId);
    }
    // Owner privileges need the flag AND the id to agree; protection of the owner needs
    // only one of them. Both choices fail closed when the caller's facts disagree.
    let owner_actor = actor.is_owner && actor.id == guild_owner_id;
    if actor.id == bot.id || !(actor.is_staff || owner_actor) {
        return Err(Refusal::ActorNotStaff);
    }
    if target.id == actor.id {
        return Err(Refusal::TargetIsSelf);
    }
    if target.id == bot.id {
        return Err(Refusal::TargetIsBotAccount);
    }
    if action != Action::Unban && (target.id == guild_owner_id || target.is_owner) {
        return Err(Refusal::TargetIsGuildOwner);
    }
    if matches!(action, Action::Timeout | Action::Kick | Action::Ban) {
        if !owner_actor && target.top_role_position >= actor.top_role_position {
            return Err(Refusal::TargetOutranksActor);
        }
        if target.top_role_position >= bot.top_role_position {
            return Err(Refusal::TargetOutranksBot);
        }
    }
    match (action, duration_secs) {
        (Action::Timeout, None | Some(0)) => return Err(Refusal::DurationRequired),
        (Action::Timeout, Some(d)) if d > MAX_TIMEOUT_SECS => return Err(Refusal::TimeoutTooLong),
        (Action::Timeout, Some(_)) | (_, None) => {}
        (_, Some(_)) => return Err(Refusal::DurationNotAllowed),
    }
    if reason.chars().any(is_hostile) {
        return Err(Refusal::ReasonInvalid);
    }
    let trimmed = reason.trim();
    if trimmed.chars().count() > MAX_REASON_CHARS {
        return Err(Refusal::ReasonTooLong);
    }
    if !trimmed.chars().any(is_visible) && matches!(action, Action::Kick | Action::Ban) {
        return Err(Refusal::ReasonInvalid);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Clearly synthetic ids.
    const OWNER: u64 = 900_001;
    const ACTOR: u64 = 900_002;
    const TARGET: u64 = 900_003;
    const BOT: u64 = 900_004;

    fn member(id: u64, pos: i64) -> Member {
        Member {
            id,
            is_owner: id == OWNER,
            is_staff: false,
            top_role_position: pos,
        }
    }

    fn staff(id: u64, pos: i64) -> Member {
        Member {
            is_staff: true,
            ..member(id, pos)
        }
    }

    /// A request that is allowed for `action`: staff actor 10 > target 5, bot 20.
    fn ok_req(action: Action) -> CheckRequest<'static> {
        CheckRequest {
            action,
            actor: staff(ACTOR, 10),
            target: member(TARGET, 5),
            bot: member(BOT, 20),
            guild_owner_id: OWNER,
            duration_secs: if action == Action::Timeout {
                Some(3600)
            } else {
                None
            },
            reason: "spamming links",
        }
    }

    fn with(action: Action, f: impl FnOnce(&mut CheckRequest<'static>)) -> Result<(), Refusal> {
        let mut r = ok_req(action);
        f(&mut r);
        check(&r)
    }

    const HIERARCHY: [Action; 3] = [Action::Timeout, Action::Kick, Action::Ban];

    // ---- codes ----

    #[test]
    fn action_codes_are_stable_lower_case_words() {
        let codes: Vec<&str> = Action::ALL.iter().map(Action::code).collect();
        assert_eq!(codes, ["warn", "timeout", "kick", "ban", "unban", "note"]);
    }

    #[test]
    fn parse_round_trips_every_action() {
        for a in Action::ALL {
            assert_eq!(Action::parse(a.code()), Some(a));
        }
    }

    #[test]
    fn parse_is_exact_lower_case_only() {
        for bad in [
            "",
            "Warn",
            "BAN",
            "ban ",
            " ban",
            "bans",
            "tim\u{0065}out\n",
            "kick\0",
            "ｗａｒｎ",
            "n0te",
        ] {
            assert_eq!(Action::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn refusal_codes_are_stable_and_distinct() {
        let all = [
            (Refusal::ActorNotStaff, "actor_not_staff"),
            (Refusal::TargetIsSelf, "target_is_self"),
            (Refusal::TargetIsGuildOwner, "target_is_guild_owner"),
            (Refusal::TargetIsBotAccount, "target_is_bot_account"),
            (Refusal::TargetOutranksActor, "target_outranks_actor"),
            (Refusal::TargetOutranksBot, "target_outranks_bot"),
            (Refusal::DurationRequired, "duration_required"),
            (Refusal::DurationNotAllowed, "duration_not_allowed"),
            (Refusal::TimeoutTooLong, "timeout_too_long"),
            (Refusal::ReasonTooLong, "reason_too_long"),
            (Refusal::ReasonInvalid, "reason_invalid"),
            (Refusal::InvalidId, "invalid_id"),
        ];
        for (r, code) in all {
            assert_eq!(r.code(), code);
            assert_eq!(r.to_string(), code);
        }
        let mut codes: Vec<&str> = all.iter().map(|(_, c)| *c).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), 12);
    }

    // ---- allowed path ----

    #[test]
    fn every_action_is_allowed_on_the_plain_path() {
        for a in Action::ALL {
            assert_eq!(check(&ok_req(a)), Ok(()), "{a:?}");
        }
    }

    #[test]
    fn warn_and_note_are_allowed_against_a_higher_ranked_target() {
        for a in [Action::Warn, Action::Note] {
            assert_eq!(
                with(a, |r| r.target.top_role_position = 50),
                Ok(()),
                "{a:?}"
            );
        }
    }

    #[test]
    fn unban_skips_the_hierarchy_and_owner_checks() {
        assert_eq!(
            with(Action::Unban, |r| r.target.top_role_position = 50),
            Ok(())
        );
        assert_eq!(
            with(Action::Unban, |r| r.target = member(OWNER, 99)),
            Ok(())
        );
    }

    // ---- actor ----

    #[test]
    fn a_non_staff_actor_is_refused_for_every_action() {
        for a in Action::ALL {
            assert_eq!(
                with(a, |r| r.actor.is_staff = false),
                Err(Refusal::ActorNotStaff),
                "{a:?}"
            );
        }
    }

    #[test]
    fn the_guild_owner_may_act_without_the_staff_flag() {
        for a in Action::ALL {
            let res = with(a, |r| r.actor = member(OWNER, 1));
            assert_eq!(res, Ok(()), "{a:?}");
        }
    }

    #[test]
    fn an_owner_claim_that_disagrees_with_the_owner_id_grants_nothing() {
        // Flag says owner but the id is not the guild owner's: not staff, not owner.
        let liar = Member {
            id: ACTOR,
            is_owner: true,
            is_staff: false,
            top_role_position: 99,
        };
        assert_eq!(
            with(Action::Ban, |r| r.actor = liar),
            Err(Refusal::ActorNotStaff)
        );
        // Id is the owner's but the flag is false: also not enough on its own.
        let half = Member {
            id: OWNER,
            is_owner: false,
            is_staff: false,
            top_role_position: 99,
        };
        assert_eq!(
            with(Action::Warn, |r| r.actor = half),
            Err(Refusal::ActorNotStaff)
        );
    }

    #[test]
    fn an_inconsistent_owner_claim_does_not_bypass_the_hierarchy() {
        // Staff actor claims is_owner but is not the guild owner: hierarchy still applies.
        let mut actor = staff(ACTOR, 10);
        actor.is_owner = true;
        let res = with(Action::Ban, |r| {
            r.actor = actor;
            r.target.top_role_position = 15;
        });
        assert_eq!(res, Err(Refusal::TargetOutranksActor));
    }

    #[test]
    fn the_bot_account_is_never_an_actor() {
        for a in Action::ALL {
            let res = with(a, |r| {
                r.actor = Member {
                    is_staff: true,
                    ..r.bot
                };
                r.target = member(TARGET, 1);
            });
            assert_eq!(res, Err(Refusal::ActorNotStaff), "{a:?}");
        }
    }

    // ---- target ----

    #[test]
    fn acting_on_yourself_is_refused() {
        for a in [
            Action::Warn,
            Action::Timeout,
            Action::Kick,
            Action::Ban,
            Action::Unban,
            Action::Note,
        ] {
            let res = with(a, |r| {
                r.target = Member {
                    is_staff: true,
                    ..r.actor
                }
            });
            assert_eq!(res, Err(Refusal::TargetIsSelf), "{a:?}");
        }
    }

    #[test]
    fn the_guild_owner_acting_on_themselves_is_refused_as_self() {
        let res = with(Action::Warn, |r| {
            r.actor = member(OWNER, 1);
            r.target = member(OWNER, 1);
        });
        assert_eq!(res, Err(Refusal::TargetIsSelf));
    }

    #[test]
    fn the_guild_owner_is_never_a_target() {
        for a in [
            Action::Warn,
            Action::Timeout,
            Action::Kick,
            Action::Ban,
            Action::Note,
        ] {
            assert_eq!(
                with(a, |r| r.target = member(OWNER, 1)),
                Err(Refusal::TargetIsGuildOwner),
                "{a:?}"
            );
        }
    }

    #[test]
    fn a_target_flagged_as_owner_is_protected_even_with_another_id() {
        let flagged = Member {
            id: TARGET,
            is_owner: true,
            is_staff: false,
            top_role_position: 1,
        };
        assert_eq!(
            with(Action::Kick, |r| r.target = flagged),
            Err(Refusal::TargetIsGuildOwner)
        );
    }

    #[test]
    fn the_bot_account_is_never_a_target() {
        for a in Action::ALL {
            assert_eq!(
                with(a, |r| r.target = member(BOT, 1)),
                Err(Refusal::TargetIsBotAccount),
                "{a:?}"
            );
        }
    }

    // ---- hierarchy ----

    #[test]
    fn a_higher_ranked_target_is_refused() {
        for a in HIERARCHY {
            let res = with(a, |r| r.target.top_role_position = 11);
            assert_eq!(res, Err(Refusal::TargetOutranksActor), "{a:?}");
        }
    }

    #[test]
    fn an_equal_ranked_target_is_refused() {
        for a in HIERARCHY {
            let res = with(a, |r| r.target.top_role_position = 10);
            assert_eq!(res, Err(Refusal::TargetOutranksActor), "{a:?}");
        }
    }

    #[test]
    fn a_target_one_below_the_actor_is_allowed() {
        for a in HIERARCHY {
            assert_eq!(with(a, |r| r.target.top_role_position = 9), Ok(()), "{a:?}");
        }
    }

    #[test]
    fn negative_positions_compare_as_numbers() {
        for a in HIERARCHY {
            let ok = with(a, |r| {
                r.actor.top_role_position = -1;
                r.target.top_role_position = -2;
                r.bot.top_role_position = 0;
            });
            assert_eq!(ok, Ok(()), "{a:?}");
            let bad = with(a, |r| {
                r.actor.top_role_position = -2;
                r.target.top_role_position = -1;
            });
            assert_eq!(bad, Err(Refusal::TargetOutranksActor), "{a:?}");
        }
    }

    #[test]
    fn the_guild_owner_may_act_on_a_higher_ranked_target() {
        for a in HIERARCHY {
            let res = with(a, |r| {
                r.actor = member(OWNER, 0);
                r.target.top_role_position = 15;
            });
            assert_eq!(res, Ok(()), "{a:?}");
        }
    }

    #[test]
    fn a_target_at_or_above_the_bot_is_refused() {
        for a in HIERARCHY {
            for pos in [20, 21] {
                let res = with(a, |r| {
                    r.actor = member(OWNER, 0);
                    r.target.top_role_position = pos;
                });
                assert_eq!(res, Err(Refusal::TargetOutranksBot), "{a:?} {pos}");
            }
            let res = with(a, |r| {
                r.actor = member(OWNER, 0);
                r.target.top_role_position = 19;
            });
            assert_eq!(res, Ok(()), "{a:?}");
        }
    }

    #[test]
    fn a_target_above_the_bot_but_below_a_senior_actor_is_refused_for_the_bot() {
        let res = with(Action::Timeout, |r| {
            r.actor.top_role_position = 30;
            r.target.top_role_position = 25;
        });
        assert_eq!(res, Err(Refusal::TargetOutranksBot));
    }

    #[test]
    fn the_actor_hierarchy_is_reported_before_the_bot_hierarchy() {
        let res = with(Action::Ban, |r| r.target.top_role_position = 40);
        assert_eq!(res, Err(Refusal::TargetOutranksActor));
    }

    #[test]
    fn warn_note_and_unban_ignore_the_bot_hierarchy() {
        for a in [Action::Warn, Action::Note, Action::Unban] {
            assert_eq!(
                with(a, |r| r.target.top_role_position = 99),
                Ok(()),
                "{a:?}"
            );
        }
    }

    // ---- duration ----

    #[test]
    fn a_timeout_without_a_duration_is_refused() {
        assert_eq!(
            with(Action::Timeout, |r| r.duration_secs = None),
            Err(Refusal::DurationRequired)
        );
    }

    #[test]
    fn a_zero_second_timeout_is_refused_as_no_duration() {
        assert_eq!(
            with(Action::Timeout, |r| r.duration_secs = Some(0)),
            Err(Refusal::DurationRequired)
        );
    }

    #[test]
    fn timeout_duration_boundaries() {
        let dur = |d: u64| with(Action::Timeout, |r| r.duration_secs = Some(d));
        assert_eq!(dur(1), Ok(()));
        assert_eq!(dur(60), Ok(()));
        assert_eq!(dur(28 * 24 * 3600), Ok(()));
        assert_eq!(dur(2_419_200), Ok(()));
        assert_eq!(dur(2_419_201), Err(Refusal::TimeoutTooLong));
        assert_eq!(dur(28 * 24 * 3600 + 1), Err(Refusal::TimeoutTooLong));
        assert_eq!(dur(u64::from(u32::MAX)), Err(Refusal::TimeoutTooLong));
        assert_eq!(dur(u64::MAX), Err(Refusal::TimeoutTooLong));
    }

    #[test]
    fn no_other_action_takes_a_duration() {
        for a in [
            Action::Warn,
            Action::Kick,
            Action::Ban,
            Action::Unban,
            Action::Note,
        ] {
            for d in [0, 1, 3600, u64::MAX] {
                let res = with(a, |r| r.duration_secs = Some(d));
                assert_eq!(res, Err(Refusal::DurationNotAllowed), "{a:?} {d}");
            }
        }
    }

    #[test]
    fn a_ban_with_a_duration_is_duration_not_allowed() {
        assert_eq!(
            with(Action::Ban, |r| r.duration_secs = Some(86_400)),
            Err(Refusal::DurationNotAllowed)
        );
    }

    // ---- reason ----

    #[test]
    fn reason_length_boundary_counts_characters_not_bytes() {
        let ascii_ok = "a".repeat(512);
        let ascii_long = "a".repeat(513);
        let accent_ok = "é".repeat(512); // 1024 bytes
        let accent_long = "é".repeat(513);
        let emoji_ok = "🙂".repeat(512); // 2048 bytes
        let emoji_long = "🙂".repeat(513);
        for a in Action::ALL {
            let run = |text: &str| {
                let mut r = ok_req(a);
                r.reason = text;
                check(&r)
            };
            assert_eq!(run(&ascii_ok), Ok(()), "{a:?}");
            assert_eq!(run(&accent_ok), Ok(()), "{a:?}");
            assert_eq!(run(&emoji_ok), Ok(()), "{a:?}");
            assert_eq!(run(&ascii_long), Err(Refusal::ReasonTooLong), "{a:?}");
            assert_eq!(run(&accent_long), Err(Refusal::ReasonTooLong), "{a:?}");
            assert_eq!(run(&emoji_long), Err(Refusal::ReasonTooLong), "{a:?}");
        }
    }

    #[test]
    fn the_reason_limit_is_applied_after_trimming() {
        let padded_ok = format!("  {}  ", "é".repeat(512));
        let padded_long = format!("  {}  ", "é".repeat(513));
        let mut r = ok_req(Action::Warn);
        r.reason = &padded_ok;
        assert_eq!(check(&r), Ok(()));
        r.reason = &padded_long;
        assert_eq!(check(&r), Err(Refusal::ReasonTooLong));
    }

    #[test]
    fn an_empty_reason_is_allowed_for_warn_timeout_unban_and_note() {
        for a in [Action::Warn, Action::Timeout, Action::Unban, Action::Note] {
            for text in ["", "   ", "\n", " \n "] {
                let mut r = ok_req(a);
                r.reason = text;
                assert_eq!(check(&r), Ok(()), "{a:?} {text:?}");
            }
        }
    }

    #[test]
    fn kick_and_ban_need_a_non_empty_reason() {
        for a in [Action::Kick, Action::Ban] {
            for text in ["", "   ", "\n", " \n\u{00a0}"] {
                let mut r = ok_req(a);
                r.reason = text;
                assert_eq!(check(&r), Err(Refusal::ReasonInvalid), "{a:?} {text:?}");
            }
            let mut r = ok_req(a);
            r.reason = "x";
            assert_eq!(check(&r), Ok(()), "{a:?}");
        }
    }

    #[test]
    fn control_characters_other_than_newline_are_invalid() {
        for bad in [
            "a\0b",
            "a\tb",
            "a\rb",
            "a\r\nb",
            "a\u{1b}[31mb",
            "a\u{7f}b",
            "a\u{85}b",
            "a\u{9f}b",
            "\u{8}",
        ] {
            let mut r = ok_req(Action::Warn);
            r.reason = bad;
            assert_eq!(check(&r), Err(Refusal::ReasonInvalid), "{bad:?}");
        }
    }

    #[test]
    fn a_control_character_at_the_edge_is_not_trimmed_away() {
        for bad in ["spam\t", "\u{1}spam", "spam\r"] {
            let mut r = ok_req(Action::Note);
            r.reason = bad;
            assert_eq!(check(&r), Err(Refusal::ReasonInvalid), "{bad:?}");
        }
    }

    #[test]
    fn newlines_inside_a_reason_are_allowed() {
        let mut r = ok_req(Action::Ban);
        r.reason = "line one\nline two\n\nline four";
        assert_eq!(check(&r), Ok(()));
    }

    #[test]
    fn text_direction_overrides_and_line_separators_are_invalid() {
        for bad in [
            "a\u{202e}b",
            "a\u{202a}b",
            "a\u{2066}b",
            "a\u{2069}b",
            "a\u{200e}b",
            "a\u{200f}b",
            "a\u{2028}b",
            "a\u{2029}b",
        ] {
            let mut r = ok_req(Action::Warn);
            r.reason = bad;
            assert_eq!(check(&r), Err(Refusal::ReasonInvalid), "{bad:?}");
        }
    }

    // Invisible characters: one explicit list plus whole ranges, so the CLASS is covered.
    const INVISIBLE: [char; 24] = [
        '\u{00ad}',  // soft hyphen (Cf)
        '\u{034f}',  // combining grapheme joiner
        '\u{061c}',  // arabic letter mark (Bidi_Control)
        '\u{115f}',  // hangul choseong filler
        '\u{1160}',  // hangul jungseong filler
        '\u{17b4}',  // khmer inherent vowel (ignorable)
        '\u{180e}',  // mongolian vowel separator (Cf)
        '\u{200b}',  // zero width space
        '\u{200c}',  // zero width non-joiner
        '\u{200d}',  // zero width joiner
        '\u{2060}',  // word joiner
        '\u{2061}',  // function application
        '\u{2064}',  // invisible plus
        '\u{206a}',  // inhibit symmetric swapping
        '\u{206f}',  // nominal digit shapes
        '\u{3164}',  // hangul filler
        '\u{fe00}',  // variation selector 1
        '\u{fe0f}',  // variation selector 16
        '\u{feff}',  // byte order mark / zero width no-break space
        '\u{ffa0}',  // halfwidth hangul filler
        '\u{fff9}',  // interlinear annotation anchor
        '\u{fffb}',  // interlinear annotation terminator
        '\u{e0068}', // tag small h
        '\u{e0100}', // variation selector 17
    ];

    #[test]
    fn a_kick_or_ban_reason_of_only_invisible_characters_is_refused() {
        for a in [Action::Kick, Action::Ban] {
            for c in INVISIBLE {
                for text in [c.to_string(), format!(" {c}{c} "), format!("{c}\n{c}")] {
                    let mut r = ok_req(a);
                    r.reason = &text;
                    assert_eq!(
                        check(&r),
                        Err(Refusal::ReasonInvalid),
                        "{a:?} U+{:04X}",
                        c as u32
                    );
                }
            }
        }
    }

    #[test]
    fn invisible_characters_are_refused_inside_a_visible_reason_for_every_action() {
        for a in Action::ALL {
            for c in INVISIBLE {
                let text = format!("spam{c}ming");
                let mut r = ok_req(a);
                r.duration_secs = if a == Action::Timeout { Some(60) } else { None };
                r.reason = &text;
                assert_eq!(
                    check(&r),
                    Err(Refusal::ReasonInvalid),
                    "{a:?} U+{:04X}",
                    c as u32
                );
            }
        }
    }

    #[test]
    fn whole_invisible_blocks_are_refused() {
        // Tag characters (hidden ASCII), variation selectors, the format/annotation blocks.
        let ranges = [
            (0x2060u32, 0x206fu32),
            (0xfe00, 0xfe0f),
            (0xfff0, 0xfffb),
            (0xe0000, 0xe0fff),
            (0x200b, 0x200f),
            (0x202a, 0x202e),
        ];
        for (lo, hi) in ranges {
            for cp in lo..=hi {
                let c = char::from_u32(cp).unwrap();
                let text = format!("spam{c}");
                let mut r = ok_req(Action::Note);
                r.reason = &text;
                assert_eq!(check(&r), Err(Refusal::ReasonInvalid), "U+{cp:04X}");
            }
        }
    }

    #[test]
    fn hidden_text_in_tag_characters_cannot_ride_inside_a_visible_reason() {
        // "spam" followed by the tag-character spelling of "hi".
        let hidden = "spam\u{e0068}\u{e0069}";
        for a in [Action::Warn, Action::Note, Action::Kick, Action::Ban] {
            let mut r = ok_req(a);
            r.reason = hidden;
            assert_eq!(check(&r), Err(Refusal::ReasonInvalid), "{a:?}");
        }
    }

    #[test]
    fn the_arabic_letter_mark_is_a_text_direction_mark_and_refused() {
        let mut r = ok_req(Action::Ban);
        r.reason = "a\u{061c}b";
        assert_eq!(check(&r), Err(Refusal::ReasonInvalid));
        r.action = Action::Warn;
        assert_eq!(check(&r), Err(Refusal::ReasonInvalid));
    }

    #[test]
    fn blank_looking_symbols_do_not_count_as_a_kick_or_ban_reason() {
        for a in [Action::Kick, Action::Ban] {
            for text in [
                "\u{2800}",
                " \u{2800}\u{2800}\n",
                "\u{2800}\u{00a0}\u{2003}",
            ] {
                let mut r = ok_req(a);
                r.reason = text;
                assert_eq!(check(&r), Err(Refusal::ReasonInvalid), "{a:?} {text:?}");
            }
            // One visible character next to a blank is enough.
            let mut r = ok_req(a);
            r.reason = "\u{2800}x";
            assert_eq!(check(&r), Ok(()), "{a:?}");
        }
        // Other actions may still be empty, so a blank-looking reason is allowed there.
        let mut r = ok_req(Action::Note);
        r.reason = "\u{2800}";
        assert_eq!(check(&r), Ok(()));
    }

    #[test]
    fn ordinary_unicode_text_is_allowed() {
        let mut r = ok_req(Action::Kick);
        r.reason = "Спам 🙂 ünï — 日本語 ñ é ❤";
        assert_eq!(check(&r), Ok(()));
    }

    #[test]
    fn an_invalid_reason_is_reported_before_a_too_long_one() {
        let long_bad = format!("{}\0", "a".repeat(600));
        let mut r = ok_req(Action::Warn);
        r.reason = &long_bad;
        assert_eq!(check(&r), Err(Refusal::ReasonInvalid));
    }

    // ---- ids ----

    #[test]
    fn a_zero_id_anywhere_is_invalid_for_every_action() {
        for a in Action::ALL {
            assert_eq!(
                with(a, |r| r.actor.id = 0),
                Err(Refusal::InvalidId),
                "actor {a:?}"
            );
            assert_eq!(
                with(a, |r| r.target.id = 0),
                Err(Refusal::InvalidId),
                "target {a:?}"
            );
            assert_eq!(
                with(a, |r| r.bot.id = 0),
                Err(Refusal::InvalidId),
                "bot {a:?}"
            );
            assert_eq!(
                with(a, |r| r.guild_owner_id = 0),
                Err(Refusal::InvalidId),
                "owner {a:?}"
            );
        }
    }

    #[test]
    fn an_invalid_id_is_reported_before_everything_else() {
        let res = with(Action::Ban, |r| {
            r.actor.is_staff = false;
            r.target.id = 0;
            r.reason = "";
            r.duration_secs = Some(1);
        });
        assert_eq!(res, Err(Refusal::InvalidId));
    }

    #[test]
    fn a_non_staff_actor_is_reported_before_target_and_input_problems() {
        let res = with(Action::Ban, |r| {
            r.actor.is_staff = false;
            r.target = member(OWNER, 1);
            r.reason = "";
            r.duration_secs = Some(1);
        });
        assert_eq!(res, Err(Refusal::ActorNotStaff));
    }

    #[test]
    fn target_problems_are_reported_before_duration_and_reason_problems() {
        let res = with(Action::Timeout, |r| {
            r.target = member(BOT, 1);
            r.duration_secs = None;
            r.reason = "\0";
        });
        assert_eq!(res, Err(Refusal::TargetIsBotAccount));
    }

    // ---- leak and sweep ----

    #[test]
    fn a_refusal_never_carries_the_reason_or_ids() {
        let sentinel = "SENTINEL-REASON-7731\0";
        let mut r = ok_req(Action::Warn);
        r.reason = sentinel;
        let err = check(&r).unwrap_err();
        let shown = format!("{err:?} {err} {}", err.code());
        assert!(!shown.contains("SENTINEL"), "{shown}");
        for id in [OWNER, ACTOR, TARGET, BOT] {
            assert!(!shown.contains(&id.to_string()), "{shown}");
        }
    }

    #[test]
    fn check_is_deterministic() {
        let r = ok_req(Action::Timeout);
        assert_eq!(check(&r), check(&r));
    }

    /// Seeded sweep: whatever the inputs, an `Ok` answer must satisfy every rule from the
    /// spec, checked here with independently written conditions.
    #[test]
    fn random_requests_never_get_through_when_a_rule_is_broken() {
        let mut state: u64 = 0x5eed_1234_abcd_0001;
        let mut next = move |n: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % n
        };
        let ids = [0, OWNER, ACTOR, TARGET, BOT, 900_005];
        let reasons = ["", "ok", "a\0b", "\u{202e}", "x\ny"];
        let durations = [
            None,
            Some(0),
            Some(1),
            Some(2_419_200),
            Some(2_419_201),
            Some(u64::MAX),
        ];
        let mut allowed = 0;
        for _ in 0..5000 {
            let action = Action::ALL[next(6) as usize];
            let mk = |n: &mut dyn FnMut(u64) -> u64| Member {
                id: ids[n(6) as usize],
                is_owner: n(4) == 0,
                is_staff: n(3) != 0,
                top_role_position: n(5) as i64 - 2,
            };
            let actor = mk(&mut next);
            let target = mk(&mut next);
            let bot = mk(&mut next);
            let guild_owner_id = ids[next(6) as usize];
            let duration_secs = durations[next(6) as usize];
            let reason = reasons[next(5) as usize];
            let req = CheckRequest {
                action,
                actor,
                target,
                bot,
                guild_owner_id,
                duration_secs,
                reason,
            };
            if check(&req).is_err() {
                continue;
            }
            allowed += 1;
            let owner_actor = actor.is_owner && actor.id == guild_owner_id;
            assert!(
                [actor.id, target.id, bot.id, guild_owner_id]
                    .iter()
                    .all(|i| *i != 0),
                "{req:?}"
            );
            assert!(actor.is_staff || owner_actor, "{req:?}");
            assert_ne!(actor.id, bot.id, "{req:?}");
            assert_ne!(actor.id, target.id, "{req:?}");
            assert_ne!(target.id, bot.id, "{req:?}");
            if action != Action::Unban {
                assert!(target.id != guild_owner_id && !target.is_owner, "{req:?}");
            }
            if HIERARCHY.contains(&action) {
                assert!(
                    owner_actor || target.top_role_position < actor.top_role_position,
                    "{req:?}"
                );
                assert!(target.top_role_position < bot.top_role_position, "{req:?}");
                if action == Action::Timeout {
                    assert!(matches!(duration_secs, Some(1..=2_419_200)), "{req:?}");
                }
            }
            if action != Action::Timeout {
                assert_eq!(duration_secs, None, "{req:?}");
            }
            assert!(
                !reason.contains('\0') && !reason.contains('\u{202e}'),
                "{req:?}"
            );
            if matches!(action, Action::Kick | Action::Ban) {
                assert!(!reason.trim().is_empty(), "{req:?}");
            }
        }
        assert!(
            allowed > 20,
            "sweep should exercise the allowed path, got {allowed}"
        );
    }
}
