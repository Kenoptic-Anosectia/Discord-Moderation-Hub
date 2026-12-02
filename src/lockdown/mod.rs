//! Lockdown (pure policy, Discord-free): manual and auto lockdown plans with exact restore.
//!
//! [`policy`] decides which channels to lock, when a lock expires and what to restore. It
//! performs no I/O, reads no clock and holds no serenity types. A later runtime card applies
//! the returned actions through Discord.
//!
//! Unwired building block: no production caller exists yet; a later card removes the allow.
#![allow(dead_code)] // wired by a later card

pub mod policy;
