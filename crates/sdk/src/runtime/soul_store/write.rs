//! Atomic Subject Soul & Relationship Source write operations, idempotency preflight,
//! governance completion rebinding, and terminal retirement erasure over `MemoryStorage`.

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    validate_relationship_source_post_image, MemoryMutationBusinessResult, MemoryMutationEffect,
    MemoryMutationOperationIdentity, MemoryMutationOperationKind, MemoryMutationReceipt,
    MemoryMutationReplayDecision, RelationshipSourceConstitutionV1,
    RelationshipSourceControlActionV1, RelationshipSourceControlOutcomeV1,
    RelationshipSourceControlReportV1, RelationshipSourceExpectedStateV1,
    RelationshipSourceScopeManifestV1, SubjectSoulExpectedStateV1, SubjectSoulLifecycleErrorKey,
    SubjectSoulLifecycleStateV1, SubjectSoulMutationOutcomeV1, SubjectSoulMutationReportV1,
    MEMORY_MUTATION_RECEIPT_NAMESPACE, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
};
use bm_core::ErrorClass;

use crate::runtime::soul_store::keys::{
    canonical_mor_intent_digest_from_core_digest, canonical_subject_soul_full_intent_digest,
    validate_composite_result, visual_owner_effect_digest,
    RelationshipSourceDurableOperationResultV1, SubjectSoulDurableOperationResultV1,
    RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE, SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE,
    SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE,
};
use crate::runtime::soul_store::read::decode_value;
use crate::runtime::soul_store::write_validate::{
    canonical_effect_plan_digest, canonical_sha256_tx_id, reject_protected_additional_mutations,
    validate_commit_soul_receipt, validate_relationship_plan_binding, validate_soul_plan_binding,
};
pub(crate) use crate::runtime::soul_store::write_validate::{
    RelationshipSourceStoreMutationOutcome, SubjectSoulStoreMutationOutcome,
    SubjectSoulStorePostImage,
};
use crate::runtime::soul_store::{current_unix_secs, SoulStore, SubjectSoulStoreFailure};
use crate::storage::types::{IdempotencySpec, Mutation, Precondition, WriteBatch, WritePrivilege};

const PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE: &str = "perception_episode_tombstones";

#[derive(Clone, Debug)]
pub(crate) struct SubjectSoulStoreMutationPlan {
    pub(crate) expected_state: SubjectSoulExpectedStateV1,
    pub(crate) post_image: SubjectSoulStorePostImage,
    pub(crate) identity: MemoryMutationOperationIdentity,
    pub(crate) privilege: WritePrivilege,
    pub(crate) batch: WriteBatch,
    pub(crate) durable_result: SubjectSoulDurableOperationResultV1,
    pub(crate) receipt: MemoryMutationReceipt,
    pub(crate) core_intent_digest: String,
    pub(crate) full_intent_digest: String,
    extra_preconditions: Vec<Precondition>,
    extra_mutations: Vec<Mutation>,
}

impl SubjectSoulStoreMutationPlan {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        identity: MemoryMutationOperationIdentity,
        transaction_id: String,
        core_intent_digest: &str,
        expected_state: SubjectSoulExpectedStateV1,
        post_image: SubjectSoulStorePostImage,
        privilege: WritePrivilege,
        mut preconditions: Vec<Precondition>,
        mut mutations: Vec<Mutation>,
        additional_preconditions: Vec<Precondition>,
        additional_mutations: Vec<Mutation>,
        committed_at_unix_secs: u64,
    ) -> std::result::Result<Self, SubjectSoulStoreFailure> {
        expected_state
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::contract)?;
        post_image.validate()?;
        reject_protected_additional_mutations(&additional_mutations)?;
        validate_soul_plan_binding(
            &identity,
            &expected_state,
            &post_image,
            &preconditions,
            &mutations,
        )?;
        let full_intent_digest = canonical_subject_soul_full_intent_digest(
            core_intent_digest,
            &additional_mutations,
            &additional_preconditions,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
        let mor_intent_digest = canonical_mor_intent_digest_from_core_digest(&full_intent_digest)
            .map_err(SubjectSoulStoreFailure::from_store)?;

        let state_before = match &expected_state {
            SubjectSoulExpectedStateV1::PristineAbsent { .. } => {
                SubjectSoulLifecycleStateV1::Unseeded
            }
            SubjectSoulExpectedStateV1::Exact {
                lifecycle_state, ..
            } => *lifecycle_state,
        };

        // Extract safe lifecycle event from core Soul mutations BEFORE appending additional ones.
        let safe_event_refs: Vec<String> = mutations
            .iter()
            .filter_map(|m| match m {
                Mutation::AppendEvent(ev) => Some(ev.event_id.clone()),
                _ => None,
            })
            .collect();
        if safe_event_refs.is_empty() {
            return Err(SubjectSoulStoreFailure::repair(
                "Subject Soul mutation requires at least one safe lifecycle event",
            ));
        }

        let extra_preconditions = additional_preconditions.clone();
        let extra_mutations = additional_mutations.clone();
        preconditions.extend(additional_preconditions);
        mutations.extend(additional_mutations);

        let receipt_key = identity.storage_key();
        let canonical_tx_id = canonical_sha256_tx_id(&transaction_id);
        let committed_report = SubjectSoulMutationReportV1 {
            outcome: SubjectSoulMutationOutcomeV1::Committed,
            state_before,
            state_after: post_image.head.state,
            generation: post_image.head.generation,
            revision: post_image.head.current_revision,
            head_digest: Some(post_image.head.head_digest.clone()),
            transaction_id: Some(canonical_tx_id.clone()),
            durable_receipt_ref: Some(receipt_key.clone()),
            replayed: false,
            safe_event_ref: Some(safe_event_refs[0].clone()),
        };
        let durable_result = SubjectSoulDurableOperationResultV1::new(
            identity.clone(),
            post_image.head.soul_id.clone(),
            committed_report,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;

        preconditions.push(Precondition::JsonAbsent {
            namespace: SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE.to_string(),
            key: receipt_key.clone(),
        });
        mutations.push(Mutation::PutJson {
            namespace: SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE.to_string(),
            key: receipt_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&durable_result)
                .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?,
        });

        let effect_plan_digest = canonical_effect_plan_digest(&mutations);
        let changed_count = mutations.len().max(1);
        let receipt = MemoryMutationReceipt::new(
            identity.clone(),
            mor_intent_digest.clone(),
            effect_plan_digest,
            canonical_tx_id.clone(),
            MemoryMutationEffect::Changed,
            changed_count,
            committed_at_unix_secs.max(1),
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;

        let mut batch = WriteBatch::new(canonical_tx_id).with_privilege(privilege);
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
            post_image,
            identity,
            privilege,
            batch,
            durable_result,
            receipt,
            core_intent_digest: core_intent_digest.to_string(),
            full_intent_digest,
            extra_preconditions,
            extra_mutations,
        })
    }

    /// Binds `MemoryMutationBusinessResult::VisualWithdrawal` with opaque `owner_effect_digest`.
    pub(crate) fn bind_visual_withdrawal_business_result(
        &mut self,
        redacted_turns: u64,
    ) -> std::result::Result<(), SubjectSoulStoreFailure> {
        let has_tombstone = self.batch.mutations.iter().any(|m| {
            matches!(
                m,
                Mutation::PutJson { namespace, .. }
                    if namespace == PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE
            )
        });
        if !has_tombstone {
            return Err(SubjectSoulStoreFailure::repair(
                "visual withdrawal requires a perception_episode_tombstones PutJson",
            ));
        }
        let digest =
            visual_owner_effect_digest(&self.receipt.transaction_id, Some(&self.durable_result));
        let mut candidate = self.receipt.clone();
        candidate.changed_count = 1;
        candidate.business_result = Some(MemoryMutationBusinessResult::VisualWithdrawal {
            deleted: true,
            redacted_turns,
            owner_effect_digest: digest,
        });
        validate_commit_soul_receipt(&candidate, &self.durable_result)?;
        self.receipt = candidate;
        if let Some(idem) = self.batch.idempotency.as_mut() {
            idem.receipt = self.receipt.clone();
        }
        Ok(())
    }

    /// Binds `MemoryMutationBusinessResult::Erasure` with `soul_result_digest` for terminal retirement.
    pub(crate) fn bind_retirement_erasure_business_result(
        &mut self,
        planes: bm_core::memory::ResidueSelection,
        erased: bm_core::memory::ResidueCounts,
        remaining: bm_core::memory::ResidueCounts,
    ) -> std::result::Result<(), SubjectSoulStoreFailure> {
        let has_tombstone = self.batch.mutations.iter().any(|m| {
            matches!(
                m,
                Mutation::PutJson { namespace, .. }
                    if namespace == SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE
            )
        });
        let Some(erased_total) = erased.total() else {
            return Err(SubjectSoulStoreFailure::repair(
                "terminal retirement erased residue counts overflow",
            ));
        };
        if !planes.soul
            || erased.souls != 1
            || self.identity.mounted_incarnation() == 0
            || self.durable_result.committed_report.state_after
                != SubjectSoulLifecycleStateV1::Deleted
            || !has_tombstone
        {
            return Err(SubjectSoulStoreFailure::repair(
                "invalid terminal retirement erasure plan",
            ));
        }
        let mut candidate = self.receipt.clone();
        candidate.changed_count = erased_total;
        candidate.business_result = Some(MemoryMutationBusinessResult::Erasure {
            planes,
            erased,
            remaining,
            soul_result_digest: Some(format!("sha256:{}", self.durable_result.content_digest)),
        });
        validate_commit_soul_receipt(&candidate, &self.durable_result)?;
        self.privilege = WritePrivilege::Retirement;
        self.batch.privilege = WritePrivilege::Retirement;
        self.receipt = candidate;
        if let Some(idem) = self.batch.idempotency.as_mut() {
            idem.receipt = self.receipt.clone();
        }
        Ok(())
    }

    /// Rebinds transaction ID and full intent digest across receipt, batch, and durable result
    /// when composed with post-turn governance job completion.
    pub(crate) fn bind_governance_completion(
        &mut self,
        governance_transaction_id: &str,
        extra_preconditions: Vec<Precondition>,
        extra_mutations: Vec<Mutation>,
    ) -> std::result::Result<(), SubjectSoulStoreFailure> {
        if self.receipt.business_result.is_some() {
            return Err(SubjectSoulStoreFailure::repair(
                "cannot rebind governance completion after composite business_result is bound",
            ));
        }
        if governance_transaction_id.trim().is_empty() {
            return Err(SubjectSoulStoreFailure::repair(
                "governance completion transaction_id must not be empty",
            ));
        }
        reject_protected_additional_mutations(&extra_mutations)?;

        let mut combined_preconditions = self.extra_preconditions.clone();
        combined_preconditions.extend(extra_preconditions.iter().cloned());
        let mut combined_mutations = self.extra_mutations.clone();
        combined_mutations.extend(extra_mutations.iter().cloned());
        let new_full_intent = canonical_subject_soul_full_intent_digest(
            &self.core_intent_digest,
            &combined_mutations,
            &combined_preconditions,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
        let new_mor_intent = canonical_mor_intent_digest_from_core_digest(&new_full_intent)
            .map_err(SubjectSoulStoreFailure::from_store)?;

        let canonical_tx_id = canonical_sha256_tx_id(governance_transaction_id);
        self.durable_result.committed_report.transaction_id = Some(canonical_tx_id.clone());
        self.durable_result.content_digest = self
            .durable_result
            .canonical_content_digest()
            .map_err(SubjectSoulStoreFailure::from_store)?;
        self.durable_result
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::from_store)?;

        let receipt_key = self.identity.storage_key();
        let updated_val = bm_core::compact_runtime::json::to_value(&self.durable_result)
            .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
        for mutation in &mut self.batch.mutations {
            if let Mutation::PutJson {
                namespace,
                key,
                value,
            } = mutation
            {
                if namespace == SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE && key == &receipt_key {
                    *value = updated_val.clone();
                }
            }
        }
        self.extra_preconditions = combined_preconditions;
        self.extra_mutations = combined_mutations;
        self.batch.preconditions.extend(extra_preconditions);
        self.batch.mutations.extend(extra_mutations);
        self.batch.transaction_id = canonical_tx_id.clone();

        self.full_intent_digest = new_full_intent;
        self.receipt.intent_digest = new_mor_intent.clone();
        self.receipt.transaction_id = canonical_tx_id;
        self.receipt.effect_plan_digest = canonical_effect_plan_digest(&self.batch.mutations);
        self.receipt.changed_count = self.batch.mutations.len().max(1) as u64;
        self.receipt
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::from_store)?;
        if let Some(idem) = self.batch.idempotency.as_mut() {
            idem.intent_digest = new_mor_intent;
            idem.receipt = self.receipt.clone();
        }
        Ok(())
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
            key: receipt_key.clone(),
        });
        mutations.push(Mutation::PutJson {
            namespace: RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE.to_string(),
            key: receipt_key.clone(),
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
    /// Store v37 idempotency preflight: reads `memory_mutation_receipts` + `subject_soul_operation_results`
    /// in a single snapshot (no `memory_mutation_audits` mirror).
    pub(crate) fn preflight_subject_soul_operation(
        &self,
        identity: &MemoryMutationOperationIdentity,
        intent_digest: &str,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<Option<SubjectSoulMutationReportV1>, SubjectSoulStoreFailure> {
        identity
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::from_store)?;
        runtime_budget
            .validate_for_admission(current_unix_secs())
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let mor_intent = canonical_mor_intent_digest_from_core_digest(intent_digest)
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let key = identity.storage_key();

        let mut pair = (None, None);
        self.storage
            .with_snapshot(|snap| {
                pair.0 = snap.get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, &key)?;
                pair.1 = snap.get_json(SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE, &key)?;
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
                let result: SubjectSoulDurableOperationResultV1 = decode_value(&result_val)
                    .map_err(|e| SubjectSoulStoreFailure::repair(format!("corrupt result: {e}")))?;
                result
                    .validate_contract()
                    .map_err(SubjectSoulStoreFailure::from_store)?;
                if result.identity != *identity
                    || result.committed_report.transaction_id.as_deref()
                        != Some(receipt.transaction_id.as_str())
                    || result.committed_report.durable_receipt_ref.as_deref()
                        != Some(receipt.audit_record_id.as_str())
                {
                    return Err(SubjectSoulStoreFailure::repair(
                        "stored Soul operation result disagrees with mutation receipt",
                    ));
                }
                if matches!(
                    identity.operation_kind(),
                    MemoryMutationOperationKind::VisualMemoryWithdrawal
                        | MemoryMutationOperationKind::RetiredSubjectResidueErase
                ) {
                    validate_composite_result(&receipt, Some(&result))
                        .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
                }
                let mut replayed = result.committed_report;
                replayed.outcome = SubjectSoulMutationOutcomeV1::Replayed;
                replayed.replayed = true;
                replayed
                    .validate_contract()
                    .map_err(|e| SubjectSoulStoreFailure::repair(e.reason))?;
                Ok(Some(replayed))
            }
            _ => Err(SubjectSoulStoreFailure::repair(
                "Subject Soul receipt/result pair is incomplete",
            )),
        }
    }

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
        let key = identity.storage_key();

        let mut pair = (None, None);
        self.storage
            .with_snapshot(|snap| {
                pair.0 = snap.get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, &key)?;
                pair.1 = snap.get_json(RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE, &key)?;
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

    /// Atomically commits a planned Subject Soul mutation (Provision, Lifecycle, Autonomous Cycle,
    /// Withdrawal, or Terminal Retirement) with runtime budget admission & idempotent replay.
    pub(crate) fn commit_subject_soul_mutation(
        &self,
        mut plan: SubjectSoulStoreMutationPlan,
        runtime_budget: &RuntimeBudgetReport,
    ) -> std::result::Result<SubjectSoulStoreMutationOutcome, SubjectSoulStoreFailure> {
        runtime_budget
            .validate_for_admission(current_unix_secs())
            .map_err(SubjectSoulStoreFailure::from_store)?;
        validate_commit_soul_receipt(&plan.receipt, &plan.durable_result)?;
        let quota = runtime_budget
            .retention_quota_report()
            .mutation_operation_receipts;
        if let Some(idem) = plan.batch.idempotency.as_mut() {
            idem.quota = Some(quota);
        }

        let learning_enqueued = plan.batch.mutations.iter().any(|m| match m {
            Mutation::PutJson { namespace, .. } => {
                namespace == POST_TURN_GOVERNANCE_JOB_NAMESPACE
                    || namespace == "procedural_feedback_jobs"
            }
            _ => false,
        });

        let commit = self
            .storage
            .commit(plan.batch)
            .map_err(SubjectSoulStoreFailure::from_store)?;

        if let Some(replayed_receipt) = commit.replayed_receipt {
            let key = plan.identity.storage_key();
            let raw = self
                .storage
                .get_json(SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE, &key)
                .map_err(SubjectSoulStoreFailure::from_store)?
                .ok_or_else(|| {
                    SubjectSoulStoreFailure::repair("replayed Soul operation result is missing")
                })?;
            let stored: SubjectSoulDurableOperationResultV1 = decode_value(&raw)
                .map_err(|e| SubjectSoulStoreFailure::repair(format!("corrupt result: {e}")))?;
            stored
                .validate_contract()
                .map_err(SubjectSoulStoreFailure::from_store)?;
            if stored.identity != plan.identity
                || stored.soul_id != plan.durable_result.soul_id
                || stored.committed_report.transaction_id.as_deref()
                    != Some(replayed_receipt.transaction_id.as_str())
                || stored.committed_report.durable_receipt_ref.as_deref()
                    != Some(replayed_receipt.audit_record_id.as_str())
            {
                return Err(SubjectSoulStoreFailure::repair(
                    "replayed Soul operation result disagrees with receipt or plan owner",
                ));
            }
            if matches!(
                plan.identity.operation_kind(),
                MemoryMutationOperationKind::VisualMemoryWithdrawal
                    | MemoryMutationOperationKind::RetiredSubjectResidueErase
            ) {
                validate_composite_result(&replayed_receipt, Some(&stored))
                    .map_err(|e| SubjectSoulStoreFailure::repair(e.to_string()))?;
            }
            let mut report = stored.committed_report;
            report.outcome = SubjectSoulMutationOutcomeV1::Replayed;
            report.replayed = true;
            report
                .validate_contract()
                .map_err(|e| SubjectSoulStoreFailure::repair(e.reason))?;
            return Ok(SubjectSoulStoreMutationOutcome {
                report,
                receipt: replayed_receipt,
                learning_work_enqueued: false,
            });
        }

        Ok(SubjectSoulStoreMutationOutcome {
            report: plan.durable_result.committed_report,
            receipt: plan.receipt,
            learning_work_enqueued: learning_enqueued,
        })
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

        let commit = self
            .storage
            .commit(plan.batch)
            .map_err(SubjectSoulStoreFailure::from_store)?;

        if let Some(replayed_receipt) = commit.replayed_receipt {
            let key = plan.identity.storage_key();
            let raw = self
                .storage
                .get_json(RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE, &key)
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
