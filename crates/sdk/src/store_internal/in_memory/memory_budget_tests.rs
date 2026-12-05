use super::*;
use crate::{
    MemoryStoreEventKind, StoreEngineMutation, StoreEventScope,
    StoreScopedProjectionReplaceRequest, StoreScopedProjectionScope,
};
use bm_core::budget::{
    NonproductionRuntimeBudgetLimits, RuntimeBudgetAuthority, RuntimeStoreMedium,
    StaticPlatformManifest,
};
use bm_core::resource::{
    RuntimeResourceObservation, RuntimeResourceProbe, RuntimeResourceUnavailableReason,
};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};

const MIB: u64 = 1024 * 1024;
const TOTAL: u64 = 64 * MIB;
const RESERVE: u64 = TOTAL / 8;

#[derive(Default)]
struct Probe {
    live: bool,
    headroom: AtomicU64,
    block_next: Mutex<Option<(Arc<Barrier>, Arc<Barrier>)>>,
}

impl RuntimeResourceProbe for Probe {
    fn samples_volatile_memory_during_probe(&self) -> bool {
        self.live
    }

    fn probe(&self, now: u64) -> Result<RuntimeResourceObservation> {
        let sampled = self.headroom.load(Ordering::SeqCst);
        if let Some((started, finish)) = self.block_next.lock().unwrap().take() {
            started.wait();
            finish.wait();
        }
        let mut obs = RuntimeResourceObservation::unavailable(
            now,
            RuntimeResourceUnavailableReason::ProbeNotConfigured,
        );
        obs.memory_total_bytes = Some(TOTAL);
        obs.memory_available_bytes = Some(RESERVE + sampled);
        obs.unavailable_reason = None;
        obs.ttl_ms = 120_000;
        Ok(obs)
    }
}

struct Fixture {
    store: InMemoryStoreEngine,
    probe: Arc<Probe>,
    authority: Arc<RuntimeBudgetAuthority>,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

impl Fixture {
    fn open(headroom: u64) -> Self {
        Self::with_probe(headroom, true)
    }

    fn with_probe(headroom: u64, live: bool) -> Self {
        let profile = bm_core::feature_gate::ProfileId::native_dev_full().unwrap();
        let probe = Arc::new(Probe {
            live,
            ..Default::default()
        });
        probe.headroom.store(headroom, Ordering::SeqCst);
        let authority = Arc::new(
            RuntimeBudgetAuthority::with_nonproduction_host_probe(
                profile,
                StaticPlatformManifest::for_profile(profile, RuntimeStoreMedium::VolatileMemory),
                None,
                probe.clone(),
                NonproductionRuntimeBudgetLimits::default(),
                now(),
            )
            .unwrap(),
        );
        let store = InMemoryStoreEngine::new(StoreCapacityBudget::from_runtime_budget(
            authority.admission_store_ceiling(),
        ));
        Self {
            store,
            probe,
            authority,
        }
    }
    fn admission(&self) -> StoreTransactionAdmission {
        StoreTransactionAdmission::from_validated_runtime_budget(
            &self.authority.current_report(now()),
            self.authority.clone(),
            self.store.admission_authority(),
        )
    }
    fn refresh(&self, headroom: u64) -> StoreTransactionAdmission {
        self.probe.headroom.store(headroom, Ordering::SeqCst);
        self.authority.refresh(now()).unwrap();
        self.admission()
    }
}

fn put(key: &str, value: Value) -> StoreEngineMutation {
    StoreEngineMutation::PutJson {
        namespace: "memory-probe".into(),
        key: key.into(),
        value,
    }
}

fn request(mutations: Vec<StoreEngineMutation>) -> StoreTransactionRequest {
    StoreTransactionRequest::new("in-memory-capacity", vec![], mutations, None)
}

#[test]
fn turn_batch_restores_first_images_and_event_identity_after_late_failure() {
    let fixture = Fixture::open(4 * MIB);
    let admission = fixture.admission();
    let store = &fixture.store;
    let event = MemoryStoreEvent::new(
        "batch-event",
        MemoryStoreEventKind::MemoryWrite,
        StoreEventScope::new("agent", "owner", "channel", "chat"),
        7,
    );
    let put_blob = |value| StoreEngineMutation::PutBlob {
        namespace: "memory-probe".into(),
        key: "blob".into(),
        value,
    };
    let baseline = request(vec![put("key", Value::from("before")), put_blob(vec![1])]);
    store
        .commit_transaction_admitted(&baseline, &admission)
        .unwrap();
    let update = request(vec![
        put("key", Value::from("after")),
        put_blob(vec![2, 3]),
        StoreEngineMutation::AppendEvent {
            event: Box::new(event),
        },
    ]);
    let result = store.with_atomic_turn_batch(&mut |private| {
        private.commit_transaction_admitted(&update, &admission)?;
        assert!(matches!(
            store.state.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        ));
        assert_eq!(private.get_blob("memory-probe", "blob")?, Some(vec![2, 3]));
        private.commit_transaction_admitted(
            &request(vec![
                put("key", Value::from("last")),
                put("new", Value::Bool(true)),
                StoreEngineMutation::DeleteBlob {
                    namespace: "memory-probe".into(),
                    key: "blob".into(),
                },
            ]),
            &admission,
        )?;
        Err(Error::config("injected_late_failure", "roll back"))
    });
    assert_eq!(result.unwrap_err().stage(), "injected_late_failure");
    assert_eq!(
        store.get_json_value("memory-probe", "key").unwrap(),
        Some(Value::from("before"))
    );
    assert_eq!(store.get_json_value("memory-probe", "new").unwrap(), None);
    assert_eq!(
        store.get_blob("memory-probe", "blob").unwrap(),
        Some(vec![1])
    );
    assert!(store.read_events().unwrap().is_empty());
    store
        .with_atomic_turn_batch(&mut |private| {
            private
                .commit_transaction_admitted(&update, &admission)
                .map(|_| ())
        })
        .unwrap();
    assert_eq!(store.read_events().unwrap().len(), 1);
    assert_eq!(
        store.get_json_value("memory-probe", "key").unwrap(),
        Some(Value::from("after"))
    );
}

#[test]
fn turn_batch_charges_retained_before_images_across_inner_commits() {
    let fixture = Fixture::open(4 * MIB);
    let original = Value::String("x".repeat(2048));
    let prior = fixture.admission();
    let store = &fixture.store;
    for key in ["a", "b"] {
        store
            .commit_transaction_admitted(&request(vec![put(key, original.clone())]), &prior)
            .unwrap();
    }
    let mut admission = fixture.refresh(4 * MIB);
    let update = |key| request(vec![put(key, Value::Bool(true))]);
    let mut single_peak = 0;
    store
        .with_atomic_turn_batch(&mut |private| {
            single_peak = private
                .commit_transaction_admitted(&update("a"), &admission)?
                .budget_report
                .in_memory
                .unwrap()
                .staging_peak_bytes;
            Err(Error::config("measurement_complete", "discard write"))
        })
        .unwrap_err();
    admission
        .memory_sample
        .as_mut()
        .unwrap()
        .working_set
        .max_staging_bytes = single_peak;

    let mut applied = 0;
    let error = store
        .with_atomic_turn_batch(&mut |private| {
            for key in ["a", "b"] {
                private.commit_transaction_admitted(&update(key), &admission)?;
                applied += 1;
            }
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error.stage(), "store_medium_capacity");
    assert_eq!(applied, 1);
    for key in ["a", "b"] {
        assert_eq!(
            store.get_json_value("memory-probe", key).unwrap().as_ref(),
            Some(&original)
        );
    }
}

#[test]
fn small_keys_and_large_records_consume_the_same_sample_and_rejection_is_atomic() {
    let fixture = Fixture::open(320 * 1024);
    let admission = fixture.admission();
    let first = request(vec![put(
        "large",
        serde_json::json!({"body":"x".repeat(32*1024)}),
    )]);
    let receipt = fixture
        .store
        .commit_transaction_admitted(&first, &admission)
        .unwrap()
        .budget_report
        .in_memory
        .unwrap();
    assert!(receipt.staging_peak_bytes >= 32 * 1024);
    assert!(receipt.resident_bytes_after > receipt.resident_bytes_before + 32 * 1024);
    let mut count = 0;
    loop {
        let batch = request(vec![put(
            &format!("small-{count}"),
            serde_json::json!({"v":1}),
        )]);
        match fixture
            .store
            .commit_transaction_admitted(&batch, &admission)
        {
            Ok(_) => count += 1,
            Err(error) => {
                assert_eq!(error.stage(), "store_medium_capacity");
                break;
            }
        }
        assert!(count < 1024);
    }
    assert!(count > 32);
    assert!(fixture
        .store
        .get_json_value("memory-probe", &format!("small-{count}"))
        .unwrap()
        .is_none());
    let previous = fixture.store.state.lock().unwrap().resident_bytes();
    let huge = request(vec![
        put("marker", Value::Bool(true)),
        put("huge", Value::String("y".repeat(128 * 1024))),
    ]);
    assert_eq!(
        fixture
            .store
            .commit_transaction_admitted(&huge, &admission)
            .unwrap_err()
            .stage(),
        "store_medium_capacity"
    );
    assert_eq!(
        previous,
        fixture.store.state.lock().unwrap().resident_bytes()
    );
    assert!(fixture
        .store
        .get_json_value("memory-probe", "marker")
        .unwrap()
        .is_none());
    assert_eq!(
        fixture
            .store
            .get_json_value("memory-probe", "large")
            .unwrap()
            .unwrap()["body"]
            .as_str()
            .unwrap()
            .len(),
        32 * 1024
    );
    // This observation is much smaller than the image already in the Store.
    // The old allocation is already included in the OS observation.
    let new = fixture.refresh(64 * 1024);
    fixture
        .store
        .commit_transaction_admitted(
            &request(vec![StoreEngineMutation::DeleteJson {
                namespace: "memory-probe".into(),
                key: "small-0".into(),
            }]),
            &new,
        )
        .unwrap();
    let restored = fixture.refresh(2 * MIB);
    fixture
        .store
        .commit_transaction_admitted(&huge, &restored)
        .unwrap();
}

#[test]
fn refresh_overlapping_a_commit_carries_its_growth_until_a_clean_sample() {
    let second = request(vec![put("second", Value::String("x".repeat(16 * 1024)))]);
    let reference = Fixture::open(2 * MIB);
    let needed = reference
        .store
        .commit_transaction_admitted(&second, &reference.admission())
        .unwrap()
        .budget_report
        .in_memory
        .unwrap()
        .staging_peak_bytes;
    let fixture = Fixture::open(2 * MIB);
    let old = fixture.admission();
    let first = request(vec![put("first", Value::String("x".repeat(16 * 1024)))]);
    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    fixture.probe.headroom.store(needed, Ordering::SeqCst);
    *fixture.probe.block_next.lock().unwrap() = Some((entered.clone(), release.clone()));
    let authority = fixture.authority.clone();
    let worker = std::thread::spawn(move || authority.refresh(now()).unwrap());
    entered.wait();
    fixture
        .store
        .commit_transaction_admitted(&first, &old)
        .unwrap();
    release.wait();
    worker.join().unwrap();
    assert_eq!(
        fixture
            .store
            .commit_transaction_admitted(&second, &fixture.admission())
            .unwrap_err()
            .stage(),
        "store_medium_capacity"
    );
    assert!(fixture
        .store
        .get_json_value("memory-probe", "second")
        .unwrap()
        .is_none());
    let clean = fixture
        .store
        .commit_transaction_admitted(&second, &fixture.refresh(needed))
        .unwrap()
        .budget_report
        .in_memory
        .unwrap();
    assert_eq!(clean.available_additional_bytes, needed);
    assert_eq!(clean.staging_peak_bytes, needed);
}

#[test]
fn refreshing_a_cached_observation_with_the_same_timestamp_never_refunds_a_committed_write() {
    let fixed = now();
    let large = request(vec![put("large", Value::String("z".repeat(32 * 1024)))]);
    let reference = Fixture::open(2 * MIB);
    let threshold = reference
        .store
        .commit_transaction_admitted(&large, &reference.admission())
        .unwrap()
        .budget_report
        .in_memory
        .unwrap()
        .staging_peak_bytes;
    let cached = Fixture::with_probe(threshold, false);
    cached.authority.refresh(fixed).unwrap();
    cached
        .store
        .commit_transaction_admitted(
            &request(vec![put("first", Value::String("x".repeat(16 * 1024)))]),
            &cached.admission(),
        )
        .unwrap();
    for _ in 0..2 {
        cached.authority.refresh(fixed).unwrap();
        assert_eq!(
            cached
                .store
                .commit_transaction_admitted(&large, &cached.admission())
                .unwrap_err()
                .stage(),
            "store_medium_capacity"
        );
        assert!(cached
            .store
            .get_json_value("memory-probe", "large")
            .unwrap()
            .is_none());
    }
}

#[test]
fn deleting_pre_sample_tiny_keys_does_not_turn_their_node_allowance_into_free_ram() {
    let fixture = Fixture::open(2 * MIB);
    let old = fixture.admission();
    for i in 0..40 {
        fixture
            .store
            .commit_transaction_admitted(
                &request(vec![put(&format!("tiny-{i}"), Value::Null)]),
                &old,
            )
            .unwrap();
    }
    let large = request(vec![put("large", Value::String("z".repeat(32 * 1024)))]);
    let needed = fixture
        .store
        .commit_transaction_admitted(&large, &old)
        .unwrap()
        .budget_report
        .in_memory
        .unwrap()
        .staging_peak_bytes;
    fixture
        .store
        .commit_transaction_admitted(
            &request(vec![StoreEngineMutation::DeleteJson {
                namespace: "memory-probe".into(),
                key: "large".into(),
            }]),
            &old,
        )
        .unwrap();
    // Enough for the large write until this later, separately committed allocation.
    let sample = fixture.refresh(needed + 8 * 1024);
    fixture
        .store
        .commit_transaction_admitted(
            &request(vec![put("late", Value::String("x".repeat(16 * 1024)))]),
            &sample,
        )
        .unwrap();
    for i in 0..24 {
        fixture
            .store
            .commit_transaction_admitted(
                &request(vec![StoreEngineMutation::DeleteJson {
                    namespace: "memory-probe".into(),
                    key: format!("tiny-{i}"),
                }]),
                &sample,
            )
            .unwrap();
    }
    assert_eq!(
        fixture
            .store
            .commit_transaction_admitted(&large, &sample)
            .unwrap_err()
            .stage(),
        "store_medium_capacity"
    );
    assert!(fixture
        .store
        .get_json_value("memory-probe", "large")
        .unwrap()
        .is_none());
    fixture
        .store
        .commit_transaction_admitted(&large, &fixture.refresh(needed))
        .unwrap();
}

#[test]
fn scoped_event_replacement_preserves_other_subjects_and_rolls_back_at_the_watermark() {
    let f = Fixture::open(4 * MIB);
    let event = |id: &str, subject: &str, body: &str| {
        MemoryStoreEvent::new(
            id,
            MemoryStoreEventKind::MemoryProjection,
            StoreEventScope::new("agent", "owner", "test", "archive")
                .with_memory_space("scope")
                .with_subject(subject),
            1,
        )
        .with_plane("test")
        .with_record_key(id)
        .with_payload("text", body)
    };
    let old = event("a-old", "a", "old");
    let other = event("b-keep", "b", "retained");
    f.store
        .commit_transaction_admitted(
            &request(vec![
                StoreEngineMutation::AppendEvent {
                    event: Box::new(old.clone()),
                },
                StoreEngineMutation::AppendEvent {
                    event: Box::new(other.clone()),
                },
            ]),
            &f.admission(),
        )
        .unwrap();
    let import = StoreScopedProjectionReplaceRequest {
        scope: StoreScopedProjectionScope::subject("scope", "a").unwrap(),
        json_namespaces: vec![],
        json_docs: vec![],
        events: vec![event("a-new", "a", &"\0".repeat(32 * 1024))],
        preserve_protected_owner_state: false,
        source_closure: None,
    };
    // The JSON digest escapes each NUL into six output bytes.
    let low = f.refresh(320 * 1024);
    assert_eq!(
        f.store
            .replace_scoped_projection(&import, &low)
            .unwrap_err()
            .stage(),
        "store_medium_capacity"
    );
    assert_eq!(f.store.read_events().unwrap(), vec![old, other.clone()]);
    f.store
        .replace_scoped_projection(&import, &f.refresh(2 * MIB))
        .unwrap();
    assert_eq!(
        f.store.read_events().unwrap(),
        vec![other, import.events[0].clone()]
    );
    let state = f.store.state.lock().unwrap();
    assert!(
        !state.event_ids.contains("a-old")
            && state.event_ids.contains("a-new")
            && state.event_ids.contains("b-keep")
    );
}
