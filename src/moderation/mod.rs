//! Moderation case record and the rules about who may act on whom
//! (`docs/verification/MODERATION-CASES.md`).
//!
//! [`policy`] is the pure decision core: it says whether an actor may take an action
//! against a target, and refuses with a stable code otherwise. [`repository`] stores the
//! case record in the `mod_cases` table of the shared core database.
//!
//! Neither part takes any action: no slash command, no Discord call, no wiring yet.
// Unwired MO1 building block: no production caller exists yet. Wiring card W5 (moderation,
// with the MO2 commands) removes this allow once the commands call the policy and repository.
#![allow(dead_code)]

pub mod command;
pub mod config;
pub mod discord;
pub mod escalation;
pub mod policy;
pub mod repository;
