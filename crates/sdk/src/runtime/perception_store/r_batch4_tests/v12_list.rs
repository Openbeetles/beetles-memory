//! Restored `V-12` visual memory pagination, owner-prefix isolation, tamper & `stale` gate tests.

use bm_core::budget::{compile_runtime_budget, RuntimeBudgetInput};
use bm_core::memory::{
    PerceptionModality, PerceptionRetentionCeiling, PerceptionSourceKey, PerceptionSourceKind,
    PerceptionSourceRef, PerceptionTime,
};
use serde_json::json;

use crate::runtime::perception_store::episode_contract::perception_episode_owner_prefix;
use crate::runtime::perception_store::types::PerceptionEpisodeTombstoneV1;
use crate::runtime::perception_store::{
    PerceptionDeliveryEvidenceV1, PerceptionEpisodeEvidenceV1, PerceptionStore,
    PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_EPISODE_SCHEMA_VERSION,
    PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
};
use crate::storage::types::{Mutation, WriteBatch};

use super::open_counting_storage;

fn v12_episode(
    subject_id: &str,
    episode_id: &str,
    observed_at_unix_ms: u64,
) -> PerceptionEpisodeEvidenceV1 {
    PerceptionEpisodeEvidenceV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: "space:test".into(),
        subject_id: subject_id.into(),
        relationship_id: None,
        source: PerceptionSourceKey {
            subject_incarnation: 1,
            host_id: "host-1".into(),
            device_id: Some("cam-0".into()),
            source_id: format!("src-{episode_id}"),
            source_generation: 1,
        },
        revoke_epoch: 0,
        episode_id: episode_id.into(),
        input_id: format!("in-{episode_id}"),
        modality: PerceptionModality::Visual,
        source_kind: PerceptionSourceKind::HostVisualObservation,
        origin_ref: PerceptionSourceRef::Sensor {
            sensor_id: "camera".into(),
        },
        time: PerceptionTime {
            observed_at_unix_ms: Some(observed_at_unix_ms),
            presented_at_unix_ms: observed_at_unix_ms,
        },
        retention_ceiling: PerceptionRetentionCeiling::DurableSemantic,
        authorization_generation: 1,
        audio_free_video_sha256: None,
        observation: None,
        delivery: Some(PerceptionDeliveryEvidenceV1 {
            input_id: format!("in-{episode_id}"),
            packet_id: format!("pkt-{episode_id}"),
            turn_id: format!("turn-{episode_id}"),
            final_request_sha256: format!("sha256:{}", "a".repeat(64)),
            sent_media_sha256: format!("sha256:{}", "b".repeat(64)),
            receipt_sha256: format!("sha256:{}", "c".repeat(64)),
        }),
        media: None,
    }
}

#[test]
fn v12_list_visual_memory_paginates_filters_foreign_and_tombstones_and_rejects_tamper_and_stale() {
    let profile = crate::runtime::test_host_profile();
    let (storage, counters) = open_counting_storage(profile, None);
    let store = PerceptionStore::new(storage.clone());

    let mut expected_ids = Vec::new();
    let mut seed_batch = WriteBatch::new("seed-v12");
    for idx in 1..=66u64 {
        let ep = v12_episode("subject:a", &format!("ep-{idx:03}"), 1_000 + idx);
        expected_ids.push(ep.episode_id.clone());
        seed_batch.mutations.push(Mutation::PutJson {
            namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
            key: ep.key().unwrap(),
            value: bm_core::compact_runtime::json::to_value(&ep).unwrap(),
        });
    }
    expected_ids.reverse();
    let dead_a1 = v12_episode("subject:a", "ep-dead-1", 4_000);
    let dead_a2 = v12_episode("subject:a", "ep-dead-2", 4_001);
    let foreign_b1 = v12_episode("subject:b", "ep-foreign-1", 5_000);
    let foreign_b2 = v12_episode("subject:b", "ep-foreign-2", 5_001);
    for ep in [&dead_a1, &dead_a2, &foreign_b1, &foreign_b2] {
        seed_batch.mutations.push(Mutation::PutJson {
            namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
            key: ep.key().unwrap(),
            value: bm_core::compact_runtime::json::to_value(ep).unwrap(),
        });
    }
    for ep in [&dead_a1, &dead_a2, &foreign_b1] {
        let tomb = PerceptionEpisodeTombstoneV1 {
            schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
            memory_space_id: ep.memory_space_id.clone(),
            subject_id: ep.subject_id.clone(),
            source: ep.source.clone(),
            revoke_epoch: ep.revoke_epoch,
            episode_id: ep.episode_id.clone(),
            withdrawn_content_digest: ep.content_digest().unwrap(),
            deleted_at_unix_secs: 100,
        };
        seed_batch.mutations.push(Mutation::PutJson {
            namespace: PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(),
            key: ep.key().unwrap(),
            value: bm_core::compact_runtime::json::to_value(&tomb).unwrap(),
        });
    }
    storage.commit(seed_batch).unwrap();
    {
        let mut c = counters.lock().unwrap();
        c.json_reads.clear();
        c.json_prefix_scans.clear();
        c.json_key_windows.clear();
    }

    let listed = store
        .list_visual_memory_entries("space:test", "subject:a", "public:a", 1, None)
        .expect("paginated owner-prefixed list must succeed");
    assert_eq!(
        listed
            .iter()
            .map(|e| e.source.episode_id.clone())
            .collect::<Vec<_>>(),
        expected_ids
    );
    assert!(listed.iter().all(|e| e.source.subject_id == "public:a"));

    let prefix_a = perception_episode_owner_prefix("space:test", "subject:a").unwrap();
    let prefix_b = perception_episode_owner_prefix("space:test", "subject:b").unwrap();
    assert_ne!(prefix_a, prefix_b);
    let log = counters.lock().unwrap();
    assert!(log.json_prefix_scans.is_empty());
    assert!(log.json_key_windows.len() >= 2);
    assert!(log
        .json_key_windows
        .iter()
        .all(|(ns, p)| ns == PERCEPTION_EPISODE_NAMESPACE && p == &prefix_a));
    assert!(log
        .json_reads
        .iter()
        .all(|(_, k)| !k.starts_with(&prefix_b)));
    drop(log);

    let dead_a1_tomb = PerceptionEpisodeTombstoneV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: dead_a1.memory_space_id.clone(),
        subject_id: dead_a1.subject_id.clone(),
        source: dead_a1.source.clone(),
        revoke_epoch: dead_a1.revoke_epoch,
        episode_id: dead_a1.episode_id.clone(),
        withdrawn_content_digest: dead_a1.content_digest().unwrap(),
        deleted_at_unix_secs: 100,
    };

    // Tampered tombstone must fail closed.
    storage
        .commit(
            WriteBatch::new("tamper-tomb").with_mutation(Mutation::PutJson {
                namespace: PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(),
                key: dead_a1.key().unwrap(),
                value: json!({ "tampered": true }),
            }),
        )
        .unwrap();
    assert!(store
        .list_visual_memory_entries("space:test", "subject:a", "public:a", 1, None)
        .is_err());

    // Restore valid dead_a1 tombstone and tamper foreign subject:b episode:
    // under owner-prefix isolation, subject:a succeeds with 0 reads of subject:b,
    // while subject:b listing rejects its own tampered episode.
    storage
        .commit(
            WriteBatch::new("restore-and-tamper-foreign")
                .with_mutation(Mutation::PutJson {
                    namespace: PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(),
                    key: dead_a1.key().unwrap(),
                    value: bm_core::compact_runtime::json::to_value(&dead_a1_tomb).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
                    key: foreign_b1.key().unwrap(),
                    value: json!({ "tampered": true }),
                }),
        )
        .unwrap();
    counters.lock().unwrap().json_reads.clear();
    let listed_after_foreign_tamper = store
        .list_visual_memory_entries("space:test", "subject:a", "public:a", 1, None)
        .expect("subject:a listing must not read foreign subject:b keys");
    assert_eq!(listed_after_foreign_tamper.len(), expected_ids.len());
    assert!(counters
        .lock()
        .unwrap()
        .json_reads
        .iter()
        .all(|(_, k)| !k.starts_with(&prefix_b)));
    assert!(store
        .list_visual_memory_entries("space:test", "subject:b", "public:b", 1, None)
        .is_err());

    // Stale and expired runtime resource snapshots must fail closed before reading storage.
    let now_secs = 1_000;
    let fresh = storage.runtime_budget(now_secs);
    let stale_report = compile_runtime_budget(RuntimeBudgetInput {
        profile,
        resource_snapshot: fresh.resource_snapshot.clone().mark_stale(),
        static_platform_manifest: fresh.static_platform_manifest.clone(),
        provider_model_context_limit: None,
    });
    let stale_err = store
        .list_visual_memory_entries_with_budget(
            &stale_report,
            now_secs,
            "space:test",
            "subject:a",
            "public:a",
            1,
            None,
        )
        .unwrap_err();
    assert!(format!("{stale_err:?}").contains("stale_runtime_resource_snapshot"));

    let expired_err = store
        .list_visual_memory_entries_with_budget(
            &fresh,
            fresh.resource_snapshot.observed_at_unix_secs + 60,
            "space:test",
            "subject:a",
            "public:a",
            1,
            None,
        )
        .unwrap_err();
    assert!(format!("{expired_err:?}").contains("StaleOrExpired"));
}
