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
            self.materialize_long_term_governed_evidence_sources(
                context,
                &authority.runtime_budget,
            )?;
            let conversation_key = self.active_conversation_key_from_cache(None)?;
            return Ok(ProductionRecallReadViewMaterialization::Ready {
                read_view: context.take_materialized_view(),
                runtime_skill_materializer,
                conversation_key,
            });
        }
        if runtime_skill_deep_premise_sources_allowed(authority.profile_entry.profile)
            && runtime_skill_materializer.is_some()
        {
            context.materialize_runtime_skill_premise_evidence(
                memory_space_id,
                mounted_subject_id,
                self.config
                    .subject_registry
                    .active_ref(mounted_subject_id)?
                    .incarnation,
                governed_state_budget.max_premise_evidence_reads,
            )?;
        }

        use crate::runtime::recall_store::index::RecallIndexAddressKind::Blob;
        {
            let address = ArchiveRecallAddress::key(
                memory_space_id,
                mounted_subject_id,
                Blob,
                "memory",
                "MEMORY.md",
            )?;
            let _ = context.materialize_typed_index::<ArchiveRecallAddress>(&address)?;
        }
        context.materialize_daily_archive(memory_space_id, mounted_subject_id)?;
        let archive_limit = super::transcript_session::archive_chat_limit(
            authority
                .runtime_budget
                .transcript_governance_budget
                .query_budget()
                .result_page_size,
        );
        let source_scope = bm_core::memory::PrivateFactScope::resolve(
            &self.config.subject_registry,
            &self.config.scoped_runtime,
        )?;
        let mut conversations = context.materialize_archive_catalog(
            memory_space_id,
            &source_scope,
            channel_id,
            archive_limit,
        )?;
        let direct_conv_exists = conversations
            .iter()
            .any(|conv_key| conv_key.conversation_id == chat_id);
        let mut alias_override: Option<(u64, String)> = None;
        if !direct_conv_exists {
            for conv_key in &conversations {
                let meta_key = bm_core::memory::ConversationMeta::storage_key_for(
                    conv_key,
                    mounted_subject_id,
                );
                if let Some(meta) = context.read_json::<bm_core::memory::ConversationMeta>(
                    crate::storage::schema::CONVERSATION_META_NAMESPACE,
                    &meta_key,
                )? {
                    if meta.external_thread_id.as_deref() == Some(chat_id) {
                        let replace = match &alias_override {
                            None => true,
                            Some((ts, cid)) => {
                                meta.updated_at > *ts
                                    || (meta.updated_at == *ts && meta.key.conversation_id > *cid)
                            }
                        };
                        if replace {
                            alias_override = Some((meta.updated_at, meta.key.conversation_id));
                        }
                    }
                }
            }
        }
        let conversation_key =
            self.active_conversation_key_from_cache(alias_override.map(|(_, id)| id))?;
        let checkpoint_key = crate::runtime::transcript_store::keys::catalog_head_key(
            &conversation_key,
            mounted_subject_id,
        );
        let _ = context.read_json_value(
            crate::storage::schema::COMPACTION_CHECKPOINT_NAMESPACE,
            &checkpoint_key,
        )?;
        if !conversations.contains(&conversation_key) {
            conversations.push(conversation_key.clone());
        }
        for key in conversations {
            let _ = super::transcript_materialization::materialize_transcript_window(
                context,
                &key,
                &source_scope,
            )?;
        }

        let continuity_root =
            ContinuityCapsuleScopeIndex::key(memory_space_id, mounted_subject_id, "chat", chat_id)?;
        if let Some(index) =
            context.materialize_typed_index::<ContinuityCapsuleScopeIndex>(&continuity_root)?
        {
            validate_recall_index_entry_namespaces(&index, &["continuity_capsule"], &[])?;
            for entry in &index.entries {
                let capsule = context
                    .cached_json::<crate::runtime::scoped_adapters::capsule_store::StoredContinuityCapsule>(
                        &entry.namespace,
                        &entry.key,
                    )?
                    .ok_or_else(|| {
                        Error::config(
                            "production_recall_materialize",
                            "continuity capsule owner is missing",
                        )
                    })?;
                capsule.validate_key(&entry.key)?;
                capsule.validate_index_entry(&entry.key, &index, entry)?;
            }
        }

        let scoped_subject_prefix_owned =
            crate::runtime::transcript_store::keys::scoped_task_run_key(
                memory_space_id,
                mounted_subject_id,
                "",
            );
        let scoped_subject_prefix = scoped_subject_prefix_owned
            .rsplit_once("run")
            .map(|(head, _)| head)
            .unwrap_or("");
        let scoped_space_prefix = scoped_subject_prefix
            .split_once("__subject")
            .map(|(head, _)| format!("{head}__subject"))
            .unwrap_or_default();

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
                if !scoped_space_prefix.is_empty()
                    && entry.key.starts_with(&scoped_space_prefix)
                    && !entry.key.starts_with(scoped_subject_prefix)
                {
                    continue;
                }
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
                let expected_key = crate::runtime::transcript_store::keys::scoped_task_run_key(
                    memory_space_id,
                    mounted_subject_id,
                    &record.run.run_id,
                );
                if entry.key != expected_key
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
                if !scoped_space_prefix.is_empty()
                    && entry.key.starts_with(&scoped_space_prefix)
                    && !entry.key.starts_with(scoped_subject_prefix)
                {
                    continue;
                }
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
                let expected_key = crate::runtime::transcript_store::keys::scoped_task_learning_key(
                    memory_space_id,
                    mounted_subject_id,
                    &record.learning_id,
                );
                if entry.key != expected_key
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

        let long_term_join_cap = super::recall_capsule_helpers::facet_long_term_join_cap(
            authority
                .runtime_budget
                .governed_state_budget
                .max_validity_joins,
        );
        self.materialize_facet_recall_closure(
            context,
            query_facets,
            max_facet_owner_docs,
            long_term_join_cap,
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
        self.materialize_long_term_governed_evidence_sources(context, &authority.runtime_budget)?;
        Ok(ProductionRecallReadViewMaterialization::Ready {
            read_view: context.take_materialized_view(),
            runtime_skill_materializer,
            conversation_key,
        })
    }

    fn active_conversation_key_from_cache(
        &self,
        alias_conversation_id: Option<String>,
    ) -> Result<ConversationKey> {
        let last_conversation_id = self
            .last_conversation_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let conversation_id = last_conversation_id
            .or_else(|| self.config.scope.conversation_id.clone())
            .or(alias_conversation_id)
            .unwrap_or_else(|| self.config.scope.chat_id.clone());
        ConversationKey::new(
            self.config.memory_space_id.clone(),
            self.config.scope.channel.clone(),
            conversation_id,
        )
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
        let heads = context
            .cached_json_docs::<LongTermMemoryHeadManifest>(
                crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
            )?
            .into_iter()
            .filter(|head| {
                !context.has_materialized_long_term_owner(&head.owner_ref)
                    && !context.is_materialized_long_term_dependency_head(&head.owner_ref)
            })
            .collect::<Vec<_>>();
        if context
            .materialized_long_term_owner_count()
            .saturating_add(heads.len())
            > budget.max_validity_joins
        {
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
        use crate::runtime::perception_store::{
            perception_episode_storage_key, PERCEPTION_EPISODE_NAMESPACE,
            PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
        };
        let materials = context.cached_json_docs::<LongTermMemoryVersionMaterial>(
            crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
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

    pub(super) fn materialize_long_term_governed_evidence_sources(
        &self,
        context: &mut RecallImmutableReadContext<'_>,
        _runtime_budget: &RuntimeBudgetReport,
    ) -> Result<()> {
        let has_evidence_refs = context
            .cached_json_docs::<LongTermMemoryVersionMaterial>(
                crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
            )?
            .iter()
            .any(|material| !material.governed_evidence_refs.is_empty());
        if !has_evidence_refs {
            return Ok(());
        }
        let scope_ids = self.governed_evidence_facet_scope_ids();
        if scope_ids.is_empty() {
            return Ok(());
        }
        let mut addresses = Vec::with_capacity(scope_ids.len());
        for subject_id in scope_ids {
            addresses.push((
                crate::runtime::recall_store::evidence_manifest::GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE
                    .to_string(),
                governed_evidence_source_claim_manifest_key(
                    &self.config.memory_space_id,
                    &subject_id,
                )?,
            ));
        }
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
        let long_term_join_cap =
            super::recall_capsule_helpers::projection_subject_long_term_join_cap(
                runtime_budget.governed_state_budget.max_validity_joins,
            );
        self.materialize_facet_recall_closure(
            context,
            &facets,
            max_owner_docs,
            long_term_join_cap,
            runtime_budget,
        )
    }

    pub(super) fn materialize_facet_recall_closure(
        &self,
        context: &mut RecallImmutableReadContext<'_>,
        query_facets: &[QueryFacet],
        max_owner_docs: usize,
        long_term_join_cap: usize,
        runtime_budget: &RuntimeBudgetReport,
    ) -> Result<()> {
        if query_facets.is_empty() {
            return Ok(());
        }
        let mut consumed_owner_count = self.materialize_facet_recall_scope(
            context,
            query_facets,
            self.config.memory_space_id.as_str(),
            GovernedMemoryOwnerPlane::LongTerm,
            max_owner_docs,
            long_term_join_cap,
            runtime_budget,
        )?;
        for scope_id in self.governed_evidence_facet_scope_ids() {
            consumed_owner_count =
                consumed_owner_count.saturating_add(self.materialize_facet_recall_scope(
                    context,
                    query_facets,
                    &scope_id,
                    GovernedMemoryOwnerPlane::EvidenceDocument,
                    max_owner_docs.saturating_sub(consumed_owner_count),
                    long_term_join_cap,
                    runtime_budget,
                )?);
        }
        Ok(())
    }

    pub(super) fn materialize_facet_recall_scope(
        &self,
        context: &mut RecallImmutableReadContext<'_>,
        query_facets: &[QueryFacet],
        facet_scope_id: &str,
        owner_plane: GovernedMemoryOwnerPlane,
        max_owner_docs: usize,
        long_term_join_cap: usize,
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
        let Ok(verified_manifest) =
            verify_memory_facet_manifest(memory_space_id, facet_scope_id, &manifest)
        else {
            return Ok(0);
        };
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
        let mut owner_scores = BTreeMap::<GovernedMemoryOwnerRef, (u32, u32)>::new();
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
            if validate_memory_facet_posting_with_verified_manifest(verified_manifest, &posting)
                .is_err()
            {
                posting_chain_valid = false;
                continue;
            }
            if posting.posting_key != posting_key {
                posting_chain_valid = false;
                continue;
            }
            let posting_len = posting.owner_versions.len();
            for owner in posting.owner_versions {
                if owner.owner_ref.owner_plane == owner_plane {
                    super::recall_capsule_helpers::record_facet_posting_owner_score(
                        &mut owner_scores,
                        owner.owner_ref,
                        posting_len,
                    );
                }
            }
        }
        if !posting_chain_valid {
            return Ok(0);
        }
        let ranked_owners = super::recall_capsule_helpers::rank_facet_owner_keys(owner_scores);
        let selected_owners = if owner_plane == GovernedMemoryOwnerPlane::LongTerm {
            let max_joins =
                long_term_join_cap.min(runtime_budget.governed_state_budget.max_validity_joins);
            let mut remaining_new_joins =
                max_joins.saturating_sub(context.materialized_long_term_owner_count());
            let mut selected = Vec::with_capacity(ranked_owners.len().min(max_joins));
            for owner_ref in ranked_owners {
                if context.has_materialized_long_term_owner(&owner_ref) {
                    selected.push(owner_ref);
                } else if remaining_new_joins > 0 {
                    remaining_new_joins -= 1;
                    selected.push(owner_ref);
                }
            }
            selected
        } else {
            ranked_owners
        };
        if selected_owners.len() > max_owner_docs {
            return Ok(0);
        }
        let owner_keys = selected_owners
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
        for owner_ref in &selected_owners {
            if owner_ref.owner_plane == GovernedMemoryOwnerPlane::LongTerm
                && context.has_materialized_long_term_owner(owner_ref)
            {
                continue;
            }
            self.materialize_recall_owner(context, owner_ref, runtime_budget)?;
        }
        if owner_plane == GovernedMemoryOwnerPlane::LongTerm {
            context.extend_facet_ranked_long_term_owners(&selected_owners);
        }
        Ok(selected_owners.len())
    }

    pub(super) fn materialize_graph_recall_closure(
        &self,
        context: &mut RecallImmutableReadContext<'_>,
        runtime_budget: &RuntimeBudgetReport,
    ) -> Result<()> {
        let memory_space_id = self.config.memory_space_id.as_str();
        let subject_id = self.config.scoped_runtime.mounted_subject_id.trim();
        let mut selected_index_keys = context
            .cached_json_docs::<MemoryFacetIndexDoc>(MEMORY_FACET_INDEX_NAMESPACE)?
            .into_iter()
            .map(|doc| {
                memory_graph_recall_index_key(
                    memory_space_id,
                    subject_id,
                    &governed_memory_recall_candidate_id(&doc.owner_ref),
                )
            })
            .collect::<BTreeSet<_>>();
        for owner_ref in context.materialized_long_term_owner_refs() {
            selected_index_keys.insert(memory_graph_recall_index_key(
                memory_space_id,
                subject_id,
                &governed_memory_recall_candidate_id(&owner_ref),
            ));
        }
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
        let selected_index_refs = manifest
            .recall_indexes
            .iter()
            .filter(|dependency| selected_index_keys.contains(&dependency.storage_key))
            .cloned()
            .collect::<Vec<_>>();
        let mut revision_and_index_addresses = Vec::with_capacity(selected_index_refs.len() + 1);
        revision_and_index_addresses.push((
            MEMORY_GRAPH_REVISION_NAMESPACE.to_string(),
            manifest.revision.storage_key.clone(),
        ));
        revision_and_index_addresses.extend(selected_index_refs.iter().map(|dependency| {
            (
                MEMORY_GRAPH_INDEX_NAMESPACE.to_string(),
                dependency.storage_key.clone(),
            )
        }));
        context.read_json_values(&revision_and_index_addresses)?;
        if selected_index_refs.is_empty() {
            return Ok(());
        }
        let mut loaded_index_pairs = selected_index_refs
            .iter()
            .filter_map(|dependency| {
                context
                    .read_json::<MemoryGraphRecallIndexDoc>(
                        MEMORY_GRAPH_INDEX_NAMESPACE,
                        &dependency.storage_key,
                    )
                    .map(|opt| opt.map(|index| (dependency, index)))
                    .transpose()
            })
            .collect::<Result<Vec<_>>>()?;
        let full_closure = selected_index_refs.len() == manifest.recall_indexes.len();
        let mut node_membership_keys = BTreeSet::new();
        let mut edge_membership_keys = BTreeSet::new();
        let mut backlink_membership_keys = BTreeSet::new();
        if full_closure {
            node_membership_keys.extend(
                manifest
                    .node_memberships
                    .iter()
                    .map(|dependency| dependency.storage_key.clone()),
            );
            edge_membership_keys.extend(
                manifest
                    .edge_memberships
                    .iter()
                    .map(|dependency| dependency.storage_key.clone()),
            );
            backlink_membership_keys.extend(
                manifest
                    .backlink_memberships
                    .iter()
                    .map(|dependency| dependency.storage_key.clone()),
            );
        } else {
            for (_, index) in &loaded_index_pairs {
                node_membership_keys.extend(
                    index
                        .node_memberships
                        .iter()
                        .map(|dependency| dependency.storage_key.clone()),
                );
                edge_membership_keys.extend(
                    index
                        .edge_memberships
                        .iter()
                        .map(|dependency| dependency.storage_key.clone()),
                );
                backlink_membership_keys.extend(
                    index
                        .backlink_memberships
                        .iter()
                        .map(|dependency| dependency.storage_key.clone()),
                );
            }
        }
        let membership_addresses = node_membership_keys
            .iter()
            .map(|key| {
                (
                    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE.to_string(),
                    key.clone(),
                )
            })
            .chain(edge_membership_keys.iter().map(|key| {
                (
                    MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE.to_string(),
                    key.clone(),
                )
            }))
            .chain(backlink_membership_keys.iter().map(|key| {
                (
                    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE.to_string(),
                    key.clone(),
                )
            }))
            .collect::<Vec<_>>();
        context.read_json_values(&membership_addresses)?;
        let node_memberships = node_membership_keys
            .iter()
            .filter_map(|key| {
                context
                    .read_json::<MemoryGraphNodeMembership>(
                        MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
                        key,
                    )
                    .transpose()
            })
            .collect::<Result<Vec<_>>>()?;
        let edge_memberships = edge_membership_keys
            .iter()
            .filter_map(|key| {
                context
                    .read_json::<MemoryGraphEdgeMembership>(
                        MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
                        key,
                    )
                    .transpose()
            })
            .collect::<Result<Vec<_>>>()?;
        let backlink_memberships = backlink_membership_keys
            .iter()
            .filter_map(|key| {
                context
                    .read_json::<MemoryGraphBacklinkMembership>(
                        MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
                        key,
                    )
                    .transpose()
            })
            .collect::<Result<Vec<_>>>()?;
        let selected_node_membership_keys = loaded_index_pairs
            .iter()
            .flat_map(|(_, index)| {
                index
                    .node_memberships
                    .iter()
                    .map(|dependency| dependency.storage_key.clone())
            })
            .collect::<BTreeSet<_>>();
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
        let _ = subject_id;
        let mut scope_lanes = vec![(
            memory_space_id.to_string(),
            GovernedMemoryOwnerPlane::LongTerm,
        )];
        for evidence_scope_id in self.governed_evidence_facet_scope_ids() {
            scope_lanes.push((
                evidence_scope_id,
                GovernedMemoryOwnerPlane::EvidenceDocument,
            ));
        }
        let mut proven_owner_refs = BTreeSet::new();
        for (facet_scope_id, owner_plane) in scope_lanes {
            let scoped_memberships = node_memberships
                .iter()
                .filter(|membership| membership.owner_ref.owner_plane == owner_plane)
                .collect::<Vec<_>>();
            if scoped_memberships.is_empty() {
                continue;
            }
            let facet_manifest_key = memory_facet_manifest_key(memory_space_id, &facet_scope_id)
                .map_err(|error| {
                    Error::config("production_recall_materialize", error.to_string())
                })?;
            let facet_manifest = context.read_json::<MemoryFacetIndexManifest>(
                MEMORY_FACET_POSTING_NAMESPACE,
                &facet_manifest_key,
            )?;
            let Some(facet_manifest) = facet_manifest.filter(|manifest| {
                validate_memory_facet_manifest(memory_space_id, &facet_scope_id, manifest).is_ok()
            }) else {
                continue;
            };
            let graph_owner_facet_keys = scoped_memberships
                .iter()
                .map(|membership| {
                    scoped_memory_facet_owner_storage_key(
                        memory_space_id,
                        &facet_scope_id,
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
                    .binary_search_by(|version| version.owner_ref.cmp(&owner.owner_ref))
                    .ok()
                    .map(|index| &facet_manifest.owner_versions[index])
                else {
                    continue;
                };
                if owner.memory_space_id == memory_space_id
                    && owner
                        .subject_ids
                        .iter()
                        .any(|mounted| mounted == &facet_scope_id)
                    && owner.status == MemoryFacetStatus::Active
                    && owner.owner_revision == version.owner_revision
                    && owner.facet_index_revision == version.facet_index_revision
                {
                    proven_owner_refs.insert(owner.owner_ref);
                }
            }
        }
        let max_joins = runtime_budget.governed_state_budget.max_validity_joins;
        let node_membership_map = node_memberships
            .iter()
            .map(|membership| (membership.membership_key.as_str(), membership))
            .collect::<BTreeMap<_, _>>();
        let edge_membership_keys_loaded = edge_memberships
            .iter()
            .map(|membership| membership.membership_key.as_str())
            .collect::<BTreeSet<_>>();
        let backlink_membership_keys_loaded = backlink_memberships
            .iter()
            .map(|membership| membership.membership_key.as_str())
            .collect::<BTreeSet<_>>();
        let mut rank_by_index_key = BTreeMap::new();
        for (rank, owner_ref) in context.facet_ranked_long_term_owners().iter().enumerate() {
            let key = memory_graph_recall_index_key(
                memory_space_id,
                subject_id,
                &governed_memory_recall_candidate_id(owner_ref),
            );
            rank_by_index_key.entry(key).or_insert(rank);
        }
        loaded_index_pairs.sort_by(|(left_dep, _), (right_dep, _)| {
            let left_rank = rank_by_index_key
                .get(&left_dep.storage_key)
                .copied()
                .unwrap_or(usize::MAX);
            let right_rank = rank_by_index_key
                .get(&right_dep.storage_key)
                .copied()
                .unwrap_or(usize::MAX);
            left_rank
                .cmp(&right_rank)
                .then_with(|| left_dep.storage_key.cmp(&right_dep.storage_key))
        });
        for (dependency, index) in &loaded_index_pairs {
            let mut index_memberships = Vec::new();
            let mut needed_new_long_term_owners = BTreeSet::new();
            let mut all_nodes_proven = true;
            for node_dep in &index.node_memberships {
                let Some(membership) = node_membership_map.get(node_dep.storage_key.as_str())
                else {
                    all_nodes_proven = false;
                    continue;
                };
                if !proven_owner_refs.contains(&membership.owner_ref)
                    || !selected_node_membership_keys.contains(&membership.membership_key)
                {
                    all_nodes_proven = false;
                    continue;
                }
                index_memberships.push(*membership);
                if membership.owner_ref.owner_plane == GovernedMemoryOwnerPlane::LongTerm
                    && !context.has_materialized_long_term_owner(&membership.owner_ref)
                {
                    needed_new_long_term_owners.insert(membership.owner_ref.clone());
                }
            }
            let index_intact = all_nodes_proven
                && index.index_key == dependency.storage_key
                && index.dependency_digest == dependency.dependency_digest
                && memory_graph_recall_index_digest(index) == index.dependency_digest
                && index.edge_memberships.iter().all(|edge_dep| {
                    edge_membership_keys_loaded.contains(edge_dep.storage_key.as_str())
                })
                && index.backlink_memberships.iter().all(|backlink_dep| {
                    backlink_membership_keys_loaded.contains(backlink_dep.storage_key.as_str())
                });
            let remaining = max_joins.saturating_sub(context.materialized_long_term_owner_count());
            if index_intact && needed_new_long_term_owners.len() > remaining {
                context.defer_graph_index_key(dependency.storage_key.clone());
                continue;
            }
            for membership in index_memberships {
                if membership.owner_ref.owner_plane == GovernedMemoryOwnerPlane::LongTerm
                    && (context.has_materialized_long_term_owner(&membership.owner_ref)
                        || context.materialized_long_term_owner_count() >= max_joins)
                {
                    continue;
                }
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
