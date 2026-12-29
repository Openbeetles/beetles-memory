use super::*;
use bm_sdk::MemoryStoreHandle;
use rusqlite::Connection;
use std::path::Path;

fn large_transcript_database(path: &Path, config: &StoreBackendConfig) -> Connection {
    let db = Connection::open(path).unwrap();
    db.execute("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<4100)
        INSERT INTO bm_kv(namespace,key,value_json,updated_seq) SELECT 'long_term_extraction_state',printf('unrelated-%d',i),json_quote(hex(zeroblob(500))),0 FROM n",[]).unwrap();
    let report = MemoryStoreHandle::verify_sqlite(config).unwrap();
    assert!(
        report.is_valid() && report.checked_json > 4100,
        "{report:?}"
    );
    db
}

fn expect_lost_authority(
    root: &Path,
    config: &StoreBackendConfig,
    stage: &str,
    namespaces: &[&str],
) {
    let path = root.join("memory.sqlite3");
    let bytes = std::fs::read(&path).unwrap();
    let outcome = MemoryStoreHandle::repair_sqlite(config).unwrap();
    assert!(
        !outcome.repaired
            && !outcome.verification.is_valid()
            && outcome.verification.physical_complete
            && outcome.verification.logical_complete
            && namespaces
                .iter()
                .all(|namespace| outcome
                    .verification
                    .findings
                    .iter()
                    .any(|f| f.stage == stage
                        && f.namespace.as_deref() == Some(*namespace)
                        && !f.derived_index)),
        "{outcome:?}"
    );
    assert!(std::fs::read(&path).unwrap() == bytes);
    assert!(!root.join("memory.sqlite3-journal").exists());
    std::fs::remove_dir_all(root).unwrap();
}

pub(super) fn check_erased_session(
    root: &Path,
    config: &StoreBackendConfig,
    record: &TranscriptTurnRecord,
) {
    let db = large_transcript_database(&root.join("memory.sqlite3"), config);
    let retained = bm_core::memory::SessionMessage::new(
        &record.input_messages[0].message_id,
        "user",
        "private erased message",
        1,
        1,
        "human",
        "human",
    );
    db.execute(
        "INSERT INTO bm_kv(namespace,key,value_json,updated_seq) VALUES ('session',?1,?2,0) ON CONFLICT(namespace,key) DO UPDATE SET value_json=excluded.value_json",
        rusqlite::params![
            record.session_chat_id,
            serde_json::to_string(&[retained]).unwrap()
        ],
    )
    .unwrap();
    drop(db);
    let path = root.join("memory.sqlite3");
    let bytes = std::fs::read(&path).unwrap();
    let outcome = MemoryStoreHandle::repair_sqlite(config).unwrap();
    assert!(
        !outcome.repaired
            && !outcome.verification.is_valid()
            && outcome
                .verification
                .findings
                .iter()
                .any(|f| f.stage == "erased_transcript_session_retained"
                    && f.namespace.as_deref() == Some("session")
                    && !f.derived_index),
        "{outcome:?}"
    );
    assert!(std::fs::read(&path).unwrap() == bytes);
    assert!(!root.join("memory.sqlite3-journal").exists());
    std::fs::remove_dir_all(root).unwrap();
}

pub(super) fn check_attr_membership(root: &Path, config: &StoreBackendConfig) {
    let db = large_transcript_database(&root.join("memory.sqlite3"), config);
    assert_eq!(
        db.execute(
            "DELETE FROM bm_kv WHERE namespace='conversation_transcript_aux_manifests'",
            []
        )
        .unwrap(),
        1
    );
    drop(db);
    expect_lost_authority(
        root,
        config,
        "conversation_transcript_query_closure",
        &[
            "conversation_transcript_attr",
            "conversation_transcript_derived_ref",
        ],
    );
}
