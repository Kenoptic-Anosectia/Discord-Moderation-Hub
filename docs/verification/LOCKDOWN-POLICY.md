# LK1 lockdown policy (pure decision core)

Source: LATER.md WICK GAP ANALYSIS item (c); Wick `lockdown` and auto-lockdown.
Code: `src/lockdown/policy.rs`. It decides; a later runtime card applies through Discord.
Ships OFF. No serenity type, clock read, I/O or randomness; time is injected unix seconds.

## Settings (lookup closure, K06 helpers; a bad value names the KEY only)

    LOCKDOWN_MODE                off | shadow | live (default off; unknown reads as off)
    LOCKDOWN_AUTO                off | log | lock    (default off; unknown reads as off)
    LOCKDOWN_AUTO_MENTIONS       3..=100, default 10
    LOCKDOWN_AUTO_WINDOW_SECS    3..=300, default 10
    LOCKDOWN_AUTO_MESSAGES       1..=20, default 2
    LOCKDOWN_DURATION_SECS       60..=86400, default 900
    LOCKDOWN_AUTO_SCOPE          channel | guild (default channel; other value is an error)
    LOCKDOWN_EXEMPT_ROLE_IDS     id list, at most 20 (the runtime resolves author_exempt)
    LOCKDOWN_MAX_CHANNELS        1..=500, default 50 (hard bound on channels locked at once)

## Functions (state is per guild; all return the new state and actions)

    observe(state, facts, settings, priors)        one message; priors = runtime's overwrites
    plan_lock(state, scope, until, by, settings, now)
    plan_unlock(state, scope, now)
    expire(state, now)

Actions: DenySend, RestoreSend{prior: Allow|Deny|Inherit}, StaffAlert{code}, Announce{code}.
Each carries `shadow`. There is no ban, kick or timeout action by construction.

## Rules

- Bots, exempt authors and `Unknown` exempt status never trigger.
- A message offends at >= LOCKDOWN_AUTO_MENTIONS distinct mentions; @everyone/@here by a
  non-exempt author counts as the full threshold. LOCKDOWN_AUTO_MESSAGES offending messages
  by one author in one channel within the window (inclusive) trigger.
- `log` only emits StaffAlert; `shadow` marks every action shadow; `off` emits no new action.
- A locked channel (or a guild lock) is never re-locked: same input, same state, no actions.
- Restore returns exactly the recorded prior; `Unknown` restores to Inherit plus a
  `lockdown_prior_unknown` alert, never Allow.
- Every call expires first. The clock is a high-water mark, so a clock that goes backwards
  never extends a lock and a lock start is clamped to it. `until` <= now is refused
  (`lockdown_bad_until`); a later `until` is clamped to now + 86400.
- A guild lock is one record. Channels beyond LOCKDOWN_MAX_CHANNELS are not locked and one
  `lockdown_channel_cap` alert reports it. The auto trigger channel is locked first.
- Expiry and unlock always run, even in mode off, so a lock can always be undone.
- Tracked author windows are bounded (1024); the oldest is evicted.

## Stable codes

    deny_send restore_send lockdown_auto_triggered lockdown_channel_cap
    lockdown_prior_unknown lockdown_bad_until lockdown_started lockdown_ended

## Verification

33 unit tests incl. a seeded 20,000-sequence sweep (bound, deny/restore pairing, empty after
expiry, determinism, no panic) and a no-id Debug sentinel test.
