# Audit-log outbox policy (AL1a)

This module provides rules for a future audit-log retry queue. The caller supplies plain Rust
values, such as a channel scope, a row count or a timestamp. Nothing here talks to Discord,
reads or writes SQLite, reads the environment, or reads the clock.

## Policy decisions

- `may_enqueue` accepts only ordinary guild channels that are not excluded. DMs and ticket
  channels are refused even if the caller did not mark them excluded.
- `log_channel_usable` refuses an unset (zero) ID. A nonzero ID does not prove the channel exists.
- `truncate_text` keeps text that fits. Otherwise it takes the longest whole-character prefix
  that leaves room for ` [truncated]`, or returns empty if the marker cannot fit. The limit is
  in bytes: a Unicode character is not split, but a base letter and its combining mark may be
  separated. `MAX_PAYLOAD_BYTES` is 16 KiB; the caller supplies the actual limit.
- `backoff_secs` starts at 5 seconds for attempt 0, doubles per attempt, and stops at 600 seconds.
- `classify` uses a supplied rate-limit delay clamped to 1–3,600 seconds. Missing delays and
  transient failures use backoff. Forbidden and not-found are terminal with codes
  `log_forbidden` and `log_channel_gone` respectively.
- `is_expired` checks whether elapsed time is at least the configured age in whole days
  (86,400 seconds per day). Future rows are not expired. Zero days means one day.
  The caller can use `log_expired` when handling an expired row.
- `over_row_cap` is true once the current count reaches the cap. Zero cap means 10 rows.
  This is a decision only: it does not insert, prune, or bound storage on its own.

## Config keys for future wiring

- `LOG_OUTBOX_MODE`: default Off. The shared parser accepts off, shadow and live, ignoring
  surrounding whitespace and case. An unrecognized nonblank token is refused.
- `LOG_OUTBOX_MAX_ROWS`: default 500, accepted range 10–10,000 inclusive.
- `LOG_OUTBOX_MAX_AGE_DAYS`: default 7, accepted range 1–30 inclusive.

`parse` takes a lookup closure. Missing and empty numbers take their defaults. Otherwise use
ASCII digits with no spaces, signs or leading zeros. A refused number falls back to its default.
`invalid_keys` lists refused key names, not their raw values; `is_usable` checks that this list
is empty. `effective_mode` is Off if any key was refused, even when the requested mode was Live.

## Verification and limits

The inherited draft already contained code and tests. Before the parsing fix,
`whitespace_in_numbers_is_refused_and_disables_live_mode` failed on a single space: the draft
silently defaulted instead of recording the refused key. The other 81 tests passed that run.
The 82 tests cover edge values, integer extremes, retry decisions, refused inputs and Debug
redaction. A seeded 2,000-case sweep checks the truncation byte limit and whole-character prefix.
Fifteen isolated mutations of the real modules each made behavior tests fail, including removing
the UTF-8 boundary check, changing inclusive limits, accepting padded numbers and leaking a
refused value into Debug.

`main.rs` only declares the module; no runtime path calls it. There is no queue, worker,
migration, command, or active feature in this card. Delivery and restart liveness belong to AL1b.
