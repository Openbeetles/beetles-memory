//! Stage S-3a-3b targeted tests closing S-3a-3a Round 4 non-blocking follow-ups:
//! - Pure-Soul plans touching `HEAD`/`MANIFEST`/`MATERIAL` when a stored or incoming
//!   `SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE` row carries `Perception` lineage run
//!   perception validation and pin CAS fences.
//! - `DeleteJson` / `DeleteJsonIfPresent` symmetry on `CONVERSATION_TRANSCRIPT_TURN_NAMESPACE`,
//!   `LONG_TERM_VERSION_MATERIAL_NAMESPACE`, and `SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE`.

use bm_core::memory::{
    plan_subject_soul_provision_v1, MemoryMutationOperationIdentity, MemoryMutationOperationKind,
    PerceptionEpisodeSourceRef, PerceptionSourceKey, SubjectSoulExpectedStateV1,
    SubjectSoulFoundingCharterSeedV1, SubjectSoulManifestAddressV1, SubjectSoulOwnerV1,
    SubjectSoulProvisionIntentV1, SubjectSoulProvisionPlanV1, SubjectSoulReadOutcomeV1,
    SubjectSoulReadRequestV1, SubjectSoulReadSelectorV1, SubjectSoulReadViewV1,
    SubjectSoulRevisionAddressBindingsV1, SubjectSoulSourceRefV1,
};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::runtime::perception_store::{
    PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE,
    PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
};
use crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE;
use crate::runtime::soul_store::keys::{
    soul_layer_key, subject_soul_revision_material_key, subject_soul_scope_key,
    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::soul_store::write::{SubjectSoulStoreMutationPlan, SubjectSoulStorePostImage};
use crate::storage::config::StoreBackendConfig;
use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, Precondition, WriteBatch, WritePrivilege,
};

use super::extended_validators::validate_extended_governed_post_image_in_snapshot;
use super::{current_unix_secs, ScopedStoragePlatform};

fn open_mem() -> ScopedStoragePlatform {
    let profile = crate::runtime::test_host_profile();
    ScopedStoragePlatform::open_in_memory(StoreBackendConfig::in_memory(profile).unwrap()).unwrap()
}

fn sha(label: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(label.as_bytes()))
}

fn dummy_perception_ref(space: &str, subject: &str, ep: &str) -> PerceptionEpisodeSourceRef {
    PerceptionEpisodeSourceRef {
        memory_space_id: space.into(),
        subject_id: subject.into(),
        relationship_id: None,
        source: PerceptionSourceKey {
            subject_incarnation: 1,
            host_id: "host-1".into(),
            device_id: Some("cam-0".into()),
            source_id: "src-s3a3b".into(),
            source_generation: 1,
        },
        revoke_epoch: 0,
        episode_id: ep.into(),
        content_digest: sha(ep),
    }
}

fn make_soul_plan(
    p: &ScopedStoragePlatform,
    soul_id: &str,
    op_id: &str,
    now: u64,
) -> (
    String,
    String,
    bm_core::memory::SubjectSoulRevisionMaterialV1,
    SubjectSoulStoreMutationPlan,
) {
    let budget = p.storage().runtime_budget(now);
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();
    let owner = SubjectSoulOwnerV1 {
        memory_space_id: space.clone(),
        subject_id: subject.clone(),
        soul_id: soul_id.into(),
    };
    let pristine = p
        .soul_store()
        .read_verified_subject_soul(
            &space,
            soul_id,
            &SubjectSoulReadRequestV1 {
                target_subject_id: subject.clone(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::RuntimePrivate,
            },
            &budget,
        )
        .unwrap();
    let SubjectSoulReadOutcomeV1::ImplicitUnseeded {
        closure_certificate_digest,
        ..
    } = pristine.outcome
    else {
        panic!("expected ImplicitUnseeded");
    };
    let scope_key = subject_soul_scope_key(&space, &subject, soul_id).unwrap();
    let mat_key = subject_soul_revision_material_key(&space, &subject, soul_id, 1, 1).unwrap();
    let expected_state = SubjectSoulExpectedStateV1::PristineAbsent {
        closure_certificate_digest,
    };
    let SubjectSoulProvisionPlanV1::Commit {
        head,
        manifest,
        material,
        core,
        core_document,
        revision_ledger,
        revision_ledger_document,
        intent_digest,
        ..
    } = plan_subject_soul_provision_v1(
        &owner,
        &SubjectSoulProvisionIntentV1::Founding {
            operation_id: op_id.into(),
            human_actor_subject_id: subject.clone(),
            charter: Box::new(
                SubjectSoulFoundingCharterSeedV1 {
                    identity_anchor: Some("careful".into()),
                    non_negotiables: vec!["truth".into()],
                    boundary_doctrine: None,
                    ..Default::default()
                }
                .canonicalize()
                .unwrap(),
            ),
            source_asserted_at: Some(now),
        },
        &expected_state,
        Some(&SubjectSoulRevisionAddressBindingsV1 {
            material: SubjectSoulManifestAddressV1 {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                physical_key: mat_key.clone(),
            },
            core: SubjectSoulManifestAddressV1 {
                namespace: "self_authored_core".into(),
                physical_key: soul_layer_key(&owner, "self_authored_core", "core").unwrap(),
            },
            revision_ledger: SubjectSoulManifestAddressV1 {
                namespace: "core_revision_ledger".into(),
                physical_key: soul_layer_key(&owner, "core_revision_ledger", "ledger").unwrap(),
            },
        }),
        now,
    )
    .unwrap()
    else {
        panic!("expected Commit");
    };
    let identity = MemoryMutationOperationIdentity::new(
        op_id,
        &space,
        &subject,
        &subject,
        MemoryMutationOperationKind::SoulProvision,
    )
    .unwrap();
    let safe_ev = MemoryStoreEvent::new(
        format!("ev-{op_id}"),
        MemoryStoreEventKind::MemoryWrite,
        p.event_scope().clone(),
        now,
    )
    .with_plane(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE)
    .with_record_key(&scope_key);
    let mat_out = *material.clone();
    let plan = SubjectSoulStoreMutationPlan::new(
        identity,
        format!("tx-{op_id}"),
        &intent_digest,
        expected_state,
        SubjectSoulStorePostImage {
            head: *head.clone(),
            manifest: *manifest.clone(),
            current_material: Some(*material.clone()),
            current_core: Some(*core.clone()),
            current_core_document: Some(*core_document.clone()),
            current_ledger: Some(*revision_ledger.clone()),
            current_ledger_document: Some(*revision_ledger_document.clone()),
        },
        WritePrivilege::SoulGovernance,
        vec![
            Precondition::JsonAbsent {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                key: scope_key.clone(),
            },
            Precondition::JsonAbsent {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(),
                key: scope_key.clone(),
            },
        ],
        vec![
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                key: scope_key.clone(),
                value: serde_json::to_value(&head).unwrap(),
            },
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(),
                key: scope_key.clone(),
                value: serde_json::to_value(&manifest).unwrap(),
            },
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                key: mat_key.clone(),
                value: serde_json::to_value(&material).unwrap(),
            },
            Mutation::PutJson {
                namespace: "self_authored_core".into(),
                key: soul_layer_key(&owner, "self_authored_core", "core").unwrap(),
                value: serde_json::to_value(&core_document).unwrap(),
            },
            Mutation::PutJson {
                namespace: "core_revision_ledger".into(),
                key: soul_layer_key(&owner, "core_revision_ledger", "ledger").unwrap(),
                value: serde_json::to_value(&revision_ledger_document).unwrap(),
            },
            Mutation::AppendEvent(safe_ev),
        ],
        vec![],
        vec![],
        now,
    )
    .unwrap();
    (scope_key, mat_key, mat_out, plan)
}

#[test]
fn pure_soul_perception_lineage_is_validated_and_fenced() {
    let p = open_mem();
    let now = current_unix_secs().max(2_000);
    let budget = p.storage().runtime_budget(now);
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();
    let (scope_key, mat_key, mut mat, plan) = make_soul_plan(&p, "soul-s3a3b-1", "op-s3a3b-1", now);

    // 1. Valid pure-Soul plan (zero perception lineage) routes cleanly via governed path.
    p.commit_subject_soul_mutation_governed(plan, &budget)
        .unwrap();

    // 2. Stored Soul revision carrying Perception lineage + HEAD mutation MUST pin perception fences.
    mat.source_lineage = vec![SubjectSoulSourceRefV1::Perception(dummy_perception_ref(
        &space,
        &subject,
        "ep-stored-1",
    ))];
    p.storage()
        .commit(
            WriteBatch::new("seed-soul-pmat")
                .with_privilege(WritePrivilege::SoulGovernance)
                .with_mutation(Mutation::PutJson {
                    namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                    key: mat_key,
                    value: serde_json::to_value(&mat).unwrap(),
                }),
        )
        .unwrap();
    let mut batch = WriteBatch::new("touch-head")
        .with_privilege(WritePrivilege::SoulGovernance)
        .with_mutation(Mutation::PutJson {
            namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
            key: scope_key.clone(),
            value: p
                .storage()
                .get_json(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, &scope_key)
                .unwrap()
                .unwrap(),
        });
    let err = p
        .storage()
        .with_snapshot(|snap| {
            validate_extended_governed_post_image_in_snapshot(
                snap,
                p.event_scope(),
                &mut batch,
                &budget,
                None,
            )
        })
        .unwrap_err();
    assert!(
        err.to_string().contains("dangling visual source"),
        "expected dangling visual source rejection, got: {err}"
    );
    assert!(batch.preconditions.iter().any(|pre| match pre {
        Precondition::JsonAbsent { namespace, .. } | Precondition::JsonExact { namespace, .. } =>
            matches!(
                namespace.as_str(),
                PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE
                    | PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE
                    | PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE
            ),
        _ => false,
    }));

    // 3. M2: pure-Soul perception-surface plan with stale expected_generation fails closed.
    let p_gen = open_mem();
    let (_, _, _, mut stale_plan) = make_soul_plan(&p_gen, "soul-s3a3b-gen", "op-s3a3b-gen", now);
    let current_gen = p_gen.storage().with_snapshot(|s| s.generation()).unwrap();
    stale_plan.batch.expected_generation = Some(current_gen.saturating_add(99));
    let stale_err = p_gen
        .commit_subject_soul_mutation_governed(stale_plan, &budget)
        .unwrap_err();
    assert!(
        format!("{stale_err:?}").contains("stale_generation"),
        "expected stale_generation conflict, got: {stale_err:?}"
    );
}

#[test]
fn delete_json_symmetry_pins_before_image_and_soul_perception_fences() {
    let p = open_mem();
    let now = current_unix_secs().max(2_000);
    let budget = p.storage().runtime_budget(now);
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();
    let (scope_key, mat_key, mut mat, _) =
        make_soul_plan(&p, "soul-s3a3b-del", "op-s3a3b-del", now);
    mat.source_lineage = vec![SubjectSoulSourceRefV1::Perception(dummy_perception_ref(
        &space, &subject, "ep-del-1",
    ))];
    let turn_key = "turn-del-1";
    let lt_key = "lt-del-1";
    let turn_val = json!({"turn_id": "t1"});
    let lt_val = json!({"owner": "lt1"});
    p.storage()
        .commit(
            WriteBatch::new("seed-del")
                .with_privilege(WritePrivilege::SoulGovernance)
                .with_mutation(Mutation::PutJson {
                    namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                    key: mat_key.clone(),
                    value: serde_json::to_value(&mat).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
                    key: turn_key.into(),
                    value: turn_val.clone(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
                    key: lt_key.into(),
                    value: lt_val.clone(),
                }),
        )
        .unwrap();

    let mut batch = WriteBatch::new("del-sym")
        .with_privilege(WritePrivilege::SoulGovernance)
        .with_mutation(Mutation::DeleteJson {
            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
            key: turn_key.into(),
        })
        .with_mutation(Mutation::DeleteJsonIfPresent {
            namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
            key: lt_key.into(),
        })
        .with_mutation(Mutation::DeleteJson {
            namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
            key: mat_key.clone(),
        });
    p.storage()
        .with_snapshot(|snap| {
            validate_extended_governed_post_image_in_snapshot(
                snap,
                p.event_scope(),
                &mut batch,
                &budget,
                None,
            )
        })
        .unwrap();

    let has_exact = |ns: &str, k: &str, exp: &serde_json::Value| {
        batch.preconditions.iter().any(|pre| {
            matches!(pre, Precondition::JsonExact { namespace, key, expected }
                if namespace == ns && key == k && expected == exp)
        })
    };
    let has_any = |ns: &str, k: &str| {
        batch.preconditions.iter().any(|pre| match pre {
            Precondition::JsonAbsent { namespace, key }
            | Precondition::JsonExact { namespace, key, .. } => namespace == ns && key == k,
            _ => false,
        })
    };
    assert!(has_exact(
        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        turn_key,
        &turn_val
    ));
    assert!(has_exact(
        LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        lt_key,
        &lt_val
    ));
    assert!(has_any(SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, &mat_key));
    assert!(has_any(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, &scope_key));
    assert!(has_any(SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE, &scope_key));
    assert!(batch.preconditions.iter().any(|pre| match pre {
        Precondition::JsonAbsent { namespace, .. } | Precondition::JsonExact { namespace, .. } =>
            matches!(
                namespace.as_str(),
                PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE
                    | PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE
                    | PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE
            ),
        _ => false,
    }));
}
