#![allow(unused_imports)]
use super::continuity_and_hygiene_helpers::PlanningLongTermState;
use super::*;
use std::fmt::Write as _;

impl<'a> PlanningLongTermMemoryStore<'a> {
    pub(super) fn new(
        base: &'a dyn LongTermMemoryReadStore,
        actor_subject_id: &str,
        sources: LongTermSourceContext<'a>,
    ) -> Result<Self> {
        let actor_subject_id = validated_planning_actor_subject_id(actor_subject_id)?;
        Ok(Self {
            base,
            actor_subject_id: Some(actor_subject_id),
            sources,
            state: Mutex::new(PlanningLongTermState::default()),
        })
    }

    fn lock_state(
        &self,
        stage: &'static str,
        detail: &'static str,
    ) -> Result<std::sync::MutexGuard<'_, PlanningLongTermState>> {
        self.state.lock().map_err(|_| Error::config(stage, detail))
    }

    pub(super) fn actor_subject_id(&self) -> Result<&str> {
        self.actor_subject_id.as_deref().ok_or_else(|| {
            Error::config(
                "long_term_version_plan",
                "planning long-term mutation has no scoped actor subject",
            )
        })
    }

    pub(super) fn stage_entries(&self, entries: &[LongTermMemoryEntry]) -> Result<()> {
        let mut owner_ids = BTreeSet::new();
        for entry in entries {
            if !owner_ids.insert(entry.id.as_str()) {
                return Err(Error::config(
                    "long_term_version_plan",
                    "duplicate long-term owner in staged entry batch",
                ));
            }
        }
        let actor_subject_id = self.actor_subject_id()?.to_string();
        let mut state = self.lock_state("long_term_version_plan", "planning store poisoned")?;
        for entry in entries {
            let id = entry.id.clone();
            let prior = Self::planning_prior_locked(self.base, &mut state, &id)?;
            let next = match state.changes.get(&id).cloned() {
                Some(PlanningLongTermVersionIntent::Create { .. }) => {
                    PlanningLongTermVersionIntent::Create {
                        after: Box::new(entry.clone()),
                    }
                }
                Some(PlanningLongTermVersionIntent::Advance { before, .. }) => {
                    PlanningLongTermVersionIntent::Advance {
                        transition: Box::new(PlanningLongTermTransitionIntent::refresh(
                            &before,
                            entry,
                            "governed long-term refresh",
                            &actor_subject_id,
                        )),
                        before,
                        after: Box::new(entry.clone()),
                    }
                }
                Some(PlanningLongTermVersionIntent::Terminal { .. }) => {
                    return Err(Error::config(
                        "long_term_version_plan",
                        "one transaction cannot recreate a terminal owner",
                    ));
                }
                None => match prior {
                    Some(before) => PlanningLongTermVersionIntent::Advance {
                        transition: Box::new(PlanningLongTermTransitionIntent::refresh(
                            &before,
                            entry,
                            "governed long-term refresh",
                            &actor_subject_id,
                        )),
                        before: Box::new(before),
                        after: Box::new(entry.clone()),
                    },
                    None => PlanningLongTermVersionIntent::Create {
                        after: Box::new(entry.clone()),
                    },
                },
            };
            state.changes.insert(id, next);
        }
        Ok(())
    }

    fn planning_prior_locked(
        base: &dyn LongTermMemoryReadStore,
        state: &mut PlanningLongTermState,
        id: &str,
    ) -> Result<Option<LongTermMemoryEntry>> {
        if let Some(prior) = state.read_set.get(id).cloned() {
            return Ok(prior.map(|entry| *entry));
        }
        let prior = if state.complete_snapshot_read {
            None
        } else {
            base.get(id)?
        };
        state
            .read_set
            .insert(id.to_string(), prior.clone().map(Box::new));
        Ok(prior)
    }

    pub(super) fn stage_delete_ids(&self, entry_ids: &[String]) -> Result<()> {
        for entry_id in entry_ids {
            LongTermMemoryStore::delete(self, entry_id)?;
        }
        Ok(())
    }

    pub(super) fn stage_governed_evidence_refs(
        &self,
        drafts: &[LongTermMemoryDraft],
    ) -> Result<()> {
        let mut state =
            self.lock_state("long_term_governed_evidence", "planning store poisoned")?;
        for draft in drafts {
            if draft.governed_evidence_refs.is_empty() {
                continue;
            }
            let normalized = self.sources.admit_governed_evidence_refs(
                &draft.governed_evidence_refs,
                &draft.subject_visibility,
                &mut state.source_preconditions,
            )?;
            let Some(id) = draft.stable_id() else {
                return Err(Error::config(
                    "long_term_entry_plan",
                    "draft has no canonical stable id",
                ));
            };
            state.governed_evidence_refs.insert(id, normalized);
        }
        Ok(())
    }
}

impl<'a> PlanningLongTermMemoryStore<'a> {
    pub(super) fn into_plan(
        self,
        memory_space_id: &str,
        factual_owner_id: &str,
        store_platform: &StorePlatform,
        max_retained_revisions_per_owner: usize,
    ) -> Result<MemoryStoreMutationPlan> {
        let state = self
            .state
            .into_inner()
            .map_err(|_| Error::config("long_term_control_plan", "planning store poisoned"))?;
        let PlanningLongTermState {
            source_preconditions,
            factual_authorities: authorities,
            changes,
            read_set,
            complete_snapshot_read,
            governed_evidence_refs: mut staged_evidence_refs,
        } = state;
        if changes.is_empty() {
            return Ok(MemoryStoreMutationPlan::default());
        }
        let env = PlanningLongTermEnv {
            memory_space_id,
            factual_owner_id,
            max_retained_revisions_per_owner,
        };
        let changed_owner_refs = changes
            .iter()
            .filter_map(|(id, intent)| match intent {
                PlanningLongTermVersionIntent::Create { .. } => None,
                PlanningLongTermVersionIntent::Advance { .. }
                | PlanningLongTermVersionIntent::Terminal { .. } => Some(
                    GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, id.clone()),
                ),
            })
            .collect::<BTreeSet<_>>();
        let mut closure = load_long_term_root_closure(store_platform, &env, &changed_owner_refs)?;
        let mut plan = MemoryStoreMutationPlan {
            preconditions: source_preconditions,
            ..Default::default()
        };
        closure.seed_preconditions(&mut plan);
        let mut has_explicit_basis = false;
        let mut source_governed_batch_created_at: Option<u64> = None;
        for value in changes.values() {
            let transition = match value {
                PlanningLongTermVersionIntent::Advance { transition, .. }
                | PlanningLongTermVersionIntent::Terminal { transition, .. } => Some(transition),
                PlanningLongTermVersionIntent::Create { .. } => None,
            };
            if let Some(transition) = transition {
                match transition.basis {
                    bm_core::memory::LongTermTransitionBasis::ExplicitControl => {
                        has_explicit_basis = true;
                    }
                    bm_core::memory::LongTermTransitionBasis::SourceGoverned { .. } => {
                        let ts = transition.created_at.max(1);
                        source_governed_batch_created_at =
                            Some(source_governed_batch_created_at.map_or(ts, |prev| prev.max(ts)));
                    }
                }
            }
        }
        if has_explicit_basis && source_governed_batch_created_at.is_some() {
            return Err(Error::config(
                "long_term_control_plan",
                "cannot mix explicit and source-governed control transitions in one batch",
            ));
        }
        let mut emitted_audits = Vec::new();
        for (id, mut value) in changes {
            prepare_long_term_intent_context(
                &self.sources,
                &authorities,
                closure.next_scope_revision,
                &id,
                &mut value,
                &mut plan,
            )?;
            let prior = resolve_planning_prior(&read_set, complete_snapshot_read, &id)?;
            match value {
                PlanningLongTermVersionIntent::Create { after: entry } => {
                    if prior.is_some() {
                        return Err(Error::config(
                            "long_term_version_plan",
                            "create intent observed an existing owner",
                        ));
                    }
                    let governed_evidence_refs =
                        staged_evidence_refs.remove(&entry.id).unwrap_or_default();
                    plan_long_term_create_intent(
                        store_platform,
                        &mut closure,
                        &mut plan,
                        &env,
                        id,
                        *entry,
                        governed_evidence_refs,
                    )?;
                }
                PlanningLongTermVersionIntent::Advance {
                    before,
                    after,
                    mut transition,
                } => {
                    if prior.as_ref() != Some(before.as_ref()) {
                        return Err(Error::config(
                            "long_term_version_plan",
                            "advance intent does not match the exact planning read",
                        ));
                    }
                    if let Some(batch_ts) = source_governed_batch_created_at {
                        if matches!(
                            transition.basis,
                            bm_core::memory::LongTermTransitionBasis::SourceGoverned { .. }
                        ) {
                            transition.created_at = batch_ts;
                        }
                    }
                    admit_advance_transition_refs(
                        &self.sources,
                        &after,
                        &mut transition,
                        &mut staged_evidence_refs,
                        &mut plan.preconditions,
                    )?;
                    let audit = if before.id != after.id {
                        plan_long_term_supersede_intent(
                            store_platform,
                            &mut closure,
                            &mut plan,
                            &env,
                            &before,
                            &after,
                            &transition,
                        )?
                    } else {
                        plan_long_term_same_owner_advance_intent(
                            &mut closure,
                            &mut plan,
                            &env,
                            &before,
                            &after,
                            &transition,
                        )?
                    };
                    emitted_audits.push(audit);
                }
                PlanningLongTermVersionIntent::Terminal {
                    before,
                    mut transition,
                } => {
                    if prior.as_ref() != Some(before.as_ref()) {
                        return Err(Error::config(
                            "long_term_version_plan",
                            "terminal intent does not match the exact planning read",
                        ));
                    }
                    if let Some(batch_ts) = source_governed_batch_created_at {
                        if matches!(
                            transition.basis,
                            bm_core::memory::LongTermTransitionBasis::SourceGoverned { .. }
                        ) {
                            transition.created_at = batch_ts;
                        }
                    }
                    let audit = plan_long_term_terminal_intent(
                        &mut closure,
                        &mut plan,
                        &env,
                        &before,
                        &transition,
                    )?;
                    emitted_audits.push(audit);
                }
            }
        }
        if !emitted_audits.is_empty() {
            let batched =
                bm_core::memory::bind_long_term_control_audit_batch("pending", &emitted_audits)?;
            let mut seen_ops = BTreeSet::new();
            for audit in &batched {
                if !seen_ops.insert(audit.operation) {
                    return Err(Error::config(
                        "long_term_control_plan",
                        "batched control transitions produced duplicate audits for one operation",
                    ));
                }
                push_long_term_control_audit(&mut plan, env.memory_space_id, audit)?;
            }
            if has_explicit_basis && batched.len() != 1 {
                return Err(Error::config(
                    "long_term_control_plan",
                    "explicit control batch must produce exactly one canonical audit",
                ));
            }
        }
        finalize_long_term_root_closure(store_platform, closure, &env, plan)
    }
}

struct PlanningLongTermEnv<'a> {
    memory_space_id: &'a str,
    factual_owner_id: &'a str,
    max_retained_revisions_per_owner: usize,
}

struct LongTermRootClosure {
    scope_key: String,
    previous_scope_value: Option<serde_json::Value>,
    next_scope_revision: u64,
    untouched_head_bindings: Vec<bm_core::memory::LongTermMemoryVersionHeadBinding>,
    untouched_transition_bindings: Vec<bm_core::memory::LongTermMemoryVersionTransitionBinding>,
    head_values: BTreeMap<String, serde_json::Value>,
    heads: Vec<LongTermMemoryHeadManifest>,
    material_values: BTreeMap<String, serde_json::Value>,
    materials: Vec<LongTermMemoryVersionMaterial>,
    control_revision_values: BTreeMap<String, serde_json::Value>,
    control_revisions: Vec<bm_core::memory::LongTermMemoryControlRevision>,
    transitions: Vec<bm_core::memory::GovernedOwnerTransition>,
    transition_bindings: Vec<bm_core::memory::LongTermMemoryVersionTransitionBinding>,
}

impl LongTermRootClosure {
    fn has_owner_head(&self, owner_ref: &GovernedMemoryOwnerRef) -> bool {
        self.heads.iter().any(|head| &head.owner_ref == owner_ref)
            || self
                .untouched_head_bindings
                .iter()
                .any(|binding| &binding.owner_ref == owner_ref)
    }

    fn seed_preconditions(&self, plan: &mut MemoryStoreMutationPlan) {
        for (key, value) in &self.head_values {
            plan.preconditions.push(json_precondition(
                crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                key,
                Some(value.clone()),
            ));
        }
        for (key, value) in &self.material_values {
            plan.preconditions.push(json_precondition(
                crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                key,
                Some(value.clone()),
            ));
        }
        for (key, value) in &self.control_revision_values {
            plan.preconditions.push(json_precondition(
                LONG_TERM_CONTROL_REVISION_NAMESPACE,
                key,
                Some(value.clone()),
            ));
        }
    }
}

fn load_long_term_root_closure(
    store_platform: &StorePlatform,
    env: &PlanningLongTermEnv<'_>,
    changed_owner_refs: &BTreeSet<GovernedMemoryOwnerRef>,
) -> Result<LongTermRootClosure> {
    let scope_key =
        long_term_version_scope_manifest_key(env.memory_space_id, env.factual_owner_id)?;
    let scope_docs = store_platform.read_json_docs_by_keys(
        crate::runtime::recall_store::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
        std::slice::from_ref(&scope_key),
    )?;
    let previous_scope_value = scope_docs.first().map(|(_, value)| value.clone());
    let previous_scope = previous_scope_value
        .clone()
        .map(serde_json::from_value::<LongTermMemoryVersionScopeManifest>)
        .transpose()
        .map_err(|error| Error::config("long_term_version_plan", error.to_string()))?;

    let mut untouched_head_bindings = Vec::new();
    let mut touched_head_bindings = Vec::new();
    let mut untouched_transition_bindings = Vec::new();
    let mut touched_transition_bindings = Vec::new();
    if let Some(scope) = previous_scope.as_ref() {
        bm_core::memory::validate_long_term_scope_manifest_root(
            scope,
            env.memory_space_id,
            env.factual_owner_id,
        )?;
        for binding in &scope.head_bindings {
            if changed_owner_refs.contains(&binding.owner_ref) {
                touched_head_bindings.push(binding.clone());
            } else {
                untouched_head_bindings.push(binding.clone());
            }
        }
        for binding in &scope.transition_bindings {
            if changed_owner_refs.contains(&binding.predecessor.owner_ref) {
                touched_transition_bindings.push(binding.clone());
            } else {
                untouched_transition_bindings.push(binding.clone());
            }
        }
    }

    let head_keys = touched_head_bindings
        .iter()
        .map(|binding| binding.head_physical_key.clone())
        .collect::<Vec<_>>();
    let head_docs = store_platform.read_json_docs_by_keys(
        crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        &head_keys,
    )?;
    let head_values = head_docs
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect::<BTreeMap<_, _>>();
    let heads = head_docs
        .into_iter()
        .map(|(_, value)| {
            serde_json::from_value::<LongTermMemoryHeadManifest>(value)
                .map_err(|error| Error::config("long_term_version_plan", error.to_string()))
        })
        .collect::<Result<Vec<_>>>()?;
    if heads.len() != head_keys.len() {
        return Err(Error::config(
            "long_term_version_plan",
            "scope manifest head closure is incomplete",
        ));
    }

    let material_keys = heads
        .iter()
        .flat_map(|head| {
            head.retained_revision_digests.iter().map(|retained| {
                long_term_version_material_key(
                    env.memory_space_id,
                    env.factual_owner_id,
                    &head.owner_ref,
                    retained.owner_revision,
                )
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let material_docs = store_platform.read_json_docs_by_keys(
        crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        &material_keys,
    )?;
    let material_values = material_docs
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect::<BTreeMap<_, _>>();
    let materials = material_docs
        .into_iter()
        .map(|(_, value)| {
            serde_json::from_value::<LongTermMemoryVersionMaterial>(value)
                .map_err(|error| Error::config("long_term_version_plan", error.to_string()))
        })
        .collect::<Result<Vec<_>>>()?;
    if materials.len() != material_keys.len() {
        return Err(Error::config(
            "long_term_version_plan",
            "scope manifest material closure is incomplete",
        ));
    }

    let control_revision_keys = touched_transition_bindings
        .iter()
        .map(|binding| binding.control_revision_physical_key.clone())
        .collect::<Vec<_>>();
    let control_revision_docs = store_platform
        .read_json_docs_by_keys(LONG_TERM_CONTROL_REVISION_NAMESPACE, &control_revision_keys)?;
    if control_revision_docs.len() != control_revision_keys.len() {
        return Err(Error::config(
            "long_term_version_plan",
            "scope manifest transition closure is incomplete",
        ));
    }
    let control_revision_values = control_revision_docs
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect::<BTreeMap<_, _>>();
    let control_revisions = control_revision_docs
        .into_iter()
        .map(|(_, value)| {
            serde_json::from_value::<bm_core::memory::LongTermMemoryControlRevision>(value)
                .map_err(|error| Error::config("long_term_version_plan", error.to_string()))
        })
        .collect::<Result<Vec<_>>>()?;
    let transitions = control_revisions
        .iter()
        .map(|revision| revision.transition.clone())
        .collect::<Vec<_>>();
    validate_loaded_touched_long_term_closure(
        env.memory_space_id,
        &touched_head_bindings,
        &heads,
        &touched_transition_bindings,
        &control_revisions,
    )?;
    let next_scope_revision = previous_scope
        .as_ref()
        .map(|scope| {
            checked_next_persisted_revision(scope.manifest_revision, "long_term_scope_manifest")
        })
        .transpose()?
        .unwrap_or(1);
    Ok(LongTermRootClosure {
        scope_key,
        previous_scope_value,
        next_scope_revision,
        untouched_head_bindings,
        untouched_transition_bindings,
        head_values,
        heads,
        material_values,
        materials,
        control_revision_values,
        control_revisions,
        transitions,
        transition_bindings: touched_transition_bindings,
    })
}

fn validate_loaded_touched_long_term_closure(
    memory_space_id: &str,
    expected_head_bindings: &[bm_core::memory::LongTermMemoryVersionHeadBinding],
    heads: &[LongTermMemoryHeadManifest],
    transition_bindings: &[bm_core::memory::LongTermMemoryVersionTransitionBinding],
    control_revisions: &[bm_core::memory::LongTermMemoryControlRevision],
) -> Result<()> {
    let mut actual_head_bindings = heads
        .iter()
        .map(bm_core::memory::LongTermMemoryVersionHeadBinding::from_head)
        .collect::<Result<Vec<_>>>()?;
    actual_head_bindings.sort();
    let mut expected_sorted = expected_head_bindings.to_vec();
    expected_sorted.sort();
    if actual_head_bindings != expected_sorted
        || control_revisions
            .iter()
            .any(|revision| revision.validate_contract().is_err())
        || transition_bindings.iter().any(|binding| {
            control_revisions
                .iter()
                .find(|revision| revision.transition.predecessor == binding.predecessor)
                .is_none_or(|revision| {
                    revision.content_digest != binding.control_revision_content_digest
                        || scoped_long_term_control_storage_key(
                            memory_space_id,
                            LONG_TERM_CONTROL_REVISION_NAMESPACE,
                            &revision.revision_id,
                        )
                        .ok()
                        .as_deref()
                            != Some(binding.control_revision_physical_key.as_str())
                })
        })
    {
        return Err(Error::config(
            "long_term_version_plan",
            "existing typed long-term root closure is invalid",
        ));
    }
    Ok(())
}

fn prepare_long_term_intent_context(
    sources: &LongTermSourceContext<'_>,
    authorities: &BTreeMap<String, Vec<TranscriptEvidenceRef>>,
    next_scope_revision: u64,
    id: &str,
    value: &mut PlanningLongTermVersionIntent,
    plan: &mut MemoryStoreMutationPlan,
) -> Result<()> {
    if let Some(after) = value.current_projection() {
        sources.require_chat(after.source_scope, after.source_chat_id.as_deref())?;
    }
    let transition = match value {
        PlanningLongTermVersionIntent::Advance {
            before, transition, ..
        }
        | PlanningLongTermVersionIntent::Terminal { before, transition } => {
            sources.require_chat(before.source_scope, before.source_chat_id.as_deref())?;
            Some(transition)
        }
        PlanningLongTermVersionIntent::Create { .. } => None,
    };
    if let Some(transition) = transition {
        if let bm_core::memory::LongTermTransitionBasis::SourceGoverned {
            authoritative_sources,
        } = &mut transition.basis
        {
            *authoritative_sources = match authorities.get(id) {
                Some(items) => items.clone(),
                None => sources.authority(&[], &mut plan.preconditions)?.0,
            };
        }
    }
    match value {
        PlanningLongTermVersionIntent::Create { after } => {
            sources.bind(after, None, &mut plan.preconditions)?;
        }
        PlanningLongTermVersionIntent::Advance { before, after, .. } => {
            sources.bind(after, Some(before), &mut plan.preconditions)?;
        }
        PlanningLongTermVersionIntent::Terminal { .. } => {}
    }
    // A source link addresses a fact owner, not a revision. A refresh from a
    // different chat must not rewrite the old conversation's auxiliary index.
    let inherited = match &*value {
        PlanningLongTermVersionIntent::Advance { before, after, .. }
            if before.id == after.id
                && before.kind == after.kind
                && before.source_scope == after.source_scope =>
        {
            Some(before.as_ref())
        }
        _ => None,
    };
    if let Some(entry) = value.current_projection() {
        for source in &entry.transcript_sources {
            if inherited.is_some_and(|prior| prior.transcript_sources.contains(source)) {
                continue;
            }
            let subject = source.subject_id.as_deref().ok_or_else(|| {
                Error::config("long_term_source_authority", "bound source has no subject")
            })?;
            let plane = if entry.kind == LongTermMemoryKind::Fact
                || entry.source_scope == LongTermMemorySourceScope::World
            {
                DerivedMemoryPlane::SharedFact
            } else {
                DerivedMemoryPlane::LongTerm
            };
            let key_prefix = if plane == DerivedMemoryPlane::SharedFact {
                "shared_fact"
            } else {
                "long_term"
            };
            plan.mutations.push(candidate_derived_memory_ref_mutation(
                plane,
                &format!("{key_prefix}:{}", entry.id),
                subject,
                source.clone(),
                entry.updated_at,
            )?);
        }
    }
    if let PlanningLongTermVersionIntent::Advance {
        before,
        after,
        transition,
    } = value
    {
        after.control_barrier_scope_revision = if matches!(
            transition.operation,
            bm_core::memory::LongTermControlOperation::Correct
                | bm_core::memory::LongTermControlOperation::Supersede
        ) {
            Some(next_scope_revision)
        } else {
            before.control_barrier_scope_revision
        };
    }
    Ok(())
}

fn resolve_planning_prior(
    read_set: &BTreeMap<String, Option<Box<LongTermMemoryEntry>>>,
    complete_snapshot_read: bool,
    id: &str,
) -> Result<Option<LongTermMemoryEntry>> {
    if let Some(prior) = read_set.get(id) {
        Ok(prior.as_deref().cloned())
    } else if complete_snapshot_read {
        Ok(None)
    } else {
        Err(Error::config(
            "memory_write_transaction_read_set_incomplete",
            format!("owner {id} was mutated without a planning read"),
        ))
    }
}

fn admit_advance_transition_refs(
    sources: &LongTermSourceContext<'_>,
    after: &LongTermMemoryEntry,
    transition: &mut PlanningLongTermTransitionIntent,
    staged_evidence_refs: &mut BTreeMap<String, Vec<bm_core::memory::GovernedOwnerRevisionRef>>,
    preconditions: &mut Vec<Precondition>,
) -> Result<()> {
    let mut refs_already_admitted = false;
    if transition.operation == bm_core::memory::LongTermControlOperation::Refresh {
        if let Some(staged_refs) = staged_evidence_refs.remove(&after.id) {
            transition.governed_evidence_refs = staged_refs;
            refs_already_admitted = true;
        }
    }
    if !refs_already_admitted && !transition.governed_evidence_refs.is_empty() {
        transition.governed_evidence_refs = sources.admit_governed_evidence_refs(
            &transition.governed_evidence_refs,
            &after.subject_visibility,
            preconditions,
        )?;
    }
    Ok(())
}

fn push_long_term_control_audit(
    plan: &mut MemoryStoreMutationPlan,
    memory_space_id: &str,
    audit: &LongTermMemoryControlAuditEvent,
) -> Result<()> {
    let audit_key = scoped_long_term_control_storage_key(
        memory_space_id,
        LONG_TERM_CONTROL_AUDIT_NAMESPACE,
        &audit.event_id,
    )?;
    plan.preconditions.push(json_precondition(
        LONG_TERM_CONTROL_AUDIT_NAMESPACE,
        &audit_key,
        None,
    ));
    plan.mutations.push(planned_json_put(
        LONG_TERM_CONTROL_AUDIT_NAMESPACE,
        audit_key,
        audit.event_id.clone(),
        audit,
        MemoryStoreEventKind::MemoryControl,
    )?);
    Ok(())
}

fn push_long_term_control_tombstone(
    plan: &mut MemoryStoreMutationPlan,
    memory_space_id: &str,
    tombstone: &bm_core::memory::LongTermMemoryTombstone,
) -> Result<()> {
    let tombstone_key = scoped_long_term_control_storage_key(
        memory_space_id,
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        &tombstone.record_id,
    )?;
    plan.preconditions.push(json_precondition(
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        &tombstone_key,
        None,
    ));
    plan.mutations.push(planned_json_put(
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        tombstone_key,
        tombstone.record_id.clone(),
        tombstone,
        MemoryStoreEventKind::MemoryDelete,
    )?);
    Ok(())
}

fn ensure_long_term_owner_not_tombstoned(
    store_platform: &StorePlatform,
    plan: &mut MemoryStoreMutationPlan,
    memory_space_id: &str,
    owner_id: &str,
) -> Result<()> {
    let tombstone_key = scoped_long_term_control_storage_key(
        memory_space_id,
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        owner_id,
    )?;
    let existing = store_platform.read_json_docs_by_keys(
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        std::slice::from_ref(&tombstone_key),
    )?;
    if !existing.is_empty() {
        return Err(Error::Other {
            stage: "governed_source_deleted_identity",
            source: Box::new(
                bm_core::memory::GovernedSourceLifecycleError::DeletedIdentityCannotBeRecreated,
            ),
        });
    }
    plan.preconditions.push(json_precondition(
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        &tombstone_key,
        None,
    ));
    Ok(())
}

fn plan_long_term_create_intent(
    store_platform: &StorePlatform,
    closure: &mut LongTermRootClosure,
    plan: &mut MemoryStoreMutationPlan,
    env: &PlanningLongTermEnv<'_>,
    id: String,
    entry: LongTermMemoryEntry,
    governed_evidence_refs: Vec<bm_core::memory::GovernedOwnerRevisionRef>,
) -> Result<()> {
    ensure_long_term_owner_not_tombstoned(store_platform, plan, env.memory_space_id, &entry.id)?;
    let bound_creation = bm_core::memory::bind_long_term_version_creation(
        bm_core::memory::LongTermMemoryVersionCreateIntent {
            memory_space_id: env.memory_space_id.to_string(),
            factual_owner_id: env.factual_owner_id.to_string(),
            requested_at: entry.updated_at,
            projection: entry,
            governed_evidence_refs,
        },
        bm_core::memory::LongTermVersionRetentionLease::try_new(
            env.max_retained_revisions_per_owner,
        )?,
    )?;
    let material = bound_creation.material;
    let material_key = long_term_version_material_key(
        env.memory_space_id,
        env.factual_owner_id,
        &material.owner_ref,
        material.owner_revision,
    )?;
    let head = bound_creation.head;
    let head_key =
        long_term_version_head_key(env.memory_space_id, env.factual_owner_id, &head.owner_ref)?;
    if closure.has_owner_head(&head.owner_ref) {
        return Err(Error::config(
            "long_term_version_plan",
            "new owner already has a typed head",
        ));
    }
    plan.preconditions.push(json_precondition(
        crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        &material_key,
        None,
    ));
    plan.preconditions.push(json_precondition(
        crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        &head_key,
        None,
    ));
    plan.mutations.push(planned_json_put(
        crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        material_key,
        id.clone(),
        &material,
        MemoryStoreEventKind::MemoryWrite,
    )?);
    plan.mutations.push(planned_json_put(
        crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        head_key,
        id,
        &head,
        MemoryStoreEventKind::MemoryWrite,
    )?);
    closure.materials.push(material);
    closure.heads.push(head);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn plan_long_term_supersede_intent(
    store_platform: &StorePlatform,
    closure: &mut LongTermRootClosure,
    plan: &mut MemoryStoreMutationPlan,
    env: &PlanningLongTermEnv<'_>,
    before: &LongTermMemoryEntry,
    after: &LongTermMemoryEntry,
    transition: &PlanningLongTermTransitionIntent,
) -> Result<LongTermMemoryControlAuditEvent> {
    if transition.operation != bm_core::memory::LongTermControlOperation::Supersede
        || after.owner_revision != 1
    {
        return Err(Error::config(
            "long_term_version_plan",
            "cross-owner advance must be a new revision-one supersede owner",
        ));
    }
    ensure_long_term_owner_not_tombstoned(store_platform, plan, env.memory_space_id, &after.id)?;
    let predecessor_ref =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, before.id.clone());
    let successor_ref =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, after.id.clone());
    if closure.has_owner_head(&successor_ref) {
        return Err(Error::config(
            "long_term_version_plan",
            "supersede successor already has a typed head",
        ));
    }
    let predecessor_head_index = closure
        .heads
        .iter()
        .position(|head| head.owner_ref == predecessor_ref)
        .ok_or_else(|| {
            Error::config(
                "long_term_version_plan",
                "supersede predecessor is missing its typed head",
            )
        })?;
    let predecessor_head = closure.heads[predecessor_head_index].clone();
    if predecessor_head.terminal_transition_ref.is_some() {
        return Err(Error::config(
            "long_term_version_plan",
            "terminal owner cannot be superseded again",
        ));
    }
    let predecessor = closure
        .materials
        .iter()
        .find(|material| {
            material.owner_ref == predecessor_ref
                && material.owner_revision == predecessor_head.current_revision
        })
        .cloned()
        .ok_or_else(|| {
            Error::config(
                "long_term_version_plan",
                "supersede predecessor material is missing",
            )
        })?;
    if predecessor.to_current_projection()? != *before {
        return Err(Error::config(
            "long_term_version_plan",
            "supersede planning read differs from current material",
        ));
    }
    let bound = transition.bind_version(
        env.memory_space_id,
        env.factual_owner_id,
        before,
        Some(after),
        &predecessor_head,
        &closure.materials,
        &closure.transitions,
        &closure.control_revisions,
        env.max_retained_revisions_per_owner,
    )?;
    if bound.retention != bm_core::memory::BoundLongTermVersionRetention::StartSuccessorOwner {
        return Err(Error::config(
            "long_term_version_plan",
            "supersede binder returned a non-supersede retention disposition",
        ));
    }
    let successor = bound.successor_material.clone().ok_or_else(|| {
        Error::config(
            "long_term_version_plan",
            "supersede binder omitted the successor material",
        )
    })?;
    let revision = bound.control_revision.clone();
    let revision_key = scoped_long_term_control_storage_key(
        env.memory_space_id,
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        &revision.revision_id,
    )?;
    let binding = bm_core::memory::LongTermMemoryVersionTransitionBinding::new(
        revision.transition.predecessor.clone(),
        revision_key.clone(),
        revision.content_digest.clone(),
    )?;
    let successor_material_key = long_term_version_material_key(
        env.memory_space_id,
        env.factual_owner_id,
        &successor_ref,
        successor.owner_revision,
    )?;
    let predecessor_head_key =
        long_term_version_head_key(env.memory_space_id, env.factual_owner_id, &predecessor_ref)?;
    let successor_head_key =
        long_term_version_head_key(env.memory_space_id, env.factual_owner_id, &successor_ref)?;
    plan.preconditions.push(json_precondition(
        crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        &predecessor_head_key,
        closure.head_values.get(&predecessor_head_key).cloned(),
    ));
    plan.preconditions.push(json_precondition(
        crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        &successor_head_key,
        None,
    ));
    plan.preconditions.push(json_precondition(
        crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        &successor_material_key,
        None,
    ));
    plan.preconditions.push(json_precondition(
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        &revision_key,
        None,
    ));
    let mut terminal_head = predecessor_head;
    terminal_head.terminal_transition_ref = Some(predecessor.owner_revision_ref());
    terminal_head.manifest_revision = checked_next_persisted_revision(
        terminal_head.manifest_revision,
        "long_term_head_manifest",
    )?;
    let successor_head = LongTermMemoryHeadManifest {
        schema_version: bm_core::memory::LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: env.memory_space_id.to_string(),
        factual_owner_id: env.factual_owner_id.to_string(),
        owner_ref: successor_ref,
        current_revision: successor.owner_revision,
        retained_revision_digests: vec![LongTermMemoryRetainedRevisionDigest {
            owner_revision: successor.owner_revision,
            content_digest: successor.content_digest.clone(),
        }],
        terminal_transition_ref: None,
        manifest_revision: 1,
    };
    plan.mutations.push(planned_json_put(
        crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        successor_material_key,
        after.id.clone(),
        &successor,
        MemoryStoreEventKind::MemoryWrite,
    )?);
    plan.mutations.push(planned_json_put(
        crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        predecessor_head_key,
        before.id.clone(),
        &terminal_head,
        MemoryStoreEventKind::MemoryWrite,
    )?);
    plan.mutations.push(planned_json_put(
        crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        successor_head_key,
        after.id.clone(),
        &successor_head,
        MemoryStoreEventKind::MemoryWrite,
    )?);
    plan.mutations.push(planned_json_put(
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        revision_key,
        revision.revision_id.clone(),
        &revision,
        MemoryStoreEventKind::MemoryControl,
    )?);
    if let Some(tombstone) = bound.tombstone.as_ref() {
        push_long_term_control_tombstone(plan, env.memory_space_id, tombstone)?;
    }
    closure.heads[predecessor_head_index] = terminal_head;
    closure.heads.push(successor_head);
    closure.materials.push(successor);
    closure.transitions.push(revision.transition.clone());
    closure.control_revisions.push(revision);
    closure.transition_bindings.push(binding);
    Ok(bound.audit)
}

fn plan_long_term_same_owner_advance_intent(
    closure: &mut LongTermRootClosure,
    plan: &mut MemoryStoreMutationPlan,
    env: &PlanningLongTermEnv<'_>,
    before: &LongTermMemoryEntry,
    after: &LongTermMemoryEntry,
    transition: &PlanningLongTermTransitionIntent,
) -> Result<LongTermMemoryControlAuditEvent> {
    let owner_ref =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, before.id.clone());
    let head_index = closure
        .heads
        .iter()
        .position(|head| head.owner_ref == owner_ref)
        .ok_or_else(|| {
            Error::config(
                "long_term_version_plan",
                "advance owner is missing its typed head",
            )
        })?;
    let previous_head = closure.heads[head_index].clone();
    if previous_head.terminal_transition_ref.is_some() {
        return Err(Error::config(
            "long_term_version_plan",
            "terminal owner cannot advance",
        ));
    }
    let predecessor = closure
        .materials
        .iter()
        .find(|material| {
            material.owner_ref == owner_ref
                && material.owner_revision == previous_head.current_revision
        })
        .ok_or_else(|| {
            Error::config(
                "long_term_version_plan",
                "advance owner is missing its current material",
            )
        })?;
    if predecessor.to_current_projection()? != *before {
        return Err(Error::config(
            "long_term_version_plan",
            "planning read differs from the typed current material",
        ));
    }
    let bound = transition.bind_version(
        env.memory_space_id,
        env.factual_owner_id,
        before,
        Some(after),
        &previous_head,
        &closure.materials,
        &closure.transitions,
        &closure.control_revisions,
        env.max_retained_revisions_per_owner,
    )?;
    if bound.retention != bm_core::memory::BoundLongTermVersionRetention::AppendSuccessor {
        return Err(Error::config(
            "long_term_version_plan",
            "advance binder returned a non-append retention disposition",
        ));
    }
    let successor = bound.successor_material.clone().ok_or_else(|| {
        Error::config(
            "long_term_version_plan",
            "advance binder omitted the successor material",
        )
    })?;
    let revision = bound.control_revision.clone();
    let revision_key = scoped_long_term_control_storage_key(
        env.memory_space_id,
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        &revision.revision_id,
    )?;
    let binding = bm_core::memory::LongTermMemoryVersionTransitionBinding::new(
        revision.transition.predecessor.clone(),
        revision_key.clone(),
        revision.content_digest.clone(),
    )?;
    let successor_key = long_term_version_material_key(
        env.memory_space_id,
        env.factual_owner_id,
        &successor.owner_ref,
        successor.owner_revision,
    )?;
    let head_key = long_term_version_head_key(
        env.memory_space_id,
        env.factual_owner_id,
        &previous_head.owner_ref,
    )?;
    plan.preconditions.push(json_precondition(
        crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        &head_key,
        closure.head_values.get(&head_key).cloned(),
    ));
    plan.preconditions.push(json_precondition(
        crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        &successor_key,
        None,
    ));
    plan.preconditions.push(json_precondition(
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        &revision_key,
        None,
    ));
    plan.mutations.push(planned_json_put(
        crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        successor_key,
        after.id.clone(),
        &successor,
        MemoryStoreEventKind::MemoryWrite,
    )?);
    plan.mutations.push(planned_json_put(
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        revision_key,
        revision.revision_id.clone(),
        &revision,
        MemoryStoreEventKind::MemoryControl,
    )?);

    let mut next_head = previous_head;
    next_head.current_revision = successor.owner_revision;
    next_head.manifest_revision =
        checked_next_persisted_revision(next_head.manifest_revision, "long_term_head_manifest")?;
    next_head
        .retained_revision_digests
        .push(LongTermMemoryRetainedRevisionDigest {
            owner_revision: successor.owner_revision,
            content_digest: successor.content_digest.clone(),
        });
    closure.materials.push(successor);
    closure.transitions.push(revision.transition.clone());
    closure.control_revisions.push(revision);
    closure.transition_bindings.push(binding);
    closure.heads[head_index] = next_head.clone();
    plan.mutations.push(planned_json_put(
        crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        head_key,
        after.id.clone(),
        &next_head,
        MemoryStoreEventKind::MemoryWrite,
    )?);
    Ok(bound.audit)
}

fn plan_long_term_terminal_intent(
    closure: &mut LongTermRootClosure,
    plan: &mut MemoryStoreMutationPlan,
    env: &PlanningLongTermEnv<'_>,
    before: &LongTermMemoryEntry,
    transition: &PlanningLongTermTransitionIntent,
) -> Result<LongTermMemoryControlAuditEvent> {
    let owner_ref =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, before.id.clone());
    let head_index = closure
        .heads
        .iter()
        .position(|head| head.owner_ref == owner_ref)
        .ok_or_else(|| {
            Error::config(
                "long_term_version_plan",
                "terminal owner is missing its typed head",
            )
        })?;
    let previous_head = closure.heads[head_index].clone();
    let predecessor = closure
        .materials
        .iter()
        .find(|material| {
            material.owner_ref == owner_ref
                && material.owner_revision == previous_head.current_revision
        })
        .cloned()
        .ok_or_else(|| {
            Error::config(
                "long_term_version_plan",
                "terminal owner is missing its current material",
            )
        })?;
    if predecessor.to_current_projection()? != *before {
        return Err(Error::config(
            "long_term_version_plan",
            "terminal planning read differs from current material",
        ));
    }
    let bound = transition.bind_version(
        env.memory_space_id,
        env.factual_owner_id,
        before,
        None,
        &previous_head,
        &closure.materials,
        &closure.transitions,
        &closure.control_revisions,
        env.max_retained_revisions_per_owner,
    )?;
    let revision = bound.control_revision.clone();
    if !matches!(
        bound.retention,
        bm_core::memory::BoundLongTermVersionRetention::RetainOperatorOnly
            | bm_core::memory::BoundLongTermVersionRetention::PurgeOwner
    ) {
        return Err(Error::config(
            "long_term_version_plan",
            "terminal binder returned a non-terminal retention disposition",
        ));
    }
    let revision_key = scoped_long_term_control_storage_key(
        env.memory_space_id,
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        &revision.revision_id,
    )?;
    plan.preconditions.push(json_precondition(
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        &revision_key,
        None,
    ));
    plan.mutations.push(planned_json_put(
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        revision_key.clone(),
        revision.revision_id.clone(),
        &revision,
        MemoryStoreEventKind::MemoryControl,
    )?);
    let binding = bm_core::memory::LongTermMemoryVersionTransitionBinding::new(
        revision.transition.predecessor.clone(),
        revision_key,
        revision.content_digest.clone(),
    )?;
    let head_key =
        long_term_version_head_key(env.memory_space_id, env.factual_owner_id, &owner_ref)?;
    plan.preconditions.push(json_precondition(
        crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        &head_key,
        closure.head_values.get(&head_key).cloned(),
    ));
    if bound.retention == bm_core::memory::BoundLongTermVersionRetention::RetainOperatorOnly {
        let mut terminal_head = previous_head;
        terminal_head.terminal_transition_ref = Some(predecessor.owner_revision_ref());
        terminal_head.manifest_revision = checked_next_persisted_revision(
            terminal_head.manifest_revision,
            "long_term_head_manifest",
        )?;
        plan.mutations.push(planned_json_put(
            crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
            head_key,
            before.id.clone(),
            &terminal_head,
            MemoryStoreEventKind::MemoryWrite,
        )?);
        closure.heads[head_index] = terminal_head;
        closure.transitions.push(revision.transition.clone());
        closure.control_revisions.push(revision);
        closure.transition_bindings.push(binding);
        return Ok(bound.audit);
    }
    for material in closure
        .materials
        .iter()
        .filter(|material| material.owner_ref == owner_ref)
    {
        let material_key = long_term_version_material_key(
            env.memory_space_id,
            env.factual_owner_id,
            &material.owner_ref,
            material.owner_revision,
        )?;
        let material_value = closure
            .material_values
            .get(&material_key)
            .cloned()
            .ok_or_else(|| {
                Error::config(
                    "long_term_version_plan",
                    "terminal material precondition is missing",
                )
            })?;
        plan.preconditions.push(json_precondition(
            crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
            &material_key,
            Some(material_value),
        ));
        plan.mutations.push(Mutation::DeleteJson {
            namespace: crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE
                .to_string(),
            key: material_key,
        });
    }
    plan.mutations.push(Mutation::DeleteJson {
        namespace: crate::runtime::recall_store::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
        key: head_key,
    });
    closure.heads.remove(head_index);
    closure
        .materials
        .retain(|material| material.owner_ref != owner_ref);
    closure
        .transitions
        .retain(|item| item.predecessor.owner_ref != owner_ref);
    closure
        .control_revisions
        .retain(|item| item.transition.predecessor.owner_ref != owner_ref);
    closure
        .transition_bindings
        .retain(|item| item.predecessor.owner_ref != owner_ref);
    let tombstone = bound.tombstone.ok_or_else(|| {
        Error::config(
            "long_term_version_plan",
            "purge binder omitted the typed tombstone",
        )
    })?;
    push_long_term_control_tombstone(plan, env.memory_space_id, &tombstone)?;
    Ok(bound.audit)
}

fn finalize_long_term_root_closure(
    store_platform: &StorePlatform,
    closure: LongTermRootClosure,
    env: &PlanningLongTermEnv<'_>,
    mut plan: MemoryStoreMutationPlan,
) -> Result<MemoryStoreMutationPlan> {
    let mut head_bindings = closure.untouched_head_bindings;
    for head in &closure.heads {
        if head.retained_revision_digests.len() > env.max_retained_revisions_per_owner {
            return Err(Error::config(
                "long_term_version_plan",
                "owner retained revisions exceed profile budget",
            ));
        }
        head_bindings.push(bm_core::memory::LongTermMemoryVersionHeadBinding::from_head(head)?);
    }
    let mut transition_bindings = closure.untouched_transition_bindings;
    transition_bindings.extend(closure.transition_bindings);
    let next_scope = LongTermMemoryVersionScopeManifest::build_from_bindings(
        env.memory_space_id,
        env.factual_owner_id,
        closure.next_scope_revision,
        head_bindings,
        transition_bindings,
    )?;
    plan.preconditions.push(json_precondition(
        crate::runtime::recall_store::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
        &closure.scope_key,
        closure.previous_scope_value,
    ));
    plan.mutations.push(planned_json_put(
        crate::runtime::recall_store::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
        closure.scope_key,
        format!("{}:{}", env.memory_space_id, env.factual_owner_id),
        &next_scope,
        MemoryStoreEventKind::MemoryWrite,
    )?);
    let (perception_root_mutations, perception_root_preconditions) = store_platform
        .perception_store()
        .plan_perception_long_term_root_edges(&plan.mutations)?;
    plan.mutations.extend(perception_root_mutations);
    plan.preconditions.extend(perception_root_preconditions);
    let mut normalized_preconditions = Vec::new();
    merge_all_preconditions(&mut normalized_preconditions, plan.preconditions)?;
    plan.preconditions = normalized_preconditions;
    Ok(plan)
}

impl LongTermMemoryStore for PlanningLongTermMemoryStore<'_> {
    fn factual_admission_revision(&self, draft: &LongTermMemoryDraft) -> Result<Option<u64>> {
        let citations = draft
            .supporting_citations
            .iter()
            .cloned()
            .chain(draft.canonical_entities.iter().flat_map(|entity| {
                entity
                    .evidence_refs
                    .iter()
                    .map(|reference| reference.source_ref.clone())
            }))
            .collect::<Vec<_>>();
        let mut state = self.lock_state("long_term_source_authority", "planning store poisoned")?;
        let (sources, revision) = self
            .sources
            .authority(&citations, &mut state.source_preconditions)?;
        if let Some(id) = draft.stable_id() {
            state.factual_authorities.insert(id, sources);
        }
        Ok(revision)
    }

    fn factual_deletion_admission_revision(
        &self,
        entry: &LongTermMemoryEntry,
    ) -> Result<Option<u64>> {
        let mut state = self.lock_state("long_term_source_authority", "planning store poisoned")?;
        let (sources, revision) = self
            .sources
            .authority(&[], &mut state.source_preconditions)?;
        state.factual_authorities.insert(entry.id.clone(), sources);
        Ok(revision)
    }

    fn upsert_many(&self, drafts: &[LongTermMemoryDraft], now_secs: u64) -> Result<usize> {
        let mut changed = 0usize;
        for draft in drafts {
            let Some(id) = draft.stable_id() else {
                return Err(Error::config(
                    "long_term_entry_plan",
                    "draft has no canonical stable id",
                ));
            };
            let prior = LongTermMemoryStore::get(self, &id)?;
            match plan_long_term_memory_upsert(
                prior.as_ref(),
                draft,
                now_secs,
                LongTermMemoryStore::factual_admission_revision(self, draft)?,
            ) {
                LongTermMemoryEntryPlan::Created(entry)
                | LongTermMemoryEntryPlan::Updated(entry) => {
                    self.stage_governed_evidence_refs(std::slice::from_ref(draft))?;
                    self.stage_entries(std::slice::from_ref(&entry))?;
                    changed = changed.saturating_add(1);
                }
                LongTermMemoryEntryPlan::Noop => {}
                LongTermMemoryEntryPlan::Rejected(reason) => {
                    return Err(Error::config(
                        "long_term_entry_plan",
                        format!("draft rejected: {reason:?}"),
                    ))
                }
            }
        }
        Ok(changed)
    }

    fn create_exact_owner(&self, entry: &LongTermMemoryEntry) -> Result<()> {
        if LongTermMemoryStore::get(self, &entry.id)?.is_some() {
            return Err(Error::config(
                "long_term_exact_owner_create",
                "exact owner creation requires an absent owner id",
            ));
        }
        self.stage_entries(std::slice::from_ref(entry))
    }

    fn mutate_owner(
        &self,
        id: &str,
        mutation: &LongTermMemoryOwnerMutation,
        now_secs: u64,
    ) -> Result<LongTermMemoryEntryPlan> {
        let existing = LongTermMemoryStore::get(self, id)?
            .ok_or_else(|| Error::config("long_term_owner_mutation", "owner record not found"))?;
        let plan = plan_long_term_memory_owner_mutation(&existing, mutation, now_secs);
        if let LongTermMemoryEntryPlan::Updated(entry) = &plan {
            self.stage_entries(std::slice::from_ref(entry))?;
        }
        Ok(plan)
    }

    fn recall(
        &self,
        query: &str,
        source_chat_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryEntry>> {
        let entries = LongTermMemoryStore::list(self, usize::MAX)?;
        Ok(bm_core::memory::filter_and_rank_long_term_entries(
            entries,
            query,
            source_chat_id,
            bm_core::util::current_unix_secs(),
            (limit > 0).then_some(limit),
        ))
    }

    fn get(&self, id: &str) -> Result<Option<LongTermMemoryEntry>> {
        if let Some(value) = self
            .lock_state("long_term_read", "planning store poisoned")?
            .changes
            .get(id)
            .cloned()
        {
            return Ok(value.current_projection().cloned());
        }
        let value = self.base.get(id)?;
        self.lock_state("long_term_read", "planning store poisoned")?
            .read_set
            .entry(id.to_string())
            .or_insert_with(|| value.clone().map(Box::new));
        Ok(value)
    }

    fn list(&self, limit: usize) -> Result<Vec<LongTermMemoryEntry>> {
        let base_entries = self.base.list(usize::MAX)?;
        let mut map = base_entries
            .iter()
            .map(|entry| (entry.id.clone(), Box::new(entry.clone())))
            .collect::<BTreeMap<_, _>>();
        let mut state = self.lock_state("long_term_read", "planning store poisoned")?;
        for entry in &base_entries {
            state
                .read_set
                .entry(entry.id.clone())
                .or_insert_with(|| Some(Box::new(entry.clone())));
        }
        state.complete_snapshot_read = true;
        for (id, value) in &state.changes {
            match value.current_projection() {
                Some(entry) => {
                    map.insert(id.clone(), Box::new(entry.clone()));
                }
                None => {
                    map.remove(id);
                }
            }
        }
        drop(state);
        let mut entries = map.into_values().map(|entry| *entry).collect::<Vec<_>>();
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.updated_at));
        if limit > 0 {
            entries.truncate(limit);
        }
        Ok(entries)
    }

    fn delete(&self, id: &str) -> Result<bool> {
        let actor_subject_id = self.actor_subject_id()?.to_string();
        let current = LongTermMemoryStore::get(self, id)?;
        let Some(current) = current else {
            return Ok(false);
        };
        let admission = LongTermMemoryStore::factual_deletion_admission_revision(self, &current)?;
        if bm_core::memory::validate_long_term_factual_admission(
            current.control_barrier_scope_revision,
            admission,
        )
        .is_err()
        {
            return Ok(false);
        }
        let mut changes = self.lock_state("long_term_version_plan", "planning store poisoned")?;
        let existing_change = changes.changes.get(id).cloned();
        match existing_change {
            Some(PlanningLongTermVersionIntent::Create { .. }) => {
                changes.changes.remove(id);
            }
            Some(PlanningLongTermVersionIntent::Advance { before, .. }) => {
                changes.changes.insert(
                    id.to_string(),
                    PlanningLongTermVersionIntent::Terminal {
                        transition: Box::new(PlanningLongTermTransitionIntent::delete(
                            &before,
                            "governed long-term deletion",
                            &actor_subject_id,
                        )),
                        before,
                    },
                );
            }
            Some(PlanningLongTermVersionIntent::Terminal { .. }) => {}
            None => {
                changes.changes.insert(
                    id.to_string(),
                    PlanningLongTermVersionIntent::Terminal {
                        transition: Box::new(PlanningLongTermTransitionIntent::delete(
                            &current,
                            "governed long-term deletion",
                            &actor_subject_id,
                        )),
                        before: Box::new(current),
                    },
                );
            }
        }
        Ok(true)
    }

    fn delete_slot(&self, slot: &bm_core::memory::LongTermMemorySlot) -> Result<bool> {
        let Some(id) = slot.stable_id() else {
            return Ok(false);
        };
        LongTermMemoryStore::delete(self, &id)
    }

    fn count(&self) -> Result<usize> {
        Ok(LongTermMemoryStore::list(self, usize::MAX)?.len())
    }
}

pub(super) struct LongTermOwnerPlanningContext<'a> {
    pub(super) base: &'a dyn LongTermMemoryReadStore,
    pub(super) control_base: &'a dyn LongTermMemoryControlReadStore,
    pub(super) memory_space_id: &'a str,
    pub(super) factual_owner_id: &'a str,
    pub(super) expected_actor_subject_id: &'a str,
    pub(super) sources: LongTermSourceContext<'a>,
    pub(super) human_confirmation_authority:
        Option<&'a bm_core::memory::LongTermMemoryHumanConfirmationAuthority>,
    pub(super) store_platform: &'a StorePlatform,
    pub(super) max_retained_revisions_per_owner: usize,
}

pub(super) fn plan_owner_writes(
    context: LongTermOwnerPlanningContext<'_>,
    owner_writes: Vec<LongTermMemoryOwnerWrite>,
    control_writes: Vec<LongTermMemoryControlWrite>,
) -> Result<MemoryStoreMutationPlan> {
    let LongTermOwnerPlanningContext {
        base,
        control_base,
        memory_space_id,
        factual_owner_id,
        expected_actor_subject_id,
        sources,
        human_confirmation_authority,
        store_platform,
        max_retained_revisions_per_owner,
    } = context;
    let expected_actor_subject_id = validated_planning_actor_subject_id(expected_actor_subject_id)?;
    let mut puts = BTreeMap::new();
    let mut deletes = BTreeSet::new();
    for write in owner_writes {
        match write {
            LongTermMemoryOwnerWrite::Put(entry) => {
                if puts.insert(entry.id.clone(), entry).is_some() {
                    return Err(Error::config(
                        "long_term_control_plan",
                        "control plan contains duplicate owner puts",
                    ));
                }
            }
            LongTermMemoryOwnerWrite::Delete { record_id } => {
                deletes.insert(record_id);
            }
        }
    }
    let mut revision_intents = Vec::new();
    let mut requested_tombstone_records = BTreeSet::new();
    let mut requested_audit_count = 0usize;
    let mut other_control_writes = Vec::new();
    for write in control_writes {
        match write {
            LongTermMemoryControlWrite::PutRevisionIntent(intent) => {
                revision_intents.push(intent);
            }
            LongTermMemoryControlWrite::PutTombstone(tombstone) => {
                requested_tombstone_records.insert(tombstone.record_id);
            }
            LongTermMemoryControlWrite::AppendAudit(_) => {
                requested_audit_count = requested_audit_count.saturating_add(1);
            }
            other => other_control_writes.push(other),
        }
    }
    let mut changes = BTreeMap::new();
    let mut read_set = BTreeMap::new();
    for intent in revision_intents {
        let predecessor_id = intent.transition.predecessor.owner_ref.owner_id.clone();
        let before = base.get(&predecessor_id)?.ok_or_else(|| {
            Error::config(
                "long_term_control_plan",
                "control predecessor is missing from the exact typed read view",
            )
        })?;
        if before.owner_revision != intent.transition.predecessor.owner_revision {
            return Err(Error::config(
                "long_term_control_plan",
                "control predecessor revision differs from the exact typed read view",
            ));
        }
        let transition = PlanningLongTermTransitionIntent::from_core(
            &intent,
            &expected_actor_subject_id,
            human_confirmation_authority,
        )?;
        let change = match &intent.transition.successor {
            Some(successor_ref) => {
                let after = puts
                    .remove(&successor_ref.owner_ref.owner_id)
                    .ok_or_else(|| {
                        Error::config(
                            "long_term_control_plan",
                            "control successor owner write is missing",
                        )
                    })?;
                if after.owner_revision != successor_ref.owner_revision {
                    return Err(Error::config(
                        "long_term_control_plan",
                        "control successor revision differs from its typed intent",
                    ));
                }
                deletes.remove(&predecessor_id);
                PlanningLongTermVersionIntent::Advance {
                    before: Box::new(before.clone()),
                    after,
                    transition: Box::new(transition),
                }
            }
            None => {
                if intent.operation == bm_core::memory::LongTermControlOperation::Invalidate {
                    if deletes.contains(&predecessor_id) {
                        return Err(Error::config(
                            "long_term_control_plan",
                            "invalidate must retain the exact owner closure",
                        ));
                    }
                } else if !deletes.remove(&predecessor_id) {
                    return Err(Error::config(
                        "long_term_control_plan",
                        "terminal control intent is missing its owner delete",
                    ));
                }
                PlanningLongTermVersionIntent::Terminal {
                    before: Box::new(before.clone()),
                    transition: Box::new(transition),
                }
            }
        };
        if changes.insert(predecessor_id.clone(), change).is_some() {
            return Err(Error::config(
                "long_term_control_plan",
                "one transaction contains multiple transitions for one predecessor",
            ));
        }
        read_set.insert(predecessor_id, Some(Box::new(before)));
    }
    if !puts.is_empty()
        || !deletes.is_empty()
        || requested_tombstone_records
            .iter()
            .any(|record_id| !changes.contains_key(record_id))
        || (!changes.is_empty() && requested_audit_count == 0)
    {
        return Err(Error::config(
            "long_term_control_plan",
            "owner, tombstone, or audit request is not bound to an exact typed transition",
        ));
    }
    let planning_store = PlanningLongTermMemoryStore {
        base,
        actor_subject_id: Some(expected_actor_subject_id),
        sources,
        state: Mutex::new(PlanningLongTermState {
            changes,
            read_set,
            ..Default::default()
        }),
    };
    let mut plan = planning_store.into_plan(
        memory_space_id,
        factual_owner_id,
        store_platform,
        max_retained_revisions_per_owner,
    )?;

    let has_bound_audit = plan.mutations.iter().any(|mutation| {
        matches!(
            mutation,
            Mutation::PutJson { namespace, .. }
                if namespace == LONG_TERM_CONTROL_AUDIT_NAMESPACE
        )
    });
    if !has_bound_audit && requested_audit_count > 0 {
        return Err(Error::config(
            "long_term_control_plan",
            "bound control transition did not produce a core-owned audit",
        ));
    }
    plan.merge(plan_control_writes(
        control_base,
        memory_space_id,
        other_control_writes,
    )?)?;
    Ok(plan)
}

pub(super) struct RuntimeSkillScopeSnapshot {
    pub(super) manifest_key: String,
    pub(super) manifest_value: Option<serde_json::Value>,
    pub(super) manifest: Option<RuntimeSkillScopeManifest>,
    pub(super) owner_values: BTreeMap<String, serde_json::Value>,
    pub(super) records: Vec<RuntimeSkillOwnerRecord>,
}

pub(super) struct P8UnavailableRuntimeSkillStorage;

impl SkillStorage for P8UnavailableRuntimeSkillStorage {
    fn list_names(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    fn read(&self, _name: &str) -> Result<Vec<u8>> {
        Err(Error::config(
            "runtime_skill_recall_unavailable",
            "generic SkillStorage projection cannot deliver governed RuntimeSkill owners; production delivery is owned by the immutable governed recall closure",
        ))
    }

    fn write(&self, _name: &str, _content: &[u8]) -> Result<()> {
        Err(Error::config(
            "runtime_skill_recall_unavailable",
            "projection storage is read-only",
        ))
    }

    fn remove(&self, _name: &str) -> Result<()> {
        Err(Error::config(
            "runtime_skill_recall_unavailable",
            "projection storage is read-only",
        ))
    }
}

pub(super) fn read_runtime_skill_scope_snapshot(
    store_platform: &StorePlatform,
    memory_space_id: &str,
    owning_scope: &RuntimeSkillOwningScope,
    max_owners_per_scope: usize,
) -> Result<RuntimeSkillScopeSnapshot> {
    if max_owners_per_scope == 0 {
        return Err(Error::config(
            "runtime_skill_scope_read",
            "pinned owner budget must be positive",
        ));
    }
    let manifest_key = runtime_skill_scope_manifest_key(memory_space_id, owning_scope)?;
    let manifest_docs = store_platform.read_json_docs_by_keys(
        crate::runtime::recall_store::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
        std::slice::from_ref(&manifest_key),
    )?;
    if manifest_docs.len() > 1 {
        return Err(Error::config(
            "runtime_skill_scope_read",
            "runtime skill scope manifest address returned duplicate documents",
        ));
    }
    let previous_manifest_value = manifest_docs.first().map(|(_, value)| value.clone());
    let previous_manifest = previous_manifest_value
        .clone()
        .map(serde_json::from_value::<RuntimeSkillScopeManifest>)
        .transpose()
        .map_err(|error| Error::config("runtime_skill_scope_read", error.to_string()))?;
    let owner_keys = previous_manifest
        .as_ref()
        .map(|manifest| {
            manifest
                .owner_bindings
                .iter()
                .map(|binding| binding.owner_physical_key.clone())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let owner_docs = store_platform.read_json_docs_by_keys(
        crate::runtime::recall_store::RUNTIME_SKILL_RECORD_NAMESPACE,
        &owner_keys,
    )?;
    if owner_docs.len() != owner_keys.len() {
        return Err(Error::config(
            "runtime_skill_scope_read",
            "runtime skill scope manifest owner closure is incomplete",
        ));
    }
    let owner_values = owner_docs
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect::<BTreeMap<_, _>>();
    let existing_records = owner_docs
        .into_iter()
        .map(|(_, value)| {
            serde_json::from_value::<RuntimeSkillOwnerRecord>(value)
                .map_err(|error| Error::config("runtime_skill_scope_read", error.to_string()))
        })
        .collect::<Result<Vec<_>>>()?;
    let existing_bindings = existing_records
        .iter()
        .map(RuntimeSkillOwnerBinding::from_record)
        .collect::<Result<Vec<_>>>()?;
    if let Some(manifest) = &previous_manifest {
        manifest.validate_exact(
            memory_space_id,
            owning_scope,
            existing_bindings.clone(),
            max_owners_per_scope,
        )?;
    } else if !existing_records.is_empty() {
        return Err(Error::config(
            "runtime_skill_scope_read",
            "runtime skill owners exist without their typed scope manifest",
        ));
    }
    Ok(RuntimeSkillScopeSnapshot {
        manifest_key,
        manifest_value: previous_manifest_value,
        manifest: previous_manifest,
        owner_values,
        records: existing_records,
    })
}
