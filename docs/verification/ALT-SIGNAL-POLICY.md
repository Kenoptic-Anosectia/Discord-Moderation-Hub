# ALT-SIGNAL POLICY - keyed hashing, retention expiry, investigator audit (pure)

Card VP2, `src/alt_signal/{mod,policy}.rs`. Pure: no serenity type, I/O, clock or randomness;
`Debug`/`Display` print codes and flags only, never a raw signal, an id or a timestamp.

## Hashing
- `SignalKey::from_bytes` takes 32..=128 bytes, else `too_short`/`too_long`; `Debug` is
  `SignalKey(redacted)`, no `Display`, the bytes never exposed. `mac` is HMAC-SHA256 via
  `ring::hmac` (no new dependency), pinned by RFC 4231 case 1 and 2.
- `subkey = HMAC(key, LABEL_KEY || 0x00 || ver); hash = HMAC(subkey, label || 0x00 || canon)[0..16]`
  (HMAC-SHA256, `||` bytes, `ver` the key version byte, `LABEL_KEY` `dmh-alt/key/v1`; the labels
  `dmh-alt/{network,asn-ua,device}/v1` keep the kinds apart. All four labels carry the project prefix `dmh-`).
- Signals: the network is the /24 (IPv4) or /56 (IPv6), `::ffff:a.b.c.d` is IPv4, bit 56 in the /56,
  bit 57 out; no hash (`ip_not_informative`) for unspecified, loopback, link-local, private, CGNAT,
  multicast, documentation ranges and (SECFIX-AS F10) `0.0.0.0/8`, `240.0.0.0/4` (incl.
  `255.255.255.255`), `198.18.0.0/15`, IPv4-compatible `::/96` and Teredo `2001::/32`. A 6to4 address
  (`2002::/16`) hashes as the /24 of its embedded IPv4 address (and has no hash when that address is
  itself excluded). The ASN+UA signal is `asn:browser:os` (`asn_missing`) with a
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
  `[a-z0-9_]`, it moves the expiry later and it stays within the horizon (`applied`,
  `ignored_not_owner`, `ignored_no_reason`, `not_later`, `beyond_horizon`); it can never shorten an
  expiry. Checks run in that order.
- Extension horizon (SECFIX-AS F4): `until` may be at most `MAX_EXTENSION_DAYS` = 1095 days past the
  base expiry (computed in saturating i64); one second more is `beyond_horizon` and the base expiry
  stays in force, so no extension, `i64::MAX` included, keeps data forever. 1095 is a PROVISIONAL
  constant (the longest ban retention), not a key; the owner still sets the real value (D3).
- Far-future state (SECFIX-AS F4): `check_state_time(state, now)` refuses a leave, ban or lift stamped
  more than `MAX_FUTURE_SKEW_SECS` = 300 s after `now` (`future_timestamp`, compared in i128); a
  present member has no timestamp, a past one passes. `expiry` itself is unchanged and still
  saturates at `i64::MAX` for such a stamp, so the runtime MUST call `check_state_time` where it
  records a membership state: this module cannot read a clock.

## Audit record
- `AuditAction`: `view_detail`, `search`, `extend_retention`, `manage_investigators`. A view or a
  search needs a nonzero case id (`case_required`) and the acting account must not be zero
  (`invalid_who`); the record holds who, when, what and the case id, never a signal value.
- Audit detail (SECFIX-AS F5): `AuditRecord::new(who, at, action, case_id, detail)` takes an
  `AuditDetail` that says whose data was touched: `Member(id)` for a view, `Search { member,
  results }`, `Retention { member, until, reason }` for an extension and `Investigator(id)` for the
  investigator list. The detail must belong to the action (`detail_mismatch`), name a nonzero id
  (`invalid_member`) and a retention reason must be a usable code (`invalid_reason`). Check order:
  who, case, mismatch, id, reason. Ids, a count, `until` and a reason code are not signal values;
  `Debug` still prints the action code and presence flags only. The record is `Clone`, no longer
  `Copy` (it owns the reason). `at` is still supplied by the caller and NOT checked for order: the log
  is in append order, not time order, and a backdated record is accepted.
- `AuditLog` only appends: a probe trait implements `remove`, `clear`, `get_mut`, `pop`, `truncate`,
  `insert`, `extend`, `drain`, `set_len`, `iter_mut`, `records_mut`, `as_mut_slice`, `swap_remove`,
  `push_front`, `push_back` for it, so an inherent method of that name stops it compiling. That is
  append-only for the PUBLIC METHOD LIST, NOT tamper resistance of the data: a `&mut` accessor in
  the same module, `*log = AuditLog::default()` or `mem::take` are not prevented; tamper resistance
  is the storage card's job.
- `volume_alert` counts one investigator's records with `now - window_secs < at <= now`; the record
  on the edge does not count. The edge is in i128, so it never saturates at `i64::MIN`; a record
  there counts. A zero threshold (`invalid_threshold`) or window (`invalid_window`) is refused by
  `volume_alert_checked`; the plain `volume_alert` fails loud (SECFIX-AS F9): a bad threshold or window
  raises the alert (`true`) instead of silencing it.

## Tested (134 unit tests)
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
- SECFIX-AS: RED `d766856` (API stubs, behaviour unchanged) failed 20 tests (exit 101); 39 mutants of the
  new guards (horizon edge and arithmetic, skew edge and i128, each state timestamp, detail, id, reason
  and check order, loud volume alert, every new IP range edge, 6to4, `Extension` Debug) were all
  killed by a failing test; the one first survivor (a wrapping horizon add) got its own test.

## SECFIX-AS contract changes (findings F4, F5, F9, F10, F12 of SEC-VP-REVIEW)
- F4: new `ExtensionStatus::BeyondHorizon` (`beyond_horizon`), `MAX_EXTENSION_DAYS`,
  `MAX_FUTURE_SKEW_SECS`, `StateError::FutureTimestamp` and `check_state_time`.
- F5: `AuditRecord::new` gains a fifth argument `AuditDetail`; new `AuditError` codes
  `detail_mismatch`, `invalid_member`, `invalid_reason`; `AuditRecord` is no longer `Copy`.
- F9: `volume_alert` returns `true` (was `false`) on a zero threshold or a window of zero or less.
- F10: more ranges carry no network hash (see Hashing); 6to4 maps to its embedded /24.
- F12: `Extension`'s `Debug` no longer prints `until`.
- Existing tests changed because the finding changes the pinned contract: the `volume_alert`
  zero-threshold assertion (now `true`), the exclusion-edge table rows `0.0.0.0`, multicast `224/4`
  (its upper neighbour `240.0.0.0` is excluded now) and `::1` (its neighbour `::2` is in `::/96`), the
  `AuditRecord::new` call sites (fifth argument) and the cloned record in the append-only probe, and
  the seeded sweep's IPv6 generator (kept off `2002::/16`). No other assertion was edited.
- Owner decision F1 (what counts as an independent signal, 2026-12-05): KEEP current behaviour. Signals
  are counted exactly as before; see "Known limit" below. F11 (key custody and reversibility of the
  hashes) stays untouched, an open owner decision. F2, F3, F6, F7, F8 belong to the challenge-token
  module, not here.
- No `KEY_*` constant was added: the horizon and the skew are constants.

## Known limit (F1, owner decision: keep current behaviour)
The network (/24) signal and the `asn_ua` signal can match on the same shared network, so two different
people on one network can be linked to a banned account by 2+ signals and reach Tier 3 (the 24 h
pending waiting room). The safeguard is staff review: moderators can contact the member and ask for
further verification. It is not automatic punishment. How signals are counted is NOT changed by this
card.

## NOT done (no claim is made here)
- NOT here: the HMAC key handling (where the key comes from and how it is rotated), the signal
  store, the purge job, every legal claim. Nothing here reads, deletes or sends anything.
- The 90 and 365 day numbers are owner-approved planning values pending lawyer review, not a legal
  conclusion. The hashes are NOT anonymous data under GDPR: a keyed hash stays personal data while
  the key exists, since whoever holds the key can confirm a candidate signal.
- Not wired: no command, no feature on, no `.env` entry, no production caller; `main.rs` only gains
  `mod alt_signal;` and the module-level `#![allow(dead_code)]` is temporary.
