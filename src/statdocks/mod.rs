//! Statdocks: voice-channel-name counters (pure policy).
//!
//! [`policy`] is the Discord-free decision core of the statdocks feature: it decides
//! which voice channel names should change, what those names may look like and how
//! often a rename may happen. It performs no I/O, reads no clock and holds no serenity
//! types; `now` and every id are passed in by the caller.
//!
//! [`shadow`] is the dry-run adapter on top of that decision core: it simulates the
//! renames the feature would make, in its own memory, and returns redacted counts.
//! It reaches no Discord endpoint and never renames a channel.
//!
//! Unwired building block: no production caller exists yet. The wiring card removes
//! this allow once the runtime calls into the policy.
#![allow(dead_code)] // wired by a later card

pub mod policy;
pub mod runtime;
pub mod shadow;
