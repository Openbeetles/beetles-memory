#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;

#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;

use std::collections::{BTreeMap, BTreeSet};

pub(crate) mod source_dependents;

use bm_core::memory::{
    GovernedMemoryOwnerPlane, MemoryMutationAuditRecord, MemoryMutationEffect,
    MemoryMutationOperationIdentity, MemoryMutationOperationKind, MemoryMutationReceipt,
    PostTurnGovernanceJob, PostTurnGovernanceJobRefV2, PostTurnGovernanceScopeIndexV4,
    ProceduralAppliedOwnerBindingV1, ProceduralFeedbackApplicationLedgerV3,
    ProceduralFeedbackErrorClassV1, ProceduralFeedbackJobRefV2, ProceduralFeedbackJobStatusV1,
    ProceduralFeedbackJobV2, ProceduralFeedbackReceiptV2, ProceduralFeedbackReconciliationCursorV1,
    ProceduralFeedbackScopeIndexV2, ProceduralSubjectInitializationV1, ProceduralSubjectScopeV1,
    ProceduralSubjectValidityRootV1, MAX_PROCEDURAL_FEEDBACK_ACTIVE_JOBS,
    MAX_PROCEDURAL_FEEDBACK_RECENT_TERMINAL_JOBS, MAX_PROCEDURAL_SUBJECT_SCOPES,
    PROCEDURAL_FEEDBACK_RECEIPT_SCHEMA_VERSION,
};

use bm_core::skills::{
    AgentToolExperienceOwnerHeadV3, AgentToolExperienceRetainedRevisionDigestV3,
    AgentToolExperienceRevisionMaterialV4,
};

use bm_core::{Error, Result};

use serde::Serialize;

use sha2::{Digest, Sha256};

use crate::{
    MemoryStoreEventKind, RuntimeBudgetReport, StoreEventScope, StoreJsonPrecondition,
    StoreMutation, StoreMutationBatch,
};

use super::post_turn_governance::{
    append_binding_reference_mutation, append_terminal_ref, GovernanceIntentEnsureOutcome,
};

use super::schema::{
    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE, PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
};

use super::transaction::BackendTransactionState;

use super::{StoreMutationOperationOutcome, StoreMutationOperationPlan, StorePlatform};

use bm_core::memory::{
    MAX_POST_TURN_GOVERNANCE_ACTIVE_JOBS, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
    POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
};

const PROCEDURAL_RETRY_BASE_SECS: u64 = 5;

const PROCEDURAL_RETRY_MAX_SECS: u64 = 300;

mod method_reconciliation;

mod discovery;

mod reconciliation;

pub(crate) use method_reconciliation::{
    preconditions as reconciliation_method_preconditions, reconciliation_retained_task_refs,
    reconciliation_withdrawn_task_refs,
};

pub(crate) mod runtime_skill_control;

pub(crate) mod transcript_control;

pub(crate) use reconciliation::{
    commit_reconciliation_page, replay_reconciliation_page, resume_reconciliation_capacity,
    ProceduralReconciliationAuthorization, ProceduralReconciliationCommit,
    ProceduralReconciliationPageAction, ProceduralReconciliationPageInput,
};

/// Ephemeral proof carried only by the existing governed transaction. Neither
/// variant is deserializable or a second durable permission registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProceduralMutationAuthorization {
    ProducerControl(Box<ProceduralProducerControlAuthorization>),
    Reconciliation(Box<reconciliation::ProceduralReconciliationAuthorization>),
}

impl ProceduralMutationAuthorization {
    pub(super) fn runtime_preimages(&self) -> Result<Vec<((String, String), serde_json::Value)>> {
        match self {
            Self::Reconciliation(authority) => authority.runtime_preimages(),
            Self::ProducerControl(_) => Ok(Vec::new()),
        }
    }

    pub(super) fn owns_runtime_change(
        &self,
        change: &bm_core::memory::ProceduralRuntimeSkillTransitionV1,
        current: &BTreeMap<(String, String), serde_json::Value>,
    ) -> bool {
        matches!(self, Self::Reconciliation(authority) if authority.owns_runtime_change(change, current))
    }

    pub(crate) fn permits_mutation(
        &self,
        mutation: &super::StoreEngineMutation,
        current: &BTreeMap<(String, String), serde_json::Value>,
    ) -> bool {
        match self {
            Self::ProducerControl(authority) => authority.permits_mutation(mutation, current),
            Self::Reconciliation(authority) => authority.permits_mutation(mutation, current),
        }
    }
}

pub(crate) struct VerifiedProceduralProducer {
    pub(crate) head: bm_core::memory::ProceduralProducerHeadV1,
    pub(crate) historical: bm_core::memory::ProceduralProducerBindingV1,
    pub(crate) current: bm_core::memory::ProceduralProducerBindingV1,
}

/// Bounded, known-key read of the current verified producer authority head and
/// binding for `(scope, binding_id)`. Returns `Ok(None)` when no producer has
/// been registered under that key yet; fails closed if the stored proof chain is
/// damaged or outside `scope`.
pub(crate) fn read_current_verified_procedural_producer(
    platform: &StorePlatform,
    scope: &bm_core::memory::ProceduralProducerScopeV1,
    binding_id: &str,
) -> Result<Option<VerifiedProceduralProducer>> {
    use super::schema::PROCEDURAL_PRODUCER_HEAD_NAMESPACE as HEAD;
    let stage = "procedural_producer_read";
    let binding_key = scope.binding_key_for(binding_id)?;
    let Some(doc) = platform
        .read_json_docs_by_keys(HEAD, &[binding_key.clone()])?
        .pop()
    else {
        return Ok(None);
    };
    let head: bm_core::memory::ProceduralProducerHeadV1 = decode(doc.value, stage)?;
    if !head.validate_contract() || head.binding_key != binding_key || head.scope != *scope {
        return Err(Error::config(
            stage,
            "producer authority head does not match requested scope",
        ));
    }
    let verified = read_verified_procedural_producer(platform, &head.current)?;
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

/// Bounded, known-key authority read. The resulting head must still be fenced
/// at transaction admission; a successful read is not a grant to write later.
pub(crate) fn read_verified_procedural_producer(
    platform: &StorePlatform,
    reference: &bm_core::memory::ProceduralProducerRevisionRefV1,
) -> Result<VerifiedProceduralProducer> {
    read_verified_procedural_producer_with(reference, |namespace, key| {
        platform
            .read_json_docs_by_keys(namespace, &[key.to_owned()])?
            .pop()
            .map(|document| document.value)
            .ok_or_else(|| {
                Error::config(
                    "procedural_producer_read",
                    "required producer authority root is missing",
                )
            })
    })
}

/// One exact producer proof for live planning, immutable reads and locked
/// transaction/open validation. The caller owns the bounded read snapshot.
pub(crate) fn read_verified_procedural_producer_with(
    reference: &bm_core::memory::ProceduralProducerRevisionRefV1,
    mut read: impl FnMut(&str, &str) -> Result<serde_json::Value>,
) -> Result<VerifiedProceduralProducer> {
    use super::schema::{
        PROCEDURAL_PRODUCER_BINDING_NAMESPACE as MATERIAL,
        PROCEDURAL_PRODUCER_HEAD_NAMESPACE as HEAD,
    };
    let stage = "procedural_producer_read";
    if !reference.validate_contract() {
        return Err(Error::invalid_input(stage, "invalid producer reference"));
    }
    let head: bm_core::memory::ProceduralProducerHeadV1 =
        decode(read(HEAD, &reference.binding_key)?, stage)?;
    if !head.validate_contract() || !head.retained_revisions.contains(reference) {
        return Err(Error::config(
            stage,
            "producer reference is not retained by its current head",
        ));
    }
    let materials = head
        .retained_revisions
        .iter()
        .map(|revision| {
            decode::<bm_core::memory::ProceduralProducerBindingV1>(
                read(MATERIAL, &revision.material_key())?,
                stage,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    if !head.validates_materials(&materials) {
        return Err(Error::config(stage, "producer history does not close"));
    }
    let root: ProceduralFeedbackScopeIndexV2 = decode(
        read(
            PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
            &head.scope.scope_index_key()?,
        )?,
        stage,
    )?;
    if root.validate().is_err() || !root.producer_heads.contains(&head.current) {
        return Err(Error::config(
            stage,
            "producer scope root does not bind its current head",
        ));
    }
    let subject_key = ProceduralSubjectScopeV1 {
        memory_space_id: head.scope.memory_space_id.clone(),
        mounted_subject_id: head.scope.mounted_subject_id.clone(),
    }
    .root_key()?;
    let subject_root: ProceduralSubjectValidityRootV1 = decode(
        read(PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, &subject_key)?,
        stage,
    )?;
    subject_root.validate(MAX_PROCEDURAL_SUBJECT_SCOPES)?;
    if subject_root.physical_key != subject_key
        || !subject_root.producer_scopes.contains(&head.scope)
    {
        return Err(Error::config(
            stage,
            "producer subject root does not bind its exact scope",
        ));
    }
    let initialization: ProceduralSubjectInitializationV1 = decode(
        read(
            PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
            &ProceduralSubjectInitializationV1::key(&subject_root.scope)?,
        )?,
        stage,
    )?;
    if initialization.scope != subject_root.scope {
        return Err(Error::config(stage, "subject initialization scope differs"));
    }
    let first: bm_core::memory::ProceduralProducerBindingV1 = decode(
        read(MATERIAL, &initialization.first_producer.material_key())?,
        stage,
    )?;
    initialization.validate_producer(&first)?;
    if !subject_root.producer_scopes.contains(&first.spec.scope) {
        return Err(Error::config(
            stage,
            "subject root lost its initialization scope",
        ));
    }
    let first_receipt_key = first.operation_identity.storage_key();
    validate_producer_operation_proof(
        &first,
        &decode(
            read(
                bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE,
                &first_receipt_key,
            )?,
            stage,
        )?,
        &decode(
            read(
                bm_core::memory::MEMORY_MUTATION_AUDIT_NAMESPACE,
                &first_receipt_key,
            )?,
            stage,
        )?,
    )?;
    for binding in &materials {
        let key = binding.operation_identity.storage_key();
        let receipt: MemoryMutationReceipt = decode(
            read(bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE, &key)?,
            stage,
        )?;
        let audit: MemoryMutationAuditRecord = decode(
            read(bm_core::memory::MEMORY_MUTATION_AUDIT_NAMESPACE, &key)?,
            stage,
        )?;
        validate_producer_operation_proof(binding, &receipt, &audit)?;
    }
    let historical = materials
        .iter()
        .find(|binding| binding.revision == reference.revision)
        .cloned()
        .ok_or_else(|| Error::config(stage, "producer historical material is missing"))?;
    let current = materials
        .last()
        .cloned()
        .ok_or_else(|| Error::config(stage, "producer current material is missing"))?;
    Ok(VerifiedProceduralProducer {
        head,
        historical,
        current,
    })
}

fn validate_producer_operation_proof(
    binding: &bm_core::memory::ProceduralProducerBindingV1,
    receipt: &MemoryMutationReceipt,
    audit: &MemoryMutationAuditRecord,
) -> Result<()> {
    validate_learning_mutation_proof(receipt, audit, "procedural_producer_operation")?;
    if receipt.identity != binding.operation_identity
        || receipt.intent_digest != binding.control_intent_digest()?
        || receipt.effect != MemoryMutationEffect::Changed
        || receipt.committed_at_unix_secs != binding.updated_at
    {
        return Err(Error::config(
            "procedural_producer_operation",
            "producer revision and authoritative operation proof diverged",
        ));
    }
    Ok(())
}

pub(crate) fn validate_learning_mutation_proof(
    receipt: &MemoryMutationReceipt,
    audit: &MemoryMutationAuditRecord,
    stage: &'static str,
) -> Result<()> {
    receipt.validate_contract()?;
    audit.validate_contract()?;
    if audit.identity != receipt.identity
        || audit.intent_digest != receipt.intent_digest
        || audit.effect_plan_digest != receipt.effect_plan_digest
        || audit.effect != receipt.effect
        || audit.transaction_id != receipt.transaction_id
        || audit.changed_count != receipt.changed_count
        || audit.audit_record_id != receipt.audit_record_id
        || audit.actor_subject_id != receipt.identity.actor_subject_id()
        || audit.committed_at_unix_secs != receipt.committed_at_unix_secs
    {
        return Err(Error::config(
            stage,
            "learning mutation receipt and authoritative audit diverged",
        ));
    }
    Ok(())
}

fn reconciliation_block_reason(
    job: &ProceduralFeedbackJobV2,
) -> bm_core::memory::ProceduralReconciliationBlockV1 {
    use bm_core::memory::ProceduralReconciliationBlockV1 as Block;
    match job.last_error_class {
        Some(ProceduralFeedbackErrorClassV1::BudgetExceeded) => Block::Capacity,
        Some(
            ProceduralFeedbackErrorClassV1::EvidenceUnavailable
            | ProceduralFeedbackErrorClassV1::RegistryUnavailable,
        ) => Block::SourceUnavailable,
        _ => Block::RepairRequired,
    }
}

/// One exact current root/job closure for Store admission and immutable status
/// reads. Discovering a job never grants permission to resume it.
pub(crate) fn validate_subject_reconciliation_job(
    root: &bm_core::memory::ProceduralSubjectValidityRootV1,
    job: &ProceduralFeedbackJobV2,
) -> Result<()> {
    use bm_core::memory::{ProceduralLearningWorkV1, ProceduralSubjectValidityStateV1 as State};
    let stage = "procedural_reconciliation_status";
    let invalid = || Error::config(stage, "subject validity and exact durable job differ");
    job.validate()?;
    let ProceduralLearningWorkV1::Reconcile { source } = &job.work else {
        return Err(invalid());
    };
    let reference = source.reference()?;
    if source.scope != root.scope
        || job.discovery_root_key != root.physical_key
        || reference.target_epoch != root.validity_epoch
        || !root.retained_work.contains(&reference)
    {
        return Err(invalid());
    }
    let closes = match (&root.state, &job.receipt) {
        (
            State::Ready {
                completion: Some(completion),
            },
            Some(bm_core::memory::ProceduralLearningReceiptV1::Reconcile { receipt }),
        ) => {
            job.status == ProceduralFeedbackJobStatusV1::Succeeded
                && completion.work == reference
                && completion.receipt_digest == receipt.canonical_digest()?
        }
        (State::Reconciling { work }, None) => work == &reference && job.status.is_active(),
        (State::Blocked { work, reason }, None) => {
            work == &reference
                && matches!(
                    job.status,
                    ProceduralFeedbackJobStatusV1::RepairRequired
                        | ProceduralFeedbackJobStatusV1::DeadLetter
                        | ProceduralFeedbackJobStatusV1::BlockedCapacity
                )
                && *reason == reconciliation_block_reason(job)
        }
        _ => false,
    };
    if !closes {
        return Err(invalid());
    }
    Ok(())
}

pub(crate) fn validate_reconciliation_checkpoint_commitment(
    job: &ProceduralFeedbackJobV2,
    receipt: &MemoryMutationReceipt,
) -> Result<()> {
    let stage = "procedural_reconciliation_checkpoint_proof";
    job.validate()?;
    let (Some(checkpoint), Some(authority)) = (&job.checkpoint, &job.checkpoint_authority) else {
        return Err(Error::config(
            stage,
            "persisted page has no exact authority",
        ));
    };
    receipt.validate_contract()?;
    if receipt.identity != authority.operation
        || receipt.intent_digest != authority.intent_digest(checkpoint)?
        || receipt.effect != MemoryMutationEffect::Changed
        || receipt.committed_at_unix_secs != checkpoint.updated_at
    {
        return Err(Error::config(
            stage,
            "checkpoint differs from its immutable page commitment",
        ));
    }
    Ok(())
}

pub(crate) fn validate_reconciliation_checkpoint_in_state(
    job: &ProceduralFeedbackJobV2,
    state: &BackendTransactionState,
) -> Result<()> {
    verify_reconciliation_checkpoint(job, |ns, key| {
        Ok(state.json.get(&(ns.into(), key.into())).cloned())
    })
}

fn verify_reconciliation_checkpoint(
    job: &ProceduralFeedbackJobV2,
    mut read: impl FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<()> {
    let stage = "procedural_reconciliation_checkpoint_proof";
    job.validate()?;
    let Some(authority) = &job.checkpoint_authority else {
        return Ok(());
    };
    let key = authority.operation.storage_key();
    let receipt: MemoryMutationReceipt = decode(
        read(bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE, &key)?
            .ok_or_else(|| Error::config(stage, "checkpoint mutation receipt is missing"))?,
        stage,
    )?;
    let audit: MemoryMutationAuditRecord = decode(
        read(bm_core::memory::MEMORY_MUTATION_AUDIT_NAMESPACE, &key)?
            .ok_or_else(|| Error::config(stage, "checkpoint authoritative audit is missing"))?,
        stage,
    )?;
    validate_learning_mutation_proof(&receipt, &audit, stage)?;
    validate_reconciliation_checkpoint_commitment(job, &receipt)?;
    if let bm_core::memory::ProceduralLearningWorkV1::Reconcile { source } = &job.work {
        let root: ProceduralSubjectValidityRootV1 = decode(
            read(
                PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
                &source.scope.root_key()?,
            )?
            .ok_or_else(|| Error::config(stage, "checkpoint subject root missing"))?,
            stage,
        )?;
        // Historical pages retain their receipt proof. New epochs own current
        // source invalidation; they must not make old receipts look corrupt.
        if root.validity_epoch == source.target_epoch {
            if let Some(checkpoint) = &job.checkpoint {
                method_reconciliation::validate_checkpoint(
                    &source.scope,
                    checkpoint,
                    |namespace, key| {
                        read(namespace, key)?.ok_or_else(|| {
                            Error::config(
                                stage,
                                format!("method checkpoint dependency missing: {namespace}/{key}"),
                            )
                        })
                    },
                )?;
            }
        }
    }
    Ok(())
}

/// Validate retained completion, not only the root's most recent epoch. The
/// immutable checkpoint describes its own commit; later live manifests may grow.
pub(crate) fn validate_reconciliation_completion(
    job: &ProceduralFeedbackJobV2,
    mutation: &MemoryMutationReceipt,
    audit: &MemoryMutationAuditRecord,
) -> Result<()> {
    use bm_core::memory::{ProceduralLearningReceiptV1, ProceduralLearningWorkV1};
    let stage = "procedural_reconciliation_completion";
    job.validate()?;
    validate_learning_mutation_proof(mutation, audit, stage)?;
    let (
        ProceduralLearningWorkV1::Reconcile { source },
        Some(ProceduralLearningReceiptV1::Reconcile { receipt }),
        Some(checkpoint),
    ) = (&job.work, &job.receipt, &job.checkpoint)
    else {
        return Err(Error::config(
            stage,
            "reconciliation completion lacks exact durable proof",
        ));
    };
    let identity = MemoryMutationOperationIdentity::new(
        &receipt.operation_id,
        &source.scope.memory_space_id,
        &source.scope.mounted_subject_id,
        mutation.identity.actor_subject_id(),
        MemoryMutationOperationKind::ProceduralLearning,
    )?;
    if job.status != ProceduralFeedbackJobStatusV1::Succeeded
        || mutation.identity != identity
        || mutation.identity.storage_key() != receipt.mutation_receipt_key
        || mutation.intent_digest != receipt.plan_digest
        || mutation.transaction_id != receipt.transaction_id
        || mutation.effect != MemoryMutationEffect::Changed
        || mutation.committed_at_unix_secs != receipt.completed_at
        || job.terminal_at != Some(receipt.completed_at)
        || checkpoint.content_digest != receipt.checkpoint_digest
        || checkpoint.canonical_digest()? != receipt.checkpoint_digest
        || receipt.work != source.reference()?
        || receipt.post_image_digest
            != digest_serialized(
                "procedural_reconciliation_post_image_v1",
                &(&checkpoint.content_digest, &checkpoint.current_manifests),
                stage,
            )?
    {
        return Err(Error::config(
            stage,
            "reconciliation checkpoint differs from its authoritative mutation",
        ));
    }
    Ok(())
}

pub(crate) fn validate_feedback_application_completion(
    job: &ProceduralFeedbackJobV2,
    ledger: &ProceduralFeedbackApplicationLedgerV3,
    mutation: &MemoryMutationReceipt,
    audit: &MemoryMutationAuditRecord,
) -> Result<()> {
    let stage = "procedural_feedback_application_completion";
    job.validate()?;
    ledger.validate()?;
    validate_learning_mutation_proof(mutation, audit, stage)?;
    let source = job.feedback_source()?;
    let receipt = job
        .receipt
        .as_ref()
        .ok_or_else(|| Error::config(stage, "feedback receipt is missing"))?
        .feedback()?;
    let identity = MemoryMutationOperationIdentity::new(
        &receipt.operation_id,
        &ledger.identity.memory_space_id,
        &ledger.identity.mounted_subject_id,
        mutation.identity.actor_subject_id(),
        MemoryMutationOperationKind::ProceduralLearning,
    )?;
    if job.status != ProceduralFeedbackJobStatusV1::Succeeded
        || ledger.job_id != job.job_id
        || ledger.identity != source.identity
        || ledger.learning_evidence_digest != source.learning_evidence_digest
        || mutation.identity != identity
        || mutation.identity.storage_key() != receipt.mutation_receipt_key
        || mutation.intent_digest != receipt.plan_digest
        || mutation.transaction_id != receipt.transaction_id
        || mutation.committed_at_unix_secs != receipt.completed_at
        || ledger.completed_at != receipt.completed_at
        || usize::try_from(receipt.changed_count).ok() != Some(ledger.applied_owner_bindings.len())
        || receipt.post_image_digest
            != digest_serialized(
                "procedural_feedback_post_image_digest_v1",
                &(
                    &ledger.application_digest,
                    &receipt.plan_digest,
                    ProceduralFeedbackJobStatusV1::Succeeded,
                ),
                stage,
            )?
    {
        return Err(Error::config(
            stage,
            "feedback application differs from its authoritative mutation",
        ));
    }
    Ok(())
}

pub(crate) fn read_authorized_procedural_evidence(
    platform: &StorePlatform,
    evidence: &bm_core::memory::PostTurnLearningEvidenceV3,
    scope: &bm_core::memory::ProceduralProducerScopeV1,
) -> Result<VerifiedProceduralProducer> {
    let bm_core::memory::ProceduralFeedbackAuthorityV2::Producer {
        producer_revision, ..
    } = &evidence.authority
    else {
        return Err(Error::invalid_input(
            "procedural_producer_authority",
            "procedural application requires producer authority",
        ));
    };
    let verified = read_verified_procedural_producer(platform, producer_revision)?;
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

/// Not a wire authority. Only this owner can construct the exact revision proof
/// after preparing an operation-aware producer-control transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProceduralProducerControlAuthorization {
    binding: bm_core::memory::ProceduralProducerBindingV1,
    subject_root: ProceduralSubjectValidityRootV1,
    initialization: Option<ProceduralSubjectInitializationV1>,
}

impl ProceduralProducerControlAuthorization {
    pub(crate) fn permits_mutation(
        &self,
        mutation: &super::StoreEngineMutation,
        current: &BTreeMap<(String, String), serde_json::Value>,
    ) -> bool {
        use super::schema::{
            PROCEDURAL_PRODUCER_BINDING_NAMESPACE as MATERIAL,
            PROCEDURAL_PRODUCER_HEAD_NAMESPACE as HEAD,
        };
        let super::StoreEngineMutation::PutJson {
            namespace,
            key,
            value,
        } = mutation
        else {
            return false;
        };
        let Ok(reference) = self.binding.revision_ref() else {
            return false;
        };
        match namespace.as_str() {
            MATERIAL => {
                key == &reference.material_key()
                    && !current.contains_key(&(namespace.clone(), key.clone()))
                    && bm_core::compact_runtime::json::from_value_ref::<
                        bm_core::memory::ProceduralProducerBindingV1,
                    >(&value)
                    .is_ok_and(|binding| binding == self.binding)
            }
            HEAD => {
                key == &reference.binding_key
                    && bm_core::compact_runtime::json::from_value_ref::<
                        bm_core::memory::ProceduralProducerHeadV1,
                    >(&value)
                    .is_ok_and(|head| {
                        head.validate_contract()
                            && head.current == reference
                            && head.scope == self.binding.spec.scope
                    })
            }
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE => {
                key == &self.subject_root.physical_key
                    && bm_core::compact_runtime::json::from_value_ref::<
                        ProceduralSubjectValidityRootV1,
                    >(&value)
                    .is_ok_and(|root| root == self.subject_root)
            }
            PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE => {
                !current.contains_key(&(namespace.clone(), key.clone()))
                    && self.initialization.as_ref().is_some_and(|material| {
                        key == &material.physical_key
                            && bm_core::compact_runtime::json::from_value_ref::<
                                ProceduralSubjectInitializationV1,
                            >(&value)
                            .is_ok_and(|value| value == *material)
                    })
            }
            _ => false,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn control_procedural_producer(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    operation_identity: MemoryMutationOperationIdentity,
    spec: bm_core::memory::ProceduralProducerSpecV1,
    state: bm_core::memory::ProceduralProducerStateV1,
    expected: Option<bm_core::memory::ProceduralProducerRevisionRefV1>,
    now: u64,
    source_preconditions: &[StoreJsonPrecondition],
) -> Result<(
    bm_core::memory::ProceduralProducerBindingV1,
    MemoryMutationReceipt,
    bool,
)> {
    use super::schema::{
        PROCEDURAL_PRODUCER_BINDING_NAMESPACE as MATERIAL,
        PROCEDURAL_PRODUCER_HEAD_NAMESPACE as HEAD,
    };
    use bm_core::memory::{
        ProceduralProducerBindingV1 as Binding, ProceduralProducerHeadV1 as Head,
    };
    let stage = "procedural_producer_control";
    if scope.memory_space_id != spec.scope.memory_space_id
        || scope.subject_id != spec.scope.mounted_subject_id
        || scope.channel != spec.scope.channel_id
        || scope.chat_id != spec.scope.chat_id
    {
        return Err(Error::invalid_input(
            stage,
            "producer control scope differs from the mounted scope",
        ));
    }
    let intent = bm_core::memory::procedural_producer_control_intent_digest(
        &spec,
        state,
        expected.as_ref(),
    )?;
    let binding_key = spec.binding_key()?;
    let revision = expected
        .as_ref()
        .map_or(Some(1), |reference| reference.revision.checked_add(1))
        .ok_or_else(|| Error::invalid_input(stage, "producer revision capacity is exhausted"))?;
    let material_key = format!("{binding_key}:{revision}");
    let read_committed =
        |receipt: MemoryMutationReceipt| -> Result<(Binding, MemoryMutationReceipt, bool)> {
            let doc = platform
                .read_json_docs_by_keys(MATERIAL, std::slice::from_ref(&material_key))?
                .pop()
                .ok_or_else(|| {
                    Error::config(stage, "producer receipt is missing its exact material")
                })?;
            let binding: Binding = decode(doc.value, stage)?;
            if binding.operation_identity != operation_identity
                || binding.control_intent_digest()? != intent
                || binding.updated_at != receipt.committed_at_unix_secs
            {
                return Err(Error::config(
                    stage,
                    "producer operation replay differs from its retained material",
                ));
            }
            read_verified_procedural_producer(platform, &binding.revision_ref()?)?;
            Ok((binding, receipt, false))
        };
    if let Some(receipt) = platform.preflight_memory_mutation_operation(
        &super::StoreMutationOperationPreflight::new(operation_identity.clone(), intent.clone())?,
    )? {
        return read_committed(receipt);
    }
    let previous_head: Option<Head> = platform
        .read_json_docs_by_keys(HEAD, std::slice::from_ref(&binding_key))?
        .pop()
        .map(|doc| decode(doc.value, stage))
        .transpose()?;
    if previous_head.as_ref().map(|head| &head.current) != expected.as_ref() {
        return Err(Error::conflict(
            stage,
            "producer expected revision is not current",
        ));
    }
    let previous: Option<Binding> = expected
        .as_ref()
        .map(|reference| {
            platform
                .read_json_docs_by_keys(MATERIAL, &[reference.material_key()])?
                .pop()
                .ok_or_else(|| {
                    Error::config(stage, "producer head is missing its current material")
                })
                .and_then(|doc| decode(doc.value, stage))
        })
        .transpose()?;
    let binding = Binding::build(
        spec,
        state,
        operation_identity.clone(),
        now,
        previous.as_ref(),
    )
    .map_err(|reason| {
        Error::invalid_input(stage, format!("producer transition rejected: {reason:?}"))
    })?;
    let head = Head::advance(&binding, previous_head.as_ref()).map_err(|reason| {
        Error::invalid_input(stage, format!("producer head rejected: {reason:?}"))
    })?;
    let scope_key = binding.spec.scope.scope_index_key()?;
    let previous_index = read_scope_index(platform, &scope_key)?;
    if previous_head.is_some() && previous_index.is_none() {
        return Err(Error::config(stage, "producer scope root is missing"));
    }
    let mut index = match previous_index.clone() {
        Some(index) => index,
        None => ProceduralFeedbackScopeIndexV2::empty(&binding.spec.scope, now)?,
    };
    index.bind_producer_head(&head, now)?;
    let subject_scope = ProceduralSubjectScopeV1 {
        memory_space_id: binding.spec.scope.memory_space_id.clone(),
        mounted_subject_id: binding.spec.scope.mounted_subject_id.clone(),
    };
    let subject_key = subject_scope.root_key()?;
    let previous_root: Option<ProceduralSubjectValidityRootV1> = platform
        .read_json_docs_by_keys(
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
            std::slice::from_ref(&subject_key),
        )?
        .pop()
        .map(|doc| decode(doc.value, stage))
        .transpose()?;
    let initialization_key = ProceduralSubjectInitializationV1::key(&subject_scope)?;
    let previous_initialization: Option<ProceduralSubjectInitializationV1> = platform
        .read_json_docs_by_keys(
            PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
            std::slice::from_ref(&initialization_key),
        )?
        .pop()
        .map(|doc| decode(doc.value, stage))
        .transpose()?;
    if previous_root.is_some() != previous_initialization.is_some() {
        return Err(Error::config(
            stage,
            "subject root and initialization proof must both exist or both be absent",
        ));
    }
    if previous_index
        .as_ref()
        .is_some_and(|index| !index.producer_heads.is_empty())
        && previous_root.is_none()
    {
        return Err(Error::config(
            stage,
            "producer subject validity root is missing",
        ));
    }
    let mut subject_root = match &previous_root {
        Some(root) => root.bind_scope(binding.spec.scope.clone(), MAX_PROCEDURAL_SUBJECT_SCOPES)?,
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
        put_json(MATERIAL, &material_key, encode(&binding, stage)?),
        put_json(HEAD, &binding_key, encode(&head, stage)?),
        put_json(
            PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
            &scope_key,
            encode(&index, stage)?,
        ),
    ];
    let mut reconciliation_preconditions = Vec::new();
    if let Some(previous) = &previous {
        let (root, jobs, dependencies) = plan_subject_reconciliation(
            platform,
            &subject_root,
            bm_core::memory::ProceduralReconciliationTriggerV1::ProducerControl {
                operation: operation_identity.clone(),
                before: previous.revision_ref()?,
                after: binding.revision_ref()?,
            },
            now,
        )?;
        subject_root = root;
        mutations.extend(jobs);
        reconciliation_preconditions = dependencies;
    }
    mutations.push(put_json(
        PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
        &subject_key,
        encode(&subject_root, stage)?,
    ));
    if let Some(material) = &initialization {
        mutations.push(put_json(
            PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
            &initialization_key,
            encode(material, stage)?,
        ));
    }
    let mut preconditions = vec![StoreJsonPrecondition::Absent {
        namespace: MATERIAL.into(),
        key: material_key.clone(),
    }];
    preconditions.extend(reconciliation_preconditions);
    preconditions.extend_from_slice(source_preconditions);
    for (namespace, key, value) in [
        (
            HEAD,
            &binding_key,
            previous_head
                .as_ref()
                .map(|head| encode(head, stage))
                .transpose()?,
        ),
        (
            PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
            &initialization_key,
            previous_initialization
                .as_ref()
                .map(|material| encode(material, stage))
                .transpose()?,
        ),
        (
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
            &subject_key,
            previous_root
                .as_ref()
                .map(|root| encode(root, stage))
                .transpose()?,
        ),
        (
            PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
            &scope_key,
            previous_index
                .as_ref()
                .map(|index| encode(index, stage))
                .transpose()?,
        ),
    ] {
        preconditions.push(match value {
            Some(value) => StoreJsonPrecondition::Exact {
                namespace: namespace.into(),
                key: key.clone(),
                value,
            },
            None => StoreJsonPrecondition::Absent {
                namespace: namespace.into(),
                key: key.clone(),
            },
        });
    }
    let operation = StoreMutationOperationPlan::new(
        operation_identity.clone(),
        intent.clone(),
        MemoryMutationEffect::Changed,
        mutations.len(),
        operation_identity.actor_subject_id(),
        now,
    )?
    .authorize_procedural_producer(ProceduralProducerControlAuthorization {
        binding: binding.clone(),
        subject_root,
        initialization,
    });
    let batch = StoreMutationBatch {
        transaction_id: operation.transaction_id().to_owned(),
        operation: "post_turn.producer.control".into(),
        scope,
        mutations,
    };
    match platform.commit_memory_mutation_operation_with_runtime_budget(
        batch,
        &preconditions,
        operation,
        runtime_budget,
    )? {
        StoreMutationOperationOutcome::Committed { receipt, .. } => {
            Ok((binding, receipt, previous.is_some()))
        }
        StoreMutationOperationOutcome::Replayed { receipt } => read_committed(receipt),
    }
}

/// Plans the single lane's new causal work and supersedes its previous lease.
/// The caller MUST include the returned root with its own source mutation and
/// exact root CAS; this function performs no writes or asynchronous side effect.
pub(super) fn plan_subject_reconciliation(
    platform: &StorePlatform,
    before: &ProceduralSubjectValidityRootV1,
    trigger: bm_core::memory::ProceduralReconciliationTriggerV1,
    now: u64,
) -> Result<(
    ProceduralSubjectValidityRootV1,
    Vec<StoreMutation>,
    Vec<StoreJsonPrecondition>,
)> {
    use bm_core::memory::{ProceduralLearningWorkV1, ProceduralReconciliationWorkV1};
    let stage = "procedural_reconciliation_intent";
    before.validate(MAX_PROCEDURAL_SUBJECT_SCOPES)?;
    let work = ProceduralReconciliationWorkV1 {
        scope: before.scope.clone(),
        target_epoch: checked_increment(before.validity_epoch, stage, "validity epoch overflow")?,
        trigger,
    };
    let job = ProceduralFeedbackJobV2::pending_work(
        ProceduralLearningWorkV1::Reconcile {
            source: work.clone(),
        },
        5,
        now,
    )?;
    let after = before.begin(&work, MAX_PROCEDURAL_SUBJECT_SCOPES)?;
    let mut mutations = vec![put_json(
        PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
        &job.job_id,
        encode(&job, stage)?,
    )];
    let mut preconditions = vec![StoreJsonPrecondition::Absent {
        namespace: PROCEDURAL_FEEDBACK_JOB_NAMESPACE.into(),
        key: job.job_id.clone(),
    }];
    if let Some(previous) = before.retained_work.last() {
        let previous_job = read_job(platform, &previous.job_id)?
            .ok_or_else(|| Error::config(stage, "previous reconciliation job is missing"))?;
        if previous_job.work.identity()? != (previous.job_id.clone(), before.physical_key.clone()) {
            return Err(Error::config(
                stage,
                "previous reconciliation job differs from its retained identity",
            ));
        }
        preconditions.push(exact(
            PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
            &previous.job_id,
            &previous_job,
            stage,
        )?);
        if !previous_job.status.is_terminal() {
            let mut cancelled = previous_job.clone();
            cancelled.status = ProceduralFeedbackJobStatusV1::Cancelled;
            cancelled.state_revision =
                checked_increment(cancelled.state_revision, stage, "job revision overflow")?;
            cancelled.next_attempt_at = None;
            cancelled.lease_owner = None;
            cancelled.lease_until = None;
            cancelled.last_error_class = None;
            cancelled.updated_at = now;
            cancelled.terminal_at = Some(now);
            cancelled.validate()?;
            mutations.push(put_json(
                PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                &cancelled.job_id,
                encode(&cancelled, stage)?,
            ));
        }
    }
    Ok((after, mutations, preconditions))
}

/// One known-key dependency owner for mutation admission and scoped reads.
pub(crate) struct ProceduralDependencyNode {
    pub(crate) subject_scope: Option<ProceduralSubjectScopeV1>,
    pub(crate) addresses: Vec<(String, String)>,
}

/// Pure typed edges shared by actual-source discovery and transaction planning.
/// This routine performs no reads and cannot treat a proposed image as authority.
pub(crate) fn procedural_dependency_node(
    namespace: &str,
    value: &serde_json::Value,
    expand_source_dependents: bool,
) -> Result<ProceduralDependencyNode> {
    use super::schema::{
        AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE, RUNTIME_SKILL_RECORD_NAMESPACE,
    };
    use bm_core::skills::{
        agent_tool_experience_head_key, agent_tool_experience_scope_manifest_key,
        AgentToolExperienceOwningScopeV1, AgentToolExperienceScopeManifestV1,
    };
    let stage = "procedural_transaction_dependency_read_set";
    let mut addresses = producer_dependency_addresses(namespace, value)?;
    addresses.extend(super::post_turn_governance::method_source_dependencies(
        namespace, value,
    )?);
    addresses.extend(source_dependents::dependencies(
        namespace,
        value,
        expand_source_dependents,
    )?);
    let mut subject_scope = None;
    match namespace {
        PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE => {
            let root: ProceduralSubjectValidityRootV1 = decode(value.clone(), stage)?;
            subject_scope = Some(root.scope);
        }
        PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE => {
            let initialization: ProceduralSubjectInitializationV1 = decode(value.clone(), stage)?;
            subject_scope = Some(initialization.scope);
        }
        super::schema::PROCEDURAL_PRODUCER_HEAD_NAMESPACE => {
            let head: bm_core::memory::ProceduralProducerHeadV1 = decode(value.clone(), stage)?;
            subject_scope = Some(ProceduralSubjectScopeV1 {
                memory_space_id: head.scope.memory_space_id,
                mounted_subject_id: head.scope.mounted_subject_id,
            });
        }
        super::schema::PROCEDURAL_PRODUCER_BINDING_NAMESPACE => {
            let producer: bm_core::memory::ProceduralProducerBindingV1 =
                decode(value.clone(), stage)?;
            subject_scope = Some(ProceduralSubjectScopeV1 {
                memory_space_id: producer.spec.scope.memory_space_id,
                mounted_subject_id: producer.spec.scope.mounted_subject_id,
            });
        }
        RUNTIME_SKILL_RECORD_NAMESPACE => {
            let owner: bm_core::skills::RuntimeSkillOwnerRecord = decode(value.clone(), stage)?;
            if let bm_core::skills::RuntimeSkillOwningScope::Subject { mounted_subject_id } =
                &owner.owning_scope
            {
                subject_scope = Some(ProceduralSubjectScopeV1 {
                    memory_space_id: owner.memory_space_id.clone(),
                    mounted_subject_id: mounted_subject_id.clone(),
                });
            }
            if matches!(
                owner.creation_ref,
                bm_core::skills::RuntimeSkillCreationRef::AgentToolExperiencePromotion { .. }
            ) {
                for source in &owner.intrinsic_contract.evidence_bindings {
                    if source.kind
                        == bm_core::skills::RuntimeSkillEvidenceKind::ProceduralFeedbackSource
                    {
                        addresses.push((
                            PROCEDURAL_FEEDBACK_JOB_NAMESPACE.into(),
                            source.safe_ref.clone(),
                        ));
                        addresses.push((
                            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE.into(),
                            source.safe_ref.clone(),
                        ));
                    }
                }
            }
        }
        crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE => {
            let header: bm_core::memory::TranscriptTurnHeader = decode(value.clone(), stage)?;
            if header.turn_phase.is_settled() {
                subject_scope = Some(ProceduralSubjectScopeV1 {
                    memory_space_id: header.key.memory_space_id.clone(),
                    mounted_subject_id: header.mounted_subject_id.clone(),
                });
                addresses.extend(super::procedural_selection::intake_dependencies(&header)?);
                if header
                    .learning_evidence
                    .as_deref()
                    .and_then(|evidence| evidence.authority.producer_revision())
                    .is_some()
                {
                    addresses.push((
                        PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.into(),
                        ProceduralSubjectScopeV1 {
                            memory_space_id: header.key.memory_space_id.clone(),
                            mounted_subject_id: header.mounted_subject_id.clone(),
                        }
                        .root_key()?,
                    ));
                }
                if let Some(evidence) = header.learning_evidence.as_deref() {
                    for adoption in &evidence.method_adoptions {
                        let reference = &adoption.method;
                        addresses.push((
                            AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.into(),
                            bm_core::skills::agent_tool_experience_material_key(
                                &reference.memory_space_id,
                                &AgentToolExperienceOwningScopeV1::Subject {
                                    mounted_subject_id: reference.mounted_subject_id.clone(),
                                },
                                &reference.owner_revision.owner_ref,
                                reference.owner_revision.owner_revision,
                            )?,
                        ));
                    }
                }
            }
        }
        PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE => {
            let index: ProceduralFeedbackScopeIndexV2 = decode(value.clone(), stage)?;
            subject_scope = Some(ProceduralSubjectScopeV1 {
                memory_space_id: index.memory_space_id.clone(),
                mounted_subject_id: index.mounted_subject_id.clone(),
            });
            addresses.extend(
                index
                    .active_jobs
                    .iter()
                    .chain(&index.recent_terminal_jobs)
                    .map(|job| (PROCEDURAL_FEEDBACK_JOB_NAMESPACE.into(), job.job_id.clone())),
            );
        }
        PROCEDURAL_FEEDBACK_JOB_NAMESPACE => {
            let job: ProceduralFeedbackJobV2 = decode(value.clone(), stage)?;
            addresses.extend(method_reconciliation::dependencies(&job)?);
            if let Some(authority) = &job.checkpoint_authority {
                let key = authority.operation.storage_key();
                addresses.push((
                    bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                    key.clone(),
                ));
                addresses.push((bm_core::memory::MEMORY_MUTATION_AUDIT_NAMESPACE.into(), key));
            }
            subject_scope = Some(job.work.subject_scope());
            let anchor_namespace = match &job.work {
                bm_core::memory::ProceduralLearningWorkV1::Feedback { source } => {
                    let key = bm_core::memory::ConversationKey::new(
                        &source.identity.memory_space_id,
                        &source.identity.channel_id,
                        &source.identity.conversation_id,
                    )?;
                    addresses.push((
                        crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                            .into(),
                        bm_core::memory::TranscriptTurnHeader::storage_key_for(
                            &key,
                            &source.identity.mounted_subject_id,
                            &source.identity.turn_id,
                        ),
                    ));
                    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE
                }
                bm_core::memory::ProceduralLearningWorkV1::Reconcile { .. } => {
                    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE
                }
            };
            addresses.push((anchor_namespace.into(), job.discovery_root_key));
            if let Some(receipt) = job.receipt {
                if matches!(
                    receipt,
                    bm_core::memory::ProceduralLearningReceiptV1::Feedback { .. }
                ) {
                    addresses.push((
                        PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE.into(),
                        job.job_id,
                    ));
                }
                addresses.push((
                    bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                    receipt.mutation_receipt_key().into(),
                ));
                addresses.push((
                    bm_core::memory::MEMORY_MUTATION_AUDIT_NAMESPACE.into(),
                    receipt.mutation_receipt_key().into(),
                ));
            }
        }
        PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE => {
            let ledger: ProceduralFeedbackApplicationLedgerV3 = decode(value.clone(), stage)?;
            let ledger_subject = ProceduralSubjectScopeV1 {
                memory_space_id: ledger.identity.memory_space_id.clone(),
                mounted_subject_id: ledger.identity.mounted_subject_id.clone(),
            };
            addresses.push((
                PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.into(),
                ledger_subject.root_key()?,
            ));
            subject_scope = Some(ledger_subject);
            let scope = AgentToolExperienceOwningScopeV1::Subject {
                mounted_subject_id: ledger.identity.mounted_subject_id.clone(),
            };
            addresses.push((PROCEDURAL_FEEDBACK_JOB_NAMESPACE.into(), ledger.job_id));
            if let Some(reconcile_job_id) = ledger.validity_reconciliation_job_id {
                addresses.push((PROCEDURAL_FEEDBACK_JOB_NAMESPACE.into(), reconcile_job_id));
            }
            for applied in ledger.applied_owner_bindings {
                match applied {
                    ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                        owner_revision, ..
                    } => addresses.push((
                        AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.into(),
                        agent_tool_experience_head_key(
                            &ledger.identity.memory_space_id,
                            &scope,
                            &owner_revision.owner_ref,
                        )?,
                    )),
                    ProceduralAppliedOwnerBindingV1::RuntimeSkill { binding } => addresses.push((
                        RUNTIME_SKILL_RECORD_NAMESPACE.into(),
                        binding.owner_physical_key,
                    )),
                }
            }
        }
        AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE => {
            let manifest: AgentToolExperienceScopeManifestV1 = decode(value.clone(), stage)?;
            let AgentToolExperienceOwningScopeV1::Subject { mounted_subject_id } =
                &manifest.owning_scope;
            subject_scope = Some(ProceduralSubjectScopeV1 {
                memory_space_id: manifest.memory_space_id.clone(),
                mounted_subject_id: mounted_subject_id.clone(),
            });
            for binding in &manifest.bindings {
                let key = agent_tool_experience_head_key(
                    &manifest.memory_space_id,
                    &manifest.owning_scope,
                    &binding.owner_ref,
                )?;
                if key != binding.head_key {
                    return Err(Error::config(
                        stage,
                        "experience binding redirects canonical head address",
                    ));
                }
                addresses.push((AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.into(), key));
            }
        }
        AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE => {
            let head: AgentToolExperienceOwnerHeadV3 = decode(value.clone(), stage)?;
            let AgentToolExperienceOwningScopeV1::Subject { mounted_subject_id } =
                &head.owning_scope;
            subject_scope = Some(ProceduralSubjectScopeV1 {
                memory_space_id: head.memory_space_id.clone(),
                mounted_subject_id: mounted_subject_id.clone(),
            });
            addresses.push((
                AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE.into(),
                agent_tool_experience_scope_manifest_key(
                    &head.memory_space_id,
                    &head.owning_scope,
                )?,
            ));
            // Active heads must resolve their history. Terminal heads must
            // resolve the same addresses as absent before the post-image passes,
            // and expose their immutable source job locators for O(1) erasure checks.
            addresses.extend(head.retained_revisions.into_iter().map(|revision| {
                (
                    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.into(),
                    revision.material_key,
                )
            }));
            for source_ref in head.tombstone_source_jobs {
                match source_ref {
                    bm_core::skills::AgentToolExperienceSourceJobRefV1::Semantic { job_id } => {
                        addresses.push((POST_TURN_GOVERNANCE_JOB_NAMESPACE.into(), job_id));
                    }
                    bm_core::skills::AgentToolExperienceSourceJobRefV1::Procedural { job_id } => {
                        addresses.push((PROCEDURAL_FEEDBACK_JOB_NAMESPACE.into(), job_id.clone()));
                        addresses.push((
                            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE.into(),
                            job_id,
                        ));
                    }
                }
            }
        }
        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => {
            let material: AgentToolExperienceRevisionMaterialV4 = decode(value.clone(), stage)?;
            let AgentToolExperienceOwningScopeV1::Subject { mounted_subject_id } =
                &material.owning_scope;
            subject_scope = Some(ProceduralSubjectScopeV1 {
                memory_space_id: material.memory_space_id.clone(),
                mounted_subject_id: mounted_subject_id.clone(),
            });
            for reference in material.body.method_usage_contributions() {
                addresses.push((
                    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE.into(),
                    reference.source_job_id.clone(),
                ));
                addresses.push((
                    PROCEDURAL_FEEDBACK_JOB_NAMESPACE.into(),
                    reference.source_job_id.clone(),
                ));
            }
            addresses.push((
                AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.into(),
                agent_tool_experience_head_key(
                    &material.memory_space_id,
                    &material.owning_scope,
                    &material.owner_ref,
                )?,
            ));
        }
        bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE => {
            let receipt: MemoryMutationReceipt = decode(value.clone(), stage)?;
            subject_scope = Some(ProceduralSubjectScopeV1 {
                memory_space_id: receipt.identity.memory_space_id().into(),
                mounted_subject_id: receipt.identity.mounted_subject_id().into(),
            });
        }
        bm_core::memory::MEMORY_MUTATION_AUDIT_NAMESPACE => {
            let audit: MemoryMutationAuditRecord = decode(value.clone(), stage)?;
            subject_scope = Some(ProceduralSubjectScopeV1 {
                memory_space_id: audit.identity.memory_space_id().into(),
                mounted_subject_id: audit.identity.mounted_subject_id().into(),
            });
        }
        _ => {}
    }
    Ok(ProceduralDependencyNode {
        subject_scope,
        addresses,
    })
}

/// Producer/root edges also serve the immutable, bounded recall owner.
pub(crate) fn producer_dependency_addresses(
    namespace: &str,
    value: &serde_json::Value,
) -> Result<Vec<(String, String)>> {
    use super::schema::{
        PROCEDURAL_PRODUCER_BINDING_NAMESPACE as MATERIAL,
        PROCEDURAL_PRODUCER_HEAD_NAMESPACE as HEAD,
    };
    let stage = "procedural_producer_dependencies";
    let mut addresses = Vec::new();
    match namespace {
        super::schema::RUNTIME_SKILL_RECORD_NAMESPACE => {
            let owner: bm_core::skills::RuntimeSkillOwnerRecord = decode(value.clone(), stage)?;
            if !owner.validate_contract().accepted {
                return Err(Error::config(stage, "invalid runtime usage owner"));
            }
            for reference in &owner.lifecycle.usage_outcome.retained_contributions {
                addresses.push((
                    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE.to_owned(),
                    reference.source_job_id.clone(),
                ));
                addresses.push((
                    PROCEDURAL_FEEDBACK_JOB_NAMESPACE.to_owned(),
                    reference.source_job_id.clone(),
                ));
            }
        }
        PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE => {
            let material: ProceduralSubjectInitializationV1 = decode(value.clone(), stage)?;
            material.validate()?;
            addresses.push((
                PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.to_owned(),
                material.scope.root_key()?,
            ));
            addresses.push((MATERIAL.to_owned(), material.first_producer.material_key()));
        }
        PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE => {
            let root: ProceduralSubjectValidityRootV1 = decode(value.clone(), stage)?;
            root.validate(MAX_PROCEDURAL_SUBJECT_SCOPES)?;
            addresses.push((
                PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE.to_owned(),
                ProceduralSubjectInitializationV1::key(&root.scope)?,
            ));
            addresses.extend(root.retained_work.iter().map(|work| {
                (
                    PROCEDURAL_FEEDBACK_JOB_NAMESPACE.to_owned(),
                    work.job_id.clone(),
                )
            }));
            addresses.extend(
                root.producer_scopes
                    .iter()
                    .map(|scope| {
                        Ok((
                            PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE.to_owned(),
                            scope.scope_index_key()?,
                        ))
                    })
                    .collect::<Result<Vec<_>>>()?,
            );
        }
        PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE => {
            let index: ProceduralFeedbackScopeIndexV2 = decode(value.clone(), stage)?;
            index.validate()?;
            if !index.producer_heads.is_empty() {
                addresses.push((
                    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.to_owned(),
                    ProceduralSubjectScopeV1 {
                        memory_space_id: index.memory_space_id.clone(),
                        mounted_subject_id: index.mounted_subject_id.clone(),
                    }
                    .root_key()?,
                ));
            }
            addresses.extend(
                index
                    .producer_heads
                    .iter()
                    .map(|head| (HEAD.to_owned(), head.binding_key.clone())),
            );
        }
        HEAD => {
            let head: bm_core::memory::ProceduralProducerHeadV1 = decode(value.clone(), stage)?;
            if !head.validate_contract() {
                return Err(Error::config(stage, "invalid producer head"));
            }
            addresses.push((
                PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE.to_owned(),
                head.scope.scope_index_key()?,
            ));
            addresses.extend(
                head.retained_revisions
                    .iter()
                    .map(|reference| (MATERIAL.to_owned(), reference.material_key())),
            );
        }
        MATERIAL => {
            let binding: bm_core::memory::ProceduralProducerBindingV1 =
                decode(value.clone(), stage)?;
            if !binding.validate_contract() {
                return Err(Error::config(stage, "invalid producer material"));
            }
            addresses.push((HEAD.to_owned(), binding.spec.binding_key()?));
            addresses.push((
                PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE.to_owned(),
                binding.spec.scope.scope_index_key()?,
            ));
            let receipt_key = binding.operation_identity.storage_key();
            addresses.push((
                bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE.to_owned(),
                receipt_key.clone(),
            ));
            addresses.push((
                bm_core::memory::MEMORY_MUTATION_AUDIT_NAMESPACE.to_owned(),
                receipt_key,
            ));
        }
        _ => {}
    }
    Ok(addresses)
}

struct TranscriptLearningSource<'a> {
    key: bm_core::memory::ConversationKey,
    subject_id: &'a str,
    turn_id: &'a str,
    sequence: u64,
    transcript_digest: &'a str,
    learning_evidence_digest: Option<&'a str>,
}

pub(crate) fn semantic_learning_transcript_precondition(
    platform: &StorePlatform,
    job: &PostTurnGovernanceJob,
) -> Result<StoreJsonPrecondition> {
    TranscriptLearningSource::semantic(job)?.read_precondition(platform)
}

pub(crate) fn procedural_feedback_mounted_relationship(
    platform: &StorePlatform,
    job: &ProceduralFeedbackJobV2,
) -> Result<Option<String>> {
    let source = TranscriptLearningSource::procedural(job)?;
    let document = source.read_document(platform)?;
    let record = source.validate_record(&document.value)?;
    if record.session_chat_id() != job.feedback_source()?.identity.chat_id {
        return Err(Error::conflict(
            "post_turn_learning_source_fence",
            "canonical source chat differs from the procedural learning intent",
        ));
    }
    Ok(record.mounted_relationship_id)
}

impl<'a> TranscriptLearningSource<'a> {
    fn procedural(job: &'a ProceduralFeedbackJobV2) -> Result<Self> {
        Ok(Self {
            key: bm_core::memory::ConversationKey::new(
                &job.feedback_source()?.identity.memory_space_id,
                &job.feedback_source()?.identity.channel_id,
                &job.feedback_source()?.identity.conversation_id,
            )?,
            subject_id: &job.feedback_source()?.identity.mounted_subject_id,
            turn_id: &job.feedback_source()?.identity.turn_id,
            sequence: job.feedback_source()?.transcript_sequence,
            transcript_digest: &job.feedback_source()?.transcript_digest,
            learning_evidence_digest: Some(&job.feedback_source()?.learning_evidence_digest),
        })
    }

    fn semantic(job: &'a PostTurnGovernanceJob) -> Result<Self> {
        Ok(Self {
            key: bm_core::memory::ConversationKey::new(
                &job.identity.memory_space_id,
                &job.identity.channel_id,
                &job.identity.conversation_id,
            )?,
            subject_id: &job.identity.mounted_subject_id,
            turn_id: &job.identity.turn_id,
            sequence: job.transcript_sequence,
            transcript_digest: &job.transcript_digest,
            learning_evidence_digest: None,
        })
    }

    fn storage_key(&self) -> String {
        bm_core::memory::TranscriptTurnHeader::storage_key_for(
            &self.key,
            self.subject_id,
            self.turn_id,
        )
    }

    fn validate_record(
        &self,
        value: &serde_json::Value,
    ) -> Result<bm_core::memory::TranscriptTurnHeader> {
        let stage = "post_turn_learning_source_fence";
        let header: bm_core::memory::TranscriptTurnHeader = decode(value.clone(), stage)?;
        if !header.turn_phase.is_settled()
            || header.key != self.key
            || header.mounted_subject_id != self.subject_id
            || header.turn_id != self.turn_id
            || header.turn_seq != self.sequence
            || !header.permits_post_turn_learning()
            || bm_core::memory::post_turn_governance_turn_header_digest(&header)?
                != self.transcript_digest
            || self.learning_evidence_digest.is_some_and(|expected| {
                header.learning_evidence.as_deref().is_none_or(|evidence| {
                    evidence.learning_evidence_digest != expected
                        || evidence.memory_space_id != self.key.memory_space_id
                        || evidence.mounted_subject_id != self.subject_id
                        || evidence.conversation_id != self.key.conversation_id
                        || evidence.turn_id != self.turn_id
                })
            })
        {
            return Err(Error::conflict(
                stage,
                "canonical source no longer authorizes the exact learning intent",
            ));
        }
        Ok(header)
    }

    fn read_document(&self, platform: &StorePlatform) -> Result<super::StoreSnapshotJsonDoc> {
        let key = self.storage_key();
        platform
            .read_json_docs_by_keys(
                crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                std::slice::from_ref(&key),
            )?
            .into_iter()
            .next()
            .ok_or_else(|| {
                Error::conflict(
                    "post_turn_learning_source_fence",
                    "canonical learning source is missing",
                )
            })
    }

    fn read_precondition(&self, platform: &StorePlatform) -> Result<StoreJsonPrecondition> {
        let document = self.read_document(platform)?;
        self.validate_record(&document.value)?;
        Ok(StoreJsonPrecondition::Exact {
            namespace:
                crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                    .to_string(),
            key: document.key,
            value: document.value,
        })
    }

    fn require_precondition(&self, preconditions: &[StoreJsonPrecondition]) -> Result<()> {
        let key = self.storage_key();
        let value = preconditions
            .iter()
            .find_map(|condition| match condition {
                StoreJsonPrecondition::Exact {
                    namespace,
                    key: candidate,
                    value,
                } if namespace
                    == crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                    && candidate == &key =>
                {
                    Some(value)
                }
                _ => None,
            })
            .ok_or_else(|| {
                Error::conflict(
                    "post_turn_learning_source_fence",
                    "learning completion requires exact source CAS",
                )
            })?;
        self.validate_record(value).map(|_| ())
    }
}

#[cfg(test)]
mod method_application_state_tests;

mod source_withdrawal;
pub(crate) use self::discovery::{
    discover_procedural_feedback_jobs, discover_subject_procedural_feedback_step,
};
#[allow(unused_imports)]
pub(crate) use self::source_withdrawal::claim_procedural_feedback_job;
#[allow(unused_imports)]
pub(crate) use self::source_withdrawal::complete_procedural_feedback_job;
#[allow(unused_imports)]
pub(crate) use self::source_withdrawal::plan_transcript_learning_lifecycle;
#[allow(unused_imports)]
pub(crate) use self::source_withdrawal::read_job;
#[allow(unused_imports)]
pub(crate) use self::source_withdrawal::read_scope_index;
#[allow(unused_imports)]
pub(crate) use self::source_withdrawal::reconcile_procedural_feedback_intents;
#[allow(unused_imports)]
pub(crate) use self::source_withdrawal::retry_procedural_feedback_job;
#[allow(unused_imports)]
pub(crate) use self::source_withdrawal::terminate_procedural_feedback_job;
#[allow(unused_imports)]
pub(crate) use self::source_withdrawal::validate_persisted_reconciliation_checkpoint;
#[allow(unused_imports)]
pub(crate) use self::source_withdrawal::ProceduralFeedbackCompletionInput;
#[allow(unused_imports)]
pub(crate) use self::source_withdrawal::ProceduralFeedbackCompletionOutcome;
#[allow(unused_imports)]
pub(crate) use self::source_withdrawal::ProceduralIntentEnsureOutcome;
#[allow(unused_imports)]
pub(crate) use self::source_withdrawal::{
    ensure_post_turn_learning_intents, plan_compaction_governance_job,
};
mod method_application;
#[allow(unused_imports)]
pub(crate) use self::method_application::method_application_preconditions;
#[allow(unused_imports)]
use self::method_application::method_predecessor_withdrawn_task_refs;
#[allow(unused_imports)]
use self::method_application::plan_runtime_skill_source_withdrawal;
#[allow(unused_imports)]
use self::method_application::previously_erased_runtime_promotion;
#[allow(unused_imports)]
use self::method_application::validate_method_application_state;
#[allow(unused_imports)]
use self::method_application::validate_method_ledger_witnesses;
#[allow(unused_imports)]
use self::method_application::validate_new_applied_post_images;
#[allow(unused_imports)]
use self::method_application::validate_promotable_task_state;
#[allow(unused_imports)]
use self::method_application::validate_runtime_skill_promotion_sources;
#[allow(unused_imports)]
pub(crate) use self::method_application::{
    read_method_adopted_materials, read_method_adopted_materials_for_header,
};
mod plan_helpers;
#[allow(unused_imports)]
use self::plan_helpers::checked_increment;
#[allow(unused_imports)]
use self::plan_helpers::commit_job_and_index;
#[allow(unused_imports)]
use self::plan_helpers::commit_job_state_transition;
#[allow(unused_imports)]
use self::plan_helpers::decode;
#[allow(unused_imports)]
pub(crate) use self::plan_helpers::digest_serialized;
#[allow(unused_imports)]
use self::plan_helpers::encode;
#[allow(unused_imports)]
use self::plan_helpers::exact;
#[allow(unused_imports)]
use self::plan_helpers::exact_or_absent;
#[allow(unused_imports)]
use self::plan_helpers::is_sha256_digest;
#[allow(unused_imports)]
use self::plan_helpers::moved_to_terminal_index;
#[allow(unused_imports)]
pub(crate) use self::plan_helpers::permits_reconciliation_root_transition;
#[allow(unused_imports)]
use self::plan_helpers::procedural_feedback_plan_digest;
#[allow(unused_imports)]
use self::plan_helpers::put_json;
#[allow(unused_imports)]
use self::plan_helpers::required_index;
#[allow(unused_imports)]
use self::plan_helpers::required_subject_root;
#[allow(unused_imports)]
use self::plan_helpers::same_intent;
#[allow(unused_imports)]
use self::plan_helpers::sort_job_refs;
#[allow(unused_imports)]
use self::plan_helpers::updated_active_index;
#[allow(unused_imports)]
use self::plan_helpers::validate_active_lease;
#[allow(unused_imports)]
pub(crate) use self::plan_helpers::validate_procedural_feedback_store_image;
#[allow(unused_imports)]
use self::plan_helpers::validate_runtime_promotion_store_sources;
#[allow(unused_imports)]
use self::plan_helpers::validate_runtime_usage_store_sources;
#[allow(unused_imports)]
use self::plan_helpers::validate_scope;
#[cfg(feature = "sqlite-store")]
pub(crate) use self::plan_helpers::validate_subject_learning_graph;
