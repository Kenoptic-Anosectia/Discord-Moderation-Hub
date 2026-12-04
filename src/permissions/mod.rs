//! Permission model (pure policy, Discord-free): ranks, per-command permits and
//! per-type exemptions.
//!
//! [`policy`] decides, from plain facts about one actor and one command, whether the
//! actor may run the command, and whether one actor is exempt from one automatic
//! system. It performs no I/O, reads no clock and holds no serenity types.
//!
//! Unwired building block: no production caller exists yet; a later wiring card removes
//! the allow below.
#![allow(dead_code)] // wired by a later card

pub mod policy;
