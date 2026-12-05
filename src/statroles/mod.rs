//! Statroles: roles given or removed from activity over a time window (pure policy).
//!
//! [`policy`] is the Discord-free decision core: from caller-supplied member facts it plans
//! which activity roles to grant and which to remove. It performs no I/O, reads no clock,
//! stores nothing and holds no serenity types; `now` and every id are passed in.
//!
//! Unwired building block: no production caller exists yet; a later card removes the allow.
#![allow(dead_code)] // wired by a later card

pub mod policy;
