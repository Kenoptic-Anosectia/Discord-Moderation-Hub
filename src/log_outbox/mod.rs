//! Audit-log outbox policy and configuration for the future retry queue (AL1b).
//! This module does not access Discord, SQLite, the environment, or the clock.

#![allow(dead_code)]

pub mod config;
pub mod policy;
