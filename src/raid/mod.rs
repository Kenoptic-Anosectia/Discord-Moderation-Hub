//! Raid and spam detectors (observe-only, pure policy, Discord-free).
//!
//! [`policy`] is the pure, Discord-free decision core of the M02 raid and spam
//! detectors: given plain join and message facts and a validated
//! [`policy::RaidSettings`], it decides whether something looks like a raid or like
//! spam and returns the findings. It performs no I/O, reads no clock and holds no
//! serenity types: every timestamp and every id is passed in by the caller.
//!
//! Nothing here acts on anyone. The module decides and returns a verdict value; the
//! later AM2 card is the one that alerts staff. There is no enforcement code in this
//! slice at all.
//!
//! Privacy notes:
//! * Message CONTENT is not an input. [`policy::MessageEvent`] has no content field,
//!   only a caller-computed 64-bit hash, so content can neither be read nor stored.
//! * The policy reads no environment variable and no file. The configuration keys are
//!   listed as constants for the wiring card to read.
//! * Findings are stable enum codes. They never carry ids, hashes, names or text.
//!
//! Unwired building block: no production caller exists yet. The wiring card removes
//! this allow once the runtime calls into the policy.
#![allow(dead_code)] // wired by AM2

pub mod policy;
