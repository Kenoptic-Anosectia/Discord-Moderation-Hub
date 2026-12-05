//! Pure signed one-time challenge token policy.
//!
//! Discord-free. No serenity type, no I/O, no clock read, no randomness.
//! Nonces and unix-second timestamps are injected by the caller. Every `Debug`
//! and `Display` implementation prints codes, counts or presence booleans only:
//! never a key, token, subject id, nonce or timestamp.
//!
//! Callers performing a real verification or appeal MUST call
//! [`verify_and_consume`]. [`verify`] alone does not record the nonce and is
//! intended for display or pre-flight inspection only.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use ring::hmac;

/// Inclusive minimum key length in bytes.
pub const MIN_KEY_LEN: usize = 32;
/// Inclusive maximum key length in bytes.
pub const MAX_KEY_LEN: usize = 128;
/// Inclusive minimum token TTL in seconds.
pub const MIN_TTL_SECS: i64 = 30;
/// Inclusive maximum token TTL in seconds.
pub const MAX_TTL_SECS: i64 = 900;
/// Maximum allowed future clock skew for `issued_at` relative to `now`, in seconds.
pub const MAX_CLOCK_SKEW_SECS: i64 = 5;
/// Hard byte cap on any incoming token string before parsing or hashing.
pub const MAX_TOKEN_LEN: usize = 512;
/// Wire version byte inside the signed payload.
pub const TOKEN_VERSION: u8 = 1;
/// Fixed binary payload size in bytes (1 + 8 + 1 + 16 + 8 + 8 = 42).
pub const PAYLOAD_LEN: usize = 42;
/// HMAC-SHA256 tag length in bytes.
pub const MAC_LEN: usize = 32;
/// Domain separation prefix hashed immediately before the binary payload.
pub const DOMAIN_SEPARATOR: &[u8] = b"skynet-challenge-v1\0";

/// Stable reason a challenge key was refused.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum KeyError {
    /// Key was shorter than [`MIN_KEY_LEN`] bytes.
    TooShort,
    /// Key was longer than [`MAX_KEY_LEN`] bytes.
    TooLong,
}

impl KeyError {
    /// Stable machine code. Never carries key bytes or length.
    pub fn code(self) -> &'static str {
        match self {
            KeyError::TooShort => "too_short",
            KeyError::TooLong => "too_long",
        }
    }
}

impl fmt::Debug for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "challenge key refused: {}", self.code())
    }
}

impl std::error::Error for KeyError {}

/// Validated HMAC-SHA256 signing and verification key.
pub struct ChallengeKey {
    inner: hmac::Key,
}

impl ChallengeKey {
    /// Builds a challenge key from raw secret bytes (`MIN_KEY_LEN..=MAX_KEY_LEN`).
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, KeyError> {
        if bytes.len() < MIN_KEY_LEN {
            return Err(KeyError::TooShort);
        }
        if bytes.len() > MAX_KEY_LEN {
            return Err(KeyError::TooLong);
        }
        Ok(Self {
            inner: hmac::Key::new(hmac::HMAC_SHA256, bytes),
        })
    }
}

impl fmt::Debug for ChallengeKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ChallengeKey(redacted)")
    }
}

/// Crate-private HMAC-SHA256 helper pinned by RFC 4231 test vectors.
pub(crate) fn mac(key: &[u8], data: &[u8]) -> [u8; MAC_LEN] {
    let signing_key = hmac::Key::new(hmac::HMAC_SHA256, key);
    let tag = hmac::sign(&signing_key, data);
    let mut out = [0u8; MAC_LEN];
    out.copy_from_slice(tag.as_ref());
    out
}

/// Bound purpose of a challenge token.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Verify,
    Appeal,
}

impl Purpose {
    /// Stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            Purpose::Verify => "verify",
            Purpose::Appeal => "appeal",
        }
    }

    fn as_byte(self) -> u8 {
        match self {
            Purpose::Verify => 1,
            Purpose::Appeal => 2,
        }
    }

    fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            1 => Some(Purpose::Verify),
            2 => Some(Purpose::Appeal),
            _ => None,
        }
    }
}

impl fmt::Debug for Purpose {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl fmt::Display for Purpose {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// Verified claims extracted from a challenge token.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Claims {
    subject: u64,
    purpose: Purpose,
    nonce: [u8; 16],
    issued_at: i64,
    expires_at: i64,
}

impl Claims {
    pub fn subject(&self) -> u64 {
        self.subject
    }

    pub fn purpose(&self) -> Purpose {
        self.purpose
    }

    pub fn nonce(&self) -> [u8; 16] {
        self.nonce
    }

    pub fn issued_at(&self) -> i64 {
        self.issued_at
    }

    pub fn expires_at(&self) -> i64 {
        self.expires_at
    }
}

impl fmt::Debug for Claims {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Claims")
            .field("purpose", &self.purpose.code())
            .field("has_subject", &(self.subject != 0))
            .field("has_nonce", &(self.nonce != [0u8; 16]))
            .finish()
    }
}

/// Expected subject and purpose checked during verification.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Expect {
    pub subject: Option<u64>,
    pub purpose: Purpose,
}

impl fmt::Debug for Expect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Expect")
            .field("purpose", &self.purpose.code())
            .field("has_subject", &self.subject.is_some())
            .finish()
    }
}

/// Stable reason issuing a token was refused.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum IssueError {
    InvalidSubject,
    WeakNonce,
    TtlTooShort,
    TtlTooLong,
    Overflow,
}

impl IssueError {
    pub fn code(self) -> &'static str {
        match self {
            IssueError::InvalidSubject => "invalid_subject",
            IssueError::WeakNonce => "weak_nonce",
            IssueError::TtlTooShort => "ttl_too_short",
            IssueError::TtlTooLong => "ttl_too_long",
            IssueError::Overflow => "overflow",
        }
    }
}

impl fmt::Debug for IssueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl fmt::Display for IssueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "challenge token issue refused: {}", self.code())
    }
}

impl std::error::Error for IssueError {}

/// Stable reason verifying a token was refused.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    TooLong,
    Malformed,
    BadSignature,
    WrongPurpose,
    WrongSubject,
    NotYetValid,
    Expired,
}

impl VerifyError {
    pub fn code(self) -> &'static str {
        match self {
            VerifyError::TooLong => "too_long",
            VerifyError::Malformed => "malformed",
            VerifyError::BadSignature => "bad_signature",
            VerifyError::WrongPurpose => "wrong_purpose",
            VerifyError::WrongSubject => "wrong_subject",
            VerifyError::NotYetValid => "not_yet_valid",
            VerifyError::Expired => "expired",
        }
    }
}

impl fmt::Debug for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "challenge token verify refused: {}", self.code())
    }
}

impl std::error::Error for VerifyError {}

/// Stable reason single-use consumption was refused.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ReplayError {
    Replayed,
    UsedSetFull,
    Expired,
}

impl ReplayError {
    pub fn code(self) -> &'static str {
        match self {
            ReplayError::Replayed => "replayed",
            ReplayError::UsedSetFull => "used_set_full",
            ReplayError::Expired => "expired",
        }
    }
}

impl fmt::Debug for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "challenge token replay check refused: {}", self.code())
    }
}

impl std::error::Error for ReplayError {}

/// Combined error returned by [`verify_and_consume`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ConsumeError {
    Verify(VerifyError),
    Replay(ReplayError),
}

impl ConsumeError {
    pub fn code(self) -> &'static str {
        match self {
            ConsumeError::Verify(e) => e.code(),
            ConsumeError::Replay(e) => e.code(),
        }
    }
}

impl From<VerifyError> for ConsumeError {
    fn from(err: VerifyError) -> Self {
        ConsumeError::Verify(err)
    }
}

impl From<ReplayError> for ConsumeError {
    fn from(err: ReplayError) -> Self {
        ConsumeError::Replay(err)
    }
}

impl fmt::Debug for ConsumeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl fmt::Display for ConsumeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "challenge token refused: {}", self.code())
    }
}

impl std::error::Error for ConsumeError {}

/// Bounded in-memory replay table for consumed `(subject, nonce)` pairs.
#[derive(Default)]
pub struct UsedNonces {
    entries: BTreeMap<(u64, [u8; 16]), i64>,
    by_expiry: BTreeSet<(i64, u64, [u8; 16])>,
    high_water: Option<i64>,
}

impl UsedNonces {
    /// Hard capacity of unexpired entries tracked simultaneously.
    pub const CAPACITY: usize = 10_000;
    /// Maximum unexpired entries for one subject, across both purposes.
    pub const PER_SUBJECT_CAPACITY: usize = 100;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Removes expired entries and advances the replay clock, never backwards.
    /// Callers must supply a trusted timestamp even when the table is empty.
    pub fn sweep(&mut self, now: i64) {
        let now = self.high_water.map_or(now, |last| last.max(now));
        self.high_water = Some(now);
        while let Some(&(expires_at, subject, nonce)) = self.by_expiry.first() {
            if expires_at <= now {
                self.by_expiry.pop_first();
                self.entries.remove(&(subject, nonce));
            } else {
                break;
            }
        }
    }

    /// Records a token's `(subject, nonce)` until its `expires_at`.
    ///
    /// Refuses a backward clock as [`ReplayError::Replayed`]. Otherwise, sweeps
    /// expired entries and refuses expired claims, duplicate nonces, and inserts
    /// beyond either capacity limit.
    pub fn consume(&mut self, claims: &Claims, now: i64) -> Result<(), ReplayError> {
        if self.high_water.is_some_and(|last| now < last) {
            return Err(ReplayError::Replayed);
        }
        self.sweep(now);
        if claims.expires_at <= now {
            return Err(ReplayError::Expired);
        }
        let key = (claims.subject, claims.nonce);
        if self.entries.contains_key(&key) {
            return Err(ReplayError::Replayed);
        }
        // The ordered key groups live nonces by subject. Counting this bounded
        // range avoids a third index and keeps quota recovery tied to sweeping.
        let subject_keys = (claims.subject, [0; 16])..=(claims.subject, [u8::MAX; 16]);
        if self.entries.len() >= Self::CAPACITY
            || self.entries.range(subject_keys).count() >= Self::PER_SUBJECT_CAPACITY
        {
            return Err(ReplayError::UsedSetFull);
        }
        self.entries.insert(key, claims.expires_at);
        self.by_expiry
            .insert((claims.expires_at, claims.subject, claims.nonce));
        Ok(())
    }
}

impl fmt::Debug for UsedNonces {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UsedNonces")
            .field("count", &self.entries.len())
            .field("capacity", &Self::CAPACITY)
            .finish()
    }
}

fn mac_message(payload: &[u8; PAYLOAD_LEN]) -> [u8; DOMAIN_SEPARATOR.len() + PAYLOAD_LEN] {
    let mut buf = [0u8; DOMAIN_SEPARATOR.len() + PAYLOAD_LEN];
    buf[..DOMAIN_SEPARATOR.len()].copy_from_slice(DOMAIN_SEPARATOR);
    buf[DOMAIN_SEPARATOR.len()..].copy_from_slice(payload);
    buf
}

fn push_hex_lower(bytes: &[u8], out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
}

fn decode_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn decode_hex_lower<const N: usize>(hex: &str) -> Option<[u8; N]> {
    let (pairs, remainder) = hex.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() || pairs.len() != N {
        return None;
    }
    let mut out = [0u8; N];
    for (slot, &[hi_byte, lo_byte]) in out.iter_mut().zip(pairs) {
        let hi = decode_hex_nibble(hi_byte)?;
        let lo = decode_hex_nibble(lo_byte)?;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

fn read_u64_be(slice: &[u8]) -> u64 {
    let mut buf = [0u8; 8];
    buf.copy_from_slice(slice);
    u64::from_be_bytes(buf)
}

fn read_i64_be(slice: &[u8]) -> i64 {
    let mut buf = [0u8; 8];
    buf.copy_from_slice(slice);
    i64::from_be_bytes(buf)
}

/// Issues a signed challenge token.
pub fn issue(
    key: &ChallengeKey,
    subject: u64,
    purpose: Purpose,
    nonce: [u8; 16],
    issued_at: i64,
    ttl_secs: i64,
) -> Result<String, IssueError> {
    if subject == 0 {
        return Err(IssueError::InvalidSubject);
    }
    if nonce == [0u8; 16] {
        return Err(IssueError::WeakNonce);
    }
    if ttl_secs < MIN_TTL_SECS {
        return Err(IssueError::TtlTooShort);
    }
    if ttl_secs > MAX_TTL_SECS {
        return Err(IssueError::TtlTooLong);
    }
    let expires_at = issued_at
        .checked_add(ttl_secs)
        .ok_or(IssueError::Overflow)?;

    let mut payload = [0u8; PAYLOAD_LEN];
    payload[0] = TOKEN_VERSION;
    payload[1..9].copy_from_slice(&subject.to_be_bytes());
    payload[9] = purpose.as_byte();
    payload[10..26].copy_from_slice(&nonce);
    payload[26..34].copy_from_slice(&issued_at.to_be_bytes());
    payload[34..42].copy_from_slice(&expires_at.to_be_bytes());

    let msg = mac_message(&payload);
    let tag = hmac::sign(&key.inner, &msg);

    let mut token = String::with_capacity(3 + PAYLOAD_LEN * 2 + 1 + MAC_LEN * 2);
    token.push_str("v1.");
    push_hex_lower(&payload, &mut token);
    token.push('.');
    push_hex_lower(tag.as_ref(), &mut token);
    Ok(token)
}

/// Verifies a challenge token without recording its nonce (display/inspection only).
///
/// For real consumption, callers MUST use [`verify_and_consume`].
pub fn verify(
    key: &ChallengeKey,
    token: &str,
    expect: &Expect,
    now: i64,
) -> Result<Claims, VerifyError> {
    // 1. Length cap before any parsing or hashing.
    if token.len() > MAX_TOKEN_LEN {
        return Err(VerifyError::TooLong);
    }

    // 2. Strict shape: `v1.<payload_hex>.<mac_hex>` with lowercase hex only.
    let mut parts = token.split('.');
    let prefix = parts.next().ok_or(VerifyError::Malformed)?;
    let payload_hex = parts.next().ok_or(VerifyError::Malformed)?;
    let mac_hex = parts.next().ok_or(VerifyError::Malformed)?;
    if parts.next().is_some() || prefix != "v1" {
        return Err(VerifyError::Malformed);
    }
    let payload = decode_hex_lower::<PAYLOAD_LEN>(payload_hex).ok_or(VerifyError::Malformed)?;
    let mac_bytes = decode_hex_lower::<MAC_LEN>(mac_hex).ok_or(VerifyError::Malformed)?;

    // 3. Constant-time MAC verification over domain-separated payload.
    let msg = mac_message(&payload);
    hmac::verify(&key.inner, &msg, &mac_bytes).map_err(|_| VerifyError::BadSignature)?;

    // 4. Version byte inside signed payload.
    if payload[0] != TOKEN_VERSION {
        return Err(VerifyError::Malformed);
    }

    // 5. Structural validity of signed claims.
    let subject = read_u64_be(&payload[1..9]);
    if subject == 0 {
        return Err(VerifyError::Malformed);
    }
    let purpose = Purpose::from_byte(payload[9]).ok_or(VerifyError::Malformed)?;
    let mut nonce = [0u8; 16];
    nonce.copy_from_slice(&payload[10..26]);
    if nonce == [0u8; 16] {
        return Err(VerifyError::Malformed);
    }
    let issued_at = read_i64_be(&payload[26..34]);
    let expires_at = read_i64_be(&payload[34..42]);
    let ttl = expires_at
        .checked_sub(issued_at)
        .ok_or(VerifyError::Malformed)?;
    if !(MIN_TTL_SECS..=MAX_TTL_SECS).contains(&ttl) {
        return Err(VerifyError::Malformed);
    }

    // 6. Expected purpose, expected subject, clock skew and expiry.
    if purpose != expect.purpose {
        return Err(VerifyError::WrongPurpose);
    }
    if let Some(expected_subject) = expect.subject {
        if subject != expected_subject {
            return Err(VerifyError::WrongSubject);
        }
    }
    if issued_at > now.saturating_add(MAX_CLOCK_SKEW_SECS) {
        return Err(VerifyError::NotYetValid);
    }
    if now >= expires_at {
        return Err(VerifyError::Expired);
    }

    Ok(Claims {
        subject,
        purpose,
        nonce,
        issued_at,
        expires_at,
    })
}

/// Verifies a challenge token and records its nonce as consumed on success.
///
/// A failed verification never burns a nonce. Callers MUST use this function
/// for every real verification or appeal action.
pub fn verify_and_consume(
    key: &ChallengeKey,
    token: &str,
    expect: &Expect,
    now: i64,
    used: &mut UsedNonces,
) -> Result<Claims, ConsumeError> {
    let claims = verify(key, token, expect, now)?;
    used.consume(&claims, now)?;
    Ok(claims)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOLDEN_VERIFY_TOKEN: &str = "v1.0101b69b4ba630f34e01101112131415161718191a1b1c1d1e1f000000006553f100000000006553f22c.fd89c564ab756e340c3568c77c7eb0cf909346e077df6df450ae836d17b0321c";
    const GOLDEN_APPEAL_TOKEN: &str = "v1.0101b69b4ba630f34e02101112131415161718191a1b1c1d1e1f000000006553f100000000006553f22c.f60ffd30d2cd360b92b797b4e63833a34246149a4f3055731ac7dd196f5acabc";

    fn golden_key_bytes() -> [u8; 32] {
        let mut k = [0u8; 32];
        for (i, b) in k.iter_mut().enumerate() {
            *b = i as u8;
        }
        k
    }

    fn golden_nonce() -> [u8; 16] {
        let mut n = [0u8; 16];
        for (i, b) in n.iter_mut().enumerate() {
            *b = 0x10 + i as u8;
        }
        n
    }

    fn hex_lower(bytes: &[u8]) -> String {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            out.push(DIGITS[(b >> 4) as usize] as char);
            out.push(DIGITS[(b & 0x0f) as usize] as char);
        }
        out
    }

    fn sign_raw_payload(key_bytes: &[u8], payload: &[u8; PAYLOAD_LEN]) -> String {
        let mut mac_input = Vec::with_capacity(DOMAIN_SEPARATOR.len() + PAYLOAD_LEN);
        mac_input.extend_from_slice(DOMAIN_SEPARATOR);
        mac_input.extend_from_slice(payload);
        let tag = mac(key_bytes, &mac_input);
        format!("v1.{}.{}", hex_lower(payload), hex_lower(&tag))
    }

    struct XorShift64(u64);

    impl XorShift64 {
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn next_nonce(&mut self) -> [u8; 16] {
            let mut out = [0u8; 16];
            out[0..8].copy_from_slice(&self.next_u64().to_be_bytes());
            out[8..16].copy_from_slice(&self.next_u64().to_be_bytes());
            if out == [0u8; 16] {
                out[0] = 1;
            }
            out
        }
    }

    #[test]
    fn rfc_4231_hmac_sha256_test_vectors() {
        let tag1 = mac(&[0x0bu8; 20], b"Hi There");
        assert_eq!(
            hex_lower(&tag1),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );

        let tag2 = mac(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            hex_lower(&tag2),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn key_length_bounds_and_redacted_debug() {
        assert_eq!(
            ChallengeKey::from_bytes(&[]).unwrap_err(),
            KeyError::TooShort
        );
        assert_eq!(
            ChallengeKey::from_bytes(&[7u8; 31]).unwrap_err(),
            KeyError::TooShort
        );
        let k32 = ChallengeKey::from_bytes(&[7u8; 32]).expect("32 bytes accepted");
        let k128 = ChallengeKey::from_bytes(&[9u8; 128]).expect("128 bytes accepted");
        assert_eq!(
            ChallengeKey::from_bytes(&[7u8; 129]).unwrap_err(),
            KeyError::TooLong
        );
        assert_eq!(
            ChallengeKey::from_bytes(&[7u8; 256]).unwrap_err(),
            KeyError::TooLong
        );

        assert_eq!(format!("{k32:?}"), "ChallengeKey(redacted)");
        assert_eq!(format!("{k128:?}"), "ChallengeKey(redacted)");
    }

    #[test]
    fn challenge_label_ends_with_nul() {
        assert_eq!(DOMAIN_SEPARATOR.last(), Some(&0));
    }

    #[test]
    fn golden_tokens_match_independent_python_hmac() {
        let key = ChallengeKey::from_bytes(&golden_key_bytes()).unwrap();
        let subject = 123_456_789_012_345_678u64;
        let nonce = golden_nonce();
        let issued_at = 1_700_000_000i64;
        let ttl = 300i64;

        let verify_tok = issue(&key, subject, Purpose::Verify, nonce, issued_at, ttl).unwrap();
        assert_eq!(verify_tok, GOLDEN_VERIFY_TOKEN);

        let appeal_tok = issue(&key, subject, Purpose::Appeal, nonce, issued_at, ttl).unwrap();
        assert_eq!(appeal_tok, GOLDEN_APPEAL_TOKEN);

        let claims = verify(
            &key,
            GOLDEN_VERIFY_TOKEN,
            &Expect {
                subject: Some(subject),
                purpose: Purpose::Verify,
            },
            issued_at + 10,
        )
        .unwrap();
        assert_eq!(claims.subject(), subject);
        assert_eq!(claims.purpose(), Purpose::Verify);
        assert_eq!(claims.nonce(), nonce);
        assert_eq!(claims.issued_at(), issued_at);
        assert_eq!(claims.expires_at(), issued_at + ttl);

        let appeal_claims = verify(
            &key,
            GOLDEN_APPEAL_TOKEN,
            &Expect {
                subject: None,
                purpose: Purpose::Appeal,
            },
            issued_at,
        )
        .unwrap();
        assert_eq!(appeal_claims.purpose(), Purpose::Appeal);
        assert_eq!(appeal_claims.subject(), subject);
    }

    #[test]
    fn stable_codes_match_literals() {
        assert_eq!(KeyError::TooShort.code(), "too_short");
        assert_eq!(KeyError::TooLong.code(), "too_long");

        assert_eq!(Purpose::Verify.code(), "verify");
        assert_eq!(Purpose::Appeal.code(), "appeal");

        assert_eq!(IssueError::InvalidSubject.code(), "invalid_subject");
        assert_eq!(IssueError::WeakNonce.code(), "weak_nonce");
        assert_eq!(IssueError::TtlTooShort.code(), "ttl_too_short");
        assert_eq!(IssueError::TtlTooLong.code(), "ttl_too_long");
        assert_eq!(IssueError::Overflow.code(), "overflow");

        assert_eq!(VerifyError::TooLong.code(), "too_long");
        assert_eq!(VerifyError::Malformed.code(), "malformed");
        assert_eq!(VerifyError::BadSignature.code(), "bad_signature");
        assert_eq!(VerifyError::WrongPurpose.code(), "wrong_purpose");
        assert_eq!(VerifyError::WrongSubject.code(), "wrong_subject");
        assert_eq!(VerifyError::NotYetValid.code(), "not_yet_valid");
        assert_eq!(VerifyError::Expired.code(), "expired");

        assert_eq!(ReplayError::Replayed.code(), "replayed");
        assert_eq!(ReplayError::UsedSetFull.code(), "used_set_full");

        assert_eq!(ConsumeError::Verify(VerifyError::Expired).code(), "expired");
        assert_eq!(
            ConsumeError::Replay(ReplayError::Replayed).code(),
            "replayed"
        );
    }

    #[test]
    fn issue_ttl_subject_nonce_and_overflow_bounds() {
        let key = ChallengeKey::from_bytes(&golden_key_bytes()).unwrap();
        let nonce = golden_nonce();

        assert_eq!(
            issue(&key, 0, Purpose::Verify, nonce, 1_000, 60).unwrap_err(),
            IssueError::InvalidSubject
        );
        assert_eq!(
            issue(&key, 42, Purpose::Verify, [0u8; 16], 1_000, 60).unwrap_err(),
            IssueError::WeakNonce
        );

        let mut edge_nonce = [0u8; 16];
        edge_nonce[15] = 1;
        assert!(issue(&key, 42, Purpose::Verify, edge_nonce, 1_000, 60).is_ok());

        assert_eq!(
            issue(&key, 42, Purpose::Verify, nonce, 1_000, i64::MIN).unwrap_err(),
            IssueError::TtlTooShort
        );
        assert_eq!(
            issue(&key, 42, Purpose::Verify, nonce, 1_000, 0).unwrap_err(),
            IssueError::TtlTooShort
        );
        assert_eq!(
            issue(&key, 42, Purpose::Verify, nonce, 1_000, 29).unwrap_err(),
            IssueError::TtlTooShort
        );
        assert!(issue(&key, 42, Purpose::Verify, nonce, 1_000, 30).is_ok());
        assert!(issue(&key, 42, Purpose::Verify, nonce, 1_000, 900).is_ok());
        assert_eq!(
            issue(&key, 42, Purpose::Verify, nonce, 1_000, 901).unwrap_err(),
            IssueError::TtlTooLong
        );
        assert_eq!(
            issue(&key, 42, Purpose::Verify, nonce, 1_000, i64::MAX).unwrap_err(),
            IssueError::TtlTooLong
        );

        assert_eq!(
            issue(&key, 42, Purpose::Verify, nonce, i64::MAX, 30).unwrap_err(),
            IssueError::Overflow
        );
        assert_eq!(
            issue(&key, 42, Purpose::Verify, nonce, i64::MAX - 29, 30).unwrap_err(),
            IssueError::Overflow
        );
        let max_tok = issue(&key, 42, Purpose::Verify, nonce, i64::MAX - 30, 30).unwrap();
        let expect = Expect {
            subject: Some(42),
            purpose: Purpose::Verify,
        };
        let max_claims = verify(&key, &max_tok, &expect, i64::MAX - 1).unwrap();
        assert_eq!(max_claims.expires_at(), i64::MAX);
        assert_eq!(
            verify(&key, &max_tok, &expect, i64::MAX).unwrap_err(),
            VerifyError::Expired
        );

        let min_tok = issue(&key, 42, Purpose::Verify, nonce, i64::MIN, 30).unwrap();
        let min_claims = verify(&key, &min_tok, &expect, i64::MIN).unwrap();
        assert_eq!(min_claims.issued_at(), i64::MIN);
        assert_eq!(min_claims.expires_at(), i64::MIN + 30);
        assert_eq!(
            verify(&key, &min_tok, &expect, i64::MIN + 30).unwrap_err(),
            VerifyError::Expired
        );
        assert_eq!(
            verify(&key, &min_tok, &expect, i64::MAX).unwrap_err(),
            VerifyError::Expired
        );
    }

    #[test]
    fn expiry_and_clock_skew_boundaries() {
        let key = ChallengeKey::from_bytes(&golden_key_bytes()).unwrap();
        let issued_at = 2_000_000i64;
        let ttl = 60i64;
        let expires_at = issued_at + ttl;
        let tok = issue(&key, 99, Purpose::Verify, golden_nonce(), issued_at, ttl).unwrap();
        let expect = Expect {
            subject: Some(99),
            purpose: Purpose::Verify,
        };

        assert_eq!(
            verify(&key, &tok, &expect, issued_at - 6).unwrap_err(),
            VerifyError::NotYetValid
        );
        assert!(verify(&key, &tok, &expect, issued_at - 5).is_ok());
        assert!(verify(&key, &tok, &expect, issued_at).is_ok());
        assert!(verify(&key, &tok, &expect, expires_at - 1).is_ok());
        assert_eq!(
            verify(&key, &tok, &expect, expires_at).unwrap_err(),
            VerifyError::Expired
        );
        assert_eq!(
            verify(&key, &tok, &expect, expires_at + 1).unwrap_err(),
            VerifyError::Expired
        );
        assert_eq!(
            verify(&key, &tok, &expect, i64::MIN).unwrap_err(),
            VerifyError::NotYetValid
        );
    }

    #[test]
    fn shape_length_cap_and_check_order_precedence() {
        let key_bytes = golden_key_bytes();
        let key = ChallengeKey::from_bytes(&key_bytes).unwrap();
        let other_key = ChallengeKey::from_bytes(&[0x55u8; 32]).unwrap();
        let issued_at = 1_700_000_000i64;
        let expect = Expect {
            subject: Some(123_456_789_012_345_678),
            purpose: Purpose::Verify,
        };

        // Length cap: 512 bytes is malformed (not too_long), 513 bytes is too_long.
        let len_512 = "a".repeat(512);
        assert_eq!(
            verify(&key, &len_512, &expect, issued_at).unwrap_err(),
            VerifyError::Malformed
        );
        let len_513 = "a".repeat(513);
        assert_eq!(
            verify(&key, &len_513, &expect, issued_at).unwrap_err(),
            VerifyError::TooLong
        );
        // 10 MB token string must fail fast with TooLong and no panic.
        let ten_mb = "x".repeat(10 * 1024 * 1024);
        assert_eq!(
            verify(&key, &ten_mb, &expect, issued_at).unwrap_err(),
            VerifyError::TooLong
        );

        // Uppercase hex in payload or MAC -> Malformed (before MAC check).
        let upper_payload = GOLDEN_VERIFY_TOKEN.replacen('a', "A", 1);
        assert_eq!(
            verify(&other_key, &upper_payload, &expect, issued_at).unwrap_err(),
            VerifyError::Malformed
        );
        let upper_mac = format!(
            "{}.{}",
            &GOLDEN_VERIFY_TOKEN[..GOLDEN_VERIFY_TOKEN.rfind('.').unwrap()],
            GOLDEN_VERIFY_TOKEN[GOLDEN_VERIFY_TOKEN.rfind('.').unwrap() + 1..].to_uppercase()
        );
        assert_eq!(
            verify(&key, &upper_mac, &expect, issued_at).unwrap_err(),
            VerifyError::Malformed
        );

        // Truncated, extra segment, wrong prefix, NUL, multi-byte UTF-8 -> Malformed.
        assert_eq!(
            verify(
                &key,
                &GOLDEN_VERIFY_TOKEN[..GOLDEN_VERIFY_TOKEN.len() - 1],
                &expect,
                issued_at
            )
            .unwrap_err(),
            VerifyError::Malformed
        );
        assert_eq!(
            verify(
                &key,
                &format!("{GOLDEN_VERIFY_TOKEN}.00"),
                &expect,
                issued_at
            )
            .unwrap_err(),
            VerifyError::Malformed
        );
        assert_eq!(
            verify(
                &key,
                &GOLDEN_VERIFY_TOKEN.replacen("v1.", "v2.", 1),
                &expect,
                issued_at
            )
            .unwrap_err(),
            VerifyError::Malformed
        );
        assert_eq!(
            verify(
                &key,
                &GOLDEN_VERIFY_TOKEN.replacen("v1.", "V1.", 1),
                &expect,
                issued_at
            )
            .unwrap_err(),
            VerifyError::Malformed
        );
        assert_eq!(
            verify(&key, "v1.\0.\0", &expect, issued_at).unwrap_err(),
            VerifyError::Malformed
        );
        assert_eq!(
            verify(&key, "v1.🦀🦀.🦀🦀", &expect, issued_at).unwrap_err(),
            VerifyError::Malformed
        );

        // Bad MAC beats wrong purpose, wrong subject, expired, and wrong version.
        let wrong_expect = Expect {
            subject: Some(999),
            purpose: Purpose::Appeal,
        };
        assert_eq!(
            verify(
                &other_key,
                GOLDEN_VERIFY_TOKEN,
                &wrong_expect,
                issued_at + 10_000
            )
            .unwrap_err(),
            VerifyError::BadSignature
        );

        // Validly signed payloads with invalid inner fields -> Malformed.
        let make_payload = |ver: u8, subj: u64, purp: u8, nonce: [u8; 16], iat: i64, exp: i64| {
            let mut p = [0u8; PAYLOAD_LEN];
            p[0] = ver;
            p[1..9].copy_from_slice(&subj.to_be_bytes());
            p[9] = purp;
            p[10..26].copy_from_slice(&nonce);
            p[26..34].copy_from_slice(&iat.to_be_bytes());
            p[34..42].copy_from_slice(&exp.to_be_bytes());
            p
        };

        // Wrong version with bad MAC must fail with BadSignature (MAC before version).
        let bad_ver = sign_raw_payload(
            &key_bytes,
            &make_payload(2, 42, 2, golden_nonce(), issued_at, issued_at + 60),
        );
        assert_eq!(
            verify(&other_key, &bad_ver, &expect, issued_at).unwrap_err(),
            VerifyError::BadSignature
        );
        // Wrong version (validly signed) beats wrong purpose.
        assert_eq!(
            verify(&key, &bad_ver, &expect, issued_at).unwrap_err(),
            VerifyError::Malformed
        );

        // Zero subject (validly signed) -> Malformed.
        let zero_subj = sign_raw_payload(
            &key_bytes,
            &make_payload(1, 0, 1, golden_nonce(), issued_at, issued_at + 60),
        );
        assert_eq!(
            verify(
                &key,
                &zero_subj,
                &Expect {
                    subject: None,
                    purpose: Purpose::Verify
                },
                issued_at
            )
            .unwrap_err(),
            VerifyError::Malformed
        );

        // Weak all-zero nonce (validly signed) -> Malformed.
        let weak_nonce = sign_raw_payload(
            &key_bytes,
            &make_payload(1, 42, 1, [0u8; 16], issued_at, issued_at + 60),
        );
        assert_eq!(
            verify(
                &key,
                &weak_nonce,
                &Expect {
                    subject: Some(42),
                    purpose: Purpose::Verify
                },
                issued_at
            )
            .unwrap_err(),
            VerifyError::Malformed
        );

        // Unknown purpose byte (validly signed) -> Malformed.
        let bad_purp = sign_raw_payload(
            &key_bytes,
            &make_payload(1, 42, 3, golden_nonce(), issued_at, issued_at + 60),
        );
        assert_eq!(
            verify(
                &key,
                &bad_purp,
                &Expect {
                    subject: Some(42),
                    purpose: Purpose::Verify
                },
                issued_at
            )
            .unwrap_err(),
            VerifyError::Malformed
        );

        // Non-positive TTL (expires_at <= issued_at, validly signed) -> Malformed.
        let inverted_time = sign_raw_payload(
            &key_bytes,
            &make_payload(1, 42, 1, golden_nonce(), issued_at, issued_at),
        );
        assert_eq!(
            verify(
                &key,
                &inverted_time,
                &Expect {
                    subject: Some(42),
                    purpose: Purpose::Verify
                },
                issued_at - 1
            )
            .unwrap_err(),
            VerifyError::Malformed
        );

        // Purpose mismatch beats subject mismatch and expiry.
        assert_eq!(
            verify(&key, GOLDEN_VERIFY_TOKEN, &wrong_expect, issued_at + 10_000).unwrap_err(),
            VerifyError::WrongPurpose
        );

        // Subject mismatch beats not_yet_valid and expiry.
        let wrong_subject_only = Expect {
            subject: Some(999),
            purpose: Purpose::Verify,
        };
        assert_eq!(
            verify(
                &key,
                GOLDEN_VERIFY_TOKEN,
                &wrong_subject_only,
                issued_at + 10_000
            )
            .unwrap_err(),
            VerifyError::WrongSubject
        );
        assert_eq!(
            verify(
                &key,
                GOLDEN_VERIFY_TOKEN,
                &wrong_subject_only,
                issued_at - 100
            )
            .unwrap_err(),
            VerifyError::WrongSubject
        );
    }

    #[test]
    fn tamper_every_byte_position_fails() {
        let key = ChallengeKey::from_bytes(&golden_key_bytes()).unwrap();
        let expect = Expect {
            subject: Some(123_456_789_012_345_678),
            purpose: Purpose::Verify,
        };
        let orig = GOLDEN_VERIFY_TOKEN.as_bytes();
        for idx in 0..orig.len() {
            let mut mutated = orig.to_vec();
            mutated[idx] = match orig[idx] {
                b'0' => b'1',
                b'1' => b'2',
                b'a'..=b'e' => orig[idx] + 1,
                b'f' => b'0',
                b'2'..=b'9' => b'0',
                b'.' => b'-',
                b'v' => b'w',
                _ => b'0',
            };
            let s = std::str::from_utf8(&mutated).unwrap();
            assert!(
                verify(&key, s, &expect, 1_700_000_010).is_err(),
                "tampering byte at index {idx} unexpectedly verified"
            );
        }
    }

    fn check_rejected_lifetime(issued_at: i64, expires_at: i64) {
        let key_bytes = golden_key_bytes();
        let key = ChallengeKey::from_bytes(&key_bytes).unwrap();
        let mut payload = [0; PAYLOAD_LEN];
        payload[0] = TOKEN_VERSION;
        payload[1..9].copy_from_slice(&42u64.to_be_bytes());
        payload[9] = Purpose::Verify.as_byte();
        payload[10..26].copy_from_slice(&golden_nonce());
        payload[26..34].copy_from_slice(&issued_at.to_be_bytes());
        payload[34..42].copy_from_slice(&expires_at.to_be_bytes());
        let token = sign_raw_payload(&key_bytes, &payload);
        let expect = Expect {
            subject: Some(42),
            purpose: Purpose::Verify,
        };
        assert_eq!(
            verify(&key, &token, &expect, issued_at),
            Err(VerifyError::Malformed)
        );
    }

    #[test]
    fn hardening_rejects_signed_ttl_below_minimum() {
        check_rejected_lifetime(1_000, 1_000 + MIN_TTL_SECS - 1);
    }

    #[test]
    fn hardening_rejects_signed_ttl_above_maximum() {
        check_rejected_lifetime(1_000, 1_000 + MAX_TTL_SECS + 1);
    }

    #[test]
    fn hardening_rejects_signed_ttl_overflow() {
        check_rejected_lifetime(i64::MIN, i64::MAX);
    }

    fn verified_fixture(subject: u64, nonce_id: u64, now: i64, ttl: i64) -> Claims {
        let key = ChallengeKey::from_bytes(&golden_key_bytes()).unwrap();
        let mut nonce = [0; 16];
        nonce[8..].copy_from_slice(&nonce_id.to_be_bytes());
        let token = issue(&key, subject, Purpose::Verify, nonce, now, ttl).unwrap();
        let expect = Expect {
            subject: Some(subject),
            purpose: Purpose::Verify,
        };
        verify(&key, &token, &expect, now).unwrap()
    }

    #[test]
    fn hardening_subject_quota_is_isolated_and_recovers_at_expiry() {
        let mut used = UsedNonces::new();
        let now = 1_000;
        let first = verified_fixture(42, 1, now, 30);
        used.consume(&first, now).unwrap();
        for nonce_id in 2..=100 {
            let claims = verified_fixture(42, nonce_id, now, 60);
            used.consume(&claims, now).unwrap();
        }
        let extra = verified_fixture(42, 101, now, 60);
        assert_eq!(used.consume(&extra, now), Err(ReplayError::UsedSetFull));
        assert_eq!(used.len(), 100);
        assert_eq!(used.consume(&first, now), Err(ReplayError::Replayed));

        let other = verified_fixture(43, 1, now, 60);
        used.consume(&other, now).unwrap();
        used.consume(&extra, now + 30).unwrap();
        assert_eq!(used.len(), 101);
    }

    #[test]
    fn hardening_direct_consume_refuses_expired_claims() {
        let mut used = UsedNonces::new();
        let claims = verified_fixture(42, 1, 1_000, MIN_TTL_SECS);
        for now in [claims.expires_at(), claims.expires_at() + 1] {
            assert_eq!(
                used.consume(&claims, now).map_err(ReplayError::code),
                Err("expired")
            );
            assert!(used.is_empty());
        }
    }

    #[test]
    fn hardening_sweep_watermark_never_moves_backwards() {
        let mut used = UsedNonces::new();
        let claims = verified_fixture(42, 1, 1_000, 60);
        used.sweep(1_002);
        used.sweep(1_001);
        assert_eq!(used.consume(&claims, 1_001), Err(ReplayError::Replayed));
        assert!(used.is_empty());
        used.consume(&claims, 1_002).unwrap();
    }

    #[test]
    fn hardening_consume_also_advances_watermark() {
        let mut used = UsedNonces::new();
        let first = verified_fixture(42, 1, 1_000, 60);
        let second = verified_fixture(43, 1, 1_000, 60);
        used.consume(&first, 1_002).unwrap();
        assert_eq!(used.consume(&second, 1_001), Err(ReplayError::Replayed));
        assert_eq!(used.len(), 1);
        used.consume(&second, 1_002).unwrap();
    }

    #[test]
    fn hardening_replay_clock_survives_removal_of_last_entry() {
        let mut used = UsedNonces::new();
        let first = verified_fixture(42, 1, 1_000, 60);
        let expiry = first.expires_at();
        let fresh = verified_fixture(43, 2, expiry - 1, 60);

        used.consume(&first, first.issued_at()).unwrap();
        used.sweep(expiry - 1);
        assert_eq!(used.len(), 1);
        used.sweep(expiry);
        assert!(used.is_empty());

        // Expiry cleanup must not reset the replay clock, even when no
        // individual nonce remains to reject a request with stale time.
        assert_eq!(used.high_water, Some(expiry));
        assert_eq!(used.consume(&fresh, expiry - 1), Err(ReplayError::Replayed));
        assert!(used.is_empty());

        // The same fresh claim is accepted at the current replay clock.
        used.consume(&fresh, expiry).unwrap();
        assert_eq!(used.len(), 1);
    }

    #[test]
    fn replay_sweep_reuse_and_verify_and_consume() {
        let key = ChallengeKey::from_bytes(&golden_key_bytes()).unwrap();
        let mut used = UsedNonces::new();
        assert_eq!(UsedNonces::CAPACITY, 10_000);
        assert!(used.is_empty());

        let nonce = golden_nonce();
        let t0 = 5_000_000i64;
        let tok = issue(&key, 77, Purpose::Verify, nonce, t0, 60).unwrap();
        let expect_ok = Expect {
            subject: Some(77),
            purpose: Purpose::Verify,
        };
        let expect_wrong_purpose = Expect {
            subject: Some(77),
            purpose: Purpose::Appeal,
        };

        // Bad verify must never burn the nonce.
        assert_eq!(
            verify_and_consume(&key, &tok, &expect_wrong_purpose, t0, &mut used).unwrap_err(),
            ConsumeError::Verify(VerifyError::WrongPurpose)
        );
        assert_eq!(used.len(), 0);

        // First valid consume succeeds.
        let claims = verify_and_consume(&key, &tok, &expect_ok, t0, &mut used).unwrap();
        assert_eq!(claims.subject(), 77);
        assert_eq!(used.len(), 1);

        // Replay before expiry fails.
        assert_eq!(
            verify_and_consume(&key, &tok, &expect_ok, t0 + 59, &mut used).unwrap_err(),
            ConsumeError::Replay(ReplayError::Replayed)
        );

        // Same nonce for a different subject is distinct and succeeds at the current time.
        let tok_other = issue(&key, 78, Purpose::Verify, nonce, t0, 60).unwrap();
        assert!(verify_and_consume(
            &key,
            &tok_other,
            &Expect {
                subject: Some(78),
                purpose: Purpose::Verify,
            },
            t0 + 59,
            &mut used
        )
        .is_ok());
        assert_eq!(used.len(), 2);

        // At expiry, old token fails with Expired, and a NEW token with the same nonce+subject succeeds after sweep.
        assert_eq!(
            verify_and_consume(&key, &tok, &expect_ok, t0 + 60, &mut used).unwrap_err(),
            ConsumeError::Verify(VerifyError::Expired)
        );
        let new_tok = issue(&key, 77, Purpose::Verify, nonce, t0 + 60, 60).unwrap();
        assert!(verify_and_consume(&key, &new_tok, &expect_ok, t0 + 60, &mut used).is_ok());
        assert_eq!(used.len(), 1);
    }

    #[test]
    fn used_nonces_full_set_refuses_and_recovers_after_sweep() {
        let key = ChallengeKey::from_bytes(&golden_key_bytes()).unwrap();
        let mut used = UsedNonces::new();
        let t0 = 10_000i64;
        let expect = Expect {
            subject: None,
            purpose: Purpose::Verify,
        };

        for i in 0..UsedNonces::CAPACITY {
            let mut nonce = [0u8; 16];
            nonce[0..8].copy_from_slice(&((i as u64) + 1).to_be_bytes());
            let ttl = if i == 0 { 30 } else { 600 };
            // Exercise the global limit without saturating any subject's quota.
            let subject = 100 + i as u64;
            let tok = issue(&key, subject, Purpose::Verify, nonce, t0, ttl).unwrap();
            let claims = verify(&key, &tok, &expect, t0).unwrap();
            used.consume(&claims, t0).unwrap();
        }
        assert_eq!(used.len(), UsedNonces::CAPACITY);

        let mut extra_nonce = [0u8; 16];
        extra_nonce[0] = 0xff;
        let extra_tok = issue(&key, 100, Purpose::Verify, extra_nonce, t0, 600).unwrap();
        let extra_claims = verify(&key, &extra_tok, &expect, t0).unwrap();
        assert_eq!(
            used.consume(&extra_claims, t0 + 29).unwrap_err(),
            ReplayError::UsedSetFull
        );
        assert_eq!(used.len(), UsedNonces::CAPACITY);

        // At t0 + 30, entry 0 expires and is swept, freeing 1 slot.
        assert!(used.consume(&extra_claims, t0 + 30).is_ok());
        assert_eq!(used.len(), UsedNonces::CAPACITY);
    }

    #[test]
    fn privacy_sentinel_never_leaks_key_subject_nonce_or_token() {
        let key_str = "SENTINEL-KEY-SECRET-999999999999";
        let key = ChallengeKey::from_bytes(key_str.as_bytes()).unwrap();
        let subject = 987_654_321_098_765_432u64;
        let subject_str = subject.to_string();
        let nonce = [
            0xde, 0xad, 0xbe, 0xef, 0xca, 0xfe, 0xba, 0xbe, 0x13, 0x37, 0x42, 0x24, 0x99, 0x88,
            0x77, 0x66,
        ];
        let nonce_hex = hex_lower(&nonce);
        let tok = issue(&key, subject, Purpose::Verify, nonce, 1_700_000_000, 300).unwrap();
        let expect = Expect {
            subject: Some(subject),
            purpose: Purpose::Verify,
        };
        let mut used = UsedNonces::new();
        let claims = verify_and_consume(&key, &tok, &expect, 1_700_000_000, &mut used).unwrap();

        let claims_dbg = format!("{claims:?}");
        assert!(claims_dbg.contains("verify"));
        assert!(claims_dbg.contains("has_subject: true"));
        assert!(claims_dbg.contains("has_nonce: true"));

        let samples = vec![
            format!("{key:?}"),
            claims_dbg,
            format!("{expect:?}"),
            format!("{used:?}"),
            format!("{:?}", KeyError::TooShort),
            format!("{}", KeyError::TooLong),
            format!("{:?}", IssueError::InvalidSubject),
            format!("{}", IssueError::WeakNonce),
            format!("{}", IssueError::TtlTooShort),
            format!("{}", IssueError::TtlTooLong),
            format!("{}", IssueError::Overflow),
            format!("{:?}", VerifyError::TooLong),
            format!("{}", VerifyError::Malformed),
            format!("{}", VerifyError::BadSignature),
            format!("{}", VerifyError::WrongPurpose),
            format!("{}", VerifyError::WrongSubject),
            format!("{}", VerifyError::NotYetValid),
            format!("{}", VerifyError::Expired),
            format!("{:?}", ReplayError::Replayed),
            format!("{}", ReplayError::UsedSetFull),
            format!("{:?}", ConsumeError::Verify(VerifyError::BadSignature)),
            format!("{}", ConsumeError::Replay(ReplayError::Replayed)),
        ];

        let payload_hex = tok.split('.').nth(1).unwrap();
        let mac_hex = tok.split('.').nth(2).unwrap();
        for sample in &samples {
            assert!(!sample.contains(key_str), "leaked key in {sample}");
            assert!(!sample.contains(&subject_str), "leaked subject in {sample}");
            assert!(!sample.contains(&nonce_hex), "leaked nonce in {sample}");
            assert!(!sample.contains(&tok), "leaked token in {sample}");
            assert!(!sample.contains(payload_hex), "leaked payload in {sample}");
            assert!(!sample.contains(mac_hex), "leaked mac in {sample}");
        }
    }

    #[test]
    fn seeded_property_sweep_20000_cases() {
        let mut rng = XorShift64(0x5eed_cafe_1234_5678);
        let key_a = ChallengeKey::from_bytes(&golden_key_bytes()).unwrap();
        let key_b = ChallengeKey::from_bytes(&[0xa5u8; 48]).unwrap();
        let mut used = UsedNonces::new();

        for case in 0..20_000usize {
            let subject = (rng.next_u64() | 1).max(1);
            let purpose = if rng.next_u64() & 1 == 0 {
                Purpose::Verify
            } else {
                Purpose::Appeal
            };
            let nonce = rng.next_nonce();
            let issued_at = (rng.next_u64() % 2_000_000_000) as i64 + 1_000_000;
            let ttl =
                MIN_TTL_SECS + (rng.next_u64() as i64).rem_euclid(MAX_TTL_SECS - MIN_TTL_SECS + 1);
            let expires_at = issued_at + ttl;

            let token = issue(&key_a, subject, purpose, nonce, issued_at, ttl).unwrap();
            let expect = Expect {
                subject: Some(subject),
                purpose,
            };

            // 1. Wrong key never verifies.
            assert_eq!(
                verify(&key_b, &token, &expect, issued_at).unwrap_err(),
                VerifyError::BadSignature
            );

            // 2. Single-byte tamper at a rotating position covering all three segments fails.
            let mut bytes = token.as_bytes().to_vec();
            let pos = case % bytes.len();
            bytes[pos] = match bytes[pos] {
                b'0'..=b'8' => bytes[pos] + 1,
                b'9' => b'a',
                b'a'..=b'e' => bytes[pos] + 1,
                b'f' => b'0',
                b'.' => b'_',
                b'v' => b'x',
                _ => b'0',
            };
            let tampered = std::str::from_utf8(&bytes).unwrap();
            assert!(verify(&key_a, tampered, &expect, issued_at).is_err());

            // 3. Monotone validity window: exactly [issued_at - 5 ..= expires_at - 1].
            assert_eq!(
                verify(&key_a, &token, &expect, issued_at - 6).unwrap_err(),
                VerifyError::NotYetValid
            );
            assert!(verify(&key_a, &token, &expect, issued_at - 5).is_ok());
            assert!(verify(&key_a, &token, &expect, issued_at).is_ok());
            assert!(verify(&key_a, &token, &expect, expires_at - 1).is_ok());
            assert_eq!(
                verify(&key_a, &token, &expect, expires_at).unwrap_err(),
                VerifyError::Expired
            );

            // 4. Consume-after-consume is always replayed until expiry; capacity never exceeded.
            // Start each case at or after the previous case's last consume time.
            let base_t = 10_000_000i64 + (case as i64) * 30;
            let replay_tok = issue(&key_a, subject, purpose, nonce, base_t, 30).unwrap();
            let first = verify_and_consume(&key_a, &replay_tok, &expect, base_t, &mut used);
            assert!(first.is_ok());
            assert!(used.len() <= UsedNonces::CAPACITY);
            assert_eq!(
                verify_and_consume(&key_a, &replay_tok, &expect, base_t + 29, &mut used)
                    .unwrap_err(),
                ConsumeError::Replay(ReplayError::Replayed)
            );
            assert!(used.len() <= UsedNonces::CAPACITY);

            if case % 500 == 0 {
                // After expiry, old token fails with Expired and new token with same nonce+subject succeeds.
                assert_eq!(
                    verify_and_consume(&key_a, &replay_tok, &expect, base_t + 30, &mut used)
                        .unwrap_err(),
                    ConsumeError::Verify(VerifyError::Expired)
                );
                let fresh = issue(&key_a, subject, purpose, nonce, base_t + 30, 30).unwrap();
                assert!(
                    verify_and_consume(&key_a, &fresh, &expect, base_t + 30, &mut used).is_ok()
                );
                assert!(used.len() <= UsedNonces::CAPACITY);
            }
        }
    }
}
