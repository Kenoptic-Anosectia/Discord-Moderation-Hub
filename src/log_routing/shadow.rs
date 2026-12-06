//! Logger shadow counter (LG-COUNT): counts what the router WOULD do, and nothing else.
//!
//! The pure policy ([`super::policy`]) decides, the mapper ([`super::events`]) maps, and this
//! module only COUNTS the decision: how many events would have been sent and how many were
//! dropped, each under a stable drop-reason code.
//!
//! Rules: no send interface (no writer, sender, HTTP client, serenity type or Discord id);
//! shadow only (in `off` and `live` it observes nothing and emits nothing); the clock is
//! injected (the hour comes in with the call, in unix seconds); one aggregate per hour; and
//! no content (every value is a count or a stable code, so the report can be printed as it is).
//!
//! Unwired building block: no production caller exists yet; a later wiring card removes the
//! allow below.

use std::fmt;

use super::policy::{Decision, DropReason};
use crate::settings::Mode;

/// Seconds in one hour. The hour bucket is `now / 3600`.
pub const SECONDS_PER_HOUR: i64 = 3_600;

/// The output key of the count of events the router would have sent.
///
/// The `OUTPUT_` prefix marks a report key. It is deliberately not `KEY_`: that
/// prefix is reserved for environment settings, which the config drift guard
/// discovers by name.
pub const OUTPUT_WOULD_SEND: &str = "would_send";

/// The output key prefix of the count of events dropped for one reason.
pub const OUTPUT_DROP: &str = "drop";

/// The output key of the hour the aggregate covers.
pub const OUTPUT_HOUR: &str = "hour";

/// The hour bucket a unix timestamp belongs to.
///
/// The bucket is `now / 3600` with rounding toward negative infinity, so two timestamps in the
/// same clock hour always land in the same bucket, and the bucket grows by one every hour.
pub fn hour_bucket(now: i64) -> i64 {
    now.div_euclid(SECONDS_PER_HOUR)
}

/// The index of a drop reason in [`DropReason::ALL`], if it is a known reason.
fn drop_index(reason: DropReason) -> Option<usize> {
    DropReason::ALL.iter().position(|r| *r == reason)
}

/// One counted outcome of one decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The event was dropped for this reason.
    Drop(DropReason),
    /// The event would have been sent.
    WouldSend,
}

impl Outcome {
    /// A stable machine code for the outcome.
    pub fn code(self) -> &'static str {
        match self {
            Self::Drop(reason) => reason.code(),
            Self::WouldSend => OUTPUT_WOULD_SEND,
        }
    }
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// The counts of one hour: one count per stable drop reason plus one would-send count.
///
/// Every accessor returns a number or a stable code: no id, no name and no content is
/// reachable from here.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Counts {
    would_send: u64,
    drops: [u64; DropReason::ALL.len()],
}

impl Counts {
    /// How many events the router would have sent in this hour.
    pub fn would_send(&self) -> u64 {
        self.would_send
    }

    /// How many events were dropped for one reason in this hour.
    pub fn dropped(&self, reason: DropReason) -> u64 {
        match drop_index(reason) {
            Some(index) => self.drops[index],
            None => 0,
        }
    }

    /// The total number of counted decisions in this hour.
    pub fn total(&self) -> u64 {
        self.would_send + self.drops.iter().sum::<u64>()
    }

    /// The counted outcomes in the canonical order: the would-send count first, then every
    /// drop reason that was seen, in the order of [`DropReason::ALL`].
    pub fn outcomes(&self) -> Vec<(Outcome, u64)> {
        let mut out = Vec::new();
        if self.would_send > 0 {
            out.push((Outcome::WouldSend, self.would_send));
        }
        for reason in DropReason::ALL {
            let count = self.dropped(reason);
            if count > 0 {
                out.push((Outcome::Drop(reason), count));
            }
        }
        out
    }
}

/// One hourly aggregate: the output of the counter.
///
/// The aggregate holds a count and stable codes only: no channel id, no user id, no name and
/// no message text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Aggregate {
    /// The hour bucket this aggregate covers.
    pub hour: i64,
    /// The counts of the hour.
    pub counts: Counts,
}

impl Aggregate {
    /// The exact output keys of the aggregate, in the canonical order: `hour`, `would_send` and
    /// one `drop:<reason>` per drop reason that was counted. A reason that was never counted
    /// has no key at all.
    pub fn keys(&self) -> Vec<String> {
        let mut keys = vec![OUTPUT_HOUR.to_string(), OUTPUT_WOULD_SEND.to_string()];
        for (outcome, _) in self.counts.outcomes() {
            if let Outcome::Drop(reason) = outcome {
                keys.push(format!("{OUTPUT_DROP}:{}", reason.code()));
            }
        }
        keys
    }

    /// The value the aggregate holds under one key, or zero for an unknown key.
    pub fn value(&self, key: &str) -> i64 {
        if key == OUTPUT_HOUR {
            return self.hour;
        }
        if key == OUTPUT_WOULD_SEND {
            return i64::try_from(self.counts.would_send()).unwrap_or(i64::MAX);
        }
        for (outcome, count) in self.counts.outcomes() {
            if let Outcome::Drop(reason) = outcome {
                if key == format!("{OUTPUT_DROP}:{}", reason.code()) {
                    return i64::try_from(count).unwrap_or(i64::MAX);
                }
            }
        }
        0
    }
}

impl fmt::Display for Aggregate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The line follows the canonical key order of `keys()`: hour, then would_send, then the
        // drop reasons in the order of `DropReason::ALL`.
        let parts: Vec<String> = self
            .keys()
            .iter()
            .map(|key| format!("{key}={}", self.value(key)))
            .collect();
        f.write_str(&parts.join(" "))
    }
}

/// The shadow counter of the log router.
///
/// The counter observes decisions and, once per hour, hands out the aggregate of the hour that
/// just ended. It runs in `Mode::Shadow` only: in `Mode::Off` and `Mode::Live` it observes
/// nothing and emits nothing, so it can never stand in for the live path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShadowCounter {
    mode: Mode,
    bucket: i64,
    counts: Counts,
    emitted_bucket: Option<i64>,
}

impl ShadowCounter {
    /// A new counter for the given mode.
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            bucket: 0,
            counts: Counts::default(),
            emitted_bucket: None,
        }
    }

    /// The mode the counter runs in.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Whether the counter observes and emits at all.
    pub fn is_active(&self) -> bool {
        self.mode == Mode::Shadow
    }

    /// Counts one decision.
    ///
    /// In `Mode::Off` and `Mode::Live` the decision is ignored: the counter observes nothing
    /// outside shadow mode. The destination of a send is never kept.
    pub fn observe(&mut self, decision: Decision) {
        if !self.is_active() {
            return;
        }
        match decision {
            Decision::Send { .. } => {
                self.counts.would_send = self.counts.would_send.saturating_add(1)
            }
            Decision::Drop(reason) => {
                if let Some(index) = drop_index(reason) {
                    self.counts.drops[index] = self.counts.drops[index].saturating_add(1);
                }
            }
        }
    }

    /// The counts collected so far in the open hour.
    pub fn counts(&self) -> &Counts {
        &self.counts
    }

    /// The aggregate of the hour that ended, if a new hour started.
    ///
    /// The aggregate is emitted at most once per hour bucket: a second call in the same hour
    /// returns `None`, and no aggregate is emitted at all outside shadow mode. The counts of the
    /// emitted hour are reset, so the next aggregate covers the next hour only.
    pub fn aggregate(&mut self, now: i64) -> Option<Aggregate> {
        if !self.is_active() {
            return None;
        }
        let bucket = hour_bucket(now);
        if self.emitted_bucket == Some(bucket) {
            // The hour was already reported: one aggregate per hour, no more.
            return None;
        }
        if self.emitted_bucket.is_none() {
            // The first call opens the window. The hour it lands in is still open, so there is
            // nothing to report yet.
            self.emitted_bucket = Some(bucket);
            self.bucket = bucket;
            return None;
        }
        if bucket == self.bucket {
            return None;
        }
        // A new hour started: report the hour that ended and start a fresh one.
        let aggregate = Aggregate {
            hour: self.bucket,
            counts: std::mem::take(&mut self.counts),
        };
        self.bucket = bucket;
        self.emitted_bucket = Some(bucket);
        Some(aggregate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_routing::events::{EventFacts, EventKind, EventProof};
    use crate::log_routing::policy::{Context, LogEvent, RouteSettings, Tri};

    const NOW: i64 = 1_800_000_000;

    fn settings(mode: &str) -> RouteSettings {
        RouteSettings::from_lookup(|k| match k {
            "LOGROUTE_MODE" => Some(mode.to_string()),
            "LOGROUTE_DEFAULT_CHANNEL_ID" => Some("900".to_string()),
            _ => None,
        })
        .expect("valid settings")
    }

    fn context<'a>() -> Context<'a> {
        Context {
            guild_is_home: Tri::Yes,
            source_channel: Some(100),
            category: Some(200),
            actor: Some(300),
            actor_roles: &[],
            actor_is_bot: Tri::No,
            private_source: Tri::No,
        }
    }

    /// A counter in shadow mode with its hour window already open.
    fn open_counter() -> ShadowCounter {
        let mut counter = ShadowCounter::new(Mode::Shadow);
        assert_eq!(counter.aggregate(NOW), None);
        counter
    }

    /// The aggregate of the hour that ends at `NOW + 3600`.
    fn close_hour(counter: &mut ShadowCounter) -> Aggregate {
        counter
            .aggregate(NOW + SECONDS_PER_HOUR)
            .expect("aggregate at the hour boundary")
    }

    /// A mapped member-ban fixture, with the given ids.
    fn ban_facts(source: u64, category: u64, actor: u64, role: u64) -> EventFacts {
        EventFacts {
            kind: EventKind::MemberBanned,
            guild_is_home: Tri::Yes,
            source_channel: Some(source),
            category: Some(category),
            actor: Some(actor),
            actor_roles: vec![role],
            actor_is_bot: Tri::No,
            private_source: Tri::No,
            message_count: Some(1),
            proof: EventProof::MemberBan,
        }
    }

    // 1. The counter counts what the policy decided, by stable drop reason, and a mapped
    //    fixture reaches it through decide.
    #[test]
    fn counts_are_taken_from_the_policy_decision() {
        let s = settings("shadow");
        let mut counter = ShadowCounter::new(Mode::Shadow);
        counter.observe(super::super::policy::decide(
            &s,
            LogEvent::MemberBan,
            &context(),
        ));
        counter.observe(super::super::policy::decide(
            &s,
            LogEvent::MemberJoin,
            &context(),
        ));
        let foreign = Context {
            guild_is_home: Tri::No,
            ..context()
        };
        counter.observe(super::super::policy::decide(
            &s,
            LogEvent::MemberBan,
            &foreign,
        ));
        let private = Context {
            private_source: Tri::Yes,
            ..context()
        };
        counter.observe(super::super::policy::decide(
            &s,
            LogEvent::MemberBan,
            &private,
        ));

        assert_eq!(counter.counts().would_send(), 2);
        assert_eq!(counter.counts().dropped(DropReason::ForeignGuild), 1);
        assert_eq!(counter.counts().dropped(DropReason::PrivateSource), 1);
        assert_eq!(counter.counts().total(), 4);

        // A mapped fixture drives the same path.
        let mut mapped_counter = ShadowCounter::new(Mode::Shadow);
        let facts = ban_facts(100, 200, 300, 400);
        let mapped = crate::log_routing::events::map(&facts);
        let ctx = mapped.context().expect("fixture maps");
        mapped_counter.observe(super::super::policy::decide(&s, LogEvent::MemberBan, &ctx));
        assert_eq!(mapped_counter.counts().would_send(), 1);
        assert_eq!(mapped_counter.counts().total(), 1);
    }

    // 2. Off and live observe and emit nothing, at any hour.
    #[test]
    fn off_and_live_observe_and_emit_nothing() {
        for mode in [Mode::Off, Mode::Live] {
            let mut counter = ShadowCounter::new(mode);
            assert!(!counter.is_active());
            counter.observe(Decision::Send {
                channel: 900,
                shadow: false,
            });
            counter.observe(Decision::Drop(DropReason::ForeignGuild));
            assert_eq!(counter.counts().total(), 0);
            assert_eq!(counter.aggregate(NOW), None);
            assert_eq!(counter.aggregate(NOW + SECONDS_PER_HOUR), None);
            assert_eq!(counter.aggregate(NOW + 10 * SECONDS_PER_HOUR), None);
        }
    }

    // 3. One aggregate per hour, and the counts of an emitted hour are reset.
    #[test]
    fn one_aggregate_per_hour_is_emitted() {
        let mut counter = ShadowCounter::new(Mode::Shadow);
        counter.observe(Decision::Send {
            channel: 900,
            shadow: true,
        });
        // The first call opens the window and reports nothing; the same hour reports nothing.
        assert_eq!(counter.aggregate(NOW), None);
        assert_eq!(counter.aggregate(NOW + 60), None);
        assert_eq!(counter.aggregate(NOW + SECONDS_PER_HOUR - 1), None);

        let aggregate = counter
            .aggregate(NOW + SECONDS_PER_HOUR)
            .expect("aggregate at the hour boundary");
        assert_eq!(aggregate.hour, hour_bucket(NOW));
        assert_eq!(aggregate.counts.would_send(), 1);
        // And only once per hour.
        assert_eq!(counter.aggregate(NOW + SECONDS_PER_HOUR + 1), None);
        assert_eq!(counter.aggregate(NOW + SECONDS_PER_HOUR + 100), None);

        // The next hour starts empty.
        counter.observe(Decision::Drop(DropReason::IgnoredChannel));
        let second = counter
            .aggregate(NOW + 2 * SECONDS_PER_HOUR)
            .expect("second aggregate");
        assert_eq!(second.counts.would_send(), 0);
        assert_eq!(second.counts.dropped(DropReason::IgnoredChannel), 1);
        assert_eq!(second.counts.total(), 1);
    }

    // 4. Every drop reason is counted under its own key, and the codes are unique.
    #[test]
    fn every_drop_reason_is_counted_under_its_own_key() {
        let mut counter = open_counter();
        for reason in DropReason::ALL {
            counter.observe(Decision::Drop(reason));
        }
        counter.observe(Decision::Send {
            channel: 900,
            shadow: true,
        });
        let aggregate = close_hour(&mut counter);
        let mut seen: Vec<&str> = Vec::new();
        for reason in DropReason::ALL {
            let code = reason.code();
            assert!(!code.is_empty());
            assert!(!seen.contains(&code), "duplicate code {code}");
            seen.push(code);
            assert_eq!(
                aggregate.counts.dropped(reason),
                1,
                "reason {}",
                reason.code()
            );
            assert!(
                aggregate
                    .keys()
                    .contains(&format!("drop:{}", reason.code())),
                "reason {} has no key",
                reason.code()
            );
        }
        assert_eq!(seen.len(), DropReason::ALL.len());
        assert_eq!(aggregate.counts.would_send(), 1);
        assert_eq!(aggregate.counts.total(), DropReason::ALL.len() as u64 + 1);
        // 12 drop keys + hour + would_send.
        assert_eq!(aggregate.keys().len(), DropReason::ALL.len() + 2);
    }

    // 5. The exact output keys.
    #[test]
    fn the_aggregate_has_exactly_the_expected_keys() {
        let mut counter = open_counter();
        counter.observe(Decision::Send {
            channel: 900,
            shadow: true,
        });
        counter.observe(Decision::Send {
            channel: 901,
            shadow: true,
        });
        counter.observe(Decision::Drop(DropReason::ForeignGuild));
        counter.observe(Decision::Drop(DropReason::ForeignGuild));
        counter.observe(Decision::Drop(DropReason::IgnoredBot));
        let aggregate = close_hour(&mut counter);
        assert_eq!(
            aggregate.keys(),
            vec![
                "hour".to_string(),
                "would_send".to_string(),
                "drop:foreign_guild".to_string(),
                "drop:ignored_bot".to_string(),
            ]
        );
        assert_eq!(aggregate.value("would_send"), 2);
        assert_eq!(aggregate.value("drop:foreign_guild"), 2);
        assert_eq!(aggregate.value("drop:ignored_bot"), 1);
        assert_eq!(aggregate.value("hour"), hour_bucket(NOW));
        assert_eq!(aggregate.value("drop:never_seen"), 0);

        // An empty hour has only the two base keys.
        let mut empty = open_counter();
        let empty = close_hour(&mut empty);
        assert_eq!(
            empty.keys(),
            vec!["hour".to_string(), "would_send".to_string()]
        );
    }

    // 6. The emitted line: the canonical key order, as key=value pairs.
    #[test]
    fn the_emitted_line_is_key_equals_value_pairs() {
        let mut counter = open_counter();
        counter.observe(Decision::Send {
            channel: 900,
            shadow: true,
        });
        counter.observe(Decision::Drop(DropReason::ForeignGuild));
        let aggregate = close_hour(&mut counter);
        let line = format!("{aggregate}");
        assert_eq!(
            line,
            format!(
                "hour={} would_send=1 drop:foreign_guild=1",
                hour_bucket(NOW)
            ),
            "line was {line}"
        );
        let parts: Vec<&str> = line.split(' ').collect();
        let expected: Vec<String> = aggregate
            .keys()
            .iter()
            .map(|key| format!("{key}={}", aggregate.value(key)))
            .collect();
        let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
        assert_eq!(parts, expected, "line was {line}");
    }

    // 7. Sentinel: no id, name or content in Debug, Display or the emitted line, and the
    //    counter keeps no destination.
    #[test]
    fn debug_display_and_line_never_leak_ids_names_or_content() {
        let mut counter = open_counter();
        let s = settings("shadow");
        let facts = ban_facts(
            111222333444555,
            222333444555666,
            333444555666777,
            444555666777888,
        );
        let mapped = crate::log_routing::events::map(&facts);
        let ctx = mapped.context().expect("fixture maps");
        counter.observe(super::super::policy::decide(&s, LogEvent::MemberBan, &ctx));
        let aggregate = close_hour(&mut counter);

        let sentinels = [
            "111222333444555",
            "222333444555666",
            "333444555666777",
            "444555666777888",
            "900",
            "SECRET_MESSAGE_TEXT",
            "SECRET_USER_NAME",
            "SECRET_CHANNEL_NAME",
        ];
        for rendered in [
            format!("{counter:?}"),
            format!("{aggregate:?}"),
            format!("{aggregate}"),
            format!("{}", Outcome::WouldSend),
            format!("{:?}", Outcome::Drop(DropReason::IgnoredBot)),
        ] {
            for sentinel in sentinels {
                assert!(
                    !rendered.contains(sentinel),
                    "sentinel {sentinel} leaked in {rendered}"
                );
            }
        }

        // Two sends to different channels are counted the same way: the destination
        // of a send is never kept, so the counter cannot act as a routing table.
        let mut a = open_counter();
        let mut b = open_counter();
        a.observe(Decision::Send {
            channel: 111,
            shadow: true,
        });
        b.observe(Decision::Send {
            channel: 987_654_321,
            shadow: true,
        });
        assert_eq!(a.counts(), b.counts());
        assert_eq!(a.counts().would_send(), 1);
    }

    // 8. Determinism, totality and the hour bucket.
    #[test]
    fn counting_is_deterministic_and_total() {
        let mut a = ShadowCounter::new(Mode::Shadow);
        let mut b = ShadowCounter::new(Mode::Shadow);
        let decisions = [
            Decision::Send {
                channel: 1,
                shadow: true,
            },
            Decision::Drop(DropReason::ModeOff),
            Decision::Drop(DropReason::NoDestination),
            Decision::Send {
                channel: 2,
                shadow: true,
            },
        ];
        for d in decisions {
            a.observe(d);
            b.observe(d);
        }
        assert_eq!(a, b);
        assert_eq!(a.counts().total(), 4);

        assert_eq!(hour_bucket(0), 0);
        assert_eq!(hour_bucket(SECONDS_PER_HOUR - 1), 0);
        assert_eq!(hour_bucket(SECONDS_PER_HOUR), 1);
        assert_eq!(hour_bucket(-1), -1);
        assert_eq!(hour_bucket(-SECONDS_PER_HOUR), -1);
        assert_eq!(hour_bucket(NOW), NOW / SECONDS_PER_HOUR);
    }
}
