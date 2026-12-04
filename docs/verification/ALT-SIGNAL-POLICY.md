# ALT-SIGNAL POLICY - keyed hashing, retention expiry, investigator audit (pure)

Card VP2, `src/alt_signal/{mod,policy}.rs`. Pure: no serenity type, I/O, clock or randomness;
`Debug`/`Display` print codes and flags only, never a raw signal.

## Hashing
- `SignalKey::from_bytes` takes 32..=128 bytes, else `too_short`/`too_long`; `Debug` is
  `SignalKey(redacted)`, no `Display`, the bytes never exposed. `mac` is HMAC-SHA256 via
  `ring::hmac` (no new dependency), pinned by RFC 4231 case 1 and 2.
- `subkey = HMAC(key, LABEL_KEY || 0x00 || ver); hash = HMAC(subkey, label || 0x00 || canon)[0..16]`
  (HMAC-SHA256, `||` bytes, `ver` the key version byte, `LABEL_KEY` `skynet-alt/key/v1`; the labels
  `skynet-alt/{network,asn-ua,device}/v1` keep the kinds apart).
- Signals: the network is the /24 (IPv4) or /56 (IPv6), `::ffff:a.b.c.d` is IPv4, bit 56 in the /56,
  bit 57 out; no hash (`ip_not_informative`) for unspecified, loopback, link-local, private, CGNAT,
  multicast, documentation ranges. The ASN+UA signal is `asn:browser:os` (`asn_missing`) with a
  coarse UA family (`ua_unusable`: edge, opera, firefox, chrome, safari, other, in that order); the
  device is 1..=512 trimmed printable ASCII bytes (`device_empty`, `device_unusable`), not
  case-folded.

## Retention
- `ALTSIG_MODE` off|shadow|live, default `off`, an unknown mode reads as off. `ALTSIG_LEAVE_DAYS`
  default 90, range 7..=365; `ALTSIG_BAN_DAYS` default 365, range 30..=1095. A bad value names the
  key only (`malformed`, `out_of_range`).
- Present has no expiry. Left -> at + leave days, Banned -> at + ban days, BanLifted -> at + leave
  days from the lift. A day is 86400 s, the arithmetic saturates and the i64 extremes never panic.
  `is_due` is strict: due only when `now > expiry`.
- An extension counts only when the owner approved it, the reason is a code of 1..=64 characters of
  `[a-z0-9_]` and it moves the expiry later (`applied`, `ignored_not_owner`, `ignored_no_reason`,
  `not_later`); it can never shorten an expiry.

## Audit record
- `AuditAction`: `view_detail`, `search`, `extend_retention`, `manage_investigators`. A view or a
  search needs a nonzero case id (`case_required`) and the acting account must not be zero
  (`invalid_who`); the record holds who, when, what and the case id, never a signal value.
- `AuditLog` only appends: a probe trait implements `remove`, `clear`, `get_mut`, `pop`, `truncate`,
  `insert`, `extend`, `drain`, `set_len`, `iter_mut`, `records_mut`, `as_mut_slice`, `swap_remove`,
  `push_front`, `push_back` for it, so an inherent method of that name stops it compiling. That is
  append-only for the PUBLIC METHOD LIST, NOT tamper resistance of the data: a `&mut` accessor in
  the same module, `*log = AuditLog::default()` or `mem::take` are not prevented; tamper resistance
  is the storage card's job.
- `volume_alert` counts one investigator's records with `now - window_secs < at <= now`; the record
  on the edge does not count. The edge is in i128, so it never saturates at `i64::MIN`; a record
  there counts. A zero threshold (`invalid_threshold`) or window (`invalid_window`) is refused.

## Tested (101 unit tests)
- RFC 4231 and hash vectors: an independent Python script (`hmac`+`hashlib`+`ipaddress`, standard
  library only) outside the repository computed them; re-run from the formula above, every vector
  still matches.
- Every rule above is covered, plus the window edge at the i64 extremes and both edges of every
  excluded range: inside it no hash, just outside one (`100.63.255.255`, `100.128.0.0`, `fec0::`,
  `fe00::`, `2001:db9::`). Every stable code string is pinned literally, one table per enum, guarded
  by an exhaustive match: a new variant stops the file compiling. A sentinel test shows no raw
  address, ASN, user agent, device or reason text in any `Debug`, `Display` or error; a seeded sweep
  of 20,000 pseudo-random inputs checks determinism, the /24 and /56 rules, the key and key-version
  change, private ranges and the strict due rule.
- RED: `0c8c7d1` stubbed the production items, 35 of 78 tests failed (exit 101), `0cb3380` restored
  the implementation; RED `45d9caa` pinned the window edge, 2 tests failed (exit 101), `7578d5f`
  fixed it in i128.
- Mutation: the reviewer's 49-mutant set re-run here, 44 killed by a failing test, 4 by a compile
  error, 1 survives: `auditlog_deletes_via_free_fn`, a free function in the same module can still
  clear the log and no method probe can exclude that. The 10 other round-2 survivors die.

## NOT done (no claim is made here)
- NOT here: the HMAC key handling (where the key comes from and how it is rotated), the signal
  store, the purge job, every legal claim. Nothing here reads, deletes or sends anything.
- The 90 and 365 day numbers are owner-approved planning values pending lawyer review, not a legal
  conclusion. The hashes are NOT anonymous data under GDPR: a keyed hash stays personal data while
  the key exists, since whoever holds the key can confirm a candidate signal.
- Not wired: no command, no feature on, no `.env` entry, no production caller; `main.rs` only gains
  `mod alt_signal;` and the module-level `#![allow(dead_code)]` is temporary.
