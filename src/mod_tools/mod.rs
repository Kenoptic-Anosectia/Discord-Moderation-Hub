//! Moderation tools decision core (pure policy, Discord-free, MO3a).
//!
//! [`policy`] decides a purge plan, an infractions page, a reason edit, an export shape and
//! a moderator activity summary from caller-supplied facts. It performs no I/O, reads no
//! clock and holds no serenity types (`docs/verification/MOD-TOOLS-POLICY.md`).
//!
//! Unwired building block: no production caller exists yet; a later card removes the allow.
#![allow(dead_code, reason = "wired by a later card")]

pub mod policy;
pub mod scoped_summary;
