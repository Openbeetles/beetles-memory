use std::sync::atomic::Ordering;

use bm_core::llm::{LlmClient as CoreLlmClient, LlmHttpClient};
use bm_core::memory::{
    build_world_snapshot, compile_autonomy_cadence_readout, idle_resource_pressure_blocks_run,
    plan_self_runtime_with_review_state, world_snapshot_fingerprint, AutonomyCadenceReadoutV1,
    AutonomyIdleDisposition, AutonomyStrategy, AutonomyStrategyStore, PerceptionView,
    SelfAuthoredCoreRefreshPlanV1, SelfContinuity, SelfContinuityStore, SelfRuntimeContext,
    SelfRuntimeInitialPlanningStateV1, SelfRuntimeJobPayload, SelfRuntimePlannedEffectV1,
    SelfRuntimeTrigger, SubjectSoulLifecycleStateV1, SubjectSoulReadOutcomeV1,
    SubjectSoulReadRequestV1, SubjectSoulReadSelectorV1, SubjectSoulReadViewV1,
    WorldSnapshotContext,
};
use bm_core::{Error, Result};

use super::planning_soul_stores::{
    self_runtime_relationship_scope_id, SubjectSoulAutonomousStoreMutationInput,
    VerifiedSubjectSoulProjectionStores, VerifiedSubjectSoulRelationshipRuntimeStore,
};
use super::MemoryRuntime;
use crate::{
    MemoryIdleSelfRuntimeReport, MemoryIdleSelfRuntimeRequest, PressureLevel,
    SubjectSoulSdkOperation,
};

impl MemoryRuntime {
    fn record_idle_disposition(
        &self,
        disposition: AutonomyIdleDisposition,
    ) -> AutonomyIdleDisposition {
        self.last_idle_cycle_disposition
            .store(disposition.to_u8(), Ordering::Relaxed);
        disposition
    }

    fn idle_report(
        &self,
        disposition: AutonomyIdleDisposition,
        next_eligible_idle_at: Option<u64>,
        reason: impl Into<String>,
    ) -> MemoryIdleSelfRuntimeReport {
        self.record_idle_disposition(disposition);
        MemoryIdleSelfRuntimeReport {
            disposition,
            next_eligible_idle_at,
            soul_mutated: false,
            non_soul_mutated: false,
            world_sense_updated: false,
            reason: reason.into(),
        }
    }

    /// Returns a sanitized, operator-safe readout of autonomous idle cadence.
    /// Never exposes private `AutonomyStrategy` prose.
    pub fn read_autonomy_cadence(&self) -> Result<AutonomyCadenceReadoutV1> {
        self.ensure_subject_authority()?;
        if !self.config.privacy_policy.operator_inspection_allowed {
            return Ok(AutonomyCadenceReadoutV1::inspection_denied());
        }
        if !(self.capabilities.maintenance.profile_allowed
            && self.capabilities.maintenance.compiled
            && self.capabilities.maintenance.config_enabled)
        {
            return Ok(AutonomyCadenceReadoutV1::profile_disabled());
        }
        let target_subject_id = self.config.scoped_runtime.mounted_subject_id.clone();
        let owner = self
            .subject_soul_owner_for_mounted(SubjectSoulSdkOperation::Read)
            .map_err(|error| Error::config("read_autonomy_cadence", error.to_string()))?;
        let read = self
            .read_verified_subject_soul(
                SubjectSoulReadRequestV1 {
                    target_subject_id: target_subject_id.clone(),
                    selector: SubjectSoulReadSelectorV1::Current,
                    view: SubjectSoulReadViewV1::RuntimePrivate,
                },
                SubjectSoulSdkOperation::Read,
            )
            .map_err(|error| Error::config("read_autonomy_cadence", error.to_string()))?;
        let (strategy, continuity): (Option<AutonomyStrategy>, Option<SelfContinuity>) =
            match &read.outcome {
                SubjectSoulReadOutcomeV1::Verified { view }
                    if view.state == SubjectSoulLifecycleStateV1::Active
                        && view.source_read_availability.permits_content()
                        && !read
                            .manifest
                            .as_ref()
                            .is_some_and(|manifest| manifest.source_review.requires_review()) =>
                {
                    let verified_stores = VerifiedSubjectSoulProjectionStores::from_verified_read(
                        &target_subject_id,
                        &owner,
                        &read,
                        true,
                        view.runtime_private_core.clone(),
                    )?;
                    (
                        AutonomyStrategyStore::get(&verified_stores, &target_subject_id)?,
                        SelfContinuityStore::get(&verified_stores, &target_subject_id)?,
                    )
                }
                _ => (None, None),
            };
        let disposition = AutonomyIdleDisposition::from_u8(
            self.last_idle_cycle_disposition.load(Ordering::Relaxed),
        );
        let mut report =
            compile_autonomy_cadence_readout(strategy.as_ref(), continuity.as_ref(), disposition);
        if self
            .subject_registry()
            .learning_controls(self.subject_id())
            .idle_growth_block()
            .is_some()
        {
            report.idle_enabled = false;
            report.idle_interval_secs = None;
            report.next_eligible_idle_at = None;
        }
        Ok(report)
    }

    /// Runs a single synchronous, budget-gated autonomous `IdleTick` cycle.
    /// Zero LLM calls are made when strategy is disabled, cooling down, under
    /// resource pressure, or when no new situational material exists.
    pub fn run_idle_self_runtime_tick(
        &self,
        http: &mut dyn LlmHttpClient,
        llm: &(dyn CoreLlmClient + Send + Sync),
        request: MemoryIdleSelfRuntimeRequest,
    ) -> Result<MemoryIdleSelfRuntimeReport> {
        self.run_idle_self_runtime_tick_with_authority(http, llm, request, None)
    }

    pub fn run_idle_self_runtime_tick_with_authority(
        &self,
        http: &mut dyn LlmHttpClient,
        llm: &(dyn CoreLlmClient + Send + Sync),
        request: MemoryIdleSelfRuntimeRequest,
        authority: Option<&dyn crate::GovernanceCommitAuthority>,
    ) -> Result<MemoryIdleSelfRuntimeReport> {
        self.ensure_subject_authority()?;
        let _lease = self.ensure_active_runtime_budget_lease()?;
        if let Some(reason) = self
            .subject_registry()
            .learning_controls(self.subject_id())
            .idle_growth_block()
        {
            return Ok(self.idle_report(AutonomyIdleDisposition::SkippedDisabled, None, reason));
        }
        if !self
            .config
            .privacy_policy
            .governance_model_disclosure_allowed
        {
            return Ok(self.idle_report(
                AutonomyIdleDisposition::SkippedDisabled,
                None,
                "governance_model_disclosure_denied",
            ));
        }
        if !(self.capabilities.maintenance.profile_allowed
            && self.capabilities.maintenance.compiled
            && self.capabilities.maintenance.config_enabled)
        {
            return Ok(self.idle_report(
                AutonomyIdleDisposition::SkippedDisabled,
                None,
                "maintenance_capability_disabled",
            ));
        }
        let now_secs = self.config.clock.now_secs();
        let resource_snapshot = self.runtime_resource_snapshot();
        let host_environment = crate::host_environment::resolve(
            self.config.host_environment_provider.as_ref(),
            now_secs,
        )?;
        if request.pressure == PressureLevel::Critical
            || idle_resource_pressure_blocks_run(
                Some(&resource_snapshot),
                host_environment.as_ref(),
            )
        {
            return Ok(self.idle_report(
                AutonomyIdleDisposition::YieldedPressure,
                Some(now_secs.saturating_add(60)),
                "resource_pressure_or_host_busy",
            ));
        }

        let subject_soul_base =
            self.read_subject_soul_autonomous_planning_base("idle_self_runtime.subject_soul")?;
        let SubjectSoulReadOutcomeV1::Verified { view } = &subject_soul_base.verified.outcome
        else {
            return Ok(self.idle_report(
                AutonomyIdleDisposition::SkippedDisabled,
                None,
                "subject_soul_not_active",
            ));
        };
        if view.state != SubjectSoulLifecycleStateV1::Active {
            return Ok(self.idle_report(
                AutonomyIdleDisposition::SkippedDisabled,
                None,
                "subject_soul_not_active",
            ));
        }
        if !view.source_read_availability.permits_content()
            || subject_soul_base
                .verified
                .manifest
                .as_ref()
                .is_some_and(|manifest| manifest.source_review.requires_review())
        {
            return Ok(self.idle_report(
                AutonomyIdleDisposition::SkippedDisabled,
                None,
                "soul_source_review_pending",
            ));
        }
        let verified_stores = VerifiedSubjectSoulProjectionStores::from_verified_read(
            &subject_soul_base.owner.subject_id,
            &subject_soul_base.owner,
            &subject_soul_base.verified,
            subject_soul_base.include_current_generation_layers,
            subject_soul_base.selected_core.clone(),
        )?;
        let strategy =
            AutonomyStrategyStore::get(&verified_stores, &subject_soul_base.owner.subject_id)?;
        let continuity =
            SelfContinuityStore::get(&verified_stores, &subject_soul_base.owner.subject_id)?;
        let Some(strategy) = strategy.filter(|s| s.idle_enabled && s.idle_interval_secs > 0) else {
            return Ok(self.idle_report(
                AutonomyIdleDisposition::SkippedDisabled,
                None,
                "autonomy_idle_disabled",
            ));
        };
        let last_run = continuity
            .as_ref()
            .map(|c| c.last_autonomy_run_at)
            .unwrap_or(0);
        if last_run > 0 && now_secs < last_run.saturating_add(strategy.idle_interval_secs) {
            return Ok(self.idle_report(
                AutonomyIdleDisposition::SkippedCooldown,
                Some(last_run.saturating_add(strategy.idle_interval_secs)),
                "autonomy_idle_cooldown",
            ));
        }

        let platform = self.config.platform.as_ref();
        let relationship_scope_id = self_runtime_relationship_scope_id(
            &self.config.scoped_runtime,
            &self.config.scope.channel,
            &self.config.scope.chat_id,
        );
        let existing_world_sense = platform.world_sense_store().get(&relationship_scope_id)?;
        let swc = self.load_subject_working_continuity()?;
        let system_event_watermark = swc
            .as_ref()
            .and_then(|s| s.latest_system_event_watermark(now_secs));
        let user_local_time =
            crate::local_time::resolve(self.config.user_local_time_provider.as_ref(), now_secs)?;
        let perception_views = if self.visual_sdk_profile_supported() {
            self.current_visual_views()?
                .into_iter()
                .map(PerceptionView::Visual)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let snapshot = build_world_snapshot(WorldSnapshotContext {
            chat_id: &self.config.scope.chat_id,
            source_channel: &self.config.scope.channel,
            now_secs,
            user_local_time: user_local_time.as_ref(),
            self_continuity: continuity.as_ref(),
            perceptions: &perception_views,
            resource_snapshot: Some(&resource_snapshot),
            host_environment: host_environment.as_ref(),
            system_event_watermark,
            remind_store: platform.remind_at_store().as_ref(),
            task_store: platform.task_store().as_ref(),
        })?;
        let fp = world_snapshot_fingerprint(&snapshot);
        let world_changed = existing_world_sense
            .as_ref()
            .is_some_and(|ws| ws.source_fingerprint != fp);
        let new_activity = continuity
            .as_ref()
            .is_some_and(|c| c.last_user_turn_at > last_run && c.last_user_turn_at <= now_secs)
            || swc.as_ref().is_some_and(|s| {
                s.pulses
                    .iter()
                    .any(|p| p.observed_at > last_run && p.observed_at <= now_secs)
            });
        let daily_boundary = last_run > 0 && (last_run / 86_400) != (now_secs / 86_400);
        let idle_settlement = continuity.as_ref().is_some_and(|c| {
            c.last_user_turn_at > 0
                && last_run <= c.last_user_turn_at
                && now_secs.saturating_sub(c.last_user_turn_at) >= 30 * 60
        });
        let attention = self.attention(&subject_soul_base, &verified_stores, now_secs, false)?;
        let due = attention.as_ref().and_then(|a| a.at());
        let review_due = due.is_some_and(|at| at <= now_secs);
        let review_context = attention.as_ref().map(|a| a.context(now_secs));
        if !(world_changed || new_activity || daily_boundary || idle_settlement || review_due) {
            let wake = now_secs.saturating_add(strategy.idle_interval_secs);
            return Ok(self.idle_report(
                AutonomyIdleDisposition::SkippedNoMaterial,
                Some(
                    due.filter(|at| *at > now_secs)
                        .map_or(wake, |at| at.min(wake)),
                ),
                "no_new_idle_material",
            ));
        }

        let persona_context = verified_stores.persona.clone();
        let proven_session = persona_context.session(&self.config.scope.chat_id);
        let verified_relationship_store = VerifiedSubjectSoulRelationshipRuntimeStore {
            mounted_subject_id: &subject_soul_base.owner.subject_id,
            verified: Some(&subject_soul_base.verified),
        };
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

        let operation_id = format!(
            "idle-self-runtime:{}:{}:{now_secs}",
            self.config.scope.conversation_id_or_chat_id(),
            subject_soul_base.revision.unwrap_or(0)
        );
        let payload = SelfRuntimeJobPayload {
            trigger: SelfRuntimeTrigger::IdleTick,
            source_channel: self.config.scope.channel.clone(),
            user_content: String::new(),
            reply_content: String::new(),
            tool_calls: 0,
            external_content_used: false,
            now_secs,
            user_local_time,
        };
        let plan = plan_self_runtime_with_review_state(
            &operation_id,
            SelfRuntimeInitialPlanningStateV1 {
                owner_subject_id: subject_soul_base.owner.subject_id.clone(),
                planned_effects: Vec::new(),
            },
            http,
            &super::subject_authority::AuthorizedModel::for_soul(
                self,
                llm,
                &subject_soul_base,
                None,
            )?,
            SelfRuntimeContext {
                learning: bm_core::memory::authorization::SubjectLearningScope::resolve(
                    &self.config.subject_registry,
                    &self.config.scoped_runtime,
                )?,
                perceptions: &perception_views,
                resource_snapshot: Some(&resource_snapshot),
                host_environment: host_environment.as_ref(),
                system_event_watermark,
                mounted_subject_id: &subject_soul_base.owner.subject_id,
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
            review_context,
        )?;
        let compiled = self.compile_self_runtime_plan_effects(
            &subject_soul_base,
            verified_stores,
            persona_context,
            plan,
            attention,
            None,
            &self.config.scope.channel,
            now_secs,
            "idle_self_runtime",
        )?;
        let autonomous_additional =
            self.plan_self_runtime_non_soul_effects(&compiled.planned_effects, now_secs)?;
        let non_soul_mutated = !autonomous_additional.mutations.is_empty();
        let soul_mutated = !compiled.layer_mutations.is_empty()
            || !matches!(
                compiled.refresh_plan,
                SelfAuthoredCoreRefreshPlanV1::Skipped
            );

        if soul_mutated {
            let soul_plan = self
                .plan_subject_soul_autonomous_store_mutation(
                    SubjectSoulAutonomousStoreMutationInput {
                        base: &subject_soul_base,
                        operation_id: &operation_id,
                        layer_mutations: compiled.layer_mutations,
                        refresh_plan: &compiled.refresh_plan,
                        source_lineage: compiled.source_lineage,
                        additional_plan: autonomous_additional,
                        scope: self.memory_write_transaction_scope(),
                        planned_at: now_secs,
                    },
                )
                .map_err(|error| {
                    Error::config("idle_self_runtime.subject_soul", error.to_string())
                })?
                .ok_or_else(|| {
                    Error::config(
                        "idle_self_runtime.subject_soul",
                        "autonomous idle effects produced no typed owner plan",
                    )
                })?;
            let store = self.config.store_platform.as_ref().ok_or_else(|| {
                Error::config(
                    "idle_self_runtime.subject_soul",
                    "autonomous Soul governance requires StorePlatform",
                )
            })?;
            let outcome = crate::learning::commit_under_governance_authority(authority, || {
                store
                    .commit_subject_soul_mutation_with_runtime_budget(
                        soul_plan,
                        &self.runtime_budget(),
                    )
                    .map_err(|error| {
                        Error::config(
                            "idle_self_runtime.subject_soul",
                            error.into_store_error().to_string(),
                        )
                    })
            })?;
            if outcome.learning_work_enqueued() {
                self.notify_learning_wake_sinks();
            }
        } else if non_soul_mutated {
            crate::learning::commit_under_governance_authority(authority, || {
                self.commit_memory_mutation_batch(
                    "idle_self_runtime.non_soul",
                    autonomous_additional,
                )
            })?;
        }
        // Use this commit's effective values. A fresh store read could already
        // reflect a different turn and must not fail a successful commit.
        let mut committed_strategy = Some(&strategy);
        let mut committed_continuity = continuity.as_ref();
        let mut world_sense_updated = false;
        for effect in &compiled.planned_effects {
            match effect {
                SelfRuntimePlannedEffectV1::SetAutonomyStrategy { value, .. } => {
                    committed_strategy = Some(value);
                }
                SelfRuntimePlannedEffectV1::ClearAutonomyStrategy { .. } => {
                    committed_strategy = None
                }
                SelfRuntimePlannedEffectV1::SetSelfContinuity { value, .. } => {
                    committed_continuity = Some(value);
                }
                SelfRuntimePlannedEffectV1::ClearSelfContinuity { .. } => {
                    committed_continuity = None
                }
                SelfRuntimePlannedEffectV1::SetWorldSense { .. }
                | SelfRuntimePlannedEffectV1::ClearWorldSense { .. } => world_sense_updated = true,
                _ => {}
            }
        }
        let effective_interval_secs = committed_strategy
            .map_or(strategy.idle_interval_secs, |s| s.idle_interval_secs)
            .max(1);
        let next_eligible =
            compile_autonomy_cadence_readout(committed_strategy, committed_continuity, None)
                .next_eligible_idle_at
                .map(|at| {
                    if at <= now_secs {
                        now_secs.saturating_add(effective_interval_secs)
                    } else {
                        at
                    }
                });
        self.record_idle_disposition(AutonomyIdleDisposition::Executed);
        Ok(MemoryIdleSelfRuntimeReport {
            disposition: AutonomyIdleDisposition::Executed,
            next_eligible_idle_at: next_eligible,
            soul_mutated,
            non_soul_mutated,
            world_sense_updated,
            reason: "idle_tick_executed".to_string(),
        })
    }
}
