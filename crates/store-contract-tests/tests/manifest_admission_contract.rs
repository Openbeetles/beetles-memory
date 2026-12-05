#![cfg(feature = "sqlite-store")]
mod support;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use bm_core::budget::StoreRuntimeBudget;
use bm_core::memory::{
    LongTermMemoryDraft, LongTermMemoryKind, LongTermMemoryProvenance, MemoryEvidenceAuthority,
    MemorySubjectVisibilityPolicy, MEMORY_FACET_INDEX_NAMESPACE,
};
use bm_core::platform::Platform;
use bm_sdk::nonproduction_replay_harness::{
    StoreBackendConfig, StorePlatform, RUNTIME_SKILL_RECORD_NAMESPACE,
};
use bm_sdk::MemoryPrivacyClass;

#[derive(Clone, Copy, Debug)]
enum PersistentStateKind {
    Kv,
    Blob,
    Event,
    Snapshot,
}

impl PersistentStateKind {
    const ALL: [Self; 4] = [Self::Kv, Self::Blob, Self::Event, Self::Snapshot];

    const fn name(self) -> &'static str {
        match self {
            Self::Kv => "kv",
            Self::Blob => "blob",
            Self::Event => "event",
            Self::Snapshot => "snapshot",
        }
    }
}

static TEMP_ROOT_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_root(backend: &str, scenario: &str, state: PersistentStateKind) -> PathBuf {
    let sequence = TEMP_ROOT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "beetle-memory-{backend}-manifest-admission-{scenario}-{}-{}-{sequence}",
        state.name(),
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    root
}

fn directory_bytes(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn collect(root: &Path, current: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
        let mut entries = std::fs::read_dir(current)
            .unwrap_or_else(|error| panic!("read {}: {error}", current.display()))
            .map(|entry| entry.expect("read directory entry"))
            .collect::<Vec<_>>();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            if path.is_dir() {
                collect(root, &path, files);
            } else {
                files.insert(
                    path.strip_prefix(root)
                        .expect("path under root")
                        .to_path_buf(),
                    std::fs::read(&path)
                        .unwrap_or_else(|error| panic!("read {}: {error}", path.display())),
                );
            }
        }
    }

    let mut files = BTreeMap::new();
    collect(root, root, &mut files);
    files
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FootprintEntry {
    Directory,
    File(Vec<u8>),
    Symlink(PathBuf),
}

fn directory_footprint(root: &Path) -> BTreeMap<PathBuf, FootprintEntry> {
    fn collect(root: &Path, current: &Path, entries: &mut BTreeMap<PathBuf, FootprintEntry>) {
        let mut children = std::fs::read_dir(current)
            .unwrap_or_else(|error| panic!("read {}: {error}", current.display()))
            .map(|entry| entry.expect("read directory entry"))
            .collect::<Vec<_>>();
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            let path = child.path();
            let relative = path
                .strip_prefix(root)
                .expect("path under root")
                .to_path_buf();
            let metadata = std::fs::symlink_metadata(&path)
                .unwrap_or_else(|error| panic!("metadata {}: {error}", path.display()));
            if metadata.file_type().is_symlink() {
                entries.insert(
                    relative,
                    FootprintEntry::Symlink(
                        std::fs::read_link(&path).unwrap_or_else(|error| {
                            panic!("read link {}: {error}", path.display())
                        }),
                    ),
                );
            } else if metadata.is_dir() {
                entries.insert(relative, FootprintEntry::Directory);
                collect(root, &path, entries);
            } else {
                entries.insert(
                    relative,
                    FootprintEntry::File(
                        std::fs::read(&path)
                            .unwrap_or_else(|error| panic!("read {}: {error}", path.display())),
                    ),
                );
            }
        }
    }

    let mut entries = BTreeMap::new();
    collect(root, root, &mut entries);
    entries
}

fn seed_and_tamper_facet(platform: &StorePlatform) {
    support::seed_scoped_long_term(
        platform,
        "space:test",
        &LongTermMemoryDraft {
            kind: LongTermMemoryKind::Fact,
            privacy: MemoryPrivacyClass::SharedWithSubject,
            topic: "open preflight facet".to_string(),
            content: "The complete store validator must own facet closure.".to_string(),
            keywords: vec!["facet".to_string()],
            source_chat_id: Some("chat-a".to_string()),
            source_type: None,
            source_scope: None,
            subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
            provenance: LongTermMemoryProvenance::new(
                MemoryEvidenceAuthority::ProgramMemoryCanonical,
            ),
            confidence: None,
            freshness: None,
            stale_hint: None,
            supporting_citations: Vec::new(),
            canonical_entities: Vec::new(),
            evidence_count: None,
            observed_at: None,
            source_revision: None,
        },
        100,
    );
    let facets = platform
        .read_json_namespace(MEMORY_FACET_INDEX_NAMESPACE)
        .expect("read seeded facet documents");
    let facet = facets
        .first()
        .expect("seeded owner must have a facet document");
    platform
        .tamper_json_document_for_nonproduction_harness(
            MEMORY_FACET_INDEX_NAMESPACE,
            &facet.key,
            serde_json::json!({"unexpected": true}),
        )
        .expect("tamper facet document");
}

fn exact_open_event_budget() -> StoreRuntimeBudget {
    StoreRuntimeBudget {
        metric_source_max_items: 1,
        event_log_max_items: 2,
        kv_max_entries: 256,
        blob_max_bytes: 4,
        snapshot_max_bytes: 1024 * 1024,
        logical_namespace_max_bytes: 64,
        logical_key_max_bytes: 64,
        event_record_key_max_bytes: 64,
        export_max_bytes: 1024 * 1024,
        import_max_bytes: 1024 * 1024,
    }
}

fn sqlite_sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut sidecar = path.as_os_str().to_os_string();
    sidecar.push(suffix);
    PathBuf::from(sidecar)
}

fn seed_sqlite_state_without_schema(path: &Path, state: PersistentStateKind) {
    support::open_store(
        StoreBackendConfig::sqlite(path, support::native_persistent_profile())
            .expect("sqlite config"),
    )
    .expect("initialize sqlite store");

    let connection = rusqlite::Connection::open(path).expect("open sqlite fixture");
    connection
        .execute_batch(
            r#"
            BEGIN IMMEDIATE;
            DELETE FROM bm_kv;
            DELETE FROM bm_blob;
            DELETE FROM bm_event_log;
            DELETE FROM bm_snapshot_manifest;
            "#,
        )
        .expect("clear sqlite state tables");
    match state {
        PersistentStateKind::Kv => connection
            .execute(
                "INSERT INTO bm_kv(namespace, key, value_json) VALUES ('test', 'kv', '{}')",
                [],
            )
            .expect("seed sqlite kv"),
        PersistentStateKind::Blob => connection
            .execute(
                "INSERT INTO bm_blob(namespace, key, value_blob) VALUES ('test', 'blob', X'01')",
                [],
            )
            .expect("seed sqlite blob"),
        PersistentStateKind::Event => connection
            .execute(
                "INSERT INTO bm_event_log(event_id, event_json) VALUES ('test-event', '{}')",
                [],
            )
            .expect("seed sqlite event"),
        PersistentStateKind::Snapshot => connection
            .execute(
                "INSERT INTO bm_snapshot_manifest(snapshot_id, manifest_json) VALUES ('test', '{}')",
                [],
            )
            .expect("seed sqlite snapshot manifest"),
    };
    connection
        .execute("DELETE FROM bm_schema", [])
        .expect("remove sqlite schema row");
    connection.execute_batch("COMMIT;").expect("commit fixture");
}

#[test]
fn sqlite_store_rejects_missing_schema_when_any_persistent_state_exists_without_mutation() {
    for state in PersistentStateKind::ALL {
        let root = temp_root("sqlite", "missing", state);
        std::fs::create_dir_all(&root).expect("create sqlite test root");
        let path = root.join("memory.sqlite3");
        seed_sqlite_state_without_schema(&path, state);
        let before = directory_bytes(&root);

        let error = match support::open_store(
            StoreBackendConfig::sqlite(&path, support::native_persistent_profile())
                .expect("sqlite config"),
        ) {
            Ok(_) => panic!(
                "sqlite store must reject missing schema with {} state",
                state.name()
            ),
            Err(error) => error,
        };

        assert_eq!(error.stage(), "sqlite_store_schema", "state={state:?}");
        assert_eq!(directory_bytes(&root), before, "state={state:?}");

        let connection = rusqlite::Connection::open(&path).expect("reopen sqlite fixture");
        let schema_rows: i64 = connection
            .query_row("SELECT COUNT(*) FROM bm_schema", [], |row| row.get(0))
            .expect("count schema rows");
        let state_rows: i64 = connection
            .query_row(
                r#"
                SELECT
                    (SELECT COUNT(*) FROM bm_kv) +
                    (SELECT COUNT(*) FROM bm_blob) +
                    (SELECT COUNT(*) FROM bm_event_log) +
                    (SELECT COUNT(*) FROM bm_snapshot_manifest)
                "#,
                [],
                |row| row.get(0),
            )
            .expect("count persistent state rows");
        assert_eq!(schema_rows, 0, "state={state:?}");
        assert_eq!(state_rows, 1, "state={state:?}");
        drop(connection);
        std::fs::remove_dir_all(root).expect("remove sqlite test root");
    }
}

#[test]
fn sqlite_store_rejects_unknown_manifest_fields_without_rewriting_schema_row() {
    let root = temp_root("sqlite", "unknown-field", PersistentStateKind::Kv);
    std::fs::create_dir_all(&root).expect("create sqlite test root");
    let path = root.join("memory.sqlite3");
    support::open_store(
        StoreBackendConfig::sqlite(&path, support::native_persistent_profile())
            .expect("sqlite config"),
    )
    .expect("initialize sqlite store");

    let connection = rusqlite::Connection::open(&path).expect("open sqlite fixture");
    let initialized: String = connection
        .query_row("SELECT manifest_json FROM bm_schema", [], |row| row.get(0))
        .expect("read initialized schema manifest");
    let mut manifest: serde_json::Value =
        serde_json::from_str(&initialized).expect("decode schema manifest");
    manifest
        .as_object_mut()
        .expect("manifest object")
        .insert("unknownAuthorityField".to_string(), serde_json::json!(true));
    let tampered = serde_json::to_string(&manifest).expect("encode unknown-field manifest");
    connection
        .execute("UPDATE bm_schema SET manifest_json = ?1", [&tampered])
        .expect("tamper schema manifest");
    drop(connection);

    let error = match support::open_store(
        StoreBackendConfig::sqlite(&path, support::native_persistent_profile())
            .expect("sqlite config"),
    ) {
        Ok(_) => panic!("unknown schema manifest fields must fail closed"),
        Err(error) => error,
    };
    assert_eq!(error.stage(), "sqlite_store_schema");

    let connection = rusqlite::Connection::open(&path).expect("reopen rejected sqlite fixture");
    let after: String = connection
        .query_row("SELECT manifest_json FROM bm_schema", [], |row| row.get(0))
        .expect("read rejected schema manifest");
    assert_eq!(after, tampered, "admission failure must not rewrite schema");
    drop(connection);
    std::fs::remove_dir_all(root).expect("remove sqlite test root");
}

#[test]
fn sqlite_store_requires_rebuild_for_v8_manifest_without_rewriting_schema_row() {
    let root = temp_root("sqlite", "v8-fail-closed", PersistentStateKind::Kv);
    std::fs::create_dir_all(&root).expect("create sqlite test root");
    let path = root.join("memory.sqlite3");
    support::open_store(
        StoreBackendConfig::sqlite(&path, support::native_persistent_profile())
            .expect("sqlite config"),
    )
    .expect("initialize v12 sqlite store");

    let connection = rusqlite::Connection::open(&path).expect("open sqlite fixture");
    let initialized: String = connection
        .query_row("SELECT manifest_json FROM bm_schema", [], |row| row.get(0))
        .expect("read v12 sqlite manifest");
    let mut manifest: serde_json::Value =
        serde_json::from_str(&initialized).expect("decode v12 sqlite manifest");
    manifest["schema_id"] = serde_json::json!("beetle_memory_store_schema_v8");
    manifest["schema_version"] = serde_json::json!(8);
    let v8_manifest = serde_json::to_string(&manifest).expect("encode v8 sqlite manifest");
    connection
        .execute(
            "UPDATE bm_schema SET schema_id = ?1, schema_version = ?2, manifest_json = ?3",
            rusqlite::params!["beetle_memory_store_schema_v8", 8_u32, &v8_manifest],
        )
        .expect("write synthetic v8 sqlite manifest");
    drop(connection);

    let error = match support::open_store(
        StoreBackendConfig::sqlite(&path, support::native_persistent_profile())
            .expect("sqlite config"),
    ) {
        Ok(_) => panic!("v8 sqlite store must require rebuild under v12"),
        Err(error) => error,
    };
    assert_eq!(error.stage(), "store_rebuild_required");

    let connection = rusqlite::Connection::open(&path).expect("reopen rejected sqlite fixture");
    let persisted: (String, u32, String) = connection
        .query_row(
            "SELECT schema_id, schema_version, manifest_json FROM bm_schema",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("read rejected v8 sqlite manifest");
    assert_eq!(
        persisted,
        ("beetle_memory_store_schema_v8".to_string(), 8, v8_manifest),
        "v8 rejection must not migrate or rewrite the schema row"
    );
    drop(connection);
    std::fs::remove_dir_all(root).expect("remove sqlite test root");
}

#[test]
fn sqlite_maintenance_rejects_malformed_typed_owner_without_modifying_the_store() {
    let root = temp_root("sqlite", "malformed-typed-owner", PersistentStateKind::Kv);
    std::fs::create_dir_all(&root).expect("create sqlite test root");
    let path = root.join("memory.sqlite3");
    let config = StoreBackendConfig::sqlite(&path, support::native_persistent_profile())
        .expect("sqlite config");
    let platform = support::open_store(config.clone()).expect("initialize sqlite store");
    let owner = support::seed_runtime_skill(&platform, "sqlite-open-preflight");
    drop(platform);

    let connection = rusqlite::Connection::open(&path).expect("open sqlite fixture");
    connection
        .execute(
            "UPDATE bm_kv_rows SET value_json = ?1 WHERE namespace = ?2 AND key = ?3",
            rusqlite::params![
                serde_json::json!({"unexpected": true}).to_string(),
                RUNTIME_SKILL_RECORD_NAMESPACE,
                &owner.physical_key,
            ],
        )
        .expect("tamper typed sqlite owner");
    drop(connection);
    let before = directory_footprint(&root);

    drop(support::open_store(config.clone()).expect("physical roots remain mountable"));
    let report = bm_sdk::MemoryStoreHandle::verify_sqlite(&config).unwrap();
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.namespace.as_deref() == Some(RUNTIME_SKILL_RECORD_NAMESPACE)),
        "{report:?}"
    );
    assert_eq!(
        directory_footprint(&root),
        before,
        "failed SQLite admission must preserve the complete database footprint"
    );
    std::fs::remove_dir_all(root).expect("remove sqlite test root");
}

#[test]
fn sqlite_store_rejects_sidecars_before_opening_the_database() {
    for suffix in ["-wal", "-shm", "-journal"] {
        let root = temp_root(
            "sqlite",
            &format!("sidecar-{}", suffix.trim_start_matches('-')),
            PersistentStateKind::Kv,
        );
        std::fs::create_dir_all(&root).expect("create sqlite test root");
        let path = root.join("memory.sqlite3");
        let config = StoreBackendConfig::sqlite(&path, support::native_persistent_profile())
            .expect("sqlite config");
        support::open_store(config.clone()).expect("initialize sqlite store");
        let sidecar = sqlite_sidecar_path(&path, suffix);
        std::fs::write(&sidecar, format!("forbidden{suffix}").as_bytes())
            .expect("write forbidden SQLite sidecar");
        let before = directory_footprint(&root);

        let error = match support::open_store(config) {
            Ok(_) => panic!("{suffix} must fail before SQLite opens the database"),
            Err(error) => error,
        };

        assert_eq!(
            error.stage(),
            if suffix == "-journal" {
                "sqlite_store_recovery_required"
            } else {
                "sqlite_store_open_preflight"
            },
            "suffix={suffix}: {error}"
        );
        assert_eq!(
            directory_footprint(&root),
            before,
            "sidecar rejection must not change any SQLite footprint bytes"
        );
        std::fs::remove_dir_all(root).expect("remove sqlite test root");
    }
}

#[test]
fn sqlite_store_rejects_sidecars_even_when_main_database_is_missing() {
    for suffix in ["-wal", "-shm", "-journal"] {
        let root = temp_root(
            "sqlite",
            &format!("missing-main-{}", suffix.trim_start_matches('-')),
            PersistentStateKind::Kv,
        );
        std::fs::create_dir_all(&root).expect("create sqlite test root");
        let path = root.join("memory.sqlite3");
        let sidecar = sqlite_sidecar_path(&path, suffix);
        std::fs::write(&sidecar, b"forbidden orphan sidecar").expect("write orphan sidecar");
        let before = directory_footprint(&root);
        let config = StoreBackendConfig::sqlite(&path, support::native_persistent_profile())
            .expect("sqlite config");

        let error = match support::open_store(config) {
            Ok(_) => panic!("orphan {suffix} must fail before a main database is created"),
            Err(error) => error,
        };

        assert_eq!(
            error.stage(),
            if suffix == "-journal" {
                "sqlite_store_recovery_required"
            } else {
                "sqlite_store_open_preflight"
            }
        );
        assert_eq!(directory_footprint(&root), before);
        assert!(!path.exists());
        std::fs::remove_dir_all(root).expect("remove sqlite test root");
    }
}

#[test]
fn sqlite_store_rejects_an_existing_zero_byte_database_without_mutation() {
    let root = temp_root("sqlite", "zero-byte-main", PersistentStateKind::Kv);
    std::fs::create_dir_all(&root).expect("create sqlite test root");
    let path = root.join("memory.sqlite3");
    std::fs::write(&path, []).expect("write zero-byte existing database");
    let before = directory_footprint(&root);
    let config = StoreBackendConfig::sqlite(&path, support::native_persistent_profile())
        .expect("sqlite config");

    let error = match support::open_store(config) {
        Ok(_) => panic!("an existing zero-byte database must not be initialized in place"),
        Err(error) => error,
    };

    assert_eq!(error.stage(), "sqlite_store_open_preflight");
    assert_eq!(directory_footprint(&root), before);
    std::fs::remove_dir_all(root).expect("remove sqlite test root");
}

#[test]
fn sqlite_store_accepts_reopen_without_open_event_capacity_and_preserves_bytes() {
    let root = temp_root("sqlite", "open-event-capacity", PersistentStateKind::Event);
    std::fs::create_dir_all(&root).expect("create sqlite test root");
    let path = root.join("memory.sqlite3");
    let config = StoreBackendConfig::sqlite(&path, support::native_persistent_profile())
        .expect("sqlite config")
        .try_with_nonproduction_store_budget_limit(exact_open_event_budget())
        .expect("valid exact open-event budget");
    let platform = support::open_store(config.clone()).expect("initialize sqlite store");
    platform
        .state_fs()
        .write("a", b"1")
        .expect("fill the final event slot");
    drop(platform);
    let before = directory_footprint(&root);

    let reopened = support::open_store(config).expect("clean reopen needs no event slot");
    assert!(reopened.open_report().open_event_id.is_none());
    assert_eq!(directory_footprint(&root), before);
    std::fs::remove_dir_all(root).expect("remove sqlite test root");
}

#[test]
fn sqlite_maintenance_rejects_malformed_facet_without_modifying_the_store() {
    let root = temp_root("sqlite", "malformed-facet", PersistentStateKind::Kv);
    std::fs::create_dir_all(&root).expect("create sqlite test root");
    let path = root.join("memory.sqlite3");
    let config = StoreBackendConfig::sqlite(&path, support::native_persistent_profile())
        .expect("sqlite config");
    let platform = support::open_store(config.clone()).expect("initialize sqlite store");
    seed_and_tamper_facet(&platform);
    drop(platform);
    let before = directory_footprint(&root);

    drop(support::open_store(config.clone()).expect("physical roots remain mountable"));
    let report = bm_sdk::MemoryStoreHandle::verify_sqlite(&config).unwrap();
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.namespace.as_deref() == Some(MEMORY_FACET_INDEX_NAMESPACE)),
        "{report:?}"
    );
    assert_eq!(directory_footprint(&root), before);
    std::fs::remove_dir_all(root).expect("remove sqlite test root");
}

#[test]
fn sqlite_store_rejects_noncanonical_ddl_before_any_open_mutation() {
    let root = temp_root("sqlite", "noncanonical-ddl", PersistentStateKind::Kv);
    std::fs::create_dir_all(&root).expect("create sqlite test root");
    let path = root.join("memory.sqlite3");
    let config = StoreBackendConfig::sqlite(&path, support::native_persistent_profile())
        .expect("sqlite config");
    support::open_store(config.clone()).expect("initialize sqlite store");
    let connection = rusqlite::Connection::open(&path).expect("open sqlite fixture");
    connection
        .execute_batch("CREATE TABLE unexpected_owner(id TEXT PRIMARY KEY);")
        .expect("add noncanonical table");
    drop(connection);
    let before = directory_footprint(&root);

    let error = match support::open_store(config) {
        Ok(_) => panic!("noncanonical SQLite DDL must fail before store open"),
        Err(error) => error,
    };

    assert_eq!(error.stage(), "sqlite_store_open_preflight");
    assert_eq!(
        directory_footprint(&root),
        before,
        "DDL rejection must preserve the complete SQLite footprint"
    );
    std::fs::remove_dir_all(root).expect("remove sqlite test root");
}
