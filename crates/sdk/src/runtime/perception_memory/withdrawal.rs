use super::*;
use crate::store_internal::{
    StoreMutationOperationOutcome, StoreMutationOperationPlan, StoreMutationOperationPreflight,
    StorePlatform,
};
use bm_core::memory::{
    MemoryMutationBusinessResult, MemoryMutationEffect, MemoryMutationOperationIdentity,
    MemoryMutationOperationKind,
};

impl MemoryRuntime {
    pub fn forget_visual_memory(
        &self,
        requester_subject_id: &str,
        source: PerceptionEpisodeSourceRef,
        operation_id: &str,
    ) -> Result<VisualMemoryDeleteReport> {
        self.withdraw_visual_memory(requester_subject_id, source, false, operation_id)
    }

    /// Withdraw retained episodes and durably forbid persistent retention of this source.
    pub fn forbid_visual_source_memory(
        &self,
        requester_subject_id: &str,
        source: PerceptionEpisodeSourceRef,
        operation_id: &str,
    ) -> Result<VisualMemoryDeleteReport> {
        self.withdraw_visual_memory(requester_subject_id, source, true, operation_id)
    }

    fn authorize_visual_withdrawal(
        &self,
        requester: &str,
        source: &PerceptionEpisodeSourceRef,
    ) -> Result<()> {
        self.ensure_operation_visibility("visual_memory.delete", self.capabilities.write)?;
        self.require_visual_memory_requester(requester)?;
        self.validate_visual_episode_scope(source)
    }

    fn withdraw_visual_memory(
        &self,
        requester: &str,
        source: PerceptionEpisodeSourceRef,
        forbid: bool,
        operation_id: &str,
    ) -> Result<VisualMemoryDeleteReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.authorize_visual_withdrawal(requester, &source)?;
        let registry = self.subject_registry();
        let identity = MemoryMutationOperationIdentity::for_subjects(
            operation_id,
            &self
                .config
                .subject_registry
                .active_ref(&self.config.scoped_runtime.mounted_subject_id)?,
            &registry.active_ref(requester)?,
            MemoryMutationOperationKind::VisualMemoryWithdrawal,
        )?;
        let intent = bm_core::compact_runtime::json::to_vec(&(
            "bm.visual_memory_withdrawal.v1",
            &identity,
            &source,
            forbid,
        ))
        .map_err(|e| invalid(e.to_string()))?;
        let preflight = StoreMutationOperationPreflight::new(
            identity,
            format!("sha256:{:x}", Sha256::digest(intent)),
        )?;
        let platform = self
            .config
            .store_platform
            .as_ref()
            .ok_or_else(|| invalid("visual memory requires a transactional Store"))?;
        let read_result = |replayed| -> Result<Option<VisualMemoryDeleteReport>> {
            let existing = platform.preflight_memory_mutation_operation(&preflight);
            // A different handle may revoke this mount while the receipt pair
            // is being read. Never disclose a replay or conflict on that lease.
            platform.check_mounted_authority()?;
            let Some(receipt) = existing? else {
                return Ok(None);
            };
            let Some(MemoryMutationBusinessResult::VisualWithdrawal {
                deleted,
                redacted_turns,
                ..
            }) = receipt.business_result.as_ref()
            else {
                return Err(Error::config_code(
                    "memory_write_transaction_repair_required",
                    "missing_visual_withdrawal_result",
                ));
            };
            Ok(Some(VisualMemoryDeleteReport {
                source: source.clone(),
                deleted: *deleted,
                redacted_turns: usize::try_from(*redacted_turns)
                    .map_err(|_| invalid("visual withdrawal count overflow"))?,
                replayed,
                receipt,
            }))
        };
        if let Some(report) = read_result(true)? {
            return Ok(report);
        }
        let operation = StoreMutationOperationPlan::new(
            preflight.identity.clone(),
            &preflight.intent_digest,
            MemoryMutationEffect::Changed,
            1,
            requester,
            self.config.clock.now_secs(),
        )?;
        let committed = self.commit_visual_withdrawal(
            platform,
            requester,
            self.bound_visual_episode(&source),
            forbid,
            operation,
        );
        // A concurrent winner may remove the episode between any two planning
        // reads, well before the commit's optimistic preconditions execute.
        self.authorize_visual_withdrawal(requester, &source)?;
        match committed {
            Ok(replayed) => {
                let report = read_result(replayed)?.ok_or_else(|| {
                    Error::config_code(
                        "memory_write_transaction_repair_required",
                        "missing_visual_withdrawal_receipt",
                    )
                })?;
                if !replayed {
                    self.invalidate_withdrawn_visual_source(&source)?;
                }
                Ok(report)
            }
            Err(error) => read_result(true)?.ok_or(error),
        }
    }

    fn commit_visual_withdrawal(
        &self,
        platform: &StorePlatform,
        requester_subject_id: &str,
        source: PerceptionEpisodeSourceRef,
        forbid_source_identity: bool,
        operation: StoreMutationOperationPlan,
    ) -> Result<bool> {
        let episode = self.live_visual_memory_episode(&source)?;
        let mut siblings = Vec::new();
        for doc in platform.read_json_namespace(PERCEPTION_EPISODE_NAMESPACE)? {
            let sibling: PerceptionEpisodeEvidenceV1 =
                bm_core::compact_runtime::json::from_value(doc.value)
                    .map_err(|error| invalid(error.to_string()))?;
            sibling.validate_contract()?;
            if sibling.source.subject_incarnation != episode.source.subject_incarnation
                || sibling.memory_space_id != episode.memory_space_id
                || sibling.subject_id != episode.subject_id
                || sibling.relationship_id != episode.relationship_id
                || sibling.source.host_id != episode.source.host_id
                || sibling.source.device_id != episode.source.device_id
                || sibling.source.source_id != episode.source.source_id
                || (!forbid_source_identity
                    && (sibling.input_id != episode.input_id
                        || sibling.source != episode.source
                        || sibling.revoke_epoch != episode.revoke_epoch
                        || sibling.time != episode.time))
            {
                continue;
            }
            let sibling_ref = sibling.source_ref()?;
            let root_doc = platform
                .read_json_docs_by_keys(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE, &[sibling.key()?])?
                .into_iter()
                .next()
                .ok_or_else(|| invalid("visual source dependents root is missing"))?;
            let root: PerceptionSourceDependentsRootV1 =
                bm_core::compact_runtime::json::from_value(root_doc.value)
                    .map_err(|error| invalid(error.to_string()))?;
            root.validate_contract()?;
            if root.source != sibling_ref {
                return Err(invalid("visual source dependents root differs"));
            }
            siblings.push((sibling_ref, root));
        }
        if siblings.is_empty() || !siblings.iter().any(|(sibling, _)| sibling == &source) {
            return Err(invalid("visual capture group is missing"));
        }
        let mut long_term_owners = BTreeSet::new();
        for (sibling_ref, edge) in siblings.iter().flat_map(|(sibling_ref, root)| {
            root.edges
                .iter()
                .filter(|edge| edge.kind == PerceptionSourceDependentKindV1::LongTermOwnerRevision)
                .map(move |edge| (sibling_ref, edge))
        }) {
            let doc = platform
                .read_json_docs_by_keys(
                    crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                    std::slice::from_ref(&edge.owner_key),
                )?
                .into_iter()
                .next()
                .ok_or_else(|| invalid("visual long-term owner material is missing"))?;
            let material: bm_core::memory::LongTermMemoryVersionMaterial =
                bm_core::compact_runtime::json::from_value(doc.value)
                    .map_err(|error| invalid(error.to_string()))?;
            if !material
                .governed_content
                .perception_sources
                .contains(sibling_ref)
                || Some(material.owner_revision) != edge.owner_revision
                || format!("sha256:{}", material.content_digest) != edge.content_digest
            {
                return Err(invalid(
                    "visual long-term material differs from source root",
                ));
            }
            long_term_owners.insert(material.owner_ref.owner_id);
        }
        let mut transcript_targets = BTreeMap::<(String, String, String), BTreeSet<String>>::new();
        let mut shared_changed_records = Vec::new();
        let mut seen_turns = BTreeSet::new();
        let now_secs = self.config.clock.now_secs();
        for edge in siblings
            .iter()
            .flat_map(|(_, root)| &root.edges)
            .filter(|edge| edge.kind == PerceptionSourceDependentKindV1::TranscriptTurn)
        {
            if !seen_turns.insert(edge.owner_key.clone()) {
                continue;
            }
            let header_doc = platform
                .read_json_docs_by_keys(
                    crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                    std::slice::from_ref(&edge.owner_key),
                )?
                .into_iter()
                .next()
                .ok_or_else(|| invalid("visual Transcript owner is missing"))?;
            let header: bm_core::memory::TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value(header_doc.value)
                    .map_err(|error| invalid(error.to_string()))?;
            let record = platform.load_and_project_turn_record(&header)?;
            let mut changed = record.clone();
            changed.apply_lifecycle_transition(TranscriptLifecycleTransition::DeleteRaw, now_secs);
            if changed == record {
                return Err(invalid("visual Transcript owner is already withdrawn"));
            }
            shared_changed_records.push((record.clone(), changed));
            transcript_targets
                .entry((
                    record.key.memory_space_id,
                    record.key.channel_id,
                    record.key.conversation_id,
                ))
                .or_default()
                .insert(record.turn_id);
        }
        shared_changed_records.compact_sort_by(|(left, _), (right, _)| {
            (
                &left.key.memory_space_id,
                &left.key.channel_id,
                &left.key.conversation_id,
                &left.turn_id,
            )
                .cmp(&(
                    &right.key.memory_space_id,
                    &right.key.channel_id,
                    &right.key.conversation_id,
                    &right.turn_id,
                ))
        });
        let mut plan = MemoryStoreMutationPlan::default();
        let mut has_control_audit = false;
        if !long_term_owners.is_empty() {
            let planning = PlanningLongTermMemoryStore::new(
                self.config.long_term_memory_read_store.as_ref(),
                &self.config.scoped_runtime.actor_subject_id,
                self.long_term_sources(None),
            )?;
            let owner_ids = long_term_owners.iter().cloned().collect::<Vec<_>>();
            planning.stage_delete_ids(&owner_ids)?;
            let mut long_term_plan = planning.into_plan(
                &self.config.memory_space_id,
                &self.config.memory_space_id,
                platform,
                self.runtime_budget()
                    .governed_state_budget
                    .max_retained_long_term_revisions_per_owner,
            )?;
            for mutation in &mut long_term_plan.mutations {
                if let StoreMutation::PutJson {
                    namespace, value, ..
                } = mutation
                {
                    if namespace == LONG_TERM_CONTROL_AUDIT_NAMESPACE {
                        let mut audit: bm_core::memory::LongTermMemoryControlAuditEvent =
                            bm_core::compact_runtime::json::from_value(value.clone())
                                .map_err(|error| invalid(error.to_string()))?;
                        audit.transaction_id = operation.transaction_id().into();
                        *value = bm_core::compact_runtime::json::to_value(&audit)
                            .map_err(|error| invalid(error.to_string()))?;
                        if std::mem::replace(&mut has_control_audit, true) {
                            return Err(invalid(
                                "visual withdrawal has multiple long-term control audits",
                            ));
                        }
                    }
                }
            }
            if !has_control_audit {
                return Err(invalid("visual withdrawal lacks a long-term control audit"));
            }
            let facets = self.plan_long_term_facet_index_mutations_for_store_mutations(
                &long_term_plan.mutations,
            )?;
            long_term_plan.merge(facets)?;
            // The final batch deletes every source root. Intermediate root puts
            // from the long-term planner would conflict with that exact delete.
            long_term_plan.mutations.retain(|mutation| {
                !matches!(mutation,
                    StoreMutation::PutJson { namespace, .. }
                        if namespace == PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE
                            || namespace == crate::store_internal::schema::CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE
                )
            });
            long_term_plan.preconditions.retain(|precondition| {
                !matches!(precondition,
                    StoreJsonPrecondition::Exact { namespace, .. }
                        | StoreJsonPrecondition::Absent { namespace, .. }
                        if namespace == crate::store_internal::schema::CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE)
            });
            plan.merge(long_term_plan)?;
        }
        let mut redacted_turns = 0usize;
        let mut catalog_heads = Vec::new();
        let mut soul_context = None;
        for (group_index, ((space, channel, conversation), target_turn_ids)) in
            transcript_targets.into_iter().enumerate()
        {
            let key = ConversationKey::new(space, channel, conversation)?;
            let lifecycle = bm_core::memory::TranscriptLifecycleRequest {
                key,
                turn_id: None,
                transition: TranscriptLifecycleTransition::DeleteRaw,
                reason: format!("visual_source_withdrawn:{requester_subject_id}"),
                requested_by: requester_subject_id.into(),
                requested_at: now_secs,
            };
            let planned = platform.plan_transcript_lifecycle_request(
                &self.config.scoped_runtime.mounted_subject_id,
                &lifecycle,
                crate::store_internal::TranscriptLifecyclePlanOptions {
                    target_turn_ids: Some(&target_turn_ids),
                    close_perception_roots: false,
                    purged_long_term_owner_ids: &long_term_owners,
                    shared_changed_records: if group_index == 0 {
                        Some(&shared_changed_records)
                    } else {
                        None
                    },
                    include_shared: group_index == 0,
                    include_query_indexes: false,
                },
            )?;
            if planned.report.affected_turns != target_turn_ids.len() {
                return Err(invalid(
                    "visual Transcript withdrawal did not match every target",
                ));
            }
            redacted_turns = redacted_turns.saturating_add(planned.report.affected_turns);
            let owner = planned
                .owner_plan
                .ok_or_else(|| invalid("visual Transcript withdrawal has no owner plan"))?;
            catalog_heads.push(owner.catalog_head.clone());
            soul_context.get_or_insert_with(|| (owner.scope.clone(), owner.request.clone()));
            plan.merge(MemoryStoreMutationPlan {
                mutations: owner.mutations,
                preconditions: owner.preconditions,
                blob_preconditions: Vec::new(),
            })?;
        }
        if !catalog_heads.is_empty() {
            plan.merge(platform.plan_multi_transcript_query_lifecycle_indexes(
                &shared_changed_records,
                &catalog_heads,
            )?)?;
        }
        if !shared_changed_records.is_empty() {
            let deleting_roots = siblings
                .iter()
                .map(|(source, _)| {
                    perception_episode_storage_key(
                        &source.memory_space_id,
                        &source.subject_id,
                        &source.source,
                        &source.episode_id,
                    )
                })
                .try_collect_btree_set()?;
            let (mut root_mutations, mut root_preconditions) =
                platform.plan_perception_transcript_withdrawal(&shared_changed_records, &[])?;
            root_mutations.retain(|mutation| {
                !matches!(mutation, StoreMutation::PutJson { namespace, key, .. }
                    if namespace == PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE && deleting_roots.contains(key))
            });
            root_preconditions.retain(|precondition| {
                !matches!(precondition, StoreJsonPrecondition::Exact { namespace, key, .. }
                    if namespace == PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE && deleting_roots.contains(key))
            });
            plan.merge(MemoryStoreMutationPlan {
                mutations: root_mutations,
                preconditions: root_preconditions,
                blob_preconditions: Vec::new(),
            })?;
        }
        let event_scope = crate::store_internal::StoreEventScope::new(
            &self.config.identity.agent_id,
            &self.config.identity.owner_id,
            &self.config.scope.channel,
            &self.config.scope.chat_id,
        )
        .with_memory_space(&self.config.memory_space_id)
        .with_subject(&self.config.scoped_runtime.mounted_subject_id)
        .with_conversation(self.config.scope.conversation_id_or_chat_id());
        for (sibling_ref, root) in &siblings {
            if root.edges.iter().any(|edge| {
                !matches!(
                    edge.kind,
                    PerceptionSourceDependentKindV1::MediaEvidence
                        | PerceptionSourceDependentKindV1::TranscriptTurn
                        | PerceptionSourceDependentKindV1::LongTermOwnerRevision
                        | PerceptionSourceDependentKindV1::SoulRoot
                        | PerceptionSourceDependentKindV1::SoulRevision
                )
            }) {
                return Err(invalid("visual source has an unplanned derived owner"));
            }
            let deletion = platform
                .plan_perception_episode_deletion(sibling_ref, now_secs)?
                .ok_or_else(|| invalid("visual episode was concurrently withdrawn"))?;
            if deletion.dependents != *root {
                return Err(invalid(
                    "visual source dependents changed during withdrawal",
                ));
            }
            plan.merge(MemoryStoreMutationPlan {
                mutations: deletion.mutations,
                preconditions: deletion.preconditions,
                blob_preconditions: deletion.blob_preconditions,
            })?;
        }
        let (fence_mutations, fence_preconditions) = platform
            .plan_perception_source_fence_for_withdrawal(
                &siblings
                    .iter()
                    .map(|(source, _)| source.clone())
                    .collect::<Vec<_>>(),
                now_secs,
            )?;
        plan.merge(MemoryStoreMutationPlan {
            mutations: fence_mutations,
            preconditions: fence_preconditions,
            blob_preconditions: Vec::new(),
        })?;
        let (count_mutations, count_preconditions) =
            platform.plan_perception_source_episode_count_delta(&plan.mutations)?;
        plan.merge(MemoryStoreMutationPlan {
            mutations: count_mutations,
            preconditions: count_preconditions,
            blob_preconditions: Vec::new(),
        })?;
        if forbid_source_identity {
            let withdrawn_sources = siblings
                .iter()
                .map(|(source, _)| source.clone())
                .collect::<Vec<_>>();
            let (ban_mutations, ban_preconditions) = platform
                .plan_perception_source_retention_ban_for_withdrawal(
                    &withdrawn_sources,
                    crate::PerceptionRetentionCeiling::EphemeralSession,
                    now_secs,
                )?;
            plan.merge(MemoryStoreMutationPlan {
                mutations: ban_mutations,
                preconditions: ban_preconditions,
                blob_preconditions: Vec::new(),
            })?;
            let (auth_mutations, auth_preconditions) = platform
                .plan_perception_source_authorization_downgrade(
                    &source,
                    crate::PerceptionRetentionCeiling::EphemeralSession,
                    now_secs,
                )?;
            plan.merge(MemoryStoreMutationPlan {
                mutations: auth_mutations,
                preconditions: auth_preconditions,
                blob_preconditions: Vec::new(),
            })?;
        }
        let owner_effect_digest = crate::store_internal::schema::visual_owner_effect_digest(
            operation.transaction_id(),
            None,
        );
        let operation =
            operation.with_business_result(MemoryMutationBusinessResult::VisualWithdrawal {
                owner_effect_digest,
                deleted: true,
                redacted_turns: u64::try_from(redacted_turns)
                    .map_err(|_| invalid("visual withdrawal count overflow"))?,
            });
        let runtime_budget = self.runtime_budget();
        if let Some((soul_scope, soul_request)) = soul_context {
            let withdrawn_sources = siblings
                .iter()
                .map(|(source, _)| source.clone())
                .collect::<Vec<_>>();
            if let Some(soul_plan) =
                crate::store_internal::subject_soul::plan_transcript_subject_soul_withdrawal(
                    platform,
                    &soul_scope,
                    &shared_changed_records,
                    &soul_request,
                    crate::store_internal::subject_soul::SubjectSoulWithdrawalContext {
                        additional_mutations: &plan.mutations,
                        additional_preconditions: &plan.preconditions,
                        additional_blob_preconditions: &plan.blob_preconditions,
                        withdrawn_perception_sources: &withdrawn_sources,
                        withdrawal_operation: Some(&operation),
                        runtime_budget: &runtime_budget,
                    },
                )?
            {
                let outcome = platform
                    .commit_subject_soul_mutation_with_runtime_budget(soul_plan, &runtime_budget)
                    .map_err(
                        crate::store_internal::subject_soul::SubjectSoulStoreFailure::into_store_error,
                    )?;
                if outcome.learning_work_enqueued() {
                    self.notify_learning_wake_sinks();
                }
                return Ok(matches!(outcome,crate::store_internal::subject_soul::SubjectSoulStoreMutationOutcome::Replayed { .. }));
            }
        }
        let outcome = platform
            .commit_memory_mutation_operation_with_blob_preconditions_and_runtime_budget(
                StoreMutationBatch {
                    transaction_id: operation.transaction_id().into(),
                    operation: "visual_source_withdrawal".into(),
                    scope: event_scope,
                    mutations: plan.mutations,
                },
                &plan.preconditions,
                &plan.blob_preconditions,
                operation,
                &runtime_budget,
            )?;
        match outcome {
            StoreMutationOperationOutcome::Committed { report, .. } => {
                if report.learning_work_enqueued {
                    self.notify_learning_wake_sinks();
                }
                Ok(false)
            }
            StoreMutationOperationOutcome::Replayed { .. } => Ok(true),
        }
    }
}

#[cfg(test)]
#[test]
fn unsupported_profile_rejects_visual_withdrawal_before_any_episode_lookup() {
    let store =
        open_test_memory_store(crate::StoreBackendConfig::in_memory(test_host_profile()).unwrap())
            .unwrap();
    let mut runtime = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-default").unwrap())
        .scope(MemoryScope::new("local", "chat-a").unwrap())
        .store(store)
        .build()
        .unwrap();
    // Only override the platform for this admission probe, leaving write
    // capabilities enabled so the visual profile is the deciding condition.
    runtime.config.profile = ProfileId::ServerLinuxDevFull;
    let source = PerceptionEpisodeSourceRef {
        memory_space_id: runtime.memory_space_id().into(),
        subject_id: runtime.subject_id().into(),
        relationship_id: None,
        source: bm_core::memory::PerceptionSourceKey {
            subject_incarnation: 1,
            host_id: "host".into(),
            device_id: Some("device".into()),
            source_id: "sensor".into(),
            source_generation: 1,
        },
        revoke_epoch: 0,
        episode_id: "sample".into(),
        content_digest: format!("sha256:{}", "a".repeat(64)),
    };
    let requester = bm_core::memory::primary_human_subject_id("owner-default");
    let err = runtime
        .forget_visual_memory(&requester, source, "unauthorized")
        .unwrap_err();
    assert!(
        err.to_string().contains("visual perception is unavailable"),
        "{err}"
    );
}
