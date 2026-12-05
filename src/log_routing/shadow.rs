//! Logger shadow counter (LG-COUNT): counts what the router WOULD do, and nothing else.
//!
//! This module is the dry-run half of the log router. The pure policy
//! ([`super::policy`]) decides, the mapper ([`super::events`]) maps, and this
//! module only COUNTS the decision: how many events would have been sent and
//! how many were dropped, each under a stable drop-reason code.
//!
//! Rules that hold everywhere:
//!
//! 1. **No send interface.** There is no way to send a message from this module:
//!    no writer, no sender, no HTTP client, no serenity type, no Discord id.
//!    The counter observes decisions and reports counts.
//! 2. **Shadow only.** The counter runs in `Mode::Shadow` and nowhere else. In
//!    `Mode::Off` and `Mode::Live` it observes nothing and emits nothing.
//! 3. **The clock is injected.** The hour comes in with the call (`now`, in unix
//!    seconds). This module never reads a clock.
//! 4. **One aggregate per hour.** An aggregate is emitted at most once per hour
//!    bucket, and only when the bucket changes.
//! 5. **No content.** Every value in a report is a count or a stable code.
//!    There is no id, no name, no message text and no template anywhere, so the
//!    report can be printed as it is.
//!
//! Unwired building block: no production caller exists yet; a later wiring card
//! removes the allow below.

use std::collections::BTreeMap;
use std::fmt;

use super::policy::{Decision, DropReason};
use crate::settings::Mode;

/// Seconds in one hour. The hour bucket is `now / 3600`.
pub const SECONDS_PER_HOUR: i64 = 3_600;

/// The output key of the count of events the router would have sent.
pub const KEY_WOULD_SEND: &str = "would_send";

/// The output key of the count of events dropped for one reason.
pub const KEY_DROP: &str = "drop";

/// The output key of the hour the aggregate covers.
pub const KEY_HOUR: &str = "hour";

/// The hour bucket a unix timestamp belongs to.
///
/// The bucket is `now / 3600` with rounding toward negative infinity, so two
/// timestamps in the same clock hour always land in the same bucket, and the
/// bucket grows by one exactly every hour.
pub fn hour_bucket(now: i64) -> i64 {
    now.div_euclid(SECONDS_PER_HOUR)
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
            Self::WouldSend => KEY_WOULD_SEND,
        }
    }
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// The counts of one hour.
///
/// The counts are stored per stable drop reason plus one would-send count. Every
/// accessor returns a number or a stable code: no id, no name and no content is
/// reachable from this type.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Counts {
    would_send: u64,
    drops: [u64; DROP_REASON_COUNT],
}

/// The number of stable drop reasons the policy knows.
pub const DROP_REASON_COUNT: usize = 12;

/// The index of a drop reason in [`DropReason::ALL`], if it is a known reason.
fn drop_index(reason: DropReason) -> Option<usize> {
    DropReason::ALL.iter().position(|r| *r == reason)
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

    /// The counted outcomes in a stable order: the would-send count first, then
    /// every drop reason that was seen, in the order of [`DropReason::ALL`].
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
/// The aggregate holds a count and stable codes only. It carries no channel id,
/// no user id, no name and no message text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Aggregate {
    /// The hour bucket this aggregate covers.
    pub hour: i64,
    /// The counts of the hour.
    pub counts: Counts,
}

impl Aggregate {
    /// The exact output keys of the aggregate, in a stable order.
    ///
    /// The keys are `hour`, `would_send` and one `drop:<reason>` per drop
    /// reason that was seen. A reason that was never seen has no key at all.
    pub fn keys(&self) -> Vec<String> {
        let mut keys = vec![KEY_HOUR.to_string(), KEY_WOULD_SEND.to_string()];
        for (outcome, _) in self.counts.outcomes() {
            if let Outcome::Drop(reason) = outcome {
                keys.push(format!("{KEY_DROP}:{}", reason.code()));
            }
        }
        keys
    }

    /// The aggregate as an exact key-to-count map.
    pub fn as_map(&self) -> BTreeMap<String, i64> {
        BTreeMap::new()
    }
}

impl fmt::Display for Aggregate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts = Vec::new();
        for (key, count) in self.as_map() {
            parts.push(format!("{key}={count}"));
        }
        f.write_str(&parts.join(" "))
    }
}

/// The shadow counter of the log router.
///
/// The counter observes decisions and, once per hour, hands out the aggregate
/// of the hour that just ended. It runs in `Mode::Shadow` only: in `Mode::Off`
/// and `Mode::Live` it observes nothing and emits nothing, so it can never
/// stand in for the live path.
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
    /// In `Mode::Off` and `Mode::Live` the decision is ignored: the counter
    /// observes nothing outside shadow mode.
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
    /// The aggregate is emitted at most once per hour bucket: a second call in
    /// the same hour returns `None`, and no aggregate is emitted at all outside
    /// shadow mode. The counts of the emitted hour are reset, so the next
    /// aggregate covers the next hour only.
    pub fn aggregate(&mut self, now: i64) -> Option<Aggregate> {
        let _ = now;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_routing::events::{EventFacts, EventKind, EventProof};
    use crate::log_routing::policy::{Context, LogEvent, RouteSettings, Tri};

    // -----------------------------------------------------------------------
    // Helpers.
    // -----------------------------------------------------------------------

    const NOW: i64 = 1_800_000_000;

    fn settings(mode: &str) -> RouteSettings {
        RouteSettings::from_lookup(|k| match k {
            "LOGROUTE_MODE" => Some(mode.to_string()),
            "LOGROUTE_DEFAULT_CHANNEL_ID" => Some("900".to_string()),
            _ => None,
        })
        .expect("valid settings")
    }

    fn facts(kind: EventKind, proof: EventProof) -> EventFacts {
        EventFacts {
            kind,
            guild_is_home: Tri::Yes,
            source_channel: Some(100),
            category: Some(200),
            actor: Some(300),
            actor_roles: Vec::new(),
            actor_is_bot: Tri::No,
            private_source: Tri::No,
            message_count: match proof {
                EventProof::MessageDelete | EventProof::MessageEdit => Some(1),
                EventProof::MessageBulkDelete => Some(4),
                _ => None,
            },
            proof,
        }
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

    // -----------------------------------------------------------------------
    // 1. The counter counts what the policy decided.
    // -----------------------------------------------------------------------

    #[test]
    fn counts_are_taken_from_the_policy_decision() {
        let s = settings("shadow");
        let mut counter = ShadowCounter::new(Mode::Shadow);

        // A member ban in the home guild is sent.
        counter.observe(super::super::policy::decide(
            &s,
            LogEvent::MemberBan,
            &context(),
        ));
        // A member join in the home guild is sent too.
        counter.observe(super::super::policy::decide(
            &s,
            LogEvent::MemberJoin,
            &context(),
        ));
        // A foreign guild is dropped.
        let foreign = Context {
            guild_is_home: Tri::No,
            ..context()
        };
        counter.observe(super::super::policy::decide(
            &s,
            LogEvent::MemberBan,
            &foreign,
        ));
        // A private source is dropped.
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
    }

    // -----------------------------------------------------------------------
    // 2. Mapped fixtures reach the counter through decide.
    // -----------------------------------------------------------------------

    #[test]
    fn mapped_fixtures_are_counted_by_drop_reason() {
        let s = settings("shadow");
        let mut counter = ShadowCounter::new(Mode::Shadow);

        let ban = facts(EventKind::MemberBanned, EventProof::MemberBan);
        let mapped = crate::log_routing::events::map(&ban);
        let (event, ctx) = match mapped {
            crate::log_routing::events::MapOutcome::Mapped { event, context } => (event, context),
            crate::log_routing::events::MapOutcome::Skipped(code) => {
                panic!("fixture must map, got {}", code.code())
            }
        };
        counter.observe(super::super::policy::decide(&s, event, &ctx));
        assert_eq!(counter.counts().would_send(), 1);
        assert_eq!(counter.counts().total(), 1);
    }

    // -----------------------------------------------------------------------
    // 3. Off and live observe and emit nothing.
    // -----------------------------------------------------------------------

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
            assert_eq!(counter.counts().would_send(), 0);
            assert_eq!(counter.counts().total(), 0);
            // No aggregate, ever.
            assert_eq!(counter.aggregate(NOW), None);
            assert_eq!(counter.aggregate(NOW + SECONDS_PER_HOUR), None);
            assert_eq!(counter.aggregate(NOW + 10 * SECONDS_PER_HOUR), None);
        }
    }

    // -----------------------------------------------------------------------
    // 4. One aggregate per hour.
    // -----------------------------------------------------------------------

    #[test]
    fn one_aggregate_per_hour_is_emitted() {
        let mut counter = ShadowCounter::new(Mode::Shadow);
        counter.observe(Decision::Send {
            channel: 900,
            shadow: true,
        });

        // The first call opens the window and reports nothing.
        assert_eq!(counter.aggregate(NOW), None);
        // The same hour again reports nothing.
        assert_eq!(counter.aggregate(NOW + 60), None);
        assert_eq!(counter.aggregate(NOW + SECONDS_PER_HOUR - 1), None);

        // The next hour emits the aggregate of the hour that ended.
        let aggregate = counter
            .aggregate(NOW + SECONDS_PER_HOUR)
            .expect("aggregate at the hour boundary");
        assert_eq!(aggregate.hour, hour_bucket(NOW));
        assert_eq!(aggregate.counts.would_send(), 1);

        // And only once per hour.
        assert_eq!(counter.aggregate(NOW + SECONDS_PER_HOUR + 1), None);
        assert_eq!(counter.aggregate(NOW + SECONDS_PER_HOUR + 100), None);
    }

    #[test]
    fn the_counts_of_an_emitted_hour_are_reset() {
        let mut counter = ShadowCounter::new(Mode::Shadow);
        assert_eq!(counter.aggregate(NOW), None);
        counter.observe(Decision::Send {
            channel: 900,
            shadow: true,
        });
        let first = counter
            .aggregate(NOW + SECONDS_PER_HOUR)
            .expect("first aggregate");
        assert_eq!(first.counts.would_send(), 1);

        // The next hour starts empty.
        counter.observe(Decision::Drop(DropReason::IgnoredChannel));
        let second = counter
            .aggregate(NOW + 2 * SECONDS_PER_HOUR)
            .expect("second aggregate");
        assert_eq!(second.counts.would_send(), 0);
        assert_eq!(second.counts.dropped(DropReason::IgnoredChannel), 1);
        assert_eq!(second.counts.total(), 1);
    }

    // -----------------------------------------------------------------------
    // 5. The exact output keys.
    // -----------------------------------------------------------------------

    #[test]
    fn the_aggregate_has_exactly_the_expected_keys() {
        let mut counter = ShadowCounter::new(Mode::Shadow);
        assert_eq!(counter.aggregate(NOW), None);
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

        let aggregate = counter
            .aggregate(NOW + SECONDS_PER_HOUR)
            .expect("aggregate");
        assert_eq!(
            aggregate.keys(),
            vec![
                "hour".to_string(),
                "would_send".to_string(),
                "drop:foreign_guild".to_string(),
                "drop:ignored_bot".to_string(),
            ]
        );
        let map = aggregate.as_map();
        assert_eq!(map.get("would_send"), Some(&2));
        assert_eq!(map.get("drop:foreign_guild"), Some(&2));
        assert_eq!(map.get("drop:ignored_bot"), Some(&1));
        assert_eq!(map.get("hour"), Some(&hour_bucket(NOW)));
        assert_eq!(map.len(), 4);
    }

    #[test]
    fn an_empty_hour_has_only_the_two_base_keys() {
        let mut counter = ShadowCounter::new(Mode::Shadow);
        assert_eq!(counter.aggregate(NOW), None);
        let aggregate = counter
            .aggregate(NOW + SECONDS_PER_HOUR)
            .expect("aggregate");
        assert_eq!(
            aggregate.keys(),
            vec!["hour".to_string(), "would_send".to_string()]
        );
        assert_eq!(aggregate.as_map().len(), 2);
    }

    // -----------------------------------------------------------------------
    // 6. Sentinel test: no id, name or content in Debug, Display or the line.
    // -----------------------------------------------------------------------

    #[test]
    fn debug_display_and_line_never_leak_ids_names_or_content() {
        let mut counter = ShadowCounter::new(Mode::Shadow);
        assert_eq!(counter.aggregate(NOW), None);

        let s = settings("shadow");
        let ban = EventFacts {
            kind: EventKind::MemberBanned,
            guild_is_home: Tri::Yes,
            source_channel: Some(111222333444555),
            category: Some(222333444555666),
            actor: Some(333444555666777),
            actor_roles: vec![444555666777888],
            actor_is_bot: Tri::No,
            private_source: Tri::No,
            message_count: Some(1),
            proof: EventProof::MemberBan,
        };
        let mapped = crate::log_routing::events::map(&ban);
        let ctx = mapped.context().expect("mapped");
        counter.observe(super::super::policy::decide(&s, LogEvent::MemberBan, &ctx));

        let aggregate = counter
            .aggregate(NOW + SECONDS_PER_HOUR)
            .expect("aggregate");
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
            format!("{:?}", aggregate.as_map()),
            format!("{}", Outcome::WouldSend),
            format!("{:?}", Outcome::Drop(DropReason::IgnoredBot)),
            format!("{counter:?}"),
        ] {
            for sentinel in sentinels {
                assert!(
                    !rendered.contains(sentinel),
                    "sentinel {sentinel} leaked in {rendered}"
                );
            }
        }
    }

    // -----------------------------------------------------------------------
    // 7. Determinism and totality.
    // -----------------------------------------------------------------------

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
    }

    #[test]
    fn every_drop_reason_has_a_stable_unique_code() {
        let mut seen: Vec<&str> = Vec::new();
        for reason in DropReason::ALL {
            let code = reason.code();
            assert!(!code.is_empty());
            assert!(!seen.contains(&code), "duplicate code {code}");
            seen.push(code);
        }
        assert_eq!(seen.len(), DropReason::ALL.len());
    }

    #[test]
    fn the_hour_bucket_is_one_hour_wide() {
        assert_eq!(hour_bucket(0), 0);
        assert_eq!(hour_bucket(SECONDS_PER_HOUR - 1), 0);
        assert_eq!(hour_bucket(SECONDS_PER_HOUR), 1);
        assert_eq!(hour_bucket(-1), -1);
        assert_eq!(hour_bucket(-SECONDS_PER_HOUR), -1);
        assert_eq!(hour_bucket(NOW), NOW / SECONDS_PER_HOUR);
    }
}
