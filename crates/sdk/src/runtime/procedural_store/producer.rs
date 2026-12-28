//! Procedural producer binding control and single-receipt verified reads over `MemoryStorage`.
//!
//! Reuses `recall_store::procedural_semantic::read_verified_procedural_producer_in_snapshot`
//! as the single semantic owner for producer proof verification.

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    procedural_producer_control_intent_digest, MemoryMutationEffect,
    MemoryMutationOperationIdentity, MemoryMutationReceipt, PostTurnLearningEvidenceV3,
    ProceduralFeedbackAuthorityV2, ProceduralFeedbackScopeIndexV2, ProceduralProducerBindingV1,
    ProceduralProducerHeadV1, ProceduralProducerRevisionRefV1, ProceduralProducerScopeV1,
    ProceduralProducerSpecV1, ProceduralProducerStateV1, ProceduralReconciliationTriggerV1,
    ProceduralSubjectInitializationV1, ProceduralSubjectScopeV1, ProceduralSubjectValidityRootV1,
    MAX_PROCEDURAL_SUBJECT_SCOPES, MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::{Error, Result};

use crate::runtime::governance_store::digest::hash_mutations_and_preconditions;
use crate::runtime::recall_store::procedural_semantic::{
    read_verified_procedural_producer_in_snapshot, VerifiedProceduralProducer,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::types::{IdempotencySpec, Precondition, StoreEventScope, WriteBatch};
use crate::storage::MemoryStorage;

use super::experience::verify_json_preconditions_in_snapshot;
use super::feedback_common::{
    plan_subject_reconciliation_in_snapshot, read_scope_index_in_snapshot,
};
use super::source_dependents::append_source_dependents_in_snapshot;
use super::{
    decode, digest_serialized, encode, json_exact_or_absent, merge_preconditions_with_stage,
    put_json, PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE, PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
    PROCEDURAL_PRODUCER_HEAD_NAMESPACE, PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
};

const STAGE: &str = "procedural_producer_control";

pub(crate) fn read_verified_producer_in_snapshot(
    snap: &dyn StorageSnapshot,
    reference: &ProceduralProducerRevisionRefV1,
) -> Result<VerifiedProceduralProducer> {
    read_verified_procedural_producer_in_snapshot(reference, |namespace, key| {
        snap.get_json(namespace, key)?.ok_or_else(|| {
            Error::config(
                "procedural_producer_read",
                format!("missing producer closure record {namespace}/{key}"),
            )
        })
    })
}

#[allow(dead_code)]
pub(crate) fn read_current_verified_producer_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &ProceduralProducerScopeV1,
    binding_id: &str,
) -> Result<Option<VerifiedProceduralProducer>> {
    let stage = "procedural_producer_read";
    let binding_key = scope.binding_key_for(binding_id)?;
    let Some(value) = snap.get_json(PROCEDURAL_PRODUCER_HEAD_NAMESPACE, &binding_key)? else {
        return Ok(None);
    };
    let head: ProceduralProducerHeadV1 = decode(&value, stage)?;
    if !head.validate_contract() || head.binding_key != binding_key || head.scope != *scope {
        return Err(Error::config(
            stage,
            "producer authority head does not match requested scope",
        ));
    }
    let verified = read_verified_producer_in_snapshot(snap, &head.current)?;
    if verified.head.binding_key != binding_key
        || verified.head.scope != *scope
        || verified.current.spec.binding_id != binding_id
    {
        return Err(Error::config(
            stage,
            "verified producer authority drifted from requested binding",
        ));
    }
    Ok(Some(verified))
}

pub(crate) fn read_authorized_procedural_evidence_in_snapshot(
    snap: &dyn StorageSnapshot,
    evidence: &PostTurnLearningEvidenceV3,
    scope: &ProceduralProducerScopeV1,
) -> Result<VerifiedProceduralProducer> {
    let ProceduralFeedbackAuthorityV2::Producer {
        producer_revision, ..
    } = &evidence.authority
    else {
        return Err(Error::invalid_input(
            "procedural_producer_authority",
            "procedural application requires producer authority",
        ));
    };
    let verified = read_verified_producer_in_snapshot(snap, producer_revision)?;
    verified
        .historical
        .authorize_evidence_with_current(&verified.current, scope, evidence)
        .map_err(|_| {
            Error::conflict(
                "procedural_producer_authority",
                "current producer authority does not permit this evidence",
            )
        })?;
    Ok(verified)
}

fn read_replayed_binding_in_snapshot(
    snap: &dyn StorageSnapshot,
    operation_identity: &MemoryMutationOperationIdentity,
    intent: &str,
    material_key: &str,
    receipt: MemoryMutationReceipt,
) -> Result<(ProceduralProducerBindingV1, MemoryMutationReceipt, bool)> {
    receipt.validate_contract()?;
    receipt.business_result_digest()?;
    if receipt.identity != *operation_identity
        || receipt.intent_digest != intent
        || receipt.effect != MemoryMutationEffect::Changed
    {
        return Err(Error::conflict(
            STAGE,
            "producer operation idempotency conflict with existing receipt",
        ));
    }
    let value = snap
        .get_json(PROCEDURAL_PRODUCER_BINDING_NAMESPACE, material_key)?
        .ok_or_else(|| Error::config(STAGE, "producer receipt is missing its exact material"))?;
    let binding: ProceduralProducerBindingV1 = decode(&value, STAGE)?;
    if binding.operation_identity != *operation_identity
        || binding.control_intent_digest()? != intent
        || binding.updated_at != receipt.committed_at_unix_secs
    {
        return Err(Error::config(
            STAGE,
            "producer operation replay differs from its retained material",
        ));
    }
    read_verified_producer_in_snapshot(snap, &binding.revision_ref()?)?;
    Ok((binding, receipt, false))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn control_procedural_producer(
    storage: &MemoryStorage,
    scope: &StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    operation_identity: MemoryMutationOperationIdentity,
    spec: ProceduralProducerSpecV1,
    state: ProceduralProducerStateV1,
    expected: Option<ProceduralProducerRevisionRefV1>,
    now_secs: u64,
    source_preconditions: &[Precondition],
) -> Result<(ProceduralProducerBindingV1, MemoryMutationReceipt, bool)> {
    runtime_budget.validate_for_admission(super::current_unix_secs())?;
    if scope.memory_space_id != spec.scope.memory_space_id
        || scope.subject_id != spec.scope.mounted_subject_id
        || scope.channel != spec.scope.channel_id
        || scope.chat_id != spec.scope.chat_id
    {
        return Err(Error::invalid_input(
            STAGE,
            "producer control scope differs from the mounted scope",
        ));
    }
    let intent = procedural_producer_control_intent_digest(&spec, state, expected.as_ref())?;
    let binding_key = spec.binding_key()?;
    let revision = expected
        .as_ref()
        .map_or(Some(1), |reference| reference.revision.checked_add(1))
        .ok_or_else(|| Error::invalid_input(STAGE, "producer revision capacity is exhausted"))?;
    let material_key = format!("{binding_key}:{revision}");
    let receipt_storage_key = operation_identity.storage_key();
    let capacity = storage.capacity();

    enum ControlPlan {
        Replay(Box<ProceduralProducerBindingV1>, Box<MemoryMutationReceipt>),
        Commit {
            batch: WriteBatch,
            binding: Box<ProceduralProducerBindingV1>,
            receipt: Box<MemoryMutationReceipt>,
            queued_reconciliation: bool,
        },
    }

    let plan = storage.with_snapshot(|snap| {
        if let Some(existing_value) =
            snap.get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, &receipt_storage_key)?
        {
            let existing_receipt: MemoryMutationReceipt = decode(&existing_value, STAGE)?;
            let (binding, receipt, _) = read_replayed_binding_in_snapshot(
                snap,
                &operation_identity,
                &intent,
                &material_key,
                existing_receipt,
            )?;
            return Ok(ControlPlan::Replay(Box::new(binding), Box::new(receipt)));
        }

        let previous_head: Option<ProceduralProducerHeadV1> = snap
            .get_json(PROCEDURAL_PRODUCER_HEAD_NAMESPACE, &binding_key)?
            .map(|value| decode(&value, STAGE))
            .transpose()?;
        if previous_head.as_ref().map(|head| &head.current) != expected.as_ref() {
            return Err(Error::conflict(
                STAGE,
                "producer expected revision is not current",
            ));
        }
        let previous: Option<ProceduralProducerBindingV1> = expected
            .as_ref()
            .map(|reference| {
                snap.get_json(
                    PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
                    &reference.material_key(),
                )?
                .ok_or_else(|| {
                    Error::config(STAGE, "producer head is missing its current material")
                })
                .and_then(|value| decode(&value, STAGE))
            })
            .transpose()?;

        let binding = ProceduralProducerBindingV1::build(
            spec,
            state,
            operation_identity.clone(),
            now_secs,
            previous.as_ref(),
        )
        .map_err(|reason| {
            Error::invalid_input(STAGE, format!("producer transition rejected: {reason:?}"))
        })?;
        let head = ProceduralProducerHeadV1::advance(&binding, previous_head.as_ref()).map_err(
            |reason| Error::invalid_input(STAGE, format!("producer head rejected: {reason:?}")),
        )?;

        let scope_key = binding.spec.scope.scope_index_key()?;
        let previous_index = read_scope_index_in_snapshot(snap, &scope_key)?;
        if previous_head.is_some() && previous_index.is_none() {
            return Err(Error::config(STAGE, "producer scope root is missing"));
        }
        let mut index = match previous_index.clone() {
            Some(index) => index,
            None => ProceduralFeedbackScopeIndexV2::empty(&binding.spec.scope, now_secs)?,
        };
        index.bind_producer_head(&head, now_secs)?;

        let subject_scope = ProceduralSubjectScopeV1 {
            memory_space_id: binding.spec.scope.memory_space_id.clone(),
            mounted_subject_id: binding.spec.scope.mounted_subject_id.clone(),
        };
        let subject_key = subject_scope.root_key()?;
        let previous_root: Option<ProceduralSubjectValidityRootV1> = snap
            .get_json(PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, &subject_key)?
            .map(|value| decode(&value, STAGE))
            .transpose()?;
        let initialization_key = ProceduralSubjectInitializationV1::key(&subject_scope)?;
        let previous_initialization: Option<ProceduralSubjectInitializationV1> = snap
            .get_json(
                PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
                &initialization_key,
            )?
            .map(|value| decode(&value, STAGE))
            .transpose()?;
        if previous_root.is_some() != previous_initialization.is_some() {
            return Err(Error::config(
                STAGE,
                "subject root and initialization proof must both exist or both be absent",
            ));
        }
        if previous_index
            .as_ref()
            .is_some_and(|idx| !idx.producer_heads.is_empty())
            && previous_root.is_none()
        {
            return Err(Error::config(
                STAGE,
                "producer subject validity root is missing",
            ));
        }

        let mut subject_root = match &previous_root {
            Some(root) => {
                root.bind_scope(binding.spec.scope.clone(), MAX_PROCEDURAL_SUBJECT_SCOPES)?
            }
            None => ProceduralSubjectValidityRootV1::initialize(
                subject_scope,
                binding.spec.scope.clone(),
                MAX_PROCEDURAL_SUBJECT_SCOPES,
            )?,
        };
        let initialization = if previous_initialization.is_none() {
            Some(ProceduralSubjectInitializationV1::new(
                subject_root.scope.clone(),
                &binding,
            )?)
        } else {
            None
        };

        let mut mutations = vec![
            put_json(
                PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
                &material_key,
                encode(&binding, STAGE)?,
            ),
            put_json(
                PROCEDURAL_PRODUCER_HEAD_NAMESPACE,
                &binding_key,
                encode(&head, STAGE)?,
            ),
            put_json(
                PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                &scope_key,
                encode(&index, STAGE)?,
            ),
        ];
        let mut reconciliation_preconditions = Vec::new();
        if let Some(prev) = &previous {
            let (root, jobs, deps) = plan_subject_reconciliation_in_snapshot(
                snap,
                &subject_root,
                ProceduralReconciliationTriggerV1::ProducerControl {
                    operation: operation_identity.clone(),
                    before: prev.revision_ref()?,
                    after: binding.revision_ref()?,
                },
                now_secs,
            )?;
            subject_root = root;
            mutations.extend(jobs);
            reconciliation_preconditions = deps;
        }
        mutations.push(put_json(
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
            &subject_key,
            encode(&subject_root, STAGE)?,
        ));
        if let Some(material) = &initialization {
            mutations.push(put_json(
                PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
                &initialization_key,
                encode(material, STAGE)?,
            ));
        }

        let mut preconditions = vec![Precondition::JsonAbsent {
            namespace: PROCEDURAL_PRODUCER_BINDING_NAMESPACE.to_string(),
            key: material_key.clone(),
        }];
        merge_preconditions_with_stage(&mut preconditions, reconciliation_preconditions, STAGE)?;
        merge_preconditions_with_stage(
            &mut preconditions,
            source_preconditions.iter().cloned(),
            STAGE,
        )?;
        merge_preconditions_with_stage(
            &mut preconditions,
            [
                json_exact_or_absent(
                    PROCEDURAL_PRODUCER_HEAD_NAMESPACE,
                    &binding_key,
                    previous_head.as_ref(),
                    STAGE,
                )?,
                json_exact_or_absent(
                    PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
                    &initialization_key,
                    previous_initialization.as_ref(),
                    STAGE,
                )?,
                json_exact_or_absent(
                    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
                    &subject_key,
                    previous_root.as_ref(),
                    STAGE,
                )?,
                json_exact_or_absent(
                    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                    &scope_key,
                    previous_index.as_ref(),
                    STAGE,
                )?,
            ],
            STAGE,
        )?;

        let tx_id = digest_serialized(
            "procedural_producer_control_tx_v1",
            &(&operation_identity, &intent),
            STAGE,
        )?;
        let mut batch = WriteBatch::new(tx_id.clone());
        batch.preconditions = preconditions;
        batch.mutations = mutations;

        verify_json_preconditions_in_snapshot(snap, &batch.preconditions)?;
        append_source_dependents_in_snapshot(
            snap,
            scope,
            &mut batch,
            Some(&operation_identity),
            now_secs,
            capacity,
        )?;

        let effect_digest =
            hash_mutations_and_preconditions(&batch.mutations, &batch.preconditions, STAGE)?;
        let receipt = MemoryMutationReceipt::new(
            operation_identity.clone(),
            intent.clone(),
            effect_digest,
            tx_id,
            MemoryMutationEffect::Changed,
            batch.mutations.len(),
            now_secs,
        )?;
        receipt.validate_contract()?;
        receipt.business_result_digest()?;

        let quota = runtime_budget
            .retention_quota_report()
            .mutation_operation_receipts;
        batch.idempotency = Some(IdempotencySpec {
            receipt_storage_key: receipt_storage_key.clone(),
            intent_digest: intent.clone(),
            receipt: receipt.clone(),
            quota: Some(quota),
            max_receipts: None,
        });

        Ok(ControlPlan::Commit {
            batch,
            binding: Box::new(binding),
            receipt: Box::new(receipt),
            queued_reconciliation: previous.is_some(),
        })
    })?;

    match plan {
        ControlPlan::Replay(binding, receipt) => Ok((*binding, *receipt, false)),
        ControlPlan::Commit {
            batch,
            binding,
            receipt,
            queued_reconciliation,
        } => {
            let report = storage
                .commit(batch)
                .map_err(super::map_sqlite_busy_error)?;
            if let Some(replayed_receipt) = report.replayed_receipt {
                return storage.with_snapshot(|snap| {
                    read_replayed_binding_in_snapshot(
                        snap,
                        &operation_identity,
                        &intent,
                        &material_key,
                        replayed_receipt,
                    )
                });
            }
            Ok((*binding, *receipt, queued_reconciliation))
        }
    }
}
