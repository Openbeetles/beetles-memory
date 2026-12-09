#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

impl MemoryRuntime {
    pub fn query_transcript_activity(
        &self,
        request: MemoryTranscriptActivityRequest,
    ) -> Result<MemoryTranscriptActivityReport> {
        self.ensure_transcript_query_visible(
            "query.transcript.activity",
            self.capabilities.transcript_activity,
            request.view,
        )?;
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Replay,
            RuntimeLifecycleTrigger::ReplayInspection,
            RuntimeLifecycleModeInput::default(),
        );
        let runtime_budget = self.runtime_budget();
        let query_budget = runtime_budget.transcript_governance_budget.query_budget();
        let query = bm_core::memory::TranscriptActivityQuery {
            key: ConversationKey::new(
                self.config.memory_space_id.clone(),
                request.channel_id,
                request.conversation_id,
            )?,
            ranges: request.ranges,
            lifecycle: request.lifecycle,
        };
        query.validate()?;
        let activity_total_span = query.ranges.iter().try_fold(0_u64, |total, range| {
            total.checked_add(range.end_exclusive.saturating_sub(range.start_inclusive))
        });
        if query.ranges.len() > query_budget.activity_bucket_limit
            || activity_total_span
                .is_none_or(|span| span > query_budget.activity_total_span_max_secs)
        {
            return Err(Error::config(
                "query.transcript.activity",
                "activity_query_exceeds_runtime_budget",
            ));
        }
        let mounted_subject_id = &self.config.scoped_runtime.mounted_subject_id;
        let transcript_store = self.config.platform.conversation_transcript_store();
        // Message occurrence order breaks equal timestamps inside a single turn.
        struct Endpoint {
            locator: bm_core::memory::TranscriptLocator,
            message_sequence: u64,
        }
        impl Endpoint {
            fn order(&self) -> (u64, u64, u64, &str) {
                (
                    self.locator.observed_at,
                    self.locator.turn_sequence,
                    self.message_sequence,
                    self.locator.message_id.as_deref().unwrap_or(""),
                )
            }
        }
        #[derive(Default)]
        struct Extent {
            count: u64,
            first: Option<Endpoint>,
            last: Option<Endpoint>,
        }
        let mut extents: Vec<_> = query.ranges.iter().map(|_| Extent::default()).collect();
        let (head, budget_applied) = transcript_store.visit_transcript_activity(
            mounted_subject_id,
            &query,
            &mut |index, candidate| {
                let range = query.ranges.get(index).ok_or_else(|| {
                    Error::config(
                        "query.transcript.activity",
                        "activity_candidate_bucket_shape_mismatch",
                    )
                })?;
                if candidate.record.key != query.key
                    || candidate.record.subject != *mounted_subject_id
                    || !transcript_record_matches_search_lifecycle(
                        &candidate.record,
                        query.lifecycle,
                    )
                    || !candidate.record.contributes_to_presentation_activity()
                {
                    return Ok(());
                }
                let message = transcript_message_by_id(&candidate.record, &candidate.message_id)
                    .ok_or_else(|| {
                        Error::config(
                            "query.transcript.activity",
                            "activity_candidate_message_not_in_turn",
                        )
                    })?;
                if !range.contains(message.observed_at) {
                    return Err(Error::config(
                        "query.transcript.activity",
                        "activity_candidate_outside_requested_range",
                    ));
                }
                if candidate
                    .record
                    .visible_message_content(message, request.view)
                    .is_none()
                {
                    return Ok(());
                }
                let endpoint = Endpoint {
                    locator: bm_core::memory::TranscriptLocator::new(
                        candidate.record.key.clone(),
                        mounted_subject_id,
                        candidate.record.turn_id.clone(),
                        Some(candidate.message_id),
                        candidate.record.sequence,
                        message.observed_at,
                    )?,
                    message_sequence: message.sequence,
                };
                let extent = &mut extents[index];
                extent.count += 1;
                if extent
                    .first
                    .as_ref()
                    .is_none_or(|first| endpoint.order() < first.order())
                {
                    extent.first = Some(Endpoint {
                        locator: endpoint.locator.clone(),
                        message_sequence: endpoint.message_sequence,
                    });
                }
                if extent
                    .last
                    .as_ref()
                    .is_none_or(|last| endpoint.order() > last.order())
                {
                    extent.last = Some(endpoint);
                }
                Ok(())
            },
        )?;
        validate_transcript_candidate_head(
            &head,
            &query.key.memory_space_id,
            mounted_subject_id,
            Some(&query.key),
            "query.transcript.activity",
        )?;
        let (head_revision, head_digest) = head.presentation_identity(
            request.view,
            query.lifecycle == bm_core::memory::TranscriptSearchLifecycle::ActiveAndArchived,
        )?;
        let anchor = |item: Endpoint| {
            bm_core::memory::TranscriptAnchor::new(item.locator, head_revision, head_digest.clone())
        };
        let buckets = query
            .ranges
            .iter()
            .zip(extents)
            .map(|(range, extent)| {
                let bucket = bm_core::memory::TranscriptActivityBucket {
                    range: *range,
                    visible_message_count: extent.count,
                    first_visible_anchor: extent.first.map(&anchor).transpose()?,
                    last_visible_anchor: extent.last.map(&anchor).transpose()?,
                };
                bucket.validate()?;
                Ok(bucket)
            })
            .collect::<Result<Vec<_>>>()?;
        self.audit(
            "query.transcript.activity",
            true,
            "transcript_activity_query_completed",
        );
        Ok(MemoryTranscriptActivityReport {
            activity: bm_core::memory::TranscriptActivityReport {
                key: query.key,
                head_revision,
                head_digest,
                buckets,
                budget_applied,
            },
            lifecycle_report: self.finish_lifecycle_success(
                lifecycle,
                RuntimeLifecycleEventKind::RuntimeLifecycle,
                RuntimeLifecycleEffect::RunReplayInspection,
                false,
                "transcript_activity_query_completed",
            )?,
        })
    }

    pub fn record_transcript_attrs(
        &self,
        request: MemoryTranscriptAttrWriteRequest,
    ) -> Result<MemoryTranscriptAttrWriteReport> {
        self.ensure_visible("write.transcript_attrs", self.capabilities.write)?;
        self.ensure_runtime_memory_space("write.transcript_attrs", &request.memory_space_id)?;
        if request
            .idempotency_key
            .as_deref()
            .is_some_and(|key| key.trim().is_empty())
        {
            return Err(Error::config(
                "write.transcript_attrs",
                "idempotency_key must not be empty when provided",
            ));
        }
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Maintain,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
        );
        let key = ConversationKey::new(
            request.memory_space_id,
            request.channel_id,
            request.conversation_id,
        )?;
        let transcript_store = self.config.platform.conversation_transcript_store();
        let transcript = if request.dry_run {
            validate_transcript_attr_write_request(
                transcript_store.as_ref(),
                &key,
                &self.config.scoped_runtime.mounted_subject_id,
                &request.attrs,
            )?
        } else {
            transcript_store.upsert_transcript_attrs(
                &key,
                &self.config.scoped_runtime.mounted_subject_id,
                &request.attrs,
            )?
        };
        let runtime_budget = self.runtime_budget();
        let (redactions_preview, profile_budget_applied) = transcript_attr_write_redactions_preview(
            &request.attrs,
            &transcript.rejected_attrs,
            runtime_budget
                .transcript_governance_budget
                .redaction_items_per_page,
        );
        let changed = !request.dry_run && !transcript.accepted_attrs.is_empty();
        let reason = if request.dry_run {
            "transcript_attrs_dry_run_completed"
        } else {
            "transcript_attrs_recorded"
        };
        self.audit("write.transcript_attrs", true, reason);
        let lifecycle_report = self.finish_lifecycle_success(
            lifecycle,
            RuntimeLifecycleEventKind::RuntimeLifecycle,
            RuntimeLifecycleEffect::RunMaintenance,
            changed,
            reason,
        )?;
        Ok(MemoryTranscriptAttrWriteReport {
            key: transcript.key,
            accepted_attrs: transcript.accepted_attrs,
            rejected_attrs: transcript.rejected_attrs,
            redactions_preview,
            profile_budget_applied,
            audit_event_id: lifecycle_report.audit_event_id.clone(),
            dry_run: request.dry_run,
            lifecycle_report,
        })
    }

    pub fn export_transcript(
        &self,
        request: MemoryTranscriptExportRequest,
    ) -> Result<MemoryTranscriptExportReport> {
        self.ensure_visible("export.transcript", self.capabilities.transcript_export)?;
        self.ensure_runtime_memory_space("export.transcript", &request.memory_space_id)?;
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Export,
            RuntimeLifecycleTrigger::SnapshotTransfer,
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
            TranscriptCursorOperationKind::Export,
            self.capabilities.transcript_export,
            TranscriptReplayView::Export,
        )?;
        let (mut slice, next_cursor, has_more) = transcript_store.redacted_replay_page(
            &key,
            &self.config.scoped_runtime.mounted_subject_id,
            request.cursor.as_deref(),
            limit,
            TranscriptReplayView::Export,
            &disclosure,
        )?;
        apply_transcript_governance_budget_to_slice(
            &mut slice,
            runtime_budget.transcript_governance_budget,
        );
        self.audit("export.transcript", true, "transcript_export_completed");
        Ok(MemoryTranscriptExportReport {
            slice,
            next_cursor,
            has_more,
            lifecycle_report: self.finish_lifecycle_success(
                lifecycle,
                RuntimeLifecycleEventKind::RuntimeLifecycle,
                RuntimeLifecycleEffect::ExportSnapshot,
                false,
                "transcript_export_completed",
            )?,
        })
    }

    pub fn request_transcript_lifecycle(
        &self,
        request: MemoryTranscriptLifecycleRequest,
    ) -> Result<MemoryTranscriptLifecycleReport> {
        self.ensure_visible("transcript.lifecycle", self.capabilities.write)?;
        self.ensure_runtime_memory_space("transcript.lifecycle", &request.memory_space_id)?;
        if !self
            .config
            .subject_registry
            .subject(&self.config.scoped_runtime.actor_subject_id)
            .is_some_and(|actor| actor.lifecycle_state == SubjectLifecycleState::Active)
        {
            return Err(Error::config(
                "transcript.lifecycle",
                "lifecycle requires an active registered actor",
            ));
        }
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Maintain,
            RuntimeLifecycleTrigger::OperatorRequested,
            RuntimeLifecycleModeInput::default(),
        );
        let key = ConversationKey::new(
            request.memory_space_id,
            request.channel_id,
            request.conversation_id,
        )?;

        let (mut transcript, learning_work_enqueued) = self
            .store_platform_for_memory_space("transcript.lifecycle")?
            .apply_transcript_lifecycle(
                &self.config.scoped_runtime.mounted_subject_id,
                &CoreTranscriptLifecycleRequest {
                    key: key.clone(),
                    turn_id: request.turn_id,
                    transition: request.transition,
                    reason: request.reason,
                    requested_by: self.config.scoped_runtime.actor_subject_id.clone(),
                    requested_at: self.config.clock.now_secs(),
                },
            )?;
        sanitize_transcript_lifecycle_report_for_view(
            &mut transcript,
            TranscriptReplayView::OperatorAudit,
        );
        let runtime_budget = self.runtime_budget();
        apply_transcript_lifecycle_budget(
            &mut transcript,
            runtime_budget.transcript_governance_budget,
        );
        let transcript_changed = transcript.affected_turns > 0;
        if learning_work_enqueued {
            self.notify_learning_wake_sinks();
        }
        self.audit(
            "transcript.lifecycle",
            true,
            "transcript_lifecycle_completed",
        );
        Ok(MemoryTranscriptLifecycleReport {
            transcript,
            lifecycle_report: self.finish_lifecycle_success(
                lifecycle,
                RuntimeLifecycleEventKind::RuntimeLifecycle,
                RuntimeLifecycleEffect::RunMaintenance,
                transcript_changed,
                "transcript_lifecycle_completed",
            )?,
        })
    }

    pub fn repair_transcript(
        &self,
        request: MemoryTranscriptRepairRequest,
    ) -> Result<MemoryTranscriptRepairReport> {
        self.ensure_visible("repair.transcript", self.capabilities.inspection)?;
        self.ensure_runtime_memory_space("repair.transcript", &request.memory_space_id)?;
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Inspect,
            RuntimeLifecycleTrigger::ReplayInspection,
            RuntimeLifecycleModeInput::default(),
        );
        let key = ConversationKey::new(
            request.memory_space_id,
            request.channel_id,
            request.conversation_id,
        )?;
        let transcript_store = self.config.platform.conversation_transcript_store();
        let mut transcript =
            transcript_store.repair_report(&key, &self.config.scoped_runtime.mounted_subject_id)?;
        let runtime_budget = self.runtime_budget();
        apply_transcript_repair_budget(
            &mut transcript,
            runtime_budget.transcript_governance_budget,
        );
        self.audit("repair.transcript", true, "transcript_repair_completed");
        Ok(MemoryTranscriptRepairReport {
            transcript,
            lifecycle_report: self.finish_lifecycle_success(
                lifecycle,
                RuntimeLifecycleEventKind::RuntimeLifecycle,
                RuntimeLifecycleEffect::Inspect,
                false,
                "transcript_repair_completed",
            )?,
        })
    }

    pub fn export_memory_space(
        &self,
        request: MemorySpaceExportRequest,
    ) -> Result<MemorySpaceExportReport> {
        self.ensure_visible("export.memory_space", self.capabilities.export)?;
        self.ensure_runtime_archive_scope(
            "export.memory_space",
            &request.scope,
            request.private_material_policy,
        )?;
        let platform = self.store_platform_for_memory_space("export.memory_space")?;
        let runtime_budget = self.runtime_budget();
        let report = crate::export_memory_space_from_platform_with_budget(
            platform,
            request,
            Some(&runtime_budget),
        )?;
        self.audit("export.memory_space", true, "memory_space_export_completed");
        Ok(report)
    }

    pub fn export_memory_space_with_visual_media(
        &self,
        request: MemorySpaceExportRequest,
    ) -> Result<MemorySpaceExportReport> {
        self.ensure_visible("export.memory_space.visual_media", self.capabilities.export)?;
        self.ensure_runtime_archive_scope(
            "export.memory_space.visual_media",
            &request.scope,
            request.private_material_policy,
        )?;
        let platform = self.store_platform_for_memory_space("export.memory_space.visual_media")?;
        let runtime_budget = self.runtime_budget();
        let report = crate::export_memory_space_with_visual_media_from_platform_with_budget(
            platform,
            request,
            Some(&runtime_budget),
        )?;
        self.audit(
            "export.memory_space.visual_media",
            true,
            "visual_media_export_completed",
        );
        Ok(report)
    }

    pub fn import_memory_space(
        &self,
        request: MemorySpaceImportRequest,
    ) -> Result<MemorySpaceImportReport> {
        self.ensure_visible("import.memory_space", self.capabilities.import)?;
        self.ensure_runtime_archive_scope(
            "import.memory_space",
            &request.scope,
            request.expected_private_material_policy,
        )?;
        let platform = self.store_platform_for_memory_space("import.memory_space")?;
        let runtime_budget = self.runtime_budget();
        let report = crate::import_memory_space_from_platform_with_budget(
            platform,
            request,
            Some(&runtime_budget),
        )?;
        if report.deleted_json_docs > 0 || report.inserted_json_docs > 0 {
            self.notify_learning_wake_sinks();
        }
        self.audit("import.memory_space", true, "memory_space_import_completed");
        Ok(report)
    }

    pub fn recover(&self, request: MemoryRecoverRequest) -> Result<MemoryRecoverReport> {
        self.ensure_visible("recover", self.capabilities.lifecycle.recover)?;
        self.ensure_mounted_subject_soul_owner("recover")?;
        let now_secs = self.config.clock.now_secs();
        let recovery_plan = self.with_non_soul_recovery_inspect_context(|ctx| {
            plan_soul_kernel_recovery(ctx, now_secs)
        })?;
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Recover,
            request.trigger,
            self.mode_input_for_request(request.mode_input, PressureLevel::Normal),
        );
        if recovery_plan.subject_id != self.config.scoped_runtime.mounted_subject_id {
            return Err(Error::config(
                "soul_kernel_recovery_plan",
                "recovery plan subject does not match mounted subject",
            ));
        }
        let mut report = recovery_plan.report;
        if recovery_plan.ordered_snapshots.is_empty() {
            let lifecycle_report = self.finish_lifecycle_success(
                lifecycle,
                RuntimeLifecycleEventKind::RuntimeLifecycle,
                RuntimeLifecycleEffect::RecoverSoulKernel,
                false,
                format!("recover action={:?} restored_layers=0", report.action),
            )?;
            return Ok(MemoryRecoverReport {
                report,
                transaction: None,
                lifecycle_report,
            });
        }

        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "memory_write_transaction_unavailable",
                "soul kernel recovery requires StorePlatform-backed runtime",
            )
        })?;
        let platform = self.config.platform.as_ref();
        let planning_long_term = PlanningLongTermMemoryStore::new(
            self.config.long_term_memory_read_store.as_ref(),
            &self.config.scoped_runtime.actor_subject_id,
            LongTermSourceContext {
                platform: self.config.store_platform.as_ref(),
                memory_space_id: &self.config.memory_space_id,
                mounted_subject_id: &self.config.scoped_runtime.mounted_subject_id,
                mounted_relationship_id: self
                    .config
                    .scoped_runtime
                    .relationship_scope
                    .as_ref()
                    .map(|scope| scope.relationship_id.as_str()),
                admitted_turn: None,
            },
        )?;
        let session_summary_store = platform.session_summary_store();
        let execution_state_store = platform.execution_state_store();
        let rejecting_soul_store = RejectingContinuitySoulImportStore;
        let mut snapshot_plans = Vec::with_capacity(recovery_plan.ordered_snapshots.len());
        for snapshot in &recovery_plan.ordered_snapshots {
            let snapshot = continuity_snapshot_without_soul_owned_layers(snapshot);
            self.validate_long_term_entry_subject_visibility_registry_membership(
                &snapshot.long_term_memory,
            )?;
            let target_chat_id = snapshot.chat_id.trim();
            if target_chat_id.is_empty() {
                return Err(Error::config(
                    "soul_kernel_recovery_plan",
                    "runtime bundle snapshot chat_id must not be empty",
                ));
            }
            let mut governance_context = SharedFactWriteGovernanceContext::new(
                self.config.memory_space_id.clone(),
                self.config.scoped_runtime.mounted_subject_id.clone(),
                self.config.scoped_runtime.actor_subject_id.clone(),
                SharedMemoryWriteSource::SnapshotImport,
            );
            governance_context.relationship_id = self
                .config
                .scoped_runtime
                .relationship_scope
                .as_ref()
                .map(|scope| scope.relationship_id.clone());
            let plan = plan_continuity_snapshot_import(
                ContinuitySnapshotImportContext {
                    long_term_memory_store: &planning_long_term,
                    session_summary_store: session_summary_store.as_ref(),
                    execution_state_store: execution_state_store.as_ref(),
                    self_model_store: &rejecting_soul_store,
                    self_authored_core_store: &rejecting_soul_store,
                    core_revision_ledger_store: &rejecting_soul_store,
                    self_continuity_store: &rejecting_soul_store,
                    relationship_constitution_store: &rejecting_soul_store,
                    relationship_portfolio_store: &rejecting_soul_store,
                },
                target_chat_id,
                &snapshot,
                bm_core::memory::ContinuitySnapshotImportMode::FullRestore,
                governance_context,
            )?;
            planning_long_term.stage_entries(&plan.accepted_long_term_entries)?;
            snapshot_plans.push(plan);
        }
        coalesce_continuity_snapshot_import_plans(&mut snapshot_plans);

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
        let facet_plan = self
            .plan_long_term_facet_index_mutations_for_store_mutations(&mutation_plan.mutations)?;
        mutation_plan.merge(facet_plan)?;
        for plan in &snapshot_plans {
            let (mutations, preconditions) =
                store_platform.plan_continuity_snapshot_import_mutations(plan)?;
            mutation_plan.merge(MemoryStoreMutationPlan {
                mutations,
                preconditions,
                blob_preconditions: Vec::new(),
            })?;
        }

        let restored_snapshots = snapshot_plans
            .iter()
            .filter(|plan| continuity_snapshot_plan_changed(plan))
            .count();
        let restored_layers = continuity_snapshot_restored_layers(&snapshot_plans);
        let changed_count = snapshot_plans
            .iter()
            .map(continuity_snapshot_plan_changed_count)
            .sum::<usize>();
        let (lifecycle_report, transaction) = if mutation_plan.mutations.is_empty() {
            (
                self.finish_lifecycle_success(
                    lifecycle,
                    RuntimeLifecycleEventKind::RuntimeLifecycle,
                    RuntimeLifecycleEffect::RecoverSoulKernel,
                    false,
                    "recover action=RestoreAttemptedNoChange restored_layers=0",
                )?,
                None,
            )
        } else {
            let (lifecycle_report, transaction) =
                self.commit_memory_write_transaction(MemoryWriteTransactionCommit {
                    lifecycle,
                    operation: "recover.soul_kernel",
                    lifecycle_kind: RuntimeLifecycleEventKind::RuntimeLifecycle,
                    lifecycle_effect: RuntimeLifecycleEffect::RecoverSoulKernel,
                    changed: true,
                    summary: format!(
                        "recover restored_snapshots={} restored_layers={}",
                        restored_snapshots,
                        restored_layers.len()
                    ),
                    extra_payload: &[
                        ("restored_snapshots", restored_snapshots.to_string()),
                        ("restored_layers", restored_layers.len().to_string()),
                    ],
                    plan: mutation_plan,
                    changed_count,
                })?;
            (lifecycle_report, Some(transaction))
        };

        report.restored_snapshots = restored_snapshots;
        report.restored_layers = restored_layers;
        report.action = if restored_snapshots > 0 || !report.restored_layers.is_empty() {
            SoulKernelRecoveryAction::RestoredFromRuntimeBundle
        } else {
            SoulKernelRecoveryAction::RestoreAttemptedNoChange
        };
        report.status_after =
            self.with_non_soul_recovery_inspect_context(|ctx| inspect_soul_kernel(ctx, now_secs))?;
        Ok(MemoryRecoverReport {
            report,
            transaction,
            lifecycle_report,
        })
    }

    pub(super) fn with_non_soul_recovery_inspect_context<T>(
        &self,
        inspect: impl FnOnce(SoulKernelInspectContext<'_>) -> T,
    ) -> Result<T> {
        let platform = self.config.platform.as_ref();
        // Generic continuity recovery intentionally observes an empty sealed Soul view.
        // Subject Soul state is inspected and mutated only through the SPV1 lifecycle owner;
        // recovery may restore the non-Soul bundle without opening protected namespaces.
        let sealed_empty_soul = VerifiedSubjectSoulProjectionStores::empty(
            &self.config.scoped_runtime.mounted_subject_id,
        );
        let session_store = self.transcript_backed_session_store(
            platform.conversation_transcript_store(),
            TranscriptReplayView::ModelContext,
        );
        Ok(inspect(SoulKernelInspectContext {
            subject_id: &self.config.scoped_runtime.mounted_subject_id,
            state_fs: platform.state_fs().as_ref(),
            session_store: session_store.as_ref(),
            long_term_memory_store: self.config.long_term_memory_read_store.as_ref(),
            self_model_store: &sealed_empty_soul,
            self_authored_core_store: &sealed_empty_soul,
            core_revision_ledger_store: &sealed_empty_soul,
            self_continuity_store: &sealed_empty_soul,
            relationship_portfolio_store: &sealed_empty_soul,
            relationship_topology_store: &sealed_empty_soul,
        }))
    }

    pub fn close(&self, request: MemoryCloseRequest) -> Result<MemoryCloseReport> {
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Close,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
        );
        let lifecycle_report = self.finish_lifecycle_success(
            lifecycle,
            RuntimeLifecycleEventKind::RuntimeLifecycle,
            RuntimeLifecycleEffect::Noop,
            false,
            if request.reason.trim().is_empty() {
                "close_requested"
            } else {
                request.reason.trim()
            },
        )?;
        Ok(MemoryCloseReport { lifecycle_report })
    }

    pub(super) fn mode_input_for_request(
        &self,
        mut input: RuntimeLifecycleModeInput,
        pressure: PressureLevel,
    ) -> RuntimeLifecycleModeInput {
        input.profile = self.config.profile;
        input.pressure = max_pressure(pressure, self.runtime_resource_snapshot().pressure);
        input
    }

    pub(super) fn store_platform_for_memory_space(
        &self,
        operation: &'static str,
    ) -> Result<&StorePlatform> {
        self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                operation,
                "memory-space snapshot operations require StorePlatform-backed runtime",
            )
        })
    }

    pub(super) fn ensure_runtime_archive_scope(
        &self,
        operation: &'static str,
        requested_scope: &MemoryArchiveScope,
        private_material_policy: crate::MemorySpacePrivateMaterialPolicy,
    ) -> Result<()> {
        requested_scope.validate()?;
        let delegated_governor_scope =
            requested_scope
                .mounted_subject_id()
                .is_some_and(|mounted_subject_id| {
                    mounted_subject_id != self.config.scoped_runtime.mounted_subject_id
                        && self.config.space_knowledge_write_allowed
                        && self.active_system_governor_subject_id() == Some(mounted_subject_id)
                });
        if delegated_governor_scope
            && private_material_policy != crate::MemorySpacePrivateMaterialPolicy::ExcludePrivate
        {
            self.audit(operation, false, "memory_archive_private_material_denied");
            return Err(Error::config(
                "memory_runtime_archive_scope",
                "memory_archive_private_material_denied",
            ));
        }
        let matches_runtime = requested_scope.memory_space_id() == self.config.memory_space_id
            && requested_scope
                .mounted_subject_id()
                .is_none_or(|mounted_subject_id| {
                    mounted_subject_id == self.config.scoped_runtime.mounted_subject_id
                        || delegated_governor_scope
                });
        if matches_runtime {
            return Ok(());
        }
        self.audit(operation, false, "memory_archive_scope_mismatch");
        Err(Error::config(
            "memory_runtime_archive_scope",
            format!(
                "{operation} scope must match the runtime memory-space and, for Subject archives, the mounted subject"
            ),
        ))
    }

    pub(super) fn ensure_mounted_subject_soul_owner(&self, operation: &'static str) -> Result<()> {
        let registry_validation = self.config.subject_registry.validate_contract();
        if !registry_validation.accepted {
            self.audit(operation, false, "subject_registry_contract_invalid");
            return Err(Error::config(
                "soul_kernel_subject_binding",
                registry_validation.reason,
            ));
        }
        let mounted_subject_id = self.config.scoped_runtime.mounted_subject_id.trim();
        let Some(subject) = self.config.subject_registry.subject(mounted_subject_id) else {
            self.audit(operation, false, "mounted_subject_missing");
            return Err(Error::config(
                "soul_kernel_subject_binding",
                "mounted subject is absent from SubjectRegistry",
            ));
        };
        let Some(binding) = subject.soul_binding.as_ref() else {
            self.audit(operation, false, "mounted_subject_soul_binding_missing");
            return Err(Error::config(
                "soul_kernel_subject_binding",
                "mounted subject has no Soul binding",
            ));
        };
        if subject.kind != SubjectKind::AgentPersona
            || binding.owner_subject_id != subject.subject_id
        {
            self.audit(operation, false, "mounted_subject_not_soul_owner");
            return Err(Error::config(
                "soul_kernel_subject_binding",
                "mounted subject must be the AgentPersona owner of its Soul binding",
            ));
        }
        Ok(())
    }

    pub(super) fn start_lifecycle(
        &self,
        operation: RuntimeLifecycleOperation,
        trigger: RuntimeLifecycleTrigger,
        mut input: RuntimeLifecycleModeInput,
    ) -> RuntimeLifecycleReport {
        input.profile = self.config.profile;
        let admission = self.lifecycle.admit(operation, trigger, input);
        RuntimeLifecycleReport::from_admission(admission, self.config.clock.now_secs())
    }

    pub(super) fn finish_lifecycle_success(
        &self,
        report: RuntimeLifecycleReport,
        kind: RuntimeLifecycleEventKind,
        effect: RuntimeLifecycleEffect,
        changed: bool,
        summary: impl Into<String>,
    ) -> Result<RuntimeLifecycleReport> {
        self.finish_lifecycle_success_with_payload(report, kind, effect, changed, summary, &[])
    }

    pub(super) fn finish_lifecycle_success_with_payload(
        &self,
        report: RuntimeLifecycleReport,
        kind: RuntimeLifecycleEventKind,
        effect: RuntimeLifecycleEffect,
        changed: bool,
        summary: impl Into<String>,
        extra_payload: &[(&str, String)],
    ) -> Result<RuntimeLifecycleReport> {
        let mut finished = report.finish_success(self.config.clock.now_secs(), changed, summary);
        let capacity_limited_read = !changed
            && matches!(
                finished.operation,
                RuntimeLifecycleOperation::Open
                    | RuntimeLifecycleOperation::Inspect
                    | RuntimeLifecycleOperation::Replay
                    | RuntimeLifecycleOperation::Export
            )
            && self.config.store_platform.as_ref().is_some_and(|platform| {
                platform.config().backend() == crate::StoreBackendKind::Sqlite
            });
        if capacity_limited_read
            && self
                .runtime_budget()
                .filesystem_headroom
                .is_some_and(|space| space.writable_growth_bytes == 0)
        {
            return Ok(finished);
        }
        match self.record_lifecycle_event(kind, effect, &finished, extra_payload) {
            Ok(()) => finished.audit_event_id = Some(finished.event_id.clone()),
            Err(error)
                if capacity_limited_read
                    && error.stage()
                        == crate::store_internal::error::STORE_MEDIUM_CAPACITY_STAGE => {}
            Err(error) => return Err(error),
        }
        Ok(finished)
    }
}

impl MemoryRuntime {
    pub(super) fn planned_lifecycle_store_event(
        &self,
        transaction_id: &str,
        transaction_operation: &str,
        kind: RuntimeLifecycleEventKind,
        effect: RuntimeLifecycleEffect,
        report: &RuntimeLifecycleReport,
        extra_payload: &[(&str, String)],
    ) -> Result<MemoryStoreEvent> {
        let event = self.build_lifecycle_event(
            kind,
            effect,
            report,
            extra_payload,
            report.finished_at_unix_secs,
        );
        materialize_runtime_lifecycle_store_event(
            &event,
            RuntimeLifecycleStoreBinding::Transaction {
                operation: transaction_operation,
                transaction_id,
            },
        )
    }

    pub(super) fn build_lifecycle_event(
        &self,
        kind: RuntimeLifecycleEventKind,
        effect: RuntimeLifecycleEffect,
        report: &RuntimeLifecycleReport,
        extra_payload: &[(&str, String)],
        timestamp_unix_secs: u64,
    ) -> RuntimeLifecycleEvent {
        let runtime_budget = self.runtime_budget();
        let mut event =
            RuntimeLifecycleEvent::from_report(kind, effect, report, timestamp_unix_secs)
                .with_payload("changed", report.changed.to_string())
                .with_payload(
                    "retry_after_ms",
                    report
                        .admission
                        .retry_after_ms
                        .map(|value| value.to_string())
                        .unwrap_or_default(),
                )
                .with_payload(
                    "lightweight_allowed",
                    report.admission.lightweight_allowed.to_string(),
                )
                .with_payload(
                    "private_depth_allowed",
                    report.admission.private_depth_allowed.to_string(),
                )
                .with_payload("budget_report_id", runtime_budget.report_id.clone())
                .with_payload(
                    "resource_source",
                    runtime_budget.resource_snapshot.source.as_str(),
                )
                .with_payload("budget_limited_by", runtime_budget.limited_by.join(","))
                .with_payload(
                    "budget_unavailable_reasons",
                    runtime_budget.unavailable_reasons.join(","),
                )
                .with_payload("agent_id", self.config.identity.agent_id.clone())
                .with_payload("owner_id", self.config.identity.owner_id.clone())
                .with_payload("channel", self.config.scope.channel.clone())
                .with_payload("chat_id", self.config.scope.chat_id.clone())
                .with_payload("memory_space_id", self.config.memory_space_id.clone())
                .with_payload("subject_id", self.config.subject_id.clone())
                .with_payload(
                    "mounted_subject_id",
                    self.config.scoped_runtime.mounted_subject_id.clone(),
                )
                .with_payload(
                    "actor_subject_id",
                    self.config.scoped_runtime.actor_subject_id.clone(),
                )
                .with_payload("conversation_id", self.config.scope.chat_id.clone())
                .with_payload(
                    "projection_source_max_chars",
                    runtime_budget
                        .projection_source_budget
                        .context_assembly_max_chars
                        .to_string(),
                )
                .with_payload(
                    "projection_render_max_chars",
                    runtime_budget
                        .projection_render_budget
                        .system_block_max_chars
                        .to_string(),
                );
        if kind == RuntimeLifecycleEventKind::OperatorAction {
            event = event
                .with_payload(
                    "action",
                    RuntimeOperatorAction::InspectMemoryStatus.as_str(),
                )
                .with_payload("accepted", report.success.to_string());
        }
        for (key, value) in extra_payload {
            event = event.with_payload(*key, value.clone());
        }
        event
    }

    pub(super) fn record_lifecycle_event(
        &self,
        kind: RuntimeLifecycleEventKind,
        effect: RuntimeLifecycleEffect,
        report: &RuntimeLifecycleReport,
        extra_payload: &[(&str, String)],
    ) -> Result<()> {
        let event = self.build_lifecycle_event(
            kind,
            effect,
            report,
            extra_payload,
            self.config.clock.now_secs(),
        );
        self.config
            .platform
            .runtime_lifecycle_event_sink()
            .record_lifecycle_event(event)
    }

    pub(super) fn ensure_visible(
        &self,
        operation: &'static str,
        visibility: MemoryOperationVisibility,
    ) -> Result<()> {
        if visibility.visible {
            return Ok(());
        }
        self.audit(operation, false, "operation_not_visible_for_profile");
        Err(Error::config(
            "memory_runtime_operation",
            format!("{operation} is not visible for current profile"),
        ))
    }

    pub(super) fn transcript_replay_visibility(
        &self,
        view: TranscriptReplayView,
    ) -> MemoryOperationVisibility {
        match view {
            TranscriptReplayView::HostUi => self.capabilities.transcript_replay,
            TranscriptReplayView::ModelContext => self.capabilities.projection,
            TranscriptReplayView::OperatorAudit => self.capabilities.inspection,
            TranscriptReplayView::Export | TranscriptReplayView::RawOwnerOnly => {
                self.capabilities.export
            }
        }
    }

    pub(super) fn ensure_transcript_query_visible(
        &self,
        operation: &'static str,
        query_visibility: MemoryOperationVisibility,
        view: TranscriptReplayView,
    ) -> Result<()> {
        self.ensure_visible(operation, query_visibility)?;
        self.ensure_visible(operation, self.transcript_replay_visibility(view))
    }

    pub(super) fn transcript_query_governance_context_digest(
        &self,
        operation: TranscriptCursorOperationKind,
        query_visibility: MemoryOperationVisibility,
        view: TranscriptReplayView,
    ) -> Result<String> {
        let view_visibility = self.transcript_replay_visibility(view);
        let query_bits = memory_operation_visibility_bits(query_visibility);
        let view_bits = memory_operation_visibility_bits(view_visibility);
        let scope = self.scoped_runtime();
        let capability_context_digest = sha256_field_digest(&[
            b"beetle.transcript.cursor.sdk-capability-context.v1",
            crate::PLATFORM_CAPABILITY_SNAPSHOT_SCHEMA.as_bytes(),
            self.capabilities.profile.as_str().as_bytes(),
            &self.config.privacy_policy.disclosure_flags(),
            scope.actor_subject_id.as_bytes(),
            scope
                .relationship_scope
                .as_ref()
                .map_or("", |r| r.relationship_id.as_str())
                .as_bytes(),
            scope.projection_policy.as_bytes(),
            &query_bits,
            &view_bits,
        ]);
        let policy = TranscriptCursorDisclosurePolicyV1::new(
            TRANSCRIPT_CURSOR_DISCLOSURE_POLICY_SCHEMA_V1,
            capability_context_digest,
        )?;
        transcript_cursor_governance_context_digest(operation, view, &policy)
    }

    pub(super) fn long_term_mutation_visibility(
        &self,
        operation: &MemoryLongTermMutation,
    ) -> MemoryOperationVisibility {
        match operation {
            MemoryLongTermMutation::ForgetByQuery { .. } => {
                self.capabilities.long_term_control_bulk_forget
            }
            MemoryLongTermMutation::Correct { .. }
            | MemoryLongTermMutation::Supersede { .. }
            | MemoryLongTermMutation::Invalidate { .. }
            | MemoryLongTermMutation::Delete { .. }
            | MemoryLongTermMutation::MarkStale { .. }
            | MemoryLongTermMutation::ChangeScope { .. }
            | MemoryLongTermMutation::ChangePrivacy { .. } => {
                self.capabilities.long_term_control_mutation
            }
        }
    }

    pub(super) fn filter_long_term_draft_pairs_by_policy<'a>(
        &self,
        pairs: Vec<LongTermCandidateDraftPair<'a>>,
        now_secs: u64,
    ) -> Result<LongTermDraftPolicyFilter<'a>> {
        if pairs.is_empty() {
            return Ok(LongTermDraftPolicyFilter {
                kept: pairs,
                policy_ids: Vec::new(),
                blocked_count: 0,
            });
        }
        let control_store = self.config.long_term_memory_control_store.clone();
        let policies = control_store.list_long_term_governance_policies(usize::MAX)?;
        if policies.is_empty() {
            return Ok(LongTermDraftPolicyFilter {
                kept: pairs,
                policy_ids: Vec::new(),
                blocked_count: 0,
            });
        }
        let mut kept = Vec::with_capacity(pairs.len());
        let mut policy_ids = HashSet::new();
        let mut blocked = 0usize;
        for (candidate, draft) in pairs {
            if let Some(policy) = self.matching_long_term_write_policy(&policies, &draft, now_secs)
            {
                blocked += 1;
                policy_ids.insert(policy.policy_id.clone());
                continue;
            }
            kept.push((candidate, draft));
        }
        let mut policy_ids = policy_ids.into_iter().collect::<Vec<_>>();
        policy_ids.sort();
        Ok(LongTermDraftPolicyFilter {
            kept,
            policy_ids,
            blocked_count: blocked,
        })
    }

    pub(super) fn filter_long_term_drafts_by_policy(
        &self,
        drafts: Vec<LongTermMemoryDraft>,
        now_secs: u64,
    ) -> Result<(Vec<LongTermMemoryDraft>, Vec<String>, usize)> {
        if drafts.is_empty() {
            return Ok((drafts, Vec::new(), 0));
        }
        let control_store = self.config.long_term_memory_control_store.clone();
        let policies = control_store.list_long_term_governance_policies(usize::MAX)?;
        if policies.is_empty() {
            return Ok((drafts, Vec::new(), 0));
        }
        let mut kept = Vec::with_capacity(drafts.len());
        let mut policy_ids = HashSet::new();
        let mut blocked = 0usize;
        for draft in drafts {
            if let Some(policy) = self.matching_long_term_write_policy(&policies, &draft, now_secs)
            {
                blocked += 1;
                policy_ids.insert(policy.policy_id.clone());
                continue;
            }
            kept.push(draft);
        }
        let mut policy_ids = policy_ids.into_iter().collect::<Vec<_>>();
        policy_ids.sort();
        Ok((kept, policy_ids, blocked))
    }

    pub(super) fn matching_long_term_write_policy<'a>(
        &self,
        policies: &'a [MemoryLongTermGovernancePolicy],
        draft: &LongTermMemoryDraft,
        now_secs: u64,
    ) -> Option<&'a MemoryLongTermGovernancePolicy> {
        let normalized = draft.normalized()?;
        let source_scope = runtime_inferred_long_term_source_scope(&normalized);
        let subject_ids = [self.config.scoped_runtime.mounted_subject_id.as_str()];
        policies.iter().find(|policy| {
            long_term_governance_policy_blocks_future_write(policy, now_secs)
                && subject_ids.iter().any(|subject_id| {
                    policy.matches_candidate(
                        Some(self.config.memory_space_id.as_str()),
                        Some(*subject_id),
                        &normalized.kind,
                        &normalized.topic,
                        normalized.source_chat_id.as_deref(),
                        source_scope,
                    )
                })
        })
    }

    pub(super) fn long_term_draft_admission_policy(
        &self,
        now_secs: u64,
    ) -> Result<Option<RuntimeLongTermDraftAdmissionPolicy>> {
        let control_store = self.config.long_term_memory_control_store.clone();
        let policies = control_store.list_long_term_governance_policies(usize::MAX)?;
        if policies
            .iter()
            .all(|policy| !long_term_governance_policy_blocks_future_write(policy, now_secs))
        {
            return Ok(None);
        }
        let subject_ids = vec![self.config.scoped_runtime.mounted_subject_id.clone()];
        Ok(Some(RuntimeLongTermDraftAdmissionPolicy {
            memory_space_id: self.config.memory_space_id.clone(),
            subject_ids,
            policies,
            now_secs,
        }))
    }

    pub(super) fn ensure_runtime_memory_space(
        &self,
        operation: &'static str,
        memory_space_id: &str,
    ) -> Result<()> {
        if memory_space_id.trim() == self.config.memory_space_id {
            return Ok(());
        }
        self.audit(operation, false, "memory_space_id_mismatch");
        Err(Error::config(
            "memory_runtime_memory_space",
            format!("{operation} memory_space_id must match runtime memory_space_id"),
        ))
    }

    pub(super) fn audit(&self, operation: &str, allowed: bool, reason: &str) {
        self.config
            .audit_sink
            .record(MemoryAuditEvent::for_scoped_runtime_operation(
                operation,
                self.config.profile,
                self.config.identity.clone(),
                self.config.scope.clone(),
                self.config.memory_space_id.clone(),
                self.config.subject_id.clone(),
                allowed,
                reason,
            ));
    }

    pub(super) fn memory_profile(&self) -> MemoryProfile {
        match self.config.profile {
            ProfileId::EspStandaloneMemory | ProfileId::EspEmbeddedSdk => MemoryProfile::Embedded,
            ProfileId::LinuxDeviceStandaloneMemory
            | ProfileId::LinuxDeviceEmbeddedSdk
            | ProfileId::DesktopMacosStandaloneMemory
            | ProfileId::DesktopMacosEmbeddedSdk
            | ProfileId::DesktopMacosDevFull
            | ProfileId::DesktopLinuxEmbeddedSdk
            | ProfileId::DesktopWindowsEmbeddedSdk
            | ProfileId::DesktopWindowsDevFull
            | ProfileId::ServerLinuxMemoryGateway
            | ProfileId::ServerLinuxDevFull => MemoryProfile::Standard,
        }
    }

    pub(super) fn prompt_participation_plan(&self) -> PromptParticipationPlan {
        match self.memory_profile().memory_system_kind() {
            MemoryRuntimeSystemKind::EspCompact => {
                PromptParticipationPlan::embedded_first_turn_default()
            }
            MemoryRuntimeSystemKind::LinuxFull => PromptParticipationPlan::full(),
        }
    }
}

pub(super) struct GovernanceDisclosureHttpClient<'a> {
    pub(super) runtime: &'a MemoryRuntime,
    pub(super) job_id: String,
    pub(super) lease_owner: String,
    pub(super) lease_epoch: u64,
    pub(super) soul_expected: Option<SubjectSoulExpectedStateV1>,
    pub(super) inner: &'a mut dyn LlmHttpClient,
}

impl GovernanceDisclosureHttpClient<'_> {
    pub(super) fn revalidate_before_egress(&self) -> Result<()> {
        let store = self.runtime.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_disclosure",
                "StorePlatform authority is unavailable",
            )
        })?;
        let job = read_governance_job(store, &self.job_id)?.ok_or_else(|| {
            Error::not_found(
                "post_turn_governance_disclosure",
                "governance job not found",
            )
        })?;
        if job.lease_owner.as_deref() != Some(self.lease_owner.as_str())
            || job.lease_epoch != self.lease_epoch
        {
            return Err(Error::conflict(
                "post_turn_governance_disclosure",
                "network disclosure lease is stale",
            ));
        }
        self.runtime
            .ensure_governance_disclosure_authority(store, &job)?;
        self.runtime.revalidate_method_extraction_egress(&job)?;
        if let Some(expected) = &self.soul_expected {
            let current = self
                .runtime
                .read_subject_soul_autonomous_planning_base("post_turn.soul_egress")?;
            let actual = current
                .verified
                .turn_source_admission()
                .map_err(SubjectSoulStoreFailure::into_store_error)?;
            if actual.as_ref().map(|admission| &admission.basis) != Some(expected) {
                return Err(Error::conflict(
                    "post_turn.soul_egress",
                    "Soul source read changed before disclosure",
                ));
            }
        }
        Ok(())
    }
}

impl LlmHttpClient for GovernanceDisclosureHttpClient<'_> {
    fn do_post(
        &mut self,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<(u16, bm_core::platform::ResponseBody)> {
        self.revalidate_before_egress()?;
        self.inner.do_post(url, headers, body)
    }

    fn do_post_streaming(
        &mut self,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
        max_response_bytes: Option<usize>,
        on_chunk: &mut dyn FnMut(&[u8]) -> Result<()>,
    ) -> Result<u16> {
        self.revalidate_before_egress()?;
        self.inner
            .do_post_streaming(url, headers, body, max_response_bytes, on_chunk)
    }

    fn reset_connection_for_retry(&mut self) {
        self.inner.reset_connection_for_retry();
    }
}

pub(super) fn canonical_turn_delta_from_transcript(
    job: &PostTurnGovernanceJob,
    record: &TranscriptTurnRecord,
) -> Result<CanonicalTurnDelta> {
    if !record.permits_post_turn_learning()
        || record.key.memory_space_id != job.identity.memory_space_id
        || record.key.channel_id != job.identity.channel_id
        || record.key.conversation_id != job.identity.conversation_id
        || record.turn_id != job.identity.turn_id
        || record.subject != job.identity.mounted_subject_id
        || record.sequence != job.transcript_sequence
        || post_turn_governance_transcript_digest(record)? != job.transcript_digest
    {
        return Err(Error::conflict(
            "post_turn_governance_run",
            "canonical transcript differs from durable governance authority",
        ));
    }
    let convert_message =
        |message: &bm_core::memory::TranscriptMessageRecord| TranscriptInputMessage {
            role: message.role.clone(),
            content: message.content.clone(),
            authority: message.authority,
            observed_at: message.observed_at,
            speaker_id: message.actor.speaker_id.clone(),
            speaker_kind: message.actor.speaker_kind.clone(),
        };
    Ok(CanonicalTurnDelta {
        turn_id: record.turn_id.clone(),
        conversation: bm_core::memory::ConversationScope {
            channel: job.identity.channel_id.clone(),
            chat_id: job.identity.chat_id.clone(),
            conversation_id: Some(job.identity.conversation_id.clone()),
        },
        subject: record.subject.clone(),
        delivery_status: record.delivery_status,
        source: record.source.clone(),
        actor: Some(record.actor.clone()),
        input_messages: record.input_messages.iter().map(convert_message).collect(),
        assistant_messages: record
            .assistant_messages
            .iter()
            .map(|entry| bm_core::memory::TranscriptAssistantMessage {
                message: convert_message(&entry.message),
                settlement: entry.settlement,
            })
            .collect(),
        tool_observations: record.tool_observations.clone(),
        external_content_used: record.external_content_used,
        candidate_ids: record.candidate_ids.clone(),
    })
}

pub(super) fn semantic_report_from_atomic_refresh(
    refresh: Option<&LongTermMemoryRefreshOutcome>,
) -> PostTurnSemanticGovernanceReport {
    let (decision, authority, accepted_count, reason) = match refresh {
        Some(LongTermMemoryRefreshOutcome::Processed { changed_count, .. })
            if *changed_count > 0 =>
        {
            (
                GovernedWriteDecision::Accepted,
                MemoryWriteAuthority::LlmGovernedSemantic,
                *changed_count,
                "long_term_extraction_applied",
            )
        }
        Some(LongTermMemoryRefreshOutcome::Processed { .. }) => (
            GovernedWriteDecision::NotApplicable,
            MemoryWriteAuthority::LlmGovernedSemantic,
            0,
            "long_term_extraction_noop",
        ),
        Some(LongTermMemoryRefreshOutcome::Deferred { .. }) => (
            GovernedWriteDecision::Deferred,
            MemoryWriteAuthority::RuntimeDeterministic,
            0,
            "long_term_extraction_deferred",
        ),
        Some(LongTermMemoryRefreshOutcome::Failed { .. }) => (
            GovernedWriteDecision::Rejected,
            MemoryWriteAuthority::LlmGovernedSemantic,
            0,
            "long_term_extraction_failed",
        ),
        None => (
            GovernedWriteDecision::NotApplicable,
            MemoryWriteAuthority::RuntimeDeterministic,
            0,
            "long_term_extraction_not_eligible",
        ),
    };
    let proposal_count = if accepted_count > 0 {
        accepted_count
    } else {
        usize::from(decision != GovernedWriteDecision::NotApplicable)
    };
    let mut report = PostTurnSemanticGovernanceReport {
        attempted: true,
        executed: true,
        skipped_reason: None,
        proposal_count,
        accepted_count,
        accepted_candidate_ids: Vec::new(),
        rejected_count: usize::from(decision == GovernedWriteDecision::Rejected),
        deferred_count: usize::from(decision == GovernedWriteDecision::Deferred),
        plane_reports: vec![MemoryPlaneGovernanceReport {
            domain: MemoryWriteDomain::Program,
            plane: "long_term_memory".to_string(),
            authority,
            decision,
            reason: reason.to_string(),
            evidence_refs: Vec::new(),
            privacy_decision: "runtime_policy".to_string(),
            profile_decision: "profile_capability_checked".to_string(),
        }],
        soul_candidate_handoffs: Vec::new(),
    };
    if let Some(LongTermMemoryRefreshOutcome::Processed { apply_report, .. }) = refresh {
        let reasons = apply_report.rejected_causal_upserts.iter().map(|reason| reason.label())
            .chain(apply_report.rejected_deletions.iter().map(|(_, reason)| match reason {
                bm_core::memory::LongTermMemoryEntryRejection::SourcePredatesExplicitControl => "source_predates_explicit_control",
                _ => "factual_source_authority_required",
            })).collect::<Vec<_>>();
        report.rejected_count += reasons.len();
        report.proposal_count += reasons.len();
        for reason in reasons {
            report.plane_reports.push(MemoryPlaneGovernanceReport {
                domain: MemoryWriteDomain::Program,
                plane: "long_term_memory".into(),
                authority: MemoryWriteAuthority::RuntimeDeterministic,
                decision: GovernedWriteDecision::Rejected,
                reason: reason.into(),
                evidence_refs: Vec::new(),
                privacy_decision: "runtime_policy".into(),
                profile_decision: "profile_capability_checked".into(),
            });
        }
    }
    report
}

pub(super) fn bind_control_audit_transaction_id(
    mutations: &mut [StoreMutation],
    transaction_id: &str,
) -> Result<()> {
    for mutation in mutations {
        let StoreMutation::PutJson {
            namespace, value, ..
        } = mutation
        else {
            continue;
        };
        if namespace != LONG_TERM_CONTROL_AUDIT_NAMESPACE {
            continue;
        }
        let mut audit = serde_json::from_value::<LongTermMemoryControlAuditEvent>(value.clone())
            .map_err(|error| {
                Error::config("long_term_control_audit_materialization", error.to_string())
            })?;
        audit.transaction_id = transaction_id.to_string();
        *value = serde_json::to_value(audit).map_err(|error| {
            Error::config("long_term_control_audit_materialization", error.to_string())
        })?;
    }
    Ok(())
}

pub(super) fn reconcile_bound_long_term_control_report(
    report: &mut bm_core::memory::MemoryLongTermMutationReport,
    mutations: &[StoreMutation],
) -> Result<()> {
    let mut revisions = BTreeMap::new();
    let mut tombstones = BTreeMap::new();
    let mut audits = Vec::new();
    for mutation in mutations {
        let StoreMutation::PutJson {
            namespace, value, ..
        } = mutation
        else {
            continue;
        };
        match namespace.as_str() {
            LONG_TERM_CONTROL_REVISION_NAMESPACE => {
                let revision = serde_json::from_value::<
                    bm_core::memory::LongTermMemoryControlRevision,
                >(value.clone())
                .map_err(|error| {
                    Error::config("long_term_control_report_binding", error.to_string())
                })?;
                let predecessor_id = revision.transition.predecessor.owner_ref.owner_id.clone();
                if revisions.insert(predecessor_id, revision).is_some() {
                    return Err(Error::config(
                        "long_term_control_report_binding",
                        "multiple durable revisions target one predecessor",
                    ));
                }
            }
            LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE => {
                let tombstone = serde_json::from_value::<bm_core::memory::LongTermMemoryTombstone>(
                    value.clone(),
                )
                .map_err(|error| {
                    Error::config("long_term_control_report_binding", error.to_string())
                })?;
                if tombstones
                    .insert(tombstone.record_id.clone(), tombstone)
                    .is_some()
                {
                    return Err(Error::config(
                        "long_term_control_report_binding",
                        "multiple durable tombstones target one owner",
                    ));
                }
            }
            LONG_TERM_CONTROL_AUDIT_NAMESPACE => {
                audits.push(
                    serde_json::from_value::<LongTermMemoryControlAuditEvent>(value.clone())
                        .map_err(|error| {
                            Error::config("long_term_control_report_binding", error.to_string())
                        })?,
                );
            }
            _ => {}
        }
    }
    if !report.affected_records.is_empty() && (revisions.is_empty() || audits.len() != 1) {
        return Err(Error::config(
            "long_term_control_report_binding",
            "accepted owner transition requires durable revision and exactly one canonical audit",
        ));
    }

    for affected in &mut report.affected_records {
        let revision = revisions.get(&affected.record_id).ok_or_else(|| {
            Error::config(
                "long_term_control_report_binding",
                format!(
                    "affected owner {} has no durable revision",
                    affected.record_id
                ),
            )
        })?;
        affected.previous_digest = revision.predecessor_material_digest.clone();
        affected.new_digest = revision.successor_material_digest.clone();
        affected.new_owner_revision = revision
            .transition
            .successor
            .as_ref()
            .filter(|successor| successor.owner_ref == revision.transition.predecessor.owner_ref)
            .map(|successor| successor.owner_revision);
    }

    report.tombstones = tombstones
        .into_values()
        .map(|tombstone| bm_core::memory::MemoryLongTermTombstoneRef {
            record_id: tombstone.record_id,
            tombstone_id: tombstone.tombstone_id,
            operation: tombstone.operation,
            last_owner_revision: tombstone.last_owner_revision,
            last_source_revision: tombstone.last_source_revision,
        })
        .collect();
    report
        .tombstones
        .sort_by(|left, right| left.record_id.cmp(&right.record_id));
    report.audit_event_id = audits.first().map(|audit| audit.event_id.clone());
    Ok(())
}

pub(super) struct RuntimeLongTermDraftAdmissionPolicy {
    pub(super) memory_space_id: String,
    pub(super) subject_ids: Vec<String>,
    pub(super) policies: Vec<MemoryLongTermGovernancePolicy>,
    pub(super) now_secs: u64,
}

impl LongTermMemoryDraftAdmissionPolicy for RuntimeLongTermDraftAdmissionPolicy {
    fn accepts_long_term_draft(&self, draft: &LongTermMemoryDraft) -> bool {
        !self.policies.iter().any(|policy| {
            long_term_governance_policy_blocks_future_write(policy, self.now_secs)
                && runtime_long_term_policy_matches_draft(
                    policy,
                    &self.memory_space_id,
                    &self.subject_ids,
                    draft,
                )
        })
    }
}

pub(super) fn long_term_governance_policy_blocks_future_write(
    policy: &MemoryLongTermGovernancePolicy,
    now_secs: u64,
) -> bool {
    match policy.kind.as_str() {
        "pause" => policy
            .expires_at
            .is_none_or(|expires_at| expires_at > now_secs),
        "suppress" => policy
            .duration
            .as_ref()
            .is_some_and(|duration| match duration {
                bm_core::memory::MemoryGovernanceSuppressionDuration::UntilManualResume => true,
                bm_core::memory::MemoryGovernanceSuppressionDuration::UntilUnixSecs(expires_at) => {
                    *expires_at > now_secs
                }
            }),
        _ => false,
    }
}

pub(super) fn runtime_long_term_policy_matches_draft(
    policy: &MemoryLongTermGovernancePolicy,
    memory_space_id: &str,
    subject_ids: &[String],
    draft: &LongTermMemoryDraft,
) -> bool {
    let Some(normalized) = draft.normalized() else {
        return false;
    };
    let source_scope = runtime_inferred_long_term_source_scope(&normalized);
    subject_ids.iter().any(|subject_id| {
        policy.matches_candidate(
            Some(memory_space_id),
            Some(subject_id.as_str()),
            &normalized.kind,
            &normalized.topic,
            normalized.source_chat_id.as_deref(),
            source_scope,
        )
    })
}

pub(super) fn runtime_inferred_long_term_source_scope(
    draft: &LongTermMemoryDraft,
) -> LongTermMemorySourceScope {
    match draft.source_scope {
        Some(LongTermMemorySourceScope::Chat) if draft.source_chat_id.is_some() => {
            LongTermMemorySourceScope::Chat
        }
        Some(LongTermMemorySourceScope::Chat) => match draft.kind {
            LongTermMemoryKind::Fact => LongTermMemorySourceScope::World,
            LongTermMemoryKind::Preference
            | LongTermMemoryKind::Profile
            | LongTermMemoryKind::Relationship
            | LongTermMemoryKind::Constraint
            | LongTermMemoryKind::Project
            | LongTermMemoryKind::Task => LongTermMemorySourceScope::User,
        },
        Some(scope) => scope,
        None => match draft.kind {
            LongTermMemoryKind::Project | LongTermMemoryKind::Task
                if draft.source_chat_id.is_some() =>
            {
                LongTermMemorySourceScope::Chat
            }
            LongTermMemoryKind::Fact => LongTermMemorySourceScope::World,
            LongTermMemoryKind::Preference
            | LongTermMemoryKind::Profile
            | LongTermMemoryKind::Relationship
            | LongTermMemoryKind::Constraint
            | LongTermMemoryKind::Project
            | LongTermMemoryKind::Task => LongTermMemorySourceScope::User,
        },
    }
}

pub(super) fn memory_long_term_mutation_report_from_core(
    core_report: bm_core::memory::MemoryLongTermMutationReport,
    lifecycle_report: RuntimeLifecycleReport,
) -> MemoryLongTermMutationReport {
    MemoryLongTermMutationReport {
        accepted: core_report.accepted,
        dry_run: core_report.dry_run,
        operation: core_report.operation,
        target_report: core_report.target_report.clone(),
        affected_records: core_report.affected_records.clone(),
        affected_facet_docs: core_report.affected_facet_docs.clone(),
        tombstones: core_report.tombstones.clone(),
        evidence_refs: core_report.evidence_refs.clone(),
        transcript_refs: core_report.transcript_refs.clone(),
        policy_decision: core_report.policy_decision.clone(),
        projection_impact: core_report.projection_impact.clone(),
        deferred_governance_impact: core_report.deferred_governance_impact.clone(),
        lifecycle_report,
        audit_event_id: core_report.audit_event_id.clone(),
        reason: core_report.reason.clone(),
        core_report,
    }
}

pub(super) fn memory_long_term_affected_facet_doc(
    action: &str,
    doc: &MemoryFacetIndexDoc,
) -> MemoryLongTermAffectedFacetDoc {
    let report_view = doc.report_view(FacetReportAudience::OperatorAudit);
    MemoryLongTermAffectedFacetDoc {
        action: action.to_string(),
        owner_token: report_view.owner_token.clone(),
        report_view,
    }
}

pub(super) fn memory_governance_policy_report_from_core(
    core_report: bm_core::memory::MemoryGovernancePolicyMutationReport,
    lifecycle_report: RuntimeLifecycleReport,
) -> MemoryGovernancePolicyMutationReport {
    MemoryGovernancePolicyMutationReport {
        accepted: core_report.accepted,
        dry_run: core_report.dry_run,
        operation: core_report.operation,
        policy_id: core_report.policy_id.clone(),
        affected_future_writes: core_report.affected_future_writes.clone(),
        policy_decision: core_report.policy_decision.clone(),
        lifecycle_report,
        audit_event_id: core_report.audit_event_id.clone(),
        reason: core_report.reason.clone(),
        core_report,
    }
}

pub(super) fn build_llm_runtime_projection_envelope(
    projection_id: String,
    context: &crate::PromptMemoryContext,
    runtime_awareness: &str,
    user_local_time: Option<&crate::UserLocalTimeContext>,
    inhabited_subject_projection: &InhabitedSubjectProjection,
    max_len: usize,
) -> LLMRuntimeProjectionEnvelope {
    let source_authority = context.classified_projection_sources();
    let subject_mount = soul_life_projection_report(inhabited_subject_projection);
    let boundary_protocol = runtime_disclosure_protocol_report(inhabited_subject_projection);
    let work_integrity = work_integrity_report(inhabited_subject_projection);
    let governed_memory_evidence = runtime_projection_source_blocks(
        context,
        &source_authority,
        PromptProjectionSurfaceRole::PublicGrounding,
        "public_grounding",
        false,
    );
    let procedural_evidence = runtime_projection_source_blocks(
        context,
        &source_authority,
        PromptProjectionSurfaceRole::ProceduralEvidence,
        "procedural_evidence",
        false,
    );
    let protected_private_runtime_context = inhabited_subject_projection
        .soul_private_runtime_context
        .iter()
        .map(|item| RuntimeProjectionSourceBlock {
            owner_ref: None,
            source_id: item.source_id.clone(),
            role: item.role.clone(),
            content: compact_runtime_projection_content(&item.content, usize::MAX),
            evidence_refs: vec![format!("source:{}", item.source_id)],
            protected: true,
            shared_fact_surface_allowed: false,
        })
        .filter(|item| !item.content.trim().is_empty())
        .collect::<Vec<_>>();
    let operator_audit_excluded_source_ids = source_authority
        .iter()
        .filter(|source| {
            source
                .surface_roles
                .contains(&PromptProjectionSurfaceRole::OperatorAudit)
                || (!source.raw_audit_plaintext_allowed
                    && source.authorities.iter().any(|authority| {
                        matches!(
                            authority,
                            bm_core::memory::ProjectionSourceAuthority::PrivateInternal
                        )
                    }))
        })
        .map(|source| source.source_id.clone())
        .collect::<Vec<_>>();
    let mut section_names = vec![
        "subject_mount".to_string(),
        "expression_guidance".to_string(),
        "governed_memory_evidence".to_string(),
        "boundary_and_disclosure_protocol".to_string(),
        "runtime_constraints".to_string(),
        "work_integrity_covenant".to_string(),
        "procedural_evidence".to_string(),
        "protected_private_runtime_context".to_string(),
    ];
    if user_local_time.is_some() {
        section_names.push("user_local_time".into());
    }
    section_names.sort();
    section_names.dedup();

    let mut runtime_constraints = Vec::new();
    if let Some(content) = context
        .relationship_constitution_text
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        let authority = source_authority
            .iter()
            .find(|source| source.source_id == "relationship_constitution");
        runtime_constraints.push(RuntimeProjectionSourceBlock {
            source_id: "relationship_constitution".into(),
            role: "runtime_constraint".into(),
            content: content.into(),
            protected: authority.is_none_or(|source| !source.raw_audit_plaintext_allowed),
            ..Default::default()
        });
    }
    let mut envelope = LLMRuntimeProjectionEnvelope {
        projection_id,
        user_local_time: user_local_time.cloned(),
        runtime_awareness: compact_runtime_projection_content(runtime_awareness, 700),
        subject_mount,
        expression_guidance: inhabited_subject_projection.expression_guidance.clone(),
        boundary_protocol,
        protected_private_runtime_context,
        governed_memory_evidence,
        procedural_evidence,
        external_knowledge_evidence: Vec::new(),
        runtime_constraints,
        work_integrity,
        operator_audit_excluded_source_ids,
        agent_skill_hints: Vec::new(),
        agent_tool_hints: Vec::new(),
        section_names,
        rendered_block: String::new(),
    };
    envelope.rendered_block = render_bounded_llm_runtime_projection_envelope(&envelope, max_len);
    envelope
}
