mod support;
#[cfg(feature = "sqlite-store")]
use std::path::PathBuf;
#[cfg(feature = "sqlite-store")]
use std::sync::{Arc, Barrier};
#[cfg(feature = "sqlite-store")]
use std::thread;

#[cfg(feature = "sqlite-store")]
use bm_core::feature_gate::ProfileId;
use bm_sdk::nonproduction_replay_harness::{
    EmbeddedStoreEngine, MemoryStoreEvent, MemoryStoreEventKind, StoreCapacityBudget,
    StoreConsistentReadRequest, StoreEngine, StoreEngineMutation, StoreEventScope,
    StoreTransactionRequest,
};
#[cfg(feature = "sqlite-store")]
use bm_sdk::nonproduction_replay_harness::{StoreBackendConfig, StoreEventLog};
#[cfg(feature = "sqlite-store")]
use bm_sdk::nonproduction_replay_harness::{
    StoreJsonAddress, StoreJsonPrecondition, StoreTransactionReport,
};
#[cfg(feature = "sqlite-store")]
use serde_json::{json, Value};

const NAMESPACE: &str = "world_sense";
const KEY: &str = "concurrency-generation";

#[cfg(feature = "sqlite-store")]
fn temp_root(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "beetle-memory-store-concurrency-{name}-{}-{}",
        std::process::id(),
        unique_suffix()
    ))
}

#[cfg(feature = "sqlite-store")]
fn unique_suffix() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system time")
        .as_nanos()
}

fn event(id: &str) -> MemoryStoreEvent {
    MemoryStoreEvent::new(
        id,
        MemoryStoreEventKind::MemoryWrite,
        StoreEventScope::system("store_concurrency_contract"),
        1,
    )
    .with_plane(NAMESPACE)
    .with_record_key(KEY)
    .with_content_hash(id)
}

#[cfg(feature = "sqlite-store")]
fn put_request(
    transaction_id: &str,
    expected: StoreJsonPrecondition,
    value: Value,
) -> StoreTransactionRequest {
    StoreTransactionRequest::new(
        transaction_id,
        vec![expected],
        vec![
            StoreEngineMutation::PutJson {
                namespace: NAMESPACE.to_string(),
                key: KEY.to_string(),
                value,
            },
            StoreEngineMutation::AppendEvent {
                event: Box::new(event(transaction_id)),
            },
        ],
        None,
    )
}

#[cfg(feature = "sqlite-store")]
fn read_value(engine: &dyn StoreEngine, key: &str) -> Value {
    engine
        .read_consistent(&StoreConsistentReadRequest {
            json: vec![StoreJsonAddress::new(NAMESPACE, key)],
            blobs: Vec::new(),
            include_events: false,
        })
        .expect("consistent read")
        .json
        .into_iter()
        .next()
        .and_then(|doc| doc.value)
        .expect("stored value")
}

#[cfg(feature = "sqlite-store")]
fn assert_one_cas_winner(
    first: bm_core::Result<StoreTransactionReport>,
    second: bm_core::Result<StoreTransactionReport>,
) {
    let outcomes = [first, second];
    assert_eq!(outcomes.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(
        outcomes
            .iter()
            .filter(|result| result.as_ref().is_err_and(|error| {
                error.stage() == "memory_write_transaction_precondition_failed"
                    && matches!(error, bm_core::Error::Conflict { .. })
            }))
            .count(),
        1
    );
}

#[cfg(feature = "sqlite-store")]
#[test]
fn independent_sqlite_opens_exact_cas_has_one_winner() {
    let root = temp_root("sqlite-independent-open");
    let path = root.join("memory.sqlite3");
    let config = StoreBackendConfig::sqlite(
        &path,
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config");
    let (seed, _) = support::open_sqlite_engine(&config).expect("seed engine");
    let v1 = json!({"generation": 1});
    seed.commit_transaction(&put_request(
        "sqlite-seed",
        StoreJsonPrecondition::Absent {
            namespace: NAMESPACE.to_string(),
            key: KEY.to_string(),
        },
        v1.clone(),
    ))
    .expect("seed");

    let (first, _) = support::open_sqlite_engine(&config).expect("first engine");
    let (second, _) = support::open_sqlite_engine(&config).expect("second engine");
    let barrier = Arc::new(Barrier::new(2));
    let first_barrier = barrier.clone();
    let first_v1 = v1.clone();
    let first = thread::spawn(move || {
        first_barrier.wait();
        first.commit_transaction(&put_request(
            "sqlite-first",
            StoreJsonPrecondition::Exact {
                namespace: NAMESPACE.to_string(),
                key: KEY.to_string(),
                value: first_v1,
            },
            json!({"generation": 2, "writer": "first"}),
        ))
    });
    let second_barrier = barrier.clone();
    let second = thread::spawn(move || {
        second_barrier.wait();
        second.commit_transaction(&put_request(
            "sqlite-second",
            StoreJsonPrecondition::Exact {
                namespace: NAMESPACE.to_string(),
                key: KEY.to_string(),
                value: v1,
            },
            json!({"generation": 2, "writer": "second"}),
        ))
    });

    assert_one_cas_winner(
        first.join().expect("first writer"),
        second.join().expect("second writer"),
    );
    let (reader, _) = support::open_sqlite_engine(&config).expect("reader");
    assert_eq!(reader.read_events().expect("events").len(), 2);
    assert_eq!(read_value(&reader, KEY)["generation"], 2);
}

#[cfg(feature = "sqlite-store")]
#[test]
fn independent_sqlite_open_consistent_read_never_observes_mixed_generation() {
    let root = temp_root("sqlite-consistent-read");
    let config = StoreBackendConfig::sqlite(
        root.join("memory.sqlite3"),
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config");
    let (writer, _) = support::open_sqlite_engine(&config).expect("writer");
    let (reader, _) = support::open_sqlite_engine(&config).expect("reader");
    let keys = ["generation-a", "generation-b"];
    writer
        .commit_transaction(&generation_request(1, None, &keys))
        .expect("seed generation");

    let writer_thread = thread::spawn(move || {
        for generation in 2..=80 {
            writer
                .commit_transaction(&generation_request(generation, Some(generation - 1), &keys))
                .expect("replace generation");
        }
    });

    for _ in 0..160 {
        let read = reader
            .read_consistent(&StoreConsistentReadRequest {
                json: keys
                    .iter()
                    .map(|key| StoreJsonAddress::new(NAMESPACE, *key))
                    .collect(),
                blobs: Vec::new(),
                include_events: false,
            })
            .expect("consistent read");
        let generations = read
            .json
            .iter()
            .map(|doc| doc.value.as_ref().expect("value")["generation"].as_u64())
            .collect::<Vec<_>>();
        assert_eq!(generations.len(), 2);
        assert_eq!(generations[0], generations[1], "mixed generation: {read:?}");
    }
    writer_thread.join().expect("writer thread");
}

#[test]
fn embedded_transaction_rejects_append_only_audit_overflow() {
    let mut capacity = StoreCapacityBudget::full();
    capacity.event_log_max_items = 2;
    let engine = EmbeddedStoreEngine::new(capacity);
    for sequence in 1..=2 {
        engine
            .commit_transaction(&StoreTransactionRequest::new(
                format!("embedded-{sequence}"),
                Vec::new(),
                vec![StoreEngineMutation::AppendEvent {
                    event: Box::new(event(&format!("embedded-{sequence}"))),
                }],
                None,
            ))
            .expect("embedded append-only audit transaction");
    }
    let error = engine
        .commit_transaction(&StoreTransactionRequest::new(
            "embedded-3",
            Vec::new(),
            vec![StoreEngineMutation::AppendEvent {
                event: Box::new(event("embedded-3")),
            }],
            None,
        ))
        .expect_err("third event must not evict append-only audit history");
    assert_eq!(error.stage(), "store_budget_exceeded");

    let event_ids = engine
        .read_consistent(&StoreConsistentReadRequest {
            include_events: true,
            ..StoreConsistentReadRequest::default()
        })
        .expect("embedded consistent read")
        .events
        .into_iter()
        .map(|event| event.event_id)
        .collect::<Vec<_>>();
    assert_eq!(event_ids, vec!["embedded-1", "embedded-2"]);
}

#[cfg(feature = "sqlite-store")]
fn generation_request(
    generation: u64,
    expected_generation: Option<u64>,
    keys: &[&str],
) -> StoreTransactionRequest {
    let preconditions = keys
        .iter()
        .map(|key| match expected_generation {
            Some(expected) => StoreJsonPrecondition::Exact {
                namespace: NAMESPACE.to_string(),
                key: (*key).to_string(),
                value: json!({"generation": expected}),
            },
            None => StoreJsonPrecondition::Absent {
                namespace: NAMESPACE.to_string(),
                key: (*key).to_string(),
            },
        })
        .collect();
    let mut mutations = keys
        .iter()
        .map(|key| StoreEngineMutation::PutJson {
            namespace: NAMESPACE.to_string(),
            key: (*key).to_string(),
            value: json!({"generation": generation}),
        })
        .collect::<Vec<_>>();
    mutations.push(StoreEngineMutation::AppendEvent {
        event: Box::new(event(&format!("generation-{generation}"))),
    });
    StoreTransactionRequest::new(
        format!("generation-{generation}"),
        preconditions,
        mutations,
        None,
    )
}
