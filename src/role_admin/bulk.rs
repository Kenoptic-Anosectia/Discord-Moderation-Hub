//! Bulk role operations: preview, confirm, cancel, throttle, resume.
//!
//! Plain functions behind ports. No Discord types, no command registration, no clock
//! reads except through the injected [`Clock`]. See `docs/verification/ROLE-ADMIN-BULK.md`.

use super::command::{
    Action, AuditEntry, AuditSink, Clock, Reply, RoleAdminEnv, RoleExecutor, SafewordLookup,
    MAX_REPLY_CHARS,
};
use crate::roles::eligibility::{
    self, Decision, DenyReason, GrantPath, SafewordState, StaffContext, PRIVILEGED_MASK,
};
use crate::roles::grant::{self, FailCode, Sleeper, WriteError};
use crate::roles::runtime::{self, DecisionInputs, FactsOutcome, RoleEntry};
use crate::settings::Mode;

/// Config key the wiring card reads. This module does not read the environment.
pub const DELAY_KEY: &str = "ROLE_BULK_DELAY_MS";
/// Used when the key is unset or empty.
pub const DEFAULT_DELAY_MS: u64 = 1_000;
/// Inclusive lower bound for a usable delay.
pub const MIN_DELAY_MS: u64 = 250;
/// Inclusive upper bound for a usable delay.
pub const MAX_DELAY_MS: u64 = 10_000;
/// A confirm token is still valid at this age and expired one second later.
pub const TOKEN_TTL_SECS: i64 = 120;
/// Page size the runner requests and the most rows it will hold from one page.
pub const MAX_PAGE_SIZE: usize = 100;
/// Consecutive per-member write failures that abort the job.
pub const MAX_CONSECUTIVE_FAILURES: u8 = 10;

/// `ROLE_BULK_DELAY_MS`. Unset or blank is the default. Anything else that is not an
/// integer in `250..=10000` is `delay_invalid` (the caller must not start a job).
pub fn parse_delay_ms(_raw: Option<&str>) -> Result<u64, &'static str> {
    Err("stub")
}

pub fn audit_reason(action: BulkAction, caller_id: u64) -> String {
    format!("role_bulk {} by {caller_id}", action.word())
}

fn stub_reply(code: &'static str) -> Reply {
    Reply {
        ephemeral: true,
        code,
        text: "stub".to_string(),
    }
}

pub fn preview(
    _env: &RoleAdminEnv,
    _settings: &BulkSettings,
    _ports: &mut Ports<'_>,
    _req: &PreviewRequest,
) -> PreviewResult {
    PreviewResult {
        reply: stub_reply("stub"),
        token: None,
        counts: Counts::default(),
    }
}

pub fn confirm(
    _env: &RoleAdminEnv,
    _settings: &BulkSettings,
    _ports: &mut Ports<'_>,
    _req: &ConfirmRequest,
) -> JobResult {
    JobResult {
        reply: stub_reply("stub"),
        counts: Counts::default(),
    }
}

pub fn cancel(
    _env: &RoleAdminEnv,
    _settings: &BulkSettings,
    _ports: &mut Ports<'_>,
    _req: &CancelRequest,
) -> JobResult {
    JobResult {
        reply: stub_reply("stub"),
        counts: Counts::default(),
    }
}

pub fn resume(_env: &RoleAdminEnv, _settings: &BulkSettings, _ports: &mut Ports<'_>) -> JobResult {
    JobResult {
        reply: stub_reply("stub"),
        counts: Counts::default(),
    }
}

/// Delay handed in by the wiring card after [`parse_delay_ms`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BulkSettings {
    pub delay_ms: u64,
}

impl BulkSettings {
    pub fn is_valid(self) -> bool {
        (MIN_DELAY_MS..=MAX_DELAY_MS).contains(&self.delay_ms)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BulkAction {
    Add,
    Remove,
}

impl BulkAction {
    fn word(self) -> &'static str {
        match self {
            BulkAction::Add => "add",
            BulkAction::Remove => "remove",
        }
    }

    fn audit_action(self) -> Action {
        match self {
            BulkAction::Add => Action::Add,
            BulkAction::Remove => Action::Remove,
        }
    }

    fn would_code(self) -> &'static str {
        match self {
            BulkAction::Add => "would_add",
            BulkAction::Remove => "would_remove",
        }
    }

    fn wrote_code(self) -> &'static str {
        match self {
            BulkAction::Add => "added",
            BulkAction::Remove => "removed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberScope {
    Humans,
    Bots,
    All,
}

/// Opaque resume cursor. The lister defines the bytes; this module does not inspect them.
#[derive(Clone, PartialEq, Eq)]
pub struct Cursor {
    raw: Vec<u8>,
}

impl Cursor {
    pub fn from_raw(raw: Vec<u8>) -> Self {
        Cursor { raw }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.raw
    }
}

impl std::fmt::Debug for Cursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cursor(len={})", self.raw.len())
    }
}

/// One member from a page. `cursor_after` means "resume after this member".
#[derive(Clone, PartialEq, Eq)]
pub struct MemberRow {
    pub id: u64,
    pub is_bot: bool,
    pub role_ids: Vec<u64>,
    pub joined_order: i64,
    pub cursor_after: Cursor,
}

impl std::fmt::Debug for MemberRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MemberRow")
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct MemberPage {
    pub rows: Vec<MemberRow>,
    /// True when the lister has no further members after `rows`.
    pub exhausted: bool,
}

impl std::fmt::Debug for MemberPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "MemberPage(n={}, exhausted={})",
            self.rows.len(),
            self.exhausted
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListFailure {
    Unavailable,
}

/// Pages the home guild. The runner never asks for more than [`MAX_PAGE_SIZE`] and
/// never keeps more than that many rows from one response.
pub trait MemberLister {
    fn page(
        &mut self,
        guild_id: u64,
        after: Option<&Cursor>,
        limit: usize,
    ) -> Result<MemberPage, ListFailure>;
}

/// Role list and one member's roles. Failures are unavailable, never a guess.
pub trait RoleCatalog {
    fn roles(&self, guild_id: u64) -> Result<Vec<RoleEntry>, ListFailure>;
    fn member_roles(&self, guild_id: u64, member_id: u64) -> Result<Vec<u64>, ListFailure>;
}

/// One role change on one member. Classes match RA1 (`429` / forbidden / not-found / other).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ExecFailure {
    pub status: u16,
    pub api_code: Option<u32>,
    pub retry_after_ms: Option<u64>,
}

impl ExecFailure {
    pub fn from_write(error: WriteError) -> Self {
        ExecFailure {
            status: error.status,
            api_code: error.api_code,
            retry_after_ms: error.retry_after_ms,
        }
    }

    fn as_write(self) -> WriteError {
        WriteError {
            status: self.status,
            api_code: self.api_code,
            retry_after_ms: self.retry_after_ms,
        }
    }
}

impl std::fmt::Debug for ExecFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ExecFailure")
    }
}

pub trait BulkRoleExecutor {
    fn add_role(&mut self, member_id: u64, role_id: u64, reason: &str) -> Result<(), ExecFailure>;
    fn remove_role(
        &mut self,
        member_id: u64,
        role_id: u64,
        reason: &str,
    ) -> Result<(), ExecFailure>;
}

/// Adapts RA1's [`RoleExecutor`] to [`BulkRoleExecutor`].
pub struct ExecutorAdapter<E>(pub E);

impl<E: RoleExecutor> BulkRoleExecutor for ExecutorAdapter<E> {
    fn add_role(&mut self, member_id: u64, role_id: u64, reason: &str) -> Result<(), ExecFailure> {
        self.0
            .add_role(member_id, role_id, reason)
            .map_err(ExecFailure::from_write)
    }

    fn remove_role(
        &mut self,
        member_id: u64,
        role_id: u64,
        reason: &str,
    ) -> Result<(), ExecFailure> {
        self.0
            .remove_role(member_id, role_id, reason)
            .map_err(ExecFailure::from_write)
    }
}

/// Stable code only. No ids, names, or message text.
pub trait StaffAlerter {
    fn alert(&mut self, code: &'static str);
}

/// Process stop between members. Not a user cancel: the job stays running and resume continues.
pub trait ShutdownFlag {
    fn shutting_down(&self) -> bool;
}

/// Never stops. Wiring uses this when the call should run to a terminal status.
pub struct RunUntilDone;

impl ShutdownFlag for RunUntilDone {
    fn shutting_down(&self) -> bool {
        false
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ConfirmToken(u64);

impl ConfirmToken {
    pub fn from_raw(raw: u64) -> Self {
        ConfirmToken(raw)
    }

    pub fn raw(self) -> u64 {
        self.0
    }
}

impl std::fmt::Debug for ConfirmToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ConfirmToken")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PendingPreview {
    pub caller_id: u64,
    pub guild_id: u64,
    pub role_id: u64,
    pub action: BulkAction,
    pub scope: MemberScope,
    pub issued_at: i64,
}

impl std::fmt::Debug for PendingPreview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PendingPreview")
    }
}

pub trait TokenStore {
    fn issue(&mut self, pending: PendingPreview) -> ConfirmToken;
    fn peek(&self, token: ConfirmToken) -> Option<PendingPreview>;
    fn consume(&mut self, token: ConfirmToken) -> Option<PendingPreview>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub would_change: u64,
    pub already_held: u64,
    pub not_held: u64,
    pub not_above_target: u64,
    pub safeword_restricted: u64,
    pub out_of_scope: u64,
    pub already_done: u64,
    pub written: u64,
    pub failed_forbidden: u64,
    pub failed_unknown_role: u64,
    pub failed_unknown_member: u64,
    pub failed_rate_limited: u64,
    pub failed_other: u64,
    pub failed_facts: u64,
    pub remaining: u64,
}

impl Counts {
    pub fn failed_total(self) -> u64 {
        self.failed_forbidden
            + self.failed_unknown_role
            + self.failed_unknown_member
            + self.failed_rate_limited
            + self.failed_other
            + self.failed_facts
    }

    pub fn skipped_total(self) -> u64 {
        self.already_held
            + self.not_held
            + self.not_above_target
            + self.safeword_restricted
            + self.out_of_scope
    }

    /// Every member the job has classified, plus those not yet visited.
    pub fn accounted(self) -> u64 {
        self.would_change
            + self.skipped_total()
            + self.already_done
            + self.written
            + self.failed_total()
            + self.remaining
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    Running,
    Cancelled,
    Completed,
    Aborted,
}

impl std::fmt::Debug for JobStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            JobStatus::Running => "running",
            JobStatus::Cancelled => "cancelled",
            JobStatus::Completed => "completed",
            JobStatus::Aborted => "aborted",
        })
    }
}

#[derive(Clone)]
pub struct JobProgress {
    pub caller_id: u64,
    pub role_id: u64,
    pub action: BulkAction,
    pub scope: MemberScope,
    /// False when confirm ran in shadow. Resume will not write even if the mode is later live.
    pub allow_writes: bool,
    pub status: JobStatus,
    pub terminal_code: &'static str,
    pub cursor: Option<Cursor>,
    pub counts: Counts,
    pub consecutive_failures: u8,
    pub alerted: bool,
    pub cancel_requested: bool,
}

impl std::fmt::Debug for JobProgress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "JobProgress(status={:?}, code={})",
            self.status, self.terminal_code
        )
    }
}

pub trait BulkProgressStore {
    fn load(&self, guild_id: u64) -> Option<JobProgress>;
    fn save(&mut self, guild_id: u64, job: &JobProgress);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewRequest {
    pub guild_id: Option<u64>,
    pub caller_id: u64,
    pub role_id: u64,
    pub action: BulkAction,
    pub scope: MemberScope,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ConfirmRequest {
    pub guild_id: Option<u64>,
    pub caller_id: u64,
    pub token: ConfirmToken,
}

impl std::fmt::Debug for ConfirmRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ConfirmRequest")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CancelRequest {
    pub guild_id: Option<u64>,
    pub caller_id: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewResult {
    pub reply: Reply,
    pub token: Option<ConfirmToken>,
    pub counts: Counts,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobResult {
    pub reply: Reply,
    pub counts: Counts,
}

pub struct Ports<'a> {
    pub catalog: &'a dyn RoleCatalog,
    pub members: &'a mut dyn MemberLister,
    pub executor: &'a mut dyn BulkRoleExecutor,
    pub sleeper: &'a mut dyn Sleeper,
    pub safeword: &'a dyn SafewordLookup,
    pub audit: &'a mut dyn AuditSink,
    pub clock: &'a dyn Clock,
    pub alerts: &'a mut dyn StaffAlerter,
    pub progress: &'a mut dyn BulkProgressStore,
    pub tokens: &'a mut dyn TokenStore,
    pub shutdown: &'a dyn ShutdownFlag,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::roles::eligibility::{
        SafewordState, ADMINISTRATOR, BAN_MEMBERS, KICK_MEMBERS, MANAGE_GUILD, MANAGE_ROLES,
        MODERATE_MEMBERS,
    };
    use crate::roles::runtime::RoleEntry;
    use crate::settings::Mode;
    use std::collections::{HashMap, VecDeque};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    const HOME: u64 = 1_000_001;
    const OTHER: u64 = 2_000_002;
    const BOT: u64 = 900_000;
    const CALLER: u64 = 900_100;
    const BOSS: u64 = 900_110;
    const PEON: u64 = 900_120;
    const STAFF: u64 = 700_001;
    const BOT_ROLE: u64 = 700_010;
    const CALLER_TOP: u64 = 700_020;
    const BOSS_TOP: u64 = 700_021;
    const LOW: u64 = 700_030;
    const OK: u64 = 700_100;
    const HIGH: u64 = 700_101;
    const EQ: u64 = 700_102;
    const AT_BOT: u64 = 700_103;
    const BELOW: u64 = 700_108;
    const PROT: u64 = 700_105;
    const MANAGED: u64 = 700_106;
    const RESTRICTED: u64 = 700_107;
    const ABOVE_BOT: u64 = 700_109;
    const PRIV_BASE: u64 = 700_110;
    const NOW: i64 = 1_700_000_000;
    const H1: u64 = 910_001;
    const H2: u64 = 910_002;
    const H3: u64 = 910_003;
    const H4: u64 = 910_004;
    const B1: u64 = 910_005;

    fn entry(id: u64, position: u16, permissions: u64, managed: bool) -> RoleEntry {
        RoleEntry {
            id,
            position,
            managed,
            permissions,
        }
    }

    fn roles_for(guild: u64) -> Vec<RoleEntry> {
        let mut roles = vec![
            entry(guild, 0, 0, false),
            entry(STAFF, 6, 0, false),
            entry(BOT_ROLE, 10, 0, false),
            entry(CALLER_TOP, 8, 0, false),
            entry(BOSS_TOP, 20, 0, false),
            entry(LOW, 2, 0, false),
            entry(OK, 3, 0, false),
            entry(HIGH, 9, 0, false),
            entry(EQ, 8, 0, false),
            entry(AT_BOT, 10, 0, false),
            entry(BELOW, 7, 0, false),
            entry(PROT, 3, 0, false),
            entry(MANAGED, 3, 0, true),
            entry(RESTRICTED, 3, 0, false),
            entry(ABOVE_BOT, 11, 0, false),
        ];
        let bits = [
            ADMINISTRATOR,
            MANAGE_GUILD,
            MANAGE_ROLES,
            BAN_MEMBERS,
            KICK_MEMBERS,
            MODERATE_MEMBERS,
        ];
        for (i, bit) in bits.iter().enumerate() {
            roles.push(entry(PRIV_BASE + i as u64, 3, *bit, false));
        }
        roles
    }

    #[derive(Clone)]
    struct Person {
        id: u64,
        is_bot: bool,
        roles: Vec<u64>,
        joined: i64,
    }

    fn person(id: u64, is_bot: bool, roles: Vec<u64>, joined: i64) -> Person {
        Person {
            id,
            is_bot,
            roles,
            joined,
        }
    }

    struct World {
        roles: HashMap<u64, Vec<RoleEntry>>,
        members: HashMap<u64, Vec<Person>>,
    }

    impl World {
        fn standard() -> Self {
            let mut roles = HashMap::new();
            roles.insert(HOME, roles_for(HOME));
            roles.insert(OTHER, roles_for(OTHER));
            let mut members = HashMap::new();
            members.insert(
                HOME,
                vec![
                    person(BOT, true, vec![BOT_ROLE], 1),
                    person(CALLER, false, vec![STAFF, CALLER_TOP], 2),
                    person(BOSS, false, vec![STAFF, BOSS_TOP], 3),
                    person(PEON, false, vec![LOW], 4),
                    person(H1, false, vec![LOW], 10),
                    person(H2, false, vec![LOW, OK], 11),
                    person(H3, false, vec![CALLER_TOP], 12),
                    person(H4, false, vec![LOW], 13),
                    person(B1, true, vec![LOW], 14),
                ],
            );
            members.insert(
                OTHER,
                vec![
                    person(BOT, true, vec![BOT_ROLE], 1),
                    person(CALLER, false, vec![STAFF, CALLER_TOP], 2),
                    person(H1, false, vec![LOW], 10),
                ],
            );
            World { roles, members }
        }
    }

    type SharedWorld = Arc<Mutex<World>>;
    type JobMap = Arc<Mutex<HashMap<u64, JobProgress>>>;
    type EventLog = Arc<Mutex<Vec<(u8, u64)>>>;

    fn cursor_of(id: u64) -> Cursor {
        Cursor::from_raw(id.to_le_bytes().to_vec())
    }

    fn id_of(cursor: &Cursor) -> Option<u64> {
        let bytes = cursor.as_bytes();
        if bytes.len() != 8 {
            return None;
        }
        let mut raw = [0u8; 8];
        raw.copy_from_slice(bytes);
        Some(u64::from_le_bytes(raw))
    }

    struct PageCall {
        limit: usize,
        after: Option<u64>,
        saves_seen: usize,
    }

    struct FakeLister {
        world: SharedWorld,
        calls: Vec<PageCall>,
        saves: Arc<AtomicUsize>,
        overshoot: bool,
        stuck: bool,
        fail: bool,
        stale: Option<HashMap<u64, Vec<u64>>>,
    }

    impl MemberLister for FakeLister {
        fn page(
            &mut self,
            guild_id: u64,
            after: Option<&Cursor>,
            limit: usize,
        ) -> Result<MemberPage, ListFailure> {
            self.calls.push(PageCall {
                limit,
                after: after.and_then(id_of),
                saves_seen: self.saves.load(Ordering::SeqCst),
            });
            if self.fail {
                return Err(ListFailure::Unavailable);
            }
            if self.stuck {
                return Ok(MemberPage {
                    rows: vec![MemberRow {
                        id: 1,
                        is_bot: false,
                        role_ids: vec![LOW],
                        joined_order: 0,
                        cursor_after: cursor_of(1),
                    }],
                    exhausted: false,
                });
            }
            let world = self.world.lock().expect("world");
            let mut members = world.members.get(&guild_id).cloned().unwrap_or_default();
            drop(world);
            members.sort_by(|a, b| a.joined.cmp(&b.joined).then(a.id.cmp(&b.id)));
            let start = match after.and_then(id_of) {
                Some(id) => members
                    .iter()
                    .position(|m| m.id == id)
                    .map(|i| i + 1)
                    .unwrap_or(members.len()),
                None => 0,
            };
            let want = if self.overshoot { 500 } else { limit };
            let end = (start + want).min(members.len());
            let rows = members[start..end]
                .iter()
                .map(|m| {
                    let role_ids = self
                        .stale
                        .as_ref()
                        .and_then(|map| map.get(&m.id).cloned())
                        .unwrap_or_else(|| m.roles.clone());
                    MemberRow {
                        id: m.id,
                        is_bot: m.is_bot,
                        role_ids,
                        joined_order: m.joined,
                        cursor_after: cursor_of(m.id),
                    }
                })
                .collect();
            let exhausted = end >= members.len();
            Ok(MemberPage { rows, exhausted })
        }
    }

    struct FakeCatalog {
        world: SharedWorld,
        calls: AtomicUsize,
        fail: bool,
    }

    impl RoleCatalog for FakeCatalog {
        fn roles(&self, guild_id: u64) -> Result<Vec<RoleEntry>, ListFailure> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                return Err(ListFailure::Unavailable);
            }
            self.world
                .lock()
                .expect("world")
                .roles
                .get(&guild_id)
                .cloned()
                .ok_or(ListFailure::Unavailable)
        }

        fn member_roles(&self, guild_id: u64, member_id: u64) -> Result<Vec<u64>, ListFailure> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                return Err(ListFailure::Unavailable);
            }
            self.world
                .lock()
                .expect("world")
                .members
                .get(&guild_id)
                .and_then(|ms| ms.iter().find(|m| m.id == member_id))
                .map(|m| m.roles.clone())
                .ok_or(ListFailure::Unavailable)
        }
    }

    struct ExecCall {
        op: &'static str,
        member: u64,
        role: u64,
        reason: String,
    }

    struct FakeExec {
        world: SharedWorld,
        calls: Vec<ExecCall>,
        script: VecDeque<Result<(), ExecFailure>>,
        halt_after: Option<u64>,
        halt: Arc<AtomicBool>,
        log: EventLog,
        jobs: JobMap,
        cancel_on: Option<u64>,
        cancel_guild: u64,
    }

    impl FakeExec {
        fn step(
            &mut self,
            op: &'static str,
            member: u64,
            role: u64,
            reason: &str,
        ) -> Result<(), ExecFailure> {
            self.log.lock().expect("log").push((1, member));
            self.calls.push(ExecCall {
                op,
                member,
                role,
                reason: reason.to_string(),
            });
            if self.halt_after == Some(self.calls.len() as u64) {
                self.halt.store(true, Ordering::SeqCst);
            }
            if self.cancel_on == Some(self.calls.len() as u64) {
                if let Some(job) = self.jobs.lock().expect("jobs").get_mut(&self.cancel_guild) {
                    job.cancel_requested = true;
                }
            }
            let result = self.script.pop_front().unwrap_or(Ok(()));
            if result.is_ok() {
                let mut world = self.world.lock().expect("world");
                for members in world.members.values_mut() {
                    if let Some(person) = members.iter_mut().find(|m| m.id == member) {
                        if op == "add" {
                            if !person.roles.contains(&role) {
                                person.roles.push(role);
                            }
                        } else {
                            person.roles.retain(|r| *r != role);
                        }
                    }
                }
            }
            result
        }
    }

    impl BulkRoleExecutor for FakeExec {
        fn add_role(
            &mut self,
            member_id: u64,
            role_id: u64,
            reason: &str,
        ) -> Result<(), ExecFailure> {
            self.step("add", member_id, role_id, reason)
        }
        fn remove_role(
            &mut self,
            member_id: u64,
            role_id: u64,
            reason: &str,
        ) -> Result<(), ExecFailure> {
            self.step("remove", member_id, role_id, reason)
        }
    }

    struct FakeSleeper {
        slept: Vec<u64>,
    }
    impl Sleeper for FakeSleeper {
        fn sleep_ms(&mut self, ms: u64) {
            self.slept.push(ms);
        }
    }

    struct FakeSafeword {
        states: HashMap<u64, Option<SafewordState>>,
    }
    impl SafewordLookup for FakeSafeword {
        fn state(&self, _guild_id: u64, member_id: u64) -> Option<SafewordState> {
            self.states
                .get(&member_id)
                .copied()
                .unwrap_or(Some(SafewordState::Inactive))
        }
    }

    struct FakeAudit {
        entries: Vec<AuditEntry>,
    }
    impl AuditSink for FakeAudit {
        fn record(&mut self, entry: &AuditEntry) {
            self.entries.push(entry.clone());
        }
    }

    struct FakeClock {
        now: i64,
    }
    impl Clock for FakeClock {
        fn now_unix(&self) -> i64 {
            self.now
        }
    }

    struct FakeAlerts {
        codes: Vec<&'static str>,
    }
    impl StaffAlerter for FakeAlerts {
        fn alert(&mut self, code: &'static str) {
            self.codes.push(code);
        }
    }

    struct FakeStore {
        jobs: JobMap,
        log: EventLog,
        saves: Arc<AtomicUsize>,
    }
    impl BulkProgressStore for FakeStore {
        fn load(&self, guild_id: u64) -> Option<JobProgress> {
            self.jobs.lock().expect("jobs").get(&guild_id).cloned()
        }
        fn save(&mut self, guild_id: u64, job: &JobProgress) {
            if let Some(id) = job.cursor.as_ref().and_then(id_of) {
                self.log.lock().expect("log").push((2, id));
            }
            self.saves.fetch_add(1, Ordering::SeqCst);
            self.jobs
                .lock()
                .expect("jobs")
                .insert(guild_id, job.clone());
        }
    }

    struct FakeTokens {
        next: u64,
        map: HashMap<u64, PendingPreview>,
        issued: usize,
    }
    impl TokenStore for FakeTokens {
        fn issue(&mut self, pending: PendingPreview) -> ConfirmToken {
            self.next += 1;
            self.issued += 1;
            self.map.insert(self.next, pending);
            ConfirmToken::from_raw(self.next)
        }
        fn peek(&self, token: ConfirmToken) -> Option<PendingPreview> {
            self.map.get(&token.raw()).copied()
        }
        fn consume(&mut self, token: ConfirmToken) -> Option<PendingPreview> {
            self.map.remove(&token.raw())
        }
    }

    struct Flag(Arc<AtomicBool>);
    impl ShutdownFlag for Flag {
        fn shutting_down(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }

    struct Rig {
        world: SharedWorld,
        env: RoleAdminEnv,
        settings: BulkSettings,
        catalog: FakeCatalog,
        members: FakeLister,
        exec: FakeExec,
        sleeper: FakeSleeper,
        safeword: FakeSafeword,
        audit: FakeAudit,
        clock: FakeClock,
        alerts: FakeAlerts,
        progress: FakeStore,
        tokens: FakeTokens,
        flag: Flag,
    }

    fn live_env() -> RoleAdminEnv {
        RoleAdminEnv {
            mode: Mode::Live,
            home_guild_id: Some(HOME),
            staff_role_id: Some(STAFF),
            bot_user_id: BOT,
            protected_role_ids: vec![PROT],
            protected_roles_invalid: false,
            safeword_restricted_role_ids: vec![RESTRICTED],
            safeword_restricted_invalid: false,
        }
    }

    impl Rig {
        fn new() -> Self {
            let world = Arc::new(Mutex::new(World::standard()));
            let jobs = Arc::new(Mutex::new(HashMap::new()));
            let log = Arc::new(Mutex::new(Vec::new()));
            let saves = Arc::new(AtomicUsize::new(0));
            let halt = Arc::new(AtomicBool::new(false));
            Rig {
                catalog: FakeCatalog {
                    world: world.clone(),
                    calls: AtomicUsize::new(0),
                    fail: false,
                },
                members: FakeLister {
                    world: world.clone(),
                    calls: Vec::new(),
                    saves: saves.clone(),
                    overshoot: false,
                    stuck: false,
                    fail: false,
                    stale: None,
                },
                exec: FakeExec {
                    world: world.clone(),
                    calls: Vec::new(),
                    script: VecDeque::new(),
                    halt_after: None,
                    halt: halt.clone(),
                    log: log.clone(),
                    jobs: jobs.clone(),
                    cancel_on: None,
                    cancel_guild: HOME,
                },
                sleeper: FakeSleeper { slept: Vec::new() },
                safeword: FakeSafeword {
                    states: HashMap::new(),
                },
                audit: FakeAudit {
                    entries: Vec::new(),
                },
                clock: FakeClock { now: NOW },
                alerts: FakeAlerts { codes: Vec::new() },
                progress: FakeStore { jobs, log, saves },
                tokens: FakeTokens {
                    next: 0,
                    map: HashMap::new(),
                    issued: 0,
                },
                flag: Flag(halt),
                env: live_env(),
                settings: BulkSettings {
                    delay_ms: DEFAULT_DELAY_MS,
                },
                world,
            }
        }

        fn ports(&mut self) -> Ports<'_> {
            Ports {
                catalog: &self.catalog,
                members: &mut self.members,
                executor: &mut self.exec,
                sleeper: &mut self.sleeper,
                safeword: &self.safeword,
                audit: &mut self.audit,
                clock: &self.clock,
                alerts: &mut self.alerts,
                progress: &mut self.progress,
                tokens: &mut self.tokens,
                shutdown: &self.flag,
            }
        }

        fn preview(&mut self, req: &PreviewRequest) -> PreviewResult {
            let env = self.env.clone();
            let settings = self.settings;
            preview(&env, &settings, &mut self.ports(), req)
        }

        fn confirm(&mut self, req: &ConfirmRequest) -> JobResult {
            let env = self.env.clone();
            let settings = self.settings;
            confirm(&env, &settings, &mut self.ports(), req)
        }

        fn cancel(&mut self, req: &CancelRequest) -> JobResult {
            let env = self.env.clone();
            let settings = self.settings;
            cancel(&env, &settings, &mut self.ports(), req)
        }

        fn resume(&mut self) -> JobResult {
            let env = self.env.clone();
            let settings = self.settings;
            resume(&env, &settings, &mut self.ports())
        }

        fn holds(&self, member: u64, role: u64) -> bool {
            self.world
                .lock()
                .expect("world")
                .members
                .values()
                .flatten()
                .any(|p| p.id == member && p.roles.contains(&role))
        }

        fn quiet(&self) -> bool {
            self.catalog.calls.load(Ordering::SeqCst) == 0
                && self.members.calls.is_empty()
                && self.exec.calls.is_empty()
                && self.audit.entries.is_empty()
                && self.alerts.codes.is_empty()
                && self.tokens.issued == 0
        }
    }

    fn pre(action: BulkAction, scope: MemberScope, role: u64) -> PreviewRequest {
        PreviewRequest {
            guild_id: Some(HOME),
            caller_id: CALLER,
            role_id: role,
            action,
            scope,
        }
    }

    fn confirm_req(token: ConfirmToken) -> ConfirmRequest {
        ConfirmRequest {
            guild_id: Some(HOME),
            caller_id: CALLER,
            token,
        }
    }

    fn cancel_req(caller: u64) -> CancelRequest {
        CancelRequest {
            guild_id: Some(HOME),
            caller_id: caller,
        }
    }

    fn assert_shape(reply: &Reply) {
        assert!(reply.ephemeral, "{}", reply.code);
        assert!(
            reply.text.chars().count() <= MAX_REPLY_CHARS,
            "{}",
            reply.code
        );
        assert!(reply.text.is_ascii(), "{}", reply.code);
        assert!(!reply.text.is_empty(), "{}", reply.code);
        assert!(!reply.text.contains('@'), "{}", reply.code);
        assert!(!reply.text.contains('<'), "{}", reply.code);
    }

    fn model(
        world: &World,
        env: &RoleAdminEnv,
        caller: u64,
        role: u64,
        action: BulkAction,
        scope: MemberScope,
        safewords: &HashMap<u64, Option<SafewordState>>,
    ) -> Counts {
        let roles = &world.roles[&HOME];
        let members = &world.members[&HOME];
        let caller_roles = members
            .iter()
            .find(|m| m.id == caller)
            .expect("caller")
            .roles
            .clone();
        let caller_top = runtime::bot_top_position(roles, &caller_roles);
        let restricted = env.safeword_restricted_role_ids.contains(&role);
        let mut counts = Counts::default();
        let mut ordered = members.clone();
        ordered.sort_by(|a, b| a.joined.cmp(&b.joined).then(a.id.cmp(&b.id)));
        for member in &ordered {
            let top = runtime::bot_top_position(roles, &member.roles);
            let out = match scope {
                MemberScope::Humans => member.is_bot,
                MemberScope::Bots => !member.is_bot,
                MemberScope::All => false,
            };
            if out {
                counts.out_of_scope += 1;
                continue;
            }
            if caller_top <= top {
                counts.not_above_target += 1;
                continue;
            }
            let state = safewords
                .get(&member.id)
                .copied()
                .unwrap_or(Some(SafewordState::Inactive));
            if action == BulkAction::Add && restricted && state != Some(SafewordState::Inactive) {
                counts.safeword_restricted += 1;
                continue;
            }
            let holds = member.roles.contains(&role);
            match (action, holds) {
                (BulkAction::Add, true) => counts.already_held += 1,
                (BulkAction::Remove, false) => counts.not_held += 1,
                _ => counts.would_change += 1,
            }
        }
        counts
    }

    fn failure(status: u16, retry: Option<u64>) -> ExecFailure {
        ExecFailure {
            status,
            api_code: None,
            retry_after_ms: retry,
        }
    }

    #[test]
    fn parse_delay_defaults_and_rejects_the_edges() {
        assert_eq!(parse_delay_ms(None), Ok(DEFAULT_DELAY_MS));
        assert_eq!(parse_delay_ms(Some("  ")), Ok(DEFAULT_DELAY_MS));
        assert_eq!(parse_delay_ms(Some("1000")), Ok(1_000));
        assert_eq!(parse_delay_ms(Some(" 250 ")), Ok(250));
        assert_eq!(parse_delay_ms(Some("10000")), Ok(10_000));
        for raw in ["249", "10001", "0", "-1", "abc", "1000ms", "1_000"] {
            assert_eq!(parse_delay_ms(Some(raw)), Err("delay_invalid"), "{raw}");
        }
    }

    #[test]
    fn off_unset_foreign_invalid_and_bad_config_touch_nothing() {
        let mut rig = Rig::new();
        rig.env.mode = Mode::Off;
        let preview = rig.preview(&pre(BulkAction::Add, MemberScope::All, OK));
        assert_eq!(preview.reply.code, "feature_off");
        assert!(preview.token.is_none());
        assert_shape(&preview.reply);
        assert_eq!(
            rig.confirm(&confirm_req(ConfirmToken::from_raw(1)))
                .reply
                .code,
            "feature_off"
        );
        assert_eq!(rig.cancel(&cancel_req(CALLER)).reply.code, "feature_off");
        assert_eq!(rig.resume().reply.code, "feature_off");
        assert!(rig.quiet());

        for home in [None, Some(0)] {
            let mut rig = Rig::new();
            rig.env.home_guild_id = home;
            assert_eq!(
                rig.preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
                    .reply
                    .code,
                "home_guild_unset"
            );
            assert!(rig.quiet());
        }
        let mut rig = Rig::new();
        rig.env.staff_role_id = None;
        assert_eq!(
            rig.preview(&pre(BulkAction::Remove, MemberScope::All, OK))
                .reply
                .code,
            "staff_role_unset"
        );
        assert!(rig.quiet());

        let mut rig = Rig::new();
        let mut req = pre(BulkAction::Add, MemberScope::All, OK);
        req.guild_id = None;
        assert_eq!(rig.preview(&req).reply.code, "no_guild");
        req.guild_id = Some(OTHER);
        assert_eq!(rig.preview(&req).reply.code, "foreign_guild");
        req.guild_id = Some(0);
        assert_eq!(rig.preview(&req).reply.code, "foreign_guild");
        assert!(rig.quiet());

        let mut rig = Rig::new();
        for caller in [0] {
            let mut req = pre(BulkAction::Add, MemberScope::All, OK);
            req.caller_id = caller;
            assert_eq!(rig.preview(&req).reply.code, "invalid_id");
        }
        let mut req = pre(BulkAction::Add, MemberScope::All, 0);
        assert_eq!(rig.preview(&req).reply.code, "invalid_id");
        rig.env.bot_user_id = 0;
        req.role_id = OK;
        assert_eq!(rig.preview(&req).reply.code, "invalid_id");
        assert!(rig.quiet());

        let mut rig = Rig::new();
        rig.env.protected_roles_invalid = true;
        assert_eq!(
            rig.preview(&pre(BulkAction::Add, MemberScope::All, OK))
                .reply
                .code,
            "protected_roles_invalid"
        );
        assert!(rig.quiet());
        let mut rig = Rig::new();
        rig.env.safeword_restricted_invalid = true;
        rig.env.safeword_restricted_role_ids.clear();
        assert_eq!(
            rig.preview(&pre(BulkAction::Add, MemberScope::All, OK))
                .reply
                .code,
            "safeword_restricted_invalid"
        );
        assert!(rig.quiet());

        let mut rig = Rig::new();
        rig.settings.delay_ms = 249;
        assert_eq!(
            rig.preview(&pre(BulkAction::Add, MemberScope::All, OK))
                .reply
                .code,
            "delay_invalid"
        );
        rig.settings.delay_ms = 10_001;
        assert_eq!(
            rig.confirm(&confirm_req(ConfirmToken::from_raw(9)))
                .reply
                .code,
            "delay_invalid"
        );
        assert!(rig.quiet());
    }

    #[test]
    fn non_staff_is_refused_and_preview_matches_the_model() {
        let mut rig = Rig::new();
        let mut req = pre(BulkAction::Add, MemberScope::Humans, OK);
        req.caller_id = PEON;
        let refused = rig.preview(&req);
        assert_eq!(refused.reply.code, "not_staff");
        assert!(refused.token.is_none());
        assert!(rig.exec.calls.is_empty());
        assert_eq!(rig.audit.entries.len(), 1);
        assert_eq!(rig.members.calls.len(), 0);

        let mut rig = Rig::new();
        rig.safeword.states.insert(H4, Some(SafewordState::Active));
        rig.safeword.states.insert(H1, None);
        let world = rig.world.lock().expect("world").clone_members();
        let _ = world;
        let snapshot = {
            let guard = rig.world.lock().expect("world");
            (guard.roles.clone(), guard.members.clone())
        };
        let env = rig.env.clone();
        let expected = model(
            &World {
                roles: snapshot.0,
                members: snapshot.1,
            },
            &env,
            CALLER,
            RESTRICTED,
            BulkAction::Add,
            MemberScope::Humans,
            &rig.safeword.states,
        );
        // Hand count for this fixture: bots out of scope, caller/boss/H3 not above,
        // H4 active and H1 unreadable are safeword skips, nobody holds RESTRICTED.
        assert_eq!(expected.out_of_scope, 2);
        assert_eq!(expected.not_above_target, 3);
        assert_eq!(expected.safeword_restricted, 2);
        assert_eq!(expected.would_change, 2);
        assert_eq!(expected.already_held, 0);
        let got = rig.preview(&pre(BulkAction::Add, MemberScope::Humans, RESTRICTED));
        assert_eq!(got.reply.code, "preview");
        assert_eq!(got.counts, expected);
        assert!(got.token.is_some());
        assert!(rig.exec.calls.is_empty());
        assert!(rig.sleeper.slept.is_empty());
        assert_eq!(rig.audit.entries.len(), 1);
        assert_eq!(rig.audit.entries[0].code, "preview");
        assert_eq!(rig.alerts.codes.len(), 0);
        assert_shape(&got.reply);
    }

    trait CloneMembers {
        fn clone_members(&self) -> HashMap<u64, Vec<Person>>;
    }
    impl CloneMembers for World {
        fn clone_members(&self) -> HashMap<u64, Vec<Person>> {
            self.members.clone()
        }
    }

    #[test]
    fn every_skip_reason_and_both_scopes() {
        let mut rig = Rig::new();
        let add = rig.preview(&pre(BulkAction::Add, MemberScope::Humans, OK));
        assert_eq!(add.counts.out_of_scope, 2, "bots");
        assert_eq!(add.counts.not_above_target, 3, "caller, boss, peer");
        assert_eq!(add.counts.already_held, 1, "H2");
        assert_eq!(add.counts.would_change, 3, "peon, H1, H4");
        assert_eq!(add.counts.safeword_restricted, 0);
        assert_eq!(add.counts.not_held, 0);

        let mut rig = Rig::new();
        let bots = rig.preview(&pre(BulkAction::Add, MemberScope::Bots, OK));
        assert_eq!(bots.counts.out_of_scope, 7);
        assert_eq!(
            bots.counts.would_change, 1,
            "B1; the bot user is above the caller"
        );
        assert!(bots.counts.not_above_target >= 1);

        let mut rig = Rig::new();
        let removal = rig.preview(&pre(BulkAction::Remove, MemberScope::All, OK));
        assert_eq!(removal.counts.would_change, 1);
        assert_eq!(removal.counts.not_held, 4);
        assert_eq!(removal.counts.out_of_scope, 0);
        assert!(rig.exec.calls.is_empty());
    }

    #[test]
    fn role_policy_refuses_at_preview_without_listing_members() {
        let cases = [
            (HOME, "everyone_role"),
            (MANAGED, "managed_role"),
            (PROT, "protected_role"),
            (HIGH, "actor_not_above_role"),
            (EQ, "actor_not_above_role"),
            (AT_BOT, "at_or_above_bot"),
            (ABOVE_BOT, "at_or_above_bot"),
            (799_999, "role_deleted"),
        ];
        for (role, code) in cases {
            let mut rig = Rig::new();
            let got = rig.preview(&pre(BulkAction::Add, MemberScope::All, role));
            assert_eq!(got.reply.code, code, "{role}");
            assert!(got.token.is_none());
            assert!(rig.members.calls.is_empty(), "{code}");
            assert!(rig.exec.calls.is_empty());
            assert!(rig.alerts.codes.is_empty());
            assert_eq!(rig.audit.entries.len(), 1);
        }
        for i in 0..6 {
            let mut rig = Rig::new();
            let got = rig.preview(&pre(BulkAction::Remove, MemberScope::All, PRIV_BASE + i));
            assert_eq!(got.reply.code, "privileged_permission");
            assert!(rig.members.calls.is_empty());
        }
        let mut rig = Rig::new();
        let got = rig.preview(&pre(BulkAction::Add, MemberScope::All, BELOW));
        assert_eq!(got.reply.code, "preview");
        assert!(got.token.is_some());

        let mut rig = Rig::new();
        {
            let mut world = rig.world.lock().expect("world");
            world.members.get_mut(&HOME).expect("home")[0].roles.clear();
        }
        let got = rig.preview(&pre(BulkAction::Add, MemberScope::All, OK));
        assert_eq!(got.reply.code, "at_or_above_bot");
        assert!(rig.exec.calls.is_empty());
    }

    #[test]
    fn confirm_writes_in_join_order_with_throttle_and_reason() {
        let mut rig = Rig::new();
        let preview = rig.preview(&pre(BulkAction::Add, MemberScope::Humans, OK));
        let token = preview.token.expect("token");
        let job = rig.confirm(&confirm_req(token));
        assert_eq!(job.reply.code, "completed");
        assert_eq!(job.counts.written, 3);
        assert_eq!(job.counts.already_done, 1);
        assert_eq!(job.counts.out_of_scope, 2);
        assert_eq!(job.counts.not_above_target, 3);
        assert_eq!(job.counts.remaining, 0);
        assert_shape(&job.reply);
        let ids: Vec<u64> = rig.exec.calls.iter().map(|c| c.member).collect();
        assert_eq!(ids, vec![PEON, H1, H4]);
        let reason = audit_reason(BulkAction::Add, CALLER);
        assert!(rig
            .exec
            .calls
            .iter()
            .all(|c| c.reason == reason && c.op == "add"));
        assert_eq!(rig.sleeper.slept, vec![DEFAULT_DELAY_MS, DEFAULT_DELAY_MS]);
        assert!(rig.holds(PEON, OK) && rig.holds(H1, OK) && rig.holds(H4, OK));
        assert!(!rig.holds(B1, OK));
        assert!(rig.alerts.codes.is_empty());
    }

    #[test]
    fn token_matrix_wrong_caller_reused_unknown_and_expiry_edge() {
        let mut rig = Rig::new();
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        let mut wrong = confirm_req(token);
        wrong.caller_id = BOSS;
        assert_eq!(rig.confirm(&wrong).reply.code, "token_invalid");
        assert!(rig.exec.calls.is_empty());
        assert!(
            rig.tokens.peek(token).is_some(),
            "wrong caller must not consume"
        );

        rig.clock.now = NOW + TOKEN_TTL_SECS;
        let ok = rig.confirm(&confirm_req(token));
        assert_eq!(ok.reply.code, "completed");
        assert!(!rig.exec.calls.is_empty());
        let calls = rig.exec.calls.len();
        assert_eq!(rig.confirm(&confirm_req(token)).reply.code, "token_invalid");
        assert_eq!(rig.exec.calls.len(), calls);

        let mut rig = Rig::new();
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        rig.clock.now = NOW + TOKEN_TTL_SECS + 1;
        assert_eq!(rig.confirm(&confirm_req(token)).reply.code, "token_expired");
        assert!(rig.exec.calls.is_empty());
        assert_eq!(rig.confirm(&confirm_req(token)).reply.code, "token_invalid");

        let mut rig = Rig::new();
        assert_eq!(
            rig.confirm(&confirm_req(ConfirmToken::from_raw(42)))
                .reply
                .code,
            "token_invalid"
        );
        assert!(rig.exec.calls.is_empty());
        assert_eq!(rig.catalog.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn busy_guild_does_not_consume_the_second_token() {
        let mut rig = Rig::new();
        rig.exec.halt_after = Some(1);
        let first = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("t1");
        assert_eq!(rig.confirm(&confirm_req(first)).reply.code, "interrupted");
        assert_eq!(rig.exec.calls.len(), 1);
        rig.flag.0.store(false, Ordering::SeqCst);
        rig.exec.halt_after = None;
        let second = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, BELOW))
            .token
            .expect("t2");
        assert_eq!(rig.confirm(&confirm_req(second)).reply.code, "bulk_busy");
        assert!(rig.tokens.peek(second).is_some());
        assert_eq!(rig.exec.calls.len(), 1);
        let done = drive(&mut rig);
        assert_eq!(done.reply.code, "completed");
        let after = rig.confirm(&confirm_req(second));
        assert_eq!(after.reply.code, "completed");
        assert!(rig.exec.calls.iter().any(|c| c.role == BELOW));
    }

    fn drive(rig: &mut Rig) -> JobResult {
        let mut last = rig.resume();
        for _ in 0..8 {
            if last.reply.code != "interrupted" {
                return last;
            }
            rig.flag.0.store(false, Ordering::SeqCst);
            last = rig.resume();
        }
        last
    }

    #[test]
    fn rate_limit_is_retried_clamped_and_not_retried_for_other_codes() {
        let mut rig = Rig::new();
        rig.exec.script.push_back(Err(failure(429, Some(50))));
        rig.exec.script.push_back(Err(failure(429, Some(u64::MAX))));
        rig.exec.script.push_back(Ok(()));
        // Only one write target so the script is not shared with later members.
        {
            let mut world = rig.world.lock().expect("world");
            let members = world.members.get_mut(&HOME).expect("home");
            members.retain(|m| m.id == BOT || m.id == CALLER || m.id == H1);
        }
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        let job = rig.confirm(&confirm_req(token));
        assert_eq!(job.reply.code, "completed");
        assert_eq!(rig.exec.calls.len(), 3);
        assert_eq!(rig.sleeper.slept, vec![50, grant::MAX_SLEEP_MS]);
        assert!(rig.holds(H1, OK));
        assert!(rig
            .exec
            .calls
            .iter()
            .all(|c| c.reason == audit_reason(BulkAction::Add, CALLER)));

        let mut rig = Rig::new();
        {
            let mut world = rig.world.lock().expect("world");
            let members = world.members.get_mut(&HOME).expect("home");
            members.retain(|m| m.id == BOT || m.id == CALLER || m.id == H1 || m.id == H4);
        }
        for hint in [10_u64, 20, 30, 40] {
            rig.exec.script.push_back(Err(failure(429, Some(hint))));
        }
        rig.exec.script.push_back(Ok(()));
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        let job = rig.confirm(&confirm_req(token));
        assert_eq!(job.reply.code, "completed");
        let h1 = rig.exec.calls.iter().filter(|c| c.member == H1).count();
        assert_eq!(h1, 4);
        assert!(!rig.holds(H1, OK));
        assert!(rig.holds(H4, OK));
        assert!(rig.sleeper.slept.contains(&10));
        assert!(rig.sleeper.slept.contains(&30));
        assert!(!rig.sleeper.slept.contains(&40));
        assert_eq!(job.counts.failed_rate_limited, 1);

        let mut rig = Rig::new();
        {
            let mut world = rig.world.lock().expect("world");
            let members = world.members.get_mut(&HOME).expect("home");
            members.retain(|m| m.id == BOT || m.id == CALLER || m.id == H1 || m.id == H4);
        }
        rig.exec.script.push_back(Err(failure(500, Some(999))));
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        rig.confirm(&confirm_req(token));
        assert_eq!(rig.exec.calls.iter().filter(|c| c.member == H1).count(), 1);
        assert!(!rig.sleeper.slept.contains(&999));
        assert!(rig.holds(H4, OK));
        assert_eq!(rig.alerts.codes.len(), 0);
    }

    #[test]
    fn forbidden_aborts_immediately_and_streak_aborts_after_ten() {
        let mut rig = Rig::new();
        rig.exec.script.push_back(Err(failure(403, None)));
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        let job = rig.confirm(&confirm_req(token));
        assert_eq!(job.reply.code, "forbidden");
        assert_eq!(rig.exec.calls.len(), 1);
        assert_eq!(rig.alerts.codes, vec!["forbidden"]);
        assert_eq!(job.counts.failed_forbidden, 1);
        assert!(job.counts.remaining > 0);
        assert!(!rig.holds(H1, OK));

        let mut rig = Rig::new();
        {
            let mut world = rig.world.lock().expect("world");
            let members = world.members.get_mut(&HOME).expect("home");
            members.retain(|m| m.id == BOT || m.id == CALLER);
            for i in 0..12 {
                members.push(person(930_000 + i, false, vec![LOW], (20 + i) as i64));
            }
        }
        for _ in 0..12 {
            rig.exec.script.push_back(Err(failure(500, None)));
        }
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        let job = rig.confirm(&confirm_req(token));
        assert_eq!(job.reply.code, "bulk_aborted");
        assert_eq!(rig.alerts.codes, vec!["bulk_aborted"]);
        assert_eq!(job.counts.failed_other, 10);
        assert_eq!(rig.exec.calls.len(), 10);

        let mut rig = Rig::new();
        {
            let mut world = rig.world.lock().expect("world");
            let members = world.members.get_mut(&HOME).expect("home");
            members.retain(|m| m.id == BOT || m.id == CALLER);
            for i in 0..20 {
                members.push(person(940_000 + i, false, vec![LOW], (20 + i) as i64));
            }
        }
        for _ in 0..9 {
            rig.exec.script.push_back(Err(failure(500, None)));
        }
        rig.exec.script.push_back(Ok(()));
        for _ in 0..9 {
            rig.exec.script.push_back(Err(failure(500, None)));
        }
        rig.exec.script.push_back(Ok(()));
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::All, OK))
            .token
            .expect("token");
        let job = rig.confirm(&confirm_req(token));
        assert_eq!(job.reply.code, "completed");
        assert!(rig.alerts.codes.is_empty());
        assert!(job.counts.written >= 1);
    }

    #[test]
    fn skips_do_not_reset_the_failure_streak() {
        let mut rig = Rig::new();
        {
            let mut world = rig.world.lock().expect("world");
            let members = world.members.get_mut(&HOME).expect("home");
            members.retain(|m| m.id == BOT || m.id == CALLER);
            for i in 0..9 {
                members.push(person(920_000 + i, false, vec![LOW], (20 + i) as i64));
            }
            members.push(person(920_100, true, vec![LOW], 40));
            members.push(person(920_101, true, vec![LOW], 41));
            members.push(person(920_102, false, vec![LOW], 42));
        }
        for _ in 0..10 {
            rig.exec.script.push_back(Err(failure(500, None)));
        }
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        let job = rig.confirm(&confirm_req(token));
        assert_eq!(job.reply.code, "bulk_aborted");
        assert_eq!(rig.alerts.codes, vec!["bulk_aborted"]);
        assert_eq!(job.counts.failed_other, 10);
        assert!(job.counts.out_of_scope >= 2);
    }

    #[test]
    fn hierarchy_and_protected_refuse_again_at_job_time() {
        let mut rig = Rig::new();
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        rig.env.protected_role_ids.push(OK);
        let job = rig.confirm(&confirm_req(token));
        assert_eq!(job.reply.code, "protected_role");
        assert!(rig.exec.calls.is_empty());
        assert_eq!(rig.alerts.codes, vec!["protected_role"]);

        let mut rig = Rig::new();
        let mut req = pre(BulkAction::Add, MemberScope::Humans, HIGH);
        req.caller_id = BOSS;
        let token = rig.preview(&req).token.expect("token");
        {
            let mut world = rig.world.lock().expect("world");
            let boss = world
                .members
                .get_mut(&HOME)
                .expect("home")
                .iter_mut()
                .find(|m| m.id == BOSS)
                .expect("boss");
            boss.roles = vec![STAFF];
        }
        let mut confirm = confirm_req(token);
        confirm.caller_id = BOSS;
        let job = rig.confirm(&confirm);
        assert_eq!(job.reply.code, "actor_not_above_role");
        assert!(rig.exec.calls.is_empty());
        assert_eq!(rig.alerts.codes, vec!["actor_not_above_role"]);
    }

    #[test]
    fn prewrite_recheck_uses_fresh_roles_not_the_page_snapshot() {
        let mut rig = Rig::new();
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        let stale = {
            let world = rig.world.lock().expect("world");
            world.members[&HOME]
                .iter()
                .map(|m| (m.id, m.roles.clone()))
                .collect()
        };
        {
            let mut world = rig.world.lock().expect("world");
            for member in world.members.get_mut(&HOME).expect("home") {
                if !member.roles.contains(&OK) {
                    member.roles.push(OK);
                }
            }
        }
        rig.members.stale = Some(stale);
        let job = rig.confirm(&confirm_req(token));
        assert_eq!(job.reply.code, "completed");
        assert!(
            rig.exec.calls.is_empty(),
            "fresh catalog already has the role"
        );
        assert!(job.counts.already_done >= 3);
        assert_eq!(job.counts.written, 0);
    }

    #[test]
    fn persist_is_after_the_write_and_resume_does_not_repeat() {
        let mut rig = Rig::new();
        {
            let mut world = rig.world.lock().expect("world");
            world.members.get_mut(&HOME).expect("home").retain(|m| {
                m.id == BOT || m.id == CALLER || m.id == H1 || m.id == H4 || m.id == PEON
            });
        }
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        rig.confirm(&confirm_req(token));
        let log = rig.progress.log.lock().expect("log").clone();
        let written: Vec<u64> = rig.exec.calls.iter().map(|c| c.member).collect();
        assert!(!written.is_empty());
        for id in &written {
            let exec_at = log.iter().position(|e| e.0 == 1 && e.1 == *id);
            let save_at = log.iter().position(|e| e.0 == 2 && e.1 == *id);
            assert!(exec_at.is_some() && save_at.is_some(), "{id}");
            assert!(exec_at.expect("exec") < save_at.expect("save"), "{id}");
        }
    }

    #[test]
    fn restart_matches_uninterrupted_across_500_seeds() {
        for seed in 1..=500u64 {
            let full = run_seed(seed, None);
            let killed = run_seed(seed, Some(seed % 7));
            assert_eq!(full.0, killed.0, "holders seed {seed}");
            assert_eq!(full.1, killed.1, "writes seed {seed}");
            let mut seen = killed.1.clone();
            seen.sort_unstable();
            seen.dedup();
            assert_eq!(seen.len(), killed.1.len(), "repeat seed {seed}");
        }
    }

    fn lcg(state: &mut u64) -> u64 {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        *state
    }

    fn run_seed(seed: u64, kill: Option<u64>) -> (Vec<u64>, Vec<u64>) {
        let mut state = seed;
        let n = 4 + (lcg(&mut state) % 6) as usize;
        let mut rig = Rig::new();
        {
            let mut world = rig.world.lock().expect("world");
            let members = world.members.get_mut(&HOME).expect("home");
            members.retain(|m| m.id == BOT || m.id == CALLER);
            for i in 0..n {
                let id = 800_000 + i as u64;
                let mut roles = vec![LOW];
                if lcg(&mut state) % 5 == 0 {
                    roles.push(OK);
                }
                let bot = lcg(&mut state) % 7 == 0;
                members.push(person(id, bot, roles, 100 + i as i64));
            }
        }
        if let Some(k) = kill {
            if k == 0 {
                rig.flag.0.store(true, Ordering::SeqCst);
            } else {
                rig.exec.halt_after = Some(k);
            }
        }
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        let first = rig.confirm(&confirm_req(token));
        if first.reply.code == "interrupted" {
            rig.flag.0.store(false, Ordering::SeqCst);
            rig.exec.halt_after = None;
            let _ = drive(&mut rig);
        }
        let mut holders = Vec::new();
        {
            let world = rig.world.lock().expect("world");
            for member in &world.members[&HOME] {
                if member.roles.contains(&OK) && member.id >= 800_000 {
                    holders.push(member.id);
                }
            }
        }
        holders.sort_unstable();
        let writes: Vec<u64> = rig.exec.calls.iter().map(|c| c.member).collect();
        (holders, writes)
    }

    #[test]
    fn already_done_when_the_change_is_already_applied() {
        let mut rig = Rig::new();
        {
            let mut world = rig.world.lock().expect("world");
            world.members.get_mut(&HOME).expect("home").retain(|m| {
                m.id == BOT || m.id == CALLER || m.id == H1 || m.id == H4 || m.id == PEON
            });
        }
        rig.exec.halt_after = Some(1);
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        assert_eq!(rig.confirm(&confirm_req(token)).reply.code, "interrupted");
        assert_eq!(rig.exec.calls.len(), 1);
        {
            let mut world = rig.world.lock().expect("world");
            let next = world
                .members
                .get_mut(&HOME)
                .expect("home")
                .iter_mut()
                .find(|m| m.id == H1)
                .expect("h1");
            next.roles.push(OK);
        }
        rig.flag.0.store(false, Ordering::SeqCst);
        rig.exec.halt_after = None;
        let done = drive(&mut rig);
        assert_eq!(done.reply.code, "completed");
        assert!(!rig.exec.calls.iter().skip(1).any(|c| c.member == H1));
        assert!(done.counts.already_done >= 1);
        assert!(rig.holds(H1, OK));
        assert!(rig.holds(H4, OK));
    }

    #[test]
    fn cancel_stops_after_the_inflight_write_and_does_not_restart() {
        let mut rig = Rig::new();
        rig.exec.halt_after = Some(2);
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        assert_eq!(rig.confirm(&confirm_req(token)).reply.code, "interrupted");
        rig.flag.0.store(false, Ordering::SeqCst);
        let stopped = rig.cancel(&cancel_req(CALLER));
        assert_eq!(stopped.reply.code, "cancelled");
        assert_eq!(stopped.counts.written, 2);
        assert!(stopped.counts.remaining > 0);
        assert_shape(&stopped.reply);
        let calls = rig.exec.calls.len();
        let again = rig.resume();
        assert_eq!(again.reply.code, "cancelled");
        assert_eq!(rig.exec.calls.len(), calls);
        assert_eq!(rig.resume().reply.code, "cancelled");
        assert_eq!(rig.exec.calls.len(), calls);

        let mut rig = Rig::new();
        rig.exec.cancel_on = Some(2);
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        let job = rig.confirm(&confirm_req(token));
        assert_eq!(job.reply.code, "cancelled");
        assert_eq!(rig.exec.calls.len(), 2);
        assert!(job.counts.remaining > 0);
        let calls = rig.exec.calls.len();
        assert_eq!(rig.resume().reply.code, "cancelled");
        assert_eq!(rig.exec.calls.len(), calls);

        let mut rig = Rig::new();
        rig.exec.halt_after = Some(1);
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        rig.confirm(&confirm_req(token));
        rig.flag.0.store(false, Ordering::SeqCst);
        assert_eq!(rig.cancel(&cancel_req(PEON)).reply.code, "not_staff");
        rig.exec.halt_after = None;
        let done = drive(&mut rig);
        assert_eq!(done.reply.code, "completed");
        assert!(done.counts.written > 1);
    }

    #[test]
    fn shadow_and_off_write_nothing_including_on_resume() {
        let mut rig = Rig::new();
        rig.env.mode = Mode::Shadow;
        let preview = rig.preview(&pre(BulkAction::Add, MemberScope::Humans, OK));
        assert_eq!(preview.reply.code, "would_add");
        assert_eq!(preview.counts.would_change, 3);
        let token = preview.token.expect("token");
        let job = rig.confirm(&confirm_req(token));
        assert_eq!(job.reply.code, "would_add");
        assert_eq!(job.counts.would_change, 3);
        assert_eq!(job.counts.written, 0);
        assert!(rig.exec.calls.is_empty());
        assert!(rig.sleeper.slept.is_empty());
        assert!(!rig.holds(H1, OK));
        assert!(rig.alerts.codes.is_empty());

        let mut rig = Rig::new();
        rig.exec.halt_after = Some(1);
        let token = rig
            .preview(&pre(BulkAction::Remove, MemberScope::All, OK))
            .token
            .expect("token");
        rig.confirm(&confirm_req(token));
        let calls = rig.exec.calls.len();
        rig.flag.0.store(false, Ordering::SeqCst);
        rig.exec.halt_after = None;
        rig.env.mode = Mode::Shadow;
        let shadowed = rig.resume();
        assert_eq!(shadowed.reply.code, "would_remove");
        assert_eq!(rig.exec.calls.len(), calls);
        rig.env.mode = Mode::Off;
        assert_eq!(rig.resume().reply.code, "feature_off");
        assert_eq!(rig.exec.calls.len(), calls);
    }

    #[test]
    fn two_guilds_are_isolated() {
        let mut rig = Rig::new();
        let before = rig.members.calls.len();
        let mut foreign = pre(BulkAction::Add, MemberScope::All, OK);
        foreign.guild_id = Some(OTHER);
        let got = rig.preview(&foreign);
        assert_eq!(got.reply.code, "foreign_guild");
        assert_eq!(rig.members.calls.len(), before);
        assert!(rig.exec.calls.is_empty());
        assert!(rig.alerts.codes.is_empty());
        assert_eq!(rig.audit.entries.len(), 0);

        rig.exec.halt_after = Some(1);
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        rig.confirm(&confirm_req(token));
        let home_writes = rig.exec.calls.len();
        rig.flag.0.store(false, Ordering::SeqCst);
        rig.exec.halt_after = None;
        rig.env.home_guild_id = Some(OTHER);
        let mut other = pre(BulkAction::Add, MemberScope::Humans, OK);
        other.guild_id = Some(OTHER);
        let other_token = rig.preview(&other).token.expect("other");
        let mut other_confirm = confirm_req(other_token);
        other_confirm.guild_id = Some(OTHER);
        let other_job = rig.confirm(&other_confirm);
        assert_eq!(other_job.reply.code, "completed");
        assert!(rig.exec.calls.len() > home_writes);
        assert!(rig.holds(H1, OK));
        assert_eq!(
            rig.exec.calls.iter().filter(|c| c.member == PEON).count(),
            1
        );
        assert!(!rig.exec.calls.iter().any(|c| c.member == H4));
    }

    #[test]
    fn twenty_thousand_members_are_paged_and_not_held_at_once() {
        let mut rig = Rig::new();
        {
            let mut world = rig.world.lock().expect("world");
            let members = world.members.get_mut(&HOME).expect("home");
            members.retain(|m| m.id == BOT || m.id == CALLER);
            for i in 0..20_000 {
                members.push(person(3_000_000 + i, true, vec![LOW], (1_000 + i) as i64));
            }
        }
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        rig.members.calls.clear();
        let job = rig.confirm(&confirm_req(token));
        assert_eq!(job.reply.code, "completed");
        assert!(rig.exec.calls.is_empty());
        assert!(job.counts.out_of_scope >= 20_000);
        assert!(rig.members.calls.len() >= 200);
        assert!(rig.members.calls.iter().all(|c| c.limit == MAX_PAGE_SIZE));
        assert!(rig.members.calls[1].saves_seen > rig.members.calls[0].saves_seen);
        assert!(rig.members.calls[50].saves_seen > rig.members.calls[1].saves_seen);
    }

    #[test]
    fn oversize_page_is_truncated_and_stuck_cursor_stops() {
        let mut rig = Rig::new();
        {
            let mut world = rig.world.lock().expect("world");
            let members = world.members.get_mut(&HOME).expect("home");
            members.retain(|m| m.id == BOT || m.id == CALLER);
            for i in 0..250 {
                members.push(person(4_000_000 + i, false, vec![LOW], (100 + i) as i64));
            }
        }
        rig.members.overshoot = true;
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        rig.members.calls.clear();
        let job = rig.confirm(&confirm_req(token));
        assert_eq!(job.counts.written, 250);
        assert!(rig.members.calls.len() >= 3);
        assert_eq!(rig.members.calls[1].after, Some(4_000_000 + 97));
        assert!(rig.members.calls.iter().all(|c| c.limit == MAX_PAGE_SIZE));

        let mut rig = Rig::new();
        rig.members.stuck = true;
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        let job = rig.confirm(&confirm_req(token));
        assert_eq!(job.reply.code, "facts_unavailable");
        assert!(rig.exec.calls.len() <= 1);
        assert_eq!(rig.alerts.codes, vec!["facts_unavailable"]);
    }

    #[test]
    fn replies_alerts_and_debug_omit_ids_and_names() {
        const SENTINEL_ID: u64 = 9_876_543_210_987;
        const SENTINEL_NAME: &str = "ZzSecretName";
        let mut rig = Rig::new();
        {
            let mut world = rig.world.lock().expect("world");
            world.members.get_mut(&HOME).expect("home").push(person(
                SENTINEL_ID,
                false,
                vec![LOW],
                50,
            ));
        }
        let token = rig
            .preview(&pre(BulkAction::Add, MemberScope::Humans, OK))
            .token
            .expect("token");
        let job = rig.confirm(&confirm_req(token));
        let shown = format!("{job:?} {:?}", rig.alerts.codes);
        assert!(!shown.contains(&SENTINEL_ID.to_string()), "{shown}");
        assert!(!shown.contains(SENTINEL_NAME));
        assert!(!format!("{:?}", failure(403, None)).contains(SENTINEL_NAME));
        assert!(!format!("{:?}", ConfirmToken::from_raw(SENTINEL_ID))
            .contains(&SENTINEL_ID.to_string()));

        let mut rig = Rig::new();
        let got = rig.preview(&pre(BulkAction::Add, MemberScope::All, SENTINEL_ID));
        let shown = format!("{got:?}");
        assert_eq!(got.reply.code, "role_deleted");
        assert!(!shown.contains(&SENTINEL_ID.to_string()));
        assert!(!shown.contains(SENTINEL_NAME));
        assert!(rig.alerts.codes.is_empty());
    }

    #[test]
    fn liveness_seeded_runs_account_for_every_member() {
        for seed in 1..=40u64 {
            let mut state = seed.wrapping_mul(17);
            let mut rig = Rig::new();
            let n = 8;
            {
                let mut world = rig.world.lock().expect("world");
                let members = world.members.get_mut(&HOME).expect("home");
                members.retain(|m| m.id == BOT || m.id == CALLER);
                for i in 0..n {
                    members.push(person(810_000 + i, false, vec![LOW], (10 + i) as i64));
                }
            }
            let total = { rig.world.lock().expect("world").members[&HOME].len() as u64 };
            for _ in 0..n {
                let roll = lcg(&mut state) % 5;
                if roll == 0 {
                    rig.exec.script.push_back(Err(failure(500, None)));
                } else if roll == 1 {
                    rig.exec.script.push_back(Err(failure(429, Some(5))));
                    rig.exec.script.push_back(Ok(()));
                } else {
                    rig.exec.script.push_back(Ok(()));
                }
            }
            let token = rig
                .preview(&pre(BulkAction::Add, MemberScope::All, OK))
                .token
                .expect("token");
            let job = rig.confirm(&confirm_req(token));
            assert_ne!(job.reply.code, "interrupted", "seed {seed}");
            assert_eq!(
                job.counts.accounted(),
                total,
                "seed {seed} {}",
                job.reply.code
            );
            let terminal = matches!(
                job.reply.code,
                "completed" | "bulk_aborted" | "forbidden" | "would_add" | "facts_unavailable"
            );
            assert!(terminal, "{}", job.reply.code);
        }
    }

    #[test]
    fn remove_uses_the_remove_reason_and_joined_order() {
        let mut rig = Rig::new();
        {
            let mut world = rig.world.lock().expect("world");
            let members = world.members.get_mut(&HOME).expect("home");
            for member in members.iter_mut() {
                if member.id == H1 || member.id == PEON || member.id == H4 {
                    member.roles.push(OK);
                }
            }
            if let Some(h1) = members.iter_mut().find(|m| m.id == H1) {
                h1.joined = 30;
            }
            if let Some(peon) = members.iter_mut().find(|m| m.id == PEON) {
                peon.joined = 5;
            }
        }
        let token = rig
            .preview(&pre(BulkAction::Remove, MemberScope::Humans, OK))
            .token
            .expect("token");
        let job = rig.confirm(&confirm_req(token));
        assert_eq!(job.reply.code, "completed");
        let ids: Vec<u64> = rig.exec.calls.iter().map(|c| c.member).collect();
        assert_eq!(ids, vec![PEON, H2, H4, H1]);
        let reason = audit_reason(BulkAction::Remove, CALLER);
        assert!(rig
            .exec
            .calls
            .iter()
            .all(|c| c.op == "remove" && c.reason == reason));
        assert!(!rig.holds(H1, OK));
    }
}
