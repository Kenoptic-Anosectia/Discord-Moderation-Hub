use std::collections::BTreeSet;

use super::keys::KNOWN_KEYS;
use super::loader::{is_secret_key, ConfigFile};

const CONFIG: &str = include_str!("../../config.example.toml");
const DOTENV: &str = include_str!("../../.env.example");

fn key_char(c: char) -> bool {
    c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'
}

// Line-by-line equivalent of ^#\s*([A-Z][A-Z0-9_]*)\s*=, without a new dependency.
fn documented_assignment(line: &str) -> Option<(&str, &str)> {
    let assignment = line.strip_prefix('#')?.trim_start();
    let (key, _) = assignment.split_once('=')?;
    let key = key.trim_end();
    (key.starts_with(|c: char| c.is_ascii_uppercase()) && key.chars().all(key_char))
        .then_some((key, assignment))
}

fn assignments() -> impl Iterator<Item = (&'static str, &'static str)> {
    CONFIG.lines().filter_map(documented_assignment)
}

#[test]
fn documented_keys_match_inventory() {
    let known: BTreeSet<_> = KNOWN_KEYS.iter().copied().collect();
    let documented: BTreeSet<_> = assignments().map(|(key, _)| key).collect();
    let missing: Vec<_> = known.difference(&documented).copied().collect();
    let extra: Vec<_> = documented.difference(&known).copied().collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "missing keys: {missing:?}; extra keys: {extra:?}"
    );
    assert_eq!(assignments().count(), known.len(), "duplicate example key");
}

#[test]
fn uncommented_example_parses_without_unknown_keys() {
    let uncommented: String = CONFIG
        .lines()
        .map(|line| documented_assignment(line).map_or(line, |(_, assignment)| assignment))
        .flat_map(|line| [line, "\n"])
        .collect();
    let parsed = ConfigFile::parse(&uncommented).expect("uncommented example must parse");
    assert_eq!(parsed.unknown_keys(KNOWN_KEYS), Vec::<String>::new());
    assert_eq!(parsed.len(), KNOWN_KEYS.len());
    for (key, assignment) in assignments() {
        let (_, value) = assignment.split_once('=').expect("documented assignment");
        let value = value.trim();
        assert!(
            value.starts_with('"') && value.ends_with('"'),
            "example value must be double-quoted for {key}"
        );
        assert!(parsed.get(key).is_some(), "example did not parse key {key}");
    }
}

#[test]
fn examples_omit_nonpublic_secrets_and_toml_omits_bootstrap() {
    let dotenv_comments = DOTENV
        .lines()
        .filter(|line| line.trim_start().starts_with('#'));
    assert!(
        !CONFIG
            .lines()
            .chain(dotenv_comments)
            .flat_map(|line| line.split(|c| !key_char(c)))
            .any(is_secret_key),
        "a public example documents a secret key outside the token assignment"
    );
    assert!(
        !CONFIG.lines().any(|line| {
            let line = line.trim_start().trim_start_matches('#').trim_start();
            line.split_once('=')
                .is_some_and(|(key, _)| key.trim().trim_matches(['\'', '"']) == "CONFIG_PATH")
        }),
        "the TOML example assigns the bootstrap key"
    );
}

fn only_placeholder_ids(text: &str) -> bool {
    text.split(|c: char| !c.is_ascii_digit())
        .all(|digits| digits.len() < 17 || digits == "123456789012345678")
}

#[test]
fn public_examples_only_use_the_placeholder_id() {
    for (file, text) in [("config.example.toml", CONFIG), (".env.example", DOTENV)] {
        assert!(only_placeholder_ids(text), "unexpected ID in {file}");
    }
}

fn has_private_locator(text: &str) -> bool {
    if text.contains('@')
        || text.to_ascii_lowercase().contains("http")
        || text
            .as_bytes()
            .windows(3)
            .any(|w| w[0].is_ascii_alphabetic() && w[1] == b':' && matches!(w[2], b'/' | b'\\'))
    {
        return true;
    }
    // Reject dotted host/IP shapes; explicitly allow only known public filenames.
    text.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')))
        .map(|word| word.trim_matches('.'))
        .any(|word| {
            let public_filename = matches!(
                word,
                "config.toml"
                    | "config.example.toml"
                    | "TICKET-CREATION.md"
                    | "core.sqlite"
                    | "reaction_roles.sqlite"
                    | "tickets.sqlite"
            );
            !public_filename
                && (word.eq_ignore_ascii_case("localhost")
                    || word.split_once('.').is_some_and(|(left, right)| {
                        left.bytes().any(|b| b.is_ascii_alphanumeric())
                            && right.bytes().any(|b| b.is_ascii_alphanumeric())
                    }))
        })
}

#[test]
fn public_examples_have_no_private_locators() {
    for (file, text) in [("config.example.toml", CONFIG), (".env.example", DOTENV)] {
        assert!(!has_private_locator(text), "unexpected locator in {file}");
    }
}

#[test]
fn dotenv_example_has_only_the_token_assignment() {
    let lines: Vec<_> = DOTENV
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    assert!(
        lines == ["DISCORD_TOKEN=your_bot_token_here"],
        "expected exactly the public token assignment in .env.example"
    );
}

#[test]
fn unchanged_toml_example_parses_empty() {
    assert_eq!(
        ConfigFile::parse(CONFIG).expect("unchanged example must parse"),
        ConfigFile::empty()
    );
}

#[test]
fn public_guard_boundaries_and_seeded_comment_sweep() {
    assert!(only_placeholder_ids("1234567890123456"));
    assert!(only_placeholder_ids("123456789012345678"));
    for digits in [
        "12345678901234567",
        "123456789012345679",
        "1234567890123456789",
        "12345678901234567890",
    ] {
        assert!(!only_placeholder_ids(digits));
    }
    let lines: Vec<_> = CONFIG.lines().collect();
    let mut seed = 0xcf4_u32;
    for _ in 0..128 {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let at = (seed as usize) % (lines.len() + 1);
        let doc = |insert: &str| [&lines[..at], &[insert], &lines[at..]].concat().join("\n");
        let good = doc("# 123456789012345678");
        assert!(only_placeholder_ids(&good));
        assert!(!has_private_locator(&good));
        assert_eq!(ConfigFile::parse(&good), Ok(ConfigFile::empty()));
        for bad in [
            "# someone@somewhere",
            "# HTTP",
            "# C:/private",
            "# d:\\private",
            "# host.invalid",
            "# 192.0.2.1",
            "# localhost",
        ] {
            assert!(has_private_locator(&doc(bad)));
        }
        assert!(!only_placeholder_ids(&doc("# 123456789012345679")));
    }
}
