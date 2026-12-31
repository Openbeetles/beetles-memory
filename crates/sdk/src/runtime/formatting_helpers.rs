#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

impl MemoryRuntime {
    #[cfg(feature = "nonproduction-replay-harness")]
    #[doc(hidden)]
    pub fn run_claimed_governance(
        &self,
        http: &mut (dyn LlmHttpClient + '_),
        llm: Option<&(dyn CoreLlmClient + Send + Sync + '_)>,
        request: MemoryGovernanceJobRunRequest,
    ) -> Result<MemoryGovernanceJobRunReport> {
        // Direct callers cannot replace a model selected by the runtime owner.
        let model: Option<&(dyn CoreLlmClient + Send + Sync + '_)> =
            match self.config.llm.as_deref() {
                Some(configured) => Some(configured),
                None => llm,
            };
        self.run_claimed_governance_with_authority(http, model, request, None)
    }

    pub(crate) fn run_claimed_governance_with_authority(
        &self,
        http: &mut (dyn LlmHttpClient + '_),
        llm: Option<&(dyn CoreLlmClient + Send + Sync + '_)>,
        request: MemoryGovernanceJobRunRequest,
        authority: Option<&dyn crate::GovernanceCommitAuthority>,
    ) -> Result<MemoryGovernanceJobRunReport> {
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self.execute_with_runtime_budget_lease(&lease, || {
                self.run_claimed_governance_with_authority(http, llm, request, authority)
            });
        }
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        // The learning port supplies the model for the authorized binding.
        // Never route that job through a separately mounted subject model.
        let governance_llm = llm.ok_or_else(|| {
            Error::config("post_turn_governance_run", "governance llm is unavailable")
        })?;
        let store_platform = &self.config.store_platform;
        let leased = store_platform
            .governance_store()
            .read_job(request.job_id.trim())?
            .ok_or_else(|| {
                Error::not_found("post_turn_governance_run", "governance job not found")
            })?;
        self.validate_governance_job_runtime_scope(&leased)?;
        if leased.status == PostTurnGovernanceJobStatusV2::Succeeded
            && leased.lease_epoch == request.lease_epoch
            && leased.receipt.as_ref().is_some_and(|receipt| {
                governance_completion_transaction_id(&leased.job_id, request.lease_epoch)
                    .is_ok_and(|transaction_id| receipt.semantic_transaction_id == transaction_id)
            })
        {
            return Ok(MemoryGovernanceJobRunReport {
                job: leased,
                private_garden_self_work: PostTurnPrivateGardenReport::skipped(
                    "governance_already_completed",
                ),
                semantic_governance: PostTurnSemanticGovernanceReport::skipped(
                    "governance_already_completed",
                ),
            });
        }
        if leased.status != PostTurnGovernanceJobStatusV2::Leased
            || leased.lease_owner.as_deref() != Some(request.lease_owner.as_str())
            || leased.lease_epoch != request.lease_epoch
        {
            return Err(Error::conflict(
                "post_turn_governance_run",
                "run authority differs from the active governance lease",
            ));
        }
        self.ensure_governance_disclosure_authority(store_platform, &leased)?;
        let transcript = self.load_governance_transcript(&leased)?;
        let turn = canonical_turn_delta_from_transcript(&leased, &transcript)?;
        let finalize_request = MemoryTurnFinalizeRequest {
            turn,
            learning: bm_core::memory::PostTurnLearningInputV3 {
                method_learning_inputs: Vec::new(),
                method_adoptions: Vec::new(),
                method_task_evaluations: Vec::new(),
                selection_receipt: transcript
                    .learning_evidence
                    .as_ref()
                    .and_then(|evidence| evidence.selection_receipt.clone()),
                ..bm_core::memory::PostTurnLearningInputV3::with_tool_call_count(
                    leased.tool_call_count,
                )
            },
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        };
        let platform = self.config.platform.as_ref();
        let source_count = store_platform
            .transcript_store()
            .governance_source_message_count(&transcript)?;
        let session_store: Arc<dyn SessionStore> =
            Arc::new(long_term_sources::GovernanceTurnSession::new(
                &self.config.scope.chat_id,
                &transcript,
                source_count,
            ));
        let session_summary_store = platform.session_summary_store();
        let mut subject_soul_base =
            self.read_subject_soul_autonomous_planning_base("post_turn.subject_soul_snapshot")?;
        let governance_llm = &super::subject_authority::AuthorizedModel::for_soul(
            self,
            governance_llm,
            &subject_soul_base,
            None,
        )?
        .with_job(&leased);
        let controls = transcript
            .learning_ceiling
            .intersect(subject_soul_base.learning_controls);
        subject_soul_base.learning_controls = controls;
        self.prepare_persona_learning(
            &mut subject_soul_base,
            &finalize_request,
            &transcript,
            &leased.identity,
            http,
            governance_llm,
        )?;
        if !transcript.perception_source_uses.is_empty() {
            // Visual turns use the same durable governance lease and Soul owner
            // transaction, but never enter the text-only private-garden,
            // procedural, or legacy semantic refresh planners. Persist only
            // exact, independently verified persona evidence here; the normal
            // self-runtime can later distill multiple retained observations.
            self.ensure_governance_disclosure_authority(store_platform, &leased)?;
            let planned_at = self.config.clock.now_secs();
            let completion_scope = self
                .memory_write_transaction_scope()
                .with_conversation(leased.identity.conversation_id.clone());
            let semantic_governance =
                PostTurnSemanticGovernanceReport::skipped("visual_persona_evidence_only");
            let decision_summary =
                PostTurnGovernanceDecisionSummaryV1::from_semantic_report(&semantic_governance)?;
            let soul_plan = if let Some(evidence) = subject_soul_base.persona_evidence.as_ref() {
                let verified_stores = VerifiedSubjectSoulProjectionStores::from_verified_read(
                    &subject_soul_base.owner.subject_id,
                    &subject_soul_base.owner,
                    &subject_soul_base.verified,
                    subject_soul_base.include_current_generation_layers,
                    subject_soul_base.selected_core.clone(),
                )?;
                let persona_context = verified_stores
                    .persona
                    .clone()
                    .with_current(subject_soul_base.turn_transcript.as_ref(), Some(evidence))?;
                let planning = PlanningSubjectSoulGenerationStores::new(verified_stores);
                planning.set_typed(
                    SubjectSoulGenerationLayerKindV1::TurnPersonaEvidence,
                    &evidence.evidence_id,
                    evidence,
                )?;
                let layer_mutations = planning.into_layer_mutations(
                    &subject_soul_base.owner,
                    subject_soul_base.generation,
                    subject_soul_base.revision,
                    subject_soul_base.turn_transcript.as_ref(),
                )?;
                let operation_id = format!(
                    "post-turn-visual-persona:{}:{}",
                    leased.job_id, leased.lease_epoch
                );
                self.plan_subject_soul_autonomous_store_mutation(
                    SubjectSoulAutonomousStoreMutationInput {
                        base: &subject_soul_base,
                        operation_id: &operation_id,
                        layer_mutations,
                        refresh_plan: &SelfAuthoredCoreRefreshPlanV1::Skipped,
                        source_lineage: persona_context.read_sources()?,
                        additional_plan: MemoryStoreMutationPlan::default(),
                        scope: completion_scope.clone(),
                        planned_at,
                    },
                )
                .map_err(|error| Error::config("post_turn.visual_persona", error.to_string()))?
            } else {
                None
            };
            let job = crate::learning::commit_under_governance_authority(authority, || {
                let scoped = store_platform.with_scope(completion_scope);
                if let Some(soul_plan) = soul_plan {
                    Ok(scoped
                        .complete_governance_job_with_subject_soul_plan_governed(
                            &self.runtime_budget(),
                            &leased.job_id,
                            &request.lease_owner,
                            request.lease_epoch,
                            decision_summary,
                            soul_plan,
                            Vec::new(),
                            Vec::new(),
                            planned_at,
                        )?
                        .job)
                } else {
                    scoped.complete_governance_job_with_memory_plan_governed(
                        &self.runtime_budget(),
                        &leased.job_id,
                        &request.lease_owner,
                        request.lease_epoch,
                        decision_summary,
                        Vec::new(),
                        Vec::new(),
                        planned_at,
                    )
                }
            })?;
            return Ok(MemoryGovernanceJobRunReport {
                job,
                private_garden_self_work: PostTurnPrivateGardenReport::skipped(
                    "visual_persona_evidence_only",
                ),
                semantic_governance,
            });
        }
        let (private_garden_self_work, private_garden_soul, mut autonomous_additional) = self
            .plan_post_turn_private_garden(PostTurnPrivateGardenPlanningInput {
                base: &subject_soul_base,
                http,
                governance_llm,
                request: &finalize_request,
                strict_model_contract: true,
            })?;
        let private_garden_layer_mutations = private_garden_soul
            .map(|request| request.mutations)
            .unwrap_or_default();
        subject_soul_base.inherited_sources =
            bm_core::memory::merge_subject_soul_source_lineage_v1(
                &subject_soul_base.owner,
                private_garden_layer_mutations
                    .iter()
                    .filter_map(|mutation| match mutation {
                        SubjectSoulGenerationLayerMutationV1::Upsert { document, .. } => {
                            Some(document.source_lineage.as_slice())
                        }
                        _ => None,
                    }),
            )
            .map_err(|error| Error::config("post_turn.persona_evidence", error.to_string()))?;
        let autonomous_operation_id = format!(
            "post-turn-autonomous:{}:{}",
            leased.job_id, leased.lease_epoch
        );
        let planned_at = self.config.clock.now_secs();
        let initial_effects = self_runtime_initial_effects_from_private_garden_mutations(
            &subject_soul_base,
            &private_garden_layer_mutations,
        )?;
        let PostTurnSelfRuntimePlan {
            refresh_plan,
            layer_mutations,
            planned_effects,
            source_lineage,
        } = self.plan_post_turn_self_runtime_cycle(PostTurnSelfRuntimePlanningInput {
            base: &subject_soul_base,
            operation_id: &autonomous_operation_id,
            initial_effects,
            http,
            governance_llm,
            request: &finalize_request,
        })?;
        autonomous_additional
            .merge(self.plan_self_runtime_non_soul_effects(&planned_effects, planned_at)?)?;
        let mut mutation_plan = self.plan_governance_method_extractions(
            &leased,
            &transcript,
            http,
            governance_llm,
            planned_at,
        )?;
        let semantic_refresh_allowed = controls.learn_facts
            && finalize_request.turn.source.ingress == IngressKind::User
            && finalize_request.turn.source.channel != "cron"
            && !finalize_request.turn.external_content_used
            && !latest_user_content(&finalize_request.turn).is_empty()
            && assistant_content(&finalize_request.turn).is_some();
        let long_term_refresh = if semantic_refresh_allowed {
            let source_runtime = self.factual_learning_runtime(&transcript)?;
            let planner = source_runtime.as_deref().unwrap_or(self);
            let draft_admission_policy =
                planner.long_term_draft_admission_policy(self.config.clock.now_secs())?;
            let (outcome, plan) = planner.plan_long_term_memory_refresh_transactional(
                http,
                governance_llm,
                LongTermMemoryRefreshTransactionContext {
                    admitted_turn: &transcript,
                    chat_id: &self.config.scope.chat_id,
                    pressure: finalize_request.pressure,
                    profile: self.memory_profile(),
                    strict_model_contract: true,
                    memory_store: platform.memory_store().as_ref(),
                    session_store: session_store.as_ref(),
                    session_summary_store: session_summary_store.as_ref(),
                    long_term_memory_store: self.config.long_term_memory_read_store.as_ref(),
                    extraction_state_store: platform
                        .long_term_memory_extraction_state_store()
                        .as_ref(),
                    turn_ledger_store: platform.turn_ledger_store().as_ref(),
                    skill_storage: platform.skill_storage().as_ref(),
                    draft_admission_policy: draft_admission_policy
                        .as_ref()
                        .map(|policy| policy as &dyn LongTermMemoryDraftAdmissionPolicy),
                },
            )?;
            mutation_plan.merge(plan)?;
            Some(outcome)
        } else {
            None
        };

        self.ensure_governance_disclosure_authority(store_platform, &leased)?;
        self.append_graph_owner_cascade_mutations(
            &mut mutation_plan.mutations,
            &mut mutation_plan.preconditions,
        )?;
        self.append_graph_owner_closure_preconditions(
            &mutation_plan.mutations,
            &mut mutation_plan.preconditions,
        )?;
        let transaction_id =
            governance_completion_transaction_id(&leased.job_id, leased.lease_epoch)?;
        bind_control_audit_transaction_id(&mut mutation_plan.mutations, &transaction_id)?;
        let completion_scope = self
            .memory_write_transaction_scope()
            .with_conversation(leased.identity.conversation_id.clone());
        let has_soul_effect = !layer_mutations.is_empty()
            || !matches!(refresh_plan, SelfAuthoredCoreRefreshPlanV1::Skipped);
        let soul_plan = if has_soul_effect {
            self.plan_subject_soul_autonomous_store_mutation(
                SubjectSoulAutonomousStoreMutationInput {
                    base: &subject_soul_base,
                    operation_id: &autonomous_operation_id,
                    layer_mutations,
                    refresh_plan: &refresh_plan,
                    source_lineage,
                    additional_plan: autonomous_additional,
                    scope: completion_scope.clone(),
                    planned_at,
                },
            )
            .map_err(|error| Error::config("post_turn.subject_soul", error.to_string()))?
        } else {
            mutation_plan.merge(autonomous_additional)?;
            None
        };
        let semantic_governance = semantic_report_from_atomic_refresh(long_term_refresh.as_ref());
        let decision_summary =
            PostTurnGovernanceDecisionSummaryV1::from_semantic_report(&semantic_governance)?;
        let completed = crate::learning::commit_under_governance_authority(authority, || {
            let scoped = store_platform.with_scope(completion_scope);
            if let Some(soul_plan) = soul_plan {
                let completed = scoped.complete_governance_job_with_subject_soul_plan_governed(
                    &self.runtime_budget(),
                    &leased.job_id,
                    &request.lease_owner,
                    request.lease_epoch,
                    decision_summary.clone(),
                    soul_plan,
                    mutation_plan.mutations,
                    mutation_plan.preconditions,
                    planned_at,
                )?;
                let _durable_soul_result = completed.soul;
                Ok(completed.job)
            } else {
                scoped.complete_governance_job_with_memory_plan_governed(
                    &self.runtime_budget(),
                    &leased.job_id,
                    &request.lease_owner,
                    request.lease_epoch,
                    decision_summary,
                    mutation_plan.mutations,
                    mutation_plan.preconditions,
                    planned_at,
                )
            }
        })?;
        Ok(MemoryGovernanceJobRunReport {
            job: completed,
            private_garden_self_work,
            semantic_governance,
        })
    }

    pub(super) fn validate_governance_job_runtime_scope(
        &self,
        job: &PostTurnGovernanceJob,
    ) -> Result<()> {
        if job.identity.memory_space_id != self.config.memory_space_id
            || job.identity.mounted_subject_id != self.config.subject_id
            || job.identity.channel_id != self.config.scope.channel
            || job.identity.chat_id != self.config.scope.chat_id
        {
            return Err(Error::config(
                "post_turn_governance_scope",
                "governance job identity differs from mounted runtime",
            ));
        }
        Ok(())
    }

    pub(crate) fn governance_now_secs(&self) -> u64 {
        self.config.clock.now_secs()
    }

    pub(crate) fn learning_wake_identity(&self) -> Result<crate::MemoryLearningAttachmentIdentity> {
        let store = &self.config.store_platform;
        Ok(crate::MemoryLearningAttachmentIdentity::new(
            store.learning_store_authority_digest(),
            format!(
                "sha256:{}",
                self.config.subject_authority_stamp.authority_digest
            ),
            self.config.memory_space_id.clone(),
            self.config.subject_id.clone(),
            self.config.scope.channel.clone(),
            self.config.scope.chat_id.clone(),
        ))
    }

    pub(crate) fn governance_attachment_identity(
        &self,
    ) -> Result<crate::MemoryLearningAttachmentIdentity> {
        let identity = self.learning_wake_identity()?;
        self.ensure_subject_authority()?;
        Ok(identity)
    }

    pub fn learning_service_status_authority(
        &self,
    ) -> Result<crate::MemoryLearningServiceStatusAuthority> {
        self.ensure_visible("inspect.learning_service", self.capabilities.inspection)?;
        self.exact_system_governor_actor("memory_learning_status_authority")?;
        Ok(crate::MemoryLearningServiceStatusAuthority::new(
            self.governance_attachment_identity()?,
        ))
    }

    pub fn learning_service_control_authorities(
        &self,
    ) -> Result<crate::MemoryLearningServiceControlAuthorities> {
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        let governor = self.exact_system_governor_actor("memory_learning_control_authority")?;
        let identity = self.governance_attachment_identity()?;
        Ok(crate::MemoryLearningServiceControlAuthorities::new(
            crate::MemoryLearningServiceControlAuthority::new(
                identity.clone(),
                crate::MemoryLearningServiceControlOperation::CredentialRecovery,
                governor.clone(),
            ),
            crate::MemoryLearningServiceControlAuthority::new(
                identity,
                crate::MemoryLearningServiceControlOperation::ProviderPermissionRecovery,
                governor,
            ),
        ))
    }

    pub(super) fn exact_system_governor_actor(&self, stage: &'static str) -> Result<String> {
        let governor = self.active_governing_system_subject(stage)?;
        if self.config.scoped_runtime.actor_subject_id != governor {
            return Err(Error::config(
                stage,
                "exact active governing SystemGovernor actor is required",
            ));
        }
        Ok(governor)
    }

    /// Current composition-root authority, shared by direct control and sealed
    /// delegated submissions. Possessing an old grant never replaces this edge.
    pub(super) fn active_governing_system_subject(&self, stage: &'static str) -> Result<String> {
        let registry = &self.config.subject_registry;
        let graph = &self.config.subject_relationship_graph;
        if !registry.validate_contract().accepted
            || !graph.validate_against_registry(registry).accepted
        {
            return Err(Error::config(
                stage,
                "subject registry or relationship graph requires repair",
            ));
        }
        let governor = registry
            .system_governor()
            .ok_or_else(|| Error::config(stage, "SystemGovernor is not registered"))?;
        if governor.lifecycle_state != SubjectLifecycleState::Active
            || !graph.edges.iter().any(|edge| {
                edge.kind == SubjectRelationshipKind::Governs
                    && edge.from_subject_id == governor.subject_id
                    && edge.to_subject_id == self.config.scoped_runtime.mounted_subject_id
            })
        {
            return Err(Error::config(
                stage,
                "exact active governing SystemGovernor actor is required",
            ));
        }
        Ok(governor.subject_id.clone())
    }

    pub fn learning_attachment_status_authority(
        &self,
    ) -> Result<crate::MemoryLearningAttachmentStatusAuthority> {
        self.ensure_visible("inspect.learning_attachment", self.capabilities.inspection)?;
        let actor = self
            .config
            .subject_registry
            .subject(&self.config.scoped_runtime.actor_subject_id)
            .ok_or_else(|| {
                Error::config(
                    "memory_learning_status_authority",
                    "inspection actor is not registered",
                )
            })?;
        if actor.lifecycle_state != SubjectLifecycleState::Active
            || actor.subject_id != self.config.scoped_runtime.mounted_subject_id
        {
            return Err(Error::config(
                "memory_learning_status_authority",
                "exact active mounted-subject inspection authority is required",
            ));
        }
        Ok(crate::MemoryLearningAttachmentStatusAuthority::new(
            self.governance_attachment_identity()?,
        ))
    }

    pub(crate) fn revalidate_governance_egress_authority(
        &self,
        job_id: &str,
        lease_owner: &str,
        lease_epoch: u64,
    ) -> Result<()> {
        let store_platform = &self.config.store_platform;
        let job = store_platform
            .governance_store()
            .read_job(job_id)?
            .ok_or_else(|| {
                Error::not_found(
                    "post_turn_governance_disclosure",
                    "governance job not found",
                )
            })?;
        self.validate_governance_job_runtime_scope(&job)?;
        if job.lease_owner.as_deref() != Some(lease_owner) || job.lease_epoch != lease_epoch {
            return Err(Error::conflict(
                "post_turn_governance_disclosure",
                "network disclosure lease is stale",
            ));
        }
        self.ensure_governance_disclosure_authority(store_platform, &job)
    }

    pub(super) fn load_governance_transcript(
        &self,
        job: &PostTurnGovernanceJob,
    ) -> Result<TranscriptTurnRecord> {
        let key = ConversationKey::new(
            &job.identity.memory_space_id,
            &job.identity.channel_id,
            &job.identity.conversation_id,
        )?;
        self.config
            .platform
            .conversation_transcript_store()
            .get_turn(
                &key,
                &job.identity.mounted_subject_id,
                &job.identity.turn_id,
            )?
            .ok_or_else(|| {
                Error::config(
                    "post_turn_governance_run",
                    "canonical transcript authority is missing",
                )
            })
    }

    pub(super) fn ensure_governance_disclosure_authority(
        &self,
        store_platform: &StorePlatform,
        leased: &PostTurnGovernanceJob,
    ) -> Result<()> {
        self.ensure_subject_authority()?;
        let current = store_platform
            .governance_store()
            .read_job(&leased.job_id)?
            .ok_or_else(|| {
                Error::not_found(
                    "post_turn_governance_disclosure",
                    "governance job not found",
                )
            })?;
        if current.lease_owner != leased.lease_owner || current.lease_epoch != leased.lease_epoch {
            return Err(Error::conflict(
                "post_turn_governance_disclosure",
                "network disclosure lease is stale",
            ));
        }
        if current.status != PostTurnGovernanceJobStatusV2::Leased
            || current.transcript_digest != leased.transcript_digest
            || current
                .lease_until
                .is_none_or(|lease_until| lease_until <= self.config.clock.now_secs())
        {
            return Err(Error::conflict(
                "post_turn_governance_disclosure",
                "governance disclosure authority is stale",
            ));
        }
        let authority = current.attempt_authority.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_disclosure",
                "leased governance job is missing attempt authority",
            )
        })?;
        if authority.privacy_authority != current.privacy_authority
            || authority.privacy_authority.exact_policy_digest != self.current_privacy_digest()
            || !self
                .config
                .privacy_policy
                .governance_model_disclosure_allowed
        {
            return Err(Error::conflict(
                "post_turn_governance_disclosure",
                "attempt privacy authority differs from pinned governance policy",
            ));
        }
        self.ensure_governance_transcript_claimable(store_platform, &current)
            .map(drop)
    }

    pub(super) fn ensure_governance_transcript_claimable(
        &self,
        store_platform: &StorePlatform,
        job: &PostTurnGovernanceJob,
    ) -> Result<TranscriptTurnRecord> {
        let record = self.load_governance_transcript(job)?;
        if matches!(
            record.lifecycle_state,
            TranscriptLifecycleState::Masked | TranscriptLifecycleState::RawDeleted
        ) || matches!(
            record.redaction_state,
            TranscriptRedactionState::Masked | TranscriptRedactionState::RawDeleted
        ) {
            let reason = if matches!(record.lifecycle_state, TranscriptLifecycleState::RawDeleted)
                || matches!(record.redaction_state, TranscriptRedactionState::RawDeleted)
            {
                "transcript_raw_deleted"
            } else {
                "transcript_masked"
            };
            store_platform.governance_store().cancel_governance_job(
                &self.runtime_budget(),
                &job.job_id,
                reason,
                self.config.clock.now_secs(),
            )?;
            return Err(Error::conflict(
                "post_turn_governance_claim",
                "canonical transcript no longer permits governance",
            ));
        }
        Self::verify_governance_transcript_commitment(job, &record)?;
        record.require_source_scope()?.authorize_learning_worker(
            &self.config.subject_registry,
            &self.config.scoped_runtime,
        )?;
        Ok(record)
    }

    pub(super) fn verify_governance_transcript_commitment(
        job: &PostTurnGovernanceJob,
        record: &TranscriptTurnRecord,
    ) -> Result<()> {
        if record.session_chat_id != job.identity.chat_id
            || record.sequence != job.transcript_sequence
            || post_turn_governance_transcript_digest(record)? != job.transcript_digest
        {
            return Err(Error::conflict(
                "post_turn_governance_claim",
                "canonical transcript authority differs from the durable intent",
            ));
        }
        Ok(())
    }
}

impl MemoryRuntime {
    pub fn run_retention_compaction(
        &self,
        request: MemoryRetentionCompactionRequest,
    ) -> Result<MemoryRetentionCompactionReport> {
        self.ensure_visible(
            "maintain.retention_compaction",
            self.capabilities.maintenance,
        )?;
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Maintain,
            RuntimeLifecycleTrigger::OperatorRequested,
            self.mode_input_for_request(request.mode_input, request.pressure),
        );
        if lifecycle.admission.disposition != RuntimeLifecycleDisposition::ExecuteNow {
            let lifecycle_report = self.finish_lifecycle_success(
                lifecycle,
                RuntimeLifecycleEventKind::RuntimeLifecycle,
                RuntimeLifecycleEffect::Noop,
                false,
                "retention_compaction_not_executed",
            )?;
            let retention_quota = self.retention_quota_report();
            return Ok(MemoryRetentionCompactionReport {
                owner: "sdk.runtime".to_string(),
                executed: false,
                hygiene: Default::default(),
                long_term_records_before: 0,
                long_term_records_after: 0,
                destructive_deletes_performed: false,
                host_direct_deletion_allowed: Some(false),
                fail_closed_repair: retention_quota.fail_closed_repair,
                transaction: None,
                retention_quota,
                lifecycle_report,
            });
        }
        let platform = self.config.platform.as_ref();
        let session_store = self.transcript_backed_session_store(
            platform.conversation_transcript_store(),
            TranscriptReplayView::OperatorAudit,
        );
        let memory_store = platform.memory_store();
        let session_summary_store = platform.session_summary_store();
        let turn_ledger_store = platform.turn_ledger_store();
        let long_term_memory_store = self.governed_fact_view();
        let skill_storage = platform.skill_storage();
        let before_count = long_term_memory_store.count().unwrap_or(0);
        let planning_long_term = PlanningLongTermMemoryStore::new(
            &long_term_memory_store,
            &self.config.scoped_runtime.actor_subject_id,
            self.long_term_sources(None),
        )?;
        let hygiene = run_memory_retention_compaction(
            MemoryHygieneContext {
                controls: self.subject_registry().learning_controls(self.subject_id()),
                session_store: session_store.as_ref(),
                session_summary_store: session_summary_store.as_ref(),
                memory_store: memory_store.as_ref(),
                turn_ledger_store: turn_ledger_store.as_ref(),
                long_term_memory_store: &long_term_memory_store,
                skill_storage: skill_storage.as_ref(),
            },
            &self.config.scope.chat_id,
            self.memory_profile(),
            self.config.clock.now_secs(),
        );
        self.validate_long_term_entry_subject_visibility_registry_membership(
            &hygiene.planned_long_term_entries,
        )?;
        planning_long_term.stage_entries(&hygiene.planned_long_term_entries)?;
        let planned_after_count =
            LongTermMemoryStore::count(&planning_long_term).unwrap_or(before_count);
        let mut mutation_plan = planning_long_term.into_plan(
            &self.config.memory_space_id,
            &self.config.memory_space_id,
            &self.config.store_platform,
            self.runtime_budget()
                .governed_state_budget
                .max_retained_long_term_revisions_per_owner,
        )?;
        let facet_plan = self.plan_long_term_facet_index_mutations_for_store_mutations(
            &mutation_plan.mutations,
            &mutation_plan.preconditions,
        )?;
        mutation_plan.merge(facet_plan)?;
        let changed = hygiene.daily_notes_aggregated > 0
            || hygiene.factual_metadata_updates > 0
            || hygiene.factual_evidence_compacted > 0
            || hygiene.runtime_skill_governance.merged > 0
            || hygiene.runtime_skill_governance.pruned > 0
            || hygiene.runtime_skill_governance.stale_marked > 0
            || hygiene.runtime_skill_governance.low_value_marked > 0
            || hygiene.runtime_skill_governance.retired_marked > 0;
        let payload = [
            ("long_term_records_before", before_count.to_string()),
            ("long_term_records_after", planned_after_count.to_string()),
            (
                "factual_evidence_compacted",
                hygiene.factual_evidence_compacted.to_string(),
            ),
            ("host_direct_deletion_allowed", "false".to_string()),
        ];
        let (lifecycle_report, transaction) = if mutation_plan.mutations.is_empty() {
            (
                self.finish_lifecycle_success_with_payload(
                    lifecycle,
                    RuntimeLifecycleEventKind::RuntimeLifecycle,
                    RuntimeLifecycleEffect::RunMaintenance,
                    changed,
                    "retention_compaction_completed",
                    &payload,
                )?,
                None,
            )
        } else {
            let (lifecycle_report, transaction) =
                self.commit_memory_write_transaction(MemoryWriteTransactionCommit {
                    lifecycle,
                    operation: "maintain.retention_compaction",
                    lifecycle_kind: RuntimeLifecycleEventKind::RuntimeLifecycle,
                    lifecycle_effect: RuntimeLifecycleEffect::RunMaintenance,
                    changed,
                    summary: "retention_compaction_completed".to_string(),
                    extra_payload: &payload,
                    plan: mutation_plan,
                    changed_count: hygiene
                        .factual_metadata_updates
                        .saturating_add(hygiene.factual_evidence_compacted),
                })?;
            (lifecycle_report, Some(transaction))
        };
        let after_count = long_term_memory_store.count().unwrap_or(before_count);
        let retention_quota = self.retention_quota_report();
        Ok(MemoryRetentionCompactionReport {
            owner: "sdk.runtime".to_string(),
            executed: true,
            retention_quota: retention_quota.clone(),
            hygiene,
            long_term_records_before: before_count,
            long_term_records_after: after_count,
            destructive_deletes_performed: false,
            host_direct_deletion_allowed: Some(false),
            fail_closed_repair: retention_quota.fail_closed_repair,
            transaction,
            lifecycle_report,
        })
    }

    pub fn inspect(&self, request: MemoryInspectionRequest) -> Result<MemoryInspectionReport> {
        self.ensure_visible("inspect", self.capabilities.inspection)?;
        let runtime_budget = self.runtime_budget();
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Inspect,
            RuntimeLifecycleTrigger::OperatorRequested,
            self.mode_input_for_request(request.mode_input, request.pressure),
        );
        let platform = self.config.platform.as_ref();
        let session_store = self.transcript_backed_session_store(
            platform.conversation_transcript_store(),
            TranscriptReplayView::OperatorAudit,
        );
        let memory_store = platform.memory_store();
        let session_summary_store = platform.session_summary_store();
        let long_term_memory_store = self.governed_fact_view();
        let active_work_store = platform.active_work_store();
        let continuity_capsule_store = platform.continuity_capsule_store();
        let turn_ledger_store = platform.turn_ledger_store();
        let skill_storage = platform.skill_storage();
        let task_run_store = platform.task_run_store();
        let task_learning_store = platform.task_learning_store();
        let recent = session_store.load_recent(&self.config.scope.chat_id, 16)?;
        let summary = session_summary_store.get(&self.config.scope.chat_id)?;
        let working = inspect_working_recall(WorkingRecallInspectionInput {
            chat_id: &self.config.scope.chat_id,
            query: &request.query,
            summary_text: summary.as_deref(),
            recent: &recent,
            system_max_len: runtime_budget
                .projection_source_budget
                .context_assembly_max_chars,
            now_secs: self.config.clock.now_secs(),
            profile: self.memory_profile(),
            current_channel: Some(&self.config.scope.channel),
            session_store: session_store.as_ref(),
            memory_store: memory_store.as_ref(),
            long_term_memory_store: &long_term_memory_store,
            active_work_store: Some(active_work_store.as_ref()),
            continuity_capsule_store: continuity_capsule_store.as_ref(),
            turn_ledger_store: turn_ledger_store.as_ref(),
            skill_storage: None,
            task_run_store: Some(task_run_store.as_ref()),
            task_learning_store: Some(task_learning_store.as_ref()),
        });
        let hygiene_long_term = PlanningLongTermMemoryStore::new(
            &long_term_memory_store,
            &self.config.scoped_runtime.actor_subject_id,
            self.long_term_sources(None),
        )?;
        let hygiene = inspect_memory_hygiene(
            MemoryHygieneContext {
                controls: self.subject_registry().learning_controls(self.subject_id()),
                session_store: session_store.as_ref(),
                session_summary_store: session_summary_store.as_ref(),
                memory_store: memory_store.as_ref(),
                turn_ledger_store: turn_ledger_store.as_ref(),
                long_term_memory_store: &hygiene_long_term,
                skill_storage: skill_storage.as_ref(),
            },
            &self.config.scope.chat_id,
            self.memory_profile(),
            self.config.clock.now_secs(),
        );
        let deferred_governance = self.deferred_governance_report()?;
        let (verified_soul_stores, verified_soul_read, soul_repair_reason) =
            self.load_verified_soul_for_inspect()?;
        let relationship_constitution_store = VerifiedSubjectSoulRelationshipRuntimeStore {
            mounted_subject_id: &self.config.scoped_runtime.mounted_subject_id,
            verified: verified_soul_read.as_ref().filter(|read| {
                read.head.as_ref().is_none_or(|head| {
                    matches!(
                        head.state,
                        SubjectSoulLifecycleStateV1::Unseeded | SubjectSoulLifecycleStateV1::Active
                    )
                })
            }),
        };
        let soul_stores = bm_core::platform::MemoryOperatorSoulStores {
            self_model_store: &verified_soul_stores,
            self_authored_core_store: &verified_soul_stores,
            core_revision_ledger_store: &verified_soul_stores,
            self_continuity_store: &verified_soul_stores,
            relationship_constitution_store: &relationship_constitution_store,
            relationship_portfolio_store: &verified_soul_stores,
            relationship_topology_store: &verified_soul_stores,
            outer_voice_store: &verified_soul_stores,
            mental_privacy_store: &verified_soul_stores,
            felt_significance_store: &verified_soul_stores,
            temperament_continuity_store: &verified_soul_stores,
            inner_conflict_store: &verified_soul_stores,
            turn_continuity_evidence_store: &verified_soul_stores.persona,
            soul_repair_reason,
        };
        self.audit("inspect", true, "inspection_completed");
        let surface = bm_core::platform::build_memory_operator_surface_with_capabilities(
            platform,
            &self.config.scoped_runtime.mounted_subject_id,
            &long_term_memory_store,
            &soul_stores,
            self.capabilities.export.visible || self.capabilities.import.visible,
            None,
        )?;
        let diagnosis = build_runtime_lifecycle_diagnosis(&surface);
        let lifecycle_report = self.finish_lifecycle_success(
            lifecycle,
            RuntimeLifecycleEventKind::OperatorAction,
            RuntimeLifecycleEffect::Inspect,
            false,
            "inspection_completed",
        )?;
        let safe_actions_available = diagnosis.safe_actions_available.clone();
        let operator_action_report = RuntimeOperatorActionReport {
            action: RuntimeOperatorAction::InspectMemoryStatus,
            accepted: true,
            lifecycle: lifecycle_report.clone(),
            surface,
            diagnosis,
            safe_actions_available,
        };
        Ok(MemoryInspectionReport {
            working,
            hygiene,
            deferred_governance,
            agent_skill_directory: self.config.agent_skill_registry.report(),
            agent_tool_registry: self.agent_tool_registry_report()?,
            capabilities: self.capabilities.clone(),
            operator_action_report,
            lifecycle_report,
        })
    }

    fn load_verified_soul_for_inspect(
        &self,
    ) -> Result<(
        VerifiedSubjectSoulProjectionStores,
        Option<SubjectSoulVerifiedStoreRead>,
        Option<String>,
    )> {
        let mounted = &self.config.scoped_runtime.mounted_subject_id;
        self.ensure_soul_authority(SubjectSoulSdkOperation::Read)
            .map_err(|_| Error::config("memory_inspect", "subject authority denied"))?;
        let owner = match self.subject_soul_owner_for_mounted(SubjectSoulSdkOperation::Read) {
            Ok(owner) => owner,
            Err(err)
                if err.key == SubjectSoulLifecycleErrorKey::AuthorityDenied
                    || err.disposition == SoulGovernanceSdkErrorDisposition::AuthorityRejected =>
            {
                return Err(Error::config("memory_inspect", "subject authority denied"));
            }
            Err(err)
                if err.key == SubjectSoulLifecycleErrorKey::TargetMustBeActiveAgentPersona
                    && self
                        .config
                        .subject_registry
                        .subject(mounted)
                        .is_some_and(|s| s.kind != SubjectKind::AgentPersona) =>
            {
                return Ok((
                    VerifiedSubjectSoulProjectionStores::empty(mounted),
                    None,
                    None,
                ));
            }
            Err(err)
                if err.key == SubjectSoulLifecycleErrorKey::RepairRequired
                    || err.disposition == SoulGovernanceSdkErrorDisposition::RepairRequired =>
            {
                return Ok((
                    VerifiedSubjectSoulProjectionStores::empty(mounted),
                    None,
                    Some(format!("subject_soul_repair_required:{:?}", err.key)),
                ));
            }
            Err(err) => {
                return Err(Error::config(
                    "memory_inspect",
                    format!("subject soul owner lookup failed: {:?}", err.key),
                ));
            }
        };
        let active_relationship_id = self
            .config
            .scoped_runtime
            .relationship_scope
            .as_ref()
            .map(|scope| scope.relationship_id.as_str());
        let read_result = self
            .config
            .store_platform
            .soul_store()
            .read_verified_subject_soul_for_autonomous_cycle(
                &owner.memory_space_id,
                &owner.soul_id,
                &SubjectSoulReadRequestV1 {
                    target_subject_id: owner.subject_id.clone(),
                    selector: SubjectSoulReadSelectorV1::Current,
                    view: SubjectSoulReadViewV1::RuntimePrivate,
                },
                active_relationship_id,
                &self.runtime_budget(),
            )
            .map_err(|error| map_subject_soul_store_failure(SubjectSoulSdkOperation::Read, error));
        match read_result {
            Ok(read) => {
                let source_hold_reason = match &read.outcome {
                    SubjectSoulReadOutcomeV1::Verified { view }
                        if view.state == SubjectSoulLifecycleStateV1::Active =>
                    {
                        match &view.source_read_availability {
                            bm_core::memory::SubjectSoulSourceReadAvailabilityV1::Available => None,
                            bm_core::memory::SubjectSoulSourceReadAvailabilityV1::RevisionSourceWithdrawn => {
                                Some("subject_soul_repair_required:RevisionSourceWithdrawn".to_string())
                            }
                            bm_core::memory::SubjectSoulSourceReadAvailabilityV1::SourceReviewPending { .. } => {
                                Some("subject_soul_repair_required:SourceReviewPending".to_string())
                            }
                        }
                    }
                    _ => None,
                };
                let allowed = read.head.as_ref().is_none_or(|head| {
                    matches!(
                        head.state,
                        SubjectSoulLifecycleStateV1::Unseeded | SubjectSoulLifecycleStateV1::Active
                    )
                }) && source_hold_reason.is_none()
                    && match &read.outcome {
                        SubjectSoulReadOutcomeV1::Verified { view } => {
                            view.source_read_availability.permits_content()
                        }
                        SubjectSoulReadOutcomeV1::ImplicitUnseeded { .. } => true,
                        _ => false,
                    };
                let core = match &read.outcome {
                    SubjectSoulReadOutcomeV1::Verified { view }
                        if allowed && view.state == SubjectSoulLifecycleStateV1::Active =>
                    {
                        view.runtime_private_core.clone()
                    }
                    _ => None,
                };
                let include_layers = allowed
                    && matches!(
                        &read.outcome,
                        SubjectSoulReadOutcomeV1::Verified { view }
                            if view.state == SubjectSoulLifecycleStateV1::Active
                    );
                match VerifiedSubjectSoulProjectionStores::from_verified_read(
                    mounted,
                    &owner,
                    &read,
                    include_layers,
                    core,
                ) {
                    Ok(stores) => Ok((stores, Some(read), source_hold_reason)),
                    Err(err) => Ok((
                        VerifiedSubjectSoulProjectionStores::empty(mounted),
                        None,
                        Some(format!("subject_soul_repair_required:{err}")),
                    )),
                }
            }
            Err(err)
                if matches!(
                    err.key,
                    SubjectSoulLifecycleErrorKey::RepairRequired
                        | SubjectSoulLifecycleErrorKey::SourceReviewRequired
                        | SubjectSoulLifecycleErrorKey::RevisionSourceWithdrawn
                        | SubjectSoulLifecycleErrorKey::InvalidFoundingCharter
                ) || err.disposition == SoulGovernanceSdkErrorDisposition::RepairRequired =>
            {
                Ok((
                    VerifiedSubjectSoulProjectionStores::empty(mounted),
                    None,
                    Some(format!("subject_soul_repair_required:{:?}", err.key)),
                ))
            }
            Err(err)
                if err.key == SubjectSoulLifecycleErrorKey::AuthorityDenied
                    || err.disposition == SoulGovernanceSdkErrorDisposition::AuthorityRejected =>
            {
                Err(Error::config("memory_inspect", "subject authority denied"))
            }
            Err(err)
                if matches!(
                    err.key,
                    SubjectSoulLifecycleErrorKey::Archived | SubjectSoulLifecycleErrorKey::Deleted
                ) =>
            {
                Ok((
                    VerifiedSubjectSoulProjectionStores::empty(mounted),
                    None,
                    None,
                ))
            }
            Err(err) => Err(Error::config(
                "memory_inspect",
                format!("verified subject soul read failed: {:?}", err.key),
            )),
        }
    }

    pub fn replay(&self, request: MemoryReplayRequest) -> Result<MemoryReplayReport> {
        self.ensure_visible("replay", self.capabilities.replay)?;
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Replay,
            RuntimeLifecycleTrigger::ReplayInspection,
            RuntimeLifecycleModeInput::default(),
        );
        let turn_ledger_store = self.config.platform.turn_ledger_store();
        let inspection = inspect_intelligence_replay(
            turn_ledger_store.as_ref(),
            &request.chat_id,
            request.limit.max(1),
        )?;
        self.audit("replay", true, "replay_completed");
        Ok(MemoryReplayReport {
            chat_id: inspection.chat_id.clone(),
            inspection,
            lifecycle_report: self.finish_lifecycle_success(
                lifecycle,
                RuntimeLifecycleEventKind::RuntimeLifecycle,
                RuntimeLifecycleEffect::RunReplayInspection,
                false,
                "replay_completed",
            )?,
        })
    }

    pub fn commit_transcript(
        &self,
        mut request: MemoryTranscriptCommitRequest,
    ) -> Result<MemoryTranscriptCommitReport> {
        self.ensure_visible("write.transcript", self.capabilities.write)?;
        if let Some(names) = &self.config.names {
            names.bind_turn(&self.config.scoped_runtime, &mut request.turn);
        }
        validate_turn_scope(
            &self.config.scope,
            &self.config.scoped_runtime,
            &request.turn,
        )?;
        if self
            .visual_turn_persisted_taint(&request.turn.turn_id)?
            .is_some()
            || !self.visual_turn_sources(&request.turn.turn_id)?.is_empty()
        {
            return Err(Error::config(
                "visual_transcript_commit",
                "visual turn cannot bypass governed retention and source lineage",
            ));
        }
        let conversation_alias = self.conversation_alias_from_delta(&request.turn)?;
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Maintain,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
        );
        let key = ConversationKey::from_delta(&self.config.memory_space_id, &request.turn)?;
        let platform = self.config.platform.as_ref();
        let transcript_store = platform.conversation_transcript_store();
        let core_report = commit_canonical_turn_delta_with_transcript(
            transcript_store.as_ref(),
            &self.config.memory_space_id,
            &request.turn,
            CanonicalTurnTranscriptCommitOptions {
                host_refs: request.host_refs,
                learning_evidence: None,
                conversation_alias: conversation_alias.clone(),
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
        let changed = core_report.session_commit.committed
            || core_report
                .transcript_commit
                .as_ref()
                .is_some_and(|report| report.committed);
        if core_report.transcript_commit.is_some() {
            if let Some(alias) = conversation_alias.as_ref() {
                self.remember_committed_conversation_id(&alias.conversation_id);
            }
        }
        self.audit("write.transcript", true, "transcript_commit_completed");
        Ok(MemoryTranscriptCommitReport {
            key,
            session_commit: core_report.session_commit,
            transcript_commit: core_report.transcript_commit,
            lifecycle_report: self.finish_lifecycle_success(
                lifecycle,
                RuntimeLifecycleEventKind::RuntimeLifecycle,
                RuntimeLifecycleEffect::RunMaintenance,
                changed,
                "transcript_commit_completed",
            )?,
        })
    }

    pub fn replay_transcript(
        &self,
        request: MemoryTranscriptReplayRequest,
    ) -> Result<MemoryTranscriptReplayReport> {
        self.ensure_visible(
            "replay.transcript",
            self.transcript_replay_visibility(request.view),
        )?;
        self.ensure_runtime_memory_space("replay.transcript", &request.memory_space_id)?;
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Replay,
            RuntimeLifecycleTrigger::ReplayInspection,
            RuntimeLifecycleModeInput::default(),
        );
        let key = ConversationKey::new(
            request.memory_space_id,
            request.channel_id,
            request.conversation_id,
        )?;
        let transcript_store = self.config.platform.conversation_transcript_store();
        let runtime_budget = self.runtime_budget();
        let limit = transcript_replay_limit(&runtime_budget, request.limit);
        let disclosure = self.transcript_query_governance_context_digest(
            TranscriptCursorOperationKind::Replay,
            self.transcript_replay_visibility(request.view),
            request.view,
        )?;
        let (mut slice, next_cursor, has_more) = transcript_store.redacted_replay_page(
            &key,
            &self.transcript_access_scope()?,
            request.cursor.as_deref(),
            limit,
            request.view,
            &disclosure,
        )?;
        if request.view == bm_core::memory::TranscriptReplayView::ModelContext {
            slice.turns.retain(|turn| {
                turn.delivery_status != bm_core::memory::MemoryTurnDeliveryStatus::IncompleteStream
            });
        }
        apply_transcript_governance_budget_to_slice(
            &mut slice,
            runtime_budget.transcript_governance_budget,
        );
        self.audit("replay.transcript", true, "transcript_replay_completed");
        Ok(MemoryTranscriptReplayReport {
            slice,
            next_cursor,
            has_more,
            lifecycle_report: self.finish_lifecycle_success(
                lifecycle,
                RuntimeLifecycleEventKind::RuntimeLifecycle,
                RuntimeLifecycleEffect::RunReplayInspection,
                false,
                "transcript_replay_completed",
            )?,
        })
    }

    pub fn search_transcripts(
        &self,
        request: MemoryTranscriptSearchRequest,
    ) -> Result<MemoryTranscriptSearchReport> {
        self.ensure_transcript_query_visible(
            "query.transcript.search",
            self.capabilities.transcript_search,
            request.view,
        )?;
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Replay,
            RuntimeLifecycleTrigger::ReplayInspection,
            RuntimeLifecycleModeInput::default(),
        );
        let runtime_budget = self.runtime_budget();
        let query_budget = runtime_budget.transcript_governance_budget.query_budget();
        let governance_context_digest = self.transcript_query_governance_context_digest(
            TranscriptCursorOperationKind::Search,
            self.capabilities.transcript_search,
            request.view,
        )?;
        if request.query_text.len() > query_budget.query_max_bytes
            || request.query_text.chars().count() > query_budget.query_max_chars
        {
            return Err(Error::config(
                "query.transcript.search",
                "search_query_exceeds_runtime_budget",
            ));
        }
        let normalized = TranscriptSearchNormalizerV1::normalize(&request.query_text)?;
        if normalized.terms.len() > query_budget.query_max_terms {
            return Err(Error::config(
                "query.transcript.search",
                "search_query_exceeds_runtime_term_budget",
            ));
        }
        let scope = match request.scope {
            MemoryTranscriptSearchScope::MountedSubject { channel_id } => {
                TranscriptSearchScope::MountedSubject {
                    memory_space_id: self.config.memory_space_id.clone(),
                    channel_id,
                }
            }
            MemoryTranscriptSearchScope::ExactConversation {
                channel_id,
                conversation_id,
            } => TranscriptSearchScope::ExactConversation {
                key: ConversationKey::new(
                    self.config.memory_space_id.clone(),
                    channel_id,
                    conversation_id,
                )?,
            },
        };
        let query = TranscriptSearchQuery {
            view: request.view,
            range: request.range,
            scope,
            governance_context_digest,
            query: normalized,
            sort: request.sort,
            lifecycle: request.lifecycle,
            limit: request.limit.max(1).min(query_budget.result_page_size),
            cursor: request.cursor,
        };
        query.validate()?;
        let mounted_subject_id = &self.config.scoped_runtime.mounted_subject_id;
        let transcript_store = self.config.platform.conversation_transcript_store();
        let candidates = transcript_store.search_transcript(mounted_subject_id, &query)?;
        candidates.validate_for_query(mounted_subject_id, &query)?;
        if candidates.candidates.len() > query_budget.candidate_hydration_limit {
            return Err(Error::config(
                "query.transcript.search",
                "search_candidate_hydration_budget_exceeded",
            ));
        }
        let scope = self.transcript_access_scope()?;
        let mut hits = Vec::with_capacity(candidates.candidates.len());
        for candidate in candidates.candidates {
            if !scope.permits_turn(&candidate.record)
                || !transcript_record_matches_search_lifecycle(&candidate.record, query.lifecycle)
                || !candidate.record.is_searchable_for_presentation()
            {
                continue;
            }
            let raw_message = transcript_message_by_id(&candidate.record, &candidate.message_id)
                .ok_or_else(|| {
                    Error::config(
                        "query.transcript.search",
                        "search_candidate_message_not_in_turn",
                    )
                })?;
            let redacted = redacted_transcript_candidate_slice(
                transcript_store.as_ref(),
                &candidate.record.key,
                mounted_subject_id,
                std::slice::from_ref(&candidate.record),
                request.view,
            )?;
            let Some(redacted_message) =
                redacted_transcript_message_by_id(&redacted, &candidate.message_id)
            else {
                continue;
            };
            let Some(content) = redacted_message
                .content
                .as_deref()
                .filter(|_| !redacted_message.redacted)
            else {
                continue;
            };
            let excerpt = TranscriptSearchNormalizerV1::excerpt(
                content,
                &query.query,
                query_budget.excerpt_max_chars,
            )?;
            if excerpt.highlights.is_empty() {
                continue;
            }
            let locator = bm_core::memory::TranscriptLocator::new(
                candidate.record.key.clone(),
                mounted_subject_id.clone(),
                candidate.record.turn_id.clone(),
                Some(candidate.message_id),
                candidate.record.sequence,
                raw_message.observed_at,
            )?;
            let anchor = bm_core::memory::TranscriptAnchor::new(
                locator.clone(),
                candidate.head_revision,
                candidate.head_digest,
            )?;
            hits.push(bm_core::memory::TranscriptSearchHit {
                locator,
                role: redacted_message.role.clone(),
                actor: redacted_message.actor.clone(),
                excerpt,
                score: candidate.score,
                anchor,
            });
        }
        self.audit(
            "query.transcript.search",
            true,
            "transcript_search_completed",
        );
        Ok(MemoryTranscriptSearchReport {
            page: bm_core::memory::TranscriptSearchPage {
                hits,
                next_cursor: candidates.next_cursor,
                has_more: candidates.has_more,
                budget_applied: candidates.budget_applied,
            },
            lifecycle_report: self.finish_lifecycle_success(
                lifecycle,
                RuntimeLifecycleEventKind::RuntimeLifecycle,
                RuntimeLifecycleEffect::RunReplayInspection,
                false,
                "transcript_search_completed",
            )?,
        })
    }
}
