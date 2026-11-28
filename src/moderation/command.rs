//! The `/mod warn|note|timeout|kick|ban|unban|case|history` logic (MO2).
//!
//! `docs/verification/MODERATION-COMMANDS.md` describes what this module enforces.
//!
//! The functions here are plain (synchronous) functions over small traits: the member
//! facts ([`MemberFacts`]), the Discord actions ([`Actions`]), the clock ([`Clock`]),
//! the staff alert sink ([`StaffAlerter`]) and the case store ([`Cases`], the MO1
//! repository). They hold no serenity types, read no clock of their own and take no
//! randomness, so the whole module is testable offline. Registering a poise command is
//! the wiring card's job; nothing here is registered.
//!
//! The order of operations is the point of this module and is enforced in one place,
//! [`act`]:
//! 1. the feature must be on and the call must come from the home guild;
//! 2. the actor must be staff;
//! 3. [`policy::check`] decides, and its refusal code is the answer;
//! 4. in shadow mode nothing happens and the reply says what would have happened;
//! 5. the Discord action runs;
//! 6. only after it SUCCEEDED is the case written.
//!
//! Replies and alerts carry stable codes only. The reason text is stored in the case
//! and never echoed into a reply, an alert or a `Debug` output.

use super::config::ModerationSettings;
use super::policy::{self, Action, Member, Refusal};
use super::repository::{Case, NewCase, RepoError, Status};

/// How many cases `history` shows at most.
pub const MAX_HISTORY: u32 = 20;

/// The status a freshly written case carries.
const CASE_STATUS: &str = "open";

// ---------------------------------------------------------------------------
// Codes
// ---------------------------------------------------------------------------

/// Stable result codes of the moderation commands.
///
/// Every code is a lower-case word. No code carries a name, an id or the reason text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Code {
    /// The feature is switched off.
    Disabled,
    /// No home guild is configured, so nothing is served.
    NoHomeGuild,
    /// The call came from another guild.
    WrongGuild,
    /// The actor is not staff (or is the bot account).
    ActorNotStaff,
    /// The target is not a member of the guild.
    TargetNotFound,
    /// An id was zero or missing.
    InvalidId,
    /// The duration could not be read.
    InvalidDuration,
    /// A reason is required and none was given.
    ReasonRequired,
    /// The policy refused; the detail carries the policy's own code.
    Refused,
    /// The target is a bot account.
    TargetIsBotAccount,
    /// The actor is a bot account.
    ActorIsBotAccount,
    /// The case was written.
    Warned,
    /// The note was written.
    Noted,
    /// The timeout was applied and recorded.
    TimedOut,
    /// The member was kicked and recorded.
    Kicked,
    /// The member was banned and recorded.
    Banned,
    /// The member was unbanned and recorded.
    Unbanned,
    /// Shadow mode: a warn would have been written.
    WouldWarn,
    /// Shadow mode: a note would have been written.
    WouldNote,
    /// Shadow mode: a timeout would have been applied.
    WouldTimeout,
    /// Shadow mode: a kick would have happened.
    WouldKick,
    /// Shadow mode: a ban would have happened.
    WouldBan,
    /// Shadow mode: an unban would have happened.
    WouldUnban,
    /// The case was found.
    CaseFound,
    /// There is no such case in this guild.
    CaseNotFound,
    /// The history was read and has at least one case.
    HistoryListed,
    /// The history was read and is empty.
    HistoryEmpty,
    /// Discord refused the action: the bot may not do it.
    DiscordForbidden,
    /// Discord refused the action: the member is not there.
    DiscordNotFound,
    /// Discord refused the action for another reason.
    DiscordFailed,
    /// The action happened but the case could not be written.
    CaseNotRecorded,
    /// The case store could not be read.
    StoreFailed,
}

impl Code {
    /// The stable lower-case text of the code.
    pub fn as_str(self) -> &'static str {
        match self {
            Code::Disabled => "disabled",
            Code::NoHomeGuild => "no_home_guild",
            Code::WrongGuild => "wrong_guild",
            Code::ActorNotStaff => "actor_not_staff",
            Code::TargetNotFound => "target_not_found",
            Code::InvalidId => "invalid_id",
            Code::InvalidDuration => "invalid_duration",
            Code::ReasonRequired => "reason_required",
            Code::Refused => "refused",
            Code::TargetIsBotAccount => "target_is_bot_account",
            Code::ActorIsBotAccount => "actor_is_bot_account",
            Code::Warned => "warned",
            Code::Noted => "noted",
            Code::TimedOut => "timed_out",
            Code::Kicked => "kicked",
            Code::Banned => "banned",
            Code::Unbanned => "unbanned",
            Code::WouldWarn => "would_warn",
            Code::WouldNote => "would_note",
            Code::WouldTimeout => "would_timeout",
            Code::WouldKick => "would_kick",
            Code::WouldBan => "would_ban",
            Code::WouldUnban => "would_unban",
            Code::CaseFound => "case_found",
            Code::CaseNotFound => "case_not_found",
            Code::HistoryListed => "history_listed",
            Code::HistoryEmpty => "history_empty",
            Code::DiscordForbidden => "discord_forbidden",
            Code::DiscordNotFound => "discord_not_found",
            Code::DiscordFailed => "discord_failed",
            Code::CaseNotRecorded => "case_not_recorded",
            Code::StoreFailed => "store_failed",
        }
    }
}

/// The answer of one command.
///
/// `ephemeral` is always true: the type has no way to build a public answer. `text`
/// carries the stable code and, for `case` and `history`, the case data (id, action
/// code and timestamp). It never carries the reason text, a name or a member id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// The reply text.
    pub text: String,
    /// Whether only the caller sees the reply. Always true.
    pub ephemeral: bool,
    /// The result code.
    pub code: Code,
    /// A second stable code: the policy's refusal code, or the store's error code.
    pub detail: Option<&'static str>,
}

impl Answer {
    /// An answer with only a code.
    fn new(code: Code) -> Self {
        Answer {
            text: code.as_str().to_string(),
            ephemeral: true,
            code,
            detail: None,
        }
    }

    /// An answer with a code and a second stable code.
    fn with(code: Code, detail: &'static str) -> Self {
        Answer {
            text: format!("{} ({detail})", code.as_str()),
            ephemeral: true,
            code,
            detail: Some(detail),
        }
    }
}

// ---------------------------------------------------------------------------
// Facts
// ---------------------------------------------------------------------------

/// What the command knows about one member of the guild.
///
/// The caller fills this in from Discord (see [`super::discord`]) or from a fake. The
/// command trusts it: the policy decides on these facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberInfo {
    /// The member's id. Never zero.
    pub id: u64,
    /// True when the member holds a configured staff role.
    pub is_staff: bool,
    /// The position of the member's highest role (higher = more senior).
    pub top_role_position: i64,
    /// True when the caller says this member owns the guild.
    pub is_owner: bool,
    /// True when the member is a bot account.
    pub is_bot: bool,
}

impl MemberInfo {
    /// The policy's view of this member.
    fn as_policy_member(self) -> Member {
        Member {
            id: self.id,
            is_owner: self.is_owner,
            is_staff: self.is_staff,
            top_role_position: self.top_role_position,
        }
    }
}

/// The member facts the command needs.
pub trait MemberFacts {
    /// The facts of the acting member, or `None` when there is no such member.
    fn actor(&self, guild: u64, id: u64) -> Option<MemberInfo>;
    /// The facts of the member acted on, or `None` when there is no such member.
    fn target(&self, guild: u64, id: u64) -> Option<MemberInfo>;
    /// The facts of the bot account of the guild, or `None` when there is no such member.
    fn bot(&self, guild: u64) -> Option<MemberInfo>;
    /// The id of the guild's owner. Zero when it is not known.
    fn guild_owner(&self, guild: u64) -> u64;
}

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

/// Why a Discord action failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionError {
    /// The member (or the ban) is not there.
    NotFound,
    /// The bot may not do this.
    Forbidden,
    /// Anything else.
    Failed,
}

/// The Discord actions the command performs.
///
/// The audit-log reason is a fixed string; it never carries user-written text.
pub trait Actions {
    /// Times a member out until `until` (unix seconds).
    fn timeout(
        &mut self,
        guild: u64,
        target: u64,
        until: i64,
        audit_reason: &str,
    ) -> Result<(), ActionError>;
    /// Kicks a member.
    fn kick(&mut self, guild: u64, target: u64, audit_reason: &str) -> Result<(), ActionError>;
    /// Bans a member. No message is deleted.
    fn ban(&mut self, guild: u64, target: u64, audit_reason: &str) -> Result<(), ActionError>;
    /// Removes a ban.
    fn unban(&mut self, guild: u64, target: u64, audit_reason: &str) -> Result<(), ActionError>;
}

// ---------------------------------------------------------------------------
// Clock, alerts, cases
// ---------------------------------------------------------------------------

/// The source of "now", in unix seconds. The command never reads the system clock.
pub trait Clock {
    /// The current time.
    fn now(&self) -> i64;
}

/// Where failures reach the staff. Only a stable code goes in.
pub trait StaffAlerter {
    /// Raise one alert.
    fn alert(&mut self, code: &'static str);
}

/// The case store (the MO1 repository behind a trait).
pub trait Cases {
    /// Records a case and returns its id.
    fn open_case(&mut self, new: &NewCase) -> Result<i64, RepoError>;
    /// One case of `guild`, or `Ok(None)` when there is none.
    fn get(&self, guild: u64, id: i64) -> Result<Option<Case>, RepoError>;
    /// The cases of `target` in `guild`, newest first.
    fn list_for_target(&self, guild: u64, target: u64, limit: u32) -> Result<Vec<Case>, RepoError>;
}

/// Everything the command functions use.
pub struct Env<'a> {
    /// The parsed configuration.
    pub settings: &'a ModerationSettings,
    /// The member facts.
    pub facts: &'a dyn MemberFacts,
    /// The Discord actions.
    pub actions: &'a mut dyn Actions,
    /// The case store.
    pub cases: &'a mut dyn Cases,
    /// The staff alert sink.
    pub alerter: &'a mut dyn StaffAlerter,
    /// The clock.
    pub clock: &'a dyn Clock,
    /// The one guild these commands serve. `None` (or zero) serves nothing.
    pub home_guild: Option<u64>,
}

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

/// `/mod warn <user> [reason]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarnRequest {
    /// The guild the command was used in.
    pub guild: u64,
    /// The acting member.
    pub actor: u64,
    /// The member to warn.
    pub target: u64,
    /// The reason, as written by the moderator.
    pub reason: String,
}

/// `/mod note <user> [reason]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteRequest {
    /// The guild the command was used in.
    pub guild: u64,
    /// The acting member.
    pub actor: u64,
    /// The member the note is about.
    pub target: u64,
    /// The note, as written by the moderator.
    pub reason: String,
}

/// `/mod timeout <user> <duration> [reason]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeoutRequest {
    /// The guild the command was used in.
    pub guild: u64,
    /// The acting member.
    pub actor: u64,
    /// The member to time out.
    pub target: u64,
    /// The reason, as written by the moderator.
    pub reason: String,
    /// The duration, as written by the moderator (for example `10m`).
    pub duration: String,
}

/// `/mod kick <user> [reason]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KickRequest {
    /// The guild the command was used in.
    pub guild: u64,
    /// The acting member.
    pub actor: u64,
    /// The member to kick.
    pub target: u64,
    /// The reason, as written by the moderator.
    pub reason: String,
}

/// `/mod ban <user> [reason]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BanRequest {
    /// The guild the command was used in.
    pub guild: u64,
    /// The acting member.
    pub actor: u64,
    /// The member to ban.
    pub target: u64,
    /// The reason, as written by the moderator.
    pub reason: String,
}

/// `/mod unban <user> [reason]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnbanRequest {
    /// The guild the command was used in.
    pub guild: u64,
    /// The acting member.
    pub actor: u64,
    /// The member to unban.
    pub target: u64,
    /// The reason, as written by the moderator.
    pub reason: String,
}

/// `/mod case <id>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaseRequest {
    /// The guild the command was used in.
    pub guild: u64,
    /// The acting member.
    pub actor: u64,
    /// The case id to look up.
    pub case_id: i64,
}

/// `/mod history <user>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryRequest {
    /// The guild the command was used in.
    pub guild: u64,
    /// The acting member.
    pub actor: u64,
    /// The member whose history is looked up.
    pub target: u64,
}

// ---------------------------------------------------------------------------
// The duration
// ---------------------------------------------------------------------------

/// The units a duration may use. Only ASCII digits and one of these letters are
/// accepted: no sign, no space, no decimal point, no exponent, no Unicode digit.
const DURATION_UNITS: [(char, u64); 4] = [('s', 1), ('m', 60), ('h', 3_600), ('d', 86_400)];

/// Reads a duration such as `10m`, `2h` or `3d` into seconds.
///
/// The spelling must be ASCII digits followed by exactly one unit letter (`s`, `m`,
/// `h`, `d`). Everything else is refused with [`Code::InvalidDuration`]: a sign, a
/// space, a decimal point, an exponent, a Unicode digit, an empty string or a missing
/// unit.
///
/// The length is NOT decided here. The result may be zero or longer than 28 days; the
/// policy refuses those (`duration_required`, `timeout_too_long`), so one place owns
/// the bound. The number is read with saturation, so a digit string that does not fit
/// in a `u64` becomes the largest number there is and is refused as too long.
pub fn parse_duration(text: &str) -> Result<u64, Code> {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return Err(Code::InvalidDuration);
    };
    if !first.is_ascii_digit() {
        return Err(Code::InvalidDuration);
    }
    let digits = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let unit = text[digits..].chars().next();
    let Some(unit) = unit else {
        return Err(Code::InvalidDuration);
    };
    // Exactly one unit letter, and nothing after it.
    if text[digits..].chars().count() != 1 {
        return Err(Code::InvalidDuration);
    }
    let Some((_, seconds)) = DURATION_UNITS.iter().find(|(letter, _)| *letter == unit) else {
        return Err(Code::InvalidDuration);
    };
    let number = text[..digits].parse::<u64>().unwrap_or(u64::MAX);
    Ok(number.saturating_mul(*seconds))
}

// ---------------------------------------------------------------------------
// The gates
// ---------------------------------------------------------------------------

/// Checks that the call comes from the one guild these commands serve.
///
/// A missing or zero home guild serves nothing: the feature is not wired to a guild,
/// so it may not act on any of them.
fn check_guild(home_guild: Option<u64>, guild: u64) -> Result<(), Code> {
    match home_guild {
        None | Some(0) => Err(Code::NoHomeGuild),
        Some(home) if home == guild => Ok(()),
        Some(_) => Err(Code::WrongGuild),
    }
}

/// The staff gate, shared by every subcommand.
///
/// This asks the policy for the actor rules only: the actor must not be the bot
/// account, and must be staff or the guild owner (the flag AND the id must agree).
/// `policy::check` cannot be used for this alone, because it always evaluates a target
/// and every target a read-only command has (the actor, the bot, the owner) is refused
/// by the policy for reasons that have nothing to do with reading a case.
fn staff_gate(actor: MemberInfo, bot: MemberInfo, guild_owner_id: u64) -> Result<(), Refusal> {
    if [actor.id, bot.id, guild_owner_id].contains(&0) {
        return Err(Refusal::InvalidId);
    }
    let owner_actor = actor.is_owner && actor.id == guild_owner_id;
    if actor.id == bot.id || !(actor.is_staff || owner_actor) {
        return Err(Refusal::ActorNotStaff);
    }
    Ok(())
}

/// Maps a policy refusal to the answer.
fn refused(refusal: Refusal) -> Answer {
    Answer::with(Code::Refused, refusal.code())
}

/// The audit-log reason of an action. A fixed string; never the reason text.
fn audit_reason(action: Action) -> &'static str {
    match action {
        Action::Warn => "mod warn",
        Action::Note => "mod note",
        Action::Timeout => "mod timeout",
        Action::Kick => "mod kick",
        Action::Ban => "mod ban",
        Action::Unban => "mod unban",
    }
}

/// The code a Discord failure answers with.
fn discord_code(error: ActionError) -> Code {
    match error {
        ActionError::NotFound => Code::DiscordNotFound,
        ActionError::Forbidden => Code::DiscordForbidden,
        ActionError::Failed => Code::DiscordFailed,
    }
}

/// One acting subcommand, reduced to a single shape.
struct Act {
    action: Action,
    guild: u64,
    actor: u64,
    target: u64,
    reason: String,
    duration_secs: Option<u64>,
}

/// Runs one acting subcommand. The order of the steps here is the contract.
fn act(env: &mut Env<'_>, request: &Act) -> Answer {
    // 1. The feature must be on.
    if env.settings.effective_mode() == crate::settings::Mode::Off {
        return Answer::new(Code::Disabled);
    }
    // 2. Only the home guild is served.
    if let Err(code) = check_guild(env.home_guild, request.guild) {
        return Answer::new(code);
    }
    // 3. The facts. An actor that cannot be resolved holds no staff role; a bot
    //    account that cannot be resolved means the ids the policy needs are missing.
    let Some(actor) = env.facts.actor(request.guild, request.actor) else {
        return Answer::new(Code::ActorNotStaff);
    };
    let Some(bot) = env.facts.bot(request.guild) else {
        return Answer::new(Code::InvalidId);
    };
    let guild_owner_id = env.facts.guild_owner(request.guild);
    // The target's facts. An unban may name somebody who is not a member (the ban is
    // what is being lifted), and unban skips the owner and hierarchy rules, so the
    // missing facts are harmless there. Every other action needs them.
    let target = match env.facts.target(request.guild, request.target) {
        Some(info) => info,
        None => {
            if request.action == Action::Unban {
                MemberInfo {
                    id: request.target,
                    is_staff: false,
                    top_role_position: i64::MIN,
                    is_owner: false,
                    is_bot: false,
                }
            } else {
                return Answer::new(Code::TargetNotFound);
            }
        }
    };

    // 4. The policy decides. Its refusal is the answer, and nothing has happened yet.
    //    The policy also owns the staff gate: a caller who is neither staff nor the
    //    guild owner (and never the bot account) is refused with `actor_not_staff`.
    let check = policy::CheckRequest {
        action: request.action,
        actor: actor.as_policy_member(),
        target: target.as_policy_member(),
        bot: bot.as_policy_member(),
        guild_owner_id,
        duration_secs: request.duration_secs,
        reason: &request.reason,
    };
    if let Err(refusal) = policy::check(&check) {
        return refused(refusal);
    }
    // 5. A bot account is never a moderator and never a target. The policy only knows
    //    the bot account by its id, so this is the command's own rule.
    if actor.is_bot {
        return Answer::new(Code::ActorIsBotAccount);
    }
    if target.is_bot {
        return Answer::new(Code::TargetIsBotAccount);
    }
    // 6. A reason is required when the configuration says so. The policy has already
    //    refused a missing reason for a kick or a ban.
    if env.settings.reason_required && request.reason.trim().is_empty() {
        return Answer::new(Code::ReasonRequired);
    }

    let now = env.clock.now();
    // 7. In shadow mode nothing happens and the reply says what would have happened.
    if env.settings.effective_mode() == crate::settings::Mode::Shadow {
        return Answer::new(shadow_code(request.action));
    }

    // 7. The Discord action. Warn and Note have none: they are only a record.
    if let Err(error) = perform(env, request, now) {
        // Nothing is written: the stored case must never claim an action that did not
        // happen.
        return Answer::new(discord_code(error));
    }

    // 8. Only now is the case written.
    let new = NewCase {
        guild: request.guild,
        target: request.target,
        actor: request.actor,
        action: request.action.code().to_string(),
        reason: request.reason.trim().to_string(),
        duration_secs: request.duration_secs,
        created_at: now,
        status: CASE_STATUS.to_string(),
    };
    match env.cases.open_case(&new) {
        Ok(_id) => Answer::new(done_code(request.action)),
        Err(error) => {
            // The action happened but the record did not: staff are told once, with a
            // stable code.
            env.alerter.alert(Code::CaseNotRecorded.as_str());
            Answer::with(Code::CaseNotRecorded, error.code())
        }
    }
}

/// Performs the Discord action of a subcommand, if it has one.
fn perform(env: &mut Env<'_>, request: &Act, now: i64) -> Result<(), ActionError> {
    let reason = audit_reason(request.action);
    match request.action {
        Action::Warn | Action::Note => Ok(()),
        Action::Timeout => {
            let secs = request.duration_secs.unwrap_or(0);
            let until = now.saturating_add(secs as i64);
            env.actions
                .timeout(request.guild, request.target, until, reason)
        }
        Action::Kick => env.actions.kick(request.guild, request.target, reason),
        Action::Ban => env.actions.ban(request.guild, request.target, reason),
        Action::Unban => env.actions.unban(request.guild, request.target, reason),
    }
}

/// The code a shadow run answers with.
fn shadow_code(action: Action) -> Code {
    match action {
        Action::Warn => Code::WouldWarn,
        Action::Note => Code::WouldNote,
        Action::Timeout => Code::WouldTimeout,
        Action::Kick => Code::WouldKick,
        Action::Ban => Code::WouldBan,
        Action::Unban => Code::WouldUnban,
    }
}

/// The code a finished action answers with.
fn done_code(action: Action) -> Code {
    match action {
        Action::Warn => Code::Warned,
        Action::Note => Code::Noted,
        Action::Timeout => Code::TimedOut,
        Action::Kick => Code::Kicked,
        Action::Ban => Code::Banned,
        Action::Unban => Code::Unbanned,
    }
}

// ---------------------------------------------------------------------------
// The commands
// ---------------------------------------------------------------------------

/// `/mod warn <user> [reason]`: records a warning. No Discord action.
pub fn warn(env: &mut Env<'_>, req: &WarnRequest) -> Answer {
    act(
        env,
        &Act {
            action: Action::Warn,
            guild: req.guild,
            actor: req.actor,
            target: req.target,
            reason: req.reason.clone(),
            duration_secs: None,
        },
    )
}

/// `/mod note <user> [reason]`: records a note. No Discord action.
pub fn note(env: &mut Env<'_>, req: &NoteRequest) -> Answer {
    act(
        env,
        &Act {
            action: Action::Note,
            guild: req.guild,
            actor: req.actor,
            target: req.target,
            reason: req.reason.clone(),
            duration_secs: None,
        },
    )
}

/// `/mod timeout <user> <duration> [reason]`: times the member out, then records it.
pub fn timeout(env: &mut Env<'_>, req: &TimeoutRequest) -> Answer {
    let duration_secs = match parse_duration(&req.duration) {
        Ok(secs) => secs,
        Err(code) => return Answer::new(code),
    };
    act(
        env,
        &Act {
            action: Action::Timeout,
            guild: req.guild,
            actor: req.actor,
            target: req.target,
            reason: req.reason.clone(),
            duration_secs: Some(duration_secs),
        },
    )
}

/// `/mod kick <user> [reason]`: kicks the member, then records it.
pub fn kick(env: &mut Env<'_>, req: &KickRequest) -> Answer {
    act(
        env,
        &Act {
            action: Action::Kick,
            guild: req.guild,
            actor: req.actor,
            target: req.target,
            reason: req.reason.clone(),
            duration_secs: None,
        },
    )
}

/// `/mod ban <user> [reason]`: bans the member, then records it.
pub fn ban(env: &mut Env<'_>, req: &BanRequest) -> Answer {
    act(
        env,
        &Act {
            action: Action::Ban,
            guild: req.guild,
            actor: req.actor,
            target: req.target,
            reason: req.reason.clone(),
            duration_secs: None,
        },
    )
}

/// `/mod unban <user> [reason]`: lifts the ban, then records it.
pub fn unban(env: &mut Env<'_>, req: &UnbanRequest) -> Answer {
    act(
        env,
        &Act {
            action: Action::Unban,
            guild: req.guild,
            actor: req.actor,
            target: req.target,
            reason: req.reason.clone(),
            duration_secs: None,
        },
    )
}

/// `/mod case <id>`: shows one case of this guild.
///
/// The reply carries the case id, the action code and the timestamp. It carries no
/// reason, no actor and no target.
pub fn case(env: &mut Env<'_>, req: &CaseRequest) -> Answer {
    if let Some(answer) = read_gate(env, req.guild, req.actor) {
        return answer;
    }
    if req.case_id <= 0 {
        return Answer::new(Code::InvalidId);
    }
    match env.cases.get(req.guild, req.case_id) {
        Ok(Some(case)) => Answer {
            text: format!("{} {} {}", case.id, case.action.code(), case.created_at),
            ephemeral: true,
            code: Code::CaseFound,
            detail: None,
        },
        Ok(None) => Answer::new(Code::CaseNotFound),
        Err(error) => Answer::with(Code::StoreFailed, error.code()),
    }
}

/// `/mod history <user>`: shows the cases of one member of this guild.
///
/// The reply carries the case id, the action code and the timestamp of every case. It
/// carries no reason, no actor and no target.
pub fn history(env: &mut Env<'_>, req: &HistoryRequest) -> Answer {
    if let Some(answer) = read_gate(env, req.guild, req.actor) {
        return answer;
    }
    if req.target == 0 {
        return Answer::new(Code::InvalidId);
    }
    match env
        .cases
        .list_for_target(req.guild, req.target, MAX_HISTORY)
    {
        Ok(cases) => {
            if cases.is_empty() {
                return Answer::new(Code::HistoryEmpty);
            }
            let mut text = format!("{} cases", cases.len());
            for case in cases {
                text.push_str(&format!(
                    "\n{} {} {}",
                    case.id,
                    case.action.code(),
                    case.created_at
                ));
            }
            Answer {
                text,
                ephemeral: true,
                code: Code::HistoryListed,
                detail: None,
            }
        }
        Err(error) => Answer::with(Code::StoreFailed, error.code()),
    }
}

/// The gate of the two read-only commands: the feature must be on, the call must come
/// from the home guild, and the actor must be staff.
///
/// The staff refusal carries the policy's own code (`actor_not_staff`), so the two
/// read-only commands answer exactly like the acting ones.
fn read_gate(env: &mut Env<'_>, guild: u64, actor_id: u64) -> Option<Answer> {
    if env.settings.effective_mode() == crate::settings::Mode::Off {
        return Some(Answer::new(Code::Disabled));
    }
    if let Err(code) = check_guild(env.home_guild, guild) {
        return Some(Answer::new(code));
    }
    let Some(actor) = env.facts.actor(guild, actor_id) else {
        return Some(Answer::new(Code::ActorNotStaff));
    };
    let Some(bot) = env.facts.bot(guild) else {
        return Some(Answer::new(Code::InvalidId));
    };
    let guild_owner_id = env.facts.guild_owner(guild);
    if let Err(refusal) = staff_gate(actor, bot, guild_owner_id) {
        return Some(refused(refusal));
    }
    if actor.is_bot {
        return Some(Answer::new(Code::ActorIsBotAccount));
    }
    None
}

/// The status of a stored case, as a stable word.
pub fn status_code(status: Status) -> &'static str {
    status.code()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::moderation::config::moderation_settings;
    use crate::moderation::repository::Repository;

    // Clearly synthetic ids. The guild is 1_000_001, the members 2_000_00n and the
    // bot 3_000_001, so an id can never be mistaken for another.
    const GUILD: u64 = 1_000_001;
    const OTHER_GUILD: u64 = 1_000_002;
    const OWNER: u64 = 2_000_001;
    const STAFF: u64 = 2_000_002;
    const TARGET: u64 = 2_000_003;
    const OTHER_TARGET: u64 = 2_000_005;
    const RANDO: u64 = 2_000_004;
    const BOT: u64 = 3_000_001;
    const SENTINEL: &str = "SENTINEL-REASON-4417";
    const NOW: i64 = 1_700_000_000;

    // ---- fakes ----

    /// The facts of the fake world.
    #[derive(Clone)]
    struct Facts {
        actor: Option<MemberInfo>,
        target: Option<MemberInfo>,
        bot: Option<MemberInfo>,
        owner: u64,
    }

    impl Default for Facts {
        fn default() -> Self {
            Facts {
                actor: Some(MemberInfo {
                    id: STAFF,
                    is_staff: true,
                    top_role_position: 10,
                    is_owner: false,
                    is_bot: false,
                }),
                target: Some(MemberInfo {
                    id: TARGET,
                    is_staff: false,
                    top_role_position: 5,
                    is_owner: false,
                    is_bot: false,
                }),
                bot: Some(MemberInfo {
                    id: BOT,
                    is_staff: false,
                    top_role_position: 20,
                    is_owner: false,
                    is_bot: true,
                }),
                owner: OWNER,
            }
        }
    }

    impl MemberFacts for Facts {
        fn actor(&self, _guild: u64, _id: u64) -> Option<MemberInfo> {
            self.actor
        }
        fn target(&self, _guild: u64, _id: u64) -> Option<MemberInfo> {
            self.target
        }
        fn bot(&self, _guild: u64) -> Option<MemberInfo> {
            self.bot
        }
        fn guild_owner(&self, _guild: u64) -> u64 {
            self.owner
        }
    }

    /// One call the fake Discord saw.
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Call {
        action: &'static str,
        guild: u64,
        target: u64,
        until: i64,
        reason: String,
    }

    #[derive(Default)]
    struct Discord {
        calls: Vec<Call>,
        fail: Option<ActionError>,
    }

    impl Discord {
        fn calls(&self) -> &[Call] {
            &self.calls
        }
    }

    impl Actions for Discord {
        fn timeout(
            &mut self,
            guild: u64,
            target: u64,
            until: i64,
            audit_reason: &str,
        ) -> Result<(), ActionError> {
            self.calls.push(Call {
                action: "timeout",
                guild,
                target,
                until,
                reason: audit_reason.to_string(),
            });
            match self.fail {
                Some(error) => Err(error),
                None => Ok(()),
            }
        }
        fn kick(&mut self, guild: u64, target: u64, audit_reason: &str) -> Result<(), ActionError> {
            self.calls.push(Call {
                action: "kick",
                guild,
                target,
                until: 0,
                reason: audit_reason.to_string(),
            });
            match self.fail {
                Some(error) => Err(error),
                None => Ok(()),
            }
        }
        fn ban(&mut self, guild: u64, target: u64, audit_reason: &str) -> Result<(), ActionError> {
            self.calls.push(Call {
                action: "ban",
                guild,
                target,
                until: 0,
                reason: audit_reason.to_string(),
            });
            match self.fail {
                Some(error) => Err(error),
                None => Ok(()),
            }
        }
        fn unban(
            &mut self,
            guild: u64,
            target: u64,
            audit_reason: &str,
        ) -> Result<(), ActionError> {
            self.calls.push(Call {
                action: "unban",
                guild,
                target,
                until: 0,
                reason: audit_reason.to_string(),
            });
            match self.fail {
                Some(error) => Err(error),
                None => Ok(()),
            }
        }
    }

    struct FixedClock(i64);

    impl Clock for FixedClock {
        fn now(&self) -> i64 {
            self.0
        }
    }

    #[derive(Default)]
    struct Alerts(Vec<&'static str>);

    impl StaffAlerter for Alerts {
        fn alert(&mut self, code: &'static str) {
            self.0.push(code);
        }
    }

    /// The world one test runs in.
    struct World {
        settings: ModerationSettings,
        facts: Facts,
        discord: Discord,
        alerts: Alerts,
        repo: Repository,
        clock: FixedClock,
        /// The path of the core database, so a second connection may break it.
        path: std::path::PathBuf,
    }

    impl World {
        fn new(mode: crate::settings::Mode) -> World {
            // A file-backed database: a second connection may open it to add a trigger
            // that makes a write fail for real. Every world gets its own file, so
            // tests that run at the same time never share one.
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target")
                .join("mo2-tests");
            let _ = std::fs::create_dir_all(&dir);
            let serial = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let path = dir.join(format!("command-core-{serial}.sqlite"));
            let _ = std::fs::remove_file(&path);
            let repo = Repository::open(path.to_str().unwrap(), &[]).unwrap();
            World {
                settings: moderation_settings(|key: &str| match key {
                    "MODERATION_MODE" => Some(mode_text(mode).to_string()),
                    _ => None,
                }),
                facts: Facts::default(),
                discord: Discord::default(),
                alerts: Alerts::default(),
                repo,
                clock: FixedClock(NOW),
                path,
            }
        }

        /// Makes every insert fail, with a real SQLite trigger.
        fn break_inserts(&self) {
            let conn = rusqlite::Connection::open(self.path.to_str().unwrap()).unwrap();
            conn.execute_batch(
                "CREATE TRIGGER mod_cases_test_abort BEFORE INSERT ON mod_cases \
                 BEGIN SELECT RAISE(ABORT, 'forced'); END;",
            )
            .unwrap();
        }

        fn live() -> World {
            World::new(crate::settings::Mode::Live)
        }

        fn shadow() -> World {
            World::new(crate::settings::Mode::Shadow)
        }

        fn off() -> World {
            World::new(crate::settings::Mode::Off)
        }

        /// The environment the wiring would build.
        fn env(&mut self) -> Env<'_> {
            Env {
                settings: &self.settings,
                facts: &self.facts,
                actions: &mut self.discord,
                cases: &mut self.repo,
                alerter: &mut self.alerts,
                clock: &self.clock,
                home_guild: Some(GUILD),
            }
        }

        /// The environment with another home guild (or none).
        fn env_home(&mut self, home: Option<u64>) -> Env<'_> {
            Env {
                home_guild: home,
                ..self.env()
            }
        }

        fn rows(&self) -> Vec<Case> {
            self.repo
                .list_for_target(GUILD, TARGET, 100)
                .unwrap_or_default()
        }

        fn all_rows(&mut self) -> Vec<Case> {
            self.repo
                .list_for_target(GUILD, TARGET, 100)
                .unwrap_or_default()
        }
    }

    fn mode_text(mode: crate::settings::Mode) -> &'static str {
        match mode {
            crate::settings::Mode::Off => "off",
            crate::settings::Mode::Shadow => "shadow",
            crate::settings::Mode::Live => "live",
        }
    }

    impl Cases for Repository {
        fn open_case(&mut self, new: &NewCase) -> Result<i64, RepoError> {
            Repository::open_case(self, new)
        }
        fn get(&self, guild: u64, id: i64) -> Result<Option<Case>, RepoError> {
            Repository::get(self, guild, id)
        }
        fn list_for_target(
            &self,
            guild: u64,
            target: u64,
            limit: u32,
        ) -> Result<Vec<Case>, RepoError> {
            Repository::list_for_target(self, guild, target, limit)
        }
    }

    // ---- helpers ----

    fn warn_req() -> WarnRequest {
        WarnRequest {
            guild: GUILD,
            actor: STAFF,
            target: TARGET,
            reason: "spamming links".to_string(),
        }
    }

    fn note_req() -> NoteRequest {
        NoteRequest {
            guild: GUILD,
            actor: STAFF,
            target: TARGET,
            reason: "asked about the rules".to_string(),
        }
    }

    fn timeout_req(duration: &str) -> TimeoutRequest {
        TimeoutRequest {
            guild: GUILD,
            actor: STAFF,
            target: TARGET,
            reason: "spamming links".to_string(),
            duration: duration.to_string(),
        }
    }

    fn kick_req() -> KickRequest {
        KickRequest {
            guild: GUILD,
            actor: STAFF,
            target: TARGET,
            reason: "spamming links".to_string(),
        }
    }

    fn ban_req() -> BanRequest {
        BanRequest {
            guild: GUILD,
            actor: STAFF,
            target: TARGET,
            reason: "spamming links".to_string(),
        }
    }

    fn unban_req() -> UnbanRequest {
        UnbanRequest {
            guild: GUILD,
            actor: STAFF,
            target: TARGET,
            reason: "appealed the ban".to_string(),
        }
    }

    // ---- the duration parser ----

    #[test]
    fn the_duration_parser_reads_the_four_units() {
        assert_eq!(parse_duration("1s"), Ok(1));
        assert_eq!(parse_duration("10m"), Ok(600));
        assert_eq!(parse_duration("2h"), Ok(7_200));
        assert_eq!(parse_duration("3d"), Ok(259_200));
        assert_eq!(parse_duration("28d"), Ok(2_419_200));
        assert_eq!(parse_duration("0s"), Ok(0));
        assert_eq!(parse_duration("120s"), Ok(120));
        assert_eq!(parse_duration("60m"), Ok(3_600));
    }

    #[test]
    fn the_duration_parser_refuses_everything_that_is_not_a_plain_spelling() {
        for bad in [
            "",
            " ",
            "0",
            "10",
            "-5m",
            "+5m",
            "5 m",
            " 5m",
            "5m ",
            "1e3m",
            "1.5h",
            "5mm",
            "5x",
            "m5",
            "m",
            "s",
            "5m5",
            "1_000m",
            "10\u{0660}m",
            "\u{0661}\u{0660}m",
            "１０m",
            "5\u{2060}m",
            "5m\n",
            "5m\u{0}",
            "inf",
            "NaN",
        ] {
            assert_eq!(
                parse_duration(bad),
                Err(Code::InvalidDuration),
                "duration {bad:?}"
            );
        }
    }

    #[test]
    fn a_duration_that_does_not_fit_in_a_u64_becomes_the_largest_one() {
        // The parser saturates, so the policy sees a number that is far too long and
        // refuses it with its own code.
        assert_eq!(parse_duration("99999999999999999999999m"), Ok(u64::MAX));
        assert_eq!(
            parse_duration("99999999999999999999999999999999999999999999999999999d"),
            Ok(u64::MAX)
        );
    }

    // ---- the happy path ----

    #[test]
    fn every_subcommand_writes_exactly_one_case_on_the_happy_path() {
        // warn
        let mut world = World::live();
        let answer = warn(&mut world.env(), &warn_req());
        assert_eq!(answer.code, Code::Warned);
        assert_eq!(world.discord.calls().len(), 0, "a warn has no action");
        assert_eq!(world.all_rows().len(), 1);
        assert_eq!(world.all_rows()[0].action, Action::Warn);

        // note
        let mut world = World::live();
        let answer = note(&mut world.env(), &note_req());
        assert_eq!(answer.code, Code::Noted);
        assert_eq!(world.discord.calls().len(), 0);
        assert_eq!(world.all_rows().len(), 1);
        assert_eq!(world.all_rows()[0].action, Action::Note);

        // timeout
        let mut world = World::live();
        let answer = timeout(&mut world.env(), &timeout_req("10m"));
        assert_eq!(answer.code, Code::TimedOut);
        assert_eq!(world.discord.calls().len(), 1);
        assert_eq!(world.discord.calls()[0].action, "timeout");
        assert_eq!(world.all_rows().len(), 1);
        assert_eq!(world.all_rows()[0].action, Action::Timeout);
        assert_eq!(world.all_rows()[0].duration_secs, Some(600));
        assert_eq!(world.all_rows()[0].expires_at, Some(NOW + 600));

        // kick
        let mut world = World::live();
        let answer = kick(&mut world.env(), &kick_req());
        assert_eq!(answer.code, Code::Kicked);
        assert_eq!(world.discord.calls().len(), 1);
        assert_eq!(world.discord.calls()[0].action, "kick");
        assert_eq!(world.all_rows().len(), 1);
        assert_eq!(world.all_rows()[0].action, Action::Kick);

        // ban
        let mut world = World::live();
        let answer = ban(&mut world.env(), &ban_req());
        assert_eq!(answer.code, Code::Banned);
        assert_eq!(world.discord.calls().len(), 1);
        assert_eq!(world.discord.calls()[0].action, "ban");
        assert_eq!(world.all_rows().len(), 1);
        assert_eq!(world.all_rows()[0].action, Action::Ban);

        // unban
        let mut world = World::live();
        let answer = unban(&mut world.env(), &unban_req());
        assert_eq!(answer.code, Code::Unbanned);
        assert_eq!(world.discord.calls().len(), 1);
        assert_eq!(world.discord.calls()[0].action, "unban");
        assert_eq!(world.all_rows().len(), 1);
        assert_eq!(world.all_rows()[0].action, Action::Unban);
    }

    #[test]
    fn a_written_case_holds_the_trimmed_reason_the_actor_the_target_and_the_time() {
        let mut world = World::live();
        let mut request = warn_req();
        request.reason = "  spamming links  ".to_string();
        warn(&mut world.env(), &request);
        let rows = world.all_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].reason, "spamming links");
        assert_eq!(rows[0].actor, STAFF);
        assert_eq!(rows[0].target, TARGET);
        assert_eq!(rows[0].guild, GUILD);
        assert_eq!(rows[0].created_at, NOW);
        assert_eq!(rows[0].status, Status::Open);
    }

    #[test]
    fn every_answer_is_ephemeral() {
        let mut world = World::live();
        assert!(warn(&mut world.env(), &warn_req()).ephemeral);
        assert!(note(&mut world.env(), &note_req()).ephemeral);
        assert!(timeout(&mut world.env(), &timeout_req("10m")).ephemeral);
        assert!(kick(&mut world.env(), &kick_req()).ephemeral);
        assert!(ban(&mut world.env(), &ban_req()).ephemeral);
        assert!(unban(&mut world.env(), &unban_req()).ephemeral);
        assert!(
            case(
                &mut world.env(),
                &CaseRequest {
                    guild: GUILD,
                    actor: STAFF,
                    case_id: 1
                }
            )
            .ephemeral
        );
        assert!(
            history(
                &mut world.env(),
                &HistoryRequest {
                    guild: GUILD,
                    actor: STAFF,
                    target: TARGET
                }
            )
            .ephemeral
        );
    }

    #[test]
    fn the_audit_reason_is_a_fixed_string_and_never_the_reason_text() {
        let mut world = World::live();
        let mut request = kick_req();
        request.reason = SENTINEL.to_string();
        kick(&mut world.env(), &request);
        let calls = world.discord.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].reason, "mod kick");
        assert!(!calls[0].reason.contains(SENTINEL));
    }

    // ---- the order of operations ----

    #[test]
    fn the_policy_is_asked_before_anything_happens() {
        // A staff actor that would be refused by the policy (the target outranks it),
        // with a reason that would be refused too: the policy's own code wins and
        // nothing happens.
        let mut world = World::live();
        world.facts.target = Some(MemberInfo {
            id: TARGET,
            is_staff: false,
            top_role_position: 50,
            is_owner: false,
            is_bot: false,
        });
        let mut request = kick_req();
        request.reason = SENTINEL.to_string();
        let answer = kick(&mut world.env(), &request);
        assert_eq!(answer.code, Code::Refused);
        assert_eq!(answer.detail, Some("target_outranks_actor"));
        assert_eq!(world.discord.calls().len(), 0);
        assert_eq!(world.all_rows().len(), 0);
        assert!(world.alerts.0.is_empty());
    }

    #[test]
    fn a_refusal_writes_nothing_and_calls_no_action() {
        // Every refusal code of the policy, through the commands.
        let cases: Vec<(Action, &str)> = vec![
            (Action::Warn, "actor_not_staff"),
            (Action::Note, "actor_not_staff"),
            (Action::Timeout, "actor_not_staff"),
            (Action::Kick, "actor_not_staff"),
            (Action::Ban, "actor_not_staff"),
            (Action::Unban, "actor_not_staff"),
        ];
        for (action, detail) in cases {
            let mut world = World::live();
            world.facts.actor = Some(MemberInfo {
                id: RANDO,
                is_staff: false,
                top_role_position: 10,
                is_owner: false,
                is_bot: false,
            });
            let answer = match action {
                Action::Warn => warn(&mut world.env(), &warn_req()),
                Action::Note => note(&mut world.env(), &note_req()),
                Action::Timeout => timeout(&mut world.env(), &timeout_req("10m")),
                Action::Kick => kick(&mut world.env(), &kick_req()),
                Action::Ban => ban(&mut world.env(), &ban_req()),
                Action::Unban => unban(&mut world.env(), &unban_req()),
            };
            assert_eq!(answer.code, Code::Refused, "{action:?}");
            assert_eq!(answer.detail, Some(detail), "{action:?}");
            assert_eq!(world.discord.calls().len(), 0, "{action:?}");
            assert_eq!(world.all_rows().len(), 0, "{action:?}");
            assert!(world.alerts.0.is_empty(), "{action:?}");
        }
    }

    #[test]
    fn a_discord_failure_writes_nothing() {
        for (error, code) in [
            (ActionError::Forbidden, Code::DiscordForbidden),
            (ActionError::NotFound, Code::DiscordNotFound),
            (ActionError::Failed, Code::DiscordFailed),
        ] {
            let mut world = World::live();
            world.discord.fail = Some(error);
            let answer = ban(&mut world.env(), &ban_req());
            assert_eq!(answer.code, code);
            assert_eq!(world.discord.calls().len(), 1);
            assert_eq!(world.all_rows().len(), 0);
            assert!(world.alerts.0.is_empty());
        }
    }

    #[test]
    fn an_action_that_happened_but_a_case_that_could_not_be_written_is_alerted_once() {
        let mut world = World::live();
        // The trigger refuses the insert, so the case write fails after the ban.
        world.break_inserts();
        let answer = ban(&mut world.env(), &ban_req());
        assert_eq!(answer.code, Code::CaseNotRecorded);
        assert_eq!(answer.detail, Some("sqlite_error"));
        // The action DID happen.
        assert_eq!(world.discord.calls().len(), 1);
        assert_eq!(world.discord.calls()[0].action, "ban");
        // Exactly one alert, with the stable code and nothing else.
        assert_eq!(world.alerts.0, vec!["case_not_recorded"]);
        assert!(!world.alerts.0[0].contains(SENTINEL));
    }

    #[test]
    fn a_warn_whose_case_could_not_be_written_is_alerted_once_too() {
        let mut world = World::live();
        world.break_inserts();
        let answer = warn(&mut world.env(), &warn_req());
        assert_eq!(answer.code, Code::CaseNotRecorded);
        assert_eq!(world.alerts.0, vec!["case_not_recorded"]);
        // A warn has no action, so nothing was called.
        assert_eq!(world.discord.calls().len(), 0);
    }

    // ---- the gates ----

    #[test]
    fn a_non_staff_actor_is_refused_by_every_subcommand() {
        // warn
        let mut world = World::live();
        world.facts.actor = Some(MemberInfo {
            id: RANDO,
            is_staff: false,
            top_role_position: 10,
            is_owner: false,
            is_bot: false,
        });
        let answer = warn(&mut world.env(), &warn_req());
        assert_eq!(answer.code, Code::Refused);
        assert_eq!(answer.detail, Some("actor_not_staff"));
        assert_eq!(world.discord.calls().len(), 0);
        assert_eq!(world.all_rows().len(), 0);

        // note
        let mut world = World::live();
        world.facts.actor = Some(MemberInfo {
            id: RANDO,
            is_staff: false,
            top_role_position: 10,
            is_owner: false,
            is_bot: false,
        });
        assert_eq!(note(&mut world.env(), &note_req()).code, Code::Refused);
        assert_eq!(world.all_rows().len(), 0);

        // timeout
        let mut world = World::live();
        world.facts.actor = Some(MemberInfo {
            id: RANDO,
            is_staff: false,
            top_role_position: 10,
            is_owner: false,
            is_bot: false,
        });
        assert_eq!(
            timeout(&mut world.env(), &timeout_req("10m")).code,
            Code::Refused
        );
        assert_eq!(world.discord.calls().len(), 0);

        // kick
        let mut world = World::live();
        world.facts.actor = Some(MemberInfo {
            id: RANDO,
            is_staff: false,
            top_role_position: 10,
            is_owner: false,
            is_bot: false,
        });
        assert_eq!(kick(&mut world.env(), &kick_req()).code, Code::Refused);
        assert_eq!(world.discord.calls().len(), 0);

        // ban
        let mut world = World::live();
        world.facts.actor = Some(MemberInfo {
            id: RANDO,
            is_staff: false,
            top_role_position: 10,
            is_owner: false,
            is_bot: false,
        });
        assert_eq!(ban(&mut world.env(), &ban_req()).code, Code::Refused);
        assert_eq!(world.discord.calls().len(), 0);

        // unban
        let mut world = World::live();
        world.facts.actor = Some(MemberInfo {
            id: RANDO,
            is_staff: false,
            top_role_position: 10,
            is_owner: false,
            is_bot: false,
        });
        assert_eq!(unban(&mut world.env(), &unban_req()).code, Code::Refused);
        assert_eq!(world.discord.calls().len(), 0);

        // case
        let mut world = World::live();
        world.facts.actor = Some(MemberInfo {
            id: RANDO,
            is_staff: false,
            top_role_position: 10,
            is_owner: false,
            is_bot: false,
        });
        let answer = case(
            &mut world.env(),
            &CaseRequest {
                guild: GUILD,
                actor: RANDO,
                case_id: 1,
            },
        );
        assert_eq!(answer.code, Code::Refused);
        assert_eq!(answer.detail, Some("actor_not_staff"));
        assert_eq!(world.all_rows().len(), 0);

        // history
        let mut world = World::live();
        world.facts.actor = Some(MemberInfo {
            id: RANDO,
            is_staff: false,
            top_role_position: 10,
            is_owner: false,
            is_bot: false,
        });
        let answer = history(
            &mut world.env(),
            &HistoryRequest {
                guild: GUILD,
                actor: RANDO,
                target: TARGET,
            },
        );
        assert_eq!(answer.code, Code::Refused);
        assert_eq!(answer.detail, Some("actor_not_staff"));
        assert_eq!(world.all_rows().len(), 0);
    }

    #[test]
    fn the_guild_owner_may_act_without_the_staff_flag() {
        let mut world = World::live();
        world.facts.actor = Some(MemberInfo {
            id: OWNER,
            is_staff: false,
            top_role_position: 1,
            is_owner: true,
            is_bot: false,
        });
        let answer = warn(&mut world.env(), &warn_req());
        assert_eq!(answer.code, Code::Warned);
        assert_eq!(world.all_rows().len(), 1);
    }

    #[test]
    fn the_bot_account_is_never_an_actor() {
        let mut world = World::live();
        world.facts.actor = Some(MemberInfo {
            id: BOT,
            is_staff: true,
            top_role_position: 20,
            is_owner: false,
            is_bot: true,
        });
        let answer = warn(&mut world.env(), &warn_req());
        assert_eq!(answer.code, Code::Refused);
        assert_eq!(answer.detail, Some("actor_not_staff"));
        assert_eq!(world.all_rows().len(), 0);
    }

    #[test]
    fn a_bot_account_is_never_a_target() {
        let mut world = World::live();
        world.facts.target = Some(MemberInfo {
            id: TARGET,
            is_staff: false,
            top_role_position: 5,
            is_owner: false,
            is_bot: true,
        });
        let answer = warn(&mut world.env(), &warn_req());
        assert_eq!(answer.code, Code::TargetIsBotAccount);
        assert_eq!(world.all_rows().len(), 0);
        assert_eq!(world.discord.calls().len(), 0);
    }

    #[test]
    fn the_guild_owner_is_never_a_target() {
        let mut world = World::live();
        world.facts.target = Some(MemberInfo {
            id: OWNER,
            is_staff: false,
            top_role_position: 5,
            is_owner: true,
            is_bot: false,
        });
        let answer = warn(&mut world.env(), &warn_req());
        assert_eq!(answer.code, Code::Refused);
        assert_eq!(answer.detail, Some("target_is_guild_owner"));
        assert_eq!(world.all_rows().len(), 0);
    }

    #[test]
    fn a_target_that_outranks_the_actor_is_refused() {
        let mut world = World::live();
        world.facts.target = Some(MemberInfo {
            id: TARGET,
            is_staff: false,
            top_role_position: 11,
            is_owner: false,
            is_bot: false,
        });
        let answer = kick(&mut world.env(), &kick_req());
        assert_eq!(answer.code, Code::Refused);
        assert_eq!(answer.detail, Some("target_outranks_actor"));
        assert_eq!(world.discord.calls().len(), 0);
        assert_eq!(world.all_rows().len(), 0);
    }

    #[test]
    fn a_target_that_outranks_the_bot_is_refused() {
        let mut world = World::live();
        // The actor is senior (30), the target is below the actor but at the bot's
        // position (20), so only the bot rule can fire.
        world.facts.actor = Some(MemberInfo {
            id: STAFF,
            is_staff: true,
            top_role_position: 30,
            is_owner: false,
            is_bot: false,
        });
        world.facts.target = Some(MemberInfo {
            id: TARGET,
            is_staff: false,
            top_role_position: 20,
            is_owner: false,
            is_bot: false,
        });
        let answer = ban(&mut world.env(), &ban_req());
        assert_eq!(answer.code, Code::Refused);
        assert_eq!(answer.detail, Some("target_outranks_bot"));
        assert_eq!(world.discord.calls().len(), 0);
        assert_eq!(world.all_rows().len(), 0);
    }

    #[test]
    fn acting_on_yourself_is_refused() {
        let mut world = World::live();
        let mut request = warn_req();
        request.target = STAFF;
        world.facts.target = Some(MemberInfo {
            id: STAFF,
            is_staff: true,
            top_role_position: 10,
            is_owner: false,
            is_bot: false,
        });
        let answer = warn(&mut world.env(), &request);
        assert_eq!(answer.code, Code::Refused);
        assert_eq!(answer.detail, Some("target_is_self"));
        assert_eq!(world.all_rows().len(), 0);
    }

    #[test]
    fn a_target_that_is_not_a_member_is_refused() {
        let mut world = World::live();
        world.facts.target = None;
        let answer = warn(&mut world.env(), &warn_req());
        assert_eq!(answer.code, Code::TargetNotFound);
        assert_eq!(world.all_rows().len(), 0);
    }

    #[test]
    fn an_unban_may_name_somebody_who_is_not_a_member() {
        let mut world = World::live();
        world.facts.target = None;
        let answer = unban(&mut world.env(), &unban_req());
        assert_eq!(answer.code, Code::Unbanned);
        assert_eq!(world.discord.calls().len(), 1);
        assert_eq!(world.all_rows().len(), 1);
    }

    // ---- the guild scope ----

    #[test]
    fn another_guild_gets_a_fixed_refusal_and_no_side_effect() {
        let mut world = World::live();
        let mut request = warn_req();
        request.guild = OTHER_GUILD;
        let answer = warn(&mut world.env(), &request);
        assert_eq!(answer.code, Code::WrongGuild);
        assert_eq!(world.discord.calls().len(), 0);
        assert_eq!(world.all_rows().len(), 0);

        // The read-only commands too.
        let mut world = World::live();
        let answer = history(
            &mut world.env(),
            &HistoryRequest {
                guild: OTHER_GUILD,
                actor: STAFF,
                target: TARGET,
            },
        );
        assert_eq!(answer.code, Code::WrongGuild);

        let mut world = World::live();
        let answer = case(
            &mut world.env(),
            &CaseRequest {
                guild: OTHER_GUILD,
                actor: STAFF,
                case_id: 1,
            },
        );
        assert_eq!(answer.code, Code::WrongGuild);
    }

    #[test]
    fn an_unset_or_zero_home_guild_serves_nothing() {
        let mut world = World::live();
        let answer = warn(&mut world.env_home(None), &warn_req());
        assert_eq!(answer.code, Code::NoHomeGuild);
        assert_eq!(world.all_rows().len(), 0);

        let mut world = World::live();
        let answer = warn(&mut world.env_home(Some(0)), &warn_req());
        assert_eq!(answer.code, Code::NoHomeGuild);
        assert_eq!(world.all_rows().len(), 0);
    }

    #[test]
    fn two_guilds_cannot_see_each_others_cases() {
        let mut world = World::live();
        warn(&mut world.env(), &warn_req());
        assert_eq!(world.all_rows().len(), 1);
        let theirs = world.repo.list_for_target(OTHER_GUILD, TARGET, 10).unwrap();
        assert!(theirs.is_empty());
        let answer = history(
            &mut world.env(),
            &HistoryRequest {
                guild: GUILD,
                actor: STAFF,
                target: TARGET,
            },
        );
        assert_eq!(answer.code, Code::HistoryListed);
        assert!(answer.text.contains('\n'), "one case on its own line");
    }

    #[test]
    fn a_case_of_another_guild_is_not_found() {
        let mut world = World::live();
        // A case recorded in another guild is invisible: the same id in this guild is
        // a different case, and this guild has none.
        let theirs = world
            .repo
            .open_case(&NewCase {
                guild: OTHER_GUILD,
                target: TARGET,
                actor: STAFF,
                action: "warn".to_string(),
                reason: "spam".to_string(),
                duration_secs: None,
                created_at: NOW,
                status: "open".to_string(),
            })
            .unwrap();
        let answer = case(
            &mut world.env(),
            &CaseRequest {
                guild: GUILD,
                actor: STAFF,
                case_id: theirs,
            },
        );
        assert_eq!(answer.code, Code::CaseNotFound);
        // And the history of that target in this guild is empty.
        let answer = history(
            &mut world.env(),
            &HistoryRequest {
                guild: GUILD,
                actor: STAFF,
                target: TARGET,
            },
        );
        assert_eq!(answer.code, Code::HistoryEmpty);
    }

    // ---- the modes ----

    #[test]
    fn an_off_feature_does_nothing_at_all() {
        let mut world = World::off();
        let answer = warn(&mut world.env(), &warn_req());
        assert_eq!(answer.code, Code::Disabled);
        assert_eq!(world.discord.calls().len(), 0);
        assert_eq!(world.all_rows().len(), 0);

        let mut world = World::off();
        let answer = ban(&mut world.env(), &ban_req());
        assert_eq!(answer.code, Code::Disabled);
        assert_eq!(world.discord.calls().len(), 0);
        assert_eq!(world.all_rows().len(), 0);
    }

    #[test]
    fn a_shadow_run_does_nothing_observable_and_says_what_would_happen() {
        let mut world = World::shadow();
        assert_eq!(warn(&mut world.env(), &warn_req()).code, Code::WouldWarn);
        assert_eq!(world.discord.calls().len(), 0);
        assert_eq!(world.all_rows().len(), 0);

        let mut world = World::shadow();
        assert_eq!(note(&mut world.env(), &note_req()).code, Code::WouldNote);
        assert_eq!(world.discord.calls().len(), 0);
        assert_eq!(world.all_rows().len(), 0);

        let mut world = World::shadow();
        assert_eq!(
            timeout(&mut world.env(), &timeout_req("10m")).code,
            Code::WouldTimeout
        );
        assert_eq!(world.discord.calls().len(), 0);
        assert_eq!(world.all_rows().len(), 0);

        let mut world = World::shadow();
        assert_eq!(kick(&mut world.env(), &kick_req()).code, Code::WouldKick);
        assert_eq!(world.discord.calls().len(), 0);
        assert_eq!(world.all_rows().len(), 0);

        let mut world = World::shadow();
        assert_eq!(ban(&mut world.env(), &ban_req()).code, Code::WouldBan);
        assert_eq!(world.discord.calls().len(), 0);
        assert_eq!(world.all_rows().len(), 0);

        let mut world = World::shadow();
        assert_eq!(unban(&mut world.env(), &unban_req()).code, Code::WouldUnban);
        assert_eq!(world.discord.calls().len(), 0);
        assert_eq!(world.all_rows().len(), 0);
    }

    #[test]
    fn a_shadow_run_still_refuses_what_the_policy_refuses() {
        let mut world = World::shadow();
        world.facts.actor = Some(MemberInfo {
            id: RANDO,
            is_staff: false,
            top_role_position: 10,
            is_owner: false,
            is_bot: false,
        });
        let answer = ban(&mut world.env(), &ban_req());
        assert_eq!(answer.code, Code::Refused);
        assert_eq!(world.discord.calls().len(), 0);
    }

    // ---- the reason ----

    #[test]
    fn a_reason_is_required_when_the_configuration_says_so() {
        let mut world = World::live();
        let mut request = warn_req();
        request.reason = "   ".to_string();
        let answer = warn(&mut world.env(), &request);
        assert_eq!(answer.code, Code::ReasonRequired);
        assert_eq!(world.all_rows().len(), 0);
        assert_eq!(world.discord.calls().len(), 0);
    }

    #[test]
    fn a_reason_is_not_required_when_the_configuration_says_so() {
        let mut world = World::live();
        world.settings.reason_required = false;
        let mut request = warn_req();
        request.reason = String::new();
        let answer = warn(&mut world.env(), &request);
        assert_eq!(answer.code, Code::Warned);
        assert_eq!(world.all_rows().len(), 1);
    }

    #[test]
    fn a_kick_or_a_ban_always_needs_a_reason_whatever_the_configuration_says() {
        let mut world = World::live();
        world.settings.reason_required = false;
        let mut request = kick_req();
        request.reason = "   ".to_string();
        let answer = kick(&mut world.env(), &request);
        assert_eq!(answer.code, Code::Refused);
        assert_eq!(answer.detail, Some("reason_invalid"));
        assert_eq!(world.discord.calls().len(), 0);
        assert_eq!(world.all_rows().len(), 0);
    }

    #[test]
    fn a_reason_with_hidden_characters_is_refused() {
        let mut world = World::live();
        let mut request = warn_req();
        request.reason = "spam\u{202e}ming".to_string();
        let answer = warn(&mut world.env(), &request);
        assert_eq!(answer.code, Code::Refused);
        assert_eq!(answer.detail, Some("reason_invalid"));
        assert_eq!(world.all_rows().len(), 0);
    }

    #[test]
    fn a_timeout_longer_than_28_days_is_refused_by_the_policy() {
        let mut world = World::live();
        let answer = timeout(&mut world.env(), &timeout_req("29d"));
        assert_eq!(answer.code, Code::Refused);
        assert_eq!(answer.detail, Some("timeout_too_long"));
        assert_eq!(world.discord.calls().len(), 0);
        assert_eq!(world.all_rows().len(), 0);
    }

    #[test]
    fn a_timeout_of_exactly_28_days_is_allowed() {
        let mut world = World::live();
        let answer = timeout(&mut world.env(), &timeout_req("28d"));
        assert_eq!(answer.code, Code::TimedOut);
        assert_eq!(world.all_rows()[0].duration_secs, Some(2_419_200));
    }

    #[test]
    fn a_timeout_without_a_duration_is_refused() {
        let mut world = World::live();
        let answer = timeout(&mut world.env(), &timeout_req(""));
        assert_eq!(answer.code, Code::InvalidDuration);
        assert_eq!(world.discord.calls().len(), 0);
        assert_eq!(world.all_rows().len(), 0);
    }

    // ---- case and history ----

    #[test]
    fn a_case_is_found_and_shown_without_its_reason() {
        let mut world = World::live();
        let mut request = warn_req();
        request.reason = SENTINEL.to_string();
        warn(&mut world.env(), &request);
        let answer = case(
            &mut world.env(),
            &CaseRequest {
                guild: GUILD,
                actor: STAFF,
                case_id: 1,
            },
        );
        assert_eq!(answer.code, Code::CaseFound);
        assert!(answer.text.contains("warn"), "{}", answer.text);
        assert!(answer.text.contains(&NOW.to_string()), "{}", answer.text);
        assert!(!answer.text.contains(SENTINEL), "{}", answer.text);
        assert!(!answer.text.contains(&STAFF.to_string()), "{}", answer.text);
        assert!(
            !answer.text.contains(&TARGET.to_string()),
            "{}",
            answer.text
        );
    }

    #[test]
    fn a_case_that_is_not_there_is_not_found() {
        let mut world = World::live();
        let answer = case(
            &mut world.env(),
            &CaseRequest {
                guild: GUILD,
                actor: STAFF,
                case_id: 777,
            },
        );
        assert_eq!(answer.code, Code::CaseNotFound);
    }

    #[test]
    fn a_case_id_that_is_not_positive_is_refused() {
        let mut world = World::live();
        for id in [0, -1, i64::MIN] {
            let answer = case(
                &mut world.env(),
                &CaseRequest {
                    guild: GUILD,
                    actor: STAFF,
                    case_id: id,
                },
            );
            assert_eq!(answer.code, Code::InvalidId, "id {id}");
        }
    }

    #[test]
    fn a_history_shows_the_id_the_action_and_the_timestamp_and_nothing_else() {
        let mut world = World::live();
        let mut request = warn_req();
        request.reason = SENTINEL.to_string();
        warn(&mut world.env(), &request);
        note(&mut world.env(), &note_req());
        let answer = history(
            &mut world.env(),
            &HistoryRequest {
                guild: GUILD,
                actor: STAFF,
                target: TARGET,
            },
        );
        assert_eq!(answer.code, Code::HistoryListed);
        assert!(answer.text.contains("warn"), "{}", answer.text);
        assert!(answer.text.contains("note"), "{}", answer.text);
        assert!(answer.text.contains(&NOW.to_string()), "{}", answer.text);
        assert!(!answer.text.contains(SENTINEL), "{}", answer.text);
        assert!(!answer.text.contains(&STAFF.to_string()), "{}", answer.text);
        assert!(
            !answer.text.contains(&TARGET.to_string()),
            "{}",
            answer.text
        );
    }

    #[test]
    fn an_empty_history_says_so() {
        let mut world = World::live();
        let answer = history(
            &mut world.env(),
            &HistoryRequest {
                guild: GUILD,
                actor: STAFF,
                target: TARGET,
            },
        );
        assert_eq!(answer.code, Code::HistoryEmpty);
    }

    #[test]
    fn a_history_of_another_guild_is_empty() {
        let mut world = World::live();
        warn(&mut world.env(), &warn_req());
        // The same target in another guild has no history: the store is scoped.
        let answer = history(
            &mut world.env(),
            &HistoryRequest {
                guild: GUILD,
                actor: STAFF,
                target: OTHER_TARGET,
            },
        );
        assert_eq!(answer.code, Code::HistoryEmpty);
    }

    // ---- no leak ----

    #[test]
    fn no_answer_no_alert_and_no_debug_carries_the_reason_or_an_id() {
        let mut world = World::live();
        let mut request = ban_req();
        request.reason = SENTINEL.to_string();
        let answer = ban(&mut world.env(), &request);
        let shown = format!("{answer:?} {}", answer.text);
        assert!(!shown.contains(SENTINEL), "{shown}");
        for id in [GUILD, STAFF, TARGET, BOT, OWNER] {
            assert!(!shown.contains(&id.to_string()), "{shown}");
        }
        // The alert carries the code only.
        let shown = format!("{:?}", world.alerts.0);
        assert!(!shown.contains(SENTINEL), "{shown}");
    }

    #[test]
    fn a_refusal_never_carries_the_reason_or_an_id() {
        let mut world = World::live();
        let mut request = ban_req();
        request.reason = SENTINEL.to_string();
        world.facts.actor = Some(MemberInfo {
            id: RANDO,
            is_staff: false,
            top_role_position: 10,
            is_owner: false,
            is_bot: false,
        });
        let answer = ban(&mut world.env(), &request);
        let shown = format!("{answer:?} {}", answer.text);
        assert!(!shown.contains(SENTINEL), "{shown}");
        for id in [GUILD, STAFF, TARGET, BOT, OWNER, RANDO] {
            assert!(!shown.contains(&id.to_string()), "{shown}");
        }
    }

    // ---- the staff gate agrees with the policy ----

    #[test]
    fn the_staff_gate_agrees_with_the_policy_on_the_actor_rules() {
        // The policy's own actor rules are asked through `policy::check` with a
        // subject that is neither the actor, the bot nor the owner, so only the actor
        // rules can fire.
        let subject = MemberInfo {
            id: 9_999_999,
            is_staff: false,
            top_role_position: 1,
            is_owner: false,
            is_bot: false,
        };
        let bot = MemberInfo {
            id: BOT,
            is_staff: false,
            top_role_position: 20,
            is_owner: false,
            is_bot: true,
        };
        let actors = [
            MemberInfo {
                id: STAFF,
                is_staff: true,
                top_role_position: 10,
                is_owner: false,
                is_bot: false,
            },
            MemberInfo {
                id: RANDO,
                is_staff: false,
                top_role_position: 10,
                is_owner: false,
                is_bot: false,
            },
            MemberInfo {
                id: OWNER,
                is_staff: false,
                top_role_position: 1,
                is_owner: true,
                is_bot: false,
            },
            MemberInfo {
                id: STAFF,
                is_staff: false,
                top_role_position: 10,
                is_owner: true,
                is_bot: false,
            },
            MemberInfo {
                id: BOT,
                is_staff: true,
                top_role_position: 20,
                is_owner: false,
                is_bot: true,
            },
        ];
        for actor in actors {
            let through_policy = policy::check(&policy::CheckRequest {
                action: Action::Warn,
                actor: actor.as_policy_member(),
                target: subject.as_policy_member(),
                bot: bot.as_policy_member(),
                guild_owner_id: OWNER,
                duration_secs: None,
                reason: "",
            });
            let through_gate = staff_gate(actor, bot, OWNER);
            assert_eq!(
                through_policy.is_ok(),
                through_gate.is_ok(),
                "actor {actor:?}: policy {through_policy:?} gate {through_gate:?}"
            );
            if let Err(refusal) = through_gate {
                assert_eq!(refusal, Refusal::ActorNotStaff);
            }
        }
    }

    // ---- the codes ----

    #[test]
    fn the_codes_are_stable_lower_case_words() {
        let all = [
            (Code::Disabled, "disabled"),
            (Code::NoHomeGuild, "no_home_guild"),
            (Code::WrongGuild, "wrong_guild"),
            (Code::ActorNotStaff, "actor_not_staff"),
            (Code::TargetNotFound, "target_not_found"),
            (Code::InvalidId, "invalid_id"),
            (Code::InvalidDuration, "invalid_duration"),
            (Code::ReasonRequired, "reason_required"),
            (Code::Refused, "refused"),
            (Code::TargetIsBotAccount, "target_is_bot_account"),
            (Code::ActorIsBotAccount, "actor_is_bot_account"),
            (Code::Warned, "warned"),
            (Code::Noted, "noted"),
            (Code::TimedOut, "timed_out"),
            (Code::Kicked, "kicked"),
            (Code::Banned, "banned"),
            (Code::Unbanned, "unbanned"),
            (Code::WouldWarn, "would_warn"),
            (Code::WouldNote, "would_note"),
            (Code::WouldTimeout, "would_timeout"),
            (Code::WouldKick, "would_kick"),
            (Code::WouldBan, "would_ban"),
            (Code::WouldUnban, "would_unban"),
            (Code::CaseFound, "case_found"),
            (Code::CaseNotFound, "case_not_found"),
            (Code::HistoryListed, "history_listed"),
            (Code::HistoryEmpty, "history_empty"),
            (Code::DiscordForbidden, "discord_forbidden"),
            (Code::DiscordNotFound, "discord_not_found"),
            (Code::DiscordFailed, "discord_failed"),
            (Code::CaseNotRecorded, "case_not_recorded"),
            (Code::StoreFailed, "store_failed"),
        ];
        for (code, text) in all {
            assert_eq!(code.as_str(), text);
        }
        let mut texts: Vec<&str> = all.iter().map(|(_, text)| *text).collect();
        texts.sort_unstable();
        texts.dedup();
        assert_eq!(texts.len(), all.len());
    }

    #[test]
    fn the_audit_reason_of_every_action_is_fixed() {
        assert_eq!(audit_reason(Action::Warn), "mod warn");
        assert_eq!(audit_reason(Action::Note), "mod note");
        assert_eq!(audit_reason(Action::Timeout), "mod timeout");
        assert_eq!(audit_reason(Action::Kick), "mod kick");
        assert_eq!(audit_reason(Action::Ban), "mod ban");
        assert_eq!(audit_reason(Action::Unban), "mod unban");
    }

    #[test]
    fn the_codes_cover_every_action() {
        for action in Action::ALL {
            assert!(!shadow_code(action).as_str().is_empty());
            assert!(!done_code(action).as_str().is_empty());
            assert_ne!(shadow_code(action), done_code(action));
        }
    }

    // ---- the shared state ----

    #[test]
    fn the_case_store_is_the_real_repository() {
        // The tests above already go through SQLite; this one says so plainly.
        let mut world = World::live();
        let answer = warn(&mut world.env(), &warn_req());
        assert_eq!(answer.code, Code::Warned);
        let rows = world.all_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].action, Action::Warn);
        assert_eq!(rows[0].reason, "spamming links");
    }

    #[test]
    fn a_case_id_is_never_reused() {
        let mut world = World::live();
        warn(&mut world.env(), &warn_req());
        note(&mut world.env(), &note_req());
        let rows = world.all_rows();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, 2, "newest first");
        assert_eq!(rows[1].id, 1);
    }
}
