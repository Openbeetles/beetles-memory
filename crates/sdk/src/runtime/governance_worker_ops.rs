#![allow(unused_imports)]
use super::governed_knowledge_ops::ownership::{validate_batch, ReplacementFence};
use super::*;
use std::fmt::Write as _;

impl MemoryRuntime {
    pub fn list_memory_governance_policies(
        &self,
        request: crate::MemoryLongTermPolicyListRequest,
    ) -> Result<crate::MemoryLongTermPolicyListReport> {
        self.ensure_visible(
            "long_term_control.policy.list",
            self.capabilities.long_term_control_inspect,
        )?;
        let policies = self.readable_governance_policies()?;
        let total_visible = policies.len();
        let snapshot = sha256_field_digest(&[
            b"long_term_policy_catalog_v1",
            self.config.memory_space_id.as_bytes(),
            self.config.scoped_runtime.mounted_subject_id.as_bytes(),
            &serde_json::to_vec(&policies)
                .map_err(|error| Error::config("long_term_policy_cursor", error.to_string()))?,
        ]);
        let start = if let Some(cursor) = request.cursor.as_deref() {
            let (digest, id): (String, String) = serde_json::from_str(cursor).map_err(|_| {
                Error::invalid_input("long_term_policy_cursor", "invalid policy cursor")
            })?;
            if digest != snapshot {
                return Err(Error::conflict(
                    "long_term_policy_cursor",
                    "policy catalog changed",
                ));
            }
            policies
                .iter()
                .position(|policy| policy.policy_id == id)
                .map(|n| n + 1)
                .ok_or_else(|| {
                    Error::invalid_input("long_term_policy_cursor", "unknown policy anchor")
                })?
        } else {
            0
        };
        let end = start
            .saturating_add(request.limit.clamp(1, MAX_LONG_TERM_MEMORY_ITEMS))
            .min(total_visible);
        let next_cursor = if end < total_visible {
            Some(
                serde_json::to_string(&(snapshot, &policies[end - 1].policy_id))
                    .map_err(|error| Error::config("long_term_policy_cursor", error.to_string()))?,
            )
        } else {
            None
        };
        let now = self.config.clock.now_secs();
        Ok(crate::MemoryLongTermPolicyListReport {
            policies: policies
                .into_iter()
                .skip(start)
                .take(end - start)
                .map(|policy| crate::MemoryLongTermPolicyView {
                    effective: policy.effective_at(now),
                    policy,
                })
                .collect(),
            next_cursor,
            total_visible,
        })
    }

    pub fn get_memory_governance_policy(
        &self,
        request: crate::MemoryLongTermPolicyDetailRequest,
    ) -> Result<crate::MemoryLongTermPolicyDetailReport> {
        self.ensure_visible(
            "long_term_control.policy.detail",
            self.capabilities.long_term_control_inspect,
        )?;
        let now = self.config.clock.now_secs();
        Ok(crate::MemoryLongTermPolicyDetailReport {
            policy: self
                .readable_governance_policies()?
                .into_iter()
                .find(|policy| policy.policy_id == request.policy_id)
                .map(|policy| crate::MemoryLongTermPolicyView {
                    effective: policy.effective_at(now),
                    policy,
                }),
        })
    }

    pub fn mutate_memory_governance_policy(
        &self,
        operation_id: impl Into<String>,
        mut request: MemoryLongTermPolicyRequest,
    ) -> Result<MemoryMutationExecution<MemoryGovernancePolicyMutationReport>> {
        self.validate_policy_authority()?;
        self.ensure_visible(
            "long_term_control.policy",
            self.capabilities.long_term_control_policy,
        )?;
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self.execute_with_runtime_budget_lease(&lease, || {
                self.mutate_memory_governance_policy(operation_id, request)
            });
        }
        if let bm_core::memory::MemoryGovernancePolicyMutation::Pause { selector, .. }
        | bm_core::memory::MemoryGovernancePolicyMutation::Suppress { selector, .. } =
            &mut request.operation
        {
            selector
                .memory_space_id
                .get_or_insert_with(|| self.config.memory_space_id.clone());
            selector
                .subject_id
                .get_or_insert_with(|| self.config.scoped_runtime.mounted_subject_id.clone());
            if selector.memory_space_id.as_deref() != Some(self.config.memory_space_id.as_str())
                || selector.subject_id.as_deref()
                    != Some(self.config.scoped_runtime.mounted_subject_id.as_str())
            {
                return Err(Error::invalid_input(
                    "long_term_policy_authority",
                    "policy selector is outside the mounted scope",
                ));
            }
        }
        let context = self.memory_mutation_execution_context(
            operation_id.into(),
            MemoryMutationOperationKind::LongTermControl {
                operation: request.operation.control_operation(),
            },
            &request,
        )?;
        if let Some(receipt) = self.preflight_memory_mutation_operation(&context)? {
            return Ok(MemoryMutationExecution::Replayed { receipt });
        }
        let (core_report, mutation_plan) = self.plan_memory_governance_policy_mutation(
            request.operation,
            &context.identity,
            request.reason,
            request.dry_run,
            self.config.clock.now_secs(),
        )?;
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::OperatorAction,
            RuntimeLifecycleTrigger::OperatorRequested,
            request.mode_input,
        );
        let changed = !core_report.dry_run && core_report.accepted;
        if !changed {
            let report =
                lifecycle.finish_success(self.config.clock.now_secs(), false, "policy dry run");
            return Ok(MemoryMutationExecution::Rejected {
                report: memory_governance_policy_report_from_core(core_report, report),
            });
        }
        let lifecycle_payload = [
            (
                "action",
                RuntimeOperatorAction::LongTermMemoryPolicyControl
                    .as_str()
                    .to_string(),
            ),
            ("control_operation", core_report.operation.to_string()),
            ("accepted", "true".to_string()),
            (
                "policy_id",
                core_report.policy_id.clone().unwrap_or_default(),
            ),
        ];
        let (lifecycle_report, transaction) = self.commit_memory_write_transaction_with_operation(
            MemoryWriteTransactionCommit {
                lifecycle,
                operation: "long_term_control.policy",
                lifecycle_kind: RuntimeLifecycleEventKind::OperatorAction,
                lifecycle_effect: RuntimeLifecycleEffect::RecordOperatorAction,
                changed,
                summary: format!("{} accepted=true", core_report.operation),
                extra_payload: &lifecycle_payload,
                plan: mutation_plan,
                changed_count: 1,
            },
            Some(context),
        )?;
        let receipt = transaction
            .mutation_receipt
            .ok_or_else(|| Error::config("long_term_policy_commit", "missing durable receipt"))?;
        if transaction.mutation_replayed {
            return Ok(MemoryMutationExecution::Replayed { receipt });
        }
        Ok(MemoryMutationExecution::Committed {
            report: memory_governance_policy_report_from_core(core_report, lifecycle_report),
            receipt,
        })
    }

    pub fn upsert_agent_tool_registry(
        &self,
        registry: AgentToolRegistrySnapshot,
    ) -> Result<AgentToolRegistryReport> {
        self.ensure_subject_authority()?;
        validate_agent_tool_registry_snapshot(self.config.profile, &registry)
            .map_err(|error| Error::config(error.stage(), error.to_string()))?;
        {
            let mut registries = self
                .agent_tool_registries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(existing) = registries
                .iter_mut()
                .find(|existing| existing.registry_id == registry.registry_id)
            {
                *existing = registry;
            } else {
                registries.push(registry);
            }
        }
        self.agent_tool_registry_report()
    }

    pub fn delete_agent_tool_registry(&self, registry_id: &str) -> Result<AgentToolRegistryReport> {
        self.ensure_subject_authority()?;
        self.agent_tool_registries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|registry| registry.registry_id != registry_id);
        self.agent_tool_registry_report()
    }

    pub fn agent_tool_registry_report(&self) -> Result<AgentToolRegistryReport> {
        self.ensure_subject_authority()?;
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self
                .execute_with_runtime_budget_lease(&lease, || self.agent_tool_registry_report());
        }
        let registries = self.agent_tool_registries();
        let mut report = build_agent_tool_registry_report(self.config.profile, &registries, &[]);
        if report.forbidden_by_profile {
            return Ok(report);
        }
        if !self.procedural_subject_active() {
            report.read_availability =
                crate::ProceduralLearningReadAvailabilityV1::SubjectUnavailable;
            report.governed_experiences = None;
            report.stale_experiences = None;
            return Ok(report);
        }
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "agent_tool_registry_report",
                "typed experience inspection requires StorePlatform",
            )
        })?;
        let budget = self.runtime_budget();
        let scope = AgentToolExperienceOwningScopeV1::Subject {
            mounted_subject_id: self.config.scoped_runtime.mounted_subject_id.clone(),
        };
        let outcome = store.with_recall_immutable_read_session(&budget, |context| {
            context.materialize_agent_tool_experience_scope(
                &self.config.memory_space_id,
                &scope,
                budget
                    .governed_state_budget
                    .max_agent_tool_experience_owners_per_subject,
                budget
                    .governed_state_budget
                    .max_agent_tool_experience_revisions_per_owner,
                None,
            )?;
            let view = context.take_materialized_view();
            let closure = view
                .agent_tool_experience_scope(&self.config.memory_space_id, &scope)
                .ok_or_else(|| {
                    Error::config(
                        "agent_tool_registry_report",
                        "exact scope was not materialized",
                    )
                })?;
            report.read_availability = closure.read_availability();
            if !report.read_availability.is_ready() {
                report.governed_experiences = None;
                report.stale_experiences = None;
                return Ok(report);
            }
            let mut governed = 0;
            let mut stale = 0;
            for material in closure.owners().iter().filter_map(|owner| owner.material()) {
                governed += 1;
                if !registries.iter().any(|registry| {
                    registry.registry_id == material.registry_id
                        && registry.scope == material.registry_scope
                        && registry.tools.iter().any(|tool| {
                            tool.tool_id == material.tool_id
                                && tool.schema_fingerprint == material.schema_fingerprint
                        })
                }) {
                    stale += 1;
                }
            }
            report.governed_experiences = Some(governed);
            report.stale_experiences = Some(stale);
            Ok(report)
        })?;
        Ok(outcome.output)
    }

    pub(super) fn procedural_subject_active(&self) -> bool {
        self.config.subject_registry.memory_space_id == self.config.memory_space_id
            && self
                .config
                .subject_registry
                .subject(&self.config.scoped_runtime.mounted_subject_id)
                .is_some_and(|subject| {
                    subject.lifecycle_state == bm_core::memory::SubjectLifecycleState::Active
                })
    }

    pub(super) fn procedural_applicability_for_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<bm_core::memory::ProceduralApplicabilityContextV1> {
        let context = &self.config.procedural_applicability_context;
        if !context.validate_contract()
            || context
                .conversation_id
                .as_deref()
                .is_some_and(|id| id != conversation_id)
        {
            return Err(Error::config(
                "procedural_applicability_context",
                "runtime and conversation applicability differ",
            ));
        }
        bm_core::memory::ProceduralApplicabilityContextV1::try_new(
            context.project_id.clone(),
            context.workspace_id.clone(),
            Some(conversation_id.to_string()),
        )
    }

    pub(super) fn select_materialized_agent_tool_hints(
        &self,
        view: &RecallReadView,
        temporal_operation: crate::MemoryRecallTemporalOperation,
        registry_refs: &[bm_core::skills::AgentToolRegistryRef],
        query: &str,
        max_hints: usize,
    ) -> Result<AgentToolSelectionReport> {
        if !self.procedural_subject_active() {
            return Ok(AgentToolSelectionReport::unavailable(
                registry_refs.len(),
                crate::ProceduralLearningReadAvailabilityV1::SubjectUnavailable,
            ));
        }
        let owning_scope = AgentToolExperienceOwningScopeV1::Subject {
            mounted_subject_id: self.config.scoped_runtime.mounted_subject_id.clone(),
        };
        let Some(closure) =
            view.agent_tool_experience_scope(&self.config.memory_space_id, &owning_scope)
        else {
            return Ok(AgentToolSelectionReport::unavailable(
                registry_refs.len(),
                crate::ProceduralLearningReadAvailabilityV1::NotMaterialized,
            ));
        };
        if !closure.read_availability().is_ready() {
            return Ok(AgentToolSelectionReport::unavailable(
                registry_refs.len(),
                closure.read_availability(),
            ));
        }
        let applicability = self.procedural_applicability_for_conversation(
            self.config
                .scope
                .conversation_id
                .as_deref()
                .unwrap_or(&self.config.scope.chat_id),
        )?;
        select_subject_agent_tool_hints(AgentToolExperienceSelectionInput {
            query,
            memory_space_id: &self.config.memory_space_id,
            owning_scope: &owning_scope,
            owners: closure.owners(),
            registries: &self.agent_tool_registries(),
            registry_refs,
            applicability: &applicability,
            as_of_time: match temporal_operation {
                crate::MemoryRecallTemporalOperation::Current => None,
                crate::MemoryRecallTemporalOperation::HistoricalAsOf { as_of_time } => {
                    Some(as_of_time)
                }
            },
            max_hints,
        })
    }

    pub fn runtime_metrics_report(&self) -> Result<RuntimeMetricsReport> {
        self.runtime_metrics_report_for(RuntimeMetricsQuery::default())
    }

    pub fn runtime_metrics_report_for(
        &self,
        query: RuntimeMetricsQuery,
    ) -> Result<RuntimeMetricsReport> {
        self.runtime_metrics_report_with_sqlite_stores(query, &[])
    }

    pub fn runtime_metrics_report_with_sqlite_stores(
        &self,
        query: RuntimeMetricsQuery,
        external_sqlite_paths: &[PathBuf],
    ) -> Result<RuntimeMetricsReport> {
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "runtime_metrics_unavailable",
                "runtime metrics require a StorePlatform-backed runtime",
            )
        })?;
        let runtime_budget = self.runtime_budget();
        let acquisition = crate::store::acquire_runtime_metric_events(
            store_platform,
            external_sqlite_paths,
            &runtime_budget,
        )?;
        bm_core::metrics::build_runtime_metrics_report(
            acquisition.events.iter().map(|event| RuntimeMetricEvent {
                event_id: event.event_id.clone(),
                kind: match event.kind {
                    MemoryStoreEventKind::MemoryWrite => RuntimeMetricEventKind::MemoryWrite,
                    MemoryStoreEventKind::RuntimeLifecycle => {
                        RuntimeMetricEventKind::RuntimeLifecycle
                    }
                    _ => RuntimeMetricEventKind::NonMetric,
                },
                timestamp_unix_secs: event.timestamp_unix_secs,
                payload: event.payload.clone(),
            }),
            query,
            acquisition.evidence,
            runtime_budget.report_id,
        )
    }

    pub fn operator_readiness_report(&self) -> OperatorReadinessReport {
        OperatorReadinessReport::sdk_ready(self.runtime_budget().unavailable_reasons)
    }

    pub fn retention_quota_report(&self) -> bm_core::budget::RuntimeRetentionQuotaReport {
        self.runtime_budget().retention_quota_report()
    }

    pub(super) fn conversation_alias_from_delta(
        &self,
        turn: &CanonicalTurnDelta,
    ) -> Result<Option<TranscriptConversationAlias>> {
        let conversation_id = turn
            .conversation
            .conversation_id
            .as_deref()
            .unwrap_or(turn.conversation.chat_id.as_str())
            .trim();
        if conversation_id.is_empty() {
            return Ok(None);
        }
        let alias = TranscriptConversationAlias::new(
            self.config.memory_space_id.clone(),
            self.config.scoped_runtime.mounted_subject_id.clone(),
            turn.conversation.channel.clone(),
            turn.conversation.chat_id.clone(),
            conversation_id.to_string(),
            self.config.clock.now_secs(),
        )?;
        Ok(Some(alias))
    }

    pub(super) fn remember_committed_conversation_id(&self, conversation_id: &str) {
        *self
            .last_conversation_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(conversation_id.to_string());
    }

    pub(super) fn active_transcript_key(
        &self,
        transcript_store: &dyn ConversationTranscriptStore,
    ) -> Result<ConversationKey> {
        let last_conversation_id = self
            .last_conversation_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let conversation_id = if let Some(conversation_id) = last_conversation_id {
            conversation_id
        } else if let Some(conversation_id) = self.config.scope.conversation_id.clone() {
            conversation_id
        } else if let Some(conversation_id) = transcript_store.resolve_conversation_alias(
            &self.config.memory_space_id,
            &self.config.scoped_runtime.mounted_subject_id,
            &self.config.scope.channel,
            &self.config.scope.chat_id,
        )? {
            conversation_id
        } else {
            self.config.scope.chat_id.clone()
        };
        ConversationKey::new(
            self.config.memory_space_id.clone(),
            self.config.scope.channel.clone(),
            conversation_id,
        )
    }

    pub(super) fn transcript_backed_session_store(
        &self,
        transcript_store: Arc<dyn ConversationTranscriptStore>,
        view: TranscriptReplayView,
    ) -> Arc<dyn SessionStore> {
        self.transcript_backed_session_since(transcript_store, view, None)
    }

    pub(super) fn transcript_backed_session_since(
        &self,
        transcript_store: Arc<dyn ConversationTranscriptStore>,
        view: TranscriptReplayView,
        session_window: Option<(
            StorePlatform,
            crate::store_internal::compaction::SessionWindow,
        )>,
    ) -> Arc<dyn SessionStore> {
        let planned = (|| -> Result<TranscriptBackedSessionStore> {
            let key = self.active_transcript_key(transcript_store.as_ref())?;
            let catalog_query = bm_core::memory::TranscriptCatalogQuery {
                view,
                memory_space_id: key.memory_space_id.clone(),
                governance_context_digest: self.transcript_query_governance_context_digest(
                    TranscriptCursorOperationKind::Catalog,
                    self.capabilities.transcript_replay,
                    view,
                )?,
                channel_id: Some(key.channel_id.clone()),
                lifecycle: bm_core::memory::TranscriptCatalogLifecycle::ActiveAndArchived,
                limit: self
                    .runtime_budget()
                    .transcript_governance_budget
                    .query_budget()
                    .result_page_size,
                cursor: None,
            };
            Ok(TranscriptBackedSessionStore {
                transcript_store,
                key,
                active_chat_id: self.config.scope.chat_id.clone(),
                scope: bm_core::memory::PrivateFactScope::resolve(
                    &self.config.subject_registry,
                    &self.config.scoped_runtime,
                )?,
                view,
                catalog_query,
                session_window,
            })
        })();
        match planned {
            Ok(store) => Arc::new(store),
            Err(error) => Arc::new(TranscriptKeyUnavailableSessionStore {
                reason: error.to_string(),
            }),
        }
    }

    pub(super) fn memory_mutation_execution_context<T: Serialize>(
        &self,
        operation_id: String,
        operation_kind: MemoryMutationOperationKind,
        request: &T,
    ) -> Result<MemoryMutationExecutionContext> {
        self.memory_mutation_execution_context_with_mounted_subject(
            operation_id,
            operation_kind,
            request,
            None,
        )
    }

    pub(super) fn memory_mutation_execution_context_with_mounted_subject<T: Serialize>(
        &self,
        operation_id: String,
        operation_kind: MemoryMutationOperationKind,
        request: &T,
        mounted_subject_id_override: Option<&str>,
    ) -> Result<MemoryMutationExecutionContext> {
        let canonical_request = serde_json::to_vec(request).map_err(|error| {
            Error::config(
                "memory_mutation_operation_intent",
                format!("failed to canonicalize mutation intent: {error}"),
            )
        })?;
        let mounted_subject_id = mounted_subject_id_override
            .unwrap_or(&self.config.scoped_runtime.mounted_subject_id)
            .to_string();
        Ok(MemoryMutationExecutionContext {
            identity: self.mounted_operation_identity(
                operation_id,
                &mounted_subject_id,
                &self.config.scoped_runtime.actor_subject_id,
                operation_kind,
            )?,
            intent_digest: sha256_field_digest(&[
                b"memory_mutation_operation_intent_v1",
                &canonical_request,
            ]),
        })
    }

    pub(super) fn preflight_memory_mutation_operation(
        &self,
        context: &MemoryMutationExecutionContext,
    ) -> Result<Option<MemoryMutationReceipt>> {
        self.ensure_subject_authority()?;
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "memory_mutation_operation_unavailable",
                "operation-aware mutations require StorePlatform-backed runtime",
            )
        })?;
        store_platform.preflight_memory_mutation_operation(&StoreMutationOperationPreflight::new(
            context.identity.clone(),
            context.intent_digest.clone(),
        )?)
    }

    pub fn write(&self, request: MemoryWriteRequest) -> Result<MemoryWriteReport> {
        validate_public_memory_write_authority(&request)?;
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self.execute_with_runtime_budget_lease(&lease, || self.write(request));
        }
        let mut request = request;
        if let Some(names) = &self.config.names {
            names.bind_write(self, &mut request)?;
        }
        self.write_internal(request, None, None)
    }

    /// Synthetic fixture admission. This capability is absent from production builds.
    #[cfg(feature = "nonproduction-replay-harness")]
    #[doc(hidden)]
    pub fn seed_runtime_skills_for_replay(
        &self,
        writes: Vec<GovernedRuntimeSkillWriteInput>,
        owning_scope: RuntimeSkillOwningScope,
    ) -> Result<MemoryWriteReport> {
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self.execute_with_runtime_budget_lease(&lease, || {
                self.seed_runtime_skills_for_replay(writes, owning_scope)
            });
        }
        self.ensure_visible("replay.seed_runtime_skills", self.capabilities.write)?;
        if !self.config.capability_policy.replay_harness_enabled {
            return Err(Error::config(
                "replay.seed_runtime_skills",
                "synthetic replay harness is disabled",
            ));
        }
        let mut owning_scope = owning_scope;
        if let RuntimeSkillOwningScope::Subject { mounted_subject_id } = &mut owning_scope {
            if mounted_subject_id == self.subject_id() {
                mounted_subject_id.clone_from(&self.config.subject_id);
            }
        }
        self.runtime_skill_transaction_scope(&owning_scope)?;
        let now = self.config.clock.now_secs();
        let records = writes
            .into_iter()
            .map(|mut input| {
                input.write.observed_at = now;
                let shape = govern_runtime_skill_write_shapes(
                    std::slice::from_ref(&input.write),
                    RuntimeSkillWriteSource::ReplayHarness,
                );
                if shape.accepted != 1 {
                    return Err(Error::config(
                        "replay.seed_runtime_skills",
                        "synthetic skill failed canonical shape governance",
                    ));
                }
                runtime_skill_owner_record_from_governed_write(
                    &input.write,
                    &self.config.memory_space_id,
                    owning_scope.clone(),
                    input.creation_ref,
                    input.privacy_class,
                )
            })
            .collect::<Result<Vec<_>>>()?;
        let plan = self.plan_runtime_skill_owner_records(&owning_scope, records)?;
        let changed = runtime_skill_owner_mutation_count(&plan);
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Maintain,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
        );
        let (lifecycle_report, transaction) = self
            .commit_memory_write_transaction_in_runtime_skill_scope_with_operation(
                MemoryWriteTransactionCommit {
                    lifecycle,
                    operation: "replay.seed_runtime_skills",
                    lifecycle_kind: RuntimeLifecycleEventKind::RuntimeLifecycle,
                    lifecycle_effect: RuntimeLifecycleEffect::RunMaintenance,
                    changed: changed > 0,
                    summary: "synthetic_runtime_skill_fixture".to_string(),
                    extra_payload: &[],
                    plan,
                    changed_count: changed,
                },
                &owning_scope,
                None,
            )?;
        Ok(MemoryWriteReport {
            accepted: true,
            changed,
            operation: "replay.seed_runtime_skills",
            reason: "synthetic_runtime_skill_fixture".to_string(),
            lifecycle_report,
            transaction: Some(transaction),
            semantic_governance: None,
            shared_fact_governance: None,
            evidence_documents: None,
        })
    }

    pub fn write_operation(
        &self,
        operation_id: impl Into<String>,
        request: MemoryWriteRequest,
    ) -> Result<MemoryMutationExecution<MemoryWriteReport>> {
        validate_public_memory_write_authority(&request)?;
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self.execute_with_runtime_budget_lease(&lease, || {
                self.write_operation(operation_id, request)
            });
        }
        let mut request = request;
        if let Some(names) = &self.config.names {
            names.bind_write(self, &mut request)?;
        }
        let canonical_request = canonical_memory_write_operation_request(&request);
        let space_shared_governor = match &request {
            MemoryWriteRequest::GovernedEvidenceDocuments { mutations }
                if mutations.iter().any(|mutation| {
                    matches!(
                        mutation,
                        MemoryEvidenceDocumentMutation::Upsert { draft }
                            if draft.scope == bm_core::memory::EvidenceDocumentScope::SpaceShared
                    ) || matches!(
                        mutation,
                        MemoryEvidenceDocumentMutation::Delete { scope, .. }
                            if *scope == bm_core::memory::EvidenceDocumentScope::SpaceShared
                    )
                }) =>
            {
                self.active_system_governor_subject_id()
            }
            _ => None,
        };
        let context = self.memory_mutation_execution_context_with_mounted_subject(
            operation_id.into(),
            MemoryMutationOperationKind::Write,
            &canonical_request,
            space_shared_governor,
        )?;
        if let Some(receipt) = self.preflight_memory_mutation_operation(&context)? {
            return Ok(MemoryMutationExecution::Replayed { receipt });
        }
        let report = self.write_internal(request, Some(context), None)?;
        if !report.accepted {
            return Ok(MemoryMutationExecution::Rejected { report });
        }
        let transaction = report.transaction.as_ref().ok_or_else(|| {
            Error::config(
                "memory_mutation_operation_commit",
                "accepted operation-aware write did not commit a mutation receipt",
            )
        })?;
        let receipt = transaction.mutation_receipt.clone().ok_or_else(|| {
            Error::config(
                "memory_mutation_operation_commit",
                "operation-aware write transaction is missing its mutation receipt",
            )
        })?;
        if transaction.mutation_replayed {
            Ok(MemoryMutationExecution::Replayed { receipt })
        } else {
            Ok(MemoryMutationExecution::Committed { report, receipt })
        }
    }

    pub(super) fn write_internal(
        &self,
        request: MemoryWriteRequest,
        mutation_operation: Option<MemoryMutationExecutionContext>,
        fence: Option<&mut ReplacementFence>,
    ) -> Result<MemoryWriteReport> {
        self.ensure_visible("write", self.capabilities.write)?;
        let now_secs = self.config.clock.now_secs();
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Maintain,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
        );
        let report = match request {
            MemoryWriteRequest::LongTermExtraction { extraction } => {
                self.validate_long_term_draft_subject_visibility_registry_membership(
                    &extraction.upserts,
                )?;
                let (upserts, suppressed_long_term_policy_ids, suppressed_draft_count) =
                    self.filter_long_term_drafts_by_policy(extraction.upserts.clone(), now_secs)?;
                let extraction = ParsedLongTermMemoryExtraction {
                    upserts,
                    deletes: extraction.deletes,
                    skill_writes: extraction.skill_writes,
                };
                let extraction_plan =
                    self.plan_long_term_extraction_transaction(&extraction, now_secs)?;
                let changed = extraction_plan.changed;
                let shared_fact_governance = extraction_plan.shared_fact_governance.clone();
                let commit = MemoryWriteTransactionCommit {
                    lifecycle,
                    operation: "write.long_term_extraction",
                    lifecycle_kind: RuntimeLifecycleEventKind::RuntimeLifecycle,
                    lifecycle_effect: RuntimeLifecycleEffect::RequestLongTermRefresh,
                    changed: changed > 0,
                    summary: "write.long_term_extraction".to_string(),
                    extra_payload: &[("changed_count", changed.to_string())],
                    plan: MemoryStoreMutationPlan {
                        mutations: extraction_plan.mutations,
                        preconditions: extraction_plan.preconditions,
                        blob_preconditions: Vec::new(),
                    },
                    changed_count: changed,
                };
                let (lifecycle_report, transaction) = self
                    .commit_memory_write_transaction_with_operation(
                        commit,
                        mutation_operation.clone(),
                    )?;
                let policy_reason = if suppressed_draft_count > 0 {
                    format!(
                        "; suppressed_by_long_term_policy={}, policy_ids={}",
                        suppressed_draft_count,
                        suppressed_long_term_policy_ids.join("|")
                    )
                } else {
                    String::new()
                };
                MemoryWriteReport {
                    accepted: true,
                    changed,
                    operation: "write.long_term_extraction",
                    reason: format!("long_term_extraction_applied{policy_reason}"),
                    lifecycle_report,
                    transaction: Some(transaction),
                    semantic_governance: None,
                    shared_fact_governance,
                    evidence_documents: None,
                }
            }
            MemoryWriteRequest::Candidates { candidates } => self.write_candidates_transactional(
                candidates,
                lifecycle,
                now_secs,
                mutation_operation.clone(),
            )?,
            MemoryWriteRequest::GovernedEvidenceDocuments { mutations } => self
                .write_governed_evidence_documents_transactional(
                    mutations,
                    lifecycle,
                    now_secs,
                    mutation_operation.clone(),
                    fence,
                )?,
        };
        self.audit("write", true, &report.reason);
        Ok(report)
    }
}

impl MemoryRuntime {
    pub(super) fn write_governed_evidence_documents_transactional(
        &self,
        mut mutations: Vec<MemoryEvidenceDocumentMutation>,
        lifecycle: RuntimeLifecycleReport,
        now_secs: u64,
        mutation_operation: Option<MemoryMutationExecutionContext>,
        fence: Option<&mut ReplacementFence>,
    ) -> Result<MemoryWriteReport> {
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "evidence_document_write",
                "transactional evidence writes require StorePlatform-backed runtime",
            )
        })?;
        let runtime_budget = self.runtime_budget();
        let budget = runtime_budget.evidence_document_budget;
        let prepared = self.prepare_evidence_document_batch(&mut mutations, &budget)?;
        let loaded = self.load_and_validate_evidence_document_scope(
            store,
            &runtime_budget,
            &prepared,
            &mutations,
        )?;
        validate_batch(
            loaded.existing_manifest.as_ref(),
            &mutations,
            fence.as_deref(),
            &prepared.target_subject_id,
            prepared.owner_incarnation,
        )?;
        let guards = self.evidence_creation_guards(
            store,
            &runtime_budget,
            &mutations,
            &loaded.existing_by_id,
        )?;
        let mut planned_batch =
            self.plan_evidence_document_mutations(&prepared, &loaded, mutations, now_secs)?;
        merge_json_preconditions(&mut planned_batch.preconditions, guards)?;
        let changed = planned_batch
            .summary
            .created
            .saturating_add(planned_batch.summary.updated)
            .saturating_add(planned_batch.summary.deleted);
        if changed == 0 {
            return self.commit_unchanged_evidence_documents_noop(
                lifecycle,
                prepared.target_subject_id,
                planned_batch.summary,
                mutation_operation,
            );
        }
        let (planned, next_digest) = self.evidence_owner_plan(
            &mut planned_batch,
            &loaded,
            &prepared.target_subject_id,
            store.capacity().kv_max_entries,
        )?;
        let (lifecycle_report, transaction) = self
            .commit_memory_write_transaction_with_graph_repair_authority_and_scope(
                MemoryWriteTransactionCommit {
                    lifecycle,
                    operation: "write.governed_evidence_documents",
                    lifecycle_kind: RuntimeLifecycleEventKind::RuntimeLifecycle,
                    lifecycle_effect: RuntimeLifecycleEffect::RunMaintenance,
                    changed: true,
                    summary: "write.governed_evidence_documents".to_string(),
                    extra_payload: &[("changed_count", changed.to_string())],
                    plan: planned,
                    changed_count: changed,
                },
                None,
                Some(
                    self.memory_write_transaction_scope()
                        .with_subject(prepared.target_subject_id),
                ),
                mutation_operation,
                None,
            )?;
        if let Some(fence) = fence {
            fence.expected = Some(next_digest);
        }
        Ok(MemoryWriteReport {
            accepted: true,
            changed,
            operation: "write.governed_evidence_documents",
            reason: format!(
                "submitted={}, created={}, updated={}, unchanged={}, deleted={}",
                planned_batch.summary.submitted,
                planned_batch.summary.created,
                planned_batch.summary.updated,
                planned_batch.summary.unchanged,
                planned_batch.summary.deleted
            ),
            lifecycle_report,
            transaction: Some(transaction),
            semantic_governance: None,
            shared_fact_governance: None,
            evidence_documents: Some(planned_batch.summary),
        })
    }

    fn commit_unchanged_evidence_documents_noop(
        &self,
        lifecycle: RuntimeLifecycleReport,
        target_subject_id: String,
        summary: MemoryEvidenceDocumentWriteSummary,
        mutation_operation: Option<MemoryMutationExecutionContext>,
    ) -> Result<MemoryWriteReport> {
        if mutation_operation.is_some() {
            let (lifecycle_report, transaction) = self
                .commit_memory_write_transaction_with_graph_repair_authority_and_scope(
                    MemoryWriteTransactionCommit {
                        lifecycle,
                        operation: "write.governed_evidence_documents",
                        lifecycle_kind: RuntimeLifecycleEventKind::RuntimeLifecycle,
                        lifecycle_effect: RuntimeLifecycleEffect::Noop,
                        changed: false,
                        summary: "write.governed_evidence_documents".to_string(),
                        extra_payload: &[("changed_count", "0".to_string())],
                        plan: MemoryStoreMutationPlan::default(),
                        changed_count: 0,
                    },
                    None,
                    Some(
                        self.memory_write_transaction_scope()
                            .with_subject(target_subject_id),
                    ),
                    mutation_operation,
                    None,
                )?;
            return Ok(MemoryWriteReport {
                accepted: true,
                changed: 0,
                operation: "write.governed_evidence_documents",
                reason: "governed_evidence_documents_unchanged".to_string(),
                lifecycle_report,
                transaction: Some(transaction),
                semantic_governance: None,
                shared_fact_governance: None,
                evidence_documents: Some(summary),
            });
        }
        let lifecycle_report = self.finish_lifecycle_success_with_payload(
            lifecycle,
            RuntimeLifecycleEventKind::RuntimeLifecycle,
            RuntimeLifecycleEffect::Noop,
            false,
            "write.governed_evidence_documents",
            &[("changed_count", "0".to_string())],
        )?;
        Ok(MemoryWriteReport {
            accepted: true,
            changed: 0,
            operation: "write.governed_evidence_documents",
            reason: "governed_evidence_documents_unchanged".to_string(),
            lifecycle_report,
            transaction: None,
            semantic_governance: None,
            shared_fact_governance: None,
            evidence_documents: Some(summary),
        })
    }

    fn prepare_evidence_document_batch(
        &self,
        mutations: &mut [MemoryEvidenceDocumentMutation],
        budget: &bm_core::budget::EvidenceDocumentRuntimeBudget,
    ) -> Result<PreparedEvidenceDocumentBatch> {
        if mutations.is_empty() || mutations.len() > budget.max_documents_per_transaction {
            return Err(Error::config(
                "evidence_document_write_budget",
                "evidence_document_transaction_document_budget_exceeded",
            ));
        }
        let mut batch_scope: Option<EvidenceDocumentScope> = None;
        for mutation in mutations.iter() {
            let mutation_scope = match mutation {
                MemoryEvidenceDocumentMutation::Upsert { draft } => draft.scope,
                MemoryEvidenceDocumentMutation::Delete { scope, .. } => *scope,
            };
            match batch_scope {
                None => batch_scope = Some(mutation_scope),
                Some(expected) if expected != mutation_scope => {
                    return Err(Error::config(
                        "evidence_document_write_scope",
                        "evidence_document_batch_mixed_scope_forbidden",
                    ));
                }
                Some(_) => {}
            }
        }
        let batch_scope = batch_scope.unwrap_or(EvidenceDocumentScope::SubjectPrivate);
        let mounted_subject_id = self.config.scoped_runtime.mounted_subject_id.trim();
        let target_subject_id = match batch_scope {
            EvidenceDocumentScope::SubjectPrivate => mounted_subject_id.to_string(),
            EvidenceDocumentScope::SpaceShared => {
                let governor_id = self.active_system_governor_subject_id().ok_or_else(|| {
                    Error::config(
                        "evidence_document_write_scope",
                        "evidence_document_space_governor_unavailable",
                    )
                })?;
                if mounted_subject_id != governor_id
                    && self.config.scoped_runtime.actor_subject_id.trim() != governor_id
                    && !self.config.space_knowledge_write_allowed
                {
                    return Err(Error::config(
                        "evidence_document_write_scope",
                        "evidence_document_space_shared_write_forbidden",
                    ));
                }
                governor_id.to_string()
            }
        };
        let owner_incarnation = self
            .config
            .subject_registry
            .active_ref(&target_subject_id)?
            .incarnation;
        let mut seen_document_ids = BTreeSet::new();
        let mut document_ids = Vec::with_capacity(mutations.len());
        let mut total_input_bytes = 0_usize;
        for mutation in mutations {
            let document_id = match mutation {
                MemoryEvidenceDocumentMutation::Upsert { draft } => {
                    if draft.mounted_subject_id == self.subject_id() {
                        draft.mounted_subject_id = mounted_subject_id.into();
                    }
                    let caller_subject_matches = match batch_scope {
                        EvidenceDocumentScope::SubjectPrivate => {
                            draft.mounted_subject_id == mounted_subject_id
                        }
                        EvidenceDocumentScope::SpaceShared => {
                            draft.mounted_subject_id == mounted_subject_id
                                || draft.mounted_subject_id == target_subject_id
                        }
                    };
                    if draft.memory_space_id != self.config.memory_space_id
                        || !caller_subject_matches
                    {
                        return Err(Error::config(
                            "evidence_document_write_scope",
                            "evidence_document_runtime_scope_mismatch",
                        ));
                    }
                    if batch_scope == EvidenceDocumentScope::SpaceShared {
                        draft.mounted_subject_id = target_subject_id.clone();
                    }
                    draft.document_id = batch_scope.bind_document_id(
                        &target_subject_id,
                        owner_incarnation,
                        &draft.document_id,
                    )?;
                    let document_bytes = draft
                        .checked_caller_controlled_persisted_bytes(0)
                        .ok_or_else(|| {
                            Error::config(
                                "evidence_document_write_budget",
                                "evidence_document_profile_byte_budget_overflow",
                            )
                        })?;
                    if document_bytes > budget.max_document_bytes
                        || draft.body.len() > budget.max_document_body_bytes
                        || draft.chunks.len() > budget.max_chunks_per_document
                        || draft
                            .chunks
                            .iter()
                            .any(|chunk| chunk.body.len() > budget.max_chunk_bytes)
                    {
                        return Err(Error::config(
                            "evidence_document_write_budget",
                            "evidence_document_profile_document_budget_exceeded",
                        ));
                    }
                    total_input_bytes =
                        total_input_bytes
                            .checked_add(document_bytes)
                            .ok_or_else(|| {
                                Error::config(
                                    "evidence_document_write_budget",
                                    "evidence_document_transaction_byte_budget_overflow",
                                )
                            })?;
                    draft.document_id.as_str()
                }
                MemoryEvidenceDocumentMutation::Delete { owner, .. } => {
                    if !owner.is_valid()
                        || owner.owner_ref.owner_plane != GovernedMemoryOwnerPlane::EvidenceDocument
                    {
                        return Err(Error::invalid_input(
                            "evidence_document_write",
                            "invalid_evidence_locator",
                        ));
                    }
                    batch_scope.document_name(
                        &target_subject_id,
                        owner_incarnation,
                        &owner.owner_ref.owner_id,
                    )?;
                    owner.owner_ref.owner_id.as_str()
                }
            };
            if document_id.trim().is_empty()
                || document_id != document_id.trim()
                || !seen_document_ids.insert(document_id.to_string())
            {
                return Err(Error::config(
                    "evidence_document_write_identity",
                    "evidence_document_batch_identity_invalid_or_duplicate",
                ));
            }
            document_ids.push(document_id.to_string());
        }
        if total_input_bytes > budget.max_total_bytes_per_transaction {
            return Err(Error::config(
                "evidence_document_write_budget",
                "evidence_document_transaction_byte_budget_exceeded",
            ));
        }
        let physical_keys = document_ids
            .iter()
            .map(|document_id| {
                scoped_governed_evidence_document_key(&self.config.memory_space_id, document_id)
            })
            .collect::<Result<Vec<_>>>()?;
        let manifest_key = governed_evidence_source_claim_manifest_key(
            &self.config.memory_space_id,
            &target_subject_id,
        )?;
        Ok(PreparedEvidenceDocumentBatch {
            owner_incarnation,
            target_subject_id,
            document_ids,
            physical_keys,
            manifest_key,
        })
    }

    fn load_and_validate_evidence_document_scope(
        &self,
        store: &StorePlatform,
        runtime_budget: &bm_core::budget::RuntimeBudgetReport,
        prepared: &PreparedEvidenceDocumentBatch,
        mutations: &[MemoryEvidenceDocumentMutation],
    ) -> Result<LoadedEvidenceDocumentScope> {
        let exact_scope = store.read_governed_evidence_exact(
            runtime_budget,
            StoreGovernedEvidenceExactReadRequest {
                memory_space_id: self.config.memory_space_id.clone(),
                mounted_subject_id: prepared.target_subject_id.clone(),
                owner_keys: prepared.physical_keys.clone(),
                include_all_manifest_bindings: false,
                allow_missing_manifest_for_empty_scope: true,
            },
        )?;
        // Reject a retired owner's private address before any no-op, update or deletion.
        if exact_scope.manifest.as_ref().is_some_and(|manifest| {
            prepared.physical_keys.iter().any(|key| {
                manifest.binding_for_owner(key).is_some_and(|binding| {
                    binding.scope == EvidenceDocumentScope::SubjectPrivate
                        && binding.owner_incarnation != prepared.owner_incarnation
                })
            })
        }) {
            return Err(Error::config(
                "evidence_document_write_scope",
                "evidence_document_owned_by_other_subject",
            ));
        }
        let missing_owner_keys = prepared
            .physical_keys
            .iter()
            .filter(|key| {
                exact_scope
                    .manifest
                    .as_ref()
                    .is_none_or(|manifest| manifest.binding_for_owner(key).is_none())
            })
            .cloned()
            .collect::<Vec<_>>();
        if !missing_owner_keys.is_empty() {
            let existing_other =
                store.read_governed_evidence_owners_by_keys(runtime_budget, &missing_owner_keys)?;
            if !existing_other.is_empty() {
                return Err(Error::config(
                    "evidence_document_write_scope",
                    "evidence_document_owned_by_other_subject",
                ));
            }
        }
        let existing_manifest = exact_scope.manifest;
        let manifest_raw = existing_manifest
            .as_ref()
            .map(|manifest| {
                serde_json::to_value(manifest)
                    .map(|value| crate::StoreSnapshotJsonDoc {
                        namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
                        key: prepared.manifest_key.clone(),
                        value,
                    })
                    .map_err(|error| {
                        Error::config("evidence_document_write_manifest", error.to_string())
                    })
            })
            .transpose()?;
        let mut raw_by_key = BTreeMap::new();
        let mut raw_source_ref_by_key = BTreeMap::new();
        let mut existing_by_id = BTreeMap::new();
        let mut source_refs_by_key = BTreeMap::new();
        for read in exact_scope.reads {
            let Some(raw_owner) = read.owner else {
                continue;
            };
            let document = serde_json::from_value::<GovernedEvidenceDocument>(raw_owner.clone())
                .map_err(|error| Error::config("evidence_document_write", error.to_string()))?;
            if validate_governed_evidence_document(&document).is_err()
                || read.owner_key != document.physical_key
                || existing_by_id
                    .insert(document.document_id.clone(), document)
                    .is_some()
            {
                return Err(Error::config(
                    "evidence_document_write",
                    "existing_evidence_document_contract_invalid",
                ));
            }
            raw_by_key.insert(read.owner_key, raw_owner);
            let claim_key = read.claim_key.ok_or_else(|| {
                Error::config(
                    "evidence_document_write_manifest",
                    "manifested evidence owner has no typed claim address",
                )
            })?;
            let raw_claim = read.claim.ok_or_else(|| {
                Error::config(
                    "evidence_document_write_manifest",
                    "manifested evidence owner claim is missing",
                )
            })?;
            let claim = serde_json::from_value::<GovernedEvidenceSourceRef>(raw_claim.clone())
                .map_err(|error| Error::config("evidence_document_write", error.to_string()))?;
            raw_source_ref_by_key.insert(claim_key.clone(), raw_claim);
            source_refs_by_key.insert(claim_key, claim);
        }
        let mut existing_source_ref_key_by_id = BTreeMap::new();
        for (document_id, document) in &existing_by_id {
            let source_ref = governed_evidence_source_ref_from_document(document)?;
            existing_source_ref_key_by_id.insert(document_id.clone(), source_ref.physical_key);
        }
        let mut incoming_source_claim_owner_by_key = BTreeMap::new();
        for mutation in mutations {
            if let MemoryEvidenceDocumentMutation::Upsert { draft } = mutation {
                let source_ref_key = scoped_governed_evidence_source_ref_key(
                    &draft.memory_space_id,
                    &draft.mounted_subject_id,
                    draft.source_kind,
                    &draft.source_locator,
                    draft.source_revision,
                )?;
                let owner_ref = GovernedMemoryOwnerRef::new(
                    GovernedMemoryOwnerPlane::EvidenceDocument,
                    draft.document_id.clone(),
                );
                if incoming_source_claim_owner_by_key
                    .insert(source_ref_key, owner_ref.clone())
                    .is_some_and(|existing| existing != owner_ref)
                {
                    return Err(Error::config(
                        "evidence_document_write_identity",
                        "evidence_document_batch_source_identity_duplicate",
                    ));
                }
            }
        }
        if let Some(manifest) = existing_manifest.as_ref() {
            manifest.validate_exact(
                &self.config.memory_space_id,
                &prepared.target_subject_id,
                manifest.owner_claim_bindings.clone(),
                store.capacity().kv_max_entries,
            )?;
            for document in existing_by_id.values() {
                let expected = governed_evidence_source_ref_from_document(document)?;
                let source_ref =
                    source_refs_by_key
                        .get(&expected.physical_key)
                        .ok_or_else(|| {
                            Error::config(
                                "evidence_document_write_manifest",
                                "manifest evidence owner is missing its source claim",
                            )
                        })?;
                validate_governed_evidence_source_ref(document, source_ref).map_err(|error| {
                    Error::config("evidence_document_write_manifest", format!("{error:?}"))
                })?;
                let actual_binding =
                    GovernedEvidenceOwnerClaimBinding::from_document_claim(document, source_ref)?;
                if manifest.binding_for_owner(&document.physical_key) != Some(&actual_binding) {
                    return Err(Error::config(
                        "evidence_document_write_manifest",
                        "manifest evidence owner binding differs from loaded owner claim",
                    ));
                }
            }
        } else if !existing_by_id.is_empty()
            || source_refs_by_key
                .keys()
                .any(|key| !incoming_source_claim_owner_by_key.contains_key(key))
        {
            return Err(Error::config(
                "evidence_document_write_manifest",
                "evidence owner or source claim exists without scope manifest",
            ));
        }
        for (document_id, physical_key) in prepared
            .document_ids
            .iter()
            .zip(prepared.physical_keys.iter())
        {
            let Some(document) = existing_by_id.get(document_id) else {
                continue;
            };
            let Some(source_ref_key) = existing_source_ref_key_by_id.get(document_id) else {
                return Err(Error::config(
                    "evidence_document_write",
                    "existing_evidence_document_source_ref_contract_invalid",
                ));
            };
            match source_refs_by_key.get(source_ref_key) {
                Some(source_ref)
                    if document.physical_key == *physical_key
                        && source_ref.physical_key == *source_ref_key
                        && validate_governed_evidence_source_ref(document, source_ref).is_ok() => {}
                _ => {
                    return Err(Error::config(
                        "evidence_document_write",
                        "existing_evidence_document_source_ref_contract_invalid",
                    ));
                }
            }
        }
        Ok(LoadedEvidenceDocumentScope {
            existing_manifest,
            manifest_raw,
            raw_by_key,
            raw_source_ref_by_key,
            existing_by_id,
            source_refs_by_key,
            existing_source_ref_key_by_id,
        })
    }

    fn plan_evidence_document_mutations(
        &self,
        prepared: &PreparedEvidenceDocumentBatch,
        loaded: &LoadedEvidenceDocumentScope,
        mutations: Vec<MemoryEvidenceDocumentMutation>,
        now_secs: u64,
    ) -> Result<PlannedEvidenceDocumentMutations> {
        let next_bindings = loaded
            .existing_manifest
            .as_ref()
            .map(|manifest| {
                manifest
                    .owner_claim_bindings
                    .iter()
                    .cloned()
                    .map(|binding| (binding.owner_physical_key.clone(), binding))
                    .collect::<BTreeMap<_, _>>()
            })
            .unwrap_or_default();
        let summary = MemoryEvidenceDocumentWriteSummary {
            submitted: mutations.len(),
            ..MemoryEvidenceDocumentWriteSummary::default()
        };
        let mut planned = PlannedEvidenceDocumentMutations {
            owner_mutations: Vec::new(),
            preconditions: vec![json_precondition(
                GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
                &prepared.manifest_key,
                loaded.manifest_raw.as_ref().map(|raw| raw.value.clone()),
            )],
            next_bindings,
            facet_changes: BTreeMap::new(),
            owner_changes: BTreeMap::new(),
            summary,
        };
        for (mutation, physical_key) in mutations.into_iter().zip(&prepared.physical_keys) {
            let document_id = match &mutation {
                MemoryEvidenceDocumentMutation::Upsert { draft } => draft.document_id.clone(),
                MemoryEvidenceDocumentMutation::Delete { owner, .. } => {
                    owner.owner_ref.owner_id.clone()
                }
            };
            let owner_ref = GovernedMemoryOwnerRef::new(
                GovernedMemoryOwnerPlane::EvidenceDocument,
                document_id.clone(),
            );
            planned.summary.owner_refs.push(owner_ref.clone());
            match mutation {
                MemoryEvidenceDocumentMutation::Upsert { draft } => {
                    plan_evidence_document_upsert_mutation(
                        prepared,
                        loaded,
                        &mut planned,
                        owner_ref,
                        physical_key,
                        &document_id,
                        &draft,
                        now_secs,
                    )?;
                }
                MemoryEvidenceDocumentMutation::Delete { owner, .. } => {
                    let expected_owner_revision = owner.owner_revision;
                    plan_evidence_document_delete_mutation(
                        loaded,
                        &mut planned,
                        owner_ref,
                        physical_key,
                        document_id,
                        expected_owner_revision,
                    )?;
                }
            }
        }
        Ok(planned)
    }
}

fn evidence_claim_key_occupied(loaded: &LoadedEvidenceDocumentScope, claim_key: &str) -> bool {
    loaded.source_refs_by_key.contains_key(claim_key)
        || loaded
            .existing_manifest
            .as_ref()
            .is_some_and(|manifest| manifest.claim_keys.iter().any(|key| key == claim_key))
}

fn record_upserted_evidence_document(
    planned: &mut PlannedEvidenceDocumentMutations,
    target_subject_id: &str,
    owner_ref: GovernedMemoryOwnerRef,
    document: GovernedEvidenceDocument,
    source_ref: &GovernedEvidenceSourceRef,
) -> Result<()> {
    planned
        .owner_mutations
        .push(evidence_document_put_mutation(&document)?);
    planned
        .owner_mutations
        .push(evidence_source_ref_put_mutation(&document)?);
    let binding = GovernedEvidenceOwnerClaimBinding::from_document_claim(&document, source_ref)?;
    planned
        .next_bindings
        .insert(document.physical_key.clone(), binding);
    let facet = build_governed_evidence_document_facet_index_doc(
        &document,
        vec![target_subject_id.to_string()],
        1,
    )
    .map_err(|error| Error::config("evidence_document_facet_plan", error.to_string()))?;
    planned
        .facet_changes
        .insert(owner_ref.clone(), Some(Box::new(facet)));
    planned
        .owner_changes
        .insert(owner_ref, Some(Box::new(document)));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn plan_evidence_document_upsert_mutation(
    prepared: &PreparedEvidenceDocumentBatch,
    loaded: &LoadedEvidenceDocumentScope,
    planned: &mut PlannedEvidenceDocumentMutations,
    owner_ref: GovernedMemoryOwnerRef,
    physical_key: &str,
    document_id: &str,
    draft: &bm_core::memory::GovernedEvidenceDocumentDraft,
    now_secs: u64,
) -> Result<()> {
    match plan_governed_evidence_document_upsert(
        loaded.existing_by_id.get(document_id),
        draft,
        now_secs,
        prepared.owner_incarnation,
    ) {
        GovernedEvidenceDocumentPlan::Created(document) => {
            let new_source_ref = governed_evidence_source_ref_from_document(&document)?;
            if evidence_claim_key_occupied(loaded, &new_source_ref.physical_key) {
                return Err(Error::config(
                    "evidence_document_write_identity",
                    "evidence_document_source_identity_claim_occupied",
                ));
            }
            planned.summary.created = planned.summary.created.saturating_add(1);
            planned.preconditions.push(StoreJsonPrecondition::Absent {
                namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                key: physical_key.to_string(),
            });
            planned.preconditions.push(StoreJsonPrecondition::Absent {
                namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                key: new_source_ref.physical_key.clone(),
            });
            record_upserted_evidence_document(
                planned,
                &prepared.target_subject_id,
                owner_ref,
                document,
                &new_source_ref,
            )?;
        }
        GovernedEvidenceDocumentPlan::Updated(document) => {
            let old_source_ref_key = loaded
                .existing_source_ref_key_by_id
                .get(document_id)
                .cloned()
                .ok_or_else(|| {
                    Error::config(
                        "evidence_document_write",
                        "evidence_source_ref_update_precondition_missing",
                    )
                })?;
            let new_source_ref = governed_evidence_source_ref_from_document(&document)?;
            if new_source_ref.physical_key != old_source_ref_key
                && evidence_claim_key_occupied(loaded, &new_source_ref.physical_key)
            {
                return Err(Error::config(
                    "evidence_document_write_identity",
                    "evidence_document_source_identity_claim_occupied",
                ));
            }
            planned.summary.updated = planned.summary.updated.saturating_add(1);
            let observed = loaded
                .raw_by_key
                .get(physical_key)
                .cloned()
                .ok_or_else(|| {
                    Error::config(
                        "evidence_document_write",
                        "evidence_document_update_precondition_missing",
                    )
                })?;
            planned.preconditions.push(StoreJsonPrecondition::Exact {
                namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                key: physical_key.to_string(),
                value: observed,
            });
            let observed_source_ref = loaded
                .raw_source_ref_by_key
                .get(&old_source_ref_key)
                .cloned()
                .ok_or_else(|| {
                    Error::config(
                        "evidence_document_write",
                        "evidence_source_ref_update_precondition_missing",
                    )
                })?;
            planned.preconditions.push(StoreJsonPrecondition::Exact {
                namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                key: old_source_ref_key.clone(),
                value: observed_source_ref,
            });
            if new_source_ref.physical_key != old_source_ref_key {
                planned.preconditions.push(StoreJsonPrecondition::Absent {
                    namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                    key: new_source_ref.physical_key.clone(),
                });
                planned.owner_mutations.push(StoreMutation::DeleteJson {
                    namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                    key: old_source_ref_key,
                    event_kind: MemoryStoreEventKind::MemoryDelete,
                    plane: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                    record_key: owner_ref.owner_id.clone(),
                });
            }
            record_upserted_evidence_document(
                planned,
                &prepared.target_subject_id,
                owner_ref,
                document,
                &new_source_ref,
            )?;
        }
        GovernedEvidenceDocumentPlan::Noop => {
            planned.summary.unchanged = planned.summary.unchanged.saturating_add(1);
        }
        GovernedEvidenceDocumentPlan::Rejected(rejection) => {
            return Err(Error::config(
                "evidence_document_write_governance",
                format!("{rejection:?}"),
            ));
        }
    }
    Ok(())
}

fn plan_evidence_document_delete_mutation(
    loaded: &LoadedEvidenceDocumentScope,
    planned: &mut PlannedEvidenceDocumentMutations,
    owner_ref: GovernedMemoryOwnerRef,
    physical_key: &str,
    document_id: String,
    expected_owner_revision: u64,
) -> Result<()> {
    match plan_governed_evidence_document_delete(
        loaded.existing_by_id.get(&document_id),
        expected_owner_revision,
    ) {
        GovernedEvidenceDocumentDeletePlan::Deleted => {
            let old_source_ref_key = loaded
                .existing_source_ref_key_by_id
                .get(&document_id)
                .cloned()
                .ok_or_else(|| {
                    Error::config(
                        "evidence_document_write",
                        "evidence_source_ref_delete_precondition_missing",
                    )
                })?;
            planned.summary.deleted = planned.summary.deleted.saturating_add(1);
            let observed = loaded
                .raw_by_key
                .get(physical_key)
                .cloned()
                .ok_or_else(|| {
                    Error::config(
                        "evidence_document_write",
                        "evidence_document_delete_precondition_missing",
                    )
                })?;
            planned.preconditions.push(StoreJsonPrecondition::Exact {
                namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                key: physical_key.to_string(),
                value: observed,
            });
            let observed_source_ref = loaded
                .raw_source_ref_by_key
                .get(&old_source_ref_key)
                .cloned()
                .ok_or_else(|| {
                    Error::config(
                        "evidence_document_write",
                        "evidence_source_ref_delete_precondition_missing",
                    )
                })?;
            planned.preconditions.push(StoreJsonPrecondition::Exact {
                namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                key: old_source_ref_key.clone(),
                value: observed_source_ref,
            });
            planned.owner_mutations.push(StoreMutation::DeleteJson {
                namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                key: physical_key.to_string(),
                event_kind: MemoryStoreEventKind::MemoryDelete,
                plane: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                record_key: document_id,
            });
            planned.owner_mutations.push(StoreMutation::DeleteJson {
                namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                key: old_source_ref_key,
                event_kind: MemoryStoreEventKind::MemoryDelete,
                plane: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                record_key: owner_ref.owner_id.clone(),
            });
            planned.next_bindings.remove(physical_key);
            planned.facet_changes.insert(owner_ref.clone(), None);
            planned.owner_changes.insert(owner_ref, None);
        }
        GovernedEvidenceDocumentDeletePlan::Rejected(rejection) => {
            return Err(Error::config(
                "evidence_document_write_governance",
                format!("{rejection:?}"),
            ));
        }
    }
    Ok(())
}

struct PreparedEvidenceDocumentBatch {
    owner_incarnation: u64,
    target_subject_id: String,
    document_ids: Vec<String>,
    physical_keys: Vec<String>,
    manifest_key: String,
}

struct LoadedEvidenceDocumentScope {
    existing_manifest: Option<GovernedEvidenceSourceClaimManifest>,
    manifest_raw: Option<crate::StoreSnapshotJsonDoc>,
    raw_by_key: BTreeMap<String, serde_json::Value>,
    raw_source_ref_by_key: BTreeMap<String, serde_json::Value>,
    existing_by_id: BTreeMap<String, GovernedEvidenceDocument>,
    source_refs_by_key: BTreeMap<String, GovernedEvidenceSourceRef>,
    existing_source_ref_key_by_id: BTreeMap<String, String>,
}

struct PlannedEvidenceDocumentMutations {
    owner_mutations: Vec<StoreMutation>,
    preconditions: Vec<StoreJsonPrecondition>,
    next_bindings: BTreeMap<String, GovernedEvidenceOwnerClaimBinding>,
    facet_changes: BTreeMap<GovernedMemoryOwnerRef, Option<Box<MemoryFacetIndexDoc>>>,
    owner_changes: BTreeMap<GovernedMemoryOwnerRef, Option<Box<GovernedEvidenceDocument>>>,
    summary: MemoryEvidenceDocumentWriteSummary,
}

mod evidence_plan;
