#![allow(unused_imports)]
use super::*;

impl MemoryRuntime {
    pub(super) fn plan_runtime_promotions_from_accepted_experiences(
        &self,
        job: &ProceduralFeedbackJobV2,
        source_record: &bm_core::memory::TranscriptTurnRecord,
        mutations: &[StoreMutation],
        preconditions: &mut Vec<StoreJsonPrecondition>,
        observed_at: u64,
    ) -> Result<Vec<RuntimeSkillOwnerRecord>> {
        use crate::store_internal::schema::{
            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
        };
        use bm_core::memory::{
            ProceduralAppliedOwnerBindingV1, ProceduralFeedbackApplicationLedgerV3,
        };
        use bm_core::skills::{
            plan_runtime_skill_promotion_from_tool_evidence, RuntimeSkillToolPromotionDecision,
            RuntimeSkillToolPromotionInput, RuntimeSkillToolPromotionSource,
        };
        let materials = mutations
            .iter()
            .filter_map(|mutation| match mutation {
                StoreMutation::PutJson {
                    namespace, value, ..
                } if namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => Some(value),
                _ => None,
            })
            .map(|value| {
                bm_core::compact_runtime::json::from_value::<AgentToolExperienceRevisionMaterialV4>(
                    value.clone(),
                )
                .map_err(|_| feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired))
            })
            .collect::<Result<Vec<_>>>()?;
        if materials.is_empty() {
            return Ok(Vec::new());
        }
        let store =
            self.config.store_platform.as_ref().ok_or_else(|| {
                feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
            })?;
        let runtime_budget = self.runtime_budget();
        let limits = &runtime_budget.governed_state_budget;
        let scope = RuntimeSkillOwningScope::Subject {
            mounted_subject_id: job.feedback_source()?.identity.mounted_subject_id.clone(),
        };
        let runtime_snapshot = read_runtime_skill_scope_snapshot(
            store,
            &job.feedback_source()?.identity.memory_space_id,
            &scope,
            limits.max_retained_runtime_skill_owners_per_scope,
        )?;
        preconditions.push(json_precondition(
            crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
            &runtime_snapshot.manifest_key,
            runtime_snapshot.manifest_value.clone(),
        ));
        // Historical evidence is discovered only through the method's retained
        // execution references, never through a global application-ledger scan.
        let registries = self.agent_tool_registries();
        let mut promoted = Vec::new();
        for material in materials {
            if !matches!(
                material.body,
                bm_core::skills::AgentToolExperienceBodyV1::Method { .. }
            ) {
                continue;
            }
            let creation_ref = RuntimeSkillCreationRef::AgentToolExperiencePromotion {
                experience_owner_ref: material.owner_ref.clone(),
            };
            let existing = runtime_snapshot
                .records
                .iter()
                .find(|record| record.creation_ref == creation_ref);
            if let Some(existing) = existing {
                preconditions.push(StoreJsonPrecondition::Exact {
                    namespace: crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE.into(),
                    key: existing.physical_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(existing).map_err(|_| {
                        feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                    })?,
                });
            }
            let registry = registries
                .iter()
                .find(|registry| {
                    registry.registry_id == material.registry_id
                        && registry.scope == material.registry_scope
                })
                .ok_or_else(|| {
                    feedback_error(crate::ProceduralLearningErrorKeyV1::EvidenceConflict)
                })?;
            let mut sources = vec![(job.clone(), source_record.clone())];
            let mut source_preconditions = Vec::new();
            // An existing promotion, including a retired one, is never recreated.
            // Core owns that decision; historical raw evidence need not be reread.
            if existing.is_none() {
                let bm_core::skills::AgentToolExperienceBodyV1::Method {
                    usage_contributions,
                    ..
                } = &material.body
                else {
                    unreachable!()
                };
                let source_keys = usage_contributions
                    .iter()
                    .filter(|source| source.source_job_id != job.job_id)
                    .map(|source| source.source_job_id.clone())
                    .collect_btree_set();
                let head = mutations
                    .iter()
                    .find_map(|mutation| match mutation {
                        StoreMutation::PutJson {
                            namespace, value, ..
                        } if namespace == AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE => {
                            bm_core::compact_runtime::json::from_value::<
                                AgentToolExperienceOwnerHeadV3,
                            >(value.clone())
                            .ok()
                            .filter(|head| head.owner_ref == material.owner_ref)
                        }
                        _ => None,
                    })
                    .ok_or_else(|| {
                        feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                    })?;
                let mut source_ids = BTreeSet::from([job.job_id.clone()]);
                for source_key in source_keys {
                    let document = store.read_json_docs_by_keys(
                        crate::store_internal::schema::PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
                        std::slice::from_ref(&source_key))?.pop().ok_or_else(|| feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired))?;
                    let ledger: ProceduralFeedbackApplicationLedgerV3 =
                        bm_core::compact_runtime::json::from_value(document.value.clone())
                            .map_err(|_| {
                                feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                            })?;
                    if ledger.identity.memory_space_id
                        != job.feedback_source()?.identity.memory_space_id
                        || ledger.identity.mounted_subject_id
                            != job.feedback_source()?.identity.mounted_subject_id
                    {
                        return Err(feedback_error(
                            crate::ProceduralLearningErrorKeyV1::RepairRequired,
                        ));
                    }
                    let applied =
                        ledger
                            .applied_owner_bindings
                            .iter()
                            .find_map(|binding| match binding {
                                ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                                    owner_revision,
                                    content_digest,
                                } if owner_revision.owner_ref == material.owner_ref => {
                                    Some((owner_revision, content_digest))
                                }
                                _ => None,
                            });
                    let Some((revision, digest)) = applied else {
                        continue;
                    };
                    ledger.validate()?;
                    let retained = head
                        .retained_revisions
                        .iter()
                        .find(|retained| {
                            retained.owner_revision == revision.owner_revision
                                && retained.owner_ref == revision.owner_ref
                                && retained.content_digest == *digest
                        })
                        .ok_or_else(|| {
                            feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                        })?;
                    if sources.len() >= limits.max_agent_tool_experience_evidence_refs_per_owner {
                        return Err(crate::store_internal::store_budget_error(
                            "promotion source evidence capacity is exhausted",
                        ));
                    }
                    let source_material_doc = store
                        .read_json_docs_by_keys(
                            AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                            std::slice::from_ref(&retained.material_key),
                        )?
                        .pop()
                        .ok_or_else(|| {
                            feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                        })?;
                    let historical: AgentToolExperienceRevisionMaterialV4 =
                        bm_core::compact_runtime::json::from_value(
                            source_material_doc.value.clone(),
                        )
                        .map_err(|_| {
                            feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                        })?;
                    if AgentToolExperienceRetainedRevisionDigestV3::from_material(&historical)?
                        != *retained
                    {
                        return Err(feedback_error(
                            crate::ProceduralLearningErrorKeyV1::RepairRequired,
                        ));
                    }
                    let source_job_doc = store
                        .read_json_docs_by_keys(
                            PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                            std::slice::from_ref(&ledger.job_id),
                        )?
                        .pop()
                        .ok_or_else(|| {
                            feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                        })?;
                    let source_job: ProceduralFeedbackJobV2 =
                        bm_core::compact_runtime::json::from_value(source_job_doc.value.clone())
                            .map_err(|_| {
                                feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                            })?;
                    source_job.validate()?;
                    if source_job.status
                        != bm_core::memory::ProceduralFeedbackJobStatusV1::Succeeded
                        || source_job.feedback_source()?.identity != ledger.identity
                        || source_job.feedback_source()?.learning_evidence_digest
                            != ledger.learning_evidence_digest
                        || source_job.job_id != ledger.job_id
                    {
                        return Err(feedback_error(
                            crate::ProceduralLearningErrorKeyV1::RepairRequired,
                        ));
                    }
                    let key = ConversationKey::new(
                        &ledger.identity.memory_space_id,
                        &ledger.identity.channel_id,
                        &ledger.identity.conversation_id,
                    )?;
                    let transcript = self
                        .config
                        .platform
                        .conversation_transcript_store()
                        .get_turn(
                            &key,
                            &ledger.identity.mounted_subject_id,
                            &ledger.identity.turn_id,
                        )?
                        .ok_or_else(|| {
                            feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                        })?;
                    if !transcript.permits_post_turn_learning() {
                        continue;
                    }
                    let source_evidence =
                        transcript.learning_evidence.as_ref().ok_or_else(|| {
                            feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
                        })?;
                    if !source_evidence.validate_contract()
                        || source_evidence.learning_evidence_digest
                            != ledger.learning_evidence_digest
                    {
                        return Err(feedback_error(
                            crate::ProceduralLearningErrorKeyV1::RepairRequired,
                        ));
                    }
                    let current = crate::store_internal::procedural_feedback::read_authorized_procedural_evidence(
                        store, source_evidence, &bm_core::memory::ProceduralProducerScopeV1 {
                            memory_space_id: ledger.identity.memory_space_id.clone(), mounted_subject_id: ledger.identity.mounted_subject_id.clone(),
                            channel_id: ledger.identity.channel_id.clone(), chat_id: ledger.identity.chat_id.clone(),
                        })?;
                    self.validate_procedural_current_governance(
                        &current.historical,
                        &current.current,
                        crate::ProceduralLearningSdkOperation::ApplyFeedback,
                    )?;
                    merge_json_preconditions(
                        &mut source_preconditions,
                        self.resolve_procedural_source_authority(
                            &current.historical.spec.source_authority,
                            crate::ProceduralLearningSdkOperation::ApplyFeedback,
                        )?,
                    )?;
                    merge_json_preconditions(
                        &mut source_preconditions,
                        vec![StoreJsonPrecondition::Exact {
                            namespace:
                                crate::store_internal::schema::PROCEDURAL_PRODUCER_HEAD_NAMESPACE
                                    .into(),
                            key: current.head.binding_key.clone(),
                            value: bm_core::compact_runtime::json::to_value(&current.head)
                                .map_err(|_| {
                                    feedback_error(
                                        crate::ProceduralLearningErrorKeyV1::RepairRequired,
                                    )
                                })?,
                        }],
                    )?;
                    if source_evidence.authority.is_model_inferred() {
                        continue;
                    }
                    if !source_ids.insert(source_job.job_id.clone()) {
                        return Err(feedback_error(
                            crate::ProceduralLearningErrorKeyV1::RepairRequired,
                        ));
                    }
                    let turn_fence =
                        crate::store_internal::unified_transcript_cas::TranscriptTurnCasFence::load_settled(
                            store,
                            &key,
                            &ledger.identity.mounted_subject_id,
                            &ledger.identity.turn_id,
                        )?;
                    if turn_fence.header.turn_seq != transcript.sequence
                        || bm_core::memory::CanonicalTurnCommitmentV1::from_turn_header(
                            &turn_fence.header,
                        )? != bm_core::memory::CanonicalTurnCommitmentV1::from_turn_record(
                            &transcript,
                        )?
                    {
                        return Err(feedback_error(
                            crate::ProceduralLearningErrorKeyV1::RepairRequired,
                        ));
                    }
                    for (namespace, key, value) in [
                        (
                            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
                            document.key.clone(),
                            document.value.clone(),
                        ),
                        (
                            AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                            source_material_doc.key,
                            source_material_doc.value,
                        ),
                        (
                            PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                            source_job_doc.key,
                            source_job_doc.value,
                        ),
                    ] {
                        source_preconditions.push(StoreJsonPrecondition::Exact {
                            namespace: namespace.into(),
                            key,
                            value,
                        });
                    }
                    source_preconditions.push(turn_fence.into_exact_precondition());
                    sources.push((source_job, transcript));
                }
            }
            let adopted = sources
                .iter()
                .map(|(_, transcript)| {
                    crate::store_internal::procedural_feedback::read_method_adopted_materials(
                        transcript,
                        |namespace, key| {
                            let document = store
                                .read_json_docs_by_keys(namespace, &[key.into()])?
                                .pop()
                                .ok_or_else(|| {
                                    feedback_error(
                                        crate::ProceduralLearningErrorKeyV1::RepairRequired,
                                    )
                                })?;
                            merge_json_preconditions(
                                &mut source_preconditions,
                                [StoreJsonPrecondition::Exact {
                                    namespace: document.namespace,
                                    key: document.key,
                                    value: document.value.clone(),
                                }],
                            )?;
                            Ok(document.value)
                        },
                    )
                })
                .collect::<Result<Vec<_>>>()?;
            let sources = sources
                .iter()
                .zip(&adopted)
                .map(
                    |((job, transcript), adopted_materials)| RuntimeSkillToolPromotionSource {
                        job,
                        transcript,
                        adopted_materials,
                    },
                )
                .collect::<Vec<_>>();
            match plan_runtime_skill_promotion_from_tool_evidence(
                &RuntimeSkillToolPromotionInput {
                    experience: &material,
                    registry,
                    sources: &sources,
                    existing_owner: existing,
                    observed_at,
                },
            )? {
                RuntimeSkillToolPromotionDecision::Promote { record, .. } => {
                    merge_json_preconditions(preconditions, source_preconditions)?;
                    promoted.push(*record);
                }
                RuntimeSkillToolPromotionDecision::Observe { .. }
                | RuntimeSkillToolPromotionDecision::Reject { .. }
                | RuntimeSkillToolPromotionDecision::AlreadyPromoted { .. } => {}
            }
        }
        Ok(promoted)
    }
}

impl MemoryRuntime {
    pub(in super::super) fn build_procedural_job_from_transcript(
        &self,
        record: &TranscriptTurnRecord,
        chat_id: &str,
        now_secs: u64,
    ) -> Result<Option<ProceduralFeedbackJobV2>> {
        if !self
            .subject_registry()
            .learning_controls(self.subject_id())
            .learn_procedures
            || !record.learning_ceiling.learn_procedures
            || !record.permits_post_turn_learning()
            || !self.procedural_subject_active()
        {
            return Ok(None);
        }
        let Some(evidence) = record.learning_evidence.as_ref() else {
            return Ok(None);
        };
        let submitted_count = evidence.procedural_submission_count().ok_or_else(|| {
            Error::config(
                "procedural_feedback_intent",
                "procedural feedback group count exceeds durable contract",
            )
        })?;
        if submitted_count == 0 {
            return Ok(None);
        }
        let identity = ProceduralFeedbackIdentityV1::new(
            &record.key.memory_space_id,
            &record.subject,
            &record.key.channel_id,
            chat_id,
            &record.key.conversation_id,
            &record.turn_id,
        )?;
        let job = ProceduralFeedbackJobV2::pending(
            identity,
            record.sequence,
            post_turn_governance_transcript_digest(record)?,
            evidence.learning_evidence_digest.clone(),
            submitted_count,
            5,
            now_secs,
        )?;
        Ok(Some(job))
    }

    pub(crate) fn discover_procedural_feedback_jobs(
        &self,
        now_secs: u64,
    ) -> Result<crate::learning::LearningQueueDiscovery<Box<ProceduralFeedbackJobV2>>> {
        self.discover_procedural_feedback_in_scope(
            Some(&self.procedural_producer_scope()),
            now_secs,
        )
    }

    pub(crate) fn discover_subject_procedural_feedback_step(
        &self,
        after_scope_key: &mut String,
        max_scopes: usize,
        now_secs: u64,
        discovery: &mut crate::learning::LearningQueueDiscovery<Box<ProceduralFeedbackJobV2>>,
    ) -> Result<bool> {
        if !self.procedural_subject_active() {
            return Ok(false);
        }
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "procedural_feedback_discover",
                "durable procedural discovery requires StorePlatform",
            )
        })?;
        crate::store_internal::procedural_feedback::discover_subject_procedural_feedback_step(
            store,
            &bm_core::memory::ProceduralSubjectScopeV1 {
                memory_space_id: self.config.memory_space_id.clone(),
                mounted_subject_id: self.config.scoped_runtime.mounted_subject_id.clone(),
            },
            after_scope_key,
            max_scopes,
            now_secs,
            discovery,
        )
    }

    fn discover_procedural_feedback_in_scope(
        &self,
        exact_scope: Option<&bm_core::memory::ProceduralProducerScopeV1>,
        now_secs: u64,
    ) -> Result<crate::learning::LearningQueueDiscovery<Box<ProceduralFeedbackJobV2>>> {
        if !self.procedural_subject_active() {
            return Ok(Default::default());
        }
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "procedural_feedback_discover",
                "durable procedural discovery requires StorePlatform",
            )
        })?;
        discover_procedural_feedback_jobs(
            store,
            exact_scope,
            &bm_core::memory::ProceduralSubjectScopeV1 {
                memory_space_id: self.config.memory_space_id.clone(),
                mounted_subject_id: self.config.scoped_runtime.mounted_subject_id.clone(),
            },
            now_secs,
        )
    }

    pub(crate) fn runtime_for_subject_procedural_job_or_unverified_scope(
        self: &Arc<Self>,
        job: &ProceduralFeedbackJobV2,
    ) -> Result<Arc<Self>> {
        let bm_core::memory::ProceduralLearningWorkV1::Feedback { source } = &job.work else {
            return Ok(Arc::clone(self));
        };
        let identity = &source.identity;
        if identity.memory_space_id != self.config.memory_space_id
            || identity.mounted_subject_id != self.config.scoped_runtime.mounted_subject_id
        {
            return Err(Error::config(
                "procedural_feedback_scope",
                "procedural feedback job subject differs from the mounted runtime",
            ));
        }
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "procedural_feedback_scope",
                "procedural feedback scope requires StorePlatform",
            )
        })?;
        let relationship =
            crate::store_internal::procedural_feedback::procedural_feedback_mounted_relationship(
                store, job,
            )
            .ok()
            .flatten();
        self.runtime_for_subject_learning_scope(
            &identity.memory_space_id,
            &identity.mounted_subject_id,
            &identity.channel_id,
            &identity.chat_id,
            &identity.conversation_id,
            relationship.as_deref(),
        )
    }

    pub(crate) fn claim_due_procedural_feedback_job(
        &self,
        job_id: &str,
        lease_owner: &str,
        lease_until: u64,
    ) -> Result<ProceduralFeedbackJobV2> {
        if !self
            .subject_registry()
            .learning_controls(self.subject_id())
            .learn_procedures
            || !self.capabilities.procedural_learning.worker.visible
        {
            return Err(Error::Other {
                stage: "procedural_feedback_claim",
                source: Box::new(crate::ProceduralLearningSdkError {
                    operation: crate::ProceduralLearningSdkOperation::Wake,
                    key: crate::ProceduralLearningErrorKeyV1::CapabilityUnavailable,
                    disposition: crate::ProceduralLearningSdkErrorDisposition::AuthorityRejected,
                }),
            });
        }
        if !self.procedural_subject_active() {
            return Err(Error::conflict(
                "procedural_feedback_claim",
                "mounted subject no longer permits learning",
            ));
        }
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "procedural_feedback_claim",
                "durable procedural claim requires StorePlatform",
            )
        })?;
        claim_procedural_feedback_job(
            store,
            self.memory_write_transaction_scope(),
            &self.runtime_budget(),
            job_id,
            lease_owner,
            lease_until,
            self.config.clock.now_secs(),
        )
    }

    pub(crate) fn retry_claimed_procedural_feedback_job(
        &self,
        job: &ProceduralFeedbackJobV2,
        lease_owner: &str,
        error_class: bm_core::memory::ProceduralFeedbackErrorClassV1,
    ) -> Result<ProceduralFeedbackJobV2> {
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "procedural_feedback_retry",
                "durable procedural retry requires StorePlatform",
            )
        })?;
        retry_procedural_feedback_job(
            store,
            self.memory_write_transaction_scope(),
            &self.runtime_budget(),
            &job.job_id,
            lease_owner,
            job.lease_epoch,
            error_class,
            self.config.clock.now_secs(),
        )
    }

    pub(crate) fn terminate_claimed_procedural_feedback_job(
        &self,
        job: &ProceduralFeedbackJobV2,
        lease_owner: &str,
        error_class: bm_core::memory::ProceduralFeedbackErrorClassV1,
    ) -> Result<ProceduralFeedbackJobV2> {
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "procedural_feedback_repair_required",
                "durable procedural terminal transition requires StorePlatform",
            )
        })?;
        terminate_procedural_feedback_job(
            store,
            self.memory_write_transaction_scope(),
            &self.runtime_budget(),
            &job.job_id,
            lease_owner,
            job.lease_epoch,
            error_class,
            self.config.clock.now_secs(),
        )
    }
}
