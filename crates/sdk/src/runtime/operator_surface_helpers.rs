#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

impl MemoryRuntime {
    pub(super) fn commit_runtime_skill_revision(
        &self,
        operation: &'static str,
        next: &RuntimeSkillOwnerRecord,
    ) -> Result<()> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        let plan = self.plan_runtime_skill_owner_records(&next.owning_scope, vec![next.clone()])?;
        self.commit_memory_mutation_batch_in_scope(
            operation,
            plan,
            self.runtime_skill_transaction_scope(&next.owning_scope)?,
            |store, batch, conditions, budget, now| {
                // A worker may advance the previous reconciliation while the operator
                // edits. Derive the replacement job under the same writer as its CAS.
                store.with_atomic_write(operation, |writer| {
                    writer.commit_governed_memory_transaction_with_runtime_budget_at(
                        batch, conditions, budget, now,
                    )
                })
            },
        )?;
        Ok(())
    }
}

pub(super) fn plan_runtime_skill_owner_upserts(
    store_platform: &StorePlatform,
    memory_space_id: &str,
    owning_scope: &RuntimeSkillOwningScope,
    records: Vec<RuntimeSkillOwnerRecord>,
    max_owners_per_scope: usize,
    max_lineage_depth: usize,
) -> Result<MemoryStoreMutationPlan> {
    if records.is_empty() {
        return Ok(MemoryStoreMutationPlan::default());
    }
    if max_lineage_depth == 0 {
        return Err(Error::config(
            "runtime_skill_owner_plan",
            "pinned lineage budget must be positive",
        ));
    }
    let snapshot = read_runtime_skill_scope_snapshot(
        store_platform,
        memory_space_id,
        owning_scope,
        max_owners_per_scope,
    )?;

    let mut current = snapshot
        .records
        .into_iter()
        .map(|record| (record.owner_ref.clone(), record))
        .collect::<BTreeMap<_, _>>();
    let mut plan = MemoryStoreMutationPlan::default();
    for (key, value) in &snapshot.owner_values {
        plan.preconditions.push(json_precondition(
            crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE,
            key,
            Some(value.clone()),
        ));
    }
    for incoming in records {
        let record = match current.get(&incoming.owner_ref) {
            Some(previous) if incoming.owner_revision == 1 => {
                if incoming.memory_space_id != previous.memory_space_id
                    || incoming.owning_scope != previous.owning_scope
                    || incoming.creation_ref != previous.creation_ref
                    || incoming.intrinsic_contract != previous.intrinsic_contract
                    || incoming.privacy_class != previous.privacy_class
                {
                    return Err(Error::config(
                        "runtime_skill_owner_plan",
                        "runtime skill creation authority cannot revise immutable owner fields",
                    ));
                }
                if incoming.procedural_content == previous.procedural_content {
                    continue;
                }
                previous.revise_procedural_content(
                    incoming.procedural_content,
                    incoming.lifecycle.updated_at,
                )?
            }
            _ => incoming,
        };
        if record.memory_space_id != memory_space_id
            || &record.owning_scope != owning_scope
            || !record.validate_contract().accepted
        {
            return Err(Error::config(
                "runtime_skill_owner_plan",
                "runtime skill record scope or contract is invalid",
            ));
        }
        match current.get(&record.owner_ref) {
            Some(previous) => {
                if previous.owner_revision.checked_add(1) != Some(record.owner_revision)
                    || record.lifecycle.lineage.predecessor.as_ref()
                        != Some(&RuntimeSkillOwnerBinding::from_record(previous)?)
                    || record.owner_revision as usize > max_lineage_depth
                {
                    return Err(Error::config(
                        "runtime_skill_owner_plan",
                        "runtime skill advance violates exact predecessor or lineage budget",
                    ));
                }
                plan.preconditions.push(json_precondition(
                    crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE,
                    &record.physical_key,
                    snapshot.owner_values.get(&record.physical_key).cloned(),
                ));
            }
            None => {
                if record.owner_revision != 1 || record.lifecycle.lineage.predecessor.is_some() {
                    return Err(Error::config(
                        "runtime_skill_owner_plan",
                        "runtime skill create must be revision one without a predecessor",
                    ));
                }
                plan.preconditions.push(json_precondition(
                    crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE,
                    &record.physical_key,
                    None,
                ));
            }
        }
        plan.mutations.push(planned_json_put(
            crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE,
            record.physical_key.clone(),
            record.owner_ref.owner_id.clone(),
            &record,
            MemoryStoreEventKind::MemoryWrite,
        )?);
        current.insert(record.owner_ref.clone(), record);
    }
    if plan.mutations.is_empty() {
        return Ok(MemoryStoreMutationPlan::default());
    }
    let next_bindings = current
        .values()
        .map(RuntimeSkillOwnerBinding::from_record)
        .collect::<Result<Vec<_>>>()?;
    let next_manifest = RuntimeSkillScopeManifest::build(
        snapshot
            .manifest
            .as_ref()
            .map(|manifest| {
                checked_next_persisted_revision(manifest.revision, "runtime_skill_scope_manifest")
            })
            .transpose()?
            .unwrap_or(1),
        memory_space_id,
        owning_scope.clone(),
        next_bindings,
        max_owners_per_scope,
    )?;
    plan.preconditions.push(json_precondition(
        crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
        &snapshot.manifest_key,
        snapshot.manifest_value,
    ));
    plan.mutations.push(planned_json_put(
        crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
        snapshot.manifest_key,
        format!("{memory_space_id}:{owning_scope:?}"),
        &next_manifest,
        MemoryStoreEventKind::MemoryWrite,
    )?);
    let mut normalized = Vec::new();
    merge_json_preconditions(&mut normalized, plan.preconditions)?;
    plan.preconditions = normalized;
    Ok(plan)
}

#[cfg(feature = "nonproduction-replay-harness")]
pub(super) fn runtime_skill_owner_mutation_count(plan: &MemoryStoreMutationPlan) -> usize {
    plan.mutations
        .iter()
        .filter(|mutation| {
            matches!(
                mutation,
                StoreMutation::PutJson { namespace, .. }
                    if namespace == crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE
            )
        })
        .count()
}

#[cfg(feature = "nonproduction-replay-harness")]
pub(super) fn runtime_skill_owner_record_from_governed_write(
    write: &RuntimeSkillWrite,
    memory_space_id: &str,
    owning_scope: RuntimeSkillOwningScope,
    creation_ref: RuntimeSkillCreationRef,
    privacy_class: MemoryPrivacyClass,
) -> Result<RuntimeSkillOwnerRecord> {
    let (evidence_kind, evidence_safe_ref, evidence_digest) = match &creation_ref {
        RuntimeSkillCreationRef::AgentToolExperiencePromotion { .. } => {
            return Err(Error::config(
                "runtime_skill_owner_plan",
                "AgentTool promotion must be planned from exact durable procedural sources",
            ));
        }
        RuntimeSkillCreationRef::GovernedCandidate {
            candidate_id,
            candidate_digest,
        } => (
            RuntimeSkillEvidenceKind::GovernedEvidence,
            candidate_id.clone(),
            candidate_digest.clone(),
        ),
        RuntimeSkillCreationRef::TaskLearningPromotion {
            learning_id,
            learning_digest,
        } => (
            RuntimeSkillEvidenceKind::TaskLearning,
            learning_id.clone(),
            learning_digest.clone(),
        ),
        RuntimeSkillCreationRef::ReplayPromotion {
            candidate_ref,
            verification_receipt_digest,
        } => (
            RuntimeSkillEvidenceKind::GovernedEvidence,
            candidate_ref.clone(),
            verification_receipt_digest.clone(),
        ),
        RuntimeSkillCreationRef::GovernedUsageFeedback {
            feedback_ref,
            observation_digest,
            ..
        } => (
            RuntimeSkillEvidenceKind::GovernedEvidence,
            feedback_ref.clone(),
            observation_digest.clone(),
        ),
    };
    let observed_at = write.observed_at.max(1);
    let intrinsic_contract = RuntimeSkillIntrinsicContract {
        schema_version: RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION,
        applicability: RuntimeSkillApplicability::Global,
        triggers: vec![RuntimeSkillTrigger {
            kind: RuntimeSkillTriggerKind::QueryIntent,
            canonical_ref: evidence_safe_ref.clone(),
        }],
        constraints: Vec::new(),
        premises: Vec::new(),
        failure_modes: vec![
            RuntimeSkillFailureMode::ExecutionFailed,
            RuntimeSkillFailureMode::OutputRejected,
        ],
        evidence_bindings: vec![RuntimeSkillEvidenceBinding {
            kind: evidence_kind,
            safe_ref: evidence_safe_ref,
            source_digest: evidence_digest,
        }],
        projection_policy: RuntimeSkillProjectionPolicy {
            privacy_class,
            model_projection_allowed: privacy_class.projection_content_allowed(),
            require_all_mandatory_premises: true,
        },
        capability_affinities: vec![
            bm_core::skills::RuntimeSkillCapabilityAffinity::ProceduralRecall,
        ],
    };
    RuntimeSkillOwnerRecord::build(
        memory_space_id,
        owning_scope,
        creation_ref,
        1,
        intrinsic_contract,
        RuntimeSkillProceduralContent {
            title: write.title.trim().to_string(),
            topic: write.topic.trim().to_string(),
            summary: write.summary.trim().to_string(),
            procedure: write.content.trim().to_string(),
        },
        RuntimeSkillLifecycle::created(observed_at)?,
        privacy_class,
    )
}

pub(super) fn plan_control_writes(
    base: &dyn LongTermMemoryControlReadStore,
    memory_space_id: &str,
    writes: Vec<LongTermMemoryControlWrite>,
) -> Result<MemoryStoreMutationPlan> {
    let mut plan = MemoryStoreMutationPlan::default();
    for write in writes {
        let (namespace, logical_id, previous, mutation) = match write {
            LongTermMemoryControlWrite::PutRevisionIntent(_) => {
                return Err(Error::config(
                    "long_term_control_plan",
                    "typed control revision intent must be bound by the version-owner planner",
                ));
            }
            LongTermMemoryControlWrite::PutTombstone(tombstone) => {
                let id = tombstone.record_id.clone();
                let previous = base
                    .get_long_term_control_tombstone(&id)?
                    .map(serde_json::to_value)
                    .transpose()
                    .map_err(|error| Error::config("long_term_control_plan", error.to_string()))?;
                let key = scoped_long_term_control_storage_key(
                    memory_space_id,
                    LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
                    &id,
                )?;
                let mutation = planned_json_put(
                    LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
                    key,
                    id.clone(),
                    &tombstone,
                    MemoryStoreEventKind::MemoryDelete,
                )?;
                (
                    LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
                    id,
                    previous,
                    mutation,
                )
            }
            LongTermMemoryControlWrite::PutGovernancePolicy(policy) => {
                let id = policy.policy_id.clone();
                let previous = base
                    .list_long_term_governance_policies(usize::MAX)?
                    .into_iter()
                    .find(|item| item.policy_id == id)
                    .map(serde_json::to_value)
                    .transpose()
                    .map_err(|error| Error::config("long_term_control_plan", error.to_string()))?;
                let key = scoped_long_term_control_storage_key(
                    memory_space_id,
                    LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
                    &id,
                )?;
                let mutation = planned_json_put(
                    LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
                    key,
                    id.clone(),
                    &policy,
                    MemoryStoreEventKind::MemoryPolicy,
                )?;
                (
                    LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
                    id,
                    previous,
                    mutation,
                )
            }
            LongTermMemoryControlWrite::DeleteGovernancePolicy { policy_id, .. } => {
                let previous = base
                    .list_long_term_governance_policies(usize::MAX)?
                    .into_iter()
                    .find(|item| item.policy_id == policy_id)
                    .map(serde_json::to_value)
                    .transpose()
                    .map_err(|error| Error::config("long_term_control_plan", error.to_string()))?;
                let key = scoped_long_term_control_storage_key(
                    memory_space_id,
                    LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
                    &policy_id,
                )?;
                let mutation = StoreMutation::DeleteJson {
                    namespace: LONG_TERM_GOVERNANCE_POLICY_NAMESPACE.to_string(),
                    key,
                    event_kind: MemoryStoreEventKind::MemoryPolicy,
                    plane: LONG_TERM_GOVERNANCE_POLICY_NAMESPACE.to_string(),
                    record_key: policy_id.clone(),
                };
                (
                    LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
                    policy_id,
                    previous,
                    mutation,
                )
            }
            LongTermMemoryControlWrite::AppendAudit(audit) => {
                let id = audit.event_id.clone();
                let previous = base
                    .list_long_term_control_audit(usize::MAX)?
                    .into_iter()
                    .find(|item| item.event_id == id)
                    .map(serde_json::to_value)
                    .transpose()
                    .map_err(|error| Error::config("long_term_control_plan", error.to_string()))?;
                let key = scoped_long_term_control_storage_key(
                    memory_space_id,
                    LONG_TERM_CONTROL_AUDIT_NAMESPACE,
                    &id,
                )?;
                let mutation = planned_json_put(
                    LONG_TERM_CONTROL_AUDIT_NAMESPACE,
                    key,
                    id.clone(),
                    &audit,
                    MemoryStoreEventKind::MemoryControl,
                )?;
                (LONG_TERM_CONTROL_AUDIT_NAMESPACE, id, previous, mutation)
            }
        };
        let key = scoped_long_term_control_storage_key(memory_space_id, namespace, &logical_id)?;
        plan.preconditions
            .push(json_precondition(namespace, &key, previous));
        plan.mutations.push(mutation);
    }
    let mut normalized = Vec::new();
    merge_json_preconditions(&mut normalized, plan.preconditions)?;
    plan.preconditions = normalized;
    Ok(plan)
}

pub(super) fn private_garden_doc_record(doc: &PrivateGardenDoc) -> PrivateGardenDocRecord {
    PrivateGardenDocRecord {
        path: doc.path.clone(),
        updated_at: doc.updated_at,
        revision: doc.revision,
        bytes: doc.content.len(),
        preview: doc.content.chars().take(160).collect(),
    }
}

pub(super) fn planned_json_put<T: serde::Serialize>(
    namespace: &str,
    key: String,
    record_key: String,
    value: &T,
    event_kind: MemoryStoreEventKind,
) -> Result<StoreMutation> {
    Ok(StoreMutation::PutJson {
        namespace: namespace.to_string(),
        key: key.clone(),
        value: serde_json::to_value(value)
            .map_err(|error| Error::config("long_term_control_plan", error.to_string()))?,
        event_kind,
        plane: namespace.to_string(),
        record_key,
    })
}

pub(super) fn long_term_extraction_state_mutation(
    chat_id: &str,
    previous: Option<&LongTermMemoryExtractionState>,
    next: &LongTermMemoryExtractionState,
) -> Result<Option<StoreMutation>> {
    if previous == Some(next) {
        return Ok(None);
    }
    if next == &LongTermMemoryExtractionState::default() {
        return Ok(Some(StoreMutation::DeleteJson {
            namespace: "long_term_extraction_state".to_string(),
            key: chat_id.to_string(),
            event_kind: MemoryStoreEventKind::MemoryDelete,
            plane: "long_term_extraction_state".to_string(),
            record_key: chat_id.to_string(),
        }));
    }
    Ok(Some(StoreMutation::PutJson {
        namespace: "long_term_extraction_state".to_string(),
        key: chat_id.to_string(),
        value: serde_json::to_value(next)
            .map_err(|error| Error::config("long_term_extraction_state", error.to_string()))?,
        event_kind: MemoryStoreEventKind::MemoryWrite,
        plane: "long_term_extraction_state".to_string(),
        record_key: chat_id.to_string(),
    }))
}

pub(super) fn deterministic_transaction_suffix(
    operation: &str,
    transaction_timestamp: u64,
    mutation_count: usize,
) -> String {
    let mut hasher =
        bm_core::compact_runtime::digest::DeterministicSha256::with_domain("memory_write_txn_v1");
    hasher.write_str(operation);
    hasher.write_u64(transaction_timestamp);
    hasher.write_usize(mutation_count);
    hasher.finish_hex32()
}

pub(super) fn deterministic_evidence_backlink_fingerprint(
    canonical_evidence_group: &str,
) -> String {
    let mut hasher = bm_core::compact_runtime::digest::DeterministicSha256::with_domain(
        "governed_evidence_document_backlink_v1",
    );
    hasher.write_str(canonical_evidence_group);
    hasher.finish_hex32()
}

pub(super) fn candidate_transcript_evidence_refs(
    candidate: &MemoryWriteCandidate,
    subject_id: &str,
) -> Vec<TranscriptEvidenceRef> {
    transcript_evidence_refs_from_display_citations(
        &candidate.evidence_refs,
        subject_id,
        Some(candidate.authority),
    )
}

pub(super) fn transcript_evidence_refs_from_display_citations(
    citations: &[String],
    subject_id: &str,
    authority: Option<MemoryEvidenceAuthority>,
) -> Vec<TranscriptEvidenceRef> {
    let mut sources = Vec::new();
    for value in citations {
        let Some(mut source) = TranscriptEvidenceRef::parse_display_citation(value) else {
            continue;
        };
        if source.subject_id.is_none() {
            source.subject_id = Some(subject_id.to_string());
        }
        if source.authority.is_none() {
            source.authority = authority;
        }
        if !sources.iter().any(|existing| existing == &source) {
            sources.push(source);
        }
    }
    sources
}

pub(super) fn runtime_skill_record_for_locator<'a>(
    snapshot: &'a RuntimeSkillScopeSnapshot,
    locator: &RuntimeSkillOwnerLocator,
    stage: &'static str,
) -> Result<&'a RuntimeSkillOwnerRecord> {
    find_runtime_skill_record_for_locator(&snapshot.records, locator, stage)
}

pub(super) fn find_runtime_skill_record_for_locator<'a>(
    records: &'a [RuntimeSkillOwnerRecord],
    locator: &RuntimeSkillOwnerLocator,
    stage: &'static str,
) -> Result<&'a RuntimeSkillOwnerRecord> {
    if let Some(record) = records.iter().find(|record| {
        record.owner_ref.owner_id == locator.owner_id()
            && record.owner_revision == locator.owner_revision()
            && &record.owning_scope == locator.owning_scope()
    }) {
        return Ok(record);
    }
    if records.iter().any(|record| {
        record.owner_ref.owner_id == locator.owner_id()
            && &record.owning_scope == locator.owning_scope()
    }) {
        return Err(Error::conflict(
            stage,
            "runtime skill owner locator is stale",
        ));
    }
    Err(Error::not_found(
        stage,
        "runtime skill owner locator does not exist",
    ))
}

pub(super) fn runtime_skill_summary(record: &RuntimeSkillOwnerRecord) -> RuntimeSkillSummary {
    RuntimeSkillSummary {
        locator: RuntimeSkillOwnerLocator::from_record(record),
        owner_id: record.owner_ref.owner_id.clone(),
        title: record.procedural_content.title.clone(),
        topic: record.procedural_content.topic.clone(),
        status: format!("{:?}", record.lifecycle.state).to_ascii_lowercase(),
        enabled: record.lifecycle.availability == RuntimeSkillAvailability::Enabled,
        quality_score: None,
        use_count: record.lifecycle.usage_outcome.observation_count,
        validated_success_count: record.lifecycle.usage_outcome.succeeded_count,
        mismatch_count: record.lifecycle.usage_outcome.mismatch_count,
        revision_pending: false,
        updated_at: record.lifecycle.updated_at,
        last_used_at: record.lifecycle.usage_outcome.last_outcome_at,
    }
}

pub(super) fn runtime_skill_last_outcome_note(record: &RuntimeSkillOwnerRecord) -> String {
    match record.lifecycle.usage_outcome.last_outcome {
        Some(outcome) => format!(
            "{outcome:?}@{}",
            record
                .lifecycle
                .usage_outcome
                .last_outcome_at
                .unwrap_or_default()
        ),
        None => "no_usage_outcome".to_string(),
    }
}

pub(super) fn skill_matches_query(
    summary: &RuntimeSkillSummary,
    summary_text: Option<&str>,
    procedure_text: Option<&str>,
    query: Option<&str>,
) -> bool {
    let Some(query) = query else {
        return true;
    };
    let mut haystack = String::new();
    haystack.push_str(&summary.owner_id);
    haystack.push('\n');
    haystack.push_str(&summary.title);
    haystack.push('\n');
    haystack.push_str(&summary.topic);
    if let Some(value) = summary_text {
        haystack.push('\n');
        haystack.push_str(value);
    }
    if let Some(value) = procedure_text {
        haystack.push('\n');
        haystack.push_str(value);
    }
    haystack.to_ascii_lowercase().contains(query)
}

pub struct MemoryRuntimeBuilder {
    pub(super) identity: Option<MemoryIdentity>,
    pub(super) subject_id: Option<String>,
    pub(super) subject_registry: Option<SubjectRegistry>,
    pub(super) subject_relationship_graph: Option<SubjectRelationshipGraph>,
    pub(super) scoped_runtime: Option<SubjectScopedRuntime>,
    pub(super) scope: Option<MemoryScope>,
    pub(super) platform: Option<Arc<dyn Platform>>,
    pub(super) llm: Option<Arc<dyn LlmClient>>,
    pub(super) subject_cognition: Option<super::subject_cognition::Driver>,
    pub(super) subject_model_transport: Option<super::autonomy_review::Transport>,
    pub(super) clock: Option<Arc<dyn MemoryClock>>,
    pub(super) user_local_time_provider: Option<Arc<dyn crate::UserLocalTimeProvider>>,
    pub(super) host_environment_provider: Option<Arc<dyn crate::HostEnvironmentProvider>>,
    pub(super) governance_binding_resolver: Option<
        Arc<dyn Fn() -> Result<Option<crate::MemoryGovernanceBindingInstallRequest>> + Send + Sync>,
    >,
    pub(super) capability_policy: MemoryCapabilityPolicy,
    pub(super) privacy_policy: MemoryPrivacyPolicy,
    pub(super) space_knowledge_write_allowed: bool,
    pub(super) audit_sink: Option<Arc<dyn MemoryAuditSink>>,
    pub(super) store_platform: Option<StorePlatform>,
    pub(super) agent_skill_dirs: Vec<AgentSkillDirConfig>,
    pub(super) agent_tool_registries: Vec<AgentToolRegistrySnapshot>,
    pub(super) runtime_skill_applicability_context: RuntimeSkillApplicabilityContext,
    pub(super) procedural_applicability_context: bm_core::memory::ProceduralApplicabilityContextV1,
    pub(super) runtime_skill_premise_observations: Vec<RuntimeSkillPremiseObservation>,
}

impl Default for MemoryRuntimeBuilder {
    fn default() -> Self {
        Self {
            identity: None,
            subject_id: None,
            subject_registry: None,
            subject_relationship_graph: None,
            scoped_runtime: None,
            scope: None,
            platform: None,
            llm: None,
            subject_cognition: None,
            subject_model_transport: None,
            clock: Some(Arc::new(SystemMemoryClock)),
            user_local_time_provider: None,
            host_environment_provider: None,
            governance_binding_resolver: None,
            capability_policy: MemoryCapabilityPolicy::strict_profile(),
            privacy_policy: MemoryPrivacyPolicy::standard_private_boundary(),
            space_knowledge_write_allowed: false,
            audit_sink: Some(Arc::new(NoopMemoryAuditSink)),
            store_platform: None,
            agent_skill_dirs: Vec::new(),
            agent_tool_registries: Vec::new(),
            runtime_skill_applicability_context: RuntimeSkillApplicabilityContext::try_new(
                Vec::new(),
            )
            .expect("empty RuntimeSkill applicability context is canonical"),
            runtime_skill_premise_observations: Vec::new(),
            procedural_applicability_context:
                bm_core::memory::ProceduralApplicabilityContextV1::try_new(None, None, None)
                    .expect("empty procedural applicability is canonical"),
        }
    }
}

impl MemoryRuntimeBuilder {
    pub fn identity(mut self, identity: MemoryIdentity) -> Self {
        self.identity = Some(identity);
        self
    }

    pub fn subject_id(mut self, subject_id: impl Into<String>) -> Self {
        self.subject_id = Some(subject_id.into());
        self
    }

    pub fn subject_registry(mut self, registry: SubjectRegistry) -> Self {
        self.subject_registry = Some(registry);
        self
    }

    pub fn subject_relationship_graph(mut self, graph: SubjectRelationshipGraph) -> Self {
        self.subject_relationship_graph = Some(graph);
        self
    }

    pub fn scoped_runtime(mut self, scoped_runtime: SubjectScopedRuntime) -> Self {
        self.scoped_runtime = Some(scoped_runtime);
        self
    }

    pub fn scope(mut self, scope: MemoryScope) -> Self {
        self.scope = Some(scope);
        self
    }

    pub fn store(mut self, handle: MemoryStoreHandle) -> Self {
        let platform = handle.into_platform();
        self.store_platform = Some(platform.clone());
        self.platform = Some(platform.into_arc());
        self
    }

    pub fn llm(mut self, llm: Arc<dyn LlmClient>) -> Self {
        self.llm = Some(llm);
        self
    }

    /// Supplies the user's device time zone for each instant. Servers must use
    /// a user-scoped provider; their own OS zone is not a user time zone.
    pub fn user_local_time_provider(
        mut self,
        provider: Arc<dyn crate::UserLocalTimeProvider>,
    ) -> Self {
        self.user_local_time_provider = Some(provider);
        self
    }

    /// Supplies optional non-resource host environment state for world-sense
    /// and projection grounding.
    pub fn host_environment_provider(
        mut self,
        provider: Arc<dyn crate::HostEnvironmentProvider>,
    ) -> Self {
        self.host_environment_provider = Some(provider);
        self
    }

    pub fn clock(mut self, clock: Arc<dyn MemoryClock>) -> Self {
        self.clock = Some(clock);
        self
    }

    pub fn capability_policy(mut self, policy: MemoryCapabilityPolicy) -> Self {
        self.capability_policy = policy;
        self
    }

    pub fn privacy_policy(mut self, policy: MemoryPrivacyPolicy) -> Self {
        self.privacy_policy = policy;
        self
    }

    /// Explicitly permits this runtime handle to mutate `SpaceShared` evidence
    /// documents owned by the active `system_governor`.
    pub fn space_knowledge_write_allowed(mut self, allowed: bool) -> Self {
        self.space_knowledge_write_allowed = allowed;
        self
    }

    pub fn governance_binding_resolver(
        mut self,
        resolver: Arc<
            dyn Fn() -> Result<Option<crate::MemoryGovernanceBindingInstallRequest>> + Send + Sync,
        >,
    ) -> Self {
        self.governance_binding_resolver = Some(resolver);
        self
    }

    pub fn audit_sink(mut self, audit_sink: Arc<dyn MemoryAuditSink>) -> Self {
        self.audit_sink = Some(audit_sink);
        self
    }

    pub fn agent_skill_dirs(mut self, dirs: Vec<AgentSkillDirConfig>) -> Self {
        self.agent_skill_dirs = dirs;
        self
    }

    pub fn add_agent_skill_dir(mut self, dir: AgentSkillDirConfig) -> Self {
        self.agent_skill_dirs.push(dir);
        self
    }

    pub fn agent_tool_registries(mut self, registries: Vec<AgentToolRegistrySnapshot>) -> Self {
        self.agent_tool_registries = registries;
        self
    }

    pub fn agent_tool_registry(mut self, registry: AgentToolRegistrySnapshot) -> Self {
        self.agent_tool_registries.push(registry);
        self
    }

    /// Additional User/Organization/Device context. Project/Workspace/Conversation
    /// belong exclusively to `procedural_applicability_context`.
    pub fn runtime_skill_applicability_context(
        mut self,
        context: RuntimeSkillApplicabilityContext,
    ) -> Self {
        self.runtime_skill_applicability_context = context;
        self
    }

    /// Trusted host context restricts scoped tool experience; it never changes ownership.
    pub fn procedural_applicability_context(
        mut self,
        context: bm_core::memory::ProceduralApplicabilityContextV1,
    ) -> Self {
        self.procedural_applicability_context = context;
        self
    }

    pub fn runtime_skill_premise_observations(
        mut self,
        observations: Vec<RuntimeSkillPremiseObservation>,
    ) -> Self {
        self.runtime_skill_premise_observations = observations;
        self
    }

    pub fn build(self) -> Result<MemoryRuntime> {
        if !self.procedural_applicability_context.validate_contract() {
            return Err(Error::config(
                "memory_runtime_config",
                "procedural applicability must be canonical",
            ));
        }
        if self
            .runtime_skill_applicability_context
            .targets
            .iter()
            .any(|target| {
                matches!(
                    target,
                    bm_core::skills::RuntimeSkillApplicabilityTarget::Project { .. }
                        | bm_core::skills::RuntimeSkillApplicabilityTarget::Workspace { .. }
                        | bm_core::skills::RuntimeSkillApplicabilityTarget::Conversation { .. }
                )
            })
        {
            return Err(Error::config(
                "procedural_applicability_context",
                "project, workspace and conversation context require the procedural applicability owner",
            ));
        }
        if RuntimeSkillApplicabilityContext::try_new(
            self.runtime_skill_applicability_context.targets.clone(),
        )? != self.runtime_skill_applicability_context
        {
            return Err(Error::config(
                "runtime_skill_applicability_context",
                "applicability context must be canonical",
            ));
        }
        let identity = self
            .identity
            .ok_or_else(|| Error::config("memory_runtime_config", "identity must be configured"))?;
        let requested_subject_id = self
            .subject_id
            .unwrap_or_else(|| default_agent_subject_id(&identity.agent_id))
            .trim()
            .to_string();
        if requested_subject_id.is_empty() {
            return Err(Error::config(
                "memory_runtime_config",
                "subject_id must not be empty",
            ));
        }
        let scope = self
            .scope
            .ok_or_else(|| Error::config("memory_runtime_config", "scope must be configured"))?;
        let store_platform = self.store_platform.ok_or_else(|| {
            Error::config(
                "memory_runtime_config",
                "MemoryStoreHandle must be configured for scoped governed memory",
            )
        })?;
        let profile = store_platform.config().profile;
        self.platform.ok_or_else(|| {
            Error::config(
                "memory_runtime_config",
                "MemoryStoreHandle platform is unavailable",
            )
        })?;
        let memory_space_id = default_memory_space_id(&identity.owner_id);
        let observed = store_platform.read_subject_authority(&memory_space_id)?;
        let mut subject_registry = match (observed.as_ref(), self.subject_registry) {
            (Some(root), Some(expected)) if root.registry != expected => {
                return Err(Error::conflict(
                    "subject_authority",
                    "registry_expectation_mismatch",
                ));
            }
            (Some(root), _) => root.registry.clone(),
            (None, Some(registry)) => registry,
            (None, None) => SubjectRegistry::single_agent_default_with_subject(
                &identity.owner_id,
                &identity.agent_id,
                None,
                &requested_subject_id,
            )
            .map_err(|reason| Error::config("memory_runtime_config", reason))?,
        };
        let validation = subject_registry.validate_contract();
        if !validation.accepted {
            return Err(Error::config("memory_runtime_config", validation.reason));
        }
        if subject_registry.memory_space_id != memory_space_id {
            return Err(Error::config(
                "memory_runtime_config",
                "subject_registry_memory_space_mismatch",
            ));
        }
        let mut scoped_runtime = match self.scoped_runtime {
            Some(scoped_runtime) => scoped_runtime,
            None => SubjectScopedRuntime {
                memory_space_id: memory_space_id.clone(),
                mounted_subject_id: requested_subject_id.clone(),
                actor_subject_id: requested_subject_id.clone(),
                agent_id: identity.agent_id.clone(),
                // The default chat locator is not an explicit relationship grant.
                relationship_scope: None,
                projection_policy: "subject_aware_default".to_string(),
                write_policy: "subject_candidate_then_space_governance".to_string(),
            },
        };
        let runtime_validation = scoped_runtime.validate_against_registry(&subject_registry);
        if !runtime_validation.accepted {
            return Err(Error::config(
                "memory_runtime_config",
                runtime_validation.reason,
            ));
        }
        let subject_id = scoped_runtime.mounted_subject_id.trim().to_string();
        if subject_id.is_empty() {
            return Err(Error::config(
                "memory_runtime_config",
                "runtime_mounted_subject_empty",
            ));
        }
        let mut subject_relationship_graph = match self.subject_relationship_graph {
            Some(graph) => graph,
            None => SubjectRelationshipGraph::single_agent_default_for_subject(
                &subject_registry,
                &subject_id,
            )
            .map_err(|reason| Error::config("memory_runtime_config", reason))?,
        };
        let graph_validation =
            subject_relationship_graph.validate_against_registry(&subject_registry);
        if !graph_validation.accepted {
            return Err(Error::config(
                "memory_runtime_config",
                graph_validation.reason,
            ));
        }
        let names = crate::instance_mount::MountNames::bind(
            &mut subject_registry,
            &mut scoped_runtime,
            &mut subject_relationship_graph,
        )?;
        let subject_id = scoped_runtime.mounted_subject_id.clone();
        let runtime_event_scope = StoreEventScope::new(
            identity.agent_id.clone(),
            identity.owner_id.clone(),
            scope.channel.clone(),
            scope.chat_id.clone(),
        )
        .with_memory_space(memory_space_id.clone())
        .with_subject(subject_id.clone())
        .with_conversation(scope.conversation_id_or_chat_id().to_string());
        let store_platform = store_platform.with_runtime_event_scope(runtime_event_scope);
        let mount = store_platform.open_report();
        let initialize_on_mount = mount.mount_mode != crate::StoreMountMode::ReadOnlyCapacity
            && !mount.sqlite.is_some_and(|sqlite| !sqlite.created);

        let clock = self
            .clock
            .ok_or_else(|| Error::config("memory_runtime_config", "clock must be configured"))?;
        let audit_sink = self.audit_sink.ok_or_else(|| {
            Error::config("memory_runtime_config", "audit_sink must be configured")
        })?;
        let profile_entry = profile_capability_catalog()
            .iter()
            .find(|entry| entry.profile == profile)
            .copied()
            .ok_or_else(|| {
                Error::config(
                    "runtime_skill_materializer_resolver",
                    "runtime profile lacks a capability catalog entry",
                )
            })?;
        let runtime_skill_materializer_resolver = RuntimeSkillRecallMaterializerResolver::resolve(
            profile_entry,
            store_platform.config().backend(),
            store_platform.exact_runtime_skill_manifest_materializer_available(),
        );
        let capabilities = crate::capability::resolve_memory_capabilities_for_runtime(
            profile,
            &self.capability_policy,
            &self.privacy_policy,
            runtime_skill_materializer_resolver.transport,
        )?;
        store_platform.refresh_runtime_resource_snapshot_if_stale(current_resource_unix_secs())?;
        let runtime_budget_authority = store_platform.runtime_budget_authority();
        if runtime_budget_authority.profile() != profile {
            return Err(Error::config(
                "runtime_budget_admission",
                "runtime_store_budget_authority_profile_mismatch",
            ));
        }
        let runtime_budget = runtime_budget_authority.current_report(current_resource_unix_secs());
        if !store_platform
            .capacity()
            .admits_runtime_budget(runtime_budget.store_budget)
        {
            return Err(Error::config(
                "runtime_budget_admission",
                "runtime_store_physical_capacity_below_runtime_budget",
            ));
        }
        let agent_skill_registry =
            build_agent_skill_registry_snapshot(profile, &self.agent_skill_dirs, clock.now_secs())
                .map_err(|error| Error::config(error.stage(), error.to_string()))?;
        for registry in &self.agent_tool_registries {
            validate_agent_tool_registry_snapshot(profile, registry)
                .map_err(|error| Error::config(error.stage(), error.to_string()))?;
        }
        let (store_platform, subject_authority_stamp) = store_platform.bind_authority(
            observed,
            names
                .as_ref()
                .map_or(&subject_registry, |names| &names.registry),
        )?;
        let platform = store_platform.clone().into_arc();
        let long_term_memory_read_store = store_platform
            .memory_space_long_term_memory_read_store(&memory_space_id)
            .map_err(|error| Error::config(error.stage(), error.to_string()))?;
        let long_term_memory_control_store = store_platform
            .memory_space_long_term_memory_control_read_store(&memory_space_id)
            .map_err(|error| Error::config(error.stage(), error.to_string()))?;
        let procedural_selection_signer = Arc::new(std::sync::OnceLock::new());
        if capabilities.procedural_learning.selection_receipt.visible {
            if let Some(signer) = store_platform.selection_signer_for_mount(
                &memory_space_id,
                clock.now_secs(),
                &runtime_budget,
                initialize_on_mount,
            )? {
                let _ = procedural_selection_signer.set(signer);
            }
        }
        let config = MemoryRuntimeConfig {
            names,
            identity,
            memory_space_id,
            subject_id,
            scoped_runtime,
            subject_registry,
            subject_authority_stamp,
            subject_relationship_graph,
            scope,
            profile,
            platform,
            long_term_memory_read_store,
            long_term_memory_control_store,
            store_platform: Some(store_platform),
            procedural_selection_signer,
            llm: self.llm,
            subject_model_transport: self.subject_model_transport,
            subject_cognition: self.subject_cognition,
            clock,
            user_local_time_provider: self
                .user_local_time_provider
                .unwrap_or_else(|| crate::local_time::default_provider(profile)),
            host_environment_provider: self
                .host_environment_provider
                .unwrap_or_else(crate::host_environment::default_provider),
            governance_binding_resolver: self.governance_binding_resolver,
            capability_policy: self.capability_policy,
            privacy_policy: self.privacy_policy,
            space_knowledge_write_allowed: self.space_knowledge_write_allowed,
            audit_sink,
            runtime_budget_authority,
            agent_skill_registry,
            runtime_skill_applicability_context: self.runtime_skill_applicability_context,
            procedural_applicability_context: self.procedural_applicability_context,
            runtime_skill_premise_observations: self.runtime_skill_premise_observations,
        };
        let governance_current_binding = config
            .store_platform
            .as_ref()
            .map_or_else(Arc::default, |s| Arc::clone(&s.governance_current_binding));
        let runtime = MemoryRuntime {
            config,
            capabilities,
            runtime_skill_materializer_resolver,
            lifecycle: RuntimeLifecycleEngine,
            agent_tool_registries: Mutex::new(self.agent_tool_registries),
            last_conversation_id: Mutex::new(None),
            governance_current_binding,
            learning_wake_sinks: Mutex::new(Vec::new()),
            last_idle_cycle_disposition: AtomicU8::new(0),
            perception: Default::default(),
        };
        if initialize_on_mount {
            let lifecycle = runtime.start_lifecycle(
                RuntimeLifecycleOperation::Open,
                RuntimeLifecycleTrigger::SdkCall,
                RuntimeLifecycleModeInput::default(),
            );
            let runtime_budget = runtime.runtime_budget();
            let open_payload = [
                ("budget_report_id", runtime_budget.report_id.clone()),
                (
                    "resource_source",
                    runtime_budget.resource_snapshot.source.as_str().to_string(),
                ),
                ("budget_limited_by", runtime_budget.limited_by.join(",")),
            ];
            runtime.finish_lifecycle_success_with_payload(
                lifecycle,
                RuntimeLifecycleEventKind::RuntimeLifecycle,
                RuntimeLifecycleEffect::Noop,
                false,
                "runtime_opened",
                &open_payload,
            )?;
        }
        Ok(runtime)
    }
}

#[cfg(test)]
mod eval_recall_candidate_identity_tests {
    use super::super::*;

    fn candidate(candidate_id: &str, evidence_refs: &[&str]) -> MemoryEvalRecallCandidate {
        MemoryEvalRecallCandidate {
            candidate_id: candidate_id.to_string(),
            evidence_refs: evidence_refs
                .iter()
                .map(|reference| canonical_recall_evidence_group(reference))
                .collect(),
            ..MemoryEvalRecallCandidate::default()
        }
    }

    #[test]
    fn eval_recall_candidate_ids_preserve_distinct_identity_and_order_for_shared_evidence_group() {
        let candidates = vec![
            candidate("candidate-beta", &["external_eval:D1:1"]),
            candidate("candidate-alpha", &["external_eval:D1:1"]),
        ];

        assert_eq!(
            eval_recall_candidate_ids(&candidates),
            vec!["candidate-beta".to_string(), "candidate-alpha".to_string()]
        );
    }

    #[test]
    fn off_run_candidate_bindings_are_self_contained_and_canonical() {
        let bindings = eval_recall_candidate_evidence_bindings(&[candidate(
            "candidate-off-run",
            &["archive:/private/path#turn=7", "external_eval:D1:1"],
        )]);

        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].candidate_id, "candidate-off-run");
        assert_eq!(bindings[0].canonical_evidence_groups.len(), 2);
        assert!(bindings[0]
            .canonical_evidence_groups
            .iter()
            .all(|group| !group.contains("/private/path")));
    }

    #[test]
    fn expanded_only_change_does_not_prove_delivery_contribution() {
        let expected_evidence_refs = vec!["external_eval:D1:1".to_string()];
        let baseline_expanded_candidates = [candidate(
            "expanded-gold",
            &[expected_evidence_refs[0].as_str()],
        )];
        let off_expanded_candidates = Vec::<MemoryEvalRecallCandidate>::new();

        assert_eq!(
            signed_count_delta(
                baseline_expanded_candidates.len(),
                off_expanded_candidates.len()
            ),
            1
        );
        assert!(!eval_recall_ablation_delivery_contribution_proven(
            &expected_evidence_refs,
            &[],
            &[],
            &[],
            &[],
        ));
    }

    #[test]
    fn delivery_candidate_replacement_counts_both_identities_with_shared_evidence_group() {
        let baseline_selected = vec![candidate("candidate-before", &["external_eval:D1:1"])];
        let off_selected = vec![candidate("candidate-after", &["external_eval:D1:1"])];
        let baseline_rendered = baseline_selected.clone();
        let off_rendered = off_selected.clone();

        assert_eq!(baseline_selected.len(), off_selected.len());
        assert_eq!(baseline_rendered.len(), off_rendered.len());
        assert_eq!(
            eval_recall_ablation_delivery_affected_candidate_count(
                &baseline_selected,
                &baseline_rendered,
                &off_selected,
                &off_rendered,
            ),
            2
        );
    }

    #[test]
    fn sdk_gold_matching_consumes_each_candidate_and_gold_at_most_once() {
        let expected = vec![
            "external_eval:D1:1".to_string(),
            "external_eval:D2:1".to_string(),
        ];
        let one_candidate = vec![candidate(
            "candidate-both",
            &["external_eval:D1:1", "external_eval:D2:1"],
        )];

        assert_eq!(
            matched_evidence_for_k(&expected, &one_candidate, 10).len(),
            1
        );

        let candidates = vec![
            candidate("candidate-z", &["external_eval:D1:1"]),
            candidate("candidate-a", &["external_eval:D1:1", "external_eval:D2:1"]),
        ];
        let mut reversed = candidates.clone();
        reversed.reverse();
        assert_eq!(
            matched_evidence_for_k(&expected, &candidates, 10),
            matched_evidence_for_k(&expected, &reversed, 10)
        );
        assert_eq!(matched_evidence_for_k(&expected, &candidates, 10).len(), 2);
    }
}
