//! Core SQLite storage layer: opener and per-feature versioned migrations.
//!
//! Synchronous and Discord-free. Every new feature keeps its tables in ONE
//! shared file (`core.sqlite`, path supplied by the wiring card). This module
//! refuses to open any `reserved` path (the ticket and reaction-role files).
//!
//! Connection settings applied by [`open`]: `busy_timeout`=5000 ms, WAL journal
//! (file databases), `foreign_keys=ON`, `synchronous=NORMAL`.

use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use std::path::{Component, Path, PathBuf};

#[allow(dead_code)] // No startup caller yet.
pub(crate) mod approvals;

/// Busy timeout applied to every connection, in milliseconds.
pub const BUSY_TIMEOUT_MS: u32 = 5000;

/// Stable error codes. Never carries SQL text, paths or user data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageError {
    /// Any SQLite engine error (message deliberately dropped).
    Sqlite,
    ReservedPath,
    InvalidPath,
    InvalidFeature,
    DuplicateVersion,
    NonContiguousVersions,
    StoredVersionNewer,
    CorruptStoredVersion,
    PragmaNotApplied,
    /// A step ended the surrounding transaction (COMMIT/ROLLBACK/END).
    StepEndedTransaction,
}

impl StorageError {
    pub fn code(&self) -> &'static str {
        match self {
            StorageError::Sqlite => "sqlite_error",
            StorageError::ReservedPath => "reserved_path",
            StorageError::InvalidPath => "invalid_path",
            StorageError::InvalidFeature => "invalid_feature",
            StorageError::DuplicateVersion => "duplicate_version",
            StorageError::NonContiguousVersions => "non_contiguous_versions",
            StorageError::StoredVersionNewer => "stored_version_newer",
            StorageError::CorruptStoredVersion => "corrupt_stored_version",
            StorageError::PragmaNotApplied => "pragma_not_applied",
            StorageError::StepEndedTransaction => "step_ended_transaction",
        }
    }
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for StorageError {}

impl From<rusqlite::Error> for StorageError {
    fn from(_: rusqlite::Error) -> Self {
        StorageError::Sqlite
    }
}

/// One ordered migration step. Versions must run 1, 2, 3, ... with no gaps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Migration {
    pub version: u32,
    pub sql: &'static str,
}

/// Database family, not a path or a claim that the file exists.
#[allow(dead_code)] // Read by the probe only; no startup caller yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationFamily {
    Core,
    Ticket,
    ReactionRole,
}

/// Static schema metadata. A destructive flag marks a family/key with a destructive step.
#[allow(dead_code)] // Read by the probe only; no startup caller yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MigrationInventoryEntry {
    pub family: MigrationFamily,
    pub feature: &'static str,
    /// `None` means unversioned DDL, not version zero.
    pub latest: Option<usize>,
    pub destructive: bool,
}

impl MigrationInventoryEntry {
    const fn core(feature: &'static str, latest: usize) -> Self {
        Self {
            family: MigrationFamily::Core,
            feature,
            latest: Some(latest),
            destructive: false,
        }
    }
}

/// Inventory for the planned gate. Does not probe or authorize a migration.
#[allow(dead_code)] // Read by the probe only; no startup caller yet.
pub const MIGRATION_INVENTORY: &[MigrationInventoryEntry] = &[
    MigrationInventoryEntry::core("activity", 1),
    MigrationInventoryEntry::core("bump", 2),
    MigrationInventoryEntry::core("embeds", 1),
    MigrationInventoryEntry::core("jobs", 1),
    MigrationInventoryEntry::core("levels", 1),
    MigrationInventoryEntry::core("levels_retention", 1),
    MigrationInventoryEntry::core("log_outbox", 1),
    MigrationInventoryEntry::core("moderation", 1),
    MigrationInventoryEntry::core("role_memory", 1),
    MigrationInventoryEntry::core("role_menus", 2),
    MigrationInventoryEntry::core("safeword", 1),
    MigrationInventoryEntry::core("starboard", 1),
    MigrationInventoryEntry::core("ticket_retention", 1),
    MigrationInventoryEntry::core("voice_rooms", 2),
    MigrationInventoryEntry {
        family: MigrationFamily::Ticket,
        feature: "ticket_schema",
        latest: Some(2),
        destructive: true, // v1 -> v2 rebuilds the tickets table.
    },
    MigrationInventoryEntry {
        family: MigrationFamily::ReactionRole,
        feature: "reaction_roles",
        latest: None,
        destructive: false,
    },
];

#[cfg(test)]
mod migration_inventory_tests {
    use super::{MigrationFamily, MigrationInventoryEntry, MIGRATION_INVENTORY};
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::Path;

    fn quoted_len(source: &str, quote: u8) -> usize {
        let mut escaped = false;
        for (offset, byte) in source.bytes().enumerate().skip(1) {
            if byte == quote && !escaped {
                return offset + 1;
            }
            escaped = byte == b'\\' && !escaped;
        }
        panic!("unclosed Rust literal");
    }

    fn literal_len(source: &str) -> Option<usize> {
        let body = source.strip_prefix(['b', 'c']).unwrap_or(source);
        let prefix = source.len() - body.len();
        if body.starts_with('"') {
            return Some(prefix + quoted_len(body, b'"'));
        }
        if let Some(raw) = body.strip_prefix('r') {
            let rest = raw.trim_start_matches('#');
            if let Some(content) = rest.strip_prefix('"') {
                let hashes = &raw[..raw.len() - rest.len()];
                let end = format!("\"{hashes}");
                let (value, _) = content.split_once(&end).expect("unclosed raw Rust literal");
                return Some(prefix + 2 + hashes.len() + value.len() + end.len());
            }
        }
        // A single quote can also start a lifetime or label, not a char literal.
        if let Some(content) = body.strip_prefix('\'') {
            if content.starts_with('\\') {
                return Some(prefix + quoted_len(body, b'\''));
            }
            let first = content.chars().next()?.len_utf8();
            if content[first..].starts_with('\'') {
                return Some(prefix + first + 2);
            }
        }
        None
    }

    fn after_block_comment(mut source: &str) -> &str {
        let mut depth = 1;
        while depth > 0 {
            let next = source.find(['/', '*']).expect("unclosed block comment");
            source = &source[next..];
            if source.starts_with("/*") {
                depth += 1;
                source = &source[2..];
            } else if source.starts_with("*/") {
                depth -= 1;
                source = &source[2..];
            } else {
                source = &source[1..];
            }
        }
        source
    }

    // Keep literals opaque, even when they contain source examples or SQL punctuation.
    // This is a lexical guard for repository conventions, not Rust name resolution.
    fn tokens(mut source: &str) -> Vec<&str> {
        let mut result = Vec::new();
        while let Some(first) = source.trim_start().chars().next() {
            source = source.trim_start();
            if let Some(comment) = source.strip_prefix("//") {
                source = comment.split_once('\n').map_or("", |(_, rest)| rest);
            } else if let Some(comment) = source.strip_prefix("/*") {
                source = after_block_comment(comment);
            } else if let Some(len) = literal_len(source) {
                result.push(&source[..len]);
                source = &source[len..];
            } else if let Some(rest) = source.strip_prefix("::") {
                result.push("::");
                source = rest;
            } else if first.is_alphanumeric() || first == '_' {
                let ident = source.strip_prefix("r#").unwrap_or(source);
                let end = ident
                    .find(|c: char| !c.is_alphanumeric() && c != '_')
                    .unwrap_or(ident.len());
                result.push(&ident[..end]);
                source = &ident[end..];
            } else {
                result.push(&source[..first.len_utf8()]);
                source = &source[first.len_utf8()..];
            }
        }
        result
    }

    fn top_level(tokens: &[&str], stops: &[&str]) -> Option<usize> {
        let mut depth = 0;
        for (index, &token) in tokens.iter().enumerate() {
            if depth == 0 && stops.contains(&token) {
                return Some(index);
            }
            match token {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" if depth == 0 => return None,
                ")" | "]" | "}" => depth -= 1,
                _ => (),
            }
        }
        None
    }

    fn comma_items<'t, 's>(mut tokens: &'t [&'s str]) -> impl Iterator<Item = &'t [&'s str]> {
        std::iter::from_fn(move || {
            if tokens.is_empty() {
                return None;
            }
            let end = top_level(tokens, &[","]).unwrap_or(tokens.len());
            let item = &tokens[..end];
            assert!(
                !item.is_empty(),
                "empty migration argument or array element"
            );
            tokens = tokens.get(end + 1..).unwrap_or_default();
            Some(item)
        })
    }

    fn const_value<'t, 's>(tokens: &'t [&'s str], name: &str) -> &'t [&'s str] {
        let mut declarations = tokens.windows(3).enumerate().filter_map(|(index, window)| {
            (window == ["const", name, ":"]).then_some(&tokens[index + 3..])
        });
        let declaration = declarations
            .next()
            .unwrap_or_else(|| panic!("expected local const {name}"));
        assert!(
            declarations.next().is_none(),
            "ambiguous local const {name}"
        );
        let end = top_level(declaration, &[";"]).expect("missing end of migration const");
        let equals = top_level(&declaration[..end], &["="]).expect("missing migration initializer");
        &declaration[equals + 1..end]
    }

    fn migration_calls(source: &str, is_storage_file: bool) -> Vec<(&str, Option<usize>)> {
        const QUALIFY: &str = "keep storage::migrate calls qualified";
        let tokens = tokens(source);
        let mut calls = Vec::new();
        let mut function = None;
        let mut fixture_end = 0;
        for (index, tail) in (0..tokens.len()).map(|i| (i, &tokens[i..])) {
            match tail {
                ["#", "[", "cfg", "(", "test", ")", "]", "mod", "tests", "{", body @ ..]
                    if is_storage_file =>
                {
                    // The existing storage unit tests use synthetic keys and arrays.
                    fixture_end = tokens.len() - body.len()
                        + top_level(body, &["}"]).expect("unclosed storage test module");
                }
                ["fn", name, ..] => function = Some(*name),
                // In storage.rs require the same spelling as at external call sites.
                // Check the final identifier so local paths and imports cannot bypass it.
                ["migrate", ..]
                    if is_storage_file
                        && index >= fixture_end
                        && !tokens[..index].ends_with(&["fn"])
                        && !tokens[..index].ends_with(&["storage", "::"]) =>
                {
                    panic!("{QUALIFY} (token {index})");
                }
                ["storage", "as", ..] | ["storage", "::", "*", ..] => panic!("{QUALIFY}"),
                ["storage", "::", "{", imports @ ..] => {
                    let end = top_level(imports, &["}"]).expect("unclosed storage import");
                    assert!(
                        !imports[..end]
                            .iter()
                            .any(|token| matches!(*token, "migrate" | "*"))
                            && !imports[..end].windows(2).any(|pair| pair == ["self", "as"]),
                        "{QUALIFY}"
                    );
                }
                ["storage", "::", "migrate", "(", args @ ..] => {
                    let end = top_level(args, &[")"]).expect("unclosed migration call");
                    let mut args = comma_items(&args[..end]);
                    let (Some(_), Some([feature]), Some(array), None) =
                        (args.next(), args.next(), args.next(), args.next())
                    else {
                        panic!("expected connection, key and array in migration call");
                    };
                    let key_token = if feature.starts_with('"') {
                        feature
                    } else {
                        let [literal] = const_value(&tokens, feature) else {
                            panic!("expected literal migration key");
                        };
                        literal
                    };
                    let key = key_token.trim_matches('"');
                    assert!(
                        key_token.starts_with('"')
                            && !key.is_empty()
                            && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    );

                    let array = array.strip_prefix(&["&"]).unwrap_or(array);
                    // The bump v1 upgrade fixture intentionally supplies an old inline slice.
                    let is_v1_fixture = array.first() == Some(&"[")
                        && key == "bump"
                        && function
                            == Some("round3_upgrades_a_v1_row_without_losing_its_reminder_mark");
                    let latest = if is_v1_fixture {
                        None
                    } else {
                        let array = if let [name] = array {
                            const_value(&tokens, name)
                        } else {
                            array
                        };
                        let array = array.strip_prefix(&["&"]).unwrap_or(array);
                        let ["[", entries @ .., "]"] = array else {
                            panic!("expected migration array")
                        };
                        assert!(
                            top_level(entries, &[";"]).is_none(),
                            "use an explicit migration array"
                        );
                        Some(comma_items(entries).count())
                    };
                    calls.push((key, latest));
                }
                ["storage", "::", "migrate", ..] => panic!("{QUALIFY} (token {index})"),
                _ => (),
            }
        }
        calls
    }

    fn check_calls<'a>(
        source: &'a str,
        versions: &BTreeMap<&str, Option<usize>>,
    ) -> Result<(), (&'a str, Option<usize>)> {
        check_versions(&migration_calls(source, false), versions)
    }

    fn check_versions<'a>(
        calls: &[(&'a str, Option<usize>)],
        versions: &BTreeMap<&str, Option<usize>>,
    ) -> Result<(), (&'a str, Option<usize>)> {
        for &(key, latest) in calls {
            match versions.get(key) {
                Some(expected) if latest.is_none() || *expected == latest => (),
                _ => return Err((key, latest)),
            }
        }
        Ok(())
    }

    fn check_source_tree(
        dir: &Path,
        storage_file: &Path,
        versions: &BTreeMap<&str, Option<usize>>,
        seen: &mut BTreeSet<String>,
    ) {
        for entry in std::fs::read_dir(dir).expect("read migration source directory") {
            let entry = entry.expect("source directory entry");
            let path = entry.path();
            let kind = entry.file_type().expect("source file type");
            if kind.is_dir() {
                check_source_tree(&path, storage_file, versions, seen);
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
                let source = std::fs::read_to_string(&path).expect("read Rust source");
                let calls = migration_calls(&source, path == storage_file);
                assert_eq!(
                    check_versions(&calls, versions),
                    Ok(()),
                    "{}",
                    path.display()
                );
                seen.extend(
                    calls
                        .into_iter()
                        .filter_map(|(key, latest)| latest.map(|_| key.to_owned())),
                );
            }
        }
    }

    #[test]
    fn migration_inventory_matches_core_calls() {
        let versions: BTreeMap<_, _> = MIGRATION_INVENTORY
            .iter()
            .filter(|entry| entry.family == MigrationFamily::Core)
            .map(|entry| (entry.feature, entry.latest))
            .collect();
        assert_eq!(
            versions.len(),
            MIGRATION_INVENTORY
                .iter()
                .filter(|entry| entry.family == MigrationFamily::Core)
                .count(),
            "duplicate core inventory key"
        );
        let mut seen = BTreeSet::new();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        check_source_tree(&src, &src.join("storage.rs"), &versions, &mut seen);
        assert_eq!(
            seen.iter().map(String::as_str).collect::<BTreeSet<_>>(),
            versions.keys().copied().collect(),
            "each core inventory row must have a tracked migration array"
        );
    }

    #[test]
    fn migration_inventory_rejects_unknown_feature() {
        let source = r#"
            const STEPS: &[Migration] = &[Migration { version: 1, sql: "" }];
            storage::migrate(conn, "missing", STEPS);
        "#;
        assert_eq!(
            check_calls(source, &BTreeMap::new()),
            Err(("missing", Some(1)))
        );
    }

    #[test]
    fn migration_inventory_rejects_stale_version() {
        let source = r##"
            const FEATURE: &str = "known";
            const SECOND: Migration = Migration { version: 2, sql: "" };
            const STEPS: [Migration; 2] = [
                Migration { version: 1, sql: r#"a ];, Migration {"# },
                SECOND,
            ];
            crate::storage::migrate(
                conn, FEATURE, &STEPS,
            );
        "##;
        assert_eq!(
            check_calls(source, &BTreeMap::from([("known", Some(1))])),
            Err(("known", Some(2)))
        );
    }

    #[test]
    fn migration_inventory_ignores_commented_const_before_real_array() {
        let source = r#"
            // Previous const STEPS: &[Migration] = &[FIRST];
            const STEPS: &[Migration] = &[FIRST, SECOND];
            storage::migrate(conn, "known", STEPS);
        "#;
        assert_eq!(
            check_calls(source, &BTreeMap::from([("known", Some(1))])),
            Err(("known", Some(2)))
        );
    }

    #[test]
    fn migration_inventory_checks_call_with_interleaved_comments() {
        let source = r#"
            const STEPS: &[Migration] = &[FIRST];
            storage /* explanation /* nested */ */ ::migrate(conn, "missing", STEPS);
        "#;
        assert_eq!(
            check_calls(source, &BTreeMap::new()),
            Err(("missing", Some(1)))
        );
    }

    #[test]
    #[should_panic(expected = "keep storage::migrate calls qualified")]
    fn migration_inventory_refuses_direct_function_import() {
        let source = r#"
            use crate::storage::migrate;
            const STEPS: &[Migration] = &[FIRST];
            migrate(conn, "missing", STEPS);
        "#;
        let _ = check_calls(source, &BTreeMap::new());
    }

    #[test]
    #[should_panic(expected = "keep storage::migrate calls qualified")]
    fn migration_inventory_refuses_grouped_function_alias() {
        let source = r#"
            use crate::{storage::{Migration, migrate as run}};
            const STEPS: &[Migration] = &[FIRST];
            run(conn, "missing", STEPS);
        "#;
        let _ = check_calls(source, &BTreeMap::new());
    }

    #[test]
    #[should_panic(expected = "keep storage::migrate calls qualified")]
    fn migration_inventory_refuses_bare_storage_call() {
        let source = r#"
            fn open(conn: &mut Connection) {
                migrate(conn, "missing", &[Migration { version: 1, sql: "" }]);
            }
        "#;
        let _ = migration_calls(source, true);
    }

    #[test]
    #[should_panic(expected = "keep storage::migrate calls qualified")]
    fn migration_inventory_refuses_self_qualified_storage_call() {
        let source = r#"
            fn open(conn: &mut Connection) {
                self::migrate(conn, "missing", &[Migration { version: 1, sql: "" }]);
            }
        "#;
        let _ = migration_calls(source, true);
    }

    #[test]
    #[should_panic(expected = "keep storage::migrate calls qualified")]
    fn migration_inventory_refuses_parent_qualified_storage_call() {
        let source = r#"
            mod child {
                use super::{Connection, Migration};
                fn open(conn: &mut Connection) {
                    super::migrate(conn, "missing", &[Migration { version: 1, sql: "" }]);
                }
            }
        "#;
        let _ = migration_calls(source, true);
    }

    #[test]
    #[should_panic(expected = "keep storage::migrate calls qualified")]
    fn migration_inventory_refuses_local_function_alias() {
        let source = r#"
            mod child {
                use super::{Connection, Migration, migrate as run};
                fn open(conn: &mut Connection) {
                    run(conn, "missing", &[Migration { version: 1, sql: "" }]);
                }
            }
        "#;
        let _ = migration_calls(source, true);
    }

    #[test]
    fn migration_inventory_ignores_non_code_calls() {
        let source = r##"
            const STEPS: &[Migration] = &[FIRST];
            // See storage::migrate(conn, "missing", STEPS)
            /* See storage::migrate(conn, "missing", STEPS) */
            let _ = r#"See storage::migrate(conn, "missing", STEPS)"#;
            let _ = "See storage::migrate(conn, \"missing\", STEPS)";
            storage::migrate(conn, "known", STEPS);
        "##;
        assert_eq!(
            check_calls(source, &BTreeMap::from([("known", Some(1))])),
            Ok(())
        );
    }

    #[test]
    fn migration_inventory_distinguishes_legacy_file_families() {
        assert!(MIGRATION_INVENTORY.contains(&MigrationInventoryEntry {
            family: MigrationFamily::Ticket,
            feature: "ticket_schema",
            latest: Some(2),
            destructive: true,
        }));
        assert!(MIGRATION_INVENTORY.contains(&MigrationInventoryEntry {
            family: MigrationFamily::ReactionRole,
            feature: "reaction_roles",
            latest: None,
            destructive: false,
        }));
    }
}

/// Lexically normalise a path: absolute, no `.`/`..`, no trailing separator,
/// symlinks/8.3 names resolved for the longest existing ancestor, and
/// lower-cased on Windows. Used only for comparison, never for opening.
fn normalize(path: &Path) -> Result<String, StorageError> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|_| StorageError::InvalidPath)?
            .join(path)
    };
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(name) if cfg!(windows) => {
                // Win32 silently drops trailing dots/spaces from a component.
                let text = name.to_string_lossy();
                let trimmed = text.trim_end_matches(['.', ' ']);
                if trimmed.is_empty() {
                    return Err(StorageError::InvalidPath);
                }
                out.push(trimmed);
            }
            other => out.push(other.as_os_str()),
        }
    }
    // Resolve the deepest existing ancestor (symlinks, short names).
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut base = out.clone();
    let resolved = loop {
        if let Ok(c) = base.canonicalize() {
            break c;
        }
        match (base.file_name().map(|n| n.to_os_string()), base.parent()) {
            (Some(name), Some(parent)) => {
                tail.push(name);
                base = parent.to_path_buf();
            }
            _ => break out.clone(),
        }
    };
    let mut full = resolved;
    for part in tail.iter().rev() {
        full.push(part);
    }
    let mut s = full.to_string_lossy().replace('\\', "/");
    if let Some(rest) = s.strip_prefix("//?/") {
        s = rest.to_string();
    }
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    if cfg!(windows) {
        s = s.to_lowercase();
    }
    Ok(s)
}

fn pragma_text(conn: &Connection, sql: &str) -> Result<String, StorageError> {
    let v: rusqlite::types::Value = conn.query_row(sql, [], |r| r.get(0))?;
    Ok(match v {
        rusqlite::types::Value::Integer(i) => i.to_string(),
        rusqlite::types::Value::Text(t) => t.to_lowercase(),
        _ => String::new(),
    })
}

/// Open (creating if needed) the core database at `path`, refusing any path
/// that normalises to one of `reserved`. `":memory:"` opens an in-memory DB.
pub fn open(path: &str, reserved: &[PathBuf]) -> Result<Connection, StorageError> {
    if path.is_empty() {
        return Err(StorageError::InvalidPath);
    }
    if path == ":memory:" {
        let conn = Connection::open_in_memory()?;
        apply_pragmas(&conn, false)?;
        return Ok(conn);
    }
    // `file:` URIs and UNC/admin-share spellings can alias a reserved file.
    let lower = path.to_ascii_lowercase();
    if lower.starts_with("file:")
        || path.starts_with("\\\\")
        || (cfg!(windows) && path.starts_with("//"))
    {
        return Err(StorageError::InvalidPath);
    }
    if cfg!(windows) && windows_path_is_aliasing_form(Path::new(path)) {
        return Err(StorageError::InvalidPath);
    }
    let wanted = normalize(Path::new(path))?;
    for r in reserved {
        if normalize(r)? == wanted {
            return Err(StorageError::ReservedPath);
        }
    }
    // Explicit flags: no SQLITE_OPEN_URI, so the path is never parsed as a URI.
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)?;
    apply_pragmas(&conn, true)?;
    Ok(conn)
}

/// Windows-only: true for any path prefix other than a plain drive (UNC in any
/// separator mix, verbatim, device) and for NTFS alternate-data-stream spellings
/// (a `:` inside a normal component). Checked on components, not on strings.
fn windows_path_is_aliasing_form(path: &Path) -> bool {
    path.components().any(|c| match c {
        Component::Prefix(p) => !matches!(p.kind(), std::path::Prefix::Disk(_)),
        Component::Normal(n) => n.to_string_lossy().contains(':'),
        _ => false,
    })
}

fn apply_pragmas(conn: &Connection, wal: bool) -> Result<(), StorageError> {
    conn.busy_timeout(std::time::Duration::from_millis(u64::from(BUSY_TIMEOUT_MS)))?;
    if wal && pragma_text(conn, "PRAGMA journal_mode = WAL")? != "wal" {
        return Err(StorageError::PragmaNotApplied);
    }
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA synchronous = NORMAL;")?;
    if pragma_text(conn, "PRAGMA foreign_keys")? != "1"
        || pragma_text(conn, "PRAGMA synchronous")? != "1"
    {
        return Err(StorageError::PragmaNotApplied);
    }
    Ok(())
}

fn validate(feature: &str, migrations: &[Migration]) -> Result<(), StorageError> {
    if feature.is_empty() {
        return Err(StorageError::InvalidFeature);
    }
    let mut prev = 0u32;
    for m in migrations {
        if m.version == prev && prev != 0 {
            return Err(StorageError::DuplicateVersion);
        }
        if migrations.iter().filter(|o| o.version == m.version).count() > 1 {
            return Err(StorageError::DuplicateVersion);
        }
        if m.version != prev + 1 {
            return Err(StorageError::NonContiguousVersions);
        }
        prev = m.version;
    }
    Ok(())
}

/// Apply every pending step for `feature` in ONE `BEGIN IMMEDIATE`
/// transaction together with the version bump. Returns the resulting version.
/// A stored version newer than the code knows is refused with no writes.
/// Step SQL must not contain its own transaction control (BEGIN/COMMIT).
pub fn migrate(
    conn: &mut Connection,
    feature: &str,
    migrations: &[Migration],
) -> Result<u32, StorageError> {
    validate(feature, migrations)?;
    let latest = migrations.last().map_or(0, |m| m.version);
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_versions \
         (feature TEXT PRIMARY KEY, version INTEGER NOT NULL)",
    )?;
    let stored: Option<rusqlite::types::Value> = match tx.query_row(
        "SELECT version FROM schema_versions WHERE feature = ?1",
        [feature],
        |r| r.get(0),
    ) {
        Ok(v) => Some(v),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(_) => return Err(StorageError::Sqlite),
    };
    let current = match stored {
        None => 0u32,
        Some(rusqlite::types::Value::Integer(v)) => {
            u32::try_from(v).map_err(|_| StorageError::CorruptStoredVersion)?
        }
        Some(_) => return Err(StorageError::CorruptStoredVersion),
    };
    if current > latest {
        return Err(StorageError::StoredVersionNewer); // tx dropped => rollback
    }
    if current == latest {
        return Ok(current);
    }
    for m in migrations.iter().filter(|m| m.version > current) {
        tx.execute_batch(m.sql)?;
        if tx.is_autocommit() {
            // The step ran COMMIT/ROLLBACK/END itself: stop before any later
            // step or the version bump. Already-committed work cannot be undone.
            return Err(StorageError::StepEndedTransaction);
        }
    }
    tx.execute(
        "INSERT INTO schema_versions (feature, version) VALUES (?1, ?2) \
         ON CONFLICT(feature) DO UPDATE SET version = excluded.version",
        rusqlite::params![feature, i64::from(latest)],
    )?;
    tx.commit()?;
    Ok(latest)
}

/// Why a store could not be classified. Stable codes; never paths, SQL or row data.
/// A refusal means "do not proceed": it never authorizes or implies a migration.
#[allow(dead_code)] // No startup caller yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeRefusal {
    /// The path exists but cannot be read as a database file (directory, permissions).
    Unreadable,
    /// Not a SQLite database, or SQLite reports it as damaged.
    CorruptStore,
    /// Tables exist but no version marker identifies the schema.
    UnversionedSchema,
    /// A marker or table has a shape the code does not know.
    UnknownLayout,
    /// A stored version is not a usable whole number, or is duplicated.
    CorruptVersion,
    /// The stored version is newer than this code knows.
    NewerVersion,
    /// A rollback journal beside a WAL-mode header: a layout the probe does not know.
    AmbiguousWal,
    /// A `-wal` or `-shm` file exists beside the store. Reading a WAL database writes its
    /// shared-memory index, so the probe does not open the database at all.
    WalPresent,
    /// A competing writer holds a lock that blocks a read.
    Busy,
    /// The file or a sidecar changed while the probe read an immutable view.
    ChangedDuringProbe,
}

#[allow(dead_code)] // No startup caller yet.
impl ProbeRefusal {
    pub fn code(&self) -> &'static str {
        match self {
            ProbeRefusal::Unreadable => "unreadable",
            ProbeRefusal::CorruptStore => "corrupt_store",
            ProbeRefusal::UnversionedSchema => "unversioned_schema",
            ProbeRefusal::UnknownLayout => "unknown_layout",
            ProbeRefusal::CorruptVersion => "corrupt_stored_version",
            ProbeRefusal::NewerVersion => "stored_version_newer",
            ProbeRefusal::AmbiguousWal => "ambiguous_wal",
            ProbeRefusal::WalPresent => "wal_present",
            ProbeRefusal::Busy => "busy",
            ProbeRefusal::ChangedDuringProbe => "changed_during_probe",
        }
    }
}

impl std::fmt::Display for ProbeRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

/// Outcome for one inventory row.
#[allow(dead_code)] // No startup caller yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeStatus {
    /// The file does not exist. Nothing was created.
    Absent,
    /// Stored version equals the latest (or the unversioned layout matches).
    Current,
    /// The store needs steps (or first-time creation) before the feature may run.
    Pending,
    Refused(ProbeRefusal),
}

/// What the probe saw for one `(family, feature)`. Carries no path or stored value.
///
/// `from` is the stored version, `Some(0)` for a core feature with no row in a usable
/// file, and `None` when nothing is recorded (absent, fresh ticket file, unversioned
/// layout, unusable value). `to` is the latest known version. `destructive` is set only
/// for a pending transition that rebuilds existing data (ticket v1 to v2), never for first
/// creation, a current store or a refusal.
#[allow(dead_code)] // No startup caller yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeReport {
    pub family: MigrationFamily,
    pub feature: &'static str,
    pub status: ProbeStatus,
    pub from: Option<u32>,
    pub to: Option<u32>,
    pub destructive: bool,
}

/// One row's result before the inventory entry is attached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Verdict {
    status: ProbeStatus,
    from: Option<u32>,
    to: Option<u32>,
    destructive: bool,
}

impl Verdict {
    fn new(status: ProbeStatus, from: Option<u32>, to: Option<u32>) -> Self {
        Self {
            status,
            from,
            to,
            destructive: false,
        }
    }

    fn refused(reason: ProbeRefusal, from: Option<u32>, to: Option<u32>) -> Self {
        Self::new(ProbeStatus::Refused(reason), from, to)
    }
}

fn latest_u32(entry: &MigrationInventoryEntry) -> Option<u32> {
    entry.latest.and_then(|v| u32::try_from(v).ok())
}

/// Compare a stored whole-number version with the latest known one.
fn compare_version(stored: u32, latest: Option<u32>, entry: &MigrationInventoryEntry) -> Verdict {
    let Some(latest) = latest else {
        return Verdict::refused(ProbeRefusal::UnknownLayout, Some(stored), None);
    };
    if stored > latest {
        return Verdict::refused(ProbeRefusal::NewerVersion, Some(stored), Some(latest));
    }
    if stored == latest {
        return Verdict::new(ProbeStatus::Current, Some(stored), Some(latest));
    }
    let mut verdict = Verdict::new(ProbeStatus::Pending, Some(stored), Some(latest));
    // The inventory flag marks the key; only rebuilding an existing version is destructive.
    verdict.destructive = entry.destructive && stored >= 1;
    verdict
}

/// Table-info of one column, normalised: lower-case name, upper-case declared type.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Column {
    name: String,
    declared: String,
    not_null: bool,
    key_position: i64,
}

fn column(name: &str, declared: &str, not_null: bool, key_position: i64) -> Column {
    Column {
        name: name.to_owned(),
        declared: declared.to_owned(),
        not_null,
        key_position,
    }
}

/// Version table written by the core runner (`storage::migrate`).
fn core_version_columns() -> Vec<Column> {
    vec![
        column("feature", "TEXT", false, 1),
        column("version", "INTEGER", true, 0),
    ]
}

/// Version table of the ticket file (`tickets/repository_close.rs`).
fn ticket_version_columns() -> Vec<Column> {
    vec![column("version", "INTEGER", true, 0)]
}

/// Columns the v1 ticket rebuild copies. Any other column would be lost by the rebuild.
const TICKET_V1_COLUMNS: &[&str] = &[
    "channel",
    "greeting",
    "guild",
    "id",
    "kind",
    "opener",
    "operation",
    "status",
];

/// Columns of the current ticket table (`V2_TICKETS` in `tickets/repository_close.rs`).
const TICKET_V2_COLUMNS: &[&str] = &[
    "channel",
    "close_actor",
    "close_token",
    "greeting",
    "guild",
    "id",
    "kind",
    "lease_until",
    "opener",
    "operation",
    "status",
];

/// Layout of the legacy reaction-role table (`SCHEMA_SQL` in `role_menus/reactions.rs`).
fn reaction_role_columns() -> Vec<Column> {
    vec![
        column("guild_id", "TEXT", true, 0),
        column("channel_id", "TEXT", true, 0),
        column("message_id", "TEXT", true, 1),
        column("emoji_key", "TEXT", true, 2),
        column("role_id", "TEXT", true, 3),
        column("created_by", "TEXT", true, 0),
        column("created_at", "INTEGER", true, 0),
    ]
}

fn refusal_for(error: &rusqlite::Error) -> ProbeRefusal {
    use rusqlite::ErrorCode;
    match error {
        rusqlite::Error::SqliteFailure(failure, _) => match failure.code {
            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => ProbeRefusal::Busy,
            ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt => ProbeRefusal::CorruptStore,
            // A read-only handle cannot recover a hot journal or a leftover log.
            ErrorCode::ReadOnly => ProbeRefusal::AmbiguousWal,
            _ => ProbeRefusal::Unreadable,
        },
        _ => ProbeRefusal::Unreadable,
    }
}

type Probed<T> = Result<T, ProbeRefusal>;

fn table_names(conn: &Connection) -> Probed<Vec<String>> {
    let read = || -> rusqlite::Result<Vec<String>> {
        let mut stmt = conn.prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
        )?;
        let names = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(names)
    };
    read().map_err(|e| refusal_for(&e))
}

fn has_table(tables: &[String], name: &str) -> bool {
    tables.iter().any(|t| t.eq_ignore_ascii_case(name))
}

fn table_columns(conn: &Connection, table: &str) -> Probed<Vec<Column>> {
    let read = || -> rusqlite::Result<Vec<Column>> {
        let mut stmt = conn.prepare(
            "SELECT name, type, \"notnull\", pk FROM pragma_table_info(?1) ORDER BY cid",
        )?;
        let columns = stmt
            .query_map([table], |row| {
                Ok(Column {
                    name: row.get::<_, String>(0)?.to_lowercase(),
                    declared: row.get::<_, String>(1)?.to_uppercase(),
                    not_null: row.get::<_, i64>(2)? != 0,
                    key_position: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(columns)
    };
    read().map_err(|e| refusal_for(&e))
}

fn column_names_match(columns: &[Column], expected: &[&str]) -> bool {
    let mut names: Vec<&str> = columns.iter().map(|c| c.name.as_str()).collect();
    names.sort_unstable();
    names == expected
}

fn read_values(
    conn: &Connection,
    sql: &str,
    width: usize,
) -> Probed<Vec<Vec<rusqlite::types::Value>>> {
    let read = || -> rusqlite::Result<Vec<Vec<rusqlite::types::Value>>> {
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt
            .query_map([], |row| (0..width).map(|i| row.get(i)).collect())?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    };
    read().map_err(|e| refusal_for(&e))
}

fn core_verdicts(conn: &Connection, entries: &[&MigrationInventoryEntry]) -> Probed<Vec<Verdict>> {
    use rusqlite::types::Value;
    let tables = table_names(conn)?;
    if !has_table(&tables, "schema_versions") {
        if !tables.is_empty() {
            return Err(ProbeRefusal::UnversionedSchema);
        }
        // An existing file with no tables: every feature still has to be created.
        return Ok(entries
            .iter()
            .map(|e| Verdict::new(ProbeStatus::Pending, Some(0), latest_u32(e)))
            .collect());
    }
    if table_columns(conn, "schema_versions")? != core_version_columns() {
        return Err(ProbeRefusal::UnknownLayout);
    }
    let rows = read_values(conn, "SELECT feature, version FROM schema_versions", 2)?;
    Ok(entries
        .iter()
        .map(|entry| {
            let latest = latest_u32(entry);
            let stored: Vec<&Value> = rows
                .iter()
                .filter(|row| matches!(&row[0], Value::Text(f) if f == entry.feature))
                .map(|row| &row[1])
                .collect();
            match stored.as_slice() {
                [] if match entry.feature {
                    "jobs" => has_table(&tables, "jobs"),
                    "voice_rooms" => ["voice_rooms", "voice_room_deputies"]
                        .iter()
                        .any(|name| has_table(&tables, name)),
                    _ => false,
                } =>
                {
                    Verdict::refused(ProbeRefusal::UnversionedSchema, None, latest)
                }
                [] => Verdict::new(ProbeStatus::Pending, Some(0), latest),
                [Value::Integer(v)] => match u32::try_from(*v) {
                    Ok(v) => compare_version(v, latest, entry),
                    Err(_) => Verdict::refused(ProbeRefusal::CorruptVersion, None, latest),
                },
                _ => Verdict::refused(ProbeRefusal::CorruptVersion, None, latest),
            }
        })
        .collect())
}

fn ticket_verdict(conn: &Connection, entry: &MigrationInventoryEntry) -> Probed<Verdict> {
    use rusqlite::types::Value;
    let latest = latest_u32(entry);
    let tables = table_names(conn)?;
    let creation = Verdict::new(ProbeStatus::Pending, None, latest);
    if !has_table(&tables, "ticket_schema") {
        // Only a file with no tables at all is the fresh case the ticket opener creates.
        return if tables.is_empty() {
            Ok(creation)
        } else {
            Err(ProbeRefusal::UnversionedSchema)
        };
    }
    if table_columns(conn, "ticket_schema")? != ticket_version_columns() {
        return Err(ProbeRefusal::UnknownLayout);
    }
    let rows = read_values(conn, "SELECT version FROM ticket_schema", 1)?;
    let (stored, expected_columns): (u32, &[&str]) = match rows.as_slice() {
        [] if tables.len() == 1 => return Ok(creation),
        [] => return Err(ProbeRefusal::UnversionedSchema),
        [row] => match &row[0] {
            Value::Integer(1) => (1, TICKET_V1_COLUMNS),
            Value::Integer(2) => (2, TICKET_V2_COLUMNS),
            Value::Integer(v) if *v > 2 => {
                return Ok(Verdict::refused(
                    ProbeRefusal::NewerVersion,
                    u32::try_from(*v).ok(),
                    latest,
                ));
            }
            _ => return Err(ProbeRefusal::CorruptVersion),
        },
        _ => return Err(ProbeRefusal::CorruptVersion),
    };
    // Identity check: the table the rebuild copies from must be the one this code knows.
    if !has_table(&tables, "tickets")
        || !column_names_match(&table_columns(conn, "tickets")?, expected_columns)
    {
        return Err(ProbeRefusal::UnknownLayout);
    }
    Ok(compare_version(stored, latest, entry))
}

fn reaction_role_verdict(conn: &Connection) -> Probed<Verdict> {
    let tables = table_names(conn)?;
    if !has_table(&tables, "reaction_roles") {
        // Unversioned DDL: creating the table in an empty file is the only pending case.
        return if tables.is_empty() {
            Ok(Verdict::new(ProbeStatus::Pending, None, None))
        } else {
            Err(ProbeRefusal::UnknownLayout)
        };
    }
    if table_columns(conn, "reaction_roles")? == reaction_role_columns() {
        Ok(Verdict::new(ProbeStatus::Current, None, None))
    } else {
        Err(ProbeRefusal::UnknownLayout)
    }
}

fn read_verdicts(
    conn: &Connection,
    family: MigrationFamily,
    entries: &[&MigrationInventoryEntry],
) -> Probed<Vec<Verdict>> {
    conn.busy_timeout(std::time::Duration::from_millis(PROBE_BUSY_MS))
        .map_err(|e| refusal_for(&e))?;
    // One read transaction, so every query sees the same committed snapshot.
    conn.execute_batch("PRAGMA query_only = ON; BEGIN")
        .map_err(|e| refusal_for(&e))?;
    let verdicts = match family {
        MigrationFamily::Core => core_verdicts(conn, entries),
        MigrationFamily::Ticket => entries
            .iter()
            .map(|entry| ticket_verdict(conn, entry))
            .collect(),
        MigrationFamily::ReactionRole => reaction_role_verdict(conn).map(|v| vec![v]),
    };
    // Closing the read transaction writes nothing; a failure here changes no verdict.
    let _ = conn.execute_batch("ROLLBACK");
    verdicts
}

const PROBE_BUSY_MS: u64 = 1000;
const SQLITE_MAGIC: &[u8] = b"SQLite format 3\0";
const SQLITE_HEADER_LEN: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Journal {
    /// Zero-length file: an empty database with no header yet.
    Empty,
    Rollback,
    Wal,
}

/// Opaque observation of a store: sizes, modification times and a main-file prefix digest.
/// Equality is a change detector, not an exclusive lock or proof of filesystem identity.
#[derive(Clone, PartialEq, Eq)]
pub struct ProbeIdentity {
    files: [Option<(u64, Option<std::time::SystemTime>)>; 4],
    header_digest: [u8; 32],
}

impl ProbeIdentity {
    const MAIN: usize = 0;
    const WAL: usize = 1;
    const SHM: usize = 2;
    const JOURNAL: usize = 3;

    fn len(&self, which: usize) -> Option<u64> {
        self.files[which].map(|(len, _)| len)
    }
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// `Ok(None)` when the file is missing. A directory or an unreadable entry is a refusal.
fn snapshot(path: &Path) -> Probed<Option<ProbeIdentity>> {
    use std::io::Read;
    let stat = |p: &Path| -> Probed<Option<(u64, Option<std::time::SystemTime>)>> {
        match std::fs::metadata(p) {
            Ok(meta) if meta.is_file() => Ok(Some((meta.len(), meta.modified().ok()))),
            Ok(_) => Err(ProbeRefusal::Unreadable),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(ProbeRefusal::Unreadable),
        }
    };
    let Some(main) = stat(path)? else {
        return Ok(None);
    };
    let mut prefix = Vec::with_capacity(4096);
    std::fs::File::open(path)
        .and_then(|file| file.take(4096).read_to_end(&mut prefix))
        .map_err(|_| ProbeRefusal::Unreadable)?;
    let mut header_digest = [0; 32];
    header_digest.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, &prefix).as_ref());
    Ok(Some(ProbeIdentity {
        files: [
            Some(main),
            stat(&sidecar(path, "-wal"))?,
            stat(&sidecar(path, "-shm"))?,
            stat(&sidecar(path, "-journal"))?,
        ],
        header_digest,
    }))
}

fn read_journal_mode(path: &Path, len: u64) -> Probed<Journal> {
    use std::io::Read;
    if len == 0 {
        return Ok(Journal::Empty);
    }
    let mut header = Vec::with_capacity(SQLITE_HEADER_LEN);
    std::fs::File::open(path)
        .and_then(|file| file.take(SQLITE_HEADER_LEN as u64).read_to_end(&mut header))
        .map_err(|_| ProbeRefusal::Unreadable)?;
    if header.len() < SQLITE_HEADER_LEN || !header.starts_with(SQLITE_MAGIC) {
        return Err(ProbeRefusal::CorruptStore);
    }
    match (header[18], header[19]) {
        (1, 1) => Ok(Journal::Rollback),
        (2, 2) => Ok(Journal::Wal),
        _ => Err(ProbeRefusal::CorruptStore),
    }
}

/// Connection that can neither create the file nor write it. With `immutable`, SQLite takes
/// no locks and never touches a sidecar: a read-only handle on a WAL file would otherwise
/// create or write `-wal` and `-shm`. Only use that when no log or index exists to be ignored;
/// `read_store` checks that first.
fn open_read_only(path: &Path, immutable: bool) -> Probed<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    if !immutable {
        return Connection::open_with_flags(path, flags).map_err(|e| refusal_for(&e));
    }
    let uri = immutable_uri(path)?;
    Connection::open_with_flags(uri, flags | OpenFlags::SQLITE_OPEN_URI)
        .map_err(|e| refusal_for(&e))
}

/// `file:` URI for an absolute path, percent-encoding everything but unreserved characters.
/// Network and device spellings are refused rather than guessed.
fn immutable_uri(path: &Path) -> Probed<String> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|_| ProbeRefusal::Unreadable)?
            .join(path)
    };
    let text = absolute
        .to_str()
        .ok_or(ProbeRefusal::Unreadable)?
        .replace('\\', "/");
    if text.starts_with("//") {
        return Err(ProbeRefusal::Unreadable);
    }
    let mut uri = String::from("file://");
    if !text.starts_with('/') {
        uri.push('/'); // Drive letter: `file:///C:/...`.
    }
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => {
                uri.push(char::from(byte));
            }
            _ => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    uri.push_str("?immutable=1");
    Ok(uri)
}

type IdentifiedVerdicts = (Option<ProbeIdentity>, Vec<Verdict>);

/// Read every inventory row of `family` from the file, or `None` when it is missing.
fn read_store(
    family: MigrationFamily,
    path: &Path,
    entries: &[&MigrationInventoryEntry],
) -> Probed<Option<IdentifiedVerdicts>> {
    // Before anything else, and even when the main file is missing: SQLite writes the
    // shared-memory file when it reads a WAL database, so the store is never opened.
    if sidecar_present(path)? {
        return Err(ProbeRefusal::WalPresent);
    }
    let Some(before) = snapshot(path)? else {
        return Ok(None);
    };
    // A sidecar that appeared after the check above is refused for the same reason.
    if before.len(ProbeIdentity::WAL).is_some() || before.len(ProbeIdentity::SHM).is_some() {
        return Err(ProbeRefusal::WalPresent);
    }
    let mode = read_journal_mode(path, before.len(ProbeIdentity::MAIN).unwrap_or(0))?;
    let journal = before.len(ProbeIdentity::JOURNAL);
    // A journal beside a WAL header is not a state we know.
    if mode == Journal::Wal && journal.is_some_and(|n| n > 0) {
        return Err(ProbeRefusal::AmbiguousWal);
    }
    // With no log and no index, a WAL file can be read as an immutable view: SQLite takes
    // no locks and creates nothing. Its own WAL reader would create `-wal` and `-shm`.
    let immutable = mode == Journal::Wal;
    let conn = open_read_only(path, immutable)?;
    let verdicts = read_verdicts(&conn, family, entries)?;
    drop(conn);
    let quiescent = journal.is_none();
    if (quiescent || immutable) && snapshot(path)?.as_ref() != Some(&before) {
        return Err(ProbeRefusal::ChangedDuringProbe);
    }
    Ok(Some((quiescent.then_some(before), verdicts)))
}

/// Whether a `-wal` or `-shm` entry of any kind or size exists beside `path`. This looks at
/// the directory entry only; it opens neither the store nor the sidecar.
fn sidecar_present(path: &Path) -> Probed<bool> {
    for suffix in ["-wal", "-shm"] {
        match std::fs::symlink_metadata(sidecar(path, suffix)) {
            Ok(_) => return Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(ProbeRefusal::Unreadable),
        }
    }
    Ok(false)
}

/// Classify the store at `path` as absent, current, pending or refused, per inventory row.
///
/// Read-only: the file is opened without the create flag and without write access, a
/// missing file stays missing, and the probe takes no write lock and runs no DDL. A
/// store with a `-wal` or `-shm` beside it is not opened at all and is refused as
/// `wal_present`, even when it is current. It reports only family, feature,
/// versions and the destructive bit, never the path or a stored value. A refusal for the
/// whole file is repeated on each row; it never invents a version. Intended for disposable
/// copies; no startup caller exists yet.
#[allow(dead_code)] // No startup caller yet.
pub fn probe(family: MigrationFamily, path: &Path) -> Vec<ProbeReport> {
    probe_with_identity(family, path).1
}

/// Add a comparison token for an observed existing store without sidecars.
/// No token is issued for an absent file, a file-level refusal or a store with sidecars.
pub fn probe_with_identity(
    family: MigrationFamily,
    path: &Path,
) -> (Option<ProbeIdentity>, Vec<ProbeReport>) {
    let entries: Vec<&MigrationInventoryEntry> = MIGRATION_INVENTORY
        .iter()
        .filter(|entry| entry.family == family)
        .collect();
    let mut identity = None;
    let verdicts = match read_store(family, path, &entries) {
        Ok(Some((observed, verdicts))) if verdicts.len() == entries.len() => {
            identity = observed;
            verdicts
        }
        Ok(Some(_)) => {
            vec![Verdict::refused(ProbeRefusal::UnknownLayout, None, None); entries.len()]
        }
        Ok(None) => entries
            .iter()
            .map(|e| Verdict::new(ProbeStatus::Absent, None, latest_u32(e)))
            .collect(),
        Err(reason) => entries
            .iter()
            .map(|e| Verdict::refused(reason, None, latest_u32(e)))
            .collect(),
    };
    let reports = entries
        .iter()
        .zip(verdicts)
        .map(|(entry, verdict)| ProbeReport {
            family,
            feature: entry.feature,
            status: verdict.status,
            from: verdict.from,
            to: verdict.to,
            destructive: verdict.destructive,
        })
        .collect();
    (identity, reports)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const M1: Migration = Migration {
        version: 1,
        sql: "CREATE TABLE a_items (id INTEGER PRIMARY KEY, v TEXT NOT NULL DEFAULT 'd');",
    };
    const M2: Migration = Migration {
        version: 2,
        sql: "CREATE TABLE a_more (id INTEGER PRIMARY KEY); INSERT INTO a_items (v) VALUES ('x');",
    };
    const M3: Migration = Migration {
        version: 3,
        sql: "ALTER TABLE a_items ADD COLUMN extra TEXT;",
    };

    fn scratch(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("k01-tests")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn mem() -> Connection {
        open(":memory:", &[]).unwrap()
    }

    fn version_of(conn: &Connection, feature: &str) -> Option<i64> {
        conn.query_row(
            "SELECT version FROM schema_versions WHERE feature = ?1",
            [feature],
            |r| r.get(0),
        )
        .ok()
    }

    fn table_exists(conn: &Connection, name: &str) -> bool {
        conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name = ?1",
            [name],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            == 1
    }

    #[test]
    fn fresh_db_creates_and_records_version() {
        let mut c = mem();
        assert_eq!(migrate(&mut c, "a", &[M1, M2]), Ok(2));
        assert_eq!(version_of(&c, "a"), Some(2));
        assert!(table_exists(&c, "a_items") && table_exists(&c, "a_more"));
    }

    #[test]
    fn rerun_is_idempotent() {
        let mut c = mem();
        migrate(&mut c, "a", &[M1, M2]).unwrap();
        // M2 inserts a row; a re-apply would add a second one.
        assert_eq!(migrate(&mut c, "a", &[M1, M2]), Ok(2));
        let n: i64 = c
            .query_row("SELECT COUNT(*) FROM a_items", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn later_call_applies_only_pending_steps() {
        let mut c = mem();
        migrate(&mut c, "a", &[M1]).unwrap();
        assert_eq!(migrate(&mut c, "a", &[M1, M2, M3]), Ok(3));
        assert_eq!(version_of(&c, "a"), Some(3));
    }

    #[test]
    fn empty_migration_list_is_a_noop_for_new_feature() {
        let mut c = mem();
        assert_eq!(migrate(&mut c, "a", &[]), Ok(0));
        assert_eq!(version_of(&c, "a"), None);
    }

    #[test]
    fn stored_version_newer_than_code_is_refused_with_zero_writes() {
        let dir = scratch("newer");
        let p = dir.join("core.sqlite");
        let ps = p.to_str().unwrap();
        {
            let mut c = open(ps, &[]).unwrap();
            migrate(&mut c, "a", &[M1, M2, M3]).unwrap();
        }
        let before = std::fs::read(&p).unwrap();
        {
            let mut c = open(ps, &[]).unwrap();
            let dump = |c: &Connection| -> Vec<(i64, String)> {
                let mut s = c.prepare("SELECT id, v FROM a_items").unwrap();
                let rows = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
                rows.map(|r| r.unwrap()).collect()
            };
            let rows_before = dump(&c);
            assert_eq!(
                migrate(&mut c, "a", &[M1, M2]),
                Err(StorageError::StoredVersionNewer)
            );
            assert_eq!(version_of(&c, "a"), Some(3));
            assert_eq!(dump(&c), rows_before);
        }
        let after = std::fs::read(&p).unwrap();
        assert!(before == after, "db file changed on refused migrate");
    }

    #[test]
    fn stored_version_newer_with_empty_list_is_refused() {
        let mut c = mem();
        migrate(&mut c, "a", &[M1]).unwrap();
        assert_eq!(
            migrate(&mut c, "a", &[]),
            Err(StorageError::StoredVersionNewer)
        );
    }

    #[test]
    fn failing_middle_step_rolls_back_whole_call() {
        let mut c = mem();
        migrate(&mut c, "a", &[M1]).unwrap();
        let bad = Migration {
            version: 3,
            sql: "CREATE TABLE a_tmp (id INTEGER); INSERT INTO no_such_table_zz VALUES (1);",
        };
        let m4 = Migration {
            version: 4,
            sql: "CREATE TABLE a_after (id INTEGER);",
        };
        assert_eq!(
            migrate(&mut c, "a", &[M1, M2, bad, m4]),
            Err(StorageError::Sqlite)
        );
        assert_eq!(version_of(&c, "a"), Some(1));
        assert!(!table_exists(&c, "a_more"), "step 2 leaked");
        assert!(!table_exists(&c, "a_tmp"), "step 3 partial leaked");
        assert!(!table_exists(&c, "a_after"));
        // the same connection is usable afterwards (no dangling transaction)
        assert_eq!(migrate(&mut c, "a", &[M1, M2]), Ok(2));
    }

    #[test]
    fn failing_first_run_records_nothing() {
        let mut c = mem();
        let bad = Migration {
            version: 1,
            sql: "THIS IS NOT SQL;",
        };
        assert_eq!(migrate(&mut c, "a", &[bad]), Err(StorageError::Sqlite));
        assert_eq!(version_of(&c, "a"), None);
    }

    #[test]
    fn features_migrate_independently() {
        let mut c = mem();
        migrate(&mut c, "a", &[M1]).unwrap();
        let bad = Migration {
            version: 1,
            sql: "CREATE TABLE b_one (id INTEGER); SELECT * FROM nope_zz;",
        };
        assert_eq!(migrate(&mut c, "b", &[bad]), Err(StorageError::Sqlite));
        assert_eq!(version_of(&c, "a"), Some(1));
        assert_eq!(version_of(&c, "b"), None);
        assert!(!table_exists(&c, "b_one"));
        let b_ok = Migration {
            version: 1,
            sql: "CREATE TABLE b_one (id INTEGER);",
        };
        assert_eq!(migrate(&mut c, "b", &[b_ok]), Ok(1));
        assert_eq!(migrate(&mut c, "a", &[M1, M2]), Ok(2));
        assert_eq!(version_of(&c, "b"), Some(1));
    }

    #[test]
    fn newer_feature_does_not_block_other_features() {
        let mut c = mem();
        migrate(&mut c, "a", &[M1, M2]).unwrap();
        assert!(migrate(&mut c, "a", &[M1]).is_err());
        let b = Migration {
            version: 1,
            sql: "CREATE TABLE b_one (id INTEGER);",
        };
        assert_eq!(migrate(&mut c, "b", &[b]), Ok(1));
    }

    #[test]
    fn invalid_step_lists_rejected_before_any_write() {
        let mut c = mem();
        let dup = [M1, M1];
        let gap = [M1, M3];
        let from_two = [M2, M3];
        let desc = [M2, M1];
        let zero = [Migration {
            version: 0,
            sql: "SELECT 1;",
        }];
        assert_eq!(
            migrate(&mut c, "a", &dup),
            Err(StorageError::DuplicateVersion)
        );
        assert_eq!(
            migrate(&mut c, "a", &gap),
            Err(StorageError::NonContiguousVersions)
        );
        assert_eq!(
            migrate(&mut c, "a", &from_two),
            Err(StorageError::NonContiguousVersions)
        );
        assert_eq!(
            migrate(&mut c, "a", &desc),
            Err(StorageError::NonContiguousVersions)
        );
        assert_eq!(
            migrate(&mut c, "a", &zero),
            Err(StorageError::NonContiguousVersions)
        );
        assert_eq!(
            migrate(&mut c, "", &[M1]),
            Err(StorageError::InvalidFeature)
        );
        assert!(
            !table_exists(&c, "schema_versions"),
            "validation must run before any write"
        );
        assert!(!table_exists(&c, "a_items"));
    }

    #[test]
    fn file_open_sets_pragmas() {
        let dir = scratch("pragmas");
        let p = dir.join("core.sqlite");
        let c = open(p.to_str().unwrap(), &[]).unwrap();
        let s = |q: &str| -> String {
            c.query_row(q, [], |r| r.get::<_, rusqlite::types::Value>(0))
                .map(|v| match v {
                    rusqlite::types::Value::Integer(i) => i.to_string(),
                    rusqlite::types::Value::Text(t) => t,
                    _ => String::new(),
                })
                .unwrap()
        };
        assert_eq!(s("PRAGMA journal_mode"), "wal");
        assert_eq!(s("PRAGMA foreign_keys"), "1");
        assert_eq!(s("PRAGMA synchronous"), "1"); // NORMAL
        assert_eq!(s("PRAGMA busy_timeout"), BUSY_TIMEOUT_MS.to_string());
    }

    #[test]
    fn foreign_keys_are_enforced() {
        let mut c = mem();
        let m = Migration {
            version: 1,
            sql: "CREATE TABLE p (id INTEGER PRIMARY KEY); CREATE TABLE ch (pid INTEGER REFERENCES p(id));",
        };
        migrate(&mut c, "fk", &[m]).unwrap();
        assert!(c.execute("INSERT INTO ch VALUES (99)", []).is_err());
    }

    #[test]
    fn memory_works() {
        let mut c = open(":memory:", &[PathBuf::from(":memory:")]).unwrap();
        assert_eq!(migrate(&mut c, "a", &[M1]), Ok(1));
        let fk: i64 = c
            .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fk, 1);
    }

    #[test]
    fn reserved_path_refused_in_all_spellings() {
        let dir = scratch("reserved");
        let reserved = dir.join("tickets.sqlite");
        std::fs::write(&reserved, b"").unwrap();
        let before = std::fs::read(&reserved).unwrap();
        let rs = [reserved.clone()];
        let abs = reserved.to_str().unwrap().to_string();
        let mut spellings = vec![
            abs.clone(),
            format!("{}/./tickets.sqlite", dir.to_str().unwrap()),
            format!("{}/sub/../tickets.sqlite", dir.to_str().unwrap()),
            format!("{}/.//tickets.sqlite", dir.to_str().unwrap()),
        ];
        // relative spelling from the current directory
        let cwd = std::env::current_dir().unwrap();
        if let Ok(rel) = reserved.strip_prefix(&cwd) {
            spellings.push(rel.to_str().unwrap().to_string());
            spellings.push(format!("./{}", rel.to_str().unwrap()));
        }
        if cfg!(windows) {
            spellings.push(abs.to_uppercase());
            spellings.push(abs.replace('/', "\\"));
            spellings.push(abs.replace('\\', "/"));
            spellings.push(abs.to_lowercase());
        }
        for sp in &spellings {
            assert_eq!(
                open(sp, &rs).err(),
                Some(StorageError::ReservedPath),
                "spelling not refused: {sp}"
            );
        }
        assert!(std::fs::read(&reserved).unwrap() == before);
        assert!(!dir.join("tickets.sqlite-wal").exists());
    }

    #[test]
    fn reserved_nonexistent_path_and_trailing_separator_refused() {
        let dir = scratch("reserved2");
        let reserved = dir.join("rr.sqlite");
        let rs = [dir.join("other.sqlite"), reserved.clone()];
        let sp = format!("{}/x/../rr.sqlite", dir.to_str().unwrap());
        assert_eq!(open(&sp, &rs).err(), Some(StorageError::ReservedPath));
        // reserved given with a trailing separator is still the same path
        let rs2 = [PathBuf::from(format!("{}/", reserved.to_str().unwrap()))];
        assert_eq!(
            open(reserved.to_str().unwrap(), &rs2).err(),
            Some(StorageError::ReservedPath)
        );
        assert!(!reserved.exists(), "refused open must not create the file");
    }

    #[test]
    fn non_reserved_path_opens_and_creates_file() {
        let dir = scratch("ok");
        let reserved = [dir.join("tickets.sqlite"), dir.join("roles.sqlite")];
        let p = dir.join("core.sqlite");
        let _c = open(p.to_str().unwrap(), &reserved).unwrap();
        assert!(p.exists());
        assert!(!reserved[0].exists() && !reserved[1].exists());
    }

    #[test]
    fn empty_path_rejected() {
        assert_eq!(open("", &[]).err(), Some(StorageError::InvalidPath));
    }

    #[test]
    fn concurrent_migrations_on_one_file_do_not_corrupt() {
        let dir = scratch("concurrent");
        let p = dir.join("core.sqlite");
        let ps = p.to_str().unwrap().to_string();
        // create the file first so both threads race on migrate, not on creation
        drop(open(&ps, &[]).unwrap());
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let ps = ps.clone();
                let b = barrier.clone();
                std::thread::spawn(move || {
                    let mut c = open(&ps, &[]).unwrap();
                    b.wait();
                    migrate(&mut c, "a", &[M1, M2, M3])
                })
            })
            .collect();
        for h in handles {
            assert_eq!(h.join().unwrap(), Ok(3));
        }
        let c = open(&ps, &[]).unwrap();
        assert_eq!(version_of(&c, "a"), Some(3));
        let n: i64 = c
            .query_row("SELECT COUNT(*) FROM a_items", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "step 2 applied exactly once");
        let ic: String = c
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ic, "ok");
    }

    #[test]
    fn errors_carry_no_sql_or_path_text() {
        let mut c = mem();
        let bad = Migration {
            version: 1,
            sql: "INSERT INTO secret_table_marker_zz VALUES ('private_value_zz');",
        };
        let e = migrate(&mut c, "feat_marker_zz", &[bad]).unwrap_err();
        let dir = scratch("leak");
        let reserved = dir.join("leak_marker_zz.sqlite");
        let e2 = open(reserved.to_str().unwrap(), std::slice::from_ref(&reserved)).unwrap_err();
        let bad_open = open(dir.to_str().unwrap(), &[]).unwrap_err(); // a directory
        for err in [e, e2, bad_open] {
            let text = format!("{err:?} | {err}");
            for needle in [
                "marker_zz",
                "private_value",
                "INSERT",
                "k01-tests",
                "no such",
            ] {
                assert!(!text.contains(needle), "leaked {needle} in {text}");
            }
            assert!(text.len() < 80, "{text}");
        }
        assert_eq!(
            StorageError::Sqlite.to_string(),
            StorageError::Sqlite.code()
        );
    }

    #[test]
    fn error_codes_are_distinct_and_stable() {
        let all = [
            StorageError::Sqlite,
            StorageError::ReservedPath,
            StorageError::InvalidPath,
            StorageError::InvalidFeature,
            StorageError::DuplicateVersion,
            StorageError::NonContiguousVersions,
            StorageError::StoredVersionNewer,
            StorageError::CorruptStoredVersion,
            StorageError::PragmaNotApplied,
        ];
        let mut codes: Vec<_> = all.iter().map(|e| e.code()).collect();
        codes.sort();
        codes.dedup();
        assert_eq!(codes.len(), all.len());
        assert_eq!(
            StorageError::StoredVersionNewer.code(),
            "stored_version_newer"
        );
    }

    #[test]
    fn file_uri_spellings_refused_and_reserved_file_untouched() {
        let dir = scratch("uri");
        let reserved = dir.join("tickets.sqlite");
        {
            let c = Connection::open(&reserved).unwrap();
            c.execute_batch("CREATE TABLE t (x INTEGER); INSERT INTO t VALUES (42);")
                .unwrap();
        }
        let before = std::fs::read(&reserved).unwrap();
        let abs = reserved.to_str().unwrap().replace('\\', "/");
        let spellings = [
            format!("file:{abs}"),
            format!("file:///{abs}"),
            format!("file:{abs}?cache=shared"),
            format!("FILE:{abs}"),
            "file::memory:".to_string(),
        ];
        for sp in &spellings {
            assert!(
                open(sp, std::slice::from_ref(&reserved)).is_err(),
                "uri spelling accepted: {sp}"
            );
        }
        assert!(
            std::fs::read(&reserved).unwrap() == before,
            "reserved file changed"
        );
        assert!(!dir.join("tickets.sqlite-wal").exists());
    }

    #[test]
    fn unc_style_paths_are_refused() {
        assert_eq!(
            open("\\\\localhost\\C$\\x\\tickets.sqlite", &[]).err(),
            Some(StorageError::InvalidPath)
        );
        if cfg!(windows) {
            assert_eq!(
                open("//localhost/C$/x/tickets.sqlite", &[]).err(),
                Some(StorageError::InvalidPath)
            );
        }
    }

    #[test]
    fn windows_mixed_separator_unc_spellings_refused_and_reserved_untouched() {
        if !cfg!(windows) {
            return;
        }
        let dir = scratch("mixedunc");
        let reserved = dir.join("tickets.sqlite");
        {
            let c = Connection::open(&reserved).unwrap();
            c.execute_batch("CREATE TABLE t (x INTEGER); INSERT INTO t VALUES (42);")
                .unwrap();
        }
        let before = std::fs::read(&reserved).unwrap();
        let abs = reserved.to_str().unwrap();
        let share = format!("{}$", &abs[..1]);
        let rest = abs[2..].trim_start_matches(['\\', '/']);
        for lead in ["/\\", "\\/", "\\\\", "//"] {
            let sp = format!("{lead}localhost\\{share}\\{rest}");
            assert!(
                open(&sp, std::slice::from_ref(&reserved)).is_err(),
                "unc spelling accepted: {sp}"
            );
        }
        for sp in [
            "\\\\?\\UNC\\localhost\\C$\\x",
            "\\\\.\\C:\\x",
            "/\\?\\C:\\x",
        ] {
            assert!(open(sp, &[]).is_err(), "prefix accepted: {sp}");
        }
        assert!(
            std::fs::read(&reserved).unwrap() == before,
            "reserved changed"
        );
        let missing = dir.join("roles.sqlite");
        let mrest = missing.to_str().unwrap()[2..].trim_start_matches(['\\', '/']);
        let sp = format!("/\\localhost\\{share}\\{mrest}");
        assert!(open(&sp, std::slice::from_ref(&missing)).is_err());
        assert!(!missing.exists(), "reserved file created via UNC spelling");
    }

    #[test]
    fn windows_alternate_data_stream_spellings_refused() {
        if !cfg!(windows) {
            return;
        }
        let dir = scratch("ads");
        let d = dir.to_str().unwrap();
        let missing = dir.join("roles.sqlite");
        for sp in [
            format!("{d}/roles.sqlite:stream"),
            format!("{d}/roles.sqlite::$DATA"),
            format!("{d}/roles.sqlite:x:$DATA"),
        ] {
            assert_eq!(
                open(&sp, std::slice::from_ref(&missing)).err(),
                Some(StorageError::InvalidPath),
                "ads accepted: {sp}"
            );
            assert!(!missing.exists(), "reserved file created via {sp}");
        }
        let existing = dir.join("tickets.sqlite");
        std::fs::write(&existing, b"x").unwrap();
        let sp = format!("{d}/tickets.sqlite:stream");
        assert!(open(&sp, std::slice::from_ref(&existing)).is_err());
        assert_eq!(std::fs::read(&existing).unwrap(), b"x");
        // A plain drive colon still works.
        assert!(open(&format!("{d}/core.sqlite"), &[]).is_ok());
    }

    #[test]
    fn windows_trailing_dot_and_space_spellings_of_missing_reserved_file_refused() {
        if !cfg!(windows) {
            return;
        }
        let dir = scratch("trailing");
        let reserved = dir.join("roles.sqlite");
        let d = dir.to_str().unwrap();
        for sp in [
            format!("{d}/roles.sqlite."),
            format!("{d}/roles.sqlite "),
            format!("{d}/roles.sqlite. ."),
            format!("{d}/roles.sqlite../"),
        ] {
            assert_eq!(
                open(&sp, std::slice::from_ref(&reserved)).err(),
                Some(StorageError::ReservedPath),
                "not refused: {sp:?}"
            );
            assert!(!reserved.exists(), "reserved file created via {sp:?}");
        }
        assert_eq!(
            open(&format!("{d}/..."), &[]).err(),
            Some(StorageError::InvalidPath)
        );
    }

    #[test]
    fn step_that_commits_is_refused_and_no_later_step_runs() {
        let mut c = mem();
        let s1 = Migration {
            version: 1,
            sql: "CREATE TABLE t1 (x); COMMIT;",
        };
        let s2 = Migration {
            version: 2,
            sql: "CREATE TABLE t2 (x);",
        };
        assert_eq!(
            migrate(&mut c, "a", &[s1, s2]),
            Err(StorageError::StepEndedTransaction)
        );
        assert!(!table_exists(&c, "t2"), "later step ran");
        assert_eq!(version_of(&c, "a"), None, "version bumped");
    }

    #[test]
    fn step_that_commits_last_is_not_reported_as_success() {
        let mut c = mem();
        let s1 = Migration {
            version: 1,
            sql: "CREATE TABLE t1 (x); END;",
        };
        assert_eq!(
            migrate(&mut c, "a", &[s1]),
            Err(StorageError::StepEndedTransaction)
        );
        assert_eq!(version_of(&c, "a"), None);
    }

    #[test]
    fn step_that_rolls_back_is_refused_and_no_later_step_runs() {
        let mut c = mem();
        let s1 = Migration {
            version: 1,
            sql: "CREATE TABLE t1 (x);",
        };
        let s2 = Migration {
            version: 2,
            sql: "ROLLBACK;",
        };
        let s3 = Migration {
            version: 3,
            sql: "CREATE TABLE t3 (x);",
        };
        assert_eq!(
            migrate(&mut c, "a", &[s1, s2, s3]),
            Err(StorageError::StepEndedTransaction)
        );
        assert!(!table_exists(&c, "t3"), "later step ran");
        assert_eq!(version_of(&c, "a"), None);
        // connection still usable afterwards
        assert_eq!(migrate(&mut c, "b", &[M1]), Ok(1));
    }

    #[test]
    fn trigger_with_begin_end_inside_step_still_works() {
        let mut c = mem();
        let s1 = Migration {
            version: 1,
            sql: "CREATE TABLE t (x); CREATE TABLE log (y); \
                  CREATE TRIGGER tr AFTER INSERT ON t BEGIN INSERT INTO log VALUES (new.x); END;",
        };
        assert_eq!(migrate(&mut c, "a", &[s1]), Ok(1));
        c.execute("INSERT INTO t VALUES (7)", []).unwrap();
        let n: i64 = c
            .query_row("SELECT COUNT(*) FROM log", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn non_integer_stored_version_is_corrupt_not_sqlite() {
        for bad in ["'abc'", "1.5"] {
            let mut c = mem();
            migrate(&mut c, "a", &[M1]).unwrap();
            c.execute_batch(&format!(
                "UPDATE schema_versions SET version = {bad} WHERE feature = 'a';"
            ))
            .unwrap();
            assert_eq!(
                migrate(&mut c, "a", &[M1]),
                Err(StorageError::CorruptStoredVersion),
                "{bad}"
            );
        }
    }
}

#[cfg(test)]
#[path = "storage/voice_probe_tests.rs"]
mod voice_probe_tests;

/// Read-only probe tests. Every database is a synthetic file in a disposable directory; no
/// real store is opened. Fixtures use raw SQL so no call here goes through the core runner.
#[cfg(test)]
mod probe_tests {
    use super::{
        probe, Connection, MigrationFamily, ProbeRefusal, ProbeReport, ProbeStatus,
        MIGRATION_INVENTORY,
    };
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::SystemTime;

    const CORE_SCHEMA: &str = "CREATE TABLE schema_versions \
        (feature TEXT PRIMARY KEY, version INTEGER NOT NULL);";
    const TICKET_V1: &str = "CREATE TABLE ticket_schema(version INTEGER NOT NULL); \
        INSERT INTO ticket_schema VALUES(1); \
        CREATE TABLE tickets(id INTEGER PRIMARY KEY AUTOINCREMENT, \
        operation TEXT NOT NULL UNIQUE, guild TEXT NOT NULL, opener TEXT NOT NULL, \
        kind TEXT NOT NULL, status TEXT NOT NULL, channel TEXT UNIQUE, \
        greeting TEXT NOT NULL DEFAULT 'pending'); \
        INSERT INTO tickets(operation,guild,opener,kind,status,greeting) \
        VALUES('op1','1','2','support','active','sent');";

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "mig-probe-{tag}-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn db(&self) -> PathBuf {
            self.0.join("store.sqlite")
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn build(path: &Path, sql: &str) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(sql).unwrap();
    }

    fn build_wal(path: &Path, sql: &str) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(&format!("PRAGMA journal_mode = WAL; {sql}"))
            .unwrap();
    }

    fn versions(rows: &[(&str, i64)]) -> String {
        let mut sql = String::from(CORE_SCHEMA);
        for (feature, version) in rows {
            sql.push_str(&format!(
                "INSERT INTO schema_versions VALUES('{feature}', {version});"
            ));
        }
        sql
    }

    /// Name, length and modified time of every entry, so a new sidecar or a touched file shows.
    fn listing(dir: &Path) -> Vec<(String, u64, SystemTime)> {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let meta = entry.metadata().unwrap();
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    meta.len(),
                    meta.modified().unwrap(),
                )
            })
            .collect();
        entries.sort();
        entries
    }

    fn names(dir: &Path) -> Vec<String> {
        listing(dir).into_iter().map(|(name, ..)| name).collect()
    }

    fn report<'a>(reports: &'a [ProbeReport], feature: &str) -> &'a ProbeReport {
        let found: Vec<_> = reports.iter().filter(|r| r.feature == feature).collect();
        assert_eq!(found.len(), 1, "one report for {feature}");
        found[0]
    }

    fn only(reports: &[ProbeReport]) -> &ProbeReport {
        assert_eq!(reports.len(), 1);
        &reports[0]
    }

    fn refused(reason: ProbeRefusal) -> ProbeStatus {
        ProbeStatus::Refused(reason)
    }

    fn all_refused(reports: &[ProbeReport], reason: ProbeRefusal) {
        assert!(!reports.is_empty());
        for r in reports {
            assert_eq!(r.status, refused(reason), "{}", r.feature);
            assert!(!r.destructive, "{}", r.feature);
        }
    }

    /// The probe must neither change the file nor add or touch a sidecar.
    fn assert_untouched(dir: &Path, family: MigrationFamily, path: &Path) -> Vec<ProbeReport> {
        let bytes = std::fs::read(path).unwrap();
        let before = listing(dir);
        let reports = probe(family, path);
        assert_eq!(std::fs::read(path).unwrap(), bytes, "file bytes changed");
        assert_eq!(listing(dir), before, "directory entries or mtimes changed");
        reports
    }

    #[test]
    fn missing_file_is_absent_for_every_family_and_stays_missing() {
        let dir = Scratch::new("absent");
        for family in [
            MigrationFamily::Core,
            MigrationFamily::Ticket,
            MigrationFamily::ReactionRole,
        ] {
            let reports = probe(family, &dir.db());
            let expected: Vec<_> = MIGRATION_INVENTORY
                .iter()
                .filter(|e| e.family == family)
                .collect();
            assert_eq!(reports.len(), expected.len());
            for (r, e) in reports.iter().zip(expected) {
                assert_eq!((r.family, r.feature), (family, e.feature));
                assert_eq!(r.status, ProbeStatus::Absent);
                assert_eq!(r.from, None);
                assert_eq!(r.to, e.latest.map(|v| v as u32));
                assert!(!r.destructive);
            }
        }
        assert!(names(&dir.0).is_empty(), "probe must not create a file");
    }

    #[test]
    fn core_empty_existing_file_is_pending_from_zero() {
        let dir = Scratch::new("core-empty");
        std::fs::File::create(dir.db()).unwrap();
        let reports = assert_untouched(&dir.0, MigrationFamily::Core, &dir.db());
        assert_eq!(
            reports.len(),
            MIGRATION_INVENTORY
                .iter()
                .filter(|e| e.family == MigrationFamily::Core)
                .count()
        );
        for r in &reports {
            assert_eq!(r.status, ProbeStatus::Pending, "{}", r.feature);
            assert_eq!(r.from, Some(0));
            assert!(r.to.unwrap() >= 1 && !r.destructive);
        }
        assert_eq!(report(&reports, "bump").to, Some(2));
    }

    #[test]
    fn core_reports_each_feature_independently() {
        let dir = Scratch::new("core-mixed");
        build(
            &dir.db(),
            &versions(&[
                ("activity", 1),
                ("bump", 1),
                ("voice_rooms", 3),
                ("retired_feature", 9),
            ]),
        );
        let reports = assert_untouched(&dir.0, MigrationFamily::Core, &dir.db());
        let activity = report(&reports, "activity");
        assert_eq!(activity.status, ProbeStatus::Current);
        assert_eq!((activity.from, activity.to), (Some(1), Some(1)));
        let bump = report(&reports, "bump");
        assert_eq!(bump.status, ProbeStatus::Pending);
        assert_eq!(
            (bump.from, bump.to, bump.destructive),
            (Some(1), Some(2), false)
        );
        let jobs = report(&reports, "jobs");
        assert_eq!(jobs.status, ProbeStatus::Pending);
        assert_eq!((jobs.from, jobs.to), (Some(0), Some(1)));
        let voice = report(&reports, "voice_rooms");
        assert_eq!(voice.status, refused(ProbeRefusal::NewerVersion));
        assert_eq!((voice.from, voice.to), (Some(3), Some(2)));
        assert!(reports.iter().all(|r| r.family == MigrationFamily::Core));
        assert!(
            reports.iter().all(|r| r.feature != "retired_feature"),
            "unknown rows are not reported"
        );
    }

    #[test]
    fn core_unusable_stored_versions_refuse_only_that_feature() {
        let dir = Scratch::new("core-corrupt");
        // Loose typing lets a text, a real and a negative value reach an INTEGER column.
        build(
            &dir.db(),
            &format!(
                "{CORE_SCHEMA} INSERT INTO schema_versions VALUES('activity','x'), \
                 ('bump', 1.5), ('jobs', -1), ('embeds', 99999999999), ('levels', 1);"
            ),
        );
        let reports = probe(MigrationFamily::Core, &dir.db());
        for feature in ["activity", "bump", "jobs"] {
            assert_eq!(
                report(&reports, feature).status,
                refused(ProbeRefusal::CorruptVersion),
                "{feature}"
            );
            assert_eq!(report(&reports, feature).from, None);
        }
        assert_eq!(
            report(&reports, "embeds").status,
            refused(ProbeRefusal::CorruptVersion)
        );
        assert_eq!(report(&reports, "levels").status, ProbeStatus::Current);
    }

    #[test]
    fn core_unversioned_existing_schema_is_refused() {
        let dir = Scratch::new("core-unversioned");
        build(&dir.db(), "CREATE TABLE some_table(id INTEGER);");
        let reports = assert_untouched(&dir.0, MigrationFamily::Core, &dir.db());
        all_refused(&reports, ProbeRefusal::UnversionedSchema);
    }

    #[test]
    fn core_version_table_with_unknown_shape_is_refused() {
        let dir = Scratch::new("core-shape");
        build(
            &dir.db(),
            "CREATE TABLE schema_versions(feature TEXT, version TEXT, note TEXT); \
             INSERT INTO schema_versions VALUES('activity','1','n');",
        );
        let reports = probe(MigrationFamily::Core, &dir.db());
        all_refused(&reports, ProbeRefusal::UnknownLayout);
    }

    #[test]
    fn non_database_and_non_file_are_refused() {
        let dir = Scratch::new("garbage");
        std::fs::write(dir.db(), vec![b'x'; 4096]).unwrap();
        for family in [
            MigrationFamily::Core,
            MigrationFamily::Ticket,
            MigrationFamily::ReactionRole,
        ] {
            all_refused(&probe(family, &dir.db()), ProbeRefusal::CorruptStore);
        }
        std::fs::write(dir.db(), b"short").unwrap();
        all_refused(
            &probe(MigrationFamily::Core, &dir.db()),
            ProbeRefusal::CorruptStore,
        );
        let folder = dir.0.join("a_directory");
        std::fs::create_dir(&folder).unwrap();
        all_refused(
            &probe(MigrationFamily::Core, &folder),
            ProbeRefusal::Unreadable,
        );
    }

    #[test]
    fn ticket_fresh_existing_file_is_pending_creation_not_destructive() {
        let dir = Scratch::new("ticket-empty");
        std::fs::File::create(dir.db()).unwrap();
        let reports = assert_untouched(&dir.0, MigrationFamily::Ticket, &dir.db());
        let r = only(&reports);
        assert_eq!(
            (r.family, r.feature),
            (MigrationFamily::Ticket, "ticket_schema")
        );
        assert_eq!(r.status, ProbeStatus::Pending);
        assert_eq!((r.from, r.to, r.destructive), (None, Some(2), false));
    }

    #[test]
    fn ticket_v1_is_pending_and_destructive_until_the_real_migration_runs() {
        let dir = Scratch::new("ticket-v1");
        build(&dir.db(), TICKET_V1);
        let reports = assert_untouched(&dir.0, MigrationFamily::Ticket, &dir.db());
        let r = only(&reports);
        assert_eq!(r.status, ProbeStatus::Pending);
        assert_eq!((r.from, r.to, r.destructive), (Some(1), Some(2), true));
    }

    #[tokio::test]
    async fn ticket_probe_agrees_with_the_real_repository_schema() {
        let dir = Scratch::new("ticket-real");
        build(&dir.db(), TICKET_V1);
        let path = dir.db();
        let repo = crate::tickets::repository::Repository::open(path.to_str().unwrap())
            .await
            .unwrap();
        drop(repo);
        let migrated = probe(MigrationFamily::Ticket, &path);
        assert_eq!(only(&migrated).status, ProbeStatus::Current);

        let fresh = Scratch::new("ticket-fresh");
        let path = fresh.db();
        let repo = crate::tickets::repository::Repository::open(path.to_str().unwrap())
            .await
            .unwrap();
        drop(repo);
        let created = assert_untouched(&fresh.0, MigrationFamily::Ticket, &path);
        let r = only(&created);
        assert_eq!(r.status, ProbeStatus::Current);
        assert_eq!((r.from, r.to, r.destructive), (Some(2), Some(2), false));
    }

    #[test]
    fn ticket_newer_or_unusable_versions_are_refused() {
        let cases: [(&str, ProbeRefusal, Option<u32>); 6] = [
            (
                "UPDATE ticket_schema SET version=3;",
                ProbeRefusal::NewerVersion,
                Some(3),
            ),
            (
                "UPDATE ticket_schema SET version=0;",
                ProbeRefusal::CorruptVersion,
                None,
            ),
            (
                "UPDATE ticket_schema SET version=-2;",
                ProbeRefusal::CorruptVersion,
                None,
            ),
            (
                "UPDATE ticket_schema SET version='two';",
                ProbeRefusal::CorruptVersion,
                None,
            ),
            (
                "UPDATE ticket_schema SET version=2.5;",
                ProbeRefusal::CorruptVersion,
                None,
            ),
            (
                "INSERT INTO ticket_schema VALUES(2);",
                ProbeRefusal::CorruptVersion,
                None,
            ),
        ];
        for (index, (sql, reason, from)) in cases.into_iter().enumerate() {
            let dir = Scratch::new(&format!("ticket-version-{index}"));
            build(&dir.db(), &format!("{TICKET_V1} {sql}"));
            let reports = probe(MigrationFamily::Ticket, &dir.db());
            let r = only(&reports);
            assert_eq!(r.status, refused(reason), "{sql}");
            assert_eq!((r.from, r.destructive), (from, false), "{sql}");
        }
    }

    #[test]
    fn ticket_unversioned_or_unknown_layouts_are_refused() {
        let unversioned = Scratch::new("ticket-unversioned");
        build(
            &unversioned.db(),
            "CREATE TABLE tickets(id INTEGER PRIMARY KEY, guild TEXT);",
        );
        let reports = probe(MigrationFamily::Ticket, &unversioned.db());
        assert_eq!(
            only(&reports).status,
            refused(ProbeRefusal::UnversionedSchema)
        );

        let empty_version = Scratch::new("ticket-empty-version");
        build(
            &empty_version.db(),
            "CREATE TABLE ticket_schema(version INTEGER NOT NULL); \
             CREATE TABLE tickets(id INTEGER PRIMARY KEY);",
        );
        let reports = probe(MigrationFamily::Ticket, &empty_version.db());
        assert_eq!(
            only(&reports).status,
            refused(ProbeRefusal::UnversionedSchema)
        );

        // A v1 table with a column the rebuild does not copy would lose that column.
        let extra = Scratch::new("ticket-extra-column");
        build(
            &extra.db(),
            &format!("{TICKET_V1} ALTER TABLE tickets ADD COLUMN note TEXT;"),
        );
        let reports = probe(MigrationFamily::Ticket, &extra.db());
        let r = only(&reports);
        assert_eq!(r.status, refused(ProbeRefusal::UnknownLayout));
        assert!(!r.destructive);

        let missing = Scratch::new("ticket-missing-table");
        build(
            &missing.db(),
            "CREATE TABLE ticket_schema(version INTEGER NOT NULL); \
             INSERT INTO ticket_schema VALUES(2);",
        );
        let reports = probe(MigrationFamily::Ticket, &missing.db());
        assert_eq!(only(&reports).status, refused(ProbeRefusal::UnknownLayout));

        let shape = Scratch::new("ticket-version-shape");
        build(
            &shape.db(),
            "CREATE TABLE ticket_schema(version INTEGER NOT NULL, extra TEXT); \
             INSERT INTO ticket_schema VALUES(2, 'x');",
        );
        let reports = probe(MigrationFamily::Ticket, &shape.db());
        assert_eq!(only(&reports).status, refused(ProbeRefusal::UnknownLayout));
    }

    #[test]
    fn reaction_roles_current_when_layout_matches_the_real_schema() {
        let dir = Scratch::new("rr-current");
        {
            let conn = Connection::open(dir.db()).unwrap();
            crate::role_menus::reactions::init_schema(&conn).unwrap();
        }
        let reports = assert_untouched(&dir.0, MigrationFamily::ReactionRole, &dir.db());
        let r = only(&reports);
        assert_eq!(
            (r.family, r.feature),
            (MigrationFamily::ReactionRole, "reaction_roles")
        );
        assert_eq!(r.status, ProbeStatus::Current);
        assert_eq!((r.from, r.to, r.destructive), (None, None, false));
    }

    #[test]
    fn reaction_roles_empty_file_is_pending_and_unknown_layouts_are_refused() {
        let empty = Scratch::new("rr-empty");
        std::fs::File::create(empty.db()).unwrap();
        let reports = probe(MigrationFamily::ReactionRole, &empty.db());
        assert_eq!(only(&reports).status, ProbeStatus::Pending);

        let good = "guild_id TEXT NOT NULL, channel_id TEXT NOT NULL, message_id TEXT NOT NULL, \
                    emoji_key TEXT NOT NULL, role_id TEXT NOT NULL, created_by TEXT NOT NULL, \
                    created_at INTEGER NOT NULL";
        let key = "PRIMARY KEY (message_id, emoji_key, role_id)";
        let layouts = [
            // Missing column.
            "CREATE TABLE reaction_roles(guild_id TEXT NOT NULL, channel_id TEXT NOT NULL, \
             message_id TEXT NOT NULL, emoji_key TEXT NOT NULL, role_id TEXT NOT NULL, \
             created_at INTEGER NOT NULL, PRIMARY KEY (message_id, emoji_key, role_id));"
                .to_string(),
            // Extra column.
            format!("CREATE TABLE reaction_roles({good}, note TEXT, {key});"),
            // Different key.
            format!("CREATE TABLE reaction_roles({good}, PRIMARY KEY (message_id, emoji_key));"),
            // Different type.
            format!(
                "CREATE TABLE reaction_roles({}, {key});",
                good.replace("created_at INTEGER", "created_at TEXT")
            ),
            // Different nullability.
            format!(
                "CREATE TABLE reaction_roles({}, {key});",
                good.replace("created_by TEXT NOT NULL", "created_by TEXT")
            ),
            // Foreign table only.
            "CREATE TABLE something_else(id INTEGER);".to_string(),
        ];
        for (index, sql) in layouts.iter().enumerate() {
            let dir = Scratch::new(&format!("rr-layout-{index}"));
            build(&dir.db(), sql);
            let reports = probe(MigrationFamily::ReactionRole, &dir.db());
            assert_eq!(
                only(&reports).status,
                refused(ProbeRefusal::UnknownLayout),
                "layout {index}"
            );
        }
    }

    #[test]
    fn a_store_of_another_family_is_not_misidentified() {
        let core = Scratch::new("wrong-core");
        build(&core.db(), &versions(&[("activity", 1)]));
        let reports = probe(MigrationFamily::Ticket, &core.db());
        assert_eq!(
            only(&reports).status,
            refused(ProbeRefusal::UnversionedSchema)
        );
        let reports = probe(MigrationFamily::ReactionRole, &core.db());
        assert_eq!(only(&reports).status, refused(ProbeRefusal::UnknownLayout));

        let ticket = Scratch::new("wrong-ticket");
        build(&ticket.db(), TICKET_V1);
        all_refused(
            &probe(MigrationFamily::Core, &ticket.db()),
            ProbeRefusal::UnversionedSchema,
        );
    }

    #[test]
    fn quiescent_wal_fixture_is_read_without_creating_sidecars() {
        let dir = Scratch::new("wal-quiet");
        build_wal(&dir.db(), &versions(&[("activity", 1), ("bump", 1)]));
        assert_eq!(names(&dir.0), ["store.sqlite"], "fixture must be quiescent");
        let reports = assert_untouched(&dir.0, MigrationFamily::Core, &dir.db());
        assert_eq!(report(&reports, "bump").status, ProbeStatus::Pending);
        assert_eq!(report(&reports, "activity").status, ProbeStatus::Current);
        assert_eq!(names(&dir.0), ["store.sqlite"]);

        let ticket = Scratch::new("wal-ticket");
        build_wal(&ticket.db(), TICKET_V1);
        assert_eq!(names(&ticket.0), ["store.sqlite"]);
        let reports = assert_untouched(&ticket.0, MigrationFamily::Ticket, &ticket.db());
        assert_eq!(only(&reports).status, ProbeStatus::Pending);
        assert!(only(&reports).destructive);
        assert_eq!(names(&ticket.0), ["store.sqlite"]);
    }

    #[test]
    fn quiescent_rollback_journal_fixture_is_read_without_sidecars() {
        let dir = Scratch::new("journal-quiet");
        build(&dir.db(), &versions(&[("activity", 1)]));
        assert_eq!(names(&dir.0), ["store.sqlite"]);
        let reports = assert_untouched(&dir.0, MigrationFamily::Core, &dir.db());
        assert_eq!(report(&reports, "activity").status, ProbeStatus::Current);
        assert_eq!(names(&dir.0), ["store.sqlite"]);
    }

    /// Open a writer that holds `BEGIN IMMEDIATE` with an uncommitted version bump.
    fn writer_with_uncommitted_bump(path: &Path, wal: bool) -> Connection {
        let writer = Connection::open(path).unwrap();
        if wal {
            writer
                .execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;")
                .unwrap();
        }
        writer.execute_batch(&versions(&[("activity", 1)])).unwrap();
        writer
            .execute_batch(
                "BEGIN IMMEDIATE; UPDATE schema_versions SET version = 2 WHERE feature = 'activity';",
            )
            .unwrap();
        writer
    }

    #[test]
    fn competing_immediate_writer_does_not_block_or_leak_uncommitted_version() {
        // A live WAL writer is covered by `live_wal_writer_is_refused_without_any_change`:
        // reading a WAL database writes its shared-memory file, so it is never opened.
        let dir = Scratch::new("writer-journal");
        let writer = writer_with_uncommitted_bump(&dir.db(), false);
        let reports = probe(MigrationFamily::Core, &dir.db());
        let activity = report(&reports, "activity");
        assert_eq!(activity.status, ProbeStatus::Current);
        assert_eq!(activity.from, Some(1));
        // The writer still owns the lock: the probe never took or released it.
        writer.execute_batch("COMMIT").unwrap();
        let after = probe(MigrationFamily::Core, &dir.db());
        let activity = report(&after, "activity");
        assert_eq!(activity.status, refused(ProbeRefusal::NewerVersion));
        assert_eq!(activity.from, Some(2));
    }

    /// Name, length, modified time and bytes of every entry. Windows refuses to read a
    /// `-shm` file while a transaction holds its lock; those bytes are `None`.
    fn contents(dir: &Path) -> Vec<(String, u64, SystemTime, Option<Vec<u8>>)> {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let meta = entry.metadata().unwrap();
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    meta.len(),
                    meta.modified().unwrap(),
                    std::fs::read(entry.path()).ok(),
                )
            })
            .collect();
        entries.sort();
        entries
    }

    #[test]
    fn live_wal_writer_is_refused_without_any_change() {
        let dir = Scratch::new("writer-wal-refused");
        let writer = writer_with_uncommitted_bump(&dir.db(), true);
        assert_eq!(
            names(&dir.0),
            ["store.sqlite", "store.sqlite-shm", "store.sqlite-wal"],
            "fixture must hold all three files"
        );
        let before = contents(&dir.0);
        for family in [
            MigrationFamily::Core,
            MigrationFamily::Ticket,
            MigrationFamily::ReactionRole,
        ] {
            all_refused(&probe(family, &dir.db()), ProbeRefusal::WalPresent);
        }
        assert!(
            contents(&dir.0) == before,
            "bytes, mtimes or listing changed"
        );
        // A committed change does not make the sidecars harmless.
        writer.execute_batch("COMMIT").unwrap();
        let before = contents(&dir.0);
        all_refused(
            &probe(MigrationFamily::Core, &dir.db()),
            ProbeRefusal::WalPresent,
        );
        assert!(
            contents(&dir.0) == before,
            "bytes, mtimes or listing changed"
        );
    }

    #[test]
    fn leftover_wal_without_shared_memory_is_ambiguous_and_stays_untouched() {
        let live = Scratch::new("wal-live");
        let writer = Connection::open(live.db()).unwrap();
        writer
            .execute_batch(&format!(
                "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0; {}",
                versions(&[("activity", 1)])
            ))
            .unwrap();
        // Copy the main file and the log as a crash would leave them, without the -shm file.
        let crashed = Scratch::new("wal-crashed");
        std::fs::copy(live.db(), crashed.db()).unwrap();
        let mut wal = live.db().into_os_string();
        wal.push("-wal");
        let mut copy = crashed.db().into_os_string();
        copy.push("-wal");
        std::fs::copy(&wal, &copy).unwrap();
        assert!(
            std::fs::metadata(&copy).unwrap().len() > 0,
            "log must hold commits"
        );
        let before = listing(&crashed.0);
        let reports = probe(MigrationFamily::Core, &crashed.db());
        all_refused(&reports, ProbeRefusal::WalPresent);
        assert_eq!(listing(&crashed.0), before, "no sidecar may be created");
        drop(writer);
    }

    #[test]
    fn awkward_directory_names_still_read_a_quiescent_wal_file_untouched() {
        let dir = Scratch::new("odd #1 100%");
        build_wal(&dir.db(), &versions(&[("activity", 1)]));
        assert_eq!(names(&dir.0), ["store.sqlite"]);
        let reports = assert_untouched(&dir.0, MigrationFamily::Core, &dir.db());
        assert_eq!(report(&reports, "activity").status, ProbeStatus::Current);
        assert_eq!(names(&dir.0), ["store.sqlite"]);
    }

    #[test]
    fn logs_or_journals_that_do_not_match_the_header_are_ambiguous() {
        let rollback = Scratch::new("rollback-with-log");
        build(&rollback.db(), &versions(&[("activity", 1)]));
        let mut log = rollback.db().into_os_string();
        log.push("-wal");
        std::fs::write(&log, b"log without a matching header").unwrap();
        let before = listing(&rollback.0);
        all_refused(
            &probe(MigrationFamily::Core, &rollback.db()),
            ProbeRefusal::WalPresent,
        );
        assert_eq!(listing(&rollback.0), before);

        let wal = Scratch::new("wal-with-journal");
        build_wal(&wal.db(), &versions(&[("activity", 1)]));
        let mut journal = wal.db().into_os_string();
        journal.push("-journal");
        std::fs::write(&journal, b"journal beside a WAL header").unwrap();
        let before = listing(&wal.0);
        all_refused(
            &probe(MigrationFamily::Core, &wal.db()),
            ProbeRefusal::AmbiguousWal,
        );
        assert_eq!(listing(&wal.0), before);

        let empty = Scratch::new("empty-with-log");
        std::fs::File::create(empty.db()).unwrap();
        let mut log = empty.db().into_os_string();
        log.push("-wal");
        std::fs::write(&log, b"orphan log").unwrap();
        all_refused(
            &probe(MigrationFamily::ReactionRole, &empty.db()),
            ProbeRefusal::WalPresent,
        );
    }

    #[test]
    fn refusal_codes_are_stable_and_distinct() {
        let reasons = [
            ProbeRefusal::Unreadable,
            ProbeRefusal::CorruptStore,
            ProbeRefusal::UnversionedSchema,
            ProbeRefusal::UnknownLayout,
            ProbeRefusal::CorruptVersion,
            ProbeRefusal::NewerVersion,
            ProbeRefusal::AmbiguousWal,
            ProbeRefusal::WalPresent,
            ProbeRefusal::Busy,
            ProbeRefusal::ChangedDuringProbe,
        ];
        let codes: std::collections::BTreeSet<_> = reasons.iter().map(|r| r.code()).collect();
        assert_eq!(codes.len(), reasons.len());
        assert!(codes
            .iter()
            .all(|c| c.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')));
    }

    #[test]
    fn output_never_carries_paths_or_stored_values() {
        let dir = Scratch::new("LEAKCHECK-path");
        build(
            &dir.db(),
            &format!(
                "{} INSERT INTO schema_versions VALUES('sentinel_feature_zzz', 5);",
                versions(&[("activity", 1)])
            ),
        );
        let mut text = String::new();
        for family in [
            MigrationFamily::Core,
            MigrationFamily::Ticket,
            MigrationFamily::ReactionRole,
        ] {
            text.push_str(&format!("{:?}", probe(family, &dir.db())));
        }
        assert!(!text.contains("LEAKCHECK"));
        assert!(!text.contains("sentinel_feature_zzz"));
        assert!(!text.contains(dir.0.to_str().unwrap()));
    }
}
