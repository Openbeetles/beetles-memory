#![allow(unused_imports)]
use super::*;

impl MemoryRuntime {
    pub(in super::super) fn build_post_turn_learning_evidence(
        &self,
        request: &MemoryTurnFinalizeRequest,
        producer: Option<&ProceduralSubmissionContext>,
    ) -> Result<PostTurnLearningEvidenceV3> {
        let learning = &request.learning;
        if (learning.has_signed_turn_context()
            && !self
                .capabilities
                .procedural_learning
                .selection_receipt
                .visible)
            || (learning.has_authorized_content()
                && !self
                    .capabilities
                    .procedural_learning
                    .finalize_feedback
                    .visible)
            || (!learning.agent_tool_feedback.is_empty()
                && !self
                    .capabilities
                    .procedural_learning
                    .agent_tool_learning
                    .visible)
        {
            return Err(feedback_error(
                crate::ProceduralLearningErrorKeyV1::CapabilityUnavailable,
            ));
        }
        let conversation_id = request
            .turn
            .conversation
            .conversation_id
            .as_deref()
            .unwrap_or(request.turn.conversation.chat_id.as_str())
            .to_string();
        use crate::ProceduralLearningErrorKeyV1 as Key;
        let input = &request.learning;
        if !input.validate_production_contract() {
            return Err(feedback_error(Key::EvidenceConflict));
        }
        if request.turn.subject != self.config.scoped_runtime.mounted_subject_id
            || request.turn.conversation.channel != self.config.scope.channel
            || request.turn.conversation.chat_id != self.config.scope.chat_id
            || self
                .config
                .scope
                .conversation_id
                .as_ref()
                .is_some_and(|pinned| &conversation_id != pinned)
            || !self.procedural_subject_active()
        {
            return Err(feedback_error(Key::ScopeMismatch));
        }
        let mut agent_tool_feedback = Vec::new();
        let authority = if input.has_authorized_content() {
            let producer =
                producer.ok_or_else(|| feedback_error(Key::ProducerAuthorityRequired))?;
            let binding = &producer.binding;
            let scope = bm_core::memory::ProceduralProducerScopeV1 {
                memory_space_id: self.config.memory_space_id.clone(),
                mounted_subject_id: self.config.scoped_runtime.mounted_subject_id.clone(),
                channel_id: self.config.scope.channel.clone(),
                chat_id: self.config.scope.chat_id.clone(),
            };
            if !binding.validate_contract()
                || binding.state != bm_core::memory::ProceduralProducerStateV1::Active
                || binding.spec.scope != scope
                || binding.spec.principal != producer.principal
                || ((!input.runtime_skill_feedback.is_empty()
                    || !input.agent_skill_feedback.is_empty()
                    || !input.task_learning_feedback.is_empty())
                    && !binding.spec.claims.usage_feedback)
            {
                return Err(feedback_error(Key::ProducerAuthorityDenied));
            }
            binding
                .authorize_production_input(input)
                .map_err(|_| feedback_error(Key::ProducerAuthorityDenied))?;
            producer
                .current
                .authorize_production_input(input)
                .map_err(|_| feedback_error(Key::ProducerAuthorityDenied))?;
            for feedback in &input.agent_tool_feedback {
                binding
                    .authorize_tool_feedback(&producer.principal, &scope, feedback)
                    .map_err(|_| feedback_error(Key::ProducerAuthorityDenied))?;
                producer
                    .current
                    .authorize_tool_feedback(&producer.principal, &scope, feedback)
                    .map_err(|_| feedback_error(Key::ProducerAuthorityDenied))?;
            }
            agent_tool_feedback = bm_core::memory::admit_agent_tool_feedback_for_turn(
                &input.agent_tool_feedback,
                &request.turn.tool_observations,
                request.turn.external_content_used,
                self.config.clock.now_secs(),
            )
            .map_err(|_| feedback_error(Key::EvidenceConflict))?;
            let confirmation = if let Some(operation_id) = &input.human_confirmation_operation_id {
                let actor_id = &self.config.scoped_runtime.actor_subject_id;
                let actor = self
                    .config
                    .subject_registry
                    .subject(actor_id)
                    .ok_or_else(|| feedback_error(Key::ConfirmationAuthorityInvalid))?;
                if actor.kind != bm_core::memory::SubjectKind::HumanUser
                    || actor.lifecycle_state != bm_core::memory::SubjectLifecycleState::Active
                    || operation_id.is_empty()
                    || operation_id.trim() != operation_id
                    || binding.spec.source_authority
                        != (bm_core::memory::ProceduralProducerSourceAuthorityV1::HumanUser {
                            subject_id: actor_id.clone(),
                        })
                {
                    return Err(feedback_error(Key::ConfirmationAuthorityInvalid));
                }
                Some(bm_core::memory::ProceduralHumanConfirmationV1 {
                    actor_subject_id: actor_id.clone(),
                    operation_id: operation_id.clone(),
                    evidence_digest: String::new(),
                })
            } else {
                None
            };
            ProceduralFeedbackAuthorityV2::Producer {
                producer_revision: binding.revision_ref()?,
                source_authority: binding.spec.source_authority.clone(),
                confirmation,
            }
        } else {
            if input.human_confirmation_operation_id.is_some() {
                return Err(feedback_error(Key::ConfirmationAuthorityInvalid));
            }
            ProceduralFeedbackAuthorityV2::Empty
        };
        let (method_learning_inputs, _) = self.resolve_production_learning_inputs(request)?;
        let submitted_input_commitment = if input.has_authorized_content() {
            Some(
                self.config
                    .store_platform
                    .as_ref()
                    .ok_or_else(|| feedback_error(Key::RepairRequired))?
                    .post_turn_learning_input_commitment(
                        &self.config.memory_space_id,
                        &request.turn,
                        input,
                    )?,
            )
        } else {
            None
        };
        let mut evidence = PostTurnLearningEvidenceV3 {
            schema_version: POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
            memory_space_id: self.config.memory_space_id.clone(),
            mounted_subject_id: self.config.scoped_runtime.mounted_subject_id.clone(),
            conversation_id,
            turn_id: request.turn.turn_id.clone(),
            canonical_turn_digest: canonical_turn_learning_digest(&request.turn)?,
            tool_call_count: input.tool_call_count,
            selection_receipt: input.selection_receipt.clone(),
            runtime_skill_feedback: input.runtime_skill_feedback.clone(),
            agent_skill_feedback: input.agent_skill_feedback.clone(),
            task_learning_feedback: input.task_learning_feedback.clone(),
            agent_tool_feedback,
            method_learning_inputs,
            method_adoptions: input.method_adoptions.clone(),
            method_task_evaluations: input.method_task_evaluations.clone(),
            submitted_input_commitment,
            authority,
            learning_evidence_digest: String::new(),
        };
        let confirmation_digest = evidence.canonical_confirmation_payload_digest()?;
        if let ProceduralFeedbackAuthorityV2::Producer {
            confirmation: Some(confirmation),
            ..
        } = &mut evidence.authority
        {
            confirmation.evidence_digest = confirmation_digest;
        }
        evidence.learning_evidence_digest = evidence.canonical_digest()?;
        if !evidence.validate_contract() {
            return Err(feedback_error(Key::ReceiptInvalid));
        }
        if let Some(producer) = producer.filter(|_| input.has_authorized_content()) {
            producer
                .binding
                .authorize_evidence_with_current(
                    &producer.current,
                    &self.procedural_producer_scope(),
                    &evidence,
                )
                .map_err(|_| feedback_error(Key::ProducerAuthorityDenied))?;
        }
        let store = self
            .config
            .store_platform
            .as_ref()
            .ok_or_else(|| feedback_error(Key::RepairRequired))?;
        if let Some(receipt) = &evidence.selection_receipt {
            store
                .verify_procedural_selection_receipt(receipt)
                .map_err(|_| feedback_error(Key::ReceiptInvalid))?;
            if receipt.identity.memory_space_id != evidence.memory_space_id
                || receipt.identity.mounted_subject_id != evidence.mounted_subject_id
                || receipt.identity.channel != request.turn.conversation.channel
                || receipt.identity.chat_id != request.turn.conversation.chat_id
                || receipt.identity.conversation_id != evidence.conversation_id
                || receipt.identity.turn_id != evidence.turn_id
                || receipt.applicability
                    != self.procedural_applicability_for_conversation(&evidence.conversation_id)?
            {
                return Err(feedback_error(Key::ScopeMismatch));
            }
        }
        let key = ConversationKey::from_delta(&evidence.memory_space_id, &request.turn)?;
        if let Some(existing) = self
            .config
            .platform
            .conversation_transcript_store()
            .get_turn(&key, &evidence.mounted_subject_id, &evidence.turn_id)?
        {
            if existing.learning_evidence.as_ref() != Some(&evidence) {
                return Err(feedback_error(Key::EvidenceConflict));
            }
            if !existing.permits_post_turn_learning() && evidence.selection_receipt.is_some() {
                return Err(feedback_error(Key::EvidenceConflict));
            }
            return Ok(evidence);
        }
        if let Some(receipt) = &evidence.selection_receipt {
            let now = self.config.clock.now_secs();
            if receipt.issued_at > now
                || now >= receipt.expires_at
                || receipt.expires_at.saturating_sub(receipt.issued_at) != 86_400
            {
                return Err(feedback_error(Key::ReceiptInvalid));
            }
        }
        self.validate_feedback_sources(&evidence)?;
        let mut observation_ids = BTreeSet::new();
        for feedback in &evidence.agent_tool_feedback {
            self.normalize_agent_tool_learning_feedback(feedback, &evidence.conversation_id)
                .map_err(|_| feedback_error(Key::EvidenceConflict))?;
            for observation in &feedback.execution_facts {
                if !observation_ids.insert(observation.observation_id.clone())
                    || !observation.validates_canonical_call(
                        &feedback.tool_id,
                        &request.turn.tool_observations,
                        self.config.clock.now_secs(),
                    )
                {
                    return Err(feedback_error(Key::EvidenceConflict));
                }
            }
        }
        if input.tool_call_count as usize != request.turn.tool_observations.len()
            || observation_ids.len() > input.tool_call_count as usize
        {
            return Err(feedback_error(Key::EvidenceConflict));
        }
        Ok(evidence)
    }

    pub(in super::super) fn normalize_agent_tool_learning_feedback(
        &self,
        feedback: &bm_core::memory::AdmittedAgentToolEvidenceV1,
        conversation_id: &str,
    ) -> Result<()> {
        if !feedback.validate_contract() {
            return Err(feedback_error(
                crate::ProceduralLearningErrorKeyV1::EvidenceConflict,
            ));
        }
        let registry = self
            .agent_tool_registries()
            .into_iter()
            .find(|registry| registry.registry_ref() == feedback.registry_ref)
            .ok_or_else(|| feedback_error(crate::ProceduralLearningErrorKeyV1::EvidenceConflict))?;
        if !self
            .procedural_applicability_for_conversation(conversation_id)?
            .permits_registry_scope(&registry.scope)
            || !registry.tools.iter().any(|tool| {
                !tool.disabled
                    && tool.tool_id == feedback.tool_id
                    && tool.schema_fingerprint == feedback.schema_fingerprint
            })
        {
            return Err(feedback_error(
                crate::ProceduralLearningErrorKeyV1::EvidenceConflict,
            ));
        }
        Ok(())
    }

    pub(in super::super) fn validate_feedback_sources(
        &self,
        evidence: &PostTurnLearningEvidenceV3,
    ) -> Result<()> {
        use crate::ProceduralLearningErrorKeyV1 as Key;
        for feedback in &evidence.agent_tool_feedback {
            self.normalize_agent_tool_learning_feedback(feedback, &evidence.conversation_id)
                .map_err(|_| feedback_error(Key::EvidenceConflict))?;
        }
        let applicability =
            self.procedural_applicability_for_conversation(&evidence.conversation_id)?;
        let expected_scope = RuntimeSkillOwningScope::Subject {
            mounted_subject_id: evidence.mounted_subject_id.clone(),
        };
        for feedback in &evidence.runtime_skill_feedback {
            if feedback.locator.owning_scope() != &expected_scope
                && feedback.locator.owning_scope() != &RuntimeSkillOwningScope::SharedProgram
            {
                return Err(feedback_error(Key::ScopeMismatch));
            }
            let snapshot = self.read_runtime_skill_locator_snapshot(
                &feedback.locator,
                "procedural_runtime_feedback",
            )?;
            let record = runtime_skill_record_for_locator(
                &snapshot,
                &feedback.locator,
                "procedural_runtime_feedback",
            )
            .map_err(|_| feedback_error(Key::EvidenceConflict))?;
            if record.content_digest != feedback.selected_content_digest
                || record.lifecycle.availability
                    != bm_core::skills::RuntimeSkillAvailability::Enabled
                || matches!(
                    record.lifecycle.state,
                    bm_core::skills::RuntimeSkillLifecycleState::Retired
                        | bm_core::skills::RuntimeSkillLifecycleState::Superseded
                )
            {
                return Err(feedback_error(Key::EvidenceConflict));
            }
        }
        for feedback in &evidence.agent_skill_feedback {
            let matches = self
                .config
                .agent_skill_registry
                .packages
                .iter()
                .filter(|package| {
                    package.status == bm_core::skills::AgentSkillPackageStatus::Active
                        && package.id == feedback.package_id
                        && package.fingerprint == feedback.package_fingerprint
                        && package.package_binding() == feedback.package_binding
                        && applicability.permits_agent_skill_scope(&package.scope)
                })
                .count();
            if matches != 1 {
                return Err(feedback_error(Key::EvidenceConflict));
            }
        }
        for feedback in &evidence.task_learning_feedback {
            let record = self
                .config
                .platform
                .task_learning_store()
                .get(&feedback.learning_id)?
                .ok_or_else(|| feedback_error(Key::EvidenceConflict))?;
            if !record
                .permits_usage_feedback(&self.config.scope.channel, &self.config.scope.chat_id)
                || record.canonical_content_digest()? != feedback.learning_digest
            {
                return Err(feedback_error(Key::EvidenceConflict));
            }
        }
        let store = self
            .config
            .store_platform
            .as_ref()
            .ok_or_else(|| feedback_error(Key::RepairRequired))?;
        if let Some(receipt) = &evidence.selection_receipt {
            let scope = AgentToolExperienceOwningScopeV1::Subject {
                mounted_subject_id: evidence.mounted_subject_id.clone(),
            };
            for selected in &receipt.agent_tool_experiences {
                if !evidence.agent_tool_feedback.iter().any(|feedback| {
                    feedback.registry_ref == selected.registry_ref
                        && feedback.tool_id == selected.tool_id
                        && feedback.schema_fingerprint == selected.schema_fingerprint
                }) {
                    continue;
                }
                let owner = GovernedMemoryOwnerRef::new(
                    GovernedMemoryOwnerPlane::AgentToolExperience,
                    &selected.experience_owner_id,
                );
                let key =
                    agent_tool_experience_head_key(&evidence.memory_space_id, &scope, &owner)?;
                let head = store
                    .read_json_docs_by_keys(AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, &[key])?
                    .pop()
                    .ok_or_else(|| feedback_error(Key::EvidenceConflict))?;
                let head: AgentToolExperienceOwnerHeadV3 =
                    bm_core::compact_runtime::json::from_value(head.value)
                        .map_err(|_| feedback_error(Key::RepairRequired))?;
                if head.state == bm_core::skills::AgentToolExperienceHeadStateV3::Tombstoned
                    || head.current_revision != selected.experience_revision
                    || head.retained_revisions.last().is_none_or(|revision| {
                        revision.content_digest != selected.experience_content_digest
                    })
                {
                    return Err(feedback_error(Key::EvidenceConflict));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn run_claimed_procedural_feedback_job(
        &self,
        job: &ProceduralFeedbackJobV2,
        lease_owner: &str,
    ) -> Result<ProceduralFeedbackCompletionOutcome> {
        if !self
            .subject_registry()
            .learning_controls(self.subject_id())
            .learn_procedures
            || !self.capabilities.procedural_learning.worker.visible
        {
            return Err(feedback_error(
                crate::ProceduralLearningErrorKeyV1::CapabilityUnavailable,
            ));
        }
        if !self.procedural_subject_active()
            || job.feedback_source()?.identity.memory_space_id != self.config.memory_space_id
            || job.feedback_source()?.identity.mounted_subject_id
                != self.config.scoped_runtime.mounted_subject_id
        {
            return Err(Error::conflict(
                "procedural_feedback_evidence",
                "learning authority does not match active subject",
            ));
        }
        let now_secs = self.config.clock.now_secs();
        let key = ConversationKey::new(
            &job.feedback_source()?.identity.memory_space_id,
            &job.feedback_source()?.identity.channel_id,
            &job.feedback_source()?.identity.conversation_id,
        )?;
        let record = self
            .config
            .platform
            .conversation_transcript_store()
            .get_turn(
                &key,
                &job.feedback_source()?.identity.mounted_subject_id,
                &job.feedback_source()?.identity.turn_id,
            )?
            .ok_or_else(|| {
                Error::config(
                    "procedural_feedback_evidence",
                    "canonical transcript root is unavailable",
                )
            })?;
        if !record.permits_post_turn_learning() {
            return Err(Error::conflict(
                "procedural_feedback_evidence",
                "canonical source no longer permits learning",
            ));
        }
        let evidence = record.learning_evidence.as_ref().ok_or_else(|| {
            Error::config(
                "procedural_feedback_evidence",
                "canonical transcript learning evidence is unavailable",
            )
        })?;
        if !evidence.agent_tool_feedback.is_empty()
            && !self
                .capabilities
                .procedural_learning
                .agent_tool_learning
                .visible
        {
            return Err(feedback_error(
                crate::ProceduralLearningErrorKeyV1::CapabilityUnavailable,
            ));
        }
        if record.sequence != job.feedback_source()?.transcript_sequence
            || post_turn_governance_transcript_digest(&record)?
                != job.feedback_source()?.transcript_digest
            || evidence.learning_evidence_digest != job.feedback_source()?.learning_evidence_digest
            || evidence.memory_space_id != job.feedback_source()?.identity.memory_space_id
            || evidence.mounted_subject_id != job.feedback_source()?.identity.mounted_subject_id
            || evidence.conversation_id != job.feedback_source()?.identity.conversation_id
            || evidence.turn_id != job.feedback_source()?.identity.turn_id
        {
            return Err(Error::config(
                "procedural_feedback_evidence",
                "procedural job and canonical transcript evidence diverged",
            ));
        }
        if !evidence.validate_contract() {
            return Err(feedback_error(
                crate::ProceduralLearningErrorKeyV1::EvidenceConflict,
            ));
        }
        let producer =
            crate::store_internal::procedural_feedback::read_authorized_procedural_evidence(
                self.config.store_platform.as_ref().ok_or_else(|| {
                    feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                })?,
                evidence,
                &bm_core::memory::ProceduralProducerScopeV1 {
                    memory_space_id: job.feedback_source()?.identity.memory_space_id.clone(),
                    mounted_subject_id: job.feedback_source()?.identity.mounted_subject_id.clone(),
                    channel_id: job.feedback_source()?.identity.channel_id.clone(),
                    chat_id: job.feedback_source()?.identity.chat_id.clone(),
                },
            )
            .map_err(|error| {
                crate::ProceduralLearningSdkError::from_owner_error(
                    crate::ProceduralLearningSdkOperation::ApplyFeedback,
                    &error,
                )
                .into_core_error()
            })?;
        self.validate_procedural_current_governance(
            &producer.historical,
            &producer.current,
            crate::ProceduralLearningSdkOperation::ApplyFeedback,
        )?;
        let source_preconditions = self.resolve_procedural_source_authority(
            &producer.historical.spec.source_authority,
            crate::ProceduralLearningSdkOperation::ApplyFeedback,
        )?;
        if let Some(receipt) = &evidence.selection_receipt {
            self.config
                .store_platform
                .as_ref()
                .ok_or_else(|| feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired))?
                .verify_procedural_selection_receipt(receipt)
                .map_err(|_| feedback_error(crate::ProceduralLearningErrorKeyV1::ReceiptInvalid))?;
        }
        let mut planned =
            match self.plan_agent_tool_feedback_application(job, &record, evidence, now_secs) {
                Ok(plan) => plan,
                Err(error) => {
                    let rejection = match &error {
                        Error::Other { source, .. } => source
                            .downcast_ref::<crate::ProceduralLearningSdkError>()
                            .filter(|typed| {
                                matches!(
                                    typed.key,
                                    crate::ProceduralLearningErrorKeyV1::EvidenceConflict
                                        | crate::ProceduralLearningErrorKeyV1::ScopeMismatch
                                )
                            })
                            .map(|typed| typed.key),
                        _ => None,
                    };
                    let Some(key) = rejection else {
                        return Err(error);
                    };
                    ProceduralFeedbackApplicationPlan {
                        mutations: Vec::new(),
                        preconditions: Vec::new(),
                        owner_bindings: Vec::new(),
                        accepted_count: 0,
                        partially_accepted_count: 0,
                        method_dispositions: Vec::new(),
                        deferred_count: 0,
                        rejected_count: job.feedback_source()?.submitted_count,
                        changed_count: 0,
                        rejection_cause: Some(key),
                    }
                }
            };
        merge_json_preconditions(&mut planned.preconditions, source_preconditions)?;
        merge_json_preconditions(
            &mut planned.preconditions,
            vec![StoreJsonPrecondition::Exact {
                namespace: crate::store_internal::schema::PROCEDURAL_PRODUCER_HEAD_NAMESPACE.into(),
                key: producer.head.binding_key.clone(),
                value: bm_core::compact_runtime::json::to_value(&producer.head).map_err(|_| {
                    feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                })?,
            }],
        )?;
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "procedural_feedback_complete",
                "durable procedural completion requires StorePlatform",
            )
        })?;
        let turn_fence =
            crate::store_internal::unified_transcript_cas::TranscriptTurnCasFence::load_settled(
                store,
                &key,
                &job.feedback_source()?.identity.mounted_subject_id,
                &job.feedback_source()?.identity.turn_id,
            )?;
        if turn_fence.header.turn_seq != record.sequence
            || bm_core::memory::CanonicalTurnCommitmentV1::from_turn_header(&turn_fence.header)?
                != bm_core::memory::CanonicalTurnCommitmentV1::from_turn_record(&record)?
        {
            return Err(Error::conflict(
                "procedural_feedback_evidence",
                "canonical transcript changed before completion",
            ));
        }
        merge_json_preconditions(
            &mut planned.preconditions,
            vec![turn_fence.into_exact_precondition()],
        )?;
        let method_preconditions =
            crate::store_internal::procedural_feedback::method_application_preconditions(
                store,
                job,
                &planned.mutations,
                &planned.owner_bindings,
                &planned.preconditions,
                &self.runtime_budget(),
                now_secs,
            )?;
        merge_json_preconditions(&mut planned.preconditions, method_preconditions)?;
        complete_procedural_feedback_job(
            store,
            self.memory_write_transaction_scope(),
            &self.runtime_budget(),
            ProceduralFeedbackCompletionInput {
                job_id: job.job_id.clone(),
                lease_owner: lease_owner.to_string(),
                lease_epoch: job.lease_epoch,
                operation_id: format!("procedural-feedback-{}", job.job_id),
                actor_subject_id: self.config.scoped_runtime.actor_subject_id.clone(),
                experience_mutations: planned.mutations,
                experience_preconditions: planned.preconditions,
                applied_owner_bindings: planned.owner_bindings,
                accepted_count: planned.accepted_count,
                partially_accepted_count: planned.partially_accepted_count,
                method_dispositions: planned.method_dispositions,
                deferred_count: planned.deferred_count,
                rejected_count: planned.rejected_count,
                changed_count: planned.changed_count,
                reason_digest: sha256_field_digest(&[
                    b"procedural_feedback_governance_v1",
                    &planned.accepted_count.to_be_bytes(),
                    &planned.partially_accepted_count.to_be_bytes(),
                    &planned.deferred_count.to_be_bytes(),
                    &planned.rejected_count.to_be_bytes(),
                    &bm_core::compact_runtime::json::to_vec(&planned.rejection_cause).map_err(
                        |_| feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired),
                    )?,
                ]),
                completed_at: now_secs,
            },
        )
    }

    pub(super) fn plan_agent_tool_feedback_application(
        &self,
        job: &ProceduralFeedbackJobV2,
        source_record: &bm_core::memory::TranscriptTurnRecord,
        evidence: &PostTurnLearningEvidenceV3,
        now_secs: u64,
    ) -> Result<ProceduralFeedbackApplicationPlan> {
        let runtime_budget = self.runtime_budget();
        let limits = &runtime_budget.governed_state_budget;
        let identity = &job.feedback_source()?.identity;
        let owning_scope = AgentToolExperienceOwningScopeV1::Subject {
            mounted_subject_id: identity.mounted_subject_id.clone(),
        };
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "procedural_feedback_planning",
                "procedural feedback planning requires StorePlatform",
            )
        })?;
        let registries = self.agent_tool_registries();
        let mut collected = self.collect_agent_tool_feedback_updates(
            store,
            &registries,
            job,
            &owning_scope,
            source_record,
            evidence,
        )?;
        let (mut mutations, mut preconditions, owner_bindings) = self
            .plan_agent_tool_experience_updates(
                store,
                &registries,
                limits,
                job,
                &owning_scope,
                &mut collected,
                now_secs,
            )?;
        let (accepted_count, partially_accepted_count, rejected_count) =
            tally_feedback_group_outcomes(
                evidence,
                &collected.group_has_accepted_item,
                &mut collected.method_dispositions,
                job.feedback_source()?.submitted_count,
            )?;
        let owner_bindings = self.plan_runtime_skill_feedback_updates(
            store,
            limits,
            job,
            source_record,
            evidence,
            owner_bindings,
            &mut mutations,
            &mut preconditions,
            now_secs,
        )?;
        self.collect_task_learning_feedback_preconditions(evidence, &mut preconditions)?;
        let changed_count = u32::try_from(owner_bindings.len()).map_err(|_| {
            Error::config(
                "procedural_feedback_planning",
                "changed owner count overflow",
            )
        })?;
        // Selection freshness and the typed owner planner can depend on the
        // same source. Preserve one exact CAS per address; divergent snapshots
        // are evidence conflicts, never last-writer-wins conditions.
        let mut normalized_preconditions = Vec::new();
        merge_json_preconditions(&mut normalized_preconditions, preconditions)
            .map_err(|_| feedback_error(crate::ProceduralLearningErrorKeyV1::EvidenceConflict))?;
        Ok(ProceduralFeedbackApplicationPlan {
            mutations,
            preconditions: normalized_preconditions,
            owner_bindings,
            accepted_count,
            partially_accepted_count,
            method_dispositions: collected.method_dispositions,
            deferred_count: 0,
            rejected_count,
            changed_count,
            rejection_cause: None,
        })
    }

    fn collect_task_learning_feedback_preconditions(
        &self,
        evidence: &PostTurnLearningEvidenceV3,
        preconditions: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<()> {
        for feedback in &evidence.task_learning_feedback {
            let current = self
                .config
                .platform
                .task_learning_store()
                .get(&feedback.learning_id)?
                .ok_or_else(|| {
                    feedback_error(crate::ProceduralLearningErrorKeyV1::EvidenceConflict)
                })?;
            if !current
                .permits_usage_feedback(&self.config.scope.channel, &self.config.scope.chat_id)
                || current.canonical_content_digest()? != feedback.learning_digest
            {
                return Err(feedback_error(
                    crate::ProceduralLearningErrorKeyV1::EvidenceConflict,
                ));
            }
            let task_learning_key =
                crate::store_internal::unified_transcript::scoped_task_learning_key(
                    &self.config.memory_space_id,
                    &self.config.subject_id,
                    &current.learning_id,
                );
            preconditions.push(StoreJsonPrecondition::Exact {
                namespace: "task_learning".to_owned(),
                key: task_learning_key,
                value: bm_core::compact_runtime::json::to_value(&current).map_err(|_| {
                    feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                })?,
            });
        }
        Ok(())
    }

    fn collect_agent_tool_feedback_updates(
        &self,
        store: &StorePlatform,
        registries: &[AgentToolRegistrySnapshot],
        job: &ProceduralFeedbackJobV2,
        owning_scope: &AgentToolExperienceOwningScopeV1,
        source_record: &bm_core::memory::TranscriptTurnRecord,
        evidence: &PostTurnLearningEvidenceV3,
    ) -> Result<CollectedToolFeedbackInputs> {
        self.validate_feedback_sources(evidence)?;
        let current_contributions = evidence.execution_contributions_for_job(job)?;
        let contributions = current_contributions
            .iter()
            .map(|value| (value.contribution_id.clone(), value.clone()))
            .collect_btree_map();
        let mut source_preconditions = Vec::new();
        let mut adopted_materials = BTreeMap::new();
        let current_tasks =
            evidence.method_task_contributions_for_job(job, source_record, |reference| {
                self.validate_production_tool(
                    &reference.registry_ref,
                    &reference.tool_id,
                    &reference.schema_fingerprint,
                )?;
                let key = bm_core::skills::agent_tool_experience_material_key(
                    &reference.memory_space_id,
                    owning_scope,
                    &reference.owner_revision.owner_ref,
                    reference.owner_revision.owner_revision,
                )?;
                let document = store
                    .read_json_docs_by_keys(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, &[key])?
                    .pop()
                    .ok_or_else(|| {
                        feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                    })?;
                let material: AgentToolExperienceRevisionMaterialV4 =
                    bm_core::compact_runtime::json::from_value(document.value.clone()).map_err(
                        |_| feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired),
                    )?;
                source_preconditions.push(StoreJsonPrecondition::Exact {
                    namespace: document.namespace,
                    key: document.key,
                    value: document.value,
                });
                adopted_materials.insert(material.owner_ref.owner_id.clone(), material.clone());
                Ok(material)
            })?;
        let task_contributions = current_tasks
            .iter()
            .map(|task| (task.contribution_id.clone(), task.clone()))
            .collect_btree_map();
        let mut collected = CollectedToolFeedbackInputs {
            contributions,
            task_contributions,
            updates: BTreeMap::new(),
            method_dispositions: Vec::new(),
            group_has_accepted_item: vec![false; evidence.agent_tool_feedback.len()],
            source_preconditions,
        };
        for (group_index, feedback) in evidence.agent_tool_feedback.iter().enumerate() {
            self.collect_single_agent_tool_feedback_group(
                registries,
                job,
                owning_scope,
                &current_contributions,
                group_index,
                feedback,
                &mut collected,
            )?;
        }
        attach_adopted_method_tasks(&current_tasks, &adopted_materials, &mut collected.updates)?;
        Ok(collected)
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_single_agent_tool_feedback_group(
        &self,
        registries: &[AgentToolRegistrySnapshot],
        job: &ProceduralFeedbackJobV2,
        owning_scope: &AgentToolExperienceOwningScopeV1,
        current_contributions: &[bm_core::memory::ToolExecutionContributionV1],
        group_index: usize,
        feedback: &bm_core::memory::AdmittedAgentToolEvidenceV1,
        collected: &mut CollectedToolFeedbackInputs,
    ) -> Result<()> {
        use bm_core::memory::{
            ProceduralFeedbackMethodDispositionV1, ProceduralMethodDispositionPhaseV1,
            ToolExecutionCountsV1,
        };
        use bm_core::skills::{AgentToolExperienceBodyV1 as Body, AgentToolMethodSourceRefV2};

        let registry = registries
            .iter()
            .find(|registry| registry.registry_ref() == feedback.registry_ref)
            .ok_or_else(|| feedback_error(crate::ProceduralLearningErrorKeyV1::EvidenceConflict))?;
        if !self
            .procedural_applicability_for_conversation(
                &job.feedback_source()?.identity.conversation_id,
            )?
            .permits_registry_scope(&registry.scope)
        {
            return Err(feedback_error(
                crate::ProceduralLearningErrorKeyV1::ScopeMismatch,
            ));
        }
        for rejected in &feedback.rejected_methods {
            collected
                .method_dispositions
                .push(ProceduralFeedbackMethodDispositionV1 {
                    feedback_group_ordinal: group_index as u32,
                    method_ordinal: rejected.input_index,
                    phase: ProceduralMethodDispositionPhaseV1::Intake,
                    rejection: rejected.rejection,
                });
        }
        let facts = current_contributions
            .iter()
            .filter(|value| {
                value.tool.registry_ref == feedback.registry_ref
                    && value.tool.tool_id == feedback.tool_id
                    && value.tool.schema_fingerprint == feedback.schema_fingerprint
                    && feedback.execution_facts.contains(&value.fact)
            })
            .collect::<Vec<_>>();
        let mut bodies = Vec::new();
        if !facts.is_empty() {
            let mut refs = facts
                .iter()
                .map(|value| {
                    value.reference().map_err(|_| {
                        feedback_error(crate::ProceduralLearningErrorKeyV1::EvidenceConflict)
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            refs.compact_sort_by(|a, b| a.contribution_id.cmp(&b.contribution_id));
            bodies.push((
                Body::Execution {
                    counts: ToolExecutionCountsV1::default(),
                    contributions: refs,
                },
                None,
            ));
            collected.group_has_accepted_item[group_index] = true;
        }
        let admitted_ordinals = (0..feedback.submitted_method_count).filter(|index| {
            !feedback
                .rejected_methods
                .iter()
                .any(|item| item.input_index == *index)
        });
        for (ordinal, method) in admitted_ordinals.zip(&feedback.method_evidence) {
            let mut refs = facts
                .iter()
                .filter(|value| method.execution_refs.contains(&value.fact.observation_id))
                .map(|value| {
                    value.reference().map_err(|_| {
                        feedback_error(crate::ProceduralLearningErrorKeyV1::EvidenceConflict)
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            refs.compact_sort_by(|a, b| a.contribution_id.cmp(&b.contribution_id));
            let mut body = Body::Method {
                usage_contributions: Vec::new(),
                task_signature: method.task_signature.clone(),
                procedure: method.body.clone(),
                constraints: Vec::new(),
                sources: Vec::new(),
            };
            let method_digest = body.method_content_digest()?.ok_or_else(|| {
                feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
            })?;
            if let Body::Method { sources, .. } = &mut body {
                sources.push(AgentToolMethodSourceRefV2::ProducerDeclaration {
                    source_job_id: job.job_id.clone(),
                    method_id: method.method_id.clone(),
                    method_digest,
                    execution_refs: refs,
                });
            }
            bodies.push((body, Some(ordinal)));
        }
        for (body, ordinal) in bodies {
            let owner_id = canonical_agent_tool_experience_owner_id(
                &job.feedback_source()?.identity.memory_space_id,
                owning_scope,
                &registry.registry_id,
                &registry.scope,
                &feedback.tool_id,
                &feedback.schema_fingerprint,
                &body.focus(),
            )?;
            let update =
                collected
                    .updates
                    .entry(owner_id)
                    .or_insert_with(|| ProceduralExperienceUpdate {
                        tool: bm_core::memory::ProceduralProducerToolV1 {
                            registry_ref: feedback.registry_ref.clone(),
                            tool_id: feedback.tool_id.clone(),
                            schema_fingerprint: feedback.schema_fingerprint.clone(),
                        },
                        body: body.clone(),
                        method_inputs: Vec::new(),
                    });
            if let Some(ordinal) = ordinal {
                update.method_inputs.push((group_index as u32, ordinal));
            }
            match (&mut update.body, body) {
                (
                    Body::Execution {
                        contributions: existing,
                        ..
                    },
                    Body::Execution {
                        contributions: added,
                        ..
                    },
                ) => {
                    existing.extend(added);
                    existing.compact_sort_by(|a, b| a.contribution_id.cmp(&b.contribution_id));
                    existing.dedup();
                }
                (
                    Body::Method {
                        procedure, sources, ..
                    },
                    Body::Method {
                        procedure: added_procedure,
                        sources: added,
                        ..
                    },
                ) => {
                    // Contradictory declarations inside a single input cannot
                    // choose a winning method by array order.
                    if *procedure != added_procedure {
                        return Err(feedback_error(
                            crate::ProceduralLearningErrorKeyV1::EvidenceConflict,
                        ));
                    }
                    sources.extend(added);
                    AgentToolMethodSourceRefV2::canonicalize(sources)?;
                }
                _ => {
                    return Err(feedback_error(
                        crate::ProceduralLearningErrorKeyV1::RepairRequired,
                    ))
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn plan_agent_tool_experience_updates(
        &self,
        store: &StorePlatform,
        registries: &[AgentToolRegistrySnapshot],
        limits: &bm_core::budget::GovernedStateRuntimeBudget,
        job: &ProceduralFeedbackJobV2,
        owning_scope: &AgentToolExperienceOwningScopeV1,
        collected: &mut CollectedToolFeedbackInputs,
        now_secs: u64,
    ) -> Result<(
        Vec<StoreMutation>,
        Vec<StoreJsonPrecondition>,
        Vec<bm_core::memory::ProceduralAppliedOwnerBindingV1>,
    )> {
        let memory_space_id = &job.feedback_source()?.identity.memory_space_id;
        let manifest_key = agent_tool_experience_scope_manifest_key(memory_space_id, owning_scope)?;
        let mut manifest = store
            .read_json_docs_by_keys(
                AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
                &[manifest_key],
            )?
            .pop()
            .map(|doc| {
                bm_core::compact_runtime::json::from_value::<AgentToolExperienceScopeManifestV1>(
                    doc.value,
                )
                .map_err(|error| Error::config("procedural_feedback_planning", error.to_string()))
            })
            .transpose()?;
        let updates = std::mem::take(&mut collected.updates);
        let mut plans = Vec::new();
        for (owner_id, mut update) in updates {
            let tool = update.tool.clone();
            let registry = registries
                .iter()
                .find(|registry| registry.registry_ref() == tool.registry_ref)
                .ok_or_else(|| {
                    feedback_error(crate::ProceduralLearningErrorKeyV1::EvidenceConflict)
                })?;
            let owner_ref = GovernedMemoryOwnerRef::new(
                GovernedMemoryOwnerPlane::AgentToolExperience,
                owner_id,
            );
            let (previous_head, previous_material) = read_agent_tool_experience_head_and_material(
                store,
                memory_space_id,
                owning_scope,
                &owner_ref,
            )?;
            if self.merge_retained_tool_experience_update(
                &mut update,
                previous_head.as_ref(),
                previous_material.as_ref(),
                collected,
            )? {
                continue;
            }
            if update.body.contribution_count()
                > limits.max_agent_tool_experience_evidence_refs_per_owner
            {
                return Err(feedback_error(
                    crate::ProceduralLearningErrorKeyV1::BudgetExceeded,
                ));
            }
            let (exact_contributions, exact_tasks) = resolve_agent_tool_update_contributions(
                store,
                job,
                &tool,
                &update.body,
                collected,
            )?;
            let (body, status) = bm_core::memory::reduce_agent_tool_experience_contributions(
                &job.work.subject_scope(),
                &tool,
                &update.body,
                &exact_contributions,
                &exact_tasks,
                previous_material.as_ref().map(|material| material.status),
                limits.max_agent_tool_experience_evidence_refs_per_owner,
            )
            .map_err(|_| feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired))?;
            update.body = body;
            for (group, _) in &update.method_inputs {
                collected.group_has_accepted_item[*group as usize] = true;
            }
            let revision = previous_head
                .as_ref()
                .map(|head| head.current_revision.checked_add(1))
                .unwrap_or(Some(1))
                .ok_or_else(|| {
                    feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                })?;
            if usize::try_from(revision).unwrap_or(usize::MAX)
                > limits.max_agent_tool_experience_revisions_per_owner
            {
                return Err(feedback_error(
                    crate::ProceduralLearningErrorKeyV1::BudgetExceeded,
                ));
            }
            let predecessor = previous_material
                .as_ref()
                .map(AgentToolExperienceRetainedRevisionDigestV3::from_material)
                .transpose()?;
            let material = AgentToolExperienceRevisionMaterialV4::build(
                memory_space_id,
                owning_scope.clone(),
                &registry.registry_id,
                registry.scope.clone(),
                &tool.tool_id,
                &tool.schema_fingerprint,
                revision,
                update.body,
                status,
                MemoryPrivacyClass::SharedWithSubject,
                previous_material
                    .as_ref()
                    .map_or(now_secs, |material| material.created_at),
                now_secs,
                predecessor,
            )?;
            let mut retained = previous_head
                .as_ref()
                .map(|head| head.retained_revisions.clone())
                .unwrap_or_default();
            retained.push(AgentToolExperienceRetainedRevisionDigestV3::from_material(
                &material,
            )?);
            let head = AgentToolExperienceOwnerHeadV3::build(
                memory_space_id,
                owning_scope.clone(),
                material.owner_ref.clone(),
                revision,
                retained,
            )?;
            let binding =
                AgentToolExperienceHeadBindingV1::from_head_and_material(&head, &material)?;
            let mut bindings = manifest
                .as_ref()
                .map(|manifest| manifest.bindings.clone())
                .unwrap_or_default();
            bindings.retain(|candidate| candidate.owner_ref != head.owner_ref);
            bindings.push(binding);
            let next_manifest = AgentToolExperienceScopeManifestV1::build(
                manifest
                    .as_ref()
                    .map_or(1, |manifest| manifest.revision.saturating_add(1)),
                memory_space_id,
                owning_scope.clone(),
                bindings,
                limits.max_agent_tool_experience_owners_per_subject,
            )?;
            plans.push(AgentToolExperienceStoreMutationPlanV1::try_new(
                format!("procedural-feedback-{}", job.job_id),
                self.config.scoped_runtime.actor_subject_id.clone(),
                self.memory_write_transaction_scope(),
                previous_head,
                manifest.clone(),
                material,
                head,
                next_manifest.clone(),
                now_secs,
            )?);
            manifest = Some(next_manifest);
        }
        let (mutations, mut preconditions, owner_revisions) = combine_agent_tool_experience_plans(
            &plans,
            limits.max_agent_tool_experience_owners_per_subject,
        )?;
        preconditions.extend(std::mem::take(&mut collected.source_preconditions));
        let owner_bindings = build_agent_tool_owner_bindings(owner_revisions, &mutations)?;
        Ok((mutations, preconditions, owner_bindings))
    }

    fn merge_retained_tool_experience_update(
        &self,
        update: &mut ProceduralExperienceUpdate,
        previous_head: Option<&AgentToolExperienceOwnerHeadV3>,
        previous_material: Option<&AgentToolExperienceRevisionMaterialV4>,
        collected: &mut CollectedToolFeedbackInputs,
    ) -> Result<bool> {
        use bm_core::memory::{
            ProceduralEvidenceRejection, ProceduralFeedbackMethodDispositionV1,
            ProceduralMethodDispositionPhaseV1,
        };
        use bm_core::skills::{AgentToolExperienceBodyV1 as Body, AgentToolMethodSourceRefV2};

        let Some(previous) = previous_material else {
            return Ok(false);
        };
        let authorized =
            self.authorized_retained_tool_material(previous, &mut collected.source_preconditions)?;
        let authorized_body = authorized.body.as_ref().map(|(body, _)| body);
        let method_content_conflict =
            update.body.method_content_digest()? != previous.body.method_content_digest()?;
        match (&mut update.body, &previous.body) {
            (Body::Execution { contributions, .. }, Body::Execution { .. }) => {
                if let Some(Body::Execution {
                    contributions: retained,
                    ..
                }) = authorized_body
                {
                    contributions.extend(retained.clone());
                }
                contributions.compact_sort_by(|a, b| a.contribution_id.cmp(&b.contribution_id));
                contributions.dedup();
            }
            (
                Body::Method {
                    sources,
                    usage_contributions,
                    ..
                },
                Body::Method { .. },
            ) => {
                if method_content_conflict {
                    for (group, ordinal) in &update.method_inputs {
                        collected
                            .method_dispositions
                            .push(ProceduralFeedbackMethodDispositionV1 {
                                feedback_group_ordinal: *group,
                                method_ordinal: *ordinal,
                                phase: ProceduralMethodDispositionPhaseV1::Application,
                                rejection: ProceduralEvidenceRejection::MethodOwnerContentConflict,
                            });
                    }
                    let head = previous_head.ok_or_else(|| {
                        feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                    })?;
                    collected
                        .source_preconditions
                        .push(StoreJsonPrecondition::Exact {
                            namespace: AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.to_owned(),
                            key: head.physical_key.clone(),
                            value: bm_core::compact_runtime::json::to_value(head).map_err(
                                |_| {
                                    feedback_error(
                                        crate::ProceduralLearningErrorKeyV1::RepairRequired,
                                    )
                                },
                            )?,
                        });
                    return Ok(true);
                }
                if let Some(Body::Method {
                    sources: retained, ..
                }) = authorized_body
                {
                    sources.extend(retained.clone());
                }
                usage_contributions.extend(authorized.retained_tasks);
                AgentToolMethodSourceRefV2::canonicalize(sources)?;
                usage_contributions
                    .compact_sort_by(|a, b| a.contribution_id.cmp(&b.contribution_id));
                usage_contributions.dedup();
            }
            _ => {
                return Err(feedback_error(
                    crate::ProceduralLearningErrorKeyV1::RepairRequired,
                ))
            }
        }
        Ok(false)
    }

    #[allow(clippy::too_many_arguments)]
    fn plan_runtime_skill_feedback_updates(
        &self,
        store: &StorePlatform,
        limits: &bm_core::budget::GovernedStateRuntimeBudget,
        job: &ProceduralFeedbackJobV2,
        source_record: &bm_core::memory::TranscriptTurnRecord,
        evidence: &PostTurnLearningEvidenceV3,
        mut owner_bindings: Vec<bm_core::memory::ProceduralAppliedOwnerBindingV1>,
        mutations: &mut Vec<StoreMutation>,
        preconditions: &mut Vec<StoreJsonPrecondition>,
        now_secs: u64,
    ) -> Result<Vec<bm_core::memory::ProceduralAppliedOwnerBindingV1>> {
        let mut runtime_records = self.plan_runtime_promotions_from_accepted_experiences(
            job,
            source_record,
            mutations,
            preconditions,
            now_secs,
        )?;
        for record in &runtime_records {
            owner_bindings.push(
                bm_core::memory::ProceduralAppliedOwnerBindingV1::RuntimeSkill {
                    binding: bm_core::skills::RuntimeSkillOwnerBinding::from_record(record)?,
                },
            );
        }
        let mut runtime_feedback = BTreeMap::<String, Vec<_>>::new();
        let new_usage =
            evidence.runtime_skill_contributions_for_job(job, source_record.created_at)?;
        for feedback in &evidence.runtime_skill_feedback {
            runtime_feedback
                .entry(feedback.locator.owner_id().to_owned())
                .or_default()
                .push(feedback);
        }
        for feedbacks in runtime_feedback.into_values() {
            let first = feedbacks[0];
            let snapshot = self.read_runtime_skill_locator_snapshot(
                &first.locator,
                "procedural_runtime_feedback",
            )?;
            let current = runtime_skill_record_for_locator(
                &snapshot,
                &first.locator,
                "procedural_runtime_feedback",
            )?;
            if feedbacks
                .iter()
                .any(|feedback| feedback.selected_content_digest != current.content_digest)
            {
                return Err(feedback_error(
                    crate::ProceduralLearningErrorKeyV1::EvidenceConflict,
                ));
            }
            preconditions.push(StoreJsonPrecondition::Exact {
                namespace: crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE.to_owned(),
                key: current.physical_key.clone(),
                value: bm_core::compact_runtime::json::to_value(current).map_err(|_| {
                    feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                })?,
            });
            if first.locator.owning_scope() == &RuntimeSkillOwningScope::SharedProgram {
                continue;
            }
            let mut usage = new_usage
                .iter()
                .filter(|contribution| {
                    contribution.locator.owner_id() == current.owner_ref.owner_id
                })
                .cloned()
                .collect::<Vec<_>>();
            for reference in &current.lifecycle.usage_outcome.contributions {
                let (ledger, doc) =
                    load_validated_feedback_ledger(store, &reference.source_job_id)?;
                let contribution = ledger
                    .runtime_skill_contributions
                    .iter()
                    .find(|contribution| contribution.reference().ok().as_ref() == Some(reference))
                    .ok_or_else(|| {
                        feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                    })?;
                if contribution.locator.owner_id() != current.owner_ref.owner_id {
                    return Err(feedback_error(
                        crate::ProceduralLearningErrorKeyV1::RepairRequired,
                    ));
                }
                usage.push(contribution.clone());
                preconditions.push(StoreJsonPrecondition::Exact {
                    namespace: doc.namespace,
                    key: doc.key,
                    value: doc.value,
                });
            }
            let next = current.apply_usage_contributions(
                &usage,
                limits.max_agent_tool_experience_evidence_refs_per_owner,
                now_secs,
            )?;
            if next != *current {
                owner_bindings.push(
                    bm_core::memory::ProceduralAppliedOwnerBindingV1::RuntimeSkill {
                        binding: bm_core::skills::RuntimeSkillOwnerBinding::from_record(&next)?,
                    },
                );
                runtime_records.push(next);
            }
        }
        if !runtime_records.is_empty() {
            let scope = RuntimeSkillOwningScope::Subject {
                mounted_subject_id: evidence.mounted_subject_id.clone(),
            };
            let plan = self.plan_runtime_skill_owner_records(&scope, runtime_records)?;
            if !plan.blob_preconditions.is_empty() {
                return Err(feedback_error(
                    crate::ProceduralLearningErrorKeyV1::RepairRequired,
                ));
            }
            mutations.extend(plan.mutations);
            preconditions.extend(plan.preconditions);
        }
        Ok(owner_bindings)
    }
}

fn read_agent_tool_experience_head_and_material(
    store: &StorePlatform,
    memory_space_id: &str,
    owning_scope: &AgentToolExperienceOwningScopeV1,
    owner_ref: &GovernedMemoryOwnerRef,
) -> Result<(
    Option<AgentToolExperienceOwnerHeadV3>,
    Option<AgentToolExperienceRevisionMaterialV4>,
)> {
    let head_key = agent_tool_experience_head_key(memory_space_id, owning_scope, owner_ref)?;
    let previous_head = store
        .read_json_docs_by_keys(AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, &[head_key])?
        .pop()
        .map(|doc| {
            bm_core::compact_runtime::json::from_value::<AgentToolExperienceOwnerHeadV3>(doc.value)
                .map_err(|_| feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired))
        })
        .transpose()?;
    if previous_head.as_ref().is_some_and(|head| {
        head.state == bm_core::skills::AgentToolExperienceHeadStateV3::Tombstoned
    }) {
        return Err(feedback_error(
            crate::ProceduralLearningErrorKeyV1::EvidenceConflict,
        ));
    }
    let previous_material = previous_head
        .as_ref()
        .map(|head| {
            let revision = head.retained_revisions.last().ok_or_else(|| {
                feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
            })?;
            let doc = store
                .read_json_docs_by_keys(
                    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                    std::slice::from_ref(&revision.material_key),
                )?
                .pop()
                .ok_or_else(|| {
                    feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                })?;
            let material: AgentToolExperienceRevisionMaterialV4 =
                bm_core::compact_runtime::json::from_value(doc.value).map_err(|_| {
                    feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                })?;
            AgentToolExperienceHeadBindingV1::from_head_and_material(head, &material)?;
            Ok::<_, Error>(material)
        })
        .transpose()?;
    Ok((previous_head, previous_material))
}

fn build_agent_tool_owner_bindings(
    owner_revisions: Vec<bm_core::memory::GovernedOwnerRevisionRef>,
    mutations: &[StoreMutation],
) -> Result<Vec<bm_core::memory::ProceduralAppliedOwnerBindingV1>> {
    owner_revisions
        .into_iter()
        .map(|revision| {
            let content_digest = mutations
                .iter()
                .find_map(|mutation| match mutation {
                    StoreMutation::PutJson {
                        namespace, value, ..
                    } if namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => {
                        bm_core::compact_runtime::json::from_value::<
                            AgentToolExperienceRevisionMaterialV4,
                        >(value.clone())
                        .ok()
                        .filter(|material| {
                            material.owner_ref == revision.owner_ref
                                && material.owner_revision == revision.owner_revision
                        })
                        .map(|material| material.content_digest)
                    }
                    _ => None,
                })
                .ok_or_else(|| {
                    feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                })?;
            Ok(
                bm_core::memory::ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                    owner_revision: revision,
                    content_digest,
                },
            )
        })
        .collect()
}

fn load_validated_feedback_ledger(
    store: &StorePlatform,
    source_job_id: &str,
) -> Result<(
    bm_core::memory::ProceduralFeedbackApplicationLedgerV3,
    crate::StoreSnapshotJsonDoc,
)> {
    let document = store
        .read_json_docs_by_keys(
            crate::store_internal::schema::PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
            std::slice::from_ref(&source_job_id.to_string()),
        )?
        .pop()
        .ok_or_else(|| feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired))?;
    let ledger: bm_core::memory::ProceduralFeedbackApplicationLedgerV3 =
        bm_core::compact_runtime::json::from_value(document.value.clone())
            .map_err(|_| feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired))?;
    ledger.validate()?;
    Ok((ledger, document))
}

fn merge_scoped_feedback_ledger(
    store: &StorePlatform,
    job: &ProceduralFeedbackJobV2,
    source_job_id: &str,
    collected: &mut CollectedToolFeedbackInputs,
    include_tasks: bool,
) -> Result<()> {
    let identity = &job.feedback_source()?.identity;
    let (ledger, document) = load_validated_feedback_ledger(store, source_job_id)?;
    if ledger.job_id != source_job_id
        || ledger.identity.memory_space_id != identity.memory_space_id
        || ledger.identity.mounted_subject_id != identity.mounted_subject_id
    {
        return Err(feedback_error(
            crate::ProceduralLearningErrorKeyV1::RepairRequired,
        ));
    }
    if include_tasks {
        for task in ledger.method_task_contributions {
            if collected
                .task_contributions
                .insert(task.contribution_id.clone(), task.clone())
                .is_some_and(|old| old != task)
            {
                return Err(feedback_error(
                    crate::ProceduralLearningErrorKeyV1::EvidenceConflict,
                ));
            }
        }
    }
    for fact in ledger.execution_contributions {
        if collected
            .contributions
            .insert(fact.contribution_id.clone(), fact.clone())
            .is_some_and(|old| old != fact)
        {
            return Err(feedback_error(
                crate::ProceduralLearningErrorKeyV1::EvidenceConflict,
            ));
        }
    }
    collected
        .source_preconditions
        .push(StoreJsonPrecondition::Exact {
            namespace: document.namespace,
            key: document.key,
            value: document.value,
        });
    Ok(())
}

fn resolve_agent_tool_update_contributions(
    store: &StorePlatform,
    job: &ProceduralFeedbackJobV2,
    tool: &bm_core::memory::ProceduralProducerToolV1,
    body: &bm_core::skills::AgentToolExperienceBodyV1,
    collected: &mut CollectedToolFeedbackInputs,
) -> Result<(
    Vec<bm_core::memory::ToolExecutionContributionV1>,
    Vec<bm_core::memory::MethodTaskContributionV1>,
)> {
    use bm_core::skills::AgentToolExperienceBodyV1 as Body;

    let mut task_execution_refs = Vec::new();
    let mut exact_tasks = Vec::new();
    for reference in body.method_usage_contributions() {
        if !collected
            .task_contributions
            .contains_key(&reference.contribution_id)
        {
            merge_scoped_feedback_ledger(store, job, &reference.source_job_id, collected, true)?;
        }
        let task = collected
            .task_contributions
            .get(&reference.contribution_id)
            .ok_or_else(|| feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired))?;
        if task.reference()? != *reference {
            return Err(feedback_error(
                crate::ProceduralLearningErrorKeyV1::EvidenceConflict,
            ));
        }
        task_execution_refs.extend(task.execution_refs.clone());
        exact_tasks.push(task.clone());
    }
    let mut refs = match body {
        Body::Execution { contributions, .. } => contributions.iter().collect::<Vec<_>>(),
        Body::Method { sources, .. } => sources
            .iter()
            .flat_map(|source| source.execution_refs())
            .collect(),
    };
    refs.extend(task_execution_refs.iter());
    // Follow only this owner's retained contribution roots. Unrelated
    // subjects/tools must not consume this operation's read budget.
    for reference in &refs {
        if !collected
            .contributions
            .contains_key(&reference.contribution_id)
        {
            merge_scoped_feedback_ledger(store, job, &reference.source_job_id, collected, false)?;
        }
    }
    let identity = &job.feedback_source()?.identity;
    let exact_contributions = refs
        .into_iter()
        .map(|reference| {
            let fact = collected
                .contributions
                .get(&reference.contribution_id)
                .ok_or_else(|| {
                    feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                })?;
            if fact.reference().ok().as_ref() != Some(reference)
                || fact.source.memory_space_id != identity.memory_space_id
                || fact.source.mounted_subject_id != identity.mounted_subject_id
                || fact.tool.registry_ref != tool.registry_ref
                || fact.tool.tool_id != tool.tool_id
                || fact.tool.schema_fingerprint != tool.schema_fingerprint
            {
                return Err(feedback_error(
                    crate::ProceduralLearningErrorKeyV1::RepairRequired,
                ));
            }
            Ok(fact.clone())
        })
        .collect::<Result<Vec<_>>>()?;
    Ok((exact_contributions, exact_tasks))
}

fn attach_adopted_method_tasks(
    current_tasks: &[bm_core::memory::MethodTaskContributionV1],
    adopted_materials: &BTreeMap<String, AgentToolExperienceRevisionMaterialV4>,
    updates: &mut BTreeMap<String, ProceduralExperienceUpdate>,
) -> Result<()> {
    use bm_core::skills::AgentToolExperienceBodyV1 as Body;
    for task in current_tasks {
        let reference = &task.adoption.method;
        let material = adopted_materials
            .get(&reference.owner_revision.owner_ref.owner_id)
            .ok_or_else(|| feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired))?;
        let update = updates
            .entry(material.owner_ref.owner_id.clone())
            .or_insert_with(|| {
                let mut body = material.body.clone();
                if let Body::Method {
                    usage_contributions,
                    ..
                } = &mut body
                {
                    usage_contributions.clear();
                }
                ProceduralExperienceUpdate {
                    tool: bm_core::memory::ProceduralProducerToolV1 {
                        registry_ref: reference.registry_ref.clone(),
                        tool_id: reference.tool_id.clone(),
                        schema_fingerprint: reference.schema_fingerprint.clone(),
                    },
                    body,
                    method_inputs: Vec::new(),
                }
            });
        if update.body.method_content_digest()? != Some(task.method_content_digest.clone()) {
            return Err(feedback_error(
                crate::ProceduralLearningErrorKeyV1::EvidenceConflict,
            ));
        }
        let Body::Method {
            usage_contributions,
            ..
        } = &mut update.body
        else {
            return Err(feedback_error(
                crate::ProceduralLearningErrorKeyV1::EvidenceConflict,
            ));
        };
        usage_contributions.push(task.reference()?);
    }
    Ok(())
}

struct CollectedToolFeedbackInputs {
    contributions: BTreeMap<String, bm_core::memory::ToolExecutionContributionV1>,
    task_contributions: BTreeMap<String, bm_core::memory::MethodTaskContributionV1>,
    updates: BTreeMap<String, ProceduralExperienceUpdate>,
    method_dispositions: Vec<bm_core::memory::ProceduralFeedbackMethodDispositionV1>,
    group_has_accepted_item: Vec<bool>,
    source_preconditions: Vec<StoreJsonPrecondition>,
}

fn tally_feedback_group_outcomes(
    evidence: &PostTurnLearningEvidenceV3,
    group_has_accepted_item: &[bool],
    method_dispositions: &mut Vec<bm_core::memory::ProceduralFeedbackMethodDispositionV1>,
    submitted_count: u32,
) -> Result<(u32, u32, u32)> {
    method_dispositions
        .compact_sort_by_key(|item| (item.feedback_group_ordinal, item.method_ordinal));
    let mut accepted_count = u32::try_from(
        evidence
            .runtime_skill_feedback
            .len()
            .saturating_add(evidence.agent_skill_feedback.len())
            .saturating_add(evidence.task_learning_feedback.len())
            .saturating_add(evidence.method_adoptions.len())
            .saturating_add(evidence.method_task_evaluations.len()),
    )
    .map_err(|_| feedback_error(crate::ProceduralLearningErrorKeyV1::EvidenceConflict))?;
    let mut partially_accepted_count = 0_u32;
    let mut rejected_count = 0_u32;
    for (group, accepted) in group_has_accepted_item.iter().enumerate() {
        let rejected = method_dispositions
            .iter()
            .any(|item| item.feedback_group_ordinal == group as u32);
        match (*accepted, rejected) {
            (true, true) => partially_accepted_count += 1,
            (true, false) => accepted_count += 1,
            (false, _) => rejected_count += 1,
        }
    }
    if accepted_count
        .checked_add(partially_accepted_count)
        .and_then(|value| value.checked_add(rejected_count))
        != Some(submitted_count)
    {
        return Err(feedback_error(
            crate::ProceduralLearningErrorKeyV1::EvidenceConflict,
        ));
    }
    Ok((accepted_count, partially_accepted_count, rejected_count))
}
