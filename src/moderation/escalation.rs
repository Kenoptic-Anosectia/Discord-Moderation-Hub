//! Pure warn-escalation advisor: recommends the highest ladder rung a member reached.
//!
//! An ADVISOR, never an executor: it computes and recommends, it applies nothing. There
//! is no kick, no ban and no timeout action in this type system: `kick_review` and
//! `ban_review` name a staff review, not an outcome.
//!
//! No serenity type, no clock read, no I/O and no randomness: time is an injected `i64`
//! of unix seconds and the settings come from a lookup closure.
#![allow(dead_code)] // wired by a later card

use std::fmt;

use crate::moderation::policy::Action;
use crate::settings::{parse_mode, Mode};

pub const KEY_MODE: &str = "MODESC_MODE";
pub const KEY_LADDER: &str = "MODESC_LADDER";

/// Most rungs one ladder may hold.
pub const MAX_RUNGS: usize = 6;
/// Most cases one advice call looks at; the rest are counted, never used.
pub const MAX_CASES: usize = 1_000;
/// Fewest window a rung may name, in days.
pub const MIN_WINDOW_DAYS: u32 = 1;
/// Most window a rung may name, in days.
pub const MAX_WINDOW_DAYS: u32 = 365;
/// Seconds in one day.
pub const SECONDS_PER_DAY: i64 = 86_400;
/// The longest timeout Discord accepts, in seconds (28 days).
pub const MAX_TIMEOUT_SECS: u32 = 2_419_200;

/// Why a ladder was refused. The KEY only, never the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigError(pub &'static str);

impl ConfigError {
    /// The setting key that was refused.
    pub fn key(self) -> &'static str {
        self.0
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for ConfigError {}

/// What one rung recommends. There is deliberately no `Kick` and no `Ban` variant.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Record a note for the staff log.
    Note,
    /// Recommend a timeout of this many seconds (the runtime applies it, not this module).
    Timeout(u64),
    /// Recommend that staff review a kick.
    KickReview,
    /// Recommend that staff review a ban.
    BanReview,
}

impl Step {
    /// Every step, in declaration order. A new variant must be added here too: the
    /// code table test compares this list with the pinned codes.
    pub const ALL: [Step; 4] = [
        Step::Note,
        Step::Timeout(600),
        Step::KickReview,
        Step::BanReview,
    ];

    /// The stable lower-case code of this step.
    pub fn code(&self) -> &'static str {
        match self {
            Step::Note => "note",
            Step::Timeout(_) => "timeout",
            Step::KickReview => "kick_review",
            Step::BanReview => "ban_review",
        }
    }
}

impl fmt::Debug for Step {
    // The stable code, not the variant name: a log line carries the code that the
    // case record would carry.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// One rung: this many warnings inside this many days earn this step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rung {
    pub warn_count: u32,
    pub window_days: u32,
    pub step: Step,
}

/// The validated ladder.
#[derive(Clone, PartialEq, Eq)]
pub struct EscalationSettings {
    pub mode: Mode,
    pub rungs: Vec<Rung>,
}

impl fmt::Debug for EscalationSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EscalationSettings")
            .field("mode", &self.mode)
            .field("rungs", &self.rungs.len())
            .finish_non_exhaustive()
    }
}

/// One case of a member's history, as the advisor sees it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct CaseFact {
    pub kind: Action,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub pardoned: bool,
}

impl fmt::Debug for CaseFact {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CaseFact")
            .field("kind", &self.kind.code())
            .field("pardoned", &self.pardoned)
            .finish_non_exhaustive()
    }
}

/// The advice the advisor gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Advice {
    /// Nothing to recommend.
    None,
    /// The highest rung the member reached.
    Recommend {
        step: Step,
        /// The number of counted warnings that justified the rung.
        warn_count: u32,
        /// The rung's own threshold.
        threshold: u32,
        /// The rung's window, in days.
        window_days: u32,
        /// True when the advice must not be applied.
        shadow: bool,
    },
}

/// The advice plus how many cases were left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdviceReport {
    pub advice: Advice,
    /// Cases beyond [`MAX_CASES`]; they were not looked at.
    pub ignored_cases: usize,
}

// ---------------------------------------------------------------------------
// Parsing.
// ---------------------------------------------------------------------------

/// Parses the settings through a lookup closure.
pub fn parse_settings(
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<EscalationSettings, ConfigError> {
    let mode =
        parse_mode(KEY_MODE, lookup(KEY_MODE).as_deref()).map_err(|_| ConfigError(KEY_MODE))?;
    let rungs = match lookup(KEY_LADDER) {
        // An empty or blank ladder is an empty ladder, the same as an unset key: the
        // advisor then recommends nothing. A blank value is a mistake, not a rung.
        Some(raw) if !raw.trim().is_empty() => parse_ladder(raw.trim())?,
        _ => Vec::new(),
    };
    Ok(EscalationSettings { mode, rungs })
}

/// Parses the ladder grammar.
///
/// ```text
/// MODESC_LADDER = ENTRY ('|' ENTRY)*
/// ENTRY         = WARN_COUNT ':' WINDOW_DAYS '=' STEP
/// WARN_COUNT    = plain ASCII digits, no leading zero, at least 1
/// WINDOW_DAYS   = plain ASCII digits, no leading zero, 1..=365
/// STEP          = 'note' | 'timeout:' SECS | 'kick_review' | 'ban_review'
/// SECS          = plain ASCII digits, no leading zero, 1..=2419200
/// ```
///
/// One malformed entry refuses the whole key.
///
/// The whitespace that surrounds an entry is not part of it and is ignored, wherever
/// the entry stands. The whitespace *inside* an entry is part of it and is not in the
/// grammar, so it refuses the key.
fn parse_ladder(raw: &str) -> Result<Vec<Rung>, ConfigError> {
    let mut rungs: Vec<Rung> = Vec::new();
    for entry in raw.split('|') {
        if rungs.len() >= MAX_RUNGS {
            return Err(ConfigError(KEY_LADDER));
        }
        // The step may hold a colon (`timeout:600`), so the `=` is read first: everything
        // behind it is the step, everything before it is the two counts.
        let entry = entry.trim();
        let (counts_text, step_text) = entry.split_once('=').ok_or(ConfigError(KEY_LADDER))?;
        let (count_text, window_text) =
            counts_text.split_once(':').ok_or(ConfigError(KEY_LADDER))?;
        let warn_count = parse_u32_canonical(count_text).ok_or(ConfigError(KEY_LADDER))?;
        let window_days = parse_u32_canonical(window_text).ok_or(ConfigError(KEY_LADDER))?;
        let step = parse_step(step_text).ok_or(ConfigError(KEY_LADDER))?;
        if warn_count == 0 || !(MIN_WINDOW_DAYS..=MAX_WINDOW_DAYS).contains(&window_days) {
            return Err(ConfigError(KEY_LADDER));
        }
        // The counts must strictly increase: a ladder with two rungs at the same count
        // has no order, and one that falls back would pick the wrong rung.
        if rungs
            .last()
            .is_some_and(|last| last.warn_count >= warn_count)
        {
            return Err(ConfigError(KEY_LADDER));
        }
        rungs.push(Rung {
            warn_count,
            window_days,
            step,
        });
    }
    Ok(rungs)
}

/// Parses one step.
fn parse_step(text: &str) -> Option<Step> {
    match text {
        "note" => Some(Step::Note),
        "kick_review" => Some(Step::KickReview),
        "ban_review" => Some(Step::BanReview),
        other => {
            // A timeout carries its length; the longest timeout Discord accepts is
            // 28 days, and a timeout of zero is no timeout at all.
            let secs_text = other.strip_prefix("timeout:")?;
            let secs = parse_u32_canonical(secs_text)?;
            if secs == 0 || secs > MAX_TIMEOUT_SECS {
                return None;
            }
            Some(Step::Timeout(u64::from(secs)))
        }
    }
}

/// Parses a plain decimal number written without padding.
fn parse_u32_canonical(text: &str) -> Option<u32> {
    // Plain ASCII digits only: no sign, no Unicode digit, no padding. A number that is
    // written two ways (`7` and `07`) is two numbers to whoever reads the config.
    if text.is_empty() || !text.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if text.len() > 1 && text.starts_with('0') {
        return None;
    }
    text.parse().ok()
}

// ---------------------------------------------------------------------------
// The advice.
// ---------------------------------------------------------------------------

/// Counts the warnings that count and returns the highest rung reached.
pub fn advise(settings: &EscalationSettings, facts: &[CaseFact], now: i64) -> AdviceReport {
    // Off (and an empty ladder) recommends nothing at all: the advisor ships off.
    if settings.mode == Mode::Off || settings.rungs.is_empty() {
        return AdviceReport {
            advice: Advice::None,
            ignored_cases: 0,
        };
    }
    // The case history is bounded: the first MAX_CASES facts are read, the rest are
    // counted and never looked at.
    let used = facts.len().min(MAX_CASES);
    let ignored_cases = facts.len() - used;
    let read = &facts[..used];

    // A case that claims to be from the future is a clock anomaly, not a fact. The
    // advice is blocked rather than guessed at: a wrong clock must not punish anyone.
    if read.iter().any(|c| c.created_at > now) {
        return AdviceReport {
            advice: Advice::None,
            ignored_cases,
        };
    }

    // The highest rung that is reached wins. The ladder's counts strictly increase,
    // so the highest count reached is the last rung that was earned.
    let mut best: Option<(Rung, u32)> = None;
    for rung in &settings.rungs {
        let window_secs = i64::from(rung.window_days).saturating_mul(SECONDS_PER_DAY);
        let count = read
            .iter()
            .filter(|case| counts_for(case, now, window_secs))
            .count() as u32;
        // Exactly at the threshold counts; one below does not.
        if count < rung.warn_count {
            continue;
        }
        if best.is_none_or(|(prev, _)| rung.warn_count > prev.warn_count) {
            best = Some((*rung, count));
        }
    }

    let advice = match best {
        None => Advice::None,
        Some((rung, count)) => Advice::Recommend {
            step: rung.step,
            warn_count: count,
            threshold: rung.warn_count,
            window_days: rung.window_days,
            // Shadow is a dry run: the advice is marked so the runtime does not apply it.
            shadow: settings.mode == Mode::Shadow,
        },
    };
    AdviceReport {
        advice,
        ignored_cases,
    }
}

/// True when this case counts toward a window.
fn counts_for(case: &CaseFact, now: i64, window_secs: i64) -> bool {
    // A pardoned case never counts, however recent it is.
    if case.pardoned {
        return false;
    }
    // Only warnings count: the ladder counts warnings, so a timeout or a note is not
    // a warning and must not be counted as one.
    if case.kind != Action::Warn {
        return false;
    }
    // An expired case never counts. The expiry is exclusive: a case that expires
    // exactly now is over.
    if let Some(expires_at) = case.expires_at {
        if expires_at <= now {
            return false;
        }
    }
    // The window edge is inclusive: a warning exactly window_secs old still counts.
    let age = now.saturating_sub(case.created_at);
    age <= window_secs
}

#[cfg(test)]
mod tests {
    use super::*;

    // A fixed, synthetic clock. Never a real time.
    const NOW: i64 = 1_700_000_000;
    const DAY: i64 = 86_400;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |key: &str| owned.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    fn live(ladder: &str) -> EscalationSettings {
        parse_settings(lookup(&[(KEY_MODE, "live"), (KEY_LADDER, ladder)])).expect("ladder parses")
    }

    fn shadow(ladder: &str) -> EscalationSettings {
        parse_settings(lookup(&[(KEY_MODE, "shadow"), (KEY_LADDER, ladder)]))
            .expect("ladder parses")
    }

    fn off(ladder: &str) -> EscalationSettings {
        parse_settings(lookup(&[(KEY_MODE, "off"), (KEY_LADDER, ladder)])).expect("ladder parses")
    }

    /// A warning created `age` seconds before `now`, never expiring.
    fn warn_at(now: i64, age: i64) -> CaseFact {
        CaseFact {
            kind: Action::Warn,
            created_at: now - age,
            expires_at: None,
            pardoned: false,
        }
    }

    fn warn_counted(report: &AdviceReport) -> u32 {
        match report.advice {
            Advice::Recommend { warn_count, .. } => warn_count,
            Advice::None => 0,
        }
    }

    fn step_of(report: &AdviceReport) -> Option<Step> {
        match report.advice {
            Advice::Recommend { step, .. } => Some(step),
            Advice::None => None,
        }
    }

    // ---- settings ----

    #[test]
    fn mode_defaults_to_off_when_unset() {
        let s = parse_settings(lookup(&[])).expect("empty settings parse");
        assert_eq!(s.mode, Mode::Off);
        assert!(s.rungs.is_empty());
    }

    #[test]
    fn an_unknown_mode_reads_as_off() {
        for raw in ["livee", "true", "1", "on", "enabled", "", "  "] {
            let s = parse_settings(lookup(&[(KEY_MODE, raw)])).expect("mode parses");
            assert_eq!(s.mode, Mode::Off, "mode {raw:?} must read as off");
        }
    }

    #[test]
    fn mode_is_case_insensitive_and_trimmed() {
        let s = parse_settings(lookup(&[(KEY_MODE, "  LIVE  ")])).expect("mode parses");
        assert_eq!(s.mode, Mode::Live);
        let s = parse_settings(lookup(&[(KEY_MODE, "Shadow")])).expect("mode parses");
        assert_eq!(s.mode, Mode::Shadow);
    }

    #[test]
    fn a_ladder_of_one_rung_parses() {
        let s = live("3:7=note");
        assert_eq!(s.rungs.len(), 1);
        assert_eq!(s.rungs[0].warn_count, 3);
        assert_eq!(s.rungs[0].window_days, 7);
        assert_eq!(s.rungs[0].step, Step::Note);
    }

    #[test]
    fn every_step_kind_parses() {
        let s = live("1:1=note|2:1=timeout:600|3:1=kick_review|4:1=ban_review");
        let steps: Vec<Step> = s.rungs.iter().map(|r| r.step).collect();
        assert_eq!(
            steps,
            vec![
                Step::Note,
                Step::Timeout(600),
                Step::KickReview,
                Step::BanReview
            ]
        );
    }

    #[test]
    fn six_rungs_are_accepted_and_seven_are_refused() {
        let six = "1:1=note|2:1=note|3:1=note|4:1=note|5:1=note|6:1=note";
        let s = live(six);
        assert_eq!(s.rungs.len(), 6);
        let seven = "1:1=note|2:1=note|3:1=note|4:1=note|5:1=note|6:1=note|7:1=note";
        assert_eq!(
            parse_settings(lookup(&[(KEY_MODE, "live"), (KEY_LADDER, seven)]))
                .unwrap_err()
                .key(),
            KEY_LADDER
        );
    }

    #[test]
    fn counts_must_strictly_increase() {
        // Equal counts are refused.
        let equal = "3:7=note|3:7=note";
        assert_eq!(
            parse_settings(lookup(&[(KEY_MODE, "live"), (KEY_LADDER, equal)]))
                .unwrap_err()
                .key(),
            KEY_LADDER
        );
        // Decreasing counts are refused.
        let decreasing = "5:7=note|4:7=note";
        assert_eq!(
            parse_settings(lookup(&[(KEY_MODE, "live"), (KEY_LADDER, decreasing)]))
                .unwrap_err()
                .key(),
            KEY_LADDER
        );
        // Strictly increasing is accepted.
        let ok = "3:7=note|4:7=note|9:7=note";
        assert_eq!(live(ok).rungs.len(), 3);
    }

    #[test]
    fn one_malformed_entry_refuses_the_whole_key() {
        for bad in [
            "3:7=note|4:7",
            "3:7=note|4:7=bogus",
            "3:7=note|4:7=timeout:",
            "3:7=note|4:7=timeout:0",
            "3:7=note|4:7=timeout:2419201",
            "3:7=note|4:7=timeout:-5",
            "3:7=note|x:7=note",
            "3:7=note|4:0=note",
            "3:7=note|4:366=note",
            "3:7=note|4:7=note|",
            "=note",
            "3:7=note|4:7=note|5:7=note|6:7=note|7:7=note|8:7=note|9:7=note",
        ] {
            let err = parse_settings(lookup(&[(KEY_MODE, "live"), (KEY_LADDER, bad)]))
                .expect_err("malformed ladder must be refused");
            assert_eq!(err.key(), KEY_LADDER, "ladder {bad:?}");
        }
    }

    #[test]
    fn a_malformed_ladder_refuses_the_whole_key_not_just_the_entry() {
        // The good first entry must not survive.
        let err = parse_settings(lookup(&[
            (KEY_MODE, "live"),
            (KEY_LADDER, "3:7=note|4:7=bogus"),
        ]))
        .expect_err("malformed ladder must be refused");
        assert_eq!(err.key(), KEY_LADDER);
    }

    #[test]
    fn the_window_bounds_are_exactly_at_the_limit() {
        // 1 day is accepted, 365 days is accepted.
        assert_eq!(live("1:1=note").rungs[0].window_days, 1);
        assert_eq!(live("1:365=note").rungs[0].window_days, 365);
        // 0 days and 366 days are refused.
        assert!(parse_settings(lookup(&[(KEY_MODE, "live"), (KEY_LADDER, "1:0=note")])).is_err());
        assert!(parse_settings(lookup(&[(KEY_MODE, "live"), (KEY_LADDER, "1:366=note")])).is_err());
    }

    #[test]
    fn a_padded_count_is_refused() {
        for bad in ["01:7=note", "1:07=note", "3:7=timeout:0600"] {
            assert!(
                parse_settings(lookup(&[(KEY_MODE, "live"), (KEY_LADDER, bad)])).is_err(),
                "ladder {bad:?}"
            );
        }
    }

    #[test]
    fn whitespace_around_an_entry_is_ignored_but_whitespace_inside_it_is_refused() {
        // The rule is uniform: the whitespace that surrounds an entry is not part of
        // it, so it is ignored wherever the entry stands (first, last or in the
        // middle). The whitespace *inside* an entry is part of the entry and is not
        // in the grammar, so it refuses the whole key.
        for spaced in [
            "1:1=note|2:1=note",
            " 1:1=note|2:1=note",
            "1:1=note|2:1=note ",
            " 1:1=note|2:1=note ",
            "1:1=note | 2:1=note",
            "1:1=note| 2:1=note",
            "1:1=note| 2:1=note ",
        ] {
            let s = live(spaced);
            assert_eq!(s.rungs.len(), 2, "ladder {spaced:?}");
            assert_eq!(s.rungs[0].warn_count, 1, "ladder {spaced:?}");
            assert_eq!(s.rungs[1].warn_count, 2, "ladder {spaced:?}");
            assert_eq!(s.rungs[0].step, Step::Note, "ladder {spaced:?}");
            assert_eq!(s.rungs[1].step, Step::Note, "ladder {spaced:?}");
        }
        // The same rule holds with three rungs: the outer whitespace of the whole
        // value and the whitespace around each separator are ignored.
        let s = live(" 1:1=note | 2:1=note | 3:1=note ");
        assert_eq!(s.rungs.len(), 3);
        assert_eq!(s.rungs[2].warn_count, 3);
        assert_eq!(s.rungs[2].step, Step::Note);
        // Whitespace inside an entry is refused: it is not in the grammar.
        for bad in [
            "3:7 = note",
            "3:7= note",
            "3 :7=note",
            "3: 7=note",
            "3:7=timeout: 600",
            "3:7=note | 4:7 = note",
        ] {
            let err = parse_settings(lookup(&[(KEY_MODE, "live"), (KEY_LADDER, bad)]))
                .expect_err("whitespace inside an entry must be refused");
            assert_eq!(err.key(), KEY_LADDER, "ladder {bad:?}");
        }
    }

    #[test]
    fn a_non_ascii_digit_is_refused() {
        // Only plain ASCII digits are a count. A Unicode digit is not the same
        // number to whoever reads the config.
        for bad in [
            "٣:7=note",
            "1:٧=note",
            "3:7=timeout:６００",
            "3:7=timeout:6٠0",
            "3:7=timeout:+600",
            "3:7=timeout: 600",
        ] {
            assert!(
                parse_settings(lookup(&[(KEY_MODE, "live"), (KEY_LADDER, bad)])).is_err(),
                "ladder {bad:?}"
            );
        }
    }

    #[test]
    fn a_zero_warn_count_is_refused() {
        // A rung that asks for zero warnings would always be reached.
        for bad in ["0:7=note", "0:1=timeout:600", "1:7=note|0:7=note"] {
            assert!(
                parse_settings(lookup(&[(KEY_MODE, "live"), (KEY_LADDER, bad)])).is_err(),
                "ladder {bad:?}"
            );
        }
    }

    #[test]
    fn the_timeout_seconds_bound_is_exactly_at_the_limit() {
        // The longest timeout Discord accepts is accepted.
        let s = live("1:7=timeout:2419200");
        assert_eq!(s.rungs[0].step, Step::Timeout(2_419_200));
        // One second more and one second less are refused.
        for bad in ["1:7=timeout:2419201", "1:7=timeout:0"] {
            assert!(
                parse_settings(lookup(&[(KEY_MODE, "live"), (KEY_LADDER, bad)])).is_err(),
                "ladder {bad:?}"
            );
        }
    }

    #[test]
    fn the_six_rung_bound_is_exactly_at_the_limit() {
        // Six rungs are accepted, and the sixth one is the last accepted.
        let six = "1:1=note|2:1=note|3:1=note|4:1=note|5:1=note|6:1=note";
        assert_eq!(live(six).rungs.len(), 6);
        // Seven rungs are refused, and so is a ladder that is only one rung too long.
        for bad in [
            "1:1=note|2:1=note|3:1=note|4:1=note|5:1=note|6:1=note|7:1=note",
            "1:1=note|2:1=note|3:1=note|4:1=note|5:1=note|6:1=note|7:1=note|8:1=note",
        ] {
            assert!(
                parse_settings(lookup(&[(KEY_MODE, "live"), (KEY_LADDER, bad)])).is_err(),
                "ladder {bad:?}"
            );
        }
    }

    #[test]
    fn an_unset_ladder_is_an_empty_ladder() {
        let s = parse_settings(lookup(&[(KEY_MODE, "live")])).expect("settings parse");
        assert!(s.rungs.is_empty());
    }

    #[test]
    fn a_bad_value_names_the_key_only_and_never_echoes_the_value() {
        let secret = "S3CR3T";
        let ladder = format!("3:7=note|4:7={secret}");
        let s = parse_settings(lookup(&[(KEY_MODE, "live"), (KEY_LADDER, &ladder)]))
            .expect_err("malformed ladder must be refused");
        assert_eq!(s.key(), KEY_LADDER);
        let shown = format!("{s:?} {s}");
        assert!(shown.contains(KEY_LADDER), "{shown}");
        assert!(!shown.contains(secret), "leaked the value: {shown}");
    }

    // ---- the advice ----

    #[test]
    fn off_returns_nothing() {
        let s = off("1:1=ban_review");
        let facts = vec![warn_at(NOW, 10), warn_at(NOW, 20)];
        let report = advise(&s, &facts, NOW);
        assert_eq!(report.advice, Advice::None);
        assert_eq!(report.ignored_cases, 0);
    }

    #[test]
    fn an_empty_ladder_returns_nothing() {
        let s = live("");
        let facts = vec![warn_at(NOW, 10), warn_at(NOW, 20)];
        assert_eq!(advise(&s, &facts, NOW).advice, Advice::None);
    }

    #[test]
    fn exactly_at_the_threshold_counts_and_one_below_does_not() {
        let s = live("3:7=note");
        let two = vec![warn_at(NOW, 10), warn_at(NOW, 20)];
        assert_eq!(advise(&s, &two, NOW).advice, Advice::None);
        let three = vec![warn_at(NOW, 10), warn_at(NOW, 20), warn_at(NOW, 30)];
        let report = advise(&s, &three, NOW);
        assert_eq!(
            report.advice,
            Advice::Recommend {
                step: Step::Note,
                warn_count: 3,
                threshold: 3,
                window_days: 7,
                shadow: false,
            }
        );
    }

    #[test]
    fn the_window_edge_counts_and_one_second_past_does_not() {
        let s = live("1:7=note");
        // Exactly 7 days old: inside.
        let edge = vec![warn_at(NOW, 7 * DAY)];
        assert_eq!(warn_counted(&advise(&s, &edge, NOW)), 1);
        // One second older: outside.
        let past = vec![warn_at(NOW, 7 * DAY + 1)];
        assert_eq!(advise(&s, &past, NOW).advice, Advice::None);
    }

    #[test]
    fn an_expired_case_never_counts() {
        let s = live("1:7=note");
        let expired = CaseFact {
            kind: Action::Warn,
            created_at: NOW - 100,
            // expires_at exactly at now: the case is over.
            expires_at: Some(NOW),
            pardoned: false,
        };
        assert_eq!(advise(&s, &[expired], NOW).advice, Advice::None);
    }

    #[test]
    fn a_case_that_expires_in_the_future_still_counts() {
        let s = live("1:7=note");
        let live_case = CaseFact {
            kind: Action::Warn,
            created_at: NOW - 100,
            expires_at: Some(NOW + 1),
            pardoned: false,
        };
        assert_eq!(warn_counted(&advise(&s, &[live_case], NOW)), 1);
    }

    #[test]
    fn a_pardoned_case_never_counts() {
        let s = live("1:7=note");
        let pardoned = CaseFact {
            kind: Action::Warn,
            created_at: NOW - 100,
            expires_at: None,
            pardoned: true,
        };
        assert_eq!(advise(&s, &[pardoned], NOW).advice, Advice::None);
    }

    #[test]
    fn only_warnings_count() {
        let s = live("1:7=note");
        for kind in [
            Action::Timeout,
            Action::Kick,
            Action::Ban,
            Action::Unban,
            Action::Note,
        ] {
            let fact = CaseFact {
                kind,
                created_at: NOW - 100,
                expires_at: None,
                pardoned: false,
            };
            assert_eq!(
                advise(&s, &[fact], NOW).advice,
                Advice::None,
                "kind {kind:?} must not count"
            );
        }
    }

    #[test]
    fn a_future_timestamp_blocks_the_whole_advice() {
        let s = live("1:7=note");
        let facts = vec![
            warn_at(NOW, 100),
            CaseFact {
                kind: Action::Warn,
                created_at: NOW + 1,
                expires_at: None,
                pardoned: false,
            },
        ];
        assert_eq!(advise(&s, &facts, NOW).advice, Advice::None);
    }

    #[test]
    fn a_future_timestamp_in_a_non_counting_case_also_blocks() {
        // The clock is checked on every case, not only on the ones that count.
        let s = live("1:7=note");
        let facts = vec![CaseFact {
            kind: Action::Note,
            created_at: NOW + 5,
            expires_at: None,
            pardoned: false,
        }];
        assert_eq!(advise(&s, &facts, NOW).advice, Advice::None);
    }

    #[test]
    fn the_highest_rung_reached_wins() {
        let s = live("1:7=note|2:7=timeout:600|3:7=kick_review");
        let facts = vec![warn_at(NOW, 10), warn_at(NOW, 20), warn_at(NOW, 30)];
        let report = advise(&s, &facts, NOW);
        assert_eq!(step_of(&report), Some(Step::KickReview));
        assert_eq!(warn_counted(&report), 3);
    }

    #[test]
    fn a_later_rung_outside_its_own_window_does_not_win() {
        // The second rung needs 2 warnings in 1 day; the two warnings are 5 days old.
        let s = live("1:30=note|2:1=ban_review");
        let facts = vec![warn_at(NOW, 5 * DAY), warn_at(NOW, 5 * DAY + 1)];
        let report = advise(&s, &facts, NOW);
        assert_eq!(step_of(&report), Some(Step::Note));
        assert_eq!(warn_counted(&report), 2);
    }

    #[test]
    fn shadow_marks_the_advice_not_to_apply() {
        let s = shadow("1:7=note");
        let facts = vec![warn_at(NOW, 10)];
        let report = advise(&s, &facts, NOW);
        assert_eq!(
            report.advice,
            Advice::Recommend {
                step: Step::Note,
                warn_count: 1,
                threshold: 1,
                window_days: 7,
                shadow: true,
            }
        );
    }

    #[test]
    fn live_does_not_mark_the_advice_as_shadow() {
        let s = live("1:7=note");
        let report = advise(&s, &[warn_at(NOW, 10)], NOW);
        assert!(matches!(
            report.advice,
            Advice::Recommend { shadow: false, .. }
        ));
    }

    #[test]
    fn the_case_cap_is_exactly_at_the_limit() {
        let s = live("1:1=note");
        let facts: Vec<CaseFact> = (0..MAX_CASES).map(|_| warn_at(NOW, 10)).collect();
        let report = advise(&s, &facts, NOW);
        assert_eq!(report.ignored_cases, 0);
        assert_eq!(warn_counted(&report), MAX_CASES as u32);
    }

    #[test]
    fn one_case_past_the_cap_is_reported_as_ignored() {
        let s = live("1:1=note");
        let facts: Vec<CaseFact> = (0..=MAX_CASES).map(|_| warn_at(NOW, 10)).collect();
        let report = advise(&s, &facts, NOW);
        assert_eq!(report.ignored_cases, 1);
        assert_eq!(warn_counted(&report), MAX_CASES as u32);
    }

    #[test]
    fn the_advice_is_deterministic() {
        let s = live("1:7=note|2:30=ban_review");
        let facts: Vec<CaseFact> = (0..50).map(|i| warn_at(NOW, i as i64)).collect();
        let first = advise(&s, &facts, NOW);
        for _ in 0..5 {
            assert_eq!(advise(&s, &facts, NOW), first);
        }
    }

    #[test]
    fn an_extreme_clock_does_not_panic() {
        let s = live("1:7=note");
        for now in [i64::MIN, i64::MAX, 0, -1, 1] {
            let facts = vec![
                warn_at(now, 0),
                CaseFact {
                    kind: Action::Warn,
                    created_at: i64::MIN,
                    expires_at: Some(i64::MAX),
                    pardoned: false,
                },
                CaseFact {
                    kind: Action::Warn,
                    created_at: i64::MAX,
                    expires_at: None,
                    pardoned: false,
                },
            ];
            let _ = advise(&s, &facts, now);
        }
    }

    #[test]
    fn an_extreme_case_timestamp_does_not_panic() {
        let s = live("1:7=note");
        let facts = vec![
            CaseFact {
                kind: Action::Warn,
                created_at: i64::MIN,
                expires_at: None,
                pardoned: false,
            },
            CaseFact {
                kind: Action::Warn,
                created_at: i64::MAX,
                expires_at: None,
                pardoned: false,
            },
            CaseFact {
                kind: Action::Warn,
                created_at: 0,
                expires_at: Some(i64::MIN),
                pardoned: false,
            },
        ];
        let _ = advise(&s, &facts, NOW);
    }

    #[test]
    fn a_huge_or_empty_setting_value_does_not_panic() {
        let long = "x".repeat(10_000);
        for value in [long, String::new(), "||".repeat(500)] {
            let _ = parse_settings(lookup(&[(KEY_MODE, &value), (KEY_LADDER, &value)]));
        }
    }

    // ---- the type system ----

    /// Only a recommendation can be a step. The trait carries no method, so it does
    /// not by itself stop an executor: the guard that works is the code-shape
    /// assertion in `a_step_is_never_an_executor` below, which fails the test run
    /// when a step stops naming a note, a timeout or a review.
    trait RecommendationOnly {}
    impl RecommendationOnly for Step {}

    #[test]
    fn a_step_is_never_an_executor() {
        // Every step is a recommendation. The guard is the code-shape assertion
        // below: a variant that performed a kick or a ban would have to name
        // something other than a note, a timeout or a review, and the assertion
        // would fail the test run.
        fn takes_a_recommendation<T: RecommendationOnly>(_value: T) {}
        for step in Step::ALL {
            takes_a_recommendation(step);
        }
        // The codes name reviews, never an outcome: a bare `kick` or `ban` would be
        // an executor in disguise. Every step code is either a plain note or a
        // `_review` suffix.
        let codes: Vec<&str> = Step::ALL.iter().map(Step::code).collect();
        assert!(codes.contains(&"kick_review"));
        assert!(codes.contains(&"ban_review"));
        for code in &codes {
            let names_a_review = code.ends_with("_review");
            let names_a_note = *code == "note";
            let names_a_timeout = *code == "timeout";
            assert!(
                names_a_review || names_a_note || names_a_timeout,
                "a step code must name a note, a timeout or a review: {code}"
            );
        }
    }

    #[test]
    fn a_recommendation_never_applies_anything() {
        // The advisor recommends a timeout but never applies one: the advice carries
        // the seconds and the caller decides. There is no timeout setter anywhere.
        let s = live("1:7=timeout:600");
        let facts = vec![warn_at(NOW, 10)];
        let report = advise(&s, &facts, NOW);
        assert_eq!(
            report.advice,
            Advice::Recommend {
                step: Step::Timeout(600),
                warn_count: 1,
                threshold: 1,
                window_days: 7,
                shadow: false,
            }
        );
        // The facts are untouched by the call: the advisor holds no state.
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].kind, Action::Warn);
        assert_eq!(facts[0].created_at, NOW - 10);
        assert!(!facts[0].pardoned);
        assert_eq!(facts[0].expires_at, None);
    }

    // ---- codes ----

    /// The table of every step and the code it must keep. A new variant that is not
    /// in this table breaks the test, and a variant that is not in `Step::ALL` breaks
    /// the compile: the codes cannot drift without a test failing.
    const CODE_TABLE: [(Step, &str); 4] = [
        (Step::Note, "note"),
        (Step::Timeout(600), "timeout"),
        (Step::KickReview, "kick_review"),
        (Step::BanReview, "ban_review"),
    ];

    #[test]
    fn the_step_codes_are_stable() {
        for (step, code) in CODE_TABLE {
            assert_eq!(step.code(), code);
        }
    }

    #[test]
    fn every_step_is_in_the_code_table() {
        // `Step::ALL` and the table must name the same steps: a variant that is added
        // to one and not the other fails here.
        assert_eq!(Step::ALL.len(), CODE_TABLE.len());
        for (index, step) in Step::ALL.iter().enumerate() {
            assert_eq!(
                *step, CODE_TABLE[index].0,
                "Step::ALL and the code table disagree at {index}"
            );
        }
    }

    #[test]
    fn the_step_codes_are_distinct() {
        let codes: Vec<&str> = Step::ALL.iter().map(Step::code).collect();
        let mut sorted = codes.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), codes.len());
    }

    // ---- privacy ----

    #[test]
    fn no_id_name_or_text_reaches_a_debug_or_display_output() {
        let secret = "S3CR3T";
        let ladder = format!("3:7=note|4:7={secret}");
        let s = parse_settings(lookup(&[(KEY_MODE, "live"), (KEY_LADDER, &ladder)]))
            .expect_err("malformed ladder must be refused");
        let facts = vec![
            CaseFact {
                kind: Action::Warn,
                created_at: NOW,
                expires_at: Some(NOW + 1),
                pardoned: false,
            };
            3
        ];
        let report = advise(&live("3:7=note"), &facts, NOW);
        let shown = format!("{s:?} {s} {report:?} {facts:?} {:?}", facts[0]);
        assert!(!shown.contains(secret), "leaked the value: {shown}");
        // The stable codes stay.
        assert!(shown.contains("note"), "{shown}");
    }

    // ---- the seeded sweep ----

    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 33
        }
    }

    #[test]
    fn the_seeded_sweep_holds_every_invariant() {
        const ROUNDS: usize = 5_000;
        let s = live("1:1=note|2:7=timeout:600|3:30=kick_review|4:90=ban_review");
        let mut rng = Lcg(0x5EED_5D0C);

        for _ in 0..ROUNDS {
            let now = 1_000_000i64 + (rng.next() % 10_000) as i64;
            let case_count = (rng.next() % 40) as usize;
            let mut facts: Vec<CaseFact> = Vec::with_capacity(case_count);
            for _ in 0..case_count {
                let kind = match rng.next() % 6 {
                    0 => Action::Warn,
                    1 => Action::Timeout,
                    2 => Action::Kick,
                    3 => Action::Ban,
                    4 => Action::Unban,
                    _ => Action::Note,
                };
                let created_at = now - ((rng.next() % 200) as i64 * DAY);
                let expires_at = if rng.next().is_multiple_of(3) {
                    Some(now - (rng.next() % 100) as i64)
                } else {
                    None
                };
                facts.push(CaseFact {
                    kind,
                    created_at,
                    expires_at,
                    pardoned: rng.next().is_multiple_of(7),
                });
            }

            let report = advise(&s, &facts, now);
            let again = advise(&s, &facts, now);
            assert_eq!(report, again, "the advice must be deterministic");

            match report.advice {
                Advice::None => {}
                Advice::Recommend {
                    warn_count,
                    threshold,
                    window_days,
                    shadow,
                    ..
                } => {
                    assert!(
                        warn_count >= threshold,
                        "count {warn_count} < threshold {threshold}"
                    );
                    assert!((MIN_WINDOW_DAYS..=MAX_WINDOW_DAYS).contains(&window_days));
                    assert!(!shadow, "a live ladder must not shadow");
                    // The counted warnings really are inside the window.
                    let window_secs = i64::from(window_days).saturating_mul(DAY);
                    let real = facts
                        .iter()
                        .filter(|c| {
                            c.kind == Action::Warn
                                && !c.pardoned
                                && c.created_at <= now
                                && c.expires_at.is_none_or(|e| e > now)
                                && now.saturating_sub(c.created_at) <= window_secs
                        })
                        .count() as u32;
                    assert_eq!(warn_count, real, "the count must match the model");
                }
            }
            assert!(report.ignored_cases <= facts.len());
        }
    }
}
