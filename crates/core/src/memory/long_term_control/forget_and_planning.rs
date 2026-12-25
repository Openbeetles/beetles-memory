#![allow(unused_imports)]
use super::*;

pub(super) struct PlanningLongTermMemoryControlStore<'a> {
    pub(super) inner: &'a dyn LongTermMemoryControlReadStore,
    pub(super) revision_intents: Mutex<Vec<LongTermMemoryControlRevisionIntent>>,
    pub(super) tombstones: Mutex<BTreeMap<String, LongTermMemoryTombstone>>,
    pub(super) policies: Mutex<BTreeMap<String, Option<MemoryLongTermGovernancePolicy>>>,
    pub(super) audits: Mutex<Vec<LongTermMemoryControlAuditEvent>>,
    pub(super) writes: Mutex<Vec<LongTermMemoryControlWrite>>,
}

impl<'a> PlanningLongTermMemoryControlStore<'a> {
    pub(super) fn new(inner: &'a dyn LongTermMemoryControlReadStore) -> Self {
        Self {
            inner,
            revision_intents: Mutex::new(Vec::new()),
            tombstones: Mutex::new(BTreeMap::new()),
            policies: Mutex::new(BTreeMap::new()),
            audits: Mutex::new(Vec::new()),
            writes: Mutex::new(Vec::new()),
        }
    }

    pub(super) fn into_writes(self) -> Result<Vec<LongTermMemoryControlWrite>> {
        into_inner_planning(self.writes)
    }
}

impl LongTermMemoryControlReadStore for PlanningLongTermMemoryControlStore<'_> {
    fn list_long_term_control_revisions(
        &self,
        record_id: &str,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryControlRevision>> {
        let mut revisions = self
            .inner
            .list_long_term_control_revisions(record_id, limit)?;
        revisions.compact_sort_by_key(|revision| std::cmp::Reverse(revision.created_at));
        revisions.truncate(limit);
        Ok(revisions)
    }

    fn get_long_term_control_tombstone(
        &self,
        record_id: &str,
    ) -> Result<Option<LongTermMemoryTombstone>> {
        if let Some(tombstone) = lock_planning(&self.tombstones)?.get(record_id).cloned() {
            return Ok(Some(tombstone));
        }
        self.inner.get_long_term_control_tombstone(record_id)
    }

    fn list_long_term_control_tombstones(
        &self,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryTombstone>> {
        let mut tombstones = self
            .inner
            .list_long_term_control_tombstones(usize::MAX)?
            .into_iter()
            .map(|tombstone| (tombstone.record_id.clone(), tombstone))
            .collect_btree_map();
        tombstones.extend(lock_planning(&self.tombstones)?.clone());
        let mut tombstones = tombstones.into_values().collect::<Vec<_>>();
        tombstones.compact_sort_by_key(|tombstone| std::cmp::Reverse(tombstone.created_at));
        tombstones.truncate(limit);
        Ok(tombstones)
    }

    fn list_long_term_governance_policies(
        &self,
        limit: usize,
    ) -> Result<Vec<MemoryLongTermGovernancePolicy>> {
        let mut policies = self
            .inner
            .list_long_term_governance_policies(usize::MAX)?
            .into_iter()
            .map(|policy| (policy.policy_id.clone(), policy))
            .collect_btree_map();
        for (policy_id, policy) in lock_planning(&self.policies)?.iter() {
            match policy {
                Some(policy) => {
                    policies.insert(policy_id.clone(), policy.clone());
                }
                None => {
                    policies.remove(policy_id);
                }
            }
        }
        let mut policies = policies.into_values().collect::<Vec<_>>();
        policies.compact_sort_by_key(|policy| std::cmp::Reverse(policy.updated_at));
        policies.truncate(limit);
        Ok(policies)
    }

    fn list_long_term_control_audit(
        &self,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryControlAuditEvent>> {
        let mut audits = self.inner.list_long_term_control_audit(usize::MAX)?;
        audits.extend(lock_planning(&self.audits)?.clone());
        audits.compact_sort_by_key(|audit| std::cmp::Reverse(audit.created_at));
        audits.truncate(limit);
        Ok(audits)
    }
}

impl LongTermMemoryControlStore for PlanningLongTermMemoryControlStore<'_> {
    fn put_long_term_control_revision_intent(
        &self,
        revision: &LongTermMemoryControlRevisionIntent,
    ) -> Result<()> {
        lock_planning(&self.revision_intents)?.push(revision.clone());
        lock_planning(&self.writes)?.push(LongTermMemoryControlWrite::PutRevisionIntent(
            revision.clone(),
        ));
        Ok(())
    }

    fn put_long_term_control_tombstone(&self, tombstone: &LongTermMemoryTombstone) -> Result<()> {
        lock_planning(&self.tombstones)?.insert(tombstone.record_id.clone(), tombstone.clone());
        lock_planning(&self.writes)?
            .push(LongTermMemoryControlWrite::PutTombstone(tombstone.clone()));
        Ok(())
    }

    fn put_long_term_governance_policy(
        &self,
        policy: &MemoryLongTermGovernancePolicy,
    ) -> Result<()> {
        lock_planning(&self.policies)?.insert(policy.policy_id.clone(), Some(policy.clone()));
        lock_planning(&self.writes)?.push(LongTermMemoryControlWrite::PutGovernancePolicy(
            policy.clone(),
        ));
        Ok(())
    }

    fn delete_long_term_governance_policy(&self, policy_id: &str) -> Result<bool> {
        let existing = self
            .list_long_term_governance_policies(usize::MAX)?
            .into_iter()
            .find(|policy| policy.policy_id == policy_id);
        if let Some(existing) = existing {
            lock_planning(&self.policies)?.insert(policy_id.to_string(), None);
            lock_planning(&self.writes)?.push(LongTermMemoryControlWrite::DeleteGovernancePolicy {
                policy_id: policy_id.to_string(),
                factual_owner_id: required_policy_factual_owner(&existing.selector)?,
                policy_revision: existing.policy_revision,
            });
            return Ok(true);
        }
        Ok(false)
    }

    fn put_long_term_control_audit(&self, event: &LongTermMemoryControlAuditEvent) -> Result<()> {
        let mut event = event.clone();
        event.effects = control_effects_from_writes(&lock_planning(&self.writes)?)?;
        lock_planning(&self.audits)?.push(event.clone());
        lock_planning(&self.writes)?.push(LongTermMemoryControlWrite::AppendAudit(event));
        Ok(())
    }

    fn pending_long_term_control_revision_intents(
        &self,
        record_id: &str,
    ) -> Result<Vec<LongTermMemoryControlRevisionIntent>> {
        Ok(lock_planning(&self.revision_intents)?
            .iter()
            .filter(|intent| intent.transition.predecessor.owner_ref.owner_id == record_id)
            .cloned()
            .collect())
    }
}

pub fn list_long_term_memory_control_page(
    store: &dyn LongTermMemoryReadStore,
    control_store: &dyn LongTermMemoryControlReadStore,
    request: LongTermMemoryControlListRequest,
) -> Result<MemoryLongTermListReport> {
    let mut records = store.query_all(&request.query)?;
    retain_non_tombstoned(control_store, &mut records)?;
    let normalized_query = request.query.normalized();
    let rows = records
        .iter()
        .map(|entry| LongTermControlCatalogRow::from_matching_entry(entry, &normalized_query))
        .collect::<Result<Vec<_>>>()?;
    let plan = plan_long_term_memory_control_page(rows, &request)?;
    let mut by_id = records
        .into_iter()
        .map(|record| (record.id.clone(), record))
        .collect_btree_map();
    let page = plan
        .record_ids
        .iter()
        .map(|id| {
            by_id.remove(id).ok_or_else(|| {
                Error::config(
                    "long_term_control_cursor",
                    "planned catalog record is missing",
                )
            })
        })
        .collect::<Result<Vec<_>>>()?;
    finish_long_term_memory_control_page(request.view, plan, page)
}

pub fn plan_long_term_memory_control_page(
    mut rows: Vec<LongTermControlCatalogRow>,
    request: &LongTermMemoryControlListRequest,
) -> Result<LongTermControlPagePlan> {
    rows.compact_sort_by(|left, right| {
        right
            .exactness_priority
            .cmp(&left.exactness_priority)
            .then_with(|| right.confidence_rank.cmp(&left.confidence_rank))
            .then_with(|| right.observed_at.cmp(&left.observed_at))
            .then_with(|| right.updated_at.cmp(&left.updated_at))
            .then_with(|| right.created_at.cmp(&left.created_at))
            .then_with(|| left.id.cmp(&right.id))
    });
    if rows.iter().map(|row| &row.id).collect_btree_set().len() != rows.len() {
        return Err(Error::config(
            "long_term_control_cursor",
            "catalog contains duplicate record ids",
        ));
    }
    let total_visible = rows.len();
    let mut query_identity = request.query.normalized();
    query_identity.limit = 0;
    let snapshot_bytes = crate::compact_runtime::json::to_vec(&(
        "long_term_control_page_v2",
        query_identity,
        request.view,
        &rows,
    ))
    .map_err(|error| Error::config("long_term_control_cursor", error.to_string()))?;
    let snapshot = format!("{:x}", Sha256::digest(snapshot_bytes));
    let start = if let Some(cursor) = request.cursor.as_deref() {
        let (expected, anchor): (String, String) = crate::compact_runtime::json::from_str(cursor)
            .map_err(|_| {
            Error::invalid_input("long_term_control_cursor", "invalid catalog cursor")
        })?;
        if expected != snapshot {
            return Err(Error::conflict(
                "long_term_control_cursor",
                "catalog changed; restart pagination",
            ));
        }
        rows.iter()
            .position(|entry| entry.id == anchor)
            .map(|index| index + 1)
            .ok_or_else(|| {
                Error::invalid_input("long_term_control_cursor", "unknown catalog anchor")
            })?
    } else {
        0
    };
    let limit = request
        .limit
        .clamp(1, super::super::MAX_LONG_TERM_MEMORY_ITEMS);
    let end = start.saturating_add(limit).min(total_visible);
    let next_cursor = if end < total_visible {
        Some(
            crate::compact_runtime::json::to_string(&(snapshot, &rows[end - 1].id))
                .map_err(|error| Error::config("long_term_control_cursor", error.to_string()))?,
        )
    } else {
        None
    };
    let record_ids = rows
        .into_iter()
        .skip(start)
        .take(limit)
        .map(|row| row.id)
        .collect();
    Ok(LongTermControlPagePlan {
        record_ids,
        next_cursor,
        total_visible,
    })
}

pub fn finish_long_term_memory_control_page(
    view: MemoryLongTermControlView,
    plan: LongTermControlPagePlan,
    page: Vec<LongTermMemoryEntry>,
) -> Result<MemoryLongTermListReport> {
    if page.len() != plan.record_ids.len()
        || page
            .iter()
            .zip(&plan.record_ids)
            .any(|(record, id)| record.id != *id)
    {
        return Err(Error::config(
            "long_term_control_cursor",
            "materialized page differs from the planned catalog",
        ));
    }
    let records = page
        .into_iter()
        .map(|record| record_report(record, view))
        .collect::<Result<Vec<_>>>()?;
    Ok(MemoryLongTermListReport {
        records,
        next_cursor: plan.next_cursor,
        total_visible: plan.total_visible,
        view,
    })
}

pub fn get_long_term_memory_control_detail(
    store: &dyn LongTermMemoryReadStore,
    control_store: &dyn LongTermMemoryControlReadStore,
    request: LongTermMemoryControlDetailRequest,
) -> Result<MemoryLongTermDetailReport> {
    let requested_record_id = match &request.target {
        MemoryLongTermTarget::RecordId(record_id) => Some(record_id.clone()),
        _ => None,
    };
    let resolved = resolve_target(store, control_store, &request.target, false)?;
    let raw_record = resolved.records.first().cloned();
    let record_id = raw_record
        .as_ref()
        .map(|entry| entry.id.clone())
        .or(requested_record_id);
    let revisions = match record_id.as_deref() {
        Some(record_id) => control_store.list_long_term_control_revisions(record_id, 64)?,
        None => Vec::new(),
    };
    let tombstone = match record_id.as_deref() {
        Some(record_id) => control_store.get_long_term_control_tombstone(record_id)?,
        None => None,
    };
    let transcript_refs = raw_record
        .as_ref()
        .map(extract_transcript_refs)
        .unwrap_or_default();
    let record = raw_record.map(|record| long_term_record_for_view(record, request.view));
    Ok(MemoryLongTermDetailReport {
        record,
        revisions,
        tombstone,
        transcript_refs,
        view: request.view,
    })
}

pub fn plan_long_term_memory_control_mutation(
    store: &dyn LongTermMemoryReadStore,
    control_store: &dyn LongTermMemoryControlReadStore,
    request: LongTermMemoryControlMutationRequest,
) -> Result<LongTermMemoryControlMutationPlan> {
    let planning_store = PlanningLongTermMemoryStore::new(store);
    let planning_control_store = PlanningLongTermMemoryControlStore::new(control_store);
    let report = plan_long_term_memory_control_mutation_with_sinks(
        &planning_store,
        &planning_control_store,
        request,
    )?;
    Ok(LongTermMemoryControlMutationPlan {
        report,
        owner_writes: planning_store.into_writes()?,
        control_writes: planning_control_store.into_writes()?,
    })
}

#[cfg(any(test, feature = "nonproduction-replay-harness"))]
pub(crate) fn apply_long_term_memory_control_mutation(
    store: &dyn LongTermMemoryStore,
    control_store: &dyn LongTermMemoryControlStore,
    request: LongTermMemoryControlMutationRequest,
) -> Result<MemoryLongTermMutationReport> {
    plan_long_term_memory_control_mutation_with_sinks(store, control_store, request)
}

pub(super) fn plan_long_term_memory_control_mutation_with_sinks(
    store: &dyn LongTermMemoryStore,
    control_store: &dyn LongTermMemoryControlStore,
    request: LongTermMemoryControlMutationRequest,
) -> Result<MemoryLongTermMutationReport> {
    validate_factual_owner_scope(&request)?;
    let operation_label = mutation_label(&request.operation);
    match &request.operation {
        MemoryLongTermMutation::Correct {
            target,
            replacement,
        } => apply_correct(store, control_store, &request, target, replacement),
        MemoryLongTermMutation::Supersede {
            target,
            replacement,
        } => apply_supersede(store, control_store, &request, target, replacement),
        MemoryLongTermMutation::Invalidate { contract } => {
            apply_invalidate(store, control_store, &request, contract)
        }
        MemoryLongTermMutation::Delete { target } => {
            apply_delete(store, control_store, &request, target, operation_label)
        }
        MemoryLongTermMutation::ForgetByQuery {
            selector,
            confirmation_token,
        } => apply_forget_by_query(
            store,
            control_store,
            &request,
            selector,
            confirmation_token.as_deref(),
        ),
        MemoryLongTermMutation::MarkStale { target, stale_hint } => {
            apply_mark_stale(store, control_store, &request, target, *stale_hint)
        }
        MemoryLongTermMutation::ChangeScope {
            target,
            source_scope,
            subject_visibility,
        } => apply_change_scope(
            store,
            control_store,
            &request,
            target,
            *source_scope,
            subject_visibility.clone(),
        ),
        MemoryLongTermMutation::ChangePrivacy { target, privacy } => {
            apply_change_privacy(store, control_store, &request, target, *privacy)
        }
    }
}

pub fn plan_long_term_memory_governance_policy_mutation(
    control_store: &dyn LongTermMemoryControlReadStore,
    operation: MemoryGovernancePolicyMutation,
    identity: &super::super::MemoryMutationOperationIdentity,
    reason: String,
    dry_run: bool,
    now_secs: u64,
) -> Result<LongTermMemoryGovernancePolicyMutationPlan> {
    let planning_control_store = PlanningLongTermMemoryControlStore::new(control_store);
    let report = plan_long_term_memory_governance_policy_mutation_with_sink(
        &planning_control_store,
        operation,
        identity,
        reason,
        dry_run,
        now_secs,
    )?;
    Ok(LongTermMemoryGovernancePolicyMutationPlan {
        report,
        control_writes: planning_control_store.into_writes()?,
    })
}

#[cfg(any(test, feature = "nonproduction-replay-harness"))]
pub(crate) fn apply_long_term_memory_governance_policy_mutation(
    control_store: &dyn LongTermMemoryControlStore,
    operation: MemoryGovernancePolicyMutation,
    identity: &super::super::MemoryMutationOperationIdentity,
    reason: String,
    dry_run: bool,
    now_secs: u64,
) -> Result<MemoryGovernancePolicyMutationReport> {
    plan_long_term_memory_governance_policy_mutation_with_sink(
        control_store,
        operation,
        identity,
        reason,
        dry_run,
        now_secs,
    )
}

pub(super) fn plan_long_term_memory_governance_policy_mutation_with_sink(
    control_store: &dyn LongTermMemoryControlStore,
    operation: MemoryGovernancePolicyMutation,
    identity: &super::super::MemoryMutationOperationIdentity,
    reason: String,
    dry_run: bool,
    now_secs: u64,
) -> Result<MemoryGovernancePolicyMutationReport> {
    identity.validate_contract()?;
    if identity.operation_kind()
        != (super::super::MemoryMutationOperationKind::LongTermControl {
            operation: operation.control_operation(),
        })
    {
        return Err(Error::invalid_input(
            "long_term_policy_identity",
            "operation kind mismatch",
        ));
    }
    if reason.trim().is_empty() || reason != reason.trim() || now_secs == 0 {
        return Err(Error::invalid_input(
            "long_term_policy",
            "canonical reason and time required",
        ));
    }
    if let MemoryGovernancePolicyMutation::Suppress { selector, .. }
    | MemoryGovernancePolicyMutation::Pause { selector, .. } = &operation
    {
        let space = required_policy_memory_space(selector)?;
        required_policy_factual_owner(selector)?;
        if space != identity.memory_space_id()
            || selector.subject_id.as_deref() != Some(identity.mounted_subject_id())
            || [&selector.topic_pattern, &selector.source_chat_id]
                .into_iter()
                .flatten()
                .any(|value| value.is_empty() || value != value.trim())
        {
            return Err(Error::invalid_input(
                "long_term_policy_scope",
                "policy scope must match operation authority",
            ));
        }
    }
    match operation {
        MemoryGovernancePolicyMutation::Suppress { selector, duration } => {
            let memory_space_id = required_policy_memory_space(&selector)?;
            let matching = control_store
                .list_long_term_governance_policies(usize::MAX)?
                .into_iter()
                .filter(|policy| {
                    policy.kind == "suppress"
                        && policy.selector == selector
                        && policy.duration.as_ref() == Some(&duration)
                })
                .collect::<Vec<_>>();
            if matching.len() > 1 {
                return Err(Error::config(
                    "long_term_policy_closure",
                    "duplicate active policy identity",
                ));
            }
            let previous = matching.into_iter().next();
            let policy_id = previous
                .as_ref()
                .map(|policy| policy.policy_id.clone())
                .unwrap_or_else(|| format!("ltmp-{}", identity.storage_key()));
            let policy = MemoryLongTermGovernancePolicy {
                schema_version: LONG_TERM_CONTROL_SCHEMA_VERSION,
                policy_revision: previous
                    .as_ref()
                    .map(|policy| policy.policy_revision.saturating_add(1).max(1))
                    .unwrap_or(1),
                memory_space_id,
                policy_id: policy_id.clone(),
                kind: "suppress".to_string(),
                selector,
                duration: Some(duration),
                expires_at: None,
                reason: reason.clone(),
                created_at: previous
                    .as_ref()
                    .map(|policy| policy.created_at)
                    .unwrap_or(now_secs),
                updated_at: previous
                    .as_ref()
                    .map_or(now_secs, |policy| now_secs.max(policy.updated_at)),
            };
            policy.validate_contract()?;
            if !dry_run {
                control_store.put_long_term_governance_policy(&policy)?;
            }
            let audit_event_id = write_policy_audit(
                control_store,
                "policy.suppress",
                std::slice::from_ref(&policy),
                false,
                &reason,
                now_secs,
                dry_run,
            )?;
            Ok(MemoryGovernancePolicyMutationReport {
                accepted: !dry_run,
                dry_run,
                operation: "policy.suppress",
                policy_id: Some(policy_id),
                affected_future_writes: "suppressed".to_string(),
                policy_decision: MemoryLongTermControlDecision {
                    accepted: !dry_run,
                    reason: "suppression_policy_registered".to_string(),
                    confirmation_token: None,
                },
                audit_event_id,
                reason,
            })
        }
        MemoryGovernancePolicyMutation::Pause {
            selector,
            expires_at,
        } => {
            let memory_space_id = required_policy_memory_space(&selector)?;
            let matching = control_store
                .list_long_term_governance_policies(usize::MAX)?
                .into_iter()
                .filter(|policy| {
                    policy.kind == "pause"
                        && policy.selector == selector
                        && policy.expires_at == expires_at
                })
                .collect::<Vec<_>>();
            if matching.len() > 1 {
                return Err(Error::config(
                    "long_term_policy_closure",
                    "duplicate active policy identity",
                ));
            }
            let previous = matching.into_iter().next();
            let policy_id = previous
                .as_ref()
                .map(|policy| policy.policy_id.clone())
                .unwrap_or_else(|| format!("ltmp-{}", identity.storage_key()));
            let policy = MemoryLongTermGovernancePolicy {
                schema_version: LONG_TERM_CONTROL_SCHEMA_VERSION,
                policy_revision: previous
                    .as_ref()
                    .map(|policy| policy.policy_revision.saturating_add(1).max(1))
                    .unwrap_or(1),
                memory_space_id,
                policy_id: policy_id.clone(),
                kind: "pause".to_string(),
                selector,
                duration: None,
                expires_at,
                reason: reason.clone(),
                created_at: previous
                    .as_ref()
                    .map(|policy| policy.created_at)
                    .unwrap_or(now_secs),
                updated_at: previous
                    .as_ref()
                    .map_or(now_secs, |policy| now_secs.max(policy.updated_at)),
            };
            policy.validate_contract()?;
            if !dry_run {
                control_store.put_long_term_governance_policy(&policy)?;
            }
            let audit_event_id = write_policy_audit(
                control_store,
                "policy.pause",
                std::slice::from_ref(&policy),
                false,
                &reason,
                now_secs,
                dry_run,
            )?;
            Ok(MemoryGovernancePolicyMutationReport {
                accepted: !dry_run,
                dry_run,
                operation: "policy.pause",
                policy_id: Some(policy_id),
                affected_future_writes: "paused".to_string(),
                policy_decision: MemoryLongTermControlDecision {
                    accepted: !dry_run,
                    reason: "pause_policy_registered".to_string(),
                    confirmation_token: None,
                },
                audit_event_id,
                reason,
            })
        }
        MemoryGovernancePolicyMutation::Resume { target } => remove_exact_policy(
            control_store,
            target,
            identity,
            LongTermControlOperation::PolicyResume,
            reason,
            dry_run,
            now_secs,
        ),
        MemoryGovernancePolicyMutation::RemoveSuppression { target } => remove_exact_policy(
            control_store,
            target,
            identity,
            LongTermControlOperation::PolicyRemoveSuppression,
            reason,
            dry_run,
            now_secs,
        ),
    }
}

pub(super) fn remove_exact_policy(
    control_store: &dyn LongTermMemoryControlStore,
    target: MemoryGovernancePolicyRef,
    identity: &super::super::MemoryMutationOperationIdentity,
    operation: LongTermControlOperation,
    reason: String,
    dry_run: bool,
    now_secs: u64,
) -> Result<MemoryGovernancePolicyMutationReport> {
    let policy_kind = match operation {
        LongTermControlOperation::PolicyResume => "pause",
        LongTermControlOperation::PolicyRemoveSuppression => "suppress",
        _ => {
            return Err(Error::config(
                "long_term_policy_operation",
                "policy removal requires a removal operation",
            ))
        }
    };
    let operation = operation.as_str();
    let policies = control_store.list_long_term_governance_policies(usize::MAX)?;
    let matched = policies
        .into_iter()
        .filter(|policy| {
            policy.policy_id == target.policy_id
                && policy.kind == policy_kind
                && policy.policy_revision == target.policy_revision
                && policy.memory_space_id == identity.memory_space_id()
                && policy.selector.subject_id.as_deref() == Some(identity.mounted_subject_id())
        })
        .collect::<Vec<_>>();
    if matched.len() != 1 || target.policy_revision == 0 {
        return Err(Error::conflict(
            "long_term_policy_revision",
            "policy reference is missing or changed",
        ));
    }
    if !dry_run {
        for policy in &matched {
            control_store.delete_long_term_governance_policy(&policy.policy_id)?;
        }
    }
    let policy_id = matched.first().map(|policy| policy.policy_id.clone());
    let audit_event_id = if matched.is_empty() {
        None
    } else {
        write_policy_audit(
            control_store,
            operation,
            &matched,
            true,
            &reason,
            now_secs,
            dry_run,
        )?
    };
    Ok(MemoryGovernancePolicyMutationReport {
        accepted: !dry_run,
        dry_run,
        operation,
        policy_id,
        affected_future_writes: "policy_removed".to_string(),
        policy_decision: MemoryLongTermControlDecision {
            accepted: !dry_run,
            reason: format!("matched_policy_count={}", matched.len()),
            confirmation_token: None,
        },
        audit_event_id,
        reason,
    })
}

pub(super) fn apply_correct(
    store: &dyn LongTermMemoryStore,
    control_store: &dyn LongTermMemoryControlStore,
    request: &LongTermMemoryControlMutationRequest,
    target: &MemoryLongTermTarget,
    replacement: &LongTermMemoryDraft,
) -> Result<MemoryLongTermMutationReport> {
    let memory_space_id = request.memory_space_id.as_deref().ok_or_else(|| {
        Error::config(
            "long_term_correction_transition",
            "Correct requires an explicit memory space",
        )
    })?;
    let actor_subject_id = request.actor_subject_id.as_deref().ok_or_else(|| {
        Error::config(
            "long_term_correction_transition",
            "Correct requires an explicit scoped actor",
        )
    })?;
    if memory_space_id.trim().is_empty()
        || memory_space_id != memory_space_id.trim()
        || request.factual_owner_id != memory_space_id
        || actor_subject_id.trim().is_empty()
        || actor_subject_id != actor_subject_id.trim()
        || request.now_secs == 0
    {
        return Err(Error::config(
            "long_term_correction_transition",
            "Correct scope, actor, and transition time must be canonical",
        ));
    }
    let resolved = resolve_target(store, control_store, target, false)?;
    let Some(previous) = resolved.records.first().cloned() else {
        return Ok(rejected_report(
            "correct",
            request,
            resolved.report,
            "target_not_found",
            None,
        ));
    };
    let Some(replacement_id) = replacement.stable_id() else {
        return Err(Error::config(
            "long_term_control_correct",
            "replacement has no stable id",
        ));
    };
    if replacement_id != previous.id {
        return Ok(rejected_report(
            "correct",
            request,
            resolved.report,
            "correct_requires_same_record_lineage_use_supersede",
            None,
        ));
    }
    if replacement.privacy != previous.privacy {
        return Ok(rejected_report(
            "correct",
            request,
            resolved.report,
            "privacy_transition_requires_change_privacy",
            None,
        ));
    }
    let previous_digest = digest_entry(&previous)?;
    let mutation = LongTermMemoryOwnerMutation::Correct(Box::new(replacement.clone()));
    let plan = plan_or_apply_owner_mutation(
        store,
        &previous,
        &mutation,
        request.now_secs,
        request.dry_run,
    )?;
    let updated = match plan {
        LongTermMemoryEntryPlan::Updated(entry) => entry,
        LongTermMemoryEntryPlan::Noop => {
            return Ok(accepted_record_report(
                "correct",
                request,
                resolved,
                Vec::new(),
                Vec::new(),
                None,
                MemoryProjectionImpactReport {
                    affected_record_ids: Vec::new(),
                    subject_visibility: Some(previous.subject_visibility.clone()),
                    recall_projection_must_refresh: false,
                    notes: vec!["noop".to_string()],
                },
            ))
        }
        LongTermMemoryEntryPlan::Rejected(reason) => {
            return Ok(rejected_report(
                "correct",
                request,
                resolved.report,
                format!("owner_mutation_rejected:{reason:?}"),
                None,
            ))
        }
        LongTermMemoryEntryPlan::Created(_) => {
            return Err(Error::config(
                "long_term_control_correct",
                "owner mutation unexpectedly created a record",
            ))
        }
    };
    let new_digest = digest_entry(&updated)?;
    if !request.dry_run {
        let revision = control_revision_intent_for(
            LongTermControlOperation::Correct,
            &previous,
            Some(&updated),
            request,
            replacement.governed_evidence_refs.clone(),
        )?;
        control_store.put_long_term_control_revision_intent(&revision)?;
    }
    let audit_event_id = write_record_audit(
        control_store,
        "correct",
        std::slice::from_ref(&previous.id),
        std::slice::from_ref(&updated),
        request,
        request.dry_run,
    )?;
    Ok(accepted_record_report(
        "correct",
        request,
        resolved,
        vec![MemoryLongTermAffectedRecord {
            record_id: previous.id.clone(),
            operation: "correct".to_string(),
            previous_owner_revision: previous.owner_revision,
            new_owner_revision: Some(updated.owner_revision),
            previous_source_revision: previous.source_revision,
            new_source_revision: updated.source_revision,
            previous_digest,
            new_digest: Some(new_digest),
        }],
        Vec::new(),
        audit_event_id,
        MemoryProjectionImpactReport {
            affected_record_ids: vec![previous.id.clone()],
            subject_visibility: Some(updated.subject_visibility.clone()),
            recall_projection_must_refresh: true,
            notes: Vec::new(),
        },
    ))
}

pub(super) fn apply_supersede(
    store: &dyn LongTermMemoryStore,
    control_store: &dyn LongTermMemoryControlStore,
    request: &LongTermMemoryControlMutationRequest,
    target: &MemoryLongTermTarget,
    replacement: &LongTermMemoryDraft,
) -> Result<MemoryLongTermMutationReport> {
    let resolved = resolve_target(store, control_store, target, false)?;
    let Some(previous) = resolved.records.first().cloned() else {
        return Ok(rejected_report(
            "supersede",
            request,
            resolved.report,
            "target_not_found",
            None,
        ));
    };
    if replacement.subject_visibility.private_scope() != previous.subject_visibility.private_scope()
    {
        return Ok(rejected_report(
            "supersede",
            request,
            resolved.report,
            "private_partition_mismatch",
            None,
        ));
    }
    let Some(new_id) = replacement.stable_id() else {
        return Err(Error::config(
            "long_term_control_supersede",
            "replacement has no stable id",
        ));
    };
    if new_id == previous.id {
        return Ok(rejected_report(
            "supersede",
            request,
            resolved.report,
            "supersede_requires_new_record_lineage_use_correct",
            None,
        ));
    }
    if store.get(&new_id)?.is_some() {
        return Ok(rejected_report(
            "supersede",
            request,
            resolved.report,
            "replacement_owner_already_exists",
            None,
        ));
    }
    // HostUi strips source_chat_id. A successor may inherit the exact chat
    // from its authorized predecessor, never infer a broader default scope.
    let mut bound;
    let replacement = if previous.source_scope == LongTermMemorySourceScope::Chat
        && (replacement.source_scope.is_none() || replacement.source_chat_id.is_none())
    {
        bound = replacement.clone();
        bound.source_scope.get_or_insert(previous.source_scope);
        if bound.source_chat_id.is_none() {
            bound.source_chat_id.clone_from(&previous.source_chat_id);
        }
        &bound
    } else {
        replacement
    };
    let replacement_plan = plan_long_term_memory_upsert(None, replacement, request.now_secs, None);
    let mut replacement_entry = match replacement_plan {
        LongTermMemoryEntryPlan::Created(entry) => entry,
        LongTermMemoryEntryPlan::Rejected(reason) => {
            return Ok(rejected_report(
                "supersede",
                request,
                resolved.report,
                format!("replacement_rejected:{reason:?}"),
                None,
            ))
        }
        LongTermMemoryEntryPlan::Updated(_) | LongTermMemoryEntryPlan::Noop => {
            return Err(Error::config(
                "long_term_control_supersede",
                "absent replacement owner did not produce an exact creation",
            ))
        }
    };
    let Some(intersection) = previous
        .subject_visibility
        .intersection(&replacement_entry.subject_visibility)
    else {
        return Ok(rejected_report(
            "supersede",
            request,
            resolved.report,
            "disjoint_subject_visibility",
            None,
        ));
    };
    if !replacement_entry
        .source_scope
        .preserves_scope(replacement_entry.source_chat_id.as_deref(), &previous)
    {
        return Ok(rejected_report(
            "supersede",
            request,
            resolved.report,
            "source_scope_expansion",
            None,
        ));
    }
    replacement_entry.subject_visibility = intersection;
    replacement_entry.provenance = previous.provenance;
    replacement_entry.last_confirmed_at = None;
    let previous_digest = digest_entry(&previous)?;
    let new_digest = digest_entry(&replacement_entry)?;
    let tombstone = tombstone_for(&previous, LongTermControlOperation::Supersede, request)?;
    if !request.dry_run {
        control_store.put_long_term_control_tombstone(&tombstone)?;
        store.delete(&previous.id)?;
        store.create_exact_owner(&replacement_entry)?;
        let revision = control_revision_intent_for(
            LongTermControlOperation::Supersede,
            &previous,
            Some(&replacement_entry),
            request,
            replacement.governed_evidence_refs.clone(),
        )?;
        control_store.put_long_term_control_revision_intent(&revision)?;
    }
    let audit_event_id = write_record_audit(
        control_store,
        "supersede",
        &[previous.id.clone(), new_id.clone()],
        &[previous.clone(), replacement_entry.clone()],
        request,
        request.dry_run,
    )?;
    Ok(accepted_record_report(
        "supersede",
        request,
        resolved,
        vec![MemoryLongTermAffectedRecord {
            record_id: previous.id.clone(),
            operation: "supersede".to_string(),
            previous_owner_revision: previous.owner_revision,
            new_owner_revision: None,
            previous_source_revision: previous.source_revision,
            new_source_revision: None,
            previous_digest,
            new_digest: Some(new_digest),
        }],
        vec![MemoryLongTermTombstoneRef {
            record_id: previous.id.clone(),
            tombstone_id: tombstone.tombstone_id,
            operation: LongTermControlOperation::Supersede,
            last_owner_revision: previous.owner_revision,
            last_source_revision: previous.source_revision,
        }],
        audit_event_id,
        MemoryProjectionImpactReport {
            affected_record_ids: vec![previous.id.clone(), new_id],
            subject_visibility: Some(replacement_entry.subject_visibility.clone()),
            recall_projection_must_refresh: true,
            notes: Vec::new(),
        },
    ))
}

pub(super) fn apply_invalidate(
    store: &dyn LongTermMemoryStore,
    control_store: &dyn LongTermMemoryControlStore,
    request: &LongTermMemoryControlMutationRequest,
    contract: &LongTermInvalidationContract,
) -> Result<MemoryLongTermMutationReport> {
    let validation = contract.validate_contract();
    if !validation.accepted {
        return Err(Error::config(
            "long_term_control_invalidation",
            format!("invalidation contract rejected: {:?}", validation.failures),
        ));
    }
    if request.reason != contract.audit_reason
        || request.actor_subject_id.as_deref() != Some(contract.actor_subject_id.as_str())
    {
        return Err(Error::config(
            "long_term_control_invalidation",
            "request reason and actor must exactly match the typed invalidation contract",
        ));
    }
    let resolved = resolve_target(store, control_store, &contract.target, false)?;
    let Some(previous) = resolved.records.first().cloned() else {
        return Ok(rejected_report(
            "invalidate",
            request,
            resolved.report,
            "target_not_found",
            None,
        ));
    };
    let previous_digest = digest_entry(&previous)?;
    if !request.dry_run {
        let memory_space_id = request.memory_space_id.clone().ok_or_else(|| {
            Error::config(
                "long_term_control_memory_space_required",
                "invalidation requires an explicit memory_space_id",
            )
        })?;
        let revision = LongTermMemoryControlRevisionIntent::for_invalidation(
            stable_invalidation_revision_id(
                LongTermControlOperation::Invalidate.as_str(),
                &previous.id,
                previous.owner_revision,
                request.now_secs,
            ),
            &previous,
            contract.reason_code,
            contract.audit_reason.clone(),
            request.factual_owner_id.clone(),
            contract.actor_subject_id.clone(),
            memory_space_id,
            request.now_secs,
            contract.governed_evidence_refs.clone(),
        )?;
        control_store.put_long_term_control_revision_intent(&revision)?;
    }
    let audit_event_id = write_record_audit(
        control_store,
        "invalidate",
        std::slice::from_ref(&previous.id),
        std::slice::from_ref(&previous),
        request,
        request.dry_run,
    )?;
    Ok(accepted_record_report(
        "invalidate",
        request,
        resolved,
        vec![MemoryLongTermAffectedRecord {
            record_id: previous.id.clone(),
            operation: "invalidate".to_string(),
            previous_owner_revision: previous.owner_revision,
            new_owner_revision: None,
            previous_source_revision: previous.source_revision,
            new_source_revision: None,
            previous_digest,
            new_digest: None,
        }],
        Vec::new(),
        audit_event_id,
        MemoryProjectionImpactReport {
            affected_record_ids: vec![previous.id],
            subject_visibility: Some(previous.subject_visibility.clone()),
            recall_projection_must_refresh: true,
            notes: vec!["retained_operator_only".to_string()],
        },
    ))
}

pub(super) fn apply_delete(
    store: &dyn LongTermMemoryStore,
    control_store: &dyn LongTermMemoryControlStore,
    request: &LongTermMemoryControlMutationRequest,
    target: &MemoryLongTermTarget,
    operation_label: &'static str,
) -> Result<MemoryLongTermMutationReport> {
    let resolved = resolve_target(store, control_store, target, false)?;
    let Some(previous) = resolved.records.first().cloned() else {
        return Ok(rejected_report(
            operation_label,
            request,
            resolved.report,
            "target_not_found",
            None,
        ));
    };
    let previous_digest = digest_entry(&previous)?;
    let operation = LongTermControlOperation::from_label(operation_label).ok_or_else(|| {
        Error::config(
            "long_term_control_revision_intent",
            format!("unknown terminal operation {operation_label}"),
        )
    })?;
    let tombstone = tombstone_for(&previous, operation, request)?;
    if !request.dry_run {
        let revision =
            control_revision_intent_for(operation, &previous, None, request, Vec::new())?;
        control_store.put_long_term_control_revision_intent(&revision)?;
        control_store.put_long_term_control_tombstone(&tombstone)?;
        store.delete(&previous.id)?;
    }
    let audit_event_id = write_record_audit(
        control_store,
        operation_label,
        std::slice::from_ref(&previous.id),
        std::slice::from_ref(&previous),
        request,
        request.dry_run,
    )?;
    Ok(accepted_record_report(
        operation_label,
        request,
        resolved,
        vec![MemoryLongTermAffectedRecord {
            record_id: previous.id.clone(),
            operation: operation_label.to_string(),
            previous_owner_revision: previous.owner_revision,
            new_owner_revision: None,
            previous_source_revision: previous.source_revision,
            new_source_revision: None,
            previous_digest,
            new_digest: None,
        }],
        vec![MemoryLongTermTombstoneRef {
            record_id: previous.id.clone(),
            tombstone_id: tombstone.tombstone_id,
            operation,
            last_owner_revision: previous.owner_revision,
            last_source_revision: previous.source_revision,
        }],
        audit_event_id,
        MemoryProjectionImpactReport {
            affected_record_ids: vec![previous.id.clone()],
            subject_visibility: Some(previous.subject_visibility.clone()),
            recall_projection_must_refresh: true,
            notes: Vec::new(),
        },
    ))
}

pub(super) fn apply_forget_by_query(
    store: &dyn LongTermMemoryStore,
    control_store: &dyn LongTermMemoryControlStore,
    request: &LongTermMemoryControlMutationRequest,
    selector: &MemoryLongTermSelector,
    confirmation_token: Option<&str>,
) -> Result<MemoryLongTermMutationReport> {
    // Forget is a terminal owner-control operation, not a recall query. A memory
    // becoming stale must never make it escape a user-requested bulk forget.
    let mut governed_selector = selector.clone();
    governed_selector.query.include_stale = true;
    let target = MemoryLongTermTarget::Query(governed_selector.clone());
    let resolved = resolve_target(store, control_store, &target, true)?;
    let required_token = confirmation_token_for(&governed_selector, &resolved.record_ids);
    if request.dry_run {
        return Ok(rejected_report(
            "forget_by_query",
            request,
            resolved.report,
            "preview_only_confirmation_required",
            Some(required_token),
        ));
    }
    if confirmation_token != Some(required_token.as_str()) {
        return Ok(rejected_report(
            "forget_by_query",
            request,
            resolved.report,
            "confirmation_required",
            Some(required_token),
        ));
    }
    let mut affected = Vec::new();
    let mut tombstones = Vec::new();
    for previous in &resolved.records {
        let previous_digest = digest_entry(previous)?;
        let tombstone = tombstone_for(previous, LongTermControlOperation::ForgetByQuery, request)?;
        let revision = control_revision_intent_for(
            LongTermControlOperation::ForgetByQuery,
            previous,
            None,
            request,
            Vec::new(),
        )?;
        control_store.put_long_term_control_revision_intent(&revision)?;
        control_store.put_long_term_control_tombstone(&tombstone)?;
        store.delete(&previous.id)?;
        affected.push(MemoryLongTermAffectedRecord {
            record_id: previous.id.clone(),
            operation: "forget_by_query".to_string(),
            previous_owner_revision: previous.owner_revision,
            new_owner_revision: None,
            previous_source_revision: previous.source_revision,
            new_source_revision: None,
            previous_digest,
            new_digest: None,
        });
        tombstones.push(MemoryLongTermTombstoneRef {
            record_id: previous.id.clone(),
            tombstone_id: tombstone.tombstone_id,
            operation: LongTermControlOperation::ForgetByQuery,
            last_owner_revision: previous.owner_revision,
            last_source_revision: previous.source_revision,
        });
    }
    let audit_event_id = write_record_audit(
        control_store,
        "forget_by_query",
        &resolved.record_ids,
        &resolved.records,
        request,
        false,
    )?;
    let common_visibility = resolved
        .records
        .first()
        .map(|first| &first.subject_visibility)
        .filter(|policy| {
            resolved
                .records
                .iter()
                .all(|entry| &entry.subject_visibility == *policy)
        })
        .cloned();
    Ok(accepted_record_report(
        "forget_by_query",
        request,
        resolved,
        affected,
        tombstones,
        audit_event_id,
        MemoryProjectionImpactReport {
            affected_record_ids: Vec::new(),
            subject_visibility: common_visibility,
            recall_projection_must_refresh: true,
            notes: Vec::new(),
        },
    ))
}

pub(super) fn apply_mark_stale(
    store: &dyn LongTermMemoryStore,
    control_store: &dyn LongTermMemoryControlStore,
    request: &LongTermMemoryControlMutationRequest,
    target: &MemoryLongTermTarget,
    stale_hint: LongTermMemoryStaleHint,
) -> Result<MemoryLongTermMutationReport> {
    let resolved = resolve_target(store, control_store, target, false)?;
    let Some(previous) = resolved.records.first().cloned() else {
        return Ok(rejected_report(
            "mark_stale",
            request,
            resolved.report,
            "target_not_found",
            None,
        ));
    };
    apply_owner_field_mutation(
        "mark_stale",
        store,
        control_store,
        request,
        resolved,
        previous,
        LongTermMemoryOwnerMutation::MarkStale(stale_hint),
        Vec::new(),
    )
}

pub(super) fn apply_change_scope(
    store: &dyn LongTermMemoryStore,
    control_store: &dyn LongTermMemoryControlStore,
    request: &LongTermMemoryControlMutationRequest,
    target: &MemoryLongTermTarget,
    source_scope: LongTermMemorySourceScope,
    subject_visibility: MemorySubjectVisibilityPolicy,
) -> Result<MemoryLongTermMutationReport> {
    let resolved = resolve_target(store, control_store, target, false)?;
    let Some(previous) = resolved.records.first().cloned() else {
        return Ok(rejected_report(
            "change_scope",
            request,
            resolved.report,
            "target_not_found",
            None,
        ));
    };
    if subject_visibility.validate_canonical().is_err() {
        return Ok(rejected_report(
            "change_scope",
            request,
            resolved.report,
            "subject_visibility_policy_invalid",
            None,
        ));
    }
    apply_owner_field_mutation(
        "change_scope",
        store,
        control_store,
        request,
        resolved,
        previous,
        LongTermMemoryOwnerMutation::ChangeScope {
            source_scope,
            subject_visibility,
        },
        Vec::new(),
    )
}

pub(super) fn apply_change_privacy(
    store: &dyn LongTermMemoryStore,
    control_store: &dyn LongTermMemoryControlStore,
    request: &LongTermMemoryControlMutationRequest,
    target: &MemoryLongTermTarget,
    privacy: MemoryPrivacyClass,
) -> Result<MemoryLongTermMutationReport> {
    let resolved = resolve_target(store, control_store, target, false)?;
    let Some(previous) = resolved.records.first().cloned() else {
        return Ok(rejected_report(
            "change_privacy",
            request,
            resolved.report,
            "target_not_found",
            None,
        ));
    };
    apply_owner_field_mutation(
        "change_privacy",
        store,
        control_store,
        request,
        resolved,
        previous,
        LongTermMemoryOwnerMutation::ChangePrivacy(privacy),
        vec!["privacy_transition_requires_facet_refresh".to_string()],
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_owner_field_mutation(
    operation: &'static str,
    store: &dyn LongTermMemoryStore,
    control_store: &dyn LongTermMemoryControlStore,
    request: &LongTermMemoryControlMutationRequest,
    resolved: ResolvedTarget,
    previous: LongTermMemoryEntry,
    mutation: LongTermMemoryOwnerMutation,
    notes: Vec<String>,
) -> Result<MemoryLongTermMutationReport> {
    let previous_digest = digest_entry(&previous)?;
    let plan = plan_or_apply_owner_mutation(
        store,
        &previous,
        &mutation,
        request.now_secs,
        request.dry_run,
    )?;
    let updated = match plan {
        LongTermMemoryEntryPlan::Updated(entry) => entry,
        LongTermMemoryEntryPlan::Noop => {
            return Ok(accepted_record_report(
                operation,
                request,
                resolved,
                Vec::new(),
                Vec::new(),
                None,
                MemoryProjectionImpactReport {
                    affected_record_ids: Vec::new(),
                    subject_visibility: Some(previous.subject_visibility.clone()),
                    recall_projection_must_refresh: false,
                    notes: vec!["noop".to_string()],
                },
            ))
        }
        LongTermMemoryEntryPlan::Rejected(reason) => {
            return Ok(rejected_report(
                operation,
                request,
                resolved.report,
                format!("owner_mutation_rejected:{reason:?}"),
                None,
            ))
        }
        LongTermMemoryEntryPlan::Created(_) => {
            return Err(Error::config(
                "long_term_control_owner_mutation",
                "owner mutation unexpectedly created a record",
            ))
        }
    };
    let new_digest = digest_entry(&updated)?;
    if !request.dry_run {
        let typed_operation = LongTermControlOperation::from_label(operation).ok_or_else(|| {
            Error::config(
                "long_term_control_revision_intent",
                format!("unknown owner mutation operation {operation}"),
            )
        })?;
        let revision = control_revision_intent_for(
            typed_operation,
            &previous,
            Some(&updated),
            request,
            Vec::new(),
        )?;
        control_store.put_long_term_control_revision_intent(&revision)?;
    }
    let audit_event_id = write_record_audit(
        control_store,
        operation,
        std::slice::from_ref(&previous.id),
        std::slice::from_ref(&updated),
        request,
        request.dry_run,
    )?;
    Ok(accepted_record_report(
        operation,
        request,
        resolved,
        vec![MemoryLongTermAffectedRecord {
            record_id: previous.id.clone(),
            operation: operation.to_string(),
            previous_owner_revision: previous.owner_revision,
            new_owner_revision: Some(updated.owner_revision),
            previous_source_revision: previous.source_revision,
            new_source_revision: updated.source_revision,
            previous_digest,
            new_digest: Some(new_digest),
        }],
        Vec::new(),
        audit_event_id,
        MemoryProjectionImpactReport {
            affected_record_ids: vec![previous.id],
            subject_visibility: Some(updated.subject_visibility),
            recall_projection_must_refresh: true,
            notes,
        },
    ))
}

pub(super) struct ResolvedTarget {
    pub(super) report: MemoryLongTermTargetResolutionReport,
    pub(super) records: Vec<LongTermMemoryEntry>,
    pub(super) record_ids: Vec<String>,
}

pub(super) fn resolve_target<S>(
    store: &S,
    control_store: &dyn LongTermMemoryControlReadStore,
    target: &MemoryLongTermTarget,
    allow_query: bool,
) -> Result<ResolvedTarget>
where
    S: LongTermMemoryReadStore + ?Sized,
{
    let mut records = match target {
        MemoryLongTermTarget::RecordId(id) => store.get(id)?.into_iter().collect::<Vec<_>>(),
        MemoryLongTermTarget::Slot(slot) => store.get_slot(slot)?.into_iter().collect::<Vec<_>>(),
        MemoryLongTermTarget::TranscriptDerivedRef(reference) => {
            if !matches!(
                reference.plane,
                DerivedMemoryPlane::LongTerm | DerivedMemoryPlane::SharedFact
            ) {
                Vec::new()
            } else {
                let record_id = long_term_record_id_from_derived_ref(reference);
                store.get(&record_id)?.into_iter().collect::<Vec<_>>()
            }
        }
        MemoryLongTermTarget::Query(selector) if allow_query => {
            let mut records = store.query(&selector.query)?;
            if let Some(evidence_ref) = selector.evidence_ref.as_ref() {
                records.retain(|entry| entry_matches_transcript_ref(entry, evidence_ref));
            }
            records
        }
        MemoryLongTermTarget::Query(_) => {
            return Err(Error::config(
                "long_term_control_target",
                "query target requires explicit bulk operation",
            ));
        }
    };
    retain_non_tombstoned(control_store, &mut records)?;
    let record_ids = records
        .iter()
        .map(|entry| entry.id.clone())
        .collect::<Vec<_>>();
    let report = MemoryLongTermTargetResolutionReport {
        resolved_count: records.len(),
        ambiguous_count: usize::from(!allow_query && records.len() > 1),
        not_found_count: usize::from(records.is_empty()),
        resolved_record_ids: record_ids.clone(),
    };
    Ok(ResolvedTarget {
        report,
        records,
        record_ids,
    })
}

pub(super) fn long_term_record_id_from_derived_ref(reference: &DerivedMemoryRef) -> String {
    let key = reference.store_key.trim();
    key.strip_prefix("long_term:")
        .or_else(|| key.strip_prefix("shared_fact:"))
        .unwrap_or(key)
        .trim()
        .to_string()
}

pub(super) fn record_report(
    record: LongTermMemoryEntry,
    view: MemoryLongTermControlView,
) -> Result<MemoryLongTermRecordReport> {
    let evidence = long_term_memory_evidence_summary(&record, crate::util::current_unix_secs());
    let transcript_refs = extract_transcript_refs(&record);
    let mut evidence_summary = evidence.summary;
    if !transcript_refs.is_empty() {
        match view {
            MemoryLongTermControlView::HostUi => {
                evidence_summary.push_str("; transcript evidence refs: ");
                evidence_summary.push_str(&transcript_refs.len().to_string());
            }
            MemoryLongTermControlView::Operator | MemoryLongTermControlView::RawOwner => {
                let citations = transcript_refs
                    .iter()
                    .map(TranscriptEvidenceRef::display_citation)
                    .collect::<Vec<_>>()
                    .join(", ");
                evidence_summary.push_str("; transcript evidence: ");
                evidence_summary.push_str(&citations);
            }
        }
    }
    let record = long_term_record_for_view(record, view);
    Ok(MemoryLongTermRecordReport {
        transcript_refs,
        record,
        evidence_summary,
        tombstoned: false,
    })
}

pub(super) fn extract_transcript_refs(entry: &LongTermMemoryEntry) -> Vec<TranscriptEvidenceRef> {
    entry
        .supporting_citations
        .iter()
        .filter_map(|citation| TranscriptEvidenceRef::parse_display_citation(citation))
        .collect()
}

pub(super) fn entry_matches_transcript_ref(
    entry: &LongTermMemoryEntry,
    expected: &TranscriptEvidenceRef,
) -> bool {
    extract_transcript_refs(entry)
        .iter()
        .any(|actual| transcript_ref_matches(actual, expected))
        || entry
            .supporting_citations
            .iter()
            .any(|citation| citation.trim() == expected.display_citation())
}

pub(super) fn transcript_ref_matches(
    actual: &TranscriptEvidenceRef,
    expected: &TranscriptEvidenceRef,
) -> bool {
    actual.memory_space_id == expected.memory_space_id
        && actual.channel_id == expected.channel_id
        && actual.conversation_id == expected.conversation_id
        && actual.turn_id == expected.turn_id
        && actual.message_id == expected.message_id
}

pub(super) fn long_term_record_for_view(
    mut record: LongTermMemoryEntry,
    view: MemoryLongTermControlView,
) -> LongTermMemoryEntry {
    if matches!(view, MemoryLongTermControlView::HostUi) {
        record.source_chat_id = None;
        record.supporting_citations.clear();
    }
    record
}

pub(super) fn is_tombstoned(
    control_store: &dyn LongTermMemoryControlReadStore,
    record_id: &str,
) -> Result<bool> {
    Ok(control_store
        .get_long_term_control_tombstone(record_id)?
        .is_some())
}

fn retain_non_tombstoned(
    control_store: &dyn LongTermMemoryControlReadStore,
    records: &mut Vec<LongTermMemoryEntry>,
) -> Result<()> {
    let mut kept = Vec::with_capacity(records.len());
    for record in std::mem::take(records) {
        if !is_tombstoned(control_store, &record.id)? {
            kept.push(record);
        }
    }
    *records = kept;
    Ok(())
}

pub(super) fn accepted_record_report(
    operation: &'static str,
    request: &LongTermMemoryControlMutationRequest,
    resolved: ResolvedTarget,
    affected_records: Vec<MemoryLongTermAffectedRecord>,
    tombstones: Vec<MemoryLongTermTombstoneRef>,
    audit_event_id: Option<String>,
    mut projection_impact: MemoryProjectionImpactReport,
) -> MemoryLongTermMutationReport {
    if projection_impact.affected_record_ids.is_empty() {
        projection_impact.affected_record_ids = affected_records
            .iter()
            .map(|record| record.record_id.clone())
            .collect();
    }
    let transcript_refs = resolved
        .records
        .iter()
        .flat_map(extract_transcript_refs)
        .collect::<Vec<_>>();
    let evidence_refs = resolved
        .records
        .iter()
        .flat_map(|entry| {
            extract_transcript_refs(entry)
                .into_iter()
                .map(|source| DerivedMemoryRef {
                    plane: DerivedMemoryPlane::LongTerm,
                    store_key: entry.id.clone(),
                    subject_id: source.subject_id.clone(),
                    source,
                    created_at: request.now_secs,
                })
        })
        .collect::<Vec<_>>();
    MemoryLongTermMutationReport {
        accepted: !request.dry_run,
        dry_run: request.dry_run,
        operation,
        target_report: resolved.report,
        affected_records,
        affected_facet_docs: Vec::new(),
        tombstones,
        evidence_refs,
        transcript_refs,
        policy_decision: MemoryLongTermControlDecision {
            accepted: !request.dry_run,
            reason: "accepted".to_string(),
            confirmation_token: None,
        },
        projection_impact,
        deferred_governance_impact: MemoryDeferredGovernanceImpactReport::default(),
        audit_event_id,
        reason: request.reason.clone(),
    }
}

pub(super) fn rejected_report(
    operation: &'static str,
    request: &LongTermMemoryControlMutationRequest,
    target_report: MemoryLongTermTargetResolutionReport,
    reason: impl Into<String>,
    confirmation_token: Option<String>,
) -> MemoryLongTermMutationReport {
    MemoryLongTermMutationReport {
        accepted: false,
        dry_run: request.dry_run,
        operation,
        target_report,
        affected_records: Vec::new(),
        affected_facet_docs: Vec::new(),
        tombstones: Vec::new(),
        evidence_refs: Vec::new(),
        transcript_refs: Vec::new(),
        policy_decision: MemoryLongTermControlDecision {
            accepted: false,
            reason: reason.into(),
            confirmation_token,
        },
        projection_impact: MemoryProjectionImpactReport::default(),
        deferred_governance_impact: MemoryDeferredGovernanceImpactReport::default(),
        audit_event_id: None,
        reason: request.reason.clone(),
    }
}

pub(super) fn tombstone_for(
    entry: &LongTermMemoryEntry,
    operation: LongTermControlOperation,
    request: &LongTermMemoryControlMutationRequest,
) -> Result<LongTermMemoryTombstone> {
    entry.subject_visibility.validate_canonical()?;
    let memory_space_id = request.memory_space_id.clone().ok_or_else(|| {
        Error::config(
            "long_term_control_memory_space_required",
            "control tombstones require an explicit memory_space_id",
        )
    })?;
    let tombstone = LongTermMemoryTombstone {
        schema_version: LONG_TERM_CONTROL_TOMBSTONE_SCHEMA_VERSION,
        tombstone_id: stable_tombstone_id(operation.as_str(), &entry.id, request.now_secs),
        record_id: entry.id.clone(),
        operation,
        last_owner_revision: entry.owner_revision,
        last_source_revision: entry.source_revision,
        previous_digest: digest_entry(entry)?,
        source_scope: LongTermTombstoneScope::from_entry(entry, &memory_space_id)?,
        subject_visibility: entry.subject_visibility.clone(),
        reason: request.reason.clone(),
        factual_owner_id: request.factual_owner_id.clone(),
        actor_subject_id: request.actor_subject_id.clone(),
        memory_space_id,
        created_at: request.now_secs,
    };
    tombstone.validate_contract()?;
    Ok(tombstone)
}

pub(super) fn control_revision_intent_for(
    operation: LongTermControlOperation,
    before: &LongTermMemoryEntry,
    after: Option<&LongTermMemoryEntry>,
    request: &LongTermMemoryControlMutationRequest,
    governed_evidence_refs: Vec<GovernedOwnerRevisionRef>,
) -> Result<LongTermMemoryControlRevisionIntent> {
    let memory_space_id = request.memory_space_id.clone().ok_or_else(|| {
        Error::config(
            "long_term_control_memory_space_required",
            "control mutations require an explicit memory_space_id",
        )
    })?;
    LongTermMemoryControlRevisionIntent::for_owner_change(
        stable_owner_change_revision_id(
            operation.as_str(),
            &before.id,
            after.map(|entry| entry.id.as_str()),
            after.map(|entry| entry.owner_revision),
            request.now_secs,
        ),
        operation,
        before,
        after,
        request.reason.clone(),
        request.factual_owner_id.clone(),
        request.actor_subject_id.clone(),
        memory_space_id,
        request.now_secs,
        governed_evidence_refs,
    )
}

pub(super) fn write_record_audit(
    control_store: &dyn LongTermMemoryControlStore,
    operation: &str,
    record_ids: &[String],
    _records: &[LongTermMemoryEntry],
    request: &LongTermMemoryControlMutationRequest,
    dry_run: bool,
) -> Result<Option<String>> {
    if dry_run {
        return Ok(None);
    }
    let typed_operation = LongTermControlOperation::from_label(operation).ok_or_else(|| {
        Error::config(
            "long_term_control_audit_operation",
            format!("unknown control operation: {operation}"),
        )
    })?;
    let memory_space_id = request.memory_space_id.as_deref().ok_or_else(|| {
        Error::config(
            "long_term_control_memory_space_required",
            "control mutations require an explicit memory_space_id",
        )
    })?;
    let mut effects = Vec::new();
    for record_id in record_ids {
        effects.extend(
            control_store
                .pending_long_term_control_revision_intents(record_id)?
                .into_iter()
                .filter(|revision| {
                    revision.operation == typed_operation
                        && revision.created_at == request.now_secs
                        && revision.memory_space_id == memory_space_id
                        && revision.factual_owner_id == request.factual_owner_id
                })
                .map(|revision| ControlEffectRef::Revision {
                    revision_id: revision.revision_id,
                    transition: revision.transition,
                    factual_owner_id: revision.factual_owner_id,
                }),
        );
        if let Some(tombstone) = control_store.get_long_term_control_tombstone(record_id)? {
            if tombstone.operation == typed_operation
                && tombstone.created_at == request.now_secs
                && tombstone.memory_space_id == memory_space_id
                && tombstone.factual_owner_id == request.factual_owner_id
            {
                effects.push(ControlEffectRef::Tombstone {
                    tombstone_id: tombstone.tombstone_id,
                    record_id: tombstone.record_id,
                    factual_owner_id: tombstone.factual_owner_id,
                    owner_revision: tombstone.last_owner_revision,
                    source_revision: tombstone.last_source_revision,
                });
            }
        }
    }
    if effects.is_empty() {
        return Err(Error::config(
            "long_term_control_audit_effects",
            "accepted control mutation produced no auditable effects",
        ));
    }
    let mut audit = LongTermMemoryControlAuditEvent::new(
        "pending",
        "pending",
        typed_operation,
        effects,
        request.reason.clone(),
        request.factual_owner_id.clone(),
        request.actor_subject_id.clone(),
        memory_space_id,
        request.now_secs,
    );
    audit.bind_canonical_event_id()?;
    audit.transaction_id = audit.event_id.clone();
    let event_id = audit.event_id.clone();
    control_store.put_long_term_control_audit(&audit)?;
    Ok(Some(event_id))
}

pub(super) fn write_policy_audit(
    control_store: &dyn LongTermMemoryControlStore,
    operation: &str,
    policies: &[MemoryLongTermGovernancePolicy],
    deleted: bool,
    reason: &str,
    now_secs: u64,
    dry_run: bool,
) -> Result<Option<String>> {
    if dry_run {
        return Ok(None);
    }
    let typed_operation = LongTermControlOperation::from_label(operation).ok_or_else(|| {
        Error::config(
            "long_term_control_audit_operation",
            format!("unknown control operation: {operation}"),
        )
    })?;
    let memory_space_id = policies
        .first()
        .map(|policy| policy.memory_space_id.as_str())
        .ok_or_else(|| Error::config("long_term_control_policy_audit", "policy set is empty"))?;
    if policies
        .iter()
        .any(|policy| policy.memory_space_id != memory_space_id)
    {
        return Err(Error::config(
            "long_term_control_policy_audit_scope",
            "one policy audit cannot span memory spaces",
        ));
    }
    let factual_owner_id = required_policy_factual_owner(&policies[0].selector)?;
    for policy in policies {
        if required_policy_factual_owner(&policy.selector)? != factual_owner_id {
            return Err(Error::config(
                "long_term_control_policy_audit_scope",
                "one policy audit cannot span factual owners",
            ));
        }
    }
    let effects = policies
        .iter()
        .map(|policy| ControlEffectRef::Policy {
            policy_id: policy.policy_id.clone(),
            factual_owner_id: factual_owner_id.clone(),
            policy_revision: policy.policy_revision,
            deleted,
        })
        .collect();
    let mut audit = LongTermMemoryControlAuditEvent::new(
        "pending",
        "pending",
        typed_operation,
        effects,
        reason,
        factual_owner_id,
        None,
        memory_space_id,
        now_secs,
    );
    audit.bind_canonical_event_id()?;
    audit.transaction_id = audit.event_id.clone();
    let event_id = audit.event_id.clone();
    control_store.put_long_term_control_audit(&audit)?;
    Ok(Some(event_id))
}

pub(super) fn required_policy_memory_space(selector: &MemoryGovernanceSelector) -> Result<String> {
    selector
        .memory_space_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            Error::config(
                "long_term_control_policy_memory_space_required",
                "governance policies require an explicit memory_space_id",
            )
        })
}

pub(super) fn required_policy_factual_owner(
    selector: &MemoryGovernanceSelector,
) -> Result<MemorySpaceId> {
    selector
        .subject_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            Error::config(
                "long_term_control_policy_subject_required",
                "scoped runtime governance policies require an exact subject selector",
            )
        })?;
    required_policy_memory_space(selector)
}

pub(super) fn validate_factual_owner_scope(
    request: &LongTermMemoryControlMutationRequest,
) -> Result<()> {
    let factual_owner_id = request.factual_owner_id.trim();
    let memory_space_id = request
        .memory_space_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            Error::config(
                "long_term_control_memory_space_required",
                "control mutations require an explicit memory_space_id",
            )
        })?;
    if factual_owner_id.is_empty()
        || factual_owner_id != request.factual_owner_id
        || factual_owner_id != memory_space_id
    {
        return Err(Error::config(
            "long_term_control_factual_owner_scope",
            "shared long-term factual owner must exactly equal memory_space_id",
        ));
    }
    Ok(())
}

pub(super) fn confirmation_token_for(
    selector: &MemoryLongTermSelector,
    record_ids: &[String],
) -> String {
    stable_text_id(
        "ltmc",
        &format!(
            "{}:{:?}",
            crate::compact_runtime::json::to_string(selector).unwrap_or_default(),
            record_ids
        ),
    )
}

pub(super) fn selector_matches_candidate(
    selector: &MemoryGovernanceSelector,
    memory_space_id: Option<&str>,
    subject_id: Option<&str>,
    kind: &LongTermMemoryKind,
    topic: &str,
    source_chat_id: Option<&str>,
    source_scope: LongTermMemorySourceScope,
) -> bool {
    if selector
        .memory_space_id
        .as_deref()
        .is_some_and(|expected| Some(expected) != memory_space_id)
    {
        return false;
    }
    if selector
        .subject_id
        .as_deref()
        .is_some_and(|expected| Some(expected) != subject_id)
    {
        return false;
    }
    if selector
        .kind
        .as_ref()
        .is_some_and(|expected| expected != kind)
    {
        return false;
    }
    if selector
        .source_chat_id
        .as_deref()
        .is_some_and(|expected| Some(expected) != source_chat_id)
    {
        return false;
    }
    if selector
        .source_scope
        .is_some_and(|expected| expected != source_scope)
    {
        return false;
    }
    selector
        .topic_pattern
        .as_deref()
        .map(|pattern| wildcard_match(pattern, topic))
        .unwrap_or(true)
}

pub(super) fn wildcard_match(pattern: &str, value: &str) -> bool {
    let pattern = pattern.trim().to_lowercase();
    let value = value.trim().to_lowercase();
    if wildcard_match_normalized(&pattern, &value) {
        return true;
    }
    let pattern = normalize_wildcard_pattern(&pattern);
    let value = normalize_policy_match_value(&value);
    wildcard_match_normalized(&pattern, &value)
}

pub(super) fn wildcard_match_normalized(pattern: &str, value: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        return value.starts_with(prefix);
    }
    if let Some(suffix) = pattern.strip_prefix('*') {
        return value.ends_with(suffix);
    }
    pattern == value
}

pub(super) fn normalize_wildcard_pattern(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut prev_sep = false;
    for ch in value.chars() {
        if ch == '*' {
            out.push('*');
            prev_sep = false;
        } else if ch.is_alphanumeric() || is_cjk(ch) {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() && !out.ends_with('*') {
            out.push('_');
            prev_sep = true;
        }
    }
    out.trim_matches('_').to_string()
}

pub(super) fn normalize_policy_match_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut prev_sep = false;
    for ch in value.chars() {
        if ch.is_alphanumeric() || is_cjk(ch) {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('_');
            prev_sep = true;
        }
    }
    out.trim_matches('_').to_string()
}

pub(super) fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x4E00..=0x9FFF
            | 0x3400..=0x4DBF
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2B73F
            | 0x2B740..=0x2B81F
            | 0x2B820..=0x2CEAF
            | 0xF900..=0xFAFF
    )
}

pub(super) fn mutation_label(operation: &MemoryLongTermMutation) -> &'static str {
    match operation {
        MemoryLongTermMutation::Correct { .. } => "correct",
        MemoryLongTermMutation::Supersede { .. } => "supersede",
        MemoryLongTermMutation::Invalidate { .. } => "invalidate",
        MemoryLongTermMutation::Delete { .. } => "delete",
        MemoryLongTermMutation::ForgetByQuery { .. } => "forget_by_query",
        MemoryLongTermMutation::MarkStale { .. } => "mark_stale",
        MemoryLongTermMutation::ChangeScope { .. } => "change_scope",
        MemoryLongTermMutation::ChangePrivacy { .. } => "change_privacy",
    }
}

pub(super) fn digest_entry(entry: &LongTermMemoryEntry) -> Result<String> {
    let encoded = crate::compact_runtime::json::to_vec(entry)
        .map_err(|error| Error::config("long_term_control_owner_digest", error.to_string()))?;
    let mut hasher = Sha256::new();
    hash_control_field(&mut hasher, b"canonical_long_term_owner_v3");
    hash_control_field(&mut hasher, &encoded);
    Ok(format!("{:x}", hasher.finalize()))
}

fn stable_invalidation_revision_id(
    operation: &str,
    previous_id: &str,
    previous_owner_revision: u64,
    now_secs: u64,
) -> String {
    let mut hasher = DeterministicSha256::with_domain("ltm_control_invalidation_rev_v1");
    hasher.write_str(operation);
    hasher.write_str(previous_id);
    hasher.write_u64(previous_owner_revision);
    hasher.write_u64(now_secs);
    format!("ltmr-{}", hasher.finish_hex32())
}

fn stable_tombstone_id(operation: &str, entry_id: &str, now_secs: u64) -> String {
    let mut hasher = DeterministicSha256::with_domain("ltm_control_tombstone_v1");
    hasher.write_str(operation);
    hasher.write_str(entry_id);
    hasher.write_u64(now_secs);
    format!("ltmt-{}", hasher.finish_hex32())
}

fn stable_owner_change_revision_id(
    operation: &str,
    before_id: &str,
    after_id: Option<&str>,
    after_owner_revision: Option<u64>,
    now_secs: u64,
) -> String {
    let mut hasher = DeterministicSha256::with_domain("ltm_control_owner_change_rev_v1");
    hasher.write_str(operation);
    hasher.write_str(before_id);
    hasher.write_opt_str(after_id);
    hasher.write_opt_u64(after_owner_revision);
    hasher.write_u64(now_secs);
    format!("ltmr-{}", hasher.finish_hex32())
}

pub(super) fn stable_text_id(prefix: &str, value: &str) -> String {
    let mut hasher = DeterministicSha256::with_domain("ltm_control_text_id_v1");
    hasher.write_str(prefix);
    hasher.write_str(value);
    format!("{prefix}-{}", hasher.finish_hex32())
}
