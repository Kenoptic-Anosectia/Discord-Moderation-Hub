//! Audit-log outbox: pure policy and configuration.
//!
//! This module provides the decision logic and configuration parsing for the
//! persisted retry queue that replaces the 26 discarded `let _ = log_to_channel(...)` calls
//! in `src/main.rs` (audit finding CARD-010).
//!
//! - `policy` — pure functions: truncation, backoff, failure classification, expiry, row caps.
//! - `config` — parsing of the `LOG_OUTBOX_*` environment keys.
//!
//! Nothing here touches Discord, SQLite or the system clock. All functions are pure and
//! testable offline. The retry queue card (AL1b) will call these functions.

#![allow(dead_code)]

pub mod config;
pub mod policy;
