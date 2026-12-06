# CHALLENGE-TOKEN-POLICY - signed one-time challenge tokens (pure core)

Card VP3. Module `src/challenge_token/{mod,policy}.rs`. Pure and Discord-free: no
serenity types, no I/O, no clock read, no randomness. The caller injects `nonce`
and unix-second timestamps (`issued_at`, `now`). Ships off until wired.

## Wire format and MAC

Token string: `v1.<payload_hex>.<mac_hex>` (152 ASCII bytes, lowercase hex only).
Payload is 42 bytes (1 + 8 + 1 + 16 + 8 + 8, big-endian integers; note the card
text wrote 49 by arithmetic slip, with no padding field):

| Offset | Len | Field      | Notes                                    |
|--------|-----|------------|------------------------------------------|
| 0      | 1   | version    | Must be `1`                              |
| 1..9   | 8   | subject    | Discord user id (`u64` BE, non-zero)     |
| 9      | 1   | purpose    | `1` = `verify`, `2` = `appeal`           |
| 10..26 | 16  | nonce      | 16-byte nonce (all-zero refused)         |
| 26..34 | 8   | issued_at  | Unix seconds (`i64` BE)                  |
| 34..42 | 8   | expires_at | Unix seconds (`i64` BE, 30–900 s after issue) |

MAC: HMAC-SHA256 (`ring::hmac`, constant-time `ring::hmac::verify`) over
`b"dmh-challenge-v1\0" || payload` (the label carries the project prefix `dmh-`). Key length: `32..=128` bytes (`too_short` /
`too_long`). Primitive pinned by RFC 4231 cases 1 and 2; wire golden tokens were
computed with an independent Python `hmac` script in the scratch folder (not in
this repo).

## Issuance and verification check order

`issue` enforces `subject != 0` (`invalid_subject`), non-zero nonce (`weak_nonce`),
`ttl_secs` in `30..=900` (`ttl_too_short` / `ttl_too_long`), and checked
`issued_at + ttl_secs` (`overflow`).

`verify` checks in strict order, never revealing which byte differed:

1. Length cap: `token.len() > 512` -> `too_long` (before any parsing or hashing).
2. Shape: `v1.`, exactly two dots, lowercase hex only, exact segment lengths ->
   `malformed` (uppercase hex refused).
3. Constant-time MAC verification -> `bad_signature`.
4. Payload version byte `== 1` and structural claims (`subject != 0`, known
   purpose byte, non-zero nonce, checked `expires_at - issued_at` in `30..=900`)
   -> `malformed`. This rejects out-of-range signed lifetimes without changing
   the wire format or the lifetimes produced by `issue`.
5. Expected purpose -> `wrong_purpose`.
6. Expected subject (when `Some`) -> `wrong_subject`.
7. Future skew: `issued_at > now + 5` -> `not_yet_valid` (5 s ahead accepted).
8. Expiry: `now >= expires_at` -> `expired` (valid at `expires_at - 1`).

## Single-use replay protection

`UsedNonces` remembers consumed `(subject, nonce)` pairs until `expires_at`.
It keeps a high-water timestamp across explicit sweeps and consumes that reach
the sweep step, even when empty. A `consume` below that timestamp fails closed
with `replayed` without modifying the table; equal timestamps are allowed. A
sweep with an earlier timestamp cannot lower the high-water mark. Runtime
callers must cross-check clock readings before passing them in: a forward jump
can block consumption until the trusted clock catches up.

At a nondecreasing `now`, `consume` first sweeps expired entries. It refuses
claims with `expires_at <= now` as `expired`, including claims obtained from an
earlier `verify`. It refuses duplicate live `(subject, nonce)` pairs as
`replayed`. A new pair fails closed with `used_set_full` if there are already
`10_000` unexpired entries globally (`UsedNonces::CAPACITY`) or `100` for that
subject across both purposes (`UsedNonces::PER_SUBJECT_CAPACITY`). Expiry frees
both kinds of capacity. A valid token can therefore be refused at the subject
quota without blocking other subjects that still have global room. The table
never accepts a claim it cannot record.

Callers MUST use `verify_and_consume` for real actions (failed verifies never
burn a nonce); `verify` alone is for display or inspection only. Per-subject
issuance rate limits belong in the web service, not in this policy.

## Privacy and non-goals

`ChallengeKey` `Debug` prints `ChallengeKey(redacted)` (no `Display`). `Claims`
`Debug` prints purpose and presence booleans only. No error, `Debug` or `Display`
includes key bytes, token text, subject id, or nonce.

NOT in this module: key storage and rotation, CSPRNG nonce generation, the web
service, HTTP/IP rate limits, persistent cross-restart replay storage, and any
legal claim. A challenge token is NOT a session token; each token is single-use
and bound to one subject and one purpose.
