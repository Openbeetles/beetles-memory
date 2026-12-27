//! Real cross-plane `TranscriptLifecycleHooks` wiring Soul, Perception, and Procedural
//! withdrawal/control cascades atomically inside `apply_scoped_transcript_lifecycle`.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    merge_subject_soul_source_lineage_v1, MemoryMutationOperationIdentity, SubjectSoulOwnerV1,
    SubjectSoulReadRequestV1, SubjectSoulReadSelectorV1, SubjectSoulReadViewV1,
    SubjectSoulSourceRefV1, SubjectSoulSourceWithdrawalIntentV1, TranscriptLifecycleRequest,
    TranscriptLifecycleTransition, TranscriptRedactionState, TranscriptTurnHeader,
    TranscriptTurnRecord,
};
use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

use crate::runtime::perception_store::withdrawal::{
    append_perception_soul_source_closure_in_snapshot,
    plan_perception_transcript_withdrawal_in_snapshot,
};
use crate::runtime::procedural_store::control_cascades::plan_transcript_control_in_snapshot;
use crate::runtime::procedural_store::selection::verify_receipt_in_snapshot;
use crate::runtime::procedural_store::source_withdrawal::plan_transcript_learning_lifecycle_in_snapshot;
use crate::runtime::recall_store::graph_facet::withdrawal_facts_in_snapshot;
use crate::runtime::soul_store::keys::SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE;
use crate::runtime::soul_store::read_snapshot::read_subject_soul_in_snapshot;
use crate::runtime::soul_store::withdrawal::{merge_json_preconditions, stage_source_withdrawal};
use crate::runtime::soul_store::SubjectSoulStoreFailure;
use crate::runtime::transcript_store::lifecycle::TranscriptLifecycleHooks;
use crate::storage::backend::StorageSnapshot;
use crate::storage::config::StoreCapacityBudget;
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, StoreEventScope, StorePhysicalOwningScope,
    WriteBatch, WritePrivilege,
};
use crate::storage::MemoryStorage;

pub(crate) struct SdkTranscriptLifecycleHooks {
    storage: MemoryStorage,
    scope: StoreEventScope,
    runtime_budget: RuntimeBudgetReport,
}

impl SdkTranscriptLifecycleHooks {
    pub(crate) fn new(
        storage: MemoryStorage,
        scope: StoreEventScope,
        runtime_budget: RuntimeBudgetReport,
    ) -> Self {
        Self {
            storage,
            scope,
            runtime_budget,
        }
    }

    fn plan_soul_withdrawal_in_snapshot(
        &self,
        snap: &dyn StorageSnapshot,
        request: &TranscriptLifecycleRequest,
        mounted_subject_id: &str,
        changed_records: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
        operation: &MemoryMutationOperationIdentity,
        now_secs: u64,
        batch: &mut WriteBatch,
    ) -> Result<()> {
        let mut owners =
            BTreeMap::<(String, String, String, u64), Vec<SubjectSoulSourceRefV1>>::new();
        for (before, after) in changed_records {
            if !before.permits_post_turn_learning() {
                continue;
            }
            let source = SubjectSoulSourceRefV1::from_transcript(before)
                .map_err(|e| Error::config("subject_soul_source_withdrawal", e.to_string()))?;
            if source.matches_transcript(after) {
                continue;
            }
            let Some(receipt) = before
                .learning_evidence
                .as_ref()
                .and_then(|ev| ev.selection_receipt.as_ref())
            else {
                continue;
            };
            let Some(admission) = &receipt.soul_source_admission else {
                continue;
            };
            verify_receipt_in_snapshot(snap, receipt)?;
            let owner = &admission.owner;
            if owner.memory_space_id != request.key.memory_space_id
                || owner.subject_id != mounted_subject_id
            {
                return Err(Error::config(
                    "subject_soul_source_withdrawal",
                    "transcript withdrawal differs from its admitted Soul owner",
                ));
            }
            let gen = admission
                .generation()
                .map_err(|e| Error::config("subject_soul_source_withdrawal", e.to_string()))?;
            owners
                .entry((
                    owner.memory_space_id.clone(),
                    owner.subject_id.clone(),
                    owner.soul_id.clone(),
                    gen,
                ))
                .or_default()
                .push(source);
        }

        for ((space, subject, soul_id, generation), sources) in owners {
            let owner = SubjectSoulOwnerV1 {
                memory_space_id: space,
                subject_id: subject,
                soul_id,
            };
            let current = read_subject_soul_in_snapshot(
                &self.storage,
                snap,
                &owner.memory_space_id,
                &owner.soul_id,
                &SubjectSoulReadRequestV1 {
                    target_subject_id: owner.subject_id.clone(),
                    selector: SubjectSoulReadSelectorV1::Current,
                    view: SubjectSoulReadViewV1::OperatorSafe,
                },
                None,
            )
            .map_err(SubjectSoulStoreFailure::into_store_error)?;
            let Some(head) = &current.head else {
                continue;
            };
            if head.generation != generation {
                continue;
            }
            let merged_sources = merge_subject_soul_source_lineage_v1(&owner, [&sources[..]])
                .map_err(|e| Error::config("subject_soul_source_withdrawal", e.to_string()))?;
            let retained = current.retained_withdrawal_materials()?;
            let intent = SubjectSoulSourceWithdrawalIntentV1 {
                operation_id: format!("soul-withdrawal:{}", operation.operation_id_digest()),
                actor_subject_id: request.requested_by.clone(),
                withdrawn_sources: merged_sources,
            };
            let Some(staged) =
                stage_source_withdrawal(&owner, &current, &retained, &intent, now_secs)?
            else {
                continue;
            };
            let ev_hash = format!(
                "{:x}",
                Sha256::digest(
                    format!(
                        "soul-withdrawal:{}:{}:{}",
                        staged.root_key, staged.intent_digest, now_secs
                    )
                    .as_bytes()
                )
            );
            let event = MemoryStoreEvent::new(
                format!("subject-soul-event:{}", &ev_hash[..32]),
                MemoryStoreEventKind::MemoryControl,
                StoreEventScope::system("subject_soul_source_withdrawal")
                    .with_memory_space(owner.memory_space_id.clone())
                    .with_subject(owner.subject_id.clone()),
                now_secs,
            )
            .with_plane(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE)
            .with_record_key(staged.root_key)
            .with_content_hash(staged.post_head.head_digest.clone())
            .with_payload("action", "source_withdrawal")
            .with_payload("source_review_required", "true");
            merge_json_preconditions(&mut batch.preconditions, staged.preconditions)?;
            batch.mutations.extend(staged.mutations);
            batch.mutations.push(Mutation::AppendEvent(event));
            batch.privilege = WritePrivilege::SoulGovernance;
        }
        Ok(())
    }
}

impl TranscriptLifecycleHooks for SdkTranscriptLifecycleHooks {
    fn plan_cross_plane_withdrawal(
        &self,
        snap: &dyn StorageSnapshot,
        request: &TranscriptLifecycleRequest,
        mounted_subject_id: &str,
        changed_records: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
        operation: &MemoryMutationOperationIdentity,
        batch: &mut WriteBatch,
    ) -> Result<()> {
        if changed_records.is_empty() {
            return Ok(());
        }
        let now_secs = request.requested_at.max(1);
        let mut scope = self.scope.clone();
        scope
            .memory_space_id
            .clone_from(&request.key.memory_space_id);
        scope.subject_id = mounted_subject_id.to_string();
        scope.physical_owning_scope = StorePhysicalOwningScope::Subject {
            mounted_subject_id: mounted_subject_id.to_string(),
        };
        scope.channel.clone_from(&request.key.channel_id);
        if scope.chat_id.is_empty() {
            scope.chat_id.clone_from(&request.key.conversation_id);
        }
        scope.conversation_id = Some(request.key.conversation_id.clone());

        // 1. Long-Term factual facet & Memory Graph withdrawal fence (fail closed if any live
        //    LongTermMemoryEntry cites a withdrawn turn until Stage S-3a-1b wires the
        //    StorageSnapshot-backed facet/graph withdrawal planners).
        let withdrawn_turn_keys: BTreeSet<String> = changed_records
            .iter()
            .filter(|(before, after)| {
                before.redaction_state == TranscriptRedactionState::RawAvailable
                    && after.redaction_state != TranscriptRedactionState::RawAvailable
            })
            .map(|(before, _)| {
                TranscriptTurnHeader::storage_key_for(&before.key, &before.subject, &before.turn_id)
            })
            .collect();
        if !withdrawn_turn_keys.is_empty() {
            let mut factual_preconditions = Vec::new();
            let referencing_facts = withdrawal_facts_in_snapshot(
                snap,
                &request.key.memory_space_id,
                &withdrawn_turn_keys,
                &BTreeSet::new(),
                self.runtime_budget.governed_state_budget.max_validity_joins,
                &mut factual_preconditions,
            )?;
            merge_json_preconditions(&mut batch.preconditions, factual_preconditions)?;
            if !referencing_facts.is_empty() {
                return Err(Error::config(
                    "transcript_factual_source_withdrawal",
                    "withdrawing transcript turns cited by long-term memory requires governed facet/graph withdrawal closure",
                ));
            }
        }

        // 2. Perception transcript dependent roots closure.
        let (perc_muts, perc_pres) =
            plan_perception_transcript_withdrawal_in_snapshot(snap, changed_records, &[])?;
        merge_json_preconditions(&mut batch.preconditions, perc_pres)?;
        batch.mutations.extend(perc_muts);

        // 3. Procedural learning lifecycle withdrawal (working continuity, jobs, skills, experiences).
        let proc_delta = plan_transcript_learning_lifecycle_in_snapshot(
            snap,
            &scope,
            &self.runtime_budget,
            changed_records,
            request.transition,
            now_secs,
        )?;
        merge_json_preconditions(&mut batch.preconditions, proc_delta.preconditions)?;
        batch.mutations.extend(proc_delta.mutations);
        if proc_delta.privilege != WritePrivilege::Standard {
            batch.privilege = proc_delta.privilege;
        }

        // 4. Procedural transcript control invalidation (validity root + reconciliation work).
        if matches!(
            request.transition,
            TranscriptLifecycleTransition::Mask | TranscriptLifecycleTransition::DeleteRaw
        ) {
            let capacity =
                StoreCapacityBudget::from_runtime_budget(self.runtime_budget.store_budget);
            plan_transcript_control_in_snapshot(
                snap,
                &scope,
                batch,
                Some(operation),
                now_secs,
                capacity,
            )?;
        }

        // 5. Subject Soul transcript source withdrawal closure.
        self.plan_soul_withdrawal_in_snapshot(
            snap,
            request,
            mounted_subject_id,
            changed_records,
            operation,
            now_secs,
            batch,
        )?;

        // 6. Refresh Perception reverse-dependent SoulRoot/SoulRevision edges after Soul withdrawal.
        append_perception_soul_source_closure_in_snapshot(
            snap,
            &mut batch.mutations,
            &mut batch.preconditions,
        )?;

        Ok(())
    }
}
