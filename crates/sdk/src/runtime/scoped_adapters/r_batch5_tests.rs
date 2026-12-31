//! End-to-end `NV-14` (`H-02`) regression test: a composite post-turn governance commit
//! carrying `MemoryMutationOperationKind::SoulRevision` that simultaneously refreshes a
//! `LongTermMemory` record with an active procedural dependent subject must commit atomically
//! and enqueue a valid `ProceduralFeedbackJobV2` `SourceChange` reconciliation job.

use std::collections::BTreeMap;

use bm_core::memory::{
    build_long_term_memory_facet_index_doc, long_term_version_head_key,
    long_term_version_material_key, long_term_version_scope_manifest_key,
    plan_long_term_memory_upsert, GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef,
    GovernedOwnerRevisionRef, LongTermMemoryDraft, LongTermMemoryEntryPlan,
    LongTermMemoryHeadManifest, LongTermMemoryKind, LongTermMemoryProvenance,
    LongTermMemoryRetainedRevisionDigest, LongTermMemoryVersionHeadBinding,
    LongTermMemoryVersionMaterial, LongTermMemoryVersionScopeManifest, MemoryEvidenceAuthority,
    MemoryMutationEffect, MemoryMutationOperationIdentity, MemoryMutationOperationKind,
    MemoryPrivacyClass, MemorySubjectVisibilityPolicy, ProceduralFeedbackJobV2,
    ProceduralLearningWorkV1, ProceduralMethodSourceDependentV1, ProceduralProducerScopeV1,
    ProceduralReconciliationTriggerV1, ProceduralSourceDependentsRootV1,
    ProceduralSourcePostImageV1, ProceduralSubjectScopeV1, ProceduralSubjectValidityRootV1,
    LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION, MAX_PROCEDURAL_SUBJECT_SCOPES,
};
use bm_core::skills::{
    agent_tool_experience_material_key, AgentToolExperienceHeadStateV3,
    AgentToolExperienceOwnerHeadV3, AgentToolExperienceOwningScopeV1,
    AgentToolExperienceRetainedRevisionDigestV3,
};

use crate::runtime::procedural_store::{
    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
    PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE, PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
};
use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::scoped_adapters::facet_planner::plan_governed_owner_facet_index_changes_in_snapshot;
use crate::runtime::scoped_adapters::governed_commit::{
    GovernedCommitOutcome, GovernedMutationPlan, GovernedOperationSpec,
};
use crate::runtime::scoped_adapters::ScopedStoragePlatform;
use crate::storage::config::StoreBackendConfig;
use crate::storage::types::{Mutation, WriteBatch};

fn make_draft(topic: &str, content: &str, ts: u64) -> LongTermMemoryDraft {
    LongTermMemoryDraft {
        kind: LongTermMemoryKind::Fact,
        topic: topic.into(),
        content: content.into(),
        keywords: vec![topic.into()],
        privacy: MemoryPrivacyClass::SharedWithSubject,
        source_chat_id: Some("chat-h02".into()),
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
        observed_at: Some(ts),
        source_revision: None,
        governed_evidence_refs: vec![],
    }
}

#[test]
fn nv14_composite_soul_revision_refreshing_dependent_long_term_enqueues_reconciliation_job() {
    let profile = crate::runtime::test_host_profile();
    let p = ScopedStoragePlatform::open_in_memory(StoreBackendConfig::in_memory(profile).unwrap())
        .unwrap();
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();
    let now = crate::runtime::scoped_adapters::current_unix_secs().max(1_700_000_000);

    // 1. Seed a LongTermMemory record (rev 1) bound to an active procedural method dependent.
    let entry_v1 = match plan_long_term_memory_upsert(
        None,
        &make_draft("h02-coffee", "Prefers pour-over coffee.", now),
        now,
        None,
    ) {
        LongTermMemoryEntryPlan::Created(e) => e,
        other => panic!("expected Created entry, got {other:?}"),
    };
    let mat_v1 = LongTermMemoryVersionMaterial::from_current_projection(
        &space,
        &space,
        &entry_v1,
        now,
        None,
        Vec::new(),
    )
    .unwrap();
    let owner_ref = mat_v1.owner_ref.clone();
    let head_v1 = LongTermMemoryHeadManifest {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: space.clone(),
        factual_owner_id: space.clone(),
        owner_ref: owner_ref.clone(),
        current_revision: 1,
        retained_revision_digests: vec![LongTermMemoryRetainedRevisionDigest {
            owner_revision: 1,
            content_digest: mat_v1.content_digest.clone(),
        }],
        terminal_transition_ref: None,
        manifest_revision: 1,
    };
    let scope_v1 = LongTermMemoryVersionScopeManifest::build_from_bindings(
        &space,
        &space,
        1,
        vec![LongTermMemoryVersionHeadBinding::from_head(&head_v1).unwrap()],
        Vec::new(),
    )
    .unwrap();
    let facet_v1 =
        build_long_term_memory_facet_index_doc(&entry_v1, space.clone(), vec![space.clone()], 1)
            .unwrap();
    let mut fc1 = BTreeMap::new();
    fc1.insert(owner_ref.clone(), Some(Box::new(facet_v1)));
    let fplan1 = p
        .storage()
        .with_snapshot(|snap| {
            plan_governed_owner_facet_index_changes_in_snapshot(snap, &space, fc1, &space)
        })
        .unwrap();

    let rev1 = GovernedOwnerRevisionRef::try_new(owner_ref.clone(), 1).unwrap();
    let method_owner_ref = GovernedMemoryOwnerRef::new(
        GovernedMemoryOwnerPlane::AgentToolExperience,
        format!("agent_tool_experience:sha256:{}", "a".repeat(64)),
    );
    let method_scope = AgentToolExperienceOwningScopeV1::Subject {
        mounted_subject_id: subject.clone(),
    };
    let method_digest = format!("sha256:{}", "b".repeat(64));
    let mut method_head = AgentToolExperienceOwnerHeadV3::build(
        &space,
        method_scope.clone(),
        method_owner_ref.clone(),
        1,
        vec![AgentToolExperienceRetainedRevisionDigestV3 {
            owner_ref: method_owner_ref.clone(),
            owner_revision: 1,
            material_key: agent_tool_experience_material_key(
                &space,
                &method_scope,
                &method_owner_ref,
                1,
            )
            .unwrap(),
            content_digest: method_digest.clone(),
        }],
    )
    .unwrap();
    method_head.state = AgentToolExperienceHeadStateV3::Tombstoned;
    method_head.content_digest = method_head.canonical_content_digest().unwrap();
    assert!(method_head.validate_contract().accepted);

    let validity_scope = ProceduralSubjectScopeV1 {
        memory_space_id: space.clone(),
        mounted_subject_id: subject.clone(),
    };
    let validity_root = ProceduralSubjectValidityRootV1::initialize(
        validity_scope.clone(),
        ProceduralProducerScopeV1 {
            memory_space_id: space.clone(),
            mounted_subject_id: subject.clone(),
            channel_id: "channel:h02".into(),
            chat_id: "chat-h02".into(),
        },
        MAX_PROCEDURAL_SUBJECT_SCOPES,
    )
    .unwrap();

    let proc_root = ProceduralSourceDependentsRootV1::create(
        space.clone(),
        owner_ref.clone(),
        ProceduralSourcePostImageV1::Present {
            revision: rev1.clone(),
            content_digest: format!("sha256:{}", mat_v1.content_digest),
        },
        "tx-seed-h02".into(),
        None,
    )
    .unwrap()
    .bind_method(ProceduralMethodSourceDependentV1 {
        scope: validity_scope.clone(),
        owner_revision: GovernedOwnerRevisionRef::try_new(method_owner_ref, 1).unwrap(),
        content_digest: method_digest,
        source_job_id: "job-seed-h02".into(),
        source_revision: rev1.clone(),
    })
    .unwrap();

    let mut seed_batch = WriteBatch::new("tx-seed-h02")
        .with_mutation(Mutation::PutJson {
            namespace: LONG_TERM_HEAD_MANIFEST_NAMESPACE.into(),
            key: long_term_version_head_key(&space, &space, &owner_ref).unwrap(),
            value: bm_core::compact_runtime::json::to_value(&head_v1).unwrap(),
        })
        .with_mutation(Mutation::PutJson {
            namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
            key: long_term_version_material_key(&space, &space, &owner_ref, 1).unwrap(),
            value: bm_core::compact_runtime::json::to_value(&mat_v1).unwrap(),
        })
        .with_mutation(Mutation::PutJson {
            namespace: LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.into(),
            key: long_term_version_scope_manifest_key(&space, &space).unwrap(),
            value: bm_core::compact_runtime::json::to_value(&scope_v1).unwrap(),
        })
        .with_mutation(Mutation::PutJson {
            namespace: AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.into(),
            key: method_head.physical_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&method_head).unwrap(),
        })
        .with_mutation(Mutation::PutJson {
            namespace: PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.into(),
            key: validity_scope.root_key().unwrap(),
            value: bm_core::compact_runtime::json::to_value(&validity_root).unwrap(),
        })
        .with_mutation(Mutation::PutJson {
            namespace: PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE.into(),
            key: ProceduralSourceDependentsRootV1::key(&space, &owner_ref).unwrap(),
            value: bm_core::compact_runtime::json::to_value(&proc_root).unwrap(),
        });
    seed_batch.mutations.extend(fplan1.mutations);
    p.storage().commit(seed_batch).unwrap();

    // 2. Refresh the LongTermMemory owner to rev 2 inside a governed commit whose operation kind
    //    is `MemoryMutationOperationKind::SoulRevision` (composite post-turn governance completion).
    let entry_v2 = match plan_long_term_memory_upsert(
        Some(&entry_v1),
        &make_draft(
            "h02-coffee",
            "Prefers light-roast pour-over coffee.",
            now + 10,
        ),
        now + 10,
        None,
    ) {
        LongTermMemoryEntryPlan::Updated(e) => e,
        other => panic!("expected Updated entry, got {other:?}"),
    };
    let mat_v2 = LongTermMemoryVersionMaterial::from_current_projection(
        &space,
        &space,
        &entry_v2,
        now + 10,
        Some(rev1),
        Vec::new(),
    )
    .unwrap();
    let head_v2 = LongTermMemoryHeadManifest {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: space.clone(),
        factual_owner_id: space.clone(),
        owner_ref: owner_ref.clone(),
        current_revision: 2,
        retained_revision_digests: vec![
            LongTermMemoryRetainedRevisionDigest {
                owner_revision: 1,
                content_digest: mat_v1.content_digest.clone(),
            },
            LongTermMemoryRetainedRevisionDigest {
                owner_revision: 2,
                content_digest: mat_v2.content_digest.clone(),
            },
        ],
        terminal_transition_ref: None,
        manifest_revision: 2,
    };
    let scope_v2 = LongTermMemoryVersionScopeManifest::build_from_bindings(
        &space,
        &space,
        2,
        vec![LongTermMemoryVersionHeadBinding::from_head(&head_v2).unwrap()],
        Vec::new(),
    )
    .unwrap();
    let facet_v2 =
        build_long_term_memory_facet_index_doc(&entry_v2, space.clone(), vec![space.clone()], 2)
            .unwrap();
    let mut fc2 = BTreeMap::new();
    fc2.insert(owner_ref.clone(), Some(Box::new(facet_v2)));
    let fplan2 = p
        .storage()
        .with_snapshot(|snap| {
            plan_governed_owner_facet_index_changes_in_snapshot(snap, &space, fc2, &space)
        })
        .unwrap();

    let tx_id = format!("sha256:{}", "d".repeat(64));
    let mut plan = GovernedMutationPlan::new(
        tx_id.clone(),
        "post_turn_governance.complete_with_soul",
        p.event_scope().clone(),
    );
    plan.idempotency_operation = Some(GovernedOperationSpec {
        identity: MemoryMutationOperationIdentity::new(
            "op-h02-composite-1",
            &space,
            &subject,
            &subject,
            MemoryMutationOperationKind::SoulRevision,
        )
        .unwrap(),
        intent_digest: format!("sha256:{}", "e".repeat(64)),
        effect_plan_digest: None,
        transaction_id: tx_id,
        effect: MemoryMutationEffect::Changed,
        changed_count_override: None,
        committed_at_unix_secs: now + 10,
        business_result: None,
        quota: None,
        max_receipts: Some(64),
    });
    plan.mutations = vec![
        Mutation::PutJson {
            namespace: LONG_TERM_HEAD_MANIFEST_NAMESPACE.into(),
            key: long_term_version_head_key(&space, &space, &owner_ref).unwrap(),
            value: bm_core::compact_runtime::json::to_value(&head_v2).unwrap(),
        },
        Mutation::PutJson {
            namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
            key: long_term_version_material_key(&space, &space, &owner_ref, 2).unwrap(),
            value: bm_core::compact_runtime::json::to_value(&mat_v2).unwrap(),
        },
        Mutation::PutJson {
            namespace: LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.into(),
            key: long_term_version_scope_manifest_key(&space, &space).unwrap(),
            value: bm_core::compact_runtime::json::to_value(&scope_v2).unwrap(),
        },
    ];
    plan.mutations.extend(fplan2.mutations);

    let outcome = p
        .commit_governed_mutation_plan(plan)
        .expect("composite SoulRevision + dependent LongTerm refresh must commit cleanly");
    let GovernedCommitOutcome::Committed { batch_report, .. } = outcome else {
        panic!("expected Committed outcome");
    };
    assert!(
        batch_report.learning_work_enqueued,
        "reconciliation job must be enqueued for dependent subject"
    );

    let jobs: Vec<ProceduralFeedbackJobV2> = p
        .storage()
        .with_snapshot(|snap| snap.list_json_prefix(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, ""))
        .unwrap()
        .into_iter()
        .map(|(_, v)| bm_core::compact_runtime::json::from_value(v).unwrap())
        .collect();
    assert_eq!(jobs.len(), 1);
    jobs[0].validate().unwrap();
    let ProceduralLearningWorkV1::Reconcile { source } = &jobs[0].work else {
        panic!("expected Reconcile work, got {:?}", jobs[0].work);
    };
    assert!(matches!(
        &source.trigger,
        ProceduralReconciliationTriggerV1::SourceChange {
            operation: Some(op),
            changes,
            ..
        } if op.operation_kind() == MemoryMutationOperationKind::SoulRevision
            && changes.len() == 1
            && changes[0].owner_ref == owner_ref
    ));
}
