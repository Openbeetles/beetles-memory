#![allow(unused_imports)]
use super::*;
use crate::store_internal::post_turn_governance;
use crate::store_internal::procedural_feedback;
use crate::store_internal::schema;
#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;

#[derive(Clone, Debug)]
pub(crate) struct MaterializedAgentToolExperienceScopeClosure {
    pub(super) heads: Vec<AgentToolExperienceOwnerHeadV3>,
    owners: Vec<bm_core::skills::AgentToolExperienceReadProjectionV1>,
    as_of_time: Option<u64>,
    read_availability: ProceduralLearningReadAvailabilityV1,
    purpose: bm_core::skills::AgentToolExperienceReadPurposeV1,
}

impl MaterializedAgentToolExperienceScopeClosure {
    pub(crate) fn read_availability(&self) -> ProceduralLearningReadAvailabilityV1 {
        self.read_availability
    }
    pub(crate) fn owners(&self) -> &[bm_core::skills::AgentToolExperienceReadProjectionV1] {
        &self.owners
    }
}

struct MaterializedProceduralReadAuthority {
    root: ProceduralSubjectValidityRootV1,
    completion: Option<ProceduralFeedbackJobV2>,
    applications: Vec<ProceduralFeedbackApplicationLedgerV3>,
    semantic_applications: Vec<bm_core::memory::PostTurnGovernanceJob>,
}

impl MaterializedProceduralReadAuthority {
    fn verified(&self) -> Result<ProceduralReadAuthorityV1<'_>> {
        ProceduralReadAuthorityV1::try_new(
            &self.root,
            self.completion.as_ref(),
            &self.applications,
            &self.semantic_applications,
        )
    }
}

impl RecallImmutableReadContext<'_> {
    /// Read the current subject fence in the same immutable session as every
    /// candidate. Historical content never selects historical authorization.
    pub(super) fn materialize_subject_learning_fence(
        &mut self,
        memory_space_id: &str,
        subject_id: &str,
    ) -> Result<Option<ProceduralLearningReadAvailabilityV1>> {
        Ok(self
            .read_subject_learning_root(memory_space_id, subject_id)?
            .map(|root| match root.state {
                bm_core::memory::ProceduralSubjectValidityStateV1::Ready { .. } => {
                    ProceduralLearningReadAvailabilityV1::Ready
                }
                bm_core::memory::ProceduralSubjectValidityStateV1::Reconciling { .. } => {
                    ProceduralLearningReadAvailabilityV1::Reconciling
                }
                bm_core::memory::ProceduralSubjectValidityStateV1::Blocked { .. } => {
                    ProceduralLearningReadAvailabilityV1::Blocked
                }
            }))
    }

    pub(crate) fn read_subject_learning_root(
        &mut self,
        memory_space_id: &str,
        subject_id: &str,
    ) -> Result<Option<bm_core::memory::ProceduralSubjectValidityRootV1>> {
        use crate::store_internal::schema::{
            PROCEDURAL_PRODUCER_BINDING_NAMESPACE, PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
        };
        use bm_core::memory::{
            ProceduralProducerBindingV1, ProceduralSubjectInitializationV1,
            ProceduralSubjectScopeV1, ProceduralSubjectValidityRootV1,
            MAX_PROCEDURAL_SUBJECT_SCOPES,
        };
        let invalid = || {
            Error::config(
                "procedural_read_authority",
                "subject learning initialization or current validity proof is invalid",
            )
        };
        let scope = ProceduralSubjectScopeV1 {
            memory_space_id: memory_space_id.into(),
            mounted_subject_id: subject_id.into(),
        };
        let root: Option<ProceduralSubjectValidityRootV1> =
            self.read_json(PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, &scope.root_key()?)?;
        let initialization: Option<ProceduralSubjectInitializationV1> = self.read_json(
            PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
            &ProceduralSubjectInitializationV1::key(&scope)?,
        )?;
        let (root, initialization) = match (root, initialization) {
            (None, None) => return Ok(None),
            (Some(root), Some(initialization)) => (root, initialization),
            _ => return Err(invalid()),
        };
        if root.scope != scope || initialization.scope != scope {
            return Err(invalid());
        }
        root.validate(MAX_PROCEDURAL_SUBJECT_SCOPES)
            .map_err(|_| invalid())?;
        initialization.validate().map_err(|_| invalid())?;
        let first: ProceduralProducerBindingV1 = self
            .read_json(
                PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
                &initialization.first_producer.material_key(),
            )?
            .ok_or_else(invalid)?;
        initialization
            .validate_producer(&first)
            .map_err(|_| invalid())?;
        if !root.producer_scopes.contains(&first.spec.scope) {
            return Err(invalid());
        }
        root.permits_learning_reads(MAX_PROCEDURAL_SUBJECT_SCOPES)
            .map_err(|_| invalid())?;
        Ok(Some(root))
    }

    fn materialize_procedural_read_authority(
        &mut self,
        memory_space_id: &str,
        subject_id: &str,
        source_jobs: &BTreeSet<String>,
        semantic_jobs: &BTreeSet<String>,
    ) -> Result<MaterializedProceduralReadAuthority> {
        use crate::store_internal::schema::{
            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
        };
        use bm_core::memory::{
            MemoryMutationAuditRecord, MemoryMutationReceipt, ProceduralSubjectScopeV1,
            ProceduralSubjectValidityStateV1, MEMORY_MUTATION_AUDIT_NAMESPACE,
            MEMORY_MUTATION_RECEIPT_NAMESPACE,
        };
        let invalid = || {
            Error::config(
                "procedural_read_authority",
                "exact learning proof is missing or invalid",
            )
        };
        let scope = ProceduralSubjectScopeV1 {
            memory_space_id: memory_space_id.into(),
            mounted_subject_id: subject_id.into(),
        };
        let root: ProceduralSubjectValidityRootV1 = self
            .read_json(PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, &scope.root_key()?)?
            .ok_or_else(invalid)?;
        if root.scope != scope {
            return Err(invalid());
        }
        let completion = if let ProceduralSubjectValidityStateV1::Ready {
            completion: Some(completion),
        } = &root.state
        {
            let job: ProceduralFeedbackJobV2 = self
                .read_json(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, &completion.work.job_id)?
                .ok_or_else(invalid)?;
            let authority = job.checkpoint_authority.as_ref().ok_or_else(invalid)?;
            let page_key = authority.operation.storage_key();
            let page_receipt: MemoryMutationReceipt = self
                .read_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, &page_key)?
                .ok_or_else(invalid)?;
            let page_audit: MemoryMutationAuditRecord = self
                .read_json(MEMORY_MUTATION_AUDIT_NAMESPACE, &page_key)?
                .ok_or_else(invalid)?;
            crate::store_internal::procedural_feedback::validate_learning_mutation_proof(
                &page_receipt,
                &page_audit,
                "procedural_read_authority",
            )
            .map_err(|_| invalid())?;
            crate::store_internal::procedural_feedback::validate_reconciliation_checkpoint_commitment(
                &job,
                &page_receipt,
            )
            .map_err(|_| invalid())?;
            let key = job
                .receipt
                .as_ref()
                .ok_or_else(invalid)?
                .mutation_receipt_key();
            let receipt: MemoryMutationReceipt = self
                .read_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, key)?
                .ok_or_else(invalid)?;
            let audit: MemoryMutationAuditRecord = self
                .read_json(MEMORY_MUTATION_AUDIT_NAMESPACE, key)?
                .ok_or_else(invalid)?;
            crate::store_internal::procedural_feedback::validate_reconciliation_completion(
                &job, &receipt, &audit,
            )
            .map_err(|_| invalid())?;
            Some(job)
        } else {
            None
        };
        let mut applications = Vec::new();
        for id in source_jobs {
            let job: ProceduralFeedbackJobV2 = self
                .read_json(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, id)?
                .ok_or_else(invalid)?;
            let ledger: ProceduralFeedbackApplicationLedgerV3 = self
                .read_json(PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, id)?
                .ok_or_else(invalid)?;
            let key = job
                .receipt
                .as_ref()
                .ok_or_else(invalid)?
                .mutation_receipt_key();
            let receipt: MemoryMutationReceipt = self
                .read_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, key)?
                .ok_or_else(invalid)?;
            let audit: MemoryMutationAuditRecord = self
                .read_json(MEMORY_MUTATION_AUDIT_NAMESPACE, key)?
                .ok_or_else(invalid)?;
            crate::store_internal::procedural_feedback::validate_feedback_application_completion(
                &job, &ledger, &receipt, &audit,
            )
            .map_err(|_| invalid())?;
            applications.push(ledger);
        }
        let mut semantic_applications = Vec::new();
        for id in semantic_jobs {
            let job: bm_core::memory::PostTurnGovernanceJob = self
                .read_json(bm_core::memory::POST_TURN_GOVERNANCE_JOB_NAMESPACE, id)?
                .ok_or_else(invalid)?;
            job.validate()?;
            if job.job_id != *id {
                return Err(invalid());
            }
            semantic_applications.push(job);
        }
        let authority = MaterializedProceduralReadAuthority {
            root,
            completion,
            applications,
            semantic_applications,
        };
        authority.verified().map_err(|_| invalid())?;
        Ok(authority)
    }

    pub(crate) fn materialize_agent_tool_experience_scope(
        &mut self,
        memory_space_id: &str,
        owning_scope: &AgentToolExperienceOwningScopeV1,
        max_owners_per_scope: usize,
        max_revisions_per_owner: usize,
        as_of_time: Option<u64>,
    ) -> Result<()> {
        self.materialize_agent_tool_experience_scope_for_purpose(
            memory_space_id,
            owning_scope,
            max_owners_per_scope,
            max_revisions_per_owner,
            as_of_time,
            bm_core::skills::AgentToolExperienceReadPurposeV1::GovernedRecall,
        )
    }

    pub(crate) fn materialize_agent_tool_experience_scope_for_purpose(
        &mut self,
        memory_space_id: &str,
        owning_scope: &AgentToolExperienceOwningScopeV1,
        max_owners_per_scope: usize,
        max_revisions_per_owner: usize,
        as_of_time: Option<u64>,
        purpose: bm_core::skills::AgentToolExperienceReadPurposeV1,
    ) -> Result<()> {
        use crate::store_internal::schema::{
            AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
            AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
        };

        let invalid = || {
            Error::config(
                "recall_agent_tool_experience_scope",
                "Agent Tool experience scope closure is missing, invalid, or exceeds its pinned bound",
            )
        };
        if max_owners_per_scope == 0 || max_revisions_per_owner == 0 {
            return Err(invalid());
        }
        // Derive the address before consulting the cache: even an empty scope must
        // have canonical identity, and no stored address can redirect this read.
        let manifest_key = agent_tool_experience_scope_manifest_key(memory_space_id, owning_scope)?;
        let scope_key = (memory_space_id.to_string(), owning_scope.clone());
        if let Some(closure) = self.agent_tool_experience_scope_closures.get(&scope_key) {
            if closure.as_of_time != as_of_time
                || closure.purpose != purpose
                || closure.heads.len() > max_owners_per_scope
                || closure
                    .heads
                    .iter()
                    .any(|head| head.retained_revisions.len() > max_revisions_per_owner)
            {
                return Err(invalid());
            }
            return Ok(());
        }
        let fence = self.materialize_subject_learning_fence(
            memory_space_id,
            owning_scope.mounted_subject_id(),
        )?;
        if let Some(read_availability) = fence.filter(|value| !value.is_ready()) {
            self.agent_tool_experience_scope_closures.insert(
                scope_key,
                MaterializedAgentToolExperienceScopeClosure {
                    purpose,
                    heads: Vec::new(),
                    owners: Vec::new(),
                    as_of_time,
                    read_availability,
                },
            );
            return Ok(());
        }
        let Some(value) = self.read_json_value(
            AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
            &manifest_key,
        )?
        else {
            self.agent_tool_experience_scope_closures.insert(
                scope_key,
                MaterializedAgentToolExperienceScopeClosure {
                    purpose,
                    read_availability: ProceduralLearningReadAvailabilityV1::Ready,
                    heads: Vec::new(),
                    owners: Vec::new(),
                    as_of_time,
                },
            );
            return Ok(());
        };
        if fence.is_none() {
            return Err(invalid());
        }
        let manifest: AgentToolExperienceScopeManifestV1 =
            bm_core::compact_runtime::json::from_value(value).map_err(|_| invalid())?;
        if manifest.physical_key != manifest_key
            || manifest.memory_space_id != memory_space_id
            || &manifest.owning_scope != owning_scope
            || manifest.owner_count > max_owners_per_scope
        {
            return Err(invalid());
        }
        manifest.validate_exact(manifest.bindings.clone(), max_owners_per_scope)?;
        let mut head_addresses = Vec::with_capacity(manifest.bindings.len());
        for binding in &manifest.bindings {
            let head_key =
                agent_tool_experience_head_key(memory_space_id, owning_scope, &binding.owner_ref)?;
            let material_key = agent_tool_experience_material_key(
                memory_space_id,
                owning_scope,
                &binding.owner_ref,
                binding.current_revision,
            )?;
            if head_key != binding.head_key || material_key != binding.material_key {
                return Err(invalid());
            }
            head_addresses.push((AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.to_string(), head_key));
        }
        let heads = self
            .read_json_values(&head_addresses)?
            .into_iter()
            .map(|(_, value)| {
                bm_core::compact_runtime::json::from_value::<AgentToolExperienceOwnerHeadV3>(
                    value.ok_or_else(invalid)?,
                )
                .map_err(|_| invalid())
            })
            .collect::<Result<Vec<_>>>()?;
        let mut material_addresses = Vec::new();
        for (head, binding) in heads.iter().zip(&manifest.bindings) {
            if !head.validate_contract().accepted
                || head.memory_space_id != memory_space_id
                || &head.owning_scope != owning_scope
                || head.owner_ref != binding.owner_ref
                || head.physical_key != binding.head_key
                || head.content_digest != binding.head_digest
                || head.current_revision != binding.current_revision
                || head.retained_revisions.len() > max_revisions_per_owner
            {
                return Err(invalid());
            }
            if head.state == AgentToolExperienceHeadStateV3::Tombstoned {
                continue;
            }
            for retained in &head.retained_revisions {
                let key = agent_tool_experience_material_key(
                    memory_space_id,
                    owning_scope,
                    &head.owner_ref,
                    retained.owner_revision,
                )?;
                if key != retained.material_key {
                    return Err(invalid());
                }
                material_addresses
                    .push((AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.to_string(), key));
            }
        }
        let materials = self
            .read_json_values(&material_addresses)?
            .into_iter()
            .map(|(_, value)| {
                bm_core::compact_runtime::json::from_value::<AgentToolExperienceRevisionMaterialV4>(
                    value.ok_or_else(invalid)?,
                )
                .map_err(|_| invalid())
            })
            .collect::<Result<Vec<_>>>()?;
        validate_agent_tool_experience_scope_closure(
            &manifest,
            &heads,
            &materials,
            max_owners_per_scope,
        )?;
        for head in &heads {
            if head.state == AgentToolExperienceHeadStateV3::Tombstoned {
                continue;
            }
            let history = materials
                .iter()
                .filter(|material| material.owner_ref == head.owner_ref)
                .cloned()
                .collect::<Vec<_>>();
            validate_agent_tool_experience_owner_history(&history)?;
        }
        let mut unavailable = BTreeSet::new();
        for material in &materials {
            for source in material
                .body
                .method_sources()
                .iter()
                .filter_map(|source| source.governance_extraction())
            {
                if !crate::store_internal::post_turn_governance::verify_semantic_method_source(
                    source,
                    material,
                    |namespace, key| {
                        Ok(self
                            .read_json::<serde_json::Value>(namespace, key)?
                            .unwrap_or(serde_json::Value::Null))
                    },
                )? {
                    unavailable.insert(material.physical_key.clone());
                }
            }
        }
        let mut source_jobs = BTreeSet::new();
        let mut semantic_jobs = BTreeSet::new();
        for material in &materials {
            match &material.body {
                bm_core::skills::AgentToolExperienceBodyV1::Execution { contributions, .. } => {
                    source_jobs.extend(
                        contributions
                            .iter()
                            .map(|reference| reference.source_job_id.clone()),
                    )
                }
                bm_core::skills::AgentToolExperienceBodyV1::Method {
                    sources,
                    usage_contributions,
                    ..
                } => {
                    source_jobs.extend(
                        usage_contributions
                            .iter()
                            .map(|reference| reference.source_job_id.clone()),
                    );
                    for source in sources {
                        match source {
                            bm_core::skills::AgentToolMethodSourceRefV2::ProducerDeclaration {
                                source_job_id,
                                ..
                            } => {
                                source_jobs.insert(source_job_id.clone());
                            }
                            bm_core::skills::AgentToolMethodSourceRefV2::GovernanceExtraction {
                                source,
                            } => {
                                semantic_jobs.insert(source.source_job_id.clone());
                            }
                        }
                    }
                }
            }
        }
        let authority = self.materialize_procedural_read_authority(
            memory_space_id,
            owning_scope.mounted_subject_id(),
            &source_jobs,
            &semantic_jobs,
        )?;
        let verified = authority.verified()?;
        let owners = heads
            .iter()
            .map(|head| {
                let history = materials
                    .iter()
                    .filter(|material| material.owner_ref == head.owner_ref)
                    .cloned()
                    .collect::<Vec<_>>();
                let projection =
                    bm_core::skills::AgentToolExperienceReadProjectionV1::try_new_for_purpose(
                        head, &history, &verified, as_of_time, purpose,
                    )?;
                let denied = projection
                    .material()
                    .is_some_and(|material| unavailable.contains(&material.physical_key));
                Ok(if denied {
                    projection.without_source_authority()
                } else {
                    projection
                })
            })
            .collect::<Result<Vec<_>>>()?;
        // Read observations still prove every byte validated in this immutable
        // session; raw histories do not become generic recall-view documents.
        let permitted_keys = owners
            .iter()
            .filter_map(|owner| owner.material())
            .map(|material| &material.physical_key)
            .collect_btree_set();
        for material in &materials {
            if !permitted_keys.contains(&material.physical_key) {
                self.json_cache.remove(&(
                    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.into(),
                    material.physical_key.clone(),
                ));
            }
        }
        self.agent_tool_experience_scope_closures.insert(
            scope_key,
            MaterializedAgentToolExperienceScopeClosure {
                purpose,
                heads,
                owners,
                as_of_time,
                read_availability: ProceduralLearningReadAvailabilityV1::Ready,
            },
        );
        Ok(())
    }

    fn runtime_skill_method_source_permitted(
        &mut self,
        skill: &RuntimeSkillOwnerRecord,
    ) -> Result<bool> {
        use crate::store_internal::schema::{
            AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
            AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
        };
        let bm_core::skills::RuntimeSkillCreationRef::AgentToolExperiencePromotion {
            experience_owner_ref,
        } = &skill.creation_ref
        else {
            return Ok(true);
        };
        let RuntimeSkillOwningScope::Subject { mounted_subject_id } = &skill.owning_scope else {
            return Err(Error::config(
                "runtime_skill_method_source",
                "method-derived skill has no subject owner",
            ));
        };
        let invalid = || {
            Error::config(
                "runtime_skill_method_source",
                "promoted method source closure is missing or invalid",
            )
        };
        let scope = AgentToolExperienceOwningScopeV1::Subject {
            mounted_subject_id: mounted_subject_id.clone(),
        };
        let key =
            agent_tool_experience_head_key(&skill.memory_space_id, &scope, experience_owner_ref)?;
        let head: AgentToolExperienceOwnerHeadV3 = self
            .read_json(AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, &key)?
            .ok_or_else(invalid)?;
        if !head.validate_contract().accepted
            || head.physical_key != key
            || head.memory_space_id != skill.memory_space_id
            || head.owning_scope != scope
            || head.owner_ref != *experience_owner_ref
        {
            return Err(invalid());
        }
        if head.state == AgentToolExperienceHeadStateV3::Tombstoned {
            return Ok(false);
        }
        let binding = bm_core::skills::AgentToolExperienceHeadBindingV1::from_head(&head)?;
        let manifest_key = bm_core::skills::agent_tool_experience_scope_manifest_key(
            &skill.memory_space_id,
            &scope,
        )?;
        let manifest: AgentToolExperienceScopeManifestV1 = self
            .read_json(
                AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
                &manifest_key,
            )?
            .ok_or_else(invalid)?;
        manifest.validate_exact(manifest.bindings.clone(), manifest.owner_count)?;
        if manifest.physical_key != manifest_key
            || manifest.memory_space_id != skill.memory_space_id
            || manifest.owning_scope != scope
            || !manifest.bindings.contains(&binding)
        {
            return Err(invalid());
        }
        let material: AgentToolExperienceRevisionMaterialV4 = self
            .read_json(
                AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                &binding.material_key,
            )?
            .ok_or_else(invalid)?;
        if bm_core::skills::AgentToolExperienceHeadBindingV1::from_head_and_material(
            &head, &material,
        )? != binding
        {
            return Err(invalid());
        }
        if material.status != bm_core::skills::AgentToolExperienceStatus::Active
            || !material.privacy_class.projection_content_allowed()
        {
            return Ok(false);
        }
        let bm_core::skills::AgentToolExperienceBodyV1::Method { procedure, .. } = &material.body
        else {
            return Err(invalid());
        };
        if skill.owner_revision == 1 && procedure != &skill.procedural_content.procedure {
            return Ok(false);
        }
        for source in material
            .body
            .method_sources()
            .iter()
            .filter_map(|source| source.governance_extraction())
        {
            if !crate::store_internal::post_turn_governance::verify_semantic_method_source(
                source,
                &material,
                |namespace, key| {
                    Ok(self
                        .read_json_value(namespace, key)?
                        .unwrap_or(serde_json::Value::Null))
                },
            )? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(super) fn filter_feedback_derived_runtime_skills(
        &mut self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        records: Vec<RuntimeSkillOwnerRecord>,
    ) -> Result<Vec<RuntimeSkillOwnerRecord>> {
        let mut source_jobs = BTreeSet::new();
        for record in records
            .iter()
            .filter(|record| super::depends_on_feedback(record))
        {
            source_jobs.extend(
                record
                    .lifecycle
                    .usage_outcome
                    .retained_contributions
                    .iter()
                    .map(|reference| reference.source_job_id.clone()),
            );
            if matches!(
                record.creation_ref,
                bm_core::skills::RuntimeSkillCreationRef::AgentToolExperiencePromotion { .. }
            ) {
                source_jobs.extend(
                    record
                        .intrinsic_contract
                        .evidence_bindings
                        .iter()
                        .map(|evidence| evidence.safe_ref.clone()),
                );
            }
        }
        if !records.iter().any(super::depends_on_feedback) {
            return Ok(records);
        }
        let authority = self.materialize_procedural_read_authority(
            memory_space_id,
            mounted_subject_id,
            &source_jobs,
            &BTreeSet::new(),
        )?;
        let verified = authority.verified()?;
        let mut permitted = Vec::new();
        for record in records {
            let mut allowed = !super::depends_on_feedback(&record)
                || verified.permits_exact(
                    &bm_core::memory::ProceduralAppliedOwnerBindingV1::RuntimeSkill {
                        binding: RuntimeSkillOwnerBinding::from_record(&record)?,
                    },
                )?;
            if allowed {
                allowed = self.runtime_skill_method_source_permitted(&record)?;
            }
            if allowed {
                permitted.push(record);
            } else {
                self.json_cache.remove(&(
                    crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE.into(),
                    record.physical_key,
                ));
            }
        }
        Ok(permitted)
    }
}
