//! R-Batch 4 negative and golden-vector tests for perception (`NV-11`, `V-12`, `F-08`, `F-10`).

mod nv11_redteam;
mod v12_list;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use bm_core::budget::RuntimeBudgetAuthority;
use bm_core::memory::{
    plan_long_term_memory_upsert, ConversationCatalogHead, LongTermMemoryDraft,
    LongTermMemoryEntryPlan, LongTermMemoryKind, LongTermMemoryProvenance,
    LongTermMemoryVersionMaterial, MemoryEvidenceAuthority, MemoryPrivacyClass,
    MemorySubjectVisibilityPolicy, PerceptionRetentionCeiling, PerceptionSourceKind,
};
use bm_core::Result;
use serde_json::Value;

use crate::runtime::perception_store::episode_contract::perception_turn_taint_key;
use crate::runtime::perception_store::tx_validator::validate_perception_post_image_in_snapshot;
use crate::runtime::perception_store::types::{
    PerceptionEpisodeTombstoneV1, PerceptionGenerationEpochV1,
};
use crate::runtime::perception_store::{
    perception_source_commitment, perception_source_fence_key, PerceptionSourceAuthorizationV1,
    PerceptionSourceEpisodeCountV1, PerceptionSourceFenceV1, PerceptionSourceRetentionBanV1,
    PerceptionStore, PerceptionTurnTaintV1, PERCEPTION_EPISODE_NAMESPACE,
    PERCEPTION_EPISODE_SCHEMA_VERSION, PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
    PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE, PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
    PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE, PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE,
    PERCEPTION_SOURCE_FENCE_NAMESPACE, PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
    PERCEPTION_TURN_TAINT_NAMESPACE,
};
use crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE;
use crate::storage::backend::{StorageBackend, StorageSnapshot};
use crate::storage::config::{StoreBackendConfig, StoreCapacityBudget};
use crate::storage::error::{StoreMountMode, StoreOpenReport};
use crate::storage::in_memory::InMemoryBackend;
use crate::storage::transcript_index::{
    CatalogWindowQuery, MessageIndexWindowHit, MessageIndexWindowQuery,
};
use crate::storage::types::{
    MemoryStoreEvent, Mutation, Precondition, StoreEventScope, StoreSnapshot, WriteBatch,
    WriteCommitReport,
};
use crate::storage::MemoryStorage;

#[derive(Default, Debug)]
pub(super) struct AccessCounters {
    pub(super) json_reads: Vec<(String, String)>,
    pub(super) blob_reads: Vec<(String, String)>,
    pub(super) json_prefix_scans: Vec<(String, String)>,
    pub(super) json_key_windows: Vec<(String, String)>,
}

pub(super) struct CountingSnapshot<'a> {
    pub(super) inner: &'a dyn StorageSnapshot,
    pub(super) counters: Arc<Mutex<AccessCounters>>,
}

impl StorageSnapshot for CountingSnapshot<'_> {
    fn get_json(&self, namespace: &str, key: &str) -> Result<Option<Value>> {
        self.counters
            .lock()
            .unwrap()
            .json_reads
            .push((namespace.to_string(), key.to_string()));
        self.inner.get_json(namespace, key)
    }

    fn get_json_batch(&self, namespace: &str, keys: &[String]) -> Result<BTreeMap<String, Value>> {
        let mut c = self.counters.lock().unwrap();
        for k in keys {
            c.json_reads.push((namespace.to_string(), k.clone()));
        }
        drop(c);
        self.inner.get_json_batch(namespace, keys)
    }

    fn list_json_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<(String, Value)>> {
        self.counters
            .lock()
            .unwrap()
            .json_prefix_scans
            .push((namespace.to_string(), prefix.to_string()));
        self.inner.list_json_prefix(namespace, prefix)
    }

    fn list_json_range(
        &self,
        namespace: &str,
        start_inclusive: &str,
        end_inclusive: &str,
    ) -> Result<Vec<(String, Value)>> {
        self.inner
            .list_json_range(namespace, start_inclusive, end_inclusive)
    }

    fn list_json_keys_prefix_window(
        &self,
        namespace: &str,
        prefix: &str,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>> {
        self.counters
            .lock()
            .unwrap()
            .json_key_windows
            .push((namespace.to_string(), prefix.to_string()));
        self.inner
            .list_json_keys_prefix_window(namespace, prefix, after_key, limit)
    }

    fn count_json_prefix(&self, namespace: &str, prefix: &str) -> Result<usize> {
        self.inner.count_json_prefix(namespace, prefix)
    }

    fn query_catalog_window(
        &self,
        query: &CatalogWindowQuery<'_>,
    ) -> Result<Vec<(String, ConversationCatalogHead)>> {
        self.inner.query_catalog_window(query)
    }

    fn query_message_index_window(
        &self,
        query: &MessageIndexWindowQuery<'_>,
    ) -> Result<Vec<MessageIndexWindowHit>> {
        self.inner.query_message_index_window(query)
    }

    fn get_blob(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
        self.counters
            .lock()
            .unwrap()
            .blob_reads
            .push((namespace.to_string(), key.to_string()));
        self.inner.get_blob(namespace, key)
    }

    fn list_blob_keys_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<String>> {
        self.inner.list_blob_keys_prefix(namespace, prefix)
    }

    fn read_events(&self) -> Result<Vec<MemoryStoreEvent>> {
        self.inner.read_events()
    }

    fn export_snapshot(&self) -> Result<StoreSnapshot> {
        self.inner.export_snapshot()
    }

    fn generation(&self) -> Result<u64> {
        self.inner.generation()
    }
}

struct CountingBackend {
    inner: Arc<dyn StorageBackend>,
    counters: Arc<Mutex<AccessCounters>>,
}

impl StorageBackend for CountingBackend {
    fn open_report(&self) -> &StoreOpenReport {
        self.inner.open_report()
    }

    fn capacity(&self) -> StoreCapacityBudget {
        self.inner.capacity()
    }

    fn with_snapshot(&self, f: &mut dyn FnMut(&dyn StorageSnapshot) -> Result<()>) -> Result<()> {
        let counters = Arc::clone(&self.counters);
        self.inner.with_snapshot(&mut |snap| {
            let wrapped = CountingSnapshot {
                inner: snap,
                counters: Arc::clone(&counters),
            };
            f(&wrapped)
        })
    }

    fn commit(&self, batch: WriteBatch) -> Result<WriteCommitReport> {
        self.inner.commit(batch)
    }

    fn replace_snapshot(&self, snapshot: StoreSnapshot) -> Result<()> {
        self.inner.replace_snapshot(snapshot)
    }
}

pub(super) fn open_counting_storage(
    profile: crate::ProfileId,
    authority: Option<Arc<RuntimeBudgetAuthority>>,
) -> (MemoryStorage, Arc<Mutex<AccessCounters>>) {
    let cfg = StoreBackendConfig::in_memory(profile).unwrap();
    let base = MemoryStorage::open(cfg.clone()).unwrap();
    let auth = authority.unwrap_or_else(|| base.runtime_budget_authority());
    let inner: Arc<dyn StorageBackend> = Arc::new(
        InMemoryBackend::open(
            &cfg,
            base.capacity(),
            StoreMountMode::ReadWrite,
            false,
            Arc::clone(&auth),
        )
        .unwrap(),
    );
    let counters = Arc::new(Mutex::new(AccessCounters::default()));
    let wrapped = Arc::new(CountingBackend {
        inner,
        counters: Arc::clone(&counters),
    });
    (MemoryStorage::from_backend(cfg, auth, wrapped), counters)
}

fn open_mem_storage() -> MemoryStorage {
    let profile = crate::runtime::test_host_profile();
    MemoryStorage::open(StoreBackendConfig::in_memory(profile).unwrap()).unwrap()
}

#[test]
fn nv11_six_control_and_tombstone_tables_reject_delete_and_monotonic_rollback() {
    let storage = open_mem_storage();
    let scope = super::tests::sample_scope(Some("turn-1"));
    let src = super::tests::sample_source();
    let ev_scope = super::tests::sample_event_scope();
    let max_entries = storage.capacity().kv_max_entries;

    let id_key = perception_source_fence_key("space-p", "subj-p", None, &src).unwrap();
    let ep = super::tests::sample_episode(&scope, &src, "ep-ctrl", None);
    let ep_key = ep.key().unwrap();
    let tomb = PerceptionEpisodeTombstoneV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: "space-p".into(),
        subject_id: "subj-p".into(),
        source: src.clone(),
        revoke_epoch: 0,
        episode_id: "ep-ctrl".into(),
        withdrawn_content_digest: ep.content_digest().unwrap(),
        deleted_at_unix_secs: 200,
    };
    let auth = PerceptionSourceAuthorizationV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: "space-p".into(),
        subject_id: "subj-p".into(),
        relationship_id: None,
        source: src.clone(),
        source_kind: PerceptionSourceKind::HostVisualObservation,
        revoke_epoch: 0,
        authorization_generation: 2,
        retention_ceiling: PerceptionRetentionCeiling::DurableSemantic,
        user_consent_attested: true,
        policy_manifest_revision: 0,
        policy_manifest_digest: None,
        updated_at_unix_secs: 200,
    };
    let fence = PerceptionSourceFenceV1 {
        subject_incarnation: src.subject_incarnation,
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: "space-p".into(),
        subject_id: "subj-p".into(),
        relationship_id: None,
        host_id: src.host_id.clone(),
        device_id: src.device_id.clone(),
        source_id: src.source_id.clone(),
        revoked_source_generation: 2,
        revoked_epoch: 0,
        permission_revoked_through: Some(PerceptionGenerationEpochV1 {
            source_generation: 1,
            revoke_epoch: 0,
        }),
        updated_at_unix_secs: 200,
    };
    let ban = PerceptionSourceRetentionBanV1 {
        subject_incarnation: src.subject_incarnation,
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: "space-p".into(),
        subject_id: "subj-p".into(),
        relationship_id: None,
        host_id: src.host_id.clone(),
        device_id: src.device_id.clone(),
        source_id: src.source_id.clone(),
        policy_revision: 2,
        retention_ceiling: PerceptionRetentionCeiling::EphemeralSession,
        updated_at_unix_secs: 200,
    };
    let count = PerceptionSourceEpisodeCountV1::from_episode(&ep, 2, 0);
    let taint_key = perception_turn_taint_key("space-p", "subj-p", 1, "sess-1", "turn-1").unwrap();
    let c1 = perception_source_commitment(&src, "in-1", 0).unwrap();
    let taint = PerceptionTurnTaintV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: "space-p".into(),
        subject_id: "subj-p".into(),
        subject_incarnation: 1,
        session_id: "sess-1".into(),
        turn_id: "turn-1".into(),
        retention_ceiling: PerceptionRetentionCeiling::EphemeralSession,
        source_commitments: vec![c1],
        first_seen_at_unix_secs: 150,
        updated_at_unix_secs: 200,
    };
    storage
        .commit(
            WriteBatch::new("seed-ctrl")
                .with_mutation(Mutation::PutJson {
                    namespace: PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(),
                    key: ep_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&tomb).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
                    key: id_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&auth).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: PERCEPTION_SOURCE_FENCE_NAMESPACE.into(),
                    key: id_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&fence).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
                    key: id_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&ban).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(),
                    key: id_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&count).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: PERCEPTION_TURN_TAINT_NAMESPACE.into(),
                    key: taint_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&taint).unwrap(),
                }),
        )
        .unwrap();

    // 1. All 6 protected control & tombstone tables reject BOTH DeleteJson and DeleteJsonIfPresent.
    for (ns, k) in [
        (PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE, ep_key.as_str()),
        (PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE, id_key.as_str()),
        (PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE, id_key.as_str()),
        (PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, id_key.as_str()),
        (PERCEPTION_SOURCE_FENCE_NAMESPACE, id_key.as_str()),
        (PERCEPTION_TURN_TAINT_NAMESPACE, taint_key.as_str()),
    ] {
        for del in [
            Mutation::DeleteJson {
                namespace: ns.into(),
                key: k.into(),
            },
            Mutation::DeleteJsonIfPresent {
                namespace: ns.into(),
                key: k.into(),
            },
        ] {
            let mut batch = WriteBatch::new("del-ctrl").with_mutation(del);
            let res = storage.with_snapshot(|snap| {
                validate_perception_post_image_in_snapshot(snap, &ev_scope, &mut batch, max_entries)
            });
            assert!(res.is_err(), "delete on {ns} must be rejected");
        }
    }

    // 2. Monotonic rollback / rewrite checks across all 5 control tables.
    fn check_put_err<T: serde::Serialize>(
        storage: &MemoryStorage,
        ev_scope: &StoreEventScope,
        max_entries: usize,
        ns: &str,
        k: &str,
        val: &T,
        label: &str,
    ) {
        let mut batch = WriteBatch::new(label).with_mutation(Mutation::PutJson {
            namespace: ns.into(),
            key: k.into(),
            value: bm_core::compact_runtime::json::to_value(val).unwrap(),
        });
        let res = storage.with_snapshot(|snap| {
            validate_perception_post_image_in_snapshot(snap, ev_scope, &mut batch, max_entries)
        });
        assert!(res.is_err(), "expected rejection for {label}");
    }

    let mut bad_fence = fence.clone();
    bad_fence.revoked_source_generation = 1;
    check_put_err(
        &storage,
        &ev_scope,
        max_entries,
        PERCEPTION_SOURCE_FENCE_NAMESPACE,
        &id_key,
        &bad_fence,
        "fence-revoked-rollback",
    );
    check_put_err(
        &storage,
        &ev_scope,
        max_entries,
        PERCEPTION_SOURCE_FENCE_NAMESPACE,
        &id_key,
        &fence,
        "fence-identical-rewrite",
    );

    let mut bad_ban = ban.clone();
    bad_ban.policy_revision = 2;
    check_put_err(
        &storage,
        &ev_scope,
        max_entries,
        PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
        &id_key,
        &bad_ban,
        "ban-revision-not-incremented",
    );
    let mut wide_ban = ban.clone();
    wide_ban.policy_revision = 3;
    wide_ban.retention_ceiling = PerceptionRetentionCeiling::DurableSemantic;
    check_put_err(
        &storage,
        &ev_scope,
        max_entries,
        PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
        &id_key,
        &wide_ban,
        "ban-ceiling-widened",
    );

    let mut bad_auth = auth.clone();
    bad_auth.authorization_generation = 2;
    bad_auth.retention_ceiling = PerceptionRetentionCeiling::EphemeralSession;
    check_put_err(
        &storage,
        &ev_scope,
        max_entries,
        PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
        &id_key,
        &bad_auth,
        "auth-gen-not-advancing",
    );

    let mut bad_taint = taint.clone();
    bad_taint.retention_ceiling = PerceptionRetentionCeiling::DurableSemantic;
    check_put_err(
        &storage,
        &ev_scope,
        max_entries,
        PERCEPTION_TURN_TAINT_NAMESPACE,
        &taint_key,
        &bad_taint,
        "taint-ceiling-loosened",
    );
    let mut dropped_taint = taint.clone();
    dropped_taint.source_commitments = vec![perception_source_commitment(&src, "in-2", 0).unwrap()];
    check_put_err(
        &storage,
        &ev_scope,
        max_entries,
        PERCEPTION_TURN_TAINT_NAMESPACE,
        &taint_key,
        &dropped_taint,
        "taint-source-dropped",
    );

    let bad_count = PerceptionSourceEpisodeCountV1::from_episode(&ep, 3, 1);
    check_put_err(
        &storage,
        &ev_scope,
        max_entries,
        PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE,
        &id_key,
        &bad_count,
        "count-without-episode",
    );
}

#[test]
fn nv11_cross_subject_writes_zero_occ_and_zero_untouched_media_blob_reads() {
    let storage = open_mem_storage();
    let store = PerceptionStore::new(storage.clone());
    let scope_a = super::tests::sample_scope(Some("turn-a"));
    let src_a = super::tests::sample_source();
    let ev_a = super::tests::sample_event_scope();
    let max_entries = storage.capacity().kv_max_entries;

    store
        .register_source_authorization(
            &scope_a,
            &src_a,
            PerceptionSourceKind::HostVisualObservation,
            0,
            1,
            PerceptionRetentionCeiling::DurableMedia,
            true,
            ev_a.clone(),
            "tx-a-auth".into(),
            100,
        )
        .unwrap();
    let media_bytes: Arc<[u8]> = Arc::from(b"\xff\xd8\xff\xe0subject-a-media".as_slice());
    let ep_a1 = super::tests::sample_episode(&scope_a, &src_a, "ep-a1", Some(media_bytes.as_ref()));
    store
        .persist_perception_episode(
            ep_a1,
            Some(media_bytes),
            ev_a.clone(),
            "tx-a-ep1".into(),
            110,
        )
        .unwrap();

    let counters = Arc::new(Mutex::new(AccessCounters::default()));
    let ev_b = StoreEventScope::new("agent-1", "subj-b", "cli", "sess-b")
        .with_memory_space("space-p")
        .with_subject("subj-b");
    let lt_draft = LongTermMemoryDraft {
        kind: LongTermMemoryKind::Fact,
        topic: "b-fact".into(),
        content: "Subject B plain text fact".into(),
        keywords: vec!["fact".into()],
        privacy: MemoryPrivacyClass::SharedWithSubject,
        source_chat_id: Some("sess-b".into()),
        source_type: None,
        source_scope: None,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::UserAsserted),
        confidence: None,
        freshness: None,
        stale_hint: None,
        supporting_citations: vec![],
        canonical_entities: vec![],
        evidence_count: Some(1),
        observed_at: Some(120),
        source_revision: None,
        governed_evidence_refs: vec![],
    };
    let lt_entry = match plan_long_term_memory_upsert(None, &lt_draft, 120, None) {
        LongTermMemoryEntryPlan::Created(e) | LongTermMemoryEntryPlan::Updated(e) => e,
        other => panic!("unexpected plan: {other:?}"),
    };
    let lt_b_mat = LongTermMemoryVersionMaterial::from_current_projection(
        "space-p",
        "space-p",
        &lt_entry,
        120,
        None,
        Vec::new(),
    )
    .unwrap();
    let lt_b_key = bm_core::memory::long_term_version_material_key(
        "space-p",
        "space-p",
        &lt_b_mat.owner_ref,
        1,
    )
    .unwrap();
    let mut batch_b = WriteBatch::new("tx-b-lt").with_mutation(Mutation::PutJson {
        namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
        key: lt_b_key,
        value: bm_core::compact_runtime::json::to_value(&lt_b_mat).unwrap(),
    });
    storage
        .with_snapshot(|snap| {
            let counting = CountingSnapshot {
                inner: snap,
                counters: Arc::clone(&counters),
            };
            validate_perception_post_image_in_snapshot(&counting, &ev_b, &mut batch_b, max_entries)
        })
        .unwrap();
    let log = counters.lock().unwrap();
    assert!(log.blob_reads.is_empty(), "zero media blob reads allowed");
    assert!(
        log.json_prefix_scans.is_empty(),
        "zero prefix scans allowed on unrelated LTM write"
    );
    assert!(
        log.json_reads
            .iter()
            .all(|(ns, _)| !ns.starts_with("perception_")),
        "unrelated LTM write must read zero perception rows: {:?}",
        log.json_reads
    );
    assert!(!batch_b.preconditions.iter().any(|p| matches!(
        p,
        Precondition::JsonPrefixCount { prefix, .. } if prefix.is_empty()
    )));
    drop(log);

    // Concurrent commit: Subject A validates ep_a2 against snapshot S1, Subject B commits first,
    // Subject A commits second with zero false OCC conflict.
    let ep_a2 = super::tests::sample_episode(&scope_a, &src_a, "ep-a2", None);
    let ep_a2_key = ep_a2.key().unwrap();
    let auth_key = perception_source_fence_key("space-p", "subj-p", None, &src_a).unwrap();
    let auth_val = storage
        .get_json(PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, &auth_key)
        .unwrap()
        .unwrap();
    let auth: PerceptionSourceAuthorizationV1 =
        bm_core::compact_runtime::json::from_value(auth_val).unwrap();
    let hist_a2 =
        super::archive_and_verify::project_perception_historical_authorization(&ep_a2, &auth)
            .unwrap();
    let root_a2 =
        bm_core::memory::PerceptionSourceDependentsRootV1::new(ep_a2.source_ref().unwrap(), vec![])
            .unwrap();
    let mut batch_a = WriteBatch::new("tx-a-ep2")
        .with_mutation(Mutation::PutJson {
            namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
            key: ep_a2_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&ep_a2).unwrap(),
        })
        .with_mutation(Mutation::PutJson {
            namespace: PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
            key: ep_a2_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&hist_a2).unwrap(),
        })
        .with_mutation(Mutation::PutJson {
            namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
            key: ep_a2_key,
            value: bm_core::compact_runtime::json::to_value(&root_a2).unwrap(),
        });
    let (cnt_muts, cnt_pre) = store
        .plan_source_episode_count_delta(&batch_a.mutations)
        .unwrap();
    batch_a.mutations.extend(cnt_muts);
    batch_a.preconditions.extend(cnt_pre);
    storage
        .with_snapshot(|snap| {
            validate_perception_post_image_in_snapshot(snap, &ev_a, &mut batch_a, max_entries)
        })
        .unwrap();
    assert!(!batch_a.preconditions.iter().any(|p| matches!(
        p,
        Precondition::JsonPrefixCount { prefix, .. } if prefix.is_empty()
    )));

    storage.commit(batch_b).unwrap();
    storage.commit(batch_a).unwrap();
}
