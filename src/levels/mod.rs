//! XP and level policy for the levels feature (pure, Discord-free).
//!
//! [`policy`] is the pure decision core of the optional levels feature: it turns a
//! configured curve into level thresholds, awards XP for a message under a cooldown, and
//! plans which reward roles a member should hold after a level change. It performs no
//! I/O, reads no clock and holds no serenity types; time, randomness and every id are
//! passed in by the caller.
//!
//! Unwired building block: no production caller exists yet. Wiring card W5 removes this
//! allow once the runtime calls into the policy.
#![allow(dead_code)]

pub mod command;
pub mod config;
pub mod discord;
pub mod policy;
pub mod repository;
pub mod retention;
pub mod runtime;
