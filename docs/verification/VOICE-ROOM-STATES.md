# VC2a: voice-room states and setup (pure)

Unwired and OFF by default. VC2b will render fixed buttons and a name modal in Discord's
built-in voice-channel chat. No second text channel and no message-content intent.

- Button codes: `looking`, `ask_to_join`, `do_not_disturb`, `nsfw`, `high_quality`,
  `name_room`, `done`. Buttons set the desired flag rather than inverting it on retry.
  Looking and DND clear each other when switched on and report which was cleared.
  A conflicting input snapshot keeps DND. Name opens a modal; Done dismisses the setup UI
  without changing naming eligibility. NSFW activation needs positive owner age access,
  even for a deputy. HQ grants the lesser of requested bitrate and the current tier cap.
- `RoomView` projects owner, lock and limit from the existing room row. VC2b must fetch
  current room and deputy rows via the repository (VR4), including for modal submissions.
  A role override alone grants no authority. Failed authority reads must not use stale rows.
- Naming starts from the creation timestamp. At the deadline, keep the existing default
  name (no deletion). Timed-out rooms still accept one valid submission. The modal accepts
  at most 100 Unicode scalar values and applies VR1 sanitation (including dropping emoji);
  a name that cleans to nothing is refused, not replaced with the fallback.
- Banned, rejected or unknown access is refused before any override. For NSFW rooms only
  staff bypass the positive age check. Staff and music-bot overrides bypass ask-to-join,
  DND, lock and the room limit. Other members need a current explicit CONNECT grant to
  bypass those closure flags, and must still be below the occupancy limit to enter.
- Ask-to-join queues up to 10 distinct requesters, each for 120 seconds. Denial is a timed
  cooldown, not a VR3 rejection. Approval needs a current owner/deputy, an unexpired request,
  ask-to-join still enabled, and current member and VR3/VR4 permit eligibility. Approval
  yields a CONNECT grant intent; it does not reserve a slot or write a permission.

## Settings (lookup closure; no new mode key)

Uses the existing `VC_MODE` (`off`/`shadow`/`live`; unset/unknown = off). A bad value yields its
key and a stable kind; VC2b must disable this flow on error and honor inherited readiness.

| Key | Default | Accepted |
| --- | --- | --- |
| `VC_SETUP_TIMEOUT_SECS` | 120 | 30..=900 seconds |
| `VC_JOIN_REQUEST_COOLDOWN_SECS` | 60 | 10..=3600 seconds |
| `VC_OVERRIDE_ROLE_IDS` | empty | At most 10 role entries across the two parsed lists |

All three keys are registered in `KNOWN_KEYS` and carry the `VC_` prefix (owner decision Q5). They
were `SETUP_TIMEOUT_SECS`, `JOIN_REQUEST_COOLDOWN_SECS` and `VOICE_OVERRIDE_ROLE_IDS`; the old
names are not read and have no alias (see `VOICE-ROOMS.md`, "Before and after").

Role syntax: `staff:101,102;music_bot:103` (either group may be omitted). An untagged CSV
uses the non-staff class. IDs are deduplicated within each group; staff wins if both match.

## Verification and runtime limits

Unit cases exercise literal outcomes, settings bounds, refusal precedence and diagnostic
redaction. A seeded sweep runs 20,000 sequences of 24 steps with injected extreme times.
VC2b owns effect application, room-scoped state, interaction identity, authoritative access
facts, expiry scheduling and keeping grants consistent with current membership and blocks.
Pending requests are count-bounded; denial cooldown records are time-pruned, not count-capped.
VC2b must pass a sane clock: a request stamped later than `now` cannot be decided and still
holds a slot. Ten requests stamped `i64::MAX` fill the queue for any realistic `now`.
`direct_join` treats the owner like any member, but Discord lets `MOVE_MEMBERS` holders bypass
the user limit. VC2b must not enforce `room_full` against the owner or deputies.
Discord enforcement, persistence and effect failure recovery are not part of VC2a.
