//! Pure XP and level policy for the levels feature.
//!
//! This is the Discord-free decision core of the optional levels feature: it turns a
//! configured curve into level thresholds, awards XP for a message under a cooldown, and
//! plans which reward roles a member should hold after a level change.
//!
//! Everything here is a pure function of plain data. There is no serenity type, no I/O, no
//! clock read and no randomness: `now` (unix seconds), the randomness and every id are
//! passed in by the caller.
//!
//! Errors and reasons are stable enum codes. They never carry message text, names or user
//! ids, so nothing private can leak through an error path.
//!
//! Wiring card W5 removes the module-level `allow(dead_code)` in `super::mod`.

use std::fmt;

/// Environment key holding the smallest XP award for one message.
///
/// Default: [`DEFAULT_XP_MESSAGE_MIN`]. Read by the wiring card, not by this module.
pub const KEY_XP_MESSAGE_MIN: &str = "XP_MESSAGE_MIN";
/// Environment key holding the largest XP award for one message.
///
/// Default: [`DEFAULT_XP_MESSAGE_MAX`]. Read by the wiring card, not by this module.
pub const KEY_XP_MESSAGE_MAX: &str = "XP_MESSAGE_MAX";
/// Environment key holding the cooldown between two XP awards, in seconds.
///
/// Default: [`DEFAULT_XP_COOLDOWN_SECS`]. Read by the wiring card, not by this module.
pub const KEY_XP_COOLDOWN_SECS: &str = "XP_COOLDOWN_SECS";
/// Environment key holding the level curve.
///
/// Default: [`DEFAULT_CURVE`]. Read by the wiring card, not by this module.
pub const KEY_LEVEL_CURVE: &str = "LEVEL_CURVE";

/// Default smallest XP award for one message.
pub const DEFAULT_XP_MESSAGE_MIN: u32 = 15;
/// Default largest XP award for one message.
pub const DEFAULT_XP_MESSAGE_MAX: u32 = 25;
/// Default cooldown between two XP awards, in seconds.
pub const DEFAULT_XP_COOLDOWN_SECS: u32 = 60;
/// Default level curve, in the `quadratic:A,B,C` shape MEE6 uses.
pub const DEFAULT_CURVE: &str = "quadratic:5,50,100";

/// Largest coefficient a curve may name.
pub const MAX_COEFFICIENT: u64 = 1_000_000;
/// Largest XP award for one message.
pub const MAX_XP_MESSAGE: u32 = 1_000;
/// Largest accepted cooldown between two XP awards, in seconds.
pub const MAX_COOLDOWN_SECS: u32 = 86_400;
/// The highest level the curve ever reaches.
pub const MAX_LEVEL: u32 = 1_000;

/// Stable reason codes for a refused curve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CurveErrorKind {
    /// The spelling was not `quadratic:A,B,C` with plain decimal digits.
    Malformed,
    /// One coefficient was outside `0..=MAX_COEFFICIENT`.
    CoefficientOutOfRange,
    /// All three coefficients were zero, so no level could ever be reached.
    ZeroCurve,
}

/// A refused curve. The value is never echoed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CurveError {
    kind: CurveErrorKind,
}

impl CurveError {
    fn new(kind: CurveErrorKind) -> Self {
        Self { kind }
    }

    /// The stable reason code.
    pub fn kind(&self) -> CurveErrorKind {
        self.kind
    }

    /// A stable machine code; never contains the refused value.
    pub fn code(&self) -> &'static str {
        match self.kind {
            CurveErrorKind::Malformed => "malformed",
            CurveErrorKind::CoefficientOutOfRange => "coefficient_out_of_range",
            CurveErrorKind::ZeroCurve => "zero_curve",
        }
    }
}

impl fmt::Display for CurveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "level curve refused: {}", self.code())
    }
}

impl std::error::Error for CurveError {}

/// The XP curve: the XP needed to go from level `l` to `l+1` is `a*l^2 + b*l + c`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LevelCurve {
    /// The quadratic coefficient.
    pub a: u64,
    /// The linear coefficient.
    pub b: u64,
    /// The constant coefficient.
    pub c: u64,
}

impl Default for LevelCurve {
    fn default() -> Self {
        LevelCurve {
            a: 5,
            b: 50,
            c: 100,
        }
    }
}

/// The XP a member holds and when it was last awarded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct XpState {
    /// The member's total XP.
    pub xp: u64,
    /// Unix seconds of the last XP award, if any.
    pub last_award_at: Option<i64>,
}

/// The outcome of one message award.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Award {
    /// The member's XP after the award.
    pub new_xp: u64,
    /// The XP actually added. Zero when no award happened.
    pub gained: u32,
    /// The level before and after the award, when the level changed.
    pub leveled_up: Option<(u32, u32)>,
    /// Unix seconds of this award. `None` when the member has never been awarded XP.
    pub last_award_at: Option<i64>,
}

/// The XP award settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AwardSettings {
    /// The smallest XP award for one message.
    pub min: u32,
    /// The largest XP award for one message.
    pub max: u32,
    /// The cooldown between two awards, in seconds.
    pub cooldown_secs: u32,
}

impl Default for AwardSettings {
    fn default() -> Self {
        AwardSettings {
            min: DEFAULT_XP_MESSAGE_MIN,
            max: DEFAULT_XP_MESSAGE_MAX,
            cooldown_secs: DEFAULT_XP_COOLDOWN_SECS,
        }
    }
}

/// A refused award setting. Names the key, never the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AwardSettingsError {
    key: &'static str,
}

impl AwardSettingsError {
    fn new(key: &'static str) -> Self {
        Self { key }
    }

    /// The configuration key that was refused.
    pub fn key(&self) -> &'static str {
        self.key
    }
}

impl fmt::Display for AwardSettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "levels config {} refused: invalid value", self.key)
    }
}

impl std::error::Error for AwardSettingsError {}

/// The reward plan for one level change.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RewardPlan {
    /// Role ids the member should hold after the change.
    pub grant: Vec<u64>,
    /// Role ids the member should no longer hold after the change.
    pub revoke: Vec<u64>,
    /// Reward role ids that were skipped because they are protected.
    pub skipped_protected: Vec<u64>,
}

/// The request for a reward plan.
#[derive(Clone, Copy)]
pub struct RewardRequest<'a> {
    /// The level the member had before the change.
    pub old_level: u32,
    /// The level the member has after the change.
    pub new_level: u32,
    /// The reward table: `(level, role id)`.
    pub rewards: &'a [(u32, u64)],
    /// True when every reward role up to the new level is held.
    pub stack: bool,
    /// True when the role must never be granted or revoked automatically.
    pub is_protected: &'a dyn Fn(u64) -> bool,
}

impl LevelCurve {
    /// Parse a curve from its `quadratic:A,B,C` spelling.
    ///
    /// The spelling is accepted only in that exact shape: the literal `quadratic:`, three
    /// coefficients separated by commas, each a plain ASCII decimal number with no sign,
    /// space or separator. Every coefficient must be within `0..=MAX_COEFFICIENT` and at
    /// least one of them must be non-zero.
    ///
    /// Any other spelling is refused as a whole, and the refused value is never echoed.
    pub fn parse(raw: &str) -> Result<LevelCurve, CurveError> {
        let malformed = || CurveError::new(CurveErrorKind::Malformed);
        let rest = raw.strip_prefix("quadratic:").ok_or_else(malformed)?;
        let mut parts = rest.split(',');
        let (Some(a), Some(b), Some(c), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(malformed());
        };
        let a = parse_coefficient(a)?;
        let b = parse_coefficient(b)?;
        let c = parse_coefficient(c)?;
        if a + b + c == 0 {
            return Err(CurveError::new(CurveErrorKind::ZeroCurve));
        }
        Ok(LevelCurve { a, b, c })
    }

    /// The XP needed to go from `level` to `level + 1`.
    ///
    /// Saturating: a level above the cap, or coefficients that overflow, saturate at
    /// [`u64::MAX`] instead of panicking.
    pub fn xp_to_next(&self, level: u32) -> u64 {
        let l = u64::from(level);
        let quadratic = self.a.saturating_mul(l.saturating_mul(l));
        let linear = self.b.saturating_mul(l);
        quadratic.saturating_add(linear).saturating_add(self.c)
    }

    /// The total XP needed to have reached `level`.
    ///
    /// The sum of [`LevelCurve::xp_to_next`] over the levels below `level`. A level above
    /// [`MAX_LEVEL`] is the same as `MAX_LEVEL`: the curve stops there.
    pub fn total_xp_for_level(&self, level: u32) -> u64 {
        let top = level.min(MAX_LEVEL);
        let mut total = 0u64;
        for l in 0..top {
            total = total.saturating_add(self.xp_to_next(l));
        }
        total
    }

    /// The level a total XP amount reaches.
    ///
    /// The highest level whose threshold the total has reached: a total exactly equal to
    /// [`LevelCurve::total_xp_for_level`] of that level is that level, and one XP less is
    /// the level below. The result never exceeds [`MAX_LEVEL`].
    pub fn level_for_xp(&self, total_xp: u64) -> u32 {
        let mut level = 0u32;
        let mut threshold = 0u64;
        while level < MAX_LEVEL {
            let next = threshold.saturating_add(self.xp_to_next(level));
            if next > total_xp {
                break;
            }
            threshold = next;
            level += 1;
        }
        level
    }
}

/// Parse one curve coefficient: plain ASCII decimal digits only.
fn parse_coefficient(raw: &str) -> Result<u64, CurveError> {
    let malformed = || CurveError::new(CurveErrorKind::Malformed);
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(malformed());
    }
    let value: u64 = raw.parse().map_err(|_| malformed())?;
    if value > MAX_COEFFICIENT {
        return Err(CurveError::new(CurveErrorKind::CoefficientOutOfRange));
    }
    Ok(value)
}

/// Award the XP for one message.
///
/// The randomness is injected: `roll` is any `u64` and the amount awarded is
/// `min + roll % (max - min + 1)`, so the caller owns the random source and the outcome
/// is reproducible in a test.
///
/// No award happens while `now - last_award_at` is below the cooldown. A `now` earlier
/// than the last award (clock skew) awards nothing and leaves the timestamp where it was.
pub fn award_message(
    state: &XpState,
    now: i64,
    roll: u64,
    settings: &AwardSettings,
    curve: &LevelCurve,
) -> Award {
    let old_level = curve.level_for_xp(state.xp);
    if let Some(last) = state.last_award_at {
        let elapsed = now.saturating_sub(last);
        if elapsed < i64::from(settings.cooldown_secs) {
            return Award {
                new_xp: state.xp,
                gained: 0,
                leveled_up: None,
                last_award_at: state.last_award_at,
            };
        }
    }
    let width = settings.max.saturating_sub(settings.min).saturating_add(1);
    let gained = settings
        .min
        .saturating_add((roll % u64::from(width)) as u32);
    let new_xp = state.xp.saturating_add(u64::from(gained));
    let new_level = curve.level_for_xp(new_xp);
    let leveled_up = if new_level > old_level {
        Some((old_level, new_level))
    } else {
        None
    };
    Award {
        new_xp,
        gained,
        leveled_up,
        last_award_at: Some(now),
    }
}

/// Remove XP from a total, saturating at zero.
pub fn apply_removal(xp: u64, remove: u64) -> u64 {
    xp.saturating_sub(remove)
}

/// Plan the reward roles a member should hold after a level change.
///
/// The reward table says which role belongs to which level. From it the policy derives the
/// role set a member holds at a level:
///
/// * with `stack` set, every reward role whose level is at or below that level;
/// * without it, only the single highest reward role at or below that level. When two
///   reward roles share that level, the first one in the table wins, so the outcome
///   depends on the order the rewards are written in.
///
/// The plan is the change between the old level and the new level:
/// [`RewardPlan::grant`] holds the roles the new level wants that the old level did not,
/// and [`RewardPlan::revoke`] holds the roles the old level held that the new level no
/// longer wants. A role the member already holds and keeps is in neither list, and a level
/// that did not change gives an empty plan.
///
/// A level drop after an XP removal revokes through the same rule: the roles the old
/// level held that the new level no longer qualifies for.
///
/// A reward role that is protected is never granted and never revoked: it is only listed
/// in [`RewardPlan::skipped_protected`]. Role id zero is ignored. The three lists are
/// sorted, deduplicated and disjoint.
pub fn reward_plan(req: &RewardRequest<'_>) -> RewardPlan {
    let mut plan = RewardPlan::default();
    if req.old_level == req.new_level {
        return plan;
    }
    let want = desired_roles(req.rewards, req.new_level, req.stack);
    let have = desired_roles(req.rewards, req.old_level, req.stack);
    for &role_id in &want {
        if have.contains(&role_id) {
            continue;
        }
        if (req.is_protected)(role_id) {
            plan.skipped_protected.push(role_id);
        } else {
            plan.grant.push(role_id);
        }
    }
    for &role_id in &have {
        if want.contains(&role_id) {
            continue;
        }
        if (req.is_protected)(role_id) {
            plan.skipped_protected.push(role_id);
        } else {
            plan.revoke.push(role_id);
        }
    }
    plan.skipped_protected.sort_unstable();
    plan.skipped_protected.dedup();
    plan.grant.sort_unstable();
    plan.grant.dedup();
    plan.revoke.sort_unstable();
    plan.revoke.dedup();
    plan
}

/// The role set a member holds at `level` under the given stacking rule.
///
/// With `stack`, every reward role whose level is at or below `level`. Without it, only
/// the single highest reward role at or below `level`; when two reward roles share that
/// level, the FIRST one in the table wins, so the outcome depends on the order the
/// rewards are written in. Role id zero is ignored.
fn desired_roles(rewards: &[(u32, u64)], level: u32, stack: bool) -> Vec<u64> {
    if stack {
        let mut roles: Vec<u64> = rewards
            .iter()
            .filter(|(lvl, role_id)| *lvl <= level && *role_id != 0)
            .map(|(_, role_id)| *role_id)
            .collect();
        roles.sort_unstable();
        roles.dedup();
        return roles;
    }
    let mut best: Option<(u32, u64)> = None;
    for (lvl, role_id) in rewards {
        if *lvl > level || *role_id == 0 {
            continue;
        }
        if best.is_none_or(|(best_level, _)| *lvl > best_level) {
            best = Some((*lvl, *role_id));
        }
    }
    best.map(|(_, role_id)| vec![role_id]).unwrap_or_default()
}

impl AwardSettings {
    /// Parse the award settings through a lookup closure.
    ///
    /// The module reads no environment itself: the caller supplies the values. An unset
    /// key takes its default. A present value must be plain ASCII decimal digits inside
    /// the documented bounds; a refused value names its key and never echoes it.
    pub fn parse(
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<AwardSettings, AwardSettingsError> {
        let min = parse_bounded(
            lookup(KEY_XP_MESSAGE_MIN),
            KEY_XP_MESSAGE_MIN,
            0,
            MAX_XP_MESSAGE,
        )?;
        let max = parse_bounded(
            lookup(KEY_XP_MESSAGE_MAX),
            KEY_XP_MESSAGE_MAX,
            0,
            MAX_XP_MESSAGE,
        )?;
        if min > max {
            return Err(AwardSettingsError::new(KEY_XP_MESSAGE_MIN));
        }
        let cooldown_secs = parse_bounded(
            lookup(KEY_XP_COOLDOWN_SECS),
            KEY_XP_COOLDOWN_SECS,
            0,
            MAX_COOLDOWN_SECS,
        )?;
        Ok(AwardSettings {
            min,
            max,
            cooldown_secs,
        })
    }
}

/// Parse one optional setting value inside `lo..=hi`.
fn parse_bounded(
    raw: Option<String>,
    key: &'static str,
    lo: u32,
    hi: u32,
) -> Result<u32, AwardSettingsError> {
    let Some(raw) = raw else {
        return Ok(match key {
            KEY_XP_MESSAGE_MIN => DEFAULT_XP_MESSAGE_MIN,
            KEY_XP_MESSAGE_MAX => DEFAULT_XP_MESSAGE_MAX,
            _ => DEFAULT_XP_COOLDOWN_SECS,
        });
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(AwardSettingsError::new(key));
    }
    let value: u32 = trimmed.parse().map_err(|_| AwardSettingsError::new(key))?;
    if !(lo..=hi).contains(&value) {
        return Err(AwardSettingsError::new(key));
    }
    Ok(value)
}

/// Parse the level curve through a lookup closure.
///
/// An unset key takes [`DEFAULT_CURVE`]. A present value that is refused names its key
/// and never echoes it.
pub fn parse_curve(
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<LevelCurve, CurveSettingsError> {
    let Some(raw) = lookup(KEY_LEVEL_CURVE) else {
        return Ok(LevelCurve::default());
    };
    LevelCurve::parse(raw.trim()).map_err(|_| CurveSettingsError::new(KEY_LEVEL_CURVE))
}

/// A refused level curve setting. Names the key, never the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CurveSettingsError {
    key: &'static str,
}

impl CurveSettingsError {
    fn new(key: &'static str) -> Self {
        Self { key }
    }

    /// The configuration key that was refused.
    pub fn key(&self) -> &'static str {
        self.key
    }
}

impl fmt::Display for CurveSettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "levels config {} refused: invalid value", self.key)
    }
}

impl std::error::Error for CurveSettingsError {}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- curve parsing -----------------------------------------------------------------

    #[test]
    fn default_curve_is_the_documented_one() {
        let c = LevelCurve::default();
        assert_eq!(c.a, 5);
        assert_eq!(c.b, 50);
        assert_eq!(c.c, 100);
        assert_eq!(
            LevelCurve::default(),
            LevelCurve::parse(DEFAULT_CURVE).unwrap()
        );
    }

    #[test]
    fn a_valid_curve_is_parsed() {
        let c = LevelCurve::parse("quadratic:5,50,100").unwrap();
        assert_eq!(
            c,
            LevelCurve {
                a: 5,
                b: 50,
                c: 100
            }
        );
        let c = LevelCurve::parse("quadratic:0,0,1").unwrap();
        assert_eq!(c, LevelCurve { a: 0, b: 0, c: 1 });
        let c = LevelCurve::parse("quadratic:1,0,0").unwrap();
        assert_eq!(c, LevelCurve { a: 1, b: 0, c: 0 });
        let c = LevelCurve::parse("quadratic:0,1,0").unwrap();
        assert_eq!(c, LevelCurve { a: 0, b: 1, c: 0 });
    }

    #[test]
    fn the_largest_allowed_coefficients_are_accepted() {
        let c = LevelCurve::parse("quadratic:1000000,1000000,1000000").unwrap();
        assert_eq!(c.a, 1_000_000);
        assert_eq!(c.b, 1_000_000);
        assert_eq!(c.c, 1_000_000);
    }

    #[test]
    fn a_coefficient_above_the_cap_is_refused() {
        let e = LevelCurve::parse("quadratic:1000001,50,100").unwrap_err();
        assert_eq!(e.kind(), CurveErrorKind::CoefficientOutOfRange);
    }

    #[test]
    fn every_other_spelling_is_refused_whole() {
        for bad in [
            "",
            "quadratic",
            "quadratic:",
            "quadratic:5,50",
            "quadratic:5,50,100,1",
            "quadratic:5,50,",
            "quadratic:,50,100",
            "quadratic:5,50,100 ",
            "quadratic: 5,50,100",
            "quadratic:5, 50,100",
            "quadratic:-5,50,100",
            "quadratic:+5,50,100",
            "quadratic:5,-50,100",
            "quadratic:5,50,+100",
            "quadratic:5.0,50,100",
            "quadratic:5,50,1e2",
            "quadratic:0x5,50,100",
            "quadratic:5_0,50,100",
            "linear:5,50,100",
            "5,50,100",
            "QUADRATIC:5,50,100",
            "Quadratic:5,50,100",
            "quadratic:\u{ff15},50,100",
            "quadratic:5,50,1\u{0}00",
            "quadratic:5,50,100\n",
            "quadratic:5,50,100\t",
            "quadratic:5;50;100",
        ] {
            let e = LevelCurve::parse(bad).unwrap_err();
            assert!(
                matches!(
                    e.kind(),
                    CurveErrorKind::Malformed | CurveErrorKind::CoefficientOutOfRange
                ),
                "value {bad:?} gave {:?}",
                e.kind()
            );
        }
    }

    #[test]
    fn an_all_zero_curve_is_refused() {
        let e = LevelCurve::parse("quadratic:0,0,0").unwrap_err();
        assert_eq!(e.kind(), CurveErrorKind::ZeroCurve);
    }

    #[test]
    fn a_trailing_space_makes_the_curve_malformed_not_zero() {
        // The refusal is about the whole spelling: a space anywhere is refused before the
        // coefficients are looked at, so it is not reported as an all-zero curve.
        let e = LevelCurve::parse("quadratic:0,0,0 ").unwrap_err();
        assert_eq!(e.kind(), CurveErrorKind::Malformed);
    }

    #[test]
    fn a_curve_error_never_echoes_the_value() {
        let secret = "quadratic:SECRET,50,100";
        let e = LevelCurve::parse(secret).unwrap_err();
        let shown = format!("{e} {e:?}");
        assert!(!shown.contains("SECRET"), "{shown}");
    }

    #[test]
    fn an_unset_curve_key_takes_the_default_curve() {
        let c = parse_curve(|_| None).unwrap();
        assert_eq!(c, LevelCurve::default());
        assert_eq!(c, LevelCurve::parse(DEFAULT_CURVE).unwrap());
    }

    #[test]
    fn a_configured_curve_is_parsed_from_the_lookup() {
        let c = parse_curve(|key| (key == KEY_LEVEL_CURVE).then(|| "quadratic:1,2,3".to_string()))
            .unwrap();
        assert_eq!(c, LevelCurve { a: 1, b: 2, c: 3 });
    }

    #[test]
    fn a_refused_curve_key_is_named_and_never_echoes_the_value() {
        let e = parse_curve(|key| (key == KEY_LEVEL_CURVE).then(|| "SECRET-CURVE".to_string()))
            .unwrap_err();
        assert_eq!(e.key(), KEY_LEVEL_CURVE);
        assert!(!format!("{e} {e:?}").contains("SECRET"));
    }

    #[test]
    fn the_curve_error_names_a_stable_code() {
        let e = LevelCurve::parse("nope").unwrap_err();
        assert_eq!(e.code(), "malformed");
        assert_eq!(
            LevelCurve::parse("quadratic:0,0,0").unwrap_err().code(),
            "zero_curve"
        );
        assert_eq!(
            LevelCurve::parse("quadratic:2000000,1,1")
                .unwrap_err()
                .code(),
            "coefficient_out_of_range"
        );
    }

    // ---- curve arithmetic ---------------------------------------------------------------

    #[test]
    fn xp_to_next_matches_the_hand_computed_formula() {
        let c = LevelCurve::default();
        // 5*l^2 + 50*l + 100
        assert_eq!(c.xp_to_next(0), 100);
        assert_eq!(c.xp_to_next(1), 5 + 50 + 100);
        assert_eq!(c.xp_to_next(2), 5 * 4 + 50 * 2 + 100);
        assert_eq!(c.xp_to_next(3), 5 * 9 + 50 * 3 + 100);
        assert_eq!(c.xp_to_next(10), 5 * 100 + 50 * 10 + 100);
    }

    #[test]
    fn total_xp_for_level_is_the_hand_computed_sum() {
        let c = LevelCurve::default();
        assert_eq!(c.total_xp_for_level(0), 0);
        assert_eq!(c.total_xp_for_level(1), 100);
        assert_eq!(c.total_xp_for_level(2), 100 + 155);
        assert_eq!(c.total_xp_for_level(3), 100 + 155 + 220);
        assert_eq!(c.total_xp_for_level(4), 100 + 155 + 220 + 295);
        assert_eq!(c.total_xp_for_level(5), 100 + 155 + 220 + 295 + 380);
    }

    #[test]
    fn total_xp_for_level_is_monotonic_and_the_cap_is_respected() {
        let c = LevelCurve::default();
        let mut previous = 0;
        for level in 0..=MAX_LEVEL {
            let total = c.total_xp_for_level(level);
            assert!(total >= previous, "level {level}");
            previous = total;
        }
        // Beyond the cap the total is the cap's total: the curve stops there.
        assert_eq!(
            c.total_xp_for_level(MAX_LEVEL + 1),
            c.total_xp_for_level(MAX_LEVEL)
        );
        assert_eq!(
            c.total_xp_for_level(u32::MAX),
            c.total_xp_for_level(MAX_LEVEL)
        );
    }

    #[test]
    fn level_for_xp_is_the_level_whose_threshold_was_reached() {
        let c = LevelCurve::default();
        assert_eq!(c.level_for_xp(0), 0);
        assert_eq!(c.level_for_xp(99), 0);
        assert_eq!(c.level_for_xp(100), 1);
        assert_eq!(c.level_for_xp(254), 1);
        assert_eq!(c.level_for_xp(255), 2);
        assert_eq!(c.level_for_xp(474), 2);
        assert_eq!(c.level_for_xp(475), 3);
    }

    #[test]
    fn level_for_xp_never_exceeds_the_cap() {
        let c = LevelCurve::default();
        assert_eq!(c.level_for_xp(u64::MAX), MAX_LEVEL);
        assert_eq!(c.level_for_xp(c.total_xp_for_level(MAX_LEVEL)), MAX_LEVEL);
        assert_eq!(
            c.level_for_xp(c.total_xp_for_level(MAX_LEVEL) + 1),
            MAX_LEVEL
        );
    }

    #[test]
    fn level_for_xp_is_consistent_with_total_xp_for_level_over_a_prime_sweep() {
        let c = LevelCurve::default();
        let mut xp = 0u64;
        let prime = 2_654_435u64;
        while xp <= 3_000_000 {
            let level = c.level_for_xp(xp);
            assert!(c.total_xp_for_level(level) <= xp, "xp {xp} level {level}");
            if level < MAX_LEVEL {
                assert!(
                    c.total_xp_for_level(level + 1) > xp,
                    "xp {xp} level {level}"
                );
            }
            xp += prime;
        }
    }

    #[test]
    fn a_huge_xp_total_does_not_panic() {
        let c = LevelCurve::default();
        assert_eq!(c.level_for_xp(u64::MAX), MAX_LEVEL);
        assert_eq!(
            c.total_xp_for_level(u32::MAX),
            c.total_xp_for_level(MAX_LEVEL)
        );
        let big = LevelCurve::parse("quadratic:1000000,1000000,1000000").unwrap();
        assert_eq!(big.level_for_xp(u64::MAX), MAX_LEVEL);
        assert_eq!(
            big.total_xp_for_level(u32::MAX),
            big.total_xp_for_level(MAX_LEVEL)
        );
    }

    // ---- award settings ----------------------------------------------------------------

    #[test]
    fn award_settings_defaults_are_the_documented_values() {
        let s = AwardSettings::default();
        assert_eq!(s.min, 15);
        assert_eq!(s.max, 25);
        assert_eq!(s.cooldown_secs, 60);
    }

    #[test]
    fn award_settings_parse_reads_the_keys_through_the_lookup() {
        let s = AwardSettings::parse(|key| match key {
            KEY_XP_MESSAGE_MIN => Some("20".to_string()),
            KEY_XP_MESSAGE_MAX => Some("30".to_string()),
            KEY_XP_COOLDOWN_SECS => Some("120".to_string()),
            _ => None,
        })
        .unwrap();
        assert_eq!(s.min, 20);
        assert_eq!(s.max, 30);
        assert_eq!(s.cooldown_secs, 120);
    }

    #[test]
    fn unset_award_keys_take_the_defaults() {
        let s = AwardSettings::parse(|_| None).unwrap();
        assert_eq!(s, AwardSettings::default());
    }

    #[test]
    fn a_refused_award_key_is_named_and_never_echoes_the_value() {
        let e = AwardSettings::parse(|key| {
            (key == KEY_XP_MESSAGE_MIN).then(|| "SECRET-VALUE".to_string())
        })
        .unwrap_err();
        assert_eq!(e.key(), KEY_XP_MESSAGE_MIN);
        assert!(!format!("{e} {e:?}").contains("SECRET"));
    }

    #[test]
    fn the_award_bounds_are_enforced() {
        let bad_min_above_max = AwardSettings::parse(|key| match key {
            KEY_XP_MESSAGE_MIN => Some("30".to_string()),
            KEY_XP_MESSAGE_MAX => Some("20".to_string()),
            _ => None,
        })
        .unwrap_err();
        assert_eq!(bad_min_above_max.key(), KEY_XP_MESSAGE_MIN);

        let bad_max =
            AwardSettings::parse(|key| (key == KEY_XP_MESSAGE_MAX).then(|| "1001".to_string()))
                .unwrap_err();
        assert_eq!(bad_max.key(), KEY_XP_MESSAGE_MAX);

        let bad_cooldown =
            AwardSettings::parse(|key| (key == KEY_XP_COOLDOWN_SECS).then(|| "86401".to_string()))
                .unwrap_err();
        assert_eq!(bad_cooldown.key(), KEY_XP_COOLDOWN_SECS);
    }

    #[test]
    fn the_award_bounds_accept_their_limits() {
        let s = AwardSettings::parse(|key| match key {
            KEY_XP_MESSAGE_MIN => Some("0".to_string()),
            KEY_XP_MESSAGE_MAX => Some("1000".to_string()),
            KEY_XP_COOLDOWN_SECS => Some("86400".to_string()),
            _ => None,
        })
        .unwrap();
        assert_eq!(s.min, 0);
        assert_eq!(s.max, 1000);
        assert_eq!(s.cooldown_secs, 86_400);
    }

    #[test]
    fn a_non_numeric_award_value_is_refused() {
        for bad in [
            "",
            " ",
            "-1",
            "+1",
            "1.0",
            "abc",
            "1_0",
            "\u{ff11}",
            "99999999999999999999",
        ] {
            let e =
                AwardSettings::parse(|key| (key == KEY_XP_MESSAGE_MIN).then(|| bad.to_string()))
                    .unwrap_err();
            assert_eq!(e.key(), KEY_XP_MESSAGE_MIN, "value {bad:?}");
        }
    }

    // ---- award ---------------------------------------------------------------------------

    #[test]
    fn a_message_awards_the_injected_roll_between_min_and_max() {
        let s = AwardSettings::default();
        let c = LevelCurve::default();
        let award = award_message(&XpState::default(), 1_000, 0, &s, &c);
        assert_eq!(award.gained, 15);
        assert_eq!(award.new_xp, 15);
        assert_eq!(award.leveled_up, None);
    }

    #[test]
    fn the_roll_selects_the_amount_across_the_whole_range() {
        let s = AwardSettings::default();
        let c = LevelCurve::default();
        // max - min + 1 == 11, so roll % 11 picks 0..=10 and the amount is 15..=25.
        for roll in 0..11u64 {
            let award = award_message(&XpState::default(), 1_000, roll, &s, &c);
            assert_eq!(award.gained, 15 + roll as u32, "roll {roll}");
        }
        assert_eq!(
            award_message(&XpState::default(), 1_000, 11, &s, &c).gained,
            15
        );
    }

    #[test]
    fn a_parsed_min_equal_to_max_is_accepted_with_both_values_intact() {
        // The card allows min <= max, so a config that pins the award to one amount must
        // parse. Only a min ABOVE the max is refused.
        let s = AwardSettings::parse(|key| match key {
            KEY_XP_MESSAGE_MIN => Some("20".to_string()),
            KEY_XP_MESSAGE_MAX => Some("20".to_string()),
            _ => None,
        })
        .unwrap();
        assert_eq!(s.min, 20);
        assert_eq!(s.max, 20);
        // The same amount is awarded for every roll.
        let c = LevelCurve::default();
        for roll in [0, 1, 7, u64::MAX] {
            assert_eq!(
                award_message(&XpState::default(), 1_000, roll, &s, &c).gained,
                20
            );
        }
    }

    #[test]
    fn min_equals_max_always_awards_the_same_amount() {
        let s = AwardSettings {
            min: 7,
            max: 7,
            cooldown_secs: 60,
        };
        let c = LevelCurve::default();
        for roll in [0, 1, 2, u64::MAX] {
            assert_eq!(
                award_message(&XpState::default(), 1_000, roll, &s, &c).gained,
                7
            );
        }
    }

    #[test]
    fn the_award_is_skipped_inside_the_cooldown() {
        let s = AwardSettings::default();
        let c = LevelCurve::default();
        let state = XpState {
            xp: 40,
            last_award_at: Some(1_000),
        };
        let award = award_message(&state, 1_000 + 59, 0, &s, &c);
        assert_eq!(award.gained, 0);
        assert_eq!(award.new_xp, 40);
        assert_eq!(award.leveled_up, None);
    }

    #[test]
    fn the_award_happens_at_exactly_the_cooldown_limit() {
        let s = AwardSettings::default();
        let c = LevelCurve::default();
        let state = XpState {
            xp: 40,
            last_award_at: Some(1_000),
        };
        let award = award_message(&state, 1_000 + 60, 0, &s, &c);
        assert_eq!(award.gained, 15);
        assert_eq!(award.new_xp, 55);
    }

    #[test]
    fn a_first_message_has_no_cooldown() {
        let s = AwardSettings::default();
        let c = LevelCurve::default();
        let state = XpState {
            xp: 0,
            last_award_at: None,
        };
        let award = award_message(&state, 1_000, 0, &s, &c);
        assert_eq!(award.gained, 15);
    }

    #[test]
    fn clock_skew_awards_nothing_and_keeps_the_timestamp() {
        let s = AwardSettings::default();
        let c = LevelCurve::default();
        let state = XpState {
            xp: 40,
            last_award_at: Some(5_000),
        };
        let award = award_message(&state, 1_000, 0, &s, &c);
        assert_eq!(award.gained, 0);
        assert_eq!(award.new_xp, 40);
        assert_eq!(award.leveled_up, None);
        assert_eq!(award.last_award_at, Some(5_000));
    }

    #[test]
    fn clock_skew_awards_nothing_when_the_difference_overflows_i64() {
        // `now - last_award_at` does not fit in an i64 here: now is i64::MIN and the last
        // award was at i64::MAX. The elapsed time must be computed without wrapping, or
        // the wrapped value would look like a huge elapsed time and the award would go
        // through - and the timestamp would move backwards to i64::MIN.
        let s = AwardSettings {
            min: 15,
            max: 25,
            cooldown_secs: 1,
        };
        let c = LevelCurve::default();
        let state = XpState {
            xp: 40,
            last_award_at: Some(i64::MAX),
        };
        let award = award_message(&state, i64::MIN, 0, &s, &c);
        assert_eq!(award.gained, 0);
        assert_eq!(award.new_xp, 40);
        assert_eq!(award.leveled_up, None);
        assert_eq!(award.last_award_at, Some(i64::MAX));
    }

    #[test]
    fn a_zero_cooldown_awards_on_the_same_second() {
        let s = AwardSettings {
            min: 15,
            max: 25,
            cooldown_secs: 0,
        };
        let c = LevelCurve::default();
        let state = XpState {
            xp: 40,
            last_award_at: Some(1_000),
        };
        let award = award_message(&state, 1_000, 0, &s, &c);
        assert_eq!(award.gained, 15);
        assert_eq!(award.new_xp, 55);
    }

    #[test]
    fn the_award_saturates_at_the_maximum_xp() {
        let s = AwardSettings::default();
        let c = LevelCurve::default();
        let state = XpState {
            xp: u64::MAX,
            last_award_at: None,
        };
        let award = award_message(&state, 1_000, 0, &s, &c);
        assert_eq!(award.new_xp, u64::MAX);
        assert_eq!(award.gained, 15);
    }

    #[test]
    fn a_level_up_reports_the_old_and_the_new_level() {
        let c = LevelCurve::default();
        let s = AwardSettings::default();
        // One XP below the level 1 threshold: the member is level 0 and the award carries
        // them over the threshold into level 1.
        let state = XpState {
            xp: c.total_xp_for_level(1) - 1,
            last_award_at: None,
        };
        let award = award_message(&state, 1_000, 0, &s, &c);
        assert_eq!(award.leveled_up, Some((0, 1)));
        assert_eq!(award.new_xp, c.total_xp_for_level(1) - 1 + 15);
    }

    #[test]
    fn a_level_up_across_several_levels_at_once_reports_the_endpoints() {
        let c = LevelCurve::default();
        let s = AwardSettings {
            min: 1000,
            max: 1000,
            cooldown_secs: 60,
        };
        let state = XpState {
            xp: c.total_xp_for_level(1),
            last_award_at: None,
        };
        let award = award_message(&state, 1_000, 0, &s, &c);
        // 100 XP is level 1; 1100 XP is level 4 (the level 4 threshold is 770 and the
        // level 5 threshold is 1150).
        assert_eq!(award.leveled_up, Some((1, 4)));
    }

    #[test]
    fn the_award_never_leaves_the_configured_range() {
        let s = AwardSettings {
            min: 15,
            max: 25,
            cooldown_secs: 60,
        };
        let c = LevelCurve::default();
        let mut seed = 0x5EED_1234_ABCD_0001u64;
        for _ in 0..2_000 {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let roll = seed >> 33;
            let award = award_message(&XpState::default(), 1_000, roll, &s, &c);
            assert!(award.gained >= s.min);
            assert!(award.gained <= s.max);
        }
    }

    #[test]
    fn the_roll_is_used_modulo_the_range_width_even_for_u64_max() {
        let s = AwardSettings {
            min: 15,
            max: 25,
            cooldown_secs: 60,
        };
        let c = LevelCurve::default();
        let want = 15 + (u64::MAX % 11) as u32;
        assert_eq!(
            award_message(&XpState::default(), 1_000, u64::MAX, &s, &c).gained,
            want
        );
    }

    // ---- removal -------------------------------------------------------------------------

    #[test]
    fn removal_subtracts_and_saturates_at_zero() {
        assert_eq!(apply_removal(100, 40), 60);
        assert_eq!(apply_removal(100, 100), 0);
        assert_eq!(apply_removal(100, 140), 0);
        assert_eq!(apply_removal(0, 1), 0);
        assert_eq!(apply_removal(u64::MAX, 0), u64::MAX);
    }

    #[test]
    fn removal_can_lower_the_level() {
        let c = LevelCurve::default();
        let xp = c.total_xp_for_level(3);
        assert_eq!(c.level_for_xp(xp), 3);
        // Removing enough XP to fall back under the level 1 threshold takes the member
        // from level 3 down to level 0.
        let after = apply_removal(xp, c.total_xp_for_level(3) - c.total_xp_for_level(1) + 1);
        assert_eq!(after, c.total_xp_for_level(1) - 1);
        assert_eq!(c.level_for_xp(after), 0);
    }

    // ---- reward plan --------------------------------------------------------------------

    const ROLE_A: u64 = 5_000_001;
    const ROLE_B: u64 = 5_000_002;
    const ROLE_C: u64 = 5_000_003;
    const ROLE_PROTECTED: u64 = 5_000_004;

    fn plan(
        old_level: u32,
        new_level: u32,
        rewards: &[(u32, u64)],
        stack: bool,
        protected: &[u64],
    ) -> RewardPlan {
        let is_protected = |role: u64| protected.contains(&role);
        let req = RewardRequest {
            old_level,
            new_level,
            rewards,
            stack,
            is_protected: &is_protected,
        };
        reward_plan(&req)
    }

    #[test]
    fn an_unchanged_level_gives_an_empty_plan() {
        let p = plan(3, 3, &[(1, ROLE_A)], true, &[]);
        assert!(p.grant.is_empty());
        assert!(p.revoke.is_empty());
        assert!(p.skipped_protected.is_empty());
    }

    #[test]
    fn a_level_up_stacking_grants_every_reward_up_to_the_new_level() {
        let p = plan(0, 5, &[(1, ROLE_A), (3, ROLE_B), (9, ROLE_C)], true, &[]);
        assert_eq!(p.grant, vec![ROLE_A, ROLE_B]);
        assert!(p.revoke.is_empty());
        assert!(p.skipped_protected.is_empty());
    }

    #[test]
    fn a_level_up_without_stacking_grants_only_the_highest_reward() {
        let p = plan(0, 5, &[(1, ROLE_A), (3, ROLE_B), (9, ROLE_C)], false, &[]);
        assert_eq!(p.grant, vec![ROLE_B]);
        assert!(p.revoke.is_empty());
    }

    #[test]
    fn a_level_up_without_stacking_below_the_first_reward_grants_nothing() {
        let p = plan(0, 1, &[(3, ROLE_B)], false, &[]);
        assert!(p.grant.is_empty());
    }

    #[test]
    fn two_rewards_at_the_same_level_are_broken_by_table_order() {
        // Without stacking only one reward role is held. When two reward roles share the
        // highest level that is in reach, the FIRST one in the table wins - so the outcome
        // DOES depend on the order the rewards are written in.
        let p = plan(0, 5, &[(3, ROLE_A), (3, ROLE_B)], false, &[]);
        assert_eq!(p.grant, vec![ROLE_A]);
        assert!(p.revoke.is_empty());
        // The same two rewards written the other way round give the other role.
        let p = plan(0, 5, &[(3, ROLE_B), (3, ROLE_A)], false, &[]);
        assert_eq!(p.grant, vec![ROLE_B]);
        assert!(p.revoke.is_empty());
    }

    #[test]
    fn the_first_of_two_rewards_at_the_same_level_wins_over_a_lower_one() {
        // The tie is only about roles at the SAME level: the highest level in reach still
        // wins over a lower one, and within that level the first entry in the table wins.
        let p = plan(0, 5, &[(1, ROLE_C), (3, ROLE_A), (3, ROLE_B)], false, &[]);
        assert_eq!(p.grant, vec![ROLE_A]);
        assert!(p.revoke.is_empty());
    }

    #[test]
    fn a_level_drop_revokes_the_roles_the_new_level_no_longer_wants() {
        let p = plan(5, 2, &[(1, ROLE_A), (3, ROLE_B)], true, &[]);
        assert!(p.grant.is_empty());
        assert_eq!(p.revoke, vec![ROLE_B]);
    }

    #[test]
    fn a_level_drop_without_stacking_moves_the_member_to_the_lower_reward() {
        // Without stacking the member holds exactly one reward role: the highest one they
        // qualify for. At level 5 that is the level 3 role, at level 2 the level 1 role.
        let p = plan(5, 2, &[(1, ROLE_A), (3, ROLE_B)], false, &[]);
        assert_eq!(p.grant, vec![ROLE_A]);
        assert_eq!(p.revoke, vec![ROLE_B]);
    }

    #[test]
    fn a_level_up_keeps_the_roles_the_new_level_still_wants() {
        let p = plan(2, 5, &[(1, ROLE_A), (3, ROLE_B)], true, &[]);
        assert_eq!(p.grant, vec![ROLE_B]);
        assert!(p.revoke.is_empty());
    }

    #[test]
    fn a_protected_role_is_skipped_and_only_listed() {
        let p = plan(
            0,
            5,
            &[(1, ROLE_PROTECTED), (3, ROLE_B)],
            true,
            &[ROLE_PROTECTED],
        );
        assert_eq!(p.grant, vec![ROLE_B]);
        assert_eq!(p.skipped_protected, vec![ROLE_PROTECTED]);
        assert!(p.revoke.is_empty());
    }

    #[test]
    fn a_protected_role_is_never_revoked_either() {
        // The protected role sits at level 3, so the drop from level 5 to level 2 would
        // revoke it. The plan must not revoke it: it is only listed.
        let p = plan(
            5,
            2,
            &[(3, ROLE_PROTECTED), (1, ROLE_B)],
            true,
            &[ROLE_PROTECTED],
        );
        assert!(p.revoke.is_empty());
        assert_eq!(p.skipped_protected, vec![ROLE_PROTECTED]);
        assert!(p.grant.is_empty());
    }

    #[test]
    fn a_protected_role_that_needs_no_action_is_not_listed() {
        // The protected role is wanted at both levels, so no action is due for it and it
        // does not appear in any list.
        let p = plan(
            5,
            2,
            &[(1, ROLE_PROTECTED), (3, ROLE_B)],
            true,
            &[ROLE_PROTECTED],
        );
        assert!(p.skipped_protected.is_empty());
        assert_eq!(p.revoke, vec![ROLE_B]);
    }

    #[test]
    fn duplicate_reward_entries_are_deduplicated() {
        let p = plan(
            0,
            5,
            &[(1, ROLE_A), (1, ROLE_A), (3, ROLE_B), (3, ROLE_B)],
            true,
            &[],
        );
        assert_eq!(p.grant, vec![ROLE_A, ROLE_B]);
    }

    #[test]
    fn the_role_id_zero_is_ignored() {
        let p = plan(0, 5, &[(1, 0), (3, ROLE_B)], true, &[]);
        assert_eq!(p.grant, vec![ROLE_B]);
        let p = plan(5, 1, &[(1, 0), (3, ROLE_B)], true, &[]);
        assert_eq!(p.revoke, vec![ROLE_B]);
    }

    #[test]
    fn the_role_id_zero_is_ignored_without_stacking() {
        // Without stacking only the single highest reward role in reach is held. Role id
        // zero is not a role, so it is ignored even when it sits at the highest level: the
        // next highest real role wins and role id zero appears in no list at all.
        let p = plan(0, 5, &[(3, ROLE_B), (5, 0)], false, &[]);
        assert_eq!(p.grant, vec![ROLE_B]);
        assert!(p.revoke.is_empty());
        assert!(p.skipped_protected.is_empty());
        assert!(!p.grant.contains(&0));
        assert!(!p.revoke.contains(&0));
        assert!(!p.skipped_protected.contains(&0));
        // The same table with the zero role first: the order of the table does not make
        // role id zero win either.
        let p = plan(0, 5, &[(5, 0), (3, ROLE_B)], false, &[]);
        assert_eq!(p.grant, vec![ROLE_B]);
        assert!(!p.grant.contains(&0));
        // A drop that would revoke role id zero revokes nothing for it either.
        let p = plan(5, 1, &[(3, ROLE_B), (5, 0)], false, &[]);
        assert_eq!(p.revoke, vec![ROLE_B]);
        assert!(!p.revoke.contains(&0));
        assert!(p.grant.is_empty());
    }

    #[test]
    fn the_plan_lists_are_sorted_and_disjoint() {
        let p = plan(
            0,
            5,
            &[(1, ROLE_C), (1, ROLE_A), (3, ROLE_B), (3, ROLE_A)],
            true,
            &[],
        );
        assert_eq!(p.grant, vec![ROLE_A, ROLE_B, ROLE_C]);
        let mut all = p.grant.clone();
        all.extend(p.revoke.iter().copied());
        all.extend(p.skipped_protected.iter().copied());
        let mut sorted = all.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(all, sorted, "no role may appear twice");
    }

    #[test]
    fn the_reward_plan_is_empty_for_the_same_level_even_with_rewards() {
        let p = plan(7, 7, &[(1, ROLE_A), (2, ROLE_B)], false, &[ROLE_A]);
        assert!(p.grant.is_empty());
        assert!(p.revoke.is_empty());
        assert!(p.skipped_protected.is_empty());
    }

    #[test]
    fn a_reward_above_the_old_level_is_not_revoked_on_a_level_up() {
        // The level 5 role is out of reach at both levels, so nothing changes for it, and
        // the level 1 role is already held at level 2, so it is not granted again.
        let p = plan(2, 3, &[(5, ROLE_C), (1, ROLE_A)], true, &[]);
        assert!(p.grant.is_empty());
        assert!(p.revoke.is_empty());
    }

    #[test]
    fn a_role_the_member_already_holds_is_not_granted_again() {
        // The member is level 2 and already holds the level 1 role. The level up to 5
        // grants only the role the old level did not qualify for.
        let p = plan(2, 5, &[(1, ROLE_A), (3, ROLE_B)], true, &[]);
        assert_eq!(p.grant, vec![ROLE_B]);
        assert!(p.revoke.is_empty());
    }

    #[test]
    fn the_reward_plan_never_panics_on_extreme_levels() {
        let p = plan(u32::MAX, 0, &[(0, ROLE_A), (u32::MAX, ROLE_B)], true, &[]);
        assert!(p.grant.is_empty());
        assert_eq!(p.revoke, vec![ROLE_B]);
    }

    // ---- seeded consistency sweep -------------------------------------------------------

    fn lcg(seed: &mut u64) -> u64 {
        *seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        *seed >> 33
    }

    #[test]
    fn a_seeded_sweep_keeps_the_curve_and_the_award_consistent() {
        let c = LevelCurve::default();
        let s = AwardSettings::default();
        let mut seed = 0xC0FF_EE00_1234_5678u64;
        for _ in 0..2_000 {
            let level = (lcg(&mut seed) % (MAX_LEVEL as u64 + 1)) as u32;
            assert_eq!(
                c.level_for_xp(c.total_xp_for_level(level)),
                level,
                "level {level}"
            );
            let roll = lcg(&mut seed);
            let award = award_message(&XpState::default(), 1_000, roll, &s, &c);
            assert!(award.gained >= s.min && award.gained <= s.max);
        }
    }
}
