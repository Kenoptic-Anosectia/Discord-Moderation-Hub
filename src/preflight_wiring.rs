//! The Discord side of the startup preflight (W3a, `docs/verification/WIRING-C1.md`).
//!
//! `preflight.rs` decides from plain facts. This file gathers those facts: the bot's permission
//! bits in the guild and in each target channel, the facts of each configured role and the bot's
//! top role position. The gathering sits behind [`FactSource`] (permissions) and the RG2
//! `RoleSource` (roles), so it is tested offline; only [`SerenityFacts`] touches Discord and it
//! has never run against Discord. A failed lookup is an unknown fact, never a pass.

use crate::features::{gate_plan, preflight_requests, FeaturePlan, Gated};
use crate::preflight::{FeatureRequest, PermissionLookup, PreflightInput, RoleFactsEntry};
use crate::roles::runtime::{bot_top_position, role_facts, FactsOutcome, RoleSource};
use poise::serenity_prelude as s;
use std::sync::Arc;

/// Where the bot's permission bits come from.
#[s::async_trait]
pub trait FactSource: Send + Sync {
    /// The bot's guild-level permission bits, or `None` when they cannot be looked up.
    async fn guild_permissions(&self, guild_id: u64, bot_user_id: u64) -> Option<u64>;
    /// The bot's effective bits in one channel of that guild, or `None` when they cannot be
    /// looked up (including a channel that is not in the guild).
    async fn channel_permissions(
        &self,
        guild_id: u64,
        bot_user_id: u64,
        channel_id: u64,
    ) -> Option<u64>;
    /// The bot's effective bits in one category of that guild, or `None` when they cannot be
    /// looked up (including a channel that is not in the guild or is not a category).
    ///
    /// The default answer is `None`: a source that cannot answer about categories grants
    /// no bit, so a category that is never looked up stays unknown and is never a pass.
    async fn category_permissions(
        &self,
        _guild_id: u64,
        _bot_user_id: u64,
        _category_id: u64,
    ) -> Option<u64> {
        None
    }

    async fn role_mentionable(&self, _guild_id: u64, _role_id: u64) -> Option<bool> {
        None
    }
}

/// The facts over serenity's HTTP client: the guild, the bot's member and the channel are read
/// and the bits computed by serenity's own permission functions. An id of 0 is not an id and is
/// answered `None` before any call (serenity would panic on it).
pub struct SerenityFacts {
    pub http: Arc<s::Http>,
}

/// Whether a lookup may be made at all.
///
/// An id of 0 is not an id: serenity would panic on it, so such a lookup is refused
/// before any call is made.
fn may_lookup(guild_id: u64, bot_user_id: u64, target_id: u64) -> bool {
    guild_id != 0 && bot_user_id != 0 && target_id != 0
}

/// The channel id of a lookup, or `None` when the id is not an id.
///
/// Serenity panics on an id of 0, so the id is checked before it is turned into
/// a serenity id.
fn channel_id_of(target_id: u64) -> Option<s::ChannelId> {
    if target_id == 0 {
        return None;
    }
    Some(s::ChannelId::new(target_id))
}

impl SerenityFacts {
    async fn guild_and_member(
        &self,
        guild_id: u64,
        bot_user_id: u64,
    ) -> Option<(s::PartialGuild, s::Member)> {
        if guild_id == 0 || bot_user_id == 0 {
            return None;
        }
        let guild_id = s::GuildId::new(guild_id);
        let guild = self.http.get_guild(guild_id).await.ok()?;
        let member = self
            .http
            .get_member(guild_id, s::UserId::new(bot_user_id))
            .await
            .ok()?;
        Some((guild, member))
    }
}

#[s::async_trait]
impl FactSource for SerenityFacts {
    async fn role_mentionable(&self, guild_id: u64, role_id: u64) -> Option<bool> {
        if guild_id == 0 || role_id == 0 {
            return None;
        }
        let guild = self.http.get_guild(s::GuildId::new(guild_id)).await.ok()?;
        Some(guild.roles.get(&s::RoleId::new(role_id))?.mentionable)
    }

    async fn guild_permissions(&self, guild_id: u64, bot_user_id: u64) -> Option<u64> {
        let (guild, member) = self.guild_and_member(guild_id, bot_user_id).await?;
        Some(guild.member_permissions(&member).bits())
    }

    async fn channel_permissions(
        &self,
        guild_id: u64,
        bot_user_id: u64,
        channel_id: u64,
    ) -> Option<u64> {
        if channel_id == 0 {
            return None;
        }
        let (guild, member) = self.guild_and_member(guild_id, bot_user_id).await?;
        let channel = self
            .http
            .get_channel(s::ChannelId::new(channel_id))
            .await
            .ok()?;
        let s::Channel::Guild(channel) = channel else {
            return None;
        };
        // A channel of another guild is not a fact about this one.
        if channel.guild_id.get() != guild_id {
            return None;
        }
        Some(guild.user_permissions_in(&channel, &member).bits())
    }

    async fn category_permissions(
        &self,
        guild_id: u64,
        bot_user_id: u64,
        category_id: u64,
    ) -> Option<u64> {
        // The id is turned into a serenity id before anything else happens, so a zero
        // id can never reach serenity, which would panic on it, and no call is made.
        let channel_id = channel_id_of(category_id)?;
        if !may_lookup(guild_id, bot_user_id, category_id) {
            return None;
        }
        let (guild, member) = self.guild_and_member(guild_id, bot_user_id).await?;
        let channel = self.http.get_channel(channel_id).await.ok()?;
        let s::Channel::Guild(channel) = channel else {
            return None;
        };
        if !is_category_of(&channel, guild_id) {
            return None;
        }
        // The category's own permission overwrites apply to the category itself, so the
        // effective bits of the category are the ones the voice-room feature needs.
        Some(guild.user_permissions_in(&channel, &member).bits())
    }
}

/// Whether a channel is a category of the given guild.
///
/// A channel of another guild is not a fact about this one, and only a category
/// carries the category rights: a plain channel is not one, and its bits would be
/// the wrong fact.
fn is_category_of(channel: &s::GuildChannel, guild_id: u64) -> bool {
    channel.guild_id.get() == guild_id && channel.kind == s::ChannelType::Category
}

/// Who is asked about: the home guild and the bot's own user.
#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub guild_id: u64,
    pub bot_user_id: u64,
}

/// Pushes `id` once.
fn push_unique(ids: &mut Vec<u64>, id: u64) {
    if !ids.contains(&id) {
        ids.push(id);
    }
}

/// Gathers the preflight input for these requests.
///
/// A permission lookup that fails is `None` for a channel (`permissions_unknown`) and zero bits
/// for the guild level (no permission: `missing_manage_roles`). A role list that cannot be read
/// makes every wanted role `Unavailable`; a bot whose own roles cannot be read has an unknown
/// top position, never zero. A zero guild or bot id asks nobody and everything stays unknown.
/// Roles are only looked up when some request names one.
///
/// The categories the requests name are collected first: every distinct category is looked
/// up once, through the [`FactSource`], for the home target. A category that cannot be
/// looked up stays unknown (never zero bits, never a pass) and a request that names no
/// category asks for none at all.
pub async fn gather(
    target: Target,
    requests: Vec<FeatureRequest>,
    facts: &dyn FactSource,
    roles: &dyn RoleSource,
) -> PreflightInput {
    let mut channels: Vec<u64> = Vec::new();
    let mut wanted_roles: Vec<u64> = Vec::new();
    let mut wanted_categories: Vec<u64> = Vec::new();
    for request in &requests {
        for channel in &request.channels {
            push_unique(&mut channels, *channel);
        }
        for role in &request.roles {
            push_unique(&mut wanted_roles, *role);
        }
        if let Some(category) = request.category {
            push_unique(&mut wanted_categories, category);
        }
    }
    let askable = target.guild_id != 0 && target.bot_user_id != 0;

    let guild_permissions = if askable {
        facts
            .guild_permissions(target.guild_id, target.bot_user_id)
            .await
            .unwrap_or(0)
    } else {
        0
    };

    let mut channel_permissions = Vec::with_capacity(channels.len());
    for channel in channels {
        let bits = if askable {
            facts
                .channel_permissions(target.guild_id, target.bot_user_id, channel)
                .await
        } else {
            None
        };
        channel_permissions.push(match bits {
            Some(bits) => PermissionLookup::known(channel, bits),
            None => PermissionLookup::unknown(channel),
        });
    }

    let mut category_permissions = Vec::with_capacity(wanted_categories.len());
    for category in wanted_categories {
        let bits = if askable {
            facts
                .category_permissions(target.guild_id, target.bot_user_id, category)
                .await
        } else {
            None
        };
        category_permissions.push(match bits {
            Some(bits) => PermissionLookup::known(category, bits),
            None => PermissionLookup::unknown(category),
        });
    }

    let mut role_entries: Vec<RoleFactsEntry> = Vec::new();
    let mut bot_top: Option<u16> = None;
    let listed = if askable && !wanted_roles.is_empty() {
        roles.roles(target.guild_id).await.ok()
    } else {
        None
    };
    match listed {
        Some(list) => {
            bot_top = roles
                .member_roles(target.guild_id, target.bot_user_id)
                .await
                .ok()
                .map(|held| bot_top_position(&list, &held));
            for role_id in wanted_roles {
                role_entries.push(RoleFactsEntry {
                    role_id,
                    outcome: role_facts(&list, role_id),
                });
            }
        }
        None => {
            for role_id in wanted_roles {
                role_entries.push(RoleFactsEntry {
                    role_id,
                    outcome: FactsOutcome::Unavailable,
                });
            }
        }
    }

    PreflightInput {
        features: requests,
        guild_permissions,
        channel_permissions,
        category_permissions,
        role_facts: role_entries,
        bot_top_position: bot_top,
    }
}

/// Runs the startup preflight for a plan: gathers the facts, evaluates, and returns the plan
/// with every feature that may not run removed, plus the lines to print.
///
/// With nothing requested (every feature off) nothing is asked of Discord, nothing is evaluated
/// and no line is returned: the plan comes back unchanged.
pub async fn startup_preflight(
    plan: &FeaturePlan,
    bot_user_id: u64,
    facts: &dyn FactSource,
    roles: &dyn RoleSource,
) -> Gated {
    let requests = preflight_requests(plan);
    if requests.is_empty() {
        return Gated {
            plan: plan.clone(),
            lines: Vec::new(),
        };
    }
    let target = Target {
        guild_id: plan.home_guild.unwrap_or(0),
        bot_user_id,
    };
    let mut input = gather(target, requests, facts, roles).await;
    if let Some(bump) = &plan.bump {
        if let Err(code) = bump_permissions(&bump.settings, target, &input, facts).await {
            let mut refused = plan.clone();
            refused.bump = None;
            input
                .features
                .retain(|request| request.feature != crate::preflight::Feature::Bump);
            let mut gated = gate_plan(&refused, &input);
            gated
                .lines
                .push(format!("Preflight bump: disabled ({code})"));
            return gated;
        }
    }
    gate_plan(plan, &input)
}

async fn bump_permissions(
    bump: &crate::bump::config::BumpSettings,
    target: Target,
    input: &PreflightInput,
    facts: &dyn FactSource,
) -> Result<(), &'static str> {
    let unknown = "permissions_unknown";
    let channel = bump.channel_id.ok_or(unknown)?;
    let bits = input
        .channel_permissions
        .iter()
        .find(|p| p.target_id == channel)
        .and_then(|p| p.permissions)
        .ok_or(unknown)?;
    let permissions = s::Permissions::from_bits_truncate(bits);
    let has =
        |bit| permissions.contains(bit) || permissions.contains(s::Permissions::ADMINISTRATOR);
    if !has(s::Permissions::VIEW_CHANNEL) {
        return Err("missing_view_channel");
    }
    if !has(s::Permissions::SEND_MESSAGES) {
        return Err("missing_send_messages");
    }
    let role = bump.role_id.ok_or(unknown)?;
    let top = input.bot_top_position.ok_or(unknown)?;
    let Some(FactsOutcome::Found(role_facts)) = input
        .role_facts
        .iter()
        .find(|e| e.role_id == role)
        .map(|e| e.outcome)
    else {
        return Err(unknown);
    };
    if role == target.guild_id || role_facts.position >= top {
        return Err("bump_role_position");
    }
    if !has(s::Permissions::MENTION_EVERYONE)
        && !facts
            .role_mentionable(target.guild_id, role)
            .await
            .ok_or(unknown)?
    {
        return Err("bump_role_not_mentionable");
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod fakes {
    use super::*;
    use crate::roles::runtime::{RoleEntry, SourceError};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A permission source with fixed answers that counts its calls.
    #[derive(Default)]
    pub struct FakeFacts {
        pub guild: Option<u64>,
        pub channels: HashMap<u64, Option<u64>>,
        /// The bits per requested category. A category that is not listed is unknown.
        pub categories: HashMap<u64, Option<u64>>,
        pub calls: AtomicUsize,
        /// The ids the category lookups were asked about, in order.
        pub category_lookups: std::sync::Mutex<Vec<u64>>,
    }

    impl FakeFacts {
        pub fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }

        /// The category ids this source was asked about, in order.
        pub fn category_lookups(&self) -> Vec<u64> {
            self.category_lookups.lock().expect("poisoned").clone()
        }
    }

    #[s::async_trait]
    impl FactSource for FakeFacts {
        async fn guild_permissions(&self, _guild_id: u64, _bot_user_id: u64) -> Option<u64> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.guild
        }

        async fn channel_permissions(
            &self,
            _guild_id: u64,
            _bot_user_id: u64,
            channel_id: u64,
        ) -> Option<u64> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.channels.get(&channel_id).copied().flatten()
        }

        async fn category_permissions(
            &self,
            _guild_id: u64,
            _bot_user_id: u64,
            category_id: u64,
        ) -> Option<u64> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.category_lookups
                .lock()
                .expect("poisoned")
                .push(category_id);
            self.categories.get(&category_id).copied().flatten()
        }
    }

    /// A role source with a fixed role list and fixed bot roles, which counts its calls.
    pub struct FakeRoles {
        pub roles: Result<Vec<RoleEntry>, SourceError>,
        pub bot_roles: Result<Vec<u64>, SourceError>,
        pub calls: AtomicUsize,
    }

    impl FakeRoles {
        pub fn new(roles: Vec<RoleEntry>, bot_roles: Vec<u64>) -> Self {
            FakeRoles {
                roles: Ok(roles),
                bot_roles: Ok(bot_roles),
                calls: AtomicUsize::new(0),
            }
        }

        pub fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[s::async_trait]
    impl RoleSource for FakeRoles {
        async fn roles(&self, _guild_id: u64) -> Result<Vec<RoleEntry>, SourceError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.roles.clone()
        }

        async fn member_roles(
            &self,
            _guild_id: u64,
            _member_id: u64,
        ) -> Result<Vec<u64>, SourceError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.bot_roles.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fakes::{FakeFacts, FakeRoles};
    use super::*;
    use crate::preflight::{
        Feature, PermissionLookup, RoleFactsEntry, ADMINISTRATOR, CONNECT, MANAGE_CHANNELS,
        MANAGE_ROLES, MOVE_MEMBERS, SEND_MESSAGES,
    };
    use crate::roles::eligibility::RoleFacts;
    use crate::roles::runtime::{FactsOutcome, RoleEntry, SourceError};
    use crate::settings::Mode;

    // Synthetic ids. They are obviously made up and are not real Discord ids.
    const GUILD: u64 = 790_001;
    const BOT: u64 = 790_002;
    const CH_A: u64 = 790_011;
    const CH_B: u64 = 790_012;
    const VC_CATEGORY: u64 = 790_013;
    const ROLE_LOW: u64 = 790_021;
    const ROLE_GONE: u64 = 790_029;
    const BOT_ROLE: u64 = 790_030;

    fn target() -> Target {
        Target {
            guild_id: GUILD,
            bot_user_id: BOT,
        }
    }

    fn role(id: u64, position: u16) -> RoleEntry {
        RoleEntry {
            id,
            position,
            managed: false,
            permissions: 0,
        }
    }

    fn roles() -> FakeRoles {
        FakeRoles::new(vec![role(BOT_ROLE, 20), role(ROLE_LOW, 5)], vec![BOT_ROLE])
    }

    fn request() -> FeatureRequest {
        let mut request = FeatureRequest::new(Feature::Welcome, Mode::Live);
        request.channels = vec![CH_A, CH_B, CH_A];
        request.roles = vec![ROLE_LOW, ROLE_GONE];
        request
    }

    #[tokio::test]
    async fn the_input_carries_the_requests_permissions_roles_and_bot_position() {
        let facts = FakeFacts {
            guild: Some(MANAGE_ROLES),
            channels: [(CH_A, Some(SEND_MESSAGES)), (CH_B, None)]
                .into_iter()
                .collect(),
            ..FakeFacts::default()
        };
        let input = gather(target(), vec![request()], &facts, &roles()).await;
        assert_eq!(input.features, vec![request()]);
        assert_eq!(input.guild_permissions, MANAGE_ROLES);
        assert_eq!(
            input.channel_permissions,
            vec![
                PermissionLookup::known(CH_A, SEND_MESSAGES),
                PermissionLookup::unknown(CH_B)
            ],
            "one entry per distinct channel, a failed lookup is unknown"
        );
        assert_eq!(input.bot_top_position, Some(20));
        assert_eq!(
            input.role_facts,
            vec![
                RoleFactsEntry::found(
                    ROLE_LOW,
                    RoleFacts {
                        id: ROLE_LOW,
                        position: 5,
                        managed: false,
                        permissions: 0,
                        exists: true
                    }
                ),
                RoleFactsEntry::missing(ROLE_GONE),
            ]
        );
    }

    #[tokio::test]
    async fn a_failed_guild_lookup_holds_no_permission_at_all() {
        let facts = FakeFacts::default();
        let input = gather(target(), vec![request()], &facts, &roles()).await;
        assert_eq!(input.guild_permissions, 0, "unknown is never a pass");
        assert_eq!(ADMINISTRATOR & input.guild_permissions, 0);
    }

    #[tokio::test]
    async fn an_unavailable_role_list_makes_every_role_unavailable_and_the_bot_top_unknown() {
        let mut source = roles();
        source.roles = Err(SourceError::Unavailable);
        let input = gather(target(), vec![request()], &FakeFacts::default(), &source).await;
        assert_eq!(input.bot_top_position, None);
        assert_eq!(
            input.role_facts,
            vec![
                RoleFactsEntry {
                    role_id: ROLE_LOW,
                    outcome: FactsOutcome::Unavailable
                },
                RoleFactsEntry {
                    role_id: ROLE_GONE,
                    outcome: FactsOutcome::Unavailable
                },
            ]
        );
    }

    #[tokio::test]
    async fn the_bot_roles_failing_leaves_the_bot_top_unknown() {
        let mut source = roles();
        source.bot_roles = Err(SourceError::Unavailable);
        let input = gather(target(), vec![request()], &FakeFacts::default(), &source).await;
        assert_eq!(input.bot_top_position, None, "not zero, not a guess");
    }

    #[tokio::test]
    async fn a_zero_guild_asks_nobody_and_everything_is_unknown() {
        let facts = FakeFacts {
            guild: Some(u64::MAX),
            ..FakeFacts::default()
        };
        let source = roles();
        let zero = Target {
            guild_id: 0,
            bot_user_id: BOT,
        };
        let input = gather(zero, vec![request()], &facts, &source).await;
        assert_eq!(facts.calls() + source.calls(), 0);
        assert_eq!(input.guild_permissions, 0);
        assert!(input
            .channel_permissions
            .iter()
            .all(|lookup| lookup.permissions.is_none()));
        assert_eq!(input.bot_top_position, None);
    }

    #[tokio::test]
    async fn serenity_facts_answer_none_for_a_zero_id_without_a_call() {
        let facts = SerenityFacts {
            http: Arc::new(s::Http::new("synthetic-token")),
        };
        assert_eq!(facts.guild_permissions(0, BOT).await, None);
        assert_eq!(facts.guild_permissions(GUILD, 0).await, None);
        assert_eq!(facts.channel_permissions(GUILD, BOT, 0).await, None);
        assert_eq!(facts.channel_permissions(0, BOT, CH_A).await, None);
        assert_eq!(facts.category_permissions(GUILD, BOT, 0).await, None);
        assert_eq!(facts.category_permissions(0, BOT, VC_CATEGORY).await, None);
    }

    // ---- Voice-room category rights (W8-VR-PRE) ----

    /// The bits a voice-room category must grant the bot.
    fn category_rights() -> u64 {
        MANAGE_CHANNELS | MOVE_MEMBERS | CONNECT
    }

    /// A voice-room request naming one category and one role.
    fn voice_room_request(category: u64) -> FeatureRequest {
        let mut request = FeatureRequest::new(Feature::VoiceRooms, Mode::Live);
        request.category = Some(category);
        request.roles = vec![ROLE_LOW];
        request
    }

    /// A source whose bot holds every right the voice-room feature needs.
    fn voice_room_facts(category: u64) -> FakeFacts {
        FakeFacts {
            guild: Some(MANAGE_ROLES),
            categories: [(category, Some(category_rights()))].into_iter().collect(),
            ..FakeFacts::default()
        }
    }

    /// The reasons the report holds for one feature.
    fn reasons_of(
        report: &crate::preflight::Report,
        feature: Feature,
    ) -> Vec<crate::preflight::Reason> {
        report
            .feature(feature)
            .map(|entry| entry.reasons.clone())
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn the_gathered_category_rights_are_collected_for_the_home_target() {
        let facts = voice_room_facts(VC_CATEGORY);
        let input = gather(
            target(),
            vec![voice_room_request(VC_CATEGORY)],
            &facts,
            &roles(),
        )
        .await;
        assert_eq!(
            input.category_permissions,
            vec![PermissionLookup::known(VC_CATEGORY, category_rights())],
            "the category rights belong to the requested category"
        );
        assert_eq!(
            facts.category_lookups(),
            vec![VC_CATEGORY],
            "exactly one category lookup, for the home target"
        );
    }

    #[tokio::test]
    async fn every_right_present_leaves_the_voice_rooms_ready() {
        let facts = voice_room_facts(VC_CATEGORY);
        let input = gather(
            target(),
            vec![voice_room_request(VC_CATEGORY)],
            &facts,
            &roles(),
        )
        .await;
        let report = crate::preflight::evaluate(&input);
        assert_eq!(
            report.status(Feature::VoiceRooms),
            Some(crate::preflight::Status::Ready),
            "every right is present, so the feature may run"
        );
        assert!(reasons_of(&report, Feature::VoiceRooms).is_empty());
    }

    #[tokio::test]
    async fn an_unknown_category_disables_the_voice_rooms() {
        let facts = FakeFacts {
            guild: Some(MANAGE_ROLES),
            // The category is not listed: the lookup fails.
            ..FakeFacts::default()
        };
        let input = gather(
            target(),
            vec![voice_room_request(VC_CATEGORY)],
            &facts,
            &roles(),
        )
        .await;
        assert_eq!(
            input.category_permissions,
            vec![PermissionLookup::unknown(VC_CATEGORY)],
            "a failed lookup is unknown, not zero bits"
        );
        let report = crate::preflight::evaluate(&input);
        assert_eq!(
            report.status(Feature::VoiceRooms),
            Some(crate::preflight::Status::Disabled)
        );
        assert!(reasons_of(&report, Feature::VoiceRooms)
            .contains(&crate::preflight::Reason::PermissionsUnknown));
    }

    #[tokio::test]
    async fn a_known_category_without_any_right_is_not_an_unknown_one() {
        // The lookup answered and the bot holds nothing in that category: the bits are
        // known and they are zero. That is not the same fact as a lookup that failed.
        let facts = FakeFacts {
            guild: Some(MANAGE_ROLES),
            categories: [(VC_CATEGORY, Some(0))].into_iter().collect(),
            ..FakeFacts::default()
        };
        let input = gather(
            target(),
            vec![voice_room_request(VC_CATEGORY)],
            &facts,
            &roles(),
        )
        .await;
        assert_eq!(
            input.category_permissions,
            vec![PermissionLookup::known(VC_CATEGORY, 0)],
            "a known lookup with no bits is known, not unknown"
        );
        let report = crate::preflight::evaluate(&input);
        assert_eq!(
            report.status(Feature::VoiceRooms),
            Some(crate::preflight::Status::Disabled)
        );
        let reasons = reasons_of(&report, Feature::VoiceRooms);
        assert!(
            !reasons.contains(&crate::preflight::Reason::PermissionsUnknown),
            "the lookup did not fail, so the reason names the missing rights"
        );
        for expected in [
            crate::preflight::Reason::MissingManageChannels,
            crate::preflight::Reason::MissingMoveMembers,
            crate::preflight::Reason::MissingConnect,
        ] {
            assert!(
                reasons.contains(&expected),
                "the reason names the missing right"
            );
        }
    }

    #[tokio::test]
    async fn a_known_category_without_one_right_disables_the_voice_rooms() {
        for (missing, expected) in [
            (
                MANAGE_CHANNELS,
                crate::preflight::Reason::MissingManageChannels,
            ),
            (MOVE_MEMBERS, crate::preflight::Reason::MissingMoveMembers),
            (CONNECT, crate::preflight::Reason::MissingConnect),
        ] {
            let facts = FakeFacts {
                guild: Some(MANAGE_ROLES),
                categories: [(VC_CATEGORY, Some(category_rights() & !missing))]
                    .into_iter()
                    .collect(),
                ..FakeFacts::default()
            };
            let input = gather(
                target(),
                vec![voice_room_request(VC_CATEGORY)],
                &facts,
                &roles(),
            )
            .await;
            assert_eq!(
                input.category_permissions,
                vec![PermissionLookup::known(
                    VC_CATEGORY,
                    category_rights() & !missing
                )],
                "the known bits are the ones the bot holds"
            );
            let report = crate::preflight::evaluate(&input);
            assert_eq!(
                report.status(Feature::VoiceRooms),
                Some(crate::preflight::Status::Disabled),
                "a missing right disables the feature"
            );
            assert!(
                reasons_of(&report, Feature::VoiceRooms).contains(&expected),
                "the reason names the missing right"
            );
        }
    }

    #[tokio::test]
    async fn a_bot_without_manage_roles_at_guild_level_is_disabled() {
        let facts = FakeFacts {
            guild: Some(category_rights()),
            categories: [(VC_CATEGORY, Some(category_rights()))]
                .into_iter()
                .collect(),
            ..FakeFacts::default()
        };
        let input = gather(
            target(),
            vec![voice_room_request(VC_CATEGORY)],
            &facts,
            &roles(),
        )
        .await;
        let report = crate::preflight::evaluate(&input);
        assert_eq!(
            report.status(Feature::VoiceRooms),
            Some(crate::preflight::Status::Disabled)
        );
        assert!(reasons_of(&report, Feature::VoiceRooms)
            .contains(&crate::preflight::Reason::MissingManageRoles));
    }

    #[tokio::test]
    async fn an_empty_request_asks_for_no_category_at_all() {
        let facts = voice_room_facts(VC_CATEGORY);
        let input = gather(target(), Vec::new(), &facts, &roles()).await;
        assert!(
            input.category_permissions.is_empty(),
            "no category was requested, so none is looked up"
        );
        assert!(
            facts.category_lookups().is_empty(),
            "no category lookup at all for an empty request"
        );
    }

    #[tokio::test]
    async fn a_request_without_a_category_asks_for_no_category() {
        let facts = voice_room_facts(VC_CATEGORY);
        let input = gather(target(), vec![request()], &facts, &roles()).await;
        assert!(input.category_permissions.is_empty());
        assert!(facts.category_lookups().is_empty());
    }

    #[tokio::test]
    async fn the_same_category_requested_twice_is_looked_up_once() {
        let facts = voice_room_facts(VC_CATEGORY);
        let input = gather(
            target(),
            vec![
                voice_room_request(VC_CATEGORY),
                voice_room_request(VC_CATEGORY),
            ],
            &facts,
            &roles(),
        )
        .await;
        assert_eq!(
            input.category_permissions,
            vec![PermissionLookup::known(VC_CATEGORY, category_rights())],
            "one entry per distinct category"
        );
        assert_eq!(
            facts.category_lookups(),
            vec![VC_CATEGORY],
            "the duplicate is looked up once"
        );
    }

    #[tokio::test]
    async fn two_different_categories_are_collected_separately() {
        let facts = FakeFacts {
            guild: Some(MANAGE_ROLES),
            categories: [
                (VC_CATEGORY, Some(category_rights())),
                (VC_CATEGORY + 1, Some(category_rights() & !CONNECT)),
            ]
            .into_iter()
            .collect(),
            ..FakeFacts::default()
        };
        let input = gather(
            target(),
            vec![
                voice_room_request(VC_CATEGORY),
                voice_room_request(VC_CATEGORY + 1),
            ],
            &facts,
            &roles(),
        )
        .await;
        assert_eq!(
            input.category_permissions,
            vec![
                PermissionLookup::known(VC_CATEGORY, category_rights()),
                PermissionLookup::known(VC_CATEGORY + 1, category_rights() & !CONNECT),
            ]
        );
        assert_eq!(facts.category_lookups(), vec![VC_CATEGORY, VC_CATEGORY + 1]);
    }

    #[tokio::test]
    async fn a_zero_guild_asks_nobody_about_a_category() {
        let facts = voice_room_facts(VC_CATEGORY);
        let zero = Target {
            guild_id: 0,
            bot_user_id: BOT,
        };
        let input = gather(
            zero,
            vec![voice_room_request(VC_CATEGORY)],
            &facts,
            &roles(),
        )
        .await;
        assert!(
            facts.category_lookups().is_empty(),
            "a zero guild asks nobody"
        );
        assert_eq!(
            input.category_permissions,
            vec![PermissionLookup::unknown(VC_CATEGORY)],
            "the rights stay unknown, never a pass"
        );
    }

    #[tokio::test]
    async fn a_source_that_answers_nothing_about_categories_keeps_them_unknown() {
        // A source that does not implement the category lookup at all: the trait's
        // default answer is `None`, which is unknown and never a pass.
        struct NoCategories;
        #[s::async_trait]
        impl FactSource for NoCategories {
            async fn guild_permissions(&self, _guild_id: u64, _bot_user_id: u64) -> Option<u64> {
                Some(MANAGE_ROLES)
            }
            async fn channel_permissions(
                &self,
                _guild_id: u64,
                _bot_user_id: u64,
                _channel_id: u64,
            ) -> Option<u64> {
                None
            }
        }
        let input = gather(
            target(),
            vec![voice_room_request(VC_CATEGORY)],
            &NoCategories,
            &roles(),
        )
        .await;
        assert_eq!(
            input.category_permissions,
            vec![PermissionLookup::unknown(VC_CATEGORY)]
        );
        let report = crate::preflight::evaluate(&input);
        assert_eq!(
            report.status(Feature::VoiceRooms),
            Some(crate::preflight::Status::Disabled)
        );
        assert!(reasons_of(&report, Feature::VoiceRooms)
            .contains(&crate::preflight::Reason::PermissionsUnknown));
    }

    #[tokio::test]
    async fn the_startup_path_asks_for_no_category() {
        // Nothing calls the category gathering from startup: the requests the plan
        // produces name no category, so no category is ever looked up.
        let plan = FeaturePlan::default();
        let requests = preflight_requests(&plan);
        assert!(
            requests.iter().all(|request| request.category.is_none()),
            "the planned requests name no category"
        );
        let facts = voice_room_facts(VC_CATEGORY);
        let input = gather(target(), requests, &facts, &roles()).await;
        assert!(
            input.category_permissions.is_empty(),
            "no category is gathered from startup"
        );
        assert!(
            facts.category_lookups().is_empty(),
            "startup asks for no category at all"
        );
    }

    // ---- The category of a channel (W8-VR-PRE) ----

    /// A guild channel of the given guild and kind.
    fn guild_channel(guild_id: u64, kind: s::ChannelType) -> s::GuildChannel {
        let mut channel = s::GuildChannel::default();
        channel.guild_id = s::GuildId::new(guild_id);
        channel.kind = kind;
        channel
    }

    #[test]
    fn a_category_of_the_guild_is_a_category_of_it() {
        let channel = guild_channel(GUILD, s::ChannelType::Category);
        assert!(is_category_of(&channel, GUILD));
    }

    #[test]
    fn a_category_of_another_guild_is_not_a_category_of_this_one() {
        let channel = guild_channel(GUILD + 1, s::ChannelType::Category);
        assert!(
            !is_category_of(&channel, GUILD),
            "a category of another guild is not a fact about this one"
        );
    }

    #[test]
    fn a_plain_channel_is_not_a_category() {
        for kind in [
            s::ChannelType::Text,
            s::ChannelType::Voice,
            s::ChannelType::Stage,
            s::ChannelType::Forum,
            s::ChannelType::News,
        ] {
            let channel = guild_channel(GUILD, kind);
            assert!(
                !is_category_of(&channel, GUILD),
                "a channel of kind {:?} is not a category",
                kind
            );
        }
    }

    // ---- A lookup that may not be made (W8-VR-PRE) ----

    #[test]
    fn a_lookup_of_a_real_id_may_be_made() {
        assert!(may_lookup(GUILD, BOT, VC_CATEGORY));
    }

    #[test]
    fn a_lookup_of_a_zero_id_is_refused() {
        // An id of 0 is not an id: serenity would panic on it, so the lookup is
        // refused before any call is made.
        assert!(!may_lookup(GUILD, BOT, 0), "a zero target id");
        assert!(!may_lookup(0, BOT, VC_CATEGORY), "a zero guild id");
        assert!(!may_lookup(GUILD, 0, VC_CATEGORY), "a zero bot id");
        assert!(!may_lookup(0, 0, 0), "every id zero");
    }

    #[test]
    fn a_zero_id_never_becomes_a_serenity_id() {
        // Serenity panics on an id of 0, so the id is refused before it is turned
        // into a serenity id.
        assert!(channel_id_of(0).is_none(), "a zero id is not an id");
        assert_eq!(
            channel_id_of(VC_CATEGORY).map(|id| id.get()),
            Some(VC_CATEGORY)
        );
    }
}
