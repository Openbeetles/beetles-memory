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

use super::procedural::{feedback_error, ProceduralSubmissionContext};
use super::unified_transcript::item_preview_text;
use super::*;

struct LearningAdmissionTarget<'a> {
    platform: &'a StorePlatform,
    memory_space_id: &'a str,
    mounted_subject_id: &'a str,
    channel_id: &'a str,
    chat_id: &'a str,
    conversation_id: &'a str,
    turn_id: &'a str,
    tool_observations: &'a [bm_core::memory::ToolObservationDigest],
    external_content_used: bool,
    reference_timestamp: Option<u64>,
    clock_now: u64,
    verify_receipt_before_producer: bool,
}

enum ResolvedProducer<'a> {
    Borrowed(&'a ProceduralSubmissionContext),
    Owned(Box<ProceduralSubmissionContext>),
}

impl ResolvedProducer<'_> {
    fn as_ref(&self) -> &ProceduralSubmissionContext {
        match self {
            Self::Borrowed(ctx) => ctx,
            Self::Owned(ctx) => ctx,
        }
    }

    fn into_owned(self) -> Option<ProceduralSubmissionContext> {
        match self {
            Self::Borrowed(_) => None,
            Self::Owned(ctx) => Some(*ctx),
        }
    }
}

impl MemoryRuntime {
    fn verify_selection_receipt_identity(
        &self,
        platform: &StorePlatform,
        target: &LearningAdmissionTarget<'_>,
        receipt: &bm_core::memory::MemoryTurnProjectionReceiptV2,
    ) -> Result<()> {
        use crate::ProceduralLearningErrorKeyV1 as Key;
        platform
            .procedural_store()
            .verify_procedural_selection_receipt(receipt)
            .map_err(|_| feedback_error(Key::ReceiptInvalid))?;
        if receipt.identity.memory_space_id != target.memory_space_id
            || receipt.identity.mounted_subject_id != target.mounted_subject_id
            || receipt.identity.channel != target.channel_id
            || receipt.identity.chat_id != target.chat_id
            || receipt.identity.conversation_id != target.conversation_id
            || receipt.identity.turn_id != target.turn_id
            || receipt.applicability
                != self.procedural_applicability_for_conversation(target.conversation_id)?
        {
            return Err(feedback_error(Key::ScopeMismatch));
        }
        Ok(())
    }

    fn verify_selection_receipt_ttl(
        receipt: &bm_core::memory::MemoryTurnProjectionReceiptV2,
        clock_now: u64,
    ) -> Result<()> {
        use crate::ProceduralLearningErrorKeyV1 as Key;
        if receipt.issued_at > clock_now
            || clock_now >= receipt.expires_at
            || receipt.expires_at.saturating_sub(receipt.issued_at) != 86_400
        {
            return Err(feedback_error(Key::ReceiptInvalid));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn admit_post_turn_learning_evidence_core<'p, D, P, R, C, E>(
        &self,
        target: LearningAdmissionTarget<'_>,
        input: &PostTurnLearningInputV3,
        resolve_turn_digest: D,
        resolve_producer: P,
        resolve_inputs: R,
        compute_commitment: C,
        existing_turn_replay: E,
    ) -> Result<(
        PostTurnLearningEvidenceV3,
        Vec<Precondition>,
        Option<ResolvedProducer<'p>>,
    )>
    where
        D: FnOnce() -> Result<String>,
        P: FnOnce() -> Result<Option<ResolvedProducer<'p>>>,
        R: FnOnce() -> Result<(Vec<AdmittedMethodLearningInputV1>, Vec<Precondition>)>,
        C: FnOnce(&str) -> Result<String>,
        E: FnOnce(&PostTurnLearningEvidenceV3) -> Result<bool>,
    {
        use crate::ProceduralLearningErrorKeyV1 as Key;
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
        if target.memory_space_id != self.config.memory_space_id
            || target.mounted_subject_id != self.config.scoped_runtime.mounted_subject_id
            || target.channel_id != self.config.scope.channel
            || target.chat_id != self.config.scope.chat_id
            || self
                .config
                .scope
                .conversation_id
                .as_ref()
                .is_some_and(|pinned| pinned != target.conversation_id)
            || !self.procedural_subject_active()
        {
            return Err(feedback_error(Key::ScopeMismatch));
        }
        let mut resolve_turn_digest = Some(resolve_turn_digest);
        let mut canonical_turn_digest = None;
        let reference_timestamp = if target.verify_receipt_before_producer {
            let ts = target
                .reference_timestamp
                .ok_or_else(|| feedback_error(Key::EvidenceConflict))?;
            canonical_turn_digest = Some(resolve_turn_digest.take().expect("once")()?);
            if let Some(receipt) = &input.selection_receipt {
                self.verify_selection_receipt_identity(target.platform, &target, receipt)?;
                Self::verify_selection_receipt_ttl(receipt, target.clock_now)?;
            }
            ts
        } else {
            target.reference_timestamp.unwrap_or(target.clock_now)
        };
        let producer_scope = ProceduralProducerScopeV1 {
            memory_space_id: self.config.memory_space_id.clone(),
            mounted_subject_id: self.config.scoped_runtime.mounted_subject_id.clone(),
            channel_id: self.config.scope.channel.clone(),
            chat_id: self.config.scope.chat_id.clone(),
        };
        let mut agent_tool_feedback = Vec::new();
        let active_producer = if input.has_authorized_content() {
            Some(
                resolve_producer()?
                    .ok_or_else(|| feedback_error(Key::ProducerAuthorityRequired))?,
            )
        } else {
            None
        };
        let authority = if let Some(producer) =
            active_producer.as_ref().map(ResolvedProducer::as_ref)
        {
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
                target.tool_observations,
                target.external_content_used,
                reference_timestamp,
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

        let (method_learning_inputs, input_source_preconditions) = resolve_inputs()?;
        let canonical_turn_digest = match canonical_turn_digest {
            Some(digest) => digest,
            None => resolve_turn_digest.take().expect("once")()?,
        };
        let submitted_input_commitment = if input.has_authorized_content() {
            Some(compute_commitment(&canonical_turn_digest)?)
        } else {
            None
        };
        let mut evidence = PostTurnLearningEvidenceV3 {
            schema_version: POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
            memory_space_id: target.memory_space_id.to_string(),
            mounted_subject_id: target.mounted_subject_id.to_string(),
            conversation_id: target.conversation_id.to_string(),
            turn_id: target.turn_id.to_string(),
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
        if let Some(producer) = active_producer.as_ref().map(ResolvedProducer::as_ref) {
            producer
                .binding
                .authorize_evidence_with_current(&producer.current, &producer_scope, &evidence)
                .map_err(|_| feedback_error(Key::ProducerAuthorityDenied))?;
        }
        if !target.verify_receipt_before_producer {
            if let Some(receipt) = &evidence.selection_receipt {
                self.verify_selection_receipt_identity(target.platform, &target, receipt)?;
            }
            if existing_turn_replay(&evidence)? {
                return Ok((evidence, input_source_preconditions, active_producer));
            }
            if let Some(receipt) = &evidence.selection_receipt {
                Self::verify_selection_receipt_ttl(receipt, target.clock_now)?;
            }
        }
        self.validate_feedback_sources(&evidence)?;
        let mut observation_ids = BTreeSet::new();
        for feedback in &evidence.agent_tool_feedback {
            for observation in &feedback.execution_facts {
                if !observation_ids.insert(observation.observation_id.clone())
                    || !observation.validates_canonical_call(
                        &feedback.tool_id,
                        target.tool_observations,
                        reference_timestamp,
                    )
                {
                    return Err(feedback_error(Key::EvidenceConflict));
                }
            }
        }
        if input.tool_call_count as usize != target.tool_observations.len()
            || observation_ids.len() > input.tool_call_count as usize
        {
            return Err(feedback_error(Key::EvidenceConflict));
        }
        Ok((evidence, input_source_preconditions, active_producer))
    }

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
        let tool_observations = header
            .settled_summary
            .as_ref()
            .map(|summary| summary.tool_observations.as_slice())
            .unwrap_or(&[]);
        let target = LearningAdmissionTarget {
            platform,
            memory_space_id: &header.key.memory_space_id,
            mounted_subject_id: &header.mounted_subject_id,
            channel_id: &header.key.channel_id,
            chat_id: header.session_chat_id(),
            conversation_id: &header.key.conversation_id,
            turn_id: &header.turn_id,
            tool_observations,
            external_content_used: header.external_content_used,
            reference_timestamp: header.settled_at,
            clock_now: self.config.clock.now_secs(),
            verify_receipt_before_producer: true,
        };
        let (evidence, input_source_preconditions, resolved_producer) = self
            .admit_post_turn_learning_evidence_core(
                target,
                input,
                || {
                    header
                        .canonical_turn_digest
                        .clone()
                        .ok_or_else(|| feedback_error(Key::EvidenceConflict))
                },
                || {
                    let cap = procedural_submission
                        .ok_or_else(|| feedback_error(Key::ProducerAuthorityRequired))?;
                    let verified = self.verified_procedural_submission_capability(cap)?;
                    Ok(Some(ResolvedProducer::Owned(Box::new(
                        self.procedural_submission_context_from_verified(&verified)?,
                    ))))
                },
                || {
                    self.resolve_v32_production_learning_inputs(
                        header,
                        all_items,
                        tool_observations,
                        input,
                    )
                },
                |turn_digest| {
                    platform
                        .procedural_store()
                        .post_turn_learning_input_commitment_v32(
                            &self.config.memory_space_id,
                            turn_digest,
                            input,
                        )
                },
                |_| Ok(false),
            )?;
        let intake_authority =
            if let Some(producer) = resolved_producer.and_then(ResolvedProducer::into_owned) {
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

    pub(super) fn build_post_turn_learning_evidence_with_sources(
        &self,
        request: &MemoryTurnFinalizeRequest,
        producer: Option<&ProceduralSubmissionContext>,
    ) -> Result<(PostTurnLearningEvidenceV3, Vec<Precondition>)> {
        use crate::ProceduralLearningErrorKeyV1 as Key;
        let now = self.config.clock.now_secs();
        let conversation_id = request
            .turn
            .conversation
            .conversation_id
            .as_deref()
            .unwrap_or(request.turn.conversation.chat_id.as_str())
            .to_string();
        let target = LearningAdmissionTarget {
            platform: &self.config.store_platform,
            memory_space_id: &self.config.memory_space_id,
            mounted_subject_id: &request.turn.subject,
            channel_id: &request.turn.conversation.channel,
            chat_id: &request.turn.conversation.chat_id,
            conversation_id: &conversation_id,
            turn_id: &request.turn.turn_id,
            tool_observations: &request.turn.tool_observations,
            external_content_used: request.turn.external_content_used,
            reference_timestamp: Some(now),
            clock_now: now,
            verify_receipt_before_producer: false,
        };
        let (evidence, preconditions, _) = self.admit_post_turn_learning_evidence_core(
            target,
            &request.learning,
            || canonical_turn_learning_digest(&request.turn),
            || Ok(producer.map(ResolvedProducer::Borrowed)),
            || self.resolve_production_learning_inputs(request),
            |_| {
                self.config
                    .store_platform
                    .procedural_store()
                    .post_turn_learning_input_commitment(
                        &self.config.memory_space_id,
                        &request.turn,
                        &request.learning,
                    )
            },
            |evidence| {
                let key = ConversationKey::from_delta(&evidence.memory_space_id, &request.turn)?;
                if let Some(existing) = self
                    .config
                    .platform
                    .conversation_transcript_store()
                    .get_turn(&key, &evidence.mounted_subject_id, &evidence.turn_id)?
                {
                    if existing.learning_evidence.as_ref() != Some(evidence) {
                        return Err(feedback_error(Key::EvidenceConflict));
                    }
                    if !existing.permits_post_turn_learning()
                        && evidence.selection_receipt.is_some()
                    {
                        return Err(feedback_error(Key::EvidenceConflict));
                    }
                    return Ok(true);
                }
                Ok(false)
            },
        )?;
        Ok((evidence, preconditions))
    }

    pub(super) fn resolve_method_learning_inputs_core<F>(
        &self,
        conversation_id: &str,
        tool_observations: &[bm_core::memory::ToolObservationDigest],
        external_content_used: bool,
        input: &PostTurnLearningInputV3,
        mut resolve_turn_material: F,
    ) -> Result<(Vec<AdmittedMethodLearningInputV1>, Vec<Precondition>)>
    where
        F: FnMut(&mut bm_core::memory::MethodLearningMaterialV1) -> Result<()>,
    {
        use crate::ProceduralLearningErrorKeyV1 as Key;
        use MethodLearningMaterialSourceV1 as Source;

        if !input.validate_production_contract() {
            return Err(feedback_error(Key::EvidenceConflict));
        }
        let mut admitted = Vec::new();
        let mut conditions = Vec::new();
        for group in &input.method_learning_inputs {
            self.validate_production_tool_for_conversation(
                conversation_id,
                &group.registry_ref,
                &group.tool_id,
                &group.schema_fingerprint,
            )?;
            let mut resolved = group.clone();
            for material in &mut resolved.materials {
                material.external_content |= external_content_used;
                if material.sensitivity != ProceduralSourceSensitivity::NonPrivate
                    || material.external_content
                {
                    continue;
                }
                match &material.source {
                    Source::CanonicalInputMessage { .. }
                    | Source::CanonicalAssistantMessage { .. }
                    | Source::TranscriptItem { .. } => resolve_turn_material(material)?,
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

    fn resolve_v32_production_learning_inputs(
        &self,
        header: &TranscriptTurnHeader,
        all_items: &[TranscriptItemRecord],
        tool_observations: &[bm_core::memory::ToolObservationDigest],
        input: &PostTurnLearningInputV3,
    ) -> Result<(Vec<AdmittedMethodLearningInputV1>, Vec<Precondition>)> {
        use crate::ProceduralLearningErrorKeyV1 as Key;
        use MethodLearningMaterialSourceV1 as Source;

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

        self.resolve_method_learning_inputs_core(
            header.key.conversation_id.as_str(),
            tool_observations,
            header.external_content_used,
            input,
            |material| match &material.source {
                Source::CanonicalInputMessage { input_index } => {
                    let item = user_items
                        .get(*input_index as usize)
                        .copied()
                        .ok_or_else(|| feedback_error(Key::EvidenceConflict))?;
                    if item.redaction_state != TranscriptRedactionState::RawAvailable
                        || !matches!(
                            item.lifecycle_state,
                            TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
                        )
                        || !item_preview_text(item).contains(&material.text)
                    {
                        return Err(feedback_error(Key::EvidenceConflict));
                    }
                    material.external_content |= item.external_content;
                    Self::tighten_method_material_authority(material, item.authority);
                    Ok(())
                }
                Source::CanonicalAssistantMessage { assistant_index } => {
                    if header.settled_summary.as_ref().is_none_or(|s| {
                        s.delivery_status != bm_core::memory::MemoryTurnDeliveryStatus::Delivered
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
                            TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
                        )
                        || !item_preview_text(item).contains(&material.text)
                    {
                        return Err(feedback_error(Key::EvidenceConflict));
                    }
                    material.external_content |= item.external_content;
                    Self::tighten_method_material_authority(material, item.authority);
                    Ok(())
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
                            body.settlement == bm_core::memory::AssistantMessageSettlement::Complete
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
                            TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
                        )
                        || material.text.trim().is_empty()
                        || !item_preview_text(item).contains(&material.text)
                    {
                        return Err(feedback_error(Key::EvidenceConflict));
                    }
                    material.external_content |= item_external;
                    Self::tighten_method_material_authority(material, item.authority);
                    Ok(())
                }
                Source::ToolObservation { .. } | Source::GovernedRevision { .. } => Ok(()),
            },
        )
    }
}
