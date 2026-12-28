use super::*;
use crate::runtime::recall_store::manifests::CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE;
use crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE;
use crate::runtime::scoped_adapters::governed_commit::{
    GovernedCommitOutcome, GovernedMutationPlan, GovernedOperationSpec,
};
use crate::runtime::soul_store::keys::visual_owner_effect_digest;
use crate::runtime::soul_store::SubjectSoulStoreFailure;
use crate::runtime::transcript_store::lifecycle_plan::TranscriptLifecyclePlanOptions;
use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
use crate::storage::types::{
    Mutation, Precondition, StoreEventScope, StorePhysicalOwningScope, WritePrivilege,
};
use bm_core::memory::{
    MemoryMutationBusinessResult, MemoryMutationEffect, MemoryMutationOperationIdentity,
    MemoryMutationOperationKind, SubjectSoulOwnerV1, SubjectSoulReadRequestV1,
    SubjectSoulReadSelectorV1, SubjectSoulReadViewV1, SubjectSoulSourceRefV1,
    SubjectSoulSourceWithdrawalIntentV1,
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
        let intent_digest = format!("sha256:{:x}", Sha256::digest(intent));
        let transaction_id = format!(
            "sha256:{:x}",
            Sha256::digest(
                bm_core::compact_runtime::json::to_vec(&(
                    "bm.visual_withdrawal.tx.v1",
                    identity.storage_key(),
                    &intent_digest,
                ))
                .map_err(|e| invalid(e.to_string()))?
            )
        );
        let platform = &self.config.store_platform;
        let read_result = |replayed| -> Result<Option<VisualMemoryDeleteReport>> {
            let existing = platform.preflight_governed_operation(&identity, Some(&intent_digest));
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
        let committed = self.commit_visual_withdrawal(
            platform,
            requester,
            self.bound_visual_episode(&source),
            forbid,
            identity.clone(),
            intent_digest.clone(),
            transaction_id,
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

    #[allow(clippy::too_many_arguments)]
    fn commit_visual_withdrawal(
        &self,
        platform: &StorePlatform,
        requester_subject_id: &str,
        source: PerceptionEpisodeSourceRef,
        forbid_source_identity: bool,
        operation_identity: MemoryMutationOperationIdentity,
        intent_digest: String,
        transaction_id: String,
    ) -> Result<bool> {
        let episode = self.live_visual_memory_episode(&source)?;
        let mut siblings = Vec::new();
        for (_, doc_value) in platform.read_json_namespace(PERCEPTION_EPISODE_NAMESPACE)? {
            let sibling: PerceptionEpisodeEvidenceV1 =
                bm_core::compact_runtime::json::from_value(doc_value)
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
            let (_, root_value) = platform
                .read_json_docs_by_keys(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE, &[sibling.key()?])?
                .into_iter()
                .next()
                .ok_or_else(|| invalid("visual source dependents root is missing"))?;
            let root: PerceptionSourceDependentsRootV1 =
                bm_core::compact_runtime::json::from_value(root_value)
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
            let (_, doc_value) = platform
                .read_json_docs_by_keys(
                    LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                    std::slice::from_ref(&edge.owner_key),
                )?
                .into_iter()
                .next()
                .ok_or_else(|| invalid("visual long-term owner material is missing"))?;
            let material: bm_core::memory::LongTermMemoryVersionMaterial =
                bm_core::compact_runtime::json::from_value(doc_value)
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
            let (_, header_value) = platform
                .read_json_docs_by_keys(
                    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                    std::slice::from_ref(&edge.owner_key),
                )?
                .into_iter()
                .next()
                .ok_or_else(|| invalid("visual Transcript owner is missing"))?;
            let header: bm_core::memory::TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value(header_value)
                    .map_err(|error| invalid(error.to_string()))?;
            let record = platform
                .transcript_store()
                .load_and_project_turn_record(&header)?;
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
            bind_control_audit_transaction_id(&mut long_term_plan.mutations, &transaction_id)?;
            let has_control_audit = long_term_plan.mutations.iter().any(|mutation| {
                matches!(
                    mutation,
                    Mutation::PutJson { namespace, .. }
                        if namespace == LONG_TERM_CONTROL_AUDIT_NAMESPACE
                )
            });
            if !has_control_audit {
                return Err(invalid("visual withdrawal lacks a long-term control audit"));
            }
            let facets = self.plan_long_term_facet_index_mutations_for_store_mutations(
                &long_term_plan.mutations,
                &long_term_plan.preconditions,
            )?;
            long_term_plan.merge(facets)?;
            // The final batch deletes every source root. Intermediate root puts
            // from the long-term planner would conflict with that exact delete.
            long_term_plan.mutations.retain(|mutation| {
                !matches!(mutation,
                    Mutation::PutJson { namespace, .. }
                        if namespace == PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE
                            || namespace == CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE
                )
            });
            long_term_plan.preconditions.retain(|precondition| {
                !matches!(precondition,
                    Precondition::JsonExact { namespace, .. }
                        | Precondition::JsonAbsent { namespace, .. }
                        if namespace == CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE)
            });
            plan.merge(long_term_plan)?;
        }
        let runtime_budget = self.runtime_budget();
        let mut event_scope = StoreEventScope::new(
            &self.config.identity.agent_id,
            &self.config.identity.owner_id,
            &self.config.scope.channel,
            &self.config.scope.chat_id,
        )
        .with_memory_space(&self.config.memory_space_id)
        .with_subject(&self.config.scoped_runtime.mounted_subject_id)
        .with_conversation(self.config.scope.conversation_id_or_chat_id());
        event_scope.physical_owning_scope = StorePhysicalOwningScope::Subject {
            mounted_subject_id: self.config.scoped_runtime.mounted_subject_id.clone(),
        };
        let mut redacted_turns = 0usize;
        let mut catalog_heads = Vec::new();
        for ((space, channel, conversation), target_turn_ids) in transcript_targets {
            let key = ConversationKey::new(space, channel, conversation)?;
            let lifecycle = bm_core::memory::TranscriptLifecycleRequest {
                key,
                turn_id: None,
                transition: TranscriptLifecycleTransition::DeleteRaw,
                reason: format!("visual_source_withdrawn:{requester_subject_id}"),
                requested_by: requester_subject_id.into(),
                requested_at: now_secs,
            };
            let planned = platform
                .transcript_store()
                .plan_transcript_lifecycle_request(
                    &self.config.scoped_runtime.mounted_subject_id,
                    &lifecycle,
                    &runtime_budget.transcript_governance_budget,
                    TranscriptLifecyclePlanOptions {
                        target_turn_ids: Some(&target_turn_ids),
                        include_query_indexes: false,
                        include_compaction_retraction: true,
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
            plan.merge(MemoryStoreMutationPlan {
                mutations: owner.mutations,
                preconditions: owner.preconditions,
            })?;
        }
        let mut batch_privilege = WritePrivilege::Standard;
        if !shared_changed_records.is_empty() {
            let (proc_delta, factual_plan) = platform.storage().with_snapshot(|snap| {
                let proc_delta = crate::runtime::procedural_store::source_withdrawal::plan_transcript_learning_lifecycle_in_snapshot(
                    snap,
                    &event_scope,
                    &runtime_budget,
                    &shared_changed_records,
                    TranscriptLifecycleTransition::DeleteRaw,
                    now_secs,
                )?;
                let factual_plan = crate::runtime::scoped_adapters::graph_factual_planner::plan_transcript_factual_source_withdrawal_in_snapshot(
                    snap,
                    &self.config.memory_space_id,
                    &shared_changed_records,
                    &runtime_budget,
                    &long_term_owners,
                )?;
                Ok((proc_delta, factual_plan))
            })?;
            if proc_delta.privilege != WritePrivilege::Standard {
                batch_privilege = proc_delta.privilege;
            }
            plan.merge(MemoryStoreMutationPlan {
                mutations: proc_delta.mutations,
                preconditions: proc_delta.preconditions,
            })?;
            plan.merge(MemoryStoreMutationPlan {
                mutations: factual_plan.mutations,
                preconditions: factual_plan.preconditions,
            })?;
        }
        if !catalog_heads.is_empty() {
            let (idx_mutations, idx_preconditions) = platform
                .transcript_store()
                .plan_multi_transcript_query_lifecycle_indexes(
                    &shared_changed_records,
                    &catalog_heads,
                    &runtime_budget.transcript_governance_budget,
                )?;
            plan.merge(MemoryStoreMutationPlan {
                mutations: idx_mutations,
                preconditions: idx_preconditions,
            })?;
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
            let (mut root_mutations, mut root_preconditions) = platform
                .perception_store()
                .plan_perception_transcript_withdrawal(&shared_changed_records, &[])?;
            root_mutations.retain(|mutation| {
                !matches!(mutation, Mutation::PutJson { namespace, key, .. }
                    if namespace == PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE && deleting_roots.contains(key))
            });
            root_preconditions.retain(|precondition| {
                !matches!(precondition, Precondition::JsonExact { namespace, key, .. }
                    if namespace == PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE && deleting_roots.contains(key))
            });
            plan.merge(MemoryStoreMutationPlan {
                mutations: root_mutations,
                preconditions: root_preconditions,
            })?;
        }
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
                .perception_store()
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
            })?;
        }
        let withdrawn_sources = siblings
            .iter()
            .map(|(source, _)| source.clone())
            .collect::<Vec<_>>();
        let (fence_mutations, fence_preconditions) = platform
            .perception_store()
            .plan_source_fence_for_withdrawal(&withdrawn_sources, now_secs)?;
        plan.merge(MemoryStoreMutationPlan {
            mutations: fence_mutations,
            preconditions: fence_preconditions,
        })?;
        let (count_mutations, count_preconditions) = platform
            .perception_store()
            .plan_source_episode_count_delta(&plan.mutations)?;
        plan.merge(MemoryStoreMutationPlan {
            mutations: count_mutations,
            preconditions: count_preconditions,
        })?;
        if forbid_source_identity {
            let (ban_mutations, ban_preconditions) = platform
                .perception_store()
                .plan_source_retention_ban_for_withdrawal(
                    &withdrawn_sources,
                    crate::PerceptionRetentionCeiling::EphemeralSession,
                    now_secs,
                )?;
            plan.merge(MemoryStoreMutationPlan {
                mutations: ban_mutations,
                preconditions: ban_preconditions,
            })?;
            let (auth_mutations, auth_preconditions) = platform
                .perception_store()
                .plan_source_authorization_downgrade(
                    &source,
                    crate::PerceptionRetentionCeiling::EphemeralSession,
                    now_secs,
                )?;
            plan.merge(MemoryStoreMutationPlan {
                mutations: auth_mutations,
                preconditions: auth_preconditions,
            })?;
        }
        let redacted_turns_u64 = u64::try_from(redacted_turns)
            .map_err(|_| invalid("visual withdrawal count overflow"))?;
        if !shared_changed_records.is_empty() {
            let withdrawn_set = withdrawn_sources.iter().cloned().collect_btree_set();
            let mut owners =
                BTreeMap::<(String, String, String, u64), Vec<SubjectSoulSourceRefV1>>::new();
            for (before, after) in &shared_changed_records {
                if !before.permits_post_turn_learning() {
                    continue;
                }
                let src = SubjectSoulSourceRefV1::from_transcript(before)
                    .map_err(|e| invalid(e.to_string()))?;
                if src.matches_transcript(after) {
                    continue;
                }
                let Some(receipt) = before
                    .learning_evidence
                    .as_ref()
                    .and_then(|ev| ev.selection_receipt.as_ref())
                else {
                    continue;
                };
                let Some(admission) = &receipt.soul_source_admission else {
                    continue;
                };
                platform
                    .procedural_store()
                    .verify_procedural_selection_receipt(receipt)?;
                let owner = &admission.owner;
                if owner.memory_space_id != self.config.memory_space_id
                    || owner.subject_id != self.config.scoped_runtime.mounted_subject_id
                {
                    return Err(invalid(
                        "Transcript withdrawal differs from its admitted Soul owner",
                    ));
                }
                let gen = admission.generation().map_err(|e| invalid(e.to_string()))?;
                let entry = owners
                    .entry((
                        owner.memory_space_id.clone(),
                        owner.subject_id.clone(),
                        owner.soul_id.clone(),
                        gen,
                    ))
                    .or_default();
                entry.push(src);
                for use_ref in &before.perception_source_uses {
                    if withdrawn_set.contains(&use_ref.source) {
                        entry.push(SubjectSoulSourceRefV1::Perception(use_ref.source.clone()));
                    }
                }
            }
            let mut planned_soul = None;
            for ((space, subject, soul_id, generation), sources) in owners {
                let owner = SubjectSoulOwnerV1 {
                    memory_space_id: space,
                    subject_id: subject,
                    soul_id,
                };
                let current = platform
                    .soul_store()
                    .read_verified_subject_soul(
                        &owner.memory_space_id,
                        &owner.soul_id,
                        &SubjectSoulReadRequestV1 {
                            target_subject_id: owner.subject_id.clone(),
                            selector: SubjectSoulReadSelectorV1::Current,
                            view: SubjectSoulReadViewV1::OperatorSafe,
                        },
                        &runtime_budget,
                    )
                    .map_err(SubjectSoulStoreFailure::into_store_error)?;
                let Some(head) = &current.head else {
                    continue;
                };
                if head.generation != generation {
                    continue;
                }
                let merged =
                    bm_core::memory::merge_subject_soul_source_lineage_v1(&owner, [&sources[..]])
                        .map_err(|e| invalid(e.to_string()))?;
                if operation_identity.operation_kind()
                    != MemoryMutationOperationKind::VisualMemoryWithdrawal
                    || operation_identity.actor_subject_id() != requester_subject_id
                    || !merged
                        .iter()
                        .any(|s| matches!(s, SubjectSoulSourceRefV1::Perception(_)))
                {
                    return Err(invalid("invalid visual withdrawal authority"));
                }
                let intent = SubjectSoulSourceWithdrawalIntentV1 {
                    operation_id: operation_identity.storage_key(),
                    actor_subject_id: requester_subject_id.to_owned(),
                    withdrawn_sources: merged,
                };
                let Some(soul_plan) = platform
                    .soul_store()
                    .plan_transcript_subject_soul_withdrawal(
                        &owner,
                        operation_identity.clone(),
                        transaction_id.clone(),
                        &intent,
                        plan.preconditions.clone(),
                        plan.mutations.clone(),
                        redacted_turns_u64,
                        now_secs,
                        &runtime_budget,
                    )
                    .map_err(SubjectSoulStoreFailure::into_store_error)?
                else {
                    continue;
                };
                if planned_soul.is_some() {
                    return Err(invalid(
                        "one Transcript withdrawal exceeds its single exact Soul owner transaction",
                    ));
                }
                planned_soul = Some(soul_plan);
            }
            if let Some(soul_plan) = planned_soul {
                let soul_plan = soul_plan
                    .with_external_receipt_intent_digest(intent_digest.clone())
                    .map_err(SubjectSoulStoreFailure::into_store_error)?;
                let outcome = platform
                    .with_scope(event_scope.clone())
                    .commit_subject_soul_mutation_governed(soul_plan, &runtime_budget)
                    .map_err(SubjectSoulStoreFailure::into_store_error)?;
                if outcome.learning_work_enqueued() {
                    self.notify_learning_wake_sinks();
                }
                return Ok(outcome.report.replayed);
            }
        }
        let owner_effect_digest =
            visual_owner_effect_digest(&transaction_id, true, redacted_turns_u64, None);
        let quota = runtime_budget
            .retention_quota_report()
            .mutation_operation_receipts;
        let mut gplan = GovernedMutationPlan::new(
            transaction_id.clone(),
            "visual_source_withdrawal",
            event_scope,
        );
        gplan.preconditions = plan.preconditions;
        gplan.mutations = plan.mutations;
        gplan.privilege = batch_privilege;
        gplan.runtime_budget = Some(runtime_budget);
        gplan.timestamp_unix_secs = Some(now_secs);
        gplan.idempotency_operation = Some(GovernedOperationSpec {
            identity: operation_identity,
            intent_digest,
            effect_plan_digest: None,
            transaction_id,
            effect: MemoryMutationEffect::Changed,
            committed_at_unix_secs: now_secs,
            business_result: Some(MemoryMutationBusinessResult::VisualWithdrawal {
                owner_effect_digest,
                deleted: true,
                redacted_turns: redacted_turns_u64,
            }),
            quota: Some(quota),
            max_receipts: None,
            changed_count_override: Some(1),
        });
        match platform.commit_governed_mutation_plan(gplan)? {
            GovernedCommitOutcome::Committed { batch_report, .. } => {
                if batch_report.learning_work_enqueued {
                    self.notify_learning_wake_sinks();
                }
                Ok(false)
            }
            GovernedCommitOutcome::Replayed { .. } => Ok(true),
        }
    }
}

#[cfg(test)]
#[test]
fn unsupported_profile_rejects_visual_withdrawal_before_any_episode_lookup() {
    let store =
        open_test_memory_store(crate::StoreBackendConfig::in_memory(test_host_profile()).unwrap())
            .unwrap();
    let mut policy = crate::MemoryCapabilityPolicy::strict_profile();
    policy.visual_perception_enabled = false;
    let runtime = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-default").unwrap())
        .scope(MemoryScope::new("local", "chat-a").unwrap())
        .capability_policy(policy)
        .store(store)
        .build()
        .unwrap();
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
    assert_eq!(
        err.class(),
        Some(bm_core::ErrorClass::CapabilityUnavailable),
        "{err}"
    );
    assert!(
        matches!(
            err,
            Error::CapabilityUnavailable {
                stage: "perception_runtime",
                capability: "visual_perception",
                reason: bm_core::CapabilityUnavailableReason::DisabledByPolicy,
            }
        ),
        "{err}"
    );
}
