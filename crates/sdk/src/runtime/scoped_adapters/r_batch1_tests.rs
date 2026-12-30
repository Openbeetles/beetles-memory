//! R-Batch 1 negative-case and golden-invariant regression tests (`NV-01`..`NV-04`):
//! - `NV-01`: Owner-prefixed Soul pristine-absence & orphan detection across 26 tables + zero sibling reads.
//! - `NV-02`: Relationship pristine-absence orphan detection across all 3 SDK entrypoints (no swallowed `RepairRequired`).
//! - `NV-03`: Single-snapshot live-source CAS on both pure-Soul and `has_cross_plane == true` paths + idempotent replay.
//! - `NV-04`: 29-namespace typed snapshot admission, orphan/receipt-parity closure, and non-SQLite `verify_domain_closure`.

use std::cell::Cell;

use bm_core::memory::{
    canonical_recall_evidence_group, governed_evidence_document_content_digest,
    governed_evidence_source_ref_from_document, plan_governed_evidence_document_upsert,
    plan_subject_soul_generation_layer_delta_v1, plan_subject_soul_provision_v1,
    subject_soul_owner_prefix, ConversationCatalogHead, EvidenceDocumentScope,
    GovernedEvidenceDocumentChunk, GovernedEvidenceDocumentDraft, GovernedEvidenceDocumentPlan,
    GovernedEvidenceDocumentSourceKind, MemoryEvidenceAuthority, MemoryMutationOperationIdentity,
    MemoryMutationOperationKind, MemoryPrivacyClass, RelationshipAccessConstraintV1,
    RelationshipDisclosureCeilingV1, RelationshipSourceClausesV1,
    RelationshipSourceControlAuthorityV1, RelationshipSourceControlErrorKeyV1,
    RelationshipSourceControlIntentActionV1, RelationshipSourceControlIntentV1,
    RelationshipSourceExpectedStateV1, SubjectDescriptor, SubjectRegistry,
    SubjectRelationshipGraph, SubjectRelationshipKind, SubjectSoulExpectedStateV1,
    SubjectSoulFoundingCharterSeedV1, SubjectSoulGenerationLayerAuthorityV1,
    SubjectSoulGenerationLayerBasisV1, SubjectSoulGenerationLayerDeltaPlanV1,
    SubjectSoulGenerationLayerIntentV1, SubjectSoulGenerationLayerKindV1,
    SubjectSoulGenerationLayerMutationV1, SubjectSoulLifecycleErrorKey,
    SubjectSoulManifestAddressV1, SubjectSoulOwnedDocumentV1, SubjectSoulOwnerV1,
    SubjectSoulProvisionIntentV1, SubjectSoulProvisionPlanV1, SubjectSoulReadOutcomeV1,
    SubjectSoulReadRequestV1, SubjectSoulReadSelectorV1, SubjectSoulReadViewV1,
    SubjectSoulRevisionAddressBindingsV1, SubjectSoulSourceRefV1, SubjectSoulVerifiedSnapshotV1,
    MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::Result;
use serde_json::{json, Value};

use crate::runtime::soul_store::keys::{
    relationship_source_operation_result_key, relationship_source_revision_key, soul_layer_key,
    subject_global_soul_namespaces, subject_soul_generation_tombstone_key,
    subject_soul_operation_result_key, subject_soul_revision_material_key, subject_soul_scope_key,
    GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
    RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE, RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
    SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
    SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE, SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE,
    SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::soul_store::pristine_verify::verify_pristine_absent_soul_in_snapshot;
use crate::runtime::soul_store::read_snapshot::read_subject_soul_in_snapshot;
use crate::runtime::soul_store::write::{SubjectSoulStoreMutationPlan, SubjectSoulStorePostImage};
use crate::runtime::soul_store::SubjectSoulStoreFailureStage;
use crate::storage::backend::StorageSnapshot;
use crate::storage::config::StoreBackendConfig;
use crate::storage::transcript_index::{
    CatalogWindowQuery, MessageIndexWindowHit, MessageIndexWindowQuery,
};
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, Precondition, StoreSnapshot, WriteBatch,
    WritePrivilege,
};
use crate::{
    default_agent_subject_id, default_memory_space_id, primary_human_subject_id, MemoryIdentity,
    MemoryRuntime, MemoryScope, MemoryStoreHandle, SoulGovernanceSdkErrorDisposition,
    SubjectScopedRuntime,
};

use super::{current_unix_secs, ScopedStoragePlatform};

struct CountingSiblingSnapshot<'a> {
    inner: &'a dyn StorageSnapshot,
    forbidden_prefix: String,
    sibling_hits: Cell<usize>,
}

impl<'a> CountingSiblingSnapshot<'a> {
    fn check_key(&self, key: &str) {
        if key.starts_with(&self.forbidden_prefix) {
            self.sibling_hits.set(self.sibling_hits.get() + 1);
        }
    }
}

impl StorageSnapshot for CountingSiblingSnapshot<'_> {
    fn get_json(&self, namespace: &str, key: &str) -> Result<Option<Value>> {
        self.check_key(key);
        self.inner.get_json(namespace, key)
    }

    fn list_json_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<(String, Value)>> {
        let rows = self.inner.list_json_prefix(namespace, prefix)?;
        for (k, _) in &rows {
            self.check_key(k);
        }
        Ok(rows)
    }

    fn list_json_range(
        &self,
        namespace: &str,
        start_inclusive: &str,
        end_inclusive: &str,
    ) -> Result<Vec<(String, Value)>> {
        let rows = self
            .inner
            .list_json_range(namespace, start_inclusive, end_inclusive)?;
        for (k, _) in &rows {
            self.check_key(k);
        }
        Ok(rows)
    }

    fn list_json_keys_prefix_window(
        &self,
        namespace: &str,
        prefix: &str,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>> {
        let keys = self
            .inner
            .list_json_keys_prefix_window(namespace, prefix, after_key, limit)?;
        for k in &keys {
            self.check_key(k);
        }
        Ok(keys)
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

fn open_mem() -> ScopedStoragePlatform {
    let profile = crate::runtime::test_host_profile();
    ScopedStoragePlatform::open_in_memory(StoreBackendConfig::in_memory(profile).unwrap()).unwrap()
}

fn open_embedded() -> ScopedStoragePlatform {
    ScopedStoragePlatform::open(
        StoreBackendConfig::embedded(crate::ProfileId::EspStandaloneMemory).unwrap(),
    )
    .unwrap()
}

fn founding_charter() -> SubjectSoulFoundingCharterSeedV1 {
    SubjectSoulFoundingCharterSeedV1 {
        identity_anchor: Some("careful and honest".into()),
        non_negotiables: vec!["Preserve source truth.".into()],
        boundary_doctrine: Some("Respect subject boundaries.".into()),
        ..Default::default()
    }
    .canonicalize()
    .unwrap()
}

fn build_multi_subject_runtime(
    store: MemoryStoreHandle,
    owner_name: &str,
    mounted_agent_name: &str,
    rel_id: &str,
) -> MemoryRuntime {
    let space = default_memory_space_id(owner_name);
    let human_id = primary_human_subject_id(owner_name);
    let mounted = default_agent_subject_id(mounted_agent_name);

    let mut registry = SubjectRegistry::single_agent_default(owner_name, "alpha").unwrap();
    registry
        .upsert_subject(SubjectDescriptor::agent_persona(
            default_agent_subject_id("beta"),
            "beta",
        ))
        .unwrap();
    let single_for_mounted =
        SubjectRegistry::single_agent_default(owner_name, mounted_agent_name).unwrap();
    let mut graph = SubjectRelationshipGraph::single_agent_default(&single_for_mounted).unwrap();
    for edge in &mut graph.edges {
        if (edge.from_subject_id == mounted && edge.to_subject_id == human_id)
            || (edge.from_subject_id == human_id && edge.to_subject_id == mounted)
        {
            edge.relationship_id = Some(rel_id.into());
        }
    }
    assert!(graph.edges.iter().any(|edge| {
        edge.relationship_id.as_deref() == Some(rel_id)
            && edge.kind == SubjectRelationshipKind::CollaboratesWith
    }));
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new(mounted_agent_name, owner_name).unwrap())
        .scope(MemoryScope::new("local", "chat-1").unwrap())
        .store(store)
        .subject_registry(registry)
        .subject_relationship_graph(graph)
        .scoped_runtime(SubjectScopedRuntime {
            memory_space_id: space,
            mounted_subject_id: mounted.clone(),
            actor_subject_id: mounted,
            agent_id: mounted_agent_name.into(),
            relationship_scope: Some(bm_core::memory::RelationshipScope {
                relationship_id: rel_id.into(),
                channel: "local".into(),
                conversation_id: Some("chat-1".into()),
            }),
            projection_policy: "subject_aware_default".into(),
            write_policy: "subject_candidate_then_space_governance".into(),
        })
        .build()
        .unwrap()
}

fn seed_founding_soul(
    p: &ScopedStoragePlatform,
    owner: &SubjectSoulOwnerV1,
    op_id: &str,
    now: u64,
) {
    let budget = p.storage().runtime_budget(now);
    let scope_key =
        subject_soul_scope_key(&owner.memory_space_id, &owner.subject_id, &owner.soul_id).unwrap();
    let mat_key = subject_soul_revision_material_key(
        &owner.memory_space_id,
        &owner.subject_id,
        &owner.soul_id,
        1,
        1,
    )
    .unwrap();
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
        owner,
        &SubjectSoulProvisionIntentV1::Founding {
            operation_id: op_id.into(),
            human_actor_subject_id: "subject:human:owner".into(),
            charter: Box::new(founding_charter()),
            source_asserted_at: Some(now),
        },
        &SubjectSoulExpectedStateV1::PristineAbsent,
        Some(&SubjectSoulRevisionAddressBindingsV1 {
            material: SubjectSoulManifestAddressV1 {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                physical_key: mat_key.clone(),
            },
            core: SubjectSoulManifestAddressV1 {
                namespace: "self_authored_core".into(),
                physical_key: scope_key.clone(),
            },
            revision_ledger: SubjectSoulManifestAddressV1 {
                namespace: "core_revision_ledger".into(),
                physical_key: scope_key.clone(),
            },
        }),
        now,
    )
    .unwrap()
    else {
        panic!("expected founding commit");
    };
    let identity = MemoryMutationOperationIdentity::new(
        op_id,
        &owner.memory_space_id,
        &owner.subject_id,
        &owner.subject_id,
        MemoryMutationOperationKind::SoulProvision,
    )
    .unwrap();
    let ev = MemoryStoreEvent::new(
        format!("ev-{op_id}"),
        MemoryStoreEventKind::MemoryControl,
        p.event_scope().clone(),
        now,
    )
    .with_plane(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE)
    .with_record_key(&scope_key);
    let plan = SubjectSoulStoreMutationPlan::new(
        identity,
        format!("tx-{op_id}"),
        &intent_digest,
        SubjectSoulExpectedStateV1::PristineAbsent,
        SubjectSoulStorePostImage {
            head: *head.clone(),
            manifest: *manifest.clone(),
            current_material: Some(*material.clone()),
            current_core: Some(*core),
            current_core_document: Some(*core_document.clone()),
            current_ledger: Some(*revision_ledger),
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
                value: serde_json::to_value(&*head).unwrap(),
            },
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(),
                key: scope_key.clone(),
                value: serde_json::to_value(&*manifest).unwrap(),
            },
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                key: mat_key,
                value: serde_json::to_value(&*material).unwrap(),
            },
            Mutation::PutJson {
                namespace: "self_authored_core".into(),
                key: scope_key.clone(),
                value: serde_json::to_value(&*core_document).unwrap(),
            },
            Mutation::PutJson {
                namespace: "core_revision_ledger".into(),
                key: scope_key,
                value: serde_json::to_value(&*revision_ledger_document).unwrap(),
            },
            Mutation::AppendEvent(ev),
        ],
        Vec::new(),
        Vec::new(),
        now,
    )
    .unwrap();
    p.commit_subject_soul_mutation_governed(plan, &budget)
        .unwrap();
}

#[test]
fn nv01_soul_pristine_absence_orphan_detection_and_multi_subject_isolation() {
    let owner_name = "nv01-owner";
    let space = default_memory_space_id(owner_name);
    let human_id = primary_human_subject_id(owner_name);
    let alpha_subject = default_agent_subject_id("alpha");
    let beta_subject = default_agent_subject_id("beta");
    let handle = MemoryStoreHandle::open(
        StoreBackendConfig::in_memory(crate::runtime::test_host_profile()).unwrap(),
    )
    .unwrap();
    let rt_alpha = build_multi_subject_runtime(handle.clone(), owner_name, "alpha", "rel:alpha");
    let rt_beta = build_multi_subject_runtime(handle.clone(), owner_name, "beta", "rel:beta");

    // 1. Provision valid Soul for alpha; re-provisioning fails with AlreadyInitialized (NOT RepairRequired).
    rt_alpha
        .provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
            operation_id: "op-alpha-found".into(),
            human_actor_subject_id: human_id.clone(),
            charter: Box::new(founding_charter()),
            source_asserted_at: Some(1_700_000_001),
        })
        .unwrap();
    let already_err = rt_alpha
        .provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
            operation_id: "op-alpha-found-dup".into(),
            human_actor_subject_id: human_id.clone(),
            charter: Box::new(founding_charter()),
            source_asserted_at: Some(1_700_000_002),
        })
        .unwrap_err();
    assert_eq!(
        already_err.key,
        SubjectSoulLifecycleErrorKey::AlreadyInitialized
    );
    assert_eq!(
        already_err.disposition,
        SoulGovernanceSdkErrorDisposition::ExpectedStateConflict
    );

    let alpha_soul_id = match rt_alpha
        .read_subject_soul(SubjectSoulReadRequestV1 {
            target_subject_id: alpha_subject.clone(),
            selector: SubjectSoulReadSelectorV1::Current,
            view: SubjectSoulReadViewV1::OperatorSafe,
        })
        .unwrap()
    {
        SubjectSoulReadOutcomeV1::Verified { view } => view.soul_id,
        other => panic!("expected alpha Verified Soul, got {other:?}"),
    };
    let beta_soul_id = match rt_beta
        .read_subject_soul(SubjectSoulReadRequestV1 {
            target_subject_id: beta_subject.clone(),
            selector: SubjectSoulReadSelectorV1::Current,
            view: SubjectSoulReadViewV1::OperatorSafe,
        })
        .unwrap()
    {
        SubjectSoulReadOutcomeV1::ImplicitUnseeded { soul_id, .. } => soul_id,
        other => panic!("expected beta ImplicitUnseeded Soul, got {other:?}"),
    };

    // 2. Unseeded sibling beta reads ImplicitUnseeded & passes pristine check with ZERO reads of alpha keys!
    let alpha_prefix = subject_soul_owner_prefix(&space, &alpha_subject, &alpha_soul_id);
    let platform = handle.platform();
    platform
        .storage()
        .with_snapshot(|snap| {
            let counting = CountingSiblingSnapshot {
                inner: snap,
                forbidden_prefix: alpha_prefix.clone(),
                sibling_hits: Cell::new(0),
            };
            let outcome = read_subject_soul_in_snapshot(
                &counting,
                &space,
                &beta_soul_id,
                &SubjectSoulReadRequestV1 {
                    target_subject_id: beta_subject.clone(),
                    selector: SubjectSoulReadSelectorV1::Current,
                    view: SubjectSoulReadViewV1::OperatorSafe,
                },
                None,
            )
            .unwrap();
            assert!(matches!(
                outcome.outcome,
                SubjectSoulReadOutcomeV1::ImplicitUnseeded { .. }
            ));
            verify_pristine_absent_soul_in_snapshot(
                &counting,
                &space,
                &beta_subject,
                &beta_soul_id,
            )
            .unwrap();
            assert_eq!(
                counting.sibling_hits.get(),
                0,
                "unseeded beta probe must read zero sibling alpha Soul keys"
            );
            Ok(())
        })
        .unwrap();

    // 3. Inject each orphan class on beta (without head/manifest) and assert RepairRequired everywhere.
    let beta_owner = SubjectSoulOwnerV1 {
        memory_space_id: space.clone(),
        subject_id: beta_subject.clone(),
        soul_id: beta_soul_id.clone(),
    };
    let beta_scope_key = subject_soul_scope_key(&space, &beta_subject, &beta_soul_id).unwrap();
    let beta_tomb_key =
        subject_soul_generation_tombstone_key(&space, &beta_subject, &beta_soul_id, 1).unwrap();
    let beta_pg_key = soul_layer_key(&beta_owner, "private_garden", "notes/orphan.md").unwrap();
    let beta_op_id = MemoryMutationOperationIdentity::new(
        "op-beta-orphan",
        &space,
        &beta_subject,
        &beta_subject,
        MemoryMutationOperationKind::SoulProvision,
    )
    .unwrap();
    let beta_op_key = subject_soul_operation_result_key(&beta_op_id).unwrap();

    let cases: [(&str, &str, String, Value); 4] = [
        (
            "orphan-tomb",
            SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE,
            beta_tomb_key,
            json!({"orphan": "tombstone"}),
        ),
        (
            "orphan-pg",
            "private_garden",
            beta_pg_key,
            json!({"orphan": "private_garden"}),
        ),
        (
            "orphan-op",
            SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE,
            beta_op_key,
            json!({"orphan": "op_result"}),
        ),
        (
            "corrupt-head",
            SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
            beta_scope_key,
            json!({}),
        ),
    ];
    for (label, ns, key, val) in cases {
        let case_handle = MemoryStoreHandle::open(
            StoreBackendConfig::in_memory(crate::runtime::test_host_profile()).unwrap(),
        )
        .unwrap();
        let rt_beta_case =
            build_multi_subject_runtime(case_handle.clone(), owner_name, "beta", "rel:beta");
        let case_platform = case_handle.platform();
        case_platform
            .storage()
            .commit(
                WriteBatch::new(format!("seed-{label}"))
                    .with_privilege(WritePrivilege::Retirement)
                    .with_mutation(Mutation::PutJson {
                        namespace: ns.into(),
                        key,
                        value: val,
                    }),
            )
            .unwrap();
        let read_err = rt_beta_case
            .read_subject_soul(SubjectSoulReadRequestV1 {
                target_subject_id: beta_subject.clone(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::OperatorSafe,
            })
            .unwrap_err();
        assert_eq!(
            read_err.key,
            SubjectSoulLifecycleErrorKey::RepairRequired,
            "read_subject_soul must return RepairRequired for {label}"
        );
        let prov_err = rt_beta_case
            .provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
                operation_id: format!("op-beta-prov-{label}"),
                human_actor_subject_id: human_id.clone(),
                charter: Box::new(founding_charter()),
                source_asserted_at: Some(1_700_000_010),
            })
            .unwrap_err();
        assert_eq!(
            prov_err.key,
            SubjectSoulLifecycleErrorKey::RepairRequired,
            "provision_subject_soul must return RepairRequired (never AlreadyInitialized) for {label}"
        );
    }
}

#[test]
fn nv02_relationship_pristine_absence_orphans_and_all_entrypoints() {
    let owner_name = "nv02-owner";
    let space = default_memory_space_id(owner_name);
    let human_id = primary_human_subject_id(owner_name);
    let alpha_subject = default_agent_subject_id("alpha");
    let rel_valid = "rel:valid";
    let rel_orphan = "rel:orphan";
    let handle = MemoryStoreHandle::open(
        StoreBackendConfig::in_memory(crate::runtime::test_host_profile()).unwrap(),
    )
    .unwrap();
    let rt = build_multi_subject_runtime(handle.clone(), owner_name, "alpha", rel_valid);
    let clauses = RelationshipSourceClausesV1 {
        disclosure_ceiling: RelationshipDisclosureCeilingV1::GovernedSummary,
        access_constraints: vec![
            RelationshipAccessConstraintV1::NoPrivateRaw,
            RelationshipAccessConstraintV1::GovernedDisclosureOnly,
        ],
        truth_commitments: vec!["state uncertainty".into()],
        mutual_boundary_commitments: vec!["Keep boundaries clear.".into()],
        repair_commitments: vec!["repair before escalation".into()],
    };
    let make_create_intent = |rel: &str, op: &str| RelationshipSourceControlIntentV1 {
        operation_id: op.into(),
        memory_space_id: space.clone(),
        relationship_id: rel.into(),
        mounted_subject_id: alpha_subject.clone(),
        counterparty_subject_ids: vec![human_id.clone()],
        expected_state: RelationshipSourceExpectedStateV1::PristineAbsent,
        authority: RelationshipSourceControlAuthorityV1::HumanUser {
            actor_subject_id: human_id.clone(),
        },
        action: RelationshipSourceControlIntentActionV1::Create {
            clauses: clauses.clone(),
            source_asserted_at: Some(1_700_000_001),
            evidence_digest: "a".repeat(64),
        },
    };

    // 1. Valid relationship creation succeeds; subsequent pristine checks return RevisionConflict.
    assert_eq!(
        rt.relationship_source_pristine_expected_state(rel_valid)
            .unwrap(),
        RelationshipSourceExpectedStateV1::PristineAbsent
    );
    rt.control_relationship_source(make_create_intent(rel_valid, "op-rel-create-valid"))
        .unwrap();
    let conflict_pre = rt
        .relationship_source_pristine_expected_state(rel_valid)
        .unwrap_err();
    assert_eq!(
        conflict_pre.key,
        RelationshipSourceControlErrorKeyV1::RevisionConflict
    );
    let conflict_ctrl = rt
        .control_relationship_source(make_create_intent(rel_valid, "op-rel-create-dup"))
        .unwrap_err();
    assert_eq!(
        conflict_ctrl.key,
        RelationshipSourceControlErrorKeyV1::RevisionConflict
    );

    // 2. Orphan constitution and orphan op-result (without manifest) must return RepairRequired
    //    across SoulStore, turn_and_write_ops, and soul_lifecycle_ops.
    let orphan_const_key = relationship_source_revision_key(&space, rel_orphan, 1).unwrap();
    let orphan_op_id = MemoryMutationOperationIdentity::new(
        "op-rel-orphan",
        &space,
        &alpha_subject,
        &human_id,
        MemoryMutationOperationKind::RelationshipControl,
    )
    .unwrap();
    let orphan_op_key = relationship_source_operation_result_key(&orphan_op_id).unwrap();

    for (label, ns, key, val) in [
        (
            "orphan-rel-const",
            RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
            orphan_const_key,
            json!({"orphan": "constitution"}),
        ),
        (
            "orphan-rel-op",
            RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE,
            orphan_op_key,
            json!({"orphan": "op_result"}),
        ),
    ] {
        let case_handle = MemoryStoreHandle::open(
            StoreBackendConfig::in_memory(crate::runtime::test_host_profile()).unwrap(),
        )
        .unwrap();
        let rt_orphan =
            build_multi_subject_runtime(case_handle.clone(), owner_name, "alpha", rel_orphan);
        let platform = case_handle.platform();
        platform
            .storage()
            .commit(
                WriteBatch::new(format!("seed-{label}"))
                    .with_privilege(WritePrivilege::RelationshipGovernance)
                    .with_mutation(Mutation::PutJson {
                        namespace: ns.into(),
                        key,
                        value: val,
                    }),
            )
            .unwrap();
        let store_err = platform
            .soul_store()
            .verify_pristine_absent_relationship(&space, rel_orphan)
            .unwrap_err();
        assert_eq!(
            store_err.stage(),
            SubjectSoulStoreFailureStage::RepairRequired,
            "verify_pristine_absent_relationship must return RepairRequired for {label}"
        );
        let pre_err = rt_orphan
            .relationship_source_pristine_expected_state(rel_orphan)
            .unwrap_err();
        assert_eq!(
            pre_err.key,
            RelationshipSourceControlErrorKeyV1::RepairRequired,
            "turn_and_write_ops must propagate RepairRequired for {label}"
        );
        let ctrl_err = rt_orphan
            .control_relationship_source(make_create_intent(rel_orphan, &format!("op-{label}")))
            .unwrap_err();
        assert_eq!(
            ctrl_err.key,
            RelationshipSourceControlErrorKeyV1::RepairRequired,
            "soul_lifecycle_ops must propagate RepairRequired (never RevisionConflict) for {label}"
        );
    }
}

#[test]
fn nv03_single_snapshot_live_source_cas_pure_soul_and_cross_plane() {
    let p = open_mem();
    let now = current_unix_secs().max(1_700_000_000);
    let budget = p.storage().runtime_budget(now);
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();
    let owner = SubjectSoulOwnerV1 {
        memory_space_id: space.clone(),
        subject_id: subject.clone(),
        soul_id: "soul:nv03".into(),
    };
    seed_founding_soul(&p, &owner, "op-nv03-found", now);

    // Seed a live cognitive GovernedEvidenceDocument.
    let chunks = vec![GovernedEvidenceDocumentChunk {
        identity: "chunk-nv03-1".into(),
        ordinal: 0,
        body: "Verified factual basis for Soul reflection.".into(),
    }];
    let body = "Verified factual basis for Soul reflection.".to_string();
    let source_locator = "notes/nv03.md".to_string();
    let canonical_evidence_group = canonical_recall_evidence_group("group-nv03");
    let content_digest = governed_evidence_document_content_digest(
        &source_locator,
        &canonical_evidence_group,
        None,
        &body,
        &chunks,
    );
    let draft = GovernedEvidenceDocumentDraft {
        memory_space_id: space.clone(),
        mounted_subject_id: subject.clone(),
        document_id: "doc-nv03".into(),
        scope: EvidenceDocumentScope::SubjectPrivate,
        collection_id: None,
        logical_document_id: None,
        part_index: None,
        part_count: None,
        valid_from: None,
        valid_until: None,
        source_kind: GovernedEvidenceDocumentSourceKind::StructuredMaterial,
        source_locator,
        canonical_evidence_group,
        evidence_family_group: None,
        source_revision: 1,
        body,
        chunks,
        content_digest,
        authority: MemoryEvidenceAuthority::WorldObservation,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        observed_at: now,
    };
    let GovernedEvidenceDocumentPlan::Created(doc) =
        plan_governed_evidence_document_upsert(None, &draft, now, 1)
    else {
        panic!("expected Created governed evidence document");
    };
    let doc_key = doc.physical_key.clone();
    let doc_val = serde_json::to_value(&doc).unwrap();
    p.storage()
        .commit(
            WriteBatch::new("seed-nv03-doc").with_mutation(Mutation::PutJson {
                namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
                key: doc_key.clone(),
                value: doc_val.clone(),
            }),
        )
        .unwrap();

    let ev_source =
        SubjectSoulSourceRefV1::Evidence(governed_evidence_source_ref_from_document(&doc).unwrap());
    let build_layer_plan = |op_id: &str, with_cross_plane: bool| {
        let verified = p
            .soul_store()
            .read_verified_subject_soul(
                &space,
                &owner.soul_id,
                &SubjectSoulReadRequestV1 {
                    target_subject_id: subject.clone(),
                    selector: SubjectSoulReadSelectorV1::Current,
                    view: SubjectSoulReadViewV1::RuntimePrivate,
                },
                &budget,
            )
            .unwrap();
        let head = verified.head.clone().unwrap();
        let manifest = verified.manifest.clone().unwrap();
        let snapshot = SubjectSoulVerifiedSnapshotV1 {
            head: head.clone(),
            manifest: manifest.clone(),
            current_material: verified.current_material.clone(),
            current_core: verified.current_core.clone(),
            current_core_document: verified.current_core_document.clone(),
            current_revision_ledger: verified.current_ledger.clone(),
            current_revision_ledger_document: verified.current_ledger_document.clone(),
        };
        let layer_key = soul_layer_key(&owner, "self_model", "model:v1").unwrap();
        let addr = SubjectSoulManifestAddressV1 {
            namespace: "self_model".into(),
            physical_key: layer_key.clone(),
        };
        let layer_doc = SubjectSoulOwnedDocumentV1::new(
            &owner,
            head.generation,
            head.current_revision,
            &addr,
            &json!({"observation": "grounded in live evidence"}),
        )
        .unwrap()
        .with_source_lineage(vec![ev_source.clone()])
        .unwrap();
        let delta = plan_subject_soul_generation_layer_delta_v1(
            &owner,
            &SubjectSoulGenerationLayerBasisV1::Verified {
                snapshot: Box::new(snapshot),
            },
            &SubjectSoulGenerationLayerIntentV1 {
                operation_id: op_id.into(),
                authority: SubjectSoulGenerationLayerAuthorityV1::MountedAgentPersona {
                    actor_subject_id: subject.clone(),
                },
                mutations: vec![SubjectSoulGenerationLayerMutationV1::Upsert {
                    layer: SubjectSoulGenerationLayerKindV1::SelfModel,
                    expected_previous_digest: None,
                    document: Box::new(layer_doc),
                }],
            },
            now + 5,
        )
        .unwrap();
        let SubjectSoulGenerationLayerDeltaPlanV1::Commit {
            expected_state,
            intent_digest,
            post_head,
            post_manifest,
            upsert_documents,
            ..
        } = delta
        else {
            panic!("expected layer delta commit");
        };
        let scope_key = subject_soul_scope_key(&space, &subject, &owner.soul_id).unwrap();
        let identity = MemoryMutationOperationIdentity::new(
            op_id,
            &space,
            &subject,
            &subject,
            MemoryMutationOperationKind::SoulEvidence,
        )
        .unwrap();
        let ev = MemoryStoreEvent::new(
            format!("ev-{op_id}"),
            MemoryStoreEventKind::MemoryControl,
            p.event_scope().clone(),
            now + 5,
        )
        .with_plane(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE)
        .with_record_key(&scope_key);
        let extra_muts = if with_cross_plane {
            vec![Mutation::PutJson {
                namespace: "execution_state".into(),
                key: format!("exec-nv03-{op_id}"),
                value: json!({"note": "cross-plane companion"}),
            }]
        } else {
            Vec::new()
        };
        SubjectSoulStoreMutationPlan::new(
            identity,
            format!("tx-{op_id}"),
            &intent_digest,
            expected_state,
            SubjectSoulStorePostImage {
                head: *post_head.clone(),
                manifest: *post_manifest.clone(),
                current_material: verified.current_material,
                current_core: verified.current_core,
                current_core_document: verified.current_core_document,
                current_ledger: verified.current_ledger,
                current_ledger_document: verified.current_ledger_document,
            },
            WritePrivilege::SoulGovernance,
            vec![
                Precondition::JsonExact {
                    namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                    key: scope_key.clone(),
                    expected: serde_json::to_value(&head).unwrap(),
                },
                Precondition::JsonExact {
                    namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(),
                    key: scope_key.clone(),
                    expected: serde_json::to_value(&manifest).unwrap(),
                },
            ],
            vec![
                Mutation::PutJson {
                    namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                    key: scope_key.clone(),
                    value: serde_json::to_value(&*post_head).unwrap(),
                },
                Mutation::PutJson {
                    namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(),
                    key: scope_key,
                    value: serde_json::to_value(&*post_manifest).unwrap(),
                },
                Mutation::PutJson {
                    namespace: "self_model".into(),
                    key: layer_key,
                    value: serde_json::to_value(&upsert_documents[0]).unwrap(),
                },
                Mutation::AppendEvent(ev),
            ],
            Vec::new(),
            extra_muts,
            now + 5,
        )
        .unwrap()
    };

    let pure_plan = build_layer_plan("op-nv03-pure", false);
    let cross_plan = build_layer_plan("op-nv03-cross", true);

    // Concurrently remove the live evidence document AFTER planning and BEFORE commit!
    p.storage()
        .commit(
            WriteBatch::new("delete-nv03-doc").with_mutation(Mutation::DeleteJson {
                namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
                key: doc_key.clone(),
            }),
        )
        .unwrap();

    // Both pure-Soul and cross-plane paths MUST reject with conflict (NOT RepairRequired),
    // and Soul read MUST remain healthy afterward!
    let pure_err = p
        .commit_subject_soul_mutation_governed(pure_plan.clone(), &budget)
        .unwrap_err();
    assert_eq!(
        pure_err.stage(),
        SubjectSoulStoreFailureStage::ExpectedState
    );
    assert_eq!(
        pure_err.lifecycle_error_key(),
        SubjectSoulLifecycleErrorKey::GenerationConflict
    );
    let cross_err = p
        .commit_subject_soul_mutation_governed(cross_plan.clone(), &budget)
        .unwrap_err();
    assert_eq!(
        cross_err.stage(),
        SubjectSoulStoreFailureStage::ExpectedState
    );
    assert_eq!(
        cross_err.lifecycle_error_key(),
        SubjectSoulLifecycleErrorKey::GenerationConflict
    );
    p.soul_store()
        .read_verified_subject_soul(
            &space,
            &owner.soul_id,
            &SubjectSoulReadRequestV1 {
                target_subject_id: subject.clone(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::RuntimePrivate,
            },
            &budget,
        )
        .expect("Soul must stay completely healthy after rejected stale-source commits");

    // Restore live evidence document -> unrelated sibling write does NOT trigger false global
    // generation conflict on non-pristine Soul evolution, and idempotent replay returns Replayed!
    p.storage()
        .commit(
            WriteBatch::new("restore-nv03-doc").with_mutation(Mutation::PutJson {
                namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
                key: doc_key,
                value: doc_val,
            }),
        )
        .unwrap();
    p.storage()
        .commit(
            WriteBatch::new("unrelated-sibling-write").with_mutation(Mutation::PutJson {
                namespace: "execution_state".into(),
                key: "sibling-unrelated-key".into(),
                value: json!({"subject": "other"}),
            }),
        )
        .unwrap();
    let committed = p
        .commit_subject_soul_mutation_governed(cross_plan.clone(), &budget)
        .unwrap();
    assert!(!committed.report.replayed);
    assert_eq!(
        cross_plan.batch.expected_generation, None,
        "non-pristine plan should rely on per-key CAS without global generation lock"
    );
    let replayed = p
        .commit_subject_soul_mutation_governed(cross_plan, &budget)
        .unwrap();
    assert!(replayed.report.replayed);

    // Pure-Soul idempotent replay must also succeed after an already-committed pure plan!
    let owner_replay = SubjectSoulOwnerV1 {
        memory_space_id: space.clone(),
        subject_id: subject.clone(),
        soul_id: "soul:nv03-replay".into(),
    };
    let scope_replay = subject_soul_scope_key(&space, &subject, &owner_replay.soul_id).unwrap();
    // Cross-plane PristineAbsent on corrupt `{}` head MUST return RepairRequired (NOT GenerationConflict).
    p.storage()
        .commit(
            WriteBatch::new("seed-corrupt-pristine-head")
                .with_privilege(WritePrivilege::Retirement)
                .with_mutation(Mutation::PutJson {
                    namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                    key: scope_replay.clone(),
                    value: json!({}),
                }),
        )
        .unwrap();
    let mat_replay_key =
        subject_soul_revision_material_key(&space, &subject, &owner_replay.soul_id, 1, 1).unwrap();
    let SubjectSoulProvisionPlanV1::Commit {
        head: r_head,
        manifest: r_man,
        material: r_mat,
        core: r_core,
        core_document: r_core_doc,
        revision_ledger: r_ledger,
        revision_ledger_document: r_ledger_doc,
        intent_digest: r_intent,
        ..
    } = plan_subject_soul_provision_v1(
        &owner_replay,
        &SubjectSoulProvisionIntentV1::Founding {
            operation_id: "op-nv03-corrupt-cross".into(),
            human_actor_subject_id: "subject:human:owner".into(),
            charter: Box::new(founding_charter()),
            source_asserted_at: Some(now),
        },
        &SubjectSoulExpectedStateV1::PristineAbsent,
        Some(&SubjectSoulRevisionAddressBindingsV1 {
            material: SubjectSoulManifestAddressV1 {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                physical_key: mat_replay_key.clone(),
            },
            core: SubjectSoulManifestAddressV1 {
                namespace: "self_authored_core".into(),
                physical_key: scope_replay.clone(),
            },
            revision_ledger: SubjectSoulManifestAddressV1 {
                namespace: "core_revision_ledger".into(),
                physical_key: scope_replay.clone(),
            },
        }),
        now,
    )
    .unwrap()
    else {
        panic!("expected founding commit");
    };
    let corrupt_cross_plan = SubjectSoulStoreMutationPlan::new(
        MemoryMutationOperationIdentity::new(
            "op-nv03-corrupt-cross",
            &space,
            &subject,
            &subject,
            MemoryMutationOperationKind::SoulProvision,
        )
        .unwrap(),
        "tx-nv03-corrupt-cross".into(),
        &r_intent,
        SubjectSoulExpectedStateV1::PristineAbsent,
        SubjectSoulStorePostImage {
            head: *r_head.clone(),
            manifest: *r_man.clone(),
            current_material: Some(*r_mat.clone()),
            current_core: Some(*r_core),
            current_core_document: Some(*r_core_doc.clone()),
            current_ledger: Some(*r_ledger),
            current_ledger_document: Some(*r_ledger_doc.clone()),
        },
        WritePrivilege::SoulGovernance,
        vec![
            Precondition::JsonAbsent {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                key: scope_replay.clone(),
            },
            Precondition::JsonAbsent {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(),
                key: scope_replay.clone(),
            },
        ],
        vec![
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                key: scope_replay.clone(),
                value: serde_json::to_value(&*r_head).unwrap(),
            },
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(),
                key: scope_replay.clone(),
                value: serde_json::to_value(&*r_man).unwrap(),
            },
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                key: mat_replay_key,
                value: serde_json::to_value(&*r_mat).unwrap(),
            },
            Mutation::PutJson {
                namespace: "self_authored_core".into(),
                key: scope_replay.clone(),
                value: serde_json::to_value(&*r_core_doc).unwrap(),
            },
            Mutation::PutJson {
                namespace: "core_revision_ledger".into(),
                key: scope_replay.clone(),
                value: serde_json::to_value(&*r_ledger_doc).unwrap(),
            },
            Mutation::AppendEvent(
                MemoryStoreEvent::new(
                    "ev-nv03-corrupt-cross",
                    MemoryStoreEventKind::MemoryControl,
                    p.event_scope().clone(),
                    now,
                )
                .with_plane(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE)
                .with_record_key(&scope_replay),
            ),
        ],
        Vec::new(),
        vec![Mutation::PutJson {
            namespace: "execution_state".into(),
            key: "cross-corrupt-probe".into(),
            value: json!({"probe": true}),
        }],
        now,
    )
    .unwrap();
    let corrupt_err = p
        .commit_subject_soul_mutation_governed(corrupt_cross_plan, &budget)
        .unwrap_err();
    assert_eq!(
        corrupt_err.stage(),
        SubjectSoulStoreFailureStage::RepairRequired,
        "cross-plane PristineAbsent on corrupt head must return RepairRequired, not GenerationConflict"
    );

    // Distinct `SubjectSoulSourceRefV1` digests sharing the same `(namespace, key)` must ALL be
    // verified (stale second source ref at the same address cannot be dropped).
    let mut stale_ev_claim = governed_evidence_source_ref_from_document(&doc).unwrap();
    stale_ev_claim.content_digest = format!("sha256:{}", "9".repeat(64));
    let stale_ev_source = SubjectSoulSourceRefV1::Evidence(stale_ev_claim);
    let current_verified = p
        .soul_store()
        .read_verified_subject_soul(
            &space,
            &owner.soul_id,
            &SubjectSoulReadRequestV1 {
                target_subject_id: subject.clone(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::RuntimePrivate,
            },
            &budget,
        )
        .unwrap();
    let mut dual_manifest = current_verified.manifest.unwrap();
    if let Some(entry) = dual_manifest
        .entries
        .iter_mut()
        .find(|e| e.namespace == "self_model")
    {
        entry.source_lineage.push(stale_ev_source);
    }
    let scope_key_nv03 = subject_soul_scope_key(&space, &subject, &owner.soul_id).unwrap();
    let mut dual_batch = WriteBatch::new("tx-dual-source-same-addr")
        .with_privilege(WritePrivilege::SoulGovernance)
        .with_mutation(Mutation::PutJson {
            namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(),
            key: scope_key_nv03,
            value: serde_json::to_value(&dual_manifest).unwrap(),
        });
    let dual_err = p
        .storage()
        .with_snapshot(|snap| {
            super::soul_governed_commit::verify_and_pin_soul_live_sources_in_snapshot(
                snap,
                None,
                &mut dual_batch,
                false,
            )
        })
        .unwrap_err();
    assert_eq!(
        dual_err.class(),
        Some(bm_core::ErrorClass::Conflict),
        "stale second SubjectSoulSourceRefV1 at same (namespace, key) must fail with conflict"
    );
}

#[test]
fn nv04_29_table_snapshot_admission_closure_and_non_sqlite_verify_domain_closure() {
    let p = open_mem();
    let now = current_unix_secs().max(1_700_000_000);
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();
    let owner = SubjectSoulOwnerV1 {
        memory_space_id: space.clone(),
        subject_id: subject.clone(),
        soul_id: "soul:nv04".into(),
    };
    seed_founding_soul(&p, &owner, "op-nv04-found", now);
    assert!(
        p.verify_domain_closure().unwrap().is_empty(),
        "clean Founding Soul must pass verify_domain_closure on InMemory"
    );

    // Clean export -> import round-trip on Embedded must pass verify_domain_closure().
    let clean_snapshot = p.export_store_snapshot().unwrap();
    let embedded = open_embedded();
    embedded.import_store_snapshot(&clean_snapshot).unwrap();
    assert!(
        embedded.verify_domain_closure().unwrap().is_empty(),
        "clean imported Soul must pass verify_domain_closure on Embedded"
    );

    // 1. All 29 protected Soul (26) + Relationship (3) namespaces must reject malformed `{}`.
    let mut protected_29: Vec<&'static str> = subject_global_soul_namespaces().collect();
    protected_29.extend([
        SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
        SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
        SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
        SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE,
        SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE,
        SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE,
        RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
        RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
        RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE,
    ]);
    assert_eq!(
        protected_29.len(),
        29,
        "must cover all 29 protected namespaces"
    );
    for ns in &protected_29 {
        let mut bad = clean_snapshot.clone();
        bad.json
            .entry((*ns).to_string())
            .or_default()
            .insert("malformed-key".into(), json!({}));
        let target = open_mem();
        assert!(
            target.import_store_snapshot(&bad).is_err(),
            "import_store_snapshot must reject malformed {{}} in protected namespace {ns}"
        );
        assert!(
            target.export_store_snapshot().unwrap().json.is_empty(),
            "rejected import for {ns} must leave target store completely untouched"
        );
    }

    // 2. Valid-typed unbound orphan `private_garden` doc must fail import_store_snapshot AND
    //    be caught by verify_domain_closure() on InMemory and Embedded.
    let pg_key = soul_layer_key(&owner, "private_garden", "notes/unbound.md").unwrap();
    let pg_doc = SubjectSoulOwnedDocumentV1::new(
        &owner,
        1,
        Some(1),
        &SubjectSoulManifestAddressV1 {
            namespace: "private_garden".into(),
            physical_key: pg_key.clone(),
        },
        &json!({"path": "notes/unbound.md", "content": "unbound secret"}),
    )
    .unwrap();
    let mut orphan_pg_snap = clean_snapshot.clone();
    orphan_pg_snap
        .json
        .entry("private_garden".into())
        .or_default()
        .insert(pg_key.clone(), serde_json::to_value(&pg_doc).unwrap());
    assert!(open_mem().import_store_snapshot(&orphan_pg_snap).is_err());

    for backend in [open_mem(), open_embedded()] {
        backend.import_store_snapshot(&clean_snapshot).unwrap();
        backend
            .storage()
            .commit(
                WriteBatch::new("inject-unbound-pg")
                    .with_privilege(WritePrivilege::SoulGovernance)
                    .with_mutation(Mutation::PutJson {
                        namespace: "private_garden".into(),
                        key: pg_key.clone(),
                        value: serde_json::to_value(&pg_doc).unwrap(),
                    }),
            )
            .unwrap();
        let findings = backend.verify_domain_closure().unwrap();
        assert!(
            findings
                .iter()
                .any(|f| f.stage == "orphan_subject_soul_layer_document"
                    && f.namespace.as_deref() == Some("private_garden")),
            "verify_domain_closure must detect unbound private_garden, got: {findings:?}"
        );
    }

    // 3. Valid-typed `subject_soul_operation_results` missing its `memory_mutation_receipts` row
    //    must fail import_store_snapshot AND be caught by verify_domain_closure() on InMemory/Embedded.
    let mut missing_receipt_snap = clean_snapshot.clone();
    missing_receipt_snap
        .json
        .remove(MEMORY_MUTATION_RECEIPT_NAMESPACE);
    assert!(
        open_mem()
            .import_store_snapshot(&missing_receipt_snap)
            .is_err(),
        "import_store_snapshot must reject subject_soul_operation_results without paired MOR receipt"
    );
    let receipt_key = MemoryMutationOperationIdentity::new(
        "op-nv04-found",
        &space,
        &subject,
        &subject,
        MemoryMutationOperationKind::SoulProvision,
    )
    .unwrap()
    .storage_key();
    for backend in [open_mem(), open_embedded()] {
        backend.import_store_snapshot(&clean_snapshot).unwrap();
        backend
            .storage()
            .commit(
                WriteBatch::new("delete-paired-receipt")
                    .with_privilege(WritePrivilege::Retirement)
                    .with_mutation(Mutation::DeleteJson {
                        namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                        key: receipt_key.clone(),
                    }),
            )
            .unwrap();
        let findings = backend.verify_domain_closure().unwrap();
        assert!(
            findings
                .iter()
                .any(|f| f.stage == "invalid_subject_soul_operation_result"
                    && f.namespace.as_deref() == Some(SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE)),
            "verify_domain_closure must detect op-result without MOR receipt, got: {findings:?}"
        );
    }
}
