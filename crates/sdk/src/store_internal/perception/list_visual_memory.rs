use std::collections::BTreeSet;

use bm_core::compact_runtime::CompactSortExt;
use bm_core::{Error, Result};

use super::{
    invalid, PerceptionEpisodeEvidenceV1, PERCEPTION_EPISODE_NAMESPACE,
    PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
};
use crate::store_internal::config::StoreCapacityBudget;
use crate::store_internal::platform::current_unix_secs;
use crate::store_internal::schema::admit_store_json_document;
use crate::{StorePlatform, VisualMemoryEntry};

const VISUAL_MEMORY_LIST_STAGE: &str = "visual_memory_list";

impl StorePlatform {
    pub(crate) fn list_visual_memory_entries(
        &self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        public_subject_id: &str,
        subject_incarnation: u64,
        relationship_id: Option<&str>,
    ) -> Result<Vec<VisualMemoryEntry>> {
        let authority = self.runtime_budget_authority();
        let now_secs = current_unix_secs();
        let runtime_budget = crate::RuntimeBudgetLease::active_report_shared(&authority)
            .unwrap_or_else(|| authority.current_report_shared(now_secs));
        if runtime_budget.resource_snapshot.stale {
            return Err(Error::config_code(
                VISUAL_MEMORY_LIST_STAGE,
                "stale_runtime_resource_snapshot",
            ));
        }
        runtime_budget.validate_for_admission(now_secs)?;
        let capacity = StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget);
        let page_size = (capacity.snapshot_max_bytes / (24 * 1024))
            .min(capacity.kv_max_entries / 2)
            .clamp(1, 64);

        let mut session = self.open_catalog_immutable_read_session(capacity)?;
        let mut after = String::new();
        let mut entries = Vec::new();
        loop {
            let page_keys = session.json_keys_with_prefix(
                PERCEPTION_EPISODE_NAMESPACE,
                "",
                &after,
                page_size,
            )?;
            if page_keys.is_empty() {
                break;
            }
            after = page_keys.last().cloned().unwrap_or_default();
            let addresses: Vec<(String, String)> = page_keys
                .iter()
                .map(|key| (PERCEPTION_EPISODE_NAMESPACE.to_owned(), key.clone()))
                .collect();
            let reads = session.read_json_known_keys(&addresses)?;
            let mut matched = Vec::new();
            for read in reads {
                let Some(value) = read.value else {
                    continue;
                };
                admit_store_json_document(
                    PERCEPTION_EPISODE_NAMESPACE,
                    &read.key,
                    &value,
                    VISUAL_MEMORY_LIST_STAGE,
                )?;
                let episode: PerceptionEpisodeEvidenceV1 =
                    bm_core::compact_runtime::json::from_value(value)
                        .map_err(|error| invalid(error.to_string()))?;
                if episode.source.subject_incarnation != subject_incarnation
                    || episode.memory_space_id != memory_space_id
                    || episode.subject_id != mounted_subject_id
                    || episode.relationship_id.as_deref() != relationship_id
                {
                    continue;
                }
                matched.push((read.key, episode));
            }
            session.checkpoint_catalog_batch()?;
            if matched.is_empty() {
                continue;
            }
            let tombstone_addresses: Vec<(String, String)> = matched
                .iter()
                .map(|(key, _)| {
                    (
                        PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.to_owned(),
                        key.clone(),
                    )
                })
                .collect();
            let tombstone_reads = session.read_json_known_keys(&tombstone_addresses)?;
            let mut tombstoned = BTreeSet::new();
            for tread in tombstone_reads {
                let Some(tomb_val) = tread.value else {
                    continue;
                };
                admit_store_json_document(
                    PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
                    &tread.key,
                    &tomb_val,
                    VISUAL_MEMORY_LIST_STAGE,
                )?;
                tombstoned.insert(tread.key);
            }
            session.checkpoint_catalog_batch()?;
            for (key, episode) in matched {
                if tombstoned.contains(&key) {
                    continue;
                }
                let mut source = episode.source_ref_validated()?;
                source.subject_id = public_subject_id.into();
                entries.push(VisualMemoryEntry {
                    source,
                    observed_at_unix_ms: episode.time.observed_at_unix_ms,
                    observation: episode.observation.map(|observation| observation.text),
                    media_available: episode.media.is_some(),
                });
            }
        }
        entries.compact_sort_by(|left, right| {
            right
                .observed_at_unix_ms
                .cmp(&left.observed_at_unix_ms)
                .then_with(|| left.source.episode_id.cmp(&right.source.episode_id))
        });
        Ok(entries)
    }
}

#[cfg(all(test, feature = "nonproduction-replay-harness"))]
mod tests {
    use super::*;
    use crate::store_internal::perception::{
        PerceptionDeliveryEvidenceV1, PerceptionEpisodeTombstoneV1,
        PERCEPTION_EPISODE_SCHEMA_VERSION,
    };
    use crate::store_internal::StoreBackendConfig;
    use crate::ProfileId;
    use bm_core::memory::{
        PerceptionModality, PerceptionRetentionCeiling, PerceptionSourceKey, PerceptionSourceKind,
        PerceptionSourceRef, PerceptionTime,
    };

    fn sample_episode(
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
    fn v12_list_visual_memory_paginates_filters_foreign_and_tombstones_and_rejects_tamper() {
        let config = StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk).unwrap();
        let platform = StorePlatform::open(config).unwrap();

        // Insert 70 episodes (> 64 max page_size) to force multi-page immutable catalog pagination:
        // 66 live for subject:a, 2 tombstoned for subject:a, and 2 live for foreign subject:b.
        let mut expected_ids = Vec::new();
        for idx in 1..=66u64 {
            let ep = sample_episode("subject:a", &format!("ep-{idx:03}"), 1_000 + idx);
            expected_ids.push(ep.episode_id.clone());
            platform
                .engine_for_test()
                .put_json_value(
                    PERCEPTION_EPISODE_NAMESPACE,
                    &ep.key().unwrap(),
                    bm_core::compact_runtime::json::to_value(&ep).unwrap(),
                )
                .unwrap();
        }
        expected_ids.reverse();
        let dead_a1 = sample_episode("subject:a", "ep-dead-1", 4_000);
        let dead_a2 = sample_episode("subject:a", "ep-dead-2", 4_001);
        let foreign_b1 = sample_episode("subject:b", "ep-foreign-1", 5_000);
        let foreign_b2 = sample_episode("subject:b", "ep-foreign-2", 5_001);

        for ep in [&dead_a1, &dead_a2, &foreign_b1, &foreign_b2] {
            platform
                .engine_for_test()
                .put_json_value(
                    PERCEPTION_EPISODE_NAMESPACE,
                    &ep.key().unwrap(),
                    bm_core::compact_runtime::json::to_value(ep).unwrap(),
                )
                .unwrap();
        }
        let make_tomb = |ep: &PerceptionEpisodeEvidenceV1| PerceptionEpisodeTombstoneV1 {
            schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
            memory_space_id: ep.memory_space_id.clone(),
            subject_id: ep.subject_id.clone(),
            source: ep.source.clone(),
            revoke_epoch: ep.revoke_epoch,
            episode_id: ep.episode_id.clone(),
            withdrawn_content_digest: ep.content_digest().unwrap(),
            deleted_at_unix_secs: 100,
        };
        let tomb_1 = make_tomb(&dead_a1);
        let tomb_2 = make_tomb(&dead_a2);
        for (ep, tomb) in [(&dead_a1, &tomb_1), (&dead_a2, &tomb_2)] {
            platform
                .engine_for_test()
                .put_json_value(
                    PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
                    &ep.key().unwrap(),
                    bm_core::compact_runtime::json::to_value(tomb).unwrap(),
                )
                .unwrap();
        }

        let listed = platform
            .list_visual_memory_entries("space:test", "subject:a", "public:a", 1, None)
            .expect("paginated list must succeed");
        let ids: Vec<String> = listed.iter().map(|e| e.source.episode_id.clone()).collect();
        assert_eq!(ids, expected_ids);
        assert!(listed.iter().all(|e| e.source.subject_id == "public:a"));

        // Tampered tombstone must be rejected (parity with JDec admission).
        platform
            .engine_for_test()
            .put_json_value(
                PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
                &dead_a1.key().unwrap(),
                serde_json::json!({ "tampered": true }),
            )
            .unwrap();
        assert!(platform
            .list_visual_memory_entries("space:test", "subject:a", "public:a", 1, None)
            .is_err());

        // Restore valid tombstone, then tamper a foreign episode -> must be rejected.
        platform
            .engine_for_test()
            .put_json_value(
                PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
                &dead_a1.key().unwrap(),
                bm_core::compact_runtime::json::to_value(&tomb_1).unwrap(),
            )
            .unwrap();
        platform
            .engine_for_test()
            .put_json_value(
                PERCEPTION_EPISODE_NAMESPACE,
                &foreign_b1.key().unwrap(),
                serde_json::json!({ "tampered": true }),
            )
            .unwrap();
        assert!(platform
            .list_visual_memory_entries("space:test", "subject:a", "public:a", 1, None)
            .is_err());
    }
}
