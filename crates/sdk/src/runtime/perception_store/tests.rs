//! Unit and parity tests for `perception_store` with independent golden key vectors.

use std::sync::Arc;

use bm_core::memory::{
    AttributionConfidence, MemoryGovernanceSelector, MemoryLongTermGovernancePolicy,
    PerceptionModality, PerceptionRetentionCeiling, PerceptionScope, PerceptionSourceKey,
    PerceptionSourceKind, PerceptionSourceRef, PerceptionTime, SubjectAttribution,
    VisualClassification, VisualEvidenceOrigin, VisualObservation, VisualObservationUncertainty,
    VisualSensitivity, LONG_TERM_CONTROL_SCHEMA_VERSION, LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
};

use crate::runtime::recall_store::manifests::{
    control_plane_scope_manifest_key, ControlPlaneScopeEntry, ControlPlaneScopeManifest,
    CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
};
use crate::storage::backend::DomainMaintenanceHook;
use crate::storage::config::StoreBackendConfig;
use crate::storage::types::{Mutation, Precondition, StoreEventScope, WriteBatch};
use crate::storage::MemoryStorage;
use crate::ProfileId;

use super::archive_and_verify::{
    project_perception_semantic_archive_doc, rebuild_perception_archive_roots,
    validate_perception_store_image, PerceptionDomainVerifier,
};
use super::episode_contract::{
    perception_episode_storage_key, perception_media_storage_key, perception_source_commitment,
    perception_source_fence_key, perception_turn_taint_key,
};
use super::types::{
    PerceptionDeliveryEvidenceV1, PerceptionEpisodeEvidenceV1, PerceptionMediaOwnerRefV1,
    PerceptionTurnTaintInput,
};
use super::{
    sha256_prefixed, PerceptionStore, PERCEPTION_EPISODE_NAMESPACE,
    PERCEPTION_EPISODE_SCHEMA_VERSION, PERCEPTION_MEDIA_NAMESPACE,
    PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
};

pub(super) fn sample_source() -> PerceptionSourceKey {
    PerceptionSourceKey {
        subject_incarnation: 1,
        host_id: "host-1".into(),
        device_id: Some("cam-0".into()),
        source_id: "src-1".into(),
        source_generation: 1,
    }
}

pub(super) fn sample_scope(turn_id: Option<&str>) -> PerceptionScope {
    PerceptionScope {
        memory_space_id: "space-p".into(),
        subject_id: "subj-p".into(),
        relationship_id: None,
        session_id: "sess-1".into(),
        turn_id: turn_id.map(ToOwned::to_owned),
        step_id: None,
    }
}

pub(super) fn sample_event_scope() -> StoreEventScope {
    StoreEventScope::new("agent-1", "subj-p", "cam", "sess-1")
        .with_memory_space("space-p")
        .with_subject("subj-p")
}

fn sample_observation(scope: &PerceptionScope, source: &PerceptionSourceKey) -> VisualObservation {
    VisualObservation {
        scope: scope.clone(),
        source_key: source.clone(),
        revoke_epoch: 0,
        input_id: "in-1".into(),
        observed_at_unix_ms: Some(1_000),
        text: "A red mug sits on the wooden desk.".into(),
        search_terms: vec!["mug".into(), "desk".into()],
        uncertainty: VisualObservationUncertainty::Low,
        evidence_origin: VisualEvidenceOrigin::BeetleInference {
            provider_id: "vision-test".into(),
            request_receipt_digest: format!("sha256:{}", "d".repeat(64)),
            inference_digest: format!("sha256:{}", "e".repeat(64)),
        },
        classification: VisualClassification {
            subject_attribution: SubjectAttribution::VerifiedCurrentUser,
            attribution_confidence: AttributionConfidence::High,
            visible_person_count: Some(1),
            third_party_present: false,
            sensitivity: VisualSensitivity::Ordinary,
            minor_present: false,
            sensitive_document_present: false,
            attribution_evidence_refs: vec!["ev-1".into()],
            conflicting_evidence: false,
        },
    }
}

pub(super) fn sample_episode(
    scope: &PerceptionScope,
    source: &PerceptionSourceKey,
    episode_id: &str,
    media_bytes: Option<&[u8]>,
) -> PerceptionEpisodeEvidenceV1 {
    let ep_key = perception_episode_storage_key("space-p", "subj-p", source, episode_id).unwrap();
    let media = media_bytes.map(|bytes| PerceptionMediaOwnerRefV1 {
        key: perception_media_storage_key(&ep_key),
        sha256: sha256_prefixed(bytes),
        mime: "image/jpeg".into(),
        byte_len: bytes.len(),
    });
    let retention_ceiling = if media.is_some() {
        PerceptionRetentionCeiling::DurableMedia
    } else {
        PerceptionRetentionCeiling::DurableSemantic
    };
    PerceptionEpisodeEvidenceV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: "space-p".into(),
        subject_id: "subj-p".into(),
        relationship_id: None,
        source: source.clone(),
        revoke_epoch: 0,
        authorization_generation: 1,
        episode_id: episode_id.into(),
        input_id: "in-1".into(),
        modality: PerceptionModality::Visual,
        source_kind: PerceptionSourceKind::HostVisualObservation,
        origin_ref: PerceptionSourceRef::Sensor {
            sensor_id: "cam-0".into(),
        },
        time: PerceptionTime {
            observed_at_unix_ms: Some(1_000),
            presented_at_unix_ms: 1_050,
        },
        retention_ceiling,
        audio_free_video_sha256: None,
        observation: Some(sample_observation(scope, source)),
        delivery: Some(PerceptionDeliveryEvidenceV1 {
            input_id: "in-1".into(),
            packet_id: "pkt-1".into(),
            turn_id: "turn-1".into(),
            final_request_sha256: format!("sha256:{}", "a".repeat(64)),
            sent_media_sha256: format!("sha256:{}", "b".repeat(64)),
            receipt_sha256: format!("sha256:{}", "c".repeat(64)),
        }),
        media,
    }
}

#[test]
fn golden_canonical_perception_key_vectors() {
    let src = sample_source();
    let owner_prefix =
        super::episode_contract::perception_episode_owner_prefix("space-p", "subj-p").unwrap();
    assert_eq!(owner_prefix, "pe:0f4d6d390ada82014e8576c3a189e004:");
    let ep_key = perception_episode_storage_key("space-p", "subj-p", &src, "ep-1").unwrap();
    assert!(ep_key.starts_with(&owner_prefix));
    assert_eq!(
        ep_key,
        "pe:0f4d6d390ada82014e8576c3a189e004:0fe90ea47b6bf77cff956705270ff934"
    );
    assert_eq!(
        perception_media_storage_key(&ep_key),
        "media:pe:0f4d6d390ada82014e8576c3a189e004:0fe90ea47b6bf77cff956705270ff934"
    );
    assert_eq!(
        perception_source_fence_key("space-p", "subj-p", None, &src).unwrap(),
        "source-fence:sha256:de540061203743ea0d42986638dbcdb47c2a40cbaca6569b730da402a6ccf995"
    );
    assert_eq!(
        perception_turn_taint_key("space-p", "subj-p", 1, "sess-1", "turn-1").unwrap(),
        "turn:sha256:b65e4e932940aa68b960dd6d4187178e85b2d790059d6f1aabed2b66dbe828d0"
    );
    assert_eq!(
        perception_source_commitment(&src, "in-1", 0).unwrap(),
        "sha256:68798e9d8cfe535184c8e985392a41baaa17599f08d1e986f0a407db6920f483"
    );
}

fn run_lifecycle_parity(storage: MemoryStorage) {
    let store = PerceptionStore::new(storage);
    let source = sample_source();
    let scope = sample_scope(Some("turn-1"));
    let event_scope = sample_event_scope();

    // Register durable media authorization.
    let auth_report = store
        .register_source_authorization(
            &scope,
            &source,
            PerceptionSourceKind::HostVisualObservation,
            0,
            1,
            PerceptionRetentionCeiling::DurableMedia,
            true,
            event_scope.clone(),
            "tx-auth-1".into(),
            100,
        )
        .unwrap();
    assert!(auth_report.is_some());
    // Idempotent replay of same authorization returns None.
    assert!(store
        .register_source_authorization(
            &scope,
            &source,
            PerceptionSourceKind::HostVisualObservation,
            0,
            1,
            PerceptionRetentionCeiling::DurableMedia,
            true,
            event_scope.clone(),
            "tx-auth-1-dup".into(),
            101,
        )
        .unwrap()
        .is_none());

    store
        .assert_source_authorized(
            &scope,
            &source,
            PerceptionSourceKind::HostVisualObservation,
            0,
            1,
            PerceptionRetentionCeiling::DurableMedia,
        )
        .unwrap();

    // Persist episode with media blob.
    let media_bytes: Arc<[u8]> = Arc::from(b"\xff\xd8\xff\xe0test-jpeg".as_slice());
    let episode = sample_episode(&scope, &source, "ep-1", Some(media_bytes.as_ref()));
    let ep_key = episode.key().unwrap();
    let media_key = episode.media.as_ref().unwrap().key.clone();
    let (_, source_ref) = store
        .persist_perception_episode(
            episode.clone(),
            Some(Arc::clone(&media_bytes)),
            event_scope.clone(),
            "tx-ep-1".into(),
            110,
        )
        .unwrap();

    // Listing sees episode and maps public subject id.
    let listed = store
        .list_visual_memory_entries("space-p", "subj-p", "public-subj", 1, None)
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].source.subject_id, "public-subj");
    assert!(listed[0].media_available);

    // Semantic archive projection strips media ref cleanly.
    let raw_ep = store
        .storage()
        .get_json(PERCEPTION_EPISODE_NAMESPACE, &ep_key)
        .unwrap()
        .unwrap();
    let projected =
        project_perception_semantic_archive_doc(PERCEPTION_EPISODE_NAMESPACE, &ep_key, &raw_ep)
            .unwrap()
            .unwrap();
    assert!(projected.get("media").is_none() || projected["media"].is_null());

    // Archive root rebuild succeeds on valid snapshot.
    let mut snap = store.storage().export_snapshot().unwrap();
    rebuild_perception_archive_roots(&mut snap).unwrap();

    // Verifier hook reports zero findings on healthy store.
    let clean_findings = store
        .storage()
        .with_snapshot(|s| PerceptionDomainVerifier.verify_domain(s))
        .unwrap();
    assert!(
        clean_findings.is_empty(),
        "expected clean findings: {clean_findings:?}"
    );

    // Turn taint mark, query, and monotone downgrade.
    let taint = store
        .mark_turn_taint(
            &scope,
            PerceptionTurnTaintInput {
                source: &source,
                input_id: "in-1",
                revoke_epoch: 0,
                retention_ceiling: PerceptionRetentionCeiling::DurableSemantic,
            },
            event_scope.clone(),
            120,
        )
        .unwrap();
    assert_eq!(taint.source_commitments.len(), 1);
    assert!(store
        .has_taint_in_session("space-p", "subj-p", 1, "sess-1")
        .unwrap());
    assert!(!store
        .has_other_taint_in_session("space-p", "subj-p", 1, "sess-1", "turn-1")
        .unwrap());
    assert!(store
        .downgrade_turn_taint_to_current_turn(&scope, 1, event_scope.clone(), 125)
        .unwrap());
    assert!(!store
        .downgrade_turn_taint_to_current_turn(&scope, 1, event_scope.clone(), 126)
        .unwrap());
    assert_eq!(
        store
            .read_turn_taint("space-p", "subj-p", 1, "sess-1", "turn-1")
            .unwrap()
            .unwrap()
            .retention_ceiling,
        PerceptionRetentionCeiling::CurrentTurn
    );

    // Withdraw episode + advance fence + decrement count in one atomic batch.
    let del_plan = store
        .plan_perception_episode_deletion(&source_ref, 130)
        .unwrap()
        .expect("deletion plan must exist");
    let (fence_m, fence_p) = store
        .plan_source_fence_for_withdrawal(std::slice::from_ref(&source_ref), 130)
        .unwrap();
    let mut del_mutations = del_plan.mutations;
    del_mutations.extend(fence_m);
    let (count_m, count_p) = store
        .storage()
        .with_snapshot(|s| {
            super::authorization::plan_source_episode_count_delta_in_snapshot(s, &del_mutations)
        })
        .unwrap();
    del_mutations.extend(count_m);
    let mut del_preconditions = del_plan.preconditions;
    del_preconditions.extend(fence_p);
    del_preconditions.extend(count_p);
    let mut del_batch = WriteBatch::new("tx-del-ep-1");
    del_batch.preconditions = del_preconditions;
    del_batch.mutations = del_mutations;
    store.storage().commit(del_batch).unwrap();

    assert!(store
        .storage()
        .get_blob(PERCEPTION_MEDIA_NAMESPACE, &media_key)
        .unwrap()
        .is_none());
    assert!(store.assert_episode_replay_allowed(&source_ref).is_err());
    assert!(store.assert_source_live(&scope, &source, 0).is_err());
    assert!(store
        .list_visual_memory_entries("space-p", "subj-p", "public-subj", 1, None)
        .unwrap()
        .is_empty());

    // Tampered orphan root must be flagged by PerceptionDomainVerifier without aborting.
    let mut bad_batch = WriteBatch::new("tx-corrupt-root");
    bad_batch.preconditions.push(Precondition::JsonAbsent {
        namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
        key: ep_key.clone(),
    });
    bad_batch.mutations.push(Mutation::PutJson {
        namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
        key: ep_key,
        value: serde_json::json!({ "corrupt": true }),
    });
    store.storage().commit(bad_batch).unwrap();
    let findings = store
        .storage()
        .with_snapshot(|s| PerceptionDomainVerifier.verify_domain(s))
        .unwrap();
    assert!(!findings.is_empty(), "expected corrupt root finding");
}

#[test]
fn perception_lifecycle_parity_in_memory() {
    let config = StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk).unwrap();
    let storage = MemoryStorage::open(config).unwrap();
    run_lifecycle_parity(storage);
}

#[cfg(feature = "sqlite-store")]
#[test]
fn perception_lifecycle_parity_sqlite_wal() {
    let dir = std::env::temp_dir().join(format!(
        "bm-perception-store-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("perception.sqlite");
    let config = StoreBackendConfig::sqlite(&db_path, ProfileId::DesktopMacosEmbeddedSdk).unwrap();
    let storage = MemoryStorage::open(config).unwrap();
    run_lifecycle_parity(storage);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn persist_rejects_fenced_banned_and_policy_blocked_sources() {
    let config = StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk).unwrap();
    let storage = MemoryStorage::open(config).unwrap();
    let store = PerceptionStore::new(storage.clone());
    let source = sample_source();
    let scope = sample_scope(Some("turn-1"));
    let event_scope = sample_event_scope();

    store
        .register_source_authorization(
            &scope,
            &source,
            PerceptionSourceKind::HostVisualObservation,
            0,
            1,
            PerceptionRetentionCeiling::DurableSemantic,
            true,
            event_scope.clone(),
            "tx-auth".into(),
            100,
        )
        .unwrap();

    // (a) Fenced source must reject persist_perception_episode.
    let ep = sample_episode(&scope, &source, "ep-fenced", None);
    let fenced_storage = MemoryStorage::open(
        StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk).unwrap(),
    )
    .unwrap();
    let fenced_store = PerceptionStore::new(fenced_storage);
    fenced_store
        .register_source_authorization(
            &scope,
            &source,
            PerceptionSourceKind::HostVisualObservation,
            0,
            1,
            PerceptionRetentionCeiling::DurableSemantic,
            true,
            event_scope.clone(),
            "tx-f-auth".into(),
            100,
        )
        .unwrap();
    fenced_store
        .advance_source_fence(
            &scope,
            &source,
            0,
            event_scope.clone(),
            "tx-fence".into(),
            105,
        )
        .unwrap();
    let fenced_err = fenced_store
        .persist_perception_episode(ep, None, event_scope.clone(), "tx-f-ep".into(), 110)
        .unwrap_err();
    assert!(
        fenced_err.to_string().contains("durably withdrawn"),
        "unexpected fenced error: {fenced_err}"
    );

    // (b) Retention-banned source must reject persist_perception_episode.
    let banned_ep = sample_episode(&scope, &source, "ep-banned", None);
    let banned_ref = banned_ep.source_ref().unwrap();
    let (ban_m, ban_p) = store
        .plan_source_retention_ban_for_withdrawal(
            &[banned_ref],
            PerceptionRetentionCeiling::CurrentTurn,
            105,
        )
        .unwrap();
    let mut ban_batch = WriteBatch::new("tx-ban");
    ban_batch.preconditions = ban_p;
    ban_batch.mutations = ban_m;
    storage.commit(ban_batch).unwrap();
    let ban_err = store
        .persist_perception_episode(banned_ep, None, event_scope.clone(), "tx-b-ep".into(), 110)
        .unwrap_err();
    assert!(
        ban_err.to_string().contains("retention ban"),
        "unexpected ban error: {ban_err}"
    );

    // (c) Policy manifest checks: register blocked, stale policy rejected, and matching broad block rejected.
    let pol_storage = MemoryStorage::open(
        StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk).unwrap(),
    )
    .unwrap();
    let pol_store = PerceptionStore::new(pol_storage.clone());
    let policy = MemoryLongTermGovernancePolicy {
        schema_version: LONG_TERM_CONTROL_SCHEMA_VERSION,
        policy_revision: 1,
        memory_space_id: "space-p".into(),
        policy_id: "pol-pause-all".into(),
        kind: "pause".into(),
        selector: MemoryGovernanceSelector {
            memory_space_id: Some("space-p".into()),
            subject_id: Some("subj-p".into()),
            kind: None,
            topic_pattern: None,
            source_chat_id: None,
            source_scope: None,
        },
        duration: None,
        expires_at: None,
        reason: "privacy pause".into(),
        created_at: 1,
        updated_at: 1,
    };
    let pol_key = "pol-pause-all".to_string();
    let pol_val = bm_core::compact_runtime::json::to_value(&policy).unwrap();
    let manifest_key = control_plane_scope_manifest_key("space-p", "space-p").unwrap();
    let manifest = ControlPlaneScopeManifest::build(
        1,
        "space-p",
        "space-p",
        vec![ControlPlaneScopeEntry::from_json(
            LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
            &pol_key,
            &pol_val,
        )
        .unwrap()],
        64,
    )
    .unwrap();
    let manifest_digest = manifest.entries_digest.clone();
    // (c1) Register auth before policy -> adding policy causes stale-policy rejection.
    pol_store
        .register_source_authorization(
            &scope,
            &source,
            PerceptionSourceKind::HostVisualObservation,
            0,
            1,
            PerceptionRetentionCeiling::DurableSemantic,
            true,
            event_scope.clone(),
            "tx-p-auth".into(),
            100,
        )
        .unwrap();
    let mut pol_batch = WriteBatch::new("tx-pol");
    pol_batch.mutations.push(Mutation::PutJson {
        namespace: LONG_TERM_GOVERNANCE_POLICY_NAMESPACE.into(),
        key: pol_key,
        value: pol_val,
    });
    pol_batch.mutations.push(Mutation::PutJson {
        namespace: CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.into(),
        key: manifest_key,
        value: bm_core::compact_runtime::json::to_value(&manifest).unwrap(),
    });
    pol_storage.commit(pol_batch).unwrap();
    let pol_ep = sample_episode(&scope, &source, "ep-pol", None);
    let stale_err = pol_store
        .persist_perception_episode(
            pol_ep.clone(),
            None,
            event_scope.clone(),
            "tx-p-ep-stale".into(),
            110,
        )
        .unwrap_err();
    assert!(
        stale_err
            .to_string()
            .contains("episode source authorization policy is stale"),
        "unexpected stale-policy error: {stale_err}"
    );
    // (c2) register_source_authorization under active broad policy must be rejected.
    let reg_err = pol_store
        .register_source_authorization(
            &scope,
            &source,
            PerceptionSourceKind::HostVisualObservation,
            0,
            2,
            PerceptionRetentionCeiling::DurableSemantic,
            true,
            event_scope.clone(),
            "tx-p-auth-2".into(),
            110,
        )
        .unwrap_err();
    assert!(
        reg_err
            .to_string()
            .contains("broad memory prohibition denies durable visual retention"),
        "unexpected register policy error: {reg_err}"
    );
    // (c3) Matching manifest revision+digest still reaches broad_visual_retention_blocked_in_snapshot.
    let auth_key = perception_source_fence_key("space-p", "subj-p", None, &source).unwrap();
    let matched_auth = super::types::PerceptionSourceAuthorizationV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: "space-p".into(),
        subject_id: "subj-p".into(),
        relationship_id: None,
        source: source.clone(),
        source_kind: PerceptionSourceKind::HostVisualObservation,
        revoke_epoch: 0,
        authorization_generation: 1,
        retention_ceiling: PerceptionRetentionCeiling::DurableSemantic,
        user_consent_attested: true,
        policy_manifest_revision: 1,
        policy_manifest_digest: Some(manifest_digest),
        updated_at_unix_secs: 100,
    };
    let mut seed_auth = WriteBatch::new("tx-p-auth-matched");
    seed_auth.mutations.push(Mutation::PutJson {
        namespace: super::PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
        key: auth_key,
        value: bm_core::compact_runtime::json::to_value(&matched_auth).unwrap(),
    });
    pol_storage.commit(seed_auth).unwrap();
    let broad_err = pol_store
        .persist_perception_episode(pol_ep, None, event_scope, "tx-p-ep-broad".into(), 110)
        .unwrap_err();
    assert!(
        broad_err
            .to_string()
            .contains("broad memory prohibition denies source retention"),
        "unexpected broad-block error: {broad_err}"
    );
}

#[test]
fn validate_perception_store_image_checks_media_digest_and_orphans() {
    let storage = MemoryStorage::open(
        StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk).unwrap(),
    )
    .unwrap();
    let store = PerceptionStore::new(storage.clone());
    let source = sample_source();
    let scope = sample_scope(Some("turn-1"));
    let event_scope = sample_event_scope();
    store
        .register_source_authorization(
            &scope,
            &source,
            PerceptionSourceKind::HostVisualObservation,
            0,
            1,
            PerceptionRetentionCeiling::DurableMedia,
            true,
            event_scope.clone(),
            "tx-img-auth".into(),
            100,
        )
        .unwrap();
    let bytes: Arc<[u8]> = Arc::from(b"\xff\xd8\xff\xe0valid".as_slice());
    let ep = sample_episode(&scope, &source, "ep-img", Some(bytes.as_ref()));
    let media_key = ep.media.as_ref().unwrap().key.clone();
    store
        .persist_perception_episode(ep, Some(bytes), event_scope, "tx-img-ep".into(), 110)
        .unwrap();

    let valid = storage.export_snapshot().unwrap();
    validate_perception_store_image(&valid).expect("valid snapshot must pass");

    let mut tampered = valid.clone();
    tampered
        .blobs
        .get_mut(PERCEPTION_MEDIA_NAMESPACE)
        .unwrap()
        .get_mut(&media_key)
        .unwrap()[0] ^= 0xFF;
    assert!(validate_perception_store_image(&tampered).is_err());

    let mut orphan = valid;
    orphan
        .blobs
        .get_mut(PERCEPTION_MEDIA_NAMESPACE)
        .unwrap()
        .insert(
            "media:pe:00000000000000000000000000000000:ffffffffffffffffffffffffffffffff".into(),
            vec![1, 2, 3],
        );
    assert!(validate_perception_store_image(&orphan).is_err());
}
