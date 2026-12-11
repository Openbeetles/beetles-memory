#![cfg(feature = "sqlite-store")]
mod support;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use std::time::{SystemTime, UNIX_EPOCH};

use bm_sdk::{
    LongTermMemoryDraft, LongTermMemoryKind, LongTermMemoryProvenance, MemoryEvidenceAuthority,
    MemoryMutationExecution, MemoryMutationReceipt, MemoryPrivacyClass, MemoryRuntime,
    MemorySubjectVisibilityPolicy, MemoryWriteRequest, ParsedLongTermMemoryExtraction,
    StoreBackendConfig,
};

const OPERATION_ID: &str = "store-contract-durable-operation";
const MEMORY_SPACE_ID: &str = "space:test";
const RECEIPT_NAMESPACE: &str = "memory_mutation_receipts";
const AUDIT_NAMESPACE: &str = "memory_mutation_audits";

fn temp_root(name: &str) -> PathBuf {
    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "beetle-memory-operation-recovery-{name}-{}-{suffix}",
        std::process::id()
    ))
}

fn sqlite_config(path: &Path) -> StoreBackendConfig {
    StoreBackendConfig::sqlite(path, support::native_persistent_profile()).expect("sqlite config")
}

fn operation_request(_runtime: &MemoryRuntime) -> MemoryWriteRequest {
    MemoryWriteRequest::LongTermExtraction {
        extraction: ParsedLongTermMemoryExtraction {
            upserts: vec![LongTermMemoryDraft {
                kind: LongTermMemoryKind::Project,
                privacy: MemoryPrivacyClass::SharedWithSubject,
                topic: "durable_operation_recovery".to_string(),
                content: "One operation identity must commit one durable effect.".to_string(),
                keywords: vec!["durable".to_string(), "operation".to_string()],
                source_chat_id: Some("chat-a".to_string()),
                source_type: None,
                source_scope: None,
                subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
                provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::UserAsserted),
                confidence: None,
                freshness: None,
                stale_hint: None,
                supporting_citations: vec!["store-contract:durable-operation".to_string()],
                canonical_entities: Vec::new(),
                evidence_count: Some(1),
                observed_at: Some(100),
                source_revision: Some(1),
                governed_evidence_refs: Vec::new(),
            }],
            deletes: Vec::new(),
            skill_writes: Vec::new(),
        },
    }
}

fn assert_authoritative_pair(
    platform: &bm_sdk::nonproduction_replay_harness::StorePlatform,
    receipt: &MemoryMutationReceipt,
) {
    let key = receipt.identity.storage_key();
    let receipt_docs = platform
        .read_json_docs_by_keys(RECEIPT_NAMESPACE, std::slice::from_ref(&key))
        .expect("read authoritative receipt");
    let audit_docs = platform
        .read_json_docs_by_keys(AUDIT_NAMESPACE, std::slice::from_ref(&key))
        .expect("read authoritative audit");
    assert_eq!(receipt_docs.len(), 1, "exactly one receipt must persist");
    assert_eq!(audit_docs.len(), 1, "exactly one audit must persist");
    assert_eq!(
        serde_json::from_value::<MemoryMutationReceipt>(receipt_docs[0].value.clone())
            .expect("decode persisted receipt"),
        *receipt
    );
    assert_eq!(
        audit_docs[0].value["transaction_id"],
        receipt.transaction_id
    );
    assert_eq!(audit_docs[0].value["intent_digest"], receipt.intent_digest);
    assert_eq!(
        audit_docs[0].value["effect_plan_digest"],
        receipt.effect_plan_digest
    );
}

#[test]
fn sqlite_maintenance_preserves_an_unpaired_or_divergent_generic_mutation_operation() {
    let root = temp_root("verify-operation-pair");
    std::fs::create_dir(&root).unwrap();
    let path = root.join("store.db");
    let config = sqlite_config(&path);
    let platform = support::open_store(config.clone()).unwrap();
    let limit = platform.capacity().kv_max_entries;
    let runtime = support::runtime_for_scope(&platform, MEMORY_SPACE_ID, 100);
    let MemoryMutationExecution::Committed { receipt, .. } = runtime
        .write_operation(OPERATION_ID, operation_request(&runtime))
        .unwrap()
    else {
        panic!("commit synthetic factual operation")
    };
    let key = receipt.identity.storage_key();
    drop(runtime);
    drop(platform);
    let db = rusqlite::Connection::open(&path).unwrap();
    let (audit_rowid, audit): (i64, String) = db
        .query_row(
            "SELECT rowid,value_json FROM bm_kv WHERE namespace=?1 AND key=?2",
            rusqlite::params![AUDIT_NAMESPACE, &key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let receipt_rowid: i64 = db
        .query_row(
            "SELECT rowid FROM bm_kv WHERE namespace=?1 AND key=?2",
            rusqlite::params![RECEIPT_NAMESPACE, &key],
            |r| r.get(0),
        )
        .unwrap();
    for large in [false, true] {
        if large {
            db.execute("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<=?1)
                INSERT INTO bm_kv(namespace,key,value_json) SELECT 'long_term_extraction_state',printf('unrelated-%d',i),'null' FROM n",
                [i64::try_from(limit).unwrap()]).unwrap();
        }
        let valid = bm_sdk::MemoryStoreHandle::verify_sqlite(&config).unwrap();
        assert!(valid.is_valid(), "intact generic operation: {valid:?}");
        let original_receipt: String = db
            .query_row(
                "SELECT value_json FROM bm_kv WHERE rowid=?1",
                [receipt_rowid],
                |r| r.get(0),
            )
            .unwrap();
        for (delete_receipt, delete_audit) in [(false, true), (true, false), (false, false)] {
            if delete_receipt || delete_audit {
                let row = if delete_receipt {
                    receipt_rowid
                } else {
                    audit_rowid
                };
                assert_eq!(
                    db.execute("DELETE FROM bm_kv_rows WHERE rowid=?1", [row])
                        .unwrap(),
                    1
                );
            } else {
                assert_eq!(db.execute("UPDATE bm_kv_rows SET value_json=json_set(value_json,'$.effect_plan_digest',?1) WHERE rowid=?2",rusqlite::params![format!("sha256:{}","f".repeat(64)),audit_rowid]).unwrap(),1);
            }
            let before = std::fs::read(&path).unwrap();
            let report = bm_sdk::MemoryStoreHandle::verify_sqlite(&config).unwrap();
            let witness = if delete_receipt {
                audit_rowid
            } else {
                receipt_rowid
            };
            assert!(report.logical_complete && report.findings.iter().any(|f| !f.derived_index && f.stage=="memory_write_transaction_repair_required" && f.row_id==Some(witness)), "large={large} missing_receipt={delete_receipt} missing_audit={delete_audit} {report:?}");
            assert!(
                !bm_sdk::MemoryStoreHandle::repair_sqlite(&config)
                    .unwrap()
                    .repaired
            );
            assert_eq!(std::fs::read(&path).unwrap(), before);
            if delete_receipt || delete_audit {
                let (row, namespace, value) = if delete_receipt {
                    (receipt_rowid, RECEIPT_NAMESPACE, &original_receipt)
                } else {
                    (audit_rowid, AUDIT_NAMESPACE, &audit)
                };
                db.execute(
                    "INSERT INTO bm_kv_rows(rowid,namespace,key,value_json) VALUES(?1,?2,?3,?4)",
                    rusqlite::params![row, namespace, &key, value],
                )
                .unwrap();
            } else {
                db.execute(
                    "UPDATE bm_kv_rows SET value_json=?1 WHERE rowid=?2",
                    rusqlite::params![&audit, audit_rowid],
                )
                .unwrap();
            }
        }
    }
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn sqlite_multiprocess_same_operation_identity_converges_to_one_receipt() {
    const WORKERS: usize = 4;
    let root = temp_root("sqlite-multiprocess");
    std::fs::create_dir_all(&root).expect("create sqlite operation root");
    let path = root.join("memory.sqlite3");
    let initializer =
        support::open_store(sqlite_config(&path)).expect("initialize sqlite operation store");
    let release = root.join("release");
    let mut children = Vec::new();
    for index in 0..WORKERS {
        let ready = root.join(format!("ready-{index}"));
        let outcome = root.join(format!("outcome-{index}.json"));
        let child = Command::new(std::env::current_exe().expect("test executable"))
            .arg("--exact")
            .arg("sqlite_mutation_operation_worker")
            .arg("--nocapture")
            .env("BM_OPERATION_SQLITE_WORKER", "1")
            .env("BM_OPERATION_SQLITE_PATH", &path)
            .env("BM_OPERATION_WORKER_READY", &ready)
            .env("BM_OPERATION_WORKER_RELEASE", &release)
            .env("BM_OPERATION_WORKER_OUTCOME", &outcome)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sqlite operation worker");
        children.push((child, ready, outcome));
        let deadline = Instant::now() + Duration::from_secs(15);
        while !children
            .last()
            .expect("just-pushed sqlite worker")
            .1
            .exists()
        {
            assert!(
                Instant::now() < deadline,
                "sqlite worker {index} did not become ready"
            );
            thread::sleep(Duration::from_millis(2));
        }
    }
    std::fs::write(&release, b"release").expect("release sqlite operation workers");

    let mut committed = 0;
    let mut replayed = 0;
    let mut receipts = Vec::new();
    for (mut child, _, outcome) in children {
        assert!(child.wait().expect("wait sqlite worker").success());
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(outcome).expect("read sqlite worker outcome"))
                .expect("decode sqlite worker outcome");
        match value["outcome"].as_str() {
            Some("committed") => committed += 1,
            Some("replayed") => replayed += 1,
            other => panic!("unexpected sqlite worker outcome: {other:?}"),
        }
        receipts.push(
            serde_json::from_value::<MemoryMutationReceipt>(value["receipt"].clone())
                .expect("decode sqlite worker receipt"),
        );
    }
    assert_eq!(committed, 1, "exactly one process may commit the effect");
    assert_eq!(replayed, WORKERS - 1);
    assert!(receipts.windows(2).all(|pair| pair[0] == pair[1]));

    drop(initializer);
    let platform =
        support::open_store(sqlite_config(&path)).expect("reopen sqlite operation store");
    let runtime = support::runtime_for_scope(&platform, MEMORY_SPACE_ID, 100);
    let MemoryMutationExecution::Replayed { receipt } = runtime
        .write_operation(OPERATION_ID, operation_request(&runtime))
        .expect("replay after sqlite multiprocess convergence")
    else {
        panic!("reopen must replay the committed operation")
    };
    assert_eq!(receipt, receipts[0]);
    assert_authoritative_pair(&platform, &receipt);
}

#[test]
fn sqlite_mutation_operation_worker() {
    if std::env::var_os("BM_OPERATION_SQLITE_WORKER").is_none() {
        return;
    }
    let path =
        PathBuf::from(std::env::var_os("BM_OPERATION_SQLITE_PATH").expect("sqlite operation path"));
    let ready = PathBuf::from(
        std::env::var_os("BM_OPERATION_WORKER_READY").expect("sqlite worker ready path"),
    );
    let release = PathBuf::from(
        std::env::var_os("BM_OPERATION_WORKER_RELEASE").expect("sqlite worker release path"),
    );
    let outcome_path = PathBuf::from(
        std::env::var_os("BM_OPERATION_WORKER_OUTCOME").expect("sqlite worker outcome path"),
    );
    let platform = support::open_store(sqlite_config(&path)).expect("open sqlite worker store");
    let runtime = support::runtime_for_scope(&platform, MEMORY_SPACE_ID, 100);
    std::fs::write(&ready, b"ready").expect("announce sqlite worker readiness");
    let deadline = Instant::now() + Duration::from_secs(15);
    while !release.exists() {
        assert!(Instant::now() < deadline, "sqlite worker release timed out");
        thread::sleep(Duration::from_millis(2));
    }
    let (outcome, receipt) = match runtime
        .write_operation(OPERATION_ID, operation_request(&runtime))
        .expect("execute sqlite operation")
    {
        MemoryMutationExecution::Committed { receipt, .. } => ("committed", receipt),
        MemoryMutationExecution::Replayed { receipt } => ("replayed", receipt),
        MemoryMutationExecution::Rejected { report } => {
            panic!("durable operation unexpectedly rejected: {report:?}")
        }
    };
    std::fs::write(
        outcome_path,
        serde_json::to_vec(&serde_json::json!({
            "outcome": outcome,
            "receipt": receipt,
        }))
        .expect("encode sqlite worker outcome"),
    )
    .expect("persist sqlite worker outcome");
}
