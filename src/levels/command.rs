//! `/rank`, `/leaderboard` and the staff-only XP removal as plain functions over the runtime.
//!
//! These are command LOGIC only: no slash registration, no poise type, no serenity type. The
//! wiring card builds the slash shells, resolves who the caller is (and whether they are staff)
//! and sends the returned text. Every reply is plain text and is meant to be sent EPHEMERAL
//! ([`CommandReply::ephemeral`] is always true).
//!
//! Every function checks the home guild and the mode first, through [`Runtime::gate`]: a call
//! from another guild, or while no home guild is set, reads and writes nothing. `/rank` and
//! `/leaderboard` answer only while the mode is `live`; in `shadow` they say the feature is off.
//! The XP removal also works in `shadow` (it lowers XP and writes no role).
//!
//! Replies name members as `<@id>` mentions only on the leaderboard and never copy a name or a
//! message. The leaderboard hides members who left and keeps their rows.

use super::runtime::{RemoveRequest, Runtime, RuntimeError, MAX_RANKING_SCAN};
use crate::settings::Mode;

/// Members shown per leaderboard page.
pub const LEADERBOARD_PAGE_SIZE: usize = 10;

/// A stable code for what a reply was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyCode {
    /// The command ran and the text is the answer.
    Ok,
    /// The member has no XP yet (or is not in the guild).
    NoXp,
    /// The feature is off or in shadow mode.
    Disabled,
    /// The call came from another guild, or no home guild is set.
    WrongGuild,
    /// A staff-only command was used by somebody who is not staff.
    NotStaff,
    /// The leaderboard page does not exist.
    PageOutOfRange,
    /// The amount to remove was zero.
    InvalidAmount,
    /// The XP store or a lookup failed.
    Failed,
}

/// What a command returns: plain text, to be sent ephemeral.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandReply {
    /// The reply text.
    pub text: String,
    /// Always true: replies are for the caller only.
    pub ephemeral: bool,
    /// The stable code of the reply.
    pub code: ReplyCode,
}

/// A `/rank` call. `Debug` hides the ids.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RankRequest {
    /// The guild the command ran in.
    pub guild: u64,
    /// Who ran it.
    pub caller: u64,
    /// The member asked about; `None` means the caller.
    pub target: Option<u64>,
}

impl std::fmt::Debug for RankRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RankRequest").finish_non_exhaustive()
    }
}

/// A `/leaderboard` call. `Debug` hides the guild id.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct LeaderboardRequest {
    /// The guild the command ran in.
    pub guild: u64,
    /// The page, counted from 1; `None` means the first.
    pub page: Option<u32>,
}

impl std::fmt::Debug for LeaderboardRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LeaderboardRequest")
            .field("page", &self.page)
            .finish_non_exhaustive()
    }
}

/// A staff XP removal call. `Debug` hides the ids.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct XpRemoveRequest {
    /// The guild the command ran in.
    pub guild: u64,
    /// Whether the caller is staff. The wiring card decides this; the function only obeys it.
    pub caller_is_staff: bool,
    /// The member whose XP is lowered.
    pub target: u64,
    /// How much XP to remove.
    pub amount: u64,
}

impl std::fmt::Debug for XpRemoveRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XpRemoveRequest")
            .field("amount", &self.amount)
            .finish_non_exhaustive()
    }
}

/// The reply for a call the gate refused.
fn gate_reply(error: RuntimeError) -> CommandReply {
    let (code, text) = match error {
        RuntimeError::WrongGuild => (
            ReplyCode::WrongGuild,
            "This command only works in the home server.",
        ),
        _ => (ReplyCode::Disabled, "Levels are not switched on."),
    };
    reply(code, text)
}

fn reply(code: ReplyCode, text: &str) -> CommandReply {
    CommandReply {
        text: text.to_string(),
        ephemeral: true,
        code,
    }
}

fn failed_reply() -> CommandReply {
    reply(ReplyCode::Failed, "Levels are unavailable right now.")
}

/// The gate for the two read commands: home guild, and only while `live`.
fn read_gate(rt: &Runtime<'_>, guild: u64) -> Result<(), CommandReply> {
    match rt.gate(guild) {
        Ok(Mode::Live) => Ok(()),
        Ok(_) => Err(gate_reply(RuntimeError::Disabled)),
        Err(e) => Err(gate_reply(e)),
    }
}

/// `/rank [member]`: the level, XP and position of the caller or of one member.
///
/// The position counts only members who are still in the guild. A member who left is hidden
/// from other people's lookups (their row is kept). The level shown is the level the XP
/// reaches, not the settled-reward column.
pub async fn rank(rt: &Runtime<'_>, request: &RankRequest) -> CommandReply {
    if let Err(denied) = read_gate(rt, request.guild) {
        return denied;
    }
    let own = request.target.is_none_or(|t| t == request.caller);
    let subject = request.target.unwrap_or(request.caller);
    let no_xp = if own {
        reply(ReplyCode::NoXp, "You have no XP yet.")
    } else {
        reply(ReplyCode::NoXp, "That member has no XP yet.")
    };
    if subject == 0 {
        return no_xp;
    }
    let row = match rt
        .repo
        .lock()
        .map_err(|_| RuntimeError::StoreUnavailable)
        .and_then(|repo| repo.get(request.guild, subject).map_err(RuntimeError::from))
    {
        Ok(Some(row)) => row,
        Ok(None) => return no_xp,
        Err(_) => return failed_reply(),
    };
    let ranking = match rt.ranking(request.guild, usize::MAX).await {
        Ok(ranking) => ranking,
        Err(_) => return failed_reply(),
    };
    let position = ranking.entries.iter().position(|e| e.user == subject);
    if position.is_none() && !own && ranking.complete {
        // The scan reached the end of the table and the member is not in it: they left.
        return no_xp;
    }
    let who = if own { "You are" } else { "That member is" };
    let level = rt.level_of(row.xp);
    let text = match position {
        Some(index) => format!(
            "{who} level {level} with {} XP, rank #{}.",
            row.xp,
            index + 1
        ),
        None if ranking.complete => format!("{who} level {level} with {} XP.", row.xp),
        None => format!(
            "{who} level {level} with {} XP, outside the top {MAX_RANKING_SCAN}.",
            row.xp
        ),
    };
    reply(ReplyCode::Ok, &text)
}

/// `/leaderboard [page]`: ten members a page, best first, members who left hidden.
pub async fn leaderboard(rt: &Runtime<'_>, request: &LeaderboardRequest) -> CommandReply {
    if let Err(denied) = read_gate(rt, request.guild) {
        return denied;
    }
    let page = request.page.unwrap_or(1) as usize;
    if page == 0 {
        return reply(ReplyCode::PageOutOfRange, "That page does not exist.");
    }
    // One member more than the page needs, to know whether a next page exists.
    let need = page.saturating_mul(LEADERBOARD_PAGE_SIZE).saturating_add(1);
    let ranking = match rt.ranking(request.guild, need).await {
        Ok(ranking) => ranking,
        Err(_) => return failed_reply(),
    };
    let start = (page - 1).saturating_mul(LEADERBOARD_PAGE_SIZE);
    if ranking.entries.is_empty() && page == 1 {
        return reply(ReplyCode::Ok, "Nobody has XP yet.");
    }
    if start >= ranking.entries.len() {
        return reply(ReplyCode::PageOutOfRange, "That page does not exist.");
    }
    let end = start
        .saturating_add(LEADERBOARD_PAGE_SIZE)
        .min(ranking.entries.len());
    let mut text = format!("Leaderboard, page {page}");
    for (offset, entry) in ranking.entries[start..end].iter().enumerate() {
        text.push_str(&format!(
            "\n#{} <@{}> - level {} - {} XP",
            start + offset + 1,
            entry.user,
            rt.level_of(entry.xp),
            entry.xp
        ));
    }
    if ranking.entries.len() > end {
        text.push_str(&format!("\nMore on page {}.", page + 1));
    }
    reply(ReplyCode::Ok, &text)
}

/// The staff-only XP removal: lowers the XP and re-plans the rewards (a level drop revokes).
///
/// The staff flag is the caller's decision; a caller who is not staff changes nothing. It works
/// in `live` and in `shadow` (in shadow no role is written).
pub async fn xp_remove(rt: &Runtime<'_>, request: &XpRemoveRequest) -> CommandReply {
    if let Err(e) = rt.gate(request.guild) {
        return gate_reply(e);
    }
    if !request.caller_is_staff {
        return reply(ReplyCode::NotStaff, "Only staff can remove XP.");
    }
    let removal = RemoveRequest {
        guild: request.guild,
        user: request.target,
        amount: request.amount,
    };
    match rt.remove_xp(&removal).await {
        Ok(done) => {
            let mut text = format!(
                "Removed {} XP. That member is now level {}.",
                done.removed, done.new_level
            );
            if done.rewards.failed > 0 {
                text.push_str(" Some reward roles could not be updated; staff were alerted.");
            }
            reply(ReplyCode::Ok, &text)
        }
        Err(RuntimeError::InvalidAmount) => {
            reply(ReplyCode::InvalidAmount, "The amount must be at least 1.")
        }
        Err(RuntimeError::NoSuchMember) => reply(ReplyCode::NoXp, "That member has no XP yet."),
        Err(e @ (RuntimeError::WrongGuild | RuntimeError::Disabled)) => gate_reply(e),
        Err(_) => failed_reply(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::levels::repository::AwardWrite;
    use crate::levels::runtime::fakes::*;
    use crate::levels::runtime::{ALERT_ROLE_REVOKE_FAILED, MAX_RANKING_SCAN};

    const U1: u64 = 11;
    const U2: u64 = 12;
    const U3: u64 = 13;
    const NOBODY: u64 = 99;

    fn fill(env: &Env, users: &[(u64, u64)]) {
        let mut repo = env.repo.lock().unwrap();
        for (user, xp) in users {
            let w = AwardWrite {
                guild: HOME,
                user: *user,
                expected: None,
                new_xp: *xp,
                new_last_award_at: 1,
            };
            assert!(repo.upsert_award(&w).unwrap());
        }
    }

    fn rank_req(caller: u64, target: Option<u64>) -> RankRequest {
        RankRequest {
            guild: HOME,
            caller,
            target,
        }
    }

    fn board(page: Option<u32>) -> LeaderboardRequest {
        LeaderboardRequest { guild: HOME, page }
    }

    fn remove(staff: bool, target: u64, amount: u64) -> XpRemoveRequest {
        XpRemoveRequest {
            guild: HOME,
            caller_is_staff: staff,
            target,
            amount,
        }
    }

    // ---- /rank ---------------------------------------------------------------------------

    #[tokio::test]
    async fn rank_shows_level_xp_and_position_for_the_caller() {
        let env = Env::new(Mode::Live);
        fill(&env, &[(U1, 125), (U2, 300), (U3, 20)]);
        let r = rank(&env.rt(), &rank_req(U1, None)).await;
        assert_eq!(r.code, ReplyCode::Ok);
        assert!(r.ephemeral);
        assert_eq!(r.text, "You are level 12 with 125 XP, rank #2.");
    }

    #[tokio::test]
    async fn rank_of_another_member_is_public_data() {
        let env = Env::new(Mode::Live);
        fill(&env, &[(U1, 125), (U2, 300)]);
        let r = rank(&env.rt(), &rank_req(U1, Some(U2))).await;
        assert_eq!(r.code, ReplyCode::Ok);
        assert_eq!(r.text, "That member is level 30 with 300 XP, rank #1.");
        // Asking about yourself by name reads as yourself.
        let me = rank(&env.rt(), &rank_req(U1, Some(U1))).await;
        assert_eq!(me.text, "You are level 12 with 125 XP, rank #2.");
    }

    #[tokio::test]
    async fn rank_counts_only_members_who_are_still_here() {
        let env = Env::new(Mode::Live);
        fill(&env, &[(U1, 125), (U2, 300), (U3, 200)]);
        env.world.with(|w| {
            w.gone.insert(U2);
        });
        let r = rank(&env.rt(), &rank_req(U1, None)).await;
        assert_eq!(
            r.text, "You are level 12 with 125 XP, rank #2.",
            "U3 is ahead, the departed U2 is not"
        );
        // A departed member is hidden from other people's lookups.
        let gone = rank(&env.rt(), &rank_req(U1, Some(U2))).await;
        assert_eq!(
            (gone.code, gone.text.as_str()),
            (ReplyCode::NoXp, "That member has no XP yet.")
        );
    }

    #[tokio::test]
    async fn rank_without_xp_says_so_and_never_invents_a_row() {
        let env = Env::new(Mode::Live);
        let me = rank(&env.rt(), &rank_req(NOBODY, None)).await;
        assert_eq!(
            (me.code, me.text.as_str()),
            (ReplyCode::NoXp, "You have no XP yet.")
        );
        let other = rank(&env.rt(), &rank_req(U1, Some(NOBODY))).await;
        assert_eq!(
            (other.code, other.text.as_str()),
            (ReplyCode::NoXp, "That member has no XP yet.")
        );
        let zero = rank(&env.rt(), &rank_req(U1, Some(0))).await;
        assert_eq!(zero.code, ReplyCode::NoXp);
        assert_eq!(env.row(NOBODY), None);
    }

    #[tokio::test]
    async fn rank_past_the_scan_limit_says_the_position_is_not_shown() {
        let env = Env::new(Mode::Live);
        {
            let mut repo = env.repo.lock().unwrap();
            repo.connection().execute_batch("BEGIN").unwrap();
            for u in 1..=(MAX_RANKING_SCAN as u64 + 5) {
                let w = AwardWrite {
                    guild: HOME,
                    user: u + 1_000,
                    expected: None,
                    new_xp: 10_000 - u,
                    new_last_award_at: 1,
                };
                assert!(repo.upsert_award(&w).unwrap());
            }
            let w = AwardWrite {
                guild: HOME,
                user: 7,
                expected: None,
                new_xp: 5,
                new_last_award_at: 1,
            };
            assert!(repo.upsert_award(&w).unwrap());
            repo.connection().execute_batch("COMMIT").unwrap();
        }
        let r = rank(&env.rt(), &rank_req(7, None)).await;
        assert_eq!(r.code, ReplyCode::Ok);
        assert_eq!(
            r.text,
            format!("You are level 0 with 5 XP, outside the top {MAX_RANKING_SCAN}.")
        );
    }

    #[tokio::test]
    async fn rank_refuses_another_guild_off_and_shadow_without_reading_anything() {
        let env = Env::new(Mode::Live);
        fill(&env, &[(U1, 125)]);
        let wrong = rank(
            &env.rt(),
            &RankRequest {
                guild: OTHER_GUILD,
                caller: U1,
                target: None,
            },
        )
        .await;
        assert_eq!(wrong.code, ReplyCode::WrongGuild);
        assert!(wrong.ephemeral);
        assert_eq!(env.world.calls(), 0);
        for mode in [Mode::Off, Mode::Shadow] {
            let env = Env::new(mode);
            fill(&env, &[(U1, 125)]);
            let r = rank(&env.rt(), &rank_req(U1, None)).await;
            assert_eq!(r.code, ReplyCode::Disabled, "{mode:?}");
            assert!(!r.text.contains("125"), "a disabled feature shows no data");
            assert_eq!(env.world.calls(), 0);
        }
        let mut env = Env::new(Mode::Live);
        env.settings.guild_id = None;
        assert_eq!(
            rank(&env.rt(), &rank_req(U1, None)).await.code,
            ReplyCode::WrongGuild
        );
    }

    #[tokio::test]
    async fn rank_survives_a_corrupt_row_and_a_failed_lookup() {
        let env = Env::new(Mode::Live);
        env.repo
            .lock()
            .unwrap()
            .connection()
            .execute_batch(&format!(
                "INSERT INTO xp_members VALUES ('{HOME}', '{U1}', 'bad', 0, NULL);"
            ))
            .unwrap();
        let r = rank(&env.rt(), &rank_req(U1, None)).await;
        assert_eq!(r.code, ReplyCode::Failed);
        assert!(r.ephemeral);
        let env = Env::new(Mode::Live);
        fill(&env, &[(U1, 5), (U2, 6)]);
        env.world.with(|w| w.fail_lookup = true);
        assert_eq!(
            rank(&env.rt(), &rank_req(U1, Some(U2))).await.code,
            ReplyCode::Failed
        );
    }

    // ---- /leaderboard --------------------------------------------------------------------

    fn mentions(text: &str) -> Vec<u64> {
        text.lines()
            .filter_map(|l| l.split("<@").nth(1))
            .filter_map(|rest| rest.split('>').next())
            .filter_map(|id| id.parse().ok())
            .collect()
    }

    #[tokio::test]
    async fn the_leaderboard_lists_best_first_with_level_and_xp() {
        let env = Env::new(Mode::Live);
        fill(&env, &[(U1, 125), (U2, 300), (U3, 200)]);
        let r = leaderboard(&env.rt(), &board(None)).await;
        assert_eq!(r.code, ReplyCode::Ok);
        assert!(r.ephemeral);
        assert_eq!(
            r.text,
            format!("Leaderboard, page 1\n#1 <@{U2}> - level 30 - 300 XP\n#2 <@{U3}> - level 20 - 200 XP\n#3 <@{U1}> - level 12 - 125 XP")
        );
    }

    #[tokio::test]
    async fn the_leaderboard_pages_by_ten_and_checks_the_bounds() {
        let env = Env::new(Mode::Live);
        let users: Vec<(u64, u64)> = (1..=25u64).map(|u| (u + 100, 1_000 - u)).collect();
        fill(&env, &users);
        let p1 = leaderboard(&env.rt(), &board(Some(1))).await;
        let p2 = leaderboard(&env.rt(), &board(Some(2))).await;
        let p3 = leaderboard(&env.rt(), &board(Some(3))).await;
        assert_eq!(
            (
                mentions(&p1.text).len(),
                mentions(&p2.text).len(),
                mentions(&p3.text).len()
            ),
            (10, 10, 5)
        );
        assert_eq!(mentions(&p1.text)[0], 101);
        assert_eq!(mentions(&p2.text)[0], 111);
        assert_eq!(mentions(&p3.text), vec![121, 122, 123, 124, 125]);
        assert!(p1.text.contains("#1 ") && p2.text.contains("#11 ") && p3.text.contains("#21 "));
        assert!(p1.text.ends_with("More on page 2."), "{}", p1.text);
        assert!(
            !p3.text.contains("More on"),
            "the last page has no next page"
        );
        for page in [Some(4), Some(0), Some(u32::MAX), Some(1_000_000)] {
            let r = leaderboard(&env.rt(), &board(page)).await;
            assert_eq!(r.code, ReplyCode::PageOutOfRange, "{page:?}");
            assert!(r.ephemeral);
            assert!(mentions(&r.text).is_empty());
        }
        assert_eq!(
            leaderboard(&env.rt(), &board(None)).await.text,
            p1.text,
            "the default is page 1"
        );
    }

    #[tokio::test]
    async fn the_leaderboard_hides_members_who_left_and_refills_the_page() {
        let env = Env::new(Mode::Live);
        let users: Vec<(u64, u64)> = (1..=12u64).map(|u| (u + 100, 1_000 - u)).collect();
        fill(&env, &users);
        env.world.with(|w| {
            w.gone.insert(103);
            w.gone.insert(105);
        });
        let p1 = leaderboard(&env.rt(), &board(Some(1))).await;
        assert_eq!(
            mentions(&p1.text),
            vec![101, 102, 104, 106, 107, 108, 109, 110, 111, 112]
        );
        assert!(
            p1.text.contains("#3 <@104>"),
            "ranks are consecutive over the members still here"
        );
        assert!(leaderboard(&env.rt(), &board(Some(2))).await.code == ReplyCode::PageOutOfRange);
        assert_eq!(
            env.repo.lock().unwrap().get(HOME, 103).unwrap().unwrap().xp,
            997,
            "the row is kept"
        );
    }

    #[tokio::test]
    async fn an_empty_leaderboard_is_a_plain_answer_on_page_one() {
        let env = Env::new(Mode::Live);
        let r = leaderboard(&env.rt(), &board(None)).await;
        assert_eq!(
            (r.code, r.text.as_str()),
            (ReplyCode::Ok, "Nobody has XP yet.")
        );
        assert_eq!(
            leaderboard(&env.rt(), &board(Some(2))).await.code,
            ReplyCode::PageOutOfRange
        );
    }

    #[tokio::test]
    async fn the_leaderboard_obeys_the_guild_and_mode_gates_and_fails_soft() {
        let env = Env::new(Mode::Live);
        fill(&env, &[(U1, 5)]);
        let wrong = leaderboard(
            &env.rt(),
            &LeaderboardRequest {
                guild: OTHER_GUILD,
                page: None,
            },
        )
        .await;
        assert_eq!(wrong.code, ReplyCode::WrongGuild);
        assert_eq!(env.world.calls(), 0);
        for mode in [Mode::Off, Mode::Shadow] {
            let env = Env::new(mode);
            fill(&env, &[(U1, 5)]);
            assert_eq!(
                leaderboard(&env.rt(), &board(None)).await.code,
                ReplyCode::Disabled
            );
            assert_eq!(env.world.calls(), 0);
        }
        env.world.with(|w| w.fail_lookup = true);
        assert_eq!(
            leaderboard(&env.rt(), &board(None)).await.code,
            ReplyCode::Failed
        );
    }

    #[tokio::test]
    async fn the_leaderboard_never_shows_another_guilds_members() {
        let env = Env::new(Mode::Live);
        fill(&env, &[(U1, 5)]);
        {
            let mut repo = env.repo.lock().unwrap();
            let w = AwardWrite {
                guild: OTHER_GUILD,
                user: 777,
                expected: None,
                new_xp: 9_999,
                new_last_award_at: 1,
            };
            assert!(repo.upsert_award(&w).unwrap());
        }
        assert_eq!(
            mentions(&leaderboard(&env.rt(), &board(None)).await.text),
            vec![U1]
        );
    }

    // ---- xp removal ----------------------------------------------------------------------

    #[tokio::test]
    async fn a_non_staff_caller_changes_nothing() {
        let env = Env::new(Mode::Live);
        fill(&env, &[(U1, 125)]);
        let r = xp_remove(&env.rt(), &remove(false, U1, 50)).await;
        assert_eq!(r.code, ReplyCode::NotStaff);
        assert!(r.ephemeral);
        assert_eq!(env.row(U1).unwrap().xp, 125);
        assert_eq!(env.world.calls(), 0);
    }

    #[tokio::test]
    async fn staff_lowers_xp_and_a_level_drop_revokes_the_roles() {
        let env = Env::new(Mode::Live);
        for _ in 0..3 {
            env.msg(U1).await.unwrap();
            env.advance(60);
        }
        assert_eq!(env.world.held(U1), vec![R1, R2, R3]);
        let r = xp_remove(&env.rt(), &remove(true, U1, 15)).await;
        assert_eq!(r.code, ReplyCode::Ok);
        assert!(r.ephemeral);
        assert_eq!(r.text, "Removed 15 XP. That member is now level 1.");
        assert_eq!(env.world.held(U1), vec![R1]);
        assert_eq!(env.row(U1).unwrap().xp, 15);
    }

    #[tokio::test]
    async fn a_removal_reports_a_failed_role_write_and_alerts_staff() {
        let env = Env::new(Mode::Live);
        for _ in 0..2 {
            env.msg(U1).await.unwrap();
            env.advance(60);
        }
        env.world.with(|w| w.fail_roles = true);
        let r = xp_remove(&env.rt(), &remove(true, U1, 1_000)).await;
        assert_eq!(r.code, ReplyCode::Ok);
        assert!(
            r.text
                .ends_with("Some reward roles could not be updated; staff were alerted."),
            "{}",
            r.text
        );
        assert_eq!(env.alerts.all(), vec![ALERT_ROLE_REVOKE_FAILED]);
    }

    #[tokio::test]
    async fn a_removal_refuses_zero_unknown_members_other_guilds_and_off() {
        let env = Env::new(Mode::Live);
        fill(&env, &[(U1, 125)]);
        assert_eq!(
            xp_remove(&env.rt(), &remove(true, U1, 0)).await.code,
            ReplyCode::InvalidAmount
        );
        let unknown = xp_remove(&env.rt(), &remove(true, NOBODY, 5)).await;
        assert_eq!(
            (unknown.code, unknown.text.as_str()),
            (ReplyCode::NoXp, "That member has no XP yet.")
        );
        let wrong = xp_remove(
            &env.rt(),
            &XpRemoveRequest {
                guild: OTHER_GUILD,
                caller_is_staff: true,
                target: U1,
                amount: 5,
            },
        )
        .await;
        assert_eq!(wrong.code, ReplyCode::WrongGuild);
        assert_eq!(env.row(U1).unwrap().xp, 125);
        let off = Env::new(Mode::Off);
        fill(&off, &[(U1, 125)]);
        assert_eq!(
            xp_remove(&off.rt(), &remove(true, U1, 5)).await.code,
            ReplyCode::Disabled
        );
        assert_eq!(off.row(U1).unwrap().xp, 125);
    }

    #[tokio::test]
    async fn a_removal_in_shadow_lowers_xp_and_writes_no_role() {
        let env = Env::new(Mode::Shadow);
        fill(&env, &[(U1, 125)]);
        let r = xp_remove(&env.rt(), &remove(true, U1, 25)).await;
        assert_eq!(r.code, ReplyCode::Ok);
        assert_eq!(env.row(U1).unwrap().xp, 100);
        assert!(env
            .world
            .with(|w| w.grant_calls.is_empty() && w.revoke_calls.is_empty()));
    }

    #[test]
    fn request_debug_output_hides_ids() {
        let text = format!(
            "{:?} {:?} {:?}",
            RankRequest {
                guild: 888_888_888,
                caller: 777_777_777,
                target: Some(666_666_666)
            },
            LeaderboardRequest {
                guild: 888_888_888,
                page: Some(2)
            },
            XpRemoveRequest {
                guild: 888_888_888,
                caller_is_staff: true,
                target: 666_666_666,
                amount: 5
            }
        );
        for id in ["888888888", "777777777", "666666666"] {
            assert!(!text.contains(id), "{text}");
        }
    }
}
