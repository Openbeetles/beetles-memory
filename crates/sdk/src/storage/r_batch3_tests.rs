//! R-Batch 3 negative & golden-vector tests for `InMemoryBackend` dynamic budgets (`NV-09`)
//! and engine-level raw MOR namespace prohibition (`NV-10`).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use bm_core::feature_gate::ProfileId;
use bm_core::memory::{MemoryMutationOperationKind, MEMORY_MUTATION_RECEIPT_NAMESPACE};
use bm_core::orchestrator::PressureLevel;
use bm_core::resource::{RuntimeResourceObservation, RuntimeResourceProbe};
use serde_json::json;

use crate::storage::config::StoreBackendConfig;
use crate::storage::error::STORE_MEDIUM_CAPACITY_STAGE;
use crate::storage::tests::{native_persistent_profile, sample_receipt_with_kind};
use crate::storage::types::{IdempotencySpec, Mutation, WriteBatch};
use crate::storage::MemoryStorage;

struct DynamicFirmwareHeapProbe {
    heap_free_bytes: AtomicU64,
    largest_block_bytes: AtomicU64,
    ttl_ms: AtomicU64,
    fail_probe: AtomicBool,
}

impl DynamicFirmwareHeapProbe {
    fn new(heap_free: u64, largest_block: u64) -> Self {
        Self {
            heap_free_bytes: AtomicU64::new(heap_free),
            largest_block_bytes: AtomicU64::new(largest_block),
            ttl_ms: AtomicU64::new(120_000),
            fail_probe: AtomicBool::new(false),
        }
    }
}

impl RuntimeResourceProbe for DynamicFirmwareHeapProbe {
    fn probe(&self, now_secs: u64) -> bm_core::Result<RuntimeResourceObservation> {
        if self.fail_probe.load(Ordering::SeqCst) {
            return Err(bm_core::Error::config(
                "test_firmware_probe",
                "simulated_probe_failure",
            ));
        }
        let free = self.heap_free_bytes.load(Ordering::SeqCst);
        let largest = self.largest_block_bytes.load(Ordering::SeqCst);
        Ok(RuntimeResourceObservation {
            observed_at_unix_secs: now_secs,
            ttl_ms: self.ttl_ms.load(Ordering::SeqCst),
            stale: false,
            pressure: PressureLevel::Normal,
            available_parallelism: Some(1),
            memory_total_bytes: None,
            memory_available_bytes: None,
            internal_heap_free_bytes: Some(free),
            internal_heap_minimum_free_bytes: Some(free),
            internal_heap_largest_block_bytes: Some(largest),
            psram_total_bytes: None,
            psram_free_bytes: None,
            psram_largest_block_bytes: None,
            storage_total_bytes: Some(4 * 1024 * 1024),
            storage_available_bytes: Some(2 * 1024 * 1024),
            unavailable_reason: None,
            unavailable_detail: None,
        })
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(1)
}

#[test]
fn nv09_fresh_open_is_zero_generation_and_zero_events_for_in_memory_and_embedded() {
    let profile = native_persistent_profile();
    let mem = MemoryStorage::open(StoreBackendConfig::in_memory(profile).unwrap()).unwrap();
    let (mem_gen, mem_events) = mem
        .with_snapshot(|s| Ok((s.generation()?, s.read_events()?.len())))
        .unwrap();
    assert_eq!(mem_gen, 0);
    assert_eq!(mem_events, 0);

    let emb = MemoryStorage::open(StoreBackendConfig::embedded(ProfileId::EspEmbeddedSdk).unwrap())
        .unwrap();
    let (emb_gen, emb_events) = emb
        .with_snapshot(|s| Ok((s.generation()?, s.read_events()?.len())))
        .unwrap();
    assert_eq!(emb_gen, 0);
    assert_eq!(emb_events, 0);
}

#[test]
fn nv09_in_memory_enforces_snapshot_max_bytes_and_dynamic_volatile_headroom_with_atomic_rollback() {
    // 1. Start with ample RAM headroom (2 MiB free, 1 MiB largest block) on ESP profile
    //    so `snapshot_max_bytes` (256 KiB) is hit before volatile RAM headroom.
    let probe = Arc::new(DynamicFirmwareHeapProbe::new(2 * 1024 * 1024, 1024 * 1024));
    let cfg = StoreBackendConfig::in_memory(ProfileId::EspEmbeddedSdk).unwrap();
    let store = MemoryStorage::open_with_firmware_resource_probe(cfg, Some(probe.clone())).unwrap();

    store
        .commit(WriteBatch::new("tx-seed").with_mutation(Mutation::PutJson {
            namespace: "world_sense".to_string(),
            key: "keep".to_string(),
            value: json!({"v": 1}),
        }))
        .unwrap();
    let gen_after_seed = store.with_snapshot(|s| s.generation()).unwrap();
    assert_eq!(gen_after_seed, 1);

    // 2. Commit exceeding `capacity.snapshot_max_bytes` fails closed with zero state mutation.
    let cap_bytes = store.capacity().snapshot_max_bytes;
    let oversized_json = json!({"blob": "a".repeat(cap_bytes + 64)});
    let cap_err = store
        .commit(
            WriteBatch::new("tx-over-snapshot-bytes").with_mutation(Mutation::PutJson {
                namespace: "world_sense".to_string(),
                key: "too-big".to_string(),
                value: oversized_json.clone(),
            }),
        )
        .expect_err("commit exceeding snapshot_max_bytes must fail closed");
    assert_eq!(cap_err.stage(), "store_budget_exceeded");
    assert_eq!(
        store.with_snapshot(|s| s.generation()).unwrap(),
        gen_after_seed
    );
    assert_eq!(store.get_json("world_sense", "too-big").unwrap(), None);
    assert_eq!(
        store.get_json("world_sense", "keep").unwrap(),
        Some(json!({"v": 1}))
    );

    // 3. `replace_snapshot` exceeding `capacity.snapshot_max_bytes` fails closed cleanly.
    let mut big_snap = store.export_snapshot().unwrap();
    big_snap
        .json
        .entry("world_sense".to_string())
        .or_default()
        .insert("snap-big".to_string(), oversized_json);
    let snap_cap_err = store
        .replace_snapshot(big_snap)
        .expect_err("replace_snapshot exceeding snapshot_max_bytes must fail closed");
    assert_eq!(snap_cap_err.stage(), "store_budget_exceeded");
    assert_eq!(
        store.with_snapshot(|s| s.generation()).unwrap(),
        gen_after_seed
    );
    assert_eq!(store.get_json("world_sense", "snap-big").unwrap(), None);

    // 4. Shrink live volatile memory headroom to 1 KiB (9 KiB free - 8 KiB ESP reserve).
    probe.heap_free_bytes.store(9 * 1024, Ordering::SeqCst);
    probe.largest_block_bytes.store(9 * 1024, Ordering::SeqCst);
    store
        .runtime_budget_authority()
        .refresh(now_secs())
        .unwrap();

    let medium_payload = json!({"text": "b".repeat(2048)});
    let ram_err = store
        .commit(
            WriteBatch::new("tx-over-headroom").with_mutation(Mutation::PutJson {
                namespace: "world_sense".to_string(),
                key: "over-ram".to_string(),
                value: medium_payload.clone(),
            }),
        )
        .expect_err("commit exceeding live volatile_memory_headroom must fail closed");
    assert_eq!(ram_err.stage(), STORE_MEDIUM_CAPACITY_STAGE);
    assert_eq!(
        store.with_snapshot(|s| s.generation()).unwrap(),
        gen_after_seed
    );
    assert_eq!(store.get_json("world_sense", "over-ram").unwrap(), None);

    let mut medium_snap = store.export_snapshot().unwrap();
    medium_snap
        .json
        .entry("world_sense".to_string())
        .or_default()
        .insert("snap-ram".to_string(), medium_payload);
    let snap_ram_err = store
        .replace_snapshot(medium_snap)
        .expect_err("replace_snapshot exceeding live volatile_memory_headroom must fail closed");
    assert_eq!(snap_ram_err.stage(), STORE_MEDIUM_CAPACITY_STAGE);
    assert_eq!(
        store.with_snapshot(|s| s.generation()).unwrap(),
        gen_after_seed
    );
    assert_eq!(store.get_json("world_sense", "snap-ram").unwrap(), None);

    // 5. Force TTL expiry + probe failure -> `current_report_shared(now_secs)` refreshes into
    //    `ProbeFailed` (`volatile_memory_headroom == None`) and blocks writes cleanly.
    probe
        .heap_free_bytes
        .store(2 * 1024 * 1024, Ordering::SeqCst);
    probe
        .largest_block_bytes
        .store(1024 * 1024, Ordering::SeqCst);
    probe.ttl_ms.store(1_000, Ordering::SeqCst);
    store
        .runtime_budget_authority()
        .refresh(now_secs().saturating_sub(10))
        .unwrap();
    probe.fail_probe.store(true, Ordering::SeqCst);
    let unavailable_err = store
        .commit(
            WriteBatch::new("tx-probe-failed").with_mutation(Mutation::PutJson {
                namespace: "world_sense".to_string(),
                key: "while-unavailable".to_string(),
                value: json!({"v": 2}),
            }),
        )
        .expect_err("failed resource probe must reject InMemory writes");
    assert_eq!(unavailable_err.stage(), STORE_MEDIUM_CAPACITY_STAGE);
    assert_eq!(
        store.get_json("world_sense", "while-unavailable").unwrap(),
        None
    );

    // 6. Recover probe -> writes succeed again without losing original state.
    probe.fail_probe.store(false, Ordering::SeqCst);
    probe.ttl_ms.store(120_000, Ordering::SeqCst);
    store
        .runtime_budget_authority()
        .refresh(now_secs())
        .unwrap();
    store
        .commit(
            WriteBatch::new("tx-recovered").with_mutation(Mutation::PutJson {
                namespace: "world_sense".to_string(),
                key: "after-recovery".to_string(),
                value: json!({"ok": true}),
            }),
        )
        .expect("recovered headroom allows writes");
    assert_eq!(
        store.get_json("world_sense", "keep").unwrap(),
        Some(json!({"v": 1}))
    );
    assert_eq!(
        store.get_json("world_sense", "after-recovery").unwrap(),
        Some(json!({"ok": true}))
    );
}

#[test]
fn nv10_engine_rejects_raw_mor_mutations_while_allowing_idempotency_spec() {
    let profile = native_persistent_profile();
    for cfg in [
        StoreBackendConfig::in_memory(profile).unwrap(),
        StoreBackendConfig::embedded(ProfileId::EspEmbeddedSdk).unwrap(),
    ] {
        let store = MemoryStorage::open(cfg).unwrap();
        let intent = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let receipt =
            sample_receipt_with_kind("op-r3-mor", intent, MemoryMutationOperationKind::Write);

        // 1. Raw PutJson without Precondition::JsonAbsent must fail closed.
        let raw_put = store
            .commit(
                WriteBatch::new("tx-raw-mor-put").with_mutation(Mutation::PutJson {
                    namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                    key: "forged-receipt".to_string(),
                    value: serde_json::to_value(&receipt).unwrap(),
                }),
            )
            .expect_err("raw PutJson on MOR namespace must fail closed");
        assert!(
            raw_put
                .to_string()
                .contains("raw_mutation_receipt_namespace_forbidden"),
            "unexpected error: {raw_put}"
        );

        // 2. Raw PutJson WITH Precondition::JsonAbsent but invalid receipt JSON must fail closed.
        let forged_put = store
            .commit(
                WriteBatch::new("tx-forged-mor-json")
                    .with_precondition(crate::storage::types::Precondition::JsonAbsent {
                        namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                        key: "forged-json".to_string(),
                    })
                    .with_mutation(Mutation::PutJson {
                        namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                        key: "forged-json".to_string(),
                        value: json!({"forged": true}),
                    }),
            )
            .expect_err("invalid receipt JSON must fail closed");
        assert!(
            forged_put
                .to_string()
                .contains("invalid_mutation_receipt_contract"),
            "unexpected error: {forged_put}"
        );

        let spec = IdempotencySpec {
            receipt_storage_key: "idem-real".to_string(),
            intent_digest: intent.to_string(),
            receipt: receipt.clone(),
            quota: None,
            max_receipts: None,
        };

        // 3. Unguarded raw PutJson piggybacked alongside a valid idempotency spec must fail closed.
        let piggyback_put = store
            .commit(
                WriteBatch::new("tx-piggyback-mor")
                    .with_idempotency(spec.clone())
                    .with_mutation(Mutation::PutJson {
                        namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                        key: "forged-other-key".to_string(),
                        value: serde_json::to_value(&receipt).unwrap(),
                    }),
            )
            .expect_err("piggybacked raw PutJson on MOR namespace must fail closed");
        assert!(
            piggyback_put
                .to_string()
                .contains("raw_mutation_receipt_namespace_forbidden"),
            "unexpected error: {piggyback_put}"
        );

        // 4. Legitimate idempotency write succeeds and replays cleanly.
        let ok_batch = WriteBatch::new("tx-idem-ok")
            .with_idempotency(spec)
            .with_mutation(Mutation::PutJson {
                namespace: "world_sense".to_string(),
                key: "k1".to_string(),
                value: json!({"v": 1}),
            });
        let r1 = store.commit(ok_batch.clone()).unwrap();
        assert!(r1.replayed_receipt.is_none());
        let r2 = store.commit(ok_batch).unwrap();
        assert_eq!(r2.replayed_receipt, Some(receipt.clone()));

        // 5. Overwriting an existing receipt even with JsonAbsent must fail with OCC conflict.
        let overwrite_err = store
            .commit(
                WriteBatch::new("tx-overwrite-mor")
                    .with_precondition(crate::storage::types::Precondition::JsonAbsent {
                        namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                        key: "idem-real".to_string(),
                    })
                    .with_mutation(Mutation::PutJson {
                        namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                        key: "idem-real".to_string(),
                        value: serde_json::to_value(&receipt).unwrap(),
                    }),
            )
            .expect_err("existing receipt cannot be overwritten");
        assert!(
            overwrite_err
                .to_string()
                .contains("precondition_json_not_absent"),
            "unexpected error: {overwrite_err}"
        );

        // 6. Raw DeleteJson and DeleteJsonIfPresent on MOR namespace must both fail closed
        //    under Standard and SoulGovernance privileges.
        for priv_level in [
            crate::storage::types::WritePrivilege::Standard,
            crate::storage::types::WritePrivilege::SoulGovernance,
        ] {
            for del_mut in [
                Mutation::DeleteJson {
                    namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                    key: "idem-real".to_string(),
                },
                Mutation::DeleteJsonIfPresent {
                    namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                    key: "idem-real".to_string(),
                },
            ] {
                let err = store
                    .commit(
                        WriteBatch::new("tx-raw-mor-del")
                            .with_privilege(priv_level)
                            .with_mutation(del_mut),
                    )
                    .expect_err("raw DeleteJson on MOR namespace must fail closed");
                assert!(
                    err.to_string()
                        .contains("raw_mutation_receipt_namespace_forbidden"),
                    "unexpected error: {err}"
                );
            }
        }
        assert!(store
            .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, "idem-real")
            .unwrap()
            .is_some());
    }
}
