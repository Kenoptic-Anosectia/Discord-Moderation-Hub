//! Pure alt-signal policy (VP2): keyed hashing, retention expiry, investigator audit.
//!
//! Discord-free. No serenity type, no I/O, no clock read, no randomness. Every
//! timestamp and every id is passed in by the caller. `Debug` and `Display`
//! print codes, counts and presence flags only: never an address, an ASN, a
//! user agent, a device string or a hash.
//!
//! The module is unwired: a later card removes the module-level
//! `allow(dead_code)` in `super::mod`.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::settings::{parse_duration_secs, parse_mode, Mode, SettingError};

// ---------------------------------------------------------------------------
// Configuration keys, defaults and bounds
// ---------------------------------------------------------------------------

/// Environment key holding the operating mode (`off`, `shadow`, `live`).
///
/// Default: `off`. An unrecognised value reads as `off`.
pub const KEY_MODE: &str = "ALTSIG_MODE";
/// Environment key holding the retention of a member who left, in whole days.
///
/// Default: `90`. Accepted range: `7..=365`.
pub const KEY_LEAVE_DAYS: &str = "ALTSIG_LEAVE_DAYS";
/// Environment key holding the retention of a banned member, in whole days.
///
/// Default: `365`. Accepted range: `30..=1095`.
pub const KEY_BAN_DAYS: &str = "ALTSIG_BAN_DAYS";

/// Default retention of a member who left, in days.
pub const DEFAULT_LEAVE_DAYS: u32 = 90;
/// Smallest accepted leave retention, in days.
pub const MIN_LEAVE_DAYS: u32 = 7;
/// Largest accepted leave retention, in days.
pub const MAX_LEAVE_DAYS: u32 = 365;
/// Default retention of a banned member, in days.
pub const DEFAULT_BAN_DAYS: u32 = 365;
/// Smallest accepted ban retention, in days.
pub const MIN_BAN_DAYS: u32 = 30;
/// Largest accepted ban retention, in days.
pub const MAX_BAN_DAYS: u32 = 1095;

/// Seconds in one whole day. Retention clocks are whole days.
pub const SECONDS_PER_DAY: i64 = 86_400;

/// Smallest accepted HMAC key length, in bytes.
pub const MIN_KEY_BYTES: usize = 32;
/// Largest accepted HMAC key length, in bytes.
pub const MAX_KEY_BYTES: usize = 128;
/// Key version used by [`SignalKey::from_bytes`].
pub const DEFAULT_KEY_VERSION: u8 = 1;

/// Domain-separation label of the version-scoped subkey.
pub const LABEL_KEY: &str = "skynet-alt/key/v1";
/// Domain-separation label of the network signal.
pub const LABEL_NETWORK: &str = "skynet-alt/network/v1";
/// Domain-separation label of the ASN + user-agent family signal.
pub const LABEL_ASN_UA: &str = "skynet-alt/asn-ua/v1";
/// Domain-separation label of the device signal.
pub const LABEL_DEVICE: &str = "skynet-alt/device/v1";

/// Longest accepted user agent, in bytes.
pub const MAX_UA_BYTES: usize = 512;
/// Longest accepted device signal, in bytes.
pub const MAX_DEVICE_BYTES: usize = 512;
/// Longest accepted extension reason, in characters.
pub const MAX_REASON_CHARS: usize = 64;
/// Longest an owner extension may run past the base expiry, in whole days.
///
/// Provisional planning value (equal to [`MAX_BAN_DAYS`]) pending the owner's
/// decision D3 of the security review. It is a constant, not a key.
pub const MAX_EXTENSION_DAYS: u32 = 1095;
/// How far after `now` a recorded membership timestamp may lie, in seconds.
pub const MAX_FUTURE_SKEW_SECS: i64 = 300;

// ---------------------------------------------------------------------------
// 1. Key material
// ---------------------------------------------------------------------------

/// Stable reason a key was refused. Never carries the key bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum KeyError {
    /// Fewer than [`MIN_KEY_BYTES`] bytes were supplied.
    TooShort,
    /// More than [`MAX_KEY_BYTES`] bytes were supplied.
    TooLong,
}

impl KeyError {
    /// Stable machine code. Never a value.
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
        write!(f, "alt-signal key refused: {}", self.code())
    }
}

impl std::error::Error for KeyError {}

/// The server-side HMAC key. The bytes are never exposed and never printed.
#[derive(Clone)]
pub struct SignalKey {
    bytes: Vec<u8>,
    key_version: u8,
}

impl SignalKey {
    /// Builds a key from raw bytes with the default key version.
    ///
    /// The key must be 32..=128 bytes long; anything shorter is
    /// [`KeyError::TooShort`] and anything longer is [`KeyError::TooLong`].
    pub fn from_bytes(bytes: &[u8]) -> Result<SignalKey, KeyError> {
        SignalKey::from_bytes_versioned(bytes, DEFAULT_KEY_VERSION)
    }

    /// Builds a key from raw bytes with an explicit key version.
    ///
    /// The key must be 32..=128 bytes long; anything shorter is
    /// [`KeyError::TooShort`] and anything longer is [`KeyError::TooLong`].
    pub fn from_bytes_versioned(bytes: &[u8], key_version: u8) -> Result<SignalKey, KeyError> {
        if bytes.len() < MIN_KEY_BYTES {
            return Err(KeyError::TooShort);
        }
        if bytes.len() > MAX_KEY_BYTES {
            return Err(KeyError::TooLong);
        }
        Ok(SignalKey {
            bytes: bytes.to_vec(),
            key_version,
        })
    }

    /// The key version. Part of the key, and it changes every hash.
    pub fn key_version(&self) -> u8 {
        self.key_version
    }
}

impl fmt::Debug for SignalKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SignalKey(redacted)")
    }
}

/// HMAC-SHA256 of `msg` under `key`, as a fixed-size array.
///
/// Crate-private: the raw key bytes never leave this module.
pub(crate) fn mac(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key);
    let tag = ring::hmac::sign(&key, msg);
    let mut out = [0u8; 32];
    out.copy_from_slice(tag.as_ref());
    out
}

/// The version-scoped subkey every signal hash is computed under.
fn derived_key(key: &SignalKey) -> [u8; 32] {
    let mut msg = Vec::with_capacity(LABEL_KEY.len() + 2);
    msg.extend_from_slice(LABEL_KEY.as_bytes());
    msg.push(0);
    msg.push(key.key_version);
    mac(&key.bytes, &msg)
}

/// The first 16 bytes of `HMAC(subkey, label || 0x00 || canonical)`.
fn hash16(subkey: &[u8; 32], label: &str, canonical: &str) -> [u8; 16] {
    let mut msg = Vec::with_capacity(label.len() + 1 + canonical.len());
    msg.extend_from_slice(label.as_bytes());
    msg.push(0);
    msg.extend_from_slice(canonical.as_bytes());
    let full = mac(subkey, &msg);
    let mut out = [0u8; 16];
    out.copy_from_slice(&full[..16]);
    out
}

// ---------------------------------------------------------------------------
// 2. Coarse user-agent family
// ---------------------------------------------------------------------------

/// The browser family of a user agent.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UaBrowser {
    /// Edge (its user agent also says Chrome).
    Edge,
    /// Opera (its user agent also says Chrome).
    Opera,
    /// Firefox.
    Firefox,
    /// Chrome.
    Chrome,
    /// Safari.
    Safari,
    /// No browser rule matched.
    Other,
}

impl UaBrowser {
    /// Stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            UaBrowser::Edge => "edge",
            UaBrowser::Opera => "opera",
            UaBrowser::Firefox => "firefox",
            UaBrowser::Chrome => "chrome",
            UaBrowser::Safari => "safari",
            UaBrowser::Other => "other",
        }
    }
}

/// The operating-system family of a user agent.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UaOs {
    /// Windows.
    Windows,
    /// macOS.
    Mac,
    /// Linux.
    Linux,
    /// Android.
    Android,
    /// iOS.
    Ios,
    /// No operating-system rule matched.
    Other,
}

impl UaOs {
    /// Stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            UaOs::Windows => "windows",
            UaOs::Mac => "mac",
            UaOs::Linux => "linux",
            UaOs::Android => "android",
            UaOs::Ios => "ios",
            UaOs::Other => "other",
        }
    }
}

/// The coarse family of a user agent: a browser and an operating system.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct UaFamily {
    /// The browser family.
    pub browser: UaBrowser,
    /// The operating-system family.
    pub os: UaOs,
}

impl fmt::Debug for UaFamily {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UaFamily")
            .field("browser", &self.browser.code())
            .field("os", &self.os.code())
            .finish()
    }
}

/// The coarse family of a user agent, or `None` when it is unusable.
///
/// A user agent is unusable when it is empty or longer than
/// [`MAX_UA_BYTES`] bytes.
pub fn ua_family(user_agent: &str) -> Option<UaFamily> {
    if user_agent.is_empty() || user_agent.len() > MAX_UA_BYTES {
        return None;
    }
    let lower = user_agent.to_ascii_lowercase();
    let browser = if lower.contains("edge") || lower.contains("edg/") {
        UaBrowser::Edge
    } else if lower.contains("opera") || lower.contains("opr/") {
        UaBrowser::Opera
    } else if lower.contains("firefox") {
        UaBrowser::Firefox
    } else if lower.contains("chrome") {
        UaBrowser::Chrome
    } else if lower.contains("safari") {
        UaBrowser::Safari
    } else {
        UaBrowser::Other
    };
    let os = if lower.contains("windows") {
        UaOs::Windows
    } else if lower.contains("android") {
        UaOs::Android
    } else if lower.contains("iphone") || lower.contains("ipad") || lower.contains("ipod") {
        UaOs::Ios
    } else if lower.contains("mac os") || lower.contains("macintosh") {
        UaOs::Mac
    } else if lower.contains("linux") {
        UaOs::Linux
    } else {
        UaOs::Other
    };
    Some(UaFamily { browser, os })
}

// ---------------------------------------------------------------------------
// 3. Signals
// ---------------------------------------------------------------------------

/// Why a signal produced no hash.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Note {
    /// The address was absent or in a range that carries no signal.
    IpNotInformative,
    /// No ASN was available for the ASN + user-agent signal.
    AsnMissing,
    /// The user agent was absent, empty or too long to be usable.
    UaUnusable,
    /// The device signal was absent or empty.
    DeviceEmpty,
    /// The device signal was too long or held a non-printable byte.
    DeviceUnusable,
}

impl Note {
    /// Stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            Note::IpNotInformative => "ip_not_informative",
            Note::AsnMissing => "asn_missing",
            Note::UaUnusable => "ua_unusable",
            Note::DeviceEmpty => "device_empty",
            Note::DeviceUnusable => "device_unusable",
        }
    }
}

impl fmt::Debug for Note {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// The raw signals one member presented. Nothing here is stored as it is.
#[derive(Clone, Copy)]
pub struct RawSignals<'a> {
    /// The address the member connected from, if one was collected.
    pub ip: Option<IpAddr>,
    /// The autonomous system number, if one was looked up.
    pub asn: Option<u32>,
    /// The user agent the page reported, if any.
    pub user_agent: Option<&'a str>,
    /// The opaque client-signal string the page reported, if any.
    pub device: Option<&'a str>,
}

impl fmt::Debug for RawSignals<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RawSignals")
            .field("ip", &self.ip.is_some())
            .field("asn", &self.asn.is_some())
            .field("user_agent", &self.user_agent.is_some())
            .field("device", &self.device.is_some())
            .finish()
    }
}

/// The keyed hashes of one member's signals, plus why a signal is missing.
#[derive(Clone, PartialEq, Eq)]
pub struct Hashed {
    /// The hash of the network signal.
    pub network: Option<[u8; 16]>,
    /// The hash of the ASN + user-agent family signal.
    pub asn_ua: Option<[u8; 16]>,
    /// The hash of the device signal.
    pub device: Option<[u8; 16]>,
    /// The version of the key the hashes were computed under.
    pub key_version: u8,
    /// Why a signal produced no hash.
    pub notes: Vec<Note>,
}

impl fmt::Debug for Hashed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hashed")
            .field("network", &self.network.is_some())
            .field("asn_ua", &self.asn_ua.is_some())
            .field("device", &self.device.is_some())
            .field("notes", &self.notes)
            .finish()
    }
}

/// The canonical network text of an address, or `None` when it carries no signal.
///
/// An IPv4 address is masked to its /24 and an IPv6 address to its /56. An
/// IPv4-mapped IPv6 address (`::ffff:a.b.c.d`) is treated as IPv4, and so is a
/// 6to4 address (`2002:aabb:ccdd::/48`) by its embedded IPv4 address.
fn canonical_network(ip: Option<IpAddr>) -> Option<String> {
    let ip = ip?;
    match ip {
        IpAddr::V4(v4) => {
            if !informative_v4(v4) {
                return None;
            }
            let mut o = v4.octets();
            o[3] = 0;
            Some(format!("{}.{}.{}.{}", o[0], o[1], o[2], o[3]))
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return canonical_network(Some(IpAddr::V4(v4)));
            }
            let o = v6.octets();
            if o[0] == 0x20 && o[1] == 0x02 {
                let embedded = Ipv4Addr::new(o[2], o[3], o[4], o[5]);
                return canonical_network(Some(IpAddr::V4(embedded)));
            }
            if !informative_v6(v6) {
                return None;
            }
            let mut o = o;
            for b in o[7..16].iter_mut() {
                *b = 0;
            }
            Some(Ipv6Addr::from(o).to_string())
        }
    }
}

/// Whether an IPv4 address carries a usable network signal.
fn informative_v4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    if v4.is_unspecified() || v4.is_loopback() || v4.is_link_local() {
        return false;
    }
    // 0.0.0.0/8 ("this network") and 240.0.0.0/4 (reserved, incl. broadcast).
    if o[0] == 0 || o[0] >= 240 {
        return false;
    }
    // 198.18.0.0/15 (benchmarking).
    if o[0] == 198 && (o[1] & 0xfe) == 18 {
        return false;
    }
    if v4.is_private() {
        return false;
    }
    if o[0] == 100 && (64..=127).contains(&o[1]) {
        return false;
    }
    if v4.is_multicast() {
        return false;
    }
    if o[0] == 192 && o[1] == 0 && o[2] == 2 {
        return false;
    }
    if o[0] == 198 && o[1] == 51 && o[2] == 100 {
        return false;
    }
    if o[0] == 203 && o[1] == 0 && o[2] == 113 {
        return false;
    }
    true
}

/// Whether an IPv6 address carries a usable network signal.
fn informative_v6(v6: Ipv6Addr) -> bool {
    let o = v6.octets();
    if v6.is_unspecified() || v6.is_loopback() {
        return false;
    }
    // ::/96 (IPv4-compatible): every such address would share one /56.
    if o[..12].iter().all(|b| *b == 0) {
        return false;
    }
    // 2001::/32 (Teredo): the first 56 bits hold the Teredo server's IPv4 address, shared by all its clients.
    if o[0] == 0x20 && o[1] == 0x01 && o[2] == 0 && o[3] == 0 {
        return false;
    }
    if o[0] == 0xfe && (o[1] & 0xc0) == 0x80 {
        return false;
    }
    if (o[0] & 0xfe) == 0xfc {
        return false;
    }
    if o[0] == 0xff {
        return false;
    }
    if o[0] == 0x20 && o[1] == 0x01 && o[2] == 0x0d && o[3] == 0xb8 {
        return false;
    }
    true
}

/// The keyed hashes of one member's signals.
///
/// Nothing raw is kept: only the hashes, the key version and the reason a
/// signal produced no hash.
pub fn hash_signals(key: &SignalKey, raw: &RawSignals<'_>) -> Hashed {
    let subkey = derived_key(key);
    let mut notes: Vec<Note> = Vec::new();

    let network = match canonical_network(raw.ip) {
        Some(canonical) => Some(hash16(&subkey, LABEL_NETWORK, &canonical)),
        None => {
            notes.push(Note::IpNotInformative);
            None
        }
    };

    let family = raw.user_agent.and_then(ua_family);
    if raw.asn.is_none() {
        notes.push(Note::AsnMissing);
    }
    if family.is_none() {
        notes.push(Note::UaUnusable);
    }
    let asn_ua = match (raw.asn, family) {
        (Some(asn), Some(family)) => {
            let canonical = format!("{}:{}:{}", asn, family.browser.code(), family.os.code());
            Some(hash16(&subkey, LABEL_ASN_UA, &canonical))
        }
        _ => None,
    };

    let device = match raw.device {
        None => {
            notes.push(Note::DeviceEmpty);
            None
        }
        Some(signal) => {
            let trimmed = signal.trim();
            if trimmed.is_empty() {
                notes.push(Note::DeviceEmpty);
                None
            } else if trimmed.len() > MAX_DEVICE_BYTES
                || !trimmed.bytes().all(|b| (0x20..=0x7e).contains(&b))
            {
                notes.push(Note::DeviceUnusable);
                None
            } else {
                Some(hash16(&subkey, LABEL_DEVICE, trimmed))
            }
        }
    };

    Hashed {
        network,
        asn_ua,
        device,
        key_version: key.key_version(),
        notes,
    }
}

// ---------------------------------------------------------------------------
// 4. Retention
// ---------------------------------------------------------------------------

/// Stable reason a setting was refused. Never carries the value.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SettingsErrorKind {
    /// The value was not a plain decimal number.
    Malformed,
    /// The number was outside the range of its key.
    OutOfRange,
}

impl SettingsErrorKind {
    /// Stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            SettingsErrorKind::Malformed => "malformed",
            SettingsErrorKind::OutOfRange => "out_of_range",
        }
    }
}

/// A refused setting. Names the key only, never the value.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SettingsError {
    /// The configuration key that was refused.
    pub key: &'static str,
    /// The stable reason.
    pub kind: SettingsErrorKind,
}

impl fmt::Debug for SettingsErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl fmt::Debug for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SettingsError")
            .field("key", &self.key)
            .field("kind", &self.kind.code())
            .finish()
    }
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "alt-signal setting {} refused: {}",
            self.key,
            self.kind.code()
        )
    }
}

impl std::error::Error for SettingsError {}

/// Validated alt-signal settings.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RetentionSettings {
    mode: Mode,
    leave_days: u32,
    ban_days: u32,
}

impl RetentionSettings {
    /// Parses the settings from an injected key lookup.
    ///
    /// A missing or blank key takes its default. A malformed value or a value
    /// outside the range of its key is refused with an error that names the key
    /// only. An unrecognised mode reads as `off`.
    pub fn parse(
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<RetentionSettings, SettingsError> {
        let mode = parse_mode(KEY_MODE, lookup(KEY_MODE).as_deref()).unwrap_or(Mode::Off);
        let leave_days = read_days(
            &lookup,
            KEY_LEAVE_DAYS,
            DEFAULT_LEAVE_DAYS,
            MIN_LEAVE_DAYS,
            MAX_LEAVE_DAYS,
        )?;
        let ban_days = read_days(
            &lookup,
            KEY_BAN_DAYS,
            DEFAULT_BAN_DAYS,
            MIN_BAN_DAYS,
            MAX_BAN_DAYS,
        )?;
        Ok(RetentionSettings {
            mode,
            leave_days,
            ban_days,
        })
    }

    /// The operating mode.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Retention of a member who left, in whole days.
    pub fn leave_days(&self) -> u32 {
        self.leave_days
    }

    /// Retention of a banned member, in whole days.
    pub fn ban_days(&self) -> u32 {
        self.ban_days
    }
}

impl fmt::Debug for RetentionSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RetentionSettings")
            .field("mode", &mode_code(self.mode))
            .field("leave_days", &self.leave_days)
            .field("ban_days", &self.ban_days)
            .finish()
    }
}

/// The stable code of a mode.
fn mode_code(mode: Mode) -> &'static str {
    match mode {
        Mode::Off => "off",
        Mode::Shadow => "shadow",
        Mode::Live => "live",
    }
}

/// Reads a whole-day count from the lookup.
///
/// The K06 duration helper supplies the digit and range validation; its own
/// unit is seconds, so the bounds below are day counts.
fn read_days(
    lookup: &impl Fn(&str) -> Option<String>,
    key: &'static str,
    default: u32,
    min: u32,
    max: u32,
) -> Result<u32, SettingsError> {
    let Some(raw) = lookup(key) else {
        return Ok(default);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(default);
    }
    match parse_duration_secs(key, Some(trimmed), u64::from(min), u64::from(max)) {
        Ok(value) => u32::try_from(value).map_err(|_| SettingsError {
            key,
            kind: SettingsErrorKind::OutOfRange,
        }),
        Err(SettingError::OutOfRange(_)) => Err(SettingsError {
            key,
            kind: SettingsErrorKind::OutOfRange,
        }),
        Err(_) => Err(SettingsError {
            key,
            kind: SettingsErrorKind::Malformed,
        }),
    }
}

/// The state of a member's membership, as far as retention is concerned.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MemberState {
    /// The member is still in the server: no signal expires.
    Present,
    /// The member left the server at this unix second.
    Left { at: i64 },
    /// The member was banned at this unix second.
    Banned { at: i64 },
    /// The member's ban was lifted at this unix second. A lifted ban counts
    /// as a leave at the time of the lift.
    BanLifted { at: i64 },
}

impl fmt::Debug for MemberState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let code = match self {
            MemberState::Present => "present",
            MemberState::Left { .. } => "left",
            MemberState::Banned { .. } => "banned",
            MemberState::BanLifted { .. } => "ban_lifted",
        };
        f.debug_struct("MemberState").field("state", &code).finish()
    }
}

/// An owner-approved extension of a retention clock.
#[derive(Clone, PartialEq, Eq)]
pub struct Extension {
    until: i64,
    reason: String,
    by_owner: bool,
}

impl Extension {
    /// Builds an extension. The reason is free text here; whether it counts
    /// is decided by [`Extension::reason_is_valid`].
    pub fn new(until: i64, reason: impl Into<String>, by_owner: bool) -> Extension {
        Extension {
            until,
            reason: reason.into(),
            by_owner,
        }
    }

    /// The unix second the extension runs until.
    pub fn until(&self) -> i64 {
        self.until
    }

    /// The logged reason.
    pub fn reason(&self) -> &str {
        &self.reason
    }

    /// Whether the owner approved the extension.
    pub fn by_owner(&self) -> bool {
        self.by_owner
    }

    /// Whether the reason is a usable code: 1..=64 characters of `[a-z0-9_]`.
    pub fn reason_is_valid(&self) -> bool {
        reason_code_is_valid(&self.reason)
    }
}

/// Whether a reason is a usable code: 1..=64 characters of `[a-z0-9_]`.
fn reason_code_is_valid(reason: &str) -> bool {
    let len = reason.chars().count();
    (1..=MAX_REASON_CHARS).contains(&len)
        && reason
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

impl fmt::Debug for Extension {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The `until` timestamp is a member's case-hold window: never printed.
        f.debug_struct("Extension")
            .field("by_owner", &self.by_owner)
            .field("reason_len", &self.reason.chars().count())
            .finish()
    }
}

/// Why an extension was or was not applied.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ExtensionStatus {
    /// The extension moved the expiry later.
    Applied,
    /// The extension did not come from the owner.
    IgnoredNotOwner,
    /// The extension carried no usable reason.
    IgnoredNoReason,
    /// The extension did not move the expiry later.
    NotLater,
    /// The extension ran further past the base expiry than the horizon allows.
    BeyondHorizon,
}

impl ExtensionStatus {
    /// Stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            ExtensionStatus::Applied => "applied",
            ExtensionStatus::IgnoredNotOwner => "ignored_not_owner",
            ExtensionStatus::IgnoredNoReason => "ignored_no_reason",
            ExtensionStatus::NotLater => "not_later",
            ExtensionStatus::BeyondHorizon => "beyond_horizon",
        }
    }
}

impl fmt::Debug for ExtensionStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// The unix second at which a member's signals expire.
///
/// A present member has no expiry. A member who left expires after the leave
/// days, a banned member after the ban days and a lifted ban after the leave
/// days from the lift. An extension applies only when the owner approved it,
/// its reason is a usable code, it moves the expiry later and it stays within
/// the extension horizon.
pub fn expiry(
    settings: &RetentionSettings,
    state: &MemberState,
    extension: Option<&Extension>,
) -> Option<i64> {
    let base = base_expiry(settings, state)?;
    let Some(extension) = extension else {
        return Some(base);
    };
    if extension_status(settings, state, extension) == ExtensionStatus::Applied {
        Some(extension.until())
    } else {
        Some(base)
    }
}

/// The expiry of a member without any extension.
fn base_expiry(settings: &RetentionSettings, state: &MemberState) -> Option<i64> {
    let (at, days) = match state {
        MemberState::Present => return None,
        MemberState::Left { at } => (*at, settings.leave_days()),
        MemberState::Banned { at } => (*at, settings.ban_days()),
        MemberState::BanLifted { at } => (*at, settings.leave_days()),
    };
    Some(at.saturating_add(i64::from(days).saturating_mul(SECONDS_PER_DAY)))
}

/// Whether an extension moves the expiry of a member later.
///
/// An extension may run at most [`MAX_EXTENSION_DAYS`] past the base expiry:
/// a later `until` is [`ExtensionStatus::BeyondHorizon`] and the base expiry
/// stays in force.
pub fn extension_status(
    settings: &RetentionSettings,
    state: &MemberState,
    extension: &Extension,
) -> ExtensionStatus {
    if !extension.by_owner() {
        return ExtensionStatus::IgnoredNotOwner;
    }
    if !extension.reason_is_valid() {
        return ExtensionStatus::IgnoredNoReason;
    }
    match base_expiry(settings, state) {
        Some(base) if extension.until() > base => {
            let horizon =
                base.saturating_add(i64::from(MAX_EXTENSION_DAYS).saturating_mul(SECONDS_PER_DAY));
            if extension.until() > horizon {
                ExtensionStatus::BeyondHorizon
            } else {
                ExtensionStatus::Applied
            }
        }
        _ => ExtensionStatus::NotLater,
    }
}

/// Stable reason a membership timestamp was refused. Never carries the value.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StateError {
    /// The timestamp lies further after `now` than [`MAX_FUTURE_SKEW_SECS`].
    FutureTimestamp,
}

impl StateError {
    /// Stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            StateError::FutureTimestamp => "future_timestamp",
        }
    }
}

impl fmt::Debug for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "alt-signal member state refused: {}", self.code())
    }
}

impl std::error::Error for StateError {}

/// Checks a membership timestamp at the state-recording boundary.
///
/// A timestamp more than [`MAX_FUTURE_SKEW_SECS`] after `now` is refused:
/// the expiry of a far-future leave or ban saturates at `i64::MAX` and the
/// signals would never be due. A past timestamp is fine (it is due sooner).
/// The comparison is in i128, so no `now` can overflow it. A present member
/// has no timestamp.
pub fn check_state_time(state: &MemberState, now: i64) -> Result<(), StateError> {
    let at = match state {
        MemberState::Present => return Ok(()),
        MemberState::Left { at } | MemberState::Banned { at } | MemberState::BanLifted { at } => {
            *at
        }
    };
    if i128::from(at) > i128::from(now) + i128::from(MAX_FUTURE_SKEW_SECS) {
        Err(StateError::FutureTimestamp)
    } else {
        Ok(())
    }
}

/// Whether signals are due for deletion.
///
/// Strict: the signals are due only after the expiry second has passed.
pub fn is_due(expiry: Option<i64>, now: i64) -> bool {
    match expiry {
        Some(at) => now > at,
        None => false,
    }
}

// ---------------------------------------------------------------------------
// 5. Investigator audit record
// ---------------------------------------------------------------------------

/// What an investigator did.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AuditAction {
    /// An investigator opened the signal detail view.
    ViewDetail,
    /// An investigator searched for linked accounts.
    Search,
    /// A retention was extended.
    ExtendRetention,
    /// The investigator list was managed.
    ManageInvestigators,
}

impl AuditAction {
    /// Every action, in a fixed order.
    pub const ALL: [AuditAction; 4] = [
        AuditAction::ViewDetail,
        AuditAction::Search,
        AuditAction::ExtendRetention,
        AuditAction::ManageInvestigators,
    ];

    /// Stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            AuditAction::ViewDetail => "view_detail",
            AuditAction::Search => "search",
            AuditAction::ExtendRetention => "extend_retention",
            AuditAction::ManageInvestigators => "manage_investigators",
        }
    }

    /// Whether the action is bound to an open moderation case.
    pub fn requires_case(self) -> bool {
        matches!(self, AuditAction::ViewDetail | AuditAction::Search)
    }
}

impl fmt::Debug for AuditAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// Stable reason an audit record was refused.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AuditError {
    /// The acting account id was zero.
    InvalidWho,
    /// The action needs a non-zero case id.
    CaseRequired,
    /// The volume threshold was zero.
    InvalidThreshold,
    /// The volume window was zero or negative.
    InvalidWindow,
    /// The detail does not belong to the action.
    DetailMismatch,
    /// The member or account the detail names was zero.
    InvalidMember,
    /// The extension reason was not a usable code.
    InvalidReason,
}

impl AuditError {
    /// Stable machine code.
    pub fn code(self) -> &'static str {
        match self {
            AuditError::InvalidWho => "invalid_who",
            AuditError::CaseRequired => "case_required",
            AuditError::InvalidThreshold => "invalid_threshold",
            AuditError::InvalidWindow => "invalid_window",
            AuditError::DetailMismatch => "detail_mismatch",
            AuditError::InvalidMember => "invalid_member",
            AuditError::InvalidReason => "invalid_reason",
        }
    }
}

impl fmt::Debug for AuditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl fmt::Display for AuditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "alt-signal audit refused: {}", self.code())
    }
}

impl std::error::Error for AuditError {}

/// What an audit record says about the data it touched.
///
/// Ids, a count, a timestamp and a reason code only: never a signal value.
#[derive(Clone, PartialEq, Eq)]
pub enum AuditDetail {
    /// The member whose signal detail was opened.
    Member(u64),
    /// The member whose linked accounts were searched and how many results came back.
    Search {
        /// The member searched for.
        member: u64,
        /// The number of results shown.
        results: u32,
    },
    /// The member whose retention was extended, until when and why.
    Retention {
        /// The member whose retention was extended.
        member: u64,
        /// The unix second the extension runs until.
        until: i64,
        /// The extension reason code.
        reason: String,
    },
    /// The account that was added to or removed from the investigator list.
    Investigator(u64),
}

impl AuditDetail {
    /// The action this detail belongs to.
    pub fn action(&self) -> AuditAction {
        match self {
            AuditDetail::Member(_) => AuditAction::ViewDetail,
            AuditDetail::Search { .. } => AuditAction::Search,
            AuditDetail::Retention { .. } => AuditAction::ExtendRetention,
            AuditDetail::Investigator(_) => AuditAction::ManageInvestigators,
        }
    }

    /// The member or account the detail names.
    pub fn target(&self) -> u64 {
        match self {
            AuditDetail::Member(id) | AuditDetail::Investigator(id) => *id,
            AuditDetail::Search { member, .. } | AuditDetail::Retention { member, .. } => *member,
        }
    }
}

impl fmt::Debug for AuditDetail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuditDetail")
            .field("action", &self.action().code())
            .finish()
    }
}

/// One line of the investigator audit log.
///
/// The record holds no signal value at all: only who acted, when, what they
/// did, which case it belongs to and which member or account it touched.
#[derive(Clone, PartialEq, Eq)]
pub struct AuditRecord {
    who: u64,
    at: i64,
    action: AuditAction,
    case_id: u64,
    detail: AuditDetail,
}

impl AuditRecord {
    /// Builds a record.
    ///
    /// The acting account id must not be zero, and a view or a search must
    /// carry a non-zero case id. The detail must belong to the action, name a
    /// non-zero member or account and, for a retention extension, carry a
    /// usable reason code (checked in this order after the two rules above).
    pub fn new(
        who: u64,
        at: i64,
        action: AuditAction,
        case_id: u64,
        detail: AuditDetail,
    ) -> Result<AuditRecord, AuditError> {
        if who == 0 {
            return Err(AuditError::InvalidWho);
        }
        if action.requires_case() && case_id == 0 {
            return Err(AuditError::CaseRequired);
        }
        if detail.action() != action {
            return Err(AuditError::DetailMismatch);
        }
        if detail.target() == 0 {
            return Err(AuditError::InvalidMember);
        }
        if let AuditDetail::Retention { reason, .. } = &detail {
            if !reason_code_is_valid(reason) {
                return Err(AuditError::InvalidReason);
            }
        }
        Ok(AuditRecord {
            who,
            at,
            action,
            case_id,
            detail,
        })
    }

    /// The account that acted.
    pub fn who(&self) -> u64 {
        self.who
    }

    /// The unix second of the action.
    pub fn at(&self) -> i64 {
        self.at
    }

    /// What was done.
    pub fn action(&self) -> AuditAction {
        self.action
    }

    /// The moderation case the action belongs to, or zero.
    pub fn case_id(&self) -> u64 {
        self.case_id
    }

    /// The member or account the action touched, and what was done to it.
    pub fn detail(&self) -> &AuditDetail {
        &self.detail
    }
}

impl fmt::Debug for AuditRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuditRecord")
            .field("action", &self.action.code())
            .field("has_case", &(self.case_id != 0))
            .finish()
    }
}

/// The append-only investigator audit log.
///
/// Only [`AuditLog::append`] writes; the rest reads.
#[derive(Clone, Default)]
pub struct AuditLog {
    records: Vec<AuditRecord>,
}

impl AuditLog {
    /// An empty log.
    pub fn new() -> AuditLog {
        AuditLog {
            records: Vec::new(),
        }
    }

    /// Appends one record. Nothing else can change the log.
    pub fn append(&mut self, record: AuditRecord) {
        self.records.push(record);
    }

    /// The records, oldest first.
    pub fn iter(&self) -> std::slice::Iter<'_, AuditRecord> {
        self.records.iter()
    }

    /// The number of records.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether the log holds no record.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

impl fmt::Debug for AuditLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuditLog")
            .field("records", &self.records.len())
            .finish()
    }
}

/// Whether an investigator is generating an unusual number of records.
///
/// True when the investigator holds at least `threshold` records in the window
/// `now - window_secs < at <= now`. A record exactly at the window edge does
/// not count.
///
/// Fails loud: a zero threshold or a window of zero or less raises the alert
/// (`true`) instead of silencing it, so a misconfiguration is seen at once.
/// [`volume_alert_checked`] reports the reason.
pub fn volume_alert(log: &AuditLog, who: u64, now: i64, window_secs: i64, threshold: u32) -> bool {
    volume_alert_checked(log, who, now, window_secs, threshold).unwrap_or(true)
}

/// The checked form of [`volume_alert`].
///
/// A zero threshold and a window of zero or less are refused as errors.
pub fn volume_alert_checked(
    log: &AuditLog,
    who: u64,
    now: i64,
    window_secs: i64,
    threshold: u32,
) -> Result<bool, AuditError> {
    if threshold == 0 {
        return Err(AuditError::InvalidThreshold);
    }
    if window_secs <= 0 {
        return Err(AuditError::InvalidWindow);
    }
    // The window edge is computed in i128, never in saturating i64: the
    // condition is `now - window_secs < at <= now` and the edge may sit
    // below i64::MIN. `window_secs` is positive here, so the subtraction
    // cannot overflow i128.
    let edge = i128::from(now) - i128::from(window_secs);
    let mut count = 0u32;
    for record in log.iter() {
        if record.who() == who && i128::from(record.at()) > edge && record.at() <= now {
            count = count.saturating_add(1);
        }
    }
    Ok(count >= threshold)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const KEY_A: &[u8; 32] = b"dmh-alt-test-key-0123456789abcde";
    const KEY_B: &[u8; 32] = b"dmh-alt-test-key-0123456789abcdf";

    const UA_CHROME_WINDOWS: &str =
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
    const UA_EDGE: &str =
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36 Edg/120.0.0.0";
    const UA_OPERA: &str =
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/119.0.0.0 Safari/537.36 OPR/105.0.0.0";
    const UA_FIREFOX: &str =
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:121.0) Gecko/20100101 Firefox/121.0";
    const UA_SAFARI_MAC: &str =
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15";
    const UA_IOS: &str =
        "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1";
    const UA_ANDROID: &str =
        "Mozilla/5.0 (Linux; Android 13; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Mobile Safari/537.36";
    const UA_LINUX: &str =
        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
    const UA_BOT: &str = "curl/8.4.0";

    fn key_a() -> SignalKey {
        SignalKey::from_bytes(KEY_A).expect("key a")
    }

    fn key_b() -> SignalKey {
        SignalKey::from_bytes(KEY_B).expect("key b")
    }

    fn key_a_v7() -> SignalKey {
        SignalKey::from_bytes_versioned(KEY_A, 7).expect("key a v7")
    }

    fn hex16(bytes: &[u8; 16]) -> String {
        bytes.iter().map(|b| format!("{:02x}", b)).collect()
    }

    fn hex32(bytes: &[u8; 32]) -> String {
        bytes.iter().map(|b| format!("{:02x}", b)).collect()
    }

    fn settings(pairs: &[(&str, &str)]) -> RetentionSettings {
        RetentionSettings::parse(|key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        })
        .expect("settings")
    }

    fn defaults() -> RetentionSettings {
        settings(&[])
    }

    fn raw<'a>(
        ip: Option<&str>,
        asn: Option<u32>,
        ua: Option<&'a str>,
        device: Option<&'a str>,
    ) -> RawSignals<'a> {
        RawSignals {
            ip: ip.map(|s| s.parse::<IpAddr>().expect("ip")),
            asn,
            user_agent: ua,
            device,
        }
    }

    // ---- key ----

    #[test]
    fn the_limits_are_the_card_literals() {
        assert_eq!(MIN_KEY_BYTES, 32);
        assert_eq!(MAX_KEY_BYTES, 128);
        assert_eq!(DEFAULT_KEY_VERSION, 1);
        assert_eq!(DEFAULT_LEAVE_DAYS, 90);
        assert_eq!(MIN_LEAVE_DAYS, 7);
        assert_eq!(MAX_LEAVE_DAYS, 365);
        assert_eq!(DEFAULT_BAN_DAYS, 365);
        assert_eq!(MIN_BAN_DAYS, 30);
        assert_eq!(MAX_BAN_DAYS, 1095);
        assert_eq!(SECONDS_PER_DAY, 86_400);
        assert_eq!(MAX_UA_BYTES, 512);
        assert_eq!(MAX_DEVICE_BYTES, 512);
        assert_eq!(MAX_REASON_CHARS, 64);
    }

    #[test]
    fn key_accepts_the_shortest_allowed_length() {
        let bytes = [7u8; 32];
        assert!(SignalKey::from_bytes(&bytes).is_ok());
    }

    #[test]
    fn key_accepts_the_longest_allowed_length() {
        let bytes = [7u8; 128];
        assert!(SignalKey::from_bytes(&bytes).is_ok());
    }

    #[test]
    fn key_refuses_one_byte_below_the_shortest_length() {
        let bytes = [7u8; 31];
        assert_eq!(
            SignalKey::from_bytes(&bytes).unwrap_err(),
            KeyError::TooShort
        );
    }

    #[test]
    fn key_refuses_one_byte_above_the_longest_length() {
        let bytes = [7u8; 129];
        assert_eq!(
            SignalKey::from_bytes(&bytes).unwrap_err(),
            KeyError::TooLong
        );
    }

    #[test]
    fn key_error_codes_are_stable() {
        assert_eq!(KeyError::TooShort.code(), "too_short");
        assert_eq!(KeyError::TooLong.code(), "too_long");
    }

    #[test]
    fn key_error_never_echoes_the_key_bytes() {
        let secret = "S3CR3T-KEY-MATERIAL";
        let err = SignalKey::from_bytes(secret.as_bytes()).unwrap_err();
        let shown = format!("{} {:?}", err, err);
        assert!(!shown.contains("S3CR3T"), "{}", shown);
        assert!(shown.contains("too_short"), "{}", shown);
    }

    #[test]
    fn key_debug_is_redacted_and_hides_the_bytes() {
        let key = key_a();
        assert_eq!(format!("{:?}", key), "SignalKey(redacted)");
        assert!(!format!("{:?}", key).contains("dmh-alt-test-key"));
    }

    #[test]
    fn key_version_is_part_of_the_key() {
        assert_eq!(key_a().key_version(), DEFAULT_KEY_VERSION);
        assert_eq!(key_a_v7().key_version(), 7);
    }

    #[test]
    fn mac_matches_rfc4231_test_case_1() {
        let key = [0x0bu8; 20];
        let tag = mac(&key, b"Hi There");
        assert_eq!(
            hex32(&tag),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    #[test]
    fn mac_matches_rfc4231_test_case_2() {
        let tag = mac(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            hex32(&tag),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    // ---- hashing ----

    #[test]
    fn alt_labels_are_distinct_and_prefix_free() {
        let labels = [LABEL_KEY, LABEL_NETWORK, LABEL_ASN_UA, LABEL_DEVICE];
        for (i, label) in labels.iter().enumerate() {
            for other in &labels[i + 1..] {
                assert_ne!(label, other);
                assert!(!label.starts_with(other) && !other.starts_with(label));
            }
        }
    }

    #[test]
    fn network_hash_uses_the_network_label_not_the_device_label() {
        let key = key_a();
        let network = hash_signals(&key, &raw(Some("8.8.8.8"), None, None, None))
            .network
            .expect("network");
        let subkey = derived_key(&key);
        assert_eq!(network, hash16(&subkey, "dmh-alt/network/v1", "8.8.8.0"));
        assert_ne!(network, hash16(&subkey, "dmh-alt/device/v1", "8.8.8.0"));
    }

    #[test]
    fn network_hash_matches_the_independent_vector() {
        let hashed = hash_signals(&key_a(), &raw(Some("93.184.216.34"), None, None, None));
        assert_eq!(
            hex16(hashed.network.as_ref().expect("network")),
            "8d465395c008e62c1d78808d008d3b92"
        );
    }

    #[test]
    fn network_hash_of_another_address_matches_the_independent_vector() {
        let hashed = hash_signals(&key_a(), &raw(Some("8.8.8.8"), None, None, None));
        assert_eq!(
            hex16(hashed.network.as_ref().expect("network")),
            "fc3e2525f774c9d607fc46af26d527bd"
        );
    }

    #[test]
    fn network_hash_of_an_ipv6_address_matches_the_independent_vector() {
        let hashed = hash_signals(
            &key_a(),
            &raw(Some("2a00:1450:4001:81b::200e"), None, None, None),
        );
        assert_eq!(
            hex16(hashed.network.as_ref().expect("network")),
            "35961e357f3f011ec69298737ebe73ae"
        );
    }

    #[test]
    fn asn_ua_hash_matches_the_independent_vector() {
        let hashed = hash_signals(
            &key_a(),
            &raw(None, Some(64512), Some(UA_CHROME_WINDOWS), None),
        );
        assert_eq!(
            hex16(hashed.asn_ua.as_ref().expect("asn ua")),
            "96d5e784f8f698bd975f799e138ca3d8"
        );
    }

    #[test]
    fn device_hash_matches_the_independent_vector() {
        let hashed = hash_signals(&key_a(), &raw(None, None, None, Some("d1gital-signal-001")));
        assert_eq!(
            hex16(hashed.device.as_ref().expect("device")),
            "d0dca0db0755641dc689ff25d5dfcc85"
        );
    }

    #[test]
    fn another_key_version_changes_every_hash() {
        let signals = raw(
            Some("93.184.216.34"),
            Some(64512),
            Some(UA_CHROME_WINDOWS),
            Some("d1gital-signal-001"),
        );
        let v1 = hash_signals(&key_a(), &signals);
        let v7 = hash_signals(&key_a_v7(), &signals);
        assert_ne!(v1.network, v7.network);
        assert_ne!(v1.asn_ua, v7.asn_ua);
        assert_ne!(v1.device, v7.device);
        assert_eq!(v7.key_version, 7);
        assert_eq!(
            hex16(v7.network.as_ref().expect("network")),
            "91193ea02b886dbd9336a3dc226e4602"
        );
        assert_eq!(
            hex16(v7.asn_ua.as_ref().expect("asn ua")),
            "888288b29624e92493982e0b42cdcf31"
        );
        assert_eq!(
            hex16(v7.device.as_ref().expect("device")),
            "18eca80f01ba389b5c0e729e35cfa4a7"
        );
    }

    #[test]
    fn another_key_changes_every_hash() {
        let signals = raw(
            Some("93.184.216.34"),
            Some(64512),
            Some(UA_CHROME_WINDOWS),
            Some("d1gital-signal-001"),
        );
        let a = hash_signals(&key_a(), &signals);
        let b = hash_signals(&key_b(), &signals);
        assert_ne!(a.network, b.network);
        assert_ne!(a.asn_ua, b.asn_ua);
        assert_ne!(a.device, b.device);
        assert_eq!(
            hex16(b.network.as_ref().expect("network")),
            "8802c452fe85186454089223e890f117"
        );
        assert_eq!(
            hex16(b.asn_ua.as_ref().expect("asn ua")),
            "6a2b8160150c088569d17c42123b358a"
        );
        assert_eq!(
            hex16(b.device.as_ref().expect("device")),
            "e09b4b6b2265ac87728849d91a397257"
        );
    }

    #[test]
    fn the_same_raw_string_under_two_kinds_hashes_differently() {
        let as_network = hash_signals(&key_a(), &raw(Some("1.2.3.0"), None, None, None));
        let as_device = hash_signals(&key_a(), &raw(None, None, None, Some("1.2.3.0")));
        assert_ne!(as_network.network, as_device.device);
        assert_eq!(
            hex16(as_network.network.as_ref().expect("network")),
            "7c867993103602fbf7e843d98edbd6ac"
        );
        assert_eq!(
            hex16(as_device.device.as_ref().expect("device")),
            "d028fff0d576a1e17afd64d929f03861"
        );
    }

    #[test]
    fn two_addresses_in_one_slash_24_hash_the_same() {
        let low = hash_signals(&key_a(), &raw(Some("1.2.3.4"), None, None, None));
        let high = hash_signals(&key_a(), &raw(Some("1.2.3.255"), None, None, None));
        assert_eq!(low.network, high.network);
    }

    #[test]
    fn two_addresses_in_different_slash_24_hash_differently() {
        let first = hash_signals(&key_a(), &raw(Some("1.2.3.4"), None, None, None));
        let second = hash_signals(&key_a(), &raw(Some("1.2.4.0"), None, None, None));
        assert_ne!(first.network, second.network);
    }

    #[test]
    fn an_ipv6_address_differing_in_bit_57_stays_in_the_same_slash_56() {
        // The /56 keeps bits 1..56, so bit 57 (the top bit of the eighth
        // byte) is the first bit OUTSIDE the network: it must not change it.
        let base = "2a00:1450:4001:0800::";
        let host_bit = "2a00:1450:4001:0880::";
        let first = hash_signals(&key_a(), &raw(Some(base), None, None, None));
        let second = hash_signals(&key_a(), &raw(Some(host_bit), None, None, None));
        assert_eq!(first.network, second.network);
    }

    #[test]
    fn an_ipv6_address_differing_in_bit_56_leaves_the_slash_56() {
        // Bit 56 (the low bit of the seventh byte) is the LAST bit INSIDE the
        // network: it must break it.
        let base = "2a00:1450:4001:0800::";
        let prefix_bit = "2a00:1450:4001:0900::";
        let first = hash_signals(&key_a(), &raw(Some(base), None, None, None));
        let second = hash_signals(&key_a(), &raw(Some(prefix_bit), None, None, None));
        assert_ne!(first.network, second.network);
    }

    #[test]
    fn an_ipv6_address_differing_far_inside_the_slash_56_stays_in_it() {
        let base = "2a00:1450:4001:0800::";
        let deep = "2a00:1450:4001:0800:8000::";
        let first = hash_signals(&key_a(), &raw(Some(base), None, None, None));
        let second = hash_signals(&key_a(), &raw(Some(deep), None, None, None));
        assert_eq!(first.network, second.network);
    }

    #[test]
    fn an_ipv4_mapped_address_is_treated_as_ipv4() {
        let plain = hash_signals(&key_a(), &raw(Some("93.184.216.34"), None, None, None));
        let mapped = hash_signals(
            &key_a(),
            &raw(Some("::ffff:93.184.216.34"), None, None, None),
        );
        assert_eq!(plain.network, mapped.network);
    }

    #[test]
    fn every_non_informative_range_carries_no_network_hash() {
        let cases: [(&str, &str); 17] = [
            ("0.0.0.0", "0.0.0.0"),
            ("10.0.0.0", "10.255.255.255"),
            ("100.64.0.0", "100.127.255.255"),
            ("127.0.0.0", "127.255.255.255"),
            ("169.254.0.0", "169.254.255.255"),
            ("172.16.0.0", "172.31.255.255"),
            ("192.0.2.0", "192.0.2.255"),
            ("192.168.0.0", "192.168.255.255"),
            ("198.51.100.0", "198.51.100.255"),
            ("203.0.113.0", "203.0.113.255"),
            ("224.0.0.0", "239.255.255.255"),
            ("::", "::"),
            ("::1", "::1"),
            ("fc00::", "fdff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"),
            ("fe80::", "febf:ffff:ffff:ffff:ffff:ffff:ffff:ffff"),
            ("ff00::", "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"),
            ("2001:db8::", "2001:db8:ffff:ffff:ffff:ffff:ffff:ffff"),
        ];
        for (first, last) in cases {
            for address in [first, last] {
                let hashed = hash_signals(&key_a(), &raw(Some(address), None, None, None));
                assert!(
                    hashed.network.is_none(),
                    "{} must carry no network hash",
                    address
                );
                assert!(
                    hashed.notes.contains(&Note::IpNotInformative),
                    "{}",
                    address
                );
            }
        }
    }

    /// The exclusion table with the address just outside each end.
    ///
    /// `(first inside, last inside, before, after)`: the two addresses that
    /// must NOT be excluded are the ones just outside the range. `None`
    /// means there is no such address: the range starts at the bottom of
    /// the space, or the neighbour falls inside another excluded range.
    const EXCLUSION_EDGES: [(&str, &str, Option<&str>, Option<&str>); 21] = [
        // IPv4
        // F10: the whole 0.0.0.0/8 "this network" block is excluded now.
        ("0.0.0.0", "0.255.255.255", None, Some("1.0.0.0")),
        (
            "10.0.0.0",
            "10.255.255.255",
            Some("9.255.255.255"),
            Some("11.0.0.0"),
        ),
        (
            "100.64.0.0",
            "100.127.255.255",
            Some("100.63.255.255"),
            Some("100.128.0.0"),
        ),
        (
            "127.0.0.0",
            "127.255.255.255",
            Some("126.255.255.255"),
            Some("128.0.0.0"),
        ),
        (
            "169.254.0.0",
            "169.254.255.255",
            Some("169.253.255.255"),
            Some("169.255.0.0"),
        ),
        (
            "172.16.0.0",
            "172.31.255.255",
            Some("172.15.255.255"),
            Some("172.32.0.0"),
        ),
        (
            "192.0.2.0",
            "192.0.2.255",
            Some("192.0.1.255"),
            Some("192.0.3.0"),
        ),
        (
            "192.168.0.0",
            "192.168.255.255",
            Some("192.167.255.255"),
            Some("192.169.0.0"),
        ),
        (
            "198.51.100.0",
            "198.51.100.255",
            Some("198.51.99.255"),
            Some("198.51.101.0"),
        ),
        (
            "203.0.113.0",
            "203.0.113.255",
            Some("203.0.112.255"),
            Some("203.0.114.0"),
        ),
        // F10: 240.0.0.0 sits in the reserved block that now follows multicast.
        (
            "224.0.0.0",
            "239.255.255.255",
            Some("223.255.255.255"),
            None,
        ),
        ("240.0.0.0", "255.255.255.255", None, None),
        (
            "198.18.0.0",
            "198.19.255.255",
            Some("198.17.255.255"),
            Some("198.20.0.0"),
        ),
        // IPv6
        ("::", "::", None, None),
        // F10: ::2 is an IPv4-compatible address inside the excluded ::/96.
        ("::1", "::1", None, None),
        ("::", "::ffff:ffff", None, Some("::1:0:0")),
        (
            "2001::",
            "2001:0:ffff:ffff:ffff:ffff:ffff:ffff",
            Some("2000:ffff:ffff:ffff:ffff:ffff:ffff:ffff"),
            Some("2001:1::"),
        ),
        (
            "fe80::",
            "febf:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            Some("fe7f:ffff:ffff:ffff:ffff:ffff:ffff:ffff"),
            Some("fec0::"),
        ),
        (
            "fc00::",
            "fdff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            Some("fbff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"),
            Some("fe00::"),
        ),
        (
            "ff00::",
            "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            Some("feff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"),
            None,
        ),
        (
            "2001:db8::",
            "2001:db8:ffff:ffff:ffff:ffff:ffff:ffff",
            Some("2001:db7:ffff:ffff:ffff:ffff:ffff:ffff"),
            Some("2001:db9::"),
        ),
    ];

    #[test]
    fn the_address_just_outside_every_excluded_range_is_hashed() {
        for (first, last, before, after) in EXCLUSION_EDGES {
            for inside in [first, last] {
                let hashed = hash_signals(&key_a(), &raw(Some(inside), None, None, None));
                assert!(
                    hashed.network.is_none(),
                    "{} must carry no network hash",
                    inside
                );
                assert!(hashed.notes.contains(&Note::IpNotInformative), "{}", inside);
            }
            for outside in [before, after].into_iter().flatten() {
                let hashed = hash_signals(&key_a(), &raw(Some(outside), None, None, None));
                assert!(
                    hashed.network.is_some(),
                    "{} must carry a network hash",
                    outside
                );
                assert!(
                    !hashed.notes.contains(&Note::IpNotInformative),
                    "{}",
                    outside
                );
            }
        }
    }

    #[test]
    fn the_named_addresses_just_outside_a_range_are_hashed() {
        // The literal expectations of the security review, one address per
        // range edge: the address just outside the range is hashed, the
        // addresses just inside are not.
        for outside in [
            "100.63.255.255",
            "100.128.0.0",
            "fec0::",
            "fbff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            "fe00::",
            "2001:db9::",
        ] {
            let hashed = hash_signals(&key_a(), &raw(Some(outside), None, None, None));
            assert!(
                hashed.network.is_some(),
                "{} must carry a network hash",
                outside
            );
        }
        for inside in [
            "100.64.0.0",
            "100.127.255.255",
            "fe80::",
            "febf:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            "fc00::",
            "fdff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            "2001:db8::",
            "2001:db8:ffff:ffff:ffff:ffff:ffff:ffff",
        ] {
            let hashed = hash_signals(&key_a(), &raw(Some(inside), None, None, None));
            assert!(
                hashed.network.is_none(),
                "{} must carry no network hash",
                inside
            );
        }
    }

    #[test]
    fn an_informative_address_carries_a_network_hash() {
        let hashed = hash_signals(&key_a(), &raw(Some("93.184.216.34"), None, None, None));
        assert!(hashed.network.is_some());
        assert!(!hashed.notes.contains(&Note::IpNotInformative));
    }

    #[test]
    fn a_missing_asn_leaves_no_asn_ua_hash() {
        let hashed = hash_signals(&key_a(), &raw(None, None, Some(UA_CHROME_WINDOWS), None));
        assert!(hashed.asn_ua.is_none());
        assert!(hashed.notes.contains(&Note::AsnMissing));
    }

    #[test]
    fn an_unusable_user_agent_leaves_no_asn_ua_hash() {
        let empty = hash_signals(&key_a(), &raw(None, Some(64512), Some(""), None));
        assert!(empty.asn_ua.is_none());
        assert!(empty.notes.contains(&Note::UaUnusable));
    }

    #[test]
    fn a_user_agent_of_512_bytes_is_usable_and_513_is_not() {
        let exactly = "a".repeat(512);
        let too_long = "a".repeat(513);
        assert!(ua_family(&exactly).is_some());
        assert!(ua_family(&too_long).is_none());
        let hashed = hash_signals(&key_a(), &raw(None, Some(64512), Some(&too_long), None));
        assert!(hashed.asn_ua.is_none());
        assert!(hashed.notes.contains(&Note::UaUnusable));
    }

    #[test]
    fn the_user_agent_family_table_is_stable() {
        let cases: [(&str, UaBrowser, UaOs); 9] = [
            (UA_EDGE, UaBrowser::Edge, UaOs::Windows),
            (UA_OPERA, UaBrowser::Opera, UaOs::Windows),
            (UA_FIREFOX, UaBrowser::Firefox, UaOs::Windows),
            (UA_CHROME_WINDOWS, UaBrowser::Chrome, UaOs::Windows),
            (UA_SAFARI_MAC, UaBrowser::Safari, UaOs::Mac),
            (UA_IOS, UaBrowser::Safari, UaOs::Ios),
            (UA_ANDROID, UaBrowser::Chrome, UaOs::Android),
            (UA_LINUX, UaBrowser::Chrome, UaOs::Linux),
            (UA_BOT, UaBrowser::Other, UaOs::Other),
        ];
        for (agent, browser, os) in cases {
            let family = ua_family(agent).expect("family");
            assert_eq!(family.browser, browser, "{}", agent);
            assert_eq!(family.os, os, "{}", agent);
        }
    }

    #[test]
    fn edge_and_opera_win_over_chrome() {
        let edge = ua_family(UA_EDGE).expect("edge");
        let opera = ua_family(UA_OPERA).expect("opera");
        assert_eq!(edge.browser, UaBrowser::Edge);
        assert_eq!(opera.browser, UaBrowser::Opera);
        assert!(UA_EDGE.contains("Chrome"));
        assert!(UA_OPERA.contains("Chrome"));
    }

    #[test]
    fn an_empty_user_agent_is_unusable() {
        assert!(ua_family("").is_none());
    }

    #[test]
    fn a_device_signal_of_512_bytes_is_accepted() {
        let signal = "d".repeat(512);
        let hashed = hash_signals(&key_a(), &raw(None, None, None, Some(&signal)));
        assert!(hashed.device.is_some());
    }

    #[test]
    fn a_device_signal_of_513_bytes_is_refused() {
        let signal = "d".repeat(513);
        let hashed = hash_signals(&key_a(), &raw(None, None, None, Some(&signal)));
        assert!(hashed.device.is_none());
        assert!(hashed.notes.contains(&Note::DeviceUnusable));
    }

    #[test]
    fn an_empty_device_signal_is_refused() {
        let hashed = hash_signals(&key_a(), &raw(None, None, None, Some("   ")));
        assert!(hashed.device.is_none());
        assert!(hashed.notes.contains(&Note::DeviceEmpty));
    }

    #[test]
    fn a_missing_device_signal_is_refused() {
        let hashed = hash_signals(&key_a(), &raw(None, None, None, None));
        assert!(hashed.device.is_none());
        assert!(hashed.notes.contains(&Note::DeviceEmpty));
    }

    #[test]
    fn a_device_signal_with_a_non_printable_byte_is_refused() {
        let hashed = hash_signals(&key_a(), &raw(None, None, None, Some("dev\0ice")));
        assert!(hashed.device.is_none());
        assert!(hashed.notes.contains(&Note::DeviceUnusable));
    }

    #[test]
    fn a_device_signal_is_trimmed_but_not_case_folded() {
        let padded = hash_signals(&key_a(), &raw(None, None, None, Some("  Device-1  ")));
        let plain = hash_signals(&key_a(), &raw(None, None, None, Some("Device-1")));
        let upper = hash_signals(&key_a(), &raw(None, None, None, Some("DEVICE-1")));
        assert_eq!(padded.device, plain.device);
        assert_ne!(plain.device, upper.device);
    }

    #[test]
    fn hashed_debug_prints_presence_and_notes_only() {
        let hashed = hash_signals(
            &key_a(),
            &raw(
                Some("10.0.0.1"),
                Some(64512),
                Some(UA_CHROME_WINDOWS),
                Some("dev"),
            ),
        );
        let shown = format!("{:?}", hashed);
        assert!(shown.contains("network: false"), "{}", shown);
        assert!(shown.contains("asn_ua: true"), "{}", shown);
        assert!(shown.contains("device: true"), "{}", shown);
        assert!(shown.contains("ip_not_informative"), "{}", shown);
        assert!(!shown.contains("93.184"), "{}", shown);
    }

    #[test]
    fn raw_signals_debug_prints_presence_only() {
        let shown = format!(
            "{:?}",
            raw(
                Some("93.184.216.34"),
                Some(64512),
                Some(UA_CHROME_WINDOWS),
                Some("dev")
            )
        );
        assert!(shown.contains("ip: true"), "{}", shown);
        assert!(shown.contains("asn: true"), "{}", shown);
        assert!(!shown.contains("93.184"), "{}", shown);
        assert!(!shown.contains("Chrome"), "{}", shown);
        assert!(!shown.contains("64512"), "{}", shown);
    }

    // ---- retention settings ----

    #[test]
    fn settings_default_to_off_with_the_owner_numbers() {
        let settings = defaults();
        assert_eq!(settings.mode(), Mode::Off);
        assert_eq!(settings.leave_days(), 90);
        assert_eq!(settings.ban_days(), 365);
    }

    #[test]
    fn settings_read_the_three_modes() {
        for (raw, expected) in [
            ("off", Mode::Off),
            ("shadow", Mode::Shadow),
            ("live", Mode::Live),
            ("LIVE", Mode::Live),
            ("shadow ", Mode::Shadow),
        ] {
            assert_eq!(settings(&[(KEY_MODE, raw)]).mode(), expected, "{}", raw);
        }
    }

    #[test]
    fn an_unknown_mode_reads_as_off() {
        for raw in ["true", "1", "on", "enabled", "liv", "shadw", "of"] {
            assert_eq!(settings(&[(KEY_MODE, raw)]).mode(), Mode::Off, "{}", raw);
        }
    }

    #[test]
    fn settings_accept_the_day_bounds() {
        let low = settings(&[(KEY_LEAVE_DAYS, "7"), (KEY_BAN_DAYS, "30")]);
        assert_eq!(low.leave_days(), 7);
        assert_eq!(low.ban_days(), 30);
        let high = settings(&[(KEY_LEAVE_DAYS, "365"), (KEY_BAN_DAYS, "1095")]);
        assert_eq!(high.leave_days(), 365);
        assert_eq!(high.ban_days(), 1095);
    }

    #[test]
    fn settings_refuse_one_day_past_the_bounds() {
        for (key, raw) in [
            (KEY_LEAVE_DAYS, "6"),
            (KEY_LEAVE_DAYS, "366"),
            (KEY_BAN_DAYS, "29"),
            (KEY_BAN_DAYS, "1096"),
        ] {
            let err = RetentionSettings::parse(|k| {
                if k == key {
                    Some(raw.to_string())
                } else {
                    None
                }
            })
            .expect_err("refused");
            assert_eq!(err.key, key);
            assert_eq!(err.kind, SettingsErrorKind::OutOfRange);
        }
    }

    #[test]
    fn a_malformed_day_value_is_refused() {
        for raw in ["abc", "9.0", "-90", "+90", " ninety"] {
            let err = RetentionSettings::parse(|k| {
                if k == KEY_LEAVE_DAYS {
                    Some(raw.to_string())
                } else {
                    None
                }
            })
            .expect_err("refused");
            assert_eq!(err.key, KEY_LEAVE_DAYS);
            assert_eq!(err.kind, SettingsErrorKind::Malformed);
        }
    }

    #[test]
    fn a_refused_setting_names_the_key_and_not_the_value() {
        let err = RetentionSettings::parse(|k| {
            if k == KEY_BAN_DAYS {
                Some("SECRET-VALUE".to_string())
            } else {
                None
            }
        })
        .expect_err("refused");
        let shown = format!("{} {:?}", err, err);
        assert!(shown.contains(KEY_BAN_DAYS), "{}", shown);
        assert!(!shown.contains("SECRET-VALUE"), "{}", shown);
    }

    // ---- expiry ----

    #[test]
    fn a_present_member_has_no_expiry() {
        assert_eq!(expiry(&defaults(), &MemberState::Present, None), None);
    }

    #[test]
    fn a_leave_expires_after_the_leave_days() {
        let settings = defaults();
        let at = 1_700_000_000;
        assert_eq!(
            expiry(&settings, &MemberState::Left { at }, None),
            Some(at + 7_776_000)
        );
    }

    #[test]
    fn a_ban_expires_after_the_ban_days() {
        let settings = defaults();
        let at = 1_700_000_000;
        assert_eq!(
            expiry(&settings, &MemberState::Banned { at }, None),
            Some(at + 31_536_000)
        );
    }

    #[test]
    fn a_lifted_ban_expires_after_the_leave_days_from_the_lift() {
        let settings = defaults();
        let at = 1_700_000_000;
        assert_eq!(
            expiry(&settings, &MemberState::BanLifted { at }, None),
            Some(at + 7_776_000)
        );
    }

    #[test]
    fn the_leave_clock_is_89_90_and_91_days_around_the_expiry() {
        let settings = defaults();
        let at = 1_700_000_000;
        let expiry_at = at + 7_776_000;
        assert_eq!(
            expiry(&settings, &MemberState::Left { at }, None),
            Some(expiry_at)
        );
        assert!(!is_due(Some(expiry_at), expiry_at - 1));
        assert!(!is_due(Some(expiry_at), expiry_at));
        assert!(is_due(Some(expiry_at), expiry_at + 1));
        assert_eq!(
            expiry(&settings, &MemberState::Left { at: at - 86_400 }, None),
            Some(expiry_at - 86_400)
        );
        assert_eq!(
            expiry(&settings, &MemberState::Left { at: at + 86_400 }, None),
            Some(expiry_at + 86_400)
        );
    }

    #[test]
    fn the_ban_clock_is_364_365_and_366_days_around_the_expiry() {
        let settings = defaults();
        let at = 1_700_000_000;
        let expiry_at = at + 31_536_000;
        assert_eq!(
            expiry(&settings, &MemberState::Banned { at }, None),
            Some(expiry_at)
        );
        assert!(!is_due(Some(expiry_at), expiry_at));
        assert!(is_due(Some(expiry_at), expiry_at + 1));
        assert_eq!(
            expiry(&settings, &MemberState::Banned { at: at - 86_400 }, None),
            Some(expiry_at - 86_400)
        );
        assert_eq!(
            expiry(&settings, &MemberState::Banned { at: at + 86_400 }, None),
            Some(expiry_at + 86_400)
        );
    }

    #[test]
    fn a_member_without_an_expiry_is_never_due() {
        assert!(!is_due(None, 1_700_000_000));
    }

    // ---- extensions ----

    #[test]
    fn an_owner_extension_that_is_later_is_applied() {
        let settings = defaults();
        let state = MemberState::Left { at: 1_700_000_000 };
        let extension = Extension::new(1_800_000_000, "owner_review", true);
        assert_eq!(
            extension_status(&settings, &state, &extension),
            ExtensionStatus::Applied
        );
        assert_eq!(
            expiry(&settings, &state, Some(&extension)),
            Some(1_800_000_000)
        );
    }

    #[test]
    fn an_owner_extension_that_is_not_later_is_ignored() {
        let settings = defaults();
        let state = MemberState::Left { at: 1_700_000_000 };
        let extension = Extension::new(1_000, "owner_review", true);
        assert_eq!(
            extension_status(&settings, &state, &extension),
            ExtensionStatus::NotLater
        );
        assert_eq!(
            expiry(&settings, &state, Some(&extension)),
            Some(1_700_000_000 + 7_776_000)
        );
    }

    #[test]
    fn an_extension_that_is_not_from_the_owner_is_ignored() {
        let settings = defaults();
        let state = MemberState::Left { at: 1_700_000_000 };
        let extension = Extension::new(1_800_000_000, "owner_review", false);
        assert_eq!(
            extension_status(&settings, &state, &extension),
            ExtensionStatus::IgnoredNotOwner
        );
        assert_eq!(
            expiry(&settings, &state, Some(&extension)),
            Some(1_700_000_000 + 7_776_000)
        );
    }

    #[test]
    fn an_extension_without_a_usable_reason_is_ignored() {
        let settings = defaults();
        let state = MemberState::Left { at: 1_700_000_000 };
        for reason in [
            "",
            "Owner Review",
            "owner review",
            "owner-review",
            "owner.review",
        ] {
            let extension = Extension::new(1_800_000_000, reason, true);
            assert_eq!(
                extension_status(&settings, &state, &extension),
                ExtensionStatus::IgnoredNoReason,
                "{}",
                reason
            );
        }
    }

    #[test]
    fn a_reason_of_64_characters_is_usable_and_65_is_not() {
        let settings = defaults();
        let state = MemberState::Left { at: 1_700_000_000 };
        let ok = Extension::new(1_800_000_000, "a".repeat(64), true);
        let too_long = Extension::new(1_800_000_000, "a".repeat(65), true);
        assert!(ok.reason_is_valid());
        assert!(!too_long.reason_is_valid());
        assert_eq!(
            extension_status(&settings, &state, &ok),
            ExtensionStatus::Applied
        );
        assert_eq!(
            extension_status(&settings, &state, &too_long),
            ExtensionStatus::IgnoredNoReason
        );
    }

    #[test]
    fn an_extension_never_shortens_an_expiry() {
        let settings = defaults();
        let state = MemberState::Banned { at: 1_700_000_000 };
        let base = expiry(&settings, &state, None);
        for until in [0, 1, 1_700_000_000, 1_700_000_000 + 31_536_000] {
            let extension = Extension::new(until, "owner_review", true);
            let extended = expiry(&settings, &state, Some(&extension));
            assert!(extended >= base, "{} must not shorten", until);
        }
    }

    #[test]
    fn an_extension_exactly_at_the_expiry_is_not_later() {
        let settings = defaults();
        let state = MemberState::Left { at: 1_700_000_000 };
        let base = 1_700_000_000 + 7_776_000;
        let extension = Extension::new(base, "owner_review", true);
        assert_eq!(
            extension_status(&settings, &state, &extension),
            ExtensionStatus::NotLater
        );
        assert_eq!(expiry(&settings, &state, Some(&extension)), Some(base));
    }

    #[test]
    fn an_extension_of_a_present_member_leaves_no_expiry() {
        let settings = defaults();
        let extension = Extension::new(1_800_000_000, "owner_review", true);
        assert_eq!(
            expiry(&settings, &MemberState::Present, Some(&extension)),
            None
        );
    }

    // ---- the pinned extremes and cases ----

    #[test]
    fn the_expiry_at_the_i64_extremes_saturates_and_never_wraps() {
        let settings = defaults();
        // Left: at + leave days (90 days = 7_776_000 s).
        assert_eq!(
            expiry(&settings, &MemberState::Left { at: i64::MAX }, None),
            Some(i64::MAX)
        );
        assert_eq!(
            expiry(&settings, &MemberState::Left { at: i64::MIN }, None),
            Some(i64::MIN + 7_776_000)
        );
        // Banned: at + ban days (365 days = 31_536_000 s).
        assert_eq!(
            expiry(&settings, &MemberState::Banned { at: i64::MAX }, None),
            Some(i64::MAX)
        );
        assert_eq!(
            expiry(&settings, &MemberState::Banned { at: i64::MIN }, None),
            Some(i64::MIN + 31_536_000)
        );
    }

    #[test]
    fn an_uppercase_reason_is_refused() {
        let settings = defaults();
        let state = MemberState::Left { at: 1_700_000_000 };
        for reason in ["OWNER_REVIEW", "Owner_Review", "OWNER", "ownerReview"] {
            let extension = Extension::new(1_800_000_000, reason, true);
            assert!(!extension.reason_is_valid(), "{}", reason);
            assert_eq!(
                extension_status(&settings, &state, &extension),
                ExtensionStatus::IgnoredNoReason,
                "{}",
                reason
            );
        }
    }

    #[test]
    fn a_device_signal_with_a_delete_byte_is_refused() {
        // 0x7f is one past the last accepted byte: the signal is unusable.
        let hashed = hash_signals(&key_a(), &raw(None, None, None, Some("dev\u{7f}ice")));
        assert!(hashed.device.is_none());
        assert!(hashed.notes.contains(&Note::DeviceUnusable));
        // 0x7e is the last accepted byte: the signal is usable.
        let hashed = hash_signals(&key_a(), &raw(None, None, None, Some("dev\u{7e}ice")));
        assert!(hashed.device.is_some());
        assert!(!hashed.notes.contains(&Note::DeviceUnusable));
    }

    #[test]
    fn the_extension_debug_prints_the_reason_length_and_never_the_reason() {
        let shown = format!("{:?}", Extension::new(1_800_000_000, "owner_review", true));
        assert!(!shown.contains("owner_review"), "{}", shown);
        assert!(shown.contains("reason_len: 12"), "{}", shown);
    }

    // ---- audit ----

    #[test]
    fn the_audit_actions_are_exhaustively_matched() {
        let codes: Vec<&str> = AuditAction::ALL.iter().map(|a| a.code()).collect();
        assert_eq!(
            codes,
            vec![
                "view_detail",
                "search",
                "extend_retention",
                "manage_investigators"
            ]
        );
        for action in AuditAction::ALL {
            let described = match action {
                AuditAction::ViewDetail => "view",
                AuditAction::Search => "search",
                AuditAction::ExtendRetention => "extend",
                AuditAction::ManageInvestigators => "manage",
            };
            assert!(!described.is_empty());
        }
    }

    #[test]
    fn a_record_needs_a_non_zero_acting_account() {
        let err = AuditRecord::new(
            0,
            1_700_000_000,
            AuditAction::ViewDetail,
            42,
            AuditDetail::Member(9),
        )
        .unwrap_err();
        assert_eq!(err, AuditError::InvalidWho);
        assert_eq!(err.code(), "invalid_who");
    }

    #[test]
    fn a_view_or_a_search_needs_a_case() {
        for action in [AuditAction::ViewDetail, AuditAction::Search] {
            let err =
                AuditRecord::new(7, 1_700_000_000, action, 0, detail_for(action)).unwrap_err();
            assert_eq!(err, AuditError::CaseRequired);
            assert_eq!(err.code(), "case_required");
            assert!(AuditRecord::new(7, 1_700_000_000, action, 42, detail_for(action)).is_ok());
        }
    }

    #[test]
    fn managing_investigators_may_carry_no_case() {
        assert!(AuditRecord::new(
            7,
            1_700_000_000,
            AuditAction::ManageInvestigators,
            0,
            AuditDetail::Investigator(5)
        )
        .is_ok());
    }

    #[test]
    fn extending_retention_may_carry_no_case() {
        assert!(AuditRecord::new(
            7,
            1_700_000_000,
            AuditAction::ExtendRetention,
            0,
            AuditDetail::Retention {
                member: 9,
                until: 1_800_000_000,
                reason: "owner_review".to_string(),
            }
        )
        .is_ok());
        assert!(AuditRecord::new(
            7,
            1_700_000_000,
            AuditAction::ExtendRetention,
            42,
            AuditDetail::Retention {
                member: 9,
                until: 1_800_000_000,
                reason: "owner_review".to_string(),
            }
        )
        .is_ok());
    }

    #[test]
    fn a_record_debug_prints_the_action_code_and_presence_only() {
        let record = AuditRecord::new(
            7,
            1_700_000_000,
            AuditAction::ViewDetail,
            42,
            AuditDetail::Member(9),
        )
        .expect("record");
        let shown = format!("{:?}", record);
        assert!(shown.contains("view_detail"), "{}", shown);
        assert!(shown.contains("has_case: true"), "{}", shown);
        assert!(!shown.contains("1700000000"), "{}", shown);
    }

    #[test]
    fn the_audit_log_only_appends() {
        let mut log = AuditLog::new();
        assert!(log.is_empty());
        let first = AuditRecord::new(
            7,
            1_700_000_000,
            AuditAction::ViewDetail,
            42,
            AuditDetail::Member(9),
        )
        .expect("record");
        let second = AuditRecord::new(
            7,
            1_700_000_060,
            AuditAction::Search,
            43,
            AuditDetail::Search {
                member: 9,
                results: 3,
            },
        )
        .expect("record");
        log.append(first);
        log.append(second);
        assert_eq!(log.len(), 2);
        let seen: Vec<u64> = log.iter().map(|r| r.case_id()).collect();
        assert_eq!(seen, vec![42, 43]);
    }

    #[test]
    fn a_volume_alert_ignores_the_record_on_the_window_edge() {
        let mut log = AuditLog::new();
        let now = 1_700_000_000;
        let window = 3_600;
        log.append(
            AuditRecord::new(
                7,
                now - window,
                AuditAction::ViewDetail,
                42,
                AuditDetail::Member(9),
            )
            .expect("record"),
        );
        assert!(!volume_alert(&log, 7, now, window, 1));
        log.append(
            AuditRecord::new(
                7,
                now - window + 1,
                AuditAction::ViewDetail,
                43,
                AuditDetail::Member(9),
            )
            .expect("record"),
        );
        assert!(volume_alert(&log, 7, now, window, 1));
    }

    #[test]
    fn a_volume_alert_counts_only_its_own_investigator() {
        let mut log = AuditLog::new();
        let now = 1_700_000_000;
        for _ in 0..5 {
            log.append(
                AuditRecord::new(
                    8,
                    now - 10,
                    AuditAction::ViewDetail,
                    42,
                    AuditDetail::Member(9),
                )
                .expect("record"),
            );
        }
        assert!(!volume_alert(&log, 7, now, 3_600, 1));
        assert!(volume_alert(&log, 8, now, 3_600, 5));
        assert!(!volume_alert(&log, 8, now, 3_600, 6));
    }

    #[test]
    fn a_volume_alert_ignores_records_after_now() {
        let mut log = AuditLog::new();
        let now = 1_700_000_000;
        log.append(
            AuditRecord::new(
                7,
                now + 10,
                AuditAction::ViewDetail,
                42,
                AuditDetail::Member(9),
            )
            .expect("record"),
        );
        assert!(!volume_alert(&log, 7, now, 3_600, 1));
    }

    // ---- the volume window edge ----

    #[test]
    fn a_volume_alert_counts_a_record_below_the_lowest_representable_edge() {
        // now - window_secs is below i64::MIN here, so the edge cannot be
        // computed in i64 without saturating it. The condition is
        // `now - window_secs < at <= now`, and i64::MIN is inside it.
        let mut log = AuditLog::new();
        log.append(
            AuditRecord::new(
                7,
                i64::MIN,
                AuditAction::ViewDetail,
                42,
                AuditDetail::Member(9),
            )
            .expect("record"),
        );
        assert!(volume_alert(&log, 7, i64::MIN + 1, 10, 1));
    }

    #[test]
    fn a_volume_alert_counts_a_record_at_the_lowest_second_of_the_lowest_now() {
        // now = i64::MIN, so the edge is i64::MIN - 10 and the record sits
        // one window inside the window.
        let mut log = AuditLog::new();
        log.append(
            AuditRecord::new(
                7,
                i64::MIN,
                AuditAction::ViewDetail,
                42,
                AuditDetail::Member(9),
            )
            .expect("record"),
        );
        assert!(volume_alert(&log, 7, i64::MIN, 10, 1));
    }

    #[test]
    fn a_volume_alert_at_the_top_of_the_range_counts_only_records_above_the_edge() {
        // now - window_secs is exactly 0 here: a record at 0 sits ON the
        // edge and does not count, a record at 1 counts.
        let mut log = AuditLog::new();
        log.append(
            AuditRecord::new(7, 0, AuditAction::ViewDetail, 42, AuditDetail::Member(9))
                .expect("record"),
        );
        assert!(!volume_alert(&log, 7, i64::MAX, i64::MAX, 1));

        let mut log = AuditLog::new();
        log.append(
            AuditRecord::new(7, 1, AuditAction::ViewDetail, 43, AuditDetail::Member(9))
                .expect("record"),
        );
        assert!(volume_alert(&log, 7, i64::MAX, i64::MAX, 1));

        let mut log = AuditLog::new();
        log.append(
            AuditRecord::new(7, 0, AuditAction::ViewDetail, 42, AuditDetail::Member(9))
                .expect("record"),
        );
        log.append(
            AuditRecord::new(7, 1, AuditAction::ViewDetail, 43, AuditDetail::Member(9))
                .expect("record"),
        );
        assert!(volume_alert(&log, 7, i64::MAX, i64::MAX, 1));
        assert!(!volume_alert(&log, 7, i64::MAX, i64::MAX, 2));
    }

    #[test]
    fn a_volume_alert_edge_excludes_the_record_on_it_and_counts_the_next_second() {
        let now = 1_700_000_000;
        let window = 3_600;
        let mut log = AuditLog::new();
        log.append(
            AuditRecord::new(
                7,
                now - window,
                AuditAction::ViewDetail,
                42,
                AuditDetail::Member(9),
            )
            .expect("record"),
        );
        assert!(!volume_alert(&log, 7, now, window, 1));
        log.append(
            AuditRecord::new(
                7,
                now - window + 1,
                AuditAction::ViewDetail,
                43,
                AuditDetail::Member(9),
            )
            .expect("record"),
        );
        assert!(volume_alert(&log, 7, now, window, 1));
    }

    #[test]
    fn a_volume_alert_never_counts_a_record_after_now() {
        let now = 1_700_000_000;
        let mut log = AuditLog::new();
        log.append(
            AuditRecord::new(
                7,
                now + 1,
                AuditAction::ViewDetail,
                42,
                AuditDetail::Member(9),
            )
            .expect("record"),
        );
        assert!(!volume_alert(&log, 7, now, 3_600, 1));
        assert!(!volume_alert(&log, 7, now, i64::MAX, 1));
    }

    #[test]
    fn a_zero_threshold_and_a_zero_window_are_refused() {
        let log = AuditLog::new();
        assert_eq!(
            volume_alert_checked(&log, 7, 1_700_000_000, 3_600, 0).unwrap_err(),
            AuditError::InvalidThreshold
        );
        assert_eq!(
            volume_alert_checked(&log, 7, 1_700_000_000, 0, 1).unwrap_err(),
            AuditError::InvalidWindow
        );
        // F9: the lossy wrapper used to say `false` here; a bad setting is loud now.
        assert!(volume_alert(&log, 7, 1_700_000_000, 3_600, 0));
    }

    // ---- the stable code strings ----

    /// Pins the exact code string of every variant of an enum.
    ///
    /// One list of pairs is the single source of truth: it generates the
    /// table of variants with their literals and an exhaustive `match`. A new
    /// variant of the enum makes that `match` non-exhaustive, so the file
    /// stops compiling until the list grows with the new variant and its
    /// literal. The literals are the contract, so a renamed code fails the
    /// test below.
    macro_rules! pinned_codes {
        ($enum_name:ident, $table:ident, $lookup:ident, [$($variant:ident => $literal:literal),+ $(,)?]) => {
            /// Every variant of the enum with the exact code it must report.
            const $table: &[($enum_name, &str)] = &[$(($enum_name::$variant, $literal)),+];

            /// The pinned code of one variant.
            ///
            /// The match is exhaustive: a new variant of the enum stops this
            /// file from compiling until the table above grows with it.
            fn $lookup(variant: $enum_name) -> &'static str {
                match variant {
                    $($enum_name::$variant => $literal),+
                }
            }
        };
    }

    pinned_codes!(KeyError, KEY_ERROR_CODES, key_error_code, [
        TooShort => "too_short",
        TooLong => "too_long",
    ]);
    pinned_codes!(UaBrowser, UA_BROWSER_CODES, ua_browser_code, [
        Edge => "edge",
        Opera => "opera",
        Firefox => "firefox",
        Chrome => "chrome",
        Safari => "safari",
        Other => "other",
    ]);
    pinned_codes!(UaOs, UA_OS_CODES, ua_os_code, [
        Windows => "windows",
        Mac => "mac",
        Linux => "linux",
        Android => "android",
        Ios => "ios",
        Other => "other",
    ]);
    pinned_codes!(Note, NOTE_CODES, note_code, [
        IpNotInformative => "ip_not_informative",
        AsnMissing => "asn_missing",
        UaUnusable => "ua_unusable",
        DeviceEmpty => "device_empty",
        DeviceUnusable => "device_unusable",
    ]);
    pinned_codes!(SettingsErrorKind, SETTINGS_ERROR_CODES, settings_error_kind_code, [
        Malformed => "malformed",
        OutOfRange => "out_of_range",
    ]);
    pinned_codes!(ExtensionStatus, EXTENSION_STATUS_CODES, extension_status_code, [
        Applied => "applied",
        IgnoredNotOwner => "ignored_not_owner",
        IgnoredNoReason => "ignored_no_reason",
        NotLater => "not_later",
        BeyondHorizon => "beyond_horizon",
    ]);
    pinned_codes!(AuditAction, AUDIT_ACTION_CODES, audit_action_code, [
        ViewDetail => "view_detail",
        Search => "search",
        ExtendRetention => "extend_retention",
        ManageInvestigators => "manage_investigators",
    ]);
    pinned_codes!(AuditError, AUDIT_ERROR_CODES, audit_error_code, [
        InvalidWho => "invalid_who",
        CaseRequired => "case_required",
        InvalidThreshold => "invalid_threshold",
        InvalidWindow => "invalid_window",
        DetailMismatch => "detail_mismatch",
        InvalidMember => "invalid_member",
        InvalidReason => "invalid_reason",
    ]);
    pinned_codes!(StateError, STATE_ERROR_CODES, state_error_code, [
        FutureTimestamp => "future_timestamp",
    ]);

    #[test]
    fn the_key_error_codes_are_pinned() {
        for (variant, literal) in KEY_ERROR_CODES {
            assert_eq!(variant.code(), *literal);
            assert_eq!(key_error_code(*variant), *literal);
        }
    }

    #[test]
    fn the_user_agent_browser_codes_are_pinned() {
        for (variant, literal) in UA_BROWSER_CODES {
            assert_eq!(variant.code(), *literal);
            assert_eq!(ua_browser_code(*variant), *literal);
        }
    }

    #[test]
    fn the_user_agent_os_codes_are_pinned() {
        for (variant, literal) in UA_OS_CODES {
            assert_eq!(variant.code(), *literal);
            assert_eq!(ua_os_code(*variant), *literal);
        }
    }

    #[test]
    fn the_note_codes_are_pinned() {
        for (variant, literal) in NOTE_CODES {
            assert_eq!(variant.code(), *literal);
            assert_eq!(note_code(*variant), *literal);
        }
    }

    #[test]
    fn the_settings_error_codes_are_pinned() {
        for (variant, literal) in SETTINGS_ERROR_CODES {
            assert_eq!(variant.code(), *literal);
            assert_eq!(settings_error_kind_code(*variant), *literal);
        }
    }

    #[test]
    fn the_extension_status_codes_are_pinned() {
        for (variant, literal) in EXTENSION_STATUS_CODES {
            assert_eq!(variant.code(), *literal);
            assert_eq!(extension_status_code(*variant), *literal);
        }
    }

    #[test]
    fn the_audit_action_codes_are_pinned() {
        for (variant, literal) in AUDIT_ACTION_CODES {
            assert_eq!(variant.code(), *literal);
            assert_eq!(audit_action_code(*variant), *literal);
        }
    }

    #[test]
    fn the_audit_error_codes_are_pinned() {
        for (variant, literal) in AUDIT_ERROR_CODES {
            assert_eq!(variant.code(), *literal);
            assert_eq!(audit_error_code(*variant), *literal);
        }
    }

    #[test]
    fn the_state_error_codes_are_pinned() {
        for (variant, literal) in STATE_ERROR_CODES {
            assert_eq!(variant.code(), *literal);
            assert_eq!(state_error_code(*variant), *literal);
        }
    }

    #[test]
    fn the_mode_and_member_state_codes_are_pinned() {
        // The three mode codes and the four member-state codes are printed
        // by `Debug`, so they are part of the same stable contract. The
        // match is exhaustive: a new `MemberState` variant stops this file
        // from compiling until the table grows with it.
        fn member_state_code(state: MemberState) -> &'static str {
            match state {
                MemberState::Present => "present",
                MemberState::Left { .. } => "left",
                MemberState::Banned { .. } => "banned",
                MemberState::BanLifted { .. } => "ban_lifted",
            }
        }
        let states = [
            (MemberState::Present, "present"),
            (MemberState::Left { at: 1 }, "left"),
            (MemberState::Banned { at: 1 }, "banned"),
            (MemberState::BanLifted { at: 1 }, "ban_lifted"),
        ];
        for (state, literal) in states {
            assert_eq!(member_state_code(state), literal);
            assert!(format!("{:?}", state).contains(literal), "{:?}", state);
        }
        assert_eq!(mode_code(Mode::Off), "off");
        assert_eq!(mode_code(Mode::Shadow), "shadow");
        assert_eq!(mode_code(Mode::Live), "live");
    }

    // ---- privacy and totality ----

    /// Sentinel returned by the forbidden-method probes below.
    ///
    /// The probe trait is implemented for every `&mut T`, so a call such as
    /// `log.remove(0)` resolves to that blanket implementation as long as
    /// `AuditLog` has no INHERENT method with the same name. An inherent
    /// method wins method resolution, so the day one is added this test file
    /// stops compiling: the absence of the method is proved by the compiler,
    /// not by a comment.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Absent;

    /// The mutating methods an append-only log must not offer.
    ///
    /// The trait is implemented for [`AuditLog`] itself, with `&mut self`
    /// receivers. An INHERENT method of the same name always wins method
    /// resolution, so the day `AuditLog` grows a `remove`, `clear`,
    /// `get_mut`, ... method the probe below stops compiling and the test
    /// file itself becomes the proof. The probe covers every mutator and
    /// every accessor that could hand out a `&mut` to the records
    /// (`iter_mut`, `records_mut`, `as_mut_slice`, ...). A FREE FUNCTION in
    /// the same module can still reach the private field: no method probe
    /// can exclude that, so it stays a stated limit.
    trait ForbiddenMethods {
        fn remove(&mut self, index: usize) -> Absent;
        fn clear(&mut self) -> Absent;
        fn get_mut(&mut self, index: usize) -> Absent;
        fn pop(&mut self) -> Absent;
        fn truncate(&mut self, len: usize) -> Absent;
        fn retain(&mut self, keep: fn(&mut AuditRecord) -> bool) -> Absent;
        fn insert(&mut self, index: usize, record: AuditRecord) -> Absent;
        fn extend(&mut self, records: Vec<AuditRecord>) -> Absent;
        fn drain(&mut self, range: std::ops::Range<usize>) -> Absent;
        fn set_len(&mut self, len: usize) -> Absent;
        fn iter_mut(&mut self) -> Absent;
        fn records_mut(&mut self) -> Absent;
        fn as_mut_slice(&mut self) -> Absent;
        fn swap_remove(&mut self, index: usize) -> Absent;
        fn push_front(&mut self, record: AuditRecord) -> Absent;
        fn push_back(&mut self, record: AuditRecord) -> Absent;
    }

    impl ForbiddenMethods for AuditLog {
        fn remove(&mut self, _index: usize) -> Absent {
            Absent
        }
        fn clear(&mut self) -> Absent {
            Absent
        }
        fn get_mut(&mut self, _index: usize) -> Absent {
            Absent
        }
        fn pop(&mut self) -> Absent {
            Absent
        }
        fn truncate(&mut self, _len: usize) -> Absent {
            Absent
        }
        fn retain(&mut self, _keep: fn(&mut AuditRecord) -> bool) -> Absent {
            Absent
        }
        fn insert(&mut self, _index: usize, _record: AuditRecord) -> Absent {
            Absent
        }
        fn extend(&mut self, _records: Vec<AuditRecord>) -> Absent {
            Absent
        }
        fn drain(&mut self, _range: std::ops::Range<usize>) -> Absent {
            Absent
        }
        fn set_len(&mut self, _len: usize) -> Absent {
            Absent
        }
        fn iter_mut(&mut self) -> Absent {
            Absent
        }
        fn records_mut(&mut self) -> Absent {
            Absent
        }
        fn as_mut_slice(&mut self) -> Absent {
            Absent
        }
        fn swap_remove(&mut self, _index: usize) -> Absent {
            Absent
        }
        fn push_front(&mut self, _record: AuditRecord) -> Absent {
            Absent
        }
        fn push_back(&mut self, _record: AuditRecord) -> Absent {
            Absent
        }
    }

    #[test]
    fn the_audit_log_offers_no_mutating_method() {
        let mut log = AuditLog::new();
        let record = AuditRecord::new(
            7,
            1_700_000_000,
            AuditAction::ViewDetail,
            42,
            AuditDetail::Member(9),
        )
        .expect("record");
        log.append(record.clone());

        // Every call below can only reach the trait implementation above:
        // an inherent `remove`, `clear`, `get_mut`, ... on `AuditLog` would win
        // method resolution and this file would no longer compile.
        assert_eq!(log.remove(0), Absent);
        assert_eq!(log.clear(), Absent);
        assert_eq!(log.get_mut(0), Absent);
        assert_eq!(log.pop(), Absent);
        assert_eq!(log.truncate(0), Absent);
        assert_eq!(log.retain(|_| true), Absent);
        assert_eq!(log.insert(0, record.clone()), Absent);
        assert_eq!(log.extend(Vec::new()), Absent);
        assert_eq!(log.drain(0..0), Absent);
        assert_eq!(log.set_len(0), Absent);

        // The accessors that could hand out a `&mut` to the records are
        // probed the same way.
        assert_eq!(log.iter_mut(), Absent);
        assert_eq!(log.records_mut(), Absent);
        assert_eq!(log.as_mut_slice(), Absent);
        assert_eq!(log.swap_remove(0), Absent);
        assert_eq!(log.push_front(record.clone()), Absent);
        assert_eq!(log.push_back(record), Absent);

        // The probes changed nothing: only the appended record is there.
        assert_eq!(log.len(), 1);
    }

    #[test]
    fn the_audit_iterator_hands_out_shared_references_only() {
        let mut log = AuditLog::new();
        let record = AuditRecord::new(
            7,
            1_700_000_000,
            AuditAction::ViewDetail,
            42,
            AuditDetail::Member(9),
        )
        .expect("record");
        log.append(record);
        let items: Vec<&AuditRecord> = log.iter().collect();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].case_id(), 42);
    }

    #[test]
    fn an_extension_that_is_neither_from_the_owner_nor_reasoned_is_reported_as_not_owner() {
        let settings = defaults();
        let state = MemberState::Left { at: 1_700_000_000 };
        let extension = Extension::new(1_800_000_000, "", false);
        assert_eq!(
            extension_status(&settings, &state, &extension),
            ExtensionStatus::IgnoredNotOwner
        );
    }

    #[test]
    fn an_ipv4_mapped_address_in_a_private_range_carries_no_hash() {
        let hashed = hash_signals(&key_a(), &raw(Some("::ffff:10.0.0.1"), None, None, None));
        assert!(hashed.network.is_none());
        assert!(hashed.notes.contains(&Note::IpNotInformative));
    }

    #[test]
    fn no_debug_or_display_leaks_a_raw_signal() {
        let sentinel_ip = "93.184.216.34";
        let sentinel_ua = UA_CHROME_WINDOWS;
        let sentinel_device = "d1gital-signal-001";
        let signals = raw(
            Some(sentinel_ip),
            Some(64512),
            Some(sentinel_ua),
            Some(sentinel_device),
        );
        let hashed = hash_signals(&key_a(), &signals);
        let shown = [
            format!("{:?}", signals),
            format!("{:?}", hashed),
            format!("{:?}", key_a()),
            format!("{:?}", defaults()),
            format!("{:?}", MemberState::Banned { at: 1_700_000_000 }),
            format!("{:?}", MemberState::Left { at: 1_700_000_000 }),
            format!("{:?}", MemberState::BanLifted { at: 1_700_000_000 }),
            format!("{:?}", MemberState::Present),
            format!("{:?}", Extension::new(1_800_000_000, "owner_review", true)),
            format!(
                "{:?}",
                AuditRecord::new(
                    7,
                    1_700_000_000,
                    AuditAction::ViewDetail,
                    42,
                    AuditDetail::Member(9)
                )
                .expect("record")
            ),
            format!(
                "{:?}",
                AuditRecord::new(
                    7,
                    1_700_000_000,
                    AuditAction::ExtendRetention,
                    0,
                    AuditDetail::Retention {
                        member: 9,
                        until: 1_800_000_000,
                        reason: "owner_review".to_string(),
                    }
                )
                .expect("record")
            ),
            format!("{:?}", StateError::FutureTimestamp),
            format!("{}", StateError::FutureTimestamp),
            format!("{:?}", AuditLog::new()),
            format!("{:?}", AuditAction::Search),
            format!("{:?}", Note::IpNotInformative),
            format!("{:?}", ExtensionStatus::Applied),
            format!("{:?}", ua_family(UA_CHROME_WINDOWS)),
            format!("{}", KeyError::TooShort),
            format!("{:?}", KeyError::TooLong),
            format!(
                "{}",
                SettingsError {
                    key: KEY_BAN_DAYS,
                    kind: SettingsErrorKind::OutOfRange
                }
            ),
            format!(
                "{:?}",
                SettingsError {
                    key: KEY_BAN_DAYS,
                    kind: SettingsErrorKind::OutOfRange
                }
            ),
            format!("{}", AuditError::CaseRequired),
            format!("{:?}", AuditError::InvalidWho),
        ]
        .join(" ");
        for secret in [
            sentinel_ip,
            sentinel_ua,
            sentinel_device,
            "64512",
            "owner_review",
        ] {
            assert!(!shown.contains(secret), "{} leaked in {}", secret, shown);
        }
    }

    #[test]
    fn extreme_inputs_do_not_panic() {
        let huge = "x".repeat(10 * 1024 * 1024);
        let hashed = hash_signals(
            &key_a(),
            &raw(
                Some("93.184.216.34"),
                Some(u32::MAX),
                Some(&huge),
                Some(&huge),
            ),
        );
        assert!(hashed.network.is_some());
        assert!(hashed.asn_ua.is_none());
        assert!(hashed.device.is_none());

        let settings = defaults();
        let extreme = Extension::new(i64::MAX, "owner_review", true);
        let _ = expiry(
            &settings,
            &MemberState::Left { at: i64::MIN },
            Some(&extreme),
        );
        let _ = expiry(
            &settings,
            &MemberState::Left { at: i64::MAX },
            Some(&extreme),
        );
        let _ = expiry(&settings, &MemberState::Banned { at: i64::MIN }, None);
        let _ = is_due(Some(i64::MIN), i64::MAX);
        let _ = volume_alert(&AuditLog::new(), u64::MAX, i64::MIN, i64::MAX, 1);

        let combining = "e\u{0301}";
        let hashed = hash_signals(&key_a(), &raw(None, None, None, Some(combining)));
        assert!(hashed.device.is_none());
        let nul = "a\u{0}b";
        let hashed = hash_signals(&key_a(), &raw(None, None, Some(nul), Some(nul)));
        assert!(hashed.device.is_none());
    }

    // ---- SECFIX-AS: findings F4, F5, F9, F10, F12 of the security review ----

    /// A detail that belongs to `action`, for tests that loop over actions.
    fn detail_for(action: AuditAction) -> AuditDetail {
        match action {
            AuditAction::ViewDetail => AuditDetail::Member(9),
            AuditAction::Search => AuditDetail::Search {
                member: 9,
                results: 3,
            },
            AuditAction::ExtendRetention => AuditDetail::Retention {
                member: 9,
                until: 1_800_000_000,
                reason: "owner_review".to_string(),
            },
            AuditAction::ManageInvestigators => AuditDetail::Investigator(5),
        }
    }

    // F4: a bounded extension horizon

    const BASE_LEFT_AT: i64 = 1_700_000_000;

    fn left_base() -> i64 {
        BASE_LEFT_AT + i64::from(DEFAULT_LEAVE_DAYS) * SECONDS_PER_DAY
    }

    fn horizon_secs() -> i64 {
        i64::from(MAX_EXTENSION_DAYS) * SECONDS_PER_DAY
    }

    #[test]
    fn the_extension_horizon_is_pinned_at_1095_days() {
        assert_eq!(MAX_EXTENSION_DAYS, 1095);
        assert_eq!(MAX_EXTENSION_DAYS, MAX_BAN_DAYS);
    }

    #[test]
    fn an_extension_exactly_at_the_horizon_is_applied() {
        let settings = defaults();
        let state = MemberState::Left { at: BASE_LEFT_AT };
        let until = left_base() + horizon_secs();
        let extension = Extension::new(until, "owner_review", true);
        assert_eq!(
            extension_status(&settings, &state, &extension),
            ExtensionStatus::Applied
        );
        assert_eq!(expiry(&settings, &state, Some(&extension)), Some(until));
    }

    #[test]
    fn an_extension_one_second_past_the_horizon_is_refused() {
        let settings = defaults();
        let state = MemberState::Left { at: BASE_LEFT_AT };
        let extension = Extension::new(left_base() + horizon_secs() + 1, "owner_review", true);
        assert_eq!(
            extension_status(&settings, &state, &extension),
            ExtensionStatus::BeyondHorizon
        );
        // The refused extension leaves the base expiry in force.
        assert_eq!(
            expiry(&settings, &state, Some(&extension)),
            Some(left_base())
        );
    }

    #[test]
    fn an_owner_extension_to_the_end_of_time_is_refused_and_the_data_falls_due() {
        // Probe p9 of the review: an extension to i64::MAX used to be applied
        // and the signals were never due.
        let settings = defaults();
        for state in [
            MemberState::Left { at: BASE_LEFT_AT },
            MemberState::Banned { at: BASE_LEFT_AT },
            MemberState::BanLifted { at: BASE_LEFT_AT },
        ] {
            let extension = Extension::new(i64::MAX, "owner_review", true);
            assert_eq!(
                extension_status(&settings, &state, &extension),
                ExtensionStatus::BeyondHorizon,
                "{:?}",
                state
            );
            let base = expiry(&settings, &state, None);
            assert_eq!(expiry(&settings, &state, Some(&extension)), base);
            let due_at = base.expect("expiry") + 1;
            assert!(is_due(expiry(&settings, &state, Some(&extension)), due_at));
        }
    }

    #[test]
    fn the_horizon_is_measured_from_the_base_expiry_of_each_state() {
        let settings = defaults();
        let banned = MemberState::Banned { at: BASE_LEFT_AT };
        let base = BASE_LEFT_AT + i64::from(DEFAULT_BAN_DAYS) * SECONDS_PER_DAY;
        let at_edge = Extension::new(base + horizon_secs(), "owner_review", true);
        let past_edge = Extension::new(base + horizon_secs() + 1, "owner_review", true);
        assert_eq!(
            extension_status(&settings, &banned, &at_edge),
            ExtensionStatus::Applied
        );
        assert_eq!(
            extension_status(&settings, &banned, &past_edge),
            ExtensionStatus::BeyondHorizon
        );
    }

    #[test]
    fn the_horizon_does_not_change_the_order_of_the_other_refusals() {
        let settings = defaults();
        let state = MemberState::Left { at: BASE_LEFT_AT };
        let far = left_base() + horizon_secs() + 1;
        assert_eq!(
            extension_status(
                &settings,
                &state,
                &Extension::new(far, "owner_review", false)
            ),
            ExtensionStatus::IgnoredNotOwner
        );
        assert_eq!(
            extension_status(&settings, &state, &Extension::new(far, "Not A Code", true)),
            ExtensionStatus::IgnoredNoReason
        );
        // An extension that is not later stays `not_later`, never `beyond_horizon`.
        assert_eq!(
            extension_status(&settings, &state, &Extension::new(0, "owner_review", true)),
            ExtensionStatus::NotLater
        );
        assert_eq!(
            extension_status(
                &settings,
                &MemberState::Present,
                &Extension::new(i64::MAX, "owner_review", true)
            ),
            ExtensionStatus::NotLater
        );
    }

    #[test]
    fn a_horizon_beyond_the_i64_range_does_not_wrap() {
        // base saturates at i64::MAX: nothing can be later, and nothing wraps.
        let settings = defaults();
        let state = MemberState::Left { at: i64::MAX - 10 };
        let extension = Extension::new(i64::MAX, "owner_review", true);
        assert_eq!(
            extension_status(&settings, &state, &extension),
            ExtensionStatus::NotLater
        );
        // A very early base with a late until must be refused, not wrapped to a small number.
        let early = MemberState::Left { at: i64::MIN };
        assert_eq!(
            extension_status(&settings, &early, &extension),
            ExtensionStatus::BeyondHorizon
        );
    }

    #[test]
    fn the_horizon_saturates_instead_of_wrapping_near_the_top_of_the_range() {
        // base + horizon would overflow i64 here. A wrapped horizon is negative and
        // would refuse every extension; the saturated horizon is i64::MAX, so a later
        // `until` below it is still inside. (check_state_time keeps such a state out
        // of the store; this pins the arithmetic only.)
        let settings = defaults();
        let state = MemberState::Left {
            at: i64::MAX - 100_000_000,
        };
        let base = expiry(&settings, &state, None).expect("expiry");
        assert!(base > i64::MAX - 100_000_000);
        assert!(base < i64::MAX - 1);
        let inside = Extension::new(base + 1, "owner_review", true);
        assert_eq!(
            extension_status(&settings, &state, &inside),
            ExtensionStatus::Applied
        );
        let top = Extension::new(i64::MAX, "owner_review", true);
        assert_eq!(
            extension_status(&settings, &state, &top),
            ExtensionStatus::Applied
        );
    }

    #[test]
    fn a_timestamp_in_the_far_future_is_refused_at_the_recording_boundary() {
        let now = 1_700_000_000;
        // Probe p9: a leave stamped at i64::MAX - 10 expires at i64::MAX and is never due.
        for state in [
            MemberState::Left { at: i64::MAX - 10 },
            MemberState::Banned { at: i64::MAX - 10 },
            MemberState::BanLifted { at: i64::MAX - 10 },
        ] {
            assert_eq!(
                check_state_time(&state, now),
                Err(StateError::FutureTimestamp),
                "{:?}",
                state
            );
        }
    }

    #[test]
    fn the_future_skew_edge_is_300_seconds() {
        let now = 1_700_000_000;
        assert_eq!(MAX_FUTURE_SKEW_SECS, 300);
        for build in [
            |at| MemberState::Left { at },
            |at| MemberState::Banned { at },
            |at| MemberState::BanLifted { at },
        ] {
            assert_eq!(check_state_time(&build(now + 300), now), Ok(()));
            assert_eq!(
                check_state_time(&build(now + 301), now),
                Err(StateError::FutureTimestamp)
            );
            assert_eq!(check_state_time(&build(now), now), Ok(()));
            assert_eq!(check_state_time(&build(0), now), Ok(()));
            assert_eq!(check_state_time(&build(i64::MIN), now), Ok(()));
        }
    }

    #[test]
    fn the_future_skew_check_never_overflows() {
        assert_eq!(
            check_state_time(&MemberState::Left { at: i64::MAX }, i64::MAX),
            Ok(())
        );
        assert_eq!(
            check_state_time(&MemberState::Left { at: i64::MAX }, i64::MAX - 301),
            Err(StateError::FutureTimestamp)
        );
        assert_eq!(
            check_state_time(&MemberState::Left { at: i64::MAX }, i64::MAX - 300),
            Ok(())
        );
        assert_eq!(
            check_state_time(&MemberState::Left { at: i64::MAX }, i64::MIN),
            Err(StateError::FutureTimestamp)
        );
        assert_eq!(
            check_state_time(&MemberState::Banned { at: i64::MIN }, i64::MIN),
            Ok(())
        );
    }

    #[test]
    fn a_present_member_has_no_timestamp_to_refuse() {
        assert_eq!(check_state_time(&MemberState::Present, i64::MIN), Ok(()));
        assert_eq!(check_state_time(&MemberState::Present, 0), Ok(()));
    }

    #[test]
    fn the_state_error_prints_a_code_only() {
        let err = StateError::FutureTimestamp;
        assert_eq!(format!("{:?}", err), "future_timestamp");
        assert_eq!(
            format!("{}", err),
            "alt-signal member state refused: future_timestamp"
        );
    }

    // F5: the audit record names whose data was touched

    #[test]
    fn a_view_record_exposes_the_member_whose_detail_was_opened() {
        let record = AuditRecord::new(
            7,
            1_700_000_000,
            AuditAction::ViewDetail,
            9,
            AuditDetail::Member(55),
        )
        .expect("record");
        assert_eq!(record.detail(), &AuditDetail::Member(55));
        assert_eq!(record.detail().target(), 55);
        assert_eq!(record.detail().action(), AuditAction::ViewDetail);
    }

    #[test]
    fn a_search_record_exposes_the_member_and_the_result_count() {
        let record = AuditRecord::new(
            7,
            1_700_000_000,
            AuditAction::Search,
            9,
            AuditDetail::Search {
                member: 55,
                results: 12,
            },
        )
        .expect("record");
        assert_eq!(
            record.detail(),
            &AuditDetail::Search {
                member: 55,
                results: 12
            }
        );
        assert_eq!(record.detail().target(), 55);
    }

    #[test]
    fn a_retention_record_exposes_the_member_the_until_and_the_reason_code() {
        let record = AuditRecord::new(
            7,
            1_700_000_000,
            AuditAction::ExtendRetention,
            0,
            AuditDetail::Retention {
                member: 55,
                until: 1_800_000_000,
                reason: "owner_review".to_string(),
            },
        )
        .expect("record");
        assert_eq!(
            record.detail(),
            &AuditDetail::Retention {
                member: 55,
                until: 1_800_000_000,
                reason: "owner_review".to_string()
            }
        );
        assert_eq!(record.detail().target(), 55);
    }

    #[test]
    fn an_investigator_record_exposes_the_account_that_was_managed() {
        let record = AuditRecord::new(
            7,
            1_700_000_000,
            AuditAction::ManageInvestigators,
            0,
            AuditDetail::Investigator(77),
        )
        .expect("record");
        assert_eq!(record.detail(), &AuditDetail::Investigator(77));
        assert_eq!(record.detail().target(), 77);
    }

    #[test]
    fn every_detail_with_a_zero_id_is_refused() {
        // Probe p11: an extension and an investigator change were built with no target at all.
        let zero_details = [
            AuditDetail::Member(0),
            AuditDetail::Search {
                member: 0,
                results: 1,
            },
            AuditDetail::Retention {
                member: 0,
                until: 1_800_000_000,
                reason: "owner_review".to_string(),
            },
            AuditDetail::Investigator(0),
        ];
        for detail in zero_details {
            let action = detail.action();
            let err = AuditRecord::new(7, 1_700_000_000, action, 42, detail).unwrap_err();
            assert_eq!(err, AuditError::InvalidMember, "{:?}", action);
            assert_eq!(err.code(), "invalid_member");
        }
    }

    #[test]
    fn a_detail_that_belongs_to_another_action_is_refused() {
        for action in AuditAction::ALL {
            for other in AuditAction::ALL {
                let result = AuditRecord::new(7, 1_700_000_000, action, 42, detail_for(other));
                if action == other {
                    assert!(result.is_ok(), "{:?}", action);
                } else {
                    assert_eq!(
                        result.unwrap_err(),
                        AuditError::DetailMismatch,
                        "{:?} with the detail of {:?}",
                        action,
                        other
                    );
                }
            }
        }
    }

    #[test]
    fn a_retention_record_needs_a_usable_reason_code() {
        let build = |reason: String| {
            AuditRecord::new(
                7,
                1_700_000_000,
                AuditAction::ExtendRetention,
                0,
                AuditDetail::Retention {
                    member: 55,
                    until: 1_800_000_000,
                    reason,
                },
            )
        };
        let too_long = "a".repeat(65);
        for bad in [
            "",
            "Owner Review",
            "owner-review",
            "OWNER",
            too_long.as_str(),
        ] {
            let err = build(bad.to_string()).unwrap_err();
            assert_eq!(err, AuditError::InvalidReason, "{}", bad);
            assert_eq!(err.code(), "invalid_reason");
        }
        assert!(build("a".repeat(64)).is_ok());
        assert!(build("a".to_string()).is_ok());
        assert!(build("owner_review_2".to_string()).is_ok());
    }

    #[test]
    fn the_older_audit_refusals_still_come_first() {
        // A zero actor beats everything, then a missing case, then the detail checks.
        let mismatched = AuditDetail::Investigator(0);
        assert_eq!(
            AuditRecord::new(0, 1, AuditAction::ViewDetail, 0, mismatched.clone()).unwrap_err(),
            AuditError::InvalidWho
        );
        assert_eq!(
            AuditRecord::new(7, 1, AuditAction::ViewDetail, 0, mismatched.clone()).unwrap_err(),
            AuditError::CaseRequired
        );
        assert_eq!(
            AuditRecord::new(7, 1, AuditAction::ViewDetail, 5, mismatched).unwrap_err(),
            AuditError::DetailMismatch
        );
        assert_eq!(
            AuditRecord::new(
                7,
                1,
                AuditAction::ExtendRetention,
                0,
                AuditDetail::Retention {
                    member: 0,
                    until: 0,
                    reason: String::new()
                }
            )
            .unwrap_err(),
            AuditError::InvalidMember
        );
    }

    #[test]
    fn an_audit_record_debug_never_prints_a_member_id_an_until_or_a_reason() {
        let record = AuditRecord::new(
            7,
            1_700_000_000,
            AuditAction::ExtendRetention,
            0,
            AuditDetail::Retention {
                member: 4_242_424,
                until: 1_234_567_890,
                reason: "legal_hold_case".to_string(),
            },
        )
        .expect("record");
        for shown in [
            format!("{:?}", record),
            format!("{:?}", record.detail()),
            format!("{:?}", AuditError::InvalidMember),
        ] {
            for secret in ["4242424", "1234567890", "legal_hold_case"] {
                assert!(!shown.contains(secret), "{} leaked in {}", secret, shown);
            }
        }
        let shown = format!("{:?}", record);
        assert!(shown.contains("extend_retention"), "{}", shown);
    }

    #[test]
    fn the_audit_log_keeps_the_detail_of_every_record() {
        let mut log = AuditLog::new();
        for action in AuditAction::ALL {
            log.append(
                AuditRecord::new(7, 1_700_000_000, action, 42, detail_for(action)).expect("record"),
            );
        }
        let seen: Vec<AuditAction> = log.iter().map(|r| r.detail().action()).collect();
        assert_eq!(seen, AuditAction::ALL.to_vec());
    }

    // F9: a bad volume setting is loud

    #[test]
    fn a_volume_alert_with_a_bad_setting_raises_the_alert() {
        // Probe p10: 1000 views in the window raised no alert with threshold 0 or window 0.
        let mut log = AuditLog::new();
        let now = 1_700_000_000;
        for i in 0..1000 {
            log.append(
                AuditRecord::new(
                    7,
                    now - i,
                    AuditAction::ViewDetail,
                    42,
                    AuditDetail::Member(9),
                )
                .expect("record"),
            );
        }
        assert!(volume_alert(&log, 7, now, 3_600, 0));
        assert!(volume_alert(&log, 7, now, 0, 5));
        assert!(volume_alert(&log, 7, now, -1, 5));
        assert!(volume_alert(&log, 7, now, i64::MIN, 5));
        // Even an investigator with no record at all is flagged on a bad setting.
        assert!(volume_alert(&AuditLog::new(), 8, now, 0, 5));
        assert!(volume_alert(&AuditLog::new(), 8, now, 3_600, 0));
    }

    #[test]
    fn a_volume_alert_with_a_good_setting_is_unchanged() {
        let mut log = AuditLog::new();
        let now = 1_700_000_000;
        log.append(
            AuditRecord::new(
                7,
                now - 5,
                AuditAction::ViewDetail,
                42,
                AuditDetail::Member(9),
            )
            .expect("record"),
        );
        assert!(volume_alert(&log, 7, now, 3_600, 1));
        assert!(!volume_alert(&log, 7, now, 3_600, 2));
        assert!(!volume_alert(&log, 8, now, 3_600, 1));
        // The checked form still reports the reason.
        assert_eq!(
            volume_alert_checked(&log, 7, now, 0, 1).unwrap_err(),
            AuditError::InvalidWindow
        );
    }

    // F10: network canonicalization edge cases

    fn network_of(address: &str) -> Option<[u8; 16]> {
        hash_signals(&key_a(), &raw(Some(address), None, None, None)).network
    }

    #[test]
    fn an_ipv4_compatible_address_carries_no_network_hash() {
        // Probe p8: every ::a.b.c.d collapsed into one ::/56 hash, a false link.
        for address in [
            "::93.184.216.34",
            "::8.8.8.8",
            "::0.0.0.2",
            "::ffff:ffff",
            "::1:2",
        ] {
            let hashed = hash_signals(&key_a(), &raw(Some(address), None, None, None));
            assert!(hashed.network.is_none(), "{}", address);
            assert!(
                hashed.notes.contains(&Note::IpNotInformative),
                "{}",
                address
            );
        }
        // The neighbour outside ::/96 is a normal address again.
        assert!(network_of("::1:0:0").is_some());
    }

    #[test]
    fn a_teredo_address_carries_no_network_hash() {
        for address in [
            "2001:0:4136:e378:8000:63bf:3fff:fdd2",
            "2001:0:ffff:ffff:ffff:ffff:ffff:ffff",
            "2001::",
        ] {
            let hashed = hash_signals(&key_a(), &raw(Some(address), None, None, None));
            assert!(hashed.network.is_none(), "{}", address);
            assert!(
                hashed.notes.contains(&Note::IpNotInformative),
                "{}",
                address
            );
        }
        assert!(network_of("2001:1::").is_some());
        assert!(network_of("2000:ffff:ffff:ffff:ffff:ffff:ffff:ffff").is_some());
    }

    #[test]
    fn a_6to4_address_hashes_as_the_embedded_ipv4_slash_24() {
        let native = network_of("93.184.216.34");
        assert!(native.is_some());
        // 93.184.216.34 is 5db8:d822.
        assert_eq!(network_of("2002:5db8:d822::1"), native);
        // The same /24, a different host and a different subnet part.
        assert_eq!(network_of("2002:5db8:d8ff:1::5"), native);
        assert_eq!(network_of("2002:5db8:d800:ffff::9"), native);
        // A different /24 is a different network.
        assert_ne!(network_of("2002:5db8:d922::1"), native);
        assert!(network_of("2002:5db8:d922::1").is_some());
    }

    #[test]
    fn a_6to4_address_of_a_non_informative_ipv4_carries_no_hash() {
        for address in [
            "2002:0a00:0001::1",
            "2002:7f00:0001::1",
            "2002:c0a8:0101::1",
            "2002:0000:0000::1",
            "2002:ffff:ffff::1",
        ] {
            let hashed = hash_signals(&key_a(), &raw(Some(address), None, None, None));
            assert!(hashed.network.is_none(), "{}", address);
            assert!(
                hashed.notes.contains(&Note::IpNotInformative),
                "{}",
                address
            );
        }
    }

    #[test]
    fn the_edges_of_6to4_are_exact() {
        // 2001:ffff:... and 2003:: are not 6to4: they keep the /56 rule.
        assert!(network_of("2001:ffff::1").is_some());
        assert!(network_of("2003::1").is_some());
        let first = network_of("2003:0:0:100::1");
        let second = network_of("2003:0:0:1ff::1");
        assert_eq!(first, second);
    }

    #[test]
    fn the_reserved_ipv4_ranges_carry_no_network_hash() {
        for address in [
            "255.255.255.255",
            "240.0.0.0",
            "247.1.2.3",
            "250.250.250.250",
            "198.18.0.0",
            "198.18.5.5",
            "198.19.255.255",
            "0.0.0.1",
            "0.1.2.3",
            "0.255.255.255",
            "::ffff:255.255.255.255",
            "::ffff:240.0.0.1",
            "::ffff:198.18.0.1",
            "::ffff:0.1.2.3",
        ] {
            let hashed = hash_signals(&key_a(), &raw(Some(address), None, None, None));
            assert!(hashed.network.is_none(), "{}", address);
            assert!(
                hashed.notes.contains(&Note::IpNotInformative),
                "{}",
                address
            );
        }
        for address in ["198.17.255.255", "198.20.0.0", "1.0.0.0", "223.255.255.255"] {
            // 223.255.255.255 is the last unicast address, not multicast.
            assert!(network_of(address).is_some(), "{}", address);
        }
    }

    // F12: no timestamp in the extension Debug

    #[test]
    fn the_extension_debug_never_prints_the_until() {
        // Probe p9, last assertion: the Debug output contained 1234567890.
        let shown = format!("{:?}", Extension::new(1_234_567_890, "owner_review", true));
        assert!(!shown.contains("1234567890"), "{}", shown);
        assert!(!shown.contains("until"), "{}", shown);
        assert!(shown.contains("by_owner: true"), "{}", shown);
        assert!(shown.contains("reason_len: 12"), "{}", shown);
        let shown = format!("{:?}", Extension::new(i64::MIN, "owner_review", false));
        assert!(!shown.contains(&i64::MIN.to_string()), "{}", shown);
    }

    // ---- seeded sweep ----

    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 33
        }
    }

    #[test]
    fn the_seeded_sweep_holds_every_invariant() {
        let key_a = key_a();
        let key_b = key_b();
        let key_a_v7 = key_a_v7();
        let settings = defaults();
        let mut rng = Lcg(0x414C_5453);

        for _ in 0..20_000 {
            let third = (rng.next() % 256) as u16;
            let last = (rng.next() % 256) as u16;
            let first = "93.184";
            let base = format!("{}.{}.{}", first, third, last);
            let same = format!("{}.{}.{}", first, third, (last + 1) % 256);
            let other = format!("{}.{}.{}", first, (third + 1) % 256, last);

            let signals = raw(
                Some(&base),
                Some(64512),
                Some(UA_CHROME_WINDOWS),
                Some("d1gital-signal-001"),
            );
            let hashed = hash_signals(&key_a, &signals);
            let again = hash_signals(&key_a, &signals);
            assert_eq!(hashed, again, "hashing must be deterministic");

            let same_network = hash_signals(&key_a, &raw(Some(&same), None, None, None));
            let other_network = hash_signals(&key_a, &raw(Some(&other), None, None, None));
            assert_eq!(
                hashed.network, same_network.network,
                "one /24 must hash alike"
            );
            assert_ne!(
                hashed.network, other_network.network,
                "two /24 must hash differently"
            );

            // The same rule for IPv6: bit 57 is outside the /56 and keeps the
            // network, bit 56 is inside it and breaks the network.
            let mut octets = [0u8; 16];
            for byte in octets.iter_mut() {
                *byte = rng.next() as u8;
            }
            octets[0] = 0x20 | (rng.next() % 0x20) as u8;
            // 0x03.. keeps the address off 2002::/16, which maps to its IPv4 /24 (F10).
            octets[1] = 0x03 + (rng.next() % 249) as u8;
            let mut host_bit = octets;
            host_bit[7] |= 0x80;
            let mut prefix_bit = octets;
            prefix_bit[6] ^= 0x01;
            let base6 = Ipv6Addr::from(octets).to_string();
            let host6 = Ipv6Addr::from(host_bit).to_string();
            let prefix6 = Ipv6Addr::from(prefix_bit).to_string();
            let hashed6 = hash_signals(&key_a, &raw(Some(&base6), None, None, None));
            let host6_hashed = hash_signals(&key_a, &raw(Some(&host6), None, None, None));
            let prefix6_hashed = hash_signals(&key_a, &raw(Some(&prefix6), None, None, None));
            assert!(
                hashed6.network.is_some(),
                "{} must carry a network hash",
                base6
            );
            assert_eq!(
                hashed6.network, host6_hashed.network,
                "bit 57 stays inside the /56: {}",
                base6
            );
            assert_ne!(
                hashed6.network, prefix6_hashed.network,
                "bit 56 breaks the /56: {}",
                base6
            );

            let other_key = hash_signals(&key_b, &signals);
            let other_version = hash_signals(&key_a_v7, &signals);
            assert_ne!(hashed.network, other_key.network);
            assert_ne!(hashed.asn_ua, other_key.asn_ua);
            assert_ne!(hashed.device, other_key.device);
            assert_ne!(hashed.network, other_version.network);
            assert_ne!(hashed.asn_ua, other_version.asn_ua);
            assert_ne!(hashed.device, other_version.device);

            for private in [
                "10.0.0.1",
                "127.0.0.1",
                "192.168.1.1",
                "172.16.0.1",
                "169.254.1.1",
                "100.64.0.1",
                "::1",
                "fe80::1",
                "fc00::1",
                "2001:db8::1",
            ] {
                let hashed = hash_signals(&key_a, &raw(Some(private), None, None, None));
                assert!(hashed.network.is_none(), "{} must carry no hash", private);
            }

            let at = (rng.next() % 2_000_000_000) as i64;
            let later = at + (rng.next() % 100_000) as i64;
            let earlier = at - (rng.next() % 100_000) as i64;
            let states = [
                MemberState::Left { at },
                MemberState::Banned { at },
                MemberState::BanLifted { at },
            ];
            let later_states = [
                MemberState::Left { at: later },
                MemberState::Banned { at: later },
                MemberState::BanLifted { at: later },
            ];
            let earlier_states = [
                MemberState::Left { at: earlier },
                MemberState::Banned { at: earlier },
                MemberState::BanLifted { at: earlier },
            ];
            for ((state, moved_state), earlier_state) in states
                .iter()
                .zip(later_states.iter())
                .zip(earlier_states.iter())
            {
                let early = expiry(&settings, state, None).expect("expiry");
                let again = expiry(&settings, state, None).expect("expiry");
                assert_eq!(early, again, "the expiry must be deterministic");
                let moved = expiry(&settings, moved_state, None).expect("expiry");
                assert!(moved >= early, "the expiry must move with the event time");
                let earlier_expiry = expiry(&settings, earlier_state, None).expect("expiry");
                assert!(
                    early >= earlier_expiry,
                    "the expiry must move with the event time"
                );

                let extension = Extension::new(later, "owner_review", true);
                let extended = expiry(&settings, state, Some(&extension)).expect("expiry");
                assert!(extended >= early, "an extension must never shorten");

                // is_due is monotone in now: once due, always due.
                let mut now = early - 2;
                let mut was_due = is_due(Some(early), now);
                for _ in 0..5 {
                    now += 1;
                    let is_now_due = is_due(Some(early), now);
                    assert!(!was_due || is_now_due, "due must stay due");
                    was_due = is_now_due;
                }
                assert!(is_due(Some(early), early + 1));
                assert!(!is_due(Some(early), early));
            }
        }
    }
}
