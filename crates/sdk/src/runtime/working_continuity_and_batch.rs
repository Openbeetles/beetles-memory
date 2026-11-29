use super::*;

use bm_core::memory::{
    distill_episodic_pulse_from_turn, effective_continuity_relationship_id,
    subject_working_continuity_key, SubjectWorkingContinuityV1, TranscriptLifecycleState,
    MAX_WORKING_CONTINUITY_PULSES_HOST, SUBJECT_WORKING_CONTINUITY_NAMESPACE,
};

use crate::{
    MemoryBriefProjectionRequest, MemoryConsolidationReport, MemoryConsolidationState,
    MemoryProceduralLearningIntentReport, MemoryProjectionOutput, MemoryProjectionRequest,
    MemoryTurnBatchFinalizeReport, MemoryTurnBatchFinalizeRequest, MemoryTurnFinalizeRequest,
};

const MAX_HOST_BATCH_FINALIZE_TURNS: usize = 64;
const MAX_HOST_WORKING_CONTINUITY_CHARS: usize = 960;

impl MemoryRuntime {
    pub fn project_brief(
        &self,
        request: MemoryBriefProjectionRequest,
    ) -> Result<MemoryProjectionOutput> {
        let brief_spec = (
            request.max_episodic_pulses as usize,
            request.max_factual_items as usize,
            request.include_procedural_hints,
        );
        self.project_with_perception_host_and_brief(
            MemoryProjectionRequest {
                binding: request.binding,
                temporal_operation: request.temporal_operation,
                user_query: request.user_query,
                system_max_len: request.system_max_len,
                recent_messages_limit: 0,
                pressure: request.pressure,
                mode_input: request.mode_input,
                structured_query_facets: request.structured_query_facets,
                tool_registry_refs: if request.include_procedural_hints {
                    request.tool_registry_refs
                } else {
                    Vec::new()
                },
            },
            None,
            None,
            Some(brief_spec),
        )
    }

    pub(super) fn active_human_actor_id(&self) -> Option<&str> {
        let actor = self.config.scoped_runtime.actor_subject_id.as_str();
        let mounted = self.config.scoped_runtime.mounted_subject_id.as_str();
        (actor != mounted).then_some(actor)
    }

    pub(super) fn active_continuity_relationship_id(&self) -> Option<&str> {
        effective_continuity_relationship_id(
            &self.config.scoped_runtime.mounted_subject_id,
            &self.config.scope.channel,
            &self.config.scope.chat_id,
            self.config.scoped_runtime.relationship_scope.as_ref(),
        )
    }

    pub(super) fn record_working_continuity_pulse_after_turn(
        &self,
        turn: &CanonicalTurnDelta,
        sequence: u64,
    ) -> Result<bool> {
        let Some(store) = self.config.store_platform.as_ref() else {
            return Ok(false);
        };
        let key = ConversationKey::from_delta(&self.config.memory_space_id, turn)?;
        let rel_id = self.active_continuity_relationship_id();
        let now = self.config.clock.now_secs().max(1);
        let Some(mut pulse) = distill_episodic_pulse_from_turn(&key, turn, sequence, rel_id, now)
        else {
            return Ok(false);
        };
        if pulse.actor_speaker_id.as_deref() == Some("user") {
            if let Some(actor_id) = self.active_human_actor_id() {
                pulse.actor_speaker_id = Some(actor_id.to_owned());
            }
        }
        let swc_key =
            subject_working_continuity_key(&self.config.memory_space_id, &self.config.subject_id);
        let existing_doc = store
            .read_json_docs_by_keys(
                SUBJECT_WORKING_CONTINUITY_NAMESPACE,
                std::slice::from_ref(&swc_key),
            )?
            .into_iter()
            .next();
        let (mut swc, precondition) = match existing_doc {
            Some(doc) => {
                let decoded: SubjectWorkingContinuityV1 =
                    bm_core::compact_runtime::json::from_value(doc.value.clone())
                        .map_err(|e| Error::config("subject_working_continuity", e.to_string()))?;
                (
                    decoded,
                    StoreJsonPrecondition::Exact {
                        namespace: SUBJECT_WORKING_CONTINUITY_NAMESPACE.to_owned(),
                        key: swc_key.clone(),
                        value: doc.value,
                    },
                )
            }
            None => (
                SubjectWorkingContinuityV1::new(
                    &self.config.memory_space_id,
                    &self.config.subject_id,
                ),
                StoreJsonPrecondition::Absent {
                    namespace: SUBJECT_WORKING_CONTINUITY_NAMESPACE.to_owned(),
                    key: swc_key.clone(),
                },
            ),
        };
        swc.record_pulse(pulse, MAX_WORKING_CONTINUITY_PULSES_HOST);
        swc.validate_contract()?;
        let next_val = bm_core::compact_runtime::json::to_value(&swc)
            .map_err(|e| Error::config("subject_working_continuity", e.to_string()))?;
        let budget = self.runtime_budget();
        let batch = StoreMutationBatch {
            transaction_id: format!("swc-{}:{}", key.conversation_id, turn.turn_id),
            operation: "subject_working_continuity.record".to_owned(),
            scope: self.memory_write_transaction_scope(),
            mutations: vec![StoreMutation::PutJson {
                namespace: SUBJECT_WORKING_CONTINUITY_NAMESPACE.to_owned(),
                key: swc_key.clone(),
                value: next_val,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: SUBJECT_WORKING_CONTINUITY_NAMESPACE.to_owned(),
                record_key: swc_key,
            }],
        };
        store.commit_governed_memory_transaction_with_blob_preconditions_and_runtime_budget(
            batch,
            &[precondition],
            &[],
            &budget,
        )?;
        Ok(true)
    }

    pub(super) fn load_filtered_working_continuity_prose(
        &self,
        include_same_conversation: bool,
        runtime_private_allowed: bool,
        max_pulses: usize,
        max_chars: usize,
    ) -> Result<Option<String>> {
        if !runtime_private_allowed || max_pulses == 0 {
            return Ok(None);
        }
        let Some(store) = self.config.store_platform.as_ref() else {
            return Ok(None);
        };
        let swc_key =
            subject_working_continuity_key(&self.config.memory_space_id, &self.config.subject_id);
        let Some(doc) = store
            .read_json_docs_by_keys(
                SUBJECT_WORKING_CONTINUITY_NAMESPACE,
                std::slice::from_ref(&swc_key),
            )?
            .into_iter()
            .next()
        else {
            return Ok(None);
        };
        let mut swc: SubjectWorkingContinuityV1 =
            bm_core::compact_runtime::json::from_value(doc.value)
                .map_err(|e| Error::config("subject_working_continuity", e.to_string()))?;
        let tx_store = self.config.platform.conversation_transcript_store();
        swc.pulses.retain(|p| {
            let Ok(ckey) = ConversationKey::new(
                self.config.memory_space_id.clone(),
                p.source_channel_id.clone(),
                p.source_conversation_id.clone(),
            ) else {
                return false;
            };
            tx_store
                .get_turn(&ckey, &self.config.subject_id, &p.source_turn_id)
                .ok()
                .flatten()
                .is_some_and(|rec| rec.lifecycle_state == TranscriptLifecycleState::Active)
        });
        let rel_id = self.active_continuity_relationship_id();
        Ok(swc.render_continuity_prose(
            &self.config.scope.channel,
            self.config.scope.conversation_id_or_chat_id(),
            include_same_conversation,
            self.active_human_actor_id(),
            rel_id,
            runtime_private_allowed,
            max_pulses,
            max_chars.min(MAX_HOST_WORKING_CONTINUITY_CHARS),
        ))
    }

    pub fn finalize_turn_batch(
        &self,
        request: MemoryTurnBatchFinalizeRequest,
    ) -> Result<MemoryTurnBatchFinalizeReport> {
        if request.items.is_empty() || request.items.len() > MAX_HOST_BATCH_FINALIZE_TURNS {
            return Err(Error::invalid_input(
                "finalize_turn_batch",
                "batch turn count must be between 1 and 64",
            ));
        }
        let mut seen_ids = BTreeSet::new();
        for item in &request.items {
            if !seen_ids.insert(item.turn.turn_id.as_str()) {
                return Err(Error::invalid_input(
                    "finalize_turn_batch",
                    "duplicate turn_id inside finalize_turn_batch request",
                ));
            }
        }
        let mut committed_count = 0usize;
        let mut replayed_count = 0usize;
        let mut turn_reports = Vec::with_capacity(request.items.len());
        let mut pulses_recorded = 0usize;
        let mut last_consolidation = MemoryConsolidationReport {
            state: MemoryConsolidationState::NotScheduled,
            job_id: None,
            reason: "batch_empty".to_owned(),
        };
        let mut last_procedural = MemoryProceduralLearningIntentReport {
            state: MemoryConsolidationState::NotScheduled,
            job_id: None,
            reason: "batch_empty".to_owned(),
        };
        let mut last_lifecycle = None;
        for item in request.items {
            let out = self.finalize_turn(MemoryTurnFinalizeRequest {
                turn: item.turn,
                learning: item.learning,
                pressure: request.pressure,
                mode_input: request.mode_input,
            })?;
            if let Some(tx) = out.transcript_commit {
                if tx.committed {
                    committed_count += 1;
                    pulses_recorded += 1;
                } else {
                    replayed_count += 1;
                }
                turn_reports.push(tx);
            }
            if out.memory_consolidation.state != MemoryConsolidationState::NotScheduled
                || last_consolidation.job_id.is_none()
            {
                last_consolidation = out.memory_consolidation;
            }
            if out.procedural_learning.state != MemoryConsolidationState::NotScheduled
                || last_procedural.job_id.is_none()
            {
                last_procedural = out.procedural_learning;
            }
            last_lifecycle = Some(out.lifecycle_report);
        }
        Ok(MemoryTurnBatchFinalizeReport {
            committed_count,
            replayed_count,
            turn_reports,
            working_continuity_pulses_recorded: pulses_recorded,
            memory_consolidation: last_consolidation,
            procedural_learning: last_procedural,
            lifecycle_report: last_lifecycle.expect("non-empty batch"),
        })
    }
}
