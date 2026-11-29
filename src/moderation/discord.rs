//! The serenity adapter of the moderation commands (MO2).
//!
//! Thin by design: it turns Discord calls into the command's traits
//! ([`MemberFacts`](super::command::MemberFacts),
//! [`Actions`](super::command::Actions)) and turns HTTP statuses into the stable
//! codes. It decides nothing: the policy and the command own every decision.
//!
//! The command core is synchronous, so the adapter drives the async serenity calls
//! with the tokio handle of the running bot, the same way
//! [`roles::runtime::drive_blocking`](crate::roles::runtime::drive_blocking) drives
//! the role writes.
//!
//! Nothing here logs an id or a text. The audit-log reason of every call is the fixed
//! string the command passes in (for example `mod ban`); the reason the moderator
//! wrote never leaves the case record.

use std::sync::Arc;

use poise::serenity_prelude as s;

use super::command::{ActionError, Actions, MemberFacts, MemberInfo};

/// Maps an HTTP status to a stable action error.
///
/// 404 means the member (or the ban) is not there, 401 and 403 mean the bot may not
/// do it, anything else is a plain failure.
pub fn classify_status(status: u16) -> ActionError {
    match status {
        404 => ActionError::NotFound,
        401 | 403 => ActionError::Forbidden,
        _ => ActionError::Failed,
    }
}

/// Maps a serenity error to a stable action error.
pub fn classify_error(error: &s::Error) -> ActionError {
    match error {
        s::Error::Http(s::http::HttpError::UnsuccessfulRequest(response)) => {
            classify_status(response.status_code.as_u16())
        }
        _ => ActionError::Failed,
    }
}

/// The serenity side of the moderation commands.
///
/// The cache gives the member facts (roles, the guild owner, the bot's own position);
/// the HTTP client performs the actions.
///
/// The facts come from the cache only: there is no HTTP fallback. A member who is
/// not in the cache has no facts, so the actor is refused with `actor_not_staff` and
/// the target with `target_not_found`. This fails closed, but it means a member who
/// is not cached (a large guild, or a member the bot has not seen yet) cannot be
/// acted on. `roles::runtime::CachedRoleSource` does the same thing with an HTTP
/// fallback for the role list; this adapter does not.
pub struct SerenityModeration {
    /// The HTTP client of the running bot.
    pub http: Arc<s::Http>,
    /// The cache of the running bot.
    pub cache: Arc<s::Cache>,
    /// The tokio handle the async calls are driven with.
    pub handle: tokio::runtime::Handle,
    /// The roles whose holders count as staff.
    pub staff_role_ids: Vec<u64>,
}

impl SerenityModeration {
    /// Builds the adapter.
    pub fn new(
        http: Arc<s::Http>,
        cache: Arc<s::Cache>,
        handle: tokio::runtime::Handle,
        staff_role_ids: Vec<u64>,
    ) -> Self {
        SerenityModeration {
            http,
            cache,
            handle,
            staff_role_ids,
        }
    }

    /// The facts of one member of the cache.
    fn facts_of(&self, guild: u64, id: u64) -> Option<MemberInfo> {
        let guild = self.cache.guild(s::GuildId::new(guild))?;
        let member = guild.members.get(&s::UserId::new(id))?;
        let roles = &guild.roles;
        // The highest role the member holds is the one that counts for the hierarchy.
        let top_role_position = member
            .roles
            .iter()
            .filter_map(|role| roles.get(role))
            .map(|role| i64::from(role.position))
            .max()
            .unwrap_or(0);
        let is_staff = member
            .roles
            .iter()
            .any(|role| self.staff_role_ids.contains(&role.get()));
        Some(MemberInfo {
            id,
            is_staff,
            top_role_position,
            is_owner: id == guild.owner_id.get(),
            is_bot: member.user.bot,
        })
    }
}

impl MemberFacts for SerenityModeration {
    fn actor(&self, guild: u64, id: u64) -> Option<MemberInfo> {
        self.facts_of(guild, id)
    }

    fn target(&self, guild: u64, id: u64) -> Option<MemberInfo> {
        self.facts_of(guild, id)
    }

    fn bot(&self, guild: u64) -> Option<MemberInfo> {
        let bot_id = self.cache.current_user().id.get();
        self.facts_of(guild, bot_id)
    }

    fn guild_owner(&self, guild: u64) -> u64 {
        self.cache
            .guild(s::GuildId::new(guild))
            .map(|guild| guild.owner_id.get())
            .unwrap_or(0)
    }
}

impl Actions for SerenityModeration {
    fn timeout(
        &mut self,
        guild: u64,
        target: u64,
        until: i64,
        audit_reason: &str,
    ) -> Result<(), ActionError> {
        let until = s::model::Timestamp::from_unix_timestamp(until)
            .map_err(|_| ActionError::Failed)?
            .to_rfc3339()
            .ok_or(ActionError::Failed)?;
        let http = Arc::clone(&self.http);
        let handle = self.handle.clone();
        let guild_id = s::GuildId::new(guild);
        let user_id = s::UserId::new(target);
        let builder = s::EditMember::new()
            .disable_communication_until(until)
            .audit_log_reason(audit_reason);
        drive(&handle, async move {
            guild_id
                .edit_member(&*http, user_id, builder)
                .await
                .map(|_| ())
        })
    }

    fn kick(&mut self, guild: u64, target: u64, audit_reason: &str) -> Result<(), ActionError> {
        let http = Arc::clone(&self.http);
        let handle = self.handle.clone();
        let guild_id = s::GuildId::new(guild);
        let user_id = s::UserId::new(target);
        let reason = audit_reason.to_string();
        drive(&handle, async move {
            http.kick_member(guild_id, user_id, Some(&reason)).await
        })
    }

    fn ban(&mut self, guild: u64, target: u64, audit_reason: &str) -> Result<(), ActionError> {
        let http = Arc::clone(&self.http);
        let handle = self.handle.clone();
        let guild_id = s::GuildId::new(guild);
        let user_id = s::UserId::new(target);
        let reason = audit_reason.to_string();
        drive(&handle, async move {
            // 0 days: a ban deletes no message.
            http.ban_user(guild_id, user_id, 0, Some(&reason)).await
        })
    }

    fn unban(&mut self, guild: u64, target: u64, audit_reason: &str) -> Result<(), ActionError> {
        let http = Arc::clone(&self.http);
        let handle = self.handle.clone();
        let guild_id = s::GuildId::new(guild);
        let user_id = s::UserId::new(target);
        let reason = audit_reason.to_string();
        drive(&handle, async move {
            http.remove_ban(guild_id, user_id, Some(&reason)).await
        })
    }
}

/// Drives one serenity call on the blocking thread the command runs on.
///
/// The call is made from a blocking context (the command core is synchronous), so the
/// async future is driven with the bot's own handle. A wrong context is a plain
/// failure; an HTTP status becomes the stable code.
fn drive<F>(handle: &tokio::runtime::Handle, call: F) -> Result<(), ActionError>
where
    F: std::future::Future<Output = Result<(), s::Error>>,
{
    match crate::roles::runtime::drive_blocking(handle, call) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(classify_error(&error)),
        Err(_wrong_context) => Err(ActionError::Failed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::moderation::policy::Action;

    #[test]
    fn the_statuses_map_to_the_stable_codes() {
        assert_eq!(classify_status(404), ActionError::NotFound);
        assert_eq!(classify_status(401), ActionError::Forbidden);
        assert_eq!(classify_status(403), ActionError::Forbidden);
        assert_eq!(classify_status(400), ActionError::Failed);
        assert_eq!(classify_status(429), ActionError::Failed);
        assert_eq!(classify_status(500), ActionError::Failed);
        assert_eq!(classify_status(503), ActionError::Failed);
    }

    #[test]
    fn the_adapter_never_builds_an_audit_reason_of_its_own() {
        // The command owns the audit-log reason and passes it in; the adapter has no
        // table of its own, so there is no second place where a reason text could
        // creep in.
        let reasons = [
            super::super::command::audit_reason(Action::Timeout),
            super::super::command::audit_reason(Action::Kick),
            super::super::command::audit_reason(Action::Ban),
            super::super::command::audit_reason(Action::Unban),
        ];
        for reason in reasons {
            // A fixed string of the shape "mod <word>": no digits, no punctuation and
            // nothing that could carry user text.
            assert!(reason.starts_with("mod "), "{reason}");
            let word = reason.trim_start_matches("mod ");
            assert!(word.chars().all(|c| c.is_ascii_lowercase()), "{reason}");
        }
    }
}
