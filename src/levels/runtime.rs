//! Levels runtime (LV2): the layer between the pure policy, the XP store and Discord.
//!
//! One message event becomes at most one XP award; a level change becomes a reward-role plan
//! that is applied through [`RoleService`]. Every outside call sits behind a small trait so the
//! tests inject fakes. The decision logic stays in [`super::policy`]; this file holds no
//! serenity type, reads no clock and draws no randomness itself: `now` comes from [`Clock`] and
//! the roll from [`Rng`].
//!
//! ## What "level" means in the store
//!
//! `xp_members.level` is the level whose reward roles were last SETTLED (see
//! [`super::repository`]). The level a member has reached is always derived from the XP. After
//! every award in live mode the runtime plans from the settled level to the reached level, so
//! anything still owed (a deferred, failed or shadow-period reward) is retried by the next
//! award. The retry is derived from that stored state, never from a "last error".
//!
//! ## Modes
//!
//! `off` is inert. `shadow` stores XP and nothing else: no role call, no post, no alert from
//! the reward path. `live` also applies the reward plan and posts the level-up message.
//!
//! Errors, alerts and `Debug` output carry stable codes and counts only: no id, no name and no
//! message text. The message event has no content field at all.
//!
//! ## One member at a time
//!
//! [`Runtime::on_message`] and [`Runtime::remove_xp`] each hold the member's [`MemberLocks`]
//! lock for the whole call, reconcile included, so two level operations on one member never
//! interleave their Discord role writes (LV-D1). The same lock is what lets an erasure win over
//! an award in flight (LV-D2). The store `Mutex` is a different, short lock and is never held
//! across an await.

use super::config::LevelsSettings;
use super::policy::{self, RewardRequest, XpState};
use super::repository::{
    AwardWrite, Expected, LeaderEntry, RemoveWrite, RepoError, Repository, SettleWrite,
    MAX_PAGE_SIZE,
};
use crate::privacy_scope::{self, ChannelFacts, LogDecision, Scope};
use crate::roles::eligibility::DenyReason;
use crate::roles::grant::RoleOutcome;
use crate::settings::Mode;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

/// A boxed future, so the traits below need no serenity dependency.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// How many times a lost compare-and-swap is retried before the call gives up.
pub const MAX_CAS_ATTEMPTS: u32 = 5;
/// The most leaderboard rows one ranking scan reads.
pub const MAX_RANKING_SCAN: usize = 1_000;

/// Above this many tracked members, [`MemberLocks::lock`] first forgets the idle ones.
const LOCK_PRUNE_ABOVE: usize = 1_024;

/// The registry's map: one shared async lock per `(guild, user)`.
type MemberSlots = HashMap<(u64, u64), Arc<AsyncMutex<()>>>;

/// One async lock per `(guild, user)`: the unit of serialization for everything that changes a
/// member's XP, settled level or reward roles.
///
/// [`Runtime::on_message`] and [`Runtime::remove_xp`] take it for their whole run. The wiring
/// that handles a ban ([`super::retention::forget_all`]) and a privacy erasure
/// ([`Repository::forget`]) must take the SAME lock, from the SAME `MemberLocks` value the
/// runtime uses, and hold it across the delete. Then an erasure either runs before a message
/// starts (and the message's member lookup fails closed for a non-member) or after the
/// award finished (and deletes what it wrote); it can never land in the middle of one.
///
/// What it does NOT cover: it is process-local, so a second process writing the same database
/// is not excluded (the compare-and-swap writes and the retry in `on_message` are the defence
/// there); and it is not a durable tombstone, so a message that starts after the lock is
/// released still depends on `MemberSource::is_bot` failing for a member who is gone.
///
/// The lock is not reentrant. Do not call `on_message` or `remove_xp` while holding a guard for
/// the same member: the call waits for the guard you hold and never returns.
#[derive(Debug, Default)]
pub struct MemberLocks {
    slots: Mutex<MemberSlots>,
}

/// Held while a member's level operation (or an erasure) runs. Dropping it releases the member.
#[derive(Debug)]
#[must_use = "the member is only locked while the guard is alive"]
pub struct MemberGuard {
    _held: OwnedMutexGuard<()>,
}

impl MemberLocks {
    /// A new, empty registry. Use one per process, shared by the runtime and the erasure paths.
    pub fn new() -> Self {
        Self::default()
    }

    /// Waits for, then holds, the lock of one member. Other members are never delayed by it.
    ///
    /// Waiters are served in arrival order. A waiter that is dropped (cancelled) leaves nothing
    /// locked behind.
    pub async fn lock(&self, guild: u64, user: u64) -> MemberGuard {
        let slot = {
            // The map is only ever replaced whole-entry, so a poisoned lock is still consistent.
            let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
            if slots.len() > LOCK_PRUNE_ABOVE {
                // An entry only the map points at has no holder and no waiter.
                slots.retain(|_, slot| Arc::strong_count(slot) > 1);
            }
            Arc::clone(slots.entry((guild, user)).or_default())
        };
        // The std lock above is released here; only the async lock is held across the await.
        MemberGuard {
            _held: slot.lock_owned().await,
        }
    }

    /// Number of members currently tracked.
    #[cfg(test)]
    fn tracked(&self) -> usize {
        self.slots.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

/// Alert code: a reward role could not be granted.
pub const ALERT_ROLE_GRANT_FAILED: &str = "levels_role_grant_failed";
/// Alert code: a reward role could not be revoked.
pub const ALERT_ROLE_REVOKE_FAILED: &str = "levels_role_revoke_failed";
/// Alert code: the role service refused a reward role for a reason that will not clear.
pub const ALERT_ROLE_DENIED: &str = "levels_role_denied";
/// Alert code: a reward role is protected and was skipped.
pub const ALERT_REWARD_PROTECTED: &str = "levels_reward_protected";
/// Alert code: a member or role lookup failed.
pub const ALERT_LOOKUP_FAILED: &str = "levels_lookup_failed";
/// Alert code: the level-up message could not be posted.
pub const ALERT_POST_FAILED: &str = "levels_post_failed";
/// Alert code: the XP store failed or held a corrupt row.
pub const ALERT_STORE_FAILED: &str = "levels_store_failed";

/// Stable reason codes. Never carries message text, a name or an id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeError {
    /// The feature is off (or its configuration was refused).
    Disabled,
    /// The call came from a guild other than the home guild, or no home guild is set.
    WrongGuild,
    /// A stored row could not be read back exactly.
    CorruptState,
    /// The XP store failed.
    StoreUnavailable,
    /// The write was refused as impossible (a zero id).
    InvalidInput,
    /// A member or role lookup failed, so the call failed closed.
    LookupFailed,
    /// Another writer kept winning the compare-and-swap.
    Contended,
    /// The member has no XP row.
    NoSuchMember,
    /// The amount to remove was zero.
    InvalidAmount,
}

impl RuntimeError {
    /// The stable machine code.
    pub fn code(&self) -> &'static str {
        match self {
            RuntimeError::Disabled => "disabled",
            RuntimeError::WrongGuild => "wrong_guild",
            RuntimeError::CorruptState => "corrupt_state",
            RuntimeError::StoreUnavailable => "store_unavailable",
            RuntimeError::InvalidInput => "invalid_input",
            RuntimeError::LookupFailed => "lookup_failed",
            RuntimeError::Contended => "contended",
            RuntimeError::NoSuchMember => "no_such_member",
            RuntimeError::InvalidAmount => "invalid_amount",
        }
    }
}

impl std::fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for RuntimeError {}

impl From<RepoError> for RuntimeError {
    fn from(e: RepoError) -> Self {
        match e {
            RepoError::CorruptRow => RuntimeError::CorruptState,
            RepoError::InvalidInput => RuntimeError::InvalidInput,
            RepoError::Storage(_) => RuntimeError::StoreUnavailable,
        }
    }
}

/// A failed member or role lookup. A failure is never an empty answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookupCode {
    /// The lookup could not be completed.
    Unavailable,
}

impl LookupCode {
    /// The stable machine code.
    pub fn code(&self) -> &'static str {
        "lookup_unavailable"
    }
}

/// What the runtime asks Discord about a member.
pub trait MemberSource: Send + Sync {
    /// Whether the user is a bot account.
    fn is_bot(&self, guild: u64, user: u64) -> BoxFuture<'_, Result<bool, LookupCode>>;
    /// Whether the user is still a member of the guild.
    fn is_member(&self, guild: u64, user: u64) -> BoxFuture<'_, Result<bool, LookupCode>>;
    /// The role ids the member holds.
    fn roles_held(&self, guild: u64, user: u64) -> BoxFuture<'_, Result<Vec<u64>, LookupCode>>;
}

/// What a role write did, as the runtime needs to know it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleStatus {
    /// The role was written.
    Done,
    /// The member already had (or lacked) the role; nothing was written.
    NoOp,
    /// The member is safeword-restricted for this role: the write is owed, not refused.
    Deferred,
    /// The role service refused the role for a reason that will not clear by itself.
    Denied(&'static str),
    /// The write failed.
    Failed(&'static str),
}

impl RoleStatus {
    /// The status of one outcome of the existing role grant executor
    /// ([`crate::roles::grant`]). A safeword denial is the one denial that is DEFERRED.
    pub fn from_outcome(outcome: RoleOutcome) -> RoleStatus {
        match outcome {
            RoleOutcome::Done => RoleStatus::Done,
            RoleOutcome::NoOp => RoleStatus::NoOp,
            RoleOutcome::Denied(DenyReason::SafewordRestricted) => RoleStatus::Deferred,
            RoleOutcome::Denied(reason) => RoleStatus::Denied(reason.code()),
            RoleOutcome::Failed(code) => RoleStatus::Failed(code.code()),
        }
    }
}

/// A set of role writes for one member. `Debug` hides every id.
#[derive(Clone, PartialEq, Eq)]
pub struct RoleChange {
    /// The guild.
    pub guild: u64,
    /// The member.
    pub user: u64,
    /// The role ids to write, sorted and without duplicates.
    pub roles: Vec<u64>,
    /// The role ids the member holds right now (the executor's `already_held`).
    pub held: Vec<u64>,
}

impl std::fmt::Debug for RoleChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RoleChange")
            .field("roles", &self.roles.len())
            .finish_non_exhaustive()
    }
}

/// Grants and revokes reward roles through the existing role executor and its rules.
///
/// The real implementation belongs to the wiring card. It must return one status per role it
/// was asked for; the runtime treats a role missing from the answer as failed.
pub trait RoleService: Send + Sync {
    /// Whether the role is protected: a protected reward role is never granted or revoked.
    fn is_protected(&self, role_id: u64) -> bool;
    /// Grant the roles. One `(role id, status)` per role.
    fn grant(&self, change: RoleChange) -> BoxFuture<'_, Vec<(u64, RoleStatus)>>;
    /// Revoke the roles. One `(role id, status)` per role.
    fn revoke(&self, change: RoleChange) -> BoxFuture<'_, Vec<(u64, RoleStatus)>>;
}

/// The injected time source. `now` is unix seconds.
pub trait Clock: Send + Sync {
    /// The current time.
    fn now(&self) -> i64;
}

/// The injected random source. The policy turns the value into an award amount.
pub trait Rng: Send + Sync {
    /// The next random value.
    fn next_u64(&self) -> u64;
}

/// Posts a failure to the staff alert channel. The alert is a stable code and nothing else.
pub trait StaffAlerter: Send + Sync {
    /// Raise one alert.
    fn alert(&self, code: &'static str);
}

/// A level-up message. `Debug` hides the ids.
#[derive(Clone, PartialEq, Eq)]
pub struct LevelUpPost {
    /// The channel the message goes to.
    pub channel_id: u64,
    /// The one member the message may mention.
    pub user_id: u64,
    /// The fixed text (see [`level_up_text`]).
    pub content: String,
}

impl std::fmt::Debug for LevelUpPost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LevelUpPost").finish_non_exhaustive()
    }
}

/// The level-up post failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PostFailed;

/// Posts the level-up message.
pub trait LevelUpPoster: Send + Sync {
    /// Post `post`. `Err` means it did not happen.
    fn post<'a>(&'a self, post: &'a LevelUpPost) -> BoxFuture<'a, Result<(), PostFailed>>;
}

/// The fixed level-up text. It mentions the member and nobody else and holds no user text.
pub fn level_up_text(user: u64, level: u32) -> String {
    format!("<@{user}> reached level {level}.")
}

/// One message event: that a member wrote in a channel, and nothing about what was written.
/// `Debug` hides the ids.
#[derive(Clone)]
pub struct MessageEvent {
    /// Guild and channel facts for the privacy scope predicate.
    pub channel: ChannelFacts,
    /// The author.
    pub user_id: u64,
}

impl std::fmt::Debug for MessageEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MessageEvent").finish_non_exhaustive()
    }
}

/// Why a message was not counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IgnoreCode {
    /// Another guild, a DM, or no home guild configured.
    WrongGuild,
    /// The author id was zero.
    InvalidUser,
    /// The channel is excluded (or could not be resolved while exclusions are set).
    ExcludedChannel,
    /// The author is a bot.
    Bot,
}

impl IgnoreCode {
    /// The stable machine code.
    pub fn code(&self) -> &'static str {
        match self {
            IgnoreCode::WrongGuild => "wrong_guild",
            IgnoreCode::InvalidUser => "invalid_user",
            IgnoreCode::ExcludedChannel => "excluded_channel",
            IgnoreCode::Bot => "bot",
        }
    }
}

/// What applying one reward plan did. Counts only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RewardReport {
    /// A plan was computed and applied (false when the level was already settled, or in shadow).
    pub attempted: bool,
    /// Roles written by the grant call.
    pub granted: usize,
    /// Roles written by the revoke call.
    pub revoked: usize,
    /// Reward roles skipped because they are protected.
    pub skipped_protected: usize,
    /// True when a grant was deferred (a safeword-restricted member).
    pub deferred: bool,
    /// Roles whose write failed or was not answered.
    pub failed: usize,
    /// Roles the role service refused for a reason that will not clear.
    pub denied: usize,
    /// True when the settled level now equals the level reached.
    pub settled: bool,
}

/// What one award did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AwardReport {
    /// XP gained.
    pub gained: u32,
    /// `(old, new)` when the reached level went up.
    pub leveled_up: Option<(u32, u32)>,
    /// What the reward plan did (default in shadow mode).
    pub rewards: RewardReport,
    /// True when the level-up message was posted.
    pub posted: bool,
}

/// What the runtime observed about one message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observation {
    /// The feature is off; nothing happened.
    Disabled,
    /// The message was not counted.
    Ignored(IgnoreCode),
    /// The member is inside the cooldown (or the clock moved back); nothing was written.
    Cooldown,
    /// XP was awarded.
    Awarded(AwardReport),
}

/// A staff XP removal request. `Debug` hides the ids.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RemoveRequest {
    /// The guild.
    pub guild: u64,
    /// The member.
    pub user: u64,
    /// How much XP to remove.
    pub amount: u64,
}

impl std::fmt::Debug for RemoveRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoveRequest")
            .field("amount", &self.amount)
            .finish_non_exhaustive()
    }
}

/// What a removal did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemovalReport {
    /// XP actually lowered (less than the request when the total hit zero).
    pub removed: u64,
    /// The level the member now has.
    pub new_level: u32,
    /// What the reward plan did (default in shadow mode).
    pub rewards: RewardReport,
}

/// The present members of a guild in rank order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ranking {
    /// Members still in the guild, best first.
    pub entries: Vec<LeaderEntry>,
    /// True when the scan reached the end of the table; false when it stopped early.
    pub complete: bool,
}

/// The runtime's view of the world. Use one `Mutex<Repository>` per database and one
/// [`MemberLocks`] per process (the erasure paths must share it, see [`MemberLocks`]).
pub struct Runtime<'a> {
    /// The parsed settings.
    pub settings: &'a LevelsSettings,
    /// The privacy scope predicate's configuration (excluded and ticket channels).
    pub scope: &'a Scope,
    /// The XP store. The lock is never held across an await.
    pub repo: &'a Mutex<Repository>,
    /// Member lookups.
    pub members: &'a dyn MemberSource,
    /// Role writes.
    pub roles: &'a dyn RoleService,
    /// The clock.
    pub clock: &'a dyn Clock,
    /// The random source.
    pub rng: &'a dyn Rng,
    /// The level-up post.
    pub poster: &'a dyn LevelUpPoster,
    /// The staff alert sink.
    pub alerts: &'a dyn StaffAlerter,
    /// The per-member locks: held for a whole `on_message` or `remove_xp` call.
    pub member_locks: &'a MemberLocks,
}

/// What one role call (grant or revoke) did, counted.
#[derive(Debug, Clone, Copy, Default)]
struct CallTally {
    done: usize,
    deferred: bool,
    denied: usize,
    failed: usize,
}

/// Match the answer of a role call to the roles that were asked for. A role the service did not
/// answer for counts as failed: a service that forgets a role must not look like success.
fn tally(requested: &[u64], answer: &[(u64, RoleStatus)]) -> CallTally {
    let mut out = CallTally::default();
    for role in requested {
        let status = answer.iter().find(|(id, _)| id == role).map(|(_, s)| *s);
        match status {
            Some(RoleStatus::Done) => out.done += 1,
            Some(RoleStatus::NoOp) => {}
            Some(RoleStatus::Deferred) => out.deferred = true,
            Some(RoleStatus::Denied(_)) => out.denied += 1,
            Some(RoleStatus::Failed(_)) | None => out.failed += 1,
        }
    }
    out
}

impl Runtime<'_> {
    /// The mode a call to `guild` runs in, or why it must not run.
    ///
    /// `Off` (or a refused configuration) is `Disabled`. A guild other than the home guild, or
    /// no home guild at all (unset or zero), is `WrongGuild`: the feature fails closed.
    pub fn gate(&self, guild: u64) -> Result<Mode, RuntimeError> {
        let mode = self.settings.effective_mode();
        if mode == Mode::Off {
            return Err(RuntimeError::Disabled);
        }
        match self.settings.home_guild() {
            Some(home) if home == guild => Ok(mode),
            _ => Err(RuntimeError::WrongGuild),
        }
    }

    /// The level the XP reaches under the configured curve.
    pub fn level_of(&self, xp: u64) -> u32 {
        self.settings.curve.level_for_xp(xp)
    }

    /// Run one store call under the lock. The closure is synchronous, so the lock is never
    /// held across an await.
    fn with_repo<T>(
        &self,
        f: impl FnOnce(&mut Repository) -> Result<T, RepoError>,
    ) -> Result<T, RuntimeError> {
        let mut guard = self
            .repo
            .lock()
            .map_err(|_| RuntimeError::StoreUnavailable)?;
        f(&mut guard).map_err(RuntimeError::from)
    }

    /// Alert staff about a store failure (stable code only) and pass the error on.
    fn store_failed(&self, error: RuntimeError) -> RuntimeError {
        if matches!(
            error,
            RuntimeError::CorruptState | RuntimeError::StoreUnavailable
        ) {
            self.alerts.alert(ALERT_STORE_FAILED);
        }
        error
    }

    /// Count one message: at most one award, then the reward plan and the level-up post.
    ///
    /// Order: cheap gates first (mode, home guild, the privacy scope predicate; none of them
    /// reads member state), then the member's lock, then the bot lookup, then read the row, roll,
    /// run the policy and write the award as a compare-and-swap. The lock is held to the end of
    /// the call, so an erasure that holds it too cannot land in the middle (see
    /// [`MemberLocks`]). The side effects (roles, post) run only after the write landed, so a
    /// message that lost a race never posts or grants twice.
    ///
    /// A lost write is read again and decided again, with one exception: when an earlier read
    /// of this call found the row and the re-read finds none, the member was erased in between
    /// (a second process, or an erasure that did not take the lock). The call stops with
    /// [`RuntimeError::NoSuchMember`] and does not insert a new row.
    pub async fn on_message(&self, event: &MessageEvent) -> Result<Observation, RuntimeError> {
        if self.settings.effective_mode() == Mode::Off {
            return Ok(Observation::Disabled);
        }
        let Some(guild) = event.channel.guild_id else {
            return Ok(Observation::Ignored(IgnoreCode::WrongGuild));
        };
        let mode = match self.gate(guild) {
            Ok(mode) => mode,
            Err(_) => return Ok(Observation::Ignored(IgnoreCode::WrongGuild)),
        };
        let user = event.user_id;
        if user == 0 {
            return Ok(Observation::Ignored(IgnoreCode::InvalidUser));
        }
        if matches!(
            privacy_scope::may_log(self.scope, &event.channel),
            LogDecision::Skip(_)
        ) {
            return Ok(Observation::Ignored(IgnoreCode::ExcludedChannel));
        }
        let _member = self.member_locks.lock(guild, user).await;
        match self.members.is_bot(guild, user).await {
            Ok(true) => return Ok(Observation::Ignored(IgnoreCode::Bot)),
            Ok(false) => {}
            Err(_) => return Err(RuntimeError::LookupFailed),
        }

        let now = self.clock.now();
        let mut seen_row = false;
        for _ in 0..MAX_CAS_ATTEMPTS {
            let row = self
                .with_repo(|repo| repo.get(guild, user))
                .map_err(|e| self.store_failed(e))?;
            if row.is_none() && seen_row {
                // The row existed at an earlier read of this call and is gone now: it was
                // erased. An insert here would undo the erasure.
                return Err(RuntimeError::NoSuchMember);
            }
            seen_row |= row.is_some();
            let state = XpState {
                xp: row.map_or(0, |r| r.xp),
                last_award_at: row.and_then(|r| r.last_award_at),
            };
            let roll = self.rng.next_u64();
            let award = policy::award_message(
                &state,
                now,
                roll,
                &self.settings.award,
                &self.settings.curve,
            );
            if award.new_xp == state.xp && award.last_award_at == state.last_award_at {
                return Ok(Observation::Cooldown);
            }
            let write = AwardWrite {
                guild,
                user,
                expected: row.map(|r| Expected {
                    xp: r.xp,
                    last_award_at: r.last_award_at,
                }),
                new_xp: award.new_xp,
                new_last_award_at: award.last_award_at.unwrap_or(now),
            };
            let landed = self
                .with_repo(|repo| repo.upsert_award(&write))
                .map_err(|e| self.store_failed(e))?;
            if !landed {
                // Another writer got there first: read again and decide again.
                continue;
            }
            let mut report = AwardReport {
                gained: award.gained,
                leveled_up: award.leveled_up,
                rewards: RewardReport::default(),
                posted: false,
            };
            if mode == Mode::Live {
                let settled = row.map_or(0, |r| r.level);
                let target = self.level_of(award.new_xp);
                report.rewards = self.reconcile(guild, user, settled, target).await;
                if let Some((_, new_level)) = award.leveled_up {
                    report.posted = self.post_level_up(user, new_level).await;
                }
            }
            return Ok(Observation::Awarded(report));
        }
        Err(RuntimeError::Contended)
    }

    /// Post the level-up message, if a channel is configured. A failure alerts staff and is not
    /// retried: the message is a courtesy, the XP and the roles are the record.
    async fn post_level_up(&self, user: u64, level: u32) -> bool {
        let Some(channel_id) = self.settings.level_up_channel_id else {
            return false;
        };
        let post = LevelUpPost {
            channel_id,
            user_id: user,
            content: level_up_text(user, level),
        };
        match self.poster.post(&post).await {
            Ok(()) => true,
            Err(PostFailed) => {
                self.alerts.alert(ALERT_POST_FAILED);
                false
            }
        }
    }

    /// Apply the reward plan from the SETTLED level to `target`, and settle the level when
    /// nothing is left owed.
    ///
    /// What is owed is derived from the stored levels, never from a remembered error: a
    /// deferred (safeword), failed or never-attempted (shadow) reward leaves the settled level
    /// behind, and the next call plans from there again. Grants run before revokes, and a
    /// deferred grant holds the revokes back so a member is not left with no reward at all.
    /// A protected role is skipped and reported; a refused role is reported and counts as
    /// settled (it will not clear by itself).
    async fn reconcile(&self, guild: u64, user: u64, settled: u32, target: u32) -> RewardReport {
        if settled == target {
            return RewardReport {
                settled: true,
                ..RewardReport::default()
            };
        }
        let is_protected = |role_id: u64| self.roles.is_protected(role_id);
        let plan = policy::reward_plan(&RewardRequest {
            old_level: settled,
            new_level: target,
            rewards: &self.settings.rewards,
            stack: self.settings.stack,
            is_protected: &is_protected,
        });
        let mut report = RewardReport {
            attempted: true,
            skipped_protected: plan.skipped_protected.len(),
            ..RewardReport::default()
        };
        if !plan.skipped_protected.is_empty() {
            self.alerts.alert(ALERT_REWARD_PROTECTED);
        }
        let mut owed = false;
        if !plan.grant.is_empty() || !plan.revoke.is_empty() {
            match self.members.roles_held(guild, user).await {
                Err(_) => {
                    self.alerts.alert(ALERT_LOOKUP_FAILED);
                    report.failed = plan.grant.len() + plan.revoke.len();
                    return report;
                }
                Ok(held) => {
                    if !plan.grant.is_empty() {
                        let change = RoleChange {
                            guild,
                            user,
                            roles: plan.grant.clone(),
                            held: held.clone(),
                        };
                        let answer = self.roles.grant(change).await;
                        let t = tally(&plan.grant, &answer);
                        report.granted = t.done;
                        report.failed += t.failed;
                        report.denied += t.denied;
                        report.deferred |= t.deferred;
                        if t.failed > 0 {
                            self.alerts.alert(ALERT_ROLE_GRANT_FAILED);
                        }
                        if t.denied > 0 {
                            self.alerts.alert(ALERT_ROLE_DENIED);
                        }
                    }
                    if !report.deferred && !plan.revoke.is_empty() {
                        let change = RoleChange {
                            guild,
                            user,
                            roles: plan.revoke.clone(),
                            held,
                        };
                        let answer = self.roles.revoke(change).await;
                        let t = tally(&plan.revoke, &answer);
                        report.revoked = t.done;
                        report.failed += t.failed;
                        report.denied += t.denied;
                        report.deferred |= t.deferred;
                        if t.failed > 0 {
                            self.alerts.alert(ALERT_ROLE_REVOKE_FAILED);
                        }
                        if t.denied > 0 {
                            self.alerts.alert(ALERT_ROLE_DENIED);
                        }
                    }
                    owed = report.deferred || report.failed > 0;
                }
            }
        }
        if owed {
            return report;
        }
        let write = SettleWrite {
            guild,
            user,
            expected_level: settled,
            new_level: target,
        };
        match self.with_repo(|repo| repo.settle_level(&write)) {
            Ok(true) => report.settled = true,
            Ok(false) => self.after_lost_settle(guild, user, &mut report).await,
            Err(e) => {
                self.store_failed(e);
            }
        }
        report
    }

    /// The settle write lost: the row is not what this call planned from. Look at it ONCE.
    ///
    /// * The row cannot be read back (it became corrupt): alert with the store code. Nothing
    ///   is revoked on the strength of a damaged row.
    /// * The row is gone: nothing to do.
    /// * Otherwise another writer got there first. The level it settled may not match the roles
    ///   this call wrote, so revoke the configured reward roles the member holds that the plan
    ///   for the level the XP reaches does not include. A protected role is skipped, and no role
    ///   outside the reward table is ever touched. A failed revoke alerts with its own code.
    ///
    /// The stored level is left alone: whoever won the write owns it.
    async fn after_lost_settle(&self, guild: u64, user: u64, report: &mut RewardReport) {
        let row = match self.with_repo(|repo| repo.get(guild, user)) {
            Ok(Some(row)) => row,
            Ok(None) => return,
            Err(e) => {
                self.store_failed(e);
                return;
            }
        };
        let reached = self.level_of(row.xp);
        let nobody_is_protected = |_: u64| false;
        // From level 0 (reward levels start at 1) the plan's grants are exactly the roles held
        // at `reached`.
        let wanted = policy::reward_plan(&RewardRequest {
            old_level: 0,
            new_level: reached,
            rewards: &self.settings.rewards,
            stack: self.settings.stack,
            is_protected: &nobody_is_protected,
        })
        .grant;
        let mut stale: Vec<u64> = self
            .settings
            .rewards
            .iter()
            .filter(|(level, role)| *level > 0 && *role != 0)
            .map(|(_, role)| *role)
            .filter(|role| !wanted.contains(role) && !self.roles.is_protected(*role))
            .collect();
        stale.sort_unstable();
        stale.dedup();
        if stale.is_empty() {
            return;
        }
        let held = match self.members.roles_held(guild, user).await {
            Ok(held) => held,
            Err(_) => {
                self.alerts.alert(ALERT_LOOKUP_FAILED);
                report.failed += stale.len();
                return;
            }
        };
        stale.retain(|role| held.contains(role));
        if stale.is_empty() {
            return;
        }
        let change = RoleChange {
            guild,
            user,
            roles: stale.clone(),
            held,
        };
        let answer = self.roles.revoke(change).await;
        let t = tally(&stale, &answer);
        report.revoked += t.done;
        report.failed += t.failed;
        report.denied += t.denied;
        report.deferred |= t.deferred;
        if t.failed > 0 {
            self.alerts.alert(ALERT_ROLE_REVOKE_FAILED);
        }
        if t.denied > 0 {
            self.alerts.alert(ALERT_ROLE_DENIED);
        }
    }

    /// Lower a member's XP and re-plan the rewards (a level drop revokes through the plan).
    /// Who may call it is the caller's decision; this checks the guild and the mode only.
    ///
    /// Holds the member's lock from the first line to the end of the reconcile (see
    /// [`MemberLocks`]), so it never interleaves its role writes with an award of the same
    /// member.
    pub async fn remove_xp(&self, request: &RemoveRequest) -> Result<RemovalReport, RuntimeError> {
        let (guild, user) = (request.guild, request.user);
        let _member = self.member_locks.lock(guild, user).await;
        let mode = self.gate(request.guild)?;
        if request.amount == 0 {
            return Err(RuntimeError::InvalidAmount);
        }
        if user == 0 {
            return Err(RuntimeError::NoSuchMember);
        }
        for _ in 0..MAX_CAS_ATTEMPTS {
            let row = self
                .with_repo(|repo| repo.get(guild, user))
                .map_err(|e| self.store_failed(e))?
                .ok_or(RuntimeError::NoSuchMember)?;
            let new_xp = policy::apply_removal(row.xp, request.amount);
            if new_xp != row.xp {
                let write = RemoveWrite {
                    guild,
                    user,
                    expected_xp: row.xp,
                    new_xp,
                };
                let landed = self
                    .with_repo(|repo| repo.remove_xp(&write))
                    .map_err(|e| self.store_failed(e))?;
                if !landed {
                    continue;
                }
            }
            let new_level = self.level_of(new_xp);
            let rewards = if mode == Mode::Live {
                self.reconcile(guild, user, row.level, new_level).await
            } else {
                RewardReport::default()
            };
            return Ok(RemovalReport {
                removed: row.xp - new_xp,
                new_level,
                rewards,
            });
        }
        Err(RuntimeError::Contended)
    }

    /// The present members of `guild` in rank order, at most `need` of them (and at most
    /// [`MAX_RANKING_SCAN`] table rows read). A member who left is skipped, the row is kept.
    pub async fn ranking(&self, guild: u64, need: usize) -> Result<Ranking, RuntimeError> {
        self.gate(guild)?;
        let mut entries: Vec<LeaderEntry> = Vec::new();
        let mut scanned = 0usize;
        let mut page = 0u32;
        loop {
            if entries.len() >= need || scanned >= MAX_RANKING_SCAN {
                return Ok(Ranking {
                    entries,
                    complete: false,
                });
            }
            let batch = self.with_repo(|repo| repo.leaderboard(guild, page, MAX_PAGE_SIZE))?;
            let batch_len = batch.len();
            for entry in batch {
                if scanned >= MAX_RANKING_SCAN {
                    return Ok(Ranking {
                        entries,
                        complete: false,
                    });
                }
                scanned += 1;
                match self.members.is_member(guild, entry.user).await {
                    Ok(true) => entries.push(entry),
                    Ok(false) => {}
                    Err(_) => return Err(RuntimeError::LookupFailed),
                }
                if entries.len() >= need {
                    return Ok(Ranking {
                        entries,
                        complete: false,
                    });
                }
            }
            if batch_len < MAX_PAGE_SIZE as usize {
                return Ok(Ranking {
                    entries,
                    complete: true,
                });
            }
            page += 1;
        }
    }
}

/// Fakes shared by the runtime and command tests.
#[cfg(test)]
pub(crate) mod fakes {
    use super::*;
    use crate::levels::policy::{AwardSettings, LevelCurve};
    use crate::privacy_scope::ParentResolution;
    use std::collections::{BTreeSet, HashMap, HashSet};
    use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};

    pub const HOME: u64 = 1_000_001;
    pub const OTHER_GUILD: u64 = 1_000_002;
    pub const CHANNEL: u64 = 3_000_001;
    pub const UP_CHANNEL: u64 = 3_000_099;
    pub const R1: u64 = 5_000_001;
    pub const R2: u64 = 5_000_002;
    pub const R3: u64 = 5_000_003;
    pub const R4: u64 = 5_000_004;

    #[derive(Default)]
    pub struct WorldState {
        pub bots: HashSet<u64>,
        pub gone: HashSet<u64>,
        pub roles: HashMap<u64, BTreeSet<u64>>,
        pub restricted: HashSet<u64>,
        pub protected: HashSet<u64>,
        pub fail_roles: bool,
        pub drop_results: bool,
        pub deny_roles: bool,
        pub fail_lookup: bool,
        pub fail_roles_lookup: bool,
        pub yield_lookups: bool,
        pub grant_calls: Vec<(u64, Vec<u64>)>,
        pub revoke_calls: Vec<(u64, Vec<u64>)>,
        pub lookups: usize,
    }

    /// One fake that is both the member source and the role service, so role writes show in
    /// what the member "holds".
    #[derive(Default)]
    pub struct World(pub Mutex<WorldState>);

    impl World {
        pub fn with<T>(&self, f: impl FnOnce(&mut WorldState) -> T) -> T {
            f(&mut self.0.lock().unwrap())
        }
        pub fn held(&self, user: u64) -> Vec<u64> {
            self.with(|w| {
                w.roles
                    .get(&user)
                    .map(|s| s.iter().copied().collect())
                    .unwrap_or_default()
            })
        }
        pub fn calls(&self) -> usize {
            self.with(|w| w.grant_calls.len() + w.revoke_calls.len() + w.lookups)
        }
    }

    impl MemberSource for World {
        fn is_bot(&self, _guild: u64, user: u64) -> BoxFuture<'_, Result<bool, LookupCode>> {
            Box::pin(async move {
                let (y, r) = self.with(|w| {
                    w.lookups += 1;
                    (
                        w.yield_lookups,
                        if w.fail_lookup {
                            Err(LookupCode::Unavailable)
                        } else {
                            Ok(w.bots.contains(&user))
                        },
                    )
                });
                if y {
                    tokio::task::yield_now().await;
                }
                r
            })
        }
        fn is_member(&self, _guild: u64, user: u64) -> BoxFuture<'_, Result<bool, LookupCode>> {
            Box::pin(async move {
                self.with(|w| {
                    w.lookups += 1;
                    if w.fail_lookup {
                        Err(LookupCode::Unavailable)
                    } else {
                        Ok(!w.gone.contains(&user))
                    }
                })
            })
        }
        fn roles_held(
            &self,
            _guild: u64,
            user: u64,
        ) -> BoxFuture<'_, Result<Vec<u64>, LookupCode>> {
            Box::pin(async move {
                self.with(|w| {
                    w.lookups += 1;
                    if w.fail_roles_lookup {
                        Err(LookupCode::Unavailable)
                    } else {
                        Ok(w.roles
                            .get(&user)
                            .map(|s| s.iter().copied().collect())
                            .unwrap_or_default())
                    }
                })
            })
        }
    }

    impl RoleService for World {
        fn is_protected(&self, role_id: u64) -> bool {
            self.with(|w| w.protected.contains(&role_id))
        }
        fn grant(&self, change: RoleChange) -> BoxFuture<'_, Vec<(u64, RoleStatus)>> {
            Box::pin(async move {
                self.with(|w| {
                    w.grant_calls.push((change.user, change.roles.clone()));
                    if w.drop_results {
                        return Vec::new();
                    }
                    let mut out = Vec::new();
                    for role in &change.roles {
                        let status = if w.restricted.contains(&change.user) {
                            RoleStatus::Deferred
                        } else if w.deny_roles {
                            RoleStatus::Denied("at_or_above_bot")
                        } else if w.fail_roles {
                            RoleStatus::Failed("other")
                        } else if w.roles.entry(change.user).or_default().insert(*role) {
                            RoleStatus::Done
                        } else {
                            RoleStatus::NoOp
                        };
                        out.push((*role, status));
                    }
                    out
                })
            })
        }
        fn revoke(&self, change: RoleChange) -> BoxFuture<'_, Vec<(u64, RoleStatus)>> {
            Box::pin(async move {
                self.with(|w| {
                    w.revoke_calls.push((change.user, change.roles.clone()));
                    if w.drop_results {
                        return Vec::new();
                    }
                    let mut out = Vec::new();
                    for role in &change.roles {
                        let status = if w.fail_roles {
                            RoleStatus::Failed("other")
                        } else if w.roles.entry(change.user).or_default().remove(role) {
                            RoleStatus::Done
                        } else {
                            RoleStatus::NoOp
                        };
                        out.push((*role, status));
                    }
                    out
                })
            })
        }
    }

    #[derive(Default)]
    pub struct Poster {
        pub posts: Mutex<Vec<LevelUpPost>>,
        pub fail: AtomicBool,
    }

    impl LevelUpPoster for Poster {
        fn post<'a>(&'a self, post: &'a LevelUpPost) -> BoxFuture<'a, Result<(), PostFailed>> {
            Box::pin(async move {
                if self.fail.load(Ordering::SeqCst) {
                    return Err(PostFailed);
                }
                self.posts.lock().unwrap().push(post.clone());
                Ok(())
            })
        }
    }

    #[derive(Default)]
    pub struct Alerts(pub Mutex<Vec<&'static str>>);

    impl StaffAlerter for Alerts {
        fn alert(&self, code: &'static str) {
            self.0.lock().unwrap().push(code);
        }
    }

    impl Alerts {
        pub fn all(&self) -> Vec<&'static str> {
            self.0.lock().unwrap().clone()
        }
    }

    #[derive(Default)]
    pub struct TestClock(pub AtomicI64);

    impl Clock for TestClock {
        fn now(&self) -> i64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    type Hook = Box<dyn FnMut() + Send>;

    #[derive(Default)]
    pub struct TestRng {
        pub roll: AtomicU64,
        pub hook: Mutex<Option<Hook>>,
    }

    impl Rng for TestRng {
        fn next_u64(&self) -> u64 {
            if let Some(hook) = self.hook.lock().unwrap().as_mut() {
                hook();
            }
            self.roll.load(Ordering::SeqCst)
        }
    }

    /// Everything a runtime needs, owned in one place.
    pub struct Env {
        pub repo: Mutex<Repository>,
        pub world: World,
        pub poster: Poster,
        pub alerts: Alerts,
        pub clock: TestClock,
        pub rng: TestRng,
        pub settings: LevelsSettings,
        pub scope: Scope,
        pub member_locks: MemberLocks,
    }

    /// Settings where every award is exactly one level: 10 XP per message, 10 XP per level.
    pub fn settings(mode: Mode) -> LevelsSettings {
        LevelsSettings {
            mode,
            rewards: vec![(1, R1), (2, R2), (3, R3)],
            stack: true,
            level_up_channel_id: Some(UP_CHANNEL),
            award: AwardSettings {
                min: 10,
                max: 10,
                cooldown_secs: 60,
            },
            curve: LevelCurve { a: 0, b: 0, c: 10 },
            guild_id: Some(HOME),
            invalid_keys: Vec::new(),
        }
    }

    pub fn facts(guild: u64, channel: u64) -> ChannelFacts {
        ChannelFacts {
            guild_id: Some(guild),
            channel_id: Some(channel),
            parent_id: ParentResolution::None,
            category_id: ParentResolution::None,
            old_parent_id: ParentResolution::None,
            new_parent_id: ParentResolution::None,
        }
    }

    pub fn event(user: u64) -> MessageEvent {
        MessageEvent {
            channel: facts(HOME, CHANNEL),
            user_id: user,
        }
    }

    impl Env {
        pub fn with_repo(repo: Repository, mode: Mode) -> Env {
            let env = Env {
                repo: Mutex::new(repo),
                world: World::default(),
                poster: Poster::default(),
                alerts: Alerts::default(),
                clock: TestClock::default(),
                rng: TestRng::default(),
                settings: settings(mode),
                scope: Scope::new(vec![], vec![], vec![]),
                member_locks: MemberLocks::new(),
            };
            env.clock.0.store(1_000_000, Ordering::SeqCst);
            env
        }
        pub fn new(mode: Mode) -> Env {
            Env::with_repo(Repository::open(":memory:", &[]).unwrap(), mode)
        }
        pub fn rt(&self) -> Runtime<'_> {
            Runtime {
                settings: &self.settings,
                scope: &self.scope,
                repo: &self.repo,
                members: &self.world,
                roles: &self.world,
                clock: &self.clock,
                rng: &self.rng,
                poster: &self.poster,
                alerts: &self.alerts,
                member_locks: &self.member_locks,
            }
        }
        pub fn advance(&self, secs: i64) {
            self.clock.0.fetch_add(secs, Ordering::SeqCst);
        }
        pub async fn msg(&self, user: u64) -> Result<Observation, RuntimeError> {
            self.rt().on_message(&event(user)).await
        }
        pub fn row(&self, user: u64) -> Option<crate::levels::repository::MemberRow> {
            self.repo.lock().unwrap().get(HOME, user).unwrap()
        }
        pub fn posts(&self) -> Vec<LevelUpPost> {
            self.poster.posts.lock().unwrap().clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fakes::*;
    use super::*;
    use crate::levels::repository::{AwardWrite, Expected};
    use crate::privacy_scope::ParentResolution;
    use crate::roles::eligibility::DenyReason;
    use crate::roles::grant::FailCode;
    use std::path::PathBuf;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    const U1: u64 = 2_000_001;
    const U2: u64 = 2_000_002;
    const SENTINEL_USER: u64 = 5_551_234_567_891;
    const SENTINEL_GUILD: u64 = 7_771_234_567_891;

    fn scratch(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("lv2-tests")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("core.sqlite")
    }

    fn awarded(o: Result<Observation, RuntimeError>) -> AwardReport {
        match o {
            Ok(Observation::Awarded(report)) => report,
            other => panic!("expected an award, got {other:?}"),
        }
    }

    // ---- award, cooldown, gates ---------------------------------------------------------

    #[tokio::test]
    async fn an_award_then_the_cooldown_then_an_award() {
        let env = Env::new(Mode::Live);
        let first = awarded(env.msg(U1).await);
        assert_eq!(first.gained, 10);
        assert_eq!(env.row(U1).unwrap().xp, 10);
        env.advance(59);
        assert_eq!(
            env.msg(U1).await,
            Ok(Observation::Cooldown),
            "59s is inside the 60s cooldown"
        );
        assert_eq!(
            env.row(U1).unwrap().xp,
            10,
            "a cooled-down message writes nothing"
        );
        env.advance(1);
        awarded(env.msg(U1).await);
        let row = env.row(U1).unwrap();
        assert_eq!(row.xp, 20, "exactly the cooldown later awards again");
        assert_eq!(row.last_award_at, Some(1_000_060));
    }

    #[tokio::test]
    async fn the_cooldown_is_per_member() {
        let env = Env::new(Mode::Live);
        awarded(env.msg(U1).await);
        awarded(env.msg(U2).await);
        assert_eq!(env.msg(U1).await, Ok(Observation::Cooldown));
    }

    #[tokio::test]
    async fn the_injected_roll_decides_the_amount() {
        let mut env = Env::new(Mode::Live);
        env.settings.award.min = 5;
        env.settings.award.max = 9;
        env.rng.roll.store(7, Ordering::SeqCst); // 5 + 7 % 5 = 7
        assert_eq!(awarded(env.msg(U1).await).gained, 7);
    }

    #[tokio::test]
    async fn the_clock_going_backwards_awards_nothing() {
        let env = Env::new(Mode::Live);
        awarded(env.msg(U1).await);
        env.advance(-500);
        assert_eq!(env.msg(U1).await, Ok(Observation::Cooldown));
        assert_eq!(
            env.row(U1).unwrap().last_award_at,
            Some(1_000_000),
            "the stamp never moves back"
        );
    }

    #[tokio::test]
    async fn off_is_inert() {
        let env = Env::new(Mode::Off);
        assert_eq!(env.msg(U1).await, Ok(Observation::Disabled));
        assert_eq!(env.row(U1), None);
        assert_eq!(env.world.calls(), 0);
        assert!(env.posts().is_empty() && env.alerts.all().is_empty());
    }

    #[tokio::test]
    async fn a_refused_configuration_runs_off() {
        let mut env = Env::new(Mode::Live);
        env.settings.invalid_keys.push("LEVEL_REWARDS");
        assert_eq!(env.msg(U1).await, Ok(Observation::Disabled));
        assert_eq!(env.row(U1), None);
    }

    #[tokio::test]
    async fn another_guild_or_a_dm_reads_and_writes_nothing() {
        let env = Env::new(Mode::Live);
        let other = MessageEvent {
            channel: facts(OTHER_GUILD, CHANNEL),
            user_id: U1,
        };
        assert_eq!(
            env.rt().on_message(&other).await,
            Ok(Observation::Ignored(IgnoreCode::WrongGuild))
        );
        let mut dm = event(U1);
        dm.channel.guild_id = None;
        assert_eq!(
            env.rt().on_message(&dm).await,
            Ok(Observation::Ignored(IgnoreCode::WrongGuild))
        );
        assert_eq!(env.world.calls(), 0, "not even a lookup");
        assert_eq!(env.repo.lock().unwrap().get(OTHER_GUILD, U1).unwrap(), None);
        assert_eq!(env.row(U1), None);
        assert!(env.posts().is_empty() && env.alerts.all().is_empty());
    }

    #[tokio::test]
    async fn an_unset_or_zero_home_guild_fails_closed() {
        for home in [None, Some(0)] {
            let mut env = Env::new(Mode::Live);
            env.settings.guild_id = home;
            assert_eq!(
                env.msg(U1).await,
                Ok(Observation::Ignored(IgnoreCode::WrongGuild))
            );
            assert_eq!(env.rt().gate(HOME), Err(RuntimeError::WrongGuild));
            assert_eq!(env.rt().gate(0), Err(RuntimeError::WrongGuild));
            assert_eq!(env.row(U1), None);
            assert_eq!(env.world.calls(), 0);
        }
    }

    #[tokio::test]
    async fn bots_are_ignored_and_a_user_id_of_zero_too() {
        let env = Env::new(Mode::Live);
        env.world.with(|w| w.bots.insert(U1));
        assert_eq!(env.msg(U1).await, Ok(Observation::Ignored(IgnoreCode::Bot)));
        assert_eq!(env.row(U1), None);
        assert_eq!(
            env.msg(0).await,
            Ok(Observation::Ignored(IgnoreCode::InvalidUser))
        );
    }

    #[tokio::test]
    async fn a_failed_bot_lookup_fails_closed_and_awards_nothing() {
        let env = Env::new(Mode::Live);
        env.world.with(|w| w.fail_lookup = true);
        assert_eq!(env.msg(U1).await, Err(RuntimeError::LookupFailed));
        assert_eq!(env.row(U1), None);
    }

    #[tokio::test]
    async fn excluded_channels_and_categories_are_ignored_through_the_privacy_predicate() {
        let mut env = Env::new(Mode::Live);
        env.scope = Scope::new(vec![CHANNEL], vec![4_000_001], vec![]);
        assert_eq!(
            env.msg(U1).await,
            Ok(Observation::Ignored(IgnoreCode::ExcludedChannel))
        );
        // A channel inside an excluded category (a ticket category, say).
        let mut inside = event(U1);
        inside.channel.channel_id = Some(CHANNEL + 5);
        inside.channel.parent_id = ParentResolution::Id(4_000_001);
        inside.channel.category_id = ParentResolution::Id(4_000_001);
        assert_eq!(
            env.rt().on_message(&inside).await,
            Ok(Observation::Ignored(IgnoreCode::ExcludedChannel))
        );
        // A channel whose category cannot be resolved fails closed while exclusions are set.
        let mut unknown = event(U1);
        unknown.channel.channel_id = Some(CHANNEL + 6);
        unknown.channel.category_id = ParentResolution::Unknown;
        assert_eq!(
            env.rt().on_message(&unknown).await,
            Ok(Observation::Ignored(IgnoreCode::ExcludedChannel))
        );
        // An ordinary channel still counts.
        let mut fine = event(U1);
        fine.channel.channel_id = Some(CHANNEL + 7);
        awarded(env.rt().on_message(&fine).await);
        assert_eq!(env.row(U1).unwrap().xp, 10);
    }

    #[tokio::test]
    async fn the_event_type_has_no_content_and_debug_hides_the_ids() {
        let e = event(SENTINEL_USER);
        let text = format!("{e:?}");
        assert!(
            !text.contains(&SENTINEL_USER.to_string()) && !text.contains(&HOME.to_string()),
            "{text}"
        );
    }

    // ---- shadow --------------------------------------------------------------------------

    #[tokio::test]
    async fn shadow_stores_xp_and_touches_nothing_else() {
        let env = Env::new(Mode::Shadow);
        for _ in 0..4 {
            let report = awarded(env.msg(U1).await);
            assert_eq!(report.rewards, RewardReport::default());
            assert!(!report.posted);
            env.advance(60);
        }
        assert_eq!(env.row(U1).unwrap().xp, 40, "the XP accumulates");
        assert_eq!(
            env.row(U1).unwrap().level,
            0,
            "no level is settled in shadow"
        );
        assert!(env
            .world
            .with(|w| w.grant_calls.is_empty() && w.revoke_calls.is_empty()));
        assert!(env.world.held(U1).is_empty());
        assert!(env.posts().is_empty());
        assert!(env.alerts.all().is_empty());
    }

    #[tokio::test]
    async fn shadow_xp_is_rewarded_by_the_first_live_award() {
        let mut env = Env::new(Mode::Shadow);
        for _ in 0..2 {
            awarded(env.msg(U1).await);
            env.advance(60);
        }
        env.settings.mode = Mode::Live;
        let report = awarded(env.msg(U1).await);
        assert_eq!(report.leveled_up, Some((2, 3)));
        assert_eq!(
            env.world.held(U1),
            vec![R1, R2, R3],
            "everything earned so far, on the live award"
        );
        assert_eq!(env.row(U1).unwrap().level, 3);
    }

    // ---- live rewards --------------------------------------------------------------------

    #[tokio::test]
    async fn a_level_up_grants_the_reward_roles_and_settles_the_level() {
        let env = Env::new(Mode::Live);
        let r = awarded(env.msg(U1).await);
        assert_eq!(r.leveled_up, Some((0, 1)));
        assert_eq!(r.rewards.granted, 1);
        assert!(r.rewards.settled && r.rewards.attempted);
        assert_eq!(env.world.held(U1), vec![R1]);
        env.advance(60);
        awarded(env.msg(U1).await);
        assert_eq!(env.world.held(U1), vec![R1, R2]);
        assert_eq!(env.row(U1).unwrap().level, 2);
        assert_eq!(
            env.world.with(|w| w.grant_calls.clone()),
            vec![(U1, vec![R1]), (U1, vec![R2])]
        );
    }

    #[tokio::test]
    async fn without_stacking_only_the_highest_reward_is_held() {
        let mut env = Env::new(Mode::Live);
        env.settings.stack = false;
        awarded(env.msg(U1).await);
        env.advance(60);
        let r = awarded(env.msg(U1).await);
        assert_eq!((r.rewards.granted, r.rewards.revoked), (1, 1));
        assert_eq!(env.world.held(U1), vec![R2], "R1 was swapped for R2");
        assert_eq!(
            env.world.with(|w| w.revoke_calls.clone()),
            vec![(U1, vec![R1])]
        );
    }

    #[tokio::test]
    async fn a_protected_reward_role_is_skipped_reported_and_never_written() {
        let env = Env::new(Mode::Live);
        env.world.with(|w| w.protected.insert(R1));
        let r = awarded(env.msg(U1).await);
        assert_eq!(r.rewards.skipped_protected, 1);
        assert_eq!(r.rewards.granted, 0);
        assert!(
            r.rewards.settled,
            "a protected role is a permanent skip, not a retry"
        );
        assert!(
            env.world.with(|w| w.grant_calls.is_empty()),
            "the role service was never asked"
        );
        assert!(env.world.held(U1).is_empty());
        assert_eq!(env.alerts.all(), vec![ALERT_REWARD_PROTECTED]);
        // It is also never revoked: drop below the level that granted it.
        env.advance(60);
        awarded(env.msg(U1).await);
        assert_eq!(env.world.held(U1), vec![R2]);
        let removal = env
            .rt()
            .remove_xp(&RemoveRequest {
                guild: HOME,
                user: U1,
                amount: 1_000,
            })
            .await
            .unwrap();
        assert_eq!(removal.new_level, 0);
        assert!(env
            .world
            .with(|w| w.revoke_calls.iter().all(|(_, roles)| !roles.contains(&R1))));
    }

    #[tokio::test]
    async fn the_level_up_message_is_fixed_text_to_the_configured_channel_once() {
        let env = Env::new(Mode::Live);
        let r = awarded(env.msg(U1).await);
        assert!(r.posted);
        let posts = env.posts();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].channel_id, UP_CHANNEL);
        assert_eq!(posts[0].user_id, U1);
        assert_eq!(posts[0].content, level_up_text(U1, 1));
        assert_eq!(level_up_text(U1, 7), format!("<@{U1}> reached level 7."));
        assert_eq!(env.msg(U1).await, Ok(Observation::Cooldown));
        assert_eq!(env.posts().len(), 1, "a cooled-down message posts nothing");
    }

    #[tokio::test]
    async fn no_post_without_a_channel_or_without_a_level_up() {
        let mut env = Env::new(Mode::Live);
        env.settings.level_up_channel_id = None;
        assert!(!awarded(env.msg(U1).await).posted);
        assert!(env.posts().is_empty());
        let mut env = Env::new(Mode::Live);
        env.settings.curve.c = 100; // 10 XP per message, 100 per level
        let r = awarded(env.msg(U1).await);
        assert_eq!(r.leveled_up, None);
        assert!(env.posts().is_empty());
    }

    #[tokio::test]
    async fn a_failed_post_alerts_and_the_xp_and_roles_stay() {
        let env = Env::new(Mode::Live);
        env.poster.fail.store(true, Ordering::SeqCst);
        let r = awarded(env.msg(U1).await);
        assert!(!r.posted);
        assert_eq!(env.alerts.all(), vec![ALERT_POST_FAILED]);
        assert_eq!(env.row(U1).unwrap().xp, 10);
        assert_eq!(env.world.held(U1), vec![R1]);
    }

    // ---- deferred, failed, denied -------------------------------------------------------

    #[tokio::test]
    async fn a_restricted_members_rewards_are_deferred_and_granted_on_a_later_award() {
        let env = Env::new(Mode::Live);
        env.world.with(|w| w.restricted.insert(U1));
        let r = awarded(env.msg(U1).await);
        assert!(r.rewards.deferred && !r.rewards.settled);
        assert_eq!(env.row(U1).unwrap().xp, 10, "the XP still counts");
        assert_eq!(env.row(U1).unwrap().level, 0, "the level stays unsettled");
        assert!(env.world.held(U1).is_empty());
        assert!(
            env.alerts.all().is_empty(),
            "a deferral is expected, not an alert"
        );
        env.advance(60);
        let r = awarded(env.msg(U1).await);
        assert!(r.rewards.deferred);
        assert_eq!(env.row(U1).unwrap().xp, 20);
        // The member is released: the next award grants everything owed.
        env.world.with(|w| w.restricted.remove(&U1));
        env.advance(60);
        let r = awarded(env.msg(U1).await);
        assert!(r.rewards.settled && !r.rewards.deferred);
        assert_eq!(env.world.held(U1), vec![R1, R2, R3]);
        assert_eq!(env.row(U1).unwrap().level, 3);
    }

    #[tokio::test]
    async fn a_deferred_grant_holds_back_the_revoke_of_the_old_role() {
        let mut env = Env::new(Mode::Live);
        env.settings.stack = false;
        awarded(env.msg(U1).await);
        assert_eq!(env.world.held(U1), vec![R1]);
        env.world.with(|w| w.restricted.insert(U1));
        env.advance(60);
        awarded(env.msg(U1).await);
        assert_eq!(
            env.world.held(U1),
            vec![R1],
            "the member is not left with no reward at all"
        );
        env.world.with(|w| w.restricted.remove(&U1));
        env.advance(60);
        awarded(env.msg(U1).await);
        assert_eq!(env.world.held(U1), vec![R3]);
    }

    #[tokio::test]
    async fn a_failed_role_write_alerts_and_is_retried_by_the_next_award() {
        let env = Env::new(Mode::Live);
        env.world.with(|w| w.fail_roles = true);
        let r = awarded(env.msg(U1).await);
        assert_eq!((r.rewards.failed, r.rewards.settled), (1, false));
        assert_eq!(env.alerts.all(), vec![ALERT_ROLE_GRANT_FAILED]);
        assert_eq!(env.row(U1).unwrap().level, 0);
        env.world.with(|w| w.fail_roles = false);
        env.advance(60);
        awarded(env.msg(U1).await);
        assert_eq!(env.world.held(U1), vec![R1, R2]);
        assert_eq!(env.row(U1).unwrap().level, 2);
    }

    #[tokio::test]
    async fn a_failed_revoke_alerts_with_its_own_code() {
        let mut env = Env::new(Mode::Live);
        env.settings.stack = false;
        awarded(env.msg(U1).await);
        env.world.with(|w| {
            w.fail_roles = true;
        });
        env.advance(60);
        awarded(env.msg(U1).await);
        let alerts = env.alerts.all();
        assert!(alerts.contains(&ALERT_ROLE_GRANT_FAILED), "{alerts:?}");
        // Now only the revoke fails: the grant side is empty after a drop.
        let env = Env::new(Mode::Live);
        awarded(env.msg(U1).await);
        env.advance(60);
        awarded(env.msg(U1).await);
        env.world.with(|w| w.fail_roles = true);
        let r = env
            .rt()
            .remove_xp(&RemoveRequest {
                guild: HOME,
                user: U1,
                amount: 1_000,
            })
            .await
            .unwrap();
        assert_eq!((r.rewards.failed, r.rewards.settled), (2, false));
        assert_eq!(env.alerts.all(), vec![ALERT_ROLE_REVOKE_FAILED]);
    }

    #[tokio::test]
    async fn a_service_that_forgets_a_role_counts_as_failed() {
        let env = Env::new(Mode::Live);
        env.world.with(|w| w.drop_results = true);
        let r = awarded(env.msg(U1).await);
        assert_eq!((r.rewards.failed, r.rewards.settled), (1, false));
        assert_eq!(env.alerts.all(), vec![ALERT_ROLE_GRANT_FAILED]);
    }

    #[tokio::test]
    async fn a_refused_role_alerts_once_and_settles() {
        let env = Env::new(Mode::Live);
        env.world.with(|w| w.deny_roles = true);
        let r = awarded(env.msg(U1).await);
        assert_eq!((r.rewards.denied, r.rewards.settled), (1, true));
        assert_eq!(env.alerts.all(), vec![ALERT_ROLE_DENIED]);
        env.advance(60);
        awarded(env.msg(U1).await);
        assert_eq!(
            env.alerts.all().len(),
            2,
            "one alert per refused plan, not a retry storm"
        );
    }

    #[tokio::test]
    async fn a_failed_held_roles_lookup_fails_closed_and_is_retried() {
        let env = Env::new(Mode::Live);
        env.world.with(|w| w.fail_roles_lookup = true);
        let r = awarded(env.msg(U1).await);
        assert!(!r.rewards.settled);
        assert_eq!(env.alerts.all(), vec![ALERT_LOOKUP_FAILED]);
        assert!(env.world.with(|w| w.grant_calls.is_empty()));
        assert_eq!(env.row(U1).unwrap().xp, 10, "the XP still counts");
        env.world.with(|w| w.fail_roles_lookup = false);
        env.advance(60);
        awarded(env.msg(U1).await);
        assert_eq!(env.world.held(U1), vec![R1, R2]);
    }

    #[test]
    fn role_statuses_map_from_the_executors_outcomes() {
        assert_eq!(
            RoleStatus::from_outcome(RoleOutcome::Done),
            RoleStatus::Done
        );
        assert_eq!(
            RoleStatus::from_outcome(RoleOutcome::NoOp),
            RoleStatus::NoOp
        );
        assert_eq!(
            RoleStatus::from_outcome(RoleOutcome::Denied(DenyReason::SafewordRestricted)),
            RoleStatus::Deferred
        );
        assert_eq!(
            RoleStatus::from_outcome(RoleOutcome::Denied(DenyReason::ProtectedRole)),
            RoleStatus::Denied("protected_role")
        );
        assert_eq!(
            RoleStatus::from_outcome(RoleOutcome::Failed(FailCode::RateLimited)),
            RoleStatus::Failed("rate_limited")
        );
    }

    // ---- xp removal ----------------------------------------------------------------------

    #[tokio::test]
    async fn a_level_drop_after_a_removal_revokes_through_the_plan() {
        let env = Env::new(Mode::Live);
        for _ in 0..3 {
            awarded(env.msg(U1).await);
            env.advance(60);
        }
        assert_eq!(env.world.held(U1), vec![R1, R2, R3]);
        let r = env
            .rt()
            .remove_xp(&RemoveRequest {
                guild: HOME,
                user: U1,
                amount: 15,
            })
            .await
            .unwrap();
        assert_eq!((r.removed, r.new_level), (15, 1));
        assert_eq!(r.rewards.revoked, 2);
        assert_eq!(env.world.held(U1), vec![R1]);
        let row = env.row(U1).unwrap();
        assert_eq!((row.xp, row.level), (15, 1));
        assert_eq!(
            env.world.with(|w| w.revoke_calls.clone()),
            vec![(U1, vec![R2, R3])]
        );
    }

    #[tokio::test]
    async fn a_removal_saturates_at_zero_and_keeps_the_row() {
        let env = Env::new(Mode::Live);
        awarded(env.msg(U1).await);
        let r = env
            .rt()
            .remove_xp(&RemoveRequest {
                guild: HOME,
                user: U1,
                amount: u64::MAX,
            })
            .await
            .unwrap();
        assert_eq!((r.removed, r.new_level), (10, 0));
        assert_eq!(env.row(U1).unwrap().xp, 0);
        assert!(env.world.held(U1).is_empty());
    }

    #[tokio::test]
    async fn a_removal_refuses_zero_unknown_members_and_other_guilds() {
        let env = Env::new(Mode::Live);
        awarded(env.msg(U1).await);
        let rt = env.rt();
        assert_eq!(
            rt.remove_xp(&RemoveRequest {
                guild: HOME,
                user: U1,
                amount: 0
            })
            .await,
            Err(RuntimeError::InvalidAmount)
        );
        assert_eq!(
            rt.remove_xp(&RemoveRequest {
                guild: HOME,
                user: U2,
                amount: 5
            })
            .await,
            Err(RuntimeError::NoSuchMember)
        );
        assert_eq!(
            rt.remove_xp(&RemoveRequest {
                guild: OTHER_GUILD,
                user: U1,
                amount: 5
            })
            .await,
            Err(RuntimeError::WrongGuild)
        );
        assert_eq!(env.row(U1).unwrap().xp, 10);
    }

    #[tokio::test]
    async fn a_removal_in_shadow_lowers_xp_and_writes_no_role() {
        let env = Env::new(Mode::Shadow);
        awarded(env.msg(U1).await);
        let r = env
            .rt()
            .remove_xp(&RemoveRequest {
                guild: HOME,
                user: U1,
                amount: 4,
            })
            .await
            .unwrap();
        assert_eq!((r.removed, r.rewards), (4, RewardReport::default()));
        assert_eq!(env.row(U1).unwrap().xp, 6);
        assert!(env
            .world
            .with(|w| w.grant_calls.is_empty() && w.revoke_calls.is_empty()));
        let off = Env::new(Mode::Off);
        assert_eq!(
            off.rt()
                .remove_xp(&RemoveRequest {
                    guild: HOME,
                    user: U1,
                    amount: 4
                })
                .await,
            Err(RuntimeError::Disabled)
        );
    }

    // ---- the race, concurrency, isolation -----------------------------------------------

    #[tokio::test]
    async fn a_racing_award_that_lands_between_the_read_and_the_write_is_not_overwritten() {
        let path = scratch("cas-race");
        let p = path.to_str().unwrap().to_string();
        let env = Env::with_repo(Repository::open(&p, &[]).unwrap(), Mode::Live);
        // The rival writes its award after this runtime has read "no row" but before it writes.
        let rival_path = p.clone();
        let fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fired2 = fired.clone();
        *env.rng.hook.lock().unwrap() = Some(Box::new(move || {
            if fired2.swap(true, Ordering::SeqCst) {
                return;
            }
            let mut rival = Repository::open(&rival_path, &[]).unwrap();
            let w = AwardWrite {
                guild: HOME,
                user: U1,
                expected: None,
                new_xp: 10,
                new_last_award_at: 1_000_000,
            };
            assert!(rival.upsert_award(&w).unwrap());
        }));
        assert_eq!(
            env.msg(U1).await,
            Ok(Observation::Cooldown),
            "the retry sees the rival's award"
        );
        assert_eq!(
            env.row(U1).unwrap().xp,
            10,
            "exactly one award, the rival's"
        );
        assert!(fired.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn a_racing_update_of_an_existing_row_is_not_overwritten_either() {
        let path = scratch("cas-race-update");
        let p = path.to_str().unwrap().to_string();
        let env = Env::with_repo(Repository::open(&p, &[]).unwrap(), Mode::Live);
        awarded(env.msg(U1).await); // xp 10 at t=1_000_000
        env.advance(60);
        let fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fired2 = fired.clone();
        *env.rng.hook.lock().unwrap() = Some(Box::new(move || {
            if fired2.swap(true, Ordering::SeqCst) {
                return;
            }
            // The rival awards (50 XP in total) at the very same second, after our read.
            let mut rival = Repository::open(&p, &[]).unwrap();
            let w = AwardWrite {
                guild: HOME,
                user: U1,
                expected: Some(Expected {
                    xp: 10,
                    last_award_at: Some(1_000_000),
                }),
                new_xp: 50,
                new_last_award_at: 1_000_060,
            };
            assert!(rival.upsert_award(&w).unwrap());
        }));
        assert_eq!(env.msg(U1).await, Ok(Observation::Cooldown));
        let row = env.row(U1).unwrap();
        assert_eq!(
            (row.xp, row.last_award_at),
            (50, Some(1_000_060)),
            "the rival's write stands; ours was not blindly written over it"
        );
    }

    #[tokio::test]
    async fn a_lost_race_without_a_cooldown_awards_on_top_of_the_winner() {
        let path = scratch("cas-race-no-cd");
        let p = path.to_str().unwrap().to_string();
        let mut env = Env::with_repo(Repository::open(&p, &[]).unwrap(), Mode::Live);
        env.settings.award.cooldown_secs = 0;
        let fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fired2 = fired.clone();
        *env.rng.hook.lock().unwrap() = Some(Box::new(move || {
            if fired2.swap(true, Ordering::SeqCst) {
                return;
            }
            let mut rival = Repository::open(&p, &[]).unwrap();
            let w = AwardWrite {
                guild: HOME,
                user: U1,
                expected: None,
                new_xp: 10,
                new_last_award_at: 1_000_000,
            };
            assert!(rival.upsert_award(&w).unwrap());
        }));
        awarded(env.msg(U1).await);
        assert_eq!(
            env.row(U1).unwrap().xp,
            20,
            "the rival's 10 and ours: no lost update"
        );
    }

    #[tokio::test]
    async fn a_writer_that_keeps_losing_gives_up_with_a_stable_code() {
        let path = scratch("cas-storm");
        let p = path.to_str().unwrap().to_string();
        let mut env = Env::with_repo(Repository::open(&p, &[]).unwrap(), Mode::Live);
        env.settings.award.cooldown_secs = 0;
        let n = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let n2 = n.clone();
        *env.rng.hook.lock().unwrap() = Some(Box::new(move || {
            let i = n2.fetch_add(1, Ordering::SeqCst);
            let mut rival = Repository::open(&p, &[]).unwrap();
            let expected = if i == 0 {
                None
            } else {
                Some(Expected {
                    xp: i * 10,
                    last_award_at: Some(1_000_000),
                })
            };
            let w = AwardWrite {
                guild: HOME,
                user: U1,
                expected,
                new_xp: (i + 1) * 10,
                new_last_award_at: 1_000_000,
            };
            assert!(rival.upsert_award(&w).unwrap());
        }));
        assert_eq!(env.msg(U1).await, Err(RuntimeError::Contended));
        assert_eq!(n.load(Ordering::SeqCst), u64::from(MAX_CAS_ATTEMPTS));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn simultaneous_messages_award_once() {
        for round in 0..20 {
            let path = scratch(&format!("concurrent-{round}"));
            let env = Arc::new(Env::with_repo(
                Repository::open(path.to_str().unwrap(), &[]).unwrap(),
                Mode::Live,
            ));
            env.world.with(|w| w.yield_lookups = true);
            let mut tasks = Vec::new();
            for _ in 0..8 {
                let env = env.clone();
                tasks.push(tokio::spawn(async move { env.msg(U1).await }));
            }
            let mut awards = 0;
            for t in tasks {
                match t.await.unwrap() {
                    Ok(Observation::Awarded(_)) => awards += 1,
                    Ok(Observation::Cooldown) => {}
                    other => panic!("unexpected {other:?}"),
                }
            }
            assert_eq!(awards, 1, "round {round}");
            assert_eq!(env.row(U1).unwrap().xp, 10);
            assert_eq!(env.posts().len(), 1);
            assert_eq!(env.world.held(U1), vec![R1]);
        }
    }

    #[tokio::test]
    async fn the_home_guild_runtime_never_touches_another_guilds_rows() {
        let env = Env::new(Mode::Live);
        {
            let mut repo = env.repo.lock().unwrap();
            let w = AwardWrite {
                guild: OTHER_GUILD,
                user: U1,
                expected: None,
                new_xp: 500,
                new_last_award_at: 1,
            };
            assert!(repo.upsert_award(&w).unwrap());
        }
        awarded(env.msg(U1).await);
        env.rt()
            .remove_xp(&RemoveRequest {
                guild: HOME,
                user: U1,
                amount: 5,
            })
            .await
            .unwrap();
        assert_eq!(
            env.repo
                .lock()
                .unwrap()
                .get(OTHER_GUILD, U1)
                .unwrap()
                .unwrap()
                .xp,
            500
        );
        assert_eq!(env.row(U1).unwrap().xp, 5);
    }

    // ---- store failures, leakage ---------------------------------------------------------

    #[tokio::test]
    async fn a_corrupt_row_is_a_stable_code_and_an_alert_never_a_panic() {
        let env = Env::new(Mode::Live);
        env.repo
            .lock()
            .unwrap()
            .connection()
            .execute_batch(&format!(
                "INSERT INTO xp_members VALUES ('{HOME}', '{U1}', 'oops', 0, NULL);"
            ))
            .unwrap();
        assert_eq!(env.msg(U1).await, Err(RuntimeError::CorruptState));
        assert_eq!(env.alerts.all(), vec![ALERT_STORE_FAILED]);
        assert_eq!(RuntimeError::CorruptState.code(), "corrupt_state");
        assert_eq!(
            env.rt()
                .remove_xp(&RemoveRequest {
                    guild: HOME,
                    user: U1,
                    amount: 5
                })
                .await,
            Err(RuntimeError::CorruptState)
        );
        assert_eq!(
            env.rt().ranking(HOME, 10).await,
            Err(RuntimeError::CorruptState)
        );
        // A different member is unaffected.
        awarded(env.msg(U2).await);
    }

    #[test]
    fn every_error_code_is_distinct_and_carries_no_data() {
        let all = [
            RuntimeError::Disabled,
            RuntimeError::WrongGuild,
            RuntimeError::CorruptState,
            RuntimeError::StoreUnavailable,
            RuntimeError::InvalidInput,
            RuntimeError::LookupFailed,
            RuntimeError::Contended,
            RuntimeError::NoSuchMember,
            RuntimeError::InvalidAmount,
        ];
        let codes: std::collections::HashSet<_> = all.iter().map(|e| e.code()).collect();
        assert_eq!(codes.len(), all.len());
        assert_eq!(
            RuntimeError::from(RepoError::CorruptRow),
            RuntimeError::CorruptState
        );
        assert_eq!(
            RuntimeError::from(RepoError::InvalidInput),
            RuntimeError::InvalidInput
        );
        assert_eq!(
            RuntimeError::from(RepoError::Storage(crate::storage::StorageError::Sqlite)),
            RuntimeError::StoreUnavailable
        );
    }

    #[tokio::test]
    async fn nothing_private_reaches_an_error_an_alert_or_a_debug_line() {
        let mut env = Env::new(Mode::Live);
        env.settings.guild_id = Some(SENTINEL_GUILD);
        let mut seen = String::new();
        let ev = MessageEvent {
            channel: facts(SENTINEL_GUILD, CHANNEL),
            user_id: SENTINEL_USER,
        };
        // A normal award, a cooldown, failed writes, a refused role, a failed post, a corrupt row.
        seen += &format!("{:?}", env.rt().on_message(&ev).await);
        seen += &format!("{:?}", env.rt().on_message(&ev).await);
        env.world.with(|w| w.fail_roles = true);
        env.advance(60);
        seen += &format!("{:?}", env.rt().on_message(&ev).await);
        env.world.with(|w| {
            w.fail_roles = false;
            w.deny_roles = true;
        });
        env.advance(60);
        seen += &format!("{:?}", env.rt().on_message(&ev).await);
        env.poster.fail.store(true, Ordering::SeqCst);
        env.advance(60);
        seen += &format!("{:?}", env.rt().on_message(&ev).await);
        let removal = RemoveRequest {
            guild: SENTINEL_GUILD,
            user: SENTINEL_USER,
            amount: 3,
        };
        seen += &format!("{removal:?} {:?}", env.rt().remove_xp(&removal).await);
        env.world.with(|w| w.fail_lookup = true);
        env.advance(60);
        let err = env.rt().on_message(&ev).await.unwrap_err();
        seen += &format!("{err:?} {err}");
        env.repo
            .lock()
            .unwrap()
            .connection()
            .execute_batch(&format!(
                "UPDATE xp_members SET xp = 'x' WHERE user = '{SENTINEL_USER}';"
            ))
            .unwrap();
        env.world.with(|w| w.fail_lookup = false);
        let err = env.rt().on_message(&ev).await.unwrap_err();
        seen += &format!("{err:?} {err}");
        seen += &format!("{:?}", env.alerts.all());
        seen += &format!("{:?}", env.posts());
        seen += &format!(
            "{:?}",
            RoleChange {
                guild: SENTINEL_GUILD,
                user: SENTINEL_USER,
                roles: vec![R1],
                held: vec![]
            }
        );
        for needle in [SENTINEL_USER.to_string(), SENTINEL_GUILD.to_string()] {
            assert!(!seen.contains(&needle), "{needle} leaked into: {seen}");
        }
        assert!(
            !env.alerts.all().is_empty(),
            "the scenario must really have raised alerts"
        );
    }

    // ---- ranking -------------------------------------------------------------------------

    async fn fill(env: &Env, users: &[(u64, u64)]) {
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

    #[tokio::test]
    async fn the_ranking_hides_members_who_left_and_keeps_their_rows() {
        let env = Env::new(Mode::Live);
        fill(&env, &[(11, 500), (12, 400), (13, 300), (14, 200)]).await;
        env.world.with(|w| {
            w.gone.insert(12);
        });
        let r = env.rt().ranking(HOME, 10).await.unwrap();
        assert!(r.complete);
        assert_eq!(
            r.entries.iter().map(|e| e.user).collect::<Vec<_>>(),
            vec![11, 13, 14]
        );
        assert_eq!(
            env.repo.lock().unwrap().get(HOME, 12).unwrap().unwrap().xp,
            400
        );
        // Coming back restores the rank with the XP intact.
        env.world.with(|w| w.gone.clear());
        assert_eq!(env.rt().ranking(HOME, 10).await.unwrap().entries.len(), 4);
    }

    #[tokio::test]
    async fn the_ranking_stops_when_it_has_enough_and_says_it_is_incomplete() {
        let env = Env::new(Mode::Live);
        let users: Vec<(u64, u64)> = (1..=60u64).map(|u| (u + 100, 1_000 - u)).collect();
        fill(&env, &users).await;
        let r = env.rt().ranking(HOME, 30).await.unwrap();
        assert_eq!(r.entries.len(), 30);
        assert!(!r.complete);
        let all = env.rt().ranking(HOME, usize::MAX).await.unwrap();
        assert_eq!((all.entries.len(), all.complete), (60, true));
    }

    #[tokio::test]
    async fn the_ranking_scan_is_bounded_and_says_so() {
        let env = Env::new(Mode::Live);
        {
            let mut repo = env.repo.lock().unwrap();
            let tx_users = MAX_RANKING_SCAN as u64 + 50;
            repo.connection().execute_batch("BEGIN").unwrap();
            for u in 1..=tx_users {
                let w = AwardWrite {
                    guild: HOME,
                    user: u + 1_000,
                    expected: None,
                    new_xp: u,
                    new_last_award_at: 1,
                };
                assert!(repo.upsert_award(&w).unwrap());
            }
            repo.connection().execute_batch("COMMIT").unwrap();
        }
        let r = env.rt().ranking(HOME, usize::MAX).await.unwrap();
        assert_eq!(r.entries.len(), MAX_RANKING_SCAN);
        assert!(!r.complete);
    }

    #[tokio::test]
    async fn the_ranking_obeys_the_guild_gate_and_fails_closed_on_a_lookup_error() {
        let env = Env::new(Mode::Live);
        fill(&env, &[(11, 5)]).await;
        assert_eq!(
            env.rt().ranking(OTHER_GUILD, 10).await,
            Err(RuntimeError::WrongGuild)
        );
        assert_eq!(env.world.calls(), 0);
        env.world.with(|w| w.fail_lookup = true);
        assert_eq!(
            env.rt().ranking(HOME, 10).await,
            Err(RuntimeError::LookupFailed)
        );
        assert_eq!(
            Env::new(Mode::Off).rt().ranking(HOME, 10).await,
            Err(RuntimeError::Disabled)
        );
    }

    // ---- the seeded model sweep ----------------------------------------------------------

    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 33
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    #[derive(Default, Clone)]
    struct ModelMember {
        xp: u64,
        last: Option<i64>,
        settled: u32,
        roles: std::collections::BTreeSet<u64>,
    }

    fn model_level(xp: u64) -> u32 {
        (xp / 10) as u32 // the sweep's curve: 10 XP per level
    }

    fn model_desired(
        rewards: &[(u32, u64)],
        level: u32,
        stack: bool,
        protected: &[u64],
    ) -> std::collections::BTreeSet<u64> {
        let mut out = std::collections::BTreeSet::new();
        if stack {
            for (l, r) in rewards {
                if *l <= level && !protected.contains(r) {
                    out.insert(*r);
                }
            }
        } else {
            let mut best: Option<(u32, u64)> = None;
            for (l, r) in rewards {
                if *l <= level && best.is_none_or(|(bl, _)| *l > bl) {
                    best = Some((*l, *r));
                }
            }
            if let Some((_, r)) = best {
                if !protected.contains(&r) {
                    out.insert(r);
                }
            }
        }
        out
    }

    /// What the model needs to know about the world to reconcile one member.
    struct ModelWorld<'a> {
        rewards: &'a [(u32, u64)],
        stack: bool,
        protected: &'a [u64],
        restricted: bool,
        failing: bool,
    }

    /// The model's own reconcile: the same contract, written independently and simply.
    fn model_reconcile(m: &mut ModelMember, target: u32, w: &ModelWorld<'_>) {
        if m.settled == target {
            return;
        }
        // A protected role is neither granted nor revoked, so it is left out of both sets.
        let want = model_desired(w.rewards, target, w.stack, w.protected);
        let have = model_desired(w.rewards, m.settled, w.stack, w.protected);
        let grant: Vec<u64> = want.difference(&have).copied().collect();
        let revoke: Vec<u64> = have.difference(&want).copied().collect();
        let mut ok = true;
        let mut deferred = false;
        if !grant.is_empty() {
            if w.restricted {
                deferred = true;
                ok = false;
            } else if w.failing {
                ok = false;
            } else {
                m.roles.extend(grant);
            }
        }
        if !deferred && !revoke.is_empty() {
            if w.failing {
                ok = false;
            } else {
                for r in revoke {
                    m.roles.remove(&r);
                }
            }
        }
        if ok {
            m.settled = target;
        }
    }

    #[tokio::test]
    async fn five_hundred_seeded_sequences_agree_with_the_model() {
        let rewards = vec![(1u32, R1), (2, R2), (4, R3), (4, R4)];
        for seed in 0..500u64 {
            let mut rng = Lcg(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32);
            let stack = rng.below(2) == 0;
            let protected: Vec<u64> = if rng.below(3) == 0 { vec![R2] } else { vec![] };
            let mut env = Env::new(Mode::Live);
            env.settings.rewards = rewards.clone();
            env.settings.stack = stack;
            env.settings.award.min = 3;
            env.settings.award.max = 14;
            env.settings.award.cooldown_secs = 30;
            env.world
                .with(|w| w.protected = protected.iter().copied().collect());
            let users = [31u64, 32, 33];
            let mut model: std::collections::HashMap<u64, ModelMember> =
                users.iter().map(|u| (*u, ModelMember::default())).collect();
            let mut restricted = std::collections::HashSet::new();
            let mut failing = false;
            let mut now = 1_000_000i64;
            for step in 0..40 {
                let user = users[rng.below(3) as usize];
                let ctx = format!("seed {seed} step {step}");
                match rng.below(10) {
                    0 => {
                        if !restricted.remove(&user) {
                            restricted.insert(user);
                        }
                        env.world
                            .with(|w| w.restricted = restricted.iter().copied().collect());
                    }
                    1 => {
                        failing = !failing;
                        env.world.with(|w| w.fail_roles = failing);
                    }
                    2 | 3 => {
                        let amount = rng.below(45);
                        let result = env
                            .rt()
                            .remove_xp(&RemoveRequest {
                                guild: HOME,
                                user,
                                amount,
                            })
                            .await;
                        let m = model.get_mut(&user).unwrap();
                        if amount == 0 {
                            assert_eq!(result, Err(RuntimeError::InvalidAmount), "{ctx}");
                        } else if m.last.is_none() {
                            assert_eq!(result, Err(RuntimeError::NoSuchMember), "{ctx}");
                        } else {
                            let removed = amount.min(m.xp);
                            m.xp -= removed;
                            let r = result.unwrap_or_else(|e| panic!("{ctx}: {e}"));
                            assert_eq!(r.removed, removed, "{ctx}");
                            model_reconcile(
                                m,
                                model_level(m.xp),
                                &ModelWorld {
                                    rewards: &rewards,
                                    stack,
                                    protected: &protected,
                                    restricted: restricted.contains(&user),
                                    failing,
                                },
                            );
                        }
                    }
                    _ => {
                        now += rng.below(80) as i64;
                        env.clock.0.store(now, Ordering::SeqCst);
                        let roll = rng.next();
                        env.rng.roll.store(roll, Ordering::SeqCst);
                        let result = env.msg(user).await;
                        let m = model.get_mut(&user).unwrap();
                        let cooling = m.last.is_some_and(|l| now - l < 30);
                        if cooling {
                            assert_eq!(result, Ok(Observation::Cooldown), "{ctx}");
                        } else {
                            let gained = 3 + (roll % 12) as u32;
                            m.xp += u64::from(gained);
                            m.last = Some(now);
                            let report = awarded(result);
                            assert_eq!(report.gained, gained, "{ctx}");
                            model_reconcile(
                                m,
                                model_level(m.xp),
                                &ModelWorld {
                                    rewards: &rewards,
                                    stack,
                                    protected: &protected,
                                    restricted: restricted.contains(&user),
                                    failing,
                                },
                            );
                        }
                    }
                }
                for u in users {
                    let m = &model[&u];
                    match env.row(u) {
                        None => assert!(m.last.is_none(), "{ctx}: row missing for {u}"),
                        Some(row) => {
                            assert_eq!(row.xp, m.xp, "{ctx}: xp of {u}");
                            assert_eq!(row.last_award_at, m.last, "{ctx}: last_award_at of {u}");
                            assert_eq!(row.level, m.settled, "{ctx}: settled level of {u}");
                        }
                    }
                    assert_eq!(
                        env.world.held(u),
                        m.roles.iter().copied().collect::<Vec<_>>(),
                        "{ctx}: roles of {u}"
                    );
                }
            }
            // Liveness: release everybody, stop failing, and one award each (past the cooldown)
            // must leave every member holding exactly the roles their level calls for.
            restricted.clear();
            env.world.with(|w| {
                w.restricted.clear();
                w.fail_roles = false;
            });
            for u in users {
                now += 100;
                env.clock.0.store(now, Ordering::SeqCst);
                env.rng.roll.store(1, Ordering::SeqCst);
                let _ = env.msg(u).await.unwrap();
                let row = env.row(u).unwrap();
                assert_eq!(
                    row.level,
                    model_level(row.xp),
                    "seed {seed}: liveness, member {u} settled"
                );
                let want: Vec<u64> =
                    model_desired(&rewards, model_level(row.xp), stack, &protected)
                        .into_iter()
                        .collect();
                assert_eq!(
                    env.world.held(u),
                    want,
                    "seed {seed}: liveness, roles of {u}"
                );
            }
        }
    }
}

/// LV-D1, LV-D2 and LV-D5 at the runtime: erasure wins over an in-flight award, level operations
/// of one member are serialized, and a settle that loses is looked at again.
///
/// The `d1`, `d2` and `d5` tests port the audit repro tests (CLASS-L, section 2). Synthetic ids
/// only.
#[cfg(test)]
mod member_race_tests {
    use super::fakes::*;
    use super::*;
    use crate::levels::repository::{AwardWrite, Expected, RemoveWrite, SettleWrite};
    use crate::levels::retention;
    use crate::storage;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    const U1: u64 = 2_000_001;
    const U2: u64 = 2_000_002;
    /// A role the levels feature does not manage.
    const STRAY_ROLE: u64 = 9_000_001;

    fn scratch(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("lv-rt-tests")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("core.sqlite")
    }

    fn file_env(name: &str, mode: Mode) -> (Env, String) {
        let path = scratch(name);
        let p = path.to_str().unwrap().to_string();
        (Env::with_repo(Repository::open(&p, &[]).unwrap(), mode), p)
    }

    fn award_report(o: Result<Observation, RuntimeError>) -> AwardReport {
        match o {
            Ok(Observation::Awarded(report)) => report,
            other => panic!("expected an award, got {other:?}"),
        }
    }

    /// The reward roles a member at `level` holds in `settings()` (stacking, L1..L3).
    fn roles_at(level: u32) -> Vec<u64> {
        (1..=level.min(3)).map(|l| R1 + u64::from(l) - 1).collect()
    }

    type AfterGrant = Box<dyn Fn(&World) + Send + Sync>;

    /// A role service in front of the world fake. A grant or revoke yields to other tasks first
    /// (the real call is an HTTP request), and an optional hook runs once right after the first
    /// grant landed: "another writer acts while this call is in flight".
    struct HookedRoles<'a> {
        world: &'a World,
        grant_yields: usize,
        revoke_yields: usize,
        after_grant: Option<AfterGrant>,
        fired: AtomicBool,
        revoke_status: Option<RoleStatus>,
    }

    impl<'a> HookedRoles<'a> {
        fn new(world: &'a World, grant_yields: usize, revoke_yields: usize) -> Self {
            HookedRoles {
                world,
                grant_yields,
                revoke_yields,
                after_grant: None,
                fired: AtomicBool::new(false),
                revoke_status: None,
            }
        }
        /// Every revoke answers `status` for each role asked, without touching the world.
        fn answering_revokes_with(mut self, status: RoleStatus) -> Self {
            self.revoke_status = Some(status);
            self
        }
        fn with_hook(mut self, hook: impl Fn(&World) + Send + Sync + 'static) -> Self {
            self.after_grant = Some(Box::new(hook));
            self
        }
    }

    impl RoleService for HookedRoles<'_> {
        fn is_protected(&self, role_id: u64) -> bool {
            self.world.is_protected(role_id)
        }
        fn grant(&self, change: RoleChange) -> BoxFuture<'_, Vec<(u64, RoleStatus)>> {
            Box::pin(async move {
                for _ in 0..self.grant_yields {
                    tokio::task::yield_now().await;
                }
                let out = self.world.grant(change).await;
                if let Some(hook) = &self.after_grant {
                    if !self.fired.swap(true, Ordering::SeqCst) {
                        hook(self.world);
                    }
                }
                out
            })
        }
        fn revoke(&self, change: RoleChange) -> BoxFuture<'_, Vec<(u64, RoleStatus)>> {
            Box::pin(async move {
                for _ in 0..self.revoke_yields {
                    tokio::task::yield_now().await;
                }
                match self.revoke_status {
                    Some(status) => {
                        self.world
                            .with(|w| w.revoke_calls.push((change.user, change.roles.clone())));
                        change.roles.iter().map(|role| (*role, status)).collect()
                    }
                    None => self.world.revoke(change).await,
                }
            })
        }
    }

    fn runtime_with<'a>(env: &'a Env, roles: &'a dyn RoleService) -> Runtime<'a> {
        Runtime {
            settings: &env.settings,
            scope: &env.scope,
            repo: &env.repo,
            members: &env.world,
            roles,
            clock: &env.clock,
            rng: &env.rng,
            poster: &env.poster,
            alerts: &env.alerts,
            member_locks: &env.member_locks,
        }
    }

    fn removal(amount: u64) -> RemoveRequest {
        RemoveRequest {
            guild: HOME,
            user: U1,
            amount,
        }
    }

    /// U1 at 20 XP, settled level 2, holding R1 and R2; the clock is a cooldown past the last award.
    async fn member_at_level_two(env: &Env) {
        env.msg(U1).await.unwrap();
        env.advance(60);
        env.msg(U1).await.unwrap();
        let row = env.row(U1).unwrap();
        assert_eq!((row.xp, row.level), (20, 2));
        assert_eq!(env.world.held(U1), vec![R1, R2]);
        env.advance(60);
    }

    // ---- D1: per-member serialization --------------------------------------------------

    #[tokio::test]
    async fn d1_award_reconcile_racing_a_staff_removal_leaves_no_stale_reward_role() {
        let env = Env::new(Mode::Live);
        member_at_level_two(&env).await;
        // A's grant of the new reward role is in flight (it yields) while B, a staff removal,
        // could run to completion.
        let roles = HookedRoles::new(&env.world, 3, 0);
        let rt = runtime_with(&env, &roles);
        let (ev, rm) = (event(U1), removal(25));
        let (a, b) = tokio::join!(rt.on_message(&ev), rt.remove_xp(&rm));
        assert!(matches!(a, Ok(Observation::Awarded(_))), "{a:?}");
        assert!(b.is_ok(), "{b:?}");
        let row = env.row(U1).unwrap();
        assert_eq!(row.xp, 5);
        assert_eq!(
            row.level,
            env.rt().level_of(row.xp),
            "nothing may be owed after both calls"
        );
        assert_eq!(
            env.world.held(U1),
            Vec::<u64>::new(),
            "a member at level 0 holds no reward role"
        );
        // One more ordinary award later: exactly the level-1 role.
        env.advance(60);
        env.msg(U1).await.unwrap();
        assert_eq!(env.world.held(U1), vec![R1]);
    }

    #[tokio::test]
    async fn d1_mirror_order_removal_first_then_award() {
        let env = Env::new(Mode::Live);
        member_at_level_two(&env).await;
        // B's revoke is in flight (it yields) while A could run.
        let roles = HookedRoles::new(&env.world, 0, 3);
        let rt = runtime_with(&env, &roles);
        let (ev, rm) = (event(U1), removal(15));
        let (b, a) = tokio::join!(rt.remove_xp(&rm), rt.on_message(&ev));
        assert!(b.is_ok(), "{b:?}");
        assert!(matches!(a, Ok(Observation::Awarded(_))), "{a:?}");
        let row = env.row(U1).unwrap();
        assert_eq!((row.xp, row.level), (15, 1));
        assert_eq!(env.world.held(U1), vec![R1]);
    }

    #[tokio::test]
    async fn d1_two_awards_racing_a_removal_end_settled_and_holding_the_planned_roles() {
        let mut env = Env::new(Mode::Live);
        env.settings.award.cooldown_secs = 0;
        member_at_level_two(&env).await;
        let roles = HookedRoles::new(&env.world, 2, 2);
        let rt = runtime_with(&env, &roles);
        let (ev, rm) = (event(U1), removal(25));
        let (a1, a2, b) = tokio::join!(rt.on_message(&ev), rt.on_message(&ev), rt.remove_xp(&rm));
        for (name, r) in [
            ("a1", a1.map(|_| ())),
            ("a2", a2.map(|_| ())),
            ("b", b.map(|_| ())),
        ] {
            assert_eq!(r, Ok(()), "{name}");
        }
        let row = env.row(U1).unwrap();
        let reached = env.rt().level_of(row.xp);
        assert_eq!(row.level, reached, "settled must equal reached");
        assert_eq!(env.world.held(U1), roles_at(reached));
    }

    // ---- the lock itself ---------------------------------------------------------------

    #[tokio::test]
    async fn the_member_lock_excludes_the_same_member_only() {
        let locks = MemberLocks::new();
        let held = locks.lock(HOME, U1).await;
        assert!(
            tokio::time::timeout(Duration::from_millis(50), locks.lock(HOME, U1))
                .await
                .is_err(),
            "the same member must wait"
        );
        let _other_user = tokio::time::timeout(Duration::from_secs(5), locks.lock(HOME, U2))
            .await
            .expect("another member is not blocked");
        let _other_guild =
            tokio::time::timeout(Duration::from_secs(5), locks.lock(OTHER_GUILD, U1))
                .await
                .expect("the same user id in another guild is not blocked");
        drop(held);
        let _again = tokio::time::timeout(Duration::from_secs(5), locks.lock(HOME, U1))
            .await
            .expect("released when the guard drops");
    }

    #[tokio::test]
    async fn a_dropped_waiter_does_not_leave_the_member_locked() {
        let locks = MemberLocks::new();
        let held = locks.lock(HOME, U1).await;
        // The timed-out wait is dropped (cancelled) mid-wait.
        let _ = tokio::time::timeout(Duration::from_millis(20), locks.lock(HOME, U1)).await;
        drop(held);
        let _again = tokio::time::timeout(Duration::from_secs(5), locks.lock(HOME, U1))
            .await
            .expect("a cancelled waiter must not wedge the member");
    }

    #[tokio::test]
    async fn the_lock_registry_does_not_grow_without_bound() {
        let locks = MemberLocks::new();
        for user in 1..=5_000u64 {
            let _guard = locks.lock(HOME, user).await;
        }
        assert!(
            locks.tracked() <= 1_100,
            "idle members must be forgotten, tracked {}",
            locks.tracked()
        );
        // A held lock is never forgotten.
        let held = locks.lock(HOME, 9_999_999).await;
        for user in 1..=5_000u64 {
            let _guard = tokio::time::timeout(Duration::from_secs(5), locks.lock(HOME, user))
                .await
                .expect("another member must not wait for the held one");
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(30), locks.lock(HOME, 9_999_999))
                .await
                .is_err(),
            "pruning must keep a held member's lock"
        );
        drop(held);
    }

    #[tokio::test]
    async fn on_message_waits_for_the_member_lock_before_the_bot_lookup() {
        let env = Env::new(Mode::Live);
        let guard = env.member_locks.lock(HOME, U1).await;
        let waiting = tokio::time::timeout(Duration::from_millis(50), env.msg(U1)).await;
        assert!(waiting.is_err(), "the message must wait for the member");
        assert_eq!(
            env.world.with(|w| w.lookups),
            0,
            "no bot lookup before the lock is held"
        );
        assert_eq!(env.row(U1), None);
        // Another member is not held up.
        let other = tokio::time::timeout(Duration::from_secs(5), env.msg(U2))
            .await
            .expect("another member must not wait for this one");
        award_report(other);
        drop(guard);
        award_report(env.msg(U1).await);
        assert_eq!(env.row(U1).unwrap().xp, 10);
    }

    #[tokio::test]
    async fn remove_xp_waits_for_the_member_lock_before_it_reads() {
        let env = Env::new(Mode::Live);
        award_report(env.msg(U1).await);
        let guard = env.member_locks.lock(HOME, U1).await;
        let waiting =
            tokio::time::timeout(Duration::from_millis(50), env.rt().remove_xp(&removal(5))).await;
        assert!(waiting.is_err(), "the removal must wait for the member");
        assert_eq!(env.row(U1).unwrap().xp, 10, "nothing was written");
        drop(guard);
        assert!(env.rt().remove_xp(&removal(5)).await.is_ok());
        assert_eq!(env.row(U1).unwrap().xp, 5);
    }

    // ---- D2: erasure wins over an award in flight --------------------------------------

    /// The hook runs between the runtime's read of the row and its compare-and-swap write.
    async fn erase_during_award(name: &str, ban: bool) {
        let (env, p) = file_env(name, Mode::Live);
        env.msg(U1).await.unwrap();
        env.advance(60);
        let posts_before = env.posts().len();
        let fired = Arc::new(AtomicBool::new(false));
        let fired2 = fired.clone();
        *env.rng.hook.lock().unwrap() = Some(Box::new(move || {
            if fired2.swap(true, Ordering::SeqCst) {
                return;
            }
            if ban {
                let mut conn = storage::open(&p, &[]).unwrap();
                retention::migrate(&mut conn).unwrap();
                retention::forget_all(&mut conn, HOME, U1).unwrap();
            } else {
                let mut other = Repository::open(&p, &[]).unwrap();
                other.forget(HOME, U1).unwrap();
            }
        }));
        let a = env.msg(U1).await;
        assert!(fired.load(Ordering::SeqCst));
        assert_eq!(env.row(U1), None, "{name}: the erased member stays erased");
        assert_eq!(
            a,
            Err(RuntimeError::NoSuchMember),
            "{name}: the award stops with a stable code"
        );
        assert!(
            env.alerts.all().is_empty(),
            "{name}: an erasure is not an alert"
        );
        assert_eq!(env.posts().len(), posts_before, "{name}: nothing is posted");
    }

    #[tokio::test]
    async fn d2a_ban_forget_all_is_not_undone_by_an_award_in_flight() {
        erase_during_award("d2a", true).await;
    }

    #[tokio::test]
    async fn d2c_privacy_erasure_is_not_undone_by_an_award_in_flight() {
        erase_during_award("d2c", false).await;
    }

    /// A ban that starts while a FIRST award is in flight: there is no row to delete yet, so
    /// only holding the member's lock keeps the row from appearing afterwards.
    #[tokio::test]
    async fn d2b_first_award_in_flight_does_not_recreate_a_row_after_a_ban() {
        let (env, p) = file_env("d2b", Mode::Live);
        env.world.with(|w| w.yield_lookups = true);
        let ban = async {
            let _member = env.member_locks.lock(HOME, U1).await;
            let mut conn = storage::open(&p, &[]).unwrap();
            retention::migrate(&mut conn).unwrap();
            retention::forget_all(&mut conn, HOME, U1).unwrap();
            // The member is gone, so the real bot lookup fails closed from now on.
            env.world.with(|w| w.fail_lookup = true);
        };
        let (a, ()) = tokio::join!(env.msg(U1), ban);
        assert!(a.is_ok() || a == Err(RuntimeError::LookupFailed), "{a:?}");
        assert_eq!(
            env.row(U1),
            None,
            "the banned member's row must stay erased"
        );
    }

    /// The mirror order: the ban holds the lock first, so a message that starts afterwards
    /// depends on the bot lookup failing closed for a non-member.
    #[tokio::test]
    async fn d2b_a_message_after_the_ban_awards_nothing() {
        let (env, p) = file_env("d2b-mirror", Mode::Live);
        let ban = async {
            let _member = env.member_locks.lock(HOME, U1).await;
            tokio::task::yield_now().await;
            let mut conn = storage::open(&p, &[]).unwrap();
            retention::migrate(&mut conn).unwrap();
            retention::forget_all(&mut conn, HOME, U1).unwrap();
            env.world.with(|w| w.fail_lookup = true);
        };
        let ((), a) = tokio::join!(ban, env.msg(U1));
        assert_eq!(a, Err(RuntimeError::LookupFailed));
        assert_eq!(env.row(U1), None);
    }

    /// A lost compare-and-swap that still finds the row keeps retrying and lands on top.
    #[tokio::test]
    async fn a_lost_cas_that_still_finds_the_row_keeps_retrying() {
        let (mut env, p) = file_env("d2-retry", Mode::Live);
        env.settings.award.cooldown_secs = 0;
        env.msg(U1).await.unwrap(); // xp 10 at t = 1_000_000
        env.advance(1);
        let fired = Arc::new(AtomicBool::new(false));
        let fired2 = fired.clone();
        *env.rng.hook.lock().unwrap() = Some(Box::new(move || {
            if fired2.swap(true, Ordering::SeqCst) {
                return;
            }
            let mut rival = Repository::open(&p, &[]).unwrap();
            let w = AwardWrite {
                guild: HOME,
                user: U1,
                expected: Some(Expected {
                    xp: 10,
                    last_award_at: Some(1_000_000),
                }),
                new_xp: 50,
                new_last_award_at: 1_000_001,
            };
            assert!(rival.upsert_award(&w).unwrap());
        }));
        award_report(env.msg(U1).await);
        assert!(fired.load(Ordering::SeqCst));
        assert_eq!(env.row(U1).unwrap().xp, 60, "the rival's 50 and our 10");
    }

    /// An erasure and a re-created row between the reads is not an erasure to the runtime: the
    /// retry sees a row and keeps going.
    #[tokio::test]
    async fn a_row_that_is_back_at_the_re_read_is_retried_not_refused() {
        let (mut env, p) = file_env("d2-back", Mode::Live);
        env.settings.award.cooldown_secs = 0;
        env.msg(U1).await.unwrap();
        env.advance(1);
        let fired = Arc::new(AtomicBool::new(false));
        let fired2 = fired.clone();
        *env.rng.hook.lock().unwrap() = Some(Box::new(move || {
            if fired2.swap(true, Ordering::SeqCst) {
                return;
            }
            let mut rival = Repository::open(&p, &[]).unwrap();
            rival.forget(HOME, U1).unwrap();
            let w = AwardWrite {
                guild: HOME,
                user: U1,
                expected: None,
                new_xp: 30,
                new_last_award_at: 1_000_001,
            };
            assert!(rival.upsert_award(&w).unwrap());
        }));
        award_report(env.msg(U1).await);
        assert_eq!(env.row(U1).unwrap().xp, 40);
    }

    // ---- D5: a damaged row is an alert, not a silent write ---------------------------

    fn damage(path: &str, sql: &'static str) {
        let repo = Repository::open(path, &[]).unwrap();
        repo.connection().execute_batch(sql).unwrap();
    }

    #[tokio::test]
    async fn d5_an_award_that_meets_a_row_damaged_after_the_read_is_a_stable_code_and_an_alert() {
        let (env, p) = file_env("d5-award", Mode::Live);
        env.msg(U1).await.unwrap();
        env.advance(60);
        let fired = Arc::new(AtomicBool::new(false));
        let fired2 = fired.clone();
        let p2 = p.clone();
        *env.rng.hook.lock().unwrap() = Some(Box::new(move || {
            if !fired2.swap(true, Ordering::SeqCst) {
                damage(&p2, "UPDATE xp_members SET level = 'x'");
            }
        }));
        assert_eq!(env.msg(U1).await, Err(RuntimeError::CorruptState));
        assert_eq!(env.alerts.all(), vec![ALERT_STORE_FAILED]);
        let xp: i64 = env
            .repo
            .lock()
            .unwrap()
            .connection()
            .query_row("SELECT xp FROM xp_members", [], |r| r.get(0))
            .unwrap();
        assert_eq!(xp, 10, "the damaged row was not written");
    }

    #[tokio::test]
    async fn d5_a_settle_that_loses_to_a_damaged_row_alerts_and_revokes_nothing() {
        let (env, p) = file_env("d5-settle", Mode::Live);
        env.msg(U1).await.unwrap();
        env.advance(60);
        let roles = HookedRoles::new(&env.world, 0, 0)
            .with_hook(move |_| damage(&p, "UPDATE xp_members SET xp = 'x'"));
        let report = award_report(runtime_with(&env, &roles).on_message(&event(U1)).await);
        assert!(!report.rewards.settled, "the level was not settled");
        assert_eq!(env.alerts.all(), vec![ALERT_STORE_FAILED]);
        assert!(
            env.world.with(|w| w.revoke_calls.is_empty()),
            "a damaged row never revokes a role"
        );
    }

    // ---- D1 repair: a settle that still loses re-reads and revokes only stale rewards --

    /// The rival writes as ANOTHER process would (no shared lock): after A's grant landed it
    /// removes XP down to level 0, settles level 0 and revokes the old reward roles.
    fn rival_removal(p: String) -> impl Fn(&World) + Send + Sync + 'static {
        move |world| {
            let mut rival = Repository::open(&p, &[]).unwrap();
            assert!(rival
                .remove_xp(&RemoveWrite {
                    guild: HOME,
                    user: U1,
                    expected_xp: 30,
                    new_xp: 5,
                })
                .unwrap());
            assert!(rival
                .settle_level(&SettleWrite {
                    guild: HOME,
                    user: U1,
                    expected_level: 2,
                    new_level: 0,
                })
                .unwrap());
            world.with(|w| {
                let held = w.roles.entry(U1).or_default();
                held.remove(&R1);
                held.remove(&R2);
                held.insert(STRAY_ROLE);
            });
        }
    }

    #[tokio::test]
    async fn a_lost_settle_re_reads_and_revokes_only_the_stale_reward_role() {
        let (env, p) = file_env("repair", Mode::Live);
        member_at_level_two(&env).await;
        let roles = HookedRoles::new(&env.world, 0, 0).with_hook(rival_removal(p));
        let report = award_report(runtime_with(&env, &roles).on_message(&event(U1)).await);
        assert_eq!(report.rewards.revoked, 1);
        assert_eq!(
            env.world.held(U1),
            vec![STRAY_ROLE],
            "R3 is revoked, the role the feature does not manage stays"
        );
        assert_eq!(
            env.world.with(|w| w.revoke_calls.clone()),
            vec![(U1, vec![R3])]
        );
        assert!(env.alerts.all().is_empty());
    }

    #[tokio::test]
    async fn a_protected_reward_role_is_left_in_place_by_the_repair() {
        let (env, p) = file_env("repair-protected", Mode::Live);
        member_at_level_two(&env).await;
        let rival = rival_removal(p);
        let roles = HookedRoles::new(&env.world, 0, 0).with_hook(move |world| {
            rival(world);
            world.with(|w| {
                w.protected.insert(R3);
            });
        });
        award_report(runtime_with(&env, &roles).on_message(&event(U1)).await);
        assert_eq!(env.world.held(U1), vec![R3, STRAY_ROLE]);
        assert!(env.world.with(|w| w.revoke_calls.is_empty()));
    }

    #[tokio::test]
    async fn a_failed_repair_revoke_alerts_with_its_own_code() {
        let (env, p) = file_env("repair-fails", Mode::Live);
        member_at_level_two(&env).await;
        let rival = rival_removal(p);
        let roles = HookedRoles::new(&env.world, 0, 0).with_hook(move |world| {
            rival(world);
            world.with(|w| w.fail_roles = true);
        });
        let report = award_report(runtime_with(&env, &roles).on_message(&event(U1)).await);
        assert!(report.rewards.failed >= 1);
        assert!(env.alerts.all().contains(&ALERT_ROLE_REVOKE_FAILED));
        assert_eq!(env.world.held(U1), vec![R3, STRAY_ROLE]);
    }

    #[tokio::test]
    async fn a_lost_settle_with_nothing_stale_revokes_nothing() {
        let (env, p) = file_env("repair-benign", Mode::Live);
        member_at_level_two(&env).await;
        // The rival settles the very same level: A loses, but every role is as planned.
        let roles = HookedRoles::new(&env.world, 0, 0).with_hook(move |_| {
            let mut rival = Repository::open(&p, &[]).unwrap();
            assert!(rival
                .settle_level(&SettleWrite {
                    guild: HOME,
                    user: U1,
                    expected_level: 2,
                    new_level: 3,
                })
                .unwrap());
        });
        let report = award_report(runtime_with(&env, &roles).on_message(&event(U1)).await);
        assert!(!report.rewards.settled);
        assert_eq!(env.world.held(U1), vec![R1, R2, R3]);
        assert!(env.world.with(|w| w.revoke_calls.is_empty()));
    }

    #[tokio::test]
    async fn a_lost_settle_keeps_the_roles_of_the_level_the_xp_still_reaches() {
        let (env, p) = file_env("repair-partial", Mode::Live);
        member_at_level_two(&env).await;
        // The rival lowers XP only to level 1 and leaves every role alone: the repair must
        // revoke R3 (above the reached level) and keep R1 and R2 (at or below it).
        let roles = HookedRoles::new(&env.world, 0, 0).with_hook(move |_| {
            let mut rival = Repository::open(&p, &[]).unwrap();
            assert!(rival
                .remove_xp(&RemoveWrite {
                    guild: HOME,
                    user: U1,
                    expected_xp: 30,
                    new_xp: 25,
                })
                .unwrap());
            assert!(rival
                .settle_level(&SettleWrite {
                    guild: HOME,
                    user: U1,
                    expected_level: 2,
                    new_level: 1,
                })
                .unwrap());
        });
        award_report(runtime_with(&env, &roles).on_message(&event(U1)).await);
        assert_eq!(
            env.world.with(|w| w.revoke_calls.clone()),
            vec![(U1, vec![R3])]
        );
        assert_eq!(env.world.held(U1), vec![R1, R2]);
    }

    #[tokio::test]
    async fn a_denied_repair_revoke_alerts_and_is_counted() {
        let (env, p) = file_env("repair-denied", Mode::Live);
        member_at_level_two(&env).await;
        let roles = HookedRoles::new(&env.world, 0, 0)
            .with_hook(rival_removal(p))
            .answering_revokes_with(RoleStatus::Denied("at_or_above_bot"));
        let report = award_report(runtime_with(&env, &roles).on_message(&event(U1)).await);
        assert_eq!(report.rewards.denied, 1);
        assert_eq!(report.rewards.revoked, 0);
        assert_eq!(report.rewards.failed, 0);
        assert_eq!(env.alerts.all(), vec![ALERT_ROLE_DENIED]);
    }

    #[tokio::test]
    async fn a_deferred_repair_revoke_is_reported_not_alerted() {
        let (env, p) = file_env("repair-deferred", Mode::Live);
        member_at_level_two(&env).await;
        let roles = HookedRoles::new(&env.world, 0, 0)
            .with_hook(rival_removal(p))
            .answering_revokes_with(RoleStatus::Deferred);
        let report = award_report(runtime_with(&env, &roles).on_message(&event(U1)).await);
        assert!(report.rewards.deferred);
        assert_eq!(report.rewards.revoked, 0);
        assert!(env.alerts.all().is_empty());
    }

    #[tokio::test]
    async fn a_failed_held_roles_lookup_in_the_repair_alerts_and_revokes_nothing() {
        let (env, p) = file_env("repair-lookup", Mode::Live);
        member_at_level_two(&env).await;
        let rival = rival_removal(p);
        let roles = HookedRoles::new(&env.world, 0, 0).with_hook(move |world| {
            rival(world);
            world.with(|w| w.fail_roles_lookup = true);
        });
        let report = award_report(runtime_with(&env, &roles).on_message(&event(U1)).await);
        assert_eq!(env.alerts.all(), vec![ALERT_LOOKUP_FAILED]);
        assert!(report.rewards.failed >= 1);
        assert!(env.world.with(|w| w.revoke_calls.is_empty()));
    }

    #[tokio::test]
    async fn the_repair_never_revokes_a_role_the_reward_table_cannot_name() {
        let (mut env, p) = file_env("repair-table", Mode::Live);
        // A hand-built table (the parser refuses both): a level-0 reward and a zero role id.
        env.settings.rewards.push((0, R4));
        env.settings.rewards.push((1, 0));
        member_at_level_two(&env).await;
        let rival = rival_removal(p);
        let roles = HookedRoles::new(&env.world, 0, 0).with_hook(move |world| {
            rival(world);
            world.with(|w| {
                let held = w.roles.entry(U1).or_default();
                held.insert(R4);
                held.insert(0);
            });
        });
        award_report(runtime_with(&env, &roles).on_message(&event(U1)).await);
        assert_eq!(env.world.held(U1), vec![0, R4, STRAY_ROLE]);
        assert_eq!(
            env.world.with(|w| w.revoke_calls.clone()),
            vec![(U1, vec![R3])]
        );
    }
}
