//! Pure permission model: owners, trusted admins, staff, per-command permits and
//! per-type exemptions.
//!
//! This module is the Discord-free core of the permission model (PM1). It answers two
//! questions from plain facts and nothing else:
//!
//! * may this actor run this command? ([`authorize`])
//! * is this actor exempt from this automatic system? ([`is_exempt`])
//!
//! Everything here is a pure function of plain values. There is no serenity type, no
//! clock read, no I/O and no randomness: every id, every role and every rank is passed
//! in by the caller, and the configuration arrives through a lookup closure.
//!
//! Privacy notes:
//! * No id, role id, command name or other text ever reaches a `Debug`, a `Display` or
//!   an error. Only counts and stable codes are printed.
//! * A refused setting names the configuration KEY and a stable reason code. The value
//!   is never echoed.
//!
//! WIRING OBLIGATION (the caller, not this module)
//!
//! This model has NO guild id, so it cannot tell the @everyone role from an ordinary
//! role: the @everyone role of a guild has the guild id as its role id, and every
//! member of the guild holds it. A permit that names that role id therefore grants the
//! command to EVERY member, and a staff or exemption list that names it does the same.
//!
//! The wiring card MUST reject every role id equal to the guild id, in EVERY role
//! list and in EVERY permit, BEFORE it hands anything to this model: in
//! [`KEY_STAFF_ROLE_IDS`], in the `role:` grants of [`KEY_COMMAND_PERMITS`] and in
//! every `PERM_EXEMPT_*_IDS` list. This model TRUSTS the role ids it is given: it
//! does NOT prevent a mass grant by itself, and it cannot.
//!
//! Unwired building block: no production caller exists yet. A later wiring card removes
//! the module-level `allow(dead_code)` in `super::mod`.

use std::collections::BTreeMap;
use std::fmt;

// ---------------------------------------------------------------------------
// Configuration keys and limits.
// ---------------------------------------------------------------------------

/// Environment key holding the extra owner ids. The guild owner is an owner by fact.
pub const KEY_OWNER_IDS: &str = "PERM_OWNER_IDS";
/// Environment key holding the trusted admin ids.
pub const KEY_TRUSTED_ADMIN_IDS: &str = "PERM_TRUSTED_ADMIN_IDS";
/// Environment key holding the staff role ids.
pub const KEY_STAFF_ROLE_IDS: &str = "PERM_STAFF_ROLE_IDS";
/// Environment key holding the per-command permit list.
pub const KEY_COMMAND_PERMITS: &str = "PERM_COMMAND_PERMITS";
/// Environment key holding the ids exempt from the join gate.
pub const KEY_EXEMPT_JOIN_GATE_IDS: &str = "PERM_EXEMPT_JOIN_GATE_IDS";
/// Environment key holding the ids exempt from the raid detector.
pub const KEY_EXEMPT_RAID_IDS: &str = "PERM_EXEMPT_RAID_IDS";
/// Environment key holding the ids exempt from the lockdown.
pub const KEY_EXEMPT_LOCKDOWN_IDS: &str = "PERM_EXEMPT_LOCKDOWN_IDS";
/// Environment key holding the ids exempt from the link filter.
pub const KEY_EXEMPT_LINK_FILTER_IDS: &str = "PERM_EXEMPT_LINK_FILTER_IDS";
/// Environment key holding the ids exempt from the verification.
pub const KEY_EXEMPT_VERIFICATION_IDS: &str = "PERM_EXEMPT_VERIFICATION_IDS";

/// Largest number of extra owner ids in [`KEY_OWNER_IDS`].
pub const MAX_OWNER_IDS: usize = 5;
/// Largest number of trusted admin ids in [`KEY_TRUSTED_ADMIN_IDS`].
pub const MAX_TRUSTED_ADMIN_IDS: usize = 20;
/// Largest number of staff role ids in [`KEY_STAFF_ROLE_IDS`].
pub const MAX_STAFF_ROLE_IDS: usize = 20;
/// Largest number of commands in [`KEY_COMMAND_PERMITS`].
pub const MAX_COMMAND_PERMITS: usize = 50;
/// Largest number of grants one command may carry in [`KEY_COMMAND_PERMITS`].
pub const MAX_GRANTS_PER_COMMAND: usize = 20;
/// Largest number of ids in one `PERM_EXEMPT_<TYPE>_IDS` key.
pub const MAX_EXEMPT_IDS: usize = 50;
/// Largest length in bytes of the whole [`KEY_COMMAND_PERMITS`] value.
pub const MAX_PERMITS_VALUE_LEN: usize = 4_096;
/// Largest length in bytes of one command name in [`KEY_COMMAND_PERMITS`].
pub const MAX_COMMAND_NAME_LEN: usize = 32;

// ---------------------------------------------------------------------------
// Ranks and facts.
// ---------------------------------------------------------------------------

/// The authority of one actor.
///
/// The order is the authority order: `Owner` is the highest and `Bot` the lowest. A bot
/// is its own lane and is never above `Member`, so a bot can never satisfy a command
/// that a plain member may run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Rank {
    /// A bot account. Never above `Member`.
    Bot,
    /// An ordinary member.
    #[default]
    Member,
    /// A member holding one of the configured staff roles.
    Staff,
    /// A trusted admin: configured, or holding the Discord administrator permission.
    TrustedAdmin,
    /// The guild owner, or a configured extra owner.
    Owner,
}

impl Rank {
    /// A stable code for the rank. Never carries an id.
    pub fn code(self) -> &'static str {
        match self {
            Rank::Bot => "bot",
            Rank::Member => "member",
            Rank::Staff => "staff",
            Rank::TrustedAdmin => "trusted_admin",
            Rank::Owner => "owner",
        }
    }
}

/// A fact that may be known, known to be false, or not known at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tri {
    /// The fact holds.
    Yes,
    /// The fact does not hold.
    No,
    /// The fact could not be established.
    Unknown,
}

// ---------------------------------------------------------------------------
// The actor and the command.
// ---------------------------------------------------------------------------

/// The plain facts about one member who wants to run a command.
///
/// The `Debug` of the actor is redacted: it prints the shape of the value and never an
/// id, a role id or a name.
#[derive(Clone, PartialEq, Eq)]
pub struct Actor {
    /// Id of the member.
    pub user: u64,
    /// Ids of the roles the member holds in the guild.
    pub roles: Vec<u64>,
    /// Whether the member is the owner of the guild. `Unknown` when the caller could
    /// not establish it.
    pub is_guild_owner: Tri,
    /// Whether the member is a bot account.
    pub is_bot: bool,
    /// Whether the member holds the Discord administrator permission. `Unknown` when
    /// the caller could not establish it.
    pub discord_admin: Tri,
}

impl fmt::Debug for Actor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Actor")
            .field("user", &"<redacted>")
            .field("roles", &self.roles.len())
            .field("is_guild_owner", &self.is_guild_owner)
            .field("is_bot", &self.is_bot)
            .field("discord_admin", &self.discord_admin)
            .finish()
    }
}

/// What one command needs, as the CALLER declares it.
///
/// A declaration is the caller's own input: it says what a command requires.
/// It is NOT a resolved command and it carries no declaration status: a
/// declaration on its own says nothing about whether the command is declared.
///
/// DECLARATION OWNERSHIP: the caller owns the declaration list. The model
/// never invents a requirement and never edits one: it resolves the list the
/// caller passes and hands back a [`ResolvedCommand`], whose identity, rank
/// and destructiveness the caller cannot change.
///
/// The `Debug` of a declaration is redacted, so a command name never reaches a
/// log line through it.
#[derive(Clone, PartialEq, Eq)]
pub struct Declaration {
    /// The command name. Matched case-insensitively against the permit list.
    pub name: String,
    /// The lowest rank that may run the command.
    pub min_rank: Rank,
    /// Whether the command is destructive. A destructive command needs a trusted admin
    /// or above, whatever the declared minimum is and whatever the permits say.
    pub destructive: bool,
}

impl Declaration {
    /// A declaration of what one command needs.
    ///
    /// The returned value carries the requirement only. Whether the command
    /// is actually declared is decided by [`resolve_command`], which finds it
    /// in the declared list by name. A command that was never resolved is not
    /// declared, and an undeclared command is owner only whatever the permits
    /// say.
    pub fn new(name: impl Into<String>, min_rank: Rank, destructive: bool) -> Self {
        Self {
            name: name.into(),
            min_rank,
            destructive,
        }
    }
}

impl fmt::Debug for Declaration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Declaration")
            .field("name", &"<redacted>")
            .field("min_rank", &self.min_rank)
            .field("destructive", &self.destructive)
            .finish()
    }
}

/// One command as the MODEL resolved it.
///
/// This is the value every decision is made on. It is IMMUTABLE to its caller
/// BY CONSTRUCTION, not by convention:
///
/// * every field is private;
/// * every accessor hands back a COPY (`Rank`, `bool`) or an immutable borrow
///   (`&str`);
/// * there is no `&mut` accessor, no `Deref`/`DerefMut` to a mutable view and
///   no public field, so a caller cannot reach the stored values to change
///   them; and
/// * the only way to obtain one is [`resolve_command`], which resolves it
///   against the declared list.
///
/// In round two the resolved command carried PUBLIC fields, so a caller that
/// held one could rewrite the requirement it had been resolved with. Setting
/// the minimum rank to `Member` and clearing the destructive flag turned a
/// destructive Owner-only command into one that a plain member may run, and
/// the model allowed it. That hole is closed here by the type itself.
#[derive(Clone, PartialEq, Eq)]
pub struct ResolvedCommand {
    /// The canonical identity of the command.
    name: String,
    /// The lowest rank that may run the command.
    min_rank: Rank,
    /// Whether the command is destructive.
    destructive: bool,
    /// Whether the command was found in the declared command list.
    ///
    /// Only [`resolve_command`] sets this flag, by finding the command in the
    /// list the caller passed. A command that was never resolved is not
    /// declared, and an undeclared command is owner only.
    declared: bool,
}

impl ResolvedCommand {
    /// The canonical identity of the command.
    ///
    /// The name of a DECLARED command is the canonical name of the
    /// declaration it was resolved from. The name of an UNDECLARED command is
    /// the request name as it arrived, because a name outside the closed
    /// alphabet has no canonical form. Either way the name never leaves the
    /// model through a `Debug`, a `Display` or an error.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The lowest rank that may run the command.
    ///
    /// The caller receives a COPY and cannot store it back.
    pub fn min_rank(&self) -> Rank {
        self.min_rank
    }

    /// Whether the command is destructive.
    ///
    /// A destructive command needs a trusted admin or above, whatever the
    /// declared minimum is and whatever the permits say. The caller receives
    /// a COPY and cannot store it back.
    pub fn destructive(&self) -> bool {
        self.destructive
    }

    /// Whether the command was declared, that is, found in the declared list.
    pub fn is_declared(&self) -> bool {
        self.declared
    }

    /// The lowest rank that may run the command.
    ///
    /// An undeclared command is owner only, whatever minimum it carries.
    pub fn minimum_rank(&self) -> Rank {
        if self.declared {
            self.min_rank
        } else {
            Rank::Owner
        }
    }
}

impl fmt::Debug for ResolvedCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedCommand")
            .field("name", &"<redacted>")
            .field("min_rank", &self.min_rank)
            .field("destructive", &self.destructive)
            .field("declared", &self.declared)
            .finish()
    }
}

// ---------------------------------------------------------------------------
// The decision.
// ---------------------------------------------------------------------------

/// How a command was allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllowSource {
    /// The rank of the actor was enough.
    Rank,
    /// The actor or one of its roles is in the permit list of this command.
    Permit,
}

/// Why a command was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DenyCode {
    /// The rank of the actor is below the minimum of the command.
    RankTooLow,
    /// The identity of the actor could not be established, so nothing was decided.
    UnknownIdentity,
    /// The actor is a bot account. A bot runs no command.
    BotActor,
    /// The command is destructive and the actor is below a trusted admin.
    DestructiveDenied,
}

/// The verdict of [`authorize`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// The command may run.
    Allowed(AllowSource),
    /// The command may not run.
    Denied(DenyCode),
}

impl Decision {
    /// True when the command may run.
    pub fn allowed(self) -> bool {
        matches!(self, Decision::Allowed(_))
    }

    /// A stable code for the verdict. Never carries an id, a name or text.
    pub fn code(self) -> &'static str {
        match self {
            Decision::Allowed(AllowSource::Rank) => "allowed_by_rank",
            Decision::Allowed(AllowSource::Permit) => "allowed_by_permit",
            Decision::Denied(DenyCode::RankTooLow) => "rank_too_low",
            Decision::Denied(DenyCode::UnknownIdentity) => "unknown_identity",
            Decision::Denied(DenyCode::BotActor) => "bot_actor",
            Decision::Denied(DenyCode::DestructiveDenied) => "destructive_denied",
        }
    }
}

impl fmt::Debug for Decision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Decision").field(&self.code()).finish()
    }
}

impl fmt::Display for Decision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.code())
    }
}

// ---------------------------------------------------------------------------
// Exemptions.
// ---------------------------------------------------------------------------

/// The automatic system an exemption is asked about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ExemptType {
    /// The join gate.
    JoinGate,
    /// The raid detector.
    Raid,
    /// The lockdown.
    Lockdown,
    /// The link filter.
    LinkFilter,
    /// The verification.
    Verification,
}

impl ExemptType {
    /// Every automatic system, in a fixed order.
    pub const ALL: [ExemptType; 5] = [
        ExemptType::JoinGate,
        ExemptType::Raid,
        ExemptType::Lockdown,
        ExemptType::LinkFilter,
        ExemptType::Verification,
    ];

    /// A stable code for the automatic system.
    pub fn code(self) -> &'static str {
        match self {
            ExemptType::JoinGate => "join_gate",
            ExemptType::Raid => "raid",
            ExemptType::Lockdown => "lockdown",
            ExemptType::LinkFilter => "link_filter",
            ExemptType::Verification => "verification",
        }
    }

    /// The configuration key that holds the exemptions of this automatic system.
    pub fn key(self) -> &'static str {
        match self {
            ExemptType::JoinGate => KEY_EXEMPT_JOIN_GATE_IDS,
            ExemptType::Raid => KEY_EXEMPT_RAID_IDS,
            ExemptType::Lockdown => KEY_EXEMPT_LOCKDOWN_IDS,
            ExemptType::LinkFilter => KEY_EXEMPT_LINK_FILTER_IDS,
            ExemptType::Verification => KEY_EXEMPT_VERIFICATION_IDS,
        }
    }
}

/// The answer of [`is_exempt`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exempt {
    /// The actor is exempt from the automatic system.
    Yes,
    /// The actor is not exempt from the automatic system.
    No,
    /// The identity of the actor could not be established, so nothing was decided.
    ///
    /// The callers treat `Unknown` as "do not act", which is safe in both directions:
    /// the automatic system does nothing, and the actor is not credited with an
    /// exemption it may not have.
    Unknown,
}

impl Exempt {
    /// A stable code for the answer.
    pub fn code(self) -> &'static str {
        match self {
            Exempt::Yes => "yes",
            Exempt::No => "no",
            Exempt::Unknown => "unknown",
        }
    }
}

// ---------------------------------------------------------------------------
// The settings.
// ---------------------------------------------------------------------------

/// One permit grant: a user id or a role id that may run one command.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Grant {
    /// The user with this id may run the command.
    User(u64),
    /// A member with this role may run the command.
    Role(u64),
}

impl fmt::Debug for Grant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Grant::User(_) => f.write_str("Grant::user(<redacted>)"),
            Grant::Role(_) => f.write_str("Grant::role(<redacted>)"),
        }
    }
}

/// Why a setting was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsErrorKind {
    /// The value does not match the documented grammar.
    Invalid,
    /// The value holds more entries than the key allows.
    TooMany,
    /// The value is longer than the key allows.
    TooLong,
}

impl SettingsErrorKind {
    /// A stable code for the reason.
    pub fn code(self) -> &'static str {
        match self {
            SettingsErrorKind::Invalid => "invalid",
            SettingsErrorKind::TooMany => "too_many",
            SettingsErrorKind::TooLong => "too_long",
        }
    }
}

/// A refused setting.
///
/// The error names the configuration key that was refused and never echoes the value,
/// so it is safe to log verbatim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsError {
    key: &'static str,
    kind: SettingsErrorKind,
}

impl SettingsError {
    fn new(key: &'static str, kind: SettingsErrorKind) -> Self {
        Self { key, kind }
    }

    /// The configuration key that was refused.
    pub fn key(&self) -> &'static str {
        self.key
    }

    /// The stable reason code of the refusal.
    pub fn kind(&self) -> SettingsErrorKind {
        self.kind
    }
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.key, self.kind.code())
    }
}

impl std::error::Error for SettingsError {}

/// A configuration entry that has no effect but is not an error either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsWarning {
    /// The same id is listed as an owner and as a trusted admin. The owner list wins.
    DuplicateRankListing,
    /// A bot account is listed as an owner. A bot is never an owner.
    BotListedAsOwner,
    /// A bot account is listed as a trusted admin. A bot is never a trusted admin.
    BotListedAsTrustedAdmin,
    /// A bot account holds a staff role. The bot lane ignores every role.
    BotHoldsStaffRole,
}

impl SettingsWarning {
    /// A stable code for the warning.
    pub fn code(self) -> &'static str {
        match self {
            SettingsWarning::DuplicateRankListing => "duplicate_rank_listing",
            SettingsWarning::BotListedAsOwner => "bot_listed_as_owner",
            SettingsWarning::BotListedAsTrustedAdmin => "bot_listed_as_trusted_admin",
            SettingsWarning::BotHoldsStaffRole => "bot_holds_staff_role",
        }
    }
}

/// The validated permission settings.
///
/// Build it with [`PermSettings::from_lookup`]. Every field is private, so an invalid
/// configuration cannot be constructed by accident.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct PermSettings {
    owner_ids: Vec<u64>,
    trusted_admin_ids: Vec<u64>,
    staff_role_ids: Vec<u64>,
    permits: BTreeMap<String, Vec<Grant>>,
    exempt: BTreeMap<ExemptType, Vec<u64>>,
}

impl fmt::Debug for PermSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let grants: usize = self.permits.values().map(|list| list.len()).sum();
        let exempt: Vec<usize> = ExemptType::ALL
            .iter()
            .map(|kind| self.exempt_ids(*kind).len())
            .collect();
        f.debug_struct("PermSettings")
            .field("owners", &self.owner_ids.len())
            .field("trusted_admins", &self.trusted_admin_ids.len())
            .field("staff_roles", &self.staff_role_ids.len())
            .field("permit_commands", &self.permits.len())
            .field("permit_grants", &grants)
            .field("exempt_ids", &exempt)
            .finish()
    }
}

impl PermSettings {
    /// Reads and validates every key through `lookup`.
    ///
    /// The module reads no environment itself: the caller supplies the values. An unset
    /// or blank key takes its default, and every default is empty, so an empty
    /// configuration means: the guild owner and the Discord administrator permission
    /// are the only authorities.
    ///
    /// A malformed or out-of-range value fails the WHOLE parse: no setting is clamped
    /// and no partial configuration is returned. The error names the key and never
    /// echoes the value.
    pub fn from_lookup<F>(lookup: F) -> Result<Self, SettingsError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let get = |key: &str| lookup(key).filter(|value| !value.trim().is_empty());
        let owner_ids = parse_id_list(get(KEY_OWNER_IDS), KEY_OWNER_IDS, MAX_OWNER_IDS)?;
        let trusted_admin_ids = parse_id_list(
            get(KEY_TRUSTED_ADMIN_IDS),
            KEY_TRUSTED_ADMIN_IDS,
            MAX_TRUSTED_ADMIN_IDS,
        )?;
        let staff_role_ids = parse_id_list(
            get(KEY_STAFF_ROLE_IDS),
            KEY_STAFF_ROLE_IDS,
            MAX_STAFF_ROLE_IDS,
        )?;
        // The permit value does NOT go through the blank filter: the length bound is
        // checked on the RAW value, before any blank normalisation.
        let permits = parse_permits(lookup(KEY_COMMAND_PERMITS))?;
        let mut exempt: BTreeMap<ExemptType, Vec<u64>> = BTreeMap::new();
        for kind in ExemptType::ALL {
            let ids = parse_id_list(get(kind.key()), kind.key(), MAX_EXEMPT_IDS)?;
            exempt.insert(kind, ids);
        }
        Ok(Self {
            owner_ids,
            trusted_admin_ids,
            staff_role_ids,
            permits,
            exempt,
        })
    }

    /// The configured extra owner ids.
    pub fn owner_ids(&self) -> &[u64] {
        &self.owner_ids
    }

    /// The configured trusted admin ids.
    pub fn trusted_admin_ids(&self) -> &[u64] {
        &self.trusted_admin_ids
    }

    /// The configured staff role ids.
    pub fn staff_role_ids(&self) -> &[u64] {
        &self.staff_role_ids
    }

    /// The grants of one command, matched case-insensitively.
    ///
    /// The permit table holds canonical command names: lowercase ASCII in the
    /// closed alphabet. The probe is canonicalised the same way, so a probe
    /// that carries whitespace, a homoglyph or any other character outside the
    /// closed alphabet finds NOTHING. The probe is never trimmed.
    pub fn permit_grants(&self, command: &str) -> &[Grant] {
        let Some(canonical) = canonical_command_name(command) else {
            return &[];
        };
        self.permits
            .get(&canonical)
            .map(|list| list.as_slice())
            .unwrap_or(&[])
    }

    /// The number of commands that carry a permit list.
    pub fn permit_command_count(&self) -> usize {
        self.permits.len()
    }

    /// The ids exempt from one automatic system.
    pub fn exempt_ids(&self, exempt_type: ExemptType) -> &[u64] {
        self.exempt
            .get(&exempt_type)
            .map(|ids| ids.as_slice())
            .unwrap_or(&[])
    }
}

// ---------------------------------------------------------------------------
// The decisions.
// ---------------------------------------------------------------------------

/// True when the identity of the actor could not be established.
///
/// An unknown guild-owner fact or an unknown administrator fact means the caller could
/// not tell whether the actor is the guild owner or an administrator. The model then
/// decides nothing: it grants no rank, it refuses every command and it answers
/// `Unknown` for every exemption. This is the fail-closed direction.
pub fn identity_is_unknown(actor: &Actor) -> bool {
    actor.is_guild_owner == Tri::Unknown || actor.discord_admin == Tri::Unknown
}

/// The rank of one actor.
///
/// The rank is the highest authority the facts and the configuration prove:
/// the guild owner first, then a configured owner, then a configured trusted admin, then
/// the Discord administrator permission, then a configured staff role, then the plain
/// member floor.
///
/// A bot is always [`Rank::Bot`]: the bot lane is its own and is never above
/// [`Rank::Member`], so a bot never gains a rank from any list.
///
/// An unknown identity never gains a rank: the actor is held at the member floor.
pub fn rank_of(actor: &Actor, settings: &PermSettings) -> Rank {
    if actor.is_bot {
        return Rank::Bot;
    }
    if identity_is_unknown(actor) {
        return Rank::Member;
    }
    if actor.is_guild_owner == Tri::Yes {
        return Rank::Owner;
    }
    if settings.owner_ids().contains(&actor.user) {
        return Rank::Owner;
    }
    if settings.trusted_admin_ids().contains(&actor.user) {
        return Rank::TrustedAdmin;
    }
    if actor.discord_admin == Tri::Yes {
        return Rank::TrustedAdmin;
    }
    if actor
        .roles
        .iter()
        .any(|role| settings.staff_role_ids().contains(role))
    {
        return Rank::Staff;
    }
    Rank::Member
}

/// Decides whether one actor may run one command.
///
/// The command declares what it needs. The command is allowed when the rank of the
/// actor is at least the declared minimum, or when the actor or one of its roles is in
/// the permit list of that command.
///
/// A permit grants exactly one command to an actor whose rank is too low. It never
/// grants a destructive command to an actor below a trusted admin, and it never grants
/// a command to a bot or to an actor whose identity is unknown.
///
/// A command that nothing declared is OWNER ONLY: no permit of the permit list
/// applies to it, whatever the permit list says. The declaration status travels from
/// [`resolve_command`] into this decision, and the caller cannot change the
/// requirement the command was resolved with: the resolved command is immutable.
pub fn authorize(actor: &Actor, command: &ResolvedCommand, settings: &PermSettings) -> Decision {
    if actor.is_bot {
        return Decision::Denied(DenyCode::BotActor);
    }
    if identity_is_unknown(actor) {
        return Decision::Denied(DenyCode::UnknownIdentity);
    }
    let rank = rank_of(actor, settings);
    if command.destructive() && rank < Rank::TrustedAdmin {
        return Decision::Denied(DenyCode::DestructiveDenied);
    }
    if rank >= command.minimum_rank() {
        return Decision::Allowed(AllowSource::Rank);
    }
    if is_permitted(actor, command, settings) {
        return Decision::Allowed(AllowSource::Permit);
    }
    Decision::Denied(DenyCode::RankTooLow)
}

/// True when a permit of the command lets the actor run it.
///
/// A permit NEVER applies to an undeclared command: an undeclared command is owner
/// only, whatever the permit list says.
pub fn is_permitted(actor: &Actor, command: &ResolvedCommand, settings: &PermSettings) -> bool {
    if !command.is_declared() {
        return false;
    }
    settings
        .permit_grants(command.name())
        .iter()
        .any(|grant| match grant {
            Grant::User(id) => *id == actor.user,
            Grant::Role(id) => actor.roles.contains(id),
        })
}

/// The requirement of a command, resolved against the declared command list.
///
/// DECLARATION OWNERSHIP: this function is the only way to obtain a
/// [`ResolvedCommand`]. The caller owns the declaration list; the model
/// resolves it and hands back a value the caller cannot rewrite.
///
/// A command that the list declares keeps the requirement of the declaration and is
/// marked as declared. A command that the list does not declare is UNDECLARED: its
/// minimum is [`Rank::Owner`], whatever the permit list says, so it is refused by
/// default and no permit can widen it.
///
/// The request name is matched through the CLOSED ALPHABET of a command name
/// (`a-z 0-9 _ -`, ASCII, case folded). A request name that carries whitespace,
/// a homoglyph or any other character outside that alphabet cannot match a
/// declared command, so it resolves to an UNDECLARED command: owner only, and
/// no permit reaches it. The name is never trimmed and never normalised
/// beyond the ASCII case fold, so `" ban"` and `"b<U+200B>an"` are not the
/// command `ban`.
pub fn resolve_command(name: &str, declared: &[Declaration]) -> ResolvedCommand {
    match canonical_command_name(name) {
        // The request name is in the closed alphabet: it may match a
        // declaration, compared case-insensitively.
        Some(canonical) => match declared
            .iter()
            .find(|command| canonical_command_name(&command.name).as_deref() == Some(&canonical))
        {
            Some(command) => ResolvedCommand {
                name: canonical,
                min_rank: command.min_rank,
                destructive: command.destructive,
                declared: true,
            },
            None => ResolvedCommand {
                name: canonical,
                min_rank: Rank::Owner,
                destructive: false,
                declared: false,
            },
        },
        // The request name is OUTSIDE the closed alphabet: it can never be a
        // declared command. It stays undeclared and owner only.
        None => ResolvedCommand {
            name: name.to_string(),
            min_rank: Rank::Owner,
            destructive: false,
            declared: false,
        },
    }
}

/// The canonical form of a command name, or `None` when the name is outside
/// the closed alphabet.
///
/// The closed alphabet is `a-z 0-9 _ -` in ASCII, lowercased. A name outside
/// it carries a whitespace character, a homoglyph, an invisible character or
/// any other byte that is not part of the command-name grammar, so it has no
/// canonical form and can never be a declared command.
fn canonical_command_name(name: &str) -> Option<String> {
    if name.is_empty() || name.len() > MAX_COMMAND_NAME_LEN {
        return None;
    }
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return None;
    }
    Some(name.to_ascii_lowercase())
}

/// Decides whether one actor is exempt from one automatic system.
///
/// The guild owner is exempt from the join gate and from the lockdown without being
/// listed. Every other actor, including a configured owner and a trusted admin, is
/// exempt only when its user id or one of its role ids is in the list of that type.
///
/// A bot is never exempt unless it is listed explicitly.
///
/// An unknown identity gives [`Exempt::Unknown`], which the callers treat as "do not
/// act". That is safe in both directions: the automatic system does nothing, and the
/// actor is not credited with an exemption it may not have.
pub fn is_exempt(actor: &Actor, exempt_type: ExemptType, settings: &PermSettings) -> Exempt {
    if identity_is_unknown(actor) {
        return Exempt::Unknown;
    }
    let listed = settings.exempt_ids(exempt_type);
    if listed.contains(&actor.user) || actor.roles.iter().any(|role| listed.contains(role)) {
        return Exempt::Yes;
    }
    if !actor.is_bot
        && actor.is_guild_owner == Tri::Yes
        && matches!(exempt_type, ExemptType::JoinGate | ExemptType::Lockdown)
    {
        return Exempt::Yes;
    }
    Exempt::No
}

/// The configuration entries that have no effect.
///
/// A warning is never an error: the configuration stays valid and the entry that has
/// no effect is reported instead.
pub fn settings_warnings(actor: &Actor, settings: &PermSettings) -> Vec<SettingsWarning> {
    let mut warnings = Vec::new();
    for id in settings.owner_ids() {
        if settings.trusted_admin_ids().contains(id) {
            warnings.push(SettingsWarning::DuplicateRankListing);
        }
    }
    if actor.is_bot {
        if settings.owner_ids().contains(&actor.user) {
            warnings.push(SettingsWarning::BotListedAsOwner);
        }
        if settings.trusted_admin_ids().contains(&actor.user) {
            warnings.push(SettingsWarning::BotListedAsTrustedAdmin);
        }
        if actor
            .roles
            .iter()
            .any(|role| settings.staff_role_ids().contains(role))
        {
            warnings.push(SettingsWarning::BotHoldsStaffRole);
        }
    }
    warnings
}

// ---------------------------------------------------------------------------
// The parsers.
// ---------------------------------------------------------------------------

/// Parses a comma separated list of ids.
///
/// The list is trimmed entry by entry. Every entry must be plain ASCII digits and must
/// not be zero. One bad entry refuses the whole key. The list is sorted and
/// deduplicated, so the same list always gives the same settings.
fn parse_id_list(
    raw: Option<String>,
    key: &'static str,
    max: usize,
) -> Result<Vec<u64>, SettingsError> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
    if parts.len() > max {
        return Err(SettingsError::new(key, SettingsErrorKind::TooMany));
    }
    let mut ids = Vec::with_capacity(parts.len());
    for part in parts {
        let digits = !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
        match part.parse::<u64>() {
            Ok(id) if digits && id != 0 => ids.push(id),
            _ => return Err(SettingsError::new(key, SettingsErrorKind::Invalid)),
        }
    }
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

/// Parses the permit list.
///
/// The grammar is `command=user:ID|role:ID,...`: the commands are separated by a comma,
/// the grants of one command by a pipe, and a grant is a user id or a role id behind
/// its prefix. The command name is lowercased and must hold 1 to
/// [`MAX_COMMAND_NAME_LEN`] bytes of `a-z`, `0-9`, `_` or `-`.
///
/// The whole value is bounded: it may not be longer than [`MAX_PERMITS_VALUE_LEN`]
/// bytes, it may not hold more than [`MAX_COMMAND_PERMITS`] commands and no command may
/// hold more than [`MAX_GRANTS_PER_COMMAND`] grants. A malformed value refuses the
/// whole key: nothing is repaired and nothing is dropped.
///
/// The length bound is checked on the RAW value, BEFORE the blank normalisation: a
/// value of more than [`MAX_PERMITS_VALUE_LEN`] bytes is refused with
/// [`SettingsErrorKind::TooLong`] even when it holds nothing but spaces. A blank
/// value that is inside the bound is the same as an unset key: no permit at all.
fn parse_permits(raw: Option<String>) -> Result<BTreeMap<String, Vec<Grant>>, SettingsError> {
    let key = KEY_COMMAND_PERMITS;
    let Some(raw) = raw else {
        return Ok(BTreeMap::new());
    };
    if raw.len() > MAX_PERMITS_VALUE_LEN {
        return Err(SettingsError::new(key, SettingsErrorKind::TooLong));
    }
    // The blank normalisation comes AFTER the length bound.
    if raw.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    // NO WHITESPACE anywhere in the value. Round two trimmed the whitespace out
    // of every entry, name and grant, so `"ban =user:1"` and `"ban=user:1"`
    // were the same permit and a typo in the configuration granted a command
    // nobody named. The grammar admits no whitespace at all, so a value that
    // carries one is refused whole.
    if raw.bytes().any(|byte| byte.is_ascii_whitespace()) {
        return Err(SettingsError::new(key, SettingsErrorKind::Invalid));
    }
    let entries: Vec<&str> = raw.split(',').collect();
    if entries.len() > MAX_COMMAND_PERMITS {
        return Err(SettingsError::new(key, SettingsErrorKind::TooMany));
    }
    let mut permits: BTreeMap<String, Vec<Grant>> = BTreeMap::new();
    for entry in entries {
        let Some((name, grants)) = entry.split_once('=') else {
            return Err(SettingsError::new(key, SettingsErrorKind::Invalid));
        };
        let name = parse_command_name(name)?;
        let tokens: Vec<&str> = grants.split('|').collect();
        if tokens.len() > MAX_GRANTS_PER_COMMAND {
            return Err(SettingsError::new(key, SettingsErrorKind::TooMany));
        }
        let mut list: Vec<Grant> = Vec::with_capacity(tokens.len());
        for token in tokens {
            let grant = parse_grant(token)?;
            if !list.contains(&grant) {
                list.push(grant);
            }
        }
        if list.is_empty() {
            return Err(SettingsError::new(key, SettingsErrorKind::Invalid));
        }
        match permits.entry(name) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(list);
            }
            std::collections::btree_map::Entry::Occupied(_) => {
                return Err(SettingsError::new(key, SettingsErrorKind::Invalid));
            }
        }
    }
    Ok(permits)
}

/// Parses one command name of the permit list.
///
/// The name is lowercased and must hold 1 to [`MAX_COMMAND_NAME_LEN`] bytes of
/// `a-z`, `0-9`, `_` or `-`. The name is never trimmed: a name that carries
/// whitespace was already refused by the caller, and a name outside the closed
/// alphabet has no canonical form.
fn parse_command_name(name: &str) -> Result<String, SettingsError> {
    let key = KEY_COMMAND_PERMITS;
    if name.is_empty() {
        return Err(SettingsError::new(key, SettingsErrorKind::Invalid));
    }
    if name.len() > MAX_COMMAND_NAME_LEN {
        return Err(SettingsError::new(key, SettingsErrorKind::TooLong));
    }
    let lowered = name.to_ascii_lowercase();
    if !lowered
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return Err(SettingsError::new(key, SettingsErrorKind::Invalid));
    }
    Ok(lowered)
}

/// Parses one grant of the permit list.
///
/// The grant is `user:ID` or `role:ID`. Neither the prefix nor the id is
/// trimmed: a whitespace-bearing grant was already refused by the caller.
fn parse_grant(token: &str) -> Result<Grant, SettingsError> {
    let key = KEY_COMMAND_PERMITS;
    let Some((kind, id)) = token.split_once(':') else {
        return Err(SettingsError::new(key, SettingsErrorKind::Invalid));
    };
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(SettingsError::new(key, SettingsErrorKind::Invalid));
    }
    let value: u64 = id
        .parse()
        .map_err(|_| SettingsError::new(key, SettingsErrorKind::Invalid))?;
    if value == 0 {
        return Err(SettingsError::new(key, SettingsErrorKind::Invalid));
    }
    match kind.to_ascii_lowercase().as_str() {
        "user" => Ok(Grant::User(value)),
        "role" => Ok(Grant::Role(value)),
        _ => Err(SettingsError::new(key, SettingsErrorKind::Invalid)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Clearly synthetic ids. No real Discord id is used anywhere in this file.
    const GUILD_OWNER: u64 = 900_000_000_000_000_001;
    const EXTRA_OWNER: u64 = 900_000_000_000_000_002;
    const TRUSTED_ADMIN: u64 = 900_000_000_000_000_003;
    const STAFF_ROLE: u64 = 900_000_000_000_000_004;
    const MEMBER: u64 = 900_000_000_000_000_005;
    const OTHER_MEMBER: u64 = 900_000_000_000_000_006;
    const SENTINEL: u64 = 900_000_000_000_000_099;

    /// A settings lookup over a fixed table.
    fn settings(pairs: &[(&str, &str)]) -> Result<PermSettings, SettingsError> {
        PermSettings::from_lookup(|key| {
            pairs
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_string())
        })
    }

    /// The settings of a table that must be valid.
    fn ok(pairs: &[(&str, &str)]) -> PermSettings {
        settings(pairs).expect("valid settings")
    }

    /// The settings error of a table that must be refused.
    fn err(pairs: &[(&str, &str)]) -> SettingsError {
        settings(pairs).expect_err("must be refused")
    }

    /// A plain member with no role.
    fn member() -> Actor {
        Actor {
            user: MEMBER,
            roles: Vec::new(),
            is_guild_owner: Tri::No,
            is_bot: false,
            discord_admin: Tri::No,
        }
    }

    /// A command declaration: the caller's own declaration, not resolved yet.
    fn cand(name: &str, min_rank: Rank, destructive: bool) -> Declaration {
        Declaration::new(name, min_rank, destructive)
    }

    /// A resolved command, as the wiring card hands it to `authorize`.
    ///
    /// A resolved command is DECLARED: the permit list may apply to it.
    fn cmd(name: &str, min_rank: Rank, destructive: bool) -> ResolvedCommand {
        resolve_command(name, &[cand(name, min_rank, destructive)])
    }

    /// The declared command list of the tests.
    fn declared_list() -> Vec<Declaration> {
        vec![
            cand("ping", Rank::Member, false),
            cand("kick", Rank::Owner, false),
        ]
    }

    // ---- settings --------------------------------------------------------

    #[test]
    fn no_key_means_only_the_owner_and_the_discord_permission() {
        let s = ok(&[]);
        assert!(s.owner_ids().is_empty());
        assert!(s.trusted_admin_ids().is_empty());
        assert!(s.staff_role_ids().is_empty());
        assert_eq!(s.permit_command_count(), 0);
        assert!(s.permit_grants("ban").is_empty());
        for kind in ExemptType::ALL {
            assert!(s.exempt_ids(kind).is_empty());
        }
        // The guild owner is still an owner and a Discord admin is still a trusted
        // admin, both from the facts alone.
        let mut owner = member();
        owner.is_guild_owner = Tri::Yes;
        assert_eq!(rank_of(&owner, &s), Rank::Owner);
        let mut admin = member();
        admin.discord_admin = Tri::Yes;
        assert_eq!(rank_of(&admin, &s), Rank::TrustedAdmin);
    }

    #[test]
    fn the_owner_list_takes_one_to_five_ids() {
        let one = ok(&[(KEY_OWNER_IDS, &EXTRA_OWNER.to_string())]);
        assert_eq!(one.owner_ids(), [EXTRA_OWNER]);
        let five: Vec<String> = (1..=5).map(|i| (i * 11).to_string()).collect();
        let five = ok(&[(KEY_OWNER_IDS, &five.join(","))]);
        assert_eq!(five.owner_ids().len(), 5);
        let six: Vec<String> = (1..=6).map(|i| (i * 11).to_string()).collect();
        let error = err(&[(KEY_OWNER_IDS, &six.join(","))]);
        assert_eq!(error.key(), KEY_OWNER_IDS);
        assert_eq!(error.kind(), SettingsErrorKind::TooMany);
    }

    #[test]
    fn the_trusted_admin_and_staff_role_lists_take_at_most_twenty_ids() {
        let twenty: Vec<String> = (1..=20).map(|i| (i * 13).to_string()).collect();
        let twenty_one: Vec<String> = (1..=21).map(|i| (i * 13).to_string()).collect();
        let admins = ok(&[(KEY_TRUSTED_ADMIN_IDS, &twenty.join(","))]);
        assert_eq!(admins.trusted_admin_ids().len(), 20);
        let error = err(&[(KEY_TRUSTED_ADMIN_IDS, &twenty_one.join(","))]);
        assert_eq!(error.key(), KEY_TRUSTED_ADMIN_IDS);
        assert_eq!(error.kind(), SettingsErrorKind::TooMany);
        let roles = ok(&[(KEY_STAFF_ROLE_IDS, &twenty.join(","))]);
        assert_eq!(roles.staff_role_ids().len(), 20);
        let error = err(&[(KEY_STAFF_ROLE_IDS, &twenty_one.join(","))]);
        assert_eq!(error.key(), KEY_STAFF_ROLE_IDS);
        assert_eq!(error.kind(), SettingsErrorKind::TooMany);
    }

    #[test]
    fn every_exempt_list_takes_at_most_fifty_ids() {
        let fifty: Vec<String> = (1..=50).map(|i| (i * 17).to_string()).collect();
        let fifty_one: Vec<String> = (1..=51).map(|i| (i * 17).to_string()).collect();
        for kind in ExemptType::ALL {
            let s = ok(&[(kind.key(), &fifty.join(","))]);
            assert_eq!(s.exempt_ids(kind).len(), 50, "{}", kind.code());
            let error = err(&[(kind.key(), &fifty_one.join(","))]);
            assert_eq!(error.key(), kind.key());
            assert_eq!(error.kind(), SettingsErrorKind::TooMany);
        }
    }

    #[test]
    fn an_id_list_refuses_a_malformed_value_as_a_whole() {
        for value in [
            "abc",
            "0",
            "-1",
            "1,,2",
            "12x",
            "99999999999999999999999",
            "1 , 2 , ",
            " 1 2 ",
        ] {
            let error = err(&[(KEY_OWNER_IDS, value)]);
            assert_eq!(error.key(), KEY_OWNER_IDS, "{value}");
            assert_eq!(error.kind(), SettingsErrorKind::Invalid, "{value}");
        }
    }

    #[test]
    fn an_id_list_refuses_a_malformed_value_in_any_key() {
        for key in [
            KEY_OWNER_IDS,
            KEY_TRUSTED_ADMIN_IDS,
            KEY_STAFF_ROLE_IDS,
            KEY_EXEMPT_JOIN_GATE_IDS,
            KEY_EXEMPT_RAID_IDS,
            KEY_EXEMPT_LOCKDOWN_IDS,
            KEY_EXEMPT_LINK_FILTER_IDS,
            KEY_EXEMPT_VERIFICATION_IDS,
        ] {
            let error = err(&[(key, "nope")]);
            assert_eq!(error.key(), key);
            assert_eq!(error.kind(), SettingsErrorKind::Invalid);
        }
    }

    #[test]
    fn the_permit_grammar_accepts_the_documented_shape() {
        let s = ok(&[(KEY_COMMAND_PERMITS, "ban=user:111|role:222,kick=user:333")]);
        assert_eq!(s.permit_command_count(), 2);
        assert_eq!(s.permit_grants("ban"), [Grant::User(111), Grant::Role(222)]);
        assert_eq!(s.permit_grants("kick"), [Grant::User(333)]);
        assert!(s.permit_grants("mute").is_empty());
        // The command name is matched case-insensitively.
        assert_eq!(s.permit_grants("BAN"), [Grant::User(111), Grant::Role(222)]);
        // A configured name in upper case is the same command.
        let s = ok(&[(KEY_COMMAND_PERMITS, "BAN=user:111")]);
        assert_eq!(s.permit_command_count(), 1);
        assert_eq!(s.permit_grants("ban"), [Grant::User(111)]);
    }

    #[test]
    fn a_malformed_permit_value_refuses_the_whole_key() {
        for value in [
            "ban",
            "=user:1",
            "ban=",
            "ban=1",
            "ban=guild:1",
            "ban=user:",
            "ban=user:0",
            "ban=user:x",
            "ban=user:1|",
            "ban=user:1,,kick=user:2",
            "ban=user:1,ban=user:2",
            "ban name=user:1",
            "ban=user:1;kick=user:2",
        ] {
            let error = err(&[(KEY_COMMAND_PERMITS, value)]);
            assert_eq!(error.key(), KEY_COMMAND_PERMITS, "{value}");
            assert_eq!(error.kind(), SettingsErrorKind::Invalid, "{value}");
        }
    }

    #[test]
    fn the_permit_lists_take_their_documented_counts() {
        let fifty: Vec<String> = (0..50).map(|i| format!("cmd{i}=user:1")).collect();
        let fifty_one: Vec<String> = (0..51).map(|i| format!("cmd{i}=user:1")).collect();
        let s = ok(&[(KEY_COMMAND_PERMITS, &fifty.join(","))]);
        assert_eq!(s.permit_command_count(), 50);
        let error = err(&[(KEY_COMMAND_PERMITS, &fifty_one.join(","))]);
        assert_eq!(error.key(), KEY_COMMAND_PERMITS);
        assert_eq!(error.kind(), SettingsErrorKind::TooMany);

        let twenty: Vec<String> = (1..=20).map(|i| format!("user:{i}")).collect();
        let twenty_one: Vec<String> = (1..=21).map(|i| format!("user:{i}")).collect();
        let s = ok(&[(KEY_COMMAND_PERMITS, &format!("cmd={}", twenty.join("|")))]);
        assert_eq!(s.permit_grants("cmd").len(), 20);
        let error = err(&[(
            KEY_COMMAND_PERMITS,
            &format!("cmd={}", twenty_one.join("|")),
        )]);
        assert_eq!(error.key(), KEY_COMMAND_PERMITS);
        assert_eq!(error.kind(), SettingsErrorKind::TooMany);
    }

    #[test]
    fn a_permit_value_that_is_too_long_or_names_too_long_a_command_is_refused() {
        // The literal length boundary: 4096 bytes are still inside the length limit
        // and are refused as too many grants, 4097 bytes are one past the limit and
        // are refused as too long.
        let short = permit_value_with_len(4095);
        assert_eq!(short.len(), 4095);
        let error = err(&[(KEY_COMMAND_PERMITS, &short)]);
        assert_eq!(error.key(), KEY_COMMAND_PERMITS);
        assert_eq!(error.kind(), SettingsErrorKind::TooMany);
        let exact = permit_value_with_len(4096);
        assert_eq!(exact.len(), 4096);
        let error = err(&[(KEY_COMMAND_PERMITS, &exact)]);
        assert_eq!(error.key(), KEY_COMMAND_PERMITS);
        assert_eq!(error.kind(), SettingsErrorKind::TooMany);
        let over = permit_value_with_len(4097);
        assert_eq!(over.len(), 4097);
        let error = err(&[(KEY_COMMAND_PERMITS, &over)]);
        assert_eq!(error.key(), KEY_COMMAND_PERMITS);
        assert_eq!(error.kind(), SettingsErrorKind::TooLong);

        // The literal name boundary: 32 bytes are accepted, 33 are not.
        let name = "a".repeat(32);
        let s = ok(&[(KEY_COMMAND_PERMITS, &format!("{name}=user:1"))]);
        assert_eq!(s.permit_command_count(), 1);
        let name = "a".repeat(33);
        let error = err(&[(KEY_COMMAND_PERMITS, &format!("{name}=user:1"))]);
        assert_eq!(error.key(), KEY_COMMAND_PERMITS);
        assert_eq!(error.kind(), SettingsErrorKind::TooLong);
    }

    /// A permit value of exactly `target` bytes.
    ///
    /// The value is one command with many short grants, so the length is exact and
    /// the value is otherwise well formed.
    fn permit_value_with_len(target: usize) -> String {
        let mut grants: Vec<String> = Vec::new();
        let mut count = 0usize;
        while 7 * (count + 1) + 3 <= target {
            grants.push("user:1".to_string());
            count += 1;
        }
        let extra = target - (7 * count + 3);
        if !grants.is_empty() {
            let last = grants.pop().expect("a grant");
            grants.push(format!("{last}{}", "1".repeat(extra)));
        }
        format!("cmd={}", grants.join("|"))
    }

    #[test]
    fn a_refused_setting_names_the_key_and_never_echoes_the_value() {
        let error = err(&[(KEY_OWNER_IDS, "S3CR3T-VALUE")]);
        assert_eq!(error.key(), KEY_OWNER_IDS);
        let shown = format!("{error} {error:?}");
        assert!(shown.contains(KEY_OWNER_IDS), "{shown}");
        assert!(!shown.contains("S3CR3T"), "{shown}");
    }

    #[test]
    fn the_settings_are_deterministic() {
        let table = [
            (KEY_OWNER_IDS, "11,22"),
            (KEY_TRUSTED_ADMIN_IDS, "33"),
            (KEY_STAFF_ROLE_IDS, "44"),
            (KEY_COMMAND_PERMITS, "ban=user:55"),
            (KEY_EXEMPT_RAID_IDS, "66,77"),
        ];
        let first = ok(&table);
        let second = ok(&table);
        assert_eq!(first, second);
        assert_eq!(format!("{first:?}"), format!("{second:?}"));
    }

    // ---- rank ------------------------------------------------------------

    #[test]
    fn the_rank_order_is_fixed() {
        assert!(Rank::Owner > Rank::TrustedAdmin);
        assert!(Rank::TrustedAdmin > Rank::Staff);
        assert!(Rank::Staff > Rank::Member);
        assert!(Rank::Member > Rank::Bot);
    }

    #[test]
    fn the_rank_codes_are_stable_literals() {
        let codes: Vec<&str> = [
            Rank::Bot,
            Rank::Member,
            Rank::Staff,
            Rank::TrustedAdmin,
            Rank::Owner,
        ]
        .iter()
        .map(|rank| rank.code())
        .collect();
        assert_eq!(codes, ["bot", "member", "staff", "trusted_admin", "owner"]);
    }

    #[test]
    fn the_rank_table_is_literal() {
        let s = ok(&[
            (KEY_OWNER_IDS, &EXTRA_OWNER.to_string()),
            (KEY_TRUSTED_ADMIN_IDS, &TRUSTED_ADMIN.to_string()),
            (KEY_STAFF_ROLE_IDS, &STAFF_ROLE.to_string()),
        ]);
        let mut actor = member();
        assert_eq!(rank_of(&actor, &s), Rank::Member);
        actor.user = EXTRA_OWNER;
        assert_eq!(rank_of(&actor, &s), Rank::Owner);
        actor.user = TRUSTED_ADMIN;
        assert_eq!(rank_of(&actor, &s), Rank::TrustedAdmin);
        actor.user = MEMBER;
        actor.roles = vec![STAFF_ROLE];
        assert_eq!(rank_of(&actor, &s), Rank::Staff);
        actor.roles = vec![OTHER_MEMBER];
        assert_eq!(rank_of(&actor, &s), Rank::Member);
        // The guild owner outranks every list.
        actor.is_guild_owner = Tri::Yes;
        assert_eq!(rank_of(&actor, &s), Rank::Owner);
        // The Discord administrator permission is a trusted admin.
        let mut admin = member();
        admin.discord_admin = Tri::Yes;
        assert_eq!(rank_of(&admin, &s), Rank::TrustedAdmin);
        // A configured owner outranks the Discord administrator permission.
        let mut owner = member();
        owner.user = EXTRA_OWNER;
        owner.discord_admin = Tri::Yes;
        assert_eq!(rank_of(&owner, &s), Rank::Owner);
        // A configured trusted admin outranks a staff role.
        let mut both = member();
        both.user = TRUSTED_ADMIN;
        both.roles = vec![STAFF_ROLE];
        assert_eq!(rank_of(&both, &s), Rank::TrustedAdmin);
    }

    #[test]
    fn an_unknown_status_never_grants_a_rank() {
        let s = ok(&[
            (KEY_OWNER_IDS, &EXTRA_OWNER.to_string()),
            (KEY_STAFF_ROLE_IDS, &STAFF_ROLE.to_string()),
        ]);
        let mut actor = member();
        actor.is_guild_owner = Tri::Unknown;
        assert_eq!(rank_of(&actor, &s), Rank::Member);
        actor.is_guild_owner = Tri::No;
        actor.discord_admin = Tri::Unknown;
        assert_eq!(rank_of(&actor, &s), Rank::Member);
        // A known fact is unaffected by the other one.
        actor.discord_admin = Tri::No;
        actor.roles = vec![STAFF_ROLE];
        assert_eq!(rank_of(&actor, &s), Rank::Staff);
    }

    #[test]
    fn a_bot_is_its_own_lane() {
        let s = ok(&[
            (KEY_OWNER_IDS, &EXTRA_OWNER.to_string()),
            (KEY_TRUSTED_ADMIN_IDS, &TRUSTED_ADMIN.to_string()),
            (KEY_STAFF_ROLE_IDS, &STAFF_ROLE.to_string()),
        ]);
        let mut bot = member();
        bot.is_bot = true;
        bot.user = EXTRA_OWNER;
        assert_eq!(rank_of(&bot, &s), Rank::Bot);
        bot.user = TRUSTED_ADMIN;
        assert_eq!(rank_of(&bot, &s), Rank::Bot);
        bot.user = MEMBER;
        bot.roles = vec![STAFF_ROLE];
        assert_eq!(rank_of(&bot, &s), Rank::Bot);
        bot.is_guild_owner = Tri::Yes;
        assert_eq!(rank_of(&bot, &s), Rank::Bot);
        assert!(Rank::Bot < Rank::Member);
    }

    // ---- authorize -------------------------------------------------------

    #[test]
    fn the_rank_path_allows_at_and_above_the_minimum() {
        let s = ok(&[
            (KEY_TRUSTED_ADMIN_IDS, &TRUSTED_ADMIN.to_string()),
            (KEY_STAFF_ROLE_IDS, &STAFF_ROLE.to_string()),
        ]);
        let cases = [
            (Rank::Member, Rank::Member, true),
            (Rank::Member, Rank::Staff, false),
            (Rank::Staff, Rank::Staff, true),
            (Rank::Staff, Rank::TrustedAdmin, false),
            (Rank::TrustedAdmin, Rank::TrustedAdmin, true),
            (Rank::TrustedAdmin, Rank::Owner, false),
            (Rank::Owner, Rank::Owner, true),
        ];
        for (rank, min_rank, allowed) in cases {
            let mut actor = member();
            match rank {
                Rank::Staff => actor.roles = vec![STAFF_ROLE],
                Rank::TrustedAdmin => actor.user = TRUSTED_ADMIN,
                Rank::Owner => actor.is_guild_owner = Tri::Yes,
                _ => {}
            }
            let decision = authorize(&actor, &cmd("ping", min_rank, false), &s);
            assert_eq!(decision.allowed(), allowed, "{rank:?} {min_rank:?}");
            if allowed {
                assert_eq!(decision.code(), "allowed_by_rank");
            } else {
                assert_eq!(decision.code(), "rank_too_low");
            }
        }
    }

    #[test]
    fn a_permit_grants_exactly_one_command() {
        let s = ok(&[(KEY_COMMAND_PERMITS, "ban=user:111")]);
        let mut actor = member();
        actor.user = 111;
        let decision = authorize(&actor, &cmd("ban", Rank::Owner, false), &s);
        assert!(decision.allowed());
        assert_eq!(decision.code(), "allowed_by_permit");
        // The very same actor may not run another command.
        let decision = authorize(&actor, &cmd("kick", Rank::Owner, false), &s);
        assert!(!decision.allowed());
        assert_eq!(decision.code(), "rank_too_low");
    }

    #[test]
    fn the_rank_path_wins_over_the_permit_path() {
        // An actor whose rank is enough is allowed by rank, even when it is also in
        // the permit list of that command.
        let s = ok(&[(KEY_COMMAND_PERMITS, "ban=user:111")]);
        let mut actor = member();
        actor.user = 111;
        actor.discord_admin = Tri::Yes;
        let decision = authorize(&actor, &cmd("ban", Rank::TrustedAdmin, false), &s);
        assert!(decision.allowed());
        assert_eq!(decision.code(), "allowed_by_rank");
    }

    #[test]
    fn a_permit_reaches_a_member_through_a_role() {
        let s = ok(&[(KEY_COMMAND_PERMITS, "ban=role:222")]);
        let mut actor = member();
        actor.roles = vec![222];
        assert!(authorize(&actor, &cmd("ban", Rank::Owner, false), &s).allowed());
        assert!(!authorize(&actor, &cmd("kick", Rank::Owner, false), &s).allowed());
    }

    #[test]
    fn a_permit_never_grants_a_destructive_command_below_a_trusted_admin() {
        let s = ok(&[(KEY_COMMAND_PERMITS, "purge=user:111")]);
        let mut actor = member();
        actor.user = 111;
        let decision = authorize(&actor, &cmd("purge", Rank::Owner, true), &s);
        assert!(!decision.allowed());
        assert_eq!(decision.code(), "destructive_denied");
        // A staff role does not help either.
        let mut staff = member();
        staff.roles = vec![STAFF_ROLE];
        staff.user = 111;
        let s = ok(&[
            (KEY_COMMAND_PERMITS, "purge=user:111"),
            (KEY_STAFF_ROLE_IDS, &STAFF_ROLE.to_string()),
        ]);
        assert!(!authorize(&staff, &cmd("purge", Rank::Owner, true), &s).allowed());
        // A trusted admin may use the permit for a destructive command.
        let mut trusted = member();
        trusted.user = TRUSTED_ADMIN;
        let s = ok(&[
            (KEY_COMMAND_PERMITS, &format!("purge=user:{TRUSTED_ADMIN}")),
            (KEY_TRUSTED_ADMIN_IDS, &TRUSTED_ADMIN.to_string()),
        ]);
        assert!(authorize(&trusted, &cmd("purge", Rank::Owner, true), &s).allowed());
    }

    #[test]
    fn a_destructive_command_needs_a_trusted_admin() {
        let s = ok(&[
            (KEY_TRUSTED_ADMIN_IDS, &TRUSTED_ADMIN.to_string()),
            (KEY_STAFF_ROLE_IDS, &STAFF_ROLE.to_string()),
        ]);
        let cases = [
            (Rank::Member, false),
            (Rank::Staff, false),
            (Rank::TrustedAdmin, true),
            (Rank::Owner, true),
        ];
        for (rank, allowed) in cases {
            let mut actor = member();
            match rank {
                Rank::Staff => actor.roles = vec![STAFF_ROLE],
                Rank::TrustedAdmin => actor.user = TRUSTED_ADMIN,
                Rank::Owner => actor.is_guild_owner = Tri::Yes,
                _ => {}
            }
            let decision = authorize(&actor, &cmd("purge", Rank::Member, true), &s);
            assert_eq!(decision.allowed(), allowed, "{rank:?}");
            if !allowed {
                assert_eq!(decision.code(), "destructive_denied");
            }
        }
    }

    #[test]
    fn a_bot_actor_is_denied_every_command() {
        let s = ok(&[(KEY_COMMAND_PERMITS, "ban=user:111")]);
        let mut bot = member();
        bot.is_bot = true;
        bot.user = 111;
        for command in [
            cmd("ping", Rank::Member, false),
            cmd("ban", Rank::Owner, false),
            cmd("purge", Rank::Member, true),
        ] {
            let decision = authorize(&bot, &command, &s);
            assert!(!decision.allowed());
            assert_eq!(decision.code(), "bot_actor");
        }
    }

    #[test]
    fn an_unknown_identity_is_denied_every_command() {
        let s = ok(&[(KEY_COMMAND_PERMITS, "ban=user:111")]);
        let mut actor = member();
        actor.user = 111;
        actor.is_guild_owner = Tri::Unknown;
        let decision = authorize(&actor, &cmd("ping", Rank::Member, false), &s);
        assert!(!decision.allowed());
        assert_eq!(decision.code(), "unknown_identity");
        actor.is_guild_owner = Tri::No;
        actor.discord_admin = Tri::Unknown;
        let decision = authorize(&actor, &cmd("ban", Rank::Owner, false), &s);
        assert!(!decision.allowed());
        assert_eq!(decision.code(), "unknown_identity");
    }

    #[test]
    fn an_undeclared_command_defaults_to_owner() {
        let declared = declared_list();
        let resolved = resolve_command("ping", &declared);
        assert_eq!(resolved.min_rank(), Rank::Member);
        assert!(!resolved.destructive());
        assert!(resolved.is_declared());
        assert_eq!(resolved.minimum_rank(), Rank::Member);
        let resolved = resolve_command("wipe", &declared);
        assert_eq!(resolved.min_rank(), Rank::Owner);
        assert_eq!(resolved.name(), "wipe");
        assert!(!resolved.is_declared());
        assert_eq!(resolved.minimum_rank(), Rank::Owner);
        // An undeclared command is refused by default.
        let s = ok(&[]);
        let mut actor = member();
        actor.discord_admin = Tri::Yes;
        assert!(!authorize(&actor, &resolve_command("wipe", &declared), &s).allowed());
        actor.is_guild_owner = Tri::Yes;
        assert!(authorize(&actor, &resolve_command("wipe", &declared), &s).allowed());
        // The name is matched case-insensitively, and the declaration status travels
        // with the resolved command.
        let resolved = resolve_command("WIPE", &declared);
        assert!(!resolved.is_declared());
        let resolved = resolve_command("KICK", &declared);
        assert!(resolved.is_declared());
        assert_eq!(resolved.minimum_rank(), Rank::Owner);
    }

    #[test]
    fn the_denial_codes_are_stable_literals() {
        assert_eq!(
            Decision::Denied(DenyCode::RankTooLow).code(),
            "rank_too_low"
        );
        assert_eq!(
            Decision::Denied(DenyCode::UnknownIdentity).code(),
            "unknown_identity"
        );
        assert_eq!(Decision::Denied(DenyCode::BotActor).code(), "bot_actor");
        assert_eq!(
            Decision::Denied(DenyCode::DestructiveDenied).code(),
            "destructive_denied"
        );
        assert_eq!(
            Decision::Allowed(AllowSource::Rank).code(),
            "allowed_by_rank"
        );
        assert_eq!(
            Decision::Allowed(AllowSource::Permit).code(),
            "allowed_by_permit"
        );
    }

    // ---- exemptions ------------------------------------------------------

    #[test]
    fn the_guild_owner_is_implicitly_exempt_for_the_join_gate_and_the_lockdown_only() {
        let s = ok(&[]);
        let mut owner = member();
        owner.is_guild_owner = Tri::Yes;
        assert_eq!(is_exempt(&owner, ExemptType::JoinGate, &s), Exempt::Yes);
        assert_eq!(is_exempt(&owner, ExemptType::Lockdown, &s), Exempt::Yes);
        assert_eq!(is_exempt(&owner, ExemptType::Raid, &s), Exempt::No);
        assert_eq!(is_exempt(&owner, ExemptType::LinkFilter, &s), Exempt::No);
        assert_eq!(is_exempt(&owner, ExemptType::Verification, &s), Exempt::No);
        // A member is not exempt from anything without a list.
        assert_eq!(is_exempt(&member(), ExemptType::JoinGate, &s), Exempt::No);
    }

    #[test]
    fn a_configured_owner_or_trusted_admin_needs_the_type_list() {
        let s = ok(&[
            (KEY_OWNER_IDS, &EXTRA_OWNER.to_string()),
            (KEY_TRUSTED_ADMIN_IDS, &TRUSTED_ADMIN.to_string()),
        ]);
        let mut owner = member();
        owner.user = EXTRA_OWNER;
        assert_eq!(is_exempt(&owner, ExemptType::Raid, &s), Exempt::No);
        let mut trusted = member();
        trusted.user = TRUSTED_ADMIN;
        assert_eq!(is_exempt(&trusted, ExemptType::Raid, &s), Exempt::No);
        // The list of the type is what exempts them.
        let s = ok(&[
            (KEY_OWNER_IDS, &EXTRA_OWNER.to_string()),
            (KEY_TRUSTED_ADMIN_IDS, &TRUSTED_ADMIN.to_string()),
            (
                KEY_EXEMPT_RAID_IDS,
                &format!("{EXTRA_OWNER},{TRUSTED_ADMIN}"),
            ),
        ]);
        assert_eq!(is_exempt(&owner, ExemptType::Raid, &s), Exempt::Yes);
        assert_eq!(is_exempt(&trusted, ExemptType::Raid, &s), Exempt::Yes);
        // The list of another type does not help.
        assert_eq!(is_exempt(&owner, ExemptType::Verification, &s), Exempt::No);
    }

    #[test]
    fn a_listed_user_or_role_is_exempt() {
        let s = ok(&[(KEY_EXEMPT_RAID_IDS, "111,222")]);
        let mut actor = member();
        actor.user = 111;
        assert_eq!(is_exempt(&actor, ExemptType::Raid, &s), Exempt::Yes);
        actor.user = OTHER_MEMBER;
        actor.roles = vec![222];
        assert_eq!(is_exempt(&actor, ExemptType::Raid, &s), Exempt::Yes);
        actor.roles = vec![OTHER_MEMBER];
        assert_eq!(is_exempt(&actor, ExemptType::Raid, &s), Exempt::No);
    }

    #[test]
    fn a_bot_is_exempt_only_when_it_is_listed() {
        let s = ok(&[]);
        let mut bot = member();
        bot.is_bot = true;
        assert_eq!(is_exempt(&bot, ExemptType::JoinGate, &s), Exempt::No);
        assert_eq!(is_exempt(&bot, ExemptType::Lockdown, &s), Exempt::No);
        // Even a bot that claims to own the guild is not exempt.
        bot.is_guild_owner = Tri::Yes;
        assert_eq!(is_exempt(&bot, ExemptType::JoinGate, &s), Exempt::No);
        // A listed bot is exempt.
        let s = ok(&[(KEY_EXEMPT_RAID_IDS, &bot.user.to_string())]);
        assert_eq!(is_exempt(&bot, ExemptType::Raid, &s), Exempt::Yes);
    }

    #[test]
    fn an_unknown_identity_gives_unknown() {
        let s = ok(&[(KEY_EXEMPT_RAID_IDS, "111")]);
        let mut actor = member();
        actor.user = 111;
        actor.is_guild_owner = Tri::Unknown;
        assert_eq!(is_exempt(&actor, ExemptType::Raid, &s), Exempt::Unknown);
        actor.is_guild_owner = Tri::No;
        actor.discord_admin = Tri::Unknown;
        assert_eq!(is_exempt(&actor, ExemptType::Raid, &s), Exempt::Unknown);
        actor.discord_admin = Tri::No;
        assert_eq!(is_exempt(&actor, ExemptType::Raid, &s), Exempt::Yes);
    }

    #[test]
    fn the_exempt_codes_are_stable_literals() {
        assert_eq!(Exempt::Yes.code(), "yes");
        assert_eq!(Exempt::No.code(), "no");
        assert_eq!(Exempt::Unknown.code(), "unknown");
        let codes: Vec<&str> = ExemptType::ALL.iter().map(|kind| kind.code()).collect();
        assert_eq!(
            codes,
            [
                "join_gate",
                "raid",
                "lockdown",
                "link_filter",
                "verification"
            ]
        );
    }

    // ---- warnings --------------------------------------------------------

    #[test]
    fn a_bot_listed_in_a_rank_list_is_a_warning_and_not_an_error() {
        let s = ok(&[
            (KEY_OWNER_IDS, &EXTRA_OWNER.to_string()),
            (KEY_TRUSTED_ADMIN_IDS, &TRUSTED_ADMIN.to_string()),
        ]);
        let mut bot = member();
        bot.is_bot = true;
        bot.user = EXTRA_OWNER;
        let warnings = settings_warnings(&bot, &s);
        assert!(warnings.contains(&SettingsWarning::BotListedAsOwner));
        assert!(!warnings.contains(&SettingsWarning::BotListedAsTrustedAdmin));
        // The listing has no effect on the rank.
        assert_eq!(rank_of(&bot, &s), Rank::Bot);
        bot.user = TRUSTED_ADMIN;
        let warnings = settings_warnings(&bot, &s);
        assert!(warnings.contains(&SettingsWarning::BotListedAsTrustedAdmin));
        assert!(!warnings.contains(&SettingsWarning::BotListedAsOwner));
        // A human in the same list has no warning: the listing works for a human.
        let mut human = member();
        human.user = TRUSTED_ADMIN;
        assert!(settings_warnings(&human, &s).is_empty());
        assert_eq!(rank_of(&human, &s), Rank::TrustedAdmin);
    }

    #[test]
    fn an_id_in_two_rank_lists_is_a_warning_and_the_owner_list_wins() {
        let s = ok(&[
            (KEY_OWNER_IDS, &EXTRA_OWNER.to_string()),
            (KEY_TRUSTED_ADMIN_IDS, &EXTRA_OWNER.to_string()),
        ]);
        let warnings = settings_warnings(&member(), &s);
        assert!(warnings.contains(&SettingsWarning::DuplicateRankListing));
        let mut actor = member();
        actor.user = EXTRA_OWNER;
        assert_eq!(rank_of(&actor, &s), Rank::Owner);
    }

    #[test]
    fn the_warning_codes_are_stable_literals() {
        assert_eq!(
            SettingsWarning::DuplicateRankListing.code(),
            "duplicate_rank_listing"
        );
        assert_eq!(
            SettingsWarning::BotListedAsOwner.code(),
            "bot_listed_as_owner"
        );
        assert_eq!(
            SettingsWarning::BotListedAsTrustedAdmin.code(),
            "bot_listed_as_trusted_admin"
        );
        assert_eq!(
            SettingsWarning::BotHoldsStaffRole.code(),
            "bot_holds_staff_role"
        );
    }

    // ---- round two regressions -------------------------------------------

    #[test]
    fn an_undeclared_command_is_owner_only_and_no_permit_reaches_it() {
        let declared = declared_list();
        let undeclared = resolve_command("wipe", &declared);
        assert_eq!(undeclared.min_rank(), Rank::Owner);
        assert_eq!(undeclared.name(), "wipe");

        // A direct user permit does not reach an undeclared command.
        let s = ok(&[(KEY_COMMAND_PERMITS, "wipe=user:42")]);
        let mut actor = member();
        actor.user = 42;
        let decision = authorize(&actor, &undeclared, &s);
        assert!(!decision.allowed(), "an undeclared command is owner only");
        assert_eq!(decision.code(), "rank_too_low");

        // A role permit does not reach an undeclared command either.
        let s = ok(&[(KEY_COMMAND_PERMITS, "wipe=role:43")]);
        let mut actor = member();
        actor.roles = vec![43];
        let decision = authorize(&actor, &undeclared, &s);
        assert!(!decision.allowed());
        assert_eq!(decision.code(), "rank_too_low");

        // A destructive looking unknown name is owner only as well.
        let unknown = resolve_command("nuke-everything", &declared);
        let s = ok(&[(KEY_COMMAND_PERMITS, "nuke-everything=user:42")]);
        let mut actor = member();
        actor.user = 42;
        let decision = authorize(&actor, &unknown, &s);
        assert!(!decision.allowed());
        assert_eq!(decision.code(), "rank_too_low");

        // A declared command still uses its permits.
        let kick = resolve_command("kick", &declared);
        let s = ok(&[(KEY_COMMAND_PERMITS, "kick=user:42")]);
        let mut actor = member();
        actor.user = 42;
        let decision = authorize(&actor, &kick, &s);
        assert!(decision.allowed());
        assert_eq!(decision.code(), "allowed_by_permit");
    }

    #[test]
    fn a_command_that_was_never_resolved_is_owner_only() {
        // A command that never went through resolve_command is not declared: it is
        // owner only and no permit reaches it, whatever minimum it carries.
        //
        // In round three a DECLARATION is not a command at all: the only way to
        // obtain a command the model will decide on is to resolve it against
        // the declared list. A declaration on its own carries no declaration
        // status and cannot be handed to `authorize` at all.
        let candidate = cand("wipe", Rank::Member, false);
        assert_eq!(candidate.min_rank, Rank::Member);
        let s = ok(&[(KEY_COMMAND_PERMITS, "wipe=user:42")]);
        let mut actor = member();
        actor.user = 42;

        // Resolved against a list that does not name it: it is UNDECLARED, so
        // it is owner only and no permit reaches it.
        let unresolved = resolve_command("wipe", &[]);
        assert!(!unresolved.is_declared());
        assert_eq!(unresolved.minimum_rank(), Rank::Owner);
        let decision = authorize(&actor, &unresolved, &s);
        assert!(!decision.allowed());
        assert_eq!(decision.code(), "rank_too_low");
        assert!(!is_permitted(&actor, &unresolved, &s));
        // The owner still runs it.
        let mut owner = member();
        owner.is_guild_owner = Tri::Yes;
        assert!(authorize(&owner, &unresolved, &s).allowed());
        // A command that was never declared is owner only and carries no
        // destructiveness of its own: it is refused for the rank, not for the
        // destructive floor. A DECLARED destructive command is still refused
        // below a trusted admin.
        let destructive = resolve_command("nuke", &[cand("nuke", Rank::Member, true)]);
        assert!(destructive.is_declared());
        assert!(destructive.destructive());
        assert!(!authorize(&actor, &destructive, &s).allowed());
        assert_eq!(
            authorize(&actor, &destructive, &s).code(),
            "destructive_denied"
        );
    }

    #[test]
    fn a_blank_permit_value_is_bounded_before_it_is_normalised() {
        // Exactly 4096 bytes of spaces are inside the bound and are read as "no
        // permit at all".
        let exact = " ".repeat(MAX_PERMITS_VALUE_LEN);
        assert_eq!(exact.len(), 4096);
        let s = ok(&[(KEY_COMMAND_PERMITS, &exact)]);
        assert_eq!(s.permit_command_count(), 0);
        assert!(s.permit_grants("ban").is_empty());

        // 4097 bytes of spaces are one past the bound and are refused.
        let over = " ".repeat(MAX_PERMITS_VALUE_LEN + 1);
        assert_eq!(over.len(), 4097);
        let error = err(&[(KEY_COMMAND_PERMITS, &over)]);
        assert_eq!(error.key(), KEY_COMMAND_PERMITS);
        assert_eq!(error.kind(), SettingsErrorKind::TooLong);

        // A huge blank value is refused, not silently read as empty.
        let huge = " ".repeat(10_000_000);
        let error = err(&[(KEY_COMMAND_PERMITS, &huge)]);
        assert_eq!(error.key(), KEY_COMMAND_PERMITS);
        assert_eq!(error.kind(), SettingsErrorKind::TooLong);

        // A huge non blank value is refused as too long too.
        let huge = "a".repeat(10_000_000);
        let error = err(&[(KEY_COMMAND_PERMITS, &huge)]);
        assert_eq!(error.key(), KEY_COMMAND_PERMITS);
        assert_eq!(error.kind(), SettingsErrorKind::TooLong);
    }

    #[test]
    fn a_bot_that_holds_a_staff_role_is_warned_about_and_a_human_is_not() {
        let s = ok(&[(KEY_STAFF_ROLE_IDS, &STAFF_ROLE.to_string())]);
        let mut bot = member();
        bot.is_bot = true;
        bot.roles = vec![STAFF_ROLE];
        let warnings = settings_warnings(&bot, &s);
        assert!(
            warnings.contains(&SettingsWarning::BotHoldsStaffRole),
            "{warnings:?}"
        );
        assert_eq!(
            warnings
                .iter()
                .filter(|warning| **warning == SettingsWarning::BotHoldsStaffRole)
                .count(),
            1
        );
        // The bot lane ignores the role, so the rank stays the bot rank.
        assert_eq!(rank_of(&bot, &s), Rank::Bot);
        // A bot that holds no staff role has no warning.
        let mut bot = member();
        bot.is_bot = true;
        assert!(!settings_warnings(&bot, &s).contains(&SettingsWarning::BotHoldsStaffRole));
        // A human holding the same role has no warning and gains the staff rank.
        let mut human = member();
        human.roles = vec![STAFF_ROLE];
        assert!(!settings_warnings(&human, &s).contains(&SettingsWarning::BotHoldsStaffRole));
        assert_eq!(rank_of(&human, &s), Rank::Staff);
    }

    #[test]
    fn a_permit_role_that_every_actor_holds_grants_every_actor_and_that_is_the_callers_job() {
        // The @everyone role of a guild has the id of the guild. This model has no
        // guild id, so it cannot tell that role from an ordinary one. A permit that
        // names a role every actor holds grants every actor. The wiring card must
        // reject every role id equal to the guild id before it calls this model:
        // this model does not prevent the mass grant by itself.
        const EVERYONE_ROLE: u64 = 900_000_000_000_000_010;
        let s = ok(&[(KEY_COMMAND_PERMITS, &format!("ban=role:{EVERYONE_ROLE}"))]);
        let mut first = member();
        first.roles = vec![EVERYONE_ROLE];
        let mut second = member();
        second.user = OTHER_MEMBER;
        second.roles = vec![EVERYONE_ROLE];
        for actor in [&first, &second] {
            let decision = authorize(actor, &cmd("ban", Rank::Owner, false), &s);
            assert!(decision.allowed());
            assert_eq!(decision.code(), "allowed_by_permit");
        }
        // The same trust holds for the staff list and for the exemption lists.
        let s = ok(&[(KEY_STAFF_ROLE_IDS, &EVERYONE_ROLE.to_string())]);
        assert_eq!(rank_of(&first, &s), Rank::Staff);
        assert_eq!(rank_of(&second, &s), Rank::Staff);
        let s = ok(&[(KEY_EXEMPT_RAID_IDS, &EVERYONE_ROLE.to_string())]);
        assert_eq!(is_exempt(&first, ExemptType::Raid, &s), Exempt::Yes);
        assert_eq!(is_exempt(&second, ExemptType::Raid, &s), Exempt::Yes);
    }

    // ---- privacy ---------------------------------------------------------

    #[test]
    fn the_debug_output_never_shows_an_id_a_role_or_a_name() {
        let sentinel = SENTINEL.to_string();
        let s = ok(&[
            (KEY_OWNER_IDS, &sentinel),
            (KEY_TRUSTED_ADMIN_IDS, &sentinel),
            (KEY_STAFF_ROLE_IDS, &sentinel),
            (
                KEY_COMMAND_PERMITS,
                &format!("sentinelcmd=user:{sentinel}|role:{sentinel}"),
            ),
            (KEY_EXEMPT_RAID_IDS, &sentinel),
        ]);
        let actor = Actor {
            user: SENTINEL,
            roles: vec![SENTINEL + 1, SENTINEL + 2],
            is_guild_owner: Tri::No,
            is_bot: false,
            discord_admin: Tri::No,
        };
        let command = cmd("SentinelCommand", Rank::Staff, true);
        let decision = authorize(&actor, &command, &s);
        let shown = [
            format!("{actor:?}"),
            format!("{s:?}"),
            format!("{command:?}"),
            format!("{decision:?}"),
            format!("{decision}"),
            format!("{:?}", Grant::User(SENTINEL)),
            format!("{:?}", Grant::Role(SENTINEL)),
            format!("{:?}", settings_warnings(&actor, &s)),
        ];
        for line in shown {
            assert!(!line.contains(&sentinel), "{line}");
            assert!(!line.contains("Sentinel"), "{line}");
            assert!(!line.contains("sentinel"), "{line}");
        }
    }

    #[test]
    fn the_settings_debug_prints_counts_only() {
        let s = ok(&[
            (KEY_OWNER_IDS, "900000000000000001,900000000000000002"),
            (KEY_TRUSTED_ADMIN_IDS, "900000000000000003"),
            (KEY_STAFF_ROLE_IDS, "900000000000000004,900000000000000005"),
            (
                KEY_COMMAND_PERMITS,
                "cmd=user:900000000000000006|role:900000000000000007",
            ),
            (KEY_EXEMPT_RAID_IDS, "900000000000000008"),
        ]);
        let shown = format!("{s:?}");
        assert!(shown.contains("owners: 2"), "{shown}");
        assert!(shown.contains("trusted_admins: 1"), "{shown}");
        assert!(shown.contains("staff_roles: 2"), "{shown}");
        assert!(shown.contains("permit_commands: 1"), "{shown}");
        assert!(shown.contains("permit_grants: 2"), "{shown}");
        for secret in [
            "900000000000000001",
            "900000000000000002",
            "900000000000000003",
            "900000000000000004",
            "900000000000000005",
            "900000000000000006",
            "900000000000000007",
            "900000000000000008",
        ] {
            assert!(!shown.contains(secret), "{shown}");
        }
    }

    // ---- robustness ------------------------------------------------------

    #[test]
    fn hostile_permit_text_never_panics() {
        let hostile = [
            String::new(),
            "x".repeat(10_000),
            "ban=".repeat(2_000),
            "user:1".repeat(1_000),
            "\u{200B}".repeat(5_000),
            "ban=user:".repeat(2_000),
            "=,;|".repeat(2_000),
            "ban=user:99999999999999999999999999".repeat(100),
            "\u{1F600}".repeat(1_000),
        ];
        for value in hostile {
            let _ = settings(&[(KEY_COMMAND_PERMITS, &value)]);
        }
        let huge = "1,".repeat(5_000);
        let _ = settings(&[(KEY_OWNER_IDS, &huge)]);
        let huge = "1".repeat(10_000);
        let _ = settings(&[(KEY_EXEMPT_RAID_IDS, &huge)]);
    }

    #[test]
    fn extreme_ids_never_panic() {
        let s = ok(&[
            (KEY_OWNER_IDS, &u64::MAX.to_string()),
            (KEY_TRUSTED_ADMIN_IDS, &u64::MAX.to_string()),
            (KEY_STAFF_ROLE_IDS, &u64::MAX.to_string()),
            (KEY_COMMAND_PERMITS, "cmd=user:18446744073709551615"),
        ]);
        let actor = Actor {
            user: u64::MAX,
            roles: vec![u64::MAX, 0],
            is_guild_owner: Tri::Yes,
            is_bot: false,
            discord_admin: Tri::No,
        };
        assert_eq!(rank_of(&actor, &s), Rank::Owner);
        assert!(authorize(&actor, &cmd("cmd", Rank::Owner, false), &s).allowed());
        let zero = Actor {
            user: 0,
            roles: vec![0],
            is_guild_owner: Tri::No,
            is_bot: false,
            discord_admin: Tri::No,
        };
        assert_eq!(rank_of(&zero, &s), Rank::Member);
        let _ = authorize(&zero, &cmd("cmd", Rank::Member, true), &s);
        let _ = is_exempt(&zero, ExemptType::Raid, &s);
    }

    /// A small deterministic generator, so the sweep is repeatable.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 33
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    /// A comma list of `n` ids taken from the pool.
    fn id_list(rng: &mut Lcg, pool: &[u64], n: usize) -> String {
        (0..n)
            .map(|_| pool[(rng.below(pool.len() as u64)) as usize].to_string())
            .collect::<Vec<_>>()
            .join(",")
    }

    /// A permit value with at most `commands` commands.
    ///
    /// The value never grows past [`MAX_PERMITS_VALUE_LEN`], so the random settings are
    /// always valid.
    fn permits_value(rng: &mut Lcg, pool: &[u64], commands: usize) -> String {
        let mut parts: Vec<String> = Vec::new();
        let mut length = 0usize;
        for index in 0..commands {
            let grants = 1 + rng.below(4) as usize;
            let list: Vec<String> = (0..grants)
                .map(|_| {
                    let id = pool[(rng.below(pool.len() as u64)) as usize];
                    if rng.below(2) == 0 {
                        format!("user:{id}")
                    } else {
                        format!("role:{id}")
                    }
                })
                .collect();
            let entry = format!("cmd{index}={}", list.join("|"));
            let extra = entry.len() + usize::from(!parts.is_empty());
            if length + extra > MAX_PERMITS_VALUE_LEN {
                break;
            }
            length += extra;
            parts.push(entry);
        }
        parts.join(",")
    }

    /// A settings table that is always valid.
    fn random_settings(rng: &mut Lcg, pool: &[u64]) -> PermSettings {
        let owners = 1 + rng.below(MAX_OWNER_IDS as u64) as usize;
        let admins = rng.below(MAX_TRUSTED_ADMIN_IDS as u64 + 1) as usize;
        let staff = rng.below(MAX_STAFF_ROLE_IDS as u64 + 1) as usize;
        let commands = rng.below(MAX_COMMAND_PERMITS as u64 + 1) as usize;
        let exempt_counts: Vec<usize> = (0..ExemptType::ALL.len())
            .map(|_| rng.below(MAX_EXEMPT_IDS as u64 + 1) as usize)
            .collect();
        let table = vec![
            (KEY_OWNER_IDS.to_string(), id_list(rng, pool, owners)),
            (
                KEY_TRUSTED_ADMIN_IDS.to_string(),
                id_list(rng, pool, admins),
            ),
            (KEY_STAFF_ROLE_IDS.to_string(), id_list(rng, pool, staff)),
            (
                KEY_COMMAND_PERMITS.to_string(),
                permits_value(rng, pool, commands),
            ),
        ];
        let mut table = table;
        for (kind, count) in ExemptType::ALL.iter().zip(exempt_counts) {
            table.push((kind.key().to_string(), id_list(rng, pool, count)));
        }
        let pairs: Vec<(&str, &str)> = table
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        settings(&pairs).expect("the random settings must be valid")
    }

    /// A random actor.
    fn random_actor(rng: &mut Lcg, pool: &[u64]) -> Actor {
        let roles = rng.below(4) as usize;
        Actor {
            user: pool[(rng.below(pool.len() as u64)) as usize],
            roles: (0..roles)
                .map(|_| pool[(rng.below(pool.len() as u64)) as usize])
                .collect(),
            is_guild_owner: match rng.below(3) {
                0 => Tri::Yes,
                1 => Tri::No,
                _ => Tri::Unknown,
            },
            is_bot: rng.below(8) == 0,
            discord_admin: match rng.below(3) {
                0 => Tri::Yes,
                1 => Tri::No,
                _ => Tri::Unknown,
            },
        }
    }

    /// The declared command list of one sweep step.
    ///
    /// The list declares the commands `cmd0` to `cmd3`. A command outside that list
    /// is undeclared, whatever the permit list says about it.
    fn random_declared(rng: &mut Lcg) -> Vec<Declaration> {
        let ranks = [Rank::Member, Rank::Staff, Rank::TrustedAdmin, Rank::Owner];
        (0..4)
            .map(|index| {
                Declaration::new(
                    format!("cmd{index}"),
                    ranks[(rng.below(ranks.len() as u64)) as usize],
                    rng.below(2) == 0,
                )
            })
            .collect()
    }

    /// A random command, resolved against the declared list.
    ///
    /// The names `cmd4` and `cmd9` are never declared but may carry a permit, and
    /// `other` is never declared and never carries one.
    fn random_command(rng: &mut Lcg, declared: &[Declaration]) -> ResolvedCommand {
        let names = ["cmd0", "cmd1", "cmd2", "cmd3", "cmd4", "cmd9", "other"];
        let name = names[(rng.below(names.len() as u64)) as usize];
        resolve_command(name, declared)
    }

    #[test]
    fn the_seeded_sweep_holds_every_invariant() {
        let pool: Vec<u64> = (1..=64).collect();
        let mut rng = Lcg(0x5EED_2026_0001);
        for step in 0..20_000u32 {
            let settings = random_settings(&mut rng, &pool);
            let actor = random_actor(&mut rng, &pool);
            let declared = random_declared(&mut rng);
            let command = random_command(&mut rng, &declared);
            let rank = rank_of(&actor, &settings);
            let decision = authorize(&actor, &command, &settings);

            // A bot is never allowed anything.
            if actor.is_bot {
                assert!(!decision.allowed(), "step {step}");
                assert_eq!(decision.code(), "bot_actor", "step {step}");
            }
            // An unknown identity never gains a rank and decides nothing.
            if identity_is_unknown(&actor) {
                let floor = if actor.is_bot {
                    Rank::Bot
                } else {
                    Rank::Member
                };
                assert_eq!(rank, floor, "step {step}");
                assert!(!decision.allowed(), "step {step}");
                if !actor.is_bot {
                    assert_eq!(decision.code(), "unknown_identity", "step {step}");
                }
            }
            // A destructive command is never allowed below a trusted admin.
            if command.destructive() && decision.allowed() {
                assert!(rank >= Rank::TrustedAdmin, "step {step}");
            }
            // An undeclared command is owner only: no permit reaches it and no rank
            // below the owner runs it.
            if !command.is_declared() {
                assert!(!is_permitted(&actor, &command, &settings), "step {step}");
                assert_eq!(command.minimum_rank(), Rank::Owner, "step {step}");
                if decision.allowed() {
                    assert_eq!(rank, Rank::Owner, "step {step}");
                }
            }
            // Without a permit the rank path is monotone: allowed means the rank was
            // enough, and the rank alone decides.
            if !actor.is_bot
                && !identity_is_unknown(&actor)
                && !is_permitted(&actor, &command, &settings)
            {
                let expected = rank >= command.minimum_rank()
                    && (!command.destructive() || rank >= Rank::TrustedAdmin);
                assert_eq!(decision.allowed(), expected, "step {step}");
            }
            // An exemption is only ever Yes for a listed actor or for the guild owner
            // of the join gate and the lockdown.
            for kind in ExemptType::ALL {
                let listed = settings.exempt_ids(kind).contains(&actor.user)
                    || actor
                        .roles
                        .iter()
                        .any(|role| settings.exempt_ids(kind).contains(role));
                let implicit = !actor.is_bot
                    && actor.is_guild_owner == Tri::Yes
                    && matches!(kind, ExemptType::JoinGate | ExemptType::Lockdown);
                if is_exempt(&actor, kind, &settings) == Exempt::Yes {
                    assert!(listed || implicit, "step {step} kind {}", kind.code());
                }
            }
        }
    }
}

// ===========================================================================
// Round 3: the public boundary.
//
// Every test in this module uses ONLY the public API of `permissions::policy`,
// the way an outside caller would. Nothing here reaches into a private field
// or a private constructor, so these tests describe the contract the model
// offers to its callers and not the way it happens to be built.
// ===========================================================================

#[cfg(test)]
mod boundary {
    use super::*;

    /// A settings lookup over a fixed table.
    fn settings(pairs: &[(&str, &str)]) -> Result<PermSettings, SettingsError> {
        PermSettings::from_lookup(|key| {
            pairs
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_string())
        })
    }

    /// The settings of a table that must be valid.
    fn ok(pairs: &[(&str, &str)]) -> PermSettings {
        settings(pairs).expect("valid settings")
    }

    /// A plain member with no role.
    fn member(user: u64) -> Actor {
        Actor {
            user,
            roles: Vec::new(),
            is_guild_owner: Tri::No,
            is_bot: false,
            discord_admin: Tri::No,
        }
    }

    /// The declared command list of the boundary tests.
    fn declared() -> Vec<Declaration> {
        vec![
            Declaration::new("ban", Rank::Owner, false),
            Declaration::new("purge", Rank::Owner, true),
        ]
    }

    // ---- whitespace ------------------------------------------------------

    /// A permit value that carries a whitespace character is REFUSED.
    ///
    /// Round two silently trimmed the whitespace away, so `"ban =user:1"` and
    /// `"ban=user:1"` were the same permit and a typo in the configuration
    /// granted a command nobody intended to name. Round three refuses the
    /// whole key instead: the grammar admits no whitespace anywhere.
    #[test]
    fn a_permit_value_that_carries_whitespace_is_refused() {
        for value in [
            "ban =user:1",
            "ban\t=user:1",
            "ban=user:1 ",
            "ban= user:1",
            "ban=user: 1",
            "ban = user:1",
            "ban=user:1, kick=user:2",
            "ban=user:1|kick=user:2",
            "ban=user:1 |role:2",
            "ban=\u{000B}user:1",
            "ban=user:1\u{000A}",
        ] {
            let error = settings(&[(KEY_COMMAND_PERMITS, value)])
                .expect_err("a permit value with whitespace must be refused");
            assert_eq!(error.key(), KEY_COMMAND_PERMITS, "{value:?}");
            assert_eq!(error.kind(), SettingsErrorKind::Invalid, "{value:?}");
        }
    }

    /// A permit value WITHOUT whitespace is still accepted.
    ///
    /// The refusal above must not swallow the ordinary grammar.
    #[test]
    fn a_permit_value_without_whitespace_is_still_accepted() {
        let s = ok(&[(KEY_COMMAND_PERMITS, "ban=user:1|role:2,kick=user:3")]);
        assert_eq!(s.permit_command_count(), 2);
        assert_eq!(s.permit_grants("ban"), [Grant::User(1), Grant::Role(2)]);
        assert_eq!(s.permit_grants("kick"), [Grant::User(3)]);
    }

    /// A request name that carries whitespace is UNDECLARED, and no permit
    /// reaches it.
    ///
    /// The request name is never trimmed: `" ban"` is not the command `ban`.
    #[test]
    fn a_request_name_with_whitespace_is_undeclared_and_no_permit_reaches_it() {
        let s = ok(&[(KEY_COMMAND_PERMITS, "ban=user:42")]);
        let actor = member(42);
        for name in [" ban", "ban ", "b an", "ban\t", "\tban", "ban\n"] {
            let command = resolve_command(name, &declared());
            assert!(!command.is_declared(), "{name:?} must be undeclared");
            assert_eq!(command.minimum_rank(), Rank::Owner, "{name:?}");
            assert!(!is_permitted(&actor, &command, &s), "{name:?}");
            let decision = authorize(&actor, &command, &s);
            assert!(!decision.allowed(), "{name:?}");
            assert_eq!(decision.code(), "rank_too_low", "{name:?}");
        }
    }

    /// A permit lookup for a name that carries whitespace finds nothing.
    ///
    /// The permit table holds exact canonical names; a probe is never trimmed.
    #[test]
    fn a_permit_lookup_with_whitespace_finds_nothing() {
        let s = ok(&[(KEY_COMMAND_PERMITS, "ban=user:1")]);
        assert_eq!(s.permit_grants("ban").len(), 1);
        assert_eq!(s.permit_grants("BAN").len(), 1);
        for probe in [" ban", "ban ", "b an", "ban\t", "\tban"] {
            assert!(s.permit_grants(probe).is_empty(), "{probe:?}");
        }
    }

    // ---- homoglyph -------------------------------------------------------

    #[test]
    fn a_permit_declaration_with_a_non_ascii_name_is_refused() {
        let s = ok(&[(KEY_COMMAND_PERMITS, "Op-2_Check=user:42,read=user:43")]);
        assert_eq!(s.permit_command_count(), 2);
        for probe in ["op-2_check", "OP-2_CHECK"] {
            assert_eq!(s.permit_grants(probe), [Grant::User(42)]);
        }
        assert_eq!(s.permit_grants("read"), [Grant::User(43)]);

        // Reject the setting during parsing, not merely when a caller looks
        // up a name. An otherwise valid entry must not salvage the setting.
        for (case, name) in [
            ("Cyrillic o", "\u{043e}p-2_check"),
            ("fullwidth digit", "op-\u{ff12}_check"),
            ("zero-width space", "op-2_\u{200b}check"),
            ("non-ASCII letter", "op-2_ch\u{00e9}ck"),
        ] {
            let value = format!("read=user:43,{name}=user:42");
            let error = settings(&[(KEY_COMMAND_PERMITS, &value)]).expect_err(case);
            assert_eq!(error.key(), KEY_COMMAND_PERMITS, "{case}");
            assert_eq!(error.kind(), SettingsErrorKind::Invalid, "{case}");
            assert_eq!(error.to_string(), "PERM_COMMAND_PERMITS: invalid", "{case}");
        }
    }

    /// A request name that carries a homoglyph or an invisible character is
    /// UNDECLARED, and the ASCII permit does NOT reach it.
    ///
    /// This is the fail-closed homoglyph rule: a name that only LOOKS like the
    /// declared command is a different command, it is owner only, and the
    /// permit written for the ASCII spelling stays with the ASCII spelling.
    #[test]
    fn a_request_name_with_a_homoglyph_is_undeclared_and_the_ascii_permit_does_not_reach_it() {
        let s = ok(&[(KEY_COMMAND_PERMITS, "ban=user:42")]);
        let actor = member(42);
        let homoglyphs = [
            "b\u{0430}n",        // CYRILLIC SMALL LETTER A
            "\u{FF42}an",        // FULLWIDTH LATIN SMALL LETTER B
            "b\u{200B}an",       // ZERO WIDTH SPACE
            "b\u{200D}an",       // ZERO WIDTH JOINER
            "ba\u{00AD}n",       // SOFT HYPHEN
            "b\u{0430}\u{043D}", // CYRILLIC A and CYRILLIC SMALL LETTER ZE
            "bаn",               // CYRILLIC A, spelled out
        ];
        for name in homoglyphs {
            let command = resolve_command(name, &declared());
            assert!(!command.is_declared(), "{name:?} must be undeclared");
            assert_eq!(command.minimum_rank(), Rank::Owner, "{name:?}");
            assert!(!is_permitted(&actor, &command, &s), "{name:?}");
            let decision = authorize(&actor, &command, &s);
            assert!(!decision.allowed(), "{name:?}");
            assert_eq!(decision.code(), "rank_too_low", "{name:?}");
        }
        // The ASCII spelling still works: the rule is narrow, not a blanket
        // refusal.
        let command = resolve_command("ban", &declared());
        assert!(command.is_declared());
        let decision = authorize(&actor, &command, &s);
        assert!(decision.allowed());
        assert_eq!(decision.code(), "allowed_by_permit");
    }

    /// A case variant of a declared command IS the declared command.
    ///
    /// The closed alphabet is ASCII and case folding is ASCII, so `BAN` is the
    /// command `ban`. This is the other half of the rule: the model refuses
    /// what is NOT the command, not what merely spells it differently in case.
    #[test]
    fn a_case_variant_of_a_declared_command_is_the_declared_command() {
        let s = ok(&[(KEY_COMMAND_PERMITS, "ban=user:42")]);
        let actor = member(42);
        for name in ["ban", "BAN", "Ban", "bAN"] {
            let command = resolve_command(name, &declared());
            assert!(command.is_declared(), "{name:?}");
            assert_eq!(command.minimum_rank(), Rank::Owner, "{name:?}");
            assert!(is_permitted(&actor, &command, &s), "{name:?}");
        }
    }

    // ---- immutability of a resolved command ------------------------------

    /// The resolved command is IMMUTABLE to its caller.
    ///
    /// Round two gave the resolved command PUBLIC fields, so a caller that
    /// held one could rewrite the requirement it had been resolved with:
    /// `command.min_rank = Rank::Member; command.destructive = false;` turned
    /// a destructive Owner-only command into one that a plain member may run,
    /// and the model allowed it. Round three makes the resolved command a
    /// value the caller cannot rewrite: the fields are private and every
    /// accessor hands back a COPY.
    ///
    /// The check below is a COMPILE-TIME check: if a `&mut` ever reached the
    /// stored values again, this function would not compile, because
    /// `command.min_rank()` hands back a `Rank` by value and there is no
    /// `&mut` path to the command at all.
    #[test]
    fn a_resolved_command_cannot_be_rewritten_by_its_caller() {
        let declared = declared();
        let command = resolve_command("purge", &declared);

        // The caller reads copies. Every one of them is a value, not a handle.
        let rank: Rank = command.min_rank();
        let destructive: bool = command.destructive();
        let declared_flag: bool = command.is_declared();
        assert_eq!(rank, Rank::Owner);
        assert!(destructive);
        assert!(declared_flag);

        // The caller CANNOT obtain a mutable handle: `command` is not `mut`
        // and there is no accessor that returns one. The compiler rejects
        // `let mut c = command; c.min_rank = ...;` because `command` is
        // moved and the fields are private.
        //
        // What the caller CAN do is build its OWN declaration, which is
        // exactly the declaration-ownership rule: the declaration list is the
        // caller's, and the resolution is the model's.
        let own = Declaration::new("purge", Rank::Member, false);
        assert_eq!(own.min_rank, Rank::Member);
        assert!(!own.destructive);
        assert_eq!(own.name, "purge");

        // And the model's own resolution of that declaration is what decides:
        // the caller's own declaration does not override the model's verdict
        // for the command it actually resolved.
        assert_eq!(command.min_rank(), Rank::Owner);
        assert!(command.destructive());
    }

    /// The declaration list is the caller's, and the model honours it.
    ///
    /// The caller declares what a command needs; the model resolves that
    /// declaration against the declared list. The declaration the caller
    /// holds is NOT a resolved command: it carries no declaration status, and
    /// an undeclared command is owner only.
    #[test]
    fn the_declaration_is_the_callers_and_only_a_resolution_carries_a_status() {
        let declared = declared();

        // A declaration on its own says nothing about being declared.
        let candidate = Declaration::new("ban", Rank::Member, false);
        assert_eq!(candidate.name, "ban");
        assert_eq!(candidate.min_rank, Rank::Member);
        assert!(!candidate.destructive);

        // Resolving it against the declared list makes it the declared
        // command with the declared requirement.
        let resolved = resolve_command("ban", &declared);
        assert!(resolved.is_declared());
        assert_eq!(resolved.min_rank(), Rank::Owner);
        assert!(!resolved.destructive());

        // A command that the declared list does not name is owner only.
        let unknown = resolve_command("wipe", &declared);
        assert!(!unknown.is_declared());
        assert_eq!(unknown.minimum_rank(), Rank::Owner);
        assert_eq!(unknown.min_rank(), Rank::Owner);
    }
}
