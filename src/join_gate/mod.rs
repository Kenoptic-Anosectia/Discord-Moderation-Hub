//! Join gate (pure policy, Discord-free): per-filter decisions for new members and added bots.
//!
//! [`policy`] turns plain facts about a joining account and a validated settings value into
//! one [`policy::Decision`]. It performs no I/O, reads no clock and holds no serenity types.
//!
//! Unwired building block: no production caller exists yet; a later wiring card removes the
//! allow below.
#![allow(dead_code)] // wired by a later card

pub mod policy;
