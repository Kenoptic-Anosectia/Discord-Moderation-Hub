use super::{
    open_read_only, probe, sidecar, Connection, MigrationFamily, ProbeRefusal, ProbeReport,
    ProbeStatus,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "voice-probe-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn db(&self) -> PathBuf {
        self.0.join("synthetic.sqlite")
    }

    fn snapshot(&self) -> Vec<(std::ffi::OsString, SystemTime, Vec<u8>)> {
        let mut entries: Vec<_> = fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (
                    entry.file_name(),
                    entry.metadata().unwrap().modified().unwrap(),
                    fs::read(entry.path()).unwrap(),
                )
            })
            .collect();
        entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        entries
    }

    /// Names and kinds only, for entries that may be folders.
    fn snapshot_entries(&self) -> Vec<(std::ffi::OsString, bool, SystemTime)> {
        let mut entries: Vec<_> = fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let meta = entry.metadata().unwrap();
                (entry.file_name(), meta.is_dir(), meta.modified().unwrap())
            })
            .collect();
        entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        entries
    }

    fn probe_untouched(&self) -> Vec<ProbeReport> {
        let before = self.snapshot();
        let reports = probe(MigrationFamily::Core, &self.db());
        let after = self.snapshot();
        assert_eq!(before.len(), after.len(), "directory entry count changed");
        for ((name, mtime, bytes), (new_name, new_mtime, new_bytes)) in before.iter().zip(&after) {
            assert_eq!(name, new_name, "directory entry changed");
            assert_eq!(mtime, new_mtime, "file mtime changed: {name:?}");
            assert!(bytes == new_bytes, "file bytes changed: {name:?}");
        }
        reports
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn current(path: &Path, wal: bool) -> Connection {
    let mut conn = Connection::open(path).unwrap();
    if wal {
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")
            .unwrap();
    }
    crate::jobs::queue::init(&mut conn).unwrap();
    crate::voice_rooms::repository::migrate(&mut conn).unwrap();
    conn
}

fn selected(reports: &[ProbeReport], feature: &str) -> ProbeStatus {
    reports
        .iter()
        .find(|row| row.feature == feature)
        .unwrap()
        .status
}

#[test]
fn voice_current_restart_has_zero_write_trace() {
    for wal in [false, true] {
        let fixture = Fixture::new();
        drop(current(&fixture.db(), wal));
        assert_eq!(fixture.snapshot().len(), 1, "fixture is quiescent");
        let reports = fixture.probe_untouched();
        for feature in ["jobs", "voice_rooms"] {
            assert_eq!(selected(&reports, feature), ProbeStatus::Current);
        }
    }
}

fn assert_all_wal_present(reports: &[ProbeReport]) {
    assert!(!reports.is_empty());
    for row in reports {
        assert_eq!(
            row.status,
            ProbeStatus::Refused(ProbeRefusal::WalPresent),
            "{}",
            row.feature
        );
    }
}

#[test]
fn voice_current_with_live_wal_is_refused_wal_present_with_zero_write_trace() {
    let fixture = Fixture::new();
    let writer = current(&fixture.db(), true);
    assert_eq!(fixture.snapshot().len(), 3, "fixture has both WAL sidecars");
    assert_all_wal_present(&fixture.probe_untouched());
    writer
        .execute_batch("UPDATE schema_versions SET version = 3 WHERE feature = 'voice_rooms';")
        .unwrap();
    assert_all_wal_present(&fixture.probe_untouched());
}

#[test]
fn voice_pending_with_live_wal_is_refused_without_writes() {
    let fixture = Fixture::new();
    let writer = current(&fixture.db(), true);
    writer
        .execute_batch("UPDATE schema_versions SET version = 1 WHERE feature = 'voice_rooms';")
        .unwrap();
    assert_all_wal_present(&fixture.probe_untouched());
}

#[test]
fn voice_probe_refuses_any_sidecar_without_opening_the_store() {
    // Every spelling of "a -wal or -shm exists": empty, non-empty, alone, and as a folder.
    for (suffix, content) in [
        ("-wal", Some(&b""[..])),
        ("-wal", Some(&b"not a log"[..])),
        ("-shm", Some(&b""[..])),
        ("-shm", Some(&b"not an index"[..])),
        ("-wal", None),
    ] {
        let fixture = Fixture::new();
        drop(current(&fixture.db(), false));
        let extra = sidecar(&fixture.db(), suffix);
        match content {
            Some(bytes) => fs::write(&extra, bytes).unwrap(),
            None => fs::create_dir(&extra).unwrap(),
        }
        let before = (fixture.snapshot_entries(), fs::read(fixture.db()).unwrap());
        assert_all_wal_present(&probe(MigrationFamily::Core, &fixture.db()));
        assert!(
            before == (fixture.snapshot_entries(), fs::read(fixture.db()).unwrap()),
            "{suffix} {content:?} changed"
        );
    }
}

#[test]
fn voice_probe_refuses_a_sidecar_even_when_the_store_is_missing() {
    let fixture = Fixture::new();
    fs::write(sidecar(&fixture.db(), "-wal"), b"orphan").unwrap();
    let before = fixture.snapshot();
    assert_all_wal_present(&probe(MigrationFamily::Core, &fixture.db()));
    assert!(before == fixture.snapshot());
    assert!(!fixture.db().exists(), "the store must not be created");
}

#[test]
fn voice_probe_connections_are_read_only_handles() {
    // A write-capable open of the main file would report `false` here.
    for immutable in [false, true] {
        let fixture = Fixture::new();
        drop(current(&fixture.db(), false));
        let conn = open_read_only(&fixture.db(), immutable).unwrap();
        assert!(conn.is_readonly("main").unwrap(), "immutable={immutable}");
        assert!(conn.execute_batch("CREATE TABLE t(x)").is_err());
    }
    let fixture = Fixture::new();
    assert!(open_read_only(&fixture.db(), false).is_err());
    assert!(!fixture.db().exists(), "an open must not create the store");
}

#[test]
fn voice_probe_refuses_leftover_wal_and_shm_without_touching_either() {
    let source = Fixture::new();
    let writer = current(&source.db(), true);
    let fixture = Fixture::new();
    fs::copy(source.db(), fixture.db()).unwrap();
    for suffix in ["-wal", "-shm"] {
        assert!(
            fs::copy(
                sidecar(&source.db(), suffix),
                sidecar(&fixture.db(), suffix)
            )
            .unwrap()
                > 0
        );
    }
    drop(writer);
    assert_all_wal_present(&fixture.probe_untouched());
}

#[test]
fn voice_probe_identity_changes_when_header_changes_at_same_size_and_mtime() {
    let fixture = Fixture::new();
    let path = fixture.db();
    drop(current(&path, false));
    let before = super::snapshot(&path).unwrap();
    assert!(before.is_some());
    assert!(before == super::probe_with_identity(MigrationFamily::Core, &path).0);
    let metadata = fs::metadata(&path).unwrap();
    let writer = Connection::open(&path).unwrap();
    writer.execute_batch("PRAGMA user_version = 1").unwrap();
    drop(writer);
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(metadata.modified().unwrap())
        .unwrap();
    assert_eq!(fs::metadata(&path).unwrap().len(), metadata.len());
    assert_eq!(
        fs::metadata(&path).unwrap().modified().unwrap(),
        metadata.modified().unwrap()
    );
    assert!(
        before != super::snapshot(&path).unwrap(),
        "identity missed changed header"
    );
}

#[test]
fn voice_probe_refuses_orphan_table_even_with_a_marker_for_jobs() {
    let fixture = Fixture::new();
    let conn = current(&fixture.db(), false);
    conn.execute_batch("DELETE FROM schema_versions WHERE feature = 'voice_rooms';")
        .unwrap();
    drop(conn);
    assert_eq!(
        selected(&fixture.probe_untouched(), "voice_rooms"),
        ProbeStatus::Refused(ProbeRefusal::UnversionedSchema)
    );
}
