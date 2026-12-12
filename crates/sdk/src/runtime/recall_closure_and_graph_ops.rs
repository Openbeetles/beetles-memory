#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

impl MemoryRuntime {
    pub(super) fn recall_closure_with_feature_flags(
        &self,
        request: MemoryRecallRequest,
        feature_flags: RecallFeatureFlags,
        purpose: RecallReadPurpose,
        trigger: RuntimeLifecycleTrigger,
        pinned_authority: Option<RecallOperationAuthoritySnapshot>,
        projection_soul_selector: Option<SubjectSoulReadSelectorV1>,
    ) -> Result<ProductionRecallClosure> {
        self.ensure_operation_visibility("recall", self.capabilities.recall)?;
        if let crate::MemoryRecallTemporalOperation::HistoricalAsOf { as_of_time } =
            request.temporal_operation
        {
            if as_of_time == 0 {
                return Err(Error::config(
                    "governed_historical_recall",
                    "historical as-of time must be positive",
                ));
            }
        }
        let temporal_operation = request.temporal_operation;
        let defer_safe_report_finalization =
            pinned_authority.is_some() && trigger == RuntimeLifecycleTrigger::ProjectionDependency;
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Recall,
            trigger,
            RuntimeLifecycleModeInput::default(),
        );
        let runtime_budget = pinned_authority
            .as_ref()
            .map(|authority| authority.runtime_budget.clone())
            .unwrap_or_else(|| self.runtime_budget());
        let authority = if let Some(authority) = pinned_authority {
            if authority.safe_view.temporal_operation() != temporal_operation
                || authority.safe_view.profile() != self.config.profile
            {
                return Err(Error::config(
                    "recall_operation_authority",
                    "pinned operation authority differs from the recall closure",
                ));
            }
            authority
        } else {
            self.build_recall_operation_authority_snapshot(
                &lifecycle,
                temporal_operation,
                request.limit,
                &runtime_budget,
            )?
        };
        let runtime_budget = authority.runtime_budget.clone();
        let query_facets = parse_runtime_query_facets(
            &request.query,
            &request.structured_query_facets,
            runtime_budget.facet_recall_budget.max_query_facets,
        )?;
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "production_recall_read_session",
                "production recall requires StorePlatform immutable read authority",
            )
        })?;
        // Resolve the mounted owner before entering the immutable read. Looking
        // up the live authority through the engine inside this session would
        // recursively acquire its reader lock.
        let projection_soul = projection_soul_selector
            .map(|selector| {
                self.subject_soul_owner_for_mounted(SubjectSoulSdkOperation::Project)
                    .map(|owner| (selector, owner))
                    .map_err(|error| {
                        Error::config("subject_soul_projection_read", error.to_string())
                    })
            })
            .transpose()?;
        let mut shared_selection = None;
        let session_outcome =
            store_platform.with_recall_immutable_read_session(&runtime_budget, |context| {
                let (read_view, runtime_skill_materializer, conversation_key) = match self
                    .materialize_production_recall_read_view(
                        context,
                        &query_facets,
                        purpose,
                        request.temporal_operation,
                        &authority,
                    )? {
                    ProductionRecallReadViewMaterialization::Ready {
                        read_view,
                        runtime_skill_materializer,
                        conversation_key,
                    } => (read_view, runtime_skill_materializer, conversation_key),
                };
                let read_view = Arc::new(read_view);
                let session_store = self.transcript_backed_session_store(
                    read_view.clone(),
                    TranscriptReplayView::ModelContext,
                );
                let long_term_recall_closure = self.build_materialized_long_term_recall_states(
                    read_view.as_ref(),
                    request.temporal_operation,
                    &runtime_budget,
                    authority.operation_time,
                )?;
                let long_term_owner_states = &long_term_recall_closure.owner_states;
                let governed_long_term_memory_store = MaterializedGovernedLongTermMemoryReadView {
                    runtime: self,
                    inner: read_view.as_ref(),
                    owner_states: long_term_owner_states,
                    temporal_operation: request.temporal_operation,
                    operation_time: authority.operation_time,
                    visible_cache: std::sync::OnceLock::new(),
                };

                let (recent, transcript_blocked_reason) = match session_store
                    .load_recent(&self.config.scope.chat_id, request.limit.max(1))
                {
                    Ok(recent) => (recent, None),
                    Err(error) => (
                        Vec::new(),
                        Some(format!(
                            "conversation_transcript_unavailable:{}",
                            error.stage()
                        )),
                    ),
                };
                let summary =
                    SessionSummaryStore::get(read_view.as_ref(), &self.config.scope.chat_id)?;
                let procedural_projection_items = if matches!(
                    request.temporal_operation,
                    crate::MemoryRecallTemporalOperation::Current
                ) {
                    self.build_runtime_skill_projection_items(
                        read_view.as_ref(),
                        &request.query,
                        &authority,
                    )?
                } else {
                    Vec::new()
                };
                let procedural_delivery_reports =
                    public_safe_runtime_skill_delivery_views(&procedural_projection_items)?;
                let agent_skill_hits = if request.temporal_operation
                    == crate::MemoryRecallTemporalOperation::Current
                {
                    let applicability = self.procedural_applicability_for_conversation(
                        self.config
                            .scope
                            .conversation_id
                            .as_deref()
                            .unwrap_or(&self.config.scope.chat_id),
                    )?;
                    let mut registry = self.config.agent_skill_registry.clone();
                    registry.packages.retain(|package| {
                        self.procedural_subject_active()
                            && applicability.permits_agent_skill_scope(&package.scope)
                    });
                    retrieve_agent_skill_hits(&registry, &request.query, request.limit.max(1))
                } else {
                    Vec::new()
                };
                let agent_tool_selection = self.select_materialized_agent_tool_hints(
                    read_view.as_ref(),
                    request.temporal_operation,
                    &request.tool_registry_refs,
                    &request.query,
                    request.limit.max(1),
                )?;
                let source_max_chars = runtime_budget
                    .projection_source_budget
                    .context_assembly_max_chars;
                let working = inspect_working_recall(WorkingRecallInspectionInput {
                    chat_id: &self.config.scope.chat_id,
                    query: &request.query,
                    summary_text: summary.as_deref(),
                    recent: &recent,
                    system_max_len: source_max_chars,
                    now_secs: authority.operation_time,
                    profile: self.memory_profile(),
                    current_channel: Some(&self.config.scope.channel),
                    session_store: session_store.as_ref(),
                    memory_store: read_view.as_ref(),
                    long_term_memory_store: &governed_long_term_memory_store,
                    active_work_store: Some(read_view.as_ref()),
                    continuity_capsule_store: read_view.as_ref(),
                    turn_ledger_store: read_view.as_ref(),
                    skill_storage: None,
                    task_run_store: Some(read_view.as_ref()),
                    task_learning_store: Some(read_view.as_ref()),
                });
                let source_evidence =
                    runtime_recall_graph_source_evidence(&working, authority.operation_time);
                let source_candidate_ids = recall_graph_candidate_ids(&source_evidence);
                let source_candidate_owner_refs = working_recall_candidate_owner_refs(&working);
                let source_graph_anchor_evidence = runtime_recall_graph_anchor_evidence(
                    &working,
                    authority.operation_time,
                    runtime_budget.graph_expansion_budget.max_seed_candidates,
                );
                let source_graph_anchor_candidate_ids =
                    recall_graph_candidate_ids(&source_graph_anchor_evidence);
                let historical_as_of = matches!(
                    request.temporal_operation,
                    crate::MemoryRecallTemporalOperation::HistoricalAsOf { .. }
                );
                let recall_query_facets = if historical_as_of {
                    &[][..]
                } else {
                    query_facets.as_slice()
                };
                let facet = self.build_facet_recall_report(FacetRecallBuildContext {
                    runtime_budget: &runtime_budget,
                    read_view: read_view.as_ref(),
                    long_term_memory_store: &governed_long_term_memory_store,
                    query_facets: recall_query_facets,
                    source_candidate_ids: &source_candidate_ids,
                    source_graph_anchor_candidate_ids: &source_graph_anchor_candidate_ids,
                    source_candidate_owner_refs: &source_candidate_owner_refs,
                    subject_visibility_denied_owner_refs: &long_term_recall_closure
                        .subject_visibility_denied_owner_refs,
                    feature_flags,
                });
                let graph_anchor_candidate_ids = facet
                    .coverage_selection_report
                    .selected_candidate_ids
                    .clone();
                let graph_anchor_evidence = merge_recall_graph_evidence_by_candidate_ids(
                    source_graph_anchor_evidence,
                    facet.graph_evidence.clone(),
                    &graph_anchor_candidate_ids,
                );
                let persistent_graph = if historical_as_of {
                    PersistentRecallGraphLoadReport::default()
                } else {
                    self.load_persistent_recall_graph(
                        read_view.as_ref(),
                        &graph_anchor_candidate_ids,
                        long_term_owner_states,
                    )
                };
                let mut candidate_owner_refs = source_candidate_owner_refs;
                candidate_owner_refs.extend(facet.candidate_owner_refs.clone());
                candidate_owner_refs.extend(persistent_graph.candidate_owner_refs.clone());
                let graph = build_recall_graph_report(
                    &request.query,
                    graph_anchor_evidence,
                    &graph_anchor_candidate_ids,
                    &persistent_graph,
                    GraphRecallExpansionBudget::from_runtime_budget(
                        &runtime_budget.graph_expansion_budget,
                    ),
                    &facet.graph_facet_context,
                );
                let mut delivery_report =
                    self.build_recall_delivery_report(RecallDeliveryBuildContext {
                        runtime_budget: &runtime_budget,
                        read_view: read_view.as_ref(),
                        long_term_memory_store: &governed_long_term_memory_store,
                        long_term_owner_states,
                        query: &request.query,
                        requested_limit: request.limit,
                        graph_rerank: &graph.rerank,
                        candidate_owner_refs: &candidate_owner_refs,
                        temporal_operation: request.temporal_operation,
                        feature_flags,
                    });
                if let Some(reason) = transcript_blocked_reason {
                    delivery_report.integrity_failures.push(reason);
                    delivery_report.integrity_failures.sort();
                    delivery_report.integrity_failures.dedup();
                }
                validate_materialized_long_term_recall_closure(
                    &long_term_recall_closure,
                    request.temporal_operation,
                    &delivery_report,
                )?;
                let privacy_report = self.build_recall_privacy_report(RecallPrivacyBuildContext {
                    read_view: read_view.as_ref(),
                    long_term_memory_store: &governed_long_term_memory_store,
                    long_term_owner_states,
                    candidate_owner_refs: &candidate_owner_refs,
                    source_candidate_ids: &source_candidate_ids,
                    graph_anchor_candidate_ids: &graph_anchor_candidate_ids,
                    graph_rerank: &graph.rerank,
                    graph_gate: &graph.gate,
                    delivery_report: &delivery_report,
                });
                let graph = public_safe_recall_graph_report(graph);
                let (compaction_checkpoint, subject_working_continuity) = if purpose
                    == RecallReadPurpose::SubjectProjection
                {
                    let as_of = match request.temporal_operation {
                        crate::MemoryRecallTemporalOperation::Current => None,
                        crate::MemoryRecallTemporalOperation::HistoricalAsOf { as_of_time } => {
                            Some(as_of_time)
                        }
                    };
                    let checkpoint = if self.procedural_subject_active()
                        && self.config.privacy_policy.prompt_projection_allowed
                    {
                        crate::store_internal::compaction::visible_compaction_with_reader(
                            &conversation_key,
                            &self.compaction_source_scope()?,
                            &self.config.scope.chat_id,
                            self.compaction_soul_id(),
                            &self.current_privacy_digest(),
                            self.visual_sdk_profile_supported(),
                            as_of,
                            store_platform.capacity().kv_max_entries,
                            authority.operation_time,
                            &mut |ns, key| context.read_json_value(ns, key),
                        )?
                    } else {
                        None
                    };
                    let swc_key = bm_core::memory::subject_working_continuity_key(
                        &self.config.memory_space_id,
                        &self.config.subject_id,
                    );
                    let swc = context.read_json::<bm_core::memory::SubjectWorkingContinuityV1>(
                        bm_core::memory::SUBJECT_WORKING_CONTINUITY_NAMESPACE,
                        &swc_key,
                    )?;
                    let swc = self.visible_working_continuity(
                        swc,
                        authority.operation_time,
                        as_of,
                        &mut |ns, key| context.read_json_value(ns, key),
                    )?;
                    (checkpoint, swc)
                } else {
                    (None, None)
                };
                if purpose == RecallReadPurpose::LocalQuery {
                    shared_selection = crate::store::sharing::recall::select(
                        context,
                        self,
                        store_platform.mounted_share_root()?,
                        &request,
                        self.config.clock.now_secs(),
                    )?;
                }
                // Soul is the final read in this immutable projection session.
                // Its typed receipt is therefore also the final exact read-set
                // receipt reused by RecallImmutableReadContext::finish.
                let subject_soul = if let Some((selector, owner)) = projection_soul.as_ref() {
                    Some(
                        context
                            .read_verified_subject_soul_with_relationship(
                                &owner.memory_space_id,
                                &owner.soul_id,
                                &SubjectSoulReadRequestV1 {
                                    target_subject_id: owner.subject_id.clone(),
                                    selector: selector.clone(),
                                    view: SubjectSoulReadViewV1::RuntimePrivate,
                                },
                                self.config
                                    .scoped_runtime
                                    .relationship_scope
                                    .as_ref()
                                    .map(|scope| scope.relationship_id.as_str()),
                                &runtime_budget,
                            )
                            .map_err(SubjectSoulStoreFailure::into_store_error)?,
                    )
                } else {
                    None
                };
                Ok(MaterializedProductionRecall {
                    agent_tool_selection_bindings: agent_tool_selection.selection_bindings,
                    agent_tool_audit: agent_tool_selection.audit,
                    report: MemoryRecallReport {
                        shared_facts: Vec::new(),
                        query: request.query.clone(),
                        temporal_operation: request.temporal_operation,
                        procedural_delivery_reports,
                        agent_skill_hits,
                        agent_tool_hints: agent_tool_selection.tool_hints,
                        tool_experience_status: agent_tool_selection.tool_experience_status,
                        working,
                        source_candidate_ids,
                        graph_anchor_candidate_ids,
                        graph_index_report: graph.index_report,
                        facet_index_report: facet.index_report,
                        rank_fusion_report: facet.rank_fusion_report,
                        coverage_selection_report: facet.coverage_selection_report,
                        graph_rerank: graph.rerank,
                        graph_gate: graph.gate,
                        graph_candidate_evidence_ref_index: graph.candidate_evidence_ref_index,
                        compact_graph: graph.compact_graph,
                        delivery_report,
                        privacy_report,
                        store_snapshot_consistent: false,
                        lifecycle_report: lifecycle.clone(),
                        governed_public_report: None,
                        governed_operator_report: None,
                    },
                    long_term: long_term_recall_closure,
                    procedural: procedural_projection_items,
                    runtime_skill_materializer,
                    subject_soul,
                    conversation_key,
                    compaction_checkpoint,
                    subject_working_continuity,
                    manifest_closure: ValidatedRecallManifestClosure,
                })
            })?;
        let materialized_recall = session_outcome.output;
        let runtime_skill_materializer_dispatch = materialized_recall
            .runtime_skill_materializer
            .map(|observation| {
                self.runtime_skill_materializer_resolver.finish_dispatch(
                    observation,
                    &authority,
                    &session_outcome.receipt,
                    session_outcome.read_set.read_set_exact,
                )
            })
            .transpose()?;
        let immutable_session = RecallImmutableSessionBinding::new(
            temporal_operation,
            session_outcome.receipt,
            session_outcome.read_set,
            session_outcome.session_open_count,
            session_outcome.receipt_count,
            &materialized_recall.manifest_closure,
        )?;
        let MaterializedProductionRecall {
            agent_tool_selection_bindings,
            report,
            agent_tool_audit,
            long_term,
            procedural,
            runtime_skill_materializer: _,
            subject_soul,
            conversation_key,
            compaction_checkpoint,
            subject_working_continuity,
            manifest_closure: _,
        } = materialized_recall;
        #[cfg(feature = "nonproduction-replay-harness")]
        let p8_no_execution_authority =
            crate::P8NoExecutionCounterfactualAuthority::issue_for_capability_free_production_recall(
                authority.safe_view.authority_ref(),
                &immutable_session.receipt,
                immutable_session.exact_closure.session_open_count,
                immutable_session.exact_closure.receipt_count,
            )?;
        let mut recall_closure = ProductionRecallClosure {
            agent_tool_selection_bindings,
            report,
            agent_tool_audit,
            long_term,
            procedural,
            authority,
            immutable_session,
            runtime_skill_materializer_dispatch,
            subject_soul,
            conversation_key,
            compaction_checkpoint,
            subject_working_continuity,
            #[cfg(feature = "nonproduction-replay-harness")]
            p8_no_execution_authority,
        };
        recall_closure
            .immutable_session
            .validate_for(recall_closure.report.temporal_operation)?;
        self.runtime_skill_materializer_resolver
            .validate_dispatch_for_operation(
                recall_closure.report.temporal_operation,
                &recall_closure.authority,
                recall_closure.runtime_skill_materializer_dispatch.as_ref(),
            )?;
        recall_closure.report.store_snapshot_consistent = true;
        if !defer_safe_report_finalization {
            let (governed_public_report, governed_operator_report) = build_governed_safe_reports(
                &recall_closure.authority,
                &recall_closure.immutable_session,
                &recall_closure.long_term,
                &recall_closure.procedural,
                &recall_closure.report.delivery_report,
            )?;
            recall_closure.report.governed_public_report = Some(governed_public_report);
            recall_closure.report.governed_operator_report = Some(governed_operator_report);
        }
        let hit_count = recall_closure
            .report
            .procedural_delivery_reports
            .iter()
            .filter(|report| report.selected)
            .count()
            .saturating_add(recall_closure.report.agent_skill_hits.len())
            .saturating_add(recall_closure.report.agent_tool_hints.len())
            .saturating_add(working_recall_hit_count(&recall_closure.report.working));
        let telemetry_payload = [
            ("memory_hit", (hit_count > 0).to_string()),
            ("hit_count", hit_count.to_string()),
            ("budget_report_id", runtime_budget.report_id.clone()),
            ("budget_limited_by", runtime_budget.limited_by.join(",")),
        ];
        self.audit("recall", true, "recall_completed");
        recall_closure.report.lifecycle_report = self.finish_lifecycle_success_with_payload(
            lifecycle,
            RuntimeLifecycleEventKind::RuntimeLifecycle,
            RuntimeLifecycleEffect::Inspect,
            false,
            "recall_completed",
            &telemetry_payload,
        )?;
        if let Some(selection) = shared_selection {
            recall_closure.report.shared_facts =
                selection.disclose(store_platform, store_platform.mounted_share_root()?, self)?;
        }
        Ok(recall_closure)
    }

    pub(super) fn recall_with_feature_flags(
        &self,
        request: MemoryRecallRequest,
        feature_flags: RecallFeatureFlags,
        purpose: RecallReadPurpose,
        trigger: RuntimeLifecycleTrigger,
    ) -> Result<MemoryRecallReport> {
        self.recall_closure_with_feature_flags(request, feature_flags, purpose, trigger, None, None)
            .map(|closure| closure.report)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(super) fn production_recall_closure(
        &self,
        request: MemoryRecallRequest,
        purpose: RecallReadPurpose,
        trigger: RuntimeLifecycleTrigger,
    ) -> Result<ProductionRecallClosure> {
        self.recall_closure_with_feature_flags(
            request,
            RecallFeatureFlags::default(),
            purpose,
            trigger,
            None,
            None,
        )
    }

    pub fn eval_recall(
        &self,
        mut request: MemoryEvalRecallRequest,
    ) -> Result<MemoryEvalRecallReport> {
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self.execute_with_runtime_budget_lease(&lease, || self.eval_recall(request));
        }
        self.ensure_visible("eval_recall", self.capabilities.recall)?;
        let runtime_budget = self.runtime_budget();
        request.benchmark_context = request
            .benchmark_context
            .as_ref()
            .map(canonicalize_eval_benchmark_context);
        let question_evaluation = MemoryEvalQuestionEvaluation::from_canonical_gold_count(
            request
                .benchmark_context
                .as_ref()
                .map_or(0, |context| context.expected_evidence_refs.len()),
        );
        let recall_limit = request.k.max(1);
        let recall = self.recall_with_feature_flags(
            MemoryRecallRequest {
                temporal_operation: crate::MemoryRecallTemporalOperation::Current,
                query: request.query.clone(),
                limit: recall_limit,
                structured_query_facets: request.structured_query_facets.clone(),
                tool_registry_refs: request.tool_registry_refs.clone(),
            },
            RecallFeatureFlags::default(),
            RecallReadPurpose::Query,
            RuntimeLifecycleTrigger::Evaluation,
        )?;
        let source_candidates = build_eval_recall_candidates(
            &recall.source_candidate_ids,
            &recall,
            request.include_graph_neighbors,
            request.include_score_breakdown,
        );
        let graph_anchor_candidates = build_eval_recall_candidates(
            &recall.graph_anchor_candidate_ids,
            &recall,
            request.include_graph_neighbors,
            request.include_score_breakdown,
        );
        let all_expanded_candidates = build_eval_recall_candidates(
            &recall.graph_rerank.expanded_candidate_ids,
            &recall,
            request.include_graph_neighbors,
            request.include_score_breakdown,
        );
        let expanded_candidates = if request.include_expanded_candidates {
            all_expanded_candidates.clone()
        } else {
            Vec::new()
        };
        let reranked_candidates = build_eval_recall_candidates(
            &recall.graph_rerank.reranked_candidate_ids,
            &recall,
            request.include_graph_neighbors,
            request.include_score_breakdown,
        );
        let selected_candidates = build_eval_recall_candidates(
            &recall.delivery_report.selected_candidate_ids,
            &recall,
            request.include_graph_neighbors,
            request.include_score_breakdown,
        );
        let rendered_candidates = build_eval_recall_rendered_candidates(
            &recall.delivery_report.rendered_capsules,
            &recall,
            request.include_graph_neighbors,
            request.include_score_breakdown,
        );
        let eval_candidate_pool = build_eval_candidate_pool(
            &source_candidates,
            &graph_anchor_candidates,
            &all_expanded_candidates,
            &reranked_candidates,
        );
        let ablation_report = self.build_eval_recall_ablation_report(
            &request,
            recall_limit,
            &question_evaluation,
            EvalRecallAblationBaseline {
                expanded_candidates: &all_expanded_candidates,
                selected_candidates: &selected_candidates,
                rendered_candidates: &rendered_candidates,
                rendered_chars: recall.delivery_report.rendered_chars,
                render_growth: recall.delivery_report.render_growth,
            },
        );
        let evidence_ref_index =
            build_eval_recall_evidence_ref_index(&eval_candidate_pool, &ablation_report)?;
        let stage_diagnostics =
            build_eval_recall_stage_diagnostics(EvalRecallStageDiagnosticInput {
                benchmark_context: request.benchmark_context.as_ref(),
                source_candidates: &source_candidates,
                graph_anchor_candidates: &graph_anchor_candidates,
                expanded_candidates: &all_expanded_candidates,
                reranked_candidates: &reranked_candidates,
                selected_candidates: &selected_candidates,
                rendered_candidates: &rendered_candidates,
                recall: &recall,
                ablation_report: &ablation_report,
            });
        let metrics = build_eval_recall_metrics(
            &request,
            source_candidates.len(),
            all_expanded_candidates.len(),
            selected_candidates.len(),
            rendered_candidates.len(),
            &reranked_candidates,
        );
        let missing_evidence_refs = if request.include_missing_evidence {
            missing_evidence_for_k(
                request
                    .benchmark_context
                    .as_ref()
                    .map(|context| context.expected_evidence_refs.as_slice())
                    .unwrap_or(&[]),
                &reranked_candidates,
                request.k.max(1),
            )
        } else {
            Vec::new()
        };
        let privacy_report = recall.privacy_report.clone();

        Ok(MemoryEvalRecallReport {
            query: request.query,
            benchmark_context: request.benchmark_context,
            question_evaluation,
            source_candidates,
            graph_anchor_candidates,
            expanded_candidates,
            eval_candidate_pool,
            graph_neighbors: if request.include_graph_neighbors {
                recall.graph_rerank.graph_neighbor_ids.clone()
            } else {
                Vec::new()
            },
            reranked_candidates,
            selected_candidates: selected_candidates.clone(),
            rendered_candidates: rendered_candidates.clone(),
            rendered_block_preview: render_eval_recall_block_preview(
                &recall.delivery_report.rendered_capsules,
            ),
            delivery_report: recall.delivery_report.clone(),
            evidence_ref_index,
            stage_diagnostics,
            metrics,
            missing_evidence_refs,
            budget_report: runtime_budget,
            privacy_report,
            facet_index_report: recall.facet_index_report,
            rank_fusion_report: recall.rank_fusion_report,
            coverage_selection_report: recall.coverage_selection_report,
            ablation_report,
            graph_index_report: recall.graph_index_report,
            graph_rerank: recall.graph_rerank,
            graph_gate: recall.graph_gate,
            compact_graph: recall.compact_graph,
            lifecycle_report: recall.lifecycle_report,
        })
    }

    pub(super) fn build_eval_recall_ablation_report(
        &self,
        request: &MemoryEvalRecallRequest,
        recall_limit: usize,
        question_evaluation: &MemoryEvalQuestionEvaluation,
        baseline: EvalRecallAblationBaseline<'_>,
    ) -> crate::MemoryEvalRecallAblationReport {
        let required_slices = [
            "facet_off",
            "rank_fusion_off",
            "coverage_selection_off",
            "delivery_relevance_fusion_off",
            "evidence_family_rotation_off",
            "render_capsule_off",
            "capsule_dedupe_off",
        ]
        .iter()
        .map(|name| (*name).to_string())
        .collect::<Vec<_>>();
        let expected_evidence_refs = request
            .benchmark_context
            .as_ref()
            .map(|context| context.expected_evidence_refs.as_slice())
            .unwrap_or(&[]);
        if question_evaluation.applicability == MemoryEvalEvidenceApplicability::NoGold {
            return crate::MemoryEvalRecallAblationReport {
                method: EVAL_RECALL_ABLATION_METHOD.to_string(),
                required_slices: Vec::new(),
                slices: Vec::new(),
                delivery_contribution_proven: false,
                render_growth: 0,
                blocked_reasons: Vec::new(),
            };
        }
        let plans = [
            EvalRecallAblationSlicePlan {
                name: "facet_off",
                feature_flags: RecallFeatureFlags {
                    facet_index: false,
                    ..RecallFeatureFlags::default()
                },
            },
            EvalRecallAblationSlicePlan {
                name: "rank_fusion_off",
                feature_flags: RecallFeatureFlags {
                    rank_fusion: false,
                    ..RecallFeatureFlags::default()
                },
            },
            EvalRecallAblationSlicePlan {
                name: "coverage_selection_off",
                feature_flags: RecallFeatureFlags {
                    coverage_selection: false,
                    ..RecallFeatureFlags::default()
                },
            },
            EvalRecallAblationSlicePlan {
                name: "delivery_relevance_fusion_off",
                feature_flags: RecallFeatureFlags {
                    delivery_relevance_fusion: false,
                    ..RecallFeatureFlags::default()
                },
            },
            EvalRecallAblationSlicePlan {
                name: "evidence_family_rotation_off",
                feature_flags: RecallFeatureFlags {
                    evidence_family_rotation: false,
                    ..RecallFeatureFlags::default()
                },
            },
            EvalRecallAblationSlicePlan {
                name: "render_capsule_off",
                feature_flags: RecallFeatureFlags {
                    render_capsule: false,
                    ..RecallFeatureFlags::default()
                },
            },
            EvalRecallAblationSlicePlan {
                name: "capsule_dedupe_off",
                feature_flags: RecallFeatureFlags {
                    capsule_dedupe: false,
                    ..RecallFeatureFlags::default()
                },
            },
        ];

        let slices = plans
            .iter()
            .map(|plan| {
                self.build_eval_recall_ablation_slice(
                    request,
                    recall_limit,
                    baseline.expanded_candidates,
                    baseline.selected_candidates,
                    baseline.rendered_candidates,
                    baseline.rendered_chars,
                    baseline.render_growth,
                    expected_evidence_refs,
                    *plan,
                )
            })
            .collect::<Vec<_>>();
        let mut blocked_reasons = slices
            .iter()
            .flat_map(|slice| slice.blocked_reasons.iter().cloned())
            .collect::<Vec<_>>();
        blocked_reasons.sort();
        blocked_reasons.dedup();

        crate::MemoryEvalRecallAblationReport {
            method: EVAL_RECALL_ABLATION_METHOD.to_string(),
            required_slices,
            delivery_contribution_proven: slices
                .iter()
                .any(|slice| slice.delivery_contribution_proven),
            render_growth: slices.iter().map(|slice| slice.render_growth).sum(),
            slices,
            blocked_reasons,
        }
    }
}

impl MemoryRuntime {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_eval_recall_ablation_slice(
        &self,
        request: &MemoryEvalRecallRequest,
        recall_limit: usize,
        baseline_expanded_candidates: &[MemoryEvalRecallCandidate],
        baseline_selected_candidates: &[MemoryEvalRecallCandidate],
        baseline_rendered_candidates: &[MemoryEvalRecallCandidate],
        baseline_rendered_chars: usize,
        baseline_render_growth: usize,
        expected_evidence_refs: &[String],
        plan: EvalRecallAblationSlicePlan,
    ) -> crate::MemoryEvalRecallAblationSlice {
        let mut blocked_reasons = Vec::new();
        if expected_evidence_refs.is_empty() {
            blocked_reasons.push("memory_eval_ablation_expected_evidence_missing".to_string());
        }
        let off_run = self.eval_recall_ablation_off_run(request, recall_limit, plan.feature_flags);
        let (report_available, off_run) = match off_run {
            Ok(off_run) => (true, Some(off_run)),
            Err(error) => {
                blocked_reasons.push(format!(
                    "memory_eval_ablation_off_run_failed:{}:{}",
                    plan.name,
                    error.stage()
                ));
                (false, None)
            }
        };
        let baseline_selected_evidence_refs =
            eval_recall_candidate_evidence_refs(baseline_selected_candidates);
        let off_run_selected_evidence_refs = off_run
            .as_ref()
            .map(|run| eval_recall_candidate_evidence_refs(&run.selected_candidates))
            .unwrap_or_default();
        let baseline_rendered_evidence_refs =
            eval_recall_candidate_evidence_refs(baseline_rendered_candidates);
        let off_run_rendered_evidence_refs = off_run
            .as_ref()
            .map(|run| eval_recall_candidate_evidence_refs(&run.rendered_candidates))
            .unwrap_or_default();
        let baseline_selected_candidate_ids =
            eval_recall_candidate_ids(baseline_selected_candidates);
        let off_run_selected_candidate_ids = off_run
            .as_ref()
            .map(|run| eval_recall_candidate_ids(&run.selected_candidates))
            .unwrap_or_default();
        let baseline_rendered_candidate_ids =
            eval_recall_candidate_ids(baseline_rendered_candidates);
        let off_run_rendered_candidate_ids = off_run
            .as_ref()
            .map(|run| eval_recall_candidate_ids(&run.rendered_candidates))
            .unwrap_or_default();
        let baseline_selected_candidate_bindings =
            eval_recall_candidate_evidence_bindings(baseline_selected_candidates);
        let off_run_selected_candidate_bindings = off_run
            .as_ref()
            .map(|run| eval_recall_candidate_evidence_bindings(&run.selected_candidates))
            .unwrap_or_default();
        let baseline_rendered_candidate_bindings =
            eval_recall_candidate_evidence_bindings(baseline_rendered_candidates);
        let off_run_rendered_candidate_bindings = off_run
            .as_ref()
            .map(|run| eval_recall_candidate_evidence_bindings(&run.rendered_candidates))
            .unwrap_or_default();
        let off_run_expanded_candidate_count = off_run
            .as_ref()
            .map(|run| run.expanded_candidates.len())
            .unwrap_or_default();
        let off_run_selected_candidate_count = off_run
            .as_ref()
            .map(|run| run.selected_candidates.len())
            .unwrap_or_default();
        let off_run_rendered_candidate_count = off_run
            .as_ref()
            .map(|run| run.rendered_candidates.len())
            .unwrap_or_default();
        let off_run_rendered_chars = off_run
            .as_ref()
            .map(|run| run.rendered_chars)
            .unwrap_or_default();
        let off_run_render_growth = off_run
            .as_ref()
            .map(|run| run.render_growth)
            .unwrap_or_default();
        let (
            delivery_contribution_proven,
            delivery_affected_candidate_count,
            selected_evidence_hit_delta,
            rendered_evidence_hit_delta,
            selected_all_hit_lost,
            rendered_all_hit_lost,
            expanded_candidate_delta,
            selected_candidate_delta,
            rendered_candidate_delta,
            rendered_char_delta,
            render_growth,
        ) = if let Some(off_run) = off_run.as_ref() {
            let (baseline_selected_hits, baseline_selected_all_hit) =
                eval_recall_evidence_hit_score(
                    expected_evidence_refs,
                    baseline_selected_candidates,
                );
            let (off_selected_hits, off_selected_all_hit) = eval_recall_evidence_hit_score(
                expected_evidence_refs,
                &off_run.selected_candidates,
            );
            let (baseline_rendered_hits, baseline_rendered_all_hit) =
                eval_recall_evidence_hit_score(
                    expected_evidence_refs,
                    baseline_rendered_candidates,
                );
            let (off_rendered_hits, off_rendered_all_hit) = eval_recall_evidence_hit_score(
                expected_evidence_refs,
                &off_run.rendered_candidates,
            );
            (
                eval_recall_ablation_delivery_contribution_proven(
                    expected_evidence_refs,
                    baseline_selected_candidates,
                    baseline_rendered_candidates,
                    &off_run.selected_candidates,
                    &off_run.rendered_candidates,
                ),
                eval_recall_ablation_delivery_affected_candidate_count(
                    baseline_selected_candidates,
                    baseline_rendered_candidates,
                    &off_run.selected_candidates,
                    &off_run.rendered_candidates,
                ),
                signed_count_delta(baseline_selected_hits, off_selected_hits),
                signed_count_delta(baseline_rendered_hits, off_rendered_hits),
                baseline_selected_all_hit && !off_selected_all_hit,
                baseline_rendered_all_hit && !off_rendered_all_hit,
                signed_count_delta(
                    baseline_expanded_candidates.len(),
                    off_run.expanded_candidates.len(),
                ),
                signed_count_delta(
                    baseline_selected_candidates.len(),
                    off_run.selected_candidates.len(),
                ),
                signed_count_delta(
                    baseline_rendered_candidates.len(),
                    off_run.rendered_candidates.len(),
                ),
                signed_count_delta(baseline_rendered_chars, off_run.rendered_chars),
                baseline_render_growth.max(off_run.render_growth),
            )
        } else {
            (false, 0, 0, 0, false, false, 0, 0, 0, 0, 0)
        };

        blocked_reasons.sort();
        blocked_reasons.dedup();

        crate::MemoryEvalRecallAblationSlice {
            name: plan.name.to_string(),
            feature_enabled: false,
            report_available,
            delivery_contribution_proven: delivery_contribution_proven
                && blocked_reasons.is_empty(),
            delivery_affected_candidate_count,
            selected_evidence_hit_delta,
            rendered_evidence_hit_delta,
            selected_all_hit_lost,
            rendered_all_hit_lost,
            baseline_selected_evidence_refs,
            off_run_selected_evidence_refs,
            baseline_rendered_evidence_refs,
            off_run_rendered_evidence_refs,
            baseline_selected_candidate_ids,
            off_run_selected_candidate_ids,
            baseline_rendered_candidate_ids,
            off_run_rendered_candidate_ids,
            baseline_selected_candidate_bindings,
            off_run_selected_candidate_bindings,
            baseline_rendered_candidate_bindings,
            off_run_rendered_candidate_bindings,
            baseline_expanded_candidate_count: baseline_expanded_candidates.len(),
            off_run_expanded_candidate_count,
            baseline_selected_candidate_count: baseline_selected_candidates.len(),
            off_run_selected_candidate_count,
            baseline_rendered_candidate_count: baseline_rendered_candidates.len(),
            off_run_rendered_candidate_count,
            baseline_rendered_chars,
            off_run_rendered_chars,
            baseline_render_growth,
            off_run_render_growth,
            expanded_candidate_delta,
            selected_candidate_delta,
            rendered_candidate_delta,
            rendered_char_delta,
            render_growth,
            blocked_reasons,
        }
    }

    pub(super) fn eval_recall_ablation_off_run(
        &self,
        request: &MemoryEvalRecallRequest,
        recall_limit: usize,
        feature_flags: RecallFeatureFlags,
    ) -> Result<EvalRecallAblationOffRun> {
        let recall = self.recall_with_feature_flags(
            MemoryRecallRequest {
                temporal_operation: crate::MemoryRecallTemporalOperation::Current,
                query: request.query.clone(),
                limit: recall_limit,
                structured_query_facets: request.structured_query_facets.clone(),
                tool_registry_refs: request.tool_registry_refs.clone(),
            },
            feature_flags,
            RecallReadPurpose::Query,
            RuntimeLifecycleTrigger::Evaluation,
        )?;
        let expanded_candidates = build_eval_recall_candidates(
            &recall.graph_rerank.expanded_candidate_ids,
            &recall,
            request.include_graph_neighbors,
            request.include_score_breakdown,
        );
        let selected_candidates = build_eval_recall_candidates(
            &recall.delivery_report.selected_candidate_ids,
            &recall,
            request.include_graph_neighbors,
            request.include_score_breakdown,
        );
        let rendered_candidates = build_eval_recall_rendered_candidates(
            &recall.delivery_report.rendered_capsules,
            &recall,
            request.include_graph_neighbors,
            request.include_score_breakdown,
        );

        Ok(EvalRecallAblationOffRun {
            expanded_candidates,
            selected_candidates,
            rendered_candidates,
            rendered_chars: recall.delivery_report.rendered_chars,
            render_growth: recall.delivery_report.render_growth,
        })
    }

    pub(super) fn load_persistent_recall_graph(
        &self,
        read_view: &RecallReadView,
        source_candidate_ids: &[String],
        long_term_owner_states: &BTreeMap<GovernedMemoryOwnerRef, MaterializedLongTermRecallState>,
    ) -> PersistentRecallGraphLoadReport {
        let memory_space_id = self.config.memory_space_id.as_str();
        let mounted_subject_id = self.config.scoped_runtime.mounted_subject_id.trim();
        let expected_scope_digest = memory_graph_scope_digest(memory_space_id, mounted_subject_id);
        let manifest = match read_memory_graph_scope_manifest(
            read_view,
            memory_space_id,
            mounted_subject_id,
        ) {
            Ok(Some(manifest)) => manifest,
            Ok(None) => {
                return PersistentRecallGraphLoadReport {
                    scope_digest: expected_scope_digest,
                    ..PersistentRecallGraphLoadReport::default()
                }
            }
            Err(failures) => {
                return persistent_graph_integrity_incident(
                    expected_scope_digest,
                    None,
                    None,
                    failures,
                )
            }
        };

        let manifest_index_refs = manifest
            .recall_indexes
            .iter()
            .map(|dependency| (dependency.storage_key.as_str(), dependency))
            .collect::<BTreeMap<_, _>>();
        let mut selected_index_refs = Vec::new();
        let mut budget_deferred_indexes = BTreeSet::new();
        let mut budget_deferred_source_anchor_ids = BTreeSet::new();
        for candidate_id in source_candidate_ids {
            let key =
                memory_graph_recall_index_key(memory_space_id, mounted_subject_id, candidate_id);
            let Some(dependency) = manifest_index_refs.get(key.as_str()).copied() else {
                continue;
            };
            if read_view.is_graph_index_budget_deferred(&key) {
                budget_deferred_indexes.insert(dependency.storage_key.as_str());
                budget_deferred_source_anchor_ids.insert(candidate_id.clone());
            } else {
                selected_index_refs.push(dependency.clone());
            }
        }
        selected_index_refs.sort();
        selected_index_refs.dedup();

        let limits = self.runtime_budget().graph_expansion_budget;
        let closure = match load_memory_graph_closure(
            read_view,
            &manifest,
            &selected_index_refs,
            Some(GraphClosureLoadLimits {
                max_nodes: limits.max_graph_nodes_loaded,
                max_edges: limits.max_graph_edges_loaded,
                max_backlinks: limits.max_backlinks_loaded,
            }),
        ) {
            Ok(closure) => closure,
            Err(failures) => {
                return persistent_graph_integrity_incident(
                    expected_scope_digest,
                    Some(manifest.manifest_generation),
                    Some(manifest.graph_revision),
                    failures,
                )
            }
        };
        let owner_bindings = match self.graph_owner_bindings_from_read_view(
            read_view,
            read_view,
            &closure.node_memberships,
        ) {
            Ok(bindings) => bindings,
            Err(_) => {
                return persistent_graph_integrity_incident(
                    expected_scope_digest,
                    Some(manifest.manifest_generation),
                    Some(manifest.graph_revision),
                    vec!["memory_graph_owner_read_failed".to_string()],
                )
            }
        };
        let mut failures = validate_memory_graph_read_chain(
            &closure.manifest,
            &closure.indexes,
            &closure.node_memberships,
            &closure.edge_memberships,
            &closure.backlink_memberships,
            &closure.nodes,
            &closure.edges,
            &closure.backlinks,
            &owner_bindings,
        )
        .failures;
        failures.extend(
            validate_memory_graph_revision_doc(&closure.manifest, &closure.revision).failures,
        );
        failures.sort();
        failures.dedup();
        if !failures.is_empty() {
            return persistent_graph_integrity_incident(
                expected_scope_digest,
                Some(manifest.manifest_generation),
                Some(manifest.graph_revision),
                failures,
            );
        }

        let eligible_candidate_ids = owner_bindings
            .iter()
            .filter(|binding| {
                binding.visible
                    && match binding.owner_ref.owner_plane {
                        GovernedMemoryOwnerPlane::LongTerm => long_term_owner_states
                            .get(&binding.owner_ref)
                            .is_some_and(|state| {
                                state.projection.material.owner_revision == binding.owner_revision
                                    && state.dynamic_state_resolution.current_decision.eligibility
                                        == GovernedRecallEligibility::EligibleCurrent
                            }),
                        GovernedMemoryOwnerPlane::EvidenceDocument => true,
                        GovernedMemoryOwnerPlane::ConversationTranscript
                        | GovernedMemoryOwnerPlane::MemoryGraph
                        | GovernedMemoryOwnerPlane::RuntimeSkill
                        | GovernedMemoryOwnerPlane::AgentToolExperience => false,
                    }
            })
            .map(|binding| governed_memory_recall_candidate_id(&binding.owner_ref))
            .collect::<BTreeSet<_>>();
        let eligible_candidate_id_order =
            eligible_candidate_ids.iter().cloned().collect::<Vec<_>>();
        let mut matched_source_anchor_ids = closure
            .indexes
            .iter()
            .map(|index| index.owner_candidate_id.clone())
            .filter(|candidate_id| eligible_candidate_ids.contains(candidate_id))
            .collect::<Vec<_>>();
        matched_source_anchor_ids.sort();
        matched_source_anchor_ids.dedup();
        let mut expanded_node_ids = closure
            .node_memberships
            .iter()
            .map(|membership| governed_memory_recall_candidate_id(&membership.owner_ref))
            .filter(|candidate_id| eligible_candidate_ids.contains(candidate_id))
            .collect::<Vec<_>>();
        expanded_node_ids.sort();
        expanded_node_ids.dedup();
        let graph = project_persistent_graph_to_owner_candidates(&closure)
            .map(|graph| filter_temporal_graph_for_index(&graph, &eligible_candidate_id_order, &[]))
            .filter(|graph| !graph.nodes.is_empty());
        let full_scope_closure_verified = closure.full_scope_closure;
        let candidate_owner_refs = closure
            .node_memberships
            .iter()
            .filter_map(|membership| {
                let candidate_id = governed_memory_recall_candidate_id(&membership.owner_ref);
                eligible_candidate_ids
                    .contains(&candidate_id)
                    .then(|| (candidate_id, membership.owner_ref.clone()))
            })
            .collect();
        PersistentRecallGraphLoadReport {
            graph,
            indexes: closure.indexes,
            failures: Vec::new(),
            index_failures: Vec::new(),
            manifest_contract_verified: true,
            selected_dependency_chain_verified: true,
            full_scope_closure_verified,
            manifest_generation: Some(manifest.manifest_generation),
            graph_revision: Some(manifest.graph_revision),
            scope_digest: expected_scope_digest,
            maintenance_required: false,
            incident_token: None,
            read_path_mutation_delta: 0,
            matched_source_anchor_ids,
            budget_deferred_source_anchor_count: budget_deferred_indexes.len(),
            budget_deferred_source_anchor_ids,
            expanded_node_ids,
            candidate_owner_refs,
        }
    }

    pub(super) fn plan_evidence_document_graph_changes(
        &self,
        changes: &BTreeMap<GovernedMemoryOwnerRef, Option<Box<GovernedEvidenceDocument>>>,
        existing_manifest: Option<&GovernedEvidenceSourceClaimManifest>,
        target_subject_id: &str,
    ) -> Result<MemoryStoreMutationPlan> {
        if changes.is_empty() {
            return Ok(MemoryStoreMutationPlan::default());
        }
        let previous = self
            .load_graph_closure_for_mutation(target_subject_id)
            .map_err(|failures| {
                Error::config("evidence_document_graph_plan", failures.join(","))
            })?;
        let affected_owner_refs = changes.keys().cloned().collect::<BTreeSet<_>>();
        let removed_node_ids = previous
            .as_ref()
            .map(|closure| {
                closure
                    .node_memberships
                    .iter()
                    .filter(|membership| affected_owner_refs.contains(&membership.owner_ref))
                    .map(|membership| membership.node_id.clone())
                    .collect::<BTreeSet<_>>()
            })
            .unwrap_or_default();
        let mut nodes = previous
            .as_ref()
            .map(|closure| {
                closure
                    .nodes
                    .iter()
                    .filter(|node| !removed_node_ids.contains(&node.node_id))
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let retained_node_ids = nodes
            .iter()
            .map(|node| node.node_id.clone())
            .collect::<BTreeSet<_>>();
        let edges = previous
            .as_ref()
            .map(|closure| {
                closure
                    .edges
                    .iter()
                    .filter(|edge| {
                        retained_node_ids.contains(&edge.from_node_id)
                            && retained_node_ids.contains(&edge.to_node_id)
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut owner_refs_by_node = previous
            .as_ref()
            .map(|closure| {
                closure
                    .node_memberships
                    .iter()
                    .filter(|membership| !removed_node_ids.contains(&membership.node_id))
                    .map(|membership| (membership.node_id.clone(), membership.owner_ref.clone()))
                    .collect::<BTreeMap<_, _>>()
            })
            .unwrap_or_default();
        let mut backlink_by_source = previous
            .as_ref()
            .map(|closure| {
                closure
                    .backlinks
                    .iter()
                    .map(|backlink| (backlink.source_id.clone(), backlink.clone()))
                    .collect::<BTreeMap<_, _>>()
            })
            .unwrap_or_default();

        for (owner_ref, document) in changes {
            let Some(document) = document else {
                continue;
            };
            let node_id = governed_memory_recall_candidate_id(owner_ref);
            nodes.push(MemoryGraphNode {
                node_id: node_id.clone(),
                kind: MemoryGraphNodeKind::MemoryRecord,
                label: "governed-evidence-document".to_string(),
                evidence_refs: vec![document.canonical_evidence_group.clone()],
            });
            owner_refs_by_node.insert(node_id, owner_ref.clone());
            backlink_by_source.insert(
                document.canonical_evidence_group.clone(),
                EvidenceBacklink {
                    source_kind: "governed_evidence_document".to_string(),
                    source_id: document.canonical_evidence_group.clone(),
                    fingerprint: stable_hash_hex(&(
                        "governed_evidence_document_backlink_v1",
                        document.canonical_evidence_group.as_str(),
                    )),
                },
            );
        }

        let required_backlink_sources = nodes
            .iter()
            .flat_map(|node| node.evidence_refs.iter().cloned())
            .chain(
                edges
                    .iter()
                    .flat_map(|edge| edge.evidence_refs.iter().cloned()),
            )
            .collect::<BTreeSet<_>>();
        let backlinks = required_backlink_sources
            .iter()
            .map(|source_id| {
                backlink_by_source.get(source_id).cloned().ok_or_else(|| {
                    Error::config(
                        "evidence_document_graph_plan",
                        "memory_graph_backlink_missing_for_retained_evidence",
                    )
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let mounted_subject_id = target_subject_id.trim();
        let graph_preconditions = memory_graph_closure_preconditions(
            previous.as_ref(),
            &self.config.memory_space_id,
            mounted_subject_id,
        )?;
        if nodes.is_empty() {
            return Ok(MemoryStoreMutationPlan {
                mutations: previous
                    .as_ref()
                    .map(memory_graph_closure_delete_mutations)
                    .unwrap_or_default(),
                preconditions: graph_preconditions,
                blob_preconditions: Vec::new(),
            });
        }

        let mut owner_bindings = Vec::with_capacity(nodes.len());
        for node in &nodes {
            let owner_ref = owner_refs_by_node.get(&node.node_id).ok_or_else(|| {
                Error::config(
                    "evidence_document_graph_plan",
                    "memory_graph_typed_owner_binding_missing",
                )
            })?;
            match owner_ref.owner_plane {
                GovernedMemoryOwnerPlane::LongTerm => {
                    let owner = self
                        .config
                        .long_term_memory_read_store
                        .get(&owner_ref.owner_id)?
                        .ok_or_else(|| {
                            Error::config(
                                "evidence_document_graph_plan",
                                "memory_graph_long_term_owner_missing",
                            )
                        })?;
                    let governed = GovernedLongTermMemoryReadView {
                        runtime: self,
                        inner: self.config.long_term_memory_read_store.as_ref(),
                        facet_store: self.config.store_platform.as_ref(),
                    };
                    owner_bindings.push(MemoryGraphOwnerBinding {
                        node_id: node.node_id.clone(),
                        owner_ref: owner_ref.clone(),
                        owner_revision: owner.owner_revision,
                        visible: governed.get(&owner_ref.owner_id)?.is_some(),
                    });
                }
                GovernedMemoryOwnerPlane::EvidenceDocument => {
                    let (owner_revision, visible) = if let Some(document) =
                        changes.get(owner_ref).and_then(Option::as_deref)
                    {
                        (
                            document.owner_revision,
                            self.evidence_document_visible_to_subject(document, mounted_subject_id),
                        )
                    } else if let Some(binding) = existing_manifest.and_then(|manifest| {
                        scoped_governed_evidence_document_key(
                            &self.config.memory_space_id,
                            &owner_ref.owner_id,
                        )
                        .ok()
                        .and_then(|key| manifest.binding_for_owner(&key))
                    }) {
                        (
                            binding.owner_revision,
                            binding.privacy.projection_content_allowed(),
                        )
                    } else {
                        let document = self
                            .read_evidence_document_from_store(owner_ref.owner_id.as_str())?
                            .ok_or_else(|| {
                                Error::config(
                                    "evidence_document_graph_plan",
                                    "memory_graph_evidence_owner_missing",
                                )
                            })?;
                        (
                            document.owner_revision,
                            self.evidence_document_visible_to_subject(
                                &document,
                                mounted_subject_id,
                            ),
                        )
                    };
                    owner_bindings.push(MemoryGraphOwnerBinding {
                        node_id: node.node_id.clone(),
                        owner_ref: owner_ref.clone(),
                        owner_revision,
                        visible,
                    });
                }
                _ => {
                    return Err(Error::config(
                        "evidence_document_graph_plan",
                        "memory_graph_owner_plane_unsupported",
                    ));
                }
            }
        }
        let graph_plan =
            plan_temporal_memory_graph_write("memory_graph.write", nodes, edges, backlinks);
        if !graph_plan.accepted {
            return Err(Error::config(
                "evidence_document_graph_plan",
                graph_plan.gate_failures.join(","),
            ));
        }
        let persistence = build_memory_graph_persistence_plan(
            self.config.memory_space_id.clone(),
            mounted_subject_id.to_string(),
            previous
                .as_ref()
                .map(|closure| closure.manifest.manifest_generation.saturating_add(1))
                .unwrap_or(1),
            graph_plan.nodes.clone(),
            graph_plan.edges.clone(),
            graph_plan.backlinks.clone(),
            owner_bindings,
        );
        if !persistence.accepted {
            return Err(Error::config(
                "evidence_document_graph_plan",
                persistence.failures.join(","),
            ));
        }
        let planned =
            temporal_memory_graph_plan_mutations(&graph_plan, &persistence, previous.as_ref())?;
        Ok(MemoryStoreMutationPlan {
            mutations: planned.mutations,
            preconditions: graph_preconditions,
            blob_preconditions: Vec::new(),
        })
    }

    pub(super) fn read_evidence_document_from_store(
        &self,
        document_id: &str,
    ) -> Result<Option<GovernedEvidenceDocument>> {
        let Some(store) = self.config.store_platform.as_ref() else {
            return Ok(None);
        };
        self.read_evidence_document_from_platform(store, document_id)
    }

    pub(super) fn read_evidence_document_from_platform(
        &self,
        store: &StorePlatform,
        document_id: &str,
    ) -> Result<Option<GovernedEvidenceDocument>> {
        let key = scoped_governed_evidence_document_key(&self.config.memory_space_id, document_id)?;
        let document = store
            .read_json_docs_by_keys(
                GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                std::slice::from_ref(&key),
            )?
            .into_iter()
            .next()
            .map(|raw| {
                serde_json::from_value::<GovernedEvidenceDocument>(raw.value)
                    .map(|document| (raw.key, document))
                    .map_err(|error| Error::config("evidence_document_read", error.to_string()))
            })
            .transpose()?;
        let source_ref_key = document
            .as_ref()
            .map(|(_, document)| governed_evidence_source_ref_from_document(document))
            .transpose()?
            .map(|source_ref| source_ref.physical_key);
        let source_ref_keys = source_ref_key.iter().cloned().collect::<Vec<_>>();
        let source_ref = store
            .read_json_docs_by_keys(GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE, &source_ref_keys)?
            .into_iter()
            .next()
            .map(|raw| {
                serde_json::from_value::<GovernedEvidenceSourceRef>(raw.value)
                    .map(|source_ref| (raw.key, source_ref))
                    .map_err(|error| Error::config("evidence_document_read", error.to_string()))
            })
            .transpose()?;
        match (document, source_ref) {
            (None, _) => Ok(None),
            (Some((observed_key, document)), Some((observed_source_ref_key, source_ref)))
                if observed_key == key
                    && document.document_id == document_id
                    && source_ref_key.as_deref() == Some(observed_source_ref_key.as_str())
                    && validate_governed_evidence_source_ref(&document, &source_ref).is_ok() =>
            {
                Ok(Some(document))
            }
            _ => Err(Error::config(
                "evidence_document_read",
                "evidence_document_source_ref_contract_invalid",
            )),
        }
    }

    pub(super) fn load_governed_recall_owner_material(
        &self,
        read_view: &RecallReadView,
        long_term_store: &dyn LongTermMemoryReadStore,
        owner_ref: &GovernedMemoryOwnerRef,
    ) -> Result<Option<GovernedRecallOwnerMaterial>> {
        match owner_ref.owner_plane {
            GovernedMemoryOwnerPlane::LongTerm => Ok(long_term_store
                .get(&owner_ref.owner_id)?
                .map(GovernedRecallOwnerMaterial::LongTerm)),
            GovernedMemoryOwnerPlane::EvidenceDocument => Ok(self
                .read_evidence_document_from_view(read_view, &owner_ref.owner_id)?
                .map(GovernedRecallOwnerMaterial::EvidenceDocument)),
            _ => Ok(None),
        }
    }

    pub(super) fn read_evidence_document_from_view(
        &self,
        read_view: &RecallReadView,
        document_id: &str,
    ) -> Result<Option<GovernedEvidenceDocument>> {
        let key = scoped_governed_evidence_document_key(&self.config.memory_space_id, document_id)?;
        let Some(document) = read_view
            .json::<GovernedEvidenceDocument>(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, &key)?
        else {
            return Ok(None);
        };
        if document.document_id != document_id {
            return Err(Error::config(
                "evidence_document_read",
                "evidence document address identity drift",
            ));
        }
        let expected = governed_evidence_source_ref_from_document(&document)?;
        let Some(source_ref) = read_view.json::<GovernedEvidenceSourceRef>(
            GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
            &expected.physical_key,
        )?
        else {
            return Err(Error::config(
                "evidence_document_read",
                "evidence document source ref is missing",
            ));
        };
        validate_governed_evidence_source_ref(&document, &source_ref)
            .map_err(|error| Error::config("evidence_document_read", format!("{error:?}")))?;
        Ok(Some(document))
    }

    pub(super) fn graph_owner_bindings(
        &self,
        memberships: &[MemoryGraphNodeMembership],
    ) -> Result<Vec<MemoryGraphOwnerBinding>> {
        self.graph_owner_bindings_from_store_for_subject(
            self.config.long_term_memory_read_store.as_ref(),
            self.config.store_platform.as_ref(),
            memberships,
            &self.config.scoped_runtime.mounted_subject_id,
        )
    }
}
