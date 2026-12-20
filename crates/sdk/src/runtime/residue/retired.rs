use super::*;
use terminal::SoulDelete;

struct OwnerPlan {
    subject: SubjectRef,
    scope: StoreEventScope,
    plan: MemoryStoreMutationPlan,
    soul: Option<SoulDelete>,
    soul_dependency: bool,
}
struct Inspection {
    report: RetiredSubjectResidueReport,
    plans: Vec<OwnerPlan>,
}

fn endpoints(edge: &SubjectRelationshipEdge, from: &SubjectRef, to: &SubjectRef) -> bool {
    !edge.edge_id.trim().is_empty()
        && edge.from_subject_id == from.subject_id
        && edge.from_incarnation == from.incarnation
        && edge.to_subject_id == to.subject_id
        && edge.to_incarnation == to.incarnation
}

struct Access<'a> {
    store: &'a StorePlatform,
    root: &'a SubjectAuthorityRoot,
    governor: SubjectRef,
    targets: Vec<SubjectRef>,
    grants: String,
    revisions: Vec<u64>,
}

impl<'a> Access<'a> {
    fn resolve(
        handle: &MemoryStoreHandle,
        runtime: &'a MemoryRuntime,
        port: &mut dyn RetirementAuthority,
        request: &RetiredSubjectResidueInspectRequest,
        erase: Option<&RetiredSubjectResidueEraseRequest>,
    ) -> Result<Self> {
        let store = runtime.erasure_store(erase.is_some())?;
        if !store.shares_engine_with(handle.platform())
            || request.planes == ResidueSelection::default()
        {
            return Err(rejected("invalid_store_or_empty_selection"));
        }
        let root = store.mounted_share_root()?;
        let registry = &root.registry;
        let actor = &runtime.scoped_runtime().actor_subject_id;
        let governor = registry.active_ref(actor)?;
        if !registry
            .subject(actor)
            .is_some_and(|s| s.kind == SubjectKind::SystemGovernor)
        {
            return Err(rejected("governor_required"));
        }
        let targets = match &request.target {
            RetiredSubjectTarget::Incarnation(target) => vec![target.clone()],
            RetiredSubjectTarget::AllRetiredIncarnations {
                space_id,
                subject_id,
                expected_retired_through,
            } => {
                if space_id != &registry.memory_space_id
                    || registry.retired_through(subject_id) != *expected_retired_through
                    || !registry.subject(subject_id).is_some_and(|s| {
                        s.lifecycle_state == SubjectLifecycleState::Retired
                            && s.incarnation == *expected_retired_through
                    })
                {
                    return Err(rejected("retirement_watermark_changed"));
                }
                if *expected_retired_through > store.capacity().kv_max_entries as u64 {
                    return Err(rejected("erasure_budget_exceeded"));
                }
                (1..=*expected_retired_through)
                    .map(|incarnation| SubjectRef {
                        space_id: space_id.clone(),
                        subject_id: subject_id.clone(),
                        incarnation,
                    })
                    .collect()
            }
        };
        let mut grants = Vec::new();
        for target in &targets {
            let history = registry.retired_relationships(target)?;
            let grant = port.authorize(&governor, target, request, erase)?;
            let approved = match (&grant.approval, erase) {
                (RetirementApproval::Inspect(selection), None) => selection == request,
                (RetirementApproval::Erase(approval), Some(expected)) => {
                    approval.as_ref() == expected
                }
                _ => false,
            };
            if !approved {
                return Err(rejected("retirement_approval_mismatch"));
            }
            if grant.revision == 0
                || !history.contains(&grant.governs)
                || grant.governs.kind != SubjectRelationshipKind::Governs
                || !endpoints(&grant.governs, &governor, target)
            {
                return Err(rejected("target_not_governed"));
            }
            if let Some(erase) = erase {
                if request.planes.soul {
                    let confirmation = erase
                        .human_confirmation
                        .as_ref()
                        .ok_or_else(|| rejected("human_confirmation_required"))?;
                    confirmation
                        .validate_contract()
                        .map_err(|_| rejected("invalid_confirmation"))?;
                    let human = registry.active_ref(&confirmation.human_subject_id)?;
                    let related = grant.human_relationship.as_ref().is_some_and(|e| {
                        history.contains(e)
                            && (endpoints(e, &human, target) || endpoints(e, target, &human))
                    });
                    if !related
                        || confirmation.target_subject_id != target.subject_id
                        || confirmation.action
                            != bm_core::memory::SubjectSoulTerminalActionV1::Delete
                        || confirmation.confirmed_at > runtime.config.clock.now_secs()
                        || !registry
                            .subject(&human.subject_id)
                            .is_some_and(|s| s.kind == SubjectKind::HumanUser)
                    {
                        return Err(rejected("human_authority_mismatch"));
                    }
                } else if erase.human_confirmation.is_some() {
                    return Err(rejected("unexpected_soul_confirmation"));
                }
            }
            grants.push((grant.revision, grant.governs, grant.human_relationship));
        }
        Ok(Self {
            store,
            root,
            governor,
            targets,
            grants: digest(&grants)?,
            revisions: grants.iter().map(|g| g.0).collect(),
        })
    }

    fn validate_current(&self, authority: &mut dyn RetirementAuthority) -> Result<()> {
        for (subject, revision) in self.targets.iter().zip(&self.revisions) {
            authority.validate_current(&self.governor, subject, *revision)?;
        }
        Ok(())
    }

    fn inspect(
        &self,
        runtime: &MemoryRuntime,
        view: &StorePlatform,
        request: &RetiredSubjectResidueInspectRequest,
    ) -> Result<Inspection> {
        let mut plans = Vec::new();
        let mut counts = ResidueCounts::default();
        let mut checks = Vec::new();
        let planes = request.planes;
        let now = runtime.config.clock.now_secs();
        let budget = runtime.runtime_budget();
        let mut remaining_bytes = budget.store_budget.snapshot_max_bytes;
        let mut remaining_rows = budget.store_budget.kv_max_entries;
        for target in &self.targets {
            let id = target.owner_component();
            let scope = runtime
                .memory_write_transaction_scope()
                .with_subject(id.clone());
            let store = view.clone().with_runtime_event_scope(scope.clone());
            let mut plan = MemoryStoreMutationPlan::default();
            let mut evidence = 0;
            if planes.evidence {
                let (n, changes) = runtime.plan_retired_evidence(&store, target, now)?;
                evidence = n;
                counts.evidence += n;
                merge(&mut plan, changes)?;
            }
            if planes.runtime_skills {
                let (n, _, changes) = skill_removals(
                    &store,
                    &target.space_id,
                    &id,
                    budget
                        .governed_state_budget
                        .max_retained_runtime_skill_owners_per_scope,
                    None,
                )?;
                counts.runtime_skills += n;
                merge(&mut plan, changes)?;
            }
            if planes.continuity_capsules {
                let (n, changes) = capsule_removals(&store)?;
                counts.continuity_capsules += n;
                merge(&mut plan, changes)?;
            }
            if planes.working_continuity {
                let ns = SUBJECT_WORKING_CONTINUITY_NAMESPACE;
                let key = subject_working_continuity_key(&target.space_id, &id);
                let old = store
                    .read_json_docs_by_keys(ns, std::slice::from_ref(&key))?
                    .into_iter()
                    .next();
                if let Some(row) = &old {
                    let doc: bm_core::memory::SubjectWorkingContinuityV1 =
                        serde_json::from_value(row.value.clone())
                            .map_err(|e| Error::config(STAGE, e.to_string()))?;
                    doc.validate_contract()?;
                    if doc.memory_space_id != target.space_id || doc.mounted_subject_id != id {
                        return Err(rejected("continuity_owner_mismatch"));
                    }
                    counts.working_continuity += 1;
                    plan.mutations.push(remove(ns, key.clone()));
                }
                plan.preconditions
                    .push(json_precondition(ns, &key, old.map(|doc| doc.value)));
            }
            let mut soul = None;
            let mut soul_dependency = false;
            if planes.soul || evidence > 0 {
                if let Some(soul_id) = self.root.registry.retired_soul_id(target)? {
                    let current = SoulDelete::inspect(&store, target, soul_id, &budget, &mut plan)?;
                    if let Some(soul) = &current {
                        soul_dependency = planes.soul || soul.depends_on(&plan)?;
                    }
                    if planes.soul {
                        if let Some(value) = &current {
                            value.count(&mut counts)?;
                        }
                        soul = current;
                    }
                }
            }
            // Different generations share a single request budget. A batch
            // may not multiply that budget by the number of retired owners.
            let cost = crate::store_internal::serialized_len(&(
                &plan.preconditions,
                &plan.blob_preconditions,
                &plan.mutations,
            ))?;
            remaining_bytes = remaining_bytes
                .checked_sub(cost)
                .ok_or_else(|| rejected("erasure_budget_exceeded"))?;
            remaining_rows = remaining_rows
                .checked_sub(plan.preconditions.len())
                .ok_or_else(|| rejected("erasure_budget_exceeded"))?;
            if counts.evidence
                > budget
                    .evidence_document_budget
                    .max_documents_per_transaction as u64
            {
                return Err(rejected("erasure_budget_exceeded"));
            }
            checks.push(digest(&(
                &target,
                &plan.preconditions,
                &plan.blob_preconditions,
            ))?);
            plans.push(OwnerPlan {
                subject: target.clone(),
                scope,
                plan,
                soul,
                soul_dependency,
            });
        }
        if planes.evidence || planes.runtime_skills {
            view.prove_retirement_inventory(&self.targets, planes, &counts, &budget)?;
        }
        view.check_mounted_authority()?;
        let authority = self.root.read_stamp();
        let blocked_multiple_soul_owners = plans.iter().filter(|p| p.soul_dependency).count() > 1;
        let result_incarnation = plans
            .iter()
            .find(|p| p.soul.is_some())
            .or_else(|| plans.last())
            .ok_or_else(|| rejected("empty_target"))?
            .subject
            .incarnation;
        let set_digest = digest(&(request, &authority, &self.grants, &checks, &counts))?;
        Ok(Inspection {
            plans,
            report: RetiredSubjectResidueReport {
                planes,
                counts,
                authority,
                set_digest,
                blocked_multiple_soul_owners,
                result_incarnation,
            },
        })
    }
}

impl MemoryStoreHandle {
    pub fn inspect_retired_subject_residue(
        &self,
        governor: &MemoryRuntime,
        authority: &mut dyn RetirementAuthority,
        request: RetiredSubjectResidueInspectRequest,
    ) -> Result<RetiredSubjectResidueReport> {
        let _lease = governor.ensure_active_runtime_budget_lease()?;
        let access = Access::resolve(self, governor, authority, &request, None)?;
        let now = governor.config.clock.now_secs();
        // A read-only pass under the same fence as deletion. No receipt, event,
        // or mutation is staged by inspection.
        access.store.with_atomic_write(STAGE, |view| {
            view.check_mounted_authority()?;
            let scoped = governor.maintenance_runtime(view.clone(), now)?;
            let report = access.inspect(&scoped, &view, &request)?.report;
            access.validate_current(authority)?;
            Ok(report)
        })
    }

    pub fn erase_retired_subject_residue(
        &self,
        governor: &MemoryRuntime,
        authority: &mut dyn RetirementAuthority,
        request: RetiredSubjectResidueEraseRequest,
    ) -> Result<SubjectErasureReport> {
        let _lease = governor.ensure_active_runtime_budget_lease()?;
        let access = Access::resolve(
            self,
            governor,
            authority,
            &request.inspection,
            Some(&request),
        )?;
        let target = access
            .targets
            .iter()
            .find(|target| target.incarnation == request.result_incarnation)
            .ok_or_else(|| rejected("empty_target"))?;
        let mut bound = target.clone();
        bound.subject_id = target.owner_component();
        let op = Operation {
            identity: MemoryMutationOperationIdentity::for_subjects(
                &request.operation_id,
                &bound,
                &access.governor,
                MemoryMutationOperationKind::RetiredSubjectResidueErase,
            )?,
            intent: digest(&(&request, &access.grants))?,
        };
        let now = governor.config.clock.now_secs();
        access.store.with_atomic_write(STAGE, |writer| {
            writer.check_mounted_authority()?;
            access.validate_current(authority)?;
            if let Some(previous) = op.existing(&writer)? {
                return Ok(previous);
            }
            let scoped = governor.maintenance_runtime(writer.clone(), now)?;
            let governor = &scoped;
            let Inspection { mut plans, report } = access.inspect(governor, &writer, &request.inspection)?;
            if report.result_incarnation != request.result_incarnation
                || report.authority != request.expected_authority
                || report.set_digest != request.expected_set_digest
            {
                return Err(Error::conflict(STAGE, "retirement_selection_changed"));
            }
            if report.blocked_multiple_soul_owners {
                return Err(rejected("blocked_multiple_soul_owners"));
            }
            let budget = governor.runtime_budget();
            let mor = op.plan(report.planes, report.counts, ResidueCounts::default(), now)?;
            let tx = mor.transaction_id().to_owned();
            for entry in &mut plans {
                if !entry.plan.mutations.is_empty() || entry.soul.is_some() {
                    let report = governor
                        .start_lifecycle(
                            RuntimeLifecycleOperation::Maintain,
                            RuntimeLifecycleTrigger::SdkCall,
                            RuntimeLifecycleModeInput::default(),
                        )
                        .finish_success(now, true, STAGE);
                    let event = governor.planned_lifecycle_store_event(
                        &tx,
                        STAGE,
                        RuntimeLifecycleEventKind::RuntimeLifecycle,
                        RuntimeLifecycleEffect::RunMaintenance,
                        &report,
                        &[("incarnation", entry.subject.incarnation.to_string())],
                    )?;
                    entry.plan.mutations.push(StoreMutation::AppendEvent {
                        event: Box::new(event),
                    });
                }
            }
            let index = plans
                .iter()
                .position(|p| p.subject == *target)
                .ok_or_else(|| rejected("missing_receipt_owner"))?;
            let mut last = plans.remove(index);
            // Even an empty earlier scope contributes negative read fences.
            for empty in plans
                .iter_mut()
                .filter(|entry| entry.plan.mutations.is_empty())
            {
                merge_json_preconditions(
                    &mut last.plan.preconditions,
                    std::mem::take(&mut empty.plan.preconditions),
                )?;
                last.plan
                    .blob_preconditions
                    .append(&mut empty.plan.blob_preconditions);
            }
            access.validate_current(authority)?;
            // One engine transaction. Each sub-batch has exactly one physical owner.
            // The final receipt binds all preimages via the inspected set digest.
            for entry in plans {
                if entry.plan.mutations.is_empty() {
                    continue;
                }
                let batch = StoreMutationBatch {
                    transaction_id: tx.clone(),
                    operation: STAGE.into(),
                    scope: entry.scope,
                    mutations: entry.plan.mutations,
                };
                writer.commit_governed_memory_transaction_with_blob_preconditions_and_runtime_budget_at(
                    batch,
                    &entry.plan.preconditions,
                    &entry.plan.blob_preconditions,
                    &budget,
                    now,
                )?;
            }
            if let Some(soul) = last.soul {
                soul.commit(
                    governor, &writer, last.scope, last.plan, mor, &request, &budget,
                )?;
                let mut result = op
                    .existing(&writer)?
                    .ok_or_else(|| rejected("missing_erasure_receipt"))?;
                result.replayed = false;
                Ok(result)
            } else {
                op.commit(&writer, last.scope, last.plan, mor, &budget)
            }
        })
    }
}
