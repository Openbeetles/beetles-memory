#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

impl MemoryRuntime {
    pub(super) fn run_post_turn_governance_after_commit(
        &self,
        http: &mut (dyn LlmHttpClient + '_),
        governance_llm: &(dyn CoreLlmClient + Send + Sync + '_),
        request: &MemoryTurnFinalizeRequest,
    ) -> Result<(
        MemoryMaintenanceReport,
        PostTurnPrivateGardenReport,
        PostTurnSemanticGovernanceReport,
    )> {
        let platform = self.config.platform.as_ref();
        let session_summary_store = platform.session_summary_store();
        let finalize_user_content = latest_user_content(&request.turn);
        let finalize_assistant_content = assistant_content(&request.turn);
        let turn_ingress = request.turn.source.ingress;
        let turn_channel = request.turn.source.channel.clone();
        let external_content_used = request.turn.external_content_used
            || request
                .turn
                .tool_observations
                .iter()
                .any(|observation| observation.external_content);
        let pressure = request.pressure;

        let maintenance = self.maintain(
            http,
            governance_llm,
            MemoryMaintenanceRequest {
                ingress: request.turn.source.ingress,
                user_content: finalize_user_content.clone(),
                reply_content: finalize_assistant_content.clone().unwrap_or_default(),
                tool_calls: request.learning.tool_call_count,
                external_content_used,
                pressure: request.pressure,
                mode_input: request.mode_input,
            },
        )?;
        let mut subject_soul_base =
            self.read_subject_soul_autonomous_planning_base("post_turn.subject_soul_snapshot")?;
        let key = ConversationKey::new(
            &self.config.memory_space_id,
            &request.turn.conversation.channel,
            request
                .turn
                .conversation
                .conversation_id
                .as_deref()
                .unwrap_or(&request.turn.conversation.chat_id),
        )?;
        let transcript = platform
            .conversation_transcript_store()
            .get_turn(&key, &request.turn.subject, &request.turn.turn_id)?
            .ok_or_else(|| {
                Error::config(
                    "post_turn.persona_evidence",
                    "signed source transcript is missing",
                )
            })?;
        if !transcript.permits_post_turn_learning() {
            return Err(Error::conflict(
                "post_turn.persona_evidence",
                "signed source is no longer available",
            ));
        }
        let controls = transcript
            .learning_ceiling
            .intersect(subject_soul_base.learning_controls);
        subject_soul_base.learning_controls = controls;
        if self.turn_permits_soul_learning(&subject_soul_base, request)? {
            subject_soul_base.turn_transcript = Some(transcript.clone());
        }
        let soul_model = super::subject_authority::AuthorizedModel::for_soul(
            self,
            governance_llm,
            &subject_soul_base,
            Some(&transcript),
        )?;
        let (private_garden_self_work, private_garden_soul, private_garden_additional) = self
            .plan_post_turn_private_garden(PostTurnPrivateGardenPlanningInput {
                base: &subject_soul_base,
                http,
                governance_llm: &soul_model,
                request,
                strict_model_contract: false,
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
        let initial_effects = self_runtime_initial_effects_from_private_garden_mutations(
            &subject_soul_base,
            &private_garden_layer_mutations,
        )?;
        let autonomous_operation_id = format!("post-turn-autonomous:{}", request.turn.turn_id);
        let planned_at = self.config.clock.now_secs();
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
            governance_llm: &soul_model,
            request,
        })?;
        let mut autonomous_additional = private_garden_additional;
        autonomous_additional
            .merge(self.plan_self_runtime_non_soul_effects(&planned_effects, planned_at)?)?;
        let has_soul_effect = !layer_mutations.is_empty()
            || !matches!(refresh_plan, SelfAuthoredCoreRefreshPlanV1::Skipped);
        if has_soul_effect {
            let soul_plan = self
                .plan_subject_soul_autonomous_store_mutation(
                    SubjectSoulAutonomousStoreMutationInput {
                        base: &subject_soul_base,
                        operation_id: &autonomous_operation_id,
                        layer_mutations,
                        refresh_plan: &refresh_plan,
                        source_lineage,
                        additional_plan: autonomous_additional,
                        scope: self.memory_write_transaction_scope(),
                        planned_at,
                    },
                )
                .map_err(|error| Error::config("post_turn.subject_soul", error.to_string()))?
                .ok_or_else(|| {
                    Error::config(
                        "post_turn.subject_soul",
                        "autonomous Soul effects produced no typed owner plan",
                    )
                })?;
            let store = self.config.store_platform.as_ref().ok_or_else(|| {
                Error::config(
                    "post_turn.subject_soul",
                    "autonomous Soul governance requires StorePlatform",
                )
            })?;
            let outcome = store
                .commit_subject_soul_mutation_with_runtime_budget(soul_plan, &self.runtime_budget())
                .map_err(|error| {
                    Error::config(
                        "post_turn.subject_soul",
                        error.into_store_error().to_string(),
                    )
                })?;
            if outcome.learning_work_enqueued() {
                self.notify_learning_wake_sinks();
            }
        } else if !autonomous_additional.mutations.is_empty() {
            self.commit_memory_mutation_batch(
                "post_turn.self_runtime_non_soul",
                autonomous_additional,
            )?;
        }
        let memory_store = platform.memory_store();
        let long_term_memory_store = self.config.long_term_memory_read_store.clone();
        let extraction_state_store = platform.long_term_memory_extraction_state_store();
        let turn_ledger_store = platform.turn_ledger_store();
        let skill_storage = platform.skill_storage();
        let semantic_refresh_allowed = controls.learn_facts
            && turn_ingress == IngressKind::User
            && turn_channel != "cron"
            && !external_content_used
            && maintenance.long_term_refresh_enqueued
            && !finalize_user_content.trim().is_empty()
            && finalize_assistant_content
                .as_deref()
                .is_some_and(|content| !content.trim().is_empty());
        let long_term_refresh = if semantic_refresh_allowed {
            let store =
                self.config.store_platform.as_ref().ok_or_else(|| {
                    Error::config_code("long_term_source_authority", "missing_store")
                })?;
            let session_store = long_term_sources::GovernanceTurnSession::new(
                &self.config.scope.chat_id,
                &transcript,
                store.governance_source_message_count(&transcript)?,
            );
            let draft_admission_policy =
                self.long_term_draft_admission_policy(self.config.clock.now_secs())?;
            let (outcome, plan) = self.plan_long_term_memory_refresh_transactional(
                http,
                &super::subject_authority::AuthorizedModel::mounted(self, governance_llm),
                LongTermMemoryRefreshTransactionContext {
                    admitted_turn: &transcript,
                    chat_id: &self.config.scope.chat_id,
                    pressure,
                    profile: self.memory_profile(),
                    strict_model_contract: false,
                    memory_store: memory_store.as_ref(),
                    session_store: &session_store,
                    session_summary_store: session_summary_store.as_ref(),
                    long_term_memory_store: long_term_memory_store.as_ref(),
                    extraction_state_store: extraction_state_store.as_ref(),
                    turn_ledger_store: turn_ledger_store.as_ref(),
                    skill_storage: skill_storage.as_ref(),
                    draft_admission_policy: draft_admission_policy
                        .as_ref()
                        .map(|policy| policy as &dyn LongTermMemoryDraftAdmissionPolicy),
                },
            )?;
            if !plan.mutations.is_empty() {
                self.commit_memory_mutation_batch("post_turn.long_term_refresh", plan)?;
            }
            Some(outcome)
        } else {
            None
        };
        let semantic_governance =
            semantic_report_from_maintenance(&maintenance, long_term_refresh.as_ref());
        Ok((maintenance, private_garden_self_work, semantic_governance))
    }

    pub(super) fn finalize_turn_without_maintenance(
        &self,
        session_commit: bm_core::memory::SessionTurnCommitReport,
        transcript_commit: Option<bm_core::memory::TranscriptCommitReport>,
        request: &MemoryTurnFinalizeRequest,
        reason: &'static str,
    ) -> Result<MemoryTurnFinalizeReport> {
        let (memory_consolidation, procedural_learning) =
            self.ensure_post_turn_learning_intents(request, transcript_commit.as_ref(), reason)?;
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Maintain,
            RuntimeLifecycleTrigger::PostReply,
            self.mode_input_for_request(request.mode_input, request.pressure),
        );
        let lifecycle_report = self.finish_lifecycle_success_with_payload(
            lifecycle,
            RuntimeLifecycleEventKind::RuntimeLifecycle,
            RuntimeLifecycleEffect::Noop,
            session_commit.committed
                || transcript_commit
                    .as_ref()
                    .is_some_and(|report| report.committed),
            reason,
            &[
                ("finalize_request", "true".to_string()),
                ("finalize_committed", session_commit.committed.to_string()),
                (
                    "transcript_committed",
                    transcript_commit
                        .as_ref()
                        .is_some_and(|report| report.committed)
                        .to_string(),
                ),
                (
                    "deferred_governance_job",
                    memory_consolidation.job_id.is_some().to_string(),
                ),
            ],
        )?;
        Ok(MemoryTurnFinalizeReport {
            session_commit,
            transcript_commit,
            maintenance: None,
            private_garden_self_work: PostTurnPrivateGardenReport::skipped(reason),
            semantic_governance: PostTurnSemanticGovernanceReport::deferred(
                reason,
                "post_turn_governance",
            ),
            memory_consolidation,
            procedural_learning,
            lifecycle_report,
        })
    }

    pub(super) fn ensure_post_turn_learning_intents(
        &self,
        request: &MemoryTurnFinalizeRequest,
        transcript_commit: Option<&bm_core::memory::TranscriptCommitReport>,
        blocking_reason: &str,
    ) -> Result<(
        MemoryConsolidationReport,
        MemoryProceduralLearningIntentReport,
    )> {
        reject_legacy_governance_queue(self.config.platform.as_ref())?;
        let transcript_commit = transcript_commit.ok_or_else(|| {
            Error::config(
                "post_turn_governance_intent",
                "canonical transcript authority is required before queue admission",
            )
        })?;
        let key = ConversationKey::from_delta(&self.config.memory_space_id, &request.turn)?;
        if transcript_commit.key != key || transcript_commit.turn_id != request.turn.turn_id {
            return Err(Error::config(
                "post_turn_governance_intent",
                "transcript commit authority differs from finalize turn identity",
            ));
        }
        let record = self
            .config
            .platform
            .conversation_transcript_store()
            .get_turn(&key, &self.config.subject_id, &request.turn.turn_id)?
            .ok_or_else(|| {
                Error::config(
                    "post_turn_governance_intent",
                    "canonical transcript record is missing after commit",
                )
            })?;
        let visual_governance = !record.perception_source_uses.is_empty();
        let now_secs = self.config.clock.now_secs();
        if record.sequence != transcript_commit.sequence {
            return Err(Error::conflict(
                "post_turn_governance_intent",
                "transcript sequence differs from commit authority",
            ));
        }
        if !record.permits_post_turn_learning() {
            return Ok((
                MemoryConsolidationReport {
                    state: MemoryConsolidationState::NotScheduled,
                    job_id: None,
                    reason: "turn_ineligible_for_post_turn_learning".to_string(),
                },
                MemoryProceduralLearningIntentReport {
                    state: MemoryConsolidationState::NotScheduled,
                    job_id: None,
                    reason: "turn_ineligible_for_post_turn_learning".to_string(),
                },
            ));
        }
        let semantic_job = self.build_governance_job_from_transcript(
            &record,
            &request.turn.conversation.chat_id,
            request.learning.tool_call_count,
            blocking_reason,
            now_secs,
        )?;
        let procedural_job = if visual_governance {
            None
        } else {
            self.build_procedural_job_from_transcript(
                &record,
                &request.turn.conversation.chat_id,
                now_secs,
            )?
        };
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_intent",
                "durable governance intent requires StorePlatform-backed runtime",
            )
        })?;
        let scope = self
            .memory_write_transaction_scope()
            .with_conversation(key.conversation_id.clone());
        let (semantic_outcome, procedural_outcome) = ensure_durable_post_turn_learning_intents(
            store_platform,
            scope,
            &self.runtime_budget(),
            &semantic_job,
            procedural_job.as_ref(),
            now_secs,
            &[],
        )?;
        if semantic_outcome == GovernanceIntentEnsureOutcome::Created
            || procedural_outcome == Some(ProceduralIntentEnsureOutcome::Created)
        {
            self.notify_learning_wake_sinks();
        }
        let semantic_report = MemoryConsolidationReport {
            state: MemoryConsolidationState::Queued,
            job_id: Some(semantic_job.job_id),
            reason: match semantic_outcome {
                GovernanceIntentEnsureOutcome::Created => "governance_intent_created",
                GovernanceIntentEnsureOutcome::AlreadyPresent => {
                    "governance_intent_already_present"
                }
            }
            .to_string(),
        };
        let procedural_report = match (procedural_job, procedural_outcome) {
            (Some(job), Some(outcome)) => MemoryProceduralLearningIntentReport {
                state: MemoryConsolidationState::Queued,
                job_id: Some(job.job_id),
                reason: match outcome {
                    ProceduralIntentEnsureOutcome::Created => "procedural_intent_created",
                    ProceduralIntentEnsureOutcome::AlreadyPresent => {
                        "procedural_intent_already_present"
                    }
                }
                .to_string(),
            },
            _ => MemoryProceduralLearningIntentReport {
                state: MemoryConsolidationState::NotScheduled,
                job_id: None,
                reason: if visual_governance {
                    "visual_procedural_learning_not_admitted"
                } else {
                    "no_actionable_procedural_feedback"
                }
                .to_string(),
            },
        };
        Ok((semantic_report, procedural_report))
    }

    pub(super) fn build_governance_job_from_transcript(
        &self,
        record: &TranscriptTurnRecord,
        chat_id: &str,
        tool_calls: u32,
        blocking_reason: &str,
        now_secs: u64,
    ) -> Result<PostTurnGovernanceJob> {
        if record.key.memory_space_id != self.config.memory_space_id
            || record.key.channel_id != self.config.scope.channel
            || record.subject != self.config.subject_id
            || chat_id != self.config.scope.chat_id
        {
            return Err(Error::config(
                "post_turn_governance_intent",
                "canonical transcript differs from mounted runtime scope",
            ));
        }
        let identity = PostTurnGovernanceIdentityV2::new(
            &record.key.memory_space_id,
            &self.config.subject_id,
            &record.key.channel_id,
            chat_id,
            &record.key.conversation_id,
            &record.turn_id,
        )?;
        let runtime_binding_digest = self.current_runtime_binding_digest();
        let execution_binding = self
            .resolve_current_governance_binding()?
            .unwrap_or(PostTurnGovernanceExecutionBindingV1::Unbound);
        let job = PostTurnGovernanceJob::pending(
            identity,
            record.sequence,
            post_turn_governance_transcript_digest(record)?,
            runtime_binding_digest,
            execution_binding,
            PostTurnGovernancePrivacyAuthorityV1 {
                policy_schema_version: 1,
                exact_policy_digest: self.current_privacy_digest(),
            },
            record.candidate_ids.clone(),
            tool_calls,
            5,
            now_secs,
        )?;
        let _ = blocking_reason;
        job.validate()?;
        Ok(job)
    }

    pub(super) fn current_runtime_binding_digest(&self) -> String {
        sha256_field_digest(&[
            self.config.memory_space_id.as_bytes(),
            self.config.subject_id.as_bytes(),
            self.config.scope.channel.as_bytes(),
            self.config.scope.chat_id.as_bytes(),
            self.config.identity.agent_id.as_bytes(),
            self.memory_profile().as_str().as_bytes(),
        ])
    }

    pub(super) fn current_privacy_digest(&self) -> String {
        sha256_field_digest(&[&self.config.privacy_policy.disclosure_flags()])
    }

    pub fn install_governance_binding(
        &self,
        request: crate::MemoryGovernanceBindingInstallRequest,
    ) -> Result<crate::MemoryGovernanceBindingInstallReport> {
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_binding_snapshot",
                "binding installation requires StorePlatform-backed runtime",
            )
        })?;
        let now_secs = self.config.clock.now_secs();
        let snapshot = PostTurnGovernanceBindingSnapshotV1::new(
            request.source_owner_id,
            request.source_config_id,
            request.source_revision,
            request.protocol,
            request.endpoint,
            request.model_id,
            request.credential_reference,
            request.request_timeout_ms,
            request.max_input_tokens,
            request.max_output_tokens,
            request.provider_permission_generation,
            now_secs,
        )?;
        let snapshot = ensure_binding_snapshot(
            store_platform,
            self.memory_write_transaction_scope(),
            &self.runtime_budget(),
            &snapshot,
            now_secs,
        )?;
        let mut current = self
            .governance_current_binding
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let installed = Some(PostTurnGovernanceExecutionBindingV1::Bound {
            binding_id: snapshot.binding_id.clone(),
            binding_revision: snapshot.binding_revision,
        });
        let changed = *current != installed;
        *current = installed;
        drop(current);
        if changed {
            self.notify_learning_wake_sinks();
        }
        Ok(crate::MemoryGovernanceBindingInstallReport { binding: snapshot })
    }

    /// Stop assigning this provider to new jobs. Retained snapshots remain available for audit.
    pub fn clear_governance_binding(&self) {
        if self.ensure_subject_authority().is_err() {
            return;
        }
        self.governance_current_binding
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }

    pub(crate) fn governance_binding_snapshot_for_job(
        &self,
        job: &PostTurnGovernanceJob,
    ) -> Result<PostTurnGovernanceBindingSnapshotV1> {
        self.find_governance_binding_snapshot(job)?.ok_or_else(|| {
            Error::config(
                "post_turn_governance_binding_snapshot",
                "durable immutable binding snapshot is unavailable",
            )
        })
    }

    pub(crate) fn resolve_current_governance_binding(
        &self,
    ) -> Result<Option<PostTurnGovernanceExecutionBindingV1>> {
        if let Some(resolver) = &self.config.governance_binding_resolver {
            let Some(request) = resolver()? else {
                self.clear_governance_binding();
                return Ok(None);
            };
            if let Some(store_platform) = self.config.store_platform.as_ref() {
                let now_secs = self.config.clock.now_secs().max(1);
                let snapshot = PostTurnGovernanceBindingSnapshotV1::new(
                    request.source_owner_id,
                    request.source_config_id,
                    request.source_revision,
                    request.protocol,
                    request.endpoint,
                    request.model_id,
                    request.credential_reference,
                    request.request_timeout_ms,
                    request.max_input_tokens,
                    request.max_output_tokens,
                    request.provider_permission_generation,
                    now_secs,
                )?;
                let snapshot = match read_binding_snapshot(
                    store_platform,
                    &snapshot.binding_id,
                    snapshot.binding_revision,
                )? {
                    Some(existing) => existing,
                    None => ensure_binding_snapshot(
                        store_platform,
                        self.memory_write_transaction_scope(),
                        &self.runtime_budget(),
                        &snapshot,
                        now_secs,
                    )?,
                };
                let installed = PostTurnGovernanceExecutionBindingV1::Bound {
                    binding_id: snapshot.binding_id,
                    binding_revision: snapshot.binding_revision,
                };
                *self
                    .governance_current_binding
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(installed.clone());
                return Ok(Some(installed));
            }
        }
        Ok(self
            .governance_current_binding
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone())
    }

    pub(super) fn find_governance_binding_snapshot(
        &self,
        job: &PostTurnGovernanceJob,
    ) -> Result<Option<PostTurnGovernanceBindingSnapshotV1>> {
        let binding = match &job.execution_binding {
            bound @ PostTurnGovernanceExecutionBindingV1::Bound { .. } => Some(bound.clone()),
            PostTurnGovernanceExecutionBindingV1::Unbound => {
                self.resolve_current_governance_binding()?
            }
        };
        let Some(PostTurnGovernanceExecutionBindingV1::Bound {
            binding_id,
            binding_revision,
        }) = binding
        else {
            return Ok(None);
        };
        read_binding_snapshot(
            self.config.store_platform.as_ref().ok_or_else(|| {
                Error::config(
                    "post_turn_governance_binding_snapshot",
                    "binding resolution requires StorePlatform-backed runtime",
                )
            })?,
            &binding_id,
            binding_revision,
        )
    }

    pub fn register_learning_wake_sink(&self, sink: Arc<dyn crate::MemoryLearningWakeSink>) {
        if let Some(store) = &self.config.store_platform {
            if let Ok(identity) = self.learning_wake_identity() {
                store.learning_wake_registry.register(
                    identity,
                    crate::learning_wake::LearningWakeScopeMode::ExactScope,
                    sink,
                );
                return;
            }
        }
        let weak = Arc::downgrade(&sink);
        let mut sinks = self
            .learning_wake_sinks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sinks.retain(|registered| registered.strong_count() > 0);
        if !sinks.iter().any(|registered| registered.ptr_eq(&weak)) {
            sinks.push(weak);
        }
    }

    pub(super) fn notify_learning_wake_sinks(&self) {
        if let Some(store) = &self.config.store_platform {
            store
                .learning_wake_registry
                .notify(|| self.learning_wake_identity());
        }
        let live = {
            let mut sinks = self
                .learning_wake_sinks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let live = sinks.iter().filter_map(Weak::upgrade).collect::<Vec<_>>();
            sinks.retain(|registered| registered.strong_count() > 0);
            live
        };
        for sink in live {
            sink.wake();
        }
    }

    pub fn register_subject_learning_wake_sink(
        &self,
        sink: Arc<dyn crate::MemoryLearningWakeSink>,
    ) -> Result<()> {
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "memory_learning_attachment",
                "StorePlatform authority is unavailable",
            )
        })?;
        store.learning_wake_registry.register(
            self.governance_attachment_identity()?,
            crate::learning_wake::LearningWakeScopeMode::SubjectWide,
            sink,
        );
        Ok(())
    }

    pub fn deferred_governance_report(&self) -> Result<DeferredGovernanceQueueReport> {
        self.ensure_visible("inspect.deferred_governance", self.capabilities.inspection)?;
        let Some(store_platform) = self.config.store_platform.as_ref() else {
            return Ok(DeferredGovernanceQueueReport::default());
        };
        let conversation_id = self
            .last_conversation_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .or_else(|| self.config.scope.conversation_id.clone())
            .unwrap_or_else(|| self.config.scope.chat_id.clone());
        let identity = PostTurnGovernanceIdentityV2::new(
            &self.config.memory_space_id,
            &self.config.subject_id,
            &self.config.scope.channel,
            &self.config.scope.chat_id,
            conversation_id,
            "scope-report",
        )?;
        let Some(index) = read_governance_scope_index(store_platform, &identity.scope_id())? else {
            return Ok(DeferredGovernanceQueueReport::default());
        };
        let mut jobs = Vec::new();
        for reference in index
            .active_jobs
            .iter()
            .chain(index.recent_terminal_jobs.iter())
        {
            let job = read_governance_job(store_platform, &reference.job_id)?.ok_or_else(|| {
                Error::config(
                    "post_turn_governance_report",
                    "scope index references a missing governance job",
                )
            })?;
            self.validate_governance_job_runtime_scope(&job)?;
            if reference.state_revision != job.state_revision || reference.status != job.status {
                return Err(Error::conflict(
                    "post_turn_governance_report",
                    "scope index ref differs from governance job authority",
                ));
            }
            jobs.push(job);
        }
        Ok(build_deferred_governance_queue_report(&jobs, 16))
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    #[doc(hidden)]
    pub fn active_governance_jobs(
        &self,
        request: MemoryGovernanceActiveJobsRequest,
    ) -> Result<MemoryGovernanceActiveJobsReport> {
        self.active_governance_jobs_internal(request)
    }

    #[cfg(any(test, feature = "nonproduction-replay-harness"))]
    pub(crate) fn active_governance_jobs_internal(
        &self,
        request: MemoryGovernanceActiveJobsRequest,
    ) -> Result<MemoryGovernanceActiveJobsReport> {
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        const MAX_ACTIVE_JOB_PAGE: usize = 32;
        if request.limit == 0 || request.limit > MAX_ACTIVE_JOB_PAGE {
            return Err(Error::invalid_input(
                "post_turn_governance_active_jobs",
                "active governance job limit must be between 1 and 32",
            ));
        }
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_active_jobs",
                "active governance jobs require StorePlatform-backed runtime",
            )
        })?;
        let identity = PostTurnGovernanceIdentityV2::new(
            &self.config.memory_space_id,
            &self.config.subject_id,
            &self.config.scope.channel,
            &self.config.scope.chat_id,
            "runtime-scope-job-query",
            "runtime-scope-job-query",
        )?;
        let Some(index) = read_governance_scope_index(store_platform, &identity.scope_id())? else {
            return Ok(MemoryGovernanceActiveJobsReport {
                jobs: Vec::new(),
                has_more: false,
            });
        };
        let has_more = index.active_jobs.len() > request.limit;
        let mut jobs = Vec::with_capacity(index.active_jobs.len());
        for reference in &index.active_jobs {
            let job = read_governance_job(store_platform, &reference.job_id)?.ok_or_else(|| {
                Error::config(
                    "post_turn_governance_active_jobs",
                    "runtime scope index references a missing governance job",
                )
            })?;
            self.validate_governance_job_runtime_scope(&job)?;
            if reference.state_revision != job.state_revision || reference.status != job.status {
                return Err(Error::conflict(
                    "post_turn_governance_active_jobs",
                    "runtime scope index ref differs from governance job authority",
                ));
            }
            jobs.push(job);
        }
        let now_secs = self.config.clock.now_secs();
        jobs.sort_by(|left, right| {
            crate::semantic_discovery::active_job_order(left, right, now_secs)
        });
        jobs.truncate(request.limit);
        Ok(MemoryGovernanceActiveJobsReport { jobs, has_more })
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    #[doc(hidden)]
    pub fn prepare_governance_attempt_authority(
        &self,
        request: MemoryGovernanceAttemptAuthorityRequest,
    ) -> Result<MemoryGovernanceAttemptAuthorityReport> {
        self.prepare_governance_attempt_authority_internal(request)
    }

    pub(crate) fn prepare_governance_attempt_authority_internal(
        &self,
        request: MemoryGovernanceAttemptAuthorityRequest,
    ) -> Result<MemoryGovernanceAttemptAuthorityReport> {
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_attempt_authority",
                "attempt authority requires StorePlatform-backed runtime",
            )
        })?;
        let job = read_governance_job(store_platform, request.job_id.trim())?.ok_or_else(|| {
            Error::not_found(
                "post_turn_governance_attempt_authority",
                "governance job not found",
            )
        })?;
        self.validate_governance_job_runtime_scope(&job)?;
        if job.runtime_binding_digest != self.current_runtime_binding_digest() {
            return Err(Error::conflict(
                "post_turn_governance_attempt_authority",
                "governance job runtime binding differs from mounted runtime",
            ));
        }
        let transcript = self.ensure_governance_transcript_claimable(store_platform, &job)?;
        let current_privacy_digest = self.current_privacy_digest();
        if !self
            .config
            .privacy_policy
            .governance_model_disclosure_allowed
            || current_privacy_digest != job.privacy_authority.exact_policy_digest
        {
            return Err(Error::conflict(
                "post_turn_governance_attempt_authority",
                "current privacy authority differs from the pinned governance policy",
            ));
        }
        if job
            .execution_binding
            .revision()
            .is_some_and(|revision| request.binding_revision != revision)
        {
            return Err(Error::conflict(
                "post_turn_governance_attempt_authority",
                "requested execution binding revision differs from durable job authority",
            ));
        }
        let authority = PostTurnGovernanceAttemptAuthorityV3 {
            binding_id: request.binding_id.trim().to_string(),
            binding_revision: request.binding_revision,
            model_id: request.model_id.trim().to_string(),
            privacy_authority: job.privacy_authority.clone(),
            transcript_lifecycle_revision: transcript.updated_at.max(1),
            disclosure_authority_digest: sha256_field_digest(&[
                job.job_id.as_bytes(),
                job.transcript_digest.as_bytes(),
                request.binding_id.trim().as_bytes(),
                request.binding_revision.to_string().as_bytes(),
                request.model_id.trim().as_bytes(),
                job.privacy_authority.exact_policy_digest.as_bytes(),
                transcript.updated_at.to_string().as_bytes(),
            ]),
        };
        authority.validate()?;
        if let Some(pinned) = job.attempt_authority.as_ref() {
            if pinned != &authority {
                return Err(Error::conflict(
                    "post_turn_governance_attempt_authority",
                    "current execution authority differs from the first claimed attempt",
                ));
            }
        }
        Ok(MemoryGovernanceAttemptAuthorityReport { authority })
    }
}

impl MemoryRuntime {
    pub(crate) fn block_governance_job(
        &self,
        request: MemoryGovernanceJobBlockRequest,
    ) -> Result<MemoryGovernanceJobBlockReport> {
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_block",
                "governance job block requires StorePlatform-backed runtime",
            )
        })?;
        let before =
            read_governance_job(store_platform, request.job_id.trim())?.ok_or_else(|| {
                Error::not_found("post_turn_governance_block", "governance job not found")
            })?;
        self.validate_governance_job_runtime_scope(&before)?;
        let status = match request.kind {
            MemoryGovernanceBlockKind::Configuration => {
                PostTurnGovernanceJobStatusV2::BlockedConfiguration
            }
            MemoryGovernanceBlockKind::Capability => {
                PostTurnGovernanceJobStatusV2::BlockedCapability
            }
            MemoryGovernanceBlockKind::Policy => PostTurnGovernanceJobStatusV2::BlockedPolicy,
        };
        let job = block_governance_job(
            store_platform,
            self.memory_write_transaction_scope()
                .with_conversation(before.identity.conversation_id.clone()),
            &self.runtime_budget(),
            &before.job_id,
            status,
            &request.reason,
            request.execution_block_authority,
            self.config.clock.now_secs(),
        )?;
        Ok(MemoryGovernanceJobBlockReport { job })
    }

    #[cfg(test)]
    pub(crate) fn resume_governance_job(
        &self,
        request: MemoryGovernanceJobResumeRequest,
    ) -> Result<MemoryGovernanceJobResumeReport> {
        let job = *self.resume_governance_job_boxed(request)?;
        self.notify_learning_wake_sinks();
        Ok(MemoryGovernanceJobResumeReport { job })
    }

    pub(crate) fn resume_governance_job_boxed(
        &self,
        request: MemoryGovernanceJobResumeRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_resume",
                "governance job resume requires StorePlatform-backed runtime",
            )
        })?;
        let before =
            read_governance_job(store_platform, request.job_id.trim())?.ok_or_else(|| {
                Error::not_found("post_turn_governance_resume", "governance job not found")
            })?;
        self.validate_governance_job_runtime_scope(&before)?;
        let job = resume_governance_job(
            store_platform,
            self.memory_write_transaction_scope()
                .with_conversation(before.identity.conversation_id.clone()),
            &self.runtime_budget(),
            &before.job_id,
            self.config.clock.now_secs(),
        )?;
        Ok(Box::new(job))
    }

    pub fn governance_credential_changed(
        &self,
        request: crate::MemoryGovernanceCredentialChangedRequest,
    ) -> Result<crate::MemoryGovernanceCredentialChangedReport> {
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        if request.new_generation == 0
            || request.operation_id.trim().is_empty()
            || request.operation_id.trim() != request.operation_id
            || request.credential_ref_safe_id.len() != 71
            || !request.credential_ref_safe_id.starts_with("sha256:")
            || !request.credential_ref_safe_id[7..]
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(Error::invalid_input(
                "post_turn_governance_credential_resume",
                "canonical safe credential identity, generation, and operation id are required",
            ));
        }
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_credential_resume",
                "credential recovery requires StorePlatform-backed runtime",
            )
        })?;
        self.recover_governance_credentials_in_scopes(store_platform, request, false)
    }

    pub fn governance_credential_changed_subject_wide(
        &self,
        request: crate::MemoryGovernanceCredentialChangedRequest,
    ) -> Result<crate::MemoryGovernanceCredentialChangedReport> {
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        if request.credential_ref_safe_id.trim().is_empty()
            || request.credential_ref_safe_id.trim() != request.credential_ref_safe_id
            || request.new_generation == 0
            || request.operation_id.trim().is_empty()
            || request.operation_id.trim() != request.operation_id
            || request.credential_ref_safe_id.len() != 71
            || !request.credential_ref_safe_id.starts_with("sha256:")
            || !request.credential_ref_safe_id[7..]
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(Error::invalid_input(
                "post_turn_governance_credential_resume",
                "canonical safe credential identity, generation, and operation id are required",
            ));
        }
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_credential_resume",
                "credential recovery requires StorePlatform-backed runtime",
            )
        })?;
        self.recover_governance_credentials_in_scopes(store_platform, request, true)
    }

    fn recover_governance_credentials_in_scopes(
        &self,
        store_platform: &StorePlatform,
        request: crate::MemoryGovernanceCredentialChangedRequest,
        subject_wide: bool,
    ) -> Result<crate::MemoryGovernanceCredentialChangedReport> {
        let recovery_actor_subject_id = self.governance_recovery_actor_subject_id(
            &request.authority,
            crate::MemoryLearningServiceControlOperation::CredentialRecovery,
        )?;
        let mut resumed_jobs = 0usize;
        let mut already_applied_jobs = 0usize;
        self.for_each_recovery_scope_job(
            store_platform,
            subject_wide,
            "post_turn_governance_credential_resume",
            |job, event_scope| {
                if job.status != PostTurnGovernanceJobStatusV2::BlockedConfiguration {
                    if governance_recovery_operation_was_committed(
                        store_platform,
                        &job,
                        &request.operation_id,
                        &recovery_actor_subject_id,
                        MemoryMutationOperationKind::GovernanceCredentialRecovery,
                        &request.credential_ref_safe_id,
                        request.new_generation,
                    )? {
                        already_applied_jobs = already_applied_jobs.saturating_add(1);
                    }
                    return Ok(());
                }
                if job.execution_block_authority.as_ref().is_none_or(|block| {
                    !block.typed_block_reason.is_credential_scoped()
                        || block.credential_ref_safe_id.as_deref()
                            != Some(&request.credential_ref_safe_id)
                }) {
                    return Ok(());
                }
                let outcome = resume_governance_job_for_credential(
                    store_platform,
                    event_scope,
                    &self.runtime_budget(),
                    &job.job_id,
                    &request.credential_ref_safe_id,
                    request.new_generation,
                    &request.operation_id,
                    &recovery_actor_subject_id,
                    self.config.clock.now_secs(),
                )?;
                if outcome.replayed {
                    already_applied_jobs = already_applied_jobs.saturating_add(1);
                } else {
                    resumed_jobs = resumed_jobs.saturating_add(1);
                }
                Ok(())
            },
        )?;
        if resumed_jobs > 0 {
            self.notify_learning_wake_sinks();
        }
        Ok(crate::MemoryGovernanceCredentialChangedReport {
            resumed_jobs,
            already_applied_jobs,
        })
    }

    pub fn governance_provider_permission_changed(
        &self,
        request: crate::MemoryGovernanceProviderPermissionChangedRequest,
    ) -> Result<crate::MemoryGovernanceProviderPermissionChangedReport> {
        self.recover_governance_provider_permissions(request, false)
    }

    pub fn governance_provider_permission_changed_subject_wide(
        &self,
        request: crate::MemoryGovernanceProviderPermissionChangedRequest,
    ) -> Result<crate::MemoryGovernanceProviderPermissionChangedReport> {
        self.recover_governance_provider_permissions(request, true)
    }

    fn recover_governance_provider_permissions(
        &self,
        request: crate::MemoryGovernanceProviderPermissionChangedRequest,
        subject_wide: bool,
    ) -> Result<crate::MemoryGovernanceProviderPermissionChangedReport> {
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        if request.binding_id.trim().is_empty()
            || request.binding_id.trim() != request.binding_id
            || request.binding_revision == 0
            || request.new_generation == 0
            || request.operation_id.trim().is_empty()
            || request.operation_id.trim() != request.operation_id
        {
            return Err(Error::invalid_input(
                "post_turn_governance_permission_resume",
                "exact binding, advanced permission generation, and operation id are required",
            ));
        }
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_permission_resume",
                "permission recovery requires StorePlatform-backed runtime",
            )
        })?;
        let recovery_actor_subject_id = self.governance_recovery_actor_subject_id(
            &request.authority,
            crate::MemoryLearningServiceControlOperation::ProviderPermissionRecovery,
        )?;
        let mut resumed_jobs = 0usize;
        let mut already_applied_jobs = 0usize;
        self.for_each_recovery_scope_job(
            store_platform,
            subject_wide,
            "post_turn_governance_permission_resume",
            |job, event_scope| {
                if job.status != PostTurnGovernanceJobStatusV2::BlockedPolicy {
                    if governance_recovery_operation_was_committed(
                        store_platform,
                        &job,
                        &request.operation_id,
                        &recovery_actor_subject_id,
                        MemoryMutationOperationKind::GovernanceProviderPermissionRecovery,
                        &request.binding_id,
                        request.new_generation,
                    )? {
                        already_applied_jobs = already_applied_jobs.saturating_add(1);
                    }
                    return Ok(());
                }
                if job.execution_block_authority.as_ref().is_none_or(|block| {
                    block.typed_block_reason
                        != crate::PostTurnGovernanceExecutionBlockReasonV1::ProviderPermissionDenied
                        || block.binding_id.as_deref() != Some(&request.binding_id)
                        || block.binding_revision != Some(request.binding_revision)
                }) {
                    return Ok(());
                }
                let outcome = resume_governance_job_for_provider_permission(
                    store_platform,
                    event_scope,
                    &self.runtime_budget(),
                    &job.job_id,
                    &request.binding_id,
                    request.binding_revision,
                    request.new_generation,
                    &request.operation_id,
                    &recovery_actor_subject_id,
                    self.config.clock.now_secs(),
                )?;
                if outcome.replayed {
                    already_applied_jobs = already_applied_jobs.saturating_add(1);
                } else {
                    resumed_jobs = resumed_jobs.saturating_add(1);
                }
                Ok(())
            },
        )?;
        if resumed_jobs > 0 {
            self.notify_learning_wake_sinks();
        }
        Ok(crate::MemoryGovernanceProviderPermissionChangedReport {
            resumed_jobs,
            already_applied_jobs,
        })
    }

    fn for_each_recovery_scope_job(
        &self,
        store_platform: &StorePlatform,
        subject_wide: bool,
        stage: &'static str,
        mut visit: impl FnMut(PostTurnGovernanceJob, StoreEventScope) -> Result<()>,
    ) -> Result<()> {
        let mut inspect_scope_key = |scope_key: &str| -> Result<()> {
            let Some(index) = read_governance_scope_index(store_platform, scope_key)? else {
                return Ok(());
            };
            if index.memory_space_id != self.config.memory_space_id
                || index.mounted_subject_id != self.config.subject_id
            {
                return Err(Error::config(
                    stage,
                    "scope index differs from the mounted subject",
                ));
            }
            for reference in index
                .active_jobs
                .into_iter()
                .chain(index.recent_terminal_jobs)
            {
                let Some(job) = read_governance_job(store_platform, &reference.job_id)? else {
                    return Err(Error::config(
                        stage,
                        "scope index references a missing governance job",
                    ));
                };
                if subject_wide {
                    if job.identity.memory_space_id != self.config.memory_space_id
                        || job.identity.mounted_subject_id != self.config.subject_id
                    {
                        return Err(Error::config(
                            "post_turn_governance_scope",
                            "governance job subject differs from mounted runtime",
                        ));
                    }
                } else {
                    self.validate_governance_job_runtime_scope(&job)?;
                }
                let mut event_scope = self.memory_write_transaction_scope();
                event_scope.channel.clone_from(&job.identity.channel_id);
                event_scope.chat_id.clone_from(&job.identity.chat_id);
                let event_scope =
                    event_scope.with_conversation(job.identity.conversation_id.clone());
                visit(job, event_scope)?;
            }
            Ok(())
        };
        if !subject_wide {
            let identity = PostTurnGovernanceIdentityV2::new(
                &self.config.memory_space_id,
                &self.config.subject_id,
                &self.config.scope.channel,
                &self.config.scope.chat_id,
                "runtime-scope-recovery",
                "runtime-scope-recovery",
            )?;
            return inspect_scope_key(&identity.scope_id());
        }
        let mut after = String::new();
        loop {
            let keys = store_platform.governance_scope_keys_page(
                &self.config.memory_space_id,
                &self.config.subject_id,
                &after,
                16,
            )?;
            let Some(last) = keys.last().cloned() else {
                break;
            };
            for key in &keys {
                inspect_scope_key(key)?;
            }
            after = last;
        }
        Ok(())
    }

    pub(super) fn governance_recovery_actor_subject_id(
        &self,
        authority: &crate::MemoryLearningServiceControlAuthority,
        operation: crate::MemoryLearningServiceControlOperation,
    ) -> Result<String> {
        let registry = &self.config.subject_registry;
        let graph = &self.config.subject_relationship_graph;
        if !registry.validate_contract().accepted
            || !graph.validate_against_registry(registry).accepted
        {
            return Err(Error::config(
                "post_turn_governance_recovery_authority",
                "subject registry or relationship graph requires repair",
            ));
        }
        let governor = registry.system_governor().ok_or_else(|| {
            Error::config(
                "post_turn_governance_recovery_authority",
                "active SystemGovernor authority is required",
            )
        })?;
        if governor.lifecycle_state != SubjectLifecycleState::Active
            || !graph.edges.iter().any(|edge| {
                edge.kind == SubjectRelationshipKind::Governs
                    && edge.from_subject_id == governor.subject_id
                    && edge.to_subject_id == self.config.scoped_runtime.mounted_subject_id
            })
        {
            return Err(Error::config(
                "post_turn_governance_recovery_authority",
                "SystemGovernor does not govern the mounted subject",
            ));
        }
        let identity = self.governance_attachment_identity()?;
        if authority.system_governor_subject_id() != governor.subject_id
            || !authority.authorizes(&identity, operation)
        {
            return Err(Error::config(
                "post_turn_governance_recovery_authority",
                "exact SystemGovernor service control authority is required",
            ));
        }
        Ok(governor.subject_id.clone())
    }

    pub(crate) fn block_claimed_governance_job(
        &self,
        request: MemoryGovernanceClaimedJobBlockRequest,
    ) -> Result<MemoryGovernanceClaimedJobBlockReport> {
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_block_claimed",
                "claimed governance block requires StorePlatform-backed runtime",
            )
        })?;
        let before =
            read_governance_job(store_platform, request.job_id.trim())?.ok_or_else(|| {
                Error::not_found(
                    "post_turn_governance_block_claimed",
                    "governance job not found",
                )
            })?;
        self.validate_governance_job_runtime_scope(&before)?;
        let status = match request.kind {
            MemoryGovernanceBlockKind::Configuration => {
                PostTurnGovernanceJobStatusV2::BlockedConfiguration
            }
            MemoryGovernanceBlockKind::Capability => {
                PostTurnGovernanceJobStatusV2::BlockedCapability
            }
            MemoryGovernanceBlockKind::Policy => PostTurnGovernanceJobStatusV2::BlockedPolicy,
        };
        let job = block_claimed_governance_job(
            store_platform,
            self.memory_write_transaction_scope()
                .with_conversation(before.identity.conversation_id.clone()),
            &self.runtime_budget(),
            &before.job_id,
            &request.lease_owner,
            request.lease_epoch,
            status,
            &request.reason,
            request.execution_block_authority,
            self.config.clock.now_secs(),
        )?;
        Ok(MemoryGovernanceClaimedJobBlockReport { job })
    }

    pub(crate) fn fail_governance_job(
        &self,
        request: MemoryGovernanceJobFailRequest,
    ) -> Result<MemoryGovernanceJobFailReport> {
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_fail",
                "governance job failure requires StorePlatform-backed runtime",
            )
        })?;
        let before =
            read_governance_job(store_platform, request.job_id.trim())?.ok_or_else(|| {
                Error::not_found("post_turn_governance_fail", "governance job not found")
            })?;
        self.validate_governance_job_runtime_scope(&before)?;
        let job = dead_letter_governance_job(
            store_platform,
            self.memory_write_transaction_scope()
                .with_conversation(before.identity.conversation_id.clone()),
            &self.runtime_budget(),
            &before.job_id,
            &request.lease_owner,
            request.lease_epoch,
            request.error_class,
            request.failure_stage,
            request.failure_code,
            &request.reason,
            self.config.clock.now_secs(),
        )?;
        Ok(MemoryGovernanceJobFailReport { job })
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    #[doc(hidden)]
    pub fn reconcile_governance_intents(
        &self,
        request: MemoryGovernanceReconcileRequest,
    ) -> Result<MemoryGovernanceReconcileReport> {
        self.reconcile_governance_intents_internal(request)
    }

    #[cfg(any(test, feature = "nonproduction-replay-harness"))]
    pub(crate) fn reconcile_governance_intents_internal(
        &self,
        request: MemoryGovernanceReconcileRequest,
    ) -> Result<MemoryGovernanceReconcileReport> {
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        reject_legacy_governance_queue(self.config.platform.as_ref())?;
        const MAX_RECONCILIATION_TURNS: usize = 32;
        if request.limit == 0 || request.limit > MAX_RECONCILIATION_TURNS {
            return Err(Error::invalid_input(
                "post_turn_governance_reconcile",
                "reconciliation limit must be between 1 and 32 turns",
            ));
        }
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_reconcile",
                "governance reconciliation requires StorePlatform-backed runtime",
            )
        })?;
        let conversation_id = self
            .last_conversation_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .or_else(|| self.config.scope.conversation_id.clone())
            .unwrap_or_else(|| self.config.scope.chat_id.clone());
        let key = ConversationKey::new(
            &self.config.memory_space_id,
            &self.config.scope.channel,
            &conversation_id,
        )?;
        let semantic_scope_identity = PostTurnGovernanceIdentityV2::new(
            &self.config.memory_space_id,
            &self.config.subject_id,
            &self.config.scope.channel,
            &self.config.scope.chat_id,
            &conversation_id,
            "reconciliation-scope",
        )?;
        let procedural_scope_identity = ProceduralFeedbackIdentityV1::new(
            &self.config.memory_space_id,
            &self.config.subject_id,
            &self.config.scope.channel,
            &self.config.scope.chat_id,
            &conversation_id,
            "reconciliation-scope",
        )?;
        let before_semantic_index =
            read_governance_scope_index(store_platform, &semantic_scope_identity.scope_id())?;
        let semantic_existing_cursor = before_semantic_index
            .as_ref()
            .and_then(|index| index.reconciliation_cursor(&conversation_id));
        let semantic_cursor = if let Some(existing_cursor) = semantic_existing_cursor {
            let turn = self
                .config
                .platform
                .conversation_transcript_store()
                .get_turn(&key, &self.config.subject_id, &existing_cursor.turn_id)?
                .ok_or_else(|| {
                    Error::conflict(
                        "post_turn_governance_reconcile",
                        "reconciliation cursor turn is missing",
                    )
                })?;
            if turn.sequence != existing_cursor.sequence {
                return Err(Error::conflict(
                    "post_turn_governance_reconcile",
                    "reconciliation cursor sequence differs from transcript authority",
                ));
            }
            Some(TranscriptTurnCursor::for_record(&turn).encode()?)
        } else {
            None
        };
        let semantic_page = self
            .config
            .platform
            .conversation_transcript_store()
            .list_turns_page(
                &key,
                &self.config.subject_id,
                semantic_cursor.as_deref(),
                request.limit,
            )?;
        let before_procedural_index = read_procedural_feedback_scope_index(
            store_platform,
            &procedural_scope_identity.scope_id(),
        )?;
        let procedural_existing_cursor = before_procedural_index
            .as_ref()
            .and_then(|index| index.reconciliation_cursor(&conversation_id));
        let procedural_cursor = if let Some(existing_cursor) = procedural_existing_cursor {
            let turn = self
                .config
                .platform
                .conversation_transcript_store()
                .get_turn(&key, &self.config.subject_id, &existing_cursor.turn_id)?
                .ok_or_else(|| {
                    Error::conflict(
                        "procedural_feedback_reconcile",
                        "reconciliation cursor turn is missing",
                    )
                })?;
            if turn.sequence != existing_cursor.sequence {
                return Err(Error::conflict(
                    "procedural_feedback_reconcile",
                    "reconciliation cursor sequence differs from transcript authority",
                ));
            }
            Some(TranscriptTurnCursor::for_record(&turn).encode()?)
        } else {
            None
        };
        let procedural_page = self
            .config
            .platform
            .conversation_transcript_store()
            .list_turns_page(
                &key,
                &self.config.subject_id,
                procedural_cursor.as_deref(),
                request.limit,
            )?;
        if semantic_page.turns.is_empty() && procedural_page.turns.is_empty() {
            return Ok(MemoryGovernanceReconcileReport {
                inspected: 0,
                created: 0,
                cursor_sequence: before_semantic_index
                    .as_ref()
                    .and_then(|index| index.reconciliation_cursor(&conversation_id))
                    .map_or(0, |cursor| cursor.sequence),
                has_more: false,
                procedural_created: 0,
                procedural_cursor_sequence: before_procedural_index
                    .as_ref()
                    .and_then(|index| index.reconciliation_cursor(&conversation_id))
                    .map_or(0, |cursor| cursor.sequence),
                procedural_has_more: false,
            });
        }
        let now_secs = self.config.clock.now_secs();
        let semantic_jobs = semantic_page
            .turns
            .iter()
            .filter(|turn| turn.permits_post_turn_learning() && self.procedural_subject_active())
            .map(|turn| {
                self.build_governance_job_from_transcript(
                    turn,
                    &self.config.scope.chat_id,
                    0,
                    "reconciled_transcript_intent",
                    now_secs,
                )
            })
            .collect::<Result<Vec<_>>>()?;
        let semantic_created = if let Some(cursor_source) = semantic_page.turns.last() {
            reconcile_governance_intents(
                store_platform,
                self.memory_write_transaction_scope()
                    .with_conversation(conversation_id.clone()),
                &self.runtime_budget(),
                &semantic_jobs,
                cursor_source,
                now_secs,
            )?
        } else {
            0
        };
        if semantic_created != 0 {
            self.notify_learning_wake_sinks();
        }
        let mut procedural_jobs = Vec::new();
        for turn in &procedural_page.turns {
            if let Some(job) = self.build_procedural_job_from_transcript(
                turn,
                &self.config.scope.chat_id,
                now_secs,
            )? {
                procedural_jobs.push(job);
            }
        }
        let procedural_created = if let Some(last) = procedural_page.turns.last() {
            reconcile_procedural_feedback_intents(
                store_platform,
                self.memory_write_transaction_scope()
                    .with_conversation(conversation_id.clone()),
                &self.runtime_budget(),
                &procedural_scope_identity,
                &procedural_jobs,
                last.sequence,
                &last.turn_id,
                now_secs,
            )?
        } else {
            0
        };
        if procedural_created != 0 {
            self.notify_learning_wake_sinks();
        }
        Ok(MemoryGovernanceReconcileReport {
            inspected: semantic_page.turns.len(),
            created: semantic_created,
            cursor_sequence: semantic_page.turns.last().map_or_else(
                || {
                    before_semantic_index
                        .as_ref()
                        .and_then(|index| index.reconciliation_cursor(&conversation_id))
                        .map_or(0, |cursor| cursor.sequence)
                },
                |turn| turn.sequence,
            ),
            has_more: semantic_page.has_more,
            procedural_created,
            procedural_cursor_sequence: procedural_page.turns.last().map_or_else(
                || {
                    before_procedural_index
                        .as_ref()
                        .and_then(|index| index.reconciliation_cursor(&conversation_id))
                        .map_or(0, |cursor| cursor.sequence)
                },
                |turn| turn.sequence,
            ),
            procedural_has_more: procedural_page.has_more,
        })
    }

    pub fn governance_job_status(
        &self,
        request: MemoryGovernanceJobStatusRequest,
    ) -> Result<MemoryGovernanceJobStatusReport> {
        self.ensure_visible("inspect.governance_job", self.capabilities.inspection)?;
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_status",
                "governance job status requires StorePlatform-backed runtime",
            )
        })?;
        let job = read_governance_job(store_platform, request.job_id.trim())?.ok_or_else(|| {
            Error::not_found("post_turn_governance_status", "governance job not found")
        })?;
        self.validate_governance_job_runtime_scope(&job)?;
        Ok(MemoryGovernanceJobStatusReport { job })
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    #[doc(hidden)]
    pub fn claim_governance_job(
        &self,
        request: MemoryGovernanceJobClaimRequest,
    ) -> Result<MemoryGovernanceJobClaimReport> {
        self.claim_governance_job_internal(request)
    }

    pub(crate) fn claim_governance_job_internal(
        &self,
        request: MemoryGovernanceJobClaimRequest,
    ) -> Result<MemoryGovernanceJobClaimReport> {
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        reject_legacy_governance_queue(self.config.platform.as_ref())?;
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_claim",
                "governance job claim requires StorePlatform-backed runtime",
            )
        })?;
        let before =
            read_governance_job(store_platform, request.job_id.trim())?.ok_or_else(|| {
                Error::not_found("post_turn_governance_claim", "governance job not found")
            })?;
        self.validate_governance_job_runtime_scope(&before)?;
        self.ensure_governance_transcript_claimable(store_platform, &before)?;
        let scope = self
            .memory_write_transaction_scope()
            .with_conversation(before.identity.conversation_id.clone());
        let job = claim_governance_job(
            store_platform,
            scope,
            &self.runtime_budget(),
            &before.job_id,
            &request.lease_owner,
            request.lease_until,
            request.authority,
            self.config.clock.now_secs(),
        )?;
        Ok(MemoryGovernanceJobClaimReport { job })
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    #[doc(hidden)]
    pub fn retry_governance_job(
        &self,
        request: MemoryGovernanceJobRetryRequest,
    ) -> Result<MemoryGovernanceJobRetryReport> {
        let job = *self.retry_governance_job_boxed(request)?;
        if job.next_attempt_at.is_some() {
            self.notify_learning_wake_sinks();
        }
        Ok(MemoryGovernanceJobRetryReport { job })
    }

    pub(crate) fn retry_governance_job_boxed(
        &self,
        request: MemoryGovernanceJobRetryRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_retry",
                "governance job retry requires StorePlatform-backed runtime",
            )
        })?;
        let before =
            read_governance_job(store_platform, request.job_id.trim())?.ok_or_else(|| {
                Error::not_found("post_turn_governance_retry", "governance job not found")
            })?;
        self.validate_governance_job_runtime_scope(&before)?;
        let job = retry_governance_job(
            store_platform,
            self.memory_write_transaction_scope()
                .with_conversation(before.identity.conversation_id.clone()),
            &self.runtime_budget(),
            &before.job_id,
            &request.lease_owner,
            request.lease_epoch,
            request.error_class,
            request.failure_stage,
            request.failure_code,
            self.config.clock.now_secs(),
        )?;
        Ok(Box::new(job))
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    #[doc(hidden)]
    pub fn renew_governance_job_lease(
        &self,
        request: MemoryGovernanceJobRenewRequest,
    ) -> Result<MemoryGovernanceJobRenewReport> {
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_renew",
                "governance lease renewal requires StorePlatform-backed runtime",
            )
        })?;
        let before =
            read_governance_job(store_platform, request.job_id.trim())?.ok_or_else(|| {
                Error::not_found("post_turn_governance_renew", "governance job not found")
            })?;
        self.validate_governance_job_runtime_scope(&before)?;
        let job = renew_governance_job_lease(
            store_platform,
            self.memory_write_transaction_scope()
                .with_conversation(before.identity.conversation_id.clone()),
            &self.runtime_budget(),
            &before.job_id,
            &request.lease_owner,
            request.lease_epoch,
            request.lease_until,
            self.config.clock.now_secs(),
        )?;
        Ok(MemoryGovernanceJobRenewReport { job })
    }
}
