//! Bind Soul dependencies to the document owner, never just a source locator.
//! Withdrawal uses the same generation planner and paired CAS as transcripts.
use super::super::{MemoryStoreEventKind, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE as DOCUMENT};
use super::*;
use bm_core::memory::{
    governed_evidence_source_ref_from_document, plan_subject_soul_source_withdrawal_v1,
    validate_governed_evidence_source_ref, GovernedEvidenceDocument, GovernedEvidenceSourceRef,
    SubjectSoulGenerationLayerDeltaPlanV1, SubjectSoulSourceRefV1,
    SubjectSoulSourceWithdrawalIntentV1,
};

pub(super) fn validate_evidence_source(
    value: &Value,
    expected: &GovernedEvidenceSourceRef,
) -> Result<()> {
    let document: GovernedEvidenceDocument = decode_value(value)?;
    if !document.permits_subject_cognition()
        || validate_governed_evidence_source_ref(&document, expected).is_err()
    {
        return Err(closure_error(
            "Soul evidence is unavailable or differs from its document owner",
        ));
    }
    Ok(())
}

pub(super) struct StagedWithdrawal {
    pub(super) expected_state: SubjectSoulExpectedStateV1,
    pub(super) intent_digest: String,
    pub(super) post_head: Box<SubjectSoulLifecycleHeadV1>,
    pub(super) post_manifest: Box<SubjectSoulScopeManifestV1>,
    pub(super) snapshot: SubjectSoulVerifiedSnapshotV1,
    pub(super) root: String,
    pub(super) preconditions: Vec<StoreJsonPrecondition>,
    pub(super) mutations: Vec<StoreMutation>,
}

impl SubjectSoulVerifiedStoreRead {
    pub(super) fn retained_withdrawal_materials(
        &self,
    ) -> Result<Vec<bm_core::memory::SubjectSoulRetainedMaterialV1>> {
        let Some(head) = &self.head else {
            return Ok(Vec::new());
        };
        head.retained_revision_refs
            .iter()
            .map(|key| {
                let value = self
                    .closure_documents
                    .iter()
                    .find(|((namespace, physical_key), _)| {
                        namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE && physical_key == key
                    })
                    .map(|(_, value)| value)
                    .ok_or_else(|| closure_error("retained Soul source material is missing"))?;
                Ok(bm_core::memory::SubjectSoulRetainedMaterialV1 {
                    physical_key: key.clone(),
                    material: decode_value(value)?,
                })
            })
            .collect()
    }
}
pub(super) fn stage_source_withdrawal(
    owner: &SubjectSoulOwnerV1,
    current: &SubjectSoulVerifiedStoreRead,
    retained: &[bm_core::memory::SubjectSoulRetainedMaterialV1],
    intent: &SubjectSoulSourceWithdrawalIntentV1,
    recorded_at: u64,
) -> Result<Option<StagedWithdrawal>> {
    let (Some(head), Some(manifest)) = (&current.head, &current.manifest) else {
        return Ok(None);
    };
    let snapshot = SubjectSoulVerifiedSnapshotV1 {
        head: head.clone(),
        manifest: manifest.clone(),
        current_material: current.current_material.clone(),
        current_core: current.current_core.clone(),
        current_core_document: current.current_core_document.clone(),
        current_revision_ledger: current.current_ledger.clone(),
        current_revision_ledger_document: current.current_ledger_document.clone(),
    };
    let delta =
        plan_subject_soul_source_withdrawal_v1(owner, &snapshot, retained, intent, recorded_at)
            .map_err(|error| closure_error(error.to_string()))?;
    let SubjectSoulGenerationLayerDeltaPlanV1::Commit {
        expected_state,
        intent_digest,
        post_head,
        post_manifest,
        delete_addresses,
        ..
    } = delta
    else {
        return Ok(None);
    };
    let root = subject_soul_scope_key(&owner.memory_space_id, &owner.subject_id, &owner.soul_id)?;
    let mut preconditions = Vec::new();
    let mut mutations = Vec::new();
    for (namespace, before, after) in [
        (
            SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
            bm_core::compact_runtime::json::to_value(head),
            bm_core::compact_runtime::json::to_value(&post_head),
        ),
        (
            SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
            bm_core::compact_runtime::json::to_value(manifest),
            bm_core::compact_runtime::json::to_value(&post_manifest),
        ),
    ] {
        preconditions.push(StoreJsonPrecondition::Exact {
            namespace: namespace.into(),
            key: root.clone(),
            value: before.map_err(|error| closure_error(error.to_string()))?,
        });
        mutations.push(StoreMutation::PutJson {
            namespace: namespace.into(),
            key: root.clone(),
            value: after.map_err(|error| closure_error(error.to_string()))?,
            event_kind: MemoryStoreEventKind::MemoryControl,
            plane: namespace.into(),
            record_key: root.clone(),
        });
    }
    for address in delete_addresses {
        let prior = current
            .closure_documents
            .iter()
            .find(|((namespace, key), _)| {
                namespace == &address.namespace && key == &address.physical_key
            })
            .map(|(_, value)| value.clone())
            .ok_or_else(|| closure_error("withdrawal manifest body disappeared"))?;
        preconditions.push(StoreJsonPrecondition::Exact {
            namespace: address.namespace.clone(),
            key: address.physical_key.clone(),
            value: prior,
        });
        mutations.push(StoreMutation::DeleteJson {
            namespace: address.namespace.clone(),
            key: address.physical_key.clone(),
            event_kind: MemoryStoreEventKind::MemoryControl,
            plane: address.namespace,
            record_key: address.physical_key,
        });
    }

    Ok(Some(StagedWithdrawal {
        expected_state,
        intent_digest,
        post_head,
        post_manifest,
        snapshot,
        root,
        preconditions,
        mutations,
    }))
}

/// Only the checked old image of a replaced/deleted private owner can revoke a source.
/// New documents and unrelated evidence writes do not enter the Soul write path.
pub(crate) fn append_evidence_withdrawal(
    platform: &StorePlatform,
    batch: &mut StoreMutationBatch,
    preconditions: &mut Vec<StoreJsonPrecondition>,
    now: u64,
    budget: &RuntimeBudgetReport,
) -> Result<Option<SubjectSoulStoreMutationAuthority>> {
    let mut changed = BTreeMap::new();
    for mutation in &batch.mutations {
        let (key, after) = match mutation {
            StoreMutation::PutJson {
                namespace,
                key,
                value,
                ..
            } if namespace == DOCUMENT => (key, Some(value)),
            StoreMutation::DeleteJson { namespace, key, .. } if namespace == DOCUMENT => {
                (key, None)
            }
            _ => continue,
        };
        changed.insert(key.as_str(), after);
    }
    if changed.is_empty() {
        return Ok(None);
    }
    let mut withdrawn = Vec::new();
    for condition in preconditions.iter() {
        let StoreJsonPrecondition::Exact {
            namespace,
            key,
            value,
        } = condition
        else {
            continue;
        };
        if namespace != DOCUMENT
            || changed
                .get(key.as_str())
                .is_none_or(|after| *after == Some(value))
        {
            continue;
        }
        let document: GovernedEvidenceDocument = decode_value(value)?;
        if !document.permits_subject_cognition() {
            continue;
        }
        if document.memory_space_id != batch.scope.memory_space_id
            || document.mounted_subject_id != batch.scope.subject_id
            || document.physical_key != *key
        {
            return Err(closure_error(
                "evidence withdrawal has a different subject or address",
            ));
        }
        withdrawn.push(SubjectSoulSourceRefV1::Evidence(
            governed_evidence_source_ref_from_document(&document)?,
        ));
    }
    if withdrawn.is_empty() {
        return Ok(None);
    }
    let scope = &batch.scope;
    let registry = &platform.mounted_share_root()?.registry;
    let Some(binding) = registry
        .subject(&scope.subject_id)
        .and_then(|subject| subject.soul_binding.as_ref())
    else {
        return Ok(None);
    };
    let owner = SubjectSoulOwnerV1 {
        memory_space_id: scope.memory_space_id.clone(),
        subject_id: scope.subject_id.clone(),
        soul_id: binding.soul_id.clone(),
    };
    let current = platform
        .read_verified_subject_soul(
            &owner.memory_space_id,
            &owner.soul_id,
            &SubjectSoulReadRequestV1 {
                target_subject_id: owner.subject_id.clone(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::OperatorSafe,
            },
            budget,
        )
        .map_err(SubjectSoulStoreFailure::into_store_error)?;

    // Pin absence too. An independently planned decision can acquire this
    // dependency while the document transaction is still being admitted.
    let root = subject_soul_scope_key(&owner.memory_space_id, &owner.subject_id, &owner.soul_id)?;
    let expected_head = match &current.head {
        Some(head) => StoreJsonPrecondition::Exact {
            namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
            key: root,
            value: bm_core::compact_runtime::json::to_value(head)
                .map_err(|e| closure_error(e.to_string()))?,
        },
        None => StoreJsonPrecondition::Absent {
            namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
            key: root,
        },
    };
    super::super::merge_json_preconditions(preconditions, [expected_head])?;
    let Some(manifest) = &current.manifest else {
        return Ok(None);
    };
    let retained = current.retained_withdrawal_materials()?;
    withdrawn.retain(|source| {
        !manifest.source_review.withdrawn_sources.contains(source)
            && (manifest
                .entries
                .iter()
                .any(|entry| entry.source_lineage.contains(source))
                || retained
                    .iter()
                    .any(|revision| revision.material.source_lineage.contains(source)))
    });
    if withdrawn.is_empty() {
        return Ok(None);
    }
    let sources =
        bm_core::memory::merge_subject_soul_source_lineage_v1(&owner, [withdrawn.as_slice()])
            .map_err(|e| closure_error(e.to_string()))?;
    let digest = Sha256::digest(
        bm_core::compact_runtime::json::to_vec(&(&batch.transaction_id, &sources))
            .map_err(|e| closure_error(e.to_string()))?,
    );
    let intent = SubjectSoulSourceWithdrawalIntentV1 {
        operation_id: format!("soul-source-withdrawal:{digest:x}"),
        actor_subject_id: scope.subject_id.clone(),
        withdrawn_sources: sources,
    };
    let Some(delta) = stage_source_withdrawal(&owner, &current, &retained, &intent, now)? else {
        return Ok(None);
    };
    // This typed, derived authority must never authorize caller-provided writes.
    if batch.mutations.iter().any(|change| matches!(change,
        StoreMutation::PutJson{namespace,..} | StoreMutation::DeleteJson{namespace,..}
        if is_subject_soul_protected_json_namespace(namespace) || is_relationship_source_protected_json_namespace(namespace)
    )) {
        return Err(closure_error("evidence withdrawal cannot authorize unrelated Soul writes"));
    }
    super::super::merge_json_preconditions(preconditions, delta.preconditions)?;
    batch.mutations.extend(delta.mutations);
    // This is one evidence lifecycle transaction. Its existing event covers the
    // derived Soul delta; the head records the exact withdrawal operation.
    Ok(Some(SubjectSoulStoreMutationAuthority::issue()))
}
