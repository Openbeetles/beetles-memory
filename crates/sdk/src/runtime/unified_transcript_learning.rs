//! In-transaction procedural learning input admission for v32+ unified turns.
//!
//! Invoked strictly inside `StorePlatform`'s transaction lock *after*
//! `settle_turn_header` computes the immutable `settled_at`,
//! `canonical_turn_digest`, and `settled_summary.tool_observations`, so callers
//! only submit untrusted `PostTurnLearningInputV3` plus an optional in-process
//! `MemoryProceduralSubmissionCapability` and never hand-craft
//! `PostTurnLearningEvidenceV3`.

use std::collections::BTreeSet;

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    admit_agent_tool_feedback_for_turn, AdmittedMethodLearningInputV1,
    MethodLearningMaterialSourceV1, PostTurnLearningEvidenceV3, PostTurnLearningInputV3,
    ProceduralFeedbackAuthorityV2, ProceduralHumanConfirmationV1, ProceduralProducerScopeV1,
    ProceduralProducerSourceAuthorityV1, ProceduralProducerStateV1, ProceduralSourceSensitivity,
    TranscriptItemPayload, TranscriptItemRecord, TranscriptLifecycleState,
    TranscriptRedactionState, TranscriptTurnHeader, TurnTerminalStatus,
    POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
};

use super::procedural::feedback_error;
use super::unified_transcript::item_preview_text;
use super::*;

impl MemoryRuntime {
    /// Admits a unified turn's `PostTurnLearningInputV3` against the already
    /// settled `(header, all_items)` under `StorePlatform`'s transaction lock.
    ///
    /// Every Store access performed here is strictly read-only on `platform`
    /// and never acquires `lock_transaction`.
    pub(super) fn admit_v32_turn_learning_input(
        &self,
        platform: &StorePlatform,
        header: &TranscriptTurnHeader,
        all_items: &[TranscriptItemRecord],
        terminal_status: TurnTerminalStatus,
        input: &PostTurnLearningInputV3,
        procedural_submission: Option<&crate::MemoryProceduralSubmissionCapability>,
    ) -> Result<(
        PostTurnLearningEvidenceV3,
        Option<crate::runtime::procedural_store::selection::ProceduralIntakeProof>,
    )> {
        use crate::ProceduralLearningErrorKeyV1 as Key;

        if terminal_status != TurnTerminalStatus::Completed {
            return Err(Error::config_code(
                "write.turn.finish",
                "learning_input_requires_completed_turn",
            ));
        }
        if (input.has_signed_turn_context()
            && !self
                .capabilities
                .procedural_learning
                .selection_receipt
                .visible)
            || (input.has_authorized_content()
                && !self
                    .capabilities
                    .procedural_learning
                    .finalize_feedback
                    .visible)
            || (!input.agent_tool_feedback.is_empty()
                && !self
                    .capabilities
                    .procedural_learning
                    .agent_tool_learning
                    .visible)
        {
            return Err(feedback_error(Key::CapabilityUnavailable));
        }
        if !input.validate_production_contract() {
            return Err(feedback_error(Key::EvidenceConflict));
        }
        if header.key.memory_space_id != self.config.memory_space_id
            || header.mounted_subject_id != self.config.scoped_runtime.mounted_subject_id
            || header.key.channel_id != self.config.scope.channel
            || header.session_chat_id() != self.config.scope.chat_id
            || self
                .config
                .scope
                .conversation_id
                .as_ref()
                .is_some_and(|pinned| pinned != &header.key.conversation_id)
            || !self.procedural_subject_active()
        {
            return Err(feedback_error(Key::ScopeMismatch));
        }

        let settled_at = header
            .settled_at
            .ok_or_else(|| feedback_error(Key::EvidenceConflict))?;
        let canonical_turn_digest = header
            .canonical_turn_digest
            .clone()
            .ok_or_else(|| feedback_error(Key::EvidenceConflict))?;
        let tool_observations = header
            .settled_summary
            .as_ref()
            .map(|summary| summary.tool_observations.as_slice())
            .unwrap_or(&[]);

        if let Some(receipt) = &input.selection_receipt {
            platform
                .procedural_store()
                .verify_procedural_selection_receipt(receipt)
                .map_err(|_| feedback_error(Key::ReceiptInvalid))?;
            if receipt.identity.memory_space_id != header.key.memory_space_id
                || receipt.identity.mounted_subject_id != header.mounted_subject_id
                || receipt.identity.channel != header.key.channel_id
                || receipt.identity.chat_id != header.session_chat_id()
                || receipt.identity.conversation_id != header.key.conversation_id
                || receipt.identity.turn_id != header.turn_id
                || receipt.applicability
                    != self
                        .procedural_applicability_for_conversation(&header.key.conversation_id)?
            {
                return Err(feedback_error(Key::ScopeMismatch));
            }
            let clock_now = self.config.clock.now_secs();
            if receipt.issued_at > clock_now
                || clock_now >= receipt.expires_at
                || receipt.expires_at.saturating_sub(receipt.issued_at) != 86_400
            {
                return Err(feedback_error(Key::ReceiptInvalid));
            }
        }

        let mut agent_tool_feedback = Vec::new();
        let producer_context = if input.has_authorized_content() {
            let cap = procedural_submission
                .ok_or_else(|| feedback_error(Key::ProducerAuthorityRequired))?;
            let verified = self.verified_procedural_submission_capability(cap)?;
            Some(self.procedural_submission_context_from_verified(&verified)?)
        } else {
            None
        };

        let producer_scope = ProceduralProducerScopeV1 {
            memory_space_id: self.config.memory_space_id.clone(),
            mounted_subject_id: self.config.scoped_runtime.mounted_subject_id.clone(),
            channel_id: self.config.scope.channel.clone(),
            chat_id: self.config.scope.chat_id.clone(),
        };

        let authority = if let Some(producer) = producer_context.as_ref() {
            let binding = &producer.binding;
            if !binding.validate_contract()
                || binding.state != ProceduralProducerStateV1::Active
                || binding.spec.scope != producer_scope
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
                    .authorize_tool_feedback(&producer.principal, &producer_scope, feedback)
                    .map_err(|_| feedback_error(Key::ProducerAuthorityDenied))?;
                producer
                    .current
                    .authorize_tool_feedback(&producer.principal, &producer_scope, feedback)
                    .map_err(|_| feedback_error(Key::ProducerAuthorityDenied))?;
            }
            agent_tool_feedback = admit_agent_tool_feedback_for_turn(
                &input.agent_tool_feedback,
                tool_observations,
                header.external_content_used,
                settled_at,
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
                    || actor.lifecycle_state != SubjectLifecycleState::Active
                    || operation_id.is_empty()
                    || operation_id.trim() != operation_id
                    || binding.spec.source_authority
                        != (ProceduralProducerSourceAuthorityV1::HumanUser {
                            subject_id: actor_id.clone(),
                        })
                {
                    return Err(feedback_error(Key::ConfirmationAuthorityInvalid));
                }
                Some(ProceduralHumanConfirmationV1 {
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

        let (method_learning_inputs, input_source_preconditions) = self
            .resolve_v32_production_learning_inputs(header, all_items, tool_observations, input)?;

        let submitted_input_commitment = if input.has_authorized_content() {
            Some(
                platform
                    .procedural_store()
                    .post_turn_learning_input_commitment_v32(
                        &self.config.memory_space_id,
                        &canonical_turn_digest,
                        input,
                    )?,
            )
        } else {
            None
        };

        let mut evidence = PostTurnLearningEvidenceV3 {
            schema_version: POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
            memory_space_id: header.key.memory_space_id.clone(),
            mounted_subject_id: header.mounted_subject_id.clone(),
            conversation_id: header.key.conversation_id.clone(),
            turn_id: header.turn_id.clone(),
            canonical_turn_digest,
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
        if let Some(producer) = producer_context.as_ref() {
            producer
                .binding
                .authorize_evidence_with_current(&producer.current, &producer_scope, &evidence)
                .map_err(|_| feedback_error(Key::ProducerAuthorityDenied))?;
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
                        tool_observations,
                        settled_at,
                    )
                {
                    return Err(feedback_error(Key::EvidenceConflict));
                }
            }
        }
        if input.tool_call_count as usize != tool_observations.len()
            || observation_ids.len() > input.tool_call_count as usize
        {
            return Err(feedback_error(Key::EvidenceConflict));
        }

        let intake_authority = if let Some(producer) = producer_context {
            let mut source_preconditions = producer.source_preconditions;
            merge_all_preconditions(&mut source_preconditions, input_source_preconditions)?;
            Some(
                crate::runtime::procedural_store::selection::ProceduralIntakeProof {
                    store_authority_digest: platform.learning_store_authority_digest(),
                    store_incarnation: platform
                        .procedural_store()
                        .procedural_store_incarnation(&self.config.memory_space_id)?,
                    current_head: producer.head,
                    evidence: evidence.clone(),
                    source_preconditions,
                },
            )
        } else {
            None
        };

        Ok((evidence, intake_authority))
    }

    fn resolve_v32_production_learning_inputs(
        &self,
        header: &TranscriptTurnHeader,
        all_items: &[TranscriptItemRecord],
        tool_observations: &[bm_core::memory::ToolObservationDigest],
        input: &PostTurnLearningInputV3,
    ) -> Result<(Vec<AdmittedMethodLearningInputV1>, Vec<Precondition>)> {
        use crate::ProceduralLearningErrorKeyV1 as Key;
        use MethodLearningMaterialSourceV1 as Source;

        let conversation_id = header.key.conversation_id.as_str();
        let mut admitted = Vec::new();
        let mut conditions = Vec::new();

        let user_items: Vec<&TranscriptItemRecord> = all_items
            .iter()
            .filter(|item| {
                !item.synthetic && matches!(item.payload, TranscriptItemPayload::UserMessage(_))
            })
            .collect();
        let assistant_items: Vec<&TranscriptItemRecord> = all_items
            .iter()
            .filter(|item| {
                !item.synthetic
                    && matches!(item.payload, TranscriptItemPayload::AssistantMessage(_))
            })
            .collect();

        for group in &input.method_learning_inputs {
            self.validate_production_tool_for_conversation(
                conversation_id,
                &group.registry_ref,
                &group.tool_id,
                &group.schema_fingerprint,
            )?;
            let mut resolved = group.clone();
            for material in &mut resolved.materials {
                material.external_content |= header.external_content_used;
                if material.sensitivity != ProceduralSourceSensitivity::NonPrivate
                    || material.external_content
                {
                    continue;
                }
                match &material.source {
                    Source::CanonicalInputMessage { input_index } => {
                        let item = user_items
                            .get(*input_index as usize)
                            .copied()
                            .ok_or_else(|| feedback_error(Key::EvidenceConflict))?;
                        if item.redaction_state != TranscriptRedactionState::RawAvailable
                            || !matches!(
                                item.lifecycle_state,
                                TranscriptLifecycleState::Active
                                    | TranscriptLifecycleState::Archived
                            )
                            || !item_preview_text(item).contains(&material.text)
                        {
                            return Err(feedback_error(Key::EvidenceConflict));
                        }
                        material.external_content |= item.external_content;
                        Self::tighten_method_material_authority(material, item.authority);
                    }
                    Source::CanonicalAssistantMessage { assistant_index } => {
                        if header.settled_summary.as_ref().is_none_or(|s| {
                            s.delivery_status
                                != bm_core::memory::MemoryTurnDeliveryStatus::Delivered
                        }) {
                            return Err(feedback_error(Key::EvidenceConflict));
                        }
                        let item = assistant_items
                            .get(*assistant_index as usize)
                            .copied()
                            .ok_or_else(|| feedback_error(Key::EvidenceConflict))?;
                        let is_complete = matches!(
                            &item.payload,
                            TranscriptItemPayload::AssistantMessage(body)
                                if body.settlement
                                    == bm_core::memory::AssistantMessageSettlement::Complete
                        );
                        if !is_complete
                            || item.redaction_state != TranscriptRedactionState::RawAvailable
                            || !matches!(
                                item.lifecycle_state,
                                TranscriptLifecycleState::Active
                                    | TranscriptLifecycleState::Archived
                            )
                            || !item_preview_text(item).contains(&material.text)
                        {
                            return Err(feedback_error(Key::EvidenceConflict));
                        }
                        material.external_content |= item.external_content;
                        Self::tighten_method_material_authority(material, item.authority);
                    }
                    Source::TranscriptItem { item_seq, item_id } => {
                        let item = all_items
                            .iter()
                            .find(|candidate| {
                                candidate.item_seq == *item_seq && candidate.item_id == *item_id
                            })
                            .ok_or_else(|| feedback_error(Key::EvidenceConflict))?;
                        let item_external = item.external_content
                            || matches!(
                                &item.payload,
                                TranscriptItemPayload::ToolResult(body) if body.external_content
                            );
                        let payload_permitted = match &item.payload {
                            TranscriptItemPayload::UserMessage(_)
                            | TranscriptItemPayload::ToolCall(_)
                            | TranscriptItemPayload::WorkMilestone(_) => true,
                            TranscriptItemPayload::AssistantMessage(body) => {
                                body.settlement
                                    == bm_core::memory::AssistantMessageSettlement::Complete
                            }
                            TranscriptItemPayload::ToolResult(body) => {
                                body.outcome
                                    != bm_core::memory::ToolResultOutcome::InterruptedOrOrphaned
                            }
                            TranscriptItemPayload::SystemEvent(_) => false,
                        };
                        if item.synthetic
                            || !payload_permitted
                            || item.redaction_state != TranscriptRedactionState::RawAvailable
                            || !matches!(
                                item.lifecycle_state,
                                TranscriptLifecycleState::Active
                                    | TranscriptLifecycleState::Archived
                            )
                            || material.text.trim().is_empty()
                            || !item_preview_text(item).contains(&material.text)
                        {
                            return Err(feedback_error(Key::EvidenceConflict));
                        }
                        material.external_content |= item_external;
                        Self::tighten_method_material_authority(material, item.authority);
                    }
                    Source::ToolObservation { observation_id } => {
                        let observation = tool_observations
                            .iter()
                            .find(|observation| &observation.observation_id == observation_id)
                            .ok_or_else(|| feedback_error(Key::EvidenceConflict))?;
                        if observation.tool_name != group.tool_id
                            || !observation.summary.contains(&material.text)
                        {
                            return Err(feedback_error(Key::EvidenceConflict));
                        }
                        material.external_content |= observation.external_content;
                    }
                    Source::GovernedRevision {
                        revision,
                        content_digest,
                    } => {
                        let source_conditions = self.resolve_procedural_source_authority(
                            &ProceduralProducerSourceAuthorityV1::GovernedSource {
                                source_revision: revision.clone(),
                            },
                            crate::ProceduralLearningSdkOperation::FinalizeTurn,
                        )?;
                        let mut exact_fragment = false;
                        for condition in &source_conditions {
                            let Precondition::JsonExact {
                                namespace,
                                expected: value,
                                ..
                            } = condition
                            else {
                                continue;
                            };
                            if namespace
                                == crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE
                            {
                                let source: bm_core::memory::LongTermMemoryVersionMaterial =
                                    bm_core::compact_runtime::json::from_value(value.clone())
                                        .map_err(|_| feedback_error(Key::RepairRequired))?;
                                if source.owner_revision_ref() == *revision {
                                    exact_fragment = source.content_digest == *content_digest
                                        && source.governed_content.content.contains(&material.text);
                                }
                            } else if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE {
                                let source: GovernedEvidenceDocument =
                                    bm_core::compact_runtime::json::from_value(value.clone())
                                        .map_err(|_| feedback_error(Key::RepairRequired))?;
                                if source.owner_revision == revision.owner_revision {
                                    exact_fragment = source.content_digest == *content_digest
                                        && source.body.contains(&material.text);
                                }
                            }
                        }
                        if !exact_fragment {
                            return Err(feedback_error(Key::EvidenceConflict));
                        }
                        merge_all_preconditions(&mut conditions, source_conditions)?;
                    }
                }
            }
            let mut result = AdmittedMethodLearningInputV1::admit(&resolved)?;
            result.submitted_classifications = group
                .materials
                .iter()
                .map(|item| item.sensitivity)
                .collect();
            result.submitted_classifications.compact_sort();
            result.submitted_classifications.dedup();
            admitted.push(result);
        }

        for adoption in &input.method_adoptions {
            self.resolve_production_method_reference_for_conversation(
                conversation_id,
                &adoption.method,
                &mut conditions,
            )?;
            for reference in &adoption.observation_refs {
                if !tool_observations.iter().any(|observation| {
                    &observation.observation_id == reference
                        && observation.tool_name == adoption.method.tool_id
                        && !observation.external_content
                }) {
                    return Err(feedback_error(Key::EvidenceConflict));
                }
            }
        }
        for evaluation in &input.method_task_evaluations {
            self.resolve_production_method_reference_for_conversation(
                conversation_id,
                &evaluation.method,
                &mut conditions,
            )?;
            if evaluation.observation_refs.iter().any(|reference| {
                !tool_observations.iter().any(|observation| {
                    &observation.observation_id == reference && !observation.external_content
                })
            }) {
                return Err(feedback_error(Key::EvidenceConflict));
            }
        }
        Ok((admitted, conditions))
    }
}
