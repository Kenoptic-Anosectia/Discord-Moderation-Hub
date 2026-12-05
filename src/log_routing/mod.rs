//! Log routing policy (pure, Discord-free): per-event destinations, presets, ignore lists,
//! and per-event switches.
//!
//! [`policy`] turns a validated [`policy::RouteSettings`], a [`policy::LogEvent`], and plain
//! event [`policy::Context`] into one [`policy::Decision`]. It performs no I/O, reads no clock,
//! and holds no serenity types.
//!
//! Unwired building block: no production caller exists yet; a later wiring card removes the
//! allow below.
#![allow(dead_code)] // wired by a later card

pub mod events;
pub mod extended;
pub mod policy;
pub mod shadow;
