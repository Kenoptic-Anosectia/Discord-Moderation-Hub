# VC2c: voice-room sorting policy (pure)

Unwired and OFF by default. `src/voice_rooms/sorting.rs` plans the position moves
that put the managed rooms of one category in a configured order. It stores nothing,
talks to nothing and reads no clock: `plan(settings, rooms, hub_position, now)` maps
caller facts to a plan of position writes.

## The order and the state of a room

A room is sorted by the state priority of the configured order, then the occupancy
descending, then the creation time ascending, then the channel id ascending. The
comparator is total, so two rooms never tie. The four state codes are `looking` (the
room is looking for more members), `ask_to_join` (the room asks for a request before a
member may enter), `open` (the room carries none of the three VC2a state flags) and
`do_not_disturb` (the room is closed to new members). `nsfw` and `high_quality` are not
states of the sorter.

`looking_for_more` together with `do_not_disturb` are conflicting facts: the room is
left where it is. Two states set at once use the one the order names first. A room whose
state the order does not name is left where it is. So are a room the bot does not
manage, the hub, a managed room that claims the hub's slot and a managed room that
shares its slot with another managed room: no move ever names them.

## Settings (lookup closure; no new mode key)

Uses the existing `Mode` helper of `src/settings.rs`: `off`, `shadow`, `live`; unset,
blank or unknown reads as `off`. A bad value names its key and a stable kind and never
echoes the value. `off` plans nothing, `shadow` plans the same moves and marks them not
to apply, `live` plans the moves. `VC_SORT_ORDER` refuses the key on an unknown code, on
a code twice and on an empty entry. The cap exists because Discord rate-limits channel
position edits; the exact Discord figure is not verified here, so the cap is a setting
and not a measured limit.

| Key | Default | Accepted |
| --- | --- | --- |
| `VC_SORT_MODE` | `off` | `off`, `shadow`, `live` |
| `VC_SORT_ORDER` | `looking,ask_to_join,open,do_not_disturb` | The four codes, no code twice |
| `VC_SORT_MAX_MOVES_PER_RUN` | 5 | 1..=20 |

## The plan

The plan holds the moves, the number of moves the cap left out, the shadow flag and the
time of the plan. A room is moved exactly once and only when it does not already hold
its target position, so a category that is already in order plans nothing. The moves are
minimal: no room is written twice and no room already in place is written at all. The
cap keeps the first moves; the rest are counted in `remaining`.

## Boundaries of `VC_SORT_MAX_MOVES_PER_RUN`

| Value | Result |
| ---: | --- |
| 1 | accepted, the floor, 1 move per run |
| 20 | accepted, the ceiling, 20 moves per run |
| 0 | refused, `out_of_range` |
| 21 | refused, `out_of_range` |
| `abc` | refused, `invalid` |

## Verification and what later cards must do

Unit cases pin the literal values of every table above, the boundaries exactly at the
limit and one past it, the precedence rules and the refusal codes. A seeded sweep of
2,000 categories compares the plan with a model written from the rules and not from the
code. A sentinel case proves that no channel id and no text appears in any `Debug`,
`Display` or error.

The three `VC_SORT_*` keys are registered in `KNOWN_KEYS` and keep their names (the other
voice-room keys were brought under the same `VC_` prefix; see `VOICE-ROOMS.md`). There is no
Discord call, no storage, no runtime wiring and no startup migration: a later card reads
the settings, calls `plan`, applies the moves in the order given and removes the
`dead_code` allow. Discord enforcement, the real position rate limit and effect failure
recovery are not part of VC2c.
