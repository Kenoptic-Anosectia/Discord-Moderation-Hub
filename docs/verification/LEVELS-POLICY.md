# LEVELS-POLICY - XP and level policy (pure)
Card LV1. Module `src/levels/{mod,policy}.rs` - pure, Discord-free decision core over `LevelCurve`,
`award_message`, `apply_removal` and `reward_plan` (the shapes are in the body below). No serenity
type, no I/O, no clock read, no randomness: `now`, `roll` and every id are passed in. It enforces
these rules:
- The curve is accepted in exactly one spelling, `quadratic:A,B,C`: the literal prefix, three comma-
  separated coefficients, each plain ASCII decimal digits with no sign, space or separator. Each
  coefficient is in `0..=1_000_000` and the three are not all zero. Any other spelling is refused as
  a WHOLE and the value is never echoed. Codes: `malformed`, `coefficient_out_of_range`,
  `zero_curve`.
- The XP from level `l` to `l+1` is `A*l^2 + B*l + C`. `total_xp_for_level(l)` sums that over the
  levels below `l`; `level_for_xp(xp)` is the highest level whose threshold `xp` reached, so a total
  exactly on a threshold is that level and one XP less is the level below. The level stops at
  `MAX_LEVEL` (1000): a level above the cap has the cap's total and no total yields a level above
  the cap. The arithmetic saturates, so `u64::MAX` XP cannot panic.
- The award is `min + roll % (max - min + 1)`. The randomness is INJECTED: `roll` is any `u64` and
  the caller owns the random source, so a test reproduces the outcome. The amount is between `min`
  and `max` and the XP total saturates at `u64::MAX`. No award happens while `now - last_award_at`
  is below the cooldown; at exactly the cooldown it is awarded. A `now` EARLIER than the last award
  (clock skew) awards nothing and leaves the timestamp where it was: it never moves backwards. The
  elapsed time is computed without wrapping, so a difference that does not fit in an `i64` counts as
  "not elapsed" and still awards nothing. `apply_removal` saturates at zero, so the level derived
  from the lower total can go DOWN; it does not touch the roles, the caller turns the new level into
  a plan.
- The reward table says which role belongs to which level. The policy derives the role set of the
  old level and of the new level: with `stack`, every reward role at or below that level; without
  it, only the single highest reward role at or below that level. When two reward roles share that
  highest level, the FIRST one in the table wins, so the outcome DEPENDS on the order the rewards
  are written in - the wiring card must not put two roles at one level unless it wants the first
  one. The plan is the CHANGE between those sets: `grant` holds the roles the new level wants that
  the old level did not, and `revoke` the roles the old level held that the new level no longer
  wants, which is how a level drop after an XP removal revokes. A role the member already holds and
  keeps is in neither list, and an unchanged level gives an empty plan. A PROTECTED reward role is
  never granted and never revoked: it is only listed in `skipped_protected`. Role id zero is ignored
  in BOTH modes: without stacking it is ignored even at the highest level, and the next highest real
  role wins. The three lists are sorted, deduplicated and disjoint.
- Config keys (READ by the wiring card, not by this module, which reads no env var and no file;
  these rules are a REQUIREMENT for that card, not behaviour this module enforces). Each is parsed
  through a lookup closure: `XP_MESSAGE_MIN` default `15`, plain digits, `0..=1000`, not above the
  max (a min EQUAL to the max is accepted); `XP_MESSAGE_MAX` default `25`, plain digits, `0..=1000`;
  `XP_COOLDOWN_SECS` default `60`, plain digits, `0..=86400`; `LEVEL_CURVE` default
  `quadratic:5,50,100`, the exact spelling above. A refused key is named, never valued.
Tested: 64 unit tests in `src/levels/policy.rs`. RED evidence: commit `48933b8` ran the suite
against a non-functional scaffold - `test result: FAILED. 9 passed; 44 failed` (the 9 that passed
are the ones the type definitions alone satisfy). Then implemented in `7fab883`; review rounds 1 and
2 added 5 more.
Mutation evidence: 13 deliberate mutations, each caught by a named test, each restored from `git
show HEAD` afterwards. Caught by the cooldown boundary:
`the_award_happens_at_exactly_the_cooldown_limit`; the highest-only rule:
`a_level_up_without_stacking_grants_only_the_highest_reward`; the removal saturation:
`removal_subtracts_and_saturates_at_zero`; the level threshold:
`level_for_xp_is_the_level_whose_threshold_was_reached`; the coefficient cap:
`the_largest_allowed_coefficients_are_accepted`; the protected rule on the grant side and on the
revoke side: `a_protected_role_is_skipped_and_only_listed`,
`a_protected_role_is_never_revoked_either`; the award amount:
`a_message_awards_the_injected_roll_between_min_and_max`; the curve trim and the unset curve key:
`a_refused_curve_key_is_named_and_never_echoes_the_value`,
`an_unset_curve_key_takes_the_default_curve`; the clock-skew arithmetic (`saturating_sub` ->
`wrapping_sub`): `clock_skew_awards_nothing_when_the_difference_overflows_i64`; the tie-break (`>`
-> `>=`): `two_rewards_at_the_same_level_are_broken_by_table_order` and
`the_first_of_two_rewards_at_the_same_level_wins_over_a_lower_one`; the `min == max` bound (`>` ->
`>=`): `a_parsed_min_equal_to_max_is_accepted_with_both_values_intact`; the non-stack role id zero
guard (removed): `the_role_id_zero_is_ignored_without_stacking`. One mutation SURVIVES and is
EQUIVALENT: `LevelCurve::default()` -> `LevelCurve::parse(DEFAULT_CURVE)`, the same curve.
NOT done: no runtime, no Discord registration, no commands, no event wiring, no `.env` / `config.rs`
change, no persistence (the XP total is plain data for LV2), no `/rank` or `/leaderboard`, no role
writes (the plan lists role ids; `src/roles/` does the grant and the revoke). `mod levels;` in
`src/main.rs` is the only change outside this module, and this module is NOT called from `main.rs`:
nothing here runs. The module-level `#![allow(dead_code)]` in `src/levels/mod.rs` is temporary;
wiring card W5 removes it.
