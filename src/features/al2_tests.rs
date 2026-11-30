use crate::log_outbox::policy::EnqueueScope;
use crate::log_outbox::runtime::{EnqueueRequest, LogPayload};
use crate::log_outbox::store::{LogRow, NewLogRow};

const GUILD: u64 = 910_921_932;
const CHANNEL: u64 = 940_951_962;
const TEXT: &str = "al2-private-sentinel";

fn assert_redacted(value: impl std::fmt::Debug) {
    for rendered in [format!("{value:?}"), format!("{value:#?}")] {
        assert!(!rendered.contains(&GUILD.to_string()), "guild leaked");
        assert!(!rendered.contains(&CHANNEL.to_string()), "channel leaked");
        assert!(!rendered.contains(TEXT), "text leaked");
    }
}

#[test]
fn enqueue_request_debug_redacts() {
    assert_redacted(EnqueueRequest {
        guild: GUILD,
        channel: CHANNEL,
        payload: TEXT,
        scope: EnqueueScope::Guild,
        excluded: false,
    });
}

#[test]
fn new_log_row_debug_redacts() {
    assert_redacted(NewLogRow {
        guild: GUILD,
        channel: CHANNEL,
        payload: TEXT,
        created_at: 0,
        next_at: 0,
        scope: EnqueueScope::Guild,
        excluded: false,
        max_rows: 10,
        max_payload_bytes: 100,
    });
}

#[test]
fn log_payload_debug_redacts() {
    assert_redacted(LogPayload {
        channel: CHANNEL,
        text: TEXT.into(),
    });
}

#[test]
fn log_row_debug_redacts() {
    assert_redacted(LogRow {
        id: 1,
        guild: GUILD,
        channel: CHANNEL,
        payload: TEXT.into(),
        created_at: 0,
        attempts: 0,
        next_at: 0,
        state: "pending".into(),
    });
}
