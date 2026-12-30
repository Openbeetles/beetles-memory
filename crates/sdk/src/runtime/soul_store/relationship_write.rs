//! Atomic Relationship Source Control write plans, idempotency preflight, and commit-time
//! pristine-absence re-verification over `MemoryStorage`.

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    validate_relationship_source_post_image, MemoryMutationEffect, MemoryMutationOperationIdentity,
    MemoryMutationOperationKind, MemoryMutationReceipt, MemoryMutationReplayDecision,
    RelationshipSourceConstitutionV1, RelationshipSourceControlActionV1,
    RelationshipSourceControlOutcomeV1, RelationshipSourceControlReportV1,
    RelationshipSourceExpectedStateV1, RelationshipSourceScopeManifestV1,
    SubjectSoulLifecycleErrorKey, MEMORY_MUTATION_RECEIPT_NAMESPACE, SUBJECT_SOUL_SCHEMA_VERSION,
};
use bm_core::{Error, ErrorClass, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::runtime::soul_store::keys::{
    canonical_mor_intent_digest_from_core_digest, hash_field, is_lower_hex_64,
    relationship_source_operation_result_key, RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE,
};
use crate::runtime::soul_store::pristine_verify::verify_pristine_absent_relationship_in_snapshot;
use crate::runtime::soul_store::read::decode_value;
use crate::runtime::soul_store::write_validate::{
    canonical_effect_plan_digest, canonical_sha256_tx_id, validate_relationship_plan_binding,
    RelationshipSourceStoreMutationOutcome,
};
use crate::runtime::soul_store::{current_unix_secs, SoulStore, SubjectSoulStoreFailure};
use crate::storage::types::{IdempotencySpec, Mutation, Precondition, WriteBatch, WritePrivilege};

/// Durable operation result persisted in `relationship_source_operation_results`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct RelationshipSourceDurableOperationResultV1 {
    pub(crate) schema_version: u32,
    pub(crate) identity: MemoryMutationOperationIdentity,
    pub(crate) relationship_id: String,
    pub(crate) committed_report: RelationshipSourceControlReportV1,
    pub(crate) content_digest: String,
}

impl RelationshipSourceDurableOperationResultV1 {
    pub(crate) fn new(
        identity: MemoryMutationOperationIdentity,
        relationship_id: impl Into<String>,
        committed_report: RelationshipSourceControlReportV1,
    ) -> Result<Self> {
        let mut result = Self {
            schema_version: SUBJECT_SOUL_SCHEMA_VERSION,
            identity,
            relationship_id: relationship_id.into(),
            committed_report,
            content_digest: String::new(),
        };
        result.content_digest = result.canonical_content_digest()?;
        result.validate_contract()?;
        Ok(result)
    }

    pub(crate) fn validate_contract(&self) -> Result<()> {
        self.identity.validate_contract()?;
        self.committed_report.validate_contract().map_err(|error| {
            Error::config("relationship_source_operation_result", error.to_string())
        })?;
        if self.schema_version != SUBJECT_SOUL_SCHEMA_VERSION
            || self.relationship_id.trim().is_empty()
            || self.identity.operation_kind() != MemoryMutationOperationKind::RelationshipControl
            || self.committed_report.outcome != RelationshipSourceControlOutcomeV1::Committed
            || self.committed_report.replayed
            || !is_lower_hex_64(&self.content_digest)
            || self.canonical_content_digest()? != self.content_digest
        {
            return Err(Error::config(
                "relationship_source_operation_result",
                "durable relationship operation result is non-canonical",
            ));
        }
        Ok(())
    }

    pub(crate) fn canonical_content_digest(&self) -> Result<String> {
        let mut canonical = self.clone();
        canonical.content_digest.clear();
        let encoded = bm_core::compact_runtime::json::to_vec(&canonical).map_err(|error| {
            Error::config("relationship_source_operation_result", error.to_string())
        })?;
        let mut hasher = Sha256::new();
        hash_field(
            &mut hasher,
            b"relationship_source_durable_operation_result_v1",
        );
        hash_field(&mut hasher, &encoded);
        Ok(format!("{:x}", hasher.finalize()))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RelationshipSourceStoreMutationPlan {
    pub(crate) expected_state: RelationshipSourceExpectedStateV1,
    pub(crate) post_source: RelationshipSourceConstitutionV1,
    pub(crate) post_manifest: RelationshipSourceScopeManifestV1,
    pub(crate) identity: MemoryMutationOperationIdentity,
    pub(crate) batch: WriteBatch,
    pub(crate) durable_result: RelationshipSourceDurableOperationResultV1,
    pub(crate) receipt: MemoryMutationReceipt,
}

impl RelationshipSourceStoreMutationPlan {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        identity: MemoryMutationOperationIdentity,
        action: RelationshipSourceControlActionV1,
        transaction_id: String,
        intent_digest: &str,
        expected_state: RelationshipSourceExpectedStateV1,
        post_source: RelationshipSourceConstitutionV1,
        post_manifest: RelationshipSourceScopeManifestV1,
        mut preconditions: Vec<Precondition>,
        mut mutations: Vec<Mutation>,
        committed_at_unix_secs: u64,
    ) -> std::result::Result<Self, SubjectSoulStoreFailure> {
        expected_state
            .validate_contract()
            .map_err(|e| SubjectSoulStoreFailure::repair(e.reason))?;
        validate_relationship_source_post_image(&post_source, &post_manifest)
            .map_err(SubjectSoulStoreFailure::contract)?;
        validate_relationship_plan_binding(
            &identity,
            &expected_state,
            &post_source,
            &post_manifest,
            &preconditions,
            &mutations,
        )?;
        let mor_intent_digest = canonical_mor_intent_digest_from_core_digest(intent_digest)
            .map_err(SubjectSoulStoreFailure::from_store)?;

        let safe_event_ref = mutations
            .iter()
            .find_map(|m| match m {
                Mutation::AppendEvent(ev) => Some(ev.event_id.clone()),
                _ => None,
            })
            .ok_or_else(|| {
                SubjectSoulStoreFailure::repair(
                    "relationship source mutation requires a safe lifecycle event",
                )
            })?;
        let receipt_key = identity.storage_key();
        let op_result_key = relationship_source_operation_result_key(&identity)
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let canonical_tx_id = canonical_sha256_tx_id(&transaction_id);
        let committed_report = RelationshipSourceControlReportV1 {
            outcome: RelationshipSourceControlOutcomeV1::Committed,
            action,
            revision: post_source.revision,
            state: post_source.state,
            source_digest: post_source.content_digest.clone(),
            manifest_digest: post_manifest.closure_digest.clone(),
            intent_digest: intent_digest.to_string(),
            transaction_id: canonical_tx_id.clone(),
            durable_receipt_ref: receipt_key.clone(),
            safe_event_ref,
            replayed: false,
        };
        let durable_result = RelationshipSourceDurableOperationResultV1::new(
            identity.clone(),
            post_source.relationship_id.clone(),
            committed_report,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;

        preconditions.push(Precondition::JsonAbsent {
            namespace: RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE.to_string(),
            key: op_result_key.clone(),
        });
        mutations.push(Mutation::PutJson {
            namespace: RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE.to_string(),
            key: op_result_key,
            value: bm_core::compact_runtime::json::to_value(&durable_result)
                .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?,
        });

        let effect_plan_digest = canonical_effect_plan_digest(&mutations);
        let receipt = MemoryMutationReceipt::new(
            identity.clone(),
            mor_intent_digest.clone(),
            effect_plan_digest,
            canonical_tx_id.clone(),
            MemoryMutationEffect::Changed,
            mutations.len().max(1),
            committed_at_unix_secs.max(1),
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;

        // `WritePrivilege::RelationshipGovernance` permits both `relationship_source_*`
        // and atomic Soul projection refresh (`heads` / `scope_manifests` / `relationship_projections`).
        let mut batch =
            WriteBatch::new(canonical_tx_id).with_privilege(WritePrivilege::RelationshipGovernance);
        batch.preconditions = preconditions;
        batch.mutations = mutations;
        batch.idempotency = Some(IdempotencySpec {
            receipt_storage_key: receipt_key,
            intent_digest: mor_intent_digest,
            receipt: receipt.clone(),
            quota: None,
            max_receipts: None,
        });

        Ok(Self {
            expected_state,
            post_source,
            post_manifest,
            identity,
            batch,
            durable_result,
            receipt,
        })
    }
}

impl SoulStore {
    /// Store v37 idempotency preflight for relationship source control operations.
    pub(crate) fn preflight_relationship_source_operation(
        &self,
        identity: &MemoryMutationOperationIdentity,
        intent_digest: &str,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<Option<RelationshipSourceControlReportV1>, SubjectSoulStoreFailure>
    {
        identity
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::from_store)?;
        runtime_budget
            .validate_for_admission(current_unix_secs())
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let mor_intent = canonical_mor_intent_digest_from_core_digest(intent_digest)
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let receipt_key = identity.storage_key();
        let op_result_key = relationship_source_operation_result_key(identity)
            .map_err(SubjectSoulStoreFailure::from_store)?;

        let mut pair = (None, None);
        self.storage()
            .with_snapshot(|snap| {
                pair.0 = snap.get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, &receipt_key)?;
                pair.1 = snap.get_json(
                    RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE,
                    &op_result_key,
                )?;
                Ok(())
            })
            .map_err(SubjectSoulStoreFailure::from_store)?;

        match pair {
            (None, None) => Ok(None),
            (Some(receipt_val), Some(result_val)) => {
                let receipt: MemoryMutationReceipt = decode_value(&receipt_val).map_err(|e| {
                    SubjectSoulStoreFailure::repair(format!("corrupt receipt: {e}"))
                })?;
                match receipt.classify_replay(identity, &mor_intent) {
                    Ok(MemoryMutationReplayDecision::Replay) => {}
                    Err(err) if err.class() == Some(ErrorClass::Conflict) => {
                        return Err(SubjectSoulStoreFailure::expected_state(
                            SubjectSoulLifecycleErrorKey::OperationConflict,
                            err.to_string(),
                        ));
                    }
                    Err(err) => {
                        return Err(SubjectSoulStoreFailure::repair(format!(
                            "corrupt stored receipt during preflight: {err}"
                        )));
                    }
                }
                let result: RelationshipSourceDurableOperationResultV1 = decode_value(&result_val)
                    .map_err(|e| SubjectSoulStoreFailure::repair(format!("corrupt result: {e}")))?;
                result
                    .validate_contract()
                    .map_err(SubjectSoulStoreFailure::from_store)?;
                if result.identity != *identity
                    || result.committed_report.transaction_id != receipt.transaction_id
                    || result.committed_report.durable_receipt_ref != receipt.audit_record_id
                    || result.committed_report.intent_digest != intent_digest
                {
                    return Err(SubjectSoulStoreFailure::repair(
                        "stored relationship result disagrees with mutation receipt or intent",
                    ));
                }
                let mut replayed = result.committed_report;
                replayed.outcome = RelationshipSourceControlOutcomeV1::Replayed;
                replayed.replayed = true;
                replayed
                    .validate_contract()
                    .map_err(|e| SubjectSoulStoreFailure::repair(e.reason))?;
                Ok(Some(replayed))
            }
            _ => Err(SubjectSoulStoreFailure::repair(
                "relationship source receipt/result pair is incomplete",
            )),
        }
    }

    /// Atomically commits a Relationship Source Control mutation (and any paired Soul projection
    /// refresh on `heads` / `scope_manifests` / `relationship_projections`).
    pub(crate) fn commit_relationship_source_mutation(
        &self,
        mut plan: RelationshipSourceStoreMutationPlan,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<RelationshipSourceStoreMutationOutcome, SubjectSoulStoreFailure> {
        runtime_budget
            .validate_for_admission(current_unix_secs())
            .map_err(SubjectSoulStoreFailure::from_store)?;
        plan.receipt
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::from_store)?;
        plan.receipt
            .business_result_digest()
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let quota = runtime_budget
            .retention_quota_report()
            .mutation_operation_receipts;
        if let Some(idem) = plan.batch.idempotency.as_mut() {
            idem.quota = Some(quota);
        }

        if matches!(
            plan.expected_state,
            RelationshipSourceExpectedStateV1::PristineAbsent
        ) {
            let receipt_key = plan.identity.storage_key();
            let mut verified_gen: Option<
                std::result::Result<Option<u64>, SubjectSoulStoreFailure>,
            > = None;
            self.storage()
                .with_snapshot(|snap| {
                    if snap
                        .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, &receipt_key)?
                        .is_some()
                    {
                        verified_gen = Some(Ok(None));
                    } else {
                        verified_gen = Some(
                            verify_pristine_absent_relationship_in_snapshot(
                                snap,
                                &plan.post_source.memory_space_id,
                                &plan.post_source.relationship_id,
                            )
                            .and_then(|()| {
                                snap.generation()
                                    .map(Some)
                                    .map_err(SubjectSoulStoreFailure::from_store)
                            }),
                        );
                    }
                    Ok(())
                })
                .map_err(SubjectSoulStoreFailure::from_store)?;
            if let Some(gen) = verified_gen.expect("snapshot closure evaluated")? {
                if let Some(existing) = plan.batch.expected_generation {
                    if existing != gen {
                        return Err(SubjectSoulStoreFailure::expected_state(
                            SubjectSoulLifecycleErrorKey::GenerationConflict,
                            "relationship pristine commit generation advanced before commit",
                        ));
                    }
                } else {
                    plan.batch.expected_generation = Some(gen);
                }
            }
        }

        let commit = self
            .storage()
            .commit(plan.batch)
            .map_err(SubjectSoulStoreFailure::from_store)?;

        if let Some(replayed_receipt) = commit.replayed_receipt {
            let op_result_key = relationship_source_operation_result_key(&plan.identity)
                .map_err(SubjectSoulStoreFailure::from_store)?;
            let raw = self
                .storage()
                .get_json(
                    RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE,
                    &op_result_key,
                )
                .map_err(SubjectSoulStoreFailure::from_store)?
                .ok_or_else(|| {
                    SubjectSoulStoreFailure::repair(
                        "replayed relationship operation result is missing",
                    )
                })?;
            let stored: RelationshipSourceDurableOperationResultV1 = decode_value(&raw)
                .map_err(|e| SubjectSoulStoreFailure::repair(format!("corrupt result: {e}")))?;
            stored
                .validate_contract()
                .map_err(SubjectSoulStoreFailure::from_store)?;
            if stored.identity != plan.identity
                || stored.relationship_id != plan.durable_result.relationship_id
                || stored.committed_report.transaction_id != replayed_receipt.transaction_id
                || stored.committed_report.durable_receipt_ref != replayed_receipt.audit_record_id
                || stored.committed_report.intent_digest
                    != plan.durable_result.committed_report.intent_digest
            {
                return Err(SubjectSoulStoreFailure::repair(
                    "replayed relationship operation result disagrees with receipt or plan",
                ));
            }
            let mut report = stored.committed_report;
            report.outcome = RelationshipSourceControlOutcomeV1::Replayed;
            report.replayed = true;
            report
                .validate_contract()
                .map_err(|e| SubjectSoulStoreFailure::repair(e.reason))?;
            return Ok(RelationshipSourceStoreMutationOutcome {
                report,
                receipt: replayed_receipt,
            });
        }

        Ok(RelationshipSourceStoreMutationOutcome {
            report: plan.durable_result.committed_report,
            receipt: plan.receipt,
        })
    }
}
