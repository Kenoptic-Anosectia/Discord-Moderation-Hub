//! Audit-log outbox policy, configuration, store, runtime and Discord adapter.
//!
//! AL1a (the policy and the configuration) is Discord-free. AL1b adds the I/O around
//! it: the SQLite store, the runtime over traits and the serenity sender. The module
//! does not access the environment on its own; the caller passes a lookup closure.

#![allow(dead_code)]

pub mod config;
pub mod discord;
pub mod policy;
pub mod runtime;
pub mod store;
pub mod wiring;
pub use runtime::JOB_KINDS;
