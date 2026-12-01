# SUGGESTIONS-POLICY — pure suggestion decision core (SG1)

`src/suggestions/policy.rs` decides from caller facts. No serenity type, no I/O,
no clock, no randomness. Time is an injected Unix second. Settings come from a
lookup closure and the K06 helpers. Ships off. `main.rs` gained only
`mod suggestions;`.

## Rules
- Parse fails closed. Unset or blank takes the default. A bad value names the
  KEY only. Unknown `SUGGEST_MODE` is off. Other bad tokens error.
- Submit trims, then counts Unicode scalars. Control and zero-width characters
  on the raw text are refused first. Mentions-only or links-only text is
  refused. `@everyone` / `@here` (any case, even mid-token), `<@id>`, `<@!id>`,
  `<@&id>` and `<#id>` are neutralised. Off returns `mode_off` before other
  checks. Shadow returns the live draft with `shadow` set; do not persist it.
- Vote: one user, one set. A switch removes the other set first. Self up/down
  follows the setting; clear is always allowed. Only while Open. An Open
  suggestion already past expiry is `expired` and unchanged. Cap is 5,000.
- Decide: Unknown is `staff_unknown`, No is `not_staff`. Open may become
  Approved or Denied. Approved may become Implemented. Denied, Withdrawn,
  Expired and Implemented are terminal. A required reason is 1..=500 after
  trim. Every supplied reason is sanitised. Implement never requires one.
- Withdraw: author only, and only while Open.
- `expire_due` lists Open suggestions strictly older than the window, in input
  order. Age equal to the window is not due. Zero days or off returns nothing.
  Shadow returns the same ids; do not apply them. `apply_expiry` is the apply
  step and marks shadow.
- `render_plan` carries counts, net, a state code, and the sanitised reason and
  text. Counts come from the sets. Debug and Display print codes and counts.

## Keys (read by the wiring card, not here)
- `SUGGEST_MODE`: default `off`. `off|shadow|live`; anything else is off.
- `SUGGEST_MAX_OPEN_PER_USER`: default 3, bounds 1..=20.
- `SUGGEST_COOLDOWN_SECS`: default 300, bounds 0..=86400. 0 disables.
- `SUGGEST_MIN_LEN`: default 10, bounds 1..=200.
- `SUGGEST_MAX_LEN`: default 1000, bounds 50..=2000.
- `SUGGEST_EXPIRE_DAYS`: default 30, bounds 0..=365. 0 disables.
- `SUGGEST_ALLOW_SELF_VOTE`: default false. Only `true` or `false`.
- `SUGGEST_REASON_REQUIRED_FOR`: default `deny`. `approve|deny|both|none`.
- `SUGGEST_STAFF_ROLE_IDS`: empty. Comma ids, at most 20 raw entries.

Exactly at a bound is accepted. One past is refused. Cooldown elapsed equal to
the setting is allowed. A clock that moves backwards stays in cooldown.

## Tests and RED
22 tests. Literal tables, a scripted sequence, and seed `0x5EED_5A11` for
20,000 operations. RED `0edabeb`: stub parse, 22 failed, 0 passed, exit 101.

## Mutations, each exit 101
open cap `>=` to `>`, cooldown `<` to `<=`, mode off removed, mode after
length, cap after cooldown, actor after length, shadow cleared:
`submit_cap_cooldown_and_precedence`. min `<` to `<=`, max `>` to `>=`,
zero-width before control, mentions left live: `submit_length_and_text_table`.
expire `>` to `>=`, off `expire_due` lists ids: `expire_boundary_modes_and_apply`.
vote cap `>=` to `>`, self-vote inverted, clear refused, other set kept:
`vote_switch_clear_self_and_cap`. reason `>` to `>=`, staff unknown accepted,
not-staff accepted, terminal check removed, implement from Open: `decide_*`.
staff list `>` to `>=`: `staff_roles_sort_dedup_and_cap_at_20`. vote ignores
expiry, and expire-days 0 still due in the helper: `vote_on_due_*`.

## Not done
No command, post, or repository. Persist only when `shadow` is false. The
caller assigns nonzero ids, passes the open count and last submit time, and
turns staff role ids into `Tri`. Markdown in text is kept. Channel mentions
are neutralised. `min_len > max_len` parses; submits then fail length.
