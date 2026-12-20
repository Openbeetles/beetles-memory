//! Governed transcript compaction has one durable checkpoint per exact conversation owner.
use super::*;
use crate::store_internal::compaction::{
    conflict, CompactionVisualSource, StoredCheckpoint, STAGE,
};
use crate::store_internal::{
    StoreMutationOperationOutcome, StoreMutationOperationPlan, StoreMutationOperationPreflight,
};
use bm_core::memory::{
    ConversationCompactionFold, ConversationCompactionModel, MemoryConversationCompactionReport,
    MemoryConversationCompactionRequest, MemoryMutationEffect,
};

impl MemoryRuntime {
    pub fn compact_conversation(
        &self,
        request: MemoryConversationCompactionRequest,
    ) -> Result<MemoryConversationCompactionReport> {
        self.compact_conversation_prefix(request, None)
    }
    pub fn compact_conversation_with_model(
        &self,
        request: MemoryConversationCompactionRequest,
        model: &mut dyn ConversationCompactionModel,
    ) -> Result<MemoryConversationCompactionReport> {
        self.compact_conversation_prefix(request, Some(model))
    }

    pub(super) fn compaction_soul_id(&self) -> Option<&str> {
        self.config
            .subject_registry
            .subject(self.config.subject_id.as_str())
            .and_then(|subject| subject.soul_binding.as_ref())
            .map(|binding| binding.soul_id.as_str())
    }

    pub(super) fn compaction_source_scope(&self) -> Result<bm_core::memory::PrivateFactScope> {
        bm_core::memory::PrivateFactScope::resolve(
            &self.config.subject_registry,
            &self.config.scoped_runtime,
        )
    }

    pub(super) fn compaction_relationship(&self) -> Option<&str> {
        self.config
            .scoped_runtime
            .relationship_scope
            .as_ref()
            .map(|scope| scope.relationship_id.as_str())
    }

    fn authorize_compaction(&self, req: &MemoryConversationCompactionRequest) -> Result<()> {
        self.ensure_visible(STAGE, self.capabilities.transcript_compact)?;
        self.ensure_visible(STAGE, self.capabilities.projection)?;
        req.validate_for(
            self.memory_space_id(),
            self.config.subject_id.as_str(),
            &self.config.scoped_runtime.actor_subject_id,
        )?;
        if !self.procedural_subject_active()
            || !self
                .config
                .subject_registry
                .subject(&self.config.scoped_runtime.actor_subject_id)
                .is_some_and(|actor| actor.lifecycle_state == SubjectLifecycleState::Active)
            || self.active_transcript_key(
                self.config
                    .platform
                    .conversation_transcript_store()
                    .as_ref(),
            )? != req.key
        {
            return Err(Error::config_code(STAGE, "compaction_scope_not_authorized"));
        }
        Ok(())
    }

    pub(super) fn projection_compaction(
        &self,
        key: &ConversationKey,
        temporal: crate::MemoryRecallTemporalOperation,
    ) -> Result<Option<StoredCheckpoint>> {
        if !self.procedural_subject_active()
            || !self.config.privacy_policy.prompt_projection_allowed
        {
            return Ok(None);
        }
        let Some(platform) = self.config.store_platform.as_ref() else {
            return Ok(None);
        };
        let as_of = match temporal {
            crate::MemoryRecallTemporalOperation::Current => None,
            crate::MemoryRecallTemporalOperation::HistoricalAsOf { as_of_time } => Some(as_of_time),
        };
        platform.visible_compaction(
            key,
            &self.compaction_source_scope()?,
            &self.config.scope.chat_id,
            self.compaction_soul_id(),
            &self.current_privacy_digest(),
            self.visual_sdk_profile_supported(),
            as_of,
        )
    }

    fn check_compaction_turn(
        &self,
        scope: &bm_core::memory::PrivateFactScope,
        turn: &TranscriptTurnRecord,
    ) -> Result<()> {
        if !scope.permits_turn(turn)
            || turn.session_chat_id != self.config.scope.chat_id
            || turn.mounted_relationship_id.as_deref() != self.compaction_relationship()
        {
            return Err(Error::config_code(STAGE, "compaction_scope_not_authorized"));
        }
        Ok(())
    }

    fn compact_conversation_prefix(
        &self,
        mut req: MemoryConversationCompactionRequest,
        mut model: Option<&mut dyn ConversationCompactionModel>,
    ) -> Result<MemoryConversationCompactionReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        req.operation = req
            .operation
            .bind_runtime_subjects(self.scoped_runtime(), &self.compaction_source_scope()?)?;
        self.authorize_compaction(&req)?;
        let budget = self.runtime_budget();
        let platform = self.store_platform_for_memory_space(STAGE)?;
        let subject = self.config.subject_id.as_str();
        let source = platform.compaction_source(&req.key, subject)?;
        let source_scope = self.compaction_source_scope()?;
        if !source.catalog.exclusively_owned_by(&source_scope) {
            return Err(Error::config_code(STAGE, "compaction_scope_not_authorized"));
        }
        if req.through_sequence > source.head.last_sequence {
            return Err(Error::config_code(STAGE, "compaction_prefix_out_of_range"));
        }
        platform.visit_compaction_turns(
            &req.key,
            subject,
            req.through_sequence,
            req.through_sequence,
            &budget,
            |turn| self.check_compaction_turn(&source_scope, &turn),
        )?;
        let intent = req.intent_digest()?;
        let preflight = StoreMutationOperationPreflight::new(req.operation.clone(), &intent)?;
        if let Some(receipt) = platform.preflight_memory_mutation_operation(&preflight)? {
            return self.replay_compaction_report(&req, receipt, &budget);
        }
        let soul_id = self.compaction_soul_id();
        let generation = platform
            .compaction_subject_generation(
                self.memory_space_id(),
                subject,
                soul_id,
                &mut Vec::new(),
            )?
            .ok_or_else(conflict)?;
        let previous =
            self.projection_compaction(&req.key, crate::MemoryRecallTemporalOperation::Current)?;
        if previous
            .as_ref()
            .is_some_and(|p| p.checkpoint.through_sequence > req.through_sequence)
        {
            return Err(Error::config_code(
                STAGE,
                "compaction_checkpoint_beyond_requested_prefix",
            ));
        }
        let prev = previous.as_ref().map(|p| &p.checkpoint);
        let after = prev.map_or(0, |p| p.through_sequence);
        let mut sources = previous
            .as_ref()
            .map(|p| p.visual_sources.clone())
            .unwrap_or_default();
        let mut latest_source_at = previous.as_ref().map_or(0, |p| p.latest_source_at);
        let mut fold = ConversationCompactionFold::new(prev);
        fold.limit_summary_chars(budget.projection_source_budget.context_assembly_max_chars);
        let mut governance_source = None;
        let now = self.config.clock.now_secs().max(1);
        let can_govern = req.request_governance
            && self
                .config
                .privacy_policy
                .governance_model_disclosure_allowed;
        if !self
            .config
            .privacy_policy
            .governance_model_disclosure_allowed
        {
            model = None;
        }
        let check_before_model = |links: &[CompactionVisualSource]| {
            self.authorize_compaction(&req)?;
            let current = platform.compaction_source(&req.key, subject)?;
            if !current.catalog.exclusively_owned_by(&source_scope)
                || current.incarnation != source.incarnation
                || current.catalog.content_generation != source.catalog.content_generation
                || current.previous != source.previous
                || platform.compaction_subject_generation(
                    self.memory_space_id(),
                    subject,
                    soul_id,
                    &mut Vec::new(),
                )? != Some(generation)
            {
                return Err(conflict());
            }
            for link in links {
                if !platform.compaction_visual_authority(&link.source, &mut Vec::new())? {
                    return Err(conflict());
                }
            }
            Ok(())
        };
        platform.visit_compaction_turns(
            &req.key,
            subject,
            after.saturating_add(1),
            req.through_sequence,
            &budget,
            |turn| {
                self.check_compaction_turn(&source_scope, &turn)?;
                let accepted =
                    self.compaction_accept_visual(platform, &turn, &budget, &mut sources)?;
                latest_source_at = latest_source_at.max(turn.created_at).max(turn.updated_at);
                guarded_fold_call(
                    &mut model,
                    || check_before_model(&sources),
                    |model| fold.observe(&turn, accepted, model),
                )
            },
        )?;
        guarded_fold_call(
            &mut model,
            || check_before_model(&sources),
            |model| fold.flush(model),
        )?;
        let next = if after < req.through_sequence {
            Some(StoredCheckpoint {
                checkpoint: fold.finish(
                    req.key.clone(),
                    subject.into(),
                    self.compaction_relationship().map(str::to_owned),
                    source.catalog.content_generation,
                    now,
                )?,
                incarnation: source.incarnation.clone(),
                privacy_digest: self.current_privacy_digest(),
                soul_id: soul_id.map(str::to_owned),
                subject_generation: generation,
                chat_id: self.config.scope.chat_id.clone(),
                latest_source_at,
                visual_sources: sources,
            })
        } else {
            None
        };
        let checkpoint = next.as_ref().or(previous.as_ref()).ok_or_else(conflict)?;
        // Recheck the prefix without a model. Pure tail append is accepted; any changed
        // previously admitted source invalidates the generated text.
        let mut verify = ConversationCompactionFold::new(None);
        verify.limit_summary_chars(0);
        let mut verified_sources = Vec::new();
        platform.visit_compaction_turns(
            &req.key,
            subject,
            1,
            req.through_sequence,
            &budget,
            |turn| {
                self.check_compaction_turn(&source_scope, &turn)?;
                let accepted =
                    self.compaction_accept_visual(platform, &turn, &budget, &mut verified_sources)?;
                if can_govern
                    && ConversationCompactionFold::source_accepts_durable_governance(
                        &turn, accepted,
                    )
                {
                    governance_source = Some(turn.sequence);
                }
                verify.observe(&turn, accepted, &mut None)
            },
        )?;
        let checked = verify.finish(
            req.key.clone(),
            subject.into(),
            self.compaction_relationship().map(str::to_owned),
            source.catalog.content_generation,
            now,
        )?;
        if checked.source_digest != checkpoint.checkpoint.source_digest
            || verified_sources != checkpoint.visual_sources
        {
            return Err(conflict());
        }
        self.authorize_compaction(&req)?;
        let mut visual_checks = Vec::new();
        if platform.compaction_subject_generation(
            self.memory_space_id(),
            subject,
            soul_id,
            &mut visual_checks,
        )? != Some(generation)
        {
            return Err(conflict());
        }
        for reference in &verified_sources {
            if !platform.compaction_visual_authority(&reference.source, &mut visual_checks)? {
                return Err(conflict());
            }
        }
        let mut governance = None;
        if let Some(sequence) = governance_source {
            platform.visit_compaction_turns(
                &req.key,
                subject,
                sequence,
                sequence,
                &budget,
                |turn| {
                    governance = Some(self.compaction_governance_job(&turn, now)?);
                    Ok(())
                },
            )?;
        }
        let edits = platform.plan_compaction_commit(
            &req,
            &source,
            next.as_ref(),
            governance.as_ref(),
            now,
            visual_checks,
        )?;
        let count = edits.mutations.len();
        let plan = StoreMutationOperationPlan::new(
            req.operation.clone(),
            intent,
            if count == 0 {
                MemoryMutationEffect::Noop
            } else {
                MemoryMutationEffect::Changed
            },
            count,
            &self.config.scoped_runtime.actor_subject_id,
            now,
        )?;
        let batch = StoreMutationBatch {
            operation: "conversation.transcript.compact".into(),
            transaction_id: plan.transaction_id().into(),
            scope: self
                .memory_write_transaction_scope()
                .with_conversation(&req.key.conversation_id),
            mutations: edits.mutations,
        };
        match platform.commit_memory_mutation_operation_with_runtime_budget(
            batch,
            &edits.preconditions,
            plan,
            &budget,
        )? {
            StoreMutationOperationOutcome::Committed { receipt, report } => {
                if report.learning_work_enqueued {
                    self.notify_learning_wake_sinks();
                }
                Ok(MemoryConversationCompactionReport {
                    through_sequence: req.through_sequence,
                    replayed: false,
                    governance_requested: governance.is_some(),
                    receipt,
                })
            }
            StoreMutationOperationOutcome::Replayed { receipt } => {
                self.replay_compaction_report(&req, receipt, &budget)
            }
        }
    }

    fn compaction_accept_visual(
        &self,
        platform: &StorePlatform,
        turn: &TranscriptTurnRecord,
        budget: &RuntimeBudgetReport,
        sources: &mut Vec<CompactionVisualSource>,
    ) -> Result<bool> {
        if !self.visual_sdk_profile_supported()
            || turn.perception_source_uses.is_empty()
            || !turn
                .external_content_manifest
                .as_ref()
                .is_some_and(|m| m.visual_only_for(turn))
        {
            return Ok(false);
        }
        for usage in &turn.perception_source_uses {
            let source = &usage.source;
            if source.memory_space_id != turn.key.memory_space_id
                || source.subject_id != turn.subject
                || source.relationship_id != turn.mounted_relationship_id
                || !platform.compaction_visual_authority(source, &mut Vec::new())?
            {
                return Ok(false);
            }
        }
        let visible = bm_core::memory::RedactedTranscriptSlice::from_records(
            turn.key.clone(),
            TranscriptReplayView::ModelContext,
            std::slice::from_ref(turn),
        );
        let records = redacted_transcript_slice_to_session_records(&visible, &turn.key);
        let mut authorized = Vec::new();
        for usage in &turn.perception_source_uses {
            let Some(message) = records
                .iter()
                .find(|record| {
                    record.perception_sources.contains(&usage.source)
                        && turn.assistant_messages.iter().any(|entry| {
                            entry.message.message_id == record.message_id
                                && bm_core::memory::transcript_message_is_query_index_eligible(
                                    &entry.message,
                                )
                        })
                })
                .and_then(|record| record.transcript_ref.as_ref())
            else {
                return Ok(false);
            };
            authorized.push(CompactionVisualSource {
                source: usage.source.clone(),
                message: message.clone(),
            });
        }
        for link in authorized {
            if let Err(index) = sources.binary_search_by(|old| old.source.cmp(&link.source)) {
                if sources.len() >= budget.transcript_governance_budget.derived_refs_per_report {
                    return Err(Error::config_code(
                        STAGE,
                        "compaction_visual_working_set_exceeded",
                    ));
                }
                sources.insert(index, link);
            }
        }
        Ok(true)
    }

    fn compaction_governance_job(
        &self,
        turn: &TranscriptTurnRecord,
        now: u64,
    ) -> Result<PostTurnGovernanceJob> {
        self.build_governance_job_from_transcript(
            turn,
            &turn.session_chat_id,
            turn.learning_evidence
                .as_ref()
                .map_or(0, |e| e.tool_call_count),
            "conversation_compaction",
            now,
        )
    }

    fn replay_compaction_report(
        &self,
        req: &MemoryConversationCompactionRequest,
        receipt: bm_core::memory::MemoryMutationReceipt,
        budget: &RuntimeBudgetReport,
    ) -> Result<MemoryConversationCompactionReport> {
        let platform = self.store_platform_for_memory_space(STAGE)?;
        let mut governance_requested = false;
        if req.request_governance
            && self
                .config
                .privacy_policy
                .governance_model_disclosure_allowed
            && self
                .projection_compaction(&req.key, crate::MemoryRecallTemporalOperation::Current)?
                .is_some_and(|p| p.checkpoint.through_sequence >= req.through_sequence)
        {
            if let Some(sequence) = platform.replay_compaction_governance(req)? {
                let source_scope = self.compaction_source_scope()?;
                platform.visit_compaction_turns(
                    &req.key,
                    self.config.subject_id.as_str(),
                    sequence,
                    sequence,
                    budget,
                    |turn| {
                        self.check_compaction_turn(&source_scope, &turn)?;
                        let accepted = self.compaction_accept_visual(
                            platform,
                            &turn,
                            budget,
                            &mut Vec::new(),
                        )?;
                        governance_requested =
                            ConversationCompactionFold::source_accepts_durable_governance(
                                &turn, accepted,
                            );
                        Ok(())
                    },
                )?;
            }
        }
        Ok(MemoryConversationCompactionReport {
            through_sequence: req.through_sequence,
            replayed: true,
            governance_requested,
            receipt,
        })
    }
}

pub(super) struct ReadOnlyEmptyCompactionSummary;
impl SessionSummaryStore for ReadOnlyEmptyCompactionSummary {
    fn get(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn set(&self, _: &str, _: &str) -> Result<()> {
        Err(Error::config_code(STAGE, "projection_summary_is_read_only"))
    }
}

/// Core falls back when a model is unavailable. A withdrawn source instead aborts
/// the operation and the host must never receive the pending batch of dialogue.
fn guarded_fold_call(
    model: &mut Option<&mut dyn ConversationCompactionModel>,
    check: impl Fn() -> Result<()>,
    apply: impl FnOnce(&mut Option<&mut dyn ConversationCompactionModel>) -> Result<()>,
) -> Result<()> {
    let Some(provider) = model.as_deref_mut() else {
        return apply(&mut None);
    };
    struct AuthorizedModel<'a, F> {
        check: F,
        provider: &'a mut dyn ConversationCompactionModel,
        rejected: Option<Error>,
    }
    impl<F: Fn() -> Result<()>> ConversationCompactionModel for AuthorizedModel<'_, F> {
        fn summarize(&mut self, previous: &str, dialogue: &str) -> Result<String> {
            if self.rejected.is_some() {
                return Err(conflict());
            }
            if let Err(error) = (self.check)() {
                self.rejected = Some(error);
                return Err(conflict());
            }
            self.provider.summarize(previous, dialogue)
        }
    }
    let mut guarded = AuthorizedModel {
        check,
        provider,
        rejected: None,
    };
    let result = apply(&mut Some(&mut guarded));
    if let Some(error) = guarded.rejected {
        Err(error)
    } else {
        result
    }
}

pub(super) fn protect_summary(
    checkpoint: Option<&StoredCheckpoint>,
    runtime_projection: &mut LLMRuntimeProjectionEnvelope,
) {
    if let Some(cp) = checkpoint.map(|row| &row.checkpoint) {
        if let Some(block) = runtime_projection
            .governed_memory_evidence
            .iter_mut()
            .find(|block| block.source_id == "summary")
        {
            block.protected = true;
            block.evidence_refs = vec![format!(
                "transcript_prefix:{}:{}",
                cp.through_sequence, cp.source_digest
            )];
            runtime_projection
                .operator_audit_excluded_source_ids
                .push(block.source_id.clone());
        }
    }
}

pub(super) fn append_visible_sources(
    checkpoint: Option<&StoredCheckpoint>,
    runtime_projection: &LLMRuntimeProjectionEnvelope,
    render_max_chars: usize,
    transcript_lineage: &mut Vec<bm_core::memory::SessionMessageReplayLineage>,
) -> Result<()> {
    if let Some(row) = checkpoint.filter(|row| !row.visual_sources.is_empty()) {
        let (rendered, spans) = render_bounded_llm_runtime_projection_envelope_with_spans(
            runtime_projection,
            render_max_chars,
        );
        let delivered = runtime_projection
            .governed_memory_evidence
            .iter()
            .filter(|block| block.source_id == "summary")
            .any(|block| projection_visible_source_span(&rendered, &spans, block).is_some());
        if delivered {
            for link in &row.visual_sources {
                transcript_lineage.push(bm_core::memory::SessionMessageReplayLineage {
                    message_id: link
                        .message
                        .message_id
                        .clone()
                        .ok_or_else(crate::store_internal::compaction::conflict)?,
                    transcript_ref: Some(link.message.clone()),
                    perception_sources: vec![link.source.clone()],
                });
            }
        }
    }
    Ok(())
}
