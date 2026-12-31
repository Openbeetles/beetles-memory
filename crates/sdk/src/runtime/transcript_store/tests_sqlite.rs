//! SQLite-specific tests for `transcript_store`:
//! - `Sqlite(Wal)` & `Sqlite(DeleteStrict)` parity
//! - `EXPLAIN QUERY PLAN` asserting partial-expression & term index use (ZERO `SCAN bm_kv`)
//! - WAL `DeleteRaw` + `compact_sqlite()` raw-file byte scan (0 sentinel hits, 0 `-wal`/`-shm`)
//! - Offline `verify_sqlite_offline` without `-wal` creation + atomic `repair_sqlite`
//! - 4 concurrent readers + 1 writer WAL snapshot isolation

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};
use std::thread;

use bm_core::budget::TranscriptGovernanceBudget;
use bm_core::feature_gate::ProfileId;
use bm_core::memory::{
    AssistantMessageSettlement, BeginTurnIntent, ConversationKey, CreateConversationIntent,
    IngressKind, MemoryTurnProtocol, MemoryTurnSource, PrivateFactScope, StaleOpenTurnPolicy,
    SubjectDescriptor, SubjectRegistry, SubjectScopedRuntime, TranscriptCatalogLifecycle,
    TranscriptCatalogQuery, TranscriptItemInput, TranscriptLifecycleRequest,
    TranscriptLifecycleTransition, TranscriptReplayView, TranscriptSearchLifecycle,
    TranscriptSearchNormalizerV1, TranscriptSearchQuery, TranscriptSearchScope,
    TranscriptSearchSort, TurnTerminalStatus,
};
use rusqlite::{Connection, OpenFlags};

use crate::storage::config::StoreBackendConfig;
use crate::storage::error::SqliteJournalMode;
use crate::storage::schema::{
    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, MESSAGE_INDEX_NAMESPACE,
    TRANSCRIPT_CATALOG_HEAD_NAMESPACE, TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
};
use crate::storage::MemoryStorage;

use super::lifecycle::NoopLifecycleHooks;
use super::maintenance::TranscriptDomainMaintenanceHook;
use super::TranscriptStore;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "bm_s2b_{prefix}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&base).expect("create temp dir");
        Self(base)
    }

    fn db_path(&self) -> PathBuf {
        self.0.join("memory.sqlite")
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn native_persistent_profile() -> ProfileId {
    #[cfg(target_os = "macos")]
    {
        ProfileId::DesktopMacosEmbeddedSdk
    }
    #[cfg(target_os = "windows")]
    {
        ProfileId::DesktopWindowsEmbeddedSdk
    }
    #[cfg(target_os = "linux")]
    {
        ProfileId::ServerLinuxMemoryGateway
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        ProfileId::DesktopLinuxEmbeddedSdk
    }
}

fn budget() -> TranscriptGovernanceBudget {
    TranscriptGovernanceBudget::for_profile(native_persistent_profile())
}

fn gov_digest() -> String {
    format!("sha256:{}", "00".repeat(32))
}

fn scope(space: &str, subject: &str) -> PrivateFactScope {
    let mut reg = SubjectRegistry::empty(space);
    reg.upsert_subject(SubjectDescriptor::agent_persona(subject, "SQL Subject"))
        .unwrap();
    let mut runtime = SubjectScopedRuntime::single_agent_default(space, "agent-sql", None).unwrap();
    runtime.memory_space_id = space.to_string();
    runtime.mounted_subject_id = subject.to_string();
    runtime.actor_subject_id = subject.to_string();
    PrivateFactScope::resolve(&reg, &runtime).unwrap()
}

fn source() -> MemoryTurnSource {
    MemoryTurnSource {
        ingress: IngressKind::User,
        channel: "ch-sql".to_string(),
        provider: None,
        protocol: MemoryTurnProtocol::Native,
        endpoint: None,
        model_alias: None,
        model_resolved: None,
        request_id: None,
        client_conversation_hint: None,
    }
}

fn seed_turn(store: &TranscriptStore, conv_id: &str, turn_id: &str, text: &str, now: u64) {
    let key = ConversationKey::new("space-sql", "ch-sql", conv_id).unwrap();
    let sc = scope("space-sql", "subj-sql");
    let _ = store.create_conversation(
        "subj-sql",
        &CreateConversationIntent {
            key: key.clone(),
            title: Some(format!("Conv {conv_id}")),
            external_thread_id: None,
            now_secs: now,
        },
        Some(&sc),
    );
    let begin = BeginTurnIntent {
        key,
        turn_id: turn_id.to_string(),
        parent_turn_id: None,
        supersedes_turn_id: None,
        stale_open_turn_policy: StaleOpenTurnPolicy::AutoInterrupt,
        initial_items: vec![TranscriptItemInput::UserMessage {
            text: text.to_string(),
            attachments: Vec::new(),
            steering: false,
            observed_at: now,
            reply_to_item_id: None,
            actor: None,
            external_content: false,
        }],
        source: source(),
        actor: None,
        mounted_relationship_id: None,
        host_refs: Vec::new(),
        now_secs: now,
    };
    let reply = TranscriptItemInput::AssistantMessage {
        text: format!("ack {text}"),
        attachments: Vec::new(),
        settlement: AssistantMessageSettlement::Complete,
        observed_at: now + 1,
        reply_to_item_id: None,
        actor: None,
        external_content: false,
    };
    store
        .finalize_unified_turn_atomic(
            "subj-sql",
            &begin,
            &[reply],
            TurnTerminalStatus::Completed,
            None,
            None,
            None,
            Some(Box::new(sc)),
            None,
            Some(conv_id),
            &budget(),
            now + 2,
            None,
        )
        .expect("finalize turn");
}

fn explain_plan(conn: &Connection, sql: &str) -> String {
    let mut stmt = conn
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .expect("prepare explain");
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(3))
        .expect("query explain");
    rows.map(|r| r.unwrap()).collect::<Vec<_>>().join("\n")
}

#[test]
fn sqlite_wal_and_delete_strict_parity_and_explain_query_plan_uses_indexes() {
    for mode in [SqliteJournalMode::Wal, SqliteJournalMode::DeleteStrict] {
        let dir = TempDirGuard::new("parity");
        let cfg = StoreBackendConfig::sqlite(dir.db_path(), native_persistent_profile())
            .unwrap()
            .with_sqlite_journal_mode(mode);
        let storage = MemoryStorage::open(cfg).expect("open sqlite");
        let store = TranscriptStore::new(storage).unwrap();

        seed_turn(
            &store,
            "conv-1",
            "t-1",
            "hyperdrive propulsion telemetry",
            1000,
        );
        seed_turn(&store, "conv-2", "t-2", "orbital docking checklist", 1010);

        let cat = store
            .catalog_page(
                "subj-sql",
                &TranscriptCatalogQuery {
                    view: TranscriptReplayView::HostUi,
                    memory_space_id: "space-sql".to_string(),
                    governance_context_digest: gov_digest(),
                    channel_id: Some("ch-sql".to_string()),
                    lifecycle: TranscriptCatalogLifecycle::ActiveOnly,
                    limit: 10,
                    cursor: None,
                },
            )
            .expect("catalog page");
        assert_eq!(cat.heads.len(), 2);

        let hits = store
            .indexed_search(
                "subj-sql",
                &TranscriptSearchQuery {
                    scope: TranscriptSearchScope::MountedSubject {
                        memory_space_id: "space-sql".to_string(),
                        channel_id: None,
                    },
                    governance_context_digest: gov_digest(),
                    query: TranscriptSearchNormalizerV1::normalize("hyperdrive").unwrap(),
                    view: TranscriptReplayView::HostUi,
                    range: None,
                    sort: TranscriptSearchSort::RelevanceThenObservedAt,
                    lifecycle: TranscriptSearchLifecycle::ActiveOnly,
                    limit: 10,
                    cursor: None,
                },
            )
            .expect("indexed search");
        assert_eq!(hits.candidates.len(), 2);

        let ro = Connection::open_with_flags(dir.db_path(), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("open ro");
        let cat_plan = explain_plan(
            &ro,
            "SELECT document_key, head FROM bm_transcript_catalog
             WHERE space='space-sql' AND subject='subj-sql' AND channel='ch-sql' AND active
             ORDER BY activity DESC, conversation DESC LIMIT 10",
        );
        assert!(
            cat_plan.contains("bm_catalog_"),
            "Catalog query did not use bm_catalog_* index:\n{cat_plan}"
        );
        assert!(
            !cat_plan.contains("SCAN bm_kv"),
            "Catalog query scanned bm_kv:\n{cat_plan}"
        );

        let msg_time_plan = explain_plan(
            &ro,
            "SELECT document_key FROM bm_transcript_messages
             WHERE space='space-sql' AND subject='subj-sql' AND lifecycle='active' AND redaction='raw_available'
             ORDER BY observed, document_key LIMIT 10",
        );
        assert!(
            msg_time_plan.contains("bm_messages_"),
            "Message time query did not use bm_messages_* index:\n{msg_time_plan}"
        );
        assert!(
            !msg_time_plan.contains("SCAN bm_kv"),
            "Message time query scanned bm_kv:\n{msg_time_plan}"
        );

        let term_plan = explain_plan(
            &ro,
            "SELECT document_key FROM bm_visible_transcript_terms
             WHERE space='space-sql' AND subject='subj-sql' AND lifecycle='active' AND term=X'00112233445566778899aabbccddeeff'
             ORDER BY document_key LIMIT 10",
        );
        assert!(
            term_plan.contains("USING PRIMARY KEY (space=? AND subject=? AND term=?)")
                && term_plan.contains("INTEGER PRIMARY KEY (rowid=?)"),
            "Term search did not use bm_transcript_terms PRIMARY KEY + rowid join:\n{term_plan}"
        );
        assert!(
            !term_plan.contains("SCAN bm_kv"),
            "Term search scanned bm_kv:\n{term_plan}"
        );
    }
}

fn file_contains_bytes(path: &Path, needle: &[u8]) -> bool {
    let Ok(data) = fs::read(path) else {
        return false;
    };
    data.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn sqlite_wal_delete_raw_and_compact_purges_plaintext_and_sidecars() {
    let dir = TempDirGuard::new("purge");
    let db = dir.db_path();
    let sentinel = "ULTRA_SECRET_SENTINEL_9988776655";
    let cfg = StoreBackendConfig::sqlite(&db, native_persistent_profile())
        .unwrap()
        .with_sqlite_journal_mode(SqliteJournalMode::Wal);
    let storage = MemoryStorage::open(cfg).expect("open wal");
    let store = TranscriptStore::new(storage).unwrap();

    seed_turn(&store, "conv-p", "t-p", sentinel, 2000);
    let key = ConversationKey::new("space-sql", "ch-sql", "conv-p").unwrap();
    let sc = scope("space-sql", "subj-sql");

    store
        .apply_scoped_transcript_lifecycle(
            "subj-sql",
            &TranscriptLifecycleRequest {
                key,
                turn_id: None,
                transition: TranscriptLifecycleTransition::DeleteRaw,
                requested_by: "subj-sql".to_string(),
                requested_at: 2010,
                reason: "secure_purge".to_string(),
            },
            &budget(),
            Some(&sc),
            &NoopLifecycleHooks,
        )
        .expect("delete raw");

    let compact = store
        .storage()
        .compact_sqlite(None)
        .expect("compact sqlite");
    assert!(compact.checkpointed);
    drop(store);

    assert!(
        !file_contains_bytes(&db, sentinel.as_bytes()),
        "Plaintext sentinel survived DeleteRaw + compact_sqlite in main DB"
    );
    let wal_path = PathBuf::from(format!("{}-wal", db.display()));
    let shm_path = PathBuf::from(format!("{}-shm", db.display()));
    assert!(
        !wal_path.exists(),
        "-wal sidecar must be gone after compact + close"
    );
    assert!(
        !shm_path.exists(),
        "-shm sidecar must be gone after compact + close"
    );
}

#[test]
fn sqlite_offline_verify_without_wal_and_atomic_derived_repair_vs_authoritative_refusal() {
    let dir = TempDirGuard::new("repair");
    let db = dir.db_path();
    let cfg = StoreBackendConfig::sqlite(&db, native_persistent_profile())
        .unwrap()
        .with_sqlite_journal_mode(SqliteJournalMode::DeleteStrict);
    {
        let storage = MemoryStorage::open(cfg.clone()).expect("open");
        let store = TranscriptStore::new(storage).unwrap();
        seed_turn(&store, "conv-r", "t-r", "repairable index text", 3000);
    }

    {
        let conn = Connection::open(&db).unwrap();
        for ns in [
            MESSAGE_INDEX_NAMESPACE,
            TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
            TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
        ] {
            conn.execute(
                "UPDATE bm_kv SET value_json = '{\"corrupt\":true}' WHERE namespace = ?1",
                [ns],
            )
            .expect("corrupt derived row");
        }
    }

    let offline =
        MemoryStorage::verify_sqlite_offline(&cfg, Some(&TranscriptDomainMaintenanceHook))
            .expect("offline verify");
    assert!(!offline.is_valid());
    assert!(offline.physical_complete);
    assert!(
        offline.findings.iter().all(|f| f.derived_index),
        "All corrupt derived rows MUST classify as derived_index=true: {:?}",
        offline.findings
    );
    let wal_path = PathBuf::from(format!("{}-wal", db.display()));
    assert!(
        !wal_path.exists(),
        "verify_sqlite_offline MUST NOT create -wal"
    );

    let storage = MemoryStorage::open(cfg.clone()).expect("reopen");
    let outcome = storage
        .repair_sqlite(Some(&TranscriptDomainMaintenanceHook))
        .expect("repair sqlite");
    assert!(
        outcome.repaired,
        "derived repair should succeed: {:?}",
        outcome.verification
    );
    assert!(outcome.verification.is_valid());
    drop(storage);

    {
        let conn = Connection::open(&db).unwrap();
        conn.execute(
            "UPDATE bm_kv SET value_json = '{\"corrupt_authoritative\":true}' WHERE namespace = ?1",
            [CONVERSATION_TRANSCRIPT_TURN_NAMESPACE],
        )
        .expect("corrupt authoritative row");
    }
    let storage = MemoryStorage::open(cfg).expect("reopen");
    let refused = storage
        .repair_sqlite(Some(&TranscriptDomainMaintenanceHook))
        .expect("refuse authoritative repair");
    assert!(
        !refused.repaired,
        "repair_sqlite MUST refuse authoritative corruption"
    );
    assert!(!refused.verification.is_valid());
    assert!(refused
        .verification
        .findings
        .iter()
        .any(|f| !f.derived_index));
    drop(storage);

    // HIGH-3a: verify_sqlite_offline on a v36 DB (no bm_meta table) MUST return unsupported_store_schema_version
    let v36_dir = TempDirGuard::new("v36_offline");
    let v36_db = v36_dir.db_path();
    {
        let conn = Connection::open(&v36_db).unwrap();
        conn.execute_batch("PRAGMA user_version = 36; CREATE TABLE dummy(id INT);")
            .unwrap();
    }
    let v36_cfg = StoreBackendConfig::sqlite(&v36_db, native_persistent_profile()).unwrap();
    let v36_err =
        MemoryStorage::verify_sqlite_offline(&v36_cfg, Some(&TranscriptDomainMaintenanceHook))
            .expect_err("v36 DB MUST fail closed");
    assert_eq!(v36_err.stage(), "store_schema");

    // HIGH-3b: malformed raw JSON in derived namespace + repair_sqlite(None) MUST refuse without crashing,
    // and authoritative malformed raw JSON + verify_sqlite(Some(hook)) MUST return structured report (not Err)
    let raw_dir = TempDirGuard::new("raw_malformed");
    let raw_db = raw_dir.db_path();
    let raw_cfg = StoreBackendConfig::sqlite(&raw_db, native_persistent_profile())
        .unwrap()
        .with_sqlite_journal_mode(SqliteJournalMode::DeleteStrict);
    {
        let storage = MemoryStorage::open(raw_cfg.clone()).unwrap();
        let store = TranscriptStore::new(storage).unwrap();
        seed_turn(&store, "conv-m", "t-m", "malformed resilience", 3500);
    }
    {
        let conn = Connection::open(&raw_db).unwrap();
        conn.execute_batch(
            "DROP TRIGGER bm_message_terms_insert;
             DROP INDEX bm_messages_time;
             DROP INDEX bm_messages_scope_time;
             INSERT INTO bm_kv(namespace, key, value_json, updated_seq)
             VALUES ('conversation_message_index', 'bad-derived', '{not-json', 99);",
        )
        .unwrap();
    }
    let storage = MemoryStorage::open(raw_cfg.clone()).unwrap();
    let no_hook_repair = storage.repair_sqlite(None).expect("repair_sqlite(None)");
    assert!(
        !no_hook_repair.repaired,
        "repair_sqlite(None) MUST refuse malformed JSON instead of crashing"
    );
    drop(storage);

    // MEDIUM-1: >64 corrupt derived JSON rows preceding 1 corrupt authoritative JSON row MUST NOT
    // let the 64-finding report cap hide the authoritative corruption from `verify_sqlite(Some(hook))`
    {
        let conn = Connection::open(&raw_db).unwrap();
        for i in 0..70 {
            conn.execute(
                "INSERT INTO bm_kv(namespace, key, value_json, updated_seq)
                 VALUES ('conversation_message_index', ?1, '{not-json', ?2)",
                rusqlite::params![format!("bad-derived-{i:03}"), 101 + i],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO bm_kv(namespace, key, value_json, updated_seq)
             VALUES ('world_sense', 'bad-auth', '{not-json', 200)",
            [],
        )
        .unwrap();
    }
    let storage = MemoryStorage::open(raw_cfg).unwrap();
    let rep = storage
        .verify_sqlite(Some(&TranscriptDomainMaintenanceHook))
        .expect(
            "verify_sqlite(Some(hook)) must return structured report even with >64 derived errors",
        );
    assert!(!rep.is_valid());
    assert!(rep.omitted_findings > 0);
    let refused_overflow = storage
        .repair_sqlite(Some(&TranscriptDomainMaintenanceHook))
        .expect("repair_sqlite must refuse when omitted_findings > 0");
    assert!(!refused_overflow.repaired);
}

#[test]
fn sqlite_wal_four_readers_one_writer_concurrent_snapshot_isolation() {
    let dir = TempDirGuard::new("wal_conc");
    let cfg = StoreBackendConfig::sqlite(dir.db_path(), native_persistent_profile())
        .unwrap()
        .with_sqlite_journal_mode(SqliteJournalMode::Wal);
    let storage = MemoryStorage::open(cfg).expect("open wal");
    let store = Arc::new(TranscriptStore::new(storage).unwrap());
    seed_turn(&store, "conv-c", "t-0", "initial concurrent baseline", 4000);

    let barrier = Arc::new(Barrier::new(5));
    let mut handles = Vec::new();

    {
        let s = Arc::clone(&store);
        let b = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            b.wait();
            for i in 1..=10u64 {
                seed_turn(
                    &s,
                    "conv-c",
                    &format!("t-{i}"),
                    &format!("concurrent msg {i}"),
                    4000 + i * 10,
                );
            }
        }));
    }

    for _ in 0..4 {
        let s = Arc::clone(&store);
        let b = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            b.wait();
            for _ in 0..15 {
                let page = s
                    .catalog_page(
                        "subj-sql",
                        &TranscriptCatalogQuery {
                            view: TranscriptReplayView::HostUi,
                            memory_space_id: "space-sql".to_string(),
                            governance_context_digest: gov_digest(),
                            channel_id: Some("ch-sql".to_string()),
                            lifecycle: TranscriptCatalogLifecycle::ActiveOnly,
                            limit: 10,
                            cursor: None,
                        },
                    )
                    .expect("concurrent catalog read");
                assert_eq!(page.heads.len(), 1);
                assert!(page.heads[0].turn_count >= 1);
            }
        }));
    }

    for h in handles {
        h.join().expect("thread join");
    }

    let final_cat = store
        .catalog_page(
            "subj-sql",
            &TranscriptCatalogQuery {
                view: TranscriptReplayView::HostUi,
                memory_space_id: "space-sql".to_string(),
                governance_context_digest: gov_digest(),
                channel_id: Some("ch-sql".to_string()),
                lifecycle: TranscriptCatalogLifecycle::ActiveOnly,
                limit: 10,
                cursor: None,
            },
        )
        .expect("final catalog");
    assert_eq!(final_cat.heads[0].turn_count, 11);
}
