use std::collections::BTreeSet;
use std::fmt::Write;
use std::fs;
use std::path::Path;

use super::keys::KNOWN_KEYS;
use super::loader::{is_secret_key, ConfigFile, KEY_CONFIG_PATH};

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

// Discover conventional public KEY_ string declarations rather than maintaining
// a second list of policy modules. This is a declaration scan, not a Rust parser.
fn collect_declared_keys(dir: &Path, keys: &mut BTreeSet<String>) {
    for entry in fs::read_dir(dir).expect("read source directory") {
        let entry = entry.expect("read source entry");
        let kind = entry.file_type().expect("read source entry type");
        let path = entry.path();
        if kind.is_dir() {
            collect_declared_keys(&path, keys);
        } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
            let source = fs::read_to_string(&path).expect("read Rust source");
            for (start, keyword) in source.match_indices("pub") {
                let after_pub = &source[start + keyword.len()..];
                let Some(declaration) = after_pub
                    .strip_prefix(char::is_whitespace)
                    .and_then(|rest| rest.trim_start().strip_prefix("const"))
                    .and_then(|rest| rest.strip_prefix(char::is_whitespace))
                else {
                    continue;
                };
                let declaration = declaration.trim_start();
                if !declaration.starts_with("KEY_") {
                    continue;
                }
                let Some((signature, value)) = declaration.split_once('=') else {
                    continue;
                };
                let Some((_, ty)) = signature.split_once(':') else {
                    continue;
                };
                if ty.trim() != "&str" {
                    continue;
                }
                let key = value
                    .split_once(';')
                    .and_then(|(value, _)| value.trim().strip_prefix('"')?.strip_suffix('"'))
                    .unwrap_or_else(|| panic!("expected a literal key in {}", path.display()));
                // Bootstrap and secrets belong in the environment. The job queue
                // fallback is a dedupe value; bump's guild label is diagnostic only.
                if key != KEY_CONFIG_PATH
                    && !is_secret_key(key)
                    && !(path.ends_with("jobs/queue.rs") && key == "invalid_key")
                    && !(path.ends_with("bump/policy.rs") && key == "BUMP_GUILD_ID")
                {
                    keys.insert(key.to_owned());
                }
            }
        }
    }
}

#[test]
fn declared_public_config_keys_are_recognized_and_documented() {
    let mut declared = BTreeSet::new();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    collect_declared_keys(&src, &mut declared);
    assert!(!declared.is_empty(), "no key declarations discovered");

    let mut input = String::new();
    for key in &declared {
        writeln!(input, "{key} = \"\"").expect("write synthetic assignment");
    }
    let parsed = ConfigFile::parse(&input).expect("declared keys must be valid TOML settings");
    assert_eq!(parsed.len(), declared.len());
    let unknown = parsed.unknown_keys(KNOWN_KEYS);
    let documented: BTreeSet<_> = assignments().map(|(key, _)| key).collect();
    let missing: Vec<_> = declared
        .iter()
        .filter(|key| !documented.contains(key.as_str()))
        .collect();
    assert!(
        unknown.is_empty() && missing.is_empty(),
        "unknown declared keys: {unknown:?}; missing example assignments: {missing:?}"
    );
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
