#![allow(unused_imports)]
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
            source_preconditions: Mutex::new(Vec::new()),
            factual_authorities: Mutex::new(BTreeMap::new()),
            changes: Mutex::new(BTreeMap::new()),
            read_set: Mutex::new(BTreeMap::new()),
            complete_snapshot_read: Mutex::new(false),
            governed_evidence_refs: Mutex::new(BTreeMap::new()),
        })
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
        for entry in entries {
            let id = entry.id.clone();
            let prior = self.planning_prior(&id)?;
            let next = match self
                .changes
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get(&id)
                .cloned()
            {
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
            self.changes
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(id, next);
        }
        Ok(())
    }

    pub(super) fn planning_prior(&self, id: &str) -> Result<Option<LongTermMemoryEntry>> {
        if let Some(prior) = self
            .read_set
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(id)
            .cloned()
        {
            return Ok(prior.map(|entry| *entry));
        }
        let prior = if *self
            .complete_snapshot_read
            .lock()
            .unwrap_or_else(|error| error.into_inner())
        {
            None
        } else {
            self.base.get(id)?
        };
        self.read_set
            .lock()
            .unwrap_or_else(|error| error.into_inner())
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
        for draft in drafts {
            if draft.governed_evidence_refs.is_empty() {
                continue;
            }
            let normalized = self.sources.admit_governed_evidence_refs(
                &draft.governed_evidence_refs,
                &draft.subject_visibility,
                &mut *self.source_preconditions.lock().map_err(|_| {
                    Error::config(
                        "long_term_governed_evidence",
                        "source preconditions poisoned",
                    )
                })?,
            )?;
            let Some(id) = draft.stable_id() else {
                return Err(Error::config(
                    "long_term_entry_plan",
                    "draft has no canonical stable id",
                ));
            };
            self.governed_evidence_refs
                .lock()
                .map_err(|_| {
                    Error::config("long_term_governed_evidence", "evidence refs poisoned")
                })?
                .insert(id, normalized);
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
        let changes = self
            .changes
            .into_inner()
            .map_err(|_| Error::config("long_term_control_plan", "planning store poisoned"))?;
        if changes.is_empty() {
            return Ok(MemoryStoreMutationPlan::default());
        }
        let read_set = self
            .read_set
            .into_inner()
            .map_err(|_| Error::config("long_term_control_plan", "read set poisoned"))?;
        let complete_snapshot_read = self
            .complete_snapshot_read
            .into_inner()
            .map_err(|_| Error::config("long_term_control_plan", "snapshot marker poisoned"))?;
        let scope_key = long_term_version_scope_manifest_key(memory_space_id, factual_owner_id)?;
        let scope_docs = store_platform.read_json_docs_by_keys(
            crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            std::slice::from_ref(&scope_key),
        )?;
        let previous_scope_value = scope_docs.first().map(|doc| doc.value.clone());
        let previous_scope = previous_scope_value
            .clone()
            .map(serde_json::from_value::<LongTermMemoryVersionScopeManifest>)
            .transpose()
            .map_err(|error| Error::config("long_term_version_plan", error.to_string()))?;

        let head_keys = previous_scope
            .as_ref()
            .map(|scope| {
                scope
                    .head_bindings
                    .iter()
                    .map(|binding| binding.head_physical_key.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let head_docs = store_platform.read_json_docs_by_keys(
            crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
            &head_keys,
        )?;
        let head_values = head_docs
            .iter()
            .map(|doc| (doc.key.clone(), doc.value.clone()))
            .collect::<BTreeMap<_, _>>();
        let mut heads = head_docs
            .into_iter()
            .map(|doc| {
                serde_json::from_value::<LongTermMemoryHeadManifest>(doc.value)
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
                        memory_space_id,
                        factual_owner_id,
                        &head.owner_ref,
                        retained.owner_revision,
                    )
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let material_docs = store_platform.read_json_docs_by_keys(
            crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
            &material_keys,
        )?;
        let material_values = material_docs
            .iter()
            .map(|doc| (doc.key.clone(), doc.value.clone()))
            .collect::<BTreeMap<_, _>>();
        let mut materials = material_docs
            .into_iter()
            .map(|doc| {
                serde_json::from_value::<LongTermMemoryVersionMaterial>(doc.value)
                    .map_err(|error| Error::config("long_term_version_plan", error.to_string()))
            })
            .collect::<Result<Vec<_>>>()?;
        if materials.len() != material_keys.len() {
            return Err(Error::config(
                "long_term_version_plan",
                "scope manifest material closure is incomplete",
            ));
        }
        let control_revision_keys = previous_scope
            .as_ref()
            .map(|scope| {
                scope
                    .transition_bindings
                    .iter()
                    .map(|binding| binding.control_revision_physical_key.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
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
            .map(|doc| (doc.key.clone(), doc.value.clone()))
            .collect::<BTreeMap<_, _>>();
        let mut control_revisions = control_revision_docs
            .into_iter()
            .map(|doc| {
                serde_json::from_value::<bm_core::memory::LongTermMemoryControlRevision>(doc.value)
                    .map_err(|error| Error::config("long_term_version_plan", error.to_string()))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut transitions = control_revisions
            .iter()
            .map(|revision| revision.transition.clone())
            .collect::<Vec<_>>();
        let mut transition_bindings = previous_scope
            .as_ref()
            .map(|scope| scope.transition_bindings.clone())
            .unwrap_or_default();
        if let Some(scope) = &previous_scope {
            let validation = scope.validate_exact(
                &heads,
                &materials,
                &transitions,
                &transition_bindings,
                max_retained_revisions_per_owner,
            );
            if !validation.accepted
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
        } else if !heads.is_empty()
            || !materials.is_empty()
            || !control_revisions.is_empty()
            || !transition_bindings.is_empty()
        {
            return Err(Error::config(
                "long_term_version_plan",
                "typed long-term documents exist without their scope root",
            ));
        }

        let next_scope_revision = previous_scope
            .as_ref()
            .map(|scope| {
                checked_next_persisted_revision(scope.manifest_revision, "long_term_scope_manifest")
            })
            .transpose()?
            .unwrap_or(1);
        let mut plan = MemoryStoreMutationPlan {
            preconditions: self.source_preconditions.into_inner().map_err(|_| {
                Error::config("long_term_source_authority", "source read set poisoned")
            })?,
            ..Default::default()
        };
        for (key, value) in &head_values {
            plan.preconditions.push(json_precondition(
                crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                key,
                Some(value.clone()),
            ));
        }
        for (key, value) in &material_values {
            plan.preconditions.push(json_precondition(
                crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                key,
                Some(value.clone()),
            ));
        }
        for (key, value) in &control_revision_values {
            plan.preconditions.push(json_precondition(
                LONG_TERM_CONTROL_REVISION_NAMESPACE,
                key,
                Some(value.clone()),
            ));
        }
        let authorities = self
            .factual_authorities
            .into_inner()
            .map_err(|_| Error::config("long_term_source_authority", "authority set poisoned"))?;
        let mut staged_evidence_refs = self
            .governed_evidence_refs
            .into_inner()
            .map_err(|_| Error::config("long_term_governed_evidence", "evidence refs poisoned"))?;
        for (id, mut value) in changes {
            let transition = match &mut value {
                PlanningLongTermVersionIntent::Advance { transition, .. }
                | PlanningLongTermVersionIntent::Terminal { transition, .. } => Some(transition),
                PlanningLongTermVersionIntent::Create { .. } => None,
            };
            if let Some(transition) = transition {
                if let bm_core::memory::LongTermTransitionBasis::SourceGoverned {
                    authoritative_sources,
                } = &mut transition.basis
                {
                    *authoritative_sources = match authorities.get(&id) {
                        Some(sources) => sources.clone(),
                        None => self.sources.authority(&[], &mut plan.preconditions)?.0,
                    };
                }
            }
            match &mut value {
                PlanningLongTermVersionIntent::Create { after } => {
                    self.sources.bind(after, None, &mut plan.preconditions)?
                }
                PlanningLongTermVersionIntent::Advance { before, after, .. } => {
                    self.sources
                        .bind(after, Some(before), &mut plan.preconditions)?
                }
                PlanningLongTermVersionIntent::Terminal { .. } => {}
            }
            if let Some(entry) = value.current_projection() {
                for source in &entry.transcript_sources {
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
            } = &mut value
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
            let prior = if let Some(prior) = read_set.get(&id) {
                prior.as_deref().cloned()
            } else if complete_snapshot_read {
                None
            } else {
                return Err(Error::config(
                    "memory_write_transaction_read_set_incomplete",
                    format!("owner {id} was mutated without a planning read"),
                ));
            };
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
                    let bound_creation = bm_core::memory::bind_long_term_version_creation(
                        bm_core::memory::LongTermMemoryVersionCreateIntent {
                            memory_space_id: memory_space_id.to_string(),
                            factual_owner_id: factual_owner_id.to_string(),
                            requested_at: entry.updated_at,
                            projection: *entry,
                            governed_evidence_refs,
                        },
                        bm_core::memory::LongTermVersionRetentionLease::try_new(
                            max_retained_revisions_per_owner,
                        )?,
                    )?;
                    let material = bound_creation.material;
                    let material_key = long_term_version_material_key(
                        memory_space_id,
                        factual_owner_id,
                        &material.owner_ref,
                        material.owner_revision,
                    )?;
                    let head = bound_creation.head;
                    let head_key = long_term_version_head_key(
                        memory_space_id,
                        factual_owner_id,
                        &head.owner_ref,
                    )?;
                    if heads
                        .iter()
                        .any(|existing| existing.owner_ref == head.owner_ref)
                    {
                        return Err(Error::config(
                            "long_term_version_plan",
                            "new owner already has a typed head",
                        ));
                    }
                    plan.preconditions.push(json_precondition(
                        crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                        &material_key,
                        None,
                    ));
                    plan.preconditions.push(json_precondition(
                        crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                        &head_key,
                        None,
                    ));
                    plan.mutations.push(planned_json_put(
                        crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                        material_key,
                        id.clone(),
                        &material,
                        MemoryStoreEventKind::MemoryWrite,
                    )?);
                    plan.mutations.push(planned_json_put(
                        crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                        head_key,
                        id,
                        &head,
                        MemoryStoreEventKind::MemoryWrite,
                    )?);
                    materials.push(material);
                    heads.push(head);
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
                    let mut refs_already_admitted = false;
                    if transition.operation == bm_core::memory::LongTermControlOperation::Refresh {
                        if let Some(staged_refs) = staged_evidence_refs.remove(&after.id) {
                            transition.governed_evidence_refs = staged_refs;
                            refs_already_admitted = true;
                        }
                    }
                    if !refs_already_admitted && !transition.governed_evidence_refs.is_empty() {
                        transition.governed_evidence_refs =
                            self.sources.admit_governed_evidence_refs(
                                &transition.governed_evidence_refs,
                                &after.subject_visibility,
                                &mut plan.preconditions,
                            )?;
                    }
                    if before.id != after.id {
                        if transition.operation
                            != bm_core::memory::LongTermControlOperation::Supersede
                            || after.owner_revision != 1
                        {
                            return Err(Error::config(
                                "long_term_version_plan",
                                "cross-owner advance must be a new revision-one supersede owner",
                            ));
                        }
                        let predecessor_ref = GovernedMemoryOwnerRef::new(
                            GovernedMemoryOwnerPlane::LongTerm,
                            before.id.clone(),
                        );
                        let successor_ref = GovernedMemoryOwnerRef::new(
                            GovernedMemoryOwnerPlane::LongTerm,
                            after.id.clone(),
                        );
                        if heads.iter().any(|head| head.owner_ref == successor_ref) {
                            return Err(Error::config(
                                "long_term_version_plan",
                                "supersede successor already has a typed head",
                            ));
                        }
                        let predecessor_head_index = heads
                            .iter()
                            .position(|head| head.owner_ref == predecessor_ref)
                            .ok_or_else(|| {
                                Error::config(
                                    "long_term_version_plan",
                                    "supersede predecessor is missing its typed head",
                                )
                            })?;
                        let predecessor_head = heads[predecessor_head_index].clone();
                        if predecessor_head.terminal_transition_ref.is_some() {
                            return Err(Error::config(
                                "long_term_version_plan",
                                "terminal owner cannot be superseded again",
                            ));
                        }
                        let predecessor = materials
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
                            memory_space_id,
                            factual_owner_id,
                            &before,
                            Some(&after),
                            &predecessor_head,
                            &materials,
                            &transitions,
                            max_retained_revisions_per_owner,
                        )?;
                        if bound.retention
                            != bm_core::memory::BoundLongTermVersionRetention::StartSuccessorOwner
                        {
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
                            memory_space_id,
                            LONG_TERM_CONTROL_REVISION_NAMESPACE,
                            &revision.revision_id,
                        )?;
                        let binding = bm_core::memory::LongTermMemoryVersionTransitionBinding::new(
                            revision.transition.predecessor.clone(),
                            revision_key.clone(),
                            revision.content_digest.clone(),
                        )?;
                        let successor_material_key = long_term_version_material_key(
                            memory_space_id,
                            factual_owner_id,
                            &successor_ref,
                            successor.owner_revision,
                        )?;
                        let predecessor_head_key = long_term_version_head_key(
                            memory_space_id,
                            factual_owner_id,
                            &predecessor_ref,
                        )?;
                        let successor_head_key = long_term_version_head_key(
                            memory_space_id,
                            factual_owner_id,
                            &successor_ref,
                        )?;
                        plan.preconditions.push(json_precondition(
                            crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                            &predecessor_head_key,
                            head_values.get(&predecessor_head_key).cloned(),
                        ));
                        plan.preconditions.push(json_precondition(
                            crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                            &successor_head_key,
                            None,
                        ));
                        plan.preconditions.push(json_precondition(
                            crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                            &successor_material_key,
                            None,
                        ));
                        plan.preconditions.push(json_precondition(
                            LONG_TERM_CONTROL_REVISION_NAMESPACE,
                            &revision_key,
                            None,
                        ));
                        let mut terminal_head = predecessor_head;
                        terminal_head.terminal_transition_ref =
                            Some(predecessor.owner_revision_ref());
                        terminal_head.manifest_revision = checked_next_persisted_revision(
                            terminal_head.manifest_revision,
                            "long_term_head_manifest",
                        )?;
                        let successor_head = LongTermMemoryHeadManifest {
                            schema_version:
                                bm_core::memory::LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
                            memory_space_id: memory_space_id.to_string(),
                            factual_owner_id: factual_owner_id.to_string(),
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
                            crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                            successor_material_key,
                            after.id.clone(),
                            &successor,
                            MemoryStoreEventKind::MemoryWrite,
                        )?);
                        plan.mutations.push(planned_json_put(
                            crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                            predecessor_head_key,
                            before.id.clone(),
                            &terminal_head,
                            MemoryStoreEventKind::MemoryWrite,
                        )?);
                        plan.mutations.push(planned_json_put(
                            crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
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
                        let supersede_tombstone = bound.tombstone.clone();
                        if let Some(tombstone) = supersede_tombstone.as_ref() {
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
                        }
                        heads[predecessor_head_index] = terminal_head;
                        heads.push(successor_head);
                        materials.push(successor);
                        transitions.push(revision.transition.clone());
                        transition_bindings.push(binding);
                        control_revisions.push(revision.clone());
                        let audit = bound.audit;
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
                            &audit,
                            MemoryStoreEventKind::MemoryControl,
                        )?);
                        continue;
                    }
                    let owner_ref = GovernedMemoryOwnerRef::new(
                        GovernedMemoryOwnerPlane::LongTerm,
                        before.id.clone(),
                    );
                    let head_index = heads
                        .iter()
                        .position(|head| head.owner_ref == owner_ref)
                        .ok_or_else(|| {
                            Error::config(
                                "long_term_version_plan",
                                "advance owner is missing its typed head",
                            )
                        })?;
                    let previous_head = heads[head_index].clone();
                    if previous_head.terminal_transition_ref.is_some() {
                        return Err(Error::config(
                            "long_term_version_plan",
                            "terminal owner cannot advance",
                        ));
                    }
                    let predecessor_index = materials
                        .iter()
                        .position(|material| {
                            material.owner_ref == owner_ref
                                && material.owner_revision == previous_head.current_revision
                        })
                        .ok_or_else(|| {
                            Error::config(
                                "long_term_version_plan",
                                "advance owner is missing its current material",
                            )
                        })?;
                    let predecessor = materials[predecessor_index].clone();
                    if predecessor.to_current_projection()? != *before {
                        return Err(Error::config(
                            "long_term_version_plan",
                            "planning read differs from the typed current material",
                        ));
                    }
                    let bound = transition.bind_version(
                        memory_space_id,
                        factual_owner_id,
                        &before,
                        Some(&after),
                        &previous_head,
                        &materials,
                        &transitions,
                        max_retained_revisions_per_owner,
                    )?;
                    if bound.retention
                        != bm_core::memory::BoundLongTermVersionRetention::AppendSuccessor
                    {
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
                        memory_space_id,
                        LONG_TERM_CONTROL_REVISION_NAMESPACE,
                        &revision.revision_id,
                    )?;
                    let binding = bm_core::memory::LongTermMemoryVersionTransitionBinding::new(
                        revision.transition.predecessor.clone(),
                        revision_key.clone(),
                        revision.content_digest.clone(),
                    )?;
                    let successor_key = long_term_version_material_key(
                        memory_space_id,
                        factual_owner_id,
                        &successor.owner_ref,
                        successor.owner_revision,
                    )?;
                    let head_key = long_term_version_head_key(
                        memory_space_id,
                        factual_owner_id,
                        &previous_head.owner_ref,
                    )?;
                    plan.preconditions.push(json_precondition(
                        crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                        &head_key,
                        head_values.get(&head_key).cloned(),
                    ));
                    plan.preconditions.push(json_precondition(
                        crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                        &successor_key,
                        None,
                    ));
                    plan.preconditions.push(json_precondition(
                        LONG_TERM_CONTROL_REVISION_NAMESPACE,
                        &revision_key,
                        None,
                    ));
                    plan.mutations.push(planned_json_put(
                        crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                        successor_key,
                        after.id.clone(),
                        &successor,
                        MemoryStoreEventKind::MemoryWrite,
                    )?);
                    plan.mutations.push(planned_json_put(
                        LONG_TERM_CONTROL_REVISION_NAMESPACE,
                        revision_key.clone(),
                        revision.revision_id.clone(),
                        &revision,
                        MemoryStoreEventKind::MemoryControl,
                    )?);

                    let mut next_head = previous_head.clone();
                    next_head.current_revision = successor.owner_revision;
                    next_head.manifest_revision = checked_next_persisted_revision(
                        next_head.manifest_revision,
                        "long_term_head_manifest",
                    )?;
                    next_head.retained_revision_digests.push(
                        LongTermMemoryRetainedRevisionDigest {
                            owner_revision: successor.owner_revision,
                            content_digest: successor.content_digest.clone(),
                        },
                    );
                    materials.push(successor);
                    transitions.push(revision.transition.clone());
                    transition_bindings.push(binding);
                    control_revisions.push(revision.clone());
                    heads[head_index] = next_head.clone();
                    plan.mutations.push(planned_json_put(
                        crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                        head_key,
                        after.id.clone(),
                        &next_head,
                        MemoryStoreEventKind::MemoryWrite,
                    )?);
                    let audit = bound.audit;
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
                        &audit,
                        MemoryStoreEventKind::MemoryControl,
                    )?);
                }
                PlanningLongTermVersionIntent::Terminal { before, transition } => {
                    if prior.as_ref() != Some(before.as_ref()) {
                        return Err(Error::config(
                            "long_term_version_plan",
                            "terminal intent does not match the exact planning read",
                        ));
                    }
                    let owner_ref = GovernedMemoryOwnerRef::new(
                        GovernedMemoryOwnerPlane::LongTerm,
                        before.id.clone(),
                    );
                    let head_index = heads
                        .iter()
                        .position(|head| head.owner_ref == owner_ref)
                        .ok_or_else(|| {
                            Error::config(
                                "long_term_version_plan",
                                "terminal owner is missing its typed head",
                            )
                        })?;
                    let previous_head = heads[head_index].clone();
                    let predecessor = materials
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
                        memory_space_id,
                        factual_owner_id,
                        &before,
                        None,
                        &previous_head,
                        &materials,
                        &transitions,
                        max_retained_revisions_per_owner,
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
                        memory_space_id,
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
                        revision_key.clone(),
                        revision.content_digest.clone(),
                    )?;

                    if bound.retention
                        == bm_core::memory::BoundLongTermVersionRetention::RetainOperatorOnly
                    {
                        let head_key = long_term_version_head_key(
                            memory_space_id,
                            factual_owner_id,
                            &owner_ref,
                        )?;
                        plan.preconditions.push(json_precondition(
                            crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                            &head_key,
                            head_values.get(&head_key).cloned(),
                        ));
                        let mut terminal_head = previous_head;
                        terminal_head.terminal_transition_ref =
                            Some(predecessor.owner_revision_ref());
                        terminal_head.manifest_revision = checked_next_persisted_revision(
                            terminal_head.manifest_revision,
                            "long_term_head_manifest",
                        )?;
                        plan.mutations.push(planned_json_put(
                            crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                            head_key,
                            before.id.clone(),
                            &terminal_head,
                            MemoryStoreEventKind::MemoryWrite,
                        )?);
                        heads[head_index] = terminal_head;
                        transitions.push(revision.transition.clone());
                        transition_bindings.push(binding);
                        control_revisions.push(revision);
                        let audit = bound.audit;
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
                            &audit,
                            MemoryStoreEventKind::MemoryControl,
                        )?);
                        continue;
                    }

                    let owner_materials = materials
                        .iter()
                        .filter(|material| material.owner_ref == owner_ref)
                        .cloned()
                        .collect::<Vec<_>>();
                    for material in &owner_materials {
                        let material_key = long_term_version_material_key(
                            memory_space_id,
                            factual_owner_id,
                            &material.owner_ref,
                            material.owner_revision,
                        )?;
                        let material_value =
                            material_values.get(&material_key).cloned().ok_or_else(|| {
                                Error::config(
                                    "long_term_version_plan",
                                    "terminal material precondition is missing",
                                )
                            })?;
                        plan.preconditions.push(json_precondition(
                            crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                            &material_key,
                            Some(material_value),
                        ));
                        plan.mutations.push(StoreMutation::DeleteJson {
                            namespace: crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE
                                .to_string(),
                            key: material_key,
                            event_kind: MemoryStoreEventKind::MemoryDelete,
                            plane: crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE
                                .to_string(),
                            record_key: before.id.clone(),
                        });
                    }
                    let head_key =
                        long_term_version_head_key(memory_space_id, factual_owner_id, &owner_ref)?;
                    plan.preconditions.push(json_precondition(
                        crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                        &head_key,
                        head_values.get(&head_key).cloned(),
                    ));
                    plan.mutations.push(StoreMutation::DeleteJson {
                        namespace: crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE
                            .to_string(),
                        key: head_key,
                        event_kind: MemoryStoreEventKind::MemoryDelete,
                        plane: crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
                        record_key: before.id.clone(),
                    });
                    heads.remove(head_index);
                    materials.retain(|material| material.owner_ref != owner_ref);
                    transitions.retain(|item| item.predecessor.owner_ref != owner_ref);
                    transition_bindings.retain(|item| item.predecessor.owner_ref != owner_ref);

                    let tombstone = bound.tombstone.ok_or_else(|| {
                        Error::config(
                            "long_term_version_plan",
                            "purge binder omitted the typed tombstone",
                        )
                    })?;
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
                        &tombstone,
                        MemoryStoreEventKind::MemoryDelete,
                    )?);
                    let audit = bound.audit;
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
                        &audit,
                        MemoryStoreEventKind::MemoryControl,
                    )?);
                }
            }
        }
        let next_scope = LongTermMemoryVersionScopeManifest::build(
            memory_space_id,
            factual_owner_id,
            next_scope_revision,
            &heads,
            &materials,
            &transitions,
            &transition_bindings,
            max_retained_revisions_per_owner,
        )?;
        plan.preconditions.push(json_precondition(
            crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            &scope_key,
            previous_scope_value,
        ));
        plan.mutations.push(planned_json_put(
            crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            scope_key,
            format!("{memory_space_id}:{factual_owner_id}"),
            &next_scope,
            MemoryStoreEventKind::MemoryWrite,
        )?);
        let (perception_root_mutations, perception_root_preconditions) =
            store_platform.plan_perception_long_term_root_edges(&plan.mutations)?;
        plan.mutations.extend(perception_root_mutations);
        plan.preconditions.extend(perception_root_preconditions);
        let mut normalized_preconditions = Vec::new();
        merge_json_preconditions(&mut normalized_preconditions, plan.preconditions)?;
        plan.preconditions = normalized_preconditions;
        Ok(plan)
    }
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
        let (sources, revision) = self.sources.authority(
            &citations,
            &mut *self.source_preconditions.lock().map_err(|_| {
                Error::config("long_term_source_authority", "source read set poisoned")
            })?,
        )?;
        if let Some(id) = draft.stable_id() {
            self.factual_authorities
                .lock()
                .map_err(|_| Error::config("long_term_source_authority", "authority set poisoned"))?
                .insert(id, sources);
        }
        Ok(revision)
    }

    fn factual_deletion_admission_revision(
        &self,
        entry: &LongTermMemoryEntry,
    ) -> Result<Option<u64>> {
        let (sources, revision) = self.sources.authority(
            &[],
            &mut *self.source_preconditions.lock().map_err(|_| {
                Error::config("long_term_source_authority", "source read set poisoned")
            })?,
        )?;
        self.factual_authorities
            .lock()
            .map_err(|_| Error::config("long_term_source_authority", "authority set poisoned"))?
            .insert(entry.id.clone(), sources);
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
        let mut entries = LongTermMemoryStore::list(self, usize::MAX)?;
        let query = query.trim().to_lowercase();
        if !query.is_empty() {
            entries.retain(|entry| {
                entry.topic.to_lowercase().contains(&query)
                    || entry.content.to_lowercase().contains(&query)
                    || entry
                        .keywords
                        .iter()
                        .any(|keyword| keyword.to_lowercase().contains(&query))
            });
        }
        entries.sort_by(|left, right| {
            let left_scope = usize::from(left.source_chat_id.as_deref() == source_chat_id);
            let right_scope = usize::from(right.source_chat_id.as_deref() == source_chat_id);
            right_scope
                .cmp(&left_scope)
                .then_with(|| right.updated_at.cmp(&left.updated_at))
        });
        if limit > 0 {
            entries.truncate(limit);
        }
        Ok(entries)
    }

    fn get(&self, id: &str) -> Result<Option<LongTermMemoryEntry>> {
        if let Some(value) = self
            .changes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(id)
            .cloned()
        {
            return Ok(value.current_projection().cloned());
        }
        let value = self.base.get(id)?;
        self.read_set
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .entry(id.to_string())
            .or_insert_with(|| value.clone().map(Box::new));
        Ok(value)
    }

    fn list(&self, limit: usize) -> Result<Vec<LongTermMemoryEntry>> {
        let base_entries = self.base.list(usize::MAX)?;
        {
            let mut read_set = self
                .read_set
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            for entry in &base_entries {
                read_set
                    .entry(entry.id.clone())
                    .or_insert_with(|| Some(Box::new(entry.clone())));
            }
        }
        *self
            .complete_snapshot_read
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = true;
        let mut map = base_entries
            .into_iter()
            .map(|entry| (entry.id.clone(), Box::new(entry)))
            .collect::<BTreeMap<_, _>>();
        for (id, value) in self
            .changes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
        {
            match value.current_projection() {
                Some(entry) => {
                    map.insert(id.clone(), Box::new(entry.clone()));
                }
                None => {
                    map.remove(id);
                }
            }
        }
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
        let existing_change = self
            .changes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(id)
            .cloned();
        let mut changes = self
            .changes
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        match existing_change {
            Some(PlanningLongTermVersionIntent::Create { .. }) => {
                changes.remove(id);
            }
            Some(PlanningLongTermVersionIntent::Advance { before, .. }) => {
                changes.insert(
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
                changes.insert(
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
    pub(super) mounted_subject_id: &'a str,
    pub(super) mounted_relationship_id: Option<&'a str>,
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
        mounted_subject_id,
        mounted_relationship_id,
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
        sources: LongTermSourceContext {
            platform: Some(store_platform),
            memory_space_id,
            mounted_subject_id,
            mounted_relationship_id,
            admitted_turn: None,
        },
        source_preconditions: Mutex::new(Vec::new()),
        factual_authorities: Mutex::new(BTreeMap::new()),
        changes: Mutex::new(changes),
        read_set: Mutex::new(read_set),
        complete_snapshot_read: Mutex::new(false),
        governed_evidence_refs: Mutex::new(BTreeMap::new()),
    };
    let mut plan = planning_store.into_plan(
        memory_space_id,
        factual_owner_id,
        store_platform,
        max_retained_revisions_per_owner,
    )?;

    let bound_audits = plan
        .mutations
        .iter()
        .filter_map(|mutation| match mutation {
            StoreMutation::PutJson {
                namespace, value, ..
            } if namespace == LONG_TERM_CONTROL_AUDIT_NAMESPACE => {
                serde_json::from_value::<LongTermMemoryControlAuditEvent>(value.clone()).ok()
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    if bound_audits.is_empty() && requested_audit_count > 0 {
        return Err(Error::config(
            "long_term_control_plan",
            "bound control transition did not produce a core-owned audit",
        ));
    }
    plan.mutations.retain(|mutation| {
        !matches!(
            mutation,
            StoreMutation::PutJson { namespace, .. }
                | StoreMutation::DeleteJson { namespace, .. }
                if namespace == LONG_TERM_CONTROL_AUDIT_NAMESPACE
        )
    });
    plan.preconditions.retain(|precondition| {
        !matches!(
            precondition,
            StoreJsonPrecondition::Absent { namespace, .. }
                | StoreJsonPrecondition::Exact { namespace, .. }
                if namespace == LONG_TERM_CONTROL_AUDIT_NAMESPACE
        )
    });
    for audit in bm_core::memory::bind_long_term_control_audit_batch("pending", &bound_audits)? {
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
            &audit,
            MemoryStoreEventKind::MemoryControl,
        )?);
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
        crate::store_internal::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
        std::slice::from_ref(&manifest_key),
    )?;
    if manifest_docs.len() > 1 {
        return Err(Error::config(
            "runtime_skill_scope_read",
            "runtime skill scope manifest address returned duplicate documents",
        ));
    }
    let previous_manifest_value = manifest_docs.first().map(|doc| doc.value.clone());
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
        crate::store_internal::RUNTIME_SKILL_RECORD_NAMESPACE,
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
        .map(|doc| (doc.key.clone(), doc.value.clone()))
        .collect::<BTreeMap<_, _>>();
    let existing_records = owner_docs
        .into_iter()
        .map(|doc| {
            serde_json::from_value::<RuntimeSkillOwnerRecord>(doc.value)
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
