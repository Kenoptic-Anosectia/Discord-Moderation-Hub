# VOICE-ROOMS - temporary voice room policy (pure)
Card VR1, `src/voice_rooms/{mod,policy}.rs`: pure core (no serenity, I/O, clock or randomness).
- **Join**: a hub join in the configured guild by a non-zero user, under the per-user cap, global
  cap and cooldown, else a stable code. **Overwrites**: the category's, unchanged, plus one owner
  overwrite allowing exactly connect, speak, move, mute; denying manage roles/channels and admin.
- **Permit** refused if the member cannot view the category, is the owner or id 0, the requester
  is not the owner, or the channel is untracked. **Leave/sweep**: `occupants` counts the leaver; the
  owner leaving a room of 2+ -> `Claimable`; an empty room -> `Cleanup` only after the grace, whoever
  left last; untracked channels are not deleted. **Rename**: per-room budget as data (2 per 600 s).
  Elapsed times use `saturating_sub`; a negative grace or rename window is `invalid_config`.
- **Name** (`sanitize_name`) is an ALLOWLIST: keep a char only if `char::is_alphanumeric()` (minus
  the Hangul fillers U+115F, U+1160, U+3164, U+FFA0, letters that draw nothing), the ASCII space or
  one of `- _ . , ' ! ? & + ( ) # :` (common in names; none forms a mention or URL path), so no
  output holds `@ < > /`. Mentions and links are stripped first, spaces collapse, the text is cut at
  100 chars, and the pass repeats until nothing changes (idempotent). Empty -> cleaned default ->
  `Voice Room`. Why: a list of what renders nothing cannot be shown complete (eight review rounds
  each found a gap); an allowlist drops every other code point by construction, with std only.
**Tests** (133 unit). Cleaner: raw-literal hostile spellings, combining marks, the cap on multi-byte
and collapsed text, the limits below, and a seeded LCG fuzz (1500 inputs): allowed chars only, <= 100
chars, no `@`, no stray space, a subsequence of the input or the default, idempotent. RED `d860e3b`
(128 passed, 10 failed) -> GREEN `ea842ab`. 21 mutants (`target/vr1-tests/org1-mut/`): 20 caught;
dropping `trim_end` after the cut is equivalent (the next pass's link step trims that space).
**Config** (read by W1; bad or negative caps/cooldown/grace = default): `VC_MODE` (off),
`VC_HUB_CHANNEL_IDS`, `VC_CATEGORY_ID` (unset = no rooms), `VC_PER_USER_CAP` (1), `VC_MAX_ROOMS`
(25), `VC_CREATE_COOLDOWN_SECS` (30), `VC_EMPTY_GRACE_SECS` (60 here, 10 in the runtime),
`VC_DEFAULT_NAME`, `VC_RENAME_BUDGET` (2), `VC_RENAME_WINDOW_SECS` (600). `VC_*` is the only
voice-room key family (owner decision Q5); see "Before and after" below.
**Not done**: runtime, commands, registration, persistence, config change (the runtime owns state and
`empty_since`; W1 removes the `dead_code` allow). DEFERRED (owner-approved): emoji and symbols are
dropped. Also dropped: non-alphabetic marks (`e`+U+0301, Indic virama, Thai tone mark). Font-blank
letters survive; `notes.txt` goes as a host, a bare IP stays. Discord's rename limit is unverified.

## Before and after (voice-room setting names)

Plain note for the owner. A setting is read by its exact name, so renaming one is a real change:
the old name stops doing anything. In the Rust code each name is one `pub const KEY_...: &str`
(a named piece of text that is fixed at compile time), so a name lives in one place and a test
can compare it with the list of known names (`KNOWN_KEYS`) and with `config.example.toml`.

Before, the voice rooms used three styles: `VOICE_ROOMS_MODE` and `VOICE_ROOM_*` (the policy
notes), `VC_*` (the runtime) and three bare names (the setup flow). Now every one starts with
`VC_`. There are no aliases: nothing is deployed and nothing reads the old names, so no old
value is carried over. If an old name is still in a `config.toml`, nothing happens for it and the
startup report lists it under "Config unknown keys" (names only).

| Before | After | Note |
| --- | --- | --- |
| `VOICE_ROOMS_MODE` | `VC_MODE` | `off`, `shadow` or `live`; default `off` |
| `VOICE_ROOM_CATEGORY_ID` | `VC_CATEGORY_ID` | one category id; a list is refused |
| `VOICE_ROOM_CREATE_COOLDOWN_SECS` | `VC_CREATE_COOLDOWN_SECS` | `0..=86400`; default 30 |
| `VOICE_ROOM_EMPTY_GRACE_SECS` | `VC_EMPTY_GRACE_SECS` | `0..=3600`; see the grace note below |
| `VOICE_ROOM_HUB_CHANNEL_ID` | `VC_HUB_CHANNEL_IDS` | now a comma-separated list of hub ids |
| `VOICE_ROOM_PER_USER_CAP` | `VC_PER_USER_CAP` | rooms one member may own; default 1 |
| `VOICE_ROOM_GLOBAL_CAP` | `VC_MAX_ROOMS` | same idea as the runtime cap, merged; `1..=500`; default 25 |
| `VOICE_ROOM_DEFAULT_NAME` | `VC_DEFAULT_NAME` | default `Voice Room` |
| `VOICE_ROOM_RENAME_BUDGET` | `VC_RENAME_BUDGET` | renames per window; default 2 |
| `VOICE_ROOM_RENAME_WINDOW_SECS` | `VC_RENAME_WINDOW_SECS` | window width; default 600 |
| `SETUP_TIMEOUT_SECS` | `VC_SETUP_TIMEOUT_SECS` | `30..=900`; default 120 (`VOICE-ROOM-STATES.md`) |
| `JOIN_REQUEST_COOLDOWN_SECS` | `VC_JOIN_REQUEST_COOLDOWN_SECS` | `10..=3600`; default 60 (`VOICE-ROOM-STATES.md`) |
| `VOICE_OVERRIDE_ROLE_IDS` | `VC_OVERRIDE_ROLE_IDS` | at most 10 roles (`VOICE-ROOM-STATES.md`) |

The three sorting keys were already `VC_SORT_MODE`, `VC_SORT_ORDER` and
`VC_SORT_MAX_MOVES_PER_RUN`; they do not change (`VOICE-ROOM-SORTING.md`). The three bare setup
names were not in the known-key list before; they are registered now.

Where the old names disagreed:
- **Global cap.** `VOICE_ROOM_GLOBAL_CAP` ("rooms that may exist at once", default 25) and
  `VC_MAX_ROOMS` ("maximum tracked rooms", default 25) are the same concept: the runtime
  uses `VC_MAX_ROOMS` as the policy's global cap. They merged into `VC_MAX_ROOMS`, so the
  stricter documented limit applies: `1..=500` (the policy had no limit).
- **Hub.** The policy took one hub id; `VC_HUB_CHANNEL_IDS` is a list (a bad entry refuses the
  whole key). The policy still decides for one hub: the wiring passes the hub joined.
- **Cooldown and grace limits.** The policy documented only "negative = invalid"; the runtime
  documents `0..=86400` (cooldown) and `0..=3600` (grace). The runtime limits apply, as they are
  the stricter ones.
- **Grace default.** One key, two defaults: the policy (claims, cleanup after the grace) uses 60
  seconds, the runtime's empty-room cleanup uses 10. This follows the earlier ruling that claims
  wait the longer time (`VOICE-ROOMS-COMMANDS.md`). Setting `VC_EMPTY_GRACE_SECS` sets both.
