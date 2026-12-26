#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

impl MemoryRuntime {
    pub(super) fn load_projection_context(
        &self,
        input: ProjectionContextInput<'_>,
    ) -> Result<crate::PromptMemoryContext> {
        let ProjectionContextInput {
            request,
            lifecycle,
            runtime_budget,
            operation_time,
            user_local_time,
            host_environment,
            subject_soul_selector,
            subject_soul_read,
            subject_working_continuity,
            brief_episodic_pulses,
            checkpoint,
        } = input;
        let platform = self.config.platform.as_ref();
        let transcript_store = platform.conversation_transcript_store();
        let as_of = match request.temporal_operation {
            crate::MemoryRecallTemporalOperation::Current => None,
            crate::MemoryRecallTemporalOperation::HistoricalAsOf { as_of_time } => Some(as_of_time),
        };
        let window = if checkpoint.is_some() || as_of.is_some() {
            self.config.store_platform.clone().map(|platform| {
                (
                    platform,
                    crate::store_internal::compaction::SessionWindow::Projection {
                        through: checkpoint.map_or(0, |p| p.checkpoint.through_sequence),
                        as_of,
                    },
                )
            })
        } else {
            None
        };
        let session_store = self.transcript_backed_session_since(
            transcript_store,
            TranscriptReplayView::ModelContext,
            window,
        );
        let memory_store = platform.memory_store();
        // The bounded window's automatic summary has no proven prefix. A checked checkpoint
        // occupies exactly one conversation-history slot after the other context is assembled.
        // When backed by `StorePlatform`, `visible_compaction_with_reader` is the sole authorized
        // gate for `compaction::CHECKPOINT` (verifying soul generation, privacy, and revisions).
        let session_summary_store: Arc<dyn SessionSummaryStore> =
            if self.config.store_platform.is_some() || checkpoint.is_some() || as_of.is_some() {
                Arc::new(super::conversation_compaction::ReadOnlyEmptyCompactionSummary)
            } else {
                platform.session_summary_store()
            };
        let long_term_memory_store = self.governed_fact_view();
        let execution_state_store = platform.execution_state_store();
        let active_work_store = platform.active_work_store();
        let task_run_store = platform.task_run_store();
        let task_artifact_store = platform.task_artifact_store();
        let task_learning_store = platform.task_learning_store();
        let verified_soul_stores = if let Some(selector) = subject_soul_selector {
            let owner = self
                .subject_soul_owner_for_mounted(SubjectSoulSdkOperation::Project)
                .map_err(|_| {
                    Error::config(
                        "subject_soul_projection_read",
                        "mounted Subject Soul owner is invalid",
                    )
                })?;
            let include_current_generation_layers =
                matches!(selector, SubjectSoulReadSelectorV1::Current);
            let read = subject_soul_read.ok_or_else(|| {
                Error::config(
                    "subject_soul_projection_read",
                    "projection recall closure is missing its verified Subject Soul read",
                )
            })?;
            if read.receipt.state_digest.trim().is_empty() {
                return Err(Error::config(
                    "subject_soul_projection_read",
                    "verified Subject Soul read has no immutable-session receipt",
                ));
            }
            let subject_soul_current_projection_allowed = read.head.as_ref().is_none_or(|head| {
                matches!(
                    head.state,
                    SubjectSoulLifecycleStateV1::Unseeded | SubjectSoulLifecycleStateV1::Active
                )
            }) && match &read.outcome {
                SubjectSoulReadOutcomeV1::Verified { view } => {
                    view.source_read_availability.permits_content()
                }
                SubjectSoulReadOutcomeV1::ImplicitUnseeded { .. } => true,
                _ => false,
            };
            let core = match &read.outcome {
                SubjectSoulReadOutcomeV1::Verified { view }
                    if subject_soul_current_projection_allowed
                        && view.state == SubjectSoulLifecycleStateV1::Active =>
                {
                    view.runtime_private_core.clone()
                }
                SubjectSoulReadOutcomeV1::ImplicitUnseeded { .. }
                | SubjectSoulReadOutcomeV1::TerminatedGeneration { .. }
                | SubjectSoulReadOutcomeV1::Verified { .. } => None,
            };
            let include_current_generation_layers = subject_soul_current_projection_allowed
                && include_current_generation_layers
                && matches!(
                    &read.outcome,
                    SubjectSoulReadOutcomeV1::Verified { view }
                        if view.state == SubjectSoulLifecycleStateV1::Active
                );
            VerifiedSubjectSoulProjectionStores::from_verified_read(
                &self.config.scoped_runtime.mounted_subject_id,
                &owner,
                read,
                include_current_generation_layers,
                core,
            )?
        } else {
            // Historical projection without an exact Soul selector must not
            // reuse the current root.
            VerifiedSubjectSoulProjectionStores::empty(
                &self.config.scoped_runtime.mounted_subject_id,
            )
        };
        let relationship_constitution_store = VerifiedSubjectSoulRelationshipRuntimeStore {
            mounted_subject_id: &self.config.scoped_runtime.mounted_subject_id,
            verified: subject_soul_read.filter(|read| {
                // Relationship source authority is independent of the Soul's
                // source-review hold. The verified wrapper suppresses held Soul
                // material while retaining these HumanUser boundary floors.
                // This seam reads current relationship roots, so an exact Soul
                // revision cannot authorize them for a historical projection.
                matches!(
                    request.temporal_operation,
                    crate::MemoryRecallTemporalOperation::Current
                ) && matches!(
                    subject_soul_selector,
                    Some(SubjectSoulReadSelectorV1::Current)
                ) && read.head.as_ref().is_none_or(|head| {
                    matches!(
                        head.state,
                        SubjectSoulLifecycleStateV1::Unseeded | SubjectSoulLifecycleStateV1::Active
                    )
                })
            }),
        };
        let world_sense_store = platform.world_sense_store();
        let remind_store = platform.remind_at_store();
        let task_store = platform.task_store();
        let turn_continuity_evidence_store = &verified_soul_stores.persona;
        let turn_ledger_store = platform.turn_ledger_store();
        let runtime_skill_storage = P8UnavailableRuntimeSkillStorage;
        let continuity_capsule_store = platform.continuity_capsule_store();
        let memory_system_kind = self.memory_profile().memory_system_kind();
        let include_private_runtime_projection =
            self.config.privacy_policy.private_plane_projection_allowed
                && lifecycle.admission.private_depth_allowed;
        let system_event_watermark = subject_working_continuity
            .and_then(|swc| swc.latest_system_event_watermark(operation_time));
        let context = load_prompt_memory_context(PromptMemoryContextParams {
            mounted_subject_id: self.config.scoped_runtime.mounted_subject_id.as_str(),
            chat_id: &self.config.scope.chat_id,
            current_channel: &self.config.scope.channel,
            relationship_id: self
                .config
                .scoped_runtime
                .relationship_scope
                .as_ref()
                .map(|scope| scope.relationship_id.as_str()),
            user_query: &request.user_query,
            memory_system_kind,
            system_max_len: runtime_budget
                .projection_source_budget
                .context_assembly_max_chars,
            now_secs: operation_time,
            user_local_time,
            resource_snapshot: Some(&runtime_budget.resource_snapshot),
            host_environment,
            system_event_watermark,
            participation_plan: self.prompt_participation_plan(),
            recent_messages_limit: request.recent_messages_limit.min(
                runtime_budget
                    .projection_source_budget
                    .recent_messages_limit,
            ),
            // Governed long-term recall is owned by the P7 delivery report. Loading the
            // legacy prompt block here would bypass subject/privacy gates and duplicate it.
            load_long_term_memory: false,
            include_private_runtime_projection,
            include_private_garden_projection: include_private_runtime_projection,
            session_store: session_store.as_ref(),
            memory_store: memory_store.as_ref(),
            session_summary_store: session_summary_store.as_ref(),
            long_term_memory_store: &long_term_memory_store,
            execution_state_store: execution_state_store.as_ref(),
            active_work_store: active_work_store.as_ref(),
            task_run_store: task_run_store.as_ref(),
            task_artifact_store: task_artifact_store.as_ref(),
            task_learning_store: task_learning_store.as_ref(),
            self_model_store: &verified_soul_stores,
            self_authored_core_store: &verified_soul_stores,
            relationship_constitution_store: &relationship_constitution_store,
            relationship_portfolio_store: &verified_soul_stores,
            relationship_topology_store: &verified_soul_stores,
            world_sense_store: world_sense_store.as_ref(),
            autonomy_strategy_store: &verified_soul_stores,
            outer_voice_store: &verified_soul_stores,
            inner_life_store: &verified_soul_stores,
            self_continuity_store: &verified_soul_stores,
            felt_significance_store: &verified_soul_stores,
            temperament_continuity_store: &verified_soul_stores,
            inner_conflict_store: &verified_soul_stores,
            private_doc_store: &verified_soul_stores,
            private_garden_store: &verified_soul_stores,
            mental_privacy_store: &verified_soul_stores,
            remind_store: remind_store.as_ref(),
            task_store: task_store.as_ref(),
            turn_continuity_evidence_store,
            turn_ledger_store: turn_ledger_store.as_ref(),
            skill_storage: &runtime_skill_storage,
            continuity_capsule_store: continuity_capsule_store.as_ref(),
        });
        let mut context = context;
        if let Some(row) = checkpoint.filter(|_| self.prompt_participation_plan().load_l1_session) {
            context.summary_text =
                (!row.checkpoint.summary.is_empty()).then(|| row.checkpoint.summary.clone());
        }
        let include_working_continuity_projection =
            self.config.privacy_policy.prompt_projection_allowed
                && lifecycle.admission.private_depth_allowed;
        let (include_same_conv, pulse_limit) = match brief_episodic_pulses {
            Some(cap) => (true, cap),
            None => (false, 6),
        };
        context.subject_working_continuity_text = self.render_working_continuity_prose_from(
            subject_working_continuity.cloned(),
            include_same_conv,
            include_working_continuity_projection,
            pulse_limit,
            runtime_budget
                .projection_source_budget
                .context_assembly_max_chars
                / 3,
        )?;
        Ok(context)
    }

    pub fn maintain(
        &self,
        http: &mut dyn LlmHttpClient,
        llm: &(dyn CoreLlmClient + Send + Sync),
        request: MemoryMaintenanceRequest,
    ) -> Result<MemoryMaintenanceReport> {
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self
                .execute_with_runtime_budget_lease(&lease, || self.maintain(http, llm, request));
        }
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "maintain",
                "governed Store is required for perception taint check",
            )
        })?;
        if store_platform.has_perception_taint_in_session(
            &self.config.memory_space_id,
            &self.config.subject_id,
            self.subject_registry()
                .active_ref(self.subject_id())?
                .incarnation,
            self.config.scope.conversation_id_or_chat_id(),
        )? {
            return Err(Error::config(
                "maintain",
                "visual session cannot enter unbound free-text maintenance",
            ));
        }
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Maintain,
            RuntimeLifecycleTrigger::PostReply,
            self.mode_input_for_request(request.mode_input, request.pressure),
        );
        if lifecycle.admission.disposition != RuntimeLifecycleDisposition::ExecuteNow {
            let lifecycle_report = self.finish_lifecycle_success(
                lifecycle,
                RuntimeLifecycleEventKind::RuntimeLifecycle,
                RuntimeLifecycleEffect::Noop,
                false,
                "maintenance_not_executed",
            )?;
            return Ok(MemoryMaintenanceReport {
                report: None,
                long_term_refresh_enqueued: false,
                transaction: None,
                lifecycle_report,
            });
        }
        #[cfg(feature = "sqlite-store")]
        {
            if let Some(path) = store_platform
                .config()
                .data_path()
                .filter(|_| store_platform.config().backend() == crate::StoreBackendKind::Sqlite)
            {
                super::archive_stream::reclaim_workspace_for(path)?;
            }
            store_platform.reclaim_retired_archive_batch()?;
        }
        let platform = self.config.platform.as_ref();
        let transcript = platform.conversation_transcript_store();
        let key = self.active_transcript_key(transcript.as_ref())?;
        let relationship_id = self
            .compaction_source_scope()
            .ok()
            .and_then(|scope| scope.relationship().map(|r| r.relationship_id.clone()));
        let session_summary_store = store_platform.maintenance_summary_store(
            &key,
            &self.config.scoped_runtime.mounted_subject_id,
            &self.config.scope.chat_id,
            self.current_privacy_digest(),
            self.compaction_soul_id().map(ToOwned::to_owned),
            relationship_id,
            self.runtime_budget(),
        )?;
        let session_store = self.transcript_backed_session_since(
            transcript,
            TranscriptReplayView::ModelContext,
            Some((
                store_platform.clone(),
                crate::store_internal::compaction::SessionWindow::Maintenance,
            )),
        );
        let memory_store = platform.memory_store();
        let execution_state_store = platform.execution_state_store();
        let active_work_store = platform.active_work_store();
        let long_term_memory_store = self.governed_fact_view();
        let planning_long_term = PlanningLongTermMemoryStore::new(
            &long_term_memory_store,
            &self.config.scoped_runtime.actor_subject_id,
            self.long_term_sources(None),
        )?;
        let continuity_capsule_store = platform.continuity_capsule_store();
        let extraction_state_store = platform.long_term_memory_extraction_state_store();
        let turn_ledger_store = platform.turn_ledger_store();
        let skill_storage = platform.skill_storage();
        let task_run_store = platform.task_run_store();
        let task_artifact_store = platform.task_artifact_store();
        let task_learning_store = platform.task_learning_store();
        let runtime_budget = self.runtime_budget();
        let maintenance_budget = runtime_budget.maintenance_budget;
        let user_content = bound_text_for_budget(
            &request.user_content,
            maintenance_budget.user_input_max_chars,
            maintenance_budget.user_input_max_bytes,
        );
        let reply_content = bound_text_for_budget(
            &request.reply_content,
            maintenance_budget.reply_input_max_chars,
            maintenance_budget.reply_input_max_bytes,
        );
        let ctx = PostReplyMemoryMaintenanceContext {
            session_store: session_store.as_ref(),
            memory_store: memory_store.as_ref(),
            session_summary_store: session_summary_store.as_ref(),
            execution_state_store: execution_state_store.as_ref(),
            active_work_store: active_work_store.as_ref(),
            long_term_memory_store: &long_term_memory_store,
            continuity_capsule_store: continuity_capsule_store.as_ref(),
            extraction_state_store: extraction_state_store.as_ref(),
            turn_ledger_store: turn_ledger_store.as_ref(),
            skill_storage: skill_storage.as_ref(),
            task_run_store: task_run_store.as_ref(),
            task_artifact_store: task_artifact_store.as_ref(),
            task_learning_store: task_learning_store.as_ref(),
        };
        let input = PostReplyMemoryMaintenanceInput {
            learning: bm_core::memory::authorization::SubjectLearningScope::resolve(
                &self.config.subject_registry,
                &self.config.scoped_runtime,
            )?,
            chat_id: &self.config.scope.chat_id,
            ingress: request.ingress,
            channel: &self.config.scope.channel,
            user_content: &user_content,
            reply_content: &reply_content,
            pressure: request.pressure,
            memory_profile: self.memory_profile(),
            tool_calls: request.tool_calls,
            external_content_used: request.external_content_used,
            prompt_recall_intent: PromptRecallIntent::Factual,
            now_secs: self.config.clock.now_secs(),
        };
        let mut long_term_refresh_enqueued = false;
        let llm = self.config.llm.as_deref().unwrap_or(llm);
        let report = run_post_reply_memory_maintenance(
            http,
            &super::subject_authority::AuthorizedModel::mounted(self, llm),
            ctx,
            input,
            || {
                long_term_refresh_enqueued = true;
                true
            },
        );
        self.validate_long_term_entry_subject_visibility_registry_membership(
            &report.hygiene_outcome.planned_long_term_entries,
        )?;
        planning_long_term.stage_entries(&report.hygiene_outcome.planned_long_term_entries)?;
        if let Ok(task_learning) = &report.task_learning_outcome {
            self.validate_long_term_entry_subject_visibility_registry_membership(
                &task_learning.planned_long_term_entries,
            )?;
            planning_long_term.stage_entries(&task_learning.planned_long_term_entries)?;
        }
        long_term_refresh_enqueued = long_term_refresh_enqueued
            || matches!(
                report.extraction_request_outcome,
                bm_core::memory::LongTermMemoryRefreshRequestOutcome::Requested
            );
        self.audit("maintain", true, "maintenance_completed");
        let changed = report.after_count > 0
            || report.factual_refresh_suggested
            || !matches!(
                report.extraction_request_outcome,
                bm_core::memory::LongTermMemoryRefreshRequestOutcome::NotRequested
            );
        let maintenance_payload = [
            ("budget_report_id", runtime_budget.report_id.clone()),
            ("budget_limited_by", runtime_budget.limited_by.join(",")),
            (
                "maintenance_user_max_chars",
                maintenance_budget.user_input_max_chars.to_string(),
            ),
            (
                "maintenance_reply_max_chars",
                maintenance_budget.reply_input_max_chars.to_string(),
            ),
        ];
        let mut mutation_plan = planning_long_term.into_plan(
            &self.config.memory_space_id,
            &self.config.memory_space_id,
            self.config.store_platform.as_ref().ok_or_else(|| {
                Error::config("long_term_version_plan", "store platform is required")
            })?,
            self.runtime_budget()
                .governed_state_budget
                .max_retained_long_term_revisions_per_owner,
        )?;
        let changed_count = mutation_plan
            .mutations
            .iter()
            .filter(|mutation| match mutation {
                StoreMutation::PutJson { namespace, .. }
                | StoreMutation::DeleteJson { namespace, .. } => namespace == "long_term",
                _ => false,
            })
            .count();
        let facet_plan = self.plan_long_term_facet_index_mutations_for_store_mutations(
            &mutation_plan.mutations,
            &mutation_plan.preconditions,
        )?;
        mutation_plan.merge(facet_plan)?;
        let (lifecycle_report, transaction) = if mutation_plan.mutations.is_empty() {
            (
                self.finish_lifecycle_success_with_payload(
                    lifecycle,
                    RuntimeLifecycleEventKind::RuntimeLifecycle,
                    RuntimeLifecycleEffect::RunMaintenance,
                    changed,
                    "maintenance_completed",
                    &maintenance_payload,
                )?,
                None,
            )
        } else {
            let (lifecycle_report, transaction) =
                self.commit_memory_write_transaction(MemoryWriteTransactionCommit {
                    lifecycle,
                    operation: "maintain",
                    lifecycle_kind: RuntimeLifecycleEventKind::RuntimeLifecycle,
                    lifecycle_effect: RuntimeLifecycleEffect::RunMaintenance,
                    changed,
                    summary: "maintenance_completed".to_string(),
                    extra_payload: &maintenance_payload,
                    plan: mutation_plan,
                    changed_count,
                })?;
            (lifecycle_report, Some(transaction))
        };
        Ok(MemoryMaintenanceReport {
            report: Some(report),
            long_term_refresh_enqueued,
            transaction,
            lifecycle_report,
        })
    }

    pub fn finalize_turn(
        &self,
        request: MemoryTurnFinalizeRequest,
    ) -> Result<MemoryTurnFinalizeReport> {
        self.finalize_turn_internal(None, None, request, None)
    }

    /// Non-production seam for semantic contract and replay harnesses.
    #[cfg(feature = "nonproduction-replay-harness")]
    #[doc(hidden)]
    pub fn finalize_turn_with_inline_governance(
        &self,
        http: Option<&mut (dyn LlmHttpClient + '_)>,
        llm: Option<&(dyn CoreLlmClient + Send + Sync + '_)>,
        request: MemoryTurnFinalizeRequest,
    ) -> Result<MemoryTurnFinalizeReport> {
        self.finalize_turn_internal(http, llm, request, None)
    }

    pub(super) fn finalize_turn_internal(
        &self,
        http: Option<&mut (dyn LlmHttpClient + '_)>,
        llm: Option<&(dyn CoreLlmClient + Send + Sync + '_)>,
        request: MemoryTurnFinalizeRequest,
        producer: Option<&procedural::ProceduralSubmissionContext>,
    ) -> Result<MemoryTurnFinalizeReport> {
        self.finalize_turn_tracking_pulse(http, llm, request, producer, &mut false)
    }

    pub(super) fn finalize_turn_tracking_pulse(
        &self,
        http: Option<&mut (dyn LlmHttpClient + '_)>,
        llm: Option<&(dyn CoreLlmClient + Send + Sync + '_)>,
        request: MemoryTurnFinalizeRequest,
        producer: Option<&procedural::ProceduralSubmissionContext>,
        pulse_recorded: &mut bool,
    ) -> Result<MemoryTurnFinalizeReport> {
        self.ensure_visible("write.turn", self.capabilities.write)?;
        let mut request = request;
        if let Some(names) = &self.config.names {
            names.bind_turn(&self.config.scoped_runtime, &mut request.turn);
        }
        validate_turn_scope(
            &self.config.scope,
            &self.config.scoped_runtime,
            &request.turn,
        )?;
        self.verify_visual_user_attachments(&request.turn)?;
        let (mut perception_retention, mut perception_candidates) =
            self.visual_turn_episode_candidates(&request.turn.turn_id, true)?;
        let visual_replay = self.visual_replay_receipt(&request.turn.turn_id)?;
        let external_content_manifest = if self.visual_sdk_profile_supported() {
            self.turn_external_content_manifest(&request.turn.turn_id)?
        } else {
            None
        };
        // A prior visual reply may be replayed through recent_messages. Until
        // exact replay lineage is attached to this turn, derived text cannot
        // enter the durable text-learning path without its visual source.
        let prior_visual_session = if let Some(store) = self.config.store_platform.as_ref() {
            store.has_other_perception_taint_in_session(
                &self.config.memory_space_id,
                &self.config.subject_id,
                self.subject_registry()
                    .active_ref(self.subject_id())?
                    .incarnation,
                self.config.scope.conversation_id_or_chat_id(),
                &request.turn.turn_id,
            )?
        } else {
            false
        };
        let exact_visual_replay =
            visual_replay
                .as_ref()
                .is_some_and(|(uses, ephemeral, unresolved)| {
                    !uses.is_empty() && !ephemeral && !unresolved
                });
        let attested_no_visual_replay =
            visual_replay
                .as_ref()
                .is_none_or(|(uses, ephemeral, unresolved)| {
                    uses.is_empty() && !ephemeral && !unresolved
                })
                && perception_candidates.is_empty()
                && external_content_manifest.as_ref().is_some_and(|manifest| {
                    manifest.completeness
                        == bm_core::memory::ExternalContentCompletenessV1::HostAttestedComplete
                        && manifest.uses.iter().all(|usage| {
                            matches!(
                                usage,
                                bm_core::memory::TranscriptExternalContentUseV1::Other { .. }
                            )
                        })
                });
        if prior_visual_session && !exact_visual_replay && !attested_no_visual_replay {
            perception_retention = Some(bm_core::memory::PerceptionRetentionCeiling::CurrentTurn);
            perception_candidates.clear();
        }
        if request.turn.assistant_messages.is_empty() {
            perception_candidates.clear();
        }
        let input_count = u64::try_from(request.turn.input_messages.len())
            .map_err(|_| Error::config("visual_turn_finalize", "input count overflow"))?;
        let mut perception_source_uses = perception_candidates
            .iter()
            .map(|(intake, completed_assistant_count)| {
                if usize::try_from(*completed_assistant_count)
                    .ok()
                    .is_none_or(|count| count >= request.turn.assistant_messages.len())
                {
                    return Err(Error::config(
                        "visual_turn_finalize",
                        "visual step has no following assistant message in the canonical turn",
                    ));
                }
                Ok(bm_core::memory::TranscriptPerceptionSourceUseV1 {
                    source: intake.episode.source_ref()?,
                    first_affected_assistant_sequence: input_count
                        .saturating_add(u64::from(*completed_assistant_count))
                        .saturating_add(1),
                    delivery: bm_core::memory::PerceptionReplyEvidenceV1::HostAttested {
                        receipt_digest: intake
                            .episode
                            .delivery
                            .as_ref()
                            .ok_or_else(|| {
                                Error::config(
                                    "visual_turn_finalize",
                                    "durable episode lacks host delivery proof",
                                )
                            })?
                            .receipt_sha256
                            .clone(),
                    },
                })
            })
            .collect::<Result<Vec<_>>>()?;
        if perception_retention
            .is_some_and(bm_core::memory::PerceptionRetentionCeiling::permits_durable_semantic)
            && !request.turn.assistant_messages.is_empty()
        {
            if let Some((replayed, false, false)) = &visual_replay {
                for replay in replayed {
                    perception_source_uses.push(bm_core::memory::TranscriptPerceptionSourceUseV1 {
                        source: replay.source.clone(),
                        first_affected_assistant_sequence: input_count.saturating_add(1),
                        delivery: bm_core::memory::PerceptionReplyEvidenceV1::ReplayedOwner {
                            owner: replay.owner.clone(),
                        },
                    });
                }
            }
        }
        perception_source_uses.sort();
        let has_visual_source_uses = !perception_source_uses.is_empty();
        let has_external_content_manifest = external_content_manifest.is_some();
        let perception_episodes = perception_candidates
            .into_iter()
            .map(|(intake, _)| intake)
            .collect::<Vec<_>>();
        let conversation_alias = self.conversation_alias_from_delta(&request.turn)?;
        let platform = self.config.platform.as_ref();
        let transcript_store = platform.conversation_transcript_store();
        let learning_evidence = self.build_post_turn_learning_evidence(&request, producer)?;
        let intake_authority = producer
            .filter(|_| {
                request.learning.has_authorized_content()
                    && perception_retention.is_none_or(
                        bm_core::memory::PerceptionRetentionCeiling::permits_durable_semantic,
                    )
            })
            .map(|context| -> Result<_> {
                let mut source_preconditions = context.source_preconditions.clone();
                merge_json_preconditions(
                    &mut source_preconditions,
                    self.resolve_production_learning_input_sources(&request)?,
                )?;
                Ok(crate::learning::ProceduralIntakeAuthorization {
                    store_authority_digest: self
                        .config
                        .store_platform
                        .as_ref()
                        .expect("evidence requires StorePlatform")
                        .learning_store_authority_digest(),
                    store_incarnation: self
                        .config
                        .store_platform
                        .as_ref()
                        .expect("evidence requires StorePlatform")
                        .procedural_store_incarnation(&self.config.memory_space_id)?,
                    current_head: context.head.clone(),
                    evidence: learning_evidence.clone(),
                    source_preconditions,
                })
            })
            .transpose()?;
        let plan = bm_core::memory::plan_canonical_turn_delta_with_transcript(
            transcript_store.as_ref(),
            &self.config.memory_space_id,
            &request.turn,
            CanonicalTurnTranscriptCommitOptions {
                host_refs: Vec::new(),
                learning_evidence: if perception_retention
                    .is_some_and(|ceiling| !ceiling.permits_durable_semantic())
                {
                    None
                } else {
                    Some(learning_evidence)
                },
                conversation_alias: conversation_alias.clone(),
                perception_retention,
                perception_source_uses,
                external_content_manifest,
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
        let core_report = plan.commit_with(|intent| {
            if let Some(authority) = intake_authority.as_ref() {
                self.config
                    .store_platform
                    .as_ref()
                    .expect("evidence requires StorePlatform")
                    .append_authorized_canonical_turn_with_perception(
                        intent,
                        authority,
                        &perception_episodes,
                    )
            } else if !perception_episodes.is_empty() || has_visual_source_uses {
                self.config
                    .store_platform
                    .as_ref()
                    .expect("visual episode requires StorePlatform")
                    .append_canonical_turn_with_perception(intent, &perception_episodes)
            } else {
                transcript_store.append_canonical_turn_intent(intent)
            }
        })?;
        if has_external_content_manifest {
            self.clear_turn_external_content_manifest(&request.turn.turn_id)?;
        }
        let transcript_commit = core_report.transcript_commit;
        let transcript_committed = transcript_commit
            .as_ref()
            .is_some_and(|report| report.committed);
        let session_commit = core_report.session_commit;
        if transcript_commit.is_some() && !perception_episodes.is_empty() {
            self.consolidate_visual_long_term_after_turn(&perception_episodes)?;
        }
        if transcript_commit.is_some() {
            if let Some(alias) = conversation_alias.as_ref() {
                self.remember_committed_conversation_id(&alias.conversation_id);
            }
        }
        if transcript_committed
            && !prior_visual_session
            && perception_retention
                .is_none_or(bm_core::memory::PerceptionRetentionCeiling::permits_durable_semantic)
        {
            if let Some(tx) = transcript_commit.as_ref() {
                *pulse_recorded =
                    self.record_working_continuity_pulse_after_turn(&request.turn, tx.sequence)?;
            }
        }

        let inherited_ephemeral_sources =
            self.ephemeral_replay_source_keys(&request.turn.turn_id)?;
        let current_turn_only_visual =
            self.visual_turn_sources(&request.turn.turn_id)?
                .iter()
                .any(|(_, ceiling, _)| {
                    *ceiling == bm_core::memory::PerceptionRetentionCeiling::CurrentTurn
                });
        if perception_retention
            == Some(bm_core::memory::PerceptionRetentionCeiling::EphemeralSession)
            || (!inherited_ephemeral_sources.is_empty() && !current_turn_only_visual)
        {
            self.remember_ephemeral_visual_turn(&request.turn, &inherited_ephemeral_sources)?;
        }
        if self.is_visual_turn_suppressed(&request.turn.turn_id)?
            || perception_retention
                == Some(bm_core::memory::PerceptionRetentionCeiling::CurrentTurn)
        {
            self.downgrade_visual_turn_taint_to_current_turn(&request.turn.turn_id)?;
        }
        self.clear_settled_visual_turn(&request.turn.turn_id)?;

        if !session_commit.committed && !transcript_committed {
            let (memory_consolidation, procedural_learning) = if transcript_commit.is_some() {
                self.ensure_post_turn_learning_intents(
                    &request,
                    transcript_commit.as_ref(),
                    session_commit
                        .skipped_reason
                        .as_deref()
                        .unwrap_or("turn_not_committed"),
                )?
            } else {
                (
                    MemoryConsolidationReport {
                        state: MemoryConsolidationState::NotScheduled,
                        job_id: None,
                        reason: "turn_not_committed".to_string(),
                    },
                    MemoryProceduralLearningIntentReport {
                        state: MemoryConsolidationState::NotScheduled,
                        job_id: None,
                        reason: "turn_not_committed".to_string(),
                    },
                )
            };
            let lifecycle = self.start_lifecycle(
                RuntimeLifecycleOperation::Maintain,
                RuntimeLifecycleTrigger::PostReply,
                self.mode_input_for_request(request.mode_input, request.pressure),
            );
            let lifecycle_report = lifecycle.finish_success(
                self.config.clock.now_secs(),
                false,
                session_commit
                    .skipped_reason
                    .as_deref()
                    .unwrap_or("turn_not_committed"),
            );
            return Ok(MemoryTurnFinalizeReport {
                session_commit,
                transcript_commit,
                maintenance: None,
                private_garden_self_work: PostTurnPrivateGardenReport::skipped(
                    "turn_not_committed",
                ),
                semantic_governance: PostTurnSemanticGovernanceReport::skipped(
                    "turn_not_committed",
                ),
                memory_consolidation,
                procedural_learning,
                lifecycle_report,
            });
        }

        if perception_retention.is_some() {
            return self.finalize_turn_without_maintenance(
                session_commit,
                transcript_commit,
                &request,
                "visual_post_turn_governance",
            );
        }

        let Some(http) = http else {
            return self.finalize_turn_without_maintenance(
                session_commit,
                transcript_commit,
                &request,
                "maintenance_http_unavailable",
            );
        };
        let governance_llm: &(dyn CoreLlmClient + Send + Sync) =
            if let Some(config_llm) = self.config.llm.as_deref() {
                config_llm
            } else if let Some(llm) = llm {
                llm
            } else {
                return self.finalize_turn_without_maintenance(
                    session_commit,
                    transcript_commit,
                    &request,
                    "maintenance_llm_unavailable",
                );
            };
        if !self.capabilities.maintenance.visible {
            return self.finalize_turn_without_maintenance(
                session_commit,
                transcript_commit,
                &request,
                "maintenance_not_visible",
            );
        }

        let (maintenance, private_garden_self_work, semantic_governance) =
            self.run_post_turn_governance_after_commit(http, governance_llm, &request)?;
        let lifecycle_report = maintenance.lifecycle_report.clone();
        Ok(MemoryTurnFinalizeReport {
            session_commit,
            transcript_commit,
            maintenance: Some(maintenance),
            private_garden_self_work,
            semantic_governance,
            memory_consolidation: MemoryConsolidationReport {
                state: MemoryConsolidationState::Succeeded,
                job_id: None,
                reason: "synchronous_governance_completed".to_string(),
            },
            procedural_learning: MemoryProceduralLearningIntentReport {
                state: MemoryConsolidationState::NotScheduled,
                job_id: None,
                reason: "nonproduction_synchronous_governance".to_string(),
            },
            lifecycle_report,
        })
    }
}

impl MemoryRuntime {
    pub(super) fn read_subject_soul_autonomous_planning_base(
        &self,
        stage: &'static str,
    ) -> Result<SubjectSoulAutonomousPlanningBase> {
        let owner = self
            .subject_soul_owner_for_mounted(SubjectSoulSdkOperation::EvidenceUpdate)
            .map_err(|error| Error::config(stage, error.to_string()))?;
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(stage, "autonomous Soul governance requires StorePlatform")
        })?;
        let active_relationship_id = self
            .config
            .scoped_runtime
            .relationship_scope
            .as_ref()
            .map(|scope| scope.relationship_id.as_str());
        let verified = store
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
            .map_err(|error| Error::config(stage, error.to_string()))?;
        let (generation, revision, include_current_generation_layers, selected_core) =
            match &verified.outcome {
                SubjectSoulReadOutcomeV1::ImplicitUnseeded { generation, .. } => {
                    (*generation, None, false, None)
                }
                SubjectSoulReadOutcomeV1::Verified { view }
                    if matches!(
                        view.state,
                        SubjectSoulLifecycleStateV1::Unseeded | SubjectSoulLifecycleStateV1::Active
                    ) =>
                {
                    (
                        view.generation,
                        view.revision,
                        true,
                        view.runtime_private_core.clone(),
                    )
                }
                _ => {
                    // A closed Soul is not authority to run Soul work, but must
                    // not block the independent shared-memory lane of a valid
                    // delivered turn. turn_permits_soul_learning rejects its
                    // missing current admission before either Soul planner runs.
                    let head = verified.head.as_ref().ok_or_else(|| {
                        Error::config(stage, "verified closed Soul is missing its head")
                    })?;
                    (head.generation, head.current_revision, false, None)
                }
            };
        Ok(SubjectSoulAutonomousPlanningBase {
            owner,
            verified,
            generation,
            revision,
            include_current_generation_layers,
            selected_core,
            turn_transcript: None,
            learning_controls: self.subject_registry().learning_controls(self.subject_id()),
            persona_evidence: None,
            inherited_sources: Vec::new(),
        })
    }

    /// The source execution keeps its original signed generation across retries
    /// and reopen. A newer head cannot grant an older turn a new Soul identity.
    pub(super) fn turn_permits_soul_learning(
        &self,
        base: &SubjectSoulAutonomousPlanningBase,
        request: &MemoryTurnFinalizeRequest,
    ) -> Result<bool> {
        if !base.learning_controls.grow_persona
            || request.turn.source.ingress != IngressKind::User
            || request.turn.source.channel == "cron"
            || request.turn.conversation.channel == "cron"
        {
            return Ok(false);
        }
        let Some(receipt) = &request.learning.selection_receipt else {
            return Ok(false);
        };
        let Some(source) = &receipt.soul_source_admission else {
            return Ok(false);
        };
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config("post_turn.soul_source", "Store authority is unavailable")
        })?;
        store.verify_procedural_selection_receipt(receipt)?;
        if receipt.identity.memory_space_id != self.config.memory_space_id
            || receipt.identity.mounted_subject_id != request.turn.subject
            || receipt.identity.channel != request.turn.conversation.channel
            || receipt.identity.chat_id != request.turn.conversation.chat_id
            || receipt.identity.conversation_id
                != request
                    .turn
                    .conversation
                    .conversation_id
                    .as_deref()
                    .unwrap_or(&request.turn.conversation.chat_id)
            || receipt.identity.turn_id != request.turn.turn_id
        {
            return Err(Error::invalid_input(
                "post_turn.soul_source",
                "signed source scope differs from canonical turn",
            ));
        }
        if request.turn.delivery_status != MemoryTurnDeliveryStatus::Delivered
            || request.turn.assistant_messages.iter().any(|entry| {
                entry.settlement != bm_core::memory::AssistantMessageSettlement::Complete
            })
        {
            return Ok(false);
        }
        let current = base
            .verified
            .turn_source_admission()
            .map_err(SubjectSoulStoreFailure::into_store_error)?;
        Ok(current
            .as_ref()
            .is_some_and(|current| source.permits_current(current)))
    }

    pub(super) fn plan_post_turn_private_garden(
        &self,
        input: PostTurnPrivateGardenPlanningInput<'_>,
    ) -> Result<(
        PostTurnPrivateGardenReport,
        Option<SubjectSoulGenerationLayerMutationRequestV1>,
        MemoryStoreMutationPlan,
    )> {
        let PostTurnPrivateGardenPlanningInput {
            base,
            http,
            governance_llm,
            request,
            strict_model_contract,
        } = input;
        if base
            .verified
            .manifest
            .as_ref()
            .is_some_and(|manifest| manifest.source_review.requires_review())
        {
            return Ok((
                PostTurnPrivateGardenReport::skipped("soul_source_review_pending"),
                None,
                MemoryStoreMutationPlan::default(),
            ));
        }
        if !self.turn_permits_soul_learning(base, request)? {
            return Ok((
                PostTurnPrivateGardenReport::skipped("soul_source_not_current"),
                None,
                MemoryStoreMutationPlan::default(),
            ));
        }
        let platform = self.config.platform.as_ref();
        let execution_state_store = platform.execution_state_store();
        let mut verified_stores = VerifiedSubjectSoulProjectionStores::from_verified_read(
            &base.owner.subject_id,
            &base.owner,
            &base.verified,
            base.include_current_generation_layers,
            base.selected_core.clone(),
        )?;
        verified_stores.persona = verified_stores
            .persona
            .with_current(base.turn_transcript.as_ref(), None)?;
        let persona_context = verified_stores.persona.clone();
        let proven_session = persona_context.session(&self.config.scope.chat_id);
        let planning_soul_stores = PlanningSubjectSoulGenerationStores::new(verified_stores);
        let user_content = latest_user_content(&request.turn);
        let reply_content = assistant_content(&request.turn).unwrap_or_default();
        let context = PrivateGardenGovernanceContext {
            session_store: &proven_session,
            session_summary_store: &proven_session,
            execution_state_store: execution_state_store.as_ref(),
            self_model_store: &planning_soul_stores,
            private_doc_store: &planning_soul_stores,
            private_garden_store: &planning_soul_stores,
        };
        let input = PrivateGardenGovernanceInput {
            mounted_subject_id: self.config.scoped_runtime.mounted_subject_id.as_str(),
            chat_id: &self.config.scope.chat_id,
            ingress: request.turn.source.ingress,
            channel: &request.turn.source.channel,
            user_content: &user_content,
            reply_content: &reply_content,
            pressure: request.pressure,
            tool_calls: request.learning.tool_call_count,
            now_secs: self.config.clock.now_secs(),
        };
        let outcome = if strict_model_contract {
            run_private_garden_governance_strict(
                http,
                governance_llm,
                context,
                input,
                self.memory_profile(),
            )?
        } else {
            run_private_garden_governance(
                http,
                governance_llm,
                context,
                input,
                self.memory_profile(),
            )?
        };
        match outcome {
            PrivateGardenGovernanceOutcome::Skipped => Ok((
                PostTurnPrivateGardenReport::no_change("policy_skipped_or_no_private_change"),
                None,
                MemoryStoreMutationPlan::default(),
            )),
            PrivateGardenGovernanceOutcome::Updated {
                writes,
                moves,
                deletes,
                mut manifest,
            } => {
                for entry in &mut manifest {
                    entry.store_key = crate::store_internal::schema::soul_layer::key(
                        &base.owner,
                        "private_garden",
                        &entry.path,
                    )?;
                }
                let layer_mutations = planning_soul_stores.into_layer_mutations(
                    &base.owner,
                    base.generation,
                    base.revision,
                    None,
                )?;
                let mut additional_plan = MemoryStoreMutationPlan::default();
                additional_plan
                    .mutations
                    .extend(plan_private_garden_derived_memory_ref_mutations(
                        &self.config.memory_space_id,
                        &self.config.subject_id,
                        &request.turn,
                        &manifest,
                        self.config.clock.now_secs(),
                    )?);
                Ok((
                    PostTurnPrivateGardenReport::applied_with_manifest(
                        writes, moves, deletes, manifest,
                    ),
                    Some(SubjectSoulGenerationLayerMutationRequestV1 {
                        mutations: layer_mutations,
                    }),
                    additional_plan,
                ))
            }
        }
    }

    pub(super) fn plan_post_turn_self_runtime_cycle(
        &self,
        input: PostTurnSelfRuntimePlanningInput<'_>,
    ) -> Result<PostTurnSelfRuntimePlan> {
        let PostTurnSelfRuntimePlanningInput {
            base,
            operation_id,
            initial_effects,
            http,
            governance_llm,
            request,
        } = input;
        if !self.turn_permits_soul_learning(base, request)? {
            return Ok(PostTurnSelfRuntimePlan {
                refresh_plan: SelfAuthoredCoreRefreshPlanV1::Skipped,
                layer_mutations: Vec::new(),
                planned_effects: Vec::new(),
                source_lineage: Vec::new(),
            });
        }
        let mut verified_stores = VerifiedSubjectSoulProjectionStores::from_verified_read(
            &base.owner.subject_id,
            &base.owner,
            &base.verified,
            base.include_current_generation_layers,
            base.selected_core.clone(),
        )?;
        let review_basis = base
            .verified
            .manifest
            .as_ref()
            .and_then(|manifest| manifest.source_review.pending_basis());
        if review_basis.is_some() {
            verified_stores.core = None;
            verified_stores.ledger = None;
            verified_stores
                .documents
                .retain(|(namespace, _), _| namespace == "soul_turn_persona_evidence");
        }
        verified_stores.persona = verified_stores.persona.with_current(
            base.turn_transcript.as_ref(),
            base.persona_evidence.as_ref(),
        )?;
        verified_stores
            .persona
            .mark_sources(&base.inherited_sources)?;
        let persona_context = verified_stores.persona.clone();
        let proven_session = persona_context.session(&self.config.scope.chat_id);
        let verified_relationship_store = VerifiedSubjectSoulRelationshipRuntimeStore {
            mounted_subject_id: &base.owner.subject_id,
            verified: Some(&base.verified),
        };
        let platform = self.config.platform.as_ref();
        let memory_store = platform.memory_store();
        let execution_state_store = platform.execution_state_store();
        let long_term_memory_store = self.governed_fact_view();
        let continuity_capsule_store = platform.continuity_capsule_store();
        let world_sense_store = platform.world_sense_store();
        let remind_store = platform.remind_at_store();
        let task_store = platform.task_store();
        let task_run_store = platform.task_run_store();
        let task_artifact_store = platform.task_artifact_store();
        let task_learning_store = platform.task_learning_store();
        let turn_ledger_store = platform.turn_ledger_store();
        let skill_storage = platform.skill_storage();
        let now_secs = self.config.clock.now_secs();
        let user_local_time =
            crate::local_time::resolve(self.config.user_local_time_provider.as_ref(), now_secs)?;
        let resource_snapshot = self.runtime_resource_snapshot();
        let host_environment = crate::host_environment::resolve(
            self.config.host_environment_provider.as_ref(),
            now_secs,
        )?;
        let system_event_watermark = self
            .load_subject_working_continuity()?
            .and_then(|swc| swc.latest_system_event_watermark(now_secs));
        let payload = SelfRuntimeJobPayload {
            trigger: SelfRuntimeTrigger::PostReply,
            source_channel: request.turn.source.channel.clone(),
            user_content: latest_user_content(&request.turn),
            reply_content: assistant_content(&request.turn).unwrap_or_default(),
            tool_calls: request.learning.tool_call_count,
            external_content_used: request.turn.external_content_used
                || request
                    .turn
                    .tool_observations
                    .iter()
                    .any(|observation| observation.external_content),
            now_secs,
            user_local_time,
        };
        let perception_views = if self.visual_sdk_profile_supported() {
            self.current_visual_views()?
                .into_iter()
                .map(bm_core::memory::PerceptionView::Visual)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let attention = self.attention(base, &verified_stores, now_secs, true)?;
        let plan = plan_self_runtime_with_review_state(
            operation_id,
            SelfRuntimeInitialPlanningStateV1 {
                owner_subject_id: base.owner.subject_id.clone(),
                planned_effects: initial_effects,
            },
            http,
            governance_llm,
            SelfRuntimeContext {
                learning: bm_core::memory::authorization::SubjectLearningScope {
                    source: bm_core::memory::PrivateFactScope::resolve(
                        &self.config.subject_registry,
                        &self.config.scoped_runtime,
                    )?,
                    controls: base.learning_controls,
                },
                perceptions: &perception_views,
                resource_snapshot: Some(&resource_snapshot),
                host_environment: host_environment.as_ref(),
                system_event_watermark,
                mounted_subject_id: &base.owner.subject_id,
                active_relationship_id: self
                    .config
                    .scoped_runtime
                    .relationship_scope
                    .as_ref()
                    .map(|scope| scope.relationship_id.as_str()),
                memory_system_kind: self.memory_profile().memory_system_kind(),
                session_store: &proven_session,
                memory_store: memory_store.as_ref(),
                session_summary_store: &proven_session,
                execution_state_store: execution_state_store.as_ref(),
                long_term_memory_store: &long_term_memory_store,
                continuity_capsule_store: continuity_capsule_store.as_ref(),
                self_model_store: &verified_stores,
                self_authored_core_store: &verified_stores,
                core_revision_ledger_store: &verified_stores,
                relationship_constitutional_read_store: &verified_relationship_store,
                private_doc_store: &verified_stores,
                private_garden_store: &verified_stores,
                inner_life_store: &verified_stores,
                self_continuity_store: &verified_stores,
                felt_significance_store: &verified_stores,
                temperament_continuity_store: &verified_stores,
                inner_conflict_store: &verified_stores,
                relationship_portfolio_store: &verified_stores,
                relationship_topology_store: &verified_stores,
                world_sense_store: world_sense_store.as_ref(),
                autonomy_strategy_store: &verified_stores,
                outer_voice_store: &verified_stores,
                mental_privacy_store: &verified_stores,
                remind_store: remind_store.as_ref(),
                task_store: task_store.as_ref(),
                task_run_store: task_run_store.as_ref(),
                task_artifact_store: task_artifact_store.as_ref(),
                task_learning_store: task_learning_store.as_ref(),
                turn_continuity_evidence_store: &persona_context,
                turn_ledger_store: turn_ledger_store.as_ref(),
                skill_storage: skill_storage.as_ref(),
            },
            &self.config.scope.chat_id,
            &payload,
            attention.as_ref().map(|a| a.context(now_secs)),
        )?;
        if plan.operation_id != operation_id || plan.owner_subject_id != base.owner.subject_id {
            return Err(Error::config(
                "post_turn.subject_soul",
                "Core self-runtime plan identity differs from the durable governance job",
            ));
        }
        self.compile_self_runtime_plan_effects(
            base,
            verified_stores,
            persona_context,
            plan,
            attention,
            review_basis.as_ref(),
            &request.turn.source.channel,
            now_secs,
            "post_turn",
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn compile_self_runtime_plan_effects(
        &self,
        base: &SubjectSoulAutonomousPlanningBase,
        verified_stores: VerifiedSubjectSoulProjectionStores,
        persona_context: persona_learning::VerifiedPersonaEvidenceView,
        plan: bm_core::memory::SelfRuntimeExecutionPlanV1,
        attention: Option<super::autonomy_review::Attention>,
        review_basis: Option<&bm_core::memory::SubjectSoulSourceReviewBasisV1>,
        channel: &str,
        now_secs: u64,
        stage_prefix: &'static str,
    ) -> Result<PostTurnSelfRuntimePlan> {
        let outcome = plan.outcome;
        let mut refresh_plan = outcome
            .self_authored_core_result
            .map_err(|error| Error::config(stage_prefix, error.to_string()))?;
        if let Some(review) = review_basis {
            let snapshot = self
                .subject_soul_snapshot_from_read(
                    &base.verified,
                    SubjectSoulSdkOperation::EvidenceUpdate,
                )
                .map_err(|error| Error::config(stage_prefix, error.to_string()))?;
            let evidence = bm_core::memory::SubjectSoulRevisionEvidenceV1 {
                source_lineage: persona_context.read_sources()?,
                source_review: Some(review.clone()),
                lawful_founding: persona_learning::lawful_founding_for_review(base)?,
            };
            refresh_plan = bm_core::memory::rebase_subject_soul_source_review_plan_v1(
                &base.owner,
                &snapshot,
                &evidence,
                &refresh_plan,
                now_secs,
            )
            .map_err(|error| Error::config(stage_prefix, error.to_string()))?;
        } else if base
            .verified
            .manifest
            .as_ref()
            .is_some_and(|manifest| !manifest.source_review.withdrawn_sources.is_empty())
        {
            let snapshot = self
                .subject_soul_snapshot_from_read(
                    &base.verified,
                    SubjectSoulSdkOperation::EvidenceUpdate,
                )
                .map_err(|error| Error::config(stage_prefix, error.to_string()))?;
            refresh_plan = bm_core::memory::rebase_subject_soul_safe_history_plan_v1(
                &base.owner,
                &snapshot,
                &refresh_plan,
                now_secs,
            )
            .map_err(|error| Error::config(stage_prefix, error.to_string()))?;
        }
        let planning_soul_stores = PlanningSubjectSoulGenerationStores::new(verified_stores);
        if let Some((attention, choice)) =
            attention.zip(outcome.decision.as_ref().and_then(|d| d.review.as_ref()))
        {
            attention
                .change(choice, now_secs, self.config.clock.now_secs())?
                .persist(&planning_soul_stores)?;
        }
        if let Some(evidence) = &base.persona_evidence {
            planning_soul_stores.set_typed(
                SubjectSoulGenerationLayerKindV1::TurnPersonaEvidence,
                &evidence.evidence_id,
                evidence,
            )?;
            let mut retained = planning_soul_stores
                .base
                .documents
                .iter()
                .filter(|((namespace, _), _)| namespace == "soul_turn_persona_evidence")
                .map(|(_, document)| {
                    serde_json::from_value::<bm_core::memory::GovernedTurnPersonaEvidenceV1>(
                        document.body.clone(),
                    )
                    .map(|value| (value.observed_at, value.evidence_id))
                    .map_err(|_| {
                        Error::config("post_turn.persona_evidence", "invalid retained evidence")
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            retained.retain(|(_, id)| id != &evidence.evidence_id);
            retained.push((evidence.observed_at, evidence.evidence_id.clone()));
            retained.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
            if review_basis.is_some()
                && !matches!(refresh_plan, SelfAuthoredCoreRefreshPlanV1::Adopt { .. })
                && retained.len() > bm_core::memory::TURN_CONTINUITY_EVIDENCE_HISTORY_MAX_ITEMS
            {
                return Err(Error::config(
                    "post_turn.soul_source_review",
                    "pending review evidence capacity exhausted",
                ));
            }
            for (_, key) in retained
                .into_iter()
                .skip(bm_core::memory::TURN_CONTINUITY_EVIDENCE_HISTORY_MAX_ITEMS)
            {
                planning_soul_stores
                    .clear_typed(SubjectSoulGenerationLayerKindV1::TurnPersonaEvidence, &key)?;
            }
        }
        let relationship_scope_id = self_runtime_relationship_scope_id(
            &self.config.scoped_runtime,
            channel,
            &self.config.scope.chat_id,
        );
        let planned_effects = if review_basis.is_some()
            && !matches!(refresh_plan, SelfAuthoredCoreRefreshPlanV1::Adopt { .. })
        {
            Vec::new()
        } else {
            plan.planned_effects
        };
        planning_soul_stores
            .apply_self_runtime_effects(&planned_effects, &relationship_scope_id)?;
        let source_lineage = persona_context.read_sources()?;
        let layer_mutations = planning_soul_stores.into_layer_mutations(
            &base.owner,
            base.generation,
            base.revision,
            None,
        )?;
        Ok(PostTurnSelfRuntimePlan {
            refresh_plan,
            layer_mutations,
            planned_effects,
            source_lineage,
        })
    }

    pub(super) fn plan_self_runtime_non_soul_effects(
        &self,
        effects: &[SelfRuntimePlannedEffectV1],
        planned_at: u64,
    ) -> Result<MemoryStoreMutationPlan> {
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn.self_runtime_owner_plan",
                "self-runtime owner planning requires StorePlatform",
            )
        })?;
        let relationship_scope_id = self_runtime_relationship_scope_id(
            &self.config.scoped_runtime,
            &self.config.scope.channel,
            &self.config.scope.chat_id,
        );
        let mut plan = MemoryStoreMutationPlan::default();
        let mut capsule_changes = Vec::new();
        for effect in effects {
            let owner_plan = match effect {
                effect if self_runtime_subject_soul_scope_id(effect).is_some() => continue,
                SelfRuntimePlannedEffectV1::UpsertPrivateGardenDoc { .. }
                | SelfRuntimePlannedEffectV1::DeletePrivateGardenDoc { .. } => continue,
                SelfRuntimePlannedEffectV1::SetWorldSense { scope_id, value } => {
                    if scope_id != &relationship_scope_id {
                        return Err(Error::config(
                            "post_turn.self_runtime_owner_plan",
                            "world-sense effect escaped the active relationship",
                        ));
                    }
                    store.plan_world_sense_set(scope_id, value)?
                }
                SelfRuntimePlannedEffectV1::ClearWorldSense { scope_id } => {
                    if scope_id != &relationship_scope_id {
                        return Err(Error::config(
                            "post_turn.self_runtime_owner_plan",
                            "world-sense clear escaped the active relationship",
                        ));
                    }
                    store.plan_world_sense_clear(scope_id)?
                }
                SelfRuntimePlannedEffectV1::ApplyContinuityCapsules { changes } => {
                    capsule_changes.push(changes);
                    continue;
                }
                SelfRuntimePlannedEffectV1::UpsertTaskLearning { record } => {
                    store.plan_task_learning_upsert(record)?
                }
                SelfRuntimePlannedEffectV1::PutTaskArtifact { record } => {
                    store.plan_task_artifact_put(record)?
                }
                SelfRuntimePlannedEffectV1::DeleteTaskArtifact {
                    run_id,
                    artifact_id,
                } => store.plan_task_artifact_delete(run_id, artifact_id)?,
                SelfRuntimePlannedEffectV1::WriteRuntimeSkill { name, content } => {
                    store.plan_runtime_skill_write(name, content)?
                }
                SelfRuntimePlannedEffectV1::RemoveRuntimeSkill { name } => {
                    store.plan_runtime_skill_remove(name)?
                }
                SelfRuntimePlannedEffectV1::SetLegacyMemory { content } => {
                    store.plan_legacy_memory_set(content, planned_at)?
                }
                SelfRuntimePlannedEffectV1::WriteDailyNote { name, content } => {
                    store.plan_daily_note_write(name, content, planned_at)?
                }
                _ => {
                    return Err(Error::config(
                        "post_turn.self_runtime_owner_plan",
                        "self-runtime emitted an unowned mutation effect",
                    ));
                }
            };
            plan.merge_store_owner_plan(owner_plan)?;
        }
        if !capsule_changes.is_empty() {
            plan.merge_store_owner_plan(store.plan_continuity_capsule_changes(&capsule_changes)?)?;
        }
        Ok(plan)
    }
}
