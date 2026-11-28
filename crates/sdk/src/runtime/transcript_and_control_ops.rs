#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

impl MemoryRuntime {
    pub(super) fn materialize_production_recall_read_view(
        &self,
        context: &mut RecallImmutableReadContext<'_>,
        query_facets: &[QueryFacet],
        purpose: RecallReadPurpose,
        temporal_operation: crate::MemoryRecallTemporalOperation,
        authority: &RecallOperationAuthoritySnapshot,
    ) -> Result<ProductionRecallReadViewMaterialization> {
        let max_facet_owner_docs = authority
            .runtime_budget
            .facet_recall_budget
            .max_facet_index_docs_read;
        let max_projection_baseline_owner_docs = authority
            .runtime_budget
            .memory_core_budget
            .long_term_scan_max_items;
        let memory_space_id = self.config.memory_space_id.as_str();
        let mounted_subject_id = self.config.scoped_runtime.mounted_subject_id.trim();
        let channel_id = self.config.scope.channel.as_str();
        let chat_id = self.config.scope.chat_id.as_str();
        let governed_state_budget = authority.runtime_budget.governed_state_budget;
        if authority.profile_entry.procedural_recall_allowed && self.procedural_subject_active() {
            context.materialize_agent_tool_experience_scope(
                memory_space_id,
                &AgentToolExperienceOwningScopeV1::Subject {
                    mounted_subject_id: mounted_subject_id.to_string(),
                },
                governed_state_budget.max_agent_tool_experience_owners_per_subject,
                governed_state_budget.max_agent_tool_experience_revisions_per_owner,
                match temporal_operation {
                    crate::MemoryRecallTemporalOperation::Current => None,
                    crate::MemoryRecallTemporalOperation::HistoricalAsOf { as_of_time } => {
                        Some(as_of_time)
                    }
                },
            )?;
        }
        let runtime_skill_materializer = self
            .runtime_skill_materializer_resolver
            .materialize_for_operation(
                temporal_operation,
                context,
                memory_space_id,
                mounted_subject_id,
                governed_state_budget.max_retained_runtime_skill_owners_per_scope,
            )?;
        if matches!(
            temporal_operation,
            crate::MemoryRecallTemporalOperation::HistoricalAsOf { .. }
        ) {
            context.materialize_long_term_historical_scope(
                memory_space_id,
                memory_space_id,
                governed_state_budget.max_retained_long_term_revisions_per_owner,
                governed_state_budget.max_validity_joins,
                governed_state_budget.max_as_of_candidates,
            )?;
            self.materialize_visual_long_term_sources(context, &authority.runtime_budget)?;
            return Ok(ProductionRecallReadViewMaterialization::Ready {
                read_view: context.take_materialized_view(),
                runtime_skill_materializer,
            });
        }
        if runtime_skill_deep_premise_sources_allowed(authority.profile_entry.profile)
            && runtime_skill_materializer.is_some()
        {
            context.materialize_runtime_skill_premise_evidence(
                memory_space_id,
                mounted_subject_id,
                governed_state_budget.max_premise_evidence_reads,
            )?;
        }

        let archive_key = ArchiveRecallManifest::build(
            1,
            memory_space_id,
            mounted_subject_id,
            std::iter::empty(),
        )?
        .physical_key;
        if let Some(index) =
            context.materialize_typed_index::<ArchiveRecallManifest>(&archive_key)?
        {
            validate_recall_index_entry_namespaces(
                &index,
                &[
                    "session",
                    "session_summary",
                    "active_work",
                    "turn_ledger",
                    "conversation_transcript_alias",
                ],
                &["daily", "memory"],
            )?;
            for entry in &index.entries {
                match entry.namespace.as_str() {
                    "conversation_transcript_alias" => {
                        let alias = context
                            .cached_json::<TranscriptConversationAlias>(
                                &entry.namespace,
                                &entry.key,
                            )?
                            .ok_or_else(|| {
                                Error::config(
                                    "production_recall_materialize",
                                    "archive alias owner is missing",
                                )
                            })?;
                        if alias.memory_space_id != memory_space_id
                            || alias.mounted_subject_id != mounted_subject_id
                            || alias.storage_key() != entry.key
                        {
                            return Err(Error::config(
                                "production_recall_materialize",
                                "archive alias owner scope or address drift",
                            ));
                        }
                    }
                    "memory" if entry.key != "MEMORY.md" => {
                        return Err(Error::config(
                            "production_recall_materialize",
                            "archive memory owner address drift",
                        ));
                    }
                    _ => {}
                }
            }
        }

        let alias_key = TranscriptConversationAlias::storage_key_for(
            memory_space_id,
            mounted_subject_id,
            channel_id,
            chat_id,
        );
        let conversation_id = self
            .last_conversation_id
            .lock()
            .expect("last conversation id state poisoned")
            .clone()
            .or_else(|| self.config.scope.conversation_id.clone())
            .or_else(|| {
                context
                    .cached_json::<TranscriptConversationAlias>(
                        "conversation_transcript_alias",
                        &alias_key,
                    )
                    .ok()
                    .flatten()
                    .map(|alias| alias.conversation_id)
            })
            .unwrap_or_else(|| chat_id.to_string());
        let conversation_key =
            ConversationKey::new(memory_space_id, channel_id, conversation_id.clone())?;
        let conversation_root = ConversationRecallManifest::build(
            1,
            memory_space_id,
            mounted_subject_id,
            channel_id,
            &conversation_id,
            0,
            0,
        )?
        .physical_key;
        let conversation_manifest = context
            .read_json_value(ConversationRecallManifest::NAMESPACE, &conversation_root)?
            .map(|value| {
                decode_typed_recall_index::<ConversationRecallManifest>(&conversation_root, value)
            })
            .transpose()?;
        if let Some(index) = conversation_manifest {
            if index.memory_space_id != memory_space_id
                || index.mounted_subject_id != mounted_subject_id
                || index.channel_id != channel_id
                || index.conversation_id != conversation_id
            {
                return Err(Error::config(
                    "production_recall_materialize",
                    "conversation manifest scope differs from the mounted runtime",
                ));
            }
            for page_id in 0..index.page_count {
                let page_id = format!("{page_id:020}");
                let page_root = ConversationTranscriptPageIndex::build(
                    1,
                    memory_space_id,
                    mounted_subject_id,
                    channel_id,
                    &conversation_id,
                    &page_id,
                    std::iter::empty(),
                )?
                .physical_key;
                let page = context
                    .materialize_typed_index::<ConversationTranscriptPageIndex>(&page_root)?
                    .ok_or_else(|| {
                        Error::config(
                            "production_recall_materialize",
                            "conversation head page is missing",
                        )
                    })?;
                validate_recall_index_entry_namespaces(&page, &["conversation_transcript"], &[])?;
                for entry in &page.entries {
                    let record = context
                        .cached_json::<TranscriptTurnRecord>(&entry.namespace, &entry.key)?
                        .ok_or_else(|| {
                            Error::config(
                                "production_recall_materialize",
                                "conversation transcript owner is missing",
                            )
                        })?;
                    if record.key != conversation_key
                        || record.subject != mounted_subject_id
                        || crate::store_internal::transcript_turn_storage_key(
                            &record.key,
                            mounted_subject_id,
                            &record.turn_id,
                        ) != entry.key
                    {
                        return Err(Error::config(
                            "production_recall_materialize",
                            "conversation transcript owner scope or address drift",
                        ));
                    }
                    let aux_root = ConversationTranscriptAuxManifest::build(
                        1,
                        memory_space_id,
                        mounted_subject_id,
                        channel_id,
                        &conversation_id,
                        &record.turn_id,
                        std::iter::empty(),
                    )?
                    .physical_key;
                    let Some(aux) = context
                        .materialize_typed_index::<ConversationTranscriptAuxManifest>(&aux_root)?
                    else {
                        continue;
                    };
                    validate_recall_index_entry_namespaces(
                        &aux,
                        &[
                            "conversation_transcript_attr",
                            "conversation_transcript_derived_ref",
                        ],
                        &[],
                    )?;
                    for entry in &aux.entries {
                        match entry.namespace.as_str() {
                            "conversation_transcript_attr" => {
                                let attr = context
                                    .cached_json::<TranscriptAttrEnvelope>(
                                        &entry.namespace,
                                        &entry.key,
                                    )?
                                    .ok_or_else(|| {
                                        Error::config(
                                            "production_recall_materialize",
                                            "conversation transcript attr owner is missing",
                                        )
                                    })?;
                                if attr.target.key != conversation_key
                                    || attr.target.turn_id != record.turn_id
                                    || attr.validate_for_record(&record).is_err()
                                {
                                    return Err(Error::config(
                                        "production_recall_materialize",
                                        "conversation transcript attr scope drift",
                                    ));
                                }
                            }
                            "conversation_transcript_derived_ref" => {
                                let derived = context
                                    .cached_json::<DerivedMemoryRef>(&entry.namespace, &entry.key)?
                                    .ok_or_else(|| {
                                        Error::config(
                                            "production_recall_materialize",
                                            "conversation derived ref owner is missing",
                                        )
                                    })?;
                                let derived_subject = derived
                                    .subject_id
                                    .as_deref()
                                    .or(derived.source.subject_id.as_deref());
                                if derived.source.memory_space_id != memory_space_id
                                    || derived.source.channel_id != channel_id
                                    || derived.source.conversation_id != conversation_id
                                    || derived.source.turn_id != record.turn_id
                                    || derived_subject != Some(mounted_subject_id)
                                    || derived
                                        .subject_id
                                        .as_deref()
                                        .zip(derived.source.subject_id.as_deref())
                                        .is_some_and(|(owner, source_owner)| owner != source_owner)
                                {
                                    return Err(Error::config(
                                        "production_recall_materialize",
                                        "conversation derived ref scope drift",
                                    ));
                                }
                            }
                            _ => unreachable!("namespace admission checked above"),
                        }
                    }
                }
            }
        }

        let continuity_root = ContinuityCapsuleScopeIndex::build(
            1,
            memory_space_id,
            "chat",
            chat_id,
            std::iter::empty(),
        )?
        .physical_key;
        if let Some(index) =
            context.materialize_typed_index::<ContinuityCapsuleScopeIndex>(&continuity_root)?
        {
            validate_recall_index_entry_namespaces(&index, &["continuity_capsule"], &[])?;
            for entry in &index.entries {
                let capsule = context
                    .cached_json::<bm_core::memory::ContinuityCapsule>(
                        &entry.namespace,
                        &entry.key,
                    )?
                    .ok_or_else(|| {
                        Error::config(
                            "production_recall_materialize",
                            "continuity capsule owner is missing",
                        )
                    })?;
                if capsule.capsule_id != entry.key
                    || capsule.scope_kind != bm_core::memory::ContinuityCapsuleScopeKind::Chat
                    || capsule.scope_id != chat_id
                {
                    return Err(Error::config(
                        "production_recall_materialize",
                        "continuity capsule owner scope or address drift",
                    ));
                }
            }
        }

        let task_run_root = ActiveTaskRunByChatIndex::build(
            1,
            memory_space_id,
            channel_id,
            chat_id,
            std::iter::empty(),
        )?
        .physical_key;
        if let Some(index) =
            context.materialize_typed_index::<ActiveTaskRunByChatIndex>(&task_run_root)?
        {
            validate_recall_index_entry_namespaces(&index, &["task_run"], &[])?;
            for entry in &index.entries {
                let record = context
                    .cached_json::<bm_core::task_execution::TaskRunRecord>(
                        &entry.namespace,
                        &entry.key,
                    )?
                    .ok_or_else(|| {
                        Error::config(
                            "production_recall_materialize",
                            "active task run owner is missing",
                        )
                    })?;
                if record.run.run_id != entry.key
                    || record.run.source_channel != channel_id
                    || record.run.source_chat_id != chat_id
                    || !record.run.status.is_active()
                {
                    return Err(Error::config(
                        "production_recall_materialize",
                        "active task run owner scope, state, or address drift",
                    ));
                }
                context.bind_runtime_skill_task_run_evidence(
                    memory_space_id,
                    channel_id,
                    chat_id,
                    &record,
                )?;
            }
        }

        let task_learning_root = TaskLearningByChatIndex::build(
            1,
            memory_space_id,
            channel_id,
            chat_id,
            std::iter::empty(),
        )?
        .physical_key;
        if let Some(index) =
            context.materialize_typed_index::<TaskLearningByChatIndex>(&task_learning_root)?
        {
            validate_recall_index_entry_namespaces(&index, &["task_learning"], &[])?;
            for entry in &index.entries {
                let record = context
                    .cached_json::<bm_core::task_execution::TaskLearningRecord>(
                        &entry.namespace,
                        &entry.key,
                    )?
                    .ok_or_else(|| {
                        Error::config(
                            "production_recall_materialize",
                            "task learning owner is missing",
                        )
                    })?;
                if record.learning_id != entry.key
                    || record.source_channel != channel_id
                    || record.source_chat_id != chat_id
                {
                    return Err(Error::config(
                        "production_recall_materialize",
                        "task learning owner scope or address drift",
                    ));
                }
                context.bind_runtime_skill_task_learning_evidence(
                    memory_space_id,
                    channel_id,
                    chat_id,
                    &record,
                )?;
            }
        }

        self.materialize_facet_recall_closure(
            context,
            query_facets,
            max_facet_owner_docs,
            &authority.runtime_budget,
        )?;
        if purpose == RecallReadPurpose::SubjectProjection {
            self.materialize_projection_subject_owner_closure(
                context,
                max_projection_baseline_owner_docs,
                &authority.runtime_budget,
            )?;
        }
        self.materialize_graph_recall_closure(context, &authority.runtime_budget)?;
        self.materialize_cached_long_term_owner_closures(context, &authority.runtime_budget)?;
        self.materialize_visual_long_term_sources(context, &authority.runtime_budget)?;
        Ok(ProductionRecallReadViewMaterialization::Ready {
            read_view: context.take_materialized_view(),
            runtime_skill_materializer,
        })
    }

    pub(super) fn build_runtime_skill_projection_items(
        &self,
        read_view: &RecallReadView,
        query_text: &str,
        authority_snapshot: &RecallOperationAuthoritySnapshot,
    ) -> Result<Vec<MaterializedRuntimeSkillProjection>> {
        if authority_snapshot.safe_view.runtime_skill_transport
            == crate::RuntimeSkillRecallTransport::Unavailable
        {
            return Ok(Vec::new());
        }
        let query = match RuntimeSkillRecallQuery::try_from_text(query_text) {
            Ok(query) => query,
            Err(_) => return Ok(Vec::new()),
        };
        let procedural_context = self.procedural_applicability_for_conversation(
            self.config.scope.conversation_id_or_chat_id(),
        )?;
        let mut targets = self
            .config
            .runtime_skill_applicability_context
            .targets
            .clone();
        if let Some(project_id) = procedural_context.project_id {
            targets.push(bm_core::skills::RuntimeSkillApplicabilityTarget::Project { project_id });
        }
        if let Some(workspace_id) = procedural_context.workspace_id {
            targets
                .push(bm_core::skills::RuntimeSkillApplicabilityTarget::Workspace { workspace_id });
        }
        if let Some(conversation_id) = procedural_context.conversation_id {
            targets.push(
                bm_core::skills::RuntimeSkillApplicabilityTarget::Conversation { conversation_id },
            );
        }
        let applicability = RuntimeSkillApplicabilityContext::try_new(targets)?;
        let memory_space_id = self.config.memory_space_id.as_str();
        let mounted_subject_id = self.config.scoped_runtime.mounted_subject_id.trim();
        let scopes = [
            RuntimeSkillOwningScope::Subject {
                mounted_subject_id: mounted_subject_id.to_string(),
            },
            RuntimeSkillOwningScope::SharedProgram,
        ];
        let closures = scopes
            .iter()
            .map(|scope| {
                read_view
                    .runtime_skill_scope(memory_space_id, scope)
                    .ok_or_else(|| {
                        Error::config(
                            "runtime_skill_delivery",
                            "request-pinned runtime skill scope was not materialized",
                        )
                    })
            })
            .collect::<Result<Vec<_>>>()?;
        if closures.iter().any(|closure| {
            closure.memory_space_id() != memory_space_id
                || closure.owning_scope() != &scopes[0] && closure.owning_scope() != &scopes[1]
        }) {
            return Err(Error::config(
                "runtime_skill_delivery",
                "materialized RuntimeSkill scope identity drift",
            ));
        }

        let profile_entry = authority_snapshot.profile_entry;
        let deep_premise_sources_allowed =
            runtime_skill_deep_premise_sources_allowed(profile_entry.profile);
        let authority = RuntimeSkillRecallAuthority::try_new(
            profile_entry.procedural_recall_allowed,
            deep_premise_sources_allowed,
            deep_premise_sources_allowed,
            Some(mounted_subject_id.to_string()),
        )?;
        let governed_budget = authority_snapshot.runtime_budget.governed_state_budget;
        let budget = RuntimeSkillRecallBudgetAuthority::try_new(
            governed_budget.max_retained_runtime_skill_owners_per_scope,
            governed_budget.max_runtime_skill_lineage_depth,
            governed_budget.max_procedural_candidates,
            governed_budget.max_premises_per_skill,
            governed_budget.max_premise_evidence_reads,
        )?;
        let total_owner_count = closures
            .iter()
            .map(|closure| closure.records().len())
            .sum::<usize>();
        if total_owner_count > budget.max_procedural_candidates() {
            return Err(Error::config(
                "runtime_skill_delivery",
                "request-pinned procedural candidate budget exceeded",
            ));
        }

        let subject_manifest = closures[0].manifest();
        let shared_manifest = closures[1].manifest();
        let operation_authority_bytes = serde_json::to_vec(&(
            "runtime_skill_operation_authority_v1",
            authority_snapshot.safe_view.authority_ref().as_str(),
            authority_snapshot.operation_time,
            &query,
            subject_manifest,
            shared_manifest,
        ))
        .map_err(|error| Error::config("runtime_skill_delivery", error.to_string()))?;
        let operation_authority_ref = RuntimeSkillOperationAuthorityRef::try_new(format!(
            "runtime_skill_operation:sha256:{:x}",
            Sha256::digest(operation_authority_bytes)
        ))?;

        let mut items = Vec::new();
        for closure in closures {
            let Some(manifest) = closure.manifest() else {
                if !closure.records().is_empty() {
                    return Err(Error::config(
                        "runtime_skill_delivery",
                        "RuntimeSkill records exist without their exact scope manifest",
                    ));
                }
                continue;
            };
            for owner in closure.records() {
                let premise_observations = self.runtime_skill_premise_observations_for_owner(
                    read_view,
                    owner,
                    deep_premise_sources_allowed,
                )?;
                let plan = build_runtime_skill_recall_plan(
                    owner,
                    manifest,
                    operation_authority_ref.clone(),
                    authority_snapshot.operation_time,
                    query.clone(),
                    applicability.clone(),
                    premise_observations,
                    authority.clone(),
                    budget,
                )?;
                let report = build_procedural_memory_delivery_report(&plan)?;
                let material = build_runtime_skill_projection_material(owner, manifest, &plan)?;
                items.push(MaterializedRuntimeSkillProjection {
                    plan,
                    report,
                    material,
                    render_receipt: RuntimeSkillProjectionRenderReceipt::not_requested(),
                });
            }
        }
        items.sort_by(|left, right| {
            left.report
                .owner_revision_ref
                .cmp(&right.report.owner_revision_ref)
                .then_with(|| left.report.owning_scope.cmp(&right.report.owning_scope))
        });
        Ok(items)
    }

    pub(super) fn runtime_skill_premise_observations_for_owner(
        &self,
        read_view: &RecallReadView,
        owner: &RuntimeSkillOwnerRecord,
        governed_environment_evidence_allowed: bool,
    ) -> Result<Vec<RuntimeSkillPremiseObservation>> {
        let mut observations = Vec::new();
        for observation in &self.config.runtime_skill_premise_observations {
            let relevant = match observation {
                RuntimeSkillPremiseObservation::RegisteredCapability { capability_id, .. } => {
                    owner.intrinsic_contract.premises.iter().any(|requirement| {
                        matches!(
                            &requirement.premise,
                            RuntimeSkillPremise::RegisteredCapability {
                                capability_id: required_id,
                                ..
                            } if required_id == capability_id
                        )
                    })
                }
                RuntimeSkillPremiseObservation::OpaquePresenceAttestation {
                    handle_ref, ..
                } => owner.intrinsic_contract.premises.iter().any(|requirement| {
                    matches!(
                        &requirement.premise,
                        RuntimeSkillPremise::OpaquePresenceAttestation {
                            handle_ref: required_ref
                        } if required_ref == handle_ref
                    )
                }),
                RuntimeSkillPremiseObservation::GovernedEnvironmentEvidence { .. }
                | RuntimeSkillPremiseObservation::TaskEvidence { .. } => {
                    return Err(Error::config(
                        "runtime_skill_delivery",
                        "governed environment and task evidence observations are SDK-derived",
                    ));
                }
            };
            if relevant {
                observations.push(observation.clone());
            }
        }

        let push_unique = |observations: &mut Vec<RuntimeSkillPremiseObservation>,
                           observation: RuntimeSkillPremiseObservation| {
            if !observations.contains(&observation) {
                observations.push(observation);
            }
        };
        for requirement in &owner.intrinsic_contract.premises {
            let mut governed_refs = requirement.governed_evidence_refs.clone();
            match &requirement.premise {
                RuntimeSkillPremise::GovernedEnvironmentEvidence {
                    evidence_revision_ref,
                } => governed_refs.push(evidence_revision_ref.clone()),
                RuntimeSkillPremise::TaskEvidence {
                    source,
                    evidence_kind,
                    safe_ref,
                } => {
                    if !governed_environment_evidence_allowed {
                        continue;
                    }
                    let present = match source {
                        PremiseTypedSource::TaskRun | PremiseTypedSource::TaskLearning => {
                            Some(read_view.runtime_skill_task_evidence_present(
                                *source,
                                safe_ref,
                                &self.config.memory_space_id,
                                self.config.scope.channel.as_str(),
                                self.config.scope.chat_id.as_str(),
                            )?)
                        }
                        PremiseTypedSource::TaskArtifact => None,
                        _ => {
                            return Err(Error::config(
                                "runtime_skill_delivery",
                                "task evidence premise has a non-task typed source",
                            ));
                        }
                    };
                    if let Some(present) = present {
                        push_unique(
                            &mut observations,
                            RuntimeSkillPremiseObservation::TaskEvidence {
                                source: *source,
                                evidence_kind: *evidence_kind,
                                safe_ref: safe_ref.clone(),
                                present,
                            },
                        );
                    }
                }
                RuntimeSkillPremise::RegisteredCapability { .. }
                | RuntimeSkillPremise::OpaquePresenceAttestation { .. } => {}
            }
            governed_refs.sort();
            governed_refs.dedup();
            if governed_environment_evidence_allowed {
                for evidence_ref in governed_refs {
                    let present = read_view
                        .runtime_skill_premise_evidence(&evidence_ref)
                        .ok_or_else(|| {
                            Error::config(
                                "runtime_skill_delivery",
                                "governed premise evidence was not materialized in the request session",
                            )
                        })?;
                    push_unique(
                        &mut observations,
                        RuntimeSkillPremiseObservation::GovernedEnvironmentEvidence {
                            evidence_revision_ref: evidence_ref,
                            present,
                        },
                    );
                }
            }
        }
        Ok(observations)
    }

    pub(super) fn materialize_cached_long_term_owner_closures(
        &self,
        context: &mut RecallImmutableReadContext<'_>,
        runtime_budget: &RuntimeBudgetReport,
    ) -> Result<()> {
        let budget = runtime_budget.governed_state_budget;
        let heads = context.cached_json_docs::<LongTermMemoryHeadManifest>(
            crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        )?;
        if heads.len() > budget.max_validity_joins {
            return Err(Error::config(
                "governed_current_recall",
                "cached long-term heads exceed the request-pinned validity join budget",
            ));
        }
        for head in heads {
            context.materialize_long_term_owner_closure(
                &self.config.memory_space_id,
                &self.config.memory_space_id,
                &head.owner_ref,
                budget.max_retained_long_term_revisions_per_owner,
                budget.max_validity_joins,
            )?;
        }
        Ok(())
    }
}

impl MemoryRuntime {
    pub(super) fn materialize_visual_long_term_sources(
        &self,
        context: &mut RecallImmutableReadContext<'_>,
        runtime_budget: &RuntimeBudgetReport,
    ) -> Result<()> {
        use crate::store_internal::perception::{
            perception_episode_storage_key, PERCEPTION_EPISODE_NAMESPACE,
            PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
        };
        let materials = context.cached_json_docs::<LongTermMemoryVersionMaterial>(
            crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        )?;
        let max_sources = runtime_budget
            .governed_state_budget
            .max_validity_joins
            .saturating_mul(
                runtime_budget
                    .governed_state_budget
                    .max_retained_long_term_revisions_per_owner,
            );
        let mut sources = BTreeSet::new();
        for material in materials {
            for source in &material.governed_content.perception_sources {
                source.validate_contract()?;
                if source.memory_space_id != self.config.memory_space_id
                    || source.subject_id != self.config.scoped_runtime.mounted_subject_id
                {
                    return Err(Error::config(
                        "production_recall_materialize",
                        "visual long-term source escapes the mounted subject",
                    ));
                }
                sources.insert(perception_episode_storage_key(
                    &source.memory_space_id,
                    &source.subject_id,
                    &source.source,
                    &source.episode_id,
                )?);
                if sources.len() > max_sources {
                    return Err(Error::config(
                        "production_recall_materialize",
                        "visual long-term source read budget exceeded",
                    ));
                }
            }
        }
        let addresses = sources
            .into_iter()
            .flat_map(|key| {
                [
                    (PERCEPTION_EPISODE_NAMESPACE.to_string(), key.clone()),
                    (PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.to_string(), key),
                ]
            })
            .collect::<Vec<_>>();
        context.read_json_values(&addresses)?;
        Ok(())
    }

    pub(super) fn materialize_projection_subject_owner_closure(
        &self,
        context: &mut RecallImmutableReadContext<'_>,
        max_owner_docs: usize,
        runtime_budget: &RuntimeBudgetReport,
    ) -> Result<()> {
        let facets = [
            LongTermMemoryKind::Profile,
            LongTermMemoryKind::Preference,
            LongTermMemoryKind::Constraint,
        ]
        .into_iter()
        .flat_map(|kind| QueryFacetParser::parse(QueryFacetInput::Kind(kind)).facets)
        .collect::<Vec<_>>();
        self.materialize_facet_recall_closure(context, &facets, max_owner_docs, runtime_budget)
    }

    pub(super) fn materialize_facet_recall_closure(
        &self,
        context: &mut RecallImmutableReadContext<'_>,
        query_facets: &[QueryFacet],
        max_owner_docs: usize,
        runtime_budget: &RuntimeBudgetReport,
    ) -> Result<()> {
        if query_facets.is_empty() {
            return Ok(());
        }
        let shared_owner_count = self.materialize_facet_recall_scope(
            context,
            query_facets,
            self.config.memory_space_id.as_str(),
            GovernedMemoryOwnerPlane::LongTerm,
            max_owner_docs,
            runtime_budget,
        )?;
        self.materialize_facet_recall_scope(
            context,
            query_facets,
            self.config.scoped_runtime.mounted_subject_id.as_str(),
            GovernedMemoryOwnerPlane::EvidenceDocument,
            max_owner_docs.saturating_sub(shared_owner_count),
            runtime_budget,
        )?;
        Ok(())
    }

    pub(super) fn materialize_facet_recall_scope(
        &self,
        context: &mut RecallImmutableReadContext<'_>,
        query_facets: &[QueryFacet],
        facet_scope_id: &str,
        owner_plane: GovernedMemoryOwnerPlane,
        max_owner_docs: usize,
        runtime_budget: &RuntimeBudgetReport,
    ) -> Result<usize> {
        let memory_space_id = self.config.memory_space_id.as_str();
        let manifest_key = memory_facet_manifest_key(memory_space_id, facet_scope_id)
            .map_err(|error| Error::config("production_recall_materialize", error.to_string()))?;
        let Some(manifest) = context
            .read_json::<MemoryFacetIndexManifest>(MEMORY_FACET_POSTING_NAMESPACE, &manifest_key)?
        else {
            return Ok(0);
        };
        if validate_memory_facet_manifest(memory_space_id, facet_scope_id, &manifest).is_err() {
            return Ok(0);
        }
        let posting_keys = query_facets
            .iter()
            .map(|facet| memory_facet_posting_key(memory_space_id, facet_scope_id, facet))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| Error::config("production_recall_materialize", error.to_string()))?;
        let posting_reads = context.read_json_values(
            &posting_keys
                .iter()
                .map(|key| (MEMORY_FACET_POSTING_NAMESPACE.to_string(), key.clone()))
                .collect::<Vec<_>>(),
        )?;
        let manifest_posting_keys = manifest
            .posting_revisions
            .iter()
            .map(|posting| posting.posting_key.as_str())
            .collect::<BTreeSet<_>>();
        let mut owner_refs = BTreeSet::new();
        let mut posting_chain_valid = true;
        for ((_, posting_key), value) in posting_reads {
            let Some(value) = value else { continue };
            if !manifest_posting_keys.contains(posting_key.as_str()) {
                posting_chain_valid = false;
                continue;
            }
            let Ok(posting) = serde_json::from_value::<MemoryFacetPostingDoc>(value) else {
                posting_chain_valid = false;
                continue;
            };
            if validate_memory_facet_posting(memory_space_id, facet_scope_id, &manifest, &posting)
                .is_err()
            {
                posting_chain_valid = false;
                continue;
            }
            if posting.posting_key != posting_key {
                posting_chain_valid = false;
                continue;
            }
            owner_refs.extend(posting.owner_versions.into_iter().filter_map(|owner| {
                (owner.owner_ref.owner_plane == owner_plane).then_some(owner.owner_ref)
            }));
        }
        if !posting_chain_valid {
            return Ok(0);
        }
        if owner_refs.len() > max_owner_docs {
            return Ok(0);
        }
        let owner_keys = owner_refs
            .iter()
            .map(|owner_ref| {
                scoped_memory_facet_owner_storage_key(memory_space_id, facet_scope_id, owner_ref)
                    .map(|key| (MEMORY_FACET_INDEX_NAMESPACE.to_string(), key))
                    .map_err(|error| {
                        Error::config("production_recall_materialize", error.to_string())
                    })
            })
            .collect::<Result<Vec<_>>>()?;
        context.read_json_values(&owner_keys)?;
        for owner_ref in &owner_refs {
            self.materialize_recall_owner(context, owner_ref, runtime_budget)?;
        }
        Ok(owner_refs.len())
    }

    pub(super) fn materialize_graph_recall_closure(
        &self,
        context: &mut RecallImmutableReadContext<'_>,
        runtime_budget: &RuntimeBudgetReport,
    ) -> Result<()> {
        let memory_space_id = self.config.memory_space_id.as_str();
        let subject_id = self.config.scoped_runtime.mounted_subject_id.trim();
        let manifest_key = memory_graph_scope_manifest_key(memory_space_id, subject_id);
        let Some(manifest) = context.read_json::<MemoryGraphScopeManifest>(
            MEMORY_GRAPH_MANIFEST_NAMESPACE,
            &manifest_key,
        )?
        else {
            return Ok(());
        };
        let validation = validate_memory_graph_scope_manifest(&manifest);
        if !validation.verified {
            return Err(Error::config(
                "production_recall_materialize",
                validation.failures.join(","),
            ));
        }
        let dependency_addresses = manifest
            .recall_indexes
            .iter()
            .map(|dependency| {
                (
                    MEMORY_GRAPH_INDEX_NAMESPACE.to_string(),
                    dependency.storage_key.clone(),
                )
            })
            .chain(manifest.node_memberships.iter().map(|dependency| {
                (
                    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE.to_string(),
                    dependency.storage_key.clone(),
                )
            }))
            .chain(manifest.edge_memberships.iter().map(|dependency| {
                (
                    MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE.to_string(),
                    dependency.storage_key.clone(),
                )
            }))
            .chain(manifest.backlink_memberships.iter().map(|dependency| {
                (
                    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE.to_string(),
                    dependency.storage_key.clone(),
                )
            }))
            .chain(std::iter::once((
                MEMORY_GRAPH_REVISION_NAMESPACE.to_string(),
                manifest.revision.storage_key.clone(),
            )))
            .collect::<Vec<_>>();
        context.read_json_values(&dependency_addresses)?;
        let node_memberships = context.cached_json_docs::<MemoryGraphNodeMembership>(
            MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
        )?;
        let edge_memberships = context.cached_json_docs::<MemoryGraphEdgeMembership>(
            MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
        )?;
        let backlink_memberships = context.cached_json_docs::<MemoryGraphBacklinkMembership>(
            MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
        )?;
        context.read_json_values(
            &node_memberships
                .iter()
                .map(|membership| {
                    (
                        MEMORY_GRAPH_NODE_NAMESPACE.to_string(),
                        membership.document_key.clone(),
                    )
                })
                .chain(edge_memberships.iter().map(|membership| {
                    (
                        MEMORY_GRAPH_EDGE_NAMESPACE.to_string(),
                        membership.document_key.clone(),
                    )
                }))
                .chain(backlink_memberships.iter().map(|membership| {
                    (
                        MEMORY_GRAPH_BACKLINK_NAMESPACE.to_string(),
                        membership.document_key.clone(),
                    )
                }))
                .collect::<Vec<_>>(),
        )?;
        let mut proven_owner_refs = BTreeSet::new();
        for (facet_scope_id, owner_plane) in [
            (memory_space_id, GovernedMemoryOwnerPlane::LongTerm),
            (subject_id, GovernedMemoryOwnerPlane::EvidenceDocument),
        ] {
            let scoped_memberships = node_memberships
                .iter()
                .filter(|membership| membership.owner_ref.owner_plane == owner_plane)
                .collect::<Vec<_>>();
            if scoped_memberships.is_empty() {
                continue;
            }
            let facet_manifest_key = memory_facet_manifest_key(memory_space_id, facet_scope_id)
                .map_err(|error| {
                    Error::config("production_recall_materialize", error.to_string())
                })?;
            let facet_manifest = context.read_json::<MemoryFacetIndexManifest>(
                MEMORY_FACET_POSTING_NAMESPACE,
                &facet_manifest_key,
            )?;
            let Some(facet_manifest) = facet_manifest.filter(|manifest| {
                validate_memory_facet_manifest(memory_space_id, facet_scope_id, manifest).is_ok()
            }) else {
                continue;
            };
            let graph_owner_facet_keys = scoped_memberships
                .iter()
                .map(|membership| {
                    scoped_memory_facet_owner_storage_key(
                        memory_space_id,
                        facet_scope_id,
                        &membership.owner_ref,
                    )
                    .map(|key| (MEMORY_FACET_INDEX_NAMESPACE.to_string(), key))
                    .map_err(|error| {
                        Error::config("production_recall_materialize", error.to_string())
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            for ((_, _), value) in context.read_json_values_transient(&graph_owner_facet_keys)? {
                let Some(value) = value else { continue };
                let Ok(owner) = serde_json::from_value::<MemoryFacetIndexDoc>(value) else {
                    continue;
                };
                let Some(version) = facet_manifest
                    .owner_versions
                    .iter()
                    .find(|version| version.owner_ref == owner.owner_ref)
                else {
                    continue;
                };
                if owner.memory_space_id == memory_space_id
                    && owner
                        .subject_ids
                        .iter()
                        .any(|mounted| mounted == facet_scope_id)
                    && owner.status == MemoryFacetStatus::Active
                    && owner.owner_revision == version.owner_revision
                    && owner.facet_index_revision == version.facet_index_revision
                {
                    proven_owner_refs.insert(owner.owner_ref);
                }
            }
        }
        for membership in &node_memberships {
            if proven_owner_refs.contains(&membership.owner_ref) {
                self.materialize_recall_owner(context, &membership.owner_ref, runtime_budget)?;
            }
        }
        Ok(())
    }

    pub(super) fn materialize_recall_owner(
        &self,
        context: &mut RecallImmutableReadContext<'_>,
        owner_ref: &GovernedMemoryOwnerRef,
        runtime_budget: &RuntimeBudgetReport,
    ) -> Result<()> {
        match owner_ref.owner_plane {
            GovernedMemoryOwnerPlane::LongTerm => {
                let memory_space_id = self.config.memory_space_id.as_str();
                let governed_state_budget = runtime_budget.governed_state_budget;
                context.materialize_long_term_owner_closure(
                    memory_space_id,
                    memory_space_id,
                    owner_ref,
                    governed_state_budget.max_retained_long_term_revisions_per_owner,
                    governed_state_budget.max_validity_joins,
                )?;
            }
            GovernedMemoryOwnerPlane::EvidenceDocument => {
                let key = scoped_governed_evidence_document_key(
                    &self.config.memory_space_id,
                    &owner_ref.owner_id,
                )?;
                let Some(document) = context.read_json::<GovernedEvidenceDocument>(
                    GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                    &key,
                )?
                else {
                    return Ok(());
                };
                let source_ref = governed_evidence_source_ref_from_document(&document)?;
                context.read_json_value(
                    GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
                    &source_ref.physical_key,
                )?;
            }
            _ => {}
        }
        Ok(())
    }
}
