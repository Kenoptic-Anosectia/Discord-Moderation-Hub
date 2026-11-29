//! Levels runtime configuration (LV2).
//!
//! Pure parsing of the `LEVELS_*` / `LEVEL_*` keys through a lookup closure
//! (`Fn(&str) -> Option<String>`). The module reads no environment and no file: the wiring
//! card supplies the values and stages the keys in `.env.example`.
//!
//! The four XP award keys and the curve key are parsed by `policy::AwardSettings::parse` and
//! `policy::parse_curve`, unchanged.
//!
//! Fail-closed rule: a refused key is listed in [`LevelsSettings::invalid_keys`] and the
//! feature runs OFF ([`LevelsSettings::effective_mode`]). The list holds key NAMES only, so a
//! value can never leak through it.

use super::policy::{parse_curve, AwardSettings, LevelCurve, MAX_LEVEL};
use crate::settings::{parse_id_list, parse_mode, Mode};

/// Environment key holding the feature mode (`off`, `shadow`, `live`).
pub const KEY_MODE: &str = "LEVELS_MODE";
/// Environment key holding the reward table, `level=roleid` pairs separated by commas.
pub const KEY_REWARDS: &str = "LEVEL_REWARDS";
/// Environment key saying whether reward roles stack (`true`/`false`/`on`/`off`).
pub const KEY_REWARD_STACK: &str = "LEVEL_REWARD_STACK";
/// Environment key holding the optional channel the level-up message is posted to.
pub const KEY_LEVEL_UP_CHANNEL: &str = "LEVEL_UP_CHANNEL_ID";
/// Most reward entries one table may hold.
pub const MAX_REWARDS: usize = 50;

/// The parsed levels settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LevelsSettings {
    /// The requested mode. `Off` unless the feature is switched on explicitly.
    pub mode: Mode,
    /// The reward table in the order it was written: `(level, role id)`.
    pub rewards: Vec<(u32, u64)>,
    /// Whether every reward role at or below the level is held (true) or only the highest.
    pub stack: bool,
    /// The channel the level-up message goes to. `None` means no message is posted.
    pub level_up_channel_id: Option<u64>,
    /// The XP award settings (LV1).
    pub award: AwardSettings,
    /// The level curve (LV1).
    pub curve: LevelCurve,
    /// The home guild. The wiring card supplies it; there is no key for it here.
    pub guild_id: Option<u64>,
    /// Keys whose value was refused. The feature stays off while this is not empty.
    pub invalid_keys: Vec<&'static str>,
}

impl LevelsSettings {
    /// True when every configured value was accepted.
    pub fn is_usable(&self) -> bool {
        self.invalid_keys.is_empty()
    }

    /// The mode the feature actually runs in: `Off` when any value was refused.
    pub fn effective_mode(&self) -> Mode {
        if self.is_usable() {
            self.mode
        } else {
            Mode::Off
        }
    }

    /// The home guild, or `None` when it is unset or zero (the feature then fails closed).
    pub fn home_guild(&self) -> Option<u64> {
        self.guild_id.filter(|id| *id != 0)
    }
}

/// Read one key through the lookup closure, treating a blank value as unset.
fn read(lookup: &impl Fn(&str) -> Option<String>, key: &str) -> Option<String> {
    lookup(key).filter(|raw| !raw.trim().is_empty())
}

/// Parse the stack flag: `true`/`on` or `false`/`off`, any case. Anything else is refused.
fn parse_stack(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "on" => Some(true),
        "false" | "off" => Some(false),
        _ => None,
    }
}

/// Plain ASCII decimal digits only: no sign, no space, no separator, no Unicode digit.
fn plain_u64(raw: &str) -> Option<u64> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

/// Parse the reward table `level=roleid,level=roleid,...`, keeping the written order.
///
/// The whole table is refused on any bad entry: a half-read table would silently drop a
/// reward. Levels are `1..=MAX_LEVEL`, role ids are non-zero, no role may appear twice, and a
/// level may appear twice only when rewards stack (without stacking the policy would have to
/// pick one of two roles at the same level by table order).
fn parse_rewards(raw: &str, stack: bool) -> Option<Vec<(u32, u64)>> {
    let mut table: Vec<(u32, u64)> = Vec::new();
    for entry in raw.split(',') {
        let (level, role) = entry.split_once('=')?;
        let level = plain_u64(level.trim())?;
        let role = plain_u64(role.trim())?;
        if level == 0 || level > u64::from(MAX_LEVEL) || role == 0 {
            return None;
        }
        let level = level as u32;
        if table.iter().any(|(_, r)| *r == role) {
            return None;
        }
        if !stack && table.iter().any(|(l, _)| *l == level) {
            return None;
        }
        table.push((level, role));
        if table.len() > MAX_REWARDS {
            return None;
        }
    }
    Some(table)
}

/// Parse every levels key. `lookup` is the only source of values.
///
/// Safe-failure rules:
/// - `LEVELS_MODE` unset: off. A present value that is not `off`, `shadow` or `live` is a typo:
///   the key is refused and the feature is off.
/// - A present value that is refused (rewards, stack flag, channel id, or any LV1 key) puts its
///   key in `invalid_keys` and the feature is off. A refused reward table is never partly kept.
/// - A blank value of one of this module's own keys counts as unset. (The LV1 keys keep their
///   own rule: a blank value there is refused.)
/// - The home guild is an argument, not a key. An unset or zero guild is not an error here;
///   the runtime fails closed on it.
pub fn levels_settings(
    lookup: impl Fn(&str) -> Option<String>,
    guild_id: Option<u64>,
) -> LevelsSettings {
    let mut invalid: Vec<&'static str> = Vec::new();

    let mode_raw = read(&lookup, KEY_MODE);
    let mode = parse_mode(KEY_MODE, mode_raw.as_deref()).unwrap_or(Mode::Off);
    if let Some(raw) = &mode_raw {
        // `parse_mode` maps every unknown word to `Off`; only the literal "off" is not a typo.
        if mode == Mode::Off && !raw.trim().eq_ignore_ascii_case("off") {
            invalid.push(KEY_MODE);
        }
    }

    let stack = match read(&lookup, KEY_REWARD_STACK) {
        None => true,
        Some(raw) => parse_stack(&raw).unwrap_or_else(|| {
            invalid.push(KEY_REWARD_STACK);
            true
        }),
    };

    let rewards = match read(&lookup, KEY_REWARDS) {
        None => Vec::new(),
        Some(raw) => parse_rewards(&raw, stack).unwrap_or_else(|| {
            invalid.push(KEY_REWARDS);
            Vec::new()
        }),
    };

    let level_up_channel_id = match read(&lookup, KEY_LEVEL_UP_CHANNEL) {
        None => None,
        Some(raw) => match parse_id_list(KEY_LEVEL_UP_CHANNEL, Some(&raw)) {
            Ok(ids) if ids.len() == 1 => Some(ids[0]),
            _ => {
                invalid.push(KEY_LEVEL_UP_CHANNEL);
                None
            }
        },
    };

    let award = AwardSettings::parse(&lookup).unwrap_or_else(|e| {
        invalid.push(e.key());
        AwardSettings::default()
    });
    let curve = parse_curve(&lookup).unwrap_or_else(|e| {
        invalid.push(e.key());
        LevelCurve::default()
    });

    invalid.sort_unstable();
    invalid.dedup();

    LevelsSettings {
        mode,
        rewards,
        stack,
        level_up_channel_id,
        award,
        curve,
        guild_id,
        invalid_keys: invalid,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::levels::policy::{
        DEFAULT_CURVE, DEFAULT_XP_COOLDOWN_SECS, DEFAULT_XP_MESSAGE_MAX, DEFAULT_XP_MESSAGE_MIN,
        KEY_LEVEL_CURVE, KEY_XP_COOLDOWN_SECS, KEY_XP_MESSAGE_MAX, KEY_XP_MESSAGE_MIN,
    };

    const GUILD: u64 = 1_000_001;
    const SECRET: &str = "s3cr3t-value-9f2c";

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    fn with(pairs: &[(&str, &str)]) -> LevelsSettings {
        levels_settings(env(pairs), Some(GUILD))
    }

    #[test]
    fn nothing_set_is_off_with_the_documented_defaults() {
        let s = with(&[]);
        assert_eq!(s.mode, Mode::Off);
        assert_eq!(s.effective_mode(), Mode::Off);
        assert!(s.is_usable());
        assert!(s.rewards.is_empty());
        assert!(s.stack, "LEVEL_REWARD_STACK defaults to true");
        assert_eq!(s.level_up_channel_id, None);
        assert_eq!(s.award.min, DEFAULT_XP_MESSAGE_MIN);
        assert_eq!(s.award.max, DEFAULT_XP_MESSAGE_MAX);
        assert_eq!(s.award.cooldown_secs, DEFAULT_XP_COOLDOWN_SECS);
        assert_eq!(s.curve, LevelCurve::parse(DEFAULT_CURVE).unwrap());
        assert_eq!(s.guild_id, Some(GUILD));
    }

    #[test]
    fn a_full_live_configuration_is_read() {
        let s = with(&[
            (KEY_MODE, "live"),
            (KEY_REWARDS, "5=111, 10 = 222,20=333"),
            (KEY_REWARD_STACK, "false"),
            (KEY_LEVEL_UP_CHANNEL, "4000001"),
            (KEY_XP_MESSAGE_MIN, "10"),
            (KEY_XP_MESSAGE_MAX, "12"),
            (KEY_XP_COOLDOWN_SECS, "30"),
            (KEY_LEVEL_CURVE, "quadratic:1,2,3"),
        ]);
        assert!(s.is_usable(), "{:?}", s.invalid_keys);
        assert_eq!(s.effective_mode(), Mode::Live);
        assert_eq!(s.rewards, vec![(5, 111), (10, 222), (20, 333)]);
        assert!(!s.stack);
        assert_eq!(s.level_up_channel_id, Some(4_000_001));
        assert_eq!(s.award.min, 10);
        assert_eq!(s.award.max, 12);
        assert_eq!(s.award.cooldown_secs, 30);
        assert_eq!(s.curve, LevelCurve { a: 1, b: 2, c: 3 });
    }

    #[test]
    fn the_reward_table_keeps_the_order_it_was_written_in() {
        let s = with(&[(KEY_REWARDS, "20=333,5=111,10=222")]);
        assert_eq!(s.rewards, vec![(20, 333), (5, 111), (10, 222)]);
    }

    #[test]
    fn mode_is_case_insensitive_and_shadow_is_read() {
        assert_eq!(with(&[(KEY_MODE, " SHADOW ")]).mode, Mode::Shadow);
        assert_eq!(with(&[(KEY_MODE, "Live")]).mode, Mode::Live);
        assert_eq!(with(&[(KEY_MODE, "off")]).mode, Mode::Off);
        assert!(with(&[(KEY_MODE, "off")]).is_usable());
    }

    #[test]
    fn a_mode_typo_is_refused_by_key_and_the_feature_stays_off() {
        let s = with(&[(KEY_MODE, SECRET)]);
        assert_eq!(s.invalid_keys, vec![KEY_MODE]);
        assert_eq!(s.effective_mode(), Mode::Off);
        assert!(
            !format!("{s:?}").contains(SECRET),
            "the value must not be echoed"
        );
    }

    #[test]
    fn every_hostile_reward_spelling_is_refused_as_a_whole_naming_only_the_key() {
        let hostile = [
            "5",                         // no equals
            "=111",                      // no level
            "5=",                        // no role
            "5=111,",                    // trailing comma
            ",5=111",                    // leading comma
            "5=111,,6=222",              // empty entry
            "5=111=2",                   // two equals
            "0=111",                     // level zero
            "1001=111",                  // above MAX_LEVEL
            "5=0",                       // role id zero
            "-5=111",                    // sign
            "+5=111",                    // sign
            "5=-111",                    // sign
            "5.0=111",                   // not an integer
            "5=1e3",                     // exponent
            "5=111;6=222",               // wrong separator
            "5:111",                     // wrong separator
            "\u{663}=111",               // Arabic-Indic digit
            "5=\u{661}\u{662}",          // Arabic-Indic digit
            "5=99999999999999999999999", // overflows u64
            "99999999999=111",           // overflows u32
            "5=111,5=222,6=111",         // the same role twice
            "abc",                       // words
        ];
        for raw in hostile {
            let s = with(&[(KEY_MODE, "live"), (KEY_REWARDS, raw)]);
            assert_eq!(s.invalid_keys, vec![KEY_REWARDS], "{raw:?} must be refused");
            assert_eq!(s.effective_mode(), Mode::Off, "{raw:?}");
            assert!(
                s.rewards.is_empty(),
                "a refused table is never partly kept: {raw:?}"
            );
        }
    }

    #[test]
    fn a_reward_table_with_too_many_entries_is_refused() {
        let ok: Vec<String> = (1..=MAX_REWARDS as u32)
            .map(|l| format!("{l}={}", l + 100))
            .collect();
        assert!(with(&[(KEY_REWARDS, &ok.join(","))]).is_usable());
        let too_many: Vec<String> = (1..=MAX_REWARDS as u32 + 1)
            .map(|l| format!("{l}={}", l + 100))
            .collect();
        assert_eq!(
            with(&[(KEY_REWARDS, &too_many.join(","))]).invalid_keys,
            vec![KEY_REWARDS]
        );
    }

    #[test]
    fn the_level_bounds_are_inclusive() {
        let s = with(&[(KEY_REWARDS, "1=111,1000=222")]);
        assert!(s.is_usable());
        assert_eq!(s.rewards, vec![(1, 111), (1000, 222)]);
    }

    #[test]
    fn two_roles_at_one_level_need_stacking() {
        let stacked = with(&[(KEY_REWARDS, "5=111,5=222"), (KEY_REWARD_STACK, "true")]);
        assert!(stacked.is_usable());
        assert_eq!(stacked.rewards, vec![(5, 111), (5, 222)]);
        let single = with(&[(KEY_REWARDS, "5=111,5=222"), (KEY_REWARD_STACK, "false")]);
        assert_eq!(single.invalid_keys, vec![KEY_REWARDS]);
    }

    #[test]
    fn the_stack_flag_accepts_four_spellings_and_refuses_the_rest() {
        for (raw, want) in [
            ("true", true),
            ("ON", true),
            ("false", false),
            (" off ", false),
        ] {
            let s = with(&[(KEY_REWARD_STACK, raw)]);
            assert!(s.is_usable(), "{raw}");
            assert_eq!(s.stack, want, "{raw}");
        }
        for raw in ["", "yes", "1", "maybe", SECRET] {
            let s = with(&[(KEY_REWARD_STACK, raw)]);
            if raw.is_empty() {
                assert!(s.is_usable() && s.stack, "blank is unset");
            } else {
                assert_eq!(s.invalid_keys, vec![KEY_REWARD_STACK], "{raw}");
            }
        }
    }

    #[test]
    fn the_level_up_channel_is_one_plain_id_or_refused() {
        assert_eq!(
            with(&[(KEY_LEVEL_UP_CHANNEL, "4000001")]).level_up_channel_id,
            Some(4_000_001)
        );
        for raw in ["0", "1,2", "-1", "abc", "4000001x", SECRET] {
            let s = with(&[(KEY_LEVEL_UP_CHANNEL, raw)]);
            assert_eq!(s.invalid_keys, vec![KEY_LEVEL_UP_CHANNEL], "{raw}");
            assert_eq!(s.level_up_channel_id, None);
        }
    }

    #[test]
    fn the_lv1_keys_are_refused_by_name_through_the_policy_parsers() {
        for (key, raw) in [
            (KEY_XP_MESSAGE_MIN, "abc"),
            (KEY_XP_MESSAGE_MAX, "1001"),
            (KEY_XP_COOLDOWN_SECS, "86401"),
            (KEY_LEVEL_CURVE, "quadratic:0,0,0"),
            (KEY_LEVEL_CURVE, "linear:1,2,3"),
        ] {
            let s = with(&[(KEY_MODE, "live"), (key, raw)]);
            assert_eq!(s.invalid_keys, vec![key], "{key}={raw}");
            assert_eq!(s.effective_mode(), Mode::Off);
        }
        // min above max is refused through the max/min pair, naming the min key.
        let s = with(&[(KEY_XP_MESSAGE_MIN, "30"), (KEY_XP_MESSAGE_MAX, "20")]);
        assert_eq!(s.invalid_keys, vec![KEY_XP_MESSAGE_MIN]);
    }

    #[test]
    fn several_refused_keys_are_all_named_once_and_sorted() {
        let s = with(&[
            (KEY_MODE, "live"),
            (KEY_REWARDS, "x"),
            (KEY_LEVEL_UP_CHANNEL, "y"),
            (KEY_REWARD_STACK, "z"),
            (KEY_LEVEL_CURVE, "w"),
        ]);
        let mut want = vec![
            KEY_REWARDS,
            KEY_LEVEL_UP_CHANNEL,
            KEY_REWARD_STACK,
            KEY_LEVEL_CURVE,
        ];
        want.sort_unstable();
        assert_eq!(s.invalid_keys, want);
    }

    #[test]
    fn an_unset_or_zero_guild_has_no_home_guild() {
        assert_eq!(levels_settings(env(&[]), None).home_guild(), None);
        assert_eq!(levels_settings(env(&[]), Some(0)).home_guild(), None);
        assert_eq!(
            levels_settings(env(&[]), Some(GUILD)).home_guild(),
            Some(GUILD)
        );
    }
}
