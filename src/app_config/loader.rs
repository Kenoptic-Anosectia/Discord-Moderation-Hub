//! Pure loader for the server config file (`config.toml`).
//!
//! The owner's rule: `.env` holds only secrets, every other setting lives in a git-ignored
//! `config.toml`. This module flattens that TOML text into the `key -> string` shape the
//! feature parsers already read through a lookup closure, and layers it over the
//! environment. It performs no I/O: the caller passes the text and the environment lookup.

use std::collections::BTreeMap;
use std::fmt;

/// Largest accepted config text, in bytes.
pub const MAX_TEXT_BYTES: usize = 256 * 1024;
/// Largest accepted number of keys.
pub const MAX_KEYS: usize = 1_000;
/// Longest accepted key, in characters.
pub const MAX_KEY_CHARS: usize = 64;
/// Longest accepted string value, in characters.
pub const MAX_VALUE_CHARS: usize = 8_192;
/// Largest accepted array length.
pub const MAX_ARRAY_LEN: usize = 1_000;
/// Bootstrap key: always read from the environment, never from the file.
pub const KEY_CONFIG_PATH: &str = "CONFIG_PATH";

/// Stable, value-free failure codes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    ParseError,
    DuplicateKey,
    UnsupportedValue,
    TooLarge,
    BadKey,
    SecretInConfig,
}

impl ErrorCode {
    /// The stable code written to logs.
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::ParseError => "parse_error",
            ErrorCode::DuplicateKey => "duplicate_key",
            ErrorCode::UnsupportedValue => "unsupported_value",
            ErrorCode::TooLarge => "too_large",
            ErrorCode::BadKey => "bad_key",
            ErrorCode::SecretInConfig => "secret_in_config",
        }
    }
}

impl fmt::Debug for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A refusal. `Display` may name a key; `Debug` never does.
#[derive(Clone, PartialEq, Eq)]
pub struct ConfigError {
    code: ErrorCode,
    key: Option<String>,
    line: Option<usize>,
}

impl ConfigError {
    pub fn code(&self) -> ErrorCode {
        self.code
    }
    pub fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }
    pub fn line(&self) -> Option<usize> {
        self.line
    }
}

impl fmt::Debug for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ConfigError {{ code: {}, line: {:?} }}",
            self.code.as_str(),
            self.line
        )
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code.as_str())?;
        match &self.key {
            Some(key) => write!(f, " (key {key})"),
            None => Ok(()),
        }
    }
}

impl std::error::Error for ConfigError {}

/// A parsed, flattened config file.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ConfigFile {
    entries: BTreeMap<String, String>,
}

impl fmt::Debug for ConfigFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ConfigFile {{ keys: {} }}", self.entries.len())
    }
}

const SECRET_SUFFIXES: [&str; 6] = [
    "_TOKEN",
    "_SECRET",
    "_PASSWORD",
    "_PRIVATE_KEY",
    "_API_KEY",
    "_CREDENTIAL",
];

/// True for a key that holds a secret and so never belongs in the config file.
///
/// Case sensitive on purpose: only the upper-case env-style names are valid keys.
pub fn is_secret_key(key: &str) -> bool {
    key == "DISCORD_TOKEN" || SECRET_SUFFIXES.iter().any(|s| key.ends_with(s))
}

/// A valid key is `[A-Z][A-Z0-9_]*`, at most [`MAX_KEY_CHARS`] long.
fn is_valid_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    let first_ok = bytes.first().is_some_and(u8::is_ascii_uppercase);
    first_ok
        && bytes.len() <= MAX_KEY_CHARS
        && bytes
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
}

fn fail(code: ErrorCode, key: Option<&str>) -> ConfigError {
    // A key is only ever named when it has the plain upper-case shape, so it cannot
    // smuggle a value or a path into a message.
    ConfigError {
        code,
        key: key.filter(|k| is_valid_key(k)).map(str::to_string),
        line: None,
    }
}

fn parse_failure(text: &str, e: &toml::de::Error) -> ConfigError {
    // toml reports a repeated key inside one table as a syntax error; report it as the
    // stable duplicate code and name the key from its span (only if it has a valid shape).
    if e.message().starts_with("duplicate key") {
        let key = e.span().and_then(|span| text.get(span));
        return fail(ErrorCode::DuplicateKey, key);
    }
    let line = e.span().map(|span| {
        text.bytes()
            .take(span.start)
            .filter(|b| *b == b'\n')
            .count()
            + 1
    });
    ConfigError {
        code: ErrorCode::ParseError,
        key: None,
        line,
    }
}

fn convert(key: &str, value: &toml::Value) -> Result<String, ConfigError> {
    use toml::Value;
    let too_large = || fail(ErrorCode::TooLarge, Some(key));
    let unsupported = || fail(ErrorCode::UnsupportedValue, Some(key));
    let check_len = |s: &str| {
        if s.chars().take(MAX_VALUE_CHARS + 1).count() > MAX_VALUE_CHARS {
            Err(too_large())
        } else {
            Ok(())
        }
    };
    match value {
        Value::String(s) => {
            check_len(s)?;
            Ok(s.clone())
        }
        Value::Integer(i) => Ok(i.to_string()),
        Value::Boolean(b) => Ok(b.to_string()),
        Value::Array(items) => {
            if items.len() > MAX_ARRAY_LEN {
                return Err(too_large());
            }
            let mut parts = Vec::with_capacity(items.len());
            let mut strings: Option<bool> = None; // all strings, or all integers
            for item in items {
                let (is_string, text) = match item {
                    Value::String(s) => {
                        check_len(s)?;
                        (true, s.clone())
                    }
                    Value::Integer(i) => (false, i.to_string()),
                    _ => return Err(unsupported()),
                };
                if *strings.get_or_insert(is_string) != is_string {
                    return Err(unsupported());
                }
                parts.push(text);
            }
            Ok(parts.join(","))
        }
        _ => Err(unsupported()),
    }
}

impl ConfigFile {
    /// No file: every lookup falls through to the environment.
    pub fn empty() -> ConfigFile {
        ConfigFile::default()
    }

    /// Parse and flatten `text`. Top-level keys and keys inside `[section]` tables are
    /// treated alike (the section name is ignored); a key may appear only once overall.
    pub fn parse(text: &str) -> Result<ConfigFile, ConfigError> {
        if text.len() > MAX_TEXT_BYTES {
            return Err(fail(ErrorCode::TooLarge, None));
        }
        let table: toml::Table = text.parse().map_err(|e| parse_failure(text, &e))?;

        let mut found: Vec<(&str, &toml::Value)> = Vec::new();
        for (name, value) in &table {
            match value {
                toml::Value::Table(section) => {
                    for (key, inner) in section {
                        if matches!(inner, toml::Value::Table(_)) {
                            return Err(fail(ErrorCode::UnsupportedValue, Some(key)));
                        }
                        found.push((key, inner));
                    }
                }
                _ => found.push((name, value)),
            }
            if found.len() > MAX_KEYS {
                return Err(fail(ErrorCode::TooLarge, None));
            }
        }

        if found.iter().any(|(key, _)| !is_valid_key(key)) {
            return Err(fail(ErrorCode::BadKey, None));
        }
        if let Some((key, _)) = found.iter().find(|(key, _)| is_secret_key(key)) {
            return Err(fail(ErrorCode::SecretInConfig, Some(key)));
        }
        let mut entries = BTreeMap::new();
        for (key, value) in found {
            let converted = convert(key, value)?;
            if entries.insert(key.to_string(), converted).is_some() {
                return Err(fail(ErrorCode::DuplicateKey, Some(key)));
            }
        }
        Ok(ConfigFile { entries })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The flattened value of `key`, if the file holds it.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(String::as_str)
    }

    /// Sorted keys present in the file but absent from `known` (probable typos).
    pub fn unknown_keys(&self, known: &[&str]) -> Vec<String> {
        self.entries
            .keys()
            .filter(|k| !known.contains(&k.as_str()))
            .cloned()
            .collect()
    }

    /// Sorted names of non-secret known keys that are set in the environment: the owner
    /// should move these into `config.toml` and remove them from `.env`. Names only,
    /// never values. `CONFIG_PATH` is bootstrap and stays in the environment.
    pub fn env_keys_to_move(&self, env_keys: &[String], known: &[&str]) -> Vec<String> {
        let mut out: Vec<String> = env_keys
            .iter()
            .filter(|k| known.contains(&k.as_str()))
            .filter(|k| !is_secret_key(k) && k.as_str() != KEY_CONFIG_PATH)
            .cloned()
            .collect();
        out.sort();
        out.dedup();
        out
    }
}

/// The combined lookup: config file first, then the environment, then the caller's default.
///
/// A key present in the file wins even when its value is the empty string (an empty
/// value deliberately overrides the environment). Secret keys and `CONFIG_PATH` are read
/// from the environment only.
pub struct Layered<'a> {
    pub file: Option<&'a ConfigFile>,
    pub env: &'a dyn Fn(&str) -> Option<String>,
}

impl Layered<'_> {
    pub fn get(&self, key: &str) -> Option<String> {
        if is_secret_key(key) || key == KEY_CONFIG_PATH {
            return (self.env)(key);
        }
        match self.file.and_then(|f| f.get(key)) {
            Some(v) => Some(v.to_string()),
            None => (self.env)(key),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SENTINEL: &str = "hunter2-SENTINEL";
    const PATH_SENTINEL: &str = "C:/private/SENTINEL-path";

    fn ok(text: &str) -> ConfigFile {
        ConfigFile::parse(text).expect("valid config")
    }

    fn err(text: &str) -> ConfigError {
        ConfigFile::parse(text).expect_err("must be refused")
    }

    fn code_of(text: &str) -> &'static str {
        err(text).code().as_str()
    }

    #[test]
    fn conversion_table_uses_literal_strings() {
        let text = concat!(
            "S = \"abc def\"\n",
            "EMPTY = \"\"\n",
            "N = 42\n",
            "NEG = -7\n",
            "MIN = -9223372036854775808\n",
            "MAX = 9223372036854775807\n",
            "T = true\n",
            "F = false\n",
            "ARR_I = [1, 2, 3]\n",
            "ARR_S = [\"a\", \"b c\", \"\"]\n",
            "ARR_EMPTY = []\n",
        );
        let f = ok(text);
        assert_eq!(f.len(), 11);
        assert_eq!(f.get("S"), Some("abc def"));
        assert_eq!(f.get("EMPTY"), Some(""));
        assert_eq!(f.get("N"), Some("42"));
        assert_eq!(f.get("NEG"), Some("-7"));
        assert_eq!(f.get("MIN"), Some("-9223372036854775808"));
        assert_eq!(f.get("MAX"), Some("9223372036854775807"));
        assert_eq!(f.get("T"), Some("true"));
        assert_eq!(f.get("F"), Some("false"));
        assert_eq!(f.get("ARR_I"), Some("1,2,3"));
        assert_eq!(f.get("ARR_S"), Some("a,b c,"));
        assert_eq!(f.get("ARR_EMPTY"), Some(""));
        assert_eq!(f.get("MISSING"), None);
    }

    #[test]
    fn sections_are_flattened_and_their_names_ignored() {
        let f = ok("TOP = 1\n[flash]\nFLASH_MODE = \"on\"\n[join]\nJOIN_ROLE_IDS = [1, 2]\n");
        assert_eq!(f.get("TOP"), Some("1"));
        assert_eq!(f.get("FLASH_MODE"), Some("on"));
        assert_eq!(f.get("JOIN_ROLE_IDS"), Some("1,2"));
        assert_eq!(f.get("flash"), None);
        assert_eq!(f.len(), 3);
    }

    #[test]
    fn unsupported_values_are_refused_and_name_the_key() {
        let cases = [
            "K = 1.5\n",
            "K = 1979-05-27T07:32:00Z\n",
            "K = 07:32:00\n",
            "K = [[1], [2]]\n",
            "K = [1, \"a\"]\n",
            "K = [true, false]\n",
            "K = [1.5]\n",
            "K = [{ X = 1 }]\n",
            "[s]\nK = { X = 1 }\n",
            "[s.t]\nX = 1\n",
            "[[S]]\nK = 1\n",
        ];
        for text in cases {
            let e = err(text);
            assert_eq!(e.code(), ErrorCode::UnsupportedValue, "{text:?}");
            if !text.contains("[s.t]") && !text.contains("[[S]]") {
                assert_eq!(e.key(), Some("K"), "{text:?}");
                assert!(e.to_string().contains('K'));
            }
        }
    }

    #[test]
    fn a_key_twice_anywhere_is_a_duplicate_naming_the_key() {
        for text in [
            "A = 1\n[s]\nA = 2\n",
            "[a]\nX = 1\n[b]\nX = 2\n",
            "A = 1\nA = 2\n",
            "[a]\nX = 1\nX = 2\n",
        ] {
            let e = err(text);
            assert_eq!(e.code(), ErrorCode::DuplicateKey, "{text:?}");
            assert!(e.to_string().contains(e.key().expect("named")), "{text:?}");
        }
        assert_eq!(err("A = 1\n[s]\nA = 2\n").key(), Some("A"));
        assert_eq!(err("A = 1\nA = 2\n").key(), Some("A"));
    }

    #[test]
    fn a_malformed_key_never_reaches_the_message() {
        for text in [
            "\"C:/private/SENTINEL-path\" = 1\n\"C:/private/SENTINEL-path\" = 2\n",
            "'hunter2-SENTINEL' = 1\n'hunter2-SENTINEL' = 2\n",
            "\"A B C\" = 1\n\"A B C\" = 2\n",
        ] {
            let e = err(text);
            assert_eq!(e.code(), ErrorCode::DuplicateKey, "{text:?}");
            let shown = format!("{e} | {e:?}");
            for fragment in ["SENTINEL", "C:/private", "hunter2", "A B C"] {
                assert!(!shown.contains(fragment), "malformed key leaked: {shown}");
            }
            assert_eq!(e.key(), None, "{text:?}");
        }
    }

    fn doc_with_padding(total: usize) -> String {
        let head = "A = 1\n#";
        format!("{head}{}", "x".repeat(total - head.len()))
    }

    #[test]
    fn text_size_limit_is_exact() {
        assert!(ConfigFile::parse(&doc_with_padding(262_144)).is_ok());
        let e = err(&doc_with_padding(262_145));
        assert_eq!(e.code(), ErrorCode::TooLarge);
    }

    #[test]
    fn key_count_limit_is_exact() {
        let many = |n: usize| (0..n).map(|i| format!("K{i} = 1\n")).collect::<String>();
        assert_eq!(ok(&many(1_000)).len(), 1_000);
        assert_eq!(err(&many(1_001)).code(), ErrorCode::TooLarge);
    }

    #[test]
    fn key_shape_and_length_limits() {
        let k64 = format!("A{}", "B".repeat(63));
        let k65 = format!("A{}", "B".repeat(64));
        assert_eq!(ok(&format!("{k64} = 1\n")).get(&k64), Some("1"));
        assert_eq!(code_of(&format!("{k65} = 1\n")), "bad_key");
        for text in [
            "1A = 1\n",
            "_A = 1\n",
            "a = 1\n",
            "Abc = 1\n",
            "A-B = 1\n",
            "\"\" = 1\n",
            "\"A B\" = 1\n",
            "\"É\" = 1\n",
            "discord_token = \"x\"\n",
        ] {
            assert_eq!(code_of(text), "bad_key", "{text:?}");
        }
        assert!(ConfigFile::parse("A1_B2 = 1\n").is_ok());
    }

    #[test]
    fn string_length_limit_counts_chars_and_is_exact() {
        let s = |n: usize| format!("K = \"{}\"\n", "é".repeat(n));
        assert_eq!(
            ok(&s(8_192)).get("K").map(|v| v.chars().count()),
            Some(8192)
        );
        assert_eq!(err(&s(8_193)).code(), ErrorCode::TooLarge);
        let in_array = format!("K = [\"{}\"]\n", "x".repeat(8_193));
        assert_eq!(code_of(&in_array), "too_large");
    }

    #[test]
    fn array_length_limit_is_exact() {
        let arr = |n: usize| format!("K = [{}]\n", vec!["1"; n].join(","));
        assert_eq!(ok(&arr(1_000)).get("K").map(str::len), Some(1999));
        assert_eq!(err(&arr(1_001)).code(), ErrorCode::TooLarge);
    }

    #[test]
    fn secret_key_table() {
        let secrets = [
            "DISCORD_TOKEN",
            "BOT_TOKEN",
            "X_SECRET",
            "X_PASSWORD",
            "X_PRIVATE_KEY",
            "X_API_KEY",
            "X_CREDENTIAL",
            "_TOKEN",
        ];
        for k in secrets {
            assert!(is_secret_key(k), "{k}");
        }
        for k in [
            "TOKEN",
            "TOKEN_COUNT",
            "DISCORD_TOKEN_X",
            "FLASH_MODE",
            "API_KEY_X",
            "discord_token",
            "x_token",
            "X_Secret",
            "",
        ] {
            assert!(!is_secret_key(k), "{k}");
        }
        for k in [
            "DISCORD_TOKEN",
            "X_SECRET",
            "X_PASSWORD",
            "X_PRIVATE_KEY",
            "X_API_KEY",
        ] {
            let e = err(&format!("OK_KEY = 1\n{k} = \"{SENTINEL}\"\n"));
            assert_eq!(e.code(), ErrorCode::SecretInConfig, "{k}");
            assert_eq!(e.key(), Some(k));
            assert!(!e.to_string().contains(SENTINEL));
        }
        let e = err(&format!("[s]\nX_CREDENTIAL = \"{SENTINEL}\"\n"));
        assert_eq!(e.code(), ErrorCode::SecretInConfig);
        assert_eq!(code_of("discord_token = \"x\"\n"), "bad_key");
    }

    #[test]
    fn secret_wins_over_other_problems_in_the_same_file() {
        let e = err("A = 1.5\nDISCORD_TOKEN = \"x\"\n");
        assert_eq!(e.code(), ErrorCode::SecretInConfig);
    }

    #[test]
    fn unknown_keys_are_sorted_and_use_the_callers_list() {
        let f = ok("ZED = 1\nFLASH_MODE = 1\nALPHA = 1\nMID = 1\n");
        assert_eq!(
            f.unknown_keys(&["FLASH_MODE", "OTHER"]),
            vec!["ALPHA", "MID", "ZED"]
        );
        assert!(f
            .unknown_keys(&["ZED", "FLASH_MODE", "ALPHA", "MID"])
            .is_empty());
        assert_eq!(f.unknown_keys(&[]).len(), 4);
        assert!(ConfigFile::empty().unknown_keys(&[]).is_empty());
    }

    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_string())
        }
    }

    #[test]
    fn layered_precedence_table() {
        let f = ok("ONLY_FILE = \"f\"\nBOTH = \"file\"\nBLANK = \"\"\nZERO = 0\n");
        let env = env_of(&[
            ("ONLY_ENV", "e"),
            ("BOTH", "env"),
            ("BLANK", "env"),
            ("ZERO", "9"),
            ("CONFIG_PATH", "from-env.toml"),
        ]);
        let l = Layered {
            file: Some(&f),
            env: &env,
        };
        assert_eq!(l.get("ONLY_FILE"), Some("f".to_string()));
        assert_eq!(l.get("ONLY_ENV"), Some("e".to_string()));
        assert_eq!(l.get("BOTH"), Some("file".to_string()));
        assert_eq!(l.get("BLANK"), Some(String::new()));
        assert_eq!(l.get("ZERO"), Some("0".to_string()));
        assert_eq!(l.get("NEITHER"), None);
        assert_eq!(l.get("CONFIG_PATH"), Some("from-env.toml".to_string()));
    }

    #[test]
    fn layered_without_a_file_is_the_environment_exactly() {
        let env = env_of(&[("A", "1"), ("B", ""), ("DISCORD_TOKEN", "t")]);
        let none = Layered {
            file: None,
            env: &env,
        };
        let empty = ConfigFile::empty();
        let with_empty = Layered {
            file: Some(&empty),
            env: &env,
        };
        for k in ["A", "B", "C", "DISCORD_TOKEN"] {
            assert_eq!(none.get(k), env(k));
            assert_eq!(with_empty.get(k), env(k));
        }
    }

    #[test]
    fn secrets_and_config_path_never_come_from_the_file() {
        // Build a file that bypasses the guard, to prove the lookup is a second barrier.
        let mut f = ConfigFile::empty();
        for (k, v) in [
            ("DISCORD_TOKEN", "file"),
            ("X_API_KEY", "file"),
            ("CONFIG_PATH", "file.toml"),
        ] {
            f.entries.insert(k.to_string(), v.to_string());
        }
        let none = |_: &str| None;
        let l = Layered {
            file: Some(&f),
            env: &none,
        };
        assert_eq!(l.get("DISCORD_TOKEN"), None);
        assert_eq!(l.get("X_API_KEY"), None);
        assert_eq!(l.get("CONFIG_PATH"), None);
        let env = env_of(&[("DISCORD_TOKEN", "env"), ("CONFIG_PATH", "env.toml")]);
        let l = Layered {
            file: Some(&f),
            env: &env,
        };
        assert_eq!(l.get("DISCORD_TOKEN"), Some("env".to_string()));
        assert_eq!(l.get("CONFIG_PATH"), Some("env.toml".to_string()));
        assert_eq!(l.get("X_API_KEY"), None);
    }

    #[test]
    fn env_report_lists_non_secret_known_keys_sorted_without_values() {
        let f = ConfigFile::empty();
        let known = [
            "FLASH_MODE",
            "JOIN_ROLE_IDS",
            "ZED",
            "X_TOKEN",
            "CONFIG_PATH",
            "UNSET",
        ];
        let set: Vec<String> = [
            "ZED",
            "PATH",
            "FLASH_MODE",
            "X_TOKEN",
            "CONFIG_PATH",
            "FLASH_MODE",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        assert_eq!(f.env_keys_to_move(&set, &known), vec!["FLASH_MODE", "ZED"]);
        assert!(f.env_keys_to_move(&[], &known).is_empty());
        assert!(f.env_keys_to_move(&set, &[]).is_empty());
    }

    #[test]
    fn errors_and_debug_never_carry_values_or_paths() {
        let long = "x".repeat(MAX_VALUE_CHARS + 1);
        let inputs = vec![
            format!("DISCORD_TOKEN = \"{SENTINEL}\"\n"),
            format!("K = \"{SENTINEL}\n"),
            format!("K = {SENTINEL} {PATH_SENTINEL}\n"),
            format!("K = [1, \"{SENTINEL}\"]\n"),
            format!("K = \"{SENTINEL}{long}\"\n"),
            format!("{SENTINEL} = \"{PATH_SENTINEL}\"\n"),
            format!("K = 1.5 # {SENTINEL}\nK2 = \"{PATH_SENTINEL}\"\n"),
            format!("A = \"{SENTINEL}\"\nA = \"{PATH_SENTINEL}\"\n"),
            format!("A = \"{SENTINEL}\"\n[s]\nA = \"{PATH_SENTINEL}\"\n"),
            format!("[s]\nA = {{ B = \"{SENTINEL}\" }}\n"),
        ];
        for text in inputs {
            let e = err(&text);
            for shown in [format!("{e}"), format!("{e:?}")] {
                assert!(!shown.contains("SENTINEL"), "{shown}");
                assert!(!shown.contains("hunter2"), "{shown}");
            }
            assert!(!format!("{e:?}").contains("A\""));
        }
        let f = ok(&format!("KEYNAME_ONE = \"{SENTINEL}\"\nKEYNAME_TWO = 2\n"));
        let dbg = format!("{f:?}");
        assert!(
            !dbg.contains("SENTINEL") && !dbg.contains("KEYNAME"),
            "{dbg}"
        );
        assert!(dbg.contains('2'));
        let e = err("DISCORD_TOKEN = \"x\"\n");
        assert!(!format!("{e:?}").contains("DISCORD"));
        assert!(e.to_string().contains("DISCORD_TOKEN"));
    }

    #[test]
    fn parse_error_carries_only_a_line_number() {
        let e = err("A = 1\nB = = 2\n");
        assert_eq!(e.code(), ErrorCode::ParseError);
        assert_eq!(e.key(), None);
        assert_eq!(e.line(), Some(2));
    }

    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 33
        }
    }

    #[test]
    fn deterministic_and_total_on_hostile_input() {
        let mut inputs: Vec<String> = vec![
            String::new(),
            "\u{0}\u{1}\u{ff}".to_string(),
            "[".repeat(100_000),
            "A = ".to_string() + &"[".repeat(100_000),
            "a.".repeat(50_000),
            "[a.b.c.d.e.f.g.h]\nA = 1\n".to_string(),
            "A = -9223372036854775808\n".to_string(),
            "A = -9223372036854775809\n".to_string(),
            "A = 99999999999999999999\n".to_string(),
            "x".repeat(10 * 1024 * 1024),
            "\r\n\r\n#\r\nA=1\r\n".to_string(),
        ];
        inputs.push(format!("{}A = 1\n", "[a]\n[a.b]\n".repeat(1000)));
        for text in &inputs {
            let first = ConfigFile::parse(text);
            assert_eq!(first, ConfigFile::parse(text));
        }
        assert_eq!(
            ok("A = -9223372036854775808\n").get("A"),
            Some("-9223372036854775808")
        );
        assert_eq!(code_of("A = -9223372036854775809\n"), "parse_error");
    }

    #[test]
    fn seeded_fuzz_never_panics() {
        let mut rng = Lcg(0x05ee_dcf2);
        for _ in 0..2_500 {
            let len = (rng.next() % 300) as usize;
            let bytes: Vec<u8> = (0..len).map(|_| (rng.next() & 0xff) as u8).collect();
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let _ = ConfigFile::parse(&text);
        }
        let seed = "A = 1\nB = \"x\"\n[s]\nC = [1, 2]\nD = true\nX_TOKEN = \"t\"\nE = [\"a\"]\n";
        let alphabet = b"[]=\"'#.,\n\r\\ -0aZ_{}";
        for _ in 0..2_500 {
            let mut doc = seed.as_bytes().to_vec();
            for _ in 0..=(rng.next() % 6) {
                if doc.is_empty() {
                    break;
                }
                let at = (rng.next() as usize) % doc.len();
                match rng.next() % 4 {
                    0 => doc[at] = alphabet[(rng.next() as usize) % alphabet.len()],
                    1 => doc.insert(at, alphabet[(rng.next() as usize) % alphabet.len()]),
                    2 => {
                        doc.remove(at);
                    }
                    _ => doc.truncate(at),
                }
            }
            let text = String::from_utf8_lossy(&doc).into_owned();
            if let Ok(f) = ConfigFile::parse(&text) {
                let l = Layered {
                    file: Some(&f),
                    env: &|_| None,
                };
                for k in ["A", "B", "C", "D", "E"] {
                    let _ = l.get(k);
                }
                let _ = f.unknown_keys(&["A"]);
            }
        }
    }
}
