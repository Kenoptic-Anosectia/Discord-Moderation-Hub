//! Suggestion decision core (pure policy, Discord-free).
//!
//! [`policy`] turns plain text, votes and staff facts into drafts and state
//! changes. It performs no I/O, reads no clock and holds no serenity types.
//!
//! Unwired building block: no production caller exists yet; a later wiring card
//! removes the allow below.
#![allow(dead_code)] // wired by a later card

pub mod policy;
