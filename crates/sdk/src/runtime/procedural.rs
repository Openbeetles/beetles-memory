#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;

#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;

use super::*;

use crate::store_internal::procedural_feedback::{
    claim_procedural_feedback_job, complete_procedural_feedback_job,
    discover_procedural_feedback_jobs, retry_procedural_feedback_job,
    terminate_procedural_feedback_job, ProceduralFeedbackCompletionInput,
    ProceduralFeedbackCompletionOutcome,
};

mod extraction;

mod reconciliation;

/// Constructed only after validating a sealed caller capability against the
/// current Store-owned producer head. Never deserialized from a request body.
pub(super) struct ProceduralSubmissionContext {
    pub(super) binding: bm_core::memory::ProceduralProducerBindingV1,
    pub(super) current: bm_core::memory::ProceduralProducerBindingV1,
    pub(super) head: bm_core::memory::ProceduralProducerHeadV1,
    pub(super) principal: bm_core::memory::ProceduralProducerPrincipalV1,
    pub(super) source_preconditions: Vec<StoreJsonPrecondition>,
}

/// One staged revision per experience owner, even when several input groups
/// contribute to it. This is an in-transaction plan, never another state store.
struct ProceduralExperienceUpdate {
    tool: bm_core::memory::ProceduralProducerToolV1,
    body: bm_core::skills::AgentToolExperienceBodyV1,
    method_inputs: Vec<(u32, u32)>,
}

pub(super) fn feedback_error(key: crate::ProceduralLearningErrorKeyV1) -> Error {
    procedural_error(crate::ProceduralLearningSdkOperation::FinalizeTurn, key)
}

pub(super) fn read_experience_error(key: crate::ProceduralLearningErrorKeyV1) -> Error {
    procedural_error(crate::ProceduralLearningSdkOperation::ReadExperience, key)
}

fn procedural_error(
    operation: crate::ProceduralLearningSdkOperation,
    key: crate::ProceduralLearningErrorKeyV1,
) -> Error {
    use crate::ProceduralLearningErrorKeyV1 as Key;
    use crate::ProceduralLearningSdkErrorDisposition as Disposition;
    let disposition = match key {
        Key::RepairRequired => Disposition::RepairRequired,
        Key::ProducerAuthorityDenied
        | Key::ProducerAuthorityRequired
        | Key::ConfirmationAuthorityInvalid => Disposition::AuthorityRejected,
        Key::EvidenceConflict => Disposition::ExpectedStateConflict,
        Key::BudgetExceeded => Disposition::CapacityRejected,
        Key::StoreUnavailable => Disposition::StoreCommitRejected,
        _ => Disposition::ContractRejected,
    };
    Error::Other {
        stage: "post_turn_learning_evidence",
        source: Box::new(crate::ProceduralLearningSdkError {
            operation,
            key,
            disposition,
        }),
    }
}

impl MemoryRuntime {
    /// Reused by the sealed intake proof: all mutable roots checked while
    /// resolving a bounded source remain exact transaction preconditions.
    pub(super) fn resolve_production_learning_input_sources(
        &self,
        request: &MemoryTurnFinalizeRequest,
    ) -> Result<Vec<StoreJsonPrecondition>> {
        self.resolve_production_learning_inputs(request)
            .map(|(_, conditions)| conditions)
    }

    fn resolve_production_learning_inputs(
        &self,
        request: &MemoryTurnFinalizeRequest,
    ) -> Result<(
        Vec<bm_core::memory::AdmittedMethodLearningInputV1>,
        Vec<StoreJsonPrecondition>,
    )> {
        use crate::ProceduralLearningErrorKeyV1 as Key;
        use bm_core::memory::{
            MethodLearningMaterialSourceV1 as Source,
            ProceduralProducerSourceAuthorityV1 as Authority, ProceduralSourceSensitivity,
        };
        if !request.learning.validate_production_contract() {
            return Err(feedback_error(Key::EvidenceConflict));
        }
        let mut admitted = Vec::new();
        let mut conditions = Vec::new();
        for group in &request.learning.method_learning_inputs {
            self.validate_production_tool(
                &group.registry_ref,
                &group.tool_id,
                &group.schema_fingerprint,
            )?;
            let mut resolved = group.clone();
            for material in &mut resolved.materials {
                material.external_content |= request.turn.external_content_used;
                // Rejected content never causes a private/raw source fetch.
                if material.sensitivity != ProceduralSourceSensitivity::NonPrivate
                    || material.external_content
                {
                    continue;
                }
                match &material.source {
                    Source::CanonicalInputMessage { input_index } => {
                        let source = request
                            .turn
                            .input_messages
                            .get(*input_index as usize)
                            .ok_or_else(|| feedback_error(Key::EvidenceConflict))?;
                        if !source.content.contains(&material.text) {
                            return Err(feedback_error(Key::EvidenceConflict));
                        }
                        Self::tighten_method_material_authority(material, source.authority);
                    }
                    Source::CanonicalAssistantMessage { assistant_index } => {
                        if request.turn.delivery_status
                            != bm_core::memory::MemoryTurnDeliveryStatus::Delivered
                        {
                            return Err(feedback_error(Key::EvidenceConflict));
                        }
                        let source = request
                            .turn
                            .assistant_messages
                            .get(*assistant_index as usize)
                            .ok_or_else(|| feedback_error(Key::EvidenceConflict))?;
                        if source.settlement
                            != bm_core::memory::AssistantMessageSettlement::Complete
                            || !source.message.content.contains(&material.text)
                        {
                            return Err(feedback_error(Key::EvidenceConflict));
                        }
                        Self::tighten_method_material_authority(material, source.message.authority);
                    }
                    Source::TranscriptItem { item_seq, item_id } => {
                        let conversation_id = request
                            .turn
                            .conversation
                            .conversation_id
                            .as_deref()
                            .unwrap_or(&request.turn.conversation.chat_id);
                        let key = ConversationKey::new(
                            &self.config.memory_space_id,
                            &request.turn.conversation.channel,
                            conversation_id,
                        )
                        .map_err(|_| feedback_error(Key::EvidenceConflict))?;
                        let platform = self
                            .config
                            .store_platform
                            .as_ref()
                            .ok_or_else(|| feedback_error(Key::EvidenceConflict))?;
                        let turn_view = platform
                            .v32_read_turn_items_page(
                                &self.config.subject_id,
                                &key,
                                &request.turn.turn_id,
                                None,
                                usize::MAX,
                            )
                            .map_err(|_| feedback_error(Key::EvidenceConflict))?;
                        let item = turn_view
                            .items_page
                            .items
                            .iter()
                            .find(|candidate| {
                                candidate.item_seq == *item_seq && candidate.item_id == *item_id
                            })
                            .ok_or_else(|| feedback_error(Key::EvidenceConflict))?;
                        if item.synthetic
                            || item.redaction_state
                                != bm_core::memory::TranscriptRedactionState::RawAvailable
                            || !super::unified_transcript::item_preview_text(item)
                                .contains(&material.text)
                        {
                            return Err(feedback_error(Key::EvidenceConflict));
                        }
                        material.external_content |= item.external_content;
                        Self::tighten_method_material_authority(material, item.authority);
                    }
                    Source::ToolObservation { observation_id } => {
                        let observation = request
                            .turn
                            .tool_observations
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
                            &Authority::GovernedSource {
                                source_revision: revision.clone(),
                            },
                            crate::ProceduralLearningSdkOperation::FinalizeTurn,
                        )?;
                        let mut exact_fragment = false;
                        for condition in &source_conditions {
                            let StoreJsonPrecondition::Exact {
                                namespace, value, ..
                            } = condition
                            else {
                                continue;
                            };
                            if namespace
                                == crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE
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
                        merge_json_preconditions(&mut conditions, source_conditions)?;
                    }
                }
            }
            let mut result = bm_core::memory::AdmittedMethodLearningInputV1::admit(&resolved)?;
            result.submitted_classifications = group
                .materials
                .iter()
                .map(|item| item.sensitivity)
                .collect();
            result.submitted_classifications.compact_sort();
            result.submitted_classifications.dedup();
            admitted.push(result);
        }
        for adoption in &request.learning.method_adoptions {
            self.resolve_production_method_reference(&adoption.method, &mut conditions)?;
            for reference in &adoption.observation_refs {
                if !request.turn.tool_observations.iter().any(|observation| {
                    &observation.observation_id == reference
                        && observation.tool_name == adoption.method.tool_id
                        && !observation.external_content
                }) {
                    return Err(feedback_error(Key::EvidenceConflict));
                }
            }
        }
        for evaluation in &request.learning.method_task_evaluations {
            self.resolve_production_method_reference(&evaluation.method, &mut conditions)?;
            if evaluation.observation_refs.iter().any(|reference| {
                !request.turn.tool_observations.iter().any(|observation| {
                    &observation.observation_id == reference && !observation.external_content
                })
            }) {
                return Err(feedback_error(Key::EvidenceConflict));
            }
        }
        Ok((admitted, conditions))
    }

    pub(super) fn tighten_method_material_authority(
        material: &mut bm_core::memory::MethodLearningMaterialV1,
        authority: bm_core::memory::MemoryEvidenceAuthority,
    ) {
        use bm_core::memory::{
            MemoryEvidenceAuthority as Authority, ProceduralSourceSensitivity as Sensitivity,
        };
        match authority {
            Authority::PrivateGardenInternal => material.sensitivity = Sensitivity::Private,
            Authority::ExternalContent => material.external_content = true,
            Authority::SubjectProjection
            | Authority::SoulGovernance
            | Authority::OperatorDiagnostic
            | Authority::LegacyTranscript
            | Authority::AssistantSelfClaim => {
                material.sensitivity = material.sensitivity.ceiling(Sensitivity::Unknown)
            }
            _ => {}
        }
    }

    fn validate_production_tool(
        &self,
        registry: &bm_core::skills::AgentToolRegistryRef,
        tool_id: &str,
        schema: &str,
    ) -> Result<()> {
        self.validate_production_tool_for_conversation(
            self.config.scope.conversation_id_or_chat_id(),
            registry,
            tool_id,
            schema,
        )
    }

    pub(super) fn validate_production_tool_for_conversation(
        &self,
        conversation_id: &str,
        registry: &bm_core::skills::AgentToolRegistryRef,
        tool_id: &str,
        schema: &str,
    ) -> Result<()> {
        self.validate_production_tool_for_operation(
            crate::ProceduralLearningSdkOperation::FinalizeTurn,
            conversation_id,
            registry,
            tool_id,
            schema,
        )
    }

    pub(super) fn validate_production_tool_for_operation(
        &self,
        operation: crate::ProceduralLearningSdkOperation,
        conversation_id: &str,
        registry: &bm_core::skills::AgentToolRegistryRef,
        tool_id: &str,
        schema: &str,
    ) -> Result<()> {
        if !self
            .procedural_applicability_for_conversation(conversation_id)?
            .permits_registry_scope(&registry.scope)
            || !self.agent_tool_registries().iter().any(|candidate| {
                candidate.registry_ref() == *registry
                    && candidate.tools.iter().any(|tool| {
                        !tool.disabled
                            && tool.tool_id == tool_id
                            && tool.schema_fingerprint == schema
                    })
            })
        {
            return Err(procedural_error(
                operation,
                crate::ProceduralLearningErrorKeyV1::EvidenceConflict,
            ));
        }
        Ok(())
    }

    fn resolve_production_method_reference(
        &self,
        reference: &bm_core::memory::MethodContentRefV1,
        conditions: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<()> {
        self.resolve_production_method_reference_for_conversation(
            self.config.scope.conversation_id_or_chat_id(),
            reference,
            conditions,
        )
    }

    pub(super) fn resolve_production_method_reference_for_conversation(
        &self,
        conversation_id: &str,
        reference: &bm_core::memory::MethodContentRefV1,
        conditions: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<()> {
        use crate::ProceduralLearningErrorKeyV1 as Key;
        if !reference.validate_contract()
            || reference.memory_space_id != self.config.memory_space_id
            || reference.mounted_subject_id != self.config.scoped_runtime.mounted_subject_id
        {
            return Err(feedback_error(Key::ScopeMismatch));
        }
        self.validate_production_tool_for_conversation(
            conversation_id,
            &reference.registry_ref,
            &reference.tool_id,
            &reference.schema_fingerprint,
        )?;
        let store = self
            .config
            .store_platform
            .as_ref()
            .ok_or_else(|| feedback_error(Key::RepairRequired))?;
        let scope = AgentToolExperienceOwningScopeV1::Subject {
            mounted_subject_id: reference.mounted_subject_id.clone(),
        };
        let key = agent_tool_experience_head_key(
            &reference.memory_space_id,
            &scope,
            &reference.owner_revision.owner_ref,
        )?;
        let head_doc = store
            .read_json_docs_by_keys(
                AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
                std::slice::from_ref(&key),
            )?
            .pop()
            .ok_or_else(|| feedback_error(Key::EvidenceConflict))?;
        let head: AgentToolExperienceOwnerHeadV3 =
            bm_core::compact_runtime::json::from_value(head_doc.value.clone())
                .map_err(|_| feedback_error(Key::RepairRequired))?;
        if !head.validate_contract().accepted
            || head.state == bm_core::skills::AgentToolExperienceHeadStateV3::Tombstoned
            || head.memory_space_id != reference.memory_space_id
            || head.owning_scope != scope
            || head.owner_ref != reference.owner_revision.owner_ref
        {
            return Err(feedback_error(Key::EvidenceConflict));
        }
        let exact = head
            .retained_revisions
            .iter()
            .find(|item| {
                item.owner_revision == reference.owner_revision.owner_revision
                    && item.content_digest == reference.content_digest
            })
            .ok_or_else(|| feedback_error(Key::EvidenceConflict))?;
        let material_doc = store
            .read_json_docs_by_keys(
                AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                std::slice::from_ref(&exact.material_key),
            )?
            .pop()
            .ok_or_else(|| feedback_error(Key::RepairRequired))?;
        let material: AgentToolExperienceRevisionMaterialV4 =
            bm_core::compact_runtime::json::from_value(material_doc.value.clone())
                .map_err(|_| feedback_error(Key::RepairRequired))?;
        if !material.validate_contract().accepted
            || material.memory_space_id != reference.memory_space_id
            || material.owning_scope != scope
            || material.owner_ref != reference.owner_revision.owner_ref
            || material.owner_revision != reference.owner_revision.owner_revision
            || material.content_digest != reference.content_digest
            || material.registry_id != reference.registry_ref.registry_id
            || material.registry_scope != reference.registry_ref.scope
            || material.tool_id != reference.tool_id
            || material.schema_fingerprint != reference.schema_fingerprint
            || !material.privacy_class.projection_content_allowed()
            || !matches!(
                &material.body,
                bm_core::skills::AgentToolExperienceBodyV1::Method { .. }
            )
        {
            return Err(feedback_error(Key::EvidenceConflict));
        }
        let current_ref = head
            .retained_revisions
            .last()
            .ok_or_else(|| feedback_error(Key::RepairRequired))?;
        let current_doc = store
            .read_json_docs_by_keys(
                AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                std::slice::from_ref(&current_ref.material_key),
            )?
            .pop()
            .ok_or_else(|| feedback_error(Key::RepairRequired))?;
        let current: AgentToolExperienceRevisionMaterialV4 =
            bm_core::compact_runtime::json::from_value(current_doc.value.clone())
                .map_err(|_| feedback_error(Key::RepairRequired))?;
        AgentToolExperienceHeadBindingV1::from_head_and_material(&head, &current)?;
        if !current.privacy_class.projection_content_allowed()
            || matches!(
                current.status,
                bm_core::skills::AgentToolExperienceStatus::Stale
                    | bm_core::skills::AgentToolExperienceStatus::Rejected
            )
            || matches!(
                material.status,
                bm_core::skills::AgentToolExperienceStatus::Stale
                    | bm_core::skills::AgentToolExperienceStatus::Rejected
            )
            || self
                .authorized_retained_tool_body(&current, conditions)?
                .is_none()
        {
            return Err(feedback_error(Key::ProducerAuthorityDenied));
        }
        // Current source revocation applies even to an exact retained revision.
        if self
            .authorized_retained_tool_body(&material, conditions)?
            .is_none()
        {
            return Err(feedback_error(Key::ProducerAuthorityDenied));
        }
        merge_json_preconditions(
            conditions,
            vec![
                StoreJsonPrecondition::Exact {
                    namespace: AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.into(),
                    key,
                    value: head_doc.value,
                },
                StoreJsonPrecondition::Exact {
                    namespace: AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.into(),
                    key: exact.material_key.clone(),
                    value: material_doc.value,
                },
                StoreJsonPrecondition::Exact {
                    namespace: AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.into(),
                    key: current_ref.material_key.clone(),
                    value: current_doc.value,
                },
            ],
        )?;
        Ok(())
    }

    fn validate_procedural_current_governance(
        &self,
        historical: &bm_core::memory::ProceduralProducerBindingV1,
        current: &bm_core::memory::ProceduralProducerBindingV1,
        operation: crate::ProceduralLearningSdkOperation,
    ) -> Result<()> {
        let reject = || {
            procedural_error(
                operation,
                crate::ProceduralLearningErrorKeyV1::ProducerAuthorityDenied,
            )
        };
        let governor = self
            .active_governing_system_subject("procedural_current_authority")
            .map_err(|_| reject())?;
        if historical.operation_identity.actor_subject_id() != governor
            || current.operation_identity.actor_subject_id() != governor
        {
            return Err(reject());
        }
        Ok(())
    }

    /// Single source-authority resolver used by producer control, intake and
    /// application. A locator identifies the existing owner; it grants nothing.
    pub(super) fn resolve_procedural_source_authority(
        &self,
        source: &bm_core::memory::ProceduralProducerSourceAuthorityV1,
        operation: crate::ProceduralLearningSdkOperation,
    ) -> Result<Vec<StoreJsonPrecondition>> {
        (|| {
        use bm_core::memory::ProceduralProducerSourceAuthorityV1 as Source;
        use crate::ProceduralLearningErrorKeyV1 as Key;
        if !source.validate_contract() { return Err(feedback_error(Key::ProducerAuthorityDenied)); }
        let source_revision = match source {
            Source::RuntimeObservation => return Ok(Vec::new()),
            Source::HumanUser { subject_id } => {
                if !self.config.subject_registry.subject(subject_id).is_some_and(|subject|
                    subject.kind == bm_core::memory::SubjectKind::HumanUser && subject.lifecycle_state == SubjectLifecycleState::Active) {
                    return Err(feedback_error(Key::ProducerAuthorityDenied));
                }
                return Ok(Vec::new());
            },
            Source::ModelInferred { subject_id } => {
                if subject_id != &self.config.scoped_runtime.mounted_subject_id
                    || !self.config.subject_registry.subject(subject_id).is_some_and(|subject|
                        subject.kind == bm_core::memory::SubjectKind::AgentPersona && subject.lifecycle_state == SubjectLifecycleState::Active) {
                    return Err(feedback_error(Key::ProducerAuthorityDenied));
                }
                return Ok(Vec::new());
            },
            Source::GovernedSource { source_revision } => source_revision,
        };
        let _lease_scope = self.ensure_active_runtime_budget_lease()?;
        let store = self.config.store_platform.as_ref().ok_or_else(|| feedback_error(Key::RepairRequired))?;
        let budget = self.runtime_budget();
        let (source_root, source_conditions) = crate::store_internal::procedural_feedback::source_dependents::read_verified(
            store, &self.config.memory_space_id, &source_revision.owner_ref,
            crate::store_internal::StoreCapacityBudget::from_runtime_budget(budget.store_budget))?;
        if !source_root.is_some_and(|root| matches!(root.current, bm_core::memory::ProceduralSourcePostImageV1::Present { .. })) {
            return Err(feedback_error(Key::ProducerAuthorityDenied));
        }
        let mut conditions = match source_revision.owner_ref.owner_plane {
            GovernedMemoryOwnerPlane::LongTerm => {
                let retention = budget.governed_state_budget.max_retained_long_term_revisions_per_owner;
                let result = store.with_recall_immutable_read_session(&budget, |context| {
                    context.materialize_long_term_owner_closure(&self.config.memory_space_id, &self.config.memory_space_id,
                        &source_revision.owner_ref, retention, budget.governed_state_budget.max_validity_joins)?
                        .ok_or_else(|| feedback_error(Key::ProducerAuthorityDenied))?;
                    let view = context.take_materialized_view();
                    let authorities = view.current_long_term_projections(retention)?;
                    let current = authorities.get(&source_revision.owner_ref)
                        .ok_or_else(|| feedback_error(Key::RepairRequired))?.projection();
                    let retained = view.json_docs::<bm_core::memory::LongTermMemoryVersionMaterial>(
                        crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE)?;
                    let exact = retained.iter().find(|material| material.owner_revision_ref() == *source_revision)
                        .ok_or_else(|| feedback_error(Key::ProducerAuthorityDenied))?;
                    let query_time = self.config.clock.now_secs().max(current.validity.valid_from);
                    let gates = bm_core::memory::GovernedRecallAuthorityGates {
                        disclosure: bm_core::memory::GovernedRecallDisclosure::Allowed,
                        required_premise: bm_core::memory::GovernedRequiredPremiseGate::NotApplicable,
                        profile_budget_drop: bm_core::memory::GovernedProfileBudgetDrop::None,
                    };
                    let current_facts = bm_core::memory::project_current_long_term_recall_lifecycle_facts(
                        authorities.get(&source_revision.owner_ref).ok_or_else(|| feedback_error(Key::RepairRequired))?)?;
                    let current_decision = bm_core::memory::decide_governed_recall_eligibility(&current_facts,
                        bm_core::memory::GovernedRecallTemporalQuery::Current { query_time }, gates.clone())?;
                    if current_decision.eligibility == bm_core::memory::GovernedRecallEligibility::Excluded {
                        return Err(feedback_error(Key::ProducerAuthorityDenied));
                    }
                    if exact.owner_revision != current.material.owner_revision {
                        let roots = view.json_docs::<bm_core::memory::LongTermMemoryVersionScopeManifest>(
                            crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE)?;
                        let root = roots.iter().find(|root| root.memory_space_id == self.config.memory_space_id
                            && root.factual_owner_id == self.config.memory_space_id).ok_or_else(|| feedback_error(Key::RepairRequired))?;
                        let heads = view.json_docs::<bm_core::memory::LongTermMemoryHeadManifest>(crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE)?;
                        let controls = view.json_docs::<bm_core::memory::LongTermMemoryControlRevision>(bm_core::memory::LONG_TERM_CONTROL_REVISION_NAMESPACE)?;
                        let historical = bm_core::memory::build_long_term_historical_recall_authority(root, &heads, &retained, &controls,
                            &source_revision.owner_ref, exact.origin.valid_from, retention, budget.governed_state_budget.max_lineage_depth)?
                            .ok_or_else(|| feedback_error(Key::ProducerAuthorityDenied))?;
                        if historical.projection().material.owner_revision_ref() != *source_revision {
                            return Err(feedback_error(Key::ProducerAuthorityDenied));
                        }
                        let facts = bm_core::memory::project_historical_long_term_recall_lifecycle_facts(&historical)?;
                        let decision = bm_core::memory::decide_governed_recall_eligibility(&facts,
                            bm_core::memory::GovernedRecallTemporalQuery::HistoricalAsOf { query_time, as_of_time: exact.origin.valid_from }, gates)?;
                        if decision.eligibility == bm_core::memory::GovernedRecallEligibility::Excluded {
                            return Err(feedback_error(Key::ProducerAuthorityDenied));
                        }
                    }
                    for material in [exact, &current.material] {
                        if !Source::permits_governed_method_source(material.governed_content.provenance.source_authority, material.privacy_class, false)
                            || self.material_visibility(material)? != MemorySubjectVisibilityDecision::Allowed {
                            return Err(feedback_error(Key::ProducerAuthorityDenied));
                        }
                    }
                    Ok(view.json_preconditions())
                })?;
                Ok(result.output)
            },
            GovernedMemoryOwnerPlane::EvidenceDocument => {
                // The first known-key lookup only locates the real source
                // subject. The exact owner/claim/manifest snapshot below is
                // authoritative and every returned root is included in CAS.
                let located = self.read_evidence_document_from_platform(store, &source_revision.owner_ref.owner_id)?
                    .ok_or_else(|| feedback_error(Key::ProducerAuthorityDenied))?;
                let exact = store.read_governed_evidence_exact(&budget, StoreGovernedEvidenceExactReadRequest {
                    memory_space_id: self.config.memory_space_id.clone(), mounted_subject_id: located.mounted_subject_id.clone(),
                    owner_keys: vec![located.physical_key.clone()], include_all_manifest_bindings: false,
                    allow_missing_manifest_for_empty_scope: false,
                })?;
                let manifest = exact.manifest.ok_or_else(|| feedback_error(Key::RepairRequired))?;
                let read = exact.reads.into_iter().find(|read| read.owner_key == located.physical_key)
                    .ok_or_else(|| feedback_error(Key::RepairRequired))?;
                let owner_value = read.owner.ok_or_else(|| feedback_error(Key::ProducerAuthorityDenied))?;
                let claim_value = read.claim.ok_or_else(|| feedback_error(Key::RepairRequired))?;
                let document: GovernedEvidenceDocument = bm_core::compact_runtime::json::from_value(owner_value.clone())
                    .map_err(|_| feedback_error(Key::RepairRequired))?;
                let claim: GovernedEvidenceSourceRef = bm_core::compact_runtime::json::from_value(claim_value.clone())
                    .map_err(|_| feedback_error(Key::RepairRequired))?;
                validate_governed_evidence_source_ref(&document, &claim).map_err(|_| feedback_error(Key::RepairRequired))?;
                if document.owner_revision != source_revision.owner_revision || claim.owner_ref != source_revision.owner_ref
                    || manifest.mounted_subject_id != document.mounted_subject_id
                    || !self.config.subject_registry.subject(&document.mounted_subject_id)
                        .is_some_and(|subject| subject.lifecycle_state == SubjectLifecycleState::Active)
                    || !self.evidence_document_visible_to_runtime(&document)
                    || !Source::permits_governed_method_source(document.authority, document.privacy,
                        document.source_kind == bm_core::memory::GovernedEvidenceDocumentSourceKind::ExternalContent) {
                    return Err(feedback_error(Key::ProducerAuthorityDenied));
                }
                Ok(vec![
                    StoreJsonPrecondition::Exact { namespace: crate::store_internal::GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.into(),
                        key: manifest.physical_key.clone(), value: bm_core::compact_runtime::json::to_value(manifest).map_err(|_| feedback_error(Key::RepairRequired))? },
                    StoreJsonPrecondition::Exact { namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(), key: document.physical_key, value: owner_value },
                    StoreJsonPrecondition::Exact { namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.into(), key: claim.physical_key, value: claim_value },
                ])
            },
            _ => Err(feedback_error(Key::ProducerAuthorityDenied)),
        }?;
        merge_json_preconditions(&mut conditions, source_conditions)?;
        Ok(conditions)
        })().map_err(|error| crate::ProceduralLearningSdkError::from_owner_error(operation, &error).into_core_error())
    }

    /// Trusted composition-root handoff. The immutable grant does not itself
    /// authorize reporting; only the governing runtime can mint this capability.
    pub fn procedural_submission_capability(
        &self,
        reference: &bm_core::memory::ProceduralProducerRevisionRefV1,
    ) -> Result<crate::MemoryProceduralSubmissionCapability> {
        (|| {
            let reject = |key| {
                procedural_error(
                    crate::ProceduralLearningSdkOperation::IssueSubmissionCapability,
                    key,
                )
            };
            self.ensure_operation_visibility(
                "write.procedural_submission",
                self.capabilities.write,
            )
            .map_err(|_| reject(crate::ProceduralLearningErrorKeyV1::CapabilityUnavailable))?;
            self.ensure_subject_authority()?;
            self.exact_system_governor_actor("procedural_submission_capability")
                .map_err(|_| {
                    reject(crate::ProceduralLearningErrorKeyV1::ProducerAuthorityDenied)
                })?;
            if !reference.validate_contract() {
                return Err(reject(
                    crate::ProceduralLearningErrorKeyV1::ProducerAuthorityDenied,
                ));
            }
            let store = self
                .config
                .store_platform
                .as_ref()
                .ok_or_else(|| reject(crate::ProceduralLearningErrorKeyV1::RepairRequired))?;
            let verified =
                crate::store_internal::procedural_feedback::read_verified_procedural_producer(
                    store, reference,
                )?;
            let capability = crate::MemoryProceduralSubmissionCapability {
                identity: self.governance_attachment_identity()?,
                binding: verified.historical,
                store_incarnation: store
                    .procedural_store_incarnation(&self.config.memory_space_id)?,
            };
            if verified.current.state != bm_core::memory::ProceduralProducerStateV1::Active
                || capability.binding.spec.scope != self.procedural_producer_scope()
                || !self.procedural_subject_active()
            {
                return Err(reject(
                    crate::ProceduralLearningErrorKeyV1::ProducerAuthorityDenied,
                ));
            }
            Ok(capability)
        })()
        .map_err(|error| {
            crate::ProceduralLearningSdkError::from_owner_error(
                crate::ProceduralLearningSdkOperation::IssueSubmissionCapability,
                &error,
            )
            .into_core_error()
        })
    }

    pub fn finalize_turn_with_procedural_evidence(
        &self,
        capability: &crate::MemoryProceduralSubmissionCapability,
        request: MemoryTurnFinalizeRequest,
    ) -> Result<MemoryTurnFinalizeReport> {
        (|| {
            self.ensure_operation_visibility("write.turn", self.capabilities.write)
                .map_err(|_| {
                    feedback_error(crate::ProceduralLearningErrorKeyV1::CapabilityUnavailable)
                })?;
            self.ensure_subject_authority()?;
            validate_turn_scope(
                &self.config.scope,
                &self.config.scoped_runtime,
                &request.turn,
            )
            .map_err(|_| feedback_error(crate::ProceduralLearningErrorKeyV1::ScopeMismatch))?;
            let verified = self.verified_procedural_submission_capability(capability)?;
            if let Some(report) = self.exact_procedural_finalization_replay(&request, &verified)? {
                return Ok(report);
            }
            let context = self.procedural_submission_context_from_verified(&verified)?;
            self.finalize_turn_internal(None, None, request, Some(&context))
        })()
        .map_err(|error| {
            crate::ProceduralLearningSdkError::from_owner_error(
                crate::ProceduralLearningSdkOperation::FinalizeTurn,
                &error,
            )
            .into_core_error()
        })
    }

    pub(super) fn procedural_producer_scope(&self) -> bm_core::memory::ProceduralProducerScopeV1 {
        bm_core::memory::ProceduralProducerScopeV1 {
            memory_space_id: self.config.memory_space_id.clone(),
            mounted_subject_id: self.config.scoped_runtime.mounted_subject_id.clone(),
            channel_id: self.config.scope.channel.clone(),
            chat_id: self.config.scope.chat_id.clone(),
        }
    }

    #[cfg(all(test, feature = "sqlite-store"))]
    fn procedural_submission_context(
        &self,
        capability: &crate::MemoryProceduralSubmissionCapability,
    ) -> Result<ProceduralSubmissionContext> {
        let verified = self.verified_procedural_submission_capability(capability)?;
        self.procedural_submission_context_from_verified(&verified)
    }

    pub(super) fn verified_procedural_submission_capability(
        &self,
        capability: &crate::MemoryProceduralSubmissionCapability,
    ) -> Result<crate::store_internal::procedural_feedback::VerifiedProceduralProducer> {
        use crate::ProceduralLearningErrorKeyV1 as Key;
        if capability.identity != self.governance_attachment_identity()?
            || !self.procedural_subject_active()
        {
            return Err(feedback_error(Key::ScopeMismatch));
        }
        let store = self
            .config
            .store_platform
            .as_ref()
            .ok_or_else(|| feedback_error(Key::RepairRequired))?;
        if capability.store_incarnation
            != store.procedural_store_incarnation(&self.config.memory_space_id)?
        {
            return Err(feedback_error(Key::ProducerAuthorityDenied));
        }
        let verified =
            crate::store_internal::procedural_feedback::read_verified_procedural_producer(
                store,
                &capability.binding.revision_ref()?,
            )?;
        self.validate_procedural_current_governance(
            &verified.historical,
            &verified.current,
            crate::ProceduralLearningSdkOperation::FinalizeTurn,
        )?;
        if verified.historical != capability.binding
            || verified.head.scope != self.procedural_producer_scope()
        {
            return Err(feedback_error(Key::ProducerAuthorityDenied));
        }
        let registry = &self.config.subject_registry;
        let actor_id = &self.config.scoped_runtime.actor_subject_id;
        if !registry
            .subject(actor_id)
            .is_some_and(|subject| subject.lifecycle_state == SubjectLifecycleState::Active)
        {
            return Err(feedback_error(Key::ProducerAuthorityDenied));
        }
        use bm_core::memory::ProceduralProducerSourceAuthorityV1 as Source;
        if let Source::HumanUser { subject_id } = &verified.historical.spec.source_authority {
            if subject_id != actor_id {
                return Err(feedback_error(Key::ProducerAuthorityDenied));
            }
        }
        Ok(verified)
    }

    pub(super) fn procedural_submission_context_from_verified(
        &self,
        verified: &crate::store_internal::procedural_feedback::VerifiedProceduralProducer,
    ) -> Result<ProceduralSubmissionContext> {
        if verified.current.state != bm_core::memory::ProceduralProducerStateV1::Active {
            return Err(feedback_error(
                crate::ProceduralLearningErrorKeyV1::ProducerAuthorityDenied,
            ));
        }
        let source_preconditions = self.resolve_procedural_source_authority(
            &verified.historical.spec.source_authority,
            crate::ProceduralLearningSdkOperation::FinalizeTurn,
        )?;
        Ok(ProceduralSubmissionContext {
            principal: verified.historical.spec.principal.clone(),
            binding: verified.historical.clone(),
            current: verified.current.clone(),
            head: verified.head.clone(),
            source_preconditions,
        })
    }

    /// A committed turn acknowledges historical intake. Its receipt must not
    /// reacquire a method, producer, or source that changed after that intake.
    fn exact_procedural_finalization_replay(
        &self,
        request: &MemoryTurnFinalizeRequest,
        producer: &crate::store_internal::procedural_feedback::VerifiedProceduralProducer,
    ) -> Result<Option<MemoryTurnFinalizeReport>> {
        use crate::ProceduralLearningErrorKeyV1 as Key;
        if !request.learning.has_authorized_content() {
            return Ok(None);
        }
        let transcript_store = self.config.platform.conversation_transcript_store();
        let key = ConversationKey::from_delta(&self.config.memory_space_id, &request.turn)?;
        let Some(record) =
            transcript_store.get_turn(&key, &self.config.subject_id, &request.turn.turn_id)?
        else {
            return Ok(None);
        };
        if !record.permits_post_turn_learning() {
            return Err(feedback_error(Key::EvidenceConflict));
        }
        record.validate_canonical_intake()?;
        let evidence = record
            .learning_evidence
            .as_ref()
            .ok_or_else(|| feedback_error(Key::EvidenceConflict))?;
        let submitted = self
            .config
            .store_platform
            .as_ref()
            .ok_or_else(|| feedback_error(Key::RepairRequired))?
            .post_turn_learning_input_commitment(
                &self.config.memory_space_id,
                &request.turn,
                &request.learning,
            )?;
        if record.canonical_turn_digest != canonical_turn_learning_digest(&request.turn)?
            || !record.host_refs.is_empty()
            || evidence.submitted_input_commitment.as_deref() != Some(submitted.as_str())
            || evidence.authority.producer_revision() != Some(&producer.historical.revision_ref()?)
        {
            return Err(feedback_error(Key::EvidenceConflict));
        }

        let semantic_identity = PostTurnGovernanceIdentityV2::new(
            &record.key.memory_space_id,
            &record.subject,
            &record.key.channel_id,
            &request.turn.conversation.chat_id,
            &record.key.conversation_id,
            &record.turn_id,
        )?;
        let store = self
            .config
            .store_platform
            .as_ref()
            .ok_or_else(|| feedback_error(Key::RepairRequired))?;
        let mut semantic_job = read_governance_job(store, &semantic_identity.job_id())?;
        let transcript_digest = post_turn_governance_transcript_digest(&record)?;
        if semantic_job.as_ref().is_some_and(|job| {
            job.identity != semantic_identity
                || job.transcript_sequence != record.sequence
                || job.transcript_digest != transcript_digest
        }) {
            return Err(feedback_error(Key::RepairRequired));
        }
        let procedural_identity = ProceduralFeedbackIdentityV1::new(
            &record.key.memory_space_id,
            &record.subject,
            &record.key.channel_id,
            &request.turn.conversation.chat_id,
            &record.key.conversation_id,
            &record.turn_id,
        )?;
        let procedural_id = evidence
            .has_procedural_work()
            .then(|| procedural_identity.job_id(&evidence.learning_evidence_digest))
            .transpose()?;
        let mut procedural_job = procedural_id
            .as_ref()
            .map(|id| crate::store_internal::procedural_feedback::read_job(store, id))
            .transpose()?
            .flatten();
        if let Some(job) = procedural_job.as_ref() {
            let source = job.feedback_source()?;
            if source.identity != procedural_identity
                || source.transcript_sequence != record.sequence
                || source.transcript_digest != transcript_digest
                || source.learning_evidence_digest != evidence.learning_evidence_digest
            {
                return Err(feedback_error(Key::RepairRequired));
            }
        }
        if self
            .visual_turn_persisted_taint(&request.turn.turn_id)?
            .is_some()
            || !self.visual_turn_sources(&request.turn.turn_id)?.is_empty()
        {
            return Err(feedback_error(Key::RepairRequired));
        }
        let plan = bm_core::memory::plan_canonical_turn_delta_with_transcript(
            transcript_store.as_ref(),
            &self.config.memory_space_id,
            &request.turn,
            CanonicalTurnTranscriptCommitOptions {
                host_refs: Vec::new(),
                learning_evidence: Some(evidence.clone()),
                conversation_alias: self.conversation_alias_from_delta(&request.turn)?,
                perception_retention: None,
                perception_source_uses: Vec::new(),
                external_content_manifest: None,
                source_scope: Some(Box::new(
                    bm_core::memory::authorization::SubjectLearningScope::resolve(
                        &self.config.subject_registry,
                        &self.config.scoped_runtime,
                    )?,
                )),
                mounted_relationship_id: self
                    .config
                    .scoped_runtime
                    .relationship_scope
                    .as_ref()
                    .map(|scope| scope.relationship_id.clone()),
                now_secs: self.config.clock.now_secs(),
            },
        )?;
        let committed = plan.commit_with(|_| Err(feedback_error(Key::RepairRequired)))?;
        if committed.session_commit.committed
            || committed
                .transcript_commit
                .as_ref()
                .is_none_or(|report| report.committed)
        {
            return Err(feedback_error(Key::RepairRequired));
        }
        let mut semantic_created = false;
        let mut procedural_created = false;
        let recovering_semantic = semantic_job.is_none();
        let recovering_procedural = procedural_id.is_some() && procedural_job.is_none();
        if recovering_semantic || recovering_procedural {
            let mut fences = Vec::new();
            let current = self.procedural_submission_context_from_verified(producer)?;
            merge_json_preconditions(&mut fences, current.source_preconditions)?;
            merge_json_preconditions(
                &mut fences,
                self.resolve_production_learning_input_sources(request)?,
            )?;
            merge_json_preconditions(
                &mut fences,
                vec![StoreJsonPrecondition::Exact {
                    namespace: crate::store_internal::schema::PROCEDURAL_PRODUCER_HEAD_NAMESPACE
                        .into(),
                    key: current.head.binding_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&current.head)
                        .map_err(|_| feedback_error(Key::RepairRequired))?,
                }],
            )?;
            let now = self.config.clock.now_secs();
            let expected_semantic = self.build_governance_job_from_transcript(
                &record,
                &request.turn.conversation.chat_id,
                request.learning.tool_call_count,
                "conversation_transcript_turn_already_committed",
                now,
            )?;
            let expected_procedural = if recovering_procedural {
                Some(
                    self.build_procedural_job_from_transcript(
                        &record,
                        &request.turn.conversation.chat_id,
                        now,
                    )?
                    .ok_or_else(|| feedback_error(Key::RepairRequired))?,
                )
            } else {
                procedural_job.clone()
            };
            let scope = self
                .memory_write_transaction_scope()
                .with_conversation(key.conversation_id.clone());
            let (semantic_outcome, procedural_outcome) =
                crate::store_internal::procedural_feedback::ensure_post_turn_learning_intents(
                    store,
                    scope,
                    &self.runtime_budget(),
                    &expected_semantic,
                    expected_procedural.as_ref(),
                    now,
                    &fences,
                )?;
            semantic_created = semantic_outcome == GovernanceIntentEnsureOutcome::Created;
            procedural_created = procedural_outcome == Some(ProceduralIntentEnsureOutcome::Created);
            semantic_job = read_governance_job(store, &semantic_identity.job_id())?;
            procedural_job = procedural_id
                .as_ref()
                .map(|id| crate::store_internal::procedural_feedback::read_job(store, id))
                .transpose()?
                .flatten();
            if semantic_created || procedural_created {
                self.notify_learning_wake_sinks();
            }
        }
        let semantic_job = semantic_job.ok_or_else(|| feedback_error(Key::RepairRequired))?;
        if procedural_id.is_some() && procedural_job.is_none() {
            return Err(feedback_error(Key::RepairRequired));
        }
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Maintain,
            RuntimeLifecycleTrigger::PostReply,
            self.mode_input_for_request(request.mode_input, request.pressure),
        );
        let lifecycle_report = lifecycle.finish_success(
            self.config.clock.now_secs(),
            false,
            "conversation_transcript_turn_already_committed",
        );
        Ok(Some(MemoryTurnFinalizeReport {
            session_commit: committed.session_commit,
            transcript_commit: committed.transcript_commit,
            maintenance: None,
            private_garden_self_work: PostTurnPrivateGardenReport::skipped("turn_not_committed"),
            semantic_governance: PostTurnSemanticGovernanceReport::skipped("turn_not_committed"),
            memory_consolidation: MemoryConsolidationReport {
                state: MemoryConsolidationState::Queued,
                job_id: Some(semantic_job.job_id),
                reason: if semantic_created {
                    "governance_intent_created"
                } else {
                    "governance_intent_already_present"
                }
                .into(),
            },
            procedural_learning: if let Some(job) = procedural_job {
                MemoryProceduralLearningIntentReport {
                    state: MemoryConsolidationState::Queued,
                    job_id: Some(job.job_id),
                    reason: if procedural_created {
                        "procedural_intent_created"
                    } else {
                        "procedural_intent_already_present"
                    }
                    .into(),
                }
            } else {
                MemoryProceduralLearningIntentReport {
                    state: MemoryConsolidationState::NotScheduled,
                    job_id: None,
                    reason: "no_actionable_procedural_feedback".into(),
                }
            },
            lifecycle_report,
        }))
    }

    pub fn control_procedural_producer(
        &self,
        request: crate::MemoryProceduralProducerControlRequest,
    ) -> Result<crate::MemoryProceduralProducerControlReport> {
        (|| {
            let reject =
                |key| procedural_error(crate::ProceduralLearningSdkOperation::ProducerControl, key);
            self.ensure_operation_visibility("write.procedural_producer", self.capabilities.write)
                .map_err(|_| reject(crate::ProceduralLearningErrorKeyV1::CapabilityUnavailable))?;
            self.ensure_subject_authority()?;
            let governor = self
                .exact_system_governor_actor("procedural_producer_control")
                .map_err(|_| {
                    reject(crate::ProceduralLearningErrorKeyV1::ProducerAuthorityDenied)
                })?;
            let scope = bm_core::memory::ProceduralProducerScopeV1 {
                memory_space_id: self.config.memory_space_id.clone(),
                mounted_subject_id: self.config.scoped_runtime.mounted_subject_id.clone(),
                channel_id: self.config.scope.channel.clone(),
                chat_id: self.config.scope.chat_id.clone(),
            };
            let withdrawing = request.state == bm_core::memory::ProceduralProducerStateV1::Revoked;
            if !request.spec.validate_contract()
                || request.spec.scope != scope
                || (!withdrawing && !self.procedural_subject_active())
            {
                return Err(reject(crate::ProceduralLearningErrorKeyV1::ScopeMismatch));
            }
            let source_preconditions = if withdrawing {
                Vec::new()
            } else {
                self.resolve_procedural_source_authority(
                    &request.spec.source_authority,
                    crate::ProceduralLearningSdkOperation::ProducerControl,
                )?
            };
            if withdrawing {
                let reference = request
                    .expected_revision
                    .as_ref()
                    .ok_or_else(|| reject(crate::ProceduralLearningErrorKeyV1::EvidenceConflict))?;
                let store =
                    self.config.store_platform.as_ref().ok_or_else(|| {
                        reject(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                    })?;
                let existing =
                    crate::store_internal::procedural_feedback::read_verified_procedural_producer(
                        store, reference,
                    )?;
                if existing.historical.spec != request.spec {
                    return Err(reject(
                        crate::ProceduralLearningErrorKeyV1::EvidenceConflict,
                    ));
                }
            } else {
                let registries = self.agent_tool_registries();
                for tool in &request.spec.tools {
                    if !registries.iter().any(|registry| {
                        registry.registry_ref() == tool.registry_ref
                            && registry.tools.iter().any(|descriptor| {
                                descriptor.tool_id == tool.tool_id
                                    && descriptor.schema_fingerprint == tool.schema_fingerprint
                                    && !descriptor.disabled
                            })
                    }) {
                        return Err(reject(
                            crate::ProceduralLearningErrorKeyV1::ProducerAuthorityDenied,
                        ));
                    }
                }
            }
            let identity = bm_core::memory::MemoryMutationOperationIdentity::new(
                request.operation_id,
                &scope.memory_space_id,
                &scope.mounted_subject_id,
                governor,
                bm_core::memory::MemoryMutationOperationKind::ProceduralProducerControl,
            )?;
            let store = self
                .config
                .store_platform
                .as_ref()
                .ok_or_else(|| reject(crate::ProceduralLearningErrorKeyV1::RepairRequired))?;
            let (binding, receipt, queued_reconciliation) =
                crate::store_internal::procedural_feedback::control_procedural_producer(
                    store,
                    self.memory_write_transaction_scope(),
                    &self.runtime_budget(),
                    identity,
                    request.spec,
                    request.state,
                    request.expected_revision,
                    self.config.clock.now_secs(),
                    &source_preconditions,
                )?;
            if queued_reconciliation {
                self.notify_learning_wake_sinks();
            }
            Ok(crate::MemoryProceduralProducerControlReport { binding, receipt })
        })()
        .map_err(|error| {
            crate::ProceduralLearningSdkError::from_owner_error(
                crate::ProceduralLearningSdkOperation::ProducerControl,
                &error,
            )
            .into_core_error()
        })
    }

    /// Read-only SystemGovernor lookup of the current verified producer authority
    /// head and binding for `binding_id` in this runtime's exact scope.
    pub fn read_procedural_producer(
        &self,
        binding_id: &str,
    ) -> Result<Option<crate::MemoryProceduralProducerReadReport>> {
        (|| {
            let reject =
                |key| procedural_error(crate::ProceduralLearningSdkOperation::ProducerControl, key);
            self.ensure_operation_visibility(
                "query.procedural_producer",
                self.capabilities.inspection,
            )
            .map_err(|_| reject(crate::ProceduralLearningErrorKeyV1::CapabilityUnavailable))?;
            self.ensure_subject_authority()?;
            let _governor = self
                .exact_system_governor_actor("procedural_producer_read")
                .map_err(|_| {
                    reject(crate::ProceduralLearningErrorKeyV1::ProducerAuthorityDenied)
                })?;
            let scope = self.procedural_producer_scope();
            scope
                .binding_key_for(binding_id)
                .map_err(|_| reject(crate::ProceduralLearningErrorKeyV1::ScopeMismatch))?;
            let store = self
                .config
                .store_platform
                .as_ref()
                .ok_or_else(|| reject(crate::ProceduralLearningErrorKeyV1::RepairRequired))?;
            let verified =
                crate::store_internal::procedural_feedback::read_current_verified_procedural_producer(
                    store,
                    &scope,
                    binding_id,
                )?;
            Ok(verified.map(|verified| crate::MemoryProceduralProducerReadReport {
                head: verified.head,
                binding: verified.current,
            }))
        })()
        .map_err(|error| {
            crate::ProceduralLearningSdkError::from_owner_error(
                crate::ProceduralLearningSdkOperation::ProducerControl,
                &error,
            )
            .into_core_error()
        })
    }
}

#[cfg(all(test, feature = "sqlite-store"))]
#[path = "procedural/tests/pfi2_intake_authority_tests.rs"]
mod pfi2_intake_authority_tests;

#[cfg(all(test, feature = "nonproduction-replay-harness"))]
#[path = "procedural/tests/promotion_atomic_tests.rs"]
mod promotion_atomic_tests;

mod promotion_and_reconcile;
mod reconcile_intake_ops;
