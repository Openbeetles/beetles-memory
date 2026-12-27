//! Single-receipt validation helpers for procedural reconciliation and feedback application.

use bm_core::memory::{
    MemoryMutationEffect, MemoryMutationOperationIdentity, MemoryMutationOperationKind,
    MemoryMutationReceipt, ProceduralFeedbackApplicationLedgerV3, ProceduralFeedbackJobStatusV1,
    ProceduralFeedbackJobV2, ProceduralLearningReceiptV1, ProceduralLearningWorkV1,
};
use bm_core::{Error, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};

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
    receipt.business_result_digest()?;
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

pub(crate) fn validate_reconciliation_completion_single_receipt(
    job: &ProceduralFeedbackJobV2,
    mutation: &MemoryMutationReceipt,
) -> Result<()> {
    let stage = "procedural_reconciliation_completion";
    job.validate()?;
    mutation.validate_contract()?;
    mutation.business_result_digest()?;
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

pub(crate) fn validate_feedback_application_completion_single_receipt(
    job: &ProceduralFeedbackJobV2,
    ledger: &ProceduralFeedbackApplicationLedgerV3,
    mutation: &MemoryMutationReceipt,
) -> Result<()> {
    let stage = "procedural_feedback_application_completion";
    job.validate()?;
    ledger.validate()?;
    mutation.validate_contract()?;
    mutation.business_result_digest()?;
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
        || mutation.effect != MemoryMutationEffect::Changed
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

pub(crate) fn digest_serialized<T: Serialize>(
    domain: &str,
    value: &T,
    stage: &'static str,
) -> Result<String> {
    let encoded = bm_core::compact_runtime::json::to_vec(value)
        .map_err(|error| Error::config(stage, error.to_string()))?;
    let mut hasher = Sha256::new();
    hasher.update((domain.len() as u64).to_be_bytes());
    hasher.update(domain.as_bytes());
    hasher.update((encoded.len() as u64).to_be_bytes());
    hasher.update(&encoded);
    Ok(format!("sha256:{:x}", hasher.finalize()))
}
