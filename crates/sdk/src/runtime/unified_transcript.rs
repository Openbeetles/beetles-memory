use super::*;
use crate::ops::{
    V32AppendTurnItemsReport, V32BeginTurnReport, V32DurableMutationExecution, V32FinishTurnReport,
    V32TransitionLifecycleReport,
};
use bm_core::memory::{
    AppendTurnItemsIntent, BeginTurnIntent, ConversationKey, ConversationMeta,
    CreateConversationIntent, FinishTurnIntent, MemoryMutationOperationIdentity,
    PerceptionReplyEvidenceV1, PerceptionRetentionCeiling, PostTurnLearningInputV3,
    ReadTranscriptBlobQuery, TranscriptBlobContent, TranscriptItemCursor, TranscriptItemInput,
    TranscriptItemPayload, TranscriptItemRecord, TranscriptLifecycleGranularity,
    TranscriptLifecycleState, TranscriptLifecycleTransition, TranscriptPerceptionItemUse,
    TranscriptRedactionState, TranscriptReplayView, TranscriptTurnView, TurnExecutionObservation,
    TurnExecutionObservationQuery, TurnExecutionObservationView, TurnTerminalStatus,
    UpdateConversationMetaIntent, WorkMilestonePhase,
};
use sha2::{Digest, Sha256};

fn durable_intent_digest<T: serde::Serialize>(domain: &str, intent: &T) -> Result<String> {
    let bytes = bm_core::compact_runtime::json::to_vec(intent)
        .map_err(|e| Error::config("v32_durable_intent", e.to_string()))?;
    let mut hasher = Sha256::new();
    hasher.update(domain.as_bytes());
    hasher.update(b"\0");
    hasher.update(&bytes);
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

impl MemoryRuntime {
    fn enforce_v32_memory_space(
        &self,
        operation: &'static str,
        memory_space_id: &str,
    ) -> Result<()> {
        if memory_space_id != self.config.memory_space_id {
            return Err(Error::config_code(operation, "cross_memory_space_denied"));
        }
        Ok(())
    }

    pub fn create_conversation(
        &self,
        mut intent: CreateConversationIntent,
    ) -> Result<ConversationMeta> {
        const OP: &str = "write.conversation.create";
        self.ensure_visible(OP, self.capabilities.write)?;
        self.enforce_v32_memory_space(OP, &intent.key.memory_space_id)?;
        if intent.now_secs == 0 {
            intent.now_secs = self.config.clock.now_secs().max(1);
        }
        let platform = &self.config.store_platform;
        let meta = platform.transcript_store().create_conversation(
            &self.config.subject_id,
            &intent,
            Some(&self.transcript_access_scope()?),
        )?;
        self.audit(OP, true, "conversation_created");
        Ok(meta)
    }

    pub fn update_conversation_meta(
        &self,
        mut intent: UpdateConversationMetaIntent,
    ) -> Result<ConversationMeta> {
        const OP: &str = "write.conversation.update";
        self.ensure_visible(OP, self.capabilities.write)?;
        self.enforce_v32_memory_space(OP, &intent.key.memory_space_id)?;
        if intent.now_secs == 0 {
            intent.now_secs = self.config.clock.now_secs().max(1);
        }
        let platform = &self.config.store_platform;
        let meta = platform.transcript_store().update_conversation_meta(
            &self.config.subject_id,
            &intent,
            Some(&self.transcript_access_scope()?),
        )?;
        self.audit(OP, true, "conversation_meta_updated");
        Ok(meta)
    }

    pub fn begin_turn(&self, mut intent: BeginTurnIntent) -> Result<V32BeginTurnReport> {
        const OP: &str = "write.turn.begin";
        self.ensure_visible(OP, self.capabilities.write)?;
        self.enforce_v32_memory_space(OP, &intent.key.memory_space_id)?;
        if intent.now_secs == 0 {
            intent.now_secs = self.config.clock.now_secs().max(1);
        }
        let budget = self.runtime_budget().transcript_governance_budget;
        let platform = &self.config.store_platform;
        let (source_scope, learning_ceiling) =
            self.resolve_v32_turn_governance_scope(&mut intent.mounted_relationship_id)?;
        let (report, stale_without_visual_uses) =
            platform.transcript_store().begin_turn_with_scope(
                &self.config.subject_id,
                &intent,
                &budget,
                source_scope,
                Some(learning_ceiling),
            )?;
        if let (Some(stale_id), Some(stale_without_visual_uses)) = (
            report.auto_interrupted_turn_id.as_deref(),
            stale_without_visual_uses,
        ) {
            self.settle_unified_visual_turn(&intent.key, stale_id, stale_without_visual_uses)?;
        }
        self.audit(
            OP,
            true,
            if report.already_committed {
                "turn_begin_idempotent"
            } else {
                "turn_opened"
            },
        );
        Ok(report)
    }

    pub fn append_turn_items(
        &self,
        mut intent: AppendTurnItemsIntent,
    ) -> Result<V32AppendTurnItemsReport> {
        const OP: &str = "write.turn.append";
        self.ensure_visible(OP, self.capabilities.write)?;
        self.enforce_v32_memory_space(OP, &intent.key.memory_space_id)?;
        if intent.now_secs == 0 {
            intent.now_secs = self.config.clock.now_secs().max(1);
        }
        let budget = self.runtime_budget().transcript_governance_budget;
        let platform = &self.config.store_platform;
        self.authorize_unified_turn(platform, &intent.key, &intent.turn_id)?;
        self.attach_live_visual_and_external_taint(platform, &mut intent)?;
        let report = platform.transcript_store().append_turn_items(
            &self.config.subject_id,
            &intent,
            &budget,
        )?;
        self.audit(
            OP,
            true,
            if report.already_applied {
                "turn_append_idempotent"
            } else {
                "turn_items_appended"
            },
        );
        Ok(report)
    }

    pub fn finish_turn(
        &self,
        mut intent: FinishTurnIntent,
        procedural_submission: Option<&crate::MemoryProceduralSubmissionCapability>,
    ) -> Result<V32FinishTurnReport> {
        const OP: &str = "write.turn.finish";
        self.ensure_visible(OP, self.capabilities.write)?;
        self.enforce_v32_memory_space(OP, &intent.key.memory_space_id)?;
        if intent.now_secs == 0 {
            intent.now_secs = self.config.clock.now_secs().max(1);
        }
        let budget = self.runtime_budget().transcript_governance_budget;
        let platform = &self.config.store_platform;
        self.authorize_unified_turn(platform, &intent.key, &intent.turn_id)?;
        let fallback_chat_id = (intent.key.channel_id == self.config.scope.channel)
            .then_some(self.config.scope.chat_id.as_str());
        let mut admit = |header: &bm_core::memory::TranscriptTurnHeader,
                         all_items: &[TranscriptItemRecord]| {
            let Some(input) = intent.learning_input.as_deref() else {
                return Ok(None);
            };
            self.admit_v32_turn_learning_input(
                platform,
                header,
                all_items,
                intent.terminal_status,
                input,
                procedural_submission,
            )
            .map(|(evidence, proof)| Some((evidence, Vec::new(), proof)))
        };
        let report = platform.transcript_store().finish_turn_with_chat_id(
            &self.config.subject_id,
            &intent,
            &budget,
            fallback_chat_id,
            Some(&mut admit),
        )?;
        if report.permits_post_turn_learning {
            self.enqueue_post_turn_learning_for_v32_turn(platform, &report.header)?;
        }
        self.settle_unified_visual_turn(
            &intent.key,
            &intent.turn_id,
            report.header.perception_source_uses.is_empty(),
        )?;
        self.audit(OP, true, "turn_settled");
        Ok(report)
    }

    pub fn create_conversation_durable(
        &self,
        mut intent: CreateConversationIntent,
        operation: MemoryMutationOperationIdentity,
    ) -> Result<V32DurableMutationExecution<ConversationMeta>> {
        const OP: &str = "write.conversation.create";
        self.ensure_visible(OP, self.capabilities.write)?;
        self.enforce_v32_memory_space(OP, &intent.key.memory_space_id)?;
        if operation.operation_kind()
            != bm_core::memory::MemoryMutationOperationKind::CreateConversation
        {
            return Err(Error::invalid_input_code(
                "transcript_operation",
                "operation_kind_mismatch",
            ));
        }
        let operation = operation
            .bind_runtime_subjects(self.scoped_runtime(), &self.transcript_access_scope()?)?;
        let intent_digest = durable_intent_digest(
            "v32_create_conversation_durable_v1",
            &(&self.transcript_access_scope()?, &intent),
        )?;
        if intent.now_secs == 0 {
            intent.now_secs = self.config.clock.now_secs().max(1);
        }
        let platform = &self.config.store_platform;
        let exec = platform.transcript_store().create_conversation_durable(
            &self.config.subject_id,
            &intent,
            &self.transcript_access_scope()?,
            &operation,
            &intent_digest,
        )?;
        self.audit(OP, true, "conversation_created");
        Ok(exec)
    }

    pub fn update_conversation_meta_durable(
        &self,
        mut intent: UpdateConversationMetaIntent,
        operation: MemoryMutationOperationIdentity,
    ) -> Result<V32DurableMutationExecution<ConversationMeta>> {
        const OP: &str = "write.conversation.update";
        self.ensure_visible(OP, self.capabilities.write)?;
        self.enforce_v32_memory_space(OP, &intent.key.memory_space_id)?;
        if operation.operation_kind()
            != bm_core::memory::MemoryMutationOperationKind::UpdateConversationMeta
        {
            return Err(Error::invalid_input_code(
                "transcript_operation",
                "operation_kind_mismatch",
            ));
        }
        let operation = operation
            .bind_runtime_subjects(self.scoped_runtime(), &self.transcript_access_scope()?)?;
        let intent_digest = durable_intent_digest(
            "v32_update_conversation_meta_durable_v1",
            &(&self.transcript_access_scope()?, &intent),
        )?;
        if intent.now_secs == 0 {
            intent.now_secs = self.config.clock.now_secs().max(1);
        }
        let platform = &self.config.store_platform;
        let exec = platform
            .transcript_store()
            .update_conversation_meta_durable(
                &self.config.subject_id,
                &intent,
                &self.transcript_access_scope()?,
                &operation,
                &intent_digest,
            )?;
        self.audit(OP, true, "conversation_meta_updated");
        Ok(exec)
    }

    pub fn begin_turn_durable(
        &self,
        mut intent: BeginTurnIntent,
        operation: MemoryMutationOperationIdentity,
    ) -> Result<V32DurableMutationExecution<V32BeginTurnReport>> {
        const OP: &str = "write.turn.begin";
        self.ensure_visible(OP, self.capabilities.write)?;
        self.enforce_v32_memory_space(OP, &intent.key.memory_space_id)?;
        if operation.operation_kind() != bm_core::memory::MemoryMutationOperationKind::BeginTurn {
            return Err(Error::invalid_input_code(
                "transcript_operation",
                "operation_kind_mismatch",
            ));
        }
        let operation = operation
            .bind_runtime_subjects(self.scoped_runtime(), &self.transcript_access_scope()?)?;
        let intent_digest = durable_intent_digest(
            "v32_begin_turn_durable_v1",
            &(&self.transcript_access_scope()?, &intent),
        )?;
        if intent.now_secs == 0 {
            intent.now_secs = self.config.clock.now_secs().max(1);
        }
        let budget = self.runtime_budget().transcript_governance_budget;
        let platform = &self.config.store_platform;
        let (source_scope, learning_ceiling) =
            self.resolve_v32_turn_governance_scope(&mut intent.mounted_relationship_id)?;
        let (exec, stale_without_visual_uses) =
            platform.transcript_store().begin_turn_durable_with_scope(
                &self.config.subject_id,
                &intent,
                &budget,
                source_scope,
                Some(learning_ceiling),
                &operation,
                &intent_digest,
            )?;
        if let (Some(stale_id), Some(stale_without_visual_uses)) = (
            exec.report
                .as_ref()
                .and_then(|report| report.auto_interrupted_turn_id.as_deref()),
            stale_without_visual_uses,
        ) {
            self.settle_unified_visual_turn(&intent.key, stale_id, stale_without_visual_uses)?;
        }
        self.audit(OP, true, "turn_opened");
        Ok(exec)
    }

    pub fn append_turn_items_durable(
        &self,
        mut intent: AppendTurnItemsIntent,
        operation: MemoryMutationOperationIdentity,
    ) -> Result<V32DurableMutationExecution<V32AppendTurnItemsReport>> {
        const OP: &str = "write.turn.append";
        self.ensure_visible(OP, self.capabilities.write)?;
        self.enforce_v32_memory_space(OP, &intent.key.memory_space_id)?;
        if operation.operation_kind()
            != bm_core::memory::MemoryMutationOperationKind::AppendTurnItems
            && !(operation.operation_kind()
                == bm_core::memory::MemoryMutationOperationKind::RecordWorkMilestone
                && matches!(
                    intent.items.as_slice(),
                    [TranscriptItemInput::WorkMilestone { .. }]
                ))
        {
            return Err(Error::invalid_input_code(
                "transcript_operation",
                "operation_kind_mismatch",
            ));
        }
        let operation = operation
            .bind_runtime_subjects(self.scoped_runtime(), &self.transcript_access_scope()?)?;
        let intent_digest = format!(
            "sha256:{}",
            intent
                .append_commitment(Some(&self.transcript_access_scope()?))?
                .1
        );
        if intent.now_secs == 0 {
            intent.now_secs = self.config.clock.now_secs().max(1);
        }
        let budget = self.runtime_budget().transcript_governance_budget;
        let platform = &self.config.store_platform;
        self.authorize_unified_turn(platform, &intent.key, &intent.turn_id)?;
        self.attach_live_visual_and_external_taint(platform, &mut intent)?;
        let exec = platform.transcript_store().append_turn_items_durable(
            &self.config.subject_id,
            &intent,
            &budget,
            &operation,
            &intent_digest,
        )?;
        self.audit(OP, true, "turn_items_appended");
        Ok(exec)
    }

    pub fn finish_turn_durable(
        &self,
        mut intent: FinishTurnIntent,
        operation: MemoryMutationOperationIdentity,
        procedural_submission: Option<&crate::MemoryProceduralSubmissionCapability>,
    ) -> Result<V32DurableMutationExecution<V32FinishTurnReport>> {
        const OP: &str = "write.turn.finish";
        self.ensure_visible(OP, self.capabilities.write)?;
        self.enforce_v32_memory_space(OP, &intent.key.memory_space_id)?;
        if operation.operation_kind() != bm_core::memory::MemoryMutationOperationKind::FinishTurn {
            return Err(Error::invalid_input_code(
                "transcript_operation",
                "operation_kind_mismatch",
            ));
        }
        let operation = operation
            .bind_runtime_subjects(self.scoped_runtime(), &self.transcript_access_scope()?)?;
        let producer_revision_ref = procedural_submission
            .map(|cap| cap.binding.revision_ref())
            .transpose()?;
        let intent_digest = durable_intent_digest(
            "v32_finish_turn_durable_v1",
            &(
                &self.transcript_access_scope()?,
                &intent,
                &producer_revision_ref,
            ),
        )?;
        if intent.now_secs == 0 {
            intent.now_secs = self.config.clock.now_secs().max(1);
        }
        let budget = self.runtime_budget().transcript_governance_budget;
        let platform = &self.config.store_platform;
        self.authorize_unified_turn(platform, &intent.key, &intent.turn_id)?;
        let fallback_chat_id = (intent.key.channel_id == self.config.scope.channel)
            .then_some(self.config.scope.chat_id.as_str());
        let mut admit = |header: &bm_core::memory::TranscriptTurnHeader,
                         all_items: &[TranscriptItemRecord]| {
            let Some(input) = intent.learning_input.as_deref() else {
                return Ok(None);
            };
            self.admit_v32_turn_learning_input(
                platform,
                header,
                all_items,
                intent.terminal_status,
                input,
                procedural_submission,
            )
            .map(|(evidence, proof)| Some((evidence, Vec::new(), proof)))
        };
        let exec = platform
            .transcript_store()
            .finish_turn_durable_with_chat_id(
                &self.config.subject_id,
                &intent,
                &budget,
                &operation,
                &intent_digest,
                fallback_chat_id,
                Some(&mut admit),
            )?;
        if let Some(report) = exec
            .report
            .as_ref()
            .filter(|report| report.permits_post_turn_learning)
        {
            self.enqueue_post_turn_learning_for_v32_turn(platform, &report.header)?;
        }
        if let Some(report) = exec.report.as_ref() {
            self.settle_unified_visual_turn(
                &intent.key,
                &intent.turn_id,
                report.header.perception_source_uses.is_empty(),
            )?;
        }
        self.audit(OP, true, "turn_settled");
        Ok(exec)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_work_milestone_durable(
        &self,
        key: ConversationKey,
        turn_id: String,
        run_id: String,
        title: String,
        phase: WorkMilestonePhase,
        summary: String,
        artifact_ids: Vec<String>,
        observed_at: u64,
        operation: MemoryMutationOperationIdentity,
    ) -> Result<V32DurableMutationExecution<V32AppendTurnItemsReport>> {
        let now_secs = if observed_at == 0 {
            self.config.clock.now_secs().max(1)
        } else {
            observed_at
        };
        let intent = AppendTurnItemsIntent {
            key,
            turn_id,
            append_op_id: format!("milestone:{}", operation.storage_key()),
            items: vec![TranscriptItemInput::WorkMilestone {
                run_id,
                title,
                phase,
                summary,
                artifact_ids,
                observed_at: now_secs,
                reply_to_item_id: None,
                actor: None,
            }],
            perception_source_uses: Vec::new(),
            external_content_manifest: None,
            now_secs,
        };
        self.append_turn_items_durable(intent, operation)
    }

    pub fn finalize_unified_turn(
        &self,
        mut begin: BeginTurnIntent,
        follow_up_items: Vec<TranscriptItemInput>,
        terminal_status: TurnTerminalStatus,
        execution_observation: Option<Box<TurnExecutionObservation>>,
        learning_input: Option<Box<PostTurnLearningInputV3>>,
        procedural_submission: Option<&crate::MemoryProceduralSubmissionCapability>,
    ) -> Result<V32FinishTurnReport> {
        const OP: &str = "write.turn.finalize";
        self.ensure_visible(OP, self.capabilities.write)?;
        self.enforce_v32_memory_space(OP, &begin.key.memory_space_id)?;
        let now_secs = if begin.now_secs == 0 {
            self.config.clock.now_secs().max(1)
        } else {
            begin.now_secs
        };
        begin.now_secs = now_secs;
        let budget = self.runtime_budget().transcript_governance_budget;
        let platform = &self.config.store_platform;
        let (source_scope, learning_ceiling) =
            self.resolve_v32_turn_governance_scope(&mut begin.mounted_relationship_id)?;
        let fallback_chat_id = (begin.key.channel_id == self.config.scope.channel)
            .then_some(self.config.scope.chat_id.as_str());
        let learning_input_ref = learning_input.clone();
        let mut admit = |header: &bm_core::memory::TranscriptTurnHeader,
                         all_items: &[TranscriptItemRecord]| {
            let Some(input) = learning_input_ref.as_deref() else {
                return Ok(None);
            };
            self.admit_v32_turn_learning_input(
                platform,
                header,
                all_items,
                terminal_status,
                input,
                procedural_submission,
            )
            .map(|(evidence, proof)| Some((evidence, Vec::new(), proof)))
        };
        let (report, auto_interrupted) = platform.transcript_store().finalize_unified_turn_atomic(
            &self.config.subject_id,
            &begin,
            &follow_up_items,
            terminal_status,
            execution_observation,
            learning_input,
            None,
            source_scope,
            Some(learning_ceiling),
            fallback_chat_id,
            &budget,
            now_secs,
            Some(&mut admit),
        )?;
        if report.permits_post_turn_learning {
            self.enqueue_post_turn_learning_for_v32_turn(platform, &report.header)?;
        }
        if let Some((stale_id, stale_without_visual_uses)) = auto_interrupted {
            self.settle_unified_visual_turn(&begin.key, &stale_id, stale_without_visual_uses)?;
        }
        self.settle_unified_visual_turn(
            &begin.key,
            &begin.turn_id,
            report.header.perception_source_uses.is_empty(),
        )?;
        self.audit(OP, true, "turn_finalized_unified_atomic");
        Ok(report)
    }

    fn matches_mounted_visual_conversation(&self, key: &ConversationKey) -> bool {
        key.channel_id == self.config.scope.channel
            && key.conversation_id == self.config.scope.conversation_id_or_chat_id()
    }

    fn settle_unified_visual_turn(
        &self,
        key: &ConversationKey,
        turn_id: &str,
        settled_without_visual_uses: bool,
    ) -> Result<()> {
        if !self.matches_mounted_visual_conversation(key) {
            return Ok(());
        }
        if self.is_visual_turn_suppressed(turn_id)? || settled_without_visual_uses {
            let _ = self.downgrade_visual_turn_taint_to_current_turn(turn_id)?;
        }
        self.clear_settled_visual_turn(turn_id)
    }

    fn resolve_v32_turn_governance_scope(
        &self,
        requested_relationship_id: &mut Option<String>,
    ) -> Result<(
        Option<Box<bm_core::memory::PrivateFactScope>>,
        bm_core::memory::authorization::LearningControls,
    )> {
        let resolved = self.transcript_access_scope()?;
        let mounted = resolved
            .relationship()
            .map(|edge| edge.relationship_id.as_str());
        if requested_relationship_id
            .as_deref()
            .is_some_and(|id| Some(id) != mounted)
        {
            return Err(Error::conflict("turn.governance", "relationship_mismatch"));
        }
        *requested_relationship_id = mounted.map(str::to_owned);
        let scope = Some(Box::new(resolved));
        let ceiling = self
            .config
            .subject_registry
            .learning_controls(&self.config.subject_id);
        Ok((scope, ceiling))
    }

    fn enqueue_post_turn_learning_for_v32_turn(
        &self,
        platform: &StorePlatform,
        header: &bm_core::memory::TranscriptTurnHeader,
    ) -> Result<()> {
        let Some(record) = platform.conversation_transcript_store().get_turn(
            &header.key,
            &self.config.subject_id,
            &header.turn_id,
        )?
        else {
            return Ok(());
        };
        if !record.permits_post_turn_learning() {
            return Ok(());
        }
        // Distill and record SubjectWorkingContinuity pulse in exact parity with legacy finalize_turn.
        let swc_delta = bm_core::memory::CanonicalTurnDelta {
            turn_id: record.turn_id.clone(),
            conversation: bm_core::memory::ConversationScope {
                channel: record.key.channel_id.clone(),
                chat_id: record.session_chat_id.clone(),
                conversation_id: Some(record.key.conversation_id.clone()),
            },
            subject: record.subject.clone(),
            delivery_status: record.delivery_status,
            source: record.source.clone(),
            actor: Some(record.actor.clone()),
            input_messages: record
                .input_messages
                .iter()
                .map(|m| bm_core::memory::TranscriptInputMessage {
                    role: m.role.clone(),
                    content: m.content.clone(),
                    authority: m.authority,
                    observed_at: m.observed_at,
                    speaker_kind: m.actor.speaker_kind.clone(),
                    speaker_id: m.actor.speaker_id.clone(),
                })
                .collect(),
            assistant_messages: record
                .assistant_messages
                .iter()
                .map(|a| bm_core::memory::TranscriptAssistantMessage {
                    message: bm_core::memory::TranscriptInputMessage {
                        role: a.message.role.clone(),
                        content: a.message.content.clone(),
                        authority: a.message.authority,
                        observed_at: a.message.observed_at,
                        speaker_kind: a.message.actor.speaker_kind.clone(),
                        speaker_id: a.message.actor.speaker_id.clone(),
                    },
                    settlement: a.settlement,
                })
                .collect(),
            tool_observations: record.tool_observations.clone(),
            external_content_used: record.external_content_used,
            candidate_ids: record.candidate_ids.clone(),
        };
        let _ = self.record_working_continuity_pulse_after_turn(&swc_delta, record.sequence)?;
        let now_secs = self.config.clock.now_secs().max(1);
        let identity = bm_core::memory::PostTurnGovernanceIdentityV2::new(
            &record.key.memory_space_id,
            &self.config.subject_id,
            &record.key.channel_id,
            &record.session_chat_id,
            &record.key.conversation_id,
            &record.turn_id,
        )?;
        let runtime_binding_digest = self.current_runtime_binding_digest();
        let execution_binding = self
            .resolve_current_governance_binding()?
            .unwrap_or(bm_core::memory::PostTurnGovernanceExecutionBindingV1::Unbound);
        let semantic_job = bm_core::memory::PostTurnGovernanceJob::pending(
            identity,
            record.sequence,
            bm_core::memory::post_turn_governance_transcript_digest(&record)?,
            runtime_binding_digest,
            execution_binding,
            bm_core::memory::PostTurnGovernancePrivacyAuthorityV1 {
                policy_schema_version: 1,
                exact_policy_digest: self.current_privacy_digest(),
            },
            record.candidate_ids.clone(),
            u32::try_from(record.tool_observations.len()).unwrap_or(u32::MAX),
            5,
            now_secs,
        )?;
        let visual_governance = !record.perception_source_uses.is_empty();
        let procedural_job = if visual_governance {
            None
        } else {
            self.build_procedural_job_from_transcript(&record, &record.session_chat_id, now_secs)?
        };
        let scope = StoreEventScope::new(
            &self.config.identity.agent_id,
            &self.config.subject_id,
            &record.key.channel_id,
            &record.session_chat_id,
        )
        .with_memory_space(record.key.memory_space_id.clone())
        .with_conversation(record.key.conversation_id.clone());
        let (semantic_outcome, procedural_outcome) =
            crate::runtime::procedural_store::job_lifecycle::ensure_post_turn_learning_intents(
                platform.storage(),
                &scope,
                &self.runtime_budget(),
                &semantic_job,
                procedural_job.as_ref(),
                now_secs,
                &[],
            )?;
        if semantic_outcome == crate::runtime::governance_store::GovernanceIntentEnsureOutcome::Created
            || procedural_outcome
                == Some(
                    crate::runtime::procedural_store::job_lifecycle::ProceduralIntentEnsureOutcome::Created,
                )
        {
            self.notify_learning_wake_sinks();
        }
        Ok(())
    }

    fn attach_live_visual_and_external_taint(
        &self,
        _platform: &StorePlatform,
        intent: &mut AppendTurnItemsIntent,
    ) -> Result<()> {
        if !self.visual_sdk_profile_supported()
            || !self.matches_mounted_visual_conversation(&intent.key)
        {
            return Ok(());
        }
        if intent.external_content_manifest.is_none() {
            intent.external_content_manifest =
                self.turn_external_content_manifest(&intent.turn_id)?;
        }
        let (retention, candidates) =
            self.visual_turn_episode_candidates(&intent.turn_id, false)?;
        if !candidates.is_empty() {
            // Defer exact item_seq anchoring to inside the store transaction lock (`first_affected_item_seq = 0`).
            for (intake, _) in candidates {
                let Some(delivery) = intake.episode.delivery.as_ref() else {
                    continue;
                };
                let usage = TranscriptPerceptionItemUse {
                    source: intake.episode.source_ref()?,
                    first_affected_item_seq: 0,
                    delivery: PerceptionReplyEvidenceV1::HostAttested {
                        receipt_digest: delivery.receipt_sha256.clone(),
                    },
                };
                if !intent.perception_source_uses.iter().any(|existing| {
                    existing.source == usage.source && existing.delivery == usage.delivery
                }) {
                    intent.perception_source_uses.push(usage);
                }
            }
        }
        if retention == Some(PerceptionRetentionCeiling::CurrentTurn)
            && intent.perception_source_uses.is_empty()
        {
            for item in &mut intent.items {
                if let TranscriptItemInput::AssistantMessage {
                    external_content, ..
                } = item
                {
                    *external_content = true;
                }
            }
        }
        Ok(())
    }

    pub fn read_conversation_meta(
        &self,
        key: &ConversationKey,
    ) -> Result<Option<ConversationMeta>> {
        const OP: &str = "query.conversation.meta";
        self.ensure_visible(OP, self.capabilities.transcript_replay)?;
        self.enforce_v32_memory_space(OP, &key.memory_space_id)?;
        let platform = &self.config.store_platform;
        platform.transcript_store().read_conversation_meta(
            &self.config.subject_id,
            key,
            Some(&self.transcript_access_scope()?),
        )
    }

    pub fn bind_gateway_response_turn(
        &self,
        response_id: &str,
        key: &ConversationKey,
        turn_id: &str,
    ) -> Result<()> {
        const OP: &str = "write.gateway.response_turn_map";
        self.ensure_visible(OP, self.capabilities.write)?;
        self.enforce_v32_memory_space(OP, &key.memory_space_id)?;
        let platform = &self.config.store_platform;
        let now_secs = self.config.clock.now_secs().max(1);
        platform.transcript_store().bind_gateway_response_turn(
            &self.transcript_access_scope()?,
            response_id,
            key,
            turn_id,
            now_secs,
        )
    }

    pub fn lookup_gateway_response_turn(
        &self,
        response_id: &str,
    ) -> Result<Option<(ConversationKey, String)>> {
        const OP: &str = "query.gateway.response_turn_map";
        self.ensure_visible(OP, self.capabilities.transcript_replay)?;
        let platform = &self.config.store_platform;
        platform
            .transcript_store()
            .lookup_gateway_response_turn(&self.transcript_access_scope()?, response_id)
    }

    fn authorize_unified_turn(
        &self,
        platform: &StorePlatform,
        key: &ConversationKey,
        id: &str,
    ) -> Result<()> {
        let head = platform
            .transcript_store()
            .read_turn_items_page(&self.config.subject_id, key, id, None, 0)?
            .header;
        if !self.transcript_access_scope()?.permits_turn_header(&head) {
            return Err(Error::not_found("transcript", "turn not found"));
        }
        Ok(())
    }
    pub fn read_turn_items_page(
        &self,
        key: &ConversationKey,
        turn_id: &str,
        cursor: Option<&TranscriptItemCursor>,
        page_size: usize,
        view: TranscriptReplayView,
    ) -> Result<TranscriptTurnView> {
        const OP: &str = "query.transcript.turn_items";
        self.ensure_transcript_query_visible(OP, self.capabilities.transcript_replay, view)?;
        self.enforce_v32_memory_space(OP, &key.memory_space_id)?;
        let max_batch = self
            .runtime_budget()
            .transcript_governance_budget
            .max_items_per_append_batch
            .max(1);
        let bounded = if page_size == 0 {
            0
        } else {
            page_size.min(max_batch)
        };
        let platform = &self.config.store_platform;
        let mut turn_view = platform.transcript_store().read_turn_items_page(
            &self.config.subject_id,
            key,
            turn_id,
            cursor,
            bounded,
        )?;
        if !self
            .transcript_access_scope()?
            .permits_turn_header(&turn_view.header)
        {
            return Err(Error::not_found(OP, "turn not found"));
        }
        for item in &mut turn_view.items_page.items {
            item.project_for_transcript_view(view, turn_view.header.redaction_state);
        }
        if view == TranscriptReplayView::ModelContext {
            sanitize_turn_view_for_model_context(&mut turn_view);
        }
        // Settled observations are internal derived material and can refer to a masked
        // item outside this page. Only the authorized item projection may disclose it.
        if let Some(summary) = turn_view.header.settled_summary.as_mut() {
            summary.tool_observations.clear();
        }
        Ok(turn_view)
    }

    pub fn read_transcript_blob(
        &self,
        query: &ReadTranscriptBlobQuery,
    ) -> Result<TranscriptBlobContent> {
        const OP: &str = "query.transcript.blob";
        self.ensure_transcript_query_visible(OP, self.capabilities.transcript_replay, query.view)?;
        self.enforce_v32_memory_space(OP, &query.key.memory_space_id)?;
        let platform = &self.config.store_platform;
        self.authorize_unified_turn(platform, &query.key, &query.turn_id)?;
        platform
            .transcript_store()
            .read_transcript_blob(&self.config.subject_id, query)
    }

    pub fn transition_transcript_lifecycle(
        &self,
        key: &ConversationKey,
        granularity: &TranscriptLifecycleGranularity,
        transition: TranscriptLifecycleTransition,
    ) -> Result<V32TransitionLifecycleReport> {
        const OP: &str = "write.transcript.lifecycle";
        self.ensure_visible(OP, self.capabilities.write)?;
        self.enforce_v32_memory_space(OP, &key.memory_space_id)?;
        let now_secs = self.config.clock.now_secs().max(1);
        let runtime_budget = self.runtime_budget();
        let budget = runtime_budget.transcript_governance_budget;
        let platform = &self.config.store_platform;
        let hooks =
            crate::runtime::scoped_adapters::lifecycle_hooks::SdkTranscriptLifecycleHooks::new(
                platform.storage().clone(),
                self.memory_write_transaction_scope(),
                runtime_budget,
            );
        let report = platform.transcript_store().transition_in_scope(
            &self.config.subject_id,
            key,
            granularity,
            transition,
            now_secs,
            &budget,
            Some(&self.transcript_access_scope()?),
            &hooks,
        )?;
        if report.mutation_report.learning_work_enqueued {
            self.notify_learning_wake_sinks();
        }
        self.audit(OP, true, "transcript_lifecycle_transitioned");
        Ok(report)
    }

    pub fn verify_transcript_raw_deleted(
        &self,
        key: &ConversationKey,
        turn_id: &str,
    ) -> Result<()> {
        const OP: &str = "query.transcript.verify_raw_deleted";
        self.ensure_visible(OP, self.capabilities.inspection)?;
        self.enforce_v32_memory_space(OP, &key.memory_space_id)?;
        let platform = &self.config.store_platform;
        self.authorize_unified_turn(platform, key, turn_id)?;
        platform
            .transcript_store()
            .verify_raw_deleted(&self.config.subject_id, key, turn_id)
    }

    pub fn query_turn_execution_observations(
        &self,
        query: &TurnExecutionObservationQuery,
    ) -> Result<TurnExecutionObservationView> {
        const OP: &str = "query.transcript.observations";
        self.ensure_visible(OP, self.capabilities.transcript_replay)?;
        if let TurnExecutionObservationQuery::ByConversation { key, .. } = query {
            self.enforce_v32_memory_space(OP, &key.memory_space_id)?;
        }
        let platform = &self.config.store_platform;
        platform.transcript_store().scoped_execution_observations(
            &self.config.subject_id,
            query,
            Some(&self.transcript_access_scope()?),
        )
    }
}

fn sanitize_turn_view_for_model_context(turn_view: &mut TranscriptTurnView) {
    let hide_all_items = turn_view.header.turn_phase.is_open()
        || !matches!(
            turn_view.header.lifecycle_state,
            TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
        )
        || turn_view.header.redaction_state != TranscriptRedactionState::RawAvailable;
    if hide_all_items {
        turn_view.items_page.items.clear();
        turn_view.items_page.has_more = false;
        turn_view.items_page.next_item_cursor = None;
    } else {
        turn_view.items_page.items.retain(|item| {
            matches!(
                item.lifecycle_state,
                TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
            ) && item.redaction_state == TranscriptRedactionState::RawAvailable
                && !matches!(
                    item.authority,
                    bm_core::memory::MemoryEvidenceAuthority::PrivateGardenInternal
                        | bm_core::memory::MemoryEvidenceAuthority::SoulGovernance
                        | bm_core::memory::MemoryEvidenceAuthority::OperatorDiagnostic
                )
        });
    }
    let (visible_refs, _, _) = bm_core::memory::filter_host_refs_for_transcript_view(
        &turn_view.header.turn_id,
        &turn_view.header.host_refs,
        TranscriptReplayView::ModelContext,
    );
    turn_view.header.host_refs = visible_refs;
    turn_view.header.learning_evidence = None;
    turn_view.header.execution_observation = None;
    turn_view.header.external_content_manifest = None;
    turn_view.header.perception_source_uses.clear();
    turn_view.header.selection_receipt_id = None;
}

pub(super) fn item_preview_text(item: &TranscriptItemRecord) -> &str {
    match &item.payload {
        TranscriptItemPayload::UserMessage(body) => body.text.preview_str(),
        TranscriptItemPayload::AssistantMessage(body) => body.text.preview_str(),
        TranscriptItemPayload::ToolCall(body) => body.arguments_json.summary_or_preview(),
        TranscriptItemPayload::ToolResult(body) => body.output.summary_or_preview(),
        TranscriptItemPayload::SystemEvent(body) => body.summary.as_str(),
        TranscriptItemPayload::WorkMilestone(body) => body.summary.as_str(),
    }
}
