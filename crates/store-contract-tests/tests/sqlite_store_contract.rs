#![cfg(feature = "sqlite-store")]

mod support;

use bm_core::budget::StoreRuntimeBudget;
use bm_core::memory::{
    canonical_evidence_ref_from_source, CanonicalEntityKey, CanonicalEntityKind,
    CanonicalEntityRef, LongTermMemoryConfidence, LongTermMemoryDraft, LongTermMemoryEntry,
    LongTermMemoryFreshness, LongTermMemoryKind, LongTermMemoryProvenance,
    LongTermMemorySourceScope, LongTermMemorySourceType, LongTermMemoryStaleHint,
    MemoryEvidenceAuthority, MemoryPrivacyClass, MemorySemanticJudgmentSource,
    MemorySubjectVisibilityPolicy, WorldSense,
};
use bm_core::platform::Platform;
use bm_sdk::nonproduction_replay_harness::{StoreBackendConfig, StorePlatform};

#[test]
fn sqlite_primitive_json_blob_and_event_respect_the_same_native_writer_lock() {
    use bm_sdk::nonproduction_replay_harness::{
        MemoryStoreEvent, MemoryStoreEventKind, StoreEventScope,
    };
    let path = std::env::temp_dir().join(format!(
        "bm-sqlite-primitive-lock-{}.db",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let config = StoreBackendConfig::sqlite(&path, support::native_persistent_profile())
        .unwrap()
        .with_lock_timeout(std::time::Duration::ZERO);
    let platform = support::open_store(config).unwrap();
    let writer = rusqlite::Connection::open(&path).unwrap();
    let competing = WorldSense {
        current_scene: "competing".to_string(),
        ..WorldSense::default()
    };
    let competing_json = serde_json::to_string(&competing).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE;").unwrap();
    writer
        .execute(
            "INSERT INTO bm_kv(namespace,key,value_json,updated_seq) VALUES('world_sense','competing',?1,1)",
            [competing_json],
        )
        .unwrap();
    let event = MemoryStoreEvent::new(
        "primitive-event",
        MemoryStoreEventKind::MemoryWrite,
        StoreEventScope::new("agent", "owner", "test", "chat"),
        1,
    )
    .with_plane("world_sense")
    .with_record_key("primitive");
    let primitive = WorldSense {
        current_scene: "primitive".to_string(),
        ..WorldSense::default()
    };
    assert!(platform
        .world_sense_store()
        .set("primitive", &primitive)
        .is_err());
    assert!(platform.state_fs().write("primitive", b"bytes").is_err());
    assert!(platform.append_event(event.clone()).is_err());
    assert_eq!(platform.world_sense_store().get("primitive").unwrap(), None);
    assert_eq!(platform.state_fs().read("primitive").unwrap(), None);
    assert!(platform.read_events().unwrap().is_empty());
    writer.execute_batch("COMMIT").unwrap();
    platform
        .world_sense_store()
        .set("primitive", &primitive)
        .unwrap();
    platform.state_fs().write("primitive", b"bytes").unwrap();
    platform.append_event(event.clone()).unwrap();
    assert_eq!(
        platform.world_sense_store().get("competing").unwrap(),
        Some(competing)
    );
    assert_eq!(
        platform.world_sense_store().get("primitive").unwrap(),
        Some(primitive)
    );
    assert_eq!(
        platform.state_fs().read("primitive").unwrap().unwrap(),
        b"bytes"
    );
    assert!(platform
        .read_events()
        .unwrap()
        .iter()
        .any(|ev| ev.event_id == "primitive-event"));
    drop(writer);
    drop(platform);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(format!("{}-wal", path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", path.display()));
}

fn seed_governed_archive(
    platform: &StorePlatform,
    memory_space_id: &str,
    draft: &LongTermMemoryDraft,
    now_secs: u64,
) -> LongTermMemoryEntry {
    support::seed_scoped_long_term(platform, memory_space_id, draft, now_secs)
}

fn tiny_store_budget() -> StoreRuntimeBudget {
    StoreRuntimeBudget {
        metric_source_max_items: 1,
        event_log_max_items: 2,
        kv_max_entries: 256,
        blob_max_bytes: 6,
        snapshot_max_bytes: 1024 * 1024,
        logical_namespace_max_bytes: 64,
        logical_key_max_bytes: 64,
        event_record_key_max_bytes: 64,
        export_max_bytes: 1024 * 1024,
        import_max_bytes: 1024 * 1024,
    }
}

#[test]
fn sqlite_store_persists_core_runtime_paths_across_reopen() {
    let root =
        std::env::temp_dir().join(format!("beetle-memory-sqlite-store-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let path = root.join("memory.sqlite3");
    let config = StoreBackendConfig::sqlite(&path, support::native_persistent_profile()).unwrap();

    let skill = {
        let platform = support::open_store(config.clone()).unwrap();
        seed_governed_archive(
            &platform,
            "space:test",
            &LongTermMemoryDraft {
                kind: LongTermMemoryKind::Fact,
                topic: "sqlite archive recall".to_string(),
                content: "Archive memory remains searchable after a SQLite store reopen."
                    .to_string(),
                keywords: vec![
                    "archive".to_string(),
                    "sqlite".to_string(),
                    "reopen".to_string(),
                ],
                privacy: MemoryPrivacyClass::SharedWithSubject,
                source_chat_id: Some("chat-a".to_string()),
                source_type: Some(LongTermMemorySourceType::Conversation),
                source_scope: Some(LongTermMemorySourceScope::User),
                subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
                provenance: LongTermMemoryProvenance {
                    source_authority: MemoryEvidenceAuthority::UserAsserted,
                    semantic_judgment_source: Some(MemorySemanticJudgmentSource::RuntimeGate),
                },
                confidence: Some(LongTermMemoryConfidence::High),
                freshness: Some(LongTermMemoryFreshness::Stable),
                stale_hint: Some(LongTermMemoryStaleHint::ReviewBeforeUse),
                supporting_citations: vec!["operator:sqlite-archive".to_string()],
                canonical_entities: vec![CanonicalEntityRef {
                    key: CanonicalEntityKey {
                        kind: CanonicalEntityKind::System,
                        canonical_id: "sqlite-memory-archive".to_string(),
                    },
                    display_label: Some("SQLite memory archive".to_string()),
                    aliases: vec!["archive store".to_string(), "sqlite archive".to_string()],
                    evidence_refs: vec![canonical_evidence_ref_from_source(
                        "operator:sqlite-archive",
                    )
                    .expect("canonical archive evidence")],
                }],
                evidence_count: Some(1),
                observed_at: Some(100),
                source_revision: Some(1),
                governed_evidence_refs: Vec::new(),
            },
            100,
        );
        platform
            .state_fs()
            .write("runtime/state.json", b"state")
            .unwrap();
        let skill = support::seed_runtime_skill(&platform, "runtime_skill__alpha");
        platform.memory_store().set_memory("hello").unwrap();
        assert!(platform
            .read_events()
            .unwrap()
            .iter()
            .any(|event| event.kind_name == "memory.write"));
        skill
    };

    let reopened = support::open_store(config).unwrap();
    assert_eq!(
        reopened.state_fs().read("runtime/state.json").unwrap(),
        Some(b"state".to_vec())
    );
    assert_eq!(
        support::read_runtime_skill_owner(&reopened, &skill.physical_key),
        skill
    );
    assert_eq!(
        reopened
            .memory_space_long_term_memory_read_store("space:test")
            .expect("scoped long-term read store")
            .recall("archive", Some("chat-a"), 4)
            .unwrap()
            .len(),
        1
    );
    assert!(reopened.read_events().unwrap().len() >= 4);
}

#[test]
fn sqlite_store_bounds_each_request_and_accumulates_committed_history() {
    let root = std::env::temp_dir().join(format!(
        "beetle-memory-sqlite-store-budget-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let path = root.join("memory.sqlite3");
    let config = StoreBackendConfig::sqlite(&path, support::native_persistent_profile())
        .unwrap()
        .try_with_nonproduction_store_budget_limit(tiny_store_budget())
        .expect("tiny sqlite budget must be a valid semantic contraction");
    let platform = support::open_store(config).unwrap();

    platform.state_fs().write("first", b"12").unwrap();
    platform.state_fs().write("second", b"12").unwrap();
    platform.state_fs().write("third", b"1").unwrap();
    assert_eq!(
        platform.state_fs().read("second").unwrap().as_deref(),
        Some(&b"12"[..])
    );
    assert_eq!(
        platform.state_fs().read("third").unwrap().as_deref(),
        Some(&b"1"[..])
    );
    let err = platform
        .read_events()
        .expect_err("one unpaged history read must stay within its event budget");
    assert_eq!(err.stage(), "store_budget_exceeded");
    assert!(err.to_string().contains("event log"));

    let err = platform
        .state_fs()
        .write("oversized", b"12345")
        .expect_err("a single SQLite write must fit the blob budget");
    assert_eq!(err.stage(), "store_budget_exceeded");
    assert!(err.to_string().contains("blob bytes"));
    assert_eq!(platform.state_fs().read("oversized").unwrap(), None);

    let oversized_key = "k".repeat(65);
    let err = platform
        .state_fs()
        .write(&oversized_key, b"1")
        .expect_err("sqlite must reject oversized logical keys");
    assert_eq!(err.stage(), "store_budget_exceeded");
    assert!(err.to_string().contains("logical key"));
}
