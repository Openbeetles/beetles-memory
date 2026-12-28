//! Source withdrawal (transcript, visual, governed evidence) for `SoulStore`.

use std::collections::BTreeMap;

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    governed_evidence_source_ref_from_document, merge_subject_soul_source_lineage_v1,
    plan_subject_soul_source_withdrawal_v1, validate_governed_evidence_source_ref,
    GovernedEvidenceDocument, GovernedEvidenceSourceRef, MemoryMutationOperationIdentity,
    SubjectSoulExpectedStateV1, SubjectSoulGenerationLayerDeltaPlanV1, SubjectSoulLifecycleHeadV1,
    SubjectSoulOwnerV1, SubjectSoulReadRequestV1, SubjectSoulReadSelectorV1, SubjectSoulReadViewV1,
    SubjectSoulRetainedMaterialV1, SubjectSoulScopeManifestV1, SubjectSoulSourceRefV1,
    SubjectSoulSourceWithdrawalIntentV1, SubjectSoulVerifiedSnapshotV1,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::soul_store::keys::{
    subject_soul_scope_key, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::soul_store::read::{
    decode_value, has_live_source, SubjectSoulVerifiedStoreRead,
};
use crate::runtime::soul_store::read_snapshot::read_subject_soul_in_snapshot;
use crate::runtime::soul_store::write::{SubjectSoulStoreMutationPlan, SubjectSoulStorePostImage};
use crate::runtime::soul_store::{SoulStore, SubjectSoulStoreFailure};
use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::{
    is_relationship_protected_namespace, is_soul_protected_namespace,
    is_subject_authority_namespace,
};
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, Precondition, StoreEventScope, WriteBatch,
    WritePrivilege,
};
use crate::storage::MemoryStorage;

const WITHDRAWAL_STAGE: &str = "subject_soul_source_withdrawal";

fn closure_err(msg: impl Into<String>) -> Error {
    Error::config(WITHDRAWAL_STAGE, msg.into())
}

/// Merges JSON preconditions on `(namespace, key)`, deduplicating identical preconditions and
/// failing closed if two preconditions disagree on the same address.
pub(crate) fn merge_json_preconditions(
    target: &mut Vec<Precondition>,
    additions: impl IntoIterator<Item = Precondition>,
) -> Result<()> {
    fn json_addr(pre: &Precondition) -> Option<(&str, &str)> {
        match pre {
            Precondition::JsonAbsent { namespace, key }
            | Precondition::JsonExact { namespace, key, .. } => {
                Some((namespace.as_str(), key.as_str()))
            }
            _ => None,
        }
    }
    for addition in additions {
        if let Some((ns, key)) = json_addr(&addition) {
            if let Some(existing) = target.iter().find(|p| json_addr(p) == Some((ns, key))) {
                if existing != &addition {
                    return Err(closure_err(format!(
                        "conflicting JSON preconditions on ({ns}, {key})"
                    )));
                }
                continue;
            }
        }
        target.push(addition);
    }
    Ok(())
}

pub(crate) fn validate_evidence_source(
    value: &Value,
    expected: &GovernedEvidenceSourceRef,
) -> Result<()> {
    let document: GovernedEvidenceDocument = decode_value(value)?;
    if !document.permits_subject_cognition()
        || validate_governed_evidence_source_ref(&document, expected).is_err()
    {
        return Err(closure_err(
            "Soul evidence is unavailable or differs from its document owner",
        ));
    }
    Ok(())
}

pub(crate) struct StagedSourceWithdrawal {
    pub(crate) expected_state: SubjectSoulExpectedStateV1,
    pub(crate) intent_digest: String,
    pub(crate) post_head: Box<SubjectSoulLifecycleHeadV1>,
    pub(crate) post_manifest: Box<SubjectSoulScopeManifestV1>,
    pub(crate) snapshot: SubjectSoulVerifiedSnapshotV1,
    pub(crate) root_key: String,
    pub(crate) preconditions: Vec<Precondition>,
    pub(crate) mutations: Vec<Mutation>,
}

/// Plans atomic Soul head/manifest/layer deletions for withdrawing one or more live sources.
pub(crate) fn stage_source_withdrawal(
    owner: &SubjectSoulOwnerV1,
    current: &SubjectSoulVerifiedStoreRead,
    retained: &[SubjectSoulRetainedMaterialV1],
    intent: &SubjectSoulSourceWithdrawalIntentV1,
    recorded_at: u64,
) -> Result<Option<StagedSourceWithdrawal>> {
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
            .map_err(|err| closure_err(err.to_string()))?;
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
    let root_key =
        subject_soul_scope_key(&owner.memory_space_id, &owner.subject_id, &owner.soul_id)?;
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
        preconditions.push(Precondition::JsonExact {
            namespace: namespace.to_string(),
            key: root_key.clone(),
            expected: before.map_err(|e| closure_err(e.to_string()))?,
        });
        mutations.push(Mutation::PutJson {
            namespace: namespace.to_string(),
            key: root_key.clone(),
            value: after.map_err(|e| closure_err(e.to_string()))?,
        });
    }
    for address in delete_addresses {
        let prior = current
            .closure_documents
            .iter()
            .find(|((ns, k), _)| ns == &address.namespace && k == &address.physical_key)
            .map(|(_, v)| v.clone())
            .ok_or_else(|| closure_err("withdrawal manifest body disappeared"))?;
        preconditions.push(Precondition::JsonExact {
            namespace: address.namespace.clone(),
            key: address.physical_key.clone(),
            expected: prior,
        });
        mutations.push(Mutation::DeleteJson {
            namespace: address.namespace,
            key: address.physical_key,
        });
    }

    Ok(Some(StagedSourceWithdrawal {
        expected_state,
        intent_digest,
        post_head,
        post_manifest,
        snapshot,
        root_key,
        preconditions,
        mutations,
    }))
}

impl SoulStore {
    /// Plans an atomic composite Subject Soul source withdrawal paired with transcript/visual
    /// redaction or tombstone mutations. Returns `Ok(None)` if the Soul does not reference the
    /// withdrawn source(s).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn plan_source_withdrawal_mutation(
        &self,
        owner: &SubjectSoulOwnerV1,
        identity: MemoryMutationOperationIdentity,
        transaction_id: String,
        intent: &SubjectSoulSourceWithdrawalIntentV1,
        additional_preconditions: Vec<Precondition>,
        additional_mutations: Vec<Mutation>,
        recorded_at: u64,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<Option<SubjectSoulStoreMutationPlan>, SubjectSoulStoreFailure> {
        let read_req = SubjectSoulReadRequestV1 {
            target_subject_id: owner.subject_id.clone(),
            selector: SubjectSoulReadSelectorV1::Current,
            view: SubjectSoulReadViewV1::RuntimePrivate,
        };
        let current = self.read_verified_subject_soul(
            &owner.memory_space_id,
            &owner.soul_id,
            &read_req,
            runtime_budget,
        )?;
        let retained = current
            .retained_withdrawal_materials()
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let Some(mut staged) =
            stage_source_withdrawal(owner, &current, &retained, intent, recorded_at)
                .map_err(SubjectSoulStoreFailure::from_store)?
        else {
            return Ok(None);
        };

        let event = MemoryStoreEvent::new(
            format!("subject-soul-event:{}", identity.storage_key()),
            MemoryStoreEventKind::MemoryControl,
            StoreEventScope::system("subject_soul_source_withdrawal")
                .with_memory_space(owner.memory_space_id.clone())
                .with_subject(owner.subject_id.clone()),
            recorded_at,
        )
        .with_plane(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE)
        .with_record_key(staged.root_key.clone())
        .with_content_hash(staged.post_head.head_digest.clone())
        .with_payload("action", "source_withdrawal")
        .with_payload("source_review_required", "true");
        staged.mutations.push(Mutation::AppendEvent(event));

        let post_image = SubjectSoulStorePostImage {
            head: *staged.post_head,
            manifest: *staged.post_manifest,
            current_material: staged.snapshot.current_material,
            current_core: staged.snapshot.current_core,
            current_core_document: staged.snapshot.current_core_document,
            current_ledger: staged.snapshot.current_revision_ledger,
            current_ledger_document: staged.snapshot.current_revision_ledger_document,
        };

        let plan = SubjectSoulStoreMutationPlan::new(
            identity,
            transaction_id,
            &staged.intent_digest,
            staged.expected_state,
            post_image,
            WritePrivilege::SoulGovernance,
            staged.preconditions,
            staged.mutations,
            additional_preconditions,
            additional_mutations,
            recorded_at,
        )?;
        Ok(Some(plan))
    }

    /// Composite helper wrapping [`Self::plan_source_withdrawal_mutation`] and binding a
    /// [`bm_core::memory::MemoryMutationBusinessResult`] for transcript/visual withdrawal.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn plan_transcript_subject_soul_withdrawal(
        &self,
        owner: &SubjectSoulOwnerV1,
        identity: MemoryMutationOperationIdentity,
        transaction_id: String,
        intent: &SubjectSoulSourceWithdrawalIntentV1,
        additional_preconditions: Vec<Precondition>,
        additional_mutations: Vec<Mutation>,
        redacted_turns: u64,
        recorded_at: u64,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<Option<SubjectSoulStoreMutationPlan>, SubjectSoulStoreFailure> {
        let Some(mut plan) = self.plan_source_withdrawal_mutation(
            owner,
            identity,
            transaction_id,
            intent,
            additional_preconditions,
            additional_mutations,
            recorded_at,
            runtime_budget,
        )?
        else {
            return Ok(None);
        };
        plan.bind_visual_withdrawal_business_result(redacted_turns)?;
        Ok(Some(plan))
    }

    /// Convenience adapter for visual/transcript withdrawal callers passing `(before, after)`
    /// `TranscriptTurnRecord` pairs and optional withdrawn perception sources.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn plan_transcript_subject_soul_withdrawal_for_records(
        &self,
        owner: &SubjectSoulOwnerV1,
        identity: MemoryMutationOperationIdentity,
        operation_id: impl Into<String>,
        actor_subject_id: impl Into<String>,
        transaction_id: String,
        changed_records: &[(
            bm_core::memory::TranscriptTurnRecord,
            bm_core::memory::TranscriptTurnRecord,
        )],
        withdrawn_perception_sources: &[bm_core::memory::PerceptionEpisodeSourceRef],
        additional_preconditions: Vec<Precondition>,
        additional_mutations: Vec<Mutation>,
        recorded_at: u64,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<Option<SubjectSoulStoreMutationPlan>, SubjectSoulStoreFailure> {
        let mut sources = Vec::new();
        for (before, after) in changed_records {
            if before.permits_post_turn_learning() && !after.permits_post_turn_learning() {
                sources.push(
                    bm_core::memory::SubjectSoulSourceRefV1::from_transcript(before)
                        .map_err(SubjectSoulStoreFailure::contract)?,
                );
            }
        }
        for src in withdrawn_perception_sources {
            sources.push(bm_core::memory::SubjectSoulSourceRefV1::Perception(
                src.clone(),
            ));
        }
        if sources.is_empty() {
            return Ok(None);
        }
        let intent = SubjectSoulSourceWithdrawalIntentV1 {
            operation_id: operation_id.into(),
            actor_subject_id: actor_subject_id.into(),
            withdrawn_sources: sources,
        };
        let redacted_turns = u64::try_from(changed_records.len()).unwrap_or(u64::MAX);
        self.plan_transcript_subject_soul_withdrawal(
            owner,
            identity,
            transaction_id,
            &intent,
            additional_preconditions,
            additional_mutations,
            redacted_turns,
            recorded_at,
            runtime_budget,
        )
    }

    /// Evidence document withdrawal hook: appends Soul source withdrawal mutations into a
    /// governed evidence delete/update `WriteBatch`, elevating privilege to `SoulGovernance`
    /// only when a live Soul source is revoked, rejecting any pre-existing protected mutation,
    /// and ALWAYS pinning Soul head CAS (`Exact` or `Absent`) to eliminate TOCTOU races.
    pub(crate) fn append_evidence_withdrawal_to_batch(
        &self,
        owner: &SubjectSoulOwnerV1,
        operation_id: impl Into<String>,
        actor_subject_id: impl Into<String>,
        batch: &mut WriteBatch,
        recorded_at: u64,
        runtime_budget: &RuntimeBudgetReport,
    ) -> Result<bool> {
        runtime_budget
            .validate_for_admission(crate::runtime::scoped_adapters::current_unix_secs().max(1))?;
        let op_id = operation_id.into();
        let actor = actor_subject_id.into();
        self.storage.with_snapshot(|snap| {
            append_evidence_withdrawal_in_snapshot(
                &self.storage,
                snap,
                owner,
                op_id.as_str(),
                actor.as_str(),
                batch,
                recorded_at,
            )
        })
    }
}

/// Snapshot-native single-source evidence withdrawal hook shared by `SoulStore` and
/// `GovernedCommitCoordinator` so Soul head CAS and withdrawal run inside ONE snapshot.
pub(crate) fn append_evidence_withdrawal_in_snapshot(
    storage: &MemoryStorage,
    snap: &dyn StorageSnapshot,
    owner: &SubjectSoulOwnerV1,
    operation_id: impl Into<String>,
    actor_subject_id: impl Into<String>,
    batch: &mut WriteBatch,
    recorded_at: u64,
) -> Result<bool> {
    let mut changed: BTreeMap<&str, Option<&Value>> = BTreeMap::new();
    for mutation in &batch.mutations {
        match mutation {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE => {
                changed.insert(key.as_str(), Some(value));
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
                if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE =>
            {
                changed.insert(key.as_str(), None);
            }
            _ => {}
        }
    }
    if changed.is_empty() {
        return Ok(false);
    }

    let mut revoked_sources = Vec::new();
    let mut evidence_incarnation = None;
    let mut evidence_fences = Vec::new();
    for (&key, &after) in &changed {
        let before = snap.get_json(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, key)?;
        match before {
            Some(expected) => {
                evidence_fences.push(Precondition::JsonExact {
                    namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                    key: key.to_string(),
                    expected: expected.clone(),
                });
                if after == Some(&expected) {
                    continue;
                }
                let doc: GovernedEvidenceDocument = decode_value(&expected)?;
                if !doc.permits_subject_cognition() {
                    continue;
                }
                if doc.memory_space_id != owner.memory_space_id
                    || doc.mounted_subject_id != owner.subject_id
                    || doc.physical_key != key
                {
                    return Err(closure_err(
                        "evidence withdrawal has a different subject or address",
                    ));
                }
                if evidence_incarnation
                    .replace(doc.owner_incarnation)
                    .is_some_and(|n| n != doc.owner_incarnation)
                {
                    return Err(closure_err("evidence owners have different incarnations"));
                }
                revoked_sources.push(SubjectSoulSourceRefV1::Evidence(
                    governed_evidence_source_ref_from_document(&doc)?,
                ));
            }
            None => {
                evidence_fences.push(Precondition::JsonAbsent {
                    namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                    key: key.to_string(),
                });
            }
        }
    }
    merge_json_preconditions(&mut batch.preconditions, evidence_fences)?;
    if revoked_sources.is_empty() {
        return Ok(false);
    }

    let read_req = SubjectSoulReadRequestV1 {
        target_subject_id: owner.subject_id.clone(),
        selector: SubjectSoulReadSelectorV1::Current,
        view: SubjectSoulReadViewV1::OperatorSafe,
    };
    let current = read_subject_soul_in_snapshot(
        storage,
        snap,
        &owner.memory_space_id,
        &owner.soul_id,
        &read_req,
        None,
    )
    .map_err(SubjectSoulStoreFailure::into_store_error)?;
    let root_key =
        subject_soul_scope_key(&owner.memory_space_id, &owner.subject_id, &owner.soul_id)?;

    let expected_head = match &current.head {
        Some(head) => Precondition::JsonExact {
            namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
            key: root_key,
            expected: bm_core::compact_runtime::json::to_value(head)
                .map_err(|e| closure_err(e.to_string()))?,
        },
        None => Precondition::JsonAbsent {
            namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
            key: root_key,
        },
    };
    merge_json_preconditions(&mut batch.preconditions, [expected_head])?;

    let Some(manifest) = &current.manifest else {
        return Ok(false);
    };
    let retained = current.retained_withdrawal_materials()?;
    revoked_sources.retain(|source| has_live_source(manifest, &retained, source));
    if revoked_sources.is_empty() {
        return Ok(false);
    }
    let canonical_sources =
        merge_subject_soul_source_lineage_v1(owner, [revoked_sources.as_slice()])
            .map_err(|e| closure_err(e.to_string()))?;

    let intent = SubjectSoulSourceWithdrawalIntentV1 {
        operation_id: operation_id.into(),
        actor_subject_id: actor_subject_id.into(),
        withdrawn_sources: canonical_sources,
    };
    let Some(staged) = stage_source_withdrawal(owner, &current, &retained, &intent, recorded_at)?
    else {
        return Ok(false);
    };

    // Derived withdrawal privilege MUST NEVER authorize pre-existing caller protected writes.
    if batch.mutations.iter().any(|m| {
        matches!(
            m,
            Mutation::PutJson { namespace, .. }
                | Mutation::DeleteJson { namespace, .. }
                | Mutation::DeleteJsonIfPresent { namespace, .. }
                if is_soul_protected_namespace(namespace)
                    || is_relationship_protected_namespace(namespace)
                    || is_subject_authority_namespace(namespace)
        )
    }) {
        return Err(closure_err(
            "evidence withdrawal cannot authorize unrelated protected writes",
        ));
    }

    merge_json_preconditions(&mut batch.preconditions, staged.preconditions)?;
    batch.mutations.extend(staged.mutations);
    if batch.privilege == WritePrivilege::Standard {
        batch.privilege = WritePrivilege::SoulGovernance;
    }
    Ok(true)
}
